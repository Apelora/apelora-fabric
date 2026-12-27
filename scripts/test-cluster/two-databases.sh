#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# The guide "A standby for Apelora's database" on two lab machines: on each a PostgreSQL server
# (Debian's package, TLS), a control plane and a worker (systemd units). Clients on a third
# machine read, create applications and deploy real instances throughout, while:
#   1. the standby is lost and comes back;
#   2. the first machine is cut off from the other and from the clients, but still reaches Incus,
#      so that its worker could do harm. The standby is promoted; the first machine comes back and
#      becomes the standby;
#   3. PostgreSQL on the second machine is killed, and the first machine's is promoted.
# At the end every accepted change must be there, and each deployed instance exactly once.
#
#   bash scripts/test-cluster/two-databases.sh          # print the plan, change nothing
#   APPLY=1 bash scripts/test-cluster/two-databases.sh  # install, test, remove everything
#
# Needs the test cluster, docker (builds the Linux programs from this checkout), jq and openssl.
# The two machines must not have Apelora or PostgreSQL yet: both are removed at the end. It takes
# the Apelora plane of the project over (ADR 0027), like the other drills.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../.." && pwd)
# shellcheck source=scripts/test-cluster/guard.sh
source "$here/guard.sh"
no_arguments "$@"
A=${LAB_FIRST_VM:-apelora-incus-3} B=${LAB_SECOND_VM:-apelora-incus-4} CLIENT=${LAB_CLIENT_VM:-apelora-incus-2}
NIC=${LAB_NIC:-eth0}
DIR=${APELORA_TEST_DIR:-$HOME/.config/apelora/test-cluster}
IMAGE_ALIAS=${LAB_IMAGE:-alpine/3.24}
# shellcheck disable=SC1091
source "$DIR/env"

say() { printf '%s %s\n' "$(date +%T)" "$*"; }
fail() { say "FAIL  $*"; exit 1; }
on() { limactl shell --workdir / "$1" sudo bash -s; }   # script on stdin
ip_of() { echo "ip -4 -o addr show $NIC scope global | awk '{print \$4}' | cut -d/ -f1 | head -1" | on "$1"; }
incus_() { limactl shell --workdir / apelora-incus sudo incus "$@" </dev/null; }

a=$(ip_of "$A") b=$(ip_of "$B") c=$(ip_of "$CLIENT")
say "plan: PostgreSQL, control plane and worker on $A ($a, db-a) and $B ($b, db-b), clients on $CLIENT ($c), instances pair-* in the project apelora; all of it removed at the end"
for vm in "$A" "$B"; do
  echo 'for p in /etc/apelora /etc/postgresql /var/lib/postgresql /usr/local/bin/apelora-control-plane; do [ ! -e "$p" ] || { echo "$p"; exit 1; }; done; ! getent passwd apelora postgres' | on "$vm" >/dev/null \
    || fail "$vm already has Apelora or PostgreSQL; this drill would remove them"
done
! grep -q '^pair-' <<<"$(incus_ list --project apelora -c n -f csv)" || fail "the project apelora already has pair-* instances"
[ "${APPLY:-0}" = 1 ] || { say "nothing was changed; APPLY=1 runs it"; exit 0; }
no_installed_worker

run=$(mktemp -d -t apelora-pair)
cleanup() {
  set +e
  say "cleanup"
  for vm in "$A" "$B"; do
    echo 'nft delete table inet apelora_cut 2>/dev/null
systemctl disable --now apelora-control-plane apelora-deployment-worker 2>/dev/null
rm -rf /etc/systemd/system/apelora-control-plane.service /etc/systemd/system/apelora-deployment-worker.service /etc/apelora /opt/apelora /usr/local/bin/apelora-control-plane /usr/local/bin/apelora-deployment-worker
systemctl daemon-reload; systemctl reset-failed 2>/dev/null
DEBIAN_FRONTEND=noninteractive apt-get purge -yqq --autoremove "postgresql*" ssl-cert >/dev/null 2>&1
rm -rf /etc/postgresql /etc/postgresql-common /var/lib/postgresql /var/log/postgresql
sed -i "/ # apelora-pair$/d" /etc/hosts
userdel apelora 2>/dev/null; userdel postgres 2>/dev/null' | on "$vm"
  done
  echo 'rm -f /root/apelora-pair-*; rm -f /tmp/apelora-pair-*' | on "$CLIENT"
  incus_ list --project apelora -c n -f csv | grep '^pair-' | while read -r i; do incus_ delete --project apelora --force "$i"; done
  if [ -n "${KEEP_LOGS:-}" ]; then say "logs: $run"; rm -f "$run"/*.key "$run"/*.env "$run"/*.pass; else rm -rf "$run"; fi
}
trap cleanup EXIT
trap 'exit 130' INT TERM
umask 077

say "building the programs for Linux"
docker run --rm -v "$repo":/src:ro -v apelora-linux-target:/target -v apelora-linux-cargo:/usr/local/cargo/registry -v "$run":/out \
  -w /src -e CARGO_TARGET_DIR=/target rust:1.99.1-slim-trixie bash -c \
  'cargo build -q --release --locked -p apelora-control-plane -p apelora-deployment-worker && cp /target/release/apelora-control-plane /target/release/apelora-deployment-worker /out/'

# (named_curve and sha256: see two-control-planes.sh.)
curve=(-newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -pkeyopt ec_param_enc:named_curve -nodes)
openssl req -x509 -sha256 "${curve[@]}" -days 2 -subj "/CN=Apelora lab authority" \
  -config <(printf '[req]\ndistinguished_name=dn\nx509_extensions=ca\n[dn]\n[ca]\nbasicConstraints=critical,CA:TRUE\nkeyUsage=critical,keyCertSign\nsubjectKeyIdentifier=hash\n') \
  -keyout "$run/authority.key" -out "$run/authority.crt" 2>/dev/null
certificate() { # file, names
  openssl req "${curve[@]}" -subj "/CN=$1" -keyout "$run/$1.key" -out "$run/$1.csr" 2>/dev/null
  openssl x509 -req -sha256 -in "$run/$1.csr" -CA "$run/authority.crt" -CAkey "$run/authority.key" -CAcreateserial -days 2 \
    -extfile <(printf 'subjectAltName=%s\nbasicConstraints=CA:FALSE\nextendedKeyUsage=serverAuth\nauthorityKeyIdentifier=keyid\n' "$2") -out "$run/$1.crt" 2>/dev/null
}
certificate db-a DNS:db-a.example.internal
certificate db-b DNS:db-b.example.internal
certificate api DNS:api.example.internal
owner_password=$(openssl rand -hex 24) password=$(openssl rand -hex 24)
tls='?sslmode=verify-full&sslrootcert=/etc/apelora/db-ca.crt'
servers=db-a.example.internal:5432,db-b.example.internal:5432
cat > "$run/apelora.env" <<EOF
DATABASE_URL="postgres://apelora_service:$password@$servers/apelora$tls"
APELORA_DATABASE_MIGRATE_ON_START=0
APELORA_INCUS_URL=https://$a:8443,https://$b:8443,https://$c:8443
APELORA_INCUS_CLIENT_CERT=/etc/apelora/deploy.crt
APELORA_INCUS_CLIENT_KEY=/etc/apelora/deploy.key
APELORA_INCUS_SERVER_CERT=/etc/apelora/cluster.crt
APELORA_INCUS_TLS_SERVER_NAME=$APELORA_INCUS_TLS_SERVER_NAME
APELORA_PLANE_PROJECT=apelora
EOF
cat > "$run/control-plane.env" <<EOF
APELORA_API_ADDR=0.0.0.0:8080
APELORA_TLS_CERT=/etc/apelora/tls/api.crt
APELORA_TLS_KEY=/etc/apelora/tls/api.key
APELORA_DEPLOY_PROJECTS=apelora
EOF
cat > "$run/migrate.env" <<EOF
DATABASE_URL="postgres://apelora:$owner_password@$servers/apelora$tls"
APELORA_DATABASE_SERVICE_ROLE=apelora_service
EOF

install_on() { # machine, its address, its database name
  local stage
  stage=$(limactl shell --workdir / "$1" mktemp -d /tmp/apelora-pair.XXXXXXXX)
  for f in apelora-control-plane apelora-deployment-worker apelora.env control-plane.env migrate.env api.crt api.key authority.crt "$3.crt" "$3.key"; do limactl copy "$run/$f" "$1:$stage/$f"; done
  limactl copy "$repo/scripts/ops/db-standby.sh" "$1:$stage/db-standby.sh"
  for u in apelora-control-plane apelora-deployment-worker; do limactl copy "$repo/infra/systemd/$u.service" "$1:$stage/$u.service"; done
  limactl copy "$DIR/client.crt" "$1:$stage/deploy.crt"
  limactl copy "$DIR/client.key" "$1:$stage/deploy.key"
  limactl copy "$DIR/server.crt" "$1:$stage/cluster.crt"
  on "$1" <<EOF
set -euo pipefail
cd $stage
trap 'rm -rf $stage' EXIT
export DEBIAN_FRONTEND=noninteractive
printf '%s\n' '$a db-a.example.internal # apelora-pair' '$b db-b.example.internal # apelora-pair' >> /etc/hosts
apt-get update -qq
apt-get install -yqq postgresql curl >/dev/null 2>&1
useradd --system --no-create-home --shell /usr/sbin/nologin apelora
install -d -m 0755 /etc/apelora /etc/apelora/tls /opt/apelora/ops
install -m 0755 apelora-control-plane apelora-deployment-worker /usr/local/bin/
install -m 0755 db-standby.sh /opt/apelora/ops/
install -m 0600 apelora.env control-plane.env migrate.env /etc/apelora/
install -o root -g apelora -m 0640 deploy.crt deploy.key cluster.crt /etc/apelora/
install -m 0644 authority.crt /etc/apelora/db-ca.crt
install -o root -g apelora -m 0640 api.key /etc/apelora/tls/
install -m 0644 api.crt /etc/apelora/tls/
install -m 0644 apelora-control-plane.service apelora-deployment-worker.service /etc/systemd/system/
install -d -m 0750 -o postgres -g postgres /etc/postgresql/tls
install -m 0644 -o postgres -g postgres $3.crt /etc/postgresql/tls/server.crt
install -m 0600 -o postgres -g postgres $3.key /etc/postgresql/tls/server.key
cat > /etc/postgresql/17/main/conf.d/apelora.conf <<X
listen_addresses = 'localhost,$2'
ssl = on
ssl_cert_file = '/etc/postgresql/tls/server.crt'
ssl_key_file = '/etc/postgresql/tls/server.key'
X
for from in $a $b; do echo "hostssl    apelora    apelora,apelora_service    \$from/32    scram-sha-256" >> /etc/postgresql/17/main/pg_hba.conf; done
systemctl daemon-reload
systemctl restart postgresql
EOF
}
say "installing on $A"; install_on "$A" "$a" db-a
say "installing on $B"; install_on "$B" "$b" db-b

standby() { echo "/opt/apelora/ops/db-standby.sh $2" | on "$1"; }
sql() { echo "runuser -u postgres -- psql -XqAt -v ON_ERROR_STOP=1 -d apelora <<'X'
$2
X" | on "$1"; }
say "the database, and its standby"
on "$A" <<EOF
runuser -u postgres -- psql -Xq -v ON_ERROR_STOP=1 <<X
CREATE ROLE apelora LOGIN PASSWORD '$owner_password';
CREATE ROLE apelora_service LOGIN PASSWORD '$password';
CREATE DATABASE apelora OWNER apelora;
X
EOF
standby "$A" "allow-standby db-b.example.internal" >/dev/null
echo 'cat /var/lib/postgresql/apelora-standby.pass' | on "$A" > "$run/standby.pass"
echo "umask 077; cat > /var/lib/postgresql/apelora-standby.pass <<'X'
$(cat "$run/standby.pass")
X
chown postgres:postgres /var/lib/postgresql/apelora-standby.pass" | on "$B"
standby "$B" "become-standby db-a.example.internal"
standby "$A" require-standby

echo "set -a; . /etc/apelora/migrate.env; set +a; /usr/local/bin/apelora-control-plane migrate" | on "$A" | head -1
apelora() { echo "set -a; . /etc/apelora/apelora.env; set +a; /usr/local/bin/apelora-control-plane $1" | on "$A"; }
apelora "plane advance --take-over" | tail -1
token=$(apelora "token create --name pair --role fabric-admin --expires-in-days 1 2>/dev/null" | tail -1)
[ -n "$token" ] || fail "no token"
environment=$(sql "$A" "SELECT id FROM environments WHERE incus_project = 'apelora' ORDER BY created_at LIMIT 1")
[ -n "$environment" ] || fail "no environment for the project apelora"
for vm in "$A" "$B"; do echo 'systemctl enable --now apelora-control-plane apelora-deployment-worker 2>/dev/null
for _ in $(seq 1 30); do curl -fsk -o /dev/null -m 3 https://127.0.0.1:8080/api/v1/ready && break; sleep 1; done
curl -fsk -o /dev/null -m 3 https://127.0.0.1:8080/api/v1/ready || { journalctl -u apelora-control-plane -n 5 --no-pager -o cat; exit 1; }
systemctl is-active apelora-control-plane apelora-deployment-worker | paste -sd" "' | on "$vm"; done

cat > "$run/client.py" <<'EOF'
# Three clients read, three create applications and one deploys a real instance every few seconds,
# until /root/apelora-pair-stop exists. As the example web server does, a client goes to the other
# control plane when one cannot be reached, and leaves that one alone for ten seconds. A change
# that failed is sent again: the same name, or the same key.
import http.client, json, os, socket, ssl, sys, threading, time, uuid
planes, environment, image = sys.argv[1].split(","), sys.argv[2], sys.argv[3]
token = open("/root/apelora-pair-token").read().strip()
trust = ssl.create_default_context(cafile="/root/apelora-pair-ca.crt")
seen, kept, lock, away = [], {"create": [], "deploy": []}, threading.Lock(), {}
running = lambda: not os.path.exists("/root/apelora-pair-stop")
class Conn(http.client.HTTPSConnection):
    def connect(self):
        self.sock = trust.wrap_socket(socket.create_connection((self.host, 8080), 3), server_hostname="api.example.internal")
        self.sock.settimeout(60)
def ask(kind, n, method, path, headers={}, data=None):
    began, status = time.time(), 0
    order = sorted((planes[n % 2], planes[1 - n % 2]), key=lambda p: away.get(p, 0) > time.time())
    for plane in order:
        c = Conn(plane, 8080)
        try: c.connect()
        except OSError: away[plane] = time.time() + 10; continue
        try:
            c.request(method, "/api/v1" + path, data and json.dumps(data), {"Host": "api.example.internal", "Authorization": "Bearer " + token, "Content-Type": "application/json", **headers})
            r = c.getresponse(); r.read(); status = r.status
        except Exception: away[plane] = time.time() + 10
        break
    with lock: seen.append((began, time.time() - began, kind, status))
    return status
def reader(n):
    turn = 0
    while running():
        turn += 1
        ask("read", n, "GET", ("/whoami", "/applications", "/jobs", "/health/components")[turn % 4])
        time.sleep(0.1)
def until_accepted(kind, n, name, good, *request):
    while running():
        if ask(kind, n, *request) in good:
            with lock: kept[kind].append(name)
            return
        time.sleep(0.5)
def creator(n):
    turn = 0
    while running():
        turn += 1
        name = f"kept-{n}-{turn}"
        # 409: an earlier try whose answer was lost.
        until_accepted("create", n, name, (201, 409), "POST", "/applications", {}, {"name": name, "environmentId": environment})
        time.sleep(0.5)
def deployer(n):
    turn = 0
    while running():
        turn += 1
        name = f"pair-{turn}"
        body = {"project": "apelora", "document": {"apiVersion": "fabric.apelora/v1alpha1", "kind": "ApplicationAssembly"}, "modules": [{"module": "web", "replicas": 1,
            "availability": "stateless", "spec": {"project": "", "name": "", "kind": "container", "start": True,
            "source": {"protocol": "simplestreams", "server": "https://images.linuxcontainers.org", "alias": image}}}]}
        until_accepted("deploy", n, name, (200, 202), "POST", f"/applications/{name}/deployments", {"Idempotency-Key": str(uuid.uuid5(uuid.NAMESPACE_URL, name))}, body)
        time.sleep(6)
threads = [threading.Thread(target=t, args=(n,)) for n, t in enumerate([reader] * 3 + [creator] * 3 + [deployer])]
[t.start() for t in threads]; [t.join() for t in threads]
print(json.dumps({"seen": seen, "kept": kept}))
EOF
limactl copy "$run/client.py" "$CLIENT:/tmp/apelora-pair-client.py"
limactl copy "$run/authority.crt" "$CLIENT:/tmp/apelora-pair-ca.crt"
printf '%s\n' "umask 077; mv /tmp/apelora-pair-client.py /tmp/apelora-pair-ca.crt /root/; echo '$token' > /root/apelora-pair-token; rm -f /root/apelora-pair-stop" | on "$CLIENT"

say "clients start"
echo "python3 /root/apelora-pair-client.py $a,$b $environment $IMAGE_ALIAS" | on "$CLIENT" > "$run/seen.json" & clients=$!
now() { echo 'date +%s.%N' | on "$CLIENT"; }
steps=()
step() { steps+=("$(now)|$1"); say "$1"; [ -z "${2:-}" ] || echo "$3" | on "$2"; }
# As if its cables to the other machine and to the clients were pulled. Incus stays in reach.
cut='nft -f - <<X
table inet apelora_cut {
  chain i { type filter hook input priority -10; iifname "'$NIC'" tcp dport { 5432, 8080 } drop; iifname "'$NIC'" tcp sport 5432 drop; }
  chain o { type filter hook output priority -10; oifname "'$NIC'" tcp sport { 5432, 8080 } drop; oifname "'$NIC'" tcp dport 5432 drop; }
}
X'
sleep 3
step "all run"; sleep 20
step "the standby is stopped" "$B" 'systemctl stop postgresql'; sleep 25
standby "$A" status && fail "status finds nothing wrong without the standby"
step "it starts again" "$B" 'systemctl start postgresql'; sleep 20
standby "$A" status
step "the first machine is cut off, except from Incus" "$A" "$cut"; sleep 15
step "the standby is promoted"; standby "$B" "promote --yes"; sleep 60
cut_from=$(echo 'journalctl -u apelora-deployment-worker --since "-75s" --no-pager -o cat' | on "$A")
if grep -q 'job: succeeded' <<<"$cut_from"; then fail "the worker on the machine that was cut off finished jobs"; fi
say "the worker on the machine that was cut off finished nothing in the last 75 s"
step "the first machine is back" "$A" 'nft delete table inet apelora_cut'; sleep 20
step "it becomes the standby"; standby "$A" "become-standby db-b.example.internal --replace"; standby "$B" require-standby; sleep 20
step "PostgreSQL on the second machine is killed" "$B" 'systemctl kill -s KILL postgresql@17-main'; sleep 5
step "the first machine's PostgreSQL is promoted"; standby "$A" "promote --yes"; sleep 45
echo 'touch /root/apelora-pair-stop' | on "$CLIENT"
wait "$clients"
printf '%s\n' "${steps[@]}" > "$run/steps"
for _ in $(seq 1 40); do [ "$(sql "$A" "SELECT count(*) FROM jobs WHERE status IN ('pending', 'running')")" = 0 ] && break; sleep 3; done
sql "$A" "SELECT name FROM applications" > "$run/applications"
sql "$A" "SELECT payload->>'name', status, attempts FROM jobs WHERE kind = 'instance.create'" > "$run/jobs"
incus_ list --project apelora -c ns -f csv | grep '^pair-' > "$run/instances" || true
for vm in "$A" "$B"; do
  echo "$vm: $(echo "journalctl --since @${steps[0]%%[.|]*} -u apelora-control-plane -u apelora-deployment-worker --no-pager -o cat" | on "$vm" | grep -c 'to start again on the new database server') times a service started again on the other server"
  [ -z "${KEEP_LOGS:-}" ] || echo 'journalctl -u apelora-control-plane -u apelora-deployment-worker -u postgresql@17-main --no-pager -o short-precise' | on "$vm" > "$run/$vm.log"
done
python3 - "$run" <<'EOF'
import json, sys
run = sys.argv[1]
r = json.load(open(run + "/seen.json")); seen = sorted(r["seen"])
steps = [(float(t), name) for t, name in (l.rstrip("\n").split("|", 1) for l in open(run + "/steps"))]
good = lambda s: s[3] in (200, 201, 202, 409)
def gap(kind, start, end):  # the longest time without an answer to one kind of request
    done = sorted(s[0] + s[1] for s in seen if s[2] == kind and good(s) and start <= s[0] + s[1] < end)
    marks = [start] + done + ([end] if end != float("inf") else [])
    return max((b - a for a, b in zip(marks, marks[1:])), default=0)
print("\n| What happened | Reads (failed) | Longest without reading | Applications created (refused) | Longest without one | Deployments accepted |\n|---|---|---|---|---|---|")
for i, (start, name) in enumerate(steps):
    end = steps[i + 1][0] if i + 1 < len(steps) else float("inf")
    of = lambda kind, ok: sum(1 for s in seen if s[2] == kind and good(s) == ok and start <= s[0] + s[1] < end)
    print(f"| {name} | {of('read', True)} ({of('read', False)}) | {gap('read', start, end):.1f} s | {of('create', True)} ({of('create', False)}) | {gap('create', start, end):.1f} s | {of('deploy', True)} |")
at = {name: t for t, name in steps}
def back(kind, since): return min((s[0] + s[1] for s in seen if s[2] == kind and good(s) and s[0] > since), default=float("inf")) - since
for name in ("the standby is promoted", "the first machine's PostgreSQL is promoted"):
    print(f"After \"{name}\": reading after {back('read', at[name]):.1f} s, a change after {back('create', at[name]):.1f} s")
applications = {l.strip() for l in open(run + "/applications")}
jobs = [l.strip().split("|") for l in open(run + "/jobs") if l.strip()]
instances = [l.strip().split(",") for l in open(run + "/instances") if l.strip()]
created, deployed = r["kept"]["create"], r["kept"]["deploy"]
lost = [n for n in created + deployed if n not in applications]
unfinished = [j for j in jobs if j[1] != "succeeded"]
of = lambda app: [i for i in instances if i[0].startswith(app + "-web")]
wrong = [n for n in deployed if len(of(n)) != 1 or of(n)[0][1] != "RUNNING"]
strangers = [i[0] for i in instances if not any(i[0].startswith(n + "-web") for n in applications)]
print(f"{len(created)} applications created and {len(deployed)} deployed: {len(lost)} lost; {len(jobs)} instance jobs, {len(unfinished)} not finished {unfinished[:3]}, {sum(int(j[2]) > 1 for j in jobs)} needed a second try; {len(instances)} instances, {len(wrong)} deployments without exactly one running {wrong[:3]}, {len(strangers)} instances that nobody asked for {strangers[:3]}")
alone = [s for s in seen if s[2] == "read" and at["the standby is stopped"] + 6 < s[0] < at["it starts again"] and (not good(s) or s[1] > 2)]
if alone: print(f"{len(alone)} reads failed or waited while the standby was stopped")
if lost or unfinished or wrong or strangers or alone or not deployed or back("create", at[steps[-1][1]]) == float("inf"): sys.exit("FAILED")
EOF
say "PASSED"
