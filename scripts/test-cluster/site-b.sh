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

if [ -z "$apply" ]; then
  echo "dry run (add --apply to do it):"
  case "$state" in
    "") echo "  create the Lima VM $VM from incus-vm.yaml with 4 CPUs, 4 GiB, a 30 GiB disk and only a vzNAT network; install Incus (stable channel)" ;;
    Running) echo "  $VM is running" ;;
    *) echo "  start the Lima VM $VM (now: $state)" ;;
  esac
  echo "  initialise Incus as a standalone server (not a cluster) unless it is already listening"
  echo "  create the restricted project $PROJECT with a default profile (pool local, bridge incusbr0)"
  echo "  trust a new client certificate restricted to $PROJECT; write $DIR/{client.crt,client.key,server.crt,env}"
  exit 0
fi

vm() { limactl shell --workdir / "$VM" "$@"; }
incus() { vm sudo incus "$@"; }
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
addr=$(vm ip -4 -o addr show dev lima0 | awk '{print $4}' | cut -d/ -f1 | head -1)
[ -n "$addr" ] || { echo "no vzNAT address on $VM" >&2; exit 1; }

if [ -z "$(incus config get core.https_address)" ]; then
  echo "initialising Incus on $VM as a standalone server (API on $addr)"
  vm sudo incus admin init --preseed <<EOF
config:
  core.https_address: "[::]:8443"
storage_pools:
  - name: local
    driver: btrfs
    config:
      size: 20GiB
networks:
  - name: incusbr0
    type: bridge
    config:
      ipv4.address: auto
      ipv6.address: none
profiles:
  - name: default
    devices:
      root: {type: disk, path: /, pool: local}
      eth0: {type: nic, name: eth0, network: incusbr0}
EOF
fi

if ! incus project show "$PROJECT" >/dev/null 2>&1; then
  incus project create "$PROJECT" -c restricted=true -c features.images=false -c features.profiles=true
fi
devices=$(incus profile device list default --project "$PROJECT")
grep -qx root <<<"$devices" || incus profile device add default root disk path=/ pool=local --project "$PROJECT"
grep -qx eth0 <<<"$devices" || incus profile device add default eth0 nic name=eth0 network=incusbr0 --project "$PROJECT"

umask 077
mkdir -p "$DIR"
chmod 700 "$DIR"
fingerprint_of() { openssl x509 -in "$1" -noout -fingerprint -sha256 | cut -d= -f2 | tr -d : | tr 'A-F' 'a-f'; }
crt=$DIR/client.crt
key=$DIR/client.key
if [ ! -s "$crt" ] || [ ! -s "$key" ]; then
  openssl ecparam -name secp384r1 -genkey -noout | openssl pkcs8 -topk8 -nocrypt -out "$key"
  openssl req -new -x509 -key "$key" -subj "/CN=apelora-site-b" -days 90 -out "$crt" \
    -config <(printf '[req]\ndistinguished_name=dn\nx509_extensions=v3\n[dn]\n[v3]\nbasicConstraints=critical,CA:FALSE\nkeyUsage=critical,digitalSignature\nextendedKeyUsage=clientAuth\n')
fi
fp=$(fingerprint_of "$crt")
if ! grep -q "^${fp:0:12}" <<<"$(incus config trust list --format csv --columns f)"; then
  limactl copy "$crt" "$VM:/tmp/apelora-site-b.crt"
  incus config trust add-certificate /tmp/apelora-site-b.crt --name apelora-site-b --restricted --projects "$PROJECT"
  vm sudo rm -f /tmp/apelora-site-b.crt
fi
# A standalone server presents its own certificate, which names the VM's host name.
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
