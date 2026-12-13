// SPDX-License-Identifier: AGPL-3.0-only
//! Volume backups exported out of the cluster, encrypted, and imported back (ADR 0028): the
//! list of a volume's exports, an export of one of its backups, and an import of an export as a
//! new backup of the volume. The worker does the work (`volume.export`, `volume.import`); these
//! routes check, queue the job and write its audit row in one transaction.

use super::extract::Path;
use axum::extract::State;
use axum::extract::rejection::JsonRejection;
use axum::http::{HeaderMap, StatusCode};
use axum::{Extension, Json};
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa::{IntoParams, ToSchema};
use uuid::Uuid;

use super::admin::rfc3339;
use super::authz::{allow, guard_on};
use super::deploy::{JobAccepted, bad_request, store};
use super::manage::load;
use super::storage::{no_backup_pool, not_found, queue, recorded};
use super::{ApiError, AppState, ErrorBody, Principal};

type Res<T> = Result<T, ApiError>;

/// One export of a volume's backup, as the worker recorded it when its files were complete.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct VolumeExportItem {
    /// The export's id (the job that made it).
    pub id: Uuid,
    /// The backup copy that was exported (Incus name).
    pub backup: String,
    /// When that backup was taken (RFC 3339): the data is as it was then.
    pub backup_taken_at: String,
    /// When the export was written (RFC 3339).
    pub exported_at: String,
    /// Where it went: `directory` or `object-store`.
    pub target: String,
    /// The encrypted file, relative to the export directory, or its object key in the bucket;
    /// its checksum and manifest are beside it, with `.sha256` and `.json` added. Type its last
    /// part to import it.
    pub file: String,
    /// The bucket, for an export to an object store.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bucket: Option<String>,
    /// The version the object store gave the encrypted object: download this one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version_id: Option<String>,
    /// When the object store's write-once retention of the export ends (RFC 3339); until then
    /// nobody can delete or change it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retain_until: Option<String>,
    /// The archive's size before encryption, in bytes.
    pub archive_bytes: i64,
    /// SHA-256 of the archive before encryption: an import checks the decrypted file against it.
    pub archive_sha256: String,
    /// The encrypted file's size in bytes.
    pub encrypted_bytes: i64,
    /// SHA-256 of the encrypted file, as in its `.sha256` file.
    pub encrypted_sha256: String,
    /// The public age recipients it was encrypted to.
    pub recipients: Vec<String>,
    /// Exported after a scheduled backup, not on request.
    pub scheduled: bool,
    /// When retention deleted its files from the directory (RFC 3339); absent while they are kept.
    pub pruned_at: Option<String>,
}

/// A volume's exports.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct VolumeExportList {
    /// Exports are configured (`APELORA_EXPORT_DIR` or `APELORA_EXPORT_STORE_URL`); without
    /// them backups cannot be exported.
    pub configured: bool,
    /// Where new exports go when configured: `directory` or `object-store`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    /// For an object store: how many days each new export is kept write-once.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retain_days: Option<u32>,
    /// Oldest first.
    pub items: Vec<VolumeExportItem>,
}

#[derive(Deserialize, IntoParams)]
pub(super) struct BackupPath {
    /// Application name.
    name: String,
    /// The volume's Incus name.
    volume: String,
    /// The backup's Incus name.
    backup: String,
}

#[derive(Deserialize, IntoParams)]
pub(super) struct ExportPath {
    /// Application name.
    name: String,
    /// The volume's Incus name.
    volume: String,
    /// The export's id.
    export: Uuid,
}

/// What an approval of an export or an import names (`volume.export` or `volume.import` on
/// `volume:<application>/<volume>/<backup or export id>`): the application first, so the request
/// and its decision are judged on the application ([`approval_resource`]), and one backup or one
/// export, so an approval is spent on that one only.
pub(super) fn approval_target(application: &str, volume: &str, item: &str) -> String {
    format!("volume:{application}/{volume}/{item}")
}

/// The application an approval of an export or an import is asked for and decided on, read from
/// its target (`volume:<application>/<volume>/<backup or export id>`). `None` for a target of
/// another shape or an application that does not exist.
pub(super) async fn approval_resource(
    state: &AppState,
    target: &str,
) -> Res<Option<apelora_auth::Resource>> {
    let Some(rest) = target.strip_prefix("volume:") else {
        return Ok(None);
    };
    let mut parts = rest.split('/');
    let (Some(application), Some(volume), Some(item), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Ok(None);
    };
    let valid = apelora_domain::is_valid_name;
    if !valid(application) || !valid(volume) || !(valid(item) || item.parse::<Uuid>().is_ok()) {
        return Ok(None);
    }
    Ok(
        apelora_persistence::lifecycle::application_row(store(state)?, application)
            .await?
            .map(|r| super::manage::resource_of(&r)),
    )
}

fn not_configured() -> ApiError {
    ApiError::new(
        StatusCode::CONFLICT,
        "export_not_configured",
        "exports are not configured: an administrator sets APELORA_EXPORT_DIR (or APELORA_EXPORT_STORE_URL) for the control plane, and the same with APELORA_EXPORT_AGE_RECIPIENTS for the worker",
    )
}

/// The volume's exports, oldest first, and whether exports are configured. Needs
/// `application.view`.
#[utoipa::path(get, path = "/api/v1/applications/{name}/volumes/{volume}/exports", tag = "applications", operation_id = "volume_exports",
    params(("name" = String, Path, description = "Application name"), ("volume" = String, Path, description = "The volume's Incus name")),
    responses((status = 200, body = VolumeExportList), (status = 401, body = ErrorBody), (status = 403, body = ErrorBody),
        (status = 404, body = ErrorBody)))]
pub(super) async fn list(
    State(state): State<AppState>,
    Extension(p): Extension<Principal>,
    Path((name, volume)): Path<(String, String)>,
) -> Res<Json<VolumeExportList>> {
    load(&state, &p, &name).await?;
    recorded(&state, &name, &volume).await?;
    let items = apelora_persistence::exports::volume_exports(store(&state)?, &name, &volume)
        .await?
        .into_iter()
        .map(|e| VolumeExportItem {
            id: e.id,
            backup: e.backup,
            backup_taken_at: rfc3339(e.backup_taken_at),
            exported_at: rfc3339(e.created_at),
            target: e.target,
            file: e.location,
            bucket: e.bucket,
            version_id: e.object_version,
            retain_until: e.retain_until.map(rfc3339),
            archive_bytes: e.archive_bytes,
            archive_sha256: e.archive_sha256,
            encrypted_bytes: e.encrypted_bytes,
            encrypted_sha256: e.encrypted_sha256,
            recipients: e.recipients,
            scheduled: e.scheduled,
            pruned_at: e.pruned_at.map(rfc3339),
        })
        .collect();
    Ok(Json(VolumeExportList {
        configured: state.exports,
        target: state.exports.then(|| {
            if state.export_retain_days.is_some() {
                "object-store".to_owned()
            } else {
                "directory".to_owned()
            }
        }),
        retain_days: state.export_retain_days.filter(|_| state.exports),
        items,
    }))
}

/// Exports one of the volume's backups out of the cluster: the worker has Incus write an
/// archive of the backup copy, encrypts it to the organisation's public age recipients and
/// writes it, with a checksum and a manifest, to the export directory. Nothing is changed in the
/// volume or the backup. Queues a `volume.export` job. Needs `volume.export`, and an approval
/// where a policy names it, for the target `volume:<application>/<volume>/<backup>`; audited.
#[utoipa::path(post, path = "/api/v1/applications/{name}/volumes/{volume}/backups/{backup}/export", tag = "applications", operation_id = "export_volume_backup",
    params(BackupPath, ("Idempotency-Key" = Option<String>, Header, description = "Makes the request safe to repeat")),
    responses((status = 202, body = JobAccepted), (status = 401, body = ErrorBody), (status = 403, body = ErrorBody),
        (status = 404, body = ErrorBody), (status = 409, body = ErrorBody)))]
pub(super) async fn export(
    State(state): State<AppState>,
    Extension(p): Extension<Principal>,
    headers: HeaderMap,
    Path(BackupPath {
        name,
        volume,
        backup,
    }): Path<BackupPath>,
) -> Res<(StatusCode, Json<JobAccepted>)> {
    let (row, res) = load(&state, &p, &name).await?;
    allow(&p, "volume.export", &res)?;
    let r = recorded(&state, &name, &volume).await?;
    let b = apelora_persistence::volume_backup(store(&state)?, &name, &volume, &backup)
        .await?
        .ok_or_else(|| not_found(format!("backup {backup} of volume {volume}")))?;
    if !state.exports {
        return Err(not_configured());
    }
    // The data leaves the cluster: an approval where a policy asks, for this backup's export.
    let approval = guard_on(
        &state,
        &p,
        &headers,
        "volume.export",
        &approval_target(&name, &r.incus_name, &b.name),
        &res,
    )
    .await?;
    let payload = json!({ "application": name, "project": r.project, "module": r.module,
        "volume": r.incus_name, "backup": b.name });
    let target = format!("{}/{}", r.project, r.incus_name);
    let detail = json!({ "application": name, "module": r.module, "backup": b.name,
        "backupTakenAt": rfc3339(b.created_at), "approval": approval });
    queue(
        &state,
        &p,
        &headers,
        row.id,
        &res,
        "volume.export",
        "application.volume.export.requested",
        &target,
        payload,
        detail,
    )
    .await
}

/// Confirms importing an export.
#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ImportExportRequest {
    /// The export's file name (the last part of `file`), typed again by the person importing it.
    pub confirm: String,
}

/// Brings an export back into the cluster as a new backup of the volume. Before this, someone
/// who holds the private key decrypts the export and puts the archive (the file name without
/// `.age`) in the worker's import directory (`APELORA_IMPORT_DIR`). The worker checks it
/// against the size and SHA-256 recorded with the export, has Incus make a new volume from it in
/// the backup pool, records it as a backup of the volume and deletes the archive. Restore the
/// volume from that backup as from any other. Queues a `volume.import` job. Needs
/// `volume.import`, and an approval where a policy names it, for the target
/// `volume:<application>/<volume>/<export id>`; audited.
#[utoipa::path(post, path = "/api/v1/applications/{name}/volumes/{volume}/exports/{export}/import", tag = "applications", operation_id = "import_volume_export",
    params(ExportPath, ("Idempotency-Key" = Option<String>, Header, description = "Makes the request safe to repeat")),
    request_body = ImportExportRequest,
    responses((status = 202, body = JobAccepted), (status = 400, body = ErrorBody), (status = 401, body = ErrorBody),
        (status = 403, body = ErrorBody), (status = 404, body = ErrorBody), (status = 409, body = ErrorBody)))]
pub(super) async fn import(
    State(state): State<AppState>,
    Extension(p): Extension<Principal>,
    headers: HeaderMap,
    Path(ExportPath {
        name,
        volume,
        export,
    }): Path<ExportPath>,
    body: Result<Json<ImportExportRequest>, JsonRejection>,
) -> Res<(StatusCode, Json<JobAccepted>)> {
    let (row, res) = load(&state, &p, &name).await?;
    allow(&p, "volume.import", &res)?;
    let Json(req) = body.map_err(|e| bad_request(e.body_text()))?;
    let r = recorded(&state, &name, &volume).await?;
    let e = apelora_persistence::exports::export_record(store(&state)?, export)
        .await?
        .filter(|e| e.application == name && e.source == r.incus_name)
        .ok_or_else(|| not_found(format!("export {export} of volume {volume}")))?;
    let file = e.location.rsplit('/').next().unwrap_or_default().to_owned();
    if req.confirm != file {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "confirmation_mismatch",
            format!("type the export's file name ({file}) to confirm"),
        ));
    }
    let backup_pool = state.backup_pool.as_deref().ok_or_else(no_backup_pool)?;
    let target = format!("{}/{}", r.project, r.incus_name);
    // Its own action and target: an approval for this import cannot be spent on another, nor
    // on an export or a restore.
    let approval = guard_on(
        &state,
        &p,
        &headers,
        "volume.import",
        &approval_target(&name, &r.incus_name, &e.id.to_string()),
        &res,
    )
    .await?;
    let backup_name =
        apelora_domain::storage::imported_name(&r.incus_name, time::OffsetDateTime::now_utc());
    let payload = json!({ "application": name, "project": r.project, "module": r.module,
        "volume": r.incus_name, "member": r.member, "export": e.id,
        "backupPool": backup_pool, "backupName": backup_name });
    let detail = json!({ "application": name, "module": r.module, "exportId": e.id,
        "file": e.location, "backup": backup_name, "pool": backup_pool,
        "archiveSha256": e.archive_sha256, "approval": approval });
    queue(
        &state,
        &p,
        &headers,
        row.id,
        &res,
        "volume.import",
        "application.volume.import.requested",
        &target,
        payload,
        detail,
    )
    .await
}
