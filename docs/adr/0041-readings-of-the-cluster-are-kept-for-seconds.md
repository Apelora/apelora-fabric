# ADR 0041 — Readings of the cluster are kept for seconds, and control planes can share them

Status: **accepted** (2026-12-31, owner's request: cache expensive queries instead of computing them for everyone) · Date: 2026-12-31

## Context

The list of applications, an application's page and every open design ask again every five seconds. Each
of them needs what the cluster runs, and each request read it from Incus. On the lab, one such reading
took 0.8 to 4.8 seconds for 45 instances, and 16 at once took 12 seconds. The answer is the same for
everyone, whatever they may see of it. So the cost grew with the number of people who looked, and a
crowd of them would have kept Incus from its own work.

The other expensive questions went to PostgreSQL, and there the cause was missing indexes and statements
that read whole tables. Those were repaired. A cache in front of a slow query hides it.

## Decision

1. **Each control plane keeps its last reading** of what a sector runs for two seconds
   (`APELORA_INVENTORY_CACHE_SECS`, 0 to 60), and of what the servers have left for ten. However many
   ask, one reads. The others wait for that reading, or get the one before while it is less than three
   times its age limit old.
2. **Only pages that show something use it.** A plan, a deployment, an operation, archiving and every
   other check before a change read Incus. A change decided on an old reading could replace or remove a
   running module.
3. **What a person may see is never kept.** Roles, sessions and policies are read from the database for
   every request, so a role that is taken away ends at the next request.
4. **A page never contradicts itself.** An application's page also shows its jobs. When one of them
   changed after the reading was begun, the cluster is read again. Every page says when its reading was
   made (`observedAt`).
5. **A failure is kept for a second**, so the people who waited for it do not each try again in turn.
6. **Several control planes can share the readings** through a Redis or Valkey server
   (`APELORA_CACHE_URL`). One of them takes a turn to read, and the others wait for its result, for six
   seconds at most. One control plane does not need this, and nothing requires it.
7. **The shared cache is never needed.** Requests to it have half a second. After a failure it is left
   alone for five seconds and each control plane reads for itself. It holds copies only: no session,
   lock, job or counter lives there. Those stay in PostgreSQL ([ADR 0037](0037-limits-on-guessing-are-counted-in-the-database.md)).
8. **Its keys name what wrote them**: the database's plane, the Incus address, the identity that read it,
   the exact release and the form of the value. So two installations can use one server, and two releases
   never read each other's values during an upgrade.
9. **The connection follows the rule of the database's**: TLS with a checked certificate, or this host.

## Consequences

- A page can be two seconds behind, and on a slow cluster up to six while a new reading is made.
- Whoever can write to the shared cache can make pages show something wrong. They cannot change what
  Apelora does, because no decision reads it. The server needs a password and belongs on the management
  network.
- The readings hold names, addresses of images and labels of instances, no secrets.
- `apelora_cache_reads` counts where readings came from, and `apelora_cache_shared_failures` the requests
  the shared cache did not answer.

## Alternatives

- **A cache that Apelora needs**, with sessions and queues in it. That is a second store to back up, and
  its loss would stop Apelora. PostgreSQL already does this work.
- **Only the shared cache, no copy in the process.** Every page would then make a trip to it, and a single
  control plane would need another server.
- **Following Incus's events** instead of reading. The stream says that something changed, not what the
  state is, and it breaks when a member is lost. The reading would still be needed. It can shorten the
  delay later.
- **Keeping the answers to database queries.** With indexes they take less than a millisecond, and they
  depend on who asks.
