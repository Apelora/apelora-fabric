# An application's volumes: kept, missing or to be deleted

Use this page to look after the volumes (disks for data) that an application's modules use. You can delete a volume that is no longer needed, grow one that is filling up, take and restore snapshots, back a volume up, restore it from a backup, and deal with volumes that are kept or missing.

## Before you start

- You have the Fabric Console open, with the permission each task needs. The tasks name it, and the Details section lists them all.
- For the Incus commands on this page, you have a shell on a cluster member with the `incus` command. Some of them need Incus administrator rights. The step says so.

Volumes appear in two places in the Fabric Console:

- **Applications** → the application → **Show details** → **Volumes**: each volume with **Snapshots…**, **Grow…** and **Delete…**.
- **Storage** → **Application volumes**: each volume with **Backups…** and **Schedules…**.

A volume's state is one of **In use by …**, **Kept, not in use** or **Not found in Incus**. The Storage page may also show **Not read from Incus** when it could not ask Incus.

## What Apelora does on its own

1. **It creates each volume a module asks for** on the server Incus placed the module's instance on. A `data-local` volume lives in that server's pool (`APELORA_VOLUME_POOL`). Apelora attaches the volume before the instance starts, and records it.
2. **It keeps the volume when the module goes.** Removing the module, or the whole application, deletes the instance but keeps the volume. The volume then shows **Kept, not in use**.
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

1. **Open the backups.** In the Fabric Console, open **Storage** and choose **Backups…** next to the volume.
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

A volume whose server is lost cannot be restored in place, because the restore needs the volume to exist on its server. Restoring onto another server is not built yet. An Incus administrator can copy the backup by hand with `incus storage volume copy`, and then you deploy again.

### If the restore fails

| What you see | Why | What to do |
|---|---|---|
| `nothing was changed: stop … first: a volume is never overwritten under a running instance` | An instance that uses the volume is running. | Stop it and restore again. |
| `nothing was overwritten: stop … first … (the safety backup … is kept)` | The instance was started while the safety backup was taken. | Stop it and restore again. |
| `backup … is not in Incus` | The backup copy was deleted outside Apelora, or its server is offline. | Check the servers with `incus cluster list`. |
| `volume … is not in Incus` | The volume is gone, or its server is offline. | See [A volume shows Not found in Incus](#a-volume-shows-not-found-in-incus). |
| The job failed while copying | The volume may hold part of the backup. | Restore again from the **Backups…** dialog. A failed restore cannot be retried from its job page. Or restore the safety backup, labelled **Safety copy before a restore**. |
| `cancelled … before volume … was changed` | The job stopped at its safe point after the safety backup. | Nothing to undo: the volume is as it was. |

## Volumes no application uses

The **Storage** page's **Volumes no application uses** lists custom volumes in Apelora's Incus projects that no application and no backup record refers to, with their size and why each is listed. They were left behind outside Apelora, or Apelora created them for an application that no longer records them.

Apelora does not delete them.

1. **Read the reason shown** and the audit history for the volume.
2. **If nobody needs it, delete it in Incus.**

## A volume shows Not found in Incus

1. **Check whether its server is offline** with `incus cluster list`. If it is, the volume returns when the server returns.
2. **Otherwise, it was deleted outside Apelora.** Check the audit history and the Incus logs. If the data is gone, deleting the volume in the Console only removes Apelora's record of it.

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

`…` stands for `/api/v1/applications/<name>`. Where a policy asks for an approval, the delete and restore requests need one too.

| Setting | What it does |
|---|---|
| `APELORA_VOLUME_POOL` | The pool behind the `data-local` volume class |
| `APELORA_BACKUP_POOL` | The pool backups are copied to. Set it for both the control plane and the worker. Without it, backups are off. |

## Before you rely on it

- Deploying an application with volumes, keeping a volume when its module was removed, and deleting it from the Console have run on a test cluster. So have growing a volume in use, deleting a snapshot, and the restore job itself.
- A volume shown **Not found in Incus**, and a server outage with a volume on it, have not been tried yet.
- Deleting a backup copy, and the restore's dry run and dialog, have been tested with simulated data only. Try a restore on a test volume first.

## Further reading

- [Storage](../architecture/STORAGE.md): volume classes, pools and backup tiers.
- [A storage problem](storage-incident.md): a pool filling up or down, or backups that stop.
