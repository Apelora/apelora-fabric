# Backups and upgrades

For administrators: keep Apelora's own database backed up, prove a backup restores, and upgrade Apelora and Incus without stopping your applications. You need shell access to the servers.

This page is the overview and the order of work. Each part links to the runbook with every command and option.

## What needs protecting

| What | Where it lives | How to protect it |
|---|---|---|
| Apelora's records: designs, versions, applications, jobs, people, roles, tokens (as hashes), the audit trail | PostgreSQL | A daily backup and a weekly restore drill (below) |
| The control plane's and worker's settings | `/etc/apelora/apelora.env` on their host, `/etc/apelora/control-plane.env` for the control plane only, and `/etc/apelora/migrate.env` for `apelora-control-plane migrate` (the database owner's connection) | Keep a copy without the secret values in your configuration management |
| Secrets: the two database passwords (the services' role and the owner's), the Incus client certificates and keys, the pinned Incus certificate, the API's TLS key, the key file for the secrets of applications (`/etc/apelora/secret.key`) | Your secret store | Never in a backup. Check during each drill that you can still fetch them |
| Your applications' data | Volumes in Incus storage pools | Volume snapshots and backups ([volumes](../runbooks/volumes.md)) |
| Incus's own state: members, instances, pools | Incus | Incus keeps it on its members |

Your applications keep running while Apelora's control plane, worker or database is down. Incus runs them, and Apelora is not in the path of their traffic.

## Back up Apelora's database

Do this once, when you install. Full commands: [back up and restore Apelora's own database](../runbooks/apelora-database-backup.md).

1. Choose a backup directory that does not depend on the cluster Apelora manages. A member's disk, an Incus pool or the cluster's shared storage will not do. Mount it on the host that runs the backup and create the directory with mode `0700`.
2. Create a PostgreSQL role that may read everything, for backups only.
3. Copy the scripts from `scripts/ops/` to the host, and write `/etc/apelora/db-backup.env` with the connection and the backup directory. Make the file readable by root only.
4. Run one backup by hand. You see three new files: the dump, its checksum and a manifest with the row count of every table.
5. Optionally, encrypt the backups. The backup host needs only a public key. Keep the private key in your secret store.
6. Install the example timers from `infra/systemd/`: a backup every night and a restore drill every Sunday.
7. Set `APELORA_DB_BACKUP_DIR` on the control plane to the backup directory, and restart it. **Administration → Apelora's database backups** in the Console now shows the newest backup and the last verified restore.

A backup that is never restored proves nothing. The restore drill restores the newest backup into a scratch database, checks it, and deletes the scratch database. The Console warns when no backup was made for 26 hours or no restore was verified for 35 days.

For production, also turn on PostgreSQL's continuous archiving, so you lose minutes rather than a day. The runbook shows how.

## Restore Apelora

| Situation | What to do |
|---|---|
| A bad upgrade | Restore the backup you took before it, then put the previous programs back ([offline update, step 7](../runbooks/offline-update.md#7-roll-back-only-if-the-check-fails)) |
| The control plane's host is lost | Restore onto a new Linux host ([section 8 of the backup runbook](../runbooks/apelora-database-backup.md#8-restore-the-plane-onto-a-new-linux-host)) |
| The database is damaged | Restore the newest backup, then replay the archive if you keep one |

Changes made after the backup are lost: new deployments, role changes and audit entries. The runbook lists what to check afterwards.

## Upgrade Apelora

**The short way:** from `v0.1.0-alpha.24`, one command does all of this, checks the result and goes back by itself if the new release does not work. It can run every night. See [upgrade Apelora](../runbooks/upgrade-apelora.md). The steps below do the same by hand.

A new release replaces the control plane, the worker and the two screens. `apelora-control-plane migrate` then upgrades the database's tables, before the services start. That step cannot be undone, so back up the database first. All commands run as root on the Apelora host (Debian 13).

1. **Get the release and check it.** Download the archives and checksums for your architecture, as in [install Apelora, step 3](installing-apelora.md#3-get-the-programs). Every file must report `OK`. Or download the release's upgrade bundle for your architecture and its signature (`apelora-bundle-<tag>-<arch>.tar.gz` and `.sig`), as in [upgrading Apelora, with the upgrade bundle](installing-apelora.md#with-the-upgrade-bundle). A release's bundle is signed by a maintainer after it is published; until its `.sig` is there, use the archives. Without internet access, carry the archives or the bundle and its signature in ([offline update](../runbooks/offline-update.md)).
2. **Read the release notes.** They say whether a setting changed.
3. **Back up the database.** Run the backup by hand and keep the file name.
4. **Stop the worker, then the control plane.** The worker goes first, so it takes no new job. A job it is running gets 20 seconds to finish; otherwise it goes back to the queue and runs when the worker is started again. The control plane then ends open terminal sessions and gives requests in progress up to 20 seconds. Running applications are not affected. A request made now is refused, not lost.
5. **Install the new files.** Replace the two programs and the screens' files, keeping the same owner and permissions. Keep your settings and certificates as they are. Compare the units and web server files with the release's install files ([upgrading Apelora by hand](installing-apelora.md#by-hand-from-the-release-archives), step 5). From a signed bundle, `scripts/ops/upgrade.sh` checks the signature, stages the files and keeps the previous copies for a rollback; with the release archives, replace the files by hand.
6. **Upgrade the tables.** Run the new `apelora-control-plane migrate` with the owner's connection from `/etc/apelora/migrate.env` ([upgrading Apelora by hand](installing-apelora.md#by-hand-from-the-release-archives), step 6). It prints `Applied <n> migration(s) …` or `The database schema is current …`. If it stops with an error, do not start the services: roll back (below). Releases up to `v0.1.0-alpha.13` have no `migrate` and upgrade the tables when they start, so skip this step for them.
7. **Start the control plane, then the worker.** A service that finds the tables older than it needs does not start, and its log says to run `migrate`.
8. **Check.** The Console's **Administration → System** shows the new version: the release without its `v`, for example `0.1.0-alpha.26` (releases up to `v0.1.0-alpha.12` show `0.0.0`). **Servers → Preflight** passes as before. A restart of a test application completes in **Operations**.

If the check fails, roll back: stop both services, put the previous programs back, and start them again. A release after `v0.1.0-alpha.16` usually works on the tables of the next one, so the database stays as it is. If the control plane stops with `the database's schema is newer than this program`, restore the database from step 3 and start it again. If the previous release is `v0.1.0-alpha.13` or earlier, it changes the tables itself when it starts: put the owner's `DATABASE_URL` line from `migrate.env` into `apelora.env` before you start it ([upgrading Apelora](installing-apelora.md#upgrading-apelora)).

## Upgrade Incus

Apelora does not install Incus. You upgrade the package on each server. Apelora moves the instances off and back, one server at a time. Full procedure: [a rolling Incus upgrade](../runbooks/incus-rolling-upgrade.md).

Apelora follows the newest Incus release. **Servers → Upgrades** compares each server's release with the release this version of Apelora was tested with. Preflight warns when a server runs a release with known security fixes missing.

### Before you start

1. Open **Servers → Upgrades**. It must show *Nothing blocks upgrading the next member*. Every server must answer.
2. Open **Servers → Members**. The cluster database must show *Majority safe*, with a voter to spare.
3. Read the Incus release notes for the target release.
4. Back up Apelora's database.

### With the Upgrade assistant

The **Upgrade assistant** on **Servers → Upgrades** remembers where you are. It takes spare and stand-by servers first and the database leader last. Each step asks you to type a word to confirm it.

1. Choose **Start the upgrade** and type `upgrade`. The assistant lists the servers in order and marks *this member*.
2. Choose **Evacuate this member** and type the server's name. Its instances move to other servers after the same dry run as on Members.
3. On that server, upgrade the Incus package and restart Incus. Apelora does not do this step.
4. Choose **Record the package upgrade** and type the server's name. It is accepted only when the server answers with the new release, or reports *Blocked*.
5. Choose **Restore this member** and type the server's name. Its instances move back.
6. Repeat for the next server the assistant marks. At the end, **Servers → Upgrades** shows *Up to date*.

**Abandon the run** forgets the run. Servers that were evacuated stay evacuated until you restore them from **Servers → Members**.

*Blocked* on a server means the new release changes the cluster's database. Blocked servers stop answering until every server runs the new release, but their instances keep running. Upgrade the remaining servers without waiting.

<p align="center">
  <img src="../screenshots/32-console-servers-upgrades-1440x900.png" alt="Fabric Console, Servers, Upgrades: two Incus releases among four members compared with the pinned release, a Wait before upgrading notice because one member is offline, and the rolling upgrade procedure one member at a time." width="720">
</p>

*Servers → Upgrades while one server is offline: nothing may be upgraded yet. Sample data.*

## If it goes wrong

| What you see | Why | What to do |
|---|---|---|
| **Administration → Apelora's database backups** shows no backup | `APELORA_DB_BACKUP_DIR` is not set, or the timer is not running | Set it and restart the control plane. Check `systemctl list-timers` |
| The backup script stops with a message about the directory | The backup storage is not mounted, or the path is inside a source checkout | Mount the storage. Use an absolute path outside the checkout |
| The restore drill failed | The backup cannot be restored, or a decryption key is missing | Read the drill's result file. Fix it before you need the backup |
| `migrate` stops with an error, or a service does not start after an upgrade | A database upgrade step failed, or `migrate` was not run for the new release | Read the error or the service's log. Run `migrate` if the log asks for it. Roll back as above if you cannot fix it ([install Apelora, if something goes wrong](installing-apelora.md#if-something-goes-wrong)) |
| *Wait before upgrading* on **Servers → Upgrades** | A server does not answer, or the cluster has no majority to spare | Bring the server back first ([a server fails](../runbooks/member-failure.md)) |
| A server does not come back Online after the package upgrade | Incus did not start with the new release | Leave it evacuated and read its Incus log ([rolling upgrade](../runbooks/incus-rolling-upgrade.md#if-something-goes-wrong)) |
| Two database servers are down at once | The cluster lost its majority | [The cluster loses quorum](../runbooks/quorum-loss.md) |

## Before you rely on it

- Backups, the restore drill, encryption and continuous archiving have been tested against a real PostgreSQL. The Console's backup section has only read test records, not a scheduled run.
- Copying the new files and putting the old ones back has been tested. Upgrading, going back to the previous release, and restoring the database from the upgrade's backup have been done on the test cluster, not on a production server. Rehearse an upgrade on a test installation first.
- Upgrading Incus with the package has been done on the test cluster while it held no instances. The Upgrade assistant has been tested only against a simulated cluster.
