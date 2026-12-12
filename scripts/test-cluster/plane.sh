#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# Lab check of ADR 0027 (one plane drives a cluster) against the disposable test cluster:
#   1. a worker records its plane's id and epoch in Incus at its first start;
#   2. a copy of that plane's database (a restore) changes nothing until `plane advance` runs;
#   3. after the copy advances, the first plane is stale: it claims nothing, changes nothing,
#      and says why on /readyz, in its log and in its metrics, while the copy does change the
#      cluster.
# Works only in a project of its own (apelora-plane-lab) with a restricted identity of its own,
# so it does not touch the `apelora` project that other lab runs use. Two throwaway databases
# in one throwaway PostgreSQL container. Removes everything it made; prints PASS or FAIL.
#
# Needs the test cluster (scripts/test-cluster/up.sh), Docker, jq and openssl.
#   bash scripts/test-cluster/plane.sh           # dry run: read-only checks and the plan
#   APPLY=1 bash scripts/test-cluster/plane.sh   # run it
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../.." && pwd)
APPLY=${APPLY:-0}
VM=${APELORA_TEST_VM:-apelora-incus}
PROJECT=apelora-plane-lab
PROBE=plane-lab-probe
NAME=apelora-plane-lab
PG=apelora-plane-lab-pg-$$
PG_PORT=${PLANE_LAB_PG_PORT:-15532}
A_PORT=${PLANE_LAB_A_PORT:-19481}
B_PORT=${PLANE_LAB_B_PORT:-19482}
# shellcheck disable=SC1091
source "$HOME/.config/apelora/test-cluster/env"
run=$(mktemp -d -t apelora-plane-lab)
log="$run/plane.log"
fails=0
made_project=0 made_trust=0 made_pg=0 a_pid="" b_pid="" fingerprint=""

say() { printf '%s %s\n' "$(date +%T)" "$*" | tee -a "$log"; }
pass() { say "PASS  $*"; }
flunk() { say "FAIL  $*"; fails=$((fails + 1)); }
die() { say "STOP  $*"; exit 1; }
incus_() { limactl shell --workdir / "$VM" sudo incus "$@" </dev/null; }
sql() { docker exec -i "$PG" psql -U apelora -d "$1" -At -c "$2"; }
url() { echo "postgres://apelora:apelora-plane-lab@127.0.0.1:$PG_PORT/$1"; }
record() { incus_ profile get apelora-plane "$1" --project "$PROJECT" 2>/dev/null || true; }
readyz() { curl -s -m 2 -w ' %{http_code}' "http://127.0.0.1:$1/readyz" || true; }

# The worker and the plane command of one plane: the lab's own identity, this project only.
# It execs, so call it only in a subshell ($(...) or &): the worker's pid is then $!.
plane_env() {
  exec env -u APELORA_INCUS_ADMIN_CLIENT_CERT -u APELORA_INCUS_ADMIN_CLIENT_KEY \
    DATABASE_URL="$(url "$1")" APELORA_INCUS_CLIENT_CERT="$run/lab.crt" APELORA_INCUS_CLIENT_KEY="$run/lab.key" \
    APELORA_DEPLOY_PROJECTS=$PROJECT APELORA_PLANE_PROJECT=$PROJECT "${@:2}"
}
worker() { # worker <database> <metrics port>
  plane_env "$1" APELORA_WORKER_ID="lab-$1" APELORA_WORKER_METRICS_ADDR="127.0.0.1:$2" \
    APELORA_SUPERVISE_SECS=0 APELORA_ALERT_EVALUATE_SECS=0 RUST_LOG=info \
    "$repo/target/debug/apelora-deployment-worker" >"$run/worker-$1.log" 2>&1 &
  echo $!
}
wait_listening() { # wait_listening <port> <pid>
  for _ in $(seq 1 60); do
    [ -n "$(curl -s -m 2 "http://127.0.0.1:$1/readyz" || true)" ] && return 0
    kill -0 "$2" 2>/dev/null || return 1
    sleep 1
  done
  return 1
}

cleanup() {
  local status=$?
  set +e
  [ "$APPLY" = 1 ] || exit "$status"
  say "cleanup"
  for p in $a_pid $b_pid; do kill "$p" 2>/dev/null; done
  for _ in $(seq 1 30); do
    alive=0
    for p in $a_pid $b_pid; do kill -0 "$p" 2>/dev/null && alive=1; done
    [ "$alive" = 1 ] || break
    sleep 1
  done
  if [ "$made_project" = 1 ]; then
    incus_ delete --force "$PROBE" --project "$PROJECT" >/dev/null 2>&1
    incus_ profile delete apelora-plane --project "$PROJECT" >/dev/null 2>&1
    incus_ project delete "$PROJECT" >/dev/null || say "could not delete project $PROJECT"
  fi
  if [ "$made_trust" = 1 ] && [ -n "$fingerprint" ]; then
    incus_ config trust remove "$fingerprint" >/dev/null || say "could not remove the trust entry $NAME"
    limactl shell --workdir / "$VM" sudo rm -f "/tmp/$NAME.crt" </dev/null
  fi
  [ "$made_pg" = 1 ] && docker rm -f "$PG" >/dev/null
  rm -f "$run/lab.key"
  say "projects left: $(incus_ project list -f csv -c n | tr '\n' ' ')"
  say "trusted identities left: $(incus_ config trust list -f csv -c n | tr '\n' ' ')"
  say "log and worker logs: $run"
  if [ "$status" != 0 ] || [ "$fails" != 0 ]; then exit 1; fi
}
trap cleanup EXIT

# --- Read-only checks (dry run and real run) -------------------------------------------
for tool in jq openssl docker limactl curl; do command -v "$tool" >/dev/null || die "needs $tool"; done
incus_ info >/dev/null 2>&1 || die "the test cluster does not answer on $VM (scripts/test-cluster/up.sh)"
if grep -qx "$PROJECT\( (current)\)\?" <<<"$(incus_ project list -f csv -c n)"; then
  die "project $PROJECT exists already: an earlier run left it, or someone else uses it. Not touching it."
fi
if grep -qx "$NAME" <<<"$(incus_ config trust list -f csv -c n)"; then die "a trusted identity named $NAME exists already. Not touching it."; fi
for port in "$PG_PORT" "$A_PORT" "$B_PORT"; do
  if (: >"/dev/tcp/127.0.0.1/$port") 2>/dev/null; then die "port $port is in use (PLANE_LAB_*_PORT)"; fi
done
image=${PLANE_LAB_IMAGE:-$(incus_ image list --project default -f csv -c fd | grep -i '^[0-9a-f]*,Alpine' | tail -1 | cut -d, -f1)}
[ -n "$image" ] || die "no Alpine image in the default project (set PLANE_LAB_IMAGE to a fingerprint)"
say "running in other projects (left alone): $(incus_ list --all-projects -f csv -c en | tr '\n' ' ')"

say "plan:"
say "  create project $PROJECT (restricted, its own profiles) and container $PROBE from image $image"
say "  trust a new restricted client certificate $NAME for $PROJECT only"
say "  start PostgreSQL $PG on 127.0.0.1:$PG_PORT with databases plane_a and plane_b"
say "  worker A (plane_a) records the plane; plane_b is a copy of plane_a, marked as restored"
say "  worker B (plane_b) waits; plane advance raises the epoch; worker A must then change nothing"
say "  remove all of the above"
if [ "$APPLY" != 1 ]; then
  say "dry run: nothing was changed. APPLY=1 to run it."
  exit 0
fi

# --- Set up -----------------------------------------------------------------------------
(cd "$repo" && cargo build -q -p apelora-control-plane -p apelora-deployment-worker)
umask 077
# Named curve: macOS LibreSSL otherwise writes explicit parameters, which Incus refuses. The
# extensions make it X.509 v3, which Apelora requires of a client certificate.
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:secp384r1 -pkeyopt ec_param_enc:named_curve -nodes -days 1 -subj "/CN=$NAME" \
  -addext "basicConstraints=critical,CA:FALSE" -addext "extendedKeyUsage=clientAuth" \
  -keyout "$run/lab.key" -out "$run/lab.crt" 2>/dev/null
fingerprint=$(openssl x509 -in "$run/lab.crt" -noout -fingerprint -sha256 | cut -d= -f2 | tr -d : | tr 'A-F' 'a-f')

incus_ project create "$PROJECT" -c restricted=true -c features.profiles=true -c features.images=false \
  -c features.networks=false -c features.storage.volumes=false >/dev/null
made_project=1
# Marked as Apelora's: the worker changes only instances it created.
incus_ launch "$image" "$PROBE" --project "$PROJECT" -s local -n incusbr0 -c user.apelora.managed=true >/dev/null
limactl copy "$run/lab.crt" "$VM:/tmp/$NAME.crt"
incus_ config trust add-certificate "/tmp/$NAME.crt" --restricted --projects "$PROJECT" --name "$NAME"
made_trust=1
say "project $PROJECT with $PROBE ($(incus_ list "$PROBE" --project "$PROJECT" -f csv -c s)); identity $NAME (${fingerprint:0:12}) restricted to it"

docker run -d --name "$PG" -e POSTGRES_PASSWORD=apelora-plane-lab -e POSTGRES_USER=apelora -e POSTGRES_DB=plane_a \
  -p "127.0.0.1:$PG_PORT:5432" postgres:18-alpine >/dev/null
made_pg=1
for _ in $(seq 1 60); do docker exec "$PG" pg_isready -U apelora -d plane_a >/dev/null 2>&1 && break; sleep 1; done
DATABASE_URL=$(url plane_a) "$repo/target/debug/apelora-control-plane" migrate >/dev/null || die "migrate failed"

# --- 1. The first plane records itself ---------------------------------------------------
a_pid=$(worker plane_a "$A_PORT")
wait_listening "$A_PORT" "$a_pid" || die "worker A did not start ($run/worker-plane_a.log)"
sleep 3
a_id=$(sql plane_a "SELECT id FROM plane")
say "incus profile show apelora-plane --project $PROJECT:"
incus_ profile show apelora-plane --project "$PROJECT" | tee -a "$log"
if [ "$(record user.apelora.plane.id)" = "$a_id" ] && [ "$(record user.apelora.plane.epoch)" = 1 ]; then
  pass "worker A recorded plane $a_id at epoch 1 in Incus, with an identity restricted to $PROJECT"
else
  flunk "worker A recorded plane $a_id at epoch 1 (record: $(record user.apelora.plane.id) epoch $(record user.apelora.plane.epoch))"
fi
audit=$(sql plane_a "SELECT action || ' ' || target FROM audit_events WHERE action = 'plane.recorded'")
if [ -n "$audit" ]; then pass "plane A audited it: $audit"; else flunk "plane A audited plane.recorded"; fi
r=$(readyz "$A_PORT")
if [[ $r == *" 200" ]]; then pass "worker A is ready: $r"; else flunk "worker A is ready ($r)"; fi

# --- 2. A copy of the database changes nothing until plane advance -------------------
sql plane_a "CREATE DATABASE plane_b" >/dev/null
docker exec "$PG" sh -c 'pg_dump -U apelora plane_a | psql -U apelora -q -d plane_b' >/dev/null
# What scripts/ops/db-restore-new-host.sh does to a restored database.
sql plane_b "UPDATE plane SET advance_required = true" >/dev/null
b_pid=$(worker plane_b "$B_PORT")
wait_listening "$B_PORT" "$b_pid" || die "worker B did not start ($run/worker-plane_b.log)"
sleep 3
r=$(readyz "$B_PORT")
if [[ $r == *" 503" && $r == *"plane advance"* ]] && [ "$(record user.apelora.plane.epoch)" = 1 ]; then
  pass "worker B on the restored copy changes nothing before plane advance and says why: $r"
else
  flunk "worker B waits for plane advance ($r; epoch $(record user.apelora.plane.epoch))"
fi

out=$(plane_env plane_b "$repo/target/debug/apelora-control-plane" plane advance 2>&1) || true
say "plane advance on plane_b: $out"
if [[ $out == *"from epoch 1 to 2"* ]] && [ "$(record user.apelora.plane.epoch)" = 2 ]; then
  pass "plane advance raised the copy to epoch 2 in Incus"
else
  flunk "plane advance raised the copy to epoch 2 (record epoch $(record user.apelora.plane.epoch))"
fi
say "plane show on plane_a: $(plane_env plane_a "$repo/target/debug/apelora-control-plane" plane show 2>&1 | tr '\n' ' ')"

# --- 3. The first plane is now stale: it changes nothing and says why ------------------------
# A worker reuses a confirmation for up to 5 s (ADR 0027), so a stale worker may still act in
# the seconds after the record changed. Wait until worker A has seen it, and say how long that took.
noticed=""
for i in $(seq 1 30); do
  if [[ $(readyz "$A_PORT") == *" 503" ]]; then noticed=$i; break; fi
  sleep 1
done
if [ -n "$noticed" ]; then pass "worker A stopped within ${noticed} s of plane advance"; else flunk "worker A stopped within 30 s of plane advance"; fi
job=$(uuidgen | tr 'A-F' 'a-f')
sql plane_a "INSERT INTO jobs (id, kind, payload, status) VALUES ('$job', 'instance.stop', '{\"project\":\"$PROJECT\",\"name\":\"$PROBE\"}', 'pending')" >/dev/null
say "queued instance.stop $PROBE on plane A (job $job); waiting 25 s"
sleep 25
a_job=$(sql plane_a "SELECT status || ' attempts ' || attempts FROM jobs WHERE id = '$job'")
probe=$(incus_ list "$PROBE" --project "$PROJECT" -f csv -c s)
r=$(readyz "$A_PORT")
stopped=$(curl -s -m 2 "http://127.0.0.1:$A_PORT/metrics" | grep '^apelora_worker_plane_stopped[ {]' || true)
if [ "$a_job" = "pending attempts 0" ] && [ "$probe" = RUNNING ]; then
  pass "stale worker A claimed nothing and changed nothing: job $a_job, $PROBE $probe"
else
  flunk "stale worker A claimed nothing and changed nothing (job $a_job, $PROBE $probe)"
fi
if [[ $r == *" 503" && $r == *"newer copy"* ]]; then pass "worker A says why on /readyz: $r"; else flunk "worker A says why on /readyz ($r)"; fi
if [[ $stopped == *" 1" ]]; then pass "worker A's metrics: $stopped"; else flunk "worker A's metrics ($stopped)"; fi
line=$(grep -m1 'newer copy' "$run/worker-plane_a.log" || true)
if [ -n "$line" ]; then pass "worker A logged it: ${line:0:400}"; else flunk "worker A logged the stop"; fi
if [ "$(record user.apelora.plane.epoch)" = 2 ]; then pass "the record still names epoch 2: the stale worker did not write it"; else flunk "the record still names epoch 2"; fi

# --- 4. The copy, now current, does change the cluster ----------------------------------
sql plane_b "INSERT INTO jobs (id, kind, payload, status) VALUES ('$job', 'instance.stop', '{\"project\":\"$PROJECT\",\"name\":\"$PROBE\"}', 'pending')" >/dev/null
b_job=""
for _ in $(seq 1 60); do
  b_job=$(sql plane_b "SELECT status FROM jobs WHERE id = '$job'")
  [ "$b_job" = succeeded ] || [ "$b_job" = failed ] && break
  sleep 1
done
probe=$(incus_ list "$PROBE" --project "$PROJECT" -f csv -c s)
if [ "$b_job" = succeeded ] && [ "$probe" = STOPPED ]; then
  pass "worker B, the current plane, ran the same job: $PROBE $probe"
else
  flunk "worker B ran the same job (job $b_job, $PROBE $probe)"
fi
a_job=$(sql plane_a "SELECT status || ' attempts ' || attempts FROM jobs WHERE id = '$job'")
if [ "$a_job" = "pending attempts 0" ]; then pass "worker A still claimed nothing: job $a_job"; else flunk "worker A still claimed nothing ($a_job)"; fi

say "$([ "$fails" = 0 ] && echo "all checks passed" || echo "$fails check(s) failed")"
