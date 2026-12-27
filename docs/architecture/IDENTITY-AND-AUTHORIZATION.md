# Identity and authorization

This page is the reference for how Apelora knows who is calling and decides what they may do. It covers roles, scopes and permissions, every way to sign in, tokens, approvals, emergency access, the link to Incus projects and quotas, terminal sessions into modules, and the audit trail. It is written for administrators who set up and run access, and for advanced users who automate against the API. The reasons behind the design are on [access and roles](ACCESS-AND-ROLES.md). Apelora's words are explained in the [glossary](../guides/glossary.md).

**Key ideas**

- Access is a role, held at a scope: a role is a set of permissions, and a scope says where it applies.
- Every API route is closed unless it names the permission it needs, and the server checks that permission against the exact object.
- Nobody can grant, approve or mint more than they hold, and protected actions need a second person.
- People sign in through an identity provider, a directory or a local account. Scripts use tokens that expire.
- Every change is written to an append-only audit trail in the same transaction as the change itself.

## 1. Model

```mermaid
flowchart LR
  P["Person<br/>(OIDC sign-in)"] --> A
  G["Group<br/>(from the groups claim<br/>or created in Apelora)"] --> A
  S["Service identity<br/>(automation)"] --> A
  A["Role assignment<br/>role + scope + optional<br/>conditions and expiry"] --> E["Evaluator<br/>deny by default"]
  R["Role<br/>(11 predefined, custom)"] --> A
  E --> D{"Allowed?"}
  D -- "needs approval" --> AP["Approval by a<br/>different person"]
  D -- yes --> ACT["Action"]
  ACT --> AU[("Append-only audit")]
  D -- no --> AU
```

A **principal** is whoever makes a request: a person, a group they belong to, or a service identity. A **role assignment** gives a principal a role at a scope. It can also carry conditions and an expiry. The **evaluator** answers every request. It denies anything no assignment allows.

### Scopes

A **scope** is where an assignment applies. Scopes nest, and an assignment at one scope applies to everything below it.

```mermaid
flowchart TB
  PL["Platform"] --> ORG["Organisation: acme"]
  PL --> POOL["Hardware pool: rack-a"]
  ORG --> PRJ["Project: shop-team"]
  PRJ --> ENV["Environments: production, staging<br/>each with its own Incus project"]
  PRJ --> APP["Application: shop"]
  A1(["alice: Organization Owner at acme"]) -.-> ORG
  A2(["bob: Application Designer at shop"]) -.-> APP
  A3(["carol: Auditor at platform"]) -.-> PL
  A4(["dan: Hardware Operator at rack-a"]) -.-> POOL
```

- The tenant tree is platform → organisation → project → application (`crates/auth/src/scope.rs`).
- A **hardware pool** is a separate branch under the platform. It names a group of physical machines, such as a MAAS resource pool. Only infrastructure permissions apply there.
- A project holds **environments**. Each environment has a kind: production, staging, development or other. Policies refer to the kind, for example "production needs a second person". Each environment owns a restricted Incus project ([section 4](#4-backends)).

### Permissions

A **permission** is one named action, such as `application.deploy`. All of them are listed in one catalogue (`crates/auth/src/permission.rs`). Each belongs to a class:

| Class | Covers | Narrowest scope it may be granted at |
|---|---|---|
| `Tenant` | applications, projects, environments, members of a scope | down to project or application, per permission |
| `Infrastructure` | cluster, networks, storage, hardware, alerts, quotas, metrics | platform, or a hardware pool for `hardware.*` |
| `Security` | identity, policy, tokens, emergency access | platform only |

The narrowest scope is the permission's **floor**. Only `Tenant` permissions can be granted below platform level. A project role can therefore never reach servers, the cluster or the platform's own security settings.

Some permissions are carried out only after a second person approves them: `cluster.evacuate_unsafe`, `cluster.fence_confirm`, `cluster.sensitive_change`, `hardware.power`, `hardware.delete` and `token.create_admin`. Terminal and remote-desktop sessions (`instance.console`, `instance.desktop`) need an approval in production.

### Roles

A **role** is a set of catalogue permissions. Nothing checks a role's name. There are twelve predefined roles, and administrators can define custom ones.

| Role (key) | What it is for | Scopes it can be assigned at |
|---|---|---|
| Platform Super Admin (`platform-super-admin`) | Everything, including identity, security settings and emergency access. Keep to a few named people. | platform |
| Fabric Administrator (`fabric-administrator`) | Runs the cluster: members, networks, storage and enrolment. Does not manage people or hardware power. | platform |
| Hardware Operator (`hardware-operator`) | Commissions, installs and powers physical machines in assigned hardware pools. No Incus or application access. | platform, hardware pool |
| Organization Owner (`organization-owner`) | Runs one organisation: its projects, people and applications, within the limits the platform allocates. No infrastructure access. | organisation |
| Project Administrator (`project-administrator`) | Runs one project: its members, environments and applications. | project |
| Application Designer (`application-designer`) | Creates and edits application graphs and previews plans. Cannot deploy. | project, application |
| Application Operator (`application-operator`) | Deploys approved designs and starts, stops and recovers applications. | project, application |
| Instance Access (`instance-access`) | Opens terminal, PowerShell or remote-desktop sessions on running modules ([section 7](#7-interactive-access-to-modules-terminal-powershell)). | project, application |
| Instance Administrator (`instance-administrator`) | Everything Instance Access allows, and a terminal and file copies as root in Linux modules ([ADR 0040](../adr/0040-root-in-a-module-is-a-permission-of-its-own.md)). | project, application |
| Viewer (`viewer`) | Reads what the scope contains. | any tenant scope |
| Auditor (`auditor`) | Reads what the scope contains, plus its audit trail. Changes nothing. | any tenant scope |
| Metrics Reader (`metrics-reader`) | Scrapes the control plane's metrics and nothing else. Meant for the metrics collector's service identity ([monitoring](MONITORING.md)). | platform |

### Groups from outside Apelora

A group can take its members from an identity provider's groups claim, or from a directory ([ADR 0016](../adr/0016-group-mappings-name-their-source.md)).

- The mapping records its **source**: the provider's issuer, or `directory:<id>` for a directory.
- It also records the external group name. For a directory this is the group's full DN, always spelled one way (`ldap::normalize_dn`).
- A credential's groups match only mappings of its own source. Another provider, or another branch of the directory, cannot produce a member by using the same group name.
- Mapping a group (`PUT /api/v1/identity/groups/{group}/external`) passes the escalation guard for each role the group holds, just as adding a member does (`membership_refused`).
- Mappings made before sources were recorded match nobody. At the first start after migration 0033, the control plane binds them to the only source if exactly one identity provider, and nothing else, is configured. Otherwise the API marks them `needsSource` and the Console asks for one.

### Service identities and tokens

- **Service identities** hold roles like people do. They are withheld from security and people-management permissions, and they never get interactive sessions.
- **Personal tokens** (`apt_`) belong to one person and act as that person, with what that person holds at each request. They never open interactive sessions or make credentials ([section 3](#3-sign-in)).
- **Legacy API tokens** (`apl_`) are platform-wide. A token holds either one of four older roles ([the table for API tokens](ACCESS-AND-ROLES.md#6-api-tokens-with-a-legacy-role)), or one of the built-in roles `fabric-administrator`, `application-operator`, `application-designer` and `auditor`, with exactly that role's permissions across the whole platform. They pass the same route gate as everyone else: an older role through its mapping onto catalogue permissions, a built-in role through its own permission list. They are exempt from approvals and multi-factor rules, because they cannot present either. They cannot create `fabric-administrator` or `fabric-admin` tokens. Set `APELORA_LEGACY_TOKENS=disabled` once people sign in through OIDC.

## 2. Request path

```mermaid
sequenceDiagram
  participant B as Browser
  participant API as Control plane
  participant DB as PostgreSQL
  B->>API: request + bearer (OIDC access token or apl_ token)
  API->>API: validate token (signature, issuer, audience, expiry)
  API->>API: route gate (GATES): route listed? else deny
  API->>DB: resolve resource in caller's scope (404 if not visible)
  API->>API: allow(permission, exact resource), MFA/approval policy
  API->>DB: one transaction: change + audit row + outbox message
  API-->>B: result (+ per-resource `actions` for the UI)
```

The answer includes, per resource, the `actions` this caller may take. The Studio and the Console use them to enable buttons.

These rules are enforced on every request:

- **Closed by default.** A route that is not listed in the route gate (`GATES`) is refused for every caller: people, services, legacy tokens and the development principal.
- **Exact resource.** Every handler checks the exact object. An object the caller cannot see answers 404.
- **No escalation.** The escalation guard (`check_assignment`) stops anyone from granting more than they hold, or at a wider scope. The preview endpoint runs the same checks as create.
- **Group membership is a grant.** Adding someone to a group gives them the group's roles. So `group.manage` is not enough when the group holds roles. The caller must be able to grant each of the group's live assignments to that person. Otherwise the answer is 403 `membership_refused`, audited as a denied `group.member.add`. A group with no roles stays a `group.manage` matter.
- **Leaving a group is a revocation.** Removing someone from a group takes those roles away. It passes the revocation test below for each role, or answers 403 `membership_refused`, audited as a denied `group.member.remove`.
- **Revoking needs the power to grant.** Only someone who could grant a role at that scope may revoke it (`check_revocation`). Otherwise the answer is 403 `revocation_refused`, audited. Emergency grants can also be ended with `platform.emergency_access`.
- **Tokens never exceed their creator.** An API token's role is refused when it carries any permission the creator does not hold at platform level (for a built-in role, its own permission list; for an older role, its mapping): 403 `token_exceeds_caller`, audited as a denied `token.create`.
- **An administrator token needs a second person.** A `fabric-administrator` or `fabric-admin` token needs another person's approval of `token.create_admin` on `token:fabric-admin`. Legacy tokens cannot present an approval and are refused with `approval_unavailable`.
- **Every token expires.** The lifetime is 1–365 days, 90 by default, through the API and the command line (`--expires-in-days`). A service token that asks for more is refused with 400. It is not shortened.
- **The last super admin stays.** Disabling a person, revoking an assignment or removing a group member is refused when it would leave no enabled person holding `platform-super-admin` at platform level. That person may hold it directly or through a group membership recorded in Apelora. The answer is 409 `last_super_admin`, audited as denied. The change and the count run in one transaction under an advisory lock, so two concurrent changes cannot both pass. Membership through an identity provider's group claim is not counted, because it is only known at sign-in. With no super admin at all, for example a platform run on API tokens, nothing is refused.
- **Approvals.** A flagged permission needs a recorded approval by a different person, for the exact action and target. An approval is used once and lasts 30 minutes. It is sent in the `Apelora-Approval` header. Self-approval is refused.
- **Only a signed-in person decides an approval.** Approving or rejecting with a legacy `apl_` token answers 403 `approval_needs_a_person`, audited as denied. Personal and service tokens are already refused. A token is a principal of its own, so its holder could otherwise approve their own request.
- **Emergency access** lasts at most 4 hours and needs a written reason. Nobody can grant it to themselves. Every request made under it is audited.
- **Audit.** The audit trail is append-only and written in the same transaction as the change ([section 8](#8-audit-trail)). Reads are limited to what the caller may see. Denials of sensitive actions are recorded.

## 3. Sign-in

How people and administrators use sign-in, with screenshots and troubleshooting, is in the guide [Signing in](../guides/signing-in.md).

Apelora accepts these credentials:

| Credential | Prefix | Who makes it | Lifetime |
|---|---|---|---|
| Identity-provider access token | none (a signed token) | the organisation's OpenID Connect provider | at most one hour |
| Apelora session | `apu_` | a password or directory sign-in | 8 hours, ends after 1 hour unused |
| Personal token | `apt_` | a person, for their own scripts | 1–365 days |
| Service token | `aps_` | an administrator, for a service identity | 1–365 days, 90 by default |
| API token | `apl_` | an administrator or the command line | 1–365 days, 90 by default |
| Setup token | `apw_` | an administrator, to set a local account's password | 24 hours, used once |

### Identity providers (OpenID Connect)

`crates/identity` validates provider access tokens:

- asymmetric algorithms only, so no `none` and no shared-secret algorithms;
- issuer and audience pinned;
- `exp`, `nbf` and `iat` checked with 30 s of leeway;
- a maximum lifetime;
- the key set fetched over TLS only (loopback is allowed for development), then cached.

A token issued for another audience, such as an application's end-user token, is refused. Multi-factor sign-in is read from configured `amr` and `acr` values, and an access policy can require it.

**Where providers are configured.** Platform administrators (`platform.security.manage`) add, edit, turn off and remove identity providers in the Fabric Console, under Identity & Access → Sign-in. Changes apply at once, without a restart, and are audited as `identity.provider.saved` and `identity.provider.deleted`. Any OpenID Connect provider works. Per provider you set:

- the name on the button;
- the issuer and the audiences;
- an optional public browser client ID, with no secret (the browser uses the authorization code flow with PKCE, `state` and `nonce`);
- the scopes;
- the groups claim and the username claim;
- the `amr` and `acr` values that count as multi-factor;
- the clients a token must be issued to (`azp`).

*Check connection* reads the provider's discovery document and key set before saving. A provider set by environment variables keeps working and is shown read-only. The variables are `APELORA_OIDC_ISSUER`, `APELORA_OIDC_AUDIENCE`, `APELORA_OIDC_CLIENT_ID`, `APELORA_OIDC_SCOPES`, `APELORA_OIDC_LABEL` and the claim variables (see `.env.example`).

**Choosing the provider for a token.** The control plane reads the token's `iss` without verifying it, only to pick the configured provider with that issuer. It then verifies the token against that provider alone. An issuer nobody configured is refused.

### API tokens

API tokens (`apl_`) are made by a person or token that holds everything the token's role can do. They expire within a year. The role is named by a built-in role key (`fabric-administrator`, `application-operator`, `application-designer`, `auditor`), which gives the token exactly that built-in role, or by an older name (`fabric-admin`, `operator`, `studio-designer`), which gives the wider older role. The token's record (`GET /api/v1/tokens`) shows the role and `legacy: true` for an older one; `GET /api/v1/whoami` with a built-in token lists its role as a platform-wide assignment. A built-in token is stored as `builtin:<key>` (migration `0040_token_builtin_roles.sql`), which an earlier release refuses as an unknown role instead of reading it as an older one. Tokens made before the change keep their role. A `fabric-administrator` or `fabric-admin` token needs an approval ([section 2](#2-request-path)). Once people sign in with a provider, API tokens can be turned off in the Console (`identity.api_tokens.disabled`). `APELORA_LEGACY_TOKENS=disabled` turns them off for good, and the Console cannot turn them back on.

### Personal tokens

A person makes tokens for their own scripts under *Your tokens* in the Console's user menu (`GET/POST /api/v1/me/tokens`, `POST …/{id}/rotate`, `DELETE …/{id}`). Code: `services/control-plane/src/api/account.rs`, `crates/persistence/src/personal_tokens.rs`, migration `0026_personal_tokens.sql`.

```mermaid
stateDiagram-v2
  [*] --> Live : created, shown once
  Live --> Replaced : rotated, old one kept for the overlap
  Replaced --> Ended : overlap over
  Live --> Ended : expired
  Live --> Ended : revoked by the person or by token.manage
  Live --> Ended : the person is disabled
  Ended --> [*]
```

- **Prefix and storage.** A token is `apt_` followed by 64 hex characters (256 random bits). It is stored as SHA-256 and shown once (`Cache-Control: no-store`). It is never logged or audited. It has its own prefix, not `apl_`, because these are not legacy role tokens. They keep working when `APELORA_LEGACY_TOKENS=disabled`, the secret scan and the `credential refused` log line can name them, and nothing that checks `apl_` changes meaning.
- **What a token can do.** Nothing of its own. Each request made with it looks up the person's role assignments and Apelora group memberships at that moment (`caller_for`). A revoked role, a removed membership or a disabled account therefore takes effect on the next request. Groups that come only from an identity provider's token are not known, so they do not apply. A token never counts as multi-factor, so policies that require it refuse tokens. A local account's tokens stop when local accounts are turned off.
- **What it can never do.** The route gate refuses these with 403 `personal_token_refused`, audited as `access.denied` (`account::REFUSED_TO_PERSONAL_TOKENS`): open terminal or PowerShell sessions (the session access check also refuses this); create or rotate personal tokens; create API tokens, service identities, local accounts or setup links; create cluster join tokens; change a password; approve someone else's request; grant emergency access. A leaked token therefore cannot outlive its own expiry or mint a stronger credential.
- **Lifetime.** 1–365 days, with no default: a request without one gets 400. A person may hold at most 20 live tokens. The 21st answers 409 `too_many_tokens`, counted under the person's row lock.
- **Rotation.** `POST /api/v1/me/tokens/{id}/rotate {overlapMinutes 0–1440 (default 60), expiresInDays?}` makes a successor with the same name. The successor gets the old token's lifetime unless another is given. The old token is shortened to the overlap. A token can be rotated once: a second rotation answers 409 `already_rotated`, so rotate the successor instead. Both are listed, the old one as *Replaced* until it expires.
- **Revocation.** A person revokes their own (`DELETE /api/v1/me/tokens/{id}`). Another person's id answers 404. Administrators with `token.manage` list and revoke anyone's (`GET /api/v1/identity/personal-tokens[?user=]`, `DELETE …/{id}`; in the Console under Identity & Access → Sign-ins & tokens). Disabling a person revokes their tokens in the same transaction (`revoked_by = disabled`), so enabling the person again brings no old token back.
- **Audit.** `personal_token.create`, `personal_token.rotate` and `personal_token.revoke`, each in the change's transaction, with the token's id and name and never the secret.

### Active sign-ins

A person sees their own Apelora sessions, from password and directory sign-ins, under *Your sign-ins* (`GET /api/v1/me/sign-ins`). Each shows the method, when it started, when it was last used, the absolute limit, when it ends unless used again, and which one is this browser. The person can end any of them (`DELETE /api/v1/me/sign-ins/{id}`). Administrators with `user.manage` see and end anyone's (`GET /api/v1/identity/sign-ins[?user=]`, `DELETE …/{id}`). Ending one is audited as `auth.session.ended`.

A sign-in with an identity provider's token is **not** a session Apelora holds. It is not listed. It ends when the provider's token expires, at most an hour later, and the page says so (`credential: identity-provider` in the response and in `whoami`).

### Local accounts

A local account is a username and password that Apelora itself checks ([ADR 0007](../adr/0007-sign-in-methods.md), [design](../design/sign-in-methods.md)). Code: `services/control-plane/src/api/sessions_auth.rs`, `crates/persistence/src/local_accounts.rs`, `user_sessions.rs`, migration `0017_sign_in_methods.sql`.

- **What it is.** A `users` row with the issuer `apelora:local` and the lowercase username as subject, plus a `local_credentials` row. A username matches `[a-z0-9._-]{2,64}`, also enforced by a database CHECK. Usernames are unique across every issuer.
- **Turning them on.** The setting `auth.local_accounts` is off by default. It is changed with `PUT /api/v1/identity/sign-in/local-accounts`, needs `platform.security.manage` and is audited.
- **Creating and resetting.** An administrator with `user.manage` creates an account (`POST /api/v1/identity/local-accounts`) or resets one (`POST …/{id}/reset`). Both return a one-time setup token: `apw_` and 64 hex characters, valid 24 hours, stored as SHA-256, sent with `Cache-Control: no-store`. The Console turns it into the link `#/set-password?token=…`. The token sits in the address fragment, so it never reaches a server log. The person sets the password with `POST /api/v1/sign-in/setup`, which spends the link atomically. A reset removes the password and revokes every session. Nobody can reset their own account.
- **Hashing.** Argon2id (RustCrypto `argon2`) with 19 456 KiB of memory, 2 passes and 1 lane, stored as a PHC string in `password_hash` and computed on the blocking pool. A password has 12 to 128 characters and must not be the username. There are no composition rules.
- **Sign-in** (`POST /api/v1/sign-in/password`, public). Every refusal answers `401 invalid_credentials` with "The username or password is incorrect." Every path costs one Argon2id check, so timing reveals nothing. Unknown, disabled, locked and not-yet-set-up accounts are checked against a dummy hash made with the same parameters (`sessions_auth::plan` decides, and tests count the dummy checks).
- **Lockout.** Five failures in a row lock the account for 15 minutes (`locked_until`, by the database clock). Attempts during a lock are not counted. A success resets the count.
- **Rate limit.** Each client address gets 10 refused attempts at once, and then one every 6 seconds, across sign-in, setup and password change. An attempt with the right password, setup link or code is given back, so an office behind one address can sign in together. The address is the one the rate limits use (`rate_limit::client_ip`): the TCP peer, or the address it forwarded for when the peer is a trusted proxy: one on the control plane's own host, or those in `APELORA_TRUSTED_PROXIES`, which replaces that default. IPv6 clients count per /64. The same address is recorded in the sign-in audit rows and in terminal sessions. The counts are in the database, so they hold over all control plane processes ([ADR 0037](../adr/0037-limits-on-guessing-are-counted-in-the-database.md)). Over the limit, the answer is `429 rate_limited` with `Retry-After`.
- **Size.** Passwords longer than 512 bytes are never hashed.
- **Directory sign-in on the same endpoint.** With the optional `directory` field, the endpoint binds to that directory as the person (`directories::verify_directory_sign_in`), creates or refreshes them (`upsert_directory_user`) and issues a session with the directory's groups as external groups. A directory not offered for sign-in answers `400 directory_unavailable`. With local accounts off, the answer is `400 local_accounts_disabled`.
- **Sessions.** `issue_session(pool, user_id, method, external_groups)` is the one place `apu_` tokens are made: 32 random bytes as hex, stored as SHA-256. `resolve_principal` accepts a session that is not revoked, is before its absolute expiry of 8 hours, was used within the last hour, and whose person is not disabled. A password session also needs local accounts to be on. Every use updates `last_used_at`.
- **Groups in a session.** The person's Apelora groups, plus groups mapped to the session's `group_source` whose external name is in the session's `external_groups`. A directory sign-in records `directory:<id>` as the source. `mfa` is true for a session whose sign-in gave a second factor, except while a Platform Super Admin has used one through an identity provider that answers (`provider_brings_second_factor`, from `users.mfa_seen_at`, `mfa_provider_admin` and the standing assignments, migration 0049). It is false for every other.
- **Second factor** ([ADR 0032](../adr/0032-a-second-factor-for-local-accounts.md), `second_factor.rs`, migration `0048_expand_second_factor.sql`). A person turns it on with an authenticator app (`GET/POST /api/v1/me/second-factor`, `POST …/confirm`, `POST …/remove`), each time with the password. The app's secret is encrypted with a key derived from the password. Sign-in then answers `401 second_factor_required` after the right password, until the request carries a `code`: six digits, or one of ten recovery codes. A code works once. A wrong one answers `401 invalid_code` and counts towards the lock. An administrator's reset removes the second factor. While a multi-factor policy needs it, the last one here cannot be removed or reset (`409 mfa_unavailable`).
- **When sessions end.** On `POST /api/v1/sign-out`, a reset, a password change (which ends all the person's other sessions), disabling the person (in the same transaction) and turning local accounts off. `whoami.mfaNeeded` is set while a person's permissions on the platform or a server pool are withheld only for want of a second factor: `set-up` (turn on two-step sign-in for this local account) or `sign-in` (sign in another way). `whoami.localAccount` tells the UI to offer *Two-step sign-in* and *Change password* (`PUT /api/v1/me/password`). The current password is checked there and counts towards the lock.
- **Audit.** `auth.password.succeeded`, `auth.password.failed` (with the username, the reason `unknown|wrong|locked|disabled|code` and the address), `auth.locked`, `auth.setup.completed`, `auth.password.changed`, `auth.second_factor.enabled|removed`, `auth.signed_out`, `identity.local_account.created|reset` and `identity.local_accounts.enabled|disabled`. A password, code, secret or token is never written. Failures by unknown usernames use the actor `anonymous`. A password typed into the username field could still end up in the audit as an unknown username. That is the price of auditing failed attempts by name, and the per-address limit bounds the volume.

### Directories (LDAP over TLS)

A directory lets people sign in with their organisation's directory password ([ADR 0007](../adr/0007-sign-in-methods.md)). Directories are saved in the `directories` table (migration 0018). They are managed under Identity & Access → Sign-in → Directories (`GET/POST /api/v1/identity/sign-in/directories`, `PUT/DELETE …/{id}`, `POST …/check`). This needs `platform.security.manage`, is audited as `identity.directory.saved|deleted`, and removal needs the name typed. The rules live in `services/control-plane/src/api/ldap.rs` and `directories.rs`.

- **Encryption.** Only `ldaps://`, or `ldap://` with StartTLS. Plain LDAP is refused when saving, by the API and by a database check. TLS uses rustls (aws-lc-rs) with certificate and host-name verification always on. It trusts the directory's CA (PEM, 1 to 16 certificates) or the system's roots. TLS 1.2 or later.
- **Binding as the person.** Apelora binds with the person's own name and password. No service-account password exists. The bind name is a template with `{username}`: a DN, or a principal name such as `{username}@example.org`, which then needs a base DN and a user filter.
- **Reading the entry and groups.** With that bind, Apelora reads the person's entry: a base search on the bind DN, or the user filter under the base DN, which must find exactly one entry. It reads groups from an attribute such as `memberOf`, from a group search with `{dn}` or `{username}`, or from both.
- **Input checks.** The username is escaped per RFC 4514 inside DNs and RFC 4515 inside filters. A principal-name username containing `@`, `\` or `/` is refused. An empty password is refused before connecting, because an empty-password bind is anonymous. Settings are validated: exactly one `{username}` in the template, filters that parse, attribute names matching `[A-Za-z][A-Za-z0-9-]*` or numeric OIDs, and a URL of only scheme, host and port.
- **Time limits.** A whole sign-in has 10 s for connect, TLS, bind and searches. The list's reachability check, a TLS connection run in parallel on `GET /api/v1/identity/sign-in`, has 5 s.
- **Identity.** `users.issuer` is the directory URL. `users.subject` is the configured id attribute, else `entryUUID`, else `objectGUID` as hex, else the DN.
- **Groups.** A directory's groups are named by their full DN in one normalised spelling, so `CN=Ops, OU=Groups` and `cn=ops,ou=groups` are one group. Groups found by the search are named by their entry's DN. They become the session's external groups with `directory:<id>` as their source, and map onto Apelora groups mapped to that directory and DN (ADR 0016).
- **Functions.** `verify_directory_sign_in(state, directory_id, username, password)` returns a `DirectoryIdentity`. It audits `auth.directory.failed` with the username and reason, and answers `401 invalid_credentials`, `503 directory_unreachable`, `502 directory_entry_unreadable` or `400 directory_unavailable`. `upsert_directory_user` refuses a disabled person with `403 account_disabled` and audits `auth.directory.succeeded`. `POST /api/v1/sign-in/password` with `directory` calls both, then issues the session with method `directory`. `GET /api/v1/sign-in` lists enabled directories as `{ id, name }`.
- **Passwords** are never logged, audited, returned or stored. The check's test password is used for one bind.
- Directories do not count as a way in for the lockout guards below.

### Nobody is locked out

The server refuses any change that would leave nobody able to sign in:

- turning API tokens off while signed in with one, or while no other way in remains;
- removing or turning off the last answering provider while API tokens are off and no local account can sign in;
- turning local accounts off while signed in with one, or while API tokens are off and no provider answers.

Local accounts count as a way in when they are on and at least one account has a password and is not disabled. The API enforces these guards (`auth_config::lockout_guard`, `set_api_tokens`, `guard_leaving_local_accounts`), not only the Console.

### Sign-in page

The Fabric Console shows:

1. one button per provider that has a browser client ID;
2. a username and password form when local accounts are on: first if there is no provider, otherwise below the buttons after "or";
3. "Use an API token instead", while API tokens are accepted.

The access token is kept for the browser tab only (sessionStorage). If the provider signs someone in but Apelora refuses its token, the page says why, for example "the token lives longer than Apelora accepts". Tokens may live at most an hour.

### Troubleshooting

- Each refused credential is logged at `warn` as `credential refused`. The line holds the method, the path, the credential kind (`identity-provider token`, `Apelora session`, `service token`, `API token`), the token's issuer and the reason. The token itself is never logged.
- Refusals are not written to the audit log, because one row per bad request would let anyone fill it. A disabled account signing in is written (`auth.refused`).
- At startup and after every change, the control plane logs each provider as `identity provider accepted for sign-in` or as `identity provider not reachable` with the error. Unreachable providers are retried every minute.

### Trying it locally

`docker compose -f infra/dev/compose.yaml --profile oidc up -d` starts a development identity provider (`infra/dev/dex.yaml`, development credentials only). Add it in the Console with issuer `http://127.0.0.1:5556/dex`, and audience and client ID `apelora-console`. A realm setup guide with no secrets is in [infra/identity/keycloak](../../infra/identity/keycloak/README.md).

## 4. Backends

Apelora never connects people to Incus. It maps its own decisions onto each backend's controls:

| Backend | How Apelora's access maps onto it |
|---|---|
| Incus | One restricted project per environment. The control plane creates or adopts it with the admin identity, and adds it to the deploy identity's project list. Quotas are mirrored as project limits (ADR 0012, below). Apelora's service certificates are the only clients. |
| MAAS | Entitlements are mapped only for MAAS 3.8 and later, and only view and deploy. |

### Tenancy isolation and quotas

Code and documents: [design](../design/tenancy-isolation.md), [ADR 0012](../adr/0012-tenancy-on-incus-projects.md), migration 0027, `services/control-plane/src/api/tenancy.rs`, `crates/domain/src/tenancy.rs`, `crates/incus-adapter/src/tenancy.rs`, [runbook](../runbooks/tenancy-quotas.md).

**The environment's Incus project.**

- It is created when the environment is created. It can also be prepared on request (`POST /api/v1/identity/environments/{id}/incus-project`, `environment.manage` on its project) or at the environment's first deployment.
- It gets a fixed baseline of `restricted.*` keys and its own default profile.
- It is added to the deploy identity's list under a cluster-wide lock, then read back with the deploy identity.
- An existing project is adopted only when it is restricted. It keeps its own restrictions, and differences are shown as findings.
- Projects in `APELORA_DEPLOY_PROJECTS` are adopted only on request.
- The step is audited as `environment.incus_project.prepare`, with success or failure, after Incus answered. The new state is saved in the same transaction.

**Quotas** (`tenancy_quotas`) limit instances, CPUs, memory and disk on organisations, projects and environments. The API is `GET|PUT /api/v1/identity/quotas/{scope}/{id}`, and `GET /api/v1/identity/tenancy` for the page.

- **Who sets one.** `quota.manage`, an infrastructure permission at platform scope, held by Fabric Administrator and Platform Super Admin. Legacy `fabric-admin` tokens hold it through `manage-infrastructure`. Below the organisation, tenants can divide their own: `organization.update` on the organisation sets its projects and environments, and `project.update` on the project sets its environments. A tenant may never exceed a quota above them (`400 quota_above_parent`). Only `quota.manage` sets an organisation's quota.
- **Who sees one.** `organization.view` for an organisation, `project.view` for a project or environment. An organisation's use is shown only to those who see the whole organisation.
- **Audit.** `quota.set` is written in the change's transaction, with before and after values. Mirroring to Incus runs after the commit and is audited as `environment.incus_limits.apply`, with success or failure.
- **Enforcement.** A plan (`POST /applications/{name}/plan`) carries `quota`: the use, what the deployment adds, and the limit, per scope and dimension. A deployment or `POST /instances` over a quota is refused with `409 quota_exceeded` before anything is saved or queued. When a scope with a quota cannot be read from Incus, the answer is `503 quota_unverifiable`: Apelora fails closed.
- **Incus enforces it too.** Each environment's Incus project gets the tightest of its own, its project's and its organisation's quota as `limits.*`. Incus then refuses what Apelora would.

## 5. User interfaces

- **Fabric Console → Identity & Access.** Pages: Users; Groups; Organizations, with their projects and environments; Tenancy & quotas, showing each environment's Incus project, restrictions and limit use, and quotas with their use, with *Set quota…* and *Prepare Incus project*; Project memberships; Roles & permissions; Service identities; Policies & approvals; Audit history.
  - The assignment dialog asks the server for a preview. It shows the effective permissions and where each comes from before anything is saved.
  - Emergency access has its own warning dialog.
  - Service tokens appear once, in a copy-once dialog, and leave the page when it closes.
  - A page appears only if `whoami.capabilities` holds a matching permission.
- **Studio → Applications.** Every action is enabled from the `actions` the API returns for that caller and application. A disabled action shows the reason.

## 6. Known gaps

1. `ApplicationInfo` has no `id`, so an application-scoped assignment needs a pasted UUID.
2. `preview_assignment` does not run the principal checks that create runs, such as a disabled user or an unknown service identity. The error appears only at save time.
3. Assignments and memberships carry ids. Names are resolved from lists the caller may not be allowed to read, so some show as ids. Audit rows written since migration 0022 also carry the actor's name (`actorName`). Older rows have only the id.
4. No endpoint previews a custom role's assignable levels before the role is created.
5. Remote desktop (RDP) is off unless `APELORA_RDP_GATEWAY=enabled` ([section 7](#7-interactive-access-to-modules-terminal-powershell), [design](../design/remote-desktop.md)). Without the setting, the API reports it unavailable with that reason. PowerShell into Windows modules uses the same exec channel. Neither has ever run against a Windows guest.
6. Linux sessions depend on the programs installed in each replica. An available client can still require a separate database login.
7. Real Keycloak and MAAS 3.8 behaviour must be checked before they are called production-ready. A deployment of real instances into an Apelora-created Incus project has not run on the lab yet.
8. The Console's token dialog cannot send an approval. A person therefore creates a `fabric-admin` token through the API (with `Apelora-Approval`) or with the command line on the server. The dialog still offers every role and shows the server's refusal, because which roles a token may have is not in any response the Console reads.
9. Legacy `apl_` tokens remain exempt from approvals and multi-factor rules for everything except creating `fabric-admin` tokens. Turning them off is the only way to apply those rules to everyone.

## 7. Interactive access to modules (terminal, PowerShell)

A person can open a terminal, an installed application client, a PowerShell session or a remote desktop into a running module. The control plane brokers every session: the browser never talks to Incus. The full contract is the `secure-remote-access` skill. How to use it: [terminal sessions](../guides/terminal-sessions.md).

```mermaid
sequenceDiagram
  autonumber
  actor P as Person
  participant UI as Console or Studio
  participant API as Control plane
  participant I as Incus
  P->>UI: Terminal on an instance
  UI->>API: POST .../instances/{instance}/remote-sessions
  API->>API: permission, exact instance, approval in production, limits
  API-->>UI: single-use ticket, 60 s
  UI->>API: websocket /api/v1/remote-sessions/connect, ticket in the subprotocol
  API->>API: check ticket, person, instance and Origin
  API->>I: exec session through the adapter
  I-->>API: shell streams
  API-->>UI: terminal stream
  loop every 30 s
    API->>API: re-check account, groups, assignments, sign-in
  end
```

| Rule | How it is enforced |
|---|---|
| Brokered | The browser talks only to the Apelora API. The API opens an Incus exec session through the adapter (`Provider::open_shell`). No Incus address, certificate or secret reaches the browser. |
| Who | Permissions `instance.console` (terminal, application clients, PowerShell), `instance.root` (terminal and file copy as root) and `instance.desktop` (RDP), tenant class, floor application. The predefined **Instance Access** role holds the first and the last, **Instance Administrator** all three. So do project administrators and organisation owners, and a custom role can. Application operators do **not** hold them, so a CI identity can still be an operator. |
| Never | Service identities and legacy tokens are refused (`withheld_from_services`, no legacy mapping). |
| Which instance | The route gate lets a holder in. The handler then checks the exact application, and that the instance is Apelora's, belongs to that application, is running and can be observed. Anything the caller cannot see answers 404. |
| Production | Needs another person's approval (`Apelora-Approval`, single use) for the session's permission on `instance:<application>/<instance>`. Requests and approvals are judged on the application, not the platform: an approver needs `approval.grant` on that application. An environment of unknown kind is treated like production. |
| Ticket | `POST /api/v1/applications/{name}/instances/{instance}/remote-sessions` returns a 256-bit single-use ticket. It lasts 60 s. Its SHA-256 is kept in the database (`remote_sessions`), bound to the person, the instance and the browser origin. The websocket (`GET /api/v1/remote-sessions/connect`, outside the bearer layer) takes the ticket from `Sec-WebSocket-Protocol: apelora.session.v1, ticket.<value>`, never from a URL. It checks `Origin`: the own host or `APELORA_ALLOWED_ORIGINS`, origins by name and no wildcard. The Studio and the Console are separate origins, so a ticket issued to one fails from the other. |
| Linux programs | After checking permission and state, the control plane reads file metadata through Incus. It checks execute bits for the session user and follows bounded links in known locations. It repeats the check before spending an approval. The ticket carries a server-selected program. The browser chooses a kind (`terminal`, `root-terminal`, `valkey-cli`, `psql` or `mysql`) and cannot supply a command line. |
| Runs as | Linux shells and clients run as uid and gid 1000 (`APELORA_CONSOLE_UID`, `APELORA_CONSOLE_GID`), never root unless set to 0 on purpose. A `root-terminal` runs as uid and gid 0 in `/`, with `HOME=/root` ([ADR 0040](../adr/0040-root-in-a-module-is-a-permission-of-its-own.md)). For the others, `HOME` and the working directory are `/tmp`. This is not automatically unprivileged: uid 1000 is the first ordinary user in many images and may have passwordless `sudo`. Give modules a user the sessions should become, and set the uid to it. PowerShell sends no user at all, because numeric ids mean nothing there, so it runs as whatever the guest agent runs as. It is therefore **off by default** (`APELORA_CONSOLE_POWERSHELL=enabled` turns it on) until it has run against a Windows guest. |
| Limits | Idle 15 min and absolute 60 min (`APELORA_CONSOLE_IDLE_SECS`, `APELORA_CONSOLE_MAX_SECS`). 3 sessions or tickets per person: a session counts from the moment its ticket is spent, not when the shell opens. 10 tickets a minute (`429 rate_limited` with `Retry-After`; more sessions than allowed is `409 too_many_sessions`). 16 KiB messages. 256 KiB/s of input, counting every frame. A limit that refuses a request never spends the approval it came with. Every send to the browser or to Incus is bounded to 5 s. A peer that stops reading ends the session as `stalled`, so the idle, maximum, revocation and terminate controls keep working, and the slot is released however the task ends. |
| While running | Before the shell opens, and every 30 s after, the session re-reads the person's account, their group memberships recorded in Apelora and their assignments. For a session opened with an Apelora sign-in (`apu_`), it also checks that the sign-in is still live and still counts as multi-factor if it did. It checks that the way the person signed in is still accepted: local accounts are on, the identity provider is trusted, the directory is on. A revoked role, a removed membership, a disabled account, a sign-out, an ended sign-in, a password reset or a way of signing in that was turned off ends it (`access-revoked`). Groups that mirror an identity-provider group keep their value from sign-in, because the provider cannot be asked again without a token. That is another reason for a short maximum time. `DELETE /api/v1/remote-sessions/{id}` ends a session; the person, or whoever may operate the application, can call it. |
| Audit | `session.request`, `session.open`, `session.close` (with reason, seconds and byte counts; only the reason `process-gone` when the process that served it crashed), `session.denied`, `session.terminate`, plus `access.denied` from the gate. Typed or displayed content and the ticket are never stored. |
| Files | `GET` and `PUT /api/v1/applications/{name}/instances/{instance}/file` copy one file out or in ([ADR 0039](../adr/0039-packages-and-files-inside-modules.md)). Every rule in this table for a terminal holds: permission, people only, exact instance, approval, user, requests a minute, re-check every 30 s, maximum time. With `asRoot=true` the permission and the approval are those of root. A fixed script runs as the session's user and gets the path as an argument, never Incus's file interface, which acts as root. At most `APELORA_CONSOLE_FILE_MAX_MIB` (64; `0` turns it off). Audit: `file.request`, `file.copy` (path, direction, bytes, SHA-256, why it broke off), `file.denied`. |
| Off switch | `APELORA_CONSOLE_ACCESS=disabled`. |
| Who can list and end sessions | `GET /api/v1/remote-sessions` gives each session's start, last input (`lastActivityAt`, noted at most once a second), idle deadline (`idleEndsAt`), absolute limit (`endsBy`) and whether it is the caller's (`mine`). The Console's Sessions page shows them. A person sees and ends their own. Whoever may operate the application (`application.operate`), including an automation identity, sees and ends everyone's on it. That is deliberate, so a runbook or an alert can cut a session. An automation identity can never open one. |
| Approvals for sessions | At most 20 requests wait per person. A target the caller cannot see answers like one that does not exist. |
| Remote desktop | Off unless `APELORA_RDP_GATEWAY=enabled`. The same tickets, approvals (`instance.desktop`), limits, re-checks and audit apply (`session.open` with `kind: rdp`). The person's own RDP client connects to `apelora-desktop-tunnel` on their computer. The tunnel carries the stream over the session's websocket to a fixed relay inside the Windows guest, which connects to `127.0.0.1:3389`. Port 3389 is never published. Apelora relays the encrypted connection without decrypting it, so the person must check the Windows certificate. Details and caveats: [remote desktop](../design/remote-desktop.md). |
| Limits of this design | A session ends with the control plane process that serves it. Its record is shared: any process takes the ticket, lists the session and ends it ([ADR 0036](../adr/0036-open-sessions-are-recorded-in-the-database.md)). Idle time counts typing, not output. The right-click entries appear on an application's Designer canvas whenever the control plane reports running instances of a module with that id. They name the instance, and the control plane checks the instance, not the canvas. Invalid or expired tickets are not audited, because they would let an anonymous caller grow the audit table. |

## 8. Audit trail

The audit trail records who did what, to what, and with which outcome. It is the record an administrator or auditor reads after the fact ([ADR 0011](../adr/0011-one-design-every-size.md), [one design at every size](EVERY-SIZE.md) §2.5 and "Auditing", gap S4 in the [Console plan](../development/CONSOLE-PLAN.md)).

**One transaction.** A change and its audit row commit or roll back together.

1. A handler begins a transaction (`authz::begin`).
2. It makes the change through the persistence functions on that transaction.
3. It writes the row with `audit_as` or `audit_scoped(&mut tx, …)`.
4. It commits (`authz::commit`).

If the row cannot be written, the change is rolled back and the caller gets `500 store_error`. `audit_as` and `audit_scoped` take a connection, the transaction's, not the pool. Writing a row on the side therefore takes a deliberate `audit_alone`. Events that change nothing in Apelora's database are written on their own with `audit_alone`: refusals, failed attempts, exports, and changes carried out in Incus or in the control plane's memory (listed below).

**Append-only, completely.** Row triggers refuse `UPDATE` and `DELETE`. A statement trigger (migration 0022) refuses `TRUNCATE`.

**What a row holds.**

- who: a stable id such as `user:<uuid>`, the kind of actor, and since migration 0022 the name they had (`actor_name`);
- what: the action;
- on what: the target;
- the outcome: `success`, `denied` or `failed`;
- the organisation, project and application concerned;
- the request id;
- a detail object without secrets.

**Outbox.** Every audit row also writes one message to the `outbox` table, in the same statement. Its topic is `audit.recorded`, and it holds the row as the API shows it. The worker relays messages at least once (see [monitoring](MONITORING.md) and `services/deployment-worker/src/outbox.rs`). Today audit messages go to the log sink, one log line per message (`APELORA_OUTBOX_SINK=log`). Alert notifications to webhooks travel through the same outbox under the topic `alert`. Copies for another plane will plug in as a sink later.

**Sign-ins.**

- Password and directory sign-ins write `auth.password.succeeded` or `auth.directory.succeeded` in the same transaction as the session they issue. Failures are written on their own.
- A sign-in with an identity provider's token has no such moment. Instead, the first request a person makes in each hour writes `auth.oidc.signed_in`, with the method, the issuer, whether it was multi-factor and the request id, never the token. A conditional update of `users.sign_in_audited_at` takes the person's row lock, so concurrent first requests write one row. Refused tokens are logged, never audited. If this row cannot be written, the request still goes ahead and the failure is logged at error. Every change still needs its own row.

**Reading.** `GET /api/v1/audit` and `GET /api/v1/identity/audit` take the same filters and return the newest first. An index serves each filter.

| Filter | Meaning |
|---|---|
| `actor` | the stable id, or the name the actor had (ignoring case) |
| `target` | exact match |
| `action` | a prefix, taken literally: `%` and `_` are not patterns |
| `outcome` | `success`, `denied` or `failed` |
| `from`, `to` | RFC 3339 times, `from` before `to` |
| `after` | the `next` of the previous page. The last page has no `next`. |
| `limit` | 1 to 500, default 100 |

Both need `audit.read`. Below platform level, a reader sees only the events of their organisations, projects and applications.

**Export.** `GET /api/v1/audit/export?format=csv|jsonl` takes the same filters, except `limit`. It needs `audit.read`. It streams the events newest first, 500 rows per database read, so a large export never sits in memory.

- CSV has a header row. A cell that starts with a tab or a carriage return, or whose first character after white space is `=`, `+`, `-` or `@`, is prefixed with `'`, so spreadsheet programs do not run it.
- JSON lines hold one event per line, as the list returns it.
- The export is itself audited as `audit.exported`, with its format and filters, before the first byte is sent. An export that cannot be audited does not start.

**Every route is checked.** `services/control-plane/src/api/audit_coverage_tests.rs` drives every state-changing route of the OpenAPI document through the real router. For each route it checks that the audit row is written. Where the change is to Apelora's own state, it then makes the audit table unwritable, sends the request again, and checks that the request fails and every other table is unchanged. A route that is neither exercised there nor listed with a reason in its `EXEMPT` list fails the test. Exempt today: dry runs and checks that change nothing (`…/plan`, `…/assignments/preview`, `…/sign-in/check`, `…/directories/check`), and terminal sessions, which `sessions_tests` exercises with their audit rows.

**Exceptions to the one-transaction rule:**

- *Changes made in Incus* are written with `audit_alone` right after Incus accepted them. If the row cannot be written, the request fails, but the Incus change stands. This covers join tokens (create, revoke), evacuating, restoring and removing members, and volume snapshots (take, restore, delete).
- *Incus first, then the record and its row in one transaction.* The Incus step is not undone. This covers growing and deleting an application's volume; approving, withdrawing, admitting and removing a machine; and preparing an environment's Incus project and mirroring quotas as its limits. A refused mirror is written on its own.
- *Ticket first, then its row.* Asking for a terminal session stores the ticket before the approval is spent. The ticket is discarded, and never handed out, when its audit row cannot be written.
- *Approvals* presented with `Apelora-Approval` are spent before the change, outside its transaction. A change that then fails leaves the approval spent. That errs on the safe side.
- *Reads that are audited.* An audit export (`audit.exported`) and a support bundle download (`support.bundle.downloaded`) are written on their own before the first byte is sent. One that cannot be audited is not sent.
- *After the commit.* Reloading sign-in settings (providers, local accounts, API tokens), and the reachability probes of providers and directories. Reachability is shown in the response and no longer recorded in the audit row.
- *Worker.* A backup's record and its row share a transaction, as the supervisor's actions already did. `instance.moved` after a move is written on its own.

## Status

The model, sign-in methods, tokens, approvals, tenancy and the audit trail are built. What has not been proven yet:

- **Live identity providers and MAAS.** Sign-in with PKCE was tested in a real browser only against the local development provider: sign-in, `whoami` as the new user, and refusal of a 24-hour token with its reason. Enterprise providers in production, real Keycloak, and the MAAS 3.8 entitlement mapping are not verified.
- **Directories that use principal names** (`objectGUID`, `userPrincipalName`) are written from documentation and not verified.
- **Interactive sessions** have run on the test cluster with a local account for a Debian shell and the Valkey CLI. SQL clients, Windows guests and external sign-in remain unverified on the cluster.
- **Tenancy on Incus.** Creating an environment's restricted project with its baseline, the grant, the read-back by the deploy identity, and limits that Incus enforces for instances and CPUs were tested on the four-member lab. The restricted certificate was refused project creation there. A deployment of real instances into such a project has not run there yet.
- **The Argon2id cost** was not timed on production hardware.

How each part was checked:

- The request-path rules: API integration tests, 22 for identity and 13 for application management.
- Provider configuration, lockout guards, discovery and token verification: API tests against a local HTTP provider.
- Local accounts: an API test against PostgreSQL for every rule (`sessions_auth_tests.rs`), and a real-browser run against a real control plane and the development PostgreSQL (setup link, wrong then right password, the user menu, sign-out revoking the session on the server).
- Directories: escaping, validation and attribute and group mapping in unit tests; TLS failures (untrusted CA, host-name mismatch, unreachable) and the time limit against local TLS servers in the API tests. Sign-in, a wrong password, injection attempts, StartTLS, refused plain LDAP, an untrusted CA and a host-name mismatch were run against the development directory (OpenLDAP in `infra/dev`, profile `directory`). The Console's Directories section was run in a real browser against the same directory (add, test sign-in, save, status).
- Interactive sessions have API and browser tests for permissions, approvals, tickets, the terminal and client selection. The lab test opens sessions from the Studio through the control plane and Incus.
- The audit trail: tested against a real PostgreSQL with the mock provider.

The full record, with dates and evidence levels, is in [current state](current-state.md).

## Related

- [Access and roles](ACCESS-AND-ROLES.md): the reasons behind this model.
- [ADR 0005](../adr/0005-access-model.md) (access model), [ADR 0007](../adr/0007-sign-in-methods.md) (sign-in methods), [ADR 0012](../adr/0012-tenancy-on-incus-projects.md) (tenancy on Incus projects), [ADR 0016](../adr/0016-group-mappings-name-their-source.md) (group mappings).
- Guides: [signing in](../guides/signing-in.md), [terminal sessions](../guides/terminal-sessions.md).
- Working checklist for contributors: the `identity-authorization` skill.
