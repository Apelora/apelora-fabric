// SPDX-License-Identifier: AGPL-3.0-only
//! The access review report: who holds which role now, since when, through which group, and when
//! they were last seen. For the periodic review that auditors ask for. It covers the whole
//! installation, so it needs `audit.read` and `user.view` at platform level, and each report is
//! audited (`access_review.exported`) before it is sent.

use apelora_auth::{Builtin, Conditions};
use apelora_persistence::access_review::{HeldRole, held_roles};
use axum::Json;
use axum::extract::{Extension, State};
use axum::http::header;
use axum::response::IntoResponse;
use serde::Serialize;
use serde_json::json;
use time::OffsetDateTime;
use utoipa::ToSchema;
use uuid::Uuid;

use super::audit::csv_field;
use super::authz::{allow_platform, audit_alone};
use super::deploy::store;
use super::{ApiError, AppState, ErrorBody, Principal};

/// Who holds which role now.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AccessReview {
    /// RFC 3339.
    pub generated_at: String,
    /// One entry for each way a role is held: a person with a role through two groups has two.
    pub items: Vec<AccessReviewItem>,
}

/// Where a role comes from.
#[derive(Clone, Copy, Serialize, ToSchema)]
#[serde(rename_all = "kebab-case")]
pub enum RoleType {
    /// One of Apelora's roles.
    Builtin,
    /// Made here, with permissions of its own.
    Custom,
    /// An older role that only API tokens hold, with a wider reach than the built-in role of a
    /// similar name.
    Legacy,
}

/// One role that somebody or something holds.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AccessReviewItem {
    /// `user`, `service` (an automation or other service identity), `token` (a platform-wide API
    /// token), or `group`: whoever signs in with that group at an identity provider or directory.
    /// Apelora does not know its members until they sign in.
    pub holder_type: String,
    pub holder_id: Uuid,
    /// The user name, or the name of the identity, token or group.
    pub holder: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    /// How a person signs in: `local`, the directory's name or the identity provider's issuer.
    /// For a group, where its members come from.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// False for a disabled person or identity, whose role counts again when they are enabled, and
    /// for an expired identity.
    pub enabled: bool,
    /// The role's name.
    pub role: String,
    pub role_type: RoleType,
    /// What a custom role allows. Its name says nothing about that.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub custom_permissions: Option<Vec<String>>,
    /// `platform`, `organization`, `project`, `application` or `pool`.
    pub scope_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    /// Two projects of an organization can have the same name. Missing for the platform and pools.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scope_id: Option<Uuid>,
    /// The Apelora group the person has the role through, after its organization. Missing when the
    /// role is their own.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub via_group: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub via_group_id: Option<Uuid>,
    /// What to revoke to end this. Missing for an API token, which is revoked itself.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub assignment_id: Option<Uuid>,
    pub conditions: Conditions,
    /// Given for a few hours as emergency access.
    pub emergency: bool,
    /// Since when, RFC 3339. Through a group: the later of joining it and the group getting the role.
    pub since: String,
    /// Who gave the role. Missing for API tokens: the audit trail has it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub granted_by: Option<String>,
    /// The same as the audit trail names them, such as `user:<id>`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub granted_by_ref: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
    /// When the holder last used Apelora in any way, a personal token included. It does not say
    /// when they last used this role.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_seen_at: Option<String>,
    /// People only: whether two-step sign-in is on for a local account, or the person has signed
    /// in through their identity provider with a second factor.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub second_factor: Option<bool>,
}

fn rfc3339(t: OffsetDateTime) -> String {
    t.format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_default()
}

fn item(r: HeldRole) -> AccessReviewItem {
    let (role, role_type) = match (r.custom_role, r.builtin_role) {
        (Some(name), _) => (name, RoleType::Custom),
        (None, Some(key)) => {
            // An API token keeps a built-in role with a prefix, and an older role without one.
            let builtin = match r.holder_type.as_str() {
                "token" => key.strip_prefix("builtin:"),
                _ => Some(key.as_str()),
            };
            builtin
                .and_then(Builtin::parse)
                .map_or((key.clone(), RoleType::Legacy), |b| {
                    (b.name().to_owned(), RoleType::Builtin)
                })
        }
        (None, None) => (String::new(), RoleType::Custom),
    };
    AccessReviewItem {
        holder_type: r.holder_type,
        holder_id: r.holder_id,
        holder: r.holder,
        email: r.email,
        source: r.source,
        enabled: r.enabled,
        role,
        role_type,
        custom_permissions: r.custom_permissions,
        scope_type: r.scope_type,
        scope: r.scope_name,
        scope_id: r.scope_id,
        via_group: r.via_group,
        via_group_id: r.via_group_id,
        assignment_id: r.assignment_id,
        conditions: serde_json::from_value(r.conditions).unwrap_or_default(),
        emergency: r.emergency,
        since: rfc3339(r.since),
        granted_by: r.granted_by,
        granted_by_ref: r.granted_by_ref,
        reason: r.reason,
        expires_at: r.expires_at.map(rfc3339),
        last_seen_at: r.last_seen_at.map(rfc3339),
        second_factor: r.second_factor,
    }
}

const CSV_HEADER: &str = "holderType,holder,email,source,enabled,role,roleType,customPermissions,scopeType,scope,viaGroup,conditions,emergency,since,grantedBy,reason,expiresAt,lastSeenAt,secondFactor,holderId,scopeId,viaGroupId,assignmentId,grantedByRef\r\n";

fn csv_line(i: &AccessReviewItem) -> String {
    let yes_no = |b: bool| if b { "yes" } else { "no" }.to_owned();
    let text = |v: &Option<String>| v.clone().unwrap_or_default();
    let id = |v: Option<Uuid>| v.map(|v| v.to_string()).unwrap_or_default();
    let mut conditions = Vec::new();
    if i.conditions.require_mfa {
        conditions.push("second factor".to_owned());
    }
    if let Some(kinds) = &i.conditions.environments {
        let kinds: Vec<String> = kinds
            .iter()
            .filter_map(|k| serde_json::to_value(k).ok()?.as_str().map(str::to_owned))
            .collect();
        conditions.push(format!("only {}", kinds.join(" and ")));
    }
    let fields = [
        i.holder_type.clone(),
        i.holder.clone(),
        text(&i.email),
        text(&i.source),
        yes_no(i.enabled),
        i.role.clone(),
        match i.role_type {
            RoleType::Builtin => "builtin",
            RoleType::Custom => "custom",
            RoleType::Legacy => "legacy",
        }
        .to_owned(),
        i.custom_permissions
            .as_ref()
            .map(|p| p.join(" "))
            .unwrap_or_default(),
        i.scope_type.clone(),
        text(&i.scope),
        text(&i.via_group),
        conditions.join("; "),
        yes_no(i.emergency),
        i.since.clone(),
        text(&i.granted_by),
        text(&i.reason),
        text(&i.expires_at),
        text(&i.last_seen_at),
        i.second_factor.map(yes_no).unwrap_or_default(),
        i.holder_id.to_string(),
        id(i.scope_id),
        id(i.via_group_id),
        id(i.assignment_id),
        text(&i.granted_by_ref),
    ];
    let mut line = fields.map(|f| csv_field(&f)).join(",");
    line.push_str("\r\n");
    line
}

/// The report's entries, on the record before they leave: a report that cannot be audited is not
/// given.
async fn entries(
    state: &AppState,
    p: &Principal,
    format: &str,
) -> Result<Vec<AccessReviewItem>, ApiError> {
    allow_platform(p, "audit.read")?;
    allow_platform(p, "user.view")?;
    let pool = store(state)?;
    let items: Vec<_> = held_roles(pool).await?.into_iter().map(item).collect();
    audit_alone(
        pool,
        p,
        "access_review.exported",
        "access-review",
        "success",
        None,
        &json!({ "format": format, "entries": items.len() }),
    )
    .await?;
    Ok(items)
}

const NO_STORE: (header::HeaderName, &str) = (header::CACHE_CONTROL, "no-store");

/// Who holds which role now, for an access review: people, service identities, API tokens, and
/// groups whose members an identity provider or directory decides. Roles that were revoked or
/// have expired are in the audit trail instead. Needs `audit.read` and `user.view` at platform
/// level; audited as `access_review.exported`.
#[utoipa::path(get, path = "/api/v1/identity/access-review", tag = "identity", operation_id = "access_review",
    responses((status = 200, body = AccessReview), (status = 401, body = ErrorBody),
        (status = 403, body = ErrorBody), (status = 503, body = ErrorBody)))]
pub(super) async fn report(
    State(state): State<AppState>,
    Extension(p): Extension<Principal>,
) -> Result<impl IntoResponse, ApiError> {
    let items = entries(&state, &p, "json").await?;
    let generated_at = rfc3339(OffsetDateTime::now_utc());
    Ok((
        [NO_STORE],
        Json(AccessReview {
            generated_at,
            items,
        }),
    ))
}

/// The access review as a CSV file for a spreadsheet, with a header row. The same entries and the
/// same permissions as `GET /api/v1/identity/access-review`; audited the same way.
#[utoipa::path(get, path = "/api/v1/identity/access-review/export", tag = "identity", operation_id = "access_review_export",
    responses((status = 200, description = "The report as CSV with a header row", content((String = "text/csv"))),
        (status = 401, body = ErrorBody), (status = 403, body = ErrorBody), (status = 503, body = ErrorBody)))]
pub(super) async fn export(
    State(state): State<AppState>,
    Extension(p): Extension<Principal>,
) -> Result<impl IntoResponse, ApiError> {
    let items = entries(&state, &p, "csv").await?;
    let mut out = CSV_HEADER.to_owned();
    items.iter().for_each(|i| out.push_str(&csv_line(i)));
    let name = format!(
        "attachment; filename=\"apelora-access-review-{}.csv\"",
        OffsetDateTime::now_utc().date()
    );
    Ok((
        [NO_STORE, (header::CONTENT_TYPE, "text/csv; charset=utf-8")],
        [(header::CONTENT_DISPOSITION, name)],
        out,
    ))
}

#[cfg(test)]
#[path = "access_review/tests.rs"]
mod tests;
