#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# Signs a published release's upgrade bundles, on a maintainer's own machine (ADR 0010,
# docs/development/RELEASE-SIGNING.md). The release workflow builds each bundle unsigned, with
# its checksum and a build-provenance attestation; the signing key never goes near CI.
#
#   APELORA_RELEASE_SIGNING_KEY=~/.ssh/id_ed25519_sk_apelora_release scripts/release/sign.sh v0.1.0-alpha.13
#   APELORA_RELEASE_SIGNING_KEY=… scripts/release/sign.sh v0.1.0-alpha.13 --apply
#
# For each apelora-bundle-<tag>-<arch>.tar.gz on the release, it:
#   1. downloads the bundle and SHA256SUMS-services-<arch> into a new temporary directory;
#   2. checks the bundle against that checksum file, then its attestation (gh attestation
#      verify: built by .github/workflows/release.yml in this repository, at this tag, on a
#      GitHub-hosted runner). Nothing is signed unless both pass;
#   3. signs the bundle's SHA256SUMS with ssh-keygen -Y sign -n apelora-release (a hardware
#      key asks for a touch, once per bundle);
#   4. checks the whole bundle with scripts/release/verify.sh against the published keys;
#   5. with --apply only, uploads apelora-bundle-<tag>-<arch>.sig to the release.
# Without --apply (the default) it does steps 1 to 4 and uploads nothing.
#
# Options:
#   --apply     upload the signatures (gh release upload)
#   --replace   replace a signature the release already has (after a key rotation)
# Environment:
#   APELORA_RELEASE_SIGNING_KEY  the private key file, or a hardware key's key-handle file.
#                                Must be outside this repository; never created here.
#   APELORA_RELEASE_SIGNERS      allowed_signers file to check the signature with (default:
#                                the keys published in SECURITY.md)
#   APELORA_RELEASE_REPO         owner/repository (default Apelora/apelora-fabric)
# Needs: gh (2.49 or later, signed in), ssh-keygen (OpenSSH 8.2 or later; 8.2 or later also
# for hardware keys), tar, sha256sum or shasum. Exit status: 0 done; 1 refused; 2 usage.
set -euo pipefail

if [[ ${BASH_VERSINFO[0]} -lt 4 && -x /opt/homebrew/bin/bash && -z ${APELORA_REEXEC:-} ]]; then
  APELORA_REEXEC=1 exec /opt/homebrew/bin/bash "$0" "$@"
fi

die() { echo "sign: $*" >&2; exit 1; }
usage() { echo "usage: APELORA_RELEASE_SIGNING_KEY=<key> $0 <tag> [--apply] [--replace]" >&2; exit 2; }
NAMESPACE=apelora-release
APPLY=0
REPLACE=0
TAG=
for arg in "$@"; do
  case $arg in
    --apply) APPLY=1 ;;
    --replace) REPLACE=1 ;;
    -h|--help) sed -n '2,31p' "$0"; exit 0 ;;
    -*) usage ;;
    *) [[ -z $TAG ]] || usage; TAG=$arg ;;
  esac
done
[[ -n $TAG ]] || usage
[[ $TAG =~ ^v[0-9]+\.[0-9]+\.[0-9]+(-(alpha|beta|rc)\.[0-9]+)?$ ]] || die "$TAG is not a release tag (v<major>.<minor>.<patch>[-alpha.N|-beta.N|-rc.N])"
REPO=${APELORA_RELEASE_REPO:-Apelora/apelora-fabric}
[[ $REPO =~ ^[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+$ ]] || die "APELORA_RELEASE_REPO must be owner/repository"

ROOT=$(cd "$(dirname "$0")/../.." && pwd -P)
for tool in gh ssh-keygen tar; do
  command -v "$tool" >/dev/null || die "$tool is needed"
done
if command -v sha256sum >/dev/null; then sum() { sha256sum "$@"; }
elif command -v shasum >/dev/null; then sum() { shasum -a 256 "$@"; }
else die "sha256sum or shasum is needed"; fi

# The key: given, readable, and kept outside the repository (the same rule as bundle.sh).
KEY=${APELORA_RELEASE_SIGNING_KEY:-}
[[ -n $KEY ]] || die "set APELORA_RELEASE_SIGNING_KEY to your signing key (a hardware key's key-handle file works)"
[[ -r $KEY ]] || die "cannot read the signing key $KEY"
key_dir=$(cd "$(dirname "$KEY")" && pwd -P)
case $key_dir/ in "$ROOT"/*) die "the signing key is inside the repository; keep it outside" ;; esac

WORK=$(mktemp -d "${TMPDIR:-/tmp}/apelora-sign.XXXXXX")
cleanup() { if [[ -n $WORK ]]; then rm -rf "$WORK"; fi; }
trap cleanup EXIT

# The keys the signature must verify against: the published ones, unless told otherwise.
SIGNERS=${APELORA_RELEASE_SIGNERS:-}
if [[ -z $SIGNERS ]]; then
  SIGNERS=$WORK/allowed_signers
  sed -n '/<!-- apelora-release-signers:start -->/,/<!-- apelora-release-signers:end -->/p' "$ROOT/SECURITY.md" |
    grep -vE '^(<!--|```)' >"$SIGNERS" || true
  [[ -s $SIGNERS ]] || die "SECURITY.md has no release keys between its apelora-release-signers markers"
  if grep -q PLACEHOLDER-NOT-A-KEY "$SIGNERS"; then
    die "SECURITY.md still holds the placeholder, not the project's release key. Publish the key first (docs/development/RELEASE-SIGNING.md, section 2), or set APELORA_RELEASE_SIGNERS to try a key"
  fi
fi
[[ -r $SIGNERS ]] || die "cannot read $SIGNERS"

echo "== $TAG in $REPO"
assets=$(gh release view "$TAG" --repo "$REPO" --json assets --jq '.assets[].name') || die "cannot read release $TAG of $REPO (gh auth status?)"
bundles=$(grep -E "^apelora-bundle-${TAG//./\\.}-[a-z0-9_]+\.tar\.gz$" <<<"$assets" || true)
[[ -n $bundles ]] || die "release $TAG has no apelora-bundle-$TAG-<arch>.tar.gz (releases before signed bundles have none)"

signed=()
while IFS= read -r bundle; do
  arch=${bundle#"apelora-bundle-$TAG-"}
  arch=${arch%.tar.gz}
  sig=apelora-bundle-$TAG-$arch.sig
  sums=SHA256SUMS-services-$arch
  echo "== $bundle"
  if grep -qxF "$sig" <<<"$assets" && [[ $REPLACE == 0 ]]; then
    echo "   already signed ($sig is on the release); --replace signs it again"
    continue
  fi
  grep -qxF "$sums" <<<"$assets" || die "the release has no $sums to check $bundle against"
  dir=$WORK/$arch
  mkdir -p "$dir"
  gh release download "$TAG" --repo "$REPO" --dir "$dir" --pattern "$bundle" --pattern "$sums" >/dev/null ||
    die "could not download $bundle and $sums"

  # 1. The checksum the release published for it.
  want=$(awk -v f="$bundle" '{ n = $2; sub(/^\*/, "", n) } n == f { print $1 }' "$dir/$sums")
  [[ $want =~ ^[0-9a-f]{64}$ ]] || die "$sums has no single checksum for $bundle"
  got=$(sum "$dir/$bundle" | cut -d' ' -f1)
  [[ $got == "$want" ]] || die "$bundle does not match its checksum in $sums; nothing signed"
  echo "   checksum matches $sums"

  # 2. Where it was built: this repository's release workflow, at this tag, on GitHub's runners.
  gh attestation verify "$dir/$bundle" --repo "$REPO" \
    --signer-workflow "$REPO/.github/workflows/release.yml" --source-ref "refs/tags/$TAG" \
    --deny-self-hosted-runners >/dev/null ||
    die "the attestation of $bundle did not verify; nothing signed"
  echo "   attestation verified (release.yml at refs/tags/$TAG)"

  # 3. Sign the bundle's SHA256SUMS. Read it without unpacking anything else.
  top=$(tar -tzf "$dir/$bundle" | cut -d/ -f1 | sort -u) || die "$bundle is not a readable .tar.gz"
  [[ $top == "apelora-bundle-$TAG-$arch" ]] || die "$bundle should hold one apelora-bundle-$TAG-$arch/ directory"
  tar -xzOf "$dir/$bundle" "$top/SHA256SUMS" >"$dir/SHA256SUMS" || die "$bundle has no SHA256SUMS"
  echo "   signing SHA256SUMS ($NAMESPACE); a hardware key asks for a touch now"
  ssh-keygen -Y sign -f "$KEY" -n "$NAMESPACE" "$dir/SHA256SUMS" >/dev/null || die "ssh-keygen could not sign"
  mv "$dir/SHA256SUMS.sig" "$dir/$sig"

  # 4. The whole bundle, as an administrator will check it.
  "$BASH" "$ROOT/scripts/release/verify.sh" "$dir/$bundle" "$SIGNERS" "$dir/$sig" | sed 's/^/   /' ||
    die "the signed bundle did not verify against $SIGNERS (is this key one of the published keys?); nothing uploaded"
  signed+=("$dir/$sig")
done <<<"$bundles"

if [[ ${#signed[@]} -eq 0 ]]; then
  echo "== Nothing to sign: every bundle on $TAG has its signature"
  exit 0
fi
if [[ $APPLY == 0 ]]; then
  echo "== Dry run: ${#signed[@]} signature(s) made and checked, nothing uploaded. Run again with --apply to upload them."
  exit 0
fi
upload=(gh release upload "$TAG" --repo "$REPO")
if [[ $REPLACE == 1 ]]; then upload+=(--clobber); fi
"${upload[@]}" "${signed[@]}" || die "the upload failed; check the release with: gh release view $TAG --repo $REPO"
for s in "${signed[@]}"; do echo "== Uploaded $(basename "$s")"; done
