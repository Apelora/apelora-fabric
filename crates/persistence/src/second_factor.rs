// SPDX-License-Identifier: AGPL-3.0-only
//! Second factors of local accounts (ADR 0032). This module stores what the control plane hands
//! it: the app's secret, already encrypted, and the SHA-256 of recovery codes. The conditions
//! that make a code single-use are in the statements, so they hold between control planes too.

use sqlx::{FromRow, PgConnection};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::tokens::hash;
use crate::{Pool, Result};

/// A person's second factor. `Debug` leaves the encrypted secret out.
#[derive(Clone, PartialEq, Eq, FromRow)]
pub struct SecondFactor {
    pub sealed: Vec<u8>,
    /// `None` while it is being set up: sign-in does not ask for it yet.
    pub confirmed_at: Option<OffsetDateTime>,
    pub recovery_codes: i64,
}

impl std::fmt::Debug for SecondFactor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SecondFactor")
            .field("sealed", &"<redacted>")
            .field("confirmed_at", &self.confirmed_at)
            .field("recovery_codes", &self.recovery_codes)
            .finish()
    }
}

pub async fn get(db: impl sqlx::PgExecutor<'_>, user_id: Uuid) -> Result<Option<SecondFactor>> {
    Ok(sqlx::query_as(
        "SELECT sealed, confirmed_at,
                (SELECT count(*) FROM recovery_codes r WHERE r.user_id = f.user_id) AS recovery_codes
         FROM second_factors f WHERE user_id = $1",
    )
    .bind(user_id)
    .fetch_optional(db)
    .await?)
}

/// Starts setting one up, or starts again. False when a confirmed one exists: it stays.
pub async fn begin_in(conn: &mut PgConnection, user_id: Uuid, sealed: &[u8]) -> Result<bool> {
    Ok(sqlx::query(
        "INSERT INTO second_factors (user_id, sealed) VALUES ($1, $2)
         ON CONFLICT (user_id) DO UPDATE SET sealed = excluded.sealed, created_at = now()
         WHERE second_factors.confirmed_at IS NULL",
    )
    .bind(user_id)
    .bind(sealed)
    .execute(conn)
    .await?
    .rows_affected()
        == 1)
}

/// The person showed a code from the app that holds `sealed`: sign-in asks from now on. False
/// when setting up was started again or finished meanwhile.
pub async fn confirm_in(
    conn: &mut PgConnection,
    user_id: Uuid,
    sealed: &[u8],
    step: i64,
    recovery_codes: &[String],
) -> Result<bool> {
    let done = sqlx::query(
        "UPDATE second_factors SET confirmed_at = now(), last_step = $3
         WHERE user_id = $1 AND sealed = $2 AND confirmed_at IS NULL",
    )
    .bind(user_id)
    .bind(sealed)
    .bind(step)
    .execute(&mut *conn)
    .await?
    .rows_affected()
        == 1;
    if done {
        for code in recovery_codes {
            sqlx::query("INSERT INTO recovery_codes (user_id, code_hash) VALUES ($1, $2)")
                .bind(user_id)
                .bind(hash(code))
                .execute(&mut *conn)
                .await?;
        }
    }
    Ok(done)
}

/// Spends the code of `step`. False when that code or a later one was used already.
pub async fn use_step_in(conn: &mut PgConnection, user_id: Uuid, step: i64) -> Result<bool> {
    Ok(sqlx::query(
        "UPDATE second_factors SET last_step = $2
         WHERE user_id = $1 AND confirmed_at IS NOT NULL AND last_step < $2",
    )
    .bind(user_id)
    .bind(step)
    .execute(conn)
    .await?
    .rows_affected()
        == 1)
}

/// Spends a recovery code. False when it is unknown or was used already.
pub async fn use_recovery_code_in(
    conn: &mut PgConnection,
    user_id: Uuid,
    code: &str,
) -> Result<bool> {
    Ok(
        sqlx::query("DELETE FROM recovery_codes WHERE user_id = $1 AND code_hash = $2")
            .bind(user_id)
            .bind(hash(code))
            .execute(conn)
            .await?
            .rows_affected()
            == 1,
    )
}

/// The same secret, encrypted for a new password.
pub async fn reseal_in(conn: &mut PgConnection, user_id: Uuid, sealed: &[u8]) -> Result<()> {
    sqlx::query("UPDATE second_factors SET sealed = $2 WHERE user_id = $1")
        .bind(user_id)
        .bind(sealed)
        .execute(conn)
        .await?;
    Ok(())
}

/// Removes it with its recovery codes; false when there was none.
pub async fn remove_in(conn: &mut PgConnection, user_id: Uuid) -> Result<bool> {
    Ok(sqlx::query("DELETE FROM second_factors WHERE user_id = $1")
        .bind(user_id)
        .execute(conn)
        .await?
        .rows_affected()
        == 1)
}

/// Whether anybody but `leaving` can sign in with a local account and a second factor.
pub async fn anyone(pool: &Pool, leaving: Option<Uuid>) -> Result<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM second_factors f
             JOIN local_credentials c ON c.user_id = f.user_id JOIN users u ON u.id = f.user_id
             WHERE f.confirmed_at IS NOT NULL AND c.password_hash IS NOT NULL
               AND u.disabled_at IS NULL AND ($1::uuid IS NULL OR u.id <> $1))",
    )
    .bind(leaving)
    .fetch_one(pool)
    .await?)
}
