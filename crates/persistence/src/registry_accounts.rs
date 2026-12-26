// SPDX-License-Identifier: AGPL-3.0-only
//! Accounts of organisations at container registries (ADR 0035). The password is sealed like a
//! secret of an application ([`crate::secrets`]), together with the address it is for: a row
//! whose address was changed in the database does not send the password there.

use apelora_auth::AccessFilter;
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, PgConnection};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::Result;
use crate::secrets::{Keys, Owner, Place, SealError, Sealed, Value};

/// What may be shown about an account.
#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
pub struct Listed {
    pub id: Uuid,
    pub organization_id: Uuid,
    /// The registry, as `https://host[:port]`.
    pub server: String,
    pub username: String,
    pub version: i32,
    pub updated_at: OffsetDateTime,
    /// Who set this password: a stable id, and the name they had then.
    pub updated_by: String,
    pub updated_by_name: String,
}

const LISTED: &str =
    "id, organization_id, server, username, version, updated_at, updated_by, updated_by_name";

/// An account in clear, on its way to its registry. Prints without its password.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Account {
    pub server: String,
    pub username: String,
    pub password: String,
}

impl std::fmt::Debug for Account {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Account")
            .field("server", &self.server)
            .field("username", &self.username)
            .finish_non_exhaustive()
    }
}

/// An account as it is stored.
#[derive(Debug, Clone)]
pub struct Stored {
    /// The organisation's name, to say whose account it is.
    pub organization: String,
    server: String,
    place: Place,
    sealed: Sealed,
}

impl Stored {
    pub fn open(&self, keys: &Keys) -> std::result::Result<Account, SealError> {
        let value = keys.open(&self.place, &self.sealed)?;
        serde_json::from_slice::<Account>(&value.0)
            .ok()
            .filter(|a| a.server == self.server)
            .ok_or(SealError::Damaged)
    }
}

/// An organisation's accounts by registry.
pub async fn list(db: impl sqlx::PgExecutor<'_>, organization: Uuid) -> Result<Vec<Listed>> {
    Ok(sqlx::query_as(&format!(
        "SELECT {LISTED} FROM registry_accounts WHERE organization_id = $1 ORDER BY server"
    ))
    .bind(organization)
    .fetch_all(db)
    .await?)
}

/// Sets an organisation's account at a registry, or replaces it. Run it in the transaction that
/// writes the audit entry. Two callers who set the same one follow one another.
pub async fn set_in(
    conn: &mut PgConnection,
    keys: &Keys,
    organization: Uuid,
    account: &Account,
    (by, by_name): (&str, &str),
) -> Result<std::result::Result<Listed, SealError>> {
    // The organisation's row is the lock: a new account has no row of its own to hold yet.
    sqlx::query("SELECT 1 FROM organizations WHERE id = $1 FOR UPDATE")
        .bind(organization)
        .fetch_optional(&mut *conn)
        .await?;
    let now: Option<(Uuid, i32)> = sqlx::query_as(
        "SELECT id, version FROM registry_accounts WHERE organization_id = $1 AND server = $2",
    )
    .bind(organization)
    .bind(&account.server)
    .fetch_optional(&mut *conn)
    .await?;
    let place = Place {
        owner: Owner::Organization(organization),
        secret: now.map_or_else(Uuid::new_v4, |(id, _)| id),
        version: now.map_or(1, |(_, v)| v + 1),
    };
    let Ok(clear) = serde_json::to_vec(account) else {
        return Ok(Err(SealError::Unavailable));
    };
    let s = match keys.seal(&place, &Value(clear)) {
        Ok(s) => s,
        Err(e) => return Ok(Err(e)),
    };
    Ok(Ok(sqlx::query_as(&format!(
        "INSERT INTO registry_accounts
             (id, organization_id, server, username, version, key_id, wrapped_key, sealed, updated_by, updated_by_name)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
         ON CONFLICT (id) DO UPDATE SET username = excluded.username, version = excluded.version,
             key_id = excluded.key_id, wrapped_key = excluded.wrapped_key, sealed = excluded.sealed,
             updated_by = excluded.updated_by, updated_by_name = excluded.updated_by_name,
             updated_at = now()
         RETURNING {LISTED}"
    ))
    .bind(place.secret)
    .bind(organization)
    .bind(&account.server)
    .bind(&account.username)
    .bind(place.version)
    .bind(&s.key_id)
    .bind(&s.wrapped_key)
    .bind(&s.sealed)
    .bind(by)
    .bind(by_name)
    .fetch_one(conn)
    .await?))
}

/// Removes an account of the organisation; `None` when it has none with this id.
pub async fn remove_in(
    conn: &mut PgConnection,
    organization: Uuid,
    id: Uuid,
) -> Result<Option<Listed>> {
    Ok(sqlx::query_as(&format!(
        "DELETE FROM registry_accounts WHERE organization_id = $1 AND id = $2 RETURNING {LISTED}"
    ))
    .bind(organization)
    .bind(id)
    .fetch_optional(conn)
    .await?)
}

#[derive(FromRow)]
struct Row {
    id: Uuid,
    organization_id: Uuid,
    organization: String,
    server: String,
    version: i32,
    key_id: String,
    wrapped_key: Vec<u8>,
    sealed: Vec<u8>,
}

impl From<Row> for Stored {
    fn from(r: Row) -> Self {
        Self {
            organization: r.organization,
            server: r.server,
            place: Place {
                owner: Owner::Organization(r.organization_id),
                secret: r.id,
                version: r.version,
            },
            sealed: Sealed {
                key_id: r.key_id,
                wrapped_key: r.wrapped_key,
                sealed: r.sealed,
            },
        }
    }
}

const STORED: &str = "SELECT r.id, r.organization_id, o.name AS organization, r.server, r.version,
        r.key_id, r.wrapped_key, r.sealed
     FROM registry_accounts r JOIN organizations o ON o.id = r.organization_id";

/// The account with which images of `server` are fetched for an application: its organisation's.
pub async fn of_application(
    db: impl sqlx::PgExecutor<'_>,
    application: &str,
    server: &str,
) -> Result<Option<Stored>> {
    let row: Option<Row> = sqlx::query_as(&format!(
        "{STORED} JOIN projects p ON p.organization_id = o.id
         JOIN applications a ON a.project_id = p.id
         WHERE a.name = $1 AND r.server = $2"
    ))
    .bind(application)
    .bind(server)
    .fetch_optional(db)
    .await?;
    Ok(row.map(Into::into))
}

/// The account of one organisation at `server`.
pub async fn of_organization(
    db: impl sqlx::PgExecutor<'_>,
    organization: Uuid,
    server: &str,
) -> Result<Option<Stored>> {
    let row: Option<Row> = sqlx::query_as(&format!("{STORED} WHERE o.id = $1 AND r.server = $2"))
        .bind(organization)
        .bind(server)
        .fetch_optional(db)
        .await?;
    Ok(row.map(Into::into))
}

/// The accounts at `server` of the organisations in which `f` reaches anything, by organisation:
/// the first `most`.
pub async fn reachable(
    db: impl sqlx::PgExecutor<'_>,
    f: &AccessFilter,
    server: &str,
    most: i64,
) -> Result<Vec<Stored>> {
    let (organizations, projects, applications) = crate::identity::arrays(f);
    let rows: Vec<Row> = sqlx::query_as(&format!(
        "{STORED} WHERE r.server = $1 AND ($2 OR o.id = ANY($3)
             OR EXISTS (SELECT 1 FROM projects p WHERE p.organization_id = o.id AND p.id = ANY($4))
             OR EXISTS (SELECT 1 FROM applications a JOIN projects p ON p.id = a.project_id
                        WHERE p.organization_id = o.id AND a.id = ANY($5)))
         ORDER BY o.slug LIMIT $6"
    ))
    .bind(server)
    .bind(crate::identity::all(f))
    .bind(organizations)
    .bind(projects)
    .bind(applications)
    .bind(most)
    .fetch_all(db)
    .await?;
    Ok(rows.into_iter().map(Into::into).collect())
}

#[cfg(test)]
#[path = "registry_accounts_tests.rs"]
mod tests;
