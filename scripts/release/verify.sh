#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# Checks an Apelora release bundle offline (ADR 0010): the signature on SHA256SUMS against an
# allowed-signers file, then every file's checksum, and that the bundle holds no file the
# checksums do not list. Changes nothing outside a temporary directory.
#
#   scripts/release/verify.sh apelora-bundle-<tag>-<arch>.tar.gz allowed_signers
#   scripts/release/verify.sh apelora-bundle-<tag>-<arch>.tar.gz allowed_signers <signature>
#   scripts/release/verify.sh dist/apelora-<version>/ allowed_signers [<signature>]
#
# The signature is a detached signature of the bundle's SHA256SUMS (ssh-keygen -Y sign,
# namespace apelora-release). Where it is looked for, in order:
#   1. the third argument;
#   2. for an archive, the file next to it with .tar.gz replaced by .sig (a published release's
#      apelora-bundle-<tag>-<arch>.sig, which a maintainer adds with scripts/release/sign.sh);
#   3. SHA256SUMS.sig inside the bundle (a bundle signed by bundle.sh itself).
# An unsigned bundle is never accepted.
#
# From an archive, only SHA256SUMS is unpacked before its signature is checked; the rest is
# unpacked into a temporary directory afterwards, and only plain files and directories under
# one apelora-<name>/ directory are allowed.
#
# allowed_signers holds one line per trusted release key, in OpenSSH's format:
#   apelora-release namespaces="apelora-release" sk-ssh-ed25519@openssh.com AAAA...
# The project's keys are published in SECURITY.md (docs/development/RELEASE-SIGNING.md).
# Exit status 0 only when everything checks.
set -euo pipefail

if [[ ${BASH_VERSINFO[0]} -lt 4 && -x /opt/homebrew/bin/bash && -z ${APELORA_REEXEC:-} ]]; then
  APELORA_REEXEC=1 exec /opt/homebrew/bin/bash "$0" "$@"
fi

NAMESPACE=apelora-release
# The documentation's stand-in for the project key, until the owner publishes the real one.
PLACEHOLDER="PLACEHOLDER-NOT-A-KEY"
fail() { echo "NOT VERIFIED: $*" >&2; exit 1; }
[[ $# -eq 2 || $# -eq 3 ]] || { echo "usage: $0 <bundle.tar.gz | bundle directory> <allowed_signers> [<signature>]" >&2; exit 2; }
BUNDLE=$1
SIGNERS=$2
SIG=${3:-}
[[ -r $SIGNERS ]] || fail "cannot read $SIGNERS"
if grep -q "$PLACEHOLDER" "$SIGNERS"; then
  fail "$SIGNERS holds the documentation's placeholder, not a key. Copy the release keys published in SECURITY.md instead"
fi
command -v ssh-keygen >/dev/null || fail "ssh-keygen is needed"
if command -v sha256sum >/dev/null; then sum() { sha256sum "$@"; }
elif command -v shasum >/dev/null; then sum() { shasum -a 256 "$@"; }
else fail "sha256sum or shasum is needed"; fi

TMP=
# (An `&&` here would make the script exit 1 when there is no temporary directory.)
cleanup() { if [[ -n $TMP ]]; then rm -rf "$TMP"; fi; }
trap cleanup EXIT

unsigned() {
  fail "$1 is not signed: no signature was given, there is no $2 next to it and no SHA256SUMS.sig inside. An unsigned bundle is never accepted.
  A release's bundle is signed by a maintainer after the release is published: download $(basename "$2") from the same release page, put it next to the bundle and run this again.
  If the release has no .sig yet, wait for it, or upgrade by hand from the release archives (docs/guides/installing-apelora.md, Upgrading Apelora)."
}

if [[ -n $SIG ]]; then
  [[ -f $SIG ]] || fail "the signature $SIG does not exist"
fi

if [[ -f $BUNDLE ]]; then
  # An archive from outside is untrusted: only plain files and directories under one top
  # directory, no absolute paths and no "..", before anything is extracted.
  listing=$(tar -tvzf "$BUNDLE") || fail "$BUNDLE is not a readable .tar.gz"
  if grep -qvE '^[-d]' <<< "$listing"; then fail "the archive holds links or special files"; fi
  names=$(tar -tzf "$BUNDLE")
  if grep -qE '(^/|(^|/)\.\.(/|$))' <<< "$names"; then fail "the archive holds unsafe paths"; fi
  top=$(cut -d/ -f1 <<< "$names" | sort -u)
  [[ $(wc -l <<< "$top") -eq 1 && $top =~ ^apelora-[A-Za-z0-9._+-]+$ ]] || fail "the archive must hold one apelora-<name>/ directory"
  grep -qxF "$top/SHA256SUMS" <<< "$names" || fail "SHA256SUMS is missing"
  beside=${BUNDLE%.tar.gz}.sig
  if [[ -z $SIG && -f $beside ]]; then SIG=$beside; fi
  if [[ -z $SIG ]] && ! grep -qxF "$top/SHA256SUMS.sig" <<< "$names"; then unsigned "$BUNDLE" "$beside"; fi
  TMP=$(mktemp -d)
  mkdir "$TMP/checked" "$TMP/unpacked"
  # Only the checksum list (and a signature inside, if that is the one used) before the
  # signature is checked.
  if [[ -z $SIG ]]; then
    tar -xzf "$BUNDLE" -C "$TMP/checked" --no-same-owner "$top/SHA256SUMS" "$top/SHA256SUMS.sig"
    SIG=$TMP/checked/$top/SHA256SUMS.sig
  else
    tar -xzf "$BUNDLE" -C "$TMP/checked" --no-same-owner "$top/SHA256SUMS"
  fi
  SUMS=$TMP/checked/$top/SHA256SUMS
  DIR=
elif [[ -d $BUNDLE ]]; then
  DIR=$(cd "$BUNDLE" && pwd -P)
  SUMS=$DIR/SHA256SUMS
  [[ -f $SUMS ]] || fail "SHA256SUMS is missing"
  if [[ -z $SIG && -f $DIR.sig ]]; then SIG=$DIR.sig; fi
  if [[ -z $SIG ]]; then
    [[ -f $DIR/SHA256SUMS.sig ]] || unsigned "$BUNDLE" "$DIR.sig"
    SIG=$DIR/SHA256SUMS.sig
  fi
else
  fail "$BUNDLE does not exist"
fi
[[ -f $SUMS && ! -L $SUMS ]] || fail "SHA256SUMS is missing"

# 1. Who signed it, and is that key allowed to sign Apelora releases?
principal=$(ssh-keygen -Y find-principals -s "$SIG" -f "$SIGNERS" 2>/dev/null | head -1) ||
  fail "SHA256SUMS is signed by a key that is not in $SIGNERS"
[[ -n $principal ]] || fail "SHA256SUMS is signed by a key that is not in $SIGNERS"
ssh-keygen -Y verify -f "$SIGNERS" -I "$principal" -n "$NAMESPACE" -s "$SIG" < "$SUMS" >/dev/null 2>&1 ||
  fail "the signature on SHA256SUMS does not match (changed after signing, or not signed for $NAMESPACE)"

# Only now is the rest of an archive unpacked, into the temporary directory.
if [[ -z $DIR ]]; then
  tar -xzf "$BUNDLE" -C "$TMP/unpacked" --no-same-owner
  DIR=$TMP/unpacked/$top
  # The list just unpacked must be the one whose signature was checked (the archive could
  # have changed between the two reads).
  cmp -s "$DIR/SHA256SUMS" "$SUMS" || fail "SHA256SUMS changed while it was being checked"
fi
cd "$DIR"

# 2. Every listed file has its checksum; the list names only safe relative paths.
n=0
listed=$(mktemp)
while IFS= read -r line; do
  [[ $line =~ ^([0-9a-f]{64})\ [\ *](.+)$ ]] || fail "SHA256SUMS has a malformed line: $line"
  want=${BASH_REMATCH[1]}
  file=${BASH_REMATCH[2]}
  [[ $file != /* && ! $file =~ (^|/)\.\.(/|$) ]] || fail "SHA256SUMS names an unsafe path: $file"
  [[ -f $file && ! -L $file ]] || fail "$file is missing"
  got=$(sum "$file" | cut -d' ' -f1)
  [[ $got == "$want" ]] || fail "$file does not match its checksum"
  echo "$file" >> "$listed"
  n=$((n + 1))
done < SHA256SUMS

# 3. Nothing else is in the bundle.
extra=$(find . \( -type f -o -type l \) ! -name SHA256SUMS ! -name SHA256SUMS.sig | sed 's|^\./||' | LC_ALL=C sort | comm -23 - <(LC_ALL=C sort "$listed"))
rm -f "$listed"
[[ -z $extra ]] || fail "files not listed in SHA256SUMS: $(tr '\n' ' ' <<< "$extra")"

echo "VERIFIED: $n files match SHA256SUMS, signed by $principal ($NAMESPACE)"
