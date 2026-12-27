# shellcheck shell=bash
# SPDX-License-Identifier: AGPL-3.0-only
# Sourced by the lab scripts that run a worker of their own against the test cluster. Such a run
# takes the plane record of the project apelora (ADR 0027), and an installed worker that finds
# another plane there stops changing anything until the record is given back.

# For a script without arguments: `no_arguments "$@"`. Without it, `--help` runs the script.
no_arguments() {
  [ "$#" -eq 0 ] || { echo "$(basename "$0") takes no arguments; its first lines say what it does" >&2; exit 2; }
}

# Stops the script while an Apelora worker is installed and running on a machine of the lab.
# LAB_TAKE_PLANE=1 goes on, for a lab whose installation may stand still.
no_installed_worker() {
  local vm state
  [ "${LAB_TAKE_PLANE:-0}" != 1 ] || return 0
  for vm in $(limactl list --format '{{.Name}} {{.Status}}' | awk '$1 ~ /^apelora-incus(-[0-9]+)?$/ && $2 == "Running" {print $1}'); do
    # "inactive" and "unknown" also end with an error; no answer at all is not a no.
    state=$(limactl shell --workdir / "$vm" systemctl is-active apelora-deployment-worker </dev/null 2>/dev/null) || true
    case "$state" in
      inactive | failed | unknown) ;;
      "") echo "could not ask $vm whether an Apelora worker is installed there" >&2; exit 1 ;;
      *)
        cat >&2 <<EOF
An installed Apelora worker runs on $vm. This run would take its plane record, and that worker
would then change nothing. Stop it first (systemctl stop apelora-deployment-worker), or set
LAB_TAKE_PLANE=1. Give the record back afterwards: docs/development/TEST-CLUSTER.md, "Lab runs
beside an installation".
EOF
        exit 1 ;;
    esac
  done
}
