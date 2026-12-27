# Storage pools

Step 3 of 5. Instances' root disks and Apelora's volumes live in Incus **storage pools**. This page explains the local pool every server got when you [formed the cluster](form-the-cluster.md), adds an optional pool for backups, and sets up an optional **shared pool** on a SAN, so that a module with data can restart on another server when its server fails.

Apelora asks Incus to create, grow, snapshot, copy and delete volumes in the pools it is told to use. It does not set up storage drivers or disks: you do, on this page.

## Which pools you need

| Pool | Needed | Driver | Apelora setting | What goes in it |
|---|---|---|---|---|
| `local` | Yes, on every server | `btrfs` (recommended) or `zfs`, on a disk of its own | `APELORA_VOLUME_POOL=local` | Root disks of instances, and volumes of the `data-local` class (they stay on the server their module runs on). |
| `backup` | Optional | `dir` or any local driver, ideally on another disk | `APELORA_BACKUP_POOL=backup` | Copies of volumes that scheduled backups make. |
| `shared` | Optional | `lvmcluster` on a SAN | `APELORA_SHARED_POOL=shared` | Root disks and `data-replicated` volumes of modules that should restart on another server after their server fails. |

## 1. The local pool

**Use btrfs on a dedicated disk.** Reasons:

- It is what the lab runs, so every Apelora feature that touches volumes (quotas, growing, snapshots, copies between servers, backups) has been tried on it.
- Its tools (`btrfs-progs`) and its kernel support are part of Debian; nothing extra to build.
- It makes instant copies and snapshots, which Apelora uses for images, backups and moves.

**ZFS** is the other good choice: Incus's documentation names ZFS and btrfs as the two best drivers, and ZFS as the more reliable of the two. On Debian, ZFS is in the `contrib` section and its kernel module is built on each server (`zfs-dkms`) every time the kernel changes. Apelora has not been tried on a ZFS pool. If you choose it, use `driver: zfs` in the preseed in [form the cluster](form-the-cluster.md#1-set-up-the-first-member) instead of `btrfs`.

Do not use `dir` for instances: it copies whole file systems where the others take a snapshot. A file-backed pool (no disk, a `size` instead) is fine for a trial only.

The pool was created when the cluster was formed. **Check** it:

```sh
incus storage list
incus storage info local --target srv2
```

Good: `local` with driver `btrfs` and state `CREATED`; the second command shows that member's `total space` and `space used` (it is the size of that member's disk).

## 2. A pool for backups (optional)

Scheduled backups copy volumes into another pool. Create it on every member, then once for the cluster, the same way the lab does:

```sh
for m in $(incus cluster list -f csv -c n); do incus storage create backup dir --target "$m"; done
incus storage create backup dir
incus storage list
```

Good: `backup`, driver `dir`, state `CREATED`. A `dir` pool lives in `/var/lib/incus/storage-pools/backup` on each member. To keep backups off the instances' disk, give it its own disk with `source=/srv/incus-backup` (a mounted directory) on each `--target` line. Better still, send copies to another server or site: [volumes](../runbooks/volumes.md).

## 3. A shared pool on a SAN (optional)

A **shared** pool is one LVM volume group on a disk that every member sees, for example a LUN on a storage array reached over iSCSI, Fibre Channel or NVMe over Fabrics. Incus's `lvmcluster` driver uses LVM's lock daemon (`lvmlockd`) with `sanlock`, so that only one member at a time writes to a logical volume. With it, Apelora can restart a module with data on another member after its member has failed and been fenced ([member failure](../runbooks/member-failure.md#modules-on-shared-storage)).

**When to use it:** for modules with data that must come back on their own when a server fails. Without it, such a module waits for its server.

What you need:

- one LUN (one disk) that every member can reach, on its own storage network if you can ([servers and network](servers-and-network.md#three-or-more));
- the SAN's address and the LUN's name (for iSCSI, the target's IQN, such as `iqn.2026-10.org.example:apelora-shared`);
- a unique number per member for `sanlock` (its `host_id`, 1 to 2000).

The lab's SAN is a virtual machine exporting one iSCSI LUN **without authentication**. Use your array's authentication (CHAP for iSCSI) and its documentation for that part. *iSCSI authentication, Fibre Channel and NVMe over Fabrics have not been tried with Apelora.*

```sh
SAN_IP=10.0.40.10                                    # the iSCSI portal
IQN=iqn.2026-10.org.example:apelora-shared           # the target's name, from the SAN
VG=apelora-shared                                    # the volume group's name
DEVICE=/dev/disk/by-path/ip-$SAN_IP:3260-iscsi-$IQN-lun-0
```

### 3.1 On every member

Use a different `HOST_ID` on each: 1 on `srv1`, 2 on `srv2`, and so on.

1. Install the initiator, the LVM lock daemon and `sanlock`, and give `sanlock` a watchdog. Servers usually have a hardware watchdog (check `ls /dev/watchdog*`); the lab's virtual machines have none, so they load the software one:

   ```sh
   HOST_ID=1
   apt-get install -y open-iscsi lvm2-lockd sanlock
   ls /dev/watchdog* 2>/dev/null || { modprobe softdog; echo softdog >/etc/modules-load.d/softdog.conf; }
   ```

2. Log in to the target, now and at every boot:

   ```sh
   systemctl enable --now iscsid
   iscsiadm -m discovery -t sendtargets -p "$SAN_IP:3260"
   iscsiadm -m node -T "$IQN" -p "$SAN_IP:3260" --op update -n node.startup -v automatic
   iscsiadm -m node -T "$IQN" -p "$SAN_IP:3260" --login
   udevadm settle; ls -l "$DEVICE"
   ```

   Good: the discovery lists your target, the login says `successful`, and the device exists.

3. Turn on LVM's lock daemon with this member's number (keep a copy of the original file), and start the daemons:

   ```sh
   cp -n /etc/lvm/lvmlocal.conf /etc/lvm/lvmlocal.conf.orig
   printf 'global {\n\tuse_lvmlockd = 1\n}\nlocal {\n\thost_id = %s\n}\n' "$HOST_ID" >/etc/lvm/lvmlocal.conf
   systemctl enable --now wdmd sanlock lvmlockd
   ```

### 3.2 On one member: the volume group

```sh
vgcreate --shared "$VG" "$DEVICE"
```

Good: `Volume group "apelora-shared" successfully created`.

### 3.3 On every member: start its locks

```sh
vgchange --lockstart "$VG"
vgs -o vg_name,vg_lock_type,vg_size,vg_free
```

Good, on the lab:

```text
  VG             LockType VSize  VFree
  apelora-shared sanlock  19.99g 19.74g
```

### 3.4 The Incus pool

On any member: define the pool on every member, then create it for the cluster:

```sh
for m in $(incus cluster list -f csv -c n); do incus storage create shared lvmcluster source="$VG" --target "$m"; done
incus storage create shared lvmcluster
incus storage list
```

Good: `shared`, driver `lvmcluster`, state `CREATED`, and `incus storage show shared` lists every member under `locations`.

Thin provisioning is not available on clustered LVM, so every volume takes its full size up front. Snapshots of shared custom volumes and of raw block volumes are not supported by the driver.

### 3.5 On every member: keep the lease

Each member holds a **lease** on the volume group and renews it all the time. A member that cannot reach the storage for about 80 s gives its lease up. If an instance on it was using the shared pool, the watchdog restarts the member. If none was, the member keeps running **without a lease**, and instances on the shared pool then fail to start there.

LVM does not take the lease again by itself. A small timer does, once a minute. It is in the release's install files (`apelora-install-files-<version>.tar.gz`). It only acts when no volume of the group is active on the member and the storage can be read.

On every member, as root, in the unpacked archive:

```sh
install -d /opt/apelora/ops
install -m 0755 scripts/ops/storage-lease.sh /opt/apelora/ops/
install -m 0644 infra/systemd/apelora-storage-lease.service infra/systemd/apelora-storage-lease.timer /etc/systemd/system/
systemctl daemon-reload
systemctl enable --now apelora-storage-lease.timer
/opt/apelora/ops/storage-lease.sh --dry-run; echo "exit $?"
```

Good: `exit 0` and no other output, which means the member holds its lease.

Before you stop the locks on purpose (`vgchange --lockstop`), stop the timer: `systemctl stop apelora-storage-lease.timer`.

**After a reboot**, a member must log in to the SAN before Incus can use the pool. If the SAN came up after the members, log in again (step 3.1.2). The timer then starts the locks.

### A server that lost its lease

To see whether a member holds its lease, run this on it as root:

```sh
sanlock client status
```

A line that starts with `s lvm_<volume group>:` is the lease. Without that line, take it back by hand:

1. Check that the storage answers: `pvs` lists the shared disk without errors.
2. Check that nothing on this member uses the group. This must print only the group's `lvmlock` volume:

   ```sh
   dmsetup ls | grep "^${VG//-/--}-"
   ```

   If it lists more, shut down the instances that use those volumes, or restart the member. Do not go on.
3. Drop the lost lease, then take a new one:

   ```sh
   lvmlockctl --drop "$VG"
   vgchange --lockstart "$VG"
   sanlock client status
   ```

`vgchange --lockstart` alone is not enough after a lost lease: it reports no error and changes nothing.

## Check that it works

```sh
incus storage list
```

Good, on the lab (with all three pools):

```text
┌────────┬────────────┬─────────────┬─────────┬─────────┐
│  NAME  │   DRIVER   │ DESCRIPTION │ USED BY │  STATE  │
├────────┼────────────┼─────────────┼─────────┼─────────┤
│ backup │ dir        │             │ 0       │ CREATED │
├────────┼────────────┼─────────────┼─────────┼─────────┤
│ local  │ btrfs      │             │ 71      │ CREATED │
├────────┼────────────┼─────────────┼─────────┼─────────┤
│ shared │ lvmcluster │             │ 0       │ CREATED │
└────────┴────────────┴─────────────┴─────────┴─────────┘
```

Write down the pool names: they become `APELORA_VOLUME_POOL`, `APELORA_BACKUP_POOL` and `APELORA_SHARED_POOL` when you [install Apelora](installing-apelora.md). The design behind the volume classes is in [storage](../architecture/STORAGE.md).

Next: [application networks with OVN](ovn-networking.md).

## Before you rely on it

- The lab runs all three pools: `local` is btrfs on a 20 GiB file per member, not on a disk; `backup` is `dir`; `shared` is `lvmcluster` with `sanlock` on the lab SAN's iSCSI LUN, made with these steps, and a module's root disk and volume on it moved to another member in 2.5 s without copying.
- The timer of step 3.5 was tried on the lab with a storage network cut for 100 s: the member had its lease again about a minute after the storage was back, without a restart.
- Steps 1 and 2 were also run as written on a fresh two-server trial whose `local` pool is btrfs on a second, empty virtual disk per server.
- Not tried: ZFS, btrfs on a physical disk, a hardware watchdog, iSCSI with authentication, Fibre Channel and NVMe over Fabrics, and a storage array other than the lab's virtual one.
