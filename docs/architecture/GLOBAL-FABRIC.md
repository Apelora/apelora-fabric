# The global fabric: from three servers to tens of thousands

This page explains how Apelora is meant to grow from three servers into a cloud spread over cities, countries and continents. It shows how the same building blocks repeat at each size, and what has to be added at each step. Read it to see where a design decision has to lead. It is a target design: most of it is not built. What is built today is listed at the end.

The decisions behind it are [ADR 0008, sectors](../adr/0008-sectors.md), and [ADR 0009, the global fabric](../adr/0009-global-fabric.md). The numbers are in the [capacity estimate](../design/capacity-global-fabric.md). Today's limits are in [connections and scale](CONNECTIONS-AND-SCALE.md), and where the product is going in the [cloud roadmap](CLOUD-ROADMAP.md).

![Regions, sites and sectors](../assets/diagrams/global-fabric.svg)

## 1. Levels

| Level | What it is | Limit that defines it | What it owns |
|---|---|---|---|
| Fabric | Everything one operator runs | — | The global plane |
| Region | A country, or nearby countries | Jurisdiction. About 30 ms between its sites. Up to about 200 sectors | A regional control plane and its PostgreSQL |
| Site | One data centre in a city, or an edge location | Its own power, cooling and network. Under 2 ms inside | A backup target for its sectors, ingress addresses, a link to the backbone |
| Sector | One Incus cluster | Incus: about 50 servers, under 10 ms apart | Its cluster database, OVN and storage pools |
| Server | One physical server | The hardware | Instances |

How it grows:

| Step | Servers | Shape |
|---|---|---|
| Start | 3 | One sector, one site, one region |
| Rack | 3 to 50 | One sector |
| Data centre | 50 to 1,000 | Up to 20 sectors in one site, linked by OVN interconnection |
| Country | 1,000 to 10,000 | Several sites in one region |
| Continents | 10,000 to 100,000 and more | Many regions under one global plane |

## 2. Control planes

There are two kinds of control plane, and the Console uses both.

| Plane | What it holds | How it is run |
|---|---|---|
| Regional plane: today's control plane, scoped to one region | Desired state, deployments, jobs, workers, health, capacity, terminal sessions and audit for its region | Its own PostgreSQL, with a primary and a synchronous standby in another site of the region. Workers are split by sector. It reaches its sectors' Incus APIs over at most about 30 ms |
| Global plane | People, groups, roles and sign-in methods. Module classes, application designs and versions. Placement and residency policies. The address plan, regions and sites. Read-only roll-ups. The audit archive | Few writes, many reads. Its PostgreSQL has a primary in one region and read replicas in every region |

**Each region keeps working on its own.** This is called *static stability*. Each region keeps local copies of what it needs from the global plane:

- the keys that verify identity-provider tokens;
- role assignments;
- module classes;
- the designs it runs;
- policies.

So it keeps operating when the global plane, or the links between regions, are down. Revoking a role takes effect in a region as soon as the copy reaches it, within seconds. Identity-provider tokens live at most an hour, which bounds the rest.

**One Console.** It asks the global plane for shared things, and the region's plane for operations, with the same sign-in. Lists across regions come from the global roll-ups, and say how fresh they are.

## 3. Networking

### What carries traffic, and how far

| Scope | Technology | Carries to |
|---|---|---|
| Inside a sector | OVN: a logical network per application, access rules and load balancers. A Geneve overlay between servers | The sector's 50 servers. OVN itself runs at hundreds of hypervisors |
| Between sectors of a site | OVN interconnection: transit switches, gateway servers, layer-3 routes | A site's 20 or so sectors |
| Between sites of a region | OVN interconnection over the regional backbone, encrypted with IPsec, or MACsec on owned fibre | About 30 ms between sites |
| Between regions | No shared application networks. Published services with mutual TLS, over a private backbone or encrypted tunnels | The world |
| From people to applications | Published addresses per site. Geographic DNS, or anycast to the nearest healthy region | The world |

### What to add, and when

The current stack, OVN on Geneve driven through Incus, does not need replacing to grow. These additions make it carry more, run faster and need fewer manual steps. All are based on standards, and can be driven through Incus or the switches' own APIs.

| Addition | What it gives | When |
|---|---|---|
| Routed underlay: leaf-spine, BGP to every server, equal-cost multipath | No large layer-2 domains and no spanning tree. Any server reaches any other over several paths. Failures reroute in under a second | From the first data centre beyond one rack |
| BGP from Incus: `core.bgp_*` on members. OVN uplinks announce external subnets and forward addresses | Published and service addresses are routed, not translated (NAT). An address can follow its application to another sector by being announced again | With the routed underlay |
| Anycast for published addresses: the same address announced from several sectors or sites | Load spreads across sites. A failed site stops announcing, and traffic moves | Applications in several sites |
| EVPN with VXLAN in the underlay | Tenant isolation, and layer 2 stretched *between racks* where an application truly needs it. That is rare: layer 3 is the default | Only on request |
| Hardware offload: `acceleration=sriov` or `vdpa` on OVN network cards, switchdev cards, DPUs | Virtual networking at line rate, with almost no host CPU. Needed for VMs with high throughput | Performance tiers |
| Separate traffic classes on separate VLANs or queues: storage and replication, migration, tenant traffic, management | Backups and moves never starve applications | From the first SAN or copy between sites |
| Jumbo frames in the underlay: MTU 9000 | No fragmentation, and faster copies. Tenants keep MTU 1500 under Geneve's overhead of about 50 bytes | From the start, in new sites |
| Global address management, in the global plane | IPv4 and IPv6 ranges that never overlap, for every region, site, sector and application network | Before the second sector |

The address plan is hierarchical. For example:

- IPv6: a /32 per fabric, a /40 per region, a /48 per site, a /56 per sector, a /64 per application network.
- IPv4: private space split the same way. Small public blocks only for published addresses.

Apelora allocates the addresses. Incus and OVN apply them.

## 4. Moving things

One mechanism works at every distance. What changes is the bandwidth, the downtime and the policy.

| Distance | How | Downtime |
|---|---|---|
| Between servers of a sector | An Incus move. A VM with live migration moves while running: the longest pause measured was 0.26 s. Others stop, copy and start | About 0 s for a live VM. Seconds to minutes otherwise |
| Between sectors of a site | An Apelora job. A first copy with `incus copy --refresh` while the instance runs. Then stop, copy what changed, start in the target sector, point the service and published addresses at it, and delete the source once it is healthy | The final copy: seconds to minutes |
| Between sites of a region | The same job, over the regional backbone | The same, plus the backbone's speed |
| Between regions | The same job, **only if the residency policy allows it**. Usually a second deployment, with the application replicating its own data, instead | — |
| A whole sector or site, for maintenance or new hardware | The job in waves, capped so the backbone keeps spare capacity | Per application, as above |

How long the first copy takes, before any downtime:

| Data | 1 Gbit/s | 10 Gbit/s | 100 Gbit/s |
|---|---|---|---|
| 100 GB | About 14 min | About 1.5 min | About 8 s |
| 1 TB | About 2.3 h | About 14 min | About 1.5 min |
| 10 TB | About 23 h | About 2.3 h | About 14 min |

The final copy moves only what changed since the first, typically 1 to 5 %. So downtime stays between seconds and minutes, even for large volumes on 10 Gbit/s links.

## 5. Backups and recovery

| Tier | Where the copy is | Protects against |
|---|---|---|
| 0 | Snapshots on the volume's own pool, on a schedule | Mistakes and bad updates |
| 1 | A copy in the `backup` pool on another server. Later, in another sector of the same site | Losing a server or a sector |
| 2 | A copy in another site of the same region | Losing a site, to fire, power loss or flood |
| 3 | An exported, encrypted archive that cannot be changed, in object storage. Outside the region only where policy allows | Ransomware, losing a region, legal retention |

**Recovery classes.** Each application gets one, chosen in the Studio and shown in the Console. The first figure is the recovery point, how much recent data may be lost. The second is the recovery time, how long until it runs again.

| Class | Recovery point | Recovery time | How |
|---|---|---|---|
| Gold | 15 minutes | 1 hour | Tiers 0 to 2, plus replication inside the application's database |
| Silver | 4 hours | 8 hours | — |
| Bronze | 24 hours | 72 hours | — |

**Restore drills.** A scheduled job restores a sample of backups into an isolated project, and checks that they start. The result appears on the Health page.

**Losing a region.** The global plane holds the designs and the last desired state. A standby region deploys again from them, and from tier 2 or 3 copies. People see what is older than the recovery point before anything starts.

## 6. Other things that change with distance

| Concern | How the fabric handles it |
|---|---|
| Residency | Policies per organisation or project list the regions or countries allowed. Placement, moves, backups and the audit archive obey them. A refusal names the policy and the country |
| Identity | Identity-provider tokens are checked in each region with cached keys, so no call to the global plane is needed. Local accounts and their sessions live in the global plane, with read copies in each region. Revocation reaches regions within seconds. Directories can be per region, such as a country's own directory |
| Images | Each region keeps a cache of module images. A new image version is downloaded once per region, not once per server |
| Time | Every site runs NTP, or PTP for workloads that need precise timing. Incus and its Raft database need synchronised clocks |
| Upgrades | In waves: a first test sector, then one site, then one region, then the rest. Incus is upgraded per sector, to the newest release that passed Apelora's tests ([ADR 0017](../adr/0017-follow-the-newest-incus-release.md)). Incus upgrades its cluster database one way only, so a sector cannot go back to an older release. Regional planes are upgraded one region at a time, and must accept a global plane one version apart |
| Observability | Metrics and logs stay in their region. The global plane keeps roll-ups and the state of alerts. Every request carries a request id across planes |
| Security | Each sector has its own Incus client certificates. Each region has its own intermediate certificate authority. Taking one region's credentials does not reach another |
| Operations | On-call per region, with handovers that follow the sun. A whole region can be put in maintenance |

## 7. Order of work

1. **Sectors** ([ADR 0008](../adr/0008-sectors.md)): a `sectors` table, an adapter per sector, and `sector` on applications.
2. **Regions and sites as labels**, residency policies and global address management.
3. **Shared state between processes**, so a plane runs as several processes: a leader for the replica supervisor, sign-in settings reloaded in every process, and terminal-session tickets shared between processes.
4. **Moves between sectors**, then between sites (§4).
5. **Backup tiers 1 to 3**, and restore drills (§5).
6. **A routed underlay** with BGP from Incus, and anycast for published addresses (§3).
7. **A global plane split from the regional planes**, with replication and static stability (§2).
8. **Global traffic steering.**

## What is built today

| Part | State |
|---|---|
| Control planes | One control plane runs, with one home sector. Other Incus clusters can be registered as sectors. Apelora checks each through its own Incus connection and lists them under Servers → Sectors. An application can be deployed into a registered sector that admits its project, and then stays there ([ADR 0018](../adr/0018-deploying-into-a-sector.md); REAL INCUS TESTED with a standalone second Incus). When a sector of another site answers, the members report names it for a second deployment, which is not started |
| Networking | OVN networks per application, with access rules, service addresses and published addresses, in one sector |
| Moves | Moves between servers of a sector, including live migration of VMs. Nothing moves between sectors or sites |
| Backups | Tiers 0 and 1 on another server. Tier 3 in part: a backup can be exported, encrypted with age to the organisation's public keys, to a mounted directory of its storage or to an object store that keeps it write-once for a set number of days, and imported back as a backup to restore from ([ADR 0028](../adr/0028-volume-exports-leave-the-cluster-encrypted.md); REAL INCUS TESTED). Not in another sector, site or region |
| Order of work | Step 1: the `sectors` table, its API, one connection per sector and deploying into a sector exist (ADR 0018). Step 3: the supervisor runs under a leader lease. Sign-in reload and shared session tickets are not built. Nothing of steps 2 and 4 to 8 |

How each part was verified, and when, is in [current state](current-state.md).
