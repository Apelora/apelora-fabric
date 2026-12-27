# Access, roles and tokens

For administrators: give people and scripts the access they need and no more, set up approvals and multi-factor rules, and take access away. You need a signed-in account with access-management roles.

Sign-in itself (the first token, identity providers, local accounts, directories) is in [signing in](signing-in.md). The full model, with every rule the server enforces, is in [identity and authorization](../architecture/IDENTITY-AND-AUTHORIZATION.md).

## How access works

- **Who.** A *principal* is anyone who can make a request: a person, a group of people, or an automation identity (a script or pipeline).
- **What.** A *role* is a named set of permissions. Apelora has predefined roles, and you can define custom ones. The table of predefined roles is in [signing in, section 3](signing-in.md#3-roles).
- **Where.** A *scope* is where a role applies: the whole platform, an organisation, a project, or one application. A role given at a scope also applies to everything inside it.
- **Assignment.** Giving a principal a role at a scope is an *assignment*. It can carry conditions and an end date.
- **Deny by default.** Anything not allowed by an assignment is refused. The screens hide what you may not do, and the server checks every request again.

Applications belong to projects. Projects belong to organisations. Each project has environments, such as production and development, and each environment deploys into its own Incus project.

Some permissions can only be given across the whole platform. Those are the infrastructure permissions (servers, networks, storage, hardware) and the security permissions (people, sign-in, policies). A project role can therefore never reach the cluster or the platform's security settings.

## Set up organisations, projects and environments

Do this once for each team. You need permission to create organisations and projects.

1. Open **Identity & Access → Organizations** and choose **Create organization**. Give it a **Name**. The organisation appears in the list.
2. Choose **Create project…** on the organisation, and name the project. The project appears under the organisation.
3. Choose **Create environment…** on the project. Pick its **Kind**: *Production*, *Staging*, *Development* or *Other*. Access policies refer to the kind, for example "production needs multi-factor sign-in".
4. Read the message. *Environment … created, with the restricted Incus project …* means it is ready to deploy into. *Its Incus project … is not prepared yet* means Apelora could not create the Incus project. **Identity & Access → Tenancy & quotas** shows why and can prepare it.

A platform administrator can map an environment to an Incus project that already exists (**Existing Incus project**). Apelora uses an existing project only if it is restricted.

## Give a person a role

1. Open **Identity & Access → Users**. Everyone who has signed in at least once is listed. A person who signs in through a provider or directory for the first time has no role.
2. Choose **Assign role…** on the person's row. The **Assign a role** dialog opens with the person filled in.
3. Under **Where**, choose the scope: the whole platform, one organisation, one project or one application.
4. Choose the **Role**. Predefined and custom roles are listed separately.
5. Optionally, add **Conditions**: *Only when the person signed in with multi-factor authentication*, or *Only in environments of kind* production, staging and so on. Add **Expires** for temporary access, and a **Reason**.
6. Read the preview. It lists the permissions this adds, and the permissions the role holds that do nothing at this scope.
7. Choose **Save assignment**. The person has the role from their next request.

You can also start from **Identity & Access → Project memberships**, which lists who holds which role in a scope, including roles inherited from above. Choose **Assign a role…** there.

You can only give what you hold yourself, at a scope as wide as yours or narrower. The preview says so before you save: *You cannot save this assignment*.

## Give a group a role

A group gets a role once, and everyone in it holds the role.

1. Open **Identity & Access → Groups** and choose **Create group**. Give it a **Name**. Under **Belongs to**, choose an organisation, or *Platform (no organization)*. An organisation's group can only be given roles inside that organisation.
2. Choose where its members come from (**Members come from**):
   - *This group (people added here)*: you add people by hand.
   - An identity provider or a directory: also enter the **Group name in the provider's tokens**, or for a directory the **Group's full DN**. Members then come from that source and cannot be changed here. Only people who sign in through that source count. Only platform administrators can link a group to a source.
3. Choose **Assign role…** on the group, and assign as for a person.

Adding someone to a group gives them the group's roles. So you may add a person only if you could give them each of those roles yourself. The same applies when removing someone.

## Define a custom role

1. Open **Identity & Access → Roles & permissions** and choose **Create custom role**.
2. Give it a **Name** and tick the **Permissions to include**. You can only tick permissions you hold yourself.
3. Read *This role could be assigned at:*. Infrastructure and security permissions limit the role to the whole platform.
4. Choose **Create role**. The role appears under **Custom roles** and can be assigned like any other.

A role that any assignment still uses cannot be deleted. Revoke or change those assignments first.

The **Permission catalogue** on the same page lists every permission, what it allows, the narrowest scope it can be given at, and whether it needs approval.

## Give a script access

Choose the kind of token by who the script acts for.

| The script… | Use | Where |
|---|---|---|
| runs on its own, for example a deployment pipeline | An automation identity's token | **Identity & Access → Service identities** |
| runs for one person, with that person's access | A personal token | The user menu → **Your tokens** |
| needs one of the four platform-wide roles, before people sign in | A legacy API token | **Administration → API tokens**, or the command line ([signing in](signing-in.md#2-the-first-api-token)) |

Every token is shown once, when it is made. Copy it into your secret store at once. Apelora keeps only a hash of it.

### An automation identity

1. Open **Identity & Access → Service identities** and choose **Create identity**.
2. Enter a **Name**. Keep **Kind** at *Automation*.
3. Set **Token expires after (days, 1–365)**. It is 90 unless you change it.
4. Choose **Create identity**. The token is shown once. Copy it.
5. Give the identity roles, as for a person: **Assign a role…** on **Project memberships**, choosing *An automation identity*. Give it the narrowest roles at the narrowest scope. For a pipeline that deploys one project, that is usually Application Designer and Application Operator on that project.

An automation identity can never hold people-management or security permissions, and it can never open a terminal. **Disable…** stops it at once. **Enable…** lets it work again.

The other kinds (*Workload*, *Network*, *Storage*, *Provisioning*) record the credentials Apelora itself uses to call other systems. They hold only the *name* of a credential in your secret store, never the secret.

A worked example with the API is in [automating with the API](api.md#a-least-privilege-identity-for-ci).

### A personal token

1. Open the user menu (your name) and choose **Your tokens**.
2. Choose **Create token**. Say what will use it, so you recognise it later, and choose how long it lasts: 7, 30, 90 or 365 days.
3. Copy the token. It is shown once.

A personal token acts as you, with your access at the moment it is used. It cannot open terminals, create tokens, re-enable a service identity, or approve or reject requests. It stops working when your account is disabled.

To replace a token without breaking a running script, choose **Replace…**. The new token keeps the name and lifetime. Choose how long the old one keeps working: stop it now, or keep it for 10 minutes, 1 hour or 1 day.

You must be signed in to create or replace a personal token. A personal token cannot make another.

### A legacy API token

Use these to begin with, and for tools that need a platform-wide role. **Administration → API tokens → Create token** asks for a **Name**, a **Role** and **Expires after (days)** (1 to 365).

- Legacy tokens are being retired. For new automation, use a service identity (above): it takes any role at any scope. While an access policy asks for multi-factor sign-in, it cannot do what the policy covers ([access policies](#access-policies-multi-factor-sign-in-and-extra-approvals)).
- Through the API or the command line, name the role by its built-in role key: `fabric-administrator`, `application-operator`, `application-designer` or `auditor`. The token then holds exactly that built-in role, across the whole platform, and nothing more. Its record shows the key. For example, a `fabric-administrator` token runs the cluster but cannot manage tokens or people, and an `application-operator` token deploys and operates applications but cannot edit designs or read the cluster's servers.
- The older names `fabric-admin`, `operator` and `studio-designer` still make a token with the older role, which reaches further. Its record shows the older name and is marked as legacy. Use `fabric-admin` only for a first administrator who must also create tokens and manage people.
- Tokens made before 11 December 2026 keep the role they had. An `auditor` token made before then is a legacy auditor, which can also read capacity. An `auditor` token made now holds the built-in Auditor role.
- In the Console, **Create token** offers the four built-in roles, each with a line on what it may do: **Auditor**, **Application Designer**, **Application Operator** and **Fabric Administrator**. It does not offer the older roles: make a first administrator on the server's command line ([signing in, section 2](signing-in.md#2-the-first-api-token)).
- The token list shows each token's role by name. A token that holds an older role is marked **Legacy**.
- To make a **Fabric Administrator** token in the Console, ask for the approval first. Under **Identity & Access → Policies & approvals → Approvals**, request `token.create_admin` on `token:fabric-admin`. Once another person approves it, choose **Fabric Administrator**, enter the approval's id in **Approval id** and choose **Create token**. Without an approval, the dialog shows the control plane's answer and creates nothing.
- A token never carries more than its creator holds.
- A `fabric-administrator` or `fabric-admin` token needs another person's approval first. A token cannot present one, so only a signed-in person (with an approval) or the server's command line can make it.
- Legacy tokens are not subject to approvals or multi-factor rules. Once people sign in through a provider, turn them off: **Identity & Access → Sign-in methods → API tokens** ([signing in, section 8](signing-in.md#8-turning-api-tokens-off)).

## Approvals: a second person for risky actions

Some actions run only after a different person approves them. These always need approval:

- deleting or powering a physical machine, or erasing its disks when MAAS releases it;
- evacuating a server when it is not safe;
- confirming that a failed server is powered off;
- changing sensitive cluster settings;
- creating a `fabric-administrator` or `fabric-admin` token;
- opening a terminal or remote desktop in a production environment.

An access policy can add more actions (see below).

### Ask for an approval

1. Open **Identity & Access → Policies & approvals → Approvals** and choose **Request approval**. Many dialogs, such as **Terminal…**, start the request for you.
2. Choose the **Action** and enter the **Target**, for example `evacuate:node-3`. Give a **Reason**.
3. Choose **Request approval**. The request is listed as *Pending*. You must be allowed to do the action yourself.

### Approve or reject

1. Open **Identity & Access → Policies & approvals → Approvals**. Pending requests from other people are listed for those who may approve.
2. Read who asked, for what and why. Choose **Approve** or **Reject**.

Only a signed-in person can approve. Nobody can approve their own request.

### Use the approval

After approval, the requester has 30 minutes to use it, once, for exactly that action and target. The dialogs that started the request pick it up by themselves. From a script, send the header the Approvals page shows: `Apelora-Approval: <approval id>`.

A request that nobody decides ends after 24 hours. **Cancel request** withdraws your own.

## Access policies: multi-factor sign-in and extra approvals

1. Open **Identity & Access → Policies & approvals** and choose **Create policy**.
2. Choose the **Kind**:
   - *Multi-factor sign-in*: tick the environment kinds, and optionally **Changes to infrastructure and security (cluster, networks, storage, hardware, sign-in, people, tokens)**, under **Require multi-factor sign-in for**.
   - *Approval*: tick the **Actions that need approval**. Only actions that Apelora asks an approval for wherever they are carried out are listed: evacuating a server (`cluster.evacuate`, also the evacuate step of a rolling upgrade), opening a terminal, a terminal as root or a remote desktop (`instance.console`, `instance.root`, `instance.desktop`, which need an approval in production anyway), and sending a volume backup out of the cluster or bringing an export back (`volume.export`, `volume.import`; see the [volumes runbook](../runbooks/volumes.md#make-exports-and-imports-need-a-second-persons-approval)). The API refuses a policy on any other action with `400 approval_not_enforceable`, since the approval would never be asked for.
3. Give it a **Name** and keep **Enabled** ticked. Saving with the same name updates the policy.

**A new installation has one from the start.** An installation made with `v0.1.0-alpha.25` or later starts with the policy `administrators-need-a-second-factor`. It asks for multi-factor sign-in for changes to infrastructure and security. Change it, turn it off or delete it like any other policy. An installation that was upgraded does not get it: create it yourself with the steps above.

A person who signed in without multi-factor authentication is then refused those actions. The refusal says multi-factor sign-in is required.

- **Changes to infrastructure and security** are: the cluster and its servers (joining, evacuating, removing, fencing, sensitive settings, quotas), networks, storage pools and physical machines, and everything under **Identity & Access** that changes access (sign-in methods, policies, tokens, service identities, people, roles, emergency access). Reading the cluster, metrics and alerts is not covered, so a metrics collector keeps working.
- **Service identities are covered too.** A program cannot give a second factor, so under a policy a service identity is refused what the policy covers. Otherwise a person without a second factor could act through a machine credential. Automation that must change infrastructure, or deploy to a covered environment, needs the policy to leave that out.
- **Two sign-ins can count as multi-factor:** one through an identity provider that reports a second factor, and one with a local account that uses [two-step sign-in](signing-in.md#two-step-sign-in) (from `v0.1.0-alpha.25`). The local account counts until a Platform Super Admin has signed in through a provider with a second factor. People turn two-step sign-in on themselves, so somebody with a stolen password could otherwise get around the provider. Personal tokens and directory sign-ins never count.
- **Somebody must be able to give a second factor.** An enabled multi-factor policy is refused with `409 mfa_unavailable` until somebody has signed in with one: through a provider that answers, or with a local account that uses two-step sign-in. A provider's settings alone do not count. While such a policy is on, you cannot take the last of these ways away, nor give that provider another issuer or take out one of its values that count as multi-factor. To do that, turn the policy off, change the provider, sign in with a second factor, and turn the policy on again. A provider that nobody has used a second factor with can be changed and removed.

## Emergency access

For an incident, a person can get a platform role for a short time.

1. Open **Identity & Access → Users** and choose **Emergency access…**.
2. Find the person, choose the **Platform role**, and set **Lasts (minutes, 5–240)**.
3. Write the **Reason** (at least 10 characters), and tick *I understand this is recorded in the audit history and ends automatically*.
4. Choose **Grant emergency access**. The grant appears as *Emergency* in the assignments and ends by itself.

Nobody can grant emergency access to themselves. Every request made under it is audited.

## Review who has access

Many organisations check at fixed times, for example every quarter, that people still need the roles they hold. The access review is one file with every role that is held now. It is there from `v0.1.0-alpha.25`. You need to read the audit trail and to see people, both at platform level: Platform Super Admin and a platform-level Auditor can.

1. Open **Identity & Access → Project memberships** and choose **Download access review**. You get `apelora-access-review-<date>.csv`, which opens in a spreadsheet.
2. Go through the rows. Each row is one way that somebody or something holds a role:

   | Column | What it tells you |
   |---|---|
   | `holderType`, `holder`, `email` | A person (`user`), a service identity (`service`), an API token (`token`), or a group of your identity provider or directory (`group`). Apelora does not know who is in such a group: check its members there |
   | `source` | How the person signs in: `local`, or the name or address of the directory or identity provider |
   | `enabled` | `no`: the person or identity is disabled, or the identity has expired. A disabled one gets the role back once enabled, so revoke it if they have left. `yes` does not say that their way to sign in is on: with local accounts or API tokens turned off, those rows stay in the list |
   | `role`, `roleType` | The role. `builtin` roles are described in [signing in, section 3](signing-in.md#3-roles). `legacy` is an older role of an API token, which can do more than the built-in role of a similar name: replace the token |
   | `customPermissions` | For a `custom` role, everything it allows. Read this and not the name, since people here chose the name |
   | `scopeType`, `scope`, `conditions` | Where the role counts, and when |
   | `viaGroup` | The Apelora group they have the role through, after its organisation. Empty: the role is their own. The same role can have a row for each group |
   | `since`, `grantedBy`, `reason` | Since when, and who gave it. Through a group, since they joined it or the group got the role, whichever is later |
   | `expiresAt`, `emergency` | When it ends by itself, and whether it is emergency access |
   | `lastSeenAt` | When they last used Apelora in any way, a personal token included. It does not say when they last used this role. Somebody unseen for months may not need it |
   | `secondFactor` | For people: whether they use two-step sign-in, or have signed in through the provider with a second factor |
   | `holderId`, `scopeId`, `viaGroupId`, `assignmentId`, `grantedByRef` | Ids, for when two people, projects or groups have the same name |

3. Take away what is no longer needed, as in [the next section](#take-access-away).
4. Download the file again and keep both with your review records. The access history shows who downloaded a review and when.

The file names your people and what they may do, so store it like other personal data. An Auditor also sees in it the names of API tokens and service identities, which the Console's own pages show only to those who manage them. Personal tokens are not in the file, since a token can do no more than its person. Somebody who manages people finds them under **User sign-ins & tokens**. For a script, `GET /api/v1/identity/access-review` gives the same entries as JSON.

## Take access away

| To… | Do this | Takes effect |
|---|---|---|
| Remove one role | **Project memberships → Revoke…** | On their next request |
| Remove a person from a group | **Groups → Members → Remove…** | On their next request |
| Stop a person entirely | **Users → Disable…** | At once. Their tokens stop and they are signed out |
| Stop a script | **Service identities → Disable…**, or **Revoke** the token | At once |
| End one person's token | **Identity & Access → User sign-ins & tokens → Revoke** | At once |
| Stop a local account's password | **Users → Reset password…** | At once. You get a new setup link, valid for 24 hours |

Revoking a role needs the power to give it. The last enabled platform super admin cannot be disabled, revoked or removed from their group.

After a suspected leak, follow [revoke someone's access](../runbooks/access-revocation.md). It also shows how to check what they did since.

## Quotas

Quotas limit how much an organisation, project or environment may use: instances, CPUs, memory and disk.

1. Open **Identity & Access → Tenancy & quotas**.
2. Choose **Set quota…** on the organisation, project or environment, and enter the limits. Leave a limit empty for no limit.
3. Choose **Save quota**. The message says which environments' Incus projects received the limit.

A deployment that would go over a quota is refused when it is planned, before anything changes. Apelora also sets the tightest limit on each environment's Incus project, so Incus enforces it too.

## Details

| What | Value |
|---|---|
| Token lifetime | 1 to 365 days. Automation and API tokens default to 90 |
| Personal token rotation overlap | Now, 10 minutes, 1 hour or 1 day |
| A pending approval request | Ends after 24 hours |
| An approved request | Valid 30 minutes, used once. A file copy that is refused before it starts does not use it up |
| Waiting requests per person | At most 20 |
| Emergency access | 5 to 240 minutes |
| Turning legacy tokens off | **Identity & Access → Sign-in methods**, or `APELORA_LEGACY_TOKENS=disabled` |

The API for all of this is under `/api/v1/identity/…` and `/api/v1/approvals`. Each operation is in the API reference.

## If it goes wrong

| What you see | Why | What to do |
|---|---|---|
| *You cannot save this assignment* in the preview | The role holds something you do not, or the scope is wider than yours | Ask someone who holds it at that scope |
| `403 membership_refused` | Adding or removing the person would give or take roles you could not give | Ask someone who holds the group's roles |
| `403 revocation_refused` | Only someone who could give the role at that scope may revoke it | Ask an administrator of that scope |
| `409 last_super_admin` | The change would leave no enabled platform super admin | Make someone else a super admin first |
| `403 token_exceeds_caller` | The token's role holds more than you do | Choose a smaller role |
| `409 approval_required` | The action needs another person's approval | Request approval, then retry with it |
| `409 approval_invalid` | The approval was used, expired, or is for another action or target | Request a new one |
| `403 approval_needs_a_person` | Approvals were decided with a token | Sign in as a person to approve |
| `409 too_many_open_requests` | You have 20 requests waiting | Cancel some, or wait for them to be decided |
| `409 already_exists` | A group, role, service identity, organisation or project with that name exists | Choose another name, or change the one that exists |
| `403 mfa_required` | A policy, or a condition on your role, needs multi-factor sign-in for this | Sign out, and sign in again with multi-factor: through your identity provider. Where no Platform Super Admin uses a provider with a second factor, use a local account with [two-step sign-in](signing-in.md#two-step-sign-in) |
| `409 mfa_unavailable` when saving a multi-factor policy, changing or removing a provider, resetting a local account, or turning two-step sign-in or local accounts off | Nobody has signed in here with a second factor, or nobody could afterwards | Sign in once with a second factor through another provider, or set up [two-step sign-in](signing-in.md#two-step-sign-in) for another person, first. Or turn the policy off |
| `403 people_only` | Only a person may do this, not a token | Sign in, or use a personal token where allowed |
| `409 quota_exceeded` when planning a deployment | The deployment would exceed a quota | Raise the quota, or make the design smaller |

## Before you rely on it

- These rules have been tested against a real PostgreSQL with a simulated cluster. Giving a local account a role and deploying with it has been tried on a test cluster.
- Sign-in through a live production identity provider has not been tested.
- Incus projects for environments, and quotas mirrored onto them, have been tried on a test cluster.
