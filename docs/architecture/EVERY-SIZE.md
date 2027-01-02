# One design at every size

This page explains how Apelora keeps one design from a three-server installation up to a global fabric of many sites. It covers how the parts talk to each other, and how audit, security, roles, performance, debugging, monitoring, failure detection, high availability and backups behave as an installation grows. It is written for administrators who plan an installation and for advanced users who want to know which mechanisms stay fixed and which only multiply. The decision behind it is [ADR 0011](../adr/0011-one-design-every-size.md). Apelora's words are explained in the [glossary](../guides/glossary.md).

**Key ideas**

- Every size runs the same software, the same mechanisms and the same rules. Only configuration and the number of copies change.
- Eight rules for communication hold everywhere, for example: Apelora calls in, desired state lives in PostgreSQL, and a lower level keeps working when a higher one is down.
- A change, its audit row and the messages it causes are written in one transaction. A relay then delivers the messages.
- Each failure has one detector and one owner of the decision. Nothing that writes to shared storage restarts before its old server is fenced.
- A backup counts only once it has been restored in a drill.

Three pages cover three directions of growth. [Connections and scale](CONNECTIONS-AND-SCALE.md) lists every connection. [Global fabric](GLOBAL-FABRIC.md) covers distance: regions, sites and sectors. This page covers size. Related: [disconnected installations](DISCONNECTED.md).

## 1. Sizes (profiles)

A *profile* is a deployment shape, not a product edition. No size has a feature switched off for convenience. Authentication, authorisation, audit and TLS are the same at three servers as at fifty thousand.

Terms used below:

- A *sector* is one Incus cluster in one site ([ADR 0008](../adr/0008-sectors.md)).
- A *plane* is a control plane: API processes, workers and their PostgreSQL. A region has its own plane, and a small global plane sits above the regions ([ADR 0009](../adr/0009-global-fabric.md)).
- *Static stability* means that when a higher level is down, a lower level keeps doing its job with what it last knew.

| Profile | Servers | Sectors | Control plane | Database | What a failure costs |
|---|---|---|---|---|---|
| **Small** | 3–10 | 1 | 1 API process and 1 worker, outside the cluster they manage. On that cluster only for evaluation installations ([ADR 0024](../adr/0024-enterprise-roadmap-decisions.md), decision 3). | 1 primary, a standby recommended | One member: nothing, because Incus keeps quorum with 2 of 3. The plane: changes wait, and workloads keep running. |
| **Data centre** | 10s–1,000 | 2–20 in one site | 2 or more API processes behind a load balancer, and 2 or more workers, outside the sectors in a management sector | a primary and a synchronous standby | One sector: only its applications. |
| **National** | 1,000s | 20–200 over several sites | one regional plane | a primary in one site, a standby in another | One site: its sectors. The region keeps operating. |
| **Global** | 10,000s | 1,000s | regional planes and a small global plane | per region. The global plane is replicated read-only to every region. | One region: only that region. The global plane down: nothing stops, by static stability. |

## 2. How the parts talk to each other

Eight rules hold at every size. They are numbered because other documents cite them as §2.1 to §2.8.

### 2.1 The plane calls in. Nothing calls out to the plane

Members, instances and SANs never open connections to Apelora. This keeps the attack surface to one direction. It also lets a plane restart without anything waiting on it.

### 2.2 Desired state lives in PostgreSQL, and changes are jobs

A request records intent and queues a job. Workers claim jobs with *leases*: claims that expire unless renewed. Each claim carries a *fencing generation*, a number that stops a worker whose claim was taken over from writing. This holds from one worker to hundreds sharded by sector.

### 2.3 Static stability

When the plane is down, instances keep running, ACLs keep enforcing and OVN keeps forwarding. The regional and global planes follow the same rule ([ADR 0009](../adr/0009-global-fabric.md)).

### 2.4 Events for speed, a full re-check for correctness

Today the supervisor and the status views poll Incus every 30 seconds. Workers are woken when a job is queued, and still check every 2 seconds. Polling is cheap even at the global estimate: one list per sector every 30 s is about 1 request/s per region. Its cost is **latency**, not load. The plan:

- subscribe to each sector's Incus event stream, for instance and operation events, to react within a second;
- keep the periodic re-check as the safety net, because events can be lost on a reconnect;
- wake workers through PostgreSQL `LISTEN/NOTIFY` when a job is queued, and keep the 2-second check as the fallback. This part exists: a trigger notifies the `apelora_jobs` channel in the transaction that inserts the job, and the worker listens and reconnects.

### 2.5 One transaction, then an outbox

The *outbox* is a table of messages waiting to be delivered. A change, its audit row and every message it must cause are written **in the same transaction**. Messages include a notification, a copy for another plane and a webhook call. A relay then delivers the outbox rows at least once, and receivers ignore duplicates by id. One mechanism solves three problems:

- audit integrity: no change without its audit row (gap S4 in the [Console plan](../development/CONSOLE-PLAN.md));
- replication between planes;
- alert and webhook delivery.

The `outbox` table comes from migration 0022. Every audit row writes one message in the same statement. The relay runs in the worker that holds the `outbox-relay` leader lease, and delivers alerts first and then the oldest messages, with backoff, to a pluggable *sink*. Audit messages go to the log sink, one log line each, and in full to the organisation's log collector when `APELORA_AUDIT_STREAM_URL` is set ([ADR 0042](../adr/0042-the-audit-trail-is-sent-to-the-log-collection.md)). Alert notifications go to webhooks through the same outbox, with the topic `alert`. Replication to other planes is a later sink.

```mermaid
flowchart LR
  REQ["A request that changes something"] --> TX
  subgraph TX["One PostgreSQL transaction"]
    C["The change"]
    A["Its audit row"]
    O["Outbox message"]
  end
  TX --> R["Relay in one worker<br/>holder of the outbox-relay lease"]
  R -- "at least once, oldest first" --> S1["Log sink<br/>audit messages"]
  R -- "when an address is set" --> S4["Log collector<br/>audit entries in full"]
  R -- "at least once, oldest first" --> S2["Webhooks<br/>alert notifications"]
  R -.-> S3["Copies for other planes<br/>later"]
```

### 2.6 Summaries go up, intent goes down

- Each level sends the level above counts, worst states and capacity, each with the time it was measured. It never sends raw lists.
- A person who needs detail is sent to the level that owns it.
- Intent flows down: a design, a policy, a role. It is cached below with a version number.

### 2.7 Every call has a budget

Each call has a timeout, retries with backoff and jitter, and a concurrency limit **per sector**. That limit is a *bulkhead*: one slow or broken sector cannot use up the workers or connections the others need. After repeated failures a sector is marked *unreachable*. Its jobs wait instead of piling up as retries, and the Console says so.

### 2.8 One correlation id end to end

The API gives every request an id and returns it in `x-request-id`. The id is stored on the job the request queues, set on the job's log span, and recorded next to each Incus operation id and on the audit row. One id then answers "what happened to my click", from the browser down to Incus. Between planes it will travel as the standard `traceparent` header.

```mermaid
sequenceDiagram
  participant B as Browser
  participant API as Control plane
  participant DB as PostgreSQL
  participant W as Worker
  participant I as Incus
  B->>API: Request
  API->>DB: Job with request_id, audit row with requestId and jobId
  API-->>B: Response with x-request-id
  W->>DB: Claim the job
  W->>I: Call inside the job span, which carries request_id
  I-->>W: Operation id
  W->>DB: Operation id kept in jobs.incus_operations
```

## 3. Concern by concern

Each concern says what holds at every size and what changes as the installation grows. What exists today is listed in §5 and under [Status](#status).

### Auditing

- **At every size:**
  - the audit log is append-only, and each row is written in the same transaction as its change (§2.5);
  - refusals are audited as well as successes;
  - the content of terminal sessions is never recorded;
  - each row says who, what, on what, the outcome and the request id.
- **What exists:**
  - triggers that refuse `UPDATE`, `DELETE` and `TRUNCATE` on the audit table;
  - same-transaction writes for every route that changes Apelora's own state, with the exceptions listed in [identity and authorization §8](IDENTITY-AND-AUTHORIZATION.md#8-audit-trail);
  - a test that every state-changing route writes its audit row, in the same transaction where it can (`audit_coverage_tests.rs`);
  - audit rows for successful sign-ins. Identity-provider sign-ins are recorded once per person per hour;
  - filters by actor, target, action, outcome and time, and export as CSV or JSON lines;
  - one outbox message per audit row.
- **As it grows:**
  - monthly partitions once the table reaches tens of millions of rows;
  - a region's audit stays in the region, for data residency;
  - the global plane keeps an archive of exported partitions;
  - a daily digest: a hash of the day's rows, chained to the previous day's. It makes tampering detectable without special hardware;
  - export to write-once storage where the operator requires it.

### Security

- **At every size:**
  - mutual TLS to Incus, with a certificate restricted to the deploy projects;
  - a second, unrestricted certificate only for cluster administration;
  - no secrets in the browser, logs or repository;
  - application networks that deny by default;
  - instances cannot reach the Incus API;
  - TLS on the API, security headers, and rate limits on public routes;
  - an API token never carries more than its creator holds.
- **As it grows:**
  - one Incus client certificate per sector;
  - an intermediate certificate authority per region, so one region's stolen credentials reach nothing else;
  - rate limits shared per region instead of per process;
  - a security-posture page per region, rolled up globally.

### Roles and permissions

- **At every size:**
  - the same roles, scopes, approvals and emergency access;
  - a refusal always wins over a grant;
  - role assignments are audited;
  - nobody can grant what they do not hold.
- **As it grows: two scope trees, not one.**
  - Tenancy: organisation → project → environment. This tree exists.
  - Infrastructure: fabric → region → site → sector. It comes with sectors.

  An operator of one site's sectors must not see or touch another region's servers. A tenant's environment must not care which sector it lands on. A permission is checked against the scope tree its target belongs to.
- **Speed.** Today every request reads the person's roles, assignments and groups from PostgreSQL, so a revocation applies on the next request. The plan for many processes and regions:
  - each process caches a person's effective permissions, keyed by a generation number;
  - any change to roles, assignments or groups increases the number;
  - `NOTIFY` tells every process to drop its cache;
  - in a region, the cached copy of global assignments is invalidated the same way when replication delivers a change.

  Revocation then reaches every process within seconds at every size.

### Performance and efficiency

Where time goes is measured, not guessed: request latency by route, job duration by kind, Incus call latency by endpoint and the database pool's acquire time ([monitoring](MONITORING.md)).

| Resource | Small | Large | Optimisation |
|---|---|---|---|
| API | 1 process, tens of requests/s | several processes per region | Keep the processes stateless. Move the remaining per-process state to PostgreSQL: the sign-in settings reload and the terminal tickets. The supervisor's leadership already lives there. See [scaling issues](CONNECTIONS-AND-SCALE.md#4-scaling-issues-found-and-the-fix-for-each). |
| Worker | 1 | sharded by sector | Per-sector bulkheads. Wake-up through `LISTEN/NOTIFY`, and claims with `SKIP LOCKED`, both in place. |
| PostgreSQL | tiny: designs and jobs are kilobytes | per region. One primary handles the global estimate's write rate ([capacity estimate](../design/capacity-global-fabric.md)). | Indexes on every filter the Console offers. Partitions for audit and events. A connection pool per process, sized from the worker count. |
| Incus API | one sector | per sector, bounded by its database's write rate | Events instead of tight polling. Batch status reads: one list per project, not one call per instance. A concurrency limit per sector. |
| Network | one site | between sites and regions | Summaries go up, not lists. Image caches per region. Incremental copies for moves and backups (`--refresh`). |
| Browser | — | — | Console lists are paged on the server. Detail is loaded on demand. Live views refresh on an interval, and back off when the tab is hidden. |

Efficiency for the servers themselves:

- system containers by default, and VMs only where a class needs them;
- capacity shown per server on the Health page, quotas that refuse a deployment over its limit, and the Studio's fit check as advice;
- later, consolidation advice: members that could be emptied and powered down.

### Debugging

- **At every size:**
  - a request id on every request;
  - structured logs with `APELORA_LOG_FORMAT=json`;
  - the correlation chain (§2.8);
  - a job page with each attempt, its timings and outcome, and the Incus operations it waited on;
  - a log level changed at run time by an administrator, audited, and reverting by itself after an hour;
  - a support bundle: versions, effective settings with secrets removed, health, preflight, jobs that failed in the last 24 hours with their attempts, and a metrics snapshot. It does not hold log lines, because the control plane keeps none in memory. It says where to collect them instead.
- **Metrics** for requests, jobs, Incus calls and the database pool point at where to look. The request id in the logs then says what happened to one request ([monitoring](MONITORING.md)).
- **As it grows:**
  - logs and metrics stay in the region;
  - "look up a request id" asks the regional plane that owns it, which the id itself names with a region prefix;
  - the global plane keeps only roll-ups.

### Monitoring

- **At every size:**
  - each layer reports for itself, and the collector the operator runs inside the site scrapes it;
  - Apelora exposes its own metrics on `GET /metrics` of the control plane, behind `fabric.metrics.read`, and on the worker's loopback listener;
  - Incus servers, PostgreSQL, OVN and the SAN are collected directly, never through Apelora. Apelora is therefore never a bottleneck or a single point of failure for metrics;
  - labels are templates and outcome classes only, with constant `region`, `site` and `sector` labels.
- **As it grows:** each site has its own collector. Regions keep aggregates by those labels. Per-instance series stay in their site. The global plane sees only roll-ups (§2.6).
- **Details:** [monitoring](MONITORING.md) has the signals, alert thresholds and runbooks for every layer.

#### Application metrics

- **Application metrics come from each module's own endpoint**, not from Apelora. Every catalog class says where its software serves them: port, path, format, whether they are on by default and how to turn them on, access, the signals worth watching, and how well that was checked. See `ModuleClass.metrics`, [module ports](MODULE-PORTS.md#metrics-the-mon-output) and the Studio inspector's Metrics section.
- **The drawn connection authorises the collector.** A cable from a module's `mon` output to a collector's `scrape` input lets that collector reach that module on the class's metrics port only. Everything else is denied by default. Metrics ports are never published.
- **Resource use comes from Incus** for every instance, whatever runs inside: CPU, memory, disk and network. For VMs it comes through the guest agent, otherwise as QEMU-level numbers. Classes that run no process, such as a gateway or a network, take their numbers from Incus network state and Incus's metrics endpoint.
- **The same at every size.** A collector module per application at three servers. Per sector or per region later, with the same connections.

### Failure detection

Each layer detects its own failures, and each failure has one owner of the decision. *Fencing* means proving that a failed server can no longer write to shared storage.

| What fails | Detected by | Within | Decided by | Action |
|---|---|---|---|---|
| A member | Incus heartbeats (`cluster.offline_threshold`, default 20 s) | about 20 s | Incus marks it offline. Apelora's supervisor acts on that. | Stateless replicas are replaced on other members. Stateful instances on shared storage restart elsewhere **only after fencing**: the member's storage lease is dead, about 140 s after its last renewal, or a person confirmed it is off ([ADR 0013](../adr/0013-fencing-before-restart.md)). |
| An instance | Apelora's health checks, by the supervisor every 30 s | 30–60 s. Seconds once events are used. | the supervisor. One leader per plane, through a leader lease. | Restart, then replace. |
| A worker | its lease expires after 30 s. Workers also record heartbeats. | 30 s | any other worker | It takes the job over. The fencing generation stops the old worker writing. |
| An API process | the load balancer's health check | seconds | the load balancer | Traffic goes to the others. |
| The PostgreSQL primary | the database's own failover tooling | seconds | that tooling, never Apelora | A standby is promoted. Apelora reconnects and retries. |
| A sector | calls to its Incus API fail repeatedly | about 1 min | the regional plane | The sector is marked unreachable. Its jobs wait. Its applications keep running. |
| A site or a region | the level above stops receiving its summaries | minutes | people, with a runbook | No automatic move of workloads across sites. A wrong guess over a wide-area network is worse than waiting. |

Two rules prevent false alarms:

- One missed signal is never enough. A member is acted on only when Incus has marked it offline. Nothing on shared storage moves on Incus's word alone: on the lab, Incus once briefly reported every member Offline while only one was force-stopped.
- An instance is replaced only after several checks in a row have failed.

Two rules prevent split brain, where two copies write the same data:

- fencing comes before restarting anything that writes to shared storage;
- every job writes with its fencing generation.

### High availability

- **Small, three servers:**
  - Incus keeps working with one member down, because quorum is two of three;
  - replicas are spread apart by anti-affinity;
  - stateful modules on the shared pool restart after fencing ([ADR 0013](../adr/0013-fencing-before-restart.md));
  - the plane itself runs outside the cluster, and can be two processes on two hosts, with a database standby (a plane that survives the loss of one host is not built yet);
  - if the whole plane is down, workloads keep running and only changes wait (§2.3).
- **Large:**
  - a site's sectors sit in different failure domains, for power and network;
  - a regional database standby sits in another site;
  - the global plane is never in a request's critical path ([ADR 0009](../adr/0009-global-fabric.md)).

### Adaptability

The same build adapts to what the installation has. It does this by **detection, not configuration flags**:

- preflight and the Console show which capabilities are present: OVN, shared pools, BGP, mirrors, a directory, GPUs;
- module classes declare what they need;
- placement and the Studio offer only what can run where.

Configuration changes take effect without a restart wherever possible, and they are always audited. An absent capability says so, with the reason and what to set up to get it.

### Backups and recovery

A backup that has never been restored is not counted as a backup. The Console shows the age of the last **verified** restore, not of the last copy.

| What | Small | Large |
|---|---|---|
| Application volumes | tier 0: snapshots on the member. Tier 1: backups on another member's pool. | tiers 2–3: in other sites and regions, inside the jurisdiction |
| **Apelora's own database** | a scheduled dump and continuous archiving to storage **outside the cluster it manages**, and a restore drill that proves them ([runbook](../runbooks/apelora-database-backup.md)) | per region, and the global plane separately |
| Incus cluster state | Incus recovers its own database from the members. Instance definitions can be re-imported from the pools. | per sector |
| Designs | versions in the database, and export to files | the same |
| Restore drills | a scheduled, scripted restore into a scratch database, with the result in the Console | per region, with the results rolled up |

The database backup consists of `scripts/ops/db-backup.sh`, `db-restore-drill.sh`, `db-restore-new-host.sh`, `wal-archive.sh` and `db-basebackup.sh`. It covers a dump with a checksum, retention, optional encryption with `age` or `openssl cms`, a drill into a scratch database, continuous archiving, and a logical restore onto another PostgreSQL. The drill writes `restore-drill-last-verified.json`, and the Console shows it under Administration → Apelora's database backups.

## 4. What stays the same, and what changes

| Stays the same at every size | Changes with size |
|---|---|
| the API, roles, audit format, job model, module classes, designs, the Console and the Studio | the number of processes and databases |
| the direction of each connection and its authentication | the number of certificates and authorities, per sector and per region |
| static stability, fencing, deny by default | where summaries are aggregated |
| sign-in methods and support for sites without internet access | which scope trees an operator is assigned in |

## 5. Work, in order

Each item is small enough to review on its own. **(N)** marks items needed now, at three servers. Items 1, 3 and 4 are P0 in the [Console plan](../development/CONSOLE-PLAN.md). The rest follow sectors ([ADR 0008](../adr/0008-sectors.md)) and the global plane ([ADR 0009](../adr/0009-global-fabric.md)).

| # | Item | Built? |
|---|---|---|
| 1 | **(N)** Audit in the same transaction, `TRUNCATE` blocked, and a test that every state-changing route audits (S4). Then the outbox table and its relay, so later items reuse it. | Yes. Handlers write the change and its row in one transaction (`authz::begin`, `authz::commit`, `audit_scoped(&mut tx, …)`), with a short, listed set of exceptions: changes made in Incus or in memory, and approvals spent before the change. Migration 0022 blocks `TRUNCATE`. `audit_coverage_tests.rs` exercises every state-changing route, and fails on a new one that neither audits nor is exempt with a reason. Provider sign-ins are audited hourly. The `outbox` table and the worker's relay have a log sink, a webhook sink for alerts, and metrics. Not yet: a sink for replication between planes. |
| 2 | **(N)** Correlation: `request_id` on jobs and carried into the job's span, the Incus operation id recorded beside it, both on the audit row. | Yes. `jobs.request_id` is set by every API route that queues a job: instance requests, application deployments, application operations and the instance jobs they queue. The worker's `job` span has `request_id`. Every Incus operation that a lifecycle or move job started is kept in `jobs.incus_operations`. The request's audit row has `requestId` and `jobId`. `GET /api/v1/jobs` and the Console's Operations view show the request id. Not yet: operations an adapter call waits on internally, such as volume copies and backups, and `traceparent` between planes. |
| 3 | **(N)** Backup and restore of Apelora's own database: a script, a restore drill, a runbook, and the age of the last verified restore in the Console. | Yes: the scripts in `scripts/ops/`, the [runbook](../runbooks/apelora-database-backup.md), and Administration → Apelora's database backups. |
| 4 | **(N)** Supervisor leadership through a lease in PostgreSQL, so two workers can run. This comes before high availability of the plane itself. | Yes: `leader_leases`, a 15 s lease renewed every 5 s, every supervisor write in a transaction fenced by the lease generation. |
| 5 | `LISTEN/NOTIFY` for job wake-up, the sign-in settings reload and permission cache invalidation. | Job wake-up only: a trigger notifies `apelora_jobs` in the inserting transaction, and the worker listens, reconnects and keeps the 2 s check. |
| 6 | Incus event subscription per sector, with the periodic re-check kept. | No |
| 7 | Per-sector bulkheads and the *unreachable* state, with sectors. | No. Registered sectors are probed and shown as connected or unreachable under Servers → Sectors, but jobs are not yet limited per sector. |
| 8 | The infrastructure scope tree for roles, with sectors. | No |
| 9 | Audit partitions, the daily digest and export. Filters came first. This item adds integrity and retention. | Filters and export only: `GET /api/v1/audit` filters by actor, target, action prefix, outcome and time. `GET /api/v1/audit/export` streams CSV or JSON lines and is audited as `audit.exported`. Partitions, the digest and retention are not built. |
| 10 | A log level changed at run time, and the support bundle. | The support bundle only (Administration, permission `support.bundle`). |

## Status

The design on this page is only partly built. Built: rules 1, 2, 3, 5 and 8 within one plane, job wake-up from rule 4, and items 1–4 of §5 with the parts of items 5, 9 and 10 named there. Not built:

- the Incus event stream, per-sector bulkheads, the infrastructure scope tree, and the regional and global planes with their replication, roll-ups and `traceparent`;
- the permission cache and its invalidation, and the sign-in settings reload between processes;
- audit partitions, the daily digest, retention, the archive and write-once export;
- an intermediate certificate authority per region, rate limits shared per region and a security-posture page. Each registered sector already has its own Incus client certificate, named by `APELORA_SECTOR_<NAME>_CLIENT_CERT`;
- a log level changed at run time, consolidation advice, and backup tiers 2 and 3;
- a collector module that scrapes what it is cabled to. The catalog's Prometheus module deploys, but it scrapes only itself: a cable to another module's `mon` output opens the network path, and the scrape targets are not written into its configuration;
- capability detection is partial. Preflight checks the Incus release and API extensions, members, managed networks, storage pools, the volume pool, OCI support and image mirrors. It does not detect BGP, a directory or GPUs.

Evidence, condensed: items 1, 2, 4 and the job wake-up were tested against a real PostgreSQL with the mock Incus provider. Two worker processes have not yet run together on the test cluster. The database backup was tested against a real PostgreSQL 18.6, including `age`, continuous archiving and a restore onto a second PostgreSQL. Its timers were started under systemd in CI, not on a production host. Details and dates are in [current state](current-state.md).

## Related

- [Connections and scale](CONNECTIONS-AND-SCALE.md), [global fabric](GLOBAL-FABRIC.md), [disconnected installations](DISCONNECTED.md), [monitoring](MONITORING.md).
- Decisions: [ADR 0008](../adr/0008-sectors.md), [ADR 0009](../adr/0009-global-fabric.md), [ADR 0010](../adr/0010-disconnected-installations.md), [ADR 0011](../adr/0011-one-design-every-size.md), [ADR 0013](../adr/0013-fencing-before-restart.md).
