// SPDX-License-Identifier: AGPL-3.0-only
//! The services' PostgreSQL connection over TLS, against a real PostgreSQL 18 with `ssl=on`
//! (ADR 0019, amendment 2026-12-10). Each test makes a throwaway CA and server certificate,
//! starts a temporary `postgres:18-alpine` container with them, and removes it afterwards.
//! Nothing is committed: the keys exist only in memory, the container and a temporary directory.
//!
//! Ignored by default because it needs docker:
//!
//! ```sh
//! cargo test -p apelora-persistence --test postgres_tls -- --ignored
//! ```

use std::net::{IpAddr, Ipv4Addr};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use rcgen::{
    BasicConstraints, CertificateParams, DnType, ExtendedKeyUsagePurpose, IsCa, Issuer, KeyPair,
    KeyUsagePurpose, SanType,
};

const PASSWORD: &str = "tls-test-only";

/// The services' connection with migrations at start on, so an empty database gets its schema.
const MIGRATE: apelora_persistence::schema::OnConnect =
    apelora_persistence::schema::OnConnect::Migrate;

/// A CA: its PEM certificate and what signs leaves with it.
struct Ca {
    pem: String,
    issuer: Issuer<'static, KeyPair>,
}

fn ca(name: &str) -> Ca {
    let key = KeyPair::generate().expect("key");
    let mut params = CertificateParams::new(Vec::<String>::new()).expect("params");
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    params.distinguished_name.push(DnType::CommonName, name);
    params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    let cert = params.self_signed(&key).expect("CA");
    Ca {
        pem: cert.pem(),
        issuer: Issuer::new(params, key),
    }
}

/// A server leaf (CA:FALSE, serverAuth: rustls refuses a CA certificate as a server's) for
/// these names, signed by `ca`. Returns the certificate and key, PEM.
fn leaf(ca: &Ca, names: Vec<SanType>) -> (String, String) {
    let key = KeyPair::generate().expect("key");
    let mut params = CertificateParams::new(Vec::<String>::new()).expect("params");
    params.subject_alt_names = names;
    params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    params.is_ca = IsCa::NoCa;
    let cert = params.signed_by(&key, &ca.issuer).expect("leaf");
    (cert.pem(), key.serialize_pem())
}

/// A temporary directory for the CA files the client reads, removed on drop.
struct Dir(PathBuf);

impl Dir {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("apelora-pg-tls-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        Dir(dir)
    }

    fn write(&self, name: &str, pem: &str) -> PathBuf {
        let path = self.0.join(name);
        std::fs::write(&path, pem).expect("write");
        path
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A PostgreSQL 18 container with `ssl=on` and this certificate, on a loopback port. Removed on
/// drop, also when the test fails.
struct Postgres {
    id: String,
    port: u16,
}

impl Postgres {
    fn start(cert: &str, key: &str) -> Self {
        // The certificate and key go in through the environment and are written inside the
        // container, owned by postgres with mode 0600 as PostgreSQL requires.
        let script = "mkdir -p /tls && printf '%s' \"$TLS_CERT\" > /tls/server.crt \
            && printf '%s' \"$TLS_KEY\" > /tls/server.key \
            && chown -R postgres:postgres /tls && chmod 600 /tls/server.key \
            && exec docker-entrypoint.sh postgres -c ssl=on \
               -c ssl_cert_file=/tls/server.crt -c ssl_key_file=/tls/server.key";
        let out = Command::new("docker")
            .args(["run", "-d", "--rm", "-p", "127.0.0.1::5432"])
            .args(["-e", "POSTGRES_USER=apelora", "-e", "POSTGRES_DB=apelora"])
            .args(["-e", &format!("POSTGRES_PASSWORD={PASSWORD}")])
            .args([
                "-e",
                &format!("TLS_CERT={cert}"),
                "-e",
                &format!("TLS_KEY={key}"),
            ])
            .args(["--entrypoint", "sh", "postgres:18-alpine", "-c", script])
            .output()
            .expect("docker (these tests need docker)");
        assert!(
            out.status.success(),
            "docker run: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let id = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        // Removed on drop from here on, also if reading the port fails.
        let mut pg = Postgres { id, port: 0 };
        let out = Command::new("docker")
            .args(["port", &pg.id, "5432/tcp"])
            .output()
            .expect("docker port");
        let mapped = String::from_utf8_lossy(&out.stdout);
        pg.port = mapped
            .lines()
            .next()
            .and_then(|l| l.rsplit(':').next())
            .and_then(|p| p.trim().parse().ok())
            .expect("mapped port");
        // The image initialises with a server on a Unix socket only, then restarts it on TCP:
        // ready on 127.0.0.1 means the final server.
        let deadline = Instant::now() + Duration::from_secs(90);
        loop {
            let ready = Command::new("docker")
                .args([
                    "exec",
                    &pg.id,
                    "pg_isready",
                    "-h",
                    "127.0.0.1",
                    "-U",
                    "apelora",
                ])
                .output()
                .is_ok_and(|o| o.status.success());
            if ready {
                break pg;
            }
            assert!(Instant::now() < deadline, "PostgreSQL did not become ready");
            std::thread::sleep(Duration::from_millis(500));
        }
    }

    fn url(&self, host: &str, query: &str) -> String {
        format!(
            "postgres://apelora:{PASSWORD}@{host}:{}/apelora?{query}",
            self.port
        )
    }
}

impl Drop for Postgres {
    fn drop(&mut self) {
        let _ = Command::new("docker").args(["rm", "-f", &self.id]).output();
    }
}

fn root_cert(query: &str, path: &Path) -> String {
    format!("{query}&sslrootcert={}", path.display())
}

/// Whether this session's connection is encrypted, from the server's own view.
async fn ssl_in_use(pool: &apelora_persistence::Pool) -> bool {
    sqlx::query_scalar("SELECT ssl FROM pg_stat_ssl WHERE pid = pg_backend_pid()")
        .fetch_one(pool)
        .await
        .expect("pg_stat_ssl")
}

#[tokio::test]
#[ignore = "needs docker: starts a temporary PostgreSQL 18 with TLS"]
async fn verify_full_connects_over_tls_with_a_private_ca() {
    let ca = ca("apelora test database CA");
    let (cert, key) = leaf(
        &ca,
        vec![
            SanType::DnsName("localhost".try_into().expect("name")),
            SanType::IpAddress(IpAddr::V4(Ipv4Addr::LOCALHOST)),
        ],
    );
    let dir = Dir::new();
    let ca_file = dir.write("ca.crt", &ca.pem);
    let pg = Postgres::start(&cert, &key);

    // The services' own path: connect and migrate, with the name checked as a DNS name and as
    // an IP address.
    for host in ["localhost", "127.0.0.1"] {
        let url = pg.url(host, &root_cert("sslmode=verify-full", &ca_file));
        let pool = apelora_persistence::connect(&url, MIGRATE)
            .await
            .unwrap_or_else(|e| panic!("verify-full to {host}: {e}"));
        assert!(
            ssl_in_use(&pool).await,
            "{host}: the session is not encrypted"
        );
        pool.close().await;
    }

    // The trust bundle (APELORA_CA_BUNDLE) is the authority when the URL names none, as the
    // services connect.
    let bundle = ca_file.display().to_string();
    let url = pg.url("localhost", "sslmode=verify-full");
    let options = apelora_persistence::transport::options(&url, |k| {
        (k == apelora_persistence::transport::CA_BUNDLE).then(|| bundle.clone())
    })
    .expect("options");
    let pool = apelora_persistence::connect_with(
        options,
        &apelora_persistence::pool::PoolSettings::DEFAULT,
        MIGRATE,
    )
    .await
    .expect("verify-full with the trust bundle");
    assert!(ssl_in_use(&pool).await);
    pool.close().await;

    // Unchanged on this host: the default (prefer) takes TLS when the server offers it, without
    // verifying, as before; and sslmode=disable stays plain.
    let pool =
        apelora_persistence::connect(&pg.url("127.0.0.1", "application_name=prefer"), MIGRATE)
            .await
            .expect("default sslmode");
    assert!(ssl_in_use(&pool).await);
    pool.close().await;
    let pool = apelora_persistence::connect(&pg.url("127.0.0.1", "sslmode=disable"), MIGRATE)
        .await
        .expect("sslmode=disable");
    assert!(!ssl_in_use(&pool).await);
    pool.close().await;
}

#[tokio::test]
#[ignore = "needs docker: starts a temporary PostgreSQL 18 with TLS"]
async fn a_wrong_ca_or_a_wrong_name_is_refused() {
    let other = ca("another CA");
    let ca = ca("apelora test database CA");
    // A certificate for another name than the one the services connect to.
    let (cert, key) = leaf(
        &ca,
        vec![SanType::DnsName(
            "db.apelora.test".try_into().expect("name"),
        )],
    );
    let dir = Dir::new();
    let right = dir.write("ca.crt", &ca.pem);
    let wrong = dir.write("other-ca.crt", &other.pem);
    let pg = Postgres::start(&cert, &key);

    let started = Instant::now();
    let e = apelora_persistence::connect(
        &pg.url("127.0.0.1", &root_cert("sslmode=verify-full", &wrong)),
        MIGRATE,
    )
    .await
    .expect_err("a CA that did not sign the server's certificate");
    let text = e.to_string();
    assert!(text.contains("UnknownIssuer"), "{text}");
    assert!(
        e.is_unavailable(),
        "a TLS failure counts as the database being unreachable"
    );

    let e = apelora_persistence::connect(
        &pg.url("127.0.0.1", &root_cert("sslmode=verify-full", &right)),
        MIGRATE,
    )
    .await
    .expect_err("a certificate that does not name 127.0.0.1");
    let text = e.to_string();
    assert!(text.contains("not valid for name \"127.0.0.1\""), "{text}");

    // With no sslrootcert, only the public roots: a private CA is not trusted.
    let e = apelora_persistence::connect(&pg.url("127.0.0.1", "sslmode=verify-full"), MIGRATE)
        .await
        .expect_err("no sslrootcert");
    assert!(e.to_string().contains("UnknownIssuer"), "{e}");

    // The connection's own authority replaces the trust bundle: a wrong sslrootcert is not saved
    // by the right authority in the bundle.
    let bundle = right.display().to_string();
    let url = pg.url("127.0.0.1", &root_cert("sslmode=verify-full", &wrong));
    let options = apelora_persistence::transport::options(&url, |k| {
        (k == apelora_persistence::transport::CA_BUNDLE).then(|| bundle.clone())
    })
    .expect("options");
    let e = apelora_persistence::connect_with(
        options,
        &apelora_persistence::pool::PoolSettings::DEFAULT,
        MIGRATE,
    )
    .await
    .expect_err("sslrootcert replaces the bundle");
    assert!(e.to_string().contains("UnknownIssuer"), "{e}");

    // The failures come at once, not after the pool's timeout. (verify-ca is not tried: the
    // services refuse it for another host, and whether this sqlx checks the name under it
    // depends on the rustls error it matches; see LESSONS-LEARNED, 2026-12-10.)
    assert!(
        started.elapsed() < Duration::from_secs(20),
        "{:?}",
        started.elapsed()
    );
}
