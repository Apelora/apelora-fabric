#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# Builds an offline release bundle (ADR 0010): the two services, the two web apps, database
# migrations, documentation, licence notices, a software inventory, SHA256SUMS and a signature
# of SHA256SUMS. The result is carried into an installation without internet access, checked
# with scripts/release/verify.sh and installed (docs/runbooks/offline-update.md).
#
#   APELORA_RELEASE_SIGNING_KEY=~/.keys/apelora-release scripts/release/bundle.sh
#   scripts/release/bundle.sh --unsigned      # unsigned: verify.sh refuses it until it has a .sig
#   scripts/release/bundle.sh --unsigned --prebuilt   # what the release workflow runs
#
# --unsigned   no signature. The release workflow builds bundles this way; a maintainer signs
#              each one offline afterwards with scripts/release/sign.sh, which attaches
#              apelora-bundle-<tag>-<arch>.sig to the release (docs/development/RELEASE-SIGNING.md).
# --prebuilt   build nothing: take the programs from APELORA_TARGET_DIR (default target/release)
#              and the web apps from apps/studio/dist and apps/fabric-console/dist.
#
# Environment:
#   APELORA_RELEASE_SIGNING_KEY  private SSH key that signs SHA256SUMS (ssh-keygen -Y sign).
#                                Kept outside the repository; never generated here.
#   APELORA_RELEASE_VERSION      bundle version (default: git describe of the checkout)
#   APELORA_RELEASE_NAME         the bundle's directory and archive name (default apelora-<version>;
#                                releases use apelora-bundle-<tag>-<arch>)
#   APELORA_RELEASE_OUT          output directory (default: dist/, which git ignores)
#
# Builds for the machine it runs on: run it on (or for) the architecture you install on.
# Creates no tag and publishes nothing.
set -euo pipefail

# macOS ships bash 3.2; prefer a newer bash when one is installed.
if [[ ${BASH_VERSINFO[0]} -lt 4 && -x /opt/homebrew/bin/bash && -z ${APELORA_REEXEC:-} ]]; then
  APELORA_REEXEC=1 exec /opt/homebrew/bin/bash "$0" "$@"
fi

die() { echo "bundle: $*" >&2; exit 1; }
NAMESPACE=apelora-release
UNSIGNED=0
PREBUILT=0
for arg in "$@"; do
  case $arg in
    --unsigned) UNSIGNED=1 ;;
    --prebuilt) PREBUILT=1 ;;
    -h|--help) sed -n '2,29p' "$0"; exit 0 ;;
    *) die "unknown argument $arg (see --help)" ;;
  esac
done

ROOT=$(cd "$(dirname "$0")/../.." && pwd -P)
cd "$ROOT"
for tool in cargo npm node tar ssh-keygen; do
  command -v "$tool" >/dev/null || die "$tool is needed"
done
if command -v sha256sum >/dev/null; then sum() { sha256sum "$@"; }
elif command -v shasum >/dev/null; then sum() { shasum -a 256 "$@"; }
else die "sha256sum or shasum is needed"; fi

KEY=${APELORA_RELEASE_SIGNING_KEY:-}
if [[ $UNSIGNED -eq 0 ]]; then
  [[ -n $KEY ]] || die "set APELORA_RELEASE_SIGNING_KEY to your signing key's path (or pass --unsigned for a test bundle)"
  [[ -r $KEY ]] || die "cannot read the signing key $KEY"
  key_dir=$(cd "$(dirname "$KEY")" && pwd -P)
  case $key_dir/ in "$ROOT"/*) die "the signing key is inside the repository; keep it outside" ;; esac
fi

VERSION=${APELORA_RELEASE_VERSION:-$(git describe --tags --always --dirty 2>/dev/null || echo unversioned)}
[[ $VERSION =~ ^[A-Za-z0-9._+-]+$ ]] || die "version $VERSION: letters, digits, . _ + - only"
# The programs and the Console report this version, without a leading v (apelora_domain::VERSION).
export APELORA_VERSION=${VERSION#v}
OUT=${APELORA_RELEASE_OUT:-$ROOT/dist}
NAME=${APELORA_RELEASE_NAME:-apelora-$VERSION}
[[ $NAME =~ ^apelora-[A-Za-z0-9._+-]+$ ]] || die "name $NAME: apelora- followed by letters, digits, . _ + - only"
DIR=$OUT/$NAME
# No macOS metadata files (._*) in an archive packed on a Mac: verify.sh would refuse them as unlisted.
export COPYFILE_DISABLE=1
[[ -e $DIR || -e $OUT/$NAME.tar.gz ]] && die "$DIR or its archive exists already; remove it or choose another version"

if [[ $PREBUILT -eq 0 ]]; then
  echo "== Building $NAME"
  cargo build --release --locked -p apelora-control-plane -p apelora-deployment-worker -p apelora-dns-resolver
  npm run build
  TARGET=$ROOT/target/release
else
  echo "== Packing $NAME from what was built already"
  TARGET=${APELORA_TARGET_DIR:-$ROOT/target/release}
fi
for prog in apelora-control-plane apelora-deployment-worker apelora-dns; do
  [[ -x $TARGET/$prog ]] || die "$TARGET/$prog is missing; build first"
done
for app in studio fabric-console; do
  [[ -f apps/$app/dist/index.html ]] || die "apps/$app/dist is missing; build first"
done
mkdir -p "$DIR"/{bin,web,migrations,notices,inventory}
cp "$TARGET/apelora-control-plane" "$TARGET/apelora-deployment-worker" "$TARGET/apelora-dns" "$DIR/bin/"
cp -R apps/studio/dist "$DIR/web/studio"
cp -R apps/fabric-console/dist "$DIR/web/console"

echo "== Collecting migrations, documentation and notices"
# The services embed and run these on start; the copies are for review.
cp crates/persistence/migrations/*.sql "$DIR/migrations/"
cp -R docs "$DIR/docs"
# The units, web server files and scripts apelora-upgrade.sh installs, under the same signature.
# shellcheck source=scripts/release/install-files.sh
. scripts/release/install-files.sh
copy_install_files "$DIR/files"
cp LICENSE COPYRIGHT.md TRADEMARKS.md SECURITY.md README.md upstream.lock.yaml "$DIR/"
cp packages/module-catalog/assets/logos/ATTRIBUTION.md "$DIR/notices/logos-ATTRIBUTION.md"
node scripts/release/inventory.mjs "$DIR/inventory"
node scripts/release/sbom.mjs bundle "$VERSION" "$DIR/inventory/sbom.cdx.json"
{
  echo "version: $VERSION"
  echo "commit: $(git rev-parse HEAD 2>/dev/null || echo unknown)"
  echo "built: $(date -u +%Y-%m-%dT%H:%M:%SZ)"
  echo "host: $(rustc -vV | sed -n 's/^host: //p')"
  echo "rustc: $(rustc --version)"
  echo "node: $(node --version)"
} > "$DIR/BUILD-INFO"

echo "== Checksums"
(
  cd "$DIR"
  find . -type f | sed 's|^\./||' | LC_ALL=C sort |
    while IFS= read -r f; do sum "$f"; done > "$OUT/.$NAME.sums"
)
mv "$OUT/.$NAME.sums" "$DIR/SHA256SUMS"
echo "  $(wc -l < "$DIR/SHA256SUMS" | tr -d ' ') files"

if [[ $UNSIGNED -eq 0 ]]; then
  echo "== Signing SHA256SUMS ($NAMESPACE)"
  ssh-keygen -Y sign -f "$KEY" -n "$NAMESPACE" "$DIR/SHA256SUMS" >/dev/null
else
  echo "== Not signed (--unsigned): verify.sh refuses it until it has a signature (scripts/release/sign.sh)"
fi

tar -C "$OUT" -czf "$OUT/$NAME.tar.gz" "$NAME"
echo "== Done: $OUT/$NAME.tar.gz"
sum "$OUT/$NAME.tar.gz"
echo "Check it with: scripts/release/verify.sh $OUT/$NAME.tar.gz <allowed_signers> [<signature>]"
