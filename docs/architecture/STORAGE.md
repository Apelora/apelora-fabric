# Storage: how Incus does it, and how Apelora abstracts it

This page explains where a module's data lives in Apelora and what happens to it when a module is deployed, backed up, restored, moved or lost with its server. It is for administrators who choose and run the storage pools, and for advanced users who give modules volumes in the Studio. It starts with how Incus models storage, then shows the policy layer Apelora puts on top, and ends with the API, the settings and the Incus behaviour Apelora relies on. Apelora's words are explained in the [glossary](../guides/glossary.md).

**Key ideas**

- Incus owns pools, drivers and volumes. Apelora decides which volumes an application should have and asks Incus to create them.
- A design names a volume class, never a pool. An administrator maps each class to a pool.
- Data on a server's own disks stays with that server. Only data on a shared pool can come back on another server after a failure, and only after the failed server is fenced.
- Removing a module never deletes its data. Deleting a volume or a backup is a separate action with the name typed again.
- Snapshots live in the same pool as their volume, so they are not backups. Backups are copies in another pool on another server.

## 1. How Incus models storage

| Object | What it is |
|---|---|
| **Storage pool** | A place where Incus keeps data. A *driver* backs it: for example directory, btrfs, LVM, ZFS, Ceph RBD or CephFS. An administrator creates and runs it. |
| **Volume** | A unit of data inside a pool. There are three kinds. An *instance volume* is a container's or VM's root. An *image volume* is a cached image. A *custom volume* is data you create and attach. A custom volume holds either a *filesystem* or a *block* device. |
| **Disk device** | How an instance uses storage. Its **root disk** names a `pool`, the path `/` and an optional `size` quota. Each attached custom volume names its `source`, `pool` and `path`. Disk devices usually come from a **profile**. |
| **Snapshot / backup** | A snapshot lives in the same pool as its volume. A backup is an exported archive that can be stored elsewhere. |
| **Project** | A project groups instances, images, profiles and, when its features say so, custom volumes. A project can be **restricted**: it then limits which devices and pools a tenant may use and how much it may consume. |
| **Bucket** | Object storage in the S3 style, offered by some drivers. Apelora does not use buckets yet. |

```mermaid
flowchart LR
  subgraph CL["Incus cluster"]
    M1["Member 1"]
    M2["Member 2"]
    M3["Member 3"]
  end
  subgraph PR["Project: team-a (restricted)"]
    PROF["Profile<br/>root disk, NIC"]
    INST["Instance<br/>web-01"]
    CV["Custom volume<br/>data-db-01"]
  end
  POOL1["Pool: local<br/>driver: btrfs in the lab (zfs, lvm, dir possible)<br/>one copy per member"]
  POOL2["Pool: shared<br/>driver: lvmcluster on a SAN, or distributed storage<br/>visible to all members"]

  INST -- "root disk device" --> POOL1
  PROF -- "supplies defaults" --> INST
  INST -- "disk device: source=data-db-01" --> CV
  CV -- "lives in" --> POOL2
  M1 --- POOL1
  M2 --- POOL1
  M3 --- POOL1
  M1 --- POOL2
  M2 --- POOL2
  M3 --- POOL2
```

### 1.1 Local pools and shared pools (the part that decides HA)

![Where module data can live](../assets/diagrams/storage-options.svg)

A *local pool* keeps data on one server's own disks. A *shared pool* keeps data in a storage system that every server reaches over the network. This difference decides whether a module can survive the loss of its server.

| | Local pool (directory, btrfs, LVM, ZFS) | Shared pool (clustered LVM on a SAN; distributed storage such as Ceph RBD or CephFS) |
|---|---|---|
| Where data is | On **one member's** disks. In a cluster the pool exists on every member under the same name. Each member has its own storage behind that name. | In a storage system **outside** Incus. Every member reaches it over the network. |
| Move an instance to another member | The data must be **copied**: a planned stop, a copy, then a start. | The instance can start elsewhere **without copying data**. Live migration depends on the instance type and is never assumed. |
| Member fails | The data is **unavailable** until the member returns or a backup is restored. | The data stays reachable. Another member may start the instance, but only **after** fencing proves the old member cannot write. |
| Cost and complexity | Low, fast and simple. | A separate system to deploy, monitor and upgrade. |

A rule from the architecture: *a local pool across several members is not shared data.* Apelora says so in its plans. It never implies a failover that cannot happen.

There are two kinds of shared pool:

- **Clustered LVM on a SAN** (`lvmcluster`). Every member logs in to the same block device over iSCSI, Fibre Channel or NVMe over Fabrics. A lock manager coordinates the volume group. Volumes are thick, and shared custom volumes cannot be snapshotted.
- **Distributed storage.** A separate cluster of storage machines replicates the data.

The lab runs the first kind: the pool `shared` on an iSCSI LUN from the `apelora-san` VM ([test cluster](../development/TEST-CLUSTER.md)). Apelora puts `data-replicated` volumes there, and the root disks of their modules too. When a member fails, Apelora restarts those modules on another member once the failed member is fenced (slice B of [moving modules](../design/mobility-and-ha.md), [ADR 0013](../adr/0013-fencing-before-restart.md)).

*Fencing* means making sure a failed server can no longer write. On `lvmcluster`, Incus activates a container's file system exclusively, but it activates VM disks and block volumes as shared. The LV lock therefore does not stop a second writer of a VM disk. Only the failed host's dead sanlock lease rules that out.

## 2. Where Apelora fits: one authority per piece of state

| Concern | Authority |
|---|---|
| Pools, drivers, disks, replication, Ceph health | **Administrators and Incus.** Apelora reads and reports. It never configures a driver. |
| An application's volumes: what exists, how big, which class, who owns it, retention | **Apelora.** This is desired state in PostgreSQL. |
| Creating, attaching, snapshotting, resizing and deleting volumes | **Incus**, driven by Apelora's worker through the adapter. |
| Which member runs a stateful instance | **Incus** places it. **Apelora** constrains it: a local volume pins the instance to its member. |

Apelora never writes Incus's database. It never invents its own volume store or cluster filesystem.

## 3. Designers pick a class, not a pool

![Storage for modules, layer by layer](../assets/diagrams/storage-layers.svg)

A design must not contain pool names, driver names, hosts or addresses. This is the same rule as for hosts ([architecture](PLATFORM-ARCHITECTURE.md) §4). Instead:

- A **module class** declares the volumes it can use: name, mount path, default size, whether it is required, and a suggested class. A database class asks for `data`. A web server asks for none.
- A **volume class** is an Apelora policy that an administrator defines and maps to a pool. The designer chooses a class and a size.
- Administrators map each class to a pool. If no pool can satisfy a class, the plan says so and refuses. It never falls back silently to a weaker pool.

Today two classes exist, and each maps to a pool through a setting:

| Volume class | Meaning | Backing | Relocation | Deleted with the application? |
|---|---|---|---|---|
| `data-local` | Persistent, one writer. The default. | The pool in `APELORA_VOLUME_POOL`, on the instance's own member | Planned stop, copy, start | **No** (kept) |
| `data-replicated` | Persistent, one writer, survives the loss of a member | The shared pool in `APELORA_SHARED_POOL`. The module's root disk goes there too. | Moves without copying. Restarts elsewhere after fencing ([ADR 0013](../adr/0013-fencing-before-restart.md)). | **No** (kept) |

A module's volumes are either all `data-local` or all `data-replicated`. The schema and the API refuse a mix, because a `data-local` volume cannot follow the module to another server.

The design also foresees these classes, which do not exist yet:

| Volume class | Meaning | Typical backing | Relocation | Deleted with the application? |
|---|---|---|---|---|
| `scratch` | Disposable working space | Local pool, instance root | Recreated | Yes |
| `shared-read-only` | Many readers, such as assets or models | Filesystem on a shared pool | Not applicable | No |
| `backup-target` | Receives backups | Separate pool or external target | Not applicable | No |
| `secret` | Not a volume: a reference resolved from the secret store at start | Secret store | Not applicable | Not applicable |

```mermaid
flowchart TB
  subgraph D["Design (Studio) — provider-neutral"]
    A["Module: postgresql<br/>volume data · class data-replicated · 50 GiB"]
  end
  subgraph AP["Apelora control plane"]
    PL["Planner<br/>capacity, class → pool, anti-affinity,<br/>replica and volume rules"]
    DB[("PostgreSQL<br/>desired volumes, ownership, retention")]
    VP["Provider volume operations<br/>create · attach · detach · snapshot ·<br/>restore · grow · delete"]
    AD["incus-adapter"]
  end
  subgraph IN["Incus"]
    PO["Pool (admin-chosen)"]
    VO["Custom volume<br/>labelled user.apelora.*"]
    DV["disk device on the instance"]
  end
  A --> PL --> DB --> VP --> AD --> VO
  PO --> VO --> DV
```

In the code, the volume operations are methods of the adapter's `Provider`, as the network operations are. There is no separate volume trait. The mock provider holds volumes and can inject create and attach failures.

### 3.1 Rules

These rules come from the `storage-volumes` skill, restated for this design.

1. Removing a module from the canvas **never** deletes data. Deleting a volume is an explicit action, confirmed by typing its name. A kept volume shows as not in use (*orphaned*) until an owner decides.
2. A read-write **block** volume attaches to at most one instance. A design that gives several replicas the same exclusive volume is invalid. The validation error suggests one volume per replica or a shared filesystem class.
3. Resizing only grows a volume by default. Shrinking is not offered.
4. Snapshots are taken while the module is stopped, or with an application-aware hook, unless the backend guarantees consistency. Apelora records which one was achieved. **Snapshots are not backups.**
5. Every operation is idempotent and level-triggered, like all desired state: re-read Incus, then act.
6. Data is encrypted at rest where the backend supports it. Keys are referenced, never stored in designs or the database.
7. Only Apelora writes the ownership labels `user.apelora.application`, `user.apelora.module` and `user.apelora.volume`. Apelora never touches anything without them.

## 4. Deploying a module with a volume

A volume is part of the instance's specification (`apelora_domain::storage::VolumeMount`): a name, a size in MiB, `filesystem` or `block`, a class and a mount path. An instance has at most four volumes. Block volumes are for virtual machines only. Stateless modules cannot have volumes.

The control plane resolves the class to its pool. A caller can never name a pool. A design with `data-local` volumes is refused when `APELORA_VOLUME_POOL` is unset or Incus has no such pool. A design with `data-replicated` volumes is refused when `APELORA_SHARED_POOL` is unset, when Incus has no such pool, or when its driver is not shared by all servers.

Incus does not follow a member-local volume when it places an instance (see §10). So the worker creates things in the order below. When the module has volumes from before, the worker first looks up where they are (`deployment-worker/src/kept.rs`) and has Incus create the instance on that server. It creates nothing while that server cannot be reached, or when a recorded volume is gone, because the module would then start with an empty volume.

```mermaid
sequenceDiagram
  autonumber
  actor D as Designer / operator
  participant S as Studio
  participant API as Control plane
  participant W as Worker
  participant I as Incus

  D->>S: Set volume data = 50 GiB, class data-replicated
  S->>API: POST /applications/shop/plan
  API->>API: Resolve class to pool, check capacity and rules
  API-->>S: Plan: create instance, create volume, attach (or refusal with reason)
  D->>S: Deploy
  S->>API: POST /applications/shop/deployments
  API->>API: Save revision, desired volumes, queue jobs, audit
  W->>I: Create the instance stopped, with its root disk (Incus places it)
  W->>I: Create the custom volume on that member (project, pool, size, labels)
  W->>I: Add the disk device for the volume, then start
  W->>I: Readiness check
  W-->>API: Record result
  S->>API: GET status (volume state, instance state)
```

- Each volume is named `<instance>-<volume>` in Incus, carries Apelora's ownership labels and is attached as the disk device `vol-<volume>`. For example, `shop-db-data`.
- A volume that already exists without Apelora's labels, or that belongs to another application, is refused. Apelora never adopts a volume.
- The worker records each volume as soon as it exists (the `volumes` table, migration 0012). An application with recorded volumes cannot be deleted from the database.
- Deleting the instance keeps the volume, and the next instance of that name is created next to it. The Incus project must allow it (`restricted.cluster.target=allow`).

## 5. Snapshots, backups and restore

### 5.1 Snapshots

A snapshot is named after the time it was taken: `snap-YYYYMMDD-HHMMSS`. A snapshot taken while an instance runs is only crash-consistent, and the response says whether it was `crash-consistent` or taken `stopped`. Restoring a snapshot needs its name typed again, and every instance using the volume must be stopped.

A restricted project allows snapshots only when an administrator sets `restricted.snapshots=allow`. Apelora reports a project without it as such.

### 5.2 Backups and schedules

A backup is a copy of the volume, made through a short-lived snapshot, in the backup pool (`APELORA_BACKUP_POOL`) on another member where there is one. Backups are independent of the pool they protect.

- **On request.** *Back up now* queues a `volume.backup` job. Its audit row is written with the job.
- **On a schedule.** Each volume can have a snapshot schedule and a backup schedule, from every 15 minutes to once a week, each keeping 1 to 50 copies. A backup schedule needs a backup pool. A new or changed schedule first runs at the worker's next pass, within a minute.
- **Pruning.** Scheduled snapshots and backups are pruned to what their schedule keeps. Manual snapshots are never pruned. A backup made on request is kept until someone deletes it.
- **Deleting a backup** needs its name typed again. It leaves the volume as it is. A record of a copy that Incus no longer has can be cleared too.

### 5.3 Restoring from a backup

A restore replaces the volume's data with a backup. It starts with a dry run (`apelora_domain::storage::plan_restore`). The dry run shows the volume, the backup and when it was taken, the volume's snapshots that will be deleted, the instances using the volume and which of them run, where the safety backup goes, what blocks the restore, and the steps.

A volume that is gone, by itself or because its server left the cluster, is made again instead (`recreates` in the plan): on its own server, or on an online one that does not hold the backup. The job copies the backup to a new volume, grows it to the recorded size and records where it is. The restore stays blocked while the server is in the cluster but does not answer, because it may come back with the volume.

To restore, the person types the volume's name. The control plane runs the same check again, then queues a `volume.restore` job and its audit row in one transaction. The job is in `deployment-worker/src/storage.rs`. It re-reads Incus before each change:

```mermaid
flowchart TB
  A["Check: no instance using the volume runs,<br/>the volume and the backup exist"] -- "fails" --> X["Refused, nothing changed"]
  A -- "passes" --> B["Safety backup of the current data<br/>into the backup pool, recorded with the job"]
  B --> C["Safe point:<br/>a cancellation stops here and keeps the safety backup"]
  C --> D["Check again"]
  D -- "fails" --> X
  D -- "passes" --> E["Refresh copy of the backup over the volume<br/>one Incus operation, no safe point inside"]
  E --> F["Instances stay stopped.<br/>The person starts them after checking the data."]
```

- The safety backup is recorded with the job (`volume_backups.before_restore`, migration 0024). A retried attempt finds it instead of taking another. The safety backup can be declined (`safetyBackup=false`).
- A copy that fails part-way is repeated whole by the next attempt. The safety backup holds what was there before.
- During a refresh, Incus deletes the volume's own snapshots. Incus would also accept a refresh under a running instance. Apelora refuses that before it asks Incus.
- A failed restore is not retried as it is. The person reads the dry run and types the name again.
- The worker audits the result as `application.volume.restored`.

The step-by-step procedure is in the [volumes runbook](../runbooks/volumes.md#restore-a-volume-from-a-backup).

### 5.4 Exports out of the cluster

An export takes a backup copy out of the cluster, encrypted, to the organisation's storage ([ADR 0028](../adr/0028-volume-exports-leave-the-cluster-encrypted.md)). It goes to one place: a mounted directory (`APELORA_EXPORT_DIR`), or an S3-compatible object store with write-once retention (`APELORA_EXPORT_STORE_URL`, amendment 1 of the ADR).

- **Export.** A `volume.export` job has Incus write an archive of the backup copy (custom volume backup, `volume_only`, gzip, expiring after 24 hours), downloads it and pipes it through `age --encrypt -R` to the public recipients in `APELORA_EXPORT_AGE_RECIPIENTS`. The private key never reaches Apelora. The file is written as `<application>/<volume>/<backup>.<id>.tar.gz.age` under a temporary name, synced and renamed, with a `.sha256` file and a `.json` manifest beside it. The archive in Incus is deleted whatever happened. The worker writes only into a directory that holds `.apelora-export-target`, so an unmounted share is never filled.
- **Record.** Each export is a row in `volume_exports` (migration 0043): the backup, its time, the archive's size and SHA-256 before encryption, the encrypted file's size and SHA-256, the recipients, and whether a schedule made it. `APELORA_EXPORT_SCHEDULED=1` exports every scheduled backup. `APELORA_EXPORT_KEEP` deletes the oldest exports of a volume beyond that number, and only files Apelora recorded; the row stays, with `pruned_at`.
- **Import.** Someone with the private key decrypts an export and puts the archive in the worker's `APELORA_IMPORT_DIR`. A `volume.import` job (the file name typed, an approval where a policy asks) takes only a regular file whose size and SHA-256 match the record, because age does not say who encrypted a file. Incus imports it as a new volume in the backup pool on another member. It is recorded as a backup of the volume (`volume_backups.imported_from`, with the original backup's time), and the staged file is deleted. The restore in §5.3 then brings it into the volume.
- **Object store.** The bucket must have object lock on: the worker checks at start (and refuses to start if it is off) and before each export. The worker signs its requests itself (signature version 4) and sends them through the shared outbound TLS client, so a store whose certificate comes from the organisation's own authority is trusted through `APELORA_CA_BUNDLE`, and a refused certificate names that setting or the host it does not cover (ADR 0028 amendment 2); Incus never sees the store. The encrypted stream goes up in parts of at least 16 MiB, each with its SHA-256; the object, its `.sha256` and its `.json` are retained in compliance mode until *now + `APELORA_EXPORT_RETAIN_DAYS`*. Before it records the export, the worker reads the object's size and SHA-256 (the store's checksum of the part checksums) and its retention back. The record adds the bucket, the object's version and the retention date (migration 0044). The access key and secret are read from files for each export and never logged. Apelora deletes nothing in the bucket; the bucket's lifecycle rules remove exports after their retention and abandoned uploads. A restore downloads the recorded version and continues as for a directory.
- **Incus project.** Incus backups need `restricted.backups=allow` in a restricted project. Projects Apelora creates have it; an adopted project without it is reported.

The steps are in the [volumes runbook](../runbooks/volumes.md#export-backups-to-your-organisations-storage).

## 6. Moving modules and surviving failures

| Workload | Volume | Evacuation or failure |
|---|---|---|
| Stateless replicas | none | Replace, then retire. There is no data to move. |
| Stateful single instance | `data-local` | **Blocked** for automatic recovery. Planned maintenance offers *stop, copy, start*, with the size and an estimated interruption. A member failure waits for the member or a restore. |
| Stateful single instance | `data-replicated` | Restarts on another member **only after** the failed member is fenced, by a dead storage lease or a person's confirmation. Only Apelora's own instances are restarted ([ADR 0013](../adr/0013-fencing-before-restart.md)). |
| Replicated database | One volume per replica | An application-specific failover adapter. Apelora does not guess. |

- **Planned moves.** Moving an instance (`instance.move`) with `data-local` volumes stops it, copies its volumes to the new member, and deletes the old copies once it runs there. A module on the shared pool moves without copying.
- **Evacuation.** Incus stops an instance with a member-local volume in place and starts it again when the member is restored. Evacuating a member with `data-local` volumes therefore means downtime, never a move. The evacuation dry run lists every volume that blocks a move and why. It never reports "no downtime" for stateful workloads.
- **Failures.** A VM whose disks are all on the shared pool follows the same restart plan as a container. The timings of the failover drills are in the [member-failure runbook](../runbooks/member-failure.md#modules-on-shared-storage).

How a module's volumes fit the rest of the chain, from application to instance, is in [platform architecture §4.1](PLATFORM-ARCHITECTURE.md#41-from-an-application-to-running-instances).

## 7. Security

- Volumes are created in the **application's project**, with project limits on disk and volume counts. Tenants cannot reach other projects' volumes.
- Restricted projects allow only managed disk devices, the ones Apelora creates. Tenants get no host path mounts and no raw device passthrough.
- Pool configuration and driver credentials, such as Ceph keys, are for administrators only. They live in the backend's secret store, never in the browser, designs, logs or the repository.
- Storage actions need permissions and are audited. Actions on one volume need the application's permissions: `application.view` to read, `application.operate` to snapshot, back up and restore, `volume.export` to export a backup out of the cluster and `volume.import` to import an export, `application.deploy` to grow and set schedules, `application.delete` to delete. Storage overviews need `cluster.view`. The permission for pools and volume classes is `storage.manage`, held by Fabric Administrator. No route uses it yet, because pools are set by settings (see [roles](ACCESS-AND-ROLES.md)).
- Backup copies are independent of the pool they protect.
- Exports are encrypted to the organisation's public keys before they are written. Apelora holds no key that opens them. An import is checked against the checksum Apelora recorded, so a file someone else encrypted to the same keys is refused.

## 8. Failure handling

| Failure | Behaviour |
|---|---|
| Pool full or class unavailable | The plan refuses with the reason. Nothing changes. |
| Create succeeds but attach fails | The volume stays available. The job retries. The application is reported as not ready. |
| Worker crashes between steps | The next worker re-reads Incus (labels, devices) and continues. A generation number stops a stale worker. |
| Member with a `data-local` volume fails | The application is reported unavailable. There is no automatic recovery. The runbook offers a restore from backup. |
| Shared storage unreachable | Instances may stall. Health shows storage as a separate detector. Nothing restarts automatically in a way that could create two writers. |
| Someone resizes or deletes a volume in Incus directly | Detected as drift on the next reconcile. It is reported, and destructive differences are not silently "fixed". |

## 9. In the Studio and the Console

**Studio.** The module's Properties window has a *Volumes* section: add, rename, mount path, size in GiB, remove. Every change is checked against the schema before it is kept, and stateless classes are refused. *Where the data lives* chooses the server's own disks or the shared pool, for all of the module's volumes or none. Only the shared class is written to the file and the plan. The Studio offers filesystem volumes only. The API also accepts block volumes for virtual machines. The deploy review lists what each module creates and keeps.

In the model (`@apelora/assembly-model`), `VolumeSchema` holds a name, a size in MiB and a mount path. Names and paths are unique, with at most four volumes. A class gives defaults in `runtime.volumes`, and a module can set its own `volumes`. When a module has none, the class's apply. `instanceRequestFor` sends them as `spec.volumes` and refuses them for stateless classes.

**Fabric Console.** The *Storage* page shows:

- each pool's use per server;
- application volumes, with their schedules and backups;
- restore from a backup;
- volumes no application uses.

Applications → Show details lists an application's volumes with their live state, and *Grow…* and delete there. Destructive actions need the typed name.

The design also plans a Console view of volume classes and their pool mapping, for administrators. It is not built: pools come from the settings in §12.

## 10. What Incus does that Apelora relies on

Statements about Incus elsewhere on this page come from its documentation. The behaviour below was checked on the lab, through the restricted deploy identity, and shapes how Apelora works.

| Check | Result |
|---|---|
| Create a filesystem custom volume in the restricted project | Works with `features.storage.volumes=true`. It lands on the member that received the request unless `target` is given. The restricted identity **may** target volumes. It may not target instances. |
| Size quota | Enforced: a 1 GiB volume stopped a write at 1.0 GiB. `df` inside shows the pool, not the quota. |
| Attach at creation | Works when the instance runs on the volume's member. |
| Placement and a member-local volume | **Incus does not follow the volume.** An instance that referenced a volume on another member failed (`Storage volume not found`). The working order: create the instance stopped (Incus places it), create the volume on that member, add the disk device, start. |
| Host-path disk in the restricted project | Refused (`Attaching disks not backed by a pool is forbidden`). |
| Grow while attached and running | Works (512 MiB → 1 GiB). |
| Shrink | **Accepted by Incus** (1 GiB → 256 MiB). Apelora must enforce grow-only itself. |
| Snapshot | Refused in a restricted project unless an administrator sets `restricted.snapshots=allow` (`doesn't allow for snapshot creation`). With it, the restricted identity snapshots a volume, also while it is attached and running. Such a snapshot is only crash-consistent. The test cluster scripts set it. |
| Restore | Refused while the instance runs (`Cannot restore custom volume used by running instances`). After a stop, a `PUT` with `restore` brought back the snapshot's data, checked with a marker file. |
| Attach to a VM | A `block` volume appears as a second disk (`sdb`). A `filesystem` volume added to a running VM is mounted over virtiofs. |
| Instance deleted | The volume stays, with `used_by` empty. Data outlives the instance, so Apelora must track and delete volumes itself. |
| Delete | Deletes the volume together with its snapshots, in one call. |
| Evacuation | Incus **stops** an instance with a member-local volume in place. It does not move it. It starts it again when the member is restored. |
| `used_by` | Lists the instances the volume is attached to. |
| Refresh copy over a volume | Incus deletes the volume's own snapshots, and would accept the copy under a running instance. |

What follows for Apelora:

- Create in this order: the instance stopped, then the volume on its member, then the disk device, then start.
- Grow-only and deletion are Apelora's rules, not Incus's.
- A project needs `restricted.snapshots=allow` before snapshots are offered.
- Evacuating a member with `data-local` volumes means downtime, never a move.

## 11. API reference

Every change is audited.

| Operation | Endpoint | Permission | Audit action |
|---|---|---|---|
| List an application's volumes with their live state (attached, kept, missing) | `GET /api/v1/applications/{name}/volumes` | `application.view` | — |
| Grow a volume (`sizeMib`), also while it runs; a smaller size is refused before Incus is asked | `PATCH …/volumes/{volume}` | `application.deploy` | `application.volume.grow` |
| Delete a volume and its snapshots, name typed; refused while an instance uses it | `DELETE …/volumes/{volume}` | `application.delete`, approval where the policy asks | `application.volume.delete` |
| List snapshots, oldest first | `GET …/volumes/{volume}/snapshots` | `application.view` | — |
| Take a snapshot | `POST …/volumes/{volume}/snapshots` | `application.operate` | yes |
| Restore a snapshot, name typed; refused while an instance using the volume runs | `POST …/snapshots/{snapshot}/restore` | `application.operate`, approval where the policy asks | yes |
| Delete a snapshot | `DELETE …/snapshots/{snapshot}` | `application.delete` | yes |
| List backups, oldest first, whether each still exists in Incus, and the schedules | `GET …/volumes/{volume}/backups` | `application.view` | — |
| Back up now (queues `volume.backup`) | `POST …/volumes/{volume}/backups` | `application.operate` | `application.volume.backup.requested` |
| Delete a backup, name typed; the volume is unchanged | `DELETE …/backups/{backup}` | `application.delete`, approval where a policy asks | yes |
| Set or clear the snapshot and backup schedules | `PUT …/volumes/{volume}/schedules` | `application.deploy` | `application.volume.schedules`, in the change's transaction |
| Dry run of a restore from a backup | `GET …/backups/{backup}/restoration` | `application.view` | — |
| Restore from a backup (queues `volume.restore`) | `POST …/backups/{backup}/restore` | `application.operate`, approval where a policy asks | `application.volume.restore.requested`, then `application.volume.restored` by the worker |
| List a volume's exports, oldest first, and whether exports are configured | `GET …/volumes/{volume}/exports` | `application.view` | — |
| Export a backup, encrypted (queues `volume.export`) | `POST …/backups/{backup}/export` | `volume.export`, approval where a policy names it | `application.volume.export.requested`, then `application.volume.exported` (and `application.volume.export.pruned`) by the worker |
| Import an export as a new backup, file name typed (queues `volume.import`) | `POST …/volumes/{volume}/exports/{export}/import` | `volume.import`, approval where a policy names it | `application.volume.import.requested`, then `application.volume.imported` by the worker |
| Pools: each pool's use per member, read from the members' state; a shared pool counted once; what Apelora uses it for | `GET /api/v1/storage/pools` | `cluster.view` | — |
| Every recorded volume the caller may see, with what Incus reports, its schedules and its number of backups | `GET /api/v1/storage/volumes` | `application.view` on each application | — |
| Orphans: custom volumes in Apelora's projects that no volume or backup record refers to, with their size and why they are listed | `GET /api/v1/storage/orphans` | `cluster.view` | — |

`…` stands for `/api/v1/applications/{name}`, and `…/snapshots/` and `…/backups/` sit under `…/volumes/{volume}`.

The storage overviews read one custom-volume list per project and pool, not one call per volume. Orphans are looked for in the deploy projects and in every environment's project. That list is read-only: deleting an orphan is a decision for a person.

## 12. Settings and limits

| Setting or limit | Value |
|---|---|
| `APELORA_VOLUME_POOL` | Pool behind the `data-local` class. The control plane resolves the class to it. |
| `APELORA_SHARED_POOL` | Shared pool behind the `data-replicated` class, read by the control plane. The module's root disk goes there too. |
| `APELORA_BACKUP_POOL` | Pool that backups are copied into. Read by the control plane and the worker. |
| `APELORA_EXPORT_DIR`, `APELORA_EXPORT_AGE_RECIPIENTS` | Where exports are written, and the public age keys they are encrypted to. Without them, exports are off. |
| `APELORA_EXPORT_KEEP`, `APELORA_EXPORT_SCHEDULED` | Exports kept per volume (0: all); export every scheduled backup. |
| `APELORA_IMPORT_DIR` | The worker's directory of decrypted exports to import. |
| Export names | `<application>/<volume>/<backup>.<first 8 hex digits of the export id>.tar.gz.age`; an imported backup `<volume>-im-YYYYMMDDHHMMSS` |
| Volumes per instance | At most four |
| Volume kinds | `filesystem`, or `block` for virtual machines only |
| Schedules | Every 15 minutes to once a week, keep 1 to 50 |
| Names | Volume `<instance>-<volume>`, disk device `vol-<volume>`, snapshot `snap-YYYYMMDD-HHMMSS` |
| Root disks | From the project's default profile, on the member's `local` pool (btrfs in the lab) |

All settings are listed in [settings](SETTINGS.md).

## 13. Target data model and lifecycle (a proposal)

The model below is a proposal for when volume classes become administrator-defined policies. Today volumes are recorded in the `volumes` and `volume_backups` tables and classes map to pools through the settings above.

```mermaid
erDiagram
  APPLICATION ||--o{ REVISION : has
  APPLICATION ||--o{ VOLUME : owns
  REVISION ||--o{ VOLUME_SPEC : declares
  VOLUME_CLASS ||--o{ VOLUME : "defines policy of"
  VOLUME_CLASS }o--|| POOL_MAPPING : "resolves to"
  VOLUME ||--o{ SNAPSHOT : has
  VOLUME ||--o| ATTACHMENT : "attached by"
  MODULE_INSTANCE ||--o{ ATTACHMENT : uses

  VOLUME {
    string id
    string application
    string project
    string module_id
    string name
    string class
    int size_gib
    string pool "resolved, never in the design"
    string state "requested|creating|available|attached|retained|deleting|error"
    string retention "delete-with-app|retain"
    int generation "fences stale workers"
  }
  VOLUME_CLASS {
    string name
    string kind "scratch|data-local|data-replicated|shared-read-only|backup-target"
    int rpo_minutes
    int rto_minutes
    string snapshot_schedule
    string snapshot_expiry
  }
```

Each class would carry its ownership rules, a relocation policy and recovery targets: the *RPO*, how much recent data may be lost, and the *RTO*, how long recovery may take.

```mermaid
stateDiagram-v2
  [*] --> Requested : plan approved
  Requested --> Creating : worker claims job
  Creating --> Available : volume exists in the pool
  Creating --> Error : pool full / class unavailable
  Available --> Attached : disk device added
  Attached --> Available : stop and detach
  Attached --> Attached : grow (online if supported)
  Available --> Retained : application removed, retention = retain
  Retained --> Available : application redeployed
  Available --> Deleting : explicit delete, typed name
  Retained --> Deleting : explicit delete, typed name
  Deleting --> [*]
  Error --> Requested : operator fixes cause, retries
```

## Status

Built: the two volume classes on their pools, volume records, grow, delete, snapshots, scheduled snapshots and backups, deleting a backup, restore from a backup, moves with volumes, and restart of `data-replicated` modules on another member after fencing. The Studio's *Where the data lives* choice and the Console's Storage page are built.

Not built: volume classes defined by administrators and mapped to pools in the Console, the classes `scratch`, `shared-read-only`, `backup-target` and `secret`, the data model in §13, and fencing specific to Ceph.

Evidence: the Incus behaviour in §10 was checked on the four-member lab with Incus 7.0.1 (btrfs pool `local`). Volumes, grow, snapshots, backup copies, restore jobs and shared-pool moves were tested against real Incus on that lab, and the real Incus tests passed again on Incus 7.5.1 and 7.7. Deleting a backup, the restore dry run, the typed name and the Console's restore dialog were tested only against the mock provider and a stubbed browser. The Studio's choice of class was tested against a stubbed control plane. Details, dates and what remains untested are in [current state](current-state.md).

## Related

- [Platform architecture](PLATFORM-ARCHITECTURE.md) §8 and [ADR 0001](../adr/0001-incus-first.md)
- [Moving modules](../design/mobility-and-ha.md) and [ADR 0013](../adr/0013-fencing-before-restart.md)
- Runbooks: [volumes](../runbooks/volumes.md), [a storage problem](../runbooks/storage-incident.md), [a server fails](../runbooks/member-failure.md)
- Skills `storage-recovery` and `storage-volumes`
