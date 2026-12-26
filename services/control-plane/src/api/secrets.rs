// SPDX-License-Identifier: AGPL-3.0-only
//! Secrets of an application (ADR 0033): set, replace, generate and remove one, and list what
//! there is. No route returns a value, and no error or audit entry repeats one. The control plane
//! only seals; the worker opens a secret when it delivers it to an instance.

use apelora_persistence::secrets::{self as db, Keys, Listed, MAX_VALUE, Set, Value, Write};
use axum::extract::State;
use axum::extract::rejection::JsonRejection;
use axum::http::StatusCode;
use axum::{Extension, Json};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa::{IntoParams, ToSchema};

use super::admin::rfc3339;
use super::authz::{allow, audit_scoped, begin, commit};
use super::deploy::{bad_request, store};
use super::extract::{Path, Query};
use super::manage::load;
use super::storage::not_found;
use super::{ApiError, AppState, ErrorBody, Principal};

type Res<T> = Result<T, ApiError>;

const PERMISSION: &str = "application.secret.manage";

/// What may be shown about a secret. Its value is never shown.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SecretItem {
    /// Its name in the application; a design refers to it by this name.
    pub name: String,
    /// Counts up each time the value is replaced.
    pub version: i32,
    /// When the name was first set (RFC 3339).
    pub created_at: String,
    /// When the present value was set (RFC 3339).
    pub updated_at: String,
    /// Who set the present value: a stable id.
    pub updated_by: String,
    /// The name they had then.
    pub updated_by_name: String,
}

impl From<Listed> for SecretItem {
    fn from(s: Listed) -> Self {
        Self {
            name: s.name,
            version: s.version,
            created_at: rfc3339(s.created_at),
            updated_at: rfc3339(s.updated_at),
            updated_by: s.updated_by,
            updated_by_name: s.updated_by_name,
        }
    }
}

/// An application's secrets.
#[derive(Serialize, ToSchema)]
pub struct SecretList {
    /// The control plane has a key file (`APELORA_SECRET_KEY_FILE`); without one no secret can be
    /// set.
    pub configured: bool,
    /// By name.
    pub items: Vec<SecretItem>,
}

/// A secret's new value.
#[derive(Deserialize, ToSchema)]
pub struct SetSecret {
    /// The value, delivered to the instance exactly as it is sent: 1 to 16384 bytes of text.
    #[schema(format = Password, write_only)]
    pub value: String,
}

/// How to generate a secret.
#[derive(Deserialize, Default, ToSchema)]
#[serde(default)]
pub struct GenerateSecret {
    /// Replace the value when the secret is set already. Without it, a secret that is set
    /// answers 409 and keeps its value.
    pub replace: bool,
}

#[derive(Deserialize, IntoParams)]
pub(super) struct SecretPath {
    /// Application name.
    name: String,
    /// The secret's name: 1 to 63 lower-case letters, digits, `.`, `_` and `-`, starting with a
    /// letter or digit.
    secret: String,
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(super) struct ConfirmSecret {
    /// The secret's name, typed again by the person removing it.
    confirm: String,
}

pub(super) fn keys(state: &AppState) -> Res<&Keys> {
    state.secret_keys.as_deref().ok_or_else(|| {
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "secret_store_not_configured",
            "secrets cannot be stored: an administrator makes a key file and sets APELORA_SECRET_KEY_FILE for the control plane and the workers",
        )
    })
}

fn named(secret: &str) -> Res<()> {
    if db::valid_name(secret) {
        Ok(())
    } else {
        Err(bad_request(
            "a secret's name has 1 to 63 lower-case letters, digits, '.', '_' and '-', and starts with a letter or digit",
        ))
    }
}

/// Seals and stores the value, with its audit entry in the same transaction.
async fn save(
    state: &AppState,
    p: &Principal,
    SecretPath { name, secret }: SecretPath,
    value: impl FnOnce() -> Res<Value>,
    replace: bool,
    generated: bool,
) -> Res<Json<SecretItem>> {
    let (row, res) = load(state, p, &name).await?;
    allow(p, PERMISSION, &res)?;
    named(&secret)?;
    let keys = keys(state)?;
    let value = value()?;
    let by = p.actor_ref();
    let write = Write {
        by: &by,
        by_name: &p.name,
        replace,
    };
    let mut tx = begin(store(state)?).await?;
    let saved = match db::set_in(&mut tx, keys, row.id, &secret, &value, &write).await? {
        Set::Done(s) => s,
        Set::Exists => {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "secret_exists",
                format!("secret {secret} is set already; ask to replace it to give it a new value"),
            ));
        }
        Set::Seal(e) => {
            // Its name, as in the audit trail; the value is never part of an error.
            let target = format!("application:{name}/secret:{secret}");
            tracing::error!(%target, error = %e, "a secret could not be sealed");
            return Err(ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "secret_not_sealed",
                "the secret could not be encrypted; nothing was stored",
            ));
        }
    };
    audit_scoped(
        &mut tx,
        p,
        "application.secret.set",
        &format!("application:{name}/secret:{secret}"),
        "success",
        Some(&res),
        &json!({ "application": name, "secret": secret, "version": saved.version,
                 "generated": generated }),
    )
    .await?;
    commit(tx).await?;
    Ok(Json(saved.into()))
}

/// The application's secrets by name: their versions, when each was set and by whom. Never a
/// value. Needs `application.view`.
#[utoipa::path(get, path = "/api/v1/applications/{name}/secrets", tag = "applications", operation_id = "application_secrets",
    params(("name" = String, Path, description = "Application name")),
    responses((status = 200, body = SecretList), (status = 401, body = ErrorBody), (status = 403, body = ErrorBody),
        (status = 404, body = ErrorBody)))]
pub(super) async fn list(
    State(state): State<AppState>,
    Extension(p): Extension<Principal>,
    Path(name): Path<String>,
) -> Res<Json<SecretList>> {
    let (row, _) = load(&state, &p, &name).await?;
    Ok(Json(SecretList {
        configured: state.secret_keys.is_some(),
        items: db::list(store(&state)?, row.id)
            .await?
            .into_iter()
            .map(Into::into)
            .collect(),
    }))
}

/// Sets a secret, or replaces its value. The answer never holds the value, and nothing returns it
/// later. Instances that run keep the value they were made with; the next deployment replaces
/// them. Needs `application.secret.manage`; audited without the value.
#[utoipa::path(put, path = "/api/v1/applications/{name}/secrets/{secret}", tag = "applications", operation_id = "set_application_secret",
    params(SecretPath), request_body = SetSecret,
    responses((status = 200, body = SecretItem), (status = 400, body = ErrorBody), (status = 401, body = ErrorBody),
        (status = 403, body = ErrorBody), (status = 404, body = ErrorBody), (status = 500, body = ErrorBody),
        (status = 503, body = ErrorBody)))]
pub(super) async fn set(
    State(state): State<AppState>,
    Extension(p): Extension<Principal>,
    Path(at): Path<SecretPath>,
    body: Result<Json<SetSecret>, JsonRejection>,
) -> Res<Json<SecretItem>> {
    let value = || {
        // A fixed message: the parser's own could repeat a piece of the value.
        let Json(b) =
            body.map_err(|_| bad_request("send the value as JSON: {\"value\": \"…\"}"))?;
        if b.value.is_empty() || b.value.len() > MAX_VALUE {
            return Err(bad_request(format!(
                "a secret's value has 1 to {MAX_VALUE} bytes"
            )));
        }
        Ok(Value(b.value.into_bytes()))
    };
    save(&state, &p, at, value, true, false).await
}

/// Generates a value of 43 letters, digits, `-` and `_` (256 random bits) and stores it. The
/// value is shown to nobody. Needs `application.secret.manage`; audited.
#[utoipa::path(post, path = "/api/v1/applications/{name}/secrets/{secret}/generate", tag = "applications", operation_id = "generate_application_secret",
    params(SecretPath), request_body = GenerateSecret,
    responses((status = 200, body = SecretItem), (status = 400, body = ErrorBody), (status = 401, body = ErrorBody),
        (status = 403, body = ErrorBody), (status = 404, body = ErrorBody), (status = 409, body = ErrorBody),
        (status = 503, body = ErrorBody)))]
pub(super) async fn generate(
    State(state): State<AppState>,
    Extension(p): Extension<Principal>,
    Path(at): Path<SecretPath>,
    body: Result<Json<GenerateSecret>, JsonRejection>,
) -> Res<Json<SecretItem>> {
    let Json(req) = body.map_err(|e| bad_request(e.body_text()))?;
    let value = || {
        let mut random = [0_u8; 32];
        getrandom::fill(&mut random).map_err(|_| {
            ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "secret_not_sealed",
                "this host gave no random numbers; nothing was stored",
            )
        })?;
        Ok(Value(URL_SAFE_NO_PAD.encode(random).into_bytes()))
    };
    save(&state, &p, at, value, req.replace, true).await
}

/// Removes a secret; its value is gone. Instances that have it keep their file until they are
/// replaced, and a design that names it cannot be deployed until it is set again. Its name is
/// typed again to confirm. Needs `application.secret.manage`; audited.
#[utoipa::path(delete, path = "/api/v1/applications/{name}/secrets/{secret}", tag = "applications", operation_id = "remove_application_secret",
    params(SecretPath, ConfirmSecret),
    responses((status = 204), (status = 400, body = ErrorBody), (status = 401, body = ErrorBody),
        (status = 403, body = ErrorBody), (status = 404, body = ErrorBody)))]
pub(super) async fn remove(
    State(state): State<AppState>,
    Extension(p): Extension<Principal>,
    Path(SecretPath { name, secret }): Path<SecretPath>,
    query: Result<Query<ConfirmSecret>, ApiError>,
) -> Res<StatusCode> {
    let (row, res) = load(&state, &p, &name).await?;
    allow(&p, PERMISSION, &res)?;
    let Query(req) = query?;
    named(&secret)?;
    if req.confirm != secret {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "confirmation_mismatch",
            format!("type the secret's name ({secret}) to confirm"),
        ));
    }
    let mut tx = begin(store(&state)?).await?;
    if !db::remove_in(&mut tx, row.id, &secret).await? {
        return Err(not_found(format!("secret {secret} of application {name}")));
    }
    audit_scoped(
        &mut tx,
        &p,
        "application.secret.remove",
        &format!("application:{name}/secret:{secret}"),
        "success",
        Some(&res),
        &json!({ "application": name, "secret": secret }),
    )
    .await?;
    commit(tx).await?;
    Ok(StatusCode::NO_CONTENT)
}
