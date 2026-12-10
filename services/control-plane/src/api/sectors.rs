// SPDX-License-Identifier: AGPL-3.0-only
//! Sectors (ADR 0008, ADR 0018): the Incus cluster this control plane runs against, and the
//! other clusters it is told about. Each registered sector is reached at its own address with
//! its own identity, whose files the `APELORA_SECTOR_<credentials>_*` variables name; only the
//! name of the credentials is stored. Each sector's state is read, its sites count for the
//! members report, and an application can be deployed into a sector that admits its Incus
//! project (the list infrastructure administrators keep here).

use super::extract::Query;
use std::time::Duration;
use tracing::Instrument;

use super::extract::Path;
use apelora_domain::sites::{
    SectorRegistration, check_registration, credential_vars, project_unready,
};
use apelora_incus_adapter::Provider;
use axum::extract::State;
use axum::extract::rejection::JsonRejection;
use axum::http::StatusCode;
use axum::{Extension, Json};
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa::ToSchema;

use super::authz::{allow_platform, audit_scoped, begin, commit};
use super::{ApiError, AppState, ErrorBody, Principal, Source, source};

/// How long one sector's Incus may take to answer before it counts as unreachable.
const PROBE_BUDGET: Duration = Duration::from_secs(5);

/// Whether a sector's Incus answers now, through the identity the control plane holds for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "kebab-case")]
pub enum SectorState {
    /// Its Incus answered just now.
    Connected,
    /// Its Incus did not answer, or refused the identity.
    Unreachable,
    /// The control plane lacks the identity's files (`APELORA_SECTOR_<credentials>_*`).
    NotConfigured,
}

/// One sector as the Servers area shows it.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SectorInfo {
    /// The sector's name: lowercase letters, digits and `-`.
    pub name: String,
    /// The site (data centre) the sector is in.
    pub site: String,
    /// The sector this control plane runs against (`APELORA_SITE`, `APELORA_SECTOR`).
    pub home: bool,
    /// Its Incus API; `null` for the home sector (`APELORA_INCUS_URL`, a setting).
    pub url: Option<String>,
    /// Whether its Incus answers now.
    pub state: SectorState,
    /// Members of its cluster (1 for a standalone server); `null` when it did not answer.
    pub members: Option<u32>,
    /// The Incus release it reports, such as `7.7`; `null` when it did not answer.
    pub incus_version: Option<String>,
    /// Why it is not connected, in a sentence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// For a registered sector: the variables that must name its identity's files.
    pub credential_vars: Vec<String>,
    /// Present when its cluster has grown past the members a sector is meant to hold, in a
    /// sentence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
    /// For a registered sector: who registered it (`user:<id>`, `service:<id>` or `token:<name>`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub added_by: Option<String>,
    /// For a registered sector: when it was registered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub added_at: Option<String>,
    /// For a registered sector: the Incus projects (environments) that may deploy into it, each
    /// checked now through the sector's identity. Empty for the home sector, whose projects are
    /// `APELORA_DEPLOY_PROJECTS` and the environments'.
    pub projects: Vec<SectorProject>,
}

/// One project a sector admits, and whether deploying into it would work now.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SectorProject {
    /// The Incus project's name, the same in this sector as at home.
    pub name: String,
    /// The sector answered, and its identity sees the project as a restricted project.
    pub ready: bool,
    /// What is missing, in a sentence, when not ready.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// Every sector the control plane knows, each read now.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SectorList {
    /// Where the states were read from, and when.
    pub source: Source,
    /// The home sector first, then the registered ones by site and name.
    pub items: Vec<SectorInfo>,
    /// What deploying into sectors covers in this version.
    pub note: String,
}

/// The projects a sector admits, replacing the earlier list.
#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SectorChange {
    /// Incus project names; an empty list admits none.
    pub projects: Vec<String>,
}

/// A sector to register: names only, never a file or a secret.
#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct NewSector {
    /// The sector's name: lowercase letters, digits and `-`, at most 63 characters.
    pub name: String,
    /// The site (data centre) it is in, named the same way.
    pub site: String,
    /// `https://host:port` of its Incus API.
    pub url: String,
    /// Names the variables `APELORA_SECTOR_<credentials>_CLIENT_CERT`, `_CLIENT_KEY` and
    /// `_SERVER_CERT` on the control plane. Never a file or a secret.
    pub credentials: String,
}

/// The name typed again, as a query parameter: a `DELETE` carries no body.
#[derive(Deserialize, ToSchema, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct RemoveSector {
    /// The sector's name, typed again.
    pub confirm: String,
}

fn warning_for(members: Option<u32>) -> Option<String> {
    members
        .filter(|m| *m >= apelora_domain::sites::MEMBER_WARN)
        .map(|m| {
            format!(
                "{m} members: a sector is meant to stay at {} or fewer (ADR 0008); add a sector instead of growing this one",
                apelora_domain::sites::MEMBER_WARN
            )
        })
}

/// Asks one Incus who it is and how many members it has, within [`PROBE_BUDGET`].
async fn probe(provider: &Provider) -> (SectorState, Option<u32>, Option<String>, Option<String>) {
    let read = async {
        let info = provider.server_info().await?;
        let members = if info.clustered {
            u32::try_from(provider.cluster_members().await?.len()).unwrap_or(u32::MAX)
        } else {
            1
        };
        Ok::<_, apelora_incus_adapter::AdapterError>((members, info.server_version))
    };
    match tokio::time::timeout(PROBE_BUDGET, read).await {
        Ok(Ok((members, version))) => (SectorState::Connected, Some(members), version, None),
        Ok(Err(e)) => (SectorState::Unreachable, None, None, Some(e.to_string())),
        Err(_) => (
            SectorState::Unreachable,
            None,
            None,
            Some(format!("no answer within {} s", PROBE_BUDGET.as_secs())),
        ),
    }
}

pub(super) fn home_place() -> Result<apelora_metrics::Place, ApiError> {
    apelora_metrics::Place::from_env(|key| std::env::var(key).ok()).map_err(|message| {
        ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "invalid_place", message)
    })
}

/// Every sector with its state, read now: the home sector and each registered one, probed
/// concurrently. Without a database only the home sector is known.
pub(super) async fn observed(state: &AppState) -> Result<Vec<SectorInfo>, ApiError> {
    let place = home_place()?;
    let (home_state, home_members, home_version, home_detail) = probe(&state.provider).await;
    let mut items = vec![SectorInfo {
        name: place.sector.clone(),
        site: place.site.clone(),
        home: true,
        url: None,
        state: home_state,
        members: home_members,
        incus_version: home_version,
        detail: home_detail,
        credential_vars: Vec::new(),
        warning: warning_for(home_members),
        added_by: None,
        added_at: None,
        projects: Vec::new(),
    }];
    items.extend(registered(state).await?);
    Ok(items)
}

/// The registered sectors with their state, probed concurrently; empty without a database.
pub(super) async fn registered(state: &AppState) -> Result<Vec<SectorInfo>, ApiError> {
    let super::Auth::Tokens(pool) = &state.auth else {
        return Ok(Vec::new());
    };
    let mut items = Vec::new();
    let rows = apelora_persistence::sectors::list(pool).await?;
    let mut set = tokio::task::JoinSet::new();
    for (i, row) in rows.iter().enumerate() {
        let (name, url, credentials) = (row.name.clone(), row.url.clone(), row.credentials.clone());
        let admitted = row.projects.clone();
        let deploy = state.provider.clone();
        set.spawn(
            async move {
                let built = apelora_incus_adapter::config::sector_provider(
                    |k| std::env::var(k).ok(),
                    &name,
                    &url,
                    &credentials,
                    &deploy,
                );
                let (r, projects) = match built {
                    Ok(p) => {
                        let r = probe(&p).await;
                        let projects = if r.0 == SectorState::Connected {
                            check_projects(&p, &name, &admitted).await
                        } else {
                            not_checked(&admitted, "the sector did not answer")
                        };
                        (r, projects)
                    }
                    Err(e) => (
                        (SectorState::NotConfigured, None, None, Some(e)),
                        not_checked(&admitted, "the control plane lacks the sector's identity"),
                    ),
                };
                (i, r, projects)
            }
            .in_current_span(),
        );
    }
    let mut probed = vec![
        (
            (
                SectorState::Unreachable,
                None,
                None,
                Some("not read".to_owned())
            ),
            Vec::new()
        );
        rows.len()
    ];
    while let Some(done) = set.join_next().await {
        if let Ok((i, r, projects)) = done {
            probed[i] = (r, projects);
        }
    }
    for (row, ((st, members, version, detail), projects)) in rows.into_iter().zip(probed) {
        items.push(SectorInfo {
            projects,
            credential_vars: credential_vars(&row.credentials).to_vec(),
            name: row.name,
            site: row.site,
            home: false,
            url: Some(row.url),
            state: st,
            members,
            incus_version: version,
            detail,
            warning: warning_for(members),
            added_by: Some(row.added_by),
            added_at: Some(row.added_at.to_string()),
        });
    }
    Ok(items)
}

const NOTE: &str = "An application can be deployed into a registered sector that admits its project; it then stays there. Networks between sectors, moves between sectors, volumes, quotas and replica supervision in sectors are later steps.";

fn not_checked(admitted: &[String], why: &str) -> Vec<SectorProject> {
    admitted
        .iter()
        .map(|name| SectorProject {
            name: name.clone(),
            ready: false,
            detail: Some(why.to_owned()),
        })
        .collect()
}

/// Each admitted project as the sector's identity sees it, within [`PROBE_BUDGET`].
async fn check_projects(
    provider: &Provider,
    sector: &str,
    admitted: &[String],
) -> Vec<SectorProject> {
    if admitted.is_empty() {
        return Vec::new();
    }
    match tokio::time::timeout(PROBE_BUDGET, provider.projects()).await {
        Ok(Ok(visible)) => admitted
            .iter()
            .map(|name| {
                let detail = project_unready(&visible, sector, name);
                SectorProject {
                    name: name.clone(),
                    ready: detail.is_none(),
                    detail,
                }
            })
            .collect(),
        Ok(Err(e)) => not_checked(admitted, &format!("the projects could not be read: {e}")),
        Err(_) => not_checked(admitted, "the projects could not be read in time"),
    }
}

/// The name of the home sector (`APELORA_SECTOR`).
pub(super) fn home_name() -> Result<String, ApiError> {
    Ok(home_place()?.sector)
}

/// The Incus connection of `sector` (`None`: the home sector). An unknown sector is a client
/// error; a sector whose identity files the control plane lacks is unavailable.
pub(super) async fn provider_for(
    state: &AppState,
    sector: Option<&str>,
) -> Result<Provider, ApiError> {
    let Some(name) = sector else {
        return Ok((*state.provider).clone());
    };
    let row = registration(state, name).await?;
    connect(state, &row)
}

/// A registered sector's row; `400 unknown_sector` when there is none.
pub(super) async fn registration(
    state: &AppState,
    name: &str,
) -> Result<apelora_persistence::sectors::SectorRow, ApiError> {
    let unknown = || {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            "unknown_sector",
            format!("{name} is not a registered sector"),
        )
    };
    let super::Auth::Tokens(pool) = &state.auth else {
        return Err(unknown());
    };
    apelora_persistence::sectors::get(pool, name)
        .await?
        .ok_or_else(unknown)
}

/// The connection to a registered sector, with the identity files the control plane holds.
pub(super) fn connect(
    state: &AppState,
    row: &apelora_persistence::sectors::SectorRow,
) -> Result<Provider, ApiError> {
    apelora_incus_adapter::config::sector_provider(
        |k| std::env::var(k).ok(),
        &row.name,
        &row.url,
        &row.credentials,
        &state.provider,
    )
    .map_err(|e| {
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "sector_not_configured",
            format!("sector {}: {e}", row.name),
        )
    })
}

/// Before anything is saved for a deployment into a sector: the sector answers within
/// [`PROBE_BUDGET`], and its identity sees `project` as a restricted project (ADR 0018).
pub(super) async fn check_ready(
    provider: &Provider,
    sector: &str,
    project: &str,
) -> Result<(), ApiError> {
    let visible = match tokio::time::timeout(PROBE_BUDGET, provider.projects()).await {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => return Err(in_sector(sector, ApiError::from(e))),
        Err(_) => {
            return Err(ApiError::new(
                StatusCode::BAD_GATEWAY,
                "incus_unreachable",
                format!(
                    "sector {sector} did not answer within {} s; nothing was saved",
                    PROBE_BUDGET.as_secs()
                ),
            ));
        }
    };
    match project_unready(&visible, sector, project) {
        None => Ok(()),
        Some(why) => Err(ApiError::new(
            StatusCode::CONFLICT,
            "sector_not_ready",
            format!("nothing was saved: {why}"),
        )),
    }
}

/// An Incus error from a sector's connection, with the sector named in its message.
pub(super) fn in_sector(sector: &str, mut e: ApiError) -> ApiError {
    e.message = format!("sector {sector}: {}", e.message);
    e
}

/// The sectors this control plane knows and whether each answers. Needs `cluster.view`.
#[utoipa::path(get, path = "/api/v1/sectors", tag = "cluster", operation_id = "sectors",
    responses((status = 200, body = SectorList), (status = 401, body = ErrorBody), (status = 403, body = ErrorBody)))]
pub(super) async fn list(
    State(state): State<AppState>,
    Extension(p): Extension<Principal>,
) -> Result<Json<SectorList>, ApiError> {
    allow_platform(&p, "cluster.view")?;
    Ok(Json(SectorList {
        source: source(state.provider.mode()),
        items: observed(&state).await?,
        note: NOTE.into(),
    }))
}

/// Registers another Incus cluster as a sector. Stores its name, site, address and the name of
/// its credentials; the identity's files stay on the control plane. Needs `cluster.manage`.
#[utoipa::path(post, path = "/api/v1/sectors", tag = "cluster", operation_id = "add_sector",
    request_body = NewSector,
    responses((status = 201, body = SectorInfo), (status = 400, body = ErrorBody), (status = 401, body = ErrorBody),
        (status = 403, body = ErrorBody), (status = 409, body = ErrorBody), (status = 503, body = ErrorBody)))]
pub(super) async fn add(
    State(state): State<AppState>,
    Extension(p): Extension<Principal>,
    body: Result<Json<NewSector>, JsonRejection>,
) -> Result<(StatusCode, Json<SectorInfo>), ApiError> {
    allow_platform(&p, "cluster.manage")?;
    let Json(req) =
        body.map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, "invalid_request", e.body_text()))?;
    let r = SectorRegistration {
        name: req.name.trim().to_owned(),
        site: req.site.trim().to_owned(),
        url: req.url.trim().trim_end_matches('/').to_owned(),
        credentials: req.credentials.trim().to_owned(),
    };
    if let Some(why) = check_registration(&r) {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "invalid_sector",
            why,
        ));
    }
    let place = home_place()?;
    if r.name == place.sector {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "sector_exists",
            format!("{} is the sector this control plane runs against", r.name),
        ));
    }
    let super::Auth::Tokens(pool) = &state.auth else {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "no_database",
            "registering a sector needs the database",
        ));
    };
    let mut tx = begin(pool).await?;
    let row = apelora_persistence::sectors::add(&mut tx, &r, &p.actor_ref())
        .await
        .map_err(|e| match e {
            apelora_persistence::StoreError::Conflict(m) => {
                ApiError::new(StatusCode::CONFLICT, "sector_exists", m)
            }
            other => other.into(),
        })?;
    audit_scoped(
        &mut tx,
        &p,
        "sector.add",
        &format!("sector:{}", r.name),
        "success",
        None,
        &json!({ "site": r.site, "url": r.url, "credentials": r.credentials, "role": p.role }),
    )
    .await?;
    commit(tx).await?;
    let info = observed(&state)
        .await?
        .into_iter()
        .find(|s| !s.home && s.name == row.name)
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal",
                "the sector was not stored",
            )
        })?;
    Ok((StatusCode::CREATED, Json(info)))
}

/// At most this many projects per sector.
const MAX_PROJECTS: usize = 200;

/// Sets the Incus projects (environments) a registered sector admits: who may deploy there
/// besides holding `application.deploy` on the application. Nothing changes in its
/// Incus. Needs `cluster.manage`.
#[utoipa::path(patch, path = "/api/v1/sectors/{name}", tag = "cluster", operation_id = "change_sector",
    params(("name" = String, Path, description = "Sector name")), request_body = SectorChange,
    responses((status = 200, body = SectorInfo), (status = 400, body = ErrorBody), (status = 401, body = ErrorBody),
        (status = 403, body = ErrorBody), (status = 404, body = ErrorBody), (status = 503, body = ErrorBody)))]
pub(super) async fn change(
    State(state): State<AppState>,
    Extension(p): Extension<Principal>,
    Path(name): Path<String>,
    body: Result<Json<SectorChange>, JsonRejection>,
) -> Result<Json<SectorInfo>, ApiError> {
    allow_platform(&p, "cluster.manage")?;
    let Json(req) =
        body.map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, "invalid_request", e.body_text()))?;
    let mut projects: Vec<String> = req.projects.iter().map(|s| s.trim().to_owned()).collect();
    if let Some(bad) = projects.iter().find(|s| !apelora_domain::is_valid_name(s)) {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "invalid_sector",
            format!("invalid project name {bad:?}"),
        ));
    }
    projects.sort();
    projects.dedup();
    if projects.len() > MAX_PROJECTS {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "invalid_sector",
            format!("at most {MAX_PROJECTS} projects per sector"),
        ));
    }
    let super::Auth::Tokens(pool) = &state.auth else {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "no_database",
            "sectors are kept in the database",
        ));
    };
    let mut tx = begin(pool).await?;
    let Some(before) =
        apelora_persistence::sectors::set_projects(&mut tx, &name, &projects).await?
    else {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            "not_found",
            format!("not found: sector {name}"),
        ));
    };
    audit_scoped(
        &mut tx,
        &p,
        "sector.update",
        &format!("sector:{name}"),
        "success",
        None,
        &json!({ "projects": { "before": before, "after": projects }, "role": p.role }),
    )
    .await?;
    commit(tx).await?;
    let info = registered(&state)
        .await?
        .into_iter()
        .find(|s| s.name == name)
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::NOT_FOUND,
                "not_found",
                format!("not found: sector {name}"),
            )
        })?;
    Ok(Json(info))
}

/// Forgets a registered sector. Nothing changes in its Incus. Refused while an application lives
/// in it. Needs `cluster.manage`.
#[utoipa::path(delete, path = "/api/v1/sectors/{name}", tag = "cluster", operation_id = "remove_sector",
    params(("name" = String, Path, description = "Sector name"), RemoveSector),
    responses((status = 204), (status = 400, body = ErrorBody), (status = 401, body = ErrorBody),
        (status = 403, body = ErrorBody), (status = 404, body = ErrorBody), (status = 409, body = ErrorBody), (status = 503, body = ErrorBody)))]
pub(super) async fn remove(
    State(state): State<AppState>,
    Extension(p): Extension<Principal>,
    Path(name): Path<String>,
    query: Result<Query<RemoveSector>, ApiError>,
) -> Result<StatusCode, ApiError> {
    allow_platform(&p, "cluster.manage")?;
    let Query(req) = query?;
    if req.confirm != name {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "confirmation_mismatch",
            "type the sector's name to forget it",
        ));
    }
    let super::Auth::Tokens(pool) = &state.auth else {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "no_database",
            "sectors are kept in the database",
        ));
    };
    let mut tx = begin(pool).await?;
    let removed = apelora_persistence::sectors::remove(&mut tx, &name)
        .await
        .map_err(|e| match e {
            apelora_persistence::StoreError::Conflict(m) => {
                ApiError::new(StatusCode::CONFLICT, "sector_in_use", m)
            }
            other => other.into(),
        })?;
    if !removed {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            "not_found",
            format!("not found: sector {name}"),
        ));
    }
    audit_scoped(
        &mut tx,
        &p,
        "sector.remove",
        &format!("sector:{name}"),
        "success",
        None,
        &json!({ "role": p.role }),
    )
    .await?;
    commit(tx).await?;
    Ok(StatusCode::NO_CONTENT)
}
