# shellcheck shell=bash
# shellcheck disable=SC2034 # the constants are used by the scripts that source this file
# SPDX-License-Identifier: AGPL-3.0-only
# Shared by up.sh and down.sh (sourced, not run). Stage 2 of docs/development/PRODUCTION-LIKE-TESTS.md.
#
# Safety rules, in code:
# - nothing changes without --apply; the dry run prints every call that would change something;
# - the AWS CLI is always called with --profile "$AWS_PROFILE", never with default credentials;
# - the profile's account must be APELORA_TEST_AWS_ACCOUNT, the account designated disposable;
# - every resource carries the tag apelora-test=<run id>, which down.sh deletes by.
# No credentials are read, written or printed here.

TAG_KEY=apelora-test
REGION_A=${APELORA_TEST_REGION_A:-us-east-1}
REGION_B=${APELORA_TEST_REGION_B:-us-east-2}
CIDR_A=10.60.0.0/16
CIDR_B=10.61.0.0/16
# Debian's own AWS account, which publishes the official Debian images.
DEBIAN_OWNER=136693071363

apply=
offline=
run_id=

say() { printf '%s\n' "$*" >&2; }
# Values per region and per zone live in variables named like vpc_A or subnet_B_2 (bash 3.2, which
# macOS ships, has no associative arrays).
put() { printf -v "$1" '%s' "$2"; }
get() { printf '%s' "${!1}"; }
die() { say "refused: $*"; exit 1; }

# Prints an AWS CLI call the way it would be typed.
show() {
  local line="  aws" a
  for a in "$@"; do line+=" $(printf '%q' "$a")"; done
  say "$line"
}

# A read-only call. Never made with --offline. Standard input is closed, so a call inside a
# `while read` loop cannot eat the loop's input.
ro() {
  local region=$1
  shift
  [ -z "$offline" ] || die "internal: a read-only call was attempted offline: $*"
  aws --profile "$AWS_PROFILE" --region "$region" "$@" </dev/null
}

# A call that changes something. $1 is the placeholder printed (and returned) in a dry run, $2
# the region; the rest is the AWS CLI call. With --apply it is printed, then made.
rw() {
  local placeholder=$1 region=$2
  shift 2
  show --profile "$AWS_PROFILE" --region "$region" "$@"
  if [ -n "$apply" ]; then
    aws --profile "$AWS_PROFILE" --region "$region" "$@" </dev/null
  else
    printf '%s\n' "$placeholder"
  fi
}

# One value per line from a `--output text` answer; "None" and empty answers give nothing.
lines() { tr '\t' '\n' | { grep -v -e '^None$' -e '^$' || true; }; }

tags() { # tags <resource type> <name>
  printf 'ResourceType=%s,Tags=[{Key=%s,Value=%s},{Key=Name,Value=%s}]' "$1" "$TAG_KEY" "$run_id" "$2"
}

check_run_id() {
  [[ $run_id =~ ^[A-Za-z0-9][A-Za-z0-9-]{3,39}$ ]] || die "run id must be 4 to 40 letters, digits and dashes: '$run_id'"
}

# The account guard. Offline, nothing is checked against AWS and --apply is refused.
guard() {
  [ -n "${AWS_PROFILE:-}" ] || die "AWS_PROFILE is not set; name the profile of the disposable test account"
  [[ ${APELORA_TEST_AWS_ACCOUNT:-} =~ ^[0-9]{12}$ ]] || die "APELORA_TEST_AWS_ACCOUNT must be the 12-digit id of the disposable test account"
  [[ $REGION_A != "$REGION_B" ]] || die "APELORA_TEST_REGION_A and APELORA_TEST_REGION_B must differ"
  command -v aws >/dev/null || die "the AWS CLI (version 2) is not installed"
  if [ -n "$offline" ]; then
    [ -z "$apply" ] || die "--apply and --offline cannot be combined"
    say "offline: the account, images, zones and instance types are not checked; placeholders are printed"
    return 0
  fi
  local account
  account=$(ro "$REGION_A" sts get-caller-identity --query Account --output text) || die "could not read the profile's account (is the session signed in?)"
  [ "$account" = "$APELORA_TEST_AWS_ACCOUNT" ] || die "the profile's account is $account and APELORA_TEST_AWS_ACCOUNT is $APELORA_TEST_AWS_ACCOUNT"
  say "account $account matches APELORA_TEST_AWS_ACCOUNT (profile $AWS_PROFILE)"
}
