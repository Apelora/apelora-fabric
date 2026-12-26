// SPDX-License-Identifier: AGPL-3.0-only
//! Tickets for terminal and remote desktop sessions, and the open sessions of every control plane
//! process (ADR 0036). Only a ticket's hash is stored.

use apelora_auth::{EnvKind, Resource};
use sqlx::{FromRow, PgConnection, PgExecutor, PgPool};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::Result;

/// A session not reported for this long is not listed and does not count: most likely its process
/// is gone. It may only have lost its way to the database, so the session can still be ended.
pub const GONE_AFTER_SECS: i64 = 45;

/// A ticket or an open session.
#[derive(Debug, Clone, PartialEq, FromRow)]
pub struct RemoteSession {
    pub id: Uuid,
    pub user_id: Uuid,
    pub person: String,
    pub groups: Vec<Uuid>,
    pub mfa: bool,
    /// The Apelora sign-in it was asked for with, and its method; `None`: an identity provider's.
    pub sign_in: Option<Uuid>,
    pub sign_in_method: Option<String>,
    pub organization_id: Option<Uuid>,
    pub project_id: Option<Uuid>,
    pub application_id: Option<Uuid>,
    pub environment: Option<String>,
    pub pool: Option<String>,
    pub application: String,
    pub incus_project: String,
    pub instance: String,
    pub module: String,
    pub kind: String,
    pub program: Option<String>,
    pub cols: i32,
    pub rows: i32,
    pub origin: Option<String>,
    pub approval: Option<Uuid>,
    pub started_at: Option<OffsetDateTime>,
    pub ends_by: Option<OffsetDateTime>,
    pub idle_secs: Option<i64>,
    pub last_input_at: Option<OffsetDateTime>,
}

impl RemoteSession {
    /// What the session is about, for the permission checks.
    pub fn resource(&self) -> Resource {
        Resource {
            organization: self.organization_id,
            project: self.project_id,
            application: self.application_id,
            environment: self.environment.as_deref().and_then(EnvKind::parse),
            pool: self.pool.clone(),
        }
    }
}

const COLS: &str = "id, user_id, person, groups, mfa, sign_in, sign_in_method, organization_id,
    project_id, application_id, environment, pool, application, incus_project, instance, module,
    kind, program, cols, rows, origin, approval, started_at, ends_by, idle_secs, last_input_at";

/// What one person may ask for and hold.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub requests_per_minute: i64,
    /// Open sessions and unused tickets together.
    pub open: i64,
}

/// Why a person gets no ticket now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// Too many requests in the last minute; lifted by waiting.
    Rate {
        retry_after_secs: u64,
    },
    Cap,
}

/// Whether the person is under their limits now.
pub async fn admit(
    conn: &mut PgConnection,
    user: Uuid,
    limits: Limits,
) -> Result<std::result::Result<(), Refusal>> {
    let (asked, oldest): (i64, Option<f64>) = sqlx::query_as(
        "SELECT count(*), extract(epoch FROM now() - min(at))::float8 FROM remote_session_requests
         WHERE user_id = $1 AND at >= now() - interval '60 seconds'",
    )
    .bind(user)
    .fetch_one(&mut *conn)
    .await?;
    if asked >= limits.requests_per_minute {
        // The oldest request leaves the minute once more than 60 s have passed.
        let oldest = oldest.unwrap_or(0.0).max(0.0) as u64;
        return Ok(Err(Refusal::Rate {
            retry_after_secs: 61u64.saturating_sub(oldest).max(1),
        }));
    }
    let open: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM remote_sessions WHERE user_id = $1
         AND CASE WHEN process IS NULL THEN ticket_expires > now()
                  ELSE seen_at > now() - make_interval(secs => $2) END",
    )
    .bind(user)
    .bind(GONE_AFTER_SECS as f64)
    .fetch_one(conn)
    .await?;
    Ok(if open >= limits.open {
        Err(Refusal::Cap)
    } else {
        Ok(())
    })
}

/// Counts a request that got no ticket.
pub async fn count_request(db: impl PgExecutor<'_>, user: Uuid) -> Result<()> {
    sqlx::query("INSERT INTO remote_session_requests (user_id) VALUES ($1)")
        .bind(user)
        .execute(db)
        .await?;
    Ok(())
}

/// Counts a request that needs no ticket (copying a file) against the person's requests per minute,
/// unless they are over it. Open sessions do not matter.
pub async fn admit_request(
    pool: &PgPool,
    user: Uuid,
    requests_per_minute: i64,
) -> Result<std::result::Result<(), Refusal>> {
    let mut tx = pool.begin().await?;
    one_at_a_time(&mut tx, user).await?;
    let limits = Limits {
        requests_per_minute,
        open: i64::MAX,
    };
    if let Err(why) = admit(&mut tx, user, limits).await? {
        return Ok(Err(why));
    }
    count_request(&mut *tx, user).await?;
    tx.commit().await?;
    Ok(Ok(()))
}

/// Holds up other requests of this person until the transaction ends.
async fn one_at_a_time(conn: &mut PgConnection, user: Uuid) -> Result<()> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(format!("apelora-remote-sessions:{user}"))
        .execute(conn)
        .await?;
    Ok(())
}

/// Stores a ticket that lasts `ttl_secs`, unless the person is over a limit. Two requests of one
/// person at once, in whichever processes, are counted one after the other. Returns when it expires.
pub async fn issue(
    pool: &PgPool,
    ticket_hash: &[u8; 32],
    ttl_secs: f64,
    s: &RemoteSession,
    limits: Limits,
) -> Result<std::result::Result<OffsetDateTime, Refusal>> {
    let mut tx = pool.begin().await?;
    one_at_a_time(&mut tx, s.user_id).await?;
    if let Err(why) = admit(&mut tx, s.user_id, limits).await? {
        return Ok(Err(why));
    }
    count_request(&mut *tx, s.user_id).await?;
    let expires = sqlx::query_scalar(
        "INSERT INTO remote_sessions (id, ticket_hash, ticket_expires, user_id, person, groups, mfa,
             sign_in, sign_in_method, organization_id, project_id, application_id, environment, pool,
             application, incus_project, instance, module, kind, program, cols, rows, origin)
         VALUES ($1, $2, now() + make_interval(secs => $3), $4, $5, $6, $7, $8, $9, $10, $11, $12, $13,
             $14, $15, $16, $17, $18, $19, $20, $21, $22, $23)
         RETURNING ticket_expires",
    )
    .bind(s.id)
    .bind(ticket_hash.as_slice())
    .bind(ttl_secs)
    .bind(s.user_id)
    .bind(&s.person)
    .bind(&s.groups)
    .bind(s.mfa)
    .bind(s.sign_in)
    .bind(&s.sign_in_method)
    .bind(s.organization_id)
    .bind(s.project_id)
    .bind(s.application_id)
    .bind(&s.environment)
    .bind(&s.pool)
    .bind(&s.application)
    .bind(&s.incus_project)
    .bind(&s.instance)
    .bind(&s.module)
    .bind(&s.kind)
    .bind(&s.program)
    .bind(s.cols)
    .bind(s.rows)
    .bind(&s.origin)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Ok(expires))
}

/// Forgets, inside the caller's transaction, what has been over for ten minutes: tickets nobody
/// used, requests, and the sessions of processes that are gone, which are returned. A process that
/// cannot reach the database ends its sessions long before that.
pub async fn forget_old(conn: &mut PgConnection) -> Result<Vec<RemoteSession>> {
    sqlx::query("DELETE FROM remote_session_requests WHERE at < now() - interval '10 minutes'")
        .execute(&mut *conn)
        .await?;
    sqlx::query(
        "DELETE FROM remote_sessions
         WHERE process IS NULL AND ticket_expires < now() - interval '10 minutes'",
    )
    .execute(&mut *conn)
    .await?;
    Ok(sqlx::query_as(&format!(
        "DELETE FROM remote_sessions
         WHERE process IS NOT NULL AND seen_at < now() - interval '10 minutes' RETURNING {COLS}"
    ))
    .fetch_all(conn)
    .await?)
}

/// Records the approval that was spent for a ticket.
pub async fn set_approval(db: impl PgExecutor<'_>, id: Uuid, approval: Uuid) -> Result<()> {
    sqlx::query("UPDATE remote_sessions SET approval = $2 WHERE id = $1")
        .bind(id)
        .bind(approval)
        .execute(db)
        .await?;
    Ok(())
}

/// Spends a ticket: from this statement on the session counts as open in `process`, and the ticket
/// is worth nothing in any other. `None`: it is unknown, spent or expired.
pub async fn spend(
    db: impl PgExecutor<'_>,
    ticket_hash: &[u8; 32],
    process: Uuid,
    max_secs: f64,
    idle_secs: i64,
) -> Result<Option<RemoteSession>> {
    Ok(sqlx::query_as(&format!(
        "UPDATE remote_sessions SET ticket_hash = NULL, process = $2, started_at = now(),
             ends_by = now() + make_interval(secs => $3), idle_secs = $4, last_input_at = now(),
             seen_at = now()
         WHERE ticket_hash = $1 AND ticket_expires > now() RETURNING {COLS}"
    ))
    .bind(ticket_hash.as_slice())
    .bind(process)
    .bind(max_secs)
    .bind(idle_secs)
    .fetch_optional(db)
    .await?)
}

/// The open sessions of every process, newest first.
pub async fn open(db: impl PgExecutor<'_>) -> Result<Vec<RemoteSession>> {
    Ok(sqlx::query_as(&format!(
        "SELECT {COLS} FROM remote_sessions
         WHERE process IS NOT NULL AND seen_at > now() - make_interval(secs => $1)
         ORDER BY started_at DESC, id"
    ))
    .bind(GONE_AFTER_SECS as f64)
    .fetch_all(db)
    .await?)
}

/// A session that was opened and has not ended as far as anybody knows, reported lately or not.
pub async fn opened(db: impl PgExecutor<'_>, id: Uuid) -> Result<Option<RemoteSession>> {
    Ok(sqlx::query_as(&format!(
        "SELECT {COLS} FROM remote_sessions WHERE process IS NOT NULL AND id = $1"
    ))
    .bind(id)
    .fetch_optional(db)
    .await?)
}

/// Says that `process` still serves these sessions, and when each person last typed. Returns those
/// that have a record; one without (the database was restored) could not be ended by anybody.
pub async fn report(
    db: impl PgExecutor<'_>,
    process: Uuid,
    sessions: &[(Uuid, OffsetDateTime)],
) -> Result<Vec<Uuid>> {
    let (ids, typed): (Vec<Uuid>, Vec<OffsetDateTime>) = sessions.iter().copied().unzip();
    Ok(sqlx::query_scalar(
        "UPDATE remote_sessions s SET seen_at = now(), last_input_at = t.typed
         FROM unnest($2::uuid[], $3::timestamptz[]) AS t(id, typed)
         WHERE s.id = t.id AND s.process = $1 RETURNING s.id",
    )
    .bind(process)
    .bind(ids)
    .bind(typed)
    .fetch_all(db)
    .await?)
}

/// Asks the process that serves the session to end it.
pub async fn ask_to_stop(db: impl PgExecutor<'_>, id: Uuid) -> Result<()> {
    sqlx::query(
        "UPDATE remote_sessions SET stop_asked_at = COALESCE(stop_asked_at, now()) WHERE id = $1",
    )
    .bind(id)
    .execute(db)
    .await?;
    Ok(())
}

/// The sessions `process` was asked to end.
pub async fn to_stop(db: impl PgExecutor<'_>, process: Uuid) -> Result<Vec<Uuid>> {
    Ok(sqlx::query_scalar(
        "SELECT id FROM remote_sessions WHERE process = $1 AND stop_asked_at IS NOT NULL",
    )
    .bind(process)
    .fetch_all(db)
    .await?)
}

/// Forgets a session that ended, or a ticket that must not be used.
pub async fn forget(db: impl PgExecutor<'_>, id: Uuid) -> Result<()> {
    sqlx::query("DELETE FROM remote_sessions WHERE id = $1")
        .bind(id)
        .execute(db)
        .await?;
    Ok(())
}

#[cfg(test)]
#[path = "remote_sessions_tests.rs"]
mod tests;
