// SPDX-License-Identifier: AGPL-3.0-only
use super::*;

const LIMITS: Limits = Limits {
    requests_per_minute: 10,
    open: 2,
};

async fn person(pool: &PgPool, name: &str) -> Uuid {
    crate::identity::upsert_user(
        pool,
        "https://id.example.test",
        name,
        Some(name),
        None,
        None,
    )
    .await
    .expect("user")
    .id
}

fn session(user: Uuid) -> RemoteSession {
    RemoteSession {
        id: Uuid::new_v4(),
        user_id: user,
        person: "bob".into(),
        groups: vec![Uuid::new_v4()],
        mfa: true,
        sign_in: None,
        sign_in_method: None,
        organization_id: Some(Uuid::new_v4()),
        project_id: Some(Uuid::new_v4()),
        application_id: Some(Uuid::new_v4()),
        environment: Some("production".into()),
        pool: None,
        application: "shop".into(),
        incus_project: "apelora".into(),
        instance: "shop-web-01".into(),
        module: "web".into(),
        kind: "terminal".into(),
        program: Some("/bin/sh".into()),
        cols: 80,
        rows: 24,
        origin: Some("https://studio.example.test".into()),
        approval: None,
        started_at: None,
        ends_by: None,
        idle_secs: None,
        last_input_at: None,
    }
}

async fn ask(
    pool: &PgPool,
    hash: u8,
    user: Uuid,
    limits: Limits,
) -> std::result::Result<Uuid, Refusal> {
    let s = session(user);
    issue(pool, &[hash; 32], 60.0, &s, limits)
        .await
        .expect("asked")
        .map(|_| s.id)
}

async fn aged(pool: &PgPool, sql: &str) {
    sqlx::query(sql).execute(pool).await.expect("aged");
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn a_ticket_is_spent_once_and_the_session_is_the_one_asked_for(pool: PgPool) {
    let bob = person(&pool, "bob").await;
    let s = session(bob);
    issue(&pool, &[1; 32], 60.0, &s, LIMITS)
        .await
        .expect("asked")
        .expect("issued");
    let approval = Uuid::new_v4();
    set_approval(&pool, s.id, approval).await.expect("set");
    assert!(
        open(&pool).await.expect("list").is_empty(),
        "a ticket is no session"
    );
    let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
    let (one, two) = tokio::join!(
        spend(&pool, &[1; 32], a, 3600.0, 900),
        spend(&pool, &[1; 32], b, 3600.0, 900)
    );
    let spent: Vec<RemoteSession> = [one, two]
        .into_iter()
        .filter_map(|r| r.expect("asked"))
        .collect();
    assert_eq!(spent.len(), 1, "one of two processes");
    let got = &spent[0];
    let as_asked = RemoteSession {
        approval: Some(approval),
        started_at: got.started_at,
        ends_by: got.ends_by,
        idle_secs: Some(900),
        last_input_at: got.last_input_at,
        ..s.clone()
    };
    assert_eq!(got, &as_asked);
    assert_eq!(got.resource().environment, Some(EnvKind::Production));
    assert_eq!(open(&pool).await.expect("list"), spent);
    // An expired ticket is worth nothing.
    ask(&pool, 2, bob, LIMITS).await.expect("issued");
    aged(
        &pool,
        "UPDATE remote_sessions SET ticket_expires = now() WHERE process IS NULL",
    )
    .await;
    assert_eq!(
        spend(&pool, &[2; 32], a, 1.0, 1).await.expect("asked"),
        None
    );
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn tickets_and_open_sessions_count_until_they_are_over(pool: PgPool) {
    let bob = person(&pool, "bob").await;
    let process = Uuid::new_v4();
    let first = ask(&pool, 1, bob, LIMITS).await.expect("issued");
    spend(&pool, &[1; 32], process, 3600.0, 900)
        .await
        .expect("asked")
        .expect("spent");
    ask(&pool, 2, bob, LIMITS).await.expect("issued");
    assert_eq!(ask(&pool, 3, bob, LIMITS).await, Err(Refusal::Cap));
    let eve = person(&pool, "eve").await;
    assert!(ask(&pool, 4, eve, LIMITS).await.is_ok(), "another person");
    // A ticket that expired no longer counts, nor does a session whose process is gone.
    aged(
        &pool,
        "UPDATE remote_sessions SET ticket_expires = now() WHERE process IS NULL",
    )
    .await;
    ask(&pool, 5, bob, LIMITS).await.expect("room again");
    assert_eq!(ask(&pool, 6, bob, LIMITS).await, Err(Refusal::Cap));
    aged(&pool, "UPDATE remote_sessions SET seen_at = now() - interval '46 seconds' WHERE process IS NOT NULL").await;
    assert!(open(&pool).await.expect("list").is_empty());
    let unseen = opened(&pool, first).await.expect("asked");
    assert_eq!(unseen.map(|s| s.id), Some(first), "it can still be ended");
    ask(&pool, 7, bob, LIMITS).await.expect("room again");
    // It only could not reach the database: it says so, and is there again.
    let typed = OffsetDateTime::now_utc() - time::Duration::seconds(5);
    let other = report(&pool, Uuid::new_v4(), &[(first, typed)]).await;
    assert!(other.expect("asked").is_empty(), "not its session");
    assert!(open(&pool).await.expect("list").is_empty());
    let known = report(&pool, process, &[(first, typed), (Uuid::new_v4(), typed)]).await;
    assert_eq!(known.expect("said"), [first], "the other has no record");
    let back = open(&pool).await.expect("list");
    assert_eq!(back.len(), 1);
    assert!((back[0].last_input_at.expect("typed") - typed).abs() < time::Duration::seconds(1));
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn ten_requests_a_minute_whichever_process_is_asked(pool: PgPool) {
    let limits = Limits {
        open: 100,
        ..LIMITS
    };
    let bob = person(&pool, "bob").await;
    let asked: Vec<_> = twelve_at_once(&pool, bob, limits).await;
    assert_eq!(
        asked.iter().filter(|r| r.is_ok()).count(),
        10,
        "of twelve at once: {asked:?}"
    );
    aged(
        &pool,
        "UPDATE remote_session_requests SET at = now() - interval '59 seconds'",
    )
    .await;
    assert_eq!(
        ask(&pool, 200, bob, limits).await,
        Err(Refusal::Rate {
            retry_after_secs: 2
        })
    );
    aged(
        &pool,
        "UPDATE remote_session_requests SET at = now() - interval '61 seconds'",
    )
    .await;
    assert!(ask(&pool, 200, bob, limits).await.is_ok());
    // A request without a ticket counts too.
    let eve = person(&pool, "eve").await;
    for _ in 0..10 {
        count_request(&pool, eve).await.expect("counted");
    }
    let mut conn = pool.acquire().await.expect("connection");
    assert!(matches!(
        admit(&mut conn, eve, limits).await.expect("asked"),
        Err(Refusal::Rate { .. })
    ));
}

async fn twelve_at_once(
    pool: &PgPool,
    user: Uuid,
    limits: Limits,
) -> Vec<std::result::Result<Uuid, Refusal>> {
    let mut all = tokio::task::JoinSet::new();
    for n in 0..12 {
        let pool = pool.clone();
        all.spawn(async move { ask(&pool, n, user, limits).await });
    }
    all.join_all().await
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn only_the_process_that_serves_a_session_is_asked_to_end_it(pool: PgPool) {
    let bob = person(&pool, "bob").await;
    let id = ask(&pool, 1, bob, LIMITS).await.expect("issued");
    let (process, other) = (Uuid::new_v4(), Uuid::new_v4());
    spend(&pool, &[1; 32], process, 3600.0, 900)
        .await
        .expect("asked")
        .expect("spent");
    assert!(to_stop(&pool, process).await.expect("asked").is_empty());
    ask_to_stop(&pool, id).await.expect("asked");
    assert_eq!(to_stop(&pool, process).await.expect("asked"), vec![id]);
    assert!(to_stop(&pool, other).await.expect("asked").is_empty());
    forget(&pool, id).await.expect("ended");
    assert!(open(&pool).await.expect("list").is_empty());
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn what_is_long_over_is_forgotten_and_lost_sessions_are_named(pool: PgPool) {
    let bob = person(&pool, "bob").await;
    let limits = Limits {
        open: 100,
        ..LIMITS
    };
    let (mut ids, process) = (Vec::new(), Uuid::new_v4());
    for n in 0..4 {
        ids.push(ask(&pool, n, bob, limits).await.expect("issued"));
    }
    for n in 2..4 {
        spend(&pool, &[n; 32], process, 3600.0, 900)
            .await
            .expect("asked")
            .expect("spent");
    }
    // Of the two tickets and of the two sessions, the first is long over and the second just.
    for (column, id, minutes) in [
        ("ticket_expires", ids[0], 11),
        ("ticket_expires", ids[1], 9),
        ("seen_at", ids[2], 11),
        ("seen_at", ids[3], 9),
    ] {
        aged(&pool, &format!("UPDATE remote_sessions SET {column} = now() - interval '{minutes} minutes' WHERE id = '{id}'")).await;
    }
    aged(&pool, "UPDATE remote_session_requests SET at = now() - interval '11 minutes' WHERE ctid = (SELECT min(ctid) FROM remote_session_requests)").await;
    let mut conn = pool.acquire().await.expect("connection");
    let lost = forget_old(&mut conn).await.expect("forgot");
    assert_eq!(lost.iter().map(|s| s.id).collect::<Vec<_>>(), [ids[2]]);
    let mut left: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM remote_sessions")
        .fetch_all(&pool)
        .await
        .expect("left");
    left.sort();
    let mut kept = vec![ids[1], ids[3]];
    kept.sort();
    assert_eq!(left, kept);
    let requests: i64 = sqlx::query_scalar("SELECT count(*) FROM remote_session_requests")
        .fetch_one(&pool)
        .await
        .expect("requests");
    assert_eq!(requests, 3);
}
