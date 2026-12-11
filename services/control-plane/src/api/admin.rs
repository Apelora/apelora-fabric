// SPDX-License-Identifier: AGPL-3.0-only
//! Administration: API tokens (create, list, revoke) and what this control plane runs.
//!
//! A new token is returned once (`Cache-Control: no-store`); only its hash is stored and it
//! is never logged or audited. Creating and revoking tokens is audited with the same actions
//! as the command line (`token.create`, `token.revoke`).
//!
//! Containment: a token can never do more than the person or token that creates it (every
//! permission the token's role carries must be one the creator holds at platform level), a
//! `fabric-administrator` or `fabric-admin` token needs another person's approval
//! (`token.create_admin`), and every token expires (1–365 days, here and on the command line).
//! A token named by a built-in role key holds exactly that built-in role (`TokenRole`).

use super::authz::TokenRole;
use super::extract::Path;
use apelora_auth::Builtin;
use apelora_domain::{Permission, Role};
use axum::extract::State;
use axum::extract::rejection::JsonRejection;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa::ToSchema;
use uuid::Uuid;

use super::{API_VERSION, ApiError, AppState, Auth, ErrorBody, Principal, require};

/// Tokens always expire (API, command line and automation identities): at most a year, 90 days
/// by default.
pub(crate) const DEFAULT_TOKEN_DAYS: i64 = 90;
pub(crate) const MAX_TOKEN_DAYS: i64 = 365;

/// The lifetime of a new token in days: the default when none is asked for, and a refusal (not a
/// silent change) when the request is outside 1–365 days.
pub(crate) fn token_lifetime_days(requested: Option<i64>) -> Result<i64, String> {
    let days = requested.unwrap_or(DEFAULT_TOKEN_DAYS);
    if (1..=MAX_TOKEN_DAYS).contains(&days) {
        Ok(days)
    } else {
        Err(format!("tokens expire after 1–{MAX_TOKEN_DAYS} days"))
    }
}

/// The permission and approval target for creating a `fabric-administrator` or `fabric-admin`
/// token.
const CREATE_ADMIN: &str = "token.create_admin";
const CREATE_ADMIN_TARGET: &str = "token:fabric-admin";

/// An API token created with a role (`apl_…`), for scripts and automation. The secret is never
/// shown again.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TokenInfo {
    /// The token's id.
    pub id: Uuid,
    /// Who or what uses it.
    pub name: String,
    /// The role the token holds: a built-in role key (`fabric-administrator`,
    /// `application-operator`, `application-designer`, `auditor`) when `legacy` is false, or an
    /// older role's name (`fabric-admin`, `operator`, `studio-designer`, `auditor`) when it is
    /// true.
    pub role: TokenRoleName,
    /// True when the token holds an older role, whose reach is wider than the built-in role of
    /// the same family; false when it holds exactly the built-in role named by `role`.
    pub legacy: bool,
    /// RFC 3339.
    pub created_at: String,
    /// When it stops working (RFC 3339); absent for a token created before every token had to
    /// expire.
    pub expires_at: Option<String>,
    /// When it was revoked (RFC 3339); absent unless revoked.
    pub revoked_at: Option<String>,
    /// When it was last used (RFC 3339); absent if never.
    pub last_used_at: Option<String>,
}

/// API tokens, oldest first.
#[derive(Serialize, ToSchema)]
pub struct TokenList {
    /// One entry per token.
    pub items: Vec<TokenInfo>,
}

/// A new API token. It never holds more than its creator, and a `fabric-administrator` or
/// `fabric-admin` token needs another person's approval first.
#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CreateToken {
    /// Who or what uses it, e.g. "ci" or a person's name.
    pub name: String,
    /// The token's role: a built-in role key (exactly that role) or an older name (the older,
    /// wider role).
    pub role: TokenRoleName,
    /// 1–365 days; 90 when omitted.
    pub expires_in_days: Option<i64>,
}

/// The role of an API token. A built-in role key gives the token exactly that built-in role,
/// across the whole platform: `fabric-administrator` (runs the cluster; no tokens, people or
/// applications), `application-operator` (deploys and operates applications; no design),
/// `application-designer` (designs applications; cannot deploy) or `auditor` (reads, with the
/// audit trail). An older name gives the older role, which reaches further than the built-in
/// role of the same family: `fabric-admin` (everything, tokens and people included), `operator`
/// (design, deploy and operate, and read the cluster) or `studio-designer` (design, and read the
/// cluster). `auditor` tokens made before 11 December 2026 hold the older auditor role, which
/// also reads capacity; their record says `legacy: true`. Legacy API tokens are being retired in
/// favour of service identities, which take any role at any scope.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "kebab-case")]
pub enum TokenRoleName {
    FabricAdministrator,
    ApplicationOperator,
    ApplicationDesigner,
    Auditor,
    FabricAdmin,
    Operator,
    StudioDesigner,
}

impl TokenRoleName {
    /// A role by the name a request gives, exactly as the API reads its body.
    pub fn parse(s: &str) -> Option<Self> {
        serde_json::from_value(serde_json::Value::String(s.to_owned())).ok()
    }

    /// The role a new token named so gets.
    pub fn token_role(self) -> TokenRole {
        match self {
            Self::FabricAdministrator => TokenRole::Builtin(Builtin::FabricAdministrator),
            Self::ApplicationOperator => TokenRole::Builtin(Builtin::ApplicationOperator),
            Self::ApplicationDesigner => TokenRole::Builtin(Builtin::ApplicationDesigner),
            Self::Auditor => TokenRole::Builtin(Builtin::Auditor),
            Self::FabricAdmin => TokenRole::Legacy(Role::FabricAdmin),
            Self::Operator => TokenRole::Legacy(Role::Operator),
            Self::StudioDesigner => TokenRole::Legacy(Role::StudioDesigner),
        }
    }

    /// The name a token's role is shown by, and whether it is an older role.
    pub fn of(role: TokenRole) -> (Self, bool) {
        match role {
            TokenRole::Builtin(Builtin::FabricAdministrator) => (Self::FabricAdministrator, false),
            TokenRole::Builtin(Builtin::ApplicationOperator) => (Self::ApplicationOperator, false),
            TokenRole::Builtin(Builtin::ApplicationDesigner) => (Self::ApplicationDesigner, false),
            // `TokenRole::from_stored` reads no other built-in role.
            TokenRole::Builtin(_) => (Self::Auditor, false),
            TokenRole::Legacy(Role::FabricAdmin) => (Self::FabricAdmin, true),
            TokenRole::Legacy(Role::Operator) => (Self::Operator, true),
            TokenRole::Legacy(Role::StudioDesigner) => (Self::StudioDesigner, true),
            TokenRole::Legacy(Role::Auditor) => (Self::Auditor, true),
        }
    }
}

/// The new token. Store it now: it is never shown again.
#[derive(Serialize, ToSchema)]
pub struct TokenCreated {
    /// The token itself, shown only in this response.
    pub token: String,
    /// The token's record.
    pub info: TokenInfo,
}

/// Facts about this control plane and the Incus release it is pinned to.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SystemInfo {
    /// Apelora's version: the release tag without its `v` (`0.1.0-alpha.13`), or `0.0.0-dev`
    /// for a build that is not a release.
    pub version: String,
    /// The API's version, `v1`.
    pub api_version: String,
    /// Incus release Apelora is tested against (`upstream.lock.yaml`).
    pub incus_pinned: String,
    /// The Incus releases the pin follows: a long-term series such as "7.0", or "7" for every
    /// 7.x release.
    pub incus_series: String,
    /// Where the pin's packages come from: `stable` (the newest release) or `lts` (a long-term
    /// series).
    pub incus_channel: String,
    /// The Incus release this version of Apelora was last tested with, e.g. "7.0.2"; empty
    /// when none is recorded.
    pub incus_tested_release: String,
    /// Every certificate Apelora uses or trusts, with where it is used and when it expires: the
    /// web certificate, the Incus identities and server certificates, the trust bundle's
    /// authorities and the per-integration ones (design §3.4).
    pub certificates: Vec<CertificateStatus>,
    /// Incus as observed now: running version, clustering, or why it cannot be reached. (The
    /// public `/api/v1/health` says only whether it is reachable.)
    pub incus: super::IncusStatus,
}

pub use super::certificates::CertificateStatus;

pub(super) fn rfc3339(t: time::OffsetDateTime) -> String {
    t.format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_default()
}

fn info(r: apelora_persistence::TokenRecord) -> TokenInfo {
    // The database holds only the roles `TokenRole` reads (migration 0040); a token with any
    // other value is refused when used, and listed as the narrowest role.
    let (role, legacy) = TokenRoleName::of(
        TokenRole::from_stored(&r.role).unwrap_or(TokenRole::Builtin(Builtin::Auditor)),
    );
    TokenInfo {
        id: r.id,
        role,
        legacy,
        name: r.name,
        created_at: rfc3339(r.created_at),
        expires_at: r.expires_at.map(rfc3339),
        revoked_at: r.revoked_at.map(rfc3339),
        last_used_at: r.last_used_at.map(rfc3339),
    }
}

fn store(state: &AppState) -> Result<&apelora_persistence::Pool, ApiError> {
    match &state.auth {
        Auth::Tokens(pool) => Ok(pool),
        Auth::DisabledForDevelopment => Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "database_not_configured",
            "API tokens need a database (DATABASE_URL)",
        )),
    }
}

fn bad_request(msg: impl Into<String>) -> ApiError {
    ApiError::new(StatusCode::BAD_REQUEST, "invalid_request", msg)
}

/// API tokens, active and revoked (never the tokens themselves). Needs `manage-tokens`.
#[utoipa::path(get, path = "/api/v1/tokens", tag = "administration", operation_id = "tokens",
    responses((status = 200, body = TokenList), (status = 401, body = ErrorBody),
        (status = 403, body = ErrorBody), (status = 503, body = ErrorBody)))]
pub(super) async fn list(
    State(state): State<AppState>,
    Extension(p): Extension<Principal>,
) -> Result<Json<TokenList>, ApiError> {
    require(&p, Permission::ManageTokens)?;
    let items = apelora_persistence::list_tokens(store(&state)?)
        .await?
        .into_iter()
        .map(info)
        .collect();
    Ok(Json(TokenList { items }))
}

/// Creates an API token, shown only in this response. Needs `manage-tokens` and every permission
/// the token's role carries (a token never does more than its creator). A built-in role key
/// (`fabric-administrator`, `application-operator`, `application-designer`, `auditor`) gives the
/// token exactly that built-in role, across the whole platform; an older name (`fabric-admin`,
/// `operator`, `studio-designer`) gives the wider older role. The record answers the role and
/// whether it is an older one (`legacy`). A `fabric-administrator` or `fabric-admin` token also
/// needs another person's approval of `token.create_admin` on `token:fabric-admin`, sent as
/// `Apelora-Approval`; an API token cannot present one, so it cannot create such tokens. Legacy API tokens are being retired
/// in favour of service identities (`POST /api/v1/identity/service-identities`).
#[utoipa::path(post, path = "/api/v1/tokens", tag = "administration", operation_id = "create_token",
    request_body = CreateToken,
    params(("Apelora-Approval" = Option<Uuid>, Header, description = "For a fabric-administrator or fabric-admin token: the approval another person granted for token.create_admin on token:fabric-admin")),
    responses((status = 201, body = TokenCreated), (status = 400, body = ErrorBody),
        (status = 401, body = ErrorBody), (status = 403, body = ErrorBody),
        (status = 409, body = ErrorBody), (status = 503, body = ErrorBody)))]
pub(super) async fn create(
    State(state): State<AppState>,
    Extension(p): Extension<Principal>,
    headers: HeaderMap,
    body: Result<Json<CreateToken>, JsonRejection>,
) -> Result<Response, ApiError> {
    require(&p, Permission::ManageTokens)?;
    let Json(req) = body.map_err(|e| bad_request(e.body_text()))?;
    let role = req.role.token_role();
    let name = req.name.trim();
    if name.is_empty() || name.chars().count() > 64 || name.chars().any(char::is_control) {
        return Err(bad_request("the name must be 1–64 characters"));
    }
    let days = token_lifetime_days(req.expires_in_days).map_err(bad_request)?;
    let pool = store(&state)?;
    let missing = super::authz::beyond_caller(&p, role);
    if !missing.is_empty() {
        let message = format!(
            "a {} token could do what you may not: {}",
            role.name(),
            missing.join(", ")
        );
        super::authz::audit_alone(
            pool,
            &p,
            "token.create",
            name,
            "denied",
            None,
            &json!({ "role": role, "code": "token_exceeds_caller", "missing": missing }),
        )
        .await?;
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "token_exceeds_caller",
            message,
        ));
    }
    let approval = if role.needs_admin_approval() {
        if p.caller.is_none() {
            super::authz::audit_alone(
                pool,
                &p,
                "token.create",
                name,
                "denied",
                None,
                &json!({ "role": role, "code": "approval_unavailable" }),
            )
            .await?;
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "approval_unavailable",
                "a fabric-administrator or fabric-admin token needs another person's approval, which an API token cannot present: sign in as a person, or use the command line on the server",
            ));
        }
        super::authz::guard(&state, &p, &headers, CREATE_ADMIN, CREATE_ADMIN_TARGET).await?
    } else {
        None
    };
    let expires = time::OffsetDateTime::now_utc() + time::Duration::days(days);
    let mut tx = super::authz::begin(pool).await?;
    let (secret, rec) =
        apelora_persistence::create_token(&mut *tx, name, &role.stored(), Some(expires)).await?;
    super::authz::audit_as(
        &mut tx,
        &p,
        "token.create",
        &rec.name,
        &json!({ "id": rec.id, "role": rec.role, "by": p.role, "expiresInDays": days, "approval": approval }),
    )
    .await?;
    super::authz::commit(tx).await?;
    let mut res = (
        StatusCode::CREATED,
        Json(TokenCreated {
            token: secret,
            info: info(rec),
        }),
    )
        .into_response();
    let h = res.headers_mut();
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(header::PRAGMA, HeaderValue::from_static("no-cache"));
    Ok(res)
}

/// Revokes an API token; it stops working at once. Needs `manage-tokens`.
#[utoipa::path(delete, path = "/api/v1/tokens/{id}", tag = "administration", operation_id = "revoke_token",
    params(("id" = Uuid, Path, description = "Token id")),
    responses((status = 204), (status = 401, body = ErrorBody), (status = 403, body = ErrorBody),
        (status = 404, body = ErrorBody), (status = 503, body = ErrorBody)))]
pub(super) async fn revoke(
    State(state): State<AppState>,
    Extension(p): Extension<Principal>,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, ApiError> {
    require(&p, Permission::ManageTokens)?;
    let pool = store(&state)?;
    let mut tx = super::authz::begin(pool).await?;
    apelora_persistence::revoke_token(&mut *tx, id).await?;
    super::authz::audit_as(
        &mut tx,
        &p,
        "token.revoke",
        &id.to_string(),
        &json!({ "by": p.role }),
    )
    .await?;
    super::authz::commit(tx).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// The Incus release Apelora is pinned to (`upstream.lock.yaml`, e.g. `v7.0.2`).
pub(super) fn pinned_incus() -> String {
    lock_value(include_str!("../../../../upstream.lock.yaml"), "pinned_tag")
}

/// The value of `key:` inside the `incus:` block of `upstream.lock.yaml`.
fn lock_value(lock: &str, key: &str) -> String {
    let mut inside = false;
    for line in lock.lines() {
        if line == "  incus:" {
            inside = true;
            continue;
        }
        if inside && line.starts_with("  ") && !line.starts_with("    ") {
            break;
        }
        if inside && let Some(v) = line.trim().strip_prefix(&format!("{key}:")) {
            return v.trim().trim_matches('"').to_owned();
        }
    }
    String::new()
}

/// Versions of this control plane and the Incus release it is pinned to, and when the
/// certificates Apelora uses to reach Incus expire, and Incus as observed now (running version,
/// or the error that keeps it unreachable). Needs `read-inventory`.
#[utoipa::path(get, path = "/api/v1/system", tag = "system", operation_id = "system",
    responses((status = 200, body = SystemInfo), (status = 401, body = ErrorBody), (status = 403, body = ErrorBody)))]
pub(super) async fn system(
    State(state): State<AppState>,
    Extension(p): Extension<Principal>,
) -> Result<Json<SystemInfo>, ApiError> {
    require(&p, Permission::ReadInventory)?;
    const LOCK: &str = include_str!("../../../../upstream.lock.yaml");
    // Incus first: in CA mode its server certificate is the one this handshake presents.
    let incus = super::incus_status(&state.provider).await;
    let certificates = super::certificates::inventory(&state).await;
    Ok(Json(SystemInfo {
        version: apelora_domain::VERSION.into(),
        api_version: API_VERSION.into(),
        incus_pinned: lock_value(LOCK, "pinned_tag"),
        incus_series: lock_value(LOCK, "series"),
        incus_channel: lock_value(LOCK, "channel"),
        incus_tested_release: lock_value(LOCK, "tested_release"),
        certificates,
        incus,
    }))
}

#[cfg(test)]
mod tests {
    #[test]
    fn tokens_live_one_to_365_days_and_90_by_default() {
        use super::token_lifetime_days as days;
        assert_eq!(days(None), Ok(90));
        assert_eq!(days(Some(1)), Ok(1));
        assert_eq!(days(Some(365)), Ok(365));
        for refused in [0, -1, 366, i64::MAX] {
            assert_eq!(
                days(Some(refused)),
                Err("tokens expire after 1–365 days".to_owned()),
                "{refused}"
            );
        }
    }

    #[test]
    fn the_pinned_incus_release_is_read_from_the_lock_file() {
        const LOCK: &str = include_str!("../../../../upstream.lock.yaml");
        assert!(super::lock_value(LOCK, "pinned_tag").starts_with("v7."));
        assert_eq!(super::lock_value(LOCK, "series"), "7");
        assert_eq!(super::lock_value(LOCK, "channel"), "stable");
        assert_eq!(super::lock_value(LOCK, "missing"), "");
    }
}
