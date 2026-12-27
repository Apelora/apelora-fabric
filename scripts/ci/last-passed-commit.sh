#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# Prints the newest commit on main, before the one checked out, whose CI passed: what a push is
# compared with, so that a change whose own run failed, was cancelled or has not finished is
# tested again by the next one. Prints nothing when there is none among the last runs or they
# cannot be read; CI then runs everything. Needs the GitHub CLI and the history (fetch-depth 0).
#   bash scripts/ci/last-passed-commit.sh
set -uo pipefail
head=$(git rev-parse HEAD) || exit 0
while read -r sha; do
  [ -n "$sha" ] && [ "$sha" != "$head" ] || continue
  if git merge-base --is-ancestor "$sha" "$head" 2>/dev/null; then echo "$sha"; exit 0; fi
done < <(gh run list ${GITHUB_REPOSITORY:+--repo "$GITHUB_REPOSITORY"} --workflow ci.yml --branch main \
  --status success --limit 50 --json headSha --jq '.[].headSha' || true)
exit 0
