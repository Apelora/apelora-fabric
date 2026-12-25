#!/usr/bin/env bash
# The pin may only name a release the lab has tested (ADR 0017). CI runs this on every change, so a
# pull request that moves the pin stays red until the lab's evidence is in the lock file. Offline.
source "$(dirname "$0")/lib.sh"
pinned="$(lock_get incus pinned_tag)"; tested="$(lock_get incus tested_release)"; evidence="$(lock_get incus tested_with)"
# The API reports a first release without its patch number: v7.7.0 is "7.7".
version="${pinned#v}"
if [ -z "$version" ] || { [ "$tested" != "$version" ] && [ "$tested.0" != "$version" ]; }; then
  echo "NOT TESTED: the pin is ${pinned:-empty}, but the lab last tested Incus ${tested:-(nothing)} (tested_release)." >&2
  echo "Test the release on the lab and record it first (docs/development/UPSTREAM-INCUS.md, When upstream releases a fix)." >&2
  exit 1
fi
case "$evidence" in
  "" | "NOT TESTED"*)
    echo "NOT TESTED: tested_with holds no evidence for $pinned: ${evidence:-(empty)}" >&2
    exit 1 ;;
esac
echo "OK: the pinned Incus $pinned is the release the lab tested ($tested)"
