#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# Read-only snapshot of the path from a client instance to a replica behind a service address,
# on every lab member, to find out why requests fail (issue #51). Changes nothing: it reads
# OVN's databases, Open vSwitch, conntrack and the instances, and listens with tcpdump for a few
# seconds while the client sends requests.
#
#   bash scripts/test-cluster/path-capture.sh <network> <replica> <client> <service-address> [port]
#   bash scripts/test-cluster/path-capture.sh demo demo-web-01 demo-client-01 198.18.100.1 80
#
# What it prints, in order:
#   1. The replica and the client in Incus (member, addresses, MAC).
#   2. OVN northbound: the replica's logical switch port, every port on its switch with its
#      addresses (a duplicate address shows here), the load balancer with the service address.
#   3. OVN southbound: the replica's Port_Binding (which chassis claims it, requested chassis),
#      MAC_Binding and FDB rows for the replica's and the client's addresses, the Service_Monitor
#      of the replica (the health check), the chassis and their tunnel endpoints.
#   4. ovn-trace from the client's port to the service address and to the replica's address.
#   5. Per member: the Open vSwitch interface bound to each port, the tunnels, conntrack entries
#      for the service address and the replica's address, ofproto/trace on the client's member,
#      and ovn-controller's recent log lines about the replica's port.
#   6. Inside the replica and the client: addresses, routes and neighbours.
#   7. tcpdump on the replica's member (its interface) and the client's member (the tunnel) while
#      the client sends four requests to the service address and four to the replica's address.
# Needs the lab of scripts/test-cluster (Lima VMs apelora-incus, apelora-incus-2, ...).
set -uo pipefail

net=${1:?network}; replica=${2:?replica instance}; client=${3:?client instance}; svc=${4:?service address}
port=${5:-80}
project=${PROJECT:-apelora}
# A script on stdin, run as root on a lab VM. A shell that returns nothing (the VM's SSH
# connection was busy) is tried twice more.
member() {
  local script out
  script=$(cat)
  for _ in 1 2 3; do
    out=$(printf '%s\n' "$script" | limactl shell --workdir / "$1" sudo bash -s 2>&1) && [ -n "$out" ] && break
    sleep 1
  done
  printf '%s\n' "$out"
}
vm_of() { case "$1" in apelora-test-1) echo apelora-incus ;; apelora-test-*) echo "apelora-incus-${1#apelora-test-}" ;; esac; }
lab_vms=$(limactl list --format '{{.Name}}' | grep -E '^apelora-incus(-[0-9]+)?$' | sort)
on1() { member apelora-incus; }
section() { printf '\n=== %s (%s)\n' "$1" "$(date -u +%H:%M:%S)"; }

section "Incus"
info=$(printf '%s\n' "for i in $replica $client; do
  echo \"\$i \$(incus list \"^\$i\$\" --project $project -f csv -c sL4 | tr '\n' ' ') mac=\$(incus config get \$i volatile.eth0.hwaddr --project $project) uuid=\$(incus config get \$i volatile.uuid --project $project)\"
done" | on1)
echo "$info"
r_line=$(echo "$info" | grep "^$replica ")
c_line=$(echo "$info" | grep "^$client ")
r_member=$(echo "$r_line" | awk '{print $2}' | cut -d, -f2)
c_member=$(echo "$c_line" | awk '{print $2}' | cut -d, -f2)
r_ip=$(echo "$r_line" | grep -oE ',[0-9]+\.[0-9]+\.[0-9]+\.[0-9]+' | head -1 | tr -d ,)
c_ip=$(echo "$c_line" | grep -oE ',[0-9]+\.[0-9]+\.[0-9]+\.[0-9]+' | head -1 | tr -d ,)
r_mac=$(echo "$r_line" | grep -o 'mac=[^ ]*' | cut -d= -f2)
c_mac=$(echo "$c_line" | grep -o 'mac=[^ ]*' | cut -d= -f2)
r_uuid=$(echo "$r_line" | grep -o 'uuid=[^ ]*' | cut -d= -f2)
c_uuid=$(echo "$c_line" | grep -o 'uuid=[^ ]*' | cut -d= -f2)
echo "replica $replica on $r_member at $r_ip ($r_mac); client $client on $c_member at $c_ip ($c_mac)"
echo "load balancer (Incus): $(printf '%s\n' "incus query '/1.0/networks/$net/load-balancers/$svc?project=$project'" | on1 | jq -c '[.backends[] | {(.name): .target_address}]') health $(printf '%s\n' "incus query '/1.0/networks/$net/load-balancers/$svc/state?project=$project'" | on1 | jq -c .backend_health)"

section "OVN northbound"
printf '%s\n' "nb='ovn-nbctl --no-leader-only'
r_lsp=\$(\$nb --bare --columns=name list logical_switch_port | grep -- '$r_uuid' | head -1)
c_lsp=\$(\$nb --bare --columns=name list logical_switch_port | grep -- '$c_uuid' | head -1)
echo \"replica port \$r_lsp; client port \$c_lsp\"
\$nb list logical_switch_port \$r_lsp
ls=\$(\$nb lsp-get-ls \$r_lsp | tr -d '()' | awk '{print \$2}')
echo \"switch \$ls; ports and addresses:\"
for p in \$(\$nb lsp-list \$ls | tr -d '()' | awk '{print \$2}'); do echo \"  \$p type=\$(\$nb lsp-get-type \$p) addresses=\$(\$nb lsp-get-addresses \$p | tr '\n' ' ') dynamic=\$(\$nb --bare --columns=dynamic_addresses list logical_switch_port \$p)\"; done
echo \"load balancers on \$ls: \$(\$nb ls-lb-list \$ls | tr '\n' ';')\"
for r in \$(\$nb lr-list | tr -d '()' | awk '{print \$2}' | grep -- \"\${ls%-ls-int}\"); do echo \"load balancers on router \$r: \$(\$nb lr-lb-list \$r | tr '\n' ';')\"; done
for lb in \$(\$nb --bare --columns=_uuid find load_balancer | sort -u); do
  if \$nb --bare --columns=vips list load_balancer \$lb | grep -q '$svc'; then \$nb list load_balancer \$lb; fi
done" | on1

section "OVN southbound"
printf '%s\n' "sb='ovn-sbctl --no-leader-only'; nb='ovn-nbctl --no-leader-only'
r_lsp=\$(\$nb --bare --columns=name list logical_switch_port | grep -- '$r_uuid' | head -1)
c_lsp=\$(\$nb --bare --columns=name list logical_switch_port | grep -- '$c_uuid' | head -1)
echo '--- chassis'; \$sb --columns=_uuid,name,hostname list chassis | grep -v '^\$' | paste - - -
echo '--- tunnel endpoints'; \$sb --columns=chassis_name,ip list encap | grep -v '^\$' | paste - -
echo '--- gateway ports (where routed traffic leaves the network)'; \$sb --columns=logical_port,chassis find port_binding type=chassisredirect | grep -v '^\$' | paste - -
echo '--- replica Port_Binding'; \$sb --columns=logical_port,chassis,requested_chassis,additional_chassis,up,mac,options list port_binding \$r_lsp
echo '--- client Port_Binding'; \$sb --columns=logical_port,chassis,up,mac list port_binding \$c_lsp
echo '--- MAC_Binding for the replica'; \$sb find mac_binding ip=$r_ip
echo '--- MAC_Binding for the client'; \$sb find mac_binding ip=$c_ip
echo '--- FDB for the replica MAC'; \$sb find fdb mac='\"$r_mac\"'
echo '--- Service_Monitor for the replica'; \$sb find service_monitor ip=$r_ip
echo '--- southbound load balancer'; for lb in \$(\$sb --bare --columns=_uuid list load_balancer); do \$sb --bare --columns=vips list load_balancer \$lb | grep -q '$svc' && \$sb --columns=name,vips,datapaths,datapath_group list load_balancer \$lb; done" | on1

# The client's gateway (the router port on its switch): requests to the service address go to it.
gw=$(printf '%s\n' "nb='ovn-nbctl --no-leader-only'
c_lsp=\$(\$nb --bare --columns=name list logical_switch_port | grep -- '$c_uuid' | head -1)
ls=\$(\$nb lsp-get-ls \$c_lsp | tr -d '()' | awk '{print \$2}')
for p in \$(\$nb lsp-list \$ls | tr -d '()' | awk '{print \$2}'); do
  [ \"\$(\$nb lsp-get-type \$p)\" = router ] || continue
  \$nb get logical_router_port \$(\$nb lsp-get-options \$p | tr ' ' '\n' | grep router-port= | cut -d= -f2) mac | tr -d '\"'; break
done" | on1 | tr -d '\r')
section "ovn-trace from the client"
echo "gateway MAC $gw"
printf '%s\n' "nb='ovn-nbctl --no-leader-only'
c_lsp=\$(\$nb --bare --columns=name list logical_switch_port | grep -- '$c_uuid' | head -1)
ls=\$(\$nb lsp-get-ls \$c_lsp | tr -d '()' | awk '{print \$2}')
gw=$gw
echo '--- to the service address (backend chosen: the replica)'
ovn-trace --no-leader-only --summary --ct=new --ct=new --ct=new --ct=new --ct=new --ct=new --lb-dst=$r_ip:$port \$ls \"inport == \\\"\$c_lsp\\\" && eth.src == $c_mac && eth.dst == \$gw && ip4.src == $c_ip && ip4.dst == $svc && ip.ttl == 64 && tcp && tcp.src == 40001 && tcp.dst == $port\" 2>&1 | tail -40
echo '--- to the replica address'
ovn-trace --no-leader-only --summary --ct=new --ct=new --ct=new --ct=new --ct=new --ct=new \$ls \"inport == \\\"\$c_lsp\\\" && eth.src == $c_mac && eth.dst == $r_mac && ip4.src == $c_ip && ip4.dst == $r_ip && ip.ttl == 64 && tcp && tcp.src == 40002 && tcp.dst == $port\" 2>&1 | tail -25" | on1

r_lsp=$(printf '%s\n' "ovn-nbctl --no-leader-only --bare --columns=name list logical_switch_port | grep -- '$r_uuid' | head -1" | on1 | tr -d '\r')
c_lsp=$(printf '%s\n' "ovn-nbctl --no-leader-only --bare --columns=name list logical_switch_port | grep -- '$c_uuid' | head -1" | on1 | tr -d '\r')
for vm in $lab_vms; do
  section "member $vm"
  printf '%s\n' "for p in $r_lsp $c_lsp; do echo \"interface for \$p: \$(ovs-vsctl --bare --columns=name,ofport,external_ids find interface external_ids:iface-id=\$p | tr '\n' ' ')\"; done
echo \"tunnels: \$(ovs-vsctl --bare --columns=name,options find interface type=geneve | tr '\n' ' ')\"
echo \"conntrack for $svc and $r_ip: \$(ovs-appctl dpctl/dump-conntrack | grep -cE '$svc|$r_ip') entries\"
ovs-appctl dpctl/dump-conntrack | grep -E '$svc|$r_ip' | grep -v TIME_WAIT | head -12
echo \"conntrack TIME_WAIT for them: \$(ovs-appctl dpctl/dump-conntrack | grep -E '$svc|$r_ip' | grep -c TIME_WAIT)\"
echo 'ovn-controller about the replica port (last 8):'; grep -a -h -- '$r_lsp' /var/log/ovn/ovn-controller.log | tail -8" | member "$vm"
  if [ "$vm" = "$(vm_of "$c_member")" ]; then
    printf '%s\n' "ofp=\$(ovs-vsctl --bare --columns=ofport find interface external_ids:iface-id=$c_lsp)
echo \"--- ofproto/trace from the client (ofport \$ofp) to the replica address\"
ovs-appctl ofproto/trace br-int \"in_port=\$ofp,tcp,dl_src=$c_mac,dl_dst=$r_mac,nw_src=$c_ip,nw_dst=$r_ip,nw_ttl=64,tp_src=40003,tp_dst=$port\" --ct-next 'trk,new' 2>&1 | grep -E 'Datapath actions|tun_dst|drop' | tail -6
echo \"--- ofproto/trace from the client to the service address (first pass: until conntrack)\"
ovs-appctl ofproto/trace br-int \"in_port=\$ofp,tcp,dl_src=$c_mac,dl_dst=$gw,nw_src=$c_ip,nw_dst=$svc,nw_ttl=64,tp_src=40004,tp_dst=$port\" --ct-next 'trk,new' 2>&1 | grep -E 'Datapath actions|ct\\(|group|tun_dst|drop' | tail -10" | member "$vm"
  fi
done

section "inside the instances"
printf '%s\n' "for i in $replica $client; do echo \"--- \$i\"; incus exec \$i --project $project -- sh -c 'if command -v ip >/dev/null; then ip -4 -br addr; ip route; ip neigh; else cat /proc/net/arp; fi' </dev/null; done" | on1

section "tcpdump while the client sends requests"
# On every member: the tunnels (outer addresses show which member sends to which) and the
# replica's own interface; then four requests to the service address and four to the replica.
r_vm=$(vm_of "$r_member")
r_if=$(printf '%s\n' "ovs-vsctl --bare --columns=name find interface external_ids:iface-id=$r_lsp" | member "$r_vm" | tr -d '\r')
cap=/tmp/apelora-path-capture
for vm in $lab_vms; do
  printf '%s\n' "rm -f $cap*.pcap; (timeout 14 tcpdump -nn -U -i any -w $cap-tun.pcap 'udp port 6081' >/dev/null 2>&1 &)" | member "$vm"
done
printf '%s\n' "(timeout 14 tcpdump -nn -U -i ${r_if:-any} -w $cap-if.pcap 'tcp port $port or arp' >/dev/null 2>&1 &)" | member "$r_vm"
sleep 3
printf '%s\n' "incus exec $client --project $project -- bash -c 'for a in $svc $svc $svc $svc $r_ip $r_ip $r_ip $r_ip; do r=\$(timeout 2 bash -c \"exec 3<>/dev/tcp/\$a/$port; printf \\\"GET / HTTP/1.0\\r\\n\\r\\n\\\" >&3; tail -1 <&3\" 2>/dev/null); echo \"\$(date +%T.%N | cut -c1-12) \$a \${r:-FAIL}\"; done' </dev/null" | on1
sleep 12
for vm in $lab_vms; do
  echo "--- tunnel packets on $vm carrying the client, the replica or the service address"
  printf '%s\n' "tcpdump -nn -r $cap-tun.pcap 2>/dev/null | grep -E '$c_ip|$r_ip|$svc' | sed -E 's/options \[[^]]*\] //' | head -40" | member "$vm"
done
echo "--- on $r_member, the replica's interface ${r_if:-any}"
printf '%s\n' "tcpdump -nn -r $cap-if.pcap 2>/dev/null | head -50" | member "$r_vm"
