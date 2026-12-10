// SPDX-License-Identifier: AGPL-3.0-only
//! Machines and their enrolment as cluster members (Phase 09, ADR 0002,
//! `docs/design/node-enrolment.md`). The record says who registered, approved and admitted a
//! machine; Incus says whether it is a member and whether it is held from placement. Join
//! tokens are returned once and never stored, logged or audited (ADR 0003).

use super::extract::Path;
use apelora_domain::enrolment::{
    self, AdmissionInput, Capabilities, MachineState, Observation, ProvisionerKind,
};
use apelora_domain::preflight::Check;
use apelora_domain::{ClusterMember, PendingJoin, Permission};
use axum::extract::State;
use axum::extract::rejection::JsonRejection;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa::ToSchema;

use super::admin::rfc3339;
use super::authz::{allow_platform, guard};
use super::cluster_admin::{admin, audit_store, lifetime_warnings, member_name};
use super::{ApiError, AppState, ErrorBody, Principal, Source, require, source};

/// Where the enrolment script lives in the source tree and release archives.
const ENROL_SCRIPT: &str = "scripts/enrol/enrol-member.sh";

/// A server on its way into the cluster: registered, approved, joined and admitted.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Machine {
    /// The name it has, or will have, as a cluster member.
    pub name: String,
    /// How its operating system gets installed: `manual` or `maas`.
    pub provider: ProvisionerKind,
    /// The provisioner's own identifier (a MAAS system id); absent for manual machines.
    pub provider_ref: Option<String>,
    /// What the provider can do without someone at the server.
    pub capabilities: Capabilities,
    /// A free-text description.
    pub description: String,
    /// Where it is in enrolment, derived from Apelora's record and what Incus reports.
    pub state: MachineState,
    /// The cluster member's status (`Online`, `Offline`, `Evacuated`…) once it has joined.
    pub member_status: Option<String>,
    /// Its architecture once it has joined, as Incus names it; absent before.
    pub architecture: Option<String>,
    /// What the administrator does next.
    pub next_step: String,
    /// What to know, in sentences.
    pub warnings: Vec<String>,
    /// Who registered it.
    pub registered_by: String,
    /// When it was registered (RFC 3339).
    pub registered_at: String,
    /// Who approved it; absent until approved.
    pub approved_by: Option<String>,
    /// When it was approved (RFC 3339); absent until approved.
    pub approved_at: Option<String>,
    /// When the approval's join token stops working, as Incus reported it.
    pub approval_expires_at: Option<String>,
    /// Who admitted it; absent until admitted.
    pub admitted_by: Option<String>,
    /// When it was admitted (RFC 3339); absent until admitted.
    pub admitted_at: Option<String>,
}

/// Machines Apelora knows, with where each is in enrolment.
#[derive(Serialize, ToSchema)]
pub struct MachineList {
    /// Where the answer comes from (`incus`, or `mock` in development) and when it was read.
    pub source: Source,
    /// One entry per machine.
    pub items: Vec<Machine>,
}

/// A machine to register. Registering changes nothing in the cluster.
#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RegisterMachine {
    /// The name it will have as a cluster member.
    pub name: String,
    /// Defaults to `manual`.
    #[serde(default)]
    pub provider: Option<ProvisionerKind>,
    /// For a `maas` machine: its MAAS system id (from `GET /api/v1/provisioners/maas/machines`).
    #[serde(default)]
    pub system_id: Option<String>,
    /// A free-text description.
    #[serde(default)]
    pub description: String,
}

/// The approval: a single-use join token and the command to run on the server. The token is shown
/// only here.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MachineApproved {
    /// The machine's name.
    pub name: String,
    /// RFC 3339, as Incus reports it.
    pub expires_at: String,
    /// Single-use join token for the enrolment script. Shown only in this response.
    pub token: String,
    /// What to run on the server; it asks for the token without echoing it.
    pub enrol_command: String,
    /// What to know, in sentences (for example a token that lives longer than recommended).
    pub warnings: Vec<String>,
}

/// The checks a joined machine must pass before Incus places instances on it.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Admission {
    /// Where the answer comes from (`incus`, or `mock` in development) and when it was read.
    pub source: Source,
    /// The machine's name.
    pub name: String,
    /// No check failed: the machine can be admitted.
    pub admissible: bool,
    /// Each check with its status and what it found.
    pub checks: Vec<Check>,
}

fn machine_view(
    r: apelora_persistence::MachineRecord,
    members: &[ClusterMember],
    pending: &[PendingJoin],
) -> Machine {
    let provider = ProvisionerKind::parse(&r.provider).unwrap_or(ProvisionerKind::Manual);
    let member = members.iter().find(|m| m.name == r.name);
    let o = Observation {
        approved: r.approved_at.is_some(),
        admitted: r.admitted_at.is_some(),
        member,
        token_pending: pending.iter().any(|p| p.member_name == r.name),
    };
    let state = enrolment::machine_state(&o);
    Machine {
        capabilities: provider.capabilities(),
        provider,
        provider_ref: r.provider_ref.clone(),
        state,
        member_status: member.map(|m| m.status.clone()),
        architecture: member.map(|m| m.architecture.clone()),
        next_step: enrolment::next_step(state, provider).into(),
        warnings: enrolment::warnings(&o),
        name: r.name,
        description: r.description,
        registered_by: r.registered_by,
        registered_at: rfc3339(r.registered_at),
        approved_by: r.approved_by,
        approved_at: r.approved_at.map(rfc3339),
        approval_expires_at: r.approval_expires_at,
        admitted_by: r.admitted_by,
        admitted_at: r.admitted_at.map(rfc3339),
    }
}

fn conflict(code: &'static str, message: impl Into<String>) -> ApiError {
    ApiError::new(StatusCode::CONFLICT, code, message)
}

/// Machines being enrolled, with their state derived from Incus. Needs `manage-infrastructure`.
#[utoipa::path(get, path = "/api/v1/machines", tag = "cluster", operation_id = "machines",
    responses((status = 200, body = MachineList), (status = 401, body = ErrorBody),
        (status = 403, body = ErrorBody), (status = 502, body = ErrorBody), (status = 503, body = ErrorBody)))]
pub(super) async fn list(
    State(state): State<AppState>,
    Extension(p): Extension<Principal>,
) -> Result<Json<MachineList>, ApiError> {
    require(&p, Permission::ManageInfrastructure)?;
    let pool = audit_store(&state)?;
    let provider = admin(&state)?;
    let records = apelora_persistence::machines(pool).await?;
    let members = provider.cluster_members().await?;
    let pending = provider.join_tokens().await?;
    Ok(Json(MachineList {
        source: source(provider.mode()),
        items: records
            .into_iter()
            .map(|r| machine_view(r, &members, &pending))
            .collect(),
    }))
}

/// Registers a machine. A name that is already an eligible member is adopted as admitted.
/// Needs `manage-infrastructure`; audited.
#[utoipa::path(post, path = "/api/v1/machines", tag = "cluster", operation_id = "register_machine", request_body = RegisterMachine,
    responses((status = 201, body = Machine), (status = 400, body = ErrorBody), (status = 401, body = ErrorBody),
        (status = 403, body = ErrorBody), (status = 409, body = ErrorBody), (status = 502, body = ErrorBody),
        (status = 503, body = ErrorBody)))]
pub(super) async fn register(
    State(state): State<AppState>,
    Extension(p): Extension<Principal>,
    body: Result<Json<RegisterMachine>, JsonRejection>,
) -> Result<(StatusCode, Json<Machine>), ApiError> {
    allow_platform(&p, "machine.enrol")?;
    let Json(req) =
        body.map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, "invalid_request", e.body_text()))?;
    member_name(&req.name)?;
    if req.description.chars().count() > 200 {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "the description is longer than 200 characters",
        ));
    }
    let kind = req.provider.unwrap_or(ProvisionerKind::Manual);
    // A MAAS machine is checked against MAAS first: it must be configured and know the system id.
    let provider_ref = match kind {
        ProvisionerKind::Manual => None,
        ProvisionerKind::Maas => {
            Some(super::provisioners::check_registration(&state, req.system_id.as_deref()).await?)
        }
    };
    let pool = audit_store(&state)?;
    let provider = admin(&state)?;
    let members = provider.cluster_members().await?;
    let adopted = members
        .iter()
        .any(|m| m.name == req.name && m.scheduler != enrolment::HELD);
    let mut tx = super::authz::begin(pool).await?;
    let record = apelora_persistence::register_machine(
        &mut *tx,
        &req.name,
        kind.as_str(),
        req.description.trim(),
        provider_ref.as_deref(),
        &p.actor_ref(),
        adopted,
    )
    .await?;
    super::authz::audit_as(
        &mut tx,
        &p,
        "machine.register",
        &req.name,
        &json!({ "role": p.role, "provider": kind, "providerRef": provider_ref, "adopted": adopted }),
    )
    .await?;
    super::authz::commit(tx).await?;
    let pending = provider.join_tokens().await?;
    Ok((
        StatusCode::CREATED,
        Json(machine_view(record, &members, &pending)),
    ))
}

/// Approves a machine: asks Incus for its single-use join token, returned only in this
/// response with the command to run on the server. Needs `manage-infrastructure`; audited
/// without the token.
#[utoipa::path(post, path = "/api/v1/machines/{name}/approve", tag = "cluster", operation_id = "approve_machine",
    params(("name" = String, Path, description = "Machine name")),
    responses((status = 201, body = MachineApproved), (status = 400, body = ErrorBody),
        (status = 401, body = ErrorBody), (status = 403, body = ErrorBody), (status = 404, body = ErrorBody),
        (status = 409, body = ErrorBody), (status = 502, body = ErrorBody), (status = 503, body = ErrorBody)))]
pub(super) async fn approve(
    State(state): State<AppState>,
    Extension(p): Extension<Principal>,
    headers: HeaderMap,
    Path(name): Path<String>,
) -> Result<Response, ApiError> {
    allow_platform(&p, "cluster.sensitive_change")?;
    member_name(&name)?;
    let pool = audit_store(&state)?;
    let provider = admin(&state)?;
    apelora_persistence::machine(pool, &name).await?;
    if provider
        .cluster_members()
        .await?
        .iter()
        .any(|m| m.name == name)
    {
        return Err(conflict(
            "already_a_member",
            format!("{name} is already a cluster member"),
        ));
    }
    if provider
        .join_tokens()
        .await?
        .iter()
        .any(|t| t.member_name == name)
    {
        return Err(conflict(
            "approval_pending",
            format!("{name} already has an unused join token; withdraw the approval first"),
        ));
    }
    // Admitting a server to the cluster is a sensitive change: a second person approves it first.
    let approval = guard(
        &state,
        &p,
        &headers,
        "cluster.sensitive_change",
        &format!("machine-approve:{name}"),
    )
    .await?;
    let t = provider.create_join_token(&name).await?;
    let mut tx = super::authz::begin(pool).await?;
    apelora_persistence::approve_machine(&mut *tx, &name, &p.actor_ref(), &t.expires_at).await?;
    super::authz::audit_as(
        &mut tx,
        &p,
        "machine.approve",
        &name,
        &json!({ "role": p.role, "expiresAt": t.expires_at, "approval": approval }),
    )
    .await?;
    super::authz::commit(tx).await?;
    let warnings = lifetime_warnings(&t.expires_at, time::OffsetDateTime::now_utc());
    let mut res = (
        StatusCode::CREATED,
        Json(MachineApproved {
            enrol_command: format!(
                "sudo bash {ENROL_SCRIPT} --name {name} --address <this server's cluster address> --pool-size <size of the local loop pool, such as 20GiB>"
            ),
            name,
            expires_at: t.expires_at,
            token: t.token,
            warnings,
        }),
    )
        .into_response();
    let h = res.headers_mut();
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(header::PRAGMA, HeaderValue::from_static("no-cache"));
    Ok(res)
}

/// Withdraws an approval: revokes the machine's unused join token. Needs
/// `manage-infrastructure`; audited.
#[utoipa::path(delete, path = "/api/v1/machines/{name}/approval", tag = "cluster", operation_id = "withdraw_machine_approval",
    params(("name" = String, Path, description = "Machine name")),
    responses((status = 204), (status = 400, body = ErrorBody), (status = 401, body = ErrorBody),
        (status = 403, body = ErrorBody), (status = 404, body = ErrorBody), (status = 502, body = ErrorBody),
        (status = 503, body = ErrorBody)))]
pub(super) async fn withdraw(
    State(state): State<AppState>,
    Extension(p): Extension<Principal>,
    Path(name): Path<String>,
) -> Result<StatusCode, ApiError> {
    allow_platform(&p, "machine.enrol")?;
    member_name(&name)?;
    let pool = audit_store(&state)?;
    let provider = admin(&state)?;
    apelora_persistence::machine(pool, &name).await?;
    let revoked = provider.revoke_join_token(&name).await?;
    let mut tx = super::authz::begin(pool).await?;
    apelora_persistence::withdraw_approval(&mut *tx, &name).await?;
    super::authz::audit_as(
        &mut tx,
        &p,
        "machine.approval.withdraw",
        &name,
        &json!({ "role": p.role, "tokenRevoked": revoked }),
    )
    .await?;
    super::authz::commit(tx).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// The member and the facts admission looks at; 409 when the machine has not joined. A machine
/// from MAAS also has its last hardware test run checked (burn-in).
async fn admission(
    state: &AppState,
    record: &apelora_persistence::MachineRecord,
) -> Result<Admission, ApiError> {
    let name = record.name.as_str();
    let provider = admin(state)?;
    let members = provider.cluster_members().await?;
    let member = members.iter().find(|m| m.name == name).ok_or_else(|| {
        conflict(
            "not_a_member",
            format!("{name} has not joined the cluster yet"),
        )
    })?;
    let server = provider.member_server_info(name).await?;
    let cluster = provider.server_info().await?;
    let pools = provider.storage_pools().await?;
    let networks = provider.networks().await?;
    let mut checks = enrolment::admission_checks(&AdmissionInput {
        member,
        server: &server,
        cluster_version: cluster.server_version.as_deref(),
        others: &members,
        pools: &pools,
        networks: &networks,
    });
    if record.provider == "maas"
        && let Some(id) = record.provider_ref.as_deref()
    {
        let testing = state.maas.machine(id).await.ok().map(|m| m.testing_status);
        checks.push(enrolment::burn_in_check(testing.as_deref()));
    }
    Ok(Admission {
        source: source(provider.mode()),
        name: name.to_owned(),
        admissible: enrolment::admissible(&checks),
        checks,
    })
}

/// The admission checks for a joined machine (dry run; changes nothing). Needs
/// `manage-infrastructure`.
#[utoipa::path(get, path = "/api/v1/machines/{name}/admission", tag = "cluster", operation_id = "preview_machine_admission",
    params(("name" = String, Path, description = "Machine name")),
    responses((status = 200, body = Admission), (status = 400, body = ErrorBody), (status = 401, body = ErrorBody),
        (status = 403, body = ErrorBody), (status = 404, body = ErrorBody), (status = 409, body = ErrorBody),
        (status = 502, body = ErrorBody), (status = 503, body = ErrorBody)))]
pub(super) async fn preview_admission(
    State(state): State<AppState>,
    Extension(p): Extension<Principal>,
    Path(name): Path<String>,
) -> Result<Json<Admission>, ApiError> {
    allow_platform(&p, "machine.enrol")?;
    member_name(&name)?;
    let pool = audit_store(&state)?;
    let record = apelora_persistence::machine(pool, &name).await?;
    Ok(Json(admission(&state, &record).await?))
}

/// Admits a joined machine: re-runs the admission checks and, when none fails, lets Incus
/// place instances on it. Needs `manage-infrastructure`; audited.
#[utoipa::path(post, path = "/api/v1/machines/{name}/admit", tag = "cluster", operation_id = "admit_machine",
    params(("name" = String, Path, description = "Machine name")),
    responses((status = 200, body = Admission), (status = 400, body = ErrorBody), (status = 401, body = ErrorBody),
        (status = 403, body = ErrorBody), (status = 404, body = ErrorBody), (status = 409, body = ErrorBody),
        (status = 502, body = ErrorBody), (status = 503, body = ErrorBody)))]
pub(super) async fn admit(
    State(state): State<AppState>,
    Extension(p): Extension<Principal>,
    Path(name): Path<String>,
) -> Result<Json<Admission>, ApiError> {
    allow_platform(&p, "machine.enrol")?;
    member_name(&name)?;
    let pool = audit_store(&state)?;
    let record = apelora_persistence::machine(pool, &name).await?;
    let result = admission(&state, &record).await?;
    if !result.admissible {
        let failed: Vec<String> = result
            .checks
            .iter()
            .filter(|c| c.status == apelora_domain::preflight::CheckStatus::Fail)
            .map(|c| format!("{}: {}", c.title, c.detail))
            .collect();
        return Err(conflict(
            "admission_blocked",
            format!("nothing was changed: {}", failed.join("; ")),
        ));
    }
    admin(&state)?.set_member_held(&name, false).await?;
    let mut tx = super::authz::begin(pool).await?;
    apelora_persistence::admit_machine(&mut *tx, &name, &p.actor_ref()).await?;
    let summary: Vec<String> = result
        .checks
        .iter()
        .map(|c| format!("{}={:?}", c.id, c.status))
        .collect();
    super::authz::audit_as(
        &mut tx,
        &p,
        "machine.admit",
        &name,
        &json!({ "role": p.role, "checks": summary }),
    )
    .await?;
    super::authz::commit(tx).await?;
    Ok(Json(result))
}

/// Forgets a machine that is not a cluster member (revoking an unused join token). Needs
/// `manage-infrastructure`; audited.
#[utoipa::path(delete, path = "/api/v1/machines/{name}", tag = "cluster", operation_id = "remove_machine",
    params(("name" = String, Path, description = "Machine name")),
    responses((status = 204), (status = 400, body = ErrorBody), (status = 401, body = ErrorBody),
        (status = 403, body = ErrorBody), (status = 404, body = ErrorBody), (status = 409, body = ErrorBody),
        (status = 502, body = ErrorBody), (status = 503, body = ErrorBody)))]
pub(super) async fn remove(
    State(state): State<AppState>,
    Extension(p): Extension<Principal>,
    headers: HeaderMap,
    Path(name): Path<String>,
) -> Result<StatusCode, ApiError> {
    allow_platform(&p, "hardware.delete")?;
    member_name(&name)?;
    let pool = audit_store(&state)?;
    let provider = admin(&state)?;
    apelora_persistence::machine(pool, &name).await?;
    if provider
        .cluster_members()
        .await?
        .iter()
        .any(|m| m.name == name)
    {
        return Err(conflict(
            "still_a_member",
            format!("{name} is a cluster member; evacuate it and remove it from the cluster first"),
        ));
    }
    // Deleting a machine from inventory needs another person's approval of exactly this machine.
    let approval = guard(
        &state,
        &p,
        &headers,
        "hardware.delete",
        &format!("machine:{name}"),
    )
    .await?;
    let revoked = provider.revoke_join_token(&name).await?;
    let mut tx = super::authz::begin(pool).await?;
    apelora_persistence::remove_machine(&mut *tx, &name).await?;
    super::authz::audit_as(
        &mut tx,
        &p,
        "machine.remove",
        &name,
        &json!({ "role": p.role, "tokenRevoked": revoked, "approval": approval }),
    )
    .await?;
    super::authz::commit(tx).await?;
    Ok(StatusCode::NO_CONTENT)
}
