#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# A second, standalone Incus in its own Lima VM, to register as another sector and deploy into
# (ADR 0018). Separate from the test cluster: it never joins it, and up.sh, add-member.sh and
# down.sh never touch it. See "A second sector" in docs/development/TEST-CLUSTER.md.
#
#   site-b.sh up   [--apply]            create or start the VM, configure Incus, write credentials
#   site-b.sh down [--apply] [--delete] stop the VM (kept); --delete removes it and its credentials
#
# Without --apply nothing is changed: the steps are printed. The VM has one network, vzNAT, so
# the host reaches its Incus API and the test cluster's user-v2 network and its leases are left
# alone. Credentials stay outside the repository, in $APELORA_TEST_DIR/site-b (default
# ~/.config/apelora/test-cluster/site-b, mode 0700): one client identity, restricted to the
# deploy project, as the sector's administrator would issue to the control plane.
set -euo pipefail

VM=${APELORA_SITE_B_VM:-apelora-site-b}
DIR=${APELORA_TEST_DIR:-$HOME/.config/apelora/test-cluster}/site-b
PROJECT=${APELORA_TEST_PROJECT:-apelora}
CREDENTIALS=SITE_B
here=$(cd "$(dirname "$0")" && pwd)

usage() { echo "usage: $0 up|down [--apply] [--delete]" >&2; exit 2; }
cmd=${1:-}
[ -n "$cmd" ] || usage
shift
apply=
delete=
for a in "$@"; do
  case $a in
    --apply) apply=1 ;;
    --delete) delete=1 ;;
    *) usage ;;
  esac
done
# The test cluster's VMs are apelora-incus and apelora-incus-N: refuse a name down.sh would match.
if [[ $VM =~ ^apelora-incus(-[0-9]+)?$ ]]; then
  echo "$VM is a test cluster VM; choose another APELORA_SITE_B_VM" >&2
  exit 1
fi

command -v limactl >/dev/null || { echo "missing: limactl (brew install lima)" >&2; exit 1; }
state=$(limactl list --format '{{.Status}}' "$VM" 2>/dev/null || true)

if [ "$cmd" = down ]; then
  if [ -z "$apply" ]; then
    echo "dry run (add --apply to do it):"
    [ -n "$state" ] && echo "  stop the Lima VM $VM (now: $state)" || echo "  no VM named $VM"
    [ -n "$delete" ] && echo "  delete the VM $VM and the credentials in $DIR"
    exit 0
  fi
  if [ -n "$delete" ]; then
    [ -n "$state" ] && limactl delete --force "$VM"
    rm -f "$DIR"/client.crt "$DIR"/client.key "$DIR"/server.crt "$DIR"/env
    rmdir "$DIR" 2>/dev/null || true
    echo "removed $VM and its credentials"
  elif [ "$state" = Running ]; then
    limactl stop "$VM"
  else
    echo "$VM is not running (${state:-absent})"
  fi
  exit 0
fi
[ "$cmd" = up ] || usage
command -v openssl >/dev/null || { echo "missing: openssl" >&2; exit 1; }

# `up` can be run again at any time: every step first reads what is there and changes only what
# is missing or different. In a dry run on a running VM the same reads happen and each step says
# whether it is in place or what it would run; nothing is changed.
# Every call gets </dev/null: limactl shell then opens no terminal, and incus neither waits on
# standard input nor formats its output for a screen.
vm() { limactl shell --workdir / "$VM" "$@" </dev/null; }
incus() { vm sudo incus "$@"; }
change() {
  if [ -n "$apply" ]; then
    "$@"
  else
    printf '  would run:'
    printf ' %q' "$@"
    echo
  fi
}
in_place() { echo "  in place: $*"; }
# ensure_value <what> <current> <wanted> <command…>: runs the command when current is not wanted.
ensure_value() {
  local what=$1 current=$2 wanted=$3
  shift 3
  if [ "$current" = "$wanted" ]; then in_place "$what = $wanted"; else change "$@"; fi
}
# ensure_device <project> <device> <type> <key=value…>: adds the device to the project's default
# profile, or sets each key that differs on a device already there.
ensure_device() {
  local project=$1 name=$2 type=$3 kv
  shift 3
  if grep -qx "$name" <<<"$(incus profile device list default --project "$project" --format csv --columns n 2>/dev/null)"; then
    for kv in "$@"; do
      ensure_value "device $name ${kv%%=*} (project $project)" \
        "$(incus profile device get default "$name" "${kv%%=*}" --project "$project")" "${kv#*=}" \
        incus profile device set default "$name" "$kv" --project "$project"
    done
  else
    change incus profile device add default "$name" "$type" "$@" --project "$project"
  fi
}

if [ -z "$apply" ]; then
  echo "dry run (add --apply to do it):"
  if [ "$state" != Running ]; then
    case "$state" in
      "") echo "  create the Lima VM $VM from incus-vm.yaml with 4 CPUs, 4 GiB, a 30 GiB disk and only a vzNAT network; install Incus (stable channel)" ;;
      *) echo "  start the Lima VM $VM (now: $state)" ;;
    esac
    echo "  then check each of these and do only what is missing (run the dry run on the running VM to see which):"
    echo "  Incus listening on [::]:8443; storage pool local (btrfs, 20 GiB); bridge incusbr0 without IPv6"
    echo "  devices root (pool local) and eth0 (incusbr0) on the default profile of the projects default and $PROJECT"
    echo "  the restricted project $PROJECT; a client certificate restricted to it, trusted by Incus"
    echo "  $DIR/{client.crt,client.key,server.crt,env}"
    exit 0
  fi
  echo "  $VM is running"
else
  case "$state" in
    "")
      limactl create --tty=false --name "$VM" \
        --set '.cpus = 4 | .memory = "4GiB" | .disk = "30GiB" | .nestedVirtualization = false | .networks = [{"vzNAT": true}]' \
        "$here/incus-vm.yaml"
      limactl start --tty=false "$VM"
      ;;
    Running) ;;
    *) limactl start --tty=false "$VM" ;;
  esac
fi
addr=$(vm ip -4 -o addr show dev lima0 | awk '{print $4}' | cut -d/ -f1 | head -1)
[ -n "$addr" ] || { echo "no vzNAT address on $VM" >&2; exit 1; }

# A standalone server (not a cluster): its API, one storage pool and one bridge. An address set
# to something else is left as it is.
https=$(incus config get core.https_address)
if [ -n "$https" ]; then in_place "Incus listening on $https"; else change incus config set core.https_address '[::]:8443'; fi
if incus storage show local >/dev/null 2>&1; then
  in_place "storage pool local"
else
  change incus storage create local btrfs size=20GiB
fi
if incus network show incusbr0 >/dev/null 2>&1; then
  ensure_value "network incusbr0 ipv6.address" "$(incus network get incusbr0 ipv6.address)" none \
    incus network set incusbr0 ipv6.address=none
else
  change incus network create incusbr0 ipv4.address=auto ipv6.address=none
fi
ensure_device default root disk path=/ pool=local
ensure_device default eth0 nic name=eth0 network=incusbr0

if incus project show "$PROJECT" >/dev/null 2>&1; then
  for kv in restricted=true features.images=false features.profiles=true; do
    ensure_value "project $PROJECT ${kv%%=*}" "$(incus project get "$PROJECT" "${kv%%=*}")" "${kv#*=}" \
      incus project set "$PROJECT" "$kv"
  done
else
  change incus project create "$PROJECT" -c restricted=true -c features.images=false -c features.profiles=true
fi
ensure_device "$PROJECT" root disk path=/ pool=local
ensure_device "$PROJECT" eth0 nic name=eth0 network=incusbr0

fingerprint_of() { openssl x509 -in "$1" -noout -fingerprint -sha256 | cut -d= -f2 | tr -d : | tr 'A-F' 'a-f'; }
crt=$DIR/client.crt
key=$DIR/client.key
if [ -s "$crt" ] && [ -s "$key" ]; then
  in_place "client certificate $crt"
elif [ -n "$apply" ]; then
  umask 077
  mkdir -p "$DIR"
  chmod 700 "$DIR"
  openssl ecparam -name secp384r1 -genkey -noout | openssl pkcs8 -topk8 -nocrypt -out "$key"
  openssl req -new -x509 -key "$key" -subj "/CN=apelora-site-b" -days 90 -out "$crt" \
    -config <(printf '[req]\ndistinguished_name=dn\nx509_extensions=v3\n[dn]\n[v3]\nbasicConstraints=critical,CA:FALSE\nkeyUsage=critical,digitalSignature\nextendedKeyUsage=clientAuth\n')
else
  echo "  would create a client certificate and key in $DIR"
fi
if [ -s "$crt" ] && grep -q "^$(fingerprint_of "$crt" | cut -c1-12)" <<<"$(incus config trust list --format csv --columns f)"; then
  in_place "client certificate trusted"
elif [ -n "$apply" ]; then
  limactl copy "$crt" "$VM:/tmp/apelora-site-b.crt"
  incus config trust add-certificate /tmp/apelora-site-b.crt --name apelora-site-b --restricted --projects "$PROJECT"
  vm sudo rm -f /tmp/apelora-site-b.crt
else
  echo "  would trust the client certificate, restricted to $PROJECT"
fi

if [ -z "$apply" ]; then
  echo "  would write $DIR/server.crt (from /var/lib/incus/server.crt) and $DIR/env"
  exit 0
fi
# A standalone server presents its own certificate, which names the VM's host name.
umask 077
vm sudo cat /var/lib/incus/server.crt >"$DIR/server.crt"
tls_name=$(openssl x509 -in "$DIR/server.crt" -noout -text | grep -o 'DNS:[^,]*' | head -1 | cut -d: -f2)
[ -n "$tls_name" ] || { echo "the server certificate names no host" >&2; exit 1; }

{
  echo "# Second sector ($VM, standalone Incus). Source this file next to the test cluster's env; never commit it."
  echo "# Register it as a sector with the URL below and the credentials name $CREDENTIALS."
  printf 'export APELORA_SITE_B_URL=%q\n' "https://$addr:8443"
  printf 'export APELORA_SECTOR_%s_CLIENT_CERT=%q\n' "$CREDENTIALS" "$crt"
  printf 'export APELORA_SECTOR_%s_CLIENT_KEY=%q\n' "$CREDENTIALS" "$key"
  printf 'export APELORA_SECTOR_%s_SERVER_CERT=%q\n' "$CREDENTIALS" "$DIR/server.crt"
  printf 'export APELORA_SECTOR_%s_TLS_SERVER_NAME=%q\n' "$CREDENTIALS" "$tls_name"
} >"$DIR/env"

echo "Incus $(incus version | awk '/Server version/ {print $3}') on $VM at https://$addr:8443"
echo "credentials: $DIR (source $DIR/env)"
