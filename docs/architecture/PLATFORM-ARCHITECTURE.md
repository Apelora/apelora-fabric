# Apelora platform architecture

This page explains how Apelora is put together. It says which system owns which state, shows the layers from the browser down to the servers, and follows a design until it runs as instances with networks and storage. It is written for administrators who evaluate or run Apelora, and for advanced users who want to know what happens behind the Studio and the Fabric Console. Some parts describe the target design. The Status section at the end says which parts are not built yet. Apelora's words are explained in the [glossary](../guides/glossary.md).

**Key ideas**

- Apelora adds an application layer on top of Incus. Incus runs the servers and the instances. Apelora decides what should run, how it connects and how it recovers.
- Every piece of state has exactly one owner. Apelora reads the other systems and changes them only through their APIs.
- A design never names a server or an address. Each module becomes one Incus instance per replica, Incus places it, and the network rules come from the cables in the design.
- A cable in the Studio is both a dependency and a permission. Traffic that no cable allows is refused.
- Recovery is cautious. Stateless replicas are replaced. A module with data restarts on another server only when its data is on shared storage and the failed server is proven off.

## 1. Goal

A person builds an application in **Apelora Studio**, the designer. They place small parts called **modules**, connect their typed terminals (ports), and choose resources, replicas and exposure. They review a deployment plan and deploy it onto a cluster of Linux servers. The Studio opens on an **Applications** view, where people list, create and open applications. Each application is kept on the server as a draft ([applications view](../design/applications-view.md)).

Administrators run the servers, networks, storage, tenants and failures in the **Apelora Fabric Console**.

Apelora adds the application layer. It does not re-implement cluster management, packet forwarding or hardware provisioning.

## 2. Who owns what

Four systems manage an installation. Each is the only authority for its own state.

| Level | Authority | What it owns |
|---|---|---|
| Application | **Apelora**: a Rust control plane with PostgreSQL | Module classes, application graphs, desired state, connection rules, service names, publishing, replicas, health, mobility, recovery policy, audit |
| Compute | The **Incus** cluster | Membership, quorum (its cluster database, replicated with Raft), instance placement and lifecycle, projects, profiles, images, storage and network objects, evacuation |
| Network data path | **OVN**, managed through Incus, over the physical network that carries the uplink. Apelora uses one OVN network per application. | Forwarding, logical networks, access rules (ACLs), load balancing |
| Bare metal | **MAAS** ([ADR 0002](../adr/0002-bare-metal-provisioning-maas.md)) | Discovery, network boot, commissioning, operating system installation, power control |

Three rules follow from this table:

- Each piece of state has one owner.
- Apelora observes the other systems and acts only through their APIs.
- Nothing writes another system's database.

## 3. Layers

![Apelora on Incus, layer by layer](../assets/diagrams/platform-layers.svg)

```text
 LAYER 1  USER INTERFACES (React + TypeScript, independent builds)
 +------------------------------+  +------------------------------+
 | apps/fabric-console          |  | apps/studio                  |
 | servers, members, instances, |  | catalog, React Flow graph,   |
 | networks, storage, tenants,  |  | typed terminals, replicas,   |
 | operations, health, access   |  | exposure, plan, live status  |
 +--------------+---------------+  +---------------+--------------+
                +---------------+------------------+
                                | HTTPS /api/v1 (OpenAPI)
                                v
 LAYER 2  APELORA CONTROL PLANE (Rust)
 +------------------------------------------------------------------+
 | services/control-plane   Axum API, sign-in, roles, catalog,      |
 |                          graphs, validation, plans, operations,  |
 |                          audit                                   |
 | services/deployment-worker  jobs, network sync, health, recovery |
 |   crates: domain, persistence, auth, identity, incus-adapter,    |
 |           maas-adapter, metrics, telemetry                       |
 +------------------------+-------------------------+---------------+
                          |                         |
              PostgreSQL (Apelora state)      Incus REST API (mTLS)
                                                    |
 LAYER 3  INCUS CLUSTER  (Raft DB, members, placement, instances)
 +------------------+   +------------------+   +------------------+
 | member 1         |   | member 2         |   | member 3         |
 | Linux + Incus    |   | Linux + Incus    |   | Linux + Incus    |
 | shop-web shop-db |   | shop-web-r2      |   | shop-web-r3      |
 +------------------+   +------------------+   +------------------+
      \____ one OVN network per application: ACLs, service addresses ____/
 LAYER 4  INFRASTRUCTURE: physical servers, switches, the uplink network;
          storage pools (local per member, backup, shared on a SAN),
          service address range, DNS, PKI, metrics
```

The network, coordination and recovery logic are **libraries inside the two Rust services**, not separate products. The target design names more libraries than exist today: orchestration, network fabric, service discovery, coordination, placement, health, mobility, recovery and storage policy. A crate is created by the phase that first gives it code.

A server in Apelora is an Incus cluster member. The UI calls it a server, or a member. Apelora installs no agent of its own on the servers. Adding one would need an ADR.

## 4. Modules and runtimes

A **module class** is the catalog entry: its ports, resources, defaults and, optionally, how it runs. The field `runtime.kind` says how it runs (`packages/assembly-model/src/schema.ts`). `instanceRequestFor` in `runtime.ts` turns it into an Incus request. A class without a runtime can be designed with but not deployed.

| Runtime (`runtime.kind`) | Incus instance | Use | Catalog classes today |
|---|---|---|---|
| `incus-system-container` | LXC system container | The default: web servers, APIs, workers, caches, databases | Debian, Ubuntu, Alpine Linux, Rocky Linux, AlmaLinux, Fedora, openSUSE, the service-name resolver |
| `incus-oci-container` | OCI application container | A class that ships as a single-process image, pinned by digest | NGINX, Valkey, Memcached, NATS, Prometheus, Alertmanager, Uptime Kuma, Blackbox exporter |
| `incus-vm` | QEMU virtual machine | Only where needed: another kernel or operating system (Windows, set with `guestOs`), kernel modules, firewall-style modules, or live migration (`migration.stateful`) | Linux base, a VM so that it can move while running |

The catalog lists every class: [module catalog](CATALOG.md).

A **component** is a class with `composition`: a Studio grouping of other modules. It is not a runtime. Today it stays in the design. A later version deploys its parts.

A node on the Studio canvas is a *logical* module. Its replicas are separate Incus instances, linked to the node by stable ids. Saved graphs never contain host names or IP addresses.

### 4.1 From an application to running instances

This is the whole chain in one place. Other documents link here.

| Step | What it is | Names and example | Decided by |
|---|---|---|---|
| Application | A design deployed under a name, into one Incus project | `shop` (from the design's name) in project `apelora` | The person deploying |
| Module | A node on the canvas: one use of a module class. It is `ModuleInstance` in the model, not an Incus instance. | `web`, class NGINX | The design |
| Replicas | Only stateless classes (`availability: stateless`) have replicas: 1 to 9 interchangeable instances. Singleton and stateful classes run one instance. | `shop-web`, `shop-web-r2`, `shop-web-r3`. A stand-in made while a replica's member is down gets `-s1` (`shop-web-r2-s1`). A replica made by a rolling update gets `-u<n>`. | The design, within the class's availability (`replicasOf`) |
| Instance kind | Comes from the class's runtime, never from its availability: a system container by default, an OCI application container or a VM where the class says so | NGINX → OCI container. Debian → system container. Linux base → VM. | The module class |
| Member | The server Incus places the instance on. In production it is a physical server. In the lab a Lima VM stands in for one. Apelora's placement scriptlet (`infra/incus/placement.star`) keeps the replicas of a module on different members. | `apelora-test-1` … `-4` in the lab | Incus, steered by the scriptlet. A person decides a planned move (`instance.move`). |
| Storage | The root disk comes from the project's default profile, on `local`. Each volume is `<instance>-<volume>` on the pool named by `APELORA_VOLUME_POOL` (`local`, btrfs in the lab), on the instance's member, attached as `vol-<volume>`. A module whose volumes are `data-replicated` keeps them and its root disk on the shared pool (`APELORA_SHARED_POOL`; `shared`, clustered LVM on the lab's SAN). Backups are copies in `backup` (dir), on another member where there is one. | `shop-db-data` | The class or the design choose the volume's name, size, path and class. The administrator chooses the pools. |
| Network | One OVN network per application, with one ACL and one address set per module. Each drawn connection becomes an allow rule. A stateless module that others connect to, or a published one, gets a service address: an OVN load balancer. A published port is open from outside. The bridge `incusbr0` is only the lab's uplink. | Consumers read `APELORA_SERVICE_WEB` | The design's cables, link tags and gateway. The worker applies them with its `network.sync` job. |

The number of replicas comes from availability, not from the instance kind. A VM class marked stateless can have replicas. A system container class marked singleton cannot.

Details: [application deployment](../design/application-deployment.md), [service discovery](../adr/0004-service-discovery.md), [storage](STORAGE.md), [moving modules](../design/mobility-and-ha.md).

## 5. Networks

![Networking for modules, layer by layer](../assets/diagrams/network-options.svg)

**A connection is a service dependency and a permission at the same time.** Apelora compiles each connection into network intents, then applies them:

```mermaid
flowchart LR
  S["Studio cable<br/>web.api → backend.http"] --> I["Intent<br/>source web, target backend<br/>tcp 8080, allow<br/>name backend.app.internal"]
  I --> A["Apply<br/>find backend replicas<br/>ensure the endpoint<br/>apply ACLs<br/>configure the consumer<br/>check readiness"]
  A --> R["Running<br/>web-01, web-02 call<br/>backend.app.internal:8080<br/>which reaches api-01, api-02"]
```

| Studio element | Becomes |
|---|---|
| Module | Incus instances, one per replica ([§4.1](#41-from-an-application-to-running-instances)) |
| Input terminal | Service endpoint |
| Output terminal | Dependency |
| Connection | Allowed traffic and name resolution |
| Public terminal | Ingress endpoint |
| Volume connection | Persistent volume attachment |

Three properties hold for every application network:

- **Stable service names.** Apelora manages names that point at healthy replicas. Replacing or moving an instance never breaks its consumers.
- **Compile, compare, apply.** The rules are compiled the same way every time, compared with what Incus holds, and applied. Everything is denied unless a rule allows it. Rules are scoped by Incus project.
- **One OVN network per application.** Incus manages the OVN objects: an ACL and an address set per module, load balancers with health checks for service addresses, and outbound access to `@external` for modules that may reach the internet. A module's internet access is `none`, `web` (web and DNS) or `any`. A module behind a service address may also answer the load balancer's health check. The check comes from an address that Incus reserves on the application's network, the one below the last address of the subnet. The module's ACL allows the reply to that address only, and only from the ports of the service. Every module may also look names up, on port 53, at the resolvers the application's network hands its instances before any resolver module is set. The worker asks up to three instances, choosing different modules first. It keeps only the addresses common to the nonempty answers and records them on the network. The worker checks both saved and new addresses before allowing traffic. It excludes local addresses and other modules on the same network. A module's root user can edit its resolver file. If only one instance supplies addresses, the worker depends on that file. An administrator can set the expected addresses in `user.apelora.dns.upstream` on the Incus network.

OVN runs its own services. It needs an uplink network that spans the members. In the lab a bridge (`incusbr0`) plays that uplink.

Service names reach consumers in two ways. Every consumer gets the provider's address as `APELORA_SERVICE_<PROVIDER>` and its name as `APELORA_SERVICE_NAME_<PROVIDER>` (`<module>.<application>.internal`). The names are also written on the application network (`user.apelora.dns`, with `dns.domain` set). An optional resolver module answers those names inside the application. Incus DNS zones and forwards are not used.

### Publishing applications

| Exposure | Reachable by | Use |
|---|---|---|
| Internal service name | Connected modules | Front end → API |
| Private address | Authorised internal networks | API, databases, caches |
| Shared public HTTPS (target default) | The internet, through a domain and TLS on shared ingress | Most web apps |
| Dedicated public address | The internet, at its own address | Special TCP services |
| Private VPN endpoint | VPN users | Internal business apps |

**Today publishing works at layer 4.** A gateway connection opens a module's port on a service address, through an OVN load balancer and an ingress rule. TLS, if any, passes through to the module. The network outside must route the service address range to the application network's router.

**The target adds ingress at layer 7.** Ingress is a proxy for domains and TLS in front of backends with health checks: OVN load balancers or the proxy's own checks. [ADR 0019](../adr/0019-certificates-and-tls.md) and [ADR 0020](../adr/0020-names-for-published-applications.md) propose how: a TLS-terminating edge per application, certificates from the organisation's CA or ACME, and names under granted domains fed to the organisation's DNS ([certificates and names](../design/certificates-and-names.md)). Several replicas behind a single ingress that is not itself replicated are **not** highly available.

**Who allocates which address.** Apelora shows every address and allocates only those it owns.

| Address | Allocated by |
|---|---|
| Provisioning and host addresses | MAAS or the site's address management |
| Container addresses | Incus and OVN |
| Service endpoints | Apelora's ingress |
| Public addresses | The router's or the provider's pool |
| DNS names | Apelora's DNS integration |

## 6. Coordination

| Responsibility | Owner | Mechanism |
|---|---|---|
| Cluster membership, leader, instance state | Incus | Its cluster database, replicated with Raft |
| Network forwarding state | OVN | Its own databases |
| Deployments, replicas, operations, leases | Apelora | PostgreSQL |
| Health and readiness decisions | Apelora | Its health checks in the worker |
| Storage ownership | The storage system and Apelora's policy | The storage back end and fencing |

How Apelora avoids two workers acting on the same thing:

- API processes keep no state of their own. The operation queue, leases and generation numbers live in PostgreSQL.
- Workers claim work with row locks (`FOR UPDATE SKIP LOCKED`) or with leases that expire.
- One reconciliation runs per application at a time.
- A generation number stops a stale worker from committing old decisions.
- A recovering worker reads the actual Incus state before it retries.

Locks alone do not prevent split brain against external APIs. Apelora also uses idempotency keys, Incus operation ids, ownership checks and fencing.

High availability of the control plane needs two things: a redundant entry point, **and** a tested PostgreSQL failover plan. The minimum is one primary database with tested backups. Apelora adds no separate consensus service until a measured need appears.

MAAS and the control plane run on management infrastructure that survives the loss of the compute cluster.

## 7. Health, high availability and mobility

Apelora keeps separate detectors, each with its source, timestamp and freshness:

- member: Incus heartbeat and quorum;
- instance: Incus state;
- service: readiness and liveness checks;
- ingress;
- storage.

**Running, ready, available and recoverable are four different states.**

| Workload | Default replicas | Recovery |
|---|---|---|
| Stateless HTTP or API | 2 or more, on different eligible members | Traffic only to healthy replicas. Failed replicas are replaced. |
| Worker | Set by how its queue works | Restart or replace. Jobs must be idempotent. |
| Cache | 1, unless the design replicates it | Recreate |
| Database with a single writer | 1 | **Blocked** when a failure is ambiguous, until fencing and storage ownership are proven. An operator decides. |
| Replicated database | Set by the design | A failover adapter specific to the application |

Replicas follow the class's availability, not its instance kind. A VM is not limited to one replica, and a container is not stateless by default.

A VM with live migration keeps running during planned moves (`instance.move`, evacuation). After a member fails, only instances whose disks are on shared storage can restart elsewhere, and only after fencing ([moving modules](../design/mobility-and-ha.md), [ADR 0013](../adr/0013-fencing-before-restart.md)). **Fencing** means proving that the failed server can no longer write: its storage lease is dead, its BMC switched it off ([ADR 0014](../adr/0014-bmc-power-off-fencing.md)), or a person confirmed it is off.

### Moving a stateless module: replace, then retire

```mermaid
flowchart LR
  P["Plan<br/>policy and capacity"] --> N["Start a replacement<br/>on another member"]
  N --> W["Wait until<br/>it is ready"]
  W --> SW["Switch the service<br/>name's routing"]
  SW --> D["Drain and retire<br/>the old instance"]
```

No container live migration is needed. Downtime depends on the number of replicas, draining, sessions and ingress. It is measured, not promised.

**A stateful single instance** moves in a planned stop and move, with storage checks and an announced interruption. Ordinary LXC live migration is limited, and Apelora never assumes it.

### Evacuating a member

Evacuation follows the policy of every workload on the member:

```mermaid
flowchart TB
  A["Find the workloads<br/>on the member"] --> B["Classify each one<br/>stateless, replicated,<br/>singleton, stateful"]
  B --> C["Check capacity,<br/>anti-affinity and<br/>minimum healthy rules"]
  C --> D["Dry-run plan<br/>with a reason for<br/>every blocked item"]
  D --> E["Stop new placements,<br/>drain"]
  E --> F["Move one by one,<br/>verify each"]
  F --> G["Maintenance only when<br/>every check passes"]
  G --> H["Controlled restore"]
```

Incus can restore a member without moving its instances back. Evacuation refuses to remove the last healthy instance of a service whose policy requires continuous service.

### One recovery mode per workload

A workload is recovered either by Incus or by Apelora, **never both**:

- native Incus healing, where Apelora only observes; or
- recovery managed by Apelora, which coordinates fencing and replacement.

Incus healing (`cluster.healing_threshold`) stays at its default, disabled, unless an operator enables it on purpose.

### Placement

Incus places instances. By default it favours members with fewer instances. Apelora adds anti-affinity for replicas and failure domains through Incus cluster groups, targets and placement scriptlets. It never runs a competing scheduler. When `APELORA_REBALANCE=1` is set, the supervisor also spreads replicas out. If two replicas of a stateless module share a member, it moves one of them, at most one move per pass. A VM whose module has live migration on (*Keep running when moved*) moves while it runs. Other VMs, like containers, stop briefly and start on the other member. This is Apelora's own plan, not Incus's `cluster.rebalance.interval`.

### Milestones

- **M1** Evacuation with a plan: plan, dry run, drain, move, verify, restore.
- **M2** Recovery that knows about replicas.
- **M3** Advanced high availability: tested fencing, stateful recovery, shared storage, automatic policies.

## 8. Storage

![Where module data can live](../assets/diagrams/storage-options.svg)

[Storage](STORAGE.md) explains how Incus models pools and volumes, local and shared storage, volume classes and their lifecycle. In short:

- **Each member's local pool** (btrfs `local` in the lab) holds root disks and `data-local` volumes. Snapshots are taken there, on a schedule or on request. Backups are copied to a `backup` pool on another member. A local volume does not survive the loss of its member, so Apelora promises no recovery for it on another member.
- **A shared pool** is reached by every member. It is a separate system, run on purpose with its own monitoring: clustered LVM (`lvmcluster`) on a SAN, or distributed storage that Incus supports, for example Ceph RBD or LINSTOR. A `data-replicated` volume and its module's root disk live there, so the module can restart on another member after fencing. The lab has a `shared` lvmcluster pool on an iSCSI LUN.
- **These storage systems are external.** Incus talks to them. Apelora does not link or vendor them, so their licences do not affect our code. Ceph, for example, is mainly LGPL.
- **Volume classes** describe a policy, each with ownership, a relocation policy and recovery targets (RPO and RTO): ephemeral root, persistent exclusive, shared read-only, backup, secret. Snapshots are not backups, and restores are tested.

## 9. Bare metal

[ADR 0002](../adr/0002-bare-metal-provisioning-maas.md) chose MAAS for bare-metal provisioning. Until a server is provisioned that way, it is installed by hand and enrolled.

```mermaid
flowchart LR
  A["New server"] --> B["Network boot"]
  B --> C["MAAS commissioning<br/>CPU, RAM, disks,<br/>NICs, BMC"]
  C --> D["New server found<br/>in the Console"]
  D --> E["Administrator<br/>approves"]
  E --> F["OS install<br/>and cloud-init"]
  F --> G["Preflight"]
  G --> H["Single-use<br/>Incus join token"]
  H --> I["Validation"]
  I --> J["Eligible for<br/>placement"]
```

Power control rules:

- Power on, off and reboot go through MAAS.
- Powering off a member that runs workloads first proposes an evacuation.
- Emergency power-off needs its own permission.

Network rules:

- Keep the provisioning, management, storage and BMC networks apart, with VLANs or an equivalent.
- Never run MAAS DHCP on a network that already has a DHCP server, unless the two are coordinated.

## 10. Security and tenancy

[Access and roles](ACCESS-AND-ROLES.md) and [ADR 0005](../adr/0005-access-model.md) describe roles, scopes, the request path and good practice for every layer. [Identity and authorization](IDENTITY-AND-AUTHORIZATION.md) is the detailed reference. The main points:

- **Roles bound to scopes.** Eleven predefined roles, such as Fabric Administrator, Application Operator, Application Designer and Auditor, plus custom roles. Each is assigned at a scope: the platform, an organisation, a project or an application. The server authorises every endpoint. Designers cannot change physical infrastructure.
- **Incus over mutual TLS.** The connection verifies the server and runs on a management network. Client certificates and BMC credentials stay in the back end's secret store. They never reach the browser, logs or the repository.
- **Restricted Incus projects** hold the tenants' instances. Containers are unprivileged. Tenants get no nesting, raw configuration, host mounts or devices. Images are pinned by digest.
- **Destructive or risky actions** need a confirmation and are audited: deleting, removing a member, changing storage or networks, enabling healing, powering off.

## 11. Upstream

Incus and MAAS are installed as system packages. `upstream.lock.yaml` records for each: its URL, licence, intended release, verified version or commit, required API extensions, tested host compatibility and verification date. Apelora follows the newest Incus release ([ADR 0017](../adr/0017-follow-the-newest-incus-release.md), [upstream Incus](../development/UPSTREAM-INCUS.md)).

Update checks open pull requests for review. Nothing upgrades production automatically. An optional source checkout, ignored by git, is for reading only. It is never compiled into Apelora.

Contributing back to Incus follows Incus's own rules:

- contributions must be compatible with Apache-2.0, so none of our AGPL code;
- each needs a human author's DCO sign-off;
- contributions must not credit AI tools;
- Incus also asks that AI tooling not run on machines that hold its repository credentials.

## 12. Non-goals for now

- A container orchestrator.
- Writing a hypervisor, cluster manager, scheduler, storage engine or distributed filesystem.
- Claims of container live migration.
- Automatic stateful failover that risks split brain.
- Arbitrary privileged host commands from users.
- Unattended upstream upgrades.
- A separate consensus service.

## 13. Repository layout

```text
apps/            studio, fabric-console
packages/        assembly-model, module-catalog, terminal, api-client (generated from the API's OpenAPI document)
services/        control-plane (Axum API), deployment-worker (jobs, network sync, replica supervisor),
                 desktop-tunnel (remote desktop client side), dns-resolver (the resolver module)
crates/          domain, persistence, incus-adapter, maas-adapter, auth, identity, metrics, telemetry;
                 further crates are created by the phase that needs them
infra/           dev/ (local PostgreSQL and identity provider), identity/, incus/ (placement scriptlet),
                 observe/ (example collector), serve/ (example proxy), systemd/ (example units)
scripts/         test-cluster/ (disposable lab), enrol/, ops/, release/, upstream/, ci/, security/, licenses/
docs/            adr/, architecture/, design/, development/, guides/, runbooks/, assets/
.agents/skills/  shared agent skills (Claude and Cursor through symlinks, Codex natively)
```

## Status

Most of this design runs on a disposable four-member test cluster. These parts are not built yet:

- ingress at layer 7, TLS certificates for published applications, and public DNS names (ADR 0019 and ADR 0020 are proposals);
- private VPN endpoints;
- a component's parts are not deployed;
- the volume classes other than `data-local` and `data-replicated`;
- MAAS power on and reboot. The adapter can list, register, commission, install, release, test and power off machines, and MAAS can fence. Nothing has run on real hardware.

[Current state](current-state.md) lists what is built and how each part was tested.

## Related

- [ADR 0001: Incus first](../adr/0001-incus-first.md)
- [ADR 0002: bare-metal provisioning through MAAS](../adr/0002-bare-metal-provisioning-maas.md)
- [Implementation phases](../development/IMPLEMENTATION-PHASES.md)
- [Connections and scale](CONNECTIONS-AND-SCALE.md)
- [Component model](COMPONENT-MODEL.md)
