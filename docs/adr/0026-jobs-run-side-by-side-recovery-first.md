# ADR 0026 — Jobs run side by side in each worker, recovery first

Status: **accepted** (2026-12-12, owner's standing instruction: decide by best practice and record it) · Date: 2026-12-12

## Context

Until now a deployment worker ran one job at a time and claimed jobs oldest first
(`claim_job`, `ORDER BY run_after, created_at`). One job can wait up to 600 s on an Incus
operation, and a move up to 900 s. So the restart of an instance from a failed server could wait
10 to 15 minutes behind an image download, a volume backup or a move, and a registered sector
that answered slowly held up every job of every sector (enterprise readiness review, item A5).

The pieces this builds on are in place: claims are fenced by a generation and a 30 s lease that
the job renews in the background and confirms before every change it sends to Incus (A6); a job
lost on every attempt is failed (A2); a stopping worker drains and hands back what it runs (A1).

## Decision

1. **Slots.** A worker runs up to `APELORA_WORKER_JOBS` jobs at once (default 4, from 1 to 16),
   each on its own task with its own lease. It claims while a slot is free and something
   runnable fits the limits below, and claims again whenever a job ends, a job is queued
   (`LISTEN`) or the idle interval passes. Four keeps the load on Incus and on the database
   close to what one worker did before (most of a job's time is spent waiting on Incus, not
   holding a database connection), while a recovery no longer waits. The ceiling of 16 keeps
   the running jobs within reach of the worker's database connections
   (`APELORA_DATABASE_MAX_CONNECTIONS`, default 10), which a job holds only while it reads or
   writes, never while it waits on Incus.
2. **Two priority classes**, stored on the job (`jobs.priority`, 0 to 9, lowest first; migration
   0041): **recovery** (0) and **normal** (1). Recovery is the work that brings back what a
   failure took away: `instance.recover`, the supervisor's restart, recreation and substitution
   of lost replicas, the health restart of an unhealthy one, and the network syncs that follow a
   change of placement. Everything else is normal: deployments, operations, moves (including
   rebalancing), retiring a duplicate replica, backups and restores. A retry keeps the priority
   of the job it repeats. Workers claim the lowest number first, then the longest due. There is
   no lower "background" class: with no ageing it would starve under steady load, and backups
   already have their own limit.
3. **One slot is kept for recovery.** Ordinary jobs leave a worker's last free slot empty, so
   recovery always finds one, even while every other slot runs a long copy. A worker of one slot
   keeps none.
4. **Limits shape ordinary work only.** Per kind (`APELORA_WORKER_KIND_JOBS`, default
   `instance.move=1,volume.backup=1,volume.restore=1`: the jobs that copy whole instances or
   volumes) and per registered sector (`APELORA_WORKER_SECTOR_JOBS`, default half the slots,
   at least one). A sector that is slow or out of reach holds at most that many slots, and the
   home sector and the other sectors keep the rest. The home sector is limited by the slots
   only: it is where most work runs. Recovery is never held back by a kind or sector limit, and
   `instance.recover` cannot be limited.
5. **One job per target.** A job is not claimed while another job works on the same instance
   (`project`/`name`), the same volume (`project`/`module`/`volume`) or, for `network.sync` and
   `network.resync`, the same application's networks, under a live lease, each within its
   sector. This replaces the order that running one job at a time gave for free: a stop and a
   start of one instance never run at once. It is strict for the jobs one worker claims, because
   a worker claims one after the other. Two workers claiming at the same moment can both get a
   job for one target; the handlers already read Incus before they change it, so that is rare
   and not harmful, as before this decision.
6. **Limits are per worker.** They count the jobs the worker itself runs, read from its own
   memory, and are passed to the claim as the kinds and sectors to skip. With two workers the
   cluster runs at most twice as many.

The worker reports its slots (`apelora_worker_job_slots`), its running jobs by priority
(`apelora_worker_jobs_running`) and how long each job waited to be claimed
(`apelora_worker_job_queue_wait_seconds`), and logs the priority and the wait when it claims a job.

## Consequences

- A recovery is claimed within the wake-up time of being queued, whatever else runs, as long as
  one worker is alive and the database answers.
- More work reaches Incus at once: up to three ordinary jobs per worker by default instead of one.
  The per-kind defaults keep heavy copies to one at a time per worker.
- The schema change only adds (migration `0041_expand_job_priority`, ADR 0025): the previous
  release keeps running on it. While it runs, the jobs it queues get the default priority, normal,
  even a recovery, and it claims without priorities, limits or the check per target, as before.
- A stop drains every running job (20 s each, at the same time) and hands back the ones that do
  not finish, as before for one job.
- Not built: cluster-wide limits (they would need a shared counter in the database), ageing of
  priorities, a sector state *unreachable* that stops claiming its jobs altogether, and limits
  that change without a restart.

## Alternatives considered

- **More workers instead of slots.** Works today, but each worker is a process with its own
  connections and leases, and the operator has to run several to get any concurrency. Recovery
  would still wait behind slow jobs on every worker that was busy.
- **A separate queue or worker pool for recovery.** Stronger isolation, but two code paths for
  claiming, two sets of settings, and idle capacity most of the time. A kept slot gives the same
  guarantee within one loop.
- **Cluster-wide limits in the database** (counting running jobs per kind and sector in the
  claim). Exact across workers, but every claim would count running jobs under a lock, and
  limits per worker already bound the load to a known multiple of the worker count.
- **Priorities without a kept slot.** Recovery would go first in the queue but could still find
  every slot busy with a 15-minute copy.
