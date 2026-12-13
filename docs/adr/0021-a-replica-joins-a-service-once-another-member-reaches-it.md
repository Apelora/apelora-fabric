# ADR 0021 — A replica joins a serving service address once another member reaches it

Status: **accepted** (2026-12-10, owner's standing instruction: decide by best practice and record it; amended the same day with point 6, the checks after joining) · Date: 2026-12-10

## Context

A service address is an OVN load balancer over a module's replicas (ADR 0004). OVN checks each
backend's port, but it sends that check from the chassis (the member) that hosts the backend. A
replica can therefore pass its health check while the path to it from the other members is
broken: a binding or tunnel that has not settled after the replica moved, for example.

That happened once on the lab (2026-10-26, issue #51): after a member was restored, the replica
that moved back to it was unreachable from the other members for at least 11 s while OVN
reported it online, and about 40 % of the requests to the service address failed. Five later
runs of the same scenario were clean, the last two on Incus 7.6 and 7.7. The cause was not
found, so the fix cannot target it; it has to stop such a replica from getting requests.

Apelora already takes a replica out of its service address before Incus moves it (the drain,
`instance_drains`), and puts it back at the next `network.sync` once it runs and has its address.
That moment, when a replica is added to a load balancer that already serves, is where a check
belongs.

## Decision

1. **Before `network.sync` adds a replica to a service address that other replicas already
   serve, an instance on another member must reach the replica's port.** This covers a replica
   that moved back after a restore, one that moved away in an evacuation, a substitute, a new
   replica and a rolling update's replacement. A service address that serves nothing yet (a
   first deployment) is not delayed: holding its only replicas back would leave nothing serving.
2. **The check runs from the instances that really use the module.** The checkers are running
   instances of the modules connected to it over TCP on a port, on online members other than
   the replica's, one per member. The application's network rules let exactly these through.
   Each opens a TCP connection to the replica's own address on its connection's port, inside the
   instance, through the readiness-command mechanism the worker already has (Incus exec as an
   unprivileged user, `APELORA_PROBE_UID`). It uses the instance's `bash` (`/dev/tcp`) or `nc`.
   No new privilege, no helper instance, and nothing outside the Incus API.
3. **Every checker must get an answer.** One that gets none (refused, or no answer within 5 s)
   keeps the replica out. A checker that cannot run the check (no tool, Incus refused the exec)
   says nothing about the path and is ignored. With no checker on another member, or none able
   to check, the replica joins as before and the worker logs that it was not checked.
4. **Held for at most 120 s, then it joins anyway** with a warning in the worker's log. The
   checkers' own trouble must not keep capacity out for good, and OVN's own health check still
   guards the replica once it is in.
5. **The reason is visible.** While held, the sync fails its attempt with `waiting for <replica>
   on <member> to answer <checker> on <member> at port <port> (…)`, which is the `network.sync`
   job's error, so it retries (2, 4, 8, 16 s, then the supervisor's minute). The worker counts
   each decision in `apelora_supervisor_actions_total{action="rejoin_check"}` with outcome
   `passed`, `held`, `hold_ended` or `unchecked`.
6. **After joining, the checks go on (amended 2026-12-10).** A check before joining cannot see a
   path that breaks after it, which is what the lab showed (see Consequences). The worker that
   holds the supervisor's lease runs a reachability watch every 10 s. It checks each replica in
   a service address from the same checkers as above: every 10 s for the first 5 minutes after
   the replica joined, then at the health cadence (`APELORA_SUPERVISE_SECS`).
   - **Taken out** when a checker gets no answer while OVN's check from the replica's own member
     passes, the replica answers a connection to its own address from inside itself, and the
     same checker still reaches another replica of the service. Without that last answer the
     checker's own trouble cannot be ruled out; without the answer inside the replica, its
     application may simply have stopped, which OVN's check notices only about 10 s later (the
     lab showed this: a closed port was taken for a broken path). A replica with no tool inside
     to tell needs two failed checks in a row. The last replica that answers is never taken
     out. A replica on a member Incus does not report online is not checked and does not count
     as answering: OVN's state for it is stale, and the member-failure path owns it (the lab
     showed the watch checking a replica on a member that had just been force-stopped).
   - **How:** a drain recorded by `supervisor:unreachable` (the same mechanism as before a move,
     so the sync leaves it out), the audit action `application.replica.unreachable` with the
     checker, its member, the port and the reason, and a network sync.
   - **Put back** when the checkers reach it again, when no checker is left, or when it does not
     answer inside itself either (then it is the health check's to find and restart): the drain
     ends, `application.replica.reachable` is audited, and the sync lets it join after the check
     before joining (point 1). While it stays unreachable, the watch renews its drain so the
     15-minute limit on drains does not put it back.
   - Counted in `apelora_supervisor_actions_total{action="reach_watch"}` with outcome `passed`,
     `unchecked`, `inconclusive`, `taken_out`, `kept_out` or `put_back`.

## Consequences

- A replica whose path from the other members is broken no longer receives a share of the
  service's requests while OVN calls it healthy, for the first 120 s after it joins.
- Joining costs one exec per other member that runs a connected instance, a few milliseconds
  each when the path works. The checks run side by side.
- A module reached only through a published port, or only over UDP, has no checker: its
  replicas join unchecked, as before.
- A replica that Incus moves without a drain stays in the load balancer throughout, so it is
  never "joining" and is not checked. Evacuation and restore through Apelora always drain.
- **Not enough on its own (lab, 2026-12-10).** With the path broken on purpose, the returning
  replica was held out and joined once it was fixed. But in one of four ordinary runs the #51
  symptom came back: the replica answered the check, joined, and 8 s later every request the
  load balancer sent it failed for at least five minutes while OVN called it online. Either the
  path broke after the check, or only the path through the load balancer was broken. Issue #51
  stays open; the next step depends on which (see current-state.md).
- **The watch after joining (point 6) checks the direct path only.** A checker opens a
  connection to the replica's own address. If the fault is only on the path through the load
  balancer (the translated address on the client's member), the watch cannot see it: a request
  to the service address cannot be sent to one chosen backend. The #51 recurrence did not show
  which path was broken, because the demo's probe of the replica's own address then measured
  the other replica. `scripts/test-cluster/path-capture.sh` now snapshots both paths when
  requests fail, so the next recurrence will tell.
- The watch costs one exec per checker for each replica every 10 s for 5 minutes after it
  joins, then one per health interval; and, only when a check fails, one more to the other
  replica and one inside the replica.
- The hold lives in the worker's memory. A worker that restarts, or another worker that takes
  the next attempt, starts the 120 s again; the hold is still bounded.

## Alternatives

- **Rely on OVN's health check.** It runs on the backend's own member; issue #51 shows it can
  pass while other members cannot reach the backend.
- **A helper instance per member to send checks from.** Adds instances, images and rules to
  every application for a check the existing consumers can make.
- **Checks from the worker host or the members' own network stack.** They do not go through the
  application's OVN network the way consumers do, and would need access the worker does not
  have.
- **Hold until the check passes, without a limit.** A checker with its own trouble would keep a
  healthy replica out for good.

## Amendment (2026-12-12): which instance a returning member's replica slot keeps

When a failed member returns, a replica slot holds two instances: the original, back on its
member, and the substitute that served while it was away. The supervisor kept the one that keeps
replicas on different members, then the original name, and retired the other at once. On the lab
(S10 drill, Incus 7.7, four members) that retired the substitute that served the service address,
while the original first had to settle (`JOIN_SETTLE`) and pass the check of point 1 before it
could join. The service ran on one replica fewer in between, and with a single replica that wait
would have left nothing serving.

1. **Spreading still decides first.** The slot keeps the instance on the member with the fewest
   other replicas of its module.
2. **When spreading does not decide, the slot keeps the instance that serves the service
   address.** That is usually the substitute. The original is then deleted without ever joining:
   no load balancer change, no check, no settling, and no exposure to the path fault of issue #51
   on a member that has just come back. The original name is the last tie-break.
3. **The other instance is retired only once the one kept serves.** When the kept instance is not
   a backend yet and the other is, the supervisor waits: the next network sync lets the kept one
   join (after settling and the check of point 1), and the pass after that retires the other,
   which leaves the service address before its delete (`leave.rs`). The worker logs
   `supervisor: duplicate replicas; the one kept joins its service address before the other is
   retired` while it waits.
4. Who serves is read from the application's load balancers: each backend's description starts
   with its instance's name. A module without a service address is decided as before.

Tests: `a_returning_member_keeps_the_substitutes_that_serve_when_spreading_does_not_decide` and
`a_substitute_is_retired_only_once_the_replica_kept_serves_again` (`supervisor.rs`). Both branches
were run on the lab (Incus 7.7, four members): point 2 by `connected-member.sh run` (2026-12-12),
point 1 and point 3 by `connected-member.sh run beside` (2026-12-12 and 2026-12-13: the original
rejoined 30 to 45 s after its member's start, then the substitute left; no request failed).

Consequences: a substitute's name (`<replica>-s<n>`) can stay after its member returns. Its slot,
labels and service address are those of the replica it stands for, so nothing else changes. A kept
instance that never joins (the reachability watch keeps it out) leaves the other in place, which
keeps serving; the duplicate costs capacity, not availability.
