#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# Self-test for scripts/ops/apelora-upgrade.sh, in a throwaway directory (APELORA_UPGRADE_ROOT).
# The releases, their signatures and checksums are real files made here; the programs, systemctl,
# curl, gh, nginx and pg_dump are stand-ins, so no service, database or website is touched. It proves the
# order of the steps and every way back, not a real upgrade: scripts/test-cluster/upgrade-drill.sh
# does that. Linux only (GNU tools); on a Mac it runs itself in a container when Docker is there.
set -euo pipefail

here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)
root=$(cd "$here/../.." && pwd -P)
if [[ $(uname -s) != Linux ]]; then
  command -v docker >/dev/null || { echo "skip: needs Linux or Docker"; exit 0; }
  exec docker run --rm -v "$root":/src:ro debian:13 bash -c \
    'apt-get update -qq && apt-get install -yqq jq openssh-client diffutils >/dev/null 2>&1 && bash /src/scripts/ops/test-apelora-upgrade.sh'
fi

work=$(mktemp -d "${TMPDIR:-/tmp}/apelora-upgrade-test.XXXXXX")
trap 'rm -rf "$work"' EXIT
ARCH=$(uname -m)
[[ $ARCH != arm64 ]] || ARCH=aarch64
OLD=v0.1.0-alpha.90 GOOD=v0.1.0-alpha.91
R=$work/root
releases=$work/releases
log=$work/log
mkdir -p "$releases" "$work/stub"
fails=0
pass() { echo "PASS  $1"; }
flunk() { echo "FAIL  $1"; fails=$((fails + 1)); sed 's/^/      /' "$log" | tail -n 15; }
ok() { local what=$1; shift; if "$@" >/dev/null 2>&1; then pass "$what"; else flunk "$what"; fi; }
run() {  # <wanted exit status> <what> <arguments>...
  local want=$1 what=$2 got=0
  shift 2
  PATH="$work/stub:$PATH" APELORA_UPGRADE_ROOT=$R APELORA_UPGRADE_START_WAIT=2 APELORA_UPGRADE_HEALTH_WAIT=2 APELORA_UPGRADE_SETTLE=0 \
    bash "$R/usr/local/lib/apelora/scripts/ops/apelora-upgrade.sh" "$@" >"$log" 2>&1 || got=$?
  if [[ $got == "$want" ]]; then pass "$what"; else flunk "$what (exit $got, wanted $want)"; fi
}

# --- Stand-ins ------------------------------------------------------------------------------------
# A service "runs" while $R/run/<unit>.up holds the version that was started.
cat >"$work/stub/systemctl" <<S
#!/usr/bin/env bash
echo "systemctl \$*" >>"$work/calls"
unit=\${!#}; unit=\${unit%.service}
case "\$1" in
  stop) rm -f "$R/run/\$unit.up" ;;
  start) "$R/usr/local/bin/\$unit" serve && "$R/usr/local/bin/\$unit" --version | cut -d' ' -f2 >"$R/run/\$unit.up" ;;
  is-active) [[ \$unit == nginx || -f "$R/run/\$unit.up" ]] ;;
  show) echo 0 ;;
esac
S
cat >"$work/stub/nginx" <<S
#!/usr/bin/env bash
! grep -q BROKEN "$R/etc/apelora/serve/"*.conf
S
cat >"$work/stub/curl" <<S
#!/usr/bin/env bash
out="" url=""
while ((\$#)); do case \$1 in -o) out=\$2; shift 2 ;; -*max-time | --noproxy | --retry | -H) shift 2 ;; -*) shift ;; *) url=\$1; shift ;; esac; done
cp=$R/run/apelora-control-plane.up
case \$url in
  http://127.0.0.1:18080/api/v1/health) [[ -f \$cp ]] && printf '{"version":"%s","incus":{"connected":true}}' "\$(<\$cp)" ;;
  http://127.0.0.1:18080/api/v1/ready) [[ -f \$cp ]] ;;
  http://127.0.0.1:9471/readyz) [[ -f $R/run/apelora-deployment-worker.up ]] ;;
  https://api.github.com/repos/Apelora/apelora-fabric/releases*) cat "$releases/list.json" ;;
  https://api.github.com/repos/Apelora/apelora-fabric/attestations/*) echo '{"attestations":[{"bundle":{"proof":1}}]}' ;;
  https://github.com/Apelora/apelora-fabric/releases/download/*) cp "$releases/\${url#*/download/}" "\$out" 2>/dev/null || exit 22 ;;
  *) echo "unexpected request: \$url" >&2; exit 7 ;;
esac
S
cat >"$work/stub/gh" <<S
#!/usr/bin/env bash
echo "gh \$*" >>"$work/calls"
[[ \$* == *--help* || ! -e "$work/forged" ]]
S
printf '#!/bin/sh\n' >"$work/stub/pg_dump"
chmod +x "$work"/stub/*

# --- Releases -------------------------------------------------------------------------------------
key=$work/release-key
ssh-keygen -q -t ed25519 -f "$key" -N "" -C release@test
# program <file> <name> <tag> <behaviour>: fails to serve (dead), or to migrate (migrate)
program() {
  cat >"$1" <<P
#!/usr/bin/env bash
case "\$1" in
  --version) echo "$2 ${3#v}" ;;
  serve) [[ "$4" != dead ]] ;;
  migrate)
    echo "migrate \${2:-} ${3} as \$DATABASE_URL" >>"$work/calls"
    if [[ "\${2:-}" == --plan ]]; then
      echo "pending-migrations: 1"
      if [[ "$4" == contract ]]; then echo "going-back: needs-restore"; else echo "going-back: without-restore"; fi
      exit 0
    fi
    [[ "$4" != migrate ]] ;;
esac
P
  chmod 0755 "$1"
}
sums() { (cd "$1" && shift && sha256sum -- "$@"); }
release() {  # <tag> <behaviour> <signed: 1 or 0> [<edit: a command run in the install files>]
  local tag=$1 how=$2 signed=$3 edit=${4:-:} d t=$work/make b
  d=$releases/$tag b=apelora-bundle-$tag-$ARCH
  rm -rf "$t" "$d"
  mkdir -p "$d" "$t/$b/bin" "$t/$b/web/studio" "$t/$b/web/console"
  (cd "$root" && . scripts/release/install-files.sh && copy_install_files "$t/files")
  # The real backup script needs a database: a stand-in that says what it was given.
  cat >"$t/files/scripts/ops/db-backup.sh" <<'B'
[[ ! -e $APELORA_BACKUP_DIR/refuse ]] || { echo "error: no room" >&2; exit 1; }
f=$2/apelora-db-test.dump
echo "backup as $DATABASE_URL keep ${APELORA_BACKUP_KEEP:-}" >"$f"
echo "backup written: $f (10 bytes, sha256 x, 0s); kept 1, removed 0"
B
  (cd "$t/files" && eval "$edit")
  program "$t/$b/bin/apelora-control-plane" apelora-control-plane "$tag" "$how"
  program "$t/$b/bin/apelora-deployment-worker" apelora-deployment-worker "$tag" "$how"
  program "$t/$b/bin/apelora-dns" apelora-dns "$tag" ok
  echo "studio $tag" >"$t/$b/web/studio/index.html"
  echo "console $tag" >"$t/$b/web/console/index.html"
  echo "version: $tag" >"$t/$b/BUILD-INFO"
  # The archives of the attestation route.
  local cp=apelora-control-plane-$tag-linux-$ARCH w=apelora-deployment-worker-$tag-linux-$ARCH i=apelora-install-files-$tag
  mkdir "$t/$cp" "$t/$w"
  cp "$t/$b/bin/apelora-control-plane" "$t/$cp/"
  cp "$t/$b/bin/apelora-deployment-worker" "$t/$b/bin/apelora-dns" "$t/$w/"
  cp -R "$t/files" "$t/$i"
  tar -C "$t" -czf "$d/$cp.tar.gz" "$cp"
  tar -C "$t" -czf "$d/$w.tar.gz" "$w"
  tar -C "$t" -czf "$d/$i.tar.gz" "$i"
  tar -C "$t/$b/web/studio" -czf "$d/apelora-studio-$tag.tar.gz" .
  tar -C "$t/$b/web/console" -czf "$d/apelora-fabric-console-$tag.tar.gz" .
  # The bundle.
  mv "$t/files" "$t/$b/files"
  (cd "$t/$b" && find . -type f | sed 's|^\./||' | LC_ALL=C sort | xargs sha256sum >"$t/SUMS" && mv "$t/SUMS" SHA256SUMS)
  tar -C "$t" -czf "$d/$b.tar.gz" "$b"
  if [[ $signed == 1 ]]; then
    ssh-keygen -Y sign -f "$key" -n apelora-release "$t/$b/SHA256SUMS" 2>/dev/null
    mv "$t/$b/SHA256SUMS.sig" "$d/$b.sig"
  fi
  sums "$d" "$cp.tar.gz" "$w.tar.gz" "$b.tar.gz" >"$d/SHA256SUMS-services-$ARCH"
  sums "$d" "apelora-studio-$tag.tar.gz" "apelora-fabric-console-$tag.tar.gz" "$i.tar.gz" >"$d/SHA256SUMS-apps"
}
offer() {  # <tag>:<age in days>...: the list the release page gives
  local x tag
  for x in "$@"; do
    tag=${x%:*}
    (cd "$releases/$tag" && printf '%s\n' *) | jq -Rn --arg t "$tag" --arg at "$(date -u -d "${x#*:} days ago" +%Y-%m-%dT%H:%M:%SZ)" \
      '{tag_name: $t, draft: false, published_at: $at, assets: [inputs | {name: .}]}'
  done | jq -s . >"$releases/list.json"
}
# A fresh installation of $OLD, with a host name of its own in the web server's file.
installed() {
  rm -rf "$R" "$work/calls" "$work/forged"
  mkdir -p "$R"/{run,etc/apelora/serve,etc/systemd/system,usr/local/bin,srv/apelora/studio,srv/apelora/console,srv/apelora-backups,var/lib} \
    "$R"/usr/local/lib/apelora/scripts/{ops,release}
  tar -xzf "$releases/$OLD/apelora-control-plane-$OLD-linux-$ARCH.tar.gz" -C "$R/usr/local/bin" --strip-components=1
  tar -xzf "$releases/$OLD/apelora-deployment-worker-$OLD-linux-$ARCH.tar.gz" -C "$R/usr/local/bin" --strip-components=1
  tar -xzf "$releases/$OLD/apelora-studio-$OLD.tar.gz" -C "$R/srv/apelora/studio"
  tar -xzf "$releases/$OLD/apelora-fabric-console-$OLD.tar.gz" -C "$R/srv/apelora/console"
  cp "$root"/infra/systemd/apelora-{control-plane,deployment-worker}.service "$R/etc/systemd/system/"
  cp "$root"/infra/serve/*.conf "$R/etc/apelora/serve/"
  sed -i 's/studio\.example\.internal/studio.corp.test/g' "$R/etc/apelora/serve/apelora.conf"
  cp "$root/scripts/ops/apelora-upgrade.sh" "$R/usr/local/lib/apelora/scripts/ops/"
  cp "$root/scripts/release/verify.sh" "$R/usr/local/lib/apelora/scripts/release/"
  echo 'DATABASE_URL=service' >"$R/etc/apelora/apelora.env"
  echo 'DATABASE_URL=owner' >"$R/etc/apelora/migrate.env"
  echo 'APELORA_API_ADDR=127.0.0.1:18080' >"$R/etc/apelora/control-plane.env"
  printf 'DATABASE_URL=reader\nAPELORA_BACKUP_DIR=%s\nAPELORA_BACKUP_KEEP=30\n' "$R/srv/apelora-backups" >"$R/etc/apelora/db-backup.env"
  printf 'release@test namespaces="apelora-release" %s\n' "$(cut -d' ' -f1,2 "$key.pub")" >"$R/etc/apelora/allowed_signers"
  echo "${OLD#v}" | tee "$R/run/apelora-control-plane.up" >"$R/run/apelora-deployment-worker.up"
}
snapshot() { (cd "$R" && find etc usr srv/apelora -type f -print0 | sort -z | xargs -0 sha256sum); }
runs() { [[ $(<"$R/run/apelora-control-plane.up") == "${1#v}" && $(<"$R/run/apelora-deployment-worker.up") == "${1#v}" ]]; }
last() { [[ $(jq -r .result "$R/var/lib/apelora-upgrade/last.json") == "$1" ]]; }
told() { [[ $(jq -r '"\(.format) \(.needsPerson) \(.result)"' "$R/var/lib/apelora-upgrade-last.json") == "apelora-upgrade/1 $1 $2" ]]; }

release "$OLD" ok 1
release "$GOOD" ok 1 'sed -i "s/keepalive 16/keepalive 32/" infra/serve/apelora.conf; echo "# new" >>infra/systemd/apelora-control-plane.service'
release v0.1.0-alpha.92 dead 1
release v0.1.0-alpha.93 migrate 1
release v0.1.0-alpha.94 contract 1
release v0.1.0-alpha.95 ok 0
release v0.1.0-alpha.96 ok 1 'sed -i "s/server_name studio.example.internal;/server_name studio.example.internal ::1;/" infra/serve/apelora.conf'
release v0.1.0-alpha.97 ok 1 'echo BROKEN >>infra/serve/api-proxy.conf'
release v0.1.0-beta.1 ok 1

echo "== choosing"
offer "$OLD:20" "$GOOD:5" v0.1.0-alpha.95:1
installed
run 0 "check finds the newest signed release" check
ok "check names $GOOD, not the unsigned newer one" grep -q "$GOOD is available" "$log"
run 0 "check with --trust attestation" check --trust attestation
ok "check then names the unsigned one" grep -q "v0.1.0-alpha.95 is available" "$log"
echo APELORA_UPGRADE_CHANNEL=beta >"$R/etc/apelora/upgrade.env"
run 0 "check on the beta channel" check
ok "an alpha is not offered to the beta channel" grep -q "is the newest release this host can take" "$log"
run 1 "an older release is refused" apply "$OLD"
ok "  … because: is not newer than the installed" grep -qF -- "is not newer than the installed" "$log"
run 2 "an unknown command is refused" upgrade

echo "== a plan changes nothing"
installed
before=$(snapshot)
run 0 "plan" plan
ok "it says that going back loses nothing" grep -q "going back loses nothing" "$log"
ok "nothing was changed and nothing was stopped" test "$before" = "$(snapshot)" -a "$(grep -c 'systemctl stop' "$work/calls")" = 0

echo "== an upgrade"
run 0 "apply" apply
ok "both services run $GOOD" runs "$GOOD"
ok "the screens are $GOOD's" grep -q "$GOOD" "$R/srv/apelora/studio/index.html"
ok "the release's change to the web server file is merged" grep -q "keepalive 32" "$R/etc/apelora/serve/apelora.conf"
ok "this host's own name in it is kept" grep -q "server_name studio.corp.test;" "$R/etc/apelora/serve/apelora.conf"
ok "the unit is replaced" grep -q "^# new" "$R/etc/systemd/system/apelora-control-plane.service"
ok "the worker stopped first, the tables came last, and the control plane started before the worker" awk '
  /stop apelora-deployment-worker/ {a = NR} /stop apelora-control-plane/ {b = NR} /^migrate  / {c = NR}
  /start apelora-control-plane/ {d = NR} /start apelora-deployment-worker/ {e = NR} END {exit !(a && a < b && b < c && c < d && d < e)}' "$work/calls"
ok "the tables are upgraded as their owner, not as the backup's login" grep -q "^migrate  $GOOD as owner$" "$work/calls"
ok "the backup uses its own login and settings" grep -q "backup as reader keep 30" "$R/srv/apelora-backups/apelora-db-test.dump"
ok "the record says upgraded" last upgraded
run 0 "a second apply has nothing to do" apply
ok "it names the newer release that is not signed yet" grep -q "v0.1.0-alpha.95 is published, but its maintainers have not signed it" "$log"
run 0 "status" status
run 0 "rollback" rollback
ok "both services run $OLD again" runs "$OLD"
ok "the web server file is this host's old one" grep -q "keepalive 16" "$R/etc/apelora/serve/apelora.conf"
run 0 "the timer leaves a release alone that was rolled back" auto
ok "it still runs $OLD" runs "$OLD"

echo "== going back after an upgrade by hand"
# by_hand <tag>: what the guide's route by hand leaves: other programs, and no word to this command.
by_hand() {
  tar -xzf "$releases/$1/apelora-control-plane-$1-linux-$ARCH.tar.gz" -C "$R/usr/local/bin" --strip-components=1
  tar -xzf "$releases/$1/apelora-deployment-worker-$1-linux-$ARCH.tar.gz" -C "$R/usr/local/bin" --strip-components=1
  echo "${1#v}" | tee "$R/run/apelora-control-plane.up" >"$R/run/apelora-deployment-worker.up"
}
for record in new old; do
  installed
  run 0 "apply" apply "$GOOD"
  if [[ $record == old ]]; then rm "$R/var/lib/apelora-upgrade/previous/replaced-by"; fi
  by_hand v0.1.0-alpha.95
  before=$(snapshot)
  run 1 "rollback does not put back a release from before another upgrade ($record record)" rollback
  ok "  … because: was not installed by this command" grep -qF -- "v0.1.0-alpha.95 was not installed by this command" "$log"
  ok "nothing was changed" test "$before" = "$(snapshot)"
  ok "v0.1.0-alpha.95 still runs" runs v0.1.0-alpha.95
done

echo "== the timer"
installed
offer "$OLD:20" "$GOOD:5"
jq '.[1].name = "Apelora (withdrawn)"' "$releases/list.json" >"$work/list" && cp "$work/list" "$releases/list.json"
run 0 "auto skips a withdrawn release" auto
ok "it still runs $OLD" runs "$OLD"
ok "nothing needs a person" told false current
offer "$OLD:20" "$GOOD:2"
run 0 "auto waits while the release is younger than three days" auto
ok "it still runs $OLD" runs "$OLD"
offer "$OLD:20" "$GOOD:3"
run 0 "auto installs it on the third day" auto
ok "it runs $GOOD" runs "$GOOD"
ok "nothing needs a person" told false upgraded
ok "the worker's account can read the record" test "$(stat -c %a "$R/var/lib/apelora-upgrade-last.json")" = 644

echo "== releases that fail go back by themselves"
for bad in v0.1.0-alpha.92 v0.1.0-alpha.93 v0.1.0-alpha.97; do
  installed
  before=$(snapshot)
  offer "$OLD:20" "$bad:5"
  run 1 "auto reports that $bad failed" auto
  ok "$OLD runs again" runs "$OLD"
  ok "every file is as it was" test "$before" = "$(snapshot)"
  ok "the record says went-back" last went-back
  ok "the worker is told that it needs a person" told true went-back
  run 0 "the next night does not try $bad again" auto
  ok "it still needs a person" told true went-back
  ok "$OLD still runs" runs "$OLD"
done
installed
before=$(snapshot)
touch "$R/srv/apelora-backups/refuse"
run 1 "without a backup nothing is installed" apply "$GOOD"
ok "  … because: the database backup failed" grep -qF -- "the database backup failed" "$log"
ok "$OLD runs, every file as it was" test "$before" = "$(snapshot)" -a "$(<"$R/run/apelora-deployment-worker.up")" = "${OLD#v}"

echo "== what needs a person"
installed
before=$(snapshot)
run 1 "a release that cannot be undone needs --accept-restore" apply v0.1.0-alpha.94
ok "  … because: --accept-restore. Nothing was changed" grep -qF -- "--accept-restore. Nothing was changed" "$log"
ok "nothing was changed" test "$before" = "$(snapshot)" -a "$(grep -c 'systemctl stop' "$work/calls")" = 0
run 0 "with --accept-restore it is installed" apply v0.1.0-alpha.94 --accept-restore
installed
offer "$OLD:20" v0.1.0-alpha.96:5
run 1 "the timer does not touch a file both sides changed" auto
ok "  … because: a configuration file needs a person" grep -qF -- "a configuration file needs a person" "$log"
ok "nothing was stopped" test "$(grep -c 'systemctl stop' "$work/calls")" = 0
ok "the worker is told that it needs a person" told true stopped
ok "  … which release, and why" grep -qF -- "a configuration file needs a person" <(jq -r 'select(.to == "v0.1.0-alpha.96") | .why' "$R/var/lib/apelora-upgrade-last.json")
run 0 "apply keeps this host's file" apply
ok "nothing needs a person any more" told false upgraded
ok "and puts the release's next to it" grep -q "studio.example.internal ::1;" "$R/etc/apelora/serve/apelora.conf.apelora-new"
ok "the host's own is unchanged" grep -q "server_name studio.corp.test;" "$R/etc/apelora/serve/apelora.conf"

echo "== what is never installed"
installed
before=$(snapshot)
run 1 "a release without a signature" apply v0.1.0-alpha.95
ok "  … because: cannot download apelora-bundle-v0.1.0-alpha.95" grep -qF -- "cannot download apelora-bundle-v0.1.0-alpha.95" "$log"
mv "$releases/$GOOD" "$work/kept"; cp -R "$work/kept" "$releases/$GOOD"
printf x >>"$releases/$GOOD/apelora-bundle-$GOOD-$ARCH.tar.gz"
run 1 "a bundle that does not match its checksum" apply "$GOOD"
ok "  … because: does not match its checksum" grep -qF -- "does not match its checksum" "$log"
sums "$releases/$GOOD" "apelora-bundle-$GOOD-$ARCH.tar.gz" >"$releases/$GOOD/SHA256SUMS-services-$ARCH"
cp "$releases/$OLD/apelora-bundle-$OLD-$ARCH.sig" "$releases/$GOOD/apelora-bundle-$GOOD-$ARCH.sig"
run 1 "a bundle with another bundle's signature" apply "$GOOD"
ok "  … because: did not verify" grep -qF -- "did not verify" "$log"
sed -i "/apelora-bundle/d" "$releases/$GOOD/SHA256SUMS-services-$ARCH"
run 1 "a bundle the checksum file does not name" apply "$GOOD"
ok "  … because: is not in the release's checksum files" grep -qF -- "is not in the release's checksum files" "$log"
rm -rf "${releases:?}/$GOOD"; mv "$work/kept" "$releases/$GOOD"
touch "$work/forged"
run 1 "an archive whose build attestation does not verify" apply "$GOOD" --trust attestation
ok "  … because: the build attestation of" grep -qF -- "the build attestation of" "$log"
rm "$work/forged"
sed -i 's/ssh-ed25519 .*/PLACEHOLDER-NOT-A-KEY/' "$R/etc/apelora/allowed_signers"
run 1 "anything, while no release key is trusted" apply "$GOOD"
ok "  … because: no release key is trusted" grep -qF -- "no release key is trusted" "$log"
installed_before=$(snapshot)
ok "nothing was installed by any of them" test "$(grep -v allowed_signers <<<"$before")" = "$(grep -v allowed_signers <<<"$installed_before")"
run 0 "with --trust attestation it needs no key" apply v0.1.0-alpha.95 --trust attestation
ok "it asked for this workflow at this tag" grep -q -- "--signer-workflow Apelora/apelora-fabric/.github/workflows/release.yml --source-ref refs/tags/v0.1.0-alpha.95" "$work/calls"

echo "== carried in, without a network"
installed
mkdir "$work/carried"
cp "$releases/$GOOD"/{apelora-bundle-*,SHA256SUMS-services-*} "$work/carried/"
rm "$releases/list.json"
run 0 "apply --from a directory" apply "$GOOD" --from "$work/carried"
ok "both services run $GOOD" runs "$GOOD"

echo "== a host that is not well"
installed
rm "$R/run/apelora-deployment-worker.up"
run 1 "an upgrade is not a repair" apply "$GOOD"
ok "  … because: the worker is not ready" grep -qF -- "the worker is not ready" "$log"
(sleep 1; echo "${OLD#v}" >"$R/run/apelora-deployment-worker.up") &
run 0 "a worker that is ready a moment later is waited for" apply "$GOOD"
wait

echo
if [[ $fails -eq 0 ]]; then echo "apelora-upgrade self-test: all checks passed"; exit 0; fi
echo "apelora-upgrade self-test: $fails failed" >&2
exit 1
