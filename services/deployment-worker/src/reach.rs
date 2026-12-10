// SPDX-License-Identifier: AGPL-3.0-only
//! The reachability watch (issue #51, ADR 0021): after a replica joins a service address, an
//! instance on each other member that connects to it keeps opening connections to it, every
//! [`WATCH_EVERY`] for [`WATCH_CLOSELY_FOR`] after it joined, then at the health cadence.
//!
//! OVN's health check runs on the replica's own member, so a replica that member reaches while
//! the others cannot keeps getting its share of requests, and they fail. When a check from
//! another member gets no answer while OVN's check passes, the replica answers inside itself
//! (or, where it has no tool to tell, the next check fails too) and the same checker still
//! reaches another replica of the service, the path to this replica is broken: the watch takes
//! it out of the service address (a drain recorded by [`REACH_DRAIN_BY`], audited
//! `application.replica.unreachable`) and queues a network sync. It never takes out the last
//! replica that answers, and it leaves replicas on members Incus does not report online to the
//! member-failure path (OVN's state for them is stale). It checks a replica it took out every [`WATCH_EVERY`]: once the other
//! members reach it again, or it does not answer inside itself either (then it is the health
//! check's business), it ends the drain (audited `application.replica.reachable`), and the
//! sync lets it join again after the check before joining. Counted in
//! `apelora_supervisor_actions_total{action="reach_watch"}`.
//!
//! It runs on the worker that holds the supervisor's leader lease; what it remembers (when each
//! replica joined, when it was last checked) is in memory and starts over with a new leader.

use std::collections::{HashMap, HashSet};
use std::net::IpAddr;
use std::time::{Duration, Instant};

use apelora_domain::Instance;
use apelora_domain::network::network_name;
use apelora_incus_adapter::{AdapterError, Provider};
use apelora_persistence::drains::{Drain, active_drains, active_drains_by, drain, undrain};
use apelora_persistence::{DeploymentRecord, Leadership, Pool, StoreError, begin_fenced};
use serde_json::json;

use crate::network::{Inventory, Reach, Reached, Unreached, reach_from};

/// How often the watch runs, and how often a replica that joined recently, or that the watch
/// took out, is checked.
pub const WATCH_EVERY: Duration = Duration::from_secs(10);
/// How long after joining a replica is checked every [`WATCH_EVERY`]; after that, at the
/// health cadence (`APELORA_SUPERVISE_SECS`).
pub const WATCH_CLOSELY_FOR: Duration = Duration::from_secs(5 * 60);
/// Who asked for the drains the watch records (`instance_drains.requested_by`).
pub const REACH_DRAIN_BY: &str = "supervisor:unreachable";

/// What the watch remembers between passes.
#[derive(Debug)]
pub struct ReachWatch {
    /// The health cadence: how often a replica that joined long ago is checked.
    cadence: Duration,
    /// When each replica (`project/instance@member`) was first seen in its service address.
    joined: HashMap<String, Instant>,
    /// When each replica was last checked.
    checked: HashMap<String, Instant>,
    /// Replicas another member did not reach on the last check, where the replica itself could
    /// not tell whether it answers: taken out if the next check fails too.
    suspect: HashMap<String, Instant>,
}

/// One replica in a service address, as the watch checks it.
struct Serving {
    backend: String,
    instance: String,
    member: String,
    address: IpAddr,
}

impl ReachWatch {
    pub fn new(cadence: Duration) -> Self {
        ReachWatch {
            cadence,
            joined: HashMap::new(),
            checked: HashMap::new(),
            suspect: HashMap::new(),
        }
    }

    /// Forgets everything (a new leader starts from fresh observations).
    pub fn forget(&mut self) {
        self.joined.clear();
        self.checked.clear();
        self.suspect.clear();
    }

    /// One pass now, its writes fenced by `lease`.
    pub async fn pass(
        &mut self,
        pool: &Pool,
        provider: &Provider,
        lease: Option<&Leadership>,
    ) -> Result<(), StoreError> {
        self.pass_at(pool, provider, lease, Instant::now()).await
    }

    /// Whether `key` is due for a check at `now`, given when it joined; marks it checked if so.
    fn due(&mut self, key: &str, joined: Option<Instant>, now: Instant) -> bool {
        let every = match joined {
            Some(at) if now.saturating_duration_since(at) >= WATCH_CLOSELY_FOR => self.cadence,
            _ => WATCH_EVERY,
        };
        if self
            .checked
            .get(key)
            .is_some_and(|t| now.saturating_duration_since(*t) < every)
        {
            return false;
        }
        self.checked.insert(key.to_owned(), now);
        true
    }

    pub(crate) async fn pass_at(
        &mut self,
        pool: &Pool,
        provider: &Provider,
        lease: Option<&Leadership>,
        now: Instant,
    ) -> Result<(), StoreError> {
        let deployments = apelora_persistence::list_deployments(pool).await?;
        if deployments.is_empty() {
            self.forget();
            return Ok(());
        }
        // Without the instances or the members nothing can be judged: try again next time.
        let Ok(observed) = provider.instances().await else {
            tracing::debug!("reach: cannot read the instances; skipping this pass");
            return Ok(());
        };
        let Ok(members) = provider.cluster_members().await else {
            tracing::debug!("reach: cannot read the cluster members; skipping this pass");
            return Ok(());
        };
        let unavailable: Vec<String> = members
            .into_iter()
            .filter(|m| m.status != "Online")
            .map(|m| m.name)
            .collect();
        let ours = active_drains_by(pool, REACH_DRAIN_BY).await?;
        let inv = Inventory::from_parts(
            observed.clone(),
            unavailable.clone(),
            active_drains(pool).await?,
        );
        let mut seen = HashSet::new();
        for d in &deployments {
            let Some(s) = crate::supervisor::sync_request_for(d) else {
                continue;
            };
            if s.service_range.is_none() {
                continue;
            }
            let (p, app) = (d.project.as_str(), d.application.as_str());
            let network = network_name(app);
            let lbs = match provider.load_balancers(p, &network).await {
                Ok(l) => l,
                Err(AdapterError::NotFound(_)) => continue,
                Err(e) => {
                    tracing::debug!(application = app, error = %e, "reach: cannot read the load balancers");
                    continue;
                }
            };
            for (module, address) in
                apelora_persistence::service_addresses(pool, d.application_id, p).await?
            {
                let Ok(listen) = address.parse::<IpAddr>() else {
                    continue;
                };
                let Some(lb) = lbs
                    .iter()
                    .find(|lb| lb.listen_address.parse::<IpAddr>().ok() == Some(listen))
                else {
                    continue;
                };
                // OVN's check, from each replica's own member.
                let health = provider
                    .load_balancer_health(p, &network, &address)
                    .await
                    .unwrap_or_default();
                let online =
                    |backend: &str| health.iter().any(|(n, st)| n == backend && st == "online");
                let serving: Vec<Serving> = lb
                    .backends
                    .iter()
                    .filter_map(|b| {
                        let instance = crate::health::backend_instance(app, &module, &b.name)?;
                        Some(Serving {
                            member: inv.location(p, &instance)?,
                            address: b.target_address.parse().ok()?,
                            backend: b.name.clone(),
                            instance,
                        })
                    })
                    .collect();
                // Taken out already, waiting for the sync: checked below with the others it took out.
                let taken = |r: &Serving| {
                    ours.iter().any(|o| {
                        o.project == p && o.instance == r.instance && o.from_member == r.member
                    })
                };
                let up = |r: &Serving| !unavailable.contains(&r.member);
                let mut answering = serving
                    .iter()
                    .filter(|r| online(&r.backend) && !taken(r) && up(r))
                    .count();
                // A replica on a member Incus does not report online belongs to the
                // member-failure path: OVN's state for it is stale and nothing runs inside it.
                for r in serving.iter().filter(|r| !taken(r) && up(r)) {
                    let key = format!("{p}/{}@{}", r.instance, r.member);
                    seen.insert(key.clone());
                    let joined = *self.joined.entry(key.clone()).or_insert(now);
                    if !self.due(&key, Some(joined), now) || !online(&r.backend) {
                        // Not due, or its own member does not reach it either (the health
                        // check's business).
                        continue;
                    }
                    let probers = inv.probers(&s, &module, &r.member);
                    if probers.is_empty() {
                        crate::supervisor::count_action("reach_watch", "unchecked");
                        continue;
                    }
                    let reached = reach_from(provider, p, &r.instance, probers, r.address).await;
                    let Some(first) = reached.failed.first().cloned() else {
                        self.suspect.remove(&key);
                        let outcome = if reached.answered > 0 {
                            "passed"
                        } else {
                            "unchecked"
                        };
                        crate::supervisor::count_action("reach_watch", outcome);
                        continue;
                    };
                    // The same checker must still reach another replica of the service: if it
                    // reaches none, the trouble is its own.
                    let other = serving.iter().find(|o| {
                        o.instance != r.instance && online(&o.backend) && !taken(o) && up(o)
                    });
                    let control = match other {
                        Some(o) => {
                            reach_from(
                                provider,
                                p,
                                &o.instance,
                                vec![(
                                    first.prober.clone(),
                                    first.prober_member.clone(),
                                    first.port,
                                )],
                                o.address,
                            )
                            .await
                            .answered
                                > 0
                        }
                        None => false,
                    };
                    if !control || answering <= 1 {
                        tracing::info!(instance = %format!("{p}/{}", r.instance), member = %r.member, prober = %first.prober, prober_member = %first.prober_member, error = %first.why, "reach: another member gets no answer from the replica, but its checker reaches no other replica or none other answers; it stays in its service address");
                        crate::supervisor::count_action("reach_watch", "inconclusive");
                        continue;
                    }
                    // Inside the replica itself: an application that stopped answering is not a
                    // broken path, even while OVN's check has not noticed yet (it needs about
                    // 10 s). Without a tool there to tell, the same failure must be seen twice.
                    let inside = crate::network::reach_of(
                        provider
                            .run_probe(
                                p,
                                &r.instance,
                                &crate::network::reach_command(r.address, first.port),
                                crate::network::probe_uid(),
                                crate::network::REJOIN_PROBE_SECS,
                            )
                            .await,
                    );
                    match inside {
                        Reach::NoAnswer(why) => {
                            tracing::info!(instance = %format!("{p}/{}", r.instance), member = %r.member, error = %why, "reach: the replica does not answer inside itself either; that is the health check's to find, so it stays in its service address");
                            self.suspect.remove(&key);
                            crate::supervisor::count_action("reach_watch", "inconclusive");
                            continue;
                        }
                        Reach::Unknown(_) if self.suspect.insert(key.clone(), now).is_none() => {
                            tracing::info!(instance = %format!("{p}/{}", r.instance), member = %r.member, prober = %first.prober, error = %first.why, "reach: another member gets no answer from the replica; checked again before it is taken out");
                            crate::supervisor::count_action("reach_watch", "inconclusive");
                            continue;
                        }
                        Reach::Unknown(_) | Reach::Answered => {}
                    }
                    self.suspect.remove(&key);
                    take_out(pool, lease, d, &module, r, &first).await?;
                    answering -= 1;
                }
                // Replicas the watch took out: put back once they answer.
                for dr in ours.iter().filter(|dr| dr.project == p) {
                    let Some(i) = owned(&observed, dr, app, &module) else {
                        continue;
                    };
                    let key = format!("{p}/{}@{}", dr.instance, dr.from_member);
                    seen.insert(key.clone());
                    if i.location != dr.from_member {
                        // It moved: the drain no longer applies, and the sync checks it afresh.
                        undrain(pool, std::slice::from_ref(dr)).await?;
                        continue;
                    }
                    if i.status != "Running"
                        || unavailable.contains(&i.location)
                        || !self.due(&key, None, now)
                    {
                        continue;
                    }
                    let Some(address) = crate::network::backend_for_listen(
                        listen,
                        provider
                            .instance_addresses(p, &dr.instance)
                            .await
                            .unwrap_or_default(),
                    ) else {
                        continue;
                    };
                    let probers = inv.probers(&s, &module, &dr.from_member);
                    let Some(port) = probers.first().map(|(_, _, port)| *port) else {
                        put_back(
                            pool,
                            lease,
                            d,
                            &module,
                            dr,
                            "no instance on another member connects to it any more",
                        )
                        .await?;
                        continue;
                    };
                    // Inside the replica itself: an application that does not answer there is
                    // the health check's to find, back in the service address.
                    let inside = crate::network::reach_of(
                        provider
                            .run_probe(
                                p,
                                &dr.instance,
                                &crate::network::reach_command(address, port),
                                crate::network::probe_uid(),
                                crate::network::REJOIN_PROBE_SECS,
                            )
                            .await,
                    );
                    if let Reach::NoAnswer(why) = inside {
                        put_back(pool, lease, d, &module, dr, &format!("it does not answer inside itself either ({why}); the health check takes over")).await?;
                        continue;
                    }
                    let Reached { answered, failed } =
                        reach_from(provider, p, &dr.instance, probers, address).await;
                    match failed.first() {
                        None => {
                            let why = if answered > 0 {
                                "other members reach it again"
                            } else {
                                "no check from another member could be made"
                            };
                            put_back(pool, lease, d, &module, dr, why).await?;
                        }
                        Some(f) => {
                            // Still unreachable: renew the drain, so it does not lapse.
                            drain(pool, std::slice::from_ref(dr), REACH_DRAIN_BY).await?;
                            tracing::debug!(instance = %format!("{p}/{}", dr.instance), prober = %f.prober, error = %f.why, "reach: still unreachable from another member; it stays out of its service address");
                            crate::supervisor::count_action("reach_watch", "kept_out");
                        }
                    }
                }
            }
        }
        self.joined.retain(|k, _| seen.contains(k));
        self.checked.retain(|k, _| seen.contains(k));
        self.suspect.retain(|k, _| seen.contains(k));
        Ok(())
    }
}

/// The instance a drain names, if it is a replica of `module` of `app`.
fn owned<'a>(
    observed: &'a [Instance],
    dr: &Drain,
    app: &str,
    module: &str,
) -> Option<&'a Instance> {
    observed.iter().find(|i| {
        i.project == dr.project
            && i.name == dr.instance
            && i.owner
                .as_ref()
                .is_some_and(|o| o.application == app && o.module == module)
    })
}

/// Takes `r` out of its service address: a drain, an audit row and a network sync.
async fn take_out(
    pool: &Pool,
    lease: Option<&Leadership>,
    d: &DeploymentRecord,
    module: &str,
    r: &Serving,
    first: &Unreached,
) -> Result<(), StoreError> {
    let p = d.project.as_str();
    let reason = format!(
        "{} on {} does not answer {} on {} at port {} ({}), while its own member reaches it and {} reaches another replica",
        r.instance,
        r.member,
        first.prober,
        first.prober_member,
        first.port,
        first.why,
        first.prober
    );
    let dr = Drain {
        project: p.to_owned(),
        instance: r.instance.clone(),
        from_member: r.member.clone(),
    };
    drain(pool, std::slice::from_ref(&dr), REACH_DRAIN_BY).await?;
    let detail = json!({
        "application": d.application,
        "module": module,
        "member": r.member,
        "prober": first.prober,
        "proberMember": first.prober_member,
        "port": first.port,
        "reason": reason,
    });
    record(
        pool,
        lease,
        d,
        "application.replica.unreachable",
        &dr,
        &detail,
    )
    .await?;
    tracing::warn!(application = %d.application, instance = %format!("{p}/{}", r.instance), member = %r.member, prober = %first.prober, prober_member = %first.prober_member, port = first.port, error = %first.why, "reach: another member cannot reach the replica while its own member can; it leaves its service address until it answers again");
    crate::supervisor::count_action("reach_watch", "taken_out");
    Ok(())
}

/// Ends the watch's drain of `dr`: an audit row and a network sync.
async fn put_back(
    pool: &Pool,
    lease: Option<&Leadership>,
    d: &DeploymentRecord,
    module: &str,
    dr: &Drain,
    why: &str,
) -> Result<(), StoreError> {
    undrain(pool, std::slice::from_ref(dr)).await?;
    let detail = json!({
        "application": d.application,
        "module": module,
        "member": dr.from_member,
        "reason": why,
    });
    record(pool, lease, d, "application.replica.reachable", dr, &detail).await?;
    tracing::info!(application = %d.application, instance = %format!("{}/{}", dr.project, dr.instance), member = %dr.from_member, reason = why, "reach: the replica goes back to its service address (after the check before joining)");
    crate::supervisor::count_action("reach_watch", "put_back");
    Ok(())
}

/// The audit row and, unless one is already waiting, a network sync of the application, in one
/// transaction under the leader lease.
async fn record(
    pool: &Pool,
    lease: Option<&Leadership>,
    d: &DeploymentRecord,
    action: &str,
    dr: &Drain,
    detail: &serde_json::Value,
) -> Result<(), StoreError> {
    let mut tx = begin_fenced(pool, lease).await?;
    apelora_persistence::audit(
        &mut *tx,
        "supervisor",
        action,
        &format!("{}/{}", dr.project, dr.instance),
        detail,
    )
    .await?;
    tx.commit().await?;
    if let Some(sync) = crate::supervisor::sync_request_for(d)
        && !apelora_persistence::application_job_in_flight(pool, "network.sync", d.application_id)
            .await?
    {
        let payload =
            serde_json::to_value(sync).map_err(|e| StoreError::Conflict(e.to_string()))?;
        let mut tx = begin_fenced(pool, lease).await?;
        apelora_persistence::enqueue_job_in(
            &mut tx,
            "network.sync",
            Some(d.application_id),
            &payload,
            None,
            None,
        )
        .await?;
        tx.commit().await?;
    }
    Ok(())
}
