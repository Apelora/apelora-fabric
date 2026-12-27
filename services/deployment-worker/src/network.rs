// SPDX-License-Identifier: AGPL-3.0-only
//! `network.sync`: makes an application's network objects match its connections.
//!
//! Idempotent and level-triggered: ensures the application's OVN network and, per module,
//! an ACL and an address set; writes every ACL's rules from the connections (both sides);
//! fills each address set with its instance's current addresses. While an instance has no
//! address yet (still starting) the job retries; until then its set is empty, which denies.
//! When the network has an IPv6 subnet the job also waits for each reachable instance's IPv6
//! address, which arrives after IPv4: a set holding only IPv4 would deny the module's IPv6
//! traffic. If IPv4 has been there for [`IPV6_WAIT`] and IPv6 never arrives (the image ignores
//! router advertisements, or IPv6 is off inside it), the set keeps IPv4 and the sync succeeds.
//!
//! A module behind a service address also gets an egress rule for the reply to the load
//! balancer's health check, which comes from an address of the network's own subnet. The
//! subnet is read once the network exists and service addresses are allocated before the rules
//! are written, so one sync writes the rule and the load balancer.
//!
//! Every module's ACL also allows name lookups (port 53, UDP and TCP) at the network's first
//! resolvers: the addresses the network hands its instances while no resolver module is
//! advertised. They are learned from up to three instances, preferring different modules,
//! and recorded on the network (`user.apelora.dns.upstream`), where the Console reads them too.
//!
//! A replica joining a service address that other replicas already serve (one that moved back
//! after a restore, a substitute, a new replica) goes in only once an instance on another member
//! reaches its port (`rejoin_check`, ADR 0021): OVN's health check runs on the replica's own
//! member and cannot see the path from the others (issue #51). It is held at most
//! [`REJOIN_HOLD`], and the sync retries meanwhile.

use std::collections::{BTreeMap, BTreeSet};
use std::net::IpAddr;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use apelora_domain::Instance;
use apelora_domain::network::{
    Backend, LoadBalancer, SyncRequest, acl_name, health_check_sources, member_at, network_name,
    offline_member_blocking, service_addresses, traffic_blocked_reason,
};
use apelora_domain::plan::{replica_name, slot_instances};
use apelora_incus_adapter::{AdapterError, NetworkObject, ObservedAcl, Provider};
use apelora_persistence::{Outcome, Pool};

/// The payload of a `network.sync` job.
pub type NetworkSync = SyncRequest;

pub fn from_payload(payload: &serde_json::Value) -> Result<NetworkSync, String> {
    let s: NetworkSync =
        serde_json::from_value(payload.clone()).map_err(|e| format!("invalid payload: {e}"))?;
    s.validate()?;
    Ok(s)
}

pub async fn sync(pool: &Pool, provider: &Provider, s: &NetworkSync) -> Outcome {
    match apply(pool, provider, s).await {
        Ok(applied) => outcome_of(pool, s, applied).await,
        Err(SyncError::Incus(e)) => {
            let error = e.to_string();
            match offline_member_blocking(&error) {
                // Retrying cannot get through while the member is down: say why, by its name.
                Some(address) => {
                    let members = provider.cluster_members().await.unwrap_or_default();
                    let member = member_at(&members, address).map_or_else(
                        || format!("the cluster member at {address}"),
                        |m| format!("cluster member {}", m.name),
                    );
                    tracing::warn!(application = %s.application, %address, %error, "network: Incus refuses load balancer changes while a member is unreachable");
                    Outcome::Failed(traffic_blocked_reason(&member))
                }
                None => Outcome::Failed(error),
            }
        }
        Err(SyncError::Store(e)) => Outcome::Failed(format!("database: {e}")),
    }
}

/// What a sync that Incus accepted comes to.
async fn outcome_of(pool: &Pool, s: &NetworkSync, applied: Applied) -> Outcome {
    let Applied {
        missing,
        away,
        settling,
        stopped,
    } = applied;
    // An instance that a queued or running job is about to start will come: the sync waits for it
    // without using an attempt. Since jobs run side by side (ADR 0026) the sync runs beside the
    // creates, and creates of one module run one after the other, so a module of several
    // replicas, a slow image download or a recovery outlasts the retries. A database error
    // counts as none: the sync then retries.
    let names: Vec<String> = missing
        .iter()
        .chain(&away)
        .flat_map(|m| m.instances.clone())
        .collect();
    if !names.is_empty()
        && let Ok(Some(job)) = apelora_persistence::start_in_flight(pool, &s.project, &names).await
    {
        tracing::debug!(application = %s.application, project = %s.project, %job, "network: waiting for an instance that a queued or running job starts");
        return Outcome::Waiting(START_WAIT_SECS);
    }
    // Normal while instances start: a retry that uses an attempt, so the retry limit still ends a
    // sync that can never complete (an instance that never gets an address), but is not logged as
    // a failure until then.
    if !missing.is_empty() {
        let waiting = texts(&missing);
        tracing::debug!(application = %s.application, project = %s.project, %waiting, "network: not everything has an address yet; the sync is retried");
        return Outcome::Retry(format!("waiting for {waiting}"));
    }
    // Only replicas settling before they join: a short wait that uses no attempt.
    if !settling.is_empty() {
        tracing::debug!(application = %s.application, project = %s.project, settling = %settling.join(", "), "network: waiting for new replicas to settle before they join their service address");
        return Outcome::Waiting(SETTLE_LOOK_SECS);
    }
    // Which version completed it, for the supervisor's sync after an upgrade.
    let version = if stopped.is_empty() && away.is_empty() {
        apelora_domain::VERSION.to_owned()
    } else {
        tracing::debug!(application = %s.application, project = %s.project, stopped = %stopped.join(", "), away = %texts(&away), "network: instances stopped on purpose, and services whose server does not answer, are left as they are; synced again once they run");
        format!("{}{LEFT_OUT}", apelora_domain::VERSION)
    };
    match apelora_persistence::record_network_synced(pool, &s.application, &s.project, &version)
        .await
    {
        Ok(()) => Outcome::Succeeded,
        Err(e) => Outcome::Failed(format!("database: {e}")),
    }
}

/// Follows the version in the record of a sync that left out instances stopped on purpose, or
/// services whose replicas are all on servers that do not answer. The record, unlike what the supervisor remembers, outlives the worker.
const LEFT_OUT: &str = " without stopped instances";

/// Whether this version's last sync of a deployment (`network_synced_version`) left out
/// instances that were stopped on purpose or could not be reached.
pub(crate) fn left_out(synced: &str) -> bool {
    synced.strip_suffix(LEFT_OUT) == Some(apelora_domain::VERSION)
}

/// What one sync did not finish.
struct Applied {
    /// What it waits for.
    missing: Vec<Missing>,
    /// The services whose replicas are all on members that do not answer: their load balancers
    /// stay as they are.
    away: Vec<Missing>,
    /// The replicas settling before they join a service address.
    settling: Vec<String>,
    /// The instances left out because they were stopped on purpose.
    stopped: Vec<String>,
}

/// Something a sync could not finish, and the instances that would let it.
struct Missing {
    /// For people: "an address of a web-01 replica for its service".
    what: String,
    /// Empty when no instance's start would change it.
    instances: Vec<String>,
}

impl Missing {
    fn instance(name: String) -> Self {
        Missing {
            what: name.clone(),
            instances: vec![name],
        }
    }

    fn other(what: String) -> Self {
        Missing {
            what,
            instances: Vec::new(),
        }
    }
}

fn texts(missing: &[Missing]) -> String {
    let texts: Vec<&str> = missing.iter().map(|m| m.what.as_str()).collect();
    texts.join(", ")
}

/// How often a sync looks again while it waits for instances that a job is about to start. Short:
/// after a server failed, a service answers again only once this sync has run.
const START_WAIT_SECS: u32 = 3;

enum SyncError {
    Incus(AdapterError),
    Store(apelora_persistence::StoreError),
}

impl From<AdapterError> for SyncError {
    fn from(e: AdapterError) -> Self {
        SyncError::Incus(e)
    }
}

impl From<apelora_persistence::StoreError> for SyncError {
    fn from(e: apelora_persistence::StoreError) -> Self {
        SyncError::Store(e)
    }
}

/// How long to wait for IPv6 after IPv4 is there. Images that never configure IPv6 would
/// otherwise fail every sync forever (the supervisor re-queues a failed sync every minute).
const IPV6_WAIT: Duration = Duration::from_secs(60);

fn ipv6_first_seen() -> &'static Mutex<BTreeMap<String, Instant>> {
    static FIRST: OnceLock<Mutex<BTreeMap<String, Instant>>> = OnceLock::new();
    FIRST.get_or_init(Default::default)
}

/// `true` while this instance still has time left to pick up IPv6.
fn ipv6_still_waiting_for(key: &str, wait: Duration) -> bool {
    let mut map = ipv6_first_seen().lock().unwrap_or_else(|e| e.into_inner());
    let first = *map.entry(key.to_owned()).or_insert_with(Instant::now);
    first.elapsed() < wait
}

fn forget_ipv6_wait(key: &str) {
    ipv6_first_seen()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(key);
}

/// How long a replica joining a service address that already serves is kept out while another
/// member cannot reach it (issue #51, ADR 0021). After that it joins anyway: the check runs from
/// other instances, whose own trouble must not keep capacity out for good.
const REJOIN_HOLD: Duration = Duration::from_secs(120);
/// How long one reachability check may take inside the instance that runs it.
pub(crate) const REJOIN_PROBE_SECS: u8 = 5;

/// Runs `f` on the holds. One map for the process; in unit tests one per thread, because each
/// `sqlx::test` runs on its own current-thread runtime and the tests reuse the same project,
/// instance and member names, so a hold of one test was ended or restarted by another.
fn with_rejoin_holds<R>(f: impl FnOnce(&mut BTreeMap<String, Instant>) -> R) -> R {
    #[cfg(not(test))]
    {
        static HELD: OnceLock<Mutex<BTreeMap<String, Instant>>> = OnceLock::new();
        let mut map = HELD
            .get_or_init(Default::default)
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        f(&mut map)
    }
    #[cfg(test)]
    {
        thread_local! {
            static HELD: std::cell::RefCell<BTreeMap<String, Instant>> = Default::default();
        }
        HELD.with(|map| f(&mut map.borrow_mut()))
    }
}

/// A hold is per instance and member: a replica that moves again is checked afresh.
fn rejoin_key(project: &str, instance: &str, member: &str) -> String {
    format!("{project}/{instance}@{member}")
}

/// Whether this hold has lasted [`REJOIN_HOLD`] (it starts now when it is new).
fn rejoin_hold_over(key: &str) -> bool {
    with_rejoin_holds(|map| {
        map.entry(key.to_owned())
            .or_insert_with(Instant::now)
            .elapsed()
            >= REJOIN_HOLD
    })
}

fn forget_rejoin_hold(key: &str) {
    with_rejoin_holds(|map| map.remove(key));
}

/// Ends a hold as if [`REJOIN_HOLD`] had passed.
#[cfg(test)]
pub(crate) fn end_rejoin_hold(project: &str, instance: &str, member: &str) {
    if let Some(past) = Instant::now().checked_sub(REJOIN_HOLD) {
        with_rejoin_holds(|map| map.insert(rejoin_key(project, instance, member), past));
    }
}

/// How long a replica's address must have been seen before the replica joins a service address
/// (A12, 2026-12-12, REAL INCUS TESTED on Incus 7.7 with OVN on a busy lab). A backend added to
/// an OVN load balancer two or three seconds after its port came up was never sent a request:
/// OVN's router on the client's member answered every connection it chose for that backend
/// with a TCP reset, until the next change of the load balancer, 12 s or more later. Backends
/// added six seconds or more after their port came up served at once. Ten seconds is that
/// margin; the replica's own address answers meanwhile, only the service address waits.
#[cfg_attr(
    test,
    allow(dead_code, reason = "unit tests set their own settle time")
)]
const JOIN_SETTLE: Duration = Duration::from_secs(10);
/// How often a sync looks again while replicas settle (without using an attempt).
const SETTLE_LOOK_SECS: u32 = 3;

/// Runs `f` on when each joining replica's address was first seen (per process; per thread in
/// unit tests, like the rejoin holds), with the settle time to apply.
fn with_settle<R>(f: impl FnOnce(&mut BTreeMap<String, Instant>, Duration) -> R) -> R {
    #[cfg(not(test))]
    {
        static SEEN: OnceLock<Mutex<BTreeMap<String, Instant>>> = OnceLock::new();
        let mut map = SEEN
            .get_or_init(Default::default)
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        f(&mut map, JOIN_SETTLE)
    }
    #[cfg(test)]
    {
        SETTLE_FOR_TESTS
            .with(|settle| SETTLE_SEEN.with(|map| f(&mut map.borrow_mut(), settle.get())))
    }
}

#[cfg(test)]
thread_local! {
    static SETTLE_SEEN: std::cell::RefCell<BTreeMap<String, Instant>> = Default::default();
    /// Unit tests settle at once unless a test asks for [`JOIN_SETTLE`] or another time.
    static SETTLE_FOR_TESTS: std::cell::Cell<Duration> = const { std::cell::Cell::new(Duration::ZERO) };
}

/// Sets how long replicas settle in this test's thread.
#[cfg(test)]
pub(crate) fn settle_in_tests(settle: Duration) {
    SETTLE_FOR_TESTS.with(|s| s.set(settle));
}

/// How long `key` (a replica at an address on a member) still has to settle before it joins;
/// `None` once it has. The clock starts the first time it is asked about.
fn still_settling(key: &str) -> Option<Duration> {
    with_settle(|map, settle| {
        // Forget replicas not asked about for an hour (deleted, or long since joined).
        map.retain(|_, first| first.elapsed() < Duration::from_secs(3600));
        let first = *map.entry(key.to_owned()).or_insert_with(Instant::now);
        settle.checked_sub(first.elapsed()).filter(|d| !d.is_zero())
    })
}

/// A replica's address, as a key for [`still_settling`]: a replica that moves (another member)
/// or gets another address settles afresh.
fn settle_key(project: &str, instance: &str, member: &str, address: IpAddr) -> String {
    format!("{project}/{instance}@{member}/{address}")
}

fn forget_settle(key: &str) {
    with_settle(|map, _| map.remove(key));
}

fn skip_ipv6_wait(provider: &Provider, instance: &str) -> bool {
    match provider {
        Provider::Mock(m) => m.net().ipv6_wait_over.contains(instance),
        Provider::Incus(_) => false,
    }
}

/// Applies the sync; returns what it did not finish.
async fn apply(pool: &Pool, provider: &Provider, s: &NetworkSync) -> Result<Applied, SyncError> {
    let (p, app) = (&s.project, s.application.as_str());
    let mut missing = Vec::new();
    if !s.modules.is_empty() {
        provider
            .ensure_network(p, &network_name(app), &s.uplink, app)
            .await?;
    }
    // Read after it is created: Incus has chosen its subnets by then (`ipv4.address`,
    // `ipv6.address`), which the IPv6 wait and the health check reply rules below need.
    let network = if s.modules.is_empty() {
        None
    } else {
        provider.network(p, &network_name(app)).await?
    };
    let ipv6 = network.as_ref().is_some_and(|n| {
        n.config
            .get("ipv6.address")
            .is_some_and(|v| !v.is_empty() && v != "none")
    });
    let mut inv = Inventory::read(pool, provider).await?;
    inv.find_stopped(pool, s).await?;
    // Instances that have every address they will get: only these can say which resolvers
    // the network hands out (the IPv6 resolver arrives with the IPv6 address).
    let mut settled = Vec::new();
    let mut extra_replicas = Vec::new();
    let mut sets = Vec::new();
    for a in &s.modules {
        // Replicas of a module may share a customised resolv.conf. Sample different
        // modules first, then fill any remaining slots with additional replicas.
        let mut sampled = false;
        let mut sample = |instance: &str| {
            if !sampled && settled.len() < RESOLVER_READS {
                settled.push(instance.to_owned());
                sampled = true;
            } else if settled.len() + extra_replicas.len() < RESOLVER_READS {
                extra_replicas.push(instance.to_owned());
            }
        };
        let name = acl_name(app, a);
        provider.ensure_acl(p, &name, app).await?;
        provider.ensure_address_set(p, &name, app).await?;
        let mut addresses = Vec::new();
        let mut away = false;
        for replica in 1..=s.replicas.get(a).copied().unwrap_or(1).max(1) {
            let slot = inv.slot(s, a, replica);
            if slot.is_empty() {
                missing.push(Missing::instance(replica_name(app, a, replica)));
            }
            for (instance, reachable) in &slot {
                // One stopped on purpose has no address until someone starts it.
                if !reachable || inv.stopped.contains(instance) {
                    away = true;
                    continue;
                }
                let found = provider.instance_addresses(p, instance).await?;
                let has_v4 = found.iter().any(|x| x.ends_with("/32"));
                let has_v6 = found.iter().any(|x| x.contains(':'));
                let key = format!("{p}/{instance}");
                let complete = !found.is_empty() && (!ipv6 || has_v6);
                away |= !complete;
                if complete {
                    forget_ipv6_wait(&key);
                    sample(instance);
                } else if ipv6
                    && has_v4
                    && (skip_ipv6_wait(provider, instance)
                        || !ipv6_still_waiting_for(&key, IPV6_WAIT))
                {
                    forget_ipv6_wait(&key);
                    sample(instance);
                    tracing::warn!(
                        instance = %format!("{p}/{instance}"),
                        "network: IPv6 address never arrived; the address set holds IPv4 only"
                    );
                } else {
                    missing.push(Missing::instance(instance.clone()));
                }
                addresses.extend(found);
            }
        }
        sets.push((name, addresses, away));
    }
    // An instance that is stopped, starting or on a server that does not answer comes back with
    // the address it had. That stays in its module's set, or every connection of the module
    // would be refused from its start until the next sync, and a program that connects as it
    // starts would give up. An address that an instance has now is that one's alone.
    let taken: BTreeSet<String> = sets.iter().flat_map(|(_, a, _)| a.clone()).collect();
    let mut before = if sets.iter().any(|(_, _, away)| *away) {
        provider.address_sets(p).await?
    } else {
        Vec::new()
    };
    for (name, mut addresses, away) in sets {
        if away && let Some(set) = before.iter_mut().find(|b| b.name == name) {
            set.addresses.retain(|a| !taken.contains(a));
            addresses.append(&mut set.addresses);
        }
        addresses.sort();
        provider.set_addresses(p, &name, &addresses, app).await?;
    }
    // The same rules the Console's Networks page shows as intended (`intended_acls`). Rules
    // that already match are not written again: Incus takes seconds per ACL write once a
    // cluster holds a hundred or so (issue #16), and every sync covers every module.
    let observed: BTreeMap<String, ObservedAcl> = provider
        .network_acls(p)
        .await?
        .into_iter()
        .map(|a| (a.name.clone(), a))
        .collect();
    // Service addresses are allocated before the rules are written: a module behind one must
    // be allowed to answer its health check, which comes from an address of the network's
    // subnet in the service address's family. Known here, the rule and the load balancer are
    // written by the same sync.
    let addresses = allocate_service_addresses(pool, s).await?;
    let health_checks = network
        .as_ref()
        .map(|n| health_check_sources(&n.config, &addresses.listen))
        .unwrap_or_default();
    for module in addresses
        .listen
        .keys()
        .filter(|m| !health_checks.contains_key(*m))
    {
        tracing::debug!(application = %app, project = %p, %module, "network: the application network's subnet is not known; no rule for the health check reply is written");
    }
    // Every module may look names up at the network's first resolvers. They are learned here,
    // before the rules are written, so a new application gets the rules from the sync that
    // first sees one of its instances with its addresses.
    settled.extend(
        extra_replicas
            .into_iter()
            .take(RESOLVER_READS - settled.len()),
    );
    let resolvers = first_resolvers(provider, s, network.as_ref(), &settled).await;
    for a in s.intended_acls(&health_checks, &resolvers) {
        if observed.get(&a.acl).is_some_and(|o| {
            o.application.as_deref() == Some(app) && o.ingress == a.ingress && o.egress == a.egress
        }) {
            continue;
        }
        provider
            .set_acl_rules(p, &a.acl, &a.ingress, &a.egress, app)
            .await?;
    }
    let dns = NetworkDns {
        resolvers,
        gateway: network.as_ref().and_then(|n| {
            n.config
                .get("ipv4.address")
                .and_then(|a| a.split('/').next())
                .and_then(|a| a.parse::<IpAddr>().ok())
                .filter(|ip| !ip.is_unspecified())
        }),
    };
    let services = services(pool, provider, s, &inv, &addresses, &dns).await?;
    missing.extend(services.waiting);
    remove_stale(provider, s).await?;
    Ok(Applied {
        missing,
        away: services.away,
        settling: services.settling,
        stopped: inv.stopped,
    })
}

/// What one sync knows about name lookups on the application network.
struct NetworkDns {
    /// The network's first resolvers ([`first_resolvers`]); empty while not known.
    resolvers: Vec<IpAddr>,
    /// The network's own IPv4 router, where a resolver module forwards while they are not.
    gateway: Option<IpAddr>,
}

/// How many instances a sync asks for their resolvers before it gives up until the next one.
const RESOLVER_READS: usize = 3;

/// The application network's first resolvers: the addresses it hands its instances while no
/// resolver module is advertised. Recorded on the network once known
/// (`user.apelora.dns.upstream`, written with the service names at the end of the sync), and
/// until then read from the `resolv.conf` of instances that have all their addresses. Empty
/// when nothing can say yet (no network, no such instance, no nameserver in the file): the
/// rules are then written without name lookups and the sync goes on.
///
/// A `resolv.conf` is a file the module's own root user can change, and what is learned here
/// becomes an egress rule in every module's ACL. So up to [`RESOLVER_READS`] instances are
/// asked and only the addresses all of them name are used
/// ([`apelora_domain::dns::agreed_resolvers`]), and the recorded value is never read from a
/// guest again. The deploy identity cannot read the uplink network, where Incus takes the
/// addresses from, so there is nothing else to compare with.
async fn first_resolvers(
    provider: &Provider,
    s: &NetworkSync,
    network: Option<&apelora_incus_adapter::ObservedNetwork>,
    settled: &[String],
) -> Vec<IpAddr> {
    let Some(network) = network else {
        return Vec::new();
    };
    let recorded = apelora_domain::dns::first_resolvers(&network.config);
    if !recorded.is_empty() {
        return recorded;
    }
    let mut claims = Vec::new();
    let mut said = Vec::new();
    for instance in settled {
        // Debian's resolv.conf names the stub (127.0.0.53). The servers it actually uses are
        // in the other file.
        for path in ["/etc/resolv.conf", "/run/systemd/resolve/resolv.conf"] {
            let text = read_resolv(provider, &s.project, instance, path).await;
            let found = apelora_domain::dns::handed_out_resolvers(&text, &network.config);
            if !found.is_empty() {
                claims.push(found);
                said.push(instance.as_str());
                break;
            }
        }
    }
    if claims.is_empty() {
        tracing::debug!(application = %s.application, project = %s.project, asked = settled.len(), "network: the application network's first resolvers are not known yet; no rule for name lookups is written");
        return Vec::new();
    }
    let agreed = apelora_domain::dns::agreed_resolvers(&claims);
    let instances = said.join(",");
    if claims.iter().flatten().any(|ip| !agreed.contains(ip)) {
        // Addresses are parsed values, so nothing a guest wrote reaches the log as text.
        let named = claims
            .iter()
            .map(|c| apelora_domain::dns::address_list(c))
            .collect::<Vec<_>>()
            .join(" | ");
        tracing::warn!(application = %s.application, project = %s.project, %instances, %named, used = %apelora_domain::dns::address_list(&agreed), "network: the instances do not name the same resolvers, or name one that cannot be used; only the addresses all of them name are allowed for name lookups. Check the modules' resolv.conf");
    }
    if agreed.is_empty() {
        return Vec::new();
    }
    tracing::info!(application = %s.application, project = %s.project, %instances, resolvers = %apelora_domain::dns::address_list(&agreed), "network: learned the application network's first resolvers; every module may look names up there");
    agreed
}

/// The application's service addresses during one sync.
struct ServiceAddresses {
    application_id: uuid::Uuid,
    /// The modules that get one.
    wanted: Vec<String>,
    /// Each module's address. A wanted module without one: no address of the range is free.
    listen: BTreeMap<String, String>,
}

/// Gives every module that gets a service address its address: taken from the range the first
/// time and kept from then on.
async fn allocate_service_addresses(
    pool: &Pool,
    s: &NetworkSync,
) -> Result<ServiceAddresses, SyncError> {
    let application_id = apelora_persistence::ensure_application(pool, &s.application)
        .await?
        .id;
    let mut addresses = ServiceAddresses {
        application_id,
        wanted: Vec::new(),
        listen: BTreeMap::new(),
    };
    let Some(range) = &s.service_range else {
        return Ok(addresses);
    };
    let candidates: Vec<String> = service_addresses(range)
        .map_err(|e| {
            SyncError::Incus(AdapterError::Api {
                status: 400,
                message: e,
            })
        })?
        .iter()
        .map(ToString::to_string)
        .collect();
    addresses.wanted = s.services();
    for a in &addresses.wanted {
        if let Some(address) =
            apelora_persistence::service_address(pool, application_id, &s.project, a, &candidates)
                .await?
        {
            addresses.listen.insert(a.clone(), address);
        }
    }
    Ok(addresses)
}

/// What [`services`] did not finish.
struct ServicesLeft {
    /// What could not be set up yet.
    waiting: Vec<Missing>,
    /// The services whose replicas are all on members that do not answer.
    away: Vec<Missing>,
    /// The replicas still settling before they join a service address.
    settling: Vec<String>,
}

/// Gives every connected stateless module a service address: an OVN load balancer over its
/// replicas' IPv4 addresses on the ports it is reached on, with health checks. Removes the
/// application's load balancers (and frees their addresses) for modules that no longer
/// get one.
async fn services(
    pool: &Pool,
    provider: &Provider,
    s: &NetworkSync,
    inv: &Inventory,
    addresses: &ServiceAddresses,
    dns: &NetworkDns,
) -> Result<ServicesLeft, SyncError> {
    let (p, app) = (&s.project, s.application.as_str());
    let network = network_name(app);
    let (application_id, wanted) = (addresses.application_id, &addresses.wanted);
    let mut waiting: Vec<Missing> = Vec::new();
    let mut away = Vec::new();
    let mut settling = Vec::new();
    let mut kept: Vec<String> = Vec::new();
    let mut names: Vec<(String, String)> = Vec::new();
    // Who serves each service address now: a replica joining one that already serves is first
    // checked from another member (`rejoin_check`).
    let serving = if wanted.is_empty() {
        Vec::new()
    } else {
        provider.load_balancers(p, &network).await?
    };
    for a in wanted {
        let Some(address) = addresses.listen.get(a) else {
            waiting.push(Missing::other(format!(
                "a free service address for {a} (range {} is exhausted)",
                s.service_range.as_deref().unwrap_or("")
            )));
            continue;
        };
        let Ok(listen_address) = address.parse::<IpAddr>() else {
            continue;
        };
        kept.push(listen_address.to_string());
        names.push((a.clone(), listen_address.to_string()));
        let mut backends = Vec::new();
        // Replicas about to be moved by an evacuation or a restore stay out, unless nothing
        // else would serve: then they serve until they stop.
        let mut draining = Vec::new();
        let mut stopped = false;
        let mut unreachable = false;
        let mut replicas = Vec::new();
        for replica in 1..=s.replicas.get(a).copied().unwrap_or(1).max(1) {
            let base = replica_name(app, a, replica);
            replicas.push(base.clone());
            for (instance, reachable) in inv.slot(s, a, replica) {
                if !reachable {
                    unreachable = true;
                    tracing::debug!(instance = %format!("{p}/{instance}"), "network: not a backend: its member is not online");
                    continue;
                }
                if inv.stopped.contains(&instance) {
                    stopped = true;
                    continue;
                }
                let into = if inv.draining(p, &instance) {
                    &mut draining
                } else {
                    &mut backends
                };
                let address = backend_for_listen(
                    listen_address,
                    provider.instance_addresses(p, &instance).await?,
                );
                let Some(address) = address else {
                    // A running replica gets its address shortly (after a move, the IPv4 lease can
                    // come after the instance runs): sync again then, or it would never serve.
                    if inv.running(p, &instance) {
                        waiting.push(Missing {
                            what: format!("an address of {instance} for {a}'s service"),
                            instances: vec![instance.clone()],
                        });
                    }
                    tracing::debug!(instance = %format!("{p}/{instance}"), "network: not a backend: no address of the service address's family");
                    continue;
                };
                // Only describes the backend: a missing UUID is logged, not fatal.
                let uuid = provider
                    .instance_uuid(p, &instance)
                    .await?
                    .unwrap_or_else(|| {
                        tracing::warn!(instance = %format!("{p}/{instance}"), "network: Incus reports no UUID for the instance; its service backend is described without one");
                        String::new()
                    });
                into.push((
                    Backend {
                        // `r2`, or `r2-s1` for a substitute of replica 2.
                        name: format!("r{replica}{}", instance.strip_prefix(&base).unwrap_or("")),
                        address,
                        description: format!("{instance} {uuid}").trim().to_owned(),
                    },
                    instance,
                ));
            }
        }
        if backends.is_empty() {
            backends = draining;
        } else if !draining.is_empty() {
            tracing::info!(application = %app, module = %a, drained = draining.len(), "network: replicas about to move, or that other members cannot reach, are left out of the service address");
        }
        if backends.is_empty() {
            // The load balancer stays as it is; the sync after the start brings it up to date.
            if !stopped {
                let missing = Missing {
                    what: format!("an address of a {a} replica for its service"),
                    instances: replicas,
                };
                // On a server that does not answer, nothing changes until the server is back or
                // substitutes are made, and both make the supervisor sync again.
                if unreachable {
                    away.push(missing);
                } else {
                    waiting.push(missing);
                }
            }
            continue;
        }
        // A replica joining a service address that others already serve (one that moved back
        // after a restore, for instance) joins once an instance on another member reaches it.
        // OVN's own health check runs on the replica's member and cannot see that path (#51).
        let in_rotation = |b: &Backend| {
            serving
                .iter()
                .filter(|lb| lb.listen_address.parse::<IpAddr>().ok() == Some(listen_address))
                .flat_map(|lb| &lb.backends)
                .any(|o| {
                    o.name == b.name && o.target_address.parse::<IpAddr>().ok() == Some(b.address)
                })
        };
        // A replica not yet in rotation (new or moved) joins a service address that another
        // replica serves once its address has settled (`JOIN_SETTLE`): OVN can refuse every
        // request it would get for a while after a backend joins too soon after its port came
        // up (A12). A service that nothing serves (its first replicas, or substitutes for
        // replicas on a failed member) takes them at once: a few refused requests beat none
        // served.
        let serving = backends.iter().any(|(b, _)| in_rotation(b));
        let mut admitted = Vec::new();
        for (b, instance) in backends {
            let key = settle_key(
                p,
                &instance,
                &inv.location(p, &instance).unwrap_or_default(),
                b.address,
            );
            if in_rotation(&b) || !serving {
                forget_settle(&key);
                admitted.push((b, instance));
                continue;
            }
            match still_settling(&key) {
                None => admitted.push((b, instance)),
                Some(left) => {
                    tracing::debug!(instance = %format!("{p}/{instance}"), left_ms = u64::try_from(left.as_millis()).unwrap_or(u64::MAX), "network: the replica's address is settling before it joins its service address");
                    settling.push(format!(
                        "{instance} to settle for {} s before it joins {a}'s service address",
                        left.as_secs().max(1)
                    ));
                }
            }
        }
        let mut backends = admitted;
        if backends.iter().any(|(b, _)| in_rotation(b)) {
            let mut admitted = Vec::new();
            for (b, instance) in backends {
                if in_rotation(&b) {
                    admitted.push((b, instance));
                    continue;
                }
                match rejoin_check(provider, s, inv, a, &instance, b.address).await {
                    Rejoin::Join => admitted.push((b, instance)),
                    Rejoin::Hold(why) => waiting.push(Missing::other(why)),
                }
            }
            backends = admitted;
        }
        let backends: Vec<Backend> = backends.into_iter().map(|(b, _)| b).collect();
        let lb = LoadBalancer {
            listen_address,
            module: a.clone(),
            backends,
            ports: s.ports_of(a),
        };
        // The update keeps the health check (Incus 7.7). It is not switched off and on here:
        // that put every backend back to `unknown` for about 5 s, in which OVN cannot take a
        // failing replica out (issue #51, 2026-12-11). A backend OVN stops checking (Incus 7.0.1
        // could lose the check on an update) is repaired by the supervisor (`check_repair`).
        if provider.ensure_load_balancer(p, &network, &lb, app).await? {
            tracing::debug!(application = %app, module = %a, service_address = %lb.listen_address, backends = lb.backends.len(), "network: service load balancer written");
        }
    }
    for (address, _) in provider.owned_load_balancers(p, &network, app).await? {
        if !kept.contains(&address) {
            provider
                .delete_load_balancer(p, &network, &address, app)
                .await?;
        }
    }
    apelora_persistence::release_service_addresses(pool, application_id, p, wanted).await?;
    if !s.modules.is_empty() {
        let records = apelora_domain::dns::records(app, &names);
        let text = apelora_domain::dns::records_text(&records);
        let nameservers = match prepare_resolver(provider, s, inv, &text, dns).await? {
            ResolverDns::Wait(why) => {
                waiting.push(Missing::other(why));
                None
            }
            ResolverDns::Stopped => None,
            ResolverDns::Clear => Some(String::new()),
            ResolverDns::Ready { nameservers } => Some(nameservers),
        };
        // Recorded with or without a resolver module: the rules above are built from them.
        let upstream =
            (!dns.resolvers.is_empty()).then(|| apelora_domain::dns::address_list(&dns.resolvers));
        provider
            .publish_service_dns(
                p,
                &network,
                app,
                &text,
                nameservers.as_deref(),
                upstream.as_deref(),
            )
            .await?;
    }
    Ok(ServicesLeft {
        waiting,
        away,
        settling,
    })
}

/// What to do with the nameservers the application network advertises.
enum ResolverDns {
    /// The resolver is not running yet: leave the advertisement as it is.
    Wait(String),
    /// The resolver was stopped on purpose: leave the advertisement as it is, and do not wait.
    Stopped,
    /// The design has no resolver: remove one Apelora installed.
    Clear,
    /// Advertise `nameservers`.
    Ready { nameservers: String },
}

/// Guest `resolv.conf` text, or empty when the instance does not have the file (yet).
async fn read_resolv(provider: &Provider, project: &str, instance: &str, path: &str) -> String {
    match provider.read_instance_file(project, instance, path).await {
        Ok(text) => text,
        Err(e) => {
            tracing::debug!(error = %e, instance = %format!("{project}/{instance}"), path, "network: the instance's resolv.conf could not be read");
            String::new()
        }
    }
}

/// Starts the resolver module, when the design has one, and decides what DHCP should advertise.
/// The binary is pushed only to a real cluster; the mock records the request.
async fn prepare_resolver(
    provider: &Provider,
    s: &NetworkSync,
    inv: &Inventory,
    records: &str,
    dns: &NetworkDns,
) -> Result<ResolverDns, SyncError> {
    if s.resolvers.is_empty() {
        return Ok(ResolverDns::Clear);
    }
    let p = &s.project;
    let mut own = Vec::new();
    let mut instances = Vec::new();
    for module in &s.resolvers {
        let replicas = s.replicas.get(module).copied().unwrap_or(1).max(1);
        for replica in 1..=replicas {
            let slot = inv.slot(s, module, replica);
            if slot.is_empty() {
                return Ok(ResolverDns::Wait(format!(
                    "the resolver {module} to be running"
                )));
            }
            for (instance, reachable) in slot {
                if !reachable {
                    return Ok(ResolverDns::Wait(format!(
                        "the resolver {instance}'s server"
                    )));
                }
                if inv.stopped.contains(&instance) {
                    return Ok(ResolverDns::Stopped);
                }
                let found = provider.instance_addresses(p, &instance).await?;
                let Some(ip) = host_address(&found) else {
                    return Ok(ResolverDns::Wait(format!("an address for {instance}")));
                };
                own.push(ip);
                instances.push(instance);
            }
        }
    }
    // The resolver forwards to the network's first resolvers, which still know instance
    // names. While they are not known it forwards to the network's router, and the next sync
    // looks again.
    let forward = if dns.resolvers.is_empty() {
        apelora_domain::dns::forwarders("", &own, dns.gateway)
    } else {
        dns.resolvers.clone()
    };
    let binary = match provider {
        Provider::Mock(_) => None,
        Provider::Incus(_) => {
            Some(linux_dns_binary().map_err(|e| SyncError::Incus(AdapterError::InvalidConfig(e)))?)
        }
    };
    let file = apelora_domain::dns::address_list(&forward);
    for instance in &instances {
        provider
            .install_dns_resolver(p, instance, records, &file, binary.as_deref())
            .await?;
    }
    Ok(ResolverDns::Ready {
        nameservers: apelora_domain::dns::address_list(&own),
    })
}

/// The Linux `apelora-dns` the worker pushes into the resolver. A macOS build of the worker
/// does not run in the instance, so the path has to be a Linux executable
/// (`APELORA_DNS_BINARY`, or `apelora-dns` next to the worker).
fn linux_dns_binary() -> Result<Vec<u8>, String> {
    let path = std::env::var_os("APELORA_DNS_BINARY")
        .map(std::path::PathBuf::from)
        .or_else(|| {
            std::env::current_exe()
                .ok()
                .and_then(|exe| exe.parent().map(|dir| dir.join("apelora-dns")))
        })
        .ok_or_else(|| {
            "apelora-dns is not next to the worker; set APELORA_DNS_BINARY to the Linux executable"
                .to_owned()
        })?;
    let bytes = std::fs::read(&path).map_err(|e| format!("reading {}: {e}", path.display()))?;
    if bytes.len() < 4 || &bytes[..4] != b"\x7fELF" {
        return Err(format!(
            "{} is not a Linux executable; build apelora-dns for the cluster",
            path.display()
        ));
    }
    Ok(bytes)
}

/// The instance's own address (`198.51.100.1/32` or an IPv6 `/128`), IPv4 first.
fn host_address(addresses: &[String]) -> Option<IpAddr> {
    let host = |suffix: &str| {
        addresses.iter().find_map(|a| {
            let ip = a.strip_suffix(suffix)?;
            ip.parse::<IpAddr>().ok()
        })
    };
    host("/32").or_else(|| host("/128"))
}

/// The instance address of the same family as the service listen address (`/32` or `/128`).
pub(crate) fn backend_for_listen(listen: IpAddr, addresses: Vec<String>) -> Option<IpAddr> {
    let suffix = match listen {
        IpAddr::V4(_) => "/32",
        IpAddr::V6(_) => "/128",
    };
    addresses.into_iter().find_map(|a| {
        let host = a.strip_suffix(suffix)?;
        let parsed: IpAddr = host.parse().ok()?;
        (parsed.is_ipv4() == listen.is_ipv4()).then_some(parsed)
    })
}

/// Whether a replica joining a service address goes in now.
enum Rejoin {
    Join,
    /// Kept out; the reason is what the sync waits for.
    Hold(String),
}

/// What one check from another member found.
pub(crate) enum Reach {
    Answered,
    NoAnswer(String),
    /// The check could not be made there (no tool in the instance, Incus refused): it says
    /// nothing about the path.
    Unknown(String),
}

/// Opens a TCP connection to `$1` port `$2` from inside an instance, with the first tool it has
/// (bash's `/dev/tcp`, then `nc`). Exit 0: it answered; 127: no tool, nothing was checked.
const REACH_SCRIPT: &str = r#"t=""; command -v timeout >/dev/null 2>&1 && t="timeout 3"
if command -v bash >/dev/null 2>&1; then exec $t bash -c 'exec 3<>"/dev/tcp/$0/$1"' "$1" "$2"; fi
if command -v nc >/dev/null 2>&1; then exec nc -z -w 3 "$1" "$2"; fi
exit 127"#;

pub(crate) fn reach_command(address: IpAddr, port: u16) -> Vec<String> {
    vec![
        "sh".into(),
        "-c".into(),
        REACH_SCRIPT.into(),
        "apelora-reach".into(),
        address.to_string(),
        port.to_string(),
    ]
}

pub(crate) fn reach_of(run: Result<apelora_incus_adapter::ProbeRun, AdapterError>) -> Reach {
    match run {
        Err(e) => Reach::Unknown(e.to_string()),
        Ok(r) => match (r.exit, r.timed_out, r.error) {
            (Some(0), _, _) => Reach::Answered,
            (Some(126 | 127), _, _) => {
                Reach::Unknown("the instance has no tool to open a connection".into())
            }
            (Some(code), _, _) => Reach::NoAnswer(format!("the check ended with status {code}")),
            (None, true, _) => Reach::NoAnswer(format!("no answer within {REJOIN_PROBE_SECS} s")),
            (None, false, why) => {
                Reach::Unknown(why.unwrap_or_else(|| "Incus could not run the check".into()))
            }
        },
    }
}

/// The numeric user the check runs as inside the other instance: the readiness commands' user
/// (`APELORA_PROBE_UID`, `nobody` by default). Opening a connection needs no privilege.
pub(crate) fn probe_uid() -> u32 {
    std::env::var("APELORA_PROBE_UID")
        .ok()
        .and_then(|v| v.trim().parse::<u32>().ok())
        .unwrap_or(crate::health::DEFAULT_PROBE_UID)
}

/// Checks that `instance` of `module`, at `address`, answers on a connected TCP port from an
/// instance on every other member that runs one connected to it (one per member, side by side).
/// Every check answered, or none could be made: it joins. One got no answer: it is held for at
/// most [`REJOIN_HOLD`], then joins anyway with a warning.
async fn rejoin_check(
    provider: &Provider,
    s: &NetworkSync,
    inv: &Inventory,
    module: &str,
    instance: &str,
    address: IpAddr,
) -> Rejoin {
    let p = s.project.as_str();
    let Some(member) = inv.location(p, instance) else {
        return Rejoin::Join;
    };
    let key = rejoin_key(p, instance, &member);
    let probers = inv.probers(s, module, &member);
    if probers.is_empty() {
        tracing::info!(instance = %format!("{p}/{instance}"), %member, "network: no instance on another member connects to the replica; it joins its service address unchecked");
        forget_rejoin_hold(&key);
        crate::supervisor::count_action("rejoin_check", "unchecked");
        return Rejoin::Join;
    }
    let Reached { answered, failed } = reach_from(provider, p, instance, probers, address).await;
    let Some(Unreached {
        prober,
        prober_member,
        port,
        why,
    }) = failed.first()
    else {
        let outcome = if answered > 0 { "passed" } else { "unchecked" };
        tracing::info!(instance = %format!("{p}/{instance}"), %member, answered, "network: the replica answers from other members; it joins its service address");
        forget_rejoin_hold(&key);
        crate::supervisor::count_action("rejoin_check", outcome);
        return Rejoin::Join;
    };
    if rejoin_hold_over(&key) {
        tracing::warn!(instance = %format!("{p}/{instance}"), %member, %prober, %prober_member, port, error = %why, hold_secs = REJOIN_HOLD.as_secs(), "network: the replica still does not answer from another member; it joins its service address anyway after the hold");
        forget_rejoin_hold(&key);
        crate::supervisor::count_action("rejoin_check", "hold_ended");
        return Rejoin::Join;
    }
    tracing::warn!(instance = %format!("{p}/{instance}"), %member, %prober, %prober_member, port, error = %why, "network: the replica does not answer from another member; it stays out of its service address");
    crate::supervisor::count_action("rejoin_check", "held");
    Rejoin::Hold(format!(
        "{instance} on {member} to answer {prober} on {prober_member} at port {port} ({why}); it stays out of {module}'s service address until then, at most {} s",
        REJOIN_HOLD.as_secs()
    ))
}

/// What the instances on other members found when they opened a connection to a replica.
pub(crate) struct Reached {
    /// How many got an answer.
    pub answered: usize,
    /// Those that got none, sorted (checks that could not be made are in neither).
    pub failed: Vec<Unreached>,
}

/// A check from another member that got no answer.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Unreached {
    pub prober: String,
    pub prober_member: String,
    pub port: u16,
    pub why: String,
}

/// Opens a connection to `address` on each prober's port from inside each prober (`instance`
/// only names the replica in the log), side by side.
pub(crate) async fn reach_from(
    provider: &Provider,
    project: &str,
    instance: &str,
    probers: Vec<(String, String, u16)>,
    address: IpAddr,
) -> Reached {
    let uid = probe_uid();
    let mut set = tokio::task::JoinSet::new();
    for (prober, prober_member, port) in probers {
        let (provider, project) = (provider.clone(), project.to_owned());
        set.spawn(async move {
            let run = provider
                .run_probe(
                    &project,
                    &prober,
                    &reach_command(address, port),
                    uid,
                    REJOIN_PROBE_SECS,
                )
                .await;
            (prober, prober_member, port, reach_of(run))
        });
    }
    let mut answered = 0;
    let mut failed = Vec::new();
    while let Some(done) = set.join_next().await {
        let Ok((prober, prober_member, port, reach)) = done else {
            continue;
        };
        match reach {
            Reach::Answered => answered += 1,
            Reach::NoAnswer(why) => failed.push(Unreached {
                prober,
                prober_member,
                port,
                why,
            }),
            Reach::Unknown(why) => {
                tracing::info!(instance = %format!("{project}/{instance}"), %prober, error = %why, "network: the reachability check could not be made from this instance");
            }
        }
    }
    failed.sort();
    Reached { answered, failed }
}

/// Deletes the application's ACLs and address sets for modules no longer in the design
/// (ACLs first: they reference the sets), and its network once no module is left. Only
/// objects labelled with this application are considered.
async fn remove_stale(provider: &Provider, s: &NetworkSync) -> Result<(), AdapterError> {
    let (p, app) = (&s.project, s.application.as_str());
    let current: Vec<String> = s.modules.iter().map(|a| acl_name(app, a)).collect();
    for kind in [NetworkObject::Acl, NetworkObject::AddressSet] {
        let stale: Vec<String> = provider
            .owned_network_objects(kind, p, app)
            .await?
            .into_iter()
            .filter(|n| !current.contains(n))
            .collect();
        for name in stale {
            provider.delete_network_object(kind, p, &name, app).await?;
        }
    }
    if s.modules.is_empty() {
        provider
            .delete_network_object(NetworkObject::Network, p, &network_name(app), app)
            .await?;
    }
    Ok(())
}

/// The instances Incus reports, the members that cannot be asked about theirs, and the
/// replicas being drained before Incus moves them.
pub(crate) struct Inventory {
    observed: Vec<Instance>,
    unavailable: Vec<String>,
    drains: Vec<apelora_persistence::drains::Drain>,
    /// The instances of the application being synced that do not run because someone stopped
    /// them through Apelora ([`Inventory::find_stopped`]).
    stopped: Vec<String>,
}

impl Inventory {
    /// Fills `stopped`: what does not run, and whose latest lifecycle job is a stop.
    async fn find_stopped(&mut self, pool: &Pool, s: &NetworkSync) -> Result<(), SyncError> {
        for i in self.observed.iter().filter(|i| {
            i.project == s.project
                && i.status != "Running"
                && i.owner
                    .as_ref()
                    .is_some_and(|o| o.application == s.application)
        }) {
            let last = apelora_persistence::last_lifecycle_job(pool, &i.project, &i.name).await?;
            if last.as_deref() == Some("instance.stop") {
                self.stopped.push(i.name.clone());
            }
        }
        Ok(())
    }

    async fn read(pool: &Pool, provider: &Provider) -> Result<Self, SyncError> {
        let drains = apelora_persistence::drains::active_drains(pool).await?;
        let observed = provider.instances().await?;
        let unavailable = provider
            .cluster_members()
            .await
            .map(|m| {
                m.into_iter()
                    .filter(|m| m.status != "Online")
                    .map(|m| m.name)
                    .collect()
            })
            .unwrap_or_default();
        Ok(Inventory {
            observed,
            unavailable,
            drains,
            stopped: Vec::new(),
        })
    }

    /// An inventory from what a supervision pass has already read.
    pub(crate) fn from_parts(
        observed: Vec<Instance>,
        unavailable: Vec<String>,
        drains: Vec<apelora_persistence::drains::Drain>,
    ) -> Self {
        Inventory {
            observed,
            unavailable,
            drains,
            stopped: Vec::new(),
        }
    }

    fn running(&self, project: &str, instance: &str) -> bool {
        self.observed
            .iter()
            .any(|i| i.project == project && i.name == instance && i.status == "Running")
    }

    /// Whether the instance is drained: a drain names it and it is still on the member it is
    /// leaving (once moved, it serves again).
    fn draining(&self, project: &str, instance: &str) -> bool {
        self.observed
            .iter()
            .find(|i| i.project == project && i.name == instance)
            .is_some_and(|i| {
                self.drains.iter().any(|d| {
                    d.project == project && d.instance == instance && d.from_member == i.location
                })
            })
    }

    /// The member the instance runs on.
    pub(crate) fn location(&self, project: &str, instance: &str) -> Option<String> {
        self.observed
            .iter()
            .find(|i| i.project == project && i.name == instance)
            .map(|i| i.location.clone())
    }

    /// Instances that can check `module` from another member than `member`: running instances
    /// of the modules connected to it over TCP on a port (the network's rules let exactly those
    /// through), on online members, one per member, with the port their connection uses.
    pub(crate) fn probers(
        &self,
        s: &NetworkSync,
        module: &str,
        member: &str,
    ) -> Vec<(String, String, u16)> {
        let mut connected: Vec<(&str, u16)> = s
            .connections
            .iter()
            .filter(|c| c.to == module && c.transport == "tcp")
            .filter_map(|c| c.port.map(|port| (c.from.as_str(), port)))
            .collect();
        connected.sort();
        let mut candidates: Vec<&Instance> = self
            .observed
            .iter()
            .filter(|i| {
                i.project == s.project
                    && i.managed
                    && i.status == "Running"
                    && !i.unreachable
                    && i.location != member
                    && !self.unavailable.contains(&i.location)
            })
            .collect();
        candidates.sort_by(|x, y| x.name.cmp(&y.name));
        let mut by_member: BTreeMap<String, (String, u16)> = BTreeMap::new();
        for i in candidates {
            let Some(owner) = i.owner.as_ref().filter(|o| o.application == s.application) else {
                continue;
            };
            if let Some((_, port)) = connected.iter().find(|(from, _)| *from == owner.module) {
                by_member
                    .entry(i.location.clone())
                    .or_insert((i.name.clone(), *port));
            }
        }
        by_member
            .into_iter()
            .map(|(member, (name, port))| (name, member, port))
            .collect()
    }

    /// The instances filling replica `replica` of `module` (the replica and its
    /// substitutes), each with whether its member can be reached.
    fn slot(&self, s: &NetworkSync, module: &str, replica: u8) -> Vec<(String, bool)> {
        slot_instances(&s.application, &s.project, module, replica, &self.observed)
            .into_iter()
            .map(|i| (i.name.clone(), !self.unavailable.contains(&i.location)))
            .collect()
    }
}

#[cfg(test)]
mod wait_tests {
    use super::*;

    #[test]
    fn ipv6_wait_records_then_expires() {
        let k = "wait-tests/instance";
        forget_ipv6_wait(k);
        assert!(
            ipv6_still_waiting_for(k, Duration::from_secs(60)),
            "first sight is still waiting"
        );
        assert!(
            !ipv6_still_waiting_for(k, Duration::ZERO),
            "the same sight has already expired when the wait is zero"
        );
        forget_ipv6_wait(k);
        assert!(
            !ipv6_still_waiting_for(k, Duration::ZERO),
            "a zero wait expires on first sight"
        );
        forget_ipv6_wait(k);
    }

    #[test]
    fn a_reachability_check_reads_answered_no_answer_and_unknown_apart() {
        use apelora_incus_adapter::ProbeRun;
        let run = |exit, timed_out, error: Option<&str>| {
            reach_of(Ok(ProbeRun {
                exit,
                timed_out,
                error: error.map(str::to_owned),
            }))
        };
        assert!(matches!(run(Some(0), false, None), Reach::Answered));
        for code in [1, 124] {
            assert!(matches!(run(Some(code), false, None), Reach::NoAnswer(_)));
        }
        assert!(matches!(run(None, true, None), Reach::NoAnswer(_)));
        // No tool, or Incus could not run it: nothing is known about the path.
        assert!(matches!(run(Some(127), false, None), Reach::Unknown(_)));
        assert!(matches!(run(Some(126), false, None), Reach::Unknown(_)));
        assert!(matches!(run(None, false, Some("no sh")), Reach::Unknown(_)));
        assert!(matches!(
            reach_of(Err(AdapterError::NotFound("x".into()))),
            Reach::Unknown(_)
        ));
        let c = reach_command("fd42::7".parse().expect("v6"), 8080);
        assert_eq!(&c[..2], ["sh", "-c"]);
        assert_eq!(&c[3..], ["apelora-reach", "fd42::7", "8080"]);
    }

    #[test]
    fn rejoin_holds_are_per_member_and_end() {
        let key = rejoin_key("p", "i", "m1");
        forget_rejoin_hold(&key);
        assert!(!rejoin_hold_over(&key), "a new hold has just started");
        assert!(
            !rejoin_hold_over(&rejoin_key("p", "i", "m2")),
            "a move starts another"
        );
        end_rejoin_hold("p", "i", "m1");
        assert!(rejoin_hold_over(&key));
        forget_rejoin_hold(&key);
        forget_rejoin_hold(&rejoin_key("p", "i", "m2"));
    }

    #[test]
    fn backends_match_the_listen_address_family() {
        let v4: IpAddr = "198.18.100.1".parse().expect("v4");
        let v6: IpAddr = "fd42::1".parse().expect("v6");
        let both = vec!["198.51.100.1/32".into(), "2001:db8:a::1/128".into()];
        assert_eq!(
            backend_for_listen(v4, both.clone()).map(|a| a.to_string()),
            Some("198.51.100.1".into())
        );
        assert_eq!(
            backend_for_listen(v6, both).map(|a| a.to_string()),
            Some("2001:db8:a::1".into())
        );
        assert!(backend_for_listen(v6, vec!["198.51.100.1/32".into()]).is_none());
    }
}
