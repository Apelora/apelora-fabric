#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# Lists the open code scanning alerts on main, most severe first, and exits 1 while any of them
# is critical, high or error. When GitHub cannot be asked (no gh command, not signed in, no
# network, rate limit, no permission) it says so and exits 0, so it never blocks unrelated work.
# Usage: bash scripts/security/code-scanning.sh [--markdown] [--repo owner/name]
#   --markdown  print the alerts as a Markdown table (the tracking issue's body)
#   --repo      default: $GITHUB_REPOSITORY, else the origin remote
# In GitHub Actions it also writes status=clear|alerts|unreachable and blocking=<count> to
# $GITHUB_OUTPUT (.github/workflows/code-scanning-alerts.yml uses them).
set -euo pipefail

repo="${GITHUB_REPOSITORY:-}"
format=text
while [ $# -gt 0 ]; do
  case "$1" in
    --markdown) format=markdown ;;
    --repo) repo="${2:?--repo needs owner/name}"; shift ;;
    -h|--help) sed -n '3,10p' "$0"; exit 0 ;;
    *) echo "unknown argument: $1 (see --help)" >&2; exit 2 ;;
  esac
  shift
done
if [ -z "$repo" ]; then
  origin=$(git remote get-url origin 2>/dev/null || true)
  repo=$(printf '%s' "$origin" | sed -E 's#^(git@[^:]+:|ssh://[^/]+/|https?://[^/]+/)##; s#\.git$##')
fi
[ -n "$repo" ] || repo=Apelora/apelora-fabric

outputs() { # status blocking
  if [ -n "${GITHUB_OUTPUT:-}" ]; then
    printf 'status=%s\nblocking=%s\n' "$1" "$2" >> "$GITHUB_OUTPUT"
  fi
}

unreachable() {
  echo "code scanning: cannot read the alerts of $repo ($1); not checked" >&2
  outputs unreachable 0
  exit 0
}

command -v gh >/dev/null 2>&1 || unreachable "the gh command is not installed"

errors=$(mktemp)
trap 'rm -f "$errors"' EXIT
# One tab-separated row per alert: rank, severity, number, rule, place, link. Security queries
# carry a security severity (critical, high, medium, low); other queries only error, warning, note.
# shellcheck disable=SC2016 # a jq program: $s is jq's, not the shell's
rows_jq='.[] | (.rule.security_severity_level // .rule.severity // "unknown") as $s
  | [({"critical": 0, "high": 1, "error": 1, "medium": 2, "warning": 2, "low": 3, "note": 4}[$s] // 5),
     $s, .number, .rule.id,
     "\(.most_recent_instance.location.path):\(.most_recent_instance.location.start_line)",
     .html_url] | @tsv'
if ! rows=$(gh api --paginate \
  "repos/$repo/code-scanning/alerts?state=open&ref=refs/heads/main&per_page=100" \
  --jq "$rows_jq" 2>"$errors"); then
  unreachable "$(head -n 1 "$errors")"
fi
rows=$(printf '%s' "$rows" | sed '/^$/d' | sort -t "$(printf '\t')" -k1,1n -k3,3n)

total=0
blocking=0
if [ -n "$rows" ]; then
  total=$(printf '%s\n' "$rows" | wc -l | tr -d ' ')
  blocking=$(printf '%s\n' "$rows" | awk -F '\t' '$1 <= 1' | wc -l | tr -d ' ')
fi

if [ "$format" = markdown ]; then
  echo "$total open code scanning alerts on main, $blocking of them critical, high or error."
  if [ "$total" -gt 0 ]; then
    echo
    echo "| Severity | Alert | Rule | Where |"
    echo "|---|---|---|---|"
    printf '%s\n' "$rows" | awk -F '\t' '{ printf "| %s | [#%s](%s) | `%s` | `%s` |\n", $2, $3, $6, $4, $5 }'
  fi
else
  echo "code scanning: $total open alerts on main in $repo ($blocking critical, high or error)"
  if [ "$total" -gt 0 ]; then
    printf '%s\n' "$rows" | awk -F '\t' '{ printf "  %-8s #%-5s %-40s %s\n", $2, $3, $4, $5 }'
  fi
fi

if [ "$blocking" -gt 0 ]; then
  outputs alerts "$blocking"
  if [ "$format" = text ]; then
    echo "Fix them in the code, or dismiss a false positive with its reason (docs/development/CI.md, Code scanning)." >&2
  fi
  exit 1
fi
outputs clear 0
