# ADR 0029 — Apelora reaches Incus through every member, not one

Status: **accepted** (2026-12-12, owner's standing instruction: decide by best practice and record it) · Date: 2026-12-12

## Context

Every member of an Incus cluster serves the whole REST API: a request about an instance on
another member is forwarded by Incus to that member. Apelora nonetheless reached each cluster
through one address, `APELORA_INCUS_URL`. When that member failed, the control plane and the
worker could not reach Incus at all. No replica was replaced, no server was fenced, and no job
ran, until someone pointed the setting at another member and restarted both services
([availability and recovery](../architecture/AVAILABILITY-AND-RECOVERY.md), row S10). A cluster
that is meant to survive the loss of any member depended on one of them. Every member-failure
drill so far had stopped a different member, so this was never seen.

What the design has to respect:

- **TLS verification stays on for every address.** Apelora trusts either one pinned server
  certificate or the authorities in `APELORA_CA_BUNDLE` (ADR 0019), never public roots.
- **A change must not be applied twice.** Jobs read the state before they act again, but a
  request that may already have been applied must not be sent again blindly.
- **The fences hold.** Every change asks the plane fence (ADR 0027) and the job's lease (A6)
  before it is sent.
- **REST API only.** Nothing reads or writes Incus's database.

## Decision

1. **Several addresses.** `APELORA_INCUS_URL` takes one or more `https://` addresses of the
   cluster's members, separated by commas, in the order they are tried. One address keeps working
   as before. The install guide asks for at least two.
2. **The members' addresses are also learnt from the cluster.** After the first request that
   succeeds, and then every 5 minutes, the client reads Incus's member list
   (`GET /1.0/cluster/members?recursion=1`) and adds each member's address (its `url`, which is
   the member's `cluster.https_address`) after the configured ones. At most 32 addresses are kept.
   `APELORA_INCUS_MEMBER_DISCOVERY=off` turns this off, for clusters whose member addresses are on
   a network Apelora must not reach. Both sources are used because each covers what the other
   cannot. The list works at start, when the member that would be asked for the others is already
   down, and when the cluster addresses are not reachable from Apelora. The member list covers
   members added later, without a change of settings. When a configured loopback address already
   leads to the Incus on this machine, that member's own address is left out: a request that got
   no answer there would only wait for the same server a second time.
3. **One identity and one trust for every address.** Each address gets its own HTTP client, built
   from the same client certificate and the same trust. With a pinned certificate this works
   because the members of an Incus cluster all serve the one *cluster certificate*
   (`/var/lib/incus/cluster.crt`); the TLS server name (`APELORA_INCUS_TLS_SERVER_NAME`, the name
   in that certificate) applies to all of them. On the lab, all four members presented the same
   certificate (SHA-256 `F2:66:78:…:21:CF`, Incus 7.7). With `APELORA_INCUS_TRUST=ca`, each
   member's certificate must chain to the bundle and name the TLS server name, or, without one,
   the address dialled. An address that presents any other certificate is treated as an address
   that cannot be reached: it is skipped, and verification is never relaxed.
4. **When the client moves to another address.**
   - **No connection** (refused, unreachable, no TCP connection or TLS handshake within 5 seconds,
     or a certificate that fails verification): the request never reached Incus, so it is sent to
     the next address, whatever it is.
   - **No answer** after the request was sent (the answer limit ran out, or the connection broke
     before the whole answer came): a read is asked at the next address. A change is **not** sent
     again, because Incus may have applied it. Its error goes to the caller (the job, whose next
     attempt reads the state first), and the requests after it go to the next address.
   - **An answer**, whatever its HTTP status, 5xx included: Incus is reachable there. The client
     stays, and the error is the caller's.
   - The address that answered stays in use until it fails in turn. The client does not return to
     the first address on its own.
   - Connections are kept alive with TCP keepalive (10 seconds idle, then a probe every 5 seconds,
     3 probes), so a connection to a member that vanished is dropped instead of being reused.
5. **Operations are waited on through any member.** Incus records each operation, with the
   member that runs it, in the cluster database, and any member forwards a read of the operation,
   a wait on it and its websockets to that member (`operationGet` and `operationWaitGet` in
   `cmd/incusd/operations.go`). Incus runs an instance's operations on the instance's own member,
   forwarding the request there. So an operation for an instance on a member that is still up can
   be waited on through another member after a switch. An operation that ran on the lost member
   cannot. Its wait fails, and the job's next attempt reads the state. An exec session opens its
   websockets at the address its exec request was answered at.
6. **A switch never skips a fence.** Each attempt at each address asks every fence again before it
   is sent: the plane fence first, then the job's lease. A fence that refuses at the second address
   stops the request there. The plane fence reads its record through the same addresses.
7. **The same for every connection.** The deploy identity, the admin identity and each registered
   sector have their own list and their own address in use. A sector's registered address comes
   first, and its members' addresses are learnt after it.
8. **Said and counted.** Moving to another address logs one warning,
   `incus: moved to another member's address`, with the connection, the old and new address and
   the reason. Learning new member addresses logs one info line. The metrics are
   `apelora_incus_endpoint_position{connection}` (the place of the address in use in the list, 1
   for the first one in `APELORA_INCUS_URL`), `apelora_incus_endpoints{connection}` (how many
   addresses the connection knows) and `apelora_incus_endpoint_switches_total{connection}`.
   Addresses are not metric labels, as no Apelora metric is labelled by an identifier; the log
   line names them. Error messages that reach the API still
   never name an Incus address.

## Consequences

- Losing the member in use costs time before the client moves. A request that was waiting on a
  connection to it waits out its answer limit (20 seconds, 40 seconds for the instance list, 120
  seconds for a create or a rebuild).
  A connection attempt to an address that does not answer costs up to 5 seconds. The lab
  measurement is in [availability and recovery](../architecture/AVAILABILITY-AND-RECOVERY.md),
  row S10.
- A change that got no answer from the lost member fails once, and its job retries it.
- Another address does not help when a member is slow, not lost: whichever member is asked for the
  instance list asks all the others, gives each 30 seconds, and then answers without the slow
  one's part. The client waits longer than that, and applications with an instance Incus could
  not read are left alone until it can.
- When the slow member leads Incus's database, changes are slow through every address, because each
  step of a change asks that database. On the lab, with 200 ms of delay, starting one container took
  Incus 166 seconds instead of 2.3. Apelora's request gives up after 20 seconds, Incus goes on with
  the start, and the job's next attempt finds out how it stands. A longer limit would not help.
- The order of the addresses matters. Put the members nearest to Apelora first. In a cluster that
  mixes architectures, OCI modules are placed on the architecture of the member Apelora talks to
  (lessons learned, Incus), so after a switch that can change. List members of the same
  architecture first.
- A member's API must listen on an address Apelora can reach (`core.https_address`). The lab's
  added members listened only on their cluster address. `scripts/test-cluster/connected-member.sh`
  makes each listen on every address, as the first member does.
- A removed member's address stays in the list until the services restart. Trying it costs a
  refused connection, or 5 seconds when the address no longer answers at all.

## Alternatives

- **A virtual address or load balancer in front of Incus** (an address that moves between members, DNS round robin, an HTTP
  balancer). It adds a component to install and keep available, and a balancer that checks only
  TCP keeps sending requests to a member whose daemon is stuck. An exec session's websockets must
  reach the member that answered the exec request, which a balancer does not guarantee. A single
  address pointing at such a balancer still works, for those who run one anyway.
- **Only the members' list.** A start with the one configured member down could never learn the
  others.
- **Only the configured list.** Members added later are not used until the settings change.
- **Sending a change again at the next address after a timeout.** It can apply the change twice
  (two creates, two restarts). The jobs already retry after reading the state.
- **Checking every member in the background and choosing the best.** More requests to Incus for
  little gain: the address in use is checked by every request anyway.

## Related

- [ADR 0003](0003-incus-identities-and-cluster-join.md): the deploy and admin identities.
- [ADR 0018](0018-deploying-into-a-sector.md): sectors.
- [ADR 0019](0019-certificates-and-tls.md): pinning and trust by authority.
- [ADR 0027](0027-one-plane-drives-a-cluster.md): the plane fence.
- [Availability and recovery](../architecture/AVAILABILITY-AND-RECOVERY.md), row S10.
