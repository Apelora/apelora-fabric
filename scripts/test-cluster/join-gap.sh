#!/opt/homebrew/bin/bash
# SPDX-License-Identifier: AGPL-3.0-only
# Issue #51: right after a replica that moved to another member joins its load balancer, the
# requests OVN sends it fail for a few seconds, although it answers its own address. This
# experiment runs straight against Incus and OVN on the disposable lab (no Apelora control
# plane): two NGINX replicas behind an OVN load balancer with Apelora's health check, a client
# on a third member, ACLs and address sets as Apelora writes them. Each trial takes replica A
# out, moves it or not, waits until the client reaches its own address (as Apelora's rejoin
# check does), then adds it back in one of three ways:
#   toggle  then the health check off and on, as the worker's reapply_health_check does
#   plain   nothing more
#   wait    first behind a staging port of the same load balancer (65080 to its port 80), so
#           OVN checks it before it gets traffic; moved to port 80 once OVN calls it online
# For 20 s after the add it records a request to the service address every 0.25 s from the
# client (which replica answered, or the failure), and once a second OVN's Service_Monitor rows,
# A's Port_Binding, Incus's load-balancer state and the client member's Open vSwitch groups;
# SYN and RST packets on the client's and both replicas' interfaces.
#
#   scripts/test-cluster/join-gap.sh plan            # read-only checks, then every command; changes nothing
#   scripts/test-cluster/join-gap.sh run             # build x51-*, run the trials, remove x51-*
#   scripts/test-cluster/join-gap.sh run --clean     # first remove x51-* an earlier run left (listed first)
#   scripts/test-cluster/join-gap.sh summary <dir>   # summarise a run directory again
#   JOIN_GAP_ROUNDS=5        each round runs every variant once, in this order:
#   JOIN_GAP_VARIANTS="moved:toggle moved:plain same:toggle same:plain moved:wait"
#                            kinds: moved (stop, incus move --target, start), restart (stop, start),
#                            same (left running), evac (incus cluster evacuate of A's member, which
#                            moves A; the next evac trial restores the member, which moves A back);
#                            ways: toggle, plain, wait
#   JOIN_GAP_OUT=<dir>       raw data and summary (default: a new temporary directory)
# Creates and removes only names starting x51- in project apelora. An evac trial evacuates A's
# member only when no other instance of any project runs there, and the next evac trial restores
# it; on exit the script restores a member it left evacuated, so none stays evacuated.
# Needs the lab (up.sh, add-member.sh, ovn.sh), four online members, jq on this machine.
set -uo pipefail

mode=${1:-plan}
P=apelora
NET=x51
CLIENT=x51-client
WA=x51-web-a
WB=x51-web-b
CLIENT_AT=apelora-test-2           # holds an OVN database copy: the trial runs there, one clock
WB_AT=apelora-test-1
HOMES=(apelora-test-3 apelora-test-4)   # A moves between these
STAGE=65080
WINDOW=20
NGINX=library/nginx@sha256:eb1c896deef834f4e056829fd6dadac8305501f16cc71ba65fb252c8d0aa168e
ROUNDS=${JOIN_GAP_ROUNDS:-5}
VARIANTS=${JOIN_GAP_VARIANTS:-moved:toggle moved:plain same:toggle same:plain moved:wait}
# What the captures keep: SYN, SYN-ACK and RST of port 80, and the Geneve tunnel (its inner packets are filtered afterwards).
D=/tmp/x51-join-gap                # helper scripts on the client's member
evacuated=""                       # the member an evac trial evacuated, until the next one restores it

vm_of() { case "$1" in apelora-test-1) echo apelora-incus ;; apelora-test-*) echo "apelora-incus-${1#apelora-test-}" ;; esac; }
ORCH=$(vm_of "$CLIENT_AT")
# A script on stdin, run as root on a lab VM. It runs inside a function whose standard input is
# /dev/null, so nothing in it (incus exec, incus launch) can swallow the rest of the script.
on() { { echo 'x51_main() {'; cat; echo '}'; echo 'x51_main </dev/null'; } | limactl shell --workdir / "$1" sudo bash -s; }
# Read-only: tried again when the shell returned nothing (the lab was busy).
ask() {
  local script out
  script=$(cat)
  for _ in 1 2 3; do
    out=$(printf '%s\n' "$script" | on "$1" 2>&1) && [ -n "$out" ] && break
    sleep 1
  done
  printf '%s\n' "$out"
}
log=/dev/null
say() { printf '%s %s\n' "$(date +%T)" "$*" | tee -a "$log"; }
die() { say "STOP  $*"; exit 1; }
# A step that changes the lab: printed in plan mode, run (output logged) in run mode.
step() {
  local vm=$1 what=$2 script
  script=$(cat)
  if [ "$mode" = plan ]; then
    printf '\n# %s  (on %s)\n%s\n' "$what" "$vm" "$script"
  else
    say "$what"
    printf '%s\n' "$script" | on "$vm" 2>&1 | tee -a "$log"
  fi
}

# --- What runs inside the client (requests) and on the client's member (samples) -----------------
read -r -d '' REQ_SH <<'EOS'
# x51-req.sh <address> <count>: one request every 0.25 s, each in the background with a 2 s limit.
vip=$1; n=$2; start=$(date +%s%N)
for i in $(seq 0 $((n - 1))); do
  d=$(( start + i * 250000000 - $(date +%s%N) ))
  [ "$d" -gt 0 ] && sleep "$((d / 1000000000)).$(printf %09d $((d % 1000000000)))"
  ( s=$(date +%s.%N)
    r=$(timeout 2 bash -c "exec 3<>/dev/tcp/$vip/80 && printf 'GET / HTTP/1.0\r\n\r\n' >&3 && tail -n 1 <&3" 2>&1); rc=$?
    e=$(date +%s.%N)
    if [ "$rc" -eq 0 ] && [ -n "$r" ]; then res=$r
    elif [ "$rc" -eq 124 ]; then res=FAIL:timeout
    else res="FAIL:rc$rc:$(printf '%s' "$r" | tr -c 'A-Za-z0-9' _ | cut -c1-70)"; fi
    echo "req $s $e $res" ) &
done
wait
EOS
read -r -d '' REACH_SH <<'EOS'
# x51-reach.sh <address> <port>: connects once, as Apelora's rejoin check does (3 s limit).
timeout 3 bash -c "exec 3<>/dev/tcp/$1/$2" 2>/dev/null
EOS
read -r -d '' SAMPLE_SH <<'EOS'
# sample.sh <service address> <A's port> <B's port> <A's IPv4> <B's IPv4> <seconds>: once a second,
# OVN's Service_Monitor rows of A and B, A's Port_Binding (chassis, up), the chassis of the
# network's gateway port, Incus's load-balancer
# state, the Open vSwitch groups on this member that NAT to A or B, and how many flows name A.
vip=$1 lsp_a=$2 lsp_b=$3 ipa=$4 ipb=$5 secs=$6
sb='ovn-sbctl --no-leader-only --format=csv --data=bare --no-headings'
hexa=$(printf '0x%x' "$(echo "$ipa" | awk -F. '{print ($1*16777216)+($2*65536)+($3*256)+$4}')")
rea=$(echo "$ipa" | sed 's/\./\\./g')
echo "chassis $($sb --columns=_uuid,hostname list chassis | tr '\n' ';')"
start=$(date +%s%N); i=0
while [ "$i" -lt "$secs" ]; do
  t=$(date +%s.%N)
  sm=$($sb --columns=logical_port,ip,port,status list service_monitor | grep -E -- "^($lsp_a|$lsp_b)," | sed -e "s/^$lsp_a,/A,/" -e "s/^$lsp_b,/B,/" | tr '\n' ';')
  pb=$($sb --columns=chassis,up find port_binding logical_port="$lsp_a" | tr '\n' ';')
  gw=$($sb --columns=chassis find port_binding logical_port="cr-${lsp_a%%-instance-*}-lr-lrp-ext" | tr '\n' ';')
  lb=$(incus query "/1.0/networks/x51/load-balancers/$vip/state?project=apelora" 2>&1 | tr -d ' \t\n')
  grp=$(ovs-ofctl -O OpenFlow15 dump-groups br-int 2>/dev/null | grep -E "dst=($ipa|$ipb):" | while read -r g; do
          echo "$(echo "$g" | grep -oE 'group_id=[0-9]+' | cut -d= -f2):$(echo "$g" | grep -oE 'dst=[0-9.]+' | cut -d= -f2 | sort -u | tr '\n' ',')"
        done | tr '\n' ';')
  fa=$(ovs-ofctl dump-flows br-int 2>/dev/null | grep -cE "[=,]$rea([,/: ]|$)|$hexa([,/ ]|$)")
  echo "smp $t sm=${sm:--} pb=${pb:--} gw=${gw:--} grp=${grp:--} fa=$fa lb=${lb:--}"
  i=$((i + 1))
  d=$(( start + i * 1000000000 - $(date +%s%N) ))
  [ "$d" -gt 0 ] && sleep "$((d / 1000000000)).$(printf %09d $((d % 1000000000)))"
done
EOS
read -r -d '' SM_SH <<'EOS'
# sm.sh <port name> [want] [seconds]: the health status OVN reports for that port at port 80
# ("none" when it has no Service_Monitor row, "unset" before the first result); with want, waits
# up to seconds for it and prints "<status> <seconds waited>".
st() {
  l=$(ovn-sbctl --no-leader-only --format=csv --data=bare --no-headings --columns=logical_port,port,status list service_monitor | grep -E -- "^$1,80(,|$)" | head -1)
  if [ -z "$l" ]; then echo none; else s=$(echo "$l" | cut -d, -f3 | tr -d '"'); echo "${s:-unset}"; fi
}
if [ -z "${2:-}" ]; then st "$1"; exit 0; fi
t0=$(date +%s%N)
while :; do
  s=$(st "$1"); w=$(( ($(date +%s%N) - t0) / 1000000 ))
  [ "$s" = "$2" ] && break
  [ "$w" -ge "$(( ${3:-30} * 1000 ))" ] && break
  sleep 0.2
done
echo "$s $((w / 1000)).$(printf %03d $((w % 1000)))"
EOS

# --- Load balancer bodies, as ensure_load_balancer writes them (Apelora's health check) ----------
# which: both | without-a | staged (A only behind the staging port, its target port 80)
lb_body() {
  jq -cn --arg a "$IPA" --arg b "$IPB" --arg da "$WA $UUID_A" --arg db "$WB $UUID_B" \
    --arg hc "${2:-true}" --arg which "$1" --arg stage "$STAGE" '
    def be(n; d; ip; tp): {name: n, description: d, target_address: ip, target_port: tp};
    def port(p; b; d): {description: d, protocol: "tcp", listen_port: p, target_backend: b};
    {description: "x51 join-gap experiment (issue 51)",
     config: {"healthcheck": $hc, "healthcheck.interval": "5", "healthcheck.failure_count": "2",
              "healthcheck.success_count": "2", "user.x51": "join-gap"},
     backends: (if $which == "without-a" then [be("r2"; $db; $b; "")]
                elif $which == "staged" then [be("r1"; $da; $a; "80"), be("r2"; $db; $b; "")]
                else [be("r1"; $da; $a; ""), be("r2"; $db; $b; "")] end),
     ports: (if $which == "without-a" then [port("80"; ["r2"]; "")]
             elif $which == "staged" then [port("80"; ["r2"]; ""), port($stage; ["r1"]; "staging")]
             else [port("80"; ["r1", "r2"]; "")] end)}'
}
LB_PATH() { echo "/1.0/networks/$NET/load-balancers/$VIP?project=$P"; }
put_lb() { echo "incus query -X PUT --data '$1' '$(LB_PATH)' >/dev/null"; }
# reapply_health_check: read the state (load_balancer_health), then healthcheck=false, then true.
toggle_cmds() {
  echo "incus query '/1.0/networks/$NET/load-balancers/$VIP/state?project=$P' >/dev/null"
  put_lb "$(lb_body "$1" false)"
  put_lb "$(lb_body "$1" true)"
}
inst_body() {
  jq -cn --arg n "$1" --arg acl "$2" --argjson src "$3" '{name: $n, type: "container",
    profiles: ["default"], source: $src, start: true, config: {"user.x51": "join-gap"},
    devices: {eth0: {type: "nic", name: "eth0", network: "x51", "security.acls": $acl,
      "security.acls.default.ingress.action": "reject", "security.acls.default.egress.action": "reject"}}}'
}
SRC_DEBIAN='{"type":"image","protocol":"simplestreams","server":"https://images.linuxcontainers.org","alias":"debian/13"}'
SRC_NGINX=$(jq -cn --arg a "$NGINX" '{type: "image", protocol: "oci", server: "https://docker.io", alias: $a}')

# --- Summary (awk over one trial's raw file) ----------------------------------------------------
# Packets: every capture line is "tdX <time> <interface> <In|Out> IP <src> > <dst>: ..." where X is
# C (the client's member), A or B (the replicas' members); a tunnel packet on eth0 carries its inner
# packet after "Geneve, ...:". A connection is a client source port; it is lost when the client's
# interface never sees the SYN-ACK. For a lost one: which replica the client's member translated
# it to, which member it tunnelled it to, and how far it got on that replica's member
# (eth0/genev/veth = the SYN arrived on the tunnel, left it, reached the replica; a "+" = the
# SYN-ACK went back out there) and on the way back (C: e/g = the SYN-ACK arrived at the client's
# member on the tunnel / left it).
summarise_trial() {
  awk -v W="$WINDOW" '
  function rel(t) { return (t == "" ? "-" : sprintf("%.2f", t - t0)) }
  function hp(s, out,   n, p) { sub(/:$/, "", s); n = split(s, p, "."); out["ip"] = p[1] "." p[2] "." p[3] "." p[4]; out["port"] = p[5] }
  function smst(sm, who,   n, r, i, f) { n = split(sm, r, ";"); for (i = 1; i <= n; i++) { split(r[i], f, ","); if (f[1] == who && f[3] == "80") return (f[4] == "" ? "unset" : f[4]) } return "none" }
  function lbst(lb, who,   s) { if (match(lb, "\"" who "\":\\{[^}]*\\}")) { s = substr(lb, RSTART, RLENGTH); if (match(s, /"status":"[a-z]*"/)) return substr(s, RSTART + 10, RLENGTH - 11) } return "absent" }
  function member(ip) { sub(/\.6081:?$/, "", ip); return (ip in MEM) ? MEM[ip] : ip }
  BEGIN { MEM["192.168.104.1"] = "test-1"; MEM["192.168.104.3"] = "test-2"; MEM["192.168.104.4"] = "test-3"; MEM["192.168.104.5"] = "test-4" }
  $1 == "meta" { m[$2] = $3; next }
  $1 == "note" { next }
  $1 == "ev" { if (!($3 in ev)) { ev[$3] = $2 + 0; ea[$3] = $4 " " $5 } next }
  $1 == "req" { nr++; rs[nr] = $2 + 0; rr[nr] = $4; next }
  $1 == "smp" {
    ns++; st[ns] = $2 + 0
    for (i = 3; i <= NF; i++) { k = substr($i, 1, index($i, "=") - 1); if (k == "") continue; S[ns, k] = substr($i, index($i, "=") + 1) }
    if (index($0, " lb=")) S[ns, "lb"] = substr($0, index($0, " lb=") + 4)
    next
  }
  $1 ~ /^td[ABC]$/ {
    side = substr($1, 3, 1); t = $2 + 0; ifn = $3
    nip = 0; for (i = 5; i <= NF; i++) if ($i == "IP") ip_at[++nip] = i
    if (nip == 0) next
    li = ip_at[nip]; fl = ""
    for (i = li; i <= NF; i++) if ($i == "Flags") { fl = $(i + 1); break }
    kind = (ifn ~ /^veth/) ? "veth" : (ifn ~ /^genev/ ? "genev" : (ifn == "eth0" && nip >= 2 ? "eth0" : ""))
    if (kind == "") next
    hp($(li + 1), s); hp($(li + 3), d)
    syn = (fl ~ /^\[S\]/); ack = (fl ~ /^\[S\.\]/); rst = (fl ~ /^\[R/)
    if (s["ip"] == m["client"]) p = s["port"]
    else if (d["ip"] == m["client"]) p = d["port"]
    else { if (side == "A" && kind == "veth") { np++; pt[np] = t; pk[np] = (syn ? "syn" : (ack ? "ack" : "rst")) } next }
    if (rst) rs_at[p] = rs_at[p] side ":" kind " "
    if (side == "C") {
      if (syn && kind == "veth" && !(p in csyn)) csyn[p] = t
      if (syn && kind == "genev") dn[p] = d["ip"]
      if (syn && kind == "eth0") od[p] = member($(ip_at[1] + 3))
      if (ack && kind == "eth0") cst[p] = cst[p] "e"
      if (ack && kind == "genev") cst[p] = cst[p] "g"
      if (ack && kind == "veth") cack[p] = t
    } else {
      if (syn && index(xs[side, p], kind " ") == 0) xs[side, p] = xs[side, p] kind " "
      if (ack && index(xs[side, p], kind "+ ") == 0) xs[side, p] = xs[side, p] kind "+ "
    }
    next
  }
  END {
    t0 = ev["add-start"]; if (t0 == "") { printf "ROW\t%s\t%s\tno add (%s)\n", m["trial"], m["variant"], ("address-changed" in ev) ? "address changed" : "see notes"; exit 0 }
    for (i = 1; i <= nr; i++) {
      t = rs[i]; ok = (rr[i] == "x51-web-a" || rr[i] == "x51-web-b")
      if (t < t0) { pre++; if (!ok) prefail++; continue }
      if (t >= t0 + W) continue
      n++; sec = int(t - t0)
      if (rr[i] == "x51-web-a") { na++; secA[sec]++; if (firstA == "") firstA = t }
      else if (rr[i] == "x51-web-b") { nb++; secB[sec]++ }
      else { nf++; secF[sec]++; if (ff == "") ff = t; lf = t; kind_[rr[i] ~ /timeout/ ? "timeout" : (rr[i] ~ /refused/ ? "refused" : "other")]++ }
    }
    for (j = 1; j <= ns; j++) {
      if (S[j, "gw"] != lastgw) { gwch = gwch sprintf(" %s@%s", substr(S[j, "gw"], 1, 8), rel(st[j])); lastgw = S[j, "gw"] }
      if (S[j, "pb"] != lastpb) { pbch = pbch sprintf(" %s@%s", substr(S[j, "pb"], 1, 8), rel(st[j])); lastpb = S[j, "pb"] }
      if (st[j] < t0) continue
      if (st[j] >= t0 + W + 1) continue
      a = smst(S[j, "sm"], "A"); b = smst(S[j, "sm"], "B")
      if (a == "online" && onA == "") onA = st[j]
      if (b != "online") bnot++
      if (lbst(S[j, "lb"], "r1") == "online" && onR1 == "") onR1 = st[j]
      sec = int(st[j] - t0); secSA[sec] = a; secSB[sec] = b; secG[sec] = (S[j, "grp"] ~ m["ipa"] ",") ? "A+" : "A-"
    }
    for (p in csyn) {
      if (csyn[p] < t0 || csyn[p] >= t0 + W) continue
      syns++
      tgt = (dn[p] == m["ipa"]) ? "A" : ((dn[p] == m["ipb"]) ? "B" : "?")
      if (p in cack) { if (tgt == "A") okA++; continue }
      lost++; lsec[int(csyn[p] - t0)]++
      if (tgt == "A") lostA++; else if (tgt == "B") lostB++; else lostN++
      pat = "to " tgt " via " (p in od ? od[p] : "?") ": " (tgt == "?" ? "-" : xs[tgt, p]) "| back at client: " (cst[p] == "" ? "none" : cst[p]) (p in rs_at ? " RST " rs_at[p] : "")
      pats[pat]++
    }
    for (i = 1; i <= np; i++) if (pt[i] >= t0) { if (pk[i] == "syn" && hs == "") hs = pt[i]; if (pk[i] == "ack" && ha == "") ha = pt[i] }
    s2a = ("start-done" in ev) ? sprintf("%.2f", t0 - ev["start-done"]) : "-"
    r2a = ("reach-ok" in ev) ? sprintf("%.2f", t0 - ev["reach-ok"]) : "-"
    printf "ROW\t%s\t%s\t%s>%s\t%s\t%s\t%s\t%d\t%d\t%d\t%d\t%s\t%s\t%s\t%s\t%s\t%d\t%d\t%d\t%d\t%d\t%d\t%d/%d\n",
      m["trial"], m["variant"], m["from"], m["to"], s2a, r2a, rel(ev["add-done"]), n, nf, na, nb, rel(ff), rel(lf), rel(firstA),
      rel(onA), rel(onR1), bnot, syns, lost, lostA, okA, lostB + lostN, prefail, pre
    printf "  events (s from the add):"; for (e in ev) printf " %s %s", e, rel(ev[e]); printf "\n"
    printf "  chassis (first 8 characters) of the gateway port:%s; of the port of A:%s\n", gwch, pbch
    if ("staged-online" in ev) printf "  staged: OVN status of A and the seconds it took after the staging port was set: %s\n", ea["staged-online"]
    printf "  OVN health probes reaching A after the add: first SYN %s, first SYN-ACK from A %s\n", rel(hs), rel(ha)
    printf "  failures by kind: timeout %d, refused %d, other %d; lost SYNs %d (to A %d, to B %d, untranslated %d); connections A completed %d\n", kind_["timeout"], kind_["refused"], kind_["other"], lost, lostA, lostB, lostN, okA
    for (q in pats) printf "  lost %3d  %s\n", pats[q], q
    print "  timeline (s from the add: requests answered by A / B / failed; lost SYNs; OVN status of A,B; the client member groups include A)"
    for (k2 = 0; k2 < W; k2++)
      printf "    %3d  A %d  B %d  fail %d  lost %d  OVN %s,%s  %s\n", k2, secA[k2], secB[k2], secF[k2], lsec[k2], (k2 in secSA ? secSA[k2] : "?"), (k2 in secSB ? secSB[k2] : "?"), (k2 in secG ? secG[k2] : "?")
  }' "$1"
}
ROW_HEAD=$'trial\tvariant\tmove\tstart_to_add\treach_to_add\tput_s\tn\tfailed\tby_A\tby_B\tfirst_fail\tlast_fail\tfirst_A\tA_online_ovn\tr1_online_incus\tB_not_online\tsyns\tlost\tlost_to_A\tok_to_A\tlost_other\tpre_failed/pre'
summarise_all() {
  local dir=$1 f
  {
    echo "$ROW_HEAD"
    for f in "$dir"/trial-*.txt; do summarise_trial "$f" | grep '^ROW' | cut -f2-; done
  } > "$dir/trials.tsv"
  {
    echo "Per trial (times in s from the add; '-' = did not happen in the 20 s window):"
    column -t -s $'\t' "$dir/trials.tsv"
    echo
    echo "Per variant: failed requests in the 20 s (each trial), last failure after the add, OVN online after the add:"
    awk -F"\t" 'NR > 1 && NF > 5 { v = $2; nt[v]++; f[v] = f[v] (f[v] ? " " : "") $8; tf[v] += $8; if ($8 > 0) wf[v]++
                 lf[v] = lf[v] (lf[v] ? " " : "") $12; on[v] = on[v] (on[v] ? " " : "") $14; req[v] += $7 }
         END { for (v in nt) printf "  %-14s trials %d  with failures %d  failed %d of %d  per trial [%s]  last failure [%s]  OVN online [%s]\n", v, nt[v], wf[v], tf[v], req[v], f[v], lf[v], on[v] }' "$dir/trials.tsv" | sort
    echo
    for f in "$dir"/trial-*.txt; do echo "== $(basename "$f")"; summarise_trial "$f" | grep -v '^ROW'; done
  } > "$dir/summary.txt"
  cat "$dir/summary.txt"
}
if [ "$mode" = summary ]; then summarise_all "${2:?run directory}"; exit 0; fi
case "$mode" in plan|run) ;; *) echo "usage: $0 plan|run [--clean] | summary <dir>" >&2; exit 2 ;; esac
clean=""; [ "${2:-}" = --clean ] && clean=1

# --- Read-only checks (both modes) ---------------------------------------------------------
if [ "$mode" = run ]; then
  OUT=${JOIN_GAP_OUT:-$(mktemp -d -t apelora-join-gap)}
  mkdir -p "$OUT"; log=$OUT/run.log
fi
# shellcheck disable=SC1091
source "$HOME/.config/apelora/test-cluster/env" || die "no lab env (scripts/test-cluster/up.sh)"
say "issue #51 join-gap experiment, mode $mode${OUT:+, data in $OUT}"
busy=$(pgrep -fl 'test-cluster/(demo|ui-e2e|ha-drill)\.sh' || true)
[ -z "$busy" ] || die "another lab test is running, wait for it: $busy"
members=$(echo "incus cluster list --format csv -c ns" | ask apelora-incus)
say "members: $(echo "$members" | tr '\n' ' ')"
[ "$(echo "$members" | grep -c ',ONLINE$')" -ge 4 ] && [ "$(echo "$members" | grep -vc ',ONLINE$')" -eq 0 ] \
  || die "every member must be ONLINE (none evacuated or offline)"
for m in "$CLIENT_AT" "$WB_AT" "${HOMES[@]}"; do grep -q "^$m,ONLINE$" <<<"$members" || die "$m is not an online member"; done
grep -qx "[1-9][0-9]*" <<<"$(echo "ovn-sbctl --no-leader-only --bare --columns=hostname list chassis | grep -c ." | ask "$ORCH")" \
  || die "$ORCH has no OVN southbound database to read; the trial runs there"
inventory=$(ask apelora-incus <<EOF
echo "instances \$(incus list --project $P -c n -f csv | tr '\n' ' ')"
echo "networks \$(incus network list --project $P -f csv -c n | tr '\n' ' ')"
echo "acls \$(incus network acl list --project $P -f csv -c n | tr '\n' ' ')"
echo "sets \$(incus network address-set list --project $P -f csv -c n | tr '\n' ' ')"
echo "subnets \$(incus project get $P restricted.networks.subnets)"
incus network list --all-projects -f csv -c ent | awk -F, '\$3 == "ovn" {print \$1, \$2}' | while read -r p n; do
  echo "used \$(incus network load-balancer list \$n --project \$p -f csv -c l | tr '\n' ' ')\$(incus network forward list \$n --project \$p -f csv -c l | tr '\n' ' ')"
done
EOF
)
field() { echo "$inventory" | grep "^$1 " | cut -d' ' -f2- | tr ' ' '\n' | grep . || true; }
others=$(field instances | grep -v '^x51-' | tr '\n' ' ')
[ -z "$others" ] || die "the project holds other instances ($others): another test is using the lab, wait for it"
left="$(field instances | grep '^x51-' | sed 's/^/instance /')
$(field networks | grep -x "$NET" | sed 's/^/network /')
$(field acls | grep '^x51-' | sed 's/^/acl /')
$(field sets | grep '^x51-' | sed 's/^/address-set /')"
left=$(echo "$left" | grep . || true)
cleanup_script() {   # removes every x51-* object in the project, in dependency order
  cat <<EOF
for i in \$(incus list --project $P -c n -f csv | grep '^x51-'); do incus delete --force \$i --project $P; done
if incus network show $NET --project $P >/dev/null 2>&1; then
  for l in \$(incus network load-balancer list $NET --project $P -f csv -c l); do incus network load-balancer delete $NET \$l --project $P; done
  incus network delete $NET --project $P
fi
for a in \$(incus network acl list --project $P -f csv -c n | grep '^x51-'); do incus network acl delete \$a --project $P; done
for s in \$(incus network address-set list --project $P -f csv -c n | grep '^x51-'); do incus network address-set delete \$s --project $P; done
EOF
}
if [ -n "$left" ]; then
  say "an earlier run left: $(echo "$left" | tr '\n' ';')"
  [ -n "$clean" ] || die "x51-* already exists; remove it with: $0 $mode --clean"
  cleanup_script | step apelora-incus "removing what the earlier run left"
fi
# The service address: the highest address of the project's IPv4 service range that no load
# balancer or forward uses (Apelora allocates from the bottom, so a concurrent run is unlikely
# to want it).
range=$(field subnets | tr ',' '\n' | grep -E '^incusbr0:[0-9.]+/[0-9]+$' | head -1 | cut -d: -f2)
[ -n "$range" ] || die "no IPv4 service range in the project's restricted.networks.subnets"
used=" $(field used | tr '\n' ' ') "
IFS=./ read -r o1 o2 o3 o4 len <<<"$range"
base=$(( (o1 << 24 | o2 << 16 | o3 << 8 | o4) & ~((1 << (32 - len)) - 1) & 0xffffffff ))
VIP=""
for (( k = (1 << (32 - len)) - 2; k >= 1; k-- )); do
  a=$(( base + k )); cand="$((a >> 24 & 255)).$((a >> 16 & 255)).$((a >> 8 & 255)).$((a & 255))"
  [[ $used == *" $cand "* ]] || { VIP=$cand; break; }
done
[ -n "$VIP" ] || die "no free address in $range"
say "service address $VIP (free in $range; in use:${used% })"
say "placement: $CLIENT on $CLIENT_AT (the trial runs on $ORCH), $WB on $WB_AT, $WA moves between ${HOMES[*]}"
say "variants per round: $VARIANTS; rounds: $ROUNDS"

# --- Cleanup on exit (run mode): everything x51-*, then show nothing is left -------------------
finish() {
  set +e
  [ "$mode" = run ] || return 0
  say "cleanup: removing every x51-* object"
  cleanup_script | on apelora-incus >>"$log" 2>&1
  # Never leave a member evacuated.
  if [ -n "$evacuated" ]; then
    say "restoring $evacuated"
    echo "incus cluster restore $evacuated --force" | on apelora-incus >>"$log" 2>&1
  fi
  echo "rm -rf $D" | on "$ORCH" >>"$log" 2>&1
  # Captures a failed trial left running on the members.
  for vm in $(limactl list --format '{{.Name}}' | grep -E '^apelora-incus(-[0-9]+)?$'); do
    printf '%s\n' "for f in /tmp/x51-join-gap-*.pid; do [ -f \"\$f\" ] && kill \"\$(cat \"\$f\")\" 2>/dev/null; done; rm -f /tmp/x51-join-gap-*" | on "$vm" >>"$log" 2>&1
  done
  left=$(ask apelora-incus <<EOF
echo "instances: \$(incus list --project $P -c n -f csv | grep '^x51-' | tr '\n' ' ')"
echo "networks: \$(incus network list --project $P -f csv -c n | grep -x $NET | tr '\n' ' ')"
echo "load balancers: \$(incus network load-balancer list $NET --project $P -f csv -c l 2>/dev/null | tr '\n' ' ')"
echo "acls: \$(incus network acl list --project $P -f csv -c n | grep '^x51-' | tr '\n' ' ')"
echo "address sets: \$(incus network address-set list --project $P -f csv -c n | grep '^x51-' | tr '\n' ' ')"
echo "volumes: \$(for pool in \$(incus storage list -f csv -c n); do incus storage volume list \$pool --project $P -f csv -c tn | grep x51 | sed "s|^|\$pool/|"; done | tr '\n' ' ')"
echo "members: \$(incus cluster list -f csv -c ns | tr '\n' ' ')"
EOF
)
  say "left after cleanup: $(echo "$left" | tr '\n' ';')"
  say "data: $OUT"
}
trap finish EXIT
trap 'exit 130' INT TERM

# --- Build ----------------------------------------------------------------------------------
if [ "$mode" = plan ]; then
  IPA='<A-IPv4>'; IPB='<B-IPv4>'; IPC='<client-IPv4>'; UUID_A='<A-uuid>'; UUID_B='<B-uuid>'
  LSP_A='<A-OVN-port>'; LSP_B='<B-OVN-port>'
fi
step apelora-incus "network $NET (OVN on incusbr0), address sets and ACLs as Apelora writes them" <<EOF
incus network create $NET --type=ovn network=incusbr0 --project $P
incus network address-set create x51-client --project $P
incus network address-set create x51-web --project $P
incus network acl create x51-client --project $P
incus network acl rule add x51-client egress action=allow 'destination=\$x51-web' protocol=tcp destination_port=80 state=enabled --project $P
incus network acl create x51-web --project $P
incus network acl rule add x51-web ingress action=allow 'source=\$x51-client' protocol=tcp destination_port=80 state=enabled --project $P
EOF
step apelora-incus "instances: $CLIENT (debian/13) on $CLIENT_AT, $WB on $WB_AT and $WA on ${HOMES[0]} (NGINX by digest)" <<EOF
incus query --wait -X POST '/1.0/instances?project=$P&target=$CLIENT_AT' --data '$(inst_body "$CLIENT" x51-client "$SRC_DEBIAN")' >/dev/null
incus query --wait -X POST '/1.0/instances?project=$P&target=$WB_AT' --data '$(inst_body "$WB" x51-web "$SRC_NGINX")' >/dev/null
incus query --wait -X POST '/1.0/instances?project=$P&target=${HOMES[0]}' --data '$(inst_body "$WA" x51-web "$SRC_NGINX")' >/dev/null
for i in $CLIENT $WB $WA; do
  for _ in \$(seq 1 60); do incus list "^\$i\\\$" --project $P -f csv -c 4 | grep -qE '^[0-9]+\.' && break; sleep 1; done
  echo "\$i \$(incus list "^\$i\\\$" --project $P -f csv -c sL4 | tr '\n' ' ')"
done
EOF
ipv4_of() { echo "incus list '^$1\$' --project $P -f csv -c 4 | grep -oE '^[0-9.]+' | head -1" | ask apelora-incus; }
loc_of() { echo "incus list '^$1\$' --project $P -f csv -c L" | ask apelora-incus; }
if [ "$mode" = run ]; then
  IPA=$(ipv4_of "$WA"); IPB=$(ipv4_of "$WB"); IPC=$(ipv4_of "$CLIENT")
  [ -n "$IPA" ] && [ -n "$IPB" ] && [ -n "$IPC" ] || die "an instance has no IPv4 address (A $IPA, B $IPB, client $IPC)"
  UUID_A=$(echo "incus config get $WA volatile.uuid --project $P" | ask apelora-incus)
  UUID_B=$(echo "incus config get $WB volatile.uuid --project $P" | ask apelora-incus)
fi
step apelora-incus "address sets filled, each replica serves its name, the client gets its request scripts" <<EOF
incus network address-set add x51-client $IPC --project $P
incus network address-set add x51-web $IPA $IPB --project $P
incus exec $WA --project $P -- sh -c 'echo $WA > /usr/share/nginx/html/index.html'
incus exec $WB --project $P -- sh -c 'echo $WB > /usr/share/nginx/html/index.html'
EOF
step "$ORCH" "helper scripts on $ORCH (the client's member) and in $CLIENT" <<EOF
mkdir -p $D
cat > $D/req.sh <<'REQ_EOF'
$REQ_SH
REQ_EOF
cat > $D/reach.sh <<'REQ_EOF'
$REACH_SH
REQ_EOF
cat > $D/sample.sh <<'REQ_EOF'
$SAMPLE_SH
REQ_EOF
cat > $D/sm.sh <<'REQ_EOF'
$SM_SH
REQ_EOF
incus file push $D/req.sh $CLIENT/root/x51-req.sh --project $P
incus file push $D/reach.sh $CLIENT/root/x51-reach.sh --project $P
EOF
lsp_of() { echo "ovn-nbctl --no-leader-only --bare --columns=name list logical_switch_port | grep -- '$1' | head -1" | ask "$ORCH"; }
if [ "$mode" = run ]; then
  LSP_A=$(lsp_of "$UUID_A"); LSP_B=$(lsp_of "$UUID_B")
  [ -n "$LSP_A" ] && [ -n "$LSP_B" ] || die "no OVN port found for A or B"
fi
step apelora-incus "load balancer $VIP on $NET: both replicas on port 80, health check on" <<EOF
incus query -X POST '/1.0/networks/$NET/load-balancers?project=$P' --data '$(lb_body both | jq -c --arg l "$VIP" '. + {listen_address: $l}')' >/dev/null
EOF
if [ "$mode" = run ]; then
  for w in "$LSP_A" "$LSP_B"; do say "OVN health for ${w##*instance-}: $(echo "bash $D/sm.sh $w online 60" | ask "$ORCH")"; done
  gw=$(ask "$ORCH" <<EOF
n=\$(echo $LSP_A | sed 's/-instance-.*//')
c=\$(ovn-sbctl --no-leader-only --bare --columns=chassis find port_binding logical_port=cr-\$n-lr-lrp-ext)
echo "\$n gateway \$(ovn-sbctl --no-leader-only --bare --columns=hostname list chassis \$c)"
EOF
)
  say "OVN: A $LSP_A, B $LSP_B; network $gw"
  say "A $IPA ($UUID_A), B $IPB ($UUID_B), client $IPC"
  echo "lb $(echo "incus query '$(LB_PATH)'" | ask "$ORCH" | jq -c .)" >> "$log"
  echo "ovn-nb $(echo "ovn-nbctl --no-leader-only list load_balancer; ovn-nbctl --no-leader-only list load_balancer_health_check" | ask "$ORCH" | tr '\n' ' ')" >> "$log"
fi

# --- One trial ----------------------------------------------------------------------------------
a_home=${HOMES[0]}
trial_no=0

notes=""
# A step whose output is kept with the trial's data (and shown).
noted() { local o; o=$(step "$@"); printf '%s\n' "$o"; notes="$notes$(printf '%s\n' "$o" | sed 's/^/note /')
"; }
# Packet captures on a member, started in the background before the window and collected after
# it: SYN, SYN-ACK and RST of port 80 to or from one address on every interface (the instance's
# veth, genev_sys_6081), and the Geneve tunnel on eth0, whose outer header names the member.
cap_start() {   # <vm> <name> <address>
  step "$1" "capture $2 on $1 (address $3)" <<EOF
nohup timeout 150 tcpdump -i any -nn -tt -l '(host $3 and tcp port 80 and (tcp[tcpflags] & (tcp-syn|tcp-rst) != 0)) or udp port 6081' > /tmp/x51-join-gap-$2.raw 2>/dev/null &
echo \$! > /tmp/x51-join-gap-$2.pid
EOF
}
cap_collect() {   # <vm> <name>: prints the capture's SYN/RST lines prefixed with td<name>
  printf '%s\n' "kill \$(cat /tmp/x51-join-gap-$2.pid) 2>/dev/null; sleep 0.5; grep -aE 'Flags \[[SR]' /tmp/x51-join-gap-$2.raw | sed 's/^/td$2 /'; rm -f /tmp/x51-join-gap-$2.raw /tmp/x51-join-gap-$2.pid" | on "$1" 2>/dev/null
}
trial() {
  local variant=$1 kind=${1%%:*} how=${1##*:} from to file res
  trial_no=$((trial_no + 1)); notes=""
  from=$a_home; to=$from
  if [ "$kind" = moved ] || { [ "$kind" = evac ] && [ -z "$evacuated" ]; }; then if [ "$from" = "${HOMES[0]}" ]; then to=${HOMES[1]}; else to=${HOMES[0]}; fi; fi
  [ "$kind" = evac ] && [ -n "$evacuated" ] && to=$evacuated
  file=${OUT:-/dev/null}/trial-$(printf %02d $trial_no)-$kind-$how.txt
  if [ "$mode" = plan ]; then printf '\n######## trial %d: %s (A on %s, then on %s) ########\n' "$trial_no" "$variant" "$from" "$to"
  else say "trial $trial_no: $variant, A on $from, then on $to"; fi
  local remove_toggle=""
  [ "$how" = toggle ] && remove_toggle=$(toggle_cmds without-a)
  # (1) both online (a toggle restores a check an update dropped), (2) A out, with a toggle after
  # it when the variant toggles, as the worker would.
  noted "$ORCH" "(1) both replicas online in OVN; (2) $WA out of the load balancer" <<EOF
a=\$(bash $D/sm.sh $LSP_A online 40); b=\$(bash $D/sm.sh $LSP_B online 40)
echo "before: A \$a, B \$b"
if [ "\${a%% *}" != online ] || [ "\${b%% *}" != online ]; then
  echo "restoring the health check (off and on)"
$(toggle_cmds both | sed 's/^/  /')
  echo "after restoring: A \$(bash $D/sm.sh $LSP_A online 40), B \$(bash $D/sm.sh $LSP_B online 40)"
fi
echo "ovn-nb \$(ovn-nbctl --no-leader-only --bare --columns=vips,ip_port_mappings,health_check list load_balancer | tr '\n' ' ')"
$(put_lb "$(lb_body without-a)")
$remove_toggle
echo "removed: A \$(bash $D/sm.sh $LSP_A), B \$(bash $D/sm.sh $LSP_B)"
EOF
  # (3) the move, or not; A is started inside the window.
  local start_cmd=""
  case "$kind" in
    moved) noted apelora-incus "(3) $WA: stop, incus move --target $to (started in the window)" <<EOF
s=\$(date +%s%N); incus stop $WA --project $P --timeout 10 || incus stop $WA --project $P --force; t=\$(date +%s%N); echo "stop \$(( (t - s) / 1000000 )) ms"
incus move $WA --target $to --project $P; u=\$(date +%s%N); echo "move \$(( (u - t) / 1000000 )) ms"
EOF
      start_cmd="incus start $WA --project $P; ev start-done" ;;
    restart) noted apelora-incus "(3) $WA: stop (started again on $from in the window)" <<EOF
incus stop $WA --project $P --timeout 10 || incus stop $WA --project $P --force
EOF
      start_cmd="incus start $WA --project $P; ev start-done" ;;
    same) if [ "$mode" = plan ]; then printf '\n# (3) %s stays running on %s; 15 s pass, about as long as a move takes\n' "$WA" "$from"; else sleep 15; fi ;;
    evac)
      # Incus moves A itself (stop, move, start), as in the demonstration; only when nothing but
      # x51-* runs on that member, in any project. The trap restores an evacuated member.
      local m=$from verb=evacuate
      if [ -n "$evacuated" ]; then m=$evacuated; verb=restore; fi
      if [ "$mode" = plan ]; then printf '\n# (3) %s stays running; in the window: incus cluster %s %s --force (Incus moves it to %s)\n' "$WA" "$verb" "$m" "$to"; fi
      start_cmd="o=\$(incus list --all-projects -f csv -c nL | awk -F, -v m=$m '\$2 == m && \$1 !~ /^x51-/' | tr '\\n' ' ')
if [ -n \"\$o\" ]; then ev evac-refused \$o; else incus cluster $verb $m --force >/dev/null; ev start-done; fi"
      if [ "$verb" = evacuate ]; then evacuated=$m; else evacuated=""; fi ;;
  esac
  a_home=$to
  if [ "$mode" = run ] && [ "$kind" != evac ]; then
    [ "$(loc_of "$WA")" = "$a_home" ] || die "$WA is not on $a_home"
  fi
  noted "$ORCH" "(4) B online before the window" <<EOF
echo "pre-window B \$(bash $D/sm.sh $LSP_B online 30), A \$(bash $D/sm.sh $LSP_A)"
EOF
  cap_start "$ORCH" C "$IPC"
  cap_start "$(vm_of "$a_home")" A "$IPA"
  cap_start "$(vm_of "$WB_AT")" B "$IPB"
  [ "$mode" = run ] && sleep 2
  # (5) the window: A starts (when it was stopped), gets its address, the client reaches it,
  # and it is added at once, as the worker does; (6) requests and samples all along.
  local add_cmds stage_cmds=""
  add_cmds="ev add-start
$(put_lb "$(lb_body both)")
ev add-done"
  if [ "$how" = toggle ]; then
    add_cmds="$add_cmds
$(toggle_cmds both | sed -n 1p)
ev state-read
$(toggle_cmds both | sed -n 2p)
ev hc-off-done
$(toggle_cmds both | sed -n 3p)
ev hc-on-done"
  fi
  if [ "$how" = wait ]; then
    stage_cmds="$(put_lb "$(lb_body staged)")
ev staged
ev staged-online \$(bash $D/sm.sh $LSP_A online 40)"
  fi
  res=$(step "$ORCH" "(5)+(6) window: requests every 0.25 s and samples every 1 s for 50 s; $WA ${start_cmd:+started, }checked from the client, added back ($how)" <<EOF
rm -f $D/req.out $D/smp.out
bash $D/sample.sh $VIP $LSP_A $LSP_B $IPA $IPB 50 > $D/smp.out 2>&1 &
sp=\$!
incus exec $CLIENT --project $P -- bash /root/x51-req.sh $VIP 200 > $D/req.out 2>&1 &
rp=\$!
ev() { echo "ev \$(date +%s.%N) \$*"; }
sleep 2
ev window-start
$start_cmd
ip=""; for _ in \$(seq 1 300); do ip=\$(incus list "^$WA\\\$" --project $P -f csv -c 4 | grep -oE '^[0-9.]+' | head -1); [ -n "\$ip" ] && break; sleep 0.1; done
ev ipv4 \$ip
if [ "\$ip" != "$IPA" ]; then
  ev address-changed \$ip
else
  n=0; s=\$(date +%s)
  until incus exec $CLIENT --project $P -- bash /root/x51-reach.sh $IPA 80; do n=\$((n + 1)); [ \$(( \$(date +%s) - s )) -ge 30 ] && break; sleep 0.2; done
  ev reach-ok \$n
$stage_cmds
$add_cmds
fi
wait \$rp; wait \$sp
echo "note after: ovn-nb \$(ovn-nbctl --no-leader-only --bare --columns=vips,ip_port_mappings,health_check list load_balancer | tr '\n' ' ')"
cat $D/req.out $D/smp.out
EOF
)
  if [ "$mode" = plan ]; then
    printf '%s\n' "$res"
    printf '\n# then on each of the three members: kill the capture, keep its SYN/RST lines, remove its files\n%s\n' \
      "kill \$(cat /tmp/x51-join-gap-A.pid); grep -aE 'Flags \[[SR]' /tmp/x51-join-gap-A.raw; rm -f /tmp/x51-join-gap-A.raw /tmp/x51-join-gap-A.pid"
    return 0
  fi
  {
    echo "meta trial $trial_no"; echo "meta variant $variant"; echo "meta from $from"; echo "meta to $a_home"
    echo "meta client $IPC"; echo "meta ipa $IPA"; echo "meta ipb $IPB"; echo "meta vip $VIP"; echo "meta lsp_a $LSP_A"
    printf '%s' "$notes"
    printf '%s\n' "$res"
    cap_collect "$ORCH" C; cap_collect "$(vm_of "$a_home")" A; cap_collect "$(vm_of "$WB_AT")" B
  } > "$file"
  if [ "$kind" = evac ]; then
    local now; now=$(loc_of "$WA")
    if [ "$now" != "$a_home" ]; then say "$WA is on $now, not $a_home"; a_home=$now; fi
    if grep -q '^ev [0-9.]* evac-refused' "$file"; then evacuated=""; die "another project's instance runs on the member: not evacuated ($(grep evac-refused "$file"))"; fi
  fi
  if grep -q '^ev [0-9.]* address-changed' "$file"; then
    local ip; ip=$(ipv4_of "$WA")
    say "$WA changed address: $IPA → $ip; this trial has no add; address set and bodies updated"
    echo "incus network address-set remove x51-web $IPA --project $P; incus network address-set add x51-web $ip --project $P" | on apelora-incus >>"$log" 2>&1
    IPA=$ip
  fi
  summarise_trial "$file" | grep '^ROW' | cut -f2- | tee -a "$log"
}

[ "$mode" = plan ] && printf '\n######## trials: %s rounds of: %s (A alternates %s) ########\n' "$ROUNDS" "$VARIANTS" "${HOMES[*]}"
for _ in $(seq 1 "$ROUNDS"); do
  for v in $VARIANTS; do
    trial "$v"
  done
  [ "$mode" = plan ] && break   # one round shows every command; the others repeat it
done
if [ "$mode" = plan ]; then
  printf '\n# at exit (also on failure or Ctrl-C), on apelora-incus and %s:\n%s\nrm -rf %s\n# and a member an evac trial left evacuated: incus cluster restore <member> --force\n' "$ORCH" "$(cleanup_script)" "$D"
  say "plan only: nothing was changed"
  exit 0
fi
say "trials done; summary:"
summarise_all "$OUT" | tee -a "$log"
