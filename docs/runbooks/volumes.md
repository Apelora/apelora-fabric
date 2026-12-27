# An application's volumes: kept, missing or to be deleted

Use this page to look after the volumes (disks for data) that an application's modules use. You can delete a volume that is no longer needed, grow one that is filling up, take and restore snapshots, back a volume up, restore it from a backup, export backups to your organisation's storage and restore from an export, and deal with volumes that are kept or missing.

## Before you start

- You have the Fabric Console open, with the permission each task needs. The tasks name it, and the Details section lists them all.
- For the Incus commands on this page, you have a shell on a cluster member with the `incus` command. Some of them need Incus administrator rights. The step says so.

Volumes appear in two places in the Fabric Console:

- **Applications** → the application → **Show details** → **Volumes**: each volume with **Snapshots…**, **Backups…**, **Grow…** and **Delete…**.
- **Storage** → **Application volumes**: each volume with **Backups…** and **Schedules…**.

A volume's state is one of **In use by …**, **Kept, not in use** or **Not found in Incus**. The Storage page may also show **Not read from Incus** when it could not ask Incus.

## What Apelora does on its own

1. **It creates each volume a module asks for** on the server Incus placed the module's instance on. A `data-local` volume lives in that server's pool (`APELORA_VOLUME_POOL`). Apelora attaches the volume before the instance starts, and records it. An instance that did not get all its volumes cannot be started, by Apelora or by a person using Apelora. Deploy the application again to finish it.
2. **It keeps the volume when the module goes.** Removing the module, or the whole application, deletes the instance but keeps the volume. The volume then shows **Kept, not in use**. When you deploy the module again, Apelora creates it on the server that holds its volume, so it starts with its data. If that server cannot be reached, or the volume is lost, the deployment stops and says so. It never starts the module with a new, empty volume in its place.
3. **It never deletes a volume by itself.** It never uses or changes a volume without Apelora's labels.

## Delete a kept volume

Use this when nobody needs a kept volume's data any more. It needs `application.delete`, and an approval where a policy asks for one.

1. **Make sure nobody needs the data.** If you are not sure, back it up first. On a cluster member, set the names and export the volume to a file:

   ```sh
   POOL=local
   VOLUME=shop-db-01-data
   PROJECT=apelora
   MEMBER=node-2
   incus storage volume export "$POOL" "$VOLUME" "$VOLUME.tar.gz" --project "$PROJECT" --target "$MEMBER"
   ```

2. **Open the volume.** In the Fabric Console, open **Applications**, choose **Show details** on the application, and find the volume under **Volumes**.

   > **Warning:** the next step deletes the volume's data and its snapshots for good.

3. **Delete it.** Choose **Delete…** next to the volume, type the volume's name, and choose **Delete volume**. The volume disappears from the list.

Apelora refuses to delete a volume that an instance uses.

## Grow a volume

Use this when a volume is filling up. The volume can stay in use. It needs `application.deploy`.

1. **Open the volume** under **Applications** → **Show details** → **Volumes**.
2. **Choose Grow…** next to the volume.
3. **Enter the new size** in **New size in GiB**. It must be larger than the current size.
4. **Choose Grow volume.** You should see "Volume … is now …".

Volumes never shrink through Apelora. Incus would accept a smaller size, and that could destroy data. To make a volume smaller, copy the data to a new, smaller volume and delete the old one.

## Snapshots

A snapshot is a copy of the volume at one moment, kept in the same pool as the volume. It protects against mistakes, not against losing the server.

The Incus project must allow snapshots. An Incus administrator sets that once: `incus project set <project> restricted.snapshots=allow`.

### Take a snapshot

It needs `application.operate`.

1. **Open the snapshots.** Under **Applications** → **Show details** → **Volumes**, choose **Snapshots…** next to the volume.
2. **Choose Take snapshot.** The new snapshot appears in the list.

A snapshot taken while the module runs is crash-consistent: the data is as a power cut would leave it, so a database replays its log when restored. If that is not good enough, stop the module first.

### Go back to a snapshot

It needs `application.operate`.

1. **Stop the module.** Open **Instances** and choose **Stop** on its instance.
2. **Open the snapshots** with **Snapshots…** next to the volume.

   > **Warning:** every change made since the snapshot is lost.

3. **Choose Restore…** on the snapshot, type the snapshot's name, and choose **Restore**. You should see "Volume … is back to …".
4. **Start the module again** from **Instances** with **Start**.

### Delete a snapshot

Delete snapshots you no longer need: they use space in the pool. Choose **Delete** on the snapshot in the **Snapshots…** dialog. It needs `application.delete`.

## Back up a volume and set its schedules

A backup is a copy of the volume, taken through a short-lived snapshot. It goes into the backup pool (`APELORA_BACKUP_POOL`), on another server where there is one. So, unlike a snapshot, it survives losing the volume's server.

### Back up now

It needs `application.operate`.

1. **Open the backups.** In the Fabric Console, open **Storage**, or the application's details, and choose **Backups…** next to the volume.
2. **Choose Back up now.** You should see "Backup made." and the new backup in the list.

A backup made this way is kept until someone deletes it.

### Set schedules

It needs `application.deploy`.

1. **Choose Schedules…** next to the volume on the **Storage** page.
2. **Under Snapshots and Backups, tick On a schedule** for what you want.
3. **Choose how often** (from every 15 minutes to once a week) and how many to **Keep the newest** (1 to 50).
4. **Choose Save schedules.**

Scheduled snapshots and backups beyond the number kept are deleted. A failed scheduled run shows on the **Storage** page with its reason, and is retried within five minutes.

### Delete one backup copy

It needs `application.delete`, and an approval where a policy asks for one.

1. **Choose Delete…** on the backup's row in the **Backups…** dialog.
2. **Read the warning.** A copy labelled **Safety copy before a restore** is the only way back to the data from before that restore. The dialog says so.

   > **Warning:** a deleted backup copy cannot be brought back. The volume itself does not change.

3. **Type the backup's name and choose Delete backup.**

A copy that Incus no longer has can still be deleted. That only clears Apelora's record of it.

## Restore a volume from a backup

Use this to put a volume back to the data of an earlier backup. It needs `application.operate`, and an approval where a policy asks for one.

1. **Stop the module that uses the volume.** Use **Stop** on the application or on its instance. Apelora never overwrites a volume under a running instance.
2. **Open the backups.** On the **Storage** page, choose **Backups…** next to the volume.
3. **Choose Restore…** on the backup you want to go back to.
4. **Read what the dialog shows.**
   - The time of the backup. Everything written since then is replaced.
   - **What happens**: the steps the restore takes.
   - **Snapshots deleted**: the volume's snapshots that the restore deletes.
   - If it shows **It cannot run now**, do what it says first.
5. **Leave Take a safety backup of the current data first ticked.** It is the only way back from a mistaken restore. Untick it only if the current data is worthless or the backup pool has no room.

   > **Warning:** the next step replaces the volume's data.

6. **Type the volume's name and choose Restore volume.** The dialog follows the restore job. **Open the job** shows it on the Operations page, with its attempts.
7. **Check the data, then start the module again.**

To undo a restore, restore again from the backup labelled **Safety copy before a restore**.

A backup taken while a database runs is like the disk after a power cut: the database repairs itself from its log when it starts. A restored PostgreSQL has everything that was committed before the backup, and nothing after it. If a program cannot recover like that, stop its module before you back it up.

### Restore a volume whose server is lost

Use this when a server is gone for good and had a volume on it. You need a backup of the volume on another server, or an [export](#restore-from-an-export). If the server may come back, wait for it: its volumes come back with it.

1. **Remove the lost server from the cluster.** An Incus administrator does this, as described in [A member that will not return](member-failure.md#a-member-that-will-not-return). Until then, the restore stays blocked, because the volume may still be whole.
2. **Open the backups.** On the **Storage** page, choose **Backups…** next to the volume. It shows **Not found in Incus**.
3. **Choose Restore…** on the newest backup. The dialog says that Incus no longer has the volume, and names the server the restore makes it on. There is no safety backup, because there is no data left to save.
4. **Type the volume's name and choose Restore volume.**
5. **Deploy the application again** from the Studio. Apelora creates the module on the server that has the volume now.
6. **Check the data.** What was written after the backup is lost.

Do the same for a volume that was deleted outside Apelora. It is made again on its own server, and step 1 does not apply.

If you do not need the data, delete the volume in Apelora instead of restoring it. The next deployment then starts the module with a new, empty volume.

### If the restore fails

| What you see | Why | What to do |
|---|---|---|
| `nothing was changed: shut down the application first: … is running, and a volume is never overwritten under a running instance` | An instance that uses the volume is running. | Shut the application down (**Applications** → **Shut down…**) and restore again. |
| `nothing was overwritten: stop … first … (the safety backup … is kept)` | The instance was started while the safety backup was taken. | Stop it and restore again. |
| `backup … is not in Incus` | The backup copy was deleted outside Apelora, or its server is offline. | Check the servers with `incus cluster list`. |
| `volume … is on …, which is Offline: wait for the server …` | The volume's server does not answer. | Wait for it, or follow [Restore a volume whose server is lost](#restore-a-volume-whose-server-is-lost). |
| `volume … is not in Incus` | The volume went away after the dialog was opened. | Close the dialog and choose **Restore…** again. |
| `volume … is in Incus after all`, or `… is in the cluster again …` | The volume or its server came back while the restore waited. | Nothing was changed. Choose **Restore…** again. |
| `there is a volume … on … already` | A volume with that name exists on the server the restore chose. Apelora has no record of it. | Look at it with `incus storage volume show`. Rename or delete it once you know nobody needs it, then restore again. |
| The job failed while copying | The volume may hold part of the backup. | Restore again from the **Backups…** dialog. A failed restore cannot be retried from its job page. Or restore the safety backup, labelled **Safety copy before a restore**. |
| `cancelled … before volume … was changed` | The job stopped at its safe point after the safety backup. | Nothing to undo: the volume is as it was. |

## Export backups to your organisation's storage

A backup in the backup pool still lives in the cluster. An *export* is a copy of a backup that leaves it: one encrypted file on your organisation's storage. It is encrypted with [age](https://age-encryption.org) to your organisation's public keys. Apelora never holds the private key, so it cannot read an export, and neither can anyone who only has the storage.

Exports go to one of two places:

- **A directory**, usually a mounted network share. Set it up with [Set up exports to a directory](#set-up-exports-to-a-directory).
- **An object store** that speaks the S3 protocol, with *object lock*: each export is kept write-once for a number of days, so nobody can delete or change it before then, not Apelora, not an attacker who takes an Apelora server, and not the store's administrators. Set it up with [Set up exports to an object store](#set-up-exports-to-an-object-store).

The worker writes the export. In the Fabric Console, open **Storage** and choose **Backups…** next to the volume: the dialog lists the volume's exports under **Exports**, has **Export…** on each backup and **Import…** on each export. The API steps below do the same. The export and import jobs appear on the **Operations** page as **Export volume backup, encrypted** and **Import volume export as a backup**.

Exporting needs the permission `volume.export`, and importing needs `volume.import`. Both are separate from `application.operate`, so you can let someone start and stop an application without letting them send its data out of the cluster. Application operators, project administrators and organisation owners hold both. To make every export or import wait for a second person, see [Make exports and imports need a second person's approval](#make-exports-and-imports-need-a-second-persons-approval).

### Set up exports to a directory

You need root on the servers that run the control plane and the worker, and a machine where your organisation keeps its private age key.

1. **Make the key pair where the private key will stay**, not on an Apelora server:

   ```sh
   age-keygen -o apelora-export-key.txt
   age-keygen -y apelora-export-key.txt > export-recipients.txt
   ```

   `apelora-export-key.txt` is the private key. Store it as your organisation stores its other recovery keys. Without it, no export can be read again. `export-recipients.txt` holds the public key, one line starting with `age1`. You may add more public keys, one per line, for example a second key kept in another place.

2. **Copy the public keys to the worker's server** and protect the file:

   ```sh
   sudo install -o root -g apelora -m 0640 export-recipients.txt /etc/apelora/export-recipients.txt
   ```

3. **Install `age` on every worker's server** (Debian or Ubuntu):

   ```sh
   sudo apt install age
   age --version
   ```

   The version must know the type of your keys. Keys starting with `age1pq1` (post-quantum, made by recent `age-keygen` versions) need a recent `age`. If yours does not know them, make the key pair again with the same `age` version as on the workers.

4. **Mount the storage and mark it.** Mount the share at the same path on every worker's server, for example `/srv/apelora-exports`. Then, with the share mounted, create the marker file once:

   ```sh
   EXPORT_DIR=/srv/apelora-exports
   sudo install -o apelora -g apelora -m 0600 /dev/null "$EXPORT_DIR/.apelora-export-target"
   sudo chown apelora:apelora "$EXPORT_DIR" && sudo chmod 0700 "$EXPORT_DIR"
   ```

   The worker writes only into a directory that holds `.apelora-export-target`. If the share is not mounted, the marker is missing and the export fails, instead of filling the server's own disk.

5. **Let the worker write there.** The worker's service unit makes the file system read-only for it. Add a drop-in:

   ```sh
   sudo systemctl edit apelora-deployment-worker
   ```

   Put these lines in it, then save:

   ```ini
   [Service]
   ReadWritePaths=/srv/apelora-exports /srv/apelora-imports
   ```

   `/srv/apelora-imports` is the import directory (see [Restore from an export](#restore-from-an-export)). Create it now: `sudo install -d -o apelora -g apelora -m 0700 /srv/apelora-imports`.

6. **Add the settings** to `/etc/apelora/apelora.env`, which both services read:

   ```sh
   APELORA_EXPORT_DIR=/srv/apelora-exports
   APELORA_EXPORT_AGE_RECIPIENTS=/etc/apelora/export-recipients.txt
   APELORA_IMPORT_DIR=/srv/apelora-imports
   # Optional: export every scheduled backup, and keep the newest 14 exports of each volume.
   APELORA_EXPORT_SCHEDULED=1
   APELORA_EXPORT_KEEP=14
   ```

7. **Allow Incus backups in the application's Incus project.** Projects Apelora created after this release allow them. For an older or adopted project, an Incus administrator runs, once:

   ```sh
   PROJECT=apelora
   incus project set "$PROJECT" restricted.backups=allow
   ```

   In the Fabric Console's tenancy view, an environment whose project lacks it shows a warning: `restricted.backups is block: Apelora needs allow (exports of volume backups)`.

8. **Restart both services**: `sudo systemctl restart apelora-control-plane apelora-deployment-worker`. The worker's log should say `volume exports go to this directory, encrypted`. If the recipients file is missing, holds a private key, or `age` is not installed, the worker does not start and its log says why.

### Set up exports to an object store

Use this instead of a directory when your organisation has an object store with object lock, on premises or rented. You need root on the servers that run the control plane and the worker, an administrator of the object store, and a machine where your organisation keeps its private age key.

1. **Make the key pair, install `age` and allow Incus backups**: steps 1, 2, 3 and 7 of [Set up exports to a directory](#set-up-exports-to-a-directory). Skip the directory steps.

2. **Create the bucket with object lock on.** In the object store, create a bucket for Apelora's exports, for example `apelora-exports`, and turn object lock on when you create it: most stores cannot add it to an existing bucket. Set no default retention, or one shorter than Apelora's: Apelora gives each export its own.

3. **Add two rules to the bucket**, in the store's lifecycle settings:
   - delete *noncurrent* and current versions some days after their retention ends, if you want old exports to go;
   - abandon unfinished multipart uploads after one day, so the parts of an export that stopped half way do not stay.

   Apelora never deletes anything in the bucket.

4. **Make an account for Apelora** with the right to write objects in that bucket and read them back (put, get, head, multipart upload, get retention), and nothing else: not delete, not change retention, not other buckets. Create an access key for it.

5. **Put the access key in two files** on every worker's server, readable by the worker only:

   ```sh
   sudo install -o root -g apelora -m 0640 /dev/null /etc/apelora/export-store-access-key
   sudo install -o root -g apelora -m 0640 /dev/null /etc/apelora/export-store-secret-key
   sudoedit /etc/apelora/export-store-access-key    # the access key id, one line
   sudoedit /etc/apelora/export-store-secret-key    # the secret access key, one line
   ```

   Never put the key in `apelora.env`, a command line or a ticket. The worker refuses a file that every user of the server can read, and its messages name the file, never what is in it.

6. **If your own authority signed the store's certificate, give it to Apelora.** Skip this step when the certificate comes from a public authority that the server already trusts. Otherwise, the worker trusts the store only through `APELORA_CA_BUNDLE`: a PEM file of your organisation's authorities that every connection Apelora makes also trusts.
   - If `APELORA_CA_BUNDLE` is already set in `/etc/apelora/apelora.env`, add the authority's certificate to the end of that file.
   - If it is not set, create the file and add the setting:

     ```sh
     sudo install -o root -g apelora -m 0644 /path/to/your-authority.pem /etc/apelora/ca-bundle.pem
     echo 'APELORA_CA_BUNDLE=/etc/apelora/ca-bundle.pem' | sudo tee -a /etc/apelora/apelora.env
     ```

   Put certificates only in that file, never a private key: the services refuse to start with one. Use the certificate of the authority, not the store's own certificate, so that a renewed store certificate needs no change.

7. **Check the store over https from each worker's server**, with the same file. Set the store's address first:

   ```sh
   STORE=https://objects.example.org
   curl -sS -o /dev/null -w '%{http_code}\n' --cacert /etc/apelora/ca-bundle.pem "$STORE/"
   ```

   Without step 6, leave out `--cacert /etc/apelora/ca-bundle.pem`. You should see a number, such as `403` or `200`: the connection and the certificate are fine, and the store only refused a request that was not signed. If you see `SSL certificate problem: unable to get local issuer certificate`, the authority is not in the file. If you see `no alternative certificate subject name matches target host name`, the certificate does not name the host in `STORE`: use the name the certificate was issued for.

8. **Add the settings** to `/etc/apelora/apelora.env`, which both services read. Leave `APELORA_EXPORT_DIR` out: exports go to one place.

   ```sh
   APELORA_EXPORT_STORE_URL=https://objects.example.org
   APELORA_EXPORT_STORE_BUCKET=apelora-exports
   # Only if your store expects a region other than us-east-1:
   # APELORA_EXPORT_STORE_REGION=eu-central-1
   APELORA_EXPORT_STORE_ACCESS_KEY_FILE=/etc/apelora/export-store-access-key
   APELORA_EXPORT_STORE_SECRET_KEY_FILE=/etc/apelora/export-store-secret-key
   APELORA_EXPORT_RETAIN_DAYS=90
   APELORA_EXPORT_AGE_RECIPIENTS=/etc/apelora/export-recipients.txt
   APELORA_IMPORT_DIR=/srv/apelora-imports
   # Optional: export every scheduled backup.
   APELORA_EXPORT_SCHEDULED=1
   ```

   Choose `APELORA_EXPORT_RETAIN_DAYS` with care: every export, scheduled ones too, stays in the bucket at least that long and cannot be deleted sooner, so it decides the storage you pay for.

9. **Let the worker write the import directory** with the drop-in of step 5 of the directory set-up, with only `/srv/apelora-imports` in `ReadWritePaths=`, and create that directory.

10. **Restart both services**: `sudo systemctl restart apelora-control-plane apelora-deployment-worker`. The worker's log should say `volume exports go to this object store, encrypted and write-once`.

11. **Check that the worker read the bucket over https.** At start, the worker signs in to the store and asks the bucket for its object lock settings:

    ```sh
    sudo journalctl -u apelora-deployment-worker --since -5min | grep -E 'object store|APELORA_CA_BUNDLE'
    ```

    You should see the line from step 10 and no line that says `the object store could not be checked now`. With step 6 you should also see `outbound connections also trust the authorities in APELORA_CA_BUNDLE`. If the bucket has no object lock, the worker does not start and its log says so. If the store cannot be reached, or its certificate is refused, the worker starts and logs the reason, and each export fails until it is fixed (see the table in [If an export or import fails](#if-an-export-or-import-fails)).

### Export a backup

It needs `volume.export`, and an approval where a policy asks for one. Set the variables first. The token is an API token with that permission.

```sh
API=https://apelora.example.org
TOKEN=...            # an API token
APP=shop
VOLUME=shop-db-01-data
```

1. **Find the backup.** List the volume's backups and pick one by its time:

   ```sh
   curl -sS -H "Authorization: Bearer $TOKEN" "$API/api/v1/applications/$APP/volumes/$VOLUME/backups"
   ```

   Set `BACKUP` to its `name`. To export the data as it is now, back the volume up first (see [Back up now](#back-up-now)).

2. **Ask for the export:**

   ```sh
   BACKUP=shop-db-01-data-bk-20261212120000
   curl -sS -X POST -H "Authorization: Bearer $TOKEN" -H "Idempotency-Key: $(uuidgen)" \
     "$API/api/v1/applications/$APP/volumes/$VOLUME/backups/$BACKUP/export"
   ```

   You should see `202` with a `jobId`. The volume and the backup do not change. If you see `409 approval_required`, an approval policy covers exports: get an approval as in [Use an approval for an export or an import](#use-an-approval-for-an-export-or-an-import), then send the same request again with the header `Apelora-Approval: <approval id>`.

3. **Wait for the job.** On the **Operations** page, the job **Export volume backup, encrypted** should end as succeeded.

4. **Check the export.** List the volume's exports:

   ```sh
   curl -sS -H "Authorization: Bearer $TOKEN" "$API/api/v1/applications/$APP/volumes/$VOLUME/exports"
   ```

   Each item has its `file`, relative to the export directory or the bucket, its checksums and its recipients. In the export directory you should find three files: the export (`.tar.gz.age`), its checksum (`.tar.gz.age.sha256`) and its description (`.tar.gz.age.json`). To check a copy of the file without the key, run `sha256sum -c` on the `.sha256` file in the file's directory.

   With an object store, the item also has its `bucket`, the `versionId` of the export's object and `retainUntil`, the end of its write-once retention. The bucket holds the same three objects. The worker compared the store's size and SHA-256 of the object with what it sent, and read its retention back, before it recorded the export.

With `APELORA_EXPORT_SCHEDULED=1`, every scheduled backup is exported the same way, without a request. An approval policy does not hold these back: whoever runs Apelora turned them on for every volume.

### Make exports and imports need a second person's approval

Use this when your organisation wants a second person to agree before anyone sends a backup out of the cluster or brings an export back. You need the permission `access_policy.manage`, usually held by a platform super admin.

1. **Open the policies.** In the Fabric Console, open **Identity & Access → Policies & approvals** and choose **Create policy**.
2. **Choose the actions.** Set **Kind** to *Approval*. Under **Actions that need approval**, tick `volume.export`, `volume.import`, or both.
3. **Save it.** Give it a **Name**, such as `Exports need two people`, keep **Enabled** ticked and save. The policy is listed with the actions it covers.

From the API, the same policy is:

```sh
curl -sS -X PUT -H "Authorization: Bearer $TOKEN" -H "Content-Type: application/json" \
  -d '{"name": "Exports need two people", "kind": "approval", "enabled": true, "parameters": {"actions": ["volume.export", "volume.import"]}}' \
  "$API/api/v1/identity/policies"
```

You should see the policy back, with `"enabled": true`. From then on every export and import a person asks for answers `409 approval_required` until another person approves it. The policy covers every application.

### Use an approval for an export or an import

When a policy covers exports or imports, the person who exports or imports asks for an approval, and someone else approves it.

1. **Ask for the export or import** in the **Backups…** dialog. The step shows **Approval needed**, with the action and the target to approve.
2. **Request the approval.** Write why it is needed and choose **Request approval**. The step shows **Waiting for approval**.
3. **Another person approves it.** They need the permission `approval.grant` for the application, as an organisation owner or project administrator has. They open **Identity & Access → Policies & approvals → Approvals** and choose **Approve** on the request. Nobody can approve their own request.
4. **Finish the export or import.** The step shows **Approved** by itself within a few seconds, or when you choose **Check now**. Choose **Export backup** or **Import export** again. The approval works once, within 30 minutes.

From the API, ask with the target the `409` message names, then send the approval id with the export or import:

```sh
curl -sS -X POST -H "Authorization: Bearer $TOKEN" -H "Content-Type: application/json" \
  -d "{\"action\": \"volume.export\", \"target\": \"volume:$APP/$VOLUME/$BACKUP\", \"reason\": \"restore drill\"}" \
  "$API/api/v1/approvals"
```

Keep the `id` from the answer. Once someone else has approved it, add `-H "Apelora-Approval: <id>"` to the request of step 2 of [Export a backup](#export-a-backup). For an import, the action is `volume.import` and the target `volume:<application>/<volume>/<export id>`.

Retrying a failed export or import job sends the data again, so under the policy it needs an approval too, for the same target. The **Retry** button on the job's page answers `approval_required`. Export or import again from the **Backups…** dialog instead, where the approval is requested in place, or send the retry with the approval header from the API.

## Restore from an export

Use this when the backups in the cluster are gone or cannot be trusted, and you need the data from an export. You bring the export back as a new backup of the volume, then restore the volume from that backup. The volume must still exist. To rebuild a lost application, deploy it again first, so the volume exists.

It needs `volume.import`, an approval where a policy asks for one (see [Use an approval for an export or an import](#use-an-approval-for-an-export-or-an-import)), the private key, and a shell on a worker's server. Restoring the volume afterwards needs `application.operate`.

1. **Find the export** in the volume's list of exports (step 4 above). Note its `id`, its `file` and its `archiveSha256`.

2. **From an object store, download it first**, on the machine where the private key is, with any S3 client and the organisation's own credentials. Download the version the export recorded (`versionId`), and its `.sha256` object, then check it:

   ```sh
   sha256sum -c "$FILE.sha256"
   ```

   The line should end in `OK`. A later version under the same name is not the export: only the recorded version is.

3. **Decrypt it where the private key is.** The decrypted file is the export's file name without `.age`:

   ```sh
   FILE=shop-db-01-data-bk-20261212120000.1a2b3c4d.tar.gz.age
   age --decrypt -i apelora-export-key.txt -o "${FILE%.age}" "$FILE"
   sha256sum "${FILE%.age}"
   ```

   The checksum must equal the export's `archiveSha256`.

4. **Put the decrypted file in the import directory** of a worker's server, owned by the worker's user:

   ```sh
   sudo install -o apelora -g apelora -m 0600 "${FILE%.age}" /srv/apelora-imports/
   ```

   > **Warning:** this file is not encrypted. Delete every other copy of it once the import is done. The worker deletes the one in the import directory.

5. **Ask for the import.** Type the export's file name to confirm:

   ```sh
   EXPORT=0b4b9d2e-...   # the export's id
   curl -sS -X POST -H "Authorization: Bearer $TOKEN" -H "Content-Type: application/json" \
     -H "Idempotency-Key: $(uuidgen)" -d "{\"confirm\": \"$FILE\"}" \
     "$API/api/v1/applications/$APP/volumes/$VOLUME/exports/$EXPORT/import"
   ```

   You should see `202` with a `jobId`. The worker checks the file's size and SHA-256 against what it recorded when it wrote the export. It takes nothing else.

6. **Wait for the job.** On the **Operations** page, **Import volume export as a backup** should end as succeeded. The volume's backups now hold one named `<volume>-im-<time>`, with `importedFrom` set to the export's id. Its time is the time of the original backup.

7. **Restore the volume from that backup**, as in [Restore a volume from a backup](#restore-a-volume-from-a-backup).

### If an export or import fails

| What you see | Why | What to do |
|---|---|---|
| `409 export_not_configured` | `APELORA_EXPORT_DIR` is not set on the control plane. | Set up exports (above). |
| `exports are not configured …` on the job | The worker that ran it has no `APELORA_EXPORT_DIR`. | Give every worker the same settings, then retry the job. |
| `… has no .apelora-export-target file: is the storage mounted? Nothing was exported …` | The share is not mounted, or the marker was never made. | Mount the share. Create the marker if it is a new share (step 4 of the set-up). Retry the job. |
| `… doesn't allow for backup creation: an Incus administrator allows backups in the project once …` | The project refuses Incus backups. | Run the command the message gives, then retry the job. |
| `the export directory is full` | The share has no room left. Nothing was kept: Apelora removes a partly written file. | Make room, or lower `APELORA_EXPORT_KEEP`, then retry the job. |
| `permission denied: …` | The worker cannot write the directory. | Check the owner (`apelora`), the mode and the `ReadWritePaths` drop-in (step 5). |
| `age …` followed by age's own message | `age` cannot encrypt to a recipient, for example a key type it does not know. | See step 3 of the set-up. |
| `… is not in the import directory …` or `… is not a regular file …` | The decrypted file is missing, has another name, or is a link. | Put it there with the export's file name without `.age`. |
| `… or the import directory can be changed by others …` | The file's mode lets others change it, it has a second hard link, or others can write the directory. | Copy it again with `install -o apelora -g apelora -m 0600` (step 3) into a directory with mode `0700`. |
| `… is not a directory (links are never followed) …` on an export | A folder in the export directory is a link. | Replace the link with a real folder, or remove it, then retry the job. |
| `… is not the export's content …` | The file is not the archive Apelora exported: another export, a damaged copy, or a changed file. | Decrypt the right export again. Never import a file you cannot explain. |
| `409 backup_pool_missing` | `APELORA_BACKUP_POOL` is not set. | An import becomes a backup: set the backup pool. |
| `409 approval_required` | An approval policy covers exports or imports. | Get an approval, as in [Use an approval for an export or an import](#use-an-approval-for-an-export-or-an-import). |
| `409 approval_invalid` | The approval was used already, expired, is someone else's, or is for another backup, export or action. | Request a new approval for exactly this export or import. |
| `403 forbidden` on an export or import | You lack `volume.export` or `volume.import` on the application. A custom role made from `application.operate` alone after the upgrade does not hold them. | Ask an administrator to add the permission to your role. |
| `bucket … does not have object lock on …` | The bucket was created without object lock. | Create a new bucket with object lock on, point `APELORA_EXPORT_STORE_BUCKET` at it, restart the worker, then retry the job. |
| `APELORA_EXPORT_STORE_…_KEY_FILE: … can be read or changed by every user of this host …` | The credential file's mode is too open. | `sudo chmod 0640 <file>` with group `apelora`, then retry the job. |
| `the object store refused …: AccessDenied …` | The account lacks a right the export needs, or the key is wrong. | Check the account's rights (step 4 of the object store set-up) and the two key files. |
| `the object store could not be reached …` or `did not answer in time …` | The store or the network to it is down. | Fix the connection, then retry the job. |
| `the object store's certificate is not signed by an authority this worker trusts …` | The store's certificate comes from an authority that is not in `APELORA_CA_BUNDLE`, nor among the server's own. | Add the authority's certificate to that file (step 6 of the object store set-up), restart the worker, then retry the job. |
| `the object store's certificate does not name <host> …` | `APELORA_EXPORT_STORE_URL` uses a name or address that the certificate does not hold. | Use the host name the certificate was issued for, or have the certificate reissued to cover it. Restart both services, then retry the job. |
| `the object store's certificate has expired or is not valid yet …` | The store's certificate is out of date, or the worker's clock is wrong. | Have the certificate renewed. Check the server's clock with `timedatectl`. Retry the job. |
| `… returned no SHA-256 …`, `… another SHA-256 …` or `… not write-once (compliance) …`, ending in `… stays in bucket … until its retention ends, unrecorded` | The store did not keep the object as sent, or not under compliance retention. The object exists but is not an export Apelora will import. | Check the store's support for checksums and object lock with its administrator. Retry the job once that is fixed: it writes a new object. |

## Volumes no application uses

The **Storage** page's **Volumes no application uses** lists custom volumes in Apelora's Incus projects that no application and no backup record refers to, with their size and why each is listed. They were left behind outside Apelora, or Apelora created them for an application that no longer records them.

Apelora does not delete them.

1. **Read the reason shown** and the audit history for the volume.
2. **If nobody needs it, delete it in Incus.**

## A volume shows Not found in Incus

1. **Check whether its server is offline** with `incus cluster list`. If it is, the volume returns when the server returns.
2. **If the server is lost for good,** follow [Restore a volume whose server is lost](#restore-a-volume-whose-server-is-lost).
3. **Otherwise, it was deleted outside Apelora.** Check the audit history and the Incus logs. Then restore the volume from a backup, which makes it again. If nobody needs the data, delete the volume in the Console, which removes Apelora's record of it.

Until you do one of these, a deployment of its module stops with `Creating … now would start it with an empty volume`.

## A stateful module on a server under maintenance

Evacuating a server (moving its instances away for maintenance) **stops** such a module in place, because Incus does not move a volume that lives on one server. Restoring the server starts it again. Plan for the downtime: see [maintenance on a server](member-maintenance.md).

## Details

| Task | Permission | API | Audit action |
|---|---|---|---|
| List volumes | `application.view` | `GET /api/v1/applications/<name>/volumes` | — |
| Delete a kept volume | `application.delete` | `DELETE /api/v1/applications/<name>/volumes/<volume>?confirm=<volume>` | `application.volume.delete` |
| Grow a volume | `application.deploy` | `PATCH /api/v1/applications/<name>/volumes/<volume>` with `{"sizeMib": <size>}` | `application.volume.grow` |
| Take a snapshot | `application.operate` | `POST …/volumes/<volume>/snapshots` | `application.volume.snapshot` |
| Restore a snapshot | `application.operate` | `POST …/volumes/<volume>/snapshots/<snapshot>/restore` with `{"confirm": "<snapshot>"}` | `application.volume.restore` |
| Delete a snapshot | `application.delete` | `DELETE …/volumes/<volume>/snapshots/<snapshot>` | `application.volume.snapshot.delete` |
| Back up now | `application.operate` | `POST …/volumes/<volume>/backups` (job `volume.backup`) | `application.volume.backup.requested`; scheduled ones `application.volume.backup.scheduled`, and a scheduled one removed because the schedule keeps fewer `application.volume.backup.pruned` |
| Set schedules | `application.deploy` | `PUT …/volumes/<volume>/schedules` | `application.volume.schedules` |
| Delete a backup copy | `application.delete` | `DELETE …/volumes/<volume>/backups/<backup>?confirm=<backup>` | `application.volume.backup.delete` |
| Dry run of a restore | `application.operate` | `GET …/volumes/<volume>/backups/<backup>/restoration` (add `?safetyBackup=false` to see it without the safety backup) | — |
| Restore from a backup | `application.operate` | `POST …/volumes/<volume>/backups/<backup>/restore` with `{"confirm": "<volume>", "safetyBackup": true}` and an `Idempotency-Key` header (job `volume.restore`) | `application.volume.restore.requested`; when done, `application.volume.restored` |
| List exports | `application.view` | `GET …/volumes/<volume>/exports` | — |
| Export a backup | `volume.export`, approval where a policy names it | `POST …/volumes/<volume>/backups/<backup>/export` (job `volume.export`) | `application.volume.export.requested`, with the approval spent; when written, `application.volume.exported`; removed by `APELORA_EXPORT_KEEP`, `application.volume.export.pruned` |
| Import an export | `volume.import`, approval where a policy names it | `POST …/volumes/<volume>/exports/<export>/import` with `{"confirm": "<file name>"}` (job `volume.import`) | `application.volume.import.requested`, with the approval spent; when done, `application.volume.imported` |
| Ask for an approval | `approval.request`, and the action itself, on the application | `POST /api/v1/approvals` with `{"action": "volume.export", "target": "volume:<application>/<volume>/<backup>", "reason": "…"}` (an import: `volume.import` on `volume:<application>/<volume>/<export id>`) | `approval.request` |
| Approve or reject it | `approval.grant` on the application, as a signed-in person | `POST /api/v1/approvals/<id>/approve` or `…/reject` | `approval.grant` or `approval.reject` |

`…` stands for `/api/v1/applications/<name>`. An approval policy may name `volume.export` and `volume.import`. An export's approval is for that backup's export, and an import's for that export's import: neither can be used for another export, an import or a restore. An approval works once, within 30 minutes of being granted; a request nobody decides ends after 24 hours. A spent or mismatched approval is refused with `409 approval_invalid` and recorded as `access.denied`. The delete and restore requests also call for an approval, but no policy can name `application.delete` or `application.operate` yet, so they never wait for one.

| Setting | What it does |
|---|---|
| `APELORA_VOLUME_POOL` | The pool behind the `data-local` volume class |
| `APELORA_BACKUP_POOL` | The pool backups are copied to. Set it for both the control plane and the worker. Without it, backups are off. |
| `APELORA_EXPORT_DIR` | The directory exports are written to. It must hold `.apelora-export-target`. Set it for both services. Without it, or an object store, exports are off. |
| `APELORA_EXPORT_STORE_URL`, `APELORA_EXPORT_STORE_BUCKET`, `APELORA_EXPORT_STORE_REGION` | The object store and the bucket, with object lock on, that exports are written to instead of a directory. Set the address for both services. |
| `APELORA_EXPORT_STORE_ACCESS_KEY_FILE`, `APELORA_EXPORT_STORE_SECRET_KEY_FILE` | The worker's files holding the store account's key. Readable by the worker only. |
| `APELORA_EXPORT_RETAIN_DAYS` | How many days each export stays write-once in the object store. Set it for both services. |
| `APELORA_EXPORT_AGE_RECIPIENTS` | The worker's file of public age keys. Required with `APELORA_EXPORT_DIR`. |
| `APELORA_EXPORT_KEEP` | Exports kept per volume in a directory. `0`, the default, keeps them all. Only files Apelora wrote and recorded are deleted. Not used with an object store. |
| `APELORA_EXPORT_SCHEDULED` | `1` exports every scheduled backup. |
| `APELORA_IMPORT_DIR` | The worker's directory of decrypted exports to import. Without it, imports are off. |

What an export holds: the volume's data at the time of the backup, as an Incus archive of a custom volume (compressed with gzip), encrypted. Snapshots of the volume are not in it. The files are `<application>/<volume>/<backup>.<id>.tar.gz.age`, with `.sha256` and `.json` beside it. Directories are made with mode `0700` and files with `0600`. The file is written under a temporary name and renamed when complete, so a file with the final name is always whole. The archive Incus made for the export is deleted afterwards, whether the export worked or not.

In an object store, the objects have the same names. The export is sent in parts of at least 16 MiB, each with its SHA-256, and every object is retained in compliance mode until the date recorded with the export. If an export fails after its object was complete, the object stays until that date, and the job says so. A retried export writes a new version; the old one stays too.

## Before you rely on it

- Deploying an application with volumes, keeping a volume when its module was removed, and deleting it from the Console have run on a test cluster. So have growing a volume in use, deleting a snapshot, and the restore job itself.
- PostgreSQL 15, 16 and 17 have been backed up on a test cluster while eight clients wrote to them, then damaged, stopped with clients connected, and restored. Every table and index was whole, with everything committed before the backup and nothing after it. The databases were small (about 150 MB). Time a restore of your own data before you depend on it.
- On a test cluster of two servers, the one with a PostgreSQL on it was switched off and removed by force. The backup was restored onto the other server, and the database ran there with its data. This used the restore job itself. The dialog for it, the dry run and deleting a backup copy have been tested with simulated data only.
- The restore chooses the server for a lost volume itself: another one than the backup's, where there is one. It does not look at free space or at the processor. In a cluster with both x86-64 and ARM64 servers, a database may not start on the other kind.
- On a test cluster, a backup has been exported to a directory, shown unreadable with another key, decrypted, imported and restored, with the data read back. The API requests and scheduled exports have been tested with simulated data only. Practise a restore from an export before you need one.
- On a test cluster, a 40 MiB volume backup has been exported to an S3-compatible object store with object lock, run on the test machine, in three parts. The store refused to delete the export, to shorten its retention and to change it; the export was then downloaded, decrypted, imported and restored, with the data read back. The same has been tried over https, with the store's certificate from a throwaway authority given in `APELORA_CA_BUNDLE`; without the authority, and through an address the certificate does not name, the store was refused with the messages in the table above. No rented object store has been tried, and the set-up steps for the bucket, its rules and the account were not run as written.
- The Fabric Console's exports, in the **Backups…** dialog, have been tried in a browser against a control plane on a simulated cluster writing to that local object store: a backup was exported, and the export downloaded, decrypted, imported and listed as a new backup. Asking for an approval has been tested with simulated answers only, because an approval policy cannot yet name `application.operate`.
- An approval policy on `volume.export` and `volume.import` has been tried in a browser against a control plane on a simulated cluster writing to a local export directory. The export and then the import each waited for an approval, the organisation's owner approved it, and each then went ahead. Retrying a job under the policy has been tested through the API with simulated data only.

## Further reading

- [Storage](../architecture/STORAGE.md): volume classes, pools and backup tiers.
- [A storage problem](storage-incident.md): a pool filling up or down, or backups that stop.
- [ADR 0028](../adr/0028-volume-exports-leave-the-cluster-encrypted.md): why exports work this way, and the object-store design.
- [age](https://age-encryption.org): the encryption format and program.
