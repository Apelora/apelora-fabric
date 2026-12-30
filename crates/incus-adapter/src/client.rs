// SPDX-License-Identifier: AGPL-3.0-only
//! Incus REST client over mutual TLS.
mod programs;

use std::sync::Arc;
use std::time::Duration;

use apelora_domain::{
    APPLICATION_KEY, ClusterMember, ImageProtocol, Instance, InstanceAction, InstanceKind,
    InstanceSpec, MANAGED_KEY, MODULE_KEY, Network, Owner, Project, REPLICA_KEY, ServerInfo,
    StoragePool,
};
use reqwest::Method;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::wire::{self, Envelope, Operation, OperationList};
use crate::{AdapterError, InstanceState, SnapshotInfo, VolumeState};
use apelora_domain::inspect::{
    InstanceView, InstanceViewAddress, InstanceViewDisk, InstanceViewImage, InstanceViewLimits,
    InstanceViewSnapshot, InstanceViewUsage, LogTail,
};
use apelora_domain::network::{AclRule, LoadBalancer};
use apelora_domain::storage::{VOLUME_KEY, VolumeMount};
use apelora_domain::{JoinToken, PendingJoin};
use base64::Engine as _;

/// What a write through the files API makes: a `file` or a `directory`, whose, and its mode.
fn file_headers(kind: &str, uid: u32, gid: u32, mode: u32) -> [(&'static str, String); 5] {
    [
        ("X-Incus-uid", uid.to_string()),
        ("X-Incus-gid", gid.to_string()),
        ("X-Incus-mode", format!("{mode:04o}")),
        ("X-Incus-type", kind.to_owned()),
        ("X-Incus-write", "overwrite".to_owned()),
    ]
}

/// `path` and `project` for the instance file API. Slashes in the path are escaped.
fn file_query(path: &str, project: &str) -> String {
    fn enc(value: &str) -> String {
        let mut out = String::new();
        for b in value.bytes() {
            match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                    out.push(b as char);
                }
                _ => out.push_str(&format!("%{b:02X}")),
            }
        }
        out
    }
    format!("path={}&project={}", enc(path), enc(project))
}

/// The longest an archive download or upload may take in all (a volume archive can be large).
const ARCHIVE_TRANSFER_LIMIT: Duration = Duration::from_secs(24 * 3600);

/// The guest unit for the service-name resolver. It re-reads its records on every query.
const DNS_UNIT: &str = "\
[Unit]
Description=Apelora service names
After=network-online.target

[Service]
ExecStart=/usr/local/bin/apelora-dns
Restart=on-failure
RestartSec=1

[Install]
WantedBy=multi-user.target
";

/// Debian's stub listener owns `127.0.0.53:53`. The kernel then refuses `0.0.0.0:53`,
/// so the resolver cannot start until that listener is off. The container's own lookups
/// still go through the stub address, which this process answers once it has the port.
const RESOLVED_DROPIN: &str = "\
[Resolve]
DNSStubListener=no
";

/// Connection settings. Certificates are PEM bytes loaded by the caller from outside the
/// repository. No public CA roots are ever trusted for Incus: either one server certificate is
/// pinned, or (CA mode) the server's certificate must chain to the trust bundle.
#[derive(Clone)]
pub struct IncusConfig {
    pub url: String,
    pub client_cert_pem: Vec<u8>,
    pub client_key_pem: Vec<u8>,
    /// The pinned server certificate ([`ServerTrust::Pinned`]); empty in CA mode.
    pub server_cert_pem: Vec<u8>,
    /// Name to verify the server certificate against when it differs from the URL host.
    /// `None` = automatic: pinned, the URL host if the certificate covers it, else `unspecified`;
    /// in CA mode, the URL host.
    pub tls_server_name: Option<String>,
    pub trust: ServerTrust,
}

/// How Apelora decides that it is talking to the right Incus server (`APELORA_INCUS_TRUST`).
#[derive(Clone, Debug, Default)]
pub enum ServerTrust {
    /// Exactly the certificate in `server_cert_pem` (`pin`, the default).
    #[default]
    Pinned,
    /// Any certificate that chains to these authorities and names the expected host (`ca`).
    /// Certificates the authority renews need no change in Apelora.
    Ca(apelora_tls::Bundle),
}

impl ServerTrust {
    /// `pin` or `ca`, as the setting spells it.
    pub fn as_str(&self) -> &'static str {
        match self {
            ServerTrust::Pinned => "pin",
            ServerTrust::Ca(_) => "ca",
        }
    }
}

impl std::fmt::Debug for IncusConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never print key material.
        f.debug_struct("IncusConfig")
            .field("url", &self.url)
            .finish_non_exhaustive()
    }
}

/// The TLS name to verify the pinned server certificate against, or `None` when the URL host
/// itself is covered by the certificate.
fn tls_name(
    server_pem: &[u8],
    host: &str,
    explicit: Option<&str>,
) -> Result<Option<String>, AdapterError> {
    use rustls_pki_types::pem::PemObject;
    use rustls_pki_types::{CertificateDer, ServerName};
    let der = CertificateDer::from_pem_slice(server_pem)
        .map_err(|e| AdapterError::InvalidConfig(format!("server certificate: {e}")))?;
    let cert = webpki::EndEntityCert::try_from(&der)
        .map_err(|e| AdapterError::InvalidConfig(format!("server certificate: {e}")))?;
    let covers = |name: &str| {
        ServerName::try_from(name.to_owned())
            .is_ok_and(|n| cert.verify_is_valid_for_subject_name(&n).is_ok())
    };
    if let Some(name) = explicit.filter(|n| !n.is_empty()) {
        return if covers(name) {
            Ok((name != host).then(|| name.to_owned()))
        } else {
            Err(AdapterError::InvalidConfig(format!(
                "the server certificate is not valid for {name}"
            )))
        };
    }
    if covers(host) {
        Ok(None)
    } else if covers("unspecified") {
        Ok(Some("unspecified".to_owned()))
    } else {
        Err(AdapterError::InvalidConfig(format!(
            "the server certificate is valid neither for {host} nor for \"unspecified\"; set the TLS server name explicitly"
        )))
    }
}

/// The pinned server certificate as the only root (for websockets, like the HTTP client).
fn pinned_roots(server_pem: &[u8]) -> Result<rustls::RootCertStore, AdapterError> {
    use rustls_pki_types::CertificateDer;
    use rustls_pki_types::pem::PemObject;
    let invalid =
        |e: &dyn std::fmt::Display| AdapterError::InvalidConfig(format!("server certificate: {e}"));
    let mut roots = rustls::RootCertStore::empty();
    roots
        .add(CertificateDer::from_pem_slice(server_pem).map_err(|e| invalid(&e))?)
        .map_err(|e| invalid(&e))?;
    Ok(roots)
}

/// TLS libraries reject some client certificates only when the client is built, with an
/// error that blames the peer. Name the actual problem instead (e.g. an X.509 v1 certificate,
/// which some `openssl req -x509` versions produce without extensions).
fn check_client_certificate(pem: &[u8]) -> Result<(), AdapterError> {
    use rustls_pki_types::CertificateDer;
    use rustls_pki_types::pem::PemObject;
    let der = CertificateDer::from_pem_slice(pem)
        .map_err(|e| AdapterError::InvalidConfig(format!("client certificate: {e}")))?;
    webpki::EndEntityCert::try_from(&der)
        .map(|_| ())
        .map_err(|e| {
            AdapterError::InvalidConfig(match e {
                webpki::Error::UnsupportedCertVersion => {
                    "client certificate: X.509 v3 is required (this one is an older version)".into()
                }
                e => format!("client certificate: {e}"),
            })
        })
}

/// Created by Apelora for exactly this application (marker and label both match).
/// Health checks on every service: a backend that stops answering on its port is taken out
/// within about ten seconds (two failed checks [`HEALTH_CHECK_INTERVAL_SECS`] apart) and put
/// back once it answers again.
fn load_balancer_body(lb: &LoadBalancer, application: &str) -> Value {
    let backends: Vec<String> = lb.backends.iter().map(|b| b.name.clone()).collect();
    json!({
        "description": format!("Apelora service {}", lb.module),
        "config": {
            MANAGED_KEY: "true",
            APPLICATION_KEY: application,
            MODULE_KEY: lb.module,
            "healthcheck": "true",
            "healthcheck.interval": HEALTH_CHECK_INTERVAL_SECS.to_string(),
            "healthcheck.failure_count": "2",
            "healthcheck.success_count": "2",
        },
        "backends": lb.backends.iter().map(|b| json!({
            "name": b.name,
            "description": b.description,
            "target_address": b.address.to_string(),
            "target_port": "",
        })).collect::<Vec<_>>(),
        "ports": lb.ports.iter().map(|(transport, port)| json!({
            "description": "",
            "protocol": transport,
            "listen_port": port.to_string(),
            "target_backend": backends,
        })).collect::<Vec<_>>(),
    })
}

/// The `config` object of a resource-limit change: only the resizable keys, with plain values.
pub(crate) fn limits_body(
    changes: &std::collections::BTreeMap<String, Option<String>>,
) -> Result<serde_json::Map<String, Value>, AdapterError> {
    if changes.is_empty() {
        return Err(AdapterError::InvalidConfig("no limits to change".into()));
    }
    let mut out = serde_json::Map::new();
    for (key, value) in changes {
        if !apelora_domain::plan::RESIZABLE_KEYS.contains(&key.as_str()) {
            return Err(AdapterError::InvalidConfig(format!(
                "{key} is not a limit Apelora changes"
            )));
        }
        let v = value.as_deref().unwrap_or("");
        let plain = v.len() <= 32
            && v.bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'%' | b'/' | b'.' | b'-'));
        if !plain {
            return Err(AdapterError::InvalidConfig(format!(
                "{key}: {v:?} is not a plain limit value"
            )));
        }
        out.insert(key.clone(), json!(v));
    }
    Ok(out)
}

/// The `config` object of a settings change, after checking every key and value.
pub(crate) fn settings_body(
    changes: &std::collections::BTreeMap<String, Option<String>>,
) -> Result<serde_json::Map<String, Value>, AdapterError> {
    if changes.is_empty() {
        return Err(AdapterError::InvalidConfig("no settings to change".into()));
    }
    let mut out = serde_json::Map::new();
    for (key, value) in changes {
        apelora_domain::clustering::check_setting(key, value.as_deref().unwrap_or(""))
            .map_err(AdapterError::InvalidConfig)?;
        out.insert(key.clone(), json!(value.as_deref().unwrap_or("")));
    }
    Ok(out)
}

fn owned_by_config(config: &std::collections::BTreeMap<String, String>, application: &str) -> bool {
    config.get(MANAGED_KEY).is_some_and(|v| v == "true")
        && config
            .get(APPLICATION_KEY)
            .is_some_and(|v| v == application)
}

/// The application an object was created for, when it carries Apelora's marker.
fn owner_of(config: &std::collections::BTreeMap<String, String>) -> Option<String> {
    config
        .get(MANAGED_KEY)
        .is_some_and(|v| v == "true")
        .then(|| config.get(APPLICATION_KEY).cloned())
        .flatten()
}

fn owned_by(o: &wire::Owned, application: &str) -> bool {
    owned_by_config(&o.config, application)
}

fn already_exists(e: &AdapterError) -> bool {
    let AdapterError::Api { message, .. } = e else {
        return false;
    };
    let message = message.to_ascii_lowercase();
    // The second wording is a network's, when another request finished creating it meanwhile.
    message.contains("already exists") || message.contains("is already created")
}

fn volume_path(project: &str, pool: &str, member: Option<&str>, name: &str) -> String {
    let mut path = format!("/1.0/storage-pools/{pool}/volumes/custom/{name}?project={project}");
    if let Some(m) = member {
        path.push_str(&format!("&target={m}"));
    }
    path
}

/// A volume size as Incus stores it (`256MiB`, `1GiB`, `1TiB`) in MiB; `None` for other units.
pub(crate) fn parse_mib(size: &str) -> Option<u32> {
    let (n, unit) = size.split_at(size.find(|c: char| !c.is_ascii_digit())?);
    let n: u64 = n.parse().ok()?;
    let mib = match unit {
        "MiB" => n,
        "GiB" => n * 1024,
        "TiB" => n * 1024 * 1024,
        _ => return None,
    };
    u32::try_from(mib).ok()
}

/// The most a raw download (a log) may be before it is refused: 64 MiB.
pub const RAW_LIMIT: u64 = 64 << 20;

/// How often OVN checks each load balancer backend Apelora creates (`healthcheck.interval`).
/// A newly added backend reports `unknown` until the first check, about one interval later
/// (REAL INCUS TESTED, Incus 7.7: 5.2 to 6.4 s).
pub const HEALTH_CHECK_INTERVAL_SECS: u64 = 5;

/// Incus reports "never" as the zero time (`0001-01-01T00:00:00Z`): that is no value.
fn timestamp(s: String) -> Option<String> {
    (!s.is_empty() && !s.starts_with("0001-01-01")).then_some(s)
}

/// The detail page's view of an instance from Incus's three answers.
pub(crate) fn instance_view_from(
    full: wire::InstanceFull,
    state: Option<wire::InstanceStateFull>,
    snapshots: Vec<wire::InstanceSnapshot>,
) -> InstanceView {
    let config = &full.config;
    let expanded = &full.expanded_config;
    let get = |k: &str| expanded.get(k).or_else(|| config.get(k)).cloned();
    let root = full.expanded_devices.values().find(|d| {
        d.get("type").is_some_and(|t| t == "disk") && d.get("path").is_some_and(|p| p == "/")
    });
    let disks = full
        .expanded_devices
        .iter()
        .filter(|(_, d)| d.get("type").is_some_and(|t| t == "disk"))
        .map(|(device, d)| InstanceViewDisk {
            device: device.clone(),
            path: d.get("path").cloned(),
            pool: d.get("pool").cloned(),
            volume: d.get("source").filter(|_| d.contains_key("pool")).cloned(),
            size: d.get("size").cloned(),
        })
        .collect();
    let running = state.as_ref().is_some_and(|s| s.status == "Running");
    let usage = state
        .as_ref()
        .filter(|_| running)
        .map(|s| InstanceViewUsage {
            cpu_ns: s.cpu.as_ref().and_then(|c| c.usage),
            memory_bytes: s.memory.as_ref().and_then(|m| m.usage),
            memory_peak_bytes: s.memory.as_ref().and_then(|m| m.usage_peak),
            memory_total_bytes: s.memory.as_ref().and_then(|m| m.total).filter(|t| *t > 0),
            processes: s.processes.filter(|p| *p >= 0),
            root_disk_bytes: s
                .disk
                .as_ref()
                .and_then(|d| d.get("root"))
                .and_then(|d| d.usage),
        });
    let mut addresses: Vec<InstanceViewAddress> = state
        .as_ref()
        .and_then(|s| s.network.as_ref())
        .map(|n| {
            n.iter()
                .filter(|(iface, _)| iface.as_str() != "lo")
                .flat_map(|(iface, n)| {
                    n.addresses.iter().map(move |a| InstanceViewAddress {
                        interface: iface.clone(),
                        family: a.family.clone(),
                        address: a.address.clone(),
                        netmask: a.netmask.clone(),
                        scope: a.scope.clone(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    addresses.sort_by(|a, b| {
        (&a.interface, &a.family, &a.address).cmp(&(&b.interface, &b.family, &b.address))
    });
    let owner = match (
        config.get(APPLICATION_KEY),
        apelora_domain::module_label(config),
    ) {
        (Some(application), Some(module)) => Some(Owner {
            application: application.clone(),
            module: module.clone(),
            replica: config
                .get(REPLICA_KEY)
                .and_then(|r| r.parse().ok())
                .unwrap_or(1),
        }),
        _ => None,
    };
    InstanceView {
        kind: match full.kind.as_str() {
            "container" => InstanceKind::Container,
            "virtual-machine" => InstanceKind::VirtualMachine,
            _ => InstanceKind::Unknown,
        },
        managed: config.get(MANAGED_KEY).is_some_and(|v| v == "true"),
        owner,
        image: InstanceViewImage {
            description: get("image.description"),
            os: get("image.os"),
            release: get("image.release"),
            fingerprint: config.get("volatile.base_image").cloned(),
        },
        limits: InstanceViewLimits {
            cpu: get("limits.cpu"),
            memory: get("limits.memory"),
            root_disk: root.and_then(|r| r.get("size").cloned()),
        },
        usage,
        addresses,
        disks,
        snapshots: snapshots
            .into_iter()
            .map(|s| InstanceViewSnapshot {
                name: s.name.rsplit('/').next().unwrap_or_default().to_owned(),
                created_at: timestamp(s.created_at),
                expires_at: timestamp(s.expires_at),
                stateful: s.stateful,
            })
            .collect(),
        started_at: state
            .filter(|_| running)
            .and_then(|s| timestamp(s.started_at)),
        created_at: timestamp(full.created_at),
        last_used_at: timestamp(full.last_used_at),
        profiles: full.profiles,
        name: full.name,
        project: full.project,
        status: full.status,
        location: full.location,
        architecture: full.architecture,
        description: full.description,
    }
}

/// Operation ids are UUIDs; anything else must never reach an API path.
pub(crate) fn is_operation_id(id: &str) -> bool {
    !id.is_empty() && id.bytes().all(|c| c.is_ascii_hexdigit() || c == b'-')
}

/// A request path for messages and logs: the query keeps only the parameters Apelora sends that
/// name things (`project`, `target`, `recursion`, `all-projects`, `timeout`), so a parameter
/// that could ever carry a secret is not repeated.
pub(crate) fn loggable(path: &str) -> String {
    let Some((base, query)) = path.split_once('?') else {
        return path.to_owned();
    };
    let kept: Vec<&str> = query
        .split('&')
        .filter(|kv| {
            matches!(
                kv.split_once('=').map_or(*kv, |(k, _)| k),
                "project" | "target" | "recursion" | "all-projects" | "timeout"
            )
        })
        .collect();
    if kept.is_empty() {
        base.to_owned()
    } else {
        format!("{base}?{}", kept.join("&"))
    }
}

/// A request path as a metrics label: names and ids replaced by `{id}`, the query dropped, so
/// the label has as many values as the adapter has endpoints, not as many as there are
/// instances (`/1.0/instances/{id}/state`).
pub fn endpoint_template(path: &str) -> String {
    /// Collections whose next segment names one object.
    const COLLECTIONS: &[&str] = &[
        "instances",
        "members",
        "network-acls",
        "network-address-sets",
        "networks",
        "load-balancers",
        "forwards",
        "operations",
        "projects",
        "storage-pools",
        "custom",
        "snapshots",
        "backups",
        "certificates",
        "images",
        "profiles",
        "warnings",
        "groups",
    ];
    /// Fixed segments that do not name an object.
    const FIXED: &[&str] = &[
        "1.0",
        "cluster",
        "volumes",
        "state",
        "exec",
        "wait",
        "websocket",
        "metrics",
        "resources",
        "events",
        "console",
        "logs",
        "files",
        "metadata",
        "configuration",
    ];
    let base = path.split('?').next().unwrap_or("");
    let mut out = String::new();
    let mut expect_id = false;
    for seg in base.split('/').filter(|s| !s.is_empty()) {
        out.push('/');
        if expect_id {
            out.push_str("{id}");
            expect_id = false;
        } else if COLLECTIONS.contains(&seg) {
            out.push_str(seg);
            expect_id = true;
        } else if FIXED.contains(&seg) {
            out.push_str(seg);
        } else {
            out.push_str("{id}");
        }
    }
    if out.is_empty() { "/".into() } else { out }
}

/// The server-configuration defaults in a `/1.0/metadata/configuration` answer:
/// `configs.server.<section>.keys[]`, each `{ "<key>": { "defaultdesc": "`20`", … } }`.
pub(crate) fn config_defaults_from(meta: &Value) -> std::collections::BTreeMap<String, String> {
    let mut out = std::collections::BTreeMap::new();
    let Some(sections) = meta.pointer("/configs/server").and_then(Value::as_object) else {
        return out;
    };
    for section in sections.values() {
        let Some(keys) = section.get("keys").and_then(Value::as_array) else {
            continue;
        };
        for entry in keys.iter().filter_map(Value::as_object) {
            for (key, about) in entry {
                if let Some(d) = about.get("defaultdesc").and_then(Value::as_str) {
                    let d = d.trim().trim_matches('`').trim();
                    if !d.is_empty() {
                        out.insert(key.clone(), d.to_owned());
                    }
                }
            }
        }
    }
    out
}

/// Counts one Incus request by endpoint template and outcome class (never the error text), and
/// keeps the reachability gauge: any HTTP answer means Incus is reachable.
fn record_call<T>(path: &str, method: &str, secs: f64, result: &Result<T, AdapterError>) {
    let outcome = match result {
        Ok(_) => "ok",
        Err(AdapterError::NotFound(_)) => "not_found",
        Err(AdapterError::Authentication(_)) => "auth_error",
        Err(AdapterError::Api { status, .. }) if *status >= 500 => "server_error",
        Err(AdapterError::Api { .. }) => "client_error",
        Err(AdapterError::Connectivity(_)) => "unreachable",
        Err(AdapterError::Decode(_)) => "bad_response",
        Err(_) => "other",
    };
    let endpoint = endpoint_template(path);
    apelora_metrics::INCUS_REQUESTS.inc(&[&endpoint, method, outcome]);
    apelora_metrics::INCUS_DURATION.observe(&[&endpoint, method], secs);
    let reachable = outcome != "unreachable";
    apelora_metrics::INCUS_UP.set(&[], if reachable { 1.0 } else { 0.0 });
    if outcome == "ok" {
        apelora_metrics::INCUS_LAST_SUCCESS.set(&[], apelora_metrics::now_secs());
    }
}

/// An error with its causes, e.g. "builder error: no crypto provider".
fn chain(e: &dyn std::error::Error) -> String {
    let mut out = e.to_string();
    let mut cur = e.source();
    while let Some(c) = cur {
        out.push_str(": ");
        out.push_str(&c.to_string());
        cur = c.source();
    }
    out
}

/// A transport error's cause chain for the caller, without the request URL: reqwest's text names
/// Incus's address and port, which must not reach API error bodies. The full text goes to the
/// server's log (debug), with the request it belongs to.
fn transport(what: &str, e: reqwest::Error) -> String {
    tracing::debug!(request = %what, error = %chain(&e), "incus: transport error");
    chain(&e.without_url())
}

/// Why one attempt at one address failed, which decides whether the request may be tried at
/// another address (ADR 0029).
#[derive(Debug)]
pub(crate) enum Miss {
    /// No connection was made (refused, unreachable, no handshake in time, or a certificate
    /// that failed verification): the request never reached Incus there.
    NoConnection(AdapterError),
    /// The request may have reached Incus, but no answer came (in time, or whole).
    NoAnswer(AdapterError),
    /// Incus answered, an HTTP error included, or the request was never sent for another
    /// reason (a fence): never tried elsewhere.
    Answered(AdapterError),
}

impl Miss {
    pub(crate) fn into_error(self) -> AdapterError {
        match self {
            Miss::NoConnection(e) | Miss::NoAnswer(e) | Miss::Answered(e) => e,
        }
    }
}

/// A request that got no response: whether it was sent, and the error the caller sees (which
/// never names Incus's address).
fn unsent(what: &str, limit: Duration, e: reqwest::Error) -> Miss {
    if e.is_connect() {
        // Keep the cause chain: it says whether TLS verification or the network failed.
        tracing::debug!(request = %what, "incus: no connection");
        return Miss::NoConnection(AdapterError::Connectivity(format!(
            "{what}: {}",
            transport(what, e)
        )));
    }
    if e.is_timeout() {
        tracing::debug!(request = %what, limit_secs = limit.as_secs(), "incus: no answer in time");
        return Miss::NoAnswer(AdapterError::Connectivity(format!(
            "{what}: Incus did not answer within {} s",
            limit.as_secs()
        )));
    }
    tracing::debug!(request = %what, "incus: request not sent or not answered");
    Miss::NoAnswer(AdapterError::Connectivity(format!(
        "{what}: {}",
        transport(what, e)
    )))
}

/// The certificates a client was built with, and the server certificate it trusts, for the
/// certificate list and the expiry alerts. Never key material.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IncusCertificates {
    /// Apelora's client certificate (its Incus identity).
    pub client: apelora_tls::CertificateInfo,
    /// The server certificate: the one presented in the latest handshake, or, before the first
    /// connection, the pinned file. `None` in CA mode until a connection was made.
    pub server: Option<apelora_tls::CertificateInfo>,
    /// `pin` or `ca` ([`ServerTrust::as_str`]).
    pub trust: &'static str,
}

/// When a PEM certificate stops being valid (Unix seconds).
pub fn certificate_not_after(pem: &[u8]) -> Result<i64, AdapterError> {
    use rustls_pki_types::CertificateDer;
    use rustls_pki_types::pem::PemObject;
    let der = CertificateDer::from_pem_slice(pem)
        .map_err(|e| AdapterError::InvalidConfig(format!("certificate: {e}")))?;
    let (_, cert) = x509_parser::parse_x509_certificate(&der)
        .map_err(|e| AdapterError::InvalidConfig(format!("certificate: {e}")))?;
    Ok(cert.validity().not_after.timestamp())
}

/// The server certificate seen in the latest handshake (DER and what it says).
type Presented = Arc<std::sync::Mutex<Option<(Vec<u8>, apelora_tls::CertificateInfo)>>>;

#[derive(Debug, Clone)]
struct Identity {
    client: apelora_tls::CertificateInfo,
    pinned: Option<apelora_tls::CertificateInfo>,
    trust: &'static str,
    presented: Presented,
}

/// Requests go to the URL with the TLS server name as its host, so that name is what the pinned
/// certificate is checked against; this resolver sends them to the configured host. The host is
/// looked up when a connection is made, asynchronously (a blocking lookup while the client was
/// built stalled the async runtime), and again for each new connection.
struct ConfiguredHost {
    name: String,
    host: String,
    port: u16,
}

impl reqwest::dns::Resolve for ConfiguredHost {
    fn resolve(&self, asked: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let host = if asked.as_str() == self.name {
            self.host.clone()
        } else {
            asked.as_str().to_owned()
        };
        let port = self.port;
        Box::pin(async move {
            let addrs: Vec<std::net::SocketAddr> = tokio::net::lookup_host((host.as_str(), port))
                .await?
                .collect();
            Ok(Box::new(addrs.into_iter()) as reqwest::dns::Addrs)
        })
    }
}

#[derive(Debug, Clone)]
pub struct IncusClient {
    /// The cluster's API addresses and the one in use, shared by clones (ADR 0029).
    pub(crate) endpoints: Arc<crate::endpoints::Endpoints>,
    identity: Option<Identity>,
    /// Asked before every request that is not a read ([`crate::Provider::fenced`]).
    fence: crate::Fence,
    /// How long a request may wait for Incus's answer.
    limits: Limits,
}

/// How long a request waits for Incus's answer before it gives up.
#[derive(Debug, Clone, Copy)]
struct Limits {
    /// Every request but those below.
    answer: Duration,
    /// Requests Incus answers only after it has asked an image server (a create, a rebuild).
    image: Duration,
    /// The instance list, which Incus answers only after it has asked every member.
    list: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            answer: ANSWER_LIMIT,
            image: IMAGE_ANSWER_LIMIT,
            list: LIST_ANSWER_LIMIT,
        }
    }
}

/// How long an ordinary request waits for Incus's answer.
const ANSWER_LIMIT: Duration = Duration::from_secs(20);
/// How long a create or a rebuild waits for Incus's answer. Incus answers one only after it
/// has looked the image up at its server (for an OCI image, at its registry, on every create:
/// the architectures it is built for decide the placement), and passes on a registry's refusal
/// only once the registry answered: Docker Hub's pull limit took 30 s (lab, 2026-12-12). The
/// image itself is downloaded in the operation, which is waited on separately.
const IMAGE_ANSWER_LIMIT: Duration = Duration::from_secs(120);
/// How long the instance list waits for Incus's answer. Incus gives each member 30 s for its part
/// of the list and then answers without it. A reader that leaves before that never gets an answer
/// while one member is slow, whichever member it asks (lab, 2026-12-29).
const LIST_ANSWER_LIMIT: Duration = Duration::from_secs(40);

/// How long a connection may sit idle before TCP checks that the member is still there, and
/// how often it asks then: a member that vanished (powered off, cable pulled) sends nothing, and
/// without these a request on a connection to it would wait for its whole answer limit.
const KEEPALIVE_IDLE: Duration = Duration::from_secs(10);
const KEEPALIVE_INTERVAL: Duration = Duration::from_secs(5);
const KEEPALIVE_PROBES: u32 = 3;

/// The HTTP client (and websocket target) for one address of the cluster: the configuration's
/// identity and trust, verified against the configured TLS name or, without one, the address's
/// own host (pinned: `unspecified` when the certificate names only that).
fn endpoint_for(
    cfg: &IncusConfig,
    url_text: &str,
) -> Result<crate::endpoints::Endpoint, AdapterError> {
    let url_text = url_text.trim();
    if !url_text.starts_with("https://") {
        return Err(AdapterError::InvalidConfig(
            "Incus URL must use https://".into(),
        ));
    }
    check_client_certificate(&cfg.client_cert_pem)?;
    let mut pem = cfg.client_cert_pem.clone();
    pem.push(b'\n');
    pem.extend_from_slice(&cfg.client_key_pem);
    let identity = reqwest::Identity::from_pem(&pem)
        .map_err(|e| AdapterError::InvalidConfig(format!("client certificate/key: {e}")))?;
    let mut url = reqwest::Url::parse(url_text)
        .map_err(|e| AdapterError::InvalidConfig(format!("Incus URL: {e}")))?;
    let address = crate::endpoints::address_of(url_text)?;
    let host = url
        .host_str()
        .ok_or_else(|| AdapterError::InvalidConfig("Incus URL has no host".into()))?
        .trim_matches(|c| c == '[' || c == ']')
        .to_owned();
    let port = url.port_or_known_default().unwrap_or(8443);
    let builder = reqwest::Client::builder()
        .https_only(true)
        .identity(identity)
        // The certificate each handshake presents, for the certificate list (CA mode shows
        // the one Incus serves now, not a file).
        .tls_info(true)
        .connect_timeout(Duration::from_secs(5))
        .tcp_keepalive(KEEPALIVE_IDLE)
        .tcp_keepalive_interval(KEEPALIVE_INTERVAL)
        .tcp_keepalive_retries(KEEPALIVE_PROBES)
        // Each request of `send` sets its own limit; this one covers the rest.
        .timeout(ANSWER_LIMIT);
    let (mut builder, roots, name) = match &cfg.trust {
        ServerTrust::Pinned => {
            let server = reqwest::Certificate::from_pem(&cfg.server_cert_pem)
                .map_err(|e| AdapterError::InvalidConfig(format!("server certificate: {e}")))?;
            // Incus server certificates often name only "unspecified". Verify against the
            // name the pinned certificate actually carries, while still connecting to the
            // configured address.
            let name = tls_name(&cfg.server_cert_pem, &host, cfg.tls_server_name.as_deref())?;
            (
                builder.tls_certs_only([server]),
                pinned_roots(&cfg.server_cert_pem)?,
                name,
            )
        }
        ServerTrust::Ca(bundle) => {
            let builder = bundle.only(builder).map_err(AdapterError::InvalidConfig)?;
            // The name to expect: the explicit one, else the address dialled. No guessing
            // ("unspecified" is what Incus's own self-signed certificates carry, never an
            // authority's).
            let name = match cfg.tls_server_name.as_deref().map(str::trim) {
                Some(n) if !n.is_empty() => {
                    rustls_pki_types::ServerName::try_from(n.to_owned()).map_err(|e| {
                        AdapterError::InvalidConfig(format!("TLS server name {n}: {e}"))
                    })?;
                    (n != host).then(|| n.to_owned())
                }
                _ => None,
            };
            (builder, bundle.root_store(), name)
        }
    };
    let ws = crate::shell::WsTarget::build(
        &cfg.client_cert_pem,
        &cfg.client_key_pem,
        roots,
        host.clone(),
        port,
        name.clone().unwrap_or_else(|| host.clone()),
    )?;
    if let Some(name) = name {
        url.set_host(Some(&name))
            .map_err(|e| AdapterError::InvalidConfig(format!("TLS server name {name}: {e}")))?;
        builder = builder.dns_resolver(ConfiguredHost {
            name,
            host: host.clone(),
            port,
        });
    }
    let http = builder
        .build()
        .map_err(|e| AdapterError::InvalidConfig(chain(&e)))?;
    Ok(crate::endpoints::Endpoint {
        address,
        base: url.as_str().trim_end_matches('/').to_owned(),
        http,
        ws: Some(ws),
    })
}

/// The name domain and DHCP search list of an application's network. `incus` stays in the list so
/// a short instance name still finds a record registered under that domain; the application's
/// own domain is tried first.
fn name_domain(application: &str) -> serde_json::Map<String, Value> {
    let domain = format!("{application}.internal");
    let search = format!("{domain},incus");
    [("dns.domain", domain), ("dns.search", search)]
        .map(|(k, v)| (k.to_owned(), Value::String(v)))
        .into_iter()
        .collect()
}

impl IncusClient {
    /// Builds a client that authenticates with a client certificate and trusts only the
    /// pinned server certificate, or in CA mode only certificates that chain to the trust
    /// bundle and name the expected host. Plain HTTP is refused. `cfg.url` may name several
    /// addresses of one cluster, separated by commas (ADR 0029): each is reached with the same
    /// identity and verified with the same trust. The members' own addresses are learnt from the
    /// cluster too, unless [`with_member_discovery`](Self::with_member_discovery) turns it off.
    pub fn mtls(cfg: &IncusConfig) -> Result<Self, AdapterError> {
        if cfg
            .url
            .split(',')
            .map(str::trim)
            .any(|u| !u.starts_with("https://"))
        {
            return Err(AdapterError::InvalidConfig(
                "Incus URL must use https://".into(),
            ));
        }
        let recipe = Arc::new(cfg.clone());
        let build: crate::endpoints::Build = Arc::new(move |url: &str| endpoint_for(&recipe, url));
        let endpoints = crate::endpoints::Endpoints::new(&cfg.url, build, true)?;
        let pinned = match &cfg.trust {
            ServerTrust::Pinned => Some(
                apelora_tls::describe_pem(&cfg.server_cert_pem)
                    .map_err(|e| AdapterError::InvalidConfig(format!("server certificate: {e}")))?
                    .remove(0),
            ),
            ServerTrust::Ca(_) => None,
        };
        let client = apelora_tls::describe_pem(&cfg.client_cert_pem)
            .map_err(|e| AdapterError::InvalidConfig(format!("client certificate: {e}")))?
            .remove(0);
        Ok(Self {
            endpoints: Arc::new(endpoints),
            identity: Some(Identity {
                client,
                pinned,
                trust: cfg.trust.as_str(),
                presented: Arc::default(),
            }),
            fence: crate::Fence::default(),
            limits: Limits::default(),
        })
    }
    /// This client with `fence` asked before every request that is not a read, after the fences
    /// it already has.
    pub(crate) fn fenced(&self, fence: std::sync::Arc<dyn crate::WriteFence>) -> Self {
        Self {
            fence: self.fence.and(fence),
            ..self.clone()
        }
    }

    /// The client certificate and the server certificate this client trusts (the one presented
    /// in the latest handshake once there was one); `None` for test clients without TLS.
    pub fn certificates(&self) -> Option<IncusCertificates> {
        let id = self.identity.as_ref()?;
        let presented = id
            .presented
            .lock()
            .ok()
            .and_then(|p| p.as_ref().map(|(_, info)| info.clone()));
        Some(IncusCertificates {
            client: id.client.clone(),
            server: presented.or_else(|| id.pinned.clone()),
            trust: id.trust,
        })
    }

    /// Remembers the certificate a response's handshake presented, when it changed.
    fn saw(&self, res: &reqwest::Response) {
        let (Some(id), Some(der)) = (
            self.identity.as_ref(),
            res.extensions()
                .get::<reqwest::tls::TlsInfo>()
                .and_then(|t| t.peer_certificate()),
        ) else {
            return;
        };
        let Ok(mut slot) = id.presented.lock() else {
            return;
        };
        if slot
            .as_ref()
            .is_some_and(|(seen, _)| seen.as_slice() == der)
        {
            return;
        }
        match apelora_tls::describe(der) {
            Ok(info) => {
                tracing::info!(subject = %info.subject, issuer = %info.issuer, not_after = info.not_after, "incus: server certificate presented");
                *slot = Some((der.to_vec(), info));
            }
            Err(e) => tracing::warn!(error = %e, "incus: the presented certificate cannot be read"),
        }
    }

    /// Names this connection in logs and in the endpoint metrics: `deploy`, `admin` or
    /// `sector-<name>`.
    pub fn with_connection_name(self, name: &str) -> Self {
        self.endpoints.rename(name);
        self
    }

    /// Whether the members' addresses are read from Incus's member list and tried after the
    /// configured ones (`APELORA_INCUS_MEMBER_DISCOVERY`; on unless turned off).
    pub fn with_member_discovery(self, on: bool) -> Self {
        self.endpoints.set_learning(on);
        self
    }

    /// `host:port` of the Incus address requests go to now (for logs and the system page).
    pub fn address_in_use(&self) -> Option<String> {
        Some(self.endpoints.in_use().address.clone())
    }

    /// Every Incus address this connection knows, the configured ones first.
    pub fn addresses(&self) -> Vec<String> {
        self.endpoints.addresses()
    }

    /// Test-only constructor for contract tests against local plain-HTTP fixture servers (one
    /// or several, separated by commas). Members' addresses are not learnt unless
    /// [`with_member_discovery`](Self::with_member_discovery) turns it on.
    /// Not compiled into release builds (needs `cfg(test)` or the `test-util` feature).
    #[cfg(any(test, feature = "test-util"))]
    pub fn plain_for_tests(base: &str) -> Self {
        let build: crate::endpoints::Build = Arc::new(|url: &str| {
            Ok(crate::endpoints::Endpoint {
                address: crate::endpoints::address_of(url)?,
                base: url.trim().trim_end_matches('/').to_owned(),
                http: reqwest::Client::new(),
                ws: None,
            })
        });
        Self {
            endpoints: Arc::new(
                crate::endpoints::Endpoints::new(base, build, false).expect("a test URL"),
            ),
            identity: None,
            fence: crate::Fence::default(),
            limits: Limits::default(),
        }
    }

    /// This test client with its own limits: `answer` for ordinary requests, `image` for those
    /// Incus answers only after asking an image server.
    #[cfg(any(test, feature = "test-util"))]
    pub fn with_limits_for_tests(self, answer: Duration, image: Duration) -> Self {
        Self {
            // The two kinds that wait for somebody else share the longer limit here.
            limits: Limits {
                answer,
                image,
                list: image,
            },
            ..self
        }
    }

    /// Sends a request and checks the Incus envelope. 404s become [`AdapterError::NotFound`].
    /// Errors name the request (`GET /1.0/...`) and the HTTP status; a reply that is not JSON
    /// (e.g. a proxy's error page) keeps its status. Request bodies are never logged: they can
    /// carry join secrets or certificates. Any request but a read asks the client's fence first,
    /// and is not sent when it refuses.
    pub(crate) async fn call<T: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Envelope<T>, AdapterError> {
        self.call_tagged(method, path, body, None)
            .await
            .map(|(env, _)| env)
    }

    /// [`call`](Self::call) with Incus's entity tags: sends `If-Match: <if_match>` when given
    /// (Incus then refuses a change with 412 when the entity changed since that tag was read),
    /// and returns the `ETag` the reply carries, if any.
    pub(crate) async fn call_tagged<T: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
        if_match: Option<&str>,
    ) -> Result<(Envelope<T>, Option<String>), AdapterError> {
        self.call_within(method, path, body, if_match, self.limits.answer)
            .await
    }

    /// [`call_tagged`](Self::call_tagged), waiting at most `limit` for Incus's answer.
    async fn call_within<T: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
        if_match: Option<&str>,
        limit: Duration,
    ) -> Result<(Envelope<T>, Option<String>), AdapterError> {
        let started = std::time::Instant::now();
        let m = apelora_metrics::method_label(method.as_str());
        let read = method == Method::GET;
        let result = self
            .across(read, |ep| {
                let method = method.clone();
                async move {
                    // Every attempt asks the fences, at whichever address it goes to.
                    if !read {
                        self.fence.confirm().await.map_err(Miss::Answered)?;
                    }
                    self.send(&ep, method, path, body, if_match, limit).await
                }
            })
            .await;
        // A change the fence refused was never sent: it is not an Incus request.
        if !matches!(result, Err(AdapterError::WriteRefused(_))) {
            record_call(path, m, started.elapsed().as_secs_f64(), &result);
        }
        result
    }

    /// Runs `attempt` at the address in use and, when that address makes no connection (or, for
    /// a read, gives no answer), at the next one, until one answers or every address was tried
    /// (ADR 0029). A change that may have reached Incus is never sent again: the caller gets the
    /// error, and the requests after it go to the next address. The address that answered is
    /// used from then on; the members' addresses are read from Incus when due.
    async fn across<T, F, Fut>(&self, read: bool, mut attempt: F) -> Result<T, AdapterError>
    where
        F: FnMut(Arc<crate::endpoints::Endpoint>) -> Fut,
        Fut: std::future::Future<Output = Result<T, Miss>>,
    {
        let mut tried: Vec<usize> = Vec::new();
        loop {
            let Some(i) = self.endpoints.next(&tried) else {
                return Err(AdapterError::Connectivity("no Incus address to try".into()));
            };
            let Some(ep) = self.endpoints.at(i) else {
                return Err(AdapterError::Connectivity("no Incus address to try".into()));
            };
            tried.push(i);
            let first = tried[0];
            let (err, why) = match attempt(ep.clone()).await {
                Ok(v) => {
                    self.endpoints.settle(
                        first,
                        i,
                        "no connection or no answer at the address in use",
                    );
                    self.learn_members(&ep).await;
                    return Ok(v);
                }
                Err(Miss::Answered(e)) => {
                    // Incus answered here (an error is an answer); a fence refusal says nothing
                    // about the address.
                    if !matches!(e, AdapterError::WriteRefused(_)) {
                        self.endpoints.settle(
                            first,
                            i,
                            "no connection or no answer at the address in use",
                        );
                    }
                    return Err(e);
                }
                Err(Miss::NoConnection(e)) => (e, "no connection"),
                Err(Miss::NoAnswer(e)) if read => (e, "no answer"),
                Err(Miss::NoAnswer(e)) => {
                    self.endpoints.leave(i, "a change got no answer");
                    return Err(e);
                }
            };
            if self.endpoints.next(&tried).is_none() {
                return Err(err);
            }
            tracing::debug!(
                connection = %self.endpoints.connection(),
                address = %ep.address,
                reason = why,
                error = %err,
                "incus: trying the next address"
            );
        }
    }

    /// Reads the members' addresses from Incus's member list when they are due
    /// ([`crate::endpoints::LEARN_EVERY`]), through the address that just answered. A server that
    /// is not a cluster has none; any failure here only leaves the list as it was.
    async fn learn_members(&self, ep: &crate::endpoints::Endpoint) {
        let Some(_due) = self.endpoints.learning_due() else {
            return;
        };
        let path = "/1.0/cluster/members?recursion=1";
        let started = std::time::Instant::now();
        let result = self
            .send::<Vec<wire::ClusterMember>>(ep, Method::GET, path, None, None, self.limits.answer)
            .await
            .map_err(Miss::into_error);
        record_call(path, "GET", started.elapsed().as_secs_f64(), &result);
        match result {
            Ok((env, _)) => self
                .endpoints
                .learn(env.metadata.unwrap_or_default().into_iter().map(|m| m.url)),
            Err(e) => {
                tracing::debug!(connection = %self.endpoints.connection(), error = %e, "incus: members' addresses not read");
            }
        }
    }

    async fn send<T: DeserializeOwned>(
        &self,
        ep: &crate::endpoints::Endpoint,
        method: Method,
        path: &str,
        body: Option<&Value>,
        if_match: Option<&str>,
        limit: Duration,
    ) -> Result<(Envelope<T>, Option<String>), Miss> {
        let what = format!("{method} {}", loggable(path));
        let started = std::time::Instant::now();
        let mut req = ep
            .http
            .request(method, format!("{}{}", ep.base, path))
            .timeout(limit);
        if let Some(b) = body {
            req = req.json(b);
        }
        if let Some(tag) = if_match {
            req = req.header(reqwest::header::IF_MATCH, tag);
        }
        let res = req.send().await.map_err(|e| unsent(&what, limit, e))?;
        self.saw(&res);
        let status = res.status().as_u16();
        let etag = res
            .headers()
            .get(reqwest::header::ETAG)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        tracing::debug!(request = %what, status, latency_ms = ms, "incus: response");
        let bytes = res.bytes().await.map_err(|e| {
            Miss::NoAnswer(AdapterError::Connectivity(format!(
                "{what}: HTTP {status}, reading the reply: {}",
                transport(&what, e)
            )))
        })?;
        let env: Envelope<T> = match serde_json::from_slice(&bytes) {
            Ok(env) => env,
            Err(e) if status >= 400 => {
                let message = format!(
                    "{what}: HTTP {status} with a reply that is not from the Incus API (a proxy or load balancer in between?)"
                );
                return Err(Miss::Answered(match status {
                    401 | 403 => AdapterError::Authentication(message),
                    _ => {
                        tracing::debug!(request = %what, status, error = %e, "incus: unreadable error reply");
                        AdapterError::Api { status, message }
                    }
                }));
            }
            Err(e) => {
                return Err(Miss::Answered(AdapterError::Decode(format!(
                    "{what}: HTTP {status}: {e}"
                ))));
            }
        };
        if env.kind == "error" || status >= 400 {
            let code = if env.error_code != 0 {
                env.error_code
            } else {
                status
            };
            return Err(Miss::Answered(match code {
                401 | 403 => {
                    AdapterError::Authentication(format!("{what}: HTTP {code}: {}", env.error))
                }
                404 => AdapterError::NotFound(path.to_owned()),
                _ => AdapterError::Api {
                    status: code,
                    message: format!("{what}: {}", env.error),
                },
            }));
        }
        Ok((env, etag))
    }

    pub(crate) async fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T, AdapterError> {
        self.call(Method::GET, path, None)
            .await?
            .metadata
            .ok_or_else(|| AdapterError::Decode(format!("{path}: response has no metadata")))
    }

    /// Starts an asynchronous Incus operation and returns its id.
    async fn start_operation(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
    ) -> Result<String, AdapterError> {
        self.start_operation_within(method, path, body, self.limits.answer)
            .await
    }

    /// [`start_operation`](Self::start_operation) for a request Incus answers only after it has
    /// asked an image server: it waits up to [`IMAGE_ANSWER_LIMIT`], so that a slow registry's
    /// refusal reaches the caller instead of a timeout.
    async fn start_image_operation(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
    ) -> Result<String, AdapterError> {
        self.start_operation_within(method, path, body, self.limits.image)
            .await
    }

    async fn start_operation_within(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
        limit: Duration,
    ) -> Result<String, AdapterError> {
        let env: Envelope<Value> = self.call_within(method, path, body, None, limit).await?.0;
        let id = env
            .operation
            .rsplit('/')
            .next()
            .filter(|id| !id.is_empty() && env.kind == "async")
            .ok_or_else(|| {
                AdapterError::Decode(format!("{path}: expected an asynchronous operation"))
            })?;
        Ok(id.to_owned())
    }

    /// Like `start_operation`, for a call Incus may answer at once (a configuration change of an
    /// instance is answered synchronously on a running container): `None` when it already
    /// finished.
    async fn start_operation_or_done(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Option<String>, AdapterError> {
        let env: Envelope<Value> = self.call(method, path, body).await?;
        if env.kind == "sync" {
            return Ok(None);
        }
        env.operation
            .rsplit('/')
            .next()
            .filter(|id| !id.is_empty() && env.kind == "async")
            .map(|id| Some(id.to_owned()))
            .ok_or_else(|| {
                AdapterError::Decode(format!("{path}: expected an asynchronous operation"))
            })
    }

    /// The instance's status and whether Apelora owns it; `None` if it does not exist.
    pub async fn instance(
        &self,
        project: &str,
        name: &str,
    ) -> Result<Option<InstanceState>, AdapterError> {
        let path = format!("/1.0/instances/{name}?project={project}");
        match self.get::<wire::InstanceDetail>(&path).await {
            Ok(d) => Ok(Some(InstanceState {
                managed: d.config.get(MANAGED_KEY).is_some_and(|v| v == "true"),
                base_image: d.config.get("volatile.base_image").cloned(),
                status: d.status,
                architecture: d.architecture,
                location: d.location,
                volume_devices: d
                    .devices
                    .into_iter()
                    .filter(|(_, dev)| {
                        dev.get("type").is_some_and(|t| t == "disk")
                            && dev.contains_key("pool")
                            && dev.get("path").is_none_or(|p| p != "/")
                    })
                    .map(|(name, _)| name)
                    .collect(),
                kind: match d.kind.as_str() {
                    "virtual-machine" => InstanceKind::VirtualMachine,
                    "container" => InstanceKind::Container,
                    _ => InstanceKind::Unknown,
                },
                limits: apelora_domain::plan::RESIZABLE_KEYS
                    .iter()
                    .filter_map(|k| d.config.get(*k).map(|v| ((*k).to_owned(), v.clone())))
                    .collect(),
                stateful: d
                    .config
                    .get("migration.stateful")
                    .is_some_and(|v| v == "true"),
                built_from: d.config.get(apelora_domain::SPEC_KEY).cloned(),
                packages: apelora_domain::packages::installed(
                    d.config
                        .get(apelora_domain::packages::PACKAGES_KEY)
                        .map(String::as_str),
                ),
                settings: d
                    .config
                    .iter()
                    .filter(|(k, _)| apelora_domain::design_setting(k))
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect(),
            })),
            Err(AdapterError::NotFound(_)) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// `GET /1.0/images/<fingerprint>` in `project` (names already validated): the image's
    /// architecture, `None` when Incus does not hold it.
    pub async fn image_architecture(
        &self,
        project: &str,
        fingerprint: &str,
    ) -> Result<Option<String>, AdapterError> {
        match self
            .get::<wire::Image>(&format!("/1.0/images/{fingerprint}?project={project}"))
            .await
        {
            Ok(i) => Ok(Some(i.architecture).filter(|a| !a.is_empty())),
            Err(AdapterError::NotFound(_)) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// `POST /1.0/instances`; the spec must already be validated. Adds the ownership marker.
    /// `server` is the image's, with an account in it when it needs one: never log it.
    pub(crate) async fn create_instance(
        &self,
        spec: &InstanceSpec,
        member: Option<&str>,
        server: &str,
    ) -> Result<String, AdapterError> {
        let mut config = spec.config.clone();
        config.insert(MANAGED_KEY.into(), "true".into());
        if let Some(o) = &spec.owner {
            config.insert(APPLICATION_KEY.into(), o.application.clone());
            config.insert(MODULE_KEY.into(), o.module.clone());
            config.insert(REPLICA_KEY.into(), o.replica.to_string());
        }
        let mut source = json!({
            "type": "image",
            "protocol": match spec.source.protocol {
                ImageProtocol::Simplestreams => "simplestreams",
                ImageProtocol::Oci => "oci",
            },
            "server": server,
            "alias": spec.source.alias,
        });
        // Incus prefers the fingerprint to the alias, so only the pinned image can be used.
        if let Some(fp) = &spec.source.fingerprint {
            source["fingerprint"] = json!(fp);
        }
        let mut devices = json!({});
        // The root disk on a chosen pool (the shared one, ADR 0013) instead of the profile's.
        if let Some(pool) = &spec.root_pool {
            devices["root"] = json!({ "type": "disk", "path": "/", "pool": pool });
        }
        if let Some(n) = &spec.network {
            devices["eth0"] = json!({
                "type": "nic", "name": "eth0", "network": n.network,
                "security.acls": n.acl,
                "security.acls.default.ingress.action": "reject",
                "security.acls.default.egress.action": "reject",
            });
        }
        let mut body = json!({
            "name": spec.name,
            "devices": devices,
            "type": match spec.kind {
                InstanceKind::VirtualMachine => "virtual-machine",
                _ => "container",
            },
            "source": source,
            "config": config,
            "start": spec.start,
        });
        // Always named: without a list Incus uses the image's own profile list, and a cached
        // image can carry an empty one (seen on the test cluster, 2026-12-10), which leaves the
        // instance without a root disk. An empty list in the request would apply none either.
        body["profiles"] = if spec.profiles.is_empty() {
            json!(["default"])
        } else {
            json!(spec.profiles)
        };
        // Without a member, Incus places it (and asks the placement scriptlet).
        let target = member.map_or_else(String::new, |m| format!("&target={m}"));
        self.start_image_operation(
            Method::POST,
            &format!("/1.0/instances?project={}{target}", spec.project),
            Some(&body),
        )
        .await
    }

    /// A custom volume in `pool`, on `member` when the pool is member-local; `None` if missing.
    pub async fn volume(
        &self,
        project: &str,
        pool: &str,
        member: Option<&str>,
        name: &str,
    ) -> Result<Option<VolumeState>, AdapterError> {
        let path = volume_path(project, pool, member, name);
        match self.get::<wire::Volume>(&path).await {
            Ok(v) => Ok(Some(VolumeState {
                managed: v.config.get(MANAGED_KEY).is_some_and(|x| x == "true"),
                application: v.config.get(APPLICATION_KEY).cloned(),
                size_mib: v.config.get("size").and_then(|s| parse_mib(s)),
                content: v.content_type,
                location: v.location,
                used_by: v.used_by,
            })),
            Err(AdapterError::NotFound(_)) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// `POST /1.0/storage-pools/<pool>/volumes/custom`, labelled with its owner. Returns the
    /// operation id when Incus creates it asynchronously.
    pub async fn create_volume(
        &self,
        project: &str,
        member: Option<&str>,
        name: &str,
        mount: &VolumeMount,
        owner: &Owner,
    ) -> Result<Option<String>, AdapterError> {
        let pool = mount.pool.as_deref().unwrap_or_default();
        let mut body = json!({
            "name": name,
            "content_type": mount.content.as_str(),
            "description": "Apelora volume",
            "config": {
                "size": format!("{}MiB", mount.size_mib),
                MANAGED_KEY: "true",
                APPLICATION_KEY: owner.application,
                MODULE_KEY: owner.module,
                VOLUME_KEY: mount.name,
            },
        });
        // Numbers inside the instance; Incus maps them as it maps the instance's users.
        if let Some(o) = mount.owner {
            body["config"]["initial.uid"] = json!(o.uid.to_string());
            body["config"]["initial.gid"] = json!(o.gid.to_string());
        }
        let mut path = format!("/1.0/storage-pools/{pool}/volumes/custom?project={project}");
        if let Some(m) = member {
            path.push_str(&format!("&target={m}"));
        }
        self.maybe_operation(Method::POST, &path, Some(&body)).await
    }

    /// Adds the volume as a disk device of the instance. Incus merges the devices of a `PATCH`
    /// with the instance's existing ones.
    pub async fn attach_volume(
        &self,
        project: &str,
        instance: &str,
        name: &str,
        mount: &VolumeMount,
    ) -> Result<Option<String>, AdapterError> {
        let mut dev = json!({
            "type": "disk",
            "pool": mount.pool.as_deref().unwrap_or_default(),
            "source": name,
        });
        if let Some(p) = &mount.path {
            dev["path"] = json!(p);
        }
        let body = json!({ "devices": { mount.device(): dev } });
        self.maybe_operation(
            Method::PATCH,
            &format!("/1.0/instances/{instance}?project={project}"),
            Some(&body),
        )
        .await
    }

    /// Sets a volume's size (`PATCH`, merged with its config). The caller has checked that the
    /// volume is the application's and that the size only grows: Incus would shrink it.
    pub async fn set_volume_size(
        &self,
        project: &str,
        pool: &str,
        member: Option<&str>,
        name: &str,
        size_mib: u32,
    ) -> Result<Option<String>, AdapterError> {
        let body = json!({ "config": { "size": format!("{size_mib}MiB") } });
        self.maybe_operation(
            Method::PATCH,
            &volume_path(project, pool, member, name),
            Some(&body),
        )
        .await
    }

    /// Deletes a volume Apelora created for `application` (with its snapshots); `false` when
    /// it did not exist. Incus refuses while an instance uses it.
    pub async fn delete_volume(
        &self,
        project: &str,
        pool: &str,
        member: Option<&str>,
        name: &str,
        application: &str,
    ) -> Result<bool, AdapterError> {
        let path = volume_path(project, pool, member, name);
        match self.get::<wire::Volume>(&path).await {
            Ok(v) if owned_by_config(&v.config, application) => self
                .maybe_operation(Method::DELETE, &path, None)
                .await
                .map(|_| true),
            Ok(_) => Err(AdapterError::Api {
                status: 409,
                message: format!("volume {name} does not belong to application {application}"),
            }),
            Err(AdapterError::NotFound(_)) => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// The volume's snapshots, oldest first.
    pub async fn volume_snapshots(
        &self,
        project: &str,
        pool: &str,
        member: Option<&str>,
        name: &str,
    ) -> Result<Vec<SnapshotInfo>, AdapterError> {
        let path = volume_path(project, pool, member, &format!("{name}/snapshots")).replacen(
            '?',
            "?recursion=1&",
            1,
        );
        let mut all: Vec<wire::VolumeSnapshot> = self.get(&path).await?;
        all.sort_by(|a, b| a.created_at.cmp(&b.created_at));
        Ok(all
            .into_iter()
            .map(|s| SnapshotInfo {
                // Some releases report `<volume>/<snapshot>`.
                name: s.name.rsplit('/').next().unwrap_or_default().to_owned(),
                created_at: s.created_at,
            })
            .collect())
    }

    /// `POST …/volumes/custom/<name>/snapshots`.
    pub async fn snapshot_volume(
        &self,
        project: &str,
        pool: &str,
        member: Option<&str>,
        name: &str,
        snapshot: &str,
    ) -> Result<Option<String>, AdapterError> {
        let path = volume_path(project, pool, member, &format!("{name}/snapshots"));
        self.maybe_operation(Method::POST, &path, Some(&json!({ "name": snapshot })))
            .await
    }

    /// Restores a volume from a snapshot: `PUT` of the volume with `restore`, keeping its
    /// config and description.
    pub async fn restore_volume(
        &self,
        project: &str,
        pool: &str,
        member: Option<&str>,
        name: &str,
        snapshot: &str,
    ) -> Result<Option<String>, AdapterError> {
        let path = volume_path(project, pool, member, name);
        let v: wire::Volume = self.get(&path).await?;
        let body = json!({ "config": v.config, "description": v.description, "restore": snapshot });
        self.maybe_operation(Method::PUT, &path, Some(&body)).await
    }

    /// `DELETE …/volumes/custom/<name>/snapshots/<snapshot>`.
    pub async fn delete_snapshot(
        &self,
        project: &str,
        pool: &str,
        member: Option<&str>,
        name: &str,
        snapshot: &str,
    ) -> Result<Option<String>, AdapterError> {
        let path = volume_path(
            project,
            pool,
            member,
            &format!("{name}/snapshots/{snapshot}"),
        );
        self.maybe_operation(Method::DELETE, &path, None).await
    }

    /// Copies a volume (or one of its snapshots, `name/snapshot`) to `to` in `to_pool`, on
    /// `to_member` for member-local pools. Incus carries neither the size nor the labels over:
    /// both are set here.
    #[allow(clippy::too_many_arguments)]
    pub async fn copy_volume(
        &self,
        project: &str,
        from_pool: &str,
        from_member: Option<&str>,
        from: &str,
        to_pool: &str,
        to_member: Option<&str>,
        to: &str,
        content: &str,
        config: &std::collections::BTreeMap<String, String>,
        refresh: bool,
    ) -> Result<Option<String>, AdapterError> {
        let mut source = json!({ "type": "copy", "pool": from_pool, "name": from });
        if let Some(m) = from_member {
            source["location"] = json!(m);
        }
        // Copies over an existing volume `to` (its own snapshots are deleted by Incus).
        if refresh {
            source["refresh"] = json!(true);
        }
        let body = json!({ "name": to, "type": "custom", "content_type": content, "config": config, "source": source });
        let mut path = format!("/1.0/storage-pools/{to_pool}/volumes/custom?project={project}");
        if let Some(m) = to_member {
            path.push_str(&format!("&target={m}"));
        }
        self.maybe_operation(Method::POST, &path, Some(&body)).await
    }

    /// `POST …/volumes/custom/<name>/backups`: Incus writes a portable archive of the volume
    /// (`volume_only`, not optimised, so any pool driver can import it; gzip) on the volume's
    /// member, kept until `expires_at` unless deleted first. Returns the operation id.
    pub async fn create_volume_archive(
        &self,
        project: &str,
        pool: &str,
        member: Option<&str>,
        name: &str,
        archive: &str,
        expires_at: &str,
    ) -> Result<Option<String>, AdapterError> {
        let body = json!({ "name": archive, "expires_at": expires_at, "volume_only": true,
            "optimized_storage": false, "compression_algorithm": "gzip" });
        let path = volume_path(project, pool, member, &format!("{name}/backups"));
        self.maybe_operation(Method::POST, &path, Some(&body)).await
    }

    /// `DELETE …/volumes/custom/<name>/backups/<archive>`.
    pub async fn delete_volume_archive(
        &self,
        project: &str,
        pool: &str,
        member: Option<&str>,
        name: &str,
        archive: &str,
    ) -> Result<Option<String>, AdapterError> {
        let path = volume_path(project, pool, member, &format!("{name}/backups/{archive}"));
        self.maybe_operation(Method::DELETE, &path, None).await
    }

    /// `GET …/volumes/custom/<name>/backups/<archive>/export`: the archive's bytes, as a
    /// response to read in chunks. The client's 20 s limit does not apply (an archive can take
    /// hours); the caller limits the wait for each chunk instead.
    pub async fn volume_archive_download(
        &self,
        project: &str,
        pool: &str,
        member: Option<&str>,
        name: &str,
        archive: &str,
    ) -> Result<reqwest::Response, AdapterError> {
        let path = volume_path(
            project,
            pool,
            member,
            &format!("{name}/backups/{archive}/export"),
        );
        let what = format!("GET {}", loggable(&path));
        let (what_ref, path_ref) = (what.as_str(), path.as_str());
        // A read: an address that makes no connection or gives no answer is left for the next.
        let res = self
            .across(true, |ep| async move {
                ep.http
                    .get(format!("{}{}", ep.base, path_ref))
                    .timeout(ARCHIVE_TRANSFER_LIMIT)
                    .send()
                    .await
                    .map_err(|e| unsent(what_ref, ARCHIVE_TRANSFER_LIMIT, e))
            })
            .await?;
        self.saw(&res);
        let status = res.status().as_u16();
        if status >= 400 {
            let body = res.text().await.unwrap_or_default();
            let detail = Self::body_error(&body);
            return Err(match status {
                401 | 403 => {
                    AdapterError::Authentication(format!("{what}: HTTP {status}: {detail}"))
                }
                404 => AdapterError::NotFound(path),
                _ => AdapterError::Api {
                    status,
                    message: format!("{what}: HTTP {status}: {detail}"),
                },
            });
        }
        Ok(res)
    }

    /// `POST /1.0/storage-pools/<pool>/volumes/custom` with an archive as the body
    /// (`application/octet-stream`, `X-Incus-name`): Incus makes a new volume `name` from it.
    /// Asks the fence first. Returns the operation id.
    pub async fn import_volume_archive(
        &self,
        project: &str,
        pool: &str,
        member: Option<&str>,
        name: &str,
        archive: tokio::fs::File,
        len: u64,
    ) -> Result<String, AdapterError> {
        self.fence.confirm().await?;
        let mut path = format!("/1.0/storage-pools/{pool}/volumes/custom?project={project}");
        if let Some(m) = member {
            path.push_str(&format!("&target={m}"));
        }
        let what = format!("POST {} (archive)", loggable(&path));
        // The archive streams from its file and cannot be sent twice: it goes to the address in
        // use only. When that address made no connection or gave no answer, the requests after
        // this one go to the next address, and the job's next attempt sends the archive there.
        let (at, ep) = self.endpoints.in_use_at();
        let limit = Duration::from_secs(600 + len / (1024 * 1024));
        let res = ep
            .http
            .post(format!("{}{}", ep.base, path))
            .header("Content-Type", "application/octet-stream")
            .header("X-Incus-name", name)
            .header(reqwest::header::CONTENT_LENGTH, len)
            // Ten minutes plus one second per MiB: a stalled upload ends instead of hanging.
            .timeout(limit)
            .body(reqwest::Body::from(archive))
            .send()
            .await
            .map_err(|e| match unsent(&what, limit, e) {
                Miss::Answered(e) => e,
                Miss::NoConnection(e) | Miss::NoAnswer(e) => {
                    self.endpoints
                        .leave(at, "an archive upload got no connection or no answer");
                    e
                }
            })?;
        self.saw(&res);
        let status = res.status().as_u16();
        let body = res.text().await.unwrap_or_default();
        if status >= 400 {
            let detail = Self::body_error(&body);
            return Err(match status {
                401 | 403 => {
                    AdapterError::Authentication(format!("{what}: HTTP {status}: {detail}"))
                }
                _ => AdapterError::Api {
                    status,
                    message: format!("{what}: HTTP {status}: {detail}"),
                },
            });
        }
        let env: Envelope<Value> = serde_json::from_str(&body)
            .map_err(|e| AdapterError::Decode(format!("{what}: HTTP {status}: {e}")))?;
        let id = env.operation.rsplit('/').next().unwrap_or_default();
        if env.kind == "async" && is_operation_id(id) {
            Ok(id.to_owned())
        } else {
            Err(AdapterError::Decode(format!(
                "{what}: expected an asynchronous operation"
            )))
        }
    }

    /// `PATCH` of a volume's configuration: the given keys are merged into it.
    pub async fn patch_volume_config(
        &self,
        project: &str,
        pool: &str,
        member: Option<&str>,
        name: &str,
        config: &std::collections::BTreeMap<String, String>,
    ) -> Result<Option<String>, AdapterError> {
        let body = json!({ "config": config });
        self.maybe_operation(
            Method::PATCH,
            &volume_path(project, pool, member, name),
            Some(&body),
        )
        .await
    }

    /// The custom volumes of `project` in `pool` (every member of a member-local pool).
    pub async fn custom_volumes(
        &self,
        project: &str,
        pool: &str,
    ) -> Result<Vec<crate::CustomVolume>, AdapterError> {
        let list: Vec<wire::Volume> = self
            .get(&format!(
                "/1.0/storage-pools/{pool}/volumes/custom?project={project}&recursion=1"
            ))
            .await?;
        Ok(list
            .into_iter()
            .map(|v| crate::CustomVolume {
                managed: v.config.get(MANAGED_KEY).is_some_and(|x| x == "true"),
                application: v.config.get(APPLICATION_KEY).cloned(),
                backup_of: v
                    .config
                    .get(apelora_domain::storage::BACKUP_OF_KEY)
                    .cloned(),
                size_mib: v.config.get("size").and_then(|s| parse_mib(s)),
                name: v.name,
                pool: pool.to_owned(),
                location: v.location,
                content: v.content_type,
                used_by: v.used_by,
                created_at: v.created_at,
            })
            .collect())
    }

    /// The network ACLs of `project`.
    pub async fn network_acls(
        &self,
        project: &str,
    ) -> Result<Vec<crate::ObservedAcl>, AdapterError> {
        let list: Vec<wire::Acl> = self
            .get(&format!("/1.0/network-acls?recursion=1&project={project}"))
            .await?;
        let rules = |r: Vec<wire::AclRuleWire>| {
            r.into_iter()
                .map(|r| AclRule {
                    action: r.action,
                    source: r.source,
                    destination: r.destination,
                    protocol: r.protocol,
                    destination_port: r.destination_port,
                    source_port: r.source_port,
                    state: r.state,
                    description: r.description,
                })
                .collect()
        };
        Ok(list
            .into_iter()
            .map(|a| crate::ObservedAcl {
                application: owner_of(&a.config),
                name: a.name,
                ingress: rules(a.ingress),
                egress: rules(a.egress),
            })
            .collect())
    }

    /// The network address sets of `project`.
    pub async fn address_sets(
        &self,
        project: &str,
    ) -> Result<Vec<crate::ObservedAddressSet>, AdapterError> {
        let list: Vec<wire::AddressSet> = self
            .get(&format!(
                "/1.0/network-address-sets?recursion=1&project={project}"
            ))
            .await?;
        Ok(list
            .into_iter()
            .map(|a| crate::ObservedAddressSet {
                application: owner_of(&a.config),
                name: a.name,
                addresses: a.addresses,
            })
            .collect())
    }

    /// Every load balancer on `network`; empty when the network does not exist.
    pub async fn load_balancers(
        &self,
        project: &str,
        network: &str,
    ) -> Result<Vec<crate::ObservedLoadBalancer>, AdapterError> {
        let all: Vec<wire::LoadBalancer> = match self
            .get(&format!(
                "/1.0/networks/{network}/load-balancers?recursion=1&project={project}"
            ))
            .await
        {
            Ok(all) => all,
            Err(AdapterError::NotFound(_)) => return Ok(Vec::new()),
            Err(e) => return Err(e),
        };
        Ok(all
            .into_iter()
            .map(|lb| crate::ObservedLoadBalancer {
                application: owner_of(&lb.config),
                module: apelora_domain::module_label(&lb.config).cloned(),
                listen_address: lb.listen_address,
                backends: lb
                    .backends
                    .into_iter()
                    .map(|b| crate::ObservedBackend {
                        name: b.name,
                        target_address: b.target_address,
                        description: b.description,
                    })
                    .collect(),
                ports: lb
                    .ports
                    .into_iter()
                    .map(|p| (p.protocol, p.listen_port))
                    .collect(),
            })
            .collect())
    }

    /// One network with its configuration; `None` when it does not exist or is not visible.
    pub async fn network(
        &self,
        project: &str,
        name: &str,
    ) -> Result<Option<crate::ObservedNetwork>, AdapterError> {
        match self
            .get::<wire::NetworkFull>(&format!("/1.0/networks/{name}?project={project}"))
            .await
        {
            Ok(n) => Ok(Some(crate::ObservedNetwork {
                name: n.name,
                kind: n.kind,
                status: n.status,
                config: n.config,
            })),
            Err(AdapterError::NotFound(_)) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Adds the application's service names to the network without dropping the configuration
    /// already there. Reads the network, then writes `config` and `description` back.
    pub async fn publish_service_dns(
        &self,
        project: &str,
        name: &str,
        application: &str,
        records: &str,
        nameservers: Option<&str>,
        upstream: Option<&str>,
    ) -> Result<(), AdapterError> {
        let current = self
            .get::<Value>(&format!("/1.0/networks/{name}?project={project}"))
            .await?;
        let mut config = current
            .get("config")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        config.extend(name_domain(application));
        config.insert("user.apelora.dns".into(), Value::String(records.to_owned()));
        // `None` leaves dns.nameservers alone (the resolver is not ready yet). An empty
        // list removes one Apelora installed. A list makes the instances ask the resolver.
        match nameservers {
            None => {}
            Some("") => {
                if config.get("user.apelora.dns.via").and_then(Value::as_str) == Some("resolver") {
                    config.remove("dns.nameservers");
                    config.remove("user.apelora.dns.via");
                }
            }
            Some(list) => {
                config.insert("dns.nameservers".into(), Value::String(list.to_owned()));
                config.insert(
                    "user.apelora.dns.via".into(),
                    Value::String("resolver".into()),
                );
            }
        }
        // The network's first resolvers, once known: recorded with or without a resolver
        // module and kept when one leaves. Every module's name lookup rules are built from
        // them, and instances that started under a resolver no longer show them.
        if let Some(up) = upstream {
            config.insert(
                apelora_domain::dns::FIRST_RESOLVERS_KEY.into(),
                Value::String(up.to_owned()),
            );
        }
        config.insert(MANAGED_KEY.into(), Value::String("true".into()));
        config.insert(
            APPLICATION_KEY.into(),
            Value::String(application.to_owned()),
        );
        let description = current
            .get("description")
            .cloned()
            .unwrap_or(Value::String("Apelora application network".into()));
        self.call::<Value>(
            Method::PUT,
            &format!("/1.0/networks/{name}?project={project}"),
            Some(&json!({ "config": config, "description": description })),
        )
        .await
        .map(|_| ())
    }

    /// A project's configuration; `None` when it does not exist or is not visible.
    pub async fn project_config(
        &self,
        project: &str,
    ) -> Result<Option<std::collections::BTreeMap<String, String>>, AdapterError> {
        match self
            .get::<wire::Project>(&format!("/1.0/projects/{project}"))
            .await
        {
            Ok(p) => Ok(Some(p.config)),
            Err(AdapterError::NotFound(_)) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Whether an operation of `project` that mentions any of `names` is still running. Used
    /// when Incus refuses a restricted identity the wait on a copy's own operation (it lives on
    /// the receiving member and is checked against the default project); the copy's other
    /// operation is listed in the project and finishes when the copy does.
    pub async fn project_operation_running(
        &self,
        project: &str,
        names: &[&str],
    ) -> Result<bool, AdapterError> {
        let all: std::collections::BTreeMap<String, Vec<Value>> = self
            .get(&format!("/1.0/operations?project={project}&recursion=1"))
            .await?;
        Ok(all.values().flatten().any(|op| {
            op["status"].as_str() == Some("Running") && {
                let text = op.to_string();
                names.iter().any(|n| text.contains(n))
            }
        }))
    }

    /// Sends a request that Incus answers either synchronously or with an operation.
    async fn maybe_operation(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Option<String>, AdapterError> {
        let env: Envelope<Value> = self.call(method, path, body).await?;
        if env.kind != "async" {
            return Ok(None);
        }
        let id = env.operation.rsplit('/').next().unwrap_or_default();
        if is_operation_id(id) {
            Ok(Some(id.to_owned()))
        } else {
            Err(AdapterError::Decode(format!(
                "{path}: invalid operation id"
            )))
        }
    }

    /// `PUT /1.0/instances/<name>/state`.
    /// `PATCH /1.0/instances/<name>`: merges the given limits into the instance's own
    /// configuration (an empty value removes a key). Refuses an instance Apelora does not own.
    /// `POST /1.0/instances/<name>/rebuild` from the spec's image (the spec is validated and
    /// mirrored by the caller); Incus refuses a running instance. `server` as for a creation.
    pub(crate) async fn rebuild_instance(
        &self,
        spec: &InstanceSpec,
        server: &str,
    ) -> Result<String, AdapterError> {
        match self.instance(&spec.project, &spec.name).await? {
            None => {
                return Err(AdapterError::NotFound(format!(
                    "instance {}/{}",
                    spec.project, spec.name
                )));
            }
            Some(s) if !s.managed => {
                return Err(AdapterError::Api {
                    status: 409,
                    message: "the instance is not managed by Apelora".into(),
                });
            }
            Some(_) => {}
        }
        let mut source = json!({
            "type": "image",
            "protocol": match spec.source.protocol {
                ImageProtocol::Simplestreams => "simplestreams",
                ImageProtocol::Oci => "oci",
            },
            "server": server,
            "alias": spec.source.alias,
        });
        if let Some(fp) = &spec.source.fingerprint {
            source["fingerprint"] = json!(fp);
        }
        self.start_image_operation(
            Method::POST,
            &format!(
                "/1.0/instances/{}/rebuild?project={}",
                spec.name, spec.project
            ),
            Some(&json!({ "source": source })),
        )
        .await
    }

    /// `PATCH /1.0/instances/<name>` with a design's settings and profiles (checked by the caller).
    pub(crate) async fn apply_settings(
        &self,
        project: &str,
        name: &str,
        patch: &std::collections::BTreeMap<String, String>,
        profiles: &[String],
    ) -> Result<Option<String>, AdapterError> {
        match self.instance(project, name).await? {
            None => return Err(AdapterError::NotFound(format!("instance {project}/{name}"))),
            Some(s) if !s.managed => {
                return Err(AdapterError::Api {
                    status: 409,
                    message: "the instance is not managed by Apelora".into(),
                });
            }
            Some(_) => {}
        }
        self.start_operation_or_done(
            Method::PATCH,
            &format!("/1.0/instances/{name}?project={project}"),
            Some(&json!({ "config": patch, "profiles": profiles })),
        )
        .await
    }

    /// Records the packages an instance has (nothing else on it is changed) and waits until
    /// Incus has applied it. An empty value removes the key.
    pub(crate) async fn record_packages(
        &self,
        project: &str,
        name: &str,
        packages: &str,
    ) -> Result<(), AdapterError> {
        let key = apelora_domain::packages::PACKAGES_KEY;
        let op = self
            .start_operation_or_done(
                Method::PATCH,
                &format!("/1.0/instances/{name}?project={project}"),
                Some(&json!({ "config": { key: packages } })),
            )
            .await?;
        let Some(op) = op else { return Ok(()) };
        let done = self.wait_operation(&op, 15).await?;
        match done.status.as_str() {
            "Success" => Ok(()),
            _ => Err(AdapterError::Api {
                status: 500,
                message: format!(
                    "Incus did not record the packages: {}",
                    if done.err.is_empty() {
                        &done.status
                    } else {
                        &done.err
                    }
                ),
            }),
        }
    }

    pub(crate) async fn set_instance_limits(
        &self,
        project: &str,
        name: &str,
        config: serde_json::Map<String, Value>,
    ) -> Result<Option<String>, AdapterError> {
        match self.instance(project, name).await? {
            None => return Err(AdapterError::NotFound(format!("instance {project}/{name}"))),
            Some(s) if !s.managed => {
                return Err(AdapterError::Api {
                    status: 409,
                    message: "the instance is not managed by Apelora".into(),
                });
            }
            Some(_) => {}
        }
        self.start_operation_or_done(
            Method::PATCH,
            &format!("/1.0/instances/{name}?project={project}"),
            Some(&json!({ "config": config })),
        )
        .await
    }

    pub async fn change_state(
        &self,
        project: &str,
        name: &str,
        action: InstanceAction,
        force: bool,
    ) -> Result<String, AdapterError> {
        let body = json!({ "action": action.as_str(), "timeout": 30, "force": force });
        self.start_operation(
            Method::PUT,
            &format!("/1.0/instances/{name}/state?project={project}"),
            Some(&body),
        )
        .await
    }

    /// Asks Incus to evacuate (`restore = false`) or restore a cluster member; returns the
    /// operation. Incus moves or stops each instance per its `cluster.evacuate` mode.
    pub async fn member_state(&self, member: &str, restore: bool) -> Result<String, AdapterError> {
        let body = json!({ "action": if restore { "restore" } else { "evacuate" } });
        self.start_operation(
            Method::POST,
            &format!("/1.0/cluster/members/{member}/state"),
            Some(&body),
        )
        .await
    }

    /// `POST /1.0/instances/<name>?target=<member>`: moves the instance within the cluster.
    pub async fn move_instance(
        &self,
        project: &str,
        name: &str,
        target: &str,
        live: bool,
    ) -> Result<String, AdapterError> {
        self.start_operation(
            Method::POST,
            &format!("/1.0/instances/{name}?project={project}&target={target}"),
            Some(&json!({ "name": name, "migration": true, "live": live })),
        )
        .await
    }

    /// `DELETE /1.0/cluster/members/<name>`: removes the member from the cluster for good.
    /// Incus refuses while instances or volumes remain on it.
    pub async fn remove_member(&self, member: &str) -> Result<Option<String>, AdapterError> {
        self.maybe_operation(
            Method::DELETE,
            &format!("/1.0/cluster/members/{member}"),
            None,
        )
        .await
    }

    /// `DELETE /1.0/instances/<name>`; Incus refuses to delete a running instance.
    pub async fn delete_instance(&self, project: &str, name: &str) -> Result<String, AdapterError> {
        self.start_operation(
            Method::DELETE,
            &format!("/1.0/instances/{name}?project={project}"),
            None,
        )
        .await
    }

    /// Creates an Apelora-owned object at `collection` (e.g. `/1.0/network-acls`) unless one
    /// with that name exists; refuses one that exists without Apelora's marker.
    async fn ensure_owned(
        &self,
        collection: &str,
        project: &str,
        name: &str,
        application: &str,
        mut body: Value,
    ) -> Result<(), AdapterError> {
        match self
            .get::<wire::Owned>(&format!("{collection}/{name}?project={project}"))
            .await
        {
            Ok(o) if owned_by(&o, application) => Ok(()),
            Ok(_) => Err(AdapterError::Api {
                status: 409,
                message: format!(
                    "{collection}/{name} exists and does not belong to application {application}"
                ),
            }),
            Err(AdapterError::NotFound(_)) => {
                body["name"] = json!(name);
                body["config"][MANAGED_KEY] = json!("true");
                body["config"][APPLICATION_KEY] = json!(application);
                match self
                    .call::<Value>(
                        Method::POST,
                        &format!("{collection}?project={project}"),
                        Some(&body),
                    )
                    .await
                {
                    Ok(_) => Ok(()),
                    // Another request created it first (two workers, or a GET that lagged
                    // behind a POST on another member). If it is ours, the ensure succeeded.
                    Err(e) if already_exists(&e) => {
                        self.require_owned(collection, project, name, application)
                            .await
                    }
                    Err(e) => Err(e),
                }
            }
            Err(e) => Err(e),
        }
    }

    async fn require_owned(
        &self,
        collection: &str,
        project: &str,
        name: &str,
        application: &str,
    ) -> Result<(), AdapterError> {
        match self
            .get::<wire::Owned>(&format!("{collection}/{name}?project={project}"))
            .await
        {
            Ok(o) if owned_by(&o, application) => Ok(()),
            Ok(_) => Err(AdapterError::Api {
                status: 409,
                message: format!(
                    "{collection}/{name} exists and does not belong to application {application}"
                ),
            }),
            Err(e) => Err(e),
        }
    }

    /// Names of the objects in `collection` (e.g. `/1.0/network-acls`) that Apelora created for
    /// `application`.
    pub async fn owned_names(
        &self,
        collection: &str,
        project: &str,
        application: &str,
    ) -> Result<Vec<String>, AdapterError> {
        let all: Vec<wire::Owned> = self
            .get(&format!("{collection}?recursion=1&project={project}"))
            .await?;
        Ok(all
            .into_iter()
            .filter(|o| owned_by(o, application))
            .map(|o| o.name)
            .collect())
    }

    /// Deletes an object Apelora created for `application`; `false` when it did not exist.
    pub async fn delete_owned(
        &self,
        collection: &str,
        project: &str,
        name: &str,
        application: &str,
    ) -> Result<bool, AdapterError> {
        match self
            .get::<wire::Owned>(&format!("{collection}/{name}?project={project}"))
            .await
        {
            Ok(o) if owned_by(&o, application) => self
                .call::<Value>(
                    Method::DELETE,
                    &format!("{collection}/{name}?project={project}"),
                    None,
                )
                .await
                .map(|_| true),
            Ok(_) => Err(AdapterError::Api {
                status: 409,
                message: format!(
                    "{collection}/{name} does not belong to application {application}"
                ),
            }),
            Err(AdapterError::NotFound(_)) => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// The application's OVN network on `uplink`, created if missing.
    pub async fn ensure_network(
        &self,
        project: &str,
        name: &str,
        uplink: &str,
        application: &str,
    ) -> Result<(), AdapterError> {
        // Incus registers an instance's name under the network's domain when it starts, and the
        // instance learns its search list then. Set later, the names of one application are
        // spread over two domains, and those that started first cannot find the others.
        let mut config = name_domain(application);
        config.insert("network".into(), Value::String(uplink.to_owned()));
        let body = json!({ "type": "ovn", "description": "Apelora application network", "config": config });
        // A creation Incus refused leaves the network behind as Errored: it can be neither used
        // nor changed, only made again. No instance can be on it.
        let at = format!("/1.0/networks/{name}?project={project}");
        match self.get::<wire::NetworkFull>(&at).await {
            Ok(n) if n.status == "Errored" => {
                self.delete_owned("/1.0/networks", project, name, application)
                    .await?;
            }
            Ok(_) | Err(AdapterError::NotFound(_)) => {}
            Err(e) => return Err(e),
        }
        self.ensure_owned("/1.0/networks", project, name, application, body)
            .await
    }

    pub async fn ensure_acl(
        &self,
        project: &str,
        name: &str,
        application: &str,
    ) -> Result<(), AdapterError> {
        let body =
            json!({ "description": "Apelora module", "config": {}, "ingress": [], "egress": [] });
        self.ensure_owned("/1.0/network-acls", project, name, application, body)
            .await
    }

    /// Replaces the ACL's rules (Apelora owns the whole ACL).
    pub async fn set_acl_rules(
        &self,
        project: &str,
        name: &str,
        ingress: &[AclRule],
        egress: &[AclRule],
        application: &str,
    ) -> Result<(), AdapterError> {
        let body = json!({ "description": "Apelora module", "config": { MANAGED_KEY: "true", APPLICATION_KEY: application }, "ingress": ingress, "egress": egress });
        self.call::<Value>(
            Method::PUT,
            &format!("/1.0/network-acls/{name}?project={project}"),
            Some(&body),
        )
        .await
        .map(|_| ())
    }

    pub async fn ensure_address_set(
        &self,
        project: &str,
        name: &str,
        application: &str,
    ) -> Result<(), AdapterError> {
        let body =
            json!({ "description": "Apelora module addresses", "config": {}, "addresses": [] });
        self.ensure_owned(
            "/1.0/network-address-sets",
            project,
            name,
            application,
            body,
        )
        .await
    }

    /// Replaces the address set's members.
    pub async fn set_addresses(
        &self,
        project: &str,
        name: &str,
        addresses: &[String],
        application: &str,
    ) -> Result<(), AdapterError> {
        let body = json!({ "description": "Apelora module addresses", "config": { MANAGED_KEY: "true", APPLICATION_KEY: application }, "addresses": addresses });
        self.call::<Value>(
            Method::PUT,
            &format!("/1.0/network-address-sets/{name}?project={project}"),
            Some(&body),
        )
        .await
        .map(|_| ())
    }

    /// The instance's identity (`volatile.uuid`); a recreated instance gets a new one.
    pub async fn instance_uuid(
        &self,
        project: &str,
        name: &str,
    ) -> Result<Option<String>, AdapterError> {
        let i: wire::Owned = self
            .get(&format!("/1.0/instances/{name}?project={project}"))
            .await?;
        Ok(i.config.get("volatile.uuid").cloned())
    }

    /// Creates or updates the module's load balancer on `network` (Apelora owns it whole);
    /// refuses one at that address that is not this application's. `true` when it changed.
    pub async fn ensure_load_balancer(
        &self,
        project: &str,
        network: &str,
        lb: &LoadBalancer,
        application: &str,
    ) -> Result<bool, AdapterError> {
        let path = format!(
            "/1.0/networks/{network}/load-balancers/{}?project={project}",
            lb.listen_address
        );
        let desired = load_balancer_body(lb, application);
        match self.get::<wire::LoadBalancer>(&path).await {
            Ok(found) if owned_by_config(&found.config, application) => {
                if found.normalised() == wire::LoadBalancer::from_body(&desired)?.normalised() {
                    return Ok(false);
                }
                self.call::<Value>(Method::PUT, &path, Some(&desired))
                    .await
                    .map(|_| true)
            }
            Ok(_) => Err(AdapterError::Api {
                status: 409,
                message: format!(
                    "load balancer {} on {network} does not belong to application {application}",
                    lb.listen_address
                ),
            }),
            Err(AdapterError::NotFound(_)) => {
                let mut body = desired;
                body["listen_address"] = json!(lb.listen_address.to_string());
                self.call::<Value>(
                    Method::POST,
                    &format!("/1.0/networks/{network}/load-balancers?project={project}"),
                    Some(&body),
                )
                .await
                .map(|_| true)
            }
            Err(e) => Err(e),
        }
    }

    /// Each backend's health check status (`online`, `offline`, or `unknown` when OVN has not
    /// checked it), as `(backend, status)`. A backend Incus reports nothing for is left out.
    pub async fn load_balancer_health(
        &self,
        project: &str,
        network: &str,
        address: &str,
    ) -> Result<Vec<(String, String)>, AdapterError> {
        let state: wire::LoadBalancerState = self
            .get(&format!(
                "/1.0/networks/{network}/load-balancers/{address}/state?project={project}"
            ))
            .await?;
        Ok(state
            .backend_health
            .unwrap_or_default()
            .into_iter()
            .map(|(name, b)| {
                let status = b
                    .ports
                    .first()
                    .map_or_else(|| "unknown".to_owned(), |p| p.status.clone());
                (name, status)
            })
            .collect())
    }

    /// Re-applies the load balancer's health check (off, then on): Incus 7.0.1 can lose it in
    /// OVN on some updates while still reporting it configured (docs/development/TEST-CLUSTER.md).
    /// A repair only: the switch puts every backend, healthy ones included, back to `unknown` for
    /// about one check interval, in which OVN cannot take a failing backend out (issue #51).
    pub async fn reapply_health_check(
        &self,
        project: &str,
        network: &str,
        address: &str,
        application: &str,
    ) -> Result<(), AdapterError> {
        let path = format!("/1.0/networks/{network}/load-balancers/{address}?project={project}");
        let lb: wire::LoadBalancer = self.get(&path).await?;
        if !owned_by_config(&lb.config, application) {
            return Err(AdapterError::Api {
                status: 409,
                message: format!(
                    "load balancer {address} on {network} does not belong to application {application}"
                ),
            });
        }
        let mut body = json!({ "description": lb.description, "config": lb.config, "backends": lb.backends.iter().map(|b| json!({ "name": b.name, "description": b.description, "target_address": b.target_address, "target_port": b.target_port })).collect::<Vec<_>>(), "ports": lb.ports.iter().map(|p| json!({ "description": p.description, "protocol": p.protocol, "listen_port": p.listen_port, "target_backend": p.target_backend })).collect::<Vec<_>>() });
        body["config"]["healthcheck"] = json!("false");
        self.call::<Value>(Method::PUT, &path, Some(&body)).await?;
        body["config"]["healthcheck"] = json!("true");
        self.call::<Value>(Method::PUT, &path, Some(&body))
            .await
            .map(|_| ())
    }

    /// The application's load balancers on `network`, as `(listen address, module)`;
    /// empty when the network does not exist.
    pub async fn owned_load_balancers(
        &self,
        project: &str,
        network: &str,
        application: &str,
    ) -> Result<Vec<(String, String)>, AdapterError> {
        let all: Vec<wire::LoadBalancer> = match self
            .get(&format!(
                "/1.0/networks/{network}/load-balancers?recursion=1&project={project}"
            ))
            .await
        {
            Ok(all) => all,
            Err(AdapterError::NotFound(_)) => return Ok(Vec::new()),
            Err(e) => return Err(e),
        };
        Ok(all
            .into_iter()
            .filter(|lb| owned_by_config(&lb.config, application))
            .map(|lb| {
                let module = apelora_domain::module_label(&lb.config)
                    .cloned()
                    .unwrap_or_default();
                (lb.listen_address, module)
            })
            .collect())
    }

    /// Deletes the application's load balancer at `address`; `false` when there was none.
    pub async fn delete_load_balancer(
        &self,
        project: &str,
        network: &str,
        address: &str,
        application: &str,
    ) -> Result<bool, AdapterError> {
        let path = format!("/1.0/networks/{network}/load-balancers/{address}?project={project}");
        match self.get::<wire::LoadBalancer>(&path).await {
            Ok(lb) if owned_by_config(&lb.config, application) => self
                .call::<Value>(Method::DELETE, &path, None)
                .await
                .map(|_| true),
            Ok(_) => Err(AdapterError::Api {
                status: 409,
                message: format!(
                    "load balancer {address} on {network} does not belong to application {application}"
                ),
            }),
            Err(AdapterError::NotFound(_)) => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// The instance's global addresses on its network (IPv4 and IPv6), as `address/32` or
    /// `/128`. A container calls the interface `eth0`. A virtual machine names it itself
    /// (`enp5s0`), so there it is the one Incus knows a device for on the member.
    pub async fn instance_addresses(
        &self,
        project: &str,
        name: &str,
    ) -> Result<Vec<String>, AdapterError> {
        let state: wire::InstanceStateDetail = self
            .get(&format!("/1.0/instances/{name}/state?project={project}"))
            .await?;
        let mut out: Vec<String> = state
            .network
            .as_ref()
            .and_then(|n| {
                n.get("eth0")
                    .or_else(|| n.values().find(|i| !i.host_name.is_empty()))
            })
            .map(|n| {
                n.addresses
                    .iter()
                    .filter(|a| a.scope == "global" && (a.family == "inet" || a.family == "inet6"))
                    .map(|a| {
                        format!(
                            "{}/{}",
                            a.address,
                            if a.family == "inet" { 32 } else { 128 }
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();
        out.sort();
        Ok(out)
    }

    /// One instance in detail: three reads (the instance, its state, its snapshots). `None`
    /// when it does not exist. The state and snapshots are best effort: a VM whose agent does
    /// not answer still has a detail page.
    pub async fn instance_view(
        &self,
        project: &str,
        name: &str,
    ) -> Result<Option<InstanceView>, AdapterError> {
        let full: wire::InstanceFull = match self
            .get(&format!("/1.0/instances/{name}?project={project}"))
            .await
        {
            Ok(f) => f,
            Err(AdapterError::NotFound(_)) => return Ok(None),
            Err(e) => return Err(e),
        };
        let state: Option<wire::InstanceStateFull> = match self
            .get(&format!("/1.0/instances/{name}/state?project={project}"))
            .await
        {
            Ok(s) => Some(s),
            Err(AdapterError::NotFound(_)) => return Ok(None),
            Err(e) => {
                tracing::debug!(instance = %format!("{project}/{name}"), error = %e, "incus: instance state not readable; shown without it");
                None
            }
        };
        let snapshots: Vec<wire::InstanceSnapshot> = self
            .get(&format!(
                "/1.0/instances/{name}/snapshots?project={project}&recursion=1"
            ))
            .await
            .unwrap_or_default();
        Ok(Some(instance_view_from(full, state, snapshots)))
    }

    /// The instance's log files, as names (Incus lists them as URLs).
    pub async fn instance_logs(
        &self,
        project: &str,
        name: &str,
    ) -> Result<Vec<String>, AdapterError> {
        let urls: Vec<String> = self
            .get(&format!("/1.0/instances/{name}/logs?project={project}"))
            .await?;
        let mut names: Vec<String> = urls
            .iter()
            .filter_map(|u| apelora_domain::inspect::log_file_name(u))
            .map(str::to_owned)
            .collect();
        names.sort();
        names.dedup();
        Ok(names)
    }

    /// The end of one log file (raw content, not an envelope), at most `max` bytes.
    pub async fn instance_log(
        &self,
        project: &str,
        name: &str,
        file: &str,
        max: usize,
    ) -> Result<LogTail, AdapterError> {
        let file = apelora_domain::inspect::log_file_name(file)
            .filter(|f| *f == file)
            .ok_or_else(|| {
                AdapterError::InvalidConfig(format!("invalid log file name {file:?}"))
            })?;
        self.get_tail(
            &format!("/1.0/instances/{name}/logs/{file}?project={project}"),
            max,
        )
        .await
    }

    /// The end of the instance's console log (`type=log`), at most `max` bytes.
    pub async fn console_log(
        &self,
        project: &str,
        name: &str,
        max: usize,
    ) -> Result<LogTail, AdapterError> {
        self.get_tail(
            &format!("/1.0/instances/{name}/console?project={project}&type=log"),
            max,
        )
        .await
    }

    /// A raw (non-envelope) download, keeping only its last `max` bytes in memory. Refuses
    /// more than [`RAW_LIMIT`] in total. Error replies are envelopes and are read as such.
    async fn get_tail(&self, path: &str, max: usize) -> Result<LogTail, AdapterError> {
        let started = std::time::Instant::now();
        let result = self
            .across(
                true,
                |ep| async move { self.send_tail(&ep, path, max).await },
            )
            .await;
        record_call(path, "GET", started.elapsed().as_secs_f64(), &result);
        result
    }

    async fn send_tail(
        &self,
        ep: &crate::endpoints::Endpoint,
        path: &str,
        max: usize,
    ) -> Result<LogTail, Miss> {
        let what = format!("GET {}", loggable(path));
        let mut res = ep
            .http
            .get(format!("{}{}", ep.base, path))
            .send()
            .await
            .map_err(|e| unsent(&what, ANSWER_LIMIT, e))?;
        self.saw(&res);
        let status = res.status().as_u16();
        tracing::debug!(request = %what, status, "incus: response");
        let read_err = |e: reqwest::Error| {
            Miss::NoAnswer(AdapterError::Connectivity(format!(
                "{what}: HTTP {status}, reading the reply: {}",
                transport(&what, e)
            )))
        };
        if status >= 400 {
            let bytes = res.bytes().await.map_err(read_err)?;
            let env: Option<Envelope<Value>> = serde_json::from_slice(&bytes).ok();
            let message = env.map_or_else(
                || format!("{what}: HTTP {status} with a reply that is not from the Incus API"),
                |e| format!("{what}: {}", e.error),
            );
            return Err(Miss::Answered(match status {
                401 | 403 => AdapterError::Authentication(message),
                404 => AdapterError::NotFound(path.to_owned()),
                _ => AdapterError::Api { status, message },
            }));
        }
        let mut kept: Vec<u8> = Vec::new();
        let mut size: u64 = 0;
        while let Some(chunk) = res.chunk().await.map_err(read_err)? {
            size += chunk.len() as u64;
            if size > RAW_LIMIT {
                return Err(Miss::Answered(AdapterError::Api {
                    status: 413,
                    message: format!(
                        "{what}: larger than {} MiB; read it on the server",
                        RAW_LIMIT >> 20
                    ),
                }));
            }
            kept.extend_from_slice(&chunk);
            if kept.len() > max.saturating_mul(2) {
                kept.drain(..kept.len() - max);
            }
        }
        Ok(LogTail::from_bytes(&kept, size, max))
    }

    async fn require_running(&self, project: &str, name: &str) -> Result<(), AdapterError> {
        match self.instance(project, name).await? {
            None => Err(AdapterError::NotFound(format!("instance {project}/{name}"))),
            Some(s) if !s.managed => Err(AdapterError::Api {
                status: 409,
                message: "the instance is not managed by Apelora".into(),
            }),
            Some(s) if s.status != "Running" => Err(AdapterError::Api {
                status: 409,
                message: format!("the instance is {}", s.status.to_lowercase()),
            }),
            Some(_) => Ok(()),
        }
    }

    /// Reads a small file from a running instance Apelora owns.
    pub(crate) async fn read_instance_file(
        &self,
        project: &str,
        name: &str,
        path: &str,
    ) -> Result<String, AdapterError> {
        self.require_running(project, name).await?;
        let what = format!("GET file {path}");
        let what = what.as_str();
        let (status, bytes) = self
            .across(true, |ep| async move {
                let res = ep
                    .http
                    .get(format!(
                        "{}/1.0/instances/{name}/files?{}",
                        ep.base,
                        file_query(path, project)
                    ))
                    .send()
                    .await
                    .map_err(|e| unsent(what, ANSWER_LIMIT, e))?;
                let status = res.status().as_u16();
                let bytes = res.bytes().await.map_err(|e| {
                    Miss::NoAnswer(AdapterError::Connectivity(format!(
                        "{what}: HTTP {status}: {}",
                        transport(what, e)
                    )))
                })?;
                Ok((status, bytes))
            })
            .await?;
        if status >= 400 {
            return Err(AdapterError::Api {
                status,
                message: format!("{what}: HTTP {status}"),
            });
        }
        if bytes.len() > 8192 {
            return Err(AdapterError::Api {
                status: 413,
                message: format!("{what}: larger than 8192 bytes"),
            });
        }
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }

    /// The `error` field of an Incus JSON body, or the body itself, shortened.
    fn body_error(body: &str) -> String {
        let text = serde_json::from_str::<serde_json::Value>(body)
            .ok()
            .and_then(|v| {
                v.get("error")
                    .and_then(|e| e.as_str())
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| body.trim().to_owned());
        let mut short: String = text.chars().take(240).collect();
        if text.chars().count() > 240 {
            short.push('…');
        }
        if short.is_empty() {
            "no detail".into()
        } else {
            short
        }
    }

    /// One change through the files API of an instance the caller has checked. `headers` say what
    /// `bytes` become. Neither the path's content nor `bytes` is ever part of an error.
    async fn change_file(
        &self,
        method: Method,
        (project, name): (&str, &str),
        path: &str,
        headers: &[(&'static str, String)],
        bytes: &[u8],
    ) -> Result<(), AdapterError> {
        let what = format!("{method} file {path}");
        let (what, method) = (what.as_str(), &method);
        // Making the change again is harmless (a file is replaced), so even one that got no
        // answer is not retried here: the caller's job decides, like every other change.
        let res = self
            .across(false, |ep| async move {
                self.fence.confirm().await.map_err(Miss::Answered)?;
                let mut req = ep.http.request(
                    method.clone(),
                    format!(
                        "{}/1.0/instances/{name}/files?{}",
                        ep.base,
                        file_query(path, project)
                    ),
                );
                for (k, v) in headers {
                    req = req.header(*k, v);
                }
                req.header("Content-Type", "application/octet-stream")
                    .body(bytes.to_vec())
                    .send()
                    .await
                    .map_err(|e| unsent(what, ANSWER_LIMIT, e))
            })
            .await?;
        let status = res.status().as_u16();
        if status >= 400 {
            let body = res.text().await.unwrap_or_default();
            let detail = Self::body_error(&body);
            return Err(AdapterError::Api {
                status,
                message: format!("{what}: HTTP {status}: {detail}"),
            });
        }
        Ok(())
    }

    /// Writes a file into a running instance Apelora owns, replacing it when it exists.
    async fn put_instance_file(
        &self,
        project: &str,
        name: &str,
        path: &str,
        mode: u32,
        bytes: &[u8],
    ) -> Result<(), AdapterError> {
        self.require_running(project, name).await?;
        self.change_file(
            Method::POST,
            (project, name),
            path,
            &file_headers("file", 0, 0, mode),
            bytes,
        )
        .await
    }

    /// The names in a directory of an instance; none when there is no such directory.
    async fn list_directory(
        &self,
        (project, name): (&str, &str),
        path: &str,
    ) -> Result<Vec<String>, AdapterError> {
        let url = format!("/1.0/instances/{name}/files?{}", file_query(path, project));
        match self.get::<Option<Vec<String>>>(&url).await {
            Ok(names) => Ok(names.unwrap_or_default()),
            Err(AdapterError::NotFound(_)) => Ok(Vec::new()),
            Err(e) => Err(e),
        }
    }

    /// The names in the instance's secret directory; none when there is no such directory.
    pub(crate) async fn secret_file_names(
        &self,
        project: &str,
        name: &str,
    ) -> Result<Vec<String>, AdapterError> {
        self.list_directory((project, name), apelora_domain::secrets::SECRETS_DIR)
            .await
    }

    /// Removes what is at `path`. Incus removes only empty directories, so one that somebody made
    /// in the instance is emptied first. A link is removed, never followed.
    async fn remove_tree(&self, at: (&str, &str), path: &str) -> Result<(), AdapterError> {
        let mut left = vec![path.to_owned()];
        // The directories on the way down, each tried again once what it held is gone.
        let mut opened = std::collections::BTreeSet::new();
        while let Some(next) = left.pop() {
            let Err(e) = self.change_file(Method::DELETE, at, &next, &[], &[]).await else {
                continue;
            };
            let full = matches!(e, AdapterError::Api { .. })
                && opened.len() < 1000
                && opened.insert(next.clone());
            if !full {
                return Err(e);
            }
            // Not a directory: the first refusal is the answer.
            let Ok(inside) = self.list_directory(at, &next).await else {
                return Err(e);
            };
            left.push(next.clone());
            left.extend(inside.iter().map(|n| format!("{next}/{n}")));
        }
        Ok(())
    }

    /// Makes the instance's secret directory hold exactly `files`. The caller has checked that the
    /// instance is Apelora's, a container and stopped. A file that is there is removed first: Incus
    /// keeps the owner and mode of a file it writes over.
    pub(crate) async fn write_secret_files(
        &self,
        project: &str,
        name: &str,
        files: &[crate::SecretFileContent],
    ) -> Result<(), AdapterError> {
        use apelora_domain::secrets::SECRETS_DIR;
        let at = (project, name);
        for old in self.list_directory(at, SECRETS_DIR).await? {
            self.remove_tree(at, &format!("{SECRETS_DIR}/{old}"))
                .await?;
        }
        if files.is_empty() {
            return Ok(());
        }
        let parent = SECRETS_DIR.rsplit_once('/').map_or("/", |(p, _)| p);
        for dir in [parent, SECRETS_DIR] {
            self.change_file(
                Method::POST,
                at,
                dir,
                &file_headers("directory", 0, 0, 0o755),
                &[],
            )
            .await?;
        }
        for f in files {
            self.change_file(
                Method::POST,
                at,
                &format!("{SECRETS_DIR}/{}", f.file),
                &file_headers("file", f.uid, f.gid, 0o400),
                &f.content,
            )
            .await?;
        }
        Ok(())
    }

    /// Puts the resolver binary, its records and its forwarders in place, and the unit that
    /// runs it. The caller starts the unit.
    pub(crate) async fn install_dns_resolver(
        &self,
        project: &str,
        name: &str,
        records: &str,
        upstream: &str,
        binary: &[u8],
    ) -> Result<(), AdapterError> {
        if binary.len() < 4 || &binary[..4] != b"\x7fELF" {
            return Err(AdapterError::InvalidConfig(
                "apelora-dns is not a Linux executable".into(),
            ));
        }
        // A running executable cannot be replaced in place ("text file busy"). The caller
        // renames this onto `/usr/local/bin/apelora-dns` after the write.
        self.put_instance_file(
            project,
            name,
            "/usr/local/bin/apelora-dns.new",
            0o755,
            binary,
        )
        .await?;
        self.put_instance_file(
            project,
            name,
            "/etc/apelora-dns.records",
            0o644,
            records.as_bytes(),
        )
        .await?;
        self.put_instance_file(
            project,
            name,
            "/etc/apelora-dns.upstream",
            0o644,
            upstream.as_bytes(),
        )
        .await?;
        self.put_instance_file(
            project,
            name,
            "/etc/systemd/system/apelora-dns.service",
            0o644,
            DNS_UNIT.as_bytes(),
        )
        .await?;
        // The directory is created by the caller before this write.
        self.put_instance_file(
            project,
            name,
            "/etc/systemd/resolved.conf.d/apelora.conf",
            0o644,
            RESOLVED_DROPIN.as_bytes(),
        )
        .await
    }

    /// `POST /1.0/instances/<name>/exec` without a terminal, then waits for the operation and
    /// reads the command's exit status from its metadata. The instance must be Apelora's and
    /// running (checked first). A command still running at the time limit is cancelled.
    pub(crate) async fn run_probe(
        &self,
        project: &str,
        name: &str,
        command: &[String],
        uid: u32,
        timeout_secs: u8,
    ) -> Result<crate::ProbeRun, AdapterError> {
        self.require_running(project, name).await?;
        let body = json!({
            "command": command,
            "environment": { "PATH": "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin" },
            "wait-for-websocket": false,
            "interactive": false,
            "record-output": false,
            "user": uid,
            "group": uid,
            "cwd": "/",
        });
        let id = self
            .start_operation(
                Method::POST,
                &format!("/1.0/instances/{name}/exec?project={project}"),
                Some(&body),
            )
            .await?;
        if !is_operation_id(&id) {
            return Err(AdapterError::Decode("the exec operation has no id".into()));
        }
        let waited: Value = self
            .get(&format!(
                "/1.0/operations/{id}/wait?timeout={}",
                timeout_secs.clamp(1, 15)
            ))
            .await?;
        match waited["status"].as_str().unwrap_or_default() {
            "Success" => Ok(crate::ProbeRun {
                exit: waited["metadata"]["return"]
                    .as_i64()
                    .and_then(|r| i32::try_from(r).ok()),
                timed_out: false,
                error: None,
            }),
            "Failure" | "Cancelled" => Ok(crate::ProbeRun {
                exit: None,
                timed_out: false,
                error: Some(
                    waited["err"]
                        .as_str()
                        .filter(|e| !e.is_empty())
                        .unwrap_or("Incus could not run the command")
                        .to_owned(),
                ),
            }),
            // Still running at the limit: stop it, and say it was too slow.
            _ => {
                let _ = self
                    .call::<Value>(Method::DELETE, &format!("/1.0/operations/{id}"), None)
                    .await;
                Ok(crate::ProbeRun {
                    exit: None,
                    timed_out: true,
                    error: None,
                })
            }
        }
    }

    /// Waits up to `timeout_secs` (kept below the request timeout) for an operation to finish
    /// and returns its state, which may still be running.
    pub async fn wait_operation(
        &self,
        id: &str,
        timeout_secs: u32,
    ) -> Result<Operation, AdapterError> {
        if !is_operation_id(id) {
            return Err(AdapterError::InvalidConfig(format!(
                "invalid operation id {id:?}"
            )));
        }
        let started = std::time::Instant::now();
        let result = self
            .get(&format!("/1.0/operations/{id}/wait?timeout={timeout_secs}"))
            .await;
        apelora_metrics::INCUS_OPERATION_WAIT.observe(&[], started.elapsed().as_secs_f64());
        result
    }

    pub async fn server_info(&self) -> Result<ServerInfo, AdapterError> {
        self.server_info_at("/1.0").await
    }

    /// One member's own server facts (`GET /1.0?target=<member>`): its Incus and kernel version.
    pub async fn member_server_info(&self, member: &str) -> Result<ServerInfo, AdapterError> {
        self.server_info_at(&format!("/1.0?target={member}")).await
    }

    /// Holds a member out of automatic placement (`scheduler.instance=manual`) or returns it to
    /// the default. Incus reads a member update without roles as dropping them, so the
    /// member's roles, groups, failure domain and description are sent back unchanged.
    pub async fn set_member_held(&self, member: &str, held: bool) -> Result<(), AdapterError> {
        let path = format!("/1.0/cluster/members/{member}");
        let m: wire::ClusterMember = self.get(&path).await?;
        let body = json!({
            "roles": m.roles,
            "groups": m.groups,
            "failure_domain": m.failure_domain,
            "description": m.description,
            // An empty value removes the key: the member goes back to Incus's default.
            "config": { "scheduler.instance": if held { apelora_domain::enrolment::HELD } else { "" } },
        });
        self.call::<Value>(Method::PATCH, &path, Some(&body))
            .await
            .map(|_| ())
    }

    async fn server_info_at(&self, path: &str) -> Result<ServerInfo, AdapterError> {
        let s: wire::Server = self.get(path).await?;
        Ok(ServerInfo {
            api_version: s.api_version,
            server_version: Some(s.environment.server_version).filter(|v| !v.is_empty()),
            kernel_version: Some(s.environment.kernel_version).filter(|v| !v.is_empty()),
            api_extensions: s.api_extensions,
            architectures: s.environment.architectures,
            server_name: Some(s.environment.server_name).filter(|n| !n.is_empty()),
            clustered: s.environment.server_clustered,
            auth: s.auth,
        })
    }

    pub async fn cluster_members(&self) -> Result<Vec<ClusterMember>, AdapterError> {
        let members: Vec<wire::ClusterMember> =
            self.get("/1.0/cluster/members?recursion=1").await?;
        Ok(members
            .into_iter()
            .map(|m| ClusterMember {
                name: m.server_name,
                url: m.url,
                roles: m.roles,
                status: m.status,
                message: m.message,
                architecture: m.architecture,
                failure_domain: m.failure_domain,
                database: m.database,
                groups: m.groups,
                scheduler: m
                    .config
                    .as_ref()
                    .and_then(|c| c.get("scheduler.instance"))
                    .filter(|s| !s.is_empty())
                    .cloned()
                    .unwrap_or_else(|| "all".into()),
            })
            .collect())
    }

    /// Cluster groups with their members (`GET /1.0/cluster/groups?recursion=1`).
    pub async fn cluster_groups(
        &self,
    ) -> Result<Vec<apelora_domain::clustering::ClusterGroupInfo>, AdapterError> {
        let groups: Vec<wire::ClusterGroup> = self.get("/1.0/cluster/groups?recursion=1").await?;
        Ok(groups
            .into_iter()
            .map(|g| apelora_domain::clustering::ClusterGroupInfo {
                name: g.name,
                description: g.description,
                members: g.members.unwrap_or_default(),
            })
            .collect())
    }

    /// The values of `keys` in the server configuration (`GET /1.0`); keys that are not set
    /// are absent. Only an unrestricted identity sees the configuration. Nothing outside
    /// `keys` is returned: the configuration also holds secrets.
    pub async fn server_config(
        &self,
        keys: &[&str],
    ) -> Result<std::collections::BTreeMap<String, String>, AdapterError> {
        let s: wire::ServerConfig = self.get("/1.0").await?;
        Ok(s.config
            .unwrap_or_default()
            .into_iter()
            .filter(|(k, _)| keys.contains(&k.as_str()))
            .map(|(k, v)| {
                let v = match v {
                    Value::String(s) => s,
                    other => other.to_string(),
                };
                (k, v)
            })
            .collect())
    }

    /// Changes cluster settings: `PATCH /1.0` with only these keys. A `None` removes the key so
    /// Incus's default applies again. Every key must be one Apelora changes and every value
    /// must pass `check_setting`; anything else is refused before a request is made. Needs an
    /// unrestricted identity.
    pub async fn set_server_config(
        &self,
        changes: &std::collections::BTreeMap<String, Option<String>>,
    ) -> Result<(), AdapterError> {
        let config = settings_body(changes)?;
        self.call::<Value>(Method::PATCH, "/1.0", Some(&json!({ "config": config })))
            .await
            .map(|_| ())
    }

    /// Incus's documented defaults for server configuration keys
    /// (`GET /1.0/metadata/configuration`, readable by the restricted identity), with the
    /// formatting marks removed: `` `20` `` becomes `20`.
    pub async fn config_defaults(
        &self,
    ) -> Result<std::collections::BTreeMap<String, String>, AdapterError> {
        let meta: Value = self.get("/1.0/metadata/configuration").await?;
        Ok(config_defaults_from(&meta))
    }

    pub async fn instances(&self) -> Result<Vec<Instance>, AdapterError> {
        let path = "/1.0/instances?recursion=1&all-projects=true";
        let (env, _) = self
            .call_within::<Vec<wire::Instance>>(Method::GET, path, None, None, self.limits.list)
            .await?;
        let list = env
            .metadata
            .ok_or_else(|| AdapterError::Decode(format!("{path}: response has no metadata")))?;
        Ok(list
            .into_iter()
            .map(|i| {
                let unreachable = i.config.is_none();
                let config = i.config.unwrap_or_default();
                let expanded = i.expanded_config.unwrap_or_default();
                Instance {
                    unreachable,
                    built_from: config.get(apelora_domain::SPEC_KEY).cloned(),
                    packages: apelora_domain::packages::installed(
                        config
                            .get(apelora_domain::packages::PACKAGES_KEY)
                            .map(String::as_str),
                    ),
                    evacuated_from: config.get("volatile.evacuate.origin").cloned(),
                    networks: i
                        .expanded_devices
                        .unwrap_or_default()
                        .values()
                        .filter(|d| d.get("type").is_some_and(|t| t == "nic"))
                        .filter_map(|d| d.get("network").cloned())
                        .collect(),
                    kind: match i.kind.as_str() {
                        "container" => InstanceKind::Container,
                        "virtual-machine" => InstanceKind::VirtualMachine,
                        _ => InstanceKind::Unknown,
                    },
                    managed: config.get(MANAGED_KEY).is_some_and(|v| v == "true"),
                    owner: match (
                        config.get(APPLICATION_KEY),
                        apelora_domain::module_label(&config),
                    ) {
                        (Some(application), Some(module)) => Some(Owner {
                            application: application.clone(),
                            module: module.clone(),
                            replica: config
                                .get(REPLICA_KEY)
                                .and_then(|r| r.parse().ok())
                                .unwrap_or(1),
                        }),
                        _ => None,
                    },
                    evacuate: expanded.get("cluster.evacuate").cloned(),
                    limits: apelora_domain::plan::RESIZABLE_KEYS
                        .iter()
                        .filter_map(|k| config.get(*k).map(|v| ((*k).to_owned(), v.clone())))
                        .collect(),
                    name: i.name,
                    project: i.project,
                    status: i.status,
                    location: i.location,
                    architecture: i.architecture,
                    description: i.description,
                }
            })
            .collect())
    }

    pub async fn projects(&self) -> Result<Vec<Project>, AdapterError> {
        let list: Vec<wire::Project> = self.get("/1.0/projects?recursion=1").await?;
        Ok(list
            .into_iter()
            .map(|p| Project {
                restricted: p.config.get("restricted").is_some_and(|v| v == "true"),
                name: p.name,
                description: p.description,
            })
            .collect())
    }

    pub async fn networks(&self) -> Result<Vec<Network>, AdapterError> {
        let list: Vec<wire::Network> = self
            .get("/1.0/networks?recursion=1&all-projects=true")
            .await?;
        Ok(list
            .into_iter()
            .map(|n| Network {
                name: n.name,
                project: n.project,
                kind: n.kind,
                managed: n.managed,
                status: n.status,
                description: n.description,
                locations: n.locations.unwrap_or_default(),
            })
            .collect())
    }

    pub async fn storage_pools(&self) -> Result<Vec<StoragePool>, AdapterError> {
        let list: Vec<wire::StoragePool> = self.get("/1.0/storage-pools?recursion=1").await?;
        Ok(list
            .into_iter()
            .map(|p| StoragePool {
                name: p.name,
                driver: p.driver,
                status: p.status,
                description: p.description,
                locations: p.locations.unwrap_or_default(),
            })
            .collect())
    }

    /// One server's resources, read-only: `GET /1.0/resources` (CPU threads, memory) and, for a
    /// cluster member, `GET /1.0/cluster/members/<m>/state` (load, uptime, each pool's space);
    /// a standalone server's pools are read with `GET /1.0/storage-pools/<p>/resources`.
    pub async fn server_resources(
        &self,
        member: Option<&str>,
    ) -> Result<apelora_domain::capacity::HealthServerResources, AdapterError> {
        use apelora_domain::capacity::{HealthPoolUsage, HealthServerResources, HealthUsage};
        let pool = |name: String, s: wire::PoolState| HealthPoolUsage {
            name,
            used_bytes: s.space.used,
            total_bytes: s.space.total,
        };
        let (res, load_averages, uptime_secs, pools) = match member {
            Some(m) => {
                let (res_path, state_path) = (
                    format!("/1.0/resources?target={m}"),
                    format!("/1.0/cluster/members/{m}/state"),
                );
                let (res, state) = tokio::try_join!(
                    self.get::<wire::Resources>(&res_path),
                    self.get::<wire::MemberState>(&state_path),
                )?;
                let pools = state
                    .storage_pools
                    .into_iter()
                    .map(|(n, s)| pool(n, s))
                    .collect();
                (
                    res,
                    state.sysinfo.load_averages,
                    u64::try_from(state.sysinfo.uptime).ok(),
                    pools,
                )
            }
            None => {
                let res: wire::Resources = self.get("/1.0/resources").await?;
                let mut pools = Vec::new();
                for p in self.storage_pools().await? {
                    let s: wire::PoolState = self
                        .get(&format!("/1.0/storage-pools/{}/resources", p.name))
                        .await?;
                    pools.push(pool(p.name, s));
                }
                (res, Vec::new(), None, pools)
            }
        };
        Ok(HealthServerResources {
            cpu_threads: Some(res.cpu.total).filter(|t| *t > 0),
            load_averages,
            memory: Some(HealthUsage {
                used_bytes: res.memory.used,
                total_bytes: res.memory.total,
            })
            .filter(|m| m.total_bytes > 0),
            pools,
            uptime_secs,
        })
    }

    /// `POST /1.0/cluster/members`: asks Incus for a single-use join token for `member`.
    /// The returned token carries the join secret; callers must not store or log it.
    pub async fn create_join_token(&self, member: &str) -> Result<JoinToken, AdapterError> {
        let body = json!({ "server_name": member });
        let env: Envelope<wire::TokenOperation> = self
            .call(Method::POST, "/1.0/cluster/members", Some(&body))
            .await?;
        let meta = env
            .metadata
            .and_then(|op| op.metadata)
            .filter(|m| !m.secret.is_empty() && m.server_name == member)
            .ok_or_else(|| {
                AdapterError::Decode("/1.0/cluster/members: no join token in the response".into())
            })?;
        let wire = wire::JoinTokenWire {
            server_name: &meta.server_name,
            fingerprint: &meta.fingerprint,
            addresses: &meta.addresses,
            secret: &meta.secret,
            expires_at: &meta.expires_at,
        };
        let json = serde_json::to_vec(&wire).map_err(|e| AdapterError::Decode(e.to_string()))?;
        Ok(JoinToken {
            member_name: meta.server_name.clone(),
            expires_at: meta.expires_at.clone(),
            token: base64::engine::general_purpose::STANDARD.encode(json),
        })
    }

    /// Join tokens still waiting to be used, with their operation ids (no secrets).
    async fn join_token_operations(&self) -> Result<Vec<(String, PendingJoin)>, AdapterError> {
        let list: OperationList<wire::TokenOperation> =
            self.get("/1.0/operations?recursion=1").await?;
        Ok(list
            .into_vec()
            .into_iter()
            .filter(|op| op.class == "token" && op.status == "Running")
            .filter_map(|op| {
                let m = op.metadata.filter(|m| !m.server_name.is_empty())?;
                let pending = PendingJoin {
                    member_name: m.server_name,
                    expires_at: m.expires_at,
                };
                Some((op.id, pending))
            })
            .collect())
    }

    pub async fn join_tokens(&self) -> Result<Vec<PendingJoin>, AdapterError> {
        let mut out: Vec<PendingJoin> = self
            .join_token_operations()
            .await?
            .into_iter()
            .map(|(_, p)| p)
            .collect();
        out.sort_by(|a, b| a.member_name.cmp(&b.member_name));
        Ok(out)
    }

    /// Cancels the pending join token for `member`; `false` when there is none.
    pub async fn revoke_join_token(&self, member: &str) -> Result<bool, AdapterError> {
        let Some((id, _)) = self
            .join_token_operations()
            .await?
            .into_iter()
            .find(|(_, p)| p.member_name == member)
        else {
            return Ok(false);
        };
        if !is_operation_id(&id) {
            return Err(AdapterError::Decode(format!(
                "unexpected operation id {id:?}"
            )));
        }
        self.call::<Value>(Method::DELETE, &format!("/1.0/operations/{id}"), None)
            .await?;
        Ok(true)
    }

    pub async fn operations(&self) -> Result<Vec<Operation>, AdapterError> {
        let list: OperationList = self
            .get("/1.0/operations?recursion=1&all-projects=true")
            .await?;
        Ok(list.into_vec())
    }
}
