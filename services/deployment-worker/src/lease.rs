// SPDX-License-Identifier: AGPL-3.0-only
//! The lease of a job being run (enterprise review A6).
//!
//! A claim gives the worker the job for [`LEASE_SECS`](crate::LEASE_SECS). [`JobLease::keep`]
//! renews it in the background, and the job's provider asks [`JobLease`] again just before each
//! change it sends to Incus ([`apelora_incus_adapter::WriteFence`]): that check renews the lease
//! too, fenced on the claim's owner and generation, so a change is sent only while this worker
//! still holds the job, with a whole lease left. Once the lease is lost, every later change is
//! refused and the job loop stops the job ([`JobLease::wait_lost`]).
//!
//! The lease is lost when a renewal finds another worker holding the job (a newer generation),
//! or when renewals keep failing (the database is unreachable) until the lease would run out.
//! The time left is counted on this worker's monotonic clock from just before the claim or the
//! last renewal, which is never later than the database's own expiry.
//!
//! What remains: Incus takes no fencing token, so a worker frozen for longer than a whole lease
//! between the check and the request (a paused virtual machine) could still send it late.

use std::sync::Arc;
use std::time::{Duration, Instant};

use apelora_persistence::{ClaimedJob, Pool, StoreError, renew_lease};
use tokio::sync::watch;

/// How a job's lease is kept.
#[derive(Debug, Clone, Copy)]
pub struct Timing {
    /// Lease length asked for at each renewal, in seconds.
    pub secs: i64,
    /// How often the background task renews it.
    pub renew_every: Duration,
    /// How soon a renewal that failed (not because the job is someone else's) is tried again.
    pub retry_every: Duration,
}

/// The job loop's timing: a 30 s lease renewed every 10 s, a failed renewal tried again every
/// second until the lease would run out.
pub const TIMING: Timing = Timing {
    secs: crate::LEASE_SECS,
    renew_every: Duration::from_secs(crate::LEASE_SECS.unsigned_abs() / 3),
    retry_every: Duration::from_secs(1),
};

/// Why a worker stopped working on a job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lost {
    /// Where it was found (`renew`, `before_change` or `expired`), the stage of
    /// `apelora_worker_lease_lost_total`.
    pub stage: &'static str,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum State {
    /// Held until at least this instant.
    Held(Instant),
    Lost(Lost),
}

/// The lease of one claimed job, shared by the job loop, its renewal task and the job's provider.
pub struct JobLease {
    pool: Pool,
    job: ClaimedJob,
    worker: String,
    timing: Timing,
    state: watch::Sender<State>,
}

impl JobLease {
    /// The lease of `job`, claimed by `worker` with a claim sent at `claimed_at`.
    pub fn new(
        pool: Pool,
        job: ClaimedJob,
        worker: String,
        timing: Timing,
        claimed_at: Instant,
    ) -> Arc<Self> {
        let until = claimed_at + Duration::from_secs(timing.secs.unsigned_abs());
        Arc::new(JobLease {
            pool,
            job,
            worker,
            timing,
            state: watch::Sender::new(State::Held(until)),
        })
    }

    /// Why the lease was lost, once it is.
    pub fn lost(&self) -> Option<Lost> {
        match &*self.state.borrow() {
            State::Held(_) => None,
            State::Lost(l) => Some(l.clone()),
        }
    }

    /// Resolves once the lease is lost.
    pub async fn wait_lost(&self) -> Lost {
        let mut rx = self.state.subscribe();
        let lost = match rx
            .wait_for(|s| matches!(s, State::Lost(_)))
            .await
            .as_deref()
        {
            Ok(State::Lost(l)) => Some(l.clone()),
            _ => None,
        };
        match lost {
            Some(l) => l,
            // The sender lives as long as `self`.
            None => std::future::pending().await,
        }
    }

    fn mark_lost(&self, stage: &'static str, reason: String) {
        self.state.send_if_modified(|s| match s {
            State::Held(_) => {
                *s = State::Lost(Lost { stage, reason });
                true
            }
            State::Lost(_) => false,
        });
    }

    /// Renews the lease once, fenced on the claim's owner and generation. `Ok` means it is held
    /// for a whole lease from just before this call. A newer claim marks the lease lost; any
    /// other error leaves it as it was and is returned.
    async fn renew(&self, stage: &'static str) -> Result<(), String> {
        if let Some(l) = self.lost() {
            return Err(l.reason);
        }
        let before = Instant::now();
        match renew_lease(&self.pool, &self.job, &self.worker, self.timing.secs).await {
            Ok(()) => {
                let until = before + Duration::from_secs(self.timing.secs.unsigned_abs());
                self.state.send_if_modified(|s| match s {
                    State::Held(old) if *old < until => {
                        *old = until;
                        true
                    }
                    _ => false,
                });
                Ok(())
            }
            Err(StoreError::Conflict(_)) => {
                let reason = "another worker holds the job now".to_owned();
                self.mark_lost(stage, reason.clone());
                Err(reason)
            }
            Err(e) => Err(e.to_string()),
        }
    }

    /// When the lease runs out unless it is renewed first; `None` once lost.
    fn held_until(&self) -> Option<Instant> {
        match &*self.state.borrow() {
            State::Held(until) => Some(*until),
            State::Lost(_) => None,
        }
    }

    /// Renews the lease every `renew_every` until it is lost or the task is aborted. A renewal
    /// that fails for another reason than a newer claim is tried again every `retry_every` while
    /// the lease has time left; when it would run out first, the lease is lost (`expired`).
    pub async fn keep(self: Arc<Self>) {
        loop {
            tokio::time::sleep(self.timing.renew_every).await;
            let mut warned = false;
            loop {
                let error = match self.renew("renew").await {
                    Ok(()) => {
                        if warned {
                            tracing::info!("job: the lease is renewed again");
                        }
                        break;
                    }
                    Err(_) if self.lost().is_some() => return,
                    Err(e) => e,
                };
                let Some(until) = self.held_until() else {
                    return;
                };
                if Instant::now() + self.timing.retry_every >= until {
                    self.mark_lost(
                        "expired",
                        format!("the lease could not be renewed before it ran out: {error}"),
                    );
                    return;
                }
                if !warned {
                    tracing::warn!(error = %error, "job: could not renew the lease; trying again until it runs out");
                    warned = true;
                }
                tokio::time::sleep(self.timing.retry_every).await;
            }
        }
    }
}

impl apelora_incus_adapter::WriteFence for JobLease {
    /// Renews the lease just before a change is sent to Incus; refuses the change when that
    /// fails, whatever the reason: a change is sent only on a lease confirmed now.
    fn confirm(
        &self,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), String>> + Send + '_>> {
        Box::pin(async move {
            self.renew("before_change").await.map_err(|reason| {
                format!("this worker could not confirm that it still holds the job ({reason})")
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use apelora_incus_adapter::WriteFence;
    use apelora_persistence::{claim_job, enqueue_job};

    const FAST: Timing = Timing {
        secs: 2,
        renew_every: Duration::from_millis(100),
        retry_every: Duration::from_millis(50),
    };

    async fn claimed(pool: &Pool) -> (ClaimedJob, Instant) {
        enqueue_job(pool, "noop", None, &serde_json::json!({}), None)
            .await
            .expect("enqueue");
        let at = Instant::now();
        let job = claim_job(pool, "w", FAST.secs)
            .await
            .expect("claim")
            .expect("the job");
        (job, at)
    }

    async fn lease_until_in_db(pool: &Pool, job: &ClaimedJob) -> f64 {
        sqlx::query_scalar(
            "SELECT extract(epoch FROM lease_until - now())::float8 FROM jobs WHERE id = $1",
        )
        .bind(job.id)
        .fetch_one(pool)
        .await
        .expect("lease")
    }

    /// The background renewal moves the lease's end forward, and the lease stays held.
    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_kept_lease_is_renewed_in_the_background(pool: Pool) {
        let (job, at) = claimed(&pool).await;
        let end = || async {
            sqlx::query_scalar::<_, f64>(
                "SELECT extract(epoch FROM lease_until)::float8 FROM jobs WHERE id = $1",
            )
            .bind(job.id)
            .fetch_one(&pool)
            .await
            .expect("lease")
        };
        let claimed_end = end().await;
        let lease = JobLease::new(pool.clone(), job.clone(), "w".into(), FAST, at);
        let keeper = tokio::spawn(lease.clone().keep());
        let mut renewed = false;
        for _ in 0..300 {
            if end().await > claimed_end {
                renewed = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(renewed, "the lease's end moved forward");
        assert_eq!(lease.lost(), None);
        keeper.abort();
    }

    /// A check before a change renews the lease, and fails once another worker holds the job;
    /// the lease is then lost for good and later checks fail without asking the database.
    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_check_before_a_change_renews_the_lease_and_finds_a_takeover(pool: Pool) {
        let (job, at) = claimed(&pool).await;
        let lease = JobLease::new(pool.clone(), job.clone(), "w".into(), TIMING, at);
        assert_eq!(lease.confirm().await, Ok(()));
        assert!(
            lease_until_in_db(&pool, &job).await > 20.0,
            "renewed for a whole lease (30 s), not the claim's 2 s"
        );
        sqlx::query(
            "UPDATE jobs SET lease_owner = 'w-new', generation = generation + 1 WHERE id = $1",
        )
        .bind(job.id)
        .execute(&pool)
        .await
        .expect("take over");
        let refused = lease.confirm().await.expect_err("refused");
        assert!(
            refused.contains("another worker holds the job now"),
            "{refused}"
        );
        assert_eq!(
            lease.lost().map(|l| l.stage),
            Some("before_change"),
            "found by the check"
        );
        assert!(lease.confirm().await.is_err());
        let lost = tokio::time::timeout(Duration::from_secs(5), lease.wait_lost())
            .await
            .expect("resolves");
        assert_eq!(lost.stage, "before_change");
    }

    /// When the database cannot be reached the lease is kept trying until it would run out,
    /// then lost (`expired`), before another worker could claim the job.
    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_lease_that_cannot_be_renewed_is_lost_before_it_runs_out(pool: Pool) {
        let (job, at) = claimed(&pool).await;
        // Its own pool, closed: every renewal fails without a newer claim to blame.
        let gone = Pool::connect_with((*pool.connect_options()).clone())
            .await
            .expect("pool");
        gone.close().await;
        let lease = JobLease::new(gone, job.clone(), "w".into(), FAST, at);
        let keeper = tokio::spawn(lease.clone().keep());
        let lost = tokio::time::timeout(Duration::from_secs(30), lease.wait_lost())
            .await
            .expect("lost in time");
        assert_eq!(lost.stage, "expired");
        assert!(
            lost.reason
                .contains("could not be renewed before it ran out"),
            "{}",
            lost.reason
        );
        // A change is refused once lost.
        assert!(lease.confirm().await.is_err());
        keeper.await.expect("the task ends");
    }
}
