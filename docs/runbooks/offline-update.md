# Update Apelora without internet access

Use this page to move an installation that has no internet access to a new Apelora release. You check a signed release bundle that was carried in on approved media, back up the database, replace the programs, and check the result. If the check fails, you can go back to the previous release.

Running instances are not affected by any step on this page. Incus runs them, and Apelora is not in their data path (see [The control plane or the worker is down](api-outage.md)).

**Published releases do not include a signed bundle yet.** Someone who holds a release signing key has to build one with `scripts/release/bundle.sh`. If you have no bundle, use the release archives instead:

1. On a connected machine, download the new release's archives and checksum files, and check their checksums and attestations, as in [Install Apelora, steps 3.1 to 3.4](../guides/installing-apelora.md#3-get-the-programs). The attestation check needs GitHub, so it cannot be done inside.
2. Carry the archives and the checksum files in on approved media, and check the checksums again on the host.
3. Follow [Upgrading Apelora](../guides/installing-apelora.md#upgrading-apelora) from its step 3. `scripts/ops/upgrade.sh` cannot take release archives.

## Before you start

- You have a root shell on the host that runs the control plane and the worker.
- You have the release bundle `apelora-<version>.tar.gz`. It was built on a connected system with `scripts/release/bundle.sh` and carried in on approved media.
- You have an `allowed_signers` file that names the release keys you trust. It is in OpenSSH's format, one line per key:

  ```text
  release@your-organisation namespaces="apelora-release" ssh-ed25519 AAAA…
  ```

  Get it through a separate channel from the bundle, so that one tampered medium cannot change both.
- You have the release notes of the new version, carried in with the bundle. They say whether a setting changed.
- You have a copy of the Apelora repository's `scripts/` directory on the host, outside the directory you unpack the bundle into. The bundle does not contain the scripts.
- On the machine that checks the bundle: `ssh-keygen` (OpenSSH 8.2 or later), `tar`, and `sha256sum` or `shasum`.
- A way to back up and restore PostgreSQL: `pg_dump` and `pg_restore` of the same major version as the server.

In the commands below, set these variables first. The values are examples:

```sh
VERSION=v0.1.0-alpha.12
BUNDLE=/srv/apelora-releases/apelora-$VERSION          # where you unpack the bundle (absolute path)
PREFIX=/usr/local/share/apelora                        # where upgrade.sh keeps bin/ and web/
BACKUP=/srv/apelora-backups/apelora-before-$VERSION.dump
APELORA_SIGNERS=/etc/apelora/allowed_signers
set -a; . /etc/apelora/apelora.env; set +a              # DATABASE_URL, as the services use it
```

## 1. Check the bundle

1. **Run the check:**

   ```sh
   scripts/release/verify.sh apelora-$VERSION.tar.gz "$APELORA_SIGNERS"
   ```

   You should see `VERIFIED: <n> files match SHA256SUMS, signed by <who you expect> (apelora-release)`.
2. **Stop if it says `NOT VERIFIED`.** The message names what failed. Do not install that bundle.
3. **Unpack the bundle** next to the current installation, outside the repository copy:

   ```sh
   tar -xzf apelora-$VERSION.tar.gz -C /srv/apelora-releases
   ```

4. **Read `BUILD-INFO`** in the unpacked directory: the version, the commit, and the architecture of the build host (`host:`). It must match the architecture you install on.
5. **Read the release notes** for anything that changes at first start.

## 2. Back up the database

Migrations run when either service starts, and they cannot be undone. This backup is your way back.

1. **Take the backup:**

   ```sh
   pg_dump --format=custom --file="$BACKUP" "$DATABASE_URL"
   ```

2. **Keep the previous bundle's directory as well.** It is the other half of the way back.

## 3. Stop the worker, then the control plane

1. **Stop the deployment worker** first, so that it takes no new job while the API changes:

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

   It checks the bundle again with `scripts/release/verify.sh` and copies nothing if that check fails. Then it copies the two services from the bundle's `bin/` and the two web apps from `web/` into `PREFIX`, and keeps what was there under `PREFIX/previous`. You should see `upgrade: installed <version> under <PREFIX> …`. It never stops or starts systemd.
3. **Copy the programs to where the units run them,** with the same owner and permissions as before:

   ```sh
   install -m 0755 "$PREFIX/bin/apelora-control-plane" "$PREFIX/bin/apelora-deployment-worker" /usr/local/bin/
   ```

4. **Copy the web apps to their web roots** (the paths from the install guide):

   ```sh
   cp -R "$PREFIX/web/studio/." /srv/apelora/studio/
   cp -R "$PREFIX/web/console/." /srv/apelora/console/
   ```

5. **If the host has `apelora-dns` next to the worker** (or where `APELORA_DNS_BINARY` points), replace it with the bundle's `bin/apelora-dns`. The worker copies that program into application resolvers, and `upgrade.sh` does not copy it.
6. **Leave the configuration as it is:** the environment, the certificates and `APELORA_IMAGE_MIRRORS`. Change a setting only if the release notes say it changed. Never copy configuration from the bundle; it has none.

## 5. Start the control plane, then the worker

1. **Start the control plane:**

   ```sh
   systemctl start apelora-control-plane
   ```

   It applies the new migrations before it serves. The bundle's `migrations/` directory lists them. If a migration fails, the control plane does not start, and the error is in its log (`journalctl -u apelora-control-plane`). Then go to section 7.
2. **Start the worker:**

   ```sh
   systemctl start apelora-deployment-worker
   ```

## 6. Check

1. **The version.** Ask the control plane, and compare with the `version:` line of the bundle's `BUILD-INFO`:

   ```sh
   curl -fsS http://127.0.0.1:8080/api/v1/health | jq -r .version
   sed -n 's/^version: v\{0,1\}//p' "$BUNDLE/BUILD-INFO"
   ```

   You should see the same line twice, for example `0.1.0-alpha.13`. The Fabric Console shows it under **Administration → System**, on the **Apelora control plane** row. A bundle built before this check existed reports `0.0.0` (or `0.0.0-dev`); then the `BUILD-INFO` line is the record of the version.
2. **Preflight passes as before,** including the image-mirror checks (**Servers → Preflight**). **Administration → Image mirrors** shows every mirror answering.
3. **A small deployment, or a Restart of a test application, completes.** **Operations** shows the job done.
4. **The audit log shows normal activity** (**Audit**).

If every check passes, the update is done. If one fails, roll back.

## 7. Roll back (only if the check fails)

1. **Stop the worker, then the control plane:**

   ```sh
   systemctl stop apelora-deployment-worker
   systemctl stop apelora-control-plane
   ```

2. **Restore the database from section 2.**

   > **Warning:** this replaces the database. Changes made after the backup, such as new deployments and audit entries, are lost. Record what they were first.

   ```sh
   pg_restore --clean --if-exists --dbname="$DATABASE_URL" "$BACKUP"
   ```

3. **Put back the previous files** under `PREFIX`:

   ```sh
   APPLY=1 ROLLBACK=1 PREFIX=$PREFIX scripts/ops/upgrade.sh
   ```

   You should see `upgrade: restored bin/ and web/ from <PREFIX>/previous`.
4. **Copy them onto the unit paths and web roots again,** as in section 4, steps 3 to 5.
5. **Start the control plane, then the worker,** and run the checks in section 6.

Restore the database before you start the old programs: an older control plane refuses to start on a database that a newer one has migrated.

## If something goes wrong

| What you see | Why | What to do |
|---|---|---|
| `NOT VERIFIED: SHA256SUMS is signed by a key that is not in …` | The bundle was signed by a key you have not allowed | Do not install it. Check the `allowed_signers` file and where the bundle came from. |
| `NOT VERIFIED: SHA256SUMS.sig is missing (an unsigned bundle is never accepted)` | The bundle is not signed | Do not install it. Get a signed bundle. |
| `NOT VERIFIED: … does not match its checksum`, `files not listed in SHA256SUMS: …`, `the archive holds links or special files` | The bundle was changed after it was signed, or is damaged | Do not install it. Get a new copy. |
| `upgrade: refused to apply until BACKUP is a non-empty database dump` | No backup, or an empty file | Take the backup (section 2). |
| `upgrade: set APELORA_SIGNERS to the allowed_signers file; an unchecked bundle is never installed` | `APPLY=1` without the signers file | Set `APELORA_SIGNERS`. |
| `upgrade: BUNDLE is inside the repository; unpack the release outside it` | The bundle was unpacked inside the repository copy | Unpack it elsewhere. |
| `upgrade: BUNDLE must be an absolute path`, or `upgrade: BACKUP must be an absolute path` | A relative path | Use the full path. |
| `upgrade: bundle is missing …` | Not an unpacked release directory | Point `BUNDLE` at the unpacked `apelora-<version>` directory. |
| `upgrade: PREFIX/previous has no binaries to put back` | `upgrade.sh` has not installed a release under `PREFIX` before | Put the previous programs back from the previous bundle's directory. |
| The control plane does not start after the update | A migration failed | Read its log. Roll back (section 7). |
| The old control plane does not start after a rollback | The database is still the migrated one | Restore the database (section 7, step 2) before you start it. |

## Details

**What `upgrade.sh` does.** It works only under `PREFIX`. `PREFIX` is where this installation keeps `bin/` and `web/`, not the paths the systemd units run from. It copies `bin/apelora-control-plane`, `bin/apelora-deployment-worker`, `web/studio` and `web/console`. It writes a short `PREFIX/upgrade-record` with the version, the time and the backup's file name. The dry run prints the systemd commands for you to run.

| Variable | Meaning |
|---|---|
| `BUNDLE` | The unpacked release directory (absolute, outside the repository) |
| `PREFIX` | Where this installation keeps `bin/` and `web/` (absolute, outside the repository) |
| `BACKUP` | The database dump taken before the update (absolute, not empty). The script does not restore PostgreSQL. |
| `APPLY=1` | Copy the files. Without it, the script only prints the plan. |
| `APELORA_SIGNERS` | The `allowed_signers` file, needed with `APPLY=1` |
| `ROLLBACK=1` | With `APPLY=1`: copy `PREFIX/previous` back into `PREFIX` |

**What `verify.sh` checks.** The signature on `SHA256SUMS`, against your `allowed_signers` file, for the `apelora-release` namespace. Then every file's checksum. Then that the bundle holds no file the checksums do not list, no links, and no unsafe paths. It changes nothing outside a temporary directory.

**A job that was running when the worker stopped.** The next worker takes it over once its lease expires. The new attempt is fenced by its generation, so the old one can no longer write. It waits on any Incus operation the earlier attempt already started, so nothing is created twice.

## Before you rely on it

- Checking the bundle has been tested, including the refusals for a changed, added or unsigned file.
- Copying the files into `PREFIX` and putting the previous ones back have been tested.
- Stopping and starting the services and restoring PostgreSQL, as in sections 3, 5 and 7, have not yet been done on an installation. Rehearse the whole update once on a test installation.

## Further reading

- [ADR 0010](../adr/0010-disconnected-installations.md): installations without internet access.
- [Running without internet access](../architecture/DISCONNECTED.md): the checklist.
- [Back up and restore Apelora's own database](apelora-database-backup.md).
