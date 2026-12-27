// SPDX-License-Identifier: AGPL-3.0-only
//! How many jobs a worker runs at once, and which it may claim next (ADR 0026).
//!
//! A worker has `jobs` slots. Recovery work (see [`Priority`]) may take any free slot; ordinary
//! work leaves the last one free, so a recovery never waits for a deployment or a backup to end.
//! Ordinary work is limited further per kind (moves, backups and restores copy whole instances
//! or volumes, so a few at a time) and per registered sector (a sector that is slow or away
//! takes at most `sector_jobs` slots, never all of them). The limits count this worker's own
//! running jobs; each worker applies them on its own.

use std::collections::BTreeMap;

use apelora_persistence::{ClaimFilter, ClaimedJob, Priority};

/// Kinds a worker runs, which `APELORA_WORKER_KIND_JOBS` may limit.
pub const LIMITABLE_KINDS: [&str; 16] = [
    "application.operation",
    "instance.create",
    "instance.start",
    "instance.stop",
    "instance.restart",
    "instance.delete",
    "instance.rebuild",
    "instance.resize",
    "instance.packages",
    "instance.move",
    "volume.backup",
    "volume.restore",
    "volume.export",
    "volume.import",
    "network.sync",
    "network.resync",
];

/// The default limits per kind: the jobs that copy whole instances or volumes, or wait for a
/// distribution's servers.
pub const DEFAULT_KIND_JOBS: [(&str, usize); 6] = [
    ("instance.packages", 2),
    ("instance.move", 1),
    ("volume.backup", 1),
    ("volume.restore", 1),
    ("volume.export", 1),
    ("volume.import", 1),
];

/// Most slots a worker may have.
pub const MAX_JOBS: usize = 16;

/// A worker's slots and limits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Slots {
    /// Jobs at once (`APELORA_WORKER_JOBS`).
    pub jobs: usize,
    /// Ordinary jobs at once in any one registered sector (`APELORA_WORKER_SECTOR_JOBS`).
    pub sector_jobs: usize,
    /// Ordinary jobs at once of a kind (`APELORA_WORKER_KIND_JOBS`); kinds not named are limited
    /// by the slots only.
    pub kind_jobs: BTreeMap<String, usize>,
}

impl Default for Slots {
    fn default() -> Self {
        Slots::with_jobs(4)
    }
}

/// A job this worker is running, as the limits see it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Running {
    pub kind: String,
    pub sector: Option<String>,
    pub priority: Priority,
}

impl Running {
    pub fn of(job: &ClaimedJob) -> Self {
        Running {
            kind: job.kind.clone(),
            sector: job.sector.clone(),
            priority: Priority::of_value(job.priority),
        }
    }
}

impl Slots {
    /// `jobs` slots with the default limits for that many.
    pub fn with_jobs(jobs: usize) -> Self {
        let jobs = jobs.clamp(1, MAX_JOBS);
        Slots {
            jobs,
            sector_jobs: default_sector_jobs(jobs),
            kind_jobs: DEFAULT_KIND_JOBS
                .iter()
                .map(|(k, n)| ((*k).to_owned(), (*n).min(jobs)))
                .collect(),
        }
    }

    /// One job at a time, nothing kept back: the loop as it was before slots.
    pub fn one() -> Self {
        Slots::with_jobs(1)
    }

    /// Reads `APELORA_WORKER_JOBS`, `APELORA_WORKER_SECTOR_JOBS` and `APELORA_WORKER_KIND_JOBS`.
    /// A value that is set but invalid is an error: the worker refuses to start.
    pub fn from_env(get: impl Fn(&str) -> Option<String>) -> Result<Self, String> {
        let set = |key: &str| get(key).filter(|v| !v.trim().is_empty());
        let jobs = match set("APELORA_WORKER_JOBS") {
            None => 4,
            Some(v) => whole(&v, 1, MAX_JOBS).ok_or_else(|| {
                format!("APELORA_WORKER_JOBS: {v:?} is not a whole number from 1 to {MAX_JOBS}")
            })?,
        };
        let mut slots = Slots::with_jobs(jobs);
        if let Some(v) = set("APELORA_WORKER_SECTOR_JOBS") {
            slots.sector_jobs = whole(&v, 1, jobs).ok_or_else(|| {
                format!("APELORA_WORKER_SECTOR_JOBS: {v:?} is not a whole number from 1 to {jobs} (APELORA_WORKER_JOBS)")
            })?;
        }
        if let Some(v) = set("APELORA_WORKER_KIND_JOBS") {
            for item in v.split(',').map(str::trim).filter(|i| !i.is_empty()) {
                let wrong = |why: &str| format!("APELORA_WORKER_KIND_JOBS: {item:?} {why}");
                let (kind, n) = item
                    .split_once('=')
                    .ok_or_else(|| wrong("is not kind=number"))?;
                let kind = kind.trim();
                if kind == "instance.recover" {
                    return Err(wrong(
                        "limits recovery, which no limit holds back (ADR 0026)",
                    ));
                }
                if !LIMITABLE_KINDS.contains(&kind) {
                    return Err(wrong(&format!(
                        "names no job kind a worker runs; one of {}",
                        LIMITABLE_KINDS.join(", ")
                    )));
                }
                let n = whole(n.trim(), 1, jobs).ok_or_else(|| {
                    wrong(&format!(
                        "needs a whole number from 1 to {jobs} (APELORA_WORKER_JOBS)"
                    ))
                })?;
                slots.kind_jobs.insert(kind.to_owned(), n);
            }
        }
        Ok(slots)
    }

    /// What this worker may claim next while it runs `running`, or `None` when every slot is
    /// taken.
    pub fn filter(&self, running: &[Running]) -> Option<ClaimFilter> {
        let busy = running.len();
        if busy >= self.jobs {
            return None;
        }
        let count = |pick: &dyn Fn(&Running) -> bool| running.iter().filter(|r| pick(r)).count();
        let skip_kinds = self
            .kind_jobs
            .iter()
            .filter(|(kind, limit)| count(&|r| &r.kind == *kind) >= **limit)
            .map(|(kind, _)| kind.clone())
            .collect();
        let mut sectors: BTreeMap<&str, usize> = BTreeMap::new();
        for s in running.iter().filter_map(|r| r.sector.as_deref()) {
            *sectors.entry(s).or_default() += 1;
        }
        let skip_sectors = sectors
            .into_iter()
            .filter(|(_, n)| *n >= self.sector_jobs)
            .map(|(s, _)| s.to_owned())
            .collect();
        Some(ClaimFilter {
            // The last free slot is kept for recovery (none is kept by a worker of one slot).
            recovery_only: self.jobs > 1 && busy + 1 >= self.jobs,
            skip_kinds,
            skip_sectors,
        })
    }
}

/// Half the slots that ordinary work may use, at least one: a registered sector never takes
/// every ordinary slot of a worker that has more than two.
fn default_sector_jobs(jobs: usize) -> usize {
    (jobs / 2).max(1)
}

fn whole(v: &str, min: usize, max: usize) -> Option<usize> {
    v.trim()
        .parse::<usize>()
        .ok()
        .filter(|n| (min..=max).contains(n))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let pairs: Vec<(String, String)> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        move |k| pairs.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone())
    }

    fn running(kind: &str, sector: Option<&str>, priority: Priority) -> Running {
        Running {
            kind: kind.into(),
            sector: sector.map(Into::into),
            priority,
        }
    }

    #[test]
    fn the_defaults_are_four_slots_two_per_sector_and_one_copy_of_each_kind() {
        let s = Slots::from_env(env(&[])).expect("defaults");
        assert_eq!(s.jobs, 4);
        assert_eq!(s.sector_jobs, 2);
        assert_eq!(s.kind_jobs["instance.move"], 1);
        assert_eq!(s.kind_jobs["volume.backup"], 1);
        assert_eq!(s.kind_jobs["volume.restore"], 1);
        assert_eq!(s.kind_jobs["volume.export"], 1, "one archive at a time");
        assert_eq!(s.kind_jobs["volume.import"], 1);
        assert_eq!(s.kind_jobs["instance.packages"], 2, "never every slot");
        assert_eq!(s.kind_jobs.len(), 6);
        assert_eq!(Slots::one().sector_jobs, 1);
        assert_eq!(Slots::with_jobs(9).sector_jobs, 4);
    }

    #[test]
    fn settings_change_the_slots_and_limits_and_wrong_values_are_refused() {
        let s = Slots::from_env(env(&[
            ("APELORA_WORKER_JOBS", "8"),
            ("APELORA_WORKER_SECTOR_JOBS", "3"),
            (
                "APELORA_WORKER_KIND_JOBS",
                "volume.backup=2, network.sync=4",
            ),
        ]))
        .expect("valid");
        assert_eq!((s.jobs, s.sector_jobs), (8, 3));
        assert_eq!(s.kind_jobs["volume.backup"], 2);
        assert_eq!(s.kind_jobs["network.sync"], 4);
        assert_eq!(s.kind_jobs["instance.move"], 1, "defaults not named stay");
        for wrong in [
            &[("APELORA_WORKER_JOBS", "0")][..],
            &[("APELORA_WORKER_JOBS", "17")],
            &[("APELORA_WORKER_JOBS", "four")],
            &[("APELORA_WORKER_SECTOR_JOBS", "5")],
            &[("APELORA_WORKER_SECTOR_JOBS", "0")],
            &[("APELORA_WORKER_KIND_JOBS", "instance.recover=1")],
            &[("APELORA_WORKER_KIND_JOBS", "volume.copy=1")],
            &[("APELORA_WORKER_KIND_JOBS", "volume.backup")],
            &[("APELORA_WORKER_KIND_JOBS", "volume.backup=5")],
            &[("APELORA_WORKER_KIND_JOBS", "volume.backup=0")],
        ] {
            let e = Slots::from_env(env(wrong)).expect_err("refused");
            assert!(e.starts_with(wrong[0].0), "{e}");
        }
    }

    #[test]
    fn ordinary_work_leaves_the_last_slot_to_recovery() {
        let s = Slots::with_jobs(3);
        let normal = |k: &str| running(k, None, Priority::Normal);
        assert!(!s.filter(&[]).expect("free").recovery_only);
        assert!(!s.filter(&[normal("noop")]).expect("free").recovery_only);
        let last = s
            .filter(&[normal("noop"), normal("noop")])
            .expect("one slot left");
        assert!(last.recovery_only);
        assert_eq!(
            s.filter(&[
                normal("noop"),
                normal("noop"),
                running("instance.recover", None, Priority::Recovery)
            ]),
            None
        );
        // A worker with one slot keeps nothing back.
        assert!(!Slots::one().filter(&[]).expect("free").recovery_only);
    }

    #[test]
    fn kinds_and_registered_sectors_at_their_limit_are_skipped() {
        let s = Slots {
            sector_jobs: 3,
            ..Slots::with_jobs(8)
        };
        let f = s
            .filter(&[
                running("volume.backup", None, Priority::Normal),
                running("noop", Some("b"), Priority::Normal),
                running("noop", Some("b"), Priority::Normal),
                running("noop", Some("b"), Priority::Normal),
                running("noop", Some("c"), Priority::Normal),
                running("noop", None, Priority::Normal),
            ])
            .expect("free");
        assert_eq!(f.skip_kinds, ["volume.backup"]);
        assert_eq!(f.skip_sectors, ["b"], "c has room; home is never limited");
        assert!(!f.recovery_only);
    }
}
