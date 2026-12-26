#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# Creates (or restarts) the disposable Incus test cluster in a local Lima VM and writes the
# client credentials Apelora needs. Safe to run again. See docs/development/TEST-CLUSTER.md.
#
# Credentials stay outside the repository, in $APELORA_TEST_DIR (default
# ~/.config/apelora/test-cluster, mode 0700). Two client identities, as in production:
# `client` is restricted to the deploy project (control plane and worker); `admin` is
# unrestricted and used only by the control plane for cluster administration (ADR 0003).
#
# APELORA_TEST_LOCAL=1 configures an Incus already installed on this machine instead (a
# throwaway CI runner, `.github/workflows/real-incus.yml`): same project, identities and env
# file, no Lima, commands through sudo.
set -euo pipefail

VM=${APELORA_TEST_VM:-apelora-incus}
DIR=${APELORA_TEST_DIR:-$HOME/.config/apelora/test-cluster}
PROJECT=${APELORA_TEST_PROJECT:-apelora}
MEMBER=apelora-test-1
here=$(cd "$(dirname "$0")" && pwd)

need() { command -v "$1" >/dev/null || { echo "missing: $1 ($2)" >&2; exit 1; }; }
need openssl "part of macOS and most Linux distributions"
LOCAL=${APELORA_TEST_LOCAL:-}
if [ -n "$LOCAL" ]; then
  need incus "install Incus first (scripts/test-cluster/install-incus.sh)"
  vm() { "$@"; }
  put() { sudo install -m 0644 "$1" "$2"; }
  # The address the machine reaches the outside from: API and cluster traffic.
  addr=$(ip -4 route get 1.1.1.1 | awk '{for (i = 1; i < NF; i++) if ($i == "src") print $(i + 1)}' | head -1)
  cluster_addr=$addr
else
  need limactl "brew install lima"
  vm() { limactl shell --workdir / "$VM" "$@"; }
  put() { limactl copy "$1" "$VM:$2"; }
  state=$(limactl list --format '{{.Status}}' "$VM" 2>/dev/null || true)
  case "$state" in
    "") limactl start --tty=false --name "$VM" "$here/incus-vm.yaml" ;;
    Running) ;;
    *) limactl start --tty=false "$VM" ;;
  esac
  ipv4() { vm ip -4 -o addr show dev "$1" | awk '{print $4}' | cut -d/ -f1 | head -1; }
  addr=$(ipv4 lima0)          # API address for the host
  cluster_addr=$(ipv4 eth0)   # member-to-member traffic (user-v2)
fi
incus() { vm sudo incus "$@"; }
[ -n "$addr" ] && [ -n "$cluster_addr" ] || { echo "no address for the Incus API" >&2; exit 1; }

if ! incus cluster list >/dev/null 2>&1; then
  # A member that was ever clustered has cluster.crt. Its cluster may just not answer yet (the
  # other members still stopped or booting, or a member's user-v2 address changed): initialising
  # it again would start a second cluster on top of the first.
  if vm sudo test -e /var/lib/incus/cluster.crt; then
    echo "Incus on $VM is clustered but its cluster does not answer. Start every member VM, check each" >&2
    echo "one's eth0 address, then run this again; see 'A restarted lab does not come back' in" >&2
    echo "docs/development/TEST-CLUSTER.md." >&2
    exit 1
  fi
  echo "initialising Incus as a one-member cluster (API on $addr, cluster traffic on $cluster_addr)"
  vm sudo incus admin init --preseed <<EOF
config:
  core.https_address: "[::]:8443"
  cluster.https_address: "$cluster_addr:8443"
cluster:
  server_name: $MEMBER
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
  # Images are shared with the default project; profiles are the project's own.
  incus project create "$PROJECT" -c restricted=true -c features.images=false -c features.profiles=true
fi
# Volume snapshots are refused in a restricted project unless allowed (docs/architecture/STORAGE.md).
incus project set "$PROJECT" restricted.snapshots=allow
# Moving an instance to a chosen member (docs/design/mobility-and-ha.md) needs member targeting.
incus project set "$PROJECT" restricted.cluster.target=allow
# Exports of volume backups have Incus write an archive of a backup copy (ADR 0028).
incus project set "$PROJECT" restricted.backups=allow
# No sign-ins of its own at registries with accounts that may be gone (ADR 0035).
incus project set "$PROJECT" images.auto_update_cached=false
# Each device separately, so an interrupted earlier run is completed.
devices=$(incus profile device list default --project "$PROJECT")
grep -qx root <<<"$devices" || incus profile device add default root disk path=/ pool=local --project "$PROJECT"
grep -qx eth0 <<<"$devices" || incus profile device add default eth0 nic name=eth0 network=incusbr0 --project "$PROJECT"

umask 077
mkdir -p "$DIR"
chmod 700 "$DIR"
fingerprint_of() { openssl x509 -in "$1" -noout -fingerprint -sha256 | cut -d= -f2 | tr -d : | tr 'A-F' 'a-f'; }
# identity <file stem> <trust name> [trust options…]: an X.509 v3 client-authentication
# certificate (without extensions, some openssl versions issue v1 certificates, which TLS
# libraries reject), trusted by Incus. An unusable pair (v1, or the key gone) is replaced and
# the old certificate is no longer trusted.
identity() {
  local stem=$1 name=$2 crt="$DIR/$1.crt" key="$DIR/$1.key"
  shift 2
  if [ -s "$crt" ] && { [ ! -s "$key" ] || ! openssl x509 -in "$crt" -noout -text | grep -c 'Version: 3' >/dev/null; }; then
    incus config trust remove "$(fingerprint_of "$crt")" 2>/dev/null || true
    rm -f "$crt" "$key"
  fi
  if [ ! -s "$crt" ] || [ ! -s "$key" ]; then
    openssl ecparam -name secp384r1 -genkey -noout | openssl pkcs8 -topk8 -nocrypt -out "$key"
    openssl req -new -x509 -key "$key" -subj "/CN=$name" -days 90 -out "$crt" \
      -config <(printf '[req]\ndistinguished_name=dn\nx509_extensions=v3\n[dn]\n[v3]\nbasicConstraints=critical,CA:FALSE\nkeyUsage=critical,digitalSignature\nextendedKeyUsage=clientAuth\n')
  fi
  local fp
  fp=$(fingerprint_of "$crt")
  if ! incus config trust list --format csv --columns f | grep -c "^${fp:0:12}" >/dev/null; then
    put "$crt" "/tmp/apelora-$stem.crt"
    incus config trust add-certificate "/tmp/apelora-$stem.crt" --name "$name" "$@"
    vm sudo rm -f "/tmp/apelora-$stem.crt"
  fi
}
identity client apelora-test --restricted --projects "$PROJECT"
identity admin apelora-admin
# Join tokens should be short-lived (the Incus default is 3 hours).
incus config set cluster.join_token_expiry=30M
vm sudo cat /var/lib/incus/cluster.crt >"$DIR/server.crt"
# The certificate names the member's host name, not the address we connect to; the adapter
# verifies the pinned certificate against this name.
tls_name=$(openssl x509 -in "$DIR/server.crt" -noout -text | grep -o 'DNS:[^,]*' | head -1 | cut -d: -f2)
[ -n "$tls_name" ] || { echo "the server certificate names no host" >&2; exit 1; }

{
  where=$VM; [ -n "$LOCAL" ] && where="this machine"
  echo "# Disposable Incus test cluster ($where). Source this file; never commit it."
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

echo "Incus $(incus version | awk '/Server version/ {print $3}') on $(vm uname -r) at https://$addr:8443"
echo "credentials: $DIR (source $DIR/env)"
