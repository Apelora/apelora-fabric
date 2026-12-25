#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# Read-only check on a Debian 13 test host after installing a published release.
# Run as root to compare the live executables. No application token is needed.
set -euo pipefail

tag=${1:?expected a release tag, for example v0.1.0-alpha.23}
fail() { echo "FAIL: $*" >&2; exit 1; }
for unit in apelora-control-plane apelora-deployment-worker nginx; do
  systemctl is-active --quiet "$unit" || fail "$unit is not active"
  [ "$unit" != nginx ] || continue
  pid=$(systemctl show -p MainPID --value "$unit")
  [[ $pid =~ ^[1-9][0-9]*$ ]] || fail "$unit has no running process"
  [ "$(ps -o user:32= -p "$pid" | tr -d '[:space:]')" = apelora ] || fail "$unit must run as apelora"
  [ "$(systemctl show -p ProtectHome --value "$unit")" = yes ] || fail "$unit needs ProtectHome=true"
  cmp -s "/proc/$pid/exe" "/usr/local/bin/$unit" || fail "$unit is not running the installed binary"
  [ "$(runuser -u apelora -- "/usr/local/bin/$unit" --version)" = "$unit ${tag#v}" ] || fail "$unit is not at $tag"
  echo "$unit active as apelora at $tag"
done

check_site() {
  local host=$1 title=$2
  [[ $host =~ ^[a-zA-Z0-9][a-zA-Z0-9.-]*$ ]] || fail "expected a host name"
  local -a request=(curl --fail --silent --show-error --max-time 10 --noproxy '*'
    --resolve "$host:443:127.0.0.1" --cacert "/etc/apelora/tls/$host.crt")
  "${request[@]}" "https://$host/" | grep -F "<title>$title</title>" >/dev/null ||
    fail "$host did not serve $title"
  "${request[@]}" "https://$host/api/v1/health" | python3 -I -c '
import json, sys
health = json.load(sys.stdin)
sys.exit(0 if health.get("status") == "ok" and health.get("version") == sys.argv[1]
         and health.get("provider") == "incus" and health.get("incus", {}).get("connected") is True else 1)
' "${tag#v}" || fail "$host did not reach a healthy $tag control plane connected to Incus"
  echo "$host served $title and the API is connected to Incus"
}
check_site "${STUDIO_HOST:-studio.example.internal}" "Apelora Studio"
check_site "${CONSOLE_HOST:-console.example.internal}" "Apelora Fabric Console"
