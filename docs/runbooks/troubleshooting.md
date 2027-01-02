# Troubleshooting with logs and the audit trail

Use this page when something in Apelora failed and you need to know why. It shows which log lines to look for, how to follow one request from the API through the worker to Incus, how to retry or cancel a job, and what to hand over when you ask for help.

## Before you start

- You can read the logs of both services, `apelora-control-plane` and `apelora-deployment-worker`. Each writes one line per event to standard output, so your service manager holds them (for example `journalctl -u apelora-control-plane`).
- To read the audit trail you need the `audit.read` permission. To see jobs you need `cluster.view`, `application.view` or `instance.manage`.
- For JSON logs, `jq` helps.

Two records answer different questions:

| Record | Where | It answers |
|---|---|---|
| The logs | Standard output of each service | **Why** something happened |
| The audit trail | Fabric Console → **Audit log**, or `GET /api/v1/audit` | **Who** asked for it, and what was decided. It is append-only. |

## Choose what is logged

`RUST_LOG` selects what each service writes. Without it, both log at `info`. It takes comma-separated `target=level` pairs, and the most specific one wins.

| Goal | `RUST_LOG` |
|---|---|
| Normal operation | unset, or `info` |
| Every API request with its status and latency | `info,apelora_control_plane::api::requests=debug` |
| Why the API refused something (the code and message of every 4xx) | `info,apelora_control_plane=debug` |
| Every Incus request (method, path, status, latency) | `info,apelora_incus_adapter=debug` |
| Worker decisions (lifecycle steps, moves, supervisor skips) | `info,apelora_deployment_worker=debug` |
| Only problems | `warn` |
| Database driver detail | add `sqlx=debug`. This is verbose: it logs every statement. |

An invalid `RUST_LOG` is reported on standard error, and the service then logs at `info`.

`APELORA_LOG_FORMAT` chooses the line format. The default, `text`, is meant for a terminal: it is coloured only when standard output is a terminal, so the journal and log files get no colour codes. Set it to `json` when you ship logs to a log store. Each JSON line holds `timestamp`, `service` (`control-plane` or `deployment-worker`), `level`, `target`, `fields` (the `message` and the structured fields) and `span` (the request or job the line belongs to).

Every line starts with its time in RFC 3339, in UTC, with microseconds, for example `2026-12-10T09:30:00.123456Z`.

The same field names are used everywhere: `request_id`, `actor`, `job`, `kind`, `application`, `project`, `module`, `member`, `instance` (always `project/name`), `incus_operation` (an Incus operation id), `operation` (an application operation id), `volume`, `client_ip` (the caller's address), `error` (the error text) and durations ending in `_secs` or `_ms`.

## Follow one request

Every API response carries an `x-request-id` header. The same id is on every log line written while the request was handled, and in the detail of every audit event it recorded. Use it to follow a request end to end.

1. **Find the request id.** Take it from the browser's network panel (the `x-request-id` response header), or from the error message: a `500 store_error` names it.
2. **Set it in your shell.**

   ```sh
   ID=3f2a9c1e-0000-4000-8000-000000000000
   ```

3. **Search the control plane's log for it.** For text logs, `grep "request_id=$ID"`. For JSON logs, `jq --arg id "$ID" 'select(.span.request_id==$id)'`. You should see the lines from the `request` span, with the method and the path.
4. **Find the audit event.** In **Audit log**, look for the event whose detail has `requestId` equal to the id. For a request that queued work, the event is `<kind>.requested`, `application.deploy.requested` or `application.<action>.requested`. For a single job, its detail also has `jobId`.
5. **Find the job.** In the Fabric Console, open **Operations**. The request id is shown under the change, with a copy button. Through the API, `GET /api/v1/jobs` and `GET /api/v1/jobs/{id}` return `requestId`. An application start, stop or restart queues a coordinating `application.operation` job, and every instance job it queues carries the same request id.
6. **Search the worker's log for the job.** Worker lines carry a `job` span with the job id and the request id, so the same `grep` or `jq` command finds them.
7. **Find the Incus operation.** On the job, `incusOperations` lists every Incus operation it started, oldest first. `incusOperation` is the one the current attempt is still waiting on. On a cluster member, run `incus operation show <operation id>` to see what Incus did.
8. **If Incus no longer knows the operation,** it has forgotten it: Incus drops finished operations after a while. The id stays recorded in Apelora.

See Details for the request id rules, the `job` span's fields, and the database query that does step 5.

## Common problems and the lines to look for

Find what you see in the first column. Log lines are shown as the service writes them.

### Cannot sign in

| What you see | Why | What to do |
|---|---|---|
| `WARN credential refused client_ip=… credential="identity-provider token" issuer=… code="invalid_token" error=…` | The identity provider's token did not match. The `error` says what. The first refusal from an address is a warning; more from it within ten minutes are at debug, so set `RUST_LOG=info,apelora_control_plane=debug` to see each one. | Read the error; see the next three rows. |
| … `the token was issued by a different identity provider (https://id.example/realms/x; expected https://id.example/realms/main)` | The issuer differs, often by a trailing slash or another realm. | Make the configured issuer match the token's exactly. |
| … `the token is not meant for this API (audience apelora-console; expected one of apelora-api)` | The provider puts the client id in the audience, not the API's identifier. | Configure the provider to put the API's identifier in the audience, or change the expected audience. |
| … `signed with a key the identity provider does not publish (key id …)` | The provider rotated its keys. Apelora re-reads them at most once a minute. | Wait a minute and try again. |
| `credential="API token" …` `the API token is unknown, revoked or expired` | The API token is not valid. | Use a valid token, or create a new one. |
| `legacy API tokens are disabled` | `APELORA_LEGACY_TOKENS` is `disabled`, and the caller used an `apl_` token. | Sign in, or use a personal or service token. |
| `request refused status=403 code="account_disabled"` | The person's account is turned off. It is also audited as `auth.refused`. | An administrator re-enables the account, if that is intended. |
| `WARN sign-in: password refused client_ip=… failure="wrong"` (`unknown`, `disabled`, `locked` or `code`) | A local or directory password was refused, or with `code` the password was right and the second factor was not. Somebody else may then know that password. Like refused tokens, the first from an address is a warning and the rest are at debug. The username is only in the debug line and in the audit event `auth.password.failed` or `auth.directory.failed`. | Look the attempt up in **Audit** to see which account it was for. |
| `WARN sign-in: attempts limited for this address client_ip=… retry_after_secs=…` | Ten password attempts from one address in a minute. Said once while it lasts. | Wait the time given, or find out who is guessing. |

### The identity provider is not reachable

| What you see | Why | What to do |
|---|---|---|
| `WARN identity provider not reachable: its tokens are refused until it answers (retried every minute) provider=… issuer=… error=…` | At start, or after a change, the provider did not answer. Its tokens are refused until it does. Apelora retries every minute. | Check that the provider is up and reachable from the control plane. |
| `WARN identity provider does not answer: its tokens are checked with the keys read before (retried every minute) provider=… error=…` | It answered before and does not now. Tokens it already issued keep working. It no longer counts as a way in when you turn another way off. | Check that the provider is up and reachable from the control plane. |
| `INFO identity provider accepted for sign-in` | It answers again. | Nothing. |
| `WARN sign-in settings could not be read; this process keeps the ones it has error=…` | The database did not answer. Apelora tries again every few seconds. | Check the database. `INFO sign-in settings could be read again` follows once it is back. |
| `WARN saved sign-in settings could not be read: only the environment's identity provider is accepted until they are` | The same, while the control plane started. API tokens are refused meanwhile, because they may have been turned off. | Check the database. |
| `WARN cannot listen for changed sign-in settings: a change made by another control plane process takes up to a minute to apply here` | The listening connection was refused. With a connection pooler in transaction mode there is no warning, and changes made by another process still take up to a minute. | Connect the control plane directly, or through the pooler in session mode. |

### Incus is unreachable or refuses Apelora

| What you see | Why | What to do |
|---|---|---|
| The API answers `502 incus_unreachable`, `incus_authentication` or `incus_api_error`. The access log line is `WARN request failed code="incus_unreachable"`, and the message names the Incus request, for example `cannot reach the Incus server: GET /1.0/instances?recursion=1&all-projects=true: … Connection refused` | Apelora could not reach Incus, or Incus refused the request. | Check that Incus runs and that the control plane can reach it. |
| `HTTP 401` or `HTTP 403` in the message | Incus does not trust the client certificate, or does not allow it in the project. | See [the deploy identity cannot see its project](deploy-identity.md) and [rotate Apelora's Incus certificates](certificates.md). |
| `HTTP 502 with a reply that is not from the Incus API` | Something between Apelora and Incus answered instead of Incus, such as a proxy or a load balancer. | Check the network path to Incus. |
| With `RUST_LOG=info,apelora_incus_adapter=debug`: `DEBUG incus: response request="GET /1.0/…" status=200 latency_ms=12` | One line per Incus call. | Use it to see which call fails. |
| `incus: request not sent or not answered`, with the cause chain | The request failed before Incus answered: TLS verification, DNS, or a timeout. | Fix the cause the chain names. |

### `429 rate_limited` (too many requests)

The answer carries `Retry-After` (in seconds) and the code `rate_limited`. The first refusal while a limit is spent is logged at warn, in the request's span, with its request id and never a token:

`WARN rate limit: refusing requests limit="public" client_ip=203.0.113.7 actor="-" retry_after_secs=1`

Later refusals are logged at debug, so a flood of requests does not flood the log.

| What you see | Why | What to do |
|---|---|---|
| `limit="public"` | One address called the public routes (`/health`, `/sign-in`, the OpenAPI document, the terminal websocket) or sent requests without a token too often. A load balancer probing `/health` every 2 s uses 30 a minute. | Probe less often, or raise `APELORA_RATE_LIMIT_PUBLIC_*`. |
| `limit="failed-sign-in"` | Different tokens from this address were refused repeatedly. The same refused token counts once a minute, so one page left open does not cause this. Until the bucket refills, every request with a token from that address is refused before the token is checked. | Look for the `credential refused` lines before it. The settings are `APELORA_RATE_LIMIT_FAILED_AUTH_*`. |
| `limit="writes"` with `actor=user:…`, `service:…` or `token:…` | One caller sent many changes, typically a script in a loop. | Slow the caller down, or raise `APELORA_RATE_LIMIT_WRITES_*`. |
| Every browser is limited at once | The control plane sits behind a proxy on another host and sees only the proxy's address. The start-up warning `APELORA_BEHIND_PROXY is set without APELORA_TRUSTED_PROXIES` says so too. | Set `APELORA_TRUSTED_PROXIES` to the proxy's address. |

Refused password sign-ins have a limit of their own per address: ten at once, then one every six seconds. Correct ones do not count. Its line is `WARN sign-in: attempts limited for this address`.

Sign-in attempts, refused credentials and image look-ups are counted over all control plane processes, in the database. The public limit and the limit on changes are counted in each process, so with several processes a caller can get that many times more. The settings and their defaults are in Details.

### The control plane refuses to start (listening and TLS)

| What you see | Why | What to do |
|---|---|---|
| `refusing to serve plain HTTP on 0.0.0.0:8080: bearer tokens would cross the network unencrypted …` | `APELORA_API_ADDR` is not a loopback address, and no TLS is set up. | Do one of three things: set `APELORA_TLS_CERT` and `APELORA_TLS_KEY` (PEM files); or put a TLS-terminating proxy in front (`infra/serve/apelora.conf`) and set `APELORA_BEHIND_PROXY=1` and `APELORA_TRUSTED_PROXIES`; or listen on `127.0.0.1`. |
| `APELORA_TLS_CERT is set but APELORA_TLS_KEY is not`, or the reverse | Only one of the pair is set. | Set both, or neither. |
| `APELORA_TLS_CERT (/path): cannot read a PEM certificate chain: …` or `APELORA_TLS_KEY (/path): cannot read a PEM private key: …` | The file is missing, the service user cannot read it, or it is not PEM. | Fix the file or its permissions. |
| `APELORA_TLS_CERT/APELORA_TLS_KEY do not form a usable pair` | The key does not belong to the certificate, or its type is not supported. | Use the matching key. |
| `APELORA_BEHIND_PROXY must be 1 … or 0`, `APELORA_TRUSTED_PROXIES: "…" is not an address or CIDR range`, `APELORA_RATE_LIMIT_… must be a whole number …` | A setting could not be read. | Correct the value. |
| `control plane listening … tls=true` | It started and serves HTTPS. | Nothing. |
| A client cannot connect over TLS | Failed handshakes are logged at debug only, as `tls: handshake failed`. | Set `RUST_LOG=info,apelora_control_plane=debug` to see them. |

### `/health` says Incus is not connected, but not why

The public `GET /api/v1/health` says only whether Incus answered. It asks Incus at most every 15 s.

| Where | What it adds |
|---|---|
| Fabric Console → **Administration** → **System**, or `GET /api/v1/system` (signed in, `cluster.view`) | The reason and the versions |
| The control plane's log | `WARN health: Incus is not reachable error=…` once when Incus stops answering, and `INFO health: Incus is reachable again` when it is back |

### A job fails or keeps being retried

Worker lines for a job sit in a `job{job=… kind=… target=…}` span.

| What you see | Why | What to do |
|---|---|---|
| `INFO job: claimed attempt=2 max_attempts=5 priority=normal waited_secs=3` | A worker started an attempt. `priority` is `recovery` or `normal`; `waited_secs` is how long the job waited to be claimed. | Nothing. |
| `INFO job: running up to this many jobs at once; the last slot is kept for recovery slots=4 sector_jobs=2 kind_jobs=…` | The worker started with these limits ([jobs settings](../architecture/SETTINGS.md#jobs)). | Nothing. |
| A job stays `pending` while workers are running | Each worker runs at most `APELORA_WORKER_JOBS` jobs and leaves its last free slot to recovery jobs. An ordinary job also waits while the worker runs as many of its kind (`APELORA_WORKER_KIND_JOBS`: one move, backup, restore, export and import, and two package installations, at a time by default) or of its registered sector (`APELORA_WORKER_SECTOR_JOBS`) as it may, and any job waits while another job works on the same instance, volume or application network. | Look at what the workers run: `apelora_worker_jobs_running` and the running jobs on **Operations** in the Fabric Console, filtered by state. If the queue is long for good, raise `APELORA_WORKER_JOBS` or add a worker. |
| `WARN job: attempt failed; will be retried attempt=2 max_attempts=5 retry_in_secs=4 error=…` | The attempt failed. The job is retried with exponential back-off, at most 300 s apart. | Read `error`. |
| `ERROR job: failed; no attempts left`, or `ERROR job: rejected; retrying cannot help` (for example, the instance is not Apelora's) | The job is now `failed`, and `last_error` holds the reason. | Fix the cause, then [retry it](#retrying-and-cancelling-a-job). |
| Just before that: `WARN incus: operation failed operation=… error=…` | Incus itself reported the failure. | Read Incus's error. |
| Just before that: `incus: operation still running when the wait ended` | The Incus operation is slower than the wait. | Nothing: the next attempt waits on the same operation. |
| `INFO network: not everything has an address yet; the sync is retried` | Normal while instances start. | Nothing. |
| A `network.sync` job ends `failed` with `waiting for …` | An instance never got an address. Instances that were stopped through Apelora are not waited for. | Look at that instance. |
| `ERROR job: database error while running the job` | PostgreSQL was unavailable. | Nothing: another attempt takes the job over once its 30 s lease expires. |
| `WARN job: stopped working on it (another worker holds it now)` | This worker lost the job's lease, after a pause longer than the lease. | Nothing: the other worker's result counts. |
| `WARN job: stopped; this worker no longer holds the job's lease, so it sends no further change to Incus and records no result stage=… reason=…` | The worker stopped the job at once. With `stage=renew` or `stage=before_change`, another worker had taken the job over: the renewal, or the check the worker makes just before each change to Incus, found it. With `stage=expired`, the worker could not renew the lease (usually PostgreSQL was unreachable) before it ran out. | Nothing for `renew` or `before_change`: the other worker's result counts. For `expired`, see [The database](#the-database); the job is taken over once its lease has expired. |
| `WARN job: could not renew the lease; trying again until it runs out` | A renewal failed, usually because PostgreSQL did not answer. The worker tries again every second. Until a renewal succeeds, it sends no change to Incus for this job. | Nothing if `INFO job: the lease is renewed again` follows. Otherwise see the line above. |
| A job attempt fails with `the change was not sent to Incus: this worker could not confirm that it still holds the job` | The check just before a change to Incus could not reach PostgreSQL, so the change was not sent. The attempt is retried like any failure. | Nothing, unless it repeats: then see [The database](#the-database). |
| `ERROR job: failed; its workers stopped without a result on every attempt lost=…` | Each attempt's worker stopped without a result: it crashed, was killed or lost the database. A lost worker uses up an attempt, so the job is not claimed again for ever. `last_error` says how many times. | Look in the log of the workers that ran it, around the time of each attempt, for the crash. Fix that, then [retry it](#retrying-and-cancelling-a-job). |
| `ERROR job: the handler panicked; the attempt counts as failed panic=…` | A bug in the worker. The worker carries on, and the job is retried like any failed attempt. | Report it with the `panic` text and the job id. |
| `INFO job: the worker is stopping; letting the job finish`, then `INFO job: handed back to the queue; another worker can take it at once` | The worker was stopped (SIGTERM or Ctrl-C) while running the job, and the job did not finish within 20 s. The attempt is not counted. | Nothing: another worker, or this one after its restart, takes the job over. It first waits on any Incus operation the job had started. |
| An operation ends `failed` with `not finished 24 h after the operation was requested` | A phase was still waiting a day after the operation was requested. Its unfinished instance jobs are cancelled. | Find out why those instance jobs did not finish (their own errors, no worker running), then request the operation again. |

### An operation (start, stop, restart) reports a failed phase

| What you see | Why | What to do |
|---|---|---|
| `WARN operation: phase failed; later phases skipped operation=… phase=0 action=start instance=apelora/shop-db-01-r1 reason=…` | One phase failed, so the later phases did not run. The coordinating job still ends `succeeded`: the operation records the failure, not the job. | Read the operation: `GET /api/v1/applications/{name}/operations/{id}`. |
| `WARN operation: cannot read the instance from Incus to confirm its state; looking again` | The phase waits instead of guessing. | Check that Incus answers. |

### Queued jobs start only after a delay

When a job is queued, PostgreSQL wakes the workers (`NOTIFY apelora_jobs`). Workers also check every 2 s in any case. So a job that starts about 2 s late means the wake-up is not working.

| What you see | Why | What to do |
|---|---|---|
| `WARN job wake-up: cannot listen for queued jobs; checking for work on the idle interval until it can` (at start), or `WARN job wake-up: the listener failed; …` | The listening connection was refused or lost. | Check the worker's database connection. `INFO job wake-up: listening for queued jobs again` follows once it is back. |
| `WARN job wake-up: the listener's connection dropped and was re-established; checking for work now` | A connection reaper or a database restart cut the connection. | Nothing, unless it repeats. |
| Jobs are always about 2 s late, with no warning | A connection pooler in transaction mode sits between the worker and PostgreSQL. It does not deliver notifications. | Connect the worker directly, or through the pooler in session mode. |

### A terminal session does not open or end

| What you see | Why | What to do |
|---|---|---|
| `WARN sessions: the records of open sessions cannot be kept; a session ended through another control plane process goes on until they can` | The database did not answer the process that serves sessions. | Check the database. `INFO sessions: the records of open sessions are kept again` follows once it is back. |
| `WARN sessions: the record of an ended session could not be removed` | The session ended, and the database did not answer. | Nothing. It leaves the list after 45 seconds. The audit trail can get a second `session.close` for it, with the reason `process-gone`. |
| `WARN sessions: an open session had no record and was ended` | The database was restored to an earlier state, or the record was removed. | Open the session again. |
| `WARN session refused: its record names no program Apelora offers` | Two releases of the control plane that offer different programs run side by side, or the record was changed by hand. | Finish the upgrade. If no upgrade is running, find out who can write to the database. |
| `WARN sessions: old records could not be removed; trying again in ten minutes` | The database did not answer. | Check the database if it repeats. |
| A session stays on the Sessions page after a control plane process crashed | Nobody reports it any more. | Nothing. It leaves the list after 45 seconds. After ten minutes the audit trail gets its `session.close`, with the reason `process-gone`. |

### The supervisor does not restore something

Only one worker supervises: the one holding the `replica-supervisor` leader lease. The others skip their passes (at debug: `another worker holds the leader lease`).

1. **Find the leader.** Look for `INFO leader: lease acquired; acting as the leader lease=replica-supervisor holder=<worker> generation=<n>` and `INFO leader: lease lost …`. In the database: `SELECT holder, generation, expires_at FROM leader_leases`.
2. **If you run several workers,** give each a distinct `APELORA_WORKER_ID`, so the holder names the process.
3. **Read the lines in the table below.**

A holder that stops renewing is replaced 15 s after its last renewal. A worker that stops cleanly (`systemctl stop`, SIGTERM or Ctrl-C) gives its leader leases up at once (`INFO leader: lease given up for the shutdown`), and another worker takes each role over at its next renewal, within 5 s. So expect up to 5 s after a clean stop, or 15 s after a crash, plus one supervision interval before a new leader acts.

| What you see | Why | What to do |
|---|---|---|
| `WARN supervisor: pass stopped by a refused write` | A leader that stalled past its lease tried to write after another worker took over. Nothing was written. Normal after a long pause, such as a suspended VM or a database outage. | Nothing: the new leader's next pass acts instead. |
| `WARN leader: cannot renew the lease; writes stay fenced until it is renewed` | The database is not reachable. The supervisor writes nothing until it is. | See [The database](#the-database). |
| `WARN supervisor: instance is missing, stopped or was never finished; only stateless replicas are restored automatically (repeated at most every 10 minutes)` | The instance belongs to a singleton or stateful module, which the supervisor does not restore. Logged again when the state changes, otherwise at most every 10 minutes. `state` says which: `missing`, `stopped`, or `unfinished` when it was created without all its volumes or secrets. | Start a stopped one. Deploy the application again for the other two. |
| A start or restart fails with `was not given its volumes yet and is not started without them` (or `its secrets`) | Its creation stopped halfway, for example because the storage pool was full. Started like that, its programs would write their data to the instance's own disk, where the next image change deletes it. | Fix what stopped the creation (the failed `instance.create` job says what), then deploy the application again. |
| `WARN supervisor: cannot read the cluster members; offline detection and substitutes are skipped until they can be read` | The worker cannot read the cluster from Incus. | Check that Incus answers and that the worker can reach it (see [Incus is unreachable or refuses Apelora](#incus-is-unreachable-or-refuses-apelora)). |
| With `RUST_LOG` including `apelora_deployment_worker=debug`: `a job for the instance is in flight or failed recently`, or `stopped on purpose through Apelora` | Why a replica was skipped. | Wait for the job, or start the instance if it should run. |

### The database

| What you see | Why | What to do |
|---|---|---|
| `503 store_unavailable`, and `WARN store: the database is not reachable` in the log | PostgreSQL is down, refuses connections, or has no connections left. | Check `DATABASE_URL` and the PostgreSQL server. |
| `503 changes_wait`, and `changes are refused until the standby is back` in the log | PostgreSQL has a synchronous standby, and it is away. Reading goes on. | [Changes wait for the database's standby](api-outage.md#changes-wait-for-the-databases-standby). |
| `500 store_error` (the message names the request id), and `ERROR store: database error error=…` in the log line with that id | The database refused one statement. | Read the statement's error in the log. |

### The shared cache

Only with `APELORA_CACHE_URL` set. Pages keep working without the server; each control plane then reads Incus for itself.

| Line in the control plane's log | Cause | What to do |
|---|---|---|
| `WARN the shared cache (APELORA_CACHE_URL) does not answer` | The server is stopped or cannot be reached, its certificate is not trusted, or it refuses the user or the password. `error` in the same line says which kind. | Start the server, or correct the URL and restart the control plane. For a certificate from your own authority, set `APELORA_CA_BUNDLE`. |
| `INFO the shared cache answers again` | It is back. | Nothing. |
| `WARN APELORA_CACHE_URL is not used: APELORA_INVENTORY_CACHE_SECS=0 keeps nothing` | Keeping readings is switched off. | Remove one of the two settings. |

### The audit trail is not being written

| What you see | Why | What to do |
|---|---|---|
| A change answers `500 store_error`, and the log line with its request id says `ERROR store: database error` with an error about `audit_events` or `outbox` | The change's audit row could not be written, so **the change was rolled back** with it. Nothing was stored. | Check that PostgreSQL is up and has disk space, that nobody added a trigger or a permission change on `audit_events` or `outbox`, and read the database log. Then repeat the request. |
| The same, for a change made in Incus: join tokens, evacuation, member removal, snapshots, or the Incus step of a volume or machine change | These are the exception: Incus has already acted. | Look at what Incus did before you repeat the request. |
| `ERROR audit: could not record access.denied error=…`, or the same for another refusal, a failed sign-in, `auth.oidc.signed_in` or `emergency_access.request` | Events that change nothing are written on their own. The request is still answered, and only the log has the event. | Check the same things as in the first row. |

### `TRUNCATE audit_events` is refused

This is by design. The error is `audit_events is append-only`. Triggers refuse `UPDATE`, `DELETE` and `TRUNCATE` on the audit table. Retention through monthly partitions is planned. Until then the table only grows. When you clean up test data, delete the other rows in their own statements and leave the audit trail alone.

### The outbox backlog grows

Every audit row also writes an outbox message. The worker that holds the `outbox-relay` lease delivers them. It writes them to its own log, as `INFO outbox: message`, and sends them to your log collector when `APELORA_AUDIT_STREAM_URL` is set. Use these steps when the metric `apelora_outbox_pending` or `apelora_outbox_oldest_pending_age_seconds` keeps growing.

1. **Check that a relay runs.** In the database:

   ```sql
   SELECT holder, generation, expires_at > now() FROM leader_leases WHERE name = 'outbox-relay';
   ```

   No row, or an expired one, means no worker is relaying. Check that a worker runs and that `APELORA_OUTBOX_SINK` is not `off`. With `off`, nothing is relayed and the backlog only grows. The worker logs `outbox relay started` at start, and `leader: lease acquired` when it takes over.
2. **Check whether deliveries fail.** The relay logs `WARN outbox: delivery failed; will retry` with the message id, topic, attempts and reason. The metric `apelora_outbox_failing` counts them. The reason is also in the table:

   ```sql
   SELECT id, topic, attempts, last_error, next_attempt_at FROM outbox WHERE delivered_at IS NULL ORDER BY id LIMIT 20;
   ```

   Retries wait 2, 4, 8 … seconds, at most five minutes. Nothing is dropped.

   For messages with the topic `audit.recorded` or `audit.sealed`, the reason is about your log collector:

   | `last_error` | Why | What to do |
   |---|---|---|
   | `the collector answered 401` or `403` | It does not accept the token | Correct `APELORA_AUDIT_STREAM_TOKEN` and restart the worker |
   | `the collector answered 404`, or a number from 300 to 399 | The address is not the one that takes entries | Correct `APELORA_AUDIT_STREAM_URL` and restart the worker. Apelora follows no redirect |
   | `the collector answered 400` or `413` | It refuses this entry for its form or size | Check what the collector's log says about it, and its size limit |
   | `the collector answered 429`, or `500` and above | It is overloaded or broken | Repair the collector. The entries follow by themselves |
   | another reason, such as a failed connection or certificate | The worker cannot reach it | Look for `WARN audit stream: the collector did not take an entry` in the worker's log: it has the exact error |
   | `waits for the collector, which did not take an entry` | The entry before it met one of the problems above | Look at the other rows |
3. **If you see `WARN outbox: pass stopped: the relay lease is no longer held`,** another worker took over. It delivers the rest. Some messages may be delivered twice, by design.

Delivered messages are removed after seven days. Undelivered ones are kept.

## Retrying and cancelling a job

The job's page shows everything about it:

- every attempt, with its worker, start, duration, outcome, error and the Incus operations it started;
- who queued the job, and its request id;
- the jobs linked to it: its retries, and other jobs the same request queued, such as an application operation's instance jobs.

An attempt marked **Worker stopped; taken over** (`lost`) was claimed again after its worker stopped renewing the lease.

Finished jobs (succeeded, failed or cancelled) are kept for `APELORA_JOB_RETENTION_DAYS` days, 90 by default, then deleted with their attempts. The audit trail keeps its rows, which name the job by id. A job that is no longer there answers 404.

### Retry a failed job

1. **Open the job.** In the Fabric Console, open **Operations** and choose the change. Through the API: `GET /api/v1/jobs/{id}/detail`.
2. **Fix the cause first.** Read the last attempt's error.
3. **Choose Retry.** Through the API: `POST /api/v1/jobs/{id}/retry`. You should see a *new* job with the same kind and request, linked to the failed one by `retryOf`. The failed job stays exactly as it was, as evidence.

If the retry is refused, the answer is `409` and the refusal is audited as a denied `job.retry`:

| Code | Why | What to do |
|---|---|---|
| `not_failed` | Only failed jobs are retried. | Wait for the job to end. |
| `already_retried` | The job was retried already. | If the newer job failed too, retry that one. |
| `superseded` | A newer job for the same instance, or of the same kind for the same application, was queued since. Retrying would undo it. | Look at the newer job. |
| `not_retryable` | It is an application operation. | Start, stop or restart the application again. That plans anew from what runs now. |

### Cancel a job

1. **Open the job** as above.
2. **Choose Cancel…** and confirm. Through the API: `POST /api/v1/jobs/{id}/cancel`.
3. **Read the result.**
   - A waiting job with nothing in flight is cancelled at once (`outcome: cancelled`).
   - Otherwise the request is recorded (`outcome: requested`) and the status shows **cancelling**. The worker stops at the next safe point for the job's kind and logs `job: cancelled on request at a safe point note=…`.

A job never stops in the middle of an Incus change: a change already sent is waited on to its end. A job whose earlier attempt left an Incus operation unfinished waits on it first, then stops.

| Kind | Where it stops |
|---|---|
| `instance.start`, `stop`, `restart`, `delete` | Before each change it asks Incus for. A cancelled delete may leave the instance stopped. |
| `instance.create` | Only before the instance exists. Once created, its volumes are attached and it is started. |
| `instance.move` | While the instance is still on its original member. It is started again there if the move had stopped it. Once on the new member, the move is finished. |
| `application.operation` | Between phases. The running phase's instance jobs finish, later phases are skipped, and the operation ends `cancelled`. |
| `network.sync`, `volume.backup` | Only before they start. |

### Who may retry or cancel

Both actions need the permission that queues that kind of job, checked on the job's target:

| Job | Permission |
|---|---|
| A single instance outside an application | `instance.manage` on its environment |
| An application's start, stop, restart, backups, restores and operations | `application.operate` on the application |
| A volume backup's export, or an export's import | `volume.export` or `volume.import` on the application. Under an approval policy that names it, a retry also needs an approval, as a new export or import does |
| An application's create, delete and networks | `application.deploy` on the application |
| A job with no instance or application | `cluster.manage`, platform-wide |

Others get `403`, audited as `access.denied`. People who may not see the job get `404`. Successful requests are audited as `job.retry` and `job.cancel`, with the job ids.

To read the same in the database:

```sql
SELECT attempt, worker, started_at, ended_at, outcome, error, incus_operations
  FROM job_attempts WHERE job_id = '…' ORDER BY attempt;
SELECT id, status FROM jobs WHERE retry_of = '…';
```

## Reading an instance's logs

1. **Open the instance.** In the Fabric Console, open **Instances**, choose the instance, and go to **Logs**.
2. **Read the log file or the console output.** You see the end of it (64 KiB by default). Choose **Refresh** to read again. Nothing is streamed.

With the mock provider, the text is marked **Mock · not read from Incus** and is test data. Incus keeps a container's console output in a ring buffer, so an empty console log right after a start is normal.

Through the API:

| Request | What it returns |
|---|---|
| `GET /api/v1/instances/{project}/{name}/logs` | The log files Incus lists for the instance, by name only: typically `lxc.log` for containers and `qemu.log` for VMs. Incus's own paths are never shown. |
| `GET /api/v1/instances/{project}/{name}/logs/{file}?tailKib=64` | The end of one listed file |
| `GET /api/v1/instances/{project}/{name}/console-log?tailKib=64` | The end of the console output (Incus `type=log`) |

- `tailKib` is 1 to 1024, default 64. The text starts at the first whole line. The answer says whether it was cut, and the whole log's size.
- Logs larger than 64 MiB are refused. Read them on the member.
- Reading needs `application.logs.read` on the instance's application, or `instance.manage` on its environment. Every read of a log file or the console log is audited as `instance.logs.read` (the file, how much was asked for and how much came back), because a guest's logs can hold its users' data.
- Reads are logged at info (`instance log read`, without the content). They are not audited.

## Support bundle and effective settings

When you ask someone for help, give them a **support bundle** instead of screenshots and copied settings.

1. **Download it.** In the Fabric Console, open **Administration** and choose **Download support bundle** under **Support bundle**. Or, with an API token:

   ```sh
   API=https://apelora.example
   curl -H "Authorization: Bearer $TOKEN" -o bundle.tar "$API/api/v1/support-bundle"
   ```

2. **Add the recent errors from the logs yourself.** The control plane keeps no log lines in memory, so the bundle holds none. For example: `journalctl -u apelora-control-plane --since "-1h" -p err`.
3. **Look through the log lines you add** for anything secret before you hand them over.

It needs the `support.bundle` permission, which Fabric Administrator and Platform Super Admin hold. The download is recorded in the audit trail as `support.bundle.downloaded` before the first byte is sent. Nothing is uploaded anywhere: the file exists only where you save it, so it works without internet access.

| File | What it holds |
|---|---|
| `manifest.json` | Who made it, when, the request id, the control plane's version, every file with its size, and the parts left out with the reason (for example, a part the caller may not read) |
| `versions.json` | The control plane, its API, the pinned Incus release, Incus as observed now, certificate expiry |
| `settings.json` | The effective settings (below), the sign-in settings saved in the Console, and the workers seen in the last day |
| `health.json`, `preflight.json` | The Health page's report and the preflight checks |
| `jobs-failed.json` | Jobs that failed in the last 24 hours (at most 50), with every attempt, error, request id and Incus operation. Never a job's request body, which can hold instance configuration. |
| `metrics.txt` | The control plane's metrics, refreshed |
| `logs/README.txt` | Where the log lines are, and the `journalctl` command above |

**Never in a bundle:** tokens, passwords, certificates or keys. Every part is built from listed fields. Every byte also passes through a scrubber that replaces Apelora tokens (`apl_`, `aps_`, `apu_`, `apt_`, `apw_`), PEM blocks, bearer values, JSON web tokens and passwords in URLs.

**Effective settings** are on **Administration → Settings**, or `GET /api/v1/settings` (needs `cluster.view`). They list every setting the control plane and the worker read, with:

- the value this control plane started with;
- whether it is the default;
- where it came from: the environment, the default, not set, or saved in the Console.

Values are shown only from an allow-list. Secrets, `DATABASE_URL`, the paths of key and certificate files, and any value that looks like a credential show only as **Set, not shown**. Variables whose name you choose are listed as one of their kind, under the same rule: `APELORA_BMC_SECRET_<NAME>`, `APELORA_ALERT_SECRET_<NAME>`, and a sector's `APELORA_SECTOR_<CREDENTIALS>_CLIENT_CERT`, `_CLIENT_KEY`, `_SERVER_CERT` and `_TLS_SERVER_NAME`. Only the server name is shown. Any other `APELORA_*` variable this version does not read is marked **Not a setting this version reads**: a misspelt name is a common reason why "the setting does nothing". The worker does not report its settings; its own environment is what it runs with.

## Details

### The request id

- A caller may send its own `x-request-id`: at most 64 characters of letters, digits, `.`, `_` and `-`. Anything else is replaced by a new UUID.
- It is on every log line written while the request is handled, in the `request` span, together with the method, the path and, once the caller is known, `actor` (as in the audit trail: `user:<id>`, `service:<id>` or `token:<name>`). The query string is never logged. Work a request starts in parallel (reading several directories, mirrors, sectors or members at once) stays in the same span.
- It is added as `requestId` to the detail of every audit event recorded during the request.
- It is named in the message of a `500 store_error`.
- Worker lines carry a `job` span instead, with `job` (the id), `kind`, `resource` (`project/name`, or the application), `sector` and `request_id`. The request id is that of the request that queued the job, or `-` for jobs the supervisor or the scheduler queued.
- `GET /api/v1/jobs/{id}` shows a job's status and last error. `GET /api/v1/jobs/{id}/detail` adds every attempt and the linked jobs.
- In the database, the jobs a request queued: `SELECT id, kind, status FROM jobs WHERE request_id = '3f2a…'` (indexed).
- The worker logs the Incus operation it waits on inside the job span: `started operation incus_operation=…` for lifecycle jobs, `move: waiting on the Incus operation incus_operation=…` for moves.
- Operations that an adapter call waits on internally (volume copies, backups) are logged at debug as `incus: operation succeeded incus_operation=…` in the job span. They are not yet listed on the job.

### Logged or audited

| Event | Log | Audit |
|---|---|---|
| A request completes | One line per request, the only line for its error: debug (2xx and 3xx, 401, 429), info (other 4xx), warn (5xx), error (500). It has the status, `latency_ms`, the error `code` and `error`, which for a `500 store_error` is the database's own text. | — |
| No credential, or an unknown one (401) | debug when there is no token; otherwise warn `credential refused` once per client address in ten minutes, then debug, with the credential kind and, for provider tokens, the issuer | Not audited: anyone could fill the trail with them |
| A refused password (local or directory) | warn `sign-in: password refused` once per client address in ten minutes, then debug; the username only at debug | `auth.password.failed` or `auth.directory.failed`, with the username |
| Refused by permission (403: `forbidden`, `mfa_required`, `route_not_authorizable`, `account_disabled`) | info `request refused` | `access.denied`, with `code` and `reason` |
| An action that needs an approval, sent without one (`approval_required`) | info | Not audited: it is the normal first step of the approval flow |
| An approval that is spent, someone else's, or for another action (`approval_invalid`) | info `request refused` | `access.denied` with `code: approval_invalid`, the approval id and the permission |
| A directory's **Test sign-in** | info `directory check`, without the username | `identity.directory.checked`, with the username and the outcome, never the password |
| Reading an instance's log file or console log | debug | `instance.logs.read`, with the file and the size |
| The supervisor or the storage schedule removes an old scheduled backup | info `storage: old scheduled backup pruned` | `application.volume.backup.pruned` |
| A command line `token` or `identity` command | — | actor `cli`, with `osUser` (from `USER` or `LOGNAME`) in the detail |
| Every change made through the API | info where useful | Always, with the actor, target and outcome, in the same transaction as the change. Exceptions: [identity and authorization §8](../architecture/IDENTITY-AND-AUTHORIZATION.md#8-audit-trail) |
| Sign-in with an identity provider's token | debug | `auth.oidc.signed_in`, on the first request of each hour per person |
| An audit export | info | `audit.exported`, with the format and filters |
| The audit write itself fails | error `audit: could not record the event`, with `action` | — (that is the failure) |

Never in logs, audit detail or error messages: bearer tokens, API and service tokens, Incus join tokens, certificates and keys, passwords, the `Authorization` header, and request bodies. Only the **kind** of a refused credential is logged. Values read from an unverified token (issuer, audience, key id) are public identifiers. They are shown without control characters and shortened to 120 characters.

### Personal data in the logs

Some log fields identify people. Treat the log store like the audit trail: limit who can read it, and keep it only as long as you need it.

| Field | Where | Level |
|---|---|---|
| `username` | A successful password or directory sign-in, a password set through a setup link | info |
| `username` | A refused password, a locked account | debug only |
| `client_ip` | Refused credentials and passwords, rate limits, dropped TLS connections | warn for the first of a run, debug after |
| `actor` | Every line of a signed-in request (`user:<id>`, `service:<id>`, `token:<name>`) | any |
| `user` | A session issued, an account locked (an id, not a name) | info, warn |

E-mail addresses are never logged; they are in the audit trail and the user records only.

The default outbox sink (`APELORA_OUTBOX_SINK=log`) writes one `outbox: message` line at info for every audit event, with its `actor` and `audit_target`. That copies audit actors into the logs, and the target of some events is a username (`auth.password.failed`, `auth.locked`). Set `APELORA_OUTBOX_SINK=off` on every worker if your logs must not hold them. That also stops alert notifications and the copy for your log collector, because the same relay sends them. With `APELORA_AUDIT_STREAM_URL`, your log collector gets each entry in full, with names and details.

How long logs are kept is your choice: Apelora writes to standard output and keeps nothing itself. Set the retention in the journal (`SystemMaxUse=`, `MaxRetentionSec=` in `journald.conf`) or in your log store, to match your organisation's rules for personal data.

### Rate limit settings

| Setting | Default | What it limits |
|---|---|---|
| `APELORA_RATE_LIMIT_PUBLIC_PER_MIN`, `APELORA_RATE_LIMIT_PUBLIC_BURST` | 120 a minute, 60 saved up | Public requests, per client address |
| `APELORA_RATE_LIMIT_FAILED_AUTH_PER_MIN`, `APELORA_RATE_LIMIT_FAILED_AUTH_BURST` | 10 a minute, 20 saved up | Refused credentials, per client address |
| `APELORA_RATE_LIMIT_WRITES_PER_MIN`, `APELORA_RATE_LIMIT_WRITES_BURST` | 600 a minute, 200 saved up | Changes, per signed-in caller |
| `APELORA_RATE_LIMIT_MAX_CLIENTS` | 10000 | Buckets kept per limit |
| `APELORA_TRUSTED_PROXIES` | this host itself | Proxies whose `X-Forwarded-For` is believed |

All settings are listed in the [settings reference](../architecture/SETTINGS.md).

### Timings

| What | Value |
|---|---|
| A job's lease; a lost worker's job is taken over when it expires | 30 s |
| A running job's lease is renewed | every 10 s, and again just before each change to Incus |
| A worker whose renewals fail stops the job | just before its lease would run out |
| Longest wait between a job's attempts | 300 s |
| Workers check for queued jobs even without a wake-up | every 2 s |
| A leader that stops renewing is replaced | 15 s after its last renewal |
| The public health check asks Incus | at most every 15 s |
| Outbox retries | 2, 4, 8 … s, at most 5 minutes |
| Delivered outbox messages are kept | 7 days |

## Before you rely on it

- The log lines and request ids on this page were produced by the control plane running against a simulated cluster. The worker's and Incus's lines are covered by automated tests. None of them has yet been read off a real cluster incident.
- Following a request id to its job and Incus operation has been tested against a simulated cluster with a real PostgreSQL, not yet in a real incident.
- Retrying and cancelling a job have been tested against a simulated cluster with a real PostgreSQL, not yet in a real incident.
- Reading an instance's logs has been tried on a running container on a test cluster.

## Further reading

- [Identity and authorization §8](../architecture/IDENTITY-AND-AUTHORIZATION.md#8-audit-trail): what the audit trail records.
- [Monitoring](../architecture/MONITORING.md): metrics and alerting.
- [Settings reference](../architecture/SETTINGS.md): every setting and its default.
