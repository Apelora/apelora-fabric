#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# Checks the enrolment preseed for a sized loop pool without joining a cluster or reading a token.
#
#   bash scripts/enrol/test-enrol-member.sh
set -euo pipefail
if ((BASH_VERSINFO[0] < 4)); then
  echo "error: bash 4 or newer is required (on macOS: /opt/homebrew/bin/bash $0)" >&2
  exit 2
fi
here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)
enrol=("$BASH" "$here/enrol-member.sh")
fails=0
pass() { echo "PASS  $1"; }
flunk() { echo "FAIL  $1"; fails=$((fails + 1)); }

out=$(mktemp)
trap 'rm -f "$out"' EXIT

if "${enrol[@]}" --name m4 --address 10.0.0.14 --pool-size 20GiB --print-member-config >"$out" 2>"$out.err"; then
  if grep -q 'key: size' "$out" && grep -q 'value: "20GiB"' "$out" \
    && grep -q 'key: source' "$out" && grep -q 'value: ""' "$out" \
    && grep -q 'name: local' "$out"; then
    pass "a loop pool answers size and an empty source"
  else
    flunk "a loop pool answers size and an empty source"
    sed 's/^/      /' "$out"
  fi
else
  flunk "a loop pool answers size and an empty source (exit $?)"
  sed 's/^/      /' "$out.err"
fi

if "${enrol[@]}" --name m4 --address 10.0.0.14 --pool-size 12GiB --print-member-config >"$out"; then
  if grep -q 'value: "12GiB"' "$out" && ! grep -q 'cluster_token' "$out"; then
    pass "printing the pool config does not include a token"
  else
    flunk "printing the pool config does not include a token"
  fi
else
  flunk "printing the pool config does not include a token"
fi

got=0
"${enrol[@]}" --name m4 --address 10.0.0.14 --pool-size 20GiB --member-config /dev/null --print-member-config >"$out" 2>"$out.err" || got=$?
if [[ $got != 0 ]] && grep -q 'not both' "$out.err"; then
  pass "pool size and a member-config file are refused together"
else
  flunk "pool size and a member-config file are refused together (exit $got)"
fi

got=0
"${enrol[@]}" --name m4 --address 10.0.0.14 --pool-size '20GiB;rm' --print-member-config >"$out" 2>"$out.err" || got=$?
if [[ $got != 0 ]] && grep -q '20GiB' "$out.err"; then
  pass "a pool size that is not a size is refused"
else
  flunk "a pool size that is not a size is refused (exit $got)"
fi

# A pretend server: root, a new enough kernel and Incus, not clustered, empty. FAIL_AT names the
# Incus step that fails (join or hold).
fake=$(mktemp -d)
trap 'rm -f "$out" "$out.err"; rm -rf "$fake"' EXIT
cat >"$fake/id" <<'EOF'
#!/usr/bin/env bash
echo 0
EOF
cat >"$fake/uname" <<'EOF'
#!/usr/bin/env bash
echo 6.12.0
EOF
cat >"$fake/incus" <<'EOF'
#!/usr/bin/env bash
case "$1 ${2:-}" in
  "version ") echo "Server version: 7.7" ;;
  "cluster list") exit 1 ;;
  "list "*) ;;
  "admin init") cat >/dev/null; [ "${FAIL_AT:-}" != join ] ;;
  "cluster set") [ "${FAIL_AT:-}" != hold ] ;;
  *) exit 0 ;;
esac
EOF
chmod +x "$fake/id" "$fake/uname" "$fake/incus"
token=$(printf 'A%.0s' {1..40})

got=0
FAIL_AT=hold PATH="$fake:$PATH" "${enrol[@]}" --name m4 --address 10.0.0.14 <<<"$token" >"$out" 2>"$out.err" || got=$?
if [[ $got != 0 ]] && grep -q 'HAS JOINED' "$out.err" \
  && grep -q 'incus cluster set m4 scheduler.instance=manual' "$out.err" \
  && ! grep -q "$token" "$out" "$out.err"; then
  pass "a member that joined but could not be held says so, with the command to hold it"
else
  flunk "a member that joined but could not be held says so (exit $got)"
  sed 's/^/      /' "$out.err"
fi

got=0
FAIL_AT=join PATH="$fake:$PATH" "${enrol[@]}" --name m4 --address 10.0.0.14 <<<"$token" >"$out" 2>"$out.err" || got=$?
if [[ $got != 0 ]] && grep -q 'the join failed' "$out.err" && ! grep -q 'joined the cluster as' "$out"; then
  pass "a failed join says how to tell whether it went through"
else
  flunk "a failed join says how to tell whether it went through (exit $got)"
  sed 's/^/      /' "$out.err"
fi

got=0
PATH="$fake:$PATH" "${enrol[@]}" --name m4 --address 10.0.0.14 <<<"$token" >"$out" 2>"$out.err" || got=$?
if [[ $got == 0 ]] && grep -q 'held from placement' "$out"; then
  pass "a join that works holds the member"
else
  flunk "a join that works holds the member (exit $got)"
  sed 's/^/      /' "$out.err"
fi

if ((fails > 0)); then
  echo "$fails check(s) failed"
  exit 1
fi
echo "all checks passed"
