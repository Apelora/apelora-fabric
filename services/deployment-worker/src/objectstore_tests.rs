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

// ---- a store over https ----------------------------------------------------------------------

/// A throwaway certificate authority, made for one test, and a server certificate it signed for
/// `names` (CA:FALSE, serverAuth: rustls refuses a CA:TRUE end entity, LESSONS-LEARNED).
fn throwaway_authority(names: Vec<rcgen::SanType>) -> (String, rustls::ServerConfig) {
    use rcgen::{
        BasicConstraints, CertificateParams, DnType, ExtendedKeyUsagePurpose, IsCa, Issuer,
        KeyPair, KeyUsagePurpose,
    };
    let ca_key = KeyPair::generate().unwrap();
    let mut ca = CertificateParams::new(Vec::<String>::new()).unwrap();
    ca.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    ca.distinguished_name
        .push(DnType::CommonName, "object store test authority");
    ca.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    let ca_cert = ca.self_signed(&ca_key).unwrap();
    let issuer = Issuer::new(ca, ca_key);
    let key = KeyPair::generate().unwrap();
    let mut leaf = CertificateParams::new(Vec::<String>::new()).unwrap();
    leaf.subject_alt_names = names;
    leaf.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    leaf.is_ca = IsCa::NoCa;
    let leaf_cert = leaf.signed_by(&key, &issuer).unwrap();
    let config = rustls::ServerConfig::builder_with_provider(std::sync::Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_no_client_auth()
    .with_single_cert(
        vec![leaf_cert.der().clone()],
        rustls::pki_types::PrivateKeyDer::Pkcs8(rustls::pki_types::PrivatePkcs8KeyDer::from(
            key.serialize_der(),
        )),
    )
    .unwrap();
    (ca_cert.pem(), config)
}

/// A store on a loopback port behind TLS that answers every request with a bucket that has
/// object lock on. Returns its address and the authority's certificate (PEM).
async fn store_over_https(names: Vec<rcgen::SanType>) -> (reqwest::Url, String) {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    let (ca_pem, config) = throwaway_authority(names);
    let acceptor = tokio_rustls::TlsAcceptor::from(std::sync::Arc::new(config));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((tcp, _)) = listener.accept().await {
            let acceptor = acceptor.clone();
            tokio::spawn(async move {
                let Ok(mut tls) = acceptor.accept(tcp).await else {
                    return;
                };
                let mut request = Vec::new();
                let mut buf = [0u8; 4096];
                while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                    match tls.read(&mut buf).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => request.extend_from_slice(&buf[..n]),
                    }
                }
                let body = "<ObjectLockConfiguration><ObjectLockEnabled>Enabled</ObjectLockEnabled></ObjectLockConfiguration>";
                let answer = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/xml\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = tls.write_all(answer.as_bytes()).await;
                let _ = tls.shutdown().await;
            });
        }
    });
    (
        reqwest::Url::parse(&format!("https://{addr}")).unwrap(),
        ca_pem,
    )
}

fn store_at(url: reqwest::Url) -> StoreSettings {
    StoreSettings {
        url,
        bucket: "apelora-exports".into(),
        region: "us-east-1".into(),
        access_key_path: "/unused".into(),
        secret_key_path: "/unused".into(),
        retain_days: 1,
    }
}

/// The authority's certificate as `APELORA_CA_BUNDLE` gives it to the worker: a PEM file read
/// at start.
fn bundle_file(ca_pem: &str) -> apelora_tls::Bundle {
    let path = std::env::temp_dir().join(format!(
        "apelora-store-ca-{}.pem",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::write(&path, ca_pem).unwrap();
    let shown = path.to_string_lossy().into_owned();
    let bundle =
        apelora_tls::Bundle::from_env(|k| (k == apelora_tls::CA_BUNDLE).then(|| shown.clone()))
            .unwrap();
    std::fs::remove_file(&path).unwrap();
    bundle
}

fn loopback() -> Vec<rcgen::SanType> {
    vec![rcgen::SanType::IpAddress(std::net::IpAddr::V4(
        std::net::Ipv4Addr::LOCALHOST,
    ))]
}

#[tokio::test]
async fn a_store_certificate_from_a_private_authority_is_trusted_once_the_bundle_holds_it() {
    let (url, ca_pem) = store_over_https(loopback()).await;
    let s = store_at(url);
    let credentials = || Credentials::new("AKIDEXAMPLE", "not-a-real-secret");

    // Without the authority: refused, and the message says which setting gives it, instead of
    // the TLS library's own words.
    let e = Store::with_trust(&s, credentials(), &apelora_tls::Bundle::default())
        .unwrap()
        .check_object_lock()
        .await
        .unwrap_err();
    assert!(e.contains("APELORA_CA_BUNDLE"), "{e}");
    assert!(e.contains("not signed by an authority"), "{e}");
    for raw in [
        "UnknownIssuer",
        "invalid peer certificate",
        "error trying to connect",
    ] {
        assert!(!e.contains(raw), "{e}");
    }

    // With the authority in the bundle file: the bucket's object lock is read.
    let bundle = bundle_file(&ca_pem);
    Store::with_trust(&s, credentials(), &bundle)
        .unwrap()
        .check_object_lock()
        .await
        .unwrap();
}

#[tokio::test]
async fn a_store_certificate_for_another_name_is_refused_although_its_authority_is_trusted() {
    let (url, ca_pem) = store_over_https(vec![rcgen::SanType::DnsName(
        "objects.example.org".try_into().unwrap(),
    )])
    .await;
    let e = Store::with_trust(
        &store_at(url),
        Credentials::new("AKIDEXAMPLE", "not-a-real-secret"),
        &bundle_file(&ca_pem),
    )
    .unwrap()
    .check_object_lock()
    .await
    .unwrap_err();
    assert!(e.contains("does not name 127.0.0.1"), "{e}");
    assert!(e.contains("APELORA_EXPORT_STORE_URL"), "{e}");
    for raw in ["NotValidForName", "invalid peer certificate"] {
        assert!(!e.contains(raw), "{e}");
    }
}
