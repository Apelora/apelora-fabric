# ADR 0038 — The services follow the database server that takes changes

Status: **accepted** (2026-12-26, owner's standing instruction: decide by best practice and record it) · Date: 2026-12-26

## Context

Several control planes and workers survive the loss of a host, but they share one PostgreSQL
server. [ADR 0024](0024-enterprise-roadmap-decisions.md) asks for a synchronous standby. When the
standby is promoted, the services must find it, and must never write to the old server again.

## Decision

1. **`DATABASE_URL` names both servers**, in PostgreSQL's own form (`host1:5432,host2:5432`), so the
   client tools read the same URL. Each server must meet the rules for the connection (ADR 0019).
2. **A service uses the server that is not in recovery.** If two take changes, it uses the one with
   the higher timeline, because a promotion raises it. It logs which one to stop. Servers that hold
   different databases are refused at start.
3. **Once another server has taken over, the service stops**, and systemd starts it again on the new
   one. A running service asks every five seconds, and every second while its own server does not
   answer.
4. **Nothing promotes by itself.** A person promotes the standby, or a failover manager that the
   administrator runs. Two servers alone cannot tell a lost partner from a cut cable.
5. **Replication is synchronous.** A server that is cut off then confirms nothing, and the promoted
   one has every change that was confirmed.
6. A request waits for a connection for at most 10 seconds. Before, it was 30.

## Alternatives

- **Point the running service at the new server.** The driver has no time limit of its own. A
  connection that was busy when its server vanished keeps its place among the ten until TCP gives
  up, after many minutes. A start takes a second and is tested every day.
- **An address that moves between the servers.** Both can hold it when they lose sight of each other.
- **A proxy in front of both.** One more part to run twice, to secure and to upgrade.
- **Asynchronous replication.** Nothing waits when the standby is lost, but a promotion loses the
  last changes that people were told had happened. Incus would then hold instances that Apelora does
  not know.

## Consequences

- Terminal sessions end when the database server changes, as when a control plane stops.
- While the standby is lost, changes wait, and so do sign-ins and revoking a credential. Reading goes
  on: the record of when a credential was last used does not wait, so a crash may lose the last
  moments of it. An administrator must see that, and must be able to let
  the first server go on alone. Both are still to be built.
- With one server in `DATABASE_URL`, nothing changes.
