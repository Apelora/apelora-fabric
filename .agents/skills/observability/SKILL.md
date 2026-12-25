---
name: observability
description: Add structured logging, metrics, tracing, health checks, alerting, runbooks, and CI/CD automation to Apelora Fabric components, and define SLOs. Use when building any service, reconciler, or agent, when diagnosing behavior, or when preparing a component for release.
---

# Observability and automation

A component is not done until you can tell, from outside, whether it is healthy and why it is not. Build this in with the component, not afterward.

**Inputs:** the component and its failure modes. **Outputs:** instrumentation in code, dashboards or documented queries, alerts, and runbooks.

## Logging in Apelora today (conventions; the runbook is `docs/runbooks/troubleshooting.md`)

- Both binaries share one setup (`apelora_telemetry::init`, called first in each `main.rs`, before any setting is read): `RUST_LOG` filters (default `info`), `APELORA_LOG_FORMAT=json` for JSON lines with `service` (`control-plane`, `deployment-worker`). Timestamps are RFC 3339, UTC, microseconds. Text has ANSI colour only when stdout is a terminal. A refused setting is logged at error as `startup refused` (`error = %e`) and the process exits 1, so systemd restarts it; a CLI command prints `error: …` to stderr and exits 1. Libraries use `tracing` only and never install a subscriber.

### The convention (follow it in every change)

- **Fields** (snake_case, structured, never formatted into the message): `request_id`, `actor`, `job`, `kind`, `sector`, `application`, `project`, `module`, `member`, `instance` (always `project/name`), `incus_operation` (an Incus operation id), `operation` (an application operation id), `volume`, `failure` (a short reason code such as `wrong`, `unknown`), `client_ip` (a caller's address; never `address`, `client` or `peer`), `error` (`error = %e`; the only name for error text, never `msg`, `reason` or `detail`), `message_id` (outbox ids), durations ending in `_secs`/`_ms`. Inside the job span do not repeat `job`; the span's subject is `resource` (not `target`, which clashes with the JSON line's own `target`). Messages are lowercase plain language with a subsystem prefix (`supervisor: …`, `move: …`, `job: …`, `incus: …`, `sign-in: …`, `storage: …`, `outbox: …`) and never interpolate a value (`"audit: could not record the event"`, with `action` as a field). Storage lines carry `application` and `project`.
- **Levels:**
  - `error`: data or service at risk, or no more retries (a job out of attempts, a move that left an instance stopped, an audit write that failed, `startup refused`).
  - `warn`: degraded, and the operator should look. Logged once when the condition starts or changes, never per request or per pass, and only when the condition exists: a check that finds nothing to report says so at debug (a new database has no group mappings without a source, so `bind_unsourced_mappings` warns only when it leaves some).
  - `info`: lifecycle changes and decisions an operator acts on.
  - `debug`: per-request, per-pass and per-Incus-call detail, and anything an attacker can repeat.
- **Once per episode:** `apelora_telemetry::Episode` (`begins()` → warn, else debug; `ends()` → info that it is over) for one lasting condition (Incus unreadable at metrics refresh, TLS accept errors, handshake drops, the job loop unable to claim, recovery inputs unreadable); `apelora_telemetry::Episodes<K>` per key where the end cannot be seen (refused sign-ins per client address: warn once per ten quiet minutes); `Supervisor::should_report` for conditions per instance or slot (again at most every 10 minutes); the rate limiter's `first` flag and `sessions_auth::Attempts`'s `Limited::first`. An expected wait that should still end at the retry limit is `Outcome::Retry` (logged at info `job: not ready yet`), not `Failed`.
- **Errors:** log once, at the layer that decides what happens next. `ApiError::into_response` does not log: the access line (`api/requests.rs`) is the one line per refusal or failure, with `code` and `error` (the server-side cause from `ApiError::with_detail`, such as the database's text for `store_error`, else the message), at the level `requests::loudness` gives (500 error, other 5xx warn, 401 and 429 debug, other 4xx info, success debug). In background work, log `ApiError::cause()`. The worker logs a database error of a claimed job once inside its span; the loop logs only claim errors. Never use `let _ =`, `.ok()` or `unwrap_or_default()` on a failure that changes what the user sees or what state is in: warn with the error, and where the response can say so, mark it (`ClusterMembersReport::unavailable`).
- **Spans:** request and job spans are the roots. The request span carries `actor` once authentication knows it (`requests::record_actor`). Spawned work uses `.in_current_span()` (JoinSet fan-outs, lease renewal). Jobs are queued with the request id (`enqueue_job_for_request`).
- **Audit versus log:** audit every change, deletion, credential test and read of guest data, in the change's transaction (`identity.directory.checked`, `instance.logs.read`, `application.volume.backup.pruned`; CLI rows carry `osUser`). Logs explain why. Never log secrets; secret-holding structs write `Debug` by hand with `<redacted>` and a test checks `{:?}`. Usernames, emails and IPs are personal data: info only where it is needed (successful sign-ins), failures name the username at debug only, and `docs/runbooks/troubleshooting.md` ("Personal data in the logs") lists them. Log retention is the operator's choice; the `log` outbox sink copies audit actors and targets into the logs.
- **Tests:** `apelora_telemetry::capture` (feature `test-util`, a dev-dependency of both services) captures this thread's lines as JSON; use it to assert a level, a field or a missing field. Exit codes are checked by running the binary (`services/*/tests/startup.rs`).

### More conventions

- **Spans in detail:** the control plane's outermost layer (`api/requests.rs`) gives each request an `x-request-id` (a safe caller value or a UUID), a `request` span (`request_id`, `method`, `path`, `actor`, never the query) and one access line; audit events written during the request get `requestId` in their detail through `audit_scoped`. The worker runs each job in a `job` span (`job`, `kind`, `resource`, `sector`, `request_id` of the request that queued it, `-` for supervisor and scheduler jobs). Spans are error-level so their fields survive `RUST_LOG=warn`.
- **Floods:** a condition that can repeat per request (a rate-limit refusal, a refused credential or password, a dropped TLS handshake, counted in `apelora_tls_connections_dropped{outcome}`) is logged at warn once when it starts and at debug afterwards. The public `/health` is a cached yes/no (`api/health_cache.rs`); the reason Incus is unreachable is logged once per change (`health: Incus is not reachable`) and shown on the signed-in `/system`. Identity providers that stay unreachable are logged when their state changes, not at each one-minute retry.
- **Correlation chain (ADR 0011 §2.8):** request → job → Incus operation. An API handler that queues a job uses `enqueue_job_for_request(…, requests::current().as_deref())` (or sets `NewOperation::request_id`), never plain `enqueue_job`; jobs a job queues inherit `job.request_id`. A job's Incus operations are recorded with `record_operation` (fenced) before waiting and kept in `jobs.incus_operations`; log the operation id at info inside the job span as `incus_operation` (`started operation incus_operation=…`, `move: waiting on the Incus operation`). `GET /api/v1/jobs[/{id}]` returns `requestId` and `incusOperations`; the Console's Operations view shows the request id. Gap: operations the adapter waits on internally (volume copies, backups) are logged at debug only, not listed on the job.
- **Leadership and wake-up lines:** leases `replica-supervisor`, `outbox-relay`, `alert-evaluator` and `job-retention`; `leader: lease acquired|lost` (info), `leader: lease given up for the shutdown` (info), `leader: cannot renew the lease` (warn); `job wake-up: …` warns when the `LISTEN` connection is refused or lost and logs `listening for queued jobs again` at info once back.
- **Logged vs audited:** the audit trail records decisions about people's actions (changes, 403 refusals with their `code`, spent/mismatched approvals as `access.denied`); logs explain why. 401s and `approval_required` are logged, not audited (anyone could flood the trail; an approval request is normal flow). An audit row for a change is written in the change's transaction (`authz::begin`, `audit_scoped(&mut tx, …)`, `commit`): if it fails, the change rolls back and the request answers `store_error`. Rows for events that change nothing (refusals, failed sign-ins, exports) go through `audit_alone`; where that must not fail the request, wrap it in `authz::audit_failed`, never `let _ =`. Each audit row also writes an outbox message; the worker's relay logs `outbox: message` (info, `message_id`, topic, action, outcome, actor, `audit_target`; never the detail; for topic `audit.sealed` the `seal`, `last_event` and `digest` instead, ADR 0031) and `outbox: delivery failed; will retry` (warn).
- Errors that reach clients name a next step and never carry raw database text (`store_error` names the request id; the log line has the detail). Incus adapter errors name the request (`GET /1.0/…`, query limited to naming parameters by `client::loggable`) and the HTTP status.
- **Never log** tokens of any kind, join secrets, certificates or keys, passwords, the `Authorization` header or request bodies; log the credential *kind*. Code scanning judges by name, so a logged setting name or path is named for what it holds (`cert_path`, not `cert`); `cargo test -p apelora-telemetry --test sensitive_logging` checks it (see `security-review`). Values from an unverified token are passed through `apelora_identity`'s `shown` (no control characters, bounded).

## Support bundle and effective settings (built 2026-10-21)

- `GET /api/v1/support-bundle` (`api/support.rs`, permission `support.bundle`): a tar written by hand (ustar, no dependency), streamed, audited as `support.bundle.downloaded` before the first byte. Parts are built from allow-listed fields and reuse the handlers (`admin::system`, `fabric_health::components`, `preflight`, `metrics::snapshot`); a part the caller may not read is listed under `omitted` in the manifest. Jobs go in without their request body. The control plane keeps no log lines in memory, so the bundle says where to find them (`logs/README.txt`); do not add a log store for it.
- Everything written into a bundle passes `settings::scrub` (Apelora tokens, PEM blocks, bearer values, JSON web tokens, URL passwords). A new part keeps to listed fields *and* goes through `json_part`/`text_part`; the test plants secrets in every source.
- `GET /api/v1/settings` (`api/settings.rs`, `cluster.view`): `SETTINGS` lists every setting the services read with its default and whether its value may be shown; `every_setting_the_services_read_is_listed` fails for a new `APELORA_*` name that is missing. Values come from the start-up snapshot (`AppState::with_environment`), shown only when listed `shown`, the name does not look secret (`secret_name`) and `scrub` leaves the value unchanged. Never mark a key, certificate path or URL with credentials as shown.

## Logging (target practice)

- **Structured JSON**, one event per line. Required fields: `ts`, `level`, `component`, `msg`, `request_id`; add `resource_id`, `node_id`, `job_id`, `tenant_id`, `actor` where relevant.
- Log **state transitions and decisions** (job started/finished, reconcile chose action X because Y, node connected/disconnected, auth failure), not every function call.
- Levels: `error` = needs a human; `warn` = degraded but handled; `info` = significant transitions; `debug` = off by default.
- **Never log** secrets, tokens, passwords, private keys, Incus client certificates or full instance configs, or full request bodies of imports. Redact by default; test redaction.
- Rust: `tracing` + `tracing-subscriber` JSON layer, spans per request and per reconcile cycle. TypeScript: a small logger wrapper; no stray `console.log` in committed code.
- Aggregate logs centrally; keep retention aligned with the capacity estimate and privacy needs.

## Metrics in Apelora today (design: `docs/architecture/MONITORING.md`)

- **One registry, no dependencies:** `crates/metrics` (`apelora-metrics`). Every family is a `static` in `crates/metrics/src/lib.rs` and listed in `FAMILIES`; `render()` writes the text exposition format (OpenMetrics when the collector's `Accept` asks for it). Constant labels `region`, `site`, `sector` (`APELORA_REGION/SITE/SECTOR`, validated, default `default`) are added to every series at render time.
- **Endpoints:** control plane `GET /metrics` behind `fabric.metrics.read` (gate in `GATES`, built-in role Metrics Reader for the collector's service identity); optional unauthenticated listener `APELORA_METRICS_ADDR` (off by default); worker listener `APELORA_WORKER_METRICS_ADDR` (default `127.0.0.1:9471`, `/metrics`, `/healthz` and `/readyz` only). `GET /api/v1/monitoring` feeds the Console's Administration → Monitoring panel.
- **Logs and traces:** `crates/telemetry` installs the subscriber both binaries share (`RUST_LOG`, `APELORA_LOG_FORMAT=json`). `APELORA_OTLP_ENDPOINT` (off by default) posts `request` and `job` spans as OTLP/HTTP JSON to a Tempo or collector inside the site. Studio and the Fabric Console write JSON lines in the browser console and redact secret field names; they never send those lines off the origin.
- **Example collector:** `infra/observe` (Prometheus, Loki, Tempo, Pyroscope, Grafana, Alloy), started with `scripts/test-cluster/observe.sh`. Separate processes, never linked. Metrics stay pull; traces are opt-in push to loopback. Its alert rules are `infra/observe/alerts.yml` (MONITORING.md "Example alert rules"); `crates/metrics/tests/alert_rules.rs` fails on a metric or label the registry does not expose, a rule without severity, summary or description, or a runbook section that does not exist. Renaming a family means updating the rules.
- **Adding a metric:**
  1. Declare it in `crates/metrics/src/lib.rs` (name `apelora_<area>_<what>`, unit suffix `_seconds`/`_bytes`, counters without `_total`; the writer adds it), and add it to `FAMILIES`.
  2. Record it at a **choke point** only: request middleware (`api/requests.rs`), authentication (`api.rs`), `authz::forbidden`, the job runner (`deployment-worker/src/lib.rs`), the supervisor loop, the storage schedule, the Incus client (`incus-adapter/src/client.rs::call`), or a scrape-time reader (`api/metrics.rs`, `persistence/src/monitoring.rs`). Never per request against PostgreSQL or Incus: scrape-time reads are cached (15 s database, 30 s inventory).
  3. Add a test that the family appears with the expected labels (`api/metrics_tests.rs`, `deployment-worker/src/metrics.rs`).
- **Cardinality rules:**
  - Label values come from small fixed sets: route templates (`MatchedPath`, never the URI), Incus endpoint templates (`endpoint_template`), status classes (`status_class`), outcome classes, catalogue permission ids (others become `other`), and job kinds (`job_kind_label`).
  - Never use a name, id, path, user, email address, token, certificate or error text as a label value.
  - A new label *name* must be added to the allow-list in the crate's test `no_family_is_labelled_by_an_identifier`. Add it only when its values are a small fixed set.
  - Each family keeps at most `MAX_SERIES` (1,000) label sets; extra ones are counted under `_overflow`. Seeing `_overflow` is a bug to fix.
- **Whole-state gauges** (members by status, jobs by kind) use `Gauge::replace`, so a state that disappears is not kept at its last value.
- **Outbox:** `apelora_outbox_pending`, `apelora_outbox_oldest_pending_age_seconds`, `apelora_outbox_failing` (set by the `outbox-relay` lease holder each pass, cleared with `replace([])` on the others) and `apelora_outbox_deliveries{topic,outcome}`. The `topic` label is allowed because topics are names from code; values go through `apelora_metrics::topic_label` (anything unexpected becomes `other`).
- **Tests and global gauges:** families are process-wide statics and `sqlx::test`s run in parallel, so assert on what the function returns, and check a family's presence in the listener test (`deployment-worker/src/metrics.rs`).
- **Lower layers** (Incus `/1.0/metrics` with a metrics-only certificate, PostgreSQL statistics views, OVN cluster status, SAN paths) are collected directly by the operator's collector. Do not proxy them through Apelora. Incus metrics REAL INCUS TESTED 2026-10-23 (`scripts/test-cluster/metrics.sh`): `type=metrics` certificate, every member scraped, that certificate cannot list instances.
- **Several API processes** expose the same queue and inventory gauges: aggregate them with `max`.

## Metrics (target practice)

Measure at three levels:

| Level | Examples |
|---|---|
| Host/process | CPU, memory, disk I/O, file descriptors, open connections |
| Component | API rate/errors/duration (RED), queue depth and oldest age, reconcile duration and backlog, node heartbeat age, cache hit rate, replication lag |
| Product/business | assemblies deployed, deploy success rate, time to running, active users |

- Use the **RED** method for services (Rate, Errors, Duration) and **USE** for resources (Utilization, Saturation, Errors).
- Histograms for latency (not averages); label cardinality kept low (never label by user id or resource id).
- Expose metrics in the standard text exposition format; authenticated on the API address by default, an unauthenticated listener only on loopback or a management network.

## Tracing

- Propagate a trace/request id from Studio through Controller to Node (W3C `traceparent`). Use OpenTelemetry in Rust and the browser.
- Sample sensibly (always trace errors and slow requests).

## Built-in alerts in Apelora today (design `docs/design/alerts.md`, runbook `docs/runbooks/alerts.md`)

- **Rules are code** (`apelora_domain::alerts::RULES`: id, title, unit, comparison, default threshold with bounds, duration, severity, source, runbook anchor); operators change only parameters (`alert_rule_settings`). A new rule needs: the rule entry, a fact query in `persistence::alerts` (or an existing read), its `Findings` in `deployment-worker/src/alerts.rs::gather`, a runbook section whose anchor matches `runbook`, and a test. Never `Observed(empty)` when the source could not be read: return `Unavailable` so open alerts are kept, or `NotConfigured` when the installation has not set the source up.
- **Evaluator:** the worker holding the `alert-evaluator` lease, every `APELORA_ALERT_EVALUATE_SECS` (30). Facts are gathered first, then one fenced transaction writes every transition (`transition()` in the domain: pending → firing after the duration, firing → resolved after staying clear for the duration), one outbox message (topic `alert`) per enabled channel for fired/resolved outside a silence, and the evaluator row. Alert states are not audit rows (mutable observations); people's actions on them are audited.
- **Delivery:** `webhook::Routed` sends `alert` messages to `WebhookSink` (HTTPS only, no redirects, 3/5 s timeouts, `Apelora-Signature: v1=` HMAC-SHA256 over `timestamp.body`, secret read from the `APELORA_ALERT_SECRET_*` variable the channel names), everything else to the configured sink. Errors never carry the URL (`without_url()`) or the response body. A channel's state is read from its outbox rows (`channel_deliveries`), not written by the relay.
- **Metrics:** `apelora_alerts_firing{severity}` (leader only; `replace([])` on others), `apelora_alert_evaluation_duration_seconds{result}`; deliveries in `apelora_outbox_deliveries{topic="alert"}`.
- **Failed members (ADR 0013):** `apelora_member_failures{state=waiting|fenced}` (supervisor leader, `replace`), `apelora_fence_probes{outcome}`, `apelora_recoveries{outcome=queued|succeeded|failed}`; rule `member-unfenced` (open failure, not fenced, instances waiting, 300 s); log prefix `recovery:`.

## Health, SLOs, alerts

- `/healthz` = process alive; `/readyz` = dependencies reachable and ready for traffic. Orchestrators use both. In Apelora (2026-12-10): control plane `GET /api/v1/health` (liveness, for people) and public `GET /api/v1/ready`; worker `GET /healthz` and `GET /readyz` on its listener. Readiness = the database answers `SELECT 1` within 2 s (`apelora_persistence::monitoring::DatabaseProbe`, asked at most every 2 s whatever the probe rate) and the process is not stopping; otherwise 503 `not_ready` with a fixed short message, the database's error logged once per episode, and the access line for `not_ready` at debug (probes repeat every few seconds). Incus is deliberately not part of readiness.
- **Stopping:** the control plane handles SIGTERM and Ctrl-C (`main.rs` `stop_signal`): `AppState::begin_stopping` (readiness 503, sessions closed with `server-stopping`, no new session), axum's graceful shutdown bounded by `DRAIN` (20 s), then `sessions_closed`, then the embedded development worker through `apelora_deployment_worker::serve`'s shutdown future; exits 0 within the unit's `TimeoutStopSec=30`. A new stop step must fit that budget.
- Define SLOs per user-visible journey (e.g. "99% of deploys reach running within 5 min"), with an error budget.
- Alert on **symptoms users feel** (failed deploys, stale nodes, SLO burn rate); use resource alerts only as supporting signals. Every alert has an owner and a runbook.
- Runbooks in `docs/runbooks/<alert>.md`: meaning, impact, first checks, mitigation, escalation.

## Automation (CI/CD)

- On every push and PR: format, lint, type-check, unit and component tests, Rust `fmt/clippy/test`, license check, dependency audit, secret scan, dependency review.
- On merge: build, test, SBOM, tag, publish artifacts reproducibly; signed releases.
- Infrastructure and deployment as code; the same scripts for every site.
- Pin tool and action versions; keep builds hermetic where possible.

## Checklist before calling a component done

- [ ] Structured logs with request/resource ids; secrets redaction tested
- [ ] RED/USE metrics exposed; queue depth and lag measured if applicable
- [ ] `/healthz` and `/readyz` implemented and tested
- [ ] At least one SLO and one symptom alert with a runbook
- [ ] Traces connect across Studio → Controller → Node
- [ ] CI covers the component
- [ ] No sensitive data in telemetry

## Acceptance criteria

A reviewer can answer from telemetry alone: Is it up? Is it slow? Is it failing, for whom, and why? What changed recently?
