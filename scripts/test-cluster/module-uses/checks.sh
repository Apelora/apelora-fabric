# SPDX-License-Identifier: AGPL-3.0-only
# shellcheck shell=bash disable=SC2089,SC2090
# Runs on a cluster member as root (module-uses.sh sends it there): uses every module of the
# application `module-uses` the way another module would. What a person outside sees is checked by
# module-uses.sh itself, from the server that holds the network's gateway.
# Arguments: <incus project> <round: first|again>. `again` expects the data of the first round.
# Environment: PGFILE, a file with the database's password. Prints PASS or FAIL per check.
set -u
P=$1 ROUND=$2 A=module-uses
failed=0
after=; [ "$ROUND" = again ] && after=" after the restart"
check() { if [ "$2" = "$3" ]; then echo "PASS  $1"; else echo "FAIL  $1: expected '$3', got '$(printf %s "$2" | tr '\n' ' ' | cut -c1-160)'"; failed=1; fi; }
has() { case $2 in *"$3"*) echo "PASS  $1" ;; *) echo "FAIL  $1: no '$3' in '$(printf %s "$2" | tr '\n' ' ' | cut -c1-200)'"; failed=1 ;; esac; }
in_() { local i=$1; shift; timeout 90 incus exec --project "$P" "$A-$i" -- sh -c "$*" </dev/null 2>&1; }
desk() { in_ debian-01 "$*"; }
# The variable that holds a module's address, as a program inside the desk reads it.
svc() { echo "\$APELORA_SERVICE_$(echo "$1" | tr a-z- A-Z_)"; }

# --- packages, from the distributions' own servers (internet setting: Web and DNS)
tools() { desk 'which redis-cli psql python3 curl >/dev/null || { apt-get -qq update && DEBIAN_FRONTEND=noninteractive apt-get -qq -y install redis-tools postgresql-client python3 curl; } >/dev/null 2>&1; which redis-cli psql python3 curl | wc -l'; }
serve='page="import urllib.request as u; print(u.urlopen(\"http://127.0.0.1:8080\", timeout=3).status)"; mkdir -p /srv/www; echo "a page of this module" > /srv/www/index.html; python3 -c "$page" 2>/dev/null || { cd /srv/www; setsid nohup python3 -m http.server 8080 >/dev/null 2>&1 & sleep 2; python3 -c "$page"; }'
system() { # <module> <install command>
  local out; out=$(in_ "$1" "command -v python3 >/dev/null || { $2; } >/tmp/install.log 2>&1 || tail -2 /tmp/install.log; $serve")
  check "$1 installs a package and serves a page on the port added to it" "$(echo "$out" | tail -1)" 200
}
export -f system in_ check
export P A serve failed
# Incus lists a virtual machine as Running before its guest answers; a person waits for it too.
began=$SECONDS; booted=no
for _ in $(seq 60); do
  incus exec --project "$P" "$A-linux-base-01" -- true </dev/null 2>/dev/null && { booted=yes; break; }
  sleep 5
done
check "linux-base-01, a virtual machine, answers within five minutes (after $((SECONDS - began)) s)" "$booted" yes
desk_tools=$(mktemp); tools > "$desk_tools" &
t=$(mktemp -d)
apt='for i in 1 2 3; do apt-get -qq update && break; sleep 3; done; DEBIAN_FRONTEND=noninteractive apt-get -qq -y install python3'
system ubuntu-01 "$apt" > "$t/1" &
system linux-base-01 "$apt" > "$t/2" &
system alpine-01 'apk add -q python3' > "$t/3" &
system rocky-01 'dnf -q -y install python3' > "$t/4" &
system almalinux-01 'dnf -q -y install python3' > "$t/5" &
system fedora-01 'dnf -q -y install python3' > "$t/6" &
system opensuse-01 'zypper -q -n install python3' > "$t/7" &
wait
cat "$t"/*; check "debian-01 installs client programs from its distribution" "$(tail -1 "$desk_tools")" 4
grep -q ^FAIL "$t"/* && failed=1

# --- every service, used from the desk over the cable to it
for m in ubuntu linux-base alpine rocky almalinux fedora opensuse; do
  check "debian reads the page of $m over its cable" "$(desk "curl -s -m 5 http://$(svc $m-01):8080/ | grep -c 'a page of this module'")" 1
done
r="redis-cli -h $(svc valkey-01)"
[ "$ROUND" = first ] && check "valkey stores a value" "$(desk "$r set greeting hello")" OK
check "valkey returns it$after" "$(desk "$r get greeting")" hello
mc='import os,socket,sys; s=socket.create_connection((os.environ["APELORA_SERVICE_MEMCACHED_01"],11211),5); s.sendall(b"set k 0 60 5\r\nhello\r\nget k\r\n"); import time; time.sleep(.5); print("hello" in s.recv(400).decode())'
check "memcached keeps a value for a minute" "$(desk "python3 -c '$mc'")" True
nats='import os,socket,time; s=socket.create_connection((os.environ["APELORA_SERVICE_NATS_01"],4222),5); s.recv(4096); s.sendall(b"CONNECT {\"verbose\":false}\r\nSUB orders 1\r\nPUB orders 5\r\nhello\r\nPING\r\n"); time.sleep(.5); print("MSG orders 1 5" in s.recv(4096).decode())'
check "nats delivers a message" "$(desk "python3 -c '$nats'")" True
q() { incus exec --project "$P" "$A-debian-01" --env PGPASSWORD="$(cat "$PGFILE")" -- sh -c "psql -h $(svc postgresql-01) -U postgres -d ${DB:-app} -tAc \"$1\"" </dev/null 2>&1; }
DB=$(incus config get --project "$P" $A-postgresql-01 environment.POSTGRES_DB)
[ "$ROUND" = first ] && q "create table if not exists orders(item text); truncate orders; insert into orders values ('pear')" >/dev/null
check "postgresql signs the desk in and returns the order$after" "$(q 'select item from orders')" pear
has "blackbox exporter checks the website for the desk" "$(desk "curl -s -m 9 \"http://$(svc blackbox-exporter-01):9115/probe?module=http_2xx&target=http://$(incus config get --project "$P" $A-blackbox-exporter-01 environment.APELORA_SERVICE_NGINX_02)\"")" "probe_success 1"

# --- metrics and alerts
hook='from http.server import *
class H(BaseHTTPRequestHandler):
    def do_GET(s): s.send_response(200); s.end_headers()
    def do_POST(s):
        open("/tmp/alerts","ab").write(s.rfile.read(int(s.headers["Content-Length"]))+b"\n"); s.send_response(200); s.end_headers()
    def log_message(s,*a): pass
HTTPServer(("",9000),H).serve_forever()'
desk "curl -s -m 2 http://127.0.0.1:9000/ || { setsid nohup python3 -c '$hook' >/dev/null 2>&1 & }" >/dev/null
up=$(in_ prometheus-01 'wget -qO- "http://localhost:9090/api/v1/query?query=up"')  # Prometheus's own path; api-check: ignore
has "prometheus reads alertmanager" "$up" '"job":"alertmanager-01"'
has "prometheus reads the blackbox exporter" "$up" '"job":"blackbox-exporter-01"'
check "both answer, and valkey, which has no exporter, does not" "$(echo "$up" | jq -rc '[.data.result[] | select(.metric.job != "self") | .metric.job + "=" + .value[1]] | sort | join(" ")')" "alertmanager-01=1 blackbox-exporter-01=1 valkey-01=0"
for _ in $(seq 24); do got=$(desk 'grep -c MetricsNotAnswering /tmp/alerts 2>/dev/null'); [ "${got:-0}" -gt 0 ] 2>/dev/null && break; sleep 5; done
[ "$ROUND" = first ] && has "the alert travels from prometheus through alertmanager to the desk" "$(desk 'head -c 400 /tmp/alerts')" MetricsNotAnswering

# --- what no cable allows is refused
closed() { in_ "$1" "timeout 4 bash -c '</dev/tcp/$2/$3' 2>/dev/null && echo open || echo refused" | tail -1; }
ip() { incus list --project "$P" "^$A-$1\$" -f csv -c 4 | grep -oE '10\.[0-9.]+' | head -1; }
check "ubuntu, without a cable, cannot reach valkey" "$(closed ubuntu-01 "$(ip valkey-01)" 6379)" refused
check "ubuntu, without a cable, cannot reach postgresql" "$(closed ubuntu-01 "$(ip postgresql-01)" 5432)" refused
check "debian cannot reach ubuntu on a port without a cable (22)" "$(closed debian-01 "$(ip ubuntu-01)" 22)" refused
check "nginx, whose internet setting is None, cannot reach the internet" "$(closed nginx-01 1.1.1.1 443)" refused
check "debian, whose setting is Web and DNS, can" "$(closed debian-01 1.1.1.1 443)" open
check "debian cannot use another internet port (25)" "$(closed debian-01 1.1.1.1 25)" refused
check "the resolver answers the name of a module" "$(desk 'getent hosts module-uses-valkey-01 valkey-01 | grep -c .')" 1
exit $failed
