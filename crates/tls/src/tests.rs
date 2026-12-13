// SPDX-License-Identifier: AGPL-3.0-only
// Test fixtures make throwaway authorities and keys at run time; nothing here is a real secret.
#![allow(clippy::unwrap_used, reason = "test code")]

use std::sync::Arc;

use rcgen::{
    BasicConstraints, CertificateParams, DnType, ExtendedKeyUsagePurpose, IsCa, Issuer, KeyPair,
    KeyUsagePurpose,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::*;

struct Ca {
    pem: String,
    issuer: Issuer<'static, KeyPair>,
}

fn ca(name: &str) -> Ca {
    let key = KeyPair::generate().unwrap();
    let mut p = CertificateParams::new(Vec::<String>::new()).unwrap();
    p.distinguished_name.push(DnType::CommonName, name);
    p.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    p.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    let cert = p.self_signed(&key).unwrap();
    Ca {
        pem: cert.pem(),
        issuer: Issuer::new(p, key),
    }
}

/// A server leaf for `localhost` and 127.0.0.1, signed by `ca`: (certificate PEM, key PEM).
fn leaf(ca: &Ca) -> (String, String) {
    let key = KeyPair::generate().unwrap();
    let mut p =
        CertificateParams::new(vec!["localhost".to_owned(), "127.0.0.1".to_owned()]).unwrap();
    p.distinguished_name.push(DnType::CommonName, "localhost");
    p.is_ca = IsCa::ExplicitNoCa;
    p.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    let cert = p.signed_by(&key, &ca.issuer).unwrap();
    (cert.pem(), key.serialize_pem())
}

/// An HTTPS server on loopback answering every request with 200 "ok".
async fn server(cert_pem: &str, key_pem: &str) -> u16 {
    let chain = CertificateDer::pem_slice_iter(cert_pem.as_bytes())
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    let key = rustls_pki_types::PrivateKeyDer::from_pem_slice(key_pem.as_bytes()).unwrap();
    let config = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_no_client_auth()
    .with_single_cert(chain, key)
    .unwrap();
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((tcp, _)) = listener.accept().await {
            let acceptor = acceptor.clone();
            tokio::spawn(async move {
                let Ok(mut tls) = acceptor.accept(tcp).await else {
                    return;
                };
                let mut buf = vec![0u8; 2048];
                let _ = tls.read(&mut buf).await;
                let _ = tls
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
                    )
                    .await;
                let _ = tls.shutdown().await;
            });
        }
    });
    port
}

async fn reaches(b: reqwest::ClientBuilder, port: u16) -> Result<(), String> {
    let client = b.build().map_err(|e| e.to_string())?;
    client
        .get(format!("https://localhost:{port}/"))
        .send()
        .await
        .map(|_| ())
        .map_err(|e| format!("{e:?}"))
}

fn write(name: &str, text: &str) -> String {
    let dir = std::env::temp_dir().join(format!("apelora-tls-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(name);
    std::fs::write(&path, text).unwrap();
    path.to_string_lossy().into_owned()
}

#[test]
fn no_bundle_is_an_empty_bundle() {
    for unset in [None, Some(String::new()), Some("  ".to_owned())] {
        let b = Bundle::from_env(|_| unset.clone()).unwrap();
        assert!(b.is_empty() && b.path().is_none());
    }
}

#[test]
fn a_bundle_that_cannot_be_used_stops_the_start_and_says_why() {
    let missing = Bundle::from_env(|_| Some("/nonexistent/ca.pem".into())).unwrap_err();
    assert!(
        missing.starts_with("APELORA_CA_BUNDLE: cannot read /nonexistent/ca.pem"),
        "{missing}"
    );
    let empty = Bundle::from_pem("/etc/apelora/ca.pem", b"not pem at all").unwrap_err();
    assert!(empty.contains("no certificate found"), "{empty}");
    let a = ca("Example Root");
    let key = KeyPair::generate().unwrap().serialize_pem();
    let with_key = Bundle::from_pem("/x.pem", format!("{}{key}", a.pem).as_bytes()).unwrap_err();
    assert!(with_key.contains("holds a private key"), "{with_key}");
    let garbled = "-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n";
    let bad = Bundle::from_pem("/x.pem", garbled.as_bytes()).unwrap_err();
    assert!(bad.contains("certificate 1"), "{bad}");
}

#[test]
fn a_bundle_holds_every_certificate_in_the_file_in_order() {
    let (a, b) = (ca("Example Root A"), ca("Example Root B"));
    let path = write("two.pem", &format!("{}\n{}", a.pem, b.pem));
    let bundle = Bundle::from_env(|k| (k == CA_BUNDLE).then(|| path.clone())).unwrap();
    assert_eq!(bundle.path(), Some(path.as_str()));
    let subjects: Vec<String> = bundle
        .certificates()
        .iter()
        .map(|c| describe(c).unwrap().subject)
        .collect();
    assert_eq!(subjects, ["CN=Example Root A", "CN=Example Root B"]);
    assert_eq!(bundle.root_store().len(), 2);
}

#[test]
fn describe_reads_subject_issuer_names_and_validity_but_never_keys() {
    let root = ca("Example Root");
    let (cert, _) = leaf(&root);
    let info = &describe_pem(cert.as_bytes()).unwrap()[0];
    assert_eq!(info.subject, "CN=localhost");
    assert_eq!(info.issuer, "CN=Example Root");
    assert_eq!(info.names, ["localhost", "127.0.0.1"]);
    assert!(!info.is_ca && !info.self_signed());
    assert!(info.not_after > info.not_before);
    assert_eq!(info.sha256.len(), 64);
    let r = &describe_pem(root.pem.as_bytes()).unwrap()[0];
    assert!(r.is_ca && r.self_signed());
    assert!(describe_pem(b"").is_err());
}

#[tokio::test]
async fn the_bundle_is_added_to_the_system_roots_and_an_integration_s_own_authority_replaces_it() {
    let org = ca("Example Organisation Root");
    let (cert, key) = leaf(&org);
    let port = server(&cert, &key).await;
    let bundle = Bundle::from_pem("/etc/apelora/ca.pem", org.pem.as_bytes()).unwrap();

    // The system roots alone do not know the organisation's authority.
    let plain = reaches(reqwest::Client::builder(), port).await;
    assert!(plain.is_err(), "trusted without the bundle");
    // With the bundle merged in, the leaf it signed is trusted.
    reaches(bundle.merge_into(reqwest::Client::builder()), port)
        .await
        .unwrap();
    // The bundle alone (Incus in CA mode) trusts it too.
    reaches(bundle.only(reqwest::Client::builder()).unwrap(), port)
        .await
        .unwrap();
    // Installed for the process (the only test in this binary that installs one): every
    // outbound client trusts it.
    assert!(install(bundle.clone()));
    assert!(!install(Bundle::default()), "installed once");
    reaches(outbound(reqwest::Client::builder()), port)
        .await
        .unwrap();
    // An integration's own authority overrides the bundle: another authority is not enough...
    let other = ca("Another Root");
    let specific = reqwest::Certificate::from_pem(other.pem.as_bytes()).unwrap();
    let refused = reaches(
        outbound_with(reqwest::Client::builder(), Some(vec![specific])),
        port,
    )
    .await;
    assert!(
        refused.is_err(),
        "the specific authority must replace the bundle"
    );
    // ...and the right one is.
    let own = reqwest::Certificate::from_pem(org.pem.as_bytes()).unwrap();
    reaches(
        outbound_with(reqwest::Client::builder(), Some(vec![own])),
        port,
    )
    .await
    .unwrap();
}

#[test]
fn trusting_only_an_empty_bundle_is_refused_with_the_setting_s_name() {
    let err = Bundle::default()
        .only(reqwest::Client::builder())
        .err()
        .unwrap();
    assert!(err.contains("APELORA_CA_BUNDLE is not set"), "{err}");
}

#[test]
fn a_refused_certificate_is_found_inside_the_errors_that_wrap_it() {
    use rustls::CertificateError as C;
    // As an HTTP client reports it: an I/O error around an I/O error around the TLS error.
    let wrapped = |c: C| {
        std::io::Error::other(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            rustls::Error::InvalidCertificate(c),
        ))
    };
    for (c, want) in [
        (C::UnknownIssuer, CertificateRefusal::Untrusted),
        (C::BadSignature, CertificateRefusal::Untrusted),
        (C::NotValidForName, CertificateRefusal::WrongName),
        (C::Expired, CertificateRefusal::OutsideValidity),
        (C::NotValidYet, CertificateRefusal::OutsideValidity),
    ] {
        assert_eq!(certificate_refusal(&wrapped(c)), Some(want));
    }
    assert!(matches!(
        certificate_refusal(&wrapped(C::Revoked)),
        Some(CertificateRefusal::Other(_))
    ));
    // Not a certificate: a refused connection, or another TLS failure.
    let refused = std::io::Error::from(std::io::ErrorKind::ConnectionRefused);
    assert_eq!(certificate_refusal(&refused), None);
    let other = std::io::Error::other(rustls::Error::HandshakeNotComplete);
    assert_eq!(certificate_refusal(&other), None);
}
