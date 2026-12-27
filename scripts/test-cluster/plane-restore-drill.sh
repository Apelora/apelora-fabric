#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# The plane restore drill with the cluster attached (enterprise review A12): a plane (its own
# PostgreSQL, control plane and worker) deploys an application on the disposable test cluster;
# its database is backed up with scripts/ops/db-backup.sh; one more change is made after the
# backup; then the plane is lost at once (processes killed, database container removed). The
# plane is restored onto a fresh PostgreSQL by the steps of docs/runbooks/apelora-database-backup.md
# section 8, in their order and with the scripts the runbook names, while a client in the cluster
# keeps sending requests to the application's service address. It measures, from the loss:
# the restored database, the API ready, the worker ready, the first job that succeeds, and how many
# requests failed. The plane has Incus deploy identities of its own (restricted to the project
# apelora, like the lab's): the restore gives the restored plane a new one, removes the old one
# and runs `plane advance` (ADR 0027), as the runbook says. The lab's admin identity, which other
# runs share, is not rotated. It then checks section 9 (the replica made after the backup is not
# deleted on its own) and reconciles it on purpose, takes a new backup and drills it.
#
# Needs the disposable test cluster (TEST-CLUSTER.md) with OVN and at least three online members,
# Docker, jq, openssl, bash 4 and cargo. Mutates only the test cluster: names prd-*, the trusted
# identities apelora-prd-old and apelora-prd-new, and the plane record of the project apelora,
# which it takes over as every lab run does.
#   /opt/homebrew/bin/bash scripts/test-cluster/plane-restore-drill.sh plan   # checks, prints the steps, changes nothing
#   /opt/homebrew/bin/bash scripts/test-cluster/plane-restore-drill.sh run
# Settings: DRILL_API_ADDR (127.0.0.1:8188), DRILL_OLD_DB_PORT (15464), DRILL_NEW_DB_PORT (15465),
# DRILL_METRICS_ADDR (127.0.0.1:9484), DRILL_PG_IMAGE (postgres:18-alpine); DRILL_OCI_SERVER and
# DRILL_NGINX for the same NGINX from another registry when Docker Hub refuses with toomanyrequests,
# for example https://public.ecr.aws and docker/library/nginx@sha256:….
set -euo pipefail
((BASH_VERSINFO[0] >= 4)) || { echo "bash 4 or newer is required (on macOS: /opt/homebrew/bin/bash $0)" >&2; exit 2; }
mode=${1:-plan}
[[ $mode == plan || $mode == run ]] || { echo "usage: $0 plan|run" >&2; exit 2; }

here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../.." && pwd)
# shellcheck source=scripts/test-cluster/guard.sh
source "$here/guard.sh"
[[ $mode == plan ]] || no_installed_worker
APP=prd
API_ADDR=${DRILL_API_ADDR:-127.0.0.1:8188}
API=http://$API_ADDR/api/v1
OLD_PORT=${DRILL_OLD_DB_PORT:-15464}
NEW_PORT=${DRILL_NEW_DB_PORT:-15465}
METRICS=${DRILL_METRICS_ADDR:-127.0.0.1:9484}
IMAGE=${DRILL_PG_IMAGE:-postgres:18-alpine}
old_db=apelora-plane-old-$$
new_db=apelora-plane-new-$$
# shellcheck disable=SC1091
source "$HOME/.config/apelora/test-cluster/env"
unset DATABASE_URL

run=$(mktemp -d -t apelora-plane-drill)
log=$run/drill.log
say() { printf '%s %s\n' "$(date +%T)" "$*" | tee -a "$log"; }
pass() { say "PASS  $*"; }
fail() { say "FAIL  $*"; exit 1; }
member() { limactl shell --workdir / "$1" sudo bash -s 2>>"$log"; }
incus_() { echo "incus $* </dev/null" | member apelora-incus; }
api() { curl -sS -m 30 -H @- -H 'Content-Type: application/json' "$@" <<<"Authorization: Bearer $(cat "$run/token")"; }
clock() { perl -MTime::HiRes=time -e 'printf "%.1f\n", time'; }
since() { perl -e 'printf "%.1f\n", $ARGV[1] - $ARGV[0]' "$t0" "$1"; }
probe() {   # 8 requests to the service address from the client; prints the answering pages
  echo "incus exec $APP-client-01 --project apelora -- bash -c 'out=\"\"; for i in \$(seq 1 8); do r=\$(timeout 2 bash -c \"exec 3<>/dev/tcp/$1/80; printf \\\"GET / HTTP/1.0\\r\\n\\r\\n\\\" >&3; tail -1 <&3\" 2>/dev/null); out=\"\$out \${r:-FAIL}\"; done; echo \$out' </dev/null" | member apelora-incus
}
psql_in() { docker exec -i "$1" psql -U postgres -d apelora -At -v ON_ERROR_STOP=1 "${@:2}"; }   # as the superuser
wait_job() {   # wait_job <id> [tries of 1 s]: prints the final status
  local st=""
  for _ in $(seq 1 "${2:-300}"); do
    st=$(api "$API/jobs/$1" | jq -r .status)
    case "$st" in succeeded|failed|cancelled) break ;; esac
    sleep 1
  done
  echo "$st"
}

# --- Checks that change nothing ----------------------------------------------------------
members=$(incus_ cluster list --format csv -c ns)
online=$(echo "$members" | grep -c ONLINE || true)
left=$(incus_ list --project apelora -c n --format csv | grep "^$APP-" | tr '\n' ' ' || true)
others=$(incus_ list --project apelora -c n --format csv | grep -v "^$APP-" | tr '\n' ' ' || true)
mine=$(incus_ config trust list -f csv -c n | grep -x 'apelora-prd-old\|apelora-prd-new' | tr '\n' ' ' || true)
busy=""
for p in "${API_ADDR##*:}" "$OLD_PORT" "$NEW_PORT" "${METRICS##*:}"; do
  lsof -nP -iTCP:"$p" -sTCP:LISTEN >/dev/null 2>&1 && busy="$busy $p"
done
# A9 (a plane id and epoch recorded in Incus) adds an identity rotation before the restored plane
# starts; this build has no such step if the control plane has no command for it.
a9=no; grep -rqs 'plane_epoch\|plane-epoch\|PLANE_EPOCH' "$repo/services" "$repo/crates" && a9=yes
say "plane restore drill ($mode) — run directory $run"
say "members: $(echo "$members" | tr '\n' ' ')· instances of other runs in project apelora: ${others:-none}"
say "A9 (plane id and epoch in Incus) in this tree: $a9"
problems=""
[ "$online" -ge 3 ] || problems="$problems; fewer than three members online"
[ -z "$left" ] || problems="$problems; an earlier drill left $left(remove them first)"
[ -z "$mine" ] || problems="$problems; trusted identities named $mine exist already"
[ -z "$busy" ] || problems="$problems; ports in use:$busy"
# Every lab plane takes service addresses from the one routed range (198.18.100.0/28), each from
# its own database: two at once would hand out the same address.
lbs=""
for n in $(incus_ network list --project apelora --format csv -c nt | grep ',ovn$' | cut -d, -f1); do
  lbs="$lbs$(incus_ network load-balancer list "$n" --project apelora -c l --format csv | tr '\n' ' ')"
done
[ -z "$lbs" ] || problems="$problems; service addresses in use by another run: $lbs(wait for it to end)"
command -v docker >/dev/null && command -v jq >/dev/null && command -v openssl >/dev/null || problems="$problems; docker, jq and openssl are needed"
cat <<EOF | tee -a "$log"
Steps (runbook section 8 where it says so):
  plane    PostgreSQL $IMAGE on 127.0.0.1:$OLD_PORT (superuser postgres; owner apelora, services apelora_service,
           backups apelora_backup as in the install guide and the runbook's section 3),
           identity apelora-prd-old (restricted to apelora), migrate, plane advance --take-over,
           a one-day token, control plane on $API_ADDR, worker $APP-old-w1 (metrics $METRICS)
  deploy   $APP: client-01 and web-01 (two NGINX replicas, a service address); a client probe runs from here on
  backup   scripts/ops/db-backup.sh as apelora_backup (client tools in $IMAGE)
  after    web-01 scaled to three replicas: the backup does not know $APP-web-01-r3 (section 9)
  loss     t0: control plane and worker killed (kill -9), database container removed
  1-6      fresh PostgreSQL on 127.0.0.1:$NEW_PORT, roles, db-restore-new-host.sh, checks
  7        apelora-control-plane migrate as the owner (grants for apelora_service)
  8        identity apelora-prd-new made and trusted (restricted to apelora)
  9        identity apelora-prd-old removed from Incus
  10       control plane started: health and Incus connected
  11       plane advance (no --take-over): the restored plane becomes the newest copy
  12       jobs the backup recorded as pending or running, listed
  13       worker started: /readyz; then a deployment of the backed-up design, and its network job
  15       $APP-web-01-r3 still there after two supervisor passes; removed on purpose (removeMissing)
  16       new backup of the restored database, restore drill on it
  cleanup  $APP removed through the restored plane (or straight through Incus), containers removed
EOF
if [ "$mode" = plan ]; then
  [ -z "$problems" ] && say "plan: ready to run" || say "plan: not ready${problems}"
  rm -rf "$run"
  exit 0
fi
[ -z "$problems" ] || fail "not ready${problems}"

# --- Cleanup -------------------------------------------------------------------------------
pids=()
cleanup() {
  set +e
  say "cleanup"
  touch "$run/stop-watch"
  if [ -s "$run/token" ] && curl -s -m 2 -o /dev/null "$API/health"; then
    api -X POST -H "Idempotency-Key: prd-cleanup-$$" \
      -d '{"project":"apelora","document":{"apiVersion":"fabric.apelora/v1alpha1"},"modules":[],"connections":[],"removeMissing":true}' \
      "$API/applications/$APP/deployments" >/dev/null
    for _ in $(seq 1 36); do
      [ -z "$(incus_ list --project apelora -c n --format csv | grep "^$APP-")" ] && break
      sleep 5
    done
  fi
  for p in "${pids[@]}"; do kill "$p" 2>/dev/null; done
  # What the plane could not remove: only this drill's names.
  for i in $(incus_ list --project apelora -c n --format csv | grep "^$APP-"); do incus_ delete --force "$i" --project apelora; done
  if grep -qx "$APP" <<<"$(incus_ network list --project apelora -c n --format csv)"; then
    for lb in $(incus_ network load-balancer list "$APP" --project apelora -c l --format csv); do incus_ network load-balancer delete "$APP" "$lb" --project apelora; done
    incus_ network delete "$APP" --project apelora
  fi
  for acl in $(incus_ network acl list --project apelora -c n --format csv | grep "^$APP-"); do incus_ network acl delete "$acl" --project apelora; done
  for f in "$run"/*.fp; do
    [ -s "$f" ] || continue
    incus_ config trust remove "$(cat "$f")" >/dev/null 2>&1
  done
  echo "rm -f /tmp/apelora-prd-old.crt /tmp/apelora-prd-new.crt" | member apelora-incus
  docker rm -f "$old_db" "$new_db" >/dev/null 2>&1
  # The dumps hold token hashes and the audit trail of a throwaway plane: keep only their manifests.
  rm -f "$run"/backups/*.dump "$run/token" "$run"/*.pw "$run"/*.key
  say "left on the cluster: $(incus_ list --project apelora -c n --format csv | tr '\n' ' ')· identities named apelora-prd-*: $(incus_ config trust list -f csv -c n | grep '^apelora-prd-' | tr '\n' ' ')"
  say "log: $log"
}
trap cleanup EXIT
umask 077

# --- The plane before the loss ---------------------------------------------------------------
(cd "$repo" && cargo build -q -p apelora-control-plane -p apelora-deployment-worker)
cp_bin=$repo/target/debug/apelora-control-plane
worker_bin=$repo/target/debug/apelora-deployment-worker
for pw in super owner service backup; do openssl rand -hex 16 > "$run/$pw.pw"; done
url() { echo "postgres://$1:$(cat "$run/$2.pw")@127.0.0.1:$3/apelora"; }   # url <role> <pw file> <port>
pg_up() {   # pg_up <container> <port>: the superuser postgres, then step 4 as the install guide does it
  docker run -d --rm --name "$1" -p "127.0.0.1:$2:5432" -e POSTGRES_USER=postgres \
    -e POSTGRES_PASSWORD="$(cat "$run/super.pw")" "$IMAGE" >/dev/null
  # Over TCP: the image's first-start server listens on its socket only.
  for _ in $(seq 1 90); do docker exec "$1" psql -h 127.0.0.1 -U postgres -d postgres -c 'SELECT 1' >/dev/null 2>&1 && break; sleep 1; done
  docker exec -i "$1" psql -U postgres -d postgres -q -v ON_ERROR_STOP=1 <<SQL
CREATE ROLE apelora LOGIN PASSWORD '$(cat "$run/owner.pw")';
CREATE ROLE apelora_service LOGIN PASSWORD '$(cat "$run/service.pw")';
CREATE DATABASE apelora OWNER apelora;
SQL
}
backup_role() {   # backup_role <container>: the backup role of section 3, step 3 (CREATEDB for the drill)
  psql_in "$1" -q <<SQL
CREATE ROLE apelora_backup LOGIN CREATEDB PASSWORD '$(cat "$run/backup.pw")';
GRANT pg_read_all_data TO apelora_backup;
SQL
}
identity() {   # identity <name>: a new key and certificate, trusted for the project apelora only (runbook step 8)
  # Named curve: macOS LibreSSL otherwise writes explicit parameters, which Incus refuses. The
  # extensions make it X.509 v3, which Apelora requires of a client certificate.
  openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:secp384r1 -pkeyopt ec_param_enc:named_curve -nodes -days 1 \
    -subj "/CN=$1" -addext "basicConstraints=critical,CA:FALSE" -addext "extendedKeyUsage=clientAuth" \
    -keyout "$run/$1.key" -out "$run/$1.crt" 2>/dev/null
  openssl x509 -in "$run/$1.crt" -noout -fingerprint -sha256 | cut -d= -f2 | tr -d : | tr 'A-F' 'a-f' > "$run/$1.fp"
  limactl copy "$run/$1.crt" "apelora-incus:/tmp/$1.crt" 2>>"$log"
  incus_ config trust add-certificate "/tmp/$1.crt" --restricted --projects apelora --name "$1" >/dev/null
  [ "$(incus_ config trust list -f csv -c n | grep -cx "$1")" = 1 ] || fail "the identity $1 is not trusted"
}
plane_env=(APELORA_NETWORK_UPLINK=incusbr0 APELORA_SERVICE_ADDRESSES=198.18.100.0/28
  APELORA_DATABASE_MIGRATE_ON_START=0 RUST_LOG=info)
# The plane's current identity. The programs start as simple commands, not through a function, so
# that $! is the program itself and kill -9 reaches it.
id_env() { echo "APELORA_INCUS_CLIENT_CERT=$run/$id.crt"; echo "APELORA_INCUS_CLIENT_KEY=$run/$id.key"; }
start_cp() {   # start_cp <port> <log>
  local ids; mapfile -t ids < <(id_env)
  env "${ids[@]}" "${plane_env[@]}" DATABASE_URL="$(url apelora_service service "$1")" APELORA_API_ADDR="$API_ADDR" \
    "$cp_bin" >> "$2" 2>&1 &
  pids+=($!); echo $! > "$run/cp.pid"
}
start_worker() {   # start_worker <port> <id> <log>: the deploy identity only (TEST-CLUSTER.md)
  local ids; mapfile -t ids < <(id_env)
  env -u APELORA_INCUS_ADMIN_CLIENT_CERT -u APELORA_INCUS_ADMIN_CLIENT_KEY "${ids[@]}" "${plane_env[@]}" \
    DATABASE_URL="$(url apelora_service service "$1")" APELORA_WORKER_ID="$2" APELORA_WORKER_METRICS_ADDR="$METRICS" \
    "$worker_bin" >> "$3" 2>&1 &
  pids+=($!); echo $! > "$run/worker.pid"
}
migrate() { DATABASE_URL="$(url apelora owner "$1")" APELORA_DATABASE_SERVICE_ROLE=apelora_service "$cp_bin" migrate; }
advance() {   # advance <port> [--take-over]: the worker's environment (runbook step 11)
  local ids; mapfile -t ids < <(id_env)
  env -u APELORA_INCUS_ADMIN_CLIENT_CERT -u APELORA_INCUS_ADMIN_CLIENT_KEY "${ids[@]}" "${plane_env[@]}" \
    DATABASE_URL="$(url apelora_service service "$1")" "$cp_bin" plane advance "${@:2}"
}

id=apelora-prd-old
identity "$id"
pg_up "$old_db" "$OLD_PORT"
backup_role "$old_db"
migrate "$OLD_PORT" >> "$run/migrate-old.log" 2>&1 || fail "migrate on the first database failed (see $run/migrate-old.log)"
# The lab's earlier runs each had a plane of their own: this one takes the record over (ADR 0027).
advance "$OLD_PORT" --take-over >> "$run/advance-old.log" 2>&1 || fail "plane advance --take-over: $(tail -3 "$run/advance-old.log")"
out=$(DATABASE_URL="$(url apelora owner "$OLD_PORT")" "$cp_bin" token create --name "$APP" --role fabric-admin --expires-days 1 2>&1)
grep -o 'apl_[0-9a-f]\{64\}' <<<"$out" | tr -d '\n' > "$run/token"
[ -s "$run/token" ] || fail "no API token"
start_cp "$OLD_PORT" "$run/control-plane-old.log"
start_worker "$OLD_PORT" "$APP-old-w1" "$run/worker-old.log"
for _ in $(seq 1 60); do [ "$(curl -s -m 2 "$API/health" | jq -r .incus.connected 2>/dev/null)" = true ] && break; sleep 1; done
[ "$(curl -s -m 2 "$API/health" | jq -r .incus.connected)" = true ] || fail "the first control plane is not connected to Incus"
pass "the first plane runs against Incus $(api "$API/system" | jq -r .incus.serverVersion) (PostgreSQL $(psql_in "$old_db" -c 'SHOW server_version'))"

nginx=${DRILL_NGINX:-library/nginx@sha256:eb1c896deef834f4e056829fd6dadac8305501f16cc71ba65fb252c8d0aa168e}
oci_server=${DRILL_OCI_SERVER:-https://docker.io}
design() {   # design <web replicas>
  jq -n --arg nginx "$nginx" --arg oci "$oci_server" --argjson n "$1" '{
    project: "apelora", document: {apiVersion: "fabric.apelora/v1alpha1", kind: "ApplicationAssembly"},
    modules: [
      {module: "client-01", spec: {project: "", name: "", kind: "container", start: true,
        source: {protocol: "simplestreams", server: "https://images.linuxcontainers.org", alias: "debian/13"}}},
      {module: "web-01", replicas: $n, availability: "stateless", spec: {project: "", name: "", kind: "container", start: true,
        source: {protocol: "oci", server: $oci, alias: $nginx}}}],
    connections: [{from: "client-01", to: "web-01", transport: "tcp", port: 80}]}'
}
name_pages() { for w in "$@"; do echo "incus exec $w --project apelora -- sh -c 'echo $w > /usr/share/nginx/html/index.html' </dev/null" | member apelora-incus; done; }
res=$(api -X POST -H "Idempotency-Key: prd-1-$$" -d "$(design 2)" "$API/applications/$APP/deployments")
[ "$(wait_job "$(echo "$res" | jq -r .networkJob)" 600)" = succeeded ] || fail "the first deployment's network sync: $res"
svc=$(api "$API/applications/$APP/status" | jq -r '.services[0].address')
[ -n "$svc" ] && [ "$svc" != null ] || fail "no service address"
name_pages "$APP-web-01" "$APP-web-01-r2"
sleep 5
first=$(probe "$svc")
[[ $first != *FAIL* && $first == *"$APP-web-01-r2"* ]] || fail "the service does not answer from both replicas: $first"
pass "$APP deployed: service address $svc answers from both replicas"
watch=$run/watch
( while [ ! -f "$run/stop-watch" ]; do echo "$(clock) $(probe "$svc")" >> "$watch"; done ) &
pids+=($!)

# --- Backup, then a change the backup does not have ------------------------------------------
# The backup directory stands in for off-cluster storage (runbook section 2): it must exist.
mkdir -m 0700 "$run/backups"
tb=$(clock)
DATABASE_URL="$(url apelora_backup backup "$OLD_PORT")" APELORA_PG_CLIENT_IMAGE="$IMAGE" \
  "$BASH" "$repo/scripts/ops/db-backup.sh" --dir "$run/backups" > "$run/backup.log" 2>&1 \
  || fail "the backup failed: $(tail -3 "$run/backup.log")"
pass "backup written in $(perl -e 'printf "%.1f", $ARGV[1] - $ARGV[0]' "$tb" "$(clock)") s: $(grep -o 'apelora-db-[0-9TZ]*\.dump' "$run/backup.log" | head -1)"
res=$(api -X POST -H "Idempotency-Key: prd-2-$$" -d "$(design 3)" "$API/applications/$APP/deployments")
[ "$(wait_job "$(echo "$res" | jq -r .networkJob)" 600)" = succeeded ] || fail "the change after the backup: $res"
name_pages "$APP-web-01-r3"
sleep 5
pass "after the backup: $APP-web-01-r3 created and serving ($(probe "$svc"))"

# --- The loss ----------------------------------------------------------------------------
t0=$(clock)
kill -9 "$(cat "$run/cp.pid")" "$(cat "$run/worker.pid")"
docker rm -f "$old_db" >/dev/null
for p in "$(cat "$run/cp.pid")" "$(cat "$run/worker.pid")"; do
  for _ in $(seq 1 20); do kill -0 "$p" 2>/dev/null || break; sleep 0.1; done
  ! kill -0 "$p" 2>/dev/null || fail "the old plane's process $p is still running"
done
say "TIMELINE  0.0 s: plane lost (control plane and worker killed, database container removed)"

# --- Runbook section 8 --------------------------------------------------------------------
# 1-4: a fresh PostgreSQL with the owner, the service role and the backup role (passwords from
# the "secret store").
pg_up "$new_db" "$NEW_PORT"
backup_role "$new_db"
say "TIMELINE  $(since "$(clock)") s: step 4, an empty database and its roles"
# 5: restore. DATABASE_URL names the lost database (compared only, never connected to).
DATABASE_URL="$(url apelora owner "$OLD_PORT")" APELORA_RESTORE_DATABASE_URL="$(url apelora owner "$NEW_PORT")" \
  APELORA_BACKUP_DIR="$run/backups" APELORA_PG_CLIENT_IMAGE="$IMAGE" \
  "$BASH" "$repo/scripts/ops/db-restore-new-host.sh" > "$run/restore.log" 2>&1 || fail "db-restore-new-host.sh: $(tail -3 "$run/restore.log")"
say "TIMELINE  $(since "$(clock)") s: step 5, backup restored and checked by db-restore-new-host.sh"
grep -q 'plane: the restored plane changes nothing' "$run/restore.log" && pass "step 5: $(grep -o 'plane: the restored plane[^.]*' "$run/restore.log" | head -1)" \
  || say "NOTE  step 5: no plane line: $(grep 'plane' "$run/restore.log" | head -2 | tr '\n' ' ')"
# 6: the drill's checks, by hand.
manifest=$(ls "$run"/backups/apelora-db-*.json | head -1)
want=$(jq -r '"\(.contents.migrations.count) \(.contents.migrations.latest)"' "$manifest")
got=$(psql_in "$new_db" -c "SELECT count(*) || ' ' || max(version) FROM _sqlx_migrations WHERE success")
trig=$(psql_in "$new_db" -c "SELECT count(*) FROM pg_trigger WHERE tgname = 'audit_events_no_change'")
[ "$got" = "$want" ] && [ "$trig" = 1 ] && pass "step 6: migrations $got as in the manifest, audit trigger present" || fail "step 6: migrations $got (manifest $want), trigger $trig"
# 7: grants for the service role.
migrate "$NEW_PORT" > "$run/migrate-new.log" 2>&1 || fail "step 7: migrate failed: $(tail -3 "$run/migrate-new.log")"
grep -q 'Granted' "$run/migrate-new.log" && pass "step 7: $(grep -o 'Granted[^.]*' "$run/migrate-new.log" | head -1 | cut -c1-120)" || say "NOTE  step 7: migrate said: $(tail -2 "$run/migrate-new.log" | tr '\n' ' ')"
say "TIMELINE  $(since "$(clock)") s: step 7, grants given"
# 8: new identities for the restored plane (the deploy identity; the lab's admin identity is shared).
id=apelora-prd-new
identity "$id"
say "TIMELINE  $(since "$(clock)") s: step 8, new identity $id trusted"
# 9: the old plane's identity removed, after checking it is not the new one.
[ "$(cat "$run/apelora-prd-old.fp")" != "$(cat "$run/apelora-prd-new.fp")" ] || fail "step 9: the old and new fingerprints are the same"
incus_ config trust remove "$(cat "$run/apelora-prd-old.fp")"
[ -z "$(incus_ config trust list -f csv -c n | grep -x apelora-prd-old)" ] || fail "step 9: apelora-prd-old is still trusted"
say "TIMELINE  $(since "$(clock)") s: step 9, the old identity removed"
# 10: the control plane only.
start_cp "$NEW_PORT" "$run/control-plane-new.log"
for _ in $(seq 1 300); do [ "$(curl -s -m 2 "$API/health" | jq -r .incus.connected 2>/dev/null)" = true ] && break; sleep 0.5; done
[ "$(curl -s -m 2 "$API/health" | jq -r .incus.connected)" = true ] || fail "step 8: the restored control plane is not connected to Incus"
t_api=$(since "$(clock)")
say "TIMELINE  $t_api s: step 10, API ready (health answers, Incus connected)"
st=$(api "$API/applications/$APP/status")
say "step 10: the restored plane shows $(echo "$st" | jq -c '[.items[] | [.instance, .status, .location]]'), $(api "$API/cluster" | jq '.members | length') members"
# 11: the restored plane becomes the newest copy; no --take-over, as the runbook says.
advance "$NEW_PORT" > "$run/advance-new.log" 2>&1 || fail "step 11: plane advance: $(tail -3 "$run/advance-new.log")"
grep -q '^Advanced plane' "$run/advance-new.log" && pass "step 11: $(grep '^Advanced plane' "$run/advance-new.log" | head -1)" \
  || fail "step 11: plane advance said: $(tail -3 "$run/advance-new.log" | tr '\n' ' ')"
say "TIMELINE  $(since "$(clock)") s: step 11, plane advanced"
# 12: what the backup recorded as unfinished.
unfinished=$(psql_in "$new_db" -c "SELECT string_agg(kind || '/' || status, ' ') FROM jobs WHERE status IN ('pending', 'running')")
say "step 12: jobs pending or running in the backup: ${unfinished:-none}"
# 13: the worker.
t_w=$(clock)
start_worker "$NEW_PORT" "$APP-new-w1" "$run/worker-new.log"
for _ in $(seq 1 300); do curl -s -m 2 -o /dev/null -f "http://$METRICS/readyz" && break; sleep 0.5; done
curl -s -m 2 -o /dev/null -f "http://$METRICS/readyz" || fail "step 13: the worker is not ready: $(curl -s -m 2 "http://$METRICS/readyz") (see $run/worker-new.log)"
t_worker=$(since "$(clock)")
say "TIMELINE  $t_worker s: step 13, worker ready (/readyz) $(perl -e 'printf "%.1f", $ARGV[1] - $ARGV[0]' "$t_w" "$(clock)") s after it was started"
res=$(api -X POST -H "Idempotency-Key: prd-3-$$" -d "$(design 2)" "$API/applications/$APP/deployments")
job=$(echo "$res" | jq -r .networkJob)
say "the backed-up design deployed again: plan $(echo "$res" | jq -c '[.plan.items[] | [.instance, .action]]')"
[ "$(wait_job "$job" 600)" = succeeded ] || fail "the first job on the restored plane: $(api "$API/jobs/$job" | jq -c '{status, lastError}')"
t_job=$(since "$(clock)")
first_any=$(psql_in "$new_db" -c "SELECT kind FROM job_attempts a JOIN jobs j ON j.id = a.job_id WHERE a.worker = '$APP-new-w1' AND a.outcome = 'succeeded' ORDER BY a.ended_at LIMIT 1")
say "TIMELINE  $t_job s: the first job on the restored plane succeeded (network sync; first succeeded attempt of the worker: ${first_any:-none})"

# --- Step 15 (section 9): what the backup missed is kept, then reconciled on purpose ---------------
sleep 70   # two supervisor passes at the default 30 s
r3=$(incus_ list "^$APP-web-01-r3\$" --project apelora -c s --format csv)
[ "$r3" = RUNNING ] && pass "step 15: $APP-web-01-r3, made after the backup, still runs after two supervisor passes (nothing is deleted on its own)" \
  || fail "step 15: $APP-web-01-r3 is ${r3:-gone} after the restore"
say "step 15: the status lists $(api "$API/applications/$APP/status" | jq -c '[.items[].instance]')"
res=$(api -X POST -H "Idempotency-Key: prd-4-$$" -d "$(design 2 | jq '.removeMissing = true')" "$API/applications/$APP/deployments")
say "step 15: reconciled with removeMissing: plan $(echo "$res" | jq -c '[.plan.items[] | select(.action != "keep") | [.instance, .action]]')"
[ "$(wait_job "$(echo "$res" | jq -r .networkJob)" 600)" = succeeded ] || fail "step 15: the reconciling deployment"
for _ in $(seq 1 36); do [ -z "$(incus_ list "^$APP-web-01-r3\$" --project apelora -c n --format csv)" ] && break; sleep 5; done
[ -z "$(incus_ list "^$APP-web-01-r3\$" --project apelora -c n --format csv)" ] && pass "step 15: $APP-web-01-r3 removed on purpose" || fail "step 15: $APP-web-01-r3 was not removed"
touch "$run/stop-watch"
sleep 3

# --- Step 16: a new backup and a drill ------------------------------------------------------
# The backup's environment file now names the new database (step 16); the drill runs with the
# same file, so as the backup role (section 7).
DATABASE_URL="$(url apelora_backup backup "$NEW_PORT")" APELORA_PG_CLIENT_IMAGE="$IMAGE" \
  "$BASH" "$repo/scripts/ops/db-backup.sh" --dir "$run/backups" > "$run/backup-new.log" 2>&1 || fail "step 16: backup: $(tail -3 "$run/backup-new.log")"
DATABASE_URL="$(url apelora_backup backup "$NEW_PORT")" APELORA_PG_CLIENT_IMAGE="$IMAGE" \
  "$BASH" "$repo/scripts/ops/db-restore-drill.sh" --dir "$run/backups" > "$run/drill-new.log" 2>&1 || fail "step 16: drill: $(tail -3 "$run/drill-new.log")"
pass "step 16: a new backup of the restored database, drilled ($(jq -r .verdict "$run/backups/restore-drill-last.json" 2>/dev/null || echo '?'))"

# --- Requests through the whole drill -------------------------------------------------------------
total=0; failed=0; total_out=0; failed_out=0; worst=""
while read -r ts rest; do
  n=$(wc -w <<<"$rest"); f=$({ grep -o FAIL <<<"$rest" || true; } | wc -l | tr -d ' ')
  total=$((total + n)); failed=$((failed + f))
  if perl -e 'exit !($ARGV[0] >= $ARGV[1])' "$ts" "$t0"; then total_out=$((total_out + n)); failed_out=$((failed_out + f)); fi
  if [ "$f" -gt 0 ]; then worst="$worst $(since "$ts")s:$f"; fi
done < "$watch"
say "requests to $svc during the drill: $total, $failed failed; from the loss to the end: $total_out, $failed_out failed${worst:+ (rounds with failures, seconds from the loss:$worst)}"
[ "$total_out" -ge 40 ] && [ $((failed_out * 1000)) -le "$total_out" ] && pass "the application kept serving while the plane was lost and restored" \
  || fail "$failed_out of $total_out requests failed after the loss"
say "RESULT  database restored by $(grep 'step 5' "$log" | grep -o '[0-9.]* s' | head -1), API ready at $t_api s, worker ready at $t_worker s, first job succeeded at $t_job s after the loss; $failed_out of $total_out requests failed"
say "DRILL PASSED"
