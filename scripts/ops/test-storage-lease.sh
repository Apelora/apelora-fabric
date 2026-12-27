#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# storage-lease.sh against stand-ins for LVM and sanlock: when it takes the lease back, and
# when it must not touch anything. Runs anywhere with bash and coreutils' timeout.
set -euo pipefail
cd "$(dirname "$0")/../.."
command -v timeout >/dev/null || { echo "skip: timeout (coreutils) is not on this machine"; exit 0; }
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
mkdir "$tmp/bin"
cat > "$tmp/bin/vgs" <<'E'
#!/usr/bin/env bash
[[ -e $T/vgs-fails ]] && { echo "Input/output error" >&2; exit 5; }
echo "  apelora-shared psn5F2-85vl-i8V8-nygs-B1oS-LPkQ-rjEons sanlock"
echo "  local-vg aaaaaa-85vl-i8V8-nygs-B1oS-LPkQ-rjEons "
E
cat > "$tmp/bin/sanlock" <<'E'
#!/usr/bin/env bash
echo "daemon 0bc484ea.server"
echo "p 793 lvmlockd"
cat "$T/lease" 2>/dev/null || true
E
cat > "$tmp/bin/lvmlockctl" <<'E'
#!/usr/bin/env bash
echo "lvmlockctl $*" >> "$T/calls"
case $1 in
  --info) [[ -e $T/lost ]] && echo "LS sanlock lvm_apelora-shared"; true ;;
  --drop) rm -f "$T/lost" ;;
esac
E
cat > "$tmp/bin/vgchange" <<'E'
#!/usr/bin/env bash
echo "vgchange $*" >> "$T/calls"
# As the real one: with the lost lockspace still there it reports success and does nothing.
[[ -e $T/lost || -e $T/refuses ]] || echo "s lvm_apelora-shared:3:/dev/mapper/apelora--shared-lvmlock:0" > "$T/lease"
E
cat > "$tmp/bin/dmsetup" <<'E'
#!/usr/bin/env bash
echo "apelora--shared-lvmlock LVM-psn5F285vli8V8nygsB1oSLPkQrjEonsAAAA"
echo "local--vg-data LVM-aaaaaa85vli8V8nygsB1oSLPkQrjEonsBBBB"
cat "$T/active" 2>/dev/null || true
E
chmod +x "$tmp"/bin/*
export T="$tmp/state"
n=0
check() {  # <what> <exit code> <text in the output> <changes made> [argument]
  local out code=0 calls
  out=$(PATH="$tmp/bin:$PATH" bash scripts/ops/storage-lease.sh ${5+"$5"} 2>&1) || code=$?
  calls=$(grep -v -- '--info' "$T/calls" 2>/dev/null | paste -sd'|' - || true)
  if [[ $code != "$2" || $out != *"$3"* || $calls != "$4" ]]; then
    printf 'FAIL %s\n  exit %s (want %s)\n  output: %s\n  changes: %s\n  want:    %s\n' "$1" "$code" "$2" "$out" "$calls" "$4" >&2
    exit 1
  fi
  echo "ok   $1"
  n=$((n + 1))
}
new() { rm -rf "$T"; mkdir "$T"; }
held="s lvm_apelora-shared:3:/dev/mapper/apelora--shared-lvmlock:0"
take="lvmlockctl --drop apelora-shared|vgchange --lockstart apelora-shared"

new; echo "$held" > "$T/lease"
check "a held lease is left alone" 0 "" ""
new; echo "$held REM" > "$T/lease"; touch "$T/lost"
check "a server that is leaving is left alone" 0 "" ""
new; touch "$T/lost"
check "a lost lease is dropped and taken back" 0 "took the lease" "$take"
check "and then there is nothing to do" 0 "" "$take"
new
check "storage that came up after the server: only started" 0 "took the lease" "vgchange --lockstart apelora-shared"
new; touch "$T/lost"
check "a dry run changes nothing" 0 "would take it back" "" --dry-run
new; touch "$T/lost"; echo "apelora--shared-containers_shop--db LVM-psn5F285vli8V8nygsB1oSLPkQrjEonsCCCC" > "$T/active"
check "nothing is dropped under an active volume" 1 "containers_shop--db" ""
new; touch "$T/lost" "$T/vgs-fails"
check "storage that does not answer" 1 "Input/output error" ""
new; touch "$T/refuses"
check "a lease that is not granted is an error" 1 "could not take the lease" "vgchange --lockstart apelora-shared"
new
check "an unknown argument" 2 "usage" "" --force
echo "$n checks passed"
