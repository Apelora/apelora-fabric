# Alerts

Use this page to set up Apelora's alerts, to respond when one fires, and to find what to check for each rule. Apelora watches a fixed set of conditions about itself and the applications it runs. It shows an **alert** in the Fabric Console when one holds, and it can also send it to a **webhook** (an HTTPS address of your chat or paging system).

The built-in alerts cover what Apelora itself knows. They do not replace your metrics collector ([monitoring](../architecture/MONITORING.md)).

## Before you start

- To see alerts, you need `cluster.view` (Fabric Administrators, Viewers and Auditors at platform level have it).
- To acknowledge and silence alerts, you need `alert.respond`. To change rules and webhooks, you need `alert.configure`. Both are held by Fabric Administrators.
- To set a webhook's secret, you need access to the environment of every deployment worker (its secret manager, a systemd credential or the service's environment file).

## Set up

### Check that alerts are evaluated

1. **Open the alerts page.** In the Fabric Console, open **Alerts**. Under the list you should see "Last checked … · every 30 s".
2. **If you see the notice "Alerts may be out of date",** no worker is evaluating the rules. Start a deployment worker, or check that `APELORA_ALERT_EVALUATE_SECS` is not `0` on every worker (see Details).

### Be warned when Apelora's database restore is not proven (optional)

The rule **Apelora's database restore is not proven** reads the record that the restore drill writes ([database backup](apelora-database-backup.md)). Without it, the rule shows **Not set up**.

1. **Make the drill's record readable on the worker's host.** For example, mount the backup directory read-only on that host.
2. **Point the worker at the file.** Set the path on the worker, then restart it:

   ```sh
   APELORA_RESTORE_DRILL_RECORD=/srv/apelora-backups/restore-drill-last-verified.json
   ```

### Send alerts to a webhook (optional)

1. **Choose a name for the variable that holds the signing secret.** It must start with `APELORA_ALERT_SECRET_`, followed by up to 64 capital letters, digits or `_`. For example: `APELORA_ALERT_SECRET_OPS`.
2. **Put a long random secret into that variable on every worker.** Use your secret manager, a systemd credential or the service's environment file. Never put it in the repository.
3. **Restart the workers.**
4. **Add the webhook.** In the Fabric Console, open **Alerts → Channels** and choose **Add webhook**. Fill in:
   - **Name**;
   - **URL (https only)**;
   - **Secret reference**: the variable's *name* from step 1, not the secret. Apelora stores only the name;
   - **Send alerts of**: which severities to send.

   Choose **Save webhook**.
5. **Send a test.** Choose **Send test** on the webhook. Within seconds the channel should show **Delivered**. If it shows **Failing**, read the reason and see [When a channel shows "Failing"](#when-a-channel-shows-failing).
6. **Check each request in your receiver.** For every request, the receiver must:
   - compute HMAC-SHA256 with the secret over `<Apelora-Timestamp>.<raw body>`, and compare it with the `Apelora-Signature: v1=<hex>` header in constant time;
   - refuse a request whose `Apelora-Timestamp` is more than five minutes old;
   - drop a request whose `Apelora-Event-Id` it has seen before. Delivery is at least once, so duplicates can arrive;
   - answer with a 2xx status quickly.

   See Details for the body and the retries.

### Alert from your own metrics collector (optional)

The built-in alerts stop when no worker runs, and they cannot report that the control plane or the database is down. A metrics collector outside Apelora can. The repository has example rules for a Prometheus-compatible collector, `infra/observe/alerts.yml`, for exactly these cases.

1. **Make your collector scrape Apelora.** It needs the control plane's `/metrics` (with a token of the **Metrics Reader** role) and each worker's `/metrics` on `127.0.0.1:9471` by default ([monitoring, where to scrape](../architecture/MONITORING.md#2-where-to-scrape-apelora)).
2. **Download the rules for the release you run,** on the collector's host:

   ```sh
   TAG=v0.1.0-alpha.37
   curl -fsSLo alerts.yml "https://raw.githubusercontent.com/Apelora/apelora-fabric/$TAG/infra/observe/alerts.yml"
   grep -c 'alert:' alerts.yml
   ```

   Good: the number of rules, `8` in `v0.1.0-alpha.14` to `v0.1.0-alpha.17`, `9` from `v0.1.0-alpha.18` (it adds `ApeloraPlaneStopped`). Releases up to `v0.1.0-alpha.13` have no such file. The rules of a newer tag have not been tried against them. From `v0.1.0-alpha.15`, the install-files archive carries the same file at `infra/observe/alerts.yml`.
3. **Add the file to your collector's rule files,** check it with your collector's own tool, and reload the collector. Adjust the thresholds to your installation.
4. **Send the collector's alerts somewhere.** The rules only raise alerts in the collector. Connect it to your paging or chat system as you do for your other systems.

Each rule names the section of a runbook to start with (its `runbook` annotation). [Monitoring](../architecture/MONITORING.md#example-alert-rules-infraobservealertsyml) lists what each one watches.

## Respond to an alert

1. **Open the alert.** In the Fabric Console, open **Alerts**. Open alerts are listed with their subject.
2. **Tell others you are on it.** Choose **Acknowledge** and add a note if you like. Notifications continue. Your name, the time and your note are recorded.
3. **Find the rule below and do what it says.** Each rule has its own section under [Rules](#rules).
4. **If notifications should pause, silence the alert.** Choose **Silence…**. Choose whether to silence only this subject or every subject of the rule, and for how long: from 30 minutes to a week. Use this for planned maintenance or a known issue. The alert is still evaluated and still shown. Choose **End silence** to stop a silence early.
5. **Wait for it to resolve.** An alert resolves on its own once its condition has stayed clear for the rule's wait. Resolved alerts stay in the history for 90 days.

### Tune a rule

If a rule fires too often or too late, change it. You need `alert.configure`.

1. **Open the rule.** Open **Alerts → Rules** and choose **Edit** on the rule.
2. **Change what you need:**
   - the threshold, within the rule's bounds (see the table in Details);
   - **Wait before firing and before resolving (seconds, 0–86400)**: how long the condition must hold before the alert fires, and stay clear before it resolves;
   - the severity;
   - or turn the rule off. Turning a rule off resolves its alerts.
3. **Save.** Choose **Save rule**. To go back to the rule's defaults, choose **Use defaults**, then **Save rule**.

## When a channel shows "Failing"

The reason is shown on the channel in **Alerts → Channels**. The worker's log has the full error, as `alert: webhook delivery failed`.

| What you see | Why | What to do |
|---|---|---|
| `secret APELORA_ALERT_SECRET_… is not set on the worker` | The variable is missing or empty on the worker that tried to deliver | Set the variable on every worker and restart them. Waiting messages are retried. |
| `could not connect to the receiver`, `the receiver did not answer within 5 s`, `could not resolve the receiver's name` | The receiver is down, or the workers cannot reach it | Check that the receiver is up and reachable from the workers: firewall, DNS, proxy. |
| `the receiver's address is not allowed: …` | The receiver's name resolves to an address webhooks are never sent to: the worker's own computer (loopback), a link-local address (169.254.0.0/16, fe80::/10, where cloud metadata services answer), or an unspecified, multicast or broadcast address | Point the channel at the receiver's real address. Private addresses (10/8, 172.16/12, 192.168/16, fd00::/8) are fine. |
| `the receiver answered 401` or `the receiver answered 403` | The receiver refused the signature or its token | Compare the secrets. Check the receiver's clock: it refuses timestamps more than five minutes old. |
| `the receiver answered 3xx (a redirect; webhooks do not follow redirects)` | The URL points at a redirect | Use the final URL. |
| `TLS with the receiver failed (…)` | The receiver's certificate was not accepted, or the handshake failed | The certificate must be valid for the receiver's name and trusted by the workers' system trust store. The worker's log says what TLS refused. |

Messages for a deleted or turned-off channel are dropped. Otherwise undelivered messages are never dropped. The rule **Messages are not being delivered** fires when they wait more than 10 minutes.

## Rules

Each rule below says what it means and what to check. Its default threshold and wait are in the table in Details.

### Jobs are failing
`job-failures` · subject: the job kind.

Jobs of that kind ended failed in the last 15 minutes.

1. Open **Operations** and filter by the kind.
2. Open a failed job. Read its attempts and the Incus operations it started.
3. Fix the cause, then retry the job. See [Retrying and cancelling a job](troubleshooting.md#retrying-and-cancelling-a-job).

### Jobs are waiting too long
`job-queue-wait` · subject: `queue`.

No worker is claiming jobs, or all workers are busy. Check the **Health** page (workers), the worker logs, and the `apelora_jobs_oldest_runnable_age_seconds` metric. See [The control plane or the worker is down](api-outage.md).

### Running jobs lost their worker
`job-leases-expired` · subject: `queue`.

A worker stopped renewing a running job's lease, after a crash, a pause or a lost database connection. Another worker takes the job over. If no other worker runs, start one. A worker that could not renew a lease stops the job itself before the lease runs out, so it sends no further change to Incus for that job (its log says `job: stopped; this worker no longer holds the job's lease`).

### A worker stopped reporting
`worker-silent` · subject: the worker id.

The worker did not stop cleanly and has not written its heartbeat. Check its host and its service. The alert ends when the same host starts a worker again, also when that worker has another id. If the worker is gone for good, its row disappears after a day. In releases up to `v0.1.0-alpha.33` the alert stays for that day even when the service has started a new worker: acknowledge it once the new worker is listed as running.

### Nobody holds a leader role
`leader-missing` · subject: `replica-supervisor`, `outbox-relay` or `alert-evaluator`.

Some roles are played by only one worker at a time. No worker plays this one. Start a worker, or check whether the role is turned off:

| Role | Turned off by |
|---|---|
| `replica-supervisor` | `APELORA_SUPERVISE_SECS=0` |
| `outbox-relay` | `APELORA_OUTBOX_SINK=off` |
| `alert-evaluator` | `APELORA_ALERT_EVALUATE_SECS=0` |

If the role is off on purpose, turn this rule off.

### The supervisor is acting often
`supervisor-actions` · subject: `supervisor`.

The replica supervisor recreated, restarted, substituted or retired replicas several times in an hour. This usually means one cause keeps coming back. Read the audit trail with the actor `supervisor`, and see [A replica fails its health check](replica-unhealthy.md).

### A replica is unhealthy
`replica-unhealthy` · subject: `project/instance`.

The replica's port check keeps failing. See [A replica fails its health check](replica-unhealthy.md).

### An application is failed or degraded
`application-status` · subject: the application.

Either its last start, shutdown, stop, restart or migration failed, or fewer instances run than it should have, or some are unhealthy. Open the application in the Fabric Console. Once the cause is fixed, start or restart it.

### Incus cannot be reached
`incus-unreachable` · subject: `incus`.

The worker cannot read the cluster. Deployments, moves and recovery wait until it can. Rules that read Incus keep their alerts as they were meanwhile.

When the alert says `Incus answers, but could not read the instances on <server>`, that server is online but took longer than 30 s to answer the others. Its modules may be running normally. Apelora does not restore or replace replicas of the applications that have an instance there until Incus can read them again; it supervises the other applications as usual. Check that server's load and its network to the other servers.

If Incus cannot be read at all, start with the cluster itself. See [A server fails](member-failure.md), [The cluster loses quorum](quorum-loss.md), and the worker's `APELORA_INCUS_*` settings ([settings reference](../architecture/SETTINGS.md)).

### A cluster member is not online
`member-offline` · subject: the member.

See [A server fails](member-failure.md). Two of three members offline puts the cluster's quorum at risk: see [The cluster loses quorum](quorum-loss.md).

### A failed server is waiting for fencing
`member-unfenced` · subject: the member.

The server is Offline, and it holds modules on shared storage. Apelora restarts those modules on another server only once the failed server is **fenced**: its storage lease has expired, or a person has confirmed it is switched off. This normally happens about 140 s after the server stopped.

**Servers → Members** says why it waits:

- the lease is still being renewed: the server may be cut off from the others but still running;
- the probe cannot reach a healthy server;
- or no probe is configured.

See [Modules on shared storage](member-failure.md#modules-on-shared-storage).

### A server lost the shared storage
`member-storage-lost` · subject: the member.

The server is online, but it no longer holds its **lease** on the shared storage: the lock it renews while it may use the shared pool. This happens when the storage network is interrupted for more than about 80 s. Instances on the shared pool cannot start on this server. Everything on its local pool keeps running. While this lasts, Apelora restarts no module with shared storage on this server.

1. If the timer that takes the lease back is installed on the server, read what it says. On the server, as root:

   ```sh
   journalctl -u apelora-storage-lease.service -n 20 --no-pager
   ```

   - It cannot read the storage: repair the storage network or the SAN. The lease comes back within a minute or two after that.
   - It names active volumes: shut down the instances that use them, or restart the server.
2. If the timer is not installed, follow [a server that lost its lease](../guides/incus-storage.md#a-server-that-lost-its-lease).
3. The alert resolves once the server holds its lease again.

The rule needs the fence probe (`APELORA_FENCE_PROBE`), and is **Not set up** without it. It covers servers that held a lease before.

### A certificate expires soon
`certificate-expiry` · subject: the certificate's id on the list in *Administration → System → Certificates*. For example `web` (the control plane's web certificate), `deploy` or `admin` (Apelora's Incus identities), `server` (the Incus server certificate), `sector-<name>-server`, or `ca-bundle-<fingerprint>` (an authority in the trust bundle).

The worker checks its own Incus certificates. Each control plane reports the rest of its list every 10 minutes, and at once after it reloads its web certificate. A report older than a day is dropped, so a control plane that has stopped no longer raises alerts.

1. Open *Administration → System → Certificates*. The row says what the certificate is used for and which setting names it.
2. Renew it:
   - The web certificate: replace the files named by `APELORA_TLS_CERT` and `APELORA_TLS_KEY`. The control plane loads them within seconds, with no restart. See [Certificates and names](../guides/certificates-and-names.md).
   - An Incus identity or a pinned server certificate: see [Rotate Apelora's Incus certificates](certificates.md).
   - An Incus server certificate in CA mode (`APELORA_INCUS_TRUST=ca`): have your authority issue a new one for the same name and install it on the Incus servers. Apelora needs no change.
   - An authority in the trust bundle: add the new authority to the file named by `APELORA_CA_BUNDLE`, restart both services, and remove the old authority once nothing uses it.
3. The alert resolves at the next evaluation after the new certificate is in use. For a control plane's certificates, that is after its next report, at most 10 minutes later.

### A certificate expires within a week
`certificate-expiry-urgent` · subject: as for [A certificate expires soon](#a-certificate-expires-soon).

The same check with a shorter threshold, and critical. Renew the certificate today, as in the steps above. Once it expires, the connections that use it fail: for the web certificate, browsers refuse the Console and the Studio; for Incus, every deployment and health check fails.

### A scheduled snapshot or backup failed
`backup-failed` · subject: `project/volume snapshot` or `project/volume backup`.

Read the reason on the alert, and see [An application's volumes](volumes.md). "Not configured" means no backup pool is set (`APELORA_BACKUP_POOL`).

### A backup is overdue
`backup-age` · subject: `project/volume`.

The newest backup is older than the threshold, counted in schedule periods. Check the volume's schedule and the space in the backup pool. See [An application's volumes](volumes.md).

### Messages are not being delivered
`outbox-stuck` · subject: `outbox`.

The oldest undelivered message in the outbox (audit copies, alert notifications) has waited too long. Check:

1. that a worker holds the `outbox-relay` role;
2. that `APELORA_OUTBOX_SINK` is not `off`;
3. the **Channels** tab for failing webhooks;
4. your log collector, if `APELORA_AUDIT_STREAM_URL` is set: entries wait until it takes them.

See [The outbox backlog grows](troubleshooting.md#the-outbox-backlog-grows).

### Apelora's database restore is not proven
`restore-drill-age` · subject: `apelora-database`.

No restore drill has passed for longer than the threshold, in days. Run the drill: see [Back up and restore Apelora's own database](apelora-database-backup.md).

### An Apelora upgrade needs a person
`upgrade-needs-person` · subject: `apelora`.

The last upgrade by `apelora-upgrade` was not installed. The alert's text names the release and the reason. Apelora keeps running the release it had.

1. On the Apelora host, run `apelora-upgrade status`.
2. Find the reason in [Upgrade Apelora, if something goes wrong](upgrade-apelora.md#if-something-goes-wrong), and do what it says.
3. Run `apelora-upgrade apply` when you are ready. The alert ends when an upgrade succeeds.

If you decide to wait for the next release, silence the alert. A download that failed ends the alert by itself the next night. If neither release runs, the worker is down too, and no alert is sent: watch both services from outside as well.

The rule is **Not set up** until `apelora-upgrade` has run on the worker's host. It needs no setting.

### Apelora changes nothing in Incus
`changes-stopped` · subject: `apelora`.

The workers have stopped on purpose, so that two installations never change the same cluster. Another Apelora installation, or a newer copy of this one, is recorded as driving it, or the database was restored and not yet advanced. The alert's text says which.

Running applications go on, and people can still sign in and read. Jobs wait, a failed replica is not replaced, and scheduled snapshots and backups are not taken.

Find the reason in [A worker says its plane is not the one recorded](apelora-database-backup.md#a-worker-says-its-plane-is-not-the-one-recorded), and do what the table says. The worker goes on within 15 seconds, without a restart.

### The audit trail was altered
`audit-altered` · subject: `audit trail`.

The worker adds a seal over new audit entries every ten minutes, and checks all seals once a day. Something no longer matches. Apelora's services cannot change an entry or a seal, so somebody used the database owner's or the PostgreSQL superuser's rights. Treat it as a security incident.

1. Do not repair anything in the database. Take a backup and keep it apart: [Back up and restore Apelora's own database](apelora-database-backup.md).
2. On the Apelora host, check again as root:

   ```sh
   bash -c 'set -a; . /etc/apelora/apelora.env; set +a; exec /usr/local/bin/apelora-control-plane audit verify'
   ```

   The error names the entries it concerns and when they were sealed.
3. Compare those entries with a copy from before: the worker's log in your log collection (`outbox: message` lines), an export of the audit trail, or an older database backup.
4. Find out who could sign in to PostgreSQL as the owner or a superuser since then. Change those passwords.

If somebody removed entries on purpose, for example to delete old ones, the seals show that too. The alert lasts, because the trail stays altered: silence it once you know the reason. The check stops at the first mismatch, so it says nothing about later entries.

The rule is **Not set up** until a worker of a release with seals has run its first check, right after it starts.

### An image has a newer build
`image-newer-build` · subject: the application.

The application runs an image of your own, and the image's tag has another build at its registry by now. The alert says how many images. Their names are on the application's page only, because alerts go to people and webhooks of the whole installation. The newer build can hold a security fix. Nothing changes by itself.

1. Tell the people who own the application. They also see it in the Studio, on the application's page under **Images**.
2. They take the newer build and deploy, as in [take a newer image](../guides/deploying-applications.md#take-a-newer-image). The alert ends when every module of the application runs the newer build.

If the application stays on its build on purpose, silence the alert for that application. The control plane asks the registries once a day (`APELORA_IMAGE_CHECK_HOURS`), so the alert can come up to a day after the build. A registry that does not answer raises no alert: the application's page then says *Not checked* and why.

## Details

### The evaluator

Every deployment worker can evaluate the rules. Only one at a time does: the one that holds the `alert-evaluator` role (a lease in the database).

| Setting | Read by | Default | What it does |
|---|---|---|---|
| `APELORA_ALERT_EVALUATE_SECS` | worker | `30` | Seconds between evaluations, 5 to 3600. `0` turns evaluation off on that worker. |
| `APELORA_RESTORE_DRILL_RECORD` | worker | none | Path of the drill's `restore-drill-last-verified.json`. Without it, the restore rule is **Not set up**. |
| `APELORA_ALERT_SECRET_<NAME>` | worker | none | The signing secret of a webhook whose **Secret reference** names it. |

### Rule defaults

The threshold can be changed within its bounds. Rules marked *while it lasts* have no threshold: only their wait and severity can be changed.

| Rule | Id | Fires when | Default threshold (bounds) | Default wait | Severity |
|---|---|---|---|---|---|
| Jobs are failing | `job-failures` | failed jobs of one kind in 15 minutes reach | 1 (1–1000) | 0 s | Warning |
| Jobs are waiting too long | `job-queue-wait` | the oldest runnable job has waited, in seconds | 300 (10–86400) | 60 s | Warning |
| Running jobs lost their worker | `job-leases-expired` | running jobs with an expired lease reach | 1 (1–1000) | 120 s | Warning |
| A worker stopped reporting | `worker-silent` | seconds since its heartbeat reach | 60 (30–86400) | 0 s | Critical |
| Nobody holds a leader role | `leader-missing` | seconds without a holder reach | 90 (30–86400) | 0 s | Warning |
| The supervisor is acting often | `supervisor-actions` | replica actions in an hour reach | 4 (1–1000) | 0 s | Warning |
| A replica is unhealthy | `replica-unhealthy` | while it lasts | — | 300 s | Warning |
| An application is failed or degraded | `application-status` | while it lasts | — | 600 s | Warning |
| Incus cannot be reached | `incus-unreachable` | while it lasts | — | 60 s | Critical |
| A cluster member is not online | `member-offline` | while it lasts | — | 120 s | Critical |
| A failed server is waiting for fencing | `member-unfenced` | while it lasts | — | 300 s | Critical |
| A server lost the shared storage | `member-storage-lost` | while it lasts | — | 120 s | Critical |
| A certificate expires soon | `certificate-expiry` | days left fall to | 30 (1–365) | 0 s | Warning |
| A certificate expires within a week | `certificate-expiry-urgent` | days left fall to | 7 (1–30) | 0 s | Critical |
| A scheduled snapshot or backup failed | `backup-failed` | while it lasts | — | 0 s | Warning |
| A backup is overdue | `backup-age` | schedule periods since the newest backup reach | 2 (1–100) | 0 s | Warning |
| Messages are not being delivered | `outbox-stuck` | the oldest undelivered message has waited, in seconds | 600 (60–86400) | 0 s | Warning |
| Apelora's database restore is not proven | `restore-drill-age` | days since the last verified restore reach | 35 (1–365) | 0 s | Warning |
| An Apelora upgrade needs a person | `upgrade-needs-person` | while it lasts | — | 0 s | Warning |
| Apelora changes nothing in Incus | `changes-stopped` | while it lasts | — | 60 s | Critical |
| The audit trail was altered | `audit-altered` | while it lasts | — | 0 s | Critical |
| An image has a newer build | `image-newer-build` | while it lasts | — | 0 s | Info |

### Webhook requests

| Part | Content |
|---|---|
| Method and type | `POST`, `application/json`, HTTPS only |
| `Apelora-Event-Id` | The message id. Drop duplicates by it. |
| `Apelora-Timestamp` | Unix seconds when the request was sent |
| `Apelora-Signature` | `v1=<hex>`: HMAC-SHA256 with the channel's secret over `<timestamp>.<raw body>` |
| Body | `version`, `event` (`fired`, `resolved` or `test`), `eventId`, `alert` (id, rule, title, subject, severity, summary, value, threshold, unit and its times) and `installation` (region, site, sector) |
| Timeouts | 3 s to connect, 5 s in all |
| Redirects | Not followed |
| Retries | Any answer other than 2xx is retried with a growing wait: 2 s, doubling, up to 5 minutes |

The secret is read from the worker's environment at delivery time. It is never stored, logged or returned.

### Permissions and audit

| Action | Needs | Audited as |
|---|---|---|
| See alerts, rules and channels | `cluster.view` | — |
| Acknowledge | `alert.respond` | `alert.acknowledge` |
| Silence, end a silence | `alert.respond` | `alert.silence.create`, `alert.silence.end` |
| Change a rule | `alert.configure` | `alert.rule.update`, with the values before and after |
| Add, change, delete a webhook | `alert.configure` | `alert.channel.create`, `alert.channel.update`, `alert.channel.delete` |

The Console offers silences of 30 minutes to a week. The API (`POST /api/v1/alerts/silences`) accepts 1 minute to a week.

## Before you rely on it

- Alerts have been tested with simulated data and a local test receiver only. They have not yet run on a real cluster or delivered to a real receiver. Send a test to your webhook, and watch the first real alerts closely.

## Further reading

- [Alerts design](../design/alerts.md)
- [Troubleshooting with logs and the audit trail](troubleshooting.md)
- [Monitoring](../architecture/MONITORING.md)
