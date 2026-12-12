---
name: incus-networking
description: Use for Incus bridges, VLANs, OVN, service discovery, load balancing and Studio port mapping.
---

# Incus Networking and Typed Connectors

## When to use

Use for Incus bridges, VLANs, OVN, service discovery, load balancing and Studio port mapping.

## Required workflow and guardrails

- Model typed logical terminals (HTTP, TCP, Postgres) as desired service contracts, not direct physical wires.
- An Incus local bridge does not automatically form a cross-host overlay; validate LAN/VLAN reachability across members.
- For advanced multi-tenant overlays use documented Incus OVN/OVS, forwarding, ACLs, and load balancers only as an explicit architecture choice.
- A service replica is not HA if ingress remains a single failure point; inspect ingress/DNS availability and client routing.
- Enforce deny-by-default graph connection policy where appropriate; scope network resources by project and prevent cross-tenant access.
- Generate deterministic network changes and perform dry-run/diff before writes; never bind to unauthorized host ports.
- Verify health checks and failure drains before marking a network path ready.
- OVN load balancer health checks run on the backend's own chassis: a dead member's backends stay "online". Read `GET …/load-balancers/<addr>/state` (`backend_health`); `unknown` means OVN has not checked the backend: normal for about one check interval (5 s) after a backend is added, a lost check when it lasts longer (seen on Incus 7.7 once after an instance restart). A plain load-balancer update keeps the check on Incus 7.7 (REAL INCUS TESTED 2026-12-11, `join-gap.sh`); toggling `healthcheck` off and on resets *every* backend to `unknown` for about 5 s, in which OVN cannot take a failing backend out. So Apelora never toggles after a change: the supervisor re-applies it only as a repair (`services/deployment-worker/src/check_repair.rs`), when a backend of a running replica on an online member stays `unknown` for `CHECK_GRACE` (15 s = 3 × `HEALTH_CHECK_INTERVAL_SECS`, counted from the later of first sight and the last sync or repair) or has no entry in the state, never while a sync of the application is queued or running (the toggle PUTs the whole load balancer back), at most once per grace per load balancer, followed by a sync (a concurrent sync's change could be written over); counted as `action="health_check_repair"` (`repaired`, `failed`). Mock knobs: `MockNetwork.unchecked`, `no_health`, `drops_check_on_change` (the Incus 7.0.1 behaviour), `load_balancer_writes`, `health_check_repairs`. For the same reason a backend can be `online` while other members cannot reach it (issue #51): Apelora checks a joining replica from a connected instance on another member first, and keeps checking it after it joins (`reach.rs`: every 10 s for 5 minutes, then at the health cadence; a replica the others stop reaching while it answers inside itself is drained as `supervisor:unreachable` until it answers again) (ADR 0021). To see the path while it is broken, `scripts/test-cluster/path-capture.sh` snapshots Incus, both OVN databases, traces, conntrack and packets in one read-only pass. OVN's check needs about 10 s to mark a stopped backend offline; never read "other members get no answer" as a path fault without checking the replica from inside.
- **Load balancer writes while a member is Offline:** Incus 7.0.1 and 7.0.2 refused every create, update and delete (`peer node … is down`), so a substitute got no traffic until the member returned (`trafficBlocked`). Incus 7.7 accepted them: in the S10 drills (REAL INCUS TESTED 2026-12-12, four members, `connected-member.sh`) the sync that put the substitute in succeeded with a member Offline and the substitute answered through the service address 70 to 82 s after the stop (listed as a backend by 73 to 84 s). Keep the refusal handling for older versions and re-test on each upgrade. To find a replica among a load balancer's backends use the description (it starts with the instance name); the backend names are `r<n>` and `r<n>-s<m>`.
- **A backend added too soon after its port came up can be refused until the next load-balancer write** (REAL INCUS TESTED 2026-12-12, Incus 7.7, busy four-member lab): OVN's router on the client's member answered every connection it chose for that backend with a TCP reset, while the backend answered its own address and its health check said online. Seen for backends added 2.3 to 2.8 s after their DHCP lease, never for those added 6 s or more after it. Apelora therefore adds a replica to a service address that others already serve only after its address has been seen for 10 s (`network::JOIN_SETTLE`; the sync waits without using attempts), and takes a replica out of its service addresses before deleting it (`leave.rs`). To diagnose refused requests on a service address, capture SYN/RST on port 80 on every member: a reset from the router MAC within a millisecond of the SYN is OVN, not the module.
- OVN load balancers (verified on 7.0.1): listen addresses must be in the uplink's `ipv4.routes` or `ipv6.routes` and, for a restricted project, `restricted.networks.subnets=<uplink>:<range>`; backends must be in the network's subnet and the same address family as the listen address; health-check mappings bind to the instance's logical port, so change the backend (Apelora: description with `volatile.uuid`) when an instance is recreated at the same address — an unchanged PUT does not rebind. IPv6 listen addresses REAL INCUS TESTED 2026-10-22 with `ipv6.routes` only; do not set `ipv6.address` on the lab's NAT `incusbr0` (it wedged `network create` until `incusd` was SIGKILL-started).
- Record source/destination/port/transport/security semantics of each connection.

## Evidence required before calling a feature complete

Explain what changed, actual tests and commands run, source/API reference, remaining safety constraints, and whether tested against real Incus or only mocks.

## Primary references

- https://linuxcontainers.org/incus/docs/main/
- https://github.com/lxc/incus
- https://doc.rust-lang.org/cargo/reference/workspaces.html

## Facts from the test cluster (REAL INCUS TESTED, Incus 7.0.1, OVN 25.03, 2026-10-20)

- `features.networks=true` gives a project its own OVN networks and ACLs (needs OVN; can only change on an empty project); `restricted.networks.uplinks` limits which uplink they use. A managed bridge (`incusbr0` with `ipv4.ovn.ranges`) works as the uplink for east-west testing. The lab's `ovn.sh` runs one database without TLS; `ovn-ha.sh APPLY=1` is the three-member TLS cluster Incus's guide describes, plus TLS Incus's outline omits (`create-insecure-remote=no`, `ssl:` remotes, `pssl:6641`/`pssl:6642` Connection, `network.ovn.ca_cert` / `client_cert` / `client_key`). REAL INCUS TESTED 2026-10-22 including leader failover (existing ACLs unchanged; a container kept pinging the OVN router). Debian's `ovn-central.service` is a dummy oneshot — the databases are `ovn-ovsdb-server-nb/sb`.
- OVN networks resolve instances by name (`<name>.incus`) across members; Lima's `user-v2` network carries the Geneve tunnels.
- **Use IP addresses or address sets in ACL rules, not ACL subject selectors, when instances can be on different members:** selector rules matched only same-member traffic (the remote member answered SYN with RST; `ovn-trace` claimed allow).
- A NIC with ACLs rejects unmatched traffic both ways; egress and ingress allows combine with OR (either side's allow passes the flow), and default egress `allow` on a consumer outranks the provider's ingress rejection. Write matching rules on both sides; never relax a default.
- Test listeners carefully: a name resolving to IPv6 first while the service listens on IPv4 only looks like a block.
- **Physical uplinks (REAL INCUS TESTED on lab VMs, Incus 7.7, OVN 25.03, 2026-12-10, `scripts/test-cluster/nic-layouts.sh`):** an uplink of `type=physical` works with `parent=` an unmanaged bridge that carries the server's own address (one card: `br0` over the card), a bridge without an address on a second card (`br-uplink`), or the second card itself (Incus then moves it into its own Open vSwitch bridge `incusovn<N>`). Same cluster settings for all three: `ipv4.gateway`, `ipv4.ovn.ranges`, `ipv4.routes`, `dns.nameservers`; `parent` per member with `--target`. Create the uplink before `restricted.networks.subnets=<uplink>:<range>` on the project. A service address answered from the uplink network on every member, whichever member held the router (unlike the per-member `incusbr0`). Not tried on physical servers. Steps: `docs/guides/servers-and-network.md#make-the-uplink`.
