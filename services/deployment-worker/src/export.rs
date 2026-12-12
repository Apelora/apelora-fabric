// SPDX-License-Identifier: AGPL-3.0-only
//! Volume backups exported out of the cluster, encrypted, and imported back (ADR 0028).
//!
//! A `volume.export` job turns a recorded backup copy into a file in the organisation's
//! directory (`APELORA_EXPORT_DIR`): Incus writes a portable archive of the copy on its member,
//! the worker streams it through the `age` program to the organisation's public recipients
//! (`APELORA_EXPORT_AGE_RECIPIENTS`) into a partial file, syncs and renames it, writes a
//! `.sha256` and a `.json` manifest beside it, deletes the archive in Incus, and records the
//! export with its audit row. The unencrypted archive is never written to a disk by Apelora,
//! and the private key is never in Apelora.
//!
//! With an object store instead (`APELORA_EXPORT_STORE_URL`, ADR 0028 amendment 1), the
//! encrypted stream goes to a bucket that has object lock on, in parts with a SHA-256 each, as
//! one object retained in compliance mode for `APELORA_EXPORT_RETAIN_DAYS`; the worker reads the
//! object's size, checksum and retention back before it writes the `.sha256` and `.json` objects
//! beside it and records the export.
//!
//! A `volume.import` job brings one back: an operator decrypts the file where the key is and
//! puts the archive in the worker's import directory (`APELORA_IMPORT_DIR`); the worker opens
//! the file it expects by name, checks its size and SHA-256 against the export's record, has
//! Incus make a new volume from it in the backup pool, records that as a backup of the volume,
//! and deletes the archive. The ordinary restore then brings it into the module's volume.

use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use apelora_domain::storage::{ExportNames, export_names, staged_name};

use crate::objectstore::{self, Credentials, Part, Store, StoreSettings};
use apelora_incus_adapter::{AdapterError, Provider, VolumeArchive};
use apelora_persistence::{
    BackupRecord, ClaimedJob, NewBackup, Outcome, Pool, StoreError, audit, exports, record_backup,
    volume_backup,
};
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest as _, Sha256};
use tokio::io::{AsyncReadExt as _, AsyncSeekExt as _, AsyncWriteExt as _};

/// The file an administrator puts in the export directory on the mounted storage. Without it
/// the worker writes nothing there: a share that is not mounted leaves an empty directory on
/// the member's own disk, which must not fill up with exports.
pub const TARGET_MARKER: &str = ".apelora-export-target";

/// The longest the worker waits for the next piece of an archive from Incus.
const CHUNK_WAIT: Duration = Duration::from_secs(120);

/// The program that encrypts (the reference implementation of the age format).
const AGE: &str = "age";

/// Where exports are written: one place, a directory or an object store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// The export directory, on the organisation's mounted storage (`APELORA_EXPORT_DIR`).
    Directory(PathBuf),
    /// A bucket with object lock in an S3-compatible object store (`APELORA_EXPORT_STORE_*`).
    ObjectStore(StoreSettings),
}

/// Where exports go and to whom they are encrypted (`APELORA_EXPORT_*`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportSettings {
    /// Where the files go.
    pub target: Target,
    /// The file of public age recipients.
    pub recipients_file: PathBuf,
    /// Its recipients, as read when the settings were read.
    pub recipients: Vec<String>,
    /// Exports kept per volume in the directory; 0 keeps them all. Always 0 for an object store,
    /// where retention keeps them.
    pub keep: u32,
    /// Every scheduled backup is exported after it is taken.
    pub scheduled: bool,
}

impl ExportSettings {
    /// The settings, `None` when `APELORA_EXPORT_DIR` is not set (exports are off). Reads the
    /// recipients file, so a changed file is used by the next export.
    pub fn from_env(get: impl Fn(&str) -> Option<String>) -> Result<Option<Self>, String> {
        let dir = get("APELORA_EXPORT_DIR").filter(|v| !v.trim().is_empty());
        let store = StoreSettings::from_env(&get)?;
        let target = match (dir, store) {
            (None, None) => return Ok(None),
            (Some(_), Some(_)) => {
                return Err("APELORA_EXPORT_DIR and APELORA_EXPORT_STORE_URL are both set: exports go to one place; keep the one you use".into());
            }
            (None, Some(store)) => Target::ObjectStore(store),
            (Some(dir), None) => {
                let dir = PathBuf::from(dir.trim());
                if !dir.is_absolute() {
                    return Err(format!(
                        "APELORA_EXPORT_DIR: give an absolute path, not {}",
                        dir.display()
                    ));
                }
                Target::Directory(dir)
            }
        };
        let Some(file) = get("APELORA_EXPORT_AGE_RECIPIENTS").filter(|v| !v.trim().is_empty())
        else {
            return Err("APELORA_EXPORT_AGE_RECIPIENTS: exports are always encrypted; name the file of age recipients (public keys) to encrypt them to".into());
        };
        let recipients_file = PathBuf::from(file.trim());
        let text = std::fs::read_to_string(&recipients_file).map_err(|e| {
            format!(
                "APELORA_EXPORT_AGE_RECIPIENTS: cannot read {}: {e}",
                recipients_file.display()
            )
        })?;
        let recipients = parse_recipients(&text).map_err(|e| {
            format!(
                "APELORA_EXPORT_AGE_RECIPIENTS ({}): {e}",
                recipients_file.display()
            )
        })?;
        let keep = match get("APELORA_EXPORT_KEEP").map(|v| v.trim().to_owned()) {
            None => 0,
            Some(v) if v.is_empty() => 0,
            Some(v) => v.parse::<u32>().ok().filter(|k| *k <= 10_000).ok_or_else(|| {
                format!(
                    "APELORA_EXPORT_KEEP: a whole number from 0 to 10000 (0 keeps every export), not {v:?}"
                )
            })?,
        };
        if keep > 0 && matches!(target, Target::ObjectStore(_)) {
            return Err("APELORA_EXPORT_KEEP applies to an export directory only: in an object store each export is kept write-once for APELORA_EXPORT_RETAIN_DAYS, and the bucket's own expiry rule deletes it afterwards; set it to 0 or remove it".into());
        }
        let scheduled = match get("APELORA_EXPORT_SCHEDULED").as_deref().map(str::trim) {
            None | Some("" | "0") => false,
            Some("1") => true,
            Some(other) => {
                return Err(format!("APELORA_EXPORT_SCHEDULED: 1 or 0, not {other:?}"));
            }
        };
        Ok(Some(Self {
            target,
            recipients_file,
            recipients,
            keep,
            scheduled,
        }))
    }
}

impl ExportSettings {
    /// The export directory, when exports go to one.
    pub fn directory(&self) -> Option<&Path> {
        match &self.target {
            Target::Directory(d) => Some(d),
            Target::ObjectStore(_) => None,
        }
    }

    /// The object store, when exports go to one.
    pub fn store(&self) -> Option<&StoreSettings> {
        match &self.target {
            Target::ObjectStore(s) => Some(s),
            Target::Directory(_) => None,
        }
    }

    /// The target's kind as recorded: `directory` or `object-store`.
    pub fn target_kind(&self) -> &'static str {
        match &self.target {
            Target::Directory(_) => "directory",
            Target::ObjectStore(_) => "object-store",
        }
    }
}

/// Opens the object store for one export: reads the credential files and checks that the
/// bucket has object lock on. Errors never repeat a credential.
pub async fn open_store(s: &StoreSettings) -> Result<Store, String> {
    let store = Store::new(s, Credentials::read(s)?)?;
    store.check_object_lock().await?;
    Ok(store)
}

/// The worker's import directory (`APELORA_IMPORT_DIR`); `None` when imports are off.
pub fn import_dir_from_env(
    get: impl Fn(&str) -> Option<String>,
) -> Result<Option<PathBuf>, String> {
    let Some(dir) = get("APELORA_IMPORT_DIR").filter(|v| !v.trim().is_empty()) else {
        return Ok(None);
    };
    let dir = PathBuf::from(dir.trim());
    if !dir.is_absolute() {
        return Err(format!(
            "APELORA_IMPORT_DIR: give an absolute path, not {}",
            dir.display()
        ));
    }
    Ok(Some(dir))
}

/// The `age1…` recipients of a recipients file (one per line; blank lines and `#` comments are
/// skipped). Refuses a file that holds a private key, which must never be on this host, and one
/// with no recipient. Errors never repeat the file's contents.
pub fn parse_recipients(text: &str) -> Result<Vec<String>, String> {
    if text.contains("AGE-SECRET-KEY-") || text.contains("PRIVATE KEY") {
        return Err("the file holds a private key; give only the public recipients (age-keygen -y), and keep the private key off this host".into());
    }
    let mut out = Vec::new();
    for line in text.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if !line.starts_with("age1") || line.contains(char::is_whitespace) {
            return Err("every line must be an age recipient (age1…), a comment or blank".into());
        }
        out.push(line.to_owned());
    }
    if out.is_empty() {
        return Err("the file holds no age recipient (age1…)".into());
    }
    Ok(out)
}

/// Checks that the `age` program runs (at start, when exports are configured).
pub fn check_age() -> Result<(), String> {
    match std::process::Command::new(AGE).arg("--version").output() {
        Ok(o) if o.status.success() => Ok(()),
        Ok(o) => Err(format!(
            "exports are configured but `{AGE} --version` failed: {}",
            String::from_utf8_lossy(&o.stderr).trim()
        )),
        Err(e) => Err(format!(
            "exports are configured (APELORA_EXPORT_DIR) but the age program cannot be run: {e}; install it (Debian: apt install age)"
        )),
    }
}

/// What an I/O failure means for the person reading the job.
pub fn describe_io(e: &std::io::Error) -> String {
    match e.kind() {
        std::io::ErrorKind::StorageFull => "the export directory is full".into(),
        std::io::ErrorKind::PermissionDenied => {
            "permission denied: the worker's account cannot write there".into()
        }
        _ => e.to_string(),
    }
}

fn member(m: &str) -> Option<&str> {
    Some(m).filter(|m| !m.is_empty() && *m != "none")
}

fn hex(digest: &[u8]) -> String {
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// What a `volume.export` job carries; the worker reads the backup from its records.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportRequest {
    pub application: String,
    pub project: String,
    pub module: String,
    pub volume: String,
    pub backup: String,
    /// Queued after a scheduled backup rather than by a person.
    #[serde(default)]
    pub scheduled: bool,
}

/// What an export wrote.
struct Written {
    archive_bytes: u64,
    archive_sha256: String,
    encrypted_bytes: u64,
    encrypted_sha256: String,
}

/// Where one export is being written, once checked.
enum Place<'a> {
    Directory(PathBuf),
    Store(Store, &'a StoreSettings),
}

/// What an export to an object store left there.
struct Stored {
    bucket: String,
    /// The encrypted object's version (stores with object lock keep versions).
    version: Option<String>,
    retain_until: time::OffsetDateTime,
}

/// Runs a `volume.export` job (see the module documentation). `settings` is `None` when
/// exports are not configured.
pub async fn run_export_job(
    pool: &Pool,
    provider: &Provider,
    job: &ClaimedJob,
    settings: Option<&ExportSettings>,
) -> Result<Outcome, StoreError> {
    let req: ExportRequest = match serde_json::from_value(job.payload.clone()) {
        Ok(r) => r,
        Err(e) => return Ok(Outcome::Rejected(format!("invalid payload: {e}"))),
    };
    let Some(s) = settings else {
        return Ok(Outcome::Rejected(
            "exports are not configured: set APELORA_EXPORT_DIR and APELORA_EXPORT_AGE_RECIPIENTS for the worker".into(),
        ));
    };
    // An earlier attempt finished and recorded it before its result was written.
    if exports::export_record(pool, job.id).await?.is_some() {
        return Ok(Outcome::Succeeded);
    }
    let Some(b) = volume_backup(pool, &req.application, &req.volume, &req.backup).await? else {
        return Ok(Outcome::Rejected(format!(
            "backup {} of volume {} is not recorded; nothing was exported",
            req.backup, req.volume
        )));
    };
    let Some(names) = export_names(
        &req.application,
        &req.volume,
        &b.name,
        &job.id.simple().to_string(),
    ) else {
        return Ok(Outcome::Rejected(format!(
            "the names of application {}, volume {} or backup {} cannot be used in a path",
            req.application, req.volume, b.name
        )));
    };
    // The target first: a share that is not mounted, a bucket without object lock or
    // credentials that cannot be read fail before Incus is asked for anything.
    let place = match &s.target {
        Target::Directory(root) => match prepare_directory(root, &names) {
            Ok(d) => Place::Directory(d),
            Err(why) => return Ok(Outcome::Failed(why)),
        },
        Target::ObjectStore(st) => match open_store(st).await {
            Ok(store) => Place::Store(store, st),
            Err(why) => return Ok(Outcome::Failed(why)),
        },
    };
    let at = member(&b.member);
    if let Err(e) = provider
        .archive_volume(
            &b.project,
            &b.storage_pool,
            at,
            &b.name,
            &req.application,
            &names.archive,
        )
        .await
    {
        return Ok(Outcome::Failed(archive_refusal(&b.project, &e)));
    }
    // Safe point: nothing has been written to the target yet.
    let cancelled = apelora_persistence::jobs::cancel_requested(pool, job.id).await?;
    let written = match (&cancelled, &place) {
        (Some(_), _) => None,
        (None, Place::Directory(dir)) => Some(
            write_export(provider, &b, at, &names, dir, s, (job.id, &req))
                .await
                .map(|w| (w, None)),
        ),
        (None, Place::Store(store, st)) => Some(
            upload_export(provider, &b, at, &names, store, st, s, (job.id, &req))
                .await
                .map(|(w, o)| (w, Some(o))),
        ),
    };
    // The archive on the member served only this export: delete it whatever happened (it also
    // expires on its own after a day).
    if let Err(e) = provider
        .delete_volume_archive(&b.project, &b.storage_pool, at, &b.name, &names.archive)
        .await
    {
        tracing::warn!(application = %req.application, project = %b.project, backup = %b.name, archive = %names.archive, error = %e, "export: the archive in Incus was not deleted; it expires within a day");
    }
    let (w, stored) = match (cancelled, written) {
        (Some(by), _) => {
            return Ok(Outcome::Cancelled(format!(
                "cancelled by {by} before anything was written to the export target"
            )));
        }
        (None, Some(Ok(w))) => w,
        (None, Some(Err(why))) => return Ok(Outcome::Failed(why)),
        (None, None) => unreachable!("written unless cancelled"),
    };
    let location = names.location();
    let mut tx = apelora_persistence::begin(pool).await?;
    exports::record_export(
        &mut *tx,
        &exports::NewExport {
            id: job.id,
            application: &req.application,
            project: &b.project,
            module: &req.module,
            source: &req.volume,
            backup: &b.name,
            backup_taken_at: b.created_at,
            size_mib: u32::try_from(b.size_mib).unwrap_or(1),
            target: s.target_kind(),
            location: &location,
            bucket: stored.as_ref().map(|o| o.bucket.as_str()),
            object_version: stored.as_ref().and_then(|o| o.version.as_deref()),
            retain_until: stored.as_ref().map(|o| o.retain_until),
            archive_bytes: w.archive_bytes,
            archive_sha256: &w.archive_sha256,
            encrypted_bytes: w.encrypted_bytes,
            encrypted_sha256: &w.encrypted_sha256,
            recipients: &s.recipients,
            scheduled: req.scheduled,
        },
    )
    .await?;
    audit(
        &mut *tx,
        if req.scheduled {
            "storage-scheduler"
        } else {
            "worker"
        },
        "application.volume.exported",
        &format!("{}/{}", b.project, req.volume),
        &json!({ "application": req.application, "module": req.module, "backup": b.name,
                 "exportId": job.id, "target": s.target_kind(), "file": location,
                 "bucket": stored.as_ref().map(|o| &o.bucket),
                 "versionId": stored.as_ref().and_then(|o| o.version.as_ref()),
                 "retainUntil": stored.as_ref().map(|o| rfc3339(o.retain_until)),
                 "archiveBytes": w.archive_bytes,
                 "archiveSha256": w.archive_sha256, "encryptedBytes": w.encrypted_bytes,
                 "encryptedSha256": w.encrypted_sha256, "recipients": s.recipients,
                 "requestId": job.request_id }),
    )
    .await?;
    apelora_persistence::commit(tx).await?;
    tracing::info!(application = %req.application, project = %b.project, volume = %req.volume, backup = %b.name, target = s.target_kind(), file = %location, bytes = w.encrypted_bytes, "export: written and recorded");
    if let Some(dir) = s.directory()
        && s.keep > 0
    {
        prune(pool, dir, s.keep, &req.application, &req.volume).await?;
    }
    Ok(Outcome::Succeeded)
}

/// Incus's refusal, with what to do about the one that needs an administrator.
fn archive_refusal(project: &str, e: &AdapterError) -> String {
    let text = e.to_string();
    if text.contains("doesn't allow for backup creation") {
        format!(
            "{text}: an Incus administrator allows backups in the project once (incus project set {project} restricted.backups=allow)"
        )
    } else {
        text
    }
}

/// Checks the export directory is the mounted target and makes `<application>/<volume>` in it
/// (mode 0700). Returns that directory.
fn prepare_directory(root: &Path, names: &ExportNames) -> Result<PathBuf, String> {
    match std::fs::symlink_metadata(root.join(TARGET_MARKER)) {
        Ok(m) if m.file_type().is_file() => {}
        _ => {
            return Err(format!(
                "{} has no {TARGET_MARKER} file: is the storage mounted? Nothing was exported (the file marks the mounted storage; an administrator creates it there once)",
                root.display()
            ));
        }
    }
    let dir = root.join(&names.directory);
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)
        .map_err(|e| format!("cannot create {}: {}", dir.display(), describe_io(&e)))?;
    // Each level must be a directory of its own, not a link that leads out of the target.
    let mut level = root.to_path_buf();
    for part in Path::new(&names.directory).components() {
        level.push(part);
        match std::fs::symlink_metadata(&level) {
            Ok(m) if m.file_type().is_dir() => {}
            _ => {
                return Err(format!(
                    "{} is not a directory (links are never followed); nothing was exported",
                    level.display()
                ));
            }
        }
    }
    Ok(dir)
}

/// The `.json` manifest of an export: what it is, where from, both checksums and sizes, and the
/// recipients; `stored` adds the bucket, the version and the retention for an object store.
fn manifest(
    (id, req): (uuid::Uuid, &ExportRequest),
    b: &BackupRecord,
    names: &ExportNames,
    w: &Written,
    recipients: &[String],
    stored: Option<serde_json::Value>,
) -> Vec<u8> {
    let mut m = json!({
        "format": "apelora-volume-export/1",
        "exportId": id,
        "application": req.application,
        "module": req.module,
        "project": b.project,
        "volume": b.source,
        "backup": b.name,
        "backupTakenAt": rfc3339(b.created_at),
        "exportedAt": rfc3339(time::OffsetDateTime::now_utc()),
        "sizeMib": b.size_mib,
        "archive": { "format": "incus-custom-volume-backup", "volumeOnly": true,
                     "optimizedStorage": false, "compression": "gzip",
                     "bytes": w.archive_bytes, "sha256": w.archive_sha256 },
        "encrypted": { "format": "age-v1", "file": names.file, "recipients": recipients,
                       "bytes": w.encrypted_bytes, "sha256": w.encrypted_sha256 },
    });
    if let Some(o) = stored {
        m["objectStore"] = o;
    }
    let mut text = serde_json::to_vec_pretty(&m).unwrap_or_default();
    text.push(b'\n');
    text
}

/// Streams the archive through `age` into the directory, then puts the file, its checksum and
/// its manifest in place. Nothing is left behind when it fails.
async fn write_export(
    provider: &Provider,
    b: &BackupRecord,
    at: Option<&str>,
    names: &ExportNames,
    dir: &Path,
    s: &ExportSettings,
    job: (uuid::Uuid, &ExportRequest),
) -> Result<Written, String> {
    let partial = dir.join(format!(".{}.partial", names.file));
    match std::fs::remove_file(&partial) {
        Ok(()) => {
            tracing::info!(file = %partial.display(), "export: removed a partial file an earlier attempt left")
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => {
            return Err(format!(
                "cannot remove {}: {}",
                partial.display(),
                describe_io(&e)
            ));
        }
    }
    let archive = provider
        .volume_archive(&b.project, &b.storage_pool, at, &b.name, &names.archive)
        .await
        .map_err(|e| e.to_string())?;
    let out = tokio::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&partial)
        .await
        .map_err(|e| format!("cannot create {}: {}", partial.display(), describe_io(&e)))?;
    let w = match encrypt(
        archive,
        &s.recipients,
        Sink::File(out),
        partial.display().to_string(),
    )
    .await
    {
        Ok((w, _)) => w,
        Err(why) => {
            let _ = std::fs::remove_file(&partial);
            return Err(why);
        }
    };
    let file = dir.join(&names.file);
    let done = (|| -> std::io::Result<()> {
        std::fs::rename(&partial, &file)?;
        write_beside(
            dir,
            &format!("{}.sha256", names.file),
            format!("{}  {}\n", w.encrypted_sha256, names.file).as_bytes(),
        )?;
        let text = manifest(job, b, names, &w, &s.recipients, None);
        write_beside(dir, &format!("{}.json", names.file), &text)?;
        Ok(())
    })();
    if let Err(e) = done {
        for f in [
            file.clone(),
            dir.join(format!("{}.sha256", names.file)),
            dir.join(format!("{}.json", names.file)),
        ] {
            let _ = std::fs::remove_file(f);
        }
        let _ = std::fs::remove_file(&partial);
        return Err(format!(
            "cannot put the export in place in {}: {}",
            dir.display(),
            describe_io(&e)
        ));
    }
    if let Err(e) = std::fs::File::open(dir).and_then(|d| d.sync_all()) {
        tracing::warn!(dir = %dir.display(), error = %e, "export: the directory could not be synced");
    }
    Ok(w)
}

/// The size of the parts an archive of `length` bytes (unknown: `None`) is uploaded in: at
/// least [`objectstore::MIN_PART`], large enough that the encrypted file (a little larger than
/// the archive) fits in fewer parts than the store allows, in whole MiB.
pub fn part_size(length: Option<u64>) -> usize {
    const MIB: u64 = 1024 * 1024;
    let Some(len) = length else {
        return 64 * MIB as usize;
    };
    // age adds 16 bytes to every 64 KiB and a short header: 1 % and 1 MiB cover both.
    let expected = len + len / 100 + MIB;
    let per_part = expected.div_ceil(objectstore::MAX_PARTS - 100);
    let size = per_part.div_ceil(MIB) * MIB;
    usize::try_from(size)
        .unwrap_or(objectstore::MAX_PART)
        .clamp(objectstore::MIN_PART, objectstore::MAX_PART)
}

/// Streams the archive through `age` into the object store, in parts with a SHA-256 each, as
/// one object retained in compliance mode; reads its size, checksum and retention back; then
/// writes the checksum and the manifest beside it, retained the same way.
#[allow(clippy::too_many_arguments, reason = "one export's facts, passed once")]
async fn upload_export(
    provider: &Provider,
    b: &BackupRecord,
    at: Option<&str>,
    names: &ExportNames,
    store: &Store,
    st: &StoreSettings,
    s: &ExportSettings,
    job: (uuid::Uuid, &ExportRequest),
) -> Result<(Written, Stored), String> {
    let key = names.location();
    let until = st.retain_until(time::OffsetDateTime::now_utc());
    let archive = provider
        .volume_archive(&b.project, &b.storage_pool, at, &b.name, &names.archive)
        .await
        .map_err(|e| e.to_string())?;
    let size = part_size(archive.length);
    let upload = store.start_upload(&key, until).await?;
    let sink = Sink::Upload(Box::new(PartWriter {
        store: store.clone(),
        key: key.clone(),
        upload: upload.clone(),
        size,
        buf: Vec::new(),
        parts: Vec::new(),
    }));
    let (w, parts) = match encrypt(archive, &s.recipients, sink, key.clone()).await {
        Ok((w, Drained::Parts(parts))) => (w, parts),
        Ok((_, Drained::File)) => unreachable!("an upload drains into parts"),
        Err(why) => {
            store.abort_upload(&key, &upload).await;
            return Err(why);
        }
    };
    let version = match store.complete_upload(&key, &upload, &parts).await {
        Ok(v) => v,
        Err(why) => {
            store.abort_upload(&key, &upload).await;
            return Err(why);
        }
    };
    // From here the object exists and nobody can delete it before its retention ends: a failure
    // below leaves it in the bucket, unrecorded, and says so.
    let left = |why: String| -> String {
        tracing::warn!(bucket = %store.bucket(), key = %key, version = ?version, "export: an object that was not recorded stays in the bucket until its retention ends");
        format!(
            "{why}; the object {key} stays in bucket {} until its retention ends, unrecorded",
            store.bucket()
        )
    };
    let info = store
        .head(&key, version.as_deref())
        .await
        .map_err(|e| left(format!("cannot read {key} back from the object store: {e}")))?;
    let digests: Vec<[u8; 32]> = parts.iter().map(|p| p.sha256).collect();
    let want = objectstore::composite_sha256(&digests);
    let base = |c: &str| c.split('-').next().unwrap_or(c).to_owned();
    match info.sha256.as_deref() {
        Some(c) if base(c) == base(&want) => {}
        Some(_) => {
            return Err(left(format!(
                "the object store holds another SHA-256 for {key} than the parts the worker sent"
            )));
        }
        None => {
            return Err(left(format!(
                "the object store returned no SHA-256 for {key}: it must keep the SHA-256 checksums uploads carry"
            )));
        }
    }
    if info.length != w.encrypted_bytes {
        return Err(left(format!(
            "the object store holds {} bytes for {key}, the worker sent {}",
            info.length, w.encrypted_bytes
        )));
    }
    let kept = store
        .retention(&key, version.as_deref())
        .await
        .map_err(left)?;
    if kept.mode != "COMPLIANCE" || kept.until < until - time::Duration::seconds(1) {
        return Err(left(format!(
            "the object store keeps {key} in mode {:?} until {}, not write-once (compliance) until {}",
            kept.mode,
            rfc3339(kept.until),
            rfc3339(until)
        )));
    }
    let stored = Stored {
        bucket: store.bucket().to_owned(),
        version: version.clone(),
        retain_until: until,
    };
    let beside = json!({ "bucket": stored.bucket, "key": key, "versionId": stored.version,
        "lockMode": "COMPLIANCE", "retainUntil": rfc3339(until),
        "sha256OfParts": want, "partBytes": size });
    store
        .put_object(
            &format!("{key}.sha256"),
            format!("{}  {}\n", w.encrypted_sha256, names.file).into_bytes(),
            "text/plain",
            until,
        )
        .await
        .map_err(left)?;
    store
        .put_object(
            &format!("{key}.json"),
            manifest(job, b, names, &w, &s.recipients, Some(beside)),
            "application/json",
            until,
        )
        .await
        .map_err(left)?;
    Ok((w, stored))
}

fn rfc3339(at: time::OffsetDateTime) -> String {
    at.format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_default()
}

/// Writes `name` in `dir` through a partial file that is synced and renamed (mode 0600).
fn write_beside(dir: &Path, name: &str, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;
    let partial = dir.join(format!(".{name}.partial"));
    let _ = std::fs::remove_file(&partial);
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&partial)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    std::fs::rename(&partial, dir.join(name))
}

/// Where the encrypted stream goes.
enum Sink {
    /// A partial file, created with mode 0600; synced at the end.
    File(tokio::fs::File),
    /// An upload in parts.
    Upload(Box<PartWriter>),
}

/// What a sink holds once the stream ended.
enum Drained {
    File,
    Parts(Vec<Part>),
}

/// Collects the stream into parts of `size` bytes and uploads each when it is full: one part
/// in memory at a time.
struct PartWriter {
    store: Store,
    key: String,
    upload: String,
    size: usize,
    buf: Vec<u8>,
    parts: Vec<Part>,
}

impl PartWriter {
    async fn write(&mut self, mut data: &[u8]) -> Result<(), String> {
        while !data.is_empty() {
            if self.buf.capacity() == 0 {
                self.buf.reserve_exact(self.size);
            }
            let k = (self.size - self.buf.len()).min(data.len());
            self.buf.extend_from_slice(&data[..k]);
            data = &data[k..];
            if self.buf.len() == self.size {
                self.flush().await?;
            }
        }
        Ok(())
    }

    async fn flush(&mut self) -> Result<(), String> {
        if self.buf.is_empty() {
            return Ok(());
        }
        let number = self.parts.len() as u64 + 1;
        if number > objectstore::MAX_PARTS {
            return Err(format!(
                "the export is larger than the object store takes in {} parts of {} MiB",
                objectstore::MAX_PARTS,
                self.size / (1024 * 1024)
            ));
        }
        let body = std::mem::take(&mut self.buf);
        let part = self
            .store
            .upload_part(
                &self.key,
                &self.upload,
                u32::try_from(number).unwrap_or(u32::MAX),
                body,
            )
            .await?;
        self.parts.push(part);
        Ok(())
    }
}

/// Pipes the archive through `age --encrypt -r <recipient>…` into `sink`, hashing what goes in
/// and what comes out. `label` names the sink in errors (a path or an object key).
async fn encrypt(
    mut archive: VolumeArchive,
    recipients: &[String],
    sink: Sink,
    label: String,
) -> Result<(Written, Drained), String> {
    // The recipients as they were checked and recorded, one `-r` each: the file is not read
    // again, so what is recorded is what the export was encrypted to.
    let mut command = tokio::process::Command::new(AGE);
    command.arg("--encrypt");
    for r in recipients {
        command.arg("-r").arg(r);
    }
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("cannot run {AGE}: {e}"))?;
    let (Some(mut stdin), Some(mut stdout), Some(stderr)) =
        (child.stdin.take(), child.stdout.take(), child.stderr.take())
    else {
        return Err(format!("{AGE} started without its pipes"));
    };
    let writer = tokio::spawn(async move {
        let mut sink = sink;
        let mut hash = Sha256::new();
        let mut n: u64 = 0;
        let mut buf = vec![0u8; 64 * 1024];
        let io = |e: std::io::Error| format!("cannot write {label}: {}", describe_io(&e));
        loop {
            let k = stdout
                .read(&mut buf)
                .await
                .map_err(|e| format!("cannot read what {AGE} wrote: {e}"))?;
            if k == 0 {
                break;
            }
            hash.update(&buf[..k]);
            match &mut sink {
                Sink::File(f) => f.write_all(&buf[..k]).await.map_err(io)?,
                Sink::Upload(u) => u.write(&buf[..k]).await?,
            }
            n += k as u64;
        }
        let drained = match sink {
            Sink::File(mut f) => {
                f.flush().await.map_err(io)?;
                f.sync_all().await.map_err(io)?;
                Drained::File
            }
            Sink::Upload(mut u) => {
                u.flush().await?;
                Drained::Parts(u.parts)
            }
        };
        Ok::<_, String>((n, hex(&hash.finalize()), drained))
    });
    let messages = tokio::spawn(async move {
        let mut text = Vec::new();
        let _ = stderr.take(4096).read_to_end(&mut text).await;
        String::from_utf8_lossy(&text).trim().to_owned()
    });
    let fed = async {
        let mut hash = Sha256::new();
        let mut n: u64 = 0;
        loop {
            let piece = tokio::time::timeout(CHUNK_WAIT, archive.chunk())
                .await
                .map_err(|_| {
                    format!(
                        "Incus sent nothing for {} s while the archive was read",
                        CHUNK_WAIT.as_secs()
                    )
                })?
                .map_err(|e| e.to_string())?;
            let Some(piece) = piece else { break };
            hash.update(&piece);
            n += piece.len() as u64;
            stdin
                .write_all(&piece)
                .await
                .map_err(|e| format!("{AGE} stopped reading the archive: {e}"))?;
        }
        if let Some(len) = archive.length
            && len != n
        {
            return Err(format!("the archive ended after {n} of {len} bytes"));
        }
        stdin
            .shutdown()
            .await
            .map_err(|e| format!("{AGE} stopped reading the archive: {e}"))?;
        drop(stdin);
        Ok((n, hex(&hash.finalize())))
    }
    .await;
    let (archive_bytes, archive_sha256) = match fed {
        Ok(v) => v,
        Err(why) => {
            let _ = child.start_kill();
            let _ = child.wait().await;
            // The writer may have stopped first (a full disk, a refused part), which is why age
            // stopped reading: its reason is the one to give.
            if writer.is_finished()
                && let Ok(Err(first)) = writer.await
            {
                return Err(first);
            }
            let said = messages.await.unwrap_or_default();
            return Err(if said.is_empty() {
                why
            } else {
                format!("{why} ({AGE}: {said})")
            });
        }
    };
    let status = child
        .wait()
        .await
        .map_err(|e| format!("{AGE} did not finish: {e}"))?;
    let said = messages.await.unwrap_or_default();
    // A writer that stopped first (a full disk, a refused part) is why age could not write:
    // its reason comes before age's.
    let (encrypted_bytes, encrypted_sha256, drained) = writer
        .await
        .map_err(|e| format!("writing the export stopped: {e}"))??;
    if !status.success() {
        return Err(format!("{AGE} failed ({status}): {said}"));
    }
    Ok((
        Written {
            archive_bytes,
            archive_sha256,
            encrypted_bytes,
            encrypted_sha256,
        },
        drained,
    ))
}

/// Keeps the newest `keep` exports of the volume in the directory: the files of older ones
/// Apelora recorded are deleted, each deletion recorded and audited. Nothing else is touched.
async fn prune(
    pool: &Pool,
    dir: &Path,
    keep: u32,
    application: &str,
    volume: &str,
) -> Result<(), StoreError> {
    let live: Vec<exports::ExportRecord> = exports::volume_exports(pool, application, volume)
        .await?
        .into_iter()
        .filter(|e| e.pruned_at.is_none() && e.target == "directory")
        .collect();
    let excess = live.len().saturating_sub(keep as usize);
    for e in &live[..excess] {
        if staged_name(&e.location).is_none() {
            tracing::warn!(export = %e.id, location = %e.location, "export: a recorded location Apelora would not have written; left alone");
            continue;
        }
        let mut removed = true;
        for suffix in ["", ".sha256", ".json"] {
            let path = dir.join(format!("{}{suffix}", e.location));
            match std::fs::remove_file(&path) {
                Ok(()) => {}
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(err) => {
                    removed = false;
                    tracing::warn!(export = %e.id, file = %path.display(), error = %err, "export: an old export could not be deleted");
                }
            }
        }
        if !removed {
            continue;
        }
        let mut tx = apelora_persistence::begin(pool).await?;
        if exports::mark_export_pruned(&mut *tx, e.id).await? {
            audit(
                &mut *tx,
                "storage-scheduler",
                "application.volume.export.pruned",
                &format!("{}/{}", e.project, volume),
                &json!({ "application": application, "module": e.module, "exportId": e.id,
                         "file": e.location, "keep": keep }),
            )
            .await?;
        }
        apelora_persistence::commit(tx).await?;
        tracing::info!(application, volume, file = %e.location, keep, "export: old export deleted");
    }
    Ok(())
}

/// What a `volume.import` job carries; the checksum comes from the export's record.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportRequest {
    pub application: String,
    pub project: String,
    pub module: String,
    pub volume: String,
    /// The volume's member: the new copy goes to another one where there is one.
    #[serde(default)]
    pub member: String,
    pub export: uuid::Uuid,
    pub backup_pool: String,
    pub backup_name: String,
}

/// Runs a `volume.import` job (see the module documentation). `import_dir` is `None` when
/// imports are not configured.
pub async fn run_import_job(
    pool: &Pool,
    provider: &Provider,
    job: &ClaimedJob,
    import_dir: Option<&Path>,
) -> Result<Outcome, StoreError> {
    let req: ImportRequest = match serde_json::from_value(job.payload.clone()) {
        Ok(r) => r,
        Err(e) => return Ok(Outcome::Rejected(format!("invalid payload: {e}"))),
    };
    let Some(dir) = import_dir else {
        return Ok(Outcome::Rejected(
            "imports are not configured: set APELORA_IMPORT_DIR for the worker".into(),
        ));
    };
    let Some(r) = exports::export_record(pool, req.export).await? else {
        return Ok(Outcome::Rejected(format!(
            "export {} is not recorded; nothing was imported",
            req.export
        )));
    };
    if r.application != req.application || r.source != req.volume {
        return Ok(Outcome::Rejected(format!(
            "export {} is of volume {} of application {}, not of {}",
            r.id, r.source, r.application, req.volume
        )));
    }
    let (Some(staged), true, true) = (
        staged_name(&r.location),
        apelora_domain::is_valid_name(&req.backup_name),
        apelora_domain::is_valid_name(&req.backup_pool),
    ) else {
        return Ok(Outcome::Rejected(
            "the export's file name, the backup pool or the new backup's name is not usable".into(),
        ));
    };
    let path = dir.join(&staged);
    // An earlier attempt imported and recorded it before its result was written.
    if let Some(done) = exports::backup_imported_from(pool, r.id).await?
        && done.name == req.backup_name
    {
        remove_staged(&path);
        return Ok(Outcome::Succeeded);
    }
    let (file, len) = match open_checked(&path, &staged, &r).await {
        Ok(f) => f,
        Err(why) => return Ok(Outcome::Rejected(why)),
    };
    let target = match crate::storage::backup_member(provider, member(&req.member)).await {
        Ok(t) => t,
        Err(e) => return Ok(Outcome::Failed(e.to_string())),
    };
    match provider
        .volume(
            &req.project,
            &req.backup_pool,
            target.as_deref(),
            &req.backup_name,
        )
        .await
    {
        // Imported by an earlier attempt that stopped before recording it.
        Ok(Some(v)) if v.managed && v.application.as_deref() == Some(&req.application) => {}
        Ok(Some(_)) => {
            return Ok(Outcome::Rejected(format!(
                "a volume named {} exists in pool {} and is not this application's",
                req.backup_name, req.backup_pool
            )));
        }
        Ok(None) => {
            if let Err(e) = provider
                .import_volume(
                    &req.project,
                    &req.backup_pool,
                    target.as_deref(),
                    &req.backup_name,
                    &req.application,
                    &req.volume,
                    file,
                    len,
                )
                .await
            {
                return Ok(Outcome::Failed(e.to_string()));
            }
        }
        Err(e) => return Ok(Outcome::Failed(e.to_string())),
    }
    let member = target.unwrap_or_default();
    let mut tx = apelora_persistence::begin(pool).await?;
    record_backup(
        &mut *tx,
        &NewBackup {
            application: &req.application,
            project: &req.project,
            source: &req.volume,
            snapshot: "",
            name: &req.backup_name,
            storage_pool: &req.backup_pool,
            member: &member,
            size_mib: u32::try_from(r.size_mib).unwrap_or(1),
            scheduled: false,
            before_restore: None,
            imported_from: Some(r.id),
            taken_at: Some(r.backup_taken_at),
        },
    )
    .await?;
    audit(
        &mut *tx,
        "worker",
        "application.volume.imported",
        &format!("{}/{}", req.project, req.volume),
        &json!({ "application": req.application, "module": req.module, "exportId": r.id,
                 "file": r.location, "archiveSha256": r.archive_sha256, "backup": req.backup_name,
                 "pool": req.backup_pool, "member": member, "jobId": job.id,
                 "requestId": job.request_id }),
    )
    .await?;
    apelora_persistence::commit(tx).await?;
    tracing::info!(application = %req.application, project = %req.project, volume = %req.volume, backup = %req.backup_name, export = %r.id, "import: the export is a backup of the volume again");
    remove_staged(&path);
    Ok(Outcome::Succeeded)
}

/// Deletes the unencrypted archive from the import directory once it is no longer needed.
fn remove_staged(path: &Path) {
    match std::fs::remove_file(path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => {
            tracing::warn!(file = %path.display(), error = %e, "import: the decrypted archive could not be deleted; delete it by hand");
        }
    }
}

/// Opens the archive in the import directory when it is a regular file (a link is never
/// followed) with the size and SHA-256 the export recorded; refuses anything else. Returns it
/// rewound, with its size.
async fn open_checked(
    path: &Path,
    staged: &str,
    r: &exports::ExportRecord,
) -> Result<(tokio::fs::File, u64), String> {
    let seen = match std::fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(format!(
                "{staged} is not in the import directory: decrypt the export ({}) where the key is and copy the archive there first; nothing was imported",
                r.location
            ));
        }
        Err(e) => return Err(format!("cannot read {staged}: {e}")),
    };
    if !seen.file_type().is_file() {
        return Err(format!(
            "{staged} in the import directory is not a regular file (links and directories are never followed); nothing was imported"
        ));
    }
    // Only its owner may write it, and the worker can read it, so the owner is the worker's
    // user (or root): nobody else can change it between the check and the upload.
    let dir_mode = path
        .parent()
        .and_then(|d| std::fs::symlink_metadata(d).ok())
        .map_or(0o777, |m| m.mode());
    if seen.mode() & 0o077 != 0 || seen.nlink() != 1 || dir_mode & 0o022 != 0 {
        return Err(format!(
            "{staged} or the import directory can be changed by others: the file must have mode 0600 and one link, owned by the worker's user, in a directory only that user can write; nothing was imported"
        ));
    }
    let std_file = std::fs::File::open(path).map_err(|e| format!("cannot open {staged}: {e}"))?;
    let opened = std_file
        .metadata()
        .map_err(|e| format!("cannot read {staged}: {e}"))?;
    if (opened.dev(), opened.ino()) != (seen.dev(), seen.ino()) {
        return Err(format!(
            "{staged} changed while it was checked; nothing was imported"
        ));
    }
    let want = u64::try_from(r.archive_bytes).unwrap_or(0);
    if opened.len() != want {
        return Err(format!(
            "{staged} has {} bytes and export {}'s archive had {want}: it is not the export's content; nothing was imported",
            opened.len(),
            r.id
        ));
    }
    let mut file = tokio::fs::File::from_std(std_file);
    let mut hash = Sha256::new();
    let mut buf = vec![0u8; 1024 * 1024];
    loop {
        let k = file
            .read(&mut buf)
            .await
            .map_err(|e| format!("cannot read {staged}: {e}"))?;
        if k == 0 {
            break;
        }
        hash.update(&buf[..k]);
    }
    if hex(&hash.finalize()) != r.archive_sha256 {
        return Err(format!(
            "{staged} is not the export's content: its SHA-256 differs from the one Apelora recorded for export {}; nothing was imported",
            r.id
        ));
    }
    file.seek(std::io::SeekFrom::Start(0))
        .await
        .map_err(|e| format!("cannot read {staged}: {e}"))?;
    Ok((file, want))
}

#[cfg(test)]
#[path = "export_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "export_store_tests.rs"]
mod store_tests;
