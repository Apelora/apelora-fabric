# Back up and restore Apelora's own database

Use this page to back up Apelora's own PostgreSQL database to storage outside the cluster, to prove each backup with a restore drill, and to restore the control plane onto a new host when its host or database is lost. It is for the administrator who runs the Apelora control plane.

Apelora's database holds its designs, applications, jobs, identities and audit trail. Your running applications do not depend on it: Incus runs them. But without a backup, losing this database loses Apelora's whole record of them.

## Before you start

- You have a root shell on a host that reaches PostgreSQL. This is often the control plane's host, or a separate backup host.
- You can sign in to PostgreSQL as a superuser once, to create the backup role.
- You have storage that does not depend on the cluster Apelora manages (see section 2).
- You have access to your secret store, for the database password and, if you encrypt, the private key.
- On the host that runs the backup:
  - the PostgreSQL client tools (`pg_dump`, `pg_restore`, `psql`) of the **same or a newer major version** than the server, or Docker to run them in a container (see Details);
  - bash 4 or newer (on macOS, run the scripts with `/opt/homebrew/bin/bash`);
  - `sha256sum` or `shasum`;
  - `age` or `openssl`, only if you encrypt backups.

The scripts are in `scripts/ops/` in the Apelora repository:

| Script | What it does |
|---|---|
| `db-backup.sh` | Writes a logical backup (a dump) and removes old ones |
| `db-restore-drill.sh` | Restores a backup into a scratch database, checks it and drops it |
| `db-restore-new-host.sh` | Restores a backup onto an empty database on a new host, checks it and keeps it |
| `wal-archive.sh`, `wal-restore.sh`, `db-basebackup.sh` | Continuous archiving (section 6) |
| `db-common.sh`, `db-verify.sql` | Shared code and checks that the scripts above load from their own directory |

## 1. What to back up, and what is not in the dump

| What | Where it lives | How it is protected |
|---|---|---|
| **Apelora's database**: designs and revisions, applications, jobs, operations, volumes and the records of their backups, machines, identities, roles, approvals, API token hashes, sign-in settings, and the audit trail (append-only) | PostgreSQL | `db-backup.sh` (a logical dump), plus continuous archiving in production (section 6) |
| **Environment configuration** of the control plane and the worker: the `APELORA_*` settings, `RUST_LOG`, the unit files | The control plane's host | Keep a copy **with the secret values removed** in your configuration management, next to the backups. `.env.example` lists every setting. |
| **Secrets**: the database password, the Incus client certificates and keys (deploy and admin identity), the pinned Incus server certificate, the API's TLS key, the key file for the secrets of applications (`/etc/apelora/secret.key`) | Your secret store | **Not in the dump**, and never in the backup directory. A restore needs them, so check during each drill that you can still fetch them. |
| Incus's own state (members, instances, pools) | Incus | Incus recovers its own database from the members. This is not Apelora's job. |
| Application data (volumes) | Incus storage pools | Volume snapshots and backups in the Fabric Console (see [An application's volumes](volumes.md)) |

The dump holds sensitive data: user names, token hashes, the whole audit trail and the layout of the cluster. Treat it like a secret:

- encrypt it (section 4), or keep it on storage that is encrypted at rest;
- let only the backup operators read it.

## 2. Where backups go: outside the managed cluster

The backup directory must not depend on the cluster that Apelora manages. It must **not** be:

- a member's disk;
- an Incus storage pool or volume;
- the SAN that holds the cluster's shared pool.

This matters most in a small installation where the control plane runs as system containers on that same cluster. An outage of the whole cluster then takes the control plane down too, and the backup must survive it.

Use a separate server or a network share, mounted on the host that runs the backup. Copy it on to a second site with your usual tooling.

## 3. Set up the backup host

1. **Mount the off-cluster storage** on the backup host, for example at `/srv/apelora-backups`.
2. **Create the backup directory once**, on the mounted storage, owned by the user the backups run as (`apelora` in the example units; the [install guide](../guides/installing-apelora.md) creates it), with mode `0700`:

   ```sh
   install -d -m 0700 -o apelora -g apelora /srv/apelora-backups
   ```

   The scripts refuse a directory that does not exist. A missing mount then fails loudly instead of filling a local disk.
3. **Create a backup role that can read everything and create the drill's scratch database.** As a PostgreSQL superuser, run:

   ```sql
   CREATE ROLE apelora_backup LOGIN CREATEDB PASSWORD '…';   -- set the password from the secret store
   GRANT pg_read_all_data TO apelora_backup;
   ```

   The drill (section 7) runs with the same environment file as the backup, so as this role, and restores into a new scratch database. Without `CREATEDB` every drill fails with `cannot create the scratch database`. If you drill on another server (`APELORA_DRILL_DATABASE_URL`), leave `CREATEDB` out here and give it to the drill's role on that server.

4. **Copy the scripts.** Copy `db-backup.sh`, `db-restore-drill.sh`, `db-restore-new-host.sh`, `db-common.sh` and `db-verify.sql` from `scripts/ops/` to one directory, for example `/opt/apelora/ops/`. Releases after `v0.1.0-alpha.12` carry them, and the units of section 5, in `apelora-install-files-<tag>.tar.gz` at the same paths. Keep them together: the scripts load `db-common.sh` and `db-verify.sql` from their own directory.
5. **Write the environment file** `/etc/apelora/db-backup.env`, owned by root, mode `0600`:

   ```sh
   DATABASE_URL=postgres://apelora_backup:…@db.internal:5432/apelora?sslmode=verify-full
   # or the standard variables instead: PGHOST, PGPORT, PGUSER, PGDATABASE, PGPASSFILE=/etc/apelora/pgpass
   APELORA_BACKUP_DIR=/srv/apelora-backups
   APELORA_BACKUP_KEEP=30
   # APELORA_BACKUP_AGE_RECIPIENTS=/etc/apelora/backup-recipients.txt   (public keys only, section 4)
   ```

   The scripts never show connection settings on a command line, in their output or in the files they write. They split a URL into the standard `PG*` variables themselves.
6. **Run a first backup by hand.** As root:

   ```sh
   set -a; . /etc/apelora/db-backup.env; set +a
   /opt/apelora/ops/db-backup.sh
   ```

   You should see `backup written: /srv/apelora-backups/apelora-db-<UTC time>.dump (…)`. The backup directory now holds three files for it (see Details).
7. **If you ran the backup as root, give the files to the backup user.** The files are written with mode `0600`, and the scheduled drill runs as `apelora`:

   ```sh
   chown apelora:apelora /srv/apelora-backups/apelora-db-*
   ```

8. **Drill it at once** (section 7).

## 4. Encryption (optional, your choice)

The backup host needs only public material. The script refuses a recipient file that contains a private key.

| Method | Option, or variable | What you give it | File written |
|---|---|---|---|
| age | `--age-recipients FILE` or `APELORA_BACKUP_AGE_RECIPIENTS` | A file with one or more public recipients | `….dump.age` |
| OpenSSL | `--openssl-cert FILE` or `APELORA_BACKUP_OPENSSL_CERT` | An X.509 certificate | `….dump.cms` (CMS, AES-256) |

Give one method, not both. The private key stays in the secret store. It is used only where a drill or a restore runs.

> **Warning:** losing the private key loses every encrypted backup. The drill proves the key is still available.

With no recipient, the dump is written unencrypted (mode `0600`). Encryption at rest is then the job of the backup storage.

## 5. Schedule backups and drills

Example systemd units are in [`infra/systemd/`](../../infra/systemd/):

| Unit | When |
|---|---|
| `apelora-db-backup.service` with `apelora-db-backup.timer` | Every day at 02:15 UTC, with up to 15 minutes of random delay |
| `apelora-db-restore-drill.service` with `apelora-db-restore-drill.timer` | Every Sunday at 04:00 UTC |

Both services run as the user `apelora`, read `/etc/apelora/db-backup.env`, and may write only to `/srv/apelora-backups`. If your backup directory is elsewhere, change `RequiresMountsFor=` and `ReadWritePaths=` in both service files.

1. **Copy the four unit files** to `/etc/systemd/system/`.
2. **Enable both timers:**

   ```sh
   systemctl daemon-reload
   systemctl enable --now apelora-db-backup.timer apelora-db-restore-drill.timer
   ```

3. **Check that the timers are listed:** `systemctl list-timers 'apelora-db-*'`.
4. **Show the backups in the Fabric Console.** Set `APELORA_DB_BACKUP_DIR` on the control plane to the directory the backup script writes to, and restart the control plane. Read access is enough, and the dumps themselves may live elsewhere. Open **Administration → Apelora's database backups**. You should see **Newest backup**, **Last verified restore** and **Latest drill**, and an overall state (see Details). The Console only reads the scripts' records. It runs nothing.
5. **Alert on symptoms, not only on unit failures.** Alert when:
   - the newest `apelora-db-*.json` is older than 26 hours;
   - `restore-drill-last-verified.json` is older than 35 days.

   `ls -t /srv/apelora-backups/apelora-db-*.json | head -1` and the `drilled_at` field of the drill result give both ages. Apelora's built-in alert **Apelora's database restore is not proven** watches the second one when you set `APELORA_RESTORE_DRILL_RECORD` on the worker (see [Alerts](alerts.md)).

## 6. Continuous archiving (recommended for production)

A daily dump can lose up to a day of changes. PostgreSQL's continuous archiving keeps every change, so production installations should use it as well.

PostgreSQL writes every change to its write-ahead log (WAL) first. Continuous archiving copies each completed WAL file (a segment) to off-cluster storage. A **base backup** is a copy of the whole data directory that recovery starts from. Recovery then replays the archived segments on top of it.

> Keep the daily dumps as well. A logical dump restores across PostgreSQL major versions, and the drill checks it automatically. Archiving is physical and tied to one major version.

### Turn on archiving

These steps run on the PostgreSQL server.

1. **Create the archive directory** on off-cluster storage (section 2), for example `/srv/apelora-wal`. It must exist, be an absolute path, and be writable by the PostgreSQL server's user.
2. **Copy `wal-archive.sh`, `wal-restore.sh` and `db-common.sh`** to `/opt/apelora/ops/` on the PostgreSQL server.
3. **Set `APELORA_WAL_DIR=/srv/apelora-wal` in the PostgreSQL server's environment.** The archive script reads it there.
4. **Configure archiving** in `postgresql.conf`:

   ```
   archive_mode = on
   archive_command = '/opt/apelora/ops/wal-archive.sh %p %f'
   archive_timeout = 60
   ```

   `archive_timeout` (60 s here) bounds how long a quiet database waits before it ships a segment. It therefore bounds the changes at risk. Instead of `archive_command`, an `archive_library` also works.
5. **Restart PostgreSQL**, then check the archiver:

   ```sql
   SELECT archived_count, failed_count, last_archived_time, last_failed_time FROM pg_stat_archiver;
   ```

   You should see `archived_count` grow and `failed_count` stay at 0.
6. **Alert** when `last_archived_time` falls behind or `failed_count` grows.

> **Warning:** when archiving fails, WAL files pile up on the server's disk until the disk fills.

### Take base backups

1. **Give a role replication rights.** The role that runs `db-basebackup.sh` needs replication (a superuser has it).
2. **Take a base backup**, weekly or daily:

   ```sh
   DATABASE_URL=postgres://… APELORA_BACKUP_DIR=/srv/apelora-backups APELORA_WAL_DIR=/srv/apelora-wal \
     /opt/apelora/ops/db-basebackup.sh
   ```

   You should see `base backup written: /srv/apelora-backups/base-<UTC time>`. The script uses `pg_basebackup --wal-method=none`, waits until the segment the backup needs is archived, and checks that it is in `APELORA_WAL_DIR`. It writes `base-<UTC time>/` (mode `0700`) and `base-<UTC time>.json` in the backup directory.
3. **Keep the archive complete.** The archive must hold every segment from the oldest base backup you keep onwards.

### Recover to a point in time

1. **Restore the base backup into an empty data directory** on the server you recover to.
2. **Create an empty file `recovery.signal`** in that data directory.
3. **Set the restore command** in its configuration, and `APELORA_WAL_DIR` in the server's environment:

   ```
   restore_command = '/opt/apelora/ops/wal-restore.sh %f %p'
   ```

   To stop at a chosen time, also set `recovery_target_time`.
4. **Start the server.** It replays the archived segments, then opens. When `wal-restore.sh` is asked for a file the archive does not have, it exits 1 and prints nothing. That is how recovery knows it has reached the end.

### Drill it too

At least once a quarter, recover a base backup plus WAL to a chosen time on a separate host. Then run the checks of section 7 against it: point `APELORA_DRILL_DATABASE_URL` at it, and compare it with a dump of the same time.

A standby server (streaming replication) protects against losing the primary's host. It is not a backup: a mistaken delete reaches the standby at once. Use both.

## 7. The restore drill

A backup that has never been restored does not count as one. The drill restores a backup into a new scratch database, checks it and drops it. It never touches the live database.

1. **Load the environment and run the drill on the newest backup:**

   ```sh
   set -a; . /etc/apelora/db-backup.env; set +a
   /opt/apelora/ops/db-restore-drill.sh
   ```

   - To drill a named backup, add `--backup apelora-db-20261021T021500Z.dump`.
   - For an encrypted backup, add `--age-identity FILE`, or `--openssl-key FILE --openssl-cert FILE`.
2. **Read the result.** Each check prints `[ok]`, and the exit status is 0 only when every check passed. The drill writes `restore-drill-last.json` to the backup directory after every drill, and `restore-drill-last-verified.json` after a passing one only.
3. **If the drill failed, treat it as having no backup.** Read `reason` and the checks in `restore-drill-last.json`, fix the cause, run a new backup, and drill again.

**Where to run it.** Preferably against a separate PostgreSQL on another host: set `APELORA_DRILL_DATABASE_URL` to it. That also proves the backup restores away from the control plane. The drill's role needs `CREATEDB`.

**When to run it.** Weekly by timer, after every Apelora upgrade, and after any change to the backup setup, keys or storage.

The Console shows the age of the last verified restore when `APELORA_DB_BACKUP_DIR` points at this directory.

## 8. Restore the plane onto a new Linux host

Use this when the control plane's host or its database is lost. In a small installation, the plane may have run on the cluster it manages.

- If Incus is running, workloads keep running while the plane is down. Only changes wait.
- If the cluster itself is down, recover it first ([The cluster loses quorum](quorum-loss.md)). The plane's restore does not depend on the cluster, so you can do it at the same time on a host outside the cluster.
- The old plane may still be running, or may come back later. Two planes that drive one cluster undo each other's work. This procedure gives the restored plane its own Incus identities, removes the old plane's, and then makes the restored plane the newest copy (steps 8 to 11). From then on, a worker of the old plane changes nothing, even one that still reaches Incus.

1. **Prepare the host.** Any Linux host that can reach the Incus API of the members (port 8443) and the backup storage. Install:
   - PostgreSQL of the same or a newer major version than `contents.server_version` in the backup's manifest (`apelora-db-<time>.dump.json`);
   - the Apelora control plane and worker at **the same release as the backup, or newer**. The manifest's `contents.migrations.latest` must not be above what the binaries know: an older binary refuses to start on it. A newer release upgrades the restored database with `apelora-control-plane migrate` (step 7).
2. **Fetch the secrets** from the secret store:
   - the database password;
   - the pinned Incus server certificate;
   - the API's TLS key;
   - the key file for the secrets of applications and the accounts at registries (`APELORA_SECRET_KEY_FILE`). Without it the restored database holds secrets that nobody can open: each one must be set again;
   - for an encrypted backup, its private key;
   - the old Incus deploy and admin certificates (the `.crt` files only), to read their fingerprints in step 9. Do not use the old keys: the restored plane gets new identities in step 8.
3. **Pick the backup and check its checksum.** Use the newest one with a passing drill if you can:

   ```sh
   cd /srv/apelora-backups && sha256sum -c apelora-db-<time>.dump.sha256
   ```

   You should see `apelora-db-<time>.dump: OK`.
4. **Create an empty database and its roles** on the new host, as the PostgreSQL superuser. `apelora` owns the database. The services sign in as `apelora_service` ([installing Apelora, step 2](../guides/installing-apelora.md#2-postgresql)):

   ```sh
   createuser --login apelora          # then set its password from the secret store
   createuser --login apelora_service  # the same
   createdb --owner apelora apelora
   ```

   An installation whose services signed in as the owner had no `apelora_service`: leave it out.

   Create the backup role again too, as in [section 3, step 3](#3-set-up-the-backup-host). A dump holds no roles: without it, the first backup of the restored database fails with `cannot query …; check the connection settings and that the role may read the database`.

5. **Restore the backup.** Set the addresses first. `DATABASE_URL` names the old, live database: the script only compares its host and port, to refuse restoring onto that server, and never connects to it.

   ```sh
   export DATABASE_URL=postgres://apelora@old-db.internal:5432/apelora
   export APELORA_RESTORE_DATABASE_URL=postgres://apelora@new-host.internal:5432/apelora
   export APELORA_BACKUP_DIR=/srv/apelora-backups
   /opt/apelora/ops/db-restore-new-host.sh
   ```

   It takes the newest backup unless you give `--backup <file>`. For an encrypted backup, add `--age-identity FILE`, or `--openssl-key FILE --openssl-cert FILE`. It restores, runs the drill's checks, and keeps the database. It writes its result to `restore-new-host-last.json` in the backup directory.

   It also marks the restored plane as waiting. You should see `[ok] plane: the restored plane changes nothing in Incus until plane advance runs`. Its worker changes nothing until step 11. If you see `[--] plane: the backup has no plane table` instead, the backup is from a release before the plane record: use `--take-over` in step 11.
6. **Check the restored database** the way the drill does:
   - `SELECT count(*), max(version) FROM _sqlx_migrations WHERE success` equals `contents.migrations.count` and `contents.migrations.latest` in the manifest. The two differ when migration numbers were skipped: 40 migrations up to number 42 is normal;
   - the audit trigger is present: `SELECT tgname FROM pg_trigger WHERE tgname = 'audit_events_no_change'` returns one row.
7. **Restore the configuration.** Put back the environment files (`apelora.env`, `control-plane.env` and `migrate.env`) from configuration management and the secrets from the store. Set `DATABASE_URL` to the new database in `apelora.env` and in `migrate.env`. Then give the service role its rights again, because the restore leaves out every right (`--no-privileges`):

   ```sh
   bash -c 'set -a; . /etc/apelora/migrate.env; set +a; exec /usr/local/bin/apelora-control-plane migrate'
   ```

   You should see `Granted the services' privileges to apelora_service …`. With binaries newer than the backup, it also upgrades the tables. Without `migrate.env` (services that sign in as the owner), skip this.
8. **Make new Incus identities for the restored plane.** Make a new key and certificate for the deploy identity and for the admin identity, on the new host. Trust each on a cluster member with the same restrictions as before. Follow [Rotate Apelora's Incus certificates](certificates.md#rotate-one-certificate), steps 1, 2, 4 and 5, for each identity. Then move the new files to the paths the settings name, as in its step 6, without restarting anything: the services are not running yet.
   - In every registered sector, its administrator does the same for the sector's identity (`APELORA_SECTOR_<NAME>_CLIENT_CERT` and `_KEY`), restricted to the projects the sector admits ([sectors](../guides/sectors.md)).
   - You should see `trusted` and `200` in the checks of step 5 of that page.
9. **Remove the old plane's identities from Incus.** Read the old fingerprints from the old certificates of step 2:

   ```sh
   OLD_DEPLOY_FP=$(openssl x509 -in old-deploy.crt -noout -fingerprint -sha256 | cut -d= -f2 | tr -d ':' | tr 'A-F' 'a-f')
   OLD_ADMIN_FP=$(openssl x509 -in old-admin.crt -noout -fingerprint -sha256 | cut -d= -f2 | tr -d ':' | tr 'A-F' 'a-f')
   echo "$OLD_DEPLOY_FP $OLD_ADMIN_FP"
   ```

   Without the old certificates, find the entries in `incus config trust list -c nfrp` on a member: the ones named for Apelora whose fingerprint is not one of the new ones.

   > **Warning:** after these commands, the old plane can no longer reach Incus. Check that the fingerprints are not those of the new certificates.

   On a cluster member:

   ```sh
   incus config trust remove "$OLD_DEPLOY_FP"
   incus config trust remove "$OLD_ADMIN_FP"
   ```

   In every registered sector, its administrator removes the old sector identity the same way.
10. **Start the control plane.** Do not start the worker yet. `GET /api/v1/health` should answer, and the Fabric Console should show the members and instances, read live from Incus.
11. **Make the restored plane the newest copy.** It needs the same environment as the worker (the deploy identity and `DATABASE_URL`):

    ```sh
    bash -c 'set -a; . /etc/apelora/apelora.env; set +a; exec /usr/local/bin/apelora-control-plane plane advance'
    ```

    You should see `Advanced plane <id> from epoch <n> to <n+1>`, and one line per registered sector. A sector whose record was not written is written by the worker when it reaches the sector.
    - If you see `another Apelora plane (…) is recorded`, the cluster's record names a different installation, or the backup predates the plane record (step 5). Run the command again with `--take-over` only if that plane is stopped for good.
    - To see the result, run `apelora-control-plane plane show` the same way. Each cluster should say `this plane at epoch <n+1>`.
12. **Review the jobs the backup recorded as unfinished.** The worker claims them again when it starts, although some may have finished after the backup:

    ```sql
    SELECT id, kind, status, created_at FROM jobs WHERE status IN ('pending', 'running') ORDER BY created_at;
    ```

    Mark any job that must not run again as `cancelled` (`UPDATE jobs SET status = 'cancelled' WHERE id = '<id>';`), and record why.
13. **Start the worker.** Its readiness check should answer `200`: `curl -s http://127.0.0.1:9471/readyz`. If it answers `not_ready` and names the plane, see [A worker says its plane is not the one recorded](#a-worker-says-its-plane-is-not-the-one-recorded).
14. **Point clients at the new host:** the DNS name or load balancer, and the API's TLS certificate.
15. **Reconcile what the backup missed** (section 9).
16. **Take a new backup and run a drill at once.** First set `DATABASE_URL` in `/etc/apelora/db-backup.env` to the new database ([section 3, step 5](#3-set-up-the-backup-host)). Then run the backup and the drill by hand (section 3, step 6, and section 7). You should see `backup written: …` and every drill check `[ok]`.

**What to expect.** Measured on a test cluster of four servers, with a small database (a dump of 0.1 MB) and the steps run by a script without pauses. Times are from the moment the old plane was lost:

| Step done | After |
|---|---|
| Backup restored and checked (step 5) | 3.3 to 5.3 seconds |
| API ready (step 10) | 4.7 to 6.9 seconds |
| Worker ready (step 13) | 5.6 to 7.9 seconds |
| First job succeeded | 6.8 to 9.1 seconds |

- These are the machine's times. They start with the new host installed, the secrets at hand and the backup on reachable storage. A person following this page needs longer, mostly for steps 1, 2 and 8. A larger database takes longer to restore: a drill (section 7) shows how long yours takes.
- The applications kept serving. Of 4,128 to 4,808 requests sent to a service address from the loss onwards, at most 3 failed per run. They all failed in the same second, when the restored plane's first deployment set the service address to the backed-up design's two replicas while Incus still ran a third (section 9).

If you recovered to a point in time instead (section 6), follow steps 7 to 16 too, and run `plane advance` before the worker starts. The flag of step 5 is set only by `db-restore-new-host.sh`, so nothing stops a worker that starts too early.

## A worker says its plane is not the one recorded

The worker changes nothing in Incus and claims no job. Its `/readyz` answers `not_ready` with the reason, its log has an error line `plane: this worker stops changing anything in Incus`, the alert *Apelora changes nothing in Incus* fires, and so does the collector's `ApeloraPlaneStopped`. Find the reason in the table and act on it.

| What you see | Why it happens | What to do |
|---|---|---|
| `this plane's database was restored from a backup and its epoch has not been advanced` | The database was restored with `db-restore-new-host.sh`, and `plane advance` has not run. | Finish section 8: revoke the old identities (step 9), then run `plane advance` (step 11). The worker resumes within 15 seconds. |
| `a newer copy of this plane (epoch N) drives …` | This plane was restored elsewhere, and that copy ran `plane advance`. This worker belongs to the old copy. | Stop this worker and its control plane for good. Remove this host's Incus identities from the trust store if step 9 was skipped. Do not run `plane advance` here: it would stop the newer copy. |
| `another Apelora plane (<id>) is recorded as driving …` | A different Apelora installation drives this cluster, or this plane's database came from a release before the plane record. | Find out which installation `<id>` is (`apelora-control-plane plane show` on each). If that one is gone for good, run `plane advance --take-over` here. |
| `could not confirm this plane on …` or `the plane record on … cannot be read` | Incus did not answer, or someone changed the `apelora-plane` profile by hand. Changes on that cluster wait; the plane is not stopped. | Check that Incus answers. Run `plane show`. If the record's keys are damaged, run `plane advance`, which writes them again. |

## 9. What is lost between backups

Running workloads are **not** lost: Incus runs them, and they do not depend on the plane. What is lost is Apelora's record of the changes made after the backup:

| With a daily dump | With continuous archiving |
|---|---|
| Up to about 24 hours | Up to `archive_timeout` (about a minute) |

Changes in that window:

- **Designs, drafts, revisions, applications and lifecycle operations** saved after the backup. Designers save them again from exported files where they have them.
- **Jobs and deployments.** Instances that Incus created after the backup exist, but Apelora's records do not know them. Compare the Incus instances in the deploy projects (`APELORA_DEPLOY_PROJECTS`) with the Fabric Console. Then redeploy or remove the extra instances on purpose. Nothing is deleted automatically.
- **Audit rows** written after the backup. Keep exports of the audit log if you need them for longer than the backup's age.
- **Security changes: revocations come undone.** API tokens revoked, and role assignments or service identities removed, after the backup are valid again after a restore. Before you reopen the API:
  - revoke again everything revoked since the backup ([Revoke access](access-revocation.md));
  - rotate tokens if you are unsure;
  - check the sign-in settings.
- **Machines and join tokens.** Machines enrolled after the backup must be enrolled again. Revoke in Incus any unused join tokens issued since then.

## If something goes wrong

| What you see | Why | What to do |
|---|---|---|
| `the backup directory does not exist: … (mount the off-cluster storage and create it first)` | The storage is not mounted, or the directory was never created | Mount the storage. Create the directory as in section 3. |
| `the backup directory must be an absolute path`, or `refusing to use a directory inside a source checkout` | The directory is relative, or inside a source checkout | Use an absolute path on off-cluster storage. |
| `another backup is running in … (if none is, remove the stale lock …)` | A backup is running, or one stopped without removing its lock | If no backup runs, remove the lock directory the message names. |
| `pg_dump is not installed; install the PostgreSQL client tools …` | No client tools on the host | Install them, or set `APELORA_PG_CLIENT_IMAGE` (see Details). |
| `PGPASSFILE names a file, which a client container cannot see …` | Container mode passes only values, not files | Use `DATABASE_URL` or value variables, or install the client tools. |
| `… contains a private key; this host needs only the public recipient …` | The recipient file holds a private key | Give only the public recipient or certificate. Keep the private key in the secret store. |
| `the database's migrations changed during the backup (an upgrade ran); run the backup again` | Apelora was upgraded during the backup | Run the backup again. Nothing was kept. |
| `the dump has no data entry for audit_events; nothing was kept`, or `… no audit_events_no_change trigger …` | The dump lacks the audit table's data or its append-only trigger | Check that the backup role has `pg_read_all_data` and that `DATABASE_URL` points at Apelora's database. |
| `… is not an Apelora database (no _sqlx_migrations or audit_events table); check DATABASE_URL` | The connection points at the wrong database | Fix `DATABASE_URL`. |
| `cannot create the scratch database (the role needs CREATEDB; or set APELORA_DRILL_DATABASE_URL)` | The drill's role may not create databases | Grant `CREATEDB`, or point the drill at another server. |
| `checksum mismatch for …: the file is damaged or was changed` | The backup file is damaged | Use another backup. Find out what changed the file. |
| `… is encrypted with age; give --age-identity` | An encrypted backup and no key | Give the private key where the drill or restore runs. |
| `warning: the scratch database … could not be dropped; drop it by hand` (also in `warnings` in the result) | The drill could not clean up | Drop that database by hand. |
| `refusing to restore onto …, which is the live database's server …` | The restore target is on the live database's server | Use a PostgreSQL on the new host. |
| `the target database … is not empty (… tables); create a new empty database` | The target already has tables | Create a new, empty database (section 8, step 4). |
| `the archive already has a different file named …` | A different WAL file with the same name is already archived | Do not remove either file. A WAL segment never changes, so check that only one PostgreSQL server archives to this directory. |
| `bash 4 or newer is required` | An old bash, for example on macOS | Run the script with a newer bash (`/opt/homebrew/bin/bash` on macOS). |

Every failure exits with status 1 and a message saying why. A failed backup keeps nothing.

## Details

**Files written for each backup** (named by UTC time):

| File | Contents |
|---|---|
| `apelora-db-<UTC time>.dump` (or `.dump.age`, `.dump.cms` when encrypted) | `pg_dump --format=custom` of the whole database |
| `….sha256` | Its SHA-256, checkable with `sha256sum -c` |
| `….json` | The manifest: the migrations (count, latest version and a fingerprint), the exact row count of every table, whether the audit append-only trigger was present, the size and the tool versions |

**Retention.** After a backup, the script removes the oldest complete backups beyond `--keep` (`APELORA_BACKUP_KEEP`, default 14, from 1 to 9999). Only complete backups (the data file, `.sha256` and `.json`) with the names the script writes are counted or removed.

**Safety rules of the backup.**

- A failed run keeps nothing.
- The dump is refused if its table of contents lacks the audit table's data or its append-only trigger (checked for unencrypted dumps; the drill checks encrypted ones).
- The dump is refused if a migration ran during the backup.
- Exit status 1 always comes with a message saying why.

**What the drill does, in order.**

1. It creates a new scratch database named `apelora_restore_drill_<time>_<pid>`.
2. It checks the file's SHA-256 against the `.sha256` file and the manifest.
3. It decrypts as a stream, so no plaintext copy is written to disk.
4. It restores with `pg_restore --exit-on-error --single-transaction`, without owners or grants.
5. It verifies that:
   - the migrations (count, latest version, fingerprint) equal the manifest's;
   - every table that had rows still has rows;
   - `audit_events` has at least as many rows as recorded;
   - the `audit_events_no_change` trigger exists and is enabled;
   - an `UPDATE` and a `DELETE` of an audit row are refused in the scratch copy.
6. It drops the scratch database, whatever the outcome.

`restore-drill-last.json` holds the time, the backup, its creation time, the duration, the verdict, the reason and each check.

**Script options and variables.**

| Option | Variable | Used by | Meaning |
|---|---|---|---|
| `--dir DIR` | `APELORA_BACKUP_DIR` | backup, drill, new host, base backup | The backup directory |
| `--keep N` | `APELORA_BACKUP_KEEP` | backup | Complete backups to keep (default 14) |
| `--age-recipients FILE` | `APELORA_BACKUP_AGE_RECIPIENTS` | backup | Encrypt with age to these public keys |
| `--openssl-cert FILE` | `APELORA_BACKUP_OPENSSL_CERT` | backup, drill, new host | Encrypt to, or decrypt with, this certificate |
| `--age-identity FILE` | `APELORA_BACKUP_AGE_IDENTITY` | drill, new host | Decrypt `.age` backups |
| `--openssl-key FILE` | `APELORA_BACKUP_OPENSSL_KEY` | drill, new host | Decrypt `.cms` backups, with the certificate |
| `--backup NAME` | — | drill, new host | A backup file in the directory; default the newest |
| `--restore-url URL` | `APELORA_RESTORE_DATABASE_URL` | new host | The empty database on the new host |
| `--wal-dir DIR` | `APELORA_WAL_DIR` | base backup (WAL scripts: the variable only) | The WAL archive directory |
| — | `APELORA_DRILL_DATABASE_URL` | drill | The server for the scratch database; otherwise `DATABASE_URL` or the `PG*` variables |
| — | `DATABASE_URL`, or `PGHOST`, `PGPORT`, `PGUSER`, `PGDATABASE`, `PGPASSFILE` … | all | The connection; never printed |

**Running the client tools in a container.** Without the PostgreSQL client tools, set `APELORA_PG_CLIENT_IMAGE=postgres:18-alpine` (any image of the same or a newer major version than the server). Each tool then runs in a throwaway container on the host network. Container mode passes only value variables. It refuses file-based ones such as `PGPASSFILE`.

**The Console's backup view** (`GET /api/v1/database-backups`, needs `cluster.view`):

| State | When |
|---|---|
| **Backed up and verified** | Nothing below applies |
| **Needs attention** | No backup for 26 hours; no verified restore for 35 days, or none yet; the newest backup is not encrypted; a record cannot be read |
| **Not protected** | No backup for 72 hours, or none written yet; no verified restore for 70 days; the newest backup is empty; a drill failed after the last passing one |

## Before you rely on it

- The scripts have been run against PostgreSQL 18, on a workstation.
- The example units have been started on a test host. The timers have not yet fired on their own schedule on a production host. Check the first scheduled backup and drill yourself: **Administration → Apelora's database backups** shows them.
- Continuous archiving and point-in-time recovery have been tried on a throwaway PostgreSQL.
- Restoring onto a new host has been tried with a second PostgreSQL on the same machine, not on a second machine.
- Starting the control plane and the worker on a restored database has been rehearsed on one machine without a cluster (`scripts/ops/test-db-plane.sh`). Before `plane advance` the worker claimed nothing and was not ready; after it, the jobs in the backup were picked up, and later ones were absent.
- Section 8 has been rehearsed end to end on a test cluster, with an application serving throughout: steps 4 to 16, including new Incus identities, removing the old one, `plane advance` and reconciling a replica the backup missed (section 9). The new host was a second PostgreSQL on the same workstation, and only the deploy identity was rotated: the test cluster's admin identity is shared. The times above come from those runs.
- A worker of an older copy of the plane stopping on a real cluster has been tried on a test cluster. The whole restore with the old plane still running has not been rehearsed: in the rehearsal, the old plane was stopped.
- The Console's backup view has been tested with sample records, not against a real scheduled run.
- Rehearse the whole path once before you need it.

## Further reading

- [ADR 0027](../adr/0027-one-plane-drives-a-cluster.md): the plane id and epoch recorded in Incus, and why the restore rotates the identities.
- [ADR 0011](../adr/0011-one-design-every-size.md), decisions 6 and 7. The database is backed up outside the cluster, and restores are drilled. A small installation may run its plane on the cluster it manages, so the plane must be restorable onto any Linux host.
- [Storage](../architecture/STORAGE.md): the protection tiers for application data.
