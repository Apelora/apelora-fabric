// SPDX-License-Identifier: AGPL-3.0-only
//! Accounts of an organisation at container registries (ADR 0035): list, set and remove them. No
//! route returns a password, and no error, audit entry or log line repeats one. The control plane
//! opens an account only to look an image up; the worker, to have Incus fetch one.

use apelora_auth::{Resource, Scope};
use apelora_domain::images::{Coverage, normalise};
use apelora_persistence::registry_accounts::{self as db, Account, Listed};
use axum::extract::State;
use axum::extract::rejection::JsonRejection;
use axum::http::StatusCode;
use axum::{Extension, Json};
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa::{IntoParams, ToSchema};
use uuid::Uuid;

use super::admin::rfc3339;
use super::authz::{allow, audit_alone, audit_scoped, begin, commit, filter_for};
use super::deploy::{bad_request, store};
use super::extract::{Path, Query};
use super::identity::{hide_missing, resource_of};
use super::registry::{ACCOUNTS, REFUSED};
use super::secrets::keys;
use super::storage::not_found;
use super::{ApiError, AppState, ErrorBody, Principal};

type Res<T> = Result<T, ApiError>;

const PERMISSION: &str = "registry.manage";
/// Tokens of some registries are long; nothing longer is a password.
const MAX_PASSWORD: usize = 8 * 1024;

/// What may be shown about an account. Its password is never shown.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RegistryAccount {
    pub id: Uuid,
    /// The registry, for example `https://ghcr.io`.
    pub server: String,
    /// The user name at the registry.
    pub username: String,
    /// When this password was set (RFC 3339).
    pub updated_at: String,
    /// Who set it: a stable id.
    pub updated_by: String,
    /// The name they had then.
    pub updated_by_name: String,
}

impl From<Listed> for RegistryAccount {
    fn from(a: Listed) -> Self {
        Self {
            id: a.id,
            server: a.server,
            username: a.username,
            updated_at: rfc3339(a.updated_at),
            updated_by: a.updated_by,
            updated_by_name: a.updated_by_name,
        }
    }
}

/// An organisation's accounts at registries.
#[derive(Serialize, ToSchema)]
pub struct RegistryAccountList {
    /// The control plane has a key file (`APELORA_SECRET_KEY_FILE`); without one no account can
    /// be set.
    pub configured: bool,
    /// By registry.
    pub items: Vec<RegistryAccount>,
    /// The registries an account can be set for: those of `APELORA_IMAGE_REGISTRIES` that no
    /// mirror stands in for.
    pub registries: Vec<String>,
}

/// The account as it was set.
#[derive(Serialize, ToSchema)]
pub struct RegistryAccountSet {
    pub account: RegistryAccount,
    /// The registry accepted the user name and the password. `false`: it asked for none, so
    /// Apelora does not know whether they are right.
    pub checked: bool,
}

/// An account at a registry.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct SetRegistryAccount {
    /// The registry, one of `registries` in the list.
    pub server: String,
    /// The user name: 1 to 255 characters.
    pub username: String,
    /// The password, or better an access token that may only read images: 1 to 8192 bytes.
    #[schema(format = Password, write_only)]
    pub password: String,
}

#[derive(Deserialize, IntoParams)]
pub(super) struct AccountPath {
    /// Organisation id.
    org: Uuid,
    /// The account's id.
    account: Uuid,
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(super) struct ConfirmAccount {
    /// The registry's address, typed again by the person removing the account.
    confirm: String,
}

/// The organisation, if the caller may manage its accounts.
async fn organization(state: &AppState, p: &Principal, org: Uuid) -> Res<Resource> {
    let res = resource_of(store(state)?, &Scope::Organization { id: org })
        .await
        .map_err(|e| hide_missing(p, e, PERMISSION, &Resource::platform()))?;
    allow(p, PERMISSION, &res)?;
    Ok(res)
}

/// The accounts at `server` of the organisations in which the caller designs, opened: one more
/// than a lookup tries, so that it can say that there are others.
pub(super) async fn of_caller(state: &AppState, p: &Principal, server: &str) -> Res<Vec<Account>> {
    let Ok(pool) = store(state) else {
        return Ok(Vec::new());
    };
    // A mirror is asked without an account.
    if state.image_mirrors.coverage(server) != Coverage::Upstream {
        return Ok(Vec::new());
    }
    let server = normalise(server);
    let most = i64::try_from(ACCOUNTS + 1).unwrap_or(i64::MAX);
    let stored = db::reachable(pool, &filter_for(p, "application.design"), &server, most).await?;
    if stored.is_empty() {
        return Ok(Vec::new());
    }
    let keys = keys(state)?;
    let mut open = Vec::new();
    for s in &stored {
        match s.open(keys) {
            Ok(a) => open.push(a),
            Err(e) => {
                tracing::error!(organization = %s.organization, registry = %server, error = %e, "a registry account does not open; set it again");
            }
        }
    }
    Ok(open)
}

/// The organisation's accounts at container registries: the registry, the user name, and who set
/// each. Never a password. Needs `registry.manage` on the organisation.
#[utoipa::path(get, path = "/api/v1/identity/organizations/{org}/registry-accounts", tag = "identity", operation_id = "registry_accounts",
    params(("org" = Uuid, Path, description = "Organisation id")),
    responses((status = 200, body = RegistryAccountList), (status = 401, body = ErrorBody), (status = 403, body = ErrorBody),
        (status = 404, body = ErrorBody)))]
pub(super) async fn list(
    State(state): State<AppState>,
    Extension(p): Extension<Principal>,
    Path(org): Path<Uuid>,
) -> Res<Json<RegistryAccountList>> {
    organization(&state, &p, org).await?;
    Ok(Json(RegistryAccountList {
        configured: state.secret_keys.is_some(),
        items: db::list(store(&state)?, org)
            .await?
            .into_iter()
            .map(Into::into)
            .collect(),
        registries: state.registries.for_accounts(&state.image_mirrors),
    }))
}

/// Sets the organisation's account at a registry, or replaces it. Apelora signs in with it first
/// and stores nothing when the registry refuses. Everybody who designs or deploys an application
/// of the organisation can then use every image the account may read. The answer never holds the
/// password, and nothing returns it later. Needs `registry.manage` on the organisation; audited
/// without the password.
#[utoipa::path(put, path = "/api/v1/identity/organizations/{org}/registry-accounts", tag = "identity", operation_id = "set_registry_account",
    params(("org" = Uuid, Path, description = "Organisation id")), request_body = SetRegistryAccount,
    responses((status = 200, body = RegistryAccountSet), (status = 400, body = ErrorBody), (status = 401, body = ErrorBody),
        (status = 403, body = ErrorBody), (status = 404, body = ErrorBody), (status = 500, body = ErrorBody),
        (status = 502, body = ErrorBody), (status = 503, body = ErrorBody)))]
pub(super) async fn set(
    State(state): State<AppState>,
    Extension(p): Extension<Principal>,
    Path(org): Path<Uuid>,
    body: Result<Json<SetRegistryAccount>, JsonRejection>,
) -> Res<Json<RegistryAccountSet>> {
    let res = organization(&state, &p, org).await?;
    let keys = keys(&state)?;
    // A fixed message: the parser's own could repeat a piece of the password.
    let Json(b) = body.map_err(|_| {
        bad_request(
            "send the account as JSON: {\"server\": \"…\", \"username\": \"…\", \"password\": \"…\"}",
        )
    })?;
    let account = Account {
        server: normalise(&b.server),
        username: b.username.trim().to_owned(),
        password: b.password,
    };
    // A colon would end the user name where the two are sent together.
    if !(1..=255).contains(&account.username.chars().count())
        || account
            .username
            .contains(|c: char| c.is_control() || c == ':')
    {
        return Err(bad_request(
            "a user name has 1 to 255 characters, without ':'",
        ));
    }
    if account.password.is_empty()
        || account.password.len() > MAX_PASSWORD
        || account.password.contains(char::is_control)
    {
        return Err(bad_request(format!(
            "a password has 1 to {MAX_PASSWORD} bytes on one line"
        )));
    }
    if !state
        .registries
        .for_accounts(&state.image_mirrors)
        .contains(&account.server)
    {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "registry_not_listed",
            format!(
                "Apelora uses no account at this registry: it is not in {}, or a mirror stands in for it. An administrator changes that.",
                super::registry::REGISTRIES
            ),
        ));
    }
    let by = p.actor_ref();
    let tried = state.registries.try_account(&by, &account).await;
    if let Err(e) = &tried
        && e.code == REFUSED
    {
        // Nothing changed, so there is no transaction to share. Without this entry, guessing
        // passwords of a registry through Apelora would leave no trace.
        audit_alone(
            store(&state)?,
            &p,
            "registry_account.set",
            &format!("organization:{org}"),
            "failed",
            Some(&res),
            &json!({ "registry": account.server, "username": account.username, "reason": REFUSED }),
        )
        .await?;
    }
    let checked = tried?;
    let mut tx = begin(store(&state)?).await?;
    let saved = match db::set_in(&mut tx, keys, org, &account, (&by, &p.name)).await? {
        Ok(s) => s,
        Err(e) => {
            tracing::error!(organization = %org, registry = %account.server, error = %e, "a registry account could not be sealed");
            return Err(ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "secret_not_sealed",
                "the password could not be encrypted; nothing was stored",
            ));
        }
    };
    audit_scoped(
        &mut tx,
        &p,
        "registry_account.set",
        &format!("organization:{org}/registry-account:{}", saved.id),
        "success",
        Some(&res),
        &json!({ "registry": saved.server, "username": saved.username, "version": saved.version, "checked": checked }),
    )
    .await?;
    commit(tx).await?;
    Ok(Json(RegistryAccountSet {
        account: saved.into(),
        checked,
    }))
}

/// Removes an account from Apelora. Incus keeps the address it fetched an image from, with the
/// password in it, for as long as it keeps the image: withdraw the password at the registry too.
/// What runs goes on. Until it is set again, images that
/// need it can no longer be looked up or deployed, and a replica that is lost is not made again.
/// The registry's address is typed again to confirm. Needs `registry.manage` on the organisation;
/// audited.
#[utoipa::path(delete, path = "/api/v1/identity/organizations/{org}/registry-accounts/{account}", tag = "identity", operation_id = "remove_registry_account",
    params(AccountPath, ConfirmAccount),
    responses((status = 204), (status = 400, body = ErrorBody), (status = 401, body = ErrorBody),
        (status = 403, body = ErrorBody), (status = 404, body = ErrorBody)))]
pub(super) async fn remove(
    State(state): State<AppState>,
    Extension(p): Extension<Principal>,
    Path(AccountPath { org, account }): Path<AccountPath>,
    query: Result<Query<ConfirmAccount>, ApiError>,
) -> Res<StatusCode> {
    let res = organization(&state, &p, org).await?;
    let Query(req) = query?;
    let mut tx = begin(store(&state)?).await?;
    let gone = db::remove_in(&mut tx, org, account)
        .await?
        .ok_or_else(|| not_found(format!("registry account {account}")))?;
    // Not committed: the account stays.
    if normalise(&req.confirm) != gone.server {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "confirmation_mismatch",
            format!("type the registry's address ({}) to confirm", gone.server),
        ));
    }
    audit_scoped(
        &mut tx,
        &p,
        "registry_account.remove",
        &format!("organization:{org}/registry-account:{account}"),
        "success",
        Some(&res),
        &json!({ "registry": gone.server, "username": gone.username }),
    )
    .await?;
    commit(tx).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
#[path = "registry_accounts_tests.rs"]
pub(super) mod tests;
