#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# Upgrades Apelora on its host with one command, and puts the previous release back by itself
# when the new one does not come up (ADR 0030). It does the steps of the install guide's
# "Upgrading Apelora": download, check, stop, back up, install, upgrade the tables, start, check.
#
#   apelora-upgrade.sh check              # is there a newer release? changes nothing
#   apelora-upgrade.sh plan  [<tag>]      # download and check it, say what would happen
#   apelora-upgrade.sh apply [<tag>]      # do it; goes back by itself when it fails
#   apelora-upgrade.sh rollback           # put back the release before the last upgrade
#   apelora-upgrade.sh auto               # what apelora-upgrade.timer runs every night
#   apelora-upgrade.sh status             # what is installed, and how the last upgrade ended
#
#   --trust signature|attestation   how a release is trusted (default: the setting below)
#   --from DIR                      take the release's files from DIR instead of downloading them
#   --accept-restore                go on although going back would need the database backup
#
# Settings, one KEY=value per line in /etc/apelora/upgrade.env:
#   APELORA_UPGRADE_TRUST      signature (default): the bundle, signed with a key in
#                              /etc/apelora/allowed_signers. attestation: the release archives,
#                              built by Apelora's release workflow according to GitHub. Needs
#                              GitHub CLI 2.49 or later; no account.
#   APELORA_UPGRADE_CHANNEL    alpha, beta, rc or stable: the least finished kind of release to
#                              take (default: the kind installed now)
#   APELORA_UPGRADE_WAIT_DAYS  `auto` leaves a release alone until it is this old (default 3)
#   APELORA_BACKUP_*           read from /etc/apelora/db-backup.env, as the nightly backup does
#
# Run as root on the Apelora host. Applications keep running throughout: only the API, the
# screens and the worker are away while it works.
# Exit status: 0 done, or nothing to do; 1 refused or failed, and the previous release runs (or
# nothing was changed); 2 usage; 3 failed and the previous release does not run either.
set -euo pipefail

REPO=Apelora/apelora-fabric
# APELORA_UPGRADE_ROOT puts every path under another directory: only for the self-test.
R=${APELORA_UPGRADE_ROOT:-}
ETC=$R/etc/apelora
BIN=$R/usr/local/bin
WEB=$R/srv/apelora
UNITS=$R/etc/systemd/system
STATE=$R/var/lib/apelora-upgrade
LOCK=$R/run/apelora-upgrade.lock
# Read by the worker, which raises the alert "An Apelora upgrade needs a person" from it
# (services/deployment-worker/src/alerts.rs). Everybody on the host may read it.
TOLD=$R/var/lib/apelora-upgrade-last.json
PROGRAMS=(apelora-control-plane apelora-deployment-worker apelora-dns)
SERVICES=(apelora-control-plane apelora-deployment-worker)
SERVE=(apelora.conf api-proxy.conf web-security-headers.conf)
# The first release whose tables an earlier one keeps running on (ADR 0025).
OLDEST=v0.1.0-alpha.17
START_WAIT=${APELORA_UPGRADE_START_WAIT:-90}
HEALTH_WAIT=${APELORA_UPGRADE_HEALTH_WAIT:-30}
SETTLE=${APELORA_UPGRADE_SETTLE:-15}

say() { printf 'apelora-upgrade: %s\n' "$*"; }
warn() { printf 'apelora-upgrade: WARNING: %s\n' "$*" >&2; }
die() {
  printf 'apelora-upgrade: %s\n' "$*" >&2
  if [[ -n ${WHY_FILE:-} ]]; then printf '%s\n' "$*" >"$WHY_FILE"; fi
  exit 1
}
usage() { awk 'NR > 2 && /^#/ { sub(/^# ?/, ""); print; next } NR > 2 { exit }' "${BASH_SOURCE[0]}"; }

# The last value of KEY in a KEY=value file, without quotes; nothing when it is not there.
setting() {
  local file=$1 key=$2
  [[ -r $file ]] || return 0
  sed -n "s/^[[:space:]]*$key=//p" "$file" | tail -n 1 | sed -e 's/[[:space:]]*$//' -e "s/^\"\(.*\)\"$/\1/" -e "s/^'\(.*\)'$/\1/"
}
valid_tag() { [[ $1 =~ ^v[0-9]+\.[0-9]+\.[0-9]+(-(alpha|beta|rc)\.[0-9]+)?$ ]]; }
# Sorts like a version: v0.1.0-rc.1 comes before v0.1.0 (sort -V puts `~` first).
newest_of() { sed 's/-/~/' | sort -V | tail -n 1 | sed 's/~/-/'; }
newer() { [[ $1 != "$2" && $(printf '%s\n%s\n' "$1" "$2" | newest_of) == "$1" ]]; }
kind_of() { case $1 in *-alpha.*) echo 0 ;; *-beta.*) echo 1 ;; *-rc.*) echo 2 ;; *) echo 3 ;; esac; }
channel_kind() {
  case $1 in alpha) echo 0 ;; beta) echo 1 ;; rc) echo 2 ;; stable) echo 3 ;;
    *) die "APELORA_UPGRADE_CHANNEL is alpha, beta, rc or stable, not $1" ;; esac
}
installed_tag() {
  local v
  v=$("$BIN/apelora-control-plane" --version 2>/dev/null | awk '{print $2}') || true
  [[ -n $v ]] && valid_tag "v$v" || die "$BIN/apelora-control-plane does not report a release (got '${v:-nothing}'): install a published release first (docs/guides/installing-apelora.md)"
  echo "v$v"
}

# --- Where the services answer ---------------------------------------------------------------
api_url() {
  local addr port scheme=http
  addr=$(setting "$ETC/control-plane.env" APELORA_API_ADDR)
  [[ -n $addr ]] || addr=$(setting "$ETC/apelora.env" APELORA_API_ADDR)
  addr=${addr:-127.0.0.1:8080}
  port=${addr##*:}
  if [[ -n $(setting "$ETC/control-plane.env" APELORA_TLS_CERT)$(setting "$ETC/apelora.env" APELORA_TLS_CERT) ]]; then scheme=https; fi
  case ${addr%:*} in 0.0.0.0 | '[::]') echo "$scheme://127.0.0.1:$port" ;; *) echo "$scheme://$addr" ;; esac
}
worker_url() {
  local addr
  addr=$(setting "$ETC/apelora.env" APELORA_WORKER_METRICS_ADDR)
  [[ $addr != off ]] || return 0
  addr=${addr:-127.0.0.1:9471}
  case ${addr%:*} in 0.0.0.0 | '[::]') echo "http://127.0.0.1:${addr##*:}" ;; *) echo "http://$addr" ;; esac
}
# This host's own services, so the certificate's name is not checked: nothing secret is sent.
ask() { curl -fsSk --noproxy '*' --max-time 5 "$1" 2>/dev/null; }
health() { ask "$(api_url)/api/v1/health" || true; }
running_version() { health | jq -r '.version // empty' 2>/dev/null || true; }
incus_connected() { [[ $(health | jq -r '.incus.connected // false' 2>/dev/null) == true ]]; }

# --- Choosing a release -------------------------------------------------------------------------
# Published releases with what this host needs, without those whose title says they are
# withdrawn (docs/development/RELEASING.md), as "<tag> <age in days>" lines.
offered() {
  local list
  list=$(curl -fsS --max-time 30 -H 'Accept: application/vnd.github+json' \
    "https://api.github.com/repos/$REPO/releases?per_page=50") || die "cannot read the list of releases from api.github.com"
  jq -r --arg arch "$ARCH" --arg trust "$TRUST" '
    .[] | select((.draft | not) and ((.name // "") | test("withdrawn"; "i") | not)) | .tag_name as $t | [.assets[].name] as $a
    | select(if $trust == "signature"
        then ($a | index("apelora-bundle-\($t)-\($arch).sig"))
        else ($a | index("apelora-install-files-\($t).tar.gz")) end)
    | "\($t) \(((now - (.published_at | fromdateiso8601)) / 86400) | floor)"' <<<"$list" ||
    die "the list of releases could not be read"
}
# The newest release for this channel that is newer than the installed one; empty when none is.
# $1: the least age in days.
candidate() {
  local tag age least=$1 floor best=""
  floor=$(channel_kind "$CHANNEL")
  while read -r tag age; do
    valid_tag "$tag" || continue
    [[ $(kind_of "$tag") -ge $floor && $age -ge $least ]] || continue
    if newer "$tag" "$CURRENT" && { [[ -z $best ]] || newer "$tag" "$best"; }; then best=$tag; fi
  done <<<"$OFFERED"
  echo "$best"
}

# --- Getting and checking it --------------------------------------------------------------------
files_of() {
  local tag=$1
  if [[ $TRUST == signature ]]; then
    printf '%s\n' "apelora-bundle-$tag-$ARCH.tar.gz"
  else
    printf '%s\n' "apelora-control-plane-$tag-linux-$ARCH.tar.gz" "apelora-deployment-worker-$tag-linux-$ARCH.tar.gz" \
      "apelora-studio-$tag.tar.gz" "apelora-fabric-console-$tag.tar.gz" "apelora-install-files-$tag.tar.gz"
  fi
}
get() {  # <tag> <file> <directory>
  if [[ -n $FROM ]]; then
    [[ -f $FROM/$2 ]] || die "$FROM has no $2"
    cp "$FROM/$2" "$3/$2"
  else
    curl -fsSL --retry 3 --max-time 900 -o "$3/$2" "https://github.com/$REPO/releases/download/$1/$2" ||
      die "cannot download $2 of $1"
  fi
}
# Every file must have its own line in the checksum files, and match it.
check_sums() {  # <directory> <file>...
  local dir=$1 f line
  shift
  for f in "$@"; do
    line=$(cat "$dir"/SHA256SUMS-* | awk -v f="$f" '$2 == f || $2 == "*" f' | head -n 1)
    [[ -n $line ]] || die "$f is not in the release's checksum files"
    (cd "$dir" && sha256sum --check --status <<<"$line") || die "$f does not match its checksum"
  done
}
attested() {  # <tag> <directory> <file>
  local proof=$2/$3.jsonl digest
  if [[ -n $FROM && -f $FROM/$3.jsonl ]]; then
    cp "$FROM/$3.jsonl" "$proof"
  else
    digest=$(sha256sum "$2/$3" | cut -d' ' -f1)
    curl -fsS --max-time 30 "https://api.github.com/repos/$REPO/attestations/sha256:$digest" |
      jq -ce '.attestations[].bundle' >"$proof" || die "no build attestation is published for $3"
  fi
  gh attestation verify "$2/$3" --bundle "$proof" --repo "$REPO" \
    --signer-workflow "$REPO/.github/workflows/release.yml" --source-ref "refs/tags/$1" \
    --deny-self-hosted-runners >/dev/null 2>&1 || die "the build attestation of $3 did not verify"
}
unpack() {  # <archive> <directory>: plain files and directories only, inside the directory
  local kinds
  kinds=$(tar -tvzf "$1" | cut -c1 | sort -u | tr -d '\n') || die "$1 is not a readable archive"
  [[ $kinds =~ ^[-d]+$ ]] || die "$(basename "$1") holds links or special files"
  kinds=$(tar -tzf "$1" | grep -Ec '(^/|(^|/)\.\.(/|$))') || true
  [[ $kinds == 0 ]] || die "$(basename "$1") holds unsafe paths"
  mkdir -p "$2"
  tar -xzf "$1" -C "$2" --no-same-owner --no-same-permissions
}

# Leaves the checked release in $NEW: bin/, web/studio, web/console and files/ (the install files
# at their repository paths).
fetch() {
  local tag=$1 dir=$STATE/download f x
  local -a files
  rm -rf "$dir" "$NEW"
  install -d -m 0700 "$dir" "$NEW" "$NEW/bin" "$NEW/web"
  mapfile -t files < <(files_of "$tag")
  say "getting $tag ($ARCH) from ${FROM:-the release page}"
  for f in "${files[@]}" "SHA256SUMS-services-$ARCH"; do get "$tag" "$f" "$dir"; done
  if [[ $TRUST == attestation ]]; then get "$tag" SHA256SUMS-apps "$dir"; else get "$tag" "apelora-bundle-$tag-$ARCH.sig" "$dir"; fi
  check_sums "$dir" "${files[@]}"
  if [[ $TRUST == signature ]]; then
    bash "$SCRIPTS/release/verify.sh" "$dir/${files[0]}" "$ETC/allowed_signers" || die "the signature of $tag did not verify; nothing was changed"
    unpack "$dir/${files[0]}" "$dir/x"
    x=$dir/x/apelora-bundle-$tag-$ARCH
    [[ $(sed -n 's/^version: //p' "$x/BUILD-INFO") == "$tag" ]] || die "the bundle is not $tag"
    [[ -d $x/files ]] || die "the bundle of $tag has no install files: this command upgrades to releases after v0.1.0-alpha.23. Use --trust attestation, or the guide's steps by hand"
    cp -R "$x/bin/." "$NEW/bin/"
    cp -R "$x/web/." "$NEW/web/"
    cp -R "$x/files" "$NEW/files"
    say "$tag is signed by a release key in $ETC/allowed_signers"
  else
    for f in "${files[@]}"; do attested "$tag" "$dir" "$f"; done
    unpack "$dir/${files[0]}" "$dir/x"
    unpack "$dir/${files[1]}" "$dir/x"
    unpack "$dir/${files[2]}" "$NEW/web/studio"
    unpack "$dir/${files[3]}" "$NEW/web/console"
    unpack "$dir/${files[4]}" "$dir/x"
    for f in "${PROGRAMS[@]}"; do
      cp "$(find "$dir/x" -type f -name "$f" | head -n 1)" "$NEW/bin/$f" || die "$tag has no $f"
    done
    cp -R "$dir/x/apelora-install-files-$tag" "$NEW/files"
    say "$tag was built by $REPO's release workflow at refs/tags/$tag"
  fi
  chmod -R u+rwX,go+rX "$NEW"
  chmod 0755 "$NEW"/bin/*
  chmod 0700 "$STATE"
  for f in studio console; do [[ -s $NEW/web/$f/index.html ]] || die "$tag has no $f screens"; done
  for f in "${SERVICES[@]}"; do
    [[ $("$NEW/bin/$f" --version 2>/dev/null) == "$f ${tag#v}" ]] || die "$f of $tag does not run on this host, or is another version"
  done
  rm -rf "$dir"
}

# The install files of the release that runs now, to tell this host's own changes from the
# release's. Kept from the last upgrade; the first time, taken from the release page.
shipped_now() {
  local dir=$STATE/shipped name=apelora-install-files-$CURRENT tmp
  if [[ -f $dir/tag && $(<"$dir/tag") == "$CURRENT" ]]; then return 0; fi
  tmp=$STATE/shipped.new
  rm -rf "$tmp"
  install -d -m 0700 "$tmp"
  if [[ -n $FROM && ! -f $FROM/$name.tar.gz ]]; then
    rm -rf "$tmp"
    return 0
  fi
  # In a subshell: without them the upgrade still works, it only cannot merge.
  if (get "$CURRENT" "$name.tar.gz" "$tmp" && get "$CURRENT" SHA256SUMS-apps "$tmp" && check_sums "$tmp" "$name.tar.gz" &&
    unpack "$tmp/$name.tar.gz" "$tmp/x") 2>/dev/null; then
    rm -rf "$dir"
    mv "$tmp/x/$name" "$dir"
    echo "$CURRENT" >"$dir/tag"
  fi
  rm -rf "$tmp"
}

# Decides, before anything stops, what each configuration file becomes: this host's own changes
# are kept and the release's are merged in. Writes the files to install to $NEW/config, and one
# line per file to $NEW/config.list: <what> <release path> <live path>.
plan_config() {
  local list=$NEW/config.list pair from live new base out
  local -a pairs=()
  install -d -m 0700 "$NEW/config"
  : >"$list"
  for from in "$NEW"/files/infra/systemd/apelora-*; do
    live=$UNITS/$(basename "$from")
    # The two services always; the backup and upgrade units where they are installed.
    if [[ -f $live ]]; then pairs+=("infra/systemd/$(basename "$from")=$live"); fi
  done
  for from in "${SERVE[@]}"; do pairs+=("infra/serve/$from=$ETC/serve/$from"); done
  for from in "$NEW"/files/scripts/ops/*; do
    live=$R/opt/apelora/ops/$(basename "$from")
    if [[ -f $live ]]; then pairs+=("scripts/ops/$(basename "$from")=$live"); fi
  done
  for pair in "${pairs[@]}"; do
    from=${pair%%=*} live=${pair#*=}
    new=$NEW/files/$from base=$STATE/shipped/$from out=$NEW/config/$from
    [[ -f $new ]] || continue
    if [[ ! -f $live ]]; then echo "add $from $live" >>"$list"
    elif cmp -s "$live" "$new"; then continue
    elif [[ -f $base ]] && cmp -s "$base" "$new"; then continue
    elif [[ -f $base ]] && cmp -s "$base" "$live"; then echo "replace $from $live" >>"$list"
    elif [[ -f $base ]] && mkdir -p "$(dirname "$out")" && diff3 -m "$live" "$base" "$new" >"$out" 2>/dev/null; then
      echo "merge $from $live" >>"$list"
      continue
    else
      echo "conflict $from $live" >>"$list"
      continue
    fi
    mkdir -p "$(dirname "$out")"
    cp "$new" "$out"
  done
}

# --- The database -------------------------------------------------------------------------------
# Runs a command with the database owner's connection, and only there. Installations without
# migrate.env have one role, which is in apelora.env.
as_owner() {
  local env=$ETC/migrate.env
  [[ -f $env ]] || env=$ETC/apelora.env
  with_env "$env" "$@"
}
with_env() {  # <file> <command>...
  (
    set -a
    # shellcheck source=/dev/null
    . "$1"
    set +a
    shift
    "$@"
  )
}
backup_dir() { local d; d=$(setting "$ETC/db-backup.env" APELORA_BACKUP_DIR); echo "${d:-$R/srv/apelora-backups}"; }
# As the nightly backup does: its settings, and its own database login when it has one. Never that
# login for the tables: it only reads.
back_up() {
  local dir run=(bash "$NEW/files/scripts/ops/db-backup.sh")
  dir=$(backup_dir)
  if [[ -f $ETC/db-backup.env ]]; then run=(with_env "$ETC/db-backup.env" "${run[@]}" --dir "$dir"); else run+=(--dir "$dir"); fi
  as_owner "${run[@]}" >"$STATE/backup.log" 2>&1 || { cat "$STATE/backup.log" >&2; return 1; }
  BACKUP=$(sed -n 's/^backup written: \(.*\) ([0-9]* bytes.*/\1/p' "$STATE/backup.log")
  [[ -s $BACKUP ]] || return 1
  # The nightly backup runs as the directory's owner, and removes old ones.
  chown --reference="$dir" "$BACKUP" "$BACKUP.sha256" "$BACKUP.json" 2>/dev/null || true
  say "database backup: $BACKUP"
}

# --- Services and files ---------------------------------------------------------------------------
stop_services() { systemctl stop apelora-deployment-worker && systemctl stop apelora-control-plane; }
wait_for() {  # <seconds> <command>...
  local end=$((SECONDS + $1))
  shift
  until "$@"; do
    [[ $SECONDS -lt $end ]] || return 1
    sleep 1
  done
}
api_is() { ask "$(api_url)/api/v1/ready" >/dev/null && [[ $(running_version) == "${1#v}" ]]; }
worker_ready() {
  local url
  systemctl is-active --quiet apelora-deployment-worker || return 1
  url=$(worker_url)
  [[ -z $url ]] || ask "$url/readyz" >/dev/null
}
restarts() { local u; for u in "${SERVICES[@]}"; do systemctl show -p NRestarts --value "$u"; done | tr '\n' ' '; }
# Starts both and only says yes when they answer, stay up, and reach Incus as before.
start_services() {  # <tag>
  local before
  systemctl start apelora-control-plane || return 1
  wait_for "$START_WAIT" api_is "$1" || { warn "the control plane of $1 is not ready after $START_WAIT s"; return 1; }
  AWAY=$((SECONDS - STOPPED_AT))
  systemctl start apelora-deployment-worker || return 1
  wait_for "$START_WAIT" worker_ready || { warn "the worker of $1 is not ready after $START_WAIT s"; return 1; }
  if [[ $INCUS_BEFORE == 1 ]]; then
    wait_for "$START_WAIT" incus_connected || { warn "$1 does not reach Incus"; return 1; }
  fi
  before=$(restarts)
  sleep "$SETTLE"
  api_is "$1" && worker_ready && [[ $(restarts) == "$before" ]] || { warn "$1 did not stay up"; return 1; }
}

swap_file() {  # <from> <to> <mode>: in one rename, so a running program keeps its own file
  mkdir -p "$(dirname "$2")"
  install -m "$3" "$1" "$2.apelora-tmp" && mv -f "$2.apelora-tmp" "$2"
}
# A directory's contents, by copying next to them and then renaming entry by entry: the
# directory itself may be a mount point.
swap_dir() {  # <from> <to>
  local tmp=$2/.apelora-new
  mkdir -p "$2"
  rm -rf "$tmp"
  cp -R "$1" "$tmp" || return 1
  find "$2" -mindepth 1 -maxdepth 1 ! -name .apelora-new -exec rm -rf {} + || return 1
  find "$tmp" -mindepth 1 -maxdepth 1 -exec mv {} "$2/" \; || return 1
  rmdir "$tmp"
}
reload_config() {
  systemctl daemon-reload
  if systemctl is-active --quiet nginx; then nginx -t >/dev/null 2>&1 && systemctl reload nginx; fi
}

# What is installed now, so that it can be put back.
keep_previous() {
  local dir=$STATE/previous.new f live
  rm -rf "$dir"
  install -d -m 0700 "$dir" "$dir/bin" "$dir/web" "$dir/config"
  for f in "${PROGRAMS[@]}"; do if [[ -f $BIN/$f ]]; then cp -p "$BIN/$f" "$dir/bin/"; fi; done
  for f in studio console; do cp -R "$WEB/$f" "$dir/web/$f"; done
  cp "$NEW/config.list" "$dir/config.list"
  while read -r what f live; do
    [[ $what == replace || $what == merge ]] || continue
    mkdir -p "$dir/config/$(dirname "$f")"
    cp -p "$live" "$dir/config/$f"
  done <"$dir/config.list"
  if [[ -d $STATE/shipped ]]; then cp -R "$STATE/shipped" "$dir/shipped"; fi
  echo "$CURRENT" >"$dir/tag"
  rm -rf "$STATE/previous"
  mv "$dir" "$STATE/previous"
}
# The release that took the place of the kept one. Releases up to v0.1.0-alpha.27 only wrote it to
# the record of the last upgrade.
replaced_by() {
  if [[ -f $STATE/previous/replaced-by ]]; then
    cat "$STATE/previous/replaced-by"
  else
    jq -r 'select(.result == "upgraded") | .to' "$STATE/last.json" 2>/dev/null || true
  fi
}
mode_of() { case $1 in *.sh) echo 0755 ;; *) echo 0644 ;; esac; }
install_new() {
  local f what live
  for f in "${PROGRAMS[@]}"; do swap_file "$NEW/bin/$f" "$BIN/$f" 0755 || return 1; done
  for f in studio console; do swap_dir "$NEW/web/$f" "$WEB/$f" || return 1; done
  while read -r what f live; do
    case $what in
      conflict) swap_file "$NEW/files/$f" "$live.apelora-new" 0644 || return 1 ;;
      *) swap_file "$NEW/config/$f" "$live" "$(mode_of "$f")" || return 1 ;;
    esac
  done <"$NEW/config.list"
  reload_config
}
put_back() {
  local dir=$STATE/previous f what live
  for f in "$dir"/bin/*; do swap_file "$f" "$BIN/$(basename "$f")" 0755 || return 1; done
  for f in studio console; do swap_dir "$dir/web/$f" "$WEB/$f" || return 1; done
  while read -r what f live; do
    case $what in
      add) rm -f "$live" ;;
      conflict) rm -f "$live.apelora-new" ;;
      *) swap_file "$dir/config/$f" "$live" "$(mode_of "$f")" || return 1 ;;
    esac
  done <"$dir/config.list"
  rm -rf "$STATE/shipped"
  if [[ -d $dir/shipped ]]; then cp -R "$dir/shipped" "$STATE/shipped"; fi
  reload_config
}
# This command itself, and the two scripts it uses, from the release now installed.
update_self() {
  local f
  for f in ops/apelora-upgrade.sh ops/upgrade.sh release/verify.sh; do
    if [[ -f $STATE/shipped/scripts/$f && -f $SCRIPTS/$f && $SCRIPTS == "$R/usr/local/lib/apelora/scripts" ]]; then
      swap_file "$STATE/shipped/scripts/$f" "$SCRIPTS/$f" 0755
    fi
  done
}
tell() {  # <result> <from> <to> <why>
  local needs=false
  case $1 in went-back | broken | stopped) needs=true ;; esac
  jq -n --arg result "$1" --arg from "$2" --arg to "$3" --arg why "$4" --argjson needs "$needs" \
    --arg at "$(date -u +%Y-%m-%dT%H:%M:%SZ)" \
    '{format: "apelora-upgrade/1", at: $at, needsPerson: $needs, result: $result, from: $from, to: $to, why: $why}' >"$TOLD.tmp"
  chmod 0644 "$TOLD.tmp"
  mv "$TOLD.tmp" "$TOLD"
}
# A nightly run that ends without a result of its own says why: nobody reads its output.
nightly_end() {
  local code=$?
  if [[ $code != 0 && $RECORDED == 0 ]]; then
    tell stopped "$CURRENT" "$TARGET" "$(cat "$WHY_FILE" 2>/dev/null || echo "it stopped unexpectedly (journalctl -u apelora-upgrade)")"
  fi
  rm -f "$WHY_FILE"
}
record() {  # <result> <from> <to> [<why>]
  jq -n --arg result "$1" --arg from "$2" --arg to "$3" --arg why "${4:-}" --arg backup "${BACKUP:-}" \
    --arg at "$(date -u +%Y-%m-%dT%H:%M:%SZ)" --argjson away "${AWAY:-0}" \
    '{at: $at, result: $result, from: $from, to: $to, secondsAway: $away, backup: $backup, why: $why}' >"$STATE/last.json.tmp"
  mv "$STATE/last.json.tmp" "$STATE/last.json"
  cat "$STATE/last.json" >>"$STATE/history.json"
  tell "$1" "$2" "$3" "${4:-}"
  RECORDED=1
}

restore_help() {
  cat >&2 <<EOF
apelora-upgrade: neither release runs. Applications keep running; Apelora does not manage them until this is fixed.
  1. Read why:  journalctl -u apelora-control-plane -u apelora-deployment-worker -n 50
  2. If it says that the database's schema is newer than the program, restore the backup taken while
     the services were stopped (docs/runbooks/offline-update.md, section 7): ${BACKUP:-none was taken}
  3. Start apelora-control-plane, then apelora-deployment-worker.
EOF
}

# --- Commands -----------------------------------------------------------------------------------
preflight() {
  local t
  [[ -n $R || $(id -u) == 0 ]] || die "run as root on the Apelora host"
  for t in curl jq tar sha256sum diff3 flock sort systemctl pg_dump; do command -v "$t" >/dev/null || die "$t is needed (apt-get install curl jq diffutils postgresql-client)"; done
  for t in "${SERVICES[@]}"; do [[ -f $UNITS/$t.service ]] || die "$UNITS/$t.service does not exist: this command upgrades an installation made with the install guide"; done
  [[ -f $ETC/apelora.env ]] || die "$ETC/apelora.env does not exist"
  install -d -m 0700 "$STATE"
  ARCH=$(uname -m)
  case $ARCH in x86_64 | aarch64) ;; arm64) ARCH=aarch64 ;; *) die "there is no release for $ARCH" ;; esac
  CURRENT=$(installed_tag)
  [[ $CURRENT == "$OLDEST" ]] || newer "$CURRENT" "$OLDEST" || die "$CURRENT is older than $OLDEST: upgrade by hand once (docs/guides/installing-apelora.md, Upgrading Apelora)"
  TRUST=${TRUST:-$(setting "$ETC/upgrade.env" APELORA_UPGRADE_TRUST)}
  TRUST=${TRUST:-signature}
  case $TRUST in
    signature) ;;
    attestation) gh attestation verify --help >/dev/null 2>&1 || die "--trust attestation needs GitHub CLI 2.49 or later (docs/guides/installing-apelora.md, step 3.4)" ;;
    *) die "trust is signature or attestation, not $TRUST" ;;
  esac
  CHANNEL=$(setting "$ETC/upgrade.env" APELORA_UPGRADE_CHANNEL)
  if [[ -z $CHANNEL ]]; then case $(kind_of "$CURRENT") in 0) CHANNEL=alpha ;; 1) CHANNEL=beta ;; 2) CHANNEL=rc ;; *) CHANNEL=stable ;; esac; fi
  channel_kind "$CHANNEL" >/dev/null
}
need_signers() {
  [[ $TRUST == signature ]] || return 0
  [[ -r $ETC/allowed_signers ]] && ! grep -q PLACEHOLDER-NOT-A-KEY "$ETC/allowed_signers" ||
    die "no release key is trusted on this host: put the keys from SECURITY.md in $ETC/allowed_signers, or choose --trust attestation (docs/guides/installing-apelora.md, Trust the release keys)"
}
healthy_now() {
  # A restart or a lost connection a moment ago is no reason to skip the night.
  wait_for "$HEALTH_WAIT" api_is "$CURRENT" || die "the installed release $CURRENT is not running or not ready: fix that first (docs/runbooks/troubleshooting.md). An upgrade is not a repair"
  wait_for "$HEALTH_WAIT" worker_ready || die "the worker is not ready: fix that first (journalctl -u apelora-deployment-worker)"
  if wait_for "$HEALTH_WAIT" incus_connected; then INCUS_BEFORE=1; else INCUS_BEFORE=0; warn "Apelora is not connected to Incus now, so the upgrade cannot check it afterwards"; fi
}
room() {  # <directory> <MiB>
  local free
  free=$(df -Pm "$1" | awk 'NR == 2 { print $4 }')
  [[ $free -ge $2 ]] || die "$1 has $free MiB free; $2 are needed"
}

# Everything that can be found out while the old release still runs.
prepare() {  # <tag>
  local tag=$1 plan
  need_signers
  healthy_now
  [[ -d $(backup_dir) ]] || die "the backup directory $(backup_dir) does not exist (docs/runbooks/apelora-database-backup.md)"
  room "$STATE" 1024
  room "$BIN" 256
  room "$(backup_dir)" 512
  fetch "$tag"
  shipped_now
  plan_config
  GOING_BACK=unknown PENDING=unknown
  if plan=$(as_owner "$NEW/bin/apelora-control-plane" migrate --plan 2>/dev/null); then
    PENDING=$(sed -n 's/^pending-migrations: //p' <<<"$plan")
    GOING_BACK=$(sed -n 's/^going-back: //p' <<<"$plan")
  fi
}
show_plan() {
  local what f live
  say "from $CURRENT to $1"
  case $GOING_BACK in
    without-restore) say "database: $PENDING change(s); $CURRENT keeps working on them, so going back loses nothing" ;;
    needs-restore) say "database: $PENDING change(s) that $CURRENT cannot use; going back needs the backup" ;;
    *) say "database: $1 cannot say in advance what it changes" ;;
  esac
  while read -r what f live; do
    case $what in
      add) say "new file: $live" ;;
      replace) say "replaced: $live" ;;
      merge) say "merged with this host's changes: $live" ;;
      conflict) say "kept as it is: $live. The release changed the same lines, or its own copy is not known; its version goes to $live.apelora-new" ;;
    esac
  done <"$NEW/config.list"
}

apply() {  # <tag> <attended: 1 or 0>
  local tag=$1 attended=$2 why=""
  prepare "$tag"
  show_plan "$tag"
  if [[ $GOING_BACK == needs-restore && $ACCEPT_RESTORE != 1 ]]; then
    die "read the release notes, then run it again with --accept-restore. Nothing was changed"
  fi
  if [[ $attended == 0 ]] && grep -q '^conflict ' "$NEW/config.list"; then
    die "a configuration file needs a person: run 'apelora-upgrade.sh apply $tag'. Nothing was changed"
  fi
  keep_previous
  BACKUP="" AWAY=0 STOPPED_AT=$SECONDS
  # An interrupted upgrade goes back too. (Kept simple: each step reports by its exit status.)
  trap 'why=interrupted; go_back "$tag" "$why"' INT TERM HUP
  say "stopping the worker and the control plane; applications keep running"
  if ! stop_services; then why="the services did not stop"
  elif ! back_up; then why="the database backup failed"
  elif ! install_new; then why="the files could not be installed"
  elif ! as_owner "$BIN/apelora-control-plane" migrate; then why="upgrading the tables failed"
  elif ! start_services "$tag"; then why="$tag did not come up"
  fi
  if [[ -n $why ]]; then go_back "$tag" "$why"; fi
  trap - INT TERM HUP
  # Which release the kept one was replaced by: `rollback` undoes this upgrade and no other.
  echo "$tag" >"$STATE/previous/replaced-by"
  rm -rf "$STATE/shipped"
  cp -R "$NEW/files" "$STATE/shipped"
  echo "$tag" >"$STATE/shipped/tag"
  rm -rf "$NEW" "$STATE/failed-$tag"
  update_self
  record upgraded "$CURRENT" "$tag"
  say "done: $tag runs. The API and the screens were away for about $AWAY s"
}
go_back() {  # <tag> <why>: never returns
  trap - INT TERM HUP
  warn "$2. Putting $CURRENT back"
  journalctl -u apelora-control-plane -u apelora-deployment-worker -n 20 --no-pager -o cat 2>/dev/null >&2 || true
  touch "$STATE/failed-$1"
  stop_services || true
  if put_back && start_services "$CURRENT"; then
    record went-back "$CURRENT" "$1" "$2"
    die "$1 was not installed: $2. $CURRENT runs again, with its data"
  fi
  record broken "$CURRENT" "$1" "$2"
  restore_help
  exit 3
}

main() {
  local cmd=${1:-} tag="" by wait
  [[ $# -gt 0 ]] && shift
  RECORDED=0 TARGET="" WHY_FILE=""
  FROM="" TRUST="" ACCEPT_RESTORE=0 INCUS_BEFORE=0 OFFERED="" AWAY=0 STOPPED_AT=0
  while (($#)); do
    case $1 in
      --trust) TRUST=${2:?--trust needs signature or attestation}; shift 2 ;;
      --from) FROM=${2:?--from needs a directory}; shift 2 ;;
      --accept-restore) ACCEPT_RESTORE=1; shift ;;
      -*) usage >&2; exit 2 ;;
      *) [[ -z $tag ]] || { usage >&2; exit 2; }; tag=$1; shift ;;
    esac
  done
  case $cmd in
    check | plan | apply | rollback | auto | status) ;;
    -h | --help | help) usage; exit 0 ;;
    *) usage >&2; exit 2 ;;
  esac
  if [[ -n $tag ]]; then valid_tag "$tag" || die "$tag is not a release tag, for example v0.1.0-alpha.23"; fi
  if [[ -n $FROM ]]; then FROM=$(cd "$FROM" && pwd -P); [[ -n $tag ]] || die "--from needs the release's tag"; fi
  SCRIPTS=$(cd "$(dirname "$(readlink -f "${BASH_SOURCE[0]}")")/.." && pwd -P)
  NEW=$STATE/new
  umask 022
  preflight
  if [[ $cmd != status && $cmd != check ]]; then
    exec 9>"$LOCK"
    flock -n 9 || die "another upgrade is running"
  fi
  if [[ $cmd == auto ]]; then
    WHY_FILE=$STATE/why
    rm -f "$WHY_FILE"
    trap nightly_end EXIT
  fi

  if [[ $cmd == status ]]; then
    say "installed: $CURRENT; running: $(v=$(running_version); echo "${v:-not answering}"); channel: $CHANNEL; trust: $TRUST"
    if [[ -f $STATE/last.json ]]; then say "last upgrade:"; cat "$STATE/last.json"; else say "no upgrade by this command yet"; fi
    return 0
  fi
  if [[ $cmd == rollback ]]; then
    [[ -f $STATE/previous/tag ]] || die "there is no earlier release to put back"
    tag=$(<"$STATE/previous/tag")
    [[ $tag != "$CURRENT" ]] || die "$tag runs already"
    by=$(replaced_by)
    [[ -z $by || $by == "$CURRENT" ]] ||
      die "$CURRENT was not installed by this command: the release it kept is $tag, from before its upgrade to $by. To go back, install the release from before $CURRENT by hand (docs/guides/installing-apelora.md, Upgrading Apelora). Nothing was changed"
    if incus_connected; then INCUS_BEFORE=1; fi
    say "putting $tag back in place of $CURRENT; the database stays as it is"
    STOPPED_AT=$SECONDS
    stop_services || true
    if put_back && start_services "$tag"; then
      # Not again by itself: somebody decided against it.
      touch "$STATE/failed-$CURRENT"
      record rolled-back "$CURRENT" "$tag"
      say "done: $tag runs"
      return 0
    fi
    record broken "$CURRENT" "$tag" "rollback"
    restore_help
    exit 3
  fi

  if [[ -z $tag ]]; then
    OFFERED=$(offered)
    if [[ $cmd == auto ]]; then
      wait=$(setting "$ETC/upgrade.env" APELORA_UPGRADE_WAIT_DAYS)
      wait=${wait:-3}
      [[ $wait =~ ^[0-9]{1,3}$ ]] || die "APELORA_UPGRADE_WAIT_DAYS is a number of days, not $wait"
      tag=$(candidate "$wait")
      if [[ -z $tag ]]; then
        tag=$(candidate 0)
        say "nothing to install: $CURRENT is installed${tag:+, and $tag is not $wait days old yet}"
        tell current "$CURRENT" "" ""
        return 0
      fi
      if [[ -e $STATE/failed-$tag ]]; then
        warn "$tag was tried or rolled back before, so it is not installed by itself again. Install it with 'apelora-upgrade.sh apply $tag', or wait for the next release"
        return 0
      fi
    else
      tag=$(candidate 0)
    fi
  fi
  if [[ -z $tag ]]; then
    say "$CURRENT is the newest release this host can take (channel $CHANNEL, trust $TRUST)"
    if [[ $TRUST == signature ]]; then
      TRUST=attestation OFFERED=$(TRUST=attestation offered)
      tag=$(candidate 0)
      if [[ -n $tag ]]; then say "$tag is published, but its maintainers have not signed it yet"; fi
    fi
    return 0
  fi
  newer "$tag" "$CURRENT" || die "$tag is not newer than the installed $CURRENT (to go back: apelora-upgrade.sh rollback)"
  case $cmd in
    check) say "$tag is available; $CURRENT is installed. Notes: https://github.com/$REPO/releases/tag/$tag" ;;
    plan) prepare "$tag"; show_plan "$tag"; rm -rf "$NEW"; say "nothing was changed. To do it: apelora-upgrade.sh apply $tag" ;;
    apply) apply "$tag" 1 ;;
    auto) TARGET=$tag; apply "$tag" 0 ;;
  esac
}

# In a function, read whole before it runs: an upgrade replaces this file.
main "$@"
exit 0
