// SPDX-License-Identifier: AGPL-3.0-only
//! Seals the audit trail and checks it (ADR 0031, `apelora_persistence::audit_seals`).
//!
//! Every [`EVERY`], a worker seals the entries that were there at its pass before. Once a day the
//! whole chain is computed again, and what that finds is what the alert `audit-altered` reads.
//! It takes no leader lease: a lock in the database lets one worker at a time add a seal, and a
//! check by two workers at once only reads twice.

use std::time::Duration;

use apelora_persistence::audit_seals::{self, Settling};
use apelora_persistence::{Pool, StoreError};
use time::OffsetDateTime;

/// Time between passes, and how long a new entry waits at least for its seal.
pub const EVERY: Duration = Duration::from_secs(600);
/// Time between checks of the whole chain.
pub const CHECK_EVERY: time::Duration = time::Duration::hours(24);
/// Seals per pass: an old trail is sealed over several passes.
const MAX_SEALS: u32 = 200;

/// One pass: seals up to `settled`, checks the chain when a check is due, and returns where the
/// trail stands now, for the next pass.
pub async fn pass(pool: &Pool, settled: Option<&Settling>) -> Result<Settling, StoreError> {
    if let Some(settled) = settled {
        for _ in 0..MAX_SEALS {
            let Some(s) = audit_seals::seal(pool, settled).await? else {
                break;
            };
            tracing::debug!(seal = s.id, events = s.events, "audit trail: sealed");
        }
    }
    let due = audit_seals::last_check(pool)
        .await?
        .is_none_or(|c| OffsetDateTime::now_utc() - c.checked_at >= CHECK_EVERY);
    if due {
        let found = audit_seals::verify(pool, None).await?;
        audit_seals::record_check(pool, &found).await?;
        match &found.problem {
            None => tracing::info!(
                seals = found.seals,
                events = found.events,
                "audit trail: every seal matches"
            ),
            Some(why) => {
                tracing::error!(problem = %why, "audit trail: it does not match its seals")
            }
        }
    }
    audit_seals::settling(pool).await
}

/// Runs [`pass`] every `every` until the task is dropped.
pub async fn run(pool: Pool, every: Duration) {
    let failing = apelora_telemetry::Episode::new();
    let mut settled = None;
    loop {
        match pass(&pool, settled.as_ref()).await {
            Ok(now) => {
                settled = Some(now);
                if failing.ends() {
                    tracing::info!("audit trail: sealing again");
                }
            }
            Err(e) => {
                if failing.begins() {
                    tracing::warn!(error = %e, "audit trail: sealing or checking failed; trying again next pass");
                } else {
                    tracing::debug!(error = %e, "audit trail: sealing or checking failed again");
                }
            }
        }
        tokio::time::sleep(every).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn entries_are_sealed_a_pass_later_and_the_chain_is_checked_once_a_day(pool: Pool) {
        let seals = || async {
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM audit_seals")
                .fetch_one(&pool)
                .await
                .expect("seals")
        };
        apelora_persistence::audit(&pool, "user:t", "test.run", "a", &json!({}))
            .await
            .expect("audit");
        let settled = pass(&pool, None).await.expect("first pass");
        assert_eq!(seals().await, 0, "not settled yet");
        let first = audit_seals::last_check(&pool)
            .await
            .expect("read")
            .expect("checked at once");
        // Transactions of other tests on this server can hold a pass back for a moment. Only those
        // of the first pass: a later point would wait for newer ones, without end on a busy server.
        for _ in 0..200 {
            pass(&pool, Some(&settled)).await.expect("pass");
            if seals().await == 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(seals().await, 1);
        let check = || async {
            audit_seals::last_check(&pool)
                .await
                .expect("read")
                .expect("row")
        };
        assert_eq!(check().await.checked_at, first.checked_at, "not due");

        sqlx::query("UPDATE audit_seal_check SET checked_at = now() - interval '25 hours'")
            .execute(&pool)
            .await
            .expect("age");
        pass(&pool, Some(&settled)).await.expect("pass");
        assert!(check().await.checked_at >= first.checked_at, "due again");
        assert_eq!(check().await.problem, None);
    }
}
