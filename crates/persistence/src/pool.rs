// SPDX-License-Identifier: AGPL-3.0-only
//! How many connections a service opens to PostgreSQL, and how long one statement may run
//! (enterprise review A4).
//!
//! - **[`MAX_CONNECTIONS`]**, 10 by default, per process. PostgreSQL allows 100 connections by
//!   default (three of them kept for superusers), so a control plane and a worker use 20 and
//!   leave room for a second control plane, more workers, backups, `migrate` and an
//!   administrator. Connections are opened when needed and closed after ten minutes unused. More
//!   connections rarely make PostgreSQL faster: each busy one is a process competing for the
//!   same CPU cores and disks, and a request waiting for a free connection costs less than one
//!   more statement competing inside the database. At least 4: the worker keeps one open for job
//!   notifications, and its heartbeat, its job and the job's lease renewal each need one at the
//!   same time.
//! - **[`STATEMENT_TIMEOUT`]**, 30 s by default: PostgreSQL's `statement_timeout`, sent when each
//!   connection opens. The services' statements read or write a few rows and finish in
//!   milliseconds; one that runs for 30 s is stuck, waiting on a lock or on a plan gone wrong.
//!   Without a limit it keeps its connection and its locks for ever, and a few of them take the
//!   whole pool, so every request then waits: one stuck statement becomes an outage. The limit
//!   counts lock waits too. `0` turns it off. Schema changes are never limited: `migrate` opens
//!   its connections without it ([`PoolSettings::MIGRATE`]), and a service that applies them
//!   at start turns it off for that connection (`schema::prepare`).

use std::time::Duration;

use sqlx::PgConnection;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

/// The most connections one process opens to PostgreSQL.
pub const MAX_CONNECTIONS: &str = "APELORA_DATABASE_MAX_CONNECTIONS";

/// PostgreSQL cancels a statement of the services that runs longer than this many seconds.
pub const STATEMENT_TIMEOUT: &str = "APELORA_DATABASE_STATEMENT_TIMEOUT_SECS";

/// How long a request waits for a connection before it fails. The pool tests a connection that
/// was idle before it gives it out, so this is also how long a request waits when the database's host is gone.
pub const ACQUIRE_TIMEOUT: Duration = Duration::from_secs(10);

/// A connection that answered this recently is given out again without another question. Every
/// statement would otherwise make two more trips to the database than it needs, and the trips are
/// most of a page's time once its statements are quick.
const JUST_USED: Duration = Duration::from_secs(1);

/// A condition that is always true, for a statement that is a transaction of its own and only
/// records that something was used: the statement then does not wait for the disk or a standby. A
/// crash may lose the last moments of such records. Signed-in requests write them. While a
/// synchronous standby is lost, commits wait for it, and without this reading would stop as well.
pub(crate) const DO_NOT_WAIT: &str =
    "(SELECT set_config('synchronous_commit', 'off', true)) IS NOT NULL";

/// How old the recorded use of a credential may be before it is written again. Every signed-in
/// request would otherwise change a row, and requests with the same token would queue for it.
pub(crate) const USE_RECORDED_EVERY: &str = "interval '1 minute'";

/// Options for every pool the services open. A connection that comes back with a transaction
/// still open is closed, never handed out again: a caller that goes away between BEGIN and its
/// answer leaves one that sqlx 0.8 does not know of, and the next caller's changes would run
/// inside it, answered as saved and never committed.
pub(crate) fn guarded() -> PgPoolOptions {
    PgPoolOptions::new()
        .acquire_timeout(ACQUIRE_TIMEOUT)
        .test_before_acquire(false)
        .before_acquire(|c, meta| {
            Box::pin(async move {
                if meta.idle_for > JUST_USED {
                    sqlx::Connection::ping(c).await?;
                }
                Ok(true)
            })
        })
        .after_release(|c, _| Box::pin(no_open_transaction(c)))
}

/// Outside a transaction a statement starts its own, at the same moment. In one that failed the
/// question itself fails, and the pool closes the connection as well.
async fn no_open_transaction(c: &mut PgConnection) -> sqlx::Result<bool> {
    // Plain text, not a prepared statement: one message, so both times are the same.
    let row =
        sqlx::Executor::fetch_one(c, "SELECT transaction_timestamp() = statement_timestamp()")
            .await?;
    if sqlx::Row::try_get::<bool, _>(&row, 0)? {
        return Ok(true);
    }
    // The pool logs the error and closes the connection.
    Err(sqlx::Error::Protocol(
        "the connection came back with a transaction open".into(),
    ))
}

/// The connection pool of one process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PoolSettings {
    /// At most this many connections at once.
    pub max_connections: u32,
    /// `statement_timeout` on every connection; `None`: no limit.
    pub statement_timeout: Option<Duration>,
}

impl PoolSettings {
    /// What the services use when neither setting is set.
    pub const DEFAULT: Self = Self {
        max_connections: 10,
        statement_timeout: Some(Duration::from_secs(30)),
    };

    /// For `apelora-control-plane migrate`: a schema change may take long on a large table, and
    /// is never cut off part way.
    pub const MIGRATE: Self = Self {
        max_connections: 2,
        statement_timeout: None,
    };

    /// The allowed range of [`MAX_CONNECTIONS`].
    pub const CONNECTIONS: std::ops::RangeInclusive<u32> = 4..=1000;

    /// The longest [`STATEMENT_TIMEOUT`], in seconds (an hour).
    pub const LONGEST_SECS: u64 = 3600;

    /// The services' settings, read through `get`. The error names the setting and what it
    /// accepts.
    pub fn from_env(get: impl Fn(&str) -> Option<String>) -> Result<Self, String> {
        let read = |name: &str| {
            get(name)
                .map(|v| v.trim().to_owned())
                .filter(|v| !v.is_empty())
        };
        let max_connections = match read(MAX_CONNECTIONS) {
            None => Self::DEFAULT.max_connections,
            Some(v) => v
                .parse::<u32>()
                .ok()
                .filter(|n| Self::CONNECTIONS.contains(n))
                .ok_or_else(|| {
                    format!(
                        "{MAX_CONNECTIONS} must be a whole number from {} to {}; got {v:?}",
                        Self::CONNECTIONS.start(),
                        Self::CONNECTIONS.end()
                    )
                })?,
        };
        let statement_timeout = match read(STATEMENT_TIMEOUT) {
            None => Self::DEFAULT.statement_timeout,
            Some(v) => match v.parse::<u64>().ok().filter(|s| *s <= Self::LONGEST_SECS) {
                Some(0) => None,
                Some(secs) => Some(Duration::from_secs(secs)),
                None => {
                    return Err(format!(
                        "{STATEMENT_TIMEOUT} must be a whole number of seconds from 0 (no limit) to {}; got {v:?}",
                        Self::LONGEST_SECS
                    ));
                }
            },
        };
        Ok(Self {
            max_connections,
            statement_timeout,
        })
    }

    /// `options` with the statement limit sent as a startup parameter, so it is in force before
    /// the first statement and is the session's default (`RESET` returns to it). It replaces a
    /// `statement_timeout` given in the URL's `options`.
    pub fn connect_options(&self, options: PgConnectOptions) -> PgConnectOptions {
        let millis = self.statement_timeout.map_or(0, |d| d.as_millis());
        options.options([("statement_timeout", millis)])
    }
}

impl Default for PoolSettings {
    fn default() -> Self {
        Self::DEFAULT
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(pairs: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<String> {
        move |k| {
            pairs
                .iter()
                .find(|(name, _)| *name == k)
                .map(|(_, v)| (*v).to_owned())
        }
    }

    #[test]
    fn unset_settings_give_ten_connections_and_thirty_seconds() {
        assert_eq!(PoolSettings::from_env(env(&[])), Ok(PoolSettings::DEFAULT));
        assert_eq!(
            PoolSettings::from_env(env(&[(MAX_CONNECTIONS, " "), (STATEMENT_TIMEOUT, "")])),
            Ok(PoolSettings::DEFAULT)
        );
        assert_eq!(PoolSettings::DEFAULT.max_connections, 10);
        assert_eq!(
            PoolSettings::DEFAULT.statement_timeout,
            Some(Duration::from_secs(30))
        );
    }

    #[test]
    fn values_in_range_are_taken_and_zero_seconds_means_no_limit() {
        assert_eq!(
            PoolSettings::from_env(env(&[(MAX_CONNECTIONS, "4"), (STATEMENT_TIMEOUT, "5")])),
            Ok(PoolSettings {
                max_connections: 4,
                statement_timeout: Some(Duration::from_secs(5)),
            })
        );
        assert_eq!(
            PoolSettings::from_env(env(&[(MAX_CONNECTIONS, "1000"), (STATEMENT_TIMEOUT, "0")])),
            Ok(PoolSettings {
                max_connections: 1000,
                statement_timeout: None,
            })
        );
        assert_eq!(
            PoolSettings::from_env(env(&[(STATEMENT_TIMEOUT, "3600")]))
                .map(|s| s.statement_timeout),
            Ok(Some(Duration::from_secs(3600)))
        );
    }

    #[test]
    fn values_out_of_range_or_not_whole_numbers_are_refused_naming_the_setting() {
        for (name, value) in [
            (MAX_CONNECTIONS, "0"),
            (MAX_CONNECTIONS, "3"),
            (MAX_CONNECTIONS, "1001"),
            (MAX_CONNECTIONS, "ten"),
            (MAX_CONNECTIONS, "-5"),
            (STATEMENT_TIMEOUT, "-1"),
            (STATEMENT_TIMEOUT, "3601"),
            (STATEMENT_TIMEOUT, "30s"),
            (STATEMENT_TIMEOUT, "1.5"),
        ] {
            let pairs: &'static [(&'static str, &'static str)] =
                Box::leak(vec![(name, value)].into_boxed_slice());
            let e = PoolSettings::from_env(env(pairs)).expect_err(value);
            assert!(e.contains(name) && e.contains(value), "{e}");
        }
    }

    #[test]
    fn the_limit_is_sent_in_milliseconds_and_none_sends_zero() {
        // Last, so it wins over a `statement_timeout` in the URL's `options` (or PGOPTIONS).
        let options: PgConnectOptions = "postgres://h/db?options=-c%20statement_timeout%3D5"
            .parse()
            .expect("url");
        let limited = PoolSettings::DEFAULT.connect_options(options.clone());
        let sent = limited.get_options().expect("options");
        assert!(sent.ends_with(" -c statement_timeout=30000"), "{sent}");
        let open = PoolSettings::MIGRATE.connect_options(options);
        let sent = open.get_options().expect("options");
        assert!(sent.ends_with(" -c statement_timeout=0"), "{sent}");
    }
}
