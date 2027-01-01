# Update Apelora without internet access

Use this page to move an installation that has no internet access to a new Apelora release. You check a release's signed upgrade bundle that was carried in on approved media, back up the database, replace the programs, and check the result. If the check fails, you can go back to the previous release.

Running instances are not affected by any step on this page. Incus runs them, and Apelora is not in their data path (see [The control plane or the worker is down](api-outage.md)).

**From `v0.1.0-alpha.24`, one command does the steps on this page** once the signed bundle is on the host: [upgrade Apelora, without internet access](upgrade-apelora.md#without-internet-access). The rest of this page is the same by hand.

Releases after `v0.1.0-alpha.12` publish one upgrade bundle per architecture, `apelora-bundle-<tag>-<arch>.tar.gz`. A maintainer signs it after the release is published and attaches the signature next to it, `apelora-bundle-<tag>-<arch>.sig`. **If the release has no bundle, or its bundle has no signature yet,** use the release archives instead:

1. On a connected machine, download the new release's archives and checksum files, and check their checksums and attestations, as in [Install Apelora, steps 3.1 to 3.4](../guides/installing-apelora.md#3-get-the-programs). The attestation check needs GitHub, so it cannot be done inside.
2. Carry the archives and the checksum files in on approved media, and check the checksums again on the host.
3. Follow [Upgrading Apelora, by hand from the release archives](../guides/installing-apelora.md#by-hand-from-the-release-archives) from its step 3. `scripts/ops/upgrade.sh` cannot take release archives.

## Before you start

- You have a root shell on the host that runs the control plane and the worker.
- You have the release's bundle for your architecture, `apelora-bundle-<tag>-<arch>.tar.gz`, and its signature, `apelora-bundle-<tag>-<arch>.sig`, carried in on approved media. Get them on a connected machine:
  1. Download both from the release page, with `SHA256SUMS-services-<arch>`.
  2. Check the bundle's checksum and its attestation there, as in [Upgrading Apelora, with the upgrade bundle](../guides/installing-apelora.md#with-the-upgrade-bundle), step 4. The attestation check needs GitHub.
  3. If the release has no `.sig` yet, its maintainers have not signed it. Wait for it, or use the release archives (above).

  A bundle your organisation built itself with `scripts/release/bundle.sh`, signed with your own key, also works. It carries its signature inside, as `SHA256SUMS.sig`.
- You have an `allowed_signers` file that names the release keys you trust, for example `/etc/apelora/allowed_signers`. For Apelora's releases, it holds the lines published in `SECURITY.md` ([Trust the release keys](../guides/installing-apelora.md#trust-the-release-keys)). It is in OpenSSH's format, one line per key:

  ```text
  apelora-release-1 namespaces="apelora-release" sk-ssh-ed25519@openssh.com AAAA…
  ```

  Get it through a separate channel from the bundle, so that one tampered medium cannot change both.
- You have the release notes of the new version, carried in with the bundle. They say whether a setting changed.
- You have `scripts/ops/upgrade.sh` and `scripts/release/verify.sh` on the host, at those paths under one directory, outside the directory that holds the bundle. The install files archive of releases after `v0.1.0-alpha.12` holds them; take them from the release you run now. A copy of the Apelora repository's `scripts/` directory works too. The bundle does not contain the scripts. Run the commands below from the directory that holds `scripts/`.
- On the machine that checks the bundle: `ssh-keygen` (OpenSSH 8.2 or later), `tar`, and `sha256sum` or `shasum`.
- A way to back up and restore PostgreSQL: `pg_dump` and `pg_restore` of the same major version as the server.

In the commands below, set these variables first. The values are examples:

```sh
VERSION=v0.1.0-alpha.13
ARCH=x86_64                                            # or aarch64: uname -m on the host
BUNDLE=/srv/apelora-releases/apelora-bundle-$VERSION-$ARCH.tar.gz   # its .sig next to it (absolute path)
PREFIX=/usr/local/share/apelora                        # where upgrade.sh keeps bin/ and web/
BACKUP=/srv/apelora-backups/apelora-before-$VERSION.dump
APELORA_SIGNERS=/etc/apelora/allowed_signers
ENVFILE=/etc/apelora/migrate.env                       # the database owner's DATABASE_URL
[ -f "$ENVFILE" ] || ENVFILE=/etc/apelora/apelora.env  # older installations: the services sign in as the owner
set -a; . "$ENVFILE"; set +a
```

`migrate.env` holds the connection of the role that owns the database ([installing Apelora, step 5](../guides/installing-apelora.md#5-configure)). An installation made before that file existed has none: its services sign in as the owner, so `apelora.env` holds the same connection.

## 1. Check the bundle

1. **Put the bundle and its signature side by side** in `/srv/apelora-releases`, with the same name before the extension: `apelora-bundle-$VERSION-$ARCH.tar.gz` and `apelora-bundle-$VERSION-$ARCH.sig`.
2. **Run the check:**

   ```sh
   scripts/release/verify.sh "$BUNDLE" "$APELORA_SIGNERS"
   ```

   You should see `VERIFIED: <n> files match SHA256SUMS, signed by <who you expect> (apelora-release)`. For Apelora's releases, that is `apelora-release-1` or `apelora-release-2`. It unpacks only into a temporary directory, which it removes.
3. **Stop if it says `NOT VERIFIED`.** The message names what failed. Do not install that bundle.
4. **Read `BUILD-INFO`** from the bundle: the version, the commit, and the architecture of the build host (`host:`). It must match the architecture you install on.

   ```sh
   tar -xzOf "$BUNDLE" "apelora-bundle-$VERSION-$ARCH/BUILD-INFO"
   ```

5. **Read the release notes** for anything that changes at first start.

## 2. Back up the database

Section 5 upgrades the database's tables, and that cannot be undone. This backup is your way back.

1. **Take the backup:**

   ```sh
   pg_dump --format=custom --file="$BACKUP" "$DATABASE_URL"
   ```

2. **Keep the previous bundle's directory as well.** It is the other half of the way back.

## 3. Stop the worker, then the control plane

1. **Stop the deployment worker** first, so that it takes no new job while the API changes. A job it is running gets 20 s to finish; otherwise it goes back to the queue and runs again when a worker starts:

   ```sh
   systemctl stop apelora-deployment-worker
   ```

2. **Wait until it has exited:** `systemctl is-active apelora-deployment-worker` prints `inactive`.
3. **Stop the control plane:**

   ```sh
   systemctl stop apelora-control-plane
   ```

While the control plane is down, deployments are refused, not lost: the Studio says the control plane is not reachable. A job the worker was holding is taken over by the next worker once its lease expires (see Details).

## 4. Install the new files

1. **See the plan first.** This dry run copies nothing:

   ```sh
   BUNDLE=$BUNDLE PREFIX=$PREFIX BACKUP=$BACKUP scripts/ops/upgrade.sh
   ```

   It prints the order of the steps and the version in the bundle. It exits with `upgrade: refused to apply until BACKUP is a non-empty database dump` if the backup from section 2 is missing or empty.
2. **Apply it:**

   ```sh
   APPLY=1 APELORA_SIGNERS=$APELORA_SIGNERS BUNDLE=$BUNDLE PREFIX=$PREFIX BACKUP=$BACKUP scripts/ops/upgrade.sh
   ```

   It copies the bundle and its signature into a temporary directory of its own and checks them there with `scripts/release/verify.sh`, before anything is unpacked. It copies nothing if that check fails. Then it unpacks its copy, checks the unpacked files again, copies the two services and the name resolver (`apelora-dns`) from the bundle's `bin/` and the two web apps from `web/` into `PREFIX`, and keeps what was there under `PREFIX/previous`. You should see `upgrade: installed <version> under <PREFIX> …`. It never stops or starts systemd.
3. **Copy the programs to where the units run them,** with the same owner and permissions as before:

   ```sh
   install -m 0755 "$PREFIX/bin/apelora-control-plane" "$PREFIX/bin/apelora-deployment-worker" /usr/local/bin/
   ```

4. **Copy the web apps to their web roots** (the paths from the install guide):

   ```sh
   cp -R "$PREFIX/web/studio/." /srv/apelora/studio/
   cp -R "$PREFIX/web/console/." /srv/apelora/console/
   ```

5. **If the host has `apelora-dns` next to the worker** (or where `APELORA_DNS_BINARY` points), replace it with `$PREFIX/bin/apelora-dns`. The worker copies that program into application resolvers. For example: `install -m 0755 "$PREFIX/bin/apelora-dns" /usr/local/bin/`.
6. **Leave the configuration as it is:** the environment, the certificates and `APELORA_IMAGE_MIRRORS`. Change a setting only if the release notes say it changed. Never copy configuration from the bundle; it has none.

## 5. Upgrade the tables, then start the control plane and the worker

1. **Upgrade the tables** with the new control plane. It signs in with the owner's connection you loaded at the top of this page:

   ```sh
   /usr/local/bin/apelora-control-plane migrate
   ```

   You should see `Applied <n> migration(s) …` and `Granted the services' privileges to apelora_service …`, or `The database schema is current …` when the release has no new migrations. The bundle's `migrations/` directory lists them. On an installation whose services still sign in as the owner, the second line is `No service role named …`: that is expected until you [give the services a role of their own](../guides/installing-apelora.md#give-the-services-a-role-of-their-own). If a migration fails, `migrate` stops with the error and the database keeps the migrations applied before it. Then go to section 7.
2. **Start the control plane:**

   ```sh
   systemctl start apelora-control-plane
   ```

   It checks that the database's tables are the ones it was built for before it serves. If you skipped step 1, it stops and its log (`journalctl -u apelora-control-plane`) says to run `apelora-control-plane migrate`.
3. **Start the worker:**

   ```sh
   systemctl start apelora-deployment-worker
   ```

## 6. Check

1. **The version.** Ask the control plane, and compare with the `version:` line of the bundle's `BUILD-INFO`:

   ```sh
   curl -fsS http://127.0.0.1:8080/api/v1/health | jq -r .version
   tar -xzOf "$BUNDLE" "apelora-bundle-$VERSION-$ARCH/BUILD-INFO" | sed -n 's/^version: v\{0,1\}//p'
   ```

   You should see the same line twice, for example `0.1.0-alpha.13`. The Fabric Console shows it under **Administration → System**, on the **Apelora control plane** row. A bundle built before this check existed reports `0.0.0` (or `0.0.0-dev`); then the `BUILD-INFO` line is the record of the version.
2. **Preflight passes as before,** including the image-mirror checks (**Servers → Preflight**). **Administration → Image mirrors** shows every mirror answering.
3. **A small deployment, or a Restart of a test application, completes.** **Operations** shows the job done.
4. **The audit log shows normal activity** (**Audit log**).

If every check passes, the update is done. If one fails, roll back.

## 7. Roll back (only if the check fails)

1. **Stop the worker, then the control plane:**

   ```sh
   systemctl stop apelora-deployment-worker
   systemctl stop apelora-control-plane
   ```

2. **Restore the database from section 2,** with the owner's connection you loaded at the top of this page. The service role cannot replace tables.

   > **Warning:** this replaces the database. Changes made after the backup, such as new deployments and audit entries, are lost. Record what they were first.

   First check that the backup can be read. Then empty the database and restore into it:

   ```sh
   pg_restore --list "$BACKUP" >/dev/null && echo readable
   psql "$DATABASE_URL" -1 -v ON_ERROR_STOP=1 -c 'DROP SCHEMA public CASCADE' \
     -c 'CREATE SCHEMA public AUTHORIZATION pg_database_owner' -c 'GRANT USAGE ON SCHEMA public TO PUBLIC'
   pg_restore --exit-on-error --single-transaction --dbname="$DATABASE_URL" "$BACKUP"
   ```

   You should see `readable` before you go on, and no error from `pg_restore`. Emptying the database matters: tables that the newer release added are not in the backup, and they would make the restore fail halfway. The backup holds the service role's rights as they were, and the restore puts them back. If `pg_restore` fails, nothing was restored: correct the cause and run that command again.

3. **Put back the previous files** under `PREFIX`:

   ```sh
   APPLY=1 ROLLBACK=1 PREFIX=$PREFIX scripts/ops/upgrade.sh
   ```

   You should see `upgrade: restored bin/ and web/ from <PREFIX>/previous`.
4. **Copy them onto the unit paths and web roots again,** as in section 4, steps 3 to 5.
5. **If the previous release is `v0.1.0-alpha.13` or earlier,** sign the services in as the owner again. Those releases change the tables when they start, and the service role may not. In `/etc/apelora/apelora.env`, put the line `DATABASE_URL=…` from `/etc/apelora/migrate.env` in place of its own. Keep a copy of the service role's line for the next upgrade.
6. **Start the control plane, then the worker,** and run the checks in section 6.

You often need no restore: a release after `v0.1.0-alpha.16` usually works on the tables of the next one ([going back without a restore](../guides/installing-apelora.md#upgrading-apelora)). Then leave out step 2. If the control plane stops with `the database's schema is newer than this program`, stop both services and do step 2.

## If something goes wrong

| What you see | Why | What to do |
|---|---|---|
| `NOT VERIFIED: SHA256SUMS is signed by a key that is not in …` | The bundle was signed by a key you have not allowed | Do not install it. Check the `allowed_signers` file and where the bundle came from. |
| `NOT VERIFIED: … is not signed: no signature was given, there is no ….sig next to it and no SHA256SUMS.sig inside` | The signature was not carried in, has another name, or the release has not been signed yet | Carry in `apelora-bundle-<tag>-<arch>.sig` from the same release and put it next to the bundle. If the release has none yet, wait for it, or use the release archives (top of this page). |
| `upgrade: … is not signed: there is no ….sig. An unsigned bundle is never installed.` | The same, found by `upgrade.sh` | As above, or set `SIG` to the signature's path. |
| `NOT VERIFIED: … holds the documentation's placeholder, not a key …` | `allowed_signers` was copied from a page that had no published key yet | Copy the keys from `SECURITY.md` ([Trust the release keys](../guides/installing-apelora.md#trust-the-release-keys)). If it still shows placeholders, no release can be checked yet: use the release archives. |
| `NOT VERIFIED: … does not match its checksum`, `files not listed in SHA256SUMS: …`, `the archive holds links or special files` | The bundle was changed after it was signed, or is damaged | Do not install it. Get a new copy. |
| `upgrade: refused to apply until BACKUP is a non-empty database dump` | No backup, or an empty file | Take the backup (section 2). |
| The control plane or the worker stops at start with `the database's schema is older than this program needs … Run apelora-control-plane migrate` | The tables were not upgraded | Run section 5, step 1, then start them again. |
| `migrate` stops with `the database role … may not create tables` | The connection loaded at the top is the service role's | Load `/etc/apelora/migrate.env`, which holds the owner's. |
| The old control plane stops after a rollback with `the database's schema is newer than this program` | The database was not restored | Restore it (section 7, step 2) before you start it. |
| `upgrade: set APELORA_SIGNERS to the allowed_signers file; an unchecked bundle is never installed` | `APPLY=1` without the signers file | Set `APELORA_SIGNERS`. |
| `upgrade: BUNDLE is inside the repository; …` | The bundle is inside the directory that holds the scripts | Keep it elsewhere, for example in `/srv/apelora-releases`. |
| `upgrade: BUNDLE must be an absolute path`, or `upgrade: BACKUP must be an absolute path` | A relative path | Use the full path. |
| `upgrade: bundle is missing …` | Not a release bundle | Point `BUNDLE` at the bundle archive, or at an unpacked bundle directory. |
| `upgrade: PREFIX/previous has no binaries to put back` | `upgrade.sh` has not installed a release under `PREFIX` before | Put the previous programs back from the previous bundle's directory. |
| The control plane does not start after the update | A migration failed | Read its log. Roll back (section 7). |

## Details

**What `upgrade.sh` does.** It works only under `PREFIX` and a temporary directory of its own. `PREFIX` is where this installation keeps `bin/` and `web/`, not the paths the systemd units run from. It copies `bin/apelora-control-plane`, `bin/apelora-deployment-worker`, `bin/apelora-dns` (when the bundle has it), `web/studio` and `web/console`. It writes a short `PREFIX/upgrade-record` with the version, the time, the bundle's file name and the backup's file name. The dry run prints the systemd commands for you to run.

| Variable | Meaning |
|---|---|
| `BUNDLE` | The bundle archive, with its `.sig` next to it, or an unpacked bundle directory (absolute, outside the directory that holds the scripts) |
| `SIG` | The bundle's signature, when it is not next to the bundle under the same name |
| `PREFIX` | Where this installation keeps `bin/` and `web/` (absolute, outside the repository) |
| `BACKUP` | The database dump taken before the update (absolute, not empty). The script does not restore PostgreSQL. |
| `APPLY=1` | Copy the files. Without it, the script only prints the plan. |
| `APELORA_SIGNERS` | The `allowed_signers` file, needed with `APPLY=1` |
| `ROLLBACK=1` | With `APPLY=1`: copy `PREFIX/previous` back into `PREFIX` |

**What `verify.sh` checks.** That the archive holds only plain files and directories under one top directory, with no links and no unsafe paths. Then the signature on `SHA256SUMS`, against your `allowed_signers` file, for the `apelora-release` namespace: it unpacks only `SHA256SUMS` before that. Then every file's checksum, and that the bundle holds no file the checksums do not list. It looks for the signature as its third argument, then next to the archive (`.tar.gz` replaced by `.sig`), then inside the bundle (`SHA256SUMS.sig`). It changes nothing outside a temporary directory.

**A job that was running when the worker stopped.** The next worker takes it over once its lease expires. The new attempt is fenced by its generation, so the old one can no longer write. It waits on any Incus operation the earlier attempt already started, so nothing is created twice.

## Before you rely on it

- Checking the bundle has been tested, including the refusals for a changed, added or unsigned file, a bundle without its `.sig`, a key that is not allowed, and the placeholder in place of a key.
- Installing from a bundle archive and its `.sig` has been tested with a stand-in bundle. No published release has had its bundle signed yet.
- Copying the files into `PREFIX` and putting the previous ones back have been tested.
- Restoring the database (section 7, steps 1 and 2) and starting the services again (section 5, steps 2 and 3) run as written in [an automatic test](../development/CI.md#the-installation-guides-as-written) on x86-64, with a small database. The older release was healthy again three seconds after the services were stopped.
- The update with a bundle has not been done from start to end on an installation. Rehearse it once on a test installation.

## Further reading

- [ADR 0010](../adr/0010-disconnected-installations.md): installations without internet access.
- [Running without internet access](../architecture/DISCONNECTED.md): the checklist.
- [Back up and restore Apelora's own database](apelora-database-backup.md).
