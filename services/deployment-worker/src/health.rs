// SPDX-License-Identifier: AGPL-3.0-only
//! Health supervision (Phase 08): decides each checked instance's health with hysteresis
//! (`apelora_domain::health`) and restarts a stateless replica that has stayed unhealthy.
//!
//! The check is the OVN load balancer's port probe of each service backend, read through the
//! load balancer's state, and, for a module whose class declares one, a readiness command run
//! inside each instance (`apelora_domain::readiness`): an open port with a hung application
//! fails it. Instances with neither a service address nor a readiness command are not checked. Only running
//! instances on online members are observed: a stopped or stranded instance is the replica
//! supervisor's business. At most one replica of a module is restarted per pass, so a
//! service whose replicas all fail is not taken down at once; a restart is audited, and the
//! same instance is not restarted again within the cooldown. The decided health is recorded
//! for the status API: the worker is the only place it is decided.

use std::collections::{BTreeMap, HashMap};
use std::time::Instant;

use apelora_domain::Instance;
use apelora_domain::health::{HealthPolicy, HealthState, Probe, Tracker, probe_of};
use apelora_domain::network::network_name;
use apelora_domain::plan::{Availability, DesiredModule, replica_name};
use apelora_domain::readiness::{Readiness, combine, detail as probe_detail, probe_of_run};
use apelora_incus_adapter::Provider;
use apelora_persistence::{
    DeploymentRecord, Leadership, NewHealth, Pool, StoreError, begin_fenced,
};
use serde_json::json;
use time::OffsetDateTime;

/// `nobody`: a readiness command has no business being root.
pub const DEFAULT_PROBE_UID: u32 = 65534;
/// How many readiness commands run at once in one pass.
const PROBES_AT_ONCE: usize = 8;

/// Hysteresis state of every checked instance, across supervision passes.
#[derive(Debug)]
pub struct HealthWatch {
    policy: HealthPolicy,
    /// The numeric user readiness commands run as inside instances (never root by default).
    probe_uid: u32,
    epoch: Instant,
    trackers: HashMap<(String, String), Tracker>,
}

impl HealthWatch {
    pub fn new(policy: HealthPolicy) -> Self {
        HealthWatch {
            policy,
            probe_uid: DEFAULT_PROBE_UID,
            epoch: Instant::now(),
            trackers: HashMap::new(),
        }
    }

    /// The user readiness commands run as (`APELORA_PROBE_UID`).
    pub fn set_probe_uid(&mut self, uid: u32) {
        self.probe_uid = uid;
    }

    /// Forgets every tracker (a new leader starts from fresh observations).
    pub fn forget(&mut self) {
        self.trackers.clear();
    }

    fn now(&self) -> f64 {
        self.epoch.elapsed().as_secs_f64()
    }

    /// Wall-clock time of a tracker timestamp.
    fn wall(&self, t: f64) -> OffsetDateTime {
        OffsetDateTime::now_utc() - time::Duration::seconds_f64((self.now() - t).max(0.0))
    }

    /// Observes one application; returns the instances it queued a restart for. Its writes are
    /// fenced by `lease`, the supervisor's leader lease (`None` for one-shot passes).
    #[allow(clippy::too_many_arguments)]
    pub async fn check(
        &mut self,
        pool: &Pool,
        provider: &Provider,
        d: &DeploymentRecord,
        desired: &[DesiredModule],
        observed: &[Instance],
        unavailable: &[String],
        lease: Option<&Leadership>,
    ) -> Result<Vec<String>, StoreError> {
        let project = d.project.as_str();
        let app = d.application.as_str();
        let network = network_name(app);
        // Probe per instance, from each service's load balancer.
        let mut probes: BTreeMap<String, (String, Probe)> = BTreeMap::new();
        for (module, address) in
            apelora_persistence::service_addresses(pool, d.application_id, project).await?
        {
            let backends = match provider
                .load_balancer_health(project, &network, &address)
                .await
            {
                Ok(b) => b,
                // The address is allocated before its load balancer exists: no check yet.
                Err(apelora_incus_adapter::AdapterError::NotFound(_)) => {
                    tracing::debug!(application = app, %module, "health: no load balancer yet");
                    continue;
                }
                Err(e) => {
                    tracing::warn!(application = app, %module, error = %e, "health: cannot read the load balancer's state");
                    continue;
                }
            };
            for (backend, status) in backends {
                if let Some(instance) = backend_instance(app, &module, &backend) {
                    probes.insert(instance, (module.clone(), probe_of(&status)));
                }
            }
        }
        let now = self.now();
        // Readiness commands first (they take time and run side by side), then the observations.
        let running: Vec<&Instance> = observed
            .iter()
            .filter(|i| {
                i.project == project
                    && i.status == "Running"
                    && !i.unreachable
                    && !unavailable.contains(&i.location)
                    && i.owner.as_ref().is_some_and(|o| o.application == app)
            })
            .collect();
        let jobs: Vec<(String, Readiness)> = running
            .iter()
            .filter_map(|i| {
                let module = &i.owner.as_ref()?.module;
                let r = desired
                    .iter()
                    .find(|d| &d.module == module)?
                    .readiness
                    .clone()?;
                Some((i.name.clone(), r))
            })
            .collect();
        let commands = run_readiness(provider, project, jobs, self.probe_uid).await;
        // Observe every checked instance first, then pick restarts.
        let policy = self.policy;
        let mut seen: Vec<(String, String, Probe, &'static str)> = Vec::new();
        for i in running {
            let application = commands.get(&i.name).copied();
            let lb = probes.get(&i.name);
            let module = match (lb, i.owner.as_ref()) {
                (Some((module, _)), _) => module.clone(),
                (None, Some(o)) if application.is_some() => o.module.clone(),
                _ => continue,
            };
            let port = lb.map_or(Probe::Unknown, |(_, p)| *p);
            let probe = combine(port, application);
            let tracker = self
                .trackers
                .entry((project.to_owned(), i.name.clone()))
                .or_insert_with(|| Tracker::new(now));
            match tracker.observe(probe, now, &policy) {
                Some(HealthState::Unhealthy) => {
                    tracing::warn!(application = app, instance = %i.name, check = probe_detail(port, application), "health: replica is failing its check")
                }
                Some(h) => {
                    tracing::info!(application = app, instance = %i.name, health = h.as_str(), check = probe_detail(port, application), "health: replica is passing its check")
                }
                None => {}
            }
            seen.push((
                i.name.clone(),
                module,
                probe,
                probe_detail(port, application),
            ));
        }
        // Per stateless module, at most one restart per pass: the replica restarted least
        // recently (never first), so failing replicas take turns.
        let mut restarted_now: Vec<String> = Vec::new();
        let stateless: Vec<&str> = desired
            .iter()
            .filter(|a| a.availability == Availability::Stateless)
            .map(|a| a.module.as_str())
            .collect();
        for module in stateless {
            let mut due: Vec<(&String, Option<f64>)> = seen
                .iter()
                .filter(|(_, a, _, _)| a == module)
                .filter_map(|(name, _, _, _)| {
                    let t = self.trackers.get(&(project.to_owned(), name.clone()))?;
                    t.should_restart(now, &policy)
                        .then(|| (name, t.last_restart()))
                })
                .collect();
            due.sort_by(|x, y| x.1.unwrap_or(f64::MIN).total_cmp(&y.1.unwrap_or(f64::MIN)));
            for (name, _) in due {
                if restart_pending(pool, project, name).await? {
                    continue;
                }
                let Some(tracker) = self.trackers.get_mut(&(project.to_owned(), name.clone()))
                else {
                    continue;
                };
                let unhealthy_secs = (now - tracker.since).round();
                // The restart and its audit row in one transaction, under the leader lease.
                let mut tx = begin_fenced(pool, lease).await?;
                let job = crate::supervisor::enqueue_at(
                    &mut tx,
                    apelora_persistence::Priority::Recovery,
                    (
                        "instance.restart",
                        Some(d.application_id),
                        &json!({ "project": project, "name": name }),
                    ),
                )
                .await?
                .id();
                apelora_persistence::audit(
                    &mut *tx,
                    "supervisor",
                    "application.replica.restart-unhealthy",
                    &format!("{project}/{name}"),
                    &json!({ "application": app, "module": module, "unhealthySeconds": unhealthy_secs, "jobId": job }),
                )
                .await?;
                tx.commit().await?;
                tracing::warn!(application = app, instance = %name, unhealthy_secs, "health: restarting a replica that keeps failing its port check");
                crate::supervisor::count_action("health_restart", "queued");
                tracker.restarted(now);
                restarted_now.push(name.clone());
                break;
            }
        }
        // The decided health of this application, written under the leader lease.
        let mut tx = begin_fenced(pool, lease).await?;
        let mut checked = Vec::new();
        for (name, module, _probe, detail) in &seen {
            let Some(tracker) = self.trackers.get(&(project.to_owned(), name.clone())) else {
                continue;
            };
            apelora_persistence::record_health(
                &mut *tx,
                &NewHealth {
                    application_id: d.application_id,
                    project,
                    instance: name,
                    module,
                    health: tracker.health.as_str(),
                    since: self.wall(tracker.since),
                    detail,
                    restarted_at: restarted_now.contains(name).then(OffsetDateTime::now_utc),
                },
            )
            .await?;
            checked.push(name.clone());
        }
        // Instances no longer checked (stopped, removed, on an unavailable member) start over.
        self.trackers.retain(|(p, name), _| {
            p != project || checked.contains(name) || !owned_by(observed, project, name, app)
        });
        apelora_persistence::forget_health(&mut *tx, d.application_id, project, &checked).await?;
        tx.commit().await?;
        Ok(restarted_now)
    }
}

/// Runs each instance's readiness command (at most [`PROBES_AT_ONCE`] at a time) and returns the
/// verdict per instance. A command that could not be run at all (Incus refused it) says nothing
/// and is logged: a misdeclared command must not restart healthy replicas.
async fn run_readiness(
    provider: &Provider,
    project: &str,
    jobs: Vec<(String, Readiness)>,
    uid: u32,
) -> HashMap<String, Probe> {
    let mut out = HashMap::new();
    for batch in jobs.chunks(PROBES_AT_ONCE) {
        let mut set = tokio::task::JoinSet::new();
        for (name, r) in batch.iter().cloned() {
            let (provider, project) = (provider.clone(), project.to_owned());
            set.spawn(async move {
                let run = provider
                    .run_probe(&project, &name, &r.command, uid, r.timeout_secs)
                    .await;
                (name, run)
            });
        }
        while let Some(done) = set.join_next().await {
            let Ok((name, run)) = done else { continue };
            let probe = match run {
                Ok(run) => {
                    if let Some(why) = &run.error {
                        tracing::warn!(instance = %name, error = %why, "health: the readiness command could not be run");
                    }
                    probe_of_run(run.exit, run.timed_out)
                }
                Err(e) => {
                    tracing::warn!(instance = %name, error = %e, "health: the readiness command could not be started");
                    Probe::Unknown
                }
            };
            out.insert(name, probe);
        }
    }
    out
}

/// Whether an instance of `project` belongs to `app` (trackers of other applications stay).
fn owned_by(observed: &[Instance], project: &str, name: &str, app: &str) -> bool {
    observed
        .iter()
        .find(|i| i.project == project && i.name == name)
        .is_none_or(|i| i.owner.as_ref().is_some_and(|o| o.application == app))
}

async fn restart_pending(pool: &Pool, project: &str, name: &str) -> Result<bool, StoreError> {
    for kind in [
        "instance.restart",
        "instance.start",
        "instance.create",
        "instance.delete",
    ] {
        if apelora_persistence::job_in_flight(pool, kind, project, name).await? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The instance behind a load balancer backend: `r2` → `<app>-<module>-r2` (replica 1 has
/// no suffix), `r2-s1` → its substitute.
pub fn backend_instance(app: &str, module: &str, backend: &str) -> Option<String> {
    let rest = backend.strip_prefix('r')?;
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    let replica: u8 = digits.parse().ok()?;
    let suffix = &rest[digits.len()..];
    Some(format!("{}{suffix}", replica_name(app, module, replica)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backends_map_to_their_instances() {
        assert_eq!(
            backend_instance("shop", "web-01", "r1").as_deref(),
            Some(replica_name("shop", "web-01", 1).as_str())
        );
        assert_eq!(
            backend_instance("shop", "web-01", "r2-s1"),
            Some(format!("{}-s1", replica_name("shop", "web-01", 2)))
        );
        assert_eq!(backend_instance("shop", "web-01", "x1"), None);
    }
}
