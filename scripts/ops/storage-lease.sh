#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# Takes back this server's lease on the shared storage (a clustered LVM volume group with sanlock)
# after the storage was away, or came up after the server did. Run as root on every Incus server
# that uses the shared pool, once a minute by apelora-storage-lease.timer.
#
#   storage-lease.sh            repair what can be repaired safely
#   storage-lease.sh --dry-run  say what it would do
#
# A server that cannot renew its lease gives it up. When nothing on it used the storage it keeps
# running, and nothing takes the lease again: instances on the shared pool then fail to start
# there. A server whose instances did use the storage is reset by its watchdog instead.
#
# It changes nothing while the server holds its lease or is joining or leaving, while a volume of
# the group is active here, or while the storage cannot be read.
#
# Exit: 0 nothing to do, or repaired; 1 a lease is missing and was not taken back; 2 usage.
set -uo pipefail

dry=0
case "${1-}" in
  '') ;;
  --dry-run) dry=1 ;;
  *) echo "usage: storage-lease.sh [--dry-run]" >&2; exit 2 ;;
esac
for tool in vgs vgchange lvmlockctl sanlock dmsetup timeout dd; do
  command -v "$tool" >/dev/null || { echo "$tool is not installed: this server has no shared storage with sanlock" >&2; exit 2; }
done

limit() { timeout --kill-after=5 "$@"; }

# Without locks: this must also answer on a server that has none.
if ! groups=$(limit 30 vgs --readonly --noheadings --separator ' ' -o vg_name,vg_uuid,vg_lock_type 2>&1); then
  echo "cannot list the volume groups: $groups" >&2
  exit 1
fi

failed=0
while read -r vg uuid kind _; do
  [[ ${kind-} == sanlock ]] || continue
  if ! leases=$(limit 10 sanlock client status 2>&1); then
    echo "$vg: sanlock does not answer: $leases" >&2
    failed=1
    continue
  fi
  # Held, or being joined or left (the line then ends in ADD or REM).
  if grep -qF "s lvm_$vg:" <<<"$leases"; then continue; fi

  # Device-mapper names double the dashes of the group's name.
  lock="${vg//-/--}-lvmlock"
  if ! active=$(limit 10 dmsetup info -c --noheadings --separator ' ' -o name,uuid 2>&1); then
    echo "$vg: cannot list the active volumes: $active" >&2
    failed=1
    continue
  fi
  active=$(awk -v id="LVM-${uuid//-/}" -v lock="$lock" 'index($2, id) == 1 && $1 != lock { print $1 }' <<<"$active")
  if [[ -n $active ]]; then
    echo "$vg: no lease, but volumes of it are active here: ${active//$'\n'/, }. Nothing was changed: stop what uses them, or restart this server." >&2
    failed=1
    continue
  fi
  if [[ -e /dev/mapper/$lock ]] &&
    ! why=$(limit 15 dd if="/dev/mapper/$lock" of=/dev/null bs=4096 count=1 iflag=direct 2>&1); then
    echo "$vg: no lease, and the storage cannot be read yet: ${why##*$'\n'}" >&2
    failed=1
    continue
  fi

  if (( dry )); then
    echo "$vg: no lease; would take it back"
    continue
  fi
  # The lock daemon keeps the lost lockspace until it is told that nothing uses the group.
  # Without a lost one (the storage came up after the server) there is nothing to drop.
  if grep -qF "LS sanlock lvm_$vg" <<<"$(limit 10 lvmlockctl --info 2>/dev/null)"; then
    if ! why=$(limit 30 lvmlockctl --drop "$vg" 2>&1); then
      echo "$vg: could not drop the lost lease: $why" >&2
      failed=1
      continue
    fi
  fi
  why=$(limit 90 vgchange --lockstart "$vg" 2>&1)
  if grep -qF "s lvm_$vg:" <<<"$(limit 10 sanlock client status 2>/dev/null)"; then
    echo "$vg: took the lease on the shared storage back"
  else
    echo "$vg: could not take the lease: $why" >&2
    failed=1
  fi
done <<<"$groups"
exit "$failed"
