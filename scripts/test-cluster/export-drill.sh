#!/opt/homebrew/bin/bash
# SPDX-License-Identifier: AGPL-3.0-only
# Volume export drill on the disposable test cluster (ADR 0028, REAL INCUS TESTED): runs the
# ignored test `a_volume_is_exported_encrypted_and_restored_from_the_export`. A container with a
# volume writes a marker; the volume is backed up, the backup exported encrypted with age to a
# directory, shown unreadable with another key, decrypted with the drill's key, imported as a new
# volume in the backup pool and restored into the container's volume, which reads the marker again.
#
#   export-drill.sh plan    # default: print every step, change nothing
#   export-drill.sh run     # do it
#
# Needs: source ~/.config/apelora/test-cluster/env; DATABASE_URL of a scratch PostgreSQL (the
# test makes a database of its own in it); age and age-keygen on this machine. The drill's age
# key, the export directory and the import directory are made in a fresh temporary directory
# and deleted at the end. Everything in Incus is named apl-ex-<random> and deleted by the test.
# The only lasting change is `restricted.backups=allow` on the deploy project, which up.sh sets
# too; the backup pool is made by backup-pool.sh if missing.
set -euo pipefail

MODE=${1:-plan}
VM=${APELORA_TEST_VM:-apelora-incus}
PROJECT=${APELORA_DEPLOY_PROJECTS:-apelora}
PROJECT=${PROJECT%%,*}
POOL=${APELORA_TEST_BACKUP_POOL:-backup}
repo=$(cd "$(dirname "$0")/../.." && pwd)
incus() { limactl shell --workdir / "$VM" sudo incus "$@" </dev/null; }
fail() { echo "FAIL: $*" >&2; exit 1; }

case $MODE in
  plan|run) ;;
  *) echo "usage: $0 plan|run" >&2; exit 2 ;;
esac
[[ -n ${APELORA_INCUS_URL:-} ]] || fail "source ~/.config/apelora/test-cluster/env first"
[[ -n ${DATABASE_URL:-} ]] || fail "set DATABASE_URL to a scratch PostgreSQL"
command -v age >/dev/null && command -v age-keygen >/dev/null || fail "install age (macOS: brew install age)"

echo "Volume export drill ($MODE) on project $PROJECT, backup pool $POOL"
echo "== instances on the cluster now (left alone; the drill uses apl-ex-* names only)"
incus list --all-projects -f csv -c ensL
leftover=$(incus list --all-projects -f csv -c n | grep '^apl-ex-' || true)
[[ -z $leftover ]] || fail "instances named apl-ex-* exist already: $leftover"

steps=(
  "backup pool $POOL: $(incus storage show "$POOL" >/dev/null 2>&1 && echo present || echo 'missing: scripts/test-cluster/backup-pool.sh makes it')"
  "project $PROJECT: restricted.backups=allow (now: $(incus project get "$PROJECT" restricted.backups || true))"
  "local: a temporary directory with export/ (0700, holding .apelora-export-target), import/ (0700) and an age key pair"
  "cargo test -p apelora-deployment-worker --test real_incus a_volume_is_exported_encrypted_and_restored_from_the_export -- --ignored --nocapture"
  "afterwards: no apl-ex-* instance or volume left; the temporary directory deleted"
)
printf '  %s\n' "${steps[@]}"
[[ $MODE == run ]] || { echo "plan only: nothing changed (run with: $0 run)"; exit 0; }

incus storage show "$POOL" >/dev/null 2>&1 || bash "$repo/scripts/test-cluster/backup-pool.sh" "$POOL"
incus project set "$PROJECT" restricted.backups=allow

work=$(mktemp -d "${TMPDIR:-/tmp}/apelora-export-drill.XXXXXX")
trap 'rm -rf "$work"' EXIT
mkdir -m 0700 "$work/export" "$work/import" "$work/keys"
: > "$work/export/.apelora-export-target"
age-keygen -o "$work/keys/identity" 2>/dev/null
age-keygen -y "$work/keys/identity" > "$work/keys/recipients"

export APELORA_EXPORT_DIR=$work/export
export APELORA_EXPORT_AGE_RECIPIENTS=$work/keys/recipients
export APELORA_IMPORT_DIR=$work/import
export APELORA_TEST_AGE_IDENTITY=$work/keys/identity
export APELORA_TEST_BACKUP_POOL=$POOL
start=$(date +%s)
(cd "$repo" && cargo test -q -p apelora-deployment-worker --test real_incus \
  a_volume_is_exported_encrypted_and_restored_from_the_export -- --ignored --nocapture --test-threads 1)
echo "drill took $(( $(date +%s) - start )) s"

echo "== left behind (expected: nothing)"
left=$(incus list --all-projects -f csv -c n | grep '^apl-ex-' || true)
vols=$(incus storage volume list --all-projects -f csv -c pn 2>/dev/null | grep 'apl-ex-' || true)
[[ -z $left && -z $vols ]] || fail "left behind: $left $vols"
echo "nothing: the drill's instances and volumes are gone"
