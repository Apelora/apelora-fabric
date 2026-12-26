# ADR 0036 — Terminal tickets and open sessions are recorded in the database

Status: **accepted** (2026-12-26, owner's standing instruction: decide by best practice and record it) · Date: 2026-12-26

## Context

A terminal starts in two requests. The first asks for a ticket, and the second opens a websocket
with it. The control plane kept the tickets and the open sessions in its memory. That is right for
one process and wrong for two behind a load balancer:

- The second request can reach the other process, which does not know the ticket.
- The Sessions page shows only what one process serves.
- An administrator who must cut somebody off gets "not found" when the other process serves the
  session.
- The limits per person count per process.

## Decision

1. **One table holds the tickets and the open sessions** (`remote_sessions`, migration 0054). It
   has the ticket's SHA-256, never the ticket. It has nothing that was typed or shown.
2. **A ticket is spent by one statement** that also names the process which now serves the session.
   Of two processes that get the same ticket, one succeeds.
3. **The person is looked up again when the ticket is spent.** The record holds the groups, the
   second factor and the sign-in from when they asked. Their roles are read from the database.
4. **A process says every ten seconds which sessions it still serves.** A session that nobody has
   reported for 45 seconds is not listed and does not count towards a limit: most likely its process
   is gone. It may only have lost its way to the database, so the session can still be ended by its
   id. A process ends a session of its own that has no record, because nobody else could.
5. **Ending a session is a mark on its record.** A process that serves sessions looks once a second
   whether one of its own is marked. So it ends within about a second, whichever process was asked.
6. **The limits per person are counted in the database**, one request of a person after the other.
7. **A session also ends when the way its person signed in is turned off:** local accounts, or the
   identity provider. Turning a directory off, changing its address or removing it revokes the
   sign-ins of its people, which ends their sessions too. So does losing a second factor that a
   policy asks for.
8. The record goes when the session ends. The audit trail is the history. Every ten minutes a
   process removes unused tickets that expired ten minutes ago, and sessions that were not reported
   for ten minutes. Each such session gets its `session.close` in the audit trail, with the reason
   `process-gone`.
9. **What a session runs is checked when its ticket is spent.** A record that names no program
   Apelora offers for that kind of session opens nothing.

The connection itself cannot move. When a process stops, its sessions end.

## Alternatives

- **Send a browser always to the same process** (a sticky load balancer). It solves only the first
  problem. The list, the ending and the limits stay wrong, and it makes a set-up mistake a security
  problem.
- **`LISTEN/NOTIFY` for ending sessions.** It saves up to a second. It costs each process one more
  database connection for good, and a connection pooler in transaction mode swallows it without a
  word. Looking once a second needs an index lookup, and only while the process serves sessions.
- **A ticket that carries everything, signed.** It needs a key that all processes share, and still a
  record of which tickets are spent.

## Consequences

- Opening a session needs a few more statements. A process that serves sessions sends one small
  query a second.
- When the database does not answer, no session opens. Open ones go on until three checks of the
  person's access have failed, as before. A session ended through another process goes on until the
  database answers again, or until those checks fail.
- A process that crashes leaves its sessions on the list for up to 45 seconds.
- During an upgrade, a process of the release before this one still keeps its sessions to itself.
