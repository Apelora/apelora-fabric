// SPDX-License-Identifier: AGPL-3.0-only
//! The Incus API addresses of one cluster, and the one in use (ADR 0029).
//!
//! Every member of an Incus cluster serves the whole API, so Apelora keeps a list: the
//! addresses given in the settings, in their order, then the members' addresses read from
//! Incus's member list, without this machine's own when a loopback address already leads
//! there. Requests go to the address in use. When it makes no connection, or a
//! read gets no answer, the request is tried at the next address, and the one that answers is
//! used from then on. An HTTP answer, an error included, never moves the client: Incus answered.
//! Each address is reached with the same identity and verified with the same trust (the pinned
//! cluster certificate, which every member presents, or the authority bundle).

use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use crate::AdapterError;

/// At most this many addresses per connection: a cluster has far fewer members, and a list
/// that grows past it is not a cluster's.
const MAX_ADDRESSES: usize = 32;
/// How often the members' addresses are read again from Incus.
pub(crate) const LEARN_EVERY: Duration = Duration::from_secs(300);

/// One address of the Incus API, with the HTTP client that verifies it.
#[derive(Debug)]
pub(crate) struct Endpoint {
    /// `host:port`, for logs and the metric (never for API error bodies).
    pub(crate) address: String,
    /// `https://<name the certificate is checked against>:<port>`, which the client's resolver
    /// sends to the address.
    pub(crate) base: String,
    pub(crate) http: reqwest::Client,
    /// How to open websockets (exec sessions); absent for plain-HTTP test clients.
    pub(crate) ws: Option<crate::shell::WsTarget>,
}

/// Builds the endpoint for one URL with the connection's identity and trust.
pub(crate) type Build = Arc<dyn Fn(&str) -> Result<Endpoint, AdapterError> + Send + Sync>;

/// `host:port` of a URL, the key that tells addresses apart.
pub(crate) fn address_of(url: &str) -> Result<String, AdapterError> {
    let u = reqwest::Url::parse(url.trim())
        .map_err(|e| AdapterError::InvalidConfig(format!("Incus URL: {e}")))?;
    let host = u
        .host_str()
        .ok_or_else(|| AdapterError::InvalidConfig("Incus URL has no host".into()))?;
    let port = u.port_or_known_default().unwrap_or(8443);
    Ok(format!("{host}:{port}"))
}

/// Whether a member's address leads to the Incus on this machine that a loopback address in the
/// list already reaches. Trying it after the loopback address would wait for the same server twice.
fn this_server(known: &[String], address: &str, ours: impl Fn(IpAddr) -> bool) -> bool {
    let parsed = |a: &str| a.parse::<SocketAddr>().ok();
    let Some(new) = parsed(address) else {
        return false;
    };
    known
        .iter()
        .filter_map(|k| parsed(k))
        .any(|k| k.ip().is_loopback() && k.port() == new.port())
        && ours(new.ip())
}

/// Whether this machine has the address: only then can a socket be bound to it.
fn is_ours(ip: IpAddr) -> bool {
    std::net::UdpSocket::bind((ip, 0)).is_ok()
}

/// The addresses of one connection (deploy, admin or a sector's), shared by its clones.
pub(crate) struct Endpoints {
    /// `deploy`, `admin` or `sector-<name>`: the metric's label.
    connection: RwLock<String>,
    list: RwLock<Vec<Arc<Endpoint>>>,
    current: AtomicUsize,
    build: Build,
    /// Read the members' addresses from Incus (`APELORA_INCUS_MEMBER_DISCOVERY`).
    learn: AtomicBool,
    learnt_at: tokio::sync::Mutex<Option<Instant>>,
}

impl std::fmt::Debug for Endpoints {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Endpoints")
            .field("addresses", &self.addresses())
            .field("current", &self.current.load(Ordering::Relaxed))
            .finish_non_exhaustive()
    }
}

impl Endpoints {
    /// The addresses in `urls` (comma-separated), in order, without repeats. At least one.
    pub(crate) fn new(urls: &str, build: Build, learn: bool) -> Result<Self, AdapterError> {
        let this = Self {
            connection: RwLock::new("incus".into()),
            list: RwLock::new(Vec::new()),
            current: AtomicUsize::new(0),
            build,
            learn: AtomicBool::new(learn),
            learnt_at: tokio::sync::Mutex::new(None),
        };
        for url in urls.split(',').map(str::trim).filter(|u| !u.is_empty()) {
            this.add(url)?;
        }
        if this.len() == 0 {
            return Err(AdapterError::InvalidConfig("no Incus URL given".into()));
        }
        Ok(this)
    }

    /// Adds `url` unless its address is known; `Ok(false)` when it was known or the list is full.
    fn add(&self, url: &str) -> Result<bool, AdapterError> {
        let address = address_of(url)?;
        if self.addresses().contains(&address) || self.len() >= MAX_ADDRESSES {
            return Ok(false);
        }
        let ep = (self.build)(url)?;
        let mut list = self.list.write().unwrap_or_else(|p| p.into_inner());
        if list.iter().any(|e| e.address == ep.address) {
            return Ok(false);
        }
        list.push(Arc::new(ep));
        Ok(true)
    }

    pub(crate) fn len(&self) -> usize {
        self.list.read().unwrap_or_else(|p| p.into_inner()).len()
    }

    pub(crate) fn addresses(&self) -> Vec<String> {
        self.list
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .map(|e| e.address.clone())
            .collect()
    }

    pub(crate) fn at(&self, i: usize) -> Option<Arc<Endpoint>> {
        self.list
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .get(i)
            .cloned()
    }

    /// The address in use.
    pub(crate) fn in_use(&self) -> Arc<Endpoint> {
        self.in_use_at().1
    }

    /// The address in use and its place in the list.
    pub(crate) fn in_use_at(&self) -> (usize, Arc<Endpoint>) {
        let list = self.list.read().unwrap_or_else(|p| p.into_inner());
        let i = self.current.load(Ordering::Acquire).min(list.len() - 1);
        (i, list[i].clone())
    }

    /// Where a request goes next, given the addresses it has tried: the address in use when it
    /// has not been tried (another request may have moved on already), else the first untried
    /// one after the last tried, in list order. `None` when every address has been tried.
    pub(crate) fn next(&self, tried: &[usize]) -> Option<usize> {
        let n = self.len();
        let current = self.current.load(Ordering::Acquire);
        if current < n && !tried.contains(&current) {
            return Some(current);
        }
        let last = tried.last().copied().unwrap_or(current);
        (1..=n).map(|k| (last + k) % n).find(|i| !tried.contains(i))
    }

    /// A request got its answer at `to` after `from` failed: use `to` from now on.
    pub(crate) fn settle(&self, from: usize, to: usize, why: &str) {
        if from == to {
            return;
        }
        let before = self.current.swap(to, Ordering::AcqRel);
        if before != to {
            self.switched(before, to, why);
        }
    }

    /// A change sent to `from` got no answer, and is not sent again: move on to the next
    /// address for the requests that follow, unless another request already did.
    pub(crate) fn leave(&self, from: usize, why: &str) {
        let n = self.len();
        if n < 2 {
            return;
        }
        let to = (from + 1) % n;
        if self
            .current
            .compare_exchange(from, to, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            self.switched(from, to, why);
        }
    }

    fn switched(&self, from: usize, to: usize, why: &str) {
        let name = |i| self.at(i).map(|e| e.address.clone()).unwrap_or_default();
        let connection = self.connection();
        tracing::warn!(
            connection = %connection,
            from = %name(from),
            to = %name(to),
            reason = why,
            "incus: moved to another member's address"
        );
        apelora_metrics::INCUS_ENDPOINT_SWITCHES.inc(&[&connection]);
        self.publish();
    }

    pub(crate) fn connection(&self) -> String {
        self.connection
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    pub(crate) fn rename(&self, name: &str) {
        name.clone_into(&mut self.connection.write().unwrap_or_else(|p| p.into_inner()));
        self.publish();
    }

    pub(crate) fn set_learning(&self, on: bool) {
        self.learn.store(on, Ordering::Release);
    }

    /// Sets `apelora_incus_endpoint_position` (1 for the first address) and
    /// `apelora_incus_endpoints` for this connection. Addresses are not labels: the metric
    /// families carry no identifiers; the log line of each move names them.
    pub(crate) fn publish(&self) {
        let connection = self.connection();
        let position = self.current.load(Ordering::Acquire) + 1;
        apelora_metrics::INCUS_ENDPOINT.set(&[&connection], position as f64);
        apelora_metrics::INCUS_ENDPOINTS.set(&[&connection], self.len() as f64);
    }

    /// Whether the members' addresses are due to be read again; marks them as being read, so
    /// that concurrent requests do not all read them. The guard is released when dropped.
    pub(crate) fn learning_due(&self) -> Option<tokio::sync::MutexGuard<'_, Option<Instant>>> {
        if !self.learn.load(Ordering::Acquire) {
            return None;
        }
        let mut at = self.learnt_at.try_lock().ok()?;
        if at.is_some_and(|t| t.elapsed() < LEARN_EVERY) {
            return None;
        }
        *at = Some(Instant::now());
        Some(at)
    }

    /// Adds the members' addresses Incus listed (after the ones already known).
    pub(crate) fn learn(&self, urls: impl IntoIterator<Item = String>) {
        let mut added = Vec::new();
        for url in urls {
            if address_of(&url).is_ok_and(|a| this_server(&self.addresses(), &a, is_ours)) {
                continue;
            }
            match self.add(&url) {
                Ok(true) => added.push(address_of(&url).unwrap_or_default()),
                Ok(false) => {}
                // Not an address this connection can use (another scheme, no host): say so once
                // in the log, and go on with the rest.
                Err(e) => {
                    tracing::debug!(connection = %self.connection(), error = %e, "incus: a member's address is not used");
                }
            }
        }
        if !added.is_empty() {
            tracing::info!(
                connection = %self.connection(),
                added = %added.join(","),
                "incus: learnt members' addresses from the cluster"
            );
            self.publish();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn this_machines_own_address_is_not_a_second_server() {
        let mine: IpAddr = "192.0.2.1".parse().expect("an address");
        let same = |known: &[&str], address: &str| {
            let known: Vec<String> = known.iter().map(|k| (*k).to_owned()).collect();
            this_server(&known, address, |ip| ip == mine)
        };
        assert!(same(&["127.0.0.1:8443"], "192.0.2.1:8443"));
        assert!(same(&["192.0.2.2:8443", "[::1]:8443"], "192.0.2.1:8443"));
        assert!(
            !same(&["127.0.0.1:8443"], "192.0.2.2:8443"),
            "another server"
        );
        assert!(!same(&["127.0.0.1:18443"], "192.0.2.1:8443"), "a tunnel");
        assert!(
            !same(&["192.0.2.2:8443"], "192.0.2.1:8443"),
            "no loopback address in use"
        );
        assert!(!same(&["127.0.0.1:8443"], "node-1.example.internal:8443"));
    }

    #[test]
    fn a_machine_knows_its_own_addresses() {
        assert!(is_ours("127.0.0.1".parse().expect("an address")));
        // Reserved for documentation: no machine has it.
        assert!(!is_ours("192.0.2.1".parse().expect("an address")));
    }
}
