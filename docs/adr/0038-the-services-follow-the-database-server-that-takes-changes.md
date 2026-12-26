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
6. **While the standby is away, changes are refused, not left waiting.** Each service asks every two
   seconds whether a standby is connected and whether a commit has waited for three. Then a change is
   answered `503 changes_wait` at once, and reading uses up to four connections of its own.
   Otherwise the waiting changes would take every connection, and reading would stop too. The worker
   refuses nothing: its jobs wait.
7. A request waits for a connection for at most 10 seconds. Before, it was 30.

## Alternatives

- **Point the running service at the new server.** The driver has no time limit of its own. A
  connection that was busy when its server vanished keeps its place among the ten until TCP gives
  up, after many minutes. A start takes a second and is tested every day.
- **An address that moves between the servers.** Both can hold it when they lose sight of each other.
- **A proxy in front of both.** One more part to run twice, to secure and to upgrade.
- **Ending the sessions that wait, to get their connections back.** The change is then on the first
  server although nobody was told, and a repeated request would find it there and confirm it.
- **Asynchronous replication.** Nothing waits when the standby is lost, but a promotion loses the
  last changes that people were told had happened. Incus would then hold instances that Apelora does
  not know.

## Consequences

- Terminal sessions end when the database server changes, as when a control plane stops.
- While the standby is lost, nobody can sign in or revoke a credential either. **Health**, the log and
  a metric say why, and the runbook says how to let the first server go on alone.
- What reading itself records does not wait: when a credential was last used, and, on the reading
  connections, who exported the audit trail. If the first server is lost before the standby is back,
  the last of those records are lost with it.
- With one server in `DATABASE_URL`, nothing changes.
