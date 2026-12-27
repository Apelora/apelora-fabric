# SPDX-License-Identifier: AGPL-3.0-only
# shellcheck shell=bash
# What an installation needs besides the programs and the screens, at the same paths as in the
# repository. Sourced by package.sh (the install-files archive) and bundle.sh (files/ in the
# upgrade bundle), from the repository's root.
INSTALL_FILES=(
  LICENSE
  docs/guides/installing-apelora.md
  infra/systemd/*.service
  infra/systemd/*.timer
  infra/serve/*.conf
  infra/observe/alerts.yml
  scripts/ops/db-*.sh
  scripts/ops/db-verify.sql
  scripts/ops/wal-*.sh
  scripts/ops/upgrade.sh
  scripts/ops/apelora-upgrade.sh
  scripts/ops/storage-lease.sh
  scripts/release/verify.sh
)

copy_install_files() {  # <directory>
  local f
  for f in "${INSTALL_FILES[@]}"; do
    [[ -f $f ]] || { echo "install-files: $f is missing" >&2; return 1; }
    mkdir -p "$1/$(dirname "$f")"
    cp "$f" "$1/$f"
    case $f in *.sh) chmod 0755 "$1/$f" ;; *) chmod 0644 "$1/$f" ;; esac
  done
}
