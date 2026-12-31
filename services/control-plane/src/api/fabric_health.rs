// SPDX-License-Identifier: AGPL-3.0-only
//! Health and capacity (design: `docs/design/health-and-capacity.md`). Read-only: every
//! number comes from Incus, PostgreSQL or this process; anything that could not be observed is
//! `unknown` with the reason, never a guess. The rules that turn readings into states are pure
//! (`apelora_domain::capacity`), so the Console shows what the server decided.

use std::time::{Duration, Instant};
use tracing::Instrument;

use apelora_domain::capacity::{
    self as cap, HealthCondition, HealthPoolUsage, HealthQueueCounts, HealthServerResources,
    HealthUsage, HealthWorkerState,
};
use apelora_domain::{ClusterMember, InstanceKind, Permission, ProviderMode, ServerInfo};
use axum::extract::State;
use axum::http::StatusCode;
use axum::{Extension, Json};
use serde::Serialize;
use utoipa::ToSchema;

use super::authz::{allow_platform, filter_for, require};
use super::{ApiError, AppState, Auth, AuthMode, ErrorBody, Principal, Source, source};

/// How long one server's resources may take to read before it is reported as unavailable.
const SERVER_BUDGET: Duration = Duration::from_secs(5);
/// How long a database check may take.
const DATABASE_BUDGET: Duration = Duration::from_secs(3);
/// What to do while changes wait for the database's standby.
const HELD_UP_STEP: &str = "Start the standby server again. If it stays away, let the first server go on alone: as its administrator, run ALTER SYSTEM RESET synchronous_standby_names and SELECT pg_reload_conf()";

fn timestamp(t: time::OffsetDateTime) -> String {
    t.format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_default()
}

fn ms(since: Instant) -> f64 {
    (since.elapsed().as_secs_f64() * 10_000.0).round() / 10.0
}

// --- Components -------------------------------------------------------------------------------

/// The control plane that answered this request.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct HealthControlPlane {
    /// `healthy`, `not-set-up` (deliberately absent, not a fault), `unknown` (could not be
    /// observed), `degraded` or `down`.
    pub state: HealthCondition,
    /// Apelora's version: the release tag without its `v` (`0.1.0-alpha.13`), or `0.0.0-dev`
    /// for a build that is not a release.
    pub version: String,
    /// The API's version, `v1`.
    pub api_version: String,
    /// RFC 3339.
    pub started_at: String,
    /// Seconds since it started.
    pub uptime_secs: i64,
    /// Whether callers must sign in.
    pub auth: AuthMode,
    /// Where inventory comes from: a real Incus server or labelled mock data.
    pub provider: ProviderMode,
    /// Why it is not healthy, in a sentence; absent when it is.
    pub reason: Option<String>,
    /// What to do about it; absent when nothing needs doing.
    pub next_step: Option<String>,
}

/// Apelora's PostgreSQL database.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct HealthDatabase {
    /// `healthy`, `not-set-up` (deliberately absent, not a fault), `unknown` (could not be
    /// observed), `degraded` or `down`.
    pub state: HealthCondition,
    /// Round trip of `SELECT 1` in milliseconds.
    pub round_trip_ms: Option<f64>,
    /// The newest migration applied.
    pub schema_version: Option<i64>,
    /// The newest migration this build carries.
    pub expected_schema_version: i64,
    /// Why it is not healthy, in a sentence; absent when it is.
    pub reason: Option<String>,
    /// What to do about it; absent when nothing needs doing.
    pub next_step: Option<String>,
}

/// One deployment worker, from its heartbeats.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct HealthWorker {
    /// The worker's id.
    pub id: String,
    /// The host it runs on.
    pub host: String,
    /// Its version.
    pub version: String,
    /// RFC 3339.
    pub started_at: String,
    /// RFC 3339: the last heartbeat (written every 15 s).
    pub last_seen: String,
    /// Seconds since its last heartbeat.
    pub seconds_since_seen: i64,
    /// `running`, `stopped` (it shut down cleanly) or `lost` (its heartbeats stopped).
    pub state: HealthWorkerState,
}

/// The deployment workers.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct HealthWorkers {
    /// `healthy`, `not-set-up` (deliberately absent, not a fault), `unknown` (could not be
    /// observed), `degraded` or `down`.
    pub state: HealthCondition,
    /// Workers seen in the last day, most recently seen first.
    pub items: Vec<HealthWorker>,
    /// Why it is not healthy, in a sentence; absent when it is.
    pub reason: Option<String>,
    /// What to do about it; absent when nothing needs doing.
    pub next_step: Option<String>,
}

/// The job queue the workers take work from.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct HealthJobQueue {
    /// `healthy`, `not-set-up` (deliberately absent, not a fault), `unknown` (could not be
    /// observed), `degraded` or `down`.
    pub state: HealthCondition,
    /// `null` when the database could not be read.
    pub counts: Option<HealthQueueCounts>,
    /// Why it is not healthy, in a sentence; absent when it is.
    pub reason: Option<String>,
    /// What to do about it; absent when nothing needs doing.
    pub next_step: Option<String>,
}

/// Cluster members by Incus status.
#[derive(Serialize, ToSchema, Default)]
#[serde(rename_all = "camelCase")]
pub struct HealthMemberCounts {
    /// All members.
    pub total: usize,
    /// Members with the status `Online`.
    pub online: usize,
    /// Members evacuated for maintenance.
    pub evacuated: usize,
    /// Members Incus cannot reach.
    pub offline: usize,
    /// Any other status (for example Blocked).
    pub other: usize,
}

/// The Incus server or cluster, as the control plane reaches it.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct HealthIncus {
    /// `healthy`, `not-set-up` (deliberately absent, not a fault), `unknown` (could not be
    /// observed), `degraded` or `down`.
    pub state: HealthCondition,
    /// `incus`, or `mock` in development.
    pub provider: ProviderMode,
    /// The Incus API version; absent when Incus did not answer.
    pub api_version: Option<String>,
    /// The Incus release the server reports; absent when unknown.
    pub server_version: Option<String>,
    /// True when the server is part of a cluster; absent when Incus did not answer.
    pub clustered: Option<bool>,
    /// Round trip of `GET /1.0` in milliseconds.
    pub round_trip_ms: Option<f64>,
    /// `null` when Incus could not be read or is not clustered.
    pub members: Option<HealthMemberCounts>,
    /// Why it is not healthy, in a sentence; absent when it is.
    pub reason: Option<String>,
    /// What to do about it; absent when nothing needs doing.
    pub next_step: Option<String>,
}

/// Networks or storage pools: how many, and which are not created everywhere they should be.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct HealthInventory {
    /// `healthy`, `not-set-up` (deliberately absent, not a fault), `unknown` (could not be
    /// observed), `degraded` or `down`.
    pub state: HealthCondition,
    /// `null` when Incus could not be read.
    pub total: Option<usize>,
    /// One line per problem, e.g. `br0: Errored` or `local: missing on node-3`.
    pub problems: Vec<String>,
    /// Why it is not healthy, in a sentence; absent when it is.
    pub reason: Option<String>,
    /// What to do about it; absent when nothing needs doing.
    pub next_step: Option<String>,
}

/// One identity provider people sign in with.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct HealthIdentityProvider {
    /// Its name on the sign-in page.
    pub name: String,
    /// `environment` (set by the control plane's environment) or `console` (saved in the Console).
    pub source: String,
    /// True when it is offered on the sign-in page.
    pub enabled: bool,
    /// Its keys could be fetched at the last check (unreachable ones are retried every minute).
    pub reachable: bool,
    /// Why its keys could not be fetched; absent when they could.
    pub error: Option<String>,
}

/// The identity providers and whether API tokens are accepted.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct HealthIdentityProviders {
    /// `healthy`, `not-set-up` (deliberately absent, not a fault), `unknown` (could not be
    /// observed), `degraded` or `down`.
    pub state: HealthCondition,
    /// One entry per provider.
    pub items: Vec<HealthIdentityProvider>,
    /// Whether API tokens are accepted.
    pub api_tokens: bool,
    /// Why it is not healthy, in a sentence; absent when it is.
    pub reason: Option<String>,
    /// What to do about it; absent when nothing needs doing.
    pub next_step: Option<String>,
}

/// One state per component of this installation, with the reason and next step when it is not
/// healthy.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct HealthReport {
    /// RFC 3339: when this report was made.
    pub checked_at: String,
    /// The worst component state. `not-set-up` counts as healthy, except for Incus: with mock
    /// data instead of a cluster the overall state is `not-set-up`, never `healthy`.
    pub overall: HealthCondition,
    /// The control plane that answered.
    pub control_plane: HealthControlPlane,
    /// Apelora's database.
    pub database: HealthDatabase,
    /// The deployment workers.
    pub workers: HealthWorkers,
    /// The job queue.
    pub job_queue: HealthJobQueue,
    /// The Incus server or cluster.
    pub incus: HealthIncus,
    /// Incus networks: how many, and which are not created everywhere.
    pub networks: HealthInventory,
    /// Incus storage pools: how many, and which are not created everywhere.
    pub storage_pools: HealthInventory,
    /// The identity providers.
    pub identity_providers: HealthIdentityProviders,
}

fn control_plane(state: &AppState) -> HealthControlPlane {
    let now = jiff::Timestamp::now();
    let uptime = now.duration_since(state.started_at).as_secs().max(0);
    let dev = matches!(state.auth, Auth::DisabledForDevelopment);
    HealthControlPlane {
        state: if dev {
            HealthCondition::Degraded
        } else {
            HealthCondition::Healthy
        },
        version: apelora_domain::VERSION.into(),
        api_version: apelora_domain::API_VERSION.into(),
        started_at: state.started_at.to_string(),
        uptime_secs: uptime,
        auth: if dev {
            AuthMode::DisabledDevelopment
        } else {
            AuthMode::Tokens
        },
        provider: state.provider.mode(),
        reason: dev.then(|| {
            "Sign-in is off (development mode): anyone who reaches the API acts as an administrator"
                .into()
        }),
        next_step: dev
            .then(|| "Start the control plane with DATABASE_URL set to require sign-in".into()),
    }
}

fn unknown_db() -> String {
    "Needs the database, which could not be read".into()
}

async fn database(
    pool: &apelora_persistence::Pool,
    held_up: Option<String>,
) -> (
    HealthDatabase,
    Option<apelora_persistence::status::DatabaseCheck>,
) {
    let expected = apelora_persistence::status::expected_schema_version();
    let down = |reason: String, next: &str| HealthDatabase {
        state: HealthCondition::Down,
        round_trip_ms: None,
        schema_version: None,
        expected_schema_version: expected,
        reason: Some(reason),
        next_step: Some(next.into()),
    };
    let check = match tokio::time::timeout(
        DATABASE_BUDGET,
        apelora_persistence::status::database_check(pool),
    )
    .await
    {
        Err(_) => {
            tracing::warn!(
                budget_secs = DATABASE_BUDGET.as_secs(),
                "health: the database did not answer in time"
            );
            return (
                down(
                    format!(
                        "The database did not answer within {} s",
                        DATABASE_BUDGET.as_secs()
                    ),
                    "Check that PostgreSQL is running and not overloaded",
                ),
                None,
            );
        }
        Ok(Err(e)) if e.is_unavailable() => {
            tracing::warn!(error = %e, "health: the database is not reachable");
            return (
                down(
                    "The database is not reachable".into(),
                    "Check DATABASE_URL and that PostgreSQL is running",
                ),
                None,
            );
        }
        Ok(Err(e)) => {
            tracing::error!(error = %e, "health: the database refused the check");
            return (
                down(
                    "The database refused the check; the control plane's log has the details"
                        .into(),
                    "Read the control plane's log",
                ),
                None,
            );
        }
        Ok(Ok(c)) => c,
    };
    let (state, reason, next) = match check.schema_version {
        Some(v) if v < expected => (
            HealthCondition::Down,
            Some(format!(
                "The database schema is at migration {v}; this control plane needs {expected}"
            )),
            Some("Run apelora-control-plane migrate as the database owner, then restart the control plane".into()),
        ),
        None => (
            HealthCondition::Down,
            Some(format!(
                "No migrations are recorded; this control plane needs {expected}"
            )),
            Some("Run apelora-control-plane migrate as the database owner, then restart the control plane".into()),
        ),
        Some(v) if v > expected => (
            HealthCondition::Degraded,
            Some(format!(
                "The database schema is at migration {v}, newer than this control plane ({expected}): a newer control plane or worker uses it"
            )),
            Some("Upgrade this control plane to the same version".into()),
        ),
        Some(_) if held_up.is_some() => (
            HealthCondition::Down,
            held_up.map(|why| {
                format!("{why}: changes, sign-ins, jobs and recovery wait. Reading goes on")
            }),
            Some(HELD_UP_STEP.into()),
        ),
        Some(_) if check.round_trip_ms > cap::DATABASE_SLOW_MS => (
            HealthCondition::Degraded,
            Some(format!(
                "A trivial query took {:.0} ms",
                check.round_trip_ms
            )),
            Some("Check the database server's load and the network to it".into()),
        ),
        Some(_) => (HealthCondition::Healthy, None, None),
    };
    (
        HealthDatabase {
            state,
            round_trip_ms: Some((check.round_trip_ms * 10.0).round() / 10.0),
            schema_version: check.schema_version,
            expected_schema_version: expected,
            reason,
            next_step: next,
        },
        Some(check),
    )
}

async fn workers_and_queue(
    pool: Option<&apelora_persistence::Pool>,
    db_ok: bool,
) -> (HealthWorkers, HealthJobQueue) {
    let unknown = |reason: String| {
        (
            HealthWorkers {
                state: HealthCondition::Unknown,
                items: Vec::new(),
                reason: Some(reason.clone()),
                next_step: None,
            },
            HealthJobQueue {
                state: HealthCondition::Unknown,
                counts: None,
                reason: Some(reason),
                next_step: None,
            },
        )
    };
    let Some(pool) = pool else {
        let mut w = unknown(
            "Workers report through the database; there is none in development mode".into(),
        );
        w.0.state = HealthCondition::NotSetUp;
        w.1.state = HealthCondition::NotSetUp;
        return w;
    };
    if !db_ok {
        return unknown(unknown_db());
    }
    let (workers, counts) = tokio::join!(
        apelora_persistence::status::workers(pool),
        apelora_persistence::status::queue_counts(pool)
    );
    let (workers, c) = match (workers, counts) {
        (Ok(w), Ok(c)) => (w, c),
        (w, c) => {
            let error = w
                .err()
                .or(c.err())
                .map(|e| e.to_string())
                .unwrap_or_default();
            tracing::warn!(%error, "health: worker heartbeats or job counts could not be read");
            return unknown(unknown_db());
        }
    };
    let items: Vec<HealthWorker> = workers
        .into_iter()
        .map(|w| HealthWorker {
            state: cap::worker_state(w.seconds_since_seen, w.stopped_at.is_some()),
            id: w.id,
            host: w.host,
            version: w.version,
            started_at: timestamp(w.started_at),
            last_seen: timestamp(w.last_seen),
            seconds_since_seen: w.seconds_since_seen,
        })
        .collect();
    let seen: Vec<(HealthWorkerState, i64)> = items
        .iter()
        .map(|w| (w.state, w.seconds_since_seen))
        .collect();
    let (ws, wreason) = cap::workers_state(&seen);
    let running = items.iter().any(|w| w.state == HealthWorkerState::Running);
    let counts = HealthQueueCounts {
        waiting: c.waiting,
        retrying: c.retrying,
        running: c.running,
        stalled: c.stalled,
        failed_last_hour: c.failed_last_hour,
        oldest_waiting_secs: c.oldest_waiting_secs,
    };
    let (qs, qreason) = cap::queue_state(&counts, running);
    (
        HealthWorkers {
            state: ws,
            next_step: (ws != HealthCondition::Healthy).then(|| {
                "Start the deployment worker (apelora-deployment-worker) with the same DATABASE_URL, and read its log".into()
            }),
            items,
            reason: wreason,
        },
        HealthJobQueue {
            state: qs,
            counts: Some(counts),
            next_step: match qs {
                // The workers' row already says how to start one.
                HealthCondition::Down => None,
                HealthCondition::Degraded => Some("Open Operations to see the jobs and their errors".into()),
                _ => None,
            },
            reason: qreason,
        },
    )
}

struct IncusReading {
    health: HealthIncus,
    networks: HealthInventory,
    pools: HealthInventory,
}

fn incus_down(provider: ProviderMode, reason: String) -> IncusReading {
    let needs = || HealthInventory {
        state: HealthCondition::Unknown,
        total: None,
        problems: Vec::new(),
        reason: Some("Needs Incus, which could not be read".into()),
        next_step: None,
    };
    IncusReading {
        health: HealthIncus {
            state: HealthCondition::Down,
            provider,
            api_version: None,
            server_version: None,
            clustered: None,
            round_trip_ms: None,
            members: None,
            reason: Some(reason),
            next_step: Some(
                "Check that Incus runs and that the control plane can reach it (docs/runbooks/troubleshooting.md)".into(),
            ),
        },
        networks: needs(),
        pools: needs(),
    }
}

/// One sentence per failed server about its fencing (HA slice B), from the worker's records.
async fn fencing_note(state: &AppState) -> Option<String> {
    let super::Auth::Tokens(pool) = &state.auth else {
        return None;
    };
    let failures = apelora_persistence::recovery::open_failures(pool)
        .await
        .map_err(|e| tracing::debug!(error = %e, "health: failed servers not readable"))
        .ok()?;
    let parts: Vec<String> = failures
        .iter()
        .map(|f| {
            if f.fenced_at.is_some() {
                format!(
                    "{} is fenced; its modules on shared storage restart on other servers",
                    f.member
                )
            } else {
                let why = f
                    .fencing
                    .as_ref()
                    .and_then(|v| v.get("reason"))
                    .and_then(|r| r.as_str())
                    .unwrap_or("the supervisor has not looked at it yet");
                format!("{} is not fenced yet: {why}", f.member)
            }
        })
        .collect();
    (!parts.is_empty()).then(|| parts.join(". "))
}

async fn incus(state: &AppState) -> IncusReading {
    let pr = &state.provider;
    let mode = pr.mode();
    let started = Instant::now();
    let info: ServerInfo = match pr.server_info().await {
        Ok(i) => i,
        Err(e) => {
            tracing::warn!(error = %e, "health: Incus is not reachable");
            return incus_down(mode, e.to_string());
        }
    };
    let round_trip = ms(started);
    let (members, networks, pools) =
        tokio::join!(pr.cluster_members(), pr.networks(), pr.storage_pools());
    let members = match members {
        Ok(m) => m,
        Err(e) => {
            return incus_down(
                mode,
                format!("The cluster's members could not be read: {e}"),
            );
        }
    };
    let mut counts = HealthMemberCounts {
        total: members.len(),
        ..Default::default()
    };
    for m in &members {
        match m.status.as_str() {
            "Online" => counts.online += 1,
            "Evacuated" => counts.evacuated += 1,
            "Offline" => counts.offline += 1,
            _ => counts.other += 1,
        }
    }
    let not_online = counts.total - counts.online;
    let (state, reason, next) = if mode == ProviderMode::Mock {
        (
            HealthCondition::NotSetUp,
            Some("Mock data: no Incus server is configured".into()),
            Some(
                "Give the control plane your cluster's address and its Incus identity: the \
                 APELORA_INCUS_URL and certificate settings, step 4 of the install guide"
                    .into(),
            ),
        )
    } else if not_online > 0 {
        let names: Vec<String> = members
            .iter()
            .filter(|m| m.status != "Online")
            .map(|m| format!("{} is {}", m.name, m.status))
            .collect();
        let fencing = fencing_note(state).await;
        (
            HealthCondition::Degraded,
            Some(format!(
                "{not_online} of {} servers not online: {}{}",
                counts.total,
                names.join(", "),
                fencing
                    .as_deref()
                    .map(|f| format!(". {f}"))
                    .unwrap_or_default()
            )),
            Some(if counts.offline > 0 {
                "Servers → Members shows whether each failed server is fenced and which modules restart on other servers; check its power and network".into()
            } else {
                "See the servers below; Servers → Members has evacuate and restore".into()
            }),
        )
    } else {
        (HealthCondition::Healthy, None, None)
    };
    let member_names: Vec<String> = members.iter().map(|m| m.name.clone()).collect();
    let inventory = |problems: Vec<String>, total: usize, what: &str| HealthInventory {
        state: cap::inventory_state(&problems),
        total: Some(total),
        reason: (!problems.is_empty())
            .then(|| format!("{} {what} not created everywhere", problems.len())),
        next_step: (!problems.is_empty()).then(|| {
            "Open Networks or Storage, then check the Incus log on the named servers".into()
        }),
        problems,
    };
    let unreadable = |e: apelora_incus_adapter::AdapterError, what: &str| HealthInventory {
        state: HealthCondition::Unknown,
        total: None,
        problems: Vec::new(),
        reason: Some(format!("{what} could not be read: {e}")),
        next_step: None,
    };
    let networks = match networks {
        Ok(list) => {
            let managed: Vec<_> = list.iter().filter(|n| n.managed).collect();
            let mut problems = Vec::new();
            for n in &managed {
                if n.status != "Created" {
                    problems.push(format!("{} ({}): {}", n.name, n.project, n.status));
                }
                let missing = cap::missing_on(&n.locations, &member_names, &n.kind);
                if !missing.is_empty() {
                    problems.push(format!(
                        "{} ({}): missing on {}",
                        n.name,
                        n.project,
                        missing.join(", ")
                    ));
                }
            }
            inventory(problems, managed.len(), "networks")
        }
        Err(e) => unreadable(e, "Networks"),
    };
    let pools = match pools {
        Ok(list) => {
            let mut problems = Vec::new();
            for p in &list {
                if p.status != "Created" {
                    problems.push(format!("{}: {}", p.name, p.status));
                }
                let missing = cap::missing_on(&p.locations, &member_names, &p.driver);
                if !missing.is_empty() {
                    problems.push(format!("{}: missing on {}", p.name, missing.join(", ")));
                }
            }
            inventory(problems, list.len(), "storage pools")
        }
        Err(e) => unreadable(e, "Storage pools"),
    };
    IncusReading {
        health: HealthIncus {
            state,
            provider: mode,
            api_version: Some(info.api_version),
            server_version: info.server_version,
            clustered: Some(info.clustered),
            round_trip_ms: Some(round_trip),
            members: info.clustered.then_some(counts),
            reason,
            next_step: next,
        },
        networks,
        pools,
    }
}

fn identity_providers(state: &AppState) -> HealthIdentityProviders {
    let api_tokens = state.api_tokens_accepted();
    if matches!(state.auth, Auth::DisabledForDevelopment) {
        return HealthIdentityProviders {
            state: HealthCondition::NotSetUp,
            items: Vec::new(),
            api_tokens,
            reason: Some("Sign-in is off in development mode".into()),
            next_step: None,
        };
    }
    let runtime = state.runtime();
    let mut items = Vec::new();
    if state.oidc.is_some() {
        items.push(HealthIdentityProvider {
            name: state
                .sign_in
                .as_deref()
                .map_or_else(|| "Environment".to_owned(), |s| s.label.clone()),
            source: "environment".into(),
            enabled: true,
            reachable: runtime.environment_error.is_none(),
            error: runtime.environment_error.clone(),
        });
    }
    items.extend(runtime.providers.iter().map(|p| HealthIdentityProvider {
        name: p.record.name.clone(),
        source: "console".into(),
        enabled: p.record.enabled,
        reachable: p.answers(),
        error: p.error.clone(),
    }));
    let unreachable: Vec<&str> = items
        .iter()
        .filter(|p| p.enabled && !p.reachable)
        .map(|p| p.name.as_str())
        .collect();
    let (state, reason, next) = if !unreachable.is_empty() {
        (
            HealthCondition::Degraded,
            Some(format!(
                "Not reachable: {}. People who sign in with {} cannot sign in until it answers (retried every minute)",
                unreachable.join(", "),
                if unreachable.len() == 1 { "it" } else { "them" }
            )),
            Some("Open Identity & Access → Sign-in and check the provider".into()),
        )
    } else if !items.iter().any(|p| p.enabled) {
        (
            HealthCondition::NotSetUp,
            Some(if api_tokens {
                "No identity provider is set up; people sign in with API tokens".into()
            } else {
                "No identity provider is set up and API tokens are off".into()
            }),
            None,
        )
    } else {
        (HealthCondition::Healthy, None, None)
    };
    HealthIdentityProviders {
        state,
        items,
        api_tokens,
        reason,
        next_step: next,
    }
}

/// The state of each part of this installation: control plane, database, deployment workers,
/// job queue, Incus, networks, storage pools and identity providers. Read-only; needs
/// `cluster.view`.
#[utoipa::path(get, path = "/api/v1/health/components", tag = "system", operation_id = "health_components",
    responses((status = 200, body = HealthReport), (status = 401, body = ErrorBody),
    (status = 403, body = ErrorBody)))]
pub(super) async fn components(
    State(state): State<AppState>,
    Extension(p): Extension<Principal>,
) -> Result<Json<HealthReport>, ApiError> {
    require(&p, Permission::ReadInventory)?;
    let pool = match &state.auth {
        Auth::Tokens(pool) => Some(pool),
        Auth::DisabledForDevelopment => None,
    };
    let db = async {
        match pool {
            Some(pool) => {
                let held_up = state.standby.as_ref().and_then(|s| s.held_up());
                let (h, check) = database(pool, held_up).await;
                let ok = check.is_some();
                (h, ok)
            }
            None => (
                HealthDatabase {
                    state: HealthCondition::NotSetUp,
                    round_trip_ms: None,
                    schema_version: None,
                    expected_schema_version: apelora_persistence::status::expected_schema_version(),
                    reason: Some("No database in development mode".into()),
                    next_step: None,
                },
                false,
            ),
        }
    };
    let ((database, db_ok), reading) = tokio::join!(db, incus(&state));
    let (workers, job_queue) = workers_and_queue(pool, db_ok).await;
    let control_plane = control_plane(&state);
    let identity_providers = identity_providers(&state);
    let overall = overall_state(
        [
            control_plane.state,
            database.state,
            workers.state,
            job_queue.state,
            reading.networks.state,
            reading.pools.state,
            identity_providers.state,
        ],
        reading.health.state,
    );
    Ok(Json(HealthReport {
        checked_at: jiff::Timestamp::now().to_string(),
        overall,
        control_plane,
        database,
        workers,
        job_queue,
        incus: reading.health,
        networks: reading.networks,
        storage_pools: reading.pools,
        identity_providers,
    }))
}

/// The overall state: the worst of the components and Incus. A component that is deliberately
/// absent (`NotSetUp`: no database in development, no identity provider) counts as healthy, but
/// Incus does not: without a real cluster nothing runs, so the summary says `NotSetUp` as the
/// Incus row does, never `Healthy` beside it.
pub(super) fn overall_state(
    components: impl IntoIterator<Item = HealthCondition>,
    incus: HealthCondition,
) -> HealthCondition {
    match HealthCondition::worst(components.into_iter().chain([incus])) {
        HealthCondition::Healthy if incus == HealthCondition::NotSetUp => HealthCondition::NotSetUp,
        state => state,
    }
}

// --- Servers ----------------------------------------------------------------------------------

/// An instance on a server.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct HealthServerInstance {
    /// The instance's name.
    pub name: String,
    /// The Incus project it is in.
    pub project: String,
    /// `container` or `virtual-machine`.
    pub kind: InstanceKind,
    /// Its status as Incus reports it.
    pub status: String,
    /// Created and owned by Apelora.
    pub managed: bool,
}

/// One server ("minion"): an Incus cluster member, or the standalone Incus server.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct HealthServer {
    /// The server's name.
    pub name: String,
    /// Incus status: Online, Evacuated, Offline, Blocked, …
    pub status: String,
    /// Incus's message for the status.
    pub message: String,
    /// The server's health: `healthy`, `not-set-up` (deliberately absent, not a fault), `unknown`
    /// (could not be observed), `degraded` or `down`.
    pub state: HealthCondition,
    /// Its roles in the cluster, as Incus reports them.
    pub roles: Vec<String>,
    /// Its architecture, as Incus names it.
    pub architecture: String,
    /// The failure domain it is in; `default` unless set.
    pub failure_domain: String,
    /// Kept out of automatic placement (`scheduler.instance=manual`).
    pub held: bool,
    /// `null` when they could not be read (see `resourcesError`).
    pub resources: Option<HealthServerResources>,
    /// Why its resources could not be read; absent when they could.
    pub resources_error: Option<String>,
    /// The instances on it that Apelora's Incus identity can see.
    pub instances: Vec<HealthServerInstance>,
    /// Warnings decided by the server (memory above 90 %, a pool above 85 %, CPU busy, …).
    pub warnings: Vec<String>,
}

/// Every server with its status, resources and instances.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct HealthServers {
    /// Where the answer comes from (`incus`, or `mock` in development) and when it was read.
    pub source: Source,
    /// True when the Incus server is part of a cluster.
    pub clustered: bool,
    /// One entry per server.
    pub items: Vec<HealthServer>,
}

/// A server and what was read about its resources.
#[derive(Clone, Serialize, serde::Deserialize)]
pub(super) struct Reading {
    pub(super) member: ClusterMember,
    pub(super) resources: Result<HealthServerResources, String>,
    /// The server that answered Apelora's request (`environment.server_name` of `GET /1.0`;
    /// a standalone server always): Apelora connects to it.
    pub(super) answered: bool,
}

/// The servers (members, or the standalone server) with their resources, read concurrently,
/// each within [`SERVER_BUDGET`].
pub(super) async fn read_servers(state: &AppState) -> Result<(bool, Vec<Reading>), ApiError> {
    let info = state.provider.server_info().await?;
    let members = if info.clustered {
        state.provider.cluster_members().await?
    } else {
        vec![ClusterMember {
            name: "Incus server".into(),
            url: String::new(),
            roles: Vec::new(),
            status: "Online".into(),
            message: "Not clustered".into(),
            architecture: info.architectures.first().cloned().unwrap_or_default(),
            failure_domain: String::new(),
            database: false,
            groups: Vec::new(),
            scheduler: "all".into(),
        }]
    };
    let mut set = tokio::task::JoinSet::new();
    for (i, m) in members.iter().enumerate() {
        let provider = state.provider.clone();
        let target = info.clustered.then(|| m.name.clone());
        set.spawn(
            async move {
                let r = match tokio::time::timeout(
                    SERVER_BUDGET,
                    provider.server_resources(target.as_deref()),
                )
                .await
                {
                    Ok(Ok(r)) => Ok(r),
                    Ok(Err(e)) => Err(e.to_string()),
                    Err(_) => Err(format!("no answer within {} s", SERVER_BUDGET.as_secs())),
                };
                (i, r)
            }
            .in_current_span(),
        );
    }
    let mut results: Vec<Option<Result<HealthServerResources, String>>> = vec![None; members.len()];
    while let Some(done) = set.join_next().await {
        match done {
            Ok((i, r)) => results[i] = Some(r),
            Err(e) => tracing::error!(error = %e, "health: a server read panicked"),
        }
    }
    Ok((
        info.clustered,
        members
            .into_iter()
            .zip(results)
            .map(|(member, r)| {
                let resources = r.unwrap_or_else(|| Err("the read did not finish".into()));
                if let Err(e) = &resources {
                    tracing::debug!(member = %member.name, error = %e, "health: resources not readable");
                }
                let answered =
                    !info.clustered || info.server_name.as_deref() == Some(member.name.as_str());
                Reading {
                    member,
                    resources,
                    answered,
                }
            })
            .collect(),
    ))
}

/// Each server's status, CPU, memory, storage and the instances on it, with warnings. Read-only;
/// needs `cluster.view`.
#[utoipa::path(get, path = "/api/v1/health/servers", tag = "system", operation_id = "health_servers",
    responses((status = 200, body = HealthServers), (status = 401, body = ErrorBody),
    (status = 403, body = ErrorBody), (status = 502, body = ErrorBody)))]
pub(super) async fn servers(
    State(state): State<AppState>,
    Extension(p): Extension<Principal>,
) -> Result<Json<HealthServers>, ApiError> {
    require(&p, Permission::ReadInventory)?;
    let (servers, seen) =
        tokio::try_join!(state.servers_shown(), state.inventory_shown(None, None))?;
    let (clustered, instances) = (servers.value.clustered, &seen.value.items);
    let items = servers
        .value
        .readings
        .iter()
        .cloned()
        .map(
            |Reading {
                 member, resources, ..
             }| {
                let (st, warnings) =
                    cap::server_state(&member.status, resources.as_ref().map_err(String::as_str));
                let on_it = instances
                    .iter()
                    .filter(|i| !clustered || i.location == member.name)
                    .map(|i| HealthServerInstance {
                        name: i.name.clone(),
                        project: i.project.clone(),
                        kind: i.kind,
                        status: i.status.clone(),
                        managed: i.managed,
                    })
                    .collect();
                HealthServer {
                    held: member.scheduler == apelora_domain::enrolment::HELD,
                    state: st,
                    name: member.name,
                    status: member.status,
                    message: member.message,
                    roles: member.roles,
                    architecture: member.architecture,
                    failure_domain: member.failure_domain,
                    resources_error: resources.as_ref().err().cloned(),
                    resources: resources.ok(),
                    instances: on_it,
                    warnings,
                }
            },
        )
        .collect();
    Ok(Json(HealthServers {
        source: super::source_at(state.provider.mode(), servers.at),
        clustered,
        items,
    }))
}

// --- Capacity (Studio) ------------------------------------------------------------------------

/// One server's free capacity, as the Studio compares it with a design.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CapacityServer {
    /// The server's name for callers with `cluster.view`; otherwise `Server 1`, `Server 2`, …
    pub label: String,
    /// Online, not held out of placement, and its resources could be read.
    pub accepts_modules: bool,
    /// Why it does not accept new modules.
    pub reason: Option<String>,
    /// Its architecture, as Incus names it.
    pub architecture: String,
    /// CPU threads; absent when not reported.
    pub cpu_threads: Option<u64>,
    /// 1-minute load average (clustered servers only).
    pub load: Option<f64>,
    /// Memory used and total, in bytes; absent when not reported.
    pub memory: Option<HealthUsage>,
    /// Space in the pool volumes are created in (`APELORA_VOLUME_POOL`), on this server.
    pub volume_pool: Option<HealthUsage>,
}

/// Free capacity summed over the servers that accept new modules.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CapacityTotals {
    /// Servers that accept new modules; the sums below are over these.
    pub servers_accepting: usize,
    /// CPU threads.
    pub cpu_threads: u64,
    /// Free memory, in bytes.
    pub memory_free_bytes: u64,
    /// Total memory, in bytes.
    pub memory_total_bytes: u64,
    /// `null` when no volume pool is configured. A shared pool (one pool every server uses)
    /// is counted once.
    pub volume_pool_free_bytes: Option<u64>,
}

/// Free capacity of the servers of one architecture.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CapacityArchitecture {
    /// As Incus names it (`x86_64`, `aarch64`, …).
    pub architecture: String,
    /// Servers of this architecture, whether they take new modules or not.
    pub servers: usize,
    /// Sums over those of them that accept new modules.
    pub totals: CapacityTotals,
}

/// Free capacity of the cluster for the Studio: per server and in total.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CapacityReport {
    /// Where the answer comes from (`incus`, or `mock` in development) and when it was read.
    pub source: Source,
    /// Server names are shown (the caller holds `cluster.view`); otherwise servers are numbered.
    pub named: bool,
    /// The pool volumes are created in; `null`: designs with volumes cannot be deployed.
    pub volume_pool: Option<String>,
    /// The volume pool is one pool all servers share (its free space is one budget, not one
    /// per server).
    pub volume_pool_shared: bool,
    /// One entry per server.
    pub servers: Vec<CapacityServer>,
    /// Sums over the servers that accept new modules.
    pub totals: CapacityTotals,
    /// The same sums per architecture, in the order the servers first list them. A module
    /// runs only on servers of an architecture it is built for.
    pub architectures: Vec<CapacityArchitecture>,
    /// The architecture of the server Apelora connects to (`APELORA_INCUS_URL`). Incus offers
    /// an OCI image only for the architecture of the server that receives the request, so OCI
    /// modules run only on servers of this one. `null` when it is not known (the server did not
    /// say which member it is, or that member is not listed).
    #[schema(required = true)]
    pub connected_architecture: Option<String>,
}

/// Sums over the servers in `servers` that accept new modules. A shared volume pool is one
/// budget: its free space counts once, as the largest any of them sees.
fn sum(servers: &[&CapacityServer], pool: Option<&str>, shared: bool) -> CapacityTotals {
    let mut t = CapacityTotals {
        servers_accepting: 0,
        cpu_threads: 0,
        memory_free_bytes: 0,
        memory_total_bytes: 0,
        volume_pool_free_bytes: pool.map(|_| 0),
    };
    for s in servers.iter().filter(|s| s.accepts_modules) {
        t.servers_accepting += 1;
        t.cpu_threads += s.cpu_threads.unwrap_or_default();
        if let Some(m) = s.memory {
            t.memory_free_bytes += m.free_bytes();
            t.memory_total_bytes += m.total_bytes;
        }
        if let (Some(free), Some(v)) = (t.volume_pool_free_bytes.as_mut(), s.volume_pool) {
            *free = if shared {
                (*free).max(v.free_bytes())
            } else {
                *free + v.free_bytes()
            };
        }
    }
    t
}

fn pool_usage(pools: &[HealthPoolUsage], name: Option<&str>) -> Option<HealthUsage> {
    let name = name?;
    pools.iter().find(|p| p.name == name).map(|p| HealthUsage {
        used_bytes: p.used_bytes,
        total_bytes: p.total_bytes,
    })
}

/// How much CPU, memory and volume space the cluster has free, per server and in total, for
/// comparing with a design. Read-only. With `cluster.view` servers are named; with
/// `capacity.view` (held by designers and operators at any scope) they are numbered.
#[utoipa::path(get, path = "/api/v1/capacity", tag = "inventory", operation_id = "capacity",
    responses((status = 200, body = CapacityReport), (status = 401, body = ErrorBody),
    (status = 403, body = ErrorBody), (status = 502, body = ErrorBody)))]
pub(super) async fn capacity(
    State(state): State<AppState>,
    Extension(p): Extension<Principal>,
) -> Result<Json<CapacityReport>, ApiError> {
    let named = allow_platform(&p, "cluster.view").is_ok();
    if !named && filter_for(&p, "capacity.view").is_empty() {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "forbidden",
            "you may not see the cluster's capacity (capacity.view)",
        ));
    }
    let seen = state.servers_shown().await?;
    let readings = seen.value.readings.clone();
    let pool = state.volume_pool.as_deref();
    let shared = match pool {
        Some(name) => match state.provider.storage_pools().await {
            Ok(pools) => pools
                .iter()
                .any(|p| p.name == name && cap::pool_is_shared(&p.driver)),
            Err(e) => {
                tracing::debug!(error = %e, "capacity: storage pools not readable; volume pool taken as per server");
                false
            }
        },
        None => false,
    };
    let connected_architecture = readings
        .iter()
        .find(|r| r.answered)
        .map(|r| r.member.architecture.clone())
        .filter(|a| !a.is_empty());
    let servers: Vec<CapacityServer> = readings
        .into_iter()
        .enumerate()
        .map(
            |(
                i,
                Reading {
                    member, resources, ..
                },
            )| {
                let reason = match (&resources, member.status.as_str()) {
                    (_, "Online") if member.scheduler == apelora_domain::enrolment::HELD => {
                        Some("Held out of automatic placement".to_owned())
                    }
                    (Err(_), "Online") => Some("Its resources could not be read".to_owned()),
                    (_, "Online") => None,
                    (_, other) => Some(format!("It is {other}")),
                };
                let r = resources.ok();
                let volume_pool = r.as_ref().and_then(|r| pool_usage(&r.pools, pool));
                CapacityServer {
                    label: if named {
                        member.name.clone()
                    } else {
                        format!("Server {}", i + 1)
                    },
                    accepts_modules: reason.is_none(),
                    reason,
                    architecture: member.architecture,
                    cpu_threads: r.as_ref().and_then(|r| r.cpu_threads),
                    load: r.as_ref().and_then(|r| r.load_averages.first().copied()),
                    memory: r.as_ref().and_then(|r| r.memory),
                    volume_pool,
                }
            },
        )
        .collect();
    let totals = sum(&servers.iter().collect::<Vec<_>>(), pool, shared);
    let mut architectures: Vec<CapacityArchitecture> = Vec::new();
    for a in &servers {
        if architectures
            .iter()
            .any(|x| x.architecture == a.architecture)
        {
            continue;
        }
        let of: Vec<&CapacityServer> = servers
            .iter()
            .filter(|s| s.architecture == a.architecture)
            .collect();
        architectures.push(CapacityArchitecture {
            architecture: a.architecture.clone(),
            servers: of.len(),
            totals: sum(&of, pool, shared),
        });
    }
    Ok(Json(CapacityReport {
        source: source(state.provider.mode()),
        named,
        volume_pool: pool.map(str::to_owned),
        volume_pool_shared: shared,
        servers,
        totals,
        architectures,
        connected_architecture,
    }))
}
