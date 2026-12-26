# ADR 0030 — One command upgrades Apelora, and goes back by itself

Status: **accepted** (2026-12-25, owner: "everything should be automated") · Date: 2026-12-25

## Context

Upgrading Apelora took twelve steps by hand: download, check, back up, stop, copy, compare the
units, upgrade the tables, start, check. Each step was documented and most were tested, but a
person had to do them in the right order, and going back was another list. Installations that are
hard to upgrade stay on old releases, without their fixes.

`scripts/ops/upgrade.sh` checks a signed bundle and stages its files. It never stops a service,
upgrades the tables or checks the result.

What the design has to respect:

- **Only Apelora's own releases are installed.** [ADR 0010](0010-disconnected-installations.md)
  makes a maintainer's signature the proof. No release key is published yet, so no published
  release has a signature. The guide's route by hand accepts the build attestation instead.
- **An upgrade must not lose data.** The previous release keeps running on the tables of the next
  one, except after a contracting change ([ADR 0025](0025-schema-changes-expand-then-contract.md)).
- **Applications keep running.** Apelora is not in their traffic path.
- **Administrators change the installed files**, at least the host names in the web server's file.

## Decision

1. **One command.** `scripts/ops/apelora-upgrade.sh apply` does every step of the guide.
   `check` and `plan` change nothing. It is a shell script with Debian's own tools, so that it
   works when Apelora itself does not.
2. **Everything that can be checked is checked before anything stops:** the release's checksums
   and its proof of origin, that its programs run on this host, that the installed release is
   healthy, free space, what each configuration file becomes, and whether the previous release
   could run on the new tables (`apelora-control-plane migrate --plan`).
3. **The backup is taken while the services are stopped**, so going back with it would lose
   nothing. The services are away for the length of the backup as well.
4. **It goes back by itself.** The upgrade counts only when both services are ready, report the new
   version, reach Incus if they did before, and stay up. Otherwise the previous files are put back
   and started. The database is left as it is, because the previous release runs on it. The tool
   never restores a database: that replaces data, so a person decides. An upgrade that could need
   it is refused without `--accept-restore`.
5. **The host's own changes are kept.** Each configuration file is merged from three versions: the
   host's, the one the installed release shipped, and the new one. If both sides changed the same
   lines, the host's file stays and the release's goes next to it.
6. **A nightly timer is offered, not switched on.** `apelora-upgrade.timer` runs `auto`: the newest
   release of the installed kind, once it is three days old. It never installs an upgrade that
   needs a person (a conflict, or a possible restore), and never tries a failed release twice.
7. **Trust is a setting, and the signature is the default.** `APELORA_UPGRADE_TRUST=attestation`
   accepts the release archives when GitHub's attestation says that Apelora's release workflow
   built them from that tag. That is the check the route by hand already makes. An administrator
   chooses it knowing that a compromised workflow could then publish a release that installs
   itself. `upgrade.sh` still refuses an unsigned bundle.
8. **The worker finishes the job in the cluster.** After an upgrade it syncs the network rules of
   each deployed application once (`application_deployments.network_synced_version`), so a changed
   rule reaches applications that nobody deploys again.
9. **Incus and Debian are not upgraded by this command.** Incus upgrades member by member, only to
   the tested release, and its database cannot go back ([ADR 0017](0017-follow-the-newest-incus-release.md)).

10. **A person hears about it.** The command leaves a small record that everybody on the host may
    read, and the worker raises a built-in alert from it. The control plane does not start or
    change an upgrade.

## Consequences

- An upgrade is one command, or none. Alpha installations follow every alpha if the timer is on.
- The upgrade bundle carries the install files (`files/`), under the same signature. The signed
  route works from the first release that has them.
- A maintainer withdraws a bad release by putting "withdrawn" in its title: the command then skips
  it.
- With one control plane, the API is away for a few seconds. Upgrades without that gap need
  [several control planes](../guides/several-control-planes.md), upgraded one after the other.

## Alternatives considered

- **Operating-system packages** (`.deb`). They would give a familiar command, but not the way back,
  the order of the steps or the check that the result works. They can be added later around the
  same script.
- **An upgrade button in the Console.** The control plane would need the right to replace itself
  and the owner's database login, which [ADR 0023](0023-schema-changes-run-by-the-owner-services-run-least-privilege.md)
  took away from it.
- **Restoring the database automatically.** It would discard whatever was written since, on the
  judgement of a script.
