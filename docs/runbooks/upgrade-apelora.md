# Upgrade Apelora

Use this page to move Apelora to a newer release with one command, or to let the host do it every night. It is for the administrator of an installation made with the [install guide](../guides/installing-apelora.md).

The command downloads the release, checks where it came from, backs up the database, installs the release and checks that it works. If it does not work, the command puts the previous release back. Your applications keep running throughout. The API and the two screens are away for a few seconds.

## Before you start

- You have a root shell on the Apelora host.
- The host runs `v0.1.0-alpha.17` or later. From an older release, upgrade [by hand](../guides/installing-apelora.md#by-hand-from-the-release-archives) once.
- Apelora is healthy: **Health** in the Console shows no failing component. An upgrade is not a repair.
- The backup directory exists, usually `/srv/apelora-backups` ([back up the database](apelora-database-backup.md#3-set-up-the-backup-host)).
- The host reaches `github.com` and `api.github.com`. Without internet access, see [Without internet access](#without-internet-access).

## Set it up once

1. **Install the command.** It is in the install files of `v0.1.0-alpha.24` and later. Take them from the newest release, as in [steps 3.1 to 3.4 and 3.6](../guides/installing-apelora.md#3-get-the-programs) of the install guide. Unpack only this archive, and leave the installed programs as they are:

   ```sh
   cd /root/apelora-$TAG
   tar -xzf apelora-install-files-$TAG.tar.gz
   SRC=/root/apelora-$TAG/apelora-install-files-$TAG
   install -D -m 0755 "$SRC/scripts/ops/apelora-upgrade.sh" /usr/local/lib/apelora/scripts/ops/apelora-upgrade.sh
   install -D -m 0755 "$SRC/scripts/release/verify.sh" /usr/local/lib/apelora/scripts/release/verify.sh
   ln -sf /usr/local/lib/apelora/scripts/ops/apelora-upgrade.sh /usr/local/sbin/apelora-upgrade
   apt-get install -y curl jq diffutils postgresql-client
   ```

   The command keeps itself up to date after that.
2. **Choose how a release is trusted.**

   | Setting | What proves that a release is Apelora's | What it needs |
   |---|---|---|
   | `signature` (default) | A maintainer signed it with a key you trust | The keys in `/etc/apelora/allowed_signers` ([trust the release keys](../guides/installing-apelora.md#trust-the-release-keys)) |
   | `attestation` | GitHub confirms that Apelora's release workflow built it from that version | GitHub CLI 2.49 or later on the host. No GitHub account |

   **No release key is published yet, so today only `attestation` can install a release.** It trusts GitHub and Apelora's release workflow. With `signature`, a person has also checked each release. Change to `signature` once the keys are published.

   For `attestation`, install GitHub CLI from its own package source. Debian 13's package is older than 2.49. Then choose the setting:

   ```sh
   install -d -m 0755 /etc/apt/keyrings
   curl -fsSL -o /etc/apt/keyrings/githubcli-archive-keyring.gpg https://cli.github.com/packages/githubcli-archive-keyring.gpg
   chmod 0644 /etc/apt/keyrings/githubcli-archive-keyring.gpg
   echo "deb [arch=$(dpkg --print-architecture) signed-by=/etc/apt/keyrings/githubcli-archive-keyring.gpg] https://cli.github.com/packages stable main" >/etc/apt/sources.list.d/github-cli.list
   apt-get update && apt-get install -y gh
   gh --version
   echo 'APELORA_UPGRADE_TRUST=attestation' >>/etc/apelora/upgrade.env
   ```

   You should see version 2.49 or later.

3. **Check that it works:**

   ```sh
   apelora-upgrade status
   ```

   You should see the installed version, the running version, the channel and the trust setting.

## Upgrade now

1. **See whether there is a newer release:**

   ```sh
   apelora-upgrade check
   ```

   You should see `<tag> is available`, with the address of its notes. Read the notes.
2. **See what would happen.** This downloads and checks the release, and changes nothing:

   ```sh
   apelora-upgrade plan
   ```

   You should see the two versions, what happens to the database, and one line for each configuration file that changes.
3. **Upgrade:**

   ```sh
   apelora-upgrade apply
   ```

   You should see `done: <tag> runs`. The command exits with an error and says why if the release was not installed.
4. **Reload the Studio and the Console** in your browser.

## Let the host do it every night

1. **Install and start the timer:**

   ```sh
   SRC=/root/apelora-$TAG/apelora-install-files-$TAG
   install -m 0644 "$SRC"/infra/systemd/apelora-upgrade.service "$SRC"/infra/systemd/apelora-upgrade.timer /etc/systemd/system/
   systemctl daemon-reload
   systemctl enable --now apelora-upgrade.timer
   systemctl list-timers apelora-upgrade.timer
   ```

   You should see the next run, between 03:30 and 04:15 in the host's time.
2. **Make sure that somebody hears about a failure.** From `v0.1.0-alpha.25`, Apelora raises the alert [An Apelora upgrade needs a person](alerts.md#an-apelora-upgrade-needs-a-person) when a nightly upgrade fails or stops for a decision. It goes to your [alert channels](alerts.md). A failed upgrade also leaves `apelora-upgrade.service` in the state `failed`, which your other monitoring can watch.

Each night the host installs the newest release that is at least three days old. The wait gives the maintainers time to withdraw a bad release. The timer never installs a release that needs a decision from you. It then says so in its log and in the alert, and you run `apelora-upgrade apply` yourself.

To stop, run `systemctl disable --now apelora-upgrade.timer`.

## Go back

```sh
apelora-upgrade rollback
```

You should see `done: <previous tag> runs`. The command puts back the programs, screens and configuration files from before the last upgrade. The database stays as it is, so nothing is lost. The timer does not install the release you left again.

This undoes the last upgrade that the command made. If you installed a release by hand since then, do not use it: the release it kept is an older one. From `v0.1.0-alpha.28`, the command refuses in that case. Earlier releases put the older one back without asking.

## Without internet access

1. **Carry in the release's files** as in [update without internet access](offline-update.md): the bundle, its `.sig` and `SHA256SUMS-services-<arch>`.
2. **Upgrade from that directory:**

   ```sh
   apelora-upgrade apply <tag> --from /srv/apelora-releases --trust signature
   ```

The bundle must be `v0.1.0-alpha.24` or later, and signed. You need no network for this check, only the keys in `/etc/apelora/allowed_signers`.

## If something goes wrong

| What you see | Why | What to do |
|---|---|---|
| `<new> was not installed: …. <old> runs again, with its data`, or the alert *An Apelora upgrade needs a person* | The new release did not come up, and the command went back | Read the lines above it. Report the problem, or wait for the next release |
| `neither release runs` | Going back failed too. Applications keep running, but Apelora does not manage them | Follow the three steps it prints. The database backup it names was taken during this upgrade |
| `the worker is not ready: fix that first` | Apelora was not healthy before the upgrade | `curl http://127.0.0.1:9471/readyz` says why. Fix it, then upgrade |
| `cannot read the list of releases from api.github.com`, after a line with `403` | GitHub's hourly limit for your network address is used up (60 requests without a sign-in, shared by everyone behind that address) | Run it again after an hour. Nothing was changed |
| `no release key is trusted on this host` | The trust setting is `signature`, and there is no key | Do step 2 of [Set it up once](#set-it-up-once) |
| `<tag> is published, but its maintainers have not signed it yet` | The trust setting is `signature`, and that release has no signature | Wait for the signature |
| `the build attestation of … did not verify` or `… does not match its checksum` | The file is damaged, or is not Apelora's | Do not install it. Try again once. If it fails again, report it as described in `SECURITY.md` |
| `kept as it is: <file>` in the plan | You and the release changed the same lines of that file | After the upgrade, compare it with `<file>.apelora-new`, take over what you need, and delete the `.apelora-new` file |
| `a configuration file needs a person` in the timer's log | The same, found by the timer | Run `apelora-upgrade apply` |
| `run it again with --accept-restore` | The previous release cannot use the new tables, so going back would need the backup | Read the release notes. Choose a quiet time, then run it with `--accept-restore` |
| `<tag> was not installed by this command` | You ran `apelora-upgrade rollback`, and the installed release came by hand | Go back [by hand](../guides/installing-apelora.md#by-hand-from-the-release-archives) with the archives of the release you had |
| `<tag> was tried or rolled back before` | The timer does not try a release twice | Install it with `apelora-upgrade apply <tag>`, or wait for the next one |

## Details

**The order of the steps.** Check the installed release. Download and check the new one. Decide what each configuration file becomes. Stop the worker, then the control plane. Back up the database. Install the programs, screens and files. Upgrade the tables as the database's owner. Start the control plane, then the worker. Wait until both are ready, report the new version and reach Incus, and check that they stay up.

**Settings**, one per line in `/etc/apelora/upgrade.env`:

| Setting | Default | Meaning |
|---|---|---|
| `APELORA_UPGRADE_TRUST` | `signature` | `signature` or `attestation` |
| `APELORA_UPGRADE_CHANNEL` | the kind installed now | `alpha`, `beta`, `rc` or `stable`: the least finished kind of release to install |
| `APELORA_UPGRADE_WAIT_DAYS` | `3` | How old a release must be before the timer installs it |

**Where things are.** `/var/lib/apelora-upgrade` holds the previous release (`previous/`), the last result (`last.json`) and all results (`history.json`). `/var/lib/apelora-upgrade-last.json` is what the worker reads for the alert. The timer's log is `journalctl -u apelora-upgrade`. The database backup follows `/etc/apelora/db-backup.env`, as the nightly backup does.

**Your changes to configuration files.** The command compares three versions of each file: yours, the one your release shipped, and the new one. It keeps your changes and adds the release's. It looks at the service units, the three web server files, and the backup scripts and units if you installed them. It does not change your settings in `/etc/apelora/*.env`.

**After the upgrade**, the worker brings the network rules of every deployed application up to date. It does this once per application, in the background. You do not need to deploy anything again.

**What it does not upgrade.** Incus: see [upgrade Incus one member at a time](incus-rolling-upgrade.md). Debian: apply its security updates as on your other servers.

## Before you rely on it

- On a test cluster, the command upgraded a published release to the next one, both by hand and by the nightly service. It also upgraded over two releases at once. The API was away for one to five seconds each time.
- There it also installed a signed test bundle that changed the tables, went back by itself when an upgrade was made to fail, and rolled back on request, also from a published release that had changed the tables. An application behind a service address answered every request throughout.
- The signed route has used a test key, because no release key is published yet.
- The merge of changed configuration files and `--accept-restore` have been tested with stand-in releases only.
- **This page as written, on x86-64:** an automatic test installs an earlier release on a clean Debian 13 virtual machine and then follows *Set it up once*, *Upgrade now*, the nightly timer's setup and *Go back* ([how it works](../development/CI.md#the-installation-guides-as-written)). From `v0.1.0-alpha.34` to `v0.1.0-alpha.36`, which changes the tables, the upgrade took about 35 seconds and going back 18. The API was away for one to three seconds, and the application's instances were not restarted. The test does not send requests to the application meanwhile.
- It has not run on a production server.

## Further reading

- [ADR 0030](../adr/0030-one-command-upgrades-that-go-back-by-themselves.md): why it works this way.
- [Release signing](../development/RELEASE-SIGNING.md): what a maintainer checks before signing.
