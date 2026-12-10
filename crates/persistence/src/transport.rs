// SPDX-License-Identifier: AGPL-3.0-only
//! How the connection to PostgreSQL is protected, decided from `DATABASE_URL` before connecting
//! (ADR 0019, amendment 2026-12-10).
//!
//! Everything Apelora keeps crosses this connection: designs, people, the audit trail, API token
//! hashes and the database password itself. So:
//!
//! - **On this host** (a Unix socket, `localhost`, `127.0.0.1`, `::1`): any `sslmode`. The
//!   connection never leaves the machine. This is the default install, the lab and development.
//! - **Another host** needs `sslmode=verify-full`: TLS, with the server's certificate chain and
//!   its name checked. A private CA goes in `sslrootcert=/path/to/ca.crt`.
//! - Otherwise the service refuses to start, unless the operator sets
//!   [`ALLOW_PLAINTEXT`]`=1` (then the caller logs a warning at every start).
//!
//! `verify-ca` is refused on another host too. The client always trusts the bundled public roots
//! as well as `sslrootcert`, and `verify-ca` is meant to skip the name check, so any certificate
//! a public CA issued, for any name, would pass. (With sqlx 0.8.6 and rustls 0.23.48 the name is
//! in fact still checked, because sqlx matches an older rustls error; nothing relies on that.)
//!
//! The URL is read the way the connection reads it, so the standard `PGHOST`, `PGSSLMODE` and
//! `PGSSLROOTCERT` variables count too.
//!
//! **Which authorities.** The bundled public roots, plus one PEM file: `sslrootcert` (or
//! `PGSSLROOTCERT`) when it is given, else the organisation's trust bundle, `APELORA_CA_BUNDLE`
//! ([`options`]). The connection's own setting replaces the bundle, as `APELORA_MAAS_CA` does for
//! MAAS (design `certificates-and-names.md` §3.5).

use std::net::IpAddr;
use std::path::PathBuf;
use std::str::FromStr;

use sqlx::postgres::{PgConnectOptions, PgSslMode};

/// The operator's opt-out: a database on another host without a verified certificate.
pub const ALLOW_PLAINTEXT: &str = "APELORA_DATABASE_ALLOW_PLAINTEXT";

/// The organisation's trust bundle (the same setting as `apelora_tls::CA_BUNDLE`; this crate
/// does not depend on that one for a name). The services check the file when they start.
pub const CA_BUNDLE: &str = "APELORA_CA_BUNDLE";

/// The connection options for `url`: as the URL and the `PG…` variables give them, with the
/// trust bundle as the authority file when neither `sslrootcert` nor `PGSSLROOTCERT` names one.
/// Call [`transport`] first. The error never contains the URL.
pub fn options(
    url: &str,
    get: impl Fn(&str) -> Option<String>,
) -> Result<PgConnectOptions, String> {
    let options = PgConnectOptions::from_str(url)
        .map_err(|e| format!("DATABASE_URL is not a PostgreSQL connection URL: {e}"))?;
    if root_cert_given(url, &get) {
        return Ok(options);
    }
    Ok(match get(CA_BUNDLE).filter(|p| !p.trim().is_empty()) {
        Some(bundle) => options.ssl_root_cert(PathBuf::from(bundle)),
        None => options,
    })
}

/// Whether the URL or `PGSSLROOTCERT` names an authority, as a file or inline.
fn root_cert_given(url: &str, get: &impl Fn(&str) -> Option<String>) -> bool {
    root_cert_value(url, get).is_some_and(|v| !v.trim().is_empty())
}

/// How the connection is protected, when it is allowed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Transport {
    /// A Unix socket or a loopback address: the connection stays on this host.
    Local,
    /// Another host over TLS, with the certificate chain and the server's name verified.
    Verified { host: String },
    /// Another host without a verified certificate, allowed by [`ALLOW_PLAINTEXT`]. The caller
    /// logs [`Transport::warning`].
    Unverified { host: String, sslmode: &'static str },
}

impl Transport {
    /// What to log at start, when the operator accepted an unverified connection.
    pub fn warning(&self) -> Option<String> {
        match self {
            Transport::Unverified { host, sslmode } => Some(format!(
                "the connection to PostgreSQL at {host} is not verified (sslmode={sslmode}): \
                 someone on the network could read or change Apelora's state. \
                 {ALLOW_PLAINTEXT} allows it; use sslmode=verify-full instead"
            )),
            _ => None,
        }
    }
}

/// Decides whether the services may connect with `url`, reading the opt-out through `get`.
/// The error says what to change and never contains the URL (it holds a password).
pub fn transport(url: &str, get: impl Fn(&str) -> Option<String>) -> Result<Transport, String> {
    let allow = match get(ALLOW_PLAINTEXT).as_deref().map(str::trim) {
        None | Some("" | "0" | "false" | "no") => false,
        Some("1" | "true" | "yes") => true,
        Some(other) => {
            return Err(format!(
                "{ALLOW_PLAINTEXT} must be 1 (accept an unverified connection to PostgreSQL on another host) or 0; got {other:?}"
            ));
        }
    };
    let options = PgConnectOptions::from_str(url)
        .map_err(|e| format!("DATABASE_URL is not a PostgreSQL connection URL: {e}"))?;
    let mode = options.get_ssl_mode();
    // The CA file is read only when the certificate is verified; a missing one would otherwise
    // fail with a bare "No such file or directory" and no path.
    if matches!(mode, PgSslMode::VerifyFull | PgSslMode::VerifyCa)
        && let Some(path) = root_cert_file(url, &get)
        && let Err(e) = std::fs::File::open(&path)
    {
        return Err(format!(
            "sslrootcert {} cannot be read: {e}. Give the full path of the CA's PEM file, \
             readable by the account the service runs as, outside home directories",
            path.display()
        ));
    }
    if is_local(&options) {
        return Ok(Transport::Local);
    }
    let host = options.get_host().to_owned();
    if matches!(mode, PgSslMode::VerifyFull) {
        return Ok(Transport::Verified { host });
    }
    let sslmode = mode_name(mode);
    if allow {
        return Ok(Transport::Unverified { host, sslmode });
    }
    let why = if matches!(mode, PgSslMode::VerifyCa) {
        "verify-ca does not check the server's name, and the public roots are trusted next to \
         sslrootcert, so any certificate a public CA issued would pass"
            .to_owned()
    } else {
        "the database password and all of Apelora's state would cross the network without a \
         verified certificate"
            .to_owned()
    };
    Err(format!(
        "refusing to connect to PostgreSQL at {host} with sslmode={sslmode}: {why}. \
         Add sslmode=verify-full to DATABASE_URL (and sslrootcert=/path/to/ca.crt for a private CA \
         that {CA_BUNDLE} does not hold), \
         or run PostgreSQL on this host (127.0.0.1 or a Unix socket), \
         or set {ALLOW_PLAINTEXT}=1 to accept it on a network you trust"
    ))
}

/// The CA file the connection reads: the URL's `sslrootcert` (or its other spellings, the last
/// one counting, as the connection reads them), else `PGSSLROOTCERT`. `None` when unset, or when
/// the certificate is given inline as PEM.
fn root_cert_file(url: &str, get: &impl Fn(&str) -> Option<String>) -> Option<PathBuf> {
    let value = root_cert_value(url, get)?;
    let trimmed = value.trim();
    (!trimmed.is_empty() && !trimmed.starts_with("-----BEGIN")).then(|| PathBuf::from(value))
}

/// The authority setting as the connection reads it: the URL's last `sslrootcert` (or another
/// spelling of it), else `PGSSLROOTCERT`.
fn root_cert_value(url: &str, get: &impl Fn(&str) -> Option<String>) -> Option<String> {
    let parsed = url::Url::parse(url).ok()?;
    parsed
        .query_pairs()
        .filter(|(k, _)| matches!(&**k, "sslrootcert" | "ssl-root-cert" | "ssl-ca"))
        .map(|(_, v)| v.into_owned())
        .last()
        .or_else(|| get("PGSSLROOTCERT"))
}

/// A Unix socket, `localhost` or a loopback address.
fn is_local(options: &PgConnectOptions) -> bool {
    let host = options.get_host();
    if options.get_socket().is_some() || host.starts_with('/') {
        return true;
    }
    // The URL keeps the brackets of an IPv6 address (`[::1]`).
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    bare.eq_ignore_ascii_case("localhost")
        || bare.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

fn mode_name(mode: PgSslMode) -> &'static str {
    match mode {
        PgSslMode::Disable => "disable",
        PgSslMode::Allow => "allow",
        PgSslMode::Prefer => "prefer",
        PgSslMode::Require => "require",
        PgSslMode::VerifyCa => "verify-ca",
        PgSslMode::VerifyFull => "verify-full",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(url: &str, allow: Option<&str>) -> Result<Transport, String> {
        transport(url, |k| {
            (k == ALLOW_PLAINTEXT)
                .then(|| allow.map(str::to_owned))
                .flatten()
        })
    }

    /// A file that exists and can be read (its contents matter only when connecting).
    fn readable_file() -> String {
        std::env::current_exe().expect("exe").display().to_string()
    }

    #[test]
    fn plain_connections_on_this_host_are_allowed() {
        for url in [
            "postgres://apelora:pw@127.0.0.1:15432/apelora",
            "postgres://apelora:pw@127.0.0.1/apelora?sslmode=disable",
            "postgres://apelora:pw@localhost/apelora",
            "postgres://apelora:pw@LocalHost/apelora",
            "postgres://apelora:pw@[::1]:5432/apelora",
            "postgres://apelora:pw@127.0.0.2/apelora?sslmode=require",
            "postgres://apelora@%2Fvar%2Frun%2Fpostgresql/apelora",
            "postgres:///apelora?host=/var/run/postgresql",
        ] {
            assert_eq!(check(url, None), Ok(Transport::Local), "{url}");
        }
    }

    #[test]
    fn another_host_without_a_verified_certificate_is_refused() {
        for (url, mode) in [
            ("postgres://apelora:pw@db.internal/apelora", "prefer"),
            (
                "postgres://apelora:pw@10.0.10.20:5432/apelora?sslmode=disable",
                "disable",
            ),
            (
                "postgres://apelora:pw@db.internal/apelora?sslmode=require",
                "require",
            ),
            (
                "postgres://apelora:pw@[fd00::20]/apelora?sslmode=allow",
                "allow",
            ),
        ] {
            let e = check(url, None).expect_err(url);
            assert!(e.contains(&format!("sslmode={mode}")), "{e}");
            assert!(
                e.contains("verify-full") && e.contains(ALLOW_PLAINTEXT),
                "{e}"
            );
            assert!(
                !e.contains("pw@"),
                "the URL's password must not appear: {e}"
            );
        }
    }

    #[test]
    fn verify_ca_on_another_host_is_refused_with_the_reason() {
        let url = format!(
            "postgres://apelora:pw@db.internal/apelora?sslmode=verify-ca&sslrootcert={}",
            readable_file()
        );
        let e = check(&url, None).expect_err("verify-ca");
        assert!(e.contains("does not check the server's name"), "{e}");
    }

    #[test]
    fn verify_full_on_another_host_is_allowed() {
        for url in [
            "postgres://apelora:pw@db.internal:5432/apelora?sslmode=verify-full".to_owned(),
            format!(
                "postgres://apelora:pw@10.0.10.20/apelora?sslmode=verify-full&sslrootcert={}",
                readable_file()
            ),
        ] {
            let t = check(&url, None).expect(&url);
            assert!(matches!(t, Transport::Verified { .. }), "{url}: {t:?}");
            assert_eq!(t.warning(), None);
        }
    }

    #[test]
    fn the_opt_out_allows_another_host_with_a_warning() {
        for yes in ["1", "true", "yes", " 1 "] {
            let t = check(
                "postgres://apelora:pw@db.internal/apelora?sslmode=require",
                Some(yes),
            )
            .expect(yes);
            assert_eq!(
                t,
                Transport::Unverified {
                    host: "db.internal".into(),
                    sslmode: "require"
                }
            );
            let w = t.warning().expect("warning");
            assert!(
                w.contains("db.internal") && w.contains("verify-full"),
                "{w}"
            );
        }
        for no in ["0", "false", "no", ""] {
            assert!(check("postgres://a:pw@db.internal/apelora", Some(no)).is_err());
        }
    }

    #[test]
    fn a_ca_file_that_cannot_be_read_stops_the_start_and_names_the_path() {
        let e = check(
            "postgres://a:pw@db.internal/apelora?sslmode=verify-full&sslrootcert=/nonexistent/db-ca.crt",
            None,
        )
        .expect_err("missing file");
        assert!(
            e.contains("sslrootcert /nonexistent/db-ca.crt cannot be read"),
            "{e}"
        );
        // Also on this host, and through the variable's other spelling.
        let e = check(
            "postgres://a:pw@127.0.0.1/apelora?sslmode=verify-full&ssl-root-cert=%2Fnonexistent%2Fca.crt",
            None,
        )
        .expect_err("missing file on loopback");
        assert!(e.contains("/nonexistent/ca.crt"), "{e}");
        // Not read without verification, so not checked.
        assert_eq!(
            check(
                "postgres://a:pw@127.0.0.1/apelora?sslmode=require&sslrootcert=/nonexistent/ca.crt",
                None
            ),
            Ok(Transport::Local)
        );
        // A readable file passes (any file: its contents are checked when connecting).
        let url = format!(
            "postgres://a:pw@db.internal/apelora?sslmode=verify-full&sslrootcert={}",
            readable_file()
        );
        assert!(matches!(check(&url, None), Ok(Transport::Verified { .. })));
    }

    #[test]
    fn the_trust_bundle_is_the_authority_unless_the_connection_names_its_own() {
        // sqlx has no getter for the authority file; its Debug output shows it.
        let root = |url: &str, bundle: Option<&str>, pg: Option<&str>| {
            let o = options(url, |k| match k {
                CA_BUNDLE => bundle.map(str::to_owned),
                "PGSSLROOTCERT" => pg.map(str::to_owned),
                _ => None,
            })
            .expect(url);
            let debug = format!("{o:?}");
            let start = debug.find("ssl_root_cert: ").expect("field") + "ssl_root_cert: ".len();
            debug[start..]
                .split(", ssl_client_cert")
                .next()
                .expect("ssl_root_cert value")
                .to_owned()
        };
        let url = "postgres://a:pw@db.internal/apelora?sslmode=verify-full";
        let bundle = Some("/etc/apelora/ca-bundle.pem");
        assert_eq!(
            root(url, bundle, None),
            r#"Some(File("/etc/apelora/ca-bundle.pem"))"#
        );
        // The connection's own authority replaces the bundle, in the URL or the variable.
        let own = format!("{url}&sslrootcert=/etc/apelora/db-ca.crt");
        assert!(root(&own, bundle, None).contains("db-ca.crt"));
        assert!(!root(url, bundle, Some("/etc/apelora/db-ca.crt")).contains("ca-bundle"));
        // No bundle, or an empty setting: nothing is added.
        let none = std::env::var("PGSSLROOTCERT").is_err();
        if none {
            assert_eq!(root(url, None, None), "None");
            assert_eq!(root(url, Some(" "), None), "None");
        }
        let e = options("postgres://a:pw@db/x?sslmode=sometimes", |_| None).expect_err("mode");
        assert!(!e.contains("pw"), "{e}");
    }

    #[test]
    fn a_malformed_opt_out_or_url_stops_the_start() {
        let e = check("postgres://a:pw@127.0.0.1/apelora", Some("maybe")).expect_err("value");
        assert!(e.contains(ALLOW_PLAINTEXT) && e.contains("maybe"), "{e}");
        let e = check("postgres://a:pw@db.internal/x?sslmode=sometimes", None).expect_err("mode");
        assert!(e.starts_with("DATABASE_URL is not"), "{e}");
        assert!(!e.contains("pw"), "{e}");
    }
}
