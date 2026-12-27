# Access, roles and security by layer

This page explains how Apelora decides who may do what, and why it is built that way. It covers the principles, the roles and scopes, the path one request takes, the protections at each layer from the browser down to the servers, and emergency access to Incus. It is written for administrators who evaluate or run Apelora. The detailed reference, with every endpoint, limit and error code, is [identity and authorization](IDENTITY-AND-AUTHORIZATION.md). Apelora's words are explained in the [glossary](../guides/glossary.md).

**Key ideas**

- The server decides every request. Screens only hide what a person may not do.
- A person holds a role at a scope, such as an organisation, a project or one application, and the role applies only there.
- Apelora decides who may work on applications. Incus decides what Apelora's own certificates may do inside Incus. The browser never holds Incus credentials.
- Each layer protects itself, so one mistake in a higher layer is not enough to cause harm below it.
- Everything that matters is audited, and direct access to Incus is a rare, announced emergency step.

## 1. Principles

1. **The server decides.** The Studio and the Console hide or disable what a person may not do, but only to be helpful. Every API route names the permission it needs, and the server checks it.
2. **One place maps roles to permissions.** The permission catalogue and the predefined roles live in one crate (`crates/auth`). No route, screen or script re-implements them.
3. **Least privilege and separated duties.** A designer can propose. An operator can run. An administrator can change the platform. An auditor can only read. No role is needed for everything.
4. **Two authorities, never mixed.** Apelora decides who may design, deploy and operate *applications*. Incus decides what a certificate may do *inside Incus*. The browser never holds Incus credentials.
5. **Defence in depth.** A mistake in one layer, such as a missing check in a screen, must not be enough to cause harm in the next.
6. **Everything that matters is audited:** who, what, when, on which object, and the outcome. Secrets never appear in the audit log.
7. **Membership is a grant.** Adding someone to a group gives them the group's roles. So it passes the same escalation check as assigning a role directly. Removing someone from such a group passes the same check as revoking the role. Groups can also take their members from an identity provider or a directory. Such a group's outside members come only from the one source it names. Another provider, or another part of the directory, with a group of the same name gives nothing ([ADR 0016](../adr/0016-group-mappings-name-their-source.md)).
8. **A second person means a person.** An approval is decided by someone signed in as themselves, never by an API token. The audit trail would record a token as someone else.

## 2. Who, what and where

A **role** says *what* someone may do. A **scope** says *where*. An interface is the screen or tool they use to do it.

```mermaid
flowchart LR
  subgraph R["Roles — who"]
    A["Platform Super Admin,<br/>Fabric Administrator,<br/>Hardware Operator"]
    T["Organization Owner,<br/>Project Administrator"]
    O["Application Operator,<br/>Instance Access,<br/>Instance Administrator"]
    D["Application Designer"]
    U["Auditor"]
    V["Viewer, Metrics Reader"]
    S["Service identities<br/>worker, CI, collector"]
  end

  subgraph L["Kinds of access — what"]
    L4["Platform<br/>servers, networks, storage,<br/>hardware, tokens, security"]
    L3["Operate<br/>deploy, start / stop,<br/>recover, sessions"]
    L2["Design<br/>create and edit applications,<br/>preview plans"]
    L1["Read<br/>inventory, application status,<br/>metrics"]
    L0["Audit<br/>read the audit log"]
  end

  subgraph I["Typical interfaces — where"]
    C["Fabric Console"]
    ST["Apelora Studio"]
    API["REST API and<br/>generated client"]
    CLI["control-plane CLI<br/>token create, openapi"]
    INC["Incus API / CLI<br/>break-glass, hosts only"]
  end

  A --> L4
  T --> L3
  O --> L3
  D --> L2
  U --> L1
  U --> L0
  V --> L1
  S --> L3

  L4 -.includes.-> L3
  L3 -.includes.-> L2
  L2 -.includes.-> L1

  L4 --> C
  L4 --> CLI
  L4 --> INC
  L3 --> C
  L3 --> ST
  L2 --> ST
  L1 --> C
  L1 --> ST
  L0 --> C
  L4 --> API
  L3 --> API
  L2 --> API
  S --> API
```

How to read it:

- A wider kind of access includes the narrower ones below it. A solid line from a kind of access to an interface means that interface offers actions of that kind.
- The picture is simplified. Each role is really a precise set of permissions from one catalogue, listed with every role in [identity and authorization §1](IDENTITY-AND-AUTHORIZATION.md#1-model). For example, Fabric Administrator does not manage people or hardware power, and Instance Access opens sessions but cannot deploy.
- The Incus API is reachable only from the servers, by administrators, as break-glass ([section 8](#8-break-glass)). Applications and tenants never touch it.
- Service identities use the API only. The deployment worker also holds the Incus deploy identity, which is restricted to its projects.

### 2.1 Roles

Twelve roles are predefined, and administrators can define custom roles from the same permissions.

| Role | Purpose | Cannot |
|---|---|---|
| Platform Super Admin | Everything, including identity, security settings and emergency access | — (keep to a few named people) |
| Fabric Administrator | Runs the cluster: members, networks, storage, enrolment, alerts, quotas | Manage people, power hardware |
| Hardware Operator | Commissions, installs and powers physical machines in assigned hardware pools | Touch Incus or applications |
| Organization Owner | Runs one organisation: its projects, people and applications | Touch infrastructure |
| Project Administrator | Runs one project: its members, environments and applications | Touch infrastructure |
| Application Designer | Designs applications and previews plans | Deploy |
| Application Operator | Deploys designs and starts, stops and recovers applications | Open terminal sessions |
| Instance Access | Opens terminal, PowerShell or remote-desktop sessions on running modules | Change or operate anything else |
| Instance Administrator | Everything Instance Access allows, and a terminal and file copies as root in Linux modules, which also read the module's secrets | Change or operate anything else |
| Viewer | Reads what the scope contains: applications and their health | Read the audit log; change anything |
| Auditor | Reads what the scope contains, plus its audit trail | Change anything |
| Metrics Reader | Scrapes the control plane's metrics | Anything else |

Service identities hold roles like people do, for the worker, CI and integrations. They are withheld from security and people-management permissions and never get interactive sessions.

### 2.2 Permissions

Permissions are fine-grained, so a team can hold exactly what it needs:

- storage and network teams need not be full administrators: `storage.manage` and `network.manage` are separate permissions;
- operating an application (`application.operate`: start, stop, restart, recover) is separate from deploying it (`application.deploy`) and from removing it (`application.delete`), and sending its volume backups out of the cluster or bringing an export back (`volume.export`, `volume.import`) is separate from operating it;
- setting an application's secrets (`application.secret.manage`) is separate from deploying it. Nobody can read a value back, but whoever may deploy the application can deploy a program that reads its own secrets (ADR 0033);
- an organisation's accounts at container registries (`registry.manage`) belong to its Organization Owner. Nobody can read a password back, but whoever designs or deploys in the organisation can use every image the account can read ([ADR 0035](../adr/0035-registry-accounts-belong-to-an-organisation.md));
- risky actions need a second person's approval: evacuating a server although a workload would lose service, confirming a failed server is off, sensitive cluster settings, powering or removing hardware, and creating an administrator token;
- an access policy can ask for an approval on a few more permissions, those whose every route asks for one: evacuating a server (`cluster.evacuate`, also the evacuate step of a rolling upgrade), opening a terminal or remote desktop outside production (`instance.console`, `instance.desktop`), and exporting a volume backup out of the cluster or importing an export (`volume.export`, `volume.import`; ADR 0028, amendment 3). An approval of a tenant permission is requested and decided on the application its target names (`instance:<application>/<instance>`, `volume:<application>/<volume>/<backup or export id>`), so an organisation owner or project administrator can approve it without a platform role. A policy on any other permission is refused (`400 approval_not_enforceable`), because nothing would ask for the approval and the policy would protect nothing. `GET /api/v1/identity/permissions` marks the permissions a policy may name (`approvalPolicy`);
- an access policy can require multi-factor sign-in for changes to infrastructure and security, or for environments of a given kind such as production. The infrastructure option covers changes to the cluster, networks, storage and hardware, and every security permission (sign-in settings, policies, tokens, service identities, people, roles, emergency access), so a session without a second factor cannot switch the rule off or mint a credential around it. Reading the cluster, metrics and alerts is not covered. A new installation starts with a policy that has the infrastructure option on; an upgraded one keeps its own rules ([ADR 0032](../adr/0032-a-second-factor-for-local-accounts.md)). The policies apply to service identities too: a program cannot give a second factor, so under a policy it cannot do what the policy covers; otherwise a person without a second factor could act through a machine credential. An enabled multi-factor policy is refused (`409 mfa_unavailable`) until somebody has signed in here with a second factor, through an identity provider that answers, or has a local account with two-step sign-in. Taking the last of these away while the policy is on is refused too.

## 3. Scope: who may do it where

A role binds to a **scope**, so a team can design and run its own applications and see no one else's.

```mermaid
flowchart TB
  P["Platform<br/>(whole cluster)"] --> O1["Organisation: acme"]
  O1 --> T1["Project: team-a"]
  O1 --> T2["Project: team-b"]
  T1 --> E1["Environment: production<br/>(its own Incus project)"]
  T1 --> AP1["Application: shop"]
  T1 --> AP2["Application: reports"]
  T2 --> AP3["Application: intranet"]

  B1(["Assignment: alice = Application Operator @ team-a"]) -.-> T1
  B2(["Assignment: bob = Application Designer @ shop"]) -.-> AP1
  B3(["Assignment: carol = Auditor @ platform"]) -.-> P
  B4(["Assignment: ci-shop = Application Operator @ shop"]) -.-> AP1
```

- A **role assignment** is an identity, a role and a scope. An assignment at a scope applies to everything beneath it.
- Platform roles such as Fabric Administrator and Platform Super Admin are bound at platform scope. Designers and operators are bound at project or application scope. Hardware Operators can be bound to a hardware pool.
- Each environment of a project owns one restricted Incus project ([section 5](#5-best-practice-by-layer)). This keeps Apelora's authorisation and Incus's isolation aligned.
- Assignments live in PostgreSQL. Administrators manage them in the Console. Every change is audited.

## 4. Request path: how one action is authorised

```mermaid
sequenceDiagram
  autonumber
  actor U as User
  participant UI as Studio or Console
  participant API as Control plane API
  participant DB as PostgreSQL
  participant W as Deployment worker
  participant I as Incus (mTLS)

  U->>UI: Click Deploy
  UI->>API: POST /applications/shop/deployments (token, Idempotency-Key)
  API->>API: Authenticate token (hash lookup, expiry, revoked?)
  API->>API: Authorise: role allows deploy at scope shop?
  API->>API: Validate input and quotas
  API->>DB: Save revision, queue jobs, write audit event (one transaction)
  API-->>UI: 202 with job ids
  W->>DB: Claim job (lease, generation)
  W->>I: Create instance with the deploy identity (restricted to the project)
  I-->>W: Operation result
  W->>DB: Record result and audit event
  UI->>API: GET status (same checks)
```

Three points matter:

- The check happens on the server (step 3).
- The audit write is in the same transaction as the work it describes (step 5).
- The worker uses a **different, narrower** Incus identity than the administrator identity the API uses for cluster administration (step 8, [ADR 0003](../adr/0003-incus-identities-and-cluster-join.md)).

## 5. Best practice by layer

```mermaid
flowchart TB
  L1["1 Interfaces: Studio, Console<br/>hide what is not allowed, no secrets in the browser,<br/>strict CSP, no token in localStorage"]
  L2["2 API<br/>authenticate, authorise every route, validate input,<br/>idempotency, rate limits, audit"]
  L3["3 Control plane and worker<br/>one permission table, separate identities,<br/>fenced jobs, secrets from the secret store"]
  L4["4 PostgreSQL<br/>least-privilege database roles, project column on every row,<br/>encryption at rest, tested backups"]
  L5["5 Incus<br/>mTLS with pinned server certificate, restricted certificate,<br/>restricted projects, unprivileged containers"]
  L6["6 Network<br/>deny by default, per-application networks,<br/>separate management and storage networks"]
  L7["7 Storage<br/>per-project volumes and quotas, ownership and fencing,<br/>encryption, snapshots are not backups"]
  L8["8 Hosts and supply chain<br/>minimal OS, MAAS or enrolment approval, BMC credentials isolated,<br/>pinned and scanned dependencies, signed releases"]
  L1 --> L2 --> L3 --> L4
  L3 --> L5 --> L6
  L5 --> L7
  L5 --> L8
```

The picture shows the target for each layer. The table says what Apelora does today. The list after it names what is not built yet.

| Layer | What Apelora does |
|---|---|
| **Interfaces** | Navigation and buttons follow the caller's permissions (`whoami`, and per-resource `actions`). The token lives in the tab's `sessionStorage`, never `localStorage`. The browser talks only to the Apelora API. Destructive actions need the name typed. Designs hold no secret values: a secret property holds a reference name. Both apps are served under a strict content security policy and security headers. People sign in with OpenID Connect (authorization code with PKCE), a directory or a local account. Provider tokens live at most an hour. Apelora sessions end after 8 hours, or after 1 hour unused. |
| **API** | Authentication and a named permission on every route, checked against the exact object at its scope. Tokens are hashed and have an expiry and revocation. Input is validated. `Idempotency-Key` on deployments. Rate limits on public routes, refused tokens and writes (`429` with `Retry-After`). Security headers on every response. Error bodies carry a stable code and never reveal internals. Audit events. The OpenAPI document is the contract. |
| **Control plane and worker** | One permission catalogue in one crate. Two Incus identities: the deploy identity, restricted to its projects, and the admin identity, only for cluster administration. Jobs run with leases and fencing generations. Secrets are not logged (`Debug` redaction). Webhook secrets and sector credentials are referred to by name and read from the services' environment, never stored in the database. |
| **PostgreSQL** | Apelora's state only. Migrations are in the repository. Applications belong to a project, and the API filters every read by the caller's scope. Audit rows carry their organisation, project and application. The audit table is append-only. Backup and restore-drill scripts exist ([runbook](../runbooks/apelora-database-backup.md)). |
| **Incus** | Mutual TLS with the server certificate pinned. The deploy identity is restricted to listed projects. Each environment has a restricted project with quotas mirrored as project limits (CPU, memory, disk, instance counts). Containers are unprivileged. Tenants get no host mounts and no raw configuration. Incus healing is off by default. Certificate rotation has a [runbook](../runbooks/certificates.md). |
| **Network** | Connections are deny by default, compiled from the graph. Each application gets its own OVN network with ACLs. Internet access only through an explicit `@external`. |
| **Storage** | Ownership labels (`user.apelora.*`) are written only by Apelora. Volumes are created in the environment's project, under its quotas. Fencing comes before any restart of a module on shared storage ([storage](STORAGE.md)). |
| **Hosts and supply chain** | `cargo deny`, npm licence and audit checks, and secret scanning. Draft releases carry checksums and build-provenance attestations. The offline release bundle is signed and carries a software inventory. The Incus version is pinned (`upstream.lock.yaml`). Servers join only after an administrator approves them. |

Not built yet:

- **Interfaces:** an idle sign-out for identity-provider sign-ins (Apelora's own sessions already end after 1 hour unused). No sensitive data in URLs is a rule, not a check.
- **API:** `ETag` and `If-Match` on documents (drafts detect conflicts in their own way, with 409 `draft_conflict`). A CORS allow-list. A request size limit of Apelora's own.
- **Control plane and worker:** reading secrets from a secret-store service rather than environment files. Short-lived credentials for CI. A periodic access-review report. An alarm on emergency access.
- **PostgreSQL:** separate database roles for the application (no DDL, no superuser), for migrations and for read-only reporting. TLS to a database on another host is required (`sslmode=verify-full`, or `APELORA_DATABASE_ALLOW_PLAINTEXT=1`). Row filters by project inside the database. Encryption at rest.
- **Incus:** certificate rotation on a schedule. Incus-side events correlated with Apelora's audit trail.
- **Network:** management, storage and BMC networks separated and unreachable from tenant networks is a deployment rule, not something Apelora checks. Egress allow-lists.
- **Storage:** encryption where the backend supports it. Scheduled restore tests of application volumes.
- **Hosts and supply chain:** a software bill of materials in a standard format. A minimal host image. A host patching runbook. Separate credentials per environment.

## 6. API tokens with a legacy role

Before scoped roles existed, Apelora had four platform-wide roles. They remain for one purpose: an API token (`apl_`) carries one of them. Each request made with such a token passes the same route gate as everyone else. Its role is mapped onto the catalogue permissions (`legacy_requirement` in `services/control-plane/src/api/authz.rs`, roles in `Role::allows`, `crates/domain`). Turn these tokens off with `APELORA_LEGACY_TOKENS=disabled` once people sign in through a provider.

A token can instead hold one of four built-in roles: `fabric-administrator`, `application-operator`, `application-designer` or `auditor`. It then holds exactly that role's permissions ([section 2.1](#21-roles) lists them), across the whole platform, and passes the gate through that list (`TokenRole` in `authz.rs`). A built-in role key never gives a token the wider older role of the same family: a `fabric-administrator` token cannot manage tokens or people, and an `auditor` token made since 11 December 2026 does not read capacity. The table below is for tokens made with the older names `fabric-admin`, `operator` and `studio-designer`, and for `auditor` tokens made before that date.

| Capability | fabric-admin | operator | studio-designer | auditor |
|---|:-:|:-:|:-:|:-:|
| See inventory and application status | ✓ | ✓ | ✓ | ✓ |
| Create and edit application designs, preview a plan | ✓ | ✓ | ✓ | — |
| Deploy, start, stop, delete application instances | ✓ | ✓ | — | — |
| Members, evacuation, machine enrolment, join tokens | ✓ | — | — | — |
| See alerts (`cluster.view`) | ✓ | ✓ | ✓ | ✓ |
| Acknowledge and silence alerts (`alert.respond`); change alert rules and webhooks (`alert.configure`) | ✓ | — | — | — |
| API tokens | ✓ | — | — | — |
| Audit log | ✓ | — | — | ✓ |

The six legacy permissions behind these roles, and the catalogue permissions each one stands for:

| Legacy permission | Held by | Stands for |
|---|---|---|
| `read-inventory` | every legacy role | reading: cluster, hardware, organisations, projects, applications, logs, metrics, capacity, users |
| `read-audit` | fabric-admin, auditor | `audit.read` |
| `design-applications` | fabric-admin, operator, studio-designer | `application.create`, `application.design` |
| `deploy` | fabric-admin, operator | `application.deploy`, `application.operate`, `application.delete`, `instance.manage`, `volume.export`, `volume.import` |
| `manage-infrastructure` | fabric-admin | cluster, network, storage, enrolment, hardware, alerts, quotas, support bundle, approvals |
| `manage-tokens` | fabric-admin | tokens, and all identity and platform-security administration; the secrets of applications |

Legacy tokens never get terminal or remote-desktop sessions. They are exempt from approvals and multi-factor rules, except that they cannot create `fabric-administrator` or `fabric-admin` tokens.

## 7. Identities

| Identity | How it works | Not built yet |
|---|---|---|
| People | Sign in with OpenID Connect, a local account or a directory (LDAP over TLS). Groups from a provider or a directory map onto Apelora groups, each mapping tied to its source ([ADR 0016](../adr/0016-group-mappings-name-their-source.md)). Multi-factor authentication is the provider's job; a local account has two-step sign-in ([ADR 0032](../adr/0032-a-second-factor-for-local-accounts.md)). | — |
| Automation | Service identities with roles and expiring service tokens. Personal tokens for a person's own scripts. API tokens with a legacy role. Each token is shown once, stored hashed, and expires. API tokens also record their last use. | — |
| Apelora → Incus | Two certificates: the deploy identity (restricted) and the admin identity (unrestricted). | Rotation on a schedule; keeping them only in a secret store |
| Servers → cluster | Single-use join tokens, issued after an administrator approves the machine. MAAS can commission and install machines ([ADR 0002](../adr/0002-bare-metal-provisioning-maas.md)). | — |

## 8. Break-glass

Direct access to Incus on a server bypasses Apelora's authorisation and audit. It exists for outages, for example a loss of quorum (see the runbooks). It is therefore:

- limited to a few named administrators;
- done from the server itself;
- announced beforehand;
- followed by a written account;
- reconciled afterwards: Apelora reads the actual Incus state before it acts again.

It is never offered to tenants or designers. Inside Apelora, the matching tool is emergency access: a Platform Super Admin grants a person a role for at most 4 hours, with a written reason, and every request under it is audited.

## Status

The scoped access model ([ADR 0005](../adr/0005-access-model.md)) is built: roles, scopes, OpenID Connect validation, directories, local accounts, the evaluator, approvals, emergency access, service identities, tenancy with Incus project limits, and the audit trail. Live enterprise identity providers and the MAAS entitlement mapping are not verified. The items under "Not built yet" in sections 5 and 7 are open. What was tested, and how, is in [identity and authorization](IDENTITY-AND-AUTHORIZATION.md#status) and [current state](current-state.md).

## Related

- [Identity and authorization](IDENTITY-AND-AUTHORIZATION.md): the full reference.
- [ADR 0003](../adr/0003-incus-identities-and-cluster-join.md) (Incus identities), [ADR 0005](../adr/0005-access-model.md) (access model), [ADR 0012](../adr/0012-tenancy-on-incus-projects.md) (tenancy on Incus projects), [ADR 0016](../adr/0016-group-mappings-name-their-source.md) (group mappings).
- [Connections and scale](CONNECTIONS-AND-SCALE.md): every connection and how it is authenticated.
