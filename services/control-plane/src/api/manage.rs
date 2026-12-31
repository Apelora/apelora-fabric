// SPDX-License-Identifier: AGPL-3.0-only
//! Application management: the list and overview of applications with their derived status,
//! creating and describing applications, server-side drafts, published versions, and the
//! start / shut down / stop / restart / migrate operations.
//!
//! **Nothing here trusts the browser for state.** Design status comes from the stored draft and
//! versions; runtime status is derived from the recorded deployment, what Incus reports, the
//! supervisor's health evidence and the latest operation (`apelora_domain::lifecycle`). If Incus
//! cannot be read the answer is `unknown` and marked stale. Every handler authorises against the
//! application's own project, so a person sees and operates only what they have been assigned.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use super::extract::{Path, Query};
use super::kept::Inventory;
use apelora_auth::{EnvKind, Resource};
use apelora_domain::lifecycle::{
    Activity, DeploymentStatus, Observed, OperationKind, OperationState, StatusInput,
    derive_status, layers, needs_confirmation, observed_for, replicas_of,
};
use apelora_domain::mobility::MovePlan;
use apelora_domain::plan::{Availability, DesiredModule};
use apelora_domain::{Instance, ProviderMode, is_valid_name};
use apelora_persistence::image_checks::ImageCheck;
use apelora_persistence::lifecycle as db;
use axum::extract::State;
use axum::extract::rejection::JsonRejection;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use utoipa::{IntoParams, ToSchema};
use uuid::Uuid;

use super::authz::{allow, audit_scoped, begin, commit, filter_for};
use super::deploy::{bad_request, ensure_project_allowed, store};
use super::image_checks::ImageStatus;
use super::mobility;
use super::{ApiError, AppState, AuditItem, AuditList, ErrorBody, Principal, document};

type Res<T> = Result<T, ApiError>;

const MAX_NAME: usize = 40;

fn rfc3339(t: time::OffsetDateTime) -> String {
    t.format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_default()
}

// ---- DTOs -------------------------------------------------------------------------------------

/// The Apelora project an application belongs to, with its organisation.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectRef {
    /// The project's id.
    pub id: Uuid,
    /// The project's short name, unique in its organisation.
    pub slug: String,
    /// The project's display name.
    pub name: String,
    /// The id of the organisation that owns the project.
    pub organization_id: Uuid,
    /// The short name of that organisation.
    pub organization_slug: String,
}

/// The environment an application lives in.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct EnvironmentRef {
    /// The environment's id.
    pub id: Uuid,
    /// The environment's short name, unique in its project.
    pub slug: String,
    /// The environment's display name.
    pub name: String,
    /// `production`, `staging`, `development` or `other`. Multi-factor policies name environment
    /// kinds, and a terminal into a `production` instance needs another person's approval.
    pub kind: EnvKind,
    /// The Incus project the environment's instances run in; absent until it has been prepared.
    pub incus_project: Option<String>,
}

/// Where the application's design stands: `draft`, `validated` or `published`.
#[derive(Serialize, Clone, Copy, PartialEq, Eq, ToSchema)]
#[serde(rename_all = "kebab-case")]
pub enum DesignStatus {
    /// Being edited; never validated, or invalid.
    Draft,
    /// The current draft passes the server's structural checks.
    Validated,
    /// A version was released from the current draft and is immutable.
    Published,
}

/// The state of the application's design: its draft and its newest published version.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DesignInfo {
    /// `draft` (being edited, or invalid), `validated` (the draft passes the server's checks) or
    /// `published` (the newest version was released from the current draft).
    pub status: DesignStatus,
    /// The number of the newest saved draft; absent when no draft was ever saved.
    pub draft_version: Option<i32>,
    /// How many problems the server's checks found in the current draft; 0 when it is valid.
    pub validation_errors: i32,
    /// The newest published version's number; absent until a version is published.
    pub published_version: Option<i32>,
    /// The draft has changes that no published version contains.
    pub has_unpublished_changes: bool,
    /// When the draft was last saved (RFC 3339); absent without a draft.
    pub updated_at: Option<String>,
}

/// How many instances the deployed design asks for and how many answer, summed over its modules.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReplicaSummary {
    /// Instances the deployed version asks for (each module's replicas, added up).
    pub desired: u32,
    /// Instances Incus reports as `Running`.
    pub running: u32,
    /// Running instances that are not failing their health check.
    pub healthy: u32,
    /// Running instances the worker has marked unhealthy (failing their port or readiness check).
    pub unhealthy: u32,
}

/// The application's most recent operation, in short.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct OperationSummary {
    /// The operation's id; read it in full with `GET /api/v1/applications/{name}/operations/{id}`.
    pub id: Uuid,
    /// What was asked: `start`, `stop`, `shutdown`, `restart`, `migrate` or `update`.
    pub kind: OperationKind,
    /// `pending`, `running`, `succeeded`, `failed` or `cancelled`.
    pub state: OperationState,
    /// When it was requested (RFC 3339).
    pub created_at: String,
    /// Why it failed; absent unless it failed.
    pub error: Option<String>,
}

/// What is running for the application, derived from the recorded deployment, what Incus reports
/// now, health checks and the latest operation. Never stored or guessed.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DeploymentInfo {
    /// The derived runtime status. `unknown` when Incus could not be read.
    pub status: DeploymentStatus,
    /// When the control plane last observed Incus for this answer (RFC 3339).
    pub observed_at: String,
    /// The answer could not be refreshed (Incus unreachable); the status is `unknown`.
    pub stale: bool,
    /// Where the instances were read from: `incus`, or `mock` in development.
    pub source: ProviderMode,
    /// The published version the application was last deployed from.
    pub deployed_version: Option<i32>,
    /// Modules in the deployed version; 0 until a version is deployed.
    pub modules: u32,
    /// Instance counts across all modules.
    pub replicas: ReplicaSummary,
    /// The images of your own that it runs, and whether their tags have a newer build. An image
    /// that was entered by its digest, or that belongs to the catalog, is not listed.
    pub images: Vec<ImageStatus>,
    /// When the application was last deployed or an operation on it last finished (RFC 3339);
    /// absent when neither has happened.
    pub last_activity_at: Option<String>,
    /// The most recent start, stop, shutdown, restart, migrate or update; absent when there has
    /// been none.
    pub operation: Option<OperationSummary>,
}

/// Whether the caller may take an action now, and why not.
#[derive(Serialize, ToSchema)]
pub struct ActionState {
    /// True when the action would be accepted now, from the caller's permissions and the current
    /// state.
    pub allowed: bool,
    /// Why not, in a sentence the interface can show.
    pub reason: Option<String>,
}

/// What the caller may do with the application now, each with the reason when not.
#[derive(Serialize, ToSchema)]
pub struct Actions {
    /// Change the draft and publish versions of it.
    pub design: ActionState,
    /// Deploy a published version.
    pub deploy: ActionState,
    /// Set, generate, replace and remove its secrets.
    pub secrets: ActionState,
    /// Archive it, or restore it from the archive.
    pub archive: ActionState,
    /// Start every instance, providers first.
    pub start: ActionState,
    /// Immediate power-off: nothing waits for the guests to shut down.
    pub stop: ActionState,
    /// Graceful: each guest is asked to shut down and given time to.
    pub shutdown: ActionState,
    /// Stop and start again in dependency order; offered when something is wrong.
    pub restart: ActionState,
    /// Move every instance to another server.
    pub migrate: ActionState,
}

/// The part of [`Actions`] that depends on what runs.
struct Lifecycle {
    start: ActionState,
    stop: ActionState,
    shutdown: ActionState,
    restart: ActionState,
    migrate: ActionState,
}

impl Lifecycle {
    fn all(state: impl Fn() -> ActionState) -> Self {
        Lifecycle {
            start: state(),
            stop: state(),
            shutdown: state(),
            restart: state(),
            migrate: state(),
        }
    }
}

/// An application: its project and environment, the state of its design and what is running.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ApplicationInfo {
    /// The application's id: the one audit events and access scopes name it by.
    pub id: Uuid,
    /// The application's name: lowercase letters, digits and hyphens. Fixed for its life, because
    /// its instances are named after it.
    pub name: String,
    /// The highest revision number stored for the application, published or saved by a deployment;
    /// absent before the first.
    pub latest_revision: Option<i32>,
    /// RFC 3339.
    pub created_at: String,
    /// When the application record last changed (RFC 3339).
    pub updated_at: String,
    /// A free-text description, at most 200 characters; empty when none was given.
    pub description: String,
    /// Key of the icon (a catalog icon such as `nginx`, or a generic one such as `generic-box`).
    pub icon: String,
    /// The Apelora project that owns the application.
    pub project: ProjectRef,
    /// The environment it is deployed into; absent for an application without one.
    pub environment: Option<EnvironmentRef>,
    /// True once archived: it is left out of the default list and cannot be deployed until
    /// restored.
    pub archived: bool,
    /// The state of the design.
    pub design: DesignInfo,
    /// What is running, as observed now.
    pub deployment: DeploymentInfo,
    /// The registered sector it lives in; absent for the home sector.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sector: Option<String>,
    /// What the caller may do now, from their permissions and the application's state.
    pub actions: Actions,
}

/// Applications the caller may see, sorted by name.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ApplicationList {
    /// One entry per application.
    pub items: Vec<ApplicationInfo>,
    /// When Incus was observed for these statuses (RFC 3339), and whether that failed.
    pub observed_at: String,
    /// True when Incus could not be read: every deployed application then reads `unknown`.
    pub stale: bool,
}

#[derive(Deserialize, IntoParams)]
#[serde(rename_all = "camelCase")]
pub struct ListQuery {
    /// Also list archived applications. Default false.
    #[serde(default)]
    pub include_archived: bool,
}

// ---- derived state ----------------------------------------------------------------------------

struct Observation {
    instances: Option<Arc<Inventory>>,
    at: time::OffsetDateTime,
    mode: ProviderMode,
}

async fn observe(state: &AppState) -> Observation {
    observe_in(state, None).await
}

/// The instances of one sector (`None`: the home sector). A sector that cannot be reached, or
/// whose identity the control plane lacks, leaves its applications unknown, not missing.
async fn observe_in(state: &AppState, sector: Option<&str>) -> Observation {
    let provider = match sector {
        None => Ok((*state.provider).clone()),
        Some(_) => super::sectors::provider_for(state, sector).await,
    };
    Observation {
        instances: match &provider {
            Ok(p) => Inventory::read(p)
                .await
                .ok()
                .filter(|i| i.complete)
                .map(Arc::new),
            Err(_) => None,
        },
        at: time::OffsetDateTime::now_utc(),
        mode: provider.map_or(state.provider.mode(), |p| p.mode()),
    }
}

/// The same for a page that only shows it: a reading made for everyone who asks at about the same
/// time (`kept`). Never for a decision about a change.
async fn observe_shown(
    state: &AppState,
    sector: Option<&str>,
    changed: Option<std::time::Duration>,
) -> Observation {
    match state.inventory_shown(sector, changed).await {
        Ok(seen) => Observation {
            at: time::OffsetDateTime::from_unix_timestamp_nanos(seen.at.as_nanosecond())
                .unwrap_or_else(|_| time::OffsetDateTime::now_utc()),
            mode: seen.value.mode,
            instances: Some(seen.value).filter(|i| i.complete),
        },
        Err(_) => Observation {
            instances: None,
            at: time::OffsetDateTime::now_utc(),
            mode: state.provider.mode(),
        },
    }
}

pub(super) fn resource_of(r: &db::ApplicationRow) -> Resource {
    Resource::application(
        r.organization_id,
        r.project_id,
        r.id,
        db::env_kind(&r.environment_kind),
    )
}

pub(super) fn desired_of(rec: &apelora_persistence::DeploymentRecord) -> Vec<DesiredModule> {
    serde_json::from_value(rec.desired.clone()).unwrap_or_default()
}

/// The deployment that belongs to the application's environment (or the only one).
pub(super) fn pick_deployment(
    row: &db::ApplicationRow,
    all: &[apelora_persistence::DeploymentRecord],
) -> Option<apelora_persistence::DeploymentRecord> {
    all.iter()
        .find(|d| row.incus_project.as_deref() == Some(d.project.as_str()))
        .or_else(|| all.first())
        .cloned()
}

fn activity(op: &db::OperationRow) -> Option<Activity> {
    Some(Activity {
        kind: OperationKind::parse(&op.kind)?,
        state: OperationState::parse(&op.state)?,
    })
}

fn design_of(r: &db::ApplicationRow) -> DesignInfo {
    let errors = r.draft_errors.unwrap_or(0);
    let published_current = r.published_revision.is_some()
        && (r.draft_version.is_none() || r.published_from_draft == r.draft_version);
    let status = if published_current {
        DesignStatus::Published
    } else if r.draft_version.is_some() && errors == 0 {
        DesignStatus::Validated
    } else {
        DesignStatus::Draft
    };
    DesignInfo {
        status,
        draft_version: r.draft_version,
        validation_errors: errors,
        published_version: r.published_revision,
        has_unpublished_changes: r.draft_version.is_some() && !published_current,
        updated_at: r.draft_updated_at.map(rfc3339),
    }
}

pub(super) const ARCHIVED: &str = "the application is archived; restore it first";

fn ok() -> ActionState {
    ActionState {
        allowed: true,
        reason: None,
    }
}

fn deny(why: &str) -> ActionState {
    ActionState {
        allowed: false,
        reason: Some(why.to_owned()),
    }
}

fn action_states(
    status: DeploymentStatus,
    running: u32,
    may_operate: bool,
    deployed: bool,
) -> Lifecycle {
    if !may_operate {
        let why = "your roles do not let you operate this application";
        return Lifecycle::all(|| deny(why));
    }
    if !deployed || status == DeploymentStatus::NotDeployed {
        return Lifecycle::all(|| deny("deploy a published version first"));
    }
    match status {
        DeploymentStatus::Starting
        | DeploymentStatus::Stopping
        | DeploymentStatus::Migrating
        | DeploymentStatus::Updating => Lifecycle::all(|| deny("an operation is in progress")),
        DeploymentStatus::Unknown => {
            Lifecycle::all(|| deny("the control plane cannot observe this application right now"))
        }
        // Everything up and healthy: stop it, or move it.
        DeploymentStatus::Running => Lifecycle {
            start: deny("already running"),
            stop: ok(),
            shutdown: ok(),
            restart: deny(
                "running normally; shut it down first, or restart only when it is degraded",
            ),
            migrate: ok(),
        },
        // Some running, something wrong: Restart to recover, or stop; not Start.
        DeploymentStatus::Degraded | DeploymentStatus::Failed if running > 0 => Lifecycle {
            start: deny("some instances are already running; restart to recover"),
            stop: ok(),
            shutdown: ok(),
            restart: ok(),
            migrate: ok(),
        },
        // Nothing running: Start, or move the stopped instances.
        DeploymentStatus::Stopped | DeploymentStatus::Degraded | DeploymentStatus::Failed => {
            Lifecycle {
                start: ok(),
                stop: deny("nothing is running"),
                shutdown: deny("nothing is running"),
                restart: deny("nothing is running"),
                migrate: ok(),
            }
        }
        DeploymentStatus::NotDeployed => {
            Lifecycle::all(|| deny("deploy a published version first"))
        }
    }
}

/// What the database knows about the instances and images of applications, read for all of them
/// at once: the list of applications must not ask for each.
struct Known {
    unhealthy: HashMap<Uuid, HashSet<String>>,
    images: HashMap<Uuid, Vec<ImageCheck>>,
}

impl Known {
    async fn of(db: &mut apelora_persistence::Connection, applications: &[Uuid]) -> Res<Self> {
        let unhealthy = apelora_persistence::unhealthy_instances(&mut **db, applications).await?;
        let mut images: HashMap<Uuid, Vec<ImageCheck>> = HashMap::new();
        for c in apelora_persistence::image_checks::current(&mut **db, Some(applications)).await? {
            images.entry(c.application_id).or_default().push(c);
        }
        Ok(Self { unhealthy, images })
    }
}

fn build_info(
    p: &Principal,
    known: &Known,
    row: db::ApplicationRow,
    obs: &Observation,
    deployments: &[apelora_persistence::DeploymentRecord],
    latest_op: Option<&db::OperationRow>,
    deployed_at: Option<time::OffsetDateTime>,
) -> ApplicationInfo {
    let dep = pick_deployment(&row, deployments);
    let desired = dep.as_ref().map(desired_of).unwrap_or_default();
    let want = replicas_of(&desired);
    let ill = known.unhealthy.get(&row.id);
    let unhealthy = |instance: &str| ill.is_some_and(|i| i.contains(instance));
    let observed: Option<Vec<Observed>> = match (&obs.instances, &dep) {
        (Some(all), Some(d)) => Some(observed_for(
            &row.name,
            &d.project,
            all.of(&row.name),
            &unhealthy,
        )),
        (Some(_), None) => Some(Vec::new()),
        (None, _) => None,
    };
    let act = latest_op.and_then(activity);
    let status = derive_status(&StatusInput {
        desired: &want,
        observed: observed.as_deref(),
        latest_operation: act,
    });
    let running = observed.as_ref().map_or(0, |o| {
        o.iter().filter(|i| i.status == "Running").count() as u32
    });
    let unhealthy_n = observed.as_ref().map_or(0, |o| {
        o.iter()
            .filter(|i| i.status == "Running" && i.unhealthy)
            .count() as u32
    });
    let may_operate = allow(p, "application.operate", &resource_of(&row)).is_ok();
    let lifecycle = if row.archived && may_operate {
        Lifecycle::all(|| deny(ARCHIVED))
    } else {
        action_states(status, running, may_operate, dep.is_some())
    };
    let may = |permission: &'static str| allow(p, permission, &resource_of(&row)).is_ok();
    let actions = Actions {
        design: if may("application.design") {
            ok()
        } else {
            deny("your roles do not let you change this application's design")
        },
        deploy: if !may("application.deploy") {
            deny("your roles do not let you deploy this application")
        } else if row.archived {
            deny(ARCHIVED)
        } else {
            ok()
        },
        secrets: if may("application.secret.manage") {
            ok()
        } else {
            deny("your roles do not let you change this application's secrets")
        },
        archive: if may("application.delete") {
            ok()
        } else {
            deny("your roles do not let you archive this application")
        },
        start: lifecycle.start,
        stop: lifecycle.stop,
        shutdown: lifecycle.shutdown,
        restart: lifecycle.restart,
        migrate: lifecycle.migrate,
    };
    let design = design_of(&row);
    let images = images_of(known.images.get(&row.id), &desired);
    let modules = if desired.is_empty() {
        0
    } else {
        desired.len() as u32
    };
    ApplicationInfo {
        id: row.id,
        name: row.name.clone(),
        latest_revision: row.latest_revision,
        created_at: rfc3339(row.created_at),
        updated_at: rfc3339(row.updated_at),
        description: row.description.clone(),
        icon: row.icon.clone(),
        project: ProjectRef {
            id: row.project_id,
            slug: row.project_slug.clone(),
            name: row.project_name.clone(),
            organization_id: row.organization_id,
            organization_slug: row.organization_slug.clone(),
        },
        environment: row.environment_id.map(|id| EnvironmentRef {
            id,
            slug: row.environment_slug.clone().unwrap_or_default(),
            name: row.environment_name.clone().unwrap_or_default(),
            kind: db::env_kind(&row.environment_kind).unwrap_or(EnvKind::Other),
            incus_project: row.incus_project.clone(),
        }),
        archived: row.archived,
        sector: row.sector.clone(),
        design,
        deployment: DeploymentInfo {
            status,
            observed_at: rfc3339(obs.at),
            stale: obs.instances.is_none(),
            source: obs.mode,
            deployed_version: dep.as_ref().map(|d| d.revision),
            modules,
            replicas: ReplicaSummary {
                desired: want.iter().map(|(_, n)| u32::from(*n)).sum(),
                running,
                healthy: running.saturating_sub(unhealthy_n),
                unhealthy: unhealthy_n,
            },
            images,
            last_activity_at: [
                deployed_at,
                latest_op.map(|o| o.finished_at.unwrap_or(o.created_at)),
            ]
            .into_iter()
            .flatten()
            .max()
            .map(rfc3339),
            operation: latest_op.map(|o| OperationSummary {
                id: o.id,
                kind: OperationKind::parse(&o.kind).unwrap_or(OperationKind::Start),
                state: OperationState::parse(&o.state).unwrap_or(OperationState::Failed),
                created_at: rfc3339(o.created_at),
                error: o.error.clone(),
            }),
        },
        actions,
    }
}

/// The images of one's own that run and what their registries say about them.
fn images_of(checks: Option<&Vec<ImageCheck>>, desired: &[DesiredModule]) -> Vec<ImageStatus> {
    let of = |c: &ImageCheck| {
        let runs = |m: &&DesiredModule| {
            m.spec.source.alias == c.deployed && m.spec.source.server == c.server
        };
        let modules = desired.iter().filter(runs).map(|m| m.module.clone());
        ImageStatus::of(c.clone(), modules.collect())
    };
    checks.into_iter().flatten().map(of).collect()
}

/// A row the caller may view, with the resource it stands for. Unknown or invisible: 404.
pub(super) async fn load(
    state: &AppState,
    p: &Principal,
    name: &str,
) -> Res<(db::ApplicationRow, Resource)> {
    if !is_valid_name(name) {
        return Err(bad_request(format!("invalid application name {name:?}")));
    }
    let pool = store(state)?;
    let missing = || {
        ApiError::new(
            StatusCode::NOT_FOUND,
            "not_found",
            format!("not found: application {name}"),
        )
    };
    let row = db::application_row(pool, name).await?.ok_or_else(missing)?;
    let res = resource_of(&row);
    if allow(p, "application.view", &res).is_err() {
        return Err(missing());
    }
    Ok((row, res))
}

/// How many applications that are not archived have each derived status, for the metrics
/// endpoint. The same derivation as the list (`build_info`), from one inventory read
/// (`instances`; `None` when Incus could not be read, which makes deployed applications
/// `unknown`). No caller filter: the metrics permission is platform-wide and only counts leave.
pub(super) async fn status_counts(
    pool: &apelora_persistence::Pool,
    instances: Option<&[Instance]>,
) -> Res<BTreeMap<String, u64>> {
    let mut counts = BTreeMap::new();
    for (_, status) in db::derived_statuses(pool, instances).await? {
        let label = serde_json::to_value(status)
            .ok()
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_else(|| "unknown".into());
        *counts.entry(label).or_insert(0) += 1;
    }
    Ok(counts)
}

// ---- list and detail --------------------------------------------------------------------------

/// Applications the caller may see, each with design status, derived runtime status, replica
/// health, and the actions they may take now. Needs `application.view`.
#[utoipa::path(get, path = "/api/v1/applications", tag = "applications", operation_id = "applications", params(ListQuery),
    responses((status = 200, body = ApplicationList), (status = 401, body = ErrorBody),
        (status = 403, body = ErrorBody), (status = 503, body = ErrorBody)))]
pub(super) async fn list(
    State(state): State<AppState>,
    Extension(p): Extension<Principal>,
    Query(q): Query<ListQuery>,
) -> Res<Json<ApplicationList>> {
    let filter = filter_for(&p, "application.view");
    if filter.is_empty() {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "forbidden",
            "you may not see applications (application.view)",
        ));
    }
    let pool = store(&state)?;
    // One connection for all of the page's statements, taken once what runs is known: waiting for
    // Incus must not keep a connection from the others.
    let obs = observe_shown(&state, None, None).await;
    let mut conn = apelora_persistence::connection(pool).await?;
    let rows = db::list_application_rows(&mut *conn, &filter, q.include_archived).await?;
    let ids: Vec<Uuid> = rows.iter().map(|r| r.id).collect();
    let ops: BTreeMap<Uuid, db::OperationRow> =
        db::latest_operations_by_application(&mut *conn, &ids)
            .await?
            .into_iter()
            .map(|o| (o.application_id, o))
            .collect();
    let deployed: BTreeMap<Uuid, time::OffsetDateTime> = db::latest_deployed_at(&mut *conn, &ids)
        .await?
        .into_iter()
        .collect();
    let mut deployments: HashMap<Uuid, Vec<apelora_persistence::DeploymentRecord>> = HashMap::new();
    for d in db::deployments_of_all(&mut *conn, &ids).await? {
        deployments.entry(d.application_id).or_default().push(d);
    }
    let known = Known::of(&mut conn, &ids).await?;
    drop(conn);
    // Applications in other sectors (ADR 0018): their records and their sector's instances, each
    // sector read once.
    let mut away: BTreeMap<String, Observation> = BTreeMap::new();
    let mut items = Vec::with_capacity(rows.len());
    for row in rows {
        let mine = deployments.remove(&row.id).unwrap_or_default();
        if let Some(sector) = &row.sector
            && !away.contains_key(sector)
        {
            away.insert(
                sector.clone(),
                observe_shown(&state, Some(sector), None).await,
            );
        }
        let seen = row
            .sector
            .as_ref()
            .and_then(|s| away.get(s))
            .unwrap_or(&obs);
        let (op, at) = (ops.get(&row.id), deployed.get(&row.id).copied());
        items.push(build_info(&p, &known, row, seen, &mine, op, at));
    }
    Ok(Json(ApplicationList {
        items,
        observed_at: rfc3339(obs.at),
        stale: obs.instances.is_none(),
    }))
}

/// One instance of a module, as Incus reports it now.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct InstanceDetail {
    /// The instance's name in Incus.
    pub instance: String,
    /// Incus status, for example `Running` or `Stopped`.
    pub status: String,
    /// The cluster member it runs on.
    pub location: String,
    /// True when it runs but the worker has marked it unhealthy.
    pub unhealthy: bool,
}

/// A module of the deployed version, with the instances it runs as.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ModuleDetail {
    /// The module's id in the design, for example `web-01`.
    pub module: String,
    /// The name it has in the deployed design; its id when it has none.
    pub name: String,
    /// How many instances the design asks for (1 to 9).
    pub replicas: u8,
    /// `stateless` (interchangeable replicas), `singleton` or `stateful`.
    pub availability: Availability,
    /// The instances Incus reports for this module now; empty when Incus could not be read or
    /// nothing runs yet.
    pub instances: Vec<InstanceDetail>,
}

/// A stored revision of the application's design. Published versions can be deployed; other
/// revisions were saved by a deployment.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct VersionInfo {
    /// The revision number, counting up from 1 for each application.
    pub revision: i32,
    /// True for a version released with `POST …/versions`; only those can be deployed by number.
    pub published: bool,
    /// A short name given when it was published; absent when none was given.
    pub label: Option<String>,
    /// The draft version it was published from; absent for a revision a deployment saved.
    pub draft_version: Option<i32>,
    /// Who created it (`user:…`, `service:…` or `token:…`).
    pub created_by: String,
    /// The name of that person or service identity; absent for a token and for one that is gone.
    pub created_by_name: Option<String>,
    /// When it was created (RFC 3339).
    pub created_at: String,
}

/// One application with its modules, versions and recent operations.
#[derive(Serialize, ToSchema)]
pub struct ApplicationDetail {
    /// The application, as the list shows it.
    pub application: ApplicationInfo,
    /// The modules of the deployed version and their instances; empty before the first deployment.
    pub modules: Vec<ModuleDetail>,
    /// The addresses its modules are reached at, with the ports that are open to clients outside
    /// the application.
    pub services: Vec<super::applications::ServiceStatus>,
    /// Every stored revision, newest first.
    pub versions: Vec<VersionInfo>,
    /// The five most recent operations, newest first.
    pub operations: Vec<OperationDto>,
}

fn version_info(v: db::VersionRow) -> VersionInfo {
    VersionInfo {
        revision: v.revision,
        published: v.published,
        label: v.label,
        draft_version: v.draft_version,
        created_by: v.created_by,
        created_by_name: v.created_by_name,
        created_at: rfc3339(v.created_at),
    }
}

/// One application with its modules (desired and observed), versions and recent operations.
/// Needs `application.view`.
#[utoipa::path(get, path = "/api/v1/applications/{name}", tag = "applications", operation_id = "application",
    params(("name" = String, Path, description = "Application name")),
    responses((status = 200, body = ApplicationDetail), (status = 401, body = ErrorBody), (status = 404, body = ErrorBody)))]
pub(super) async fn detail(
    State(state): State<AppState>,
    Extension(p): Extension<Principal>,
    Path(name): Path<String>,
) -> Res<Json<ApplicationDetail>> {
    let (row, _) = load(&state, &p, &name).await?;
    let pool = store(&state)?;
    let changed = apelora_persistence::jobs::since_last_change(pool, &row.name).await?;
    let obs = observe_shown(&state, row.sector.as_deref(), changed).await;
    let mut conn = apelora_persistence::connection(pool).await?;
    let deployments = db::deployments_of(&mut *conn, row.id).await?;
    let ops = db::list_operations(&mut *conn, row.id, 5).await?;
    let deployed_at = db::latest_deployed_at(&mut *conn, &[row.id])
        .await?
        .into_iter()
        .next()
        .map(|(_, t)| t);
    let dep = pick_deployment(&row, &deployments);
    let health = apelora_persistence::application_health(&mut *conn, &row.name).await?;
    let mut names = match &dep {
        Some(d) => db::module_names(&mut *conn, row.id, d.revision).await?,
        None => Default::default(),
    };
    let modules = match (&dep, &obs.instances) {
        (Some(d), instances) => desired_of(d)
            .into_iter()
            .map(|a| ModuleDetail {
                instances: instances
                    .iter()
                    .flat_map(|i| i.of(&row.name))
                    .filter(|i| {
                        i.managed
                            && i.project == d.project
                            && i.owner
                                .as_ref()
                                .is_some_and(|o| o.application == row.name && o.module == a.module)
                    })
                    .map(|i| InstanceDetail {
                        instance: i.name.clone(),
                        status: i.status.clone(),
                        location: i.location.clone(),
                        unhealthy: i.status == "Running"
                            && health
                                .iter()
                                .any(|h| h.instance == i.name && h.health == "unhealthy"),
                    })
                    .collect(),
                name: names.remove(&a.module).unwrap_or_else(|| a.module.clone()),
                module: a.module,
                replicas: a.replicas,
                availability: a.availability,
            })
            .collect(),
        (None, _) => Vec::new(),
    };
    let info = build_info(
        &p,
        &Known::of(&mut conn, &[row.id]).await?,
        row.clone(),
        &obs,
        &deployments,
        ops.first(),
        deployed_at,
    );
    Ok(Json(ApplicationDetail {
        application: info,
        modules,
        services: super::applications::services_of(&mut *conn, &row.name)
            .await?
            .into_iter()
            .filter(|s| dep.as_ref().is_some_and(|d| d.project == s.project))
            .collect(),
        versions: db::list_versions(&mut *conn, row.id)
            .await?
            .into_iter()
            .map(version_info)
            .collect(),
        operations: ops.into_iter().map(operation_dto).collect(),
    }))
}

// ---- create and describe ----------------------------------------------------------------------

/// A new application.
#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CreateApplication {
    /// Lowercase letters, digits and hyphens, starting with a letter; at most 40 characters. Fixed
    /// for the life of the application (instances are named after it).
    pub name: String,
    /// The environment (and so the project) the application lives in.
    pub environment_id: Uuid,
    /// A free-text description, at most 200 characters.
    #[serde(default)]
    pub description: String,
    /// Icon key; `box` when omitted.
    pub icon: Option<String>,
    /// The first draft (a Studio document), if any.
    #[schema(value_type = Option<Object>)]
    pub document: Option<Value>,
}

fn valid_icon(s: &str) -> bool {
    (1..=40).contains(&s.len())
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// Creates an application in an environment, optionally with its first draft. Needs
/// `application.create` on the environment's project.
#[utoipa::path(post, path = "/api/v1/applications", tag = "applications", operation_id = "create_application", request_body = CreateApplication,
    responses((status = 201, body = ApplicationInfo), (status = 400, body = ErrorBody), (status = 403, body = ErrorBody), (status = 409, body = ErrorBody)))]
pub(super) async fn create(
    State(state): State<AppState>,
    Extension(p): Extension<Principal>,
    body: Result<Json<CreateApplication>, JsonRejection>,
) -> Res<(StatusCode, Json<ApplicationInfo>)> {
    let Json(req) = body.map_err(|e| bad_request(e.body_text()))?;
    if !is_valid_name(&req.name) || req.name.len() > MAX_NAME {
        return Err(bad_request(format!(
            "an application name is 1–{MAX_NAME} lowercase letters, digits and hyphens, starting with a letter"
        )));
    }
    if req.description.chars().count() > 200 {
        return Err(bad_request("a description is at most 200 characters"));
    }
    let icon = req.icon.as_deref().unwrap_or("box");
    if !valid_icon(icon) {
        return Err(bad_request("an icon is a key such as nginx or generic-box"));
    }
    let pool = store(&state)?;
    // An unknown environment looks the same as one the caller may not use.
    let Some((env, org)) =
        apelora_persistence::identity::environment_by_id(pool, req.environment_id).await?
    else {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "forbidden",
            "you may not create applications there (application.create)",
        ));
    };
    let (project, kind) = (env.project_id, EnvKind::parse(&env.kind));
    let res = Resource {
        organization: Some(org),
        project: Some(project),
        environment: kind,
        ..Resource::default()
    };
    allow(&p, "application.create", &res)?;
    if let Some(doc) = &req.document
        && serde_json::to_vec(doc).map_or(0, |b| b.len()) > document::MAX_BYTES
    {
        return Err(bad_request("the document is larger than 2 MB"));
    }
    let mut tx = begin(pool).await?;
    let app = db::create_application_full(
        &mut *tx,
        &req.name,
        project,
        Some(env.id),
        req.description.trim(),
        icon,
        &p.actor_ref(),
    )
    .await?;
    if let Some(doc) = &req.document {
        let errors = json!(document::validate(doc));
        db::put_draft_in(&mut tx, app.id, doc, None, &errors, &p.actor_ref())
            .await?
            .map_err(|_| {
                ApiError::new(
                    StatusCode::CONFLICT,
                    "draft_conflict",
                    "the draft changed while it was created",
                )
            })?;
    }
    let scoped = Resource {
        application: Some(app.id),
        ..res
    };
    audit_scoped(
        &mut tx,
        &p,
        "application.create",
        &app.name,
        "success",
        Some(&scoped),
        &json!({ "environment": env.slug, "icon": icon }),
    )
    .await?;
    commit(tx).await?;
    let row = db::application_row(pool, &app.name)
        .await?
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "not_found", "not found"))?;
    let obs = observe(&state).await;
    let known = Known::of(&mut apelora_persistence::connection(pool).await?, &[row.id]).await?;
    Ok((
        StatusCode::CREATED,
        Json(build_info(&p, &known, row, &obs, &[], None, None)),
    ))
}

/// Changes to an application's description or icon. Omitted fields are left as they are.
#[derive(Deserialize, ToSchema)]
pub struct UpdateApplication {
    /// A new description, at most 200 characters.
    pub description: Option<String>,
    /// A new icon key: 1 to 40 lowercase letters, digits and hyphens.
    pub icon: Option<String>,
}

/// Changes an application's description or icon (its name cannot change). Needs `application.design`.
#[utoipa::path(patch, path = "/api/v1/applications/{name}", tag = "applications", operation_id = "update_application", request_body = UpdateApplication,
    params(("name" = String, Path, description = "Application name")),
    responses((status = 200, body = ApplicationInfo), (status = 400, body = ErrorBody), (status = 403, body = ErrorBody), (status = 404, body = ErrorBody)))]
pub(super) async fn update(
    State(state): State<AppState>,
    Extension(p): Extension<Principal>,
    Path(name): Path<String>,
    body: Result<Json<UpdateApplication>, JsonRejection>,
) -> Res<Json<ApplicationInfo>> {
    let (row, res) = load(&state, &p, &name).await?;
    allow(&p, "application.design", &res)?;
    let Json(req) = body.map_err(|e| bad_request(e.body_text()))?;
    if req
        .description
        .as_ref()
        .is_some_and(|d| d.chars().count() > 200)
    {
        return Err(bad_request("a description is at most 200 characters"));
    }
    if req.icon.as_deref().is_some_and(|i| !valid_icon(i)) {
        return Err(bad_request("an icon is a key such as nginx or generic-box"));
    }
    let pool = store(&state)?;
    let mut tx = begin(pool).await?;
    db::update_application_meta(
        &mut *tx,
        row.id,
        req.description.as_deref().map(str::trim),
        req.icon.as_deref(),
    )
    .await?;
    audit_scoped(
        &mut tx,
        &p,
        "application.update",
        &name,
        "success",
        Some(&res),
        &json!({ "icon": req.icon, "descriptionChanged": req.description.is_some() }),
    )
    .await?;
    commit(tx).await?;
    let fresh = db::application_row(pool, &name)
        .await?
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "not_found", "not found"))?;
    let obs = observe(&state).await;
    let deployments = db::deployments_of(pool, fresh.id).await?;
    let op = db::list_operations(pool, fresh.id, 1).await?;
    let known = Known::of(
        &mut apelora_persistence::connection(pool).await?,
        &[fresh.id],
    )
    .await?;
    Ok(Json(build_info(
        &p,
        &known,
        fresh,
        &obs,
        &deployments,
        op.first(),
        None,
    )))
}

// ---- drafts and versions ----------------------------------------------------------------------

/// The application's working document, saved as a numbered draft version.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DraftDto {
    /// The draft's version number. Send it back as `baseVersion` with the next save.
    pub version: i32,
    /// A Studio document (the application assembly format the Studio imports and exports).
    #[schema(value_type = Object)]
    pub document: Value,
    /// What the server's checks found wrong with the document, in sentences; empty when it is
    /// valid. A draft with errors cannot be published.
    pub validation_errors: Vec<String>,
    /// Who saved it (`user:…`, `service:…` or `token:…`).
    pub updated_by: String,
    /// When it was saved (RFC 3339).
    pub updated_at: String,
}

fn draft_dto(d: db::DraftRow) -> DraftDto {
    let errors = d
        .validation_errors
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    DraftDto {
        version: d.version,
        document: d.document,
        validation_errors: errors,
        updated_by: d.updated_by,
        updated_at: rfc3339(d.updated_at),
    }
}

/// The application's working document. 404 when it has none yet. Needs `application.view`.
#[utoipa::path(get, path = "/api/v1/applications/{name}/draft", tag = "applications", operation_id = "application_draft",
    params(("name" = String, Path, description = "Application name")),
    responses((status = 200, body = DraftDto), (status = 404, body = ErrorBody)))]
pub(super) async fn get_draft(
    State(state): State<AppState>,
    Extension(p): Extension<Principal>,
    Path(name): Path<String>,
) -> Res<Json<DraftDto>> {
    let (row, _) = load(&state, &p, &name).await?;
    let d = db::get_draft(store(&state)?, row.id)
        .await?
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::NOT_FOUND,
                "no_draft",
                format!("{name} has no draft yet"),
            )
        })?;
    Ok(Json(draft_dto(d)))
}

/// A new draft of the application's design. The document is at most 2 MB.
#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SaveDraft {
    /// A Studio document (the application assembly format the Studio imports and exports).
    #[schema(value_type = Object)]
    pub document: Value,
    /// The draft version this edit started from; omit only for the first save.
    pub base_version: Option<i32>,
}

/// Saves the draft as the next version. Refused with 409 `draft_conflict` (and the current
/// version) when someone saved since `baseVersion`; nothing is overwritten. Needs `application.design`.
#[utoipa::path(put, path = "/api/v1/applications/{name}/draft", tag = "applications", operation_id = "save_application_draft", request_body = SaveDraft,
    params(("name" = String, Path, description = "Application name")),
    responses((status = 200, body = DraftDto), (status = 400, body = ErrorBody), (status = 403, body = ErrorBody), (status = 409, body = ErrorBody)))]
pub(super) async fn put_draft(
    State(state): State<AppState>,
    Extension(p): Extension<Principal>,
    Path(name): Path<String>,
    body: Result<Json<SaveDraft>, JsonRejection>,
) -> Res<Response> {
    let (row, res) = load(&state, &p, &name).await?;
    allow(&p, "application.design", &res)?;
    let Json(req) = body.map_err(|e| bad_request(e.body_text()))?;
    if serde_json::to_vec(&req.document).map_or(usize::MAX, |b| b.len()) > document::MAX_BYTES {
        return Err(bad_request("the document is larger than 2 MB"));
    }
    let errors = json!(document::validate(&req.document));
    let pool = store(&state)?;
    let mut tx = begin(pool).await?;
    match db::put_draft_in(
        &mut tx,
        row.id,
        &req.document,
        req.base_version,
        &errors,
        &p.actor_ref(),
    )
    .await?
    {
        Ok(d) => {
            audit_scoped(
                &mut tx,
                &p,
                "application.draft.save",
                &name,
                "success",
                Some(&res),
                &json!({ "version": d.version, "errors": errors.as_array().map_or(0, Vec::len) }),
            )
            .await?;
            commit(tx).await?;
            Ok(Json(draft_dto(d)).into_response())
        }
        Err(current) => {
            let message = format!(
                "someone saved version {current} since you started from {}; nothing was overwritten",
                req.base_version
                    .map_or("the beginning".to_owned(), |v| v.to_string())
            );
            let mut res = (
                StatusCode::CONFLICT,
                Json(super::ErrorBody {
                    error: super::ErrorDetail {
                        code: "draft_conflict".into(),
                        message: message.clone(),
                    },
                    current_version: Some(current),
                }),
            )
                .into_response();
            // Like ApiError's: the request log and the tests' document check read the code here.
            res.extensions_mut().insert(super::requests::ErrorCode {
                code: "draft_conflict",
                message,
                detail: None,
            });
            Ok(res)
        }
    }
}

/// Publishes the current draft as the next version. The body may be empty (`{}`).
#[derive(Deserialize, ToSchema)]
pub struct PublishRequest {
    /// A short name for the version, e.g. `after load test`.
    pub label: Option<String>,
}

/// Releases the current draft as the next immutable published version. Refused while the draft
/// is invalid or when this draft version is already published. Needs `application.design`.
#[utoipa::path(post, path = "/api/v1/applications/{name}/versions", tag = "applications", operation_id = "publish_application", request_body = PublishRequest,
    params(("name" = String, Path, description = "Application name")),
    responses((status = 201, body = VersionInfo), (status = 403, body = ErrorBody), (status = 404, body = ErrorBody), (status = 409, body = ErrorBody), (status = 422, body = ErrorBody)))]
pub(super) async fn publish(
    State(state): State<AppState>,
    Extension(p): Extension<Principal>,
    Path(name): Path<String>,
    body: Result<Json<PublishRequest>, JsonRejection>,
) -> Res<(StatusCode, Json<VersionInfo>)> {
    let (row, res) = load(&state, &p, &name).await?;
    allow(&p, "application.design", &res)?;
    let Json(req) = body.map_err(|e| bad_request(e.body_text()))?;
    if req.label.as_ref().is_some_and(|l| l.chars().count() > 80) {
        return Err(bad_request("a label is at most 80 characters"));
    }
    let pool = store(&state)?;
    let mut tx = begin(pool).await?;
    match db::publish_draft_in(
        &mut tx,
        row.id,
        req.label
            .as_deref()
            .map(str::trim)
            .filter(|l| !l.is_empty()),
        &p.actor_ref(),
    )
    .await?
    {
        Ok(v) => {
            audit_scoped(
                &mut tx,
                &p,
                "application.version.publish",
                &name,
                "success",
                Some(&res),
                &json!({ "revision": v.revision, "draftVersion": v.draft_version }),
            )
            .await?;
            commit(tx).await?;
            Ok((StatusCode::CREATED, Json(version_info(v))))
        }
        Err(db::PublishRefusal::NoDraft) => Err(ApiError::new(
            StatusCode::NOT_FOUND,
            "no_draft",
            "there is no draft to publish",
        )),
        Err(db::PublishRefusal::AlreadyPublished(r)) => Err(ApiError::new(
            StatusCode::CONFLICT,
            "already_published",
            format!("this draft is already published as version {r}; change it to publish again"),
        )),
        Err(db::PublishRefusal::Invalid(errors)) => Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "draft_invalid",
            format!(
                "the draft has problems: {}",
                errors
                    .as_array()
                    .map(|a| a
                        .iter()
                        .filter_map(Value::as_str)
                        .take(5)
                        .collect::<Vec<_>>()
                        .join("; "))
                    .unwrap_or_default()
            ),
        )),
    }
}

/// The application's stored revisions.
#[derive(Serialize, ToSchema)]
pub struct VersionList {
    /// Newest first.
    pub items: Vec<VersionInfo>,
}

/// Versions of the application, newest first. Needs `application.view`.
#[utoipa::path(get, path = "/api/v1/applications/{name}/versions", tag = "applications", operation_id = "application_versions",
    params(("name" = String, Path, description = "Application name")),
    responses((status = 200, body = VersionList), (status = 404, body = ErrorBody)))]
pub(super) async fn versions(
    State(state): State<AppState>,
    Extension(p): Extension<Principal>,
    Path(name): Path<String>,
) -> Res<Json<VersionList>> {
    let (row, _) = load(&state, &p, &name).await?;
    Ok(Json(VersionList {
        items: db::list_versions(store(&state)?, row.id)
            .await?
            .into_iter()
            .map(version_info)
            .collect(),
    }))
}

/// The design stored with one revision.
#[derive(Serialize, ToSchema)]
pub struct VersionDocument {
    /// A Studio document (the application assembly format the Studio imports and exports).
    #[schema(value_type = Object)]
    pub document: Value,
    /// True when the revision is a published version.
    pub published: bool,
}

/// The document of one version. Needs `application.view`.
#[utoipa::path(get, path = "/api/v1/applications/{name}/versions/{revision}", tag = "applications", operation_id = "application_version",
    params(("name" = String, Path, description = "Application name"), ("revision" = i32, Path, description = "Version number")),
    responses((status = 200, body = VersionDocument), (status = 404, body = ErrorBody)))]
pub(super) async fn version(
    State(state): State<AppState>,
    Extension(p): Extension<Principal>,
    Path((name, revision)): Path<(String, i32)>,
) -> Res<Json<VersionDocument>> {
    let (row, _) = load(&state, &p, &name).await?;
    let (document, published) = db::version_document(store(&state)?, row.id, revision)
        .await?
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::NOT_FOUND,
                "not_found",
                format!("not found: version {revision}"),
            )
        })?;
    Ok(Json(VersionDocument {
        document,
        published,
    }))
}

/// Archives an application that is not running; it leaves the default list and keeps its data.
/// Needs `application.delete`.
#[utoipa::path(post, path = "/api/v1/applications/{name}/archive", tag = "applications", operation_id = "archive_application",
    params(("name" = String, Path, description = "Application name")),
    responses((status = 204), (status = 403, body = ErrorBody), (status = 404, body = ErrorBody), (status = 409, body = ErrorBody)))]
pub(super) async fn archive(
    State(state): State<AppState>,
    Extension(p): Extension<Principal>,
    Path(name): Path<String>,
) -> Res<StatusCode> {
    set_archived(&state, &p, &name, true).await
}

/// Brings an archived application back. Needs `application.delete`.
#[utoipa::path(post, path = "/api/v1/applications/{name}/restore", tag = "applications", operation_id = "restore_application",
    params(("name" = String, Path, description = "Application name")),
    responses((status = 204), (status = 403, body = ErrorBody), (status = 404, body = ErrorBody)))]
pub(super) async fn restore(
    State(state): State<AppState>,
    Extension(p): Extension<Principal>,
    Path(name): Path<String>,
) -> Res<StatusCode> {
    set_archived(&state, &p, &name, false).await
}

async fn set_archived(
    state: &AppState,
    p: &Principal,
    name: &str,
    archived: bool,
) -> Res<StatusCode> {
    let (row, res) = load(state, p, name).await?;
    allow(p, "application.delete", &res)?;
    let pool = store(state)?;
    if archived {
        let obs = observe(state).await;
        let deployments = db::deployments_of(pool, row.id).await?;
        let info = build_info(
            p,
            &Known::of(&mut apelora_persistence::connection(pool).await?, &[row.id]).await?,
            row.clone(),
            &obs,
            &deployments,
            None,
            None,
        );
        if !matches!(
            info.deployment.status,
            DeploymentStatus::NotDeployed | DeploymentStatus::Stopped
        ) {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "still_running",
                "stop the application before archiving it",
            ));
        }
    }
    let mut tx = begin(pool).await?;
    db::set_archived(&mut *tx, row.id, archived).await?;
    audit_scoped(
        &mut tx,
        p,
        if archived {
            "application.archive"
        } else {
            "application.restore"
        },
        name,
        "success",
        Some(&res),
        &json!({}),
    )
    .await?;
    commit(tx).await?;
    Ok(StatusCode::NO_CONTENT)
}

// ---- operations -------------------------------------------------------------------------------

/// What an operation does to one instance.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct StepDto {
    /// The instance's name in Incus.
    pub instance: String,
    /// The module it belongs to.
    pub module: String,
    /// `pending`, `running`, `succeeded`, `failed` or `skipped`.
    pub state: String,
    /// Why the step failed; absent unless it failed.
    pub error: Option<String>,
}

/// One phase of an operation: steps that run together once the phase before has finished.
#[derive(Serialize, ToSchema)]
pub struct PhaseDto {
    /// `start` or `stop`.
    pub action: String,
    /// `pending`, `running`, `succeeded`, `failed` or `skipped`.
    pub state: String,
    /// One step per instance in this phase.
    pub steps: Vec<StepDto>,
}

/// An application operation: what was asked, by whom, and the progress of each phase and instance.
/// Phases run in order (providers before the modules that depend on them when starting, the reverse
/// when stopping).
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct OperationDto {
    /// The operation's id.
    pub id: Uuid,
    /// What was asked: `start`, `stop`, `shutdown`, `restart`, `migrate` or `update` (a rolling
    /// update a deployment started).
    pub kind: OperationKind,
    /// `pending` and `running` while it is under way; `succeeded`, `failed` or `cancelled` when it
    /// is over.
    pub state: OperationState,
    /// Who asked for it (`user:…`, `service:…` or `token:…`).
    pub requested_by: String,
    /// The name of that person or service identity; absent for a token and for one that is gone.
    pub requested_by_name: Option<String>,
    /// When it was requested (RFC 3339).
    pub created_at: String,
    /// When the worker started it (RFC 3339); absent while it waits.
    pub started_at: Option<String>,
    /// When it reached its final state (RFC 3339); absent until then.
    pub finished_at: Option<String>,
    /// Why it failed; absent unless it failed.
    pub error: Option<String>,
    /// The phases in the order they run.
    pub phases: Vec<PhaseDto>,
    /// Steps that have succeeded, over all phases.
    pub steps_done: u32,
    /// Steps in all phases.
    pub steps_total: u32,
}

fn operation_dto(o: db::OperationRow) -> OperationDto {
    let phases: Vec<PhaseDto> = o
        .phases
        .as_array()
        .map(|a| {
            a.iter()
                .map(|ph| PhaseDto {
                    action: ph["action"].as_str().unwrap_or("").to_owned(),
                    state: ph["state"].as_str().unwrap_or("").to_owned(),
                    steps: ph["steps"]
                        .as_array()
                        .map(|s| {
                            s.iter()
                                .map(|st| StepDto {
                                    instance: st["name"].as_str().unwrap_or("").to_owned(),
                                    // Operations recorded before the rename name the step's `appliance`.
                                    module: st["module"]
                                        .as_str()
                                        .or_else(|| st["appliance"].as_str())
                                        .unwrap_or("")
                                        .to_owned(),
                                    state: st["state"].as_str().unwrap_or("").to_owned(),
                                    error: st["error"].as_str().map(str::to_owned),
                                })
                                .collect()
                        })
                        .unwrap_or_default(),
                })
                .collect()
        })
        .unwrap_or_default();
    let steps_total = phases.iter().map(|p| p.steps.len() as u32).sum();
    let steps_done = phases
        .iter()
        .flat_map(|p| &p.steps)
        .filter(|s| s.state == "succeeded")
        .count() as u32;
    OperationDto {
        id: o.id,
        kind: OperationKind::parse(&o.kind).unwrap_or(OperationKind::Start),
        state: OperationState::parse(&o.state).unwrap_or(OperationState::Failed),
        requested_by: o.requested_by,
        requested_by_name: o.requested_by_name,
        created_at: rfc3339(o.created_at),
        started_at: o.started_at.map(rfc3339),
        finished_at: o.finished_at.map(rfc3339),
        error: o.error,
        phases,
        steps_done,
        steps_total,
    }
}

/// A lifecycle action for the whole application.
#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct OperateRequest {
    /// `start`, `shutdown` (graceful), `stop` (immediate power-off), `restart` or `migrate`.
    /// `update` is started by a deployment and cannot be asked for here.
    pub action: OperationKind,
    /// Required to stop or restart an application that has single-instance or stateful
    /// modules: it acknowledges that their clients lose service meanwhile.
    #[serde(default)]
    pub confirm_disruption: bool,
    /// The server to move the application to. Needed for `migrate`, ignored otherwise.
    #[serde(default)]
    pub target: Option<String>,
}

/// The operation the request created or, for a repeated `Idempotency-Key`, the one it created the
/// first time. Follow it with `GET /api/v1/applications/{name}/operations/{id}`.
#[derive(Serialize, ToSchema)]
pub struct OperationAccepted {
    /// The operation as it stands now.
    pub operation: OperationDto,
    /// False when the same `Idempotency-Key` had already created it.
    pub created: bool,
}

/// Starts, shuts down (graceful), stops (immediate), restarts or migrates the application's
/// instances, in dependency order where that matters, as an asynchronous operation. Succeeds
/// only when Incus confirms each instance's state (and, for a migration, its new server). Needs
/// `application.operate` on the application. It only touches instances this application owns;
/// networks, volumes, data and other applications are left alone.
#[utoipa::path(post, path = "/api/v1/applications/{name}/operations", tag = "applications", operation_id = "operate_application", request_body = OperateRequest,
    params(("name" = String, Path, description = "Application name"),
        ("Idempotency-Key" = Option<String>, Header, description = "Makes the request safe to repeat")),
    responses((status = 202, body = OperationAccepted), (status = 400, body = ErrorBody), (status = 403, body = ErrorBody),
        (status = 404, body = ErrorBody), (status = 409, body = ErrorBody), (status = 503, body = ErrorBody)))]
pub(super) async fn operate(
    State(state): State<AppState>,
    Extension(p): Extension<Principal>,
    Path(name): Path<String>,
    headers: HeaderMap,
    body: Result<Json<OperateRequest>, JsonRejection>,
) -> Res<(StatusCode, Json<OperationAccepted>)> {
    let (row, res) = load(&state, &p, &name).await?;
    allow(&p, "application.operate", &res)?;
    let Json(req) = body.map_err(|e| bad_request(e.body_text()))?;
    if req.action == OperationKind::Update {
        return Err(bad_request(
            "an update is started by deploying a version whose image or settings changed",
        ));
    }
    let pool = store(&state)?;
    let conflict = |code: &'static str, msg: String| ApiError::new(StatusCode::CONFLICT, code, msg);

    let deployments = db::deployments_of(pool, row.id).await?;
    let Some(dep) = pick_deployment(&row, &deployments) else {
        return Err(conflict(
            "not_deployed",
            "this application has no deployed version; deploy a published version first".into(),
        ));
    };
    if let Some(active) = db::list_operations(pool, row.id, 1)
        .await?
        .first()
        .filter(|o| OperationState::parse(&o.state).is_some_and(OperationState::is_active))
    {
        return Err(conflict(
            "operation_in_progress",
            format!("a {} operation is still in progress", active.kind),
        ));
    }
    if let Some(sector) = &row.sector
        && req.action == OperationKind::Migrate
    {
        return Err(away_unsupported(sector));
    }
    // Never act on a guess: if Incus cannot be read, refuse. An application in another sector is
    // read there (ADR 0018); its jobs go there too.
    let provider = super::sectors::provider_for(&state, row.sector.as_deref()).await?;
    let Ok(all) = provider.instances().await else {
        return Err(ApiError::new(
            StatusCode::BAD_GATEWAY,
            "incus_unreachable",
            format!(
                "the control plane cannot reach {}, so it cannot check the application's state; nothing was changed",
                row.sector
                    .as_deref()
                    .map_or_else(|| "Incus".to_owned(), |s| format!("sector {s}"))
            ),
        ));
    };
    let desired = desired_of(&dep);
    let mine: Vec<&Instance> = all
        .iter()
        .filter(|i| {
            i.managed
                && i.project == dep.project
                && i.owner.as_ref().is_some_and(|o| o.application == name)
        })
        .collect();
    if let Some(bad) = mine.iter().find(|i| i.unreachable) {
        return Err(conflict(
            "member_unreachable",
            format!(
                "{} is on a cluster member that cannot be reached; nothing was changed",
                bad.name
            ),
        ));
    }
    let running = mine.iter().filter(|i| i.status == "Running").count();
    match req.action {
        OperationKind::Start if mine.is_empty() => {
            return Err(conflict(
                "nothing_deployed",
                "none of the application's instances exist in Incus; deploy it again".into(),
            ));
        }
        OperationKind::Start if running == mine.len() => {
            return Err(conflict(
                "already_running",
                "every instance is already running".into(),
            ));
        }
        OperationKind::Stop | OperationKind::Shutdown | OperationKind::Restart if running == 0 => {
            return Err(conflict("already_stopped", "nothing is running".into()));
        }
        OperationKind::Migrate if mine.is_empty() => {
            return Err(conflict(
                "nothing_deployed",
                "none of the application's instances exist in Incus; deploy it again".into(),
            ));
        }
        _ => {}
    }

    // The same rules the interface shows: an action that is greyed out is refused here too.
    let observed_now = Observation {
        instances: Some(Arc::new(Inventory::new(all.clone(), true, provider.mode()))),
        at: time::OffsetDateTime::now_utc(),
        mode: provider.mode(),
    };
    let ops_now = db::list_operations(pool, row.id, 1).await?;
    let info = build_info(
        &p,
        &Known::of(&mut apelora_persistence::connection(pool).await?, &[row.id]).await?,
        row.clone(),
        &observed_now,
        &deployments,
        ops_now.first(),
        None,
    );
    let verdict = match req.action {
        OperationKind::Start => &info.actions.start,
        OperationKind::Stop => &info.actions.stop,
        OperationKind::Shutdown => &info.actions.shutdown,
        OperationKind::Restart => &info.actions.restart,
        OperationKind::Migrate => &info.actions.migrate,
        OperationKind::Update => unreachable!("refused above"),
    };
    if !verdict.allowed {
        return Err(conflict(
            "action_not_available",
            format!(
                "{} is not available now: {}",
                req.action.as_str(),
                verdict.reason.clone().unwrap_or_default()
            ),
        ));
    }

    // Stopping interrupts clients of single-instance and stateful modules: ask for confirmation.
    if matches!(
        req.action,
        OperationKind::Stop | OperationKind::Shutdown | OperationKind::Restart
    ) && !req.confirm_disruption
    {
        let at_risk: Vec<(String, Availability)> = needs_confirmation(&desired)
            .into_iter()
            .filter(|(a, _)| {
                mine.iter().any(|i| {
                    i.status == "Running" && i.owner.as_ref().is_some_and(|o| &o.module == a)
                })
            })
            .collect();
        if !at_risk.is_empty() {
            let names = at_risk
                .iter()
                .map(|(a, k)| {
                    format!(
                        "{a} ({})",
                        match k {
                            Availability::Stateful => "stateful",
                            _ => "single instance",
                        }
                    )
                })
                .collect::<Vec<_>>()
                .join(", ");
            // Read by people in the Studio and Console as well as by API callers: it says what
            // happens; the code (`confirmation_required`) is what callers act on.
            let doing = match req.action {
                OperationKind::Start => "Starting",
                OperationKind::Stop => "Stopping",
                OperationKind::Shutdown => "Shutting down",
                OperationKind::Restart => "Restarting",
                OperationKind::Migrate => "Migrating",
                OperationKind::Update => "Updating",
            };
            return Err(conflict(
                "confirmation_required",
                format!("{doing} {name} interrupts service for clients of {names}. Data is kept."),
            ));
        }
    }

    // A migration is planned instance by instance with the same rules as moving one instance.
    let migration = if req.action == OperationKind::Migrate {
        ensure_project_allowed(&state, &dep.project).await?;
        let target = req
            .target
            .as_deref()
            .ok_or_else(|| bad_request("name the server to move the application to (target)"))?;
        let items = migration_items(&state, &dep.project, &name, &mine, target).await?;
        if let Some(why) = items.blockers() {
            return Err(conflict(
                "migration_blocked",
                format!("nothing was moved: {why}"),
            ));
        }
        if items.moving().next().is_none() {
            return Err(conflict(
                "nothing_to_do",
                format!("every instance already runs on {target}"),
            ));
        }
        let stopping = items.stopping();
        if !stopping.is_empty() && !req.confirm_disruption {
            return Err(conflict(
                "confirmation_required",
                format!(
                    "Migrating {name} stops {} while they move, so their clients lose service. Data is kept.",
                    stopping.join(", ")
                ),
            ));
        }
        Some(items)
    } else {
        None
    };

    // Phases: dependency order from the recorded connections.
    // Unreadable connections leave every module in one phase: noticeable, so logged.
    let connections: Vec<apelora_domain::network::Connection> = dep
        .connections
        .clone()
        .and_then(|c| {
            serde_json::from_value(c)
                .map_err(|e| tracing::warn!(application = %name, error = %e, "operation: the deployment's connections are unreadable; phases ignore dependency order"))
                .ok()
        })
        .unwrap_or_default();
    let modules: Vec<String> = desired.iter().map(|d| d.module.clone()).collect();
    let phase = |action: &str,
                 order: Vec<Vec<String>>,
                 wanted: &dyn Fn(&Instance) -> bool|
     -> Vec<Value> {
        order
            .into_iter()
            .filter_map(|layer| {
                let steps: Vec<Value> = layer
                    .iter()
                    .flat_map(|a| mine.iter().filter(move |i| i.owner.as_ref().is_some_and(|o| &o.module == a) && wanted(i)))
                    .map(|i| json!({ "project": i.project, "name": i.name, "module": i.owner.as_ref().map(|o| o.module.clone()).unwrap_or_default(), "state": "pending" }))
                    .collect();
                (!steps.is_empty()).then(|| json!({ "action": action, "state": "pending", "steps": steps }))
            })
            .collect()
    };
    let up = |i: &Instance| i.status == "Running";
    let down = |i: &Instance| i.status != "Running";
    let phases: Vec<Value> = match req.action {
        OperationKind::Start => phase("start", layers(&modules, &connections, true), &down),
        // Graceful: what `stop` did before ADR 0015; the worker reads the phase `stop` that way.
        OperationKind::Shutdown => phase("stop", layers(&modules, &connections, false), &up),
        OperationKind::Stop => phase("poweroff", layers(&modules, &connections, false), &up),
        OperationKind::Migrate => migration
            .as_ref()
            .map(|m| vec![json!({ "action": "migrate", "state": "pending", "steps": m.steps() })])
            .unwrap_or_default(),
        OperationKind::Update => unreachable!("refused above"),
        OperationKind::Restart => {
            let mut v = phase("stop", layers(&modules, &connections, false), &up);
            // Everything that was running comes back, providers first.
            let was_running: Vec<String> = mine
                .iter()
                .filter(|i| up(i))
                .map(|i| i.name.clone())
                .collect();
            v.extend(phase(
                "start",
                layers(&modules, &connections, true),
                &|i: &Instance| was_running.contains(&i.name),
            ));
            v
        }
    };
    if phases.is_empty() {
        return Err(conflict(
            "nothing_to_do",
            "no instance needs to change".into(),
        ));
    }
    let key = super::deploy::idempotency_key(&headers, &p)?.map(|k| format!("{k}:{name}:operate"));
    let request = super::requests::current();
    let mut tx = begin(pool).await?;
    let (op, created) = db::create_operation_in(
        &mut tx,
        &db::NewOperation {
            application_id: row.id,
            project: &dep.project,
            kind: req.action.as_str(),
            phases: &json!(phases),
            requested_by: &p.actor_ref(),
            confirmed: req.confirm_disruption,
            key: key.as_deref(),
            request_id: request.as_deref(),
        },
    )
    .await
    .map_err(|e| match e {
        apelora_persistence::StoreError::Conflict(m) => {
            ApiError::new(StatusCode::CONFLICT, "operation_in_progress", m)
        }
        other => other.into(),
    })?;
    if created {
        audit_scoped(&mut tx, &p, &format!("application.{}.requested", req.action.as_str()), &name, "success", Some(&res), &json!({ "operation": op.id, "confirmedDisruption": req.confirm_disruption, "instances": phases.iter().map(|p| p["steps"].as_array().map_or(0, Vec::len)).sum::<usize>() })).await?;
    }
    commit(tx).await?;
    Ok((
        StatusCode::ACCEPTED,
        Json(OperationAccepted {
            operation: operation_dto(op),
            created,
        }),
    ))
}

// ---- migration ----------------------------------------------------------------------------------

/// One instance of an application in a migration: its own move plan, and the `instance.move`
/// request recorded for it when it has to move.
struct MigrationItem {
    module: String,
    plan: MovePlan,
    /// It already runs on the target, so there is nothing to move.
    already_there: bool,
    payload: Option<Value>,
}

struct Migration {
    target: String,
    items: Vec<MigrationItem>,
}

impl Migration {
    fn moving(&self) -> impl Iterator<Item = &MigrationItem> {
        self.items.iter().filter(|i| !i.already_there)
    }
    /// Why some instance cannot move at all (not why it stops: that needs a confirmation).
    fn blockers(&self) -> Option<String> {
        let all: Vec<&str> = self
            .moving()
            .flat_map(|i| i.plan.blocked.iter().map(String::as_str))
            .collect();
        (!all.is_empty()).then(|| all.join("; "))
    }
    /// The instances that have to stop while they move.
    fn stopping(&self) -> Vec<String> {
        self.moving()
            .filter(|i| i.plan.stops)
            .map(|i| i.plan.instance.clone())
            .collect()
    }
    /// The operation's steps: one per instance that moves, carrying its checked request.
    fn steps(&self) -> Vec<Value> {
        self.moving()
            .map(|i| {
                json!({
                    "project": i.payload.as_ref().map(|p| p["project"].clone()).unwrap_or(Value::Null),
                    "name": i.plan.instance,
                    "module": i.module,
                    "state": "pending",
                    "payload": i.payload,
                })
            })
            .collect()
    }
}

/// Moving replicas between servers of another sector is not built (ADR 0018).
fn away_unsupported(sector: &str) -> ApiError {
    ApiError::new(
        StatusCode::CONFLICT,
        "sector_operation_unsupported",
        format!(
            "the application lives in sector {sector}; moving its replicas between servers there is not built yet"
        ),
    )
}

/// Plans moving every instance in `mine` to `target`, with a short stop allowed (whether to
/// allow it is the caller's confirmation to ask for). Instances already on `target` stay.
async fn migration_items(
    state: &AppState,
    project: &str,
    application: &str,
    mine: &[&Instance],
    target: &str,
) -> Res<Migration> {
    if !is_valid_name(target) {
        return Err(bad_request("the target is not a valid server name"));
    }
    let mut items = Vec::new();
    for i in mine {
        let (plan, _) = mobility::plan(state, project, &i.name, target, true).await?;
        let already_there = i.location == target;
        let payload = if already_there || !plan.blocked.is_empty() {
            None
        } else {
            Some(mobility::move_payload(state, project, &i.name, application, &plan).await?)
        };
        items.push(MigrationItem {
            module: i
                .owner
                .as_ref()
                .map(|o| o.module.clone())
                .unwrap_or_default(),
            plan,
            already_there,
            payload,
        });
    }
    items.sort_by(|a, b| a.plan.instance.cmp(&b.plan.instance));
    Ok(Migration {
        target: target.to_owned(),
        items,
    })
}

#[derive(Deserialize, IntoParams)]
pub(super) struct MigrationQuery {
    /// The server to move the application to.
    target: String,
}

/// What migrating would do to one instance.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MigrationItemDto {
    /// The module the instance belongs to.
    pub module: String,
    /// The instance's name in Incus.
    pub instance: String,
    /// The cluster member it runs on now.
    pub from: String,
    /// Already on the target: nothing to move.
    pub already_there: bool,
    /// Moves while running.
    pub live: bool,
    /// Stops for the move and starts again on the target.
    pub stops: bool,
    /// How much data is copied to the target, in MiB (its volumes and, for a stopped move, its root
    /// disk); 0 when nothing is copied.
    pub copy_mib: u64,
    /// Why this instance cannot move; empty when it can.
    pub blocked: Vec<String>,
    /// What else to know about this move, in sentences.
    pub notes: Vec<String>,
}

/// Dry run of migrating the application to one server. Nothing changed.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MigrationPreview {
    /// Where the instances were read from: `incus`, or `mock` in development.
    pub source: super::Source,
    /// The server the application would move to.
    pub target: String,
    /// One entry per instance of the application.
    pub items: Vec<MigrationItemDto>,
    /// Whether a migration to the target can start (nothing blocks it and something moves).
    pub possible: bool,
    /// The instances that stop while they move: starting the migration then needs a confirmation.
    pub stops: Vec<String>,
}

/// Dry run of migrating the application to another server: for each instance whether it keeps
/// running, what is copied and what blocks it. Changes nothing. Needs `application.operate`.
#[utoipa::path(get, path = "/api/v1/applications/{name}/migration", tag = "applications", operation_id = "preview_application_migration",
    params(("name" = String, Path, description = "Application name"), MigrationQuery),
    responses((status = 200, body = MigrationPreview), (status = 400, body = ErrorBody), (status = 403, body = ErrorBody),
        (status = 404, body = ErrorBody), (status = 409, body = ErrorBody), (status = 502, body = ErrorBody)))]
pub(super) async fn migration_preview(
    State(state): State<AppState>,
    Extension(p): Extension<Principal>,
    Path(name): Path<String>,
    Query(q): Query<MigrationQuery>,
) -> Res<Json<MigrationPreview>> {
    let (row, res) = load(&state, &p, &name).await?;
    allow(&p, "application.operate", &res)?;
    if let Some(sector) = &row.sector {
        return Err(away_unsupported(sector));
    }
    let pool = store(&state)?;
    let deployments = db::deployments_of(pool, row.id).await?;
    let Some(dep) = pick_deployment(&row, &deployments) else {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "not_deployed",
            "this application has no deployed version; deploy a published version first",
        ));
    };
    ensure_project_allowed(&state, &dep.project).await?;
    let all = state.provider.instances().await?;
    let mine: Vec<&Instance> = all
        .iter()
        .filter(|i| {
            i.managed
                && i.project == dep.project
                && i.owner.as_ref().is_some_and(|o| o.application == name)
        })
        .collect();
    let m = migration_items(&state, &dep.project, &name, &mine, &q.target).await?;
    let possible = m.blockers().is_none() && m.moving().next().is_some();
    let stops = m.stopping();
    Ok(Json(MigrationPreview {
        source: super::source(state.provider.mode()),
        target: m.target.clone(),
        items: m
            .items
            .iter()
            .map(|i| MigrationItemDto {
                module: i.module.clone(),
                instance: i.plan.instance.clone(),
                from: i.plan.from.clone(),
                already_there: i.already_there,
                live: i.plan.live,
                stops: i.plan.stops,
                copy_mib: i.plan.copy_mib,
                blocked: if i.already_there {
                    Vec::new()
                } else {
                    i.plan.blocked.clone()
                },
                notes: if i.already_there {
                    Vec::new()
                } else {
                    i.plan.notes.clone()
                },
            })
            .collect(),
        possible,
        stops,
    }))
}

/// Recent operations of the application.
#[derive(Serialize, ToSchema)]
pub struct OperationList {
    /// Newest first.
    pub items: Vec<OperationDto>,
}

/// Recent operations of the application, newest first. Needs `application.view`.
#[utoipa::path(get, path = "/api/v1/applications/{name}/operations", tag = "applications", operation_id = "application_operations",
    params(("name" = String, Path, description = "Application name")),
    responses((status = 200, body = OperationList), (status = 404, body = ErrorBody)))]
pub(super) async fn operations(
    State(state): State<AppState>,
    Extension(p): Extension<Principal>,
    Path(name): Path<String>,
) -> Res<Json<OperationList>> {
    let (row, _) = load(&state, &p, &name).await?;
    Ok(Json(OperationList {
        items: db::list_operations(store(&state)?, row.id, 20)
            .await?
            .into_iter()
            .map(operation_dto)
            .collect(),
    }))
}

/// One operation with the progress of each phase and instance. Needs `application.view`.
#[utoipa::path(get, path = "/api/v1/applications/{name}/operations/{id}", tag = "applications", operation_id = "application_operation",
    params(("name" = String, Path, description = "Application name"), ("id" = Uuid, Path, description = "Operation id")),
    responses((status = 200, body = OperationDto), (status = 404, body = ErrorBody)))]
pub(super) async fn operation(
    State(state): State<AppState>,
    Extension(p): Extension<Principal>,
    Path((name, id)): Path<(String, Uuid)>,
) -> Res<Json<OperationDto>> {
    let (row, _) = load(&state, &p, &name).await?;
    let op = db::get_operation(store(&state)?, id)
        .await?
        .filter(|o| o.application_id == row.id)
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::NOT_FOUND,
                "not_found",
                format!("not found: operation {id}"),
            )
        })?;
    Ok(Json(operation_dto(op)))
}

/// What happened to the application, newest first. Needs `application.view`. A caller who also
/// holds `audit.read` on the application gets its audit rows as the audit log holds them:
/// creation, saves, versions, deployments, operations, sessions and refusals, with their
/// `detail`. Anyone else gets only its lifecycle actions (`application.*`) that were carried out
/// or failed, with an empty `detail`: no refusals, no other actions and nothing of what was sent.
#[utoipa::path(get, path = "/api/v1/applications/{name}/events", tag = "applications", operation_id = "application_events",
    params(("name" = String, Path, description = "Application name")),
    responses((status = 200, body = AuditList), (status = 404, body = ErrorBody)))]
pub(super) async fn events(
    State(state): State<AppState>,
    Extension(p): Extension<Principal>,
    Path(name): Path<String>,
) -> Res<Json<AuditList>> {
    let (row, res) = load(&state, &p, &name).await?;
    let rows = db::application_events(store(&state)?, row.id, 100).await?;
    let whole = allow(&p, "audit.read", &res).is_ok();
    let items = rows
        .into_iter()
        .map(AuditItem::from_row)
        .filter_map(|mut e| {
            if whole {
                return Some(e);
            }
            (e.action.starts_with("application.") && e.outcome != "denied").then(|| {
                e.detail = json!({});
                e
            })
        })
        .collect();
    Ok(Json(AuditList { items, next: None }))
}
