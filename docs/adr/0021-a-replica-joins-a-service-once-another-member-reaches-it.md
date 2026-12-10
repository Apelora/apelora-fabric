# ADR 0021 — A replica joins a serving service address once another member reaches it

Status: **accepted** (2026-12-10, owner's standing instruction: decide by best practice and record it) · Date: 2026-12-10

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
