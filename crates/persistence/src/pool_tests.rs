// SPDX-License-Identifier: AGPL-3.0-only
// The services' connection pool (enterprise review A4), against a real PostgreSQL (see tests.rs
// for how to run).

use std::time::Duration;

use super::pool::PoolSettings;
use super::schema::{self, OnConnect};
use super::*;

async fn show_limit(pool: &PgPool) -> String {
    sqlx::query_scalar("SHOW statement_timeout")
        .fetch_one(pool)
        .await
        .expect("show")
}

fn options_of(pool: &PgPool) -> PgConnectOptions {
    pool.connect_options().as_ref().clone()
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn the_services_pool_limits_how_long_a_statement_runs(pool: PgPool) {
    let services = open_with(options_of(&pool), &PoolSettings::DEFAULT)
        .await
        .expect("open");
    assert_eq!(show_limit(&services).await, "30s");
    assert_eq!(services.options().get_max_connections(), 10);

    let short = PoolSettings {
        max_connections: 4,
        statement_timeout: Some(Duration::from_secs(1)),
    };
    let services = open_with(options_of(&pool), &short).await.expect("open");
    assert_eq!(services.options().get_max_connections(), 4);
    let e = sqlx::query("SELECT pg_sleep(3)")
        .execute(&services)
        .await
        .expect_err("cancelled after a second");
    // query_canceled: PostgreSQL cancelled it, and the connection is still good.
    match &e {
        sqlx::Error::Database(d) => assert_eq!(d.code().as_deref(), Some("57014"), "{e}"),
        other => panic!("expected the database to cancel the statement, got {other}"),
    }
    let after: i32 = sqlx::query_scalar("SELECT 1")
        .fetch_one(&services)
        .await
        .expect("the pool still answers");
    assert_eq!(after, 1);
    assert!(!StoreError::from(e).is_unavailable());
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn migrate_opens_its_connections_without_a_statement_limit(pool: PgPool) {
    let owner = open_with(options_of(&pool), &PoolSettings::MIGRATE)
        .await
        .expect("open");
    assert_eq!(show_limit(&owner).await, "0");
    assert_eq!(owner.options().get_max_connections(), 2);
}

/// A service that applies schema changes at start does it without the limit, and the
/// connection it used does not go back to the pool without it. The migrations wait 2 s for
/// their lock (held by another session, as by a `migrate` already running), longer than the
/// pool's 1 s limit.
#[sqlx::test(migrations = false)]
async fn schema_changes_at_start_are_not_limited_and_the_limit_stays_on(pool: PgPool) {
    use sqlx::migrate::Migrate;

    let one = PoolSettings {
        max_connections: 1,
        statement_timeout: Some(Duration::from_secs(1)),
    };
    let services = open_with(options_of(&pool), &one).await.expect("open");
    let mut holder = pool.acquire().await.expect("connection");
    holder.lock().await.expect("hold the migration lock");
    let release = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(2)).await;
        holder.unlock().await.expect("release the lock");
    });
    schema::prepare(&services, OnConnect::Migrate)
        .await
        .expect("migrated at start, after waiting for the lock");
    release.await.expect("released");
    assert!(matches!(
        schema::status(&services).await.expect("status"),
        schema::Status::Current { .. }
    ));
    assert_eq!(show_limit(&services).await, "1s");
}

/// A caller that goes away (a closed browser tab, a stopped job) drops its future wherever it
/// waits. Dropped between BEGIN and its answer, the connection went back with the transaction
/// open: the next caller's changes were answered as saved, and nobody else ever saw them.
#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn a_begin_nobody_waits_for_never_swallows_the_next_callers_changes(pool: PgPool) {
    let one = PoolSettings {
        max_connections: 1,
        statement_timeout: None,
    };
    let services = open_with(options_of(&pool), &one).await.expect("open");
    let mut left_waiting = 0;
    for round in 0..50 {
        let mut c = services.acquire().await.expect("connection");
        {
            let mut begin = std::pin::pin!(sqlx::Connection::begin(&mut *c));
            // Asked once, BEGIN is on its way; then nobody waits for the answer. On a busy
            // computer the answer can be there at once: that round proves nothing and is not counted.
            let waiting = std::future::poll_fn(|cx| {
                std::task::Poll::Ready(begin.as_mut().poll(cx).is_pending())
            })
            .await;
            left_waiting += i32::from(waiting);
        }
        drop(c);
        let name = format!("kept-{round}");
        create_application(&services, &name).await.expect("saved");
        let seen: i64 = sqlx::query_scalar("SELECT count(*) FROM applications WHERE name = $1")
            .bind(&name)
            .fetch_one(&pool)
            .await
            .expect("count");
        assert_eq!(seen, 1, "round {round}: saved for everybody");
        if left_waiting == 5 {
            break;
        }
    }
    assert_eq!(
        left_waiting, 5,
        "BEGIN was left without its answer five times"
    );
    // Only such a connection is closed: ordinary use, a dropped transaction included, keeps it.
    let backend = async || -> i32 {
        sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&services)
            .await
            .expect("pid")
    };
    let first = backend().await;
    drop(services.begin().await.expect("begin"));
    create_application(&services, "after").await.expect("saved");
    assert_eq!(backend().await, first);
}
