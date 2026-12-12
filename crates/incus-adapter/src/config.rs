// SPDX-License-Identifier: AGPL-3.0-only
//! Chooses the Incus provider from environment variables (shared by the control plane and
//! the deployment worker).

use crate::{IncusClient, IncusConfig, MockIncus, Provider, ServerTrust};

/// One or more member addresses, separated by commas, tried in order (ADR 0029).
pub const URL: &str = "APELORA_INCUS_URL";
/// `on` (default): also try the members' addresses from Incus's member list; `off`: only `URL`.
pub const MEMBER_DISCOVERY: &str = "APELORA_INCUS_MEMBER_DISCOVERY";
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
/// Development only, with the mock provider: the mock servers' architectures, in order
/// (`x86_64,x86_64,aarch64`), to show a cluster that mixes them.
pub const MOCK_ARCHITECTURES: &str = "APELORA_MOCK_ARCHITECTURES";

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
        return match get(MOCK_ARCHITECTURES).filter(|v| !v.trim().is_empty()) {
            None => Ok(Provider::Mock(MockIncus::default())),
            Some(v) => {
                let list: Vec<&str> = v.split(',').map(str::trim).collect();
                MockIncus::with_architectures(&list)
                    .map(Provider::Mock)
                    .map_err(|e| format!("{MOCK_ARCHITECTURES}: {e}"))
            }
        };
    };
    connect(&get, url, CLIENT_CERT, CLIENT_KEY, "deploy")
}

/// Whether the members' addresses are learnt from the cluster (`APELORA_INCUS_MEMBER_DISCOVERY`).
fn member_discovery(get: &impl Fn(&str) -> Option<String>) -> Result<bool, String> {
    match get(MEMBER_DISCOVERY).as_deref().map(str::trim) {
        None | Some("") | Some("on") => Ok(true),
        Some("off") => Ok(false),
        Some(v) => Err(format!("{MEMBER_DISCOVERY}: expected on or off, got {v:?}")),
    }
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
            connect(&get, url, ADMIN_CLIENT_CERT, ADMIN_CLIENT_KEY, "admin").map(Some)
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
    let learn = member_discovery(&get)?;
    IncusClient::mtls(&cfg)
        .map(|c| {
            Provider::Incus(
                c.with_member_discovery(learn)
                    .with_connection_name(&format!("sector-{name}")),
            )
        })
        .map_err(|e| e.to_string())
}

/// `cert_file_var` and `key_file_var` are the names of the variables that hold the identity's
/// file paths. Errors name the variable and the path, never what the files contain.
fn connect(
    get: &impl Fn(&str) -> Option<String>,
    url: String,
    cert_file_var: &str,
    key_file_var: &str,
    connection: &str,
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
    let learn = member_discovery(get)?;
    IncusClient::mtls(&cfg)
        .map(|c| {
            Provider::Incus(
                c.with_member_discovery(learn)
                    .with_connection_name(connection),
            )
        })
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
mod tests;
