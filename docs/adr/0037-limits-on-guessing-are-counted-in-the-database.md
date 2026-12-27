# ADR 0037 — Limits on guessing are counted in the database

Status: **accepted** (2026-12-26, owner's standing instruction: decide by best practice and record it) · Date: 2026-12-26

## Context

Every rate limit was counted in the memory of one control plane process. With several processes
behind a load balancer, each limit allows as many times more as there are processes. The limits do
two different things:

- Some protect a process from too many requests: the public limit and the limit on changes. Each
  process needs its own.
- Some slow down guessing, or what is asked outside: sign-in attempts and refused credentials per
  client address, and image look-ups per caller. For these the number of processes must not matter.

## Decision

1. **The second kind is counted in PostgreSQL**, in the table `rate_limits` (migration 0055). A row
   holds the time at which that caller's allowance is full again. One statement takes from it, so
   two processes cannot both take the last one.
2. **The first kind stays in memory**, per process. With N processes a caller can get up to N times
   the configured rate.
3. **Requests with a good token cost nothing more.** A process counts a refused credential in the
   database when it refuses it, and learns then what the others have refused. So a client that
   guesses through N processes gets at most one guess more in each of the others than the limit says.
4. **Sign-in attempts use the same kind of limit as the others:** ten at once, then one every six
   seconds. Before, it was ten in any minute. The rate over time is the same. A person waits
   seconds, not up to a minute.
5. The table is unlogged. A crash of the database empties it, which gives minutes of allowance back.
   Every ten minutes a process deletes the rows that are full again.
6. When an attempt to sign in cannot be counted, it is refused. A refused credential that cannot be
   counted for all is counted in the process, with a warning.
7. **The same refused token again is not another guess** (amended 2026-12-27). Each process counts it
   at most once a minute for its address. A page left open and a script with an expired token
   repeat themselves; before, either of them shut out everybody else at the same address.
8. **A proxy on the control plane's own host is believed without a setting** (amended 2026-12-27).
   That is the installation the guides describe. Before, all its browsers were one address,
   so one visitor could use up the allowance of all. Who can connect from that host can claim any
   address, and so avoid the limits per address; the lock of an account after five wrong passwords
   holds all the same. `APELORA_TRUSTED_PROXIES` replaces this default; empty believes nobody.

## Alternatives

- **Divide each limit by the number of processes.** It needs a count of the running processes. A
  browser that keeps its connection to one process gets only its share, so people are refused early.
- **Count every request in the database.** It adds a write to every request, to protect the thing
  that answers it.
- **Limit in the load balancer.** It does not know which credentials were refused or who is calling,
  and it makes a security control part of a file that every installation writes for itself.

## Consequences

- Each refused credential and each sign-in attempt costs one small statement.
- Two image look-ups of one caller may run at a time in each process, so 2 × N in all. The number per
  minute holds over all of them.
