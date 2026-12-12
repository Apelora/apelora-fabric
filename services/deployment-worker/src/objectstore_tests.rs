// SPDX-License-Identifier: AGPL-3.0-only
// Tests of the object store client's pure parts: signing, settings, credential files,
// checksums and answers. The requests themselves are tested against a store in
// `export_tests.rs` (a stand-in) and against a real S3-compatible store by the lab drill.
#![allow(clippy::unwrap_used, reason = "test fixtures")]

use std::os::unix::fs::PermissionsExt as _;

use super::*;

fn env<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
    move |k| {
        pairs
            .iter()
            .find(|(n, _)| *n == k)
            .map(|(_, v)| (*v).to_owned())
    }
}

fn at(text: &str) -> OffsetDateTime {
    OffsetDateTime::parse(text, &time::format_description::well_known::Rfc3339).unwrap()
}

const BASE: &[(&str, &str)] = &[
    ("APELORA_EXPORT_STORE_URL", "https://store.example.org"),
    ("APELORA_EXPORT_STORE_BUCKET", "apelora-exports"),
    (
        "APELORA_EXPORT_STORE_ACCESS_KEY_FILE",
        "/etc/apelora/store-access-key",
    ),
    (
        "APELORA_EXPORT_STORE_SECRET_KEY_FILE",
        "/etc/apelora/store-secret-key",
    ),
    ("APELORA_EXPORT_RETAIN_DAYS", "30"),
];

fn with(changes: &[(&'static str, &'static str)]) -> Vec<(&'static str, &'static str)> {
    let mut out: Vec<(&str, &str)> = BASE
        .iter()
        .filter(|(k, _)| !changes.iter().any(|(c, _)| c == k))
        .copied()
        .collect();
    out.extend(changes.iter().filter(|(_, v)| !v.is_empty()).copied());
    out
}

#[test]
fn signatures_match_an_independent_implementation() {
    // Expected values computed with another, widely used signature version 4 implementation
    // for these made-up inputs (no real key).
    let c = Credentials::new("APELORATESTKEY", "apelora-test-secret-not-real");
    let at = at("2026-12-12T12:00:00Z");
    let empty = hex(&Sha256::digest(b""));
    let s = sign(
        &ToSign {
            method: "GET",
            host: "127.0.0.1:9000",
            path: "/apelora-exports",
            query: &[("object-lock", "")],
            headers: &[],
            payload_sha256: &empty,
            at,
            region: "eu-local-1",
        },
        &c,
    );
    assert_eq!(s.query, "object-lock=");
    let auth = &s
        .headers
        .iter()
        .find(|(k, _)| k == "authorization")
        .unwrap()
        .1;
    assert_eq!(
        auth,
        "AWS4-HMAC-SHA256 Credential=APELORATESTKEY/20261212/eu-local-1/s3/aws4_request, SignedHeaders=host;x-amz-content-sha256;x-amz-date, Signature=9ab6381aa29c0321739210c7970bfe3b0ff17fe812118a395ddc88a520b9220e"
    );
    assert!(
        s.headers
            .contains(&("x-amz-date".into(), "20261212T120000Z".into()))
    );
    assert!(
        !s.headers.iter().any(|(k, _)| k == "host"),
        "the client sends Host itself"
    );

    let body = hex(&Sha256::digest(b"test"));
    let s = sign(
        &ToSign {
            method: "PUT",
            host: "127.0.0.1:9000",
            path: "/apelora-exports/shop/shop-db-01-data/b.0f1e2d3c.tar.gz.age",
            query: &[("uploadId", "a+b/c="), ("partNumber", "2")],
            headers: &[(
                "x-amz-checksum-sha256",
                "n4bQgYhMfWWaL+qgxVrQFaO/TxsrC4Is0V1sFbDwCgg=",
            )],
            payload_sha256: &body,
            at,
            region: "eu-local-1",
        },
        &c,
    );
    assert_eq!(
        s.query, "partNumber=2&uploadId=a%2Bb%2Fc%3D",
        "sorted and encoded"
    );
    let auth = &s
        .headers
        .iter()
        .find(|(k, _)| k == "authorization")
        .unwrap()
        .1;
    assert_eq!(
        auth,
        "AWS4-HMAC-SHA256 Credential=APELORATESTKEY/20261212/eu-local-1/s3/aws4_request, SignedHeaders=host;x-amz-checksum-sha256;x-amz-content-sha256;x-amz-date, Signature=c239a65b019f8bdae81d2dd4cd649b0513b049f65f37c28210c4159ac2a8e293"
    );
}

#[test]
fn settings_need_an_address_a_bucket_credential_files_and_a_retention() {
    assert_eq!(StoreSettings::from_env(env(&[])).unwrap(), None);
    let s = StoreSettings::from_env(env(BASE)).unwrap().unwrap();
    assert_eq!(s.bucket, "apelora-exports");
    assert_eq!(s.region, "us-east-1", "the default region");
    assert_eq!(s.retain_days, 30);
    assert_eq!(
        s.access_key_path,
        PathBuf::from("/etc/apelora/store-access-key")
    );

    let cases: &[(&[(&str, &str)], &str)] = &[
        (
            &[("APELORA_EXPORT_STORE_BUCKET", "")],
            "APELORA_EXPORT_STORE_BUCKET",
        ),
        (
            &[("APELORA_EXPORT_STORE_BUCKET", "Exports_1")],
            "not a bucket name",
        ),
        (
            &[("APELORA_EXPORT_STORE_BUCKET", "a..b")],
            "not a bucket name",
        ),
        (
            &[("APELORA_EXPORT_RETAIN_DAYS", "")],
            "APELORA_EXPORT_RETAIN_DAYS",
        ),
        (&[("APELORA_EXPORT_RETAIN_DAYS", "0")], "from 1 to 36500"),
        (
            &[("APELORA_EXPORT_RETAIN_DAYS", "36501")],
            "from 1 to 36500",
        ),
        (&[("APELORA_EXPORT_RETAIN_DAYS", "7d")], "from 1 to 36500"),
        (&[("APELORA_EXPORT_STORE_SECRET_KEY_FILE", "")], "as files"),
        (
            &[("APELORA_EXPORT_STORE_ACCESS_KEY_FILE", "keys/a")],
            "absolute path",
        ),
        (
            &[("APELORA_EXPORT_STORE_URL", "http://store.example.org")],
            "use https",
        ),
        (
            &[("APELORA_EXPORT_STORE_URL", "http://10.0.0.5:9000")],
            "use https",
        ),
        (&[("APELORA_EXPORT_STORE_URL", "ftp://store")], "use https"),
        (
            &[(
                "APELORA_EXPORT_STORE_URL",
                "https://store.example.org/bucket",
            )],
            "without a user, path",
        ),
        (
            &[(
                "APELORA_EXPORT_STORE_URL",
                "https://me:pw@store.example.org",
            )],
            "without a user, path",
        ),
        (
            &[("APELORA_EXPORT_STORE_URL", "https://store.example.org/?x=1")],
            "without a user, path",
        ),
        (
            &[("APELORA_EXPORT_STORE_REGION", "EU West")],
            "not a region name",
        ),
    ];
    for (changes, want) in cases {
        let pairs = with(changes);
        let e = StoreSettings::from_env(env(&pairs)).unwrap_err();
        assert!(e.contains(want), "{changes:?}: {e}");
    }
    // A gateway on this host may be reached over http.
    for url in [
        "http://127.0.0.1:18333",
        "http://[::1]:9000",
        "http://localhost:9000",
    ] {
        let pairs = with(&[("APELORA_EXPORT_STORE_URL", url)]);
        assert!(StoreSettings::from_env(env(&pairs)).is_ok(), "{url}");
    }
    // Pieces without the address are a mistake, not "off".
    let e = StoreSettings::from_env(env(&[("APELORA_EXPORT_STORE_BUCKET", "x")])).unwrap_err();
    assert!(e.contains("without APELORA_EXPORT_STORE_URL"), "{e}");
}

#[test]
fn retention_ends_whole_days_after_the_write_to_the_second() {
    let s = StoreSettings::from_env(env(BASE)).unwrap().unwrap();
    let now = at("2026-12-12T12:00:00.75Z");
    assert_eq!(s.retain_until(now), at("2027-01-11T12:00:00Z"));
}

fn credential_files(mode: u32, access: &str, secret: &str) -> (PathBuf, StoreSettings) {
    let dir = std::env::temp_dir().join(format!(
        "apelora-store-creds-{}-{}",
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let a = dir.join("access");
    let s = dir.join("secret");
    std::fs::write(&a, access).unwrap();
    std::fs::write(&s, secret).unwrap();
    for f in [&a, &s] {
        std::fs::set_permissions(f, std::fs::Permissions::from_mode(mode)).unwrap();
    }
    let a = a.display().to_string();
    let s = s.display().to_string();
    let pairs = with(&[]);
    let mut settings = StoreSettings::from_env(env(&pairs)).unwrap().unwrap();
    settings.access_key_path = PathBuf::from(a);
    settings.secret_key_path = PathBuf::from(s);
    (dir, settings)
}

#[test]
fn credentials_come_from_private_files_and_are_never_shown() {
    let marker = "SECRET-MARKER-9f3a";
    let (dir, s) = credential_files(0o600, "ACCESSKEY1\n", &format!("{marker}\n"));
    let c = Credentials::read(&s).unwrap();
    assert_eq!(c.access_key_id, "ACCESSKEY1");
    assert_eq!(c.secret_access_key, marker);
    assert!(!format!("{c:?}").contains(marker));
    let store = Store::new(&s, c).unwrap();
    assert!(!format!("{store:?}").contains(marker));
    std::fs::remove_dir_all(dir).unwrap();

    // Group-readable for the worker's group is fine; readable by everyone is not.
    let (dir, s) = credential_files(0o640, "A", marker);
    assert!(Credentials::read(&s).is_ok());
    std::fs::remove_dir_all(dir).unwrap();
    let (dir, s) = credential_files(0o644, "A", marker);
    let e = Credentials::read(&s).unwrap_err();
    assert!(e.contains("every user of this host"), "{e}");
    assert!(e.contains("APELORA_EXPORT_STORE_ACCESS_KEY_FILE"), "{e}");
    assert!(!e.contains(marker), "{e}");
    std::fs::remove_dir_all(dir).unwrap();

    // Two words, or nothing: refused without repeating the file.
    for content in [format!("{marker} more"), "\n".into()] {
        let (dir, s) = credential_files(0o600, "A", &content);
        let e = Credentials::read(&s).unwrap_err();
        assert!(e.contains("APELORA_EXPORT_STORE_SECRET_KEY_FILE"), "{e}");
        assert!(e.contains("exactly one value"), "{e}");
        assert!(!e.contains(marker), "{e}");
        std::fs::remove_dir_all(dir).unwrap();
    }
    let (dir, mut s) = credential_files(0o600, "A", "B");
    s.secret_key_path = dir.join("missing");
    let e = Credentials::read(&s).unwrap_err();
    assert!(e.contains("cannot read") && e.contains("missing"), "{e}");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn checksums_and_names_are_encoded_as_the_store_expects() {
    // One part: the SHA-256 of that part's digest, with -1.
    let d: [u8; 32] = Sha256::digest(b"part one").into();
    let e: [u8; 32] = Sha256::digest(b"part two").into();
    let both = Sha256::digest([d, e].concat());
    assert_eq!(composite_sha256(&[d, e]), format!("{}-2", b64(&both)));
    assert_eq!(b64(b"test"), "dGVzdA==");
    assert_eq!(
        uri_encode("shop/v/b.12ab.tar.gz.age", true),
        "shop/v/b.12ab.tar.gz.age"
    );
    assert_eq!(uri_encode("a b+c/d~", false), "a%20b%2Bc%2Fd~");
    assert!(valid_bucket("apelora-exports.site-a"));
    for bad in [
        "ab",
        "-ab",
        "ab-",
        "Apelora",
        "a_b",
        "a..b",
        &"a".repeat(64),
    ] {
        assert!(!valid_bucket(bad), "{bad}");
    }
}

#[test]
fn answers_are_read_for_their_values_and_refusals() {
    let xml = "<?xml version=\"1.0\"?><Error><Code>AccessDenied</Code><Message>Object is WORM protected &amp; cannot be overwritten</Message></Error>";
    assert_eq!(xml_text(xml, "Code").as_deref(), Some("AccessDenied"));
    let r = refusal(reqwest::StatusCode::FORBIDDEN, xml.as_bytes());
    assert_eq!(r.status, 403);
    assert_eq!(
        r.to_string(),
        "AccessDenied: Object is WORM protected & cannot be overwritten (HTTP 403)"
    );
    let r = refusal(reqwest::StatusCode::NOT_FOUND, b"");
    assert_eq!(r.to_string(), "Not Found (HTTP 404)");
    assert_eq!(xml_text("<a><b>x</b></a>", "c"), None);
    let lock = "<ObjectLockConfiguration><ObjectLockEnabled>Enabled</ObjectLockEnabled></ObjectLockConfiguration>";
    assert_eq!(
        xml_text(lock, "ObjectLockEnabled").as_deref(),
        Some("Enabled")
    );
}
