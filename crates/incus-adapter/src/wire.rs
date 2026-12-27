// SPDX-License-Identifier: AGPL-3.0-only
//! Incus REST wire types (subset), field names as in Incus's own API specification
//! (`doc/rest-api.yaml` at the pinned release). Unknown fields are ignored and missing
//! fields default, so newer servers with extra fields still parse.

use std::collections::BTreeMap;

use serde::Deserialize;

/// Every Incus response is wrapped in this envelope (`type` is sync, async or error).
#[derive(Debug, Deserialize)]
pub(crate) struct Envelope<T> {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub error: String,
    #[serde(default)]
    pub error_code: u16,
    /// For `async` responses: `/1.0/operations/<id>`.
    #[serde(default)]
    pub operation: String,
    pub metadata: Option<T>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct Server {
    pub api_extensions: Vec<String>,
    pub api_version: String,
    pub auth: String,
    pub environment: ServerEnvironment,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct ServerEnvironment {
    pub server_clustered: bool,
    pub server_version: String,
    pub kernel_version: String,
    pub architectures: Vec<String>,
    pub server_name: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct ClusterMember {
    pub server_name: String,
    pub url: String,
    pub roles: Vec<String>,
    pub status: String,
    pub message: String,
    pub architecture: String,
    pub failure_domain: String,
    pub database: bool,
    pub groups: Vec<String>,
    /// `null` from some servers; treated as empty.
    pub config: Option<BTreeMap<String, String>>,
    pub description: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct Instance {
    pub name: String,
    pub project: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub status: String,
    pub location: String,
    pub architecture: String,
    pub description: String,
    /// `null` for an instance on an unreachable member: Incus cannot report its configuration.
    /// A missing field is an empty configuration.
    #[serde(default = "known_config")]
    pub config: Option<BTreeMap<String, String>>,
    #[serde(default = "known_config")]
    pub expanded_config: Option<BTreeMap<String, String>>,
    pub expanded_devices: Option<BTreeMap<String, BTreeMap<String, String>>>,
}

fn known_config() -> Option<BTreeMap<String, String>> {
    Some(BTreeMap::new())
}

/// Any Apelora-owned object (network, ACL, address set): only its config is read.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct Owned {
    pub name: String,
    pub config: BTreeMap<String, String>,
}

/// A network load balancer (`/1.0/networks/<network>/load-balancers/<address>`).
#[derive(Debug, Default, Clone, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub(crate) struct LoadBalancer {
    pub listen_address: String,
    pub description: String,
    pub config: BTreeMap<String, String>,
    pub backends: Vec<LoadBalancerBackend>,
    pub ports: Vec<LoadBalancerPort>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(default)]
pub(crate) struct LoadBalancerBackend {
    pub name: String,
    pub description: String,
    pub target_address: String,
    pub target_port: String,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(default)]
pub(crate) struct LoadBalancerPort {
    pub description: String,
    pub protocol: String,
    pub listen_port: String,
    pub target_backend: Vec<String>,
}

/// `GET /1.0/networks/<network>/load-balancers/<address>/state`.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct LoadBalancerState {
    /// `null` when Incus has no health check to report for the load balancer: then no backend
    /// has an entry, which the supervisor repairs (not a decode error).
    pub backend_health: Option<BTreeMap<String, BackendHealth>>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct BackendHealth {
    pub ports: Vec<BackendPortHealth>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct BackendPortHealth {
    pub status: String,
}

impl LoadBalancer {
    pub fn from_body(body: &serde_json::Value) -> Result<Self, crate::AdapterError> {
        serde_json::from_value(body.clone())
            .map_err(|e| crate::AdapterError::Decode(format!("load balancer body: {e}")))
    }

    /// The fields Apelora sets, in a comparable order (the listen address is the identity).
    pub fn normalised(
        &self,
    ) -> (
        String,
        BTreeMap<String, String>,
        Vec<LoadBalancerBackend>,
        Vec<LoadBalancerPort>,
    ) {
        let mut backends = self.backends.clone();
        backends.sort();
        let mut ports = self.ports.clone();
        for p in &mut ports {
            p.target_backend.sort();
        }
        ports.sort();
        (
            self.description.clone(),
            self.config.clone(),
            backends,
            ports,
        )
    }
}

/// `GET /1.0/instances/<name>/state`: the addresses.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct InstanceStateDetail {
    /// `null` while the instance is stopped.
    pub network: Option<BTreeMap<String, NetworkState>>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct NetworkState {
    /// The device on the member behind this interface; empty for one made inside the instance.
    pub host_name: String,
    pub addresses: Vec<NetworkAddress>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct NetworkAddress {
    pub family: String,
    pub address: String,
    pub scope: String,
}

/// `GET /1.0/images/<fingerprint>`: only its architecture.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct Image {
    pub architecture: String,
}

/// `GET /1.0/instances/<name>`: only what lifecycle decisions need.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct InstanceDetail {
    pub status: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub architecture: String,
    pub config: BTreeMap<String, String>,
    pub location: String,
    /// The instance's own devices (not its profiles').
    pub devices: BTreeMap<String, BTreeMap<String, String>>,
}

/// `GET /1.0/instances/<name>` for the detail page: with the expanded configuration and
/// devices (profiles applied).
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct InstanceFull {
    pub name: String,
    pub project: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub status: String,
    pub location: String,
    pub architecture: String,
    pub description: String,
    pub created_at: String,
    pub last_used_at: String,
    pub profiles: Vec<String>,
    pub config: BTreeMap<String, String>,
    pub expanded_config: BTreeMap<String, String>,
    pub expanded_devices: BTreeMap<String, BTreeMap<String, String>>,
}

/// `GET /1.0/instances/<name>/state`, everything the detail page shows.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct InstanceStateFull {
    pub status: String,
    pub cpu: Option<StateCpu>,
    pub memory: Option<StateMemory>,
    pub disk: Option<BTreeMap<String, StateDisk>>,
    pub network: Option<BTreeMap<String, NetworkStateFull>>,
    pub processes: Option<i64>,
    pub started_at: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct StateCpu {
    pub usage: Option<i64>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct StateMemory {
    pub usage: Option<i64>,
    pub usage_peak: Option<i64>,
    pub total: Option<i64>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct StateDisk {
    pub usage: Option<i64>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct NetworkStateFull {
    pub addresses: Vec<NetworkAddressFull>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct NetworkAddressFull {
    pub family: String,
    pub address: String,
    pub netmask: String,
    pub scope: String,
}

/// `GET /1.0/instances/<name>/snapshots?recursion=1`.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct InstanceSnapshot {
    pub name: String,
    pub created_at: String,
    pub expires_at: String,
    pub stateful: bool,
}

/// A snapshot of a custom volume (`…/volumes/custom/<name>/snapshots/<snapshot>`).
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct VolumeSnapshot {
    pub name: String,
    pub created_at: String,
}

/// A custom storage volume (`/1.0/storage-pools/<pool>/volumes/custom/<name>`).
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct Volume {
    pub name: String,
    pub config: BTreeMap<String, String>,
    pub description: String,
    pub content_type: String,
    pub location: String,
    pub used_by: Vec<String>,
    pub created_at: String,
}

/// A network ACL (`/1.0/network-acls/<name>`). Rule fields Apelora does not write
/// (`icmp_type`, `icmp_code`) are ignored.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct Acl {
    pub name: String,
    pub config: BTreeMap<String, String>,
    pub ingress: Vec<AclRuleWire>,
    pub egress: Vec<AclRuleWire>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct AclRuleWire {
    pub action: String,
    pub source: String,
    pub destination: String,
    pub protocol: String,
    pub destination_port: String,
    /// Empty, or absent, on a rule without one.
    pub source_port: String,
    pub state: String,
    pub description: String,
}

/// A network address set (`/1.0/network-address-sets/<name>`).
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct AddressSet {
    pub name: String,
    pub config: BTreeMap<String, String>,
    pub addresses: Vec<String>,
}

/// One network with its configuration (`/1.0/networks/<name>`).
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct NetworkFull {
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub status: String,
    pub config: BTreeMap<String, String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct Project {
    pub name: String,
    pub description: String,
    pub config: BTreeMap<String, String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct Network {
    pub name: String,
    pub project: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub managed: bool,
    pub status: String,
    pub description: String,
    /// `null` for unmanaged host interfaces.
    pub locations: Option<Vec<String>>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct StoragePool {
    pub name: String,
    pub driver: String,
    pub status: String,
    pub description: String,
    /// `null` for unmanaged host interfaces.
    pub locations: Option<Vec<String>>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct Operation {
    pub id: String,
    pub class: String,
    pub description: String,
    pub status: String,
    pub err: String,
    pub location: String,
    pub may_cancel: bool,
    pub created_at: String,
    pub updated_at: String,
}

/// A cluster join token operation (`class: token`). Its metadata holds the join secret.
#[derive(Default, Deserialize)]
#[serde(default)]
pub(crate) struct TokenOperation {
    pub id: String,
    pub class: String,
    pub status: String,
    pub metadata: Option<JoinTokenMeta>,
}

/// Metadata of a join token operation (`POST /1.0/cluster/members`).
#[derive(Default, Deserialize, serde::Serialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct JoinTokenMeta {
    pub server_name: String,
    pub secret: String,
    pub fingerprint: String,
    pub addresses: Vec<String>,
    pub expires_at: String,
}

/// The token a joining server is given: Incus encodes these fields as JSON, then base64.
#[derive(serde::Serialize)]
pub(crate) struct JoinTokenWire<'a> {
    pub server_name: &'a str,
    pub fingerprint: &'a str,
    pub addresses: &'a [String],
    pub secret: &'a str,
    pub expires_at: &'a str,
}

/// `GET /1.0/operations?recursion=1`: the specification describes a list, while servers have
/// grouped operations by status; accept both.
#[derive(Debug, Deserialize)]
#[serde(untagged)]
pub(crate) enum OperationList<T = Operation> {
    Flat(Vec<T>),
    ByStatus(BTreeMap<String, Vec<T>>),
}

impl<T> OperationList<T> {
    pub fn into_vec(self) -> Vec<T> {
        match self {
            OperationList::Flat(v) => v,
            OperationList::ByStatus(m) => m.into_values().flatten().collect(),
        }
    }
}

/// `GET /1.0/resources` (subset): CPU threads and memory.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct Resources {
    pub cpu: ResourcesCpu,
    pub memory: ResourcesMemory,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct ResourcesCpu {
    pub total: u64,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct ResourcesMemory {
    pub total: u64,
    pub used: u64,
}

/// `GET /1.0/cluster/members/<name>/state`: load, uptime and each pool's space on the member.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct MemberState {
    pub sysinfo: SysInfo,
    pub storage_pools: BTreeMap<String, PoolState>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct SysInfo {
    pub uptime: i64,
    pub load_averages: Vec<f64>,
}

/// `GET /1.0/storage-pools/<name>/resources`, and each pool in a member's state.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct PoolState {
    pub space: PoolSpace,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct PoolSpace {
    pub used: u64,
    pub total: u64,
}

/// `GET /1.0/cluster/groups?recursion=1` (read by the restricted identity on 7.0.1).
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct ClusterGroup {
    pub name: String,
    pub description: String,
    /// `null` for a group without members.
    pub members: Option<Vec<String>>,
}

/// `GET /1.0` as the admin identity sees it: the server configuration. The restricted
/// identity gets an empty `config` (REAL INCUS TESTED read, 7.0.1).
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct ServerConfig {
    pub config: Option<BTreeMap<String, serde_json::Value>>,
}
