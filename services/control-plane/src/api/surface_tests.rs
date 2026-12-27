// SPDX-License-Identifier: AGPL-3.0-only
//! The public surface through the whole router: security headers, the redacted and cached
//! `/health`, and the rate limits (per address, per refused credential, per caller's writes).

use super::*;
use apelora_incus_adapter::{IncusClient, MockIncus};
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{HeaderMap, Request};
use http_body_util::BodyExt;
use serde_json::json;
use std::net::SocketAddr;
use tower::ServiceExt;

/// Sends a request as if it came from `peer` over a real connection.
async fn send(
    state: &AppState,
    method: &str,
    path: &str,
    peer: &str,
    headers: &[(&str, &str)],
) -> (StatusCode, HeaderMap, Value) {
    let mut req = Request::builder().method(method).uri(path);
    for (k, v) in headers {
        req = req.header(*k, *v);
    }
    let mut req = req.body(Body::empty()).expect("request");
    let peer: SocketAddr = peer.parse().expect("peer");
    req.extensions_mut().insert(ConnectInfo(peer));
    let res = router(state.clone()).oneshot(req).await.expect("response");
    let (status, headers) = (res.status(), res.headers().clone());
    let bytes = res.into_body().collect().await.expect("body").to_bytes();
    (
        status,
        headers,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

fn dev() -> AppState {
    AppState::new(
        Provider::Mock(MockIncus::default()),
        Auth::DisabledForDevelopment,
    )
}

fn unreachable_incus() -> Provider {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");
    drop(listener);
    Provider::Incus(IncusClient::plain_for_tests(&format!("http://{addr}")))
}

fn limits(
    public: (u32, u32),
    failed: (u32, u32),
    writes: (u32, u32),
) -> rate_limit::RateLimitConfig {
    let r = |(per_minute, burst)| rate_limit::Rate { per_minute, burst };
    rate_limit::RateLimitConfig {
        public: r(public),
        failed_auth: r(failed),
        writes: r(writes),
        ..Default::default()
    }
}

#[tokio::test]
async fn api_responses_carry_the_security_headers_errors_included() {
    let state = dev();
    for (method, path) in [
        ("GET", "/api/v1/health"),
        ("GET", "/api/v1/instances"),
        ("GET", "/api/v1/no-such-route"),
        ("POST", "/api/v1/instances"),
    ] {
        let (_, h, _) = send(&state, method, path, "192.0.2.1:5000", &[]).await;
        assert_eq!(h["x-content-type-options"], "nosniff", "{path}");
        assert_eq!(h["referrer-policy"], "no-referrer", "{path}");
        assert_eq!(h["x-frame-options"], "DENY", "{path}");
        assert_eq!(
            h["content-security-policy"], "default-src 'none'; frame-ancestors 'none'",
            "{path}"
        );
        assert_eq!(h["cache-control"], "no-store", "{path}");
        assert!(h.get("x-request-id").is_some(), "{path}");
        assert!(
            !h.contains_key("strict-transport-security"),
            "plain HTTP: {path}"
        );
    }
    let (_, h, _) = send(
        &dev().with_tls(true),
        "GET",
        "/api/v1/health",
        "192.0.2.1:5000",
        &[],
    )
    .await;
    assert_eq!(h["strict-transport-security"], "max-age=31536000");
}

#[tokio::test]
async fn public_health_names_no_incus_versions_or_errors_and_system_does_for_signed_in_callers() {
    let state = AppState::new(unreachable_incus(), Auth::DisabledForDevelopment);
    let (status, _, body) = send(&state, "GET", "/api/v1/health", "192.0.2.1:5000", &[]).await;
    assert_eq!(status, 200);
    let keys: Vec<&str> = body
        .as_object()
        .expect("object")
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(
        keys,
        [
            "apiVersion",
            "auth",
            "checkedAt",
            "incus",
            "provider",
            "service",
            "status",
            "version"
        ]
    );
    assert_eq!(body["incus"], json!({ "connected": false }));
    let text = body.to_string();
    for leak in [
        "error",
        "Version\":\"7",
        "127.0.0.1",
        "refused",
        "serverVersion",
    ] {
        assert!(!text.contains(leak), "{leak} in {text}");
    }
    // The detail is on the authenticated system route.
    let (status, _, system) = send(&state, "GET", "/api/v1/system", "192.0.2.1:5000", &[]).await;
    assert_eq!(status, 200);
    assert_eq!(system["incus"]["connected"], false);
    assert!(
        system["incus"]["error"]
            .as_str()
            .is_some_and(|e| !e.is_empty()),
        "{system}"
    );
    let (_, _, mock) = send(&dev(), "GET", "/api/v1/system", "192.0.2.1:5000", &[]).await;
    assert_eq!(mock["incus"]["apiVersion"], "1.0", "{mock}");
}

/// The workspace version in Cargo.toml is never bumped (`0.0.0`): health, the system page and
/// the health page report the version the build was given, not that placeholder.
#[tokio::test]
async fn health_and_system_report_the_build_version_not_the_workspace_placeholder() {
    let state = dev();
    let (_, _, health) = send(&state, "GET", "/api/v1/health", "192.0.2.1:5000", &[]).await;
    let (_, _, system) = send(&state, "GET", "/api/v1/system", "192.0.2.1:5000", &[]).await;
    let (_, _, parts) = send(
        &state,
        "GET",
        "/api/v1/health/components",
        "192.0.2.1:5000",
        &[],
    )
    .await;
    for (what, v) in [
        ("health", &health["version"]),
        ("system", &system["version"]),
        ("health/components", &parts["controlPlane"]["version"]),
    ] {
        assert_ne!(v, env!("CARGO_PKG_VERSION"), "{what}: {v}");
        assert_eq!(v, apelora_domain::VERSION, "{what}");
    }
}

/// Readiness (`/api/v1/ready`) is public, says only ready or not, and is not ready while the
/// process stops. Without a database (development) there is nothing else to wait for.
#[tokio::test]
async fn readiness_answers_ready_until_the_control_plane_begins_to_stop() {
    let state = AppState::new(unreachable_incus(), Auth::DisabledForDevelopment);
    let (status, _, body) = send(&state, "GET", "/api/v1/ready", "192.0.2.1:5000", &[]).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body, json!({ "status": "ready" }), "Incus is not asked");
    state.begin_stopping();
    let (status, h, body) = send(&state, "GET", "/api/v1/ready", "192.0.2.1:5000", &[]).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(body["error"]["code"], "not_ready", "{body}");
    assert_eq!(body["error"]["message"], "the control plane is stopping");
    assert_eq!(h["cache-control"], "no-store");
    // The liveness answer for people stays as it was.
    let (status, _, body) = send(&state, "GET", "/api/v1/health", "192.0.2.1:5000", &[]).await;
    assert_eq!((status, &body["status"]), (StatusCode::OK, &json!("ok")));
}

/// With a database, readiness asks it (a trivial query, at most every 2 s) and answers 503 when
/// it does not answer, without the database's error text or any version.
#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn readiness_follows_the_database_and_names_no_internal_error(pool: Pool) {
    let ready = || {
        AppState::new(
            Provider::Mock(MockIncus::default()),
            Auth::Tokens(pool.clone()),
        )
    };
    let (status, _, body) = send(&ready(), "GET", "/api/v1/ready", "192.0.2.1:5000", &[]).await;
    assert_eq!(status, 200, "no sign-in needed: {body}");
    assert_eq!(body, json!({ "status": "ready" }));
    pool.close().await;
    let (status, _, body) = send(&ready(), "GET", "/api/v1/ready", "192.0.2.1:5000", &[]).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        body,
        json!({ "error": { "code": "not_ready", "message": "the database does not answer" } })
    );
}

#[tokio::test]
async fn public_routes_are_limited_per_address_with_retry_after() {
    let state = dev().with_rate_limits(limits((60, 3), (10, 5), (600, 200)));
    for _ in 0..3 {
        let (status, _, _) = send(&state, "GET", "/api/v1/health", "198.51.100.1:4000", &[]).await;
        assert_eq!(status, 200);
    }
    let (status, h, body) = send(&state, "GET", "/api/v1/sign-in", "198.51.100.1:4001", &[]).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(body["error"]["code"], "rate_limited");
    assert_eq!(h["retry-after"], "1");
    assert_eq!(
        h["x-content-type-options"], "nosniff",
        "refusals carry the headers too"
    );
    // A bearer header does not make a public route private.
    let (status, _, _) = send(
        &state,
        "GET",
        "/api/v1/health",
        "198.51.100.1:4002",
        &[("authorization", "Bearer made-up")],
    )
    .await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    // Another address is not affected; a forwarded-for header from an untrusted peer is ignored.
    let (status, _, _) = send(&state, "GET", "/api/v1/health", "198.51.100.2:4000", &[]).await;
    assert_eq!(status, 200);
    let (status, _, _) = send(
        &state,
        "GET",
        "/api/v1/health",
        "198.51.100.1:4003",
        &[("x-forwarded-for", "203.0.113.50")],
    )
    .await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    // In development mode (no sign-in), protected routes are not counted as public.
    for _ in 0..10 {
        let (status, _, _) = send(&state, "GET", "/api/v1/whoami", "198.51.100.1:4004", &[]).await;
        assert_eq!(status, 200);
    }
}

#[tokio::test]
async fn behind_a_trusted_proxy_each_forwarded_client_has_its_own_bucket() {
    let mut cfg = limits((60, 2), (10, 5), (600, 200));
    cfg.trusted_proxies = vec![rate_limit::Cidr::parse("10.0.0.0/24").expect("cidr")];
    let state = dev().with_rate_limits(cfg);
    let via_proxy = |client: &'static str| [("x-forwarded-for", client)];
    for _ in 0..2 {
        let (s, _, _) = send(
            &state,
            "GET",
            "/api/v1/health",
            "10.0.0.2:4000",
            &via_proxy("203.0.113.1"),
        )
        .await;
        assert_eq!(s, 200);
    }
    let (s, _, _) = send(
        &state,
        "GET",
        "/api/v1/health",
        "10.0.0.2:4000",
        &via_proxy("203.0.113.1"),
    )
    .await;
    assert_eq!(s, StatusCode::TOO_MANY_REQUESTS);
    let (s, _, _) = send(
        &state,
        "GET",
        "/api/v1/health",
        "10.0.0.2:4000",
        &via_proxy("203.0.113.2"),
    )
    .await;
    assert_eq!(s, 200, "another client behind the same proxy");
}

/// The installation the guides describe: NGINX on the same host, nothing set. Without this, one
/// visitor's failed sign-ins and one stale page counted against everybody.
#[tokio::test]
async fn a_web_server_on_this_host_is_believed_without_a_setting() {
    let state = dev().with_rate_limits(limits((60, 2), (10, 5), (600, 200)));
    for (peer, client, expected) in [
        ("127.0.0.1:4000", "203.0.113.1", StatusCode::OK),
        ("127.0.0.1:4001", "203.0.113.1", StatusCode::OK),
        (
            "127.0.0.1:4002",
            "203.0.113.1",
            StatusCode::TOO_MANY_REQUESTS,
        ),
        ("127.0.0.1:4003", "203.0.113.2", StatusCode::OK),
        ("[::1]:4000", "203.0.113.2", StatusCode::OK),
        ("[::1]:4001", "203.0.113.2", StatusCode::TOO_MANY_REQUESTS),
    ] {
        let forwarded = [("x-forwarded-for", client)];
        let (s, _, _) = send(&state, "GET", "/api/v1/health", peer, &forwarded).await;
        assert_eq!(s, expected, "{client} through {peer}");
    }
}

/// A page left open, or a script with an expired token, sends the same token again and again.
/// That guesses nothing, so it does not shut out the others at its address.
#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn the_same_dead_token_again_is_not_another_guess(pool: Pool) {
    let state = AppState::new(
        Provider::Mock(MockIncus::default()),
        Auth::Tokens(pool.clone()),
    )
    .with_rate_limits(limits((600, 200), (1, 3), (600, 200)));
    let (good, _) = apelora_persistence::create_token(&pool, "ops", "auditor", None)
        .await
        .expect("token");
    let dead = [("authorization", "Bearer apu_ended")];
    for _ in 0..20 {
        let (s, _, _) = send(&state, "GET", "/api/v1/whoami", "203.0.113.7:1", &dead).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
    }
    let bearer = format!("Bearer {good}");
    let good = [("authorization", bearer.as_str())];
    let (s, _, _) = send(&state, "GET", "/api/v1/whoami", "203.0.113.7:2", &good).await;
    assert_eq!(s, StatusCode::OK, "somebody else at the same address");
}

#[tokio::test]
async fn image_lookups_are_limited_per_caller_though_they_only_read() {
    let state = dev().with_rate_limits(limits((600, 200), (10, 5), (0, 0)));
    // Refused for their registry, so nothing is asked outside.
    let ask = "/api/v1/images/lookup?server=https%3A%2F%2Fregistry.example&alias=a%2Fb";
    for _ in 0..10 {
        let (s, _, _) = send(&state, "GET", ask, "192.0.2.9:1", &[]).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
    }
    let (s, h, _) = send(&state, "GET", ask, "192.0.2.10:1", &[]).await;
    assert_eq!(s, StatusCode::TOO_MANY_REQUESTS);
    assert!(h.contains_key("retry-after"));
    // Setting an account signs in at a registry, so it counts as one more lookup.
    let set = format!(
        "/api/v1/identity/organizations/{}/registry-accounts",
        uuid::Uuid::nil()
    );
    let (s, _, _) = send(&state, "PUT", &set, "192.0.2.10:1", &[]).await;
    assert_eq!(s, StatusCode::TOO_MANY_REQUESTS);
    let (s, _, _) = send(&state, "GET", &set, "192.0.2.10:1", &[]).await;
    assert_ne!(s, StatusCode::TOO_MANY_REQUESTS, "the list asks nobody");
}

#[tokio::test]
async fn writes_are_limited_per_caller_and_reads_are_not() {
    let state = dev().with_rate_limits(limits((600, 200), (10, 5), (60, 2)));
    for _ in 0..2 {
        let (s, _, _) = send(
            &state,
            "POST",
            "/api/v1/instances",
            "192.0.2.9:1",
            &[("content-type", "application/json")],
        )
        .await;
        assert_ne!(s, StatusCode::TOO_MANY_REQUESTS);
    }
    let (s, h, body) = send(
        &state,
        "POST",
        "/api/v1/instances",
        "192.0.2.10:1",
        &[("content-type", "application/json")],
    )
    .await;
    assert_eq!(
        s,
        StatusCode::TOO_MANY_REQUESTS,
        "the same caller from another address"
    );
    assert_eq!(body["error"]["code"], "rate_limited");
    assert!(h.contains_key("retry-after"));
    for _ in 0..5 {
        let (s, _, _) = send(&state, "GET", "/api/v1/instances", "192.0.2.9:1", &[]).await;
        assert_eq!(s, 200);
    }
}

#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn refused_credentials_lock_out_further_guesses_from_that_address(pool: Pool) {
    let state = AppState::new(
        Provider::Mock(MockIncus::default()),
        Auth::Tokens(pool.clone()),
    )
    .with_rate_limits(limits((600, 200), (10, 3), (600, 200)));
    let (good, _) = apelora_persistence::create_token(&pool, "ops", "auditor", None)
        .await
        .expect("token");
    let guess = [("authorization", "Bearer apl_0000")];
    for other in ["Bearer apl_0001", "Bearer apl_0002", "Bearer apl_0000"] {
        let guess = [("authorization", other)];
        let (s, _, _) = send(&state, "GET", "/api/v1/whoami", "203.0.113.7:1", &guess).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
    }
    let (s, h, _) = send(&state, "GET", "/api/v1/whoami", "203.0.113.7:2", &guess).await;
    assert_eq!(s, StatusCode::TOO_MANY_REQUESTS);
    assert!(h.contains_key("retry-after"));
    // The lock-out is per address: a valid token elsewhere works, and successes cost nothing.
    let bearer = format!("Bearer {good}");
    for _ in 0..5 {
        let (s, _, _) = send(
            &state,
            "GET",
            "/api/v1/whoami",
            "203.0.113.8:1",
            &[("authorization", &bearer)],
        )
        .await;
        assert_eq!(s, 200);
    }
    // Requests without any token are counted as public when sign-in is required.
    let state = AppState::new(Provider::Mock(MockIncus::default()), Auth::Tokens(pool))
        .with_rate_limits(limits((60, 2), (10, 3), (600, 200)));
    for _ in 0..2 {
        let (s, _, _) = send(&state, "GET", "/api/v1/instances", "203.0.113.9:1", &[]).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
    }
    let (s, _, _) = send(&state, "GET", "/api/v1/instances", "203.0.113.9:1", &[]).await;
    assert_eq!(s, StatusCode::TOO_MANY_REQUESTS);
}

/// A route that needs no sign-in must be counted by the public limit. Fails when a new public
/// route is added without listing it in `rate_limit::PUBLIC_PATHS`.
#[test]
fn every_route_without_authentication_is_rate_limited_as_public() {
    let doc: Value = serde_json::from_str(&openapi_json()).expect("openapi");
    let mut public = 0;
    for (path, item) in doc["paths"].as_object().expect("paths") {
        for (method, op) in item.as_object().expect("item") {
            if op["security"] == json!([{}]) {
                public += 1;
                assert!(
                    rate_limit::is_public_path(path),
                    "{} {path} needs no authentication but is not in rate_limit::PUBLIC_PATHS",
                    method.to_uppercase()
                );
            }
        }
    }
    assert!(public >= 2, "{public}");
}

/// A path or query value the handler cannot read answers 400 with the JSON error body and
/// `invalid_request`, like every other refusal; the message names the parameter, never its value.
/// Through `router`, so `error_codes::honest` also holds each answer to the operation's document.
#[tokio::test]
async fn malformed_path_and_query_values_answer_the_json_error_body() {
    let state = dev();
    for (method, path, parameter, value) in [
        ("GET", "/api/v1/jobs/not-a-uuid-a1b2c3", "`id`", "a1b2c3"),
        (
            "POST",
            "/api/v1/jobs/not-a-uuid-a1b2c3/retry",
            "`id`",
            "a1b2c3",
        ),
        (
            "GET",
            "/api/v1/jobs?limit=abc123xyz",
            "`limit`",
            "abc123xyz",
        ),
        (
            "GET",
            "/api/v1/applications/%FF%FEbad/status",
            "`name`",
            "bad",
        ),
        (
            "GET",
            "/api/v1/applications?includeArchived=maybe-not-xyz",
            "`includeArchived`",
            "maybe-not-xyz",
        ),
        ("DELETE", "/api/v1/sectors/west", "`confirm`", "west"),
    ] {
        let (status, headers, body) = send(&state, method, path, "127.0.0.1:5000", &[]).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{method} {path}: {body}");
        assert_eq!(
            headers["content-type"], "application/json",
            "{method} {path}"
        );
        assert_eq!(body["error"]["code"], "invalid_request", "{method} {path}");
        let message = body["error"]["message"].as_str().expect("message");
        assert!(message.contains(parameter), "{method} {path}: {message}");
        assert!(
            !message.contains(value),
            "{method} {path} echoes: {message}"
        );
        assert!(message.len() < 120, "{method} {path}: {message}");
    }
}

/// Guessing tokens through several processes gets no further than through one: each learns what
/// the others refused when it refuses a guess itself.
#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn refused_credentials_count_over_all_processes(pool: apelora_persistence::Pool) {
    let process = || {
        AppState::new(
            Provider::Mock(MockIncus::default()),
            Auth::Tokens(pool.clone()),
        )
        .with_rate_limits(limits((600, 200), (1, 4), (600, 200)))
    };
    let processes = [process(), process(), process()];
    let guess = async |n: usize, from: &str| {
        let guessed = format!("Bearer apl_guess{n}");
        let token = [("authorization", guessed.as_str())];
        let state = &processes[n % 3];
        send(state, "GET", "/api/v1/instances", from, &token)
            .await
            .0
    };
    let mut refused = 0;
    for n in 0..30 {
        if guess(n, "192.0.2.9:1").await == StatusCode::UNAUTHORIZED {
            refused += 1;
        }
    }
    // The four, and at most one more in each of the other processes.
    assert!(
        (4..=6).contains(&refused),
        "{refused} guesses were looked at"
    );
    assert_eq!(guess(0, "192.0.2.10:1").await, StatusCode::UNAUTHORIZED);
}
