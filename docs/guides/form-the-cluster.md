# Form the Incus cluster

Step 2 of 5. This page turns the servers from [install Incus](install-incus.md) into one Incus cluster: you set up the first member, then join every other server to it with a single-use token. At the end, `incus cluster list` on any server shows every server online, three of them holding the cluster database.

Before you start, every server has Incus installed and **not initialised** ([install Incus, step 4](install-incus.md#4-install-incus)), a static address, synchronised time, and an empty disk for its pool. The variables are explained in [values used on these pages](install-incus.md#values-used-on-these-pages).

## 1. Set up the first member

Run this on the first server only (in the examples, `srv1`).

```sh
MEMBER=srv1
SERVER_IP=10.0.10.11
POOL_DISK=/dev/disk/by-id/nvme-SAMSUNG_MZ7L3960_S6ABC123
```

`POOL_DISK` is the disk you chose in [install Incus, step 3.5](install-incus.md#35-the-disk-for-the-storage-pool): a `/dev/disk/by-id/` name, or a `/dev/disk/by-path/` name for a virtual disk without a serial number.

Write the answers to `incus admin init` as a preseed and apply it:

```sh
incus admin init --preseed <<EOF
config:
  core.https_address: "$SERVER_IP:8443"
  cluster.https_address: "$SERVER_IP:8443"
cluster:
  server_name: $MEMBER
  enabled: true
storage_pools:
  - name: local
    driver: btrfs
    config:
      source: $POOL_DISK
profiles:
  - name: default
    devices:
      root:
        type: disk
        path: /
        pool: local
EOF
```

It prints nothing when it succeeds. What each line does:

| Field | Value | Meaning |
|---|---|---|
| `core.https_address` | `10.0.10.11:8443` | Where Incus answers its REST API: other members, Apelora and the `incus` client connect here. |
| `cluster.https_address` | `10.0.10.11:8443` | Where the members talk to each other. It must be a **specific** address, never the wildcard `[::]` or `0.0.0.0`: Incus refuses a wildcard address for a cluster. It may equal `core.https_address`. |
| `cluster.server_name` | `srv1` | This member's name in the cluster. Apelora and the Fabric Console show it. |
| `cluster.enabled` | `true` | Create a new cluster with this server as its first member. |
| `storage_pools` | `local`, `btrfs`, on `POOL_DISK` | The pool every member gets. Every member uses the same pool name, each on its own disk. `local` is the name Apelora's settings use in the examples. [Storage pools](incus-storage.md) explains the choice of driver. |
| `profiles` | `default` with a `root` disk on `local` | New instances in the `default` project get their root disk from this pool. Without it, `incus launch` in the `default` project fails with "No root device could be found". |

For a trial without a spare disk, delete the `source:` line and put `size: 20GiB` in its place: Incus then makes a 20 GiB file to hold the pool. This is what the lab does; it is slower, and not for production.

You can also answer the same questions interactively with `incus admin init`: say yes to clustering, give the address, say you are not joining an existing cluster, and create the pool as above.

**Check:**

```sh
incus cluster list
```

Good: one row, `srv1`, URL `https://10.0.10.11:8443`, state `ONLINE`, roles `database-leader` and `database`, message `Fully operational`.

## 2. Make join tokens short-lived

A join token lets a server join the cluster. Tokens are single-use and expire after three hours by default. Make that 30 minutes, as the lab does:

```sh
incus config set cluster.join_token_expiry=30M
incus config get cluster.join_token_expiry
```

Good: `30M`.

## 3. Join every other server

Repeat this for each server, one at a time. A server must be freshly installed: **joining deletes what is on it**.

1. **On the first member**, create a token for the new server's name:

   ```sh
   incus cluster add srv2
   ```

   It prints `Member srv2 join token:` and a long string. Copy the string. It is valid once, for 30 minutes, and only for that name.

2. **On the new server**, set its values and paste the token when asked. The token is read without being shown, and never written to a file or to the command line:

   ```sh
   NEW_MEMBER=srv2
   SERVER_IP=10.0.10.12
   POOL_DISK=/dev/disk/by-id/nvme-SAMSUNG_MZ7L3960_S6ABC456
   read -rs -p 'Join token: ' TOKEN; echo

   incus admin init --preseed <<EOF
   cluster:
     enabled: true
     server_name: $NEW_MEMBER
     server_address: "$SERVER_IP:8443"
     cluster_token: "$TOKEN"
     member_config:
       - entity: storage-pool
         name: local
         key: source
         value: "$POOL_DISK"
   EOF
   unset TOKEN
   ```

   | Field | Meaning |
   |---|---|
   | `server_name` | The name the token was created for. |
   | `server_address` | This server's own address; it becomes its `core.https_address` and its cluster address. |
   | `cluster_token` | The token. It also carries the existing members' addresses and the cluster certificate's fingerprint, so the new server knows whom to trust. |
   | `member_config` | The answers Incus asks every new member for: for the `local` pool, which disk to use (`source`). |

   It prints nothing when it succeeds, and takes up to a minute.

   For the trial's file-backed pool, `member_config` answers two questions instead, the size and an empty `source` (which tells Incus to create the file):

   ```yaml
     member_config:
       - entity: storage-pool
         name: local
         key: size
         value: "20GiB"
       - entity: storage-pool
         name: local
         key: source
         value: ""
   ```

3. **Check** on any member:

   ```sh
   incus cluster list
   ```

   Good: the new server is `ONLINE` with `Fully operational`.

Servers you add **after Apelora is installed** are better enrolled through Apelora: it registers and approves the server, gives you the token, and holds the new member out of placement until it passes its checks ([add a server to the cluster](../runbooks/member-join.md)). The script it uses, `scripts/enrol/enrol-member.sh`, writes the same preseed as step 2.

## 4. Check the cluster

```sh
incus cluster list
```

A two-server trial on Incus 7.7 looks like this. Incus 7.7 shows the roles and the architecture before the state:

```text
┌────────┬────────────────────────────┬──────────────────┬──────────────┬────────────────┬─────────────┬────────┬───────────────────┐
│  NAME  │            URL             │      ROLES       │ ARCHITECTURE │ FAILURE DOMAIN │ DESCRIPTION │ STATE  │      MESSAGE      │
├────────┼────────────────────────────┼──────────────────┼──────────────┼────────────────┼─────────────┼────────┼───────────────────┤
│ walk-1 │ https://192.168.108.1:8443 │ database-leader  │ aarch64      │ default        │             │ ONLINE │ Fully operational │
│        │                            │ database         │              │                │             │        │                   │
├────────┼────────────────────────────┼──────────────────┼──────────────┼────────────────┼─────────────┼────────┼───────────────────┤
│ walk-2 │ https://192.168.108.3:8443 │ database-standby │ aarch64      │ default        │             │ ONLINE │ Fully operational │
└────────┴────────────────────────────┴──────────────────┴──────────────┴────────────────┴─────────────┴────────┴───────────────────┘
```

Good: every member `ONLINE` and `Fully operational`. With three or more servers, three have `database` (one of them also `database-leader`), and the fourth and fifth have `database-standby`, as on the lab's four members. With two servers, as above, the second is a stand-by.

Also check that every member runs the same release, and that the pool exists everywhere. The first command installs `jq`, which reads the version out of Incus's answer:

```sh
apt-get install -y jq
for m in $(incus cluster list -f csv -c n); do echo "$m $(incus query "/1.0?target=$m" | jq -r .environment.server_version)"; done
incus storage list
```

Good: the same version on every line, for example `srv1 7.7`, and `local` with state `CREATED`.

## 5. The database roles

Incus keeps the cluster's state (members, instances, networks, configuration) in a database replicated between members. Members take one of three roles, automatically:

| Role | How many | What it does |
|---|---|---|
| **Voter** (`database`, one of them also `database-leader`) | 3 by default (`cluster.max_voters`) | Holds the database and votes. A change needs a majority of voters: two of three. |
| **Stand-by** (`database-standby`) | up to 2 by default (`cluster.max_standby`) | Holds a copy and is promoted when a voter is lost. |
| **Spare** (no role) | the rest | Runs instances only. |

So with three voters, you can switch off **one** voter at a time. With two voters down, the cluster stops accepting changes (running instances keep running) until one returns: [quorum loss](../runbooks/quorum-loss.md). With only two servers, the second is a stand-by and there is no tolerance for a failure.

Incus moves roles by itself as members come and go (after an upgrade, the leader may be another member). Read `incus cluster list` again before any maintenance; the Fabric Console shows the same under **Servers → Members → Cluster database**.

## Check that it works

```sh
incus cluster list
incus storage list
incus config get cluster.join_token_expiry
```

Good: every server `ONLINE`, three voters, `local` `CREATED`, and `30M`.

Next: [storage pools](incus-storage.md).

## Before you rely on it

- The first member's preseed and the joins are those the lab's four members were built with. The lab's pool is a 20 GiB file, and the lab's first member answers its API on `[::]:8443` because the workstation reaches it on a second network; its cluster address is specific, as here.
- The preseeds on this page, with `source` on a dedicated disk, were run as written on two fresh virtual machines, each with a second, empty virtual disk named by `/dev/disk/by-path/`. Three or more fresh servers have not been formed this way.
- Physical servers have not been tried. Plan a trial on your own servers before production.
