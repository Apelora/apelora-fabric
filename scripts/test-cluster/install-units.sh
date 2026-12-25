#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# Run the install page's systemd units and NGINX example on one lab member (issue #17).
# Uses release artefacts (default v0.1.0-alpha.25: control plane, worker, Studio and Console
# from the same commit, including GET /api/v1/sign-in) and a Lima VM standing in for a server.
# Dry-run unless APPLY=1. Does not close #17: that needs a published release on a
# production-like host. Certificates stay under /etc/apelora on the VM (ProtectHome=true).
# Requires a release with a signed install-files archive.
#
#   bash scripts/test-cluster/install-units.sh          # print the plan
#   bash scripts/test-cluster/install-units.sh --check  # check the running installation only
#   APPLY=1 bash scripts/test-cluster/install-units.sh  # install, start, check, leave running
#   APPLY=1 STOP=1 bash scripts/test-cluster/install-units.sh  # stop and disable the units
set -euo pipefail

APPLY=${APPLY:-0}
STOP=${STOP:-0}
TAG=${APELORA_INSTALL_TAG:-v0.1.0-alpha.25}
ARCH=${APELORA_INSTALL_ARCH:-aarch64}
VM=${APELORA_INSTALL_VM:-apelora-incus}
DIR=${APELORA_TEST_DIR:-$HOME/.config/apelora/test-cluster}
CACHE="$DIR/release-$TAG"
PROJECT=${APELORA_TEST_PROJECT:-apelora}

[[ $TAG =~ ^v[0-9]+\.[0-9]+\.[0-9]+(-[a-z]+\.[0-9]+)?$ ]] || { echo "invalid release tag" >&2; exit 1; }
[[ $ARCH == aarch64 || $ARCH == x86_64 ]] || { echo "invalid release architecture" >&2; exit 1; }
[[ $PROJECT =~ ^[a-zA-Z0-9][a-zA-Z0-9_.-]*$ ]] || { echo "invalid project" >&2; exit 1; }

on() { limactl shell --workdir / "$VM" sudo bash -s; }
here=$(cd "$(dirname "$0")" && pwd)
check_install() {
  limactl shell --workdir / "$VM" sudo bash -s -- "$TAG" < "$here/check-install.sh"
}
if [ "$#" -gt 0 ]; then
  if [ "$#" -ne 1 ] || [ "$1" != --check ]; then
    echo "usage: install-units.sh [--check]" >&2
    exit 2
  fi
  check_install
  exit 0
fi

echo "Install units plan: $TAG linux-$ARCH on $VM; systemd User=apelora; NGINX example"
[ "$APPLY" = 1 ] || echo "Dry-run. APPLY=1 to change $VM."

if [ "$STOP" = 1 ]; then
  echo "stop units on $VM"
  if [ "$APPLY" = 1 ]; then
    echo 'systemctl disable --now apelora-control-plane apelora-deployment-worker nginx 2>/dev/null || true
systemctl reset-failed apelora-control-plane apelora-deployment-worker 2>/dev/null || true' | on
  fi
  exit 0
fi

need() { command -v "$1" >/dev/null || { echo "missing: $1" >&2; exit 1; }; }
need gh
need limactl
# No `exit` in awk: leaving before limactl has printed every VM ends limactl with SIGPIPE, which
# pipefail turns into a failure of this script (seen about one run in four with five VMs).
vm_state=$(limactl list --format '{{.Name}} {{.Status}}' | awk -v n="$VM" '$1 == n { print $2 }')
[ "$vm_state" = Running ] || {
  echo "$VM is ${vm_state:-missing}" >&2
  exit 1
}

echo "release artefacts $TAG ($ARCH) → $CACHE"
if [ "$APPLY" = 1 ]; then
  umask 077
  mkdir -p "$CACHE"
  if [ ! -s "$CACHE/SHA256SUMS-services-$ARCH" ] || [ ! -s "$CACHE/apelora-install-files-$TAG.tar.gz" ]; then
    gh release download "$TAG" --repo Apelora/apelora-fabric --dir "$CACHE" --clobber \
      --pattern "*-linux-$ARCH.tar.gz" \
      --pattern "SHA256SUMS-services-$ARCH" \
      --pattern "apelora-studio-*.tar.gz" \
      --pattern "apelora-fabric-console-*.tar.gz" \
      --pattern "apelora-install-files-$TAG.tar.gz" \
      --pattern "apelora-bundle-$TAG-$ARCH.tar.gz" \
      --pattern "SHA256SUMS-apps"
  fi
  (cd "$CACHE" && sha256sum -c "SHA256SUMS-services-$ARCH" SHA256SUMS-apps)
  for file in "apelora-control-plane-$TAG-linux-$ARCH" "apelora-deployment-worker-$TAG-linux-$ARCH" \
    "apelora-studio-$TAG" "apelora-fabric-console-$TAG" "apelora-install-files-$TAG"; do
    gh attestation verify "$CACHE/$file.tar.gz" --repo Apelora/apelora-fabric \
      --source-ref "refs/tags/$TAG" --signer-workflow Apelora/apelora-fabric/.github/workflows/release.yml
  done
else
  echo "DRY-RUN gh release download $TAG (linux-$ARCH + apps) && sha256sum --check, then verify all five build attestations for refs/tags/$TAG"
fi

echo "on $VM: apelora account, PostgreSQL, binaries, units, NGINX, /etc/apelora"
if [ "$APPLY" != 1 ]; then
  echo "DRY-RUN useradd apelora; apt-get install postgresql nginx python3"
  echo "DRY-RUN install binaries under /usr/local/bin and screens under /srv/apelora"
  echo "DRY-RUN copy Incus client certificates into /etc/apelora (not a home directory)"
  echo "DRY-RUN systemctl enable nginx and both units; restart the units (an upgrade replaces running ones)"
  echo "DRY-RUN check both processes and both sites, including /api/v1/health over HTTPS"
  exit 0
fi

# Stage only in private directories. Never overwrite or remove unrelated files in /tmp.
stage=$(mktemp -d)
guest=""
cleanup() {
  rm -rf "$stage"
  if [[ $guest =~ ^/tmp/apelora-install\.[A-Za-z0-9]+$ ]]; then
    limactl shell --workdir / "$VM" sudo rm -rf -- "$guest"
  fi
}
trap cleanup EXIT
tar -xzf "$CACHE/apelora-install-files-$TAG.tar.gz" -C "$stage"
src="$stage/apelora-install-files-$TAG"
guest=$(limactl shell --workdir / "$VM" mktemp -d /tmp/apelora-install.XXXXXXXXXX)
[[ $guest =~ ^/tmp/apelora-install\.[A-Za-z0-9]+$ ]] || { echo "invalid staging path" >&2; exit 1; }
limactl copy "$CACHE/apelora-control-plane-$TAG-linux-$ARCH.tar.gz" "$VM:$guest/cp.tgz"
limactl copy "$CACHE/apelora-deployment-worker-$TAG-linux-$ARCH.tar.gz" "$VM:$guest/worker.tgz"
limactl copy "$CACHE/apelora-studio-$TAG.tar.gz" "$VM:$guest/studio.tgz"
limactl copy "$CACHE/apelora-fabric-console-$TAG.tar.gz" "$VM:$guest/console.tgz"
for file in "$src"/infra/systemd/apelora-{control-plane,deployment-worker}.service \
  "$src"/infra/serve/{apelora,api-proxy,web-security-headers}.conf "$src/docs/guides/installing-apelora.md"; do
  limactl copy "$file" "$VM:$guest/${file##*/}"
done
limactl copy "$DIR/client.crt" "$VM:$guest/deploy.crt"
limactl copy "$DIR/client.key" "$VM:$guest/deploy.key"
limactl copy "$DIR/admin.crt" "$VM:$guest/admin.crt"
limactl copy "$DIR/admin.key" "$VM:$guest/admin.key"
limactl copy "$DIR/server.crt" "$VM:$guest/cluster.crt"

pw=$(openssl rand -base64 24 | tr -d '/+=' | head -c 32)
# The password lives only in /etc/apelora/apelora.env on the VM (0600, root:root; systemd reads it).
printf '%s\n' "
set -euo pipefail
cd $guest
export DEBIAN_FRONTEND=noninteractive
if ! getent passwd apelora >/dev/null; then
  useradd --system --no-create-home --shell /usr/sbin/nologin apelora
fi
apt-get install -yq postgresql nginx python3 >/dev/null
install -d -m 0755 /usr/local/bin /usr/local/share/doc/apelora /etc/apelora /etc/apelora/serve /etc/apelora/tls \\
  /srv/apelora/studio /srv/apelora/console
tar -xzf ./cp.tgz -C .
tar -xzf ./worker.tgz -C .
install -m 0755 ./apelora-control-plane-$TAG-linux-$ARCH/apelora-control-plane /usr/local/bin/apelora-control-plane
install -m 0755 ./apelora-deployment-worker-$TAG-linux-$ARCH/apelora-deployment-worker /usr/local/bin/apelora-deployment-worker
if [ -f ./apelora-deployment-worker-$TAG-linux-$ARCH/apelora-dns ]; then
  install -m 0755 ./apelora-deployment-worker-$TAG-linux-$ARCH/apelora-dns /usr/local/bin/apelora-dns
fi

tar -xzf ./studio.tgz -C /srv/apelora/studio
tar -xzf ./console.tgz -C /srv/apelora/console

install -m 0644 ./installing-apelora.md /usr/local/share/doc/apelora/installing-apelora.md
install -m 0644 ./apelora.conf ./api-proxy.conf ./web-security-headers.conf /etc/apelora/serve/
install -m 0644 ./apelora-control-plane.service ./apelora-deployment-worker.service /etc/systemd/system/
install -m 0644 ./deploy.crt ./admin.crt ./cluster.crt /etc/apelora/
install -m 0600 ./deploy.key ./admin.key /etc/apelora/
chown root:apelora /etc/apelora/deploy.crt /etc/apelora/deploy.key /etc/apelora/admin.crt /etc/apelora/admin.key /etc/apelora/cluster.crt
chmod 0640 /etc/apelora/deploy.crt /etc/apelora/admin.crt /etc/apelora/cluster.crt
chmod 0640 /etc/apelora/deploy.key /etc/apelora/admin.key

cd /
# One role that owns the database, and the services apply migrations when they start
# (APELORA_DATABASE_MIGRATE_ON_START defaults to on in the alphas). Releases up to
# v0.1.0-alpha.13 need this; from v0.1.0-alpha.14 the guide's two roles and
# 'apelora-control-plane migrate' work too, but this script has not been switched or run with them.
if ! sudo -u postgres psql -tAc \"SELECT 1 FROM pg_roles WHERE rolname='apelora'\" | grep -q 1; then
  sudo -u postgres psql -X -c 'CREATE ROLE apelora LOGIN'
fi
# Pass the password on standard input so it stays out of the psql command line.
printf '%s\\n' \"ALTER ROLE apelora PASSWORD '$pw';\" | sudo -u postgres psql -X -v ON_ERROR_STOP=1
sudo -u postgres psql -tc \"SELECT 1 FROM pg_database WHERE datname='apelora'\" | grep -q 1 || sudo -u postgres createdb --owner apelora apelora
umask 077
cat >/etc/apelora/apelora.env <<ENV
DATABASE_URL=postgres://apelora:$pw@127.0.0.1:5432/apelora
APELORA_INCUS_URL=https://127.0.0.1:8443
APELORA_INCUS_CLIENT_CERT=/etc/apelora/deploy.crt
APELORA_INCUS_CLIENT_KEY=/etc/apelora/deploy.key
APELORA_INCUS_SERVER_CERT=/etc/apelora/cluster.crt
APELORA_INCUS_TLS_SERVER_NAME=lima-apelora-incus
APELORA_LOG_FORMAT=json
APELORA_PLANE_PROJECT=$PROJECT
ENV
cat >/etc/apelora/control-plane.env <<ENV
APELORA_DEPLOY_PROJECTS=$PROJECT
APELORA_INCUS_ADMIN_CLIENT_CERT=/etc/apelora/admin.crt
APELORA_INCUS_ADMIN_CLIENT_KEY=/etc/apelora/admin.key
APELORA_API_ADDR=127.0.0.1:8080
APELORA_NETWORK_UPLINK=incusbr0
APELORA_SERVICE_ADDRESSES=198.18.100.0/28
APELORA_METRICS_ADDR=127.0.0.1:9470
ENV
chown root:root /etc/apelora/apelora.env /etc/apelora/control-plane.env
chmod 0600 /etc/apelora/apelora.env /etc/apelora/control-plane.env
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -days 30 \\
  -subj '/CN=studio.example.internal' -addext 'subjectAltName=DNS:studio.example.internal' \\
  -keyout /etc/apelora/tls/studio.example.internal.key -out /etc/apelora/tls/studio.example.internal.crt 2>/dev/null
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -days 30 \\
  -subj '/CN=console.example.internal' -addext 'subjectAltName=DNS:console.example.internal' \\
  -keyout /etc/apelora/tls/console.example.internal.key -out /etc/apelora/tls/console.example.internal.crt 2>/dev/null
chmod 0644 /etc/apelora/tls/*.crt
chmod 0600 /etc/apelora/tls/*.key
grep -q studio.example.internal /etc/hosts || printf '127.0.0.1 studio.example.internal console.example.internal\\n' >> /etc/hosts
ln -sfn /etc/apelora/serve/apelora.conf /etc/nginx/sites-enabled/apelora.conf
rm -f /etc/nginx/sites-enabled/default
nginx -t
systemctl daemon-reload
systemctl enable --now postgresql
systemctl enable --now nginx
systemctl enable apelora-control-plane apelora-deployment-worker
# 'start' leaves a running unit alone, so an upgrade would keep the old programs: restart.
systemctl restart apelora-control-plane apelora-deployment-worker
# This installation has a database of its own against the lab cluster: take the plane over
# (ADR 0027), or its worker stops on the record another lab run left. Releases before ADR 0027
# have no plane command; the services migrate at start, so retry while that runs.
if ! { /usr/local/bin/apelora-control-plane plane 2>&1 || true; } | grep -q 'unknown arguments'; then
  for attempt in 1 2 3 4 5 6 7 8 9 10; do
    bash -c 'set -a; . /etc/apelora/apelora.env; set +a; exec /usr/local/bin/apelora-control-plane plane advance --take-over' && break
    [ \$attempt -lt 10 ] || { echo 'could not take over the disposable lab plane' >&2; exit 1; }
    sleep 3
  done
fi
# apt may have started nginx on :80 before apelora.conf was linked; reload picks up :443.
systemctl reload nginx
" | on

# Give the services time to start. A failing unit or proxy must fail the drill.
sleep 3
check_install
echo "done: units started on $VM from $TAG. Issue #17 stays open until a published release on a production host."
