// SPDX-License-Identifier: AGPL-3.0-only
//! Apelora domain types shared by the control plane and the deployment worker. No I/O.

use serde::{Deserialize, Serialize};

pub mod access;
pub mod alerts;
pub mod capacity;
pub mod clustering;
pub mod dbbackup;
pub mod dns;
pub mod enrolment;
pub mod evacuation;
pub mod fencing;
pub mod health;
pub mod images;
pub mod inspect;
pub mod lifecycle;
pub mod mobility;
pub mod network;
pub mod outbound;
pub mod packages;
pub mod plan;
pub mod preflight;
pub mod readiness;
pub mod rebalance;
pub mod recovery;
pub mod removal;
pub mod secrets;
pub mod sites;
pub mod storage;
pub mod tenancy;
pub mod upgrade;

/// Version segment of the Apelora REST API (`/api/v1`).
pub const API_VERSION: &str = "v1";

/// The Apelora version this build reports (health, system, support bundle, metrics,
/// `--version`). The release workflow sets `APELORA_VERSION` to the tag without its `v`
/// (`0.1.0-alpha.13`) when it builds. Any other build says it is not a release: the workspace
/// version, which is never bumped, with `-dev` (`0.0.0-dev`).
pub const VERSION: &str = build_version(option_env!("APELORA_VERSION"));

const fn build_version(given: Option<&'static str>) -> &'static str {
    match given {
        Some(v) if !v.is_empty() => v,
        _ => concat!(env!("CARGO_PKG_VERSION"), "-dev"),
    }
}

/// How a module runs on Incus (ADR 0001).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "utoipa", derive(utoipa::ToSchema))]
#[serde(rename_all = "kebab-case")]
pub enum Runtime {
    IncusSystemContainer,
    IncusOciContainer,
    IncusVm,
    /// A Studio grouping of other modules; not an Incus instance type.
    Composite,
}

impl Runtime {
    pub fn is_incus_instance(self) -> bool {
        !matches!(self, Runtime::Composite)
    }
}

/// Where the backend's view of the infrastructure comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "utoipa", derive(utoipa::ToSchema))]
#[serde(rename_all = "kebab-case")]
pub enum ProviderMode {
    /// Fixture data for development and tests; never a real cluster.
    Mock,
    Incus,
}

/// How much evidence backs a claim about a feature (see the `testing-operations` skill).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "utoipa", derive(utoipa::ToSchema))]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Evidence {
    NotTested,
    MockVerified,
    ContractVerified,
    RealIncusTested,
}

/// Kind of Incus instance as reported by the cluster.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "utoipa", derive(utoipa::ToSchema))]
#[serde(rename_all = "kebab-case")]
pub enum InstanceKind {
    Container,
    VirtualMachine,
    Unknown,
}

/// Observed state of an Incus cluster member (a server in the UI).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "utoipa", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct ClusterMember {
    /// The member's name.
    pub name: String,
    /// The address Incus uses to reach the member.
    pub url: String,
    /// Its roles in the cluster, for example `database` or `database-standby`.
    pub roles: Vec<String>,
    /// Its status as Incus reports it: `Online`, `Offline`, `Evacuated` or `Blocked`.
    pub status: String,
    /// What Incus says about its status, for example `Fully operational`.
    pub message: String,
    /// Its architecture, as Incus names it.
    pub architecture: String,
    /// The failure domain it is in (for example a rack); `default` unless set.
    pub failure_domain: String,
    /// True when it holds a copy of the cluster database.
    pub database: bool,
    /// The cluster groups it belongs to.
    pub groups: Vec<String>,
    /// Incus's `scheduler.instance` for this member: `all` (the default), `manual` (only
    /// instances targeted at it are placed there) or `group`.
    #[serde(default = "default_scheduler")]
    pub scheduler: String,
}

fn default_scheduler() -> String {
    "all".into()
}

/// The Online members whose instances Incus could not read, by name. Incus waits a while for each
/// member's part of the list and then answers without it: such an instance is listed, but its
/// state and labels are unknown. A member that is not Online is not named: its instances are
/// known to be out of reach.
pub fn silent_members(members: &[ClusterMember], instances: &[Instance]) -> Vec<String> {
    members
        .iter()
        .filter(|m| m.status == "Online")
        .filter(|m| {
            instances
                .iter()
                .any(|i| i.unreachable && i.location == m.name)
        })
        .map(|m| m.name.clone())
        .collect()
}

/// Observed state of one Incus instance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "utoipa", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct Instance {
    /// The instance's name.
    pub name: String,
    /// The Incus project it is in.
    pub project: String,
    /// `container`, `virtual-machine`, or `unknown`.
    pub kind: InstanceKind,
    /// Its status as Incus reports it, for example `Running`, `Stopped` or `Error`.
    pub status: String,
    /// The member it runs on; empty on a standalone server.
    pub location: String,
    /// Its architecture, as Incus names it.
    pub architecture: String,
    /// Its description in Incus.
    pub description: String,
    /// Carries Apelora's ownership marker: only these can be stopped or deleted through Apelora.
    #[serde(default)]
    pub managed: bool,
    /// The application and module this instance was deployed for (Apelora's labels).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<Owner>,
    /// What Incus does with it when its member is evacuated (`cluster.evacuate`, with
    /// profiles applied); `None`: Incus's default, `auto`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evacuate: Option<String>,
    /// Incus cannot report its configuration because its member is unreachable, so its
    /// labels (and `managed`, `owner`) are unknown, not absent.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unreachable: bool,
    /// The resource limits set on the instance itself (`limits.cpu`, `limits.cpu.allowance`,
    /// `limits.memory`), as Incus reports them; no other keys.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub limits: std::collections::BTreeMap<String, String>,
    /// What the instance was built from ([`SPEC_KEY`], [`plan::spec_fingerprint`]); `None` for an
    /// instance created before Apelora recorded it. Read by the planner, not part of the API.
    #[serde(skip)]
    pub built_from: Option<String>,
    /// The packages Apelora has installed in it ([`packages::PACKAGES_KEY`]). Read by the
    /// planner, not part of the API.
    #[serde(skip)]
    pub packages: Vec<String>,
    /// The member it was moved away from when that member was evacuated
    /// (`volatile.evacuate.origin`); restoring the member moves it back. Not part of the API.
    #[serde(skip)]
    pub evacuated_from: Option<String>,
    /// The networks its network cards are on, with profiles applied. Read by the planner, not
    /// part of the API.
    #[serde(skip)]
    pub networks: Vec<String>,
}

/// Instance config key with what an instance was built from ([`plan::spec_fingerprint`]),
/// written when it is created.
pub const SPEC_KEY: &str = "user.apelora.spec";

/// Instance config keys Apelora writes so an instance can be traced back to the application
/// and the module (a node in the Studio design) it was deployed for.
pub const APPLICATION_KEY: &str = "user.apelora.application";
pub const MODULE_KEY: &str = "user.apelora.module";
/// The key instances, load balancers and volumes carried before "appliance" was renamed
/// "module" (ADR 0006). Read, never written.
pub const LEGACY_MODULE_KEY: &str = "user.apelora.appliance";

/// The module label of an Incus object, under its current or its earlier key.
pub fn module_label(config: &std::collections::BTreeMap<String, String>) -> Option<&String> {
    config
        .get(MODULE_KEY)
        .or_else(|| config.get(LEGACY_MODULE_KEY))
}
/// 1-based replica number of the instance within its module.
pub const REPLICA_KEY: &str = "user.apelora.replica";

fn first_replica() -> u8 {
    1
}

/// The application and module an instance belongs to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "utoipa", derive(utoipa::ToSchema))]
pub struct Owner {
    /// The application's name.
    pub application: String,
    /// The module's id in the design.
    #[serde(alias = "appliance")]
    pub module: String,
    /// The replica number, from 1.
    #[serde(default = "first_replica")]
    pub replica: u8,
}

impl Owner {
    pub fn validate(&self) -> Result<(), String> {
        for (what, v) in [("application", &self.application), ("module", &self.module)] {
            if !is_valid_name(v) {
                return Err(format!("invalid {what} name {v:?}"));
            }
        }
        if !(1..=plan::MAX_REPLICAS).contains(&self.replica) {
            return Err(format!("invalid replica number {}", self.replica));
        }
        Ok(())
    }
}

/// An Incus project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "utoipa", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct Project {
    /// The project's name in Incus.
    pub name: String,
    /// Its description in Incus.
    pub description: String,
    /// `restricted=true`: the project limits what its instances may do.
    pub restricted: bool,
}

/// A network as Incus reports it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "utoipa", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct Network {
    /// The network's name.
    pub name: String,
    /// The Incus project it is in.
    pub project: String,
    /// Its type, for example `bridge`, `ovn` or `physical`.
    pub kind: String,
    /// True when Incus manages it; false for a host interface Incus only lists.
    pub managed: bool,
    /// Its status as Incus reports it, for example `Created`.
    pub status: String,
    /// Its description in Incus.
    pub description: String,
    /// Cluster members it is created on; empty when not per member (or unknown).
    #[serde(default)]
    pub locations: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "utoipa", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct StoragePool {
    pub name: String,
    pub driver: String,
    pub status: String,
    pub description: String,
    /// Cluster members it is created on; empty when unknown.
    #[serde(default)]
    pub locations: Vec<String>,
}

/// Facts about the Incus server the adapter is talking to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "utoipa", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct ServerInfo {
    /// The Incus API version, for example `1.0`.
    pub api_version: String,
    /// `None` when unknown (e.g. the mock provider).
    #[cfg_attr(feature = "utoipa", schema(required = true))]
    pub server_version: Option<String>,
    /// `None` when unknown (e.g. the mock provider).
    #[cfg_attr(feature = "utoipa", schema(required = true))]
    pub kernel_version: Option<String>,
    /// The API extensions the server supports.
    pub api_extensions: Vec<String>,
    /// Architectures this server can run (`environment.architectures`); empty when unknown.
    #[serde(default)]
    pub architectures: Vec<String>,
    /// The name of the server that answered (`environment.server_name`): in a cluster, the
    /// member Apelora's requests reach. `None` when unknown.
    #[serde(default)]
    #[cfg_attr(feature = "utoipa", schema(required = true))]
    pub server_name: Option<String>,
    /// True when the server is part of a cluster.
    pub clustered: bool,
    /// How Apelora is authenticated, as Incus reports it: `trusted` when its certificate is
    /// accepted.
    pub auth: String,
}

/// Instance config key Apelora sets on every instance it creates. Apelora only changes or
/// deletes instances that carry it with the value `true`; everything else is left untouched.
pub const MANAGED_KEY: &str = "user.apelora.managed";

/// Whether `name` is a valid Incus instance or project name as Apelora uses them: 1–63
/// characters of ASCII letters, digits and `-`, starting with a letter and not ending with
/// `-`. Stricter than Incus where convenient, so a name can never inject into an API path.
pub fn is_valid_name(name: &str) -> bool {
    let b = name.as_bytes();
    (1..=63).contains(&b.len())
        && b[0].is_ascii_alphabetic()
        && b[b.len() - 1] != b'-'
        && b.iter().all(|c| c.is_ascii_alphanumeric() || *c == b'-')
}

/// How Incus fetches an image.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "utoipa", derive(utoipa::ToSchema))]
#[serde(rename_all = "kebab-case")]
pub enum ImageProtocol {
    /// System-container and VM images from a simplestreams image server.
    Simplestreams,
    /// Application containers from an OCI registry (needs the `instance_oci` API extension).
    Oci,
}

/// Most characters of an image server's address, and of an image alias, in a caller's spec.
const MAX_IMAGE_ADDRESS: usize = 200;

/// Where an instance's root image comes from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "utoipa", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct ImageSource {
    /// `simplestreams` for system-container and virtual-machine images, `oci` for application
    /// containers.
    pub protocol: ImageProtocol,
    /// Image server URL, e.g. a simplestreams server or an OCI registry.
    pub server: String,
    /// Alias such as `debian/13` or, for OCI, `repository:tag`. Pin an OCI image by digest:
    /// `repository@sha256:<64 hex digits>`.
    pub alias: String,
    /// Pins a simplestreams image: the full SHA-256 fingerprint Incus gives it. The instance
    /// must then be built from exactly this image.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fingerprint: Option<String>,
}

/// Architecture names as Incus reports them.
pub const ARCHITECTURES: &[&str] = &[
    "i686",
    "x86_64",
    "armv6l",
    "armv7l",
    "armv8l",
    "aarch64",
    "ppc",
    "ppc64",
    "ppc64le",
    "s390x",
    "mips",
    "mips64",
    "riscv32",
    "riscv64",
    "loongarch64",
];

fn is_sha256_hex(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

/// An instance Apelora should create. Apelora's ownership marker is added on creation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "utoipa", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct InstanceSpec {
    /// The Incus project to create it in.
    pub project: String,
    /// The instance's name: 1 to 63 letters, digits and hyphens, starting with a letter.
    pub name: String,
    /// `container` (system or OCI) or `virtual-machine`.
    pub kind: InstanceKind,
    /// The image it is built from.
    pub source: ImageSource,
    /// Profiles to apply, in order; empty applies the project's `default` profile. A caller may
    /// name only `default`.
    #[serde(default)]
    pub profiles: Vec<String>,
    /// Extra instance config; keys under `user.apelora.` are reserved.
    #[serde(default)]
    pub config: std::collections::BTreeMap<String, String>,
    /// Start the instance once created.
    #[serde(default)]
    pub start: bool,
    /// Architectures the image is known to run on, as Incus names them (`x86_64`, `aarch64`, …);
    /// empty allows any.
    /// Checked against the cluster before creating and against the instance Incus created. With a
    /// fingerprint, the image's own architecture must be one of them, or the request is refused
    /// with `image_architecture_mismatch`; empty, the image's own is used.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub architectures: Vec<String>,
    /// Set by the control plane when the instance is part of an application deployment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<Owner>,
    /// Set by the control plane when the application's connections are enforced: the NIC
    /// joins the application's network with its own ACL (unmatched traffic rejected).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network: Option<network::NetworkAttachment>,
    /// Persistent volumes, each created for this instance on the member it runs on.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub volumes: Vec<storage::VolumeMount>,
    /// The pool of the root disk when it is not the one the project's profile gives: the shared
    /// pool for a module that restarts on another member after a failure. Set by the
    /// control plane from the module's volume classes, never by a caller.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_pool: Option<String>,
    /// Secrets of the application this instance gets as files in `/etc/apelora/secrets`, written
    /// before it starts. Containers of an application only.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub secrets: Vec<secrets::SecretFile>,
    /// Extra packages, by name, that Apelora installs inside the running instance with its
    /// distribution's package manager. System containers and virtual machines only. Packages
    /// are only added: one left out later stays until the instance is rebuilt.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub packages: Vec<String>,
}

impl InstanceSpec {
    /// Checks names, kind and config before anything is sent to Incus.
    pub fn validate(&self) -> Result<(), String> {
        if !is_valid_name(&self.project) {
            return Err(format!("invalid project name {:?}", self.project));
        }
        if !is_valid_name(&self.name) {
            return Err(format!("invalid instance name {:?}", self.name));
        }
        if self.kind == InstanceKind::Unknown {
            return Err("kind must be container or virtual-machine".into());
        }
        if self.source.protocol == ImageProtocol::Oci && self.kind != InstanceKind::Container {
            return Err("OCI images run only as containers".into());
        }
        if !self.source.server.starts_with("https://") {
            return Err("the image server must use https://".into());
        }
        if self.source.alias.is_empty() {
            return Err("an image alias is required".into());
        }
        if let Some(fp) = &self.source.fingerprint {
            if self.source.protocol != ImageProtocol::Simplestreams {
                return Err("pin an OCI image with a digest in the alias (name@sha256:…)".into());
            }
            if !is_sha256_hex(fp) {
                return Err("the image fingerprint must be 64 lowercase hex digits".into());
            }
            if self.architectures.len() > 1 {
                return Err("a fingerprint pins one image, which has one architecture".into());
            }
        }
        if let Some((_, digest)) = self.source.alias.split_once('@') {
            let pinned = self.source.protocol == ImageProtocol::Oci
                && digest.strip_prefix("sha256:").is_some_and(is_sha256_hex);
            if !pinned {
                return Err(
                    "an image digest must be @sha256:<64 lowercase hex digits> (OCI only)".into(),
                );
            }
        }
        if let Some(a) = self
            .architectures
            .iter()
            .find(|a| !ARCHITECTURES.contains(&a.as_str()))
        {
            return Err(format!("unknown architecture {a:?}"));
        }
        if let Some(o) = &self.owner {
            o.validate()?;
        }
        if let Some(n) = &self.network
            && let Some(bad) = [&n.network, &n.acl, &n.uplink]
                .into_iter()
                .find(|v| !is_valid_name(v))
        {
            return Err(format!("invalid network attachment name {bad:?}"));
        }
        if let Some(k) = self.config.keys().find(|k| k.starts_with("user.apelora.")) {
            return Err(format!("config key {k} is reserved for Apelora"));
        }
        if let Some(p) = &self.root_pool
            && !is_valid_name(p)
        {
            return Err(format!("invalid root disk pool name {p:?}"));
        }
        packages::validate(self)?;
        storage::validate_volumes(&self.name, self.kind, &self.volumes)?;
        secrets::validate_files(self.kind, &self.secrets, &self.volumes)
    }

    /// The architectures to place the instance by, given `image`: the architecture of the image
    /// it pins, when Incus or the image server says (issue #84). A pin whose image is built for
    /// none of the declared architectures is refused (`Err`, the same words the control plane
    /// answers with as `image_architecture_mismatch`); a pin with none declared takes the
    /// image's. Unpinned, or with the image's architecture unknown, the declared ones stand.
    pub fn placement_architectures(&self, image: Option<&str>) -> Result<Vec<String>, String> {
        match (image, &self.source.fingerprint) {
            (Some(a), Some(fp)) if !self.architectures.is_empty() => {
                if self.architectures.iter().any(|d| d == a) {
                    Ok(self.architectures.clone())
                } else {
                    Err(format!(
                        "image {fp} is built for {a}, not for the declared {}; nothing was created",
                        self.architectures.join(", ")
                    ))
                }
            }
            (Some(a), Some(_)) => Ok(vec![a.to_owned()]),
            _ => Ok(self.architectures.clone()),
        }
    }

    /// [`validate`](Self::validate), plus what only Apelora may set: a caller's spec must not
    /// carry Apelora's discovery variables (`environment.APELORA_*`, ADR 0004), the owner labels,
    /// the network attachment, a root disk pool or volume pools. The application path checks the
    /// spec Apelora will create with the caller's own `owner` put back (see `applications::check`).
    pub fn validate_from_caller(&self) -> Result<(), String> {
        self.validate()?;
        // Limits of the designer's own schema. A sign-in in the address would be stored and shown
        // with it. Not in `validate`: the worker checks what is deployed already with that.
        if self.source.server.len() > MAX_IMAGE_ADDRESS
            || self.source.alias.len() > MAX_IMAGE_ADDRESS
        {
            return Err(format!(
                "the image server and the image alias have at most {MAX_IMAGE_ADDRESS} characters each"
            ));
        }
        if self.source.server.contains('@') {
            return Err(
                "the image server must not contain a sign-in; an administrator adds an account for the registry instead"
                    .into(),
            );
        }
        // A profile can carry any config or device, so naming another one would get around the
        // allow-list below in a project that does not restrict them. Apelora's runtimes name
        // none (the adapter then applies `default`).
        if !(self.profiles.is_empty() || self.profiles == ["default"]) {
            return Err(format!(
                "profiles {:?}: an instance gets its project's default profile only (leave profiles out)",
                self.profiles
            ));
        }
        if self.owner.is_some() {
            return Err(
                "the owner labels (owner) are set by Apelora when an application is deployed"
                    .into(),
            );
        }
        if self.network.is_some() {
            return Err(
                "the network attachment (network) is set by Apelora from the application's connections"
                    .into(),
            );
        }
        if let Some(k) = self
            .config
            .keys()
            .find(|k| k.starts_with("environment.APELORA_"))
        {
            return Err(format!("config key {k} is reserved for Apelora"));
        }
        if self.config.contains_key("oci.entrypoint") && self.source.protocol != ImageProtocol::Oci
        {
            return Err(
                "config key oci.entrypoint is only for an image from an OCI registry".into(),
            );
        }
        if let Some((k, v)) = self
            .config
            .iter()
            .find(|(k, v)| !caller_config_allowed(k, v))
        {
            return Err(format!(
                "config key {k} (value {v:?}) is not one Apelora passes to Incus; a caller may set \
                 limits.cpu, limits.cpu.allowance, limits.memory, migration.stateful, \
                 cluster.evacuate, oci.entrypoint, environment.<NAME> and user.<key>"
            ));
        }
        if let Some(v) = self.volumes.iter().find(|v| v.pool.is_some()) {
            return Err(format!(
                "volume {}: the pool is chosen by Apelora from the volume class",
                v.name
            ));
        }
        if self.root_pool.is_some() {
            return Err(
                "the root disk's pool is chosen by Apelora from the volume classes (rootPool)"
                    .into(),
            );
        }
        if let Some(s) = self.secrets.iter().find(|s| s.version.is_some()) {
            return Err(format!(
                "the secret file {}: its version is set by Apelora when the application is deployed",
                s.file
            ));
        }
        Ok(())
    }
}

/// Whether `key` is one a design sets on its instances (the families
/// [`caller_config_allowed`] accepts, without Apelora's own `user.apelora.*` labels): applying a
/// design's settings to an existing instance sets these and removes the ones it no longer has.
pub fn design_setting(key: &str) -> bool {
    matches!(
        key,
        "limits.cpu"
            | "limits.cpu.allowance"
            | "limits.memory"
            | "migration.stateful"
            | "cluster.evacuate"
            | "oci.entrypoint"
    ) || key.starts_with("environment.")
        || (key.starts_with("user.") && !key.starts_with("user.apelora."))
}

/// Whether a caller may put `key = value` into an instance's Incus config. An allow-list, so
/// that a key which lets an instance reach its host (`security.*`, `raw.*`, `linux.*`, kernel
/// limits) is refused by Apelora even when the project is not restricted (preflight only warns).
fn caller_config_allowed(key: &str, value: &str) -> bool {
    let plain = value.len() <= 4096 && !value.chars().any(char::is_control);
    let token = |s: &str, first: fn(char) -> bool, rest: fn(char) -> bool, max: usize| {
        let mut c = s.chars();
        s.len() <= max && c.next().is_some_and(first) && c.all(rest)
    };
    match key {
        "limits.cpu" | "limits.cpu.allowance" | "limits.memory" => plain && value.len() <= 32,
        "migration.stateful" => matches!(value, "true" | "false"),
        "cluster.evacuate" => matches!(value, "auto" | "live-migrate" | "migrate" | "stop"),
        // The command an OCI image starts with: it runs inside the container, as the image's own
        // command would, so it reaches nothing the image could not.
        "oci.entrypoint" => plain && !value.trim().is_empty(),
        _ => {
            if let Some(name) = key.strip_prefix("environment.") {
                plain
                    && token(
                        name,
                        |c| c.is_ascii_uppercase() || c == '_',
                        |c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_',
                        128,
                    )
            } else if let Some(name) = key.strip_prefix("user.") {
                plain
                    && token(
                        name,
                        |c| c.is_ascii_lowercase() || c.is_ascii_digit(),
                        |c| c.is_ascii_lowercase() || c.is_ascii_digit() || "._-".contains(c),
                        64,
                    )
            } else {
                false
            }
        }
    }
}

/// A single-use token that lets one new server join the Incus cluster. It carries a secret:
/// it is shown once to the administrator who asked for it and never stored or logged.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "utoipa", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct JoinToken {
    /// Name the new member must join with.
    pub member_name: String,
    /// When Incus stops accepting it (RFC 3339, as Incus reports it).
    pub expires_at: String,
    /// The token to give `incus admin init` on the new server.
    pub token: String,
}

impl std::fmt::Debug for JoinToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("JoinToken")
            .field("member_name", &self.member_name)
            .field("expires_at", &self.expires_at)
            .field("token", &"<redacted>")
            .finish()
    }
}

/// A join token that has been issued and not yet used, revoked or expired (no secret).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "utoipa", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct PendingJoin {
    /// The name the new member will join under.
    pub member_name: String,
    /// RFC 3339, as Incus reports it.
    pub expires_at: String,
}

/// A state change Apelora can request for one of its instances.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "utoipa", derive(utoipa::ToSchema))]
#[serde(rename_all = "kebab-case")]
pub enum InstanceAction {
    Start,
    Stop,
    /// Stop and start again (a running instance) in one Incus operation.
    Restart,
}

impl InstanceAction {
    pub fn as_str(self) -> &'static str {
        match self {
            InstanceAction::Start => "start",
            InstanceAction::Stop => "stop",
            InstanceAction::Restart => "restart",
        }
    }

    /// The Incus status an instance has once the action has taken effect.
    pub fn target_status(self) -> &'static str {
        match self {
            InstanceAction::Start | InstanceAction::Restart => "Running",
            InstanceAction::Stop => "Stopped",
        }
    }
}

/// Who may do what. Every API route names the permission it needs; roles map to permissions
/// here and nowhere else.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "utoipa", derive(utoipa::ToSchema))]
#[serde(rename_all = "kebab-case")]
pub enum Role {
    /// Manages the platform: members, networks, storage, tokens.
    FabricAdmin,
    /// Runs workloads: deploys and operates applications.
    Operator,
    /// Designs applications in Studio; cannot change infrastructure.
    StudioDesigner,
    /// Reads everything, changes nothing.
    Auditor,
}

/// A coarse permission of the older role model, kept for API tokens created with a role.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "utoipa", derive(utoipa::ToSchema))]
#[serde(rename_all = "kebab-case")]
pub enum Permission {
    ReadInventory,
    ReadAudit,
    ManageTokens,
    ManageInfrastructure,
    DesignApplications,
    Deploy,
}

impl Role {
    pub const ALL: [Role; 4] = [
        Role::FabricAdmin,
        Role::Operator,
        Role::StudioDesigner,
        Role::Auditor,
    ];

    pub fn allows(self, p: Permission) -> bool {
        use Permission::*;
        match self {
            Role::FabricAdmin => true,
            Role::Operator => matches!(p, ReadInventory | DesignApplications | Deploy),
            Role::StudioDesigner => matches!(p, ReadInventory | DesignApplications),
            Role::Auditor => matches!(p, ReadInventory | ReadAudit),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Role::FabricAdmin => "fabric-admin",
            Role::Operator => "operator",
            Role::StudioDesigner => "studio-designer",
            Role::Auditor => "auditor",
        }
    }

    /// A legacy role by its own name. A built-in role key is not one: a token named by a
    /// built-in role key holds that built-in role, whose reach differs from the legacy role of
    /// the same family (`TokenRole` in the control plane).
    pub fn parse(s: &str) -> Option<Role> {
        Role::ALL.into_iter().find(|r| r.as_str() == s)
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn a_release_build_reports_its_tag_and_any_other_build_says_dev() {
        assert_eq!(
            super::build_version(Some("0.1.0-alpha.13")),
            "0.1.0-alpha.13"
        );
        let dev = concat!(env!("CARGO_PKG_VERSION"), "-dev");
        assert_eq!(super::build_version(None), dev);
        assert_eq!(super::build_version(Some("")), dev);
        match option_env!("APELORA_VERSION") {
            Some(v) if !v.is_empty() => assert_eq!(super::VERSION, v),
            _ => assert_eq!(super::VERSION, dev),
        }
    }

    #[test]
    fn the_module_label_is_read_under_its_current_and_its_earlier_key() {
        let config =
            |k: &str| std::collections::BTreeMap::from([(k.to_owned(), "web-01".to_owned())]);
        assert_eq!(
            module_label(&config(MODULE_KEY)).map(String::as_str),
            Some("web-01")
        );
        assert_eq!(
            module_label(&config(LEGACY_MODULE_KEY)).map(String::as_str),
            Some("web-01")
        );
        assert_eq!(module_label(&config("user.other")), None);
    }

    #[test]
    fn documents_and_requests_written_before_the_rename_still_read() {
        let owner: Owner =
            serde_json::from_str(r#"{"application":"shop","appliance":"web-01","replica":2}"#)
                .expect("old owner");
        assert_eq!(owner.module, "web-01");
        let new = serde_json::to_value(&owner).expect("json");
        assert_eq!(new["module"], "web-01");
        assert!(new.get("appliance").is_none());
    }
    #[test]
    fn roles_follow_least_privilege() {
        use super::{Permission::*, Role};
        assert!(Role::FabricAdmin.allows(ManageTokens));
        assert!(!Role::Operator.allows(ManageInfrastructure));
        assert!(
            !Role::StudioDesigner.allows(Deploy),
            "designers cannot change running infrastructure"
        );
        assert!(Role::Auditor.allows(ReadAudit) && !Role::Auditor.allows(DesignApplications));
        for r in Role::ALL {
            assert!(r.allows(ReadInventory));
            assert_eq!(Role::parse(r.as_str()), Some(r));
        }
        assert_eq!(Role::parse("root"), None);
        // Built-in role keys are not legacy names: an alias would give a token the wider
        // legacy reach.
        for key in [
            "fabric-administrator",
            "application-operator",
            "application-designer",
            "viewer",
        ] {
            assert_eq!(Role::parse(key), None, "{key}");
        }
    }

    use super::*;

    fn json<T: Serialize>(v: T) -> String {
        serde_json::to_string(&v).expect("serialisable")
    }

    #[test]
    fn runtime_names_match_the_catalog_spelling() {
        assert_eq!(
            json(Runtime::IncusSystemContainer),
            "\"incus-system-container\""
        );
        assert_eq!(json(Runtime::IncusOciContainer), "\"incus-oci-container\"");
        assert_eq!(json(Runtime::IncusVm), "\"incus-vm\"");
        assert!(!Runtime::Composite.is_incus_instance());
        assert!(Runtime::IncusVm.is_incus_instance());
    }

    #[test]
    fn names_are_safe_for_api_paths() {
        for ok in ["web", "web-01", "a", &"a".repeat(63)] {
            assert!(is_valid_name(ok), "{ok}");
        }
        for bad in [
            "",
            "1web",
            "-web",
            "web-",
            "web_01",
            "web/../x",
            "web?x",
            "wéb",
            &"a".repeat(64),
        ] {
            assert!(!is_valid_name(bad), "{bad}");
        }
    }

    fn spec() -> InstanceSpec {
        InstanceSpec {
            project: "apelora".into(),
            name: "web-01".into(),
            kind: InstanceKind::Container,
            source: ImageSource {
                protocol: ImageProtocol::Oci,
                server: "https://registry.example".into(),
                alias: "nginx:1.29".into(),
                fingerprint: None,
            },
            profiles: vec!["default".into()],
            config: Default::default(),
            start: true,
            architectures: vec![],
            owner: None,
            network: None,
            volumes: Vec::new(),
            root_pool: None,
            secrets: Vec::new(),
            packages: Vec::new(),
        }
    }

    #[test]
    fn instance_specs_are_validated_before_reaching_incus() {
        assert_eq!(spec().validate(), Ok(()));
        let vm_oci = InstanceSpec {
            kind: InstanceKind::VirtualMachine,
            ..spec()
        };
        assert!(vm_oci.validate().is_err());
        let http = InstanceSpec {
            source: ImageSource {
                server: "http://x".into(),
                ..spec().source
            },
            ..spec()
        };
        assert!(http.validate().is_err());
        let mut reserved = spec();
        reserved.config.insert(MANAGED_KEY.into(), "false".into());
        assert!(
            reserved
                .validate()
                .expect_err("reserved key")
                .contains("reserved")
        );
        assert!(
            InstanceSpec {
                project: "a/b".into(),
                ..spec()
            }
            .validate()
            .is_err()
        );
    }

    #[test]
    fn a_callers_image_address_is_short_and_holds_no_sign_in() {
        let with = |server: &str, alias: &str| InstanceSpec {
            source: ImageSource {
                server: server.into(),
                alias: alias.into(),
                ..spec().source
            },
            ..spec()
        };
        let long = "a".repeat(200);
        let ok = with(&format!("https://{}", &long[8..]), &long);
        assert_eq!(ok.validate_from_caller(), Ok(()));
        for (server, alias, why) in [
            (format!("https://{long}"), "shop", "at most 200"),
            (
                "https://ghcr.io".to_owned(),
                &*format!("{long}a"),
                "at most 200",
            ),
            ("https://ada:x@ghcr.io".to_owned(), "shop", "sign-in"),
        ] {
            let spec = with(&server, alias);
            assert!(spec.validate_from_caller().expect_err(why).contains(why));
            assert_eq!(
                spec.validate(),
                Ok(()),
                "what is deployed already still works"
            );
        }
    }

    #[test]
    fn a_caller_may_set_only_the_instance_config_keys_apelora_passes_on() {
        let with = |pairs: &[(&str, &str)]| InstanceSpec {
            config: pairs
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect(),
            ..spec()
        };
        // What the Studio sends (resources, live migration, deploy-time fields) and plain
        // environment and user keys.
        let studio = with(&[
            ("limits.cpu", "2"),
            ("limits.cpu.allowance", "50%"),
            ("limits.memory", "512MiB"),
            ("migration.stateful", "true"),
            ("cluster.evacuate", "live-migrate"),
            ("environment.SETUP_SERVER_NAME", "shop.example.org"),
            ("environment.SECRET_DB_PASSWORD", "db-password"),
            ("environment.LOG_LEVEL", "info"),
            ("user.team", "web"),
        ]);
        assert_eq!(studio.validate_from_caller(), Ok(()));
        // Keys that would let an instance reach its host, whatever the project allows.
        for (k, v) in [
            ("security.privileged", "true"),
            ("security.nesting", "true"),
            ("security.syscalls.intercept.mount", "true"),
            ("raw.lxc", "lxc.apparmor.profile=unconfined"),
            ("raw.idmap", "both 0 0"),
            ("raw.qemu", "-device x"),
            ("linux.kernel_modules", "overlay"),
            ("limits.kernel.nofile", "1"),
            ("boot.host_shutdown_timeout", "1"),
            ("cluster.evacuate", "stop; reboot"),
            ("migration.stateful", "yes please"),
            ("environment.lower_case", "x"),
            ("environment.", "x"),
            ("user.", "x"),
            ("unknown", "x"),
        ] {
            let err = with(&[(k, v)]).validate_from_caller().expect_err(k);
            assert!(err.contains(k), "{k}: {err}");
        }
        // An OCI image's command with the module's settings as arguments; it runs inside the
        // container, like the image's own command, and only for an OCI image.
        let command = (
            "oci.entrypoint",
            "docker-entrypoint.sh valkey-server --maxmemory 512mb",
        );
        assert_eq!(with(&[command]).validate_from_caller(), Ok(()));
        let system = InstanceSpec {
            source: ImageSource {
                protocol: ImageProtocol::Simplestreams,
                ..spec().source
            },
            ..with(&[command])
        };
        assert!(
            system
                .validate_from_caller()
                .expect_err("not OCI")
                .contains("oci.entrypoint")
        );
        assert!(
            with(&[("oci.entrypoint", "valkey-server\n--port 1")])
                .validate_from_caller()
                .is_err()
        );
        // Apelora's own keys stay reserved.
        assert!(
            with(&[("environment.APELORA_SERVICE_DB", "10.0.0.1")])
                .validate_from_caller()
                .is_err()
        );
    }

    #[test]
    fn a_caller_cannot_set_what_only_apelora_sets() {
        let owner = InstanceSpec {
            owner: Some(Owner {
                application: "shop".into(),
                module: "web-01".into(),
                replica: 1,
            }),
            ..spec()
        };
        assert_eq!(
            owner.validate(),
            Ok(()),
            "Apelora's own specs carry an owner"
        );
        assert!(
            owner
                .validate_from_caller()
                .is_err_and(|e| e.contains("owner"))
        );
        let network = InstanceSpec {
            network: Some(network::NetworkAttachment {
                network: "apl-shop".into(),
                acl: "apl-shop-web-01".into(),
                uplink: "incusbr0".into(),
            }),
            ..spec()
        };
        assert_eq!(network.validate(), Ok(()));
        assert!(
            network
                .validate_from_caller()
                .is_err_and(|e| e.contains("network"))
        );
        let root = InstanceSpec {
            root_pool: Some("shared".into()),
            ..spec()
        };
        assert!(
            root.validate_from_caller()
                .is_err_and(|e| e.contains("rootPool"))
        );
        assert_eq!(spec().validate_from_caller(), Ok(()));
    }

    #[test]
    fn a_caller_applies_only_the_projects_default_profile() {
        // A profile can carry any config or device (privileged, raw.lxc, a host path), so naming
        // one would get around the config allow-list in a project that does not restrict them.
        for profiles in [vec![], vec!["default".to_owned()]] {
            let s = InstanceSpec { profiles, ..spec() };
            assert_eq!(s.validate_from_caller(), Ok(()));
        }
        for profiles in [
            vec!["privileged".to_owned()],
            vec!["default".to_owned(), "host-gpu".to_owned()],
            vec!["default".to_owned(), "default".to_owned()],
            vec!["../default".to_owned()],
            vec![String::new()],
        ] {
            let s = InstanceSpec {
                profiles: profiles.clone(),
                ..spec()
            };
            assert!(
                s.validate_from_caller()
                    .is_err_and(|e| e.contains("profile")),
                "{profiles:?}"
            );
        }
    }

    #[test]
    fn images_are_pinned_by_fingerprint_or_digest() {
        let hex = "ab".repeat(32);
        let with = |protocol, alias: &str, fingerprint: Option<&str>, arch: &[&str]| {
            InstanceSpec {
                source: ImageSource {
                    protocol,
                    server: "https://images.example".into(),
                    alias: alias.into(),
                    fingerprint: fingerprint.map(str::to_owned),
                },
                architectures: arch.iter().map(|a| (*a).to_owned()).collect(),
                ..spec()
            }
            .validate()
        };
        use ImageProtocol::{Oci, Simplestreams};
        assert_eq!(
            with(Simplestreams, "debian/13", Some(&hex), &["aarch64"]),
            Ok(())
        );
        assert_eq!(
            with(
                Oci,
                "library/nginx:1.29",
                None,
                &["aarch64", "x86_64", "loongarch64"]
            ),
            Ok(())
        );
        assert_eq!(
            with(Oci, &format!("library/nginx@sha256:{hex}"), None, &[]),
            Ok(())
        );
        for bad in [
            with(Oci, "nginx:1.29", Some(&hex), &[]),
            with(Simplestreams, "debian/13", Some(&hex.to_uppercase()), &[]),
            with(Simplestreams, "debian/13", Some("abc"), &[]),
            with(Oci, "library/nginx@sha256:abc", None, &[]),
            with(Oci, &format!("library/nginx@md5:{hex}"), None, &[]),
            with(Simplestreams, &format!("debian@sha256:{hex}"), None, &[]),
            with(Simplestreams, "debian/13", None, &["amd64"]),
            with(
                Simplestreams,
                "debian/13",
                Some(&hex),
                &["aarch64", "x86_64"],
            ),
        ] {
            assert!(bad.is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_pin_is_placed_by_its_images_own_architecture() {
        let fp = "ab".repeat(32);
        let pinned = |arch: &[&str]| InstanceSpec {
            source: ImageSource {
                protocol: ImageProtocol::Simplestreams,
                server: "https://images.example".into(),
                alias: "debian/13".into(),
                fingerprint: Some(fp.clone()),
            },
            architectures: arch.iter().map(|a| (*a).to_owned()).collect(),
            ..spec()
        };
        let arm = vec!["aarch64".to_owned()];
        assert_eq!(
            pinned(&["aarch64"]).placement_architectures(Some("x86_64")),
            Err(format!(
                "image {fp} is built for x86_64, not for the declared aarch64; nothing was created"
            ))
        );
        assert_eq!(
            pinned(&["aarch64"]).placement_architectures(Some("aarch64")),
            Ok(arm.clone())
        );
        assert_eq!(
            pinned(&[]).placement_architectures(Some("aarch64")),
            Ok(arm.clone())
        );
        assert_eq!(
            pinned(&["aarch64"]).placement_architectures(None),
            Ok(arm.clone())
        );
        assert_eq!(pinned(&[]).placement_architectures(None), Ok(vec![]));
        // Unpinned: the image is not known by fingerprint, whatever is passed.
        assert_eq!(spec().placement_architectures(Some("x86_64")), Ok(vec![]));
    }

    #[test]
    fn join_tokens_never_show_their_secret_in_debug_output() {
        let t = JoinToken {
            member_name: "m2".into(),
            expires_at: "2026-10-20T03:00:00Z".into(),
            token: "c2VjcmV0".into(),
        };
        let shown = format!("{t:?}");
        assert!(shown.contains("m2") && shown.contains("<redacted>"));
        assert!(!shown.contains("c2VjcmV0"));
    }

    #[test]
    fn evidence_labels_are_the_reporting_labels() {
        assert_eq!(json(Evidence::MockVerified), "\"MOCK_VERIFIED\"");
        assert_eq!(json(Evidence::RealIncusTested), "\"REAL_INCUS_TESTED\"");
    }
}
