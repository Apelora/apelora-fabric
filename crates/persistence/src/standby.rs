// SPDX-License-Identifier: AGPL-3.0-only
//! Notices that changes wait for a synchronous standby, and keeps reading possible meanwhile
//! (design `docs/design/database-standby.md`).
//!
//! PostgreSQL confirms a change once the standby has it. While the standby is away the commit
//! waits, without a time limit, and keeps its connection. A few of them would hold every
//! connection of a service, and then reading stops as well. So a service asks every
//! [`EVERY`] whether changes are held up. While they are, the control plane refuses new ones and
//! reads through a small [`Standby::reserve`] of its own. It asks only what
//! every role may see: the settings, whether a standby is connected, and this role's own waiting
//! sessions.

use std::collections::HashMap;
use std::sync::{Arc, PoisonError, RwLock};
use std::time::{Duration, Instant};

use sqlx::Row as _;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::pool::PoolSettings;
use crate::{Pool, Result};

/// How often the database is asked.
const EVERY: Duration = Duration::from_secs(2);
/// A standby that is restarted, or a busy moment, holds changes up for less than this.
const GRACE: Duration = Duration::from_secs(3);
/// The most connections of the reserve, on top of the service's pool.
pub const RESERVE: u32 = 4;

/// Whether changes are held up, and the connections to read with meanwhile.
pub struct Standby {
    reserve: Pool,
    held_up: RwLock<Option<String>>,
}

impl Standby {
    /// Opens nothing yet: the reserve connects when it is first used. Its own commits never wait
    /// for the standby, so what a read writes (when a credential was used, who exported the
    /// audit trail) cannot fill it with waiting connections.
    pub fn new(options: PgConnectOptions, settings: &PoolSettings) -> Arc<Self> {
        let reserve = PgPoolOptions::new()
            .max_connections(RESERVE)
            .acquire_timeout(crate::pool::ACQUIRE_TIMEOUT)
            // Not a startup parameter: `reset_val` keeps telling what the pool's sessions use.
            .after_connect(|c, _| {
                Box::pin(async move {
                    sqlx::query("SET synchronous_commit = 'local'")
                        .execute(c)
                        .await
                        .map(|_| ())
                })
            })
            .connect_lazy_with(settings.connect_options(options));
        Self::holding(reserve, None)
    }

    /// One that says `held_up` until it is watched, reading through `reserve`.
    pub fn holding(reserve: Pool, held_up: Option<String>) -> Arc<Self> {
        Arc::new(Self {
            reserve,
            held_up: RwLock::new(held_up),
        })
    }

    /// The connections to read with while changes are held up.
    pub fn reserve(&self) -> &Pool {
        &self.reserve
    }

    /// Why changes are held up; `None` while they are not.
    pub fn held_up(&self) -> Option<String> {
        self.held_up
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Asks for as long as the service runs, and calls `changed` with the reason when changes
    /// begin to be held up, and with `None` when they are not any more. While the database does
    /// not answer, the last answer stands: that it is away is said elsewhere.
    pub async fn watch(&self, changed: impl Fn(Option<&str>)) {
        let mut seen = Seen::default();
        loop {
            if let Ok(reading) = self.ask().await {
                let now = seen.judge(reading, Instant::now());
                if now.is_some() != self.held_up().is_some() {
                    changed(now.as_deref());
                }
                *self.held_up.write().unwrap_or_else(PoisonError::into_inner) = now;
            }
            tokio::time::sleep(EVERY).await;
        }
    }

    async fn ask(&self) -> Result<Reading> {
        let mut c = self.reserve.acquire().await?;
        let row = sqlx::query(
            "SELECT current_setting('synchronous_standby_names') <> ''
                      AND (SELECT reset_val FROM pg_settings WHERE name = 'synchronous_commit') NOT IN ('off', 'local')
                      AND NOT EXISTS (SELECT FROM pg_stat_replication) AS alone",
        )
        .fetch_one(&mut *c)
        .await?;
        // `query_start` tells one wait of a session from its next.
        let waiting = sqlx::query_as(
            "SELECT pid, extract(epoch FROM query_start)::float8 FROM pg_stat_activity WHERE wait_event = 'SyncRep'",
        )
        .fetch_all(&mut *c)
        .await?;
        Ok(Reading {
            alone: row.try_get("alone")?,
            waiting,
        })
    }
}

/// What the database said once.
struct Reading {
    /// Changes need a standby, and none is connected.
    alone: bool,
    /// The sessions of this role whose commit waits: process id, and when its statement began.
    waiting: Vec<(i32, f64)>,
}

/// Since when each hindrance has been seen without a break.
#[derive(Default)]
struct Seen {
    alone: Option<Instant>,
    waiting: HashMap<(i32, u64), Instant>,
}

impl Seen {
    fn judge(&mut self, reading: Reading, now: Instant) -> Option<String> {
        self.alone = reading.alone.then(|| self.alone.unwrap_or(now));
        self.waiting = reading
            .waiting
            .into_iter()
            .map(|(pid, began)| (pid, began.to_bits()))
            .map(|commit| (commit, self.waiting.get(&commit).copied().unwrap_or(now)))
            .collect();
        let long = |since: &Instant| now.duration_since(*since) >= GRACE;
        if self.alone.as_ref().is_some_and(long) {
            return Some("The database's standby is not connected".into());
        }
        self.waiting
            .values()
            .any(long)
            .then(|| "The database's standby does not confirm changes".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reading(alone: bool, waiting: &[(i32, f64)]) -> Reading {
        Reading {
            alone,
            waiting: waiting.to_vec(),
        }
    }

    #[test]
    fn changes_are_held_up_once_the_standby_stays_away() {
        let (mut seen, t0) = (Seen::default(), Instant::now());
        let at = |s| t0 + Duration::from_secs(s);
        assert_eq!(seen.judge(reading(true, &[]), at(0)), None);
        assert_eq!(seen.judge(reading(true, &[]), at(2)), None);
        // Back for a moment: it counts from the beginning again.
        assert_eq!(seen.judge(reading(false, &[]), at(4)), None);
        assert_eq!(seen.judge(reading(true, &[]), at(6)), None);
        assert!(seen.judge(reading(true, &[]), at(9)).is_some());
        assert_eq!(seen.judge(reading(false, &[]), at(11)), None);
    }

    #[test]
    fn many_short_waits_are_not_one_long_wait() {
        let (mut seen, t0) = (Seen::default(), Instant::now());
        let at = |s| t0 + Duration::from_secs(s);
        for s in 0..10 {
            // The same session, another change each time.
            assert_eq!(seen.judge(reading(false, &[(7, s as f64)]), at(s)), None);
        }
        assert_eq!(seen.judge(reading(false, &[(8, 1.5)]), at(10)), None);
        assert!(
            seen.judge(reading(false, &[(8, 1.5), (9, 12.0)]), at(13))
                .is_some()
        );
    }
}
