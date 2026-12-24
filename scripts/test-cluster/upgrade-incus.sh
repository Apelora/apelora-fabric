#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# Upgrades the Incus packages on the disposable lab's members from the package channel in
# INCUS_CHANNEL (stable = the newest feature release; lts-7.0 = the 7.0 long-term series), one
# member at a time in the order Incus documents: stand-by, voters, the database leader last.
# Dry-run unless APPLY=1: the dry run reads the channel's package index and prints, per
# member, what would be installed; it changes nothing. See docs/development/TEST-CLUSTER.md and
# docs/development/UPSTREAM-INCUS.md.
#
# Incus upgrades its cluster database schema on the first member to run the new release. That
# member then waits for the others: its daemon does not finish starting, so the package's own
# restart does not return, until every member runs the new release (seen from 7.7 to 7.8). The
# package upgrade is therefore started on each member as a job of its own, and this script goes
# on to the next member when the job has ended or when the member's log says it is waiting for
# the others. A job that waits longer than Incus's start limit (10 minutes) fails and leaves the
# package half configured: `dpkg --configure -a` on that member finishes it. The schema change
# is one way: the lab cannot go back to an older release (rebuild it with down.sh and up.sh).
set -euo pipefail

APPLY=${APPLY:-0}
CHANNEL=${INCUS_CHANNEL:-stable}
VM=${APELORA_TEST_VM:-apelora-incus}
WAIT=${APELORA_UPGRADE_WAIT_SECS:-300}
[[ $CHANNEL =~ ^(stable|lts-[0-9]+\.[0-9]+)$ ]] || { echo "INCUS_CHANNEL is stable or lts-<series>" >&2; exit 1; }

sh_in() { local v=$1; shift; limactl shell --workdir / "$v" "$@" </dev/null; }
vms=$(limactl list --format '{{.Name}}' | grep -E "^${VM}(-[0-9]+)?$" | sort)
[ -n "$vms" ] || { echo "no test cluster VMs; run up.sh first" >&2; exit 1; }
first=$(head -1 <<<"$vms")

# Member name, address and roles, from the cluster itself.
rows=$(sh_in "$first" sudo incus cluster list -f json)
[ -n "$rows" ] || { echo "cannot read the cluster from $first" >&2; exit 1; }
if [ "$(jq '[.[] | select(.status != "Online")] | length' <<<"$rows")" != 0 ]; then
  echo "every member must be Online before an upgrade:" >&2
  jq -r '.[] | "\(.server_name) \(.status)"' <<<"$rows" >&2; exit 1
fi

# The VM that holds each member's address.
vm_of() {
  local ip=$1 v
  for v in $vms; do
    if sh_in "$v" ip -4 -o addr show dev eth0 | grep -c " ${ip}/" >/dev/null; then echo "$v"; return 0; fi
  done
  return 1
}

# stand-by first, then plain voters, the database leader last.
order=$(jq -r '.[] | [(if (.roles | index("database-standby")) then 0
                       elif (.roles | index("database-leader")) then 2 else 1 end),
                      .server_name, (.url | sub("^https://"; "") | sub(":[0-9]+$"; ""))] | join(" ")' <<<"$rows" | sort -n)

arch=$(sh_in "$first" dpkg --print-architecture)
suite=$(sh_in "$first" bash -c '. /etc/os-release && echo "$VERSION_CODENAME"')
newest=$(curl -fsS "https://pkgs.zabbly.com/incus/$CHANNEL/dists/$suite/main/binary-$arch/Packages.gz" | gunzip |
  awk '/^Package: incus$/ {p=1} p && /^Version:/ {print $2} /^$/ {p=0}' | sort -V | tail -1)
[ -n "$newest" ] || { echo "the $CHANNEL channel lists no incus package for $suite/$arch" >&2; exit 1; }
want=${newest#*:}; want=${want%%-*}   # 1:7.5.1-debian13-… → 7.5.1

echo "Upgrade plan: channel $CHANNEL, package $newest (Incus $want)"
while read -r rank name ip; do
  v=$(vm_of "$ip") || { echo "no VM has $ip" >&2; exit 1; }
  have=$(sh_in "$v" sudo incus version | awk '/Server version/ {print $3}')
  echo "  $name ($v, $ip): $have -> $want"
done <<<"$order"
[ "$APPLY" = 1 ] || { echo "Dry-run: nothing changed. APPLY=1 to upgrade the lab."; exit 0; }

wait_online() {  # <member> <vm> <version>
  local member=$1 vm=$2 version=$3 end=$((SECONDS + WAIT)) status ran
  while [ "$SECONDS" -lt "$end" ]; do
    status=$(sh_in "$vm" sudo incus cluster list -f json 2>/dev/null | jq -r --arg m "$member" '.[] | select(.server_name == $m) | .status') || true
    ran=$(sh_in "$vm" sudo incus version 2>/dev/null | awk '/Server version/ {print $3}') || true
    if [ "$status" = Online ] && [ "$ran" = "$version" ]; then return 0; fi
    sleep 5
  done
  echo "$member did not become Online on $version within ${WAIT}s" >&2
  return 1
}

JOB=apelora-incus-upgrade
WAITING='Wait for other cluster nodes to upgrade their versions'

# The state of a member's upgrade job: running, done, failed or none.
job_state() {  # <vm>
  sh_in "$1" sudo systemctl show "$JOB.service" -p LoadState,ActiveState,SubState,Result 2>/dev/null |
    awk -F= '{ f[$1] = $2 }
      END { if (f["LoadState"] != "loaded") print "none"
            else if (f["ActiveState"] == "failed" || (f["Result"] != "" && f["Result"] != "success")) print "failed"
            else if (f["SubState"] == "exited") print "done"
            else print "running" }'
}
job_log() { sh_in "$1" sudo journalctl -u "$JOB.service" --no-pager -n 20 >&2 || true; }

# Goes on when the member's package upgrade has ended, or when its daemon says it waits for the
# other members (they must then be upgraded before this one can finish).
wait_started() {  # <member> <vm> <since>
  local member=$1 vm=$2 since=$3 end=$((SECONDS + WAIT)) state
  while [ "$SECONDS" -lt "$end" ]; do
    state=$(job_state "$vm")
    case $state in
      done) echo "$member: package upgraded"; return 0 ;;
      failed|none) echo "$member: the package upgrade failed" >&2; job_log "$vm"; return 1 ;;
    esac
    # grep -c reads to the end: grep -q would leave early and fail the pipe under pipefail.
    if sh_in "$vm" sudo journalctl -u incus.service --since "$since" --no-pager 2>/dev/null | grep -c "$WAITING" >/dev/null; then
      echo "$member: runs the new release and waits for the other members"; return 0
    fi
    sleep 5
  done
  echo "$member: the package upgrade neither ended nor reached the new daemon within ${WAIT}s" >&2
  job_log "$vm"; return 1
}

while read -r rank name ip; do
  v=$(vm_of "$ip")
  echo "== $name ($v)"
  since=$(sh_in "$v" date '+%Y-%m-%d %H:%M:%S')
  sh_in "$v" sudo bash -c "set -e
    rm -f /etc/apt/sources.list.d/zabbly-incus-*.sources
    cat >/etc/apt/sources.list.d/zabbly-incus-$CHANNEL.sources <<EOF
Enabled: yes
Types: deb
URIs: https://pkgs.zabbly.com/incus/$CHANNEL
Suites: $suite
Components: main
Architectures: $arch
Signed-By: /etc/apt/keyrings/zabbly.asc
EOF
    DEBIAN_FRONTEND=noninteractive apt-get update -q
    systemctl stop $JOB.service 2>/dev/null || true
    systemctl reset-failed $JOB.service 2>/dev/null || true
    systemd-run --quiet --unit $JOB -p RemainAfterExit=yes -E DEBIAN_FRONTEND=noninteractive \\
      apt-get install -yq incus incus-base incus-client"
  wait_started "$name" "$v" "$since"
done <<<"$order"

echo "== waiting for every member to be Online on $want"
while read -r rank name ip; do wait_online "$name" "$(vm_of "$ip")" "$want"; done <<<"$order"

# Every job must have ended well: a member can answer on the new release while its package is
# still half configured, when its job waited longer than Incus's start limit.
echo "== checking that every member's package upgrade ended well"
bad=0
while read -r rank name ip; do
  v=$(vm_of "$ip"); end=$((SECONDS + WAIT)); state=running
  while [ "$SECONDS" -lt "$end" ]; do
    state=$(job_state "$v"); [ "$state" = running ] || break; sleep 5
  done
  pkgs=$(sh_in "$v" dpkg-query -W -f '${Package}=${db:Status-Abbrev} ' incus incus-base incus-client)
  if [ "$state" = "done" ] && ! grep -qE '=[^i]|=i[^i]' <<<"$pkgs"; then
    echo "  $name: ok"
    sh_in "$v" sudo systemctl stop "$JOB.service"
  else
    bad=1
    echo "  $name: job $state, packages $pkgs" >&2
    echo "  finish it on $v with: sudo dpkg --configure -a" >&2
    job_log "$v"
  fi
done <<<"$order"
sh_in "$first" sudo incus cluster list
[ "$bad" = 0 ] || exit 1
