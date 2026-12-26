#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# Upgrade drill on the disposable test cluster: a rehearsal of tests T8 and T9 of
# docs/development/PRODUCTION-LIKE-TESTS.md on the lab. It is lab evidence (Lima virtual machines
# on one workstation), not the production-like run those tests ask for.
#
# It works on the installation that install-units.sh makes on one lab member: published release
# archives, systemd units, the dedicated account, PostgreSQL on the same member. Applications
# are deployed through that installation's API, and a client in the cluster sends requests to a
# service address for the whole run, so every step is measured in failed requests.
#
#   upgrade-drill.sh plan   # default: read the lab, print every step, change nothing
#   upgrade-drill.sh run    # do it
#
#   DRILL_PHASES="apelora"          # default. Or "command", or "incus", or two: "command incus"
#   DRILL_FROM=v0.1.0-alpha.27      # the release the apelora phase starts from
#   DRILL_TO=v0.1.0-alpha.28        # the release it upgrades to
#   DRILL_KEEP=1                    # leave the applications and the traffic running afterwards
#   DRILL_OCI_SERVER=… DRILL_NGINX=…  # the NGINX image from another registry (as in demo.sh)
#
# Phase "apelora" (T9): a new database, the release DRILL_FROM, three applications, a backup,
# the upgrade to DRILL_TO by the guide's route by hand, a change made with the new release,
# going back without a restore, going back with a restore, and the upgrade again.
# Phase "command": the same installation and traffic, upgraded with the one command of
# docs/runbooks/upgrade-apelora.md (trust by attestation), rolled back with it and upgraded again.
# Not together with "apelora": each starts from a new installation of DRILL_FROM.
# Phase "incus" (T8): upgrade-incus.sh (stand-by, voters, the database leader last) under the
# same traffic. Incus upgrades its database one way: this phase runs once per Incus release.
#
# What `run` changes, and only on the lab: the database `apelora` of the lab member's PostgreSQL
# is dropped and made again; the programs, screens and units under /usr/local/bin, /srv/apelora
# and /etc/systemd/system on that member; the applications updrill, updrill-b and updrill-c in
# the project apelora; with the incus phase, the Incus packages on every member. It removes its
# applications and its token at the end, and leaves the installation on the last release it
# installed.
set -euo pipefail

mode=${1:-plan}
PHASES=${DRILL_PHASES:-apelora}
FROM=${DRILL_FROM:-v0.1.0-alpha.27}
TO=${DRILL_TO:-v0.1.0-alpha.28}
KEEP=${DRILL_KEEP:-0}
ARCH=${APELORA_INSTALL_ARCH:-aarch64}
VM=${APELORA_INSTALL_VM:-apelora-incus}
DIR=${APELORA_TEST_DIR:-$HOME/.config/apelora/test-cluster}
APP=updrill
W=/root/upgrade-drill            # on the lab member: the token, the request bodies, the backup
API=http://127.0.0.1:8080/api/v1 # the installation's API, reached on the lab member itself
nginx=${DRILL_NGINX:-library/nginx@sha256:eb1c896deef834f4e056829fd6dadac8305501f16cc71ba65fb252c8d0aa168e}
oci_server=${DRILL_OCI_SERVER:-https://docker.io}
here=$(cd "$(dirname "$0")" && pwd)

case "$mode" in plan|run) ;; *) echo "usage: upgrade-drill.sh [plan|run]" >&2; exit 2 ;; esac
for p in $PHASES; do
  case "$p" in apelora|command|incus) ;; *) echo "DRILL_PHASES holds apelora or command, and incus" >&2; exit 2 ;; esac
done
has() { [[ " $PHASES " == *" $1 "* ]]; }
if has apelora && has command; then echo "run the phases apelora and command one after the other, not together" >&2; exit 2; fi
for c in limactl gh jq sha256sum; do command -v "$c" >/dev/null || { echo "missing: $c" >&2; exit 1; }; done

# A script on standard input, run as root on the lab member. Commands in it that read their own
# standard input (incus exec) take </dev/null, or they would swallow the rest of the script.
on() { limactl shell --workdir / "$VM" sudo bash -s; }
members_json() { echo 'incus cluster list -f json </dev/null' | on; }
roles() { members_json | jq -r '[.[] | (.roles | map(select(startswith("database"))) | map(sub("database-leader"; "database")) | unique | join("+"))] | sort | join(" ")'; }

vm_state=$(limactl list --format '{{.Name}} {{.Status}}' | awk -v n="$VM" '$1 == n { print $2 }')
[ "$vm_state" = Running ] || { echo "$VM is ${vm_state:-missing}: start the lab first (docs/development/TEST-CLUSTER.md)" >&2; exit 1; }
members=$(members_json)
[ "$(jq '[.[] | select(.status != "Online")] | length' <<<"$members")" = 0 ] ||
  { echo "every member must be Online:" >&2; jq -r '.[] | "\(.server_name) \(.status)"' <<<"$members" >&2; exit 1; }
incus_now=$(echo "incus version </dev/null | awk '/Server version/ {print \$3}'" | on)
installed=$(echo 'curl -sS -m 5 http://127.0.0.1:8080/api/v1/health 2>/dev/null || true' | on | jq -r '.version // "none"' 2>/dev/null || echo none)
first=$TO; if has apelora || has command; then first=$FROM; fi

echo "Upgrade drill plan (phases: $PHASES)"
echo "  lab: $(jq length <<<"$members") members Online, Incus $incus_now, database roles: $(roles)"
echo "  installation on $VM now: Apelora ${installed:-none}"
for t in $FROM $TO; do
  gh release view "$t" --repo Apelora/apelora-fabric --json tagName -q .tagName >/dev/null || { echo "no published release $t" >&2; exit 1; }
done
cat <<PLAN
  1  drop the database apelora on $VM and install $first with install-units.sh (a new, empty installation)
  2  deploy $APP (a client and two NGINX replicas behind a service address), $APP-b and $APP-c (one container each)
  3  a client in the cluster requests the service address five times a second until the end
PLAN
if has apelora; then cat <<PLAN
  4  back up the database (pg_dump, custom format)
  5  upgrade $FROM -> $TO by hand: stop the worker, then the control plane; programs, screens,
     units; migrate; start; check the version and every application
  6  with $TO: scale $APP's NGINX to three replicas
  7  go back to $FROM without a restore (the tables stay as $TO left them); check
  8  go back with a restore: stop both, pg_restore the backup of step 4, start $FROM; check;
     the third replica, which the backup does not know, must still be there after a minute
  9  upgrade to $TO again; remove the third replica on purpose (removeMissing)
PLAN
fi
if has command; then cat <<PLAN
  4  install the command apelora-upgrade from $TO's install files, with trust by attestation
  5  apelora-upgrade apply $TO; check the version and every application
  6  with $TO: scale $APP's NGINX to three replicas
  7  apelora-upgrade rollback (back to $FROM, the tables stay as $TO left them); check;
     with $FROM: scale back to two replicas
  8  apelora-upgrade apply $TO again; check
PLAN
fi
if has incus; then
  echo "  10 the rolling Incus upgrade under the same traffic:"
  bash "$here/upgrade-incus.sh" | sed 's/^/     /'
  echo "     the members report (GET /cluster/members) is read every 20 s for its version skew"
fi
echo "  last  remove the three applications and the drill's token (DRILL_KEEP=1 keeps the applications)"
[ "$mode" = run ] || { echo "Plan only: nothing changed. 'upgrade-drill.sh run' does it."; exit 0; }

# --- run ------------------------------------------------------------------------------------
run=$(mktemp -d -t apelora-upgrade-drill)
log="$run/drill.log"
say() { printf '%s %s\n' "$(date +%T)" "$*" | tee -a "$log"; }
pass() { say "PASS  $*"; }
note() { say "NOTE  $*"; }
fail() { say "FAIL  $*"; exit 1; }
now() { echo 'date +%s' | on; }
# METHOD PATH [JSON body] [idempotency key]. The token stays in a root-only file on the lab member
# and reaches curl from that file, never on a command line.
api() {
  local args=""
  if [ -n "${3:-}" ]; then
    printf '%s' "$3" | limactl shell --workdir / "$VM" sudo tee "$W/body.json" >/dev/null
    args="-d @$W/body.json"
  fi
  [ -z "${4:-}" ] || args="$args -H 'Idempotency-Key: $4'"
  echo "curl -sS -m 60 -X $1 -H @$W/auth -H 'Content-Type: application/json' $args $API$2" | on
}
wait_job() {  # <job id> [seconds]
  local st="" end=$((SECONDS + ${2:-300}))
  while [ "$SECONDS" -lt "$end" ]; do
    st=$(api GET "/jobs/$1" | jq -r .status)
    case "$st" in succeeded|failed) break ;; esac
    sleep 5
  done
  echo "$st"
}
show() { api GET "/applications/$1/status" | jq -c '[.items[] | [.instance, .status]]' 2>/dev/null || echo "no answer"; }
# The instances a design with <web replicas> asks for, as a JSON list of names.
wanted() { jq -nc --arg a "$APP" --argjson n "$1" '[$a + "-client-01", $a + "-web-01"] + [range(2; $n + 1) | "\($a)-web-01-r\(.)"]'; }
# Every named instance is Running. An instance the design does not name (a replica the restored
# database does not know) is not counted either way.
wait_running() {  # <application> <JSON list of instance names> [seconds]
  local end=$((SECONDS + ${3:-300}))
  while [ "$SECONDS" -lt "$end" ]; do
    [ "$(api GET "/applications/$1/status" | jq --argjson want "$2" '$want - [.items[] | select(.status == "Running") | .instance] | length' 2>/dev/null)" = 0 ] && return 0
    sleep 5
  done
  say "      $1 after ${3:-300} s: $(show "$1")"
  return 1
}
check_apps() {  # <web replicas>: every application's instances run
  wait_running "$APP" "$(wanted "$1")" 180 || return 1
  wait_running "$APP-b" "[\"$APP-b-box-01\"]" 60 && wait_running "$APP-c" "[\"$APP-c-box-01\"]" 60
}
in_cluster() { echo "incus list --project apelora -c n -f csv </dev/null | grep -c '^$APP-web-01' || true" | on; }
design() {  # <web replicas>
  jq -n --arg nginx "$nginx" --arg oci "$oci_server" --argjson n "$1" '{
    project: "apelora", document: {apiVersion: "fabric.apelora/v1alpha1", kind: "ApplicationAssembly"},
    modules: [
      {module: "client-01", internet: "web", spec: {project: "", name: "", kind: "container", start: true,
        source: {protocol: "simplestreams", server: "https://images.linuxcontainers.org", alias: "debian/13"}}},
      {module: "web-01", replicas: $n, availability: "stateless", spec: {project: "", name: "", kind: "container", start: true,
        source: {protocol: "oci", server: $oci, alias: $nginx}}}],
    connections: [{from: "client-01", to: "web-01", transport: "tcp", port: 80}],
    published: [{module: "web-01", transport: "tcp", port: 80}]}'
}
box='{"project":"apelora","document":{"apiVersion":"fabric.apelora/v1alpha1","kind":"ApplicationAssembly"},"modules":[{"module":"box-01","spec":{"project":"","name":"","kind":"container","start":true,"source":{"protocol":"simplestreams","server":"https://images.linuxcontainers.org","alias":"debian/13"}}}],"connections":[]}'
empty='{"project":"apelora","document":{"apiVersion":"fabric.apelora/v1alpha1"},"modules":[],"connections":[],"removeMissing":true}'
deploy() {  # <application> <body> <key>: queue the deployment and wait for its network job
  local res job
  res=$(api POST "/applications/$1/deployments" "$2" "$3")
  job=$(jq -r '.networkJob // empty' <<<"$res")
  [ -n "$job" ] || { say "deployment of $1 answered: $(head -c 400 <<<"$res")"; return 1; }
  [ "$(wait_job "$job" 600)" = succeeded ]
}
# Requests the client made between two moments: "<answered> <failed> <seconds with a failure>".
traffic() {
  echo "incus exec $APP-client-01 --project apelora -- awk -v a=$1 -v b=$2 '\$1 >= a && \$1 <= b { n[\$2]++; if (\$2 == \"FAIL\") s[\$1] = 1 } END { c = 0; for (k in s) c++; printf \"%d %d %d\\n\", n[\"OK\"], n[\"FAIL\"], c }' /root/traffic.log </dev/null" | on
}
# When each failed request was made, to read next to the services' journals. Kept in the log: the
# client that holds the list is removed at the end.
failures() {
  echo "incus exec $APP-client-01 --project apelora -- awk '\$2 == \"FAIL\" { print \$1 }' /root/traffic.log </dev/null" | on |
    while read -r at; do [ -z "$at" ] || say "      a request failed at $(date -r "$at" +%T 2>/dev/null || date -d "@$at" +%T)"; done
}
results=()
record() { results+=("$1"); say "      $1"; }

fetch_release() {  # the archives of one release, checked as the guide's steps 3.3 and 3.4 do
  local tag=$1 cache="$DIR/release-$1"
  ( umask 077; mkdir -p "$cache" )
  if [ ! -s "$cache/apelora-install-files-$tag.tar.gz" ] || [ ! -s "$cache/SHA256SUMS-services-$ARCH" ]; then
    gh release download "$tag" --repo Apelora/apelora-fabric --dir "$cache" --clobber \
      --pattern "*-linux-$ARCH.tar.gz" --pattern "SHA256SUMS-services-$ARCH" --pattern "apelora-studio-*.tar.gz" \
      --pattern "apelora-fabric-console-*.tar.gz" --pattern "apelora-install-files-$tag.tar.gz" \
      --pattern "apelora-bundle-$tag-$ARCH.tar.gz" --pattern "SHA256SUMS-apps"
  fi
  (cd "$cache" && sha256sum -c "SHA256SUMS-services-$ARCH" SHA256SUMS-apps >/dev/null) || fail "$tag: a checksum does not match"
  for f in "apelora-control-plane-$tag-linux-$ARCH.tar.gz" "apelora-deployment-worker-$tag-linux-$ARCH.tar.gz"; do
    gh attestation verify "$cache/$f" --repo Apelora/apelora-fabric >/dev/null 2>&1 || fail "$tag: $f has no valid build attestation"
  done
}
stop_services() { echo 'systemctl stop apelora-deployment-worker; systemctl stop apelora-control-plane' | on; }
# The guide's steps 4 and 5 of the route by hand: programs, screens, and the release's own units
# and web server files where they differ from the installed ones. The services are stopped.
swap_release() {
  local tag=$1 cache="$DIR/release-$1" f
  for f in "apelora-control-plane-$tag-linux-$ARCH" "apelora-deployment-worker-$tag-linux-$ARCH" "apelora-studio-$tag" "apelora-fabric-console-$tag" "apelora-install-files-$tag"; do
    limactl copy "$cache/$f.tar.gz" "$VM:/tmp/$f.tar.gz" >/dev/null 2>&1
  done
  on <<EOF
set -euo pipefail
cd /tmp
tar -xzf apelora-control-plane-$tag-linux-$ARCH.tar.gz
tar -xzf apelora-deployment-worker-$tag-linux-$ARCH.tar.gz
install -m 0755 apelora-control-plane-$tag-linux-$ARCH/apelora-control-plane apelora-deployment-worker-$tag-linux-$ARCH/apelora-deployment-worker /usr/local/bin/
if [ -f apelora-deployment-worker-$tag-linux-$ARCH/apelora-dns ]; then install -m 0755 apelora-deployment-worker-$tag-linux-$ARCH/apelora-dns /usr/local/bin/; fi
find /srv/apelora/studio /srv/apelora/console -mindepth 1 -delete
tar -xzf apelora-studio-$tag.tar.gz -C /srv/apelora/studio
tar -xzf apelora-fabric-console-$tag.tar.gz -C /srv/apelora/console
tar -xzf apelora-install-files-$tag.tar.gz
src=/tmp/apelora-install-files-$tag
changed=""
for f in apelora-control-plane.service apelora-deployment-worker.service; do
  cmp -s "/etc/systemd/system/\$f" "\$src/infra/systemd/\$f" || { install -m 0644 "\$src/infra/systemd/\$f" /etc/systemd/system/; changed="\$changed \$f"; }
done
for f in apelora.conf api-proxy.conf web-security-headers.conf; do
  cmp -s "/etc/apelora/serve/\$f" "\$src/infra/serve/\$f" || { install -m 0644 "\$src/infra/serve/\$f" /etc/apelora/serve/; changed="\$changed \$f"; }
done
systemctl daemon-reload
nginx -t 2>/dev/null && systemctl reload nginx
rm -rf /tmp/apelora-*-$tag*
echo "units and web server files replaced:\${changed:- none}"
EOF
}
# The lab installation has one database role, the owner, in apelora.env (install-units.sh), so
# migrate loads that file, as the guide says for an installation without migrate.env.
migrate() { echo "bash -c 'set -a; . /etc/apelora/apelora.env; set +a; exec /usr/local/bin/apelora-control-plane migrate' 2>&1 | tail -3" | on; }
start_services() {  # the control plane, then the worker; prints the version the API reports
  on <<'EOF' | jq -r '.version // "none"' 2>/dev/null || echo none
systemctl start apelora-control-plane
for _ in $(seq 1 60); do curl -fs -m 2 -o /dev/null http://127.0.0.1:8080/api/v1/health && break; sleep 1; done
systemctl start apelora-deployment-worker
sleep 3
curl -sS -m 5 http://127.0.0.1:8080/api/v1/health || echo '{}'
EOF
}
units_active() { [ "$(echo 'systemctl is-active apelora-control-plane apelora-deployment-worker | tr "\n" " "' | on)" = "active active " ]; }

poller=""
finished=0
cleanup() {
  set +e
  say "cleanup"
  [ -z "$poller" ] || kill "$poller" 2>/dev/null
  if [ "$finished" != 1 ] && [ "${#results[@]}" -gt 0 ]; then
    failures
    say "Results up to the failure"
    for r in "${results[@]}"; do say "  $r"; done
  fi
  if [ "$KEEP" = 1 ]; then
    note "DRILL_KEEP=1: the applications, the traffic and the token in $W stay on $VM"
  else
    echo "incus exec $APP-client-01 --project apelora -- touch /root/traffic.stop </dev/null 2>/dev/null" | on
    if echo "test -s $W/auth" | on; then
      for a in "$APP" "$APP-b" "$APP-c"; do api POST "/applications/$a/deployments" "$empty" "updrill-clean-$a-$$" >/dev/null; done
      for _ in $(seq 1 36); do
        [ "$(echo "incus list --project apelora -c n -f csv </dev/null | grep -c '^$APP' || true" | on)" = 0 ] && break
        sleep 5
      done
    fi
    # The token first and on its own: a failing statement must never keep a credential alive.
    echo "sudo -u postgres psql -d apelora -q -c \"DELETE FROM api_tokens WHERE name = 'upgrade-drill'\" </dev/null; rm -rf $W" | on
    say "left on the cluster: $(echo "incus list --project apelora -c n -f csv </dev/null | tr '\n' ' '" | on)"
  fi
  say "installation on $VM: Apelora $(echo 'curl -sS -m 5 http://127.0.0.1:8080/api/v1/health || echo "{}"' | on | jq -r '.version // "not answering"')"
  say "log: $log"
}
trap cleanup EXIT

say "Upgrade drill, phases: $PHASES; run directory $run"
left=$(echo "incus list --project apelora -c n -f csv </dev/null | grep '^$APP' | tr '\n' ' ' || true" | on)
[ -z "$left" ] || fail "an earlier run left $left: remove them first (incus delete --force … --project apelora)"
fetch_release "$TO"
[ "$first" = "$TO" ] || fetch_release "$FROM"
pass "release archives match their checksums and build attestations"

# --- Steps 1 to 3: a new installation, three applications, traffic -----------------------------
t=$SECONDS
echo 'systemctl stop apelora-deployment-worker apelora-control-plane 2>/dev/null || true
if command -v psql >/dev/null; then sudo -u postgres dropdb --if-exists apelora </dev/null; fi' | on
APELORA_INSTALL_TAG=$first APPLY=1 bash "$here/install-units.sh" >> "$log" 2>&1 || fail "install-units.sh $first (see $log)"
got=$(echo 'curl -sS -m 5 http://127.0.0.1:8080/api/v1/health' | on | jq -r .version)
[ "$got" = "${first#v}" ] || fail "the installation reports $got, not ${first#v}"
record "install $first on a new database: $((SECONDS - t)) s"
echo "set -e; umask 077; mkdir -p $W
bash -c 'set -a; . /etc/apelora/apelora.env; set +a; exec /usr/local/bin/apelora-control-plane token create --name upgrade-drill --role fabric-admin' 2>/dev/null | tail -1 | tr -d '[:space:]' | sed 's/^/Authorization: Bearer /' > $W/auth
test -s $W/auth" | on || fail "no administrator token"
incus_seen=$(api GET /system | jq -r .incus.serverVersion)
pass "$first runs from the published archives under systemd, connected to Incus $incus_seen"

t=$SECONDS
deploy "$APP" "$(design 2)" "updrill-1-$$" || fail "deploying $APP"
deploy "$APP-b" "$box" "updrill-b-$$" || fail "deploying $APP-b"
deploy "$APP-c" "$box" "updrill-c-$$" || fail "deploying $APP-c"
check_apps 2 || fail "the applications are not all running"
status=$(api GET "/applications/$APP/status")
svc=$(jq -r '.services[0].address' <<<"$status")
[ "$svc" != null ] || fail "no service address"
record "three applications deployed and running: $((SECONDS - t)) s"
pass "$(jq -c '[.items[] | [.instance, .status, .location]]' <<<"$status"), service address $svc"

on <<EOF
set -e
cat > $W/traffic.sh <<'T'
#!/bin/bash
# One request to the service address five times a second; one line per request.
while [ ! -e /root/traffic.stop ]; do
  r=\$(timeout 2 bash -c 'exec 3<>/dev/tcp/$svc/80; printf "GET / HTTP/1.0\r\n\r\n" >&3; head -1 <&3' 2>/dev/null)
  case "\$r" in HTTP/1.1\ 200*) echo "\$(date +%s) OK" ;; *) echo "\$(date +%s) FAIL" ;; esac >> /root/traffic.log
  sleep 0.2
done
T
incus file push -q $W/traffic.sh $APP-client-01/root/traffic.sh --project apelora </dev/null
incus exec $APP-client-01 --project apelora -- systemd-run -q --unit updrill-traffic bash /root/traffic.sh </dev/null
EOF
t0=$(now)
sleep 30
read -r ok bad _ <<<"$(traffic "$t0" "$(now)")"
[ "$ok" -gt 20 ] && [ "$bad" = 0 ] && pass "traffic before any change: $ok requests answered, 0 failed" || fail "traffic before any change: $ok answered, $bad failed"

if has apelora; then
  # --- Step 4: the backup --------------------------------------------------------------------
  t=$SECONDS
  echo "bash -c 'set -a; . /etc/apelora/apelora.env; set +a; pg_dump --format=custom --file=$W/before-$TO.dump \"\$DATABASE_URL\"' && ls -l $W/before-$TO.dump | awk '{print \$5}'" | on > "$run/dump-size" || fail "pg_dump"
  record "database backup (pg_dump, custom format, $(cat "$run/dump-size") bytes): $((SECONDS - t)) s"

  # --- Step 5: upgrade by hand ---------------------------------------------------------------
  upgrade() {  # <label>
    local a b t1 t2 t3 got
    a=$(now); t=$SECONDS
    stop_services; t1=$((SECONDS - t))
    say "      $(swap_release "$TO" | tail -1)"; t2=$((SECONDS - t))
    say "      migrate: $(migrate | tr '\n' ' ')"; t3=$((SECONDS - t))
    got=$(start_services)
    b=$(now)
    [ "$got" = "${TO#v}" ] || fail "$1: the control plane reports $got, not ${TO#v}"
    units_active || fail "$1: a unit is not active"
    record "$1: services stopped $t1 s, files in place $t2 s, tables upgraded $t3 s, both services up $((SECONDS - t)) s"
    read -r ok bad secs <<<"$(traffic "$a" "$b")"
    record "$1: requests while the services were down and coming back: $ok answered, $bad failed ($secs s with a failure)"
  }
  upgrade "upgrade $FROM -> $TO"
  check_apps 2 && pass "after the upgrade: $TO reports ${TO#v}, every application's instances run" || fail "after the upgrade an application is not running"

  # --- Step 6: a change with the new release ---------------------------------------------------
  t=$SECONDS
  deploy "$APP" "$(design 3)" "updrill-2-$$" && wait_running "$APP" "$(wanted 3)" 300 || fail "scaling to three replicas with $TO"
  record "with $TO, NGINX scaled to three replicas: $((SECONDS - t)) s"
  pass "$TO finishes a job: $(api GET "/applications/$APP/status" | jq -c '[.items[] | [.instance, .status]]')"

  # --- Step 7: back without a restore -----------------------------------------------------------
  a=$(now); t=$SECONDS
  stop_services
  swap_release "$FROM" >/dev/null
  got=$(start_services)
  if [ "$got" = "${FROM#v}" ] && units_active; then
    record "back to $FROM without a restore: both services up $((SECONDS - t)) s"
    check_apps 3 && pass "$FROM runs on the tables $TO upgraded: no restore needed, the third replica is known and running" ||
      fail "$FROM started on the upgraded tables but an application is not running"
  else
    note "$FROM does not start on the tables $TO upgraded (API: $got): $(echo 'journalctl -u apelora-control-plane -n 20 --no-pager -o cat | grep -i schema | tail -1' | on)"
    record "back to $FROM without a restore: refused, a restore is needed"
  fi
  read -r ok bad secs <<<"$(traffic "$a" "$(now)")"
  record "going back without a restore: $ok answered, $bad failed ($secs s with a failure)"

  # --- Step 8: back with a restore ---------------------------------------------------------------
  a=$(now); t=$SECONDS
  stop_services
  echo "set -o pipefail; bash -c 'set -a; . /etc/apelora/apelora.env; set +a; psql \"\$DATABASE_URL\" -q -1 -v ON_ERROR_STOP=1 -c \"DROP SCHEMA public CASCADE\" -c \"CREATE SCHEMA public AUTHORIZATION pg_database_owner\" -c \"GRANT USAGE ON SCHEMA public TO PUBLIC\" </dev/null && pg_restore --exit-on-error --single-transaction --dbname=\"\$DATABASE_URL\" $W/before-$TO.dump' 2>&1 | tail -3" | on >> "$log" || fail "pg_restore"
  t1=$((SECONDS - t))
  got=$(start_services)
  [ "$got" = "${FROM#v}" ] && units_active || fail "after the restore $FROM does not run (API: $got)"
  record "back to $FROM with a restore: database restored $t1 s, both services up $((SECONDS - t)) s"
  check_apps 2 && pass "after the restore: $FROM runs, every application's instances run" || fail "after the restore an application is not running"
  sleep 60
  [ "$(in_cluster)" = 3 ] && pass "the third replica, made after the backup, is still in the cluster a minute later (nothing deletes it on its own)" ||
    fail "after the restore the cluster holds $(in_cluster) NGINX instances, not 3"
  read -r ok bad secs <<<"$(traffic "$a" "$(now)")"
  record "going back with a restore: $ok answered, $bad failed ($secs s with a failure)"

  # --- Step 9: upgrade again, and reconcile on purpose ------------------------------------------
  upgrade "upgrade $FROM -> $TO again"
  t=$SECONDS
  deploy "$APP" "$(design 2 | jq '.removeMissing = true')" "updrill-3-$$" || fail "the reconciling deployment"
  for _ in $(seq 1 24); do [ "$(in_cluster)" = 2 ] && break; sleep 5; done
  [ "$(in_cluster)" = 2 ] && check_apps 2 && pass "the third replica is removed on purpose (removeMissing); two replicas run" || fail "reconciling left $(in_cluster) NGINX instances"
  record "third replica removed on purpose: $((SECONDS - t)) s"
fi

if has command; then
  # --- Step 4: the command, as the runbook's "Set it up once" says --------------------------------
  limactl copy "$DIR/release-$TO/apelora-install-files-$TO.tar.gz" "$VM:/tmp/apelora-install-files-$TO.tar.gz" >/dev/null 2>&1
  on <<EOF || fail "the upgrade command could not be set up"
set -euo pipefail
tar -xzf /tmp/apelora-install-files-$TO.tar.gz -C $W
src=$W/apelora-install-files-$TO
for f in ops/apelora-upgrade.sh release/verify.sh; do install -D -m 0755 "\$src/scripts/\$f" "/usr/local/lib/apelora/scripts/\$f"; done
ln -sf /usr/local/lib/apelora/scripts/ops/apelora-upgrade.sh /usr/local/sbin/apelora-upgrade
rm -f /tmp/apelora-install-files-$TO.tar.gz
gh attestation verify --help >/dev/null 2>&1 || { echo "GitHub CLI 2.49 or later is needed on $VM (docs/runbooks/upgrade-apelora.md, step 2)" >&2; exit 1; }
grep -qs '^APELORA_UPGRADE_TRUST=attestation' /etc/apelora/upgrade.env || echo APELORA_UPGRADE_TRUST=attestation >> /etc/apelora/upgrade.env
[ -d /srv/apelora-backups ] || install -d -o apelora -g apelora -m 0700 /srv/apelora-backups
EOF
  # One command, timed, with the requests answered while it ran and the version it left.
  command_step() {  # <label> <version it leaves> <web replicas> <arguments>...
    local label=$1 want=$2 n=$3 a b got done=0
    shift 3
    a=$(now); t=$SECONDS
    echo "apelora-upgrade $* </dev/null 2>&1" | on >> "$log" || done=$?
    b=$(now)
    record "$label: exit $done after $((SECONDS - t)) s; the API was away $(echo 'jq -r .secondsAway /var/lib/apelora-upgrade/last.json' | on) s"
    read -r ok bad secs <<<"$(traffic "$a" "$b")"
    record "$label: $ok requests answered, $bad failed ($secs s with a failure)"
    [ "$done" = 0 ] || fail "$label did not end well (see $log)"
    got=$(echo 'curl -sS -m 5 http://127.0.0.1:8080/api/v1/health' | on | jq -r .version)
    [ "$got" = "${want#v}" ] && units_active || fail "$label: the control plane reports $got, not ${want#v}, or a unit is not active"
    check_apps "$n" && pass "$label: $want runs, and every application's instances" || fail "$label: an application is not running"
  }
  command_step "apelora-upgrade apply $TO" "$TO" 2 apply "$TO"
  t=$SECONDS
  deploy "$APP" "$(design 3)" "updrill-c2-$$" && wait_running "$APP" "$(wanted 3)" 300 || fail "scaling to three replicas with $TO"
  record "with $TO, NGINX scaled to three replicas: $((SECONDS - t)) s"
  command_step "apelora-upgrade rollback" "$FROM" 3 rollback
  t=$SECONDS
  deploy "$APP" "$(design 2 | jq '.removeMissing = true')" "updrill-c3-$$" || fail "a deployment with $FROM on the tables $TO left"
  for _ in $(seq 1 24); do [ "$(in_cluster)" = 2 ] && break; sleep 5; done
  [ "$(in_cluster)" = 2 ] || fail "scaling back left $(in_cluster) NGINX instances"
  record "after the rollback, $FROM scaled NGINX back to two replicas: $((SECONDS - t)) s"
  command_step "apelora-upgrade apply $TO again" "$TO" 2 apply "$TO"
fi

if has incus; then
  # --- Step 10: the rolling Incus upgrade under traffic -----------------------------------------
  before_roles=$(roles)
  before=$incus_now
  ( while :; do
      api GET /cluster/members 2>/dev/null | jq -c --arg t "$(date +%T)" '{at: $t, state: .versions.state, summary: .versions.summary, groups: [.versions.groups[] | {version, members}]}' 2>/dev/null || echo "{\"at\":\"$(date +%T)\",\"state\":\"no answer\"}"
      sleep 20
    done >> "$run/skew.log" ) &
  poller=$!
  a=$(now); t=$SECONDS
  set +e
  APPLY=1 bash "$here/upgrade-incus.sh" 2>&1 | tee -a "$log" | grep -E '^(==|Upgrade plan|  |[a-z0-9-]+: )'
  upgraded=${PIPESTATUS[0]}
  set -e
  b=$(now)
  # The measurements first: a check below that fails must not lose them (a first run did).
  read -r ok bad secs <<<"$(traffic "$a" "$b")"
  record "requests during the Incus upgrade: $ok answered, $bad failed ($secs s with a failure)"
  sleep 25; kill "$poller" 2>/dev/null; poller=""
  states=$(jq -r .state "$run/skew.log" | sort | uniq -c | awk '{ n = $1; $1 = ""; printf "%s x%s, ", substr($0, 2), n }' | sed 's/, $//')
  record "release report the API gave, every 20 s: $states"
  cp "$run/skew.log" "$run/skew-kept.log"
  after=$(echo "incus version </dev/null | awk '/Server version/ {print \$3}'" | on)
  [ "$upgraded" = 0 ] || fail "upgrade-incus.sh ended with $upgraded (see $log)"
  [ "$after" != "$before" ] || note "Incus was already $before: the packages did not change, so this run measured no upgrade"
  record "rolling Incus upgrade $before -> $after on $(jq length <<<"$members") members: $((SECONDS - t)) s"
  [ "$(members_json | jq '[.[] | select(.status != "Online")] | length')" = 0 ] && pass "every member is Online on Incus $after" || fail "a member is not Online"
  # Incus hands the stand-by role out again some time after the last member is back.
  for _ in $(seq 1 36); do [ "$(roles)" = "$before_roles" ] && break; sleep 5; done
  [ "$(roles)" = "$before_roles" ] && pass "database roles as before: $before_roles" || fail "database roles changed and did not settle in 3 minutes: $before_roles -> $(roles)"
  # While members run different releases the report says mixed, or unknown when a member that
  # waits for the others does not answer.
  grep -qE '"state":"(mixed|unknown)"' "$run/skew.log" && pass "the members report showed that the releases differed or could not be read during the upgrade" || note "no reading of the members report fell on a moment with differing releases"
  last=$(api GET /cluster/members | jq -c '{state: .versions.state, summary: .versions.summary}')
  [ "$(jq -r .state <<<"$last")" != mixed ] && pass "the skew is cleared afterwards: $last" || fail "the members report still says mixed: $last"
  check_apps 2 && pass "every application's instances run on Incus $after" || fail "an application is not running after the Incus upgrade"
  t=$SECONDS
  deploy "$APP" "$(design 3)" "updrill-4-$$" && wait_running "$APP" "$(wanted 3)" 300 || fail "scaling to three replicas on Incus $after"
  record "on Incus $after, NGINX scaled to three replicas: $((SECONDS - t)) s"
fi

read -r ok bad secs <<<"$(traffic "$t0" "$(now)")"
record "the whole run: $ok requests answered, $bad failed ($secs s with a failure)"
failures
say "Results"
for r in "${results[@]}"; do say "  $r"; done
finished=1
pass "upgrade drill finished (phases: $PHASES)"
