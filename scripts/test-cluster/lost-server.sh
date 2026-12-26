#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# Loses a server for good with a busy PostgreSQL on it, and restores the database onto the server
# that is left (the lab test `a_database_lost_with_its_server_is_restored_onto_another_one`). It
# uses the two-member cluster of nic-layouts.sh (apelora-nic-1 and apelora-nic-2), never the test
# cluster: a member that has the shared pool does not simply join again.
#
#   lost-server.sh run    [--apply]   start both VMs, run the test (apelora-nic-2 is switched off and
#                                     removed from the cluster by force), then do `rejoin`
#   lost-server.sh rejoin [--apply]   empty Incus on apelora-nic-2 and join it to the cluster again
#
# Without --apply nothing is changed: the steps are printed. The VMs that `run` started are stopped
# again at the end. Needs `nic-layouts.sh up` and `two`, the dev PostgreSQL,
# APELORA_TEST_CATALOG_REQUESTS and APELORA_SECRET_KEY_FILE (docs/development/TEST-CLUSTER.md).
set -euo pipefail

STAYS=apelora-nic-1
LOST=apelora-nic-2
PORT=18443
repo=$(cd "$(dirname "$0")/../.." && pwd)
cmd=${1:-}
apply=${2:-}
case "$cmd:$apply" in
  run: | rejoin: | run:--apply | rejoin:--apply) ;;
  *) echo "usage: $0 run|rejoin [--apply]" >&2; exit 2 ;;
esac
on() { local v=$1; shift; limactl shell --workdir / "$v" sudo "$@" </dev/null; }
in_vm() { local v=$1; shift; limactl shell --workdir / "$v" sudo bash -s -- "$@"; }
# The lost VM over plain ssh: limactl waits for a boot that has finished.
direct() { ssh -F "$HOME/.lima/$LOST/ssh.config" -o ControlPath=none -o ConnectTimeout=5 "lima-$LOST" sudo "$@"; }
state() { limactl list --format '{{.Status}}' "$1" 2>/dev/null || true; }
members() { on "$STAYS" incus cluster list -f csv -c n,s; }

if [ -z "$apply" ]; then
  echo "dry run (add --apply to do it):"
  if [ "$cmd" = run ]; then
    echo "  start $STAYS and $LOST; add a backup pool 'backup' (dir) and a client certificate for the project apelora"
    echo "  lab test: PostgreSQL on $LOST, a backup under load, $LOST off and removed by force, restore on $STAYS"
  fi
  echo "  delete /var/lib/incus on $LOST, and join it to the cluster of $STAYS again"
  exit 0
fi
for v in "$STAYS" "$LOST"; do
  [ -n "$(state "$v")" ] || { echo "no VM $v: run nic-layouts.sh up and two first" >&2; exit 1; }
done

rejoin() {
  local addr token uplink booting=
  # A removed member's Incus waits for its old cluster and holds up the boot, so the start only
  # returns once Incus was emptied below.
  if [ "$(state "$LOST")" != Running ]; then
    limactl start --tty=false "$LOST" >/dev/null 2>&1 &
    booting=$!
    for _ in $(seq 60); do
      if direct true </dev/null 2>/dev/null; then break; fi
      sleep 2
    done
  fi
  if grep -qx "$LOST" <<<"$(on "$STAYS" incus cluster list -f csv -c n)"; then
    echo "$LOST is a member of the cluster already"
    return
  fi
  addr=$(direct ip -4 -o addr show dev eth0 </dev/null | awk '{print $4}' | cut -d/ -f1 | head -1)
  [ -n "$addr" ] || { echo "$LOST has no address on eth0 (the one-card layout has it on br0)" >&2; exit 1; }
  # The cluster has forgotten this member; its own Incus still waits for the cluster.
  direct bash -s <<'EOS'
set -euo pipefail
systemctl kill --signal=KILL incus.service 2>/dev/null || true
systemctl stop incus.socket incus.service
for m in $(awk '$2 ~ "^/var/lib/incus/" {print $2}' /proc/mounts | sort -r); do umount -l "$m"; done
find /var/lib/incus -mindepth 1 -xdev -delete
systemctl start incus.socket incus.service
incus admin waitready --timeout 60
EOS
  if [ -n "$booting" ]; then wait "$booting"; fi
  # The layout's uplink, when there is one, is on the same card or bridge on both.
  uplink=$(on "$STAYS" incus network get uplink parent --target "$STAYS" 2>/dev/null || true)
  if [ -n "$uplink" ]; then uplink="    - {entity: network, name: uplink, key: parent, value: $uplink}"; fi
  token=$(on "$STAYS" incus cluster add "$LOST" --quiet)
  in_vm "$LOST" <<EOS
set -euo pipefail
incus admin init --preseed <<'PRESEED'
cluster:
  enabled: true
  server_name: $LOST
  server_address: "$addr:8443"
  cluster_token: "$token"
  member_config:
    - {entity: storage-pool, name: local, key: size, value: 10GiB}
    - {entity: storage-pool, name: local, key: source, value: ""}
    - {entity: storage-pool, name: backup, key: source, value: ""}
$uplink
PRESEED
EOS
  members
}

if [ "$cmd" = rejoin ]; then
  rejoin
  exit 0
fi

: "${APELORA_TEST_CATALOG_REQUESTS:?a file written by: npm run -s runtime-requests -w @apelora/module-catalog}"
: "${APELORA_SECRET_KEY_FILE:?a key file for this run}"
work=$(mktemp -d)
started=()
tunnel=
# shellcheck disable=SC2329  # the trap calls it
finish() {
  if [ -n "$tunnel" ]; then kill "$tunnel" 2>/dev/null || true; fi
  rm -rf "$work"
  for v in ${started[@]+"${started[@]}"}; do limactl stop "$v" >/dev/null 2>&1 || true; done
}
trap finish EXIT
for v in "$STAYS" "$LOST"; do
  if [ "$(state "$v")" != Running ]; then
    started+=("$v")
    limactl start --tty=false "$v" >/dev/null 2>&1 &
  fi
done
wait
for _ in $(seq 30); do
  if [ "$(members | grep -c ',ONLINE$')" = 2 ]; then break; fi
  sleep 2
done
[ "$(members | grep -c ',ONLINE$')" = 2 ] || { echo "both members must be online:" >&2; members >&2; exit 1; }

forget_client() {
  on "$STAYS" incus config trust list -f csv | awk -F, '$1 == "lost-server" {print $4}' |
    while read -r f; do on "$STAYS" incus config trust remove "$f"; done
}
forget_client
in_vm "$STAYS" "$STAYS" "$LOST" <<'EOS'
set -euo pipefail
incus project set apelora restricted.snapshots=allow </dev/null
if ! incus storage show backup >/dev/null 2>&1 </dev/null; then
  for m in "$@"; do incus storage create backup dir --target "$m" </dev/null; done
  incus storage create backup dir </dev/null
fi
install -d -m 0700 /root/lost-server
cd /root/lost-server
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-384 -nodes -keyout key -out crt -days 1 -subj /CN=apelora-lost-server 2>/dev/null
incus config trust add-certificate crt --name lost-server --restricted --projects apelora </dev/null
EOS
on "$STAYS" cat /root/lost-server/key >"$work/key"
chmod 600 "$work/key"
on "$STAYS" cat /root/lost-server/crt >"$work/crt"
on "$STAYS" cat /var/lib/incus/cluster.crt >"$work/server.crt"
on "$STAYS" rm -rf /root/lost-server
address=$(on "$STAYS" incus cluster list -f csv -c n,u | awk -F, -v n="$STAYS" '$1 == n {print $2}')
ssh -F "$HOME/.lima/$STAYS/ssh.config" -o ControlPath=none -o ExitOnForwardFailure=yes \
  -N -L "127.0.0.1:$PORT:${address#https://}" "lima-$STAYS" &
tunnel=$!

cat >"$work/lose.sh" <<EOF
set -e
limactl stop --force $LOST >/dev/null 2>&1
for _ in \$(seq 30); do
  if limactl shell --workdir / $STAYS sudo incus cluster list -f csv -c n,s </dev/null | grep -x '$LOST,OFFLINE' >/dev/null; then break; fi
  sleep 2
done
limactl shell --workdir / $STAYS sudo incus cluster remove --force --yes $LOST </dev/null
EOF
rc=0
(
  cd "$repo"
  export APELORA_INCUS_URL=https://127.0.0.1:$PORT APELORA_INCUS_TLS_SERVER_NAME=lima-$STAYS
  export APELORA_INCUS_CLIENT_CERT=$work/crt APELORA_INCUS_CLIENT_KEY=$work/key APELORA_INCUS_SERVER_CERT=$work/server.crt
  export APELORA_DEPLOY_PROJECTS=apelora APELORA_TEST_DOOMED_MEMBER=$LOST APELORA_TEST_LOSE_MEMBER="sh $work/lose.sh"
  cargo test -p apelora-deployment-worker --test real_incus a_database_lost_with -- --ignored --nocapture
) || rc=$?
forget_client
rejoin
exit $rc
