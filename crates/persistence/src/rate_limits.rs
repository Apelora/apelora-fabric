// SPDX-License-Identifier: AGPL-3.0-only
//! Limits that every control plane process counts together (ADR 0037): token buckets, each kept as
//! the time at which it is full again.
use crate::Result;
use sqlx::{PgExecutor, PgPool};
use std::time::Duration;

/// What a bucket said.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Taken {
    /// One was taken; so many are left.
    Left(f64),
    /// Empty. `first`: the first refusal since it last allowed one.
    Refused { retry_after: Duration, first: bool },
}

/// Takes one of the `burst` that `key` may save up, of which it gets `per_minute` back a minute.
/// Both are at least 1. A refusal takes nothing.
pub async fn take(
    pool: &PgPool,
    kind: &str,
    key: &str,
    per_minute: u32,
    burst: u32,
) -> Result<Taken> {
    // Seconds until one more is there.
    let step = 60.0 / f64::from(per_minute);
    let full = step * f64::from(burst);
    // One statement, so of two processes at once the second sees what the first took.
    let used: Option<f64> = sqlx::query_scalar(
        "INSERT INTO rate_limits AS r (kind, key, full_at)
         VALUES ($1, $2, now() + make_interval(secs => $3))
         ON CONFLICT (kind, key) DO UPDATE
         SET full_at = greatest(r.full_at, now()) + make_interval(secs => $3), refusing = false
         WHERE extract(epoch FROM r.full_at - now()) + $3 <= $4 + 0.001
         RETURNING extract(epoch FROM full_at - now())::float8",
    )
    .bind(kind)
    .bind(key)
    .bind(step)
    .bind(full)
    .fetch_optional(pool)
    .await?;
    if let Some(used) = used {
        return Ok(Taken::Left(((full - used) / step).max(0.0)));
    }
    let (used, refusing): (f64, bool) = sqlx::query_as(
        "SELECT extract(epoch FROM full_at - now())::float8, refusing
         FROM rate_limits WHERE kind = $1 AND key = $2",
    )
    .bind(kind)
    .bind(key)
    .fetch_optional(pool)
    .await?
    .unwrap_or((full, true));
    let first = !refusing
        && sqlx::query(
            "UPDATE rate_limits SET refusing = true WHERE kind = $1 AND key = $2 AND NOT refusing",
        )
        .bind(kind)
        .bind(key)
        .execute(pool)
        .await?
        .rows_affected()
            == 1;
    Ok(Taken::Refused {
        retry_after: Duration::from_secs_f64((used + step - full).max(0.0)),
        first,
    })
}

/// Gives back the one that [`take`] took, for a use that the limit is not meant to count.
pub async fn give_back(pool: &PgPool, kind: &str, key: &str, per_minute: u32) -> Result<()> {
    sqlx::query(
        "UPDATE rate_limits SET full_at = full_at - make_interval(secs => $3)
         WHERE kind = $1 AND key = $2",
    )
    .bind(kind)
    .bind(key)
    .bind(60.0 / f64::from(per_minute))
    .execute(pool)
    .await?;
    Ok(())
}

/// Forgets the buckets that are full again: they are the same as none.
pub async fn forget_full(db: impl PgExecutor<'_>) -> Result<u64> {
    Ok(sqlx::query("DELETE FROM rate_limits WHERE full_at < now()")
        .execute(db)
        .await?
        .rows_affected())
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn later(pool: &PgPool, secs: u32) {
        sqlx::query("UPDATE rate_limits SET full_at = full_at - make_interval(secs => $1)")
            .bind(f64::from(secs))
            .execute(pool)
            .await
            .expect("later");
    }

    fn wait(t: Taken) -> (u64, bool) {
        match t {
            Taken::Refused { retry_after, first } => {
                (retry_after.as_secs_f64().ceil() as u64, first)
            }
            Taken::Left(n) => panic!("{n} left"),
        }
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    async fn what_is_saved_up_goes_at_once_and_then_one_at_a_time(pool: PgPool) {
        let ask = async |key: &str| take(&pool, "sign-in", key, 10, 10).await.expect("asked");
        let mut at_once = tokio::task::JoinSet::new();
        for _ in 0..15 {
            let pool = pool.clone();
            at_once.spawn(async move { take(&pool, "sign-in", "a", 10, 10).await.expect("asked") });
        }
        let all = at_once.join_all().await;
        let allowed = all.iter().filter(|t| matches!(t, Taken::Left(_))).count();
        assert_eq!(allowed, 10, "{all:?}");
        let firsts = all
            .iter()
            .filter(|t| matches!(t, Taken::Refused { first: true, .. }));
        assert_eq!(firsts.count(), 1, "one warning: {all:?}");
        // Six seconds, less whatever a busy machine took to get here.
        let (left, first) = wait(ask("a").await);
        assert!((1..=6).contains(&left) && !first, "{left} {first}");
        let Taken::Left(other) = ask("b").await else {
            panic!("another key")
        };
        assert!((other - 9.0).abs() < 0.1, "{other}");
        let kind = take(&pool, "failed-sign-in", "a", 10, 10).await;
        assert!(matches!(kind, Ok(Taken::Left(_))), "another limit");

        later(&pool, 6).await;
        assert!(matches!(ask("a").await, Taken::Left(_)), "one came back");
        assert!(wait(ask("a").await).1, "a new episode");
        let forgotten = forget_full(&pool).await.expect("forgot");
        assert_eq!(forgotten, 2, "those that had only one taken");
        // However long nobody asked, no more than the ten are saved up.
        later(&pool, 3600).await;
        for _ in 0..10 {
            assert!(matches!(ask("a").await, Taken::Left(_)));
        }
        wait(ask("a").await);
        later(&pool, 61).await;
        assert_eq!(forget_full(&pool).await.expect("forgot"), 1);
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    async fn one_given_back_can_be_taken_again_and_no_more_is_saved_up(pool: PgPool) {
        let ask = async || take(&pool, "sign-in", "a", 1, 2).await.expect("asked");
        ask().await;
        ask().await;
        wait(ask().await);
        give_back(&pool, "sign-in", "a", 1).await.expect("back");
        assert!(matches!(ask().await, Taken::Left(_)));
        wait(ask().await);
        // Given back more often than taken: still only what may be saved up.
        for _ in 0..9 {
            give_back(&pool, "sign-in", "a", 1).await.expect("back");
        }
        ask().await;
        ask().await;
        wait(ask().await);
    }
}
