// SPDX-License-Identifier: AGPL-3.0-only
// Tests of exporting volume backups out of the cluster and importing them back (ADR 0028),
// against the mock Incus and the real `age` program. Evidence level: MOCK VERIFIED.
#![allow(clippy::unwrap_used, reason = "test fixtures")]

use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use apelora_incus_adapter::{MockIncus, Provider};
use apelora_persistence::{
    ClaimedJob, Outcome, Pool, application_volumes, enqueue_job, ensure_application,
    exports::{export_record, volume_exports},
    volume_backups,
};
use serde_json::json;

use super::*;

/// Whether the `age` programs are installed. CI sets `APELORA_REQUIRE_AGE=1`, which turns a
/// missing program into a failure instead of a skipped test.
pub(super) fn age_available() -> bool {
    let ok = ["age", "age-keygen"].iter().all(|p| {
        std::process::Command::new(p)
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
    });
    if !ok {
        assert!(
            std::env::var("APELORA_REQUIRE_AGE").as_deref() != Ok("1"),
            "the age programs are required (APELORA_REQUIRE_AGE=1) but are not installed"
        );
        eprintln!("skipped: the age programs are not installed");
    }
    ok
}

/// A fresh directory of its own for one test.
pub(super) fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "apelora-{name}-{}-{}",
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// An age identity (the organisation's private key, kept by the test as an operator would)
/// and the recipients file made from it, in `dir/keys`.
pub(super) fn keys(dir: &Path) -> (PathBuf, PathBuf) {
    let keys = dir.join("keys");
    std::fs::create_dir_all(&keys).unwrap();
    let identity = keys.join("identity");
    let out = std::process::Command::new("age-keygen")
        .arg("-o")
        .arg(&identity)
        .output()
        .unwrap();
    assert!(out.status.success());
    let out = std::process::Command::new("age-keygen")
        .arg("-y")
        .arg(&identity)
        .output()
        .unwrap();
    assert!(out.status.success());
    let recipients = keys.join("recipients");
    std::fs::write(
        &recipients,
        [b"# the organisation's export key\n".as_slice(), &out.stdout].concat(),
    )
    .unwrap();
    (identity, recipients)
}

/// Export settings for a directory that is a mounted target (it holds the marker file).
fn settings(dir: &Path, recipients: &Path, keep: u32) -> ExportSettings {
    let target = dir.join("exports");
    std::fs::create_dir_all(&target).unwrap();
    std::fs::write(target.join(TARGET_MARKER), b"").unwrap();
    ExportSettings::from_env(|k| match k {
        "APELORA_EXPORT_DIR" => Some(target.display().to_string()),
        "APELORA_EXPORT_AGE_RECIPIENTS" => Some(recipients.display().to_string()),
        "APELORA_EXPORT_KEEP" => Some(keep.to_string()),
        _ => None,
    })
    .unwrap()
    .unwrap()
}

/// What the volume holds in these tests: recognisable bytes, more than one archive piece.
pub(super) fn data() -> Vec<u8> {
    let mut d = b"APELORA-MARKER-the-application's-data\n".repeat(2000);
    d.extend((0..50_000u32).map(|i| (i % 251) as u8));
    d
}

/// An application with one module and its volume, holding [`data`], backed up once.
pub(super) async fn backed_up(
    pool: &Pool,
) -> (MockIncus, Provider, apelora_persistence::BackupRecord) {
    let m = MockIncus::default();
    let provider = Provider::Mock(m.clone());
    ensure_application(pool, "shop").await.unwrap();
    enqueue_job(pool, "instance.create", None, &json!({ "project": "apelora", "name": "shop-db-01", "kind": "container",
        "source": { "protocol": "oci", "server": "https://registry.example", "alias": "postgres:18" }, "start": true,
        "owner": { "application": "shop", "module": "db-01", "replica": 1 },
        "volumes": [{ "name": "data", "sizeMib": 1024, "path": "/data", "pool": "local" }] }), None)
        .await
        .unwrap();
    while crate::run_once(pool, &provider, "test").await.unwrap() {}
    assert_eq!(application_volumes(pool, "shop").await.unwrap().len(), 1);
    m.storage().contents.insert(
        "apelora/local/mock-member-01/shop-db-01-data".into(),
        data(),
    );
    enqueue_job(pool, "volume.backup", None, &json!({ "application": "shop", "project": "apelora", "module": "db-01",
        "volume": "shop-db-01-data", "pool": "local", "member": "mock-member-01", "sizeMib": 1024, "backupPool": "backup" }), None)
        .await
        .unwrap();
    while crate::run_once(pool, &provider, "test").await.unwrap() {}
    let b = volume_backups(pool, "shop", "shop-db-01-data")
        .await
        .unwrap()
        .pop()
        .unwrap();
    (m, provider, b)
}

/// The import directory as the runbook makes it: only the worker's user can write it.
pub(super) fn import_dir(dir: &Path) -> PathBuf {
    let import = dir.join("import");
    std::fs::create_dir_all(&import).unwrap();
    std::fs::set_permissions(&import, std::fs::Permissions::from_mode(0o700)).unwrap();
    import
}

/// Puts a decrypted archive in the import directory as the runbook does: mode 0600.
pub(super) fn stage(path: &Path, bytes: &[u8]) {
    std::fs::write(path, bytes).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
}

/// Queues a job and claims it, as the worker loop would, without running it. Jobs an earlier
/// step claimed are closed first: they hold the volume, and a claim waits for that.
pub(super) async fn claimed(pool: &Pool, kind: &str, payload: serde_json::Value) -> ClaimedJob {
    sqlx::query("UPDATE jobs SET status = 'succeeded' WHERE status = 'running'")
        .execute(pool)
        .await
        .unwrap();
    enqueue_job(pool, kind, None, &payload, None).await.unwrap();
    apelora_persistence::claim_job(pool, "test", 60)
        .await
        .unwrap()
        .unwrap()
}

pub(super) fn export_payload(b: &apelora_persistence::BackupRecord) -> serde_json::Value {
    json!({ "application": "shop", "project": "apelora", "module": "db-01",
            "volume": "shop-db-01-data", "backup": b.name })
}

pub(super) fn sha256_hex(bytes: &[u8]) -> String {
    sha2::Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Every file under `dir`, as paths relative to it, sorted.
fn files(dir: &Path) -> Vec<String> {
    fn walk(root: &Path, dir: &Path, out: &mut Vec<String>) {
        for e in std::fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                walk(root, &p, out);
            } else {
                out.push(p.strip_prefix(root).unwrap().display().to_string());
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out);
    out.sort();
    out
}

pub(super) fn decrypt(identity: &Path, file: &Path) -> std::process::Output {
    std::process::Command::new("age")
        .arg("--decrypt")
        .arg("-i")
        .arg(identity)
        .arg(file)
        .output()
        .unwrap()
}

#[test]
fn recipients_are_public_age_keys_only() {
    let ok = parse_recipients(
        "# export key\n\nage1ql3z7hjy54pw3hyww5ayyfg7zqgvc7w3j2elw8zmrj2kg5sfn9aqmcac8p\n",
    )
    .unwrap();
    assert_eq!(
        ok,
        ["age1ql3z7hjy54pw3hyww5ayyfg7zqgvc7w3j2elw8zmrj2kg5sfn9aqmcac8p"]
    );
    let private = "AGE-SECRET-KEY-1QQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQ";
    let e = parse_recipients(&format!("age1abc\n{private}\n")).unwrap_err();
    assert!(e.contains("private key"), "{e}");
    assert!(!e.contains(private), "the key is never repeated: {e}");
    assert!(
        // Built here, so the source holds no key header for the secret scan to find.
        parse_recipients(&format!("-----BEGIN {} PRIVATE KEY-----\n", "OPENSSH"))
            .unwrap_err()
            .contains("private key")
    );
    assert!(
        parse_recipients("# nothing here\n")
            .unwrap_err()
            .contains("no age recipient")
    );
    assert!(
        parse_recipients("ssh-ed25519 AAAAC3Nz user@host\n")
            .unwrap_err()
            .contains("age1")
    );
}

#[test]
fn settings_need_an_absolute_directory_and_a_recipients_file() {
    assert_eq!(
        ExportSettings::from_env(|_| None),
        Ok(None),
        "off unless the directory is set"
    );
    let dir = scratch("settings");
    let recipients = dir.join("recipients");
    std::fs::write(
        &recipients,
        "age1ql3z7hjy54pw3hyww5ayyfg7zqgvc7w3j2elw8zmrj2kg5sfn9aqmcac8p\n",
    )
    .unwrap();
    let env = |d: &'static str, r: Option<String>, keep: Option<&'static str>| {
        move |k: &str| match k {
            "APELORA_EXPORT_DIR" => Some(d.to_owned()),
            "APELORA_EXPORT_AGE_RECIPIENTS" => r.clone(),
            "APELORA_EXPORT_KEEP" => keep.map(str::to_owned),
            _ => None,
        }
    };
    let e = ExportSettings::from_env(env("exports", Some(recipients.display().to_string()), None))
        .unwrap_err();
    assert!(
        e.contains("APELORA_EXPORT_DIR") && e.contains("absolute"),
        "{e}"
    );
    let e = ExportSettings::from_env(env("/srv/exports", None, None)).unwrap_err();
    assert!(e.contains("APELORA_EXPORT_AGE_RECIPIENTS"), "{e}");
    let e = ExportSettings::from_env(env(
        "/srv/exports",
        Some("/nonexistent/recipients".into()),
        None,
    ))
    .unwrap_err();
    assert!(
        e.contains("APELORA_EXPORT_AGE_RECIPIENTS") && e.contains("/nonexistent/recipients"),
        "{e}"
    );
    let e = ExportSettings::from_env(env(
        "/srv/exports",
        Some(recipients.display().to_string()),
        Some("many"),
    ))
    .unwrap_err();
    assert!(e.contains("APELORA_EXPORT_KEEP"), "{e}");
    let s = ExportSettings::from_env(env(
        "/srv/exports",
        Some(recipients.display().to_string()),
        None,
    ))
    .unwrap()
    .unwrap();
    assert_eq!(s.directory(), Some(Path::new("/srv/exports")));
    assert_eq!(s.keep, 0, "keep every export unless told otherwise");
    assert_eq!(s.recipients.len(), 1);
    std::fs::remove_dir_all(dir).unwrap();

    assert_eq!(import_dir_from_env(|_| None), Ok(None));
    assert!(
        import_dir_from_env(|_| Some("import".into()))
            .unwrap_err()
            .contains("absolute")
    );
}

#[test]
fn a_full_disk_is_named_as_such() {
    let full = std::io::Error::from(std::io::ErrorKind::StorageFull);
    assert_eq!(describe_io(&full), "the export directory is full");
    let other = std::io::Error::from(std::io::ErrorKind::PermissionDenied);
    assert!(
        describe_io(&other).contains("permission"),
        "{}",
        describe_io(&other)
    );
}

#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn an_export_is_encrypted_checked_recorded_and_unreadable_without_the_key(pool: Pool) {
    if !age_available() {
        return;
    }
    let dir = scratch("export");
    let (identity, recipients) = keys(&dir);
    let s = settings(&dir, &recipients, 0);
    let (m, provider, b) = backed_up(&pool).await;

    let job = claimed(&pool, "volume.export", export_payload(&b)).await;
    let outcome = run_export_job(&pool, &provider, &job, Some(&s))
        .await
        .unwrap();
    assert_eq!(outcome, Outcome::Succeeded);

    // The record, and the three files it names, with nothing left over.
    let r = export_record(&pool, job.id).await.unwrap().unwrap();
    assert_eq!(
        (r.application.as_str(), r.source.as_str(), r.backup.as_str()),
        ("shop", "shop-db-01-data", b.name.as_str())
    );
    let short = &job.id.simple().to_string()[..8];
    assert_eq!(
        r.location,
        format!("shop/shop-db-01-data/{}.{short}.tar.gz.age", b.name)
    );
    let file = s.directory().unwrap().join(&r.location);
    assert_eq!(
        files(s.directory().unwrap()),
        [
            TARGET_MARKER.to_owned(),
            r.location.clone(),
            format!("{}.json", r.location),
            format!("{}.sha256", r.location),
        ]
    );
    for f in [
        &file,
        &file.with_extension("age.json"),
        &file.with_extension("age.sha256"),
    ] {
        assert_eq!(
            std::fs::metadata(f).unwrap().permissions().mode() & 0o777,
            0o600,
            "{f:?}"
        );
    }
    assert_eq!(
        std::fs::metadata(file.parent().unwrap())
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );

    // Encrypted: the age header, and none of the data in the clear.
    let bytes = std::fs::read(&file).unwrap();
    assert!(bytes.starts_with(b"age-encryption.org/v1\n"));
    assert!(
        !bytes.windows(14).any(|w| w == b"APELORA-MARKER"),
        "the data must not be readable in the file"
    );
    assert_eq!(r.encrypted_bytes, bytes.len() as i64);
    assert_eq!(r.encrypted_sha256, sha256_hex(&bytes));
    let line = std::fs::read_to_string(file.with_extension("age.sha256")).unwrap();
    assert_eq!(
        line,
        format!(
            "{}  {}\n",
            r.encrypted_sha256,
            file.file_name().unwrap().to_string_lossy()
        )
    );
    let manifest: serde_json::Value =
        serde_json::from_slice(&std::fs::read(file.with_extension("age.json")).unwrap()).unwrap();
    assert_eq!(manifest["format"], "apelora-volume-export/1");
    assert_eq!(manifest["exportId"], job.id.to_string());
    assert_eq!(manifest["backup"], b.name.as_str());
    assert_eq!(manifest["archive"]["sha256"], r.archive_sha256.as_str());
    assert_eq!(manifest["encrypted"]["sha256"], r.encrypted_sha256.as_str());
    assert_eq!(manifest["encrypted"]["recipients"], json!(s.recipients));

    // The archive Incus made on the member is gone.
    assert!(
        m.storage().archives.is_empty(),
        "the archive in Incus is deleted"
    );

    // With the key: the archive, whose checksum Apelora recorded, holding the data.
    let out = decrypt(&identity, &file);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(sha256_hex(&out.stdout), r.archive_sha256);
    assert_eq!(r.archive_bytes, out.stdout.len() as i64);
    assert!(out.stdout.windows(14).any(|w| w == b"APELORA-MARKER"));
    // Without it: nothing.
    let (other, _) = keys(&dir.join("other"));
    let out = decrypt(&other, &file);
    assert!(!out.status.success(), "another key cannot read it");
    assert!(out.stdout.is_empty());

    let audit = apelora_persistence::recent_audit(&pool, 20).await.unwrap();
    let e = audit
        .iter()
        .find(|e| e.action == "application.volume.exported")
        .unwrap();
    assert_eq!(e.target, "apelora/shop-db-01-data");
    std::fs::remove_dir_all(dir).unwrap();
}

#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn an_export_refuses_a_directory_that_is_not_the_mounted_target(pool: Pool) {
    if !age_available() {
        return;
    }
    let dir = scratch("unmounted");
    let (_, recipients) = keys(&dir);
    let s = settings(&dir, &recipients, 0);
    std::fs::remove_file(s.directory().unwrap().join(TARGET_MARKER)).unwrap();
    let (m, provider, b) = backed_up(&pool).await;
    let job = claimed(&pool, "volume.export", export_payload(&b)).await;
    let Outcome::Failed(why) = run_export_job(&pool, &provider, &job, Some(&s))
        .await
        .unwrap()
    else {
        panic!("expected a failure");
    };
    assert!(
        why.contains(TARGET_MARKER) && why.contains("mounted"),
        "{why}"
    );
    assert!(
        files(s.directory().unwrap()).is_empty(),
        "nothing written to the member's own disk"
    );
    assert!(
        m.storage().archives.is_empty(),
        "Incus was not asked for an archive"
    );
    assert!(export_record(&pool, job.id).await.unwrap().is_none());

    // Marked, but the application's folder is a link out of the target: not followed.
    std::fs::write(s.directory().unwrap().join(TARGET_MARKER), b"").unwrap();
    let outside = dir.join("outside");
    std::fs::create_dir_all(outside.join("shop-db-01-data")).unwrap();
    std::os::unix::fs::symlink(&outside, s.directory().unwrap().join("shop")).unwrap();
    let job = claimed(&pool, "volume.export", export_payload(&b)).await;
    let Outcome::Failed(why) = run_export_job(&pool, &provider, &job, Some(&s))
        .await
        .unwrap()
    else {
        panic!("expected a failure");
    };
    assert!(why.contains("not a directory"), "{why}");
    assert!(
        files(&outside).is_empty(),
        "nothing written outside the target"
    );
    assert!(m.storage().archives.is_empty());
    std::fs::remove_dir_all(dir).unwrap();
}

#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn a_failed_export_leaves_no_file_and_no_archive_in_incus(pool: Pool) {
    if !age_available() {
        return;
    }
    let dir = scratch("failed");
    let (_, recipients) = keys(&dir);
    let s = settings(&dir, &recipients, 0);
    let (m, provider, b) = backed_up(&pool).await;

    // The download breaks part-way.
    m.storage().cut_archive.insert(b.name.clone());
    let job = claimed(&pool, "volume.export", export_payload(&b)).await;
    let Outcome::Failed(why) = run_export_job(&pool, &provider, &job, Some(&s))
        .await
        .unwrap()
    else {
        panic!("expected a failure");
    };
    assert!(why.contains("connection was reset"), "{why}");
    assert_eq!(
        files(s.directory().unwrap()),
        [TARGET_MARKER],
        "no partial or final file"
    );
    assert!(m.storage().archives.is_empty());
    assert!(export_record(&pool, job.id).await.unwrap().is_none());
    m.storage().cut_archive.clear();

    // The directory cannot be written (as on a read-only or full share).
    let volume_dir = s.directory().unwrap().join("shop/shop-db-01-data");
    std::fs::create_dir_all(&volume_dir).unwrap();
    std::fs::set_permissions(&volume_dir, std::fs::Permissions::from_mode(0o500)).unwrap();
    let job = claimed(&pool, "volume.export", export_payload(&b)).await;
    let Outcome::Failed(why) = run_export_job(&pool, &provider, &job, Some(&s))
        .await
        .unwrap()
    else {
        panic!("expected a failure");
    };
    assert!(why.contains("permission"), "{why}");
    assert!(m.storage().archives.is_empty());
    std::fs::set_permissions(&volume_dir, std::fs::Permissions::from_mode(0o700)).unwrap();

    // The project does not allow Incus backups: the job says which setting is missing.
    m.storage().backups_blocked = true;
    let job = claimed(&pool, "volume.export", export_payload(&b)).await;
    let Outcome::Failed(why) = run_export_job(&pool, &provider, &job, Some(&s))
        .await
        .unwrap()
    else {
        panic!("expected a failure");
    };
    assert!(why.contains("restricted.backups=allow"), "{why}");
    m.storage().backups_blocked = false;

    // Not configured, or a backup Apelora does not record: refused, nothing to retry.
    let job = claimed(&pool, "volume.export", export_payload(&b)).await;
    let Outcome::Rejected(why) = run_export_job(&pool, &provider, &job, None).await.unwrap() else {
        panic!("expected a refusal");
    };
    assert!(why.contains("APELORA_EXPORT_DIR"), "{why}");
    let mut gone = export_payload(&b);
    gone["backup"] = json!("shop-db-01-data-bk-19990101000000");
    let job = claimed(&pool, "volume.export", gone).await;
    let Outcome::Rejected(why) = run_export_job(&pool, &provider, &job, Some(&s))
        .await
        .unwrap()
    else {
        panic!("expected a refusal");
    };
    assert!(why.contains("not recorded"), "{why}");
    assert_eq!(files(s.directory().unwrap()), [TARGET_MARKER]);
    std::fs::remove_dir_all(dir).unwrap();
}

#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn retention_deletes_only_the_oldest_exports_apelora_recorded(pool: Pool) {
    if !age_available() {
        return;
    }
    let dir = scratch("retention");
    let (_, recipients) = keys(&dir);
    let s = settings(&dir, &recipients, 1);
    let (_, provider, b) = backed_up(&pool).await;
    let theirs = s
        .directory()
        .unwrap()
        .join("shop/shop-db-01-data/kept-by-the-organisation.tar.gz.age");
    let first = claimed(&pool, "volume.export", export_payload(&b)).await;
    assert_eq!(
        run_export_job(&pool, &provider, &first, Some(&s))
            .await
            .unwrap(),
        Outcome::Succeeded
    );
    std::fs::write(&theirs, b"not Apelora's").unwrap();
    let second = claimed(&pool, "volume.export", export_payload(&b)).await;
    assert_eq!(
        run_export_job(&pool, &provider, &second, Some(&s))
            .await
            .unwrap(),
        Outcome::Succeeded
    );

    let all = volume_exports(&pool, "shop", "shop-db-01-data")
        .await
        .unwrap();
    assert_eq!(all.len(), 2, "the records stay");
    let old = all.iter().find(|e| e.id == first.id).unwrap();
    let new = all.iter().find(|e| e.id == second.id).unwrap();
    assert!(old.pruned_at.is_some() && new.pruned_at.is_none());
    for suffix in ["", ".sha256", ".json"] {
        assert!(
            !s.directory()
                .unwrap()
                .join(format!("{}{suffix}", old.location))
                .exists()
        );
        assert!(
            s.directory()
                .unwrap()
                .join(format!("{}{suffix}", new.location))
                .exists()
        );
    }
    assert!(
        theirs.exists(),
        "a file Apelora did not write is never touched"
    );
    let audit = apelora_persistence::recent_audit(&pool, 30).await.unwrap();
    assert_eq!(
        audit
            .iter()
            .filter(|e| e.action == "application.volume.export.pruned")
            .count(),
        1
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn an_export_comes_back_as_a_backup_and_restores_the_data(pool: Pool) {
    if !age_available() {
        return;
    }
    let dir = scratch("import");
    let (identity, recipients) = keys(&dir);
    let s = settings(&dir, &recipients, 0);
    let (m, provider, b) = backed_up(&pool).await;
    let job = claimed(&pool, "volume.export", export_payload(&b)).await;
    assert_eq!(
        run_export_job(&pool, &provider, &job, Some(&s))
            .await
            .unwrap(),
        Outcome::Succeeded
    );
    let r = export_record(&pool, job.id).await.unwrap().unwrap();

    // The data changes after the export; the export must bring the old data back.
    m.storage().contents.insert(
        "apelora/local/mock-member-01/shop-db-01-data".into(),
        b"overwritten".to_vec(),
    );

    // The operator decrypts where the key is and puts the archive in the import directory.
    let import = import_dir(&dir);
    let staged = import.join(apelora_domain::storage::staged_name(&r.location).unwrap());
    let out = decrypt(&identity, &s.directory().unwrap().join(&r.location));
    assert!(out.status.success());
    stage(&staged, &out.stdout);

    let payload = json!({ "application": "shop", "project": "apelora", "module": "db-01",
        "volume": "shop-db-01-data", "member": "mock-member-01", "export": job.id,
        "backupPool": "backup", "backupName": "shop-db-01-data-im-20261212120000" });
    let imp = claimed(&pool, "volume.import", payload.clone()).await;
    let outcome = run_import_job(&pool, &provider, &imp, Some(&import))
        .await
        .unwrap();
    assert_eq!(outcome, Outcome::Succeeded);
    assert!(
        !staged.exists(),
        "the unencrypted archive is deleted once imported"
    );
    let copy = volume_backups(&pool, "shop", "shop-db-01-data")
        .await
        .unwrap()
        .into_iter()
        .find(|c| c.imported_from == Some(job.id))
        .unwrap();
    assert_eq!(copy.name, "shop-db-01-data-im-20261212120000");
    assert_eq!(copy.storage_pool, "backup");
    assert_ne!(
        copy.member, "mock-member-01",
        "on another member than the volume's"
    );
    let key = format!("apelora/backup/{}/{}", copy.member, copy.name);
    assert_eq!(
        m.storage().contents[&key],
        data(),
        "the exported data, intact"
    );
    let audit = apelora_persistence::recent_audit(&pool, 30).await.unwrap();
    assert!(
        audit
            .iter()
            .any(|e| e.action == "application.volume.imported")
    );

    // The ordinary restore brings it into the module's volume.
    sqlx::query("UPDATE jobs SET status = 'succeeded' WHERE status = 'running'")
        .execute(&pool)
        .await
        .unwrap();
    provider
        .change_state(
            "apelora",
            "shop-db-01",
            apelora_domain::InstanceAction::Stop,
            false,
        )
        .await
        .unwrap();
    enqueue_job(
        &pool,
        "volume.restore",
        None,
        &json!({ "application": "shop", "project": "apelora", "module": "db-01",
        "volume": "shop-db-01-data", "pool": "local", "member": "mock-member-01", "sizeMib": 1024,
        "backup": copy.name, "backupPool": copy.storage_pool, "backupMember": copy.member }),
        None,
    )
    .await
    .unwrap();
    while crate::run_once(&pool, &provider, "test").await.unwrap() {}
    assert_eq!(
        m.storage().contents["apelora/local/mock-member-01/shop-db-01-data"],
        data(),
        "the volume holds the exported data again"
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn an_import_takes_only_the_archive_apelora_recorded(pool: Pool) {
    if !age_available() {
        return;
    }
    let dir = scratch("tampered");
    let (identity, recipients) = keys(&dir);
    let s = settings(&dir, &recipients, 0);
    let (m, provider, b) = backed_up(&pool).await;
    let job = claimed(&pool, "volume.export", export_payload(&b)).await;
    assert_eq!(
        run_export_job(&pool, &provider, &job, Some(&s))
            .await
            .unwrap(),
        Outcome::Succeeded
    );
    let r = export_record(&pool, job.id).await.unwrap().unwrap();
    let import = import_dir(&dir);
    let staged = import.join(apelora_domain::storage::staged_name(&r.location).unwrap());
    let payload = json!({ "application": "shop", "project": "apelora", "module": "db-01",
        "volume": "shop-db-01-data", "member": "mock-member-01", "export": job.id,
        "backupPool": "backup", "backupName": "shop-db-01-data-im-20261212120000" });
    let imports = || m.storage().imports.len();

    // Nothing staged yet.
    let imp = claimed(&pool, "volume.import", payload.clone()).await;
    let Outcome::Rejected(why) = run_import_job(&pool, &provider, &imp, Some(&import))
        .await
        .unwrap()
    else {
        panic!("expected a refusal");
    };
    assert!(
        why.contains(&staged.file_name().unwrap().to_string_lossy().to_string()),
        "{why}"
    );

    // A different archive of the same size, encrypted to the same public key by anyone.
    let mut forged = decrypt(&identity, &s.directory().unwrap().join(&r.location)).stdout;
    let last = forged.len() - 1;
    forged[last] ^= 0xff;
    stage(&staged, &forged);
    let imp = claimed(&pool, "volume.import", payload.clone()).await;
    let Outcome::Rejected(why) = run_import_job(&pool, &provider, &imp, Some(&import))
        .await
        .unwrap()
    else {
        panic!("expected a refusal");
    };
    assert!(why.contains("SHA-256"), "{why}");
    assert_eq!(imports(), 0, "nothing was imported");

    // The right archive, but others could have changed it after the check: refused.
    let genuine = decrypt(&identity, &s.directory().unwrap().join(&r.location)).stdout;
    stage(&staged, &genuine);
    for (file_mode, dir_mode) in [(0o640, 0o700), (0o600, 0o770)] {
        std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(file_mode)).unwrap();
        std::fs::set_permissions(&import, std::fs::Permissions::from_mode(dir_mode)).unwrap();
        let imp = claimed(&pool, "volume.import", payload.clone()).await;
        let Outcome::Rejected(why) = run_import_job(&pool, &provider, &imp, Some(&import))
            .await
            .unwrap()
        else {
            panic!("expected a refusal with file {file_mode:o}, directory {dir_mode:o}");
        };
        assert!(why.contains("can be changed by others"), "{why}");
    }
    std::fs::set_permissions(&import, std::fs::Permissions::from_mode(0o700)).unwrap();
    // A second name for the same file (a hard link someone else holds) is refused too.
    std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o600)).unwrap();
    let other_name = dir.join("other-name.tar.gz");
    std::fs::hard_link(&staged, &other_name).unwrap();
    let imp = claimed(&pool, "volume.import", payload.clone()).await;
    let Outcome::Rejected(why) = run_import_job(&pool, &provider, &imp, Some(&import))
        .await
        .unwrap()
    else {
        panic!("expected a refusal of a file with two links");
    };
    assert!(why.contains("one link"), "{why}");
    std::fs::remove_file(&other_name).unwrap();
    assert_eq!(imports(), 0, "nothing was imported");

    // A link to another file is not followed.
    std::fs::remove_file(&staged).unwrap();
    let elsewhere = dir.join("elsewhere.tar.gz");
    std::fs::write(
        &elsewhere,
        decrypt(&identity, &s.directory().unwrap().join(&r.location)).stdout,
    )
    .unwrap();
    std::os::unix::fs::symlink(&elsewhere, &staged).unwrap();
    let imp = claimed(&pool, "volume.import", payload.clone()).await;
    let Outcome::Rejected(why) = run_import_job(&pool, &provider, &imp, Some(&import))
        .await
        .unwrap()
    else {
        panic!("expected a refusal");
    };
    assert!(why.contains("regular file"), "{why}");
    assert_eq!(imports(), 0);

    // Not configured.
    let imp = claimed(&pool, "volume.import", payload).await;
    let Outcome::Rejected(why) = run_import_job(&pool, &provider, &imp, None).await.unwrap() else {
        panic!("expected a refusal");
    };
    assert!(why.contains("APELORA_IMPORT_DIR"), "{why}");
    std::fs::remove_dir_all(dir).unwrap();
}

#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn scheduled_backups_are_exported_when_asked(pool: Pool) {
    let (_, provider, _) = backed_up(&pool).await;
    let id = application_volumes(&pool, "shop").await.unwrap()[0].id;
    apelora_persistence::set_volume_schedules(&pool, id, None, Some((60, 2)))
        .await
        .unwrap();
    sqlx::query("UPDATE volumes SET next_backup_at = now() - interval '1 second'")
        .execute(&pool)
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(1100)).await; // backup names carry the second
    crate::storage::scheduled_pass(&pool, &provider, Some("backup"), true)
        .await
        .unwrap();
    let queued: Vec<serde_json::Value> =
        sqlx::query_scalar("SELECT payload FROM jobs WHERE kind = 'volume.export'")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(queued.len(), 1, "{queued:?}");
    let newest = volume_backups(&pool, "shop", "shop-db-01-data")
        .await
        .unwrap()
        .into_iter()
        .find(|b| b.scheduled)
        .unwrap();
    assert_eq!(queued[0]["backup"], newest.name.as_str());
    assert_eq!(queued[0]["scheduled"], true);
}
