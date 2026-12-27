# A tour of the Fabric Console

A map of the Fabric Console for administrators who install and operate the cluster. You need a running installation and a way to sign in ([signing in](signing-in.md)).

Each section below is one entry of the menu on the left, in the order the Console shows them. It says what the page is for and who sees it. It lists the main actions with their button labels, and the runbook to open when the page shows a problem.

## How the Console decides what you see

- **The menu follows your access.** A page you have no permission for is not offered.
  - Health, Servers and Alerts need permission to see the cluster (`cluster.view`, held on the platform).
  - Audit needs permission to read the audit trail (`audit.read`).
  - Applications, Instances, Operations, Networks, Storage and Administration are always listed. Each section inside them checks what you may see.
  - The Identity & Access pages appear once you hold at least one of the permissions they use.
  - The server still decides every request. The menu only hides what would be refused.
- **The badge next to the name** says where the data comes from:
  - **Connected**: a real Incus cluster;
  - **Mock · not a real cluster**: the control plane runs with simulated data;
  - **Not connected**.
- **Your name and role** are at the top right. The menu under them holds **Your tokens**, **Your sign-ins**, **Change password** and **Two-step sign-in** (local accounts only), and **Sign out**.
- **A yellow box at the top of every page** says when a role you hold on the platform or a server pool needs a second factor that this sign-in did not have. With a local account, choose **Set up two-step sign-in** in it.
- **Addresses can be shared.** Each page has its own address, such as `#/servers/upgrades` or `#/audit?…`. A link opens the same view for a colleague who may see it.

Who may do what is explained in [identity and authorization](../architecture/IDENTITY-AND-AUTHORIZATION.md). Giving people access is in [access, roles and tokens](access-and-tokens.md).

## Overview

The first page after sign-in. It has three status rows:

| Row | What it shows |
|---|---|
| **Control plane** | Whether it answers, and its version |
| **Incus cluster** | **Connected** with the Incus release, **Unreachable**, or **Not connected** |
| **Authentication** | **Sign-in required**, or **Disabled (development only)** when the control plane runs without a database |

People who may see the cluster also get a short **Alerts** summary (**Nothing needs attention**, or **Open alerts**) and the cluster members.

When no cluster is connected, the page says why and offers **Check again**. The reason is one of these:

- the control plane is not running;
- it cannot reach Incus (the page shows Incus's error);
- it runs with mock data, because `APELORA_INCUS_URL` and the certificate paths are not set.

If the page cannot reach the control plane at all, open [the control plane or the worker is down](../runbooks/api-outage.md).

## Health

Is Apelora working, and if not, which part and why.

- **Overall** sums up the state.
- **Components** lists the control plane, the database, the deployment workers, the job queue, Incus, networks, storage pools and identity providers. Each has its state and the reason in words.
- Below, every server shows its CPU, memory and storage use. **Instances** shows what runs on it.
- The page reads again by itself. **Read now** reads at once.

<p align="center">
  <img src="../screenshots/27-console-health-1440x900.png" alt="Fabric Console, Health: Overall Healthy, then the components control plane, database, deployment workers, job queue, Incus, networks, storage pools and identity providers, each marked Healthy with a one-line reason, and three server cards with CPU, memory and storage pool bars." width="720">
</p>

*Health on a healthy installation. Sample data.*

Who sees it: people who may see the cluster (`cluster.view`). Reading it: [the Health page](../runbooks/health-page.md).

## Servers

The Incus cluster's servers, in tabs. Who sees it: people who may see the cluster (`cluster.view`). The **Machines and join tokens** tab is offered only to people who may manage the cluster (`cluster.manage`).

| Tab | What it is for |
|---|---|
| **Members** | Quorum, each member's state and capacity; evacuate, restore and remove |
| **Sectors** | Other Incus clusters Apelora has been told about |
| **Machines and join tokens** | Adding a server: register, approve, enrol, admit |
| **Cluster settings** | Incus's cluster-wide settings, read and (with approval) changed |
| **Certificates** | The certificates Apelora uses to reach Incus, and when they expire |
| **Upgrades** | Which Incus release each member runs, and the upgrade assistant |
| **Preflight** | Checks that say what is not yet right for Apelora |

### Members

- **Cluster database** shows the voters answering, how many are needed, how many it can lose, the stand-bys and the leader.
- **Members** lists every server with its status, database role, failure domain, groups, Incus release and capacity. A member that is enrolled but not yet admitted says *Held out of placement*.
- **Cluster groups** follows.

<p align="center">
  <img src="../screenshots/31-console-servers-members-1440x900.png" alt="Fabric Console, Servers, Members: the cluster database with three of three voters answering and Majority safe, then four members with status Online, database role, failure domain, group, Incus release and capacity, each with an Evacuate button, and the cluster groups below." width="720">
</p>

*Members, with the cluster database above them. This picture was taken before the Sectors tab was added. Sample data.*

| Action | What happens | Who may | Runbook |
|---|---|---|---|
| **Evacuate…** | A dry run lists, per instance, what Incus will do and the effect. **Evacuate member** then moves its instances to other members, or stops them, until you restore it. Replicas leave their service addresses first | People who may evacuate servers (`cluster.evacuate`) | [Maintenance on a server](../runbooks/member-maintenance.md) |
| **Restore…** | Incus moves the instances it evacuated back and starts them. New instances may be placed on the member again | People who may evacuate servers (`cluster.evacuate`) | [Maintenance on a server](../runbooks/member-maintenance.md) |
| **Remove…** | A dry run checks what is still on it. **Remove member**, after you type its name, takes it out of the cluster for good. This cannot be undone | People who may manage the cluster (`cluster.manage`) | [Remove a server](../runbooks/member-removal.md) |
| **Confirm powered off…** | On a failed server: you confirm it is switched off, or cut off from the shared storage. Its modules on shared storage may then start elsewhere | People who may confirm fencing (`cluster.fence_confirm`); may need another person's approval | [A server fails](../runbooks/member-failure.md) |

Three more lists appear when they have something to show:

- **Failed servers**: what happens to each instance of a failed server, and whether the server is **Fenced** or **Waiting for fencing**.
- **Power-offs**: recent attempts to switch a failed server off through its management controller.
- **Replica spread**: a dry run of the moves that would spread a module's replicas over more servers. Nothing moves unless the worker runs with `APELORA_REBALANCE=1`.

When the cluster database warns that it cannot reach a majority: [the cluster loses quorum](../runbooks/quorum-loss.md).

### Sectors

- The home sector is the Incus cluster this control plane runs against.
- Platform administrators who may manage the cluster (`cluster.manage`) can **Register a sector…**: another Incus cluster, with its name, site, Incus address and a credentials name. The dialog shows which `APELORA_SECTOR_<NAME>_…` variables must name its identity's files on the control plane.
- Each sector shows whether it is **Connected**, **Unreachable** or has its **Identity missing**, with its member count and Incus release.
- **Projects…** sets the Incus projects a registered sector admits. Each admitted project shows whether the sector's certificate can use it. An application whose project is admitted can be deployed there, and stays there.
- **Forget…**, with the name typed, stops reading a sector. It changes nothing in it. It is refused while an application lives there.

The whole procedure, from preparing the other cluster to deploying: [another Incus cluster as a sector](sectors.md).

### Machines and join tokens

Adding a server, in the order the page leads you. Install the server's operating system and Incus first.

1. **Add machine**: a server name and an optional note. The machine is listed.
2. **Approve**: creates a single-use join token. **Copy token** and **Copy command** copy it.
3. The server joins the cluster with that token.
4. **Check and admit…** runs the admission checks.
5. **Admit server** lets Incus place instances on it. *New servers run nothing until you admit them.*

Other actions:

- **Withdraw approval** revokes an unused token.
- **Remove…** makes Apelora forget a machine.
- **Unused join tokens** lists tokens still waiting, with **Revoke**.

With MAAS connected (`APELORA_MAAS_URL`, `APELORA_MAAS_API_KEY`), **Machines MAAS manages** lists its machines with their status, power and hardware. It offers **Register…**, **Commission…**, **Burn-in…**, **Install…** and **Release…** to people who hold the matching hardware permission (`hardware.*`). **Install…** and **Release…** refuse a machine that is still a cluster member: evacuate it and remove it from the cluster first. Erasing the disks on release needs another person's approval of `hardware.delete` on `machine:<hostname>`; the dialog does not attach one yet, so send that release from a script with the `Apelora-Approval` header.

Step by step: [add a server](../runbooks/member-join.md). The design: [enrolling a server](../design/node-enrolment.md).

### Cluster settings

The Incus cluster settings Apelora shows, such as the offline and healing thresholds and the database voters. Each has its meaning, its value and Incus's default. They are read with Apelora's unrestricted Incus identity. Everyone who sees the tab can read them.

People who may make sensitive cluster changes (`cluster.sensitive_change`) get **Change…** on each setting:

1. Enter the **New value**.
2. **Review change**. Expected: the warnings for that change.
3. **Request approval**. Another person must approve it.
4. **Apply change**, once approved. Apelora applies it through Incus.

Every change is audited with the old and the new value.

### Certificates

The three certificates Apelora uses:

- the **Deploy identity** and the **Admin identity**, its client certificates;
- the **Incus server (pinned)** certificate, the one it trusts.

Each shows the days left. One that is expiring or expired says so and points to the runbook. With mock data there are none. Rotating them: [rotate Apelora's Incus certificates](../runbooks/certificates.md). More about certificates: [certificates and names](certificates-and-names.md).

### Upgrades

**Incus releases** compares each member's release with the release Apelora is pinned to. The states are **Up to date**, **Upgrade due**, **Newer than the pin**, **Mixed releases** and **Unknown**.

- *Wait before upgrading* names what blocks the next step, such as an offline member.
- *Nothing blocks upgrading the next member.* says you may go on.

<p align="center">
  <img src="../screenshots/32-console-servers-upgrades-1440x900.png" alt="Fabric Console, Servers, Upgrades: Incus releases marked Mixed releases, a table of two releases compared with the pin and their members, a Wait before upgrading notice naming an offline member, a note about a member in maintenance, and the five steps of a rolling upgrade." width="720">
</p>

*Members on two releases, and what blocks the next step. Sample data.*

The **Upgrade assistant** is for people who may evacuate servers (`cluster.evacuate`). It walks the members one at a time, the database leader last. Each step asks you to type the member's name, or `upgrade` for the first step.

1. **Start the upgrade**. Expected: the members in the order the assistant takes them, with the current one marked *this member*.
2. **Evacuate this member**. Expected: its instances move to other members.
3. Upgrade the Incus package on that server yourself. Apelora installs nothing.
4. **Record the package upgrade**. Apelora checks that the server now reports the new release.
5. **Restore this member**. Expected: Incus moves its instances back.
6. Repeat from step 2 for the next member the assistant names.

**Abandon the run** forgets the run. Members that were evacuated stay evacuated until you restore them from **Members**. The procedure: [a rolling Incus upgrade](../runbooks/incus-rolling-upgrade.md).

### Preflight

Read-only checks of what Apelora needs from Incus:

- the Incus and kernel versions;
- the required API extensions;
- OCI application containers;
- the cluster members and the projects;
- the pool for volumes and the managed networks;
- where set, the image mirrors.

Each check says what is wrong and what to do. **Check again** runs them again. An Incus release with published security advisories that a newer release fixes gets a warning, not a failure.

## Applications

Applications as they run: each with its instances (status, member, port check), service addresses and volumes. Modules go by the names you gave them in the Studio; a module whose name another module shares goes by its id. Who sees one: people who may view that application (`application.view`). You design and deploy in the Studio ([deploying and updating applications](deploying-applications.md)). Here you operate what is deployed.

- **Start**, **Restart…**, **Shut down…** and **Stop…**, as the server allows them now. All but Start ask first. They ask again when clients of a single-instance or stateful module would lose service. The row then follows the operation until it ends.
- **Show details**: the instances. People who may open terminals (`instance.console`) get **Terminal…** ([terminal sessions](terminal-sessions.md)). **Addresses, disks, snapshots and logs** opens each instance's page.
- **Volumes**:
  - **Snapshots…**: take, restore and delete snapshots;
  - **Backups…**: back up now, restore from a backup and delete backups, as on the Storage page;
  - **Grow…**: a new size in GiB, larger only;
  - **Delete…**.

A replica that keeps failing its port check: [a replica fails its health check](../runbooks/replica-unhealthy.md).

## Instances

Every container and virtual machine Incus reports. Apelora's own are marked **Apelora**. The rest say *Not managed by Apelora*: Apelora changes only instances it created. The list is for people who may see the cluster (`cluster.view`).

- Actions: **Terminal…**, **Stop**, **Start**, **Move…** and **Delete**.
- **Move…** shows a dry run first. **Allow a short stop** is offered when the instance cannot move while running.
- People who may deploy also get **Deploy module**. It creates one instance from a catalog module whose image has been tested on a cluster.

Each instance has its own page (`#/instances/<project>/<name>`):

| Section | What it shows |
|---|---|
| **Overview** | Member, architecture, application, image, profiles |
| **Resources** | CPU limit, memory, root disk, processes |
| **Network addresses** | Its addresses |
| **Disks and volumes** | Its disks |
| **Snapshots** | Its snapshots |
| **Recent jobs** | The jobs that changed it |
| **Logs** | Its log files and console output; **Show the last** chooses how much |

**Stop**, **Restart** and **Delete instance** are on the page too.

## Operations

Every change is a job that the worker carries out. **Operations** lists them newest first. Filters: **State**, **Kind of change** and **Application**.

- A failed job offers **Retry**. It starts a new job and keeps the failed one.
- A waiting or running job offers **Cancel…**.
- Each is offered only if you may queue that kind of change on its target.

<p align="center">
  <img src="../screenshots/35-console-operations-1440x900.png" alt="Fabric Console, Operations: filters for state, kind of change and application, and a list of jobs with requested time, change, target, status and attempts; a failed create shows its error and a Retry button, a running stop shows Cancel." width="720">
</p>

*A failed job shows why, and offers Retry. Sample data.*

Open a row for the job's page. It shows who queued it, its request, and every attempt with its outcome, start, duration, worker and error. It also lists the Incus operations behind it, and linked jobs: retries, or other jobs from the same request. Logs, retries and request ids together: [troubleshooting](../runbooks/troubleshooting.md).

## Networks

For each deployed application:

- **Application networks** shows its network and the connections the design allows (**May be reached**, **May reach**).
- **Rules per module** lists the rules for each module.
- **Differences from the design** appears when what Incus holds has drifted from the design.
- **Service and published addresses** lists each service address with the replicas behind it.

For the whole installation:

- **Settings in effect** shows the uplink, the service address range and the Incus project's restrictions.
- **Incus networks** lists every managed network.

Who sees it: people who may see the cluster (`cluster.view`), or people who may view an application (`application.view`) for its own network. Applications that cannot reach each other: [network incidents](../runbooks/network-incident.md).

## Storage

- **Storage pools**: each pool's use, per server.
- **Application volumes**: each volume with its protection.
  - **Backups…** lists its backups. **Back up now** takes one. **Restore…** restores one, after a dry run and with the volume's name typed. **Delete…** deletes one.
  - **Schedules…** sets the snapshot and backup schedules: **On a schedule**, **How often**, **Keep the newest**.
  - Backups need a backup pool (`APELORA_BACKUP_POOL`). Without one, the page says *Backups are off*.
- **Volumes no application uses**: custom volumes that belong to no application or backup, with why each is listed.

Who sees it: people who may see the cluster (`cluster.view`), or people who may view an application (`application.view`) for its own volumes. Kept, missing or unwanted volumes: [volumes](../runbooks/volumes.md). A pool filling up, or backups that stopped: [a storage problem](../runbooks/storage-incident.md).

## Alerts

- **Current**: under **Needs attention**, open alerts, most severe first. **Refresh** reloads them and the history.
  - **Acknowledge** tells others you are on it. Notifications continue.
  - **Silence…** pauses notifications for one alert, or for every alert of the rule, for a time.
  - **Silences in force** lists them, with **End silence**.
  - **History** shows what resolved in the last 90 days.
- **Rules**: the built-in checks, with their thresholds and waits. People who may configure alerts (`alert.configure`) can **Edit** a rule (on or off, threshold, severity, waits) or **Use defaults**.
- **Webhooks** (Channels): **Add webhook** with an HTTPS address and a *secret reference*. The secret reference is the name of an environment variable on every worker that holds the signing secret, never the secret itself. **Send test** checks delivery.

Who sees it: people who may see the cluster (`cluster.view`). Acknowledging and silencing need permission to respond to alerts (`alert.respond`). What each alert means: [alerts](../runbooks/alerts.md).

## Identity & Access

A group of pages. Each is offered when you hold one of the permissions it uses.

| Page | What it is for |
|---|---|
| **Users** | People and their roles; creating local accounts |
| **Groups** | Groups and their members, mapped onto groups of an identity provider or directory |
| **Organizations** | Organisations, projects and environments |
| **Tenancy & quotas** | Each environment's Incus project, its restrictions and limits, and quotas |
| **Project memberships** | Who holds which role on which project. **Download access review** gives every role in the installation as one file ([review who has access](access-and-tokens.md#review-who-has-access)) |
| **Roles & permissions** | Predefined and custom roles |
| **Service identities** | Identities for automation, with tokens shown once |
| **Sign-in methods** | Identity providers, local accounts on or off, directories, API tokens on or off |
| **User sign-ins & tokens** | Everyone's sign-ins and personal tokens |
| **Policies & approvals** | Multi-factor and approval rules, and the **Approvals** waiting |
| **Access history** | Changes to access and refusals, from the audit trail |
| **Sessions** | Terminal sessions open now, with **End session** |

Tasks such as giving someone a role, approving a request or revoking a token: [access, roles and tokens](access-and-tokens.md). Sign-in setup: [signing in](signing-in.md). Quotas: [tenancy and quotas](../runbooks/tenancy-quotas.md). Removing someone's access: [revoke access](../runbooks/access-revocation.md).

## Audit log

Who did what, on what, and the outcome, newest first. Refusals are included. Who sees it: people who may read the audit trail (`audit.read`).

- Filters: **Who**, **Exact target**, **Action starts with**, **Outcome** (**Success**, **Denied**, **Failed**), **From** and **Until**.
- The filters stay in the address, so a link shares the view.
- **Older events** loads the next page.
- **Export** downloads every matching event as **CSV, for spreadsheets** or **JSON lines, for tools**.

<p align="center">
  <img src="../screenshots/37-console-audit-1440x900.png" alt="Fabric Console, Audit log: filters for who, exact target, action, outcome and a time range, and a list of events with when, who, what, target, outcome and scope; a denied role assignment is highlighted with its reason." width="720">
</p>

*A refusal is recorded with its reason. Sample data.*

Investigating an incident: [a security incident](../runbooks/security-incident.md).

## Administration

| Section | What it is for | Who sees it |
|---|---|---|
| **API tokens** | **Create token** (name, one of the four built-in roles, **Expires after (days)**; a **Fabric Administrator** token also needs an **Approval id**). The token is shown once (**Copy token**). Tokens that hold an older role are marked **Legacy**. **Revoke** locks out anything using it at once | People who may manage tokens (`token.manage`) |
| **System** | The control plane's version and API version, the Incus release running, the release Apelora is pinned to, and the release it was last tested with | Everyone signed in |
| **Apelora's database backups** | The newest backup and its age, the last verified restore and the latest drill. It reads the records the backup scripts write (`APELORA_DB_BACKUP_DIR`) and runs nothing | People who may see the cluster (`cluster.view`) |
| **Incus projects** | The Incus projects, and whether each is restricted | People who may see the cluster (`cluster.view`) |
| **Image mirrors** | The image servers the catalog uses and the mirrors configured, checked on **Check again** | People who may see the cluster (`cluster.view`) |
| **Monitoring** | Where to scrape metrics, whether your sign-in may read them, and how to connect a collector (a service identity with the **Metrics Reader** role) | Everyone signed in |
| **Settings** | Every setting the control plane reads, its value and where it came from. Secrets are never shown. **Find a setting**, **Only those not at their default** | People who may see the cluster (`cluster.view`) |
| **Support bundle** | **Download support bundle**: one file for whoever helps you, without tokens, passwords, keys or log lines. Each download is audited | People who may download support bundles (`support.bundle`) |
| **Licences** | This build's source and the third-party licence texts | Everyone signed in |

Backups and restore drills: [back up and restore Apelora's own database](../runbooks/apelora-database-backup.md). Mirrors and updates without internet access: [offline update](../runbooks/offline-update.md). The deploy identity cannot see its project: [deploy identity](../runbooks/deploy-identity.md).

## Your tokens and your sign-ins

From the menu under your name:

- **Your tokens**: personal tokens for your own scripts.
  - A personal token acts as you, with your access at the time.
  - It cannot open terminals, create tokens or approve requests.
  - **Create token** makes one. **Revoke** ends one.
  - **Replace…** makes a new token with the same name and lifetime. The old one keeps working for the overlap you choose.
- **Your sign-ins**: browsers signed in with your password or directory account, with **Sign out** for each. Identity provider sign-ins are not listed: the provider ends those.

## If it goes wrong

| You see | Why | What to do |
|---|---|---|
| The sign-in page again, or *That token was not accepted* | The token expired or was revoked, or the session ended | Sign in again ([signing in](signing-in.md)) |
| A page you expected is missing from the menu | Your role does not include its permission | Ask an administrator ([access, roles and tokens](access-and-tokens.md)) |
| **Mock · not a real cluster** in the header | The control plane runs with simulated data | Set `APELORA_INCUS_URL` and the certificate paths ([install Apelora](installing-apelora.md)) |
| A page says it cannot reach the control plane | The control plane is down, or the proxy does not pass `/api/` | [The control plane or the worker is down](../runbooks/api-outage.md) |
| Jobs stay waiting on Operations | No worker is running | [The control plane or the worker is down](../runbooks/api-outage.md) |
| A certificate marked expiring | It expires within the warning period | [Rotate Apelora's Incus certificates](../runbooks/certificates.md) |
| An action refused with *not allowed*, or a missing approval | The permission or the approval is missing. The Audit page shows the refusal | Ask for the role, or request the approval |

## Before you rely on it

- Changing cluster settings through Incus has been tried on the test cluster. The Console's change dialog has been tested only against a simulated control plane.
- The upgrade assistant has been tested only against a simulated cluster. The package upgrade on a server is yours to do.
- Alerts have never been sent to a real receiver. Try a webhook with **Send test** before you rely on it.
- The database backups section reads the scripts' records. It has not been checked against a scheduled run.
- Deploying into a registered sector has been tried with one standalone Incus server as the sector. A sector that is a cluster of several servers has not been tried.
- Commissioning, installing and releasing machines through MAAS have not been run against a real MAAS.
- Health shows the present only, without history.
