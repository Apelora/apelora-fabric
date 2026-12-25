# Roadmap: from a three-server fabric to a full cloud

This page lists what Apelora needs to become a complete cloud and virtualisation platform, layer by layer, what exists, and the order to build the rest. Read it to see where a feature fits and what comes before it. It is a direction, not a promise: each item gets a design note and an ADR when its turn comes.

Apelora starts small, with three servers and one sector. It aims to give an organisation everything it needs to run its applications on its own servers, anywhere: the services people expect from large public clouds and from established virtualisation suites. How it scales is in [the global fabric](GLOBAL-FABRIC.md) and [one design at every size](EVERY-SIZE.md).

## Principles that hold at every size

1. **Upstream does the heavy lifting.** Incus runs compute, storage pools and OVN networks. Apelora adds applications, policy, automation and the experience. It never forks or replaces what it builds on ([ADR 0001](../adr/0001-incus-first.md)).
2. **Everything is an API first.** The Console and the Studio use the same public API that automation and infrastructure-as-code tools use.
3. **Every service is a module.** Managed databases, caches, queues, load balancers and gateways are module classes with typed ports. The same machinery deploys and operates them as any application.
4. **Isolation by design.** Organisations, projects and environments map to Incus projects with limits. Networks deny by default. Every action is authorised and audited.
5. **Scale by repetition.** Sectors, sites and regions are copies of the same unit ([ADR 0008](../adr/0008-sectors.md), [ADR 0009](../adr/0009-global-fabric.md)).
6. **Runs without the internet.** Every feature works in installations cut off from the internet: images from local mirrors, sign-in inside the network, offline release bundles, and no call home ([ADR 0010](../adr/0010-disconnected-installations.md)).

## Capabilities

**Built** means it exists and can be used. **Partly** means some of it exists, and the row says what. **Planned** means nothing is built yet.

| Area | Capability | State |
|---|---|---|
| Compute | System containers, OCI containers and VMs, per module class | Built |
| | Replicas, health checks, restarting and replacing failed instances, spreading replicas over servers | Built |
| | Live migration of VMs, planned moves, evacuation | Built |
| | Restart on another server after a failure, from shared storage, after fencing ([ADR 0013](../adr/0013-fencing-before-restart.md)) | Built. The lab drill passed |
| | GPUs and other devices per module class. SR-IOV and offloaded network cards | Planned |
| | Bare-metal servers as a resource: install, power, re-image ([ADR 0002](../adr/0002-bare-metal-provisioning-maas.md)) | Partly. Through MAAS, Apelora lists machines and switches them off. Commissioning and installing are built but not tried on hardware |
| | Autoscaling replicas from metrics | Planned |
| Storage | Local volumes, growing them, snapshots, schedules, backups | Built |
| | Shared block storage: clustered LVM on a SAN | Partly. Tried in the lab only |
| | Distributed block storage across servers | Planned |
| | File shares for modules, over network file systems | Planned |
| | Object storage as a service, as a module class | Planned |
| | Backup tiers across sites and regions, restore drills for volumes, archives that cannot be changed ([global fabric §5](GLOBAL-FABRIC.md#5-backups-and-recovery)) | Planned |
| Networking | A private network per application, deny-by-default rules from the design, service addresses, published addresses | Built |
| | Load balancing across replicas | Built |
| | Service names inside an application, answered by a resolver module | Built |
| | Routed addresses with BGP, anycast, hardware offload ([global fabric §3](GLOBAL-FABRIC.md#3-networking)) | Planned |
| | Peering between applications and between sectors. Private links between regions | Planned |
| | Public DNS names for applications. Certificates issued and renewed automatically | Planned. Designed in [ADR 0019](../adr/0019-certificates-and-tls.md) and [ADR 0020](../adr/0020-names-for-published-applications.md) |
| | Gateways to on-premises networks: site-to-site VPN | Planned |
| | Web application firewall and protection against denial of service at the edge | Planned |
| Identity and security | Identity providers, local accounts, directories, API tokens, personal tokens, service identities | Built |
| | Roles, scopes, groups, approvals, emergency access, audit | Built |
| | Multi-factor sign-in for local accounts | Codes from an authenticator app work; security keys are planned |
| | A secrets service for applications, so values never sit in designs | Planned |
| | Key management, and encryption at rest per tenant | Planned |
| | Compliance reports: who can do what, and what changed | Planned |
| Applications | Visual design, versions, publish, deploy, Start, Stop and Restart | Built |
| | Module catalog with logos and typed ports | Built. Most modules are design-only ([deployable modules](CATALOG.md#deployable-modules)) |
| | Rolling updates of replicas | Built |
| | Managed services as modules, such as databases, caches and queues, with backups and upgrades | Planned |
| | A catalog of third-party modules, reviewed and signed | Planned |
| | Blue/green and canary deployments | Planned |
| Operations | Health, capacity, operations, audit, preflight, membership | Partly. Health shows the present only, with no history |
| | Alerts with rules, notification channels, acknowledgement and silencing | Built |
| | Metrics and logs per application, kept per region | Planned |
| | Terminal and PowerShell sessions into modules, from the Studio and the Console | Built. PowerShell is off by default |
| | Remote desktop into Windows modules | Partly. Built and off by default. Never run against a Windows guest |
| | Support bundles, and request tracing across planes | Partly. Support bundles, request ids and traces within one process are built |
| Tenancy and business | Organisations, projects, environments | Built |
| | Quotas per organisation, project and environment. A restricted Incus project per environment ([ADR 0012](../adr/0012-tenancy-on-incus-projects.md)) | Built |
| | Metering of CPU, memory, storage and network use | Planned |
| | Pricing, showback and chargeback, invoices | Planned |
| | Self-service sign-up for tenants, for service providers | Planned |
| Ecosystem | A command-line tool, and an infrastructure-as-code provider on the public API | Planned |
| | Software development kits generated from the OpenAPI document | Partly. A TypeScript client exists |
| | Importing workloads from other virtualisation platforms: disk images and VM definitions | Planned |
| | A partner program: certified hardware, modules and integrations | Planned |
| Without internet | Image mirrors, and a mode that allows only mirrors | Built |
| | Preflight checks and a Console page for mirrors. Signed offline release bundles and an update runbook | Built. Not yet run on an installation without internet |
| | A lab profile that blocks outgoing traffic, and the real-Incus tests passing with it | Partly. The profile exists but has not been run |
| Scale | One sector | Built |
| | Several sectors, then sites, regions and a global plane | Partly. Other Incus clusters can be registered as sectors and are checked. Applications deploy only to the home sector |

## Order of work

Each step leaves a product someone can run.

| Step | Work | Done so far |
|---|---|---|
| 1. A dependable small cloud: 1 to 3 sectors | Finish sign-in methods, health and capacity. Restart after a failure on shared storage. Alerts. A terminal in the Console. Quotas. A command-line tool | Sign-in methods, restart after a failure, alerts, the Console terminal and quotas are built. Health has no history yet. There is no command-line tool |
| 2. A data-centre cloud: many sectors in one site | Sectors. A routed underlay with BGP. Moves between sectors. Backup tier 1 across sectors. Metering. Managed database and cache modules. An infrastructure-as-code provider | Sectors can be registered and checked, not deployed to |
| 3. A national cloud: several sites | Regions and sites. Residency policies. Backup tier 2. Anycast. Public DNS names and certificates. An object storage module. Showback | Nothing yet. Names and certificates are designed |
| 4. A global cloud | The global plane and regional planes. Static stability. Global traffic steering. Tier-3 archives. A third-party module catalog. Tenant self-service. Billing. Importing workloads | Nothing yet |

## Before you rely on it

- This page is a direction. A planned item may change or be dropped when its design note is written.
- "Built" means the feature exists. How each one was verified, and when, is in [current state](current-state.md).
