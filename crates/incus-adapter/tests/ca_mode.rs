// SPDX-License-Identifier: AGPL-3.0-only
//! Incus in CA mode (`APELORA_INCUS_TRUST=ca`, ADR 0019): the server certificate is trusted
//! because it chains to the trust bundle (`APELORA_CA_BUNDLE`) and names the expected host, not
//! because it is pinned. Real mutual-TLS handshakes against a local rustls server whose
//! certificate an organisation's throwaway authority issued, and then renewed, while the same
//! client keeps working. Evidence: CONTRACT VERIFIED for the TLS layer; not a real Incus server.

mod common;

use std::sync::{Arc, Mutex};

use apelora_incus_adapter::{IncusClient, IncusConfig, Provider, ServerTrust};
use common::{Pem, incus_like};
use rcgen::{
    BasicConstraints, CertificateParams, DnType, ExtendedKeyUsagePurpose, IsCa, Issuer, KeyPair,
    KeyUsagePurpose,
};
use rustls::RootCertStore;
use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::server::WebPkiClientVerifier;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_rustls::TlsAcceptor;

const SERVER_JSON: &str = r#"{"type":"sync","status":"Success","status_code":200,"error_code":0,"error":"","metadata":{"api_extensions":[],"api_status":"stable","api_version":"1.0","auth":"trusted","environment":{"server_clustered":false,"server_version":"7.7"}}}"#;

struct Ca {
    pem: String,
    issuer: Issuer<'static, KeyPair>,
}

fn ca(name: &str) -> Ca {
    let key = KeyPair::generate().expect("key");
    let mut p = CertificateParams::new(Vec::<String>::new()).expect("params");
    p.distinguished_name.push(DnType::CommonName, name);
    p.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    p.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    let cert = p.self_signed(&key).expect("ca");
    Ca {
        pem: cert.pem(),
        issuer: Issuer::new(p, key),
    }
}

/// A server leaf for `names`, issued by `ca`, with `serial` in its common name so a renewal can
/// be told apart.
fn issued(ca: &Ca, names: &[&str], serial: u32) -> Pem {
    let key = KeyPair::generate().expect("key");
    let mut p = CertificateParams::new(names.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>())
        .expect("params");
    p.distinguished_name
        .push(DnType::CommonName, format!("incus-{serial}"));
    p.is_ca = IsCa::ExplicitNoCa;
    p.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    let cert = p.signed_by(&key, &ca.issuer).expect("leaf");
    Pem {
        cert: cert.pem(),
        key: key.serialize_pem(),
        der: cert.der().clone(),
        key_der: key.serialize_der(),
    }
}

type Shared = Arc<Mutex<Arc<rustls::ServerConfig>>>;

fn server_config(server: &Pem, trusted_client: &Pem) -> Arc<rustls::ServerConfig> {
    let mut roots = RootCertStore::empty();
    roots.add(trusted_client.der.clone()).expect("root");
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let verifier = WebPkiClientVerifier::builder_with_provider(Arc::new(roots), provider.clone())
        .build()
        .expect("verifier");
    Arc::new(
        rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .expect("protocol versions")
            .with_client_cert_verifier(verifier)
            .with_single_cert(
                vec![server.der.clone()],
                PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(server.key_der.clone())),
            )
            .expect("server config"),
    )
}

/// Serves `/1.0` over TLS with whatever certificate `shared` holds when a connection arrives.
async fn tls_server(shared: Shared) -> u16 {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let port = listener.local_addr().expect("addr").port();
    tokio::spawn(async move {
        while let Ok((tcp, _)) = listener.accept().await {
            let config = shared.lock().expect("lock").clone();
            tokio::spawn(async move {
                let Ok(mut tls) = TlsAcceptor::from(config).accept(tcp).await else {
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

fn ca_cfg(port: u16, client: &Pem, bundle: &str, name: Option<&str>) -> IncusConfig {
    IncusConfig {
        url: format!("https://127.0.0.1:{port}"),
        client_cert_pem: client.cert.clone().into_bytes(),
        client_key_pem: client.key.clone().into_bytes(),
        server_cert_pem: Vec::new(),
        tls_server_name: name.map(str::to_owned),
        trust: ServerTrust::Ca(
            apelora_tls::Bundle::from_pem("/etc/apelora/ca.pem", bundle.as_bytes())
                .expect("bundle"),
        ),
    }
}

#[tokio::test]
async fn ca_mode_trusts_what_chains_to_the_bundle_and_follows_a_renewal_without_a_new_client() {
    let org = ca("Example Organisation Root");
    let client = incus_like(&[], true);
    let first = issued(&org, &["incus.example.org"], 1);
    let shared: Shared = Arc::new(Mutex::new(server_config(&first, &client)));
    let port = tls_server(shared.clone()).await;
    let c = Provider::Incus(
        IncusClient::mtls(&ca_cfg(port, &client, &org.pem, Some("incus.example.org")))
            .expect("client"),
    );
    // Before any connection only the client certificate is known.
    let before = c.certificates().expect("certificates");
    assert!(before.server.is_none(), "{:?}", before.server);
    let info = c.server_info().await.expect("chains to the bundle");
    assert_eq!(info.server_version.as_deref(), Some("7.7"));
    // The certificate shown is the one presented in the handshake.
    let seen = c
        .certificates()
        .expect("certificates")
        .server
        .expect("seen");
    assert_eq!(seen.subject, "CN=incus-1");
    assert_eq!(seen.issuer, "CN=Example Organisation Root");

    // The authority renews the server's certificate (new key, same name). The same client,
    // built once, keeps working and reports the new certificate.
    let renewed = issued(&org, &["incus.example.org"], 2);
    *shared.lock().expect("lock") = server_config(&renewed, &client);
    c.server_info()
        .await
        .expect("the renewed certificate is trusted");
    let seen = c
        .certificates()
        .expect("certificates")
        .server
        .expect("seen");
    assert_eq!(seen.subject, "CN=incus-2");
}

#[tokio::test]
async fn ca_mode_refuses_another_authority_and_a_name_the_certificate_does_not_carry() {
    let org = ca("Example Organisation Root");
    let client = incus_like(&[], true);
    let server = issued(&org, &["incus.example.org"], 1);
    let port = tls_server(Arc::new(Mutex::new(server_config(&server, &client)))).await;

    let other = ca("Another Root");
    let c = IncusClient::mtls(&ca_cfg(
        port,
        &client,
        &other.pem,
        Some("incus.example.org"),
    ))
    .expect("client");
    let err = c.server_info().await.expect_err("not our authority");
    assert!(
        err.to_string().to_lowercase().contains("certificate"),
        "{err}"
    );

    let wrong_name = IncusClient::mtls(&ca_cfg(port, &client, &org.pem, Some("other.example.org")))
        .expect("client");
    assert!(wrong_name.server_info().await.is_err(), "name not checked");

    // Without a name, the address dialled is the name; the certificate does not carry it.
    let by_address = IncusClient::mtls(&ca_cfg(port, &client, &org.pem, None)).expect("client");
    assert!(
        by_address.server_info().await.is_err(),
        "address not checked"
    );
    // A certificate that carries the address is trusted by address.
    let with_ip = issued(&org, &["127.0.0.1"], 3);
    let port = tls_server(Arc::new(Mutex::new(server_config(&with_ip, &client)))).await;
    let by_address = IncusClient::mtls(&ca_cfg(port, &client, &org.pem, None)).expect("client");
    by_address
        .server_info()
        .await
        .expect("named by its address");
}

#[tokio::test]
async fn pinning_stays_the_default_and_ignores_the_bundle() {
    // A certificate the bundle's authority issued is still refused when another one is pinned.
    let org = ca("Example Organisation Root");
    let client = incus_like(&[], true);
    let server = issued(&org, &["incus.example.org"], 1);
    let port = tls_server(Arc::new(Mutex::new(server_config(&server, &client)))).await;
    let pinned = incus_like(&["incus.example.org"], false);
    let mut cfg = common::cfg(
        port,
        "127.0.0.1",
        &client,
        &pinned,
        Some("incus.example.org"),
    );
    assert!(matches!(cfg.trust, ServerTrust::Pinned));
    assert!(apelora_tls::install(
        apelora_tls::Bundle::from_pem("/etc/apelora/ca.pem", org.pem.as_bytes()).expect("bundle")
    ));
    let c = IncusClient::mtls(&cfg).expect("client");
    assert!(
        c.server_info().await.is_err(),
        "the bundle must not widen a pin"
    );
    // Pinning works only for a self-signed certificate (what Incus generates): a certificate an
    // authority issued cannot be pinned on its own, because the TLS library looks for its issuer
    // among the trusted roots. Such a certificate needs CA mode. The list shows the pinned file
    // until a handshake succeeds.
    cfg.server_cert_pem = server.cert.clone().into_bytes();
    let c = IncusClient::mtls(&cfg).expect("client");
    let pinned = c
        .certificates()
        .expect("certificates")
        .server
        .expect("pinned");
    assert_eq!(pinned.subject, "CN=incus-1");
    let err = c
        .server_info()
        .await
        .expect_err("an issued leaf cannot be pinned");
    assert!(err.to_string().contains("UnknownIssuer"), "{err}");
}
