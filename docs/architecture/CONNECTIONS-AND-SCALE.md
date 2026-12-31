# Connections between layers, and how far Apelora scales

This page lists every network connection in an Apelora installation and then says how far each layer can grow. For each connection it gives who opens it, the protocol and port, how it is authenticated, what it carries and what happens when it breaks. For each layer it gives a limit and the source of that number. It is written for administrators who plan the network and firewalls, and for anyone sizing an installation. Apelora's words are explained in the [glossary](../guides/glossary.md).

**Key ideas**

- Apelora always calls in: browsers reach only the Apelora API, and servers and instances never open a connection to Apelora.
- Every connection to Incus uses mutual TLS with one of two certificates: a restricted one for deployments and an unrestricted one for cluster administration only.
- One Incus cluster, called a *sector*, should stay at about 50 servers or fewer, in one site.
- Past that size, Apelora adds sectors rather than growing one cluster. Sectors are later linked for management, networks, data and recovery.
- The control plane is stateless apart from a few items held in process memory, listed in §4 with the fix for each.

## 1. What runs where

A *member* is one server in an Incus cluster. A *sector* is one Incus cluster: one site, its own cluster database, its own OVN and its own storage pools ([ADR 0008](../adr/0008-sectors.md)).

| Layer | Runs on | How many |
|---|---|---|
| Fabric Console, Studio | the person's browser. The static files are served next to the API. | any |
| Control plane (the API) | one or more Linux hosts or containers outside the clusters it manages | 1 today. Several behind a load balancer once the per-process state in §4 is shared. |
| Deployment worker | the same | several. Jobs are claimed with leases. The replica supervisor runs in one worker at a time (§4). |
| PostgreSQL | a managed or self-run PostgreSQL | one primary, optional replicas |
| Incus | every **physical server** in a cluster, each one a member | one cluster per sector |
| Modules | Incus instances on the members. **LXC system containers by default.** OCI application containers where the module class asks for one. **Virtual machines only where needed**: another kernel or operating system, kernel modules, or live migration. | Replicas of one module are separate instances, usually on different members. |
| OVN, when used | central databases on members of the same cluster, and `ovn-controller` on every member | one OVN deployment per sector |
| Shared storage, when used | a SAN reachable from every member of the sector, over iSCSI, Fibre Channel or NVMe over Fabrics | one shared volume group per pool |

In the disposable test cluster, Lima virtual machines stand in for the physical servers. Nothing in Apelora depends on that.

## 2. Every connection

![Connections between the layers](../assets/diagrams/connections.svg)

The rules below hold for every connection in the tables.

- **Browsers** reach only the Console and Studio files, the Apelora API and the identity provider. They never reach Incus, OVN, PostgreSQL, the SAN or the directory.
- **Instances** never reach the Incus API. Tenants get no `security.nesting` and no API socket inside an instance.
- **Members** never reach Apelora. The control plane always calls in.
- **Each sector** is reached only through connections 8 and 9.
- **The collector** runs inside the installation. It opens the metrics connections 20 and 21 itself. Logs are tailed from files the processes already write. Traces, connection 24, are off unless `APELORA_OTLP_ENDPOINT` names a receiver inside the site.

### 2.1 People and the API

| # | From → to | Protocol and port | Authentication | Carries | When it breaks | Built? |
|---|---|---|---|---|---|---|
| 1 | Browser → Console and Studio | HTTPS 443 | none, they are static files | the two applications. A content security policy allows only their own origin (`infra/serve/`), and nothing is loaded from elsewhere. A browser test proves it (`tests/e2e/web-serving.spec.ts`). | nothing to sign in to | yes |
| 2 | Browser → control plane | HTTPS 443, `/api/v1` on the same origin. TLS ends at the control plane (`APELORA_TLS_CERT`, `APELORA_TLS_KEY`) or at a declared proxy (`APELORA_BEHIND_PROXY=1`). Plain HTTP only on loopback. | a bearer token: an identity provider's access token, an Apelora session (`apu_`), a service token (`aps_`) or an API token (`apl_`). Public routes and refused tokens are rate-limited per client address. Writes are rate-limited per caller. Over the limit: `429` with `Retry-After`. | every read and change, and terminal websockets | the UI shows the control plane as down and retries | yes |
| 3 | Browser → identity provider | HTTPS 443 | the person signs in there, with PKCE, `state` and `nonce` | the authorization code and the token exchange, cross-origin | sign-in with that provider fails with the provider's reason. Other ways in keep working. | yes |
| 4 | Control plane → identity provider | HTTPS 443 | none: discovery and keys are public | the discovery document and the signing keys, cached 60 s | that provider's tokens are refused. Retried every minute. | yes |
| 5 | Control plane → directory | LDAPS 636, or LDAP 389 with StartTLS | binds as the person signing in | that person's entry and groups | `503 directory_unreachable`. Other ways in keep working. | yes ([ADR 0007](../adr/0007-sign-in-methods.md)) |

### 2.2 Apelora's own state

| # | From → to | Protocol and port | Authentication | Carries | When it breaks | Built? |
|---|---|---|---|---|---|---|
| 6 | Control plane ↔ PostgreSQL | PostgreSQL 5432; on another host, TLS with `sslmode=verify-full` (required) | a database user | all Apelora state: designs, desired state, jobs, users, audit | `503 store_unavailable`. Reads that need only Incus keep working. | yes |
| 7 | Worker ↔ PostgreSQL | PostgreSQL 5432 | a database user | job claims with leases and fencing generations, schedules, health records, and the supervisor's leader lease. Each worker keeps one extra long-lived connection that listens (`LISTEN`) on the `apelora_jobs` channel. | Jobs wait. A claimed job's lease expires and another worker takes it. The leader lease expires and another worker supervises. A lost listener is re-established, and the 2 s check covers the gap. | yes |
| 26 | Control plane ↔ a Redis or Valkey server, optional (`APELORA_CACHE_URL`) | Redis protocol 6379; on another host, TLS with a checked certificate (required) | a user and a password | copies of what the cluster runs, for seconds, so that several control planes read Incus once between them ([ADR 0041](../adr/0041-readings-of-the-cluster-are-kept-for-seconds.md)). No sessions, jobs or locks that anything depends on. | Each control plane reads Incus for itself. Nothing else changes. | yes |

A *lease* is a claim on a job or a role that expires unless it is renewed. A *fencing generation* is a number that grows with each new claim, so a worker whose claim was taken over cannot write any more.

### 2.3 Incus, OVN and storage

| # | From → to | Protocol and port | Authentication | Carries | When it breaks | Built? |
|---|---|---|---|---|---|---|
| 8 | Control plane → Incus API, per sector | HTTPS 8443, mutual TLS | a client certificate **restricted to the deploy projects**. A second, unrestricted certificate is used only for cluster administration: join tokens and evacuation ([ADR 0003](../adr/0003-incus-identities-and-cluster-join.md)). | inventory, plans, previews, terminal sessions over a websocket | It moves to the next member's address ([ADR 0029](../adr/0029-apelora-reaches-incus-through-every-member.md)). When none answers, the Console says Incus is unreachable and shows the error. It never shows stale data as current: a page can be a few seconds behind, and says when it was read ([ADR 0041](../adr/0041-readings-of-the-cluster-are-kept-for-seconds.md)). | yes |
| 9 | Worker → Incus API, per sector | HTTPS 8443, mutual TLS | the same restricted certificate | creating, starting, stopping and moving instances. Volumes, snapshots and copies. Waiting on operations. | It moves to the next member's address; a change the lost member got and never answered is not sent again. When none answers, the job fails and is retried with backoff. Nothing is assumed done. | yes |
| 10 | Incus member ↔ member | HTTPS 8443, mutual TLS with the cluster certificate | cluster membership | the replicated cluster database (Raft), API forwarding, instance and volume migration | A member that misses heartbeats for `cluster.offline_threshold` (default 20 s) is marked offline. Apelora restarts its instances on shared storage only once it is fenced (connection 22). | Incus |
| 11 | `ovn-controller` on each member → OVN southbound database. Incus → OVN northbound database. | TCP 6642 and 6641, with TLS | OVN certificates | logical networks, ACLs, load balancers | Existing flows keep forwarding. Changes wait. | lab only: one database without TLS (`ovn.sh`), or three clustered databases with TLS (`ovn-ha.sh APPLY=1`) |
| 12 | Member ↔ member overlay | Geneve, UDP 6081 | none on the wire, so keep it on a private network | traffic between instances of one application network on different members | Instances on that member lose their application network. | lab only |
| 13 | Clients → published services | the service's port on an ingress address | the application's own | requests to an application's gateway, through an OVN load balancer on the service address. TLS, if any, passes through to the module. | The address answers from the remaining replicas. | yes |
| 14 | Instance ↔ instance | the module's ports on its service address | the application's own | calls between modules. ACLs allow only the connections drawn in the Studio. | A call that was not drawn is refused by the ACL. | yes |
| 15 | Member → SAN | iSCSI 3260 in the lab, or Fibre Channel or NVMe over Fabrics | the SAN's own: initiator names, CHAP. The lab target has none. | blocks of the `shared` pool. The locks live **on the LUN** (sanlock), so there is no lock server. | That member's sanlock lease expires and its watchdog resets it. Once its lease is DEAD, Apelora restarts its instances on `shared` elsewhere ([ADR 0013](../adr/0013-fencing-before-restart.md)). | lab only |
| 16 | Member → member, for volume copies and backups | through Incus, connection 10 | cluster | volume copies for moves, and backups to the `backup` pool on another member | The backup job fails and is retried. | yes |
| 22 | Worker → each member, the fence probe | SSH 22, host keys pinned (`APELORA_FENCE_PROBE_KNOWN_HOSTS`) | a key whose only allowed use is one forced, read-only command (`sanlock client gets -h 1`), for an unprivileged account in group `sanlock` ([ADR 0013](../adr/0013-fencing-before-restart.md)) | the lease state of every member in the shared volume group | No fresh reading, so a failed member is not fenced automatically. A person can confirm that it is off. | yes |

*Fencing* means making sure a failed server can no longer write to shared storage before its modules start somewhere else.

### 2.4 Servers and their hardware

| # | From → to | Protocol and port | Authentication | Carries | When it breaks | Built? |
|---|---|---|---|---|---|---|
| 17 | Control plane and worker → MAAS. MAAS → the servers' management controllers. | HTTPS to the MAAS address in `APELORA_MAAS_URL`, checked against the system roots or `APELORA_MAAS_CA`. MAAS reaches the controllers over IPMI or Redfish. | an API key (`APELORA_MAAS_API_KEY`) sent with MAAS's OAuth `PLAINTEXT` signature. The controller credentials stay in MAAS. | listing and registering machines, commissioning, installing an operating system, release, burn-in tests, and power state and power-off when MAAS is the fence provider | Machines are added by hand and enrolled. MAAS fencing reads no power state, so it fences nothing. | yes ([ADR 0002](../adr/0002-bare-metal-provisioning-maas.md)) |
| 25 | Worker → a server's BMC, for fencing | Redfish over HTTPS, at the address in the mapping, checked against the system roots or the BMC's own CA file. IPMI over the LAN on UDP 623, encrypted sessions only (cipher suite 17, else 3). | a user and a password. The password is read from the environment variable the mapping names (`APELORA_BMC_SECRET_…`) when it is used, and never stored. The IPMI user has the operator role. | the system's hardware UUID, which must match the mapping, then the power state and a hard power-off ([ADR 0014](../adr/0014-bmc-power-off-fencing.md)) | The server is not switched off. Fencing waits for its storage lease or a person's confirmation. | yes |

A *BMC* is the management controller built into a server. It can switch the server off even when its operating system no longer answers. The worker acts only on servers named in `APELORA_BMC_MAP`.

### 2.5 Monitoring

| # | From → to | Protocol and port | Authentication | Carries | When it breaks | Built? |
|---|---|---|---|---|---|---|
| 20 | Collector → control plane `GET /metrics`. Collector → worker `GET /metrics`. | HTTPS 443 on the API address. The worker answers plain HTTP on `127.0.0.1:9471` or a management address. The control plane can also open a separate listener (`APELORA_METRICS_ADDR`). | on the API: a service identity's token with `fabric.metrics.read`, the role Metrics Reader. The listeners have none, so put them on loopback or a management network only. | Apelora's own metrics: requests, authentication, jobs, the supervisor, Incus calls, the database pool, inventory counts ([monitoring](MONITORING.md)) | gaps in the collector's data. Apelora keeps working, because nothing is pushed. | yes |
| 21 | Collector → every Incus server's `/1.0/metrics` | HTTPS on `core.metrics_address`, for example 8444, mutual TLS | a certificate trusted with type `metrics`, which reads metrics only | CPU, memory, disk and network per instance, for that server's instances only. Member status, warnings, operations, pool use. | gaps for that server. Nothing else is affected. | yes |
| 23 | Alloy → JSON log files or journald. Grafana reads Loki. | HTTP 3100 on the collector host | none, loopback | control plane and worker log lines (`APELORA_LOG_FORMAT=json`), with `request_id` | gaps in the log view. Apelora keeps writing locally. | yes, as the example in `infra/observe` |
| 24 | Control plane and worker → Tempo `POST /v1/traces` | HTTP 4318, OTLP over HTTP with JSON | none, loopback | completed `request` and `job` spans, linked by `request_id` | gaps in the trace view. Apelora keeps working. | yes, off by default (`APELORA_OTLP_ENDPOINT`) |

Connections 18 and 19 link sectors to each other. They are described in §5.

## 3. How far each layer scales

Numbers marked *estimate* are ours. The others come from the upstream projects.

| Layer | Limit | Source | What happens near the limit | What Apelora does |
|---|---|---|---|---|
| Members per Incus cluster | **at most about 50 recommended**, roughly one rack. Clusters of 100–150 servers run in practice, and 250 has been tested. There is no hard limit. | Incus maintainers ([clustering](https://linuxcontainers.org/incus/docs/main/explanation/clustering/), [forum: cluster size](https://discuss.linuxcontainers.org/t/how-many-nodes-can-an-incus-cluster-support/21177), [forum: largest clusters](https://discuss.linuxcontainers.org/t/largest-incus-cluster-in-the-wild-general-scaling-pain-points/26242)) | The cluster database's write rate becomes the limit. It depends on operations in flight, not on running instances. The blast radius grows too: one control-plane fault stops the whole cluster's API. | Keep a sector at 50 members or fewer, and warn above that. More servers means more sectors ([ADR 0008](../adr/0008-sectors.md)). |
| Distance between members | network latency **at most 10 ms**, and synchronised clocks | Incus clustering documentation | Raft and heartbeats fail. | One sector is one site: one data centre, or rooms within 10 ms of each other. |
| Cluster database replicas | 3 voters and 2 stand-bys by default (`cluster.max_voters`, `cluster.max_standby`). The cluster stays up while a majority of voters is online. | Incus clustering documentation | — | At least 3 members per sector. Spread the voters across failure domains. |
| OVN | one OVN deployment per sector, so at most the sector's members as chassis. OVN has run with about 700 hypervisors in one deployment. | [OVN architecture](https://www.man7.org/linux/man-pages/man7/ovn-architecture.7.html), [700-node report](https://lists.openstack.org/pipermail/openstack-discuss/2020-August/016851.html) | Southbound database load grows with chassis and flows. | A sector is far below OVN's range. Application networks do not span sectors (§5). |
| Shared volume group (sanlock) | **2,000 hosts** per lockspace: `host_id` 1–2000 with the default 1 MiB alignment | [lvmlockd(8)](https://man7.org/linux/man-pages/man8/lvmlockd.8.html), sanlock | — | Never the limit inside a sector. `host_id` is the member number. |
| Instances per member | hardware: hundreds of containers or tens of VMs per server, bounded by memory | *estimate* | Memory and disk fill up. | The Health page shows each server's CPU, memory and storage with warnings. The Studio shows whether a design fits, as advice. Quotas refuse a deployment that would exceed them (`409 quota_exceeded`), and Incus project limits enforce them. |
| Apelora control plane | stateless apart from the items in §4. PostgreSQL holds everything. | *estimate*: 20 sectors × 50 members × 50 instances = 50,000 instances. Polling status as one list per sector every 30 s is about 1 request/s. A deployment makes a few writes. | PostgreSQL and the audit log grow with use. The audit log is append-only. | One primary is enough for this. Partition or archive the audit log by month once it reaches tens of millions of rows. |
| Deployment workers | as many as needed. Jobs are claimed with `FOR UPDATE SKIP LOCKED`, leases and fencing. | code (`claim_job`) | the Incus operation rate per sector | Run 2 or more workers for availability. The supervisor runs under a leader lease, so only one of them supervises at a time (§4). |

## 4. Scaling issues found, and the fix for each

Most of the control plane keeps no state between requests. The items below are the exceptions, and one is about the number of Incus clusters.

| Issue | Effect today | Fix | When |
|---|---|---|---|
| Sign-in settings are kept in each API process. | A change applies in the others at once. If its notification is lost, it applies within a minute. | PostgreSQL `LISTEN/NOTIFY` on `apelora_sign_in_settings` (migration 0053), and a reading every minute. Changes to how people sign in take one lock in the database, so two processes cannot each take one of the last two ways in away. | done |
| A terminal or desktop session runs in one API process. | None: any process takes a ticket, and every process lists and ends the sessions of all. A session ends when its process stops. | Tickets and open sessions in PostgreSQL ([ADR 0036](../adr/0036-open-sessions-are-recorded-in-the-database.md)). | done |
| Rate limits per address and per caller. | Sign-in attempts, refused credentials and image look-ups are counted over all API processes. The public limit (`api/rate_limit.rs`) and the limit on changes count per process, so N processes allow N times as much. | The limits on guessing are in PostgreSQL ([ADR 0037](../adr/0037-limits-on-guessing-are-counted-in-the-database.md)). The other two protect a process, so they stay in it. | done |
| Every open page used to read all instances from Incus, every 5 seconds. | A cluster with many instances takes a second or more for one reading, so a crowd of readers kept it busy. | Each control plane keeps its last reading for 2 seconds, for pages only, and several can share it through connection 26 ([ADR 0041](../adr/0041-readings-of-the-cluster-are-kept-for-seconds.md)). | done |
| The public `/health` cache lives in process memory. | Each API process asks Incus at most every 15 s for `/health`. N processes make N probes per 15 s. | Nothing is needed at this scale. | — |
| The replica supervisor used to run in every worker, so two workers could both restart or replace the same failed instance. | Fixed. | A leader lease in PostgreSQL (`leader_leases`): one row, a 15 s lease renewed every 5 s, every supervisor write fenced by its generation like jobs. Workers are also woken by `LISTEN/NOTIFY` instead of only polling. | done |
| Deployments go to one Incus cluster per installation (`APELORA_INCUS_URL`, one or more of its members' addresses), the home sector. | Other Incus clusters can be registered as sectors. Each is probed through its own Incus connection and shown under Servers → Sectors. An application can be deployed into a registered sector that admits its project, and then stays there ([ADR 0018](../adr/0018-deploying-into-a-sector.md)); volumes, quotas, moves and the replica supervisor stay in the home sector. Once a connected sector of another site answers, the members report names it for a second deployment, which is not started. | Sectors ([ADR 0008](../adr/0008-sectors.md)): `sector` on applications and placement, an adapter per sector for deployments, sectors in the access model. | The `sectors` table, its API, one connection per sector and deploying into a sector exist. Sectors in the access model, and network, data and recovery links between sectors, do not. |
| The audit log only grows. | Queries slow down after years. | Monthly partitions. Export and archive old ones. | when it reaches tens of millions of rows |

## 5. Beyond one cluster: sectors linked into one fabric

The *fabric* is all sectors together. Each sector has at most about 50 servers, in one site. Past a few hundred servers, or across countries and continents, sectors are grouped into sites and regions, each region with its own control plane: see [global fabric](GLOBAL-FABRIC.md) and [ADR 0009](../adr/0009-global-fabric.md).

![Sectors linked into one fabric](../assets/diagrams/sectors.svg)

How sectors relate to applications:

- An application is placed in one sector. Its replicas stay inside it, because they share an application network and, for stateful modules, storage.
- For availability across sites, the same application is deployed to two sectors and published behind one address, through DNS or an external load balancer. The application replicates its own data, for example with database replication. Apelora does not.
- People see one Console. Servers, health and capacity are grouped by sector. The Studio asks for a sector only when there is more than one.

Sectors are linked in four ways:

| Link | Connection | What it gives | Needs |
|---|---|---|---|
| Management | 8 and 9, once per sector | one Console, one audit log, one set of people and roles. Inventory, health and capacity across sectors. Placement chooses a sector. | the sector's Incus endpoint, and its restricted and administrative certificates |
| Network | 18: OVN interconnection between the sectors' OVN deployments | A module in one sector calls an application in another over a peered, routed network. ACLs still allow only what was drawn. | an interconnection database shared by the linked sectors, gateway members, one certificate authority for OVN, and subnets that do not overlap. Apelora allocates them per sector. |
| Data | 19: Incus migration between clusters | Instances and volumes are copied or moved between sectors, as a job with a dry run. | pools, networks and profiles with the same names in the target sector |
| Recovery | 19: backup copies to another sector | A lost sector's applications are deployed again elsewhere, from desired state and the latest backups. | a `backup` pool in the other sector |

The two connections that linking adds:

| # | From → to | Protocol and port | Authentication | Carries | When it breaks | Built? |
|---|---|---|---|---|---|---|
| 18 | Each sector's OVN ↔ the interconnection databases. Gateway member ↔ gateway member. | TCP 6645 and 6646 with TLS. Geneve, UDP 6081. | one certificate authority shared by the linked OVN deployments | routes between peered application networks | Calls between sectors fail. Calls inside each sector keep working. | no |
| 19 | Sector ↔ sector, Incus migration | HTTPS 8443, mutual TLS | a short-lived trust that Apelora creates for the copy and removes afterwards | instance and volume data for moves and backups between sectors | The job fails and is retried. The source is untouched until the copy is verified. | no |

## Status

- Connections 11, 12 and 15 have run only on the disposable test cluster. The default lab runs one OVN database without TLS. The three-member OVN database cluster with TLS, including a leader failover, and the restart of a module on shared storage after fencing were both carried out on the lab.
- The directory sign-in (connection 5) was tried against the development directory, and identity-provider sign-in (connection 3) in a real browser against a local development provider only.
- The MAAS calls for commissioning, installing, release and burn-in have been checked only against a test server that answers like MAAS. The Redfish and IPMI providers (connection 25) have never run against a real BMC.
- The supervisor's leader lease has been tested against a real PostgreSQL, but two worker processes have not yet run together on the test cluster.
- Two API processes are not supported until the first two items of §4 are fixed. Connections 18 and 19 are not built. An application can be deployed into a second sector, but not moved between sectors.

Dates, test names and evidence levels are in [current state](current-state.md).

## Related

- [Platform architecture](PLATFORM-ARCHITECTURE.md): the layers these connections join.
- [One design at every size](EVERY-SIZE.md): how each concern behaves as an installation grows.
- [Monitoring](MONITORING.md): the signals carried by connections 20–24.
- Decisions: [ADR 0003](../adr/0003-incus-identities-and-cluster-join.md) (two Incus identities), [ADR 0008](../adr/0008-sectors.md) (sectors), [ADR 0009](../adr/0009-global-fabric.md) (global fabric), [ADR 0013](../adr/0013-fencing-before-restart.md) and [ADR 0014](../adr/0014-bmc-power-off-fencing.md) (fencing).
