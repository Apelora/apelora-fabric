#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# The previous release on the new schema (ADR 0025, enterprise review A8). Migrates a fresh
# database with this checkout's `apelora-control-plane migrate`, then runs the previous release's
# published control plane and worker on it, as a least-privilege service role, with schema
# changes at start off: a command line tool, both services' start and readiness, a signed-in API
# call, a job queued through the API and finished by the worker, and a clean stop of both. This
# is what an upgrade does while the previous release still runs, and what going back without a
# database restore relies on.
#
# The archives come from the release on GitHub, with their checksums and build-provenance
# attestations checked. A release made before the rule refuses every newer schema; when this
# checkout adds migrations to such a release, the check only confirms that it refuses, and says so.
#
# Needs: bash 4, curl, jq, gh (2.49 or later), sha256sum or shasum, psql (or
# APELORA_PG_CLIENT_IMAGE), and node (the release order is scripts/api/check-compat.mjs's).
#
#   bash scripts/ci/previous-release-schema.sh                 # in CI (docs/development/CI.md)
#   bash scripts/ci/previous-release-schema.sh --download-only DIR   # fetch and check, then stop
#
# Environment:
#   DATABASE_URL               a role that may create roles and databases (CI: the service's superuser)
#   APELORA_CURRENT_BIN        directory holding this checkout's apelora-control-plane (default target/debug)
#   APELORA_PREVIOUS_RELEASE   the release to run (default: the newest release tag merged into HEAD)
#   APELORA_PREVIOUS_DIR       a directory already holding that release's two programs (no download)
#   APELORA_ARCH               x86_64 or aarch64 (default: this machine's)
#   APELORA_CHECK_PORT         the API port (default 18480; the worker's metrics use the next one)
set -euo pipefail

repo=$(cd "$(dirname "$0")/../.." && pwd -P)
cd "$repo"
# shellcheck source=scripts/ops/db-common.sh
source "$repo/scripts/ops/db-common.sh"

REPO=Apelora/apelora-fabric
download_only=""
if [[ ${1:-} == --download-only ]]; then
  download_only=${2:?"--download-only needs a directory"}
elif [[ -n ${1:-} ]]; then
  die "usage: $0 [--download-only DIR]"
fi

say() { printf '%s %s\n' "$(date -u +%H:%M:%S)" "$*"; }
pass() { say "PASS  $*"; }
fail() {
  say "FAIL  $*"
  [[ -n ${GITHUB_ACTIONS:-} ]] && echo "::error title=Previous release on the new schema::$*"
  exit 1
}
notice() {
  say "NOTE  $*"
  [[ -n ${GITHUB_ACTIONS:-} ]] && echo "::notice title=Previous release on the new schema::$*"
  return 0
}

# ---- Which release, and which migrations are new since it ----

tag=${APELORA_PREVIOUS_RELEASE:-$(git tag --merged HEAD --list 'v*' | node --input-type=module -e '
import { newestRelease } from "./scripts/api/check-compat.mjs";
let s = "";
process.stdin.on("data", (d) => (s += d)).on("end", () => console.log(newestRelease(s.split("\n").filter(Boolean))?.tag ?? ""));
')}
[[ -n $tag ]] || {
  notice "no release tag is merged into HEAD: there is no previous release to run"
  exit 0
}
git rev-parse -q --verify "refs/tags/$tag" >/dev/null || die "$tag is not a tag here (fetch the tags: actions/checkout with fetch-depth: 0)"

numbers() { sed 's#.*/##' | grep -oE '^[0-9]+' | sed 's/^0*//' | sort -n; }
mapfile -t before < <(git ls-tree --name-only "$tag" crates/persistence/migrations/ | numbers)
mapfile -t now < <(find crates/persistence/migrations -name '*.sql' | numbers)
newer=$(comm -13 <(printf '%s\n' "${before[@]}" | sort) <(printf '%s\n' "${now[@]}" | sort) | sort -n | paste -sd, -)
gone=$(comm -23 <(printf '%s\n' "${before[@]}" | sort) <(printf '%s\n' "${now[@]}" | sort) | sort -n | paste -sd, -)
[[ -z $gone ]] || fail "migration(s) $gone of $tag are no longer in crates/persistence/migrations: a released migration is never removed or renumbered"
# A release that has the rule accepts a newer schema that only expanded (schema::RULE_BASELINE).
if grep -q 'RULE_BASELINE' <<<"$(git show "$tag:crates/persistence/src/schema.rs" 2>/dev/null)"; then
  tolerant=1
else
  tolerant=0
fi
say "previous release $tag: migrations up to ${before[-1]}; this checkout adds: ${newer:-none}"

# ---- The previous release's programs ----

arch=${APELORA_ARCH:-$(uname -m)}
[[ $arch == arm64 ]] && arch=aarch64
sha256_check() {
  if command -v sha256sum >/dev/null; then sha256sum --check --strict "$1"; else shasum -a 256 --check "$1"; fi
}
fetch() {   # fetch DIR: the two archives, checked, unpacked into DIR
  local dir=$1 cp="apelora-control-plane-$tag-linux-$arch" wk="apelora-deployment-worker-$tag-linux-$arch"
  mkdir -p "$dir"
  gh release download "$tag" --repo "$REPO" --dir "$dir" --clobber \
    --pattern "$cp.tar.gz" --pattern "$wk.tar.gz" --pattern "SHA256SUMS-services-$arch"
  grep -E "  ($cp|$wk)\.tar\.gz\$" "$dir/SHA256SUMS-services-$arch" >"$dir/checked-sums"
  [[ $(wc -l <"$dir/checked-sums") -eq 2 ]] || fail "SHA256SUMS-services-$arch of $tag does not list both archives"
  (cd "$dir" && sha256_check checked-sums) || fail "a checksum of $tag's archives does not match"
  pass "checksums of $cp.tar.gz and $wk.tar.gz"
  for archive in "$cp.tar.gz" "$wk.tar.gz"; do
    gh attestation verify "$dir/$archive" --repo "$REPO" >/dev/null || fail "$archive has no valid build-provenance attestation"
  done
  pass "build-provenance attestations of both archives"
  tar -xzf "$dir/$cp.tar.gz" -C "$dir"
  tar -xzf "$dir/$wk.tar.gz" -C "$dir"
  cp "$dir/$cp/apelora-control-plane" "$dir/$wk/apelora-deployment-worker" "$dir/"
}

if [[ -n $download_only ]]; then
  fetch "$download_only"
  say "the programs of $tag ($arch) are in $download_only"
  exit 0
fi

[[ -n ${DATABASE_URL:-} ]] || die "DATABASE_URL must name a role that may create roles and databases"
current=${APELORA_CURRENT_BIN:-$repo/target/debug}
[[ -x $current/apelora-control-plane ]] || die "no apelora-control-plane in $current: build it first (cargo build -p apelora-control-plane)"
run=$(mktemp -d)
chmod 700 "$run"
if [[ -n ${APELORA_PREVIOUS_DIR:-} ]]; then
  previous=$APELORA_PREVIOUS_DIR
else
  previous=$run/previous
  fetch "$previous"
fi
for program in apelora-control-plane apelora-deployment-worker; do
  version=$("$previous/$program" --version)
  [[ $version == "$program ${tag#v}" ]] || fail "$previous/$program says '$version', not $tag"
done
pass "the programs say they are ${tag#v}"

# ---- A fresh database, its owner and a service role, as the install guide makes them ----

id=$(date +%s)$$
db=apelora_prev_$id owner=apelora_prev_own_$id service=apelora_prev_svc_$id
owner_pw=$(od -An -tx1 -N16 /dev/urandom | tr -d ' \n')
service_pw=$(od -An -tx1 -N16 /dev/urandom | tr -d ' \n')
admin() { (pg_env_from_url "$DATABASE_URL" && pg_psql -d "${PGDATABASE:-postgres}"); }
host=$( (pg_env_from_url "$DATABASE_URL" && echo "${PGHOST:-127.0.0.1}:${PGPORT:-5432}"))
api_port=${APELORA_CHECK_PORT:-18480}
metrics_port=$((api_port + 1))
pids=()
cleanup() {
  set +e
  for pid in "${pids[@]}"; do kill "$pid" 2>/dev/null; done
  wait 2>/dev/null
  printf 'DROP DATABASE IF EXISTS %s WITH (FORCE);\nDROP ROLE IF EXISTS %s, %s;\n' "$db" "$owner" "$service" | admin >/dev/null
  rm -rf "$run"
}
trap cleanup EXIT
# Passwords travel on psql's standard input, never on a command line.
printf "CREATE ROLE %s LOGIN PASSWORD '%s';\nCREATE ROLE %s LOGIN PASSWORD '%s';\nCREATE DATABASE %s OWNER %s;\n" \
  "$owner" "$owner_pw" "$service" "$service_pw" "$db" "$owner" | admin >/dev/null
owner_url="postgres://$owner:$owner_pw@$host/$db"
service_url="postgres://$service:$service_pw@$host/$db"

# ---- This checkout migrates it ----

out=$(env -u PGUSER -u PGPASSWORD DATABASE_URL="$owner_url" APELORA_DATABASE_SERVICE_ROLE="$service" \
  "$current/apelora-control-plane" migrate 2>&1) || fail "this checkout's migrate failed: $out"
grep -q "Granted the services' privileges to $service" <<<"$out" || fail "migrate did not grant the service role: $out"
pass "this checkout migrated the database (migrations up to ${now[-1]}) and granted $service"

# Every program below is the previous release, connected as the service role.
previous_env=(env -u PGUSER -u PGPASSWORD -u PGHOST -u PGPORT -u PGDATABASE
  DATABASE_URL="$service_url" APELORA_DATABASE_MIGRATE_ON_START=0)

# ---- A release made before the rule refuses any newer schema ----

if [[ -n $newer && $tolerant == 0 ]]; then
  if out=$("${previous_env[@]}" "$previous/apelora-control-plane" token list 2>&1); then
    fail "$tag ran on a schema with migration(s) $newer it does not know, although it predates ADR 0025"
  fi
  grep -q "newer than this program" <<<"$out" || fail "$tag stopped for another reason than the newer schema: $out"
  notice "$tag predates the expand-then-contract rule (ADR 0025) and refuses any newer schema, as it should: it stopped on migration(s) $newer. From the first release with the rule, this job runs that release on the new schema"
  exit 0
fi

# ---- The previous release runs on it ----

out=$("${previous_env[@]}" "$previous/apelora-control-plane" token create --name prev-release-check --role fabric-admin 2>&1) ||
  fail "$tag's token create refused the schema: $out"
grep -oE 'apl_[0-9a-f]{64}' <<<"$out" | head -1 | tr -d '\n' >"$run/token"
[[ -s $run/token ]] || fail "$tag's token create printed no token"
pass "$tag's command line tool (token create) works on the schema"

API=http://127.0.0.1:$api_port/api/v1
# The token reaches curl on its standard input (-H @-), never on its command line.
api() { curl -sS -H @- -H 'Content-Type: application/json' "$@" <<<"Authorization: Bearer $(cat "$run/token")"; }
wait_for() {   # wait_for URL WHAT: until URL answers 200, or fail
  for _ in $(seq 1 120); do
    [[ $(curl -s -o /dev/null -w '%{http_code}' "$1") == 200 ]] && return 0
    sleep 0.5
  done
  fail "$2 is not ready: $1"
}

"${previous_env[@]}" APELORA_API_ADDR="127.0.0.1:$api_port" RUST_LOG=info \
  "$previous/apelora-control-plane" >"$run/control-plane.log" 2>&1 &
pids+=($!)
cp_pid=$!
wait_for "$API/ready" "$tag's control plane"
pass "$tag's control plane started and is ready"
"${previous_env[@]}" APELORA_WORKER_ID=prev-release-check APELORA_WORKER_METRICS_ADDR="127.0.0.1:$metrics_port" RUST_LOG=info \
  "$previous/apelora-deployment-worker" >"$run/worker.log" 2>&1 &
pids+=($!)
worker_pid=$!
wait_for "http://127.0.0.1:$metrics_port/readyz" "$tag's worker"
pass "$tag's worker started and is ready"

[[ $(api -o /dev/null -w '%{http_code}' "$API/whoami") == 200 ]] || fail "GET /api/v1/whoami with the token was not 200"
pass "a signed-in API call"
body='{"project":"apelora","name":"prev-release-check","kind":"container","start":true,"source":{"protocol":"simplestreams","server":"https://images.linuxcontainers.org","alias":"debian/13"}}'
job=$(api -X POST -d "$body" "$API/instances" | jq -r '.jobId // empty')
[[ -n $job ]] || fail "POST /api/v1/instances queued no job"
status=""
for _ in $(seq 1 120); do
  status=$(api "$API/jobs/$job" | jq -r '.status // empty')
  [[ $status == succeeded || $status == failed || $status == cancelled ]] && break
  sleep 0.5
done
[[ $status == succeeded ]] || fail "the job $job queued through $tag's API ended as '${status:-unknown}', not succeeded (worker log: $(tail -5 "$run/worker.log"))"
pass "a job queued through the API was finished by the worker ($job)"

# ---- Both stop cleanly ----

kill -TERM "$worker_pid" "$cp_pid"
for pid in "$worker_pid" "$cp_pid"; do
  code=0
  wait "$pid" || code=$?
  [[ $code == 0 ]] || fail "a program of $tag exited $code on SIGTERM (logs: $(tail -3 "$run/control-plane.log" "$run/worker.log"))"
done
pids=()
if grep -hE 'startup refused|panicked' "$run/control-plane.log" "$run/worker.log"; then
  fail "the logs of $tag show a refusal or a panic"
fi
pass "both stopped cleanly on SIGTERM"
say "OK: $tag ran on the schema of this checkout (migrations up to ${now[-1]}; new since $tag: ${newer:-none})"
