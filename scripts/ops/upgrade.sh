#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# Stages an upgrade of Apelora's own binaries and web files, and can put the previous
# copies back. Dry-run unless APPLY=1. It only writes under PREFIX. It never stops or
# starts systemd: the plan prints those commands for the operator (docs/runbooks/offline-update.md).
#
#   BUNDLE=/srv/apelora-releases/apelora-bundle-<tag>-<arch>.tar.gz PREFIX=/usr/local/share/apelora \
#     BACKUP=/srv/apelora-backups/apelora-db-<ts>.dump scripts/ops/upgrade.sh
#   APPLY=1 APELORA_SIGNERS=/etc/apelora/allowed_signers … scripts/ops/upgrade.sh
#   APPLY=1 ROLLBACK=1 PREFIX=/usr/local/share/apelora scripts/ops/upgrade.sh
#
# BUNDLE is a release's bundle archive (apelora-bundle-<tag>-<arch>.tar.gz) with its detached
# signature next to it (apelora-bundle-<tag>-<arch>.sig, or SIG=<path>), or an unpacked bundle
# directory signed inside (SHA256SUMS.sig) or by SIG. APPLY copies the archive and the signature
# into a private temporary directory, checks them there with scripts/release/verify.sh against
# APELORA_SIGNERS before anything is unpacked, unpacks, checks the unpacked files again, and
# copies nothing when a check fails. An unsigned bundle is refused. PREFIX is where this
# installation keeps bin/ and web/ (not the systemd unit paths; copy onwards from here).
# BACKUP is the database dump taken before APPLY. Migrations cannot be undone, so the dump
# is the database half of the rollback; this script does not restore PostgreSQL. It does not
# run migrations either: the plan names `apelora-control-plane migrate`, which the operator runs
# with the database owner's connection between stopping and starting the services (ADR 0023).
# Exit status: 0 plan or apply done; 1 refused; 2 usage.
set -euo pipefail

if [[ ${BASH_VERSINFO[0]} -lt 4 && -x /opt/homebrew/bin/bash && -z ${APELORA_REEXEC:-} ]]; then
  APELORA_REEXEC=1 exec /opt/homebrew/bin/bash "$0" "$@"
fi

die() { echo "upgrade: $*" >&2; exit 1; }
usage() { echo "usage: BUNDLE=… PREFIX=… BACKUP=… [APPLY=1] [ROLLBACK=1] $0" >&2; exit 2; }

ROOT=$(cd "$(dirname "$0")/../.." && pwd -P)
APPLY=${APPLY:-0}
ROLLBACK=${ROLLBACK:-0}
BUNDLE=${BUNDLE:-}
SIG=${SIG:-}
PREFIX=${PREFIX:-}
BACKUP=${BACKUP:-}
[[ $APPLY == 0 || $APPLY == 1 ]] || usage
[[ $ROLLBACK == 0 || $ROLLBACK == 1 ]] || usage

abs_dir() {
  local p=$1
  [[ $p == /* ]] || die "$2 must be an absolute path"
  [[ -d $p ]] || die "$2 does not exist: $p"
  (cd "$p" && pwd -P)
}

WORK=
cleanup() { if [[ -n $WORK ]]; then rm -rf "$WORK"; fi; }
trap cleanup EXIT

# The files upgrade.sh copies; checked in an unpacked bundle before anything is copied.
check_tree() {
  local dir=$1 f
  for f in bin/apelora-control-plane bin/apelora-deployment-worker web/studio web/console BUILD-INFO; do
    [[ -e $dir/$f ]] || die "bundle is missing $f"
  done
  [[ -f $dir/bin/apelora-control-plane && -f $dir/bin/apelora-deployment-worker ]] || die "bundle binaries are not files"
}

unsigned() {
  die "$BUNDLE is not signed: there is no $1. An unsigned bundle is never installed.
  Download $(basename "$1") from the same release page and put it next to the bundle (or set SIG).
  If the release has no .sig yet, its maintainers have not signed it: wait for it, or upgrade by hand
  from the release archives (docs/guides/installing-apelora.md, Upgrading Apelora)."
}

need_bundle() {
  [[ -n $BUNDLE ]] || die "set BUNDLE to the release's bundle archive or an unpacked bundle directory"
  [[ $BUNDLE == /* ]] || die "BUNDLE must be an absolute path"
  if [[ -f $BUNDLE ]]; then
    ARCHIVE=1
    BUNDLE=$(cd "$(dirname "$BUNDLE")" && pwd -P)/$(basename "$BUNDLE")
    [[ $BUNDLE == *.tar.gz ]] || die "BUNDLE is a file but not a .tar.gz bundle archive"
    case $BUNDLE in "$ROOT"/*) die "BUNDLE is inside the repository; keep the release outside it" ;; esac
    if [[ -z $SIG ]]; then SIG=${BUNDLE%.tar.gz}.sig; fi
    [[ -f $SIG ]] || unsigned "$SIG"
    # The version, for the plan; read without unpacking. verify.sh checks the archive before
    # anything is unpacked for the install.
    local top
    top=$(tar -tzf "$BUNDLE" | cut -d/ -f1 | sort -u) || die "$BUNDLE is not a readable .tar.gz"
    [[ $(wc -l <<<"$top") -eq 1 && $top =~ ^apelora-[A-Za-z0-9._+-]+$ ]] || die "$BUNDLE must hold one apelora-<name>/ directory"
    version=$(tar -xzOf "$BUNDLE" "$top/BUILD-INFO" 2>/dev/null | sed -n 's/^version: //p' | head -1) || true
  else
    ARCHIVE=0
    BUNDLE=$(abs_dir "$BUNDLE" BUNDLE)
    case $BUNDLE/ in "$ROOT"/*) die "BUNDLE is inside the repository; unpack the release outside it" ;; esac
    if [[ -n $SIG ]]; then [[ -f $SIG ]] || die "SIG does not exist: $SIG"; fi
    check_tree "$BUNDLE"
    version=$(sed -n 's/^version: //p' "$BUNDLE/BUILD-INFO" | head -1)
  fi
  [[ -n $version ]] || die "BUILD-INFO has no version line"
}

# Copies bin/ and web/ into a temporary directory next to the target, then renames them into
# place, so a copy that fails half way (a full disk) never leaves the target half empty: it keeps
# the old files, and the temporary directory is removed.
staging="" staging_to=""
copy_tree() {
  local from=$1 to=$2 d
  mkdir -p "$to"
  staging_to=$to
  staging=$(mktemp -d "$to/.upgrade-staging.XXXXXX")
  mkdir -p "$staging/bin" "$staging/web"
  cp -p "$from/bin/apelora-control-plane" "$from/bin/apelora-deployment-worker" "$staging/bin/"
  # The name resolver the worker copies into applications; bundles before it was added lack it.
  if [[ -f $from/bin/apelora-dns ]]; then cp -p "$from/bin/apelora-dns" "$staging/bin/"; fi
  cp -R "$from/web/studio" "$from/web/console" "$staging/web/"
  for d in bin web; do
    if [[ -e $to/$d ]]; then mv "$to/$d" "$staging/old-$d"; fi
    mv "$staging/$d" "$to/$d"
  done
  rm -rf "$staging"
  staging=""
}

# On any failure while copying: remove the half-made copy and say how to put the previous
# files back.
on_error() {
  local line=$1 d
  if [[ -n $staging ]]; then
    # A tree already moved aside goes back if its new copy did not take its place.
    for d in bin web; do
      if [[ ! -e $staging_to/$d && -e $staging/old-$d ]]; then mv "$staging/old-$d" "$staging_to/$d"; fi
    done
    rm -rf "$staging"
  fi
  echo "upgrade: failed at line $line. bin/ and web/ under $PREFIX are whole: the old copies or the new ones, never a mix." >&2
  if [[ -f $PREFIX/previous/bin/apelora-control-plane ]]; then
    echo "upgrade: to put the previous copies back: APPLY=1 ROLLBACK=1 PREFIX=$PREFIX $0" >&2
  fi
}

plan() {
  cat <<EOF
staged upgrade of Apelora (dry run; nothing is copied or stopped)
1. Back up the database first. Migrations cannot be undone; the dump is the rollback.
   Keep the file you will pass as BACKUP.
2. Check the bundle: scripts/release/verify.sh $BUNDLE <allowed_signers>${SIG:+ $SIG}
   version in this bundle: $version
3. Stop the worker, then the control plane:
   systemctl stop apelora-deployment-worker
   systemctl stop apelora-control-plane
4. APPLY=1 with this BUNDLE, PREFIX and BACKUP copies bin/ and web/ into PREFIX
   and keeps the previous copies in PREFIX/previous. Then install the programs from
   PREFIX/bin and the screens from PREFIX/web where the units and the web server use them.
5. Upgrade the tables with the new control plane, as the database owner
   (/etc/apelora/apelora.env on installations without migrate.env):
   bash -c 'set -a; . /etc/apelora/migrate.env; set +a; exec /usr/local/bin/apelora-control-plane migrate'
6. Start the control plane, then the worker:
   systemctl start apelora-control-plane
   systemctl start apelora-deployment-worker
7. Check that GET /api/v1/health reports version ${version#v} before treating the upgrade as done.
Rollback of the files: APPLY=1 ROLLBACK=1 PREFIX=$PREFIX
   Then restore the database from the dump taken in step 1, as the database owner,
   and start the old binaries. Releases up to v0.1.0-alpha.13 sign in as the owner.
   Running instances are not stopped by any of these steps.
EOF
}

if [[ $ROLLBACK == 1 ]]; then
  [[ $APPLY == 1 ]] || die "ROLLBACK=1 needs APPLY=1"
  [[ -n $PREFIX ]] || die "set PREFIX"
  PREFIX=$(abs_dir "$PREFIX" PREFIX)
  case $PREFIX/ in "$ROOT"/*) die "PREFIX is inside the repository" ;; esac
  [[ -f $PREFIX/previous/bin/apelora-control-plane && -f $PREFIX/previous/bin/apelora-deployment-worker ]] ||
    die "PREFIX/previous has no binaries to put back"
  set -E
  trap 'on_error $LINENO' ERR
  copy_tree "$PREFIX/previous" "$PREFIX"
  printf '%s\n' "rolled-back: $(date -u +%Y-%m-%dT%H:%M:%SZ)" >"$PREFIX/upgrade-record"
  echo "upgrade: restored bin/ and web/ from $PREFIX/previous"
  exit 0
fi

need_bundle
[[ -n $PREFIX ]] || die "set PREFIX to the installation directory (absolute, outside this repository)"
if [[ $APPLY == 0 ]]; then
  plan
  if [[ -z $BACKUP || ! -s $BACKUP ]]; then
    echo "upgrade: refused to apply until BACKUP is a non-empty database dump" >&2
    exit 1
  fi
  exit 0
fi

PREFIX=$(abs_dir "$PREFIX" PREFIX)
case $PREFIX/ in "$ROOT"/*) die "PREFIX is inside the repository" ;; esac
[[ -n $BACKUP && -s $BACKUP ]] || die "BACKUP must be a non-empty database dump taken before this upgrade"
[[ $BACKUP == /* ]] || die "BACKUP must be an absolute path"
[[ -n ${APELORA_SIGNERS:-} && -r $APELORA_SIGNERS ]] || die "set APELORA_SIGNERS to the allowed_signers file; an unchecked bundle is never installed"
verify=("$BASH" "$ROOT/scripts/release/verify.sh")
source_name=$(basename "$BUNDLE")
if [[ $ARCHIVE == 1 ]]; then
  # Check a private copy, so the files installed are the files checked.
  WORK=$(mktemp -d "${TMPDIR:-/tmp}/apelora-upgrade.XXXXXX")
  mkdir "$WORK/unpacked"
  cp "$BUNDLE" "$WORK/bundle.tar.gz"
  cp "$SIG" "$WORK/bundle.sig"
  "${verify[@]}" "$WORK/bundle.tar.gz" "$APELORA_SIGNERS" "$WORK/bundle.sig" || die "the bundle was not verified; nothing was copied"
  tar -xzf "$WORK/bundle.tar.gz" -C "$WORK/unpacked" --no-same-owner
  BUNDLE=$(find "$WORK/unpacked" -mindepth 1 -maxdepth 1 -type d)
  SIG=$WORK/bundle.sig
  check_tree "$BUNDLE"
fi
if [[ -n $SIG ]]; then
  "${verify[@]}" "$BUNDLE" "$APELORA_SIGNERS" "$SIG" || die "the bundle was not verified; nothing was copied"
else
  "${verify[@]}" "$BUNDLE" "$APELORA_SIGNERS" || die "the bundle was not verified; nothing was copied"
fi

set -E
trap 'on_error $LINENO' ERR
if [[ -f $PREFIX/bin/apelora-control-plane ]]; then
  copy_tree "$PREFIX" "$PREFIX/previous"
fi
copy_tree "$BUNDLE" "$PREFIX"
{
  echo "version: $version"
  echo "applied: $(date -u +%Y-%m-%dT%H:%M:%SZ)"
  echo "bundle: $source_name"
  echo "backup: $(basename "$BACKUP")"
} >"$PREFIX/upgrade-record"
echo "upgrade: installed $version under $PREFIX (previous copies in $PREFIX/previous when they existed)"
echo "upgrade: next, put the programs in place, run apelora-control-plane migrate as the database owner, then start the control plane and the worker"
