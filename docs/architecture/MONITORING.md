# Monitoring: metrics for every layer, collected inside the installation

This page explains how to watch an Apelora installation: what Apelora measures about itself, where a metrics collector reads it, which layers you collect directly, and which signals to alert on. It is for administrators who run the collector and the alerting, and for anyone who adds a metric to Apelora. You use the collector you already run, inside the installation, and nothing leaves the site. Apelora's words are explained in the [glossary](../guides/glossary.md).

**Key ideas**

- Each layer reports for itself. Apelora measures only what Apelora knows. Incus, PostgreSQL, OVN and the SAN are collected directly, never through Apelora.
- Apelora's metrics are in the standard text format, on the control plane's `GET /metrics` behind a permission, and on the worker's loopback listener.
- Labels come from small fixed sets, so metrics stay cheap and never carry personal data.
- Apelora pushes nothing. Collectors ask, and traces are sent only when you name a receiver inside the site.
- Apelora's twenty-two built-in alerts complement the collector's alerts. They do not replace them.

## 1. Principles

1. **Each layer reports for itself.** Apelora measures what only Apelora knows: requests, decisions, jobs, its calls to Incus and its database pool. Incus measures servers and instances. PostgreSQL measures itself. Apelora is therefore never a bottleneck or a single point of failure for metrics.
2. **Cheap at every size.** Apelora records metrics only at choke points: the request middleware, the job runner, the Incus HTTP client, the supervisor loop and the readers that run when a collector scrapes. State read from PostgreSQL or Incus for metrics is refreshed **only when a collector scrapes**. Each process refreshes it at most every 15 s for the database and every 30 s for the inventory. It is never read per API request.
3. **Low cardinality, no personal data.** *Cardinality* is the number of distinct label sets. Label values come from small fixed sets:
   - route templates (`/api/v1/applications/{name}`);
   - endpoint templates (`/1.0/instances/{id}/state`);
   - status classes (`2xx`);
   - outcome classes (`ok`, `unreachable`);
   - catalogue permission ids and job kinds.

   A label never carries a raw path, a name, an id, an email address, a token or an error text. Each family keeps at most 1,000 label sets. Anything beyond that is counted under one series whose labels are `_overflow`. A mistake then shows up instead of using unbounded memory.
4. **Summaries roll up** ([ADR 0011](../adr/0011-one-design-every-size.md), [one design at every size](EVERY-SIZE.md) §2.6). Every series carries the constant labels `region`, `site` and `sector`, set by `APELORA_REGION`, `APELORA_SITE` and `APELORA_SECTOR` (default `default`). A regional collector aggregates by them without relabelling. The global level only ever sees the aggregates.
5. **Honest about the source.** `apelora_provider_info{mode="mock"}` marks a process that talks to the mock provider, so mock numbers are never mistaken for a cluster.

## 2. Where to scrape Apelora

```mermaid
flowchart LR
  subgraph SITE["Inside the installation"]
    COL["Metrics collector"]
    CP["Control plane<br/>GET /metrics on the API address"]
    W["Worker<br/>GET /metrics, /healthz and /readyz<br/>127.0.0.1:9471"]
    INC["Every Incus server<br/>GET /1.0/metrics on port 8444"]
    PG["PostgreSQL<br/>statistics views"]
    NODE["Node agent on every member<br/>OVN, SAN paths, sanlock, watchdog"]
    LOGS["JSON log files<br/>of both services"]
    TR["Trace receiver"]
  end
  COL -- "token with fabric.metrics.read" --> CP
  COL -- "no authentication, loopback or management network" --> W
  COL -- "client certificate trusted as metrics" --> INC
  COL -- "read-only database role" --> PG
  COL -- "host metrics" --> NODE
  COL -- "tails" --> LOGS
  CP -. "spans, only when APELORA_OTLP_ENDPOINT is set" .-> TR
  W -. "spans, only when APELORA_OTLP_ENDPOINT is set" .-> TR
```

The collector opens every connection except traces. Apelora sends traces only to a receiver you name.

### 2.1 Endpoints

| Endpoint | Default | Authentication | Contents |
|---|---|---|---|
| Control plane `GET /metrics` on the API address | always on | bearer token holding **`fabric.metrics.read`** | everything in §3 except the worker's own counters |
| Control plane separate listener `GET /metrics` | off; `APELORA_METRICS_ADDR=host:port` turns it on | **none** | the same exposition |
| Worker `GET /metrics`, `GET /healthz` and `GET /readyz` | `127.0.0.1:9471` (`APELORA_WORKER_METRICS_ADDR`; `off` turns it off) | **none** | that worker's job runner, supervisor, schedules, Incus calls and pool; liveness; readiness |
| Control plane `GET /api/v1/health` and `GET /api/v1/ready` on the API address | always on | **none** (counted by the public rate limit) | `health`: the process answers, and whether Incus does, for people. `ready`: 200 while the database answers and the process is not stopping, otherwise 503 `not_ready` |

**Liveness and readiness.** A load balancer or service manager checks readiness: the control plane's `GET /api/v1/ready` and the worker's `GET /readyz`. Each answers `200 {"status":"ready"}` while the database answers a trivial query within 2 s and the process is not stopping. Otherwise it answers 503 with `{"error":{"code":"not_ready","message":…}}`, where the message is only "the database does not answer" or "… is stopping". The database is asked at most every 2 s, however often readiness is probed, and its error goes to the log once (`readiness: the database does not answer; not ready`), never to the caller. Incus is not part of readiness: every control plane reaches the same Incus, so removing one from a load balancer would not help. For liveness, use `GET /api/v1/health` and the worker's `GET /healthz`: they answer while the process runs.

**The safer default is the authenticated endpoint.** It uses the API's TLS and the route gate, and its refusals are audited like any other 403. Behind the example proxy (`infra/serve/api-proxy.conf`), a collector on another machine scrapes `https://<console host>/metrics` with its token: the proxy passes exactly `/metrics`, besides `/api/`, to the control plane, so the token crosses the network inside the proxy's TLS. Without a token the answer is `401`. The unauthenticated listeners exist only for collectors that cannot hold a token. They bind to loopback by default. A non-loopback address is logged as a warning at start-up. Put them on a management network only.

### 2.2 The collector's identity

Create an *automation* service identity and give it the built-in role **Metrics Reader** (`metrics-reader`) at platform scope. That role holds only `fabric.metrics.read`. The collector cannot read inventory, change anything or see people.

- Fabric Administrator, Viewer and Auditor at platform scope also hold the permission.
- A legacy `apl_` token can scrape when its role reads inventory, and every legacy role does. Metrics reveal less than `cluster.view`.
- The Console's **Administration → Monitoring** panel shows the endpoints, whether the signed-in caller may scrape, and the labels in use. It reads `GET /api/v1/monitoring`, which needs `fabric.metrics.read` or `cluster.view`.

### 2.3 Format

By default the answer is `text/plain; version=0.0.4`. A collector that sends `Accept: application/openmetrics-text` gets the OpenMetrics variant: counter families are named without `_total`, and the answer ends with `# EOF`. Answers carry `Cache-Control: no-store`.

### 2.4 Logs, traces and profiles

- **Logs.** Both services write `RUST_LOG` lines, `info` by default. Every line starts with its time in RFC 3339, in UTC, with microseconds (`2026-12-10T09:30:00.123456Z`). `APELORA_LOG_FORMAT=json` writes one JSON object per line, with `service` (`control-plane` or `deployment-worker`) and, under `span`, the fields of the current `request` or `job` span: `request_id` and `actor` on the control plane, and on the worker `job`, `kind`, `resource` and `sector`. Text lines are coloured only on a terminal. Field names, levels and which fields are personal data are listed in the [troubleshooting runbook](../runbooks/troubleshooting.md). The example collector tails those files into Loki.
- **Traces.** Off by default. `APELORA_OTLP_ENDPOINT` names an `http` or `https` URL of a Tempo or collector *inside* the site. Both services then post completed `request` and `job` spans to it as OTLP/HTTP JSON. The same `request_id` hashes to the same trace in both processes, so a job the API queued shows with its request. Nothing is sent unless this is set. Keep it on loopback.
- **Profiles.** Apelora does not push CPU profiles. The example collector runs Pyroscope, so an operator can add a profiler later, with eBPF on Linux or an SDK. Until then the Pyroscope UI is empty.

### 2.5 Why Apelora has its own registry

The crate `apelora-metrics` holds counters, gauges, histograms and the exposition writer. It is a few hundred lines with tests and has no dependencies. Three reasons led to it:

- Three crates must record into one registry: the Incus adapter, the identity crate and the persistence crate. Apelora needs neither push, exemplars nor dynamic registration.
- A hand-written registry adds no third-party code to review, license or mirror for air-gapped sites.
- The cardinality cap is part of the registry itself.

The worker's listener uses the HTTP stack the control plane already uses, so no new crate entered the tree. If Apelora later needs features the registry lacks, a permissive, well-maintained crate can replace it behind the same family declarations.

## 3. Apelora's metric families

All names start with `apelora_`. Counters end in `_total`. Durations are in seconds and timestamps in Unix seconds. The declarations, with their help text, are in `crates/metrics/src/lib.rs`.

| Layer | Family (labels) | Type | Source |
|---|---|---|---|
| API | `http_requests_total` (route, method, status) · `http_request_duration_seconds` (route, method) · `http_requests_in_flight` · `http_rate_limited_total` (route) | counter · histogram · gauge · counter | The request middleware (`api/requests.rs`). Every 429 counts as rate limited, whichever limiter sent it. |
| API | `tls_connections_dropped_total` (outcome = too_many_handshakes, failed, timed_out) | counter | The API's own TLS listener (`serve.rs`): a connection closed before its first request. A rise in `too_many_handshakes` means more clients are connecting at once than the listener lets shake hands (256). |
| API | `auth_attempts_total` (method = oidc, service, api_token, none, development, unrecognised; result = ok, refused, error) · `authz_denials_total` (permission; `no_route_rule`; `other`) | counters | Authentication and the authorisation refusals (`api.rs`, `authz.rs`). |
| API | `cache_reads_total` (what = instances, servers; from = kept, waited, shared, read) · `cache_shared_failures_total` | counters | Where pages got their reading of the cluster ([ADR 0041](../adr/0041-readings-of-the-cluster-are-kept-for-seconds.md)). Only `read` asked Incus. The second counts requests that the server in `APELORA_CACHE_URL` did not answer. |
| Database | `store_errors_total` (class = store_unavailable, store_error) | counter | The API's error mapping and the worker's job loop. |
| Database | `db_pool_connections` (state = in_use, idle, max) · `db_pool_acquire_seconds` · `db_up` · `db_changes_held` | gauge · histogram · gauge · gauge | Sampled at scrape in each process: one acquire, with a 2 s limit. `db_changes_held` is 1 while changes wait for the database's synchronous standby; each process asks every 2 s. |
| Jobs | `jobs` (kind, status = pending, running) · `jobs_oldest_runnable_age_seconds` · `jobs_expired_leases` | gauges | PostgreSQL at scrape, on the control plane. Every API process reports the same values, so aggregate with `max`. |
| Worker | `worker_job_attempts_total` (kind, outcome = succeeded, retry, failed, rejected, waiting, cancelled, lost, handed_back) · `worker_job_duration_seconds` (kind, outcome) · `worker_lease_lost_total` (stage = renew, before_change, expired, handler, complete) | counters · histogram | The job runner (`deployment-worker/src/lib.rs`, `lease.rs`). A takeover shows on the old worker as `lease_lost` and in the queue as `jobs_expired_leases`. `before_change` is the check just before a change to Incus; `expired` means renewals failed (usually the database was unreachable) until the lease ran out. Either way the worker stopped the job and sent nothing more to Incus for it. |
| Worker slots | `worker_job_slots` · `worker_jobs_running` (priority = recovery, normal) · `worker_job_queue_wait_seconds` (priority) | gauges · histogram | The job loop (`deployment-worker/src/lib.rs`, `slots.rs`, [ADR 0026](../adr/0026-jobs-run-side-by-side-recovery-first.md)). `job_slots` is `APELORA_WORKER_JOBS`. Ordinary jobs never take the last free slot, so `jobs_running` at the slots minus one with jobs queued is normal; recovery jobs queued while a slot is free wait for another job on the same instance, volume or application network. `job_queue_wait_seconds` is the time from when a job was due (queued, or its back-off ended) or its last lease ran out to its claim; recovery should stay within seconds. |
| Plane | `worker_plane_stopped` · `worker_plane_current` (cluster = `home` or a sector's name) | gauges | The worker's plane check ([ADR 0027](../adr/0027-one-plane-drives-a-cluster.md), `deployment-worker/src/plane.rs`), before changes and every 15 s. `plane_stopped` is 1 while the worker changes nothing in Incus because a newer copy of its plane or another plane is recorded on a cluster, or its restored database waits for `plane advance`; `/readyz` then answers 503 with the reason. `plane_current` is 0 for a cluster whose record was not confirmed at the last check: stopped, or the record could not be read (changes on that cluster wait). |
| Supervisor | `supervisor_actions_total` (action = recreate, restart, substitute, retire, health_restart; outcome = queued, deferred; action = rejoin_check, the check from another member before a replica joins a serving service address, with outcome = passed, held, hold_ended, unchecked; and action = reach_watch, the checks from other members after it joined, with outcome = passed, unchecked, inconclusive, taken_out, kept_out, put_back; and action = health_check_repair, a service load balancer's health check switched off and on because OVN stopped checking one of its backends (`unknown` for 15 s, or no entry in its state), with outcome = repaired, failed: on Incus 7.7 it should stay rare (a test cluster saw one in a member-failure demonstration, after a replica restart), and a steady rise means the repair does not help) · `supervisor_pass_duration_seconds` (result) · `supervisor_last_pass_timestamp_seconds` | counter · histogram · gauge | The supervisor loop. |
| Outbox | `outbox_pending` · `outbox_oldest_pending_age_seconds` · `outbox_failing` · `outbox_deliveries_total` (topic = `audit.recorded`, `alert`, …; other names become `other`; outcome = delivered, failed) | gauges · counter | The worker's outbox relay (`deployment-worker/src/outbox.rs`). Only the worker holding the `outbox-relay` lease reads the backlog and reports the gauges, every pass (2 s). The others report none, so aggregate with `max`. |
| Alerts | `alerts_firing` (severity = critical, warning, info) · `alert_evaluation_duration_seconds` (result = ok, error) | gauge · histogram | The worker holding the `alert-evaluator` lease, each pass (`deployment-worker/src/alerts.rs`). The others report no firing count, so aggregate with `max`. Notifications are counted as `outbox_deliveries_total{topic="alert"}`. |
| Storage | `volume_schedule_runs_total` (kind = snapshot, backup; outcome = ok, failed, not_configured) · `volume_last_backup_timestamp_seconds` (pool) | counter · gauge | The storage schedule, and the newest backup per pool from PostgreSQL. |
| Incus calls | `incus_requests_total` (endpoint, method, outcome) · `incus_request_duration_seconds` (endpoint, method) · `incus_operation_wait_seconds` · `incus_up` · `incus_last_success_timestamp_seconds` · `incus_endpoint_position` (connection = deploy, admin, sector-<name>) · `incus_endpoints` (connection) · `incus_endpoint_switches_total` (connection) | counter · histograms · gauges · counter | The one HTTP client to Incus (`incus-adapter/src/client.rs`), in both services. `incus_endpoint_position` is the place, in each connection's list, of the member address it uses now: 1 for the first address in `APELORA_INCUS_URL`, then the others, then the members' addresses read from Incus (`incus_endpoints` counts them all; the log line of each move names the addresses); `incus_endpoint_switches_total` counts moves to another address after the one in use made no connection or gave no answer ([ADR 0029](../adr/0029-apelora-reaches-incus-through-every-member.md)). A rise without a member failure points at the network between Apelora and that member. |
| Inventory | `incus_members` (status) · `incus_instances` (status, kind) · `applications` (status = derived status) · `inventory_last_read_timestamp_seconds` | gauges | The control plane at scrape, at most every 30 s: one member list and one instance list, derived the same way as the Applications page. |
| Certificates | `certificate_expiry_timestamp_seconds` (certificate = deploy, admin, server, web) | gauge | The Incus identities, the Incus server certificate and the web certificate. The full list, with the trust bundle, is on Administration → System. |
| Identity | `identity_key_fetches_total` (source = discovery, key_set; result) | counter | The identity provider client (`crates/identity`). |
| Recovery | `member_failures` (state = waiting, fenced) · `fence_probes_total` (outcome = ok, failed) · `recoveries_total` (outcome = queued, succeeded, failed) · `bmc_power_offs_total` (outcome = success, failed, refused, unreadable) | gauge · counters | Failed members and fencing ([ADR 0013](../adr/0013-fencing-before-restart.md), [ADR 0014](../adr/0014-bmc-power-off-fencing.md)). The worker holding the `replica-supervisor` lease sets `member_failures` each pass. The others report none. |
| Process | `build_info` (component, version, commit) · `provider_info` (mode) · `process_start_time_seconds`; on Linux also `process_cpu_seconds_total`, `process_resident_memory_bytes`, `process_open_fds`, `process_max_fds` | gauges, counter | `/proc/self` at scrape. |

**The outbox relay's sinks.** Alert notifications (topic `alert`) go to the webhook channels. Every other message goes to the sink that `APELORA_OUTBOX_SINK` names: `log`, the default, writes one log line per message. `off` turns the relay off altogether, webhooks included, and the backlog grows.

Per-member load and pool fill are not copied into these families. They are on the Console's Health page and in Incus's own metrics (§4).

## 4. Layers Apelora does not own: collect them directly

### 4.1 Incus servers and instances

Each Incus server exposes `GET /1.0/metrics` in the same text format. It reports CPU, memory, disk, file system and network per instance. It also reports internal figures: member status, roles, running operations, active warnings, storage pool size and use, and daemon uptime. **In a cluster each server reports only the instances it runs, so scrape every server.**

Set-up, from the Incus documentation:

1. Expose only the metrics endpoint on a management address: `incus config set core.metrics_address=<address>:8444` on each server. `core.https_address` would expose the whole API instead.
2. Create a key and a self-signed client certificate for the collector (`metrics.key`, `metrics.crt`) with your usual X.509 tooling. An elliptic-curve key is fine. Keep the key on the collector's host only.
3. Trust the certificate **for metrics only**: `incus config trust add-certificate metrics.crt --type=metrics`. A metrics certificate cannot manage instances or anything else. A leaked collector credential reads numbers and nothing more.
4. Point the collector at `https://<server>:8444/1.0/metrics` on every server.
   - The metrics listener presents the **cluster** certificate, not each member's `server.crt`. Use that certificate as the CA, or pin its public key. OpenSSL 3's `curl --cacert` rejects the self-signed leaf because it is not marked CA:TRUE.
   - A `project` parameter limits the answer to one project. Without it, all projects are reported.

Never turn off metrics authentication (`core.metrics_authentication=false`). Never give the collector Apelora's deploy or admin certificates.

### 4.2 PostgreSQL

Read its statistics views with a dedicated read-only role:

- connections by state (`pg_stat_activity`);
- transactions, rollbacks, conflicts and deadlocks (`pg_stat_database`);
- replication lag per standby (`pg_stat_replication`), and on the standby (`pg_last_xact_replay_timestamp()`);
- WAL archiving successes and failures (`pg_stat_archiver`);
- database and table size;
- long-running transactions.

Apelora's own view of the database is `apelora_db_*` and `apelora_store_errors_total`.

### 4.3 OVN

- On the members that run the central databases, check the health of each database cluster with its cluster status (`ovn-appctl -t <database control socket> cluster/status <database>`). It shows the role, the leader, the term and the connected servers.
- On every member, check that `ovn-controller` runs and is connected to the southbound database. Read the datapath's flow and drop counters.
- Apelora sees OVN only through Incus. Failures of `network.sync` jobs show up as `apelora_worker_job_attempts_total{kind="network.sync",outcome!="succeeded"}`.

### 4.4 SAN and shared storage

- On every member, read the iSCSI or Fibre Channel session state, the multipath path counts, the lockspace state of the lock manager (sanlock) and the watchdog. Use the node agent your collector already uses for host metrics.
- Read pool use from Incus (`incus_storage_pool_used_bytes`).
- Apelora reads the lockspace itself only through the fence probe ([ADR 0013](../adr/0013-fencing-before-restart.md)): to fence a failed member, and to notice an online member that lost its lease. It exports `apelora_member_failures`, `apelora_fence_probes` and `apelora_recoveries` (§3), and raises the alerts `member-unfenced` and `member-storage-lost`.

### 4.5 Image mirrors

Probe each mirror's HTTPS endpoint from inside the site, and watch its disk. Failed pulls appear in Apelora as failed `instance.create` attempts.

## 5. Which signals cover each layer

The layers are those in [connections and scale §1](CONNECTIONS-AND-SCALE.md#1-what-runs-where). The thresholds are starting points. Tune them to the installation.

| Layer | Source | Key signals | Alert when | Runbook |
|---|---|---|---|---|
| Browser (Console, Studio) | control plane | `http_requests_total{status="5xx"}` ratio; `http_request_duration_seconds` p95 for the routes pages load | 5xx above 2 % of requests for 5 min; p95 above 2 s for 10 min | [API outage](../runbooks/api-outage.md) |
| Control plane (API) | control plane `/metrics`; the load balancer's health check | scrape success; `http_requests_in_flight`; `auth_attempts_total{result="error"}`; `authz_denials_total` rate; `http_rate_limited_total`; `identity_key_fetches_total{result="error"}` | scrape fails for 2 min; in-flight above 100 for 5 min; any auth `error` for 5 min; a denial or 429 rate 10 times its weekly normal; key fetch errors for 10 min | [API outage](../runbooks/api-outage.md), [access revocation](../runbooks/access-revocation.md), [troubleshooting](../runbooks/troubleshooting.md) |
| Deployment worker | worker `/metrics`, `/healthz`; control plane queue gauges | `healthz`; `jobs{status="pending"}`; `jobs_oldest_runnable_age_seconds`; `jobs_expired_leases`; `worker_job_attempts_total{outcome=~"failed\|rejected"}`; `worker_lease_lost_total`; `supervisor_last_pass_timestamp_seconds` | liveness fails for 1 min; oldest runnable job waits over 5 min; expired leases for over 2 min; any failed or rejected attempt; supervisor silent for 3 passes (90 s by default) | [troubleshooting](../runbooks/troubleshooting.md), [replica unhealthy](../runbooks/replica-unhealthy.md) |
| PostgreSQL | its statistics views; `apelora_db_*`, `apelora_store_errors_total` | `db_up`; `db_pool_connections{state="in_use"}` versus `max`; `db_pool_acquire_seconds` p95; `store_errors_total`; replication lag; archiving failures | `db_up` is 0 for 1 min; in-use connections above 80 % of max for 10 min; acquire p95 above 0.5 s; any `store_unavailable`; lag above 30 s; any archiving failure | [troubleshooting](../runbooks/troubleshooting.md#the-database), [database backup](../runbooks/apelora-database-backup.md) |
| Incus members | each server's `/1.0/metrics`; Apelora's `incus_*` | `incus_up`, `incus_last_success_timestamp_seconds`; `incus_requests_total{outcome=~"server_error\|unreachable\|auth_error"}`; `incus_request_duration_seconds` p95; `incus_members{status!="Online"}`; from Incus: member status, warnings, running operations | `incus_up` is 0 for 1 min; no success for 5 min; any `auth_error`; p95 above 5 s; a member not Online for 2 min; two members not Online (quorum at risk on three); a certificate within 30 days of expiry | [member failure](../runbooks/member-failure.md), [quorum loss](../runbooks/quorum-loss.md), [member maintenance](../runbooks/member-maintenance.md), [certificates](../runbooks/certificates.md) |
| Instances (modules) | each server's `/1.0/metrics`; Apelora's `applications`, `supervisor_actions_total` | per instance: CPU, memory against its limit, out-of-memory kills, file system free, network errors; `applications{status=~"degraded\|failed\|unknown"}`; `supervisor_actions_total{outcome="queued"}` rate | memory above 90 % of its limit for 10 min, or any out-of-memory kill; file system above 90 % full; an application degraded for 10 min or failed at all; more than 3 supervisor actions per hour on one installation | [replica unhealthy](../runbooks/replica-unhealthy.md), [volumes](../runbooks/volumes.md) |
| OVN | OVN cluster status and controller state on the members; `worker_job_attempts_total{kind="network.sync"}` | database cluster role and leader; controller connected; failed `network.sync` attempts | no leader, or a database server disconnected, for 1 min; a controller disconnected for 2 min; `network.sync` failed with no attempts left | [network incident](../runbooks/network-incident.md) |
| SAN and shared storage | node agent on each member; Incus pool use | sessions and paths per member; lockspace state; watchdog; `incus_storage_pool_used_bytes` against size | a member lost all paths to the LUN; lockspace not joined; pool above 85 % | [volumes](../runbooks/volumes.md); [member failure](../runbooks/member-failure.md#modules-on-shared-storage) |
| Outbox (audit messages, alert notifications to webhooks) | worker `/metrics` of the relay leader | `outbox_oldest_pending_age_seconds`; `outbox_failing`; `outbox_pending` trend; `outbox_deliveries_total{outcome="failed"}` rate | oldest message waiting over 10 min; any failing message for 15 min; pending growing for 30 min; no worker reports the gauges for 5 min (no relay leader, or `APELORA_OUTBOX_SINK=off`) | [troubleshooting](../runbooks/troubleshooting.md#the-outbox-backlog-grows) |
| Backups | `volume_schedule_runs_total`, `volume_last_backup_timestamp_seconds` | failed and `not_configured` runs; age of the newest backup per pool | any failed run; a backup pool's newest backup older than twice its schedule (36 h for a daily one) | [volumes](../runbooks/volumes.md) |
| Image mirrors | HTTPS probe from inside; mirror host disk; Apelora's preflight and `GET /api/v1/image-mirrors` | probe success; disk use; failed `instance.create` attempts | probe fails for 5 min; disk above 85 % | [troubleshooting](../runbooks/troubleshooting.md) |
| Applications (software inside modules) | each module's own metrics endpoint, as its catalog class declares (port, path, format, how to turn it on; [catalog](CATALOG.md), [module ports](MODULE-PORTS.md)); the collector reaches it only through a drawn `mon` → `scrape` connection | the signals each class lists in the Studio inspector (connections, errors, latency, queue depth, replication) | per class; start from the signals the inspector lists | the module's own documentation |
| Apelora's own database backups | `restore-drill-last.json` and `restore-drill-last-verified.json` in the backup directory | age of the last verified restore; drill verdict | no verified restore in 8 days; any failed drill | [database backup](../runbooks/apelora-database-backup.md) |

### Built-in alerts and the collector's alerts

Apelora also raises a small set of **built-in alerts** itself ([design](../design/alerts.md), [runbook](../runbooks/alerts.md)). The worker holding the `alert-evaluator` lease checks twenty-two rules every 30 s against what Apelora already knows: jobs, worker heartbeats, leader leases, supervisor actions, replica health, application status, Incus reachability and members, leases on the shared storage, certificate expiry, volume schedules, the outbox, the restore drill's record, the record of the last Apelora upgrade, the daily check of the audit trail's seals, and the daily check for newer builds of deployed images. It shows the alerts in the Console and sends them to webhooks through the outbox.

- **They do not replace the rows above.** They cannot see what only the lower layers measure: instance memory, OVN, SAN paths, PostgreSQL replication, the API's error ratio. They also stop when no worker runs. Alert on those in your collector.
- **The overlap is intended.** Some rows above and some built-in rules watch the same thing: oldest runnable job, expired leases, member status, certificate expiry, backup age, outbox age. The built-in rule exists so that an installation without a collector still hears about it. With a collector you get both, which is harmless. To route a condition through your collector only, turn the built-in rule off (Console → Alerts → Rules).
- **Watch the watcher from outside.** When no worker evaluates, `apelora_alert_evaluation_duration_seconds` stops growing and `apelora_alerts_firing` disappears. Alert in the collector when no worker reports `apelora_alerts_firing`: the example rule `ApeloraNoAlertEvaluator` below does.
- **Match the drill schedule.** The restore-drill rule defaults to 35 days, for the runbook's monthly drill. The row above asks for 8 days, for weekly drills. Set the rule's threshold to your drill schedule.

### Example alert rules (`infra/observe/alerts.yml`)

The example collector loads these rules. They watch what the built-in alerts cannot report about themselves. Copy them into your own collector and tune the thresholds. They show on the collector's Alerts page. To send them anywhere, add an Alertmanager or your collector's equivalent; the example does not run one.

| Rule | Fires when | Severity | Start with |
|---|---|---|---|
| `ApeloraNoAlertEvaluator` | No worker reports `apelora_alerts_firing`, or no evaluation pass succeeded in 5 min, for 2 min. No worker runs, none holds the `alert-evaluator` lease, its passes fail, or `APELORA_ALERT_EVALUATE_SECS=0`. | critical | [alerts: check that alerts are evaluated](../runbooks/alerts.md#check-that-alerts-are-evaluated) |
| `ApeloraControlPlaneNotReady` | The control plane does not answer its scrape, or `apelora_db_up` is 0 on it, for 2 min: the condition that makes `GET /api/v1/ready` answer 503. | critical | [API outage](../runbooks/api-outage.md#find-which-part-is-down) |
| `ApeloraDatabaseUnreachable` | Any process's `apelora_db_up` is 0 for 2 min. | critical | [API outage: PostgreSQL is down](../runbooks/api-outage.md#postgresql-is-down) |
| `ApeloraChangesWaitForStandby` | A process's `apelora_db_changes_held` is 1 for 30 s: the database's synchronous standby is away, so nothing can be changed and nothing recovers. Apelora's own alerts cannot say it, because raising one is a change that waits too. | critical | [API outage: changes wait for the database's standby](../runbooks/api-outage.md#changes-wait-for-the-databases-standby) |
| `ApeloraDatabasePoolExhausted` | Every connection of a process's pool is in use for 5 min. | warning | [troubleshooting: the database](../runbooks/troubleshooting.md#the-database) |
| `ApeloraSharedCacheAway` | The server in `APELORA_CACHE_URL` has not answered a control plane for 15 min. Pages still work: each control plane reads Incus for itself. | warning | [troubleshooting: the shared cache](../runbooks/troubleshooting.md#the-shared-cache) |
| `ApeloraJobFailuresRising` | Three or more attempts of one job kind failed or were refused in 15 min. | warning | [alerts: jobs are failing](../runbooks/alerts.md#jobs-are-failing) |
| `ApeloraJobsNotClaimed` | The oldest runnable job has waited over 5 min, for 2 min. | critical | [alerts: jobs are waiting too long](../runbooks/alerts.md#jobs-are-waiting-too-long) |
| `ApeloraJobLeasesExpired` | A running job's lease has expired, for 2 min. | warning | [alerts: running jobs lost their worker](../runbooks/alerts.md#running-jobs-lost-their-worker) |
| `ApeloraPlaneStopped` | A worker reports `apelora_worker_plane_stopped` 1 for 1 min: it changes nothing because its plane is not the one recorded in Incus. | critical | [database backup: a worker says its plane is not the one recorded](../runbooks/apelora-database-backup.md#a-worker-says-its-plane-is-not-the-one-recorded) |
| `ApeloraOutboxBacklog` | The oldest undelivered outbox message has waited over 10 min, for 5 min. | warning | [troubleshooting: the outbox backlog grows](../runbooks/troubleshooting.md#the-outbox-backlog-grows) |

Every metric and label a rule names exists in `crates/metrics`: `crates/metrics/tests/alert_rules.rs` checks this in CI, and checks that each rule has a severity, a summary and a runbook section that exists. `up` is the collector's own scrape result. To check the file with Prometheus's own tool (this is not run in CI): `docker run --rm -v "$PWD/infra/observe:/r:ro" --entrypoint promtool prom/prometheus:v3.5.0 check rules /r/alerts.yml`.

## 6. At every size, and without internet access

- **Small installation.** One collector inside the site scrapes the control plane, the worker, every Incus server, PostgreSQL and the members' node agents. At 15–30 s intervals the extra load is negligible.
- **Several sectors, sites or regions.** Each site's collector scrapes only its own site. The `region`, `site` and `sector` labels make roll-ups a plain aggregation. The regional level keeps aggregates. Per-instance series stay in the site, for residency (ADR 0011 §2.6).
- **Disconnected sites** ([ADR 0010](../adr/0010-disconnected-installations.md)). The collector, its storage and its alerting run inside the site. Apelora sends nothing anywhere. There is no push and no telemetry, and metrics are answered only when the collector asks.

## 7. Adding a metric

The steps are in the observability skill (`.agents/skills/observability/SKILL.md`, "Metrics in Apelora today"):

1. Declare the family in `crates/metrics/src/lib.rs` and add it to `FAMILIES`.
2. Record it only at a choke point.
3. Use labels from small fixed sets. Extend the allowed label list in the crate's test only for a new small set.
4. Add a test that the family appears.

## 8. Example collector (`infra/observe`)

The operator's collector stays a **separate program**, and Apelora never vendors it. `infra/observe` is an example, like `infra/serve` and `infra/systemd`. It runs:

- Prometheus for metrics;
- Loki for logs;
- Tempo for traces;
- Pyroscope for profiles, empty until a profiler is added;
- Grafana as the UI;
- Alloy, which tails the JSON logs.

Licences: Prometheus and Alloy are Apache-2.0. Grafana, Loki, Tempo and Pyroscope are AGPL-3.0, run as their own processes and are never linked.

```sh
bash scripts/test-cluster/observe.sh          # plan
APPLY=1 bash scripts/test-cluster/observe.sh  # start on loopback
```

Then start the control plane and the worker with `APELORA_LOG_FORMAT=json`, `APELORA_METRICS_ADDR=127.0.0.1:9470` and `APELORA_OTLP_ENDPOINT=http://127.0.0.1:4318`. Tee their JSON logs into `$APELORA_OBSERVE_LOG_DIR` (default `~/.config/apelora/test-cluster/logs`). Grafana is at `http://127.0.0.1:3000`, with the development login from the compose file. Incus `/1.0/metrics` is still scraped on each member (`metrics.sh`), not through this compose file.

The Studio and the Fabric Console log failures as JSON lines in the browser console, with secret field names redacted. They do not send those lines anywhere.

## 9. Limits of the metrics

- **Pool acquire time is sampled**, once per scrape. The database library offers no hook for every acquire, and a pool wrapper would touch every query. The sample shows a starved pool, but not a short burst.
- **Several API processes** expose the same queue and inventory gauges. Aggregate them with `max`, not `sum`.
- **Rate limiting.** Every 429 is counted per route. A dedicated limiter can add its own reason label when it lands.
- **No request id in metrics.** A request id label would be unbounded. Use the logs to follow a single request ([one design at every size](EVERY-SIZE.md) §2.8).

## Status

Apelora's metrics, logs and optional traces are built. Running the example collector against a real cluster has been done on the lab only.

Evidence:

- Unit tests cover the registry: escaping, histograms, the overflow cap and the label rules.
- Contract tests cover the Incus client's metrics: endpoint templates, outcomes and reachability.
- API tests run against a real PostgreSQL with the mock provider. They check who may scrape, the expected families after a request and a job through the real worker loop, and that no token, name, email address, id or key text appears in the output.
- A worker test covers the listener, and a Console Playwright test runs with a stubbed API.
- `crates/telemetry` tests the OTLP JSON for `request` and `job` spans, including that the same `request_id` shares a trace id.
- `scripts/ci/verify-observe-examples.sh` parses the compose file and the Grafana dashboard, and checks that the collector loads the alert rules. `crates/metrics/tests/alert_rules.rs` checks the rules against the registry. Prometheus's `promtool` (v3.5.0) accepted the rule file and the configuration that loads it when the file was last checked with it, before `ApeloraPlaneStopped` was added; the CI test above covers every rule since. The rules have not fired against a live installation.
- On the four-member lab, `scripts/test-cluster/metrics.sh` collected Incus's `/1.0/metrics` with a `type=metrics` certificate. `core.metrics_address` was `127.0.0.1:8444` on each member, because the lab's server certificates name only loopback. Every member returned 38 families. `/1.0/instances` answered 404 on the metrics listener and 403 on the API. Metrics authentication stayed on.
- On the same lab, `observe.sh` scraped Apelora's `/metrics` into the example collector while Apelora talked to the lab. Prometheus showed its targets up, `apelora_incus_up=1` on the control plane and the worker, and four members Online. Loki held labels from the JSON logs, Tempo held request traces, and the Grafana dashboard `apelora-overview` loaded. Pyroscope runs and stays empty until a profiler is added.

The catalog's Prometheus module deploys, but it scrapes only itself. A cable to another module's `mon` output opens the network path, and the scrape targets are not written into its configuration. It also has no volume, so its history is lost when it is replaced.

What is not yet tested, and the latest results, are in [current state](current-state.md).

## Related

- [Connections and scale](CONNECTIONS-AND-SCALE.md), [one design at every size](EVERY-SIZE.md) ([ADR 0011](../adr/0011-one-design-every-size.md)), [disconnected installations](DISCONNECTED.md) ([ADR 0010](../adr/0010-disconnected-installations.md))
- [Alerts design](../design/alerts.md) and [alerts runbook](../runbooks/alerts.md)
- [Troubleshooting](../runbooks/troubleshooting.md)
