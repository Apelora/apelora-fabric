// SPDX-License-Identifier: AGPL-3.0-only
//! Secrets of applications (ADR 0033): envelope encryption, the key file, and the table that
//! holds what is sealed. The control plane seals, the worker opens. Values are never logged:
//! [`Value`] and [`Keys`] print as redacted.

use std::path::Path;

use aws_lc_rs::aead::{AES_256_GCM, Aad, LessSafeKey, NONCE_LEN, Nonce, UnboundKey};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use sha2::{Digest, Sha256};
use sqlx::{FromRow, PgConnection};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::Result;

const KEY_LEN: usize = 32;
/// The largest value: passwords, keys and small certificates, not files.
pub const MAX_VALUE: usize = 16 * 1024;

/// A secret in clear, on its way in or out.
pub struct Value(pub Vec<u8>);

impl std::fmt::Debug for Value {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("<redacted>")
    }
}

/// Why a secret could not be sealed or opened. Never says anything about its value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SealError {
    /// No key in the key file has the id the secret was sealed with.
    UnknownKey(String),
    /// The row was changed, moved or cut, or the key is not the one its id says.
    Damaged,
    /// The system gave no random numbers, or refused a key.
    Unavailable,
}

impl std::fmt::Display for SealError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnknownKey(id) => write!(
                f,
                "the key file does not hold key {id}, which this secret was sealed with"
            ),
            Self::Damaged => f.write_str("the stored secret is damaged and does not open"),
            Self::Unavailable => f.write_str("encryption is not available on this host"),
        }
    }
}

impl std::error::Error for SealError {}

struct Key {
    id: String,
    key: LessSafeKey,
}

/// The keys of the key file. The first seals, every one opens.
pub struct Keys(Vec<Key>);

impl std::fmt::Debug for Keys {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list()
            .entries(self.0.iter().map(|k| &k.id))
            .finish()
    }
}

/// A secret as it is stored.
#[derive(Clone, PartialEq, Eq)]
pub struct Sealed {
    pub key_id: String,
    pub wrapped_key: Vec<u8>,
    pub sealed: Vec<u8>,
}

impl std::fmt::Debug for Sealed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Sealed")
            .field("key_id", &self.key_id)
            .finish_non_exhaustive()
    }
}

/// Whose secret it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Owner {
    Application(Uuid),
    /// An organisation's account at a registry ([`crate::registry_accounts`]).
    Organization(Uuid),
}

/// Where a secret belongs. It is part of what is authenticated, so a row that was copied to
/// another owner, name, version or table does not open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Place {
    pub owner: Owner,
    pub secret: Uuid,
    pub version: i32,
}

impl Place {
    fn aad(&self, part: u8) -> Vec<u8> {
        let (kind, id) = match self.owner {
            Owner::Application(id) => (0, id),
            Owner::Organization(id) => (0x10, id),
        };
        let mut out = vec![part | kind];
        out.extend_from_slice(id.as_bytes());
        out.extend_from_slice(self.secret.as_bytes());
        out.extend_from_slice(&self.version.to_be_bytes());
        out
    }
}

const DATA_KEY: u8 = 1;
const DATA: u8 = 2;

fn aes(bytes: &[u8]) -> std::result::Result<LessSafeKey, SealError> {
    UnboundKey::new(&AES_256_GCM, bytes)
        .map(LessSafeKey::new)
        .map_err(|_| SealError::Unavailable)
}

/// A random nonce, then the data under AES-256-GCM.
fn encrypt(key: &LessSafeKey, aad: &[u8], data: &[u8]) -> std::result::Result<Vec<u8>, SealError> {
    let mut nonce = [0_u8; NONCE_LEN];
    getrandom::fill(&mut nonce).map_err(|_| SealError::Unavailable)?;
    let mut body = data.to_vec();
    key.seal_in_place_append_tag(
        Nonce::assume_unique_for_key(nonce),
        Aad::from(aad),
        &mut body,
    )
    .map_err(|_| SealError::Unavailable)?;
    Ok([&nonce[..], &body[..]].concat())
}

fn decrypt(key: &LessSafeKey, aad: &[u8], data: &[u8]) -> std::result::Result<Vec<u8>, SealError> {
    let (nonce, body) = data
        .split_first_chunk::<NONCE_LEN>()
        .ok_or(SealError::Damaged)?;
    let mut body = body.to_vec();
    let len = key
        .open_in_place(
            Nonce::assume_unique_for_key(*nonce),
            Aad::from(aad),
            &mut body,
        )
        .map_err(|_| SealError::Damaged)?
        .len();
    body.truncate(len);
    Ok(body)
}

impl Keys {
    /// Reads a key file: one key of 32 bytes in base64 on each line. Empty lines and lines that
    /// start with `#` are left out. Errors name the line, never what is on it.
    pub fn parse(text: &str) -> std::result::Result<Self, String> {
        let mut keys: Vec<Key> = Vec::new();
        for (n, line) in text.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let bytes = STANDARD
                .decode(line)
                .ok()
                .filter(|b| b.len() == KEY_LEN)
                .ok_or_else(|| format!("line {} is not a key of 32 bytes in base64", n + 1))?;
            let id: String = Sha256::digest(&bytes)
                .iter()
                .take(8)
                .map(|b| format!("{b:02x}"))
                .collect();
            if keys.iter().any(|k| k.id == id) {
                return Err(format!("line {} repeats a key", n + 1));
            }
            let key = aes(&bytes).map_err(|e| e.to_string())?;
            keys.push(Key { id, key });
        }
        if keys.is_empty() {
            return Err("it holds no key".into());
        }
        Ok(Self(keys))
    }

    /// Reads the key file at `path`. One that every user of the host can read is refused.
    pub fn load(path: &Path) -> std::result::Result<Self, String> {
        let at = path.display();
        let meta = std::fs::metadata(path).map_err(|e| format!("key file {at}: {e}"))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            if meta.permissions().mode() & 0o007 != 0 {
                return Err(format!(
                    "key file {at}: every user of this host can use it; run chmod o= on it"
                ));
            }
        }
        if meta.len() > 64 * 1024 {
            return Err(format!("key file {at}: too large to be a key file"));
        }
        let text = std::fs::read_to_string(path).map_err(|e| format!("key file {at}: {e}"))?;
        Self::parse(&text).map_err(|e| format!("key file {at}: {e}"))
    }

    /// The id of the key that seals now.
    pub fn current(&self) -> &str {
        &self.0[0].id
    }

    pub fn seal(&self, place: &Place, value: &Value) -> std::result::Result<Sealed, SealError> {
        let mut data_key = [0_u8; KEY_LEN];
        getrandom::fill(&mut data_key).map_err(|_| SealError::Unavailable)?;
        let wrap = &self.0[0];
        Ok(Sealed {
            key_id: wrap.id.clone(),
            wrapped_key: encrypt(&wrap.key, &place.aad(DATA_KEY), &data_key)?,
            sealed: encrypt(&aes(&data_key)?, &place.aad(DATA), &value.0)?,
        })
    }

    pub fn open(&self, place: &Place, s: &Sealed) -> std::result::Result<Value, SealError> {
        let wrap = self
            .0
            .iter()
            .find(|k| k.id == s.key_id)
            .ok_or_else(|| SealError::UnknownKey(s.key_id.clone()))?;
        let data_key = decrypt(&wrap.key, &place.aad(DATA_KEY), &s.wrapped_key)?;
        decrypt(&aes(&data_key)?, &place.aad(DATA), &s.sealed).map(Value)
    }
}

/// Whether `name` can name a secret. It never becomes a path.
pub fn valid_name(name: &str) -> bool {
    let plain = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit();
    name.len() <= 63
        && name.starts_with(plain)
        && name.chars().all(|c| plain(c) || "._-".contains(c))
}

/// What may be shown about a secret.
#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
pub struct Listed {
    pub id: Uuid,
    pub name: String,
    pub version: i32,
    pub key_id: String,
    pub created_at: OffsetDateTime,
    pub updated_at: OffsetDateTime,
    /// Who set this version: a stable id, and the name they had then.
    pub updated_by: String,
    pub updated_by_name: String,
    /// Another one each time a value is set, and says nothing about it: from its wrapped key, which
    /// is random.
    tag: String,
}

impl Listed {
    /// Which value this is, for an instance's record. The version alone is not enough: a secret
    /// that was removed and set again counts from one, and so does one set after an older copy of
    /// the database was restored.
    pub fn stamp(&self) -> String {
        format!("{}-{}", self.version, self.tag)
    }
}

const LISTED: &str =
    "id, name, version, key_id, created_at, updated_at, updated_by, updated_by_name,
     left(encode(sha256(wrapped_key), 'hex'), 12) AS tag";

/// An application's secrets by name, without anything of their values.
pub async fn list(db: impl sqlx::PgExecutor<'_>, application: Uuid) -> Result<Vec<Listed>> {
    Ok(sqlx::query_as(&format!(
        "SELECT {LISTED} FROM application_secrets WHERE application_id = $1 ORDER BY name"
    ))
    .bind(application)
    .fetch_all(db)
    .await?)
}

/// The secrets that `keys` would not seal the same way now: sealed with an older key of the file, or
/// with one that the file does not hold and which therefore do not open. Each as
/// `application/secret`, or `organisation: account at <registry>`, in order.
pub async fn sealed_with_other_keys(
    db: impl sqlx::PgExecutor<'_>,
    keys: &Keys,
) -> Result<(Vec<String>, Vec<String>)> {
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT a.name || '/' || s.name, s.key_id FROM application_secrets s
         JOIN applications a ON a.id = s.application_id
         WHERE s.key_id <> $1
         UNION ALL
         SELECT o.slug || ': account at ' || r.server, r.key_id FROM registry_accounts r
         JOIN organizations o ON o.id = r.organization_id
         WHERE r.key_id <> $1 ORDER BY 1",
    )
    .bind(keys.current())
    .fetch_all(db)
    .await?;
    let (older, lost): (Vec<_>, Vec<_>) = rows
        .into_iter()
        .partition(|(_, id)| keys.0.iter().any(|k| k.id == *id));
    let names = |v: Vec<(String, String)>| v.into_iter().map(|(n, _)| n).collect();
    Ok((names(older), names(lost)))
}

/// Who sets a secret, and whether they mean to replace one that is there.
#[derive(Debug, Clone, Copy)]
pub struct Write<'a> {
    /// A stable id, and the name to show for it.
    pub by: &'a str,
    pub by_name: &'a str,
    pub replace: bool,
}

/// What [`set_in`] did, or why not.
#[derive(Debug)]
pub enum Set {
    Done(Listed),
    /// The name is taken and the caller asked not to replace it.
    Exists,
    Seal(SealError),
}

/// Sets a secret, or replaces its value with the next version. Run it in the transaction that
/// writes the audit entry. Two callers who set the same name follow one another.
pub async fn set_in(
    conn: &mut PgConnection,
    keys: &Keys,
    application: Uuid,
    name: &str,
    value: &Value,
    write: &Write<'_>,
) -> Result<Set> {
    // The application's row is the lock: a new name has no row of its own to hold yet.
    sqlx::query("SELECT 1 FROM applications WHERE id = $1 FOR UPDATE")
        .bind(application)
        .fetch_optional(&mut *conn)
        .await?;
    let now: Option<(Uuid, i32)> = sqlx::query_as(
        "SELECT id, version FROM application_secrets WHERE application_id = $1 AND name = $2",
    )
    .bind(application)
    .bind(name)
    .fetch_optional(&mut *conn)
    .await?;
    if now.is_some() && !write.replace {
        return Ok(Set::Exists);
    }
    let place = Place {
        owner: Owner::Application(application),
        secret: now.map_or_else(Uuid::new_v4, |(id, _)| id),
        version: now.map_or(1, |(_, v)| v + 1),
    };
    let s = match keys.seal(&place, value) {
        Ok(s) => s,
        Err(e) => return Ok(Set::Seal(e)),
    };
    Ok(Set::Done(
        sqlx::query_as(&format!(
            "INSERT INTO application_secrets
                 (id, application_id, name, version, key_id, wrapped_key, sealed, updated_by, updated_by_name)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
             ON CONFLICT (id) DO UPDATE SET version = excluded.version, key_id = excluded.key_id,
                 wrapped_key = excluded.wrapped_key, sealed = excluded.sealed,
                 updated_by = excluded.updated_by, updated_by_name = excluded.updated_by_name,
                 updated_at = now()
             RETURNING {LISTED}"
        ))
        .bind(place.secret)
        .bind(application)
        .bind(name)
        .bind(place.version)
        .bind(&s.key_id)
        .bind(&s.wrapped_key)
        .bind(&s.sealed)
        .bind(write.by)
        .bind(write.by_name)
        .fetch_one(conn)
        .await?,
    ))
}

/// Removes a secret; false when there was none.
pub async fn remove_in(conn: &mut PgConnection, application: Uuid, name: &str) -> Result<bool> {
    Ok(
        sqlx::query("DELETE FROM application_secrets WHERE application_id = $1 AND name = $2")
            .bind(application)
            .bind(name)
            .execute(conn)
            .await?
            .rows_affected()
            == 1,
    )
}

/// The newest version of a secret, still sealed, for the worker that delivers it.
pub async fn sealed(
    db: impl sqlx::PgExecutor<'_>,
    application: Uuid,
    name: &str,
) -> Result<Option<(Place, Sealed)>> {
    type Row = (Uuid, i32, String, Vec<u8>, Vec<u8>);
    let row: Option<Row> = sqlx::query_as(
        "SELECT id, version, key_id, wrapped_key, sealed FROM application_secrets
         WHERE application_id = $1 AND name = $2",
    )
    .bind(application)
    .bind(name)
    .fetch_optional(db)
    .await?;
    Ok(row.map(|(secret, version, key_id, wrapped_key, sealed)| {
        (
            Place {
                owner: Owner::Application(application),
                secret,
                version,
            },
            Sealed {
                key_id,
                wrapped_key,
                sealed,
            },
        )
    }))
}

// Beside this file and not in a `secrets/` folder, which `.gitignore` leaves out.
#[cfg(test)]
#[path = "secrets_tests.rs"]
mod tests;
