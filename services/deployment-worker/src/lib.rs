// SPDX-License-Identifier: AGPL-3.0-only
//! The deployment worker's job loop: claim a job with a lease, run its handler, record the
//! outcome fenced by the claim's generation. Instance lifecycle jobs change Incus through the
//! [`Provider`]; see [`lifecycle`].

pub mod alerts;
pub mod audit_seal;
pub mod bmc;
pub mod check_repair;
pub mod export;
pub mod fencing;
pub mod health;
mod image;
mod kept;
pub mod lease;
mod leave;
pub mod lifecycle;
pub mod metrics;
pub mod mobility;
pub mod network;
pub mod objectstore;
pub mod operations;
pub mod outbox;
pub mod plane;
pub mod reach;
pub mod recovery;
mod registry;
pub mod retention;
pub mod rollout;
pub mod secrets;
pub mod sectors;
pub mod slots;
pub mod storage;
pub mod supervisor;
pub mod wake;
pub mod webhook;

use std::time::Duration;

use apelora_incus_adapter::Provider;
use apelora_persistence::{
    ClaimFilter, ClaimedJob, Outcome, Pool, StoreError, claim_job_within, complete_job,
};
pub use slots::Slots;
use tokio::sync::watch;
use tracing::Instrument;

/// Lease length; renewed at a third of this while a handler runs.
pub const LEASE_SECS: i64 = 30;

/// How long a stopping worker lets the job it is running finish before handing it back to the
/// queue. The example unit's `TimeoutStopSec` (30 s) leaves room after it to release the leader
/// leases and record the stop.
pub const DRAIN: Duration = Duration::from_secs(20);

/// A stop request as the job being run sees it.
#[derive(Clone)]
struct Stop {
    requested: watch::Receiver<bool>,
    drain: Duration,
}

impl Stop {
    /// One that is never requested (`run_once`).
    fn never() -> Self {
        let (_, requested) = watch::channel(false);
        Stop {
            requested,
            drain: DRAIN,
        }
    }

    fn is_requested(&self) -> bool {
        *self.requested.borrow()
    }

    /// Resolves once a stop is requested; never when none can be any more.
    async fn wait(&mut self) {
        if self.requested.wait_for(|s| *s).await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

/// Runs the handler for one job kind. Unknown kinds fail (and are retried, then marked failed),
/// so a newer API cannot silently enqueue work an older worker ignores.
async fn handle(
    pool: &Pool,
    provider: &Provider,
    job: &ClaimedJob,
    worker: &str,
) -> Result<Outcome, StoreError> {
    if job.kind == "noop" {
        return Ok(Outcome::Succeeded);
    }
    // Jobs that misbehave on purpose, for the job loop's own tests.
    #[cfg(test)]
    if job.kind == "test.panic" {
        panic!("test job panics");
    }
    #[cfg(test)]
    if job.kind == "test.sleep" {
        let ms = job.payload["ms"].as_u64().unwrap_or(0);
        tokio::time::sleep(Duration::from_millis(ms)).await;
        return Ok(Outcome::Succeeded);
    }
    if job.kind == "application.operation" {
        return operations::run(pool, provider, job).await;
    }
    if job.kind == "instance.move" {
        return mobility::run(pool, provider, job, worker).await;
    }
    if job.kind == "instance.recover" {
        return recovery::run(pool, provider, job, worker).await;
    }
    if job.kind == "volume.backup" {
        return storage::run_backup_job(pool, provider, &job.payload).await;
    }
    if job.kind == "volume.restore" {
        return storage::run_restore_job(pool, provider, job).await;
    }
    // Exports and imports read their settings for each job (ADR 0028), so a recipients file
    // replaced on disk is used by the next export. A setting broken since the start fails the
    // attempt with the reason, and the job runs again once it is fixed.
    if job.kind == "volume.export" {
        return match export::ExportSettings::from_env(|k| std::env::var(k).ok()) {
            Ok(s) => export::run_export_job(pool, provider, job, s.as_ref()).await,
            Err(why) => Ok(Outcome::Failed(why)),
        };
    }
    if job.kind == "volume.import" {
        return match export::import_dir_from_env(|k| std::env::var(k).ok()) {
            Ok(dir) => export::run_import_job(pool, provider, job, dir.as_deref()).await,
            Err(why) => Ok(Outcome::Failed(why)),
        };
    }
    if job.kind == "network.sync" {
        // A newer sync of the application carries the newer design: run late, this one would
        // put back what that one changed (ADR 0026 amendment).
        if let Some(newer) = apelora_persistence::newer_network_sync(pool, job.id).await? {
            tracing::info!(%newer, "network: a newer sync of this application was queued after this one; this one changes nothing");
            return Ok(Outcome::Succeeded);
        }
        return Ok(match network::from_payload(&job.payload) {
            Ok(s) => {
                let outcome = network::sync(pool, provider, &s).await;
                record_synced(pool, &s, &outcome).await?;
                outcome
            }
            Err(msg) => Outcome::Rejected(msg),
        });
    }
    if job.kind == "network.resync" {
        return resync(pool, provider, &job.payload).await;
    }
    match lifecycle::Goal::from_job(&job.kind, &job.payload) {
        Some(Ok(goal)) => lifecycle::run(pool, provider, job, worker, goal).await,
        Some(Err(msg)) => Ok(Outcome::Rejected(msg)),
        None => Ok(Outcome::Failed(format!(
            "this worker has no handler for job kind '{}'",
            job.kind
        ))),
    }
}

/// Everything a worker runs besides its metrics listener, configured from the environment: the
/// job loop, the replica supervisor, scheduled snapshots and backups, the outbox relay and the
/// alert evaluator, all under the plane's check (ADR 0027; its record project from
/// `APELORA_PLANE_PROJECT`). Returns when `shutdown` completes, or at once when a setting is
/// invalid.
pub async fn serve(
    pool: Pool,
    provider: Provider,
    worker: String,
    shutdown: impl std::future::Future<Output = ()>,
) -> Result<(), String> {
    let plane = plane::from_env(&pool, &provider, &worker, |k| std::env::var(k).ok())?;
    serve_plane(pool, provider, worker, plane, shutdown).await
}

/// [`serve`] with a plane made by the caller (the process's `/readyz` reads the same one).
/// `provider` is the unfenced connection the plane was made with; everything the worker runs
/// gets it fenced by the plane.
pub async fn serve_plane(
    pool: Pool,
    provider: Provider,
    worker: String,
    plane: std::sync::Arc<plane::Plane>,
    shutdown: impl std::future::Future<Output = ()>,
) -> Result<(), String> {
    // Jobs at once and the limits on them (ADR 0026): APELORA_WORKER_JOBS,
    // APELORA_WORKER_SECTOR_JOBS, APELORA_WORKER_KIND_JOBS. Read first, so an invalid value
    // stops the start before anything runs.
    let slots = Slots::from_env(|k| std::env::var(k).ok())?;
    // The replica supervisor restores lost stateless replicas (0 turns it off).
    // A member must stay offline this long before replicas on it are substituted.
    let recover_after: u64 = std::env::var("APELORA_RECOVER_AFTER_SECS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(120);
    let secs = |key: &str, default: f64| {
        std::env::var(key)
            .ok()
            .and_then(|v| v.parse::<f64>().ok())
            .filter(|v| v.is_finite() && *v >= 0.0)
            .unwrap_or(default)
    };
    let health = apelora_domain::health::HealthPolicy {
        fail_after: secs("APELORA_HEALTH_FAIL_AFTER_SECS", 20.0),
        restart_after: secs("APELORA_HEALTH_RESTART_AFTER_SECS", 60.0),
        ..Default::default()
    };
    let every: u64 = std::env::var("APELORA_SUPERVISE_SECS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(30);
    // Fencing before restarts on shared storage (ADR 0013): APELORA_FENCE_PROBE (off | ssh) and
    // its settings, APELORA_FENCE_LOCKSPACE.
    let (probe, lockspace) =
        crate::fencing::probe_from_env(|k| std::env::var(k).ok()).map_err(|e| e.to_string())?;
    tracing::info!(
        probe = if probe.configured() { "ssh" } else { "off" },
        lockspace = lockspace.as_deref().unwrap_or("-"),
        "fence probe"
    );
    // Fencing by switching a server off through its BMC (ADR 0014): APELORA_BMC_MAP,
    // APELORA_BMC_FENCE_AFTER_SECS, APELORA_BMC_ALLOW_LAB; passwords from APELORA_BMC_SECRET_*.
    let (bmc, bmc_after) =
        crate::bmc::bmc_from_env(|k| std::env::var(k).ok()).map_err(|e| e.to_string())?;
    tracing::info!(members = ?bmc.members(), after_secs = bmc_after, "BMC fence providers");
    let recovery = crate::recovery::Recovery::new(probe, lockspace).with_bmc(bmc, bmc_after);
    // From here on every change to Incus asks the plane first (ADR 0027); the plane checks its
    // record at once and every 15 s.
    let provider = provider.fenced(plane.home_fence());
    let watcher = tokio::spawn(plane.clone().watch());
    let supervisor = (every > 0).then(|| {
        tracing::info!(every_secs = every, "replica supervisor started");
        tokio::spawn(crate::supervisor::supervise(
            pool.clone(),
            provider.clone(),
            Duration::from_secs(every),
            Duration::from_secs(recover_after),
            health,
            worker.clone(),
            recovery,
        ))
    });
    // Scheduled snapshots and backups of volumes, checked every minute; backups go to the pool
    // in APELORA_BACKUP_POOL (without it, scheduled backups report that none is configured).
    let backup_pool = std::env::var("APELORA_BACKUP_POOL")
        .ok()
        .filter(|p| !p.trim().is_empty());
    if let Some(p) = &backup_pool {
        if !apelora_domain::is_valid_name(p) {
            return Err(format!("APELORA_BACKUP_POOL: invalid pool name {p:?}"));
        }
        tracing::info!(pool = %p, "volume backups go to this pool");
    }
    // Exports of backups out of the cluster (ADR 0028): APELORA_EXPORT_DIR,
    // APELORA_EXPORT_AGE_RECIPIENTS, APELORA_EXPORT_KEEP, APELORA_EXPORT_SCHEDULED; imports from
    // APELORA_IMPORT_DIR. Checked now, so a wrong setting or a missing `age` stops the start.
    let exports = crate::export::ExportSettings::from_env(|k| std::env::var(k).ok())?;
    // An object store (ADR 0028 amendment 1) is asked now whether the bucket has object lock:
    // a bucket that says no stops the start; a store that cannot be reached is only logged,
    // and every export asks again before it writes.
    match exports.as_ref().map(|s| (s, &s.target)) {
        Some((s, crate::export::Target::Directory(dir))) => {
            crate::export::check_age()?;
            tracing::info!(dir = %dir.display(), recipients = s.recipients.len(), keep = s.keep, scheduled = s.scheduled, "volume exports go to this directory, encrypted");
        }
        Some((s, crate::export::Target::ObjectStore(st))) => {
            crate::export::check_age()?;
            match crate::export::open_store(st).await {
                Ok(_) => {}
                Err(why) if why.contains("does not have object lock") => return Err(why),
                Err(why) if why.starts_with("APELORA_EXPORT_STORE_") => return Err(why),
                Err(why) => {
                    tracing::warn!(bucket = %st.bucket, reason = %why, "volume exports: the object store could not be checked now; each export checks it again")
                }
            }
            tracing::info!(store = %st.url, bucket = %st.bucket, retain_days = st.retain_days, recipients = s.recipients.len(), scheduled = s.scheduled, "volume exports go to this object store, encrypted and write-once");
        }
        None => tracing::info!(
            "volume exports are off (neither APELORA_EXPORT_DIR nor APELORA_EXPORT_STORE_URL is set)"
        ),
    }
    if let Some(dir) = crate::export::import_dir_from_env(|k| std::env::var(k).ok())? {
        tracing::info!(dir = %dir.display(), "volume imports read decrypted archives from this directory");
    }
    let storage = tokio::spawn(crate::storage::schedule(
        pool.clone(),
        provider.clone(),
        Duration::from_secs(60),
        backup_pool,
        exports.is_some_and(|s| s.scheduled),
    ));
    // The outbox relay (EVERY-SIZE.md §2.5): delivers what changes wrote to the outbox, while
    // this worker holds the `outbox-relay` lease. APELORA_OUTBOX_SINK=log (default) or off.
    // Alert notifications (topic `alert`) go to webhook channels; everything else to that sink.
    let relay =
        match crate::outbox::sink_from_env(|k| std::env::var(k).ok()).map_err(|e| e.to_string())? {
            Some(other) => {
                let webhooks =
                    crate::webhook::WebhookSink::new(pool.clone()).map_err(|e| e.to_string())?;
                let sink: std::sync::Arc<dyn crate::outbox::Sink> =
                    std::sync::Arc::new(crate::webhook::Routed {
                        alerts: std::sync::Arc::new(webhooks),
                        other,
                    });
                Some(tokio::spawn(crate::outbox::relay(
                    pool.clone(),
                    sink,
                    Duration::from_secs(2),
                    worker.clone(),
                )))
            }
            None => None,
        };
    // The alert evaluator (docs/design/alerts.md), under the `alert-evaluator` lease:
    // APELORA_ALERT_EVALUATE_SECS (default 30, 0 = off), APELORA_RESTORE_DRILL_RECORD.
    let alerts = crate::alerts::config_from_env(|k| std::env::var(k).ok())
        .map_err(|e| e.to_string())?
        .map(|cfg| {
            tokio::spawn(crate::alerts::evaluate(
                pool.clone(),
                provider.clone(),
                std::sync::Arc::new(cfg),
                worker.clone(),
            ))
        });
    // Job retention (A10): APELORA_JOB_RETENTION_DAYS (default 90, 0 = keep for ever), under the
    // `job-retention` lease.
    let retention = crate::retention::days_from_env(|k| std::env::var(k).ok())?.map(|days| {
        tokio::spawn(crate::retention::prune(
            pool.clone(),
            days,
            crate::retention::EVERY,
            worker.clone(),
        ))
    });
    if retention.is_none() {
        tracing::info!("job retention is off: finished jobs are kept for ever");
    }
    // The audit trail's seals and their daily check (ADR 0031).
    let seals = tokio::spawn(crate::audit_seal::run(
        pool.clone(),
        crate::audit_seal::EVERY,
    ));
    // On shutdown the job loop stops claiming at once and drains its jobs, while the leader roles
    // stop and give their leases up, so a peer takes them over without waiting for them to expire.
    let (stop_jobs, jobs_stopped) = watch::channel(false);
    let jobs = run_draining(
        pool.clone(),
        provider,
        worker.clone(),
        Duration::from_secs(2),
        DRAIN,
        slots,
        Some(plane),
        async move {
            let mut stopped = jobs_stopped;
            // The sender lives until the loop has ended.
            let _ = stopped.wait_for(|s| *s).await;
        },
    );
    tokio::pin!(jobs);
    tokio::select! {
        () = &mut jobs => {}
        () = shutdown => {
            // Readiness (`/readyz`) turns 503 as soon as the worker is asked to stop.
            crate::metrics::begin_stopping();
            stop_jobs.send_replace(true);
            tracing::info!(drain_secs = DRAIN.as_secs(), "worker stopping: no new jobs are claimed; each running job gets the drain time to finish");
            let tasks = [supervisor, Some(storage), relay, alerts, retention, Some(seals), Some(watcher)];
            for task in tasks.into_iter().flatten() {
                task.abort();
                // Aborted on purpose; nothing to report.
                let _ = task.await;
            }
            release_leases(&pool, &worker).await;
            jobs.await;
        }
    }
    Ok(())
}

/// Every leader lease a worker can hold.
const LEADER_LEASES: [&str; 4] = [
    crate::supervisor::LEADER_LEASE,
    crate::outbox::LEADER_LEASE,
    crate::alerts::LEADER_LEASE,
    crate::retention::LEADER_LEASE,
];

/// Gives up the leader leases `worker` holds, so another worker takes each role over at its next
/// renewal (within 5 s) instead of after the lease expires (15 s). Call it once the tasks that
/// renew them have stopped.
async fn release_leases(pool: &Pool, worker: &str) {
    for name in LEADER_LEASES {
        let held = match apelora_persistence::leader_of(pool, name).await {
            Ok(Some((holder, generation, true))) if holder == worker => generation,
            Ok(_) => continue,
            Err(e) => {
                tracing::warn!(lease = name, error = %e, "leader: could not read the lease to give it up; it expires on its own");
                continue;
            }
        };
        let lease = apelora_persistence::Leadership {
            name: name.to_owned(),
            holder: worker.to_owned(),
            generation: held,
        };
        match apelora_persistence::release_leadership(pool, &lease).await {
            Ok(()) => tracing::info!(lease = name, "leader: lease given up for the shutdown"),
            Err(e) => {
                tracing::warn!(lease = name, error = %e, "leader: could not give the lease up; it expires on its own")
            }
        }
    }
}

/// Records which Apelora version completed the network sync, for the supervisor's sync after an
/// upgrade.
async fn record_synced(
    pool: &Pool,
    s: &network::NetworkSync,
    outcome: &Outcome,
) -> Result<(), StoreError> {
    if *outcome == Outcome::Succeeded {
        apelora_persistence::record_network_synced(
            pool,
            &s.application,
            &s.project,
            apelora_domain::VERSION,
        )
        .await?;
    }
    Ok(())
}

/// Syncs an application's networks from its recorded deployments (`{"application": …}`), e.g.
/// after the control plane drained replicas before an evacuation. Succeeds when there is nothing
/// to sync (no deployment, or one that does not enforce connections).
async fn resync(
    pool: &Pool,
    provider: &Provider,
    payload: &serde_json::Value,
) -> Result<Outcome, StoreError> {
    let Some(application) = payload.get("application").and_then(|a| a.as_str()) else {
        return Ok(Outcome::Rejected(
            "payload needs the application's name".into(),
        ));
    };
    for d in apelora_persistence::list_deployments(pool)
        .await?
        .iter()
        .filter(|d| d.application == application)
    {
        let Some(s) = supervisor::sync_request_for(d) else {
            continue;
        };
        let outcome = network::sync(pool, provider, &s).await;
        record_synced(pool, &s, &outcome).await?;
        if outcome != Outcome::Succeeded {
            return Ok(outcome);
        }
    }
    Ok(Outcome::Succeeded)
}

/// What a job works on, for logs: `project/name` for instance jobs, the application otherwise.
pub fn target_of(job: &ClaimedJob) -> String {
    let field = |k: &str| job.payload.get(k).and_then(serde_json::Value::as_str);
    match (field("project"), field("name"), field("application")) {
        (Some(p), Some(n), _) => format!("{p}/{n}"),
        (_, _, Some(a)) => a.to_owned(),
        _ => job
            .application_id
            .map_or_else(|| "-".to_owned(), |id| id.to_string()),
    }
}

/// Claims and runs at most one job. Returns `Ok(false)` when nothing was runnable.
pub async fn run_once(pool: &Pool, provider: &Provider, worker: &str) -> Result<bool, StoreError> {
    let Some((job, claimed_at)) = claim_next(pool, worker, &ClaimFilter::default()).await? else {
        return Ok(false);
    };
    run_claimed_job(
        pool,
        provider,
        worker,
        job,
        &Stop::never(),
        claimed_at,
        None,
    )
    .await
    .map(|()| true)
}

/// Fails the jobs lost on every attempt, then claims one job `filter` allows. Returns it with
/// the moment the claim was sent: the lease is counted from then, never later than the
/// database counts it.
async fn claim_next(
    pool: &Pool,
    worker: &str,
    filter: &ClaimFilter,
) -> Result<Option<(ClaimedJob, std::time::Instant)>, StoreError> {
    fail_lost(pool).await?;
    let claimed_at = std::time::Instant::now();
    Ok(claim_job_within(pool, worker, LEASE_SECS, filter)
        .await?
        .map(|job| (job, claimed_at)))
}

/// Runs a claimed job in its span. A database error while running it is logged once, there
/// (job, kind, request id), and returned.
async fn run_claimed_job(
    pool: &Pool,
    provider: &Provider,
    worker: &str,
    job: ClaimedJob,
    stop: &Stop,
    claimed_at: std::time::Instant,
    plane: Option<&std::sync::Arc<plane::Plane>>,
) -> Result<(), StoreError> {
    // Every line logged while the job runs (lifecycle, moves, storage, networks) carries it,
    // with the API request that queued the job ("-" when none did: supervisor, scheduler).
    let span = tracing::error_span!(
        "job",
        job = %job.id,
        kind = %job.kind,
        resource = %target_of(&job),
        sector = job.sector.as_deref().unwrap_or("-"),
        request_id = job.request_id.as_deref().unwrap_or("-"),
    );
    async {
        run_claimed_until(pool, provider, worker, job, stop, claimed_at, plane)
            .await
            .map(|_| ())
            .inspect_err(|error| {
                tracing::error!(error = %error, "job: database error while running the job; it is retried once its lease expires");
            })
    }
    .instrument(span)
    .await
}

/// Fails the jobs whose workers were lost on every allowed attempt ([`fail_lost_jobs`]), one
/// error line each in the job's span; an application operation's record is closed with it.
async fn fail_lost(pool: &Pool) -> Result<(), StoreError> {
    for lost in apelora_persistence::fail_lost_jobs(pool).await? {
        let span = tracing::error_span!(
            "job",
            job = %lost.id,
            kind = %lost.kind,
            request_id = lost.request_id.as_deref().unwrap_or("-"),
        );
        async {
            apelora_metrics::JOB_ATTEMPTS
                .inc(&[apelora_metrics::job_kind_label(&lost.kind), "failed"]);
            tracing::error!(lost = lost.lost, error = %lost.error, "job: failed; its workers stopped without a result on every attempt");
            if lost.kind == "application.operation" {
                operations::close_after_job_failed(pool, &lost.payload, &lost.error).await?;
            }
            Ok::<(), StoreError>(())
        }
        .instrument(span)
        .await?;
    }
    Ok(())
}

/// Text of a panic's payload, at most 500 characters.
fn panic_text(payload: &(dyn std::any::Any + Send)) -> String {
    let text = payload
        .downcast_ref::<&str>()
        .map(|s| (*s).to_owned())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "no message".to_owned());
    text.chars().take(500).collect()
}

#[cfg(test)]
async fn run_claimed(
    pool: &Pool,
    provider: &Provider,
    worker: &str,
    job: ClaimedJob,
) -> Result<bool, StoreError> {
    let claimed_at = std::time::Instant::now();
    run_claimed_until(
        pool,
        provider,
        worker,
        job,
        &Stop::never(),
        claimed_at,
        None,
    )
    .await
}

/// How an attempt's run ended, before its result is recorded.
enum Ended {
    /// The handler returned (or panicked, which is a failed attempt).
    Finished(Result<Outcome, StoreError>),
    /// The worker is stopping and the job did not finish in the drain time.
    HandedBack,
    /// This worker no longer holds the job's lease ([`lease::JobLease`]).
    Lost(lease::Lost),
}

/// Runs a claimed job on its own task, so a panic fails the attempt instead of ending the worker.
///
/// The job's lease is renewed in the background and confirmed again just before each change the
/// job sends to Incus (its provider is fenced by it, see [`lease`]). Once the lease is lost the
/// job is stopped at once and nothing more is written about it: another worker holds it, or will
/// once the lease runs out, and its attempt owns the result.
///
/// When `stop` is requested the job gets `stop.drain` to finish; after that its task is aborted
/// and the job handed back to the queue without using an attempt (as an attempt that waits
/// does), so another worker takes it at once. An Incus operation the job had started is recorded
/// on it, and the next attempt waits on that operation first, as after a crash. `claimed_at` is
/// when the claim was sent, the start of the lease as this worker counts it.
async fn run_claimed_until(
    pool: &Pool,
    provider: &Provider,
    worker: &str,
    job: ClaimedJob,
    stop: &Stop,
    claimed_at: std::time::Instant,
    plane: Option<&std::sync::Arc<plane::Plane>>,
) -> Result<bool, StoreError> {
    tracing::info!(
        generation = job.generation,
        attempt = job.attempts,
        max_attempts = job.max_attempts,
        priority = apelora_persistence::Priority::of_value(job.priority).label(),
        waited_secs = job.waited_secs.round(),
        "job: claimed"
    );
    let lease = lease::JobLease::new(
        pool.clone(),
        job.clone(),
        worker.to_owned(),
        lease::TIMING,
        claimed_at,
    );
    let keeper = tokio::spawn(lease.clone().keep().in_current_span());
    let started = std::time::Instant::now();
    let ended = if stop.is_requested() {
        // Claimed as the stop came: nothing ran, so it goes straight back.
        Ended::HandedBack
    } else if cancelled_before_start(&job) {
        Ended::Finished(Ok(Outcome::Cancelled(
            "cancelled before this attempt changed anything".into(),
        )))
    } else {
        let mut task = tokio::spawn({
            let (pool, provider, job, worker, fence, plane) = (
                pool.clone(),
                provider.clone(),
                job.clone(),
                worker.to_owned(),
                lease.clone(),
                plane.cloned(),
            );
            async move {
                // A job in another sector works through that sector's own connection (ADR 0018),
                // fenced by the plane's record there (ADR 0027); the home provider already is.
                match sectors::provider_for(&pool, &provider, job.sector.as_deref(), plane.as_ref())
                    .await
                {
                    Ok(Ok(p)) => handle(&pool, &p.fenced(fence), &job, &worker).await,
                    Ok(Err(refused)) => Ok(refused),
                    Err(e) => Err(e),
                }
            }
            .in_current_span()
        });
        let finished = |joined: Result<Result<Outcome, StoreError>, tokio::task::JoinError>| {
            Ended::Finished(match joined {
                Ok(outcome) => outcome,
                Err(e) if e.is_panic() => {
                    let text = panic_text(e.into_panic().as_ref());
                    tracing::error!(panic = %text, "job: the handler panicked; the attempt counts as failed");
                    Ok(Outcome::Failed(format!(
                        "the worker panicked while running this job: {text}"
                    )))
                }
                Err(e) => Ok(Outcome::Failed(format!("the job's task ended: {e}"))),
            })
        };
        let mut stop = stop.clone();
        let ended = tokio::select! {
            joined = &mut task => finished(joined),
            lost = lease.wait_lost() => Ended::Lost(lost),
            () = stop.wait() => {
                tracing::info!(drain_secs = stop.drain.as_secs(), "job: the worker is stopping; letting the job finish");
                tokio::select! {
                    joined = &mut task => finished(joined),
                    lost = lease.wait_lost() => Ended::Lost(lost),
                    () = tokio::time::sleep(stop.drain) => Ended::HandedBack,
                }
            }
        };
        if !matches!(ended, Ended::Finished(_)) {
            task.abort();
            // Stopped on purpose: what happens to the job is decided below.
            let _ = task.await;
        }
        ended
    };
    keeper.abort();
    // A handler that returned after its lease was lost (a change refused by the fence) has no
    // result to record: the job is not this worker's any more.
    let ended = match (ended, lease.lost()) {
        (Ended::Finished(_), Some(lost)) => Ended::Lost(lost),
        (ended, _) => ended,
    };
    let kind = apelora_metrics::job_kind_label(&job.kind);
    let record = |outcome: &str| {
        apelora_metrics::JOB_ATTEMPTS.inc(&[kind, outcome]);
        apelora_metrics::JOB_DURATION.observe(&[kind, outcome], started.elapsed().as_secs_f64());
    };
    let outcome = match ended {
        Ended::Finished(outcome) => Some(outcome),
        Ended::HandedBack => None,
        Ended::Lost(lost) => {
            record("lost");
            apelora_metrics::LEASE_LOST.inc(&[lost.stage]);
            tracing::warn!(stage = lost.stage, reason = %lost.reason, "job: stopped; this worker no longer holds the job's lease, so it sends no further change to Incus and records no result");
            return Ok(true);
        }
    };
    let Some(outcome) = outcome else {
        // Handed back: pending again and due now, the attempt not counted (`Waiting`).
        match complete_job(pool, &job, worker, &Outcome::Waiting(0)).await {
            Ok(()) => {
                record("handed_back");
                tracing::info!("job: handed back to the queue; another worker can take it at once");
            }
            Err(StoreError::Conflict(msg)) => {
                record("lost");
                apelora_metrics::LEASE_LOST.inc(&["complete"]);
                tracing::warn!(error = %msg, "job: not handed back (another worker holds it now)");
            }
            Err(e) => return Err(e),
        }
        return Ok(true);
    };
    let outcome = match outcome {
        Ok(o) => o,
        // Lost the job to another worker mid-way: its attempt owns the result now.
        Err(StoreError::Conflict(msg)) => {
            record("lost");
            apelora_metrics::LEASE_LOST.inc(&["handler"]);
            tracing::warn!(error = %msg, "job: stopped working on it (another worker holds it now)");
            return Ok(true);
        }
        Err(e) => return Err(e),
    };
    match complete_job(pool, &job, worker, &outcome).await {
        Ok(()) => {
            record(outcome_label(&job, &outcome));
            log_outcome(&job, &outcome);
            // A coordinator that failed for good without closing its operation (a panic, a
            // database error on every attempt) closes it here, so the application is not left
            // with an operation that never ends.
            if job.kind == "application.operation"
                && outcome_label(&job, &outcome) == "failed"
                && let Outcome::Failed(error) | Outcome::Retry(error) = &outcome
            {
                operations::close_after_job_failed(pool, &job.payload, error).await?;
            }
        }
        // Another worker took over after our lease expired; its result wins.
        Err(StoreError::Conflict(msg)) => {
            record("lost");
            apelora_metrics::LEASE_LOST.inc(&["complete"]);
            tracing::warn!(error = %msg, "job: result discarded (another worker holds it now)")
        }
        Err(e) => return Err(e),
    }
    Ok(true)
}

/// The first safe point of every job kind: claimed with a cancellation request and nothing of an
/// earlier attempt still in flight in Incus. A coordinating `application.operation` decides for
/// itself (it must close its operation record), so does `instance.move` (an earlier attempt may
/// have stopped the instance, which must run again before the job ends), and a job whose earlier
/// attempt left an Incus operation unfinished waits on it first, so the job never ends while
/// Incus is still changing something on its behalf.
///
/// The later safe points, per kind:
/// - `instance.start|stop|restart|delete|resize`: before each Incus change (`lifecycle`);
/// - `instance.create`: only before the instance exists; once created it gets its volumes and
///   is started, so a cancelled create never leaves a half-built instance;
/// - `instance.move`: while the instance is still on its original member (started again there
///   if the move had stopped it); once on the new member the move is finished;
/// - `instance.recover`: while the instance is still on the failed member; once relinked to
///   another member it is started there;
/// - `application.operation`: between phases; the running phase's instance jobs finish;
/// - `network.sync`, `volume.backup`: none after the start (each is one idempotent pass);
/// - `volume.restore`: after the safety backup, before the backup is copied over the volume
///   (the safety backup is kept); none once that copy has started, which is one Incus operation;
/// - `volume.export`: after Incus has written the archive, before anything is written to the
///   export directory (the archive in Incus is deleted);
/// - `volume.import`: none after the start (the import into Incus is one operation).
pub fn cancelled_before_start(job: &ClaimedJob) -> bool {
    job.cancel_requested
        && job.external_operation.is_none()
        && !matches!(job.kind.as_str(), "application.operation" | "instance.move")
}

/// The outcome of an attempt as a metrics label: a failure that will run again is a `retry`.
fn outcome_label(job: &ClaimedJob, outcome: &Outcome) -> &'static str {
    match outcome {
        Outcome::Succeeded => "succeeded",
        Outcome::Waiting(_) => "waiting",
        Outcome::Cancelled(_) => "cancelled",
        Outcome::Failed(_) | Outcome::Retry(_) if job.attempts < job.max_attempts => "retry",
        Outcome::Failed(_) | Outcome::Retry(_) => "failed",
        Outcome::Rejected(_) => "rejected",
    }
}

/// The back-off `complete_job` applies after `attempt`.
fn backoff_secs(attempt: i32) -> u32 {
    2u32.saturating_pow(attempt.max(0).unsigned_abs()).min(300)
}

/// One line per finished attempt: info when it succeeded, waits or is not ready yet, warn when it
/// failed and will be retried (with the back-off `complete_job` applies), error when it will not
/// run again.
fn log_outcome(job: &ClaimedJob, outcome: &Outcome) {
    let (attempt, max_attempts) = (job.attempts, job.max_attempts);
    match outcome {
        Outcome::Succeeded => tracing::info!(attempt, "job: succeeded"),
        Outcome::Waiting(secs) => tracing::debug!(after_secs = secs, "job: waiting; runs again"),
        Outcome::Cancelled(note) => {
            tracing::info!(attempt, %note, "job: cancelled on request at a safe point")
        }
        Outcome::Failed(error) if attempt < max_attempts => {
            tracing::warn!(attempt, max_attempts, retry_in_secs = backoff_secs(attempt), %error, "job: attempt failed; will be retried")
        }
        // Expected while things start: not a warning until the attempts run out.
        Outcome::Retry(waiting) if attempt < max_attempts => {
            tracing::info!(attempt, max_attempts, retry_in_secs = backoff_secs(attempt), %waiting, "job: not ready yet; runs again")
        }
        Outcome::Failed(error) | Outcome::Retry(error) => {
            tracing::error!(attempt, max_attempts, %error, "job: failed; no attempts left")
        }
        Outcome::Rejected(error) => {
            tracing::error!(attempt, %error, "job: rejected; retrying cannot help")
        }
    }
}

/// Processes jobs until `shutdown` resolves, up to `slots.jobs` at once, each on its own task
/// (ADR 0026). It claims while a slot is free and something runnable fits the limits, most urgent
/// first; with nothing to claim it waits for a job to be queued (`LISTEN`, see [`wake`]), for a
/// running job to end, or `idle`, whichever comes first. Once `shutdown` resolves it claims
/// nothing more; each running job gets [`DRAIN`] to finish and is otherwise handed back to the
/// queue. Then the worker is recorded as stopped.
pub async fn run(
    pool: Pool,
    provider: Provider,
    worker: String,
    idle: Duration,
    slots: Slots,
    shutdown: impl std::future::Future<Output = ()>,
) {
    run_draining(pool, provider, worker, idle, DRAIN, slots, None, shutdown).await;
}

/// [`run`] with the time a stopping job gets, and the plane this worker checks (ADR 0027):
/// with one, nothing is claimed while the plane is stopped, and a job in a sector changes it
/// only on a record confirmed there. The home `provider` is expected to carry the plane's fence
/// already ([`plane::Plane::home_fence`]).
#[allow(clippy::too_many_arguments)]
async fn run_draining(
    pool: Pool,
    provider: Provider,
    worker: String,
    idle: Duration,
    drain: Duration,
    slots: Slots,
    plane: Option<std::sync::Arc<plane::Plane>>,
    shutdown: impl std::future::Future<Output = ()>,
) {
    tokio::pin!(shutdown);
    let (stop_tx, requested) = watch::channel(false);
    let stop = Stop { requested, drain };
    // Says "alive" from its own task, so a long job never makes the worker look dead.
    let beats = tokio::spawn(heartbeat(pool.clone(), worker.clone(), HEARTBEAT));
    let mut wake = wake::JobWake::listen(pool.clone()).await;
    let claim_failing = apelora_telemetry::Episode::new();
    apelora_metrics::WORKER_JOB_SLOTS.set(&[], slots.jobs as f64);
    tracing::info!(
        slots = slots.jobs,
        sector_jobs = slots.sector_jobs,
        kind_jobs = ?slots.kind_jobs,
        "job: running up to this many jobs at once; the last slot is kept for recovery"
    );
    let mut tasks: tokio::task::JoinSet<()> = tokio::task::JoinSet::new();
    let mut running: std::collections::HashMap<tokio::task::Id, slots::Running> =
        std::collections::HashMap::new();
    loop {
        // A stopped plane claims nothing (ADR 0027); the plane logs why, and the check before
        // each claim is how a worker notices first.
        let plane_stopped = match &plane {
            Some(p) => p.before_claim().await.is_err(),
            None => false,
        };
        if !stop.is_requested() && !plane_stopped {
            loop {
                let now: Vec<slots::Running> = running.values().cloned().collect();
                let Some(filter) = slots.filter(&now) else {
                    break;
                };
                match claim_next(&pool, &worker, &filter).await {
                    Ok(Some((job, claimed_at))) => {
                        if claim_failing.ends() {
                            tracing::info!("job: claiming jobs again");
                        }
                        let entry = slots::Running::of(&job);
                        let label = entry.priority.label();
                        apelora_metrics::WORKER_JOBS_RUNNING.add(&[label], 1.0);
                        apelora_metrics::JOB_QUEUE_WAIT.observe(&[label], job.waited_secs);
                        let (pool, provider, worker, stop, plane) = (
                            pool.clone(),
                            provider.clone(),
                            worker.clone(),
                            stop.clone(),
                            plane.clone(),
                        );
                        let handle = tasks.spawn(async move {
                            // Logged in the job's span; the job is retried once its lease expires.
                            let _ = run_claimed_job(
                                &pool,
                                &provider,
                                &worker,
                                job,
                                &stop,
                                claimed_at,
                                plane.as_ref(),
                            )
                            .await;
                        });
                        running.insert(handle.id(), entry);
                    }
                    Ok(None) => break,
                    Err(e) => {
                        apelora_metrics::STORE_ERRORS.inc(&[if e.is_unavailable() {
                            "store_unavailable"
                        } else {
                            "store_error"
                        }]);
                        // The database being away lasts: said when it starts, at debug while it goes on.
                        if claim_failing.begins() {
                            tracing::error!(error = %e, idle_secs = idle.as_secs_f64(), "job: cannot claim jobs; backing off");
                        } else {
                            tracing::debug!(error = %e, "job: still cannot claim jobs");
                        }
                        break;
                    }
                }
            }
        }
        if stop.is_requested() && tasks.is_empty() {
            break;
        }
        tokio::select! {
            Some(ended) = tasks.join_next_with_id() => {
                let id = match ended {
                    Ok((id, ())) => id,
                    Err(e) => {
                        // The job's own task contains panics; this one should never end so.
                        tracing::error!(error = %e, "job: the task running a job ended unexpectedly; the job is retried once its lease expires");
                        e.id()
                    }
                };
                if let Some(ended) = running.remove(&id) {
                    apelora_metrics::WORKER_JOBS_RUNNING.add(&[ended.priority.label()], -1.0);
                }
            }
            () = &mut shutdown, if !stop.is_requested() => {
                stop_tx.send_replace(true);
            }
            () = wake.wait(idle), if !stop.is_requested() => {}
        }
    }
    beats.abort();
    if let Err(e) = apelora_persistence::status::worker_stopped(&pool, &worker).await {
        tracing::warn!(error = %e, "heartbeat: could not record the shutdown");
    }
    tracing::info!("worker stopped");
}

/// How often a worker writes its heartbeat (the Health page calls it lost after 45 s).
pub const HEARTBEAT: Duration = Duration::from_secs(15);

/// The host name for the heartbeat: the kernel's (Linux), `HOSTNAME`, or `unknown`.
fn host_name() -> String {
    std::fs::read_to_string("/proc/sys/kernel/hostname")
        .ok()
        .or_else(|| std::env::var("HOSTNAME").ok())
        .map(|h| {
            h.trim()
                .chars()
                .filter(|c| !c.is_control())
                .take(200)
                .collect::<String>()
        })
        .filter(|h| !h.is_empty())
        .unwrap_or_else(|| "unknown".into())
}

/// Watches the database's standby for as long as the worker runs, and says in the log and as a
/// metric when changes begin to wait for it and when they go on. The worker's own changes wait
/// with the rest: it starts nothing that a promoted standby would not know about.
pub async fn watch_standby(standby: std::sync::Arc<apelora_persistence::standby::Standby>) {
    apelora_metrics::DB_CHANGES_HELD.set(&[], 0.0);
    standby
        .watch(|held_up| {
            apelora_metrics::DB_CHANGES_HELD.set(&[], f64::from(u8::from(held_up.is_some())));
            match held_up {
                Some(why) => {
                    tracing::error!("jobs and recovery wait until the standby is back: {why}")
                }
                None => tracing::info!(
                    "the database's standby confirms changes again: jobs and recovery go on"
                ),
            }
        })
        .await;
}

/// Registers the worker, then writes a heartbeat every `every` until aborted. A database
/// outage is logged when it starts and when it ends, not on every beat.
pub async fn heartbeat(pool: Pool, worker: String, every: Duration) {
    let (host, version) = (host_name(), apelora_domain::VERSION);
    let mut failing =
        match apelora_persistence::status::worker_started(&pool, &worker, &host, version).await {
            Ok(()) => false,
            Err(e) => {
                tracing::warn!(error = %e, "heartbeat: could not register the worker; retrying");
                true
            }
        };
    let mut tick = tokio::time::interval(every);
    tick.tick().await;
    loop {
        tick.tick().await;
        match apelora_persistence::status::worker_heartbeat(&pool, &worker, &host, version).await {
            Ok(()) if failing => {
                tracing::info!("heartbeat: written again");
                failing = false;
            }
            Ok(()) => {}
            Err(e) if !failing => {
                tracing::warn!(error = %e, "heartbeat: could not be written; the Health page will show this worker as lost");
                failing = true;
            }
            Err(_) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use apelora_incus_adapter::MockIncus;
    use apelora_persistence::{claim_job, enqueue_job, get_job, job_status};
    use serde_json::json;

    fn mock() -> Provider {
        Provider::Mock(MockIncus::default())
    }

    #[test]
    fn a_job_names_its_target_for_logs() {
        let job = |payload: serde_json::Value| ClaimedJob {
            id: uuid::Uuid::nil(),
            kind: "x".into(),
            application_id: None,
            payload,
            attempts: 1,
            max_attempts: 5,
            generation: 1,
            external_operation: None,
            request_id: None,
            cancel_requested: false,
            sector: None,
            priority: 1,
            waited_secs: 0.0,
        };
        assert_eq!(
            target_of(&job(json!({ "project": "apelora", "name": "web-01" }))),
            "apelora/web-01"
        );
        assert_eq!(
            target_of(&job(json!({ "application": "shop", "project": "apelora" }))),
            "shop"
        );
        assert_eq!(target_of(&job(json!({}))), "-");
    }

    async fn drain(pool: &Pool, provider: &Provider) {
        while run_once(pool, provider, "test-worker").await.expect("run") {}
    }

    // Since jobs run side by side (ADR 0026) a sync retried after a failure can run after a newer
    // sync of the same application. On the lab (2026-12-12) the sync of the full design ran after
    // the sync of the empty one and made the removed network and ACLs again.
    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_sync_older_than_another_sync_of_its_application_changes_nothing(pool: Pool) {
        let provider = mock();
        let sync = |application: &str, modules: serde_json::Value| {
            json!({ "project": "apelora", "application": application, "uplink": "incusbr0",
                    "modules": modules, "connections": [] })
        };
        let old = enqueue_job(
            &pool,
            "network.sync",
            None,
            &sync("shop", json!(["web-01"])),
            None,
        )
        .await
        .expect("enqueue")
        .id();
        let newer = enqueue_job(&pool, "network.sync", None, &sync("shop", json!([])), None)
            .await
            .expect("enqueue")
            .id();
        enqueue_job(&pool, "network.sync", None, &sync("blog", json!([])), None)
            .await
            .expect("enqueue");
        let job = claim_job(&pool, "w", 30)
            .await
            .expect("claim")
            .expect("job");
        assert_eq!(job.id, old);
        assert_eq!(
            handle(&pool, &provider, &job, "w").await.expect("handle"),
            Outcome::Succeeded
        );
        assert!(
            provider
                .network("apelora", &apelora_domain::network::network_name("shop"))
                .await
                .expect("network")
                .is_none(),
            "the older sync made the application's network"
        );
        // The newest sync of each application runs as usual.
        assert_eq!(
            apelora_persistence::newer_network_sync(&pool, newer)
                .await
                .expect("query"),
            None
        );
    }

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn processes_known_jobs_and_fails_unknown_kinds(pool: Pool) {
        let ok = enqueue_job(&pool, "noop", None, &json!({}), None)
            .await
            .expect("enqueue")
            .id();
        let unknown = enqueue_job(&pool, "deploy-v99", None, &json!({}), None)
            .await
            .expect("enqueue")
            .id();
        sqlx::query("UPDATE jobs SET max_attempts = 1 WHERE id = $1")
            .bind(unknown)
            .execute(&pool)
            .await
            .expect("cap");
        drain(&pool, &mock()).await;
        assert_eq!(job_status(&pool, ok).await.expect("status").0, "succeeded");
        let (status, _, err) = job_status(&pool, unknown).await.expect("status");
        assert_eq!(status, "failed");
        assert!(
            err.unwrap_or_default()
                .contains("no handler for job kind 'deploy-v99'")
        );
    }

    /// The stop request reaches readiness: `/readyz` of the process's listener answers 503 from
    /// the moment the worker is asked to stop.
    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn asking_the_worker_to_stop_makes_it_not_ready(pool: Pool) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        tokio::spawn(crate::metrics::serve(listener, Some(pool.clone()), None));
        tokio::time::timeout(
            Duration::from_secs(10),
            serve(pool, mock(), "stop-test".into(), async {}),
        )
        .await
        .expect("stops in time")
        .expect("serve");
        let mut s = tokio::net::TcpStream::connect(addr).await.expect("connect");
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        s.write_all(b"GET /readyz HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
            .await
            .expect("write");
        let mut out = String::new();
        s.read_to_string(&mut out).await.expect("read");
        assert!(out.starts_with("HTTP/1.1 503"), "{out}");
        assert!(out.contains("the worker is stopping"), "{out}");
    }

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn run_stops_on_shutdown(pool: Pool) {
        // Shut down once the worker has registered (a fixed delay was too short when many
        // database tests run at once), so the test checks the result, not a race.
        let registered = {
            let pool = pool.clone();
            async move {
                while apelora_persistence::status::workers(&pool)
                    .await
                    .map_or(true, |w| w.is_empty())
                {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            }
        };
        let handle = tokio::spawn(run(
            pool.clone(),
            mock(),
            "test-worker".into(),
            Duration::from_millis(20),
            Slots::default(),
            registered,
        ));
        tokio::time::timeout(Duration::from_secs(5), handle)
            .await
            .expect("stops in time")
            .expect("join");
        // It registered its heartbeat and said it stopped cleanly.
        let w = apelora_persistence::status::workers(&pool)
            .await
            .expect("workers");
        assert_eq!(w.len(), 1);
        assert_eq!(w[0].id, "test-worker");
        assert_eq!(w[0].version, apelora_domain::VERSION);
        assert!(w[0].stopped_at.is_some());
    }

    async fn attempts_of(
        pool: &Pool,
        id: uuid::Uuid,
    ) -> Vec<(i32, Option<String>, Option<String>)> {
        sqlx::query_as(
            "SELECT attempt, outcome, error FROM job_attempts WHERE job_id = $1 ORDER BY attempt",
        )
        .bind(id)
        .fetch_all(pool)
        .await
        .expect("attempts")
    }

    /// A job whose worker dies on every attempt (here: claimed, then its lease left to expire)
    /// is failed once its attempts are used up, instead of being claimed again forever.
    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_job_whose_worker_is_lost_on_every_attempt_fails_when_its_attempts_are_used(
        pool: Pool,
    ) {
        let id = job(&pool, "noop", json!({})).await;
        sqlx::query("UPDATE jobs SET max_attempts = 2 WHERE id = $1")
            .bind(id)
            .execute(&pool)
            .await
            .expect("cap");
        for _ in 0..2 {
            claim_job(&pool, "crashing-worker", LEASE_SECS)
                .await
                .expect("claim")
                .expect("the job");
            sqlx::query("UPDATE jobs SET lease_until = now() - interval '1 second' WHERE id = $1")
                .bind(id)
                .execute(&pool)
                .await
                .expect("expire");
        }
        // The next worker does not run it a third time: it fails the job and says why.
        run_once(&pool, &mock(), "w").await.expect("run");
        let j = get_job(&pool, id).await.expect("job");
        assert_eq!(j.status, "failed");
        assert_eq!(j.attempts, 2, "no third attempt");
        assert!(
            j.last_error
                .as_deref()
                .is_some_and(|e| e.contains("stopped without a result 2 times")),
            "{:?}",
            j.last_error
        );
        let attempts = attempts_of(&pool, id).await;
        assert_eq!(attempts.len(), 2);
        assert!(
            attempts.iter().all(|a| a.1.as_deref() == Some("lost")),
            "{attempts:?}"
        );
        assert!(!run_once(&pool, &mock(), "w").await.expect("run"));
    }

    /// A handler that panics fails its attempt (retried like any failure); the worker lives on
    /// and runs the next job.
    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_panicking_job_fails_its_attempt_and_the_worker_goes_on(pool: Pool) {
        let bad = job(&pool, "test.panic", json!({})).await;
        sqlx::query("UPDATE jobs SET max_attempts = 1 WHERE id = $1")
            .bind(bad)
            .execute(&pool)
            .await
            .expect("cap");
        let good = job(&pool, "noop", json!({})).await;
        drain(&pool, &mock()).await;
        let j = get_job(&pool, bad).await.expect("job");
        assert_eq!(j.status, "failed");
        assert!(
            j.last_error
                .as_deref()
                .is_some_and(|e| e.contains("panicked") && e.contains("test job panics")),
            "{:?}",
            j.last_error
        );
        assert_eq!(
            attempts_of(&pool, bad).await[0].1.as_deref(),
            Some("failed")
        );
        assert_eq!(get_job(&pool, good).await.expect("job").status, "succeeded");
    }

    /// Polls until `job` is in `status`, for up to a minute (the machine may be busy).
    async fn wait_for_status(pool: &Pool, job: uuid::Uuid, status: &str) {
        let reached = async {
            while job_status(pool, job).await.expect("status").0 != status {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(60), reached)
            .await
            .unwrap_or_else(|_| panic!("job {job} never became {status}"));
    }

    /// A worker runs several jobs at once: a recovery queued while a slow job runs does not wait
    /// for it (ADR 0026).
    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_recovery_job_runs_while_a_slow_job_is_running(pool: Pool) {
        let slow = job(&pool, "test.sleep", json!({ "ms": 600_000 })).await;
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let worker = tokio::spawn(run_draining(
            pool.clone(),
            mock(),
            "w-slots".into(),
            Duration::from_millis(50),
            Duration::from_millis(100),
            Slots::default(),
            None,
            async move {
                let _ = stopped.await;
            },
        ));
        wait_for_status(&pool, slow, "running").await;
        let recovery = job(&pool, "instance.recover", json!({})).await;
        // Rejected at once for its missing payload: what matters is that it ran.
        let ran = async {
            while job_status(&pool, recovery).await.expect("status").0 == "pending" {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        let ran = tokio::time::timeout(Duration::from_secs(60), ran).await;
        assert_eq!(
            job_status(&pool, slow).await.expect("status").0,
            "running",
            "the slow job is still running"
        );
        let _ = stop.send(());
        tokio::time::timeout(Duration::from_secs(60), worker)
            .await
            .expect("stops in time")
            .expect("join");
        assert!(ran.is_ok(), "the recovery waited for the slow job");
    }

    /// Ordinary work never takes a worker's last free slot: with two slots, a second slow job
    /// waits while one runs, and a recovery queued after it runs at once.
    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn ordinary_work_leaves_the_last_slot_to_recovery(pool: Pool) {
        let first = job(&pool, "test.sleep", json!({ "ms": 600_000 })).await;
        let second = job(&pool, "test.sleep", json!({ "ms": 600_000 })).await;
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let worker = tokio::spawn(run_draining(
            pool.clone(),
            mock(),
            "w-two".into(),
            Duration::from_millis(50),
            Duration::from_millis(100),
            Slots::with_jobs(2),
            None,
            async move {
                let _ = stopped.await;
            },
        ));
        wait_for_status(&pool, first, "running").await;
        let recovery = job(&pool, "instance.recover", json!({})).await;
        wait_for_status(&pool, recovery, "failed").await;
        assert_eq!(
            job_status(&pool, second).await.expect("status").0,
            "pending",
            "the second ordinary job did not take the slot kept for recovery"
        );
        let _ = stop.send(());
        tokio::time::timeout(Duration::from_secs(60), worker)
            .await
            .expect("stops in time")
            .expect("join");
    }

    /// Runs a worker with `drain` until `job` is running, then stops it and waits for it.
    async fn stop_while_running(pool: &Pool, job: uuid::Uuid, drain: Duration) {
        let running = {
            let pool = pool.clone();
            async move {
                while job_status(&pool, job).await.expect("status").0 != "running" {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            }
        };
        let handle = tokio::spawn(run_draining(
            pool.clone(),
            mock(),
            "w-stop".into(),
            Duration::from_millis(20),
            drain,
            // One slot, so what the stop leaves unclaimed is plain to see.
            Slots::one(),
            None,
            running,
        ));
        tokio::time::timeout(Duration::from_secs(10), handle)
            .await
            .expect("stops in time")
            .expect("join");
        let w = apelora_persistence::status::workers(pool)
            .await
            .expect("workers");
        assert!(w[0].stopped_at.is_some(), "recorded as stopped");
    }

    /// A stop gives the running job the drain time, then hands it back without using an
    /// attempt, so another worker can take it at once; nothing else is claimed meanwhile.
    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_stopping_worker_hands_back_a_job_that_does_not_finish_in_the_drain_time(pool: Pool) {
        let slow = job(&pool, "test.sleep", json!({ "ms": 60_000 })).await;
        stop_while_running(&pool, slow, Duration::from_millis(200)).await;
        let j = get_job(&pool, slow).await.expect("job");
        assert_eq!(j.status, "pending");
        assert_eq!(j.attempts, 0, "the attempt is not counted");
        assert_eq!(
            attempts_of(&pool, slow).await[0].1.as_deref(),
            Some("waiting")
        );
        let (owner, due): (Option<String>, bool) =
            sqlx::query_as("SELECT lease_owner, run_after <= now() FROM jobs WHERE id = $1")
                .bind(slow)
                .fetch_one(&pool)
                .await
                .expect("lease");
        assert_eq!((owner, due), (None, true), "free and due now");
        let next = claim_job(&pool, "w-peer", LEASE_SECS)
            .await
            .expect("claim")
            .expect("another worker takes it at once");
        assert_eq!(next.id, slow);
    }

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_stopping_worker_lets_a_job_finish_within_the_drain_time(pool: Pool) {
        let short = job(&pool, "test.sleep", json!({ "ms": 300 })).await;
        let after = job(&pool, "noop", json!({})).await;
        sqlx::query("UPDATE jobs SET created_at = created_at + interval '1 second' WHERE id = $1")
            .bind(after)
            .execute(&pool)
            .await
            .expect("order");
        stop_while_running(&pool, short, Duration::from_secs(5)).await;
        assert_eq!(
            get_job(&pool, short).await.expect("job").status,
            "succeeded"
        );
        assert_eq!(
            get_job(&pool, after).await.expect("job").status,
            "pending",
            "nothing new is claimed once the stop is requested"
        );
    }

    /// The leases of the supervisor, the outbox relay, the alert evaluator and job retention are
    /// given up when the worker stops, so a peer need not wait for them to expire.
    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_stopping_worker_gives_up_its_leader_leases(pool: Pool) {
        let held_all = {
            let pool = pool.clone();
            async move {
                loop {
                    let mut held = 0;
                    for name in LEADER_LEASES {
                        if let Ok(Some((holder, _, true))) =
                            apelora_persistence::leader_of(&pool, name).await
                            && holder == "w-leader"
                        {
                            held += 1;
                        }
                    }
                    if held == LEADER_LEASES.len() {
                        return;
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            }
        };
        let handle = tokio::spawn(serve(pool.clone(), mock(), "w-leader".into(), held_all));
        tokio::time::timeout(Duration::from_secs(30), handle)
            .await
            .expect("stops in time")
            .expect("join")
            .expect("serve");
        for name in LEADER_LEASES {
            let (holder, _, valid) = apelora_persistence::leader_of(&pool, name)
                .await
                .expect("lease")
                .expect("row");
            assert_eq!(holder, "w-leader");
            assert!(!valid, "{name} given up");
            assert!(
                apelora_persistence::acquire_leadership(&pool, name, "w-peer", 15.0)
                    .await
                    .expect("acquire")
                    .is_some(),
                "a peer takes {name} at once"
            );
        }
    }

    /// An operation still unfinished a day after it was requested fails with what was still
    /// running, and the instance jobs it was waiting for are cancelled.
    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn an_operation_past_its_deadline_fails_and_cancels_what_it_waited_for(pool: Pool) {
        let provider = mock();
        create_instance(&pool, &provider, "web").await;
        let app = apelora_persistence::create_application(&pool, "shop")
            .await
            .expect("app");
        let op = operation(&pool, app.id, "stop", phases(&[("stop", &["web"])])).await;
        assert!(
            run_once(&pool, &provider, "w")
                .await
                .expect("queue the phase")
        );
        let stop: uuid::Uuid =
            sqlx::query_scalar("SELECT id FROM jobs WHERE kind = 'instance.stop'")
                .fetch_one(&pool)
                .await
                .expect("stop job");
        // The instance job never gets a worker; the operation was requested 25 hours ago.
        sqlx::query("UPDATE jobs SET run_after = now() + interval '1 day' WHERE id = $1")
            .bind(stop)
            .execute(&pool)
            .await
            .expect("hold");
        sqlx::query("UPDATE application_operations SET created_at = now() - interval '25 hours' WHERE id = $1")
            .bind(op.id)
            .execute(&pool)
            .await
            .expect("age");
        sqlx::query("UPDATE jobs SET run_after = now() WHERE kind = 'application.operation'")
            .execute(&pool)
            .await
            .expect("due");
        assert!(run_once(&pool, &provider, "w").await.expect("look again"));
        let done = apelora_persistence::lifecycle::get_operation(&pool, op.id)
            .await
            .expect("op")
            .expect("row");
        assert_eq!(done.state, "failed");
        assert!(
            done.error
                .as_deref()
                .is_some_and(|e| e.contains("web: not finished 24 h after")),
            "{:?}",
            done.error
        );
        assert_eq!(get_job(&pool, stop).await.expect("job").status, "cancelled");
        assert_eq!(status_of(&provider, "web").await, "Running");
    }

    /// A coordinator whose worker is lost on every attempt fails, and so does its operation, so
    /// the application can take another one.
    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_lost_coordinator_closes_its_operation(pool: Pool) {
        let app = apelora_persistence::create_application(&pool, "shop")
            .await
            .expect("app");
        let op = operation(&pool, app.id, "stop", phases(&[("stop", &["web"])])).await;
        sqlx::query("UPDATE jobs SET max_attempts = 1 WHERE kind = 'application.operation'")
            .execute(&pool)
            .await
            .expect("cap");
        claim_job(&pool, "crashing-worker", LEASE_SECS)
            .await
            .expect("claim")
            .expect("the coordinator");
        sqlx::query("UPDATE jobs SET lease_until = now() - interval '1 second'")
            .execute(&pool)
            .await
            .expect("expire");
        run_once(&pool, &mock(), "w").await.expect("run");
        let done = apelora_persistence::lifecycle::get_operation(&pool, op.id)
            .await
            .expect("op")
            .expect("row");
        assert_eq!(done.state, "failed");
        assert!(
            done.error
                .as_deref()
                .is_some_and(|e| e.contains("stopped without a result once")),
            "{:?}",
            done.error
        );
    }

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn heartbeats_keep_coming_while_a_worker_runs(pool: Pool) {
        let beats = tokio::spawn(heartbeat(
            pool.clone(),
            "w-beat".into(),
            Duration::from_millis(50),
        ));
        let first_seen = || async {
            apelora_persistence::status::workers(&pool)
                .await
                .expect("workers")
                .first()
                .map(|w| w.last_seen)
        };
        let mut first = None;
        for _ in 0..100 {
            first = first_seen().await;
            if first.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let first = first.expect("registered");
        let mut later = first;
        for _ in 0..100 {
            later = first_seen().await.expect("still there");
            if later > first {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        beats.abort();
        assert!(later > first, "a heartbeat moved last_seen forward");
    }

    async fn job(pool: &Pool, kind: &str, payload: serde_json::Value) -> uuid::Uuid {
        enqueue_job(pool, kind, None, &payload, None)
            .await
            .expect("enqueue")
            .id()
    }

    const PLANE_FAST: plane::Timing = plane::Timing {
        fresh: Duration::from_millis(100),
        every: Duration::from_millis(100),
    };

    fn plane_config(
        row: &apelora_persistence::plane::PlaneRow,
        epoch: i64,
    ) -> std::collections::BTreeMap<String, String> {
        std::collections::BTreeMap::from([
            (
                apelora_incus_adapter::plane::PLANE_ID_KEY.to_owned(),
                row.id.to_string(),
            ),
            (
                apelora_incus_adapter::plane::PLANE_EPOCH_KEY.to_owned(),
                epoch.to_string(),
            ),
        ])
    }

    fn web_spec(name: &str) -> serde_json::Value {
        json!({ "project": "apelora", "name": name, "kind": "container",
            "source": { "protocol": "oci", "server": "https://registry.example", "alias": "nginx:1.29" },
            "start": true })
    }

    /// ADR 0027: a worker whose plane a newer copy has superseded claims no job and changes
    /// nothing; once its plane is the one recorded again, it claims the job and runs it.
    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_worker_of_a_superseded_plane_claims_nothing_and_changes_nothing(pool: Pool) {
        let home = MockIncus::default();
        let raw = Provider::Mock(home.clone());
        let me = apelora_persistence::plane::get(&pool).await.expect("plane");
        home.put_plane_config("apelora", plane_config(&me, me.epoch + 1));
        let plane = plane::Plane::new(
            pool.clone(),
            "w-plane".into(),
            raw.clone(),
            "apelora".into(),
            PLANE_FAST,
        );
        let create = job(&pool, "instance.create", web_spec("web-01")).await;
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let worker = tokio::spawn(run_draining(
            pool.clone(),
            raw.fenced(plane.home_fence()),
            "w-plane".into(),
            Duration::from_millis(50),
            Duration::from_millis(100),
            Slots::default(),
            Some(plane.clone()),
            async move {
                let _ = stopped.await;
            },
        ));
        tokio::time::sleep(Duration::from_millis(800)).await;
        let (status, attempts, _) = job_status(&pool, create).await.expect("status");
        assert_eq!((status.as_str(), attempts), ("pending", 0), "not claimed");
        assert_eq!(raw.instance("apelora", "web-01").await, Ok(None));
        assert!(plane.stopped().is_some());

        // The record names this plane again (`plane advance` ran on it).
        sqlx::query("UPDATE plane SET epoch = epoch + 2")
            .execute(&pool)
            .await
            .expect("advance");
        plane.check_all().await;
        wait_for_status(&pool, create, "succeeded").await;
        assert!(
            raw.instance("apelora", "web-01")
                .await
                .expect("read")
                .is_some()
        );
        drop(stop);
        tokio::time::timeout(Duration::from_secs(10), worker)
            .await
            .expect("stops")
            .expect("join");
    }

    /// ADR 0027: a job in a sector changes it only on a record confirmed there. With the
    /// sector's record unreadable, its change is refused and nothing is created there, while a
    /// home job runs.
    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_sector_job_changes_the_sector_only_on_its_confirmed_record(pool: Pool) {
        let home = MockIncus::default();
        let raw = Provider::Mock(home.clone());
        let mut tx = apelora_persistence::begin(&pool).await.expect("tx");
        apelora_persistence::sectors::add(
            &mut tx,
            &apelora_domain::sites::SectorRegistration {
                name: "b".into(),
                site: "site-b".into(),
                url: "https://b.invalid:8443".into(),
                credentials: "B".into(),
            },
            "user:test",
        )
        .await
        .expect("sector");
        sqlx::query("UPDATE sectors SET projects = '{apelora}' WHERE name = 'b'")
            .execute(&mut *tx)
            .await
            .expect("admit");
        let app = apelora_persistence::ensure_application_tx(&mut tx, "away")
            .await
            .expect("app");
        apelora_persistence::sectors::pin_application_in(&mut tx, app.id, Some("b"))
            .await
            .expect("pin");
        tx.commit().await.expect("commit");
        let sector = home.sector("b");
        sector.set_plane_unreachable(true);
        let plane = plane::Plane::new(
            pool.clone(),
            "w-plane".into(),
            raw.clone(),
            "apelora".into(),
            PLANE_FAST,
        );
        let away = enqueue_job(
            &pool,
            "instance.create",
            Some(app.id),
            &web_spec("away-01"),
            None,
        )
        .await
        .expect("enqueue")
        .id();
        sqlx::query("UPDATE jobs SET max_attempts = 1 WHERE id = $1")
            .bind(away)
            .execute(&pool)
            .await
            .expect("cap");
        let here = job(&pool, "instance.create", web_spec("home-01")).await;
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let worker = tokio::spawn(run_draining(
            pool.clone(),
            raw.fenced(plane.home_fence()),
            "w-plane".into(),
            Duration::from_millis(50),
            Duration::from_millis(100),
            Slots::default(),
            Some(plane.clone()),
            async move {
                let _ = stopped.await;
            },
        ));
        wait_for_status(&pool, here, "succeeded").await;
        wait_for_status(&pool, away, "failed").await;
        let failed = get_job(&pool, away).await.expect("job");
        assert!(
            failed
                .last_error
                .as_deref()
                .is_some_and(|e| e.contains("could not confirm this plane on sector b")),
            "{:?}",
            failed.last_error
        );
        assert_eq!(
            Provider::Mock(sector.clone())
                .instance("apelora", "away-01")
                .await,
            Ok(None),
            "nothing created in the sector"
        );
        assert_eq!(plane.stopped(), None, "the plane itself goes on");
        drop(stop);
        tokio::time::timeout(Duration::from_secs(10), worker)
            .await
            .expect("stops")
            .expect("join");
    }

    /// ADR 0018: a job of an application that lives in a registered sector creates its instance
    /// in that sector's cluster (here its own mock), never on the home sector; a job whose sector
    /// is no longer registered is rejected without touching anything.
    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_job_works_in_its_applications_sector_only(pool: Pool) {
        let home = MockIncus::default();
        let provider = Provider::Mock(home.clone());
        let mut tx = apelora_persistence::begin(&pool).await.expect("tx");
        apelora_persistence::sectors::add(
            &mut tx,
            &apelora_domain::sites::SectorRegistration {
                name: "b".into(),
                site: "site-b".into(),
                url: "https://b.invalid:8443".into(),
                credentials: "B".into(),
            },
            "user:test",
        )
        .await
        .expect("sector");
        let app = apelora_persistence::ensure_application_tx(&mut tx, "away")
            .await
            .expect("app");
        apelora_persistence::sectors::pin_application_in(&mut tx, app.id, Some("b"))
            .await
            .expect("pin");
        tx.commit().await.expect("commit");
        let spec = json!({ "project": "apelora", "name": "away-web-01", "kind": "container",
            "source": { "protocol": "oci", "server": "https://registry.example", "alias": "nginx:1.29" },
            "start": true });
        let create = enqueue_job(&pool, "instance.create", Some(app.id), &spec, None)
            .await
            .expect("enqueue")
            .id();
        drain(&pool, &provider).await;
        let done = get_job(&pool, create).await.expect("job");
        assert_eq!(done.status, "succeeded", "{:?}", done.last_error);
        assert_eq!(done.sector.as_deref(), Some("b"));
        let there = Provider::Mock(home.sector("b"))
            .instance("apelora", "away-web-01")
            .await
            .expect("read")
            .expect("created in sector b");
        assert_eq!(there.status, "Running");
        assert!(
            there.location.starts_with("b-member-"),
            "{}",
            there.location
        );
        assert_eq!(
            provider.instance("apelora", "away-web-01").await,
            Ok(None),
            "nothing on the home sector"
        );

        let gone = enqueue_job(
            &pool,
            "instance.stop",
            Some(app.id),
            &json!({ "project": "apelora", "name": "away-web-01" }),
            None,
        )
        .await
        .expect("enqueue")
        .id();
        sqlx::query("UPDATE jobs SET sector = 'forgotten' WHERE id = $1")
            .bind(gone)
            .execute(&pool)
            .await
            .expect("update");
        drain(&pool, &provider).await;
        let j = get_job(&pool, gone).await.expect("job");
        assert_eq!(j.status, "failed");
        assert!(
            j.last_error
                .as_deref()
                .is_some_and(|e| e.contains("sector forgotten is not registered")),
            "{:?}",
            j.last_error
        );
        assert_eq!(j.attempts, 1, "rejected, not retried");
    }

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_resize_job_changes_an_instances_limits_in_place_and_repeating_it_changes_nothing(
        pool: Pool,
    ) {
        let provider = mock();
        let create = job(
            &pool,
            "instance.create",
            json!({ "project": "apelora", "name": "web-01", "kind": "container",
                    "source": { "protocol": "oci", "server": "https://registry.example", "alias": "nginx:1.29" },
                    "config": { "limits.cpu": "1", "limits.memory": "512MiB", "limits.cpu.allowance": "50ms/100ms" },
                    "start": true }),
        )
        .await;
        drain(&pool, &provider).await;
        assert_eq!(
            get_job(&pool, create).await.expect("job").status,
            "succeeded"
        );
        let payload = json!({ "project": "apelora", "name": "web-01",
            "limits": { "limits.cpu": "2", "limits.memory": "1024MiB", "limits.cpu.allowance": null } });
        let resize = job(&pool, "instance.resize", payload.clone()).await;
        drain(&pool, &provider).await;
        assert_eq!(
            get_job(&pool, resize).await.expect("job").status,
            "succeeded"
        );
        let now = provider
            .instance("apelora", "web-01")
            .await
            .expect("read")
            .expect("exists");
        assert_eq!(now.status, "Running", "resizing does not stop it");
        assert_eq!(
            now.limits,
            std::collections::BTreeMap::from([
                ("limits.cpu".to_owned(), "2".to_owned()),
                ("limits.memory".to_owned(), "1024MiB".to_owned())
            ])
        );
        // The same job again, and one for an instance that is not there or not Apelora's.
        let again = job(&pool, "instance.resize", payload).await;
        let ghost = job(
            &pool,
            "instance.resize",
            json!({ "project": "apelora", "name": "ghost", "limits": { "limits.cpu": "2" } }),
        )
        .await;
        let foreign = job(
            &pool,
            "instance.resize",
            json!({ "project": "default", "name": "mock-web-01", "limits": { "limits.cpu": "2" } }),
        )
        .await;
        drain(&pool, &provider).await;
        assert_eq!(
            get_job(&pool, again).await.expect("job").status,
            "succeeded"
        );
        for id in [ghost, foreign] {
            let j = get_job(&pool, id).await.expect("job");
            assert_eq!(j.status, "failed", "{:?}", j.last_error);
        }
    }

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn packages_are_installed_after_the_start_again_after_a_rebuild_and_later_in_place(
        pool: Pool,
    ) {
        use apelora_incus_adapter::PackageFailure;
        let mock = MockIncus::default();
        let provider = Provider::Mock(mock.clone());
        let spec = |alias: &str, packages: &[&str]| {
            json!({ "project": "apelora", "name": "web-01", "kind": "container",
                    "source": { "protocol": "simplestreams", "server": "https://images.example", "alias": alias },
                    "packages": packages, "start": true })
        };
        let state = async || {
            let s = provider.instance("apelora", "web-01").await.expect("read");
            let s = s.expect("exists");
            (s.status, s.packages)
        };
        let ends = async |id| {
            drain(&pool, &provider).await;
            let j = get_job(&pool, id).await.expect("job");
            (j.status, j.attempts, j.last_error.unwrap_or_default())
        };
        let create = job(
            &pool,
            "instance.create",
            spec("debian/13", &["htop", "git"]),
        )
        .await;
        assert_eq!(ends(create).await.0, "succeeded");
        assert_eq!(
            state().await,
            ("Running".into(), vec!["git".into(), "htop".into()])
        );

        // The same job again finds them there and asks the guest nothing.
        let again = job(
            &pool,
            "instance.create",
            spec("debian/13", &["htop", "git"]),
        )
        .await;
        assert_eq!(ends(again).await.0, "succeeded");
        assert_eq!(mock.guests().installs.len(), 1);

        // One more, in place: only what is missing.
        let more = json!({ "project": "apelora", "name": "web-01", "packages": ["git", "jq"] });
        let more = job(&pool, "instance.packages", more).await;
        assert_eq!(ends(more).await.0, "succeeded");
        assert_eq!(
            mock.guests().installs[1],
            ("web-01".into(), vec!["jq".into()])
        );

        // A new root disk has none of them: the design's are installed again.
        let rebuild = job(&pool, "instance.rebuild", spec("debian/14", &["htop"])).await;
        assert_eq!(ends(rebuild).await.0, "succeeded");
        assert_eq!(state().await, ("Running".into(), vec!["htop".into()]));

        // The package servers are out of reach: tried again, and the instance is left running.
        mock.guests().install_failures.insert(
            "web-01".into(),
            PackageFailure::Failed("apt-get ended with status 100: Temporary failure".into()),
        );
        let jq = json!({ "project": "apelora", "name": "web-01", "packages": ["jq"] });
        let late = job(&pool, "instance.packages", jq.clone()).await;
        let (status, _, why) = ends(late).await;
        assert_ne!(status, "succeeded");
        assert!(
            why.contains("jq could not be installed") && why.contains("Temporary failure"),
            "{why}"
        );
        assert_eq!(state().await, ("Running".into(), vec!["htop".into()]));

        // No such package: not tried again. The new instance stays, since it may be in use.
        mock.guests().install_failures.insert(
            "api-01".into(),
            PackageFailure::Final("E: Unable to locate package nosuch".into()),
        );
        let mut api = spec("debian/13", &["nosuch"]);
        api["name"] = json!("api-01");
        let api = job(&pool, "instance.create", api).await;
        let (status, attempts, why) = ends(api).await;
        assert_eq!((status.as_str(), attempts), ("failed", 1), "{why}");
        assert!(why.contains("Correct the module's extra packages"), "{why}");
        let left = provider.instance("apelora", "api-01").await.expect("read");
        assert_eq!(left.expect("it stays").status, "Running");
    }

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn instance_lifecycle_converges_through_the_queue(pool: Pool) {
        let provider = mock();
        let target = json!({ "project": "apelora", "name": "web-01" });
        let create = job(
            &pool,
            "instance.create",
            json!({ "project": "apelora", "name": "web-01", "kind": "container",
                    "source": { "protocol": "oci", "server": "https://registry.example", "alias": "nginx:1.29" },
                    "start": true }),
        )
        .await;
        drain(&pool, &provider).await;
        assert_eq!(
            get_job(&pool, create).await.expect("job").status,
            "succeeded"
        );
        assert_eq!(
            provider
                .instance("apelora", "web-01")
                .await
                .map(|s| s.map(|s| (s.status, s.managed))),
            Ok(Some(("Running".into(), true)))
        );

        // Creating again is a no-op, not an error.
        let again = enqueue_job(
            &pool,
            "instance.create",
            None,
            &get_job(&pool, create).await.expect("job").payload,
            None,
        )
        .await
        .expect("enqueue")
        .id();
        let stop = job(&pool, "instance.stop", target.clone()).await;
        drain(&pool, &provider).await;
        for id in [again, stop] {
            assert_eq!(get_job(&pool, id).await.expect("job").status, "succeeded");
        }
        assert_eq!(
            provider
                .instance("apelora", "web-01")
                .await
                .map(|s| s.map(|s| s.status)),
            Ok(Some("Stopped".into()))
        );

        // Deleting a running instance stops it first; deleting twice is a no-op.
        let start = job(&pool, "instance.start", target.clone()).await;
        drain(&pool, &provider).await;
        let delete = job(&pool, "instance.delete", target.clone()).await;
        let delete_again = job(&pool, "instance.delete", target).await;
        drain(&pool, &provider).await;
        for id in [start, delete, delete_again] {
            let j = get_job(&pool, id).await.expect("job");
            assert_eq!(
                (j.status.as_str(), j.external_operation),
                ("succeeded", None)
            );
        }
        assert_eq!(provider.instance("apelora", "web-01").await, Ok(None));
    }

    /// Lab, 2026-12-12 (S10 drill, Incus 7.7): a returning member's replica read as Stopped, the
    /// supervisor queued its start, and Incus's own start on the member's return won the race:
    /// the job's start operation failed with "The instance is already running" and the attempt
    /// counted as failed. The instance is as the job wants it, so the job is done.
    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_start_that_incus_made_meanwhile_counts_as_done(pool: Pool) {
        let Provider::Mock(m) = mock() else {
            unreachable!()
        };
        let provider = Provider::Mock(m.clone());
        let target = json!({ "project": "apelora", "name": "web-01" });
        let create = job(
            &pool,
            "instance.create",
            json!({ "project": "apelora", "name": "web-01", "kind": "container",
                    "source": { "protocol": "oci", "server": "https://registry.example", "alias": "nginx:1.29" },
                    "start": false }),
        )
        .await;
        drain(&pool, &provider).await;
        assert_eq!(
            get_job(&pool, create).await.expect("job").status,
            "succeeded"
        );

        m.started_meanwhile
            .lock()
            .expect("lock")
            .insert("web-01".into());
        let start = job(&pool, "instance.start", target).await;
        drain(&pool, &provider).await;
        let j = get_job(&pool, start).await.expect("job");
        assert_eq!(
            (j.status.as_str(), j.attempts, j.last_error.as_deref()),
            ("succeeded", 1, None)
        );
        assert_eq!(
            provider
                .instance("apelora", "web-01")
                .await
                .map(|s| s.map(|s| s.status)),
            Ok(Some("Running".into()))
        );
    }

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn volumes_are_created_where_incus_placed_the_instance_and_outlive_it(pool: Pool) {
        let Provider::Mock(m) = mock() else {
            unreachable!()
        };
        let provider = Provider::Mock(m.clone());
        let spec = json!({ "project": "apelora", "name": "shop-db-01", "kind": "container",
            "source": { "protocol": "oci", "server": "https://registry.example", "alias": "postgres:18" },
            "start": true,
            "owner": { "application": "shop", "module": "db", "replica": 1 },
            "volumes": [{ "name": "data", "sizeMib": 1024, "path": "/var/lib/postgresql", "pool": "local" }] });
        // The pool is full at first: the job fails and nothing is started without its data.
        m.storage().fail_create.insert("shop-db-01-data".into());
        let create = job(&pool, "instance.create", spec).await;
        sqlx::query("UPDATE jobs SET max_attempts = 1 WHERE id = $1")
            .bind(create)
            .execute(&pool)
            .await
            .expect("cap");
        drain(&pool, &provider).await;
        let (status, _, err) = job_status(&pool, create).await.expect("status");
        assert_eq!(status, "failed");
        assert!(err.unwrap_or_default().contains("pool local is full"));
        let state = provider
            .instance("apelora", "shop-db-01")
            .await
            .expect("read")
            .expect("created");
        assert_eq!(
            (state.status.as_str(), state.volume_devices.len()),
            ("Stopped", 0)
        );
        // Nobody starts it either: the program would make its data on the root disk, and lose it
        // with the next image.
        for kind in ["instance.start", "instance.restart"] {
            let target = json!({ "project": "apelora", "name": "shop-db-01" });
            let start = job(&pool, kind, target).await;
            drain(&pool, &provider).await;
            let (status, _, err) = job_status(&pool, start).await.expect("status");
            assert_eq!(status, "failed", "{kind}");
            assert!(err.unwrap_or_default().contains("volumes"), "{kind}");
        }

        // Room again: a new attempt creates the volume on the instance's member, attaches, starts.
        // Deploying again finishes such an instance with a rebuild, a repeated create does too.
        m.storage().fail_create.clear();
        let mut payload = get_job(&pool, create).await.expect("job").payload;
        payload["name"] = "shop-db-02".into();
        payload["owner"]["replica"] = 2.into();
        let half: apelora_domain::InstanceSpec =
            serde_json::from_value(payload.clone()).expect("spec");
        provider.create_instance(&half).await.expect("created only");
        let rebuild = job(&pool, "instance.rebuild", payload).await;
        drain(&pool, &provider).await;
        assert_eq!(
            get_job(&pool, rebuild).await.expect("job").status,
            "succeeded"
        );
        let state = provider
            .instance("apelora", "shop-db-02")
            .await
            .expect("read")
            .expect("exists");
        assert_eq!(
            (
                state.status.as_str(),
                state.volume_devices,
                state.built_from
            ),
            (
                "Running",
                vec!["vol-data".to_owned()],
                Some(apelora_domain::plan::spec_fingerprint(&half))
            )
        );
        let retry = enqueue_job(
            &pool,
            "instance.create",
            None,
            &get_job(&pool, create).await.expect("job").payload,
            None,
        )
        .await
        .expect("enqueue")
        .id();
        drain(&pool, &provider).await;
        assert_eq!(
            get_job(&pool, retry).await.expect("job").status,
            "succeeded"
        );
        let state = provider
            .instance("apelora", "shop-db-01")
            .await
            .expect("read")
            .expect("exists");
        assert_eq!(
            (state.status.as_str(), state.volume_devices.clone()),
            ("Running", vec!["vol-data".to_owned()])
        );
        let volume = provider
            .volume("apelora", "local", Some(&state.location), "shop-db-01-data")
            .await
            .expect("read")
            .expect("volume on the instance's member");
        assert_eq!(
            (volume.size_mib, volume.application.as_deref()),
            (Some(1024), Some("shop"))
        );
        assert_eq!(volume.used_by.len(), 1);

        // Deleting the instance keeps its data.
        let delete = job(
            &pool,
            "instance.delete",
            json!({ "project": "apelora", "name": "shop-db-01" }),
        )
        .await;
        drain(&pool, &provider).await;
        assert_eq!(
            get_job(&pool, delete).await.expect("job").status,
            "succeeded"
        );
        let kept = provider
            .volume("apelora", "local", Some(&state.location), "shop-db-01-data")
            .await
            .expect("read")
            .expect("volume kept");
        assert!(kept.used_by.is_empty());
        // Only its own application may delete it.
        assert!(
            provider
                .delete_volume(
                    "apelora",
                    "local",
                    Some(&state.location),
                    "shop-db-01-data",
                    "other"
                )
                .await
                .is_err()
        );
        assert_eq!(
            provider
                .delete_volume(
                    "apelora",
                    "local",
                    Some(&state.location),
                    "shop-db-01-data",
                    "shop"
                )
                .await,
            Ok(true)
        );
    }

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_volume_that_is_not_ours_is_never_adopted(pool: Pool) {
        let Provider::Mock(m) = mock() else {
            unreachable!()
        };
        let provider = Provider::Mock(m.clone());
        m.storage().volumes.insert(
            "apelora/local/mock-member-01/shop-db-01-data".into(),
            apelora_incus_adapter::VolumeState {
                managed: false,
                application: None,
                content: "filesystem".into(),
                size_mib: Some(1024),
                location: "mock-member-01".into(),
                used_by: Vec::new(),
            },
        );
        let create = job(&pool, "instance.create", json!({ "project": "apelora", "name": "shop-db-01", "kind": "container",
            "source": { "protocol": "oci", "server": "https://registry.example", "alias": "postgres:18" },
            "start": true, "owner": { "application": "shop", "module": "db", "replica": 1 },
            "volumes": [{ "name": "data", "sizeMib": 1024, "path": "/data", "pool": "local" }] })).await;
        sqlx::query("UPDATE jobs SET max_attempts = 1 WHERE id = $1")
            .bind(create)
            .execute(&pool)
            .await
            .expect("cap");
        drain(&pool, &provider).await;
        let (status, _, err) = job_status(&pool, create).await.expect("status");
        assert_eq!(status, "failed");
        assert!(
            err.unwrap_or_default()
                .contains("was not created by Apelora")
        );
        let state = provider
            .instance("apelora", "shop-db-01")
            .await
            .expect("read")
            .expect("created");
        assert_eq!(state.status, "Stopped");
    }

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn foreign_instances_are_never_changed(pool: Pool) {
        let provider = mock();
        let before = provider.instances().await.expect("instances");
        let ids = [
            job(
                &pool,
                "instance.delete",
                json!({ "project": "default", "name": "mock-web-01" }),
            )
            .await,
            job(
                &pool,
                "instance.stop",
                json!({ "project": "default", "name": "mock-db-01" }),
            )
            .await,
            job(
                &pool,
                "instance.delete",
                json!({ "project": "default", "name": "../../1.0" }),
            )
            .await,
        ];
        drain(&pool, &provider).await;
        for id in ids {
            let j = get_job(&pool, id).await.expect("job");
            assert_eq!(
                (j.status.as_str(), j.attempts),
                ("failed", 1),
                "rejected without retries"
            );
        }
        assert!(
            get_job(&pool, ids[0])
                .await
                .expect("job")
                .last_error
                .unwrap_or_default()
                .contains("not created by Apelora")
        );
        assert_eq!(provider.instances().await.expect("instances"), before);
    }

    /// Takes `id` over as another worker would once the lease had expired: a new owner and a new
    /// generation.
    async fn take_over(pool: &Pool, id: uuid::Uuid, by: &str) {
        let n = sqlx::query(
            "UPDATE jobs SET lease_owner = $2, generation = generation + 1,
                    lease_until = now() + interval '30 seconds'
             WHERE id = $1 AND status = 'running'",
        )
        .bind(id)
        .bind(by)
        .execute(pool)
        .await
        .expect("take over")
        .rows_affected();
        assert_eq!(n, 1, "the job was running");
    }

    /// A6: a worker whose job was taken over by another sends no further change to Incus. Here
    /// it lost the job between the claim and its first change: the instance is left as it was,
    /// and the new owner's claim is untouched.
    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_worker_that_lost_its_job_sends_no_further_change_to_incus(pool: Pool) {
        let provider = mock();
        create_instance(&pool, &provider, "web").await;
        job(
            &pool,
            "instance.stop",
            json!({ "project": "apelora", "name": "web" }),
        )
        .await;
        let id = claim_then(&pool, &provider, |id| {
            let pool = pool.clone();
            async move { take_over(&pool, id, "w-new").await }
        })
        .await;
        assert_eq!(
            status_of(&provider, "web").await,
            "Running",
            "the stale worker did not stop it"
        );
        let j = get_job(&pool, id).await.expect("job");
        assert_eq!(j.status, "running", "still the new owner's");
        assert!(j.incus_operations.is_empty(), "{:?}", j.incus_operations);
        let (owner,): (Option<String>,) =
            sqlx::query_as("SELECT lease_owner FROM jobs WHERE id = $1")
                .bind(id)
                .fetch_one(&pool)
                .await
                .expect("owner");
        assert_eq!(owner.as_deref(), Some("w-new"));
    }

    /// A6: once the lease cannot be renewed because another worker holds the job, the job is
    /// stopped at once instead of running on to its end. The handler here would run for two
    /// minutes; the renewal finds the takeover within a renewal period (10 s).
    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_job_whose_lease_is_taken_over_is_stopped_at_the_next_renewal(pool: Pool) {
        let slow = job(&pool, "test.sleep", json!({ "ms": 120_000 })).await;
        let claimed = claim_job(&pool, "w", LEASE_SECS)
            .await
            .expect("claim")
            .expect("the job");
        let run = tokio::spawn({
            let pool = pool.clone();
            async move { run_claimed(&pool, &mock(), "w", claimed).await }
        });
        take_over(&pool, slow, "w-new").await;
        let ran = tokio::time::timeout(Duration::from_secs(60), run)
            .await
            .expect("stopped well before the handler's two minutes")
            .expect("join");
        assert!(ran.expect("run"), "it had a job");
        let j = get_job(&pool, slow).await.expect("job");
        assert_eq!(j.status, "running", "the new owner's job is untouched");
    }

    /// Claims the next job, lets `between` run (a cancellation arriving mid-attempt), then runs it.
    async fn claim_then<F: std::future::Future<Output = ()>>(
        pool: &Pool,
        provider: &Provider,
        between: impl FnOnce(uuid::Uuid) -> F,
    ) -> uuid::Uuid {
        let job = claim_job(pool, "w", LEASE_SECS)
            .await
            .expect("claim")
            .expect("a job");
        let id = job.id;
        between(id).await;
        run_claimed(pool, provider, "w", job).await.expect("run");
        id
    }

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_lifecycle_job_stops_before_its_incus_change_and_leaves_the_instance_as_it_was(
        pool: Pool,
    ) {
        let provider = mock();
        create_instance(&pool, &provider, "web").await;
        job(
            &pool,
            "instance.stop",
            json!({ "project": "apelora", "name": "web" }),
        )
        .await;
        let id = claim_then(&pool, &provider, |id| {
            let pool = pool.clone();
            async move {
                apelora_persistence::jobs::request_cancel(&pool, id, "user:alice")
                    .await
                    .expect("cancel");
            }
        })
        .await;
        let j = get_job(&pool, id).await.expect("job");
        assert_eq!(j.status, "cancelled");
        assert!(
            j.incus_operations.is_empty(),
            "Incus was not asked to do anything"
        );
        let a = apelora_persistence::jobs::job_attempts(&pool, id)
            .await
            .expect("attempts");
        assert!(
            a[0].error
                .as_deref()
                .is_some_and(|e| e.contains("cancelled by user:alice before stopping apelora/web")),
            "{a:?}"
        );
        assert_eq!(status_of(&provider, "web").await, "Running");
    }

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_create_whose_instance_exists_finishes_instead_of_leaving_it_half_built(pool: Pool) {
        let provider = mock();
        let spec = |start: bool| {
            json!({ "project": "apelora", "name": "web", "kind": "container",
                    "source": { "protocol": "oci", "server": "https://registry.example", "alias": "nginx:1.29" },
                    "start": start })
        };
        job(&pool, "instance.create", spec(false)).await;
        drain(&pool, &provider).await;
        assert_eq!(status_of(&provider, "web").await, "Stopped");
        job(&pool, "instance.create", spec(true)).await;
        let id = claim_then(&pool, &provider, |id| {
            let pool = pool.clone();
            async move {
                apelora_persistence::jobs::request_cancel(&pool, id, "user:alice")
                    .await
                    .expect("cancel");
            }
        })
        .await;
        assert_eq!(get_job(&pool, id).await.expect("job").status, "succeeded");
        assert_eq!(status_of(&provider, "web").await, "Running");

        // Before the instance exists, a create stops.
        job(
            &pool,
            "instance.create",
            json!({ "project": "apelora", "name": "api", "kind": "container",
                    "source": { "protocol": "oci", "server": "https://registry.example", "alias": "nginx:1.29" },
                    "start": true }),
        )
        .await;
        let id = claim_then(&pool, &provider, |id| {
            let pool = pool.clone();
            async move {
                apelora_persistence::jobs::request_cancel(&pool, id, "user:alice")
                    .await
                    .expect("cancel");
            }
        })
        .await;
        assert_eq!(get_job(&pool, id).await.expect("job").status, "cancelled");
        assert_eq!(provider.instance("apelora", "api").await, Ok(None));
    }

    /// Issue #84: a fingerprint of the x86_64 build declared as aarch64 was created on the
    /// x86_64 member, started, then refused and left running. The image's own architecture is
    /// read first: a mismatch is refused with nothing created, and an undeclared pin is placed
    /// by the image's architecture.
    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_pinned_image_of_another_architecture_is_refused_before_anything_is_created(
        pool: Pool,
    ) {
        const X86: &str = "8481fe7f4e20cce8bb88550bfb464ee15f5a898a5174317dec09b71263434e66";
        let m = MockIncus::default();
        m.members.lock().expect("members")[0].architecture = "aarch64".into();
        m.images
            .lock()
            .expect("images")
            .insert(X86.into(), "x86_64".into());
        let provider = Provider::Mock(m);
        let spec = |name: &str, architectures: &[&str]| {
            json!({ "project": "apelora", "name": name, "kind": "container", "start": true,
                    "source": { "protocol": "simplestreams", "server": "https://images.example",
                                "alias": "debian/13", "fingerprint": X86 },
                    "architectures": architectures })
        };
        let refused = job(&pool, "instance.create", spec("pinned", &["aarch64"])).await;
        drain(&pool, &provider).await;
        let j = get_job(&pool, refused).await.expect("job");
        assert_eq!(
            (j.status.as_str(), j.attempts),
            ("failed", 1),
            "refused once"
        );
        assert!(
            j.last_error.as_deref().is_some_and(|e| e.contains(
                "is built for x86_64, not for the declared aarch64; nothing was created"
            )),
            "{:?}",
            j.last_error
        );
        assert_eq!(provider.instance("apelora", "pinned").await, Ok(None));

        let placed = job(&pool, "instance.create", spec("undeclared", &[])).await;
        drain(&pool, &provider).await;
        assert_eq!(
            get_job(&pool, placed).await.expect("job").status,
            "succeeded"
        );
        let s = provider
            .instance("apelora", "undeclared")
            .await
            .expect("read")
            .expect("created");
        assert_eq!(
            (s.architecture.as_str(), s.status.as_str()),
            ("x86_64", "Running")
        );
    }

    /// A create refused after its instance exists deletes the instance it created: nothing a
    /// refused job creates is left behind. An instance it found is never deleted.
    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_create_refused_after_creating_deletes_what_it_created(pool: Pool) {
        let provider = mock();
        // Volumes without an application are refused once the instance has been created.
        let spec = json!({ "project": "apelora", "name": "orphan", "kind": "container",
            "source": { "protocol": "oci", "server": "https://registry.example", "alias": "postgres:18" },
            "start": true,
            "volumes": [{ "name": "data", "sizeMib": 1024, "path": "/var/lib/postgresql", "pool": "local" }] });
        let id = job(&pool, "instance.create", spec.clone()).await;
        drain(&pool, &provider).await;
        let j = get_job(&pool, id).await.expect("job");
        assert_eq!((j.status.as_str(), j.attempts), ("failed", 1));
        assert!(
            j.last_error.as_deref().is_some_and(|e| e.contains(
                "volumes can only be created for an application's instance; the instance this job created was deleted"
            )),
            "{:?}",
            j.last_error
        );
        assert_eq!(provider.instance("apelora", "orphan").await, Ok(None));

        // The same refusal for an instance the job did not create leaves it alone.
        let mut existing = spec;
        existing["start"] = json!(false);
        existing["volumes"] = json!([]);
        job(&pool, "instance.create", existing.clone()).await;
        drain(&pool, &provider).await;
        existing["volumes"] = json!([{ "name": "data", "sizeMib": 1024, "path": "/var/lib/postgresql", "pool": "local" }]);
        let id = job(&pool, "instance.create", existing).await;
        drain(&pool, &provider).await;
        assert_eq!(get_job(&pool, id).await.expect("job").status, "failed");
        assert_eq!(status_of(&provider, "orphan").await, "Stopped");
    }

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn an_immediate_stop_queues_forced_stop_jobs_and_a_shutdown_does_not(pool: Pool) {
        let provider = mock();
        for n in ["web", "db"] {
            create_instance(&pool, &provider, n).await;
        }
        let app = apelora_persistence::create_application(&pool, "shop")
            .await
            .expect("app");
        let op = operation(
            &pool,
            app.id,
            "stop",
            phases(&[("poweroff", &["web"]), ("poweroff", &["db"])]),
        )
        .await;
        settle(&pool, &provider).await;
        let done = apelora_persistence::lifecycle::get_operation(&pool, op.id)
            .await
            .expect("op")
            .expect("row");
        assert_eq!(done.state, "succeeded", "{:?}", done.error);
        let forced: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM jobs WHERE kind = 'instance.stop' AND payload->>'force' = 'true'",
        )
        .fetch_one(&pool)
        .await
        .expect("count");
        assert_eq!(forced, 2, "each instance was powered off");
        assert_eq!(
            (
                status_of(&provider, "web").await.as_str(),
                status_of(&provider, "db").await.as_str()
            ),
            ("Stopped", "Stopped")
        );
        // The graceful phase (`stop`, also what earlier operations recorded) is not forced.
        for n in ["web", "db"] {
            job(
                &pool,
                "instance.start",
                json!({ "project": "apelora", "name": n }),
            )
            .await;
        }
        settle(&pool, &provider).await;
        let op = operation(&pool, app.id, "shutdown", phases(&[("stop", &["web"])])).await;
        settle(&pool, &provider).await;
        assert_eq!(
            apelora_persistence::lifecycle::get_operation(&pool, op.id)
                .await
                .expect("op")
                .expect("row")
                .state,
            "succeeded"
        );
        let forced: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM jobs WHERE kind = 'instance.stop' AND payload->>'force' = 'true'",
        )
        .fetch_one(&pool)
        .await
        .expect("count");
        assert_eq!(forced, 2, "the shutdown added no forced job");
    }

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_migration_moves_each_instance_and_succeeds_only_when_it_is_confirmed_on_the_target(
        pool: Pool,
    ) {
        let provider = mock();
        create_instance(&pool, &provider, "web").await;
        let from = provider
            .instance("apelora", "web")
            .await
            .expect("read")
            .expect("exists")
            .location;
        let target = provider
            .cluster_members()
            .await
            .expect("members")
            .into_iter()
            .map(|m| m.name)
            .find(|m| *m != from)
            .expect("another member");
        let app = apelora_persistence::create_application(&pool, "shop")
            .await
            .expect("app");
        let step = |to: &str| {
            json!({ "project": "apelora", "name": "web", "module": "web", "state": "pending",
            "payload": { "project": "apelora", "name": "web", "application": "shop", "from": from, "target": to,
                         "live": false, "startAfter": true, "volumes": [] } })
        };
        let op = operation(
            &pool,
            app.id,
            "migrate",
            json!([{ "action": "migrate", "state": "pending", "steps": [step(&target)] }]),
        )
        .await;
        settle(&pool, &provider).await;
        let done = apelora_persistence::lifecycle::get_operation(&pool, op.id)
            .await
            .expect("op")
            .expect("row");
        assert_eq!(done.state, "succeeded", "{:?}", done.error);
        let now = provider
            .instance("apelora", "web")
            .await
            .expect("read")
            .expect("exists");
        assert_eq!(
            (now.location.as_str(), now.status.as_str()),
            (target.as_str(), "Running")
        );
        let moves: i64 =
            sqlx::query_scalar("SELECT count(*) FROM jobs WHERE kind = 'instance.move'")
                .fetch_one(&pool)
                .await
                .expect("count");
        assert_eq!(moves, 1);
    }

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_cancelled_operation_finishes_its_running_phase_and_skips_the_rest(pool: Pool) {
        let provider = mock();
        for n in ["web", "db"] {
            create_instance(&pool, &provider, n).await;
        }
        let app = apelora_persistence::create_application(&pool, "shop")
            .await
            .expect("app");
        let op = operation(
            &pool,
            app.id,
            "stop",
            phases(&[("stop", &["web"]), ("stop", &["db"])]),
        )
        .await;
        assert!(
            run_once(&pool, &provider, "w").await.expect("run"),
            "phase 1 queued"
        );
        let coordinator: uuid::Uuid =
            sqlx::query_scalar("SELECT id FROM jobs WHERE kind = 'application.operation'")
                .fetch_one(&pool)
                .await
                .expect("coordinator");
        assert_eq!(
            apelora_persistence::jobs::request_cancel(&pool, coordinator, "user:alice")
                .await
                .expect("cancel"),
            apelora_persistence::jobs::Cancel::Requested,
            "a coordinator always stops through its worker"
        );
        settle(&pool, &provider).await;
        let done = apelora_persistence::lifecycle::get_operation(&pool, op.id)
            .await
            .expect("op")
            .expect("row");
        assert_eq!(done.state, "cancelled");
        assert!(done.finished_at.is_some());
        assert!(
            done.error
                .as_deref()
                .is_some_and(|e| e.contains("after phase 1 (stop)")),
            "{:?}",
            done.error
        );
        let p: Vec<serde_json::Value> = serde_json::from_value(done.phases).expect("phases");
        let states: Vec<&str> = p
            .iter()
            .map(|x| x["state"].as_str().unwrap_or(""))
            .collect();
        assert_eq!(states, ["succeeded", "skipped"]);
        assert_eq!(
            (
                status_of(&provider, "web").await.as_str(),
                status_of(&provider, "db").await.as_str()
            ),
            ("Stopped", "Running"),
            "the started phase finished; the next was never started"
        );
        assert_eq!(
            get_job(&pool, coordinator).await.expect("job").status,
            "cancelled"
        );
    }

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_reclaimed_job_waits_on_the_earlier_operation_then_rereads_incus(pool: Pool) {
        let provider = mock();
        let id = job(
            &pool,
            "instance.delete",
            json!({ "project": "apelora", "name": "gone" }),
        )
        .await;
        sqlx::query("UPDATE jobs SET external_operation = '00000000-0000-4000-8000-000000000099' WHERE id = $1")
            .bind(id)
            .execute(&pool)
            .await
            .expect("simulate a crashed attempt");
        drain(&pool, &provider).await;
        let j = get_job(&pool, id).await.expect("job");
        assert_eq!(
            (j.status.as_str(), j.external_operation),
            ("succeeded", None)
        );
    }
    // ---- application operations ------------------------------------------------------------

    async fn create_instance(pool: &Pool, provider: &Provider, name: &str) {
        job(
            pool,
            "instance.create",
            json!({ "project": "apelora", "name": name, "kind": "container",
                    "source": { "protocol": "oci", "server": "https://registry.example", "alias": "nginx:1.29" },
                    "start": true }),
        )
        .await;
        drain(pool, provider).await;
    }

    fn phases(list: &[(&str, &[&str])]) -> serde_json::Value {
        json!(list.iter().map(|(action, names)| json!({ "action": action, "state": "pending",
            "steps": names.iter().map(|n| json!({ "project": "apelora", "name": n, "module": n, "state": "pending" })).collect::<Vec<_>>() })).collect::<Vec<_>>())
    }

    /// Runs the worker until nothing is runnable, skipping the coordinator's waits only when
    /// nothing else is due (as time passing would).
    async fn settle(pool: &Pool, provider: &Provider) {
        settle_with(pool, provider, None).await;
    }

    async fn settle_with(pool: &Pool, provider: &Provider, cap_attempts: Option<i32>) {
        for _ in 0..400 {
            if let Some(n) = cap_attempts {
                sqlx::query("UPDATE jobs SET max_attempts = $1 WHERE kind LIKE 'instance.%'")
                    .bind(n)
                    .execute(pool)
                    .await
                    .expect("cap");
            }
            if run_once(pool, provider, "test-worker").await.expect("run") {
                continue;
            }
            let skipped = sqlx::query(
                "UPDATE jobs SET run_after = now() WHERE status = 'pending' AND run_after > now()",
            )
            .execute(pool)
            .await
            .expect("wait")
            .rows_affected();
            if skipped == 0 {
                break;
            }
        }
    }

    async fn operation(
        pool: &Pool,
        app: uuid::Uuid,
        kind: &str,
        ph: serde_json::Value,
    ) -> apelora_persistence::lifecycle::OperationRow {
        apelora_persistence::lifecycle::create_operation(
            pool,
            &apelora_persistence::lifecycle::NewOperation {
                application_id: app,
                project: "apelora",
                kind,
                phases: &ph,
                requested_by: "tester",
                confirmed: false,
                key: None,
                request_id: Some("req-operation"),
            },
        )
        .await
        .expect("operation")
        .0
    }

    async fn status_of(provider: &Provider, name: &str) -> String {
        provider
            .instance("apelora", name)
            .await
            .expect("read")
            .map(|i| i.status)
            .unwrap_or_default()
    }

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_stop_operation_takes_its_phases_in_order_and_succeeds_only_when_incus_confirms(
        pool: Pool,
    ) {
        let provider = mock();
        for n in ["web", "db"] {
            create_instance(&pool, &provider, n).await;
        }
        let app = apelora_persistence::create_application(&pool, "shop")
            .await
            .expect("app");
        let op = operation(
            &pool,
            app.id,
            "stop",
            phases(&[("stop", &["web"]), ("stop", &["db"])]),
        )
        .await;

        // One pass queues the first phase only: the database is not touched until the web tier is confirmed stopped.
        assert!(run_once(&pool, &provider, "w").await.expect("run"));
        let queued: i64 =
            sqlx::query_scalar("SELECT count(*) FROM jobs WHERE kind = 'instance.stop'")
                .fetch_one(&pool)
                .await
                .expect("count");
        assert_eq!(queued, 1, "only the first phase is queued");
        let requests: Vec<Option<String>> = sqlx::query_scalar(
            "SELECT request_id FROM jobs WHERE kind IN ('application.operation', 'instance.stop')",
        )
        .fetch_all(&pool)
        .await
        .expect("request ids");
        assert_eq!(
            requests,
            vec![Some("req-operation".to_owned()); 2],
            "the instance jobs carry the request that asked for the operation"
        );
        assert_eq!(
            (
                status_of(&provider, "web").await.as_str(),
                status_of(&provider, "db").await.as_str()
            ),
            ("Running", "Running")
        );

        settle(&pool, &provider).await;
        let done = apelora_persistence::lifecycle::get_operation(&pool, op.id)
            .await
            .expect("op")
            .expect("row");
        assert_eq!((done.state.as_str(), done.error), ("succeeded", None));
        assert!(done.finished_at.is_some() && done.started_at.is_some());
        assert_eq!(
            (
                status_of(&provider, "web").await.as_str(),
                status_of(&provider, "db").await.as_str()
            ),
            ("Stopped", "Stopped")
        );
        let p: Vec<serde_json::Value> = serde_json::from_value(done.phases).expect("phases");
        assert!(p.iter().all(|x| x["state"] == "succeeded"
            && x["steps"][0]["state"] == "succeeded"
            && x["steps"][0]["job"].is_string()));
        // The web stop job was created before the database one.
        let order: Vec<String> = sqlx::query_scalar(
            "SELECT payload->>'name' FROM jobs WHERE kind = 'instance.stop' ORDER BY created_at",
        )
        .fetch_all(&pool)
        .await
        .expect("order");
        assert_eq!(order, ["web", "db"]);
    }

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn start_and_restart_bring_instances_up_providers_first(pool: Pool) {
        let provider = mock();
        for n in ["web", "db"] {
            create_instance(&pool, &provider, n).await;
        }
        let app = apelora_persistence::create_application(&pool, "shop")
            .await
            .expect("app");
        let stop = operation(
            &pool,
            app.id,
            "stop",
            phases(&[("stop", &["web"]), ("stop", &["db"])]),
        )
        .await;
        settle(&pool, &provider).await;
        assert_eq!(
            apelora_persistence::lifecycle::get_operation(&pool, stop.id)
                .await
                .expect("op")
                .expect("row")
                .state,
            "succeeded"
        );

        let start = operation(
            &pool,
            app.id,
            "start",
            phases(&[("start", &["db"]), ("start", &["web"])]),
        )
        .await;
        settle(&pool, &provider).await;
        assert_eq!(
            apelora_persistence::lifecycle::get_operation(&pool, start.id)
                .await
                .expect("op")
                .expect("row")
                .state,
            "succeeded"
        );
        assert_eq!(
            (
                status_of(&provider, "db").await.as_str(),
                status_of(&provider, "web").await.as_str()
            ),
            ("Running", "Running")
        );
        let order: Vec<String> = sqlx::query_scalar(
            "SELECT payload->>'name' FROM jobs WHERE kind = 'instance.start' ORDER BY created_at",
        )
        .fetch_all(&pool)
        .await
        .expect("order");
        assert_eq!(
            order,
            ["db", "web"],
            "the database is up before the web tier"
        );

        let restart = operation(
            &pool,
            app.id,
            "restart",
            phases(&[
                ("stop", &["web"]),
                ("stop", &["db"]),
                ("start", &["db"]),
                ("start", &["web"]),
            ]),
        )
        .await;
        settle(&pool, &provider).await;
        let r = apelora_persistence::lifecycle::get_operation(&pool, restart.id)
            .await
            .expect("op")
            .expect("row");
        assert_eq!(r.state, "succeeded", "{:?}", r.error);
        assert_eq!(
            (
                status_of(&provider, "db").await.as_str(),
                status_of(&provider, "web").await.as_str()
            ),
            ("Running", "Running")
        );
    }

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_failure_is_reported_as_what_failed_and_later_phases_are_not_attempted(pool: Pool) {
        let provider = mock();
        create_instance(&pool, &provider, "web").await; // "db" does not exist in Incus
        let app = apelora_persistence::create_application(&pool, "shop")
            .await
            .expect("app");
        let op = operation(
            &pool,
            app.id,
            "stop",
            phases(&[("stop", &["web"]), ("stop", &["db"]), ("stop", &["cache"])]),
        )
        .await;
        settle_with(&pool, &provider, Some(1)).await;
        let done = apelora_persistence::lifecycle::get_operation(&pool, op.id)
            .await
            .expect("op")
            .expect("row");
        assert_eq!(done.state, "failed");
        assert!(
            done.error.as_deref().is_some_and(|e| e.starts_with("db:")),
            "{:?}",
            done.error
        );
        let p: Vec<serde_json::Value> = serde_json::from_value(done.phases).expect("phases");
        let states: Vec<&str> = p
            .iter()
            .map(|x| x["state"].as_str().unwrap_or(""))
            .collect();
        assert_eq!(states, ["succeeded", "failed", "skipped"]);
        assert_eq!(
            status_of(&provider, "web").await,
            "Stopped",
            "the part that worked stays done and is reported"
        );
        let cache_jobs: i64 =
            sqlx::query_scalar("SELECT count(*) FROM jobs WHERE payload->>'name' = 'cache'")
                .fetch_one(&pool)
                .await
                .expect("count");
        assert_eq!(cache_jobs, 0, "nothing was attempted after the failure");
    }

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn only_one_operation_per_application_may_be_active_and_a_key_makes_a_request_safe_to_repeat(
        pool: Pool,
    ) {
        let app = apelora_persistence::create_application(&pool, "shop")
            .await
            .expect("app");
        let ph = phases(&[("stop", &["web"])]);
        let first = apelora_persistence::lifecycle::create_operation(
            &pool,
            &apelora_persistence::lifecycle::NewOperation {
                application_id: app.id,
                project: "apelora",
                kind: "stop",
                phases: &ph,
                requested_by: "t",
                confirmed: false,
                key: Some("k1"),
                request_id: None,
            },
        )
        .await
        .expect("first");
        assert!(first.1);
        let again = apelora_persistence::lifecycle::create_operation(
            &pool,
            &apelora_persistence::lifecycle::NewOperation {
                application_id: app.id,
                project: "apelora",
                kind: "stop",
                phases: &ph,
                requested_by: "t",
                confirmed: false,
                key: Some("k1"),
                request_id: None,
            },
        )
        .await
        .expect("same key");
        assert_eq!(
            (again.0.id, again.1),
            (first.0.id, false),
            "a repeated request returns the same operation"
        );
        let other = apelora_persistence::lifecycle::create_operation(
            &pool,
            &apelora_persistence::lifecycle::NewOperation {
                application_id: app.id,
                project: "apelora",
                kind: "start",
                phases: &ph,
                requested_by: "t",
                confirmed: false,
                key: None,
                request_id: None,
            },
        )
        .await;
        assert!(matches!(other, Err(StoreError::Conflict(_))), "{other:?}");
        let wrong = apelora_persistence::lifecycle::create_operation(
            &pool,
            &apelora_persistence::lifecycle::NewOperation {
                application_id: app.id,
                project: "apelora",
                kind: "start",
                phases: &ph,
                requested_by: "t",
                confirmed: false,
                key: Some("k1"),
                request_id: None,
            },
        )
        .await;
        assert!(
            matches!(wrong, Err(StoreError::Conflict(_))),
            "the key belongs to a different request"
        );
        let jobs: i64 =
            sqlx::query_scalar("SELECT count(*) FROM jobs WHERE kind = 'application.operation'")
                .fetch_one(&pool)
                .await
                .expect("count");
        assert_eq!(jobs, 1);
    }
}
