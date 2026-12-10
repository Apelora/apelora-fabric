# Reading quorum, and a rolling Incus upgrade

Use this page to read the state of the cluster's database, and to upgrade Incus one server at a time without stopping your applications.

Apelora does not install or upgrade Incus. It shows where the cluster stands, previews each evacuation and audits it. You upgrade the Incus package on each server yourself.

## Before you start

- You can open **Servers → Members** and **Servers → Upgrades** in the Fabric Console (the `cluster.view` permission).
- To evacuate and restore members, and to use the upgrade assistant, you need the `cluster.evacuate` permission (the Fabric Administrator role).
- You have a root shell on each server, to upgrade its Incus package.

## Read quorum

Incus keeps the cluster's state in a database that is copied across several members. Each member has one of three database roles:

- **Voters** (`database` role) vote on every change. A majority of them must answer for any change to happen: two of three, or three of five. Having that majority is called **quorum**.
- **Stand-bys** (`database-standby` role) keep a copy without voting. Incus promotes one when a voter is lost.
- **Spares** hold no copy.

Open **Servers → Members**. The **Cluster database** panel shows one of these states:

| State | Meaning | What to do |
|---|---|---|
| **Majority safe** | At least one voter to spare | Maintenance on one voter is safe. |
| **One loss from stopping** | Exactly a majority answers | Do no maintenance on voters. |
| **No majority** | The cluster cannot change | Follow [The cluster loses quorum](quorum-loss.md). |
| **Single server** | The cluster has one member | Nothing to compare. |
| **Unknown** | Incus reports no voters | Check that the control plane can read the cluster. |

Warnings below the panel name voters that share one failure domain, a missing leader, or fewer than three voters when the cluster has three or more members. The panel's figures are explained in Details.

## Upgrade Incus one member at a time

### Get ready

1. **Open Servers → Upgrades.** It compares every member's Incus release with the pin in `upstream.lock.yaml`, and lists what must be fixed first.
2. **Check that nothing blocks the upgrade.** You should see "Nothing blocks upgrading the next member." Every member must answer, because Incus cannot upgrade a cluster with members offline. If a blocker is listed under **Wait before upgrading**, fix it first.
3. **Check that Servers → Members shows Majority safe.**
4. **Read the release notes of the target release.**
5. **Update the pin** with `scripts/upstream/prepare-update.sh`. See [Upstream Incus](../development/UPSTREAM-INCUS.md).
6. **Back up Apelora's database.** See [Back up and restore Apelora's own database](apelora-database-backup.md).

### Upgrade each member

Take the spares and stand-bys first, and the database leader last. For each member:

1. **Evacuate it.** On **Servers → Members**, choose **Evacuate…** and read the dry run first. See [Maintenance on a server](member-maintenance.md). You should see the member as **Evacuated**.
2. **Upgrade the Incus package** on that server, and restart the Incus daemon.
3. **Wait until the member is Online again** and **Servers → Upgrades** shows the new release for it.
   - If the member shows **Blocked**, the new release changes the cluster database or the API. Blocked members stop answering the API until every member runs the new release. Their instances keep running. Upgrade the remaining members without waiting. Evacuate each one first only while the cluster still accepts changes.
4. **Restore it.** On **Servers → Members**, choose **Restore…**. Check that its instances are back.
5. **Go back to step 1 for the next member.**

When every member is done, check that:

- **Servers → Upgrades** shows **Up to date**;
- **Servers → Preflight** passes;
- **Workloads → Operations** shows queued jobs completing.

### With the upgrade assistant

The **Upgrade assistant** on **Servers → Upgrades** walks the same steps and remembers where you are.

1. **Start the run.** Type `upgrade` and choose **Start the upgrade**. This is offered only when nothing blocks it.
2. **Follow the members in the order it shows.** For each member it offers one button at a time. Each is confirmed by typing the member's name:
   1. **Evacuate this member**, after the same dry run as on **Members**.
   2. **Record the package upgrade**, after you have upgraded Incus on that server yourself. This is refused while the member still reports the old release or does not answer yet. It is accepted when the member is **Blocked**.
   3. **Restore this member**.
3. **To stop,** choose **Abandon the run**, type `upgrade` and confirm. The run is forgotten. Members that were evacuated stay evacuated until you restore them from **Members**.

## If something goes wrong

| What you see | Why | What to do |
|---|---|---|
| The member does not come back Online | The upgrade or the restart failed on that server. | Leave it evacuated. Read its Incus log. Do not start on another voter while **Members** says **One loss from stopping**. |
| Two voters are down at once | The cluster has lost quorum and stops accepting changes. | Follow [The cluster loses quorum](quorum-loss.md). |
| A member stays **Blocked** after all are upgraded | One member still runs the old release. | Compare the releases on **Upgrades**, and upgrade the member that still runs the old one. |
| **Record the package upgrade** is refused: "… still runs Incus …" | The member reports the old release. | Upgrade Incus on that server and restart it. |
| **Record the package upgrade** is refused: "… does not report its Incus release yet" | The member's daemon does not answer yet. | Wait until it answers. |

## Details

**The Cluster database panel:**

| Field | Meaning |
|---|---|
| Voters answering | Voters whose daemon answers: Online, Evacuating, Evacuated or Restoring. Offline and Blocked members are not counted, so the figure errs on the cautious side. |
| Needed | The majority: half the voters, rounded down, plus one. |
| Voters it can lose | How many voters can go down at once, now, before every change stops. |
| Stand-bys answering | Stand-bys Incus can promote. A promotion raises the figure above again after a loss. |
| Leader | The member leading the database. Losing it costs a short election, not data. |

**API.** The members and their roles: `GET /api/v1/cluster/members`. Upgrades compares releases by asking each member (`GET /1.0?target=<member>` on Incus). The assistant's steps go through `POST /api/v1/cluster/upgrade` and need `cluster.evacuate`.

**Audit.** Every assistant step is audited as `cluster.upgrade.*`, for example `cluster.upgrade.start` and `cluster.upgrade.abandon`.

## Before you rely on it

- Reading quorum has been checked on a test cluster of four virtual machines: three voters and a stand-by.
- The package upgrade has been run on that cluster with no instances on it. The first upgraded member was Blocked until the other three were upgraded. Then all four were Online. Evacuating during an upgrade has not been tried yet, and the upgrade was not run through the assistant. Try it first on a cluster you can afford to disturb.

## Further reading

- [Upstream Incus](../development/UPSTREAM-INCUS.md): how the pinned release is chosen and updated.
