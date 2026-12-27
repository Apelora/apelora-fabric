# A storage problem: a pool filling up, a pool that is down, or backups that stop

Use this page when a storage pool fills up or becomes unavailable, when the shared pool misbehaves, or when volume backups stop. It helps you find what is wrong, free space safely, keep workloads running, and restore data if you must.

## Before you start

- You can open the Fabric Console's **Health**, **Storage**, **Alerts**, **Operations** and **Servers** pages.
- For repairs in Incus, you have a shell on a cluster member with the `incus` command.

**What Apelora does and does not do.** Apelora does not manage Incus's storage drivers. It asks Incus to create, grow, snapshot and delete volumes in the pools it is told to use (see Details), and it shows what Incus reports. When a pool is unhealthy, the repair happens in Incus or on the server. Apelora's part is to show the problem, refuse to make it worse, and recover the workloads.

## Find out what is wrong

1. **Open Health.** In the **Servers** section, each server shows how full its pools are, with warnings. A pool near its limit is a warning. A pool that cannot be used is shown as such, with Incus's reason.
2. **Open Storage.** It shows the pools and how much is used, each application's volumes (**In use by …**, **Kept, not in use**, **Not found in Incus**), schedules and backups, and the custom volumes no application uses.
3. **Open Alerts.** Look for **A scheduled snapshot or backup failed** and **A backup is overdue**. For Apelora's own database, look for **Apelora's database restore is not proven**.
4. **Open Operations.** Look for failed jobs that mention a volume, a pool or a quota. The job's page names the Incus operation and its error (see [troubleshooting](troubleshooting.md)).
5. **Open Servers → Preflight.** The **Pool for volumes** check fails when `APELORA_VOLUME_POOL` names a pool that is not ready. It warns when no pool is set. In both cases Apelora refuses deployments whose designs need volumes, instead of guessing.

Then go to the section for what you found.

## A pool is filling up

Do the cheap, reversible things first. Never delete a volume you have not backed up.

1. **Delete volumes that removed modules left behind.** Look at **Storage → Volumes no application uses** and at volumes shown **Kept, not in use**. Back a volume up if you are not sure, then delete it with its name typed. See [delete a kept volume](volumes.md#delete-a-kept-volume).
2. **Delete snapshots that are no longer needed.** Scheduled snapshots are pruned to what the schedule keeps. Snapshots taken by hand never are. Delete them in the volume's **Snapshots…** dialog.
3. **Move a workload to a server with room.** Open **Instances** and choose **Move…** on the instance. Read the dry run first. A module with a `data-local` volume (a volume that lives on one server) stops while its volumes are copied, and the dry run says so. See [maintenance on a server](member-maintenance.md).
4. **Add capacity in Incus,** for example a bigger disk or another pool member. Apelora does not do this.

Do not grow volumes to "fix" a full pool. Growing a volume uses more of the pool.

**How a full pool shows up first.** Jobs fail because a volume or an instance cannot be created. Applications stay **Degraded** because a replica cannot be created again. Once there is room, Apelora retries on its own. Check the job list for anything still failed, and retry it from its job page.

## A pool or its disks are unavailable on one server

1. **Treat it as a failing server** for the workloads on it: follow [a server fails](member-failure.md).
   - Stateless replicas are started on other servers on their own.
   - Single-instance and stateful modules are recovered automatically **only** when all their disks are on the shared pool **and** the failed server has been fenced (proved switched off or cut off from storage). See [modules on shared storage](member-failure.md#modules-on-shared-storage). Otherwise they wait for you.
2. **Do not delete the volumes of a module whose server is down.** A volume shown **Not found in Incus** may only mean that the server cannot be read right now.
3. **Repair the pool in Incus.** Start with `incus storage show <pool> --target <member>`, then use the storage driver's own tools.
4. **When the server is back, check Storage.** The volumes should show again. Anything still **Not found in Incus** afterwards is a real loss: restore it from a backup (see [Restore a volume](#restore-a-volume)).

## The shared pool misbehaves

The shared pool (clustered LVM with sanlock, `APELORA_SHARED_POOL`) is what lets a failed server's modules restart on another server. Apelora restarts such a module only after the failed server is fenced. Fenced means either:

- Incus reports the server offline **and** its storage lease (the lock it renews while it runs) reads DEAD through the read-only fence probe; or
- another person confirms that the server is powered off.

If the probe cannot be read, nothing restarts. That is on purpose.

1. **Open Servers → Members.** Under **Failed servers** it says what restarts where, or why it waits.
2. **If it waits because the lease is not DEAD, do not confirm the power-off yet.** The server may still be writing to the shared storage. Power it off at its BMC or at the wall first, then confirm.
3. **Check the storage network and the SAN or iSCSI target** from the other servers.
   - If every server has lost the storage network, it is a cluster-wide storage outage. Stop deploying, leave running workloads alone, and restore the network before anything else.
4. **When the storage is back, check that every server took its lease again.** Instances on the shared pool do not start on a server without one, and the error names `storage errors for sanlock leases`. See [a server that lost its lease](../guides/incus-storage.md#a-server-that-lost-its-lease).

## Backups stop or are old

1. **Read the alert.** It names the volume, and whether the last attempt failed or the newest backup is simply old.
2. **Read the failed backup job** on the **Operations** page. It shows Incus's error. Common causes:
   - the backup pool is full;
   - the server that holds the backup pool is down (backups are copied to **another** server);
   - the volume was busy for longer than the copy is waited for.
3. **Fix the cause, then back up the volume now.** On **Storage**, choose **Backups…** next to the volume, then **Back up now**.

Do not rely on snapshots instead: they live in the same pool as the data.

Apelora's own database is backed up separately: see [back up and restore Apelora's own database](apelora-database-backup.md).

## Restore a volume

1. **Read [restore a volume from a backup](volumes.md#restore-a-volume-from-a-backup) first.** The restore is a job with a dry run. You type the volume's name, it takes a safety backup first, and it is refused while an instance that uses the volume runs.
2. **Choose the backup.**
   - If the data is only damaged, restore into the same module.
   - If the original pool is gone, the backup copy on the other server is what you have. Follow [restore a volume whose server is lost](volumes.md#restore-a-volume-whose-server-is-lost): the restore makes the volume again, and you deploy the application afterwards.
3. **Start the module and check the application's own data,** not only that it runs.

## After the incident

- Write down what filled up or failed, and why.
- Add an alert threshold or a schedule that would have caught it earlier. Alert rules have editable thresholds (**Alerts → Rules → Edit**).
- Try a test restore of a volume of the affected kind, as described in [volumes](volumes.md#restore-a-volume-from-a-backup). The **Apelora's database restore is not proven** alert covers only Apelora's own database, not application volumes.
- If this procedure was wrong or missed a step, correct this page.

## Details

| Setting | What it does |
|---|---|
| `APELORA_VOLUME_POOL` | The pool behind the `data-local` volume class: volumes that live on one server |
| `APELORA_SHARED_POOL` | The shared pool behind the `data-replicated` volume class: modules that restart on another server after fencing |
| `APELORA_BACKUP_POOL` | The pool backups are copied to |

| Alert | Rule id |
|---|---|
| A scheduled snapshot or backup failed | `backup-failed` |
| A backup is overdue | `backup-age` |
| A failed server is waiting for fencing | `member-unfenced` |
| A server lost the shared storage | `member-storage-lost` |
| Apelora's database restore is not proven | `restore-drill-age` |

See [alerts](alerts.md) for each rule.

## Before you rely on it

- The operations this page points to (grow, snapshot, backup, restore, delete) work on their own, as [volumes](volumes.md) describes.
- The incident procedure as a whole has not been rehearsed yet. It follows Apelora's features and how Incus storage works. Follow it with care.

## Further reading

- [Storage](../architecture/STORAGE.md): volume classes, pools and backup tiers.
- [Moving modules and surviving failures](../design/mobility-and-ha.md).
