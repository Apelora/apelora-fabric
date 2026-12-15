// SPDX-License-Identifier: AGPL-3.0-only
//! Real mutual-TLS handshakes against a local rustls server that requires a client certificate.
//! Certificates are shaped like the ones Incus generates (self-signed ECDSA P-384, not a CA,
//! server-auth/client-auth usage, server name "unspecified"). Evidence: CONTRACT VERIFIED for
//! the TLS layer; not a real Incus server.

mod common;

use std::sync::Arc;

use apelora_incus_adapter::{AdapterError, IncusClient, Provider};
use common::{Pem, cfg, incus_like};
use rcgen::{CertificateParams, ExtendedKeyUsagePurpose, KeyPair, PKCS_ECDSA_P384_SHA384};
use rustls::RootCertStore;
use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::server::WebPkiClientVerifier;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_rustls::TlsAcceptor;

const SERVER_JSON: &str = r#"{"type":"sync","status":"Success","status_code":200,"error_code":0,"error":"","metadata":{"api_extensions":["clustering"],"api_status":"stable","api_version":"1.0","auth":"trusted","environment":{"server_clustered":false,"server_version":"7.0.2"}}}"#;

/// Serves `/1.0` over TLS, accepting only clients presenting `trusted_client`.
async fn tls_server(server: &Pem, trusted_client: &Pem) -> u16 {
    let mut roots = RootCertStore::empty();
    roots.add(trusted_client.der.clone()).expect("root");
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let verifier = WebPkiClientVerifier::builder_with_provider(Arc::new(roots), provider.clone())
        .build()
        .expect("verifier");
    let config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("protocol versions")
        .with_client_cert_verifier(verifier)
        .with_single_cert(
            vec![server.der.clone()],
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(server.key_der.clone())),
        )
        .expect("server config");
    let acceptor = TlsAcceptor::from(Arc::new(config));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let port = listener.local_addr().expect("addr").port();
    tokio::spawn(async move {
        loop {
            let Ok((tcp, _)) = listener.accept().await else {
                return;
            };
            let acceptor = acceptor.clone();
            tokio::spawn(async move {
                let Ok(mut tls) = acceptor.accept(tcp).await else {
                    return;
                };
                let mut buf = vec![0u8; 4096];
                let _ = tls.read(&mut buf).await;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{SERVER_JSON}",
                    SERVER_JSON.len()
                );
                let _ = tls.write_all(resp.as_bytes()).await;
                let _ = tls.shutdown().await;
            });
        }
    });
    port
}

#[tokio::test]
async fn pinned_incus_style_certificate_named_unspecified_connects_by_ip() {
    let server = incus_like(&["unspecified"], false);
    let client = incus_like(&[], true);
    let port = tls_server(&server, &client).await;
    let p = Provider::Incus(
        IncusClient::mtls(&cfg(port, "127.0.0.1", &client, &server, None)).expect("client"),
    );
    let info = p
        .server_info()
        .await
        .expect("handshake and request succeed");
    assert_eq!(info.server_version.as_deref(), Some("7.0.2"));
}

#[tokio::test]
async fn certificate_naming_the_host_needs_no_override() {
    let server = incus_like(&["localhost"], false);
    let client = incus_like(&[], true);
    let port = tls_server(&server, &client).await;
    let c = IncusClient::mtls(&cfg(port, "localhost", &client, &server, None)).expect("client");
    assert!(c.server_info().await.is_ok());
}

/// A standalone server's certificate names its host, not the address Apelora dials: a sector
/// takes the name from its own optional `APELORA_SECTOR_<credentials>_TLS_SERVER_NAME` (ADR 0018).
#[tokio::test]
async fn a_sector_checks_its_server_certificate_against_its_own_tls_name() {
    let server = incus_like(&["site-b-host"], false);
    let client = incus_like(&[], true);
    let port = tls_server(&server, &client).await;
    let dir = std::env::temp_dir().join(format!("apelora-sector-mtls-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("dir");
    let files = [
        ("CLIENT_CERT", &client.cert),
        ("CLIENT_KEY", &client.key),
        ("SERVER_CERT", &server.cert),
    ];
    for (f, pem) in files {
        std::fs::write(dir.join(f), pem).expect("write");
    }
    let env = |with_name: bool| {
        let dir = dir.clone();
        move |k: &str| {
            let f = k.strip_prefix("APELORA_SECTOR_SITE_B_")?;
            match f {
                "TLS_SERVER_NAME" => with_name.then(|| "site-b-host".to_owned()),
                // Pinned, the default.
                "TRUST" => None,
                _ => Some(dir.join(f).display().to_string()),
            }
        }
    };
    let home = Provider::Incus(IncusClient::plain_for_tests("http://127.0.0.1:1"));
    let url = format!("https://127.0.0.1:{port}");
    let err =
        apelora_incus_adapter::config::sector_provider(env(false), "site-b", &url, "SITE_B", &home)
            .expect_err("the address is not the certificate's name");
    assert!(err.contains("set the TLS server name"), "{err}");
    let sector =
        apelora_incus_adapter::config::sector_provider(env(true), "site-b", &url, "SITE_B", &home)
            .expect("named");
    let info = sector.server_info().await.expect("handshake");
    assert_eq!(info.server_version.as_deref(), Some("7.0.2"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn a_different_server_certificate_is_rejected() {
    let server = incus_like(&["unspecified"], false);
    let impostor_pin = incus_like(&["unspecified"], false);
    let client = incus_like(&[], true);
    let port = tls_server(&server, &client).await;
    let c =
        IncusClient::mtls(&cfg(port, "127.0.0.1", &client, &impostor_pin, None)).expect("client");
    let err = c
        .server_info()
        .await
        .expect_err("must not trust an unpinned certificate");
    assert!(
        matches!(&err, AdapterError::Connectivity(m) if m.to_lowercase().contains("certificate")),
        "{err:?}"
    );
}

#[tokio::test]
async fn a_client_the_server_does_not_trust_is_rejected() {
    let server = incus_like(&["unspecified"], false);
    let trusted = incus_like(&[], true);
    let stranger = incus_like(&[], true);
    let port = tls_server(&server, &trusted).await;
    let c = IncusClient::mtls(&cfg(port, "127.0.0.1", &stranger, &server, None)).expect("client");
    assert!(matches!(
        c.server_info().await,
        Err(AdapterError::Connectivity(_))
    ));
}

#[test]
fn an_explicit_name_the_certificate_does_not_cover_is_refused() {
    let server = incus_like(&["unspecified"], false);
    let client = incus_like(&[], true);
    let err = IncusClient::mtls(&cfg(
        8443,
        "127.0.0.1",
        &client,
        &server,
        Some("incus.example.test"),
    ))
    .expect_err("must refuse");
    assert!(
        matches!(&err, AdapterError::InvalidConfig(m) if m.contains("incus.example.test")),
        "{err:?}"
    );
}

/// An X.509 v1 certificate (public part only), as `openssl req -x509` without extensions makes.
const V1_CERT: &str = "-----BEGIN CERTIFICATE-----
MIIBGDCBwAIJANDltaFVvjsDMAoGCCqGSM49BAMCMBUxEzARBgNVBAMMCnYxLWZp
eHR1cmUwHhcNMjYxMDIwMDAxNDMxWhcNMzYxMDE3MDAxNDMxWjAVMRMwEQYDVQQD
DAp2MS1maXh0dXJlMFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEY7F5JBaf3JKv
feE1YKCMo6MIOiaREi77va27MqH7rpgK60npZpQVOmZoolvuewS6EEpPsSAOypgE
SfkyU0Gy2zAKBggqhkjOPQQDAgNHADBEAiAaLgTLvjB+4ZQq9ra5gXgs5TlM0Pvp
/gWbWvQ5pDTAwgIgTnOk8GtesUkJw/B0atIOG1z0TM+cd49HeJ3zIXG2iYQ=
-----END CERTIFICATE-----
";

#[test]
fn a_version_1_client_certificate_is_named_as_the_problem() {
    let server = incus_like(&["unspecified"], false);
    let client = incus_like(&[], true);
    let mut c = cfg(8443, "127.0.0.1", &client, &server, None);
    c.client_cert_pem = V1_CERT.as_bytes().to_vec();
    let err = IncusClient::mtls(&c).expect_err("v1 is refused");
    assert!(
        matches!(&err, AdapterError::InvalidConfig(m) if m.contains("client certificate: X.509 v3 is required")),
        "{err:?}"
    );
}

#[test]
fn the_client_knows_when_its_certificates_expire() {
    let server = incus_like(&["unspecified"], false);
    let mut p = CertificateParams::new(Vec::<String>::new()).expect("params");
    p.not_after = rcgen::date_time_ymd(2027, 1, 15);
    p.extended_key_usages = vec![ExtendedKeyUsagePurpose::ClientAuth];
    let key = KeyPair::generate_for(&PKCS_ECDSA_P384_SHA384).expect("key");
    let cert = p.self_signed(&key).expect("cert");
    let client = Pem {
        cert: cert.pem(),
        key: key.serialize_pem(),
        der: cert.der().clone(),
        key_der: key.serialize_der(),
    };
    let c = IncusClient::mtls(&cfg(8443, "127.0.0.1", &client, &server, None)).expect("client");
    let certs = c.certificates().expect("certificates");
    // 2027-01-15T00:00:00Z
    assert_eq!(certs.client.not_after, 1_799_971_200);
    assert_eq!(certs.trust, "pin");
    assert_eq!(
        certs.server.map(|s| s.not_after),
        apelora_incus_adapter::certificate_not_after(server.cert.as_bytes()).ok()
    );
    assert!(apelora_incus_adapter::certificate_not_after(b"not a certificate").is_err());
}

/// Writes the three identity files a configuration names and returns a lookup for them: the home
/// settings (`APELORA_INCUS_*`, with `url`) and sector `SITE_B`'s.
fn identity_files(
    tag: &str,
    url: &str,
    files: [&str; 3],
) -> (std::path::PathBuf, impl Fn(&str) -> Option<String> + use<>) {
    let dir = std::env::temp_dir().join(format!("apelora-{tag}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("dir");
    let names = ["CLIENT_CERT", "CLIENT_KEY", "SERVER_CERT"];
    for (f, contents) in names.iter().zip(files) {
        std::fs::write(dir.join(f), contents).expect("write");
    }
    let (root, url) = (dir.clone(), url.to_owned());
    let get = move |k: &str| {
        if k == apelora_incus_adapter::config::URL {
            return Some(url.clone());
        }
        let f = k
            .strip_prefix("APELORA_INCUS_")
            .or_else(|| k.strip_prefix("APELORA_SECTOR_SITE_B_"))?;
        names
            .contains(&f)
            .then(|| root.join(f).display().to_string())
    };
    (dir, get)
}

/// The lines of a PEM file between its BEGIN and END lines: the material itself.
fn body_lines(pem: &str) -> Vec<&str> {
    pem.lines()
        .filter(|l| !l.starts_with("-----") && l.len() > 8)
        .collect()
}

/// Startup and sector errors are logged and shown to administrators, so they say what is wrong
/// and never repeat what the certificate or key files contain. (Code scanning alerts #61-#65 were
/// about this flow: what reached the messages was the setting names, not the files.)
#[test]
fn identity_errors_name_the_problem_and_never_repeat_the_file_contents() {
    let server = incus_like(&["unspecified"], false);
    let client = incus_like(&[], true);
    let url = "https://127.0.0.1:1";
    let home = Provider::Incus(IncusClient::plain_for_tests("http://127.0.0.1:1"));
    // A key file damaged in one line: the other lines are real key material.
    let mut damaged: Vec<String> = client.key.lines().map(str::to_owned).collect();
    damaged[2] = "!!!! damaged !!!!".to_owned();
    let damaged = damaged.join("\n");
    let marker = "apelora-marker-7f3a9c";
    let not_pem = format!("not a certificate {marker}\n");
    let cases = [
        (
            "key",
            [client.cert.as_str(), damaged.as_str(), server.cert.as_str()],
        ),
        (
            "cert",
            [not_pem.as_str(), client.key.as_str(), server.cert.as_str()],
        ),
        (
            "server",
            [client.cert.as_str(), client.key.as_str(), not_pem.as_str()],
        ),
    ];
    for (tag, files) in cases {
        let (dir, get) = identity_files(&format!("identity-{tag}"), url, files);
        let Err(home_err) = apelora_incus_adapter::config::provider_from_env(&get) else {
            panic!("{tag}: a damaged identity must be refused");
        };
        let Err(sector_err) =
            apelora_incus_adapter::config::sector_provider(&get, "site-b", url, "SITE_B", &home)
        else {
            panic!("{tag}: a damaged sector identity must be refused");
        };
        for err in [&home_err, &sector_err] {
            assert!(
                err.contains("certificate") || err.contains("key"),
                "{tag}: says what is wrong: {err}"
            );
            assert!(!err.contains(marker), "{tag}: repeats a file: {err}");
            for f in files {
                for line in body_lines(f) {
                    assert!(!err.contains(line), "{tag}: repeats PEM material: {err}");
                }
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// A missing or unreadable file is reported by the setting that names it and its path, which is
/// what an administrator needs to fix it.
#[test]
fn an_unreadable_identity_file_is_reported_by_its_setting_and_path() {
    let get = |k: &str| match k {
        "APELORA_INCUS_URL" => Some("https://127.0.0.1:1".to_owned()),
        _ => Some("/nonexistent/apelora.pem".to_owned()),
    };
    let Err(err) = apelora_incus_adapter::config::provider_from_env(get) else {
        panic!("must fail");
    };
    assert!(
        err.starts_with("APELORA_INCUS_CLIENT_CERT: cannot read /nonexistent/apelora.pem"),
        "{err}"
    );
}

/// A sector's errors reach the sector list and job messages, which people without access to the
/// control plane's files read: a missing file is reported by its setting only, and the path goes
/// to the control plane's log (security review, LOW).
#[test]
fn a_sectors_unreadable_identity_file_is_reported_by_its_setting_without_the_path() {
    let get = |_: &str| Some("/nonexistent/apelora-sector.pem".to_owned());
    let home = Provider::Incus(IncusClient::plain_for_tests("http://127.0.0.1:1"));
    let Err(err) = apelora_incus_adapter::config::sector_provider(
        get,
        "site-b",
        "https://127.0.0.1:1",
        "SITE_B",
        &home,
    ) else {
        panic!("must fail");
    };
    assert!(
        err.starts_with("APELORA_SECTOR_SITE_B_CLIENT_CERT: "),
        "names the setting: {err}"
    );
    assert!(!err.contains("/nonexistent"), "no path: {err}");
}

/// Building a client never resolves its host (a blocking lookup inside the async runtime): the
/// address is looked up when a request connects, and a host that does not resolve fails that
/// request (security review, LOW).
#[tokio::test]
async fn building_a_client_does_not_resolve_its_host() {
    let server = incus_like(&["unspecified"], false);
    let client = incus_like(&[], true);
    let c = IncusClient::mtls(&cfg(
        8443,
        "apelora-no-such-host.invalid",
        &client,
        &server,
        None,
    ))
    .expect("built without a lookup");
    assert!(c.server_info().await.is_err());
}

/// ADR 0029: the members of an Incus cluster present one cluster certificate, so one pin (and
/// one TLS name) verifies every address. An address that is down is skipped, and so is one that
/// presents another certificate: verification is never relaxed to reach a member.
#[tokio::test]
async fn every_address_of_a_cluster_is_verified_against_the_one_pinned_certificate() {
    let cluster = incus_like(&["cluster-host"], false);
    let impostor = incus_like(&["cluster-host"], false);
    let client = incus_like(&[], true);
    let good = tls_server(&cluster, &client).await;
    let wrong = tls_server(&impostor, &client).await;
    let down = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        l.local_addr().expect("addr").port()
    };
    let urls = |ports: &[u16]| {
        let mut c = cfg(
            ports[0],
            "127.0.0.1",
            &client,
            &cluster,
            Some("cluster-host"),
        );
        c.url = ports
            .iter()
            .map(|p| format!("https://127.0.0.1:{p}"))
            .collect::<Vec<_>>()
            .join(",");
        c
    };
    let c = IncusClient::mtls(&urls(&[down, wrong, good]))
        .expect("client")
        .with_member_discovery(false)
        .with_connection_name("t-tls-cluster");
    assert_eq!(
        c.addresses(),
        [down, wrong, good].map(|p| format!("127.0.0.1:{p}"))
    );
    let info = c
        .server_info()
        .await
        .expect("the member with the pinned certificate");
    assert_eq!(info.server_version.as_deref(), Some("7.0.2"));
    assert_eq!(c.address_in_use(), Some(format!("127.0.0.1:{good}")));

    // Only a down member and one with another certificate: no connection at all.
    let c = IncusClient::mtls(&urls(&[down, wrong]))
        .expect("client")
        .with_member_discovery(false);
    let err = c.server_info().await.expect_err("never accepted");
    assert!(matches!(err, AdapterError::Connectivity(_)), "{err:?}");

    // Plain HTTP anywhere in the list is refused when the client is built.
    let mut mixed = urls(&[good]);
    mixed.url = format!("https://127.0.0.1:{good},http://127.0.0.1:{good}");
    assert!(matches!(
        IncusClient::mtls(&mixed),
        Err(AdapterError::InvalidConfig(m)) if m.contains("https://")
    ));
}
