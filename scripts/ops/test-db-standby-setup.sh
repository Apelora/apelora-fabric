#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# db-standby.sh from start to finish on two servers (containers with Debian's PostgreSQL, TLS with
# an authority of their own): the setup, a lost standby, a lost first server, the promotion, and
# the old server that becomes the new standby; and what the script must refuse.
#
#   bash scripts/ops/test-db-standby-setup.sh
#
# Needs docker, and Debian's package mirrors. Everything is removed at the end.
set -euo pipefail
ops=$(cd "$(dirname "$0")" && pwd)
n=apelora-pair-$$
work=$(mktemp -d)
cleanup() {
  docker rm -fv "$n-a" "$n-b" >/dev/null 2>&1 || true
  docker network rm "$n" >/dev/null 2>&1 || true
  docker rmi "$n" >/dev/null 2>&1 || true
  rm -rf "$work"
}
trap cleanup EXIT
trap 'exit 130' INT TERM
fail() { echo "FAILED: $*" >&2; exit 1; }
step() { printf '\n== %s\n' "$*"; }
on() { local s=$1; shift; docker exec -i "$n-$s" "$@"; }
standby() { local s=$1; shift; on "$s" /opt/apelora/ops/db-standby.sh "$@"; }
sql() { on "$1" runuser -u postgres -- psql -XqAt -v ON_ERROR_STOP=1 -d "${3:-apelora}" -c "$2"; }
# <server> <words the refusal must have> <command...>
refuses() {
  local s=$1 words=$2 out; shift 2
  if out=$(standby "$s" "$@" 2>&1); then fail "db-standby.sh $* was not refused on $s: $out"; fi
  [[ $out == *"$words"* ]] || fail "db-standby.sh $* on $s says something else: $out"
  echo "refused as it should be: $(tail -1 <<<"$out" | cut -c1-150)"
}
eventually() { for _ in $(seq 1 60); do "$@" >/dev/null 2>&1 && return 0; sleep 0.5; done; return 1; }

docker build -q -t "$n" - >/dev/null <<'IMAGE'
FROM debian:trixie-slim
RUN apt-get update -qq && DEBIAN_FRONTEND=noninteractive apt-get install -y -qq postgresql openssl >/dev/null
CMD ["sleep", "infinity"]
IMAGE
for _ in $(seq 1 20); do
  docker network create --subnet "10.$((100 + RANDOM % 100)).$((RANDOM % 256)).$((RANDOM % 16 * 16))/28" "$n" >/dev/null 2>&1 && break
done
docker network inspect "$n" >/dev/null || fail "no network for the test"
for s in a b; do
  docker run -d --name "$n-$s" --hostname "db-$s" --network "$n" --network-alias "db-$s.test" -v "$ops":/opt/apelora/ops:ro "$n" >/dev/null
done

step "two servers with TLS, the first with a database"
on a sh -ec 'cd /tmp && openssl req -x509 -newkey rsa:2048 -nodes -keyout ca.key -out ca.crt -days 2 -subj "/CN=test authority" 2>/dev/null
  for s in a b; do
    openssl req -newkey rsa:2048 -nodes -keyout $s.key -out $s.csr -subj "/CN=db-$s.test" 2>/dev/null
    printf "subjectAltName=DNS:db-%s.test\nbasicConstraints=CA:FALSE\nextendedKeyUsage=serverAuth\n" $s >$s.ext
    openssl x509 -req -in $s.csr -CA ca.crt -CAkey ca.key -CAcreateserial -days 2 -extfile $s.ext -out $s.crt 2>/dev/null
  done'
for f in ca.crt a.crt a.key b.crt b.key; do docker cp -q "$n-a:/tmp/$f" "$work/$f"; done
for s in a b; do
  docker cp -q "$work/ca.crt" "$n-$s:/tmp/authority.crt"
  docker cp -q "$work/$s.crt" "$n-$s:/tmp/server.crt"
  docker cp -q "$work/$s.key" "$n-$s:/tmp/server.key"
  on "$s" sh -ec 'install -d /etc/apelora; install -m 0644 /tmp/authority.crt /etc/apelora/db-ca.crt
    install -d -m 0750 -o postgres -g postgres /etc/postgresql/tls
    install -m 0644 -o postgres -g postgres /tmp/server.crt /etc/postgresql/tls/server.crt
    install -m 0600 -o postgres -g postgres /tmp/server.key /etc/postgresql/tls/server.key
    pg_ctlcluster 17 main start'
done
refuses a "listens on this server only" allow-standby db-b.test
for s in a b; do
  on "$s" sh -ec 'printf "%s\n" "listen_addresses = '"'*'"'" "ssl = on" "ssl_cert_file = '"'/etc/postgresql/tls/server.crt'"'" "ssl_key_file = '"'/etc/postgresql/tls/server.key'"'" >/etc/postgresql/17/main/conf.d/tls.conf
    pg_ctlcluster 17 main restart'
done
sql a "CREATE DATABASE apelora" postgres
sql a "CREATE TABLE t (n int)"
refuses a "do NOT wait for a standby" status
refuses a "no standby is connected" require-standby
refuses a "no address here" allow-standby db-c.test
refuses b "is missing" become-standby db-a.test

step "the setup"
standby a allow-standby db-b.test
[[ $(on a stat -c '%U %a' /var/lib/postgresql/apelora-standby.pass) == "postgres 600" ]] || fail "the password file is open"
if on a sh -c 'grep -qF "$(cut -d: -f5 /var/lib/postgresql/apelora-standby.pass)" /var/log/postgresql/*.log'; then fail "the password is in the log"; fi
docker cp -q "$n-a:/var/lib/postgresql/apelora-standby.pass" "$work/pass"
docker cp -q "$work/pass" "$n-b:/tmp/pass"
on b install -m 0600 -o postgres -g postgres /tmp/pass /var/lib/postgresql/apelora-standby.pass
sql b "CREATE DATABASE precious" postgres
refuses b "databases of its own (precious)" become-standby db-a.test
sql b "DROP DATABASE precious" postgres
standby b become-standby db-a.test
sql a "INSERT INTO t VALUES (1)"
refuses a "Run: db-standby.sh require-standby" status
standby a require-standby
standby a status
standby b status
[[ $(sql b "SELECT string_agg(n::text, ',') FROM t") == 1 ]] || fail "the standby lacks the change"
refuses b "this server is a standby" require-standby
refuses b "still answers" promote --yes
refuses b "standby already" become-standby db-a.test

step "the standby is lost, and comes back"
on b pg_ctlcluster 17 main stop
refuses a "CHANGES WAIT" status
standby a go-on-alone
sql a "INSERT INTO t VALUES (2)"
on b pg_ctlcluster 17 main start
eventually standby b status || fail "the standby does not follow again"
standby a require-standby
sql a "INSERT INTO t VALUES (3)"

step "the first server is lost, and the standby takes over"
on a pg_ctlcluster 17 main stop -m immediate
refuses b "NOT connected" status
if standby b promote </dev/null >/dev/null 2>&1; then fail "promoted without anybody saying so"; fi
standby b promote --yes
sql b "INSERT INTO t VALUES (4)"
refuses b "takes changes already" promote --yes

step "the first server comes back, and becomes the standby"
on a pg_ctlcluster 17 main start
refuses b "its data is the newer" become-standby db-a.test --replace
refuses a "databases of its own" become-standby db-b.test
# A copy that fails leaves the server as it was.
on b pg_ctlcluster 17 main stop
refuses a "does not let this server copy it" become-standby db-b.test --replace
on b pg_ctlcluster 17 main start
[[ $(sql a "SELECT string_agg(n::text, ',' ORDER BY n) FROM t") == 1,2,3 ]] || fail "the old server's data was touched"
standby a become-standby db-b.test --replace
standby b require-standby
sql b "INSERT INTO t VALUES (5)"
standby a status
standby b status
[[ $(sql a "SELECT string_agg(n::text, ',' ORDER BY n) FROM t") == 1,2,3,4,5 ]] || fail "the new standby lacks changes"

step "and back again, on purpose"
on b pg_ctlcluster 17 main stop
standby a promote --yes
[[ $(sql a "SELECT string_agg(n::text, ',' ORDER BY n) FROM t") == 1,2,3,4,5 ]] || fail "a planned switch lost a change"
standby b become-standby db-a.test --replace
standby a require-standby
standby a status
printf '\nPASSED\n'
