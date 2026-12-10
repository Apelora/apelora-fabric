// What the control plane logs, read the way a log store sees it (`apelora_telemetry::capture`):
// one line per refusal or failure, refusals anyone can repeat logged at warn once per client,
// failure usernames only at debug, and the caller on the request span.

use apelora_telemetry::capture::capture;
use serde_json::{Value, json};

use super::sessions_auth_tests::{call, create, set_up, setup_lab};
use super::*;

fn level(l: &Value) -> &str {
    l["level"].as_str().unwrap_or("")
}

fn at_least_info(l: &Value) -> bool {
    matches!(level(l), "INFO" | "WARN" | "ERROR")
}

#[test]
fn the_access_line_level_follows_the_status() {
    use requests::Loudness as L;
    let cases = [
        (StatusCode::OK, L::Debug),
        (StatusCode::NO_CONTENT, L::Debug),
        (StatusCode::UNAUTHORIZED, L::Debug),
        (StatusCode::TOO_MANY_REQUESTS, L::Debug),
        (StatusCode::FORBIDDEN, L::Info),
        (StatusCode::NOT_FOUND, L::Info),
        (StatusCode::CONFLICT, L::Info),
        (StatusCode::BAD_GATEWAY, L::Warn),
        (StatusCode::SERVICE_UNAVAILABLE, L::Warn),
        (StatusCode::INTERNAL_SERVER_ERROR, L::Error),
    ];
    for (status, want) in cases {
        assert_eq!(requests::loudness(status), want, "{status}");
    }
}

#[test]
fn an_error_response_is_not_logged_where_it_is_made() {
    let logs = capture("trace");
    let res = ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "store_error", "hidden")
        .with_detail("relation \"x\" does not exist")
        .into_response();
    assert!(logs.lines().is_empty(), "{:?}", logs.lines());
    // The access line gets the cause from the response.
    let code = res
        .extensions()
        .get::<requests::ErrorCode>()
        .expect("error code");
    assert_eq!(
        code.detail.as_deref(),
        Some("relation \"x\" does not exist")
    );
}

#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn refused_tokens_warn_once_per_client_and_401s_stay_at_debug(pool: Pool) {
    let l = super::identity_tests::lab(pool);
    let logs = capture("debug");
    let bad = format!("apl_{}", "0".repeat(64));
    for _ in 0..3 {
        let (status, _, _) = call(&l.state, "GET", "/api/v1/whoami", Some(&bad), None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }
    let (status, _, _) = call(&l.state, "GET", "/api/v1/whoami", None, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let refused = logs.with_message("credential refused");
    assert_eq!(refused.len(), 3, "{refused:?}");
    assert_eq!(
        refused.iter().filter(|l| level(l) == "WARN").count(),
        1,
        "one warning per client address, then debug: {refused:?}"
    );
    assert!(refused[0]["fields"]["error"].is_string(), "{}", refused[0]);
    // A 401 is reported by the authentication layer; its access line is debug.
    let access = logs.with_message("request refused");
    assert_eq!(access.len(), 4);
    assert!(access.iter().all(|l| level(l) == "DEBUG"), "{access:?}");
    assert!(
        !logs.lines().iter().any(|l| l.to_string().contains(&bad)),
        "a token in the log"
    );
}

#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn a_refused_password_warns_once_and_names_the_username_only_at_debug(pool: Pool) {
    let (l, admin) = setup_lab(pool).await;
    let (_, link) = create(&l.state, &admin, "grace").await;
    assert_eq!(
        set_up(&l.state, &link, "correct horse battery").await.0,
        StatusCode::NO_CONTENT
    );
    let logs = capture("debug");
    for username in ["grace", "nobody-here"] {
        let (status, _, _) = call(
            &l.state,
            "POST",
            "/api/v1/sign-in/password",
            None,
            Some(json!({ "username": username, "password": "not the password" })),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }
    let refused = logs.with_message("sign-in: password refused");
    let warns: Vec<_> = refused.iter().filter(|l| level(l) == "WARN").collect();
    assert_eq!(warns.len(), 1, "{refused:?}");
    assert_eq!(warns[0]["fields"]["failure"], "wrong");
    for l in logs.lines().iter().filter(|l| at_least_info(l)) {
        let text = l.to_string();
        assert!(
            !text.contains("grace") && !text.contains("nobody-here"),
            "a username above debug: {text}"
        );
    }
    assert!(
        refused
            .iter()
            .any(|l| level(l) == "DEBUG" && l["fields"]["username"] == "nobody-here"),
        "{refused:?}"
    );
}

#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn the_request_span_names_the_caller(pool: Pool) {
    let l = super::identity_tests::lab(pool);
    let admin = apelora_persistence::create_token(&l.pool, "admin", "fabric-admin", None)
        .await
        .expect("token")
        .0;
    let logs = capture("debug");
    let (status, _, _) = call(&l.state, "GET", "/api/v1/whoami", Some(&admin), None).await;
    assert_eq!(status, StatusCode::OK);
    let done = logs.with_message("request completed");
    assert_eq!(done.len(), 1, "{:?}", logs.lines());
    assert_eq!(done[0]["span"]["actor"], "token:admin", "{}", done[0]);
    assert_eq!(done[0]["span"]["name"], "request");
}

#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn a_new_database_does_not_warn_about_group_mappings_it_does_not_have(pool: Pool) {
    // No identity provider and no directory: a fresh installation's first start.
    let state = AppState::new(
        Provider::Mock(apelora_incus_adapter::MockIncus::default()),
        Auth::Tokens(pool.clone()),
    );
    let logs = capture("info");
    bind_unsourced_mappings(&state).await.expect("bind");
    let loud: Vec<_> = logs.lines().into_iter().filter(at_least_info).collect();
    assert!(loud.is_empty(), "nothing to say without mappings: {loud:?}");

    // A mapping made before sources were recorded, and no single provider to give it: that warns.
    sqlx::query(
        "UPDATE platform_settings SET value = '\"pending\"'::jsonb WHERE key = 'identity.group_sources_backfill'",
    )
    .execute(&pool)
    .await
    .expect("pending again");
    sqlx::query("INSERT INTO groups (id, name, external_name) VALUES ($1, 'ops', 'ops')")
        .bind(uuid::Uuid::new_v4())
        .execute(&pool)
        .await
        .expect("group");
    bind_unsourced_mappings(&state).await.expect("bind");
    let warned: Vec<_> = logs
        .lines()
        .into_iter()
        .filter(|l| level(l) == "WARN")
        .collect();
    assert_eq!(warned.len(), 1, "{warned:?}");
    assert_eq!(warned[0]["fields"]["without_source"], 1, "{}", warned[0]);
}
