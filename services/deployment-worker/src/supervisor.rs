// SPDX-License-Identifier: AGPL-3.0-only
//! The replica supervisor (Phase 08, M1/M2): restores lost replicas of stateless modules.
//!
//! It compares each application's last deployment (`application_deployments`) with Incus and
//! queues an ordinary `instance.create` job for a missing stateless replica — or
//! `instance.start` for one that stopped although it should run, unless it was stopped on
//! purpose through Apelora (its latest lifecycle job is a stop) — unless a job for
//! that instance is already in flight or failed within the back-off window. Instance creation
//! is idempotent, so two supervisors racing still produce one instance. Singleton and stateful
//! modules are never recreated automatically: they are reported and left to an operator.
//! Every recreation is audited; afterwards the application's network rules are re-synced so
//! the new replica's address joins its address set.
//!
//! A member that fails (Incus reports it Offline for longer than the recovery delay) keeps its
//! instances: Incus cannot move them, and its healing stays off. A stateless replica whose
//! every instance is on a failed member gets a *substitute* on another member
//! (`<replica>-s<n>`, same labels). When the member is back, the slot holds two instances and
//! the one that keeps replicas apart stays, else the one that serves the service address; the
//! other is retired (deleted) once the one kept serves. Both are audited.
//!
//! Each pass also observes the health of running service replicas ([`crate::health`]) and
//! restarts a stateless replica that keeps failing its port check, and re-applies a load
//! balancer's health check when OVN has stopped checking one of its backends
//! ([`crate::check_repair`]).
//!
//! Only one worker supervises at a time: the holder of the `replica-supervisor` leader lease in
//! PostgreSQL ([`LeaderLease`], ADR 0011). The others skip their passes and take over within
//! [`LEADER_LEASE_SECS`] once the holder stops renewing. Every write of a pass (a queued job
//! with its audit row, a health record) runs in a transaction that first checks the lease is
//! still held at its generation, so a leader that stalled past its lease writes nothing.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use apelora_domain::Instance;
use apelora_domain::health::HealthPolicy;
use apelora_domain::network::{Connection, discovery_env, network_name, with_discovery};
use apelora_domain::plan::{
    Availability, DesiredModule, PlanAction, deploy_spec, plan, slot_instances, substitute_name,
};
use apelora_incus_adapter::{AdapterError, Provider};
use apelora_persistence::{
    Leadership, Pool, Priority, StoreError, acquire_leadership, begin_fenced, renew_leadership,
};
use serde_json::{Value, json};
use tokio::sync::watch;
use uuid::Uuid;

use crate::health::HealthWatch;

/// After a failed recreation, wait this long before trying again.
pub(crate) const BACKOFF_SECS: i64 = 300;

/// A failed network sync is queued again after this many seconds.
const SYNC_RETRY_SECS: f64 = 60.0;

/// After an upgrade, how many deployments one pass syncs because another Apelora version synced
/// them last: a large installation is worked through over several passes.
const VERSION_SYNCS_PER_PASS: usize = 20;

/// The least time between two such syncs of one deployment. While two versions run together, the
/// older worker may run the sync and record itself.
const VERSION_SYNC_AGAIN: Duration = Duration::from_secs(300);

/// A condition that persists across passes (a missing stateful instance) is logged again at
/// most this often, and at once when it changes.
const REPEAT_LOG_AFTER: Duration = Duration::from_secs(600);

/// The `should_report` key for "the instance list could not be read" (not an instance name).
const INSTANCES_KEY: &str = "(instances)";

/// How long a stopped replica that an evacuation or a restore moved
/// (`volatile.evacuate.origin`) is left for Incus to start before the supervisor starts it
/// (issue #52). Incus starts a moved container a few seconds after the move; this is a margin
/// over that, not a measured bound.
const MOVE_START_GRACE: Duration = Duration::from_secs(60);
/// How long one pass goes on starting the checks of another application. They ask Incus one
/// question after another, which takes minutes when a server is slow, and a replica that is lost
/// meanwhile is only seen by the next pass. The applications left over come first in that one.
const CHECK_BUDGET: Duration = Duration::from_secs(30);

/// Remembers since when each member has been offline, so a short outage (a reboot, a network
/// blip) does not trigger recovery: hysteresis across passes.
#[derive(Debug)]
pub struct Supervisor {
    recover_after: Duration,
    offline_since: HashMap<String, Instant>,
    health: HealthWatch,
    /// What was last reported per instance (`project/name`) and when, so a lasting condition
    /// is not logged on every pass.
    reported: HashMap<String, (String, Instant)>,
    /// The member list could not be read on the previous pass.
    members_unreadable: bool,
    /// The leader lease the current pass writes under; `None` for one-shot passes (tests).
    leadership: Option<Leadership>,
    /// Failed members: fencing and restarts on shared storage (HA slice B, ADR 0013).
    recovery: crate::recovery::Recovery,
    /// Spread stateless replicas that share a member (`APELORA_REBALANCE=1`). Off unless set:
    /// a move stops a container briefly.
    rebalance: bool,
    /// Where each deployment's instances were on the previous pass (`replica_layout`), so a
    /// replica that moved, a member that came back and a drain that started or ended re-sync
    /// its service addresses.
    layouts: HashMap<(uuid::Uuid, String), String>,
    /// When each deployment was last synced because another Apelora version synced it last.
    version_syncs: HashMap<(uuid::Uuid, String), Instant>,
    /// Since when each stopped replica that Incus moved (`project/name`) has been seen stopped,
    /// so Incus gets [`MOVE_START_GRACE`] to start it before the supervisor does.
    moved_stopped_since: HashMap<String, Instant>,
    move_grace: Duration,
    /// Load balancer backends OVN has stopped checking, and when their health check was last
    /// re-applied ([`crate::check_repair`]).
    checks: crate::check_repair::CheckRepair,
    /// How long a pass goes on starting the checks of another application.
    check_budget: Duration,
    /// The deployment (application, project) whose checks come first in the next pass.
    check_next: Option<(uuid::Uuid, String)>,
}

/// The network sync of a recorded deployment, as the supervisor and `network.resync` queue it;
/// `None` when the deployment does not enforce connections (it has no application network) or
/// its record cannot be read.
pub fn sync_request_for(
    d: &apelora_persistence::DeploymentRecord,
) -> Option<apelora_domain::network::SyncRequest> {
    let desired: Vec<DesiredModule> = serde_json::from_value(d.desired.clone()).ok()?;
    let connections: Vec<Connection> = serde_json::from_value(d.connections.clone()?).ok()?;
    let published: Vec<apelora_domain::network::Published> = d
        .published
        .clone()
        .and_then(|p| serde_json::from_value(p).ok())
        .unwrap_or_default();
    Some(
        apelora_domain::network::SyncRequest::for_deployment(
            &d.application,
            &d.project,
            d.uplink.as_deref()?,
            &desired,
            &connections,
            d.service_range.as_deref(),
        )
        .with_published(&published),
    )
}

/// Where a deployment's instances are, for noticing a change: each instance with its member, its
/// status (a moved replica serves once it runs), and whether that member is unavailable or the
/// instance is being drained from it.
fn replica_layout(
    d: &apelora_persistence::DeploymentRecord,
    observed: &[Instance],
    unavailable: &[String],
    drains: &[apelora_persistence::drains::Drain],
) -> String {
    let mut parts: Vec<String> = observed
        .iter()
        .filter(|i| {
            i.project == d.project
                && i.owner
                    .as_ref()
                    .is_some_and(|o| o.application == d.application)
        })
        .map(|i| {
            let down = unavailable.contains(&i.location);
            let draining = drains.iter().any(|x| {
                x.project == i.project && x.instance == i.name && x.from_member == i.location
            });
            format!(
                "{}@{} {}{}{}",
                i.name,
                i.location,
                i.status,
                if down { " down" } else { "" },
                if draining { " draining" } else { "" }
            )
        })
        .collect();
    parts.sort();
    parts.join(",")
}

/// The leader lease the replica supervisor runs under.
pub const LEADER_LEASE: &str = "replica-supervisor";
/// How long the lease lasts unless renewed; a new leader takes over this long after the old one
/// stopped renewing.
pub const LEADER_LEASE_SECS: f64 = 15.0;
/// How often the holder renews the lease and the others try to take it.
pub const LEADER_RENEW_EVERY: Duration = Duration::from_secs(5);

/// One process's view of a leader lease: renews it while held, tries to take it otherwise, and
/// logs every change of leadership at info.
#[derive(Debug)]
pub struct LeaderLease {
    name: String,
    holder: String,
    ttl_secs: f64,
    held: Option<Leadership>,
}

impl LeaderLease {
    pub fn new(name: &str, holder: &str, ttl_secs: f64) -> Self {
        LeaderLease {
            name: name.to_owned(),
            holder: holder.to_owned(),
            ttl_secs,
            held: None,
        }
    }

    /// Renews the lease if held, otherwise tries to take it. Returns the leadership now held.
    /// When the database cannot be reached the lease is kept as it was: writes are fenced, so a
    /// lease that expired meanwhile cannot be used to write.
    pub async fn tick(&mut self, pool: &Pool) -> Option<Leadership> {
        match self.held.take() {
            Some(l) => match renew_leadership(pool, &l, self.ttl_secs).await {
                Ok(()) => self.held = Some(l),
                Err(StoreError::Conflict(_)) => {
                    tracing::info!(lease = %l.name, holder = %l.holder, generation = l.generation, "leader: lease lost (it expired or another worker took it); no longer acting as the leader");
                }
                Err(e) => {
                    tracing::warn!(lease = %l.name, error = %e, "leader: cannot renew the lease; writes stay fenced until it is renewed");
                    self.held = Some(l);
                }
            },
            None => match acquire_leadership(pool, &self.name, &self.holder, self.ttl_secs).await {
                Ok(Some(l)) => {
                    tracing::info!(lease = %l.name, holder = %l.holder, generation = l.generation, "leader: lease acquired; acting as the leader");
                    self.held = Some(l);
                }
                Ok(None) => {}
                Err(e) => {
                    tracing::warn!(lease = %self.name, error = %e, "leader: cannot read the lease; not acting as the leader")
                }
            },
        }
        self.held.clone()
    }
}

/// Queues a job at `priority` on the caller's transaction: what the supervisor queues to bring
/// lost or unhealthy replicas and their networks back is recovery work (ADR 0026).
pub(crate) async fn enqueue_at(
    conn: &mut apelora_persistence::PgConnection,
    priority: Priority,
    (kind, application_id, payload): (&str, Option<Uuid>, &Value),
) -> Result<apelora_persistence::Enqueued, StoreError> {
    let origin = apelora_persistence::JobOrigin {
        priority: Some(priority),
        ..Default::default()
    };
    apelora_persistence::enqueue_job_from(conn, kind, application_id, payload, None, &origin).await
}

/// Queues a job at `priority` and its audit row in one transaction, fenced by `lease` when one
/// is held. `detail` gets the new job's id.
async fn queue_audited(
    pool: &Pool,
    lease: Option<&Leadership>,
    priority: Priority,
    job: (&str, Option<Uuid>, &Value),
    action: &str,
    target: &str,
    detail: impl FnOnce(Uuid) -> Value,
) -> Result<Uuid, StoreError> {
    let mut tx = begin_fenced(pool, lease).await?;
    let job = enqueue_at(&mut tx, priority, job).await?.id();
    apelora_persistence::audit(&mut *tx, "supervisor", action, target, &detail(job)).await?;
    tx.commit().await?;
    Ok(job)
}

/// Queues a network sync of the application, fenced by the supervisor's lease.
async fn queue_network_sync(
    pool: &Pool,
    lease: Option<&Leadership>,
    application_id: Uuid,
    sync: &apelora_domain::network::SyncRequest,
    priority: Priority,
) -> Result<(), StoreError> {
    let payload = serde_json::to_value(sync).map_err(|e| StoreError::Conflict(e.to_string()))?;
    let mut tx = begin_fenced(pool, lease).await?;
    enqueue_at(
        &mut tx,
        priority,
        ("network.sync", Some(application_id), &payload),
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

/// Counts a replica action for metrics (`queued`, or `deferred` by a job in flight or the
/// back-off after a failure).
pub(crate) fn count_action(action: &str, outcome: &str) {
    apelora_metrics::SUPERVISOR_ACTIONS.inc(&[action, outcome]);
}

/// One supervision pass with no memory: offline members count as failed at once, and one
/// failing health observation is enough to act.
pub async fn supervise_once(pool: &Pool, provider: &Provider) -> Result<Vec<String>, StoreError> {
    Supervisor::new(Duration::ZERO)
        .with_health(HealthPolicy::immediate())
        .pass(pool, provider)
        .await
}

impl Supervisor {
    pub fn new(recover_after: Duration) -> Self {
        Supervisor {
            recover_after,
            offline_since: HashMap::new(),
            health: HealthWatch::new(HealthPolicy::default()),
            reported: HashMap::new(),
            members_unreadable: false,
            layouts: HashMap::new(),
            version_syncs: HashMap::new(),
            moved_stopped_since: HashMap::new(),
            move_grace: MOVE_START_GRACE,
            leadership: None,
            recovery: crate::recovery::Recovery::default(),
            rebalance: false,
            checks: crate::check_repair::CheckRepair::new(crate::check_repair::CHECK_GRACE),
            check_budget: CHECK_BUDGET,
            check_next: None,
        }
    }

    /// How long a load balancer backend may report `unknown` before its health check is
    /// re-applied ([`crate::check_repair::CHECK_GRACE`] unless set).
    pub fn with_check_grace(mut self, grace: Duration) -> Self {
        self.checks = crate::check_repair::CheckRepair::new(grace);
        self
    }

    /// How long a pass goes on with the checks of further applications ([`CHECK_BUDGET`] unless
    /// set).
    pub fn with_check_budget(mut self, budget: Duration) -> Self {
        self.check_budget = budget;
        self
    }

    /// How long a stopped replica that Incus moved is left for Incus to start.
    pub fn with_move_grace(mut self, grace: Duration) -> Self {
        self.move_grace = grace;
        self
    }

    /// Spread stateless replicas that landed on the same member (slice C).
    pub fn with_rebalance(mut self, on: bool) -> Self {
        self.rebalance = on;
        self
    }

    /// Restarts on shared storage after fencing, with this fence probe (ADR 0013).
    pub fn with_recovery(mut self, recovery: crate::recovery::Recovery) -> Self {
        self.recovery = recovery;
        self
    }

    /// One pass as the holder of `lease`, or `None` without a pass when this process does not
    /// lead. Leadership that is new (a takeover, or regained after losing it) starts from a clean
    /// memory: what was observed under an earlier leadership may be stale.
    pub async fn pass_if_leader(
        &mut self,
        pool: &Pool,
        provider: &Provider,
        lease: Option<Leadership>,
    ) -> Result<Option<Vec<String>>, StoreError> {
        let Some(lease) = lease else {
            self.leadership = None;
            return Ok(None);
        };
        if self.leadership.as_ref().map(|l| l.generation) != Some(lease.generation) {
            self.offline_since.clear();
            self.reported.clear();
            self.health.forget();
            self.recovery.forget();
            self.checks.forget();
            self.members_unreadable = false;
        }
        self.leadership = Some(lease);
        self.pass(pool, provider).await.map(Some)
    }

    /// Whether `condition` of `instance` should be logged now: it is new, it changed, or it was
    /// last logged longer than [`REPEAT_LOG_AFTER`] ago.
    fn should_report(&mut self, instance: &str, condition: &str) -> bool {
        let now = Instant::now();
        match self.reported.get(instance) {
            Some((c, at)) if c == condition && now.duration_since(*at) < REPEAT_LOG_AFTER => false,
            _ => {
                self.reported
                    .insert(instance.to_owned(), (condition.to_owned(), now));
                true
            }
        }
    }

    pub fn with_health(mut self, policy: HealthPolicy) -> Self {
        self.health = HealthWatch::new(policy);
        self
    }

    /// The numeric user readiness commands run as inside instances.
    pub fn with_probe_uid(mut self, uid: u32) -> Self {
        self.health.set_probe_uid(uid);
        self
    }

    /// One supervision pass. Returns the instances it queued for creation, restart or retirement.
    pub async fn pass(
        &mut self,
        pool: &Pool,
        provider: &Provider,
    ) -> Result<Vec<String>, StoreError> {
        // Failed members first: fencing and restarts on shared storage are decided before
        // anything else, and recorded even when no application is deployed.
        let mut recovered = self
            .recovery
            .pass(pool, provider, self.leadership.as_ref())
            .await?;
        let deployments = apelora_persistence::list_deployments(pool).await?;
        if deployments.is_empty() {
            return Ok(recovered);
        }
        let observed = match provider.instances().await {
            Ok(o) => {
                if self.reported.remove(INSTANCES_KEY).is_some() {
                    tracing::info!("supervisor: instances are readable again");
                }
                o
            }
            Err(e) => {
                // Without an inventory nothing can be decided safely. A lasting condition: said
                // when it starts, then at most every ten minutes.
                if self.should_report(INSTANCES_KEY, "unreadable") {
                    tracing::warn!(error = %e, "supervisor: cannot read instances; passes are skipped until they can be read");
                } else {
                    tracing::debug!(error = %e, "supervisor: instances still unreadable; pass skipped");
                }
                return Ok(Vec::new());
            }
        };
        // Instances on a member that is not Online (evacuated, being evacuated, offline) are
        // Incus's to handle: restarting them would fight a maintenance evacuation.
        let members = match provider.cluster_members().await {
            Ok(m) => {
                if std::mem::take(&mut self.members_unreadable) {
                    tracing::info!("supervisor: the cluster member list is readable again");
                }
                Some(m)
            }
            Err(e) => {
                if !std::mem::replace(&mut self.members_unreadable, true) {
                    tracing::warn!(error = %e, "supervisor: cannot read the cluster members; offline detection and substitutes are skipped until they can be read");
                } else {
                    tracing::debug!(error = %e, "supervisor: cluster members still unreadable");
                }
                None
            }
        };
        let members_known = members.is_some();
        let members = members.unwrap_or_default();
        let unavailable: Vec<String> = members
            .iter()
            .filter(|m| m.status != "Online")
            .map(|m| m.name.clone())
            .collect();
        let drains = apelora_persistence::drains::active_drains(pool).await?;
        let now = Instant::now();
        // Without the member list nothing is known about members: keep what was known.
        self.offline_since.retain(|name, since| {
            if !members_known {
                return true;
            }
            let still = members
                .iter()
                .any(|m| &m.name == name && m.status == "Offline");
            if !still {
                tracing::info!(member = %name, offline_secs = since.elapsed().as_secs(), "supervisor: member is no longer offline");
            }
            still
        });
        for m in members.iter().filter(|m| m.status == "Offline") {
            self.offline_since.entry(m.name.clone()).or_insert_with(|| {
                tracing::warn!(member = %m.name, message = %m.message, "supervisor: member is offline");
                now
            });
        }
        let failed: Vec<String> = self
            .offline_since
            .iter()
            .filter(|_| members_known)
            .filter(|(_, since)| now.duration_since(**since) >= self.recover_after)
            .map(|(name, _)| name.clone())
            .collect();
        // A stopped replica that Incus moved: remembered from the first pass that sees it, and
        // forgotten once it runs or no longer carries the move.
        let moved_stopped: Vec<String> = observed
            .iter()
            .filter(|i| i.status == "Stopped" && i.evacuated_from.is_some())
            .map(|i| format!("{}/{}", i.project, i.name))
            .collect();
        self.moved_stopped_since
            .retain(|k, _| moved_stopped.contains(k));
        for k in moved_stopped {
            self.moved_stopped_since.entry(k).or_insert(now);
        }
        let mut recreated = std::mem::take(&mut recovered);
        let mut version_syncs = 0;
        let mut to_check = Vec::new();
        for d in &deployments {
            let desired = match serde_json::from_value::<Vec<DesiredModule>>(d.desired.clone()) {
                Ok(desired) => desired,
                Err(e) => {
                    if self.should_report(
                        &format!("application:{}", d.application),
                        "unreadable record",
                    ) {
                        tracing::warn!(application = %d.application, project = %d.project, error = %e, "supervisor: unreadable deployment record; the application is not supervised");
                    }
                    continue;
                }
            };
            let connections: Option<Vec<Connection>> = d
                .connections
                .clone()
                .and_then(|c| serde_json::from_value(c).ok());
            // An instance Incus could not read on a server that is up may be running, stopped or
            // gone: nothing is decided about its application until it can be read. The others
            // are supervised as usual.
            let unread: Vec<&str> = desired
                .iter()
                .flat_map(|x| (1..=x.replicas.max(1)).map(move |r| (&x.module, r)))
                .flat_map(|(module, r)| {
                    slot_instances(&d.application, &d.project, module, r, &observed)
                })
                .filter(|i| i.unreachable && !unavailable.contains(&i.location))
                .map(|i| i.name.as_str())
                .collect();
            let unread_key = format!("unread:{}/{}", d.project, d.application);
            if unread.is_empty() {
                if self.reported.remove(&unread_key).is_some() {
                    tracing::info!(application = %d.application, project = %d.project, "supervisor: the application's instances are readable again");
                }
            } else {
                if self.should_report(&unread_key, "unread") {
                    tracing::warn!(application = %d.application, project = %d.project, instances = %unread.join(","), "supervisor: Incus could not read these instances; the application is not supervised until it can");
                }
                continue;
            }
            let p = plan(&d.application, &d.project, &desired, &observed);
            // Recreated and substituted instances get the same discovery environment (ADR 0004).
            let addresses: std::collections::BTreeMap<String, String> =
                apelora_persistence::service_addresses(pool, d.application_id, &d.project)
                    .await?
                    .into_iter()
                    .collect();
            let mut queued_here = 0;
            // A rolling update holds two instances in a slot on purpose and its new replica is
            // still warming up: its slots and health are the update's until it ends.
            let updating =
                apelora_persistence::lifecycle::active_operation_kind(pool, d.application_id)
                    .await?
                    .as_deref()
                    == Some("update");
            if updating {
                tracing::debug!(application = %d.application, "supervisor: a rolling update is running; its replica slots and health restarts wait for it");
            }
            // Replica slots first: substitutes for replicas stranded on a failed member, and
            // retirement of the extra instance once that member is back.
            let mut handled: Vec<String> = Vec::new();
            // Who serves the application's service addresses, read once a slot holds two.
            let mut serving: Option<Vec<String>> = None;
            for da in desired
                .iter()
                .filter(|x| x.availability == Availability::Stateless && !updating)
            {
                for replica in 1..=da.replicas.max(1) {
                    let slot =
                        slot_instances(&d.application, &d.project, &da.module, replica, &observed);
                    if slot.is_empty() {
                        continue;
                    }
                    if slot.iter().all(|i| failed.contains(&i.location)) {
                        handled.extend(slot.iter().map(|i| i.name.clone()));
                        let Some(name) = (1..=9)
                            .map(|n| substitute_name(&d.application, &da.module, replica, n))
                            .find(|n| {
                                !observed
                                    .iter()
                                    .any(|i| i.project == d.project && &i.name == n)
                            })
                        else {
                            let slot_key = format!("{}/{}/{replica}", d.application, da.module);
                            if self.should_report(&slot_key, "no substitute name") {
                                tracing::warn!(application = %d.application, project = %d.project, module = %da.module, replica, "supervisor: no substitute name left");
                            }
                            continue;
                        };
                        if apelora_persistence::job_in_flight(
                            pool,
                            "instance.create",
                            &d.project,
                            &name,
                        )
                        .await?
                            || apelora_persistence::job_failed_recently(
                                pool,
                                "instance.create",
                                &d.project,
                                &name,
                                BACKOFF_SECS,
                            )
                            .await?
                        {
                            tracing::debug!(application = %d.application, instance = %format!("{}/{name}", d.project), "supervisor: substitute already queued or failed recently; not queued again");
                            count_action("substitute", "deferred");
                            continue;
                        }
                        let uplink = d.uplink.as_deref().filter(|_| connections.is_some());
                        let mut spec = with_discovery(
                            deploy_spec(&d.application, &d.project, da, replica, uplink),
                            &discovery_env(
                                &d.application,
                                &da.module,
                                connections.as_deref().unwrap_or_default(),
                                &addresses,
                            ),
                        );
                        spec.name = name.clone();
                        let payload = serde_json::to_value(&spec)
                            .map_err(|e| StoreError::Conflict(e.to_string()))?;
                        let stranded: Vec<String> = slot
                            .iter()
                            .map(|i| format!("{} on {}", i.name, i.location))
                            .collect();
                        queue_audited(
                            pool,
                            self.leadership.as_ref(),
                            Priority::Recovery,
                            ("instance.create", Some(d.application_id), &payload),
                            "application.replica.substitute",
                            &format!("{}/{name}", d.project),
                            |job| json!({ "application": d.application, "module": da.module, "replica": replica, "stranded": stranded, "jobId": job }),
                        )
                        .await?;
                        tracing::info!(application = %d.application, instance = %name, ?stranded, "supervisor: substituting a replica stranded on a failed member");
                        count_action("substitute", "queued");
                        recreated.push(name);
                        queued_here += 1;
                    } else if slot.len() > 1
                        && slot.iter().all(|i| !unavailable.contains(&i.location))
                    {
                        // Decide once: a retirement already under way is never reversed.
                        let mut retiring = false;
                        for i in &slot {
                            retiring |= apelora_persistence::job_in_flight(
                                pool,
                                "instance.delete",
                                &d.project,
                                &i.name,
                            )
                            .await?;
                        }
                        if retiring {
                            tracing::debug!(application = %d.application, module = %da.module, replica, "supervisor: a duplicate is already being retired");
                            handled.extend(slot.iter().map(|i| i.name.clone()));
                            continue;
                        }
                        // Decide only when every instance runs (a returning member's instances
                        // may still be starting; the restart below may start them).
                        if slot.iter().any(|i| i.status != "Running") {
                            tracing::debug!(application = %d.application, module = %da.module, replica, "supervisor: duplicate replicas, not all running yet; deciding later");
                            continue;
                        }
                        handled.extend(slot.iter().map(|i| i.name.clone()));
                        if serving.is_none() {
                            match serving_instances(provider, &d.project, &d.application).await {
                                Ok(s) => serving = Some(s),
                                Err(e) => {
                                    tracing::debug!(application = %d.application, error = %e, "supervisor: cannot read who serves the service addresses; deciding on duplicate replicas later");
                                    continue;
                                }
                            }
                        }
                        let serving = serving.as_deref().unwrap_or_default();
                        let Some(keep) = keeper(&slot, &observed, serving) else {
                            continue;
                        };
                        // The instance kept joins the service address before the other leaves
                        // it: a returning replica first settles and is checked from another
                        // member (`network::JOIN_SETTLE`, ADR 0021), and retiring the one that
                        // serves meanwhile shrank the service (lab, 2026-12-12, S10).
                        if !serving.contains(&keep.name)
                            && slot.iter().any(|i| serving.contains(&i.name))
                        {
                            tracing::info!(application = %d.application, kept = %keep.name, "supervisor: duplicate replicas; the one kept joins its service address before the other is retired");
                            continue;
                        }
                        for other in slot.iter().filter(|i| i.name != keep.name) {
                            if apelora_persistence::job_in_flight(
                                pool,
                                "instance.delete",
                                &d.project,
                                &other.name,
                            )
                            .await?
                            {
                                continue;
                            }
                            queue_audited(
                                pool,
                                self.leadership.as_ref(),
                                Priority::Normal,
                                ("instance.delete", Some(d.application_id), &json!({ "project": d.project, "name": other.name })),
                                "application.replica.retire",
                                &format!("{}/{}", d.project, other.name),
                                |job| json!({ "application": d.application, "module": da.module, "replica": replica, "kept": keep.name, "jobId": job }),
                            )
                            .await?;
                            tracing::info!(application = %d.application, instance = %other.name, kept = %keep.name, "supervisor: retiring a duplicate replica");
                            count_action("retire", "queued");
                            recreated.push(other.name.clone());
                            queued_here += 1;
                        }
                    }
                }
            }
            for item in p.items.iter().filter(|i| !handled.contains(&i.instance)) {
                let Some(da) = desired.iter().find(|x| x.module == item.module) else {
                    continue;
                };
                // Missing → recreate; kept but stopped although it should run → restart.
                let stopped = item.action == PlanAction::Keep
                    && da.spec.start
                    && observed.iter().any(|i| {
                        i.project == d.project
                            && i.name == item.instance
                            && i.status == "Stopped"
                            && !unavailable.contains(&i.location)
                    });
                // Its create job ended before it had its volumes or secrets: nothing but that job
                // finishes it, and doing it again goes on where it stopped (ADR 0033).
                let unfinished = matches!(item.action, PlanAction::Replace | PlanAction::Rebuild)
                    && item
                        .outdated
                        .iter()
                        .all(|p| p == "volumes" || p == "secrets")
                    && observed.iter().any(|i| {
                        i.project == d.project
                            && i.name == item.instance
                            && !unavailable.contains(&i.location)
                            && i.built_from
                                .as_deref()
                                .is_some_and(|b| apelora_domain::plan::waits_for(b).is_some())
                    });
                if item.action != PlanAction::Create && !stopped && !unfinished {
                    continue;
                }
                let kind = if stopped {
                    "instance.start"
                } else {
                    "instance.create"
                };
                // A new instance is stopped in Incus until its create job has started it.
                let in_flight =
                    apelora_persistence::job_in_flight(pool, kind, &d.project, &item.instance)
                        .await?
                        || (stopped
                            && apelora_persistence::job_in_flight(
                                pool,
                                "instance.create",
                                &d.project,
                                &item.instance,
                            )
                            .await?);
                if da.availability != Availability::Stateless {
                    // Still being created or started by a job: nothing is lost yet.
                    let instance = format!("{}/{}", d.project, item.instance);
                    let state = match (stopped, unfinished) {
                        (true, _) => "stopped",
                        (_, true) => "unfinished",
                        _ => "missing",
                    };
                    if !in_flight && self.should_report(&instance, state) {
                        tracing::warn!(application = %d.application, %instance, availability = ?da.availability, state,
                        "supervisor: instance is missing, stopped or was never finished; only stateless replicas are restored automatically (repeated at most every 10 minutes)");
                    }
                    continue;
                }
                if stopped
                    && let Some(since) = self
                        .moved_stopped_since
                        .get(&format!("{}/{}", d.project, item.instance))
                    && now.duration_since(*since) < self.move_grace
                {
                    // Moved by an evacuation or a restore: Incus starts it (issue #52).
                    tracing::debug!(application = %d.application, instance = %format!("{}/{}", d.project, item.instance), waited_secs = now.duration_since(*since).as_secs(), grace_secs = self.move_grace.as_secs(), "supervisor: stopped after Incus moved it; leaving Incus to start it");
                    count_action("restart", "deferred");
                    continue;
                }
                if stopped
                    && apelora_persistence::last_lifecycle_job(pool, &d.project, &item.instance)
                        .await?
                        .as_deref()
                        == Some("instance.stop")
                {
                    // Stopped on purpose (through Apelora): respected until someone starts it.
                    tracing::debug!(application = %d.application, instance = %format!("{}/{}", d.project, item.instance), "supervisor: stopped on purpose through Apelora; left stopped");
                    continue;
                }
                if stopped
                    && apelora_persistence::delete_under_way(pool, &d.project, &item.instance)
                        .await?
                {
                    // A delete stops an instance before it removes it, and this pass may have
                    // read the cluster in between: a start would find nothing (lab, 2026-12-27).
                    tracing::debug!(application = %d.application, instance = %format!("{}/{}", d.project, item.instance), "supervisor: stopped by its own delete; not started");
                    continue;
                }
                if in_flight
                    || apelora_persistence::job_failed_recently(
                        pool,
                        kind,
                        &d.project,
                        &item.instance,
                        BACKOFF_SECS,
                    )
                    .await?
                {
                    tracing::debug!(application = %d.application, instance = %format!("{}/{}", d.project, item.instance), kind, backoff_secs = BACKOFF_SECS, "supervisor: a job for the instance is in flight or failed recently; not queued again");
                    count_action(if stopped { "restart" } else { "recreate" }, "deferred");
                    continue;
                }
                let payload = if stopped {
                    json!({ "project": d.project, "name": item.instance })
                } else {
                    let uplink = d.uplink.as_deref().filter(|_| connections.is_some());
                    let spec = with_discovery(
                        deploy_spec(&d.application, &d.project, da, item.replica, uplink),
                        &discovery_env(
                            &d.application,
                            &da.module,
                            connections.as_deref().unwrap_or_default(),
                            &addresses,
                        ),
                    );
                    serde_json::to_value(&spec).map_err(|e| StoreError::Conflict(e.to_string()))?
                };
                let action = if stopped {
                    "application.replica.restart"
                } else {
                    "application.replica.recreate"
                };
                let job = queue_audited(
                    pool,
                    self.leadership.as_ref(),
                    Priority::Recovery,
                    (kind, Some(d.application_id), &payload),
                    action,
                    &format!("{}/{}", d.project, item.instance),
                    |job| json!({ "application": d.application, "module": item.module, "replica": item.replica, "revision": d.revision, "jobId": job }),
                )
                .await?;
                tracing::info!(application = %d.application, instance = %item.instance, %job, kind, "supervisor: restoring a stateless replica");
                count_action(if stopped { "restart" } else { "recreate" }, "queued");
                recreated.push(item.instance.clone());
                queued_here += 1;
            }
            // A network sync that failed (e.g. Incus refused a load balancer update while a
            // member was going down) is retried after a minute, so address sets and service
            // backends catch up without a new deployment.
            let latest_sync =
                apelora_persistence::latest_application_job(pool, "network.sync", d.application_id)
                    .await?;
            let sync_failed = latest_sync
                .as_ref()
                .is_some_and(|(status, age)| status == "failed" && *age >= SYNC_RETRY_SECS);
            // A replica that moved (an evacuation or a restore finished), a member that came
            // back and a drain that started or ended all change which replicas serve.
            // The layout counts as synced only once a sync that reads it is queued: a sync already
            // running may have read the cluster before the change and would leave a moved replica
            // out for good (issue #51, 2026-12-11), so the change is kept until the next pass.
            let layout = replica_layout(d, &observed, &unavailable, &drains);
            let key = (d.application_id, d.project.clone());
            let moved = self
                .layouts
                .get(&key)
                .is_some_and(|before| *before != layout);
            let sync = sync_request_for(d);
            let in_flight = apelora_persistence::application_job_in_flight(
                pool,
                "network.sync",
                d.application_id,
            )
            .await?;
            let mut sync_queued = false;
            if !moved || sync.is_none() || !in_flight {
                self.layouts.insert(key, layout);
            }
            if moved && sync.is_some() {
                if in_flight {
                    tracing::debug!(application = %d.application, project = %d.project, "supervisor: replicas changed while a network sync runs; syncing again after it");
                } else {
                    tracing::info!(application = %d.application, project = %d.project, "supervisor: replicas moved, a member changed or a drain changed; syncing the service addresses");
                }
            }
            if (queued_here > 0 || sync_failed || moved)
                && let Some(sync) = &sync
                && !in_flight
            {
                queue_network_sync(
                    pool,
                    self.leadership.as_ref(),
                    d.application_id,
                    sync,
                    Priority::Recovery,
                )
                .await?;
                sync_queued = true;
            }
            // A release can change the rules a sync writes, and nothing else syncs an
            // application that nobody touches: after an upgrade each deployment is synced once.
            // Not urgent, so behind recovery, and not during a rolling update or while a member is
            // unavailable. A sync that failed is retried above.
            let version_key = (d.application_id, d.project.clone());
            // One that left out stopped instances is repeated once they all run.
            let sync_due = match d.network_synced_version.as_deref() {
                Some(v) if v == apelora_domain::VERSION => false,
                Some(v) if crate::network::left_out(v) => observed
                    .iter()
                    .filter(|i| {
                        i.project == d.project
                            && i.owner
                                .as_ref()
                                .is_some_and(|o| o.application == d.application)
                    })
                    .all(|i| i.status == "Running"),
                _ => true,
            };
            if let Some(sync) = &sync
                && sync_due
                && !in_flight
                && !sync_queued
                && !updating
                && unavailable.is_empty()
                && version_syncs < VERSION_SYNCS_PER_PASS
                && self
                    .version_syncs
                    .get(&version_key)
                    .is_none_or(|at| at.elapsed() >= VERSION_SYNC_AGAIN)
            {
                tracing::info!(application = %d.application, project = %d.project, synced_by = d.network_synced_version.as_deref().unwrap_or("-"), version = apelora_domain::VERSION, "supervisor: another Apelora version synced this application's network last, or left out instances that were stopped; syncing it");
                queue_network_sync(
                    pool,
                    self.leadership.as_ref(),
                    d.application_id,
                    sync,
                    Priority::Normal,
                )
                .await?;
                self.version_syncs.insert(version_key, Instant::now());
                version_syncs += 1;
            }
            to_check.push((d, desired));
        }
        // The checks come after every application's lost replicas, and start where the last pass
        // ran out of time.
        if let Some(first) = self.check_next.take().and_then(|next| {
            to_check
                .iter()
                .position(|(d, _)| (d.application_id, &d.project) == (next.0, &next.1))
        }) {
            to_check.rotate_left(first);
        }
        let checking = Instant::now();
        for (n, (d, desired)) in to_check.iter().enumerate() {
            if n > 0 && checking.elapsed() >= self.check_budget {
                tracing::debug!(application = %d.application, project = %d.project, left = to_check.len() - n, "supervisor: the checks take long; the other applications come first in the next pass");
                self.check_next = Some((d.application_id, d.project.clone()));
                break;
            }
            // Read again: a sync may have been queued above, or have started or ended since.
            let latest_sync =
                apelora_persistence::latest_application_job(pool, "network.sync", d.application_id)
                    .await?;
            // When the latest sync ended: the load balancers may have changed then.
            let sync_ended = latest_sync
                .as_ref()
                .filter(|(status, _)| status != "pending" && status != "running")
                .and_then(|(_, age)| {
                    Instant::now().checked_sub(Duration::from_secs_f64(age.max(0.0)))
                });
            let busy = apelora_persistence::application_job_in_flight(
                pool,
                "network.sync",
                d.application_id,
            )
            .await?;
            // A backend OVN has stopped checking: its health check is re-applied (also during a
            // rolling update, which waits for its new replica's check).
            let repaired = self
                .checks
                .check(
                    pool,
                    provider,
                    d,
                    &observed,
                    &unavailable,
                    crate::check_repair::SyncState {
                        busy,
                        ended: sync_ended,
                    },
                    Instant::now(),
                )
                .await?;
            // The repair writes the whole load balancer back. A sync that changed it in the same
            // moment would be undone without anyone noticing, so a sync follows every repair (it
            // writes nothing when the load balancer is as it should be).
            if repaired && let Some(sync) = &sync_request_for(d) {
                tracing::debug!(application = %d.application, project = %d.project, "supervisor: syncing the service addresses after a health check repair");
                queue_network_sync(
                    pool,
                    self.leadership.as_ref(),
                    d.application_id,
                    sync,
                    Priority::Recovery,
                )
                .await?;
            }
            let updating =
                apelora_persistence::lifecycle::active_operation_kind(pool, d.application_id)
                    .await?;
            if updating.as_deref() == Some("update") {
                continue;
            }
            recreated.extend(
                self.health
                    .check(
                        pool,
                        provider,
                        d,
                        desired,
                        &observed,
                        &unavailable,
                        self.leadership.as_ref(),
                    )
                    .await?,
            );
        }
        // Replicas nobody could read would be missing from the count of each member.
        let all_read = !observed
            .iter()
            .any(|i| i.unreachable && !unavailable.contains(&i.location));
        if self.rebalance && all_read {
            recreated.extend(
                spread(
                    pool,
                    &deployments,
                    &observed,
                    &members,
                    self.leadership.as_ref(),
                )
                .await?,
            );
        }
        Ok(recreated)
    }
}

/// The instances listed as backends of the application's service addresses: each backend's
/// description starts with its instance's name (`network::services`).
async fn serving_instances(
    provider: &Provider,
    project: &str,
    application: &str,
) -> Result<Vec<String>, AdapterError> {
    match provider
        .load_balancers(project, &network_name(application))
        .await
    {
        Ok(lbs) => Ok(lbs
            .iter()
            .flat_map(|lb| &lb.backends)
            .filter_map(|b| b.description.split_whitespace().next())
            .map(str::to_owned)
            .collect()),
        Err(AdapterError::NotFound(_)) => Ok(Vec::new()),
        Err(e) => Err(e),
    }
}

/// Of a slot's instances (all reachable), the one to keep: running, on the member with the
/// fewest other instances of the same module (replicas apart), then one that serves its
/// service address (`serving`: no load balancer change, and no wait to join), then the
/// original name.
fn keeper<'a>(
    slot: &[&'a Instance],
    observed: &[Instance],
    serving: &[String],
) -> Option<&'a Instance> {
    let siblings = |i: &Instance| {
        observed
            .iter()
            .filter(|x| {
                x.location == i.location
                    && x.project == i.project
                    && !slot.iter().any(|s| s.name == x.name)
                    && x.owner
                        .as_ref()
                        .zip(i.owner.as_ref())
                        .is_some_and(|(a, b)| {
                            a.application == b.application && a.module == b.module
                        })
            })
            .count()
    };
    slot.iter()
        .filter(|i| i.status == "Running")
        .min_by_key(|i| {
            (
                siblings(i),
                !serving.contains(&i.name),
                i.name.len(),
                i.name.clone(),
            )
        })
        .copied()
}

/// Runs supervision passes every `every` while this worker (`holder`) holds the leader lease,
/// until the task is dropped; a member counts as failed once it has been offline for
/// `recover_after`. The lease is renewed on its own task, so a long pass does not let it lapse.
pub async fn supervise(
    pool: Pool,
    provider: Provider,
    every: Duration,
    recover_after: Duration,
    health: HealthPolicy,
    holder: String,
    recovery: crate::recovery::Recovery,
) {
    let mut lease = LeaderLease::new(LEADER_LEASE, &holder, LEADER_LEASE_SECS);
    let (tx, rx) = watch::channel(lease.tick(&pool).await);
    let renewals = tokio::spawn({
        let pool = pool.clone();
        async move {
            loop {
                tokio::time::sleep(LEADER_RENEW_EVERY).await;
                tx.send_replace(lease.tick(&pool).await);
            }
        }
    });
    // Stop renewing when supervision stops (the task is aborted at shutdown).
    let _renewals = AbortOnDrop(renewals);
    let probe_uid = std::env::var("APELORA_PROBE_UID")
        .ok()
        .and_then(|v| v.trim().parse::<u32>().ok())
        .unwrap_or(crate::health::DEFAULT_PROBE_UID);
    if probe_uid == 0 {
        tracing::warn!(
            "readiness commands run as root inside instances (APELORA_PROBE_UID=0); prefer an unprivileged user"
        );
    }
    let rebalance = std::env::var("APELORA_REBALANCE")
        .ok()
        .is_some_and(|v| v.trim() == "1");
    let mut supervisor = Supervisor::new(recover_after)
        .with_health(health)
        .with_probe_uid(probe_uid)
        .with_recovery(recovery)
        .with_rebalance(rebalance);
    // The reachability watch (issue #51): every 10 s, under the same lease, on its own task so
    // a long pass does not delay it.
    let reach = tokio::spawn({
        let (pool, provider, rx) = (pool.clone(), provider.clone(), rx.clone());
        async move {
            let mut watch = crate::reach::ReachWatch::new(every);
            let mut generation = None;
            loop {
                tokio::time::sleep(crate::reach::WATCH_EVERY).await;
                let current = rx.borrow().clone();
                let Some(lease) = current else {
                    generation = None;
                    continue;
                };
                if generation != Some(lease.generation) {
                    watch.forget();
                    generation = Some(lease.generation);
                }
                if let Err(e) = watch.pass(&pool, &provider, Some(&lease)).await {
                    tracing::warn!(error = %e, "reach: pass failed");
                }
            }
        }
    });
    let _reach = AbortOnDrop(reach);
    loop {
        let current = rx.borrow().clone();
        let started = std::time::Instant::now();
        let result = supervisor.pass_if_leader(&pool, &provider, current).await;
        if !matches!(result, Ok(None)) {
            apelora_metrics::SUPERVISOR_PASS.observe(
                &[if result.is_ok() { "ok" } else { "error" }],
                started.elapsed().as_secs_f64(),
            );
            apelora_metrics::SUPERVISOR_LAST_PASS.set(&[], apelora_metrics::now_secs());
        }
        match result {
            Ok(Some(_)) => {}
            Ok(None) => tracing::debug!(
                "supervisor: another worker holds the leader lease; skipping this pass"
            ),
            Err(StoreError::Conflict(msg)) => {
                tracing::warn!(error = %msg, "supervisor: pass stopped by a refused write (the leader lease is no longer held, or a record could not be encoded)")
            }
            Err(e) => tracing::error!(error = %e, "supervisor pass failed"),
        }
        tokio::time::sleep(every).await;
    }
}

pub(crate) struct AbortOnDrop(pub(crate) tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Queues at most one move that puts a stateless module's replicas on different members.
async fn spread(
    pool: &Pool,
    deployments: &[apelora_persistence::DeploymentRecord],
    observed: &[Instance],
    members: &[apelora_domain::ClusterMember],
    lease: Option<&Leadership>,
) -> Result<Vec<String>, StoreError> {
    let mut held = Vec::new();
    for d in deployments {
        let Ok(desired) = serde_json::from_value::<Vec<DesiredModule>>(d.desired.clone()) else {
            continue;
        };
        held.push((
            d.application.clone(),
            d.project.clone(),
            d.application_id,
            desired,
        ));
    }
    let modules: Vec<apelora_domain::rebalance::SpreadModule<'_>> = held
        .iter()
        .flat_map(|(app, project, _, desired)| {
            desired
                .iter()
                .map(move |module| apelora_domain::rebalance::SpreadModule {
                    application: app,
                    project,
                    module,
                })
        })
        .collect();
    let Some(m) = apelora_domain::rebalance::plan(members, observed, &modules)
        .into_iter()
        .next()
    else {
        return Ok(Vec::new());
    };
    if apelora_persistence::job_in_flight(pool, "instance.move", &m.project, &m.instance).await?
        || apelora_persistence::job_failed_recently(
            pool,
            "instance.move",
            &m.project,
            &m.instance,
            BACKOFF_SECS,
        )
        .await?
    {
        return Ok(Vec::new());
    }
    let application_id = held
        .iter()
        .find(|(app, project, _, _)| app == &m.application && project == &m.project)
        .map(|(_, _, id, _)| *id);
    let payload = json!({
        "project": m.project, "name": m.instance, "application": m.application,
        "from": m.from, "target": m.target, "live": m.live, "startAfter": true, "volumes": [],
    });
    queue_audited(
        pool,
        lease,
        Priority::Normal,
        ("instance.move", application_id, &payload),
        "application.replica.rebalance",
        &format!("{}/{}", m.project, m.instance),
        |job| {
            json!({
                "application": m.application, "module": m.module, "from": m.from,
                "target": m.target, "live": m.live, "reason": m.reason, "jobId": job,
            })
        },
    )
    .await?;
    tracing::info!(application = %m.application, instance = %m.instance, from = %m.from, to = %m.target, "supervisor: rebalancing a replica onto another member");
    Ok(vec![m.instance])
}

#[cfg(test)]
mod tests {
    use super::*;
    use apelora_domain::{ImageProtocol, ImageSource, InstanceKind, InstanceSpec};
    use apelora_incus_adapter::MockIncus;
    use apelora_persistence::{enqueue_job, recent_audit, recent_jobs};

    const PROJECT: &str = "apelora";

    #[test]
    fn a_lasting_condition_is_reported_once_until_it_changes() {
        let mut s = Supervisor::new(Duration::ZERO);
        assert!(s.should_report("apelora/db-01", "missing"));
        assert!(
            !s.should_report("apelora/db-01", "missing"),
            "not every pass"
        );
        assert!(s.should_report("apelora/db-01", "stopped"), "a change is");
        assert!(
            s.should_report("apelora/cache-01", "missing"),
            "per instance"
        );
    }

    fn desired(module: &str, replicas: u8, availability: Availability) -> DesiredModule {
        DesiredModule {
            module: module.into(),
            spec: InstanceSpec {
                project: String::new(),
                name: String::new(),
                kind: InstanceKind::Container,
                source: ImageSource {
                    protocol: ImageProtocol::Simplestreams,
                    server: "https://images.example".into(),
                    alias: "debian/13".into(),
                    fingerprint: None,
                },
                profiles: vec![],
                config: Default::default(),
                start: true,
                architectures: vec![],
                owner: None,
                network: None,
                volumes: Vec::new(),
                root_pool: None,
                secrets: Vec::new(),
                packages: Vec::new(),
            },
            replicas,
            availability,
            internet: Default::default(),
            guest_os: Default::default(),
            readiness: None,
            dns_resolver: false,
        }
    }

    async fn drain(pool: &Pool, provider: &Provider) {
        while crate::run_once(pool, provider, "test-worker")
            .await
            .expect("run")
        {}
    }

    /// Deploys `shop` (two stateless web replicas, one stateful database) and records it.
    async fn deploy(pool: &Pool, provider: &Provider) {
        deploy_with(pool, provider, false).await;
    }

    /// `deploy`, optionally with a readiness command on both modules.
    async fn deploy_with(pool: &Pool, provider: &Provider, readiness: bool) {
        let app = apelora_persistence::ensure_application(pool, "shop")
            .await
            .expect("app");
        let mut d = vec![
            desired("web-01", 2, Availability::Stateless),
            desired("db-01", 1, Availability::Stateful),
        ];
        if readiness {
            for (x, cmd) in d.iter_mut().zip([["web-ready"], ["db-ready"]]) {
                x.readiness = Some(apelora_domain::readiness::Readiness {
                    command: cmd.iter().map(|c| (*c).to_owned()).collect(),
                    timeout_secs: 5,
                });
            }
        }
        for x in &d {
            for r in 1..=x.replicas {
                let spec = deploy_spec("shop", PROJECT, x, r, None);
                enqueue_job(
                    pool,
                    "instance.create",
                    Some(app.id),
                    &serde_json::to_value(&spec).expect("json"),
                    None,
                )
                .await
                .expect("enqueue");
            }
        }
        record(pool, app.id, 1, &serde_json::to_value(&d).expect("json")).await;
        drain(pool, provider).await;
    }

    async fn record(
        pool: &Pool,
        application_id: uuid::Uuid,
        revision: i32,
        desired: &serde_json::Value,
    ) {
        let d = apelora_persistence::NewDeployment {
            application_id,
            project: PROJECT,
            revision,
            desired,
            connections: None,
            uplink: None,
            service_range: None,
            published: None,
        };
        apelora_persistence::record_deployment(pool, &d)
            .await
            .expect("record");
    }

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_replica_that_never_got_its_secrets_is_finished_by_its_create_job_again(pool: Pool) {
        let mock = MockIncus::default();
        let provider = Provider::Mock(mock);
        let app = apelora_persistence::ensure_application(&pool, "shop")
            .await
            .expect("app");
        let mut web = desired("web-01", 1, Availability::Stateless);
        web.spec.secrets =
            serde_json::from_value(json!([{ "secret": "key", "file": "key", "version": "1-abc" }]))
                .expect("secrets");
        let all = serde_json::to_value([&web]).expect("json");
        record(&pool, app.id, 1, &all).await;
        // The worker created it and ended before its files were written.
        let spec = deploy_spec("shop", PROJECT, &web, 1, None);
        provider.create_instance(&spec).await.expect("create");
        assert_eq!(
            supervise_once(&pool, &provider).await.expect("pass"),
            ["shop-web-01"]
        );
        let jobs = recent_jobs(&pool, 5).await.expect("jobs");
        assert_eq!(
            jobs.iter().map(|j| j.kind.as_str()).collect::<Vec<_>>(),
            ["instance.create"]
        );
        assert!(
            supervise_once(&pool, &provider)
                .await
                .expect("pass")
                .is_empty(),
            "one job at a time"
        );
        // One that has other secrets than the design is left to the next deployment.
        let done = std::collections::BTreeMap::from([(
            apelora_domain::SPEC_KEY.to_owned(),
            apelora_domain::plan::spec_fingerprint(&spec).replace("secrets=", "secrets=0"),
        )]);
        provider
            .apply_settings(PROJECT, "shop-web-01", &done, &[])
            .await
            .expect("settings");
        sqlx::query("DELETE FROM jobs")
            .execute(&pool)
            .await
            .expect("empty");
        assert!(
            supervise_once(&pool, &provider)
                .await
                .expect("pass")
                .is_empty()
        );
    }

    async fn delete(pool: &Pool, provider: &Provider, name: &str) {
        enqueue_job(
            pool,
            "instance.delete",
            None,
            &json!({ "project": PROJECT, "name": name }),
            None,
        )
        .await
        .expect("enqueue");
        drain(pool, provider).await;
    }

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_lost_stateless_replica_is_recreated_once_and_audited(pool: Pool) {
        let provider = Provider::Mock(MockIncus::default());
        deploy(&pool, &provider).await;
        assert_eq!(
            supervise_once(&pool, &provider).await.expect("pass"),
            Vec::<String>::new(),
            "nothing is missing"
        );

        delete(&pool, &provider, "shop-web-01-r2").await;
        assert_eq!(
            supervise_once(&pool, &provider).await.expect("pass"),
            vec!["shop-web-01-r2".to_owned()]
        );
        assert_eq!(
            supervise_once(&pool, &provider).await.expect("pass"),
            Vec::<String>::new(),
            "a recreation already queued is not queued twice"
        );
        drain(&pool, &provider).await;
        let restored = provider
            .instance(PROJECT, "shop-web-01-r2")
            .await
            .expect("read")
            .expect("recreated");
        assert_eq!(
            (restored.status.as_str(), restored.managed),
            ("Running", true)
        );
        let owner = provider
            .instances()
            .await
            .expect("list")
            .into_iter()
            .find(|i| i.name == "shop-web-01-r2")
            .and_then(|i| i.owner);
        assert_eq!(
            owner.map(|o| (o.application, o.module, o.replica)),
            Some(("shop".into(), "web-01".into(), 2))
        );
        let audit = recent_audit(&pool, 10).await.expect("audit");
        assert_eq!(
            audit
                .iter()
                .filter(|e| e.action == "application.replica.recreate" && e.actor == "supervisor")
                .count(),
            1
        );
    }

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn rebalance_moves_one_replica_when_two_share_a_member(pool: Pool) {
        let mock = MockIncus::default();
        let provider = Provider::Mock(mock.clone());
        deploy(&pool, &provider).await;
        {
            let mut instances = mock.instances.lock().expect("lock");
            for i in instances
                .iter_mut()
                .filter(|i| i.instance.name.contains("web"))
            {
                i.instance.location = "mock-member-01".into();
            }
        }
        let moved = Supervisor::new(Duration::from_secs(3600))
            .with_rebalance(true)
            .pass(&pool, &provider)
            .await
            .expect("pass");
        assert!(
            moved.iter().any(|n| n.contains("web")),
            "one web replica is queued to move: {moved:?}"
        );
        let jobs = recent_jobs(&pool, 20).await.expect("jobs");
        assert!(
            jobs.iter().any(|j| j.kind == "instance.move"),
            "instance.move queued: {jobs:?}"
        );
        let audit = recent_audit(&pool, 20).await.expect("audit");
        assert!(
            audit
                .iter()
                .any(|e| e.action == "application.replica.rebalance"),
            "audited: {audit:?}"
        );
    }

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn stateful_modules_are_not_recreated_and_failures_back_off(pool: Pool) {
        let provider = Provider::Mock(MockIncus::default());
        deploy(&pool, &provider).await;
        delete(&pool, &provider, "shop-db-01").await;
        assert_eq!(
            supervise_once(&pool, &provider).await.expect("pass"),
            Vec::<String>::new(),
            "stateful: left to an operator"
        );
        assert_eq!(provider.instance(PROJECT, "shop-db-01").await, Ok(None));

        // A recreation that failed is not retried within the back-off window.
        delete(&pool, &provider, "shop-web-01").await;
        assert_eq!(
            supervise_once(&pool, &provider).await.expect("pass"),
            vec!["shop-web-01".to_owned()]
        );
        let failed = sqlx::query(
            "UPDATE jobs SET status = 'failed', updated_at = now()
             WHERE kind = 'instance.create' AND status = 'pending'",
        )
        .execute(&pool)
        .await
        .expect("fail it");
        assert_eq!(
            failed.rows_affected(),
            1,
            "the queued recreation is the one that fails"
        );
        assert_eq!(
            supervise_once(&pool, &provider).await.expect("pass"),
            Vec::<String>::new(),
            "backing off"
        );
        let creates = recent_jobs(&pool, 50)
            .await
            .expect("jobs")
            .into_iter()
            .filter(|j| j.kind == "instance.create")
            .count();
        assert_eq!(creates, 4, "three from the deployment, one recreation");
    }

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn removed_applications_are_not_supervised(pool: Pool) {
        let provider = Provider::Mock(MockIncus::default());
        deploy(&pool, &provider).await;
        let app = apelora_persistence::ensure_application(&pool, "shop")
            .await
            .expect("app");
        record(&pool, app.id, 2, &json!([])).await;
        delete(&pool, &provider, "shop-web-01").await;
        assert_eq!(
            supervise_once(&pool, &provider).await.expect("pass"),
            Vec::<String>::new()
        );
    }

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_crashed_replica_is_restarted_but_a_deliberate_stop_is_respected(pool: Pool) {
        let provider = Provider::Mock(MockIncus::default());
        deploy(&pool, &provider).await;

        // Stopped behind Apelora's back (a crash): started again, once.
        provider
            .change_state(
                PROJECT,
                "shop-web-01",
                apelora_domain::InstanceAction::Stop,
                true,
            )
            .await
            .expect("crash");
        assert_eq!(
            supervise_once(&pool, &provider).await.expect("pass"),
            vec!["shop-web-01".to_owned()]
        );
        assert_eq!(
            supervise_once(&pool, &provider).await.expect("pass"),
            Vec::<String>::new()
        );
        drain(&pool, &provider).await;
        assert_eq!(
            provider
                .instance(PROJECT, "shop-web-01")
                .await
                .map(|s| s.map(|s| s.status)),
            Ok(Some("Running".into()))
        );
        assert_eq!(
            recent_audit(&pool, 10)
                .await
                .expect("audit")
                .iter()
                .filter(|e| e.action == "application.replica.restart")
                .count(),
            1
        );

        // Stopped through Apelora: left alone. A stopped stateful instance is never started.
        for name in ["shop-web-01-r2", "shop-db-01"] {
            enqueue_job(
                &pool,
                "instance.stop",
                None,
                &json!({ "project": PROJECT, "name": name }),
                None,
            )
            .await
            .expect("enqueue");
        }
        drain(&pool, &provider).await;
        assert_eq!(
            supervise_once(&pool, &provider).await.expect("pass"),
            Vec::<String>::new()
        );
    }

    // On the lab (2026-12-27) a server came back with a replica that had been replaced meanwhile.
    // Its delete stopped it and then removed it; a pass that had read the cluster in between saw
    // it stopped, and 14 s after the delete had ended queued a start, which failed (`does not
    // exist`) and raised `job-failures`.
    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_replica_that_its_delete_has_stopped_is_not_started_again(pool: Pool) {
        let provider = Provider::Mock(MockIncus::default());
        deploy(&pool, &provider).await;
        provider
            .change_state(
                PROJECT,
                "shop-web-01",
                apelora_domain::InstanceAction::Stop,
                true,
            )
            .await
            .expect("stopped by its delete");
        let delete = enqueue_job(
            &pool,
            "instance.delete",
            None,
            &json!({ "project": PROJECT, "name": "shop-web-01" }),
            None,
        )
        .await
        .expect("enqueue")
        .id();
        let set = |status: &'static str| {
            let pool = pool.clone();
            async move {
                sqlx::query("UPDATE jobs SET status = $2 WHERE id = $1")
                    .bind(delete)
                    .bind(status)
                    .execute(&pool)
                    .await
                    .expect("update");
            }
        };
        // Waiting, running, or ended since this pass read the cluster: the replica is going.
        for status in ["pending", "running", "succeeded"] {
            set(status).await;
            assert_eq!(
                supervise_once(&pool, &provider).await.expect("pass"),
                Vec::<String>::new(),
                "{status}"
            );
        }
        // A delete that failed left it there, stopped: it is started, as before.
        set("failed").await;
        assert_eq!(
            supervise_once(&pool, &provider).await.expect("pass"),
            vec!["shop-web-01".to_owned()]
        );
    }

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn replicas_stopped_by_an_evacuation_are_left_to_incus(pool: Pool) {
        let provider = Provider::Mock(MockIncus::default());
        deploy(&pool, &provider).await;
        provider
            .change_state(
                PROJECT,
                "shop-web-01",
                apelora_domain::InstanceAction::Stop,
                true,
            )
            .await
            .expect("stopped by the evacuation");
        // The mock places every instance on mock-member-01.
        provider
            .member_state("mock-member-01", false)
            .await
            .expect("evacuate");
        assert_eq!(
            supervise_once(&pool, &provider).await.expect("pass"),
            Vec::<String>::new()
        );
        provider
            .member_state("mock-member-01", true)
            .await
            .expect("restore");
        assert_eq!(
            supervise_once(&pool, &provider).await.expect("pass"),
            vec!["shop-web-01".to_owned()]
        );
    }

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_replica_an_evacuation_moved_is_left_for_incus_to_start_for_a_while(pool: Pool) {
        let provider = Provider::Mock(MockIncus::default());
        deploy(&pool, &provider).await;
        let Provider::Mock(m) = &provider else {
            unreachable!("mock")
        };
        // Moved to an Online member and not started yet: Incus is about to start it.
        assert!(m.moved_by_evacuation(PROJECT, "shop-web-01", "mock-member-02"));
        let mut waiting = Supervisor::new(Duration::ZERO)
            .with_health(HealthPolicy::immediate())
            .with_move_grace(Duration::from_secs(3600));
        for _ in 0..2 {
            assert_eq!(
                waiting.pass(&pool, &provider).await.expect("pass"),
                Vec::<String>::new()
            );
        }
        assert!(
            !recent_audit(&pool, 20)
                .await
                .expect("audit")
                .iter()
                .any(|e| e.action == "application.replica.restart"),
            "no restart is recorded for a replica Incus is moving"
        );
        // Incus never started it: once the grace is over, the supervisor does.
        let mut done = Supervisor::new(Duration::ZERO)
            .with_health(HealthPolicy::immediate())
            .with_move_grace(Duration::ZERO);
        assert_eq!(
            done.pass(&pool, &provider).await.expect("pass"),
            vec!["shop-web-01".to_owned()]
        );
        // A replica that was not moved is restarted at once, grace or not.
        provider
            .change_state(
                PROJECT,
                "shop-web-01-r2",
                apelora_domain::InstanceAction::Stop,
                true,
            )
            .await
            .expect("crash");
        assert_eq!(
            waiting.pass(&pool, &provider).await.expect("pass"),
            vec!["shop-web-01-r2".to_owned()]
        );
    }

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_replica_still_being_created_is_not_started_by_the_supervisor(pool: Pool) {
        let provider = Provider::Mock(MockIncus::default());
        deploy(&pool, &provider).await;
        // Incus has the new instance, still stopped, while its create job starts it.
        provider
            .change_state(
                PROJECT,
                "shop-web-01",
                apelora_domain::InstanceAction::Stop,
                true,
            )
            .await
            .expect("stopped");
        let create = enqueue_job(
            &pool,
            "instance.create",
            None,
            &json!({ "project": PROJECT, "name": "shop-web-01" }),
            None,
        )
        .await
        .expect("enqueue")
        .id();
        assert_eq!(
            supervise_once(&pool, &provider).await.expect("pass"),
            Vec::<String>::new(),
            "the create job is still starting it"
        );
        sqlx::query("UPDATE jobs SET status = 'succeeded' WHERE id = $1")
            .bind(create)
            .execute(&pool)
            .await
            .expect("done");
        assert_eq!(
            supervise_once(&pool, &provider).await.expect("pass"),
            vec!["shop-web-01".to_owned()],
            "stopped with nothing in flight: started again"
        );
    }

    fn set_member(mock: &MockIncus, name: &str, status: &str) {
        let mut members = mock.members.lock().unwrap_or_else(|e| e.into_inner());
        members
            .iter_mut()
            .find(|m| m.name == name)
            .expect("member")
            .status = status.into();
    }

    /// The 72-hour test of 2026-12-29: one slow server, and Incus answered the instance list
    /// without that server's part. Its applications are left alone; the others are not.
    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn an_application_with_instances_incus_could_not_read_is_left_alone(pool: Pool) {
        let mock = MockIncus::default();
        let provider = Provider::Mock(mock.clone());
        deploy(&pool, &provider).await; // everything lands on mock-member-01
        let mut supervisor = Supervisor::new(Duration::ZERO);
        supervisor.pass(&pool, &provider).await.expect("pass");
        drain(&pool, &provider).await;
        let syncs = |jobs: Vec<apelora_persistence::JobView>| {
            jobs.iter().filter(|j| j.kind == "network.sync").count()
        };
        let before = syncs(recent_jobs(&pool, 100).await.expect("jobs"));

        // Replica 2 is lost while its server does not answer in time.
        mock.net()
            .silent_members
            .insert("mock-member-01".to_owned());
        delete(&pool, &provider, "shop-web-01-r2").await;
        for _ in 0..2 {
            assert_eq!(
                supervisor.pass(&pool, &provider).await.expect("pass"),
                Vec::<String>::new(),
                "nothing is decided on half a list"
            );
        }
        assert_eq!(
            syncs(recent_jobs(&pool, 100).await.expect("jobs")),
            before,
            "an unread instance is not a moved one"
        );

        mock.net().silent_members.clear();
        assert_eq!(
            supervisor.pass(&pool, &provider).await.expect("pass"),
            ["shop-web-01-r2"],
            "supervised again as soon as the server answers"
        );
    }

    // On the lab (2026-12-30), with 200 ms of delay from one server to the others, the checks of
    // the applications took minutes, and a replica that had stopped waited for all of them.
    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn lost_replicas_are_restored_before_the_checks_and_slow_checks_go_on_in_the_next_pass(
        pool: Pool,
    ) {
        let mock = MockIncus::default();
        let provider = Provider::Mock(mock.clone());
        for name in ["alpha", "beta"] {
            let app = apelora_persistence::ensure_application(&pool, name)
                .await
                .expect("app");
            let mut web = desired("web-01", 2, Availability::Stateless);
            web.readiness = Some(apelora_domain::readiness::Readiness {
                command: vec!["web-ready".into()],
                timeout_secs: 5,
            });
            for r in 1..=2 {
                let spec = deploy_spec(name, PROJECT, &web, r, None);
                provider.create_instance(&spec).await.expect("create");
            }
            let d = serde_json::to_value([&web]).expect("json");
            record(&pool, app.id, 1, &d).await;
        }
        let checked = || {
            let mut apps: Vec<String> = mock
                .probes_run
                .lock()
                .expect("lock")
                .drain(..)
                .map(|(instance, _)| instance.split('-').next().unwrap_or_default().to_owned())
                .collect();
            apps.dedup();
            apps
        };
        delete(&pool, &provider, "beta-web-01-r2").await;
        mock.probe_results.lock().expect("lock").insert(
            "alpha-web-01".into(),
            apelora_incus_adapter::ProbeBehaviour::Exit(1),
        );

        // No time for checks: the replica of the last application is restored all the same, before
        // the first check, and one application is checked in each pass, in turn.
        let mut supervisor = Supervisor::new(Duration::ZERO)
            .with_health(HealthPolicy::immediate())
            .with_check_budget(Duration::ZERO);
        assert_eq!(
            supervisor.pass(&pool, &provider).await.expect("pass"),
            ["beta-web-01-r2", "alpha-web-01"]
        );
        assert_eq!(checked(), ["alpha"]);
        for turn in ["beta", "alpha", "beta"] {
            supervisor.pass(&pool, &provider).await.expect("pass");
            assert_eq!(checked(), [turn]);
        }
        // With time for them, every application is checked in every pass.
        let mut supervisor = Supervisor::new(Duration::ZERO);
        for _ in 0..2 {
            supervisor.pass(&pool, &provider).await.expect("pass");
            assert_eq!(checked(), ["alpha", "beta"]);
        }
    }

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn replicas_on_a_failed_member_get_substitutes_and_extras_retire_when_it_returns(
        pool: Pool,
    ) {
        let mock = MockIncus::default();
        let provider = Provider::Mock(mock.clone());
        deploy(&pool, &provider).await; // everything lands on mock-member-01

        // A short outage is tolerated: no recovery before the delay.
        set_member(&mock, "mock-member-01", "Offline");
        let mut patient = Supervisor::new(Duration::from_secs(3600));
        assert_eq!(
            patient.pass(&pool, &provider).await.expect("pass"),
            Vec::<String>::new()
        );

        // Past the delay: both stateless replicas get substitutes elsewhere; the stateful
        // database does not.
        let mut supervisor = Supervisor::new(Duration::ZERO);
        let mut queued = supervisor.pass(&pool, &provider).await.expect("pass");
        queued.sort();
        assert_eq!(queued, ["shop-web-01-r2-s1", "shop-web-01-s1"]);
        assert_eq!(
            supervisor.pass(&pool, &provider).await.expect("pass"),
            Vec::<String>::new(),
            "not twice"
        );
        drain(&pool, &provider).await;
        let located = |name: &str| {
            let provider = provider.clone();
            let name = name.to_owned();
            async move {
                provider
                    .instances()
                    .await
                    .expect("list")
                    .into_iter()
                    .find(|i| i.name == name)
                    .map(|i| i.location)
            }
        };
        assert_eq!(
            located("shop-web-01-s1").await.as_deref(),
            Some("mock-member-02")
        );
        assert_eq!(
            supervisor.pass(&pool, &provider).await.expect("pass"),
            Vec::<String>::new(),
            "slots are filled"
        );

        // The member returns: each slot holds two instances, one is retired.
        set_member(&mock, "mock-member-01", "Online");
        let mut retired = supervisor.pass(&pool, &provider).await.expect("pass");
        retired.sort();
        assert_eq!(retired.len(), 2, "{retired:?}");
        drain(&pool, &provider).await;
        let names: Vec<String> = provider
            .instances()
            .await
            .expect("list")
            .into_iter()
            .filter(|i| i.name.starts_with("shop-web-01"))
            .map(|i| i.name)
            .collect();
        assert_eq!(names.len(), 2, "one instance per replica again: {names:?}");
        let audit = recent_audit(&pool, 20).await.expect("audit");
        for action in [
            "application.replica.substitute",
            "application.replica.retire",
        ] {
            assert_eq!(
                audit.iter().filter(|e| e.action == action).count(),
                2,
                "{action}"
            );
        }
    }

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_failed_network_sync_is_retried_after_a_minute(pool: Pool) {
        let provider = Provider::Mock(MockIncus::default());
        deploy(&pool, &provider).await;
        let app = apelora_persistence::ensure_application(&pool, "shop")
            .await
            .expect("app");
        let d =
            serde_json::to_value([desired("web-01", 2, Availability::Stateless)]).expect("json");
        let conns = json!([]);
        apelora_persistence::record_deployment(
            &pool,
            &apelora_persistence::NewDeployment {
                application_id: app.id,
                project: PROJECT,
                revision: 2,
                desired: &d,
                connections: Some(&conns),
                uplink: Some("incusbr0"),
                service_range: None,
                published: None,
            },
        )
        .await
        .expect("record");
        let failed = enqueue_job(&pool, "network.sync", Some(app.id), &json!({}), None)
            .await
            .expect("enqueue")
            .id();
        sqlx::query("UPDATE jobs SET status = 'failed', updated_at = now() - interval '2 minutes' WHERE id = $1")
            .bind(failed)
            .execute(&pool)
            .await
            .expect("fail it");
        supervise_once(&pool, &provider).await.expect("pass");
        let syncs = recent_jobs(&pool, 20)
            .await
            .expect("jobs")
            .into_iter()
            .filter(|j| j.kind == "network.sync")
            .count();
        assert_eq!(syncs, 2, "queued again");
        supervise_once(&pool, &provider).await.expect("pass");
        let syncs = recent_jobs(&pool, 20)
            .await
            .expect("jobs")
            .into_iter()
            .filter(|j| j.kind == "network.sync")
            .count();
        assert_eq!(syncs, 2, "not while the retry is waiting");
    }

    /// An upgrade can change the rules a network sync writes (`v0.1.0-alpha.23` did, for
    /// Incus 7.8), and nothing else syncs an application that nobody touches.
    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn an_upgrade_syncs_every_deployment_once(pool: Pool) {
        let mock = MockIncus::default();
        let provider = Provider::Mock(mock.clone());
        deploy(&pool, &provider).await;
        record_enforced(&pool).await;
        let syncs = || async {
            recent_jobs(&pool, 50)
                .await
                .expect("jobs")
                .into_iter()
                .filter(|j| j.kind == "network.sync")
                .count()
        };
        let synced_by = || async {
            apelora_persistence::list_deployments(&pool)
                .await
                .expect("deployments")[0]
                .network_synced_version
                .clone()
        };
        let mut first = Supervisor::new(Duration::ZERO).with_health(HealthPolicy::immediate());

        // Another version synced it last: one sync, which the worker completes and records.
        apelora_persistence::record_network_synced(&pool, "shop", PROJECT, "0.0.1-before")
            .await
            .expect("record");
        first.pass(&pool, &provider).await.expect("pass");
        assert_eq!(syncs().await, 1, "queued after the upgrade");
        first.pass(&pool, &provider).await.expect("pass");
        assert_eq!(syncs().await, 1, "not beside the one that waits");
        while crate::run_once(&pool, &provider, "w").await.expect("run") {}
        assert_eq!(
            synced_by().await.as_deref(),
            Some(apelora_domain::VERSION),
            "the sync records the version that ran it"
        );
        first.pass(&pool, &provider).await.expect("pass");
        assert_eq!(syncs().await, 1, "done");

        // A restart of the same version syncs nothing.
        let mut restarted = Supervisor::new(Duration::ZERO).with_health(HealthPolicy::immediate());
        restarted.pass(&pool, &provider).await.expect("pass");
        assert_eq!(syncs().await, 1, "a restart is not an upgrade");
    }

    /// A sync after an upgrade can wait: Incus may refuse load balancer changes while a member
    /// is away, and recovery comes first.
    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn the_sync_after_an_upgrade_waits_for_every_member(pool: Pool) {
        let mock = MockIncus::default();
        let provider = Provider::Mock(mock.clone());
        deploy(&pool, &provider).await;
        record_enforced(&pool).await;
        let queued = || async {
            recent_jobs(&pool, 50)
                .await
                .expect("jobs")
                .into_iter()
                .any(|j| j.kind == "network.sync")
        };
        let mut s = Supervisor::new(Duration::from_secs(3600));
        set_member(&mock, "mock-member-03", "Offline");
        s.pass(&pool, &provider).await.expect("pass");
        assert!(!queued().await, "a member is offline");
        set_member(&mock, "mock-member-03", "Online");
        s.pass(&pool, &provider).await.expect("pass");
        assert!(queued().await, "every member answers");
    }

    /// While two versions run together, the older worker may run the sync the newer supervisor
    /// queued. It is asked for again, but not on every pass.
    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_sync_an_older_worker_ran_is_not_repeated_on_every_pass(pool: Pool) {
        let provider = Provider::Mock(MockIncus::default());
        deploy(&pool, &provider).await;
        record_enforced(&pool).await;
        let mut s = Supervisor::new(Duration::ZERO).with_health(HealthPolicy::immediate());
        s.pass(&pool, &provider).await.expect("pass");
        while crate::run_once(&pool, &provider, "w").await.expect("run") {}
        apelora_persistence::record_network_synced(&pool, "shop", PROJECT, "0.0.1-before")
            .await
            .expect("record");
        s.pass(&pool, &provider).await.expect("pass");
        let syncs = recent_jobs(&pool, 50)
            .await
            .expect("jobs")
            .into_iter()
            .filter(|j| j.kind == "network.sync")
            .count();
        assert_eq!(syncs, 1);
    }

    /// Records shop's deployment with its connections enforced, as the deploy API does.
    async fn record_enforced(pool: &Pool) {
        let app = apelora_persistence::ensure_application(pool, "shop")
            .await
            .expect("app");
        let d =
            serde_json::to_value([desired("web-01", 2, Availability::Stateless)]).expect("json");
        let conns = json!([]);
        apelora_persistence::record_deployment(
            pool,
            &apelora_persistence::NewDeployment {
                application_id: app.id,
                project: PROJECT,
                revision: 2,
                desired: &d,
                connections: Some(&conns),
                uplink: Some("incusbr0"),
                service_range: None,
                published: None,
            },
        )
        .await
        .expect("record");
    }

    /// Seen on the lab (2026-12-11, issue #51): a replica moved back while a sync was running;
    /// that sync had read the cluster before the move finished and left it out, and no later
    /// pass synced again, so the service ran on one replica.
    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_move_seen_while_a_sync_runs_is_synced_after_it(pool: Pool) {
        let provider = Provider::Mock(MockIncus::default());
        deploy(&pool, &provider).await;
        let app = apelora_persistence::ensure_application(&pool, "shop")
            .await
            .expect("app");
        let d =
            serde_json::to_value([desired("web-01", 2, Availability::Stateless)]).expect("json");
        let conns = json!([]);
        apelora_persistence::record_deployment(
            &pool,
            &apelora_persistence::NewDeployment {
                application_id: app.id,
                project: PROJECT,
                revision: 2,
                desired: &d,
                connections: Some(&conns),
                uplink: Some("incusbr0"),
                service_range: None,
                published: None,
            },
        )
        .await
        .expect("record");
        apelora_persistence::record_network_synced(&pool, "shop", PROJECT, apelora_domain::VERSION)
            .await
            .expect("synced by this version");
        let syncs = || async {
            recent_jobs(&pool, 50)
                .await
                .expect("jobs")
                .into_iter()
                .filter(|j| j.kind == "network.sync")
                .map(|j| (j.id, j.status))
                .collect::<Vec<_>>()
        };
        let mut s = Supervisor::new(Duration::ZERO)
            .with_health(HealthPolicy::immediate())
            .with_move_grace(Duration::from_secs(3600));
        s.pass(&pool, &provider).await.expect("first pass");
        let before = syncs().await.len();

        // A sync is running when the replica moves.
        let running = enqueue_job(&pool, "network.sync", Some(app.id), &json!({}), None)
            .await
            .expect("enqueue")
            .id();
        sqlx::query("UPDATE jobs SET status = 'running' WHERE id = $1")
            .bind(running)
            .execute(&pool)
            .await
            .expect("running");
        let Provider::Mock(m) = &provider else {
            unreachable!("mock")
        };
        assert!(m.moved_by_evacuation(PROJECT, "shop-web-01", "mock-member-02"));
        s.pass(&pool, &provider)
            .await
            .expect("pass during the sync");
        assert_eq!(syncs().await.len(), before + 1, "none queued beside it");

        // It finishes, having read the cluster before the move: the next pass syncs again.
        sqlx::query("UPDATE jobs SET status = 'succeeded' WHERE id = $1")
            .bind(running)
            .execute(&pool)
            .await
            .expect("done");
        s.pass(&pool, &provider).await.expect("pass after the sync");
        let after = syncs().await;
        assert!(
            after
                .iter()
                .any(|(id, status)| *id != running && status == "pending"),
            "the move is synced after the running sync: {after:?}"
        );
        // And only once.
        let pending = after.iter().filter(|(_, st)| st == "pending").count();
        sqlx::query("UPDATE jobs SET status = 'succeeded' WHERE kind = 'network.sync'")
            .execute(&pool)
            .await
            .expect("done");
        s.pass(&pool, &provider).await.expect("quiet pass");
        assert_eq!(pending, 1);
        assert!(
            !syncs().await.iter().any(|(_, st)| st == "pending"),
            "nothing new to sync"
        );
    }

    /// `deploy`, recorded with its web service (as the API records a design whose database
    /// connects to the web module), and the service address synced over both replicas.
    async fn deploy_serving(pool: &Pool, provider: &Provider) {
        use apelora_persistence::Outcome;
        deploy(pool, provider).await;
        let app = apelora_persistence::ensure_application(pool, "shop")
            .await
            .expect("app");
        let desired = json!([
            desired("web-01", 2, Availability::Stateless),
            desired("db-01", 1, Availability::Stateful)
        ]);
        let connections =
            json!([{ "from": "db-01", "to": "web-01", "transport": "tcp", "port": 80 }]);
        apelora_persistence::record_deployment(
            pool,
            &apelora_persistence::NewDeployment {
                application_id: app.id,
                project: PROJECT,
                revision: 2,
                desired: &desired,
                connections: Some(&connections),
                uplink: Some("incusbr0"),
                service_range: Some("198.18.100.0/28"),
                published: None,
            },
        )
        .await
        .expect("record");
        assert_eq!(
            crate::network::sync(pool, provider, &web_sync()).await,
            Outcome::Succeeded
        );
    }

    /// The backends of `shop`'s web service address, by name (`r1`, `r1-s1`, …).
    async fn web_backends(provider: &Provider) -> Vec<String> {
        use apelora_domain::network::network_name;
        let lbs = provider
            .load_balancers(PROJECT, &network_name("shop"))
            .await
            .expect("lbs");
        let mut names: Vec<String> = lbs
            .iter()
            .flat_map(|lb| lb.backends.iter().map(|b| b.name.clone()))
            .collect();
        names.sort();
        names
    }

    /// Lab, 2026-12-12 (S10 drill): when the failed member came back, the supervisor retired the
    /// substitute that served the service address and kept the returned original, which first
    /// had to settle and pass the check from another member before it could join; the service
    /// ran on one replica meanwhile. When neither instance keeps replicas further apart, the
    /// slot keeps the one that serves, and the returned original goes without ever joining.
    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_returning_member_keeps_the_substitutes_that_serve_when_spreading_does_not_decide(
        pool: Pool,
    ) {
        use apelora_persistence::Outcome;
        let mock = MockIncus::default();
        let provider = Provider::Mock(mock.clone());
        deploy_serving(&pool, &provider).await; // both web replicas on mock-member-01
        assert_eq!(web_backends(&provider).await, ["r1", "r2"]);

        set_member(&mock, "mock-member-01", "Offline");
        let mut supervisor = Supervisor::new(Duration::ZERO);
        supervisor.pass(&pool, &provider).await.expect("pass");
        drain(&pool, &provider).await; // both substitutes on mock-member-02
        assert_eq!(
            crate::network::sync(&pool, &provider, &web_sync()).await,
            Outcome::Succeeded
        );
        assert_eq!(web_backends(&provider).await, ["r1-s1", "r2-s1"]);

        // The member returns. Each original shares its member with the other original, as each
        // substitute does: spreading does not decide, serving does.
        set_member(&mock, "mock-member-01", "Online");
        let mut retired = supervisor.pass(&pool, &provider).await.expect("pass");
        retired.sort();
        assert_eq!(retired, ["shop-web-01", "shop-web-01-r2"]);
        drain(&pool, &provider).await;
        // (A delete that found its replica listed waits for it to leave first.)
        sqlx::query("UPDATE jobs SET run_after = now() WHERE status = 'pending'")
            .execute(&pool)
            .await
            .expect("due");
        drain(&pool, &provider).await;
        let mut names: Vec<String> = provider
            .instances()
            .await
            .expect("list")
            .into_iter()
            .filter(|i| i.name.starts_with("shop-web-01"))
            .map(|i| i.name)
            .collect();
        names.sort();
        assert_eq!(names, ["shop-web-01-r2-s1", "shop-web-01-s1"]);
        assert_eq!(web_backends(&provider).await, ["r1-s1", "r2-s1"]);
    }

    /// The same return, when the original keeps replicas apart and the substitute shares a
    /// member with another replica: the original is kept, but the substitute is retired only
    /// once the original serves the service address again, so the service never shrinks.
    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_substitute_is_retired_only_once_the_replica_kept_serves_again(pool: Pool) {
        use apelora_persistence::Outcome;
        let mock = MockIncus::default();
        let provider = Provider::Mock(mock.clone());
        deploy_serving(&pool, &provider).await;
        // Replica 2 runs on mock-member-02, replica 1 stays on mock-member-01.
        assert!(mock.moved_by_evacuation(PROJECT, "shop-web-01-r2", "mock-member-02"));
        provider
            .change_state(
                PROJECT,
                "shop-web-01-r2",
                apelora_domain::InstanceAction::Start,
                false,
            )
            .await
            .expect("start");

        set_member(&mock, "mock-member-01", "Offline");
        let mut supervisor = Supervisor::new(Duration::ZERO);
        assert_eq!(
            supervisor.pass(&pool, &provider).await.expect("pass"),
            ["shop-web-01-s1"]
        );
        drain(&pool, &provider).await; // the substitute lands beside replica 2
        assert_eq!(
            crate::network::sync(&pool, &provider, &web_sync()).await,
            Outcome::Succeeded
        );
        assert_eq!(web_backends(&provider).await, ["r1-s1", "r2"]);

        // The member returns: the original is the one to keep, but it does not serve yet.
        set_member(&mock, "mock-member-01", "Online");
        let queued = supervisor.pass(&pool, &provider).await.expect("pass");
        assert!(
            queued.is_empty(),
            "nothing retired before the original serves: {queued:?}"
        );
        assert_eq!(web_backends(&provider).await, ["r1-s1", "r2"]);

        // A sync lets the original join; then the substitute is retired, and leaves.
        assert_eq!(
            crate::network::sync(&pool, &provider, &web_sync()).await,
            Outcome::Succeeded
        );
        assert_eq!(web_backends(&provider).await, ["r1", "r1-s1", "r2"]);
        assert_eq!(
            supervisor.pass(&pool, &provider).await.expect("pass"),
            ["shop-web-01-s1"]
        );
        drain(&pool, &provider).await;
        sqlx::query("UPDATE jobs SET run_after = now() WHERE status = 'pending'")
            .execute(&pool)
            .await
            .expect("due");
        drain(&pool, &provider).await;
        assert_eq!(web_backends(&provider).await, ["r1", "r2"]);
        assert!(
            provider
                .instance(PROJECT, "shop-web-01-s1")
                .await
                .expect("read")
                .is_none(),
            "the substitute is deleted once it has left"
        );
    }

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn retirement_waits_for_a_running_slot_and_never_decides_twice(pool: Pool) {
        let mock = MockIncus::default();
        let provider = Provider::Mock(mock.clone());
        deploy(&pool, &provider).await;
        set_member(&mock, "mock-member-01", "Offline");
        let mut supervisor = Supervisor::new(Duration::ZERO);
        supervisor.pass(&pool, &provider).await.expect("pass");
        drain(&pool, &provider).await;

        // The member returns, but its instances are still starting: nothing is retired yet.
        set_member(&mock, "mock-member-01", "Online");
        for name in ["shop-web-01", "shop-web-01-r2"] {
            provider
                .change_state(PROJECT, name, apelora_domain::InstanceAction::Stop, true)
                .await
                .expect("booting");
        }
        let queued = supervisor.pass(&pool, &provider).await.expect("pass");
        assert!(
            !queued.iter().any(|n| n.ends_with("-s1")),
            "no retirement while a slot is not all running: {queued:?}"
        );
        drain(&pool, &provider).await; // the originals are started again

        // Now one decision per slot, and the next pass does not reverse it.
        let first = supervisor.pass(&pool, &provider).await.expect("pass");
        assert_eq!(first.len(), 2, "{first:?}");
        let second = supervisor.pass(&pool, &provider).await.expect("pass");
        assert!(
            second.is_empty(),
            "a slot with a retirement in flight is left alone: {second:?}"
        );
        drain(&pool, &provider).await;
        let names: Vec<String> = provider
            .instances()
            .await
            .expect("list")
            .into_iter()
            .filter(|i| i.name.starts_with("shop-web-01"))
            .map(|i| i.name)
            .collect();
        assert_eq!(
            names.len(),
            2,
            "one instance per replica, none lost: {names:?}"
        );
    }

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn an_application_that_hangs_behind_an_open_port_is_caught_by_its_readiness_command(
        pool: Pool,
    ) {
        use apelora_domain::plan::replica_name;
        use apelora_incus_adapter::ProbeBehaviour;
        let mock = MockIncus::default();
        let provider = Provider::Mock(mock.clone());
        deploy_with(&pool, &provider, true).await;
        web_service(&pool, &provider).await;
        let (r1, r2) = (
            replica_name("shop", "web-01", 1),
            replica_name("shop", "web-01", 2),
        );
        let db = replica_name("shop", "db-01", 1);
        let policy = HealthPolicy {
            restart_cooldown: 3600.0,
            ..HealthPolicy::immediate()
        };
        let mut supervisor = Supervisor::new(Duration::ZERO).with_health(policy);
        let health = |pool: Pool| async move {
            apelora_persistence::application_health(&pool, "shop")
                .await
                .expect("health")
                .into_iter()
                .map(|h| (h.instance, h.health, h.detail))
                .collect::<Vec<_>>()
        };

        // Port checks pass and every command exits 0: healthy, including the database, which has
        // no service address and is checked by its command alone. Nothing runs as root.
        assert!(
            supervisor
                .pass(&pool, &provider)
                .await
                .expect("pass")
                .is_empty()
        );
        let all = health(pool.clone()).await;
        let find = |name: &str| {
            all.iter()
                .find(|h| h.0 == name)
                .unwrap_or_else(|| panic!("{name} in {all:?}"))
                .clone()
        };
        assert_eq!(find(&r1).1, "healthy");
        assert_eq!(find(&r1).2, "port check and readiness command passing");
        assert_eq!(
            (find(&db).1.as_str(), find(&db).2.as_str()),
            ("healthy", "readiness command passing")
        );
        let ran = mock.probes_run.lock().expect("lock").clone();
        assert!(
            ran.iter().any(|(n, c)| n == &r1 && c == &["web-ready"]),
            "{ran:?}"
        );
        assert!(
            ran.iter().any(|(n, c)| n == &db && c == &["db-ready"]),
            "{ran:?}"
        );

        // r2's port still answers but its application is not ready: unhealthy, restarted once.
        mock.probe_results
            .lock()
            .expect("lock")
            .insert(r2.clone(), ProbeBehaviour::Exit(1));
        assert_eq!(
            supervisor.pass(&pool, &provider).await.expect("pass"),
            std::slice::from_ref(&r2)
        );
        drain(&pool, &provider).await;
        assert_eq!(mock.net().restarts, std::slice::from_ref(&r2));
        let after = health(pool.clone()).await;
        let r2h = after.iter().find(|h| h.0 == r2).expect("r2");
        assert_eq!(
            (r2h.1.as_str(), r2h.2.as_str()),
            ("unhealthy", "readiness command failing")
        );
        assert_eq!(
            after.iter().find(|h| h.0 == r1).expect("r1").1,
            "healthy",
            "the sibling is untouched"
        );

        // A command that is too slow fails too. A stateful module is reported, never restarted.
        mock.probe_results
            .lock()
            .expect("lock")
            .insert(r2.clone(), ProbeBehaviour::Exit(0));
        mock.probe_results
            .lock()
            .expect("lock")
            .insert(db.clone(), ProbeBehaviour::TimesOut);
        supervisor.pass(&pool, &provider).await.expect("pass");
        drain(&pool, &provider).await;
        let after = health(pool.clone()).await;
        assert_eq!(after.iter().find(|h| h.0 == db).expect("db").1, "unhealthy");
        assert_eq!(mock.net().restarts.len(), 1, "no restart of the database");

        // A command Incus cannot run says nothing: a misdeclared command restarts nobody, and a
        // healthy replica stays healthy on its port check.
        mock.probe_results
            .lock()
            .expect("lock")
            .insert(r1.clone(), ProbeBehaviour::CannotRun("no such file".into()));
        assert!(
            supervisor
                .pass(&pool, &provider)
                .await
                .expect("pass")
                .is_empty()
        );
        let after = health(pool.clone()).await;
        let r1h = after.iter().find(|h| h.0 == r1).expect("r1");
        assert_eq!(r1h.1, "healthy");
        assert_eq!(mock.net().restarts.len(), 1);
    }

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_sync_writes_only_the_acls_whose_rules_changed(pool: Pool) {
        use apelora_domain::network::{Connection, SyncRequest};
        use apelora_persistence::Outcome;
        let mock = MockIncus::default();
        let provider = Provider::Mock(mock.clone());
        deploy(&pool, &provider).await;
        let mut s = SyncRequest {
            project: PROJECT.into(),
            application: "shop".into(),
            uplink: "incusbr0".into(),
            modules: vec!["web-01".into(), "db-01".into(), "cache-01".into()],
            connections: vec![Connection {
                from: "web-01".into(),
                to: "db-01".into(),
                transport: "tcp".into(),
                port: Some(5432),
            }],
            replicas: [("web-01".to_owned(), 2)].into(),
            stateless: Vec::new(),
            service_range: None,
            published: Vec::new(),
            internet: Default::default(),
            resolvers: Vec::new(),
        };
        let sync = async |s: &SyncRequest| {
            let before = mock.net().acl_writes;
            // cache-01 is never deployed, so the sync waits for it; the rules are written anyway.
            let _: Outcome = crate::network::sync(&pool, &provider, s).await;
            mock.net().acl_writes - before
        };
        assert_eq!(
            sync(&s).await,
            3,
            "web-01 and db-01 have their connection; all three may look names up"
        );
        assert_eq!(sync(&s).await, 0, "nothing changed");
        s.connections.push(Connection {
            from: "web-01".into(),
            to: "cache-01".into(),
            transport: "tcp".into(),
            port: Some(6379),
        });
        assert_eq!(sync(&s).await, 2, "both ends of the new connection");
        // Rules changed outside Apelora are put back.
        mock.net()
            .acls
            .get_mut(&format!("{PROJECT}/shop-db-01"))
            .expect("acl")
            .0
            .clear();
        assert_eq!(sync(&s).await, 1);
        assert_eq!(sync(&s).await, 0);
    }

    /// Incus 7.8 applies a module's egress rules where OVN no longer exempts the reply to a load
    /// balancer's health check, so the default egress action rejected it and every backend stayed
    /// unchecked (REAL INCUS TESTED by hand; this test is MOCK VERIFIED: it shows the rule
    /// is written, not that OVN honours it).
    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_sync_lets_a_module_behind_a_service_address_answer_its_health_check(pool: Pool) {
        use apelora_domain::network::{AclRule, Connection, SyncRequest, network_name};
        use apelora_persistence::Outcome;
        let mock = MockIncus::default();
        let provider = Provider::Mock(mock.clone());
        deploy(&pool, &provider).await;
        let s = SyncRequest {
            project: PROJECT.into(),
            application: "shop".into(),
            uplink: "incusbr0".into(),
            modules: vec!["web-01".into(), "db-01".into()],
            connections: vec![Connection {
                from: "db-01".into(),
                to: "web-01".into(),
                transport: "tcp".into(),
                port: Some(80),
            }],
            replicas: [("web-01".to_owned(), 2)].into(),
            stateless: vec!["web-01".into()],
            service_range: Some("198.18.100.0/28".into()),
            published: Vec::new(),
            internet: Default::default(),
            resolvers: Vec::new(),
        };
        // Without the name lookups every module has (tested on their own).
        let egress = |module: &str| -> Vec<AclRule> {
            mock.net().acls[&format!("{PROJECT}/shop-{module}")]
                .1
                .iter()
                .filter(|r| r.description != "name lookups")
                .cloned()
                .collect()
        };
        let writes = || {
            let net = mock.net();
            (net.acl_writes, net.load_balancer_writes)
        };
        // A new application: the network, its subnet, the rule and the load balancer in one sync.
        assert!(!mock.net().networks.contains(&format!("{PROJECT}/shop")));
        assert_eq!(
            crate::network::sync(&pool, &provider, &s).await,
            Outcome::Succeeded
        );
        // The mock's application network is 10.99.0.1/24: the check comes from 10.99.0.254.
        let reply = AclRule {
            action: "allow".into(),
            source: String::new(),
            destination: "10.99.0.254/32".into(),
            protocol: "tcp".into(),
            destination_port: String::new(),
            source_port: "80".into(),
            state: "enabled".into(),
            description: "health check reply".into(),
        };
        assert_eq!(egress("web-01"), vec![reply.clone()]);
        assert_eq!(
            egress("db-01")
                .iter()
                .map(|r| (r.destination.as_str(), r.source_port.as_str()))
                .collect::<Vec<_>>(),
            vec![("$shop-web-01", "")],
            "not behind a service address: only its connection"
        );
        let lbs = provider
            .load_balancers(PROJECT, &network_name("shop"))
            .await
            .expect("lbs");
        assert_eq!(lbs.len(), 1, "{lbs:?}");
        assert_eq!(writes(), (2, 1));
        // Nothing changed: the rule compares equal, so nothing is written again.
        assert_eq!(
            crate::network::sync(&pool, &provider, &s).await,
            Outcome::Succeeded
        );
        assert_eq!(writes(), (2, 1));

        // An application synced before the rule existed gets it on its next sync, by one ACL
        // write: no instance is restarted and the load balancer is not touched.
        mock.net()
            .acls
            .get_mut(&format!("{PROJECT}/shop-web-01"))
            .expect("acl")
            .1
            .clear();
        assert_eq!(
            crate::network::sync(&pool, &provider, &s).await,
            Outcome::Succeeded
        );
        assert_eq!(egress("web-01"), vec![reply]);
        assert_eq!(writes(), (3, 1));
        assert!(mock.net().restarts.is_empty());

        // The module is no longer behind a service address: the rule goes with it.
        let alone = SyncRequest {
            stateless: Vec::new(),
            ..s
        };
        assert_eq!(
            crate::network::sync(&pool, &provider, &alone).await,
            Outcome::Succeeded
        );
        assert!(egress("web-01").is_empty(), "{:?}", egress("web-01"));
    }

    /// The name lookup rules of a module: `(destination, protocol, port)`.
    fn lookups(mock: &MockIncus, module: &str) -> Vec<(String, String, String)> {
        mock.net()
            .acls
            .get(&format!("{PROJECT}/shop-{module}"))
            .map(|(_, egress)| {
                egress
                    .iter()
                    .filter(|r| r.description == "name lookups")
                    .map(|r| {
                        (
                            r.destination.clone(),
                            r.protocol.clone(),
                            r.destination_port.clone(),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Both lookups at the mock's first resolver: its instances' `resolv.conf` names 192.0.2.53.
    fn mock_lookups() -> Vec<(String, String, String)> {
        ["udp", "tcp"]
            .map(|protocol| {
                (
                    "192.0.2.53/32".to_owned(),
                    protocol.to_owned(),
                    "53".to_owned(),
                )
            })
            .to_vec()
    }

    fn shop_without_services() -> apelora_domain::network::SyncRequest {
        apelora_domain::network::SyncRequest {
            project: PROJECT.into(),
            application: "shop".into(),
            uplink: "incusbr0".into(),
            modules: vec!["web-01".into(), "db-01".into()],
            connections: vec![apelora_domain::network::Connection {
                from: "web-01".into(),
                to: "db-01".into(),
                transport: "tcp".into(),
                port: Some(5432),
            }],
            replicas: [("web-01".to_owned(), 2)].into(),
            stateless: Vec::new(),
            service_range: None,
            published: Vec::new(),
            internet: Default::default(),
            resolvers: Vec::new(),
        }
    }

    /// Incus 7.8 applies a module's egress rules where its own baseline no longer lets a name
    /// lookup through, so the default egress action rejected lookups at the resolvers the
    /// network hands out (REAL INCUS TESTED by hand; this test is MOCK VERIFIED: it shows the
    /// rules are written, not that OVN honours them).
    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_sync_lets_every_module_look_names_up_at_the_networks_first_resolvers(pool: Pool) {
        use apelora_persistence::Outcome;
        let mock = MockIncus::default();
        let provider = Provider::Mock(mock.clone());
        let s = shop_without_services();
        let recorded = || {
            mock.net()
                .dns_upstream
                .get(&format!("{PROJECT}/shop"))
                .cloned()
        };
        // Nothing runs yet, so nothing can say which resolvers the network hands out: the
        // rules are written without lookups, and the sync waits for the instances as before.
        match crate::network::sync(&pool, &provider, &s).await {
            Outcome::Retry(_) | Outcome::Waiting(_) => {}
            other => panic!("{other:?}"),
        }
        assert!(
            mock.net()
                .acls
                .contains_key(&format!("{PROJECT}/shop-web-01"))
        );
        assert!(lookups(&mock, "web-01").is_empty());
        assert_eq!(recorded(), None);

        // The instances run: one sync learns the resolvers from an instance, writes the rules
        // for every module, connected or not, and records the resolvers on the network.
        deploy(&pool, &provider).await;
        assert_eq!(
            crate::network::sync(&pool, &provider, &s).await,
            Outcome::Succeeded
        );
        assert_eq!(lookups(&mock, "web-01"), mock_lookups());
        assert_eq!(lookups(&mock, "db-01"), mock_lookups());
        assert_eq!(recorded().as_deref(), Some("192.0.2.53"));
        // Nothing changed: the rules compare equal, so nothing is written again.
        let writes = mock.net().acl_writes;
        assert_eq!(
            crate::network::sync(&pool, &provider, &s).await,
            Outcome::Succeeded
        );
        assert_eq!(mock.net().acl_writes, writes);

        // An application synced before the rules existed gets them on its next sync, by one
        // write of that ACL and without a restart.
        mock.net()
            .acls
            .get_mut(&format!("{PROJECT}/shop-db-01"))
            .expect("acl")
            .1
            .clear();
        assert_eq!(
            crate::network::sync(&pool, &provider, &s).await,
            Outcome::Succeeded
        );
        assert_eq!(lookups(&mock, "db-01"), mock_lookups());
        assert_eq!(mock.net().acl_writes, writes + 1);
        assert!(mock.net().restarts.is_empty());
    }

    /// With a resolver module the first resolvers are learned before the rules are written, in
    /// the same sync that advertises the resolver, and they stay when the module leaves: the
    /// instances that started under it no longer show them.
    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_resolver_module_keeps_the_first_resolvers_reachable_for_every_module(pool: Pool) {
        use apelora_persistence::Outcome;
        let mock = MockIncus::default();
        let provider = Provider::Mock(mock.clone());
        deploy(&pool, &provider).await;
        let network = format!("{PROJECT}/shop");
        let with = apelora_domain::network::SyncRequest {
            resolvers: vec!["db-01".into()],
            ..shop_without_services()
        };
        assert_eq!(
            crate::network::sync(&pool, &provider, &with).await,
            Outcome::Succeeded
        );
        {
            let net = mock.net();
            assert!(
                net.dns_nameservers
                    .get(&network)
                    .is_some_and(|n| n.starts_with("198.51.100.")),
                "the resolver is advertised: {:?}",
                net.dns_nameservers
            );
            assert_eq!(
                net.dns_upstream.get(&network).map(String::as_str),
                Some("192.0.2.53")
            );
            assert!(
                net.dns_installed
                    .contains_key(&format!("{PROJECT}/shop-db-01"))
            );
        }
        assert_eq!(lookups(&mock, "web-01"), mock_lookups());
        assert_eq!(
            lookups(&mock, "db-01"),
            mock_lookups(),
            "the resolver forwards to them"
        );
        // The resolver leaves the design: what it advertised goes, the first resolvers stay.
        assert_eq!(
            crate::network::sync(&pool, &provider, &shop_without_services()).await,
            Outcome::Succeeded
        );
        {
            let net = mock.net();
            assert!(!net.dns_nameservers.contains_key(&network));
            assert_eq!(
                net.dns_upstream.get(&network).map(String::as_str),
                Some("192.0.2.53")
            );
        }
        assert_eq!(lookups(&mock, "web-01"), mock_lookups());
    }

    /// On a network with an IPv6 subnet the IPv6 resolver reaches an instance with its IPv6
    /// address. An instance still waiting for that address is not asked: its list would lack
    /// the IPv6 resolver, and what is recorded is not learned again.
    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn the_first_resolvers_are_read_only_from_an_instance_with_all_its_addresses(pool: Pool) {
        use apelora_domain::plan::replica_name;
        use apelora_persistence::Outcome;
        let mock = MockIncus::default();
        let provider = Provider::Mock(mock.clone());
        mock.net().ipv6 = true;
        for instance in [
            replica_name("shop", "web-01", 1),
            replica_name("shop", "web-01", 2),
            replica_name("shop", "db-01", 1),
        ] {
            mock.net().no_ipv6_yet.insert(instance);
        }
        deploy(&pool, &provider).await;
        let s = shop_without_services();
        match crate::network::sync(&pool, &provider, &s).await {
            Outcome::Retry(_) => {}
            other => panic!("{other:?}"),
        }
        assert!(lookups(&mock, "web-01").is_empty());
        assert!(mock.net().dns_upstream.is_empty());
        mock.net().no_ipv6_yet.clear();
        assert_eq!(
            crate::network::sync(&pool, &provider, &s).await,
            Outcome::Succeeded
        );
        assert_eq!(lookups(&mock, "web-01"), mock_lookups());
        assert_eq!(lookups(&mock, "db-01"), mock_lookups());
    }

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_resolver_only_one_module_names_is_not_allowed_for_name_lookups(pool: Pool) {
        use apelora_domain::plan::replica_name;
        use apelora_persistence::Outcome;
        let mock = MockIncus::default();
        let provider = Provider::Mock(mock.clone());
        deploy(&pool, &provider).await;
        // One module's file was changed inside the guest: it names an outside address too.
        let changed = format!("{PROJECT}/{}", replica_name("shop", "db-01", 1));
        mock.net().resolv_conf.insert(
            changed.clone(),
            "nameserver 203.0.113.9\nnameserver 192.0.2.53\n".into(),
        );
        let s = shop_without_services();
        assert_eq!(
            crate::network::sync(&pool, &provider, &s).await,
            Outcome::Succeeded
        );
        // Only the address every asked instance names is allowed and recorded.
        assert_eq!(lookups(&mock, "web-01"), mock_lookups());
        assert_eq!(lookups(&mock, "db-01"), mock_lookups());
        assert_eq!(
            mock.net().dns_upstream.values().collect::<Vec<_>>(),
            ["192.0.2.53"]
        );
        // The recorded value is never read from a guest again.
        for value in mock.net().resolv_conf.values_mut() {
            *value = "nameserver 203.0.113.9\n".into();
        }
        assert_eq!(
            crate::network::sync(&pool, &provider, &s).await,
            Outcome::Succeeded
        );
        assert_eq!(lookups(&mock, "db-01"), mock_lookups());
    }

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn resolver_reads_cover_other_modules_before_repeating_a_module(pool: Pool) {
        use apelora_domain::plan::replica_name;
        use apelora_persistence::Outcome;
        let mock = MockIncus::default();
        let provider = Provider::Mock(mock.clone());
        deploy(&pool, &provider).await;
        let web = desired("web-01", 3, Availability::Stateless);
        provider
            .create_instance(&deploy_spec("shop", PROJECT, &web, 3, None))
            .await
            .expect("third web replica");
        let mut s = shop_without_services();
        s.replicas.insert("web-01".into(), 3);
        // All three web replicas name an extra address. The database does not.
        for r in 1..=3 {
            mock.net().resolv_conf.insert(
                format!("{PROJECT}/{}", replica_name("shop", "web-01", r)),
                "nameserver 203.0.113.9\nnameserver 192.0.2.53\n".into(),
            );
        }
        assert_eq!(
            crate::network::sync(&pool, &provider, &s).await,
            Outcome::Succeeded
        );
        assert_eq!(lookups(&mock, "db-01"), mock_lookups());
    }

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn instances_that_name_no_common_resolver_get_no_name_lookup_rule(pool: Pool) {
        use apelora_domain::plan::replica_name;
        use apelora_persistence::Outcome;
        let mock = MockIncus::default();
        let provider = Provider::Mock(mock.clone());
        deploy(&pool, &provider).await;
        let changed = format!("{PROJECT}/{}", replica_name("shop", "db-01", 1));
        mock.net()
            .resolv_conf
            .insert(changed, "nameserver 203.0.113.9\n".into());
        let s = shop_without_services();
        assert_eq!(
            crate::network::sync(&pool, &provider, &s).await,
            Outcome::Succeeded
        );
        assert!(lookups(&mock, "web-01").is_empty());
        assert!(lookups(&mock, "db-01").is_empty());
        assert!(mock.net().dns_upstream.is_empty());
        // Once the file is as the network wrote it, the next sync learns them.
        mock.net().resolv_conf.clear();
        assert_eq!(
            crate::network::sync(&pool, &provider, &s).await,
            Outcome::Succeeded
        );
        assert_eq!(lookups(&mock, "db-01"), mock_lookups());
    }

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_sync_waits_for_an_ipv6_address_that_comes_after_ipv4(pool: Pool) {
        use apelora_domain::network::SyncRequest;
        use apelora_domain::plan::replica_name;
        use apelora_persistence::Outcome;
        let mock = MockIncus::default();
        let provider = Provider::Mock(mock.clone());
        let r1 = replica_name("shop", "web-01", 1);
        mock.net().ipv6 = true;
        mock.net().no_ipv6_yet.insert(r1.clone());
        deploy(&pool, &provider).await;
        let s = SyncRequest {
            project: PROJECT.into(),
            application: "shop".into(),
            uplink: "incusbr0".into(),
            modules: vec!["web-01".into(), "db-01".into()],
            connections: Vec::new(),
            replicas: [("web-01".to_owned(), 2)].into(),
            stateless: Vec::new(),
            service_range: None,
            published: Vec::new(),
            internet: Default::default(),
            resolvers: Vec::new(),
        };
        let set = |m: &MockIncus| m.net().address_sets[&format!("{PROJECT}/shop-web-01")].clone();
        // IPv4 is there and goes into the set at once, but the sync is not done.
        match crate::network::sync(&pool, &provider, &s).await {
            Outcome::Retry(m) => assert!(m.contains(&r1), "{m}"),
            other => panic!("{other:?}"),
        }
        assert_eq!(set(&mock).iter().filter(|a| a.contains(':')).count(), 1);
        assert_eq!(set(&mock).iter().filter(|a| a.ends_with("/32")).count(), 2);
        mock.net().no_ipv6_yet.clear();
        assert_eq!(
            crate::network::sync(&pool, &provider, &s).await,
            Outcome::Succeeded
        );
        assert_eq!(set(&mock).len(), 4, "both replicas, both families");
        // Without an IPv6 subnet nothing waits for one.
        mock.net().ipv6 = false;
        assert_eq!(
            crate::network::sync(&pool, &provider, &s).await,
            Outcome::Succeeded
        );
    }

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_sync_stops_waiting_for_ipv6_that_never_arrives(pool: Pool) {
        use apelora_domain::network::SyncRequest;
        use apelora_domain::plan::replica_name;
        use apelora_persistence::Outcome;
        let mock = MockIncus::default();
        let provider = Provider::Mock(mock.clone());
        let r1 = replica_name("shop", "web-01", 1);
        mock.net().ipv6 = true;
        mock.net().no_ipv6_yet.insert(r1.clone());
        deploy(&pool, &provider).await;
        let s = SyncRequest {
            project: PROJECT.into(),
            application: "shop".into(),
            uplink: "incusbr0".into(),
            modules: vec!["web-01".into(), "db-01".into()],
            connections: Vec::new(),
            replicas: [("web-01".to_owned(), 2)].into(),
            stateless: Vec::new(),
            service_range: None,
            published: Vec::new(),
            internet: Default::default(),
            resolvers: Vec::new(),
        };
        match crate::network::sync(&pool, &provider, &s).await {
            Outcome::Retry(m) => assert!(m.contains(&r1), "{m}"),
            other => panic!("{other:?}"),
        }
        mock.net().ipv6_wait_over.insert(r1.clone());
        assert_eq!(
            crate::network::sync(&pool, &provider, &s).await,
            Outcome::Succeeded
        );
        let set = mock.net().address_sets[&format!("{PROJECT}/shop-web-01")].clone();
        assert!(
            set.iter().any(|a| a.ends_with("/32")),
            "IPv4 stayed in the set: {set:?}"
        );
        assert_eq!(
            set.iter()
                .filter(|a| a.contains(':') && a.contains("/128"))
                .count(),
            1,
            "only replica 2 has IPv6: {set:?}"
        );
    }

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_sync_refused_while_a_member_is_down_says_which_member_and_why(pool: Pool) {
        use apelora_domain::network::{Connection, SyncRequest};
        use apelora_persistence::Outcome;
        let mock = MockIncus::default();
        let provider = Provider::Mock(mock.clone());
        deploy(&pool, &provider).await;
        let s = SyncRequest {
            project: PROJECT.into(),
            application: "shop".into(),
            uplink: "incusbr0".into(),
            modules: vec!["web-01".into(), "db-01".into()],
            connections: vec![Connection {
                from: "db-01".into(),
                to: "web-01".into(),
                transport: "tcp".into(),
                port: Some(80),
            }],
            replicas: [("web-01".to_owned(), 2)].into(),
            stateless: vec!["web-01".into()],
            service_range: Some("198.18.100.0/28".into()),
            published: Vec::new(),
            internet: Default::default(),
            resolvers: Vec::new(),
        };
        mock.net().unreachable_member = Some("mock-member-02.invalid:8443".into());
        match crate::network::sync(&pool, &provider, &s).await {
            Outcome::Failed(m) => {
                assert!(
                    m.starts_with("Traffic cannot move to replacement replicas"),
                    "{m}"
                );
                assert!(
                    m.contains("while cluster member mock-member-02 is unreachable"),
                    "{m}"
                );
            }
            other => panic!("{other:?}"),
        }
        // A member Incus no longer lists is named by its address.
        mock.net().unreachable_member = Some("192.0.2.9:8443".into());
        match crate::network::sync(&pool, &provider, &s).await {
            Outcome::Failed(m) => {
                assert!(m.contains("the cluster member at 192.0.2.9:8443"), "{m}")
            }
            other => panic!("{other:?}"),
        }
        mock.net().unreachable_member = None;
        assert_eq!(
            crate::network::sync(&pool, &provider, &s).await,
            Outcome::Succeeded
        );
    }

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_replica_about_to_move_leaves_its_service_address_unless_nothing_else_serves(
        pool: Pool,
    ) {
        use apelora_domain::network::network_name;
        use apelora_persistence::Outcome;
        use apelora_persistence::drains::{Drain, drain, end_drains_from};
        let mock = MockIncus::default();
        let provider = Provider::Mock(mock.clone());
        deploy(&pool, &provider).await;
        let s = web_sync();
        let backends = || async {
            assert_eq!(
                crate::network::sync(&pool, &provider, &s).await,
                Outcome::Succeeded
            );
            let lbs = provider
                .load_balancers(PROJECT, &network_name("shop"))
                .await
                .expect("lbs");
            let mut names: Vec<String> = lbs[0].backends.iter().map(|b| b.name.clone()).collect();
            names.sort();
            names
        };
        assert_eq!(backends().await, ["r1", "r2"]);
        let (r1, r2) = ("shop-web-01", "shop-web-01-r2");
        let observed = provider.instances().await.expect("instances");
        let at = |name: &str| {
            observed
                .iter()
                .find(|i| i.name == name)
                .expect("instance")
                .location
                .clone()
        };
        let d = |instance: &str, from_member: String| Drain {
            project: PROJECT.into(),
            instance: instance.into(),
            from_member,
        };
        drain(&pool, &[d(r1, at(r1))], "test").await.expect("drain");
        assert_eq!(backends().await, ["r2"], "the replica about to move is out");
        // Both about to move: they keep serving until they stop, rather than no backend at all.
        drain(&pool, &[d(r2, at(r2))], "test").await.expect("drain");
        assert_eq!(backends().await, ["r1", "r2"]);
        // A drain holds only while the instance is still on the member it is leaving.
        drain(&pool, &[d(r2, "somewhere-else".into())], "test")
            .await
            .expect("drain");
        assert_eq!(backends().await, ["r2"]);
        end_drains_from(&pool, &at(r1)).await.expect("end");
        assert_eq!(backends().await, ["r1", "r2"]);
    }

    /// A12 (2026-12-12, REAL INCUS TESTED): on a busy lab, a backend added to an OVN load
    /// balancer two or three seconds after its port came up was never sent a request; OVN's
    /// router reset every connection it chose for that backend until the next change of the load
    /// balancer. A replica joining a service address that other replicas serve (here: a third)
    /// joins once its address has been seen for the settle time; meanwhile the sync waits
    /// without using an attempt and what serves keeps serving unchanged. A service that nothing
    /// serves yet takes its first replicas at once.
    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_new_replica_joins_its_service_address_only_once_its_address_has_settled(pool: Pool) {
        use apelora_domain::network::network_name;
        use apelora_persistence::Outcome;
        let settle = Duration::from_millis(400);
        crate::network::settle_in_tests(settle);
        let mock = MockIncus::default();
        let provider = Provider::Mock(mock.clone());
        deploy(&pool, &provider).await;
        let backends = || async {
            let lbs = provider
                .load_balancers(PROJECT, &network_name("shop"))
                .await
                .expect("lbs");
            let mut names: Vec<String> = lbs
                .iter()
                .flat_map(|lb| lb.backends.iter().map(|b| b.name.clone()))
                .collect();
            names.sort();
            names
        };
        let mut s = web_sync();
        assert_eq!(
            crate::network::sync(&pool, &provider, &s).await,
            Outcome::Succeeded,
            "nothing serves yet: the first replicas join at once"
        );
        assert_eq!(backends().await, ["r1", "r2"]);
        // A third replica: the two keep serving while it settles, then it joins.
        let app = apelora_persistence::ensure_application(&pool, "shop")
            .await
            .expect("app");
        let spec = apelora_domain::plan::deploy_spec(
            "shop",
            PROJECT,
            &desired("web-01", 3, Availability::Stateless),
            3,
            None,
        );
        enqueue_job(
            &pool,
            "instance.create",
            Some(app.id),
            &serde_json::to_value(&spec).expect("json"),
            None,
        )
        .await
        .expect("enqueue");
        drain(&pool, &provider).await;
        s.replicas.insert("web-01".into(), 3);
        assert_eq!(
            crate::network::sync(&pool, &provider, &s).await,
            Outcome::Waiting(3)
        );
        assert_eq!(backends().await, ["r1", "r2"]);
        tokio::time::sleep(settle).await;
        assert_eq!(
            crate::network::sync(&pool, &provider, &s).await,
            Outcome::Succeeded
        );
        assert_eq!(backends().await, ["r1", "r2", "r3"]);
    }

    /// A12 (2026-12-12): scaling back from eight replicas deleted six of them while they were
    /// still backends of their service address, and the requests OVN sent them in the seconds
    /// before the next sync failed. A replica now leaves its service address first: the delete
    /// waits (without using an attempt) until a sync has taken it out, then deletes it. The last
    /// replica serving is deleted at once: there is nothing to send its requests to instead.
    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_replica_leaves_its_service_address_before_it_is_deleted(pool: Pool) {
        use apelora_domain::network::network_name;
        use apelora_persistence::Outcome;
        let mock = MockIncus::default();
        let provider = Provider::Mock(mock.clone());
        deploy(&pool, &provider).await;
        assert_eq!(
            crate::network::sync(&pool, &provider, &web_sync()).await,
            Outcome::Succeeded
        );
        let backends = || async {
            let lbs = provider
                .load_balancers(PROJECT, &network_name("shop"))
                .await
                .expect("lbs");
            let mut names: Vec<String> = lbs[0].backends.iter().map(|b| b.name.clone()).collect();
            names.sort();
            names
        };
        assert_eq!(backends().await, ["r1", "r2"]);
        // Scaled back to one web replica, connections enforced: r2 is removed.
        let app = apelora_persistence::ensure_application(&pool, "shop")
            .await
            .expect("app");
        let desired = json!([
            desired("web-01", 1, Availability::Stateless),
            desired("db-01", 1, Availability::Stateful)
        ]);
        let connections =
            json!([{ "from": "db-01", "to": "web-01", "transport": "tcp", "port": 80 }]);
        apelora_persistence::record_deployment(
            &pool,
            &apelora_persistence::NewDeployment {
                application_id: app.id,
                project: PROJECT,
                revision: 2,
                desired: &desired,
                connections: Some(&connections),
                uplink: Some("incusbr0"),
                service_range: Some("198.18.100.0/28"),
                published: None,
            },
        )
        .await
        .expect("record");
        let exists = |name: &str| {
            let mock = mock.clone();
            let name = name.to_owned();
            async move {
                Provider::Mock(mock)
                    .instance(PROJECT, &name)
                    .await
                    .expect("read")
                    .is_some()
            }
        };
        let remove = |name: &str| {
            let (pool, name) = (pool.clone(), name.to_owned());
            async move {
                enqueue_job(
                    &pool,
                    "instance.delete",
                    Some(app.id),
                    &json!({ "project": PROJECT, "name": name }),
                    None,
                )
                .await
                .expect("enqueue")
                .id()
            }
        };
        let job = remove("shop-web-01-r2").await;
        assert!(
            crate::run_once(&pool, &provider, "test-worker")
                .await
                .expect("run")
        );
        assert!(
            exists("shop-web-01-r2").await,
            "not deleted while it is still a backend"
        );
        let (status, _, _) = apelora_persistence::job_status(&pool, job)
            .await
            .expect("status");
        assert_eq!(status, "pending", "it waits, without using an attempt");
        let drains = apelora_persistence::drains::active_drains(&pool)
            .await
            .expect("drains");
        assert_eq!(
            drains
                .iter()
                .map(|d| d.instance.as_str())
                .collect::<Vec<_>>(),
            ["shop-web-01-r2"]
        );
        // The sync it queued takes the replica out; then it is deleted, and its drain ends.
        drain(&pool, &provider).await;
        assert_eq!(backends().await, ["r1"]);
        sqlx::query("UPDATE jobs SET run_after = now() WHERE id = $1")
            .bind(job)
            .execute(&pool)
            .await
            .expect("due");
        drain(&pool, &provider).await;
        assert!(!exists("shop-web-01-r2").await, "deleted once it left");
        let (status, _, _) = apelora_persistence::job_status(&pool, job)
            .await
            .expect("status");
        assert_eq!(status, "succeeded");
        assert!(
            apelora_persistence::drains::active_drains(&pool)
                .await
                .expect("drains")
                .is_empty()
        );
        // The last replica serving goes at once.
        let last = remove("shop-web-01").await;
        drain(&pool, &provider).await;
        assert!(!exists("shop-web-01").await);
        let (status, _, _) = apelora_persistence::job_status(&pool, last)
            .await
            .expect("status");
        assert_eq!(status, "succeeded");
    }

    /// Lab, 2026-12-12: removing a whole application made its two replicas wait to leave their
    /// service address for a minute each, and the sync each delete queued superseded the
    /// removal's own network sync, so the application's network, ACLs and service address
    /// stayed behind. An application without a deployment record in the project is going away:
    /// its replicas are deleted at once, and its removal sync does the rest.
    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn replicas_of_a_removed_application_are_deleted_without_waiting_to_leave(pool: Pool) {
        use apelora_domain::network::network_name;
        use apelora_persistence::Outcome;
        let mock = MockIncus::default();
        let provider = Provider::Mock(mock.clone());
        deploy(&pool, &provider).await;
        assert_eq!(
            crate::network::sync(&pool, &provider, &web_sync()).await,
            Outcome::Succeeded
        );
        let app = apelora_persistence::ensure_application(&pool, "shop")
            .await
            .expect("app");
        // The removal: an empty deployment removes the record.
        apelora_persistence::record_deployment(
            &pool,
            &apelora_persistence::NewDeployment {
                application_id: app.id,
                project: PROJECT,
                revision: 2,
                desired: &json!([]),
                connections: None,
                uplink: None,
                service_range: None,
                published: None,
            },
        )
        .await
        .expect("record");
        let mut jobs = Vec::new();
        for name in ["shop-web-01", "shop-web-01-r2"] {
            jobs.push(
                enqueue_job(
                    &pool,
                    "instance.delete",
                    Some(app.id),
                    &json!({ "project": PROJECT, "name": name }),
                    None,
                )
                .await
                .expect("enqueue")
                .id(),
            );
        }
        drain(&pool, &provider).await;
        for job in jobs {
            let (status, _, _) = apelora_persistence::job_status(&pool, job)
                .await
                .expect("status");
            assert_eq!(status, "succeeded", "deleted without waiting to leave");
        }
        assert!(
            apelora_persistence::drains::active_drains(&pool)
                .await
                .expect("drains")
                .is_empty()
        );
        let resyncs: i64 =
            sqlx::query_scalar("SELECT count(*) FROM jobs WHERE kind = 'network.resync'")
                .fetch_one(&pool)
                .await
                .expect("count");
        assert_eq!(
            resyncs, 0,
            "no sync that would supersede the removal's sync"
        );
        assert!(
            !provider
                .load_balancers(PROJECT, &network_name("shop"))
                .await
                .expect("lbs")
                .is_empty(),
            "the removal's own sync (not queued here) removes the service address"
        );
    }

    /// `shop`'s sync with web-01's service address (two replicas, reached by db-01 on port 80).
    fn web_sync() -> apelora_domain::network::SyncRequest {
        use apelora_domain::network::{Connection, SyncRequest};
        SyncRequest {
            project: PROJECT.into(),
            application: "shop".into(),
            uplink: "incusbr0".into(),
            modules: vec!["web-01".into(), "db-01".into()],
            connections: vec![Connection {
                from: "db-01".into(),
                to: "web-01".into(),
                transport: "tcp".into(),
                port: Some(80),
            }],
            replicas: [("web-01".to_owned(), 2)].into(),
            stateless: vec!["web-01".into()],
            service_range: Some("198.18.100.0/28".into()),
            published: Vec::new(),
            internet: Default::default(),
            resolvers: Vec::new(),
        }
    }

    /// Issue #51, 2026-12-11 experiment: switching the health check off and on after every
    /// change put every backend, healthy ones included, back to `unknown` for about 5 s, in
    /// which OVN cannot take a failing replica out. On Incus 7.7 a plain update keeps the check,
    /// so the sync sends the update and nothing else, also while a new backend is unchecked.
    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_backend_change_sends_the_update_and_does_not_switch_the_health_check(pool: Pool) {
        use apelora_persistence::Outcome;
        use apelora_persistence::drains::{Drain, drain, end_drains_from};
        let mock = MockIncus::default();
        let provider = Provider::Mock(mock.clone());
        deploy(&pool, &provider).await;
        let s = web_sync();
        let sync = async || {
            assert_eq!(
                crate::network::sync(&pool, &provider, &s).await,
                Outcome::Succeeded
            );
            let net = mock.net();
            (net.load_balancer_writes, net.health_check_repairs)
        };
        assert_eq!(
            sync().await,
            (1, 0),
            "created, with its health check as sent"
        );
        assert_eq!(sync().await, (1, 0), "nothing changed, nothing written");
        let r1 = "shop-web-01";
        let at = provider
            .instances()
            .await
            .expect("instances")
            .into_iter()
            .find(|i| i.name == r1)
            .expect("r1")
            .location;
        let out = Drain {
            project: PROJECT.into(),
            instance: r1.into(),
            from_member: at.clone(),
        };
        drain(&pool, &[out], "test").await.expect("drain");
        assert_eq!(sync().await, (2, 0), "r1 out: one update, no switch");
        end_drains_from(&pool, &at).await.expect("end");
        // r1 joins again and OVN has not checked it yet: that is normal for about 5 s.
        mock.net().unchecked.insert(r1.into());
        assert_eq!(sync().await, (3, 0), "r1 back: one update, no switch");
        assert_eq!(
            sync().await,
            (3, 0),
            "an unchecked backend is no reason to switch"
        );
    }

    /// Issue #51: a replica that moved back to a restored member answered OVN's health check
    /// (which runs on its own member) while other members could not reach it.
    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_returning_replica_rejoins_its_service_address_only_once_another_member_reaches_it(
        pool: Pool,
    ) {
        use apelora_domain::network::{Connection, SyncRequest, network_name};
        use apelora_incus_adapter::ProbeBehaviour;
        use apelora_persistence::Outcome;
        use apelora_persistence::drains::{Drain, drain};
        let mock = MockIncus::default();
        let provider = Provider::Mock(mock.clone());
        deploy(&pool, &provider).await;
        let (r1, r2, db) = ("shop-web-01", "shop-web-01-r2", "shop-db-01");
        let place = |name: &str, member: &str| {
            let mut instances = mock.instances.lock().expect("lock");
            let i = instances
                .iter_mut()
                .find(|i| i.instance.name == name)
                .expect("instance");
            i.instance.location = member.into();
        };
        place(r1, "mock-member-01");
        place(r2, "mock-member-02");
        place(db, "mock-member-03");
        let s = SyncRequest {
            project: PROJECT.into(),
            application: "shop".into(),
            uplink: "incusbr0".into(),
            modules: vec!["web-01".into(), "db-01".into()],
            connections: vec![Connection {
                from: "db-01".into(),
                to: "web-01".into(),
                transport: "tcp".into(),
                port: Some(80),
            }],
            replicas: [("web-01".to_owned(), 2)].into(),
            stateless: vec!["web-01".into()],
            service_range: Some("198.18.100.0/28".into()),
            published: Vec::new(),
            internet: Default::default(),
            resolvers: Vec::new(),
        };
        let backends = || async {
            let lbs = provider
                .load_balancers(PROJECT, &network_name("shop"))
                .await
                .expect("lbs");
            let mut names: Vec<String> = lbs[0].backends.iter().map(|b| b.name.clone()).collect();
            names.sort();
            names
        };
        let probes = || mock.probes_run.lock().expect("lock").clone();
        let sync = || crate::network::sync(&pool, &provider, &s);
        // A new service: nothing serves yet, so nothing is held back and nothing is probed.
        assert_eq!(sync().await, Outcome::Succeeded);
        assert_eq!(backends().await, ["r1", "r2"]);
        assert!(probes().is_empty(), "{:?}", probes());
        let address = provider
            .instance_addresses(PROJECT, r1)
            .await
            .expect("addresses")[0]
            .trim_end_matches("/32")
            .to_owned();
        // r1 is drained from the member it is leaving, then runs on another one.
        let pool_ref = &pool;
        let leave = |from: &'static str| async move {
            drain(
                pool_ref,
                &[Drain {
                    project: PROJECT.into(),
                    instance: r1.into(),
                    from_member: from.into(),
                }],
                "test",
            )
            .await
            .expect("drain");
        };
        leave("mock-member-01").await;
        assert_eq!(sync().await, Outcome::Succeeded);
        assert_eq!(backends().await, ["r2"], "drained before the move");
        place(r1, "mock-member-04");
        // From the database on another member, the returning replica does not answer.
        mock.probe_results
            .lock()
            .expect("lock")
            .insert(db.into(), ProbeBehaviour::TimesOut);
        // A hold is an expected wait: the sync runs again, and fails only when attempts run out.
        match sync().await {
            Outcome::Retry(m) => {
                assert!(m.contains(r1) && m.contains(db), "{m}");
                assert!(m.contains("mock-member-03"), "names the member: {m}");
            }
            other => panic!("held back, and the sync retried: {other:?}"),
        }
        assert_eq!(backends().await, ["r2"], "held out of rotation");
        let ran = probes();
        let (prober, command) = ran.last().expect("a probe ran");
        assert_eq!(prober, db, "probed from the instance that connects to it");
        assert!(
            command.iter().any(|a| a == &address) && command.iter().any(|a| a == "80"),
            "{command:?}"
        );
        // The path works: it rejoins.
        mock.probe_results
            .lock()
            .expect("lock")
            .insert(db.into(), ProbeBehaviour::Exit(0));
        assert_eq!(sync().await, Outcome::Succeeded);
        assert_eq!(backends().await, ["r1", "r2"]);
        // Already serving: not probed again.
        let before = probes().len();
        assert_eq!(sync().await, Outcome::Succeeded);
        assert_eq!(probes().len(), before);

        // A path that stays broken holds it only for a bounded time.
        leave("mock-member-04").await;
        assert_eq!(sync().await, Outcome::Succeeded);
        place(r1, "mock-member-01");
        mock.probe_results
            .lock()
            .expect("lock")
            .insert(db.into(), ProbeBehaviour::Exit(1));
        assert!(matches!(sync().await, Outcome::Retry(_)));
        assert_eq!(backends().await, ["r2"]);
        crate::network::end_rejoin_hold(PROJECT, r1, "mock-member-01");
        assert_eq!(sync().await, Outcome::Succeeded, "joins after the hold");
        assert_eq!(backends().await, ["r1", "r2"]);

        // A prober that cannot run the check (no shell tool) says nothing: it joins.
        leave("mock-member-01").await;
        assert_eq!(sync().await, Outcome::Succeeded);
        place(r1, "mock-member-04");
        mock.probe_results
            .lock()
            .expect("lock")
            .insert(db.into(), ProbeBehaviour::Exit(127));
        assert_eq!(sync().await, Outcome::Succeeded);
        assert_eq!(backends().await, ["r1", "r2"]);

        // Nothing on another member connects to it: it joins without the check.
        leave("mock-member-04").await;
        assert_eq!(sync().await, Outcome::Succeeded);
        place(r1, "mock-member-03");
        mock.probe_results
            .lock()
            .expect("lock")
            .insert(db.into(), ProbeBehaviour::TimesOut);
        let before = probes().len();
        assert_eq!(sync().await, Outcome::Succeeded);
        assert_eq!(backends().await, ["r1", "r2"]);
        assert_eq!(probes().len(), before, "no prober on another member");
    }

    /// After a replica joins, the watch keeps checking it from other members (issue #51): every
    /// 10 s for five minutes, then at the health cadence. One that other members stop reaching
    /// while its own member still does is taken out, and put back once it answers again.
    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_replica_other_members_stop_reaching_is_taken_out_until_it_answers_again(pool: Pool) {
        use crate::reach::{REACH_DRAIN_BY, ReachWatch};
        use apelora_domain::network::network_name;
        use apelora_incus_adapter::ProbeBehaviour;
        use apelora_persistence::Outcome;
        use apelora_persistence::drains::{Drain, active_drains_by};
        let mock = MockIncus::default();
        let provider = Provider::Mock(mock.clone());
        deploy(&pool, &provider).await;
        let (r1, r2, db) = ("shop-web-01", "shop-web-01-r2", "shop-db-01");
        for (name, member) in [
            (r1, "mock-member-01"),
            (r2, "mock-member-02"),
            (db, "mock-member-03"),
        ] {
            let mut instances = mock.instances.lock().expect("lock");
            let i = instances
                .iter_mut()
                .find(|i| i.instance.name == name)
                .expect("instance");
            i.instance.location = member.into();
        }
        // The database connects to the web service on port 80.
        let app = apelora_persistence::ensure_application(&pool, "shop")
            .await
            .expect("app");
        let d = serde_json::to_value([
            desired("web-01", 2, Availability::Stateless),
            desired("db-01", 1, Availability::Stateful),
        ])
        .expect("json");
        let conns = json!([{ "from": "db-01", "to": "web-01", "transport": "tcp", "port": 80 }]);
        apelora_persistence::record_deployment(
            &pool,
            &apelora_persistence::NewDeployment {
                application_id: app.id,
                project: PROJECT,
                revision: 2,
                desired: &d,
                connections: Some(&conns),
                uplink: Some("incusbr0"),
                service_range: Some("198.18.100.0/28"),
                published: None,
            },
        )
        .await
        .expect("record");
        let record = apelora_persistence::list_deployments(&pool)
            .await
            .expect("deployments")
            .into_iter()
            .find(|x| x.application == "shop")
            .expect("shop");
        let s = sync_request_for(&record).expect("a sync request");
        let sync = || crate::network::sync(&pool, &provider, &s);
        let backends = || async {
            let lbs = provider
                .load_balancers(PROJECT, &network_name("shop"))
                .await
                .expect("lbs");
            let mut names: Vec<String> = lbs[0].backends.iter().map(|b| b.name.clone()).collect();
            names.sort();
            names
        };
        assert_eq!(sync().await, Outcome::Succeeded);
        assert_eq!(backends().await, ["r1", "r2"]);
        let address = |name: &'static str| {
            let provider = provider.clone();
            async move {
                provider
                    .instance_addresses(PROJECT, name)
                    .await
                    .expect("addresses")[0]
                    .trim_end_matches("/32")
                    .to_owned()
            }
        };
        let (a1, a2) = (address(r1).await, address(r2).await);
        // Checks from the database of one replica's address (not counting checks run inside it).
        let checks_of = |a: &str| {
            mock.probes_run
                .lock()
                .expect("lock")
                .iter()
                .filter(|(prober, c)| prober == db && c.iter().any(|x| x == a))
                .count()
        };
        let set = |key: String, b: Option<ProbeBehaviour>| {
            let mut results = mock.probe_results.lock().expect("lock");
            match b {
                Some(b) => results.insert(key, b),
                None => results.remove(&key),
            };
        };
        let ours = || active_drains_by(&pool, REACH_DRAIN_BY);
        let audited = |action: &'static str| {
            let pool = pool.clone();
            async move {
                recent_audit(&pool, 100)
                    .await
                    .expect("audit")
                    .into_iter()
                    .filter(|e| e.action == action && e.target == format!("{PROJECT}/{r1}"))
                    .count()
            }
        };
        let t0 = Instant::now();
        let at = |secs: u64| t0 + Duration::from_secs(secs);
        let mut watch = ReachWatch::new(Duration::from_secs(30));

        // Both answer from the database's member.
        watch
            .pass_at(&pool, &provider, None, at(0))
            .await
            .expect("pass");
        assert_eq!((checks_of(&a1), checks_of(&a2)), (1, 1), "both checked");
        // Just joined: checked every 10 s, so not again 5 s later.
        watch
            .pass_at(&pool, &provider, None, at(5))
            .await
            .expect("pass");
        assert_eq!((checks_of(&a1), checks_of(&a2)), (1, 1));

        // r1 stops answering from the database's member; its own member (OVN's check) still
        // reaches it, and the database still reaches r2: r1 is taken out, with a reason.
        set(format!("{db}@{a1}"), Some(ProbeBehaviour::TimesOut));
        watch
            .pass_at(&pool, &provider, None, at(11))
            .await
            .expect("pass");
        assert_eq!(
            ours().await.expect("drains"),
            [Drain {
                project: PROJECT.into(),
                instance: r1.into(),
                from_member: "mock-member-01".into(),
            }]
        );
        assert_eq!(audited("application.replica.unreachable").await, 1);
        let detail = recent_audit(&pool, 100)
            .await
            .expect("audit")
            .into_iter()
            .find(|e| e.action == "application.replica.unreachable")
            .expect("audited")
            .detail
            .to_string();
        assert!(
            detail.contains(db) && detail.contains("mock-member-03"),
            "{detail}"
        );
        assert!(
            recent_jobs(&pool, 50)
                .await
                .expect("jobs")
                .iter()
                .any(|j| j.kind == "network.sync" && j.status == "pending"),
            "a sync is queued"
        );
        assert_eq!(sync().await, Outcome::Succeeded);
        assert_eq!(backends().await, ["r2"], "out of the service address");

        // Still unreachable: it stays out.
        watch
            .pass_at(&pool, &provider, None, at(22))
            .await
            .expect("pass");
        assert_eq!(ours().await.expect("drains").len(), 1);
        assert_eq!(sync().await, Outcome::Succeeded);
        assert_eq!(backends().await, ["r2"]);

        // It answers again: put back, and the sync lets it rejoin once its check passes.
        set(format!("{db}@{a1}"), None);
        watch
            .pass_at(&pool, &provider, None, at(33))
            .await
            .expect("pass");
        assert!(ours().await.expect("drains").is_empty(), "put back");
        assert_eq!(audited("application.replica.reachable").await, 1);
        assert_eq!(sync().await, Outcome::Succeeded);
        assert_eq!(backends().await, ["r1", "r2"]);

        // r1's application stops answering inside it before OVN's check notices: not a broken
        // path, so it stays (the health check takes it from here).
        set(format!("{r1}@{a1}"), Some(ProbeBehaviour::Exit(1)));
        set(format!("{db}@{a1}"), Some(ProbeBehaviour::TimesOut));
        watch
            .pass_at(&pool, &provider, None, at(44))
            .await
            .expect("pass");
        assert!(
            ours().await.expect("drains").is_empty(),
            "an application failure"
        );
        // With no tool inside r1 to tell, it takes a second failed check to take it out.
        set(format!("{r1}@{a1}"), Some(ProbeBehaviour::Exit(127)));
        watch
            .pass_at(&pool, &provider, None, at(55))
            .await
            .expect("pass");
        assert!(
            ours().await.expect("drains").is_empty(),
            "once is not enough"
        );
        watch
            .pass_at(&pool, &provider, None, at(66))
            .await
            .expect("pass");
        assert_eq!(ours().await.expect("drains").len(), 1, "twice is");
        set(format!("{r1}@{a1}"), None);
        set(format!("{db}@{a1}"), None);
        watch
            .pass_at(&pool, &provider, None, at(77))
            .await
            .expect("pass");
        assert!(ours().await.expect("drains").is_empty());
        assert_eq!(sync().await, Outcome::Succeeded);
        assert_eq!(backends().await, ["r1", "r2"]);

        // Never the last replica that answers: r2 fails at its own member, r1 from the others.
        mock.net().failing.insert(r2.into());
        set(format!("{db}@{a1}"), Some(ProbeBehaviour::TimesOut));
        watch
            .pass_at(&pool, &provider, None, at(88))
            .await
            .expect("pass");
        assert!(
            ours().await.expect("drains").is_empty(),
            "the service keeps r1"
        );
        mock.net().failing.clear();

        // A database that reaches neither replica says nothing about either.
        set(format!("{db}@{a2}"), Some(ProbeBehaviour::TimesOut));
        watch
            .pass_at(&pool, &provider, None, at(99))
            .await
            .expect("pass");
        assert!(
            ours().await.expect("drains").is_empty(),
            "the check is in doubt"
        );
        set(format!("{db}@{a1}"), None);
        set(format!("{db}@{a2}"), None);

        // Five minutes after it joined, r2 is checked at the health cadence (30 s here).
        let n = checks_of(&a2);
        watch
            .pass_at(&pool, &provider, None, at(301))
            .await
            .expect("pass");
        assert_eq!(checks_of(&a2), n + 1);
        watch
            .pass_at(&pool, &provider, None, at(312))
            .await
            .expect("pass");
        assert_eq!(checks_of(&a2), n + 1, "not every 10 s any more");
        watch
            .pass_at(&pool, &provider, None, at(332))
            .await
            .expect("pass");
        assert_eq!(checks_of(&a2), n + 2);

        // A replica on a member Incus no longer reports online belongs to the member-failure
        // path: OVN's state for it is stale, nothing answers there and nothing runs inside it,
        // so the watch leaves it alone instead of draining it (lab, 2026-12-10).
        set_member(&mock, "mock-member-01", "Offline");
        set(format!("{db}@{a1}"), Some(ProbeBehaviour::TimesOut));
        set(format!("{r1}@{a1}"), Some(ProbeBehaviour::Exit(127)));
        let (n1, n2) = (checks_of(&a1), checks_of(&a2));
        for secs in [363, 394, 425] {
            watch
                .pass_at(&pool, &provider, None, at(secs))
                .await
                .expect("pass");
        }
        assert_eq!(
            checks_of(&a1),
            n1,
            "not checked while its member is offline"
        );
        assert!(ours().await.expect("drains").is_empty());
        assert_eq!(checks_of(&a2), n2 + 3, "r2 is still watched");
    }

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_running_replica_without_its_address_yet_is_waited_for_not_left_out(pool: Pool) {
        use apelora_domain::network::{Connection, SyncRequest, network_name};
        use apelora_persistence::Outcome;
        let mock = MockIncus::default();
        let provider = Provider::Mock(mock.clone());
        mock.net().ipv6 = true;
        deploy(&pool, &provider).await;
        // Replica 1 runs with its IPv6 address but no IPv4 lease yet, as a replica just moved to
        // another member on the test cluster: its address set looks complete.
        mock.net().no_ipv4_yet.insert("shop-web-01".into());
        let s = SyncRequest {
            project: PROJECT.into(),
            application: "shop".into(),
            uplink: "incusbr0".into(),
            modules: vec!["web-01".into(), "db-01".into()],
            connections: vec![Connection {
                from: "db-01".into(),
                to: "web-01".into(),
                transport: "tcp".into(),
                port: Some(80),
            }],
            replicas: [("web-01".to_owned(), 2)].into(),
            stateless: vec!["web-01".into()],
            service_range: Some("198.18.100.0/28".into()),
            published: Vec::new(),
            internet: Default::default(),
            resolvers: Vec::new(),
        };
        let backends = || async {
            let lbs = provider
                .load_balancers(PROJECT, &network_name("shop"))
                .await
                .expect("lbs");
            let mut names: Vec<String> = lbs[0].backends.iter().map(|b| b.name.clone()).collect();
            names.sort();
            names
        };
        match crate::network::sync(&pool, &provider, &s).await {
            Outcome::Retry(m) => assert!(m.contains("shop-web-01"), "{m}"),
            other => panic!("the sync must be retried, not succeed: {other:?}"),
        }
        assert_eq!(
            backends().await,
            ["r2"],
            "the other replica serves meanwhile"
        );
        mock.net().no_ipv4_yet.clear();
        assert_eq!(
            crate::network::sync(&pool, &provider, &s).await,
            Outcome::Succeeded
        );
        assert_eq!(backends().await, ["r1", "r2"]);
    }

    // On the lab (2026-12-27) every shutdown left a failed network sync behind, and one stopped
    // instance made it fail again every minute for as long as it was stopped.
    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_sync_does_not_wait_for_what_was_stopped_on_purpose(pool: Pool) {
        use apelora_domain::network::{Connection, SyncRequest, network_name};
        use apelora_persistence::Outcome;
        let mock = MockIncus::default();
        let provider = Provider::Mock(mock.clone());
        deploy(&pool, &provider).await;
        record_enforced(&pool).await;
        let s = SyncRequest {
            project: PROJECT.into(),
            application: "shop".into(),
            uplink: "incusbr0".into(),
            modules: vec!["web-01".into(), "db-01".into()],
            connections: vec![Connection {
                from: "db-01".into(),
                to: "web-01".into(),
                transport: "tcp".into(),
                port: Some(80),
            }],
            replicas: [("web-01".to_owned(), 2)].into(),
            stateless: vec!["web-01".into()],
            service_range: Some("198.18.100.0/28".into()),
            published: Vec::new(),
            internet: Default::default(),
            resolvers: Vec::new(),
        };
        let backends = || async {
            let lbs = provider
                .load_balancers(PROJECT, &network_name("shop"))
                .await
                .expect("lbs");
            let mut names: Vec<String> = lbs[0].backends.iter().map(|b| b.name.clone()).collect();
            names.sort();
            names
        };
        let synced = || async {
            apelora_persistence::list_deployments(&pool)
                .await
                .expect("deployments")[0]
                .network_synced_version
                .clone()
                .unwrap_or_default()
        };
        let sync = || crate::network::sync(&pool, &provider, &s);
        assert_eq!(sync().await, Outcome::Succeeded);
        assert_eq!(synced().await, apelora_domain::VERSION);

        // One that nobody stopped through Apelora is waited for, as before.
        provider
            .change_state(
                PROJECT,
                "shop-web-01",
                apelora_domain::InstanceAction::Stop,
                true,
            )
            .await
            .expect("stopped in Incus");
        match sync().await {
            Outcome::Retry(m) => assert!(m.contains("shop-web-01"), "{m}"),
            other => panic!("the sync must be retried: {other:?}"),
        }

        // Stopped through Apelora: left out, and noted.
        let job = |kind: &'static str, name: &'static str| {
            let pool = pool.clone();
            async move {
                enqueue_job(
                    &pool,
                    kind,
                    None,
                    &json!({ "project": PROJECT, "name": name }),
                    None,
                )
                .await
                .expect("enqueue");
            }
        };
        job("instance.stop", "shop-web-01").await;
        drain(&pool, &provider).await;
        assert_eq!(sync().await, Outcome::Succeeded);
        assert_eq!(backends().await, ["r2"]);
        assert!(crate::network::left_out(&synced().await), "noted");

        // All of it stopped: nothing to wait for, and the service address stays. So do the
        // addresses that its connections are allowed for: they come back with the start, and a
        // program that connects as it starts must not find its connection closed until then.
        let set = |module: &str| {
            let mut found = mock.net().address_sets[&format!("{PROJECT}/shop-{module}")].clone();
            found.sort();
            found
        };
        let (web, db) = (set("web-01"), set("db-01"));
        assert_eq!((web.len(), db.len()), (2, 1));
        job("instance.stop", "shop-web-01-r2").await;
        drain(&pool, &provider).await;
        // An address that a running instance has by now belongs to that one alone.
        mock.net()
            .address_sets
            .get_mut(&format!("{PROJECT}/shop-web-01"))
            .expect("set")
            .extend(db.clone());
        assert_eq!(sync().await, Outcome::Succeeded);
        assert_eq!((set("web-01"), set("db-01")), (web.clone(), db.clone()));
        job("instance.stop", "shop-db-01").await;
        drain(&pool, &provider).await;
        assert_eq!(sync().await, Outcome::Succeeded);
        assert_eq!((set("web-01"), set("db-01")), (web, db));

        // A worker that has just taken over knows nothing of the stop. It leaves the network
        // alone while instances are stopped, and syncs it once they all run.
        let syncs = || async {
            recent_jobs(&pool, 50)
                .await
                .expect("jobs")
                .into_iter()
                .filter(|j| j.kind == "network.sync")
                .count()
        };
        supervise_once(&pool, &provider).await.expect("pass");
        assert_eq!(syncs().await, 0, "stopped on purpose");
        // Being started: waited for again, and while its start is queued without using an
        // attempt.
        job("instance.start", "shop-web-01").await;
        assert!(matches!(sync().await, Outcome::Waiting(_)));
        job("instance.start", "shop-web-01-r2").await;
        job("instance.start", "shop-db-01").await;
        drain(&pool, &provider).await;
        supervise_once(&pool, &provider).await.expect("pass");
        assert_eq!(syncs().await, 1, "everything runs again");
        assert_eq!(sync().await, Outcome::Succeeded);
        assert_eq!(backends().await, ["r1", "r2"]);
        assert_eq!(synced().await, apelora_domain::VERSION);
    }

    // Since jobs run side by side (ADR 0026) a deployment's sync runs beside its creates, and
    // creates of one module run one at a time: on the lab (2026-12-12) the sync of six new
    // replicas used its five attempts (about 30 s of back-off) before the last ones were made.
    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_sync_waits_without_using_attempts_for_replicas_whose_create_is_queued(pool: Pool) {
        use apelora_domain::network::SyncRequest;
        use apelora_persistence::Outcome;
        let mock = MockIncus::default();
        let provider = Provider::Mock(mock.clone());
        deploy(&pool, &provider).await;
        let s = SyncRequest {
            project: PROJECT.into(),
            application: "shop".into(),
            uplink: "incusbr0".into(),
            modules: vec!["web-01".into(), "db-01".into()],
            connections: Vec::new(),
            replicas: [("web-01".to_owned(), 3)].into(),
            stateless: vec!["web-01".into()],
            service_range: Some("198.18.100.0/28".into()),
            published: Vec::new(),
            internet: Default::default(),
            resolvers: Vec::new(),
        };
        // Nothing will make the third replica: an ordinary retry, which uses an attempt.
        match crate::network::sync(&pool, &provider, &s).await {
            Outcome::Retry(m) => assert!(m.contains("shop-web-01-r3"), "{m}"),
            other => panic!("the sync must be retried: {other:?}"),
        }
        // Its create is queued: the sync waits for it and keeps its attempts.
        apelora_persistence::enqueue_job(
            &pool,
            "instance.create",
            None,
            &serde_json::json!({ "project": PROJECT, "name": "shop-web-01-r3" }),
            None,
        )
        .await
        .expect("enqueue");
        match crate::network::sync(&pool, &provider, &s).await {
            Outcome::Waiting(secs) => assert!(secs > 0),
            other => panic!("the sync must wait for the queued create: {other:?}"),
        }
    }

    // On the lab (2026-12-27) a server was switched off: until its modules had been started on
    // other servers, each application's sync used its five attempts and was recorded as failed.
    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_sync_leaves_a_service_on_a_failed_server_until_its_substitutes_are_made(pool: Pool) {
        use apelora_domain::network::network_name;
        use apelora_persistence::Outcome;
        let mock = MockIncus::default();
        let provider = Provider::Mock(mock.clone());
        deploy(&pool, &provider).await;
        record_enforced(&pool).await;
        let s = web_sync();
        let sync = || crate::network::sync(&pool, &provider, &s);
        let backends = || async {
            provider
                .load_balancers(PROJECT, &network_name("shop"))
                .await
                .expect("lbs")
                .iter()
                .flat_map(|lb| lb.backends.iter().map(|b| b.target_address.clone()))
                .collect::<Vec<_>>()
        };
        assert_eq!(sync().await, Outcome::Succeeded);
        let before = backends().await;
        assert_eq!(before.len(), 2);
        for m in mock.members.lock().expect("lock").iter_mut() {
            m.status = "Offline".into();
        }
        // Nothing is on its way: the service address stays as it is, and the sync is noted as
        // one that left something out, so the supervisor repeats it once everything runs.
        assert_eq!(sync().await, Outcome::Succeeded);
        assert_eq!(backends().await, before);
        let synced = apelora_persistence::list_deployments(&pool)
            .await
            .expect("deployments")[0]
            .network_synced_version
            .clone()
            .unwrap_or_default();
        assert!(crate::network::left_out(&synced), "noted: {synced}");
        // A substitute is being made: the sync waits for it, and keeps its attempts.
        enqueue_job(
            &pool,
            "instance.create",
            None,
            &json!({ "project": PROJECT, "name": "shop-web-01-r2-s1" }),
            None,
        )
        .await
        .expect("enqueue");
        match sync().await {
            Outcome::Waiting(secs) => assert!(secs > 0),
            other => panic!("the sync must wait for the substitute: {other:?}"),
        }
    }

    // The same night: a module with data, being started on another server or started again by
    // hand, was waited for with attempts that ran out after about 35 s.
    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_sync_keeps_its_attempts_while_an_instance_is_recovered_or_started(pool: Pool) {
        use apelora_persistence::Outcome;
        let mock = MockIncus::default();
        let provider = Provider::Mock(mock.clone());
        deploy(&pool, &provider).await;
        provider
            .change_state(
                PROJECT,
                "shop-db-01",
                apelora_domain::InstanceAction::Stop,
                true,
            )
            .await
            .expect("stopped in Incus");
        let s = web_sync();
        for kind in [
            "instance.recover",
            "instance.start",
            "instance.restart",
            "instance.move",
        ] {
            let sync = || crate::network::sync(&pool, &provider, &s);
            assert!(
                matches!(sync().await, Outcome::Retry(_)),
                "{kind}: nothing starts it, so an attempt is used"
            );
            let job = enqueue_job(
                &pool,
                kind,
                None,
                &json!({ "project": PROJECT, "name": "shop-db-01" }),
                None,
            )
            .await
            .expect("enqueue");
            assert!(
                matches!(sync().await, Outcome::Waiting(_)),
                "{kind}: waited for without using an attempt"
            );
            sqlx::query("DELETE FROM jobs WHERE id = $1")
                .bind(job.id())
                .execute(&pool)
                .await
                .expect("delete");
        }
    }

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_sync_puts_ipv6_backends_behind_an_ipv6_service_address(pool: Pool) {
        use apelora_domain::network::{Connection, SyncRequest, network_name};
        use apelora_persistence::Outcome;
        let mock = MockIncus::default();
        let provider = Provider::Mock(mock.clone());
        mock.net().ipv6 = true;
        deploy(&pool, &provider).await;
        let s = SyncRequest {
            project: PROJECT.into(),
            application: "shop".into(),
            uplink: "incusbr0".into(),
            modules: vec!["web-01".into(), "db-01".into()],
            connections: vec![Connection {
                from: "db-01".into(),
                to: "web-01".into(),
                transport: "tcp".into(),
                port: Some(80),
            }],
            replicas: [("web-01".to_owned(), 2)].into(),
            stateless: vec!["web-01".into()],
            service_range: Some("fd42::/124".into()),
            published: Vec::new(),
            internet: Default::default(),
            resolvers: Vec::new(),
        };
        assert_eq!(
            crate::network::sync(&pool, &provider, &s).await,
            Outcome::Succeeded
        );
        let lbs = provider
            .load_balancers(PROJECT, &network_name("shop"))
            .await
            .expect("lbs");
        assert_eq!(lbs.len(), 1);
        assert_eq!(lbs[0].listen_address, "fd42::1");
        assert_eq!(lbs[0].backends.len(), 2);
        assert!(
            lbs[0]
                .backends
                .iter()
                .all(|b| b.target_address.contains(':')),
            "IPv6 listen takes only IPv6 backends: {:?}",
            lbs[0].backends
        );
        // The check comes over IPv6 too, from the IPv6 subnet (2001:db8:a::1/64 on the mock).
        let replies: Vec<(String, String)> = mock.net().acls[&format!("{PROJECT}/shop-web-01")]
            .1
            .iter()
            .filter(|r| r.description == "health check reply")
            .map(|r| (r.destination.clone(), r.source_port.clone()))
            .collect();
        assert_eq!(
            replies,
            vec![(
                "2001:db8:a:0:ffff:ffff:ffff:fffe/128".to_owned(),
                "80".to_owned()
            )]
        );
        let records = mock
            .net()
            .dns
            .get(&format!("{PROJECT}/{}", network_name("shop")))
            .cloned()
            .unwrap_or_default();
        assert!(
            records.contains("web-01.shop.internal") && records.contains("fd42::1"),
            "service names are published on the network: {records:?}"
        );
    }

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_sync_publishes_service_names_on_the_application_network(pool: Pool) {
        use apelora_domain::network::{Connection, SyncRequest, network_name};
        use apelora_persistence::Outcome;
        let mock = MockIncus::default();
        let provider = Provider::Mock(mock.clone());
        deploy(&pool, &provider).await;
        let s = SyncRequest {
            project: PROJECT.into(),
            application: "shop".into(),
            uplink: "incusbr0".into(),
            modules: vec!["web-01".into(), "db-01".into()],
            connections: vec![Connection {
                from: "db-01".into(),
                to: "web-01".into(),
                transport: "tcp".into(),
                port: Some(80),
            }],
            replicas: [("web-01".to_owned(), 2)].into(),
            stateless: vec!["web-01".into()],
            service_range: Some("198.18.100.0/28".into()),
            published: Vec::new(),
            internet: Default::default(),
            resolvers: Vec::new(),
        };
        assert_eq!(
            crate::network::sync(&pool, &provider, &s).await,
            Outcome::Succeeded
        );
        let records = mock
            .net()
            .dns
            .get(&format!("{PROJECT}/{}", network_name("shop")))
            .cloned()
            .unwrap_or_default();
        assert_eq!(records, "web-01.shop.internal 198.18.100.1\n");
    }

    /// `shop`'s web service with a load balancer over both replicas (as `network.sync` makes it).
    async fn web_service(pool: &Pool, provider: &Provider) {
        use apelora_domain::network::{Backend, LoadBalancer, network_name};
        use apelora_domain::plan::replica_name;
        let app = apelora_persistence::ensure_application(pool, "shop")
            .await
            .expect("app");
        let address = apelora_persistence::service_address(
            pool,
            app.id,
            PROJECT,
            "web-01",
            &["198.18.100.1".to_owned()],
        )
        .await
        .expect("allocate")
        .expect("address");
        let backend = |r: u8, last: u8| Backend {
            name: format!("r{r}"),
            address: std::net::IpAddr::V4(std::net::Ipv4Addr::new(10, 0, 0, last)),
            description: format!("{} uuid-{r}", replica_name("shop", "web-01", r)),
        };
        let lb = LoadBalancer {
            listen_address: address.parse().expect("ipv4"),
            module: "web-01".into(),
            backends: vec![backend(1, 2), backend(2, 3)],
            ports: vec![("tcp".into(), 80)],
        };
        provider
            .ensure_load_balancer(PROJECT, &network_name("shop"), &lb, "shop")
            .await
            .expect("load balancer");
    }

    /// `shop` deployed with its web service, and a repair that remembers between checks.
    async fn repair_setup(
        pool: &Pool,
        mock: &MockIncus,
    ) -> (
        Provider,
        apelora_persistence::DeploymentRecord,
        crate::check_repair::CheckRepair,
    ) {
        let provider = Provider::Mock(mock.clone());
        deploy(pool, &provider).await;
        web_service(pool, &provider).await;
        let d = apelora_persistence::list_deployments(pool)
            .await
            .expect("deployments")
            .remove(0);
        let repair = crate::check_repair::CheckRepair::new(crate::check_repair::CHECK_GRACE);
        (provider, d, repair)
    }

    /// One repair check of `shop` at `at`, with no network sync around; the repairs so far.
    async fn repairs_at(
        pool: &Pool,
        mock: &MockIncus,
        provider: &Provider,
        d: &apelora_persistence::DeploymentRecord,
        repair: &mut crate::check_repair::CheckRepair,
        at: Instant,
    ) -> u32 {
        let observed = provider.instances().await.expect("instances");
        repair
            .check(
                pool,
                provider,
                d,
                &observed,
                &[],
                crate::check_repair::SyncState::default(),
                at,
            )
            .await
            .expect("check");
        mock.net().health_check_repairs
    }

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_backend_still_unknown_after_the_grace_gets_one_repair_per_grace(pool: Pool) {
        use crate::check_repair::CHECK_GRACE as GRACE;
        let mock = MockIncus::default();
        let (provider, d, mut repair) = repair_setup(&pool, &mock).await;
        let s = Duration::from_secs(1);
        let t0 = Instant::now();
        // OVN does not check r2 (as when Incus 7.0.1 lost the check on an update).
        mock.net().unchecked.insert("shop-web-01-r2".into());
        let mut at = async |t| repairs_at(&pool, &mock, &provider, &d, &mut repair, t).await;
        assert_eq!(at(t0).await, 0, "first seen unknown");
        assert_eq!(at(t0 + GRACE - s).await, 0, "still within the grace");
        assert_eq!(at(t0 + GRACE).await, 1, "unknown for the grace: repaired");
        assert_eq!(at(t0 + GRACE + s).await, 1, "exactly once");
        assert_eq!(at(t0 + GRACE * 2 - s).await, 1, "not again within a grace");
        assert_eq!(at(t0 + GRACE * 2).await, 2, "again after another grace");
        // OVN checks it again: nothing more to repair.
        mock.net().unchecked.clear();
        assert_eq!(at(t0 + GRACE * 3).await, 2);
        assert_eq!(at(t0 + GRACE * 6).await, 2);
    }

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_backend_that_comes_online_within_the_grace_is_not_repaired(pool: Pool) {
        use crate::check_repair::CHECK_GRACE as GRACE;
        let mock = MockIncus::default();
        let (provider, d, mut repair) = repair_setup(&pool, &mock).await;
        let t0 = Instant::now();
        // A backend that just joined: unknown until OVN's first check, about 5 s later.
        mock.net().unchecked.insert("shop-web-01".into());
        let mut at = async |t| repairs_at(&pool, &mock, &provider, &d, &mut repair, t).await;
        assert_eq!(at(t0).await, 0);
        mock.net().unchecked.clear();
        assert_eq!(at(t0 + Duration::from_secs(6)).await, 0, "online");
        assert_eq!(at(t0 + GRACE * 2).await, 0);
        assert_eq!(
            mock.net().load_balancer_writes,
            1,
            "only web_service wrote it"
        );
    }

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_backend_with_no_health_entry_is_repaired_once_it_runs(pool: Pool) {
        use crate::check_repair::CHECK_GRACE as GRACE;
        let mock = MockIncus::default();
        let (provider, d, mut repair) = repair_setup(&pool, &mock).await;
        let t0 = Instant::now();
        let r2 = "shop-web-01-r2";
        mock.net().no_health.insert(r2.into());
        provider
            .change_state(PROJECT, r2, apelora_domain::InstanceAction::Stop, true)
            .await
            .expect("stop");
        let mut at = async |t| repairs_at(&pool, &mock, &provider, &d, &mut repair, t).await;
        assert_eq!(
            at(t0).await,
            0,
            "a stopped replica is the supervisor's to start, not OVN's to check"
        );
        provider
            .change_state(PROJECT, r2, apelora_domain::InstanceAction::Start, false)
            .await
            .expect("start");
        assert_eq!(at(t0 + Duration::from_secs(1)).await, 1, "repaired at once");
        assert_eq!(at(t0 + GRACE).await, 1, "at most once per grace");
        assert_eq!(at(t0 + GRACE + Duration::from_secs(1)).await, 2);
    }

    /// The Incus 7.0.1 protection: an update that loses the health check leaves every backend
    /// `unknown`, and the supervisor re-applies it, though no sync runs again. Never while a sync
    /// is queued or running (the repair writes the whole load balancer back), and a sync follows
    /// the repair, in case one changed the load balancer at the same moment.
    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn the_supervisor_repairs_a_health_check_an_update_lost(pool: Pool) {
        let mock = MockIncus::default();
        mock.net().drops_check_on_change = true;
        let provider = Provider::Mock(mock.clone());
        deploy(&pool, &provider).await;
        web_service(&pool, &provider).await;
        // The same deployment, with its connections enforced: it has a network sync.
        let recorded = apelora_persistence::list_deployments(&pool)
            .await
            .expect("deployments")
            .remove(0);
        let s = web_sync();
        apelora_persistence::record_deployment(
            &pool,
            &apelora_persistence::NewDeployment {
                application_id: recorded.application_id,
                project: PROJECT,
                revision: 2,
                desired: &recorded.desired,
                connections: Some(&serde_json::to_value(&s.connections).expect("json")),
                uplink: Some("incusbr0"),
                service_range: s.service_range.as_deref(),
                published: None,
            },
        )
        .await
        .expect("record");
        apelora_persistence::record_network_synced(&pool, "shop", PROJECT, apelora_domain::VERSION)
            .await
            .expect("synced by this version");
        let syncs = || async {
            recent_jobs(&pool, 50)
                .await
                .expect("jobs")
                .iter()
                .filter(|j| j.kind == "network.sync" && j.status == "pending")
                .count()
        };
        let unknown = || async {
            provider
                .load_balancer_health(PROJECT, "shop", "198.18.100.1")
                .await
                .expect("state")
                .iter()
                .filter(|(_, status)| status == "unknown")
                .count()
        };
        assert_eq!(unknown().await, 2, "the update lost the check");
        let app = apelora_persistence::ensure_application(&pool, "shop")
            .await
            .expect("app");
        enqueue_job(&pool, "network.sync", Some(app.id), &json!({}), None)
            .await
            .expect("enqueue");
        // A zero grace: the first pass that may repair, does.
        let mut supervisor = Supervisor::new(Duration::ZERO).with_check_grace(Duration::ZERO);
        supervisor.pass(&pool, &provider).await.expect("pass");
        assert_eq!(mock.net().health_check_repairs, 0, "a sync is queued");
        sqlx::query("UPDATE jobs SET status = 'succeeded' WHERE kind = 'network.sync'")
            .execute(&pool)
            .await
            .expect("sync done");
        assert_eq!(syncs().await, 0);
        supervisor.pass(&pool, &provider).await.expect("pass");
        assert_eq!(mock.net().health_check_repairs, 1);
        assert_eq!(unknown().await, 0, "checked again");
        assert_eq!(syncs().await, 1, "a sync follows the repair");
        supervisor.pass(&pool, &provider).await.expect("pass");
        assert_eq!(mock.net().health_check_repairs, 1, "nothing left to repair");
        assert_eq!(syncs().await, 1, "and only one");
    }

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_replica_failing_its_check_is_restarted_once_per_cooldown_and_recorded(pool: Pool) {
        use apelora_domain::plan::replica_name;
        let mock = MockIncus::default();
        let provider = Provider::Mock(mock.clone());
        deploy(&pool, &provider).await;
        web_service(&pool, &provider).await;
        let (r1, r2) = (
            replica_name("shop", "web-01", 1),
            replica_name("shop", "web-01", 2),
        );
        let policy = HealthPolicy {
            restart_cooldown: 3600.0,
            ..HealthPolicy::immediate()
        };
        let mut supervisor = Supervisor::new(Duration::ZERO).with_health(policy);

        // Both pass: healthy, nothing queued.
        assert!(
            supervisor
                .pass(&pool, &provider)
                .await
                .expect("pass")
                .is_empty()
        );
        let health = |pool: Pool| async move {
            apelora_persistence::application_health(&pool, "shop")
                .await
                .expect("health")
                .into_iter()
                .map(|h| (h.instance, h.health))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            health(pool.clone()).await,
            [
                (r1.clone(), "healthy".to_owned()),
                (r2.clone(), "healthy".to_owned())
            ]
        );

        // r2 fails its port check: unhealthy, restarted once and audited.
        mock.net().failing.insert(r2.clone());
        assert_eq!(
            supervisor.pass(&pool, &provider).await.expect("pass"),
            std::slice::from_ref(&r2)
        );
        drain(&pool, &provider).await;
        assert_eq!(mock.net().restarts, std::slice::from_ref(&r2));
        assert_eq!(
            health(pool.clone()).await,
            [
                (r1.clone(), "healthy".to_owned()),
                (r2.clone(), "unhealthy".to_owned())
            ]
        );
        // Still failing: not restarted again within the cooldown.
        assert!(
            supervisor
                .pass(&pool, &provider)
                .await
                .expect("pass")
                .is_empty()
        );
        drain(&pool, &provider).await;
        assert_eq!(mock.net().restarts.len(), 1);
        let audit = recent_audit(&pool, 50).await.expect("audit");
        let restarts: Vec<&str> = audit
            .iter()
            .filter(|e| e.action == "application.replica.restart-unhealthy")
            .map(|e| e.target.as_str())
            .collect();
        assert_eq!(restarts, [format!("{PROJECT}/{r2}")]);

        // Passing again: healthy.
        mock.net().failing.clear();
        supervisor.pass(&pool, &provider).await.expect("pass");
        assert_eq!(
            health(pool.clone()).await,
            [(r1, "healthy".to_owned()), (r2, "healthy".to_owned())]
        );
    }

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn when_every_replica_fails_one_is_restarted_per_pass(pool: Pool) {
        use apelora_domain::plan::replica_name;
        let mock = MockIncus::default();
        let provider = Provider::Mock(mock.clone());
        deploy(&pool, &provider).await;
        web_service(&pool, &provider).await;
        for r in 1..=2 {
            mock.net().failing.insert(replica_name("shop", "web-01", r));
        }
        let mut supervisor = Supervisor::new(Duration::ZERO).with_health(HealthPolicy::immediate());
        assert_eq!(
            supervisor.pass(&pool, &provider).await.expect("pass").len(),
            1
        );
        drain(&pool, &provider).await;
        assert_eq!(
            supervisor.pass(&pool, &provider).await.expect("pass").len(),
            1
        );
        drain(&pool, &provider).await;
        let mut restarted = mock.net().restarts.clone();
        restarted.sort();
        assert_eq!(
            restarted,
            [
                replica_name("shop", "web-01", 1),
                replica_name("shop", "web-01", 2)
            ]
        );
    }

    /// Jobs and audit rows the supervisor wrote for the lost replica `shop-web-01-r2`.
    async fn actions(pool: &Pool) -> (usize, usize) {
        let jobs = recent_jobs(pool, 50)
            .await
            .expect("jobs")
            .into_iter()
            .filter(|j| j.kind == "instance.create" && j.payload["name"] == "shop-web-01-r2")
            .count();
        let audit = recent_audit(pool, 50)
            .await
            .expect("audit")
            .into_iter()
            .filter(|e| e.action == "application.replica.recreate")
            .count();
        (jobs, audit)
    }

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn two_supervisors_on_one_database_only_the_leader_acts(pool: Pool) {
        let provider = Provider::Mock(MockIncus::default());
        deploy(&pool, &provider).await;
        delete(&pool, &provider, "shop-web-01-r2").await;
        let before = actions(&pool).await;

        let (mut lease_a, mut lease_b) = (
            LeaderLease::new(LEADER_LEASE, "worker-a", LEADER_LEASE_SECS),
            LeaderLease::new(LEADER_LEASE, "worker-b", LEADER_LEASE_SECS),
        );
        let (mut a, mut b) = (
            Supervisor::new(Duration::ZERO).with_health(HealthPolicy::immediate()),
            Supervisor::new(Duration::ZERO).with_health(HealthPolicy::immediate()),
        );
        let (la, lb) = (lease_a.tick(&pool).await, lease_b.tick(&pool).await);
        assert!(la.is_some() && lb.is_none(), "one leader: {la:?} {lb:?}");
        // Both run their passes at the same time.
        let (ra, rb) = tokio::join!(
            a.pass_if_leader(&pool, &provider, la),
            b.pass_if_leader(&pool, &provider, lb)
        );
        assert_eq!(
            ra.expect("pass"),
            Some(vec!["shop-web-01-r2".to_owned()]),
            "the leader acts"
        );
        assert_eq!(rb.expect("pass"), None, "the other skips its pass");
        assert_eq!(
            actions(&pool).await,
            (before.0 + 1, before.1 + 1),
            "one job and one audit row"
        );
        // Renewing keeps the roles.
        assert!(lease_a.tick(&pool).await.is_some());
        assert!(lease_b.tick(&pool).await.is_none());
    }

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_leader_that_stops_renewing_is_replaced_and_its_late_writes_are_refused(pool: Pool) {
        let provider = Provider::Mock(MockIncus::default());
        deploy(&pool, &provider).await;
        // worker-a's 1 s lease runs out quickly; worker-b's 60 s lease cannot run out while the
        // steps below run, which took over 4 s on a busy machine (a 1 s or 3 s lease for worker-b
        // lapsed there, and worker-b lost the lead before its pass).
        let mut lease_a = LeaderLease::new(LEADER_LEASE, "worker-a", 1.0);
        let mut lease_b = LeaderLease::new(LEADER_LEASE, "worker-b", 60.0);
        // Timed from before worker-a takes the lease, so time spent in these first calls counts.
        let started = std::time::Instant::now();
        let stale = lease_a.tick(&pool).await.expect("worker-a leads");
        assert!(lease_b.tick(&pool).await.is_none());

        // worker-a stalls (stops renewing); worker-b takes over once the lease expired.
        let current = loop {
            if let Some(l) = lease_b.tick(&pool).await {
                break l;
            }
            assert!(
                started.elapsed() < Duration::from_secs(10),
                "never taken over"
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        };
        assert!(started.elapsed() >= Duration::from_millis(800));
        assert_eq!(current.generation, stale.generation + 1);

        // worker-a wakes up with its old lease and finds a lost replica: its writes are refused.
        delete(&pool, &provider, "shop-web-01-r2").await;
        let before = actions(&pool).await;
        let mut a = Supervisor::new(Duration::ZERO).with_health(HealthPolicy::immediate());
        assert!(matches!(
            a.pass_if_leader(&pool, &provider, Some(stale)).await,
            Err(StoreError::Conflict(_))
        ));
        assert_eq!(
            actions(&pool).await,
            before,
            "nothing written by the stale leader"
        );
        assert!(
            lease_a.tick(&pool).await.is_none(),
            "worker-a learns it lost the lease"
        );

        // The new leader renews before its pass, as a running worker does each tick, then acts.
        let current = lease_b.tick(&pool).await.expect("worker-b still leads");
        let mut b = Supervisor::new(Duration::ZERO).with_health(HealthPolicy::immediate());
        assert_eq!(
            b.pass_if_leader(&pool, &provider, Some(current))
                .await
                .expect("pass"),
            Some(vec!["shop-web-01-r2".to_owned()])
        );
        assert_eq!(actions(&pool).await, (before.0 + 1, before.1 + 1));
    }

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn two_running_supervisors_elect_one_leader_and_restore_a_replica_once(pool: Pool) {
        let provider = Provider::Mock(MockIncus::default());
        deploy(&pool, &provider).await;
        delete(&pool, &provider, "shop-web-01-r2").await;
        let before = actions(&pool).await;
        let run = |holder: &str| {
            tokio::spawn(supervise(
                pool.clone(),
                provider.clone(),
                Duration::from_millis(50),
                Duration::ZERO,
                HealthPolicy::immediate(),
                holder.to_owned(),
                crate::recovery::Recovery::default(),
            ))
        };
        let (a, b) = (run("worker-a"), run("worker-b"));
        let started = std::time::Instant::now();
        while actions(&pool).await == before {
            assert!(started.elapsed() < Duration::from_secs(5), "nobody acted");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        // Several more passes of both.
        tokio::time::sleep(Duration::from_millis(500)).await;
        a.abort();
        b.abort();
        assert_eq!(actions(&pool).await, (before.0 + 1, before.1 + 1));
        let (holder, generation, valid) = apelora_persistence::leader_of(&pool, LEADER_LEASE)
            .await
            .expect("read")
            .expect("a leader");
        assert!(
            ["worker-a", "worker-b"].contains(&holder.as_str()) && generation == 1 && valid,
            "{holder} {generation} {valid}"
        );
    }
}
