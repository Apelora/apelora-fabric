# Glossary

The words Apelora uses, in plain English, each with the page that explains it. For anyone reading the other guides, the screens or the API.

## Parts of Apelora

| Term | Meaning | More |
|---|---|---|
| **Apelora Studio** | The designer, in your browser. You draw applications there, then deploy and run them from its Applications list | [Designing in the Studio](studio.md) |
| **Fabric Console** | The administrators' screen: servers, applications, operations, people and audit | [A tour of the Fabric Console](fabric-console.md) |
| **Control plane** | The program that serves the API. It keeps Apelora's records in PostgreSQL and checks every request | [Install Apelora](installing-apelora.md) |
| **Deployment worker** | The program that carries out the work the control plane queues. It also replaces lost replicas and keeps the network rules in place | [Install Apelora](installing-apelora.md) |
| **Plane** | Apelora's own parts together: the control plane, the deployment workers and their PostgreSQL database. Applications keep running while the plane is down; only changes and recovery wait | [Availability and recovery](../architecture/AVAILABILITY-AND-RECOVERY.md) |
| **Standby, promote** | A standby is a second PostgreSQL server that has every change of Apelora's database. Promoting it means telling it to take changes itself, when the first server is lost | [A standby for the database](database-standby.md) |
| **Recovery point, recovery time** | How much recent change a failure may lose, and how long until the part works again | [Availability and recovery](../architecture/AVAILABILITY-AND-RECOVERY.md#targets-and-where-they-stand) |
| **Incus** | The software that runs your modules as containers and virtual machines on your servers. It also owns the cluster | [Install Incus](install-incus.md) |
| **Readiness** | Whether a running control plane or worker can take work now: it reaches its database and is not stopping. Asked at `/api/v1/ready` (control plane) and `/readyz` (worker), for load balancers and service managers. `/api/v1/health` only says the process runs | [Install Apelora, step 6](installing-apelora.md#6-create-the-tables-and-start-the-services) |
| **Plane record, epoch** | Which Apelora installation drives a cluster: its id and an epoch, kept in the Incus profile `apelora-plane`. A worker changes nothing while another installation, or a newer copy of its own restored from a backup, is recorded there. `apelora-control-plane plane advance` raises the epoch after a restore | [Back up and restore, section 8](../runbooks/apelora-database-backup.md#8-restore-the-plane-onto-a-new-linux-host) |
| **Migrate, service role** | `apelora-control-plane migrate` creates and upgrades Apelora's tables, signed in as the database's owner. The two services sign in as the service role, which can read and write records but cannot change the tables or the audit trail | [Install Apelora, step 2](installing-apelora.md#2-postgresql) |
| **Release, install files, upgrade bundle** | A release is a version tag such as `v0.1.0-alpha.27`, with one archive per program. Its install files archive holds the service units, web server files and backup scripts. Its upgrade bundle holds the programs and screens for one architecture, signed by a maintainer after publication | [Upgrade Apelora](../runbooks/upgrade-apelora.md) |
| **Checksum file, build-provenance attestation** | Two checks on a downloaded release archive. The checksum file (`SHA256SUMS-…`) shows the archive arrived unchanged. The attestation, checked with `gh attestation verify`, shows it was built by Apelora's release workflow | [Install Apelora, step 3](installing-apelora.md#3-get-the-programs) |
| **Trust bundle** | Your organisation's certificate authorities, in one file (`APELORA_CA_BUNDLE`), trusted for every connection Apelora opens | [Certificates and names](certificates-and-names.md#trusting-your-own-certificate-authority) |
| **Hardening** | The settings and steps that make an installation as safe as Apelora allows today: a host firewall, confined services, TLS on every connection, least privilege, a second factor, and an audit trail that leaves the host. Each one has a check | [Harden an installation](hardening-apelora.md) |
| **Mock** | Simulated data, used for trying Apelora without servers. The screens say *Mock* whenever they show it | [Testing without hardware](testing-without-hardware.md) |

## Designs and applications

| Term | Meaning | More |
|---|---|---|
| **Application** | One thing you design and run, such as a web shop. It belongs to a project and deploys into one environment | [Deploying and updating applications](deploying-applications.md) |
| **Module** | One part of an application, such as a web server or a database. It becomes one or more instances | [Designing in the Studio](studio.md#modules-and-ports) |
| **Module class** | The kind of a module, from the catalog: what it runs, its ports and its settings | [Module catalog](../architecture/CATALOG.md) |
| **Catalog** | The list of module classes on the left of the Studio's canvas | [Designing in the Studio](studio.md#the-canvas-and-the-catalog) |
| **Design only** | A module class that can be drawn and connected but not deployed, because nothing says what it runs. Deploying skips it, and the deploy dialog says so | [Which modules deploy](deploying-applications.md#which-modules-deploy) |
| **Port** | A typed connection point on a module, drawn as a ring. Inputs are on the left, outputs on the right. Each has a protocol, such as `http` or `postgres` | [Module ports](../architecture/MODULE-PORTS.md) |
| **Cable** | A line from an output to an input. It means "this module may reach that one". Nothing else between the application's modules is allowed | [Cables and what they become](studio.md#cables-and-what-they-become) |
| **Gateway** | A module that stands for the outside world. Whatever it is cabled to is published | [Designing in the Studio](studio.md#cables-and-what-they-become) |
| **Zone** | A labelled area on the canvas, for grouping modules visually. It changes nothing that deploys | [Designing in the Studio](studio.md#zones-and-components) |
| **Component** | Several modules packed into one box on the canvas, showing only their outside ports. A component is not deployed as such | [Designing in the Studio](studio.md#zones-and-components) |
| **Draft** | The design you are editing. It saves by itself. It can never be deployed | [Drafts, versions and deployments](deploying-applications.md#drafts-versions-and-deployments) |
| **Version** | A frozen copy of a draft, made with **Publish version…**. Only versions deploy | [Drafts, versions and deployments](deploying-applications.md#drafts-versions-and-deployments) |
| **Plan** | What deploying a version would change, row by row, before anything changes | [Read the plan](deploying-applications.md#4-read-the-plan) |
| **Deployment** | Carrying out a plan. It records exactly what was approved and queues the work | [Deploying and updating applications](deploying-applications.md) |
| **Deploy-time setting** | A setting asked for again each time you deploy, such as a name, a public address or the name of a secret | [Designing in the Studio](studio.md#configuration) |
| **Replica** | One of several identical instances of a stateless module. Apelora spreads replicas across servers and replaces a lost one | [Designing in the Studio](studio.md#general) |
| **Stateless, stateful** | A stateless module keeps no data of its own, so it can run as interchangeable replicas. A stateful module runs as one instance and can keep its data on volumes | [Designing in the Studio](studio.md#general) |
| **Rolling update** | Deploying a new version that changes a stateless module: its replicas are replaced one at a time, each checked before the old one leaves | [Rolling replacement](deploying-applications.md#rolling-replacement) |
| **Application check** | A command run inside each instance to say whether it is really ready, beside the port check | [Designing in the Studio](studio.md#general) |

## Running applications

| Term | Meaning | More |
|---|---|---|
| **Instance** | A running container or virtual machine that Incus created for a module | [A tour of the Fabric Console](fabric-console.md#instances) |
| **Job** | One piece of queued work for one target, such as creating an instance. It is retried with a delay when it fails | [Following the work](api.md#following-the-work-jobs-and-operations) |
| **Operation** | A whole-application action, such as Start or Stop, made of phases and jobs | [Start, Restart, Shut down, Stop and Migrate](deploying-applications.md#start-restart-shut-down-stop-and-migrate) |
| **Shut down, Stop** | Shut down asks each instance to stop and waits. Stop powers them off at once. Both keep the data | [Start, Restart, Shut down, Stop and Migrate](deploying-applications.md#start-restart-shut-down-stop-and-migrate) |
| **Migrate** | Moving every instance of an application to one server you choose, after a dry run | [Migrate](deploying-applications.md#migrate) |
| **Service address** | A stable address in front of a module's replicas. Other modules reach the module through it | [Names inside an application](certificates-and-names.md#names-inside-an-application) |
| **Service name** | A DNS name for a service address, `<module>.<application>.internal` | [Names inside an application](certificates-and-names.md#names-inside-an-application) |
| **Published** | Reachable from outside the application, through a gateway cable | [Designing in the Studio](studio.md#cables-and-what-they-become) |
| **Volume** | A disk for a module's data. It outlives the instance and is deleted only when you ask | [Volumes](../runbooks/volumes.md) |
| **Where the data lives** | A module's volumes either stay on its server's own disks, or go to the shared pool so the module can restart on another server | [Designing in the Studio](studio.md#general) |
| **Snapshot, backup** | A snapshot is a point-in-time copy kept next to the volume. A backup is a copy kept in a backup pool on another server | [Volumes](../runbooks/volumes.md) |

## The cluster

| Term | Meaning | More |
|---|---|---|
| **Server, member** | One physical or virtual machine in the Incus cluster. The Console says *server*; Incus says *member* | [Servers and network](servers-and-network.md) |
| **Quorum, voter** | The members that hold the cluster's database are its voters. The cluster accepts changes while a majority of them answer | [Reading quorum](../runbooks/incus-rolling-upgrade.md#read-quorum) |
| **Evacuate, restore** | Moving every instance off a server before maintenance, and back afterwards | [Maintenance on a server](../runbooks/member-maintenance.md) |
| **Fencing** | Proving a failed server is really off before its stateful modules start elsewhere, so two servers never write the same disk | [A server fails](../runbooks/member-failure.md) |
| **Join token** | A single-use secret that lets an approved new server join the cluster | [Add a server](../runbooks/member-join.md) |
| **Rebalancing, replica spread** | Moving a stateless replica that shares a server with another replica of its module to a server of its own, one move at a time. Off unless the worker runs with `APELORA_REBALANCE=1` | [Spread replicas again](../runbooks/member-maintenance.md#spread-replicas-again) |
| **Preflight** | Read-only checks that say what is not yet right with the cluster for Apelora | [A tour of the Fabric Console](fabric-console.md#preflight) |
| **Pin** | The Incus release this version of Apelora was tested with. **Servers → Upgrades** compares each server with it | [Backups and upgrades](looking-after-apelora.md#upgrade-incus) |
| **Deploy identity, admin identity** | The two client certificates Apelora uses with Incus: one restricted to the deploy projects, one for cluster administration | [Certificates and names](certificates-and-names.md#apeloras-incus-client-certificates) |
| **Sector, home sector** | An Incus cluster that one Apelora installation deploys into. The home sector is the cluster Apelora was installed against; others are registered under **Servers → Sectors**. An application can be deployed into a registered sector that admits its project, and stays in the sector of its first deployment. Volumes, quotas, replica recovery and enforced connections work only on the home sector | [Another Incus cluster as a sector](sectors.md) |

## People and access

| Term | Meaning | More |
|---|---|---|
| **Organisation, project, environment** | Organisations hold projects, projects hold environments such as production. Each environment deploys into its own restricted Incus project | [Access, roles and tokens](access-and-tokens.md#set-up-organisations-projects-and-environments) |
| **Registry account** | An organisation's user name and password at a container registry, for images that need a sign-in. Stored encrypted and never shown again | [Use an image that needs a sign-in](deploying-applications.md#use-an-image-that-needs-a-sign-in) |
| **Role** | A named set of permissions, such as Application Operator | [Signing in, roles](signing-in.md#3-roles) |
| **Permission** | One thing a role allows, such as deploying an application (`application.deploy`) | [Access, roles and tokens](access-and-tokens.md#define-a-custom-role) |
| **Scope** | Where a role applies: the platform, an organisation, a project or one application | [How access works](access-and-tokens.md#how-access-works) |
| **Assignment** | A role given to a person, group or automation identity at a scope | [Give a person a role](access-and-tokens.md#give-a-person-a-role) |
| **Approval** | A second person's yes for one risky action on one target. It works once, within 30 minutes | [Approvals](access-and-tokens.md#approvals-a-second-person-for-risky-actions) |
| **Access policy** | A rule that needs multi-factor sign-in or an approval for more actions | [Access policies](access-and-tokens.md#access-policies-multi-factor-sign-in-and-extra-approvals) |
| **Emergency access** | A platform role given to a person for a few hours at most, with a reason, during an incident | [Emergency access](access-and-tokens.md#emergency-access) |
| **Way back in** | How an administrator gets in when the identity provider is down: a short-lived API token made as root on the Apelora host, or one local account kept for emergencies | [Harden an installation, section 5.4](hardening-apelora.md#54-a-way-back-in) |
| **Service identity** | A principal for automation, with its own token and roles | [Give a script access](access-and-tokens.md#give-a-script-access) |
| **Personal token, API token** | A personal token acts as the person who made it. An API token carries one of four platform-wide roles | [Give a script access](access-and-tokens.md#give-a-script-access) |
| **Audit trail** | The record of who did what, including refusals. It cannot be changed or deleted | [A tour of the Fabric Console](fabric-console.md#audit-log) |
| **Quota** | A limit on the instances, CPUs, memory and disk an organisation, project or environment may use | [Quotas](access-and-tokens.md#quotas) |
