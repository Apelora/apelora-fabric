#!/opt/homebrew/bin/bash
# SPDX-License-Identifier: AGPL-3.0-only
# Uses every deployable module of the catalog on the disposable test cluster, in one application,
# through an installed Apelora: each module over its cable with its own protocol, the published
# addresses from outside, what no cable allows, packages from every distribution's servers, an
# alert from Prometheus through Alertmanager, and all of it again after a shutdown and a start.
#
#   module-uses.sh plan      # default: print what would run, change nothing
#   module-uses.sh run       # deploy, check, shut down, start, check that data is still there
#   module-uses.sh deploy | check | outside | restart | again    # one step of it
#   module-uses.sh remove    # delete the instances; volumes are kept, and named
#
# Needs, on the VM that runs Apelora ($APELORA_TEST_VM, default apelora-incus), as root:
#   MODULE_USES_TOKEN_FILE   a file with an API token that may deploy (default /root/module-uses/token)
# and here:
#   MODULE_USES_PROJECT      the Incus project of the environment, for example acme-shop-test
#   MODULE_USES_ENVIRONMENT  the environment's id; only for the first `deploy`
#   MODULE_USES_API          default https://console.example.internal/api/v1 (as the VM reaches it)
# The database's password is made on the VM, in /root/module-uses/db-password, and never printed.
set -euo pipefail

MODE=${1:-plan}
VM=${APELORA_TEST_VM:-apelora-incus}
API=${MODULE_USES_API:-https://console.example.internal/api/v1}
TOKEN_FILE=${MODULE_USES_TOKEN_FILE:-/root/module-uses/token}
PROJECT=${MODULE_USES_PROJECT:-}
APP=module-uses
repo=$(cd "$(dirname "$0")/../.." && pwd)
fail() { echo "FAIL: $*" >&2; exit 1; }
# A command on a VM as root. Arguments after the script reach it as $1, $2, ...
on() { local vm=$1 script=$2; shift 2; limactl shell --workdir / "$vm" sudo bash -c "$script" on "$@"; }
# <method> <path> [body from standard input: -]; prints the answer.
api() {
  # shellcheck disable=SC2016
  on "$VM" 'curl -sk --fail-with-body -X "$2" -H @<(printf "Authorization: Bearer %s\n" "$(cat "$1")") -H "Content-Type: application/json" ${4:+--data-binary @-} "$3"' "$TOKEN_FILE" "$1" "$API$2" ${3:+"$3"}
}
settle() { # waits until no job of the application is left
  local left='' i
  for ((i = 0; i < ${1:-180}; i += 5)); do
    left=$(api GET "/jobs?limit=100" </dev/null | jq -r '.items[] | select(.status == "pending" or .status == "running") | .kind + " " + .status + " " + (.lastError // "" | .[0:200])')
    [[ -z $left ]] && return 0
    sleep 5
  done
  echo "still running after ${1:-180} s:"; echo "$left"; return 1
}
published() { api GET "/applications/$APP/status" </dev/null | jq -r '.services[] | .module + " " + .address'; }

plan() {
  echo "application $APP in Incus project ${PROJECT:-<MODULE_USES_PROJECT>} through $API on $VM"
  npx --prefix "$repo" tsx "$repo/scripts/test-cluster/module-uses/design.ts" "${PROJECT:-project}" |
    jq -r '.body | "\(.modules | map(.replicas) | add) instances of \(.modules | length) modules, \(.connections | length) allowed connections:", (.modules[] | "  " + .module), "published: " + ([.published[] | .module + ":" + (.port | tostring)] | join(" "))'
  echo "run: deploy, use every module, shut the application down, start it, use every module again"
}

deploy() {
  local body
  body=$(npx --prefix "$repo" tsx "$repo/scripts/test-cluster/module-uses/design.ts" "$PROJECT" | jq -c .body)
  if ! api GET "/applications/$APP" </dev/null >/dev/null 2>&1; then
    [[ -n ${MODULE_USES_ENVIRONMENT:-} ]] || fail "set MODULE_USES_ENVIRONMENT to the environment's id"
    jq -nc --arg n "$APP" --arg e "$MODULE_USES_ENVIRONMENT" '{name: $n, environmentId: $e, description: "Every deployable module, wired and used"}' | api POST /applications - >/dev/null
  fi
  # shellcheck disable=SC2016
  on "$VM" 'umask 077; mkdir -p /root/module-uses; f=/root/module-uses/db-password; [ -s "$f" ] || { head -c 24 /dev/urandom | base64 | tr -dc A-Za-z0-9 > "$f"; }
    curl -sk --fail-with-body -o /dev/null -X PUT -H @<(printf "Authorization: Bearer %s\n" "$(cat "$1")") -H "Content-Type: application/json" --data-binary @<(jq -n --rawfile v "$f" "{value: \$v}") "$2"' "$TOKEN_FILE" "$API/applications/$APP/secrets/db-password" </dev/null
  printf %s "$body" | api POST "/applications/$APP/deployments" - >/dev/null
  settle 600
  echo "PASS  the application is deployed"
}

restart() { # shut down and started: every release allows that of a running application
  local verb
  for verb in shutdown start; do
    echo "{\"action\": \"$verb\", \"confirmDisruption\": true}" | api POST "/applications/$APP/operations" - >/dev/null
    settle 600
  done
  echo "PASS  every module was shut down and started again"
}

# What a person outside sees: a published address answers on the server that holds the gateway of
# the application's network, and wherever a route leads there (guide: publish an application).
outside() {
  local state chassis uplink vm m address bad=0 got
  # shellcheck disable=SC2016
  state=$(on "$VM" 'incus query "/1.0/networks/$1/state?project=$2" | jq -r "[.ovn.chassis, .ovn.uplink_ipv4] | @tsv"' "$APP" "$PROJECT" </dev/null)
  read -r chassis uplink <<<"$state"
  vm=${chassis#lima-}
  echo "      the gateway of the network is on $vm"
  while read -r m address; do
    try() { # <what> <url path with port> <text expected in the answer>
      # shellcheck disable=SC2016
      got=$(on "$vm" 'ip route replace "$1/32" via "$2" dev incusbr0; curl -sL -m 5 -w " status=%{http_code}" "http://$1$3"; ip route del "$1/32" via "$2" dev incusbr0' "$address" "$uplink" "$2" </dev/null || true)
      if [[ $got == *"$3"* ]]; then echo "PASS  outside: $1 answers on http://$address$2"; else echo "FAIL  outside: $1 on http://$address$2: '${got:0:160}'"; bad=1; fi
    }
    case $m in
      nginx-01) try "the balancer" / status=200; try "the balancer's added port" :8080/ status=200 ;;
      uptime-kuma-01) try "the status page" :3001/ "Uptime Kuma" ;;
      prometheus-01) try "Prometheus" :9090/-/ready Ready ;;
    esac
  done < <(published)
  return $bad
}

check() { # first|again
  local bad=0
  # shellcheck disable=SC2016
  on "$VM" 'PGFILE=/root/module-uses/db-password bash -s "$1" "$2"' "$PROJECT" "$1" < "$repo/scripts/test-cluster/module-uses/checks.sh" || bad=1
  outside || bad=1
  return $bad
}

remove() {
  local empty
  empty=$(npx --prefix "$repo" tsx "$repo/scripts/test-cluster/module-uses/design.ts" "$PROJECT" | jq -c '.body | .modules = [] | .connections = [] | .published = []')
  printf %s "$empty" | api POST "/applications/$APP/deployments" - >/dev/null
  settle 600
  echo "PASS  the instances are deleted; delete the application's volumes in the Studio when you no longer need them"
}

[[ $MODE == plan ]] || [[ -n $PROJECT ]] || fail "set MODULE_USES_PROJECT to the environment's Incus project"
case $MODE in
  plan) plan ;;
  deploy) deploy ;;
  check) check first ;;
  again) check again ;;
  restart) restart ;;
  outside) outside ;;
  run) deploy; bad=0; check first || bad=1; restart; check again || bad=1; exit $bad ;;
  remove) remove ;;
  *) echo "usage: $0 plan|run|deploy|check|outside|restart|again|remove" >&2; exit 2 ;;
esac
