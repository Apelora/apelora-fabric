// SPDX-License-Identifier: AGPL-3.0-only
// The object store client against a real S3-compatible store with object lock (ADR 0028
// amendments 1 and 2). Ignored by default: it needs a store, which CI does not have. Evidence
// level when it passes: CONTRACT VERIFIED (a real store's answers; no Incus involved).
//
//   APELORA_TEST_STORE_URL=https://localhost:18334 \
//   APELORA_CA_BUNDLE=/path/to/store-ca.pem \
//   APELORA_TEST_STORE_ACCESS_KEY=… APELORA_TEST_STORE_SECRET_KEY=… \
//   cargo test -p apelora-deployment-worker --test object_store -- --ignored --nocapture
//
// Over https the store's certificate comes from a throwaway authority made for the test, given
// as the worker gets it in production: `APELORA_CA_BUNDLE` names the authority's PEM file. The
// certificate names `localhost` only, so the test also shows two refusals: without the
// authority, and through `127.0.0.1`, an address the certificate does not name. Making them,
// and running a store with them, is described in docs/development/TEST-CLUSTER.md (*Volume
// exports*). Over plain http (`http://127.0.0.1:…`, loopback only) the trust checks are skipped.
//
// It creates two buckets of its own (`apl-test-locked-<random>` with object lock and
// `apl-test-plain-<random>` without); a bucket with locked objects cannot be deleted before
// their retention ends, so use a disposable store.
#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test")]

use apelora_deployment_worker::objectstore::{
    Credentials, MIN_PART, Store, StoreError, StoreSettings, ToSign, composite_sha256, hex, sign,
};
use sha2::{Digest as _, Sha256};
use std::sync::Once;
use time::OffsetDateTime;

fn need(k: &str) -> String {
    std::env::var(k).unwrap_or_else(|_| panic!("set {k}"))
}

/// The trust bundle, read and installed as the worker does at start (`APELORA_CA_BUNDLE`).
fn trust() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let bundle = apelora_tls::Bundle::from_env(|k| std::env::var(k).ok()).unwrap();
        apelora_tls::install(bundle);
    });
}

fn settings(bucket: &str) -> StoreSettings {
    settings_at(
        reqwest::Url::parse(&need("APELORA_TEST_STORE_URL")).unwrap(),
        bucket,
    )
}

fn settings_at(url: reqwest::Url, bucket: &str) -> StoreSettings {
    StoreSettings {
        url,
        bucket: bucket.into(),
        region: std::env::var("APELORA_TEST_STORE_REGION").unwrap_or_else(|_| "us-east-1".into()),
        access_key_path: "/unused".into(),
        secret_key_path: "/unused".into(),
        retain_days: 1,
    }
}

fn credentials() -> Credentials {
    Credentials::new(
        &need("APELORA_TEST_STORE_ACCESS_KEY"),
        &need("APELORA_TEST_STORE_SECRET_KEY"),
    )
}

/// A request Apelora never sends (creating a bucket, writing without retention), signed with
/// the client's own signing function. Returns the status and the body.
async fn raw(
    method: &str,
    path: &str,
    query: &[(&str, &str)],
    headers: &[(&str, &str)],
    body: &[u8],
) -> (u16, String) {
    let url = reqwest::Url::parse(&need("APELORA_TEST_STORE_URL")).unwrap();
    let host = format!(
        "{}{}",
        url.host_str().unwrap(),
        url.port().map(|p| format!(":{p}")).unwrap_or_default()
    );
    let payload = hex(&Sha256::digest(body));
    let region = std::env::var("APELORA_TEST_STORE_REGION").unwrap_or_else(|_| "us-east-1".into());
    let s = sign(
        &ToSign {
            method,
            host: &host,
            path,
            query,
            headers,
            payload_sha256: &payload,
            at: OffsetDateTime::now_utc(),
            region: &region,
        },
        &credentials(),
    );
    let mut u = url.clone();
    u.set_path(path);
    u.set_query((!s.query.is_empty()).then_some(s.query.as_str()));
    trust();
    let mut req = apelora_tls::outbound(reqwest::Client::builder())
        .build()
        .unwrap()
        .request(method.parse().unwrap(), u)
        .body(body.to_vec());
    for (k, v) in &s.headers {
        req = req.header(k.as_str(), v.as_str());
    }
    let res = req.send().await.unwrap();
    (res.status().as_u16(), res.text().await.unwrap_or_default())
}

/// Creates a bucket (Apelora never does; the organisation does it once).
async fn create_bucket(bucket: &str, locked: bool) {
    let headers: &[(&str, &str)] = if locked {
        &[("x-amz-bucket-object-lock-enabled", "true")]
    } else {
        &[]
    };
    let (status, body) = raw("PUT", &format!("/{bucket}"), &[], headers, b"").await;
    assert!(
        (200..300).contains(&status),
        "create bucket {bucket}: {status} {body}"
    );
}

fn refused(r: Result<(), StoreError>) -> String {
    match r {
        Err(StoreError::Refused(r)) => r.to_string(),
        other => panic!("expected the store to refuse, got {other:?}"),
    }
}

#[tokio::test]
#[ignore = "needs an S3-compatible store with object lock (APELORA_TEST_STORE_URL)"]
async fn the_store_keeps_exports_write_once_until_their_retention_ends() {
    trust();
    let id = uuid::Uuid::new_v4().simple().to_string();
    let locked = format!("apl-test-locked-{}", &id[..8]);
    let plain = format!("apl-test-plain-{}", &id[..8]);
    create_bucket(&locked, true).await;
    create_bucket(&plain, false).await;
    https_is_checked(&locked).await;

    // A bucket without object lock is refused before anything is written.
    let p = Store::new(&settings(&plain), credentials()).unwrap();
    let e = p.check_object_lock().await.unwrap_err();
    assert!(e.contains("does not have object lock"), "{e}");
    println!("bucket without object lock refused: {e}");

    // Control: the same identity may delete an object nobody locked, so the refusals below
    // come from the retention, not from missing rights.
    let (status, body) = raw("PUT", &format!("/{plain}/control"), &[], &[], b"control").await;
    assert!((200..300).contains(&status), "{status} {body}");
    let (status, body) = raw("DELETE", &format!("/{plain}/control"), &[], &[], b"").await;
    assert!(
        (200..300).contains(&status),
        "an unlocked object is deleted: {status} {body}"
    );

    let s = Store::new(&settings(&locked), credentials()).unwrap();
    s.check_object_lock().await.unwrap();

    // An object in two parts, each with its SHA-256, retained in compliance mode.
    let key = "shop/shop-db-01-data/shop-db-01-data-bk-1.0f1e2d3c.tar.gz.age";
    let until = settings(&locked).retain_until(OffsetDateTime::now_utc());
    let upload = s.start_upload(key, until).await.unwrap();
    let one: Vec<u8> = (0..MIN_PART).map(|i| (i % 251) as u8).collect();
    let two = b"the last part may be small".to_vec();
    let whole = [one.as_slice(), two.as_slice()].concat();
    let parts = vec![
        s.upload_part(key, &upload, 1, one).await.unwrap(),
        s.upload_part(key, &upload, 2, two).await.unwrap(),
    ];
    let version = s.complete_upload(key, &upload, &parts).await.unwrap();
    println!("written in 2 parts, version {version:?}");
    let info = s.head(key, version.as_deref()).await.unwrap();
    assert_eq!(info.length, whole.len() as u64);
    let digests: Vec<[u8; 32]> = parts.iter().map(|p| p.sha256).collect();
    let want = composite_sha256(&digests);
    println!("store's checksum {:?}, ours {want}", info.sha256);
    assert_eq!(
        info.sha256
            .as_deref()
            .map(|c| c.split('-').next().unwrap_or(c)),
        Some(want.split('-').next().unwrap()),
        "the store's SHA-256 of the whole object"
    );
    let r = s.retention(key, version.as_deref()).await.unwrap();
    assert_eq!(r.mode, "COMPLIANCE");
    assert!(r.until >= until - time::Duration::seconds(1), "{r:?}");
    println!("retention {} until {}", r.mode, r.until);

    // A small object with its checksum and the same retention.
    let sum_key = format!("{key}.sha256");
    let sum_version = s
        .put_object(&sum_key, b"abc  file\n".to_vec(), "text/plain", until)
        .await
        .unwrap();
    assert_eq!(
        s.retention(&sum_key, sum_version.as_deref())
            .await
            .unwrap()
            .mode,
        "COMPLIANCE"
    );

    // Before the retention ends: no delete, no shorter retention, no overwrite of the version.
    let v = version
        .clone()
        .expect("a bucket with object lock has versions");
    let e = refused(s.delete_version(key, &v).await);
    println!("delete of the version refused: {e}");
    let e = refused(
        s.shorten_retention(
            key,
            &v,
            OffsetDateTime::now_utc() + time::Duration::minutes(1),
        )
        .await,
    );
    println!("shorter retention refused: {e}");
    let other = s
        .put_object(
            key,
            b"something else".to_vec(),
            "application/octet-stream",
            until,
        )
        .await
        .unwrap();
    assert_ne!(
        other, version,
        "a write to the same name makes a new version"
    );
    let again = s.head(key, Some(&v)).await.unwrap();
    assert_eq!(
        again.length,
        whole.len() as u64,
        "the export's version is unchanged"
    );
    assert_eq!(again.sha256, info.sha256);
    println!(
        "a write to the same name made version {other:?}; version {v} still holds the export ({} bytes)",
        again.length
    );
}

/// Over https: the store's certificate is accepted only through the authority in
/// `APELORA_CA_BUNDLE`, and only for the name it was issued for.
async fn https_is_checked(bucket: &str) {
    let url = reqwest::Url::parse(&need("APELORA_TEST_STORE_URL")).unwrap();
    if url.scheme() != "https" {
        println!("plain http to a loopback address: the certificate checks are skipped");
        return;
    }
    assert!(
        !apelora_tls::installed().is_empty(),
        "over https, set APELORA_CA_BUNDLE to the store's authority"
    );
    // The authority in the bundle: the bucket's object lock is read.
    Store::new(&settings(bucket), credentials())
        .unwrap()
        .check_object_lock()
        .await
        .unwrap();
    println!("https: the store's certificate was accepted through APELORA_CA_BUNDLE");
    // Without the authority (the system's roots only): refused, naming the setting.
    let e = Store::with_trust(
        &settings(bucket),
        credentials(),
        &apelora_tls::Bundle::default(),
    )
    .unwrap()
    .check_object_lock()
    .await
    .unwrap_err();
    assert!(e.contains("APELORA_CA_BUNDLE"), "{e}");
    assert!(!e.contains("UnknownIssuer"), "{e}");
    println!("https without the authority refused: {e}");
    // The same store through an address its certificate does not name: refused.
    assert_eq!(
        url.host_str(),
        Some("localhost"),
        "give the store as https://localhost:<port>, with a certificate for localhost only"
    );
    let mut other = url.clone();
    other.set_host(Some("127.0.0.1")).unwrap();
    let e = Store::new(&settings_at(other, bucket), credentials())
        .unwrap()
        .check_object_lock()
        .await
        .unwrap_err();
    assert!(e.contains("does not name 127.0.0.1"), "{e}");
    println!("https to a name the certificate does not hold refused: {e}");
}
