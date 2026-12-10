#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# A separate two-member Incus cluster whose members have different processor architectures: one
# arm64 VM (Apple Virtualization) and one x86-64 VM (QEMU, emulated on an Apple Silicon Mac, so
# slow). For trying placement, moves, the capacity check and the release archives on a mixed
# cluster (issue #15). It never joins the test cluster, and up.sh, add-member.sh and down.sh never
# touch it. See "A cluster with two architectures" in docs/development/TEST-CLUSTER.md.
#
#   mixed-arch.sh up   [--apply]            create or start both VMs; make the arm64 one a one-member
#                                           cluster; write credentials
#   mixed-arch.sh join [--apply]            enrol the x86-64 VM with the join token on standard input
#                                           (scripts/enrol/enrol-member.sh; held until admitted)
#   mixed-arch.sh down [--apply] [--delete] stop both VMs (kept); --delete removes them and the
#                                           credentials
#
# Without --apply nothing is changed: the steps are printed. Both VMs sit on their own Lima
# user-v2 network (apelora-mix, 192.168.107.0/24, added to Lima's networks.yaml if missing) for
# member-to-member traffic, so the test cluster's user-v2 network and its leases are left alone.
# The arm64 VM is on it as `lima: apelora-mix` (eth0) and has a vzNAT address (lima0) the
# workstation reaches its Incus API on. The emulated VM boots too slowly for Lima's two-minute
# wait for a user-v2 address (it failed with "failed to configure usernet driver ... context
# deadline exceeded"), so it keeps QEMU's own network (eth0) for SSH and joins apelora-mix as a
# plain socket (lima0); that socket exists only while the arm64 VM runs, so the arm64 VM is
# started first. QEMU has no vzNAT: the x86-64 member is reached through the cluster only.
# Credentials stay outside the
# repository, in $APELORA_TEST_DIR/mixed-arch (default ~/.config/apelora/test-cluster/mixed-arch,
# mode 0700): a client identity restricted to the deploy project and an unrestricted admin one.
# Needs: brew install lima lima-additional-guestagents qemu
set -euo pipefail

ARM=${APELORA_MIX_ARM_VM:-apelora-mix-arm}
X86=${APELORA_MIX_X86_VM:-apelora-mix-x86}
ARM_MEMBER=mix-arm
X86_MEMBER=mix-x86
NET=apelora-mix
NET_GATEWAY=192.168.107.1
DIR=${APELORA_TEST_DIR:-$HOME/.config/apelora/test-cluster}/mixed-arch
PROJECT=${APELORA_TEST_PROJECT:-apelora}
NETWORKS=${LIMA_HOME:-$HOME/.lima}/_config/networks.yaml
here=$(cd "$(dirname "$0")" && pwd)

usage() { echo "usage: $0 up|join|down [--apply] [--delete]" >&2; exit 2; }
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
# Refuse names the test cluster, site-b or MAAS scripts own.
for v in "$ARM" "$X86"; do
  if [[ $v =~ ^apelora-(incus(-[0-9]+)?|san|site-b|maas)$ ]]; then
    echo "$v belongs to another lab; choose other APELORA_MIX_*_VM names" >&2
    exit 1
  fi
done

command -v limactl >/dev/null || { echo "missing: limactl (brew install lima)" >&2; exit 1; }
state_of() { limactl list --format '{{.Status}}' "$1" 2>/dev/null || true; }
arm_state=$(state_of "$ARM")
x86_state=$(state_of "$X86")
vm() { local v=$1; shift; limactl shell --workdir / "$v" "$@" </dev/null; }
ipv4() { vm "$1" ip -4 -o addr show dev "$2" | awk '{print $4}' | cut -d/ -f1 | head -1; }

if [ "$cmd" = down ]; then
  if [ -z "$apply" ]; then
    echo "dry run (add --apply to do it):"
    for v in "$ARM" "$X86"; do
      s=$(state_of "$v")
      [ -n "$s" ] && echo "  stop the Lima VM $v (now: $s)" || echo "  no VM named $v"
    done
    [ -n "$delete" ] && echo "  delete both VMs and the credentials in $DIR (the $NET network stays in networks.yaml)"
    exit 0
  fi
  for v in "$X86" "$ARM"; do
    s=$(state_of "$v")
    if [ -n "$delete" ]; then
      [ -n "$s" ] && limactl delete --force "$v"
    elif [ "$s" = Running ]; then
      limactl stop "$v"
    else
      echo "$v is not running (${s:-absent})"
    fi
  done
  if [ -n "$delete" ]; then
    rm -f "$DIR"/client.crt "$DIR"/client.key "$DIR"/admin.crt "$DIR"/admin.key "$DIR"/server.crt "$DIR"/env
    rmdir "$DIR" 2>/dev/null || true
    echo "removed $ARM, $X86 and their credentials"
  fi
  exit 0
fi

if [ "$cmd" = join ]; then
  if [ -z "$apply" ]; then
    echo "dry run (add --apply to do it):"
    echo "  read a join token for $X86_MEMBER on standard input"
    echo "  run scripts/enrol/enrol-member.sh on $X86 (address on lima0, pool local of 20GiB); the member is held until admitted"
    exit 0
  fi
  IFS= read -r token || true
  [[ $token =~ ^[A-Za-z0-9+/=]{20,}$ ]] || { echo "expected a join token on standard input" >&2; exit 1; }
  [ "$x86_state" = Running ] || { echo "$X86 is not running (${x86_state:-absent}); run '$0 up --apply' first" >&2; exit 1; }
  vm "$X86" sudo cloud-init status --wait >/dev/null 2>&1 || true
  vm "$X86" sudo incus version >/dev/null 2>&1 || { echo "Incus is not installed on $X86" >&2; exit 1; }
  if vm "$X86" sudo incus cluster list >/dev/null 2>&1; then
    echo "$X86_MEMBER is already a cluster member"
    exit 0
  fi
  # lima0: the apelora-mix socket (eth0 is QEMU's own network, which the arm64 VM cannot reach).
  addr=$(ipv4 "$X86" lima0)
  [ -n "$addr" ] || { echo "$X86 has no address on lima0" >&2; exit 1; }
  limactl copy "$here/../enrol/enrol-member.sh" "$X86:/tmp/apelora-enrol-member.sh"
  printf '%s\n' "$token" | limactl shell --workdir / "$X86" sudo bash /tmp/apelora-enrol-member.sh \
    --name "$X86_MEMBER" --address "$addr" --pool-size 20GiB
  unset token
  vm "$X86" rm -f /tmp/apelora-enrol-member.sh
  vm "$ARM" sudo incus cluster list -c nusr
  exit 0
fi

[ "$cmd" = up ] || usage
command -v openssl >/dev/null || { echo "missing: openssl" >&2; exit 1; }
command -v qemu-system-x86_64 >/dev/null || { echo "missing: qemu-system-x86_64 (brew install qemu)" >&2; exit 1; }
agents=$(dirname "$(dirname "$(command -v limactl)")")/share/lima
[ -e "$agents/lima-guestagent.Linux-x86_64.gz" ] || { echo "missing: Lima's x86-64 guest agent (brew install lima-additional-guestagents)" >&2; exit 1; }

if [ -z "$apply" ]; then
  echo "dry run (add --apply to do it):"
  grep -q "^  $NET:" "$NETWORKS" 2>/dev/null || echo "  add the user-v2 network $NET ($NET_GATEWAY/24) to $NETWORKS"
  for pair in "$ARM:$arm_state:vz, aarch64, nested virtualisation, vzNAT and $NET" "$X86:$x86_state:qemu, x86_64 emulated, QEMU's network and $NET as a socket; after $ARM"; do
    v=${pair%%:*}; rest=${pair#*:}; s=${rest%%:*}; what=${rest#*:}
    case "$s" in
      "") echo "  create the Lima VM $v from incus-vm.yaml ($what; 4 CPUs, 6 GiB, 30 GiB disk); install Incus (stable channel)" ;;
      Running) echo "  $v is running" ;;
      *) echo "  start the Lima VM $v (now: $s)" ;;
    esac
  done
  echo "  initialise Incus on $ARM as the one-member cluster $ARM_MEMBER unless it is already clustered"
  echo "  create the restricted project $PROJECT (default profile: pool local, bridge incusbr0; member targeting allowed)"
  echo "  trust a client certificate restricted to $PROJECT and an admin certificate; write $DIR/{client,admin}.{crt,key}, server.crt and env"
  echo "then: register and approve $X86_MEMBER in Apelora and pipe the token into '$0 join --apply'"
  exit 0
fi

if ! grep -q "^  $NET:" "$NETWORKS"; then
  # Other labs add networks to the same file: refuse a gateway another network already has.
  ! grep -q "gateway: $NET_GATEWAY\$" "$NETWORKS" ||
    { echo "$NETWORKS already has a network with gateway $NET_GATEWAY" >&2; exit 1; }
  # Appended under the existing networks: map, which must be the file's last top-level key.
  [ "$(grep -E '^[A-Za-z]' "$NETWORKS" | tail -1)" = "networks:" ] ||
    { echo "add the $NET network to $NETWORKS by hand (networks: is not its last section)" >&2; exit 1; }
  printf '  %s:\n    mode: user-v2\n    gateway: %s\n    netmask: 255.255.255.0\n' "$NET" "$NET_GATEWAY" >>"$NETWORKS"
fi

# The emulated VM boots and installs its packages in tens of minutes, not one or two, and Lima
# may call it "degraded" because its guest agent answers late (2026-12-10). Only SSH is needed.
start_vm() {
  local v=$1 s=$2 set=$3
  [ -n "$s" ] || limactl create --tty=false --name "$v" --set "$set" "$here/incus-vm.yaml"
  [ "$s" = Running ] && return 0
  limactl start --tty=false --timeout 90m "$v" ||
    { [ "$(state_of "$v")" = Running ] && vm "$v" true && echo "$v runs (Lima reported it degraded)"; }
}
common='.cpus = 4 | .memory = "6GiB" | .disk = "30GiB"'
# Only the arm64 VM can run Incus virtual machines (nested virtualisation); emulated QEMU offers
# the x86-64 guest no /dev/kvm. The arm64 VM first: it starts the user-v2 network's daemon.
start_vm "$ARM" "$arm_state" "$common | .nestedVirtualization = true | .networks = [{\"vzNAT\": true}, {\"lima\": \"$NET\"}]"
socket=${LIMA_HOME:-$HOME/.lima}/_networks/$NET/${NET}_qemu.sock
[ -S "$socket" ] || { echo "no $socket: the $NET network is not running" >&2; exit 1; }
start_vm "$X86" "$x86_state" "$common | .nestedVirtualization = false | .vmType = \"qemu\" | .arch = \"x86_64\" | .networks = [{\"socket\": \"$socket\"}]" ||
  { echo "$X86 did not start; see ~/.lima/$X86/ha.stderr.log and serial*.log" >&2; exit 1; }

vm "$ARM" sudo incus version >/dev/null 2>&1 || { echo "Incus is not installed on $ARM" >&2; exit 1; }
addr=$(ipv4 "$ARM" lima0)
cluster_addr=$(ipv4 "$ARM" eth0)
[ -n "$addr" ] && [ -n "$cluster_addr" ] || { echo "no address for $ARM's Incus API" >&2; exit 1; }
incus() { vm "$ARM" sudo incus "$@"; }

if ! incus cluster list >/dev/null 2>&1; then
  if vm "$ARM" sudo test -e /var/lib/incus/cluster.crt; then
    echo "Incus on $ARM is clustered but its cluster does not answer: start $X86 too, then run this again" >&2
    exit 1
  fi
  echo "initialising Incus on $ARM as the one-member cluster $ARM_MEMBER (API on $addr, cluster traffic on $cluster_addr)"
  limactl shell --workdir / "$ARM" sudo incus admin init --preseed <<EOF
config:
  core.https_address: "[::]:8443"
  cluster.https_address: "$cluster_addr:8443"
cluster:
  server_name: $ARM_MEMBER
  enabled: true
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
incus project set "$PROJECT" restricted.snapshots=allow
incus project set "$PROJECT" restricted.cluster.target=allow
devices=$(incus profile device list default --project "$PROJECT")
grep -qx root <<<"$devices" || incus profile device add default root disk path=/ pool=local --project "$PROJECT"
grep -qx eth0 <<<"$devices" || incus profile device add default eth0 nic name=eth0 network=incusbr0 --project "$PROJECT"
incus config set cluster.join_token_expiry=30M

umask 077
mkdir -p "$DIR"
chmod 700 "$DIR"
fingerprint_of() { openssl x509 -in "$1" -noout -fingerprint -sha256 | cut -d= -f2 | tr -d : | tr 'A-F' 'a-f'; }
identity() {
  local stem=$1 name=$2 crt="$DIR/$1.crt" key="$DIR/$1.key"
  shift 2
  if [ ! -s "$crt" ] || [ ! -s "$key" ]; then
    openssl ecparam -name secp384r1 -genkey -noout | openssl pkcs8 -topk8 -nocrypt -out "$key"
    openssl req -new -x509 -key "$key" -subj "/CN=$name" -days 90 -out "$crt" \
      -config <(printf '[req]\ndistinguished_name=dn\nx509_extensions=v3\n[dn]\n[v3]\nbasicConstraints=critical,CA:FALSE\nkeyUsage=critical,digitalSignature\nextendedKeyUsage=clientAuth\n')
  fi
  local fp
  fp=$(fingerprint_of "$crt")
  if ! grep -q "^${fp:0:12}" <<<"$(incus config trust list --format csv --columns f)"; then
    limactl copy "$crt" "$ARM:/tmp/apelora-$stem.crt"
    incus config trust add-certificate "/tmp/apelora-$stem.crt" --name "$name" "$@"
    vm "$ARM" sudo rm -f "/tmp/apelora-$stem.crt"
  fi
}
identity client apelora-mix --restricted --projects "$PROJECT"
identity admin apelora-mix-admin
vm "$ARM" sudo cat /var/lib/incus/cluster.crt >"$DIR/server.crt"
tls_name=$(openssl x509 -in "$DIR/server.crt" -noout -text | grep -o 'DNS:[^,]*' | head -1 | cut -d: -f2)
[ -n "$tls_name" ] || { echo "the cluster certificate names no host" >&2; exit 1; }

{
  echo "# Mixed-architecture Incus cluster ($ARM, $X86). Source this file instead of the test cluster's"
  echo "# env, in a shell of its own; never commit it."
  printf 'export APELORA_INCUS_URL=%q\n' "https://$addr:8443"
  printf 'export APELORA_INCUS_CLIENT_CERT=%q\n' "$DIR/client.crt"
  printf 'export APELORA_INCUS_CLIENT_KEY=%q\n' "$DIR/client.key"
  printf 'export APELORA_INCUS_SERVER_CERT=%q\n' "$DIR/server.crt"
  printf 'export APELORA_INCUS_TLS_SERVER_NAME=%q\n' "$tls_name"
  echo "# Control plane only: unrestricted identity for cluster administration."
  printf 'export APELORA_INCUS_ADMIN_CLIENT_CERT=%q\n' "$DIR/admin.crt"
  printf 'export APELORA_INCUS_ADMIN_CLIENT_KEY=%q\n' "$DIR/admin.key"
  printf 'export APELORA_DEPLOY_PROJECTS=%q\n' "$PROJECT"
} >"$DIR/env"

for v in "$ARM" "$X86"; do
  # The emulated VM can still be installing Incus (cloud-init) when this ends.
  echo "$v: $(vm "$v" uname -m), Incus $(vm "$v" sudo incus version 2>/dev/null | awk '/Server version/ {print $3}')"
done
echo "cluster API: https://$addr:8443; credentials: $DIR (source $DIR/env)"
if ! vm "$X86" sudo incus cluster list >/dev/null 2>&1; then
  echo "next: register and approve $X86_MEMBER in Apelora, and pipe the token into '$0 join --apply'"
fi
