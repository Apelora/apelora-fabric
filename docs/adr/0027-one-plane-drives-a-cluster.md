# ADR 0027 — One plane drives a cluster: a plane id and epoch recorded in Incus

Status: **accepted** (2026-12-12, owner's standing instruction: decide by best practice and record it) · Date: 2026-12-12

## Context

An Apelora *plane* is one control plane and its workers on one PostgreSQL database. Nothing
stopped two planes from driving the same Incus cluster at once (enterprise readiness review,
item A9). The usual way it happens is a restore: the database is restored from a backup on a
new host ([restore runbook](../runbooks/apelora-database-backup.md), section 8) while the
original plane is still running, or comes back later. Both planes then hold the same designs,
the same jobs and the same Incus identities. Each one's supervisor undoes what the other
changed, and a job left unfinished in the backup runs twice.

Leases, fencing tokens and generations (ADR 0011, A6) cannot see this: they live in the
database, and each plane has its own copy of it. The only thing both planes share is Incus.

What is already in place:

- every change a job sends to Incus asks the job's fence first (`WriteFence`,
  `Provider::fenced`, A6), and is not sent when the fence refuses;
- the worker reaches Incus with the restricted *deploy* identity only (ADR 0003). It may read
  and write anything inside its projects, profiles included, but may not change a project;
- a worker's `/readyz` answers 503 when it should not be given work, and
  `infra/observe/alerts.yml` turns metrics into alerts.

## Decision

1. **A plane has an id and an epoch, in its database.** Migration 0042 adds the one-row table
   `plane`: `id` (a random UUID, made when the migration runs), `epoch` (starts at 1),
   `advance_required`, and who advanced it last and when. A database restored from a backup
   carries the same id and epoch as the original. A new installation gets a new id.
2. **The record lives in Incus, in a dedicated profile.** Each Incus cluster the plane drives
   holds a profile named `apelora-plane` with two keys: `user.apelora.plane.id` and
   `user.apelora.plane.epoch`. It is read and written through Incus's documented profile
   endpoints (`/1.0/profiles`), never its database. A profile is chosen over the project's own
   `user.*` keys because the deploy identity may write it, and a restricted certificate may not
   change a project. So the worker can create the record on its own, also in a registered
   sector, where Apelora holds no administrator identity. The profile carries no devices and is
   never attached to an instance.
   - On the home cluster the profile is in the *record project*: `APELORA_PLANE_PROJECT`, by
     default the first of `APELORA_DEPLOY_PROJECTS`, or `apelora` when that is empty.
   - In a registered sector it is in the first project, by name, that the sector admits.
3. **Every write of the record is conditional.** A new record is created with `POST`, which
   Incus refuses when a profile of that name exists. A changed record is written with `PUT`
   and `If-Match` set to the ETag read just before, so Incus refuses it (412) when someone else
   changed it in between. A writer that loses either race reads the record again and decides
   again.
4. **The record holds the newest epoch of this plane.** The worker compares its database row
   with the record:

   | Record | What the worker does |
   |---|---|
   | None yet (first start, or an existing cluster from before this change) | Writes its own id and epoch, then goes on. |
   | This id, this epoch | Goes on. |
   | This id, an older epoch | Raises the record to its own epoch, then goes on. |
   | This id, a newer epoch | **Stops**: a newer copy of this plane drives the cluster. |
   | Another id | **Stops**: another Apelora installation drives the cluster. |
   | Unreadable (keys missing or not numbers) | Changes nothing on that cluster, and says why. |

   The database row wins over the record only through `advance_required`: while it is set, the
   worker **stops**, whatever the record says. Raising an older record is safe because epochs
   only grow. A plane can raise the record only to an epoch it holds, and every older copy of
   the plane holds a lower one.
5. **The epoch advances by an explicit command, `apelora-control-plane plane advance`.** It is a
   step of the restore runbook, run after the old plane's Incus identities are revoked and
   before the restored worker starts. In one database transaction it locks the row, sets the
   epoch to one more than the highest of its own and the home record's, clears
   `advance_required`, and writes an audit row (`plane.advance`). It then raises the record on
   the home cluster and on every registered sector it can reach, and names any it could not
   reach. The worker raises those later. A record with another id is replaced only with
   `--take-over`. `plane show` prints the row and the home record.
   - `migrate` does not advance the epoch. An upgrade is the same plane, and advancing there
     would stop a worker of the previous release that is still running on the expanded schema
     (ADR 0025).
   - `db-restore-new-host.sh` sets `advance_required` in the restored database, so a restore
     done with the script cannot start driving Incus before `plane advance` has run.
6. **The worker checks the record at three points**, with its deploy identity. Each check reads
   the database row and the record: one `SELECT` and one `GET`.
   - **Before every change it sends to Incus.** The worker's providers carry a plane fence on
     the same `WriteFence` hook as the job lease (A6). A provider now asks each of its fences in
     turn: the plane, then the job's lease. A confirmation is reused for 5 seconds
     (`plane::TIMING.fresh`), so a busy worker reads the record at most once every 5 seconds per
     cluster. The supervisor's own changes go through the same fenced provider.
   - **Before each claim.** A worker whose plane is stopped claims nothing. The jobs stay
     queued for the plane that is current.
   - **Every 15 seconds** (`plane::TIMING.every`) in the background, on the home cluster and on
     every registered sector, so an idle worker notices too, and a plane that becomes current
     again (for example after `plane advance`) resumes on its own.
7. **A stopped worker changes nothing and says why.** It refuses every change and claims no
   job. It logs one error line when it stops, with the reason, and one line when it resumes.
   `/readyz` answers 503 with the reason. `apelora_worker_plane_stopped` is 1, and the example
   alert `ApeloraPlaneStopped` fires after one minute. It keeps running and checking rather
   than exiting: a restart by the service manager would change nothing.
   - A stop decided on any cluster stops the whole worker: being superseded is a fact about the
     plane, not about one cluster.
   - A record that could not be read only holds back changes on that cluster
     (`apelora_worker_plane_current{cluster}` is 0). A home cluster that is down does not stop
     the sectors.
8. **Identities are rotated on restore.** The restore runbook gives the restored plane new
   deploy and admin identities and removes the old plane's from the Incus trust store, at home
   and in every sector, before its worker starts. The epoch is the second line: it covers the
   time before the old identities are revoked, a revocation that was missed, and a plane that
   holds identities it should not.

## Consequences

- Two planes with the same id and epoch are not told apart. That happens when a restore is
  done without the script (for example a point-in-time recovery from WAL) and `plane advance`
  is not run. The runbook makes the command a step of every restore. Rotating the identities
  stops the old plane in that case too.
- A change can still be sent up to 5 seconds after a newer plane advanced (the confirmation
  is reused for that long), and in a sector the newer plane has not reached yet, until it does.
  Incus takes no fencing token. Rotating the identities closes both gaps.
- A worker of a release before this change writes no record and checks none. It is not
  stopped by a newer plane. Upgrade every worker before relying on this.
- Deleting the record project in Incus needs the `apelora-plane` profile deleted first: Incus
  refuses to delete a project that still holds a profile other than `default`.
- The deploy identity can rewrite the record. A holder of that identity can also delete every
  instance, so the record is no defence against it. The record prevents mistakes by honest
  planes; rotating identities is the security control.

## Alternatives

- **The project's `user.*` keys, written with the admin identity.** The deploy identity could
  not create or raise the record. The worker would need the admin identity, which ADR 0003
  keeps out of it, and sectors would have no record at all.
- **A key in the cluster's server configuration.** One record per cluster rather than per
  project. Only the admin identity may write it, and its `GET /1.0` answers a restricted
  identity with an empty configuration.
- **Advance the epoch at every `migrate`.** Automatic, but it stops a still-running worker of
  the previous release during a rolling upgrade, and it does not happen on a restore whose
  schema is already current.
- **Read the record before every request, with no reuse.** Closes the 5-second window but
  doubles the requests a job sends to Incus.
- **Detect a restored database by PostgreSQL's system identifier.** It catches a restore from
  a dump, but not one from a physical base backup, and it is readable only by privileged
  roles.

## Related

- [ADR 0003](0003-incus-identities-and-cluster-join.md): the deploy and admin identities.
- [ADR 0018](0018-deploying-into-a-sector.md): sectors.
- [ADR 0025](0025-schema-changes-expand-then-contract.md): expand migrations.
- [Enterprise readiness review](../design/enterprise-readiness.md), items A6 and A9.
