#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# End-to-end test through the screens, on the disposable test cluster: the real control plane,
# worker, Fabric Console and Studio, driven by Playwright (tests/lab/). It signs in, sets up a
# local account, builds applications on the canvas, deploys them, checks their addresses and
# traffic from inside the cluster, operates them, and removes everything again.
# Two control plane processes share the database: the second serves the terminals that the first
# gives tickets for (tests/lab/two-processes.mjs).
#
# Isolation: its own database (created and dropped here), its own ports, and only processes it
# started are stopped. Mutates only the test cluster (Incus project apelora, applications e2e-*).
#
# Needs: the test cluster with at least three members (scripts/test-cluster/{up,add-member,ovn,
# placement}.sh), the dev PostgreSQL (infra/dev/compose.yaml), jq, and Playwright's Chromium.
#   bash scripts/test-cluster/ui-e2e.sh            # run the tests
#   bash scripts/test-cluster/ui-e2e.sh --plan-sessions  # read-only preflight
#   bash scripts/test-cluster/ui-e2e.sh --sessions       # only sign-in and remote sessions
#   bash scripts/test-cluster/ui-e2e.sh --only 'image of one'  # only sign-in and the tests of that name
#   bash scripts/test-cluster/ui-e2e.sh --serve    # only start everything, for trying the screens
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../.." && pwd)
run=$(mktemp -d -t apelora-ui-e2e)
log="$run/ui-e2e.log"
mode=${1:-test}
only=${2:-}
[ "$mode" != --only ] || [ -n "$only" ] || { echo "name the tests: --only '<pattern>'" >&2; exit 2; }
case "$mode" in
  test | --plan-sessions | --sessions | --only | --serve) ;;
  *) echo "usage: $0 [--plan-sessions | --sessions | --only '<pattern>' | --serve]" >&2; exit 2 ;;
esac
# shellcheck source=scripts/test-cluster/guard.sh
source "$here/guard.sh"
[ "$mode" = --plan-sessions ] || no_installed_worker
export APELORA_API_ADDR=${APELORA_API_ADDR:-127.0.0.1:18383}
STUDIO_PORT=${LAB_STUDIO_PORT:-5373}
CONSOLE_PORT=${LAB_CONSOLE_PORT:-5374}
SECOND_API=${LAB_SECOND_API_ADDR:-127.0.0.1:18384}
FRONT_PORT=${LAB_FRONT_PORT:-18385}
DB_CONTAINER=${LAB_DB_CONTAINER:-apelora-dev-db}
db="apelora_ui_e2e_$(date +%s)"
export DATABASE_URL="postgres://apelora:apelora-dev-only@127.0.0.1:15432/$db"
API=http://$APELORA_API_ADDR/api/v1
# shellcheck disable=SC1091
source "$HOME/.config/apelora/test-cluster/env"

say() { printf '%s %s\n' "$(date +%T)" "$*" | tee -a "$log"; }
fail() { say "FAIL  $*"; exit 1; }
member() { limactl shell --workdir / "$1" sudo bash -s 2>>"$log"; }   # script on stdin
incus_() { echo "incus $* </dev/null" | member apelora-incus; }
# The token reaches curl on its standard input (-H @-), never on its command line, where any
# user on this machine could read it with ps.
api() { curl -sS -H @- -H 'Content-Type: application/json' "$@" <<<"Authorization: Bearer $(cat "$run/token")"; }
free() { ! curl -s -m 2 -o /dev/null "http://$1/"; }

if [ "$mode" = --plan-sessions ] || [ "$mode" = --sessions ]; then
  say "Session drill on the disposable cluster, project apelora"
  [ "$(incus_ cluster list --format csv -c s | grep -c ONLINE)" -ge 3 ] || fail "need three online members"
  existing=$(incus_ list --project apelora -c n --format csv)
  [ -z "$existing" ] || fail "another application is using the lab"
  for a in "$APELORA_API_ADDR" "$SECOND_API" "127.0.0.1:$FRONT_PORT" "127.0.0.1:$STUDIO_PORT" "127.0.0.1:$CONSOLE_PORT"; do
    free "$a" || fail "something already listens on $a"
  done
  say "Plan: scratch database, take over the lab plane, create a local operator, preview and deploy e2e-sessions (Debian and Valkey), verify uid and PING in Studio with the ticket and the terminal in different control plane processes, end one through the process that does not serve it, temporarily restrict Debian shell execution to root in the new guest to check denial, restore modes, remove the application resources, volume and database"
  if [ "$mode" = --plan-sessions ]; then exit 0; fi
fi

# Background servers get their own process groups: stopping this script's group then leaves them
# up for the cleanup, which removes the applications through the control plane.
set -m
pids=()
cleanup() {
  set +e +m
  say "cleanup"
  if [ -s "$run/token" ]; then
    apps=$(api "$API/applications" | jq -r '.items[]?.name | select(startswith("e2e-"))')
    for app in $apps; do
      project=$(api "$API/applications/$app/status" | jq -r '.items[0].project // "apelora"')
      api -X POST -H "Idempotency-Key: ui-e2e-cleanup-$app" \
        -d "{\"project\":\"$project\",\"document\":{\"apiVersion\":\"fabric.apelora/v1alpha1\"},\"modules\":[],\"connections\":[],\"removeMissing\":true}" \
        "$API/applications/$app/deployments" >/dev/null
    done
    # Instances go first; the application's network goes with the network sync that follows.
    for _ in $(seq 1 48); do
      { incus_ list --project apelora -c n --format csv; incus_ network list --project apelora -c n --format csv; } | grep '^e2e-' >/dev/null || break
      sleep 5
    done
    # Volumes outlive their module on purpose (data is never deleted by a redeploy); delete them by name.
    for app in $apps; do
      for v in $(api "$API/applications/$app/volumes" | jq -r '.items[]?.incusName'); do
        # The name is typed again as ?confirm= (a DELETE body is dropped by some clients).
        api -X DELETE "$API/applications/$app/volumes/$v?confirm=$(jq -rn --arg v "$v" '$v|@uri')" >/dev/null
      done
    done
  fi
  for p in "${pids[@]}"; do kill "$p" 2>/dev/null; done
  sleep 2
  docker exec -i "$DB_CONTAINER" dropdb -U apelora --if-exists --force "$db" >/dev/null
  rm -f "$run/token"
  say "left on the cluster: $(incus_ list --project apelora -c n --format csv | tr '\n' ' ')/ networks: $(incus_ network list --project apelora -c n --format csv | tr '\n' ' ')/ e2e volumes: $(incus_ storage volume list "${APELORA_VOLUME_POOL:-local}" --project apelora -c n --format csv | grep -c '^e2e-')"
  say "log: $log"
}
trap cleanup EXIT
trap 'exit 130' INT TERM

say "Apelora end-to-end test through the screens — run directory $run"
for a in "$APELORA_API_ADDR" "$SECOND_API" "127.0.0.1:$FRONT_PORT" "127.0.0.1:$STUDIO_PORT" "127.0.0.1:$CONSOLE_PORT"; do
  free "$a" || fail "something already listens on $a (set APELORA_API_ADDR, LAB_SECOND_API_ADDR, LAB_FRONT_PORT, LAB_STUDIO_PORT or LAB_CONSOLE_PORT)"
done
[ "$(incus_ cluster list --format csv -c s | grep -c ONLINE)" -ge 3 ] || fail "three online members are needed"

# --- Database, control plane, worker ------------------------------------------------------
docker exec -i "$DB_CONTAINER" createdb -U apelora "$db" || fail "cannot create database $db in $DB_CONTAINER"
(cd "$repo" && cargo build -q -p apelora-control-plane -p apelora-deployment-worker)
# The worker installs this into a design's resolver module.
APELORA_DNS_BINARY=$(bash "$here/build-dns.sh") || fail "could not build the Linux resolver"
export APELORA_DNS_BINARY
umask 077
# Command line tools never change the schema (ADR 0023): bring the database up to date first.
"$repo/target/debug/apelora-control-plane" migrate >/dev/null || fail "apelora-control-plane migrate failed"
# Each lab run has a database of its own against one cluster: this run takes the plane over,
# or its worker would stop on the record an earlier run left (ADR 0027).
"$repo/target/debug/apelora-control-plane" plane advance --take-over >/dev/null || fail "apelora-control-plane plane advance failed"
"$repo/target/debug/apelora-control-plane" token create --name ui-e2e --role fabric-admin --expires-in-days 1 2>>"$log" \
  | tail -1 | tr -d '[:space:]' > "$run/token"
[ -s "$run/token" ] || fail "no administrator token"
export APELORA_NETWORK_UPLINK=${APELORA_NETWORK_UPLINK:-incusbr0} \
  APELORA_SERVICE_ADDRESSES=${APELORA_SERVICE_ADDRESSES:-198.18.100.0/28} \
  APELORA_VOLUME_POOL=${APELORA_VOLUME_POOL:-local} \
  APELORA_SUPERVISE_SECS=10 RUST_LOG=info
"$repo/target/debug/apelora-control-plane" > "$run/control-plane.log" 2>&1 & pids+=($!)
APELORA_API_ADDR=$SECOND_API "$repo/target/debug/apelora-control-plane" > "$run/control-plane-2.log" 2>&1 & pids+=($!)
"$repo/target/debug/apelora-deployment-worker" > "$run/worker.log" 2>&1 & pids+=($!)
for a in "$APELORA_API_ADDR" "$SECOND_API"; do
  for _ in $(seq 1 30); do [ "$(curl -s "http://$a/api/v1/health" | jq -r .incus.connected 2>/dev/null)" = true ] && break; sleep 1; done
  [ "$(curl -s "http://$a/api/v1/health" | jq -r .incus.connected)" = true ] || fail "the control plane on $a is not connected to Incus"
done
node "$repo/tests/lab/two-processes.mjs" "$FRONT_PORT" "$APELORA_API_ADDR" "$SECOND_API" > "$run/front.log" 2>&1 & pids+=($!)
say "control plane on $APELORA_API_ADDR against Incus $(api "$API/system" | jq -r .incus.serverVersion), database $db"

# --- Studio and Fabric Console, proxying /api to the two control plane processes -------------
export APELORA_API_URL="http://127.0.0.1:$FRONT_PORT"
# `exec`, so the recorded PID is Vite's own and stopping it stops the server.
for app in studio:"$STUDIO_PORT" fabric-console:"$CONSOLE_PORT"; do
  (cd "$repo" && exec node_modules/.bin/vite --config "apps/${app%%:*}/vite.config.ts" "apps/${app%%:*}" \
    --host 127.0.0.1 --port "${app##*:}" --strictPort --bypass-lock) > "$run/${app%%:*}.log" 2>&1 & pids+=($!)
done
# A loaded workstation can take minutes to start Vite; stop here with a clear message instead of
# failing later with "connection refused" in the first browser step.
screens_up=0
for _ in $(seq 1 180); do
  curl -s -o /dev/null "http://127.0.0.1:$STUDIO_PORT/" && curl -s -o /dev/null "http://127.0.0.1:$CONSOLE_PORT/" && { screens_up=1; break; }
  sleep 1
done
[ "$screens_up" = 1 ] || fail "Studio or Fabric Console did not start within 180 s (see $run/studio.log and $run/fabric-console.log)"
say "Studio http://127.0.0.1:$STUDIO_PORT · Fabric Console http://127.0.0.1:$CONSOLE_PORT · token in $run/token"

export LAB_E2E=1 LAB_RUN_DIR="$run" LAB_TOKEN_FILE="$run/token" LAB_API_URL="$API" \
  LAB_STUDIO_URL="http://127.0.0.1:$STUDIO_PORT" LAB_CONSOLE_URL="http://127.0.0.1:$CONSOLE_PORT"
if [ "$mode" = --serve ]; then
  say "serving until interrupted (Ctrl-C cleans up)"
  wait
else
  set --
  signs_in='an administrator signs in|the administrator creates|the person signs in'
  if [ "$mode" = --sessions ]; then
    set -- --grep "$signs_in|brokered sessions" --trace off
  elif [ "$mode" = --only ]; then
    set -- --grep "$signs_in|$only"
  fi
  (cd "$repo" && npx playwright test -c tests/lab/playwright.config.ts "$@") 2>&1 | tee -a "$log"
fi
