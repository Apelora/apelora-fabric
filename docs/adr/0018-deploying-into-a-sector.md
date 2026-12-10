# ADR 0018 — Deploying an application into a sector

Status: **accepted; built (sectors slice 2)** · Date: 2026-12-10 · Extends: [ADR 0008 — sectors](0008-sectors.md) · Related: [ADR 0003](0003-incus-identities-and-cluster-join.md), [ADR 0005](0005-access-model.md), [ADR 0009](0009-global-fabric.md), [ADR 0012](0012-tenancy-on-incus-projects.md)

## Context

Slice 1 of ADR 0008 lets an administrator register other Incus clusters as sectors (name, site, address and the name of their credentials) and shows whether each answers. Every application still runs on the cluster the control plane was started against, the *home* sector. The next useful and honest step is to let one application run in another registered sector, end to end, without pretending that the links between sectors (networks, moves, recovery) exist.

What has to be settled:

- how a deployment names its sector, without changing anything for applications that exist today;
- how the worker reaches the right Incus for each job;
- what identity and project Apelora uses in a sector, and how that is checked before anything is queued;
- who may deploy into which sector;
- what is audited;
- what happens while a sector does not answer;
- which features of the home sector a sector deployment does not get yet.

Scale for this slice: a handful of sectors, tens of applications per sector, one control plane and one or a few workers (ADR 0008 "several sectors in one site"). Nothing here changes the per-request cost of a home-sector deployment.

## Decision

1. **An application lives in one sector, chosen at its first deployment.**
   - Plan and deploy requests take an optional `sector`. Absent, it means the application's current sector, or the home sector for an application that was never deployed. The home sector may also be named (`APELORA_SECTOR`).
   - The choice is stored on the application (`applications.sector`, migration 0037; `NULL` is the home sector, so every existing application stays where it is).
   - After the first deployment the sector is fixed. Asking for another one is refused with `409 sector_mismatch` and nothing is saved: moving an application between sectors is the data link of ADR 0008, which is not built.
   - A sector cannot be forgotten while an application is recorded in it (`409 sector_in_use`).

2. **A job's sector is fixed when the job is queued.** `jobs.sector` is copied from the job's application in the same `INSERT`, so retries, operation phases and rolling-update steps go to the same sector, and the Jobs view can show it. Jobs without an application (raw instance requests, scheduled work) are home-sector jobs.

3. **The worker picks the connection per job.** A home job uses the worker's own `APELORA_INCUS_*` connection, as before. A sector job looks the sector up in the database and builds a connection from its address and the worker's own `APELORA_SECTOR_<CREDENTIALS>_CLIENT_CERT`, `_CLIENT_KEY`, `_SERVER_CERT` (and the optional `_TLS_SERVER_NAME`) files. The worker needs the same files as the control plane; nothing secret is stored or queued.
   - A sector that is no longer registered: the job is rejected (retrying cannot help).
   - Files missing or unreadable on the worker: the attempt fails with the variable's name and is retried, then fails.
   - With the mock provider every registered sector is a mock cluster of its own, kept for the life of the process and shared with a worker running in the same process, so a development control plane shows what was deployed there.

4. **Identity and project in a sector: one restricted certificate, projects prepared by the sector's administrator.**
   - Each sector has one client certificate for Apelora, trusted in that sector with `restricted` and the list of projects Apelora may use there. The control plane and the worker both use it.
   - Apelora holds no unrestricted identity for a sector in this slice. So it does not create projects there or change the certificate's project list (ADR 0012 does that on the home sector only). The sector's administrator creates each project with the same baseline as the home sector: `restricted=true`, its own `default` profile with a root disk and a NIC.
   - The project has the same name as on the home sector: an environment's derived name, or a platform deploy project such as `apelora`.

5. **The sector is checked before anything is saved or queued.** On every plan and deploy into a sector, the control plane reads the sector through its identity within the probe budget. The project must be visible to that identity and must be `restricted=true`. Otherwise the request is refused with `409 sector_not_ready` (or the Incus error code, naming the sector, when it does not answer) and nothing is saved. Servers → Sectors shows the same check for every project the sector admits, so an administrator sees a missing project before anyone deploys.

6. **Who may deploy into which sector: two keys in Apelora, a third in Incus.**
   1. As before, the person needs `application.deploy` (and `application.create` for a new application) on the application's organisation, project or environment.
   2. The sector must admit the application's Incus project. People with `cluster.manage` (infrastructure, platform scope) keep that list per sector (`PATCH /api/v1/sectors/{name}`, audited `sector.update`). A newly registered sector admits no project. The home sector keeps today's rule: `APELORA_DEPLOY_PROJECTS` or a project an environment owns.
   3. Incus itself refuses any project that is not on the sector certificate's list.

   So tenants choose among the sectors infrastructure administrators opened to their environment, and nobody gains reach by registering a sector. The choices are listed per application (`GET /api/v1/applications/{name}/sectors?project=…`) for anyone who may design or deploy it, without probing the sectors. A sector branch in role bindings (to operate one sector's servers, like hardware pools) waits until there is something to operate per sector.

7. **Audit.** `application.deploy.requested` records the sector. `sector.update` records the projects before and after. The sector is on each job row and on the worker's log lines for the job (`sector=`), next to the request id.

8. **A sector that does not answer affects only its own applications.**
   - Plans and deployments into it are refused, and nothing is saved.
   - Queued jobs fail their attempts and are retried with the usual backoff (2, 4, 8 … up to 300 s) until their attempts run out, then they are failed. The Studio's progress and the Jobs view show each attempt's error.
   - The application's status answers `502`/`503` for that application only. The applications list shows it as unknown (stale), not missing.
   - The home sector has its own connection and its own jobs and is not slowed except by a worker that is busy with a sector job: each Incus call gives up after 5 s to connect and 20 s overall. More workers, and later workers assigned to sectors (`APELORA_WORKER_SECTORS`, ADR 0008), keep them apart.

9. **What a sector deployment does not get yet.** It gets plans, conflicts, create, keep, resize, remove, rolling updates, rebuilds, Start, Stop and Restart, status in the Studio and the Console, and job retry and cancel. It does not get the following; each is refused or warned before anything is saved:
   - **Volumes:** refused (`400 sector_unsupported`). Pool classes, snapshots, backups and restores are configured for the home sector.
   - **Enforced connections, service addresses and published ports:** not enforced, with the plan warning a home sector without an uplink already gives. Networks are configured for the home sector.
   - **Quotas:** a deployment whose environment, project or organisation has a quota is refused (`409 sector_quota_unsupported`). Usage is read on the home sector only, so a sector deployment would not be counted.
   - **Moving replicas between servers** (the Migrate operation): refused (`409 sector_operation_unsupported`).
   - **The replica supervisor:** no restoring lost replicas, restarting crashed ones, port checks, recovery after a failed server, or rebalancing. It reads only home-sector deployments.
   - **Console inventory, instance pages and terminals:** they still show the home sector.

## Consequences

- An application can run in another Incus cluster through the same plan, deploy, operate and status paths. The audit, the job queue and the API stay single.
- `list_deployments`, which every home-sector loop reads (supervisor, recovery, network resync, evacuation checks), returns home-sector deployments only. A loop that wants sectors has to ask for them, so no home-sector mechanism acts on another cluster by accident.
- Operators keep one more list (projects per sector) and put the sector identity's files on the worker hosts as well as the control plane.
- The pin to one sector makes a later move explicit: it will be a job that changes `applications.sector` once the target is healthy (ADR 0009 §5).

## Out of scope (later slices)

Networks between sectors and sites (OVN interconnection), moving or copying applications and volumes between sectors, replicas of one application spread over sectors, placement that picks a sector, the same application in two sectors behind one address, an unrestricted identity per sector (project preparation, quota mirroring, evacuation), quotas counted across sectors, workers assigned to sectors, supervision and health checks in sectors, and Console inventory per sector.

## Alternatives considered

| Option | Why not |
|---|---|
| The sector on the deployment record only, not on the application | One application could end up in two sectors by accident; every loop would have to compare records. Pinning makes a move a deliberate later action |
| The sector in each job's payload | Every handler and payload type would need it, retries and operation phases would have to copy it, and it would not be queryable. A column filled from the application cannot be forgotten |
| A sector scope in role bindings now | It answers "who may operate this sector's servers", which nothing in this slice does. Tenants are already scoped by environment; the sector's project list says where an environment may run |
| Give Apelora an unrestricted identity in each sector, to prepare projects as on the home sector | More reach in every cluster for one convenience. It can come with the slice that needs it (evacuation, quotas in sectors) |
| Supervise sector deployments now | The supervisor's decisions (substitutes, fencing, load balancers) depend on networks and storage that sectors do not have in Apelora yet. Restoring replicas without them would be half a feature |
