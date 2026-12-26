// Local accounts and Apelora sessions through the real router, against a real PostgreSQL
// (ADR 0007). Every rule in docs/design/sign-in-methods.md has a test here.

use std::sync::atomic::Ordering;

use apelora_auth::{Builtin, Scope};
use apelora_incus_adapter::MockIncus;
use axum::body::Body;
use axum::http::{HeaderMap, Request};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;
use uuid::Uuid;

use super::identity_tests::{code, lab, new_assignment};
use super::*;

const PASSWORD: &str = "correct horse battery";

/// A request with its response headers.
pub(super) async fn call(
    state: &AppState,
    method: &str,
    path: &str,
    token: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value, HeaderMap) {
    let mut req = Request::builder().method(method).uri(path);
    if let Some(t) = token {
        req = req.header(header::AUTHORIZATION, format!("Bearer {t}"));
    }
    let req = match body {
        Some(b) => req
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(b.to_string())),
        None => req.body(Body::empty()),
    }
    .expect("request");
    let res = router(state.clone()).oneshot(req).await.expect("response");
    let status = res.status();
    let headers = res.headers().clone();
    let bytes = res.into_body().collect().await.expect("body").to_bytes();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        headers,
    )
}

/// The real allowance at once; so slow to come back that a slow test does not see it.
fn slow_to_refill() -> rate_limit::Rate {
    rate_limit::Rate {
        per_minute: 1,
        ..rate_limit::SIGN_IN
    }
}

/// A control plane with an identity provider (from the environment) and API tokens on; the
/// address limit is raised so tests can make many attempts (one test checks the real limit).
pub(super) async fn setup_lab(pool: Pool) -> (super::identity_tests::Lab, String) {
    let mut l = lab(pool);
    l.state.sign_in_attempts = rate_limit::Rate {
        per_minute: 1000,
        burst: 1000,
    };
    let admin = apelora_persistence::create_token(&l.pool, "admin", "fabric-admin", None)
        .await
        .expect("token")
        .0;
    let (status, s, _) = call(
        &l.state,
        "PUT",
        "/api/v1/identity/sign-in/local-accounts",
        Some(&admin),
        Some(json!({ "enabled": true })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{s}");
    assert_eq!(s["enabled"], true);
    (l, admin)
}

pub(super) async fn create(state: &AppState, admin: &str, username: &str) -> (Uuid, String) {
    let (status, c, headers) = call(
        state,
        "POST",
        "/api/v1/identity/local-accounts",
        Some(admin),
        Some(json!({ "username": username, "displayName": format!("{username} (test)") })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{c}");
    assert_eq!(headers[header::CACHE_CONTROL], "no-store");
    assert_eq!(c["user"]["issuer"], "apelora:local");
    let token = c["setupToken"].as_str().expect("token").to_owned();
    assert!(token.starts_with("apw_") && token.len() == 68);
    (
        c["user"]["id"].as_str().expect("id").parse().expect("uuid"),
        token,
    )
}

pub(super) async fn set_up(state: &AppState, token: &str, password: &str) -> (StatusCode, Value) {
    let (s, v, _) = call(
        state,
        "POST",
        "/api/v1/sign-in/setup",
        None,
        Some(json!({ "token": token, "password": password })),
    )
    .await;
    (s, v)
}

async fn sign_in(state: &AppState, username: &str, password: &str) -> (StatusCode, Value) {
    let (s, v, _) = call(
        state,
        "POST",
        "/api/v1/sign-in/password",
        None,
        Some(json!({ "username": username, "password": password })),
    )
    .await;
    (s, v)
}

pub(super) async fn session(state: &AppState, username: &str, password: &str) -> String {
    let (status, s) = sign_in(state, username, password).await;
    assert_eq!(status, StatusCode::OK, "{s}");
    s["token"].as_str().expect("token").to_owned()
}

async fn whoami(state: &AppState, token: &str) -> (StatusCode, Value) {
    let (s, v, _) = call(state, "GET", "/api/v1/whoami", Some(token), None).await;
    (s, v)
}

async fn audit_count(pool: &Pool, action: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM audit_events WHERE action = $1")
        .bind(action)
        .fetch_one(pool)
        .await
        .expect("audit")
}

#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn an_account_is_created_set_up_signed_in_and_signed_out(pool: Pool) {
    let (l, admin) = setup_lab(pool).await;
    let (status, opts, _) = call(&l.state, "GET", "/api/v1/sign-in", None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        (&opts["localAccounts"], &opts["directories"]),
        (&json!(true), &json!([]))
    );

    let (id, link) = create(&l.state, &admin, " Alice.B ").await;
    // Before setup, no password can match.
    let (status, e) = sign_in(&l.state, "alice.b", PASSWORD).await;
    assert_eq!(
        (status, code(&e)),
        (StatusCode::UNAUTHORIZED, Some("invalid_credentials"))
    );

    // The policy: 12 to 128 characters, not the username.
    let (status, e) = set_up(&l.state, &link, "too short").await;
    assert_eq!(
        (status, code(&e)),
        (StatusCode::BAD_REQUEST, Some("weak_password")),
        "{e}"
    );
    assert!(
        e["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("12 to 128")
    );
    let (status, e) = set_up(&l.state, &link, "ALICE.B").await;
    assert_eq!(code(&e), Some("weak_password"), "{status}");
    let (status, _) = set_up(&l.state, &link, PASSWORD).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    // The link works once.
    let (status, e) = set_up(&l.state, &link, "another long passphrase").await;
    assert_eq!(
        (status, code(&e)),
        (StatusCode::BAD_REQUEST, Some("setup_invalid"))
    );

    // Usernames are matched in lowercase; the answer names the person.
    let (status, s, headers) = call(
        &l.state,
        "POST",
        "/api/v1/sign-in/password",
        None,
        Some(json!({ "username": "ALICE.B", "password": PASSWORD })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{s}");
    assert_eq!(headers[header::CACHE_CONTROL], "no-store");
    assert_eq!(s["name"], "Alice.B  (test)");
    let token = s["token"].as_str().expect("token").to_owned();
    assert!(token.starts_with("apu_") && token.len() == 68);
    let (status, me) = whoami(&l.state, &token).await;
    assert_eq!(status, StatusCode::OK, "{me}");
    assert_eq!(
        (&me["kind"], &me["id"], &me["localAccount"], &me["name"]),
        (&json!("user"), &json!(id), &json!(true), &json!("alice.b"))
    );
    // Only the hash is stored; the session lasts eight hours at most.
    let (stored, hours): (Vec<u8>, f64) = sqlx::query_as(
        "SELECT token_hash, (extract(epoch FROM expires_at - created_at) / 3600)::float8 FROM user_sessions",
    )
    .fetch_one(&l.pool)
    .await
    .expect("session");
    assert_ne!(stored, token.as_bytes());
    assert!((hours - 8.0).abs() < 0.01, "{hours}");

    // Signing out ends the session at once; other credentials get 204 and nothing happens.
    let (status, _, _) = call(&l.state, "POST", "/api/v1/sign-out", Some(&token), None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = whoami(&l.state, &token).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _, _) = call(&l.state, "POST", "/api/v1/sign-out", Some(&admin), None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = whoami(&l.state, &admin).await;
    assert_eq!(status, StatusCode::OK);

    for action in [
        "identity.local_accounts.enabled",
        "identity.local_account.created",
        "auth.setup.completed",
        "auth.password.succeeded",
        "auth.password.failed",
        "auth.signed_out",
    ] {
        assert!(
            audit_count(&l.pool, action).await >= 1,
            "{action} is audited"
        );
    }
    // No password, setup token or session token in any audit row or target.
    let rows: Vec<String> =
        sqlx::query_scalar("SELECT target || ' ' || detail::text FROM audit_events")
            .fetch_all(&l.pool)
            .await
            .expect("audit");
    for row in rows {
        for secret in [
            PASSWORD,
            link.as_str(),
            token.as_str(),
            &token[4..],
            &link[4..],
        ] {
            assert!(
                !row.contains(secret),
                "a secret reached the audit log: {row}"
            );
        }
    }
}

#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn five_failures_lock_the_account_for_fifteen_minutes_and_success_resets_the_count(
    pool: Pool,
) {
    let (l, admin) = setup_lab(pool).await;
    let (id, link) = create(&l.state, &admin, "bob").await;
    assert_eq!(
        set_up(&l.state, &link, PASSWORD).await.0,
        StatusCode::NO_CONTENT
    );

    // Four failures, then a success: the count starts again.
    for _ in 0..4 {
        assert_eq!(
            sign_in(&l.state, "bob", "wrong password!").await.0,
            StatusCode::UNAUTHORIZED
        );
    }
    session(&l.state, "bob", PASSWORD).await;
    let failed: i32 =
        sqlx::query_scalar("SELECT failed_attempts FROM local_credentials WHERE user_id = $1")
            .bind(id)
            .fetch_one(&l.pool)
            .await
            .expect("count");
    assert_eq!(failed, 0);

    for _ in 0..5 {
        assert_eq!(
            sign_in(&l.state, "bob", "wrong password!").await.0,
            StatusCode::UNAUTHORIZED
        );
    }
    assert_eq!(audit_count(&l.pool, "auth.locked").await, 1);
    let minutes: f64 = sqlx::query_scalar(
        "SELECT (extract(epoch FROM locked_until - now()) / 60)::float8 FROM local_credentials WHERE user_id = $1",
    )
    .bind(id)
    .fetch_one(&l.pool)
    .await
    .expect("lock");
    assert!((14.0..=15.0).contains(&minutes), "{minutes}");
    // Locked: even the right password is refused, with the same answer.
    let before = sessions_auth::DUMMY_VERIFICATIONS.load(Ordering::Relaxed);
    let (status, e) = sign_in(&l.state, "bob", PASSWORD).await;
    assert_eq!(
        (status, code(&e)),
        (StatusCode::UNAUTHORIZED, Some("invalid_credentials"))
    );
    assert_eq!(
        e["error"]["message"],
        "The username or password is incorrect."
    );
    assert!(
        sessions_auth::DUMMY_VERIFICATIONS.load(Ordering::Relaxed) > before,
        "a locked account still costs one verification"
    );
    let reason: String = sqlx::query_scalar(
        "SELECT detail->>'reason' FROM audit_events WHERE action = 'auth.password.failed' ORDER BY id DESC LIMIT 1",
    )
    .fetch_one(&l.pool)
    .await
    .expect("audit");
    assert_eq!(reason, "locked");

    // When the lock has run out, the right password works again.
    sqlx::query("UPDATE local_credentials SET locked_until = now() - interval '1 second' WHERE user_id = $1")
        .bind(id)
        .execute(&l.pool)
        .await
        .expect("expire");
    session(&l.state, "bob", PASSWORD).await;
}

#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn unknown_users_get_the_same_answer_after_a_dummy_verification(pool: Pool) {
    let (l, admin) = setup_lab(pool).await;
    let (_, link) = create(&l.state, &admin, "carol").await;
    assert_eq!(
        set_up(&l.state, &link, PASSWORD).await.0,
        StatusCode::NO_CONTENT
    );
    let (_, wrong) = sign_in(&l.state, "carol", "not the password").await;

    let before = sessions_auth::DUMMY_VERIFICATIONS.load(Ordering::Relaxed);
    let (status, unknown) = sign_in(&l.state, "nobody-here", "not the password").await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(
        sessions_auth::DUMMY_VERIFICATIONS.load(Ordering::Relaxed) > before,
        "the unknown-user path verifies the dummy hash"
    );
    assert_eq!(unknown, wrong, "unknown and wrong answer the same");
    let (status, invalid) = sign_in(&l.state, "not a username!", "x").await;
    assert_eq!((status, &invalid), (StatusCode::UNAUTHORIZED, &wrong));
    let reasons: Vec<String> = sqlx::query_scalar(
        "SELECT detail->>'reason' FROM audit_events WHERE action = 'auth.password.failed' ORDER BY id",
    )
    .fetch_all(&l.pool)
    .await
    .expect("audit");
    assert_eq!(reasons, vec!["wrong", "unknown", "unknown"]);
}

#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn sessions_end_after_an_idle_hour_and_after_eight_hours(pool: Pool) {
    let (l, admin) = setup_lab(pool).await;
    let (_, link) = create(&l.state, &admin, "dave").await;
    assert_eq!(
        set_up(&l.state, &link, PASSWORD).await.0,
        StatusCode::NO_CONTENT
    );

    let idle = session(&l.state, "dave", PASSWORD).await;
    sqlx::query("UPDATE user_sessions SET last_used_at = now() - interval '59 minutes'")
        .execute(&l.pool)
        .await
        .expect("age");
    assert_eq!(
        whoami(&l.state, &idle).await.0,
        StatusCode::OK,
        "used within the hour"
    );
    sqlx::query("UPDATE user_sessions SET last_used_at = now() - interval '61 minutes'")
        .execute(&l.pool)
        .await
        .expect("age");
    let (status, e) = whoami(&l.state, &idle).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{e}");

    let old = session(&l.state, "dave", PASSWORD).await;
    sqlx::query("UPDATE user_sessions SET expires_at = now() - interval '1 second' WHERE revoked_at IS NULL AND last_used_at > now() - interval '1 minute'")
        .execute(&l.pool)
        .await
        .expect("expire");
    assert_eq!(whoami(&l.state, &old).await.0, StatusCode::UNAUTHORIZED);
    // A made-up token is refused without a lookup surprise.
    assert_eq!(
        whoami(&l.state, &format!("apu_{}", "0".repeat(64))).await.0,
        StatusCode::UNAUTHORIZED
    );
}

#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn setup_links_expire_after_a_day_and_a_reset_revokes_password_and_sessions(pool: Pool) {
    let (l, admin) = setup_lab(pool).await;
    let (id, link) = create(&l.state, &admin, "erin").await;
    let hours: f64 = sqlx::query_scalar(
        "SELECT (extract(epoch FROM setup_expires_at - now()) / 3600)::float8 FROM local_credentials WHERE user_id = $1",
    )
    .bind(id)
    .fetch_one(&l.pool)
    .await
    .expect("expiry");
    assert!((23.9..=24.0).contains(&hours), "{hours}");
    sqlx::query("UPDATE local_credentials SET setup_expires_at = now() - interval '1 second'")
        .execute(&l.pool)
        .await
        .expect("expire");
    let (status, e) = set_up(&l.state, &link, PASSWORD).await;
    assert_eq!(
        (status, code(&e)),
        (StatusCode::BAD_REQUEST, Some("setup_invalid"))
    );

    // A reset gives a new link (the old one stays dead) and ends every session.
    let path = format!("/api/v1/identity/local-accounts/{id}/reset");
    let (status, r, headers) = call(&l.state, "POST", &path, Some(&admin), None).await;
    assert_eq!(status, StatusCode::OK, "{r}");
    assert_eq!(headers[header::CACHE_CONTROL], "no-store");
    let second = r["setupToken"].as_str().expect("token").to_owned();
    assert_eq!(
        set_up(&l.state, &second, PASSWORD).await.0,
        StatusCode::NO_CONTENT
    );
    let s = session(&l.state, "erin", PASSWORD).await;
    let (status, r, _) = call(&l.state, "POST", &path, Some(&admin), None).await;
    assert_eq!(status, StatusCode::OK, "{r}");
    assert_eq!(
        whoami(&l.state, &s).await.0,
        StatusCode::UNAUTHORIZED,
        "session revoked"
    );
    assert_eq!(
        sign_in(&l.state, "erin", PASSWORD).await.0,
        StatusCode::UNAUTHORIZED,
        "password gone"
    );
    assert_eq!(
        set_up(&l.state, &second, PASSWORD).await.0,
        StatusCode::BAD_REQUEST
    );
    let third = r["setupToken"].as_str().expect("token");
    assert_eq!(
        set_up(&l.state, third, "a brand new passphrase").await.0,
        StatusCode::NO_CONTENT
    );
    session(&l.state, "erin", "a brand new passphrase").await;
    assert_eq!(
        audit_count(&l.pool, "identity.local_account.reset").await,
        2
    );

    // Only local accounts can be reset.
    let person = l.user("someone", "someone").await;
    let (status, _, _) = call(
        &l.state,
        "POST",
        &format!("/api/v1/identity/local-accounts/{person}/reset"),
        Some(&admin),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn disabling_a_person_ends_their_sessions_and_refuses_their_password(pool: Pool) {
    let (l, admin) = setup_lab(pool).await;
    let (id, link) = create(&l.state, &admin, "frank").await;
    assert_eq!(
        set_up(&l.state, &link, PASSWORD).await.0,
        StatusCode::NO_CONTENT
    );
    let s = session(&l.state, "frank", PASSWORD).await;
    let (status, _, _) = call(
        &l.state,
        "POST",
        &format!("/api/v1/identity/users/{id}/disable"),
        Some(&admin),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(whoami(&l.state, &s).await.0, StatusCode::UNAUTHORIZED);
    let revoked: Option<String> = sqlx::query_scalar(
        "SELECT detail->>'revokedSessions' FROM audit_events WHERE action = 'user.disable'",
    )
    .fetch_one(&l.pool)
    .await
    .expect("audit");
    assert_eq!(revoked.as_deref(), Some("1"));
    let (status, e) = sign_in(&l.state, "frank", PASSWORD).await;
    assert_eq!(
        (status, code(&e)),
        (StatusCode::UNAUTHORIZED, Some("invalid_credentials"))
    );
    let reason: String = sqlx::query_scalar(
        "SELECT detail->>'reason' FROM audit_events WHERE action = 'auth.password.failed'",
    )
    .fetch_one(&l.pool)
    .await
    .expect("audit");
    assert_eq!(reason, "disabled");
}

#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn people_change_their_own_password_and_their_other_sessions_end(pool: Pool) {
    let (l, admin) = setup_lab(pool).await;
    let (_, link) = create(&l.state, &admin, "grace").await;
    assert_eq!(
        set_up(&l.state, &link, PASSWORD).await.0,
        StatusCode::NO_CONTENT
    );
    let here = session(&l.state, "grace", PASSWORD).await;
    let elsewhere = session(&l.state, "grace", PASSWORD).await;
    let change = |current: &str, new: &str| json!({ "current": current, "new": new });

    let (status, e, _) = call(
        &l.state,
        "PUT",
        "/api/v1/me/password",
        Some(&here),
        Some(change("nope nope nope", "a fresh passphrase")),
    )
    .await;
    assert_eq!(
        (status, code(&e)),
        (StatusCode::BAD_REQUEST, Some("wrong_password"))
    );
    let (status, e, _) = call(
        &l.state,
        "PUT",
        "/api/v1/me/password",
        Some(&here),
        Some(change(PASSWORD, "short")),
    )
    .await;
    assert_eq!(
        (status, code(&e)),
        (StatusCode::BAD_REQUEST, Some("weak_password"))
    );
    let (status, e, _) = call(
        &l.state,
        "PUT",
        "/api/v1/me/password",
        Some(&here),
        Some(change(PASSWORD, PASSWORD)),
    )
    .await;
    assert_eq!(
        code(&e),
        Some("weak_password"),
        "{status}: the same password"
    );
    let (status, e, _) = call(
        &l.state,
        "PUT",
        "/api/v1/me/password",
        Some(&here),
        Some(change(PASSWORD, "a fresh passphrase")),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{e}");
    assert_eq!(
        whoami(&l.state, &here).await.0,
        StatusCode::OK,
        "this session stays"
    );
    assert_eq!(
        whoami(&l.state, &elsewhere).await.0,
        StatusCode::UNAUTHORIZED,
        "others end"
    );
    assert_eq!(
        sign_in(&l.state, "grace", PASSWORD).await.0,
        StatusCode::UNAUTHORIZED
    );
    session(&l.state, "grace", "a fresh passphrase").await;
    assert_eq!(audit_count(&l.pool, "auth.password.changed").await, 1);

    // Only local accounts have a password here.
    let person = l.token("someone", "someone");
    let (status, e, _) = call(
        &l.state,
        "PUT",
        "/api/v1/me/password",
        Some(&person),
        Some(change("x", "a fresh passphrase")),
    )
    .await;
    assert_eq!(
        (status, code(&e)),
        (StatusCode::CONFLICT, Some("not_a_local_account"))
    );
    let (status, e, _) = call(
        &l.state,
        "PUT",
        "/api/v1/me/password",
        Some(&admin),
        Some(change("x", "a fresh passphrase")),
    )
    .await;
    assert_eq!(
        (status, code(&e)),
        (StatusCode::CONFLICT, Some("not_a_local_account"))
    );
}

#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn ten_attempts_per_address_over_all_processes_then_429_with_retry_after(pool: Pool) {
    let (mut l, admin) = setup_lab(pool).await;
    l.state.sign_in_attempts = slow_to_refill();
    let _ = admin;
    // Another process has its own memory and the same database.
    let mut other = AppState::new((*l.state.provider).clone(), l.state.auth.clone());
    assert!(auth_config::reload(&other).await.is_ok());
    other.sign_in_attempts = slow_to_refill();
    for n in 0..10 {
        let process = if n % 2 == 0 { &l.state } else { &other };
        assert_eq!(
            sign_in(process, "nobody", "whatever it is").await.0,
            StatusCode::UNAUTHORIZED
        );
    }
    let (status, _) = set_up(&other, "apw_x", PASSWORD).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    let (status, e, headers) = call(
        &l.state,
        "POST",
        "/api/v1/sign-in/password",
        None,
        Some(json!({ "username": "nobody", "password": "whatever it is" })),
    )
    .await;
    assert_eq!(
        (status, code(&e)),
        (StatusCode::TOO_MANY_REQUESTS, Some("rate_limited"))
    );
    let wait: u64 = headers[header::RETRY_AFTER]
        .to_str()
        .expect("header")
        .parse()
        .expect("seconds");
    assert!((1..=60).contains(&wait), "{wait}");
    // Setup links count against the same allowance.
    let (status, _) = set_up(&l.state, "apw_x", PASSWORD).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
}

#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn correct_sign_ins_of_a_whole_office_do_not_use_the_allowance(pool: Pool) {
    let (mut l, admin) = setup_lab(pool).await;
    let (_, link) = create(&l.state, &admin, "alex").await;
    l.state.sign_in_attempts = slow_to_refill();
    let (status, e) = set_up(&l.state, &link, PASSWORD).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{e}");
    // More people than the ten attempts, all behind one address.
    for n in 0..15 {
        let (status, e) = sign_in(&l.state, "alex", PASSWORD).await;
        assert_eq!(status, StatusCode::OK, "sign-in {n}: {e}");
    }
    // Wrong ones still count, also between correct ones.
    for _ in 0..10 {
        assert_eq!(
            sign_in(&l.state, "nobody", "whatever it is").await.0,
            StatusCode::UNAUTHORIZED
        );
    }
    assert_eq!(
        sign_in(&l.state, "alex", PASSWORD).await.0,
        StatusCode::TOO_MANY_REQUESTS
    );
}

/// A password sign-in from `peer`, optionally through a proxy that forwarded it for `forwarded`.
async fn sign_in_from(state: &AppState, peer: &str, forwarded: Option<&str>) -> StatusCode {
    let mut req = Request::builder()
        .method("POST")
        .uri("/api/v1/sign-in/password")
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(f) = forwarded {
        req = req.header("x-forwarded-for", f);
    }
    let mut req = req
        .body(Body::from(
            json!({ "username": "nobody", "password": "whatever it is" }).to_string(),
        ))
        .expect("request");
    req.extensions_mut()
        .insert(axum::extract::ConnectInfo(std::net::SocketAddr::new(
            peer.parse().expect("address"),
            40_000,
        )));
    router(state.clone())
        .oneshot(req)
        .await
        .expect("response")
        .status()
}

#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn behind_a_trusted_proxy_each_client_has_its_own_sign_in_allowance(pool: Pool) {
    let (mut l, _) = setup_lab(pool.clone()).await;
    l.state = l
        .state
        .clone()
        .with_rate_limits(rate_limit::RateLimitConfig {
            trusted_proxies: vec![rate_limit::Cidr::parse("10.0.0.0/24").expect("cidr")],
            ..rate_limit::RateLimitConfig::default()
        });
    l.state.sign_in_attempts = slow_to_refill();
    let proxy = "10.0.0.2";
    for _ in 0..10 {
        assert_eq!(
            sign_in_from(&l.state, proxy, Some("198.51.100.7")).await,
            StatusCode::UNAUTHORIZED
        );
    }
    assert_eq!(
        sign_in_from(&l.state, proxy, Some("198.51.100.7")).await,
        StatusCode::TOO_MANY_REQUESTS,
        "the client that used its allowance is limited"
    );
    assert_eq!(
        sign_in_from(&l.state, proxy, Some("198.51.100.8")).await,
        StatusCode::UNAUTHORIZED,
        "another client behind the same proxy is not"
    );
    // A forwarded address from an untrusted peer is not believed: that peer is the client.
    assert_eq!(
        sign_in_from(&l.state, "198.51.100.7", Some("203.0.113.1")).await,
        StatusCode::TOO_MANY_REQUESTS
    );
    // IPv6 clients share an allowance per /64.
    for _ in 0..10 {
        assert_eq!(
            sign_in_from(&l.state, proxy, Some("2001:db8:1:2::1")).await,
            StatusCode::UNAUTHORIZED
        );
    }
    assert_eq!(
        sign_in_from(&l.state, proxy, Some("2001:db8:1:2:ffff::9")).await,
        StatusCode::TOO_MANY_REQUESTS
    );
    assert_eq!(
        sign_in_from(&l.state, proxy, Some("2001:db8:1:3::1")).await,
        StatusCode::UNAUTHORIZED
    );
    // The audit trail names the client, never the proxy.
    let addresses: Vec<String> = sqlx::query_scalar(
        "SELECT DISTINCT detail->>'address' FROM audit_events WHERE action = 'auth.password.failed' ORDER BY 1",
    )
    .fetch_all(&pool)
    .await
    .expect("audit");
    assert_eq!(
        addresses,
        [
            "198.51.100.7",
            "198.51.100.8",
            "2001:db8:1:2::1",
            "2001:db8:1:3::1"
        ]
    );
}

#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn creating_accounts_is_checked_validated_and_unique(pool: Pool) {
    let (l, admin) = setup_lab(pool).await;
    create(&l.state, &admin, "henry").await;
    let post = |token: String, body: Value| {
        let state = l.state.clone();
        async move {
            call(
                &state,
                "POST",
                "/api/v1/identity/local-accounts",
                Some(&token),
                Some(body),
            )
            .await
        }
    };
    let (status, e, _) = post(admin.clone(), json!({ "username": "HENRY" })).await;
    assert_eq!(
        (status, code(&e)),
        (StatusCode::CONFLICT, Some("already_exists"))
    );
    // Nobody else may already go by that name either (an identity-provider user here).
    l.user("sub-ivy", "ivy").await;
    let (status, e, _) = post(admin.clone(), json!({ "username": "ivy" })).await;
    assert_eq!(
        (status, code(&e)),
        (StatusCode::CONFLICT, Some("already_exists"))
    );
    for bad in ["a", "two words", "x@example.org", &"y".repeat(65)] {
        let (status, _, _) = post(admin.clone(), json!({ "username": bad })).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}");
    }
    let (status, _, _) = post(
        admin.clone(),
        json!({ "username": "jack", "email": "not an address" }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // People without user.manage are refused at the gate and by the handler.
    let auditor = apelora_persistence::create_token(&l.pool, "aud", "auditor", None)
        .await
        .expect("token")
        .0;
    let (status, _, _) = post(auditor.clone(), json!({ "username": "kate" })).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let person = l.token("sub-lee", "lee");
    let (status, e, _) = post(person.clone(), json!({ "username": "kate" })).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{e}");
    let (status, _, _) = call(
        &l.state,
        "PUT",
        "/api/v1/identity/sign-in/local-accounts",
        Some(&person),
        Some(json!({ "enabled": false })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _, _) = call(
        &l.state,
        "POST",
        "/api/v1/identity/local-accounts",
        None,
        Some(json!({ "username": "kate" })),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn turning_local_accounts_off_ends_password_sessions_and_refuses_sign_in(pool: Pool) {
    let (l, admin) = setup_lab(pool).await;
    let (id, link) = create(&l.state, &admin, "mia").await;
    assert_eq!(
        set_up(&l.state, &link, PASSWORD).await.0,
        StatusCode::NO_CONTENT
    );
    let s = session(&l.state, "mia", PASSWORD).await;
    // A directory that is not offered for sign-in is refused before any bind.
    let (status, e, _) = call(
        &l.state,
        "POST",
        "/api/v1/sign-in/password",
        None,
        Some(json!({ "username": "mia", "password": PASSWORD, "directory": Uuid::new_v4() })),
    )
    .await;
    assert_eq!(
        (status, code(&e)),
        (StatusCode::BAD_REQUEST, Some("directory_unavailable"))
    );

    // A super admin signed in with a local account cannot turn local accounts off themselves.
    apelora_persistence::identity::insert_assignment(
        &l.pool,
        &new_assignment(id, Builtin::PlatformSuperAdmin, Scope::Platform),
    )
    .await
    .expect("assign");
    let (status, e, _) = call(
        &l.state,
        "PUT",
        "/api/v1/identity/sign-in/local-accounts",
        Some(&s),
        Some(json!({ "enabled": false })),
    )
    .await;
    assert_eq!(
        (status, code(&e)),
        (StatusCode::CONFLICT, Some("would_lock_out"))
    );
    let (status, settings, _) =
        call(&l.state, "GET", "/api/v1/identity/sign-in", Some(&s), None).await;
    assert_eq!(status, StatusCode::OK, "{settings}");
    assert_eq!(
        settings["localAccounts"],
        json!({ "enabled": true, "ready": 1, "pending": 0 })
    );

    let (status, r, _) = call(
        &l.state,
        "PUT",
        "/api/v1/identity/sign-in/local-accounts",
        Some(&admin),
        Some(json!({ "enabled": false })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{r}");
    assert_eq!(r["enabled"], false);
    assert_eq!(whoami(&l.state, &s).await.0, StatusCode::UNAUTHORIZED);
    let (status, e) = sign_in(&l.state, "mia", PASSWORD).await;
    assert_eq!(
        (status, code(&e)),
        (StatusCode::BAD_REQUEST, Some("local_accounts_disabled"))
    );
    let (_, opts, _) = call(&l.state, "GET", "/api/v1/sign-in", None, None).await;
    assert_eq!(opts["localAccounts"], false);
    assert_eq!(
        audit_count(&l.pool, "identity.local_accounts.disabled").await,
        1
    );
    // Turned on again, the sessions from before stay ended.
    let (status, r, _) = call(
        &l.state,
        "PUT",
        "/api/v1/identity/sign-in/local-accounts",
        Some(&admin),
        Some(json!({ "enabled": true })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{r}");
    assert_eq!(whoami(&l.state, &s).await.0, StatusCode::UNAUTHORIZED);
}

/// A lab installation with no identity provider: local accounts can be the only way in, and
/// the guards count them.
#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn local_accounts_count_as_a_way_in_for_the_lockout_guards(pool: Pool) {
    let state = AppState::new(
        apelora_incus_adapter::Provider::Mock(MockIncus::default()),
        Auth::Tokens(pool.clone()),
    );
    let admin = apelora_persistence::create_token(&pool, "admin", "fabric-admin", None)
        .await
        .expect("token")
        .0;
    assert!(
        !sessions_auth::local_way_in(&state).await.expect("guard"),
        "off"
    );
    let (status, _, _) = call(
        &state,
        "PUT",
        "/api/v1/identity/sign-in/local-accounts",
        Some(&admin),
        Some(json!({ "enabled": true })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        !sessions_auth::local_way_in(&state).await.expect("guard"),
        "on, but nobody is set up"
    );
    let (id, link) = create(&state, &admin, "root-admin").await;
    assert_eq!(
        set_up(&state, &link, PASSWORD).await.0,
        StatusCode::NO_CONTENT
    );
    assert!(sessions_auth::local_way_in(&state).await.expect("guard"));
    apelora_persistence::identity::insert_assignment(
        &pool,
        &new_assignment(id, Builtin::PlatformSuperAdmin, Scope::Platform),
    )
    .await
    .expect("assign");

    // With a local account set up, API tokens can be turned off (by the local admin).
    let s = session(&state, "root-admin", PASSWORD).await;
    let (status, r, _) = call(
        &state,
        "PUT",
        "/api/v1/identity/sign-in/api-tokens",
        Some(&s),
        Some(json!({ "enabled": false })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{r}");
    assert_eq!(
        whoami(&state, &admin).await.0,
        StatusCode::UNAUTHORIZED,
        "API tokens are off"
    );
    assert_eq!(
        whoami(&state, &s).await.0,
        StatusCode::OK,
        "the local account is the way in"
    );
    // Now local accounts are the only way in: they cannot be turned off.
    assert!(super::auth_config::guard_leaving_local_accounts(&state).is_err());
    let (status, e, _) = call(
        &state,
        "PUT",
        "/api/v1/identity/sign-in/local-accounts",
        Some(&s),
        Some(json!({ "enabled": false })),
    )
    .await;
    assert_eq!(
        (status, code(&e)),
        (StatusCode::CONFLICT, Some("would_lock_out"))
    );
    // A disabled person does not count.
    apelora_persistence::identity::set_user_disabled(&pool, id, true)
        .await
        .expect("disable");
    assert!(!sessions_auth::local_way_in(&state).await.expect("guard"));
    // With API tokens on, turning local accounts off is fine.
    let on = AppState::new(
        apelora_incus_adapter::Provider::Mock(MockIncus::default()),
        Auth::Tokens(pool.clone()),
    );
    assert!(super::auth_config::guard_leaving_local_accounts(&on).is_ok());
}

// ---- a second factor (ADR 0032) -------------------------------------------------------------------

const FACTOR: &str = "/api/v1/me/second-factor";
const CONFIRM: &str = "/api/v1/me/second-factor/confirm";
const REMOVE: &str = "/api/v1/me/second-factor/remove";

async fn sign_in_with(
    state: &AppState,
    username: &str,
    password: &str,
    given: &str,
) -> (StatusCode, Value) {
    let (s, v, _) = call(
        state,
        "POST",
        "/api/v1/sign-in/password",
        None,
        Some(json!({ "username": username, "password": password, "code": given })),
    )
    .await;
    (s, v)
}

/// A local account that signs in with a second factor: its id, secret, recovery codes and the
/// session it was set up in.
async fn with_factor(
    state: &AppState,
    admin: &str,
    username: &str,
) -> (Uuid, String, Vec<String>, String) {
    let (id, link) = create(state, admin, username).await;
    assert_eq!(
        set_up(state, &link, PASSWORD).await.0,
        StatusCode::NO_CONTENT
    );
    let here = session(state, username, PASSWORD).await;
    let (status, s, headers) = call(
        state,
        "POST",
        FACTOR,
        Some(&here),
        Some(json!({ "password": PASSWORD })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{s}");
    assert_eq!(headers[header::CACHE_CONTROL], "no-store");
    let secret = s["secret"].as_str().expect("secret").to_owned();
    assert_eq!(
        s["uri"],
        format!("otpauth://totp/Apelora:{username}?secret={secret}&issuer=Apelora")
    );
    let proof = json!({ "password": PASSWORD, "code": second_factor::code_for(&secret, 0) });
    let (status, r, headers) = call(state, "POST", CONFIRM, Some(&here), Some(proof)).await;
    assert_eq!(status, StatusCode::OK, "{r}");
    assert_eq!(headers[header::CACHE_CONTROL], "no-store");
    let codes = serde_json::from_value(r["recoveryCodes"].clone()).expect("codes");
    (id, secret, codes, here)
}

/// Codes work once per 30 seconds; this lets a test use the next one without waiting.
async fn time_passes(pool: &Pool) {
    sqlx::query("UPDATE second_factors SET last_step = 0")
        .execute(pool)
        .await
        .expect("steps");
}

async fn counts_as_multi_factor(pool: &Pool, token_session_of: Uuid) -> Vec<bool> {
    sqlx::query_scalar(
        "SELECT mfa FROM user_sessions WHERE user_id = $1 AND revoked_at IS NULL ORDER BY created_at",
    )
    .bind(token_session_of)
    .fetch_all(pool)
    .await
    .expect("sessions")
}

#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn a_second_factor_is_asked_for_after_the_password_and_each_code_works_once(pool: Pool) {
    let (l, admin) = setup_lab(pool).await;
    let (_, link) = create(&l.state, &admin, "heidi").await;
    assert_eq!(
        set_up(&l.state, &link, PASSWORD).await.0,
        StatusCode::NO_CONTENT
    );
    let here = session(&l.state, "heidi", PASSWORD).await;
    let elsewhere = session(&l.state, "heidi", PASSWORD).await;
    let status_of = |token: String| {
        let state = l.state.clone();
        async move { call(&state, "GET", FACTOR, Some(&token), None).await }
    };
    assert_eq!(
        status_of(here.clone()).await.1,
        json!({ "enabled": false, "since": null, "recoveryCodes": 0 })
    );

    // Started and never finished: sign-in stays as it was.
    let start = |password: &str| Some(json!({ "password": password }));
    let (status, e, _) = call(
        &l.state,
        "POST",
        FACTOR,
        Some(&here),
        start("not my password"),
    )
    .await;
    assert_eq!(
        (status, code(&e)),
        (StatusCode::BAD_REQUEST, Some("wrong_password"))
    );
    let (_, first, _) = call(&l.state, "POST", FACTOR, Some(&here), start(PASSWORD)).await;
    session(&l.state, "heidi", PASSWORD).await;
    // Asking again replaces the secret: a code of the first one no longer counts.
    let (_, second, _) = call(&l.state, "POST", FACTOR, Some(&here), start(PASSWORD)).await;
    let proof = |secret: &Value, ahead: i64| {
        let code = second_factor::code_for(secret.as_str().expect("secret"), ahead);
        Some(json!({ "password": PASSWORD, "code": code }))
    };
    let (status, e, _) = call(
        &l.state,
        "POST",
        CONFIRM,
        Some(&here),
        proof(&first["secret"], 0),
    )
    .await;
    assert_eq!(
        (status, code(&e)),
        (StatusCode::BAD_REQUEST, Some("wrong_code"))
    );
    let confirming = proof(&second["secret"], 0);
    let spent = confirming.clone().expect("body")["code"]
        .as_str()
        .expect("code")
        .to_owned();
    let (status, r, _) = call(&l.state, "POST", CONFIRM, Some(&here), confirming).await;
    assert_eq!(status, StatusCode::OK, "{r}");
    assert_eq!(
        whoami(&l.state, &here).await.0,
        StatusCode::OK,
        "this session stays"
    );
    assert_eq!(
        whoami(&l.state, &elsewhere).await.0,
        StatusCode::UNAUTHORIZED,
        "others end"
    );
    let s = status_of(here.clone()).await.1;
    assert_eq!(
        (&s["enabled"], &s["recoveryCodes"]),
        (&json!(true), &json!(10))
    );
    let (status, e, _) = call(&l.state, "POST", FACTOR, Some(&here), start(PASSWORD)).await;
    assert_eq!(
        (status, code(&e)),
        (StatusCode::CONFLICT, Some("second_factor_on"))
    );

    // The password alone, with an empty code, or wrong: the wrong password never hints at a code.
    let secret = second["secret"].as_str().expect("secret");
    for (password, given, want) in [
        (PASSWORD, "", "second_factor_required"),
        (PASSWORD, "000 00", "invalid_code"),
        (
            "not my password",
            &second_factor::code_for(secret, 1),
            "invalid_credentials",
        ),
        // Spent when it was confirmed.
        (PASSWORD, &spent, "invalid_code"),
    ] {
        let (status, e) = sign_in_with(&l.state, "heidi", password, given).await;
        assert_eq!(
            (status, code(&e)),
            (StatusCode::UNAUTHORIZED, Some(want)),
            "{given:?}"
        );
    }
    let next = second_factor::code_for(secret, 1);
    let typed = format!("{} {}", &next[..3], &next[3..]);
    let (status, s) = sign_in_with(&l.state, "heidi", PASSWORD, &typed).await;
    // Four failures since the last sign-in, one of them while setting up: not locked yet.
    assert_eq!(status, StatusCode::OK, "{s}");
    let (status, e) = sign_in_with(&l.state, "heidi", PASSWORD, &next).await;
    assert_eq!(
        (status, code(&e)),
        (StatusCode::UNAUTHORIZED, Some("invalid_code")),
        "once"
    );

    // Neither the secret nor a code is in the audit trail.
    let trail: String =
        sqlx::query_scalar("SELECT string_agg(detail::text, ' ') FROM audit_events")
            .fetch_one(&l.pool)
            .await
            .expect("audit");
    assert!(!trail.contains(secret) && !trail.contains(&next), "{trail}");
    assert!(trail.contains(r#""secondFactor": "app""#), "{trail}");
}

#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn wrong_codes_lock_the_account_even_between_right_passwords(pool: Pool) {
    let (l, admin) = setup_lab(pool).await;
    let (_, secret, _, _) = with_factor(&l.state, &admin, "ivan").await;
    for _ in 0..5 {
        // The right password without a code must not start the count again.
        let (_, e) = sign_in(&l.state, "ivan", PASSWORD).await;
        assert_eq!(code(&e), Some("second_factor_required"));
        let (_, e) = sign_in_with(&l.state, "ivan", PASSWORD, "not a code").await;
        assert_eq!(code(&e), Some("invalid_code"));
    }
    let (status, e) = sign_in_with(
        &l.state,
        "ivan",
        PASSWORD,
        &second_factor::code_for(&secret, 1),
    )
    .await;
    assert_eq!(
        (status, code(&e)),
        (StatusCode::UNAUTHORIZED, Some("invalid_credentials")),
        "locked"
    );
    assert_eq!(audit_count(&l.pool, "auth.locked").await, 1);
}

#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn a_new_password_keeps_the_second_factor_and_a_recovery_code_works_once(pool: Pool) {
    let (l, admin) = setup_lab(pool).await;
    let (id, secret, codes, here) = with_factor(&l.state, &admin, "judy").await;
    const NEW: &str = "a fresh passphrase";
    let (status, e, _) = call(
        &l.state,
        "PUT",
        "/api/v1/me/password",
        Some(&here),
        Some(json!({ "current": PASSWORD, "new": NEW })),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{e}");
    let (status, s) =
        sign_in_with(&l.state, "judy", NEW, &second_factor::code_for(&secret, 1)).await;
    assert_eq!(status, StatusCode::OK, "{s}");

    let typed = codes[0].to_lowercase();
    assert_eq!(
        sign_in_with(&l.state, "judy", NEW, &typed).await.0,
        StatusCode::OK
    );
    let (_, e) = sign_in_with(&l.state, "judy", NEW, &typed).await;
    assert_eq!(code(&e), Some("invalid_code"), "used");
    assert_eq!(
        counts_as_multi_factor(&l.pool, id).await,
        [true, true, true]
    );
    let (_, s, _) = call(&l.state, "GET", FACTOR, Some(&here), None).await;
    assert_eq!(s["recoveryCodes"], 9);

    // Removing it takes the password and a code; then the password is enough, and counts for less.
    let proof = |code: &str| Some(json!({ "password": NEW, "code": code }));
    let (status, e, _) = call(&l.state, "POST", REMOVE, Some(&here), proof("123")).await;
    assert_eq!(
        (status, code(&e)),
        (StatusCode::BAD_REQUEST, Some("wrong_code"))
    );
    let (status, e, _) = call(&l.state, "POST", REMOVE, Some(&here), proof(&codes[1])).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{e}");
    assert_eq!(counts_as_multi_factor(&l.pool, id).await, [false]);
    let (status, e, _) = call(&l.state, "POST", REMOVE, Some(&here), proof(&codes[2])).await;
    assert_eq!(
        (status, code(&e)),
        (StatusCode::CONFLICT, Some("second_factor_off"))
    );
    session(&l.state, "judy", NEW).await;
    assert_eq!(counts_as_multi_factor(&l.pool, id).await, [false, false]);
}

#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn a_reset_takes_the_second_factor_away(pool: Pool) {
    let (l, admin) = setup_lab(pool).await;
    let (id, ..) = with_factor(&l.state, &admin, "kim").await;
    let (status, r, _) = call(
        &l.state,
        "POST",
        &format!("/api/v1/identity/local-accounts/{id}/reset"),
        Some(&admin),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{r}");
    let link = r["setupToken"].as_str().expect("token");
    assert_eq!(
        set_up(&l.state, link, PASSWORD).await.0,
        StatusCode::NO_CONTENT
    );
    session(&l.state, "kim", PASSWORD).await;
    // An API token or a person from a provider has none to set up here.
    for token in [admin.clone(), l.token("someone", "someone")] {
        let (status, e, _) = call(&l.state, "GET", FACTOR, Some(&token), None).await;
        assert_eq!(
            (status, code(&e)),
            (StatusCode::CONFLICT, Some("not_a_local_account"))
        );
    }
}

/// What a multi-factor policy covers opens to a local account with a second factor, and the last
/// such sign-in cannot be taken away while the policy needs it.
#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn a_policy_that_needs_multi_factor_accepts_it_and_keeps_the_last_one(pool: Pool) {
    let (mut l, admin) = setup_lab(pool).await;
    // No provider here reports a second factor.
    l.state.oidc = None;
    let policy = |enabled: bool| {
        Some(
            json!({ "kind": "mfa", "name": "second factor", "enabled": enabled,
                     "parameters": { "infrastructure": true } }),
        )
    };
    let (status, e, _) = call(
        &l.state,
        "PUT",
        "/api/v1/identity/policies",
        Some(&admin),
        policy(true),
    )
    .await;
    assert_eq!(
        (status, code(&e)),
        (StatusCode::CONFLICT, Some("mfa_unavailable")),
        "{e}"
    );

    let (id, secret, codes, here) = with_factor(&l.state, &admin, "lena").await;
    apelora_persistence::identity::insert_assignment(
        &l.pool,
        &new_assignment(id, Builtin::PlatformSuperAdmin, Scope::Platform),
    )
    .await
    .expect("assign");
    let (status, e, _) = call(
        &l.state,
        "PUT",
        "/api/v1/identity/policies",
        Some(&admin),
        policy(true),
    )
    .await;
    assert!(status.is_success(), "{e}");

    let covered = |token: String| {
        let state = l.state.clone();
        async move {
            call(
                &state,
                "PUT",
                "/api/v1/identity/sign-in/local-accounts",
                Some(&token),
                Some(json!({ "enabled": true })),
            )
            .await
        }
    };
    time_passes(&l.pool).await;
    let (_, s) = sign_in_with(
        &l.state,
        "lena",
        PASSWORD,
        &second_factor::code_for(&secret, 0),
    )
    .await;
    let (status, e, _) = covered(s["token"].as_str().expect("token").to_owned()).await;
    assert_eq!(status, StatusCode::OK, "{e}");

    let (status, e, _) = call(
        &l.state,
        "POST",
        REMOVE,
        Some(&here),
        Some(json!({ "password": PASSWORD, "code": codes[0] })),
    )
    .await;
    assert_eq!(
        (status, code(&e)),
        (StatusCode::CONFLICT, Some("mfa_unavailable")),
        "{e}"
    );
    // Refused before it was spent.
    let (_, s, _) = call(&l.state, "GET", FACTOR, Some(&here), None).await;
    assert_eq!(s["recoveryCodes"], 10);
    assert!(
        second_factor::guard_last(&l.state, None).await.is_err(),
        "local accounts off"
    );
    // A provider that only could report one shuts nobody out. Once an administrator brought one
    // through it, a local one no longer counts.
    let with_provider = setup_lab(l.pool.clone()).await.0.state;
    assert_eq!(
        call(
            &with_provider,
            "PUT",
            "/api/v1/identity/sign-in/local-accounts",
            Some(&here),
            Some(json!({ "enabled": true }))
        )
        .await
        .0,
        StatusCode::OK
    );
    administrator_uses_the_provider(&l.pool).await;
    let (status, e, _) = call(
        &with_provider,
        "PUT",
        "/api/v1/identity/sign-in/local-accounts",
        Some(&here),
        Some(json!({ "enabled": true })),
    )
    .await;
    assert_eq!(
        (status, code(&e)),
        (StatusCode::FORBIDDEN, Some("mfa_required")),
        "{e}"
    );
    let (_, _, _, _) = with_factor(&l.state, &admin, "mona").await;
    assert!(
        second_factor::guard_last(&l.state, Some(id)).await.is_ok(),
        "mona's remains"
    );
}

/// What a sign-in through the lab's provider leaves behind.
async fn administrator_uses_the_provider(pool: &Pool) {
    let user = apelora_persistence::identity::upsert_user(
        pool,
        super::identity_tests::ISS,
        "idp-admin",
        Some("idp-admin"),
        None,
        None,
    )
    .await
    .expect("user");
    apelora_persistence::identity::insert_assignment(
        pool,
        &new_assignment(user.id, Builtin::PlatformSuperAdmin, Scope::Platform),
    )
    .await
    .expect("assign");
    apelora_persistence::identity::saw_second_factor(pool, user.id, false)
        .await
        .expect("seen");
}

/// ADR 0032, point 10: with the policy a new installation starts with, an administrator's
/// password alone changes nothing, `whoami` says what to do, and setting the second factor up is
/// enough to go on in the same session.
#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn an_administrator_is_told_to_set_up_a_second_factor_and_goes_on_once_they_did(pool: Pool) {
    let (mut l, admin) = setup_lab(pool).await;
    l.state.oidc = None;
    apelora_persistence::identity::save_policy(
        &l.pool,
        apelora_persistence::first_policy::NAME,
        "mfa",
        &json!({ "infrastructure": true }),
        true,
        "migrate",
    )
    .await
    .expect("policy");
    let needed = async |state: &AppState, token: &str| {
        let (status, me, _) = call(state, "GET", "/api/v1/whoami", Some(token), None).await;
        assert_eq!(status, StatusCode::OK, "{me}");
        me["mfaNeeded"].clone()
    };
    let change = async |token: &str| {
        let body = Some(json!({ "enabled": true }));
        let path = "/api/v1/identity/sign-in/local-accounts";
        let (status, e, _) = call(&l.state, "PUT", path, Some(token), body).await;
        (status, code(&e).map(str::to_owned))
    };
    // API tokens are exempt: the installation's first administrator starts with one.
    assert_eq!(needed(&l.state, &admin).await, Value::Null);
    assert_eq!(change(&admin).await.0, StatusCode::OK);

    let (id, link) = create(&l.state, &admin, "nora").await;
    assert_eq!(
        set_up(&l.state, &link, PASSWORD).await.0,
        StatusCode::NO_CONTENT
    );
    let here = session(&l.state, "nora", PASSWORD).await;
    // No role, then one that only reads: nothing is withheld.
    assert_eq!(needed(&l.state, &here).await, Value::Null);
    let assign = async |role| {
        apelora_persistence::identity::insert_assignment(
            &l.pool,
            &new_assignment(id, role, Scope::Platform),
        )
        .await
        .expect("assign")
    };
    assign(Builtin::Auditor).await;
    assert_eq!(needed(&l.state, &here).await, Value::Null);

    assign(Builtin::PlatformSuperAdmin).await;
    assert_eq!(needed(&l.state, &here).await, "set-up");
    assert_eq!(
        change(&here).await,
        (StatusCode::FORBIDDEN, Some("mfa_required".to_owned()))
    );
    // Giving a role away says the same, not that the role is beyond them.
    let give = json!({ "userId": Uuid::new_v4(), "role": "fabric-administrator", "minutes": 30, "reason": "restore access in an outage" });
    let path = "/api/v1/identity/emergency-access";
    let (status, e, _) = call(&l.state, "POST", path, Some(&here), Some(give)).await;
    assert_eq!(
        (status, code(&e)),
        (StatusCode::FORBIDDEN, Some("mfa_required")),
        "{e}"
    );
    // Where a provider reports a second factor, a local one would not help.
    let with_provider = setup_lab(l.pool.clone()).await.0.state;
    assert_eq!(needed(&with_provider, &here).await, "set-up");
    administrator_uses_the_provider(&l.pool).await;
    assert_eq!(needed(&with_provider, &here).await, "sign-in");

    let body = Some(json!({ "password": PASSWORD }));
    let (_, s, _) = call(&l.state, "POST", FACTOR, Some(&here), body).await;
    // Started is not turned on.
    assert_eq!(needed(&l.state, &here).await, "set-up");
    let secret = s["secret"].as_str().expect("secret");
    let proof = json!({ "password": PASSWORD, "code": second_factor::code_for(secret, 0) });
    let (status, r, _) = call(&l.state, "POST", CONFIRM, Some(&here), Some(proof)).await;
    assert_eq!(status, StatusCode::OK, "{r}");
    assert_eq!(needed(&l.state, &here).await, Value::Null);
    assert_eq!(change(&here).await.0, StatusCode::OK);
}

/// Runs `request` until it waits for the account's row, makes `change` first, and lets it go on:
/// what two requests at the same moment do.
async fn overtaken<T>(pool: &Pool, change: &str, id: Uuid, request: impl Future<Output = T>) -> T {
    let mut tx = pool.begin().await.expect("begin");
    sqlx::query("SELECT 1 FROM local_credentials WHERE user_id = $1 FOR UPDATE")
        .bind(id)
        .execute(&mut *tx)
        .await
        .expect("hold");
    let first = async {
        loop {
            let waiting: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM pg_stat_activity
                     WHERE datname = current_database() AND wait_event_type = 'Lock')",
            )
            .fetch_one(pool)
            .await
            .expect("activity");
            if waiting {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        sqlx::query(change)
            .bind(id)
            .execute(&mut *tx)
            .await
            .expect("change");
        tx.commit().await.expect("commit");
    };
    tokio::join!(request, first).0
}

const LOCKED: &str =
    "UPDATE local_credentials SET locked_until = now() + interval '15 minutes' WHERE user_id = $1";
const RESET: &str = "UPDATE local_credentials SET password_hash = NULL WHERE user_id = $1";

#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn a_lock_or_a_reset_wins_over_a_sign_in_that_was_already_running(pool: Pool) {
    let (l, admin) = setup_lab(pool).await;
    let (id, secret, codes, here) = with_factor(&l.state, &admin, "nina").await;
    let refused = |(status, e): (StatusCode, Value), why: &str| {
        assert_eq!(
            (status, code(&e)),
            (StatusCode::UNAUTHORIZED, Some("invalid_credentials")),
            "{why}: {e}"
        );
    };
    let right = second_factor::code_for(&secret, 1);
    let sign = sign_in_with(&l.state, "nina", PASSWORD, &right);
    refused(overtaken(&l.pool, LOCKED, id, sign).await, "locked");
    let locked: bool =
        sqlx::query_scalar("SELECT locked_until > now() FROM local_credentials WHERE user_id = $1")
            .bind(id)
            .fetch_one(&l.pool)
            .await
            .expect("lock");
    assert!(locked, "the right code does not lift the lock");

    // The same for what a signed-in person does with the password.
    let unlock = async || {
        sqlx::query("UPDATE local_credentials SET locked_until = NULL, failed_attempts = 0")
            .execute(&l.pool)
            .await
            .expect("unlock");
    };
    unlock().await;
    let remove = call(
        &l.state,
        "POST",
        REMOVE,
        Some(&here),
        Some(json!({ "password": PASSWORD, "code": codes[0] })),
    );
    let (status, e, _) = overtaken(&l.pool, LOCKED, id, remove).await;
    assert_eq!(
        (status, code(&e)),
        (StatusCode::CONFLICT, Some("account_locked"))
    );
    unlock().await;

    // A reset came first: no session, and a password change does not undo it.
    let hash: String =
        sqlx::query_scalar("SELECT password_hash FROM local_credentials WHERE user_id = $1")
            .bind(id)
            .fetch_one(&l.pool)
            .await
            .expect("hash");
    let sign = sign_in_with(&l.state, "nina", PASSWORD, &codes[1]);
    refused(overtaken(&l.pool, RESET, id, sign).await, "reset");
    sqlx::query("UPDATE local_credentials SET password_hash = $2 WHERE user_id = $1")
        .bind(id)
        .bind(hash)
        .execute(&l.pool)
        .await
        .expect("again");
    let change = call(
        &l.state,
        "PUT",
        "/api/v1/me/password",
        Some(&here),
        Some(json!({ "current": PASSWORD, "new": "another long phrase" })),
    );
    let (status, e, _) = overtaken(&l.pool, RESET, id, change).await;
    assert_eq!(
        (status, code(&e)),
        (StatusCode::BAD_REQUEST, Some("wrong_password"))
    );
    let none: bool = sqlx::query_scalar(
        "SELECT password_hash IS NULL FROM local_credentials WHERE user_id = $1",
    )
    .bind(id)
    .fetch_one(&l.pool)
    .await
    .expect("password");
    assert!(none, "still reset");
}

#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn a_second_factor_turned_on_during_a_sign_in_is_asked_for(pool: Pool) {
    let (l, admin) = setup_lab(pool).await;
    let (id, ..) = with_factor(&l.state, &admin, "olga").await;
    sqlx::query("UPDATE second_factors SET confirmed_at = NULL")
        .execute(&l.pool)
        .await
        .expect("being set up");
    let on = "UPDATE second_factors SET confirmed_at = now() WHERE user_id = $1";
    let (status, e) = overtaken(&l.pool, on, id, sign_in(&l.state, "olga", PASSWORD)).await;
    assert_eq!(
        (status, code(&e)),
        (StatusCode::UNAUTHORIZED, Some("second_factor_required"))
    );
}
