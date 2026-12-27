#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# End-to-end demonstration on the disposable test cluster (Phase 10): deploys an application
# through the real control plane and worker, then checks, step by step, what the platform
# promises — replicas apart, a service address, enforced connections, internet access,
# a replica failing its health check, publishing, recovery from a failed member, evacuation,
# a rolling update — and removes everything again. Two deployment workers share the work on one
# database (enterprise review A12); one of them is killed while it holds jobs and the leader
# leases, and the other must take both over and finish every job exactly once.
# Every check prints PASS or FAIL; the first FAIL stops the run (cleanup still happens).
#
# Needs: scripts/test-cluster/{up,add-member,ovn,placement}.sh done (at least three members), a
# PostgreSQL in a Docker container (the dev one from infra/dev/compose.yaml, or your own) and jq.
# Mutates only the test cluster.
#   bash scripts/test-cluster/demo.sh            # log in a new temporary directory
#   DEMO_WORKERS=1 bash scripts/test-cluster/demo.sh   # one worker, no takeover step (default 2)
#   DEMO_DB_CONTAINER=name DATABASE_URL=postgres://…   # your own PostgreSQL container (user and database apelora)
#   DEMO_METRICS_PORTS="9481 9482"               # the workers' metrics ports on 127.0.0.1 (default 9471 9472)
#   DEMO_SETTLE_SECS=300 bash scripts/test-cluster/demo.sh   # watch the restored member longer (issue #51)
#   DEMO_STOP_AFTER=workers bash scripts/test-cluster/demo.sh   # only up to the worker takeover
#   DEMO_OCI_SERVER=https://public.ecr.aws DEMO_NGINX=docker/library/nginx@sha256:… # the same NGINX from
#     another registry, when Docker Hub refuses with toomanyrequests (its anonymous pull limit)
#   DEMO_STOP_AFTER=publish bash scripts/test-cluster/demo.sh   # only up to the publishing check
#   DEMO_BREAK_PATH=plan bash scripts/test-cluster/demo.sh   # print the path break below, change nothing
#   DEMO_BREAK_PATH=1 bash scripts/test-cluster/demo.sh      # break the path to the returning replica (issue #51)
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../.." && pwd)
# shellcheck source=scripts/test-cluster/guard.sh
source "$here/guard.sh"
no_arguments "$@"
no_installed_worker
run=$(mktemp -d -t apelora-demo)
log="$run/demo.log"
APP=demo
# Where this run's control plane listens: set APELORA_API_ADDR when 127.0.0.1:8080 is taken.
export APELORA_API_ADDR=${APELORA_API_ADDR:-127.0.0.1:8080}
API=http://$APELORA_API_ADDR/api/v1
export DATABASE_URL=${DATABASE_URL:-postgres://apelora:apelora-dev-only@127.0.0.1:15432/apelora}
# The container that runs the PostgreSQL in DATABASE_URL, for the run's own rows and the cleanup.
DB=${DEMO_DB_CONTAINER:-apelora-dev-db}
workers=${DEMO_WORKERS:-2}
metrics_ports=${DEMO_METRICS_PORTS:-9471 9472}
[[ $workers == 1 || $workers == 2 ]] || { echo "DEMO_WORKERS must be 1 or 2" >&2; exit 2; }
# shellcheck disable=SC1091
source "$HOME/.config/apelora/test-cluster/env"

say() { printf '%s %s\n' "$(date +%T)" "$*" | tee -a "$log"; }
pass() { say "PASS  $*"; }
fail() { say "FAIL  $*"; exit 1; }
sql() { docker exec -i "$DB" psql -U apelora -d apelora -At -c "$1"; }
# Worker n is $APP-w<n>, with its own metrics port (the n-th of DEMO_METRICS_PORTS) and log.
metrics_port() { echo "$metrics_ports" | awk -v n="$1" '{print $n}'; }
start_worker() {
  APELORA_WORKER_ID=$APP-w$1 APELORA_WORKER_METRICS_ADDR=127.0.0.1:$(metrics_port "$1") \
    nohup "$repo/target/debug/apelora-deployment-worker" >> "$run/worker-$1.log" 2>&1 &
  echo $! > "$run/worker-$1.pid"
}
# What the workers logged, and what they logged after `mark` (for "only after the fix" checks).
worker_logs() { cat "$run"/worker-*.log; }
mark() { for f in "$run"/worker-*.log; do echo "$f $(wc -l < "$f")"; done > "$run/mark"; }
since_mark() { while read -r f n; do tail -n +$((n + 1)) "$f"; done < "$run/mark"; }
member() { limactl shell --workdir / "$1" sudo bash -s 2>>"$log"; }   # script on stdin
incus_() { echo "incus $* </dev/null" | member apelora-incus; }
# The token reaches curl on its standard input (-H @-), never on its command line, where any
# user on this machine could read it with ps.
api() { curl -sS -H @- -H 'Content-Type: application/json' "$@" <<<"Authorization: Bearer $(cat "$run/token")"; }
wait_job() {
  local id=$1 st=""
  for _ in $(seq 1 60); do
    st=$(api "$API/jobs/$id" | jq -r .status)
    case "$st" in succeeded|failed) break ;; esac
    sleep 5
  done
  echo "$st"
}
probe() {   # 8 requests to the service address from the client; prints the answering pages
  echo "incus exec $APP-client-01 --project apelora -- bash -c 'out=\"\"; for i in \$(seq 1 8); do r=\$(timeout 2 bash -c \"exec 3<>/dev/tcp/$1/80; printf \\\"GET / HTTP/1.0\\r\\n\\r\\n\\\" >&3; tail -1 <&3\" 2>/dev/null); out=\"\$out \${r:-FAIL}\"; done; echo \$out' </dev/null" | member apelora-incus
}
# Every lab member: each has its own uplink bridge, so only the member that hosts the router's
# gateway port reaches it directly; trying fewer members fails whenever the gateway is elsewhere.
lab_vms=$(limactl list --format '{{.Name}}' | grep -E '^apelora-incus(-[0-9]+)?$' | sort)
vm_of() { case "$1" in apelora-test-1) echo apelora-incus ;; apelora-test-*) echo "apelora-incus-${1#apelora-test-}" ;; esac; }

stopped_vm=""
evacuated=""
cleanup() {
  set +e
  say "cleanup"
  touch "$run/stop-watch"
  [ -s "$run/paused" ] && kill -CONT "$(cat "$run/paused")"   # a worker paused by the takeover step
  [ -n "$stopped_vm" ] && limactl start "$stopped_vm" >/dev/null 2>&1
  # Never leave a member evacuated: its uplink bridge is down until restore (TEST-CLUSTER.md).
  [ -n "$evacuated" ] && [ -s "$run/token" ] && api -X POST -d "{\"confirm\":\"$evacuated\"}" "$API/cluster/members/$evacuated/restore" >/dev/null && sleep 20
  if [ -s "$run/token" ]; then
    api -X POST -H 'Idempotency-Key: demo-cleanup' \
      -d '{"project":"apelora","document":{"apiVersion":"fabric.apelora/v1alpha1"},"modules":[],"connections":[],"removeMissing":true}' \
      "$API/applications/$APP/deployments" >/dev/null
    sleep 45
  fi
  pkill -f "$repo/target/debug/apelora-control-plane"
  pkill -f "$repo/target/debug/apelora-deployment-worker"
  if [ -s "$run/token-id" ]; then
    # The token first and on its own: a failing statement must never keep a credential alive.
    # Audit events stay (the audit log is append-only).
    docker exec -i "$DB" psql -U apelora -d apelora -q -c "DELETE FROM api_tokens WHERE id = '$(cat "$run/token-id")';" >/dev/null
    docker exec -i "$DB" psql -U apelora -d apelora -q <<SQL >/dev/null
DELETE FROM jobs WHERE application_id IN (SELECT id FROM applications WHERE name = '$APP');
DELETE FROM instance_drains WHERE project = 'apelora' AND instance LIKE '$APP-%';
DELETE FROM applications WHERE name = '$APP';
SQL
  fi
  rm -f "$run/token" "$run/token-id"
  if [ -s "$run/break-acl" ]; then
    IFS='|' read -r bls bmatch < "$run/break-acl"
    printf '%s\n' "ovn-nbctl --no-leader-only --type=switch acl-del $bls to-lport 32000 '$bmatch'" | member apelora-incus
    say "path break removed: $(printf '%s\n' "ovn-nbctl --no-leader-only acl-list $bls | grep -c 32000 || true" | member apelora-incus) such ACLs left on $bls"
  fi
  say "left on the cluster: $(incus_ list --project apelora -c n --format csv | tr '\n' ' ')"
  say "log: $log"
}
trap cleanup EXIT

started=$(date -u +%Y-%m-%dT%H:%M:%SZ)
say "Apelora end-to-end demonstration — run directory $run"
curl -s -m 2 -o /dev/null "http://$APELORA_API_ADDR/" && fail "something already listens on $APELORA_API_ADDR (set APELORA_API_ADDR to a free address)"
members=$(incus_ cluster list --format csv -c ns)
say "members: $(echo "$members" | tr '\n' ' ')"
[ "$(echo "$members" | grep -c ONLINE)" -ge 3 ] || fail "three online members are needed"
pass "$(echo "$members" | grep -c ONLINE) members online (three needed)"

# --- What an interrupted earlier run left (a killed session never reaches the cleanup) -----
# The names below belong to this demonstration only, so they are removed, after saying what.
left_instances=$(incus_ list --project apelora -c n --format csv | grep "^$APP-" | tr '\n' ' ' || true)
left_network=$(incus_ network list --project apelora -c n --format csv | grep -x "$APP" || true)
left_evacuated=$(echo "$members" | grep -i ',EVACUATED' | cut -d, -f1 | tr '\n' ' ' || true)
if [ -n "$left_instances$left_network$left_evacuated" ]; then
  say "an earlier run left: instances ${left_instances:-none}, network ${left_network:-none}, evacuated ${left_evacuated:-none}; removing them"
  # A new database has no tables yet (migrate runs below), and then nothing to delete.
  fresh=$([ "$(sql "SELECT to_regclass('public.jobs') IS NULL")" = t ] && echo 1 || true)
  [ -n "$fresh" ] || docker exec -i "$DB" psql -U apelora -d apelora -q -c "DELETE FROM api_tokens WHERE name = '$APP';" >/dev/null
  for m in $left_evacuated; do incus_ cluster restore "$m" --force; done
  for i in $left_instances; do incus_ delete --force "$i" --project apelora; done
  if [ -n "$left_network" ]; then
    for lb in $(incus_ network load-balancer list "$APP" --project apelora -c l --format csv); do incus_ network load-balancer delete "$APP" "$lb" --project apelora; done
    incus_ network delete "$APP" --project apelora
  fi
  for acl in $(incus_ network acl list --project apelora -c n --format csv | grep "^$APP-" || true); do incus_ network acl delete "$acl" --project apelora; done
  [ -n "$fresh" ] || docker exec -i "$DB" psql -U apelora -d apelora -q <<SQL >/dev/null
DELETE FROM jobs WHERE application_id IN (SELECT id FROM applications WHERE name = '$APP');
DELETE FROM instance_drains WHERE project = 'apelora' AND instance LIKE '$APP-%';
DELETE FROM applications WHERE name = '$APP';
SQL
  [ -z "$(incus_ list --project apelora -c n --format csv | grep "^$APP-" || true)" ] && pass "the earlier run's leftovers are removed" || fail "leftovers of an earlier run could not be removed"
fi

# --- Control plane and worker, with a short-lived administrator token ------------------
(cd "$repo" && cargo build -q -p apelora-control-plane -p apelora-deployment-worker)
umask 077
# Command line tools never change the schema (ADR 0023): bring the database up to date first.
"$repo/target/debug/apelora-control-plane" migrate >/dev/null || fail "apelora-control-plane migrate failed"
# Each lab run has a database of its own against one cluster: this run takes the plane over,
# or its worker would stop on the record an earlier run left (ADR 0027).
"$repo/target/debug/apelora-control-plane" plane advance --take-over >/dev/null || fail "apelora-control-plane plane advance failed"
out=$("$repo/target/debug/apelora-control-plane" token create --name demo --role fabric-admin 2>&1)
echo "$out" | tail -1 | tr -d '[:space:]' > "$run/token"
echo "$out" | grep -o '^Created token [a-f0-9-]*' | awk '{print $3}' > "$run/token-id"
export APELORA_NETWORK_UPLINK=incusbr0 APELORA_SERVICE_ADDRESSES=198.18.100.0/28 \
  APELORA_SUPERVISE_SECS=10 APELORA_RECOVER_AFTER_SECS=30 APELORA_HEALTH_RESTART_AFTER_SECS=30 \
  RUST_LOG=${DEMO_RUST_LOG:-info}
nohup "$repo/target/debug/apelora-control-plane" > "$run/control-plane.log" 2>&1 &
# The leader leases' generations before this run (the dev database keeps them between runs).
leases_before=$(sql "SELECT coalesce(string_agg(name || '=' || generation, ' ' ORDER BY name), '') FROM leader_leases")
for n in $(seq 1 "$workers"); do start_worker "$n"; done
for _ in $(seq 1 30); do curl -s -m 2 -o /dev/null "$API/health" && break; sleep 1; done
for n in $(seq 1 "$workers"); do
  for _ in $(seq 1 30); do curl -s -m 2 -o /dev/null -f "http://127.0.0.1:$(metrics_port "$n")/readyz" && break; sleep 1; done
  curl -s -m 2 -o /dev/null -f "http://127.0.0.1:$(metrics_port "$n")/readyz" || fail "worker $APP-w$n is not ready (see $run/worker-$n.log)"
done
[ "$(curl -s "$API/health" | jq -r .incus.connected)" = true ] || fail "control plane not connected to Incus"
# The public health check says only "connected"; the version needs signing in (/system).
pass "control plane and $workers worker(s) running against Incus $(api "$API/system" | jq -r .incus.serverVersion)"

# --- Deploy ---------------------------------------------------------------------------
nginx=${DEMO_NGINX:-library/nginx@sha256:eb1c896deef834f4e056829fd6dadac8305501f16cc71ba65fb252c8d0aa168e}
oci_server=${DEMO_OCI_SERVER:-https://docker.io}
body=$(jq -n --arg nginx "$nginx" --arg oci "$oci_server" '{
  project: "apelora", document: {apiVersion: "fabric.apelora/v1alpha1", kind: "ApplicationAssembly"},
  modules: [
    {module: "client-01", internet: "web", spec: {project: "", name: "", kind: "container", start: true,
      source: {protocol: "simplestreams", server: "https://images.linuxcontainers.org", alias: "debian/13"}}},
    {module: "web-01", replicas: 2, availability: "stateless", spec: {project: "", name: "", kind: "container", start: true,
      config: {"environment.DEMO_RELEASE": "1"},
      source: {protocol: "oci", server: $oci, alias: $nginx}}}],
  connections: [{from: "client-01", to: "web-01", transport: "tcp", port: 80}],
  published: [{module: "web-01", transport: "tcp", port: 80}]}')
res=$(api -X POST -H 'Idempotency-Key: demo-1' -d "$body" "$API/applications/$APP/deployments")
say "plan: $(echo "$res" | jq -c '[.plan.items[] | [.instance, .action]]')"
[ "$(wait_job "$(echo "$res" | jq -r .networkJob)")" = succeeded ] || fail "network sync"
status=$(api "$API/applications/$APP/status")
say "status: $(echo "$status" | jq -c '[.items[] | [.instance, .status, .location]]')"
svc=$(echo "$status" | jq -r '.services[0].address')
locs=$(echo "$status" | jq -r '.items[] | select(.module=="web-01") | .location' | sort -u | wc -l | tr -d ' ')
[ "$locs" -eq 2 ] && pass "two web replicas on different members" || fail "replicas share a member"
[ "$svc" != null ] && pass "service address $svc" || fail "no service address"

# --- Service, connections, internet ---------------------------------------------------
for w in $APP-web-01 $APP-web-01-r2; do
  echo "incus exec $w --project apelora -- sh -c 'echo $w > /usr/share/nginx/html/index.html' </dev/null" | member apelora-incus
done
sleep 5
out=$(probe "$svc"); say "service: $out"
[[ $out == *"$APP-web-01 "* || $out == *"$APP-web-01" ]] && [[ $out == *"$APP-web-01-r2"* ]] && [[ $out != *FAIL* ]] \
  && pass "requests spread over both replicas" || fail "service did not answer from both replicas"
inet=$(echo "incus exec $APP-client-01 --project apelora -- bash -c \"timeout 6 bash -c 'exec 3<>/dev/tcp/deb.debian.org/80; printf \\\"HEAD / HTTP/1.0\\r\\nHost: deb.debian.org\\r\\n\\r\\n\\\" >&3; head -1 <&3' || echo FAIL\" </dev/null" | member apelora-incus)
[[ $inet == HTTP/1.1\ 200* ]] && pass "client reaches the internet on port 80 (web access)" || fail "internet access: $inet"
blocked=$(echo "incus exec $APP-client-01 --project apelora -- bash -c \"timeout 5 bash -c 'exec 3<>/dev/tcp/1.1.1.1/22' 2>/dev/null && echo OPEN || echo blocked\" </dev/null" | member apelora-incus)
[ "$blocked" = blocked ] && pass "other internet ports stay blocked" || fail "port 22 outside is open"

# --- Two workers: shared work, one leader, and a takeover after kill -9 (A12) ------------
# Both workers claim from one queue (ADR 0026: up to three ordinary jobs each, the fourth slot
# kept for recovery), and each leader role (supervisor, alerts, outbox, retention) runs in one of
# them only. Six more replicas are asked for; the worker that holds the supervisor's lease is
# killed while it runs one of their creates with an Incus operation under way. So that it gets
# those jobs (creates of one module run one at a time, and the other worker may take them all),
# the other worker is paused (SIGSTOP) from the request until the kill and resumed right after it.
# It must then take over the leases (15 s lease) and the jobs (30 s lease), finish each job
# exactly once, and leave exactly the replicas the design asks for. Times come from the
# database's clock, from just before the kill.
app_id=$(sql "SELECT id FROM applications WHERE name = '$APP'")
shared() { sql "SELECT string_agg(worker || '=' || n, ' ' ORDER BY worker) FROM (SELECT a.worker, count(*) n FROM job_attempts a JOIN jobs j ON j.id = a.job_id WHERE j.application_id = '$app_id' GROUP BY a.worker) s"; }
leaders() { sql "SELECT string_agg(name || '=' || holder || '/' || generation, ' ' ORDER BY name) FROM leader_leases WHERE expires_at > now()"; }
if [ "$workers" -eq 2 ]; then
  say "attempts by worker after the deployment: $(shared)"
  say "leader leases: $(leaders) (before this run: ${leases_before:-none})"
  others=$(sql "SELECT count(*) FROM leader_leases WHERE expires_at > now() AND holder NOT IN ('$APP-w1', '$APP-w2')")
  [ "$others" -eq 0 ] && [ "$(sql "SELECT count(*) FROM leader_leases WHERE expires_at > now()")" -ge 1 ] \
    && pass "each leader role is held by one of this run's workers: $(leaders)" || fail "leader leases held elsewhere: $(leaders)"
  t_scale=$(sql "SELECT clock_timestamp()")
  rm -f "$run/stop-watch"; watch="$run/watch"; : > "$watch"
  ( while [ ! -f "$run/stop-watch" ]; do echo "$(date +%T) $(probe "$svc")" >> "$watch"; done ) &
  watcher=$!
  leader=$(sql "SELECT holder FROM leader_leases WHERE name = 'replica-supervisor' AND expires_at > now()")
  [ -n "$leader" ] || fail "nobody holds the supervisor's lease"
  survivor=$APP-w1; [ "$leader" = "$APP-w1" ] && survivor=$APP-w2
  victim_pid=$(cat "$run/worker-${leader#"$APP"-w}.pid")
  survivor_pid=$(cat "$run/worker-${survivor#"$APP"-w}.pid")
  kill -STOP "$survivor_pid"; echo "$survivor_pid" > "$run/paused"; paused_at=$SECONDS
  scaled=$(echo "$body" | jq '(.modules[] | select(.module == "web-01") | .replicas) = 8')
  res=$(api -X POST -H 'Idempotency-Key: demo-scale-up' -d "$scaled" "$API/applications/$APP/deployments")
  [ "$(echo "$res" | jq '[.plan.items[] | select(.action == "create")] | length')" -eq 6 ] || fail "scaling to eight replicas: $res"
  # The change is the jobs this request queued; the supervisor queues syncs of its own afterwards.
  req=$(sql "SELECT request_id FROM jobs WHERE id = '$(echo "$res" | jq -r .networkJob)'")
  [ -n "$req" ] || fail "the scale-up's jobs carry no request id: $res"
  # Killed as soon as it holds one of the new jobs with an Incus operation under way. Which jobs
  # it held is read after the kill: a dead worker changes nothing in the database.
  held=0
  for _ in $(seq 1 600); do
    held=$(sql "SELECT count(*) FROM jobs WHERE lease_owner = '$leader' AND status = 'running' AND lease_until > now() AND created_at >= '$t_scale' AND external_operation IS NOT NULL")
    [ "$held" -ge 1 ] && break
    sleep 0.2
  done
  [ "$held" -ge 1 ] || fail "$leader never held one of the new jobs with an Incus operation under way (attempts: $(shared))"
  t_kill=$(sql "SELECT extract(epoch FROM clock_timestamp())")
  kill -9 "$victim_pid"
  kill -CONT "$survivor_pid"; rm -f "$run/paused"; paused=$((SECONDS - paused_at))
  held_jobs=$(sql "SELECT string_agg(id::text, ',') FROM jobs WHERE lease_owner = '$leader' AND status = 'running'")
  in_incus=$(sql "SELECT count(*) FROM jobs WHERE lease_owner = '$leader' AND status = 'running' AND external_operation IS NOT NULL")
  held_leases=$(sql "SELECT string_agg(name, ',' ORDER BY name) FROM leader_leases WHERE holder = '$leader' AND expires_at > now()")
  [ -n "$held_jobs" ] || fail "$leader's job finished between the check and the kill; run again"
  say "killed $leader (kill -9) holding the leases $held_leases and $(echo "$held_jobs" | tr ',' '\n' | grep -c .) running job(s) ($(sql "SELECT string_agg(kind || ' ' || coalesce(payload->>'name', ''), ', ') FROM jobs WHERE id IN ($(echo "$held_jobs" | sed "s/[^,][^,]*/'&'/g"))")), $in_incus with an Incus operation in flight; $survivor, paused for ${paused} s until then, takes over"
  quoted=$(echo "$held_jobs" | sed "s/[^,][^,]*/'&'/g")
  leases_list=$(echo "$held_leases" | sed "s/[^,][^,]*/'&'/g")
  done_ok=""
  for _ in $(seq 1 300); do
    left=$(sql "SELECT count(*) FROM jobs WHERE request_id = '$req' AND status IN ('pending', 'running')")
    taken=$(sql "SELECT count(*) FROM leader_leases WHERE name IN ($leases_list) AND holder = '$survivor' AND expires_at > now()")
    [ "$left" -eq 0 ] && [ "$taken" -eq "$(echo "$held_leases" | tr ',' '\n' | grep -c .)" ] && done_ok=1 && break
    sleep 1
  done
  [ -n "$done_ok" ] || fail "after the kill: $left job(s) unfinished, $taken of the leases $held_leases taken over; leaders $(leaders)"
  lease_secs=$(sql "SELECT string_agg(name || ' ' || round((extract(epoch FROM acquired_at) - $t_kill)::numeric, 1) || ' s', ', ' ORDER BY name) FROM leader_leases WHERE name IN ($leases_list)")
  reclaim=$(sql "SELECT round(max(s)::numeric, 1) FROM (SELECT min(extract(epoch FROM a.started_at)) - $t_kill s FROM job_attempts a WHERE a.job_id IN ($quoted) AND a.worker = '$survivor' GROUP BY a.job_id) x")
  finished=$(sql "SELECT round((max(extract(epoch FROM updated_at)) - $t_kill)::numeric, 1) FROM jobs WHERE id IN ($quoted)")
  all_done=$(sql "SELECT round((max(extract(epoch FROM updated_at)) - $t_kill)::numeric, 1) FROM jobs WHERE request_id = '$req'")
  pass "$survivor took over the leases after: $lease_secs"
  say "TAKEOVER  leases: $lease_secs; $leader's jobs claimed again by $survivor ${reclaim} s after the kill, finished ${finished} s after it; every job of the change finished ${all_done} s after it"
  # Exactly once: one successful attempt per job, the dead worker's attempts closed as lost.
  states=$(sql "SELECT string_agg(status, ' ') FROM (SELECT status FROM jobs WHERE request_id = '$req' ORDER BY created_at) s")
  [ -z "$(echo "$states" | tr ' ' '\n' | grep -v '^succeeded$')" ] && pass "every job of the change succeeded: $states" || fail "jobs of the change: $states"
  twice=$(sql "SELECT count(*) FROM (SELECT j.id FROM jobs j LEFT JOIN job_attempts a ON a.job_id = j.id AND a.outcome = 'succeeded' WHERE j.request_id = '$req' GROUP BY j.id HAVING count(a.job_id) <> 1) x")
  [ "$twice" -eq 0 ] && pass "each job succeeded on exactly one attempt" || fail "$twice job(s) did not succeed exactly once"
  dead=$(sql "SELECT string_agg(coalesce(outcome, 'open'), ' ') FROM job_attempts WHERE job_id IN ($quoted) AND worker = '$leader'")
  [ -z "$(echo "$dead" | tr ' ' '\n' | grep -v '^lost$')" ] && pass "$leader's attempts were closed as lost: $dead" || fail "$leader's attempts: $dead"
  web=$(incus_ list "$APP-web-01" --project apelora -c ns --format csv | sort)
  [ "$(echo "$web" | grep -c .)" -eq 8 ] && [ "$(echo "$web" | grep -c ',RUNNING$')" -eq 8 ] && [ -z "$(echo "$web" | grep -E -- '-s[0-9]+,' || true)" ] \
    && pass "exactly eight web replicas, all running: $(echo "$web" | cut -d, -f1 | tr '\n' ' ')" || fail "web replicas after the takeover: $(echo "$web" | tr '\n' ' ')"
  start_worker "${leader#"$APP"-w}"
  for _ in $(seq 1 30); do curl -s -m 2 -o /dev/null -f "http://127.0.0.1:$(metrics_port "${leader#"$APP"-w}")/readyz" && break; sleep 1; done
  pass "$leader started again (as systemd would) and ready; leader leases now: $(leaders)"
  t_down=$(sql "SELECT clock_timestamp()")
  res=$(api -X POST -H 'Idempotency-Key: demo-scale-down' -d "$(echo "$body" | jq '.removeMissing = true')" "$API/applications/$APP/deployments")
  [ "$(echo "$res" | jq '[.plan.items[] | select(.action == "remove")] | length')" -eq 6 ] || fail "scaling back to two replicas: $res"
  for _ in $(seq 1 60); do
    [ "$(sql "SELECT count(*) FROM jobs WHERE application_id = '$app_id' AND created_at >= '$t_down' AND status IN ('pending', 'running')")" -eq 0 ] && break
    sleep 5
  done
  touch "$run/stop-watch"; wait "$watcher" || true
  rm -f "$run/stop-watch"   # the later steps' watchers run until it exists
  web=$(incus_ list "$APP-web-01" --project apelora -c n --format csv | sort | tr '\n' ' ')
  [ "$web" = "$APP-web-01 $APP-web-01-r2 " ] && pass "back to two web replicas: $web" || fail "web replicas after scaling back: $web"
  requests=$(( $(wc -w < "$watch") - $(wc -l < "$watch") )); failed=$({ grep -o FAIL "$watch" || true; } | wc -l | tr -d ' ')
  f_first=$({ grep FAIL "$watch" || true; } | head -1 | cut -d' ' -f1); f_last=$({ grep FAIL "$watch" || true; } | tail -1 | cut -d' ' -f1)
  say "TAKEOVER  service while scaling to eight, killing $leader at $(date -r "${t_kill%.*}" +%T 2>/dev/null || date -d "@${t_kill%.*}" +%T) and scaling back: $requests requests, $failed failed${f_first:+ (from $f_first to $f_last)}"
  say "attempts by worker so far: $(shared)"
  if [ "${DEMO_STOP_AFTER:-}" = workers ]; then say "stopped after the worker takeover (DEMO_STOP_AFTER=workers)"; exit 0; fi
fi

# --- A replica fails its health check (running, but its port is closed) ------------------
sick=$APP-web-01-r2
health_of() { api "$API/applications/$APP/status" | jq -r --arg i "$1" '.items[] | select(.instance==$i) | .health.health // "none"'; }
# Only this run's restarts: the audit log is append-only, so earlier runs' entries for the same
# instance name are still there.
restarts_of() { api "$API/audit?action=application.replica.restart-unhealthy&target=apelora/$1&from=$started" | jq '.items | length'; }
nginx_port() {   # moves the replica's NGINX to another port (the change survives a restart)
  echo "incus exec $sick --project apelora -- sh -c \"sed -i 's/listen  *$1;/listen $2;/; s/listen  *\\[::\\]:$1;/listen [::]:$2;/' /etc/nginx/conf.d/default.conf && nginx -s reload\" </dev/null" | member apelora-incus
}
[ "$(health_of "$sick")" = healthy ] || sleep 30
[ "$(health_of "$sick")" = healthy ] && pass "$sick reported healthy (port check passing)" || fail "$sick health: $(health_of "$sick")"
nginx_port 80 8081
t0=$(date +%s)
for _ in $(seq 1 18); do sleep 5; [ "$(health_of "$sick")" = unhealthy ] && break; done
[ "$(health_of "$sick")" = unhealthy ] && pass "$sick unhealthy $(( $(date +%s) - t0 )) s after its port closed" || fail "$sick not reported unhealthy"
out=$(probe "$svc"); say "service while $sick fails: $out"
[[ $out != *FAIL* && $out != *"$sick"* ]] && pass "service answers from the healthy replica only" || fail "service: $out"
for _ in $(seq 1 18); do sleep 5; [ "$(restarts_of "$sick")" -ge 1 ] && break; done
[ "$(restarts_of "$sick")" -eq 1 ] && pass "$sick restarted once by the supervisor $(( $(date +%s) - t0 )) s after its port closed" || fail "restarts: $(restarts_of "$sick")"
sleep 40   # still failing after the restart (the change persisted): no second restart within the cooldown
[ "$(restarts_of "$sick")" -eq 1 ] && pass "no restart loop: still one restart while it keeps failing" || fail "restarted $(restarts_of "$sick") times"
nginx_port 8081 80
t0=$(date +%s)
for _ in $(seq 1 18); do sleep 5; [ "$(health_of "$sick")" = healthy ] && break; done
[ "$(health_of "$sick")" = healthy ] && pass "$sick healthy again $(( $(date +%s) - t0 )) s after its port reopened" || fail "$sick did not recover"

# --- Publishing (the outside network routes the address to the application's router) --
router=$(incus_ network get "$APP" volatile.network.ipv4.address --project apelora)
published=""
# Three rounds: on the lab a first attempt from every member sometimes gets no answer within
# 3 s (seen twice in eight runs on 2026-10-26, cause not found); a real outage fails all three.
for round in 1 2 3; do
  for m in $lab_vms; do
    r=$(echo "ip route replace $svc/32 via $router dev incusbr0; curl -s -m 3 http://$svc/ | head -1; ip route del $svc/32 via $router dev incusbr0" | member "$m")
    [ -n "$r" ] && published="$m" && break 2
  done
  sleep 5
done
if [ -z "$published" ]; then
  for lb in $(incus_ query "/1.0/networks/$APP/load-balancers?project=apelora" | jq -r '.[] | split("/") | last'); do
    say "load balancer $lb: $(incus_ query "/1.0/networks/$APP/load-balancers/$lb?project=apelora" | jq -c '{backends: [.backends[] | {(.name): .target_address}], ports: .ports, config}') state $(incus_ query "/1.0/networks/$APP/load-balancers/$lb/state?project=apelora" | jq -c '.backend_health')"
  done
fi
if [ -z "$published" ]; then
  # What a person debugging this needs while the application still exists: how each member
  # would reach the router, what answers (curl -v), and what OVN says about the router.
  for m in $lab_vms; do
    say "diagnostics on $m: $(printf '%s\n' \
      "ip route replace $svc/32 via $router dev incusbr0" \
      "echo route: \$(ip route get $svc | head -1)" \
      "echo neighbour: \$(ip neigh show $router dev incusbr0)" \
      "echo curl: \$(curl -sv -m 3 http://$svc/ 2>&1 | grep -E 'Trying|Connected|refused|timed out|HTTP/' | tr '\n' '|')" \
      "ip route del $svc/32 via $router dev incusbr0" | member "$m" | tr '\n' ' ')"
  done
  say "OVN routers: $(echo 'ovn-nbctl lr-list; for r in $(ovn-nbctl lr-list | awk "{print \$2}" | tr -d "()"); do echo "$r: $(ovn-nbctl lr-route-list $r | tr "\n" ";") nat: $(ovn-nbctl lr-nat-list $r | tr "\n" ";")"; done' | member apelora-incus | tr '\n' ' ')"
  say "gateway chassis: $(echo 'ovn-sbctl --columns=logical_port,chassis find port_binding type=chassisredirect' | member apelora-incus | tr '\n' ' ')"
  say "router uplink: $(incus_ network show "$APP" --project apelora | tr '\n' ' ')"
fi
[ -n "$published" ] && pass "published port reachable from outside (via $published, the network's gateway; round $round)" || fail "published port not reachable"
# DEMO_STOP_AFTER=publish repeats just the publishing check cheaply (about four minutes a run).
if [ "${DEMO_STOP_AFTER:-}" = publish ]; then say "stopped after publishing (DEMO_STOP_AFTER=publish)"; exit 0; fi

# --- A member fails ---------------------------------------------------------------------
victim=$(echo "$status" | jq -r --arg c "$(echo "$status" | jq -r '.items[] | select(.module=="client-01") | .location')" \
  '.items[] | select(.module=="web-01" and .location != $c and .location != "apelora-test-1") | .location' | head -1)
if [ -z "$victim" ]; then
  say "SKIP  member failure: no web replica away from the client and the OVN database member"
else
  stopped_vm=$(vm_of "$victim")
  say "force-stopping $victim ($stopped_vm)"
  t0=$(date +%s)
  limactl stop -f "$stopped_vm" >/dev/null 2>&1
  # Incus 7.0 refuses load balancer changes while a member is down, so the substitute may get no
  # traffic until the member returns. Then Apelora must say so, naming the member.
  ok=""; stuck=""
  for _ in $(seq 1 30); do
    sleep 10
    out=$(probe "$svc")
    if [[ $out != *FAIL* ]] && grep -q -- '-s1$' <<<"$(incus_ list --project apelora -c n --format csv)"; then ok=1; break; fi
    stuck=$(api "$API/applications/$APP/status" | jq -r '.trafficBlocked // empty')
    [ -n "$stuck" ] && break
  done
  if [ -n "$ok" ]; then pass "substitute serving; service whole again $(( $(date +%s) - t0 )) s after the failure"
  elif [ -n "$stuck" ]; then
    [[ $stuck == *"$victim"* ]] && pass "service stuck as Incus refuses load balancer changes, and the status says so after $(( $(date +%s) - t0 )) s: $stuck" \
      || fail "the status does not name $victim: $stuck"
  else fail "no recovery, and the status does not say why: $out"; fi
  limactl start "$stopped_vm" >/dev/null 2>&1; stopped_vm=""
  ok=""
  for _ in $(seq 1 30); do
    sleep 10
    n=$(incus_ list --project apelora -c n --format csv | grep -c "^$APP-web-01")
    [ "$n" -eq 2 ] && ok=1 && break
  done
  [ -n "$ok" ] && pass "member back; the extra replica was retired" || fail "duplicate replica not retired"
  if [ -n "$stuck" ]; then
    cleared=""
    for _ in $(seq 1 18); do
      [ -z "$(api "$API/applications/$APP/status" | jq -r '.trafficBlocked // empty')" ] && cleared=1 && break
      sleep 10
    done
    [ -n "$cleared" ] && pass "the stuck-traffic notice cleared once the member was back" || fail "the stuck-traffic notice stayed after the member returned"
  fi
fi

# --- Evacuation --------------------------------------------------------------------------
break_mode=${DEMO_BREAK_PATH:-}
client_loc=$(api "$API/applications/$APP/status" | jq -r '.items[] | select(.module=="client-01") | .location')
# Breaking the path needs the client on another member than the returning replica.
avoid=apelora-test-1; [ -n "$break_mode" ] && avoid="apelora-test-1|$client_loc"
target=$(api "$API/applications/$APP/status" | jq -r '.items[] | select(.module=="web-01") | .location' | grep -vxE "$avoid" | head -1)
[ -n "$target" ] || target=$(api "$API/applications/$APP/status" | jq -r '.items[] | select(.module=="web-01") | .location' | grep -v apelora-test-1 | head -1)
preview=$(api "$API/cluster/members/$target/evacuation")
[ "$(echo "$preview" | jq '.plan.blocked | length')" -eq 0 ] && pass "dry run for $target: $(echo "$preview" | jq -c '[.plan.items[] | [.instance, .impact]]')" || fail "evacuation blocked"
# Requests go to the service address the whole time, from before the evacuation until the
# replicas are back: Apelora takes a replica out of its service address before Incus moves it
# (both ways), so requests no longer go to a replica that is stopping.
# Start from a whole service: after the previous step the load balancer may still point at the
# retired substitute until a refused sync goes through. Both backends must be online in OVN.
lb_online() { incus_ query "/1.0/networks/$APP/load-balancers/$svc/state?project=apelora" | jq '[.backend_health // {} | to_entries[] | select([.value.ports[]?.status] | all(. == "online"))] | length'; }
for _ in $(seq 1 36); do [ "$(lb_online)" -eq 2 ] && break; sleep 5; done
[ "$(lb_online)" -eq 2 ] && pass "both web replicas are online behind the service address before the evacuation" || fail "the service was not whole before the evacuation"
watch="$run/watch"; : > "$watch"
( while [ ! -f "$run/stop-watch" ]; do echo "$(date +%T) $(probe "$svc")" >> "$watch"; done ) &
watcher=$!
# What the load balancer thinks of each backend meanwhile (for reading a failure afterwards).
( while [ ! -f "$run/stop-watch" ]; do echo "$(date +%T) $(incus_ query "/1.0/networks/$APP/load-balancers/$svc/state?project=apelora" | jq -c '[.backend_health // {} | to_entries[] | {(.key): [.value.ports[]?.status]}] | add')" >> "$run/lb-state"; sleep 2; done ) &
lbwatcher=$!
sleep 3
# The replica Incus moves away and back, and when the evacuation began (for the audit check).
mover=$(api "$API/applications/$APP/status" | jq -r --arg m "$target" '.items[] | select(.module=="web-01" and .location==$m) | .instance' | head -1)
evac_from=$(date -u +%Y-%m-%dT%H:%M:%SZ)
started=$(api -X POST -d "{\"confirm\":\"$target\"}" "$API/cluster/members/$target/evacuate")
evacuated=$target
say "evacuate: $(echo "$started" | jq -r .drain)"
[[ $(echo "$started" | jq -r .drain) == Took* ]] && pass "the replicas on $target left their service address before Incus moved them" || fail "no drain before the evacuation: $started"
for _ in $(seq 1 30); do sleep 5; [ "$(api "$API/cluster" | jq -r --arg m "$target" '.members[] | select(.name==$m) | .status')" = Evacuated ] && break; done
# The moved replica rejoins its service address at the next supervision pass (10 s here).
sleep 20
say "while $target is evacuated: $(incus_ list "$APP-web-01" --project apelora -f csv -c nsL4 | tr '\n' ' ')· backends $(incus_ query "/1.0/networks/$APP/load-balancers/$svc?project=apelora" | jq -c '[.backends[] | {(.name): .target_address}] | add')"
# Which member is the application network's gateway (its router's external port), for issue #51.
gw_uuid=$(incus_ config get "$mover" volatile.uuid --project apelora)
say "the network's gateway is on $(printf '%s\n' "p=\$(ovn-nbctl --no-leader-only --bare --columns=name list logical_switch_port | grep -- '$gw_uuid' | head -1); c=\$(ovn-sbctl --no-leader-only --bare --columns=chassis find port_binding logical_port=cr-\${p%%-instance-*}-lr-lrp-ext); ovn-sbctl --no-leader-only --bare --columns=hostname list chassis \$c" | member apelora-incus | tr -d '\n')"
# --- Issue #51 on purpose (DEMO_BREAK_PATH=plan prints it, DEMO_BREAK_PATH=1 does it) -------
# A temporary OVN ACL on the application's switch drops only the client's TCP port 80 to the
# returning replica's port. OVN's health check comes from its own source address, so it still
# passes, as in #51. The replica must stay out of the service address while the path is broken,
# and rejoin once the ACL is gone. The cleanup removes the ACL in any case.
break_ls=""; break_match=""
if [ -n "$break_mode" ]; then
  if [ "$client_loc" = "$target" ]; then
    say "SKIP  path break: the client runs on $target, so no other member can check the returning replica"
    break_mode=""
  else
    mover_ip=$(incus_ list "$mover" --project apelora -f csv -c 4 | grep -o '^[0-9.]*' | head -1)
    client_ip=$(incus_ list "$APP-client-01" --project apelora -f csv -c 4 | grep -o '^[0-9.]*' | head -1)
    found=$(printf '%s\n' "for p in \$(ovn-nbctl --no-leader-only --bare --columns=name list logical_switch_port); do a=\" \$(ovn-nbctl --no-leader-only --bare --columns=addresses,dynamic_addresses list logical_switch_port \$p | tr '\n' ' ') \"; case \"\$a\" in *\" $mover_ip \"*) echo \"\$(ovn-nbctl --no-leader-only lsp-get-ls \$p | tr -d '()' | awk '{print \$2}') \$p\";; esac; done" | member apelora-incus)
    break_ls=${found%% *}; break_lsp=${found##* }
    break_match="outport == \"$break_lsp\" && ip4.src == $client_ip && tcp.dst == 80"
    [ -n "$mover_ip" ] && [ -n "$client_ip" ] && [ -n "$break_ls" ] && [ "$break_ls" != "$break_lsp" ] || fail "path break: cannot find the replica's port ($mover_ip: $found)"
    say "path break plan: on $break_ls, to-lport priority 32000, drop $break_match ($mover at $mover_ip, $APP-client-01 at $client_ip on $client_loc), applied right after the restore takes $mover out of its service address"
    [ "$break_mode" = 1 ] || { say "DEMO_BREAK_PATH=$break_mode: nothing is broken"; break_mode=""; }
  fi
fi
restored=$(api -X POST -d "{\"confirm\":\"$target\"}" "$API/cluster/members/$target/restore")
if [ -n "$break_mode" ]; then
  echo "$break_ls|$break_match" > "$run/break-acl"
  printf '%s\n' "ovn-nbctl --no-leader-only --type=switch acl-add $break_ls to-lport 32000 '$break_match' drop" | member apelora-incus
  say "path broken: $(printf '%s\n' "ovn-nbctl --no-leader-only acl-list $break_ls | grep 32000" | member apelora-incus)"
fi
say "restore: $(echo "$restored" | jq -r .drain)"
[[ $(echo "$restored" | jq -r .drain) == Took* ]] && pass "the replicas returning to $target left their service address before Incus moved them back" || fail "no drain before the restore: $restored"
for _ in $(seq 1 30); do sleep 5; [ "$(api "$API/cluster" | jq -r --arg m "$target" '.members[] | select(.name==$m) | .status')" = Online ] && break; done
evacuated=""
if [ -n "$break_mode" ]; then
  # The replica runs on the restored member again, and the client cannot reach it.
  back=""
  for _ in $(seq 1 24); do
    back=$(incus_ list "$mover" --project apelora -f csv -c sL4 | grep -o "^RUNNING,$target,[0-9.]*" | cut -d, -f3)
    [ -n "$back" ] && break; sleep 5
  done
  [ -n "$back" ] || fail "$mover did not run on $target again"
  in_lb() { incus_ query "/1.0/networks/$APP/load-balancers/$svc?project=apelora" | jq --arg ip "$back" '[.backends[] | select(.target_address == $ip)] | length'; }
  # Watched for 45 s from when it runs again (the worker holds it for 120 s at most).
  t0=$(date +%s); held=0
  while [ "$held" -lt 45 ]; do [ "$(in_lb)" -eq 0 ] || break; sleep 5; held=$(( $(date +%s) - t0 )); done
  out=$(probe "$back"); say "$mover at $back from the client while the path is broken: $out"
  [[ $out == *FAIL* && $out != *"$mover"* ]] && pass "the client cannot reach $mover at $back (path broken)" || fail "the path is not broken: $out"
  why=$(api "$API/jobs?kind=network.sync&application=$APP&limit=5" | jq -r '[.items[].lastError | select(. != null)][0] // empty')
  say "backends while broken: $(incus_ query "/1.0/networks/$APP/load-balancers/$svc?project=apelora" | jq -c '[.backends[] | {(.name): .target_address}] | add') · health $(incus_ query "/1.0/networks/$APP/load-balancers/$svc/state?project=apelora" | jq -c '.backend_health')"
  [ "$held" -ge 45 ] && [ "$(in_lb)" -eq 0 ] && [[ $why == *"$mover"* ]] && pass "$mover kept out of the service address for $held s while the client cannot reach it; the sync says: $why" \
    || fail "$mover joined while the path was broken (after $held s; sync: $why)"
  mark
  printf '%s\n' "ovn-nbctl --no-leader-only --type=switch acl-del $break_ls to-lport 32000 '$break_match'" | member apelora-incus
  rm -f "$run/break-acl"
  t0=$(date +%s); joined=""
  for _ in $(seq 1 36); do [ "$(in_lb)" -eq 1 ] && joined=1 && break; sleep 5; done
  # Only what the worker logged after the fix.
  how=$({ since_mark | grep -E "apelora/$mover( |$)" | grep -oE 'answers from other members|anyway after the hold' || true; } | tail -1)
  [ -n "$joined" ] && [ "$how" = "answers from other members" ] && pass "$mover rejoined $(( $(date +%s) - t0 )) s after the path was fixed, because the client reached it" \
    || fail "$mover after the fix: joined=${joined:-no}, worker: ${how:-nothing}"
fi
# The returning replica rejoins once it runs on the member again; watch it serve for a while,
# through the service address and at its own address from the client (issue #51: reachable from
# its own member, where OVN's health check runs, but not from the others).
settle=${DEMO_SETTLE_SECS:-30}
# The address the load balancer sends the returning replica's share to, once it is a backend
# again (it can be held out for up to 120 s; ADR 0021). An `incus list` name is a prefix, so
# `demo-web-01` would match `demo-web-01-r2` too: match the whole name.
backend=r1; [[ $mover == *-r2 ]] && backend=r2
own=""
for _ in $(seq 1 30); do
  own=$(incus_ query "/1.0/networks/$APP/load-balancers/$svc?project=apelora" | jq -r --arg b "$backend" '.backends[] | select(.name == $b) | .target_address' | head -1)
  [ -n "$own" ] && break; sleep 5
done
say "$mover is backend $backend at ${own:-nothing}; Incus reports $(incus_ list "^$mover\$" --project apelora -f csv -c nsL4 | tr '\n' ' ')"
client_at=$(api "$API/applications/$APP/status" | jq -r '.items[] | select(.module=="client-01") | .location')
say "watching $mover at $own from the client on $client_at, and the service address, for $settle s"
direct="$run/direct"; : > "$direct"
if [ -n "$own" ]; then
  ( while [ ! -f "$run/stop-direct" ]; do echo "$(date +%T) $(probe "$own")" >> "$direct"; done ) &
  directwatcher=$!
fi
# Read-only snapshots of the path (path-capture.sh): one 30 s into the window to compare with,
# and, the first time requests fail in the window, one then and one 90 s later (issue #51).
win_start=$(date +%T)
(
  sleep 30
  bash "$here/path-capture.sh" "$APP" "$mover" "$APP-client-01" "$svc" > "$run/capture-baseline.txt" 2>&1
  n=0
  while [ ! -f "$run/stop-direct" ] && [ "$n" -lt 2 ]; do
    fails=$({ awk -v s="$win_start" '$1 >= s' "$watch" "$direct" | grep -c FAIL || true; })
    if [ "$fails" -ge 3 ]; then
      n=$((n + 1))
      echo "$(date +%T) $fails request rounds with a failure in the window" > "$run/capture-fail-$n.txt"
      bash "$here/path-capture.sh" "$APP" "$mover" "$APP-client-01" "$svc" >> "$run/capture-fail-$n.txt" 2>&1
      [ "$n" -lt 2 ] && sleep 90
    fi
    sleep 5
  done
) &
capturer=$!
sleep "$settle"
touch "$run/stop-watch" "$run/stop-direct"; wait "$watcher" "$lbwatcher" ${directwatcher:-} "$capturer" || true
for c in "$run"/capture-*.txt; do [ -f "$c" ] && say "path capture: $c"; done
d_requests=$(( $(wc -w < "$direct") - $(wc -l < "$direct") )); d_failed=$({ grep -o FAIL "$direct" || true; } | wc -l | tr -d ' ')
d_first=$({ grep FAIL "$direct" || true; } | head -1 | cut -d' ' -f1); d_last=$({ grep FAIL "$direct" || true; } | tail -1 | cut -d' ' -f1)
say "$mover at its own address after the restore: $d_requests requests, $d_failed failed${d_first:+ (from $d_first to $d_last)}"
{ echo "$mover at $own from the client on $client_at:"; cat "$direct"; } >> "$log"
requests=$(( $(wc -w < "$watch") - $(wc -l < "$watch") )); failed=$({ grep -o FAIL "$watch" || true; } | wc -l | tr -d ' ')
{ grep FAIL "$watch" || true; } | while read -r line; do say "a request failed at ${line%% *}"; done
{ echo "load balancer backend health during the window:"; cat "$run/lb-state"; } >> "$log"
say "service during the evacuation and the restore: $requests requests, $failed failed"
# What a person needs to tell a broken path from a stale address (issue #51): the replica's
# addresses now, the backends, and its OVN port (addresses it may use, and where it is bound).
uuid=$(incus_ config get "$mover" volatile.uuid --project apelora)
say "after the window: $mover in Incus: $(incus_ list "^$mover\$" --project apelora -f csv -c nsL4 | tr '\n' ' ')· backends $(incus_ query "/1.0/networks/$APP/load-balancers/$svc?project=apelora" | jq -c '[.backends[] | {(.name): .target_address}] | add') · OVN port: $(printf '%s\n' "p=\$(ovn-nbctl --no-leader-only --bare --columns=name list logical_switch_port | grep -- '$uuid' | head -1); echo \$p; ovn-nbctl --no-leader-only --columns=dynamic_addresses,port_security list logical_switch_port \$p; echo chassis \$(ovn-sbctl --no-leader-only --bare --columns=chassis find port_binding logical_port=\$p)" | member apelora-incus | tr '\n' ' ')"
count_log() { { worker_logs | grep -E "$1" || true; } | wc -l | tr -d ' '; }
say "checks before a replica joins its service address (worker log): $(count_log 'answers from other members') passed, $(count_log 'stays out of its service address') held, $(count_log 'joins its service address unchecked') unchecked, $(count_log 'anyway after the hold') joined after the hold; after joining (reach watch): $(count_log 'it leaves its service address until it answers again') taken out, $(count_log 'goes back to its service address') put back"
{ worker_logs | grep -E 'reach: ' || true; } | sed 's/\x1b\[[0-9;]*m//g' | cut -c1-400 >> "$log"
# The health check is re-applied only as a repair, never after a change (issue #51).
say "health check repairs (worker log, first per load balancer): $(count_log 'health check was re-applied') made, $(count_log 'health check could not be re-applied') failed"
say "the workers' checks so far: $({ for n in $(seq 1 "$workers"); do curl -s -m 3 "http://127.0.0.1:$(metrics_port "$n")/metrics"; done | grep -E '^apelora_supervisor_actions_total\{.*action="(rejoin_check|reach_watch|health_check_repair)"' || true; } | sed -E 's/^apelora_supervisor_actions_total\{.*(action="[a-z_]+",outcome="[a-z_]+")\}/\1/' | tr '\n' ' ')"
# Draining removes the ten seconds in which a moving replica still got requests (issue #50).
# What is left on the lab is a rare single request lost while OVN applies a change: allow one
# in a thousand, and fail on anything more (a replica unreachable after it moved back, issue #51).
[ "$requests" -ge 40 ] && [ $(( failed * 1000 )) -le "$requests" ] && pass "$failed of $requests requests failed while $target was evacuated and restored (at most one in a thousand)" || fail "$failed of $requests requests failed during the evacuation and the restore"
# The returning replica must serve again, not only cause no failures: on 2026-12-11 it stayed out
# of its service address for the whole window, the service ran on one replica, and the counts
# above looked clean (issue #51; the supervisor had marked the move synced while a sync ran).
final=$(incus_ query "/1.0/networks/$APP/load-balancers/$svc?project=apelora" | jq -r --arg b "$backend" '.backends[] | select(.name == $b) | .target_address' | head -1)
[ -n "$own" ] && [ -n "$final" ] && [ "$d_requests" -gt 0 ] && pass "$mover serves again after the restore: backend $backend at $final, $d_requests requests answered at its own address" \
  || fail "$mover is not serving after the restore: backend $backend ${final:-missing} at the end of the window (${own:-missing} at its start), $d_requests requests sent to its own address"
pass "member restored"
# Incus starts the replicas it moves; the supervisor must not start them as well (issue #52).
moved_starts=$(api "$API/audit?action=application.replica.restart&from=$evac_from" | jq '.items | length')
[ "$moved_starts" -eq 0 ] && pass "the supervisor left the moved replicas for Incus to start" || fail "the supervisor started $moved_starts replica(s) during the evacuation or the restore"

# --- A rolling update (issue #48) --------------------------------------------------------
# The same design with one setting changed: each web replica is replaced by a new one, which
# must pass its service's health check before the old one leaves the service address and is
# deleted. Requests go to the service address the whole time.
for _ in $(seq 1 36); do [ "$(lb_online)" -eq 2 ] && break; sleep 5; done
[ "$(lb_online)" -eq 2 ] && pass "both web replicas are online behind the service address before the update" || fail "the service was not whole before the update"
rm -f "$run/stop-watch"; : > "$watch"
( while [ ! -f "$run/stop-watch" ]; do echo "$(date +%T) $(probe "$svc")" >> "$watch"; done ) &
watcher=$!
sleep 3
update_body=$(echo "$body" | jq '(.modules[] | select(.module == "web-01") | .spec.config["environment.DEMO_RELEASE"]) = "2"')
res=$(api -X POST -H 'Idempotency-Key: demo-2' -d "$update_body" "$API/applications/$APP/deployments")
say "plan: $(echo "$res" | jq -c '[.plan.items[] | [.instance, .action, (.outdated // [] | join("+"))]]')"
op=$(echo "$res" | jq -r '.operation // empty')
[ "$(echo "$res" | jq '[.plan.items[] | select(.action == "replace")] | length')" -eq 2 ] && [ -n "$op" ] \
  && pass "both web replicas are planned for replacement, by one update operation" || fail "no rolling update: $res"
t0=$(date +%s); ostate=""
for _ in $(seq 1 120); do
  ostate=$(api "$API/applications/$APP/operations/$op" | jq -r .state)
  case "$ostate" in succeeded|failed|cancelled) break ;; esac
  sleep 5
done
touch "$run/stop-watch"; wait "$watcher" || true
oinfo=$(api "$API/applications/$APP/operations/$op")
[ "$ostate" = succeeded ] && pass "the update replaced both replicas in $(( $(date +%s) - t0 )) s" || fail "the update ended $ostate: $(echo "$oinfo" | jq -r .error)"
now_web=$(incus_ list "$APP-web-01" --project apelora -f csv -c n | sort | tr '\n' ' ')
[ "$now_web" = "$APP-web-01-r2-u1 $APP-web-01-u1 " ] && pass "the replicas are now $now_web" || fail "replicas after the update: $now_web"
release=$(incus_ config get "$APP-web-01-u1" environment.DEMO_RELEASE --project apelora)
[ "$release" = 2 ] && pass "the new replicas run the design's setting (DEMO_RELEASE=2)" || fail "setting after the update: $release"
requests=$(( $(wc -w < "$watch") - $(wc -l < "$watch") )); failed=$({ grep -o FAIL "$watch" || true; } | wc -l | tr -d ' ')
{ grep FAIL "$watch" || true; } | while read -r line; do say "a request failed at ${line%% *}"; done
[ "$requests" -ge 40 ] && [ $(( failed * 1000 )) -le "$requests" ] && pass "$failed of $requests requests failed during the update (at most one in a thousand)" || fail "$failed of $requests requests failed during the update"
again=$(api -X POST -H 'Idempotency-Key: demo-3' -d "$update_body" "$API/applications/$APP/deployments")
[ "$(echo "$again" | jq '[.plan.items[] | select(.action != "keep")] | length')" -eq 0 ] && [ "$(echo "$again" | jq -r '.operation // empty')" = "" ] \
  && pass "deployed again unchanged: nothing is replaced" || fail "a second deployment still changes something: $(echo "$again" | jq -c .plan.items)"

say "audit: $(api "$API/audit?limit=50" | jq -c '[.items[] | select(.actor=="supervisor" or .actor=="demo") | .action] | group_by(.) | map({(.[0]): length}) | add')"
if [ "$workers" -eq 2 ]; then
  s=$(shared)
  [ "$(echo "$s" | tr ' ' '\n' | grep -c "^$APP-w[12]=")" -eq 2 ] && pass "both workers ran the application's jobs over the run: $s" || fail "the work was not shared: $s"
  # Two workers on one database are one plane (ADR 0027): neither may have stopped on its record.
  ready=""; for n in 1 2; do ready="$ready $(curl -s -m 2 -o /dev/null -w '%{http_code}' "http://127.0.0.1:$(metrics_port "$n")/readyz")"; done
  [ "$ready" = " 200 200" ] && pass "both workers still ready at the end: one plane, neither stopped on its record" \
    || fail "worker readiness at the end:$ready ($(worker_logs | sed 's/\x1b\[[0-9;]*m//g' | { grep 'plane:' || true; } | head -2 | cut -c1-200 | tr '\n' ';'))"
  # Each leader role changed hands only at the takeover: one acquisition at the start, and one
  # more for each lease the killed worker held. More means a lease lapsed under load.
  for name in $(sql "SELECT name FROM leader_leases ORDER BY name"); do
    got=$({ worker_logs | sed 's/\x1b\[[0-9;]*m//g' | grep 'leader: lease acquired' | grep -E "lease=$name( |$)" || true; } | wc -l | tr -d ' ')
    want=1; [[ ",$held_leases," == *",$name,"* ]] && want=2
    if [ "$got" -eq "$want" ]; then pass "leader role $name acquired $got time(s): at the start$([ "$want" -eq 2 ] && echo ' and at the takeover')"
    else say "NOTE  leader role $name acquired $got times (expected $want): $(worker_logs | sed 's/\x1b\[[0-9;]*m//g' | grep -E "leader: lease (acquired|lost).*lease=$name( |$)" | cut -c1-30 | tr '\n' ';')"; fi
  done
fi
say "DEMONSTRATION PASSED"
