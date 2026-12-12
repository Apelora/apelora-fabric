// SPDX-License-Identifier: AGPL-3.0-only
//! One plane drives a cluster (enterprise review A9, ADR 0027).
//!
//! A plane is one control plane and its workers on one database. Its id and epoch are in the
//! database (`plane`, migration 0042); each Incus cluster it drives keeps a record of the plane
//! that drives it (the `apelora-plane` profile, [`apelora_incus_adapter::plane`]). Before every
//! change the worker sends to Incus, before each claim and every [`Timing::every`], the worker
//! compares the two ([`decide`]):
//!
//! - no record yet: it writes its own, and goes on;
//! - its own id and epoch: it goes on; an older epoch of its own id: it raises the record, and
//!   goes on;
//! - a newer epoch of its own id, another id, or a database restored and not yet advanced: the
//!   worker **stops**. It sends no change to any cluster and claims no job, `/readyz` answers 503
//!   and `apelora_worker_plane_stopped` is 1, until a later check finds it current again;
//! - a record it cannot read (Incus did not answer, the keys are odd): changes on that cluster
//!   wait; the other clusters go on.
//!
//! A confirmation is reused for [`Timing::fresh`], so a busy worker reads each record at most
//! that often. The plane's fence ([`Plane::home_fence`], [`Plane::sector_fence`]) sits on the
//! same hook as a job's lease (A6): the provider asks the plane first, then the lease.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use apelora_incus_adapter::plane::{record_project_from_env, sector_record_project};
use apelora_incus_adapter::{PlaneRead, PlaneRecord, PlaneWrite, PlaneWritten, Provider};
use apelora_persistence::Pool;
use apelora_persistence::plane::PlaneRow;
use tokio::sync::watch;

/// How often the plane is checked.
#[derive(Debug, Clone, Copy)]
pub struct Timing {
    /// How long a confirmation is reused before a change.
    pub fresh: Duration,
    /// How often every cluster is checked in the background.
    pub every: Duration,
}

/// A confirmation is reused for 5 s; every cluster is checked every 15 s.
pub const TIMING: Timing = Timing {
    fresh: Duration::from_secs(5),
    every: Duration::from_secs(15),
};

/// The home cluster's key in logs, metrics (`cluster="home"`) and the stop reasons; a sector's
/// key is its name.
pub const HOME: &str = "home";

/// The plane of `worker`, its home record in the project [`record_project_from_env`] names.
/// `provider` is the worker's unfenced home connection.
pub fn from_env(
    pool: &Pool,
    provider: &Provider,
    worker: &str,
    get: impl Fn(&str) -> Option<String>,
) -> Result<Arc<Plane>, String> {
    let project = record_project_from_env(get)?;
    tracing::info!(%project, "plane: this worker checks the plane record in this project before it changes anything (ADR 0027)");
    Ok(Plane::new(
        pool.clone(),
        worker.to_owned(),
        provider.clone(),
        project,
        TIMING,
    ))
}

/// What a comparison of the database row and the record decides.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    /// The record names this plane at its epoch.
    Current,
    /// No record: write this plane's.
    Create,
    /// The record names this plane at an older epoch: raise it, conditional on this tag.
    Raise { etag: String, from: i64 },
    /// This plane must change nothing anywhere.
    Stop(String),
    /// Changes on this cluster wait.
    Unconfirmed(String),
}

/// Where a record is, in messages: `the home cluster (record in project apelora)` or
/// `sector b (record in project shop)`.
fn place(cluster: &str, project: &str) -> String {
    if cluster == HOME {
        format!("the home cluster (record in project {project})")
    } else {
        format!("sector {cluster} (record in project {project})")
    }
}

/// Compares this plane (`own`) with the record of the cluster `cluster`, project `project`
/// (ADR 0027, point 4).
pub fn decide(own: &PlaneRow, read: &PlaneRead, cluster: &str, project: &str) -> Decision {
    if own.advance_required {
        return Decision::Stop(
            "this plane's database was restored from a backup and its epoch has not been advanced: run `apelora-control-plane plane advance` once the old plane's Incus identities are revoked".into(),
        );
    }
    let at = place(cluster, project);
    let id = own.id.to_string();
    match read {
        PlaneRead::Absent => Decision::Create,
        PlaneRead::Present {
            record: Err(why), ..
        } => Decision::Unconfirmed(format!("the plane record on {at} cannot be read: {why}")),
        PlaneRead::Present {
            record: Ok(r),
            etag,
        } => {
            if r.id != id {
                Decision::Stop(format!(
                    "another Apelora plane ({}) is recorded as driving {at}; this plane is {id}. Use `apelora-control-plane plane advance --take-over` only once that plane is gone",
                    r.id
                ))
            } else if r.epoch > own.epoch {
                Decision::Stop(format!(
                    "a newer copy of this plane (epoch {}) drives {at}; this plane is at epoch {}, so it is an older copy (restored elsewhere, then advanced)",
                    r.epoch, own.epoch
                ))
            } else if r.epoch == own.epoch {
                Decision::Current
            } else {
                match etag {
                    Some(etag) => Decision::Raise {
                        etag: etag.clone(),
                        from: r.epoch,
                    },
                    None => Decision::Unconfirmed(format!(
                        "Incus gave the plane record on {at} no tag, so it cannot be raised safely"
                    )),
                }
            }
        }
    }
}

/// What the last check of a cluster found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    Current,
    Stop(String),
    Unconfirmed(String),
}

/// One cluster the plane checks: its connection (never fenced: the plane's own reads and writes
/// of the record must not ask the plane), the project of its record, the last verdict.
struct Cluster {
    key: String,
    provider: Provider,
    project: Option<String>,
    last: tokio::sync::Mutex<Option<(Instant, Verdict)>>,
}

/// This worker's plane: its clusters, and why it stopped, if it did.
pub struct Plane {
    pool: Pool,
    worker: String,
    timing: Timing,
    clusters: Mutex<BTreeMap<String, Arc<Cluster>>>,
    /// Why the plane stopped, per cluster whose check found it; empty while it may change things.
    stops: watch::Sender<BTreeMap<String, String>>,
}

impl Plane {
    /// The plane of `worker`, with the home cluster reached through `home` (unfenced) and its
    /// record in `project`.
    pub fn new(
        pool: Pool,
        worker: String,
        home: Provider,
        project: String,
        timing: Timing,
    ) -> Arc<Plane> {
        let plane = Arc::new(Plane {
            pool,
            worker,
            timing,
            clusters: Mutex::default(),
            stops: watch::Sender::new(BTreeMap::new()),
        });
        plane.cluster(HOME, &home, Some(project));
        plane
    }

    fn cluster(&self, key: &str, provider: &Provider, project: Option<String>) -> Arc<Cluster> {
        let mut clusters = self
            .clusters
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(c) = clusters.get(key)
            && c.project == project
        {
            return c.clone();
        }
        let c = Arc::new(Cluster {
            key: key.to_owned(),
            provider: provider.clone(),
            project,
            last: tokio::sync::Mutex::new(None),
        });
        clusters.insert(key.to_owned(), c.clone());
        c
    }

    /// Why this worker changes nothing, while it does.
    pub fn stopped(&self) -> Option<String> {
        self.stops.borrow().values().next().cloned()
    }

    /// Checks `cluster` now: reads this plane's row and the cluster's record, and writes the
    /// record when there is none or it holds an older epoch of this plane. A write that loses a
    /// race is decided again from a new read, at most three times.
    async fn check(&self, c: &Cluster) -> Verdict {
        let Some(project) = &c.project else {
            return Verdict::Unconfirmed(format!(
                "sector {} admits no project, so it holds no plane record; nothing is changed there",
                c.key
            ));
        };
        let at = place(&c.key, project);
        for _ in 0..3 {
            let own = match apelora_persistence::plane::get(&self.pool).await {
                Ok(row) => row,
                Err(e) => {
                    return Verdict::Unconfirmed(format!(
                        "could not confirm this plane: its database did not answer ({e})"
                    ));
                }
            };
            let read = match c.provider.plane_record(project).await {
                Ok(read) => read,
                Err(e) => {
                    return Verdict::Unconfirmed(format!(
                        "could not confirm this plane on {at}: {e}"
                    ));
                }
            };
            let record = PlaneRecord {
                id: own.id.to_string(),
                epoch: own.epoch,
            };
            let (etag, from) = match decide(&own, &read, &c.key, project) {
                Decision::Current => return Verdict::Current,
                Decision::Stop(why) => return Verdict::Stop(why),
                Decision::Unconfirmed(why) => return Verdict::Unconfirmed(why),
                Decision::Create => (None, None),
                Decision::Raise { etag, from } => (Some(etag), Some(from)),
            };
            let how = match &etag {
                None => PlaneWrite::Create,
                Some(etag) => PlaneWrite::Replace { etag },
            };
            let written = c.provider.write_plane_record(project, &record, how).await;
            match written {
                Ok(PlaneWritten::Written) => {
                    tracing::info!(cluster = %c.key, %project, plane = %record.id, epoch = record.epoch, previous_epoch = ?from, "plane: recorded this plane as the one that drives the cluster");
                    let detail = serde_json::json!({ "plane": record.id, "epoch": record.epoch, "previousEpoch": from });
                    if let Err(e) = apelora_persistence::audit(
                        &self.pool,
                        &self.worker,
                        "plane.recorded",
                        &format!("{}/{project}", c.key),
                        &detail,
                    )
                    .await
                    {
                        tracing::warn!(cluster = %c.key, error = %e, "plane: the record was written but its audit row was not");
                    }
                    return Verdict::Current;
                }
                Ok(PlaneWritten::Raced) => {
                    tracing::info!(cluster = %c.key, %project, "plane: the record changed while it was written; reading it again");
                }
                Err(e) => {
                    return Verdict::Unconfirmed(format!(
                        "could not write the plane record on {at}: {e}"
                    ));
                }
            }
        }
        Verdict::Unconfirmed(format!(
            "the plane record on {at} kept changing while it was written"
        ))
    }

    /// Checks `c` now and keeps the verdict in `last`; reports it (stops, metrics, logs).
    async fn check_now(&self, c: &Cluster, last: &mut Option<(Instant, Verdict)>) -> Verdict {
        let verdict = self.check(c).await;
        let before = last
            .replace((Instant::now(), verdict.clone()))
            .map(|(_, v)| v);
        self.note(&c.key, before.as_ref(), &verdict);
        verdict
    }

    /// Reports a cluster's verdict. A stop holds until a check of the same cluster finds the
    /// plane current; a record that cannot be read leaves an earlier stop as it was.
    fn note(&self, key: &str, before: Option<&Verdict>, verdict: &Verdict) {
        apelora_metrics::PLANE_CURRENT.set(
            &[key],
            if *verdict == Verdict::Current {
                1.0
            } else {
                0.0
            },
        );
        let was_stopped = self.stopped();
        self.stops.send_if_modified(|stops| match verdict {
            Verdict::Stop(why) => stops.insert(key.to_owned(), why.clone()).as_ref() != Some(why),
            Verdict::Current => stops.remove(key).is_some(),
            Verdict::Unconfirmed(_) => false,
        });
        let stopped = self.stopped();
        apelora_metrics::PLANE_STOPPED.set(&[], if stopped.is_some() { 1.0 } else { 0.0 });
        match (&was_stopped, &stopped) {
            (None, Some(why)) => {
                tracing::error!(cluster = %key, reason = %why, "plane: this worker stops changing anything in Incus and claims no job; it is not ready until its plane is the one recorded again");
            }
            (Some(_), None) => {
                tracing::info!(cluster = %key, "plane: this worker's plane is the one recorded again; it changes things and claims jobs again");
            }
            _ => {}
        }
        if before == Some(verdict) {
            return;
        }
        match verdict {
            Verdict::Current => {
                tracing::info!(cluster = %key, "plane: confirmed; this worker's plane drives the cluster")
            }
            Verdict::Unconfirmed(why) => {
                tracing::warn!(cluster = %key, reason = %why, "plane: not confirmed; changes on this cluster wait")
            }
            Verdict::Stop(_) => {}
        }
    }

    /// `Ok` when a change may be sent to `c` now: the plane is not stopped and the cluster was
    /// confirmed within [`Timing::fresh`], or is now.
    async fn confirm(&self, c: &Cluster) -> Result<(), String> {
        if let Some(why) = self.stopped() {
            return Err(why);
        }
        let mut last = c.last.lock().await;
        let fresh =
            matches!(&*last, Some((at, Verdict::Current)) if at.elapsed() < self.timing.fresh);
        if !fresh {
            match self.check_now(c, &mut last).await {
                Verdict::Current => {}
                Verdict::Stop(why) | Verdict::Unconfirmed(why) => return Err(why),
            }
        }
        match self.stopped() {
            Some(why) => Err(why),
            None => Ok(()),
        }
    }

    /// The fence for changes on the home cluster.
    pub fn home_fence(self: &Arc<Self>) -> Arc<dyn apelora_incus_adapter::WriteFence> {
        let cluster = self
            .cluster_named(HOME)
            .expect("the home cluster is made with the plane");
        Arc::new(ClusterFence {
            plane: self.clone(),
            cluster,
        })
    }

    /// The fence for changes in sector `name`, reached through `provider` (unfenced), whose
    /// record is in the first project it admits.
    pub fn sector_fence(
        self: &Arc<Self>,
        name: &str,
        provider: &Provider,
        admitted: &[String],
    ) -> Arc<dyn apelora_incus_adapter::WriteFence> {
        let cluster = self.cluster(name, provider, sector_record_project(admitted));
        Arc::new(ClusterFence {
            plane: self.clone(),
            cluster,
        })
    }

    fn cluster_named(&self, key: &str) -> Option<Arc<Cluster>> {
        self.clusters
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(key)
            .cloned()
    }

    /// Before a claim: checks the home cluster when its last check is older than
    /// [`Timing::fresh`]. `Err` with the reason while the plane is stopped.
    pub async fn before_claim(&self) -> Result<(), String> {
        if let Some(home) = self.cluster_named(HOME) {
            let mut last = home.last.lock().await;
            let due = last
                .as_ref()
                .is_none_or(|(at, _)| at.elapsed() >= self.timing.fresh);
            if due {
                self.check_now(&home, &mut last).await;
            }
        }
        match self.stopped() {
            Some(why) => Err(why),
            None => Ok(()),
        }
    }

    /// Checks every cluster once: home, then each registered sector (its record in the first
    /// project it admits). A sector no longer registered is forgotten, with any stop it caused.
    pub async fn check_all(&self) {
        let Some(home) = self.cluster_named(HOME) else {
            return;
        };
        {
            let mut last = home.last.lock().await;
            self.check_now(&home, &mut last).await;
        }
        let sectors = match apelora_persistence::sectors::list(&self.pool).await {
            Ok(rows) => rows,
            Err(e) => {
                tracing::debug!(error = %e, "plane: cannot list the sectors to check");
                return;
            }
        };
        let names: Vec<String> = sectors.iter().map(|s| s.name.clone()).collect();
        {
            let mut clusters = self
                .clusters
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            clusters.retain(|k, _| k == HOME || names.contains(k));
        }
        self.stops.send_if_modified(|stops| {
            let before = stops.len();
            stops.retain(|k, _| k == HOME || names.contains(k));
            stops.len() != before
        });
        for row in sectors {
            let provider = match apelora_incus_adapter::config::sector_provider(
                |k| std::env::var(k).ok(),
                &row.name,
                &row.url,
                &row.credentials,
                &home.provider,
            ) {
                Ok(p) => p,
                Err(e) => {
                    tracing::debug!(sector = %row.name, error = %e, "plane: cannot connect to the sector to check its record");
                    continue;
                }
            };
            let c = self.cluster(&row.name, &provider, sector_record_project(&row.projects));
            let mut last = c.last.lock().await;
            self.check_now(&c, &mut last).await;
        }
    }

    /// Checks every cluster every [`Timing::every`] until the task is aborted.
    pub async fn watch(self: Arc<Self>) {
        loop {
            self.check_all().await;
            tokio::time::sleep(self.timing.every).await;
        }
    }
}

/// The plane's fence for one cluster.
struct ClusterFence {
    plane: Arc<Plane>,
    cluster: Arc<Cluster>,
}

impl apelora_incus_adapter::WriteFence for ClusterFence {
    fn confirm(
        &self,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), String>> + Send + '_>> {
        Box::pin(async move { self.plane.confirm(&self.cluster).await })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use apelora_incus_adapter::MockIncus;
    use apelora_incus_adapter::plane::{PLANE_EPOCH_KEY, PLANE_ID_KEY};

    const FAST: Timing = Timing {
        fresh: Duration::from_millis(200),
        every: Duration::from_millis(100),
    };

    fn row(epoch: i64) -> PlaneRow {
        PlaneRow {
            id: uuid::Uuid::from_u128(7),
            epoch,
            advance_required: false,
            advanced_at: None,
            advanced_by: None,
        }
    }

    fn read(id: &str, epoch: i64) -> PlaneRead {
        PlaneRead::Present {
            record: Ok(PlaneRecord {
                id: id.into(),
                epoch,
            }),
            etag: Some("\"3\"".into()),
        }
    }

    fn own_id() -> String {
        uuid::Uuid::from_u128(7).to_string()
    }

    /// The decision table of ADR 0027, point 4.
    #[test]
    fn the_record_decides_whether_this_plane_may_change_things() {
        let own = row(2);
        assert_eq!(
            decide(&own, &PlaneRead::Absent, HOME, "apelora"),
            Decision::Create
        );
        assert_eq!(
            decide(&own, &read(&own_id(), 2), HOME, "apelora"),
            Decision::Current
        );
        assert_eq!(
            decide(&own, &read(&own_id(), 1), HOME, "apelora"),
            Decision::Raise {
                etag: "\"3\"".into(),
                from: 1
            }
        );
        let Decision::Stop(newer) = decide(&own, &read(&own_id(), 3), HOME, "apelora") else {
            panic!("a newer epoch stops the plane");
        };
        assert!(
            newer.contains("a newer copy of this plane (epoch 3)")
                && newer.contains("this plane is at epoch 2")
                && newer.contains("project apelora"),
            "{newer}"
        );
        let Decision::Stop(other) = decide(&own, &read("another", 9), "b", "shop") else {
            panic!("another id stops the plane");
        };
        assert!(
            other.contains("another Apelora plane (another)") && other.contains("sector b"),
            "{other}"
        );
        let restored = PlaneRow {
            advance_required: true,
            ..row(2)
        };
        for r in [PlaneRead::Absent, read(&own_id(), 2), read(&own_id(), 1)] {
            let Decision::Stop(why) = decide(&restored, &r, HOME, "apelora") else {
                panic!("a restored database stops the plane until it is advanced");
            };
            assert!(why.contains("plane advance"), "{why}");
        }
        assert!(matches!(
            decide(
                &own,
                &PlaneRead::Present {
                    record: Err("no epoch".into()),
                    etag: Some("\"1\"".into())
                },
                HOME,
                "apelora"
            ),
            Decision::Unconfirmed(why) if why.contains("no epoch")
        ));
        assert!(matches!(
            decide(
                &own,
                &PlaneRead::Present {
                    record: Ok(PlaneRecord {
                        id: own_id(),
                        epoch: 1
                    }),
                    etag: None
                },
                HOME,
                "apelora"
            ),
            Decision::Unconfirmed(_)
        ));
    }

    async fn plane_on(pool: &Pool, mock: &MockIncus) -> Arc<Plane> {
        Plane::new(
            pool.clone(),
            "w".into(),
            Provider::Mock(mock.clone()),
            "apelora".into(),
            FAST,
        )
    }

    fn config(id: &str, epoch: i64) -> BTreeMap<String, String> {
        BTreeMap::from([
            (PLANE_ID_KEY.to_owned(), id.to_owned()),
            (PLANE_EPOCH_KEY.to_owned(), epoch.to_string()),
        ])
    }

    async fn own(pool: &Pool) -> PlaneRow {
        apelora_persistence::plane::get(pool).await.expect("row")
    }

    /// A first start on a cluster without a record writes this plane's, audited, and goes on.
    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_first_start_records_this_plane(pool: Pool) {
        let mock = MockIncus::default();
        let plane = plane_on(&pool, &mock).await;
        let home = plane.cluster_named(HOME).expect("home");
        assert_eq!(plane.confirm(&home).await, Ok(()));
        let me = own(&pool).await;
        assert_eq!(
            mock.plane_config("apelora"),
            Some(config(&me.id.to_string(), me.epoch))
        );
        let audited: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM audit_events WHERE action = 'plane.recorded' AND target = 'home/apelora'",
        )
        .fetch_one(&pool)
        .await
        .expect("audit");
        assert_eq!(audited, 1);
        assert_eq!(plane.stopped(), None);
    }

    /// A newer copy of this plane recorded in Incus stops this one: every change is refused,
    /// on every cluster, and claims too, until the record is this plane's again.
    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_newer_copy_of_this_plane_stops_this_one(pool: Pool) {
        let mock = MockIncus::default();
        let plane = plane_on(&pool, &mock).await;
        let me = own(&pool).await;
        mock.put_plane_config("apelora", config(&me.id.to_string(), me.epoch + 1));
        let home = plane.cluster_named(HOME).expect("home");
        let refused = plane.confirm(&home).await.expect_err("stopped");
        assert!(refused.contains("a newer copy of this plane"), "{refused}");
        assert!(plane.stopped().is_some());
        assert!(plane.before_claim().await.is_err(), "no claims");
        // A sector's changes stop too, although its own record would allow them.
        let sector = mock.sector("b");
        let fence = plane.sector_fence("b", &Provider::Mock(sector.clone()), &["shop".into()]);
        assert!(fence.confirm().await.is_err());
        assert_eq!(sector.plane_config("shop"), None, "nothing written there");
        // The record names this plane again (say `plane advance` ran here): the background
        // check finds it current, and changes go on.
        sqlx::query("UPDATE plane SET epoch = epoch + 2")
            .execute(&pool)
            .await
            .expect("advance");
        plane.check_all().await;
        assert_eq!(plane.stopped(), None);
        assert_eq!(plane.confirm(&home).await, Ok(()));
        assert_eq!(
            mock.plane_config("apelora"),
            Some(config(&me.id.to_string(), me.epoch + 2)),
            "raised to this plane's epoch"
        );
    }

    /// Another plane's record stops this one, and is never overwritten by the worker.
    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn another_planes_record_stops_this_one_and_is_kept(pool: Pool) {
        let mock = MockIncus::default();
        let plane = plane_on(&pool, &mock).await;
        let theirs = config("8d3f0f53-6a0e-4c43-9f43-3b0f3b6a1b11", 1);
        mock.put_plane_config("apelora", theirs.clone());
        let home = plane.cluster_named(HOME).expect("home");
        let refused = plane.confirm(&home).await.expect_err("stopped");
        assert!(refused.contains("another Apelora plane"), "{refused}");
        assert_eq!(mock.plane_config("apelora"), Some(theirs));
    }

    /// A restored database stops the plane until `plane advance` clears the flag.
    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_restored_database_changes_nothing_until_advanced(pool: Pool) {
        sqlx::query("UPDATE plane SET advance_required = true")
            .execute(&pool)
            .await
            .expect("flag");
        let mock = MockIncus::default();
        let plane = plane_on(&pool, &mock).await;
        let home = plane.cluster_named(HOME).expect("home");
        let refused = plane.confirm(&home).await.expect_err("stopped");
        assert!(refused.contains("plane advance"), "{refused}");
        assert_eq!(mock.plane_config("apelora"), None, "no record written");
    }

    /// An older epoch of this plane is raised; a confirmation is reused for `fresh`, so a record
    /// changed in that time is seen at the next check after it.
    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn an_older_record_is_raised_and_a_confirmation_is_reused_briefly(pool: Pool) {
        sqlx::query("UPDATE plane SET epoch = 4")
            .execute(&pool)
            .await
            .expect("epoch");
        let me = own(&pool).await;
        let mock = MockIncus::default();
        mock.put_plane_config("apelora", config(&me.id.to_string(), 2));
        let plane = plane_on(&pool, &mock).await;
        let home = plane.cluster_named(HOME).expect("home");
        assert_eq!(plane.confirm(&home).await, Ok(()));
        assert_eq!(
            mock.plane_config("apelora"),
            Some(config(&me.id.to_string(), 4))
        );
        mock.put_plane_config("apelora", config(&me.id.to_string(), 5));
        assert_eq!(plane.confirm(&home).await, Ok(()), "reused within `fresh`");
        tokio::time::sleep(FAST.fresh + Duration::from_millis(50)).await;
        assert!(
            plane.confirm(&home).await.is_err(),
            "checked again after it"
        );
    }

    /// A record that cannot be read holds back changes on that cluster only; the plane is not
    /// stopped, and changes go on once it answers.
    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn an_unreadable_record_holds_back_that_cluster_only(pool: Pool) {
        let mock = MockIncus::default();
        let plane = plane_on(&pool, &mock).await;
        let sector = mock.sector("b");
        let fence = plane.sector_fence("b", &Provider::Mock(sector.clone()), &["shop".into()]);
        mock.set_plane_unreachable(true);
        let home = plane.cluster_named(HOME).expect("home");
        let refused = plane.confirm(&home).await.expect_err("not confirmed");
        assert!(refused.contains("could not confirm"), "{refused}");
        assert_eq!(plane.stopped(), None, "not stopped");
        assert_eq!(fence.confirm().await, Ok(()), "the sector goes on");
        let me = own(&pool).await;
        assert_eq!(
            sector.plane_config("shop"),
            Some(config(&me.id.to_string(), me.epoch)),
            "the sector's record is in the first project it admits"
        );
        mock.set_plane_unreachable(false);
        assert_eq!(plane.confirm(&home).await, Ok(()));
    }

    /// A sector that admits no project has no record: its changes are refused.
    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_sector_without_a_project_has_no_record(pool: Pool) {
        let mock = MockIncus::default();
        let plane = plane_on(&pool, &mock).await;
        let fence = plane.sector_fence("b", &Provider::Mock(mock.sector("b")), &[]);
        let refused = fence.confirm().await.expect_err("refused");
        assert!(refused.contains("admits no project"), "{refused}");
        assert_eq!(plane.stopped(), None);
    }
}
