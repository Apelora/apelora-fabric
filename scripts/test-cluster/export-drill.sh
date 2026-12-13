#!/opt/homebrew/bin/bash
# SPDX-License-Identifier: AGPL-3.0-only
# Volume export drill on the disposable test cluster (ADR 0028, REAL INCUS TESTED): runs the
# ignored test `a_volume_is_exported_encrypted_and_restored_from_the_export`. A container with a
# volume writes a marker; the volume is backed up, the backup exported encrypted with age to a
# directory, shown unreadable with another key, decrypted with the drill's key, imported as a new
# volume in the backup pool and restored into the container's volume, which reads the marker again.
#
#   export-drill.sh plan [directory|object-store]   # default: print every step, change nothing
#   export-drill.sh run  [directory|object-store]   # do it
#
# With `object-store` the export goes to an S3-compatible object store instead (amendment 1 of
# ADR 0028; test `a_volume_is_exported_to_an_object_store_write_once_and_restored_from_it`): the
# drill downloads the version the export recorded, shows that the store refuses to delete it, to
# shorten its retention and to change it, then decrypts, imports and restores as above. The store
# is yours: set APELORA_EXPORT_STORE_URL, APELORA_EXPORT_STORE_BUCKET (a bucket made with object
# lock on), APELORA_EXPORT_STORE_ACCESS_KEY_FILE, APELORA_EXPORT_STORE_SECRET_KEY_FILE and
# APELORA_EXPORT_RETAIN_DAYS (use 1: the drill's objects cannot be deleted before it ends). Use a
# disposable store, never one that holds real exports or costs money. Over https, a store whose
# certificate comes from your own authority needs APELORA_CA_BUNDLE, the authority's PEM file, as
# the worker needs it in production (ADR 0028 amendment 2); the plan says what the drill trusts.
# A throwaway authority and a store over https on this machine: docs/development/TEST-CLUSTER.md.
#
# Needs: source ~/.config/apelora/test-cluster/env; DATABASE_URL of a scratch PostgreSQL (the
# test makes a database of its own in it); age and age-keygen on this machine. The drill's age
# key, the export directory and the import directory are made in a fresh temporary directory
# and deleted at the end. Everything in Incus is named apl-ex-<random> and deleted by the test.
# The only lasting change is `restricted.backups=allow` on the deploy project, which up.sh sets
# too; the backup pool is made by backup-pool.sh if missing.
set -euo pipefail

MODE=${1:-plan}
TARGET=${2:-directory}
VM=${APELORA_TEST_VM:-apelora-incus}
PROJECT=${APELORA_DEPLOY_PROJECTS:-apelora}
PROJECT=${PROJECT%%,*}
POOL=${APELORA_TEST_BACKUP_POOL:-backup}
repo=$(cd "$(dirname "$0")/../.." && pwd)
incus() { limactl shell --workdir / "$VM" sudo incus "$@" </dev/null; }
fail() { echo "FAIL: $*" >&2; exit 1; }

case $MODE in
  plan|run) ;;
  *) echo "usage: $0 plan|run [directory|object-store]" >&2; exit 2 ;;
esac
case $TARGET in
  directory) TEST=a_volume_is_exported_encrypted_and_restored_from_the_export ;;
  object-store)
    TEST=a_volume_is_exported_to_an_object_store_write_once_and_restored_from_it
    for v in APELORA_EXPORT_STORE_URL APELORA_EXPORT_STORE_BUCKET APELORA_EXPORT_STORE_ACCESS_KEY_FILE \
             APELORA_EXPORT_STORE_SECRET_KEY_FILE APELORA_EXPORT_RETAIN_DAYS; do
      [[ -n ${!v:-} ]] || fail "object-store: set $v (see the comment at the top)"
    done
    [[ -z ${APELORA_EXPORT_DIR:-} ]] || fail "object-store: unset APELORA_EXPORT_DIR (exports go to one place)"
    case $APELORA_EXPORT_STORE_URL in
      https://*)
        if [[ -n ${APELORA_CA_BUNDLE:-} ]]; then
          [[ -r $APELORA_CA_BUNDLE ]] || fail "APELORA_CA_BUNDLE: cannot read $APELORA_CA_BUNDLE"
          trust="https; the store's certificate must come from the system's authorities or the $(grep -c 'BEGIN CERTIFICATE' "$APELORA_CA_BUNDLE") in APELORA_CA_BUNDLE ($APELORA_CA_BUNDLE), and name the store's host"
        else
          trust="https; the store's certificate must come from one of the system's authorities (APELORA_CA_BUNDLE is not set) and name the store's host"
        fi
        ;;
      http://127.0.0.1*|http://localhost*|http://\[::1\]*) trust="plain http to a loopback address: no certificate checked" ;;
      *) fail "APELORA_EXPORT_STORE_URL: use https (plain http only to a loopback address)" ;;
    esac
    ;;
  *) echo "usage: $0 plan|run [directory|object-store]" >&2; exit 2 ;;
esac
[[ -n ${APELORA_INCUS_URL:-} ]] || fail "source ~/.config/apelora/test-cluster/env first"
[[ -n ${DATABASE_URL:-} ]] || fail "set DATABASE_URL to a scratch PostgreSQL"
{ command -v age && command -v age-keygen; } >/dev/null || fail "install age (macOS: brew install age)"

echo "Volume export drill ($MODE, to a$([[ $TARGET == object-store ]] && echo "n object store" || echo " directory")) on project $PROJECT, backup pool $POOL"
echo "== instances on the cluster now (left alone; the drill uses apl-ex-* names only)"
incus list --all-projects -f csv -c ensL
leftover=$(incus list --all-projects -f csv -c n | grep '^apl-ex-' || true)
[[ -z $leftover ]] || fail "instances named apl-ex-* exist already: $leftover"

if [[ $TARGET == object-store ]]; then
  where="object store ${APELORA_EXPORT_STORE_URL} ($trust), bucket ${APELORA_EXPORT_STORE_BUCKET} (object lock checked by the worker), retention ${APELORA_EXPORT_RETAIN_DAYS} day(s); credentials from the two files named, never printed"
  left_in_store="the drill's objects stay in the bucket until their retention ends (that is what is tested)"
else
  where="export/ (0700, holding .apelora-export-target)"
  left_in_store="nothing outside the temporary directory"
fi
steps=(
  "backup pool $POOL: $(incus storage show "$POOL" >/dev/null 2>&1 && echo present || echo 'missing: scripts/test-cluster/backup-pool.sh makes it')"
  "project $PROJECT: restricted.backups=allow (now: $(incus project get "$PROJECT" restricted.backups || true))"
  "local: a temporary directory with import/ (0700) and an age key pair; exports to $where"
  "cargo test -p apelora-deployment-worker --test real_incus $TEST -- --ignored --nocapture"
  "afterwards: no apl-ex-* instance or volume left; the temporary directory deleted; $left_in_store"
)
printf '  %s\n' "${steps[@]}"
[[ $MODE == run ]] || { echo "plan only: nothing changed (run with: $0 run $TARGET)"; exit 0; }

incus storage show "$POOL" >/dev/null 2>&1 || bash "$repo/scripts/test-cluster/backup-pool.sh" "$POOL"
incus project set "$PROJECT" restricted.backups=allow

work=$(mktemp -d "${TMPDIR:-/tmp}/apelora-export-drill.XXXXXX")
trap 'rm -rf "$work"' EXIT
mkdir -m 0700 "$work/export" "$work/import" "$work/keys"
: > "$work/export/.apelora-export-target"
age-keygen -o "$work/keys/identity" 2>/dev/null
age-keygen -y "$work/keys/identity" > "$work/keys/recipients"

[[ $TARGET == object-store ]] || export APELORA_EXPORT_DIR=$work/export
export APELORA_EXPORT_AGE_RECIPIENTS=$work/keys/recipients
export APELORA_IMPORT_DIR=$work/import
export APELORA_TEST_AGE_IDENTITY=$work/keys/identity
export APELORA_TEST_BACKUP_POOL=$POOL
start=$(date +%s)
(cd "$repo" && cargo test -q -p apelora-deployment-worker --test real_incus \
  "$TEST" -- --ignored --nocapture --test-threads 1)
echo "drill took $(( $(date +%s) - start )) s"

echo "== left behind (expected: nothing)"
left=$(incus list --all-projects -f csv -c n | grep '^apl-ex-' || true)
vols=$(incus storage volume list --all-projects -f csv -c pn 2>/dev/null | grep 'apl-ex-' || true)
[[ -z $left && -z $vols ]] || fail "left behind: $left $vols"
echo "nothing: the drill's instances and volumes are gone"
