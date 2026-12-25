#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# The two network-card layouts of docs/guides/servers-and-network.md, tried on a two-member
# Incus cluster with OVN in two Lima VMs of their own (apelora-nic-1 and apelora-nic-2). They
# never join the test cluster, and up.sh, add-member.sh and down.sh never touch them.
#
#   nic-layouts.sh networks [--apply]   add the two Lima networks the cards sit on (once)
#   nic-layouts.sh up       [--apply]   create or start the VMs with ONE card each; install Incus and OVN
#   nic-layouts.sh single   [--apply]   one card: a bridge carries the server's address and is the uplink's parent
#   nic-layouts.sh two      [--apply] [--uplink physical|bridge|vlan]
#                                       two cards: the address back on card one, card two as the uplink;
#                                       vlan: the uplink is tagged VLAN 20 on card two
#   nic-layouts.sh check    [--apply]   an application network across both members, a service address
#                                       (OVN load balancer) and the same address from the uplink network
#   nic-layouts.sh restart  [--apply]   stop both VMs and start them again: the layout must come back by itself
#   nic-layouts.sh down     [--apply] [--delete]   stop the VMs (kept); --delete removes them
#
# Without --apply nothing is changed: the steps are printed. See "Network card layouts" in
# docs/development/TEST-CLUSTER.md.
#
# The cards are two Lima user-v2 networks of their own, apelora-nic-a (192.168.110.0/24, card
# one: the servers' addresses and, with one card, the uplink) and apelora-nic-b (192.168.111.0/24,
# card two: the uplink). Each is a switch shared by the VMs on it, with a gateway (.2) that also
# answers DNS and reaches the internet, so it stands in for a server's physical network. The lab's
# own user-v2 network and its saved addresses are left alone.
#
# Address changes are applied with a timed rollback: the previous netplan files come back after
# 120 seconds unless the VM still answers and reaches its gateway with the new ones.
set -euo pipefail

PREFIX=${APELORA_NIC_VM:-apelora-nic}
VMS="$PREFIX-1 $PREFIX-2"
FIRST=$PREFIX-1
NET_A=apelora-nic-a
NET_B=apelora-nic-b
SUBNET_A=192.168.110
SUBNET_B=192.168.111
VLAN=20                    # the tagged uplink on card two
SUBNET_VLAN=192.168.120    # only on that VLAN: nothing untagged answers for it
PROJECT=apelora
UPLINK=uplink
SERVICES=${APELORA_NIC_SERVICES:-198.18.110.0/28}   # reserved for network tests, like the lab's
SERVICE=${SERVICES%.*}.$(( ${SERVICES##*.} + 1 ))   # 198.18.110.0/28 -> 198.18.110.1
SERVICE=${SERVICE%/*}
here=$(cd "$(dirname "$0")" && pwd)
networks_file=$HOME/.lima/_config/networks.yaml

usage() { echo "usage: $0 networks|up|single|two|check|restart|down [--apply] [--uplink physical|bridge|vlan] [--delete]" >&2; exit 2; }
cmd=${1:-}
[ -n "$cmd" ] || usage
shift
apply=
delete=
uplink_kind=bridge
while [ $# -gt 0 ]; do
  case $1 in
    --apply) apply=1 ;;
    --delete) delete=1 ;;
    --uplink) uplink_kind=${2:-}; shift ;;
    *) usage ;;
  esac
  shift
done
case $uplink_kind in physical | bridge | vlan) ;; *) usage ;; esac
# The test cluster, the SAN, the second sector and the MAAS VM belong to other work.
if [[ $PREFIX =~ ^apelora-(incus|san|site-b|maas) ]]; then
  echo "$PREFIX would name another lab's VMs; choose another APELORA_NIC_VM" >&2
  exit 1
fi
command -v limactl >/dev/null || { echo "missing: limactl (brew install lima)" >&2; exit 1; }

dry() { echo "dry run (add --apply to do it):"; for line in "$@"; do echo "  $line"; done; exit 0; }
state() { limactl list --format '{{.Status}}' "$1" 2>/dev/null || true; }
# Commands in a VM; stdin closed so a loop around it keeps its own input.
run() { local v=$1; shift; limactl shell --workdir / "$v" "$@" </dev/null; }
# A script on stdin, run as root in a VM, with arguments.
in_vm() { local v=$1; shift; limactl shell --workdir / "$v" sudo bash -s -- "$@"; }
incus_on() { local v=$1; shift; run "$v" sudo incus "$@"; }
# The VM's address on card one, wherever it sits (the card itself or the bridge on it).
addr_of() {
  run "$1" ip -4 -o addr show | awk -v s="$SUBNET_A." '$4 ~ "^" s {split($4, a, "/"); print a[1]; exit}'
}
# The second card: an Ethernet device that is neither card one nor a bridge, veth or OVS port.
card_two() {
  run "$1" sh -c 'for d in /sys/class/net/*; do n=${d##*/}; [ -e "$d/device" ] || continue; [ "$n" = eth0 ] && continue; echo "$n"; done' | head -1
}

# The gateway of the tagged VLAN. The switch between the VMs has none for it, so a network
# namespace on the first VM is the router: on the uplink bridge there, and out through card one
# with NAT. Everything the second VM sends to it crosses the switch with the VLAN's tag.
vlan_gateway() {
  in_vm "$FIRST" "$SUBNET_VLAN" <<'EOS'
set -euo pipefail
ip netns list | grep -qw uplink-gw && exit 0
ip netns add uplink-gw
ip link add ug0 type veth peer name ug1
ip link set ug1 master br-uplink up
ip link set ug0 netns uplink-gw
ip link add ue0 type veth peer name ue1
ip link set ue0 netns uplink-gw
ip addr add 169.254.120.1/30 dev ue1
ip link set ue1 up
ip -n uplink-gw link set lo up
ip -n uplink-gw addr add "$1.2/24" dev ug0
ip -n uplink-gw addr add 169.254.120.2/30 dev ue0
ip -n uplink-gw link set ug0 up
ip -n uplink-gw link set ue0 up
ip -n uplink-gw route add default via 169.254.120.1
sysctl -qw net.ipv4.ip_forward=1
ip netns exec uplink-gw sysctl -qw net.ipv4.ip_forward=1
command -v nft >/dev/null
ip netns exec uplink-gw nft 'add table ip gw; add chain ip gw post { type nat hook postrouting priority 100; }; add rule ip gw post oifname "ue0" masquerade'
nft 'add table ip apelora_vlan_gw; add chain ip apelora_vlan_gw post { type nat hook postrouting priority 100; }; add rule ip apelora_vlan_gw post ip saddr 169.254.120.0/30 oifname "eth0" masquerade'
EOS
}

# Lima finds a VM on a user-v2 network by the address its card leased. The servers' addresses
# are static after the first step, so the VMs never ask again: record the leases before a VM
# stops, so that a restarted network hands out the same ones and Lima still reaches the VMs.
keep_leases() {
  local f=$HOME/.lima/_networks/$NET_A/leases.json v a mac entries=
  for v in $VMS; do
    a=$(addr_of "$v"); mac=$(run "$v" cat /sys/class/net/eth0/address)
    [ -n "$a" ] && [ -n "$mac" ] && entries="$entries\"$a\":\"$mac\","
  done
  # The network's own gateway keeps its address too (the switch's fixed MAC).
  printf '{%s"%s.2":"5a:94:ef:e4:0c:dd"}\n' "$entries" "$SUBNET_A" >"$f"
  echo "leases kept in $f"
}
# Starts every stopped VM at once: a member's boot waits for Incus, which waits for the other.
start_all() {
  local v p pids=
  for v in $VMS; do
    [ "$(state "$v")" = Running ] && continue
    limactl start --tty=false --timeout 30m "$v" & pids="$pids $!"
  done
  for p in $pids; do wait "$p"; done
}

# ------------------------------------------------------------------------------------------
# networks: two user-v2 networks in Lima's networks.yaml. Only entries are added.
if [ "$cmd" = networks ]; then
  missing=
  for n in $NET_A $NET_B; do grep -q "^  $n:" "$networks_file" || missing="$missing $n"; done
  if [ -z "$missing" ]; then echo "$networks_file already has $NET_A and $NET_B"; exit 0; fi
  # Other agents add networks of their own: refuse a subnet that is already taken.
  for s in $SUBNET_A $SUBNET_B; do
    if grep -q "gateway: $s\.1$" "$networks_file"; then
      echo "$s.0/24 is already a Lima network in $networks_file; change SUBNET_A or SUBNET_B" >&2
      exit 1
    fi
  done
  [ -n "$apply" ] || dry "back up $networks_file, then add the user-v2 networks:$missing ($SUBNET_A.0/24 and $SUBNET_B.0/24)"
  cp "$networks_file" "$networks_file.bak-$(date +%Y%m%d%H%M%S)"
  for n in $missing; do
    s=$SUBNET_A; [ "$n" = "$NET_B" ] && s=$SUBNET_B
    printf '  %s:\n    mode: user-v2\n    gateway: %s.1\n    netmask: 255.255.255.0\n' "$n" "$s" >>"$networks_file"
  done
  echo "added:$missing"
  exit 0
fi

# ------------------------------------------------------------------------------------------
if [ "$cmd" = down ]; then
  if [ -z "$apply" ]; then
    lines=()
    for v in $VMS; do lines+=("stop $v (now: $(state "$v"))"); done
    [ -n "$delete" ] && lines+=("delete both VMs")
    dry "${lines[@]}"
  fi
  for v in $VMS; do
    s=$(state "$v")
    if [ -n "$delete" ]; then [ -n "$s" ] && limactl delete --force "$v"
    elif [ "$s" = Running ]; then limactl stop "$v"
    else echo "$v is not running (${s:-absent})"; fi
  done
  exit 0
fi

# ------------------------------------------------------------------------------------------
# restart: both VMs off and on again, to see the layout come back by itself.
if [ "$cmd" = restart ]; then
  [ -n "$apply" ] || dry "record the leases of $NET_A, stop both VMs, start them together, list the cluster and the uplink"
  keep_leases
  for v in $VMS; do [ "$(state "$v")" = Running ] && limactl stop "$v"; done
  start_all
  # Right after a start a member can answer and still be refused as a target for a few
  # seconds (seen once: "Target cluster member is unavailable"). Wait for three agreeing looks.
  ok=0
  for _ in $(seq 1 60); do
    states=$(incus_on "$FIRST" cluster list -f csv -c s 2>/dev/null || true)
    if [ -n "$states" ] && ! grep -qvx ONLINE <<<"$states"; then ok=$((ok + 1)); else ok=0; fi
    [ "$ok" -ge 3 ] && break
    sleep 5
  done
  for v in $VMS; do echo "$v: $(run "$v" ip -4 -br addr | grep -v '^lo' | tr -s ' ' | tr '\n' ';')"; done
  incus_on "$FIRST" cluster list -f csv -c n,u,r,s
  incus_on "$FIRST" network list -f csv -c n,t,m,s
  exit 0
fi

# ------------------------------------------------------------------------------------------
if [ "$cmd" = up ]; then
  for n in $NET_A $NET_B; do
    grep -q "^  $n:" "$networks_file" || { echo "Lima has no network $n; run: $0 networks --apply" >&2; exit 1; }
  done
  if [ -z "$apply" ]; then
    lines=()
    for v in $VMS; do
      s=$(state "$v")
      [ -z "$s" ] && lines+=("create $v from incus-vm.yaml: 4 CPUs, 4 GiB, 30 GiB, ONE card on $NET_A; Incus from the stable channel") || lines+=("start $v (now: $s)")
    done
    lines+=("install ovn-host on both and ovn-central on $FIRST")
    dry "${lines[@]}"
  fi
  for v in $VMS; do
    s=$(state "$v")
    if [ -z "$s" ]; then
      limactl create --tty=false --name "$v" \
        --set ".cpus = 4 | .memory = \"4GiB\" | .disk = \"30GiB\" | .nestedVirtualization = false | .networks = [{\"lima\": \"$NET_A\"}]" \
        "$here/incus-vm.yaml"
    fi
  done
  start_all
  for v in $VMS; do
    pkgs=ovn-host
    [ "$v" = "$FIRST" ] && pkgs="ovn-central ovn-host"
    in_vm "$v" "$pkgs" <<'EOS'
set -euo pipefail
cloud-init status --wait >/dev/null || true
export DEBIAN_FRONTEND=noninteractive
for i in $(seq 1 30); do
  # shellcheck disable=SC2086
  apt-get install -yq $1 >/dev/null 2>&1 && break
  sleep 5
done
dpkg-query -W incus ovn-host
EOS
    echo "$v: card one at $(addr_of "$v"); interfaces: $(run "$v" ip -br link | awk '{print $1}' | tr '\n' ' ')"
  done
  exit 0
fi

# ------------------------------------------------------------------------------------------
# Writes the complete netplan configuration of a VM and applies it with a timed rollback.
#   net_apply <vm> <file on this machine> <interface that must carry the address afterwards>
net_apply() {
  local v=$1 file=$2 want=$3 a
  a=$(addr_of "$v")
  limactl copy "$file" "$v:/tmp/60-apelora.yaml"
  in_vm "$v" <<'EOS'
set -euo pipefail
mkdir -p /root/apelora-net
[ -d /root/apelora-net/original ] || cp -a /etc/netplan /root/apelora-net/original
rm -rf /root/apelora-net/last && cp -a /etc/netplan /root/apelora-net/last
# cloud-init must not write its own network file at the next boot.
echo 'network: {config: disabled}' >/etc/cloud/cloud.cfg.d/99-disable-network-config.cfg
systemctl stop apelora-net-rollback.timer 2>/dev/null || true
systemctl reset-failed apelora-net-rollback.timer apelora-net-rollback.service apelora-net-apply.service 2>/dev/null || true
# Bridges that are not in the configuration being applied are removed after it, so that the card
# they held is free again.
prune='for b in br0 br-uplink uplink20; do grep -rqs "^    $b:" /etc/netplan || ip link del "$b" 2>/dev/null || true; done'
systemd-run --quiet --unit=apelora-net-rollback --on-active=120 /bin/sh -c \
  "rm -rf /etc/netplan && cp -a /root/apelora-net/last /etc/netplan; $prune; netplan apply"
rm -f /etc/netplan/*.yaml
install -m 0600 /tmp/60-apelora.yaml /etc/netplan/60-apelora.yaml
rm -f /tmp/60-apelora.yaml
netplan generate
systemd-run --quiet --unit=apelora-net-apply /bin/sh -c "netplan apply; $prune"
EOS
  local gw=$SUBNET_A.2 ok=
  for _ in $(seq 1 30); do
    sleep 3
    if run "$v" sh -c "ip -4 -br addr show dev $want | grep -q ' $a/' && ping -c 1 -W 2 $gw >/dev/null" 2>/dev/null; then ok=1; break; fi
  done
  if [ -z "$ok" ]; then
    echo "$v: $want does not carry $a or the gateway does not answer; the previous files come back within 120 s" >&2
    exit 1
  fi
  run "$v" sudo systemctl stop apelora-net-rollback.timer
  echo "$v: $(run "$v" ip -4 -br addr show dev "$want") (rollback cancelled)"
}

# The cluster on card one's addresses, OVN with one database on the first member (the trial
# shortcut of the OVN page), and the deploy project as Apelora uses it.
cluster_and_ovn() {
  local a1 a2 token
  a1=$(addr_of "$FIRST"); a2=$(addr_of "$PREFIX-2")
  if ! incus_on "$FIRST" cluster list >/dev/null 2>&1; then
    in_vm "$FIRST" "$a1" "$FIRST" <<'EOS'
set -euo pipefail
incus admin init --preseed <<EOF
config:
  core.https_address: "$1:8443"
cluster:
  server_name: $2
  enabled: true
storage_pools:
  - name: local
    driver: btrfs
    config:
      size: 10GiB
profiles:
  - name: default
    devices:
      root: {type: disk, path: /, pool: local}
EOF
EOS
  fi
  if ! grep -qx "$PREFIX-2" <<<"$(incus_on "$FIRST" cluster list -f csv -c n 2>/dev/null)"; then
    token=$(incus_on "$FIRST" cluster add "$PREFIX-2" --quiet)
    in_vm "$PREFIX-2" "$a2" "$PREFIX-2" <<EOS
set -euo pipefail
incus admin init --preseed <<EOF
cluster:
  enabled: true
  server_name: \$2
  server_address: "\$1:8443"
  cluster_token: "$token"
  member_config:
    - {entity: storage-pool, name: local, key: size, value: 10GiB}
    - {entity: storage-pool, name: local, key: source, value: ""}
EOF
EOS
    unset token
  fi
  run "$FIRST" sudo ovn-nbctl set-connection "ptcp:6641:$a1"
  run "$FIRST" sudo ovn-sbctl set-connection "ptcp:6642:$a1"
  for v in $VMS; do
    run "$v" sudo ovs-vsctl set open_vswitch . "external_ids:ovn-remote=tcp:$a1:6642" \
      external_ids:ovn-encap-type=geneve "external_ids:ovn-encap-ip=$(addr_of "$v")"
  done
  incus_on "$FIRST" config set "network.ovn.northbound_connection=tcp:$a1:6641"
  incus_on "$FIRST" cluster list -f csv -c n,u,r,s
}

project() {
  if ! incus_on "$FIRST" project show "$PROJECT" >/dev/null 2>&1; then
    incus_on "$FIRST" project create "$PROJECT" -c restricted=true -c features.images=false \
      -c features.profiles=true -c features.networks=true -c restricted.cluster.target=allow
    incus_on "$FIRST" profile device add default root disk path=/ pool=local --project "$PROJECT"
  fi
  incus_on "$FIRST" project set "$PROJECT" "restricted.networks.uplinks=$UPLINK" \
    "restricted.networks.subnets=$UPLINK:$SERVICES"
}

# The uplink: a physical network whose parent on each member is $1 (a bridge or a card), in the
# subnet $2, with the DNS server $3 (the subnet's gateway when left out).
uplink() {
  local parent=$1 subnet=$2 dns=${3:-$2.2} m
  for m in $VMS; do
    incus_on "$FIRST" network create "$UPLINK" --type=physical "parent=$parent" "--target=$m"
  done
  incus_on "$FIRST" network create "$UPLINK" --type=physical \
    "ipv4.gateway=$subnet.2/24" "ipv4.ovn.ranges=$subnet.200-$subnet.209" \
    "ipv4.routes=$SERVICES" "dns.nameservers=$dns"
  incus_on "$FIRST" network show "$UPLINK"
}

# Removes what check and uplink made, so the uplink can be made again on another parent.
remove_uplink() {
  local i
  for i in 1 2 3; do incus_on "$FIRST" delete --force "nic-check-$i" --project "$PROJECT" 2>/dev/null || true; done
  incus_on "$FIRST" network delete nic-check --project "$PROJECT" 2>/dev/null || true
  incus_on "$FIRST" network delete "$UPLINK" 2>/dev/null || true
}

# ------------------------------------------------------------------------------------------
if [ "$cmd" = single ]; then
  [ -n "$apply" ] || dry \
    "on each VM: stop cloud-init writing the network; write /etc/netplan/60-apelora.yaml: eth0 without an address in bridge br0, which takes the server's address, default route and DNS (and a MAC of its own: a bridge with eth0's MAC also matches eth0's netplan match); apply it with a 120 s rollback" \
    "form a two-member cluster on the bridge addresses (pool local, btrfs 10 GiB); OVN: one database on $FIRST without TLS, tunnels on the bridge addresses" \
    "project $PROJECT (restricted, own networks, uplink $UPLINK, service range $SERVICES)" \
    "uplink $UPLINK: type physical, parent br0 on each member, gateway $SUBNET_A.2, routers $SUBNET_A.200-209, routes $SERVICES"
  # One card means one card: after "two", start again from new VMs.
  for v in $VMS; do
    if [ -n "$(card_two "$v")" ]; then
      echo "$v has a second card; for the one-card layout make the VMs again: down --apply --delete, up --apply" >&2
      exit 1
    fi
  done
  tmp=$(mktemp -d)
  trap 'rm -rf "$tmp"' EXIT
  for v in $VMS; do
    a=$(addr_of "$v")
    if run "$v" ip link show br0 >/dev/null 2>&1; then echo "$v: br0 already carries $a"; continue; fi
    mac=$(run "$v" cat /sys/class/net/eth0/address)
    cat >"$tmp/$v.yaml" <<EOF
network:
  version: 2
  renderer: networkd
  ethernets:
    eth0:
      match:
        macaddress: "$mac"
      set-name: eth0
      dhcp4: false
      dhcp6: false
  bridges:
    br0:
      interfaces: [eth0]
      addresses: [$a/24]
      routes:
        - to: default
          via: $SUBNET_A.2
      nameservers:
        addresses: [$SUBNET_A.2]
      dhcp4: false
      dhcp6: false
EOF
    net_apply "$v" "$tmp/$v.yaml" br0
  done
  cluster_and_ovn
  incus_on "$FIRST" network show "$UPLINK" >/dev/null 2>&1 || uplink br0 "$SUBNET_A"
  project
  exit 0
fi

# ------------------------------------------------------------------------------------------
if [ "$cmd" = two ]; then
  if [ -z "$apply" ]; then
    lines=("delete the check's network and instances and the uplink $UPLINK")
    for v in $VMS; do
      [ -z "$(card_two "$v" 2>/dev/null)" ] && lines+=("stop $v, add a second card on $NET_B, start it")
    done
    lines+=("on each VM: the server's address back on eth0 (no bridge), with a 120 s rollback")
    if [ "$uplink_kind" = bridge ]; then
      lines+=("bridge br-uplink on card two, without an address; uplink $UPLINK: type physical, parent br-uplink")
    elif [ "$uplink_kind" = vlan ]; then
      lines+=("VLAN interface uplink$VLAN (id $VLAN) on card two in bridge br-uplink, neither with an address; uplink $UPLINK: type physical, parent br-uplink")
      lines+=("a router for the VLAN in a network namespace on $FIRST")
    else
      lines+=("card two up, without an address; uplink $UPLINK: type physical, parent card two")
    fi
    s=$SUBNET_B; [ "$uplink_kind" = vlan ] && s=$SUBNET_VLAN
    lines+=("  gateway $s.2, routers $s.200-209, routes $SERVICES")
    dry "${lines[@]}"
  fi
  remove_uplink
  tmp=$(mktemp -d)
  trap 'rm -rf "$tmp"' EXIT
  # The address back on card one first, while the VMs have one card.
  for v in $VMS; do
    if run "$v" ip link show br0 >/dev/null 2>&1; then
      a=$(addr_of "$v")
      mac=$(run "$v" cat /sys/class/net/eth0/address)
      cat >"$tmp/$v.yaml" <<EOF
network:
  version: 2
  renderer: networkd
  ethernets:
    eth0:
      match:
        macaddress: "$mac"
      set-name: eth0
      addresses: [$a/24]
      routes:
        - to: default
          via: $SUBNET_A.2
      nameservers:
        addresses: [$SUBNET_A.2]
      dhcp4: false
      dhcp6: false
EOF
      net_apply "$v" "$tmp/$v.yaml" eth0
    fi
  done
  restart=
  for v in $VMS; do [ -n "$(card_two "$v")" ] || restart="$restart $v"; done
  if [ -n "$restart" ]; then
    keep_leases
    for v in $restart; do
      limactl stop "$v"
      limactl edit --tty=false --set ".networks = [{\"lima\": \"$NET_A\"}, {\"lima\": \"$NET_B\"}]" "$v"
    done
    start_all
  fi
  for v in $VMS; do
    c=$(card_two "$v")
    [ -n "$c" ] || { echo "$v has no second card" >&2; exit 1; }
    a=$(addr_of "$v")
    mac0=$(run "$v" cat /sys/class/net/eth0/address)
    mac2=$(run "$v" cat "/sys/class/net/$c/address")
    {
      printf 'network:\n  version: 2\n  renderer: networkd\n  ethernets:\n'
      printf '    eth0:\n      match:\n        macaddress: "%s"\n      set-name: eth0\n' "$mac0"
      printf '      addresses: [%s/24]\n      routes:\n        - to: default\n          via: %s.2\n' "$a" "$SUBNET_A"
      printf '      nameservers:\n        addresses: [%s.2]\n      dhcp4: false\n      dhcp6: false\n' "$SUBNET_A"
      printf '    %s:\n      match:\n        macaddress: "%s"\n      dhcp4: false\n      dhcp6: false\n      link-local: []\n' "$c" "$mac2"
      if [ "$uplink_kind" = bridge ]; then
        printf '  bridges:\n    br-uplink:\n      interfaces: [%s]\n      dhcp4: false\n      dhcp6: false\n      link-local: []\n' "$c"
      elif [ "$uplink_kind" = vlan ]; then
        printf '  vlans:\n    uplink%s:\n      id: %s\n      link: %s\n      dhcp4: false\n      dhcp6: false\n      link-local: []\n' "$VLAN" "$VLAN" "$c"
        printf '  bridges:\n    br-uplink:\n      interfaces: [uplink%s]\n      dhcp4: false\n      dhcp6: false\n      link-local: []\n' "$VLAN"
      fi
    } >"$tmp/$v.yaml"
    net_apply "$v" "$tmp/$v.yaml" eth0
    run "$v" ip -br link show "$c"
  done
  cluster_and_ovn
  if [ "$uplink_kind" = bridge ]; then
    uplink br-uplink "$SUBNET_B"
  elif [ "$uplink_kind" = vlan ]; then
    vlan_gateway
    uplink br-uplink "$SUBNET_VLAN" "$SUBNET_A.2"
  else
    # Each member names its card; the uplink takes the name per member.
    for m in $VMS; do
      incus_on "$FIRST" network create "$UPLINK" --type=physical "parent=$(card_two "$m")" "--target=$m"
    done
    incus_on "$FIRST" network create "$UPLINK" --type=physical \
      "ipv4.gateway=$SUBNET_B.2/24" "ipv4.ovn.ranges=$SUBNET_B.200-$SUBNET_B.209" \
      "ipv4.routes=$SERVICES" "dns.nameservers=$SUBNET_B.2"
    incus_on "$FIRST" network show "$UPLINK"
  fi
  project
  exit 0
fi

# ------------------------------------------------------------------------------------------
if [ "$cmd" = check ]; then
  [ -n "$apply" ] || dry \
    "OVN network nic-check on $UPLINK in project $PROJECT; Debian 13 containers nic-check-1 on $FIRST and nic-check-2 on $PREFIX-2 serving their names with NGINX (installed through the uplink), nic-check-3 on $FIRST as the client" \
    "ping the network's router and the uplink's gateway from nic-check-2" \
    "service address $SERVICE: an OVN load balancer, TCP 80 to both, health check on; 20 requests from nic-check-3" \
    "from the uplink network on each member: a route to $SERVICE through the router's uplink address, then HTTP" \
    "then delete the instances and the network"
  # The router of the tagged VLAN does not survive a restart; the layout does.
  if run "$FIRST" ip link show "uplink$VLAN" >/dev/null 2>&1; then vlan_gateway; fi
  P=(--project "$PROJECT")
  i() { incus_on "$FIRST" "$@"; }
  i network create nic-check --type=ovn "network=$UPLINK" "${P[@]}"
  # One more try after 20 s: a member that has just started can be refused as a target briefly.
  launch() { i launch images:debian/13 "$1" --network nic-check --profile default --target "$2" "${P[@]}" ||
    { sleep 20; i delete --force "$1" "${P[@]}" 2>/dev/null || true; i launch images:debian/13 "$1" --network nic-check --profile default --target "$2" "${P[@]}"; }; }
  launch nic-check-1 "$FIRST"
  launch nic-check-2 "$PREFIX-2"
  launch nic-check-3 "$FIRST"
  ip_of() { i list "$1" -f csv -c 4 "${P[@]}" | awk '{print $1}' | grep -E '^[0-9]' | head -1; }
  for n in 1 2 3; do
    for _ in $(seq 1 30); do [ -n "$(ip_of "nic-check-$n")" ] && break; sleep 2; done
  done
  i list "${P[@]}" -f csv -c n,s,4,L
  router=$(i network get nic-check ipv4.address "${P[@]}"); router=${router%/*}
  outside=$(i network get nic-check volatile.network.ipv4.address "${P[@]}")
  gw=$(i network get "$UPLINK" ipv4.gateway); gw=${gw%/*}
  echo "router inside: $router; router on the uplink: $outside; uplink gateway: $gw"
  i exec nic-check-2 "${P[@]}" -- ping -c 3 -W 2 "$router"
  i exec nic-check-2 "${P[@]}" -- ping -c 3 -W 2 "$gw"
  for n in 1 2 3; do
    pkg=nginx; [ "$n" = 3 ] && pkg=curl
    i exec "nic-check-$n" "${P[@]}" -- sh -c "apt-get update -q >/dev/null && DEBIAN_FRONTEND=noninteractive apt-get install -yq $pkg >/dev/null && echo installed $pkg"
  done
  for n in 1 2; do i exec "nic-check-$n" "${P[@]}" -- sh -c 'hostname >/var/www/html/index.html'; done
  i network load-balancer create nic-check "$SERVICE" "${P[@]}"
  i network load-balancer backend add nic-check "$SERVICE" b1 "$(ip_of nic-check-1)" 80 "${P[@]}"
  i network load-balancer backend add nic-check "$SERVICE" b2 "$(ip_of nic-check-2)" 80 "${P[@]}"
  i network load-balancer port add nic-check "$SERVICE" tcp 80 b1,b2 "${P[@]}"
  # The health check last, once the backends are in, as Apelora's network sync does.
  i network load-balancer set nic-check "$SERVICE" healthcheck=true "${P[@]}"
  for _ in $(seq 1 30); do
    health=$(i network load-balancer info nic-check "$SERVICE" "${P[@]}" 2>/dev/null || true)
    [ "$(grep -c ': online' <<<"$health")" = 2 ] && break
    sleep 2
  done
  echo "$health"
  # Which member carries the router's port on the uplink (OVN's gateway chassis).
  run "$FIRST" sudo ovn-sbctl --columns=logical_port,chassis find Port_Binding type=chassisredirect
  run "$FIRST" sudo ovn-sbctl --columns=_uuid,hostname list Chassis
  echo "20 requests to $SERVICE from nic-check-3:"
  i exec nic-check-3 "${P[@]}" -- sh -c "for n in \$(seq 1 20); do curl -s --max-time 3 http://$SERVICE/ || echo FAIL; done | sort | uniq -c"
  for v in $VMS; do
    echo "from the uplink network on $v:"
    in_vm "$v" "$SERVICE" "$outside" "$(card_two "$v")" <<'EOS'
service=$1 via=$2 card=${3:-}
# A client on the uplink network: the bridge's own address when it has one (one card), or a
# namespace with an address of its own, plugged into the uplink bridge (two cards, bridge) or
# into the Open vSwitch bridge Incus moved card two into (two cards, card as the parent).
dev=$(ip -4 route get "$via" | awk '{for (i = 1; i < NF; i++) if ($i == "dev") print $(i + 1)}')
if [ "$dev" = br0 ]; then
  ip route replace "$service/32" via "$via" dev br0
  curl -s --max-time 3 "http://$service/" || echo FAIL
  ip route del "$service/32" via "$via" dev br0
  exit 0
fi
n=$(hostname | tr -dc 0-9); n=${n: -1}
ip netns add uplink-client
if ip link show br-uplink >/dev/null 2>&1; then
  ip link add uc0 type veth peer name uc1
  ip link set uc1 master br-uplink up
else
  ovsbr=$(ovs-vsctl port-to-br "$card" 2>/dev/null) || { echo "no client: $card is in no bridge"; ip netns del uplink-client; exit 0; }
  echo "(card two $card is a port of the Open vSwitch bridge $ovsbr)"
  ovs-vsctl add-port "$ovsbr" uc0 -- set interface uc0 type=internal
fi
ip link set uc0 netns uplink-client
prefix=${via%.*}
ip -n uplink-client addr add "$prefix.24$n/24" dev uc0
ip -n uplink-client link set uc0 up
ip -n uplink-client route add "$service/32" via "$via"
sleep 1
ip netns exec uplink-client curl -s --max-time 3 "http://$service/" || echo FAIL
ip netns del uplink-client
ip link del uc1 2>/dev/null || true
ovs-vsctl --if-exists del-port uc0
EOS
  done
  i network load-balancer show nic-check "$SERVICE" "${P[@]}"
  for n in 1 2 3; do i delete --force "nic-check-$n" "${P[@]}"; done
  i network load-balancer delete nic-check "$SERVICE" "${P[@]}" 2>/dev/null || true
  i network delete nic-check "${P[@]}"
  exit 0
fi
usage
