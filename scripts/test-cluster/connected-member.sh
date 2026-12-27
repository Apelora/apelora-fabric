#!/opt/homebrew/bin/bash
# SPDX-License-Identifier: AGPL-3.0-only
# The member Apelora talks to fails (S10, ADR 0029), on the disposable test cluster: deploys a
# small application through a control plane and a worker of its own, makes the member that holds
# one web replica (and not the client) the first address in APELORA_INCUS_URL, force-stops that
# member's VM, and measures how long Apelora took to move to another address, to put a
# substitute replica in place and to send it requests, and how the service answered meanwhile.
# Then it starts the member again and measures, for up to 240 s (a returning replica may wait
# 120 s to rejoin, ADR 0021), until one instance per replica is left and both answer through the
# service address, with the requests that failed meanwhile; then it removes everything it made.
# A backend is found by its description, which starts with its instance's name (backends are
# named r1, r2, r1-s1, …), and each web replica's page, the substitute's too, holds its name.
#
# Layout "beside" deploys one web replica per member (four), so the substitute must land on a
# member that already holds another replica. When the member returns, spreading then keeps the
# returned original (ADR 0021 amendment, point 1): the run checks that the original rejoins the
# service address before the substitute leaves it, that the service address never lists fewer
# than four replicas meanwhile, that the substitute is deleted and the four originals answer.
#
#   bash scripts/test-cluster/connected-member.sh              # plan: what it would change, nothing changed
#   bash scripts/test-cluster/connected-member.sh run          # do it (two replicas, the substitute on a member of its own)
#   bash scripts/test-cluster/connected-member.sh plan beside  # the same with one replica per member
#   bash scripts/test-cluster/connected-member.sh run beside
#   CMF_OCI_SERVER=https://docker.io bash … run            # NGINX from Docker Hub (default: public.ecr.aws, same digest)
#
# Lab change it makes (once, kept): each member's API listens on every address
# (core.https_address=[::]:8443), as the first member does, so the workstation reaches all four;
# members joined with only their cluster address listen on that alone.
# Needs: four members online (scripts/test-cluster/up.sh, add-member.sh, ovn.sh, placement.sh),
# Docker for a PostgreSQL of its own, jq. Names: application "cmf", database container
# apelora-cmf-db, API on 127.0.0.1:8095, worker metrics on 127.0.0.1:9495.
set -euo pipefail

mode=${1:-plan}
layout=${2:-apart}
[[ ($mode == plan || $mode == run) && ($layout == apart || $layout == beside) ]] \
  || { echo "usage: connected-member.sh [plan|run] [apart|beside]" >&2; exit 2; }
# apart: two replicas, so a substitute has a member of its own; beside: one per member.
replicas=2; [[ $layout == apart ]] || replicas=4
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../.." && pwd)
# shellcheck source=scripts/test-cluster/guard.sh
source "$here/guard.sh"
[[ $mode == plan ]] || no_installed_worker
run=$(mktemp -d -t apelora-cmf)
log="$run/run.log"
APP=cmf
DB=apelora-cmf-db
DB_PORT=${CMF_DB_PORT:-15463}
export APELORA_API_ADDR=${CMF_API_ADDR:-127.0.0.1:8095}
API=http://$APELORA_API_ADDR/api/v1
METRICS=127.0.0.1:${CMF_METRICS_PORT:-9495}
export DATABASE_URL=postgres://apelora:apelora-dev-only@127.0.0.1:$DB_PORT/apelora
# shellcheck disable=SC1091
source "$HOME/.config/apelora/test-cluster/env"

say() { printf '%s %s\n' "$(date +%T)" "$*" | tee -a "$log"; }
pass() { say "PASS  $*"; }
fail() { say "FAIL  $*"; exit 1; }
member() { limactl shell --workdir / "$1" sudo bash -s 2>>"$log"; }   # script on stdin
vm_of() { if [[ $1 == apelora-test-1 ]]; then echo apelora-incus; else echo "apelora-incus-${1#apelora-test-}"; fi; }
lab_vms="apelora-incus apelora-incus-2 apelora-incus-3 apelora-incus-4"
# Incus commands go through a member that is not stopped.
cli_vm=apelora-incus-2
incus_() { echo "incus $* </dev/null" | member "$cli_vm"; }
sql() { docker exec -i "$DB" psql -U apelora -d apelora -At -c "$1"; }
api() { curl -sS -H @- -H 'Content-Type: application/json' "$@" <<<"Authorization: Bearer $(cat "$run/token")"; }
wait_job() {
  local id=$1 st=""
  for _ in $(seq 1 60); do
    st=$(api "$API/jobs/$id" | jq -r .status)
    if [[ $st == succeeded || $st == failed ]]; then break; fi
    sleep 5
  done
  echo "$st"
}
probe() {   # 6 requests to the service address from the client; prints what answered
  echo "incus exec $APP-client-01 --project apelora -- bash -c 'out=\"\"; for i in \$(seq 1 6); do r=\$(timeout 2 bash -c \"exec 3<>/dev/tcp/$1/80; printf \\\"GET / HTTP/1.0\\r\\n\\r\\n\\\" >&3; tail -1 <&3\" 2>/dev/null); out=\"\$out \${r:-FAIL}\"; done; echo \$out' </dev/null" | member "$cli_vm"
}
lima0_of() { echo "ip -4 -o addr show lima0 | awk '{print \$4}' | cut -d/ -f1" | member "$1"; }

say "S10 lab run ($mode, layout $layout: $replicas web replicas) — run directory $run"
members=$(incus_ cluster list --format csv -c ns)
say "members: $(echo "$members" | tr '\n' ' ')"
[ "$(echo "$members" | grep -c ONLINE)" -eq 4 ] || fail "four online members are needed"
say "Incus $(echo 'dpkg-query -W -f "\${Version}" incus' | member "$cli_vm") on every member: $(for v in $lab_vms; do echo 'dpkg-query -W -f "\${Version} " incus' | member "$v"; done)"
say "instances on the cluster now: $(incus_ list --all-projects -c en --format csv | tr '\n' ' ')"
# Another run on the lab (its instances, its service address from the one routed range) means
# wait: this run stops a member and takes the plane over.
others=$(incus_ list --project apelora -c n --format csv | tr '\n' ' ')
[ -z "${others// /}" ] || fail "project apelora holds instances ($others): another run is in progress, or left them; wait for a quiet lab"
# Layout beside relies on the replica anti-affinity scriptlet (placement.sh) to put one replica
# on each member.
if [[ $layout == beside ]]; then
  [[ $(incus_ config get instances.placement.scriptlet) == *instance_placement* ]] \
    || fail "layout beside needs the placement scriptlet: run scripts/test-cluster/placement.sh first"
  say "placement scriptlet installed: one replica per member"
fi

# --- Each member's API reachable from here ---------------------------------------------------
declare -A addr_of
for v in $lab_vms; do
  m=apelora-test-1; [[ $v == apelora-incus ]] || m=apelora-test-${v#apelora-incus-}
  addr_of[$m]=$(lima0_of "$v")
  listen=$(incus_ config get core.https_address --target "$m")
  if [[ $listen == "[::]:8443" ]]; then
    say "$m: API on every address ($listen); from here https://${addr_of[$m]}:8443"
  elif [[ $mode == plan ]]; then
    say "PLAN  $m listens on $listen only: would set core.https_address=[::]:8443 (adds https://${addr_of[$m]}:8443)"
  else
    incus_ config set core.https_address "[::]:8443" --target "$m"
    say "$m: core.https_address $listen -> [::]:8443"
  fi
done
if [[ $mode == plan ]]; then
  say "PLAN  then: PostgreSQL container $DB on 127.0.0.1:$DB_PORT, a control plane on $APELORA_API_ADDR and a worker (metrics $METRICS) of this checkout, application $APP (a client and $replicas NGINX replicas), the member with one replica and not the client named first in APELORA_INCUS_URL, its VM force-stopped, started again, everything removed"
  exit 0
fi
for m in "${!addr_of[@]}"; do
  code=$(curl -s -o /dev/null -w '%{http_code}' -m 5 --cacert "$APELORA_INCUS_SERVER_CERT" --cert "$APELORA_INCUS_CLIENT_CERT" --key "$APELORA_INCUS_CLIENT_KEY" \
    --resolve "$APELORA_INCUS_TLS_SERVER_NAME:8443:${addr_of[$m]}" "https://$APELORA_INCUS_TLS_SERVER_NAME:8443/1.0" || true)
  [[ $code == 200 ]] && pass "$m answers at ${addr_of[$m]}:8443 with the pinned cluster certificate" || fail "$m at ${addr_of[$m]}:8443: HTTP $code"
done

stopped_vm=""
cleanup() {
  set +e
  say "cleanup"
  touch "$run/stop-watch"
  [ -n "$stopped_vm" ] && limactl start "$stopped_vm" >/dev/null 2>&1
  if [ -s "$run/token" ] && curl -s -m 2 -o /dev/null "$API/health"; then
    api -X POST -H 'Idempotency-Key: cmf-cleanup' \
      -d '{"project":"apelora","document":{"apiVersion":"fabric.apelora/v1alpha1"},"modules":[],"connections":[],"removeMissing":true}' \
      "$API/applications/$APP/deployments" >/dev/null
    for _ in $(seq 1 36); do
      [ -z "$(incus_ list --project apelora -c n --format csv | grep "^$APP-" || true)" ] && break
      sleep 5
    done
    sleep 15   # the network's own sync after the instances
  fi
  [ -s "$run/cp.pid" ] && kill "$(cat "$run/cp.pid")"
  [ -s "$run/worker.pid" ] && kill "$(cat "$run/worker.pid")"
  sleep 2
  # Whatever the application left (a failed run): its instances, load balancers, network, ACLs.
  for i in $(incus_ list --project apelora -c n --format csv | grep "^$APP-" || true); do incus_ delete --force "$i" --project apelora; done
  if grep -qx "$APP" < <(incus_ network list --project apelora -c n --format csv); then
    for lb in $(incus_ network load-balancer list "$APP" --project apelora -c l --format csv); do incus_ network load-balancer delete "$APP" "$lb" --project apelora; done
    incus_ network delete "$APP" --project apelora
  fi
  for acl in $(incus_ network acl list --project apelora -c n --format csv | grep "^$APP-" || true); do incus_ network acl delete "$acl" --project apelora; done
  for s in $(incus_ network address-set list --project apelora -f csv -c n 2>/dev/null | grep "^$APP" || true); do incus_ network address-set delete "$s" --project apelora; done
  docker rm -f "$DB" >/dev/null 2>&1
  rm -f "$run/token"
  say "left on the cluster in project apelora: $(incus_ list --project apelora -c n --format csv | tr '\n' ' ')"
  say "members: $(incus_ cluster list --format csv -c ns | tr '\n' ' ')"
  say "log: $log"
}
trap cleanup EXIT

# --- A database, a control plane and a worker of this run ------------------------------------
docker run -d --rm --name "$DB" -p "127.0.0.1:$DB_PORT:5432" -e POSTGRES_USER=apelora -e POSTGRES_PASSWORD=apelora-dev-only \
  -e POSTGRES_DB=apelora postgres:18-alpine >/dev/null
for _ in $(seq 1 30); do sql "SELECT 1" >/dev/null 2>&1 && break; sleep 1; done
(cd "$repo" && cargo build -q -p apelora-control-plane -p apelora-deployment-worker)
umask 077
"$repo/target/debug/apelora-control-plane" migrate >/dev/null || fail "migrate failed"
"$repo/target/debug/apelora-control-plane" plane advance --take-over >/dev/null || fail "plane advance failed"
"$repo/target/debug/apelora-control-plane" token create --name cmf --role fabric-admin 2>&1 | tail -1 | tr -d '[:space:]' > "$run/token"
export APELORA_NETWORK_UPLINK=incusbr0 APELORA_SERVICE_ADDRESSES=198.18.100.0/28 \
  APELORA_SUPERVISE_SECS=10 APELORA_RECOVER_AFTER_SECS=30 APELORA_HEALTH_RESTART_AFTER_SECS=30 \
  APELORA_WORKER_ID=cmf-w1 APELORA_WORKER_METRICS_ADDR=$METRICS RUST_LOG=${CMF_RUST_LOG:-info}
start_services() {   # $1: APELORA_INCUS_URL for both
  APELORA_INCUS_URL=$1 nohup "$repo/target/debug/apelora-control-plane" >> "$run/control-plane.log" 2>&1 &
  echo $! > "$run/cp.pid"
  APELORA_INCUS_URL=$1 nohup "$repo/target/debug/apelora-deployment-worker" >> "$run/worker.log" 2>&1 &
  echo $! > "$run/worker.pid"
  for _ in $(seq 1 60); do curl -s -m 2 -o /dev/null "$API/health" && curl -s -m 2 -o /dev/null -f "http://$METRICS/readyz" && break; sleep 1; done
  curl -s -m 2 -o /dev/null -f "http://$METRICS/readyz" || fail "worker not ready ($run/worker.log)"
  [ "$(curl -s "$API/health" | jq -r .incus.connected)" = true ] || fail "control plane not connected to Incus"
}
stop_services() {
  kill "$(cat "$run/cp.pid")" "$(cat "$run/worker.pid")"
  for _ in $(seq 1 30); do kill -0 "$(cat "$run/worker.pid")" 2>/dev/null || break; sleep 1; done
}
start_services "$APELORA_INCUS_URL"
pass "control plane and worker running against $APELORA_INCUS_URL"

# --- Deploy -----------------------------------------------------------------------------------
nginx=${CMF_NGINX:-docker/library/nginx@sha256:eb1c896deef834f4e056829fd6dadac8305501f16cc71ba65fb252c8d0aa168e}
oci_server=${CMF_OCI_SERVER:-https://public.ecr.aws}
[[ $oci_server == https://docker.io ]] && nginx=${CMF_NGINX:-library/nginx@sha256:eb1c896deef834f4e056829fd6dadac8305501f16cc71ba65fb252c8d0aa168e}
body=$(jq -n --arg nginx "$nginx" --arg oci "$oci_server" --argjson replicas "$replicas" '{
  project: "apelora", document: {apiVersion: "fabric.apelora/v1alpha1", kind: "ApplicationAssembly"},
  modules: [
    {module: "client-01", spec: {project: "", name: "", kind: "container", start: true,
      source: {protocol: "simplestreams", server: "https://images.linuxcontainers.org", alias: "debian/13"}}},
    {module: "web-01", replicas: $replicas, availability: "stateless", spec: {project: "", name: "", kind: "container", start: true,
      source: {protocol: "oci", server: $oci, alias: $nginx}}}],
  connections: [{from: "client-01", to: "web-01", transport: "tcp", port: 80}]}')
res=$(api -X POST -H 'Idempotency-Key: cmf-1' -d "$body" "$API/applications/$APP/deployments")
[ "$(wait_job "$(echo "$res" | jq -r .networkJob)")" = succeeded ] || fail "network sync: $res"
status=$(api "$API/applications/$APP/status")
say "placed: $(echo "$status" | jq -c '[.items[] | [.instance, .status, .location]]')"
svc=$(echo "$status" | jq -r '.services[0].address')
[ "$svc" != null ] || fail "no service address"
client_at=$(echo "$status" | jq -r '.items[] | select(.module=="client-01") | .location')
victim=$(echo "$status" | jq -r --arg c "$client_at" '.items[] | select(.module=="web-01" and .location != $c) | .location' | head -1)
[ -n "$victim" ] || fail "no web replica away from the client"
victim_instance=$(echo "$status" | jq -r --arg v "$victim" '.items[] | select(.module=="web-01" and .location == $v) | .instance')
if [[ $layout == beside ]]; then
  spread=$(echo "$status" | jq -r '[.items[] | select(.module=="web-01") | .location] | unique | length')
  [ "$spread" -eq 4 ] && pass "one web replica on each of the four members" || fail "the web replicas are on $spread members, not 4"
fi
for w in $(echo "$status" | jq -r '.items[] | select(.module=="web-01") | .instance'); do
  # Written through to disk: the member's VM is force-stopped, and a page still in the guest's
  # cache comes back as NGINX's own (lab, 2026-12-13).
  echo "incus exec $w --project apelora -- sh -c 'echo $w > /usr/share/nginx/html/index.html && sync' </dev/null" | member "$cli_vm"
done
for _ in $(seq 1 12); do out=$(probe "$svc"); [[ $out != *FAIL* ]] && break; sleep 5; done
say "service $svc: $out"
[[ $out != *FAIL* ]] && pass "the service answers from its replicas" || fail "service: $out"

# --- The member that holds one replica becomes the address in use -----------------------------
[[ $(vm_of "$victim") != "$cli_vm" ]] || cli_vm=apelora-incus-3
[[ $(vm_of "$victim") != "$cli_vm" ]] || cli_vm=apelora-incus-4
urls="https://${addr_of[$victim]}:8443"
for m in apelora-test-1 apelora-test-2 apelora-test-3 apelora-test-4; do
  [[ $m == "$victim" ]] || urls="$urls,https://${addr_of[$m]}:8443"
done
stop_services
start_services "$urls"
api "$API/applications/$APP/status" >/dev/null
sleep 12   # one supervision pass (10 s), so the worker has talked to Incus
in_use=$(curl -s "http://$METRICS/metrics" | grep '^apelora_incus_endpoint_position{' | grep 'connection="deploy"' || true)
say "APELORA_INCUS_URL=$urls; worker: $in_use"
[[ $in_use == *" 1" ]] && pass "the worker talks to $victim (${addr_of[$victim]}), which holds $victim_instance" \
  || fail "the worker does not use $victim's address"

# --- The member fails --------------------------------------------------------------------------
# The client asks the service address six times about every second, from 6 s before the stop
# until 20 s after the service is whole again with the member back.
web_names=$(echo "$status" | jq -r '.items[] | select(.module=="web-01") | .instance' | tr '\n' ' ')
rm -f "$run/stop-watch"; : > "$run/watch"
( while [ ! -f "$run/stop-watch" ]; do echo "$(date +%s) $(probe "$svc")" >> "$run/watch"; sleep 1; done ) &
sleep 6
stopped_vm=$(vm_of "$victim")
t0=$(date +%s)
mark_w=$(wc -l < "$run/worker.log"); mark_c=$(wc -l < "$run/control-plane.log")
say "force-stopping $victim ($stopped_vm), the member in use"
limactl stop -f "$stopped_vm" >/dev/null 2>&1
# The instances behind the service address: each backend's description starts with its
# instance's name (the backends themselves are named r1, r2, r1-s1, …).
backends() {
  incus_ query "/1.0/networks/$APP/load-balancers/$svc?project=apelora" \
    | jq -r '[.backends[].description | split(" ")[0]] | sort | join(" ")' 2>/dev/null || true
}
# The first second at or after $2 in which $1 answered through the service address.
answered_after() {
  awk -v n="$1" -v t="$2" '$1 >= t { for (i = 2; i <= NF; i++) if ($i == n) { print $1; exit } }' "$run/watch"
}
# The first second at or after $1 in which a replica other than the deployed ones answered (the
# substitute, also before its page names it: NGINX's own page ends in </html>).
other_answered_after() {
  awk -v t="$1" -v known="$web_names" 'BEGIN { split(known, k, " "); for (i in k) seen[k[i]] = 1 }
    $1 >= t { for (i = 2; i <= NF; i++) if ($i != "FAIL" && !($i in seen)) { print $1; exit } }' "$run/watch"
}
# "<requests> <failed> <first failure> <last failure>" between seconds $1 and $2.
window() {
  awk -v a="$1" -v b="$2" '$1 >= a && $1 < b { for (i = 2; i <= NF; i++) { n++; if ($i == "FAIL") { f++; if (!first) first = $1; last = $1 } } }
    END { printf "%d %d %d %d\n", n, f, first, last }' "$run/watch"
}
checks_failed=0
miss() { say "FAIL  $*"; checks_failed=$((checks_failed + 1)); }
t_switch=""; t_cp=""; t_sub=""; t_lb=""; t_ans=""; sub=""
for _ in $(seq 1 120); do
  sleep 5
  now=$(date +%s)
  [ -z "$t_switch" ] && grep -q "moved to another member's address" < <(tail -n +$((mark_w + 1)) "$run/worker.log") && t_switch=$((now - t0)) && say "worker moved to another address (seen at +${t_switch} s)"
  [ -z "$t_cp" ] && grep -q "moved to another member's address" < <(tail -n +$((mark_c + 1)) "$run/control-plane.log") && t_cp=$((now - t0)) && say "control plane moved to another address (seen at +${t_cp} s)"
  if [ -z "$t_sub" ]; then
    sub=$(incus_ list --project apelora -c ns --format csv | grep -E "^$APP-web-01(-r[0-9]+)?-s[0-9]+,RUNNING" | cut -d, -f1 | head -1 || true)
    if [ -n "$sub" ]; then
      t_sub=$((now - t0))
      sub_at=$(incus_ list --project apelora -c nL --format csv | awk -F, -v n="$sub" '$1 == n { print $2 }')
      beside=$(incus_ list --project apelora -c nL --format csv | awk -F, -v n="$sub" -v at="$sub_at" -v p="$APP-web-01" \
        '$1 != n && index($1, p) == 1 && $2 == at { print $1 }' | tr '\n' ' ')
      say "substitute $sub running on $sub_at (seen at +${t_sub} s); other replicas there: ${beside:-none}"
      # Its page names it, as the deployed replicas' pages do.
      echo "incus exec $sub --project apelora -- sh -c 'echo $sub > /usr/share/nginx/html/index.html' </dev/null" | member "$cli_vm"
    fi
  fi
  if [ -n "$t_sub" ] && [ -z "$t_lb" ]; then
    b=$(backends)
    [[ " $b " == *" $sub "* ]] && t_lb=$((now - t0)) && say "substitute behind the service address (seen at +${t_lb} s): $b"
  fi
  if [ -n "$t_sub" ] && [ -z "$t_ans" ]; then
    a=$(other_answered_after "$t0")
    [ -n "$a" ] && t_ans=$((a - t0)) && say "substitute answered through the service address at +${t_ans} s"
  fi
  if [ -n "$t_switch" ] && [ -n "$t_cp" ] && [ -n "$t_lb" ] && [ -n "$t_ans" ]; then break; fi
  blocked=$(api "$API/applications/$APP/status" | jq -r '.trafficBlocked // empty')
  [ -n "$blocked" ] && [ -n "$t_sub" ] && { say "status: $blocked"; break; }
done
sleep 20
say "worker's view: $(curl -s "http://$METRICS/metrics" | grep -E '^apelora_incus_endpoint(s|_position|_switches_total)\{' | tr '\n' ' ')"
say "jobs since the stop: $(sql "SELECT string_agg(kind || '=' || status, ' ' ORDER BY created_at) FROM jobs WHERE created_at >= to_timestamp($t0)")"
say "switch lines: $(tail -n +$((mark_w + 1)) "$run/worker.log" | grep "moved to another member's address" | head -3 | tr '\n' ' ')"
[ -n "$t_switch" ] && pass "the worker kept reaching the cluster after the member it used was lost" || miss "the worker never moved to another address"
[ -n "$t_sub" ] && pass "a substitute replica was put in place" || miss "no substitute replica"
if [[ $layout == beside ]]; then
  [ -n "${beside// /}" ] && pass "the substitute shares $sub_at with ${beside% }" || miss "the substitute is not beside another replica ($sub_at)"
fi
[ -n "$t_lb" ] && [ -n "$t_ans" ] && pass "the substitute serves the service address" || miss "the substitute never served the service address"

# --- The member comes back ---------------------------------------------------------------------
t1=$(date +%s)
read -r req1 fail1 first1 last1 < <(window $((t0 - 6)) "$t1")
say "RESULT  member down: worker moved +${t_switch:-never} s, control plane +${t_cp:-never} s, substitute running +${t_sub:-never} s, behind the service +${t_lb:-never} s, answering +${t_ans:-never} s; $req1 requests from 6 s before the stop to the restart, $fail1 failed$( [ "$fail1" -gt 0 ] && echo " (from +$((first1 - t0)) s to +$((last1 - t0)) s)")"
# Requests per phase: the 6 s before the stop, from the stop until the substitute answered, then
# until the restart.
read -r r_0 f_0 _ _ < <(window $((t0 - 6)) "$t0")
read -r r_1 f_1 _ _ < <(window "$t0" $((t0 + ${t_ans:-$((t1 - t0))})))
read -r r_2 f_2 _ _ < <(window $((t0 + ${t_ans:-$((t1 - t0))})) "$t1")
say "RESULT  phases while down: before the stop $f_0 of $r_0 failed, until the substitute answered $f_1 of $r_1, then until the restart $f_2 of $r_2"
b_down=$(backends)
say "behind the service address before the restart: $b_down"
[[ " $b_down " != *" $victim_instance "* ]] && pass "the lost $victim_instance had left the service address" \
  || miss "the lost $victim_instance was still behind the service address: $b_down"
limactl start "$stopped_vm" >/dev/null 2>&1; stopped_vm=""
t_online=""
for _ in $(seq 1 60); do
  [ "$(incus_ cluster list --format csv -c ns | grep -c ONLINE)" -eq 4 ] && t_online=$(( $(date +%s) - t1 )) && break
  sleep 5
done
say "members after the restart (+${t_online:-?} s): $(incus_ cluster list --format csv -c ns | tr '\n' ' ')"
# Whole: one instance per replica again, the service address lists exactly those, and each
# answers through it. A returning replica may wait up to 120 s to rejoin (ADR 0021): watch 240 s.
# Meanwhile: when the returned original is behind the service address again, when the
# substitute is no longer, when the substitute is deleted, and the fewest backends seen.
t_one=""; t_whole=""; web=""; t_orig_in=""; t_sub_out=""; t_sub_gone=""; fewest=""
for _ in $(seq 1 48); do
  web=$(incus_ list --project apelora -c n --format csv | grep "^$APP-web-01" | sort | tr '\n' ' ' || true)
  b=$(backends); now=$(date +%s)
  n=$(echo "$b" | wc -w | tr -d ' ')
  [ -n "$b" ] && { [ -z "$fewest" ] || [ "$n" -lt "$fewest" ]; } && fewest=$n
  [ -z "$t_orig_in" ] && [[ " $b " == *" $victim_instance "* ]] && t_orig_in=$((now - t1)) && say "the returned $victim_instance behind the service address (seen at +${t_orig_in} s): $b"
  if [ -n "$sub" ]; then
    [ -z "$t_sub_out" ] && [ -n "$b" ] && [[ " $b " != *" $sub "* ]] && t_sub_out=$((now - t1)) && say "the substitute $sub no longer behind the service address (seen at +${t_sub_out} s): $b"
    [ -z "$t_sub_gone" ] && [[ " $web " != *" $sub "* ]] && t_sub_gone=$((now - t1)) && say "the substitute $sub deleted (seen at +${t_sub_gone} s)"
  fi
  if [ -z "$t_one" ] && [ "$(echo "$web" | wc -w)" -eq "$replicas" ]; then
    t_one=$((now - t1)); say "$replicas web replicas again at +${t_one} s: $web"
  fi
  if [ -n "$t_one" ]; then
    ok=1
    [ "$n" -eq "$replicas" ] || ok=""
    for w in $web; do
      [[ " $b " == *" $w "* ]] || ok=""
      [ -n "$(answered_after "$w" $((now - 10)))" ] || ok=""
    done
    if [ -n "$ok" ]; then t_whole=$((now - t1)); say "service whole at +${t_whole} s: behind it $b, each answers"; break; fi
  fi
  sleep 5
done
sleep 20
touch "$run/stop-watch"; sleep 3
since_start=$(tail -n +$((mark_w + 1)) "$run/worker.log")
say "kept: $(grep -o 'retiring a duplicate replica.*' <<<"$since_start" | head -3 | tr '\n' ' ')"
# The worker's own order of events after the start, from its log (UTC).
say "worker, after the start: $(grep -E "the one kept joins its service address|it joins its service address|retiring a duplicate replica|leaves its service address before it is deleted|has left its service address|restoring a stateless replica|already running|already as the job wants" <<<"$since_start" \
  | sed -E 's/^([0-9T:-]+)\.[0-9]+Z.*(supervisor|network|lifecycle|job): /\1 \2: /' | cut -c1-150 | tr '\n' '|')"
read -r req2 fail2 first2 last2 < <(window "$t1" 99999999999)
say "RESULT  member back: Online +${t_online:-never} s after its start, $replicas web replicas +${t_one:-never} s, service whole +${t_whole:-never} s; $req2 requests from the start to 20 s after, $fail2 failed$( [ "$fail2" -gt 0 ] && echo " (from +$((first2 - t1)) s to +$((last2 - t1)) s)")"
if [[ $layout == beside ]]; then
  # Requests per phase after the start: until the original rejoins, until the substitute is
  # deleted, and after.
  a=$((t1 + ${t_orig_in:-0})); z=$((t1 + ${t_sub_gone:-0}))
  read -r r_a f_a _ _ < <(window "$t1" "$a"); read -r r_b f_b _ _ < <(window "$a" "$z"); read -r r_c f_c _ _ < <(window "$z" 99999999999)
  say "RESULT  phases after the start: to the original's return to the service address $f_a of $r_a failed, then to the substitute's delete $f_b of $r_b, then $f_c of $r_c; fewest backends seen ${fewest:-?} of $replicas"
fi
say "load average on the members: $(for v in $lab_vms; do echo 'cut -d" " -f1-3 /proc/loadavg' | member "$v" | tr '\n' ' '; done)"
[ -n "$t_one" ] && pass "member back; one instance per replica again: $web" || miss "the extra replica was not retired"
[ -n "$t_whole" ] && pass "service whole after the member returned" || miss "the service was not whole within 240 s of the member's start: behind it $(backends)"
if [[ $layout == beside ]]; then
  deployed=$(tr ' ' '\n' <<<"$web_names" | grep . | sort | tr '\n' ' ')
  [[ $web == "$deployed" ]] && pass "spreading kept the returned original $victim_instance; the substitute is gone" \
    || miss "the replicas left are $web, not the deployed $deployed"
  [ -n "$t_orig_in" ] && [ -n "$t_sub_out" ] && [ "$t_orig_in" -le "$t_sub_out" ] \
    && pass "the original was behind the service address (+$t_orig_in s) before the substitute left it (+$t_sub_out s)" \
    || miss "the original rejoined at +${t_orig_in:-never} s, the substitute left at +${t_sub_out:-never} s"
  [ -n "$fewest" ] && [ "$fewest" -ge "$replicas" ] && pass "the service address never listed fewer than $replicas replicas after the start" \
    || miss "the service address listed only ${fewest:-?} replicas after the start"
  [ "$fail2" -eq 0 ] && pass "no request failed after the member's start" || miss "$fail2 requests failed after the member's start"
fi
[ "$checks_failed" -eq 0 ] || exit 1
