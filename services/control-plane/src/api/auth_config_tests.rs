// SPDX-License-Identifier: AGPL-3.0-only
// Several control plane processes on one database: each follows sign-in settings that another one
// saved.

use std::sync::atomic::{AtomicBool, Ordering};

use apelora_persistence::Pool;
use axum::{Router, routing::get};

use super::super::identity_tests::{lab, new_assignment};
use super::super::sessions_auth::LOCAL_ACCOUNTS;
use super::super::sessions_auth_tests::call;
use super::*;

/// Well under [`READ_EVERY`]: what happens within it came from the notification.
const SOON: Duration = Duration::from_secs(10);

async fn until(what: &str, done: impl Fn() -> bool) {
    tokio::time::timeout(SOON, async {
        while !done() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{what}"));
}

async fn save(pool: &Pool, key: &str, value: bool) {
    db::set_setting(pool, key, &json!(value), "user:ada")
        .await
        .expect("saved");
}

/// A provider on this machine that answers after `wait` milliseconds, or not at all.
struct StandIn {
    issuer: String,
    up: Arc<AtomicBool>,
}

async fn stand_in(wait: u64) -> StandIn {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let issuer = format!("http://{}", l.local_addr().expect("address"));
    let doc = json!({ "issuer": issuer, "jwks_uri": format!("{issuer}/keys"),
        "authorization_endpoint": format!("{issuer}/auth"), "token_endpoint": format!("{issuer}/token") });
    let up = Arc::new(AtomicBool::new(true));
    let answers = up.clone();
    let app = Router::new()
        .route(
            "/.well-known/openid-configuration",
            get(move || async move {
                tokio::time::sleep(Duration::from_millis(wait)).await;
                if answers.load(Ordering::Relaxed) {
                    Ok(Json(doc))
                } else {
                    Err(StatusCode::SERVICE_UNAVAILABLE)
                }
            }),
        )
        .route("/keys", get(|| async { Json(json!({ "keys": [] })) }));
    tokio::spawn(async move { axum::serve(l, app).await });
    StandIn { issuer, up }
}

async fn add(pool: &Pool, name: &str, issuer: &str) -> Uuid {
    let input = ProviderInput {
        name: name.into(),
        issuer: issuer.into(),
        audiences: vec!["apelora".into()],
        client_id: None,
        scopes: vec![],
        groups_claim: None,
        username_claim: None,
        mfa_amr: None,
        mfa_acr: vec![],
        authorized_parties: vec![],
        enabled: true,
    };
    db::save_provider(pool, None, &validate(&input).expect("valid"), "user:ada")
        .await
        .expect("provider")
}

/// A control plane process on `pool` whose environment names no provider.
fn process(pool: &Pool) -> AppState {
    AppState::new(
        apelora_incus_adapter::Provider::Mock(apelora_incus_adapter::MockIncus::default()),
        super::super::Auth::Tokens(pool.clone()),
    )
}

/// A super admin's session that no provider, local account or API token is behind.
async fn root(pool: &Pool) -> String {
    let user = apelora_persistence::identity::upsert_user(
        pool,
        "directory:lab",
        "root",
        Some("root"),
        None,
        None,
    )
    .await
    .expect("user");
    apelora_persistence::identity::insert_assignment(
        pool,
        &new_assignment(
            user.id,
            apelora_auth::Builtin::PlatformSuperAdmin,
            apelora_auth::Scope::Platform,
        ),
    )
    .await
    .expect("role");
    apelora_persistence::user_sessions::create_session(
        pool,
        user.id,
        "directory",
        Default::default(),
        3600,
    )
    .await
    .expect("session")
    .0
}

#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn a_change_saved_by_one_process_holds_in_the_others_at_once(pool: Pool) {
    let other = lab(pool.clone()).state;
    let following = tokio::spawn(keep_current(other.clone()));
    save(&pool, LOCAL_ACCOUNTS, true).await;
    until("local accounts on", || other.runtime().local_accounts).await;
    save(&pool, API_TOKENS, false).await;
    until("API tokens off", || {
        other.runtime().api_tokens == Some(false)
    })
    .await;
    // The connection that listens is lost: the next change still arrives soon.
    let ended: i64 = sqlx::query_scalar(
        "SELECT count(pg_terminate_backend(pid)) FROM pg_stat_activity
         WHERE datname = current_database() AND query LIKE 'LISTEN%'",
    )
    .fetch_one(&pool)
    .await
    .expect("terminate");
    assert_eq!(ended, 1);
    save(&pool, LOCAL_ACCOUNTS, false).await;
    until("local accounts off", || !other.runtime().local_accounts).await;
    following.abort();
}

#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn a_slow_provider_holds_up_neither_what_is_turned_off_nor_the_next_change(pool: Pool) {
    let slow = stand_in(4000).await;
    add(&pool, "Slow", &slow.issuer).await;
    let state = process(&pool);
    let following = tokio::spawn(keep_current(state.clone()));
    until("read", || state.runtime().providers.len() == 1).await;
    let started = Instant::now();
    save(&pool, API_TOKENS, false).await;
    until("API tokens off", || !state.api_tokens_accepted()).await;
    assert!(started.elapsed() < Duration::from_secs(2));
    assert!(
        state.runtime().providers[0].asked.is_none(),
        "still being asked"
    );
    until("answered", || state.runtime().providers[0].answers()).await;
    following.abort();
}

#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn other_settings_keep_a_providers_keys_and_turning_it_off_drops_them(pool: Pool) {
    let idp = stand_in(0).await;
    let id = add(&pool, "Office", &idp.issuer).await;
    let state = process(&pool);
    reload(&state).await.expect("read");
    assert!(state.runtime().providers[0].answers());
    // From here on it answers nobody: what still works needed no answer.
    idp.up.store(false, Ordering::Relaxed);
    sqlx::query("UPDATE identity_providers SET audiences = '{other}', updated_at = now()")
        .execute(&pool)
        .await
        .expect("changed");
    read_saved(&state).await.expect("read");
    let now = state.runtime();
    let v = now.providers[0].verifier.as_ref().expect("its keys");
    assert_eq!(v.config().audiences, vec!["other".to_owned()]);

    // Asked and silent: its tokens are still checked, but it is no way in to count on.
    ask(&state, now.providers[0].record.clone()).await;
    let now = state.runtime();
    assert!(now.providers[0].verifier.is_some() && !now.providers[0].answers());
    assert!(!state.providers_answer(None));

    sqlx::query("UPDATE identity_providers SET enabled = false, updated_at = now() WHERE id = $1")
        .bind(id)
        .execute(&pool)
        .await
        .expect("off");
    read_saved(&state).await.expect("read");
    assert!(state.runtime().providers[0].verifier.is_none());
}

/// One process has not heard yet what another one saved, or believes a provider that went away.
#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn the_last_way_in_stays_whatever_a_process_remembers(pool: Pool) {
    let (office, gone) = (stand_in(0).await, stand_in(0).await);
    let id = add(&pool, "Office", &office.issuer).await;
    let state = process(&pool);
    reload(&state).await.expect("read");
    let root = root(&pool).await;
    // Another process turned API tokens off.
    save(&pool, API_TOKENS, false).await;
    assert!(state.api_tokens_accepted(), "not heard yet");
    let path = format!("/api/v1/identity/sign-in/providers/{id}?confirm=Office");
    let remove = async || {
        let (status, body, _) = call(&state, "DELETE", &path, Some(&root), None).await;
        (status, body["error"]["code"].as_str().map(str::to_owned))
    };
    let locked_out = (StatusCode::CONFLICT, Some("would_lock_out".to_owned()));
    assert_eq!(remove().await, locked_out);

    // A second provider that answered once and has gone since does not count.
    add(&pool, "Gone", &gone.issuer).await;
    reload(&state).await.expect("read");
    assert!(
        state
            .runtime()
            .providers
            .iter()
            .all(RuntimeProvider::answers)
    );
    gone.up.store(false, Ordering::Relaxed);
    assert_eq!(remove().await, locked_out);
    gone.up.store(true, Ordering::Relaxed);
    assert_eq!(remove().await, (StatusCode::NO_CONTENT, None));
}

/// Two processes each take one of the two ways in away: the second finds what the first did.
#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn two_processes_do_not_each_take_one_of_the_last_two_ways_in(pool: Pool) {
    let idp = stand_in(0).await;
    let id = add(&pool, "Office", &idp.issuer).await;
    let root = root(&pool).await;
    let (a, b) = (process(&pool), process(&pool));
    for p in [&a, &b] {
        reload(p).await.expect("read");
    }
    let path = format!("/api/v1/identity/sign-in/providers/{id}?confirm=Office");
    let ((tokens, _, _), (provider, _, _)) = tokio::join!(
        call(
            &a,
            "PUT",
            "/api/v1/identity/sign-in/api-tokens",
            Some(&root),
            Some(json!({ "enabled": false })),
        ),
        call(&b, "DELETE", &path, Some(&root), None),
    );
    let done = [tokens, provider].iter().filter(|s| s.is_success()).count();
    assert_eq!(done, 1, "tokens: {tokens}, provider: {provider}");
    assert!([tokens, provider].contains(&StatusCode::CONFLICT));
}
