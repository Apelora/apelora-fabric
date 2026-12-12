// SPDX-License-Identifier: AGPL-3.0-only
// Exports to an object store with write-once retention (ADR 0028 amendment 1), against the
// mock Incus, the real `age` program and a stand-in store served on a loopback port. The
// stand-in keeps versions, checks each part's SHA-256, refuses to delete a retained version
// and can be told to misbehave. Evidence level: MOCK VERIFIED (the real store is the lab drill's).
#![allow(clippy::unwrap_used, reason = "test fixtures")]

use std::collections::{BTreeMap, HashMap};
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use apelora_persistence::{Outcome, Pool, exports::export_record, volume_backups};
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use serde_json::json;

use super::tests::{
    age_available, backed_up, claimed, data, decrypt, export_payload, import_dir, keys, scratch,
    sha256_hex, stage,
};
use super::*;

const ACCESS: &str = "STANDINACCESS";
const BUCKET: &str = "apelora-exports";

#[derive(Clone, Debug)]
struct Version {
    id: String,
    data: Vec<u8>,
    sha256: String,
    mode: String,
    until: String,
}

#[derive(Default)]
struct Upload {
    key: String,
    parts: BTreeMap<u32, (Vec<u8>, [u8; 32])>,
    mode: String,
    until: String,
}

/// What the stand-in holds and how it should misbehave.
#[derive(Default)]
struct Bucket {
    lock_off: bool,
    fail_part: Option<u32>,
    no_checksum: bool,
    wrong_checksum: bool,
    governance_only: bool,
    objects: HashMap<String, Vec<Version>>,
    uploads: HashMap<String, Upload>,
    aborted: Vec<String>,
    unsigned: u32,
    next: u32,
}

type Shared = Arc<Mutex<Bucket>>;

fn error(status: StatusCode, code: &str) -> Response {
    (
        status,
        format!("<?xml version=\"1.0\"?><Error><Code>{code}</Code><Message>stand-in says no</Message></Error>"),
    )
        .into_response()
}

fn b64sum(bytes: &[u8]) -> String {
    objectstore::b64(&Sha256::digest(bytes))
}

async fn serve(
    State(b): State<Shared>,
    method: Method,
    uri: Uri,
    h: HeaderMap,
    body: Bytes,
) -> Response {
    let header = |k: &str| {
        h.get(k)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_owned()
    };
    let mut b = b.lock().unwrap();
    // Only signed requests from the configured access key.
    if !header("authorization").contains(&format!("Credential={ACCESS}/")) {
        b.unsigned += 1;
        return error(StatusCode::FORBIDDEN, "AccessDenied");
    }
    let path = uri.path().trim_start_matches('/');
    let (bucket, key) = path.split_once('/').unwrap_or((path, ""));
    assert_eq!(
        bucket, BUCKET,
        "path-style requests to the configured bucket"
    );
    let q: HashMap<String, String> = uri
        .query()
        .unwrap_or("")
        .split('&')
        .filter(|p| !p.is_empty())
        .map(|p| {
            let (k, v) = p.split_once('=').unwrap_or((p, ""));
            (
                k.to_owned(),
                v.replace("%2F", "/")
                    .replace("%2B", "+")
                    .replace("%3D", "="),
            )
        })
        .collect();
    let now = time::OffsetDateTime::now_utc();
    match (method.as_str(), key.is_empty()) {
        ("GET", true) if q.contains_key("object-lock") => {
            if b.lock_off {
                error(
                    StatusCode::NOT_FOUND,
                    "ObjectLockConfigurationNotFoundError",
                )
            } else {
                "<ObjectLockConfiguration><ObjectLockEnabled>Enabled</ObjectLockEnabled></ObjectLockConfiguration>".into_response()
            }
        }
        ("POST", false) if q.contains_key("uploads") => {
            assert_eq!(header("x-amz-checksum-algorithm"), "SHA256");
            b.next += 1;
            let id = format!("up/{}+=", b.next);
            b.uploads.insert(
                id.clone(),
                Upload {
                    key: key.to_owned(),
                    mode: header("x-amz-object-lock-mode"),
                    until: header("x-amz-object-lock-retain-until-date"),
                    ..Upload::default()
                },
            );
            format!("<InitiateMultipartUploadResult><UploadId>{id}</UploadId></InitiateMultipartUploadResult>").into_response()
        }
        ("PUT", false) if q.contains_key("partNumber") => {
            let n: u32 = q["partNumber"].parse().unwrap();
            if b.fail_part == Some(n) {
                return error(StatusCode::INTERNAL_SERVER_ERROR, "InternalError");
            }
            if header("x-amz-checksum-sha256") != b64sum(&body) {
                return error(StatusCode::BAD_REQUEST, "BadDigest");
            }
            let Some(u) = b.uploads.get_mut(&q["uploadId"]) else {
                return error(StatusCode::NOT_FOUND, "NoSuchUpload");
            };
            u.parts
                .insert(n, (body.to_vec(), Sha256::digest(&body).into()));
            (
                [
                    ("etag", format!("\"etag-{n}\"")),
                    ("x-amz-checksum-sha256", b64sum(&body)),
                ],
                "",
            )
                .into_response()
        }
        ("POST", false) if q.contains_key("uploadId") => {
            let Some(u) = b.uploads.remove(&q["uploadId"]) else {
                return error(StatusCode::NOT_FOUND, "NoSuchUpload");
            };
            let text = String::from_utf8_lossy(&body);
            assert_eq!(
                text.matches("<Part>").count(),
                u.parts.len(),
                "every part listed"
            );
            let digests: Vec<[u8; 32]> = u.parts.values().map(|(_, d)| *d).collect();
            let data: Vec<u8> = u.parts.values().flat_map(|(d, _)| d.clone()).collect();
            b.next += 1;
            let v = Version {
                id: format!("v{}", b.next),
                data,
                sha256: objectstore::composite_sha256(&digests),
                mode: u.mode,
                until: u.until,
            };
            b.objects.entry(u.key).or_default().push(v.clone());
            (
                [("x-amz-version-id", v.id)],
                "<CompleteMultipartUploadResult/>",
            )
                .into_response()
        }
        ("DELETE", false) if q.contains_key("uploadId") => {
            b.uploads.remove(&q["uploadId"]);
            b.aborted.push(key.to_owned());
            StatusCode::NO_CONTENT.into_response()
        }
        ("PUT", false) if q.is_empty() => {
            if header("x-amz-checksum-sha256") != b64sum(&body) {
                return error(StatusCode::BAD_REQUEST, "BadDigest");
            }
            b.next += 1;
            let v = Version {
                id: format!("v{}", b.next),
                data: body.to_vec(),
                sha256: b64sum(&body),
                mode: header("x-amz-object-lock-mode"),
                until: header("x-amz-object-lock-retain-until-date"),
            };
            b.objects.entry(key.to_owned()).or_default().push(v.clone());
            ([("x-amz-version-id", v.id)], "").into_response()
        }
        (m, false) if m == "HEAD" || (m == "GET" && !q.contains_key("retention")) => {
            let Some(v) = find(&b, key, q.get("versionId")) else {
                return error(StatusCode::NOT_FOUND, "NoSuchKey");
            };
            let mut sum = v.sha256.clone();
            if b.wrong_checksum {
                sum = b64sum(b"something else");
            }
            let mut headers = vec![("x-amz-version-id", v.id.clone())];
            if !b.no_checksum && header("x-amz-checksum-mode") == "ENABLED" {
                headers.push(("x-amz-checksum-sha256", sum));
            }
            let headers: Vec<(String, String)> = headers
                .into_iter()
                .map(|(k, v)| (k.to_owned(), v))
                .collect();
            let mut res = v.data.clone().into_response();
            for (k, val) in headers {
                res.headers_mut().insert(
                    axum::http::HeaderName::from_bytes(k.as_bytes()).unwrap(),
                    val.parse().unwrap(),
                );
            }
            res
        }
        ("GET", false) if q.contains_key("retention") => {
            let Some(v) = find(&b, key, q.get("versionId")) else {
                return error(StatusCode::NOT_FOUND, "NoSuchKey");
            };
            let mode = if b.governance_only {
                "GOVERNANCE".into()
            } else {
                v.mode.clone()
            };
            format!(
                "<Retention><Mode>{mode}</Mode><RetainUntilDate>{}</RetainUntilDate></Retention>",
                v.until
            )
            .into_response()
        }
        ("DELETE", false) if q.contains_key("versionId") => {
            let Some(v) = find(&b, key, q.get("versionId")) else {
                return error(StatusCode::NOT_FOUND, "NoSuchVersion");
            };
            let until = time::OffsetDateTime::parse(
                &v.until,
                &time::format_description::well_known::Rfc3339,
            );
            if until.is_ok_and(|u| u > now) {
                return error(StatusCode::FORBIDDEN, "AccessDenied");
            }
            StatusCode::NO_CONTENT.into_response()
        }
        _ => error(StatusCode::NOT_IMPLEMENTED, "NotImplemented"),
    }
}

fn find(b: &Bucket, key: &str, version: Option<&String>) -> Option<Version> {
    let versions = b.objects.get(key)?;
    match version {
        Some(id) => versions.iter().find(|v| &v.id == id).cloned(),
        None => versions.last().cloned(),
    }
}

/// Starts the stand-in on a loopback port; returns its address and its state.
async fn stand_in() -> (String, Shared) {
    let shared: Shared = Arc::default();
    // Parts are 16 MiB and more: no body limit.
    let app = axum::Router::new()
        .fallback(serve)
        .layer(axum::extract::DefaultBodyLimit::disable())
        .with_state(shared.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (format!("http://{addr}"), shared)
}

/// Credential files as the runbook makes them (mode 0600), and the settings naming them.
fn store_settings(dir: &Path, url: &str, recipients: &Path) -> ExportSettings {
    let creds = dir.join("store");
    std::fs::create_dir_all(&creds).unwrap();
    for (name, value) in [("access", ACCESS), ("secret", "STAND-IN-SECRET-7c1d")] {
        let p = creds.join(name);
        std::fs::write(&p, format!("{value}\n")).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    let path = |n: &str| creds.join(n).display().to_string();
    let (a, s, r) = (
        path("access"),
        path("secret"),
        recipients.display().to_string(),
    );
    ExportSettings::from_env(|k| match k {
        "APELORA_EXPORT_STORE_URL" => Some(url.to_owned()),
        "APELORA_EXPORT_STORE_BUCKET" => Some(BUCKET.into()),
        "APELORA_EXPORT_STORE_ACCESS_KEY_FILE" => Some(a.clone()),
        "APELORA_EXPORT_STORE_SECRET_KEY_FILE" => Some(s.clone()),
        "APELORA_EXPORT_RETAIN_DAYS" => Some("30".into()),
        "APELORA_EXPORT_AGE_RECIPIENTS" => Some(r.clone()),
        _ => None,
    })
    .unwrap()
    .unwrap()
}

#[test]
fn exports_go_to_one_place_and_the_store_keeps_them_by_retention() {
    let dir = scratch("store-settings");
    let recipients = dir.join("recipients");
    std::fs::write(
        &recipients,
        "age1ql3z7hjy54pw3hyww5ayyfg7zqgvc7w3j2elw8zmrj2kg5sfn9aqmcac8p\n",
    )
    .unwrap();
    let r = recipients.display().to_string();
    let base = |extra: &'static [(&'static str, &'static str)]| {
        let r = r.clone();
        move |k: &str| -> Option<String> {
            if let Some((_, v)) = extra.iter().find(|(n, _)| *n == k) {
                return Some((*v).to_owned());
            }
            match k {
                "APELORA_EXPORT_STORE_URL" => Some("https://store.example.org".into()),
                "APELORA_EXPORT_STORE_BUCKET" => Some(BUCKET.into()),
                "APELORA_EXPORT_STORE_ACCESS_KEY_FILE" => Some("/etc/apelora/a".into()),
                "APELORA_EXPORT_STORE_SECRET_KEY_FILE" => Some("/etc/apelora/s".into()),
                "APELORA_EXPORT_RETAIN_DAYS" => Some("30".into()),
                "APELORA_EXPORT_AGE_RECIPIENTS" => Some(r.clone()),
                _ => None,
            }
        }
    };
    let s = ExportSettings::from_env(base(&[])).unwrap().unwrap();
    assert_eq!(s.target_kind(), "object-store");
    assert_eq!(s.directory(), None);
    assert_eq!(s.store().unwrap().retain_days, 30);
    let e = ExportSettings::from_env(base(&[("APELORA_EXPORT_DIR", "/srv/exports")])).unwrap_err();
    assert!(e.contains("both set"), "{e}");
    let e = ExportSettings::from_env(base(&[("APELORA_EXPORT_KEEP", "14")])).unwrap_err();
    assert!(
        e.contains("APELORA_EXPORT_KEEP applies to an export directory only"),
        "{e}"
    );
    assert!(ExportSettings::from_env(base(&[("APELORA_EXPORT_KEEP", "0")])).is_ok());
    let e = ExportSettings::from_env(base(&[("APELORA_EXPORT_AGE_RECIPIENTS", "")])).unwrap_err();
    assert!(e.contains("always encrypted"), "{e}");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn parts_are_large_enough_for_the_largest_archive_and_never_too_small() {
    const MIB: usize = 1024 * 1024;
    assert_eq!(part_size(Some(1000)), objectstore::MIN_PART);
    assert_eq!(part_size(None), 64 * MIB);
    // 1 TiB: under 10 000 parts, in whole MiB.
    let tib = 1u64 << 40;
    let p = part_size(Some(tib));
    assert_eq!(p % MIB, 0);
    assert!(
        (tib + tib / 100).div_ceil(p as u64) < objectstore::MAX_PARTS,
        "{p}"
    );
    assert_eq!(part_size(Some(u64::MAX / 2)), objectstore::MAX_PART);
}

/// A volume whose archive needs two parts: more than the smallest part.
fn large_data() -> Vec<u8> {
    let mut d = data();
    d.extend(
        (0..objectstore::MIN_PART as u32 + 4096)
            .map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8),
    );
    d
}

#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn an_export_goes_to_the_object_store_write_once_and_comes_back(pool: Pool) {
    if !age_available() {
        return;
    }
    let dir = scratch("store-export");
    let (identity, recipients) = keys(&dir);
    let (url, bucket) = stand_in().await;
    let s = store_settings(&dir, &url, &recipients);
    let (m, provider, b) = backed_up(&pool).await;
    let (m, provider, b) = (m, provider, b);
    // A larger backup copy, so the archive goes in more than one part.
    m.storage().contents.insert(
        format!("apelora/backup/{}/{}", b.member, b.name),
        large_data(),
    );

    let job = claimed(&pool, "volume.export", export_payload(&b)).await;
    let before = time::OffsetDateTime::now_utc();
    let outcome = run_export_job(&pool, &provider, &job, Some(&s))
        .await
        .unwrap();
    assert_eq!(outcome, Outcome::Succeeded);

    // Recorded with where it is and until when it is kept.
    let r = export_record(&pool, job.id).await.unwrap().unwrap();
    let short = &job.id.simple().to_string()[..8];
    let key = format!("shop/shop-db-01-data/{}.{short}.tar.gz.age", b.name);
    assert_eq!(
        (r.target.as_str(), r.location.as_str()),
        ("object-store", key.as_str())
    );
    assert_eq!(r.bucket.as_deref(), Some(BUCKET));
    let until = r.retain_until.unwrap();
    assert!(until >= before + time::Duration::days(30) - time::Duration::seconds(1));
    assert!(until <= time::OffsetDateTime::now_utc() + time::Duration::days(30));

    let (object, sum_file, manifest, aborted, unsigned) = {
        let st = bucket.lock().unwrap();
        let one = |k: &str| {
            let v = &st.objects[k];
            assert_eq!(v.len(), 1, "{k}: written once");
            v[0].clone()
        };
        (
            one(&key),
            one(&format!("{key}.sha256")),
            one(&format!("{key}.json")),
            st.aborted.clone(),
            st.unsigned,
        )
    };
    assert_eq!(unsigned, 0, "every request was signed");
    assert!(aborted.is_empty());
    assert_eq!(r.object_version.as_deref(), Some(object.id.as_str()));
    // Every object is retained in compliance mode until the recorded date.
    let until_text = until
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap();
    for v in [&object, &sum_file, &manifest] {
        assert_eq!(
            (v.mode.as_str(), v.until.as_str()),
            ("COMPLIANCE", until_text.as_str())
        );
    }
    assert!(
        object.sha256.ends_with("-2"),
        "two parts: {}",
        object.sha256
    );
    assert_eq!(r.encrypted_sha256, sha256_hex(&object.data));
    assert_eq!(r.encrypted_bytes, object.data.len() as i64);
    assert!(object.data.starts_with(b"age-encryption.org/v1\n"));
    assert!(!object.data.windows(14).any(|w| w == b"APELORA-MARKER"));
    assert_eq!(
        String::from_utf8(sum_file.data).unwrap(),
        format!("{}  {}.{short}.tar.gz.age\n", r.encrypted_sha256, b.name)
    );
    let m_json: serde_json::Value = serde_json::from_slice(&manifest.data).unwrap();
    assert_eq!(m_json["objectStore"]["bucket"], BUCKET);
    assert_eq!(m_json["objectStore"]["versionId"], object.id.as_str());
    assert_eq!(m_json["objectStore"]["lockMode"], "COMPLIANCE");
    assert_eq!(m_json["encrypted"]["sha256"], r.encrypted_sha256.as_str());
    assert!(
        m.storage().archives.is_empty(),
        "the archive in Incus is deleted"
    );

    let audit = apelora_persistence::recent_audit(&pool, 20).await.unwrap();
    let e = audit
        .iter()
        .find(|e| e.action == "application.volume.exported")
        .unwrap();
    assert_eq!(e.detail["target"], "object-store");
    assert_eq!(e.detail["bucket"], BUCKET);
    assert_eq!(e.detail["retainUntil"], until_text.as_str());
    assert!(
        !e.detail.to_string().contains("STAND-IN-SECRET"),
        "no credential in the audit"
    );

    // The store refuses to delete it while retained.
    let store = open_store(s.store().unwrap()).await.unwrap();
    assert!(matches!(
        store.delete_version(&key, &object.id).await,
        Err(objectstore::StoreError::Refused(r)) if r.code == "AccessDenied"
    ));

    // Restore: downloaded and decrypted where the key is, then imported as for a directory.
    let downloaded = dir.join("downloaded.age");
    std::fs::write(&downloaded, &object.data).unwrap();
    let out = decrypt(&identity, &downloaded);
    assert!(out.status.success());
    assert_eq!(sha256_hex(&out.stdout), r.archive_sha256);
    let import = import_dir(&dir);
    let staged = import.join(apelora_domain::storage::staged_name(&r.location).unwrap());
    stage(&staged, &out.stdout);
    m.storage().contents.insert(
        "apelora/local/mock-member-01/shop-db-01-data".into(),
        b"overwritten".to_vec(),
    );
    let imp = claimed(
        &pool,
        "volume.import",
        json!({ "application": "shop", "project": "apelora", "module": "db-01",
        "volume": "shop-db-01-data", "member": "mock-member-01", "export": job.id,
        "backupPool": "backup", "backupName": "shop-db-01-data-im-20261212120000" }),
    )
    .await;
    assert_eq!(
        run_import_job(&pool, &provider, &imp, Some(&import))
            .await
            .unwrap(),
        Outcome::Succeeded
    );
    let copy = volume_backups(&pool, "shop", "shop-db-01-data")
        .await
        .unwrap()
        .into_iter()
        .find(|c| c.imported_from == Some(job.id))
        .unwrap();
    assert_eq!(
        m.storage().contents[&format!("apelora/backup/{}/{}", copy.member, copy.name)],
        large_data(),
        "the exported data, intact"
    );
    std::fs::remove_dir_all(dir).unwrap();
}

/// Runs one export against a stand-in told to misbehave; returns the outcome and the stand-in.
async fn export_with(
    pool: &Pool,
    misbehave: impl FnOnce(&mut Bucket),
) -> (
    Outcome,
    Shared,
    apelora_incus_adapter::MockIncus,
    PathBuf,
    uuid::Uuid,
) {
    let dir = scratch("store-fail");
    let (_, recipients) = keys(&dir);
    let (url, bucket) = stand_in().await;
    misbehave(&mut bucket.lock().unwrap());
    let s = store_settings(&dir, &url, &recipients);
    let (m, provider, b) = backed_up(pool).await;
    let job = claimed(pool, "volume.export", export_payload(&b)).await;
    let outcome = run_export_job(pool, &provider, &job, Some(&s))
        .await
        .unwrap();
    (outcome, bucket, m, dir, job.id)
}

fn failed(o: &Outcome) -> &str {
    match o {
        Outcome::Failed(why) => why,
        other => panic!("expected a failure, got {other:?}"),
    }
}

#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn a_bucket_without_object_lock_is_refused_before_incus_is_asked(pool: Pool) {
    if !age_available() {
        return;
    }
    let (o, bucket, m, dir, id) = export_with(&pool, |b| b.lock_off = true).await;
    let why = failed(&o);
    assert!(
        why.contains("does not have object lock") && why.contains("Nothing was exported"),
        "{why}"
    );
    assert!(bucket.lock().unwrap().objects.is_empty());
    assert!(
        m.storage().archives.is_empty(),
        "Incus was not asked for an archive"
    );
    assert!(export_record(&pool, id).await.unwrap().is_none());
    std::fs::remove_dir_all(dir).unwrap();
}

#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn a_refused_part_abandons_the_upload_and_records_nothing(pool: Pool) {
    if !age_available() {
        return;
    }
    let (o, bucket, m, dir, id) = export_with(&pool, |b| b.fail_part = Some(1)).await;
    let why = failed(&o);
    assert!(
        why.contains("refused part 1") && why.contains("InternalError"),
        "{why}"
    );
    {
        let st = bucket.lock().unwrap();
        assert!(st.objects.is_empty(), "nothing complete in the bucket");
        assert_eq!(st.aborted.len(), 1, "the upload is abandoned");
        assert!(st.uploads.is_empty());
    }
    assert!(
        m.storage().archives.is_empty(),
        "the archive in Incus is deleted"
    );
    assert!(export_record(&pool, id).await.unwrap().is_none());
    std::fs::remove_dir_all(dir).unwrap();
}

#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn an_object_not_kept_as_written_is_not_recorded(pool: Pool) {
    if !age_available() {
        return;
    }
    type Misbehave = fn(&mut Bucket);
    let cases: [(Misbehave, &str); 3] = [
        (|b| b.wrong_checksum = true, "another SHA-256"),
        (|b| b.no_checksum = true, "returned no SHA-256"),
        (|b| b.governance_only = true, "not write-once (compliance)"),
    ];
    for (misbehave, want) in cases {
        let (o, _, _, dir, id) = export_with(&pool, misbehave).await;
        let why = failed(&o);
        assert!(why.contains(want), "{why}");
        assert!(
            why.contains("stays in bucket"),
            "says the object stays: {why}"
        );
        assert!(export_record(&pool, id).await.unwrap().is_none());
        std::fs::remove_dir_all(dir).unwrap();
        sqlx::query("TRUNCATE volume_backups, jobs, applications CASCADE")
            .execute(&pool)
            .await
            .unwrap();
    }
}

#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn credentials_others_can_read_are_refused_without_being_repeated(pool: Pool) {
    if !age_available() {
        return;
    }
    let dir = scratch("store-creds");
    let (_, recipients) = keys(&dir);
    let (url, bucket) = stand_in().await;
    let s = store_settings(&dir, &url, &recipients);
    std::fs::set_permissions(
        &s.store().unwrap().secret_key_path,
        std::fs::Permissions::from_mode(0o644),
    )
    .unwrap();
    let (m, provider, b) = backed_up(&pool).await;
    let job = claimed(&pool, "volume.export", export_payload(&b)).await;
    let o = run_export_job(&pool, &provider, &job, Some(&s))
        .await
        .unwrap();
    let why = failed(&o);
    assert!(
        why.contains("APELORA_EXPORT_STORE_SECRET_KEY_FILE"),
        "{why}"
    );
    assert!(!why.contains("STAND-IN-SECRET"), "{why}");
    assert_eq!(bucket.lock().unwrap().unsigned, 0, "nothing was sent");
    assert!(m.storage().archives.is_empty());
    std::fs::remove_dir_all(dir).unwrap();
}
