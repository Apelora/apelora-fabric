#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# A standby for Apelora's database: a second PostgreSQL server that has every change the first one
# confirmed, and takes over when a person says so. Runs as root on the two database servers, with
# PostgreSQL from Debian's or Ubuntu's packages.
#
#   db-standby.sh status                        how this server and its partner are (exit 1: look at it)
#
# To set it up, in this order:
#   db-standby.sh allow-standby <second>        on the first server: let the second one copy it
#   db-standby.sh become-standby <first>        on the second server: copy the first, and follow it
#   db-standby.sh require-standby               on the first server: confirm a change only once the
#                                               standby has it too
#
# When a server is lost:
#   db-standby.sh go-on-alone                   on the first server: the standby is lost, stop waiting
#   db-standby.sh promote [--yes]               on the standby: the first server is lost, take over
#   db-standby.sh become-standby <first> --replace   on the server that came back: put its data aside,
#                                               copy the server that now takes changes, and follow it
#
# <first> and <second> are the names on the servers' certificates. The servers talk over TLS only.
# --ca <file> names the authority that signed the certificates (/etc/apelora/db-ca.crt).
# With several PostgreSQL clusters on a server, set APELORA_PG_CLUSTER (for example 17/main).
set -euo pipefail

role=apelora_standby
passfile=/var/lib/postgresql/apelora-standby.pass
ca=/etc/apelora/db-ca.crt

usage() { awk 'NR > 2 && /^#/ { sub(/^# ?/, ""); print; next } NR > 2 { exit }' "${BASH_SOURCE[0]}"; }
die() { echo "error: $*" >&2; exit 1; }
say() { echo "$*"; }
wrong() { usage >&2; echo "error: $*" >&2; exit 2; }

command=${1:-}
[[ -n $command ]] || wrong "say what to do"
shift
partner="" replace="" yes=""
while (($#)); do
  case $1 in
  --replace) replace=1; shift ;;
  --yes) yes=1; shift ;;
  --ca) ca=${2:?--ca needs a file}; shift 2 ;;
  -*) wrong "unknown option: $1" ;;
  *) [[ -z $partner ]] || wrong "one server name, not two"; partner=$1; shift ;;
  esac
done
case $command in
-h | --help | help) usage; exit 0 ;;
allow-standby | become-standby)
  [[ -n $partner ]] || wrong "$command needs the other server's name"
  [[ $partner =~ ^[A-Za-z0-9][A-Za-z0-9.:-]*$ ]] || wrong "not a server name: $partner" ;;
status | require-standby | go-on-alone | promote) [[ -z $partner ]] || wrong "$command takes no server name" ;;
*) wrong "unknown command: $command" ;;
esac
((EUID == 0)) || die "run this as root (it stops and starts PostgreSQL)"
command -v pg_ctlcluster >/dev/null || die "pg_ctlcluster is missing: this script is for PostgreSQL from Debian's or Ubuntu's packages"

cluster=${APELORA_PG_CLUSTER:-}
if [[ -z $cluster ]]; then
  mapfile -t found < <(pg_lsclusters -h | awk '{print $1 "/" $2}')
  ((${#found[@]} == 1)) || die "this server has ${#found[@]} PostgreSQL clusters (${found[*]:-none}); name one in APELORA_PG_CLUSTER, for example 17/main"
  cluster=${found[0]}
fi
version=${cluster%%/*} name=${cluster#*/}
read -r port state data < <(pg_lsclusters -h | awk -v v="$version" -v n="$name" '$1 == v && $2 == n {print $3, $4, $6}') || true
[[ -n ${data:-} ]] || die "there is no PostgreSQL cluster $cluster on this server"
hba=/etc/postgresql/$cluster/pg_hba.conf
bin=/usr/lib/postgresql/$version/bin

as_postgres() { runuser -u postgres -- "$@"; }
sql() { as_postgres psql -XqAt -v ON_ERROR_STOP=1 -p "$port" -d postgres "$@"; }
get() { sql -c "$1"; }
running() { [[ $state == online* ]]; }
need_running() { running || die "PostgreSQL ($cluster) does not run here: systemctl start postgresql@$version-$name"; }
follows() { [[ $(get "SELECT pg_is_in_recovery()") == t ]]; }
# The standby that this script set up, as the first server sees it.
standby_is() { get "SELECT count(*) FROM pg_stat_replication WHERE application_name = '$role' AND $1"; }
wait_for() { # <seconds> <command...>
  local n=$(($1 * 2)); shift
  while ((n-- > 0)); do "$@" && return 0; sleep 0.5; done
  return 1
}

# What PostgreSQL needs before another server can reach it.
check_reachable() {
  [[ $(get "SHOW ssl") == on ]] || die "TLS is off in PostgreSQL here: set ssl, ssl_cert_file and ssl_key_file in /etc/postgresql/$cluster/postgresql.conf, and restart it (install guide, step 2, \"On another server\")"
  local listens
  listens=$(get "SHOW listen_addresses")
  [[ $(tr -d ' ' <<<"$listens" | tr ',' '\n' | grep -cvxE 'localhost|127\.0\.0\.1|::1|') != 0 ]] ||
    die "PostgreSQL here listens on this server only (listen_addresses = '$listens'): add this server's own address in /etc/postgresql/$cluster/postgresql.conf, and restart it"
}

# Lets the other server copy this one, from its addresses only and only over TLS.
let_in() { # <server>
  local address added=""
  while read -r address; do
    [[ $address == *:* ]] && address+=/128 || address+=/32
    grep -qE "^hostssl[[:space:]]+replication[[:space:]]+${role}[[:space:]]+${address//./\\.}[[:space:]]" "$hba" && continue
    # A file that somebody edited may not end with a line break.
    printf '\nhostssl    replication    %s    %s    scram-sha-256\n' "$role" "$address" >>"$hba"
    added+=" $address"
  done < <(getent ahosts "$1" | awk '{print $1}' | sort -u)
  grep -qE "^hostssl[[:space:]]+replication[[:space:]]+${role}[[:space:]]" "$hba" || die "the name $1 has no address here (DNS or /etc/hosts)"
  [[ -z $added ]] || say "$hba: $1 may copy this server, from$added"
}

allow_standby() {
  need_running
  ! follows || die "this server is a standby itself: run this on the server that takes changes"
  check_reachable
  let_in "$partner"
  # Enough to catch up from after a long restart; a standby that missed more is copied again.
  [[ $(get "SELECT setting::int >= 2048 FROM pg_settings WHERE name = 'wal_keep_size'") == t ]] ||
    sql -c "ALTER SYSTEM SET wal_keep_size = '2GB'"
  if [[ ! -s $passfile || $(get "SELECT count(*) FROM pg_roles WHERE rolname = '$role'") == 0 ]]; then
    local password
    password=$(od -An -N24 -tx1 /dev/urandom | tr -d ' \n')
    # On standard input and not in the server's log, whatever that is set to record.
    sql <<SQL
SET log_statement = 'none'; SET log_min_duration_statement = -1; SET log_min_error_statement = 'panic';
SELECT format('%s ROLE $role REPLICATION LOGIN PASSWORD %L',
  CASE WHEN EXISTS (SELECT FROM pg_roles WHERE rolname = '$role') THEN 'ALTER' ELSE 'CREATE' END, '$password') \gexec
SQL
    (umask 077 && printf '*:*:*:%s:%s\n' "$role" "$password" >"$passfile")
    chown postgres:postgres "$passfile"
  fi
  get "SELECT pg_reload_conf()" >/dev/null
  say "$partner may now copy this server."
  say "Next:"
  say "1. Copy the file $passfile to the same place on $partner, owned by postgres and with mode 0600. It holds a password."
  say "2. On $partner, run: db-standby.sh become-standby <this server's name>"
}

# Asks the other server something over a replication connection.
ask_partner() { as_postgres env PGPASSFILE="$passfile" PGCONNECT_TIMEOUT=10 psql -XqAt -v ON_ERROR_STOP=1 "$conninfo replication=true" -c "$1"; }

# The timeline this server's data is on; a promotion raises it.
timeline() {
  if running && ! follows; then
    get "SELECT ('x' || lpad(left(pg_walfile_name(pg_current_wal_lsn()), 8), 8, '0'))::bit(32)::int"
  else
    as_postgres "$bin/pg_controldata" "$data" | awk -F: '/Latest checkpoint.s TimeLineID/ {print $2 + 0}'
  fi
}
own_system() { as_postgres "$bin/pg_controldata" "$data" | sed -n 's/^Database system identifier: *//p'; }

become_standby() {
  as_postgres test -r "$passfile" || die "$passfile is missing or postgres may not read it: copy it from $partner (allow-standby wrote it there), owned by postgres and with mode 0600"
  as_postgres test -r "$ca" || die "postgres may not read $ca, the authority of the servers' certificates (--ca names another file)"
  conninfo="host=$partner port=5432 user=$role passfile=$passfile sslmode=verify-full sslrootcert=$ca application_name=$role"
  local theirs their_system their_timeline
  theirs=$(ask_partner "SHOW server_version_num") || die "$partner does not let this server copy it (see above): run allow-standby there, and check the certificate and the firewall"
  ((theirs / 10000 == version)) || die "$partner runs PostgreSQL $((theirs / 10000)), and this server $version: both need the same major version"
  [[ $(ask_partner "SHOW in_hot_standby") == off ]] || die "$partner is a standby itself: name the server that takes changes"
  IFS='|' read -r their_system their_timeline _ < <(ask_partner "IDENTIFY_SYSTEM")
  if [[ $(own_system) == "$their_system" ]] && (($(timeline) > their_timeline)); then
    die "this server was promoted after $partner: its data is the newer. Run this on $partner instead"
  fi
  if [[ -z $replace ]]; then
    need_running
    ! follows || die "this server is a standby already (db-standby.sh status). To copy $partner again, add --replace"
    local databases
    databases=$(get "SELECT string_agg(datname, ', ') FROM pg_database WHERE NOT datistemplate AND datname <> 'postgres'")
    [[ -z $databases ]] || die "this server has databases of its own ($databases). To put them aside and copy $partner, add --replace"
  fi
  if running; then check_reachable; fi
  let_in "$partner"

  local aside
  aside=$data.before-$(date -u +%Y%m%dT%H%M%SZ)
  say "Stopping PostgreSQL here. Its data stays in $aside."
  if running; then pg_ctlcluster "$version" "$name" stop; fi
  mv "$data" "$aside"
  back() {
    echo "error: the copy failed (see above); the data that was here is put back" >&2
    pg_ctlcluster "$version" "$name" stop >/dev/null 2>&1 || true
    rm -rf "$data" && mv "$aside" "$data"
    if [[ $state == online* ]]; then pg_ctlcluster "$version" "$name" start; fi
  }
  trap back EXIT
  install -d -m 0700 -o postgres -g postgres "$data"
  say "Copying $partner..."
  as_postgres "$bin/pg_basebackup" -d "$conninfo" -D "$data" -R -X stream --checkpoint=fast
  pg_ctlcluster "$version" "$name" start
  state=online
  follow_partner() { [[ $(get "SELECT count(*) FROM pg_stat_wal_receiver WHERE status = 'streaming'" 2>/dev/null) == 1 ]]; }
  wait_for 60 follow_partner || { tail -5 "/var/log/postgresql/postgresql-$version-$name.log" >&2 || true; exit 1; }
  trap - EXIT
  check_reachable
  say "This server now follows $partner."
  say "Next, on $partner: db-standby.sh require-standby"
  say "Once the pair works, you can delete $aside."
}

require_standby() {
  need_running
  ! follows || die "this server is a standby: run this on the server that takes changes"
  [[ $(standby_is "state = 'streaming'") != 0 ]] || die "no standby is connected and up to date: every change would wait. See db-standby.sh status on the second server"
  sql -c "ALTER SYSTEM SET synchronous_standby_names = '$role'"
  get "SELECT pg_reload_conf()" >/dev/null
  in_step() { [[ $(standby_is "sync_state IN ('sync', 'quorum')") != 0 ]]; }
  if ! wait_for 20 in_step; then
    sql -c "ALTER SYSTEM RESET synchronous_standby_names"
    get "SELECT pg_reload_conf()" >/dev/null
    die "the standby does not confirm changes, so this server goes on without waiting for it"
  fi
  say "From now on a change is confirmed once the standby has it too. While the standby is away, changes wait."
}

go_on_alone() {
  need_running
  ! follows || die "this server is a standby. If the first server is lost, promote this one"
  sql -c "ALTER SYSTEM RESET synchronous_standby_names"
  get "SELECT pg_reload_conf()" >/dev/null
  say "This server goes on alone: changes do not wait any more."
  say "Do not promote the standby from now on: it lacks what changes from now. When it is back, check db-standby.sh status, then run: db-standby.sh require-standby"
}

promote() {
  need_running
  follows || die "this server takes changes already"
  local first first_port
  first=$(get "SHOW primary_conninfo" | grep -oE "(^| )host='?[^' ]+" | sed -E "s/.*host='?//") || true
  first_port=$(get "SHOW primary_conninfo" | grep -oE "(^| )port='?[0-9]+" | grep -oE '[0-9]+$') || true
  if [[ -n $first ]]; then
    local answer=0
    "$bin/pg_isready" -q -t 5 -h "$first" -p "${first_port:-5432}" || answer=$?
    # 0: it accepts connections; 1: it answers and refuses them, as while it starts.
    ((answer > 1)) || die "PostgreSQL on $first still answers, and two servers must never both take changes. Stop it there first: systemctl stop postgresql@$version-$name"
  fi
  say "The newest change on this server is from $(get "SELECT coalesce(date_trunc('second', pg_last_xact_replay_timestamp())::text, '(none since it started)')")."
  say "If changes were confirmed only with this server's copy (require-standby), nothing is missing. If ${first:-the first server} went on alone since, what changed there is not here."
  if [[ -z $yes ]]; then
    local typed=""
    read -r -p "Type promote to let this server take changes: " typed || true
    [[ $typed == promote ]] || die "nothing was changed"
  fi
  # The copied settings may name a standby that this server does not have: every change would wait.
  sql -c "ALTER SYSTEM RESET synchronous_standby_names"
  get "SELECT pg_reload_conf()" >/dev/null
  [[ $(get "SELECT pg_promote(true, 60)") == t ]] || die "PostgreSQL did not finish the promotion within a minute: read /var/log/postgresql/postgresql-$version-$name.log"
  say "This server takes changes now. Services whose DATABASE_URL names both servers start again on it by themselves."
  say "It has no standby. When ${first:-the other server} is back, run there: db-standby.sh become-standby <this server's name> --replace"
}

status() {
  running || { say "PostgreSQL ($cluster) does not run here."; exit 1; }
  if follows; then
    local first
    first=$(get "SELECT sender_host FROM pg_stat_wal_receiver WHERE status = 'streaming'")
    say "This server is the standby."
    say "Newest change: $(get "SELECT coalesce(date_trunc('second', pg_last_xact_replay_timestamp())::text, 'none since it started')")"
    if [[ -n $first ]]; then
      say "It follows $first."
    else
      say "It is NOT connected to the first server. If that server is lost, promote this one: db-standby.sh promote"
      exit 1
    fi
    return
  fi
  local required connected waiting behind
  required=$(get "SELECT current_setting('synchronous_standby_names') <> ''")
  connected=$(standby_is "state = 'streaming'")
  waiting=$(get "SELECT count(*) FROM pg_stat_activity WHERE wait_event = 'SyncRep'")
  say "This server takes changes."
  if [[ $connected != 0 ]]; then
    behind=$(get "SELECT pg_size_pretty(max(pg_wal_lsn_diff(pg_current_wal_lsn(), flush_lsn))) FROM pg_stat_replication WHERE application_name = '$role' AND state = 'streaming'")
    say "Its standby is connected ($(get "SELECT string_agg(host(client_addr), ', ') FROM pg_stat_replication WHERE application_name = '$role' AND state = 'streaming'")), $behind behind."
  elif [[ $(standby_is true) != 0 ]]; then
    say "Its standby is connected and still catching up."
  else
    say "No standby is connected."
  fi
  if [[ $required == t ]]; then
    say "A change is confirmed once the standby has it ($waiting waiting now)."
    [[ $connected != 0 ]] || { say "CHANGES WAIT. Bring the standby back, or let this server go on: db-standby.sh go-on-alone"; exit 1; }
  else
    say "Changes do NOT wait for a standby: losing this server can lose confirmed changes."
    if [[ $connected != 0 ]]; then say "Run: db-standby.sh require-standby"; fi
    exit 1
  fi
}

case $command in
status) status ;;
allow-standby) allow_standby ;;
become-standby) become_standby ;;
require-standby) require_standby ;;
go-on-alone) go_on_alone ;;
promote) promote ;;
esac
