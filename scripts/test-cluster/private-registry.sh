#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# Runs an image from a registry that needs a sign-in on the disposable test cluster (ADR 0035),
# and shows what Incus does with the password: its API leaves it out, its database keeps it with the
# image, and its log has it after a slow download (set REGISTRY_DELAY=80 for one). A registry made
# for the run is started on this computer, the members trust its certificate authority for as long,
# and everything is removed again, the images that Incus kept included. Needs DATABASE_URL and
# `source ~/.config/apelora/test-cluster/env`.
# See docs/development/TEST-CLUSTER.md.
set -euo pipefail

VMS=${APELORA_TEST_VMS:-"apelora-incus apelora-incus-2 apelora-incus-3 apelora-incus-4"}
PORT=${APELORA_TEST_REGISTRY_PORT:-15443}
HOST=host.lima.internal
CA=/usr/local/share/ca-certificates/apelora-lab-registry.crt
here=$(cd "$(dirname "$0")" && pwd)
: "${APELORA_INCUS_URL:?source ~/.config/apelora/test-cluster/env first}" "${DATABASE_URL:?}"

first=${VMS%% *}
on() { limactl shell --workdir / "$1" sudo "${@:2}" </dev/null; }
# What Incus has recorded for images of the registry: fingerprint, whether it updates the image by
# itself, whether the address has an account in it. Never the account.
kept() {
  on "$first" incus admin sql global --format csv "SELECT i.fingerprint, i.auto_update, s.server LIKE 'https://%@%'
    FROM images i JOIN images_source s ON s.image_id = i.id WHERE s.server LIKE '%$HOST:$PORT'"
}

dir=$(mktemp -d)
registry=""
cleanup() {
  for image in $(kept | cut -d, -f1); do
    on "$first" incus image delete "$image" || echo "remove the image $image by hand" >&2
  done
  [ -z "$registry" ] || { kill "$registry" && wait "$registry"; } 2>/dev/null || true
  for vm in $VMS; do
    limactl shell --workdir / "$vm" sudo rm -f "$CA" || echo "remove $CA on $vm by hand" >&2
    limactl shell --workdir / "$vm" sudo update-ca-certificates --fresh >/dev/null 2>&1 || true
  done
  rm -rf "$dir"
}
trap cleanup EXIT

# Characters that mean something in a URL, and one that is not ASCII.
REGISTRY_PASSWORD="$(openssl rand -hex 12)@/:?#%41 é"
export REGISTRY_USER=puller REGISTRY_PASSWORD
python3 "$here/private-registry.py" "$dir" "$PORT" "$HOST" >"$dir/log" 2>&1 &
registry=$!
for _ in $(seq 120); do
  grep -q '^ready$' "$dir/log" && break
  kill -0 "$registry" 2>/dev/null || { cat "$dir/log" >&2; exit 1; }
  sleep 1
done
grep -q '^ready$' "$dir/log" || { echo "the registry did not start" >&2; exit 1; }

for vm in $VMS; do
  limactl shell --workdir / "$vm" sudo tee "$CA" >/dev/null <"$dir/ca.pem"
  limactl shell --workdir / "$vm" sudo update-ca-certificates >/dev/null 2>&1
done

(umask 077 && openssl rand -base64 32 >"$dir/secret.key")
APELORA_SECRET_KEY_FILE="$dir/secret.key" APELORA_TEST_REGISTRY="https://$HOST:$PORT" \
  cargo test --manifest-path "$here/../../Cargo.toml" -p apelora-deployment-worker --test real_incus -- \
  --ignored an_image_that_needs_a_sign_in --nocapture
echo "what Incus keeps with the images (fingerprint, updates by itself, account in the address):"
kept | tee "$dir/kept"
echo "lines of Incus's log with the account:"
for vm in $VMS; do
  echo "$vm: $(on "$vm" sh -c "cat /var/log/incus/incusd.log; journalctl -u incus --no-pager" | grep -acF "${REGISTRY_PASSWORD%%@*}" || true)"
done
echo "requests the registry saw:"
sort "$dir/log" | uniq -c
if ! grep -q . "$dir/kept" || grep -qv ',0,1$' "$dir/kept"; then
  echo "expected: not updated by itself (0), with the account (1); see ADR 0035" >&2
  exit 1
fi
