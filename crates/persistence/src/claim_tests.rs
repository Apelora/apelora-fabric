// Job priority, claim limits and one job per target (ADR 0026), against a real PostgreSQL.

use serde_json::{Value, json};

use super::*;

async fn queue(pool: &PgPool, kind: &str, payload: Value) -> Uuid {
    enqueue_job(pool, kind, None, &payload, None)
        .await
        .expect("enqueue")
        .id()
}

async fn queue_with(pool: &PgPool, kind: &str, payload: Value, priority: Priority) -> Uuid {
    let mut conn = pool.acquire().await.expect("conn");
    let origin = JobOrigin {
        priority: Some(priority),
        ..JobOrigin::default()
    };
    enqueue_job_from(&mut conn, kind, None, &payload, None, &origin)
        .await
        .expect("enqueue")
        .id()
}

/// Puts a job in a registered sector, as the queue does for an application pinned to one.
async fn in_sector(pool: &PgPool, id: Uuid, sector: &str) {
    sqlx::query("UPDATE jobs SET sector = $2 WHERE id = $1")
        .bind(id)
        .bind(sector)
        .execute(pool)
        .await
        .expect("sector");
}

async fn claim(pool: &PgPool, filter: &ClaimFilter) -> Option<ClaimedJob> {
    claim_job_within(pool, "w", 30, filter)
        .await
        .expect("claim")
}

async fn done(pool: &PgPool, job: &ClaimedJob) {
    complete_job(pool, job, "w", &Outcome::Succeeded)
        .await
        .expect("complete");
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn a_recovery_job_is_claimed_before_older_ordinary_work(pool: PgPool) {
    let ordinary = queue(&pool, "noop", json!({})).await;
    sqlx::query(
        "UPDATE jobs SET created_at = now() - interval '5 seconds', run_after = now() - interval '5 seconds' WHERE id = $1",
    )
    .bind(ordinary)
    .execute(&pool)
    .await
    .expect("age");
    let recovery = queue(
        &pool,
        "instance.recover",
        json!({ "project": "p", "name": "a" }),
    )
    .await;

    let first = claim_job(&pool, "w", 30)
        .await
        .expect("claim")
        .expect("job");
    assert_eq!(first.id, recovery);
    assert_eq!(Priority::of_value(first.priority), Priority::Recovery);
    let second = claim_job(&pool, "w", 30)
        .await
        .expect("claim")
        .expect("job");
    assert_eq!(second.id, ordinary);
    assert_eq!(Priority::of_value(second.priority), Priority::Normal);
    assert!(
        second.waited_secs >= 5.0,
        "waited {} s in the queue",
        second.waited_secs
    );
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn the_slot_kept_for_recovery_claims_recovery_work_only(pool: PgPool) {
    queue(&pool, "noop", json!({})).await;
    let restart = queue_with(
        &pool,
        "instance.restart",
        json!({ "project": "p", "name": "a" }),
        Priority::Recovery,
    )
    .await;
    let recovery_only = ClaimFilter {
        recovery_only: true,
        ..ClaimFilter::default()
    };
    assert_eq!(
        claim(&pool, &recovery_only).await.map(|j| j.id),
        Some(restart)
    );
    assert_eq!(claim(&pool, &recovery_only).await, None);
    let rest = claim(&pool, &ClaimFilter::default()).await.expect("job");
    assert_eq!(rest.kind, "noop");
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn kinds_and_sectors_at_their_limit_are_skipped_but_recovery_is_not(pool: PgPool) {
    let backup = queue(&pool, "volume.backup", json!({})).await;
    let away = queue(&pool, "noop", json!({ "n": 1 })).await;
    in_sector(&pool, away, "b").await;
    let recover_away = queue(
        &pool,
        "instance.recover",
        json!({ "project": "p", "name": "a" }),
    )
    .await;
    in_sector(&pool, recover_away, "b").await;
    let home = queue(&pool, "noop", json!({ "n": 2 })).await;

    let full = ClaimFilter {
        skip_kinds: vec!["volume.backup".into()],
        skip_sectors: vec!["b".into()],
        ..ClaimFilter::default()
    };
    assert_eq!(claim(&pool, &full).await.map(|j| j.id), Some(recover_away));
    // The home sector is not one of the limited ones.
    assert_eq!(claim(&pool, &full).await.map(|j| j.id), Some(home));
    assert_eq!(claim(&pool, &full).await, None);
    let mut rest: Vec<Uuid> = Vec::new();
    while let Some(j) = claim(&pool, &ClaimFilter::default()).await {
        rest.push(j.id);
    }
    rest.sort();
    let mut expected = vec![backup, away];
    expected.sort();
    assert_eq!(rest, expected);
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn one_job_at_a_time_works_on_an_instance(pool: PgPool) {
    let stop_a = queue(
        &pool,
        "instance.stop",
        json!({ "project": "p", "name": "a" }),
    )
    .await;
    let start_a = queue(
        &pool,
        "instance.start",
        json!({ "project": "p", "name": "a" }),
    )
    .await;
    let stop_b = queue(
        &pool,
        "instance.stop",
        json!({ "project": "p", "name": "b" }),
    )
    .await;
    let any = ClaimFilter::default();

    let first = claim(&pool, &any).await.expect("job");
    assert_eq!(first.id, stop_a);
    // The start waits for the stop of the same instance; another instance's job does not.
    assert_eq!(claim(&pool, &any).await.map(|j| j.id), Some(stop_b));
    assert_eq!(claim(&pool, &any).await, None);
    done(&pool, &first).await;
    assert_eq!(claim(&pool, &any).await.map(|j| j.id), Some(start_a));
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn one_network_sync_at_a_time_works_on_an_application(pool: PgPool) {
    let app = create_application(&pool, "web").await.expect("app");
    let other = create_application(&pool, "db").await.expect("app");
    let sync = |id: Uuid| {
        let pool = pool.clone();
        async move {
            enqueue_job(&pool, "network.sync", Some(id), &json!({}), None)
                .await
                .expect("enqueue")
                .id()
        }
    };
    let first_id = sync(app.id).await;
    let again = sync(app.id).await;
    let elsewhere = sync(other.id).await;
    let any = ClaimFilter::default();

    let first = claim(&pool, &any).await.expect("job");
    assert_eq!(first.id, first_id);
    assert_eq!(claim(&pool, &any).await.map(|j| j.id), Some(elsewhere));
    assert_eq!(claim(&pool, &any).await, None);
    done(&pool, &first).await;
    assert_eq!(claim(&pool, &any).await.map(|j| j.id), Some(again));
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn a_retry_keeps_the_priority_of_the_job_it_retries(pool: PgPool) {
    let restart = queue_with(
        &pool,
        "instance.restart",
        json!({ "project": "p", "name": "a" }),
        Priority::Recovery,
    )
    .await;
    sqlx::query("UPDATE jobs SET status = 'failed', max_attempts = 1 WHERE id = $1")
        .bind(restart)
        .execute(&pool)
        .await
        .expect("fail");
    let request = jobs::RetryRequest {
        queued_by: "user:test",
        request_id: None,
        idempotency_key: None,
    };
    let jobs::Retry::Queued(retry) = jobs::retry_job(&pool, restart, &request)
        .await
        .expect("retry")
    else {
        panic!("not queued");
    };
    let claimed = claim(&pool, &ClaimFilter::default()).await.expect("job");
    assert_eq!(claimed.id, retry);
    assert_eq!(Priority::of_value(claimed.priority), Priority::Recovery);
}
