// SPDX-License-Identifier: AGPL-3.0-only
//! Apelora control plane (Axum REST API, `/api/v1`).
//!
//! `apelora-control-plane`                 serve the API
//! `apelora-control-plane migrate [--service-role <role>]`
//!                                         apply schema changes as the database owner, then
//!                                         grant the services' role (ADR 0023; needs DATABASE_URL)
//! `apelora-control-plane token create --name <n> --role <r> [--expires-in-days <1-365>]`
//!                                         (90 days by default; tokens always expire)
//! `apelora-control-plane token list`
//! `apelora-control-plane token revoke <id>`
//! `apelora-control-plane identity bootstrap --issuer <iss> --subject <sub> [--username <u>]`
//!                                         make the first platform super admin (needs DATABASE_URL)
//! `apelora-control-plane audit verify [--expect <seal>:<digest>]`
//!                                         check the audit trail against its seals (ADR 0031);
//!                                         exits 1 when something does not match
//! `apelora-control-plane openapi`         print the OpenAPI document
//! `apelora-control-plane settings`        print the settings reference (Markdown)
//! `apelora-control-plane --version`       print the version (`apelora_domain::VERSION`)
//!
//! With `DATABASE_URL` the API requires bearer tokens. Without it, authentication is disabled
//! for development and the server only binds to loopback. Inventory comes from Incus when
//! `APELORA_INCUS_URL` is set, otherwise from labelled mock data. A non-loopback address needs
//! TLS (`APELORA_TLS_CERT`/`APELORA_TLS_KEY`) or a declared TLS-terminating proxy
//! (`APELORA_BEHIND_PROXY=1`); see `serve`. A database on another host needs
//! `sslmode=verify-full` in `DATABASE_URL` (or `APELORA_DATABASE_ALLOW_PLAINTEXT=1`); see
//! `apelora_persistence::transport`.

mod api;
mod plane_cmd;
mod serve;

use std::net::SocketAddr;

use serde_json::json;

/// Logging is set up first (right after the trust bundle, which traces need), so a setting that is
/// refused is reported like every other line
/// (`startup refused`, with `error`), and the process exits 1, which systemd restarts.
#[tokio::main]
async fn main() -> std::process::ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("--version") {
        println!("apelora-control-plane {}", apelora_domain::VERSION);
        return std::process::ExitCode::SUCCESS;
    }
    // Before any outbound client is built (traces, identity providers, MAAS, Incus in CA mode).
    let bundle = match apelora_tls::Bundle::from_env(|k| std::env::var(k).ok()) {
        Ok(bundle) => bundle,
        Err(e) => {
            // Logging is set up only to say why: the process stops here.
            apelora_telemetry::init("apelora-control-plane");
            tracing::error!(setting = "APELORA_CA_BUNDLE", error = %e, "startup refused");
            return std::process::ExitCode::FAILURE;
        }
    };
    let bundle_path = bundle.path().map(str::to_owned);
    let bundle_size = bundle.certificates().len();
    apelora_tls::install(bundle);
    apelora_telemetry::init("apelora-control-plane");
    if let Some(path) = bundle_path {
        tracing::info!(%path, certificates = bundle_size, "outbound connections also trust the authorities in APELORA_CA_BUNDLE");
    }
    let command = !args.is_empty();
    match run(args).await {
        Ok(()) => std::process::ExitCode::SUCCESS,
        // A command (token, identity, ...) answers the person who typed it.
        Err(e) if command => {
            eprintln!("error: {e}");
            std::process::ExitCode::FAILURE
        }
        Err(e) => {
            tracing::error!(error = %e, "startup refused");
            std::process::ExitCode::FAILURE
        }
    }
}

async fn run(args: Vec<String>) -> Result<(), Box<dyn std::error::Error>> {
    if args.first().map(String::as_str) == Some("openapi") {
        print!("{}", api::openapi_json());
        return Ok(());
    }
    if args.first().map(String::as_str) == Some("settings") {
        print!("{}", api::settings::markdown());
        return Ok(());
    }
    let database_url = std::env::var("DATABASE_URL").ok().filter(|u| !u.is_empty());
    if args.first().map(String::as_str) == Some("migrate") {
        let url = database_url
            .ok_or("migrate needs DATABASE_URL, with the role that owns the database")?;
        return migrate_command(&args[1..], &url).await;
    }
    // The command line tools never change the schema, and refuse one that is not this build's.
    let check = (apelora_persistence::schema::OnConnect::Check, false);
    if args.first().map(String::as_str) == Some("identity") {
        let url = database_url.ok_or("identity commands need DATABASE_URL")?;
        return identity_command(&args[1..], &connect_database(&url, check).await?.0).await;
    }
    if args.first().map(String::as_str) == Some("token") {
        let url = database_url.ok_or("token commands need DATABASE_URL")?;
        return token_command(&args[1..], &connect_database(&url, check).await?.0).await;
    }
    if args.first().map(String::as_str) == Some("audit") {
        let url = database_url.ok_or("audit commands need DATABASE_URL")?;
        return audit_command(&args[1..], &connect_database(&url, check).await?.0).await;
    }
    if args.first().map(String::as_str) == Some("plane") {
        let url = database_url.ok_or("plane commands need DATABASE_URL")?;
        return plane_command(&args[1..], &connect_database(&url, check).await?.0).await;
    }
    if !args.is_empty() {
        return Err(format!("unknown arguments: {}", args.join(" ")).into());
    }

    // Loopback by default; exposing the API is a deliberate configuration change.
    let addr: SocketAddr = std::env::var("APELORA_API_ADDR")
        .unwrap_or_else(|_| "127.0.0.1:8080".to_owned())
        .parse()?;
    // Decided before anything else: a reachable address never serves tokens in clear text.
    let listening = serve::listening(addr, |k| std::env::var(k).ok())?;
    // Reloaded without a restart when its files change or on SIGHUP (api::certificates).
    let web = match &listening {
        serve::Listening::Tls { cert, key } => Some(serve::WebCertificate::load(cert, key)?),
        _ => None,
    };
    let tls = web.as_ref().map(|w| w.acceptor()).transpose()?;
    let rate_limits = api::rate_limit::RateLimitConfig::from_env(|k| std::env::var(k).ok())?;
    if listening == serve::Listening::BehindProxy && rate_limits.trusts_only_this_host() {
        tracing::warn!(
            "APELORA_BEHIND_PROXY is set without APELORA_TRUSTED_PROXIES: every client shares the proxy's address in the per-address rate limits"
        );
    }
    let mut standby = None;
    let auth = match database_url {
        Some(url) => {
            let on_start = apelora_persistence::schema::on_start(|k| std::env::var(k).ok())?;
            let (pool, watched) = connect_database(&url, on_start).await?;
            tokio::spawn(api::standby::watch(watched.clone()));
            standby = Some(watched);
            api::Auth::Tokens(pool)
        }
        None if addr.ip().is_loopback() => {
            tracing::warn!(
                "DATABASE_URL is not set: authentication is DISABLED (development only, loopback)"
            );
            api::Auth::DisabledForDevelopment
        }
        None => {
            return Err(format!(
                "refusing to serve on {addr} without authentication; set DATABASE_URL"
            )
            .into());
        }
    };
    let provider = apelora_incus_adapter::config::provider_from_env(|k| std::env::var(k).ok())?;
    let mirrors = apelora_incus_adapter::config::image_mirrors_from_env(|k| std::env::var(k).ok())?;
    if !mirrors.is_empty() {
        tracing::info!(
            mirrors = mirrors.len(),
            mirrors_only = mirrors.mirrors_only(),
            "images come from this installation's mirrors"
        );
    }
    apelora_incus_adapter::set_image_mirrors(mirrors.clone());
    let registries = api::registry::Registries::from_env(|k| std::env::var(k).ok())?;
    let image_checks = api::image_checks::every_from_env(|k| std::env::var(k).ok())?;
    // Set when the process is asked to stop; the embedded worker (development) stops on it.
    // Holds the moment the stop was asked for, which every stop step's time limit counts from.
    let (stop_tx, stop_rx) = tokio::sync::watch::channel(None::<tokio::time::Instant>);
    let worker = embedded_worker(&auth, &provider, stop_rx.clone())?;
    let admin = apelora_incus_adapter::config::admin_provider_from_env(
        |k| std::env::var(k).ok(),
        &provider,
    )?;
    if admin.is_none() {
        tracing::info!(
            "no Incus admin identity: cluster administration (join tokens) is unavailable"
        );
    }
    let mode = provider.mode();
    let monitoring = api::metrics::MonitoringConfig::from_env(|k| std::env::var(k).ok())?;
    apelora_metrics::set_place(monitoring.place.clone());
    apelora_metrics::set_build("control-plane", apelora_domain::VERSION);
    apelora_metrics::set_provider(if mode == apelora_domain::ProviderMode::Mock {
        "mock"
    } else {
        "incus"
    });
    let listener = tokio::net::TcpListener::bind(addr).await?;
    tracing::info!(%addr, provider = ?mode, tls = tls.is_some(), behind_proxy = listening == serve::Listening::BehindProxy, "control plane listening");
    let projects: Vec<String> = std::env::var("APELORA_DEPLOY_PROJECTS")
        .unwrap_or_else(|_| api::DEFAULT_DEPLOY_PROJECT.to_owned())
        .split(',')
        .map(|p| p.trim().to_owned())
        .filter(|p| !p.is_empty())
        .collect();
    if let Some(bad) = projects.iter().find(|p| !apelora_domain::is_valid_name(p)) {
        return Err(format!("APELORA_DEPLOY_PROJECTS: invalid project name {bad:?}").into());
    }
    tracing::info!(?projects, "deployments allowed in these Incus projects");
    let uplink = std::env::var("APELORA_NETWORK_UPLINK")
        .ok()
        .filter(|u| !u.trim().is_empty());
    if let Some(u) = &uplink {
        if !apelora_domain::is_valid_name(u) {
            return Err(format!("APELORA_NETWORK_UPLINK: invalid network name {u:?}").into());
        }
        tracing::info!(uplink = %u, "application connections are enforced on OVN networks");
    }
    let services = std::env::var("APELORA_SERVICE_ADDRESSES")
        .ok()
        .filter(|r| !r.trim().is_empty());
    if let Some(r) = &services {
        let n = apelora_domain::network::service_addresses(r)
            .map_err(|e| format!("APELORA_SERVICE_ADDRESSES: {e}"))?
            .len();
        if uplink.is_none() {
            return Err("APELORA_SERVICE_ADDRESSES needs APELORA_NETWORK_UPLINK".into());
        }
        tracing::info!(range = %r, addresses = n, "stateless modules get service addresses");
    }
    let volume_pool = std::env::var("APELORA_VOLUME_POOL")
        .ok()
        .filter(|p| !p.trim().is_empty());
    if let Some(p) = &volume_pool {
        if !apelora_domain::is_valid_name(p) {
            return Err(format!("APELORA_VOLUME_POOL: invalid pool name {p:?}").into());
        }
        tracing::info!(pool = %p, "volumes of class data-local are created in this pool");
    }
    let shared_pool = std::env::var("APELORA_SHARED_POOL")
        .ok()
        .filter(|p| !p.trim().is_empty());
    if let Some(p) = &shared_pool {
        if !apelora_domain::is_valid_name(p) {
            return Err(format!("APELORA_SHARED_POOL: invalid pool name {p:?}").into());
        }
        tracing::info!(pool = %p, "volumes of class data-replicated, and their modules' root disks, are created in this pool");
    }
    // The worker reads the same setting for scheduled backups; the control plane needs it to
    // queue backups and the safety backup of a restore.
    let backup_pool = std::env::var("APELORA_BACKUP_POOL")
        .ok()
        .filter(|p| !p.trim().is_empty());
    if let Some(p) = &backup_pool {
        if !apelora_domain::is_valid_name(p) {
            return Err(format!("APELORA_BACKUP_POOL: invalid pool name {p:?}").into());
        }
        tracing::info!(pool = %p, "volume backups go to this pool");
    }
    // Exports of volume backups (ADR 0028): the worker writes them; the control plane only needs
    // to know they are configured, to queue them, and where they go, to say so. One place: a
    // directory or an object store (amendment 1).
    let setting = |k: &str| {
        std::env::var(k)
            .ok()
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty())
    };
    let (exports, export_retain_days) = match (
        setting("APELORA_EXPORT_DIR"),
        setting("APELORA_EXPORT_STORE_URL"),
    ) {
        (Some(_), Some(_)) => {
            return Err("APELORA_EXPORT_DIR and APELORA_EXPORT_STORE_URL are both set: exports go to one place; keep the one you use".into());
        }
        (Some(d), None) if !std::path::Path::new(&d).is_absolute() => {
            return Err(format!("APELORA_EXPORT_DIR: give an absolute path, not {d:?}").into());
        }
        (Some(d), None) => {
            tracing::info!(dir = %d, "volume backups can be exported to this directory (written by the worker)");
            (true, None)
        }
        (None, Some(_)) => {
            let days = setting("APELORA_EXPORT_RETAIN_DAYS")
                .and_then(|d| d.parse::<u32>().ok())
                .filter(|d| (1..=36_500).contains(d))
                .ok_or("APELORA_EXPORT_RETAIN_DAYS: a whole number of days from 1 to 36500, with APELORA_EXPORT_STORE_URL")?;
            tracing::info!(
                retain_days = days,
                "volume backups can be exported to an object store, write-once (written by the worker)"
            );
            (true, Some(days))
        }
        (None, None) => (false, None),
    };
    // Applications' secrets are sealed with this file's first key (ADR 0033). A file that cannot be
    // used stops the start: a control plane without it would refuse every secret.
    let key_file_path = setting("APELORA_SECRET_KEY_FILE");
    let sealing = key_file_path
        .map(|p| apelora_persistence::secrets::Keys::load(std::path::Path::new(&p)))
        .transpose()
        .map_err(|e| format!("APELORA_SECRET_KEY_FILE: {e}"))?;
    if let Some(k) = &sealing {
        tracing::info!(
            key = k.current(),
            "applications' secrets are sealed with this key"
        );
    }
    let oidc = oidc_from_env(|k| std::env::var(k).ok())?;
    let sign_in = sign_in_from_env(|k| std::env::var(k).ok())?;
    if sign_in.is_some() && oidc.is_none() {
        return Err(
            "APELORA_OIDC_CLIENT_ID needs APELORA_OIDC_ISSUER and APELORA_OIDC_AUDIENCE".into(),
        );
    }
    let legacy_tokens = legacy_tokens_from_env(|k| std::env::var(k).ok())?;
    if !legacy_tokens {
        tracing::info!(
            "legacy API tokens are disabled: callers use OIDC or service identities, and approvals apply to everyone"
        );
    } else if oidc.is_some() {
        tracing::warn!(
            "legacy platform-wide API tokens are still accepted; set APELORA_LEGACY_TOKENS=disabled once people sign in with OIDC"
        );
    }
    let console = api::sessions::ConsoleSettings::from_env(|k| std::env::var(k).ok())?;
    if console.enabled && console.uid == 0 {
        tracing::warn!(
            "terminal sessions run as root inside instances (APELORA_CONSOLE_UID=0); prefer an unprivileged user"
        );
    }
    // The deploy identity's fingerprint, as Incus names it in its trust store: environments'
    // Incus projects are added to its project list (ADR 0012).
    let deploy_fingerprint = match (mode, std::env::var("APELORA_INCUS_CLIENT_CERT")) {
        (apelora_domain::ProviderMode::Incus, Ok(path)) => {
            let pem =
                std::fs::read(&path).map_err(|e| format!("APELORA_INCUS_CLIENT_CERT: {e}"))?;
            Some(
                api::tenancy::certificate_fingerprint(&pem)
                    .map_err(|e| format!("APELORA_INCUS_CLIENT_CERT: {e}"))?,
            )
        }
        _ => None,
    };
    let drain_wait = match std::env::var("APELORA_DRAIN_WAIT_SECS") {
        Ok(v) if !v.trim().is_empty() => match v.trim().parse::<u64>() {
            Ok(n) if n <= 600 => n,
            _ => {
                return Err(format!(
                    "APELORA_DRAIN_WAIT_SECS: {v:?} is not a number of seconds from 0 to 600"
                )
                .into());
            }
        },
        _ => api::DEFAULT_DRAIN_WAIT_SECS,
    };
    if drain_wait == 0 {
        tracing::warn!(
            "APELORA_DRAIN_WAIT_SECS=0: evacuating or restoring a member does not take its replicas out of their service addresses first"
        );
    }
    let keep = api::kept::inventory_from_env(|k| std::env::var(k).ok())?;
    let cache_url = setting("APELORA_CACHE_URL");
    let shared = match &cache_url {
        Some(url) => {
            // What tells this installation's values from any other's in the same cache: its
            // database, its Incus and the identity it reads it with. Mock data is this process's.
            let plane = match &auth {
                api::Auth::Tokens(pool) => {
                    apelora_persistence::plane::get(pool).await?.id.to_string()
                }
                api::Auth::DisabledForDevelopment => String::new(),
            };
            let cluster = match mode {
                apelora_domain::ProviderMode::Incus => {
                    setting("APELORA_INCUS_URL").unwrap_or_default()
                }
                _ => uuid::Uuid::new_v4().to_string(),
            };
            let scope = [
                plane.as_str(),
                cluster.as_str(),
                deploy_fingerprint.as_deref().unwrap_or_default(),
                apelora_domain::VERSION,
                option_env!("APELORA_BUILD_COMMIT").unwrap_or("unknown"),
            ];
            let shared = api::shared_cache::Shared::open(url, &scope)?;
            if keep.is_zero() {
                tracing::warn!(
                    "APELORA_CACHE_URL is not used: APELORA_INVENTORY_CACHE_SECS=0 keeps nothing"
                );
            } else {
                tracing::info!(
                    "readings of the cluster are shared with the other control planes through APELORA_CACHE_URL"
                );
            }
            Some(std::sync::Arc::new(shared))
        }
        None => None,
    };
    let kept = api::kept::Kept::new(keep, shared);
    // Looked at again while serving: a schema this build would refuse at start stops it (ADR 0025).
    let schema_pool = match &auth {
        api::Auth::Tokens(pool) => Some(pool.clone()),
        api::Auth::DisabledForDevelopment => None,
    };
    if let (Some(pool), Some(keys)) = (&schema_pool, &sealing) {
        let (older, lost) =
            apelora_persistence::secrets::sealed_with_other_keys(pool, keys).await?;
        if !older.is_empty() {
            tracing::warn!(count = older.len(), secrets = %older.join(", "), "these secrets still need an older key of APELORA_SECRET_KEY_FILE; set them again before you remove it");
        }
        if !lost.is_empty() {
            tracing::error!(count = lost.len(), secrets = %lost.join(", "), "these secrets do not open: APELORA_SECRET_KEY_FILE does not hold their key; put it back, or set them again");
        }
    }
    let state = api::AppState::new(provider, auth)
        .with_drain_wait(std::time::Duration::from_secs(drain_wait))
        .with_kept(kept)
        .with_deploy_fingerprint(deploy_fingerprint)
        .with_console(console)
        .with_oidc(oidc)
        .with_sign_in(sign_in)
        .with_legacy_tokens(legacy_tokens)
        .with_deploy_projects(projects)
        .with_admin(admin)
        .with_network_uplink(uplink)
        .with_service_range(services)
        .with_volume_pool(volume_pool)
        .with_shared_pool(shared_pool)
        .with_backup_pool(backup_pool)
        .with_exports(exports)
        .with_secret_keys(sealing)
        .with_export_store(export_retain_days)
        .with_rate_limits(rate_limits)
        .with_tls(listening.tls())
        .with_maas(
            api::provisioners::from_env(|k| std::env::var(k).ok())
                .map_err(|e| format!("MAAS: {e}"))?,
        )
        .with_image_mirrors(mirrors)
        .with_registries(registries)
        .with_db_backup_dir(
            std::env::var("APELORA_DB_BACKUP_DIR")
                .ok()
                .filter(|d| !d.trim().is_empty())
                .map(std::path::PathBuf::from),
        )
        .with_monitoring(monitoring.clone())
        .with_web_certificate(web)
        .with_environment(std::env::vars())
        .with_standby(standby);
    api::certificates::start(&state);
    // The system's trusted authorities, read once in the background: on some systems this takes
    // seconds, which the first directory sign-in would otherwise spend inside its deadline.
    tokio::task::spawn_blocking(api::load_system_roots);
    // Identity providers saved in the Fabric Console (on top of the environment's).
    if let Err(e) = api::auth_config::reload(&state).await {
        tracing::warn!(error = %e.cause(), "saved sign-in settings could not be read: only the environment's identity provider is accepted until they are");
        api::auth_config::refuse_api_tokens_until_read(&state);
    }
    tokio::spawn(api::auth_config::keep_current(state.clone()));
    tokio::spawn(api::sessions::tidy(state.clone()));
    if let Some(every) = image_checks {
        tokio::spawn(api::image_checks::run(state.clone(), every));
    }
    // Once after migration 0033: group mappings made before sources were recorded (ADR 0016).
    if let Err(e) = api::bind_unsourced_mappings(&state).await {
        tracing::warn!(error = %e.cause(), "group mappings without a source could not be checked; they match nobody until a source is set");
    }
    // Optional: metrics without authentication on their own address (loopback or a management
    // network); GET /metrics on the API address always needs fabric.metrics.read.
    if let Some(at) = monitoring.listener {
        if !at.ip().is_loopback() {
            tracing::warn!(%at, "metrics are served without authentication on a non-loopback address; keep it on a management network");
        }
        let l = tokio::net::TcpListener::bind(at).await?;
        tracing::info!(%at, "metrics listener (no authentication)");
        let router = api::metrics::listener_router(state.clone());
        tokio::spawn(async move {
            if let Err(e) = axum::serve(l, router).await {
                tracing::error!(error = %e, "metrics listener stopped");
            }
        });
    }
    let stopping = state.clone();
    let app = api::router(state).into_make_service_with_connect_info::<SocketAddr>();
    // SIGTERM (systemd) or Ctrl-C: not ready, sessions told to close, no new connections, and
    // the requests in progress may finish (axum's graceful shutdown). A schema this build can
    // no longer use stops it the same way, and the process then exits 1.
    let schema_unusable = std::sync::Arc::new(std::sync::OnceLock::new());
    let shutdown = {
        let stopping = stopping.clone();
        let schema_unusable = schema_unusable.clone();
        async move {
            let signal = tokio::select! {
                signal = stop_signal() => signal,
                e = schema_changed(schema_pool) => {
                    tracing::error!(error = %e, "stopping: the database's schema changed to one this control plane cannot use");
                    schema_unusable.get_or_init(|| e.to_string());
                    "schema change"
                }
            };
            tracing::info!(
                signal,
                drain_secs = DRAIN.as_secs(),
                "stopping: no new connections; requests in progress may finish"
            );
            let _ = stop_tx.send(Some(tokio::time::Instant::now()));
            stopping.begin_stopping();
        }
    };
    let served = async move {
        match tls {
            Some(acceptor) => {
                // `tap_io` only lends the listener axum's peer-address support.
                let tls_listener = axum::serve::ListenerExt::tap_io(
                    serve::TlsListener::new(listener, acceptor)?,
                    |_| {},
                );
                axum::serve(tls_listener, app)
                    .with_graceful_shutdown(shutdown)
                    .await
            }
            None => {
                axum::serve(listener, app)
                    .with_graceful_shutdown(shutdown)
                    .await
            }
        }
    };
    // The drain is bounded: requests still running when it is over are cut off.
    let mut stop = stop_rx.clone();
    let drain_over = async move {
        let at = match stop.wait_for(Option::is_some).await {
            Ok(at) => *at,
            Err(_) => std::future::pending().await,
        };
        if let Some(at) = at {
            tokio::time::sleep_until(at + DRAIN).await;
        }
    };
    tokio::select! {
        served = served => served?,
        () = drain_over => tracing::warn!(
            drain_secs = DRAIN.as_secs(),
            "stopping: requests still running after the drain time are cut off"
        ),
    }
    // Every later step ends by the stop budget, counted from the signal.
    let stopped_at = (*stop_rx.borrow()).unwrap_or_else(tokio::time::Instant::now);
    let budget_left =
        (stopped_at + STOP_BUDGET).saturating_duration_since(tokio::time::Instant::now());
    let left = stopping
        .sessions_closed(SESSIONS_CLOSE.min(budget_left))
        .await;
    if left > 0 {
        tracing::warn!(
            sessions = left,
            "stopping: sessions that did not close in time are cut off"
        );
    }
    if let Some(worker) = worker {
        // It began to stop at the signal, with its own drain for a running job.
        match tokio::time::timeout_at(stopped_at + STOP_BUDGET, worker).await {
            Ok(_) => tracing::info!("stopping: the embedded worker stopped"),
            Err(_) => tracing::warn!(
                budget_secs = STOP_BUDGET.as_secs(),
                "stopping: the embedded worker did not stop in time; its job is taken over when its lease expires"
            ),
        }
    }
    tracing::info!("control plane stopped");
    if let Some(why) = schema_unusable.get() {
        // Not a start-up problem: it ran and then stopped on this. systemd starts it again, and
        // the start refuses the schema with the same reason until the program is upgraded.
        tracing::error!(error = %why, "control plane stopped: the database's schema changed");
        std::process::exit(1);
    }
    Ok(())
}

/// Resolves once the schema has become one this build would refuse at start
/// (`apelora_persistence::schema::watch`); never without a database (development mode).
async fn schema_changed(
    pool: Option<apelora_persistence::Pool>,
) -> apelora_persistence::StoreError {
    match pool {
        Some(pool) => {
            apelora_persistence::schema::watch(&pool, apelora_persistence::schema::WATCH_EVERY)
                .await
        }
        None => std::future::pending().await,
    }
}

/// How long requests in progress may run after a stop signal.
const DRAIN: std::time::Duration = std::time::Duration::from_secs(20);
/// How long sessions told to close may take, after the requests, to send their reason and audit
/// the close (they were told at the signal, so this is rarely waited for).
const SESSIONS_CLOSE: std::time::Duration = std::time::Duration::from_secs(3);
/// Everything is over this long after the signal: the embedded worker (development), which
/// stops in parallel with its own drain, is waited for until then. It stays within
/// `TimeoutStopSec=30` of the example unit (`infra/systemd/apelora-control-plane.service`), after
/// which systemd kills the process.
const STOP_BUDGET: std::time::Duration = std::time::Duration::from_secs(27);

/// Resolves when the process is asked to stop: SIGTERM (how systemd and container runtimes stop
/// a service) or SIGINT (Ctrl-C). Returns the signal's name for the log.
async fn stop_signal() -> &'static str {
    // A signal that cannot be watched must not look like one that arrived.
    let interrupt = async {
        if let Err(e) = tokio::signal::ctrl_c().await {
            tracing::warn!(error = %e, "Ctrl-C cannot be watched");
            std::future::pending::<()>().await;
        }
    };
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        match signal(SignalKind::terminate()) {
            Ok(mut term) => tokio::select! {
                _ = term.recv() => "SIGTERM",
                () = interrupt => "SIGINT",
            },
            Err(e) => {
                tracing::warn!(error = %e, "SIGTERM cannot be watched; only Ctrl-C stops the control plane gracefully");
                interrupt.await;
                "SIGINT"
            }
        }
    }
    #[cfg(not(unix))]
    {
        interrupt.await;
        "SIGINT"
    }
}

/// Development only (`APELORA_MOCK_WORKER=1`, built with `--features dev-worker`): runs the
/// deployment worker in this process on the same mock cluster, so instances and volumes the
/// worker creates are the ones the API lists. A worker against Incus is always its own process.
/// It stops when `stop` holds the stop signal's time (or its sender is gone), through the
/// worker's own shutdown; the returned task ends when it has.
fn embedded_worker(
    auth: &api::Auth,
    provider: &apelora_incus_adapter::Provider,
    stop: tokio::sync::watch::Receiver<Option<tokio::time::Instant>>,
) -> Result<Option<tokio::task::JoinHandle<()>>, Box<dyn std::error::Error>> {
    if std::env::var("APELORA_MOCK_WORKER").ok().as_deref() != Some("1") {
        return Ok(None);
    }
    #[cfg(feature = "dev-worker")]
    {
        if provider.mode() != apelora_domain::ProviderMode::Mock {
            return Err("APELORA_MOCK_WORKER runs a worker inside the control plane only with the mock provider; run apelora-deployment-worker against Incus".into());
        }
        let api::Auth::Tokens(pool) = auth else {
            return Err("APELORA_MOCK_WORKER needs DATABASE_URL: the worker reads its jobs from the database".into());
        };
        let (pool, provider) = (pool.clone(), provider.clone());
        let worker = std::env::var("APELORA_WORKER_ID")
            .unwrap_or_else(|_| format!("embedded-worker-{}", std::process::id()));
        tracing::warn!(%worker, "a deployment worker runs inside the control plane on the mock cluster (development only)");
        let mut stop = stop;
        let stopped = async move {
            let _ = stop.wait_for(Option::is_some).await;
        };
        Ok(Some(tokio::spawn(async move {
            if let Err(e) = apelora_deployment_worker::serve(pool, provider, worker, stopped).await
            {
                tracing::error!(error = %e, "the embedded worker stopped");
            }
        })))
    }
    #[cfg(not(feature = "dev-worker"))]
    {
        let _ = (auth, provider, stop);
        Err("APELORA_MOCK_WORKER needs a control plane built with --features dev-worker".into())
    }
}

/// Browser sign-in settings: the public client the Console and the Studio use
/// (`APELORA_OIDC_CLIENT_ID`), the scopes they ask for (`APELORA_OIDC_SCOPES`, default
/// `openid profile email`) and the button's label (`APELORA_OIDC_LABEL`).
fn sign_in_from_env(
    get: impl Fn(&str) -> Option<String>,
) -> Result<Option<api::OidcSignIn>, Box<dyn std::error::Error>> {
    let Some(client_id) = get("APELORA_OIDC_CLIENT_ID").filter(|v| !v.trim().is_empty()) else {
        return Ok(None);
    };
    let issuer = get("APELORA_OIDC_ISSUER").unwrap_or_default();
    if !apelora_identity::secure_url(&issuer) {
        return Err("APELORA_OIDC_ISSUER must be an https:// URL for browser sign-in".into());
    }
    let scopes: Vec<String> = get("APELORA_OIDC_SCOPES")
        .unwrap_or_else(|| "openid profile email".into())
        .split_whitespace()
        .map(str::to_owned)
        .collect();
    if !scopes.iter().any(|s| s == "openid") {
        return Err("APELORA_OIDC_SCOPES must include openid".into());
    }
    Ok(Some(api::OidcSignIn {
        issuer: issuer.trim_end_matches('/').to_owned(),
        client_id: client_id.trim().to_owned(),
        scopes,
        label: get("APELORA_OIDC_LABEL")
            .filter(|v| !v.trim().is_empty())
            .unwrap_or_else(|| "your organization".into()),
    }))
}

/// OIDC settings from the environment. Absent `APELORA_OIDC_ISSUER`, sign-in by identity provider is off.
fn oidc_from_env(
    get: impl Fn(&str) -> Option<String>,
) -> Result<Option<std::sync::Arc<apelora_identity::Verifier>>, Box<dyn std::error::Error>> {
    let Some(issuer) = get("APELORA_OIDC_ISSUER").filter(|v| !v.trim().is_empty()) else {
        return Ok(None);
    };
    let audience = get("APELORA_OIDC_AUDIENCE").filter(|v| !v.trim().is_empty()).ok_or("APELORA_OIDC_AUDIENCE is required with APELORA_OIDC_ISSUER (the identifier of this API in the identity provider)")?;
    let list = |name: &str| {
        get(name)
            .map(|v| {
                v.split(',')
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    };
    let mut cfg = apelora_identity::OidcConfig::new(issuer.trim(), audience.trim());
    cfg.audiences = list("APELORA_OIDC_AUDIENCE");
    if let Some(v) = get("APELORA_OIDC_GROUPS_CLAIM").filter(|v| !v.is_empty()) {
        cfg.groups_claim = v;
    }
    if let Some(v) = get("APELORA_OIDC_USERNAME_CLAIM").filter(|v| !v.is_empty()) {
        cfg.username_claim = v;
    }
    let amr = list("APELORA_OIDC_MFA_AMR");
    if !amr.is_empty() {
        cfg.mfa_amr = amr;
    }
    cfg.mfa_acr = list("APELORA_OIDC_MFA_ACR");
    cfg.authorized_parties = list("APELORA_OIDC_AUTHORIZED_PARTIES");
    let jwks = get("APELORA_OIDC_JWKS_URL")
        .filter(|v| !v.trim().is_empty())
        .ok_or(
            "APELORA_OIDC_JWKS_URL is required with APELORA_OIDC_ISSUER (the provider's jwks_uri)",
        )?;
    let verifier = apelora_identity::Verifier::with_remote_keys(
        cfg,
        jwks.trim(),
        std::time::Duration::from_secs(60),
    )?;
    tracing::info!(issuer = %issuer, "OIDC sign-in is enabled (not yet validated against a running identity provider)");
    Ok(Some(verifier))
}

/// Connects to PostgreSQL once the URL passes the transport policy: a database on another host
/// needs a verified TLS connection (`apelora_persistence::transport`). Checked before connecting,
/// so the password never leaves in clear text. The trust bundle is the authority unless the URL
/// names its own. The pool's size and statement limit come from their settings
/// (`apelora_persistence::pool`). Then the schema is checked
/// (`apelora_persistence::schema::prepare`): `on` is `Check` for the command line tools, and the
/// setting's choice for the service, with the deprecation warning while the setting is not set.
/// With the pool comes what the service watches the database's standby with; it opens nothing
/// until then.
async fn connect_database(
    url: &str,
    on: (apelora_persistence::schema::OnConnect, bool),
) -> Result<
    (
        apelora_persistence::Pool,
        std::sync::Arc<apelora_persistence::standby::Standby>,
    ),
    Box<dyn std::error::Error>,
> {
    let database = database(url)?;
    let chosen = database.choose(FIND_DATABASE).await?;
    if let Some(notice) = &chosen.notice {
        tracing::error!("{notice}");
    }
    let options = database.options(&chosen);
    let pool = apelora_persistence::pool::PoolSettings::from_env(|k| std::env::var(k).ok())?;
    let (on, default) = on;
    if default {
        tracing::warn!("{}", apelora_persistence::schema::DEPRECATED_DEFAULT);
    }
    let standby = apelora_persistence::standby::Standby::new(options.clone(), &pool);
    let pool = apelora_persistence::connect_with(options, &pool, on).await?;
    // Another server took over: start again on it (`apelora_persistence::servers`). At once, as
    // after a crash: no request here can be finished, and the sessions' records are in the
    // database.
    tokio::spawn(async move {
        let why = database.taken_over(&chosen).await;
        tracing::error!("control plane stopped, to start again on the new database server: {why}");
        std::process::exit(1);
    });
    // A newer release only expanded the schema (ADR 0025): this program runs on it, and says so.
    if let Some(note) = apelora_persistence::schema::newer_note(&pool).await? {
        tracing::warn!("{note}");
    }
    Ok((pool, standby))
}

/// How long a start waits for a database server that takes changes, when there are several.
const FIND_DATABASE: std::time::Duration = std::time::Duration::from_secs(30);

/// The servers in `url`, once each passed the transport policy.
fn database(
    url: &str,
) -> Result<apelora_persistence::servers::Database, Box<dyn std::error::Error>> {
    let database =
        apelora_persistence::servers::Database::read(url, |k: &str| std::env::var(k).ok())?;
    for warning in database.warnings() {
        tracing::warn!("{warning}");
    }
    Ok(database)
}

/// How `migrate` connects: to the server that takes changes.
async fn database_options(
    url: &str,
) -> Result<apelora_persistence::PgConnectOptions, Box<dyn std::error::Error>> {
    let database = database(url)?;
    let chosen = database.choose(FIND_DATABASE).await?;
    if let Some(notice) = &chosen.notice {
        tracing::error!("{notice}");
    }
    Ok(database.options(&chosen))
}

/// `migrate [--service-role <role>]`: applies the pending schema changes, connected as the role
/// that owns the database, then grants the services' role its privileges (ADR 0023). The role
/// comes from the flag or `APELORA_DATABASE_SERVICE_ROLE`. Safe to run again.
async fn migrate_command(args: &[String], url: &str) -> Result<(), Box<dyn std::error::Error>> {
    // Read by scripts/ops/apelora-upgrade.sh before it stops anything: keep the two lines.
    if let [flag] = args
        && flag == "--plan"
    {
        let pool = apelora_persistence::open_with(
            database_options(url).await?,
            &apelora_persistence::pool::PoolSettings::MIGRATE,
        )
        .await?;
        let planned = apelora_persistence::schema::plan(&pool).await?;
        pool.close().await;
        println!("pending-migrations: {}", planned.pending.len());
        println!(
            "going-back: {}",
            if planned.previous_release_runs {
                "without-restore"
            } else {
                "needs-restore"
            }
        );
        return Ok(());
    }
    let role = match args {
        [] => std::env::var(apelora_persistence::schema::SERVICE_ROLE)
            .ok()
            .filter(|r| !r.trim().is_empty()),
        [flag, role] if flag == "--service-role" => Some(role.clone()),
        _ => {
            return Err(format!(
                "usage: apelora-control-plane migrate [--plan | --service-role <role>]; got: {}",
                args.join(" ")
            )
            .into());
        }
    };
    // Schema changes are never cut off part way: no statement limit here.
    let pool = apelora_persistence::open_with(
        database_options(url).await?,
        &apelora_persistence::pool::PoolSettings::MIGRATE,
    )
    .await?;
    let done = apelora_persistence::schema::migrate(&pool, role.as_deref()).await?;
    pool.close().await;
    match done.applied.as_slice() {
        [] => println!(
            "The database schema is current: migration {} (apelora {}). Nothing to apply.",
            done.version,
            apelora_domain::VERSION
        ),
        applied => println!(
            "Applied {} migration(s), {} to {}. The database schema is now at migration {} (apelora {}).",
            applied.len(),
            applied[0],
            applied[applied.len() - 1],
            done.version,
            apelora_domain::VERSION
        ),
    }
    if done.first_policy {
        println!(
            "New installation: changes to infrastructure and security need a sign-in with a second factor (access policy {}). API tokens are exempt.",
            apelora_persistence::first_policy::NAME
        );
    }
    match done.granted {
        Some(role) => println!(
            "Granted the services' privileges to {role}: read and write Apelora's tables, append to the audit trail, no schema changes."
        ),
        None => println!(
            "No service role named ({}), so nothing was granted: the services must connect as the database owner.",
            apelora_persistence::schema::SERVICE_ROLE
        ),
    }
    Ok(())
}

async fn identity_command(
    args: &[String],
    pool: &apelora_persistence::Pool,
) -> Result<(), Box<dyn std::error::Error>> {
    let flag = |name: &str| {
        args.iter()
            .position(|a| a == name)
            .and_then(|i| args.get(i + 1))
            .cloned()
    };
    match args.first().map(String::as_str) {
        Some("bootstrap") => {
            let issuer = flag("--issuer").ok_or("--issuer is required (the identity provider's issuer URL)")?;
            let subject = flag("--subject").ok_or("--subject is required (the person's `sub` claim)")?;
            if apelora_persistence::identity::super_admin_count(pool).await? > 0 {
                return Err("a platform super admin already exists; use the Fabric Console to grant roles".into());
            }
            let mut tx = apelora_persistence::begin(pool).await?;
            let user = apelora_persistence::identity::upsert_user(&mut *tx, &issuer, &subject, flag("--username").as_deref(), flag("--email").as_deref(), None).await?;
            let id = apelora_persistence::identity::insert_assignment(
                &mut *tx,
                &apelora_persistence::identity::NewAssignment {
                    principal: apelora_auth::PrincipalRef::User { id: user.id },
                    role: apelora_auth::RoleRef::Builtin { key: apelora_auth::Builtin::PlatformSuperAdmin.key().into() },
                    scope: apelora_auth::Scope::Platform,
                    conditions: apelora_auth::Conditions::default(),
                    kind: apelora_auth::AssignmentKind::Standard,
                    expires_at: None,
                    reason: Some("bootstrap".into()),
                    created_by: "cli".into(),
                },
            )
            .await?;
            apelora_persistence::identity::audit_event(
                &mut *tx,
                &apelora_persistence::identity::AuditEntry { actor: "cli", actor_type: "cli", actor_name: None, action: "identity.bootstrap", target: &user.id.to_string(), outcome: "success", scope: None, detail: &json!({ "assignment": id, "issuer": issuer, "osUser": os_user(|k| std::env::var(k).ok()) }) },
            )
            .await?;
            apelora_persistence::commit(tx).await?;
            println!("Platform super admin granted to {issuer} / {subject} (user {}).", user.id);
            Ok(())
        }
        _ => Err("usage: identity bootstrap --issuer <iss> --subject <sub> [--username <u>] [--email <e>]".into()),
    }
}

/// `plane show` and `plane advance [--take-over]` (ADR 0027), with the deploy identity
/// (`APELORA_INCUS_*`) and the record project the worker uses (`APELORA_PLANE_PROJECT`).
/// `audit verify`: only reads. The alert has a check of its own, by the worker.
async fn audit_command(
    args: &[String],
    pool: &apelora_persistence::Pool,
) -> Result<(), Box<dyn std::error::Error>> {
    let expect = match args {
        [verb] if verb == "verify" => None,
        [verb, flag, seal] if verb == "verify" && flag == "--expect" => Some(expected_seal(seal)?),
        _ => return Err("usage: audit verify [--expect <seal>:<digest>]".into()),
    };
    let found = apelora_persistence::audit_seals::verify(
        pool,
        expect.as_ref().map(|(id, digest)| (*id, digest.as_str())),
    )
    .await?;
    if let Some(why) = found.problem {
        return Err(format!("the audit trail does not match its seals: {why}").into());
    }
    match &found.newest {
        None => println!(
            "No seals yet: the worker makes the first one about ten minutes after it starts."
        ),
        Some(s) => println!(
            "The audit trail matches its seals. Seals: {}. Entries: {}, up to number {}.\nNewest seal {}:{}",
            found.seals, found.events, s.last_event, s.id, s.digest
        ),
    }
    println!("Entries newer than the last seal: {}", found.unsealed);
    Ok(())
}

fn expected_seal(s: &str) -> Result<(i64, String), String> {
    s.split_once(':')
        .and_then(|(id, digest)| Some((id.parse().ok()?, digest)))
        .filter(|(id, d)| {
            *id > 0 && d.len() == 64 && d.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        })
        .map(|(id, d)| (id, d.to_owned()))
        .ok_or_else(|| {
            "--expect takes a seal's number and digest, as in 12:9f86d0… (64 characters)".to_owned()
        })
}

async fn plane_command(
    args: &[String],
    pool: &apelora_persistence::Pool,
) -> Result<(), Box<dyn std::error::Error>> {
    let usage = "usage: plane show | plane advance [--take-over]";
    let env = |k: &str| std::env::var(k).ok();
    let home = apelora_incus_adapter::config::provider_from_env(env)?;
    let project = apelora_incus_adapter::plane::record_project_from_env(env)?;
    if home.mode() == apelora_domain::ProviderMode::Mock {
        eprintln!(
            "warning: APELORA_INCUS_URL is not set: this reads and writes the mock cluster of this process only"
        );
    }
    match args.first().map(String::as_str) {
        Some("show") if args.len() == 1 => {
            let (row, found) = plane_cmd::show(pool, &home, &project, env).await?;
            print!("{}", plane_cmd::render(&row, &found));
        }
        Some("advance") => {
            let take_over = match &args[1..] {
                [] => false,
                [flag] if flag == "--take-over" => true,
                _ => return Err(usage.into()),
            };
            let by = format!(
                "cli:{}",
                os_user(env).unwrap_or_else(|| "unknown".to_owned())
            );
            let done = plane_cmd::advance(pool, &home, &project, env, take_over, &by).await?;
            println!(
                "Advanced plane {} from epoch {} to {}. The record on the home cluster (project {project}) holds epoch {}: workers of an older copy of this plane change nothing from their next check.",
                done.id, done.from, done.to, done.to
            );
            for (sector, result) in &done.sectors {
                match result {
                    Ok(()) => println!("Sector {sector}: record written."),
                    Err(why) => println!(
                        "Sector {sector}: record not written ({why}); this plane's workers write it when they reach the sector."
                    ),
                }
            }
        }
        _ => return Err(usage.into()),
    }
    Ok(())
}

async fn token_command(
    args: &[String],
    pool: &apelora_persistence::Pool,
) -> Result<(), Box<dyn std::error::Error>> {
    let flag = |name: &str| {
        args.iter()
            .position(|a| a == name)
            .and_then(|i| args.get(i + 1))
            .cloned()
    };
    match args.first().map(String::as_str) {
        Some("create") => {
            let name = flag("--name").ok_or("--name is required")?;
            let given = flag("--role").ok_or("--role is required (fabric-administrator, application-operator, application-designer or auditor for exactly that built-in role; the older names fabric-admin, operator and studio-designer for the wider older role)")?;
            let role = cli_token_role(&given)?;
            let days = cli_token_days(flag("--expires-in-days").or_else(|| flag("--expires-days")).as_deref())?;
            let expires = time::OffsetDateTime::now_utc() + time::Duration::days(days);
            let mut tx = apelora_persistence::begin(pool).await?;
            let (secret, rec) = apelora_persistence::create_token(&mut *tx, &name, &role.stored(), Some(expires)).await?;
            apelora_persistence::audit(&mut *tx, "cli", "token.create", &rec.name, &json!({ "id": rec.id, "role": rec.role, "expiresInDays": days, "osUser": os_user(|k| std::env::var(k).ok()) })).await?;
            apelora_persistence::commit(tx).await?;
            // The command exists to hand the new token to the person at the terminal, once. It is
            // never logged and never in the audit row (which holds only the token's id).
            println!("Created token {} ({}, role {}, expires in {days} days). It is shown only once:\n{secret}", rec.id, rec.name, role_label(&rec.role));
        }
        Some("list") => {
            for t in apelora_persistence::list_tokens(pool).await? {
                let state = token_state(t.revoked_at, t.expires_at, time::OffsetDateTime::now_utc());
                println!("{}  {:<20} {:<24} {state}", t.id, t.name, role_label(&t.role));
            }
        }
        Some("revoke") => {
            let id: uuid::Uuid = args.get(1).ok_or("usage: token revoke <id>")?.parse()?;
            let mut tx = apelora_persistence::begin(pool).await?;
            apelora_persistence::revoke_token(&mut *tx, id).await?;
            apelora_persistence::audit(&mut *tx, "cli", "token.revoke", &id.to_string(), &json!({ "osUser": os_user(|k| std::env::var(k).ok()) })).await?;
            apelora_persistence::commit(tx).await?;
            println!("Revoked token {id}");
        }
        _ => return Err("usage: token create --name <n> --role <r> [--expires-in-days <1-365, default 90>] | token list | token revoke <id>".into()),
    }
    Ok(())
}

/// Whether legacy API tokens are accepted (`APELORA_LEGACY_TOKENS`). A security switch fails
/// closed: a value it does not know (`Disabled`, `no`) stops the control plane at start with the
/// values it accepts, rather than leaving the tokens on without a word. Values are lower case,
/// like `APELORA_CONSOLE_ACCESS`.
fn legacy_tokens_from_env(get: impl Fn(&str) -> Option<String>) -> Result<bool, String> {
    match get("APELORA_LEGACY_TOKENS").as_deref().map(str::trim) {
        None | Some("" | "enabled" | "on" | "true" | "1") => Ok(true),
        Some("disabled" | "off" | "false" | "0") => Ok(false),
        Some(other) => Err(format!(
            "APELORA_LEGACY_TOKENS: unknown value {other:?}; use `disabled` (or `off`, `false`, `0`) to refuse API tokens, or `enabled` (or `on`, `true`, `1`, or leave it unset) to accept them"
        )),
    }
}

/// What `token list` prints for a token: `revoked`, `expired` (it no longer authenticates, as
/// `authenticate` judges it), or `active`.
fn token_state(
    revoked_at: Option<time::OffsetDateTime>,
    expires_at: Option<time::OffsetDateTime>,
    now: time::OffsetDateTime,
) -> &'static str {
    if revoked_at.is_some() {
        "revoked"
    } else if expires_at.is_some_and(|t| t <= now) {
        "expired"
    } else {
        "active"
    }
}

/// The role `token create --role` gives a token: read exactly as `POST /api/v1/tokens` reads it, so
/// a built-in role key gives that built-in role and an older name the older role.
fn cli_token_role(given: &str) -> Result<api::TokenRole, String> {
    api::TokenRoleName::parse(given)
        .map(api::TokenRoleName::token_role)
        .ok_or_else(|| format!("unknown role {given}"))
}

/// A stored token role as `token create` and `token list` print it: the built-in role key, or
/// the older name marked `(legacy)`.
fn role_label(stored: &str) -> String {
    match api::TokenRole::from_stored(stored) {
        Some(r @ api::TokenRole::Builtin(_)) => r.name().to_owned(),
        Some(r) => format!("{} (legacy)", r.name()),
        None => format!("{stored} (unknown)"),
    }
}

/// Who ran a command, as the operating system says (`USER`, else `LOGNAME`), for the audit row
/// next to actor `cli`: the database cannot tell one administrator's shell from another's.
/// Control characters are dropped and the name is cut at 64 characters; `None` when unset.
fn os_user(get: impl Fn(&str) -> Option<String>) -> Option<String> {
    ["USER", "LOGNAME"]
        .into_iter()
        .filter_map(get)
        .map(|v| {
            v.chars()
                .filter(|c| !c.is_control())
                .take(64)
                .collect::<String>()
        })
        .find(|v| !v.trim().is_empty())
}

/// Days a token made on the command line lives: like the API, 90 by default and 1–365 at most.
/// A token that never expires cannot be made. `--expires-days` is the earlier spelling.
fn cli_token_days(arg: Option<&str>) -> Result<i64, String> {
    let requested = arg
        .map(|d| {
            d.trim()
                .parse::<i64>()
                .map_err(|_| format!("--expires-in-days takes a whole number of days, not {d:?}"))
        })
        .transpose()?;
    api::token_lifetime_days(requested).map_err(|e| format!("--expires-in-days: {e}"))
}

#[cfg(test)]
mod cli_tests {
    #[test]
    fn an_expected_seal_is_a_number_and_a_whole_digest() {
        let digest = "0f".repeat(32);
        assert_eq!(
            super::expected_seal(&format!("12:{digest}")),
            Ok((12, digest.clone()))
        );
        for bad in [
            digest.clone(),
            format!("0:{digest}"),
            format!("x:{digest}"),
            "12:0f".into(),
            format!("12:{}", digest.to_uppercase()),
        ] {
            assert!(super::expected_seal(&bad).is_err(), "{bad}");
        }
    }

    /// A security switch with a value it does not know fails closed: the control plane refuses to
    /// start and names the values it accepts, instead of leaving API tokens on (`Disabled`).
    #[test]
    fn legacy_tokens_accept_only_known_values_and_refuse_to_start_on_others() {
        use super::legacy_tokens_from_env as legacy;
        let with =
            |v: &'static str| move |k: &str| (k == "APELORA_LEGACY_TOKENS").then(|| v.to_owned());
        assert_eq!(legacy(|_| None), Ok(true), "on by default");
        for on in ["", " ", "enabled", "on", "true", "1"] {
            assert_eq!(legacy(with(on)), Ok(true), "{on:?}");
        }
        for off in ["disabled", "off", "false", "0", " disabled "] {
            assert_eq!(legacy(with(off)), Ok(false), "{off:?}");
        }
        for unknown in ["Disabled", "OFF", "no", "disable", "yes"] {
            let e = legacy(with(unknown)).expect_err(unknown);
            assert!(e.contains("APELORA_LEGACY_TOKENS"), "{e}");
            assert!(e.contains("`disabled`") && e.contains("`enabled`"), "{e}");
        }
    }

    /// `token list` says which tokens still work: an expired one is not `active`.
    #[test]
    fn token_list_marks_expired_and_revoked_tokens() {
        use super::token_state;
        let now = time::OffsetDateTime::now_utc();
        let hour = time::Duration::hours(1);
        assert_eq!(token_state(None, Some(now + hour), now), "active");
        assert_eq!(token_state(None, None, now), "active");
        assert_eq!(token_state(None, Some(now - hour), now), "expired");
        assert_eq!(token_state(None, Some(now), now), "expired");
        assert_eq!(token_state(Some(now), Some(now + hour), now), "revoked");
        assert_eq!(token_state(Some(now), Some(now - hour), now), "revoked");
    }

    #[test]
    fn command_line_audit_rows_name_the_operating_system_user() {
        use super::os_user;
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |k: &str| {
                pairs
                    .iter()
                    .find(|(n, _)| *n == k)
                    .map(|(_, v)| (*v).to_owned())
            }
        };
        assert_eq!(
            os_user(env(&[("USER", "ada"), ("LOGNAME", "x")])),
            Some("ada".into())
        );
        assert_eq!(os_user(env(&[("LOGNAME", "bob")])), Some("bob".into()));
        assert_eq!(
            os_user(env(&[("USER", " "), ("LOGNAME", "bob")])),
            Some("bob".into())
        );
        assert_eq!(os_user(env(&[("USER", "a\nb")])), Some("ab".into()));
        assert_eq!(os_user(env(&[])), None);
    }

    #[test]
    fn command_line_tokens_always_expire_within_a_year() {
        use super::cli_token_days as days;
        assert_eq!(days(None), Ok(90));
        assert_eq!(days(Some("1")), Ok(1));
        assert_eq!(days(Some(" 365 ")), Ok(365));
        for refused in ["0", "366", "-5", "never", ""] {
            assert!(days(Some(refused)).is_err(), "{refused}");
        }
        assert_eq!(
            days(Some("400")),
            Err("--expires-in-days: tokens expire after 1–365 days".to_owned())
        );
    }

    /// The command line and `POST /api/v1/tokens` give a token the same role for every name, and
    /// refuse the same names.
    #[test]
    fn the_command_line_and_the_api_give_a_token_the_same_role() {
        use super::api::{TokenRole, TokenRoleName};
        use apelora_auth::Builtin;
        use apelora_domain::Role;
        use serde_json::json;
        let expected = [
            (
                "fabric-administrator",
                TokenRole::Builtin(Builtin::FabricAdministrator),
            ),
            (
                "application-operator",
                TokenRole::Builtin(Builtin::ApplicationOperator),
            ),
            (
                "application-designer",
                TokenRole::Builtin(Builtin::ApplicationDesigner),
            ),
            ("auditor", TokenRole::Builtin(Builtin::Auditor)),
            ("fabric-admin", TokenRole::Legacy(Role::FabricAdmin)),
            ("operator", TokenRole::Legacy(Role::Operator)),
            ("studio-designer", TokenRole::Legacy(Role::StudioDesigner)),
        ];
        for (name, role) in expected {
            // As the API reads the request body.
            let api: TokenRoleName =
                serde_json::from_value(json!(name)).expect("the API takes the name");
            assert_eq!(api.token_role(), role, "{name}");
            assert_eq!(super::cli_token_role(name), Ok(role), "{name}");
            assert_eq!(
                TokenRoleName::of(role),
                (api, role.legacy().is_some()),
                "{name}"
            );
        }
        for refused in [
            "viewer",
            "platform-super-admin",
            "builtin:auditor",
            "Fabric-Admin",
            "",
        ] {
            assert!(serde_json::from_value::<TokenRoleName>(json!(refused)).is_err());
            assert!(super::cli_token_role(refused).is_err(), "{refused}");
        }
        assert_eq!(super::role_label("builtin:auditor"), "auditor");
        assert_eq!(super::role_label("auditor"), "auditor (legacy)");
        assert_eq!(super::role_label("root"), "root (unknown)");
    }
}
