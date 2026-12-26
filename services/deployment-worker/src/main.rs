// SPDX-License-Identifier: AGPL-3.0-only
//! Apelora deployment worker. Needs `DATABASE_URL`; without it the worker logs `startup refused`
//! and exits 1. Talks to Incus when `APELORA_INCUS_URL` and the certificate
//! paths are set (the same settings as the control plane), otherwise to the mock provider.
//! Also runs the replica supervisor every `APELORA_SUPERVISE_SECS` (default 30; 0 turns it off);
//! replicas on a member offline for `APELORA_RECOVER_AFTER_SECS` (default 120) are substituted;
//! a stateless replica failing its port check for `APELORA_HEALTH_FAIL_AFTER_SECS` (default 20)
//! is unhealthy, and restarted once unhealthy for `APELORA_HEALTH_RESTART_AFTER_SECS` (60).
//! The supervisor also restarts a failed member's instances on shared storage on another member
//! once that member is fenced (ADR 0013): `APELORA_FENCE_PROBE` (`off` or `ssh`) with
//! `APELORA_FENCE_PROBE_KEY`, `APELORA_FENCE_PROBE_KNOWN_HOSTS`, `APELORA_FENCE_PROBE_USER`,
//! `APELORA_FENCE_PROBE_TARGETS` and `APELORA_FENCE_LOCKSPACE` (see `fencing`).
//! Metrics, liveness and readiness probes are served on `APELORA_WORKER_METRICS_ADDR` (default
//! `127.0.0.1:9471`, `off` turns it off; no authentication, so loopback or a management network).
//! Alerts are evaluated every `APELORA_ALERT_EVALUATE_SECS` (default 30; 0 turns it off) by the
//! worker holding the `alert-evaluator` lease; webhook secrets are read from the
//! `APELORA_ALERT_SECRET_*` variables the channels name (docs/design/alerts.md).
//! Finished jobs older than `APELORA_JOB_RETENTION_DAYS` (default 90; 0 keeps them) are deleted
//! by the worker holding the `job-retention` lease (see `retention`).
//! SIGTERM (systemd) or SIGINT stops it cleanly: no new jobs, the running one gets 20 s and is
//! otherwise handed back, the leader leases are given up, and it exits 0.
//! `apelora-deployment-worker --version` prints the version (`apelora_domain::VERSION`).

/// Logging is set up first (right after the trust bundle, which traces need), so a setting that is
/// refused is reported like every other line
/// (`startup refused`, with `error`), and the process exits 1, which systemd restarts.
#[tokio::main]
async fn main() -> std::process::ExitCode {
    if std::env::args().nth(1).as_deref() == Some("--version") {
        println!("apelora-deployment-worker {}", apelora_domain::VERSION);
        return std::process::ExitCode::SUCCESS;
    }
    // Before any outbound client is built (traces, webhooks, BMCs, MAAS, Incus in CA mode).
    let bundle = match apelora_tls::Bundle::from_env(|k| std::env::var(k).ok()) {
        Ok(bundle) => bundle,
        Err(e) => {
            // Logging is set up only to say why: the process stops here.
            apelora_telemetry::init("apelora-deployment-worker");
            tracing::error!(setting = "APELORA_CA_BUNDLE", error = %e, "startup refused");
            return std::process::ExitCode::FAILURE;
        }
    };
    let bundle_path = bundle.path().map(str::to_owned);
    let bundle_size = bundle.certificates().len();
    apelora_tls::install(bundle);
    apelora_telemetry::init("apelora-deployment-worker");
    if let Some(path) = bundle_path {
        tracing::info!(%path, certificates = bundle_size, "outbound connections also trust the authorities in APELORA_CA_BUNDLE");
    }
    match run().await {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            tracing::error!(error = %e, "startup refused");
            std::process::ExitCode::FAILURE
        }
    }
}

/// Resolves on SIGTERM (how systemd stops a service) or SIGINT (Ctrl-C).
async fn stop_requested() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        match signal(SignalKind::terminate()) {
            Ok(mut term) => {
                let signal = tokio::select! {
                    _ = term.recv() => "SIGTERM",
                    _ = tokio::signal::ctrl_c() => "SIGINT",
                };
                tracing::info!(signal, "stop requested");
                return;
            }
            Err(e) => {
                tracing::warn!(error = %e, "cannot listen for SIGTERM; only Ctrl-C stops the worker cleanly")
            }
        }
    }
    match tokio::signal::ctrl_c().await {
        Ok(()) => tracing::info!(signal = "SIGINT", "stop requested"),
        Err(e) => {
            tracing::warn!(error = %e, "cannot listen for Ctrl-C; the worker runs until it is killed");
            std::future::pending::<()>().await;
        }
    }
}

/// How long a start waits for a database server that takes changes, when there are several.
const FIND_DATABASE: std::time::Duration = std::time::Duration::from_secs(30);

async fn run() -> Result<(), Box<dyn std::error::Error>> {
    let Some(url) = std::env::var("DATABASE_URL").ok().filter(|u| !u.is_empty()) else {
        return Err("DATABASE_URL is not set; the worker has no job queue to read".into());
    };
    let place = apelora_metrics::Place::from_env(|k| std::env::var(k).ok())?;
    let metrics_addr = apelora_deployment_worker::metrics::listen_addr(|k| std::env::var(k).ok())?;
    // A database on another host needs a verified TLS connection (sslmode=verify-full), checked
    // before connecting so the password never leaves in clear text. The trust bundle is the
    // authority unless the URL names its own.
    let env = |k: &str| std::env::var(k).ok();
    let database = apelora_persistence::servers::Database::read(&url, env)?;
    for warning in database.warnings() {
        tracing::warn!("{warning}");
    }
    // With a standby in the URL: the server that takes changes.
    let chosen = database.choose(FIND_DATABASE).await?;
    if let Some(notice) = &chosen.notice {
        tracing::error!("{notice}");
    }
    let options = database.options(&chosen);
    // The pool's size and statement limit (APELORA_DATABASE_MAX_CONNECTIONS,
    // APELORA_DATABASE_STATEMENT_TIMEOUT_SECS).
    let pool_settings = apelora_persistence::pool::PoolSettings::from_env(env)?;
    // A schema newer than this build is refused; an older one is applied only while
    // APELORA_DATABASE_MIGRATE_ON_START is on (the deprecated default) and the role may (ADR 0023).
    let (on_start, default) = apelora_persistence::schema::on_start(env)?;
    if default {
        tracing::warn!("{}", apelora_persistence::schema::DEPRECATED_DEFAULT);
    }
    let standby = apelora_persistence::standby::Standby::new(options.clone(), &pool_settings);
    let pool = apelora_persistence::connect_with(options, &pool_settings, on_start).await?;
    tokio::spawn(apelora_deployment_worker::watch_standby(standby));
    // Another server took over: start again on it (`servers`). At once, as after a crash: the
    // jobs and roles of this process pass on when their leases run out, and it can write nothing.
    tokio::spawn(async move {
        let why = database.taken_over(&chosen).await;
        tracing::error!("worker stopped, to start again on the new database server: {why}");
        std::process::exit(1);
    });
    // A newer release only expanded the schema (ADR 0025): this worker runs on it, and says so.
    if let Some(note) = apelora_persistence::schema::newer_note(&pool).await? {
        tracing::warn!("{note}");
    }
    let worker = std::env::var("APELORA_WORKER_ID")
        .unwrap_or_else(|_| format!("worker-{}", std::process::id()));
    // Read again for every job that needs it; looked at here so that a file that cannot be used stops
    // the start, as in the control plane, and not the first deployment with a secret (ADR 0033).
    if let Some(k) = apelora_deployment_worker::secrets::keys_from_env()? {
        tracing::info!(
            key = k.current(),
            "applications' secrets are opened with this key file"
        );
    }
    let provider = apelora_incus_adapter::config::provider_from_env(|k| std::env::var(k).ok())?;
    let mirrors = apelora_incus_adapter::config::image_mirrors_from_env(|k| std::env::var(k).ok())?;
    if !mirrors.is_empty() {
        tracing::info!(
            mirrors = mirrors.len(),
            mirrors_only = mirrors.mirrors_only(),
            "images come from this installation's mirrors"
        );
    }
    apelora_incus_adapter::set_image_mirrors(mirrors);
    tracing::info!(%worker, provider = ?provider.mode(), "deployment worker started");
    apelora_metrics::set_place(place);
    apelora_metrics::set_build("worker", apelora_domain::VERSION);
    apelora_metrics::set_provider(if provider.mode() == apelora_domain::ProviderMode::Mock {
        "mock"
    } else {
        "incus"
    });
    // The plane this worker belongs to (ADR 0027): everything it changes in Incus waits for the
    // plane's record there, and `/readyz` says when it is stopped.
    let plane = apelora_deployment_worker::plane::from_env(&pool, &provider, &worker, |k| {
        std::env::var(k).ok()
    })?;
    let metrics = match metrics_addr {
        Some(at) => {
            if !at.ip().is_loopback() {
                tracing::warn!(%at, "worker metrics are served without authentication on a non-loopback address; keep it on a management network");
            }
            let l = tokio::net::TcpListener::bind(at).await?;
            tracing::info!(%at, "worker metrics listener (GET /metrics, GET /healthz, GET /readyz)");
            Some(tokio::spawn(apelora_deployment_worker::metrics::serve(
                l,
                Some(pool.clone()),
                Some(plane.clone()),
            )))
        }
        None => None,
    };
    // A stop request, or a schema this build would refuse at start (ADR 0025): either way the
    // worker stops as it does on SIGTERM (no new job, the running one finishes or is handed back,
    // leader leases given up), so it never runs old queries on a schema it cannot use.
    let schema_unusable = std::sync::Arc::new(std::sync::OnceLock::new());
    let shutdown = {
        let pool = pool.clone();
        let schema_unusable = schema_unusable.clone();
        async move {
            tokio::select! {
                () = stop_requested() => {}
                e = apelora_persistence::schema::watch(&pool, apelora_persistence::schema::WATCH_EVERY) => {
                    tracing::error!(error = %e, "stopping: the database's schema changed to one this worker cannot use");
                    schema_unusable.get_or_init(|| e.to_string());
                }
            }
        }
    };
    let served =
        apelora_deployment_worker::serve_plane(pool, provider, worker, plane, shutdown).await;
    if let Some(m) = metrics {
        m.abort();
    }
    if let Err(e) = served {
        // Not a start-up problem: the worker ran and then stopped on this.
        tracing::error!(error = %e, "worker stopped");
        std::process::exit(1);
    }
    if let Some(why) = schema_unusable.get() {
        // systemd starts it again, and the start refuses the schema with the same reason until
        // the worker is upgraded.
        tracing::error!(error = %why, "worker stopped: the database's schema changed");
        std::process::exit(1);
    }
    Ok(())
}
