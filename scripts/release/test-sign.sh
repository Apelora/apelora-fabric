#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# Self-test for signing and checking release bundles (ADR 0010): scripts/release/sign.sh,
# scripts/release/verify.sh, and scripts/ops/upgrade.sh with a bundle archive and its detached
# signature. It also checks the release keys published in SECURITY.md and the install guide.
# It makes a throwaway ed25519 key and a small stand-in bundle in a temporary directory, and
# puts a stand-in for gh first on PATH, so it contacts nothing, uploads nothing and writes
# nothing under the checkout. CI runs it on every change (ci.yml, dependencies job).
#
#   bash scripts/release/test-sign.sh
set -euo pipefail

here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)
root=$(cd "$here/../.." && pwd -P)
sign=("$BASH" "$here/sign.sh")
verify=("$BASH" "$here/verify.sh")
upgrade=("$BASH" "$root/scripts/ops/upgrade.sh")
work=$(mktemp -d "${TMPDIR:-/tmp}/apelora-sign-test.XXXXXX")
trap 'rm -rf "$work"' EXIT
export COPYFILE_DISABLE=1
if command -v sha256sum >/dev/null; then sum() { sha256sum "$@"; }; else sum() { shasum -a 256 "$@"; }; fi

TAG=v0.0.0-alpha.1
ARCH=x86_64
NAME=apelora-bundle-$TAG-$ARCH
release=$work/release          # what the stand-in gh serves as the release's assets
fails=0
log=$work/log
pass() { echo "PASS  $1"; }
flunk() { echo "FAIL  $1"; fails=$((fails + 1)); }
expect() {
  local want=$1 what=$2 got=0
  shift 2
  "$@" >"$log" 2>&1 || got=$?
  if [[ $got == "$want" ]]; then pass "$what"; else flunk "$what (exit $got, wanted $want)"; tail -n 8 "$log" | sed 's/^/      /'; fi
}
says() {
  if grep -qF -- "$2" "$log"; then pass "$1"; else flunk "$1 (no \"$2\" in the output)"; tail -n 8 "$log" | sed 's/^/      /'; fi
}

# A throwaway release key, a second key that is not allowed, and the allowed_signers file.
mkdir -p "$work/keys"
ssh-keygen -q -t ed25519 -N "" -C release@test -f "$work/keys/release"
ssh-keygen -q -t ed25519 -N "" -C other@test -f "$work/keys/other"
signers=$work/allowed_signers
printf 'apelora-release namespaces="apelora-release" %s\n' "$(cut -d' ' -f1,2 "$work/keys/release.pub")" >"$signers"

# A small bundle, as bundle.sh lays it out, packed as the release workflow packs it.
make_tree() {
  local dir=$1 api=$2
  rm -rf "$dir"
  mkdir -p "$dir/bin" "$dir/web/studio" "$dir/web/console" "$dir/docs"
  printf '%s\n' "$api" >"$dir/bin/apelora-control-plane"
  printf 'new-worker\n' >"$dir/bin/apelora-deployment-worker"
  printf 'new-dns\n' >"$dir/bin/apelora-dns"
  printf 'new-studio\n' >"$dir/web/studio/index.html"
  printf 'new-console\n' >"$dir/web/console/index.html"
  printf 'a page\n' >"$dir/docs/page.md"
  printf 'version: %s\nhost: x86_64-unknown-linux-gnu\n' "$TAG" >"$dir/BUILD-INFO"
  (cd "$dir" && find . -type f | sed 's|^\./||' | LC_ALL=C sort | while IFS= read -r f; do sum "$f"; done) >"$work/sums.tmp"
  mv "$work/sums.tmp" "$dir/SHA256SUMS"
}
pack() { tar -C "$(dirname "$1")" -czf "$2" "$(basename "$1")"; }
make_tree "$work/build/$NAME" new-api
mkdir -p "$release"
pack "$work/build/$NAME" "$release/$NAME.tar.gz"
(cd "$release" && sum "$NAME.tar.gz" >"SHA256SUMS-services-$ARCH")
# The stand-in attestation service knows only the archive the workflow built.
sum "$release/$NAME.tar.gz" | cut -d' ' -f1 >"$work/attested"

# A stand-in for the GitHub CLI: the release's assets are the files in $FAKE_RELEASE.
mkdir -p "$work/bin"
cat >"$work/bin/gh" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
if command -v sha256sum >/dev/null; then sum() { sha256sum "$@"; }; else sum() { shasum -a 256 "$@"; }; fi
case "$1 $2" in
  "release view") ls -1 "$FAKE_RELEASE" ;;
  "release download")
    shift 3; dir=; patterns=()
    while [[ $# -gt 0 ]]; do
      case $1 in --dir) dir=$2; shift 2 ;; --pattern) patterns+=("$2"); shift 2 ;; *) shift ;; esac
    done
    for p in "${patterns[@]}"; do cp "$FAKE_RELEASE/$p" "$dir/"; done ;;
  "release upload")
    shift 3; clobber=0; files=()
    while [[ $# -gt 0 ]]; do
      case $1 in --clobber) clobber=1; shift ;; --repo) shift 2 ;; *) files+=("$1"); shift ;; esac
    done
    for f in "${files[@]}"; do
      if [[ -e $FAKE_RELEASE/$(basename "$f") && $clobber == 0 ]]; then echo "asset exists" >&2; exit 1; fi
      cp "$f" "$FAKE_RELEASE/"
    done ;;
  "attestation verify")
    grep -qx "$(sum "$3" | cut -d' ' -f1)" "$FAKE_ATTESTED" || { echo "no matching attestation" >&2; exit 1; } ;;
  *) echo "stand-in gh: $*" >&2; exit 2 ;;
esac
EOF
chmod +x "$work/bin/gh"
# shellcheck disable=SC2329 # called through expect
run_sign() { env PATH="$work/bin:$PATH" FAKE_RELEASE="$release" FAKE_ATTESTED="$work/attested" "$@"; }

echo "== Signing (scripts/release/sign.sh)"
expect 1 "sign.sh refuses to run without a key" \
  run_sign env -u APELORA_RELEASE_SIGNING_KEY APELORA_RELEASE_SIGNERS="$signers" "${sign[@]}" "$TAG"
says "  and says which setting to give" "set APELORA_RELEASE_SIGNING_KEY"
expect 1 "sign.sh refuses a key inside the repository" \
  run_sign env APELORA_RELEASE_SIGNING_KEY="$root/LICENSE" APELORA_RELEASE_SIGNERS="$signers" "${sign[@]}" "$TAG"
says "  and says why" "the signing key is inside the repository"
if grep -q PLACEHOLDER-NOT-A-KEY "$root/SECURITY.md"; then
  expect 1 "sign.sh refuses while SECURITY.md holds only the placeholder" \
    run_sign env -u APELORA_RELEASE_SIGNERS APELORA_RELEASE_SIGNING_KEY="$work/keys/release" "${sign[@]}" "$TAG"
  says "  and says to publish the key first" "Publish the key first"
fi
expect 0 "the dry run checks and signs" \
  run_sign env APELORA_RELEASE_SIGNING_KEY="$work/keys/release" APELORA_RELEASE_SIGNERS="$signers" "${sign[@]}" "$TAG"
says "  and verifies the signed bundle" "VERIFIED:"
if [[ ! -e $release/$NAME.sig ]]; then pass "  and uploads nothing"; else flunk "  and uploads nothing"; fi
expect 1 "sign.sh refuses a signature that the published keys do not allow" \
  run_sign env APELORA_RELEASE_SIGNING_KEY="$work/keys/other" APELORA_RELEASE_SIGNERS="$signers" "${sign[@]}" "$TAG" --apply
if [[ ! -e $release/$NAME.sig ]]; then pass "  and uploads nothing"; else flunk "  and uploads nothing"; fi
expect 0 "--apply signs and uploads the signature" \
  run_sign env APELORA_RELEASE_SIGNING_KEY="$work/keys/release" APELORA_RELEASE_SIGNERS="$signers" "${sign[@]}" "$TAG" --apply
if [[ -s $release/$NAME.sig ]]; then pass "  $NAME.sig is on the release"; else flunk "  $NAME.sig is on the release"; fi
expect 0 "a second run leaves a signed bundle alone" \
  run_sign env APELORA_RELEASE_SIGNING_KEY="$work/keys/release" APELORA_RELEASE_SIGNERS="$signers" "${sign[@]}" "$TAG" --apply
says "  and says it is signed already" "already signed"

echo "== Checking (scripts/release/verify.sh), as an administrator downloads the release"
dl=$work/download
mkdir -p "$dl"
cp "$release/$NAME.tar.gz" "$release/$NAME.sig" "$dl/"
expect 0 "a signed bundle with its .sig next to it verifies" "${verify[@]}" "$dl/$NAME.tar.gz" "$signers"
says "  and names the signer" "signed by apelora-release (apelora-release)"
expect 0 "the signature can also be given as an argument" "${verify[@]}" "$dl/$NAME.tar.gz" "$signers" "$dl/$NAME.sig"
mkdir -p "$work/unpacked" && tar -xzf "$dl/$NAME.tar.gz" -C "$work/unpacked"
expect 0 "an unpacked bundle verifies with the .sig next to its directory" \
  "${verify[@]}" "$work/unpacked/$NAME" "$signers" "$dl/$NAME.sig"

# Missing signature.
nosig=$work/nosig
mkdir -p "$nosig" && cp "$dl/$NAME.tar.gz" "$nosig/"
expect 1 "a bundle without its .sig is refused" "${verify[@]}" "$nosig/$NAME.tar.gz" "$signers"
says "  and the message says how to get the signature" "download $NAME.sig from the same release page"

# Tampered: a program changed after signing, its checksum list left as it was.
tamper=$work/tamper
make_tree "$work/build-tampered/$NAME" evil-api
cp "$work/build/$NAME/SHA256SUMS" "$work/build-tampered/$NAME/SHA256SUMS"
mkdir -p "$tamper"
pack "$work/build-tampered/$NAME" "$tamper/$NAME.tar.gz"
cp "$dl/$NAME.sig" "$tamper/"
expect 1 "a bundle whose program changed after signing is refused" "${verify[@]}" "$tamper/$NAME.tar.gz" "$signers"
says "  because the program no longer matches its checksum" "bin/apelora-control-plane does not match its checksum"

# Tampered: the program and its checksum line both changed, so the list no longer matches the signature.
make_tree "$work/build-tampered/$NAME" evil-api
pack "$work/build-tampered/$NAME" "$tamper/$NAME.tar.gz"
expect 1 "a bundle whose checksum list changed after signing is refused" "${verify[@]}" "$tamper/$NAME.tar.gz" "$signers"
says "  because the signature does not match" "the signature on SHA256SUMS does not match"

# A key that is not in allowed_signers.
other_sig=$work/other-sig
mkdir -p "$other_sig"
cp "$dl/$NAME.tar.gz" "$other_sig/"
cp "$work/build/$NAME/SHA256SUMS" "$other_sig/SHA256SUMS"
ssh-keygen -q -Y sign -f "$work/keys/other" -n apelora-release "$other_sig/SHA256SUMS" 2>/dev/null
mv "$other_sig/SHA256SUMS.sig" "$other_sig/$NAME.sig"
expect 1 "a bundle signed by a key that is not allowed is refused" "${verify[@]}" "$other_sig/$NAME.tar.gz" "$signers"

# A link inside the archive.
linky=$work/linky
mkdir -p "$linky"
cp -R "$work/build/$NAME" "$linky/"
ln -s /etc/passwd "$linky/$NAME/docs/passwd"
pack "$linky/$NAME" "$linky/$NAME.tar.gz"
cp "$dl/$NAME.sig" "$linky/"
expect 1 "an archive that holds a link is refused" "${verify[@]}" "$linky/$NAME.tar.gz" "$signers"

# The documentation's placeholder copied as if it were a key.
printf 'apelora-release namespaces="apelora-release" sk-ssh-ed25519@openssh.com PLACEHOLDER-NOT-A-KEY\n' >"$work/placeholder_signers"
expect 1 "an allowed_signers file holding the placeholder is refused" \
  "${verify[@]}" "$dl/$NAME.tar.gz" "$work/placeholder_signers"
says "  and says where the real keys are" "SECURITY.md"

echo "== Refusals while signing"
cp "$tamper/$NAME.tar.gz" "$release/$NAME.tar.gz"
expect 1 "sign.sh refuses a download that does not match the release's checksum" \
  run_sign env APELORA_RELEASE_SIGNING_KEY="$work/keys/release" APELORA_RELEASE_SIGNERS="$signers" "${sign[@]}" "$TAG" --replace
says "  and signs nothing" "nothing signed"
(cd "$release" && sum "$NAME.tar.gz" >"SHA256SUMS-services-$ARCH")
expect 1 "sign.sh refuses a bundle whose attestation does not verify" \
  run_sign env APELORA_RELEASE_SIGNING_KEY="$work/keys/release" APELORA_RELEASE_SIGNERS="$signers" "${sign[@]}" "$TAG" --replace
says "  and signs nothing" "nothing signed"
if cmp -s "$release/$NAME.sig" "$dl/$NAME.sig"; then pass "  the published signature is unchanged"; else flunk "  the published signature is unchanged"; fi

echo "== Installing (scripts/ops/upgrade.sh) from the archive and its signature"
prefix=$work/prefix
backup=$work/apelora-db.dump
mkdir -p "$prefix/bin" "$prefix/web/studio" "$prefix/web/console"
printf 'old-api\n' >"$prefix/bin/apelora-control-plane"
printf 'old-worker\n' >"$prefix/bin/apelora-deployment-worker"
printf 'old-studio\n' >"$prefix/web/studio/index.html"
printf 'old-console\n' >"$prefix/web/console/index.html"
printf 'dump\n' >"$backup"
expect 1 "upgrade.sh refuses a bundle archive without its .sig" \
  env BUNDLE="$nosig/$NAME.tar.gz" PREFIX="$prefix" BACKUP="$backup" "${upgrade[@]}"
says "  and says how to get the signature" "Download $NAME.sig from the same release page"
expect 1 "upgrade.sh refuses a tampered bundle archive" \
  env APPLY=1 APELORA_SIGNERS="$signers" BUNDLE="$tamper/$NAME.tar.gz" PREFIX="$prefix" BACKUP="$backup" "${upgrade[@]}"
if [[ $(cat "$prefix/bin/apelora-control-plane") == old-api ]]; then pass "  and leaves the installation unchanged"; else flunk "  and leaves the installation unchanged"; fi
expect 0 "the dry run reads the version from the archive" \
  env BUNDLE="$dl/$NAME.tar.gz" PREFIX="$prefix" BACKUP="$backup" "${upgrade[@]}"
says "  version shown" "version in this bundle: $TAG"
expect 0 "upgrade.sh installs a signed bundle archive" \
  env APPLY=1 APELORA_SIGNERS="$signers" BUNDLE="$dl/$NAME.tar.gz" PREFIX="$prefix" BACKUP="$backup" "${upgrade[@]}"
if [[ $(cat "$prefix/bin/apelora-control-plane") == new-api ]]; then pass "  control plane replaced"; else flunk "  control plane replaced"; fi
if [[ $(cat "$prefix/bin/apelora-dns") == new-dns ]]; then pass "  name resolver copied"; else flunk "  name resolver copied"; fi
if [[ $(cat "$prefix/previous/bin/apelora-control-plane") == old-api ]]; then pass "  previous control plane kept"; else flunk "  previous control plane kept"; fi
if grep -qx "bundle: $NAME.tar.gz" "$prefix/upgrade-record"; then pass "  record names the bundle"; else flunk "  record names the bundle"; fi

echo "== The published release keys (SECURITY.md and the install guide)"
published() {
  # The install guide indents the block inside a list item.
  sed -n '/<!-- apelora-release-signers:start -->/,/<!-- apelora-release-signers:end -->/p' "$1" |
    sed -E 's/^[[:space:]]+//' | grep -vE '^(<!--|```|$)' || true
}
sec=$(published "$root/SECURITY.md")
guide=$(published "$root/docs/guides/installing-apelora.md")
if [[ -n $sec ]]; then pass "SECURITY.md has a release-keys block"; else flunk "SECURITY.md has a release-keys block"; fi
if [[ $sec == "$guide" ]]; then pass "the install guide shows the same keys as SECURITY.md"; else flunk "the install guide shows the same keys as SECURITY.md"; fi
while IFS= read -r line; do
  [[ -n $line ]] || continue
  if [[ $line != *'namespaces="apelora-release"'* ]]; then flunk "every key is limited to the apelora-release namespace: $line"; continue; fi
  key=$(sed -E 's/^[^ ]+ namespaces="apelora-release" //' <<<"$line")
  if [[ $line == *PLACEHOLDER-NOT-A-KEY* ]]; then
    # Until the owner publishes the key: a placeholder nobody can mistake for one.
    if [[ $line != *AAAA* ]] && ! ssh-keygen -l -f <(printf '%s\n' "$key") >/dev/null 2>&1; then
      pass "placeholder is marked and is not a key"
    else
      flunk "placeholder is marked and is not a key: $line"
    fi
  elif ssh-keygen -l -f <(printf '%s\n' "$key") >/dev/null 2>&1; then
    pass "published key parses: $(cut -d' ' -f1 <<<"$line") $(cut -d' ' -f3 <<<"$line")"
  else
    flunk "published key parses: $line"
  fi
done <<<"$sec"

echo
if [[ $fails -eq 0 ]]; then echo "signing self-test: all checks passed"; exit 0; fi
echo "signing self-test: $fails failed" >&2
exit 1
