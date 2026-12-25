#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# Packs the archives a release publishes (.github/workflows/release.yml runs it; run it
# locally to see what each archive holds). It builds nothing: it packs what the build left.
#
#   scripts/release/package.sh services <tag> <arch>   after cargo build --release
#   scripts/release/package.sh apps <tag>              after npm run build
#
# services: apelora-{control-plane,deployment-worker,desktop-tunnel}-<tag>-linux-<arch>.tar.gz,
#           each with its program, LICENSE and README.md (the worker's also apelora-dns),
#           and SHA256SUMS-services-<arch>. Programs come from APELORA_TARGET_DIR
#           (default target/release). When the output directory already holds the upgrade
#           bundle apelora-bundle-<tag>-<arch>.tar.gz (bundle.sh --unsigned --prebuilt, which
#           the workflow runs first), its checksum goes into SHA256SUMS-services-<arch> too.
# apps:     apelora-studio-<tag>.tar.gz and apelora-fabric-console-<tag>.tar.gz (each app's
#           dist/), apelora-install-files-<tag>.tar.gz (the systemd units, the NGINX files,
#           the alert rules for a metrics collector,
#           the database backup scripts, the upgrade scripts (scripts/ops/apelora-upgrade.sh,
#           scripts/ops/upgrade.sh and scripts/release/verify.sh) and the install guide, at their paths in the
#           repository), and SHA256SUMS-apps for all three.
#
# Next to each archive with programs or screens in it: <archive>.cdx.json, the list of the packages
# it was built from (scripts/release/sbom.mjs). The install files hold none. The workflow writes
# their checksums (SHA256SUMS-sbom).
#
# Output goes to APELORA_RELEASE_OUT (default dist/, which git ignores). Publishes nothing.
set -euo pipefail

die() { echo "package: $*" >&2; exit 1; }
usage() { sed -n '6,7p' "$0" >&2; exit 2; }
[[ $# -ge 2 ]] || usage
MODE=$1
TAG=$2
[[ $TAG =~ ^v[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.]+)?$ ]] || die "$TAG is not a version tag (v<major>.<minor>.<patch>[-…])"

ROOT=$(cd "$(dirname "$0")/../.." && pwd -P)
cd "$ROOT"
OUT=${APELORA_RELEASE_OUT:-$ROOT/dist}
mkdir -p "$OUT"
# shellcheck source=scripts/release/install-files.sh
. scripts/release/install-files.sh
# No macOS metadata files (._*) in archives packed on a Mac.
export COPYFILE_DISABLE=1
# Files owned by root:root in the archive, not by the build account (GNU tar, as on the runner):
# root extracting on a host would otherwise give them the runner's user id.
if [[ $(tar --version 2>/dev/null) == *"GNU tar"* ]]; then
  tar() { command tar --owner=0 --group=0 --numeric-owner "$@"; }
fi
if command -v sha256sum >/dev/null; then sums() { sha256sum -- "$@"; }
else sums() { shasum -a 256 -- "$@"; }; fi

sbom() { node scripts/release/sbom.mjs "$1" "$TAG" "$OUT/$2.cdx.json"; }  # <what> <archive>

# A fresh staging directory for one archive's top directory.
stage() {
  local dir=$OUT/.stage/$1
  rm -rf "$dir"
  mkdir -p "$dir"
  echo "$dir"
}

services() {
  local arch=$1 target=${APELORA_TARGET_DIR:-$ROOT/target/release} svc name dir
  [[ $arch =~ ^(x86_64|aarch64)$ ]] || die "architecture $arch: x86_64 or aarch64"
  for svc in control-plane deployment-worker desktop-tunnel; do
    name=apelora-$svc-$TAG-linux-$arch
    dir=$(stage "$name")
    [[ -x $target/apelora-$svc ]] || die "$target/apelora-$svc is missing; build first"
    cp "$target/apelora-$svc" LICENSE README.md "$dir/"
    if [[ $svc == deployment-worker ]]; then cp "$target/apelora-dns" "$dir/"; fi
    tar -C "$OUT/.stage" -czf "$OUT/$name.tar.gz" "$name"
    sbom "$svc" "$name"
  done
  if [[ -f $OUT/apelora-bundle-$TAG-$arch.tar.gz ]]; then sbom bundle "apelora-bundle-$TAG-$arch"; fi
  (
    cd "$OUT"
    local files=(apelora-*-"$TAG"-linux-"$arch".tar.gz)
    if [[ -f apelora-bundle-$TAG-$arch.tar.gz ]]; then files+=("apelora-bundle-$TAG-$arch.tar.gz"); fi
    sums "${files[@]}" > "SHA256SUMS-services-$arch"
  )
}

apps() {
  local app name dir
  for app in studio fabric-console; do
    [[ -f apps/$app/dist/index.html ]] || die "apps/$app/dist is missing; run npm run build first"
    tar -czf "$OUT/apelora-$app-$TAG.tar.gz" -C "apps/$app/dist" .
    sbom "$app" "apelora-$app-$TAG"
  done
  name=apelora-install-files-$TAG
  dir=$(stage "$name")
  copy_install_files "$dir"
  tar -C "$OUT/.stage" -czf "$OUT/$name.tar.gz" "$name"
  (cd "$OUT" && sums "apelora-studio-$TAG.tar.gz" "apelora-fabric-console-$TAG.tar.gz" "$name.tar.gz" > SHA256SUMS-apps)
}

case $MODE in
  services) [[ $# -eq 3 ]] || usage; services "$3" ;;
  apps) [[ $# -eq 2 ]] || usage; apps ;;
  *) usage ;;
esac
rm -rf "$OUT/.stage"
