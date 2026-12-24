#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# Read from a fresh Debian guest as an ordinary user. Emit one line for preflight.mjs.
set -euo pipefail
export LC_ALL=C
# shellcheck source=/dev/null
. /etc/os-release
host=$(hostname -s)
arch=$(uname -m)
cpus=$(getconf _NPROCESSORS_ONLN)
memory=$(awk '/^MemTotal:/ {print $2}' /proc/meminfo)
clock=$(timedatectl show -p NTPSynchronized --value)
kvm=no
if [[ -c /dev/kvm ]] && grep -Eq '^flags.*[[:space:]](vmx|svm)([[:space:]]|$)' /proc/cpuinfo; then
  kvm=yes
fi
# Do not count bridges, VLAN subinterfaces, veth pairs or loopback as cards.
cards=0
for device in /sys/class/net/*/device; do
  if [[ -e $device ]]; then cards=$((cards + 1)); fi
done

# Follow partitions and LVM back to the disk under /. Never count another
# partition of that disk as the pool disk. Reject ambiguous multi-disk roots.
root=$(findmnt -rn -o MAJ:MIN --target /)
system=$(lsblk -snr -o KNAME,TYPE "/dev/block/$root" | awk '$2 == "disk" {print $1}' | sort -u)
[[ -n $system && $system != *$'\n'* ]] || exit 1
disks=$(lsblk -bdnr -o KNAME,TYPE,SIZE)
system_gib=0
data_gib=0
while read -r name type bytes; do
  [[ $type == disk ]] || continue
  gib=$((bytes / 1073741824))
  if [[ $name == "$system" ]]; then
    system_gib=$gib
  elif (( gib > data_gib )); then
    data_gib=$gib
  fi
done <<< "$disks"
printf '%s %s:%s %s %s %s %s %s %s %s %s\n' "$host" "$ID" "$VERSION_ID" "$arch" \
  "$cpus" "$memory" "$system_gib" "$data_gib" "$cards" "$kvm" "$clock"
