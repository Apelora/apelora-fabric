#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# The guide "Run several control planes" on two lab machines: on each a control plane (systemd
# unit, TLS), NGINX (infra/serve) and keepalived with one address that moves between them. Then,
# with clients on a third machine asking through that address: a control plane is stopped, one is
# killed, NGINX is stopped, and one machine is cut off. Reports what the clients saw.
#
#   bash scripts/test-cluster/two-control-planes.sh          # print the plan, change nothing
#   APPLY=1 bash scripts/test-cluster/two-control-planes.sh  # install, test, remove everything
#
# Needs the test cluster, the dev PostgreSQL (infra/dev/compose.yaml) with a database of its own
# here, docker (builds the Linux program from this checkout), jq and openssl. The two machines must
# not have Apelora, NGINX or keepalived yet: all three are removed at the end.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../.." && pwd)
A=${LAB_FIRST_VM:-apelora-incus-3} B=${LAB_SECOND_VM:-apelora-incus-4} CLIENT=${LAB_CLIENT_VM:-apelora-incus-2}
NIC=${LAB_NIC:-eth0}
ADDRESS=${LAB_SHARED_ADDRESS:-192.168.104.200}
DIR=${APELORA_TEST_DIR:-$HOME/.config/apelora/test-cluster}
DB_CONTAINER=${LAB_DB_CONTAINER:-apelora-dev-db}
db="apelora_two_$(date +%s)"
# shellcheck disable=SC1091
source "$DIR/env"

say() { printf '%s %s\n' "$(date +%T)" "$*"; }
fail() { say "FAIL  $*"; exit 1; }
on() { limactl shell --workdir / "$1" sudo bash -s; }   # script on stdin
ip_of() { echo "ip -4 -o addr show $NIC scope global | awk '{print \$4}' | cut -d/ -f1 | grep -vx $ADDRESS | head -1" | on "$1"; }

a=$(ip_of "$A") b=$(ip_of "$B")
say "plan: control plane, NGINX and keepalived on $A ($a) and $B ($b), shared address $ADDRESS, clients on $CLIENT, database $db; all of it removed at the end"
for vm in "$A" "$B"; do
  echo 'for p in /etc/apelora /etc/nginx /etc/keepalived /usr/local/bin/apelora-control-plane; do [ ! -e "$p" ] || { echo "$p"; exit 1; }; done; ! getent passwd apelora' | on "$vm" >/dev/null \
    || fail "$vm already has Apelora, NGINX or keepalived; this drill would remove them"
done
echo "! ping -c1 -W1 $ADDRESS >/dev/null" | on "$CLIENT" || fail "$ADDRESS is in use; set LAB_SHARED_ADDRESS"
[ "${APPLY:-0}" = 1 ] || { say "nothing was changed; APPLY=1 runs it"; exit 0; }

run=$(mktemp -d -t apelora-two)
cleanup() {
  set +e
  say "cleanup"
  for vm in "$A" "$B"; do
    echo 'nft delete table inet apelora_cut 2>/dev/null
systemctl disable --now keepalived nginx apelora-control-plane 2>/dev/null
rm -rf /etc/systemd/system/apelora-control-plane.service /etc/apelora /srv/apelora /usr/local/bin/apelora-control-plane
systemctl daemon-reload; systemctl reset-failed 2>/dev/null
DEBIAN_FRONTEND=noninteractive apt-get purge -yqq --autoremove nginx nginx-common keepalived >/dev/null 2>&1
rm -rf /etc/nginx /etc/keepalived /var/log/nginx /var/lib/nginx
userdel apelora 2>/dev/null' | on "$vm"
  done
  echo 'rm -f /root/apelora-two-client.py /root/apelora-two.crt /root/apelora-two.token' | on "$CLIENT"
  docker exec -i "$DB_CONTAINER" dropdb -U apelora --if-exists --force "$db" >/dev/null
  rm -rf "$run"
}
trap cleanup EXIT
trap 'exit 130' INT TERM
umask 077

say "building the control plane for Linux"
docker run --rm -v "$repo":/src:ro -v apelora-linux-target:/target -v apelora-linux-cargo:/usr/local/cargo/registry -v "$run":/out \
  -w /src -e CARGO_TARGET_DIR=/target rust:1.99.1-slim-trixie bash -c \
  'cargo build -q --release --locked -p apelora-control-plane && cp /target/release/apelora-control-plane /out/'

# (named_curve and sha256: without them the openssl of macOS writes keys that Apelora and Python
# refuse, and signs with SHA-1, which NGINX refuses.)
# One authority, and one certificate with the names of the screens and of the control planes.
openssl req -x509 -sha256 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -pkeyopt ec_param_enc:named_curve -nodes -days 2 -subj "/CN=Apelora lab authority" \
  -config <(printf '[req]\ndistinguished_name=dn\nx509_extensions=ca\n[dn]\n[ca]\nbasicConstraints=critical,CA:TRUE\nkeyUsage=critical,keyCertSign\nsubjectKeyIdentifier=hash\n') \
  -keyout "$run/authority.key" -out "$run/authority.crt" 2>/dev/null
openssl req -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -pkeyopt ec_param_enc:named_curve -nodes -subj "/CN=api.example.internal" -keyout "$run/api.key" -out "$run/api.csr" 2>/dev/null
openssl x509 -req -sha256 -in "$run/api.csr" -CA "$run/authority.crt" -CAkey "$run/authority.key" -CAcreateserial -days 2 \
  -extfile <(printf 'subjectAltName=DNS:api.example.internal,DNS:studio.example.internal,DNS:console.example.internal\nauthorityKeyIdentifier=keyid\n') -out "$run/api.crt" 2>/dev/null

docker exec -i "$DB_CONTAINER" createdb -U apelora "$db"
url="postgres://apelora:apelora-dev-only@host.lima.internal:15432/$db"
sed "s/server 127\.0\.0\.1:8080;/server $a:8080;\n    server $b:8080;/; s/^#proxy_ssl/proxy_ssl/" "$repo/infra/serve/apelora.conf" > "$run/apelora.conf"
sed 's|proxy_pass http://|proxy_pass https://|' "$repo/infra/serve/api-proxy.conf" > "$run/api-proxy.conf"
cat > "$run/apelora.env" <<EOF
DATABASE_URL="$url"
APELORA_DATABASE_ALLOW_PLAINTEXT=1
APELORA_DATABASE_MIGRATE_ON_START=0
APELORA_INCUS_URL=https://$a:8443
APELORA_INCUS_CLIENT_CERT=/etc/apelora/deploy.crt
APELORA_INCUS_CLIENT_KEY=/etc/apelora/deploy.key
APELORA_INCUS_SERVER_CERT=/etc/apelora/cluster.crt
APELORA_INCUS_TLS_SERVER_NAME=$APELORA_INCUS_TLS_SERVER_NAME
EOF
cat > "$run/control-plane.env" <<EOF
APELORA_API_ADDR=0.0.0.0:8080
APELORA_TLS_CERT=/etc/apelora/tls/api.crt
APELORA_TLS_KEY=/etc/apelora/tls/api.key
APELORA_TRUSTED_PROXIES=$a,$b
EOF

install_on() { # machine, its address, the other's, priority
  cat > "$run/keepalived.conf" <<EOF
global_defs {
    enable_script_security
    script_user nobody
}
vrrp_script apelora_entry {
    script "/usr/bin/curl -fsk -o /dev/null -m 4 https://127.0.0.1/api/v1/ready"
    interval 2
    fall 2
    rise 2
    weight -20
}
vrrp_instance apelora {
    state BACKUP
    interface $NIC
    virtual_router_id 51
    priority $4
    advert_int 1
    unicast_src_ip $2
    unicast_peer {
        $3
    }
    virtual_ipaddress {
        $ADDRESS/24
    }
    track_script {
        apelora_entry
    }
}
EOF
  local stage
  stage=$(limactl shell --workdir / "$1" mktemp -d /tmp/apelora-two.XXXXXXXX)
  for f in apelora-control-plane apelora.env control-plane.env apelora.conf api-proxy.conf keepalived.conf api.crt api.key authority.crt; do limactl copy "$run/$f" "$1:$stage/$f"; done
  limactl copy "$repo/infra/serve/web-security-headers.conf" "$1:$stage/web-security-headers.conf"
  limactl copy "$repo/infra/systemd/apelora-control-plane.service" "$1:$stage/apelora-control-plane.service"
  limactl copy "$DIR/client.crt" "$1:$stage/deploy.crt"
  limactl copy "$DIR/client.key" "$1:$stage/deploy.key"
  limactl copy "$DIR/server.crt" "$1:$stage/cluster.crt"
  on "$1" <<EOF
set -euo pipefail
cd $stage
trap 'rm -rf $stage' EXIT
export DEBIAN_FRONTEND=noninteractive
apt-get update -qq
apt-get install -yqq nginx keepalived curl >/dev/null 2>&1
useradd --system --no-create-home --shell /usr/sbin/nologin apelora
install -d -m 0755 /etc/apelora /etc/apelora/serve /etc/apelora/tls /srv/apelora/studio /srv/apelora/console
install -m 0755 apelora-control-plane /usr/local/bin/
install -m 0600 apelora.env control-plane.env /etc/apelora/
install -o root -g apelora -m 0640 deploy.crt deploy.key cluster.crt /etc/apelora/
install -o root -g apelora -m 0640 api.key /etc/apelora/tls/
install -m 0644 api.crt authority.crt /etc/apelora/tls/
for h in studio console; do
  install -m 0644 api.crt /etc/apelora/tls/\$h.example.internal.crt
  install -m 0600 api.key /etc/apelora/tls/\$h.example.internal.key
  echo '<!doctype html><title>screen</title>' > /srv/apelora/\$h/index.html
done
chmod 0644 /srv/apelora/*/index.html
install -m 0644 apelora.conf api-proxy.conf web-security-headers.conf /etc/apelora/serve/
install -m 0644 apelora-control-plane.service /etc/systemd/system/
install -m 0644 keepalived.conf /etc/keepalived/keepalived.conf
ln -sfn /etc/apelora/serve/apelora.conf /etc/nginx/sites-enabled/apelora.conf
rm -f /etc/nginx/sites-enabled/default
systemctl daemon-reload
nginx -t 2>&1 | tail -1
EOF
}
say "installing on $A"; install_on "$A" "$a" "$b" 100
say "installing on $B"; install_on "$B" "$b" "$a" 90
echo "set -a; . /etc/apelora/apelora.env; set +a; /usr/local/bin/apelora-control-plane migrate" | on "$A" | head -1
token=$(echo "set -a; . /etc/apelora/apelora.env; set +a; /usr/local/bin/apelora-control-plane token create --name two --role fabric-admin --expires-in-days 1 2>/dev/null" | on "$A" | tail -1)
[ -n "$token" ] || fail "no token"
for vm in "$A" "$B"; do echo 'systemctl enable --now apelora-control-plane 2>/dev/null
for _ in $(seq 1 30); do curl -fsk -o /dev/null -m 3 https://127.0.0.1:8080/api/v1/ready && break; sleep 1; done
curl -fsk -o /dev/null -m 3 https://127.0.0.1:8080/api/v1/ready || { journalctl -u apelora-control-plane -n 5 --no-pager -o cat; exit 1; }
systemctl reload-or-restart nginx; sleep 1
curl -fsk -o /dev/null -m 4 https://127.0.0.1/api/v1/ready || { curl -sk -m 4 -i https://127.0.0.1/api/v1/ready | head -20; tail -3 /var/log/nginx/error.log; exit 1; }
 systemctl enable --now keepalived 2>/dev/null; systemctl restart keepalived; systemctl is-active apelora-control-plane nginx keepalived | paste -sd" "' | on "$vm"; done
holder() { for vm in "$A" "$B"; do echo "ip -4 -o addr show $NIC | grep -q ' $ADDRESS/' && echo $vm || true" | on "$vm"; done | paste -sd' ' -; }
for _ in $(seq 1 20); do [ "$(holder)" = "$A" ] && break; sleep 1; done
[ "$(holder)" = "$A" ] || fail "the shared address is on '$(holder)', not on $A"
say "both run; $A has $ADDRESS"

cat > "$run/client.py" <<'EOF'
# Eight clients ask through the shared address until they are told to stop, a new connection when
# the last one failed. Prints one line a second: requests, failures, slowest.
import http.client, json, ssl, sys, threading, time
address, token, stop_at = sys.argv[1], open("/root/apelora-two.token").read().strip(), time.time() + float(sys.argv[2])
trust = ssl.create_default_context(cafile="/root/apelora-two.crt")
class Conn(http.client.HTTPSConnection):
    def connect(self):
        http.client.HTTPConnection.connect(self)
        self.sock = trust.wrap_socket(self.sock, server_hostname="console.example.internal")
seen, lock = [], threading.Lock()
def client(n):
    conn, turn = None, n
    while time.time() < stop_at:
        path, began, status = ("/api/v1/whoami", "/api/v1/applications", "/api/v1/jobs", "/")[turn % 4], time.time(), 0
        turn += 1
        try:
            conn = conn or Conn(address, 443, timeout=5)
            conn.request("GET", path, headers={"Host": "console.example.internal", "Authorization": "Bearer " + token})
            r = conn.getresponse(); r.read(); status = r.status
        except Exception as e:
            status = type(e).__name__; conn = None
        with lock: seen.append((began, time.time() - began, status))
        time.sleep(0.05)
threads = [threading.Thread(target=client, args=(n,)) for n in range(8)]
[t.start() for t in threads]; [t.join() for t in threads]
print(json.dumps(seen))
EOF
limactl copy "$run/client.py" "$CLIENT:/tmp/apelora-two-client.py"
limactl copy "$run/authority.crt" "$CLIENT:/tmp/apelora-two.crt"
printf '%s\n' "umask 077; mv /tmp/apelora-two-client.py /tmp/apelora-two.crt /root/; echo '$token' > /root/apelora-two.token" | on "$CLIENT"

say "clients start"
echo "python3 /root/apelora-two-client.py $ADDRESS 135" | on "$CLIENT" > "$run/seen.json" & clients=$!
now() { echo 'date +%s.%N' | on "$CLIENT"; }
steps=()
step() { # name, machine, command
  steps+=("$(now)|$1"); say "$1"
  [ -z "${2:-}" ] || echo "$3" | on "$2"
}
sleep 3
step "both run"; sleep 10
step "the control plane on the first machine is stopped" "$A" 'systemctl stop apelora-control-plane'; sleep 12
step "it starts again" "$A" 'systemctl start apelora-control-plane'; sleep 12
step "the control plane on the second machine is killed; systemd starts it again" "$B" 'systemctl kill -s KILL apelora-control-plane'; sleep 12
step "NGINX on the first machine is stopped" "$A" 'systemctl stop nginx'; sleep 15
[ "$(holder)" = "$B" ] || fail "the address is on '$(holder)', not on $B"
step "NGINX starts again and the address goes back" "$A" 'systemctl start nginx'; sleep 15
[ "$(holder)" = "$A" ] || fail "the address is on '$(holder)', not on $A"
# As if its network cable were pulled: nothing of Apelora's gets in or out, and nothing is refused.
step "the first machine is cut off" "$A" 'nft -f - <<X
table inet apelora_cut {
  chain i { type filter hook input priority -10; iifname "'"$NIC"'" tcp dport { 443, 8080 } drop; iifname "'"$NIC"'" tcp sport 8080 drop; ip protocol vrrp drop; }
  chain o { type filter hook output priority -10; oifname "'"$NIC"'" tcp sport { 443, 8080 } drop; oifname "'"$NIC"'" tcp dport 8080 drop; ip protocol vrrp drop; }
}
X'; sleep 20
echo "ip -4 -o addr show $NIC | grep -q ' $ADDRESS/'" | on "$B" || fail "$B did not take the address"
step "it is back" "$A" 'nft delete table inet apelora_cut'; sleep 10
wait "$clients"
printf '%s\n' "${steps[@]}" > "$run/steps"
python3 - "$run/seen.json" "$run/steps" <<'EOF'
import json, sys
seen = sorted(json.load(open(sys.argv[1])))
steps = [(float(t), name) for t, name in (l.rstrip("\n").split("|", 1) for l in open(sys.argv[2]))]
# How many seconds clients may be refused in each step: none while NGINX has a control plane to
# ask, and otherwise the time the address needs to move (three missed adverts, or two failed
# checks). When it goes back, each client loses the connection it had, once.
allowed = {"NGINX on the first machine is stopped": 10, "the first machine is cut off": 10}
once = {"NGINX starts again and the address goes back", "it is back"}
wrong = []
print("\n| What happened | Requests | Failed | Failures over | Slowest |\n|---|---|---|---|---|")
total = 0
for i, (start, name) in enumerate(steps):
    end = steps[i + 1][0] if i + 1 < len(steps) else float("inf")
    of = [s for s in seen if start <= s[0] < end]
    bad = [s for s in of if s[2] != 200]
    seconds = max(s[0] + s[1] for s in bad) - min(s[0] for s in bad) if bad else 0
    if not of or (len(bad) > 8 if name in once else seconds > allowed.get(name, 0)): wrong.append(name)
    span = f"{seconds:.1f} s" if bad else "none"
    print(f"| {name} | {len(of)} | {len(bad)} {sorted({str(s[2]) for s in bad}) if bad else ''} | {span} | {max((s[1] for s in of), default=0):.2f} s |")
sys.exit(f"\nFAILED: requests failed for too long, or none were made, while: {'; '.join(wrong)}" if wrong else 0)
EOF
say "PASSED"
