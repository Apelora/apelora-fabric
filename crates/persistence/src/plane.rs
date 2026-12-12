// SPDX-License-Identifier: AGPL-3.0-only
//! This plane's identity: its id and epoch (migration 0042, ADR 0027). The worker compares them
//! with the record it keeps in Incus; `apelora-control-plane plane advance` raises the epoch.

use sqlx::FromRow;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{Pool, Result};

/// The one row of `plane`.
#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
pub struct PlaneRow {
    pub id: Uuid,
    pub epoch: i64,
    /// Set in a database restored from a backup until `plane advance` runs: the worker changes
    /// nothing in Incus while it is.
    pub advance_required: bool,
    pub advanced_at: Option<OffsetDateTime>,
    pub advanced_by: Option<String>,
}

const COLUMNS: &str = "id, epoch, advance_required, advanced_at, advanced_by";

/// This plane's identity.
pub async fn get(pool: &Pool) -> Result<PlaneRow> {
    Ok(
        sqlx::query_as::<_, PlaneRow>(&format!("SELECT {COLUMNS} FROM plane"))
            .fetch_one(pool)
            .await?,
    )
}

/// This plane's identity, its row locked until the transaction ends (`plane advance`).
pub async fn lock(conn: &mut sqlx::PgConnection) -> Result<PlaneRow> {
    Ok(
        sqlx::query_as::<_, PlaneRow>(&format!("SELECT {COLUMNS} FROM plane FOR UPDATE"))
            .fetch_one(conn)
            .await?,
    )
}

/// Sets the epoch, clears `advance_required` and records who did it. The id never changes.
pub async fn advance(conn: &mut sqlx::PgConnection, epoch: i64, by: &str) -> Result<PlaneRow> {
    Ok(sqlx::query_as::<_, PlaneRow>(&format!(
        "UPDATE plane SET epoch = $1, advance_required = false, advanced_at = now(), advanced_by = $2
         RETURNING {COLUMNS}"
    ))
    .bind(epoch)
    .bind(by)
    .fetch_one(conn)
    .await?)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A new database has one plane row: a random id, epoch 1, nothing to advance.
    #[sqlx::test(migrator = "crate::MIGRATOR")]
    async fn a_new_database_has_one_plane_at_epoch_one(pool: Pool) {
        let row = get(&pool).await.expect("row");
        assert_eq!(row.epoch, 1);
        assert!(!row.advance_required);
        assert_ne!(row.id, Uuid::nil());
        let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM plane")
            .fetch_one(&pool)
            .await
            .expect("count");
        assert_eq!(rows, 1);
        // A second row is refused: there is one plane per database.
        assert!(
            sqlx::query("INSERT INTO plane DEFAULT VALUES")
                .execute(&pool)
                .await
                .is_err()
        );
    }

    /// Advancing sets the epoch, clears the restore flag and records who did it.
    #[sqlx::test(migrator = "crate::MIGRATOR")]
    async fn advancing_sets_the_epoch_and_clears_the_restore_flag(pool: Pool) {
        sqlx::query("UPDATE plane SET advance_required = true")
            .execute(&pool)
            .await
            .expect("flag");
        let before = get(&pool).await.expect("row");
        let mut tx = crate::begin(&pool).await.expect("tx");
        let locked = lock(&mut tx).await.expect("lock");
        assert_eq!(locked, before);
        let after = advance(&mut tx, 3, "cli:ada").await.expect("advance");
        crate::commit(tx).await.expect("commit");
        assert_eq!(after.id, before.id);
        assert_eq!(after.epoch, 3);
        assert!(!after.advance_required);
        assert_eq!(after.advanced_by.as_deref(), Some("cli:ada"));
        assert!(after.advanced_at.is_some());
        assert_eq!(get(&pool).await.expect("row"), after);
    }
}
