#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# Runs the shared cache's test (ADR 0041) against a real server: plain on this host, then over TLS
# with a user, a password and a private authority, limited to the commands and keys the settings
# page names. Needs Docker and openssl. Everything it starts is removed at the end.
set -euo pipefail
cd "$(dirname "$0")/../.."
image=valkey/valkey:8-alpine
name="apelora-cache-$$"
dir=$(mktemp -d)
trap 'docker rm -f "$name" >/dev/null 2>&1 || true; rm -rf "$dir"' EXIT

openssl req -x509 -newkey rsa:2048 -nodes -days 1 -subj "/CN=Cache test authority" \
  -keyout "$dir/ca.key" -out "$dir/ca.crt" 2>/dev/null
openssl req -newkey rsa:2048 -nodes -subj "/CN=localhost" -keyout "$dir/server.key" -out "$dir/server.csr" 2>/dev/null
openssl x509 -req -in "$dir/server.csr" -CA "$dir/ca.crt" -CAkey "$dir/ca.key" -CAcreateserial -days 1 \
  -extfile <(printf 'subjectAltName=DNS:localhost') -out "$dir/server.crt" 2>/dev/null
chmod 755 "$dir"; chmod 644 "$dir"/*

word=$(openssl rand -hex 16)
docker run -d --name "$name" -p 127.0.0.1::6379 -p 127.0.0.1::6380 -v "$dir:/tls:ro" "$image" valkey-server \
  --save "" --port 6379 --tls-port 6380 --tls-auth-clients no \
  --tls-cert-file /tls/server.crt --tls-key-file /tls/server.key --tls-ca-cert-file /tls/ca.crt \
  --user apelora on ">$word" "~apelora:*" +get +pttl +set +del >/dev/null
port() { docker port "$name" "$1" | head -1 | cut -d: -f2; }
# Asked through the published port, which can come up later than the server itself.
answers() {
  local reply p
  p=$(port 6379 2>/dev/null) && [ -n "$p" ] || return 1
  { exec 3<>"/dev/tcp/127.0.0.1/$p"; } 2>/dev/null || return 1
  printf 'PING\r\n' >&3
  IFS= read -r -t 2 reply <&3 || reply=""
  exec 3>&-
  [ "${reply%$'\r'}" = +PONG ]
}
up=""
for _ in $(seq 50); do if answers; then up=1; break; fi; sleep 0.2; done
[ -n "$up" ] || { docker logs "$name" >&2; echo "the cache server did not start" >&2; exit 1; }

once() { cargo test --locked -p apelora-control-plane -- --ignored --exact api::kept::tests::against_a_real_server; }
# Apelora gives the cache half a second and then reads for itself. A busy machine can take longer
# than that for a first connection, and the test counts the readings, so it may try three times.
run() {
  local attempt
  for attempt in 1 2 3; do once && return 0; echo "attempt $attempt failed" >&2; done
  return 1
}
echo "plain, on this host"
APELORA_TEST_CACHE_URL="redis://127.0.0.1:$(port 6379)" run
echo "TLS, with a user of its own"
APELORA_CA_BUNDLE="$dir/ca.crt" APELORA_TEST_CACHE_URL="rediss://apelora:$word@localhost:$(port 6380)" run
echo "TLS, with an authority that is not trusted: must fail"
if APELORA_TEST_CACHE_URL="rediss://apelora:$word@localhost:$(port 6380)" once >"$dir/refused.txt" 2>&1; then
  echo "a certificate from an unknown authority was accepted" >&2
  exit 1
fi
grep -q "assertion" "$dir/refused.txt" || { cat "$dir/refused.txt" >&2; exit 1; }
echo "the shared cache works over both, and refuses an unknown authority"
