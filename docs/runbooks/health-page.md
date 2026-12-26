# Reading the Health page

Use the Health page when you want to know what is wrong and where to look first. This page explains what each state and each row means, what to check first for each row, and how to read the server cards.

## Before you start

- You need the `cluster.view` permission. Fabric Administrators, Viewers and Auditors hold it at platform level.
- Open the Fabric Console and choose **Health**.

<p align="center">
  <img src="../screenshots/28-console-health-degraded-1440x900.png" alt="The Health page with an overall state of Down: deployment workers down, job queue down, Incus degraded with node-3 offline, identity provider unreachable, and three server cards with CPU, memory and storage bars and warnings" width="720">
</p>

## Read the page

1. **Check when it last read.** The top of the page says *Checked … ago*. The page reads again every 20 seconds while it is visible. Choose **Read now** to read at once.
2. **If you see "Could not read the latest state",** the last read failed. The figures on screen are the last ones that were read, and the notice says how old they are. Nothing is filled in.
3. **Read the overall state.** It is the worst state of any component (see States). *Not set up* counts as healthy here, except for Incus. With mock data instead of a cluster, the overall state is *Not set up*.
4. **Find the rows that are Down or Degraded.** Each row gives its reason. Use the table in [What to do per row](#what-to-do-per-row) for the first checks.
5. **Look at the server cards** under **Servers**, for the server a row or a warning names (see [Servers](#servers)).

## States

| State | Meaning |
|---|---|
| Healthy | Observed and fine |
| Degraded | Works, with a problem worth fixing soon: a server not online, memory above 90 %, a pool above 85 %, an unreachable identity provider, failed jobs |
| Down | Something does not work for anyone: no worker runs, the database or Incus cannot be reached, or changes wait for the database's standby |
| Unknown | Could not be observed. Never counted as healthy. |
| Not set up | Deliberately absent. Development mode has no database, and mock data has no Incus. |

## What to do per row

| Row | Down or degraded because | First checks |
|---|---|---|
| Control plane | Sign-in is off (development mode) | Start the control plane with `DATABASE_URL` set. |
| Database | It cannot be reached; it is slow (a trivial query takes over 500 ms); its schema is behind or ahead of this build; or changes wait for its standby | Standby: [changes wait for the database's standby](api-outage.md#changes-wait-for-the-databases-standby). Otherwise check `DATABASE_URL` and that PostgreSQL runs. Schema behind: run `apelora-control-plane migrate` as the database owner ([install Apelora, step 6.1](../guides/installing-apelora.md#6-create-the-tables-and-start-the-services)), then restart the control plane. Schema ahead: a newer release uses the database; upgrade this control plane to it. |
| Deployment workers | No heartbeat within 45 s; or a worker was lost in the last 10 minutes | Start `apelora-deployment-worker` with the same `DATABASE_URL`. Read its log ([troubleshooting](troubleshooting.md)). |
| Job queue | Jobs wait and no worker runs; the oldest job waited over 2 minutes; a job's worker lease expired (stalled); or jobs failed in the last hour | Open **Operations** for the jobs and their last error. |
| Incus | It cannot be reached; or a server is not Online | See [the control plane or the worker is down](api-outage.md) and [a server fails](member-failure.md). Use **Servers → Members** to evacuate and restore. |
| Networks, Storage pools | Not `Created`, or missing on a server. OVN networks are exempt from the second check: they list only the members present when they were created. | Open the **Networks** or **Storage** page, and read the Incus log on the named server. |
| Identity providers | An enabled provider did not answer when it was last asked. A provider that answers is asked every ten minutes, and one that does not is asked every minute. | Open **Identity & Access → Sign-in**. |

## Servers

Each server card shows:

- Incus's status for the server, its database roles, its architecture, whether it is held out of automatic placement, and its uptime;
- CPU as *load on threads*: the 1-minute load average Incus reports, against the number of CPU threads;
- memory, and every storage pool, as *used of total*;
- warnings, which come from the server.

Choose **Instances** on a card to list what runs on that server. The list holds only instances in the Incus projects that Apelora's Incus identity may see. Instances in other projects are not shown.

A server whose resources cannot be read within 5 seconds says so, for example an offline member. Its figures are never shown as zero.

## Details

### Where the numbers come from

| Figure | Source |
|---|---|
| CPU threads, memory used and total | `GET /1.0/resources?target=<member>` in Incus. Memory used excludes caches. |
| Load averages, uptime, pool space per member | `GET /1.0/cluster/members/<member>/state` in Incus |
| Worker heartbeats | The `worker_heartbeats` table. Each worker writes to it every 15 s. |
| Job counts | The `jobs` table |
| Database round trip and schema | `SELECT 1`, and the `_sqlx_migrations` table |

### API

| Request | What it returns | Permission |
|---|---|---|
| `GET /api/v1/health/components` | The component rows | `cluster.view` |
| `GET /api/v1/health/servers` | The server cards | `cluster.view` |
| `GET /api/v1/capacity` | The Studio's capacity chip | `cluster.view` shows named servers; `capacity.view` shows numbered ones |

## Before you rely on it

- The page and its API have been tested with simulated data.
- The server figures (CPU threads, load, memory, storage pool space, members by status, networks and pools) were read from a four-server test cluster with Apelora's restricted Incus identity, and matched what Incus itself reported.
- Worker heartbeats and job counts have been tested against PostgreSQL, but not yet during a real incident.

## Further reading

- [Health and capacity](../design/health-and-capacity.md): the design behind this page.
