// SPDX-License-Identifier: AGPL-3.0-only
//! Re-applies a service load balancer's health check when OVN has stopped checking one of its
//! backends: a repair, decided by the supervisor at each pass (issue #51).
//!
//! Incus 7.0.1 could lose a load balancer's health check in OVN on an update while still
//! reporting it configured. Its backends then report `unknown` for good, and OVN keeps sending
//! requests to a backend that has stopped answering. Switching the check off and on
//! (`reapply_health_check`) installs it again. `network.sync` used to do that after every change.
//! On Incus 7.7 a plain update keeps the check, and the switch put every backend, healthy ones
//! included, back to `unknown` for about 5 s each time, in which OVN cannot take a failing
//! replica out (REAL INCUS TESTED, 2026-12-11, `scripts/test-cluster/join-gap.sh`).
//!
//! So the check is re-applied only when a backend
//! - has reported `unknown` for [`CHECK_GRACE`] (three check intervals), counted from when the
//!   supervisor first saw it so, or from the load balancer's last change if that came later (the
//!   end of the latest network sync, or the last repair). A new backend reports `unknown` for
//!   about one interval before OVN's first check, so a normal join is never repaired; or
//! - has no entry at all in the load balancer's state.
//!
//! Only backends of running instances on online members count: a stopped replica, or one on a
//! member that is down, belongs to the replica supervisor and the member-failure path. A load
//! balancer is repaired at most once per [`CHECK_GRACE`], and never while a network sync of
//! the application is queued or running: the repair writes the whole load balancer back, so it
//! must not race a sync that is changing its backends. A sync another worker starts in the same
//! moment could still be undone, so the supervisor queues a sync after every repair, which
//! writes nothing when the load balancer is as it should be. Each repair is counted in
//! `apelora_supervisor_actions_total{action="health_check_repair"}` (`repaired` or `failed`) and
//! logged with its reason (`failure`: `still_unknown` or `no_health_entry`), at warn the first
//! time for a load balancer and at debug while its backends stay unchecked; info once they all
//! report again.
//!
//! What it remembers lives in the leader's memory and starts over with a new leader, which only
//! delays a repair.

use std::collections::{HashMap, HashSet};
use std::net::IpAddr;
use std::time::{Duration, Instant};

use apelora_domain::Instance;
use apelora_domain::network::network_name;
use apelora_incus_adapter::{AdapterError, HEALTH_CHECK_INTERVAL_SECS, Provider};
use apelora_persistence::{DeploymentRecord, Pool, StoreError};

/// How long a backend may report `unknown` before its load balancer's health check is
/// re-applied, and the least time between two repairs of one load balancer: three of OVN's
/// check intervals. OVN called a newly added backend online 5.2 to 6.4 s after the update on the
/// lab (Incus 7.7, 37 trials).
pub const CHECK_GRACE: Duration = Duration::from_secs(3 * HEALTH_CHECK_INTERVAL_SECS);

/// What the supervisor knows about the application's network syncs.
#[derive(Debug, Clone, Copy, Default)]
pub struct SyncState {
    /// A sync is queued or running: it may be changing the load balancers.
    pub busy: bool,
    /// When the latest sync ended: the load balancers may have changed then.
    pub ended: Option<Instant>,
}

/// What a load balancer's state says about one backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Report {
    /// `online` or `offline`: OVN checks it.
    Checked,
    /// OVN has not checked it (yet).
    Unknown,
    /// Incus reports nothing for it.
    Missing,
}

/// Why a load balancer's health check is due for re-applying.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Due {
    pub backend: String,
    /// `still_unknown` or `no_health_entry`.
    pub failure: &'static str,
    /// How long the supervisor has seen the backend `unknown` (0 when it has no entry).
    pub unknown_secs: u64,
}

/// What the repair remembers between supervisor passes.
#[derive(Debug)]
pub struct CheckRepair {
    grace: Duration,
    /// When each backend (`project/network/address`, backend name) was first seen `unknown`,
    /// in its current run of `unknown` reports.
    unknown_since: HashMap<(String, String), Instant>,
    /// When each load balancer's health check was last re-applied (or tried).
    repaired: HashMap<String, Instant>,
    /// Load balancers repaired whose backends have not all reported since.
    troubled: HashSet<String>,
}

impl CheckRepair {
    pub fn new(grace: Duration) -> Self {
        CheckRepair {
            grace,
            unknown_since: HashMap::new(),
            repaired: HashMap::new(),
            troubled: HashSet::new(),
        }
    }

    /// Forgets everything (a new leader starts from fresh observations).
    pub fn forget(&mut self) {
        self.unknown_since.clear();
        self.repaired.clear();
        self.troubled.clear();
    }

    /// Records what the backends of load balancer `lb` report at `now`, and returns the backend
    /// that makes its health check due for re-applying, if one does and a repair may run now.
    pub(crate) fn observe(
        &mut self,
        lb: &str,
        backends: &[(String, Report)],
        sync: SyncState,
        now: Instant,
    ) -> Option<Due> {
        self.unknown_since.retain(|(l, b), _| {
            l != lb
                || backends
                    .iter()
                    .any(|(name, r)| name == b && *r == Report::Unknown)
        });
        // The load balancer's last change as far as the supervisor knows.
        let changed = [sync.ended, self.repaired.get(lb).copied()]
            .into_iter()
            .flatten()
            .max();
        let mut due = None;
        for (name, report) in backends {
            match report {
                Report::Checked => {}
                Report::Missing => {
                    due.get_or_insert(Due {
                        backend: name.clone(),
                        failure: "no_health_entry",
                        unknown_secs: 0,
                    });
                }
                Report::Unknown => {
                    let first = *self
                        .unknown_since
                        .entry((lb.to_owned(), name.clone()))
                        .or_insert(now);
                    let since = changed.map_or(first, |c| c.max(first));
                    if now.saturating_duration_since(since) >= self.grace {
                        due.get_or_insert(Due {
                            backend: name.clone(),
                            failure: "still_unknown",
                            unknown_secs: now.saturating_duration_since(first).as_secs(),
                        });
                    }
                }
            }
        }
        let due = due?;
        let recently = self
            .repaired
            .get(lb)
            .is_some_and(|at| now.saturating_duration_since(*at) < self.grace);
        (!sync.busy && !recently).then_some(due)
    }

    /// Records a repair of `lb` (made or tried) at `now`; `true` when it is the first since its
    /// backends last all reported.
    fn repaired_at(&mut self, lb: &str, now: Instant) -> bool {
        self.repaired.insert(lb.to_owned(), now);
        self.troubled.insert(lb.to_owned())
    }

    /// Forgets load balancers of the application network `prefix` (`project/network/`) that are
    /// not in `kept`.
    fn retain(&mut self, prefix: &str, kept: &[String]) {
        let keep = |lb: &str| !lb.starts_with(prefix) || kept.iter().any(|k| k == lb);
        self.unknown_since.retain(|(lb, _), _| keep(lb));
        self.repaired.retain(|lb, _| keep(lb));
        self.troubled.retain(|lb| keep(lb));
    }

    /// Checks the application's service load balancers at `now` and re-applies the health check
    /// of one whose backend OVN has stopped checking. `true` when it re-applied one, or tried to
    /// (a load balancer was written). Incus errors are logged and leave the repair for a later
    /// pass; only the database can fail the pass.
    #[allow(clippy::too_many_arguments)]
    pub async fn check(
        &mut self,
        pool: &Pool,
        provider: &Provider,
        d: &DeploymentRecord,
        observed: &[Instance],
        unavailable: &[String],
        sync: SyncState,
        now: Instant,
    ) -> Result<bool, StoreError> {
        let (p, app) = (d.project.as_str(), d.application.as_str());
        let network = network_name(app);
        let prefix = format!("{p}/{network}/");
        let services = apelora_persistence::service_addresses(pool, d.application_id, p).await?;
        if services.is_empty() {
            self.retain(&prefix, &[]);
            return Ok(false);
        }
        let lbs = match provider.load_balancers(p, &network).await {
            Ok(l) => l,
            Err(AdapterError::NotFound(_)) => Vec::new(),
            Err(e) => {
                tracing::debug!(application = app, project = p, error = %e, "supervisor: cannot read the load balancers; their health checks are looked at next pass");
                return Ok(false);
            }
        };
        let mut written = false;
        // A replica that runs on an online member: OVN should be checking its backend.
        let serving = |instance: &str| {
            observed.iter().any(|i| {
                i.project == p
                    && i.name == instance
                    && i.status == "Running"
                    && !i.unreachable
                    && !unavailable.contains(&i.location)
            })
        };
        let mut kept = Vec::new();
        for (module, address) in services {
            let Ok(listen) = address.parse::<IpAddr>() else {
                continue;
            };
            let Some(lb) = lbs
                .iter()
                .find(|lb| lb.listen_address.parse::<IpAddr>().ok() == Some(listen))
            else {
                continue;
            };
            let key = format!("{prefix}{address}");
            kept.push(key.clone());
            let health = match provider.load_balancer_health(p, &network, &address).await {
                Ok(h) => h,
                Err(e) => {
                    tracing::debug!(application = app, project = p, %module, error = %e, "supervisor: cannot read the load balancer's state; its health check is looked at next pass");
                    continue;
                }
            };
            let backends: Vec<(String, Report)> = lb
                .backends
                .iter()
                .filter(|b| {
                    crate::health::backend_instance(app, &module, &b.name)
                        .is_some_and(|i| serving(&i))
                })
                .map(|b| {
                    let report = match health.iter().find(|(n, _)| *n == b.name) {
                        None => Report::Missing,
                        Some((_, status)) if status == "unknown" => Report::Unknown,
                        Some(_) => Report::Checked,
                    };
                    (b.name.clone(), report)
                })
                .collect();
            if backends.iter().all(|(_, r)| *r == Report::Checked) && self.troubled.remove(&key) {
                tracing::info!(application = app, project = p, %module, "supervisor: every backend of the service has a health check result again");
            }
            let Some(due) = self.observe(&key, &backends, sync, now) else {
                continue;
            };
            let instance = crate::health::backend_instance(app, &module, &due.backend)
                .map(|i| format!("{p}/{i}"))
                .unwrap_or_default();
            let result = provider
                .reapply_health_check(p, &network, &address, app)
                .await;
            written = true;
            let first = self.repaired_at(&key, now);
            match result {
                Ok(()) => {
                    crate::supervisor::count_action("health_check_repair", "repaired");
                    if first {
                        tracing::warn!(application = app, project = p, %module, backend = %due.backend, %instance, failure = due.failure, unknown_secs = due.unknown_secs, grace_secs = self.grace.as_secs(), "supervisor: OVN is not checking a service backend; its load balancer's health check was re-applied");
                    } else {
                        tracing::debug!(application = app, project = p, %module, backend = %due.backend, %instance, failure = due.failure, unknown_secs = due.unknown_secs, "supervisor: OVN is still not checking a service backend; its load balancer's health check was re-applied again");
                    }
                }
                Err(e) => {
                    crate::supervisor::count_action("health_check_repair", "failed");
                    if first {
                        tracing::warn!(application = app, project = p, %module, backend = %due.backend, %instance, failure = due.failure, error = %e, "supervisor: OVN is not checking a service backend and its load balancer's health check could not be re-applied; tried again after the grace");
                    } else {
                        tracing::debug!(application = app, project = p, %module, backend = %due.backend, %instance, failure = due.failure, error = %e, "supervisor: the load balancer's health check still could not be re-applied");
                    }
                }
            }
        }
        self.retain(&prefix, &kept);
        Ok(written)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LB: &str = "apelora/shop/198.18.100.1";
    const GRACE: Duration = CHECK_GRACE;

    fn report(entries: &[(&str, Report)]) -> Vec<(String, Report)> {
        entries.iter().map(|(b, r)| ((*b).to_owned(), *r)).collect()
    }

    fn quiet() -> SyncState {
        SyncState::default()
    }

    #[test]
    fn the_grace_is_three_check_intervals() {
        assert_eq!(CHECK_GRACE, Duration::from_secs(15));
    }

    #[test]
    fn a_backend_unknown_past_the_grace_is_due_once_then_again_only_after_another_grace() {
        let mut c = CheckRepair::new(GRACE);
        let t0 = Instant::now();
        let stuck = report(&[("r1", Report::Checked), ("r2", Report::Unknown)]);
        assert_eq!(c.observe(LB, &stuck, quiet(), t0), None, "first seen");
        let s = Duration::from_secs(1);
        assert_eq!(c.observe(LB, &stuck, quiet(), t0 + GRACE - s), None);
        let due = c.observe(LB, &stuck, quiet(), t0 + GRACE).expect("due");
        assert_eq!(
            due,
            Due {
                backend: "r2".into(),
                failure: "still_unknown",
                unknown_secs: GRACE.as_secs(),
            }
        );
        assert!(c.repaired_at(LB, t0 + GRACE), "the first repair");
        // The repair is a change: the grace starts again from it.
        assert_eq!(c.observe(LB, &stuck, quiet(), t0 + GRACE + s), None);
        assert_eq!(c.observe(LB, &stuck, quiet(), t0 + GRACE * 2 - s), None);
        let again = c
            .observe(LB, &stuck, quiet(), t0 + GRACE * 2)
            .expect("due again");
        assert_eq!(again.unknown_secs, (GRACE * 2).as_secs());
        assert!(!c.repaired_at(LB, t0 + GRACE * 2), "still the same episode");
    }

    #[test]
    fn a_backend_that_comes_online_within_the_grace_is_never_due() {
        let mut c = CheckRepair::new(GRACE);
        let t0 = Instant::now();
        let joining = report(&[("r1", Report::Checked), ("r2", Report::Unknown)]);
        let online = report(&[("r1", Report::Checked), ("r2", Report::Checked)]);
        assert_eq!(c.observe(LB, &joining, quiet(), t0), None);
        let six = Duration::from_secs(6);
        assert_eq!(c.observe(LB, &online, quiet(), t0 + six), None);
        assert_eq!(c.observe(LB, &online, quiet(), t0 + GRACE * 4), None);
        // Unknown again later (another join): the time starts over.
        assert_eq!(c.observe(LB, &joining, quiet(), t0 + GRACE * 5), None);
        assert_eq!(c.observe(LB, &joining, quiet(), t0 + GRACE * 6 - six), None);
    }

    #[test]
    fn the_grace_counts_from_the_last_change_when_that_came_later() {
        let mut c = CheckRepair::new(GRACE);
        let t0 = Instant::now();
        let stuck = report(&[("r1", Report::Unknown)]);
        assert_eq!(c.observe(LB, &stuck, quiet(), t0), None);
        // A sync that changed the load balancer ended 20 s later (the supervisor passes every
        // 30 s, so it may not have seen r1 online in between).
        let ended = t0 + Duration::from_secs(20);
        let synced = SyncState {
            busy: false,
            ended: Some(ended),
        };
        assert_eq!(c.observe(LB, &stuck, synced, ended + GRACE / 3), None);
        assert!(c.observe(LB, &stuck, synced, ended + GRACE).is_some());
    }

    #[test]
    fn nothing_is_due_while_a_sync_is_queued_or_running() {
        let mut c = CheckRepair::new(GRACE);
        let t0 = Instant::now();
        let stuck = report(&[("r1", Report::Unknown), ("r2", Report::Missing)]);
        let busy = SyncState {
            busy: true,
            ended: None,
        };
        assert_eq!(c.observe(LB, &stuck, busy, t0), None);
        assert_eq!(c.observe(LB, &stuck, busy, t0 + GRACE), None);
        let due = c.observe(LB, &stuck, quiet(), t0 + GRACE).expect("due");
        assert_eq!(due.backend, "r1", "the first backend that is due");
    }

    #[test]
    fn a_backend_with_no_health_entry_is_due_at_once_but_not_twice_within_the_grace() {
        let mut c = CheckRepair::new(GRACE);
        let t0 = Instant::now();
        let missing = report(&[("r1", Report::Checked), ("r2", Report::Missing)]);
        assert_eq!(
            c.observe(LB, &missing, quiet(), t0),
            Some(Due {
                backend: "r2".into(),
                failure: "no_health_entry",
                unknown_secs: 0,
            })
        );
        c.repaired_at(LB, t0);
        assert_eq!(c.observe(LB, &missing, quiet(), t0 + GRACE / 2), None);
        assert!(c.observe(LB, &missing, quiet(), t0 + GRACE).is_some());
    }

    #[test]
    fn load_balancers_are_counted_apart_and_forgotten_when_gone() {
        let mut c = CheckRepair::new(GRACE);
        let t0 = Instant::now();
        let other = "apelora/shop/198.18.100.2";
        let stuck = report(&[("r1", Report::Unknown)]);
        assert_eq!(c.observe(LB, &stuck, quiet(), t0), None);
        assert_eq!(c.observe(other, &stuck, quiet(), t0 + GRACE), None);
        assert!(c.observe(LB, &stuck, quiet(), t0 + GRACE).is_some());
        c.repaired_at(LB, t0 + GRACE);
        c.retain("apelora/shop/", &[other.to_owned()]);
        assert!(c.unknown_since.keys().all(|(lb, _)| lb == other));
        assert!(c.repaired.is_empty() && c.troubled.is_empty());
        c.forget();
        assert!(c.unknown_since.is_empty());
    }
}
