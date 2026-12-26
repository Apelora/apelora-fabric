#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# A first PostgreSQL server and its synchronous standby, two control planes with both in
# DATABASE_URL, and clients that read or deploy without a pause (docs/design/database-standby.md).
# The standby is lost and comes back: changes wait for it and are then refused; reading must go on. Then the first
# server's host vanishes and the standby is promoted. Every deployment that was accepted must be
# on the new server, once.
#
#   bash scripts/ops/test-db-standby.sh
#
# Everything runs in containers on a network of their own, with the simulated cluster, and is
# removed at the end. Needs docker. Builds the Linux program from this checkout.
set -euo pipefail

repo=$(cd "$(dirname "$0")/../.." && pwd)
n=apelora-standby-$$
password=standby-test-only
pg=${POSTGRES_IMAGE:-postgres:18-alpine}
run=$(mktemp -d)
say() { printf '%s %s\n' "$(date +%T)" "$*"; }
sql() { docker exec "$n-$1" psql -U apelora -d apelora -qAtc "$2"; }
cleanup() {
  docker rm -fv "$n-db1" "$n-db2" "$n-cp1" "$n-cp2" "$n-clients" >/dev/null 2>&1 || true
  docker network rm "$n" >/dev/null 2>&1 || true
  rm -rf "$run"
}
trap cleanup EXIT
trap 'exit 130' INT TERM

say "building the control plane for Linux"
docker run --rm -v "$repo":/src:ro -v apelora-linux-target:/target -v apelora-linux-cargo:/usr/local/cargo/registry -v "$run":/out \
  -w /src -e CARGO_TARGET_DIR=/target rust:1.99.1-slim-trixie bash -c \
  'cargo build -q --release --locked -p apelora-control-plane && cp /target/release/apelora-control-plane /out/' 2>&1 | grep -v '^info:' || true

# A range of its own: Docker's default ones run out on a machine with many projects.
for _ in $(seq 1 20); do
  docker network create --subnet "10.$((100 + RANDOM % 100)).$((RANDOM % 256)).$((RANDOM % 16 * 16))/28" "$n" >/dev/null 2>&1 && break
done
docker network inspect "$n" >/dev/null || { say "FAILED: no network for the drill"; exit 1; }
ready() {
  for _ in $(seq 1 120); do docker exec "$n-$1" pg_isready -q -h 127.0.0.1 -U apelora 2>/dev/null && return; sleep 0.5; done
  docker logs --tail 20 "$n-$1"; exit 1
}
docker run -d --name "$n-db1" --network "$n" -e POSTGRES_USER=apelora -e POSTGRES_PASSWORD="$password" "$pg" >/dev/null
ready db1
docker exec "$n-db1" sh -c 'echo "host replication apelora all scram-sha-256" >>"$PGDATA/pg_hba.conf"'
sql db1 "SELECT pg_reload_conf()" >/dev/null
docker run -d --name "$n-db2" --network "$n" -e PGPASSWORD="$password" "$pg" sh -c \
  "mkdir -p \"\$PGDATA\"; chown postgres \"\$PGDATA\"; chmod 700 \"\$PGDATA\"; gosu postgres pg_basebackup -h $n-db1 -U apelora -D \"\$PGDATA\" -R -X stream && exec gosu postgres postgres" >/dev/null
ready db2
sql db1 "ALTER SYSTEM SET synchronous_standby_names = '*'"
sql db1 "SELECT pg_reload_conf()" >/dev/null
for _ in $(seq 1 40); do [ "$(sql db1 'SELECT sync_state FROM pg_stat_replication')" = sync ] && break; sleep 0.5; done
[ "$(sql db1 'SELECT sync_state FROM pg_stat_replication')" = sync ] || { say "FAILED: the standby is not synchronous"; exit 1; }

program=(--network "$n" -v "$run":/run/apelora:ro -e DATABASE_URL="postgres://apelora:$password@$n-db1:5432,$n-db2:5432/apelora"
  -e APELORA_DATABASE_ALLOW_PLAINTEXT=1 -e APELORA_DATABASE_MIGRATE_ON_START=0 -e APELORA_API_ADDR=0.0.0.0:8080 -e APELORA_BEHIND_PROXY=1
  -e APELORA_RATE_LIMIT_WRITES_PER_MIN=0 -e APELORA_IMAGE_CHECK_HOURS=0 -e APELORA_DEPLOY_PROJECTS=apelora -e RUST_LOG=error)
image=debian:trixie-slim
docker run --rm "${program[@]}" "$image" /run/apelora/apelora-control-plane migrate >/dev/null
token=$(docker run --rm "${program[@]}" "$image" /run/apelora/apelora-control-plane token create --name standby --role fabric-admin --expires-in-days 1 2>/dev/null | tail -1)
# As systemd does with the example unit: start again two seconds after it stopped.
for cp in cp1 cp2; do
  docker run -d --name "$n-$cp" "${program[@]}" "$image" sh -c 'while :; do /run/apelora/apelora-control-plane; echo "it stopped with $?" >&2; sleep 2; done' >/dev/null
done

cat >"$run/clients.py" <<'EOF'
# Four clients read and thirty deploy, more than two control planes have connections, until /tmp/stop exists: one that did both would stop reading
# while its change waits, and hide whether reading waits too. As the example web server does, a client
# goes to the other control plane when one cannot be reached. A deployment that failed is sent
# again with the same key.
import http.client, json, os, sys, threading, time, uuid
planes, token = sys.argv[1:3], sys.argv[3]
body = json.dumps({"project": "apelora", "document": {"apiVersion": "standby-test"}, "modules": [{"module": "web", "replicas": 1,
    "availability": "stateless", "spec": {"project": "apelora", "name": "web", "kind": "container", "start": True,
    "source": {"protocol": "simplestreams", "server": "https://images.linuxcontainers.org", "alias": "debian/13"}}}]})
seen, accepted, lock = [], [], threading.Lock()
running = lambda: not os.path.exists("/tmp/stop")
def ask(n, method, path, headers={}, data=None):
    began, status = time.time(), 0
    for plane in (planes[n % 2], planes[1 - n % 2]):
        try:
            c = http.client.HTTPConnection(plane, 8080, timeout=90)
            c.request(method, "/api/v1" + path, data, {"Authorization": "Bearer " + token, "Content-Type": "application/json", **headers})
            r = c.getresponse(); r.read(); status = r.status; c.close()
            break
        except ConnectionRefusedError: continue
        except Exception: break
    with lock: seen.append((began, time.time() - began, method, status))
    return status
def reader(n):
    turn = 0
    while running():
        turn += 1
        ask(n + turn, "GET", ("/whoami", "/applications", "/jobs", "/health/components")[turn % 4])
        time.sleep(0.05)
def deployer(n):
    turn = 0
    while running():
        turn += 1
        app, key = f"s-{n}-{turn}", str(uuid.uuid4())
        while ask(n + turn, "POST", f"/applications/{app}/deployments", {"Idempotency-Key": key}, body) not in (200, 202):
            if not running(): break
            time.sleep(0.2)
        else:
            with lock: accepted.append(app)
        time.sleep(0.05)
threads = [threading.Thread(target=reader if n < 4 else deployer, args=(n,)) for n in range(34)]
[t.start() for t in threads]; [t.join() for t in threads]
json.dump({"seen": seen, "accepted": accepted}, open("/tmp/result", "w"))
EOF
sleep 4
docker run -d --name "$n-clients" --network "$n" -v "$run/clients.py":/clients.py:ro python:3.13-slim python3 /clients.py "$n-cp1" "$n-cp2" "$token" >/dev/null
steps=()
step() { steps+=("$(date +%s).0|$1"); say "$1"; }
step "all run"; sleep 8
step "the standby is lost"; docker network disconnect "$n" "$n-db2"; sleep 25
step "the standby is back"; docker network connect "$n" "$n-db2"; sleep 15
step "the first server vanishes"; docker network disconnect "$n" "$n-db1"; sleep 5
step "the standby is promoted"
# Its copy of the settings names a standby of its own, which it does not have.
sql db2 "ALTER SYSTEM RESET synchronous_standby_names"
sql db2 "SELECT pg_promote()" >/dev/null
sleep 25
docker exec "$n-clients" touch /tmp/stop
docker wait "$n-clients" >/dev/null
docker cp -q "$n-clients:/tmp/result" "$run/result"
printf '%s\n' "${steps[@]}" >"$run/steps"
sql db2 "SELECT a.name, (SELECT count(*) FROM application_revisions r WHERE r.application_id = a.id), (SELECT count(*) FROM jobs j WHERE j.payload->>'name' LIKE a.name || '-web%' AND j.kind = 'instance.create') FROM applications a" >"$run/kept"
for cp in cp1 cp2; do docker logs "$n-$cp" 2>&1 | grep -i "taken over\|stopped with\|takes changes" | sed "s/^/$cp: /" | cut -c1-260 | tail -5; done
python3 - "$run" <<'EOF'
import json, sys
run = sys.argv[1]
r = json.load(open(run + "/result")); seen = sorted(r["seen"])
steps = [(float(t), name) for t, name in (l.rstrip("\n").split("|", 1) for l in open(run + "/steps"))]
print("\n| What happened | Reads (failed) | Changes accepted (failed) | Longest without an accepted change | Slowest |\n|---|---|---|---|---|")
good = lambda s: s[3] in (200, 202)
for i, (start, name) in enumerate(steps):
    end = steps[i + 1][0] if i + 1 < len(steps) else float("inf")
    of = [s for s in seen if start <= s[0] < end]
    reads, changes = [s for s in of if s[2] == "GET"], [s for s in of if s[2] == "POST"]
    done = sorted(s[0] + s[1] for s in seen if s[2] == "POST" and good(s))
    inside = [start] + [t for t in done if start <= t < end] + ([end] if end != float("inf") else [])
    gap = max((b - a for a, b in zip(inside, inside[1:])), default=0)
    print(f"| {name} | {len(reads)} ({sum(not good(s) for s in reads)}) | {sum(map(good, changes))} ({sum(not good(s) for s in changes)}) | {gap:.1f} s | {max((s[1] for s in of), default=0):.1f} s |")
fails = {}
for s in seen:
    if not good(s): fails[f"{s[2]} {s[3]}"] = fails.get(f"{s[2]} {s[3]}", 0) + 1
vanished = next(t for t, name in steps if name == "the first server vanishes")
back = min((s[0] + s[1] for s in seen if s[2] == "POST" and good(s) and s[0] + s[1] > steps[-1][0]), default=None)
print("\nFailures:", fails or "none")
print(f"First change accepted after the first server vanished: {back - vanished:.1f} s" if back else "No change was accepted after the promotion")
kept = {a: (int(b), int(c)) for a, b, c in (l.rstrip("\n").split("|") for l in open(run + "/kept") if l.strip())}
lost = [a for a in r["accepted"] if a not in kept]; twice = [a for a in r["accepted"] if a in kept and kept[a] != (1, 1)]
print(f"{len(r['accepted'])} deployments accepted, {len(lost)} lost, {len(twice)} not there exactly once {twice[:3]}")
alone = next(i for i, (_, name) in enumerate(steps) if name == "the standby is lost")
slow = [s[0] - steps[alone][0] for s in seen if s[2] == "GET" and steps[alone][0] <= s[0] < steps[alone + 1][0] and (s[1] > 2 or not good(s))]
# The services notice after about four seconds. A read before that may find every connection taken.
waited = [t for t in slow if t > 6]
print(f"Reads that waited or failed while the standby was lost: {len(slow) - len(waited)} begun in the first 6 s, {len(waited)} later")
if lost or twice or waited or not back: sys.exit("FAILED")
print("PASSED")
EOF
