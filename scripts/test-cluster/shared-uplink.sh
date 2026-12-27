#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# A physical uplink the lab's servers share, as real servers share a switch: a bridge `br-up` on
# each, joined by VXLAN, and the Incus network `l2up` on it. Service addresses are inside the
# uplink's own subnet, so they open from every server without a route.
#   shared-uplink.sh plan | apply | status | remove
# See docs/development/TEST-CLUSTER.md. `remove` refuses while an application network uses it.
set -euo pipefail
VM=${APELORA_TEST_VM:-apelora-incus}
NET=l2up
GATEWAY=10.77.0.1/24
ROUTERS=10.77.0.100-10.77.0.149
SERVICES=10.77.0.160/28
on() { limactl shell --workdir / "$1" sudo bash -c "$2" </dev/null; }
incus() { limactl shell --workdir / "$VM" sudo incus "$@" </dev/null; }
vms() { limactl list --format '{{.Name}} {{.Status}}' | awk '$1 ~ /^apelora-incus(-[0-9]+)?$/ && $2 == "Running" {print $1}'; }
address() { on "$1" "ip -4 -o addr show eth0" | awk '{split($4, a, "/"); print a[1]; exit}'; }

apply() {
  local vm peers="" n=0
  for vm in $(vms); do peers+="$(address "$vm") "; done
  for vm in $(vms); do
    n=$((n + 1))
    # Written before it is started, and on the disk (sync) before anything pulls the plug.
    limactl shell --workdir / "$vm" sudo bash -c '
      cat >/usr/local/sbin/lab-l2up && cat >/etc/systemd/system/lab-l2up.service <<"UNIT"
[Unit]
Description=Lab: a network shared by the servers
After=network-online.target
Wants=network-online.target
Before=incus.service incus-startup.service
[Service]
Type=oneshot
RemainAfterExit=yes
ExecStart=/bin/bash /usr/local/sbin/lab-l2up
[Install]
WantedBy=multi-user.target
UNIT
      systemctl daemon-reload && systemctl enable --now lab-l2up.service && sync' <<EOF
set -e
me=\$(ip -4 -o addr show eth0 | awk '{split(\$4,a,"/"); print a[1]; exit}')
ip link show br-up >/dev/null 2>&1 || ip link add br-up type bridge
ip link show vx-up >/dev/null 2>&1 || ip link add vx-up type vxlan id 77 dstport 4799 local "\$me" dev eth0
bridge fdb flush dev vx-up 2>/dev/null || true
for p in $peers; do [ "\$p" = "\$me" ] || bridge fdb append 00:00:00:00:00:00 dev vx-up dst "\$p"; done
ip link set vx-up mtu 1450 master br-up up
ip link set br-up mtu 1450 up
ip addr replace 10.77.0.$n/24 dev br-up
# The gateway does what a site's router does: names (it hands itself out as the DNS server) and a
# way out. Without it, modules on this uplink have neither.
if [ $n = 1 ]; then
  dns=\$(resolvectl dns lima0 | grep -oE '([0-9]+\.){3}[0-9]+' | head -1)
  nft delete table ip lab_l2up 2>/dev/null || true
  nft "add table ip lab_l2up
    add chain ip lab_l2up pre { type nat hook prerouting priority dstnat; }
    add rule ip lab_l2up pre iifname br-up ip daddr ${GATEWAY%/*} meta l4proto { tcp, udp } th dport 53 dnat to \$dns
    add chain ip lab_l2up post { type nat hook postrouting priority srcnat; }
    add rule ip lab_l2up post ip saddr 10.77.0.0/24 oifname != br-up masquerade"
fi
EOF
    echo "$vm: 10.77.0.$n on br-up"
  done
  if ! incus network show "$NET" >/dev/null 2>&1; then
    local m
    for m in $(incus cluster list -f csv -c n); do
      incus network create "$NET" --type=physical parent=br-up --target="$m"
    done
    incus network create "$NET" --type=physical ipv4.gateway="$GATEWAY" ipv4.ovn.ranges="$ROUTERS" ipv4.routes="$SERVICES" dns.nameservers="${GATEWAY%/*}"
  fi
  cat <<EOF
Next, for each project that may use it (keep what is there and add):
  incus project set <project> restricted.networks.uplinks=incusbr0,$NET
  incus project set <project> restricted.networks.subnets=<as now>,$NET:$SERVICES
and in the control plane: APELORA_NETWORK_UPLINK=$NET APELORA_SERVICE_ADDRESSES=$SERVICES
EOF
}

status() {
  local vm
  for vm in $(vms); do printf '%s: ' "$vm"; on "$vm" "ip -br -4 addr show br-up 2>/dev/null || echo 'no br-up'"; done
  incus network show "$NET" 2>/dev/null || echo "no network $NET"
}

remove() {
  local vm used
  if used=$(incus query "/1.0/networks/$NET" 2>/dev/null); then
    if grep -q '"/1.0/networks/' <<<"$used"; then
      echo "application networks use $NET; delete those applications first:" >&2
      grep -o '"/1.0/networks/[^"]*"' <<<"$used" >&2
      exit 1
    fi
    incus network delete "$NET"
  fi
  for vm in $(vms); do
    on "$vm" 'systemctl disable lab-l2up.service 2>/dev/null; rm -f /etc/systemd/system/lab-l2up.service /usr/local/sbin/lab-l2up; ip link del vx-up 2>/dev/null; ip link del br-up 2>/dev/null; nft delete table ip lab_l2up 2>/dev/null; systemctl daemon-reload'
    echo "$vm: removed"
  done
}

case "${1:-}" in
  plan) echo "Would add br-up (VXLAN 77 over eth0) to: $(vms | xargs)"; echo "Would create Incus network $NET: gateway $GATEWAY, routers $ROUTERS, service addresses $SERVICES" ;;
  apply | status | remove) "$1" ;;
  *) echo "usage: $(basename "$0") plan | apply | status | remove" >&2; exit 2 ;;
esac
