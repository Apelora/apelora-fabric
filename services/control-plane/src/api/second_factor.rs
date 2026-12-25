// SPDX-License-Identifier: AGPL-3.0-only
//! A second factor for local accounts (ADR 0032): six-digit codes from an authenticator app
//! (RFC 6238: SHA-1, 30 seconds), and recovery codes for when the app is gone.
//!
//! The app's secret is encrypted with a key derived from the person's password, so every use of
//! it needs the password in the same request, and a copy of the database gives neither. A wrong
//! code counts towards the account's lock like a wrong password. Secrets, codes and recovery
//! codes are never logged or audited.

use std::net::IpAddr;

use apelora_persistence::Pool;
use apelora_persistence::local_accounts::{self as accounts, LocalLogin};
use apelora_persistence::second_factor::{self as db, SecondFactor};
use apelora_persistence::user_sessions;
use aws_lc_rs::aead::{AES_256_GCM, Aad, LessSafeKey, NONCE_LEN, Nonce, UnboundKey};
use aws_lc_rs::{constant_time, hmac};
use axum::extract::State;
use axum::extract::rejection::JsonRejection;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use utoipa::ToSchema;
use uuid::Uuid;

use super::authz::{CallerKind, audit_alone, audit_as, audit_failed, begin, commit};
use super::deploy::store;
use super::sessions::ClientAddress;
use super::sessions_auth::{
    address, argon2, internal, limit, no_store, rfc3339, target, unreadable, verify_password,
};
use super::{ApiError, AppState, ErrorBody, Principal};

const STEP_SECS: i64 = 30;
const SECRET_LEN: usize = 20;
const SALT_LEN: usize = 16;
const RECOVERY_CODES: usize = 10;
const ALPHABET: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";

type Secret = [u8; SECRET_LEN];

// ---- codes --------------------------------------------------------------------------------------

/// The code of a 30-second step (RFC 6238 over RFC 4226, six digits).
fn code_at(secret: &[u8], step: i64) -> String {
    let key = hmac::Key::new(hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, secret);
    let tag = hmac::sign(&key, &step.to_be_bytes());
    let t = tag.as_ref();
    let at = usize::from(t[t.len() - 1] & 0x0f);
    let n = u32::from_be_bytes([t[at] & 0x7f, t[at + 1], t[at + 2], t[at + 3]]);
    format!("{:06}", n % 1_000_000)
}

/// The step `code` belongs to: now, or one step either way for clocks that differ a little.
fn step_of(secret: &[u8], code: &str, unix: i64) -> Option<i64> {
    let now = unix / STEP_SECS;
    (now - 1..=now + 1).find(|step| {
        constant_time::verify_slices_are_equal(code_at(secret, *step).as_bytes(), code.as_bytes())
            .is_ok()
    })
}

fn base32(bytes: &[u8]) -> String {
    let (mut out, mut buffer, mut bits) = (String::new(), 0_u32, 0);
    for b in bytes {
        buffer = (buffer << 8) | u32::from(*b);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(char::from(ALPHABET[(buffer >> bits) as usize & 31]));
        }
    }
    if bits > 0 {
        out.push(char::from(ALPHABET[(buffer << (5 - bits)) as usize & 31]));
    }
    out
}

fn random<const N: usize>() -> Result<[u8; N], ApiError> {
    let mut out = [0; N];
    getrandom::fill(&mut out).map_err(|e| internal(format!("no random numbers: {e}")))?;
    Ok(out)
}

/// What someone typed: spaces and hyphens do not matter, nor does the case.
fn normalize(code: &str) -> String {
    code.chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .take(64)
        .collect::<String>()
        .to_uppercase()
}

/// Ten codes of 80 bits, as shown (`ABCD-EFGH-IJKL-MNOP`).
fn recovery_codes() -> Result<Vec<String>, ApiError> {
    (0..RECOVERY_CODES)
        .map(|_| {
            let c = base32(&random::<10>()?);
            Ok(format!(
                "{}-{}-{}-{}",
                &c[..4],
                &c[4..8],
                &c[8..12],
                &c[12..]
            ))
        })
        .collect()
}

// ---- the secret at rest -------------------------------------------------------------------------

async fn key(password: String, salt: [u8; SALT_LEN]) -> Result<LessSafeKey, ApiError> {
    tokio::task::spawn_blocking(move || {
        let mut key = [0_u8; 32];
        argon2()
            .hash_password_into(password.as_bytes(), &salt, &mut key)
            .map_err(|e| format!("key derivation failed: {e}"))?;
        UnboundKey::new(&AES_256_GCM, &key)
            .map(LessSafeKey::new)
            .map_err(|_| "key refused".to_owned())
    })
    .await
    .map_err(|e| internal(format!("key derivation stopped: {e}")))?
    .map_err(internal)
}

/// Salt, nonce, then the secret under AES-256-GCM, bound to the person.
pub(super) async fn seal(
    secret: &Secret,
    user: Uuid,
    password: String,
) -> Result<Vec<u8>, ApiError> {
    let (salt, nonce) = (random::<SALT_LEN>()?, random::<NONCE_LEN>()?);
    let mut data = secret.to_vec();
    key(password, salt)
        .await?
        .seal_in_place_append_tag(
            Nonce::assume_unique_for_key(nonce),
            Aad::from(user.as_bytes()),
            &mut data,
        )
        .map_err(|_| internal("the secret could not be encrypted".into()))?;
    Ok([&salt[..], &nonce[..], &data[..]].concat())
}

/// `None`: not encrypted with this password.
pub(super) async fn unseal(
    sealed: &[u8],
    user: Uuid,
    password: String,
) -> Result<Option<Secret>, ApiError> {
    let Some((salt, rest)) = sealed.split_first_chunk::<SALT_LEN>() else {
        return Ok(None);
    };
    let Some((nonce, data)) = rest.split_first_chunk::<NONCE_LEN>() else {
        return Ok(None);
    };
    let mut data = data.to_vec();
    let key = key(password, *salt).await?;
    Ok(key
        .open_in_place(
            Nonce::assume_unique_for_key(*nonce),
            Aad::from(user.as_bytes()),
            &mut data,
        )
        .ok()
        .and_then(|secret| Secret::try_from(&*secret).ok()))
}

// ---- checking a code ----------------------------------------------------------------------------

/// A code that matches, not spent yet.
pub(super) enum Shown {
    App(i64),
    Recovery(String),
}

impl Shown {
    pub(super) fn kind(&self) -> &'static str {
        match self {
            Shown::App(_) => "app",
            Shown::Recovery(_) => "recovery-code",
        }
    }

    /// Spends it in the caller's transaction. False: used already, or an unknown recovery code.
    pub(super) async fn spend(
        &self,
        conn: &mut apelora_persistence::PgConnection,
        user: Uuid,
    ) -> Result<bool, ApiError> {
        Ok(match self {
            Shown::App(step) => db::use_step_in(conn, user, *step).await?,
            Shown::Recovery(code) => db::use_recovery_code_in(conn, user, code).await?,
        })
    }
}

/// Six digits are the app's; anything else can only be a recovery code, which is looked up when
/// it is spent. `password` has been checked.
pub(super) async fn check(
    factor: &SecondFactor,
    user: Uuid,
    password: String,
    code: &str,
) -> Result<Option<Shown>, ApiError> {
    let code = normalize(code);
    if code.len() != 6 || !code.bytes().all(|b| b.is_ascii_digit()) {
        return Ok(Some(Shown::Recovery(code)));
    }
    let Some(secret) = unseal(&factor.sealed, user, password).await? else {
        // A release without second factors changed the password. A recovery code still works.
        tracing::warn!(%user, "sign-in: the second factor cannot be read with this password; use a recovery code, or have the account reset");
        return Ok(None);
    };
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    Ok(step_of(&secret, &code, now).map(Shown::App))
}

// ---- lockout guard ------------------------------------------------------------------------------

/// Refuses a change that takes the last multi-factor sign-in away while an enabled policy needs
/// one: nobody could then do what the policy covers, nor change it. `leaving`: one person's
/// second factor; `None`: local accounts as a whole.
pub(super) async fn guard_last(state: &AppState, leaving: Option<Uuid>) -> Result<(), ApiError> {
    if state.multi_factor_provider(None) || !state.local_accounts_enabled() {
        return Ok(());
    }
    let pool = store(state)?;
    let policies = apelora_persistence::identity::load_policies(pool).await?;
    if !policies.mfa_for_infrastructure && policies.mfa_for_environments.is_empty() {
        return Ok(());
    }
    let remains = leaving.is_some() && db::anyone(pool, leaving).await?;
    // Not the last one when there was none before.
    if remains || !db::anyone(pool, None).await? {
        return Ok(());
    }
    if let Some(id) = leaving
        && !db::get(pool, id)
            .await?
            .is_some_and(|f| f.confirmed_at.is_some())
    {
        return Ok(());
    }
    Err(ApiError::new(
        StatusCode::CONFLICT,
        "mfa_unavailable",
        "nothing was changed: an access policy needs a multi-factor sign-in, and this is the last one here, so nobody could do what the policy covers or change it; set up another person's second factor first, or turn the policy off",
    ))
}

// ---- the caller's own second factor -------------------------------------------------------------

/// The caller's second factor.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SecondFactorStatus {
    /// Sign-in asks for a code.
    pub enabled: bool,
    /// Since when (RFC 3339).
    pub since: Option<String>,
    /// Recovery codes not used yet.
    pub recovery_codes: i64,
}

/// The caller's current password.
#[derive(Deserialize, ToSchema)]
pub struct SecondFactorStart {
    /// The current password.
    pub password: String,
}

/// What the authenticator app needs. Shown only here.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SecondFactorSecret {
    /// The secret to type into the app (base32).
    pub secret: String,
    /// The same as an `otpauth://` address, for a QR code.
    pub uri: String,
}

/// The caller's current password and a code.
#[derive(Deserialize, ToSchema)]
pub struct SecondFactorProof {
    /// The current password.
    pub password: String,
    /// The six digits the app shows, or (to remove the second factor) a recovery code.
    pub code: String,
}

/// Recovery codes: each signs the person in once, with the password, without the app.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RecoveryCodes {
    /// Shown only here.
    pub recovery_codes: Vec<String>,
}

fn already_on() -> ApiError {
    ApiError::new(
        StatusCode::CONFLICT,
        "second_factor_on",
        "your account has a second factor already; remove it first to set up another app",
    )
}

fn not_on() -> ApiError {
    ApiError::new(
        StatusCode::CONFLICT,
        "second_factor_off",
        "there is no second factor to finish or remove; start setting one up first",
    )
}

pub(super) fn wrong_code(status: StatusCode) -> ApiError {
    ApiError::new(
        status,
        if status == StatusCode::UNAUTHORIZED {
            "invalid_code"
        } else {
            "wrong_code"
        },
        "That code is not right, or was used already. Enter the newest code from your app.",
    )
}

/// The local account behind the request.
async fn own_account(p: &Principal, pool: &Pool) -> Result<LocalLogin, ApiError> {
    let not_local = || {
        ApiError::new(
            StatusCode::CONFLICT,
            "not_a_local_account",
            "only local accounts have a second factor in Apelora; set yours up where you sign in",
        )
    };
    match &p.caller {
        Some(c) if c.kind == CallerKind::User => accounts::login_by_id(pool, c.id)
            .await?
            .ok_or_else(not_local),
        _ => Err(not_local()),
    }
}

pub(super) fn account_locked() -> ApiError {
    ApiError::new(
        StatusCode::CONFLICT,
        "account_locked",
        format!(
            "too many wrong passwords or codes: try again in {} minutes",
            accounts::LOCK_MINUTES
        ),
    )
}

pub(super) fn wrong_password() -> ApiError {
    ApiError::new(
        StatusCode::BAD_REQUEST,
        "wrong_password",
        "The current password is incorrect.",
    )
}

/// First in a transaction that acts on a checked password: holds the account, and refuses when it
/// was locked, reset or given another password since `login` was read.
pub(super) async fn hold(
    conn: &mut apelora_persistence::PgConnection,
    pool: &Pool,
    login: &LocalLogin,
) -> Result<(), ApiError> {
    let hash = login.password_hash.as_deref();
    if accounts::still_verified_in(conn, login.user_id, hash).await? {
        return Ok(());
    }
    let now = accounts::login_by_id(pool, login.user_id).await?;
    Err(if now.is_some_and(|l| l.locked) {
        account_locked()
    } else {
        wrong_password()
    })
}

/// The local account behind the request, once its password is checked.
async fn with_password(
    p: &Principal,
    pool: &Pool,
    ip: IpAddr,
    password: &str,
) -> Result<LocalLogin, ApiError> {
    let login = own_account(p, pool).await?;
    if login.locked {
        return Err(account_locked());
    }
    if verify_password(password.to_owned(), login.password_hash.clone()).await {
        return Ok(login);
    }
    failed(p, pool, &login, ip, "wrong").await?;
    Err(wrong_password())
}

/// Counts and audits a wrong password or code of someone who is signed in.
async fn failed(
    p: &Principal,
    pool: &Pool,
    login: &LocalLogin,
    ip: IpAddr,
    reason: &str,
) -> Result<(), ApiError> {
    let detail = |extra: Value| {
        let mut d = json!({ "username": login.username, "during": "second factor", "address": ip.to_string() });
        if let (Some(d), Some(e)) = (d.as_object_mut(), extra.as_object()) {
            d.extend(e.clone());
        }
        d
    };
    let mut rows = vec![("auth.password.failed", detail(json!({ "reason": reason })))];
    if accounts::record_failure(pool, login.user_id).await? {
        rows.push((
            "auth.locked",
            detail(json!({ "minutes": accounts::LOCK_MINUTES })),
        ));
    }
    for (action, detail) in rows {
        audit_failed(
            action,
            audit_alone(
                pool,
                p,
                action,
                &target(&login.username),
                "denied",
                None,
                &detail,
            )
            .await,
        );
    }
    Ok(())
}

/// Whether the caller's local account has a second factor.
#[utoipa::path(get, path = "/api/v1/me/second-factor", tag = "identity", operation_id = "second_factor",
    responses((status = 200, body = SecondFactorStatus), (status = 401, body = ErrorBody), (status = 409, body = ErrorBody)))]
pub(super) async fn status(
    State(state): State<AppState>,
    Extension(p): Extension<Principal>,
) -> Result<Json<SecondFactorStatus>, ApiError> {
    let pool = store(&state)?;
    let login = own_account(&p, pool).await?;
    let factor = db::get(pool, login.user_id)
        .await?
        .filter(|f| f.confirmed_at.is_some());
    Ok(Json(SecondFactorStatus {
        enabled: factor.is_some(),
        since: factor.as_ref().and_then(|f| f.confirmed_at).map(rfc3339),
        recovery_codes: factor.map_or(0, |f| f.recovery_codes),
    }))
}

/// Starts setting up a second factor for the caller's local account: returns the secret for the
/// authenticator app. Nothing changes at sign-in until a code from the app is confirmed; asking
/// again makes a new secret.
#[utoipa::path(post, path = "/api/v1/me/second-factor", tag = "identity", operation_id = "start_second_factor",
    request_body = SecondFactorStart,
    responses((status = 200, body = SecondFactorSecret), (status = 400, body = ErrorBody), (status = 401, body = ErrorBody),
        (status = 409, body = ErrorBody), (status = 429, body = ErrorBody)))]
pub(super) async fn start(
    State(state): State<AppState>,
    Extension(p): Extension<Principal>,
    client: ClientAddress,
    body: Result<Json<SecondFactorStart>, JsonRejection>,
) -> Response {
    let ip = address(&client);
    if let Some(r) = limit(&state, ip) {
        return r;
    }
    let run = async {
        let Json(req) = body.map_err(|e| unreadable(e, "password"))?;
        let pool = store(&state)?;
        let login = with_password(&p, pool, ip, &req.password).await?;
        let secret = random::<SECRET_LEN>()?;
        let sealed = seal(&secret, login.user_id, req.password).await?;
        let mut tx = begin(pool).await?;
        hold(&mut tx, pool, &login).await?;
        if !db::begin_in(&mut tx, login.user_id, &sealed).await? {
            return Err(already_on());
        }
        audit_as(
            &mut tx,
            &p,
            "auth.second_factor.started",
            &target(&login.username),
            &json!({ "username": login.username }),
        )
        .await?;
        commit(tx).await?;
        let secret = base32(&secret);
        // A username is a-z 0-9 . _ - only, so it needs no escaping here.
        let uri = format!(
            "otpauth://totp/Apelora:{}?secret={secret}&issuer=Apelora",
            login.username
        );
        Ok(no_store(
            Json(SecondFactorSecret { secret, uri }).into_response(),
        ))
    };
    run.await.unwrap_or_else(IntoResponse::into_response)
}

/// Finishes setting up the second factor with a code from the app. From now on sign-in asks for
/// a code. Returns ten recovery codes, shown once. The caller's other sessions end; this one
/// counts as multi-factor, unless an identity provider here reports a second factor: then only
/// that one counts for access policies.
#[utoipa::path(post, path = "/api/v1/me/second-factor/confirm", tag = "identity", operation_id = "confirm_second_factor",
    request_body = SecondFactorProof,
    responses((status = 200, body = RecoveryCodes), (status = 400, body = ErrorBody), (status = 401, body = ErrorBody),
        (status = 409, body = ErrorBody), (status = 429, body = ErrorBody)))]
pub(super) async fn confirm(
    State(state): State<AppState>,
    Extension(p): Extension<Principal>,
    client: ClientAddress,
    body: Result<Json<SecondFactorProof>, JsonRejection>,
) -> Response {
    let ip = address(&client);
    if let Some(r) = limit(&state, ip) {
        return r;
    }
    let run = async {
        let Json(req) = body.map_err(|e| unreadable(e, "password and code"))?;
        let pool = store(&state)?;
        let login = with_password(&p, pool, ip, &req.password).await?;
        let user = login.user_id;
        let factor = db::get(pool, user).await?.ok_or_else(not_on)?;
        if factor.confirmed_at.is_some() {
            return Err(already_on());
        }
        let Some(Shown::App(step)) = check(&factor, user, req.password, &req.code).await? else {
            failed(&p, pool, &login, ip, "code").await?;
            return Err(wrong_code(StatusCode::BAD_REQUEST));
        };
        let codes = recovery_codes()?;
        let stored: Vec<String> = codes.iter().map(|c| normalize(c)).collect();
        let mut tx = begin(pool).await?;
        hold(&mut tx, pool, &login).await?;
        if !db::confirm_in(&mut tx, user, &factor.sealed, step, &stored).await? {
            return Err(not_on());
        }
        let session = p.session.map(|s| s.id);
        let revoked = user_sessions::revoke_all_in(&mut tx, user, session).await?;
        if let Some(id) = session {
            user_sessions::mark_multi_factor(&mut *tx, id).await?;
        }
        audit_as(
            &mut tx,
            &p,
            "auth.second_factor.enabled",
            &target(&login.username),
            &json!({ "username": login.username, "revokedSessions": revoked }),
        )
        .await?;
        commit(tx).await?;
        Ok(no_store(
            Json(RecoveryCodes {
                recovery_codes: codes,
            })
            .into_response(),
        ))
    };
    run.await.unwrap_or_else(IntoResponse::into_response)
}

/// Removes the caller's second factor, with the password and a code from the app or a recovery
/// code. Sign-in then needs the password only. The caller's other sessions end, and this one no
/// longer counts as multi-factor. Refused while an access policy needs it as the last
/// multi-factor sign-in (`mfa_unavailable`).
#[utoipa::path(post, path = "/api/v1/me/second-factor/remove", tag = "identity", operation_id = "remove_second_factor",
    request_body = SecondFactorProof,
    responses((status = 204), (status = 400, body = ErrorBody), (status = 401, body = ErrorBody),
        (status = 409, body = ErrorBody), (status = 429, body = ErrorBody)))]
pub(super) async fn remove(
    State(state): State<AppState>,
    Extension(p): Extension<Principal>,
    client: ClientAddress,
    body: Result<Json<SecondFactorProof>, JsonRejection>,
) -> Response {
    let ip = address(&client);
    if let Some(r) = limit(&state, ip) {
        return r;
    }
    let run = async {
        let Json(req) = body.map_err(|e| unreadable(e, "password and code"))?;
        let pool = store(&state)?;
        let login = with_password(&p, pool, ip, &req.password).await?;
        let user = login.user_id;
        let factor = db::get(pool, user)
            .await?
            .filter(|f| f.confirmed_at.is_some())
            .ok_or_else(not_on)?;
        guard_last(&state, Some(user)).await?;
        let shown = check(&factor, user, req.password, &req.code).await?;
        let mut tx = begin(pool).await?;
        hold(&mut tx, pool, &login).await?;
        let spent = match shown {
            Some(shown) => shown.spend(&mut tx, user).await?,
            None => false,
        };
        if !spent {
            drop(tx);
            failed(&p, pool, &login, ip, "code").await?;
            return Err(wrong_code(StatusCode::BAD_REQUEST));
        }
        db::remove_in(&mut tx, user).await?;
        let session = p.session.map(|s| s.id);
        let revoked = user_sessions::revoke_all_in(&mut tx, user, session).await?;
        user_sessions::clear_multi_factor(&mut *tx, user).await?;
        audit_as(
            &mut tx,
            &p,
            "auth.second_factor.removed",
            &target(&login.username),
            &json!({ "username": login.username, "revokedSessions": revoked }),
        )
        .await?;
        commit(tx).await?;
        Ok(StatusCode::NO_CONTENT.into_response())
    };
    run.await.unwrap_or_else(|e: ApiError| e.into_response())
}

#[cfg(test)]
pub(super) fn code_for(secret_base32: &str, steps_ahead: i64) -> String {
    let (mut secret, mut buffer, mut bits) = (Vec::new(), 0_u32, 0);
    for c in secret_base32.bytes() {
        let v = ALPHABET.iter().position(|a| *a == c).expect("base32") as u32;
        buffer = (buffer << 5) | v;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            secret.push((buffer >> bits) as u8);
        }
    }
    let now = time::OffsetDateTime::now_utc().unix_timestamp() / STEP_SECS;
    code_at(&secret, now + steps_ahead)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// RFC 6238, appendix B (SHA-1), its last six digits; and RFC 4648's base32 examples.
    #[test]
    fn codes_and_base32_match_the_published_examples() {
        let secret = b"12345678901234567890";
        for (unix, code) in [
            (59, "287082"),
            (1_111_111_109, "081804"),
            (1_111_111_111, "050471"),
            (1_234_567_890, "005924"),
            (2_000_000_000, "279037"),
            (20_000_000_000, "353130"),
        ] {
            assert_eq!(code_at(secret, unix / STEP_SECS), code);
            assert_eq!(step_of(secret, code, unix), Some(unix / STEP_SECS));
            assert_eq!(step_of(secret, code, unix + 30), Some(unix / STEP_SECS));
            assert_eq!(step_of(secret, code, unix + 90), None, "too old");
        }
        for (plain, encoded) in [
            ("f", "MY"),
            ("fo", "MZXQ"),
            ("fooba", "MZXW6YTB"),
            ("foobar", "MZXW6YTBOI"),
        ] {
            assert_eq!(base32(plain.as_bytes()), encoded);
        }
    }

    #[tokio::test]
    async fn a_sealed_secret_opens_only_with_its_password_and_for_its_person() {
        let (secret, user) = ([7; SECRET_LEN], Uuid::new_v4());
        let a = seal(&secret, user, "correct horse battery".into())
            .await
            .expect("seal");
        let b = seal(&secret, user, "correct horse battery".into())
            .await
            .expect("seal");
        assert_ne!(a, b, "a new salt and nonce each time");
        assert!(!a.windows(4).any(|w| w == [7; 4]), "not in clear");
        let opened = |sealed: Vec<u8>, user, pw: &str| {
            let pw = pw.to_owned();
            async move { super::unseal(&sealed, user, pw).await.expect("open") }
        };
        assert_eq!(
            opened(a.clone(), user, "correct horse battery").await,
            Some(secret)
        );
        assert_eq!(opened(a.clone(), user, "another password").await, None);
        assert_eq!(
            opened(a.clone(), Uuid::new_v4(), "correct horse battery").await,
            None
        );
        let mut cut = a;
        cut.truncate(20);
        assert_eq!(opened(cut, user, "correct horse battery").await, None);
    }

    #[test]
    fn recovery_codes_are_distinct_and_read_back_however_they_are_typed() {
        let codes = recovery_codes().expect("codes");
        let set: std::collections::HashSet<_> = codes.iter().collect();
        assert_eq!((codes.len(), set.len(), codes[0].len()), (10, 10, 19));
        let typed = format!(" {} ", codes[0].to_lowercase().replace('-', " "));
        assert_eq!(normalize(&typed), codes[0].replace('-', ""));
    }
}
