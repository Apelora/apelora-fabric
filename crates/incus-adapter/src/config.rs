// SPDX-License-Identifier: AGPL-3.0-only
//! Chooses the Incus provider from environment variables (shared by the control plane and
//! the deployment worker).

use crate::{IncusClient, IncusConfig, MockIncus, Provider, ServerTrust};

pub const URL: &str = "APELORA_INCUS_URL";
/// `upstream=mirror` pairs (ADR 0010); see `apelora_domain::images`.
pub const IMAGE_MIRRORS: &str = "APELORA_IMAGE_MIRRORS";
/// `mirrors-only` refuses every image server that is not a configured mirror; `any` (default).
pub const IMAGE_SERVERS: &str = "APELORA_IMAGE_SERVERS";
pub const CLIENT_CERT: &str = "APELORA_INCUS_CLIENT_CERT";
pub const CLIENT_KEY: &str = "APELORA_INCUS_CLIENT_KEY";
pub const SERVER_CERT: &str = "APELORA_INCUS_SERVER_CERT";
/// Optional: name to verify the server certificate against (default: URL host, else "unspecified").
pub const TLS_SERVER_NAME: &str = "APELORA_INCUS_TLS_SERVER_NAME";
/// `pin` (default: trust exactly `APELORA_INCUS_SERVER_CERT`) or `ca` (trust a certificate that
/// chains to `APELORA_CA_BUNDLE` and names the expected host).
pub const TRUST: &str = "APELORA_INCUS_TRUST";
/// Optional, control plane only: an unrestricted identity for cluster administration.
pub const ADMIN_CLIENT_CERT: &str = "APELORA_INCUS_ADMIN_CLIENT_CERT";
pub const ADMIN_CLIENT_KEY: &str = "APELORA_INCUS_ADMIN_CLIENT_KEY";

/// No `APELORA_INCUS_URL`: labelled mock data. URL set: all three certificate paths are
/// required and must be readable, otherwise startup fails with a clear message.
/// Image mirrors from the environment (empty when none are set).
pub fn image_mirrors_from_env(
    get: impl Fn(&str) -> Option<String>,
) -> Result<apelora_domain::images::ImageMirrors, String> {
    let mirrors_only = match get(IMAGE_SERVERS).as_deref().map(str::trim) {
        None | Some("") | Some("any") => false,
        Some("mirrors-only") => true,
        Some(v) => {
            return Err(format!(
                "{IMAGE_SERVERS}: expected any or mirrors-only, got {v:?}"
            ));
        }
    };
    apelora_domain::images::ImageMirrors::parse(
        &get(IMAGE_MIRRORS).unwrap_or_default(),
        mirrors_only,
    )
    .map_err(|e| format!("{IMAGE_MIRRORS}: {e}"))
}

pub fn provider_from_env(get: impl Fn(&str) -> Option<String>) -> Result<Provider, String> {
    let Some(url) = get(URL).filter(|u| !u.trim().is_empty()) else {
        return Ok(Provider::Mock(MockIncus::default()));
    };
    connect(&get, url, CLIENT_CERT, CLIENT_KEY)
}

/// The identity for cluster administration (join tokens), which Incus allows only to an
/// unrestricted client certificate. It is kept apart from the project-restricted identity used
/// for deployments and loaded only by the control plane, never by the deployment worker.
/// `Ok(None)`: not configured, so cluster administration is unavailable. With the mock
/// provider the mock itself is used.
pub fn admin_provider_from_env(
    get: impl Fn(&str) -> Option<String>,
    deploy: &Provider,
) -> Result<Option<Provider>, String> {
    if matches!(deploy, Provider::Mock(_)) {
        return Ok(Some(deploy.clone()));
    }
    let set = |k: &str| get(k).is_some_and(|v| !v.trim().is_empty());
    match (set(ADMIN_CLIENT_CERT), set(ADMIN_CLIENT_KEY)) {
        (false, false) => Ok(None),
        (true, true) => {
            let url = get(URL).unwrap_or_default();
            connect(&get, url, ADMIN_CLIENT_CERT, ADMIN_CLIENT_KEY).map(Some)
        }
        _ => Err(format!(
            "{ADMIN_CLIENT_CERT} and {ADMIN_CLIENT_KEY} must be set together"
        )),
    }
}

/// A registered sector's Incus API (ADR 0008), with the identity whose files the
/// `APELORA_SECTOR_<credentials>_*` variables name (and the optional `_TLS_SERVER_NAME`). With the
/// mock provider every sector is a mock cluster of its own, kept by the home mock
/// ([`MockIncus::sector`]), so a development control plane and its embedded worker see what was
/// deployed there (ADR 0018).
pub fn sector_provider(
    get: impl Fn(&str) -> Option<String>,
    name: &str,
    url: &str,
    credentials: &str,
    deploy: &Provider,
) -> Result<Provider, String> {
    if let Provider::Mock(home) = deploy {
        return Ok(Provider::Mock(home.sector(name)));
    }
    // The names of the variables that hold the three file paths (not the files' contents).
    let [cert_file_var, key_file_var, server_file_var] =
        apelora_domain::sites::credential_vars(credentials);
    // The errors reach the sector list and job messages, which people without access to this
    // computer's files read: they name the setting, and the path and the reason go to the log.
    let read = |k: &str| -> Result<Vec<u8>, String> {
        let path = get(k)
            .filter(|p| !p.trim().is_empty())
            .ok_or_else(|| format!("{k} is not set on the control plane"))?;
        std::fs::read(&path).map_err(|e| {
            tracing::warn!(sector = name, setting = k, path = %path, error = %e, "cannot read a sector identity file");
            format!("{k}: the file it names cannot be read (the control plane's log says why)")
        })
    };
    let (client_cert_pem, client_key_pem) = (read(&cert_file_var)?, read(&key_file_var)?);
    let trust = trust_from_env(
        &get,
        &apelora_domain::sites::trust_var(credentials),
        &server_file_var,
    )?;
    let cfg = IncusConfig {
        url: url.to_owned(),
        client_cert_pem,
        client_key_pem,
        server_cert_pem: match trust {
            ServerTrust::Pinned => read(&server_file_var)?,
            ServerTrust::Ca(_) => Vec::new(),
        },
        tls_server_name: get(&apelora_domain::sites::tls_name_var(credentials))
            .filter(|n| !n.trim().is_empty()),
        trust,
    };
    IncusClient::mtls(&cfg)
        .map(Provider::Incus)
        .map_err(|e| e.to_string())
}

/// `cert_file_var` and `key_file_var` are the names of the variables that hold the identity's
/// file paths. Errors name the variable and the path, never what the files contain.
fn connect(
    get: &impl Fn(&str) -> Option<String>,
    url: String,
    cert_file_var: &str,
    key_file_var: &str,
) -> Result<Provider, String> {
    let read = |k: &str| -> Result<Vec<u8>, String> {
        let path = get(k)
            .filter(|p| !p.trim().is_empty())
            .ok_or_else(|| format!("{URL} is set, so {k} is required"))?;
        std::fs::read(&path).map_err(|e| format!("{k}: cannot read {path}: {e}"))
    };
    let (client_cert_pem, client_key_pem) = (read(cert_file_var)?, read(key_file_var)?);
    let trust = trust_from_env(get, TRUST, SERVER_CERT)?;
    let cfg = IncusConfig {
        url,
        client_cert_pem,
        client_key_pem,
        server_cert_pem: match trust {
            ServerTrust::Pinned => read(SERVER_CERT)?,
            ServerTrust::Ca(_) => Vec::new(),
        },
        tls_server_name: get(TLS_SERVER_NAME).filter(|n| !n.trim().is_empty()),
        trust,
    };
    IncusClient::mtls(&cfg)
        .map(Provider::Incus)
        .map_err(|e| e.to_string())
}

/// How the server certificate is trusted, from `var` (`APELORA_INCUS_TRUST` or a sector's
/// `_TRUST`): `pin` (default) needs the pinned file in `pinned_var`; `ca` needs the trust bundle
/// and refuses a pinned file as well, so that nobody believes a pin is still in force.
fn trust_from_env(
    get: &impl Fn(&str) -> Option<String>,
    var: &str,
    pinned_var: &str,
) -> Result<ServerTrust, String> {
    match get(var).as_deref().map(str::trim) {
        None | Some("") | Some("pin") => Ok(ServerTrust::Pinned),
        Some("ca") => {
            if get(pinned_var).is_some_and(|p| !p.trim().is_empty()) {
                return Err(format!(
                    "{var}=ca trusts the authorities in {}, but {pinned_var} pins one certificate; unset {pinned_var}, or set {var}=pin",
                    apelora_tls::CA_BUNDLE
                ));
            }
            let bundle = apelora_tls::Bundle::from_env(|k| get(k))?;
            if bundle.is_empty() {
                return Err(format!(
                    "{var}=ca needs {}: the PEM file of the authorities that issue the Incus certificates",
                    apelora_tls::CA_BUNDLE
                ));
            }
            Ok(ServerTrust::Ca(bundle))
        }
        Some(v) => Err(format!("{var}: expected pin or ca, got {v:?}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use apelora_domain::ProviderMode;

    #[test]
    fn no_url_means_mock() {
        assert_eq!(
            provider_from_env(|_| None).expect("provider").mode(),
            ProviderMode::Mock
        );
    }

    #[test]
    fn admin_identity_is_optional_but_complete() {
        let mock = Provider::Mock(MockIncus::default());
        assert!(matches!(
            admin_provider_from_env(|_| None, &mock),
            Ok(Some(Provider::Mock(_)))
        ));
        let real = Provider::Incus(crate::IncusClient::plain_for_tests("http://127.0.0.1:1"));
        assert!(matches!(admin_provider_from_env(|_| None, &real), Ok(None)));
        let half = admin_provider_from_env(
            |k| (k == ADMIN_CLIENT_CERT).then(|| "/x/admin.crt".to_owned()),
            &real,
        )
        .expect_err("cert without key");
        assert!(half.contains("must be set together"), "{half}");
    }

    #[test]
    fn url_without_certificates_refuses_to_start() {
        let err =
            provider_from_env(|k| (k == URL).then(|| "https://incus.invalid:8443".to_owned()))
                .expect_err("must fail");
        assert!(err.contains(CLIENT_CERT), "{err}");
    }

    #[test]
    fn pinning_is_the_default_and_ca_mode_needs_the_bundle_and_no_pin() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |k: &str| {
                pairs
                    .iter()
                    .find(|(n, _)| *n == k)
                    .map(|(_, v)| (*v).to_owned())
            }
        };
        assert!(matches!(
            trust_from_env(&env(&[]), TRUST, SERVER_CERT),
            Ok(ServerTrust::Pinned)
        ));
        assert!(matches!(
            trust_from_env(&env(&[(TRUST, " pin ")]), TRUST, SERVER_CERT),
            Ok(ServerTrust::Pinned)
        ));
        let err =
            trust_from_env(&env(&[(TRUST, "chain")]), TRUST, SERVER_CERT).expect_err("refused");
        assert_eq!(
            err,
            "APELORA_INCUS_TRUST: expected pin or ca, got \"chain\""
        );
        let err = trust_from_env(&env(&[(TRUST, "ca")]), TRUST, SERVER_CERT).expect_err("refused");
        assert!(err.contains("needs APELORA_CA_BUNDLE"), "{err}");
        let err = trust_from_env(
            &env(&[(TRUST, "ca"), (SERVER_CERT, "/etc/apelora/cluster.crt")]),
            TRUST,
            SERVER_CERT,
        )
        .expect_err("refused");
        assert!(err.contains("unset APELORA_INCUS_SERVER_CERT"), "{err}");
        let err = trust_from_env(
            &env(&[(TRUST, "ca"), ("APELORA_CA_BUNDLE", "/nonexistent/ca.pem")]),
            TRUST,
            SERVER_CERT,
        )
        .expect_err("refused");
        assert!(err.contains("cannot read /nonexistent/ca.pem"), "{err}");
        // A sector has its own variable, read the same way.
        let var = apelora_domain::sites::trust_var("SITE_B");
        assert_eq!(var, "APELORA_SECTOR_SITE_B_TRUST");
    }

    #[test]
    fn in_ca_mode_the_pinned_file_is_not_required() {
        let dir = std::env::temp_dir().join(format!("apelora-ca-mode-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let key = rcgen::KeyPair::generate().expect("key");
        let mut p = rcgen::CertificateParams::new(Vec::<String>::new()).expect("params");
        p.extended_key_usages = vec![rcgen::ExtendedKeyUsagePurpose::ClientAuth];
        let client = p.self_signed(&key).expect("client");
        let mut ca = rcgen::CertificateParams::new(Vec::<String>::new()).expect("params");
        ca.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        let ca = ca.self_signed(&key).expect("ca");
        for (f, text) in [
            ("client.crt", client.pem()),
            ("client.key", key.serialize_pem()),
            ("ca.pem", ca.pem()),
        ] {
            std::fs::write(dir.join(f), text).expect("write");
        }
        let at = |f: &str| Some(dir.join(f).display().to_string());
        let env = |bundle: bool| {
            move |k: &str| match k {
                URL => Some("https://incus.invalid:8443".into()),
                TRUST => Some("ca".into()),
                CLIENT_CERT => at("client.crt"),
                CLIENT_KEY => at("client.key"),
                apelora_tls::CA_BUNDLE if bundle => at("ca.pem"),
                _ => None,
            }
        };
        // Without the bundle the message names the bundle, never the pinned file.
        let Err(err) = provider_from_env(env(false)) else {
            panic!("CA mode without a bundle must fail")
        };
        assert!(err.contains("needs APELORA_CA_BUNDLE"), "{err}");
        assert!(
            !err.contains(&format!("{SERVER_CERT} is required")),
            "{err}"
        );
        let p = provider_from_env(env(true)).expect("CA mode without a pinned file");
        let certs = p.certificates().expect("certificates");
        assert_eq!(certs.trust, "ca");
        assert!(certs.server.is_none(), "nothing presented yet");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unreadable_certificate_paths_are_reported() {
        let err = provider_from_env(|k| {
            Some(if k == URL {
                "https://incus.invalid:8443".to_owned()
            } else {
                "/nonexistent/apelora.pem".to_owned()
            })
        })
        .expect_err("must fail");
        assert!(
            err.contains("cannot read /nonexistent/apelora.pem"),
            "{err}"
        );
    }

    #[test]
    fn a_sector_needs_its_own_identity_files_unless_everything_is_mocked() {
        let mock = Provider::Mock(MockIncus::default());
        assert!(matches!(
            sector_provider(|_| None, "b", "https://b.example:8443", "SITE_B", &mock),
            Ok(Provider::Mock(_))
        ));
        let real = Provider::Incus(crate::IncusClient::plain_for_tests("http://127.0.0.1:1"));
        let err = sector_provider(|_| None, "b", "https://b.example:8443", "SITE_B", &real)
            .expect_err("no files");
        assert!(
            err.contains("APELORA_SECTOR_SITE_B_CLIENT_CERT is not set"),
            "{err}"
        );
        let err = sector_provider(
            |k| {
                k.starts_with("APELORA_SECTOR_SITE_B_")
                    .then(|| "/nonexistent/x.pem".to_owned())
            },
            "b",
            "https://b.example:8443",
            "SITE_B",
            &real,
        )
        .expect_err("unreadable");
        // The setting, not the path: sector errors reach the sector list and job messages.
        assert!(
            err.contains("APELORA_SECTOR_SITE_B_CLIENT_CERT: the file it names cannot be read")
                && !err.contains("/nonexistent"),
            "{err}"
        );
    }

    #[tokio::test]
    async fn each_mocked_sector_is_one_cluster_of_its_own_shared_by_every_clone() {
        let home = MockIncus::default();
        let b = |m: &MockIncus| {
            sector_provider(
                |_| None,
                "b",
                "https://b.invalid:8443",
                "B",
                &Provider::Mock(m.clone()),
            )
            .expect("mock sector")
        };
        let first = b(&home);
        assert!(first.instances().await.expect("list").is_empty());
        let names: Vec<String> = first
            .cluster_members()
            .await
            .expect("members")
            .into_iter()
            .map(|m| m.name)
            .collect();
        assert_eq!(names, ["b-member-01", "b-member-02", "b-member-03"]);
        let seeded = home.instances.lock().expect("lock")[0].clone();
        let Provider::Mock(m) = &first else {
            panic!("a mock sector")
        };
        m.instances.lock().expect("lock").push(seeded);
        // A clone of the home mock (another component of the same process) sees the same sector.
        assert_eq!(b(&home.clone()).instances().await.expect("list").len(), 1);
        let other = sector_provider(
            |_| None,
            "c",
            "https://c.invalid:8443",
            "C",
            &Provider::Mock(home.clone()),
        )
        .expect("mock sector");
        assert!(other.instances().await.expect("list").is_empty());
        assert_eq!(
            Provider::Mock(home).instances().await.expect("home").len(),
            4
        );
    }
}
