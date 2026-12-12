// SPDX-License-Identifier: AGPL-3.0-only
//! Volume backups exported out of the cluster, encrypted (ADR 0028). Written by the worker when
//! an export is complete, read by the API and by the import that checks a decrypted archive
//! against what was recorded here.

use sqlx::FromRow;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{Pool, Result};

/// One export, as recorded when its files were complete.
#[derive(Debug, Clone, PartialEq, FromRow)]
pub struct ExportRecord {
    /// The `volume.export` job's id.
    pub id: Uuid,
    /// The application's name.
    pub application: String,
    pub project: String,
    pub module: String,
    /// The volume (Incus name) and the backup copy that was exported.
    pub source: String,
    pub backup: String,
    pub backup_taken_at: OffsetDateTime,
    pub size_mib: i32,
    /// `directory` or `object-store`.
    pub target: String,
    /// The encrypted file's path under the export directory, or its object key in the bucket.
    pub location: String,
    /// The bucket, for an object store.
    pub bucket: Option<String>,
    /// The version the object store gave the encrypted object.
    pub object_version: Option<String>,
    /// When the object's write-once retention ends, for an object store.
    pub retain_until: Option<OffsetDateTime>,
    pub archive_bytes: i64,
    pub archive_sha256: String,
    pub encrypted_bytes: i64,
    pub encrypted_sha256: String,
    pub recipients: Vec<String>,
    pub scheduled: bool,
    pub created_at: OffsetDateTime,
    pub pruned_at: Option<OffsetDateTime>,
}

pub struct NewExport<'a> {
    pub id: Uuid,
    pub application: &'a str,
    pub project: &'a str,
    pub module: &'a str,
    pub source: &'a str,
    pub backup: &'a str,
    pub backup_taken_at: OffsetDateTime,
    pub size_mib: u32,
    /// `directory` or `object-store`.
    pub target: &'a str,
    pub location: &'a str,
    pub bucket: Option<&'a str>,
    pub object_version: Option<&'a str>,
    pub retain_until: Option<OffsetDateTime>,
    pub archive_bytes: u64,
    pub archive_sha256: &'a str,
    pub encrypted_bytes: u64,
    pub encrypted_sha256: &'a str,
    pub recipients: &'a [String],
    pub scheduled: bool,
}

/// Records a complete export. A second record with the same id changes nothing, so a retried
/// attempt that finds its record is harmless. Takes a pool or a transaction, so the row and its
/// audit commit together.
pub async fn record_export(db: impl sqlx::PgExecutor<'_>, e: &NewExport<'_>) -> Result<bool> {
    Ok(sqlx::query(
        "INSERT INTO volume_exports (id, application_id, project, module, source, backup,
                                     backup_taken_at, size_mib, location, archive_bytes,
                                     archive_sha256, encrypted_bytes, encrypted_sha256,
                                     recipients, scheduled, target, bucket, object_version,
                                     retain_until)
         SELECT $1, a.id, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17,
                $18, $19
         FROM applications a WHERE a.name = $2
         ON CONFLICT (id) DO NOTHING",
    )
    .bind(e.id)
    .bind(e.application)
    .bind(e.project)
    .bind(e.module)
    .bind(e.source)
    .bind(e.backup)
    .bind(e.backup_taken_at)
    .bind(i32::try_from(e.size_mib).unwrap_or(i32::MAX))
    .bind(e.location)
    .bind(i64::try_from(e.archive_bytes).unwrap_or(i64::MAX))
    .bind(e.archive_sha256)
    .bind(i64::try_from(e.encrypted_bytes).unwrap_or(i64::MAX))
    .bind(e.encrypted_sha256)
    .bind(e.recipients)
    .bind(e.scheduled)
    .bind(e.target)
    .bind(e.bucket)
    .bind(e.object_version)
    .bind(e.retain_until)
    .execute(db)
    .await?
    .rows_affected()
        > 0)
}

const COLUMNS: &str = "e.id, a.name AS application, e.project, e.module, e.source, e.backup,
    e.backup_taken_at, e.size_mib, e.target, e.location, e.archive_bytes, e.archive_sha256,
    e.encrypted_bytes, e.encrypted_sha256, e.recipients, e.scheduled, e.created_at, e.pruned_at,
    e.bucket, e.object_version, e.retain_until";

/// The exports of one of the application's volumes, oldest first.
pub async fn volume_exports(
    pool: &Pool,
    application: &str,
    source: &str,
) -> Result<Vec<ExportRecord>> {
    Ok(sqlx::query_as::<_, ExportRecord>(&format!(
        "SELECT {COLUMNS} FROM volume_exports e JOIN applications a ON a.id = e.application_id
         WHERE a.name = $1 AND e.source = $2 ORDER BY e.created_at, e.id"
    ))
    .bind(application)
    .bind(source)
    .fetch_all(pool)
    .await?)
}

/// One export, by its id.
pub async fn export_record(pool: &Pool, id: Uuid) -> Result<Option<ExportRecord>> {
    Ok(sqlx::query_as::<_, ExportRecord>(&format!(
        "SELECT {COLUMNS} FROM volume_exports e JOIN applications a ON a.id = e.application_id
         WHERE e.id = $1"
    ))
    .bind(id)
    .fetch_optional(pool)
    .await?)
}

/// Marks an export's files as deleted by retention; the row stays. `false` when it was already.
pub async fn mark_export_pruned(db: impl sqlx::PgExecutor<'_>, id: Uuid) -> Result<bool> {
    Ok(sqlx::query(
        "UPDATE volume_exports SET pruned_at = now() WHERE id = $1 AND pruned_at IS NULL",
    )
    .bind(id)
    .execute(db)
    .await?
    .rows_affected()
        > 0)
}

/// The backup copy a `volume.import` job made from `export`, if it made one.
pub async fn backup_imported_from(
    pool: &Pool,
    export: Uuid,
) -> Result<Option<crate::BackupRecord>> {
    Ok(sqlx::query_as::<_, crate::BackupRecord>(
        "SELECT b.id, b.project, b.source, b.snapshot, b.name, b.storage_pool, b.member,
                b.size_mib, b.scheduled, b.created_at, b.before_restore, b.imported_from
         FROM volume_backups b WHERE b.imported_from = $1 ORDER BY b.created_at DESC LIMIT 1",
    )
    .bind(export)
    .fetch_optional(pool)
    .await?)
}

/// The application's id, by name; `None` when there is no such application.
pub async fn application_id(pool: &Pool, name: &str) -> Result<Option<Uuid>> {
    Ok(
        sqlx::query_scalar::<_, Uuid>("SELECT id FROM applications WHERE name = $1")
            .bind(name)
            .fetch_optional(pool)
            .await?,
    )
}
