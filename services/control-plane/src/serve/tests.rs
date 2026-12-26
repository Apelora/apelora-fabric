use super::*;
use std::collections::HashMap;

fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
    let m: HashMap<String, String> = pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect();
    move |k| m.get(k).cloned()
}

fn addr(s: &str) -> SocketAddr {
    s.parse().expect("addr")
}

#[test]
fn loopback_serves_plain_http_as_before() {
    assert_eq!(
        listening(addr("127.0.0.1:8080"), env(&[])),
        Ok(Listening::Loopback)
    );
    assert_eq!(
        listening(addr("[::1]:8080"), env(&[])),
        Ok(Listening::Loopback)
    );
}

#[test]
fn a_reachable_address_needs_tls_or_a_declared_proxy() {
    for a in ["0.0.0.0:8080", "10.0.0.5:8080", "[::]:8080"] {
        let err = listening(addr(a), env(&[])).expect_err(a);
        assert!(
            err.contains("APELORA_TLS_CERT") && err.contains("APELORA_BEHIND_PROXY=1"),
            "{err}"
        );
    }
    assert_eq!(
        listening(addr("0.0.0.0:8080"), env(&[("APELORA_BEHIND_PROXY", "1")])),
        Ok(Listening::BehindProxy)
    );
    assert_eq!(
        listening(
            addr("0.0.0.0:8443"),
            env(&[
                ("APELORA_TLS_CERT", "/etc/a.pem"),
                ("APELORA_TLS_KEY", "/etc/a.key")
            ])
        ),
        Ok(Listening::Tls {
            cert: "/etc/a.pem".into(),
            key: "/etc/a.key".into()
        })
    );
    assert!(listening(addr("0.0.0.0:8080"), env(&[("APELORA_BEHIND_PROXY", "0")])).is_err());
}

#[test]
fn half_a_tls_setting_or_an_unclear_proxy_flag_is_an_error() {
    let e = listening(
        addr("127.0.0.1:8080"),
        env(&[("APELORA_TLS_CERT", "/a.pem")]),
    )
    .expect_err("cert only");
    assert!(e.contains("APELORA_TLS_KEY is not"), "{e}");
    let e = listening(
        addr("127.0.0.1:8080"),
        env(&[("APELORA_TLS_KEY", "/a.key")]),
    )
    .expect_err("key only");
    assert!(e.contains("APELORA_TLS_CERT is not"), "{e}");
    let e = listening(
        addr("0.0.0.0:8080"),
        env(&[("APELORA_BEHIND_PROXY", "maybe")]),
    )
    .expect_err("flag");
    assert!(e.starts_with("APELORA_BEHIND_PROXY must be"), "{e}");
}

#[test]
fn unreadable_or_mismatched_tls_files_are_named_in_the_error() {
    let e = WebCertificate::load("/nonexistent/cert.pem", "/nonexistent/key.pem")
        .expect_err("missing files");
    assert!(
        e.starts_with("APELORA_TLS_CERT (/nonexistent/cert.pem)"),
        "{e}"
    );
    let dir = scratch_dir("mismatch");
    let (a, b) = (self_signed(), self_signed());
    let (cert, key) = (dir.join("a.pem"), dir.join("b.key"));
    std::fs::write(&cert, a.cert.pem()).expect("write");
    std::fs::write(&key, b.signing_key.serialize_pem()).expect("write");
    let e = WebCertificate::load(cert.to_str().expect("path"), key.to_str().expect("path"))
        .expect_err("mismatched pair");
    assert!(e.contains("do not form a usable pair"), "{e}");
    assert!(e.contains("b.key") && e.contains("named_curve"), "{e}");
    let _ = std::fs::remove_dir_all(dir);
}

fn self_signed() -> rcgen::CertifiedKey<rcgen::KeyPair> {
    rcgen::generate_simple_self_signed(vec!["localhost".to_owned()]).expect("certificate")
}

/// A fresh directory under the system's temporary directory (never in the repository).
fn scratch_dir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "apelora-serve-test-{name}-{}",
        uuid::Uuid::new_v4()
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");
    dir
}

/// The real API behind the TLS listener: a client that trusts the generated certificate gets
/// an answer with HSTS; a plain-HTTP client gets nothing.
#[tokio::test]
async fn the_api_answers_over_tls_with_hsts_and_not_in_clear_text() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let generated = self_signed();
    let dir = scratch_dir("tls");
    let (cert, key) = (dir.join("cert.pem"), dir.join("key.pem"));
    std::fs::write(&cert, generated.cert.pem()).expect("write");
    std::fs::write(&key, generated.signing_key.serialize_pem()).expect("write");
    let acceptor = WebCertificate::load(cert.to_str().expect("path"), key.to_str().expect("path"))
        .expect("tls")
        .acceptor()
        .expect("acceptor");
    let _ = std::fs::remove_dir_all(&dir);

    let state = crate::api::AppState::new(
        apelora_incus_adapter::Provider::Mock(apelora_incus_adapter::MockIncus::default()),
        crate::api::Auth::DisabledForDevelopment,
    )
    .with_tls(true);
    let tcp = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let listener = TlsListener::new(tcp, acceptor).expect("listener");
    let local = axum::serve::Listener::local_addr(&listener).expect("addr");
    tokio::spawn(async move {
        axum::serve(
            axum::serve::ListenerExt::tap_io(listener, |_| {}),
            crate::api::router(state).into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .expect("serve");
    });

    // Plain HTTP to the TLS port: no HTTP answer.
    let mut plain = TcpStream::connect(local).await.expect("connect");
    plain
        .write_all(b"GET /api/v1/health HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .await
        .expect("write");
    let mut answer = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(5), plain.read_to_end(&mut answer)).await;
    assert!(!String::from_utf8_lossy(&answer).contains("HTTP/1.1 200"));

    let mut roots = rustls::RootCertStore::empty();
    roots.add(generated.cert.der().clone()).expect("root");
    let client = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .expect("versions")
    .with_root_certificates(roots)
    .with_no_client_auth();
    let connector = tokio_rustls::TlsConnector::from(Arc::new(client));
    let tcp = TcpStream::connect(local).await.expect("connect");
    let name = rustls_pki_types::ServerName::try_from("localhost").expect("name");
    let mut tls = connector.connect(name, tcp).await.expect("handshake");
    tls.write_all(b"GET /api/v1/health HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .await
        .expect("write");
    let mut answer = Vec::new();
    tls.read_to_end(&mut answer).await.expect("read");
    let text = String::from_utf8_lossy(&answer).to_lowercase();
    assert!(text.starts_with("http/1.1 200"), "{text}");
    assert!(
        text.contains("strict-transport-security: max-age=31536000"),
        "{text}"
    );
    assert!(text.contains("\"connected\":false"), "{text}");
}

// ---- reloading the web certificate --------------------------------------------------------------

struct Ca {
    pem: String,
    der: rustls_pki_types::CertificateDer<'static>,
    issuer: rcgen::Issuer<'static, rcgen::KeyPair>,
}

fn ca() -> Ca {
    let key = rcgen::KeyPair::generate().expect("key");
    let mut p = rcgen::CertificateParams::new(Vec::<String>::new()).expect("params");
    p.distinguished_name
        .push(rcgen::DnType::CommonName, "Example Throwaway Root");
    p.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
    p.key_usages = vec![
        rcgen::KeyUsagePurpose::KeyCertSign,
        rcgen::KeyUsagePurpose::CrlSign,
    ];
    let cert = p.self_signed(&key).expect("ca");
    Ca {
        pem: cert.pem(),
        der: cert.der().clone(),
        issuer: rcgen::Issuer::new(p, key),
    }
}

/// A `localhost` leaf from `ca` with `cn` as its common name: (chain PEM, key PEM).
fn leaf(ca: &Ca, cn: &str, valid_until: Option<(i32, u8, u8)>) -> (String, String) {
    let key = rcgen::KeyPair::generate().expect("key");
    let mut p = rcgen::CertificateParams::new(vec!["localhost".to_owned()]).expect("params");
    p.distinguished_name.push(rcgen::DnType::CommonName, cn);
    p.is_ca = rcgen::IsCa::ExplicitNoCa;
    p.extended_key_usages = vec![rcgen::ExtendedKeyUsagePurpose::ServerAuth];
    if let Some((y, m, d)) = valid_until {
        p.not_before = rcgen::date_time_ymd(y - 1, m, d);
        p.not_after = rcgen::date_time_ymd(y, m, d);
    }
    let cert = p.signed_by(&key, &ca.issuer).expect("leaf");
    (format!("{}{}", cert.pem(), ca.pem), key.serialize_pem())
}

struct Files {
    dir: std::path::PathBuf,
    cert: String,
    key: String,
}

impl Files {
    fn new(name: &str) -> Self {
        let dir = scratch_dir(name);
        let cert = dir.join("api-chain.pem").display().to_string();
        let key = dir.join("api.key").display().to_string();
        Files { dir, cert, key }
    }
    fn put(&self, (cert, key): &(String, String)) {
        std::fs::write(&self.cert, cert).expect("write");
        std::fs::write(&self.key, key).expect("write");
    }
}

impl Drop for Files {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Serves the real API with `web`'s certificate on a loopback port.
async fn serve_api(web: &Arc<WebCertificate>) -> SocketAddr {
    let state = crate::api::AppState::new(
        apelora_incus_adapter::Provider::Mock(apelora_incus_adapter::MockIncus::default()),
        crate::api::Auth::DisabledForDevelopment,
    )
    .with_tls(true);
    let tcp = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let listener = TlsListener::new(tcp, web.acceptor().expect("acceptor")).expect("listener");
    let local = axum::serve::Listener::local_addr(&listener).expect("addr");
    tokio::spawn(async move {
        axum::serve(
            axum::serve::ListenerExt::tap_io(listener, |_| {}),
            crate::api::router(state).into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .expect("serve");
    });
    local
}

/// A client that trusts `ca` and keeps its connection open between requests.
fn client(ca: &Ca) -> reqwest::Client {
    reqwest::Client::builder()
        .tls_certs_only([reqwest::Certificate::from_der(ca.der.as_ref()).expect("ca")])
        .tls_info(true)
        .pool_max_idle_per_host(1)
        .build()
        .expect("client")
}

/// The subject of the certificate the server presented for this request.
async fn served_by(c: &reqwest::Client, at: SocketAddr) -> String {
    let res = c
        .get(format!("https://localhost:{}/api/v1/health", at.port()))
        .send()
        .await
        .expect("request");
    assert_eq!(res.status(), 200);
    let der = res
        .extensions()
        .get::<reqwest::tls::TlsInfo>()
        .and_then(|t| t.peer_certificate())
        .expect("peer certificate")
        .to_vec();
    let _ = res.bytes().await;
    apelora_tls::describe(&der).expect("describe").subject
}

#[tokio::test]
async fn a_renewed_certificate_is_served_to_new_connections_while_open_ones_carry_on() {
    let ca = ca();
    let files = Files::new("reload");
    files.put(&leaf(&ca, "apelora-1", None));
    let web = WebCertificate::load(&files.cert, &files.key).expect("load");
    assert_eq!(web.chain()[0].subject, "CN=apelora-1");
    let at = serve_api(&web).await;
    let open = client(&ca);
    assert_eq!(served_by(&open, at).await, "CN=apelora-1");

    // Renewed by the same authority, put in place, and reloaded: no restart.
    files.put(&leaf(&ca, "apelora-2", None));
    let r = web.reload().expect("reloaded").expect("changed");
    assert_eq!(
        (r.previous.subject.as_str(), r.current.subject.as_str()),
        ("CN=apelora-1", "CN=apelora-2")
    );
    // The connection that was open keeps working on the certificate it started with...
    assert_eq!(served_by(&open, at).await, "CN=apelora-1");
    // ...and every new connection gets the new one.
    assert_eq!(served_by(&client(&ca), at).await, "CN=apelora-2");
    assert_eq!(web.chain()[0].subject, "CN=apelora-2");
    assert!(web.refused().is_none());
    // Nothing changed: nothing to do.
    assert!(web.reload().expect("read").is_none());
}

#[tokio::test]
async fn a_bad_new_certificate_is_refused_and_the_old_one_stays_in_use() {
    let ca = ca();
    let files = Files::new("refuse");
    let good = leaf(&ca, "apelora-1", None);
    files.put(&good);
    let web = WebCertificate::load(&files.cert, &files.key).expect("load");
    let at = serve_api(&web).await;

    // A key that does not match the certificate (renewal half done).
    let other = leaf(&ca, "apelora-2", None);
    files.put(&(other.0.clone(), good.1.clone()));
    let e = web.reload().expect_err("mismatched pair");
    assert!(e.contains("do not form a usable pair"), "{e}");
    // An expired certificate.
    files.put(&leaf(&ca, "apelora-old", Some((2020, 1, 1))));
    let e = web.reload().expect_err("expired");
    assert!(e.contains("expired on 2020-01-01"), "{e}");
    // Not a certificate at all.
    files.put(&("not a certificate".to_owned(), good.1.clone()));
    let e = web.reload().expect_err("garbage");
    assert!(e.starts_with("APELORA_TLS_CERT ("), "{e}");

    // Still serving the old certificate, and saying why the new file was refused.
    assert_eq!(served_by(&client(&ca), at).await, "CN=apelora-1");
    assert_eq!(web.chain()[0].subject, "CN=apelora-1");
    let (_, why) = web.refused().expect("refusal recorded");
    assert!(why.starts_with("APELORA_TLS_CERT ("), "{why}");
    // Fixed: the refusal is cleared.
    files.put(&other);
    web.reload().expect("reloaded");
    assert!(web.refused().is_none());
}

#[tokio::test]
async fn the_watcher_reloads_when_the_files_change_or_when_asked_and_reports_each_outcome_once() {
    let ca = ca();
    let files = Files::new("watch");
    let first = leaf(&ca, "apelora-1", None);
    files.put(&first);
    let web = WebCertificate::load(&files.cert, &files.key).expect("load");
    let (tx, mut outcomes) = mpsc::unbounded_channel();
    let ask = Arc::new(tokio::sync::Notify::new());
    tokio::spawn(watch(
        web.clone(),
        Duration::from_millis(20),
        ask.clone(),
        move |o: &Reload| {
            let _ = tx.send(o.clone());
        },
    ));
    async fn next(o: &mut mpsc::UnboundedReceiver<Reload>) -> Reload {
        tokio::time::timeout(Duration::from_secs(10), o.recv())
            .await
            .expect("an outcome in time")
            .expect("outcome")
    }

    // The files change: reloaded once they are stable.
    files.put(&leaf(&ca, "apelora-2", None));
    match next(&mut outcomes).await {
        Reload::Reloaded { trigger, change } => {
            assert_eq!(trigger, "file-change");
            assert_eq!(change.current.subject, "CN=apelora-2");
        }
        other => panic!("{other:?}"),
    }
    // A bad file is refused and reported once, not at every check.
    files.put(&(first.0.clone(), leaf(&ca, "x", None).1));
    match next(&mut outcomes).await {
        Reload::Refused { error, .. } => assert!(error.contains("usable pair"), "{error}"),
        other => panic!("{other:?}"),
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(outcomes.try_recv().is_err(), "a refusal is reported once");
    // Asked (SIGHUP): read again at once.
    files.put(&leaf(&ca, "apelora-3", None));
    ask.notify_one();
    match next(&mut outcomes).await {
        Reload::Reloaded { change, .. } => assert_eq!(change.current.subject, "CN=apelora-3"),
        other => panic!("{other:?}"),
    }
    assert_eq!(web.chain()[0].subject, "CN=apelora-3");
}
