// SPDX-License-Identifier: AGPL-3.0-only
//! HA slice B (ADR 0013): restarting a failed member's instances on shared storage on another
//! member, only after the failed member is fenced.
//!
//! [`Recovery::pass`] runs inside every supervision pass of the `replica-supervisor` leader:
//! it opens a `member_failures` row for each member Incus reports Offline (and closes it when
//! the member is back, or when Incus heard it again after the failure began: a fence belongs
//! to one failure), reads the shared lockspace through the fence probe on the healthy
//! members (learning each Online member's own lease on the way), decides whether each failed
//! member is fenced ([`apelora_domain::fencing::decide`]), records the state, and — once fenced
//! — records the one recovery decision and queues one `instance.recover` job per instance
//! whose disks are all on a shared pool. Every write is fenced by the leader lease; every job
//! has an idempotency key bound to the failure, so a pass repeated by any leader queues nothing
//! twice.
//!
//! [`run`] is the `instance.recover` job: it re-reads Incus at each step, relinks the instance
//! to another member (`POST /1.0/instances/<name>?target=` with `migration: true`, which Incus
//! accepts for an offline member on a shared pool) and starts it there, unless it was stopped
//! through Apelora.

use std::collections::{BTreeMap, HashMap};
use std::time::Duration;

use apelora_domain::evacuation::Deployed;
use apelora_domain::fencing::{
    self, FenceInput, FenceObservation, FenceView, KnownHost, PowerOffContext, PowerOffReading,
    power_off_refusal,
};
use apelora_domain::plan::DesiredModule;
use apelora_domain::recovery::{
    RecoveryAction, RecoveryItem, choose_target, plan_recovery, with_shared_storage,
};
use apelora_domain::{ClusterMember, InstanceAction};
use apelora_incus_adapter::{OperationOutcome, Provider};
use apelora_persistence::recovery as store;
use apelora_persistence::{
    ClaimedJob, Enqueued, Leadership, Outcome, Pool, StoreError, begin_fenced, record_operation,
};
use serde::Deserialize;
use serde_json::{Value, json};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::bmc::{Bmc, PowerState};
use crate::fencing::Probe;

/// Readings older than this do not fence anything.
pub const READING_MAX_AGE_SECS: i64 = 60;
/// An Online member's own lease is read again after this long (and at once while a member is
/// failed, when every reading counts).
const LEARN_EVERY_SECS: i64 = 60;
/// After fencing, how long a start refused by the storage lock ("locked by other host") is
/// waited for without using up an attempt. The lock layer on the member that starts the instance
/// calls the failed host dead [`fencing::HOST_DEAD_SECS`] after that host's last lease renewal,
/// and a member fenced by its BMC or by a person's confirmation may have renewed its lease until
/// the moment it was switched off, which can be the moment it was fenced. So the wait is that
/// time plus [`LOCK_WAIT_MARGIN_SECS`]. It stays bounded: a lock still held after it is a fault
/// to report, and the job fails.
const LOCK_WAIT_SECS: i64 = fencing::HOST_DEAD_SECS + LOCK_WAIT_MARGIN_SECS;
/// What the wait adds to the lock layer's own time: a renewal period (20 s), the few seconds
/// by which two members' readings of one lease differ (10 s measured), and the time between the
/// evidence and its record.
const LOCK_WAIT_MARGIN_SECS: i64 = 60;
/// How many further `instance.recover` jobs one failure queues for an instance whose job failed
/// for good, each [`crate::supervisor::BACKOFF_SECS`] after the last failure: at least an hour
/// of attempts. After that a person retries the job.
const REQUEUE_LIMIT: u32 = 12;
/// How long one Incus operation of the job may take.
const BUDGET: Duration = Duration::from_secs(300);

/// How long ago the failure was fenced, when `error` is the shared storage's lock layer still
/// counting the failed host's lease as held on the member that was asked, and the wait for it
/// ([`LOCK_WAIT_SECS`]) is not over. Incus says so when it starts an instance ("locked by other
/// host") and, before that, when it relinks one ("may still be in use by another cluster
/// member"; REAL INCUS TESTED on 7.8). `None` for any other error, and once the wait is over.
async fn lock_wait(pool: &Pool, failure: Uuid, error: &str) -> Result<Option<i64>, StoreError> {
    if !error.contains("locked by other host")
        && !error.contains("may still be in use by another cluster member")
    {
        return Ok(None);
    }
    Ok(store::failure(pool, failure)
        .await?
        .and_then(|f| f.fenced_at)
        .map(|t| (OffsetDateTime::now_utc() - t).whole_seconds())
        .filter(|s| *s <= LOCK_WAIT_SECS))
}

fn now() -> i64 {
    OffsetDateTime::now_utc().unix_timestamp()
}

/// The supervisor's memory for failed members: the latest lease readings.
#[derive(Debug, Default)]
pub struct Recovery {
    probe: Probe,
    lockspace: Option<String>,
    readings: HashMap<String, FenceObservation>,
    /// When an Online member's own reading was last taken.
    read_at: HashMap<String, i64>,
    /// Members whose probe failed on the previous read (logged once per change).
    failing: HashMap<String, String>,
    /// Fence providers (ADR 0014) and how long a member is Offline before it is switched off.
    bmc: Bmc,
    bmc_after_secs: i64,
    /// The last reason a power-off was held back, per member (said once per change).
    held_back: HashMap<String, String>,
    /// Instances or storage pools could not be read (said once per episode).
    inputs_unreadable: apelora_telemetry::Episode,
}

/// The deployment records, parsed (unreadable ones are left out, as elsewhere).
type Parsed = (String, String, Vec<DesiredModule>, Uuid);

fn deployments(records: &[apelora_persistence::DeploymentRecord]) -> Vec<Parsed> {
    records
        .iter()
        .filter_map(|r| {
            serde_json::from_value(r.desired.clone()).ok().map(|d| {
                (
                    r.application.clone(),
                    r.project.clone(),
                    d,
                    r.application_id,
                )
            })
        })
        .collect()
}

fn deployed(parsed: &[Parsed]) -> Vec<Deployed<'_>> {
    parsed
        .iter()
        .map(|(application, project, desired, _)| Deployed {
            application,
            project,
            desired,
        })
        .collect()
}

fn encode<T: serde::Serialize>(v: &T) -> Result<Value, StoreError> {
    serde_json::to_value(v).map_err(|e| StoreError::Conflict(e.to_string()))
}

impl Recovery {
    pub fn new(probe: Probe, lockspace: Option<String>) -> Self {
        Recovery {
            probe,
            lockspace,
            ..Default::default()
        }
    }

    /// Adds the BMC fence providers: a member Offline for `after_secs` is switched off and its
    /// power state read back (ADR 0014).
    pub fn with_bmc(mut self, bmc: Bmc, after_secs: i64) -> Self {
        self.bmc = bmc;
        self.bmc_after_secs = after_secs;
        self
    }

    /// The power state of an Offline member that has a BMC: Off is evidence at once; On is
    /// switched off when every guard holds. `None`: not fenced by power this pass.
    async fn power_evidence(
        &mut self,
        pool: &Pool,
        lease: Option<&Leadership>,
        provider: &Provider,
        members: &[ClusterMember],
        row: &store::FailureRecord,
    ) -> Result<Option<PowerOffReading>, StoreError> {
        let member = row.member.as_str();
        let state = match self.bmc.power_state(member).await {
            Ok(s) => s,
            Err(e) => {
                apelora_metrics::BMC_POWER_OFFS.inc(&["unreadable"]);
                if self.held_back.get(member) != Some(&e) {
                    tracing::warn!(%member, error = %e, "recovery: the BMC's power state cannot be read; nothing is switched off");
                    self.held_back.insert(member.to_owned(), e);
                }
                return Ok(None);
            }
        };
        if state == PowerState::Off {
            return Ok(Some(PowerOffReading {
                provider: self.bmc.provider_of(member),
                system: self.bmc.system_of(member),
                at: now(),
                switched_off: false,
            }));
        }
        let t = now();
        // Still inside the grace period: Incus may only be slow to hear from it. Not worth a record.
        if t - row.detected_at.unix_timestamp()
            < self.bmc_after_secs.max(fencing::MIN_FENCE_AFTER_SECS)
        {
            tracing::debug!(%member, "recovery: offline for a short time; the BMC is not asked to switch it off yet");
            return Ok(None);
        }
        let others = store::others_powered_off(pool, member).await?;
        let context = |members| PowerOffContext {
            member,
            members,
            offline_for_secs: t - row.detected_at.unix_timestamp(),
            after_secs: self.bmc_after_secs,
            others_powered_off: usize::try_from(others).unwrap_or(usize::MAX),
            last_power_off_ago: row.power_off_at.map(|a| t - a.unix_timestamp()),
        };
        let refusal = match power_off_refusal(&context(members)) {
            Some(why) => Some(why),
            // `members` was read at the start of the pass, before the lease probes, the
            // instances and the BMC, which can take tens of seconds. The power-off is decided
            // on a read made now (ADR 0014, decision 4).
            None => match provider.cluster_members().await {
                Ok(again) => power_off_refusal(&context(&again)).or_else(|| {
                    let heartbeat = again
                        .iter()
                        .find(|m| m.name == member)
                        .and_then(|m| fencing::last_heartbeat(&m.message));
                    fencing::heard_since(
                        row.last_heartbeat.map(|h| h.unix_timestamp()),
                        row.detected_at.unix_timestamp(),
                        heartbeat,
                    )
                    .then(|| {
                        format!(
                            "Incus heard {member} again after this failure began: it has been running since, so it is not switched off for this failure"
                        )
                    })
                }),
                Err(e) => {
                    tracing::debug!(%member, error = %e, "recovery: the cluster members cannot be read again before the power-off");
                    Some(format!(
                        "the cluster members could not be read again just before switching {member} off, so it is not switched off in this pass"
                    ))
                }
            },
        };
        if let Some(why) = refusal {
            // Said once per change (the numbers in the sentence change every pass).
            let key = why
                .split_whitespace()
                .filter(|w| !w.chars().all(|c| c.is_ascii_digit()))
                .collect::<Vec<_>>()
                .join(" ");
            if self.held_back.get(member) != Some(&key) {
                let mut tx = begin_fenced(pool, lease).await?;
                apelora_persistence::audit_outcome(&mut *tx, "supervisor", "cluster.member.power_off", member, "denied",
                    &json!({ "failure": row.id, "reason": why, "powerState": format!("{state:?}") })).await?;
                tx.commit().await?;
                apelora_metrics::BMC_POWER_OFFS.inc(&["refused"]);
                tracing::info!(%member, reason = %why, "recovery: not switching the member off yet");
                self.held_back.insert(member.to_owned(), key);
            }
            return Ok(None);
        }
        self.held_back.remove(member);
        tracing::warn!(%member, failure = %row.id, "recovery: switching the failed member off through its BMC");
        let result = self.bmc.fence(member).await;
        let mut tx = begin_fenced(pool, lease).await?;
        match &result {
            Ok(r) => {
                store::record_power_off(&mut tx, row.id, &encode(r)?).await?;
                apelora_persistence::audit(&mut *tx, "supervisor", "cluster.member.power_off", member,
                    &json!({ "failure": row.id, "provider": r.provider, "system": r.system, "switchedOff": r.switched_off, "readBackAt": r.at })).await?;
                apelora_metrics::BMC_POWER_OFFS.inc(&["success"]);
            }
            Err(e) => {
                store::record_power_off(&mut tx, row.id, &json!({ "error": e })).await?;
                apelora_persistence::audit_outcome(
                    &mut *tx,
                    "supervisor",
                    "cluster.member.power_off",
                    member,
                    "failed",
                    &json!({ "failure": row.id, "error": e }),
                )
                .await?;
                apelora_metrics::BMC_POWER_OFFS.inc(&["failed"]);
                tracing::error!(%member, error = %e, "recovery: switching the member off failed");
            }
        }
        tx.commit().await?;
        Ok(result.ok())
    }

    /// Forgets readings (a new leadership starts over).
    pub fn forget(&mut self) {
        self.readings.clear();
        self.read_at.clear();
        self.failing.clear();
    }

    /// Reads the lockspace on the Online members that are due (all of them while a member is
    /// failed) and learns each one's own lease.
    async fn read_leases(
        &mut self,
        pool: &Pool,
        lease: Option<&Leadership>,
        members: &[ClusterMember],
        any_failed: bool,
    ) -> Result<(), StoreError> {
        if !self.probe.configured() {
            return Ok(());
        }
        let t = now();
        let mut set = tokio::task::JoinSet::new();
        for m in members.iter().filter(|m| m.status == "Online") {
            let due = any_failed
                || self
                    .read_at
                    .get(&m.name)
                    .is_none_or(|at| t - at >= LEARN_EVERY_SECS);
            if !due {
                continue;
            }
            let (probe, lockspace, m) = (self.probe.clone(), self.lockspace.clone(), m.clone());
            set.spawn(async move {
                let r = probe.observe(&m, lockspace.as_deref(), now()).await;
                (m.name, r)
            });
        }
        let known: BTreeMap<String, store::LockHostRecord> = store::lock_hosts(pool)
            .await?
            .into_iter()
            .map(|h| (h.member.clone(), h))
            .collect();
        while let Some(done) = set.join_next().await {
            let Ok((member, r)) = done else { continue };
            self.read_at.insert(member.clone(), t);
            match r {
                Ok(None) => {
                    apelora_metrics::FENCE_PROBES.inc(&["ok"]);
                    self.failing.remove(&member);
                    self.readings.remove(&member);
                    // Only a member that had the lease can have lost it: one that never joined
                    // may not use the shared pool at all.
                    if let Some(h) = known.get(&member) {
                        let mut tx = begin_fenced(pool, lease).await?;
                        store::lease_lost(&mut tx, &member).await?;
                        tx.commit().await?;
                        if h.lost_at.is_none() {
                            tracing::warn!(%member, lockspace = %h.lockspace, "recovery: the server is online but holds no lease on the shared storage; nothing on it can start there");
                        }
                    }
                }
                Ok(Some(o)) => {
                    apelora_metrics::FENCE_PROBES.inc(&["ok"]);
                    if self.failing.remove(&member).is_some() {
                        tracing::info!(%member, "recovery: the fence probe answers again");
                    }
                    if let Some(k) = fencing::learn(&member, &o) {
                        let same = known.get(&member).is_some_and(|h| {
                            h.lockspace == k.lockspace
                                && h.host_id == k.host_id as i32
                                && h.generation == k.generation as i64
                                && h.lost_at.is_none()
                        });
                        if !same {
                            let mut tx = begin_fenced(pool, lease).await?;
                            store::learn_lock_host(
                                &mut tx,
                                &member,
                                &k.lockspace,
                                k.host_id as i32,
                                k.generation as i64,
                            )
                            .await?;
                            tx.commit().await?;
                            tracing::info!(%member, lockspace = %k.lockspace, host_id = k.host_id, generation = k.generation, "recovery: learned the member's storage lease");
                        }
                    }
                    self.readings.insert(member, o);
                }
                Err(e) => {
                    apelora_metrics::FENCE_PROBES.inc(&["failed"]);
                    if self.failing.get(&member) != Some(&e) {
                        tracing::warn!(%member, error = %e, "recovery: the fence probe failed");
                        self.failing.insert(member.clone(), e);
                    }
                    self.readings.remove(&member);
                }
            }
        }
        Ok(())
    }

    /// One pass; returns the instances it queued for recovery.
    pub async fn pass(
        &mut self,
        pool: &Pool,
        provider: &Provider,
        lease: Option<&Leadership>,
    ) -> Result<Vec<String>, StoreError> {
        let started = now();
        let members = match provider.cluster_members().await {
            Ok(m) => m,
            Err(e) => {
                tracing::debug!(error = %e, "recovery: cluster members not readable; skipping");
                return Ok(Vec::new());
            }
        };
        let open = store::open_failures(pool).await?;
        // Back (or no longer listed): the failure is over.
        for f in &open {
            let status = members
                .iter()
                .find(|m| m.name == f.member)
                .map(|m| m.status.as_str());
            if status != Some("Offline") {
                let mut tx = begin_fenced(pool, lease).await?;
                store::resolve_failure(&mut tx, f.id).await?;
                apelora_persistence::audit(&mut *tx, "supervisor", "cluster.member.failure.resolved", &f.member,
                    &json!({ "failure": f.id, "status": status, "fenced": f.fenced_at.is_some(), "decided": f.decided_at.is_some() })).await?;
                tx.commit().await?;
                tracing::info!(member = %f.member, failure = %f.id, status = ?status, "recovery: the member is no longer offline; failure closed");
            }
        }
        let offline: Vec<&ClusterMember> =
            members.iter().filter(|m| m.status == "Offline").collect();
        self.read_leases(pool, lease, &members, !offline.is_empty())
            .await?;
        if offline.is_empty() {
            apelora_metrics::MEMBER_FAILURES.replace([]);
            return Ok(Vec::new());
        }
        let inputs = match provider.instances().await {
            Ok(i) => provider.storage_pools().await.map(|p| (i, p)),
            Err(e) => Err(e),
        };
        let (instances, pools) = match inputs {
            Ok(read) => {
                if self.inputs_unreadable.ends() {
                    tracing::info!("recovery: instances and storage pools are readable again");
                }
                read
            }
            Err(e) => {
                // Lasts across passes: said once when it starts, at debug while it goes on.
                if self.inputs_unreadable.begins() {
                    tracing::warn!(error = %e, "recovery: cannot read instances or storage pools; nothing is decided until they can be read");
                } else {
                    tracing::debug!(error = %e, "recovery: instances or storage pools still unreadable");
                }
                return Ok(Vec::new());
            }
        };
        let parsed = deployments(&apelora_persistence::list_deployments(pool).await?);
        let deployed = deployed(&parsed);
        let known: BTreeMap<String, KnownHost> = store::lock_hosts(pool)
            .await?
            .into_iter()
            .map(|h| {
                (
                    h.member.clone(),
                    KnownHost {
                        member: h.member,
                        lockspace: h.lockspace,
                        host_id: h.host_id.max(0) as u32,
                        generation: h.generation.max(0) as u64,
                    },
                )
            })
            .collect();
        let mut readings: Vec<FenceObservation> = self.readings.values().cloned().collect();
        let (mut waiting_members, mut fenced_members) = (0.0, 0.0);
        let mut queued = Vec::new();
        for m in offline {
            let heard = fencing::last_heartbeat(&m.message);
            let heartbeat = heard.and_then(|t| OffsetDateTime::from_unix_timestamp(t).ok());
            let mut tx = begin_fenced(pool, lease).await?;
            let (mut row, mut created) = store::open_failure(&mut tx, &m.name, heartbeat).await?;
            // Offline now and in the pass before, but Incus heard it in between: it joined again
            // and dropped off again while no pass was looking (passes are 30 s apart, and there
            // are none while the worker is down or between two leaders). It has been running
            // since the fence, the confirmation and the decision of the open failure, so that
            // failure is over and a new one starts, with nothing proven yet.
            if !created
                && fencing::heard_since(
                    row.last_heartbeat.map(|h| h.unix_timestamp()),
                    row.detected_at.unix_timestamp(),
                    heard,
                )
            {
                store::resolve_failure(&mut tx, row.id).await?;
                apelora_persistence::audit(&mut *tx, "supervisor", "cluster.member.failure.resolved", &m.name,
                    &json!({ "failure": row.id, "status": m.status, "fenced": row.fenced_at.is_some(), "decided": row.decided_at.is_some(),
                             "reason": "heard again after this failure began", "lastHeartbeat": heard,
                             "recordedHeartbeat": row.last_heartbeat.map(|h| h.unix_timestamp()) })).await?;
                tracing::warn!(member = %m.name, failure = %row.id, fenced = row.fenced_at.is_some(), last_heartbeat = ?heard, "recovery: Incus heard the member again after this failure began; failure closed, and its fence does not carry over");
                // What this process remembers of the old failure goes with it: the reason a
                // power-off was held back is said again for the new one, and a lease reading
                // that was not taken in this pass (its reader is Offline now, or was not asked)
                // may be older than the member's return, so it proves nothing about it now.
                self.held_back.remove(&m.name);
                self.readings.retain(|_, o| o.observed_at >= started);
                readings = self.readings.values().cloned().collect();
                (row, created) = store::open_failure(&mut tx, &m.name, heartbeat).await?;
            }
            if created {
                apelora_persistence::audit(&mut *tx, "supervisor", "cluster.member.failed", &m.name,
                    &json!({ "failure": row.id, "message": m.message, "lastHeartbeat": heartbeat.map(|h| h.unix_timestamp()) })).await?;
                tracing::warn!(member = %m.name, failure = %row.id, message = %m.message, "recovery: member failed; nothing on it restarts elsewhere before it is fenced");
            }
            tx.commit().await?;
            let confirmed = row
                .confirmed_by
                .as_deref()
                .zip(row.confirmed_at.map(|t| t.unix_timestamp()));
            // A person's confirmation and an earlier fencing need no BMC; otherwise a member in
            // the allowlist is read, and switched off when every guard holds (ADR 0014).
            let power =
                if row.fenced_at.is_none() && confirmed.is_none() && self.bmc.covers(&m.name) {
                    self.power_evidence(pool, lease, provider, &members, &row)
                        .await?
                } else {
                    None
                };
            let view: FenceView = fencing::decide(&FenceInput {
                member: &m.name,
                offline: true,
                known: known.get(&m.name),
                observations: &readings,
                confirmed,
                power_off: power.as_ref(),
                probe: self.probe.configured(),
                now: now(),
                max_age_secs: READING_MAX_AGE_SECS,
            });
            let fenced = row.fenced_at.is_some() || view.fenced();
            let able = with_shared_storage(&members, &store::leases_lost(pool).await?);
            let plan = plan_recovery(m, fenced, &able, &instances, &deployed, &pools);
            let waiting = plan
                .iter()
                .filter(|i| i.action == RecoveryAction::AfterFencing)
                .count();
            let mut tx = begin_fenced(pool, lease).await?;
            // Once fenced, the recorded state stays fenced (the evidence was taken while it held).
            let shown = if row.fenced_at.is_some() && !view.fenced() {
                row.fencing.clone().unwrap_or(encode(&view)?)
            } else {
                encode(&view)?
            };
            store::set_fencing(
                &mut tx,
                row.id,
                &shown,
                i32::try_from(waiting).unwrap_or(i32::MAX),
            )
            .await?;
            if row.fenced_at.is_none()
                && view.fenced()
                && let Some(e) = &view.evidence
                && store::mark_fenced(&mut tx, row.id, &encode(e)?).await?
            {
                apelora_persistence::audit(&mut *tx, "supervisor", "cluster.member.fenced", &m.name,
                    &json!({ "failure": row.id, "evidence": e, "secondsSinceDetected": now() - row.detected_at.unix_timestamp() })).await?;
                tracing::warn!(member = %m.name, failure = %row.id, kind = ?e.kind, evidence = %e.summary, "recovery: member fenced");
            }
            if fenced {
                if row.decided_at.is_none()
                    && store::record_decision(&mut tx, row.id, &encode(&plan)?).await?
                {
                    apelora_persistence::audit(
                        &mut *tx,
                        "supervisor",
                        "cluster.member.recovery.decided",
                        &m.name,
                        &json!({ "failure": row.id, "items": plan }),
                    )
                    .await?;
                    tracing::info!(member = %m.name, failure = %row.id, restart = plan.iter().filter(|i| i.action == RecoveryAction::Restart).count(), wait = plan.iter().filter(|i| i.action == RecoveryAction::Wait).count(), "recovery: decision recorded");
                }
                // What an earlier job of this failure moved off the failed member and then
                // could not start is no longer in the plan (the plan lists what is on the
                // member): it is taken from the recorded decision while it is still stopped on
                // an Online member.
                let decided: Vec<RecoveryItem> = row
                    .decision
                    .clone()
                    .and_then(|d| serde_json::from_value(d).ok())
                    .unwrap_or_default();
                let unfinished = decided.iter().filter(|d| {
                    d.action == RecoveryAction::Restart
                        && instances.iter().any(|i| {
                            i.project == d.project
                                && i.name == d.instance
                                && i.location != m.name
                                && i.status == "Stopped"
                                && members
                                    .iter()
                                    .any(|o| o.name == i.location && o.status == "Online")
                        })
                });
                for item in plan
                    .iter()
                    .filter(|i| i.action == RecoveryAction::Restart)
                    .chain(unfinished)
                {
                    let (Some(application), Some(module)) = (&item.application, &item.module)
                    else {
                        continue;
                    };
                    let application_id = parsed
                        .iter()
                        .find(|(a, p, _, _)| a == application && *p == item.project)
                        .map(|(_, _, _, id)| *id);
                    let payload = json!({ "project": item.project, "name": item.instance, "application": application,
                        "module": module, "failedMember": m.name, "failure": row.id });
                    // One job per failure and instance, by its key. When that job failed for
                    // good, one more is queued under the next key once the back-off has passed,
                    // up to `REQUEUE_LIMIT` of them: a job that succeeded, was cancelled or is
                    // still waiting ends the chain, and so does any job for the instance that is
                    // in flight or failed recently (a person's retry included). Each job checks
                    // the failure, the fence and the member again before it moves anything.
                    let base = format!("recover:{}:{}/{}", row.id, item.project, item.instance);
                    let instance = format!("{}/{}", item.project, item.instance);
                    let mut retry_of: Option<Uuid> = None;
                    for n in 1..=1 + REQUEUE_LIMIT {
                        let key = if n == 1 {
                            base.clone()
                        } else {
                            format!("{base}:{n}")
                        };
                        if n > 1
                            && (apelora_persistence::job_in_flight(
                                pool,
                                "instance.recover",
                                &item.project,
                                &item.instance,
                            )
                            .await?
                                || apelora_persistence::job_failed_recently(
                                    pool,
                                    "instance.recover",
                                    &item.project,
                                    &item.instance,
                                    crate::supervisor::BACKOFF_SECS,
                                )
                                .await?)
                        {
                            break;
                        }
                        let enq = apelora_persistence::enqueue_job_in(
                            &mut tx,
                            "instance.recover",
                            application_id,
                            &payload,
                            Some(&key),
                            None,
                        )
                        .await?;
                        match enq {
                            Enqueued::Created(job) => {
                                apelora_persistence::audit(&mut *tx, "supervisor", "application.instance.recover", &instance,
                                    &json!({ "application": application, "module": module, "failure": row.id, "from": m.name, "plannedTarget": item.target, "jobId": job, "retryOf": retry_of })).await?;
                                apelora_metrics::RECOVERIES.inc(&["queued"]);
                                if let Some(earlier) = retry_of {
                                    tracing::warn!(member = %m.name, %instance, %job, retry_of = %earlier, job_number = n, last = n > REQUEUE_LIMIT, "recovery: the earlier recovery job failed for good; queued again");
                                } else {
                                    tracing::info!(member = %m.name, %instance, %job, "recovery: restart on another member queued");
                                }
                                queued.push(item.instance.clone());
                                break;
                            }
                            Enqueued::Existing(job) => {
                                if apelora_persistence::get_job(pool, job).await?.status != "failed"
                                {
                                    break;
                                }
                                retry_of = Some(job);
                            }
                        }
                    }
                }
                fenced_members += 1.0;
            } else {
                waiting_members += 1.0;
                tracing::debug!(member = %m.name, reason = %view.reason, waiting, "recovery: waiting for fencing");
            }
            tx.commit().await?;
        }
        apelora_metrics::MEMBER_FAILURES.replace([
            (vec!["waiting"], waiting_members),
            (vec!["fenced"], fenced_members),
        ]);
        Ok(queued)
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecoverRequest {
    pub project: String,
    pub name: String,
    pub application: String,
    pub module: String,
    pub failed_member: String,
    pub failure: Uuid,
}

/// Records `op` with the job, waits on it, and says how it ended.
async fn wait(
    pool: &Pool,
    provider: &Provider,
    job: &ClaimedJob,
    worker: &str,
    op: &str,
    what: &str,
) -> Result<Result<(), String>, StoreError> {
    record_operation(pool, job, worker, Some(op)).await?;
    tracing::info!(incus_operation = %op, step = %what, "recovery: waiting on the Incus operation");
    let outcome = provider.wait_operation(op, BUDGET).await;
    record_operation(pool, job, worker, None).await?;
    Ok(match outcome {
        Ok(OperationOutcome::Succeeded) => Ok(()),
        Ok(OperationOutcome::Failed(e)) => Err(format!("{what}: {e}")),
        Ok(OperationOutcome::StillRunning) => Err(format!("{what} is still running")),
        Err(e) => Err(format!("{what}: {e}")),
    })
}

/// The `instance.recover` job.
pub async fn run(
    pool: &Pool,
    provider: &Provider,
    job: &ClaimedJob,
    worker: &str,
) -> Result<Outcome, StoreError> {
    let r: RecoverRequest = match serde_json::from_value(job.payload.clone()) {
        Ok(r) => r,
        Err(e) => return Ok(Outcome::Rejected(format!("invalid payload: {e}"))),
    };
    let id = format!("{}/{}", r.project, r.name);
    // An operation an earlier attempt started: let it finish before deciding again.
    if let Some(op) = &job.external_operation {
        let _ = provider.wait_operation(op, BUDGET).await;
    }
    for _ in 0..6 {
        let instances = match provider.instances().await {
            Ok(i) => i,
            Err(e) => return Ok(Outcome::Failed(e.to_string())),
        };
        let members = match provider.cluster_members().await {
            Ok(m) => m,
            Err(e) => return Ok(Outcome::Failed(e.to_string())),
        };
        let Some(inst) = instances
            .iter()
            .find(|i| i.project == r.project && i.name == r.name)
        else {
            apelora_metrics::RECOVERIES.inc(&["failed"]);
            return Ok(Outcome::Rejected(format!("instance {id} does not exist")));
        };
        if inst.location == r.failed_member {
            let failure = store::failure(pool, r.failure).await?;
            let failed = members.iter().find(|m| m.name == r.failed_member);
            let ok = failure
                .as_ref()
                .is_some_and(|f| f.resolved_at.is_none() && f.fenced_at.is_some())
                && failed.is_some_and(|m| m.status == "Offline");
            if !ok {
                apelora_metrics::RECOVERIES.inc(&["failed"]);
                return Ok(Outcome::Rejected(format!(
                    "{} is no longer a fenced, offline member (it came back, or the failure was closed): {} stays there; nothing was changed",
                    r.failed_member, r.name
                )));
            }
            // Offline now, but heard after the failure began: it joined again and dropped off
            // again before any pass closed the failure. The fence was taken before that.
            let heard_again = failure.as_ref().zip(failed).is_some_and(|(f, m)| {
                fencing::heard_since(
                    f.last_heartbeat.map(|h| h.unix_timestamp()),
                    f.detected_at.unix_timestamp(),
                    fencing::last_heartbeat(&m.message),
                )
            });
            if heard_again {
                apelora_metrics::RECOVERIES.inc(&["failed"]);
                tracing::warn!(instance = %id, member = %r.failed_member, failure = %r.failure, "recovery: Incus heard the member again after this failure began; its fence does not hold, nothing is moved");
                return Ok(Outcome::Rejected(format!(
                    "Incus heard {} again after this failure began (it has been running since, so its fence no longer holds): {} stays there; nothing was changed",
                    r.failed_member, r.name
                )));
            }
            // Safe point: nothing has changed yet.
            if let Some(by) = apelora_persistence::jobs::cancel_requested(pool, job.id).await? {
                return Ok(Outcome::Cancelled(format!(
                    "cancelled by {by}; {} stays on {}",
                    r.name, r.failed_member
                )));
            }
            let Some(failed) = failed else {
                unreachable!("checked above")
            };
            let able = with_shared_storage(&members, &store::leases_lost(pool).await?);
            let Some(target) = choose_target(failed, &able, &instances, &r.application, &r.module)
            else {
                return Ok(Outcome::Failed(format!(
                    "no online member with architecture {} and a lease on the shared storage can take {}",
                    failed.architecture, r.name
                )));
            };
            tracing::info!(instance = %id, from = %r.failed_member, to = %target, failure = %r.failure, "recovery: relinking to another member");
            let op = match provider
                .move_instance(&r.project, &r.name, &target, false)
                .await
            {
                Ok(op) => {
                    wait(
                        pool,
                        provider,
                        job,
                        worker,
                        &op,
                        &format!("moving {} to {target}", r.name),
                    )
                    .await?
                }
                Err(e) => Err(format!("moving {} to {target}: {e}", r.name)),
            };
            if let Err(e) = op {
                // The member that takes the instance may still count the failed host's lease
                // as held a few seconds after the member that fenced it, and Incus then refuses
                // the relink: wait without using up an attempt, as for a refused start below.
                if let Some(fenced_for) = lock_wait(pool, r.failure, &e).await? {
                    tracing::info!(instance = %id, member = %target, fenced_for, "recovery: the shared storage may still be in use by the failed member as this member sees it; waiting");
                    return Ok(Outcome::Waiting(5));
                }
                return Ok(Outcome::Failed(e));
            }
            continue;
        }
        if !members
            .iter()
            .any(|m| m.name == inst.location && m.status == "Online")
        {
            return Ok(Outcome::Failed(format!(
                "{} is on {}, which is not Online",
                r.name, inst.location
            )));
        }
        let Some(now) = (match provider.instance(&r.project, &r.name).await {
            Ok(s) => s,
            Err(e) => return Ok(Outcome::Failed(e.to_string())),
        }) else {
            continue;
        };
        if !now.managed {
            apelora_metrics::RECOVERIES.inc(&["failed"]);
            return Ok(Outcome::Rejected(format!(
                "{} was not created by Apelora",
                r.name
            )));
        }
        // Stopped through Apelora before its member failed: it is off the failed member now,
        // and stays stopped until someone starts it (the supervisor's rule for replicas).
        let left_stopped = now.status != "Running"
            && apelora_persistence::last_lifecycle_job(pool, &r.project, &r.name)
                .await?
                .as_deref()
                == Some("instance.stop");
        if now.status != "Running" && !left_stopped {
            let what = format!("starting {} on {}", r.name, now.location);
            let started = match provider
                .change_state(&r.project, &r.name, InstanceAction::Start, false)
                .await
            {
                Ok(op) => wait(pool, provider, job, worker, &op, &what).await?,
                Err(e) => Err(format!("{what}: {e}")),
            };
            if let Err(e) = started {
                // Each member's sanlock judges the failed host dead from its own last reading
                // of that host's lease, so the member that starts the instance may still see it
                // alive a few seconds after the member that fenced it (REAL INCUS TESTED: 7 s).
                // The lock layer refuses until then: wait without using up an attempt.
                if let Some(fenced_for) = lock_wait(pool, r.failure, &e).await? {
                    tracing::info!(instance = %id, member = %now.location, fenced_for, "recovery: the shared storage lock is still held for the failed member as this member sees it; waiting");
                    return Ok(Outcome::Waiting(5));
                }
                return Ok(Outcome::Failed(e));
            }
            continue;
        }
        let failure = store::failure(pool, r.failure).await?;
        let since = failure
            .as_ref()
            .map(|f| (OffsetDateTime::now_utc() - f.detected_at).whole_seconds());
        let evidence = failure.and_then(|f| f.fence_evidence);
        let mut detail = json!({ "application": r.application, "module": r.module, "failure": r.failure, "from": r.failed_member,
            "to": now.location, "running": !left_stopped, "secondsSinceDetected": since, "evidence": evidence, "jobId": job.id });
        if left_stopped {
            detail["leftStopped"] =
                json!("it was stopped through Apelora (its last lifecycle job is instance.stop)");
        }
        apelora_persistence::audit(
            pool,
            "worker",
            "application.instance.recovered",
            &id,
            &detail,
        )
        .await?;
        apelora_metrics::RECOVERIES.inc(&["succeeded"]);
        if left_stopped {
            tracing::info!(instance = %id, from = %r.failed_member, to = %now.location, seconds_since_detected = ?since, "recovery: moved to another member and left stopped; it was stopped through Apelora before its member failed");
        } else {
            tracing::info!(instance = %id, from = %r.failed_member, to = %now.location, seconds_since_detected = ?since, "recovery: running on another member");
        }
        return Ok(Outcome::Succeeded);
    }
    Ok(Outcome::Failed(format!(
        "recovering {} did not finish in 6 steps",
        r.name
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::supervisor::Supervisor;
    use apelora_domain::StoragePool;
    use apelora_incus_adapter::MockIncus;
    use apelora_persistence::{enqueue_job, get_job, recent_audit, recent_jobs};
    use std::sync::{Arc, Mutex};

    const PROJECT: &str = "apelora";

    type Readings = Arc<Mutex<BTreeMap<String, Result<String, String>>>>;

    /// What each member's sanlock prints: its own host id (member n = host n) and every host's
    /// state, generation 1.
    fn set_readings(r: &Readings, states: [&str; 3]) {
        let hosts: String = states
            .iter()
            .enumerate()
            .map(|(i, s)| format!("h {} gen 1 timestamp 100 {s}\n", i + 1))
            .collect();
        let mut map = r.lock().expect("lock");
        for n in 1..=3 {
            map.insert(
                format!("mock-member-0{n}"),
                Ok(format!("s lvm_apelora-shared:{n}:/dev/mapper/x:0\n{hosts}")),
            );
        }
    }

    fn set_member(mock: &MockIncus, name: &str, status: &str) {
        let mut members = mock.members.lock().unwrap_or_else(|e| e.into_inner());
        let m = members.iter_mut().find(|m| m.name == name).expect("member");
        m.status = status.into();
        m.message = if status == "Offline" {
            "No heartbeat for 30s (2026-10-21 14:02:03 +0000)".into()
        } else {
            "Fully operational".into()
        };
    }

    async fn drain(pool: &Pool, provider: &Provider) {
        while crate::run_once(pool, provider, "test").await.expect("run") {}
    }

    /// `shop`: `db` (stateful, everything on the shared pool) and `files` (stateful, data on
    /// the member-local pool), both deployed and recorded; they land on mock-member-01.
    async fn deploy(pool: &Pool, provider: &Provider) {
        let app = apelora_persistence::ensure_application(pool, "shop")
            .await
            .expect("app");
        let desired = json!([
            { "module": "db", "availability": "stateful", "spec": { "project": "", "name": "", "kind": "container", "start": true,
              "source": { "protocol": "simplestreams", "server": "https://images.example", "alias": "debian/13" }, "rootPool": "shared",
              "volumes": [{ "name": "data", "sizeMib": 256, "path": "/data", "class": "data-replicated", "pool": "shared" }] } },
            { "module": "files", "availability": "stateful", "spec": { "project": "", "name": "", "kind": "container", "start": true,
              "source": { "protocol": "simplestreams", "server": "https://images.example", "alias": "debian/13" },
              "volumes": [{ "name": "data", "sizeMib": 256, "path": "/data", "pool": "mock-local" }] } }
        ]);
        let modules: Vec<DesiredModule> = serde_json::from_value(desired.clone()).expect("desired");
        for m in &modules {
            let spec = apelora_domain::plan::deploy_spec("shop", PROJECT, m, 1, None);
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
        apelora_persistence::record_deployment(
            pool,
            &apelora_persistence::NewDeployment {
                application_id: app.id,
                project: PROJECT,
                revision: 1,
                desired: &desired,
                connections: None,
                uplink: None,
                service_range: None,
                published: None,
            },
        )
        .await
        .expect("record");
        drain(pool, provider).await;
        for j in recent_jobs(pool, 20).await.expect("jobs") {
            let j = get_job(pool, j.id).await.expect("job");
            assert_eq!(j.status, "succeeded", "{} {:?}", j.kind, j.last_error);
        }
    }

    fn mock_with_shared_pool() -> MockIncus {
        let mut mock = MockIncus::default();
        mock.pools.push(StoragePool {
            name: "shared".into(),
            driver: "lvmcluster".into(),
            status: "Created".into(),
            description: "mock data".into(),
            locations: Vec::new(),
        });
        mock
    }

    fn located(provider: &Provider, name: &str) -> (String, String) {
        let Provider::Mock(m) = provider else {
            unreachable!()
        };
        let all = m.instances.lock().expect("lock");
        let i = all.iter().find(|i| i.instance.name == name).expect(name);
        (i.instance.location.clone(), i.instance.status.clone())
    }

    fn reason(f: &store::FailureRecord) -> String {
        f.fencing.as_ref().expect("state")["reason"]
            .as_str()
            .expect("reason")
            .to_owned()
    }

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn shared_storage_restarts_elsewhere_only_after_the_lease_is_dead(pool: Pool) {
        let mock = mock_with_shared_pool();
        let provider = Provider::Mock(mock.clone());
        deploy(&pool, &provider).await;
        assert_eq!(located(&provider, "shop-db").0, "mock-member-01");
        let readings: Readings = Arc::default();
        set_readings(&readings, ["LIVE", "LIVE", "LIVE"]);
        let mut s = Supervisor::new(Duration::from_secs(3600))
            .with_recovery(Recovery::new(Probe::Fixed(readings.clone()), None));
        s.pass(&pool, &provider).await.expect("pass");
        assert_eq!(
            store::lock_hosts(&pool).await.expect("hosts").len(),
            3,
            "each member's own lease learned"
        );

        // The member fails; its lease is still renewed, then failing: nothing moves.
        set_member(&mock, "mock-member-01", "Offline");
        for states in [["LIVE", "LIVE", "LIVE"], ["FAIL", "LIVE", "LIVE"]] {
            set_readings(&readings, states);
            assert_eq!(
                s.pass(&pool, &provider).await.expect("pass"),
                Vec::<String>::new()
            );
        }
        let open = store::open_failures(&pool).await.expect("open");
        assert_eq!(open.len(), 1);
        let f = &open[0];
        assert!(f.fenced_at.is_none());
        assert_eq!(
            f.waiting_instances, 1,
            "db waits for fencing; files waits for its member"
        );
        assert_eq!(f.fencing.as_ref().expect("state")["condition"], "waiting");
        assert!(reason(f).contains("FAIL"), "{}", reason(f));
        assert!(f.last_heartbeat.is_some(), "Incus's last heartbeat is kept");
        assert_eq!(
            located(&provider, "shop-db"),
            ("mock-member-01".into(), "Running".into())
        );

        // The lease is dead: fenced, decided once, one job. The member it restarts on still sees
        // the lock held twice (its own sanlock has not judged the host dead yet): it waits.
        mock.lock_refusals
            .lock()
            .expect("lock")
            .insert("shop-db".into(), 2);
        set_readings(&readings, ["DEAD", "LIVE", "LIVE"]);
        assert_eq!(
            s.pass(&pool, &provider).await.expect("pass"),
            vec!["shop-db".to_owned()]
        );
        assert_eq!(
            s.pass(&pool, &provider).await.expect("pass"),
            Vec::<String>::new(),
            "not twice"
        );
        let f = store::open_failures(&pool).await.expect("open").remove(0);
        assert!(f.fenced_at.is_some() && f.decided_at.is_some());
        assert_eq!(
            f.fence_evidence.as_ref().expect("evidence")["kind"],
            "storage-lease"
        );
        let decision = f.decision.expect("decision");
        let action = |n: &str| {
            decision
                .as_array()
                .expect("items")
                .iter()
                .find(|i| i["instance"] == n)
                .expect(n)["action"]
                .clone()
        };
        assert_eq!(action("shop-db"), "restart");
        assert_eq!(action("shop-files"), "wait");
        // Waiting runs again after 5 s: let it run now.
        for _ in 0..3 {
            drain(&pool, &provider).await;
            sqlx::query("UPDATE jobs SET run_after = now() WHERE status = 'pending'")
                .execute(&pool)
                .await
                .expect("due now");
        }
        drain(&pool, &provider).await;
        let jobs: Vec<_> = recent_jobs(&pool, 20)
            .await
            .expect("jobs")
            .into_iter()
            .filter(|j| j.kind == "instance.recover")
            .collect();
        assert_eq!(jobs.len(), 1);
        let j = get_job(&pool, jobs[0].id).await.expect("job");
        assert_eq!(j.status, "succeeded", "{:?}", j.last_error);
        assert_eq!(
            (j.incus_operations.len(), j.attempts),
            (2, 1),
            "relink and start are recorded; waiting for the lock used up no attempt: {:?}",
            j.incus_operations
        );
        // mock-member-02 holds two seed instances, mock-member-03 one.
        assert_eq!(
            located(&provider, "shop-db"),
            ("mock-member-03".into(), "Running".into())
        );
        assert_eq!(
            located(&provider, "shop-files").0,
            "mock-member-01",
            "member-local data waits"
        );
        let audit = recent_audit(&pool, 30).await.expect("audit");
        for action in [
            "cluster.member.failed",
            "cluster.member.fenced",
            "cluster.member.recovery.decided",
            "application.instance.recover",
            "application.instance.recovered",
        ] {
            assert_eq!(
                audit.iter().filter(|e| e.action == action).count(),
                1,
                "{action}"
            );
        }

        // The member returns: the failure is closed.
        set_member(&mock, "mock-member-01", "Online");
        set_readings(&readings, ["LIVE", "LIVE", "LIVE"]);
        s.pass(&pool, &provider).await.expect("pass");
        assert!(store::open_failures(&pool).await.expect("open").is_empty());
    }

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn without_a_dead_lease_only_a_confirmation_fences_and_a_returned_member_keeps_its_instance(
        pool: Pool,
    ) {
        let mock = mock_with_shared_pool();
        let provider = Provider::Mock(mock.clone());
        deploy(&pool, &provider).await;
        // No probe: the failure waits for a person.
        let mut s = Supervisor::new(Duration::from_secs(3600));
        set_member(&mock, "mock-member-01", "Offline");
        assert_eq!(
            s.pass(&pool, &provider).await.expect("pass"),
            Vec::<String>::new()
        );
        let f = store::open_failures(&pool).await.expect("open").remove(0);
        assert!(reason(&f).contains("APELORA_FENCE_PROBE"), "{}", reason(&f));

        let mut c = pool.acquire().await.expect("conn");
        store::confirm_powered_off(&mut c, "mock-member-01", "user:ana")
            .await
            .expect("confirm");
        assert_eq!(
            s.pass(&pool, &provider).await.expect("pass"),
            vec!["shop-db".to_owned()]
        );
        let f = store::open_failures(&pool).await.expect("open").remove(0);
        assert_eq!(
            f.fence_evidence.expect("evidence")["confirmedBy"],
            "user:ana"
        );

        // The member came back before the job ran: nothing changes, it runs where it was.
        set_member(&mock, "mock-member-01", "Online");
        s.pass(&pool, &provider).await.expect("pass");
        drain(&pool, &provider).await;
        let j = recent_jobs(&pool, 20)
            .await
            .expect("jobs")
            .into_iter()
            .find(|j| j.kind == "instance.recover")
            .expect("job");
        let j = get_job(&pool, j.id).await.expect("job");
        assert_eq!(j.status, "failed");
        assert!(
            j.last_error
                .unwrap_or_default()
                .contains("nothing was changed")
        );
        assert_eq!(
            located(&provider, "shop-db"),
            ("mock-member-01".into(), "Running".into())
        );
    }

    /// Seen on the lab: the storage network was away for 80 s, the server gave up its lease and
    /// did not take it again when the storage was back.
    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn an_online_member_that_lost_its_storage_lease_is_known_until_it_has_one_again(
        pool: Pool,
    ) {
        let mock = mock_with_shared_pool();
        let provider = Provider::Mock(mock.clone());
        let readings: Readings = Arc::default();
        let put = |member: &str, text: Result<&str, &str>| {
            readings.lock().expect("lock").insert(
                member.into(),
                text.map(str::to_owned).map_err(str::to_owned),
            );
        };
        set_readings(&readings, ["LIVE", "LIVE", "LIVE"]);
        // It never had a lease: it may not use the shared pool at all.
        put("mock-member-02", Ok(""));
        let mut r = Recovery::new(Probe::Fixed(readings.clone()), None);
        let members = provider.cluster_members().await.expect("members");
        r.read_leases(&pool, None, &members, true)
            .await
            .expect("read");
        assert_eq!(store::leases_lost(&pool).await.expect("lost"), vec![]);

        put("mock-member-03", Ok(""));
        // A probe that fails says nothing about the lease.
        put("mock-member-01", Err("connection refused"));
        r.read_leases(&pool, None, &members, true)
            .await
            .expect("read");
        let lost = store::leases_lost(&pool).await.expect("lost");
        assert_eq!(
            lost.iter().map(|(m, _)| m.as_str()).collect::<Vec<_>>(),
            ["mock-member-03"]
        );
        // It keeps counting from the first time it was seen.
        sqlx::query("UPDATE member_lock_hosts SET lost_at = lost_at - interval '1 hour'")
            .execute(&pool)
            .await
            .expect("age");
        r.read_leases(&pool, None, &members, true)
            .await
            .expect("read");
        assert!(store::leases_lost(&pool).await.expect("lost")[0].1 >= 3600.0);

        // Nobody looks any more (its probe is off, or it went Offline): it is not said for ever.
        sqlx::query("UPDATE member_lock_hosts SET lost_seen_at = lost_seen_at - interval '6 min'")
            .execute(&pool)
            .await
            .expect("age");
        assert_eq!(store::leases_lost(&pool).await.expect("lost"), vec![]);

        // Taken again, with the same number and generation.
        set_readings(&readings, ["LIVE", "LIVE", "LIVE"]);
        r.read_leases(&pool, None, &members, true)
            .await
            .expect("read");
        let hosts = store::lock_hosts(&pool).await.expect("hosts");
        assert!(hosts.iter().all(|h| h.lost_at.is_none()), "{hosts:?}");
    }

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_module_on_shared_storage_never_restarts_on_a_member_that_lost_its_lease(pool: Pool) {
        let mock = mock_with_shared_pool();
        let provider = Provider::Mock(mock.clone());
        deploy(&pool, &provider).await;
        let readings: Readings = Arc::default();
        set_readings(&readings, ["LIVE", "LIVE", "LIVE"]);
        let mut s = Supervisor::new(Duration::from_secs(3600))
            .with_recovery(Recovery::new(Probe::Fixed(readings.clone()), None));
        s.pass(&pool, &provider).await.expect("learn");
        set_member(&mock, "mock-member-01", "Offline");
        set_readings(&readings, ["DEAD", "LIVE", "LIVE"]);
        // The member it would restart on otherwise (see the test above).
        readings
            .lock()
            .expect("lock")
            .insert("mock-member-03".into(), Ok(String::new()));
        assert_eq!(
            s.pass(&pool, &provider).await.expect("pass"),
            vec!["shop-db".to_owned()]
        );
        drain(&pool, &provider).await;
        assert_eq!(
            located(&provider, "shop-db"),
            ("mock-member-02".into(), "Running".into())
        );
    }

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_lease_of_another_generation_does_not_fence(pool: Pool) {
        let mock = mock_with_shared_pool();
        let provider = Provider::Mock(mock.clone());
        deploy(&pool, &provider).await;
        let readings: Readings = Arc::default();
        set_readings(&readings, ["LIVE", "LIVE", "LIVE"]);
        let mut s = Supervisor::new(Duration::from_secs(3600))
            .with_recovery(Recovery::new(Probe::Fixed(readings.clone()), None));
        s.pass(&pool, &provider).await.expect("learn");
        set_member(&mock, "mock-member-01", "Offline");
        let text = "s lvm_apelora-shared:2:/dev/x:0\nh 1 gen 2 timestamp 1 DEAD\nh 2 gen 1 timestamp 1 LIVE\n";
        readings
            .lock()
            .expect("lock")
            .insert("mock-member-02".into(), Ok(text.into()));
        readings
            .lock()
            .expect("lock")
            .insert("mock-member-03".into(), Err("connection refused".into()));
        assert_eq!(
            s.pass(&pool, &provider).await.expect("pass"),
            Vec::<String>::new()
        );
        let f = store::open_failures(&pool).await.expect("open").remove(0);
        assert!(f.fenced_at.is_none());
        assert!(reason(&f).contains("generation"), "{}", reason(&f));
        assert_eq!(located(&provider, "shop-db").0, "mock-member-01");
    }

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn the_mock_refuses_to_relink_member_local_storage_like_incus(pool: Pool) {
        let mock = mock_with_shared_pool();
        let provider = Provider::Mock(mock.clone());
        deploy(&pool, &provider).await;
        set_member(&mock, "mock-member-01", "Offline");
        let refused = provider
            .move_instance(PROJECT, "shop-files", "mock-member-02", false)
            .await;
        assert!(
            matches!(
                refused,
                Err(apelora_incus_adapter::AdapterError::Api { status: 500, .. })
            ),
            "{refused:?}"
        );
        provider
            .move_instance(PROJECT, "shop-db", "mock-member-02", false)
            .await
            .expect("relinked");
        assert_eq!(
            located(&provider, "shop-db"),
            ("mock-member-02".into(), "Stopped".into())
        );
    }

    type FixedBmc = Arc<
        Mutex<(
            BTreeMap<String, crate::bmc::FixedMember>,
            crate::bmc::FixedCalls,
        )>,
    >;

    fn fixed_bmc(members: &[(&str, bool)]) -> (Bmc, FixedBmc) {
        let shared: FixedBmc = Arc::new(Mutex::new((
            members
                .iter()
                .map(|(m, on)| {
                    (
                        (*m).to_owned(),
                        crate::bmc::FixedMember {
                            on: *on,
                            refuse: None,
                            stays_on: false,
                        },
                    )
                })
                .collect(),
            Vec::new(),
        )));
        (Bmc::Fixed(shared.clone()), shared)
    }

    fn asked(f: &FixedBmc, what: &str) -> usize {
        f.lock()
            .expect("lock")
            .1
            .iter()
            .filter(|(w, _)| w == what)
            .count()
    }

    async fn power_off_outcomes(pool: &Pool) -> Vec<String> {
        sqlx::query_scalar("SELECT outcome FROM audit_events WHERE action = 'cluster.member.power_off' ORDER BY id")
            .fetch_all(pool)
            .await
            .expect("audit")
    }

    async fn age(pool: &Pool) {
        sqlx::query("UPDATE member_failures SET detected_at = now() - interval '60 seconds'")
            .execute(pool)
            .await
            .expect("age");
    }

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_failed_member_is_switched_off_through_its_bmc_and_fenced_without_any_lease_probe(
        pool: Pool,
    ) {
        let mock = mock_with_shared_pool();
        let provider = Provider::Mock(mock.clone());
        deploy(&pool, &provider).await;
        let (bmc, fixed) = fixed_bmc(&[("mock-member-01", true)]);
        let mut s = Supervisor::new(Duration::from_secs(3600))
            .with_recovery(Recovery::new(Probe::Off, None).with_bmc(bmc, 30));
        set_member(&mock, "mock-member-01", "Offline");

        // Just failed: Incus may only be slow; nothing is sent, nothing is fenced.
        assert!(s.pass(&pool, &provider).await.expect("pass").is_empty());
        assert_eq!(asked(&fixed, "off"), 0);
        assert!(
            store::open_failures(&pool).await.expect("open")[0]
                .fenced_at
                .is_none()
        );

        // Offline for a minute: switched off, the state read back, fenced, one recovery job.
        age(&pool).await;
        assert_eq!(
            s.pass(&pool, &provider).await.expect("pass"),
            vec!["shop-db".to_owned()]
        );
        assert_eq!(asked(&fixed, "off"), 1);
        let f = store::open_failures(&pool).await.expect("open").remove(0);
        assert!(f.fenced_at.is_some() && f.power_off_at.is_some());
        let e = f.fence_evidence.as_ref().expect("evidence");
        assert_eq!(
            (e["kind"].as_str(), e["provider"].as_str()),
            (Some("power-off"), Some("fixed"))
        );
        assert!(
            e["summary"]
                .as_str()
                .unwrap_or_default()
                .contains("after switching it off"),
            "{e}"
        );
        assert_eq!(
            f.power_off_result.as_ref().expect("result")["switchedOff"],
            true
        );
        // Not again: the failure is fenced and decided.
        assert!(s.pass(&pool, &provider).await.expect("pass").is_empty());
        assert_eq!(asked(&fixed, "off"), 1);
        assert_eq!(power_off_outcomes(&pool).await, vec!["success".to_owned()]);
    }

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_member_its_bmc_already_reports_off_is_fenced_at_once_without_sending_anything(
        pool: Pool,
    ) {
        let mock = mock_with_shared_pool();
        let provider = Provider::Mock(mock.clone());
        deploy(&pool, &provider).await;
        let (bmc, fixed) = fixed_bmc(&[("mock-member-01", false)]);
        let mut s = Supervisor::new(Duration::from_secs(3600))
            .with_recovery(Recovery::new(Probe::Off, None).with_bmc(bmc, 30));
        set_member(&mock, "mock-member-01", "Offline");
        assert_eq!(
            s.pass(&pool, &provider).await.expect("pass"),
            vec!["shop-db".to_owned()]
        );
        assert_eq!(asked(&fixed, "off"), 0);
        let f = store::open_failures(&pool).await.expect("open").remove(0);
        let e = f.fence_evidence.as_ref().expect("evidence");
        assert_eq!(e["kind"], "power-off");
        assert!(
            e["summary"]
                .as_str()
                .unwrap_or_default()
                .contains("already off"),
            "{e}"
        );
    }

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_guard_holds_the_power_off_back_and_says_so_once(pool: Pool) {
        let mock = mock_with_shared_pool();
        let provider = Provider::Mock(mock.clone());
        deploy(&pool, &provider).await;
        let (bmc, fixed) = fixed_bmc(&[("mock-member-01", true), ("mock-member-02", true)]);
        let mut s = Supervisor::new(Duration::from_secs(3600))
            .with_recovery(Recovery::new(Probe::Off, None).with_bmc(bmc, 30));
        // Two of three members Offline: more likely the control plane's own network.
        set_member(&mock, "mock-member-01", "Offline");
        set_member(&mock, "mock-member-02", "Offline");
        s.pass(&pool, &provider).await.expect("pass");
        age(&pool).await;
        for _ in 0..3 {
            assert!(s.pass(&pool, &provider).await.expect("pass").is_empty());
        }
        assert_eq!(asked(&fixed, "off"), 0, "nothing was switched off");
        assert!(
            store::open_failures(&pool)
                .await
                .expect("open")
                .iter()
                .all(|f| f.fenced_at.is_none())
        );
        assert_eq!(
            power_off_outcomes(&pool).await,
            vec!["denied".to_owned(), "denied".to_owned()],
            "once per member, not once per pass"
        );
    }

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_power_off_that_fails_fences_nothing_and_is_not_repeated_within_the_cooldown(
        pool: Pool,
    ) {
        let mock = mock_with_shared_pool();
        let provider = Provider::Mock(mock.clone());
        deploy(&pool, &provider).await;
        let (bmc, fixed) = fixed_bmc(&[("mock-member-01", true)]);
        fixed
            .lock()
            .expect("lock")
            .0
            .get_mut("mock-member-01")
            .expect("member")
            .refuse = Some("the BMC answered 500".into());
        let mut s = Supervisor::new(Duration::from_secs(3600))
            .with_recovery(Recovery::new(Probe::Off, None).with_bmc(bmc, 30));
        set_member(&mock, "mock-member-01", "Offline");
        s.pass(&pool, &provider).await.expect("pass");
        age(&pool).await;
        for _ in 0..3 {
            assert!(s.pass(&pool, &provider).await.expect("pass").is_empty());
        }
        assert_eq!(
            asked(&fixed, "off"),
            1,
            "one attempt; the cooldown holds the rest back"
        );
        let f = store::open_failures(&pool).await.expect("open").remove(0);
        assert!(f.fenced_at.is_none());
        assert!(
            f.power_off_result.as_ref().expect("result")["error"]
                .as_str()
                .unwrap_or_default()
                .contains("500")
        );
        assert_eq!(
            power_off_outcomes(&pool).await,
            vec!["failed".to_owned(), "denied".to_owned()],
            "the failed attempt, then the cooldown said once"
        );
        // A person's confirmation still fences it.
        let mut tx = apelora_persistence::begin(&pool).await.expect("tx");
        store::confirm_powered_off(&mut tx, "mock-member-01", "user:ada")
            .await
            .expect("confirm");
        tx.commit().await.expect("commit");
        assert_eq!(
            s.pass(&pool, &provider).await.expect("pass"),
            vec!["shop-db".to_owned()]
        );
        assert_eq!(
            store::open_failures(&pool).await.expect("open")[0]
                .fence_evidence
                .as_ref()
                .expect("e")["kind"],
            "confirmed"
        );
    }

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_second_member_is_not_switched_off_while_the_first_is_still_down(pool: Pool) {
        let mock = mock_with_shared_pool();
        let provider = Provider::Mock(mock.clone());
        deploy(&pool, &provider).await;
        let (bmc, fixed) = fixed_bmc(&[
            ("mock-member-01", true),
            ("mock-member-02", true),
            ("mock-member-03", true),
        ]);
        // Five members would be needed to let a second one fail without reaching half: use the
        // order of events instead. Member 1 fails and is switched off.
        let mut s = Supervisor::new(Duration::from_secs(3600))
            .with_recovery(Recovery::new(Probe::Off, None).with_bmc(bmc, 30));
        set_member(&mock, "mock-member-01", "Offline");
        s.pass(&pool, &provider).await.expect("pass");
        age(&pool).await;
        s.pass(&pool, &provider).await.expect("pass");
        assert_eq!(asked(&fixed, "off"), 1);
        // Member 2 now also fails (2 of 3: the half rule refuses first, and so would the
        // one-at-a-time rule). Either way it is not switched off.
        set_member(&mock, "mock-member-02", "Offline");
        s.pass(&pool, &provider).await.expect("pass");
        age(&pool).await;
        s.pass(&pool, &provider).await.expect("pass");
        assert_eq!(asked(&fixed, "off"), 1, "still only the first");
        assert!(
            store::others_powered_off(&pool, "mock-member-02")
                .await
                .expect("count")
                >= 1
        );
    }

    /// Incus's Offline message, with `at` as the time it last heard the member.
    fn offline_message(at: OffsetDateTime) -> String {
        format!(
            "No heartbeat for 30s ({:04}-{:02}-{:02} {:02}:{:02}:{:02} +0000)",
            at.year(),
            u8::from(at.month()),
            at.day(),
            at.hour(),
            at.minute(),
            at.second()
        )
    }

    fn set_message(mock: &MockIncus, name: &str, message: &str) {
        let mut members = mock.members.lock().unwrap_or_else(|e| e.into_inner());
        let m = members.iter_mut().find(|m| m.name == name).expect("member");
        m.message = message.into();
    }

    /// The `instance.recover` jobs, oldest first.
    async fn recover_jobs(pool: &Pool) -> Vec<apelora_persistence::JobView> {
        let mut jobs: Vec<_> = recent_jobs(pool, 50)
            .await
            .expect("jobs")
            .into_iter()
            .filter(|j| j.kind == "instance.recover")
            .collect();
        jobs.sort_by_key(|j| j.created_at);
        jobs
    }

    async fn due_now(pool: &Pool) {
        sqlx::query("UPDATE jobs SET run_after = now() WHERE status = 'pending'")
            .execute(pool)
            .await
            .expect("due now");
    }

    async fn fenced_ago(pool: &Pool, secs: i64) {
        sqlx::query("UPDATE member_failures SET fenced_at = now() - make_interval(secs => $1)")
            .bind(secs as f64)
            .execute(pool)
            .await
            .expect("fenced earlier");
    }

    /// `mock-member-01` fails, a person confirms that it is off and a pass fences it: one
    /// `instance.recover` job for `shop-db` is queued. Returns the failure.
    async fn fail_confirm_and_fence(
        pool: &Pool,
        mock: &MockIncus,
        provider: &Provider,
        s: &mut Supervisor,
    ) -> store::FailureRecord {
        set_member(mock, "mock-member-01", "Offline");
        assert!(s.pass(pool, provider).await.expect("pass").is_empty());
        let mut c = pool.acquire().await.expect("conn");
        store::confirm_powered_off(&mut c, "mock-member-01", "user:ana")
            .await
            .expect("confirm");
        assert_eq!(
            s.pass(pool, provider).await.expect("pass"),
            vec!["shop-db".to_owned()]
        );
        let f = store::open_failures(pool).await.expect("open").remove(0);
        assert!(f.fenced_at.is_some());
        f
    }

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_member_heard_again_between_two_passes_loses_its_fence_and_starts_a_new_failure(
        pool: Pool,
    ) {
        let mock = mock_with_shared_pool();
        let provider = Provider::Mock(mock.clone());
        deploy(&pool, &provider).await;
        let mut s = Supervisor::new(Duration::from_secs(3600));
        let old = fail_confirm_and_fence(&pool, &mock, &provider, &mut s).await;

        // It joined again and dropped off again, and no pass saw it Online: only the time Incus
        // last heard it tells. The confirmation was about the server before that.
        set_message(
            &mock,
            "mock-member-01",
            "No heartbeat for 30s (2026-10-21 14:09:00 +0000)",
        );
        assert_eq!(
            s.pass(&pool, &provider).await.expect("pass"),
            Vec::<String>::new(),
            "nothing is queued for the new failure"
        );
        let closed = store::failure(&pool, old.id)
            .await
            .expect("read")
            .expect("old");
        assert!(closed.resolved_at.is_some(), "the old failure is closed");
        let open = store::open_failures(&pool).await.expect("open");
        assert_eq!(open.len(), 1);
        let new = &open[0];
        assert_ne!(new.id, old.id);
        assert!(new.fenced_at.is_none() && new.confirmed_by.is_none() && new.decided_at.is_none());
        assert_eq!(
            new.last_heartbeat.map(|t| t.unix_timestamp()),
            fencing::last_heartbeat("(2026-10-21 14:09:00 +0000)")
        );
        assert_eq!(new.fencing.as_ref().expect("state")["condition"], "waiting");
        assert_eq!(recover_jobs(&pool).await.len(), 1, "only the old one");
        let audit = recent_audit(&pool, 30).await.expect("audit");
        let resolved: Vec<_> = audit
            .iter()
            .filter(|e| e.action == "cluster.member.failure.resolved")
            .collect();
        assert_eq!(resolved.len(), 1);
        assert_eq!(resolved[0].detail["failure"], json!(old.id));
        assert_eq!(resolved[0].detail["fenced"], true);
        assert!(
            resolved[0].detail["reason"]
                .as_str()
                .unwrap_or_default()
                .contains("heard again"),
            "{}",
            resolved[0].detail
        );
        assert_eq!(
            audit
                .iter()
                .filter(|e| e.action == "cluster.member.failed")
                .count(),
            2
        );

        // The job of the old failure changes nothing, and the next pass opens nothing more.
        drain(&pool, &provider).await;
        assert!(s.pass(&pool, &provider).await.expect("pass").is_empty());
        assert_eq!(
            store::open_failures(&pool).await.expect("open")[0].id,
            new.id
        );
        let jobs = recover_jobs(&pool).await;
        assert_eq!((jobs.len(), jobs[0].status.as_str()), (1, "failed"));
        assert_eq!(
            located(&provider, "shop-db"),
            ("mock-member-01".into(), "Running".into())
        );
    }

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_recovery_queued_before_the_member_was_heard_again_is_refused_and_moves_nothing(
        pool: Pool,
    ) {
        let mock = mock_with_shared_pool();
        let provider = Provider::Mock(mock.clone());
        deploy(&pool, &provider).await;
        let mut s = Supervisor::new(Duration::from_secs(3600));
        let f = fail_confirm_and_fence(&pool, &mock, &provider, &mut s).await;

        // No pass in between: the failure is still open and fenced when the job runs.
        set_message(
            &mock,
            "mock-member-01",
            "No heartbeat for 30s (2026-10-21 14:09:00 +0000)",
        );
        drain(&pool, &provider).await;
        let open = store::open_failures(&pool).await.expect("open");
        assert_eq!((open.len(), open[0].id), (1, f.id));
        assert!(open[0].fenced_at.is_some());
        let jobs = recover_jobs(&pool).await;
        assert_eq!(jobs.len(), 1);
        assert_eq!(
            (jobs[0].status.as_str(), jobs[0].attempts),
            ("failed", 1),
            "refused at once"
        );
        let error = jobs[0].last_error.clone().unwrap_or_default();
        assert!(
            error.contains("heard") && error.contains("nothing was changed"),
            "{error}"
        );
        assert!(jobs[0].incus_operations.is_empty(), "nothing was sent");
        assert_eq!(
            located(&provider, "shop-db"),
            ("mock-member-01".into(), "Running".into())
        );
    }

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_member_that_stays_offline_with_the_same_heartbeat_keeps_its_fence(pool: Pool) {
        let mock = mock_with_shared_pool();
        let provider = Provider::Mock(mock.clone());
        deploy(&pool, &provider).await;
        let mut s = Supervisor::new(Duration::from_secs(3600));
        let f = fail_confirm_and_fence(&pool, &mock, &provider, &mut s).await;

        // Incus counts on ("for 30s", "for 1m30s"); the time it last heard the member stays.
        set_message(
            &mock,
            "mock-member-01",
            "No heartbeat for 1m30s (2026-10-21 14:02:03 +0000)",
        );
        for _ in 0..2 {
            assert!(s.pass(&pool, &provider).await.expect("pass").is_empty());
        }
        let open = store::open_failures(&pool).await.expect("open");
        assert_eq!((open.len(), open[0].id), (1, f.id));
        assert_eq!(open[0].fenced_at, f.fenced_at);
        drain(&pool, &provider).await;
        let jobs = recover_jobs(&pool).await;
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].status, "succeeded", "{:?}", jobs[0].last_error);
        assert_eq!(
            located(&provider, "shop-db"),
            ("mock-member-03".into(), "Running".into())
        );
        let audit = recent_audit(&pool, 30).await.expect("audit");
        assert!(
            !audit
                .iter()
                .any(|e| e.action == "cluster.member.failure.resolved")
        );
    }

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_confirmation_that_opened_the_failure_holds_until_the_member_is_heard_after_it(
        pool: Pool,
    ) {
        let mock = mock_with_shared_pool();
        let provider = Provider::Mock(mock.clone());
        deploy(&pool, &provider).await;
        let mut s = Supervisor::new(Duration::from_secs(3600));
        // The person is faster than the supervisor: the confirmation opens the failure, with no
        // heartbeat recorded.
        set_member(&mock, "mock-member-01", "Offline");
        let mut c = pool.acquire().await.expect("conn");
        let confirmed = store::confirm_powered_off(&mut c, "mock-member-01", "user:ana")
            .await
            .expect("confirm");
        assert!(confirmed.last_heartbeat.is_none());
        // Incus last heard the member before the failure was opened: the same failure, fenced.
        set_message(
            &mock,
            "mock-member-01",
            &offline_message(confirmed.detected_at - Duration::from_secs(25)),
        );
        assert_eq!(
            s.pass(&pool, &provider).await.expect("pass"),
            vec!["shop-db".to_owned()]
        );
        let f = store::open_failures(&pool).await.expect("open").remove(0);
        assert_eq!(f.id, confirmed.id);
        assert!(f.fenced_at.is_some());

        // Heard after the failure was opened: the confirmation is not about this any more.
        set_message(
            &mock,
            "mock-member-01",
            &offline_message(confirmed.detected_at + Duration::from_secs(90)),
        );
        assert!(s.pass(&pool, &provider).await.expect("pass").is_empty());
        let open = store::open_failures(&pool).await.expect("open");
        assert_eq!(open.len(), 1);
        assert_ne!(open[0].id, confirmed.id);
        assert!(open[0].fenced_at.is_none() && open[0].confirmed_by.is_none());
        assert!(open[0].last_heartbeat.is_some());
        drain(&pool, &provider).await;
        assert_eq!(recover_jobs(&pool).await[0].status, "failed");
        assert_eq!(
            located(&provider, "shop-db"),
            ("mock-member-01".into(), "Running".into())
        );
    }

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_lease_reading_from_before_the_member_was_heard_again_does_not_fence_the_new_failure(
        pool: Pool,
    ) {
        let mock = mock_with_shared_pool();
        let provider = Provider::Mock(mock.clone());
        deploy(&pool, &provider).await;
        let readings: Readings = Arc::default();
        set_readings(&readings, ["LIVE", "LIVE", "LIVE"]);
        let mut r = Recovery::new(Probe::Fixed(readings.clone()), None);
        r.pass(&pool, &provider, None).await.expect("learn");
        set_member(&mock, "mock-member-01", "Offline");
        set_readings(&readings, ["FAIL", "LIVE", "LIVE"]);
        assert!(
            r.pass(&pool, &provider, None)
                .await
                .expect("pass")
                .is_empty()
        );
        let old = store::open_failures(&pool).await.expect("open").remove(0);

        // Member 3 read member 1's lease DEAD half a minute ago and has gone Offline itself, so
        // it is not asked again; member 2's probe fails. Member 1 was heard in between.
        let stale = r.readings.get_mut("mock-member-03").expect("reading");
        stale.observed_at = now() - 30;
        for h in &mut stale.lockspace.hosts {
            if h.host_id == 1 {
                h.state = fencing::FenceLeaseState::Dead;
            }
        }
        set_member(&mock, "mock-member-03", "Offline");
        readings
            .lock()
            .expect("lock")
            .insert("mock-member-02".into(), Err("connection refused".into()));
        set_message(
            &mock,
            "mock-member-01",
            "No heartbeat for 30s (2026-10-21 14:09:00 +0000)",
        );
        assert!(
            r.pass(&pool, &provider, None)
                .await
                .expect("pass")
                .is_empty()
        );
        let open = store::open_failures(&pool).await.expect("open");
        let new = open
            .iter()
            .find(|f| f.member == "mock-member-01")
            .expect("new failure");
        assert_ne!(new.id, old.id);
        assert!(
            new.fenced_at.is_none(),
            "a reading taken before it was heard again says nothing about it now: {:?}",
            new.fence_evidence
        );
        assert!(recover_jobs(&pool).await.is_empty());
        assert_eq!(located(&provider, "shop-db").0, "mock-member-01");
    }

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_start_refused_by_the_storage_lock_is_waited_for_until_the_failed_hosts_lease_can_be_dead(
        pool: Pool,
    ) {
        let mock = mock_with_shared_pool();
        let provider = Provider::Mock(mock.clone());
        deploy(&pool, &provider).await;
        let mut s = Supervisor::new(Duration::from_secs(3600));
        fail_confirm_and_fence(&pool, &mock, &provider, &mut s).await;
        // A member that was cut off renewed its lease until it was switched off: the lock layer
        // calls it dead only 140 s after that, which is after the fence.
        fenced_ago(&pool, 130).await;
        mock.lock_refusals
            .lock()
            .expect("lock")
            .insert("shop-db".into(), 1);
        drain(&pool, &provider).await;
        let j = recover_jobs(&pool).await.remove(0);
        assert_eq!(
            (j.status.as_str(), j.attempts, j.last_error.as_deref()),
            ("pending", 0, None),
            "it waits, and the wait uses no attempt"
        );
        assert_eq!(
            located(&provider, "shop-db"),
            ("mock-member-03".into(), "Stopped".into())
        );
        due_now(&pool).await;
        drain(&pool, &provider).await;
        let j = recover_jobs(&pool).await.remove(0);
        assert_eq!(
            (j.status.as_str(), j.attempts),
            ("succeeded", 1),
            "{:?}",
            j.last_error
        );
        assert_eq!(
            located(&provider, "shop-db"),
            ("mock-member-03".into(), "Running".into())
        );
    }

    /// REAL INCUS TESTED (2026-12-24, Incus 7.8): the relink itself was refused three times,
    /// seconds after another member had reported the failed host dead.
    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_move_refused_while_the_storage_may_still_be_in_use_is_waited_for_like_a_refused_start(
        pool: Pool,
    ) {
        let mock = mock_with_shared_pool();
        let provider = Provider::Mock(mock.clone());
        deploy(&pool, &provider).await;
        let mut s = Supervisor::new(Duration::from_secs(3600));
        fail_confirm_and_fence(&pool, &mock, &provider, &mut s).await;
        fenced_ago(&pool, 10).await;
        mock.move_refusals
            .lock()
            .expect("lock")
            .insert("shop-db".into(), 1);
        drain(&pool, &provider).await;
        let j = recover_jobs(&pool).await.remove(0);
        assert_eq!(
            (j.status.as_str(), j.attempts, j.last_error.as_deref()),
            ("pending", 0, None),
            "it waits, and the wait uses no attempt"
        );
        assert_eq!(located(&provider, "shop-db").0, "mock-member-01");
        due_now(&pool).await;
        drain(&pool, &provider).await;
        let j = recover_jobs(&pool).await.remove(0);
        assert_eq!(
            (j.status.as_str(), j.attempts),
            ("succeeded", 1),
            "{:?}",
            j.last_error
        );
        assert_eq!(
            located(&provider, "shop-db"),
            ("mock-member-03".into(), "Running".into())
        );
    }

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_move_still_refused_after_the_lock_wait_uses_an_attempt(pool: Pool) {
        let mock = mock_with_shared_pool();
        let provider = Provider::Mock(mock.clone());
        deploy(&pool, &provider).await;
        let mut s = Supervisor::new(Duration::from_secs(3600));
        fail_confirm_and_fence(&pool, &mock, &provider, &mut s).await;
        fenced_ago(&pool, LOCK_WAIT_SECS + 10).await;
        mock.move_refusals
            .lock()
            .expect("lock")
            .insert("shop-db".into(), 1);
        drain(&pool, &provider).await;
        let j = recover_jobs(&pool).await.remove(0);
        assert_eq!(j.attempts, 1, "{:?}", j.last_error);
        assert!(
            j.last_error
                .as_deref()
                .is_some_and(|e| e.contains("may still be in use by another cluster member")),
            "{:?}",
            j.last_error
        );
    }

    /// Runs the pending jobs until none is left to retry.
    async fn run_out(pool: &Pool, provider: &Provider) {
        for _ in 0..8 {
            drain(pool, provider).await;
            due_now(pool).await;
        }
        drain(pool, provider).await;
    }

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_start_still_refused_after_the_lock_wait_fails_and_uses_its_attempts(pool: Pool) {
        let mock = mock_with_shared_pool();
        let provider = Provider::Mock(mock.clone());
        deploy(&pool, &provider).await;
        let mut s = Supervisor::new(Duration::from_secs(3600));
        fail_confirm_and_fence(&pool, &mock, &provider, &mut s).await;
        // The wait covers the time the lock layer needs, with a margin, and no more.
        const { assert!(LOCK_WAIT_SECS > fencing::HOST_DEAD_SECS && LOCK_WAIT_SECS <= 300) };
        fenced_ago(&pool, LOCK_WAIT_SECS + 10).await;
        mock.lock_refusals
            .lock()
            .expect("lock")
            .insert("shop-db".into(), 99);
        drain(&pool, &provider).await;
        let j = recover_jobs(&pool).await.remove(0);
        assert_eq!((j.status.as_str(), j.attempts), ("pending", 1));
        assert!(
            j.last_error
                .as_deref()
                .unwrap_or_default()
                .contains("locked by other host"),
            "{:?}",
            j.last_error
        );
        run_out(&pool, &provider).await;
        let j = recover_jobs(&pool).await.remove(0);
        assert_eq!((j.status.as_str(), j.attempts), ("failed", j.max_attempts));
        assert_eq!(
            located(&provider, "shop-db"),
            ("mock-member-03".into(), "Stopped".into()),
            "relinked, never started twice"
        );
    }

    async fn failed_long_ago(pool: &Pool) {
        sqlx::query("UPDATE jobs SET updated_at = now() - interval '6 minutes' WHERE kind = 'instance.recover' AND status = 'failed'")
            .execute(pool)
            .await
            .expect("aged");
    }

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_recovery_that_failed_after_the_move_is_queued_again_after_the_back_off_while_the_failure_is_open_and_fenced(
        pool: Pool,
    ) {
        let mock = mock_with_shared_pool();
        let provider = Provider::Mock(mock.clone());
        deploy(&pool, &provider).await;
        let mut s = Supervisor::new(Duration::from_secs(3600));
        let f = fail_confirm_and_fence(&pool, &mock, &provider, &mut s).await;
        fenced_ago(&pool, LOCK_WAIT_SECS + 10).await;
        mock.lock_refusals
            .lock()
            .expect("lock")
            .insert("shop-db".into(), 99);
        run_out(&pool, &provider).await;
        assert_eq!(recover_jobs(&pool).await[0].status, "failed");
        assert_eq!(
            located(&provider, "shop-db"),
            ("mock-member-03".into(), "Stopped".into())
        );

        // Inside the back-off: nothing new.
        assert!(s.pass(&pool, &provider).await.expect("pass").is_empty());
        assert_eq!(recover_jobs(&pool).await.len(), 1);

        // After it: one more job, once, and it finishes the recovery.
        failed_long_ago(&pool).await;
        mock.lock_refusals.lock().expect("lock").clear();
        assert_eq!(
            s.pass(&pool, &provider).await.expect("pass"),
            vec!["shop-db".to_owned()]
        );
        assert!(s.pass(&pool, &provider).await.expect("pass").is_empty());
        let jobs = recover_jobs(&pool).await;
        assert_eq!(jobs.len(), 2);
        assert_eq!(jobs[1].payload["failure"], json!(f.id));
        drain(&pool, &provider).await;
        let jobs = recover_jobs(&pool).await;
        assert_eq!(jobs[1].status, "succeeded", "{:?}", jobs[1].last_error);
        assert_eq!(
            located(&provider, "shop-db"),
            ("mock-member-03".into(), "Running".into())
        );
        let audit = recent_audit(&pool, 40).await.expect("audit");
        let queued: Vec<_> = audit
            .iter()
            .filter(|e| e.action == "application.instance.recover")
            .collect();
        assert_eq!(queued.len(), 2);
        assert_eq!(
            queued[0].detail["retryOf"],
            json!(jobs[0].id),
            "newest first"
        );
        // Running again: nothing more is queued.
        failed_long_ago(&pool).await;
        assert!(s.pass(&pool, &provider).await.expect("pass").is_empty());
        assert_eq!(recover_jobs(&pool).await.len(), 2);
    }

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_recovery_that_failed_before_the_move_is_queued_again_and_checks_the_fence_itself(
        pool: Pool,
    ) {
        let mock = mock_with_shared_pool();
        let provider = Provider::Mock(mock.clone());
        deploy(&pool, &provider).await;
        let mut s = Supervisor::new(Duration::from_secs(3600));
        fail_confirm_and_fence(&pool, &mock, &provider, &mut s).await;
        // No member can take it when the job runs: it fails for good where it is.
        for m in ["mock-member-02", "mock-member-03"] {
            set_member(&mock, m, "Evacuated");
        }
        run_out(&pool, &provider).await;
        let first = recover_jobs(&pool).await.remove(0);
        assert_eq!(first.status, "failed");
        assert!(
            first
                .last_error
                .as_deref()
                .unwrap_or_default()
                .contains("no online member"),
            "{:?}",
            first.last_error
        );
        for m in ["mock-member-02", "mock-member-03"] {
            set_member(&mock, m, "Online");
        }
        assert!(s.pass(&pool, &provider).await.expect("pass").is_empty());
        failed_long_ago(&pool).await;
        assert_eq!(
            s.pass(&pool, &provider).await.expect("pass"),
            vec!["shop-db".to_owned()]
        );
        assert_eq!(recover_jobs(&pool).await.len(), 2);

        // The member is heard again before the second job runs: that job refuses, like the first
        // would have.
        set_message(
            &mock,
            "mock-member-01",
            "No heartbeat for 30s (2026-10-21 14:09:00 +0000)",
        );
        drain(&pool, &provider).await;
        let second = recover_jobs(&pool).await.remove(1);
        assert_eq!(second.status, "failed");
        assert!(
            second
                .last_error
                .as_deref()
                .unwrap_or_default()
                .contains("nothing was changed"),
            "{:?}",
            second.last_error
        );
        assert_eq!(
            located(&provider, "shop-db"),
            ("mock-member-01".into(), "Running".into())
        );
    }

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_failed_recovery_is_not_queued_again_once_cancelled_or_once_the_member_is_back(
        pool: Pool,
    ) {
        let mock = mock_with_shared_pool();
        let provider = Provider::Mock(mock.clone());
        deploy(&pool, &provider).await;
        let mut s = Supervisor::new(Duration::from_secs(3600));
        fail_confirm_and_fence(&pool, &mock, &provider, &mut s).await;
        // A person cancels the job: that stands for the rest of the failure.
        let first = recover_jobs(&pool).await.remove(0);
        apelora_persistence::jobs::request_cancel(&pool, first.id, "user:ana")
            .await
            .expect("cancel");
        assert_eq!(recover_jobs(&pool).await[0].status, "cancelled");
        sqlx::query("UPDATE jobs SET updated_at = now() - interval '6 minutes' WHERE kind = 'instance.recover'")
            .execute(&pool)
            .await
            .expect("aged");
        assert!(s.pass(&pool, &provider).await.expect("pass").is_empty());
        assert_eq!(recover_jobs(&pool).await.len(), 1);

        // A job that failed for good, and the member returns: the failure is closed, so nothing
        // is queued for it any more.
        sqlx::query("UPDATE jobs SET status = 'failed', updated_at = now() - interval '6 minutes' WHERE kind = 'instance.recover'")
            .execute(&pool)
            .await
            .expect("failed");
        set_member(&mock, "mock-member-01", "Online");
        assert!(s.pass(&pool, &provider).await.expect("pass").is_empty());
        assert!(store::open_failures(&pool).await.expect("open").is_empty());
        assert_eq!(recover_jobs(&pool).await.len(), 1);
    }

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_module_stopped_on_purpose_is_moved_off_the_failed_member_and_left_stopped(
        pool: Pool,
    ) {
        let mock = mock_with_shared_pool();
        let provider = Provider::Mock(mock.clone());
        deploy(&pool, &provider).await;
        enqueue_job(
            &pool,
            "instance.stop",
            None,
            &json!({ "project": PROJECT, "name": "shop-db" }),
            None,
        )
        .await
        .expect("stop");
        drain(&pool, &provider).await;
        assert_eq!(
            located(&provider, "shop-db"),
            ("mock-member-01".into(), "Stopped".into())
        );
        let mut s = Supervisor::new(Duration::from_secs(3600));
        fail_confirm_and_fence(&pool, &mock, &provider, &mut s).await;
        drain(&pool, &provider).await;
        let j = recover_jobs(&pool).await.remove(0);
        assert_eq!(j.status, "succeeded", "{:?}", j.last_error);
        assert_eq!(
            j.incus_operations.len(),
            1,
            "the relink only, no start: {:?}",
            j.incus_operations
        );
        assert_eq!(
            located(&provider, "shop-db"),
            ("mock-member-03".into(), "Stopped".into())
        );
        let audit = recent_audit(&pool, 30).await.expect("audit");
        let recovered: Vec<_> = audit
            .iter()
            .filter(|e| e.action == "application.instance.recovered")
            .collect();
        assert_eq!(recovered.len(), 1);
        assert_eq!(
            recovered[0].detail["running"], false,
            "{}",
            recovered[0].detail
        );
        assert_eq!(recovered[0].detail["to"], "mock-member-03");
        assert!(
            recovered[0].detail["leftStopped"]
                .as_str()
                .unwrap_or_default()
                .contains("stopped through Apelora"),
            "{}",
            recovered[0].detail
        );
        // Left alone afterwards too.
        sqlx::query("UPDATE jobs SET updated_at = now() - interval '6 minutes' WHERE kind = 'instance.recover'")
            .execute(&pool)
            .await
            .expect("aged");
        assert!(s.pass(&pool, &provider).await.expect("pass").is_empty());
        assert_eq!(recover_jobs(&pool).await.len(), 1);
    }

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_module_started_again_after_a_stop_is_started_where_it_recovers(pool: Pool) {
        let mock = mock_with_shared_pool();
        let provider = Provider::Mock(mock.clone());
        deploy(&pool, &provider).await;
        for kind in ["instance.stop", "instance.start"] {
            enqueue_job(
                &pool,
                kind,
                None,
                &json!({ "project": PROJECT, "name": "shop-db" }),
                None,
            )
            .await
            .expect("queued");
            drain(&pool, &provider).await;
        }
        assert_eq!(located(&provider, "shop-db").1, "Running");
        let mut s = Supervisor::new(Duration::from_secs(3600));
        fail_confirm_and_fence(&pool, &mock, &provider, &mut s).await;
        drain(&pool, &provider).await;
        let j = recover_jobs(&pool).await.remove(0);
        assert_eq!(j.status, "succeeded", "{:?}", j.last_error);
        assert_eq!(
            located(&provider, "shop-db"),
            ("mock-member-03".into(), "Running".into())
        );
        let audit = recent_audit(&pool, 30).await.expect("audit");
        let recovered = audit
            .iter()
            .find(|e| e.action == "application.instance.recovered")
            .expect("recovered");
        assert_eq!(recovered.detail["running"], true, "{}", recovered.detail);
    }

    /// A failure of `mock-member-01` old enough to be switched off, the member list as the pass
    /// read it (Offline), and a recovery with a BMC for it.
    async fn ready_to_switch_off(
        pool: &Pool,
        mock: &MockIncus,
        provider: &Provider,
    ) -> (Recovery, FixedBmc, Vec<ClusterMember>, store::FailureRecord) {
        let (bmc, fixed) = fixed_bmc(&[("mock-member-01", true)]);
        let mut r = Recovery::new(Probe::Off, None).with_bmc(bmc, 30);
        set_member(mock, "mock-member-01", "Offline");
        assert!(r.pass(pool, provider, None).await.expect("pass").is_empty());
        age(pool).await;
        let row = store::open_failures(pool).await.expect("open").remove(0);
        let read_earlier = provider.cluster_members().await.expect("members");
        (r, fixed, read_earlier, row)
    }

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_member_that_is_online_on_the_read_just_before_the_power_off_is_not_switched_off(
        pool: Pool,
    ) {
        let mock = mock_with_shared_pool();
        let provider = Provider::Mock(mock.clone());
        deploy(&pool, &provider).await;
        let (mut r, fixed, read_earlier, row) = ready_to_switch_off(&pool, &mock, &provider).await;

        // It came back while the pass was reading leases, instances and the BMC.
        set_member(&mock, "mock-member-01", "Online");
        for _ in 0..2 {
            let got = r
                .power_evidence(&pool, None, &provider, &read_earlier, &row)
                .await
                .expect("evidence");
            assert_eq!(got, None);
        }
        assert_eq!(asked(&fixed, "off"), 0, "nothing was switched off");
        assert_eq!(
            power_off_outcomes(&pool).await,
            vec!["denied".to_owned()],
            "said once"
        );
        let why: Value = sqlx::query_scalar(
            "SELECT detail FROM audit_events WHERE action = 'cluster.member.power_off'",
        )
        .fetch_one(&pool)
        .await
        .expect("audit");
        assert!(
            why["reason"]
                .as_str()
                .unwrap_or_default()
                .contains("Online, not Offline"),
            "{why}"
        );

        // Offline again, but heard in between: not the server this failure is about.
        set_member(&mock, "mock-member-01", "Offline");
        set_message(
            &mock,
            "mock-member-01",
            "No heartbeat for 30s (2026-10-21 14:09:00 +0000)",
        );
        let got = r
            .power_evidence(&pool, None, &provider, &read_earlier, &row)
            .await
            .expect("evidence");
        assert_eq!(got, None);
        assert_eq!(asked(&fixed, "off"), 0);
        assert_eq!(
            power_off_outcomes(&pool).await,
            vec!["denied".to_owned(), "denied".to_owned()]
        );

        // Unchanged on the second read: switched off.
        set_member(&mock, "mock-member-01", "Offline");
        let got = r
            .power_evidence(&pool, None, &provider, &read_earlier, &row)
            .await
            .expect("evidence");
        assert!(got.is_some_and(|p| p.switched_off));
        assert_eq!(asked(&fixed, "off"), 1);
    }

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_member_is_not_switched_off_when_the_members_cannot_be_read_again(pool: Pool) {
        let mock = mock_with_shared_pool();
        let provider = Provider::Mock(mock.clone());
        deploy(&pool, &provider).await;
        let (mut r, fixed, read_earlier, row) = ready_to_switch_off(&pool, &mock, &provider).await;
        let down = Provider::Incus(apelora_incus_adapter::IncusClient::plain_for_tests(
            "http://127.0.0.1:1",
        ));
        let got = r
            .power_evidence(&pool, None, &down, &read_earlier, &row)
            .await
            .expect("evidence");
        assert_eq!(got, None);
        assert_eq!(asked(&fixed, "off"), 0, "nothing was switched off");
        assert_eq!(power_off_outcomes(&pool).await, vec!["denied".to_owned()]);
    }
}
