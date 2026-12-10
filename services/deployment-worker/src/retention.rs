// SPDX-License-Identifier: AGPL-3.0-only
//! Job retention: finished jobs (succeeded, failed or cancelled) and their attempts are deleted
//! once older than `APELORA_JOB_RETENTION_DAYS` (default 90; 0 keeps them for ever), so the
//! database and its backups do not grow without bound. Queued and running jobs are never
//! deleted; audit rows are separate and are not touched.
//!
//! Only one worker deletes at a time: the holder of the `job-retention` leader lease. Each pass
//! deletes in batches of [`BATCH`] jobs, oldest first, each batch in its own transaction fenced
//! by the lease, and stops after [`MAX_BATCHES`] so a large backlog is worked off over several
//! passes instead of in one long one.

use std::time::Duration;

use apelora_persistence::{Leadership, Pool, StoreError, begin_fenced};
use tokio::sync::watch;

use crate::supervisor::{AbortOnDrop, LEADER_LEASE_SECS, LEADER_RENEW_EVERY, LeaderLease};

/// The leader lease the deletion runs under.
pub const LEADER_LEASE: &str = "job-retention";
/// The setting, in days.
pub const SETTING: &str = "APELORA_JOB_RETENTION_DAYS";
/// Kept this many days unless the setting says otherwise.
pub const DEFAULT_DAYS: u32 = 90;
/// Jobs deleted per transaction.
pub const BATCH: i64 = 500;
/// Batches per pass.
pub const MAX_BATCHES: u32 = 20;
/// Time between passes.
pub const EVERY: Duration = Duration::from_secs(600);

/// How many days finished jobs are kept: `None` when the setting is 0 (keep them for ever).
/// Refused when it is not a whole number of days up to 36500.
pub fn days_from_env(get: impl Fn(&str) -> Option<String>) -> Result<Option<u32>, String> {
    let Some(raw) = get(SETTING)
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
    else {
        return Ok(Some(DEFAULT_DAYS));
    };
    match raw.parse::<u32>() {
        Ok(0) => Ok(None),
        Ok(days) if days <= 36_500 => Ok(Some(days)),
        _ => Err(format!(
            "{SETTING}={raw:?}: use a whole number of days from 0 (keep for ever) to 36500"
        )),
    }
}

/// One pass: deletes finished jobs older than `days`, in batches, each fenced by `lease`
/// (`None` in tests). Returns how many were deleted. A worker that lost the lease gets
/// `StoreError::Conflict` and deletes nothing more.
pub async fn prune_once(
    pool: &Pool,
    days: u32,
    lease: Option<&Leadership>,
) -> Result<u64, StoreError> {
    let mut deleted = 0;
    for _ in 0..MAX_BATCHES {
        let mut tx = begin_fenced(pool, lease).await?;
        let n = apelora_persistence::jobs::delete_finished(&mut tx, days, BATCH).await?;
        tx.commit().await?;
        deleted += n;
        if n < BATCH as u64 {
            break;
        }
    }
    Ok(deleted)
}

/// Deletes old finished jobs every `every` while this worker (`holder`) holds the
/// `job-retention` lease, until the task is dropped. The lease is renewed on its own task.
pub async fn prune(pool: Pool, days: u32, every: Duration, holder: String) {
    let mut lease = LeaderLease::new(LEADER_LEASE, &holder, LEADER_LEASE_SECS);
    let (tx, rx) = watch::channel(lease.tick(&pool).await);
    let renewals = tokio::spawn({
        let pool = pool.clone();
        async move {
            loop {
                tokio::time::sleep(LEADER_RENEW_EVERY).await;
                tx.send_replace(lease.tick(&pool).await);
            }
        }
    });
    let _renewals = AbortOnDrop(renewals);
    tracing::info!(days, every_secs = every.as_secs(), "job retention started");
    let failing = apelora_telemetry::Episode::new();
    loop {
        let current = rx.borrow().clone();
        if let Some(l) = current {
            match prune_once(&pool, days, Some(&l)).await {
                Ok(deleted) => {
                    if failing.ends() {
                        tracing::info!("job retention: deleting again");
                    }
                    if deleted > 0 {
                        tracing::info!(deleted, days, "job retention: old finished jobs deleted");
                    }
                }
                Err(StoreError::Conflict(msg)) => {
                    tracing::warn!(error = %msg, "job retention: pass stopped: the retention lease is no longer held")
                }
                Err(e) => {
                    if failing.begins() {
                        tracing::warn!(error = %e, "job retention: pass failed; trying again next pass");
                    } else {
                        tracing::debug!(error = %e, "job retention: pass failed again");
                    }
                }
            }
        }
        tokio::time::sleep(every).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use apelora_persistence::{acquire_leadership, claim_job, enqueue_job, get_job};
    use serde_json::json;

    #[test]
    fn the_setting_defaults_to_90_days_and_0_keeps_jobs_for_ever() {
        let with = |v: Option<&str>| {
            let v = v.map(str::to_owned);
            days_from_env(move |k| (k == SETTING).then(|| v.clone()).flatten())
        };
        assert_eq!(with(None), Ok(Some(90)));
        assert_eq!(with(Some(" ")), Ok(Some(90)));
        assert_eq!(with(Some("30")), Ok(Some(30)));
        assert_eq!(with(Some("0")), Ok(None));
        for bad in ["-1", "1.5", "ninety", "36501"] {
            let e = with(Some(bad)).expect_err(bad);
            assert!(e.contains(SETTING), "{e}");
        }
    }

    async fn job(pool: &Pool, status: &str, age_days: i32) -> uuid::Uuid {
        let id = enqueue_job(pool, "noop", None, &json!({}), None)
            .await
            .expect("enqueue")
            .id();
        sqlx::query(
            "UPDATE jobs SET status = $2, updated_at = now() - make_interval(days => $3),
                    created_at = now() - make_interval(days => $3)
             WHERE id = $1",
        )
        .bind(id)
        .bind(status)
        .bind(age_days)
        .execute(pool)
        .await
        .expect("age");
        id
    }

    async fn exists(pool: &Pool, id: uuid::Uuid) -> bool {
        get_job(pool, id).await.is_ok()
    }

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn old_finished_jobs_and_their_attempts_are_deleted_and_nothing_else(pool: Pool) {
        // An old job that ran: it has an attempt row.
        let ran = enqueue_job(&pool, "noop", None, &json!({}), None)
            .await
            .expect("enqueue")
            .id();
        let claimed = claim_job(&pool, "w", 30)
            .await
            .expect("claim")
            .expect("job");
        apelora_persistence::complete_job(
            &pool,
            &claimed,
            "w",
            &apelora_persistence::Outcome::Succeeded,
        )
        .await
        .expect("complete");
        sqlx::query("UPDATE jobs SET updated_at = now() - interval '100 days' WHERE id = $1")
            .bind(ran)
            .execute(&pool)
            .await
            .expect("age");
        let old_failed = job(&pool, "failed", 100).await;
        let old_cancelled = job(&pool, "cancelled", 100).await;
        let recent = job(&pool, "succeeded", 10).await;
        let old_pending = job(&pool, "pending", 100).await;
        let old_running = job(&pool, "running", 100).await;
        // A retry of the old failed job, still queued: kept, only its link goes.
        let retry = enqueue_job(&pool, "noop", None, &json!({}), None)
            .await
            .expect("enqueue")
            .id();
        sqlx::query("UPDATE jobs SET retry_of = $2 WHERE id = $1")
            .bind(retry)
            .bind(old_failed)
            .execute(&pool)
            .await
            .expect("link");
        let audit_rows = || async {
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM audit_events")
                .fetch_one(&pool)
                .await
                .expect("audit")
        };
        apelora_persistence::audit(
            &pool,
            "user:test",
            "instance.stop.requested",
            "apelora/web",
            &json!({ "jobId": old_failed }),
        )
        .await
        .expect("audit row");
        let audited = audit_rows().await;

        assert_eq!(prune_once(&pool, 90, None).await.expect("prune"), 3);
        for gone in [ran, old_failed, old_cancelled] {
            assert!(!exists(&pool, gone).await, "{gone} deleted");
        }
        for kept in [recent, old_pending, old_running, retry] {
            assert!(exists(&pool, kept).await, "{kept} kept");
        }
        let attempts: i64 =
            sqlx::query_scalar("SELECT count(*) FROM job_attempts WHERE job_id = $1")
                .bind(ran)
                .fetch_one(&pool)
                .await
                .expect("attempts");
        assert_eq!(attempts, 0, "the attempts went with the job");
        assert_eq!(get_job(&pool, retry).await.expect("retry").retry_of, None);
        assert_eq!(audit_rows().await, audited, "the audit trail is untouched");
        assert_eq!(prune_once(&pool, 90, None).await.expect("again"), 0);
    }

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_large_backlog_is_deleted_in_batches_over_several_passes(pool: Pool) {
        let total = BATCH * i64::from(MAX_BATCHES) + 7;
        sqlx::query(
            "INSERT INTO jobs (id, kind, status, updated_at)
             SELECT gen_random_uuid(), 'noop', 'succeeded', now() - interval '200 days'
             FROM generate_series(1, $1)",
        )
        .bind(total)
        .execute(&pool)
        .await
        .expect("backlog");
        let first = prune_once(&pool, 90, None).await.expect("first pass");
        assert_eq!(
            first,
            (BATCH * i64::from(MAX_BATCHES)) as u64,
            "one pass is bounded"
        );
        assert_eq!(prune_once(&pool, 90, None).await.expect("second"), 7);
    }

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_worker_that_lost_the_lease_deletes_nothing(pool: Pool) {
        let old = job(&pool, "succeeded", 100).await;
        let held = acquire_leadership(&pool, LEADER_LEASE, "worker-a", 60.0)
            .await
            .expect("acquire")
            .expect("free");
        let stale = Leadership {
            generation: held.generation - 1,
            ..held.clone()
        };
        assert!(matches!(
            prune_once(&pool, 90, Some(&stale)).await,
            Err(StoreError::Conflict(_))
        ));
        assert!(exists(&pool, old).await);
        assert_eq!(prune_once(&pool, 90, Some(&held)).await.expect("leader"), 1);
    }
}
