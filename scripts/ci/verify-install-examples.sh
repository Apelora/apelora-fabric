#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# Checks the example systemd units and the NGINX configuration parse, and that NGINX sends
# /api/ and /metrics to the control plane (a stand-in on its address). Run in CI on
# ubuntu-24.04 (scripts/ci/). Does not start the services or talk to a cluster.
# On macOS (no systemd, no nginx as the example) the checks are skipped unless
# APELORA_REQUIRE_INSTALL_CHECKS=1, which CI sets.
set -euo pipefail

root=$(cd "$(dirname "$0")/../.." && pwd)
need_linux=${APELORA_REQUIRE_INSTALL_CHECKS:-0}

have() { command -v "$1" >/dev/null 2>&1; }

# The backup scripts' environment file (/etc/apelora/db-backup.env, read by
# apelora-db-backup.service and apelora-db-restore-drill.service). Every name in it must be
# one the scripts read: they take the directory from APELORA_BACKUP_DIR. The control plane's
# APELORA_DB_BACKUP_DIR is a different setting, in the control plane's environment.
backup_env='APELORA_BACKUP_DIR=/srv/apelora-backups'
for name in $(printf '%s\n' "$backup_env" | cut -d= -f1); do
  if ! grep -q "\${$name" "$root/scripts/ops/db-backup.sh" "$root/scripts/ops/db-restore-drill.sh"; then
    echo "db-backup.env: the backup scripts do not read $name" >&2
    exit 1
  fi
done

if ! have systemd-analyze || ! have nginx; then
  if [ "$need_linux" = 1 ]; then
    echo "systemd-analyze and nginx are required (ubuntu-24.04 CI)" >&2
    exit 1
  fi
  echo "skip: systemd-analyze/nginx not on this machine (CI runs them on ubuntu-24.04)"
  exit 0
fi

if ! getent passwd apelora >/dev/null 2>&1; then
  sudo useradd --system --no-create-home --shell /usr/sbin/nologin apelora
fi
sudo mkdir -p /usr/local/bin /etc/apelora /opt/apelora/ops /srv/apelora-backups \
  /etc/apelora/serve /etc/apelora/tls /srv/apelora/studio /srv/apelora/console
sudo install -m 0755 /bin/true /usr/local/bin/apelora-control-plane
sudo install -m 0755 /bin/true /usr/local/bin/apelora-deployment-worker
sudo install -m 0755 /bin/true /opt/apelora/ops/db-backup.sh
sudo install -m 0755 /bin/true /opt/apelora/ops/db-restore-drill.sh
sudo install -m 0755 /bin/true /opt/apelora/ops/storage-lease.sh
sudo install -D -m 0755 /bin/true /usr/local/lib/apelora/scripts/ops/apelora-upgrade.sh
printf 'DATABASE_URL=postgres://apelora@127.0.0.1/apelora\n' | sudo tee /etc/apelora/apelora.env >/dev/null
printf 'APELORA_API_ADDR=127.0.0.1:8080\n' | sudo tee /etc/apelora/control-plane.env >/dev/null
printf '%s\n' "$backup_env" | sudo tee /etc/apelora/db-backup.env >/dev/null
# As the install guide has them: systemd reads the services' files as root.
sudo chmod 0600 /etc/apelora/apelora.env /etc/apelora/control-plane.env
sudo chown root:root /etc/apelora/apelora.env /etc/apelora/control-plane.env
sudo chmod 0640 /etc/apelora/db-backup.env
sudo chown root:apelora /etc/apelora/db-backup.env
sudo chown apelora:apelora /srv/apelora-backups

tmp=$(mktemp -d)
trap 'if [ -d "$tmp" ]; then sudo rm -rf "$tmp"; fi' EXIT
cp "$root"/infra/systemd/*.service "$root"/infra/systemd/*.timer "$tmp/"
# systemd-analyze verify looks next to the unit for drop-ins; run it on copies so a
# missing Documentation file is not an error on the runner.
sed -i '/^Documentation=/d' "$tmp"/*.service
systemd-analyze verify "$tmp"/apelora-*.service "$tmp"/apelora-*.timer
echo "systemd units: ok"

sudo cp "$root"/infra/serve/*.conf /etc/apelora/serve/
# Dummy certificates at the paths the example names; nginx -t reads them.
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -days 1 \
  -subj "/CN=studio.example.internal" \
  -addext "subjectAltName=DNS:studio.example.internal" \
  -keyout "$tmp/studio.key" -out "$tmp/studio.crt" 2>/dev/null
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -days 1 \
  -subj "/CN=console.example.internal" \
  -addext "subjectAltName=DNS:console.example.internal" \
  -keyout "$tmp/console.key" -out "$tmp/console.crt" 2>/dev/null
sudo install -m 0644 "$tmp/studio.crt" /etc/apelora/tls/studio.example.internal.crt
sudo install -m 0600 "$tmp/studio.key" /etc/apelora/tls/studio.example.internal.key
sudo install -m 0644 "$tmp/console.crt" /etc/apelora/tls/console.example.internal.crt
sudo install -m 0600 "$tmp/console.key" /etc/apelora/tls/console.example.internal.key
printf '<!doctype html><title>ok</title>\n' | sudo tee /srv/apelora/studio/index.html >/dev/null
printf '<!doctype html><title>ok</title>\n' | sudo tee /srv/apelora/console/index.html >/dev/null

cat >"$tmp/nginx.conf" <<EOF
error_log stderr;
pid $tmp/nginx.pid;
events { worker_connections 32; }
http {
    include /etc/apelora/serve/apelora.conf;
}
EOF
# Keys are 0600 root:root, as on a host. nginx -t as the runner cannot read them
# (Permission denied on fopen); the master process on a host runs as root, so
# this check does too.
sudo nginx -t -c "$tmp/nginx.conf" -e stderr
echo "nginx example: ok"

# The runner's outbound proxy can hold 127.0.0.2:443 for the whole job. After
# parsing the unmodified example, bind the route test only to its own loopback
# address. Keep the ports, TLS, server names and proxy rules from the example.
sed -E '/^[[:space:]]*listen \[::\]:/d; s/listen (80|443)([ ;])/listen 127.0.0.1:\1\2/' \
  "$root/infra/serve/apelora.conf" > "$tmp/routes.conf"
sed -i "s|/etc/apelora/serve/apelora.conf|$tmp/routes.conf|" "$tmp/nginx.conf"

# Which paths reach the control plane: /api/ and exactly /metrics go to it on both host names,
# everything else is the screens. A stand-in on the control plane's address answers with the
# path it was asked for. (A scrape of /metrics that got the screens' page with 200 went
# unnoticed until the hardening guide was written.)
python3 -c '
import http.server
class H(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        body = ("control plane " + self.path).encode()
        self.send_response(200)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)
    def do_PUT(self):
        self.rfile.read(int(self.headers["Content-Length"]))
        self.do_GET()
    def log_message(self, *a):
        pass
http.server.HTTPServer(("127.0.0.1", 8080), H).serve_forever()
' &
stub=$!
if ! sudo nginx -c "$tmp/nginx.conf" -e stderr; then
  kill "$stub" 2>/dev/null || true
  exit 1
fi
trap 'sudo nginx -c "$tmp/nginx.conf" -e stderr -s stop 2>/dev/null || true; kill $stub 2>/dev/null || true; if [ -d "$tmp" ]; then sudo rm -rf "$tmp"; fi' EXIT
sleep 1
kill -0 "$stub" 2>/dev/null || { echo "control plane stand-in failed to start on 127.0.0.1:8080" >&2; exit 1; }
route() { # host path expected
  local got
  got=$(curl -fsS --noproxy '*' --cacert "$tmp/${1%%.*}.crt" --max-time 5 \
    --resolve "$1:443:127.0.0.1" "https://$1$2")
  case "$got" in
    *"$3"*) ;;
    *) echo "https://$1$2: expected '$3', got '${got:0:80}'" >&2; exit 1 ;;
  esac
}
for host in studio.example.internal console.example.internal; do
  route "$host" /metrics "control plane /metrics"
  route "$host" /api/v1/health "control plane /api/v1/health"
  route "$host" / "<title>ok</title>"
  route "$host" /metrics-history "<title>ok</title>"
done
# A file for a module may be larger than any other request.
head -c 5000000 /dev/zero > "$tmp/file"
put() { # path, prints the status
  curl -sS --noproxy '*' --cacert "$tmp/studio.crt" --max-time 20 -o /dev/null -w '%{http_code}' -T "$tmp/file" \
    --resolve "studio.example.internal:443:127.0.0.1" "https://studio.example.internal$1"
}
got="$(put '/api/v1/applications/shop/instances/shop-web-01/file?path=/tmp/a') $(put /api/v1/applications/shop/draft)"
[ "$got" = "200 413" ] || { echo "a 5 MB file, then a 5 MB draft: expected 200 413, got $got" >&2; exit 1; }
echo "nginx routes: ok (/api/ and /metrics to the control plane)"
