// SPDX-License-Identifier: AGPL-3.0-only
//! Identity providers and platform security settings configured in the Fabric Console.

use sqlx::FromRow;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{Pool, Result};

#[derive(Debug, Clone, PartialEq, FromRow)]
pub struct ProviderRecord {
    pub id: Uuid,
    pub name: String,
    pub issuer: String,
    pub audiences: Vec<String>,
    pub client_id: Option<String>,
    pub scopes: Vec<String>,
    pub groups_claim: String,
    pub username_claim: String,
    pub mfa_amr: Vec<String>,
    pub mfa_acr: Vec<String>,
    pub authorized_parties: Vec<String>,
    pub enabled: bool,
    pub updated_at: OffsetDateTime,
    pub updated_by: String,
}

/// The editable fields of a provider.
#[derive(Debug, Clone, PartialEq)]
pub struct ProviderFields {
    pub name: String,
    pub issuer: String,
    pub audiences: Vec<String>,
    pub client_id: Option<String>,
    pub scopes: Vec<String>,
    pub groups_claim: String,
    pub username_claim: String,
    pub mfa_amr: Vec<String>,
    pub mfa_acr: Vec<String>,
    pub authorized_parties: Vec<String>,
    pub enabled: bool,
}

const COLUMNS: &str =
    "id, name, issuer, audiences, client_id, scopes, groups_claim, username_claim,
    mfa_amr, mfa_acr, authorized_parties, enabled, updated_at, updated_by";

/// How long a reading may take. The statement limit is the server's: it does not end the wait for
/// a server that is gone.
const WITHIN: std::time::Duration = std::time::Duration::from_secs(if cfg!(test) { 1 } else { 10 });

async fn in_time<T>(work: impl Future<Output = Result<T>>) -> Result<T> {
    tokio::time::timeout(WITHIN, work)
        .await
        .unwrap_or_else(|_| {
            Err(sqlx::Error::Io(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "the database did not answer within 10 s",
            ))
            .into())
        })
}

/// The identity providers, and the value of each of `keys` (`None`: never saved), or an error
/// after 10 s.
pub async fn read<const N: usize>(
    pool: &Pool,
    keys: [&str; N],
) -> Result<(Vec<ProviderRecord>, [Option<serde_json::Value>; N])> {
    in_time(async {
        let providers = list_providers(pool).await?;
        let mut values = [const { None }; N];
        for (value, key) in values.iter_mut().zip(keys) {
            *value = setting(pool, key).await?;
        }
        Ok((providers, values))
    })
    .await
}

/// Held until the transaction ends, by every change to how people sign in: what one of them found
/// (another way in remains) stays true until it commits, whichever control plane process runs it.
const CHANGE_LOCK: &str = "apelora-sign-in-settings";

/// Waits for the other changes to how people sign in, then keeps them out until `conn`'s
/// transaction ends.
pub async fn hold(conn: &mut sqlx::PgConnection) -> Result<()> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(CHANGE_LOCK)
        .execute(conn)
        .await?;
    Ok(())
}

pub async fn list_providers(pool: &Pool) -> Result<Vec<ProviderRecord>> {
    Ok(sqlx::query_as::<_, ProviderRecord>(&format!(
        "SELECT {COLUMNS} FROM identity_providers ORDER BY name"
    ))
    .fetch_all(pool)
    .await?)
}

pub async fn get_provider(
    db: impl sqlx::PgExecutor<'_>,
    id: Uuid,
) -> Result<Option<ProviderRecord>> {
    Ok(sqlx::query_as::<_, ProviderRecord>(&format!(
        "SELECT {COLUMNS} FROM identity_providers WHERE id = $1"
    ))
    .bind(id)
    .fetch_optional(db)
    .await?)
}

/// Creates (`id` none) or replaces a provider; returns its id.
pub async fn save_provider(
    db: impl sqlx::PgExecutor<'_>,
    id: Option<Uuid>,
    f: &ProviderFields,
    actor: &str,
) -> Result<Uuid> {
    let id = id.unwrap_or_else(Uuid::new_v4);
    sqlx::query(
        "INSERT INTO identity_providers (id, name, issuer, audiences, client_id, scopes, groups_claim,
             username_claim, mfa_amr, mfa_acr, authorized_parties, enabled, created_by, updated_by)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $13)
         ON CONFLICT (id) DO UPDATE SET
           name = EXCLUDED.name, issuer = EXCLUDED.issuer, audiences = EXCLUDED.audiences,
           client_id = EXCLUDED.client_id, scopes = EXCLUDED.scopes,
           groups_claim = EXCLUDED.groups_claim, username_claim = EXCLUDED.username_claim,
           mfa_amr = EXCLUDED.mfa_amr, mfa_acr = EXCLUDED.mfa_acr,
           authorized_parties = EXCLUDED.authorized_parties, enabled = EXCLUDED.enabled,
           updated_at = now(), updated_by = EXCLUDED.updated_by",
    )
    .bind(id)
    .bind(&f.name)
    .bind(&f.issuer)
    .bind(&f.audiences)
    .bind(&f.client_id)
    .bind(&f.scopes)
    .bind(&f.groups_claim)
    .bind(&f.username_claim)
    .bind(&f.mfa_amr)
    .bind(&f.mfa_acr)
    .bind(&f.authorized_parties)
    .bind(f.enabled)
    .bind(actor)
    .execute(db)
    .await?;
    Ok(id)
}

pub async fn delete_provider(db: impl sqlx::PgExecutor<'_>, id: Uuid) -> Result<bool> {
    Ok(sqlx::query("DELETE FROM identity_providers WHERE id = $1")
        .bind(id)
        .execute(db)
        .await?
        .rows_affected()
        > 0)
}

/// A listener that wakes when a transaction that changed an identity provider or a platform
/// setting commits (migration 0053), on its own connection from `pool`. It answers `None` when
/// that connection is lost, and then has to be made again: what changed meanwhile is not told.
pub async fn listen_for_changes(pool: &Pool) -> Result<sqlx::postgres::PgListener> {
    in_time(async {
        let mut l = sqlx::postgres::PgListener::connect_with(pool).await?;
        l.eager_reconnect(false);
        l.listen("apelora_sign_in_settings").await?;
        Ok(l)
    })
    .await
}

/// A platform setting's value, if one was saved.
pub async fn setting(pool: &Pool, key: &str) -> Result<Option<serde_json::Value>> {
    Ok(sqlx::query_scalar::<_, serde_json::Value>(
        "SELECT value FROM platform_settings WHERE key = $1",
    )
    .bind(key)
    .fetch_optional(pool)
    .await?)
}

pub async fn set_setting(
    db: impl sqlx::PgExecutor<'_>,
    key: &str,
    value: &serde_json::Value,
    actor: &str,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO platform_settings (key, value, updated_by) VALUES ($1, $2, $3)
         ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value, updated_at = now(), updated_by = EXCLUDED.updated_by",
    )
    .bind(key)
    .bind(value)
    .bind(actor)
    .execute(db)
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    async fn a_reading_the_database_does_not_answer_ends(pool: Pool) {
        let mut tx = pool.begin().await.expect("begin");
        sqlx::query("LOCK TABLE platform_settings")
            .execute(&mut *tx)
            .await
            .expect("lock");
        let e = tokio::time::timeout(std::time::Duration::from_secs(5), read(&pool, ["a"]))
            .await
            .expect("ends by itself")
            .expect_err("nothing was read");
        assert!(e.to_string().contains("did not answer"), "{e}");
    }
}
