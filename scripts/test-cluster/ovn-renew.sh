#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# Replaces every OVN certificate of the disposable lab, its authority included, while the
# applications keep running. Dry-run unless APPLY=1. See docs/guides/ovn-networking.md, "Replace
# the certificates", which describes the same steps for real servers.
#
# Three steps, so that both sides of every connection always trust each other: trust the old and
# the new authority, install the new certificates, trust the new authority alone. The OVN programs
# read changed files by themselves. Then the open connections are closed, one server at a time, to
# see that each comes back, and Incus is restarted, one server at a time: until then it goes on
# trying the old certificates, hundreds of times a second. Instances run on through that. A step
# that fails is taken back; FAIL_AFTER=2 (or 1, 3) acts as if the step after that one had failed,
# to rehearse it.
set -euo pipefail

APPLY=${APPLY:-0}
FAIL_AFTER=${FAIL_AFTER:-0}
VM=${APELORA_TEST_VM:-apelora-incus}
DIR=${APELORA_TEST_DIR:-$HOME/.config/apelora/test-cluster}
OLD="$DIR/ovn-pki"
PKI="$DIR/ovn-pki.new"
REMOTE=/etc/ovn/apelora

members=$(limactl list --format '{{.Name}}' | grep -E "^${VM}(-[0-9]+)?$" | sort)
[ -n "$members" ] || { echo "no test cluster VMs; run up.sh first" >&2; exit 1; }
[ -s "$OLD/ca.crt" ] || { echo "no OVN certificates in $OLD; run ovn-ha.sh first" >&2; exit 1; }
[ ! -e "$PKI" ] || { echo "$PKI is left from an earlier run; look at it and delete it first" >&2; exit 1; }
all=()
while IFS= read -r m; do all+=("$m"); done <<<"$members"

sh_in() { local v=$1; shift; limactl shell --workdir / "$v" "$@"; }
eth0() { sh_in "$1" ip -4 -o addr show dev eth0 </dev/null | awk '{print $4}' | cut -d/ -f1 | head -1; }
# put <vm> <local file> <mode> <path>: through standard input, so nothing is left in /tmp.
# shellcheck disable=SC2016 # expanded by the shell on the server, here and below
put() { sh_in "$1" sudo sh -c 'umask 077; cat >"$2.part" && chmod "$1" "$2.part" && mv "$2.part" "$2"' put "$3" "$4" <"$2"; }
# shellcheck disable=SC2016
incus_set() { # incus_set <setting>=<local file>...
  local a
  for a in "$@"; do put "${all[0]}" "${a#*=}" 0600 "/run/apelora-ovn-${a%%=*}" || return 1; done
  sh_in "${all[0]}" sudo sh -c 'set -e; for k in "$@"; do set -- "$@" "network.ovn.$k=$(cat /run/apelora-ovn-$k)"; shift; done
    rm -f /run/apelora-ovn-*; incus config set "$@"' incus_set "${@%%=*}" </dev/null
}

# trust <file with one or more authorities>: every server, then Incus.
trust() {
  local v
  for v in "${all[@]}"; do put "$v" "$1" 0644 "$REMOTE/ca.crt" || return 1; done
  incus_set ca_cert="$1"
}

# present <directory>: every server's key and certificate, then Incus's.
# OVN loads the two only when it finds both changed at the same look. Moved one after the other,
# the key can be seen alone, and the pair is then ignored: they get their time together, and a
# database is asked what it presents.
present() {
  local v
  for v in "${all[@]}"; do
    put "$v" "$1/$v.key" 0600 "$REMOTE/key.key.next" && put "$v" "$1/$v.crt" 0644 "$REMOTE/cert.crt.next" || return 1
    # shellcheck disable=SC2016
    sh_in "$v" sudo sh -c 'cd "$1"; mv key.key.next key.key; mv cert.crt.next cert.crt
      want=$(openssl x509 -in cert.crt -noout -fingerprint -sha256)
      for _ in 1 2 3 4 5; do
        touch key.key cert.crt; sleep 2; wrong=
        for port in 6641 6642; do
          ss -Hltn "sport = :$port" | grep -q . || continue
          got=$(openssl s_client -connect "127.0.0.1:$port" -cert cert.crt -key key.key </dev/null 2>/dev/null | openssl x509 -noout -fingerprint -sha256 2>/dev/null)
          [ "$got" = "$want" ] || wrong="$wrong $port"
        done
        [ -n "$wrong" ] || exit 0
      done
      echo "the database on port$wrong does not present the new certificate" >&2; exit 1' present "$REMOTE" </dev/null ||
      { echo "$v failed" >&2; return 1; }
  done
  incus_set client_cert="$1/incus.crt" client_key="$1/incus.key"
}

# Every server opens new connections to every database with the files it has now: connections made
# before a change stay open and would hide a mistake. Incus checks its own when its settings
# change: `incus config set` fails when Incus cannot connect.
healthy() {
  local v
  for v in "${all[@]}"; do
    # shellcheck disable=SC2016
    sh_in "$v" sudo sh -c 'cd "$1"
      for db in $(ovs-vsctl get open_vswitch . external_ids:ovn-remote | tr -d "\"" | tr , " "); do
        ok=
        for _ in 1 2 3 4 5; do
          ovn-sbctl --no-leader-only --timeout=5 --db="$db" -p key.key -c cert.crt -C ca.crt get SB_Global . nb_cfg >/dev/null 2>&1 && ok=1 && break
          sleep 2
        done
        [ "$ok" ] || { echo "no connection to $db" >&2; exit 1; }
      done
      for _ in $(seq 15); do
        [ "$(ovn-appctl -t ovn-controller connection-status)" = connected ] && exit 0
        sleep 2
      done
      echo "the OVN controller is not connected" >&2; exit 1' healthy "$REMOTE" </dev/null ||
      { echo "$v failed" >&2; return 1; }
  done
}

# Closes this server's open OVN connections (databases, controller, translator, Incus).
reconnect() { sh_in "$1" sudo ss -K '( dport = :6641 or dport = :6642 or dport = :6643 or dport = :6644 )' </dev/null >/dev/null; }

# Connections that the databases refused in five seconds, on all servers together.
refused() {
  local v n=0
  for v in "${all[@]}"; do
    # shellcheck disable=SC2016
    n=$((n + $(sh_in "$v" sudo sh -c 'f=/var/log/ovn/ovsdb-server-nb.log; [ -f $f ] || { echo 0; exit; }
      timeout 5 tail -n 0 -f $f | grep -ac "Protocol error" || true' </dev/null)))
  done
  echo "$n"
}

# Incus keeps a client for each set of OVN settings it has had, and one that is refused tries
# again without a pause until Incus is restarted.
restart_incus() {
  local v
  for v in "${all[@]}"; do
    # shellcheck disable=SC2016
    sh_in "$v" sudo sh -c 'systemctl restart incus.service
      for _ in $(seq 60); do
        [ "$(incus cluster list -f csv 2>/dev/null | grep -c ,ONLINE,)" = "$1" ] && exit 0
        sleep 1
      done
      echo "not every server is online a minute after the restart of Incus" >&2; exit 1' restart_incus "${#all[@]}" </dev/null ||
      { echo "$v failed" >&2; return 1; }
  done
}

rehearse() { [ "$FAIL_AFTER" != "$1" ] || { echo "A rehearsed failure after step $1" >&2; return 1; }; }

take_back() {
  echo "Taking it back: the old certificates and the old authority" >&2
  if trust "$PKI/both.crt" && present "$OLD" && trust "$OLD/ca.crt" && healthy && restart_incus; then
    rm -rf "$PKI"
    echo "The old certificates are in use again." >&2
  else
    echo "That failed too. Old files: $OLD, new files: $PKI" >&2
  fi
  exit 1
}

echo "Servers: ${all[*]}. In use now: $(openssl x509 -in "$OLD/incus.crt" -noout -enddate)"
if [ "$APPLY" != 1 ]; then
  echo "Dry-run. APPLY=1 would: issue a new authority and certificates in $PKI; trust both authorities"
  echo "on every server and in Incus; install the new certificates; trust only the new authority;"
  echo "close the open connections, one server at a time, and check that they come back; restart"
  echo "Incus, one server at a time."
  exit 0
fi

# shellcheck source=scripts/test-cluster/ovn-pki.sh
. "$(dirname "$0")/ovn-pki.sh"
healthy || { echo "nothing was changed" >&2; exit 1; }
issue_all "${all[@]}" 2>/dev/null
cat "$OLD/ca.crt" "$PKI/ca.crt" >"$PKI/both.crt"

echo "1. Trust the old and the new authority"
{ trust "$PKI/both.crt" && healthy && rehearse 1; } || take_back
echo "2. Install the new certificates"
{ present "$PKI" && healthy && rehearse 2; } || take_back
echo "3. Trust the new authority alone"
{ trust "$PKI/ca.crt" && healthy && rehearse 3; } || take_back
echo "4. Close the open connections, one server at a time"
for v in "${all[@]}"; do { reconnect "$v" && sleep 3 && healthy; } || take_back; done

rm -f "$PKI/both.crt"
kept="$OLD.replaced-$(date +%Y%m%d-%H%M%S)"
mv "$OLD" "$kept"
mv "$PKI" "$OLD"
echo "5. Restart Incus, one server at a time (connections refused in 5 s before it: $(refused))"
restart_incus || { echo "The new certificates are in use. Restart Incus on the servers that are left by hand." >&2; exit 1; }
left=$(refused)
[ "$left" = 0 ] || { echo "$left connections were still refused in 5 s: something uses the old certificates" >&2; exit 1; }
echo "Done: $(openssl x509 -in "$OLD/incus.crt" -noout -enddate). The old files are in $kept; delete them once everything works."
