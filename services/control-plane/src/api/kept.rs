// SPDX-License-Identifier: AGPL-3.0-only
//! What the cluster runs, kept for a moment for the pages that show it (ADR 0041).
//!
//! Every open application list, application page and design asks what runs, every few seconds.
//! Reading that from Incus takes it a second or more on a cluster with many instances, and the
//! answer is the same for everyone. So one reading serves all who ask within
//! [`Settings::inventory`], and while a reading is under way the others wait for it or get the one
//! before.
//!
//! **Only pages that show something use it.** A plan, a deployment, an operation and every check
//! before a change ask Incus itself (`Provider::instances`): a change decided on an old reading
//! could replace or remove a running module. What a caller may see is never kept either; it is
//! decided per request, from the database, before and after the reading.
//!
//! With a shared cache ([`super::shared_cache`]) several control planes read once between them.

use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use apelora_domain::{Instance, InstanceKind, Owner, ProviderMode};
use apelora_metrics::CACHE_READS;
use axum::http::StatusCode;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use tracing::Instrument as _;

use super::fabric_health::Reading;
use super::shared_cache::{Remote, Shared, Turn};
use super::{ApiError, AppState};

/// How long what the servers have left (CPU, memory, storage) is kept: it changes slowly, and
/// reading it asks every server.
const SERVERS: Duration = Duration::from_secs(10);
/// A failed reading is kept at most this long, so those who waited for it do not each try again.
const FAILURE: Duration = Duration::from_secs(1);
/// While a new reading is under way, the one before is shown up to this many times its own time.
const MEANWHILE: u32 = 3;

/// How long a reading of what runs is kept, unless `APELORA_INVENTORY_CACHE_SECS` says otherwise.
pub const DEFAULT_INVENTORY_SECS: u64 = 2;

/// `APELORA_INVENTORY_CACHE_SECS`: whole seconds from 0 to 60; 0 keeps nothing.
pub fn inventory_from_env(get: impl Fn(&str) -> Option<String>) -> Result<Duration, String> {
    let given = get("APELORA_INVENTORY_CACHE_SECS").filter(|v| !v.trim().is_empty());
    let secs = match given {
        None => DEFAULT_INVENTORY_SECS,
        Some(v) => v
            .trim()
            .parse::<u64>()
            .ok()
            .filter(|n| *n <= 60)
            .ok_or_else(|| {
                format!(
                    "APELORA_INVENTORY_CACHE_SECS: {v:?} is not a number of seconds from 0 to 60"
                )
            })?,
    };
    Ok(Duration::from_secs(secs))
}

/// The readings this process keeps.
pub struct Kept {
    inventory: Readings<Inventory>,
    servers: Readings<Servers>,
}

impl Kept {
    /// Keeps nothing: every page reads Incus itself. For tests, which change the cluster and look
    /// at once.
    pub fn nothing() -> Self {
        Self::new(Duration::ZERO, None)
    }

    pub fn new(inventory: Duration, shared: Option<Arc<Shared>>) -> Self {
        let servers = if inventory.is_zero() {
            Duration::ZERO
        } else {
            SERVERS
        };
        Self {
            inventory: Readings::new("instances", inventory, shared.clone()),
            servers: Readings::new("servers", servers, shared),
        }
    }
}

impl AppState {
    /// What runs in a sector (`None`: the home sector), for a page that shows it. `changed`: how
    /// long ago something was last changed that the page must already show.
    pub(super) async fn inventory_shown(
        &self,
        sector: Option<&str>,
        changed: Option<Duration>,
    ) -> Result<Seen<Inventory>, ApiError> {
        let (state, sector) = (self.clone(), sector.map(str::to_owned));
        let key = sector.clone().unwrap_or_default();
        self.kept
            .inventory
            .get(&key, changed, async move {
                let provider = super::sectors::provider_for(&state, sector.as_deref()).await?;
                Inventory::read(&provider).await
            })
            .await
    }

    /// The home sector's servers and what they have left, for a page that shows it.
    pub(super) async fn servers_shown(&self) -> Result<Seen<Servers>, ApiError> {
        let state = self.clone();
        self.kept
            .servers
            .get("", None, async move {
                let (clustered, readings) = super::fabric_health::read_servers(&state).await?;
                Ok(Servers {
                    clustered,
                    readings,
                })
            })
            .await
    }
}

/// What runs in one sector.
#[derive(Debug)]
pub struct Inventory {
    pub items: Vec<Instance>,
    /// False when Incus could not read them all although their servers are up: an instance it
    /// could not read would look like a missing one, and its application degraded.
    pub complete: bool,
    pub mode: ProviderMode,
    /// The managed instances by application, so a page of many applications does not compare each
    /// with every instance.
    by_application: HashMap<String, Vec<Instance>>,
}

impl Inventory {
    pub fn new(items: Vec<Instance>, complete: bool, mode: ProviderMode) -> Self {
        let mut by_application: HashMap<String, Vec<Instance>> = HashMap::new();
        for i in items.iter().filter(|i| i.managed) {
            if let Some(o) = &i.owner {
                by_application
                    .entry(o.application.clone())
                    .or_default()
                    .push(i.clone());
            }
        }
        Self {
            items,
            complete,
            mode,
            by_application,
        }
    }

    /// Asks Incus now.
    pub async fn read(provider: &apelora_incus_adapter::Provider) -> Result<Self, ApiError> {
        let items = provider.instances().await?;
        let complete = !items.iter().any(|i| i.unreachable)
            || provider
                .cluster_members()
                .await
                .is_ok_and(|members| apelora_domain::silent_members(&members, &items).is_empty());
        Ok(Self::new(items, complete, provider.mode()))
    }

    /// The managed instances of one application, in every project.
    pub fn of(&self, application: &str) -> &[Instance] {
        self.by_application
            .get(application)
            .map_or(&[], Vec::as_slice)
    }
}

/// The servers with their resources.
#[derive(Serialize, Deserialize)]
pub struct Servers {
    pub clustered: bool,
    pub(super) readings: Vec<Reading>,
}

/// How a reading is written into the shared cache.
trait Wire: Sized {
    fn write(&self) -> Option<Vec<u8>>;
    fn read(body: &[u8]) -> Option<Self>;
}

fn json<T: DeserializeOwned>(body: &[u8]) -> Option<T> {
    serde_json::from_slice(body).ok()
}

impl Wire for Servers {
    fn write(&self) -> Option<Vec<u8>> {
        serde_json::to_vec(self).ok()
    }
    fn read(body: &[u8]) -> Option<Self> {
        json(body)
    }
}

/// An instance with every field. [`Instance`] itself leaves some out of its JSON, because they are
/// not part of the API: a copy made from that JSON would say an instance has no packages.
#[derive(Serialize, Deserialize)]
struct WireInstance {
    name: String,
    project: String,
    kind: InstanceKind,
    status: String,
    location: String,
    architecture: String,
    description: String,
    managed: bool,
    owner: Option<Owner>,
    evacuate: Option<String>,
    unreachable: bool,
    limits: BTreeMap<String, String>,
    built_from: Option<String>,
    packages: Vec<String>,
    evacuated_from: Option<String>,
    networks: Vec<String>,
}

/// Names every field, without `..`: a new field of [`Instance`] does not compile until it is here.
macro_rules! same_fields {
    ($value:expr, $from:ident => $to:ident) => {{
        let $from {
            name,
            project,
            kind,
            status,
            location,
            architecture,
            description,
            managed,
            owner,
            evacuate,
            unreachable,
            limits,
            built_from,
            packages,
            evacuated_from,
            networks,
        } = $value;
        $to {
            name,
            project,
            kind,
            status,
            location,
            architecture,
            description,
            managed,
            owner,
            evacuate,
            unreachable,
            limits,
            built_from,
            packages,
            evacuated_from,
            networks,
        }
    }};
}

#[derive(Serialize, Deserialize)]
struct WireInventory {
    complete: bool,
    mode: ProviderMode,
    items: Vec<WireInstance>,
}

impl Wire for Inventory {
    fn write(&self) -> Option<Vec<u8>> {
        let items = self.items.iter().cloned();
        serde_json::to_vec(&WireInventory {
            complete: self.complete,
            mode: self.mode,
            items: items
                .map(|i| same_fields!(i, Instance => WireInstance))
                .collect(),
        })
        .ok()
    }
    fn read(body: &[u8]) -> Option<Self> {
        let w: WireInventory = json(body)?;
        let items = w
            .items
            .into_iter()
            .map(|i| same_fields!(i, WireInstance => Instance))
            .collect();
        Some(Self::new(items, w.complete, w.mode))
    }
}

/// A reading, and when it was begun.
pub struct Seen<T> {
    pub value: Arc<T>,
    pub at: jiff::Timestamp,
}

/// The last reading of one thing, good or failed.
struct Held<T> {
    result: Result<Arc<T>, ApiError>,
    at: jiff::Timestamp,
    started: Instant,
    finished: Instant,
    /// Kept until then.
    until: Instant,
}

impl<T> Held<T> {
    /// Whether it answers someone who asked at `asked`: it is still kept, or it was finished while
    /// they waited; and it was begun after the change they must see.
    fn answers(&self, asked: Instant, change: Option<Instant>) -> bool {
        (Instant::now() < self.until || self.finished >= asked) && self.shows(change)
    }

    fn shows(&self, change: Option<Instant>) -> bool {
        change.is_none_or(|c| self.started > c)
    }

    fn seen(&self) -> Result<Seen<T>, ApiError> {
        self.result.clone().map(|value| Seen { value, at: self.at })
    }
}

struct Slot<T> {
    held: Mutex<Option<Arc<Held<T>>>>,
    /// Held by the one who reads.
    reading: Arc<tokio::sync::Mutex<()>>,
}

impl<T> Slot<T> {
    fn last(&self) -> Option<Arc<Held<T>>> {
        self.held
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

/// Readings of one kind, by key.
struct Readings<T> {
    what: &'static str,
    keep: Duration,
    shared: Option<Arc<Shared>>,
    slots: Mutex<HashMap<String, Arc<Slot<T>>>>,
}

impl<T: Wire + Send + Sync + 'static> Readings<T> {
    fn new(what: &'static str, keep: Duration, shared: Option<Arc<Shared>>) -> Self {
        Self {
            what,
            keep,
            shared,
            slots: Mutex::default(),
        }
    }

    fn slot(&self, key: &str) -> Arc<Slot<T>> {
        let mut slots = self.slots.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(s) = slots.get(key) {
            return s.clone();
        }
        let slot = Arc::new(Slot {
            held: Mutex::new(None),
            reading: Arc::default(),
        });
        slots.insert(key.to_owned(), slot.clone());
        slot
    }

    /// The reading kept for `key`, or a new one made by `read`. However many ask, one reads; it
    /// goes on when the one who began it stops waiting.
    async fn get(
        &self,
        key: &str,
        changed: Option<Duration>,
        read: impl Future<Output = Result<T, ApiError>> + Send + 'static,
    ) -> Result<Seen<T>, ApiError> {
        if self.keep.is_zero() {
            let at = jiff::Timestamp::now();
            return Ok(Seen {
                value: Arc::new(read.await?),
                at,
            });
        }
        let asked = Instant::now();
        let change = changed.and_then(|ago| asked.checked_sub(ago));
        let slot = self.slot(key);
        let count = |how| CACHE_READS.inc(&[self.what, how]);
        if let Some(h) = slot.last().filter(|h| h.answers(asked, change)) {
            count("kept");
            return h.seen();
        }
        let turn = match slot.reading.clone().try_lock_owned() {
            Ok(turn) => turn,
            Err(_) => {
                let earlier = slot.last().filter(|h| {
                    h.result.is_ok()
                        && h.shows(change)
                        && asked < h.until + self.keep * (MEANWHILE - 1)
                });
                if let Some(h) = earlier {
                    count("kept");
                    return h.seen();
                }
                slot.reading.clone().lock_owned().await
            }
        };
        if let Some(h) = slot.last().filter(|h| h.answers(asked, change)) {
            count("waited");
            return h.seen();
        }
        let (what, keep, shared) = (self.what, self.keep, self.shared.clone());
        let name = format!("{what}:{key}");
        let done = tokio::spawn(
            async move {
                let held = Arc::new(fill(what, &name, keep, shared.as_deref(), change, read).await);
                *slot.held.lock().unwrap_or_else(PoisonError::into_inner) = Some(held.clone());
                drop(turn);
                held
            }
            .in_current_span(),
        );
        match done.await {
            Ok(held) => held.seen(),
            Err(e) if e.is_panic() => std::panic::resume_unwind(e.into_panic()),
            // Only when the process stops.
            Err(_) => Err(ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal",
                "the control plane is stopping",
            )),
        }
    }
}

/// Another control plane's reading when it is recent enough, otherwise one from Incus, which the
/// others then get.
async fn fill<T: Wire>(
    what: &'static str,
    key: &str,
    keep: Duration,
    shared: Option<&Shared>,
    change: Option<Instant>,
    read: impl Future<Output = Result<T, ApiError>>,
) -> Held<T> {
    let shows = |r: &Remote| {
        change.is_none_or(|c| {
            Instant::now()
                .checked_sub(r.age)
                .is_some_and(|started| started > c)
        })
    };
    let mut lock = None;
    if let Some(shared) = shared {
        match shared.turn(key, shows).await {
            Turn::Kept(r) => {
                if let Some(value) = T::read(&r.body) {
                    CACHE_READS.inc(&[what, "shared"]);
                    let now = Instant::now();
                    return Held {
                        result: Ok(Arc::new(value)),
                        at: r.at,
                        started: now.checked_sub(r.age).unwrap_or(now),
                        finished: now,
                        until: now + r.left.min(keep),
                    };
                }
                tracing::debug!(
                    key,
                    "the shared cache holds something that is not a reading; Incus is asked"
                );
            }
            Turn::Mine(l) => lock = Some(l),
            Turn::Alone => {}
        }
    }
    CACHE_READS.inc(&[what, "read"]);
    let (at, started) = (jiff::Timestamp::now(), Instant::now());
    let result = read.await.map(Arc::new);
    let finished = Instant::now();
    if let Some(shared) = shared {
        if let Some(body) = result.as_ref().ok().and_then(|v| v.write()) {
            shared.keep(key, at, finished - started, keep, &body).await;
        }
        if let Some(lock) = lock {
            shared.give_back(lock).await;
        }
    }
    let kept_for = if result.is_ok() {
        keep
    } else {
        keep.min(FAILURE)
    };
    Held {
        result,
        at,
        started,
        finished,
        until: finished + kept_for,
    }
}

#[cfg(test)]
#[path = "kept_tests.rs"]
mod tests;
