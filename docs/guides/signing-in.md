# Signing in to the Fabric Console and the Studio

How people sign in to Apelora, and how an administrator sets it up: the first API token, roles, identity providers, local accounts and directories, and what each message means.

You need a running control plane with its database ([install Apelora](installing-apelora.md)) and a shell on the machine that runs it. The design and security rules behind this page are in [Identity and authorization, section 3](../architecture/IDENTITY-AND-AUTHORIZATION.md#3-sign-in). The providers, names and addresses in the screenshots and examples are samples.

## 1. Which way in

Both screens ask who you are, unless the control plane runs in development mode without a database.

| You have | Sign in with | Good for |
|---|---|---|
| Nothing set up yet | An **API token** made on the server (section 2) | The first administrator; a way back in if everything else fails |
| Your organisation's identity provider (OpenID Connect) | **Continue with …** your provider (section 5) | People, once an administrator has added the provider |
| No identity provider | A **username and password**: an Apelora local account (section 6) | Small installations and labs |
| A directory that speaks LDAP | The **username and password** people already use there (section 7) | Organisations that keep people in a directory |

Automation does not sign in through the screens. It uses a service identity's token or a personal token ([automating with the API](api.md), [access and tokens](access-and-tokens.md)).

What each screen offers:

| The control plane runs… | Fabric Console | Studio |
|---|---|---|
| without a database (development mode) | No sign-in; Overview shows *Authentication: Disabled (development only)* | **Connect** accepts any text as the token; nothing is checked |
| with a database (normal) | The sign-in page: your identity provider, a username and password (local account or directory), or an API token | **Connect to a control plane**: the same choices, with **Access token** in place of API token |

## 2. The first API token

An API token is a long random secret made on the server. It is the way in until people can sign in with a provider, a local account or a directory. It acts for its role, not for a person.

### Create it

Run this as root on the machine that runs the control plane. It reads the database address from the control plane's own environment file, so `DATABASE_URL` and its password never appear on the command line, in the process list or in your shell history:

```sh
sudo sh -c 'set -a; . /etc/apelora/apelora.env; set +a; exec /usr/local/bin/apelora-control-plane token create --name "<your-name>" --role fabric-admin'
```

`/etc/apelora/apelora.env` and `/usr/local/bin/apelora-control-plane` are where [install Apelora](installing-apelora.md) and the example systemd units put them. If you installed elsewhere, use your paths. If a value in that file contains spaces or shell characters such as `&`, put it in single quotes there; the services read quoted values too.

Expected result:

```text
Created token <id> (<your-name>, role fabric-admin (legacy), expires in 90 days). It is shown only once:
<token>
```

- **It is shown once.** Copy it into a password manager straight away. Never put it in a file, a ticket, a chat or a shell variable that is saved. Apelora keeps only a hash of it and cannot show it again.
- **Expiry.** Every token expires. `--expires-in-days <days>` sets 1 to 365 days; without it, 90. A token that never expires cannot be made.
- **List and revoke.** Use the same wrapper with `token list` (each token's id, name, role and state: `active`, `expired` or `revoked`) or `token revoke <id>`. In the Console, **Administration → API tokens** lists them and has **Revoke** on each. Both are audited.

Inside this repository, for development, `.cargo/config.toml` already supplies the development database: `cargo run -p apelora-control-plane -- token create --name me --role fabric-admin`.

### Making more tokens later

- **Administration → API tokens → Create token** (needs the permission to manage tokens) asks for **Name** (*Who or what will use it.*), **Role** and **Expires after (days)**, then shows the token once with **Copy token**.
- Through the API or the Console, a token's role can never carry more than its creator holds, and a `fabric-admin` token needs another person's approval first. An API token cannot present an approval, so a `fabric-admin` token is made either by a signed-in person with an approval or on the server's command line.
- For people, personal tokens are better: they act as the person and end when the person is disabled. For automation, use a service identity. Both are in [access and tokens](access-and-tokens.md).

## 3. Roles

Roles decide what someone may see and do. The screens offer only what your role allows, and the server checks every request.

**The four roles of an API token** (made with `token create` or under Administration → API tokens). They apply to the whole installation:

| Role | May |
|---|---|
| `fabric-admin` | Everything, including Identity & Access and security settings (as a Platform Super Admin) |
| `operator` | Read the inventory, design applications, deploy and operate them |
| `studio-designer` | Read the inventory and design applications; not deploy |
| `auditor` | Read the inventory and the audit log; change nothing |

**The predefined roles for people, groups and service identities.** An administrator gives them at a scope: the whole platform, an organisation, a project or one application (section 5 shows how a new person gets their first role).

| Role | May | Given at |
|---|---|---|
| Platform Super Admin | Everything, including identity, security settings and emergency access. Keep to a few named people | Platform |
| Fabric Administrator | Run the cluster: members, networks, storage and enrolment. Not people, not hardware power | Platform |
| Hardware Operator | Commission, install and power physical machines in assigned hardware pools. No Incus or application access | Platform, hardware pool |
| Organization Owner | Run one organisation: its projects, people and applications, within the limits the platform gives it. No infrastructure | Organisation |
| Project Administrator | Run one project: its members, environments and applications | Project |
| Application Designer | Create and edit application designs and preview plans. Not deploy | Project, application |
| Application Operator | Deploy approved designs; start, stop and recover applications | Project, application |
| Instance Access | Open a terminal, PowerShell or remote desktop session on running modules, and read the scope. Production sessions need another person's approval | Project, application |
| Instance Administrator | Everything Instance Access allows, and a terminal and file copies [as root](terminal-sessions.md#work-as-root) in Linux modules. Root reads the module's secrets | Project, application |
| Viewer | Read what the scope contains | Any |
| Auditor | Read what the scope contains and its audit trail; change nothing | Any |
| Metrics Reader | Read the control plane's metrics and nothing else; for the service identity of your metrics collector | Platform |

Identity & Access → **Roles & permissions** lists every role with its permissions, and administrators can define custom roles there. Giving and revoking roles, groups, approvals and access policies: [access and tokens](access-and-tokens.md). The full model: [Identity and authorization](../architecture/IDENTITY-AND-AUTHORIZATION.md).

## 4. Signing in

### The Fabric Console

The sign-in page shows what this control plane offers, in this order: your organisation's identity providers, then a username and password, then an API token.

<p align="center">
  <img src="../screenshots/22-console-sign-in-1440x900.png" alt="Fabric Console sign-in page: an illustration of connected servers on the left, and on the right a card with the logo, a Continue with Example Corp button and a Use an API token instead link" width="720">
</p>

*The sign-in page once an identity provider is set up. Sample data.*

- **With an identity provider.** With one provider, choose **Continue with *its name***. With several, choose one of the buttons under *Sign in with your organisation*. Sign in at your provider (with multi-factor if it asks) and you come back to the page you were on.
- **With a username and password.** Fill in **Username** and **Password** and choose **Sign in**. When local accounts and directories are both offered, first pick which one under **Sign in with** (*Apelora account* is a local account; a directory appears under its own name). With a provider on the page, these fields come below it, after *or*. **Forgot your password? Ask an administrator.**
- **With an API token.** When nothing else is set up, the **API token** field is shown at once (*Paste the API token an administrator gave you.*). Otherwise choose **Use an API token instead** first. Paste the token and choose **Sign in**.

<p align="center">
  <img src="../screenshots/26-console-sign-in-phone-390x844.png" alt="The same sign-in page on a phone, after Use an API token instead: the provider button above an API token field" width="260">
</p>

Whichever way you use, the sign-in is kept only for this browser tab. Closing the tab signs you out, and a new tab asks again.

<p align="center">
  <img src="../screenshots/23-console-sign-in-token-not-accepted-1440x900.png" alt="Fabric Console sign-in page with an API token field, marked in red, under the message: That token was not accepted. It may have expired or been revoked." width="720">
</p>

*A token that was mistyped, revoked or expired is refused with this message. Sample data.*

### The Studio

The Studio starts with designs kept in the browser; the header chip says **This browser · not connected**. Just after a page loads it says **Looking for the control plane…** while the Studio checks a saved sign-in, and nothing can be created or imported until it knows. To work with the control plane:

1. Choose that chip. The dialog **Connect to a control plane** opens.
2. Sign in one of three ways:
   - **Continue with *provider*** (or the provider's button under *Sign in with your organisation*): you sign in at the provider and come back to the Studio page you were on.
   - **Username** and **Password** (*Or with your Apelora account:*; with directories too, pick one under **Sign in with**), then **Connect**.
   - **Use an access token instead**, paste an API token or an identity-provider access token into **Access token**, then **Connect**. Without a provider or accounts, the **Access token** field is shown at once.
3. Expected result: the chip says **Control plane · *your name***, and *Applications, drafts and status come from the control plane.*

The sign-in stays in that tab only. Choosing the chip again shows *Signed in as …* and **Sign out**, which forgets it. If Apelora refuses the provider's token, the chip's tooltip says why. The deploy dialog also asks you to connect when the control plane refuses a request.

### What happens the first time you sign in with a provider or directory

Your account is created at your first sign-in, **without any role**. Until an administrator gives you one, you see little or nothing. Tell your administrator once you have signed in: they find you under Identity & Access → Users.

### Your session, your password and signing out

Your name at the top right of the Console opens a menu: **Your tokens**, **Your sign-ins**, **Change password** and **Two-step sign-in** (local accounts only), and **Sign out**.

- **Session length.** A password sign-in (local account or directory) gives you an Apelora session for this tab. It ends after one hour without use, eight hours after sign-in, when you sign out, when an administrator resets your password or disables you, when local accounts are turned off, or when the directory you came through is turned off, changed to another address or removed. An identity provider's sign-in lasts as long as the provider's token, at most one hour.
- **When a session ends while a page is open.** The Studio says *Your session has ended* on top of the page and keeps your username filled in. Enter your password to go on: the page behind it stays as you left it, with changes that were not saved yet. An identity provider brings you back to the same page. **Stay signed out** leaves the page. The Console shows its sign-in page, and returns to the page you were on.
- **Change password** asks for the current password and the new one twice. You stay signed in in that tab and are signed out everywhere else.
- **Two-step sign-in** adds a code from your phone to your password ([section 6](#two-step-sign-in)).
- **The password rule.** 12 to 128 characters, and not your username. Length counts, not symbols: a few unrelated words make a good password.
- **Sign out** ends a password session on the server, then forgets it in the tab. For a provider or API-token sign-in it forgets the token in the tab.

## 5. Setting up an identity provider

For administrators. You need the permission `platform.security.manage` (the Platform Super Admin role, or a `fabric-admin` API token). Open **Identity & Access → Sign-in methods**. Changes apply at once, without a restart, and are recorded in the audit history.

<p align="center">
  <img src="../screenshots/24-console-sign-in-settings-1440x900.png" alt="Identity & Access, Sign-in: three providers. Example Corp answers; Contractors is not reachable (discovery failed: connection refused); Old directory is off and has no button. Below, the API tokens section with Turn off API tokens." width="900">
</p>

*Identity providers, local accounts, directories and API tokens on one page. Sample data.*

Each provider shows its state: **Answers**, **Not reachable** (with the error), or **Off**. *Sign-in button shown* means it has a browser client ID; *Tokens only, no button* means its tokens are accepted (for example from scripts) but the sign-in page shows no button for it. A provider set by environment variables (`APELORA_OIDC_*`, see `.env.example`) appears with *set by environment variables* and cannot be changed here.

### Before you start, at the provider

Register a client for Apelora at your identity provider:

1. **A public client** (no client secret) that uses the authorization code flow with PKCE.
2. **Redirect addresses:** the Console's address with a trailing slash, as the dialog shows under the field (for example `https://console.example.org/`, locally `http://127.0.0.1:5174/`), and the Studio's root address (for example `https://studio.example.org/`, locally `http://127.0.0.1:5173/`).
3. **Cross-origin requests:** allow the Console's and the Studio's origins. The browser reads the discovery document and exchanges the code at the token endpoint itself.
4. **Token lifetime: at most one hour.** Many providers issue longer-lived tokens by default; Apelora refuses them (*the token lives longer than Apelora accepts*).
5. Note the **issuer** (exactly as in `<issuer>/.well-known/openid-configuration`), the **client ID**, and the **audience** the provider puts in its tokens (`aud`).

### Add the provider

1. Choose **Add identity provider**. Any OpenID Connect provider works; roles are still given in Apelora.
2. Fill in the fields:

   | Field | What to enter |
   |---|---|
   | Name on the sign-in button | Shown as *Continue with …* (or the name alone when there are several providers) |
   | Issuer URL | The provider's issuer, exactly as in its discovery document. `https://` only; plain `http://` only when the host is exactly `127.0.0.1`, `::1` or `localhost` (development). Discovery and key-set requests do not follow redirects, read at most 256 KiB, and are never sent to this computer (except that development form), link-local or cloud-metadata, multicast or unspecified addresses, whatever the name resolves to. Private addresses (10.0.0.0/8, 172.16.0.0/12, 192.168.0.0/16, IPv6 unique-local) are allowed: an organisation's own provider usually lives there |
   | Audience | The name tokens must be issued for (`aud`); several separated by commas |
   | Browser client ID (optional) | The public client from the steps above. Without it there is no sign-in button, and only tokens from scripts are accepted |
   | Scopes | Default `openid profile email` |
   | Groups claim, Username claim | Under *Claims and multi-factor rules*: where the token carries the person's groups and user name (defaults `groups`, `preferred_username`) |
   | Methods that count as multi-factor (amr), Assurance levels that count as multi-factor (acr) | `amr` values (default `mfa, otp, hwk`) and `acr` values; access policies can require multi-factor |
   | Clients a token must be issued to (azp) | Optional; refuses tokens issued to other clients |

   <p align="center">
     <img src="../screenshots/25-console-identity-provider-dialog-1440x900.png" alt="Add an identity provider dialog: name Example Corp, issuer URL with Check connection, a green note The provider answers (2 signing keys), audience apelora-api, browser client ID apelora-console, and the open Claims and multi-factor rules section" width="900">
   </p>

3. Choose **Check connection**. It reads the provider's discovery document and signing keys without saving anything. Expected result: *The provider answers*, with the number of keys and where sign-in goes. Otherwise the dialog shows the error; fix it before you save.
4. Choose **Add provider**. Expected result: the provider is listed as **Answers**, and the sign-in pages offer its button.
5. Test it: in a private window, sign in with the provider. You are signed in without roles (section 4).

**Edit…** changes a provider, **Turn off** stops accepting it (and removes its button), **Remove…** deletes it after you type its name. People's accounts and roles in Apelora stay.

### Give people their roles, by hand or through groups

- **By hand:** Identity & Access → Users → **Assign role…** on the person, after their first sign-in.
- **Through the provider's groups:** Identity & Access → Groups → **Create group**. Under **Members come from** choose *Identity provider: …* and enter the **Group name in the provider's tokens** (the value in the groups claim). Then give that group roles. Its members are whoever signs in through that provider with that group, and cannot be changed in Apelora.

### The first administrator who signs in with a provider

1. Sign in to the Console with the `fabric-admin` API token from section 2 and add the provider.
2. In a new tab, sign in with the provider. Your account now exists, without roles.
3. In the first tab, open Identity & Access → Users, choose **Assign role…** for that account and give it *Platform Super Admin* at platform level.
4. In the second tab, reload the page. If the overview says **Sign in with a second factor to make changes**, the provider did not report one:
   - Your provider can ask for a second factor: turn that on there, and sign in again. If the message stays, set the values your provider sends under **Claims and multi-factor rules**, in the first tab.
   - Your provider cannot: give yourself a [local account](#6-local-accounts) with two-step sign-in for changes, or turn the [access policy](access-and-tokens.md#access-policies-multi-factor-sign-in-and-extra-approvals) off, in the first tab.

   Do not revoke the token before you can make changes without it.
5. Sign out of the token tab and keep the token in your password manager, or revoke it once you no longer need it (section 8).

Alternatively, on the server, with the same wrapper as section 2: `apelora-control-plane identity bootstrap --issuer <issuer> --subject <sub> [--username <u>] [--email <e>]` grants Platform Super Admin to the person with that `sub` claim. It works only while no platform super admin exists.

## 6. Local accounts

For installations without an identity provider (a lab, a small site), or as a second way in. Local accounts are **off** by default.

**Administrators need two-step sign-in** in an installation made with `v0.1.0-alpha.25` or later. Without it they can look, but not change servers, sign-in, people or platform roles. The Console says so on every page and offers **Set up two-step sign-in**. The rule is an [access policy](access-and-tokens.md#access-policies-multi-factor-sign-in-and-extra-approvals).

### For administrators

1. **Create the accounts first.** Identity & Access → Users → **Create local account…** (needs `user.manage`). Enter a username (2 to 64 lowercase letters, digits, dots, hyphens or underscores; nobody else may already have it), and optionally a display name and e-mail. The dialog shows the **setup link once**: copy it and send it over a channel you trust, then choose **I have sent it**. Apelora never shows it again and never learns the password. The account gets no role; give it one with **Assign role…**.
2. **Turn local accounts on.** Identity & Access → Sign-in methods → **Local accounts → Turn on local accounts** (needs `platform.security.manage`). The section says how many accounts can sign in and how many still wait for setup. People can complete setup while the setting is off, so you can prepare accounts before turning it on.
3. **Reset a password.** Users → **Reset password…** on a local account (type the username to confirm). The password stops working, two-step sign-in is turned off, every session of that person ends, and you get a new setup link (24 hours). You cannot reset your own account; use **Change password**.
4. **Disable a person** (Users → **Disable…**): their sessions end at once and the password is refused.

Local accounts are marked *Local account* in the Users list; their issuer is `apelora:local`.

**Turning local accounts off** ends every password session at once. It is refused while it would leave no way in (API tokens off and no provider answers), and for someone signed in with a local account.

### For the person

1. **Your first password.** Open the setup link an administrator sent you. Type your new password twice and choose **Set password**, then **Go to sign-in**. The link works once and for 24 hours; if it says *This setup link does not work*, ask for a new one. The secret in the link stays in the part of the address after `#`, which the browser never sends to a server.
2. **Sign in** with **Username** and **Password** (section 4).
3. **Wrong password.** The page always says *The username or password is incorrect.*, whether the username exists or not. After five wrong passwords in a row the account is locked for 15 minutes (the message stays the same). One address may get it wrong 10 times at once, and then once every six seconds (*Too many attempts from this address*). Correct sign-ins do not count.
4. **Forgot your password?** Ask an administrator for a new setup link (**Reset password…**).

### Two-step sign-in

From `v0.1.0-alpha.25`, Apelora can ask for a code from an app on your phone after your password. A stolen password is then not enough. Access policies that require multi-factor sign-in accept local accounts that use it, and refuse the others. Once a Platform Super Admin has signed in through an identity provider with a second factor, only the provider's counts for access policies.

**Before you start:** install an authenticator app on your phone. Any app that shows six-digit codes works. The phone's clock must be set automatically.

1. In the Console, open the menu under your name and choose **Two-step sign-in**.
2. Type your password and choose **Set up**. A QR code appears.
3. Scan the QR code with the app. Without a camera, type the key next to it into the app.
4. Type the six digits the app shows and choose **Turn on**. You are signed out everywhere else.
5. **Save the ten recovery codes.** You see them only now. Choose **Copy codes**, and keep them in your password manager or on paper, not on the same phone. Then choose **I saved them**.

From now on, the Console and the Studio ask for the code after your password. The session you are in needs no new sign-in.

- **Lost your phone?** Type your password, choose **Lost your phone? Use a recovery code**, and type one. Each works once. Then turn two-step sign-in off and set it up again with the new phone.
- **No phone and no codes?** Ask an administrator for **Reset password…**. That turns two-step sign-in off and gives you a new setup link.
- **You were the only administrator?** Make an API token on the server ([section 2](#2-the-first-api-token)) and sign in with it. Turn the multi-factor policy off under **Policies & approvals**, reset your account, set up two-step sign-in again, then turn the policy on and revoke the token.
- **To turn it off,** open **Two-step sign-in** again, type your password and a code, and choose **Turn off**. This is refused while an access policy needs multi-factor sign-in and you are the last one here who can give it.

A wrong code counts like a wrong password: five in a row lock the account for 15 minutes.

## 7. Directories (LDAP over TLS)

People can also sign in with the username and password of an existing directory that speaks LDAP (Lightweight Directory Access Protocol). Apelora connects over TLS and signs in to the directory **as that person**: it binds with their name and password. It reads their entry and groups with that same sign-in, then forgets the password. No directory service account or password is stored. Design: [ADR 0007](../adr/0007-sign-in-methods.md), [design note](../design/sign-in-methods.md).

The Fabric Console and the Studio offer each enabled directory on the sign-in form, under its name, with the same username and password fields as a local account. The same per-address limit as a local password applies.

### Adding a directory

1. Identity & Access → Sign-in methods → **Directories → Add directory** (needs `platform.security.manage`; every change is audited as `identity.directory.saved` or `identity.directory.deleted`, and every **Test sign-in** as `identity.directory.checked` with the test username and whether it worked, never the password).
2. Fill in the fields:

   | Field | What to enter |
   |---|---|
   | Name on the sign-in form | What people choose, e.g. *Staff directory* |
   | Address | `ldaps://host[:port]` (port 636 by default), or `ldap://host[:port]` with **Use StartTLS**. Plain LDAP is refused when you save. Use the host name the server's certificate names |
   | Sign-in name | How the person's sign-in name is built, with `{username}` where their username goes: a DN such as `uid={username},ou=people,dc=example,dc=org`, or a principal name such as `{username}@example.org` |
   | Certificate authority (optional, a PEM certificate file's text) | The authority that signed the directory's certificate. Empty: the control plane's system trust store. The certificate and host name are always checked; there is no way to turn that off |
   | Finding people and groups (advanced) | *Search people under* (base DN) and *User filter* (e.g. `(uid={username})`): needed for a principal-name sign-in, optional for a DN. Attributes for the stable ID (default `entryUUID`; `objectGUID` is read as hex), username (`uid`), email (`mail`) and display name (`cn`). Groups from an attribute of the person (e.g. `memberOf`), from a search (*Search groups under* with *Group filter*, default `(member={dn})`), or both; *Group name attribute* (default `cn`) |
   | Offer this directory on the sign-in page | Off: kept, but nobody can sign in with it |

3. Choose **Test sign-in** in the same dialog and sign in as one real person with a username and password you type there. They are used once and never saved. Expected result: the entry, the stable ID, the groups the directory reports and the Apelora groups they match; otherwise the precise reason it failed (see the table below).
4. Save. The directory is offered on the sign-in pages at once when it is enabled.

What the person types is escaped before it reaches the directory (RFC 4514 inside a DN, RFC 4515 inside a filter), so `*`, `)(`, `,` or `=` in a username cannot change what is searched or where the bind goes. For a principal-name sign-in, a username with `@`, `\` or `/` is refused (type it without a domain). An empty password is refused before anything is sent, because an LDAP bind with an empty password is an anonymous bind.

**Administrators who sign in through a directory** need another way to make changes while an access policy asks for multi-factor sign-in, as in an installation made with `v0.1.0-alpha.25` or later. A directory sign-in never counts as multi-factor. Keep a [local account](#6-local-accounts) with two-step sign-in for changes, or turn the [policy](access-and-tokens.md#access-policies-multi-factor-sign-in-and-extra-approvals) off.

**Groups and roles.** A directory group becomes an Apelora group's members when you tell the Apelora group where its members come from: under Identity & Access → Groups, choose **Create group**, choose *Directory: …* under **Members come from**, and enter the directory group's **Group's full DN** (`cn=dev-admins,ou=groups,dc=example,dc=org`); then assign roles to that group as usual. The whole DN counts, so a group of the same name in another part of the directory, or in another directory or identity provider, is a different group. Capitals and spaces after commas do not matter. *Test sign-in* on a saved directory lists each group's DN as Apelora reads it and the Apelora groups it matches.

**Groups mapped in releases before `v0.1.0-alpha.3`** were mapped by name only and are shown with *Needs a source*: nobody is a member through them until a platform administrator chooses **Set source…** (the identity provider or directory, and, for a directory, the full DN). When exactly one identity provider and nothing else was configured, the control plane did this by itself at its first start after the update.

**Who the person is in Apelora.** The directory's address is the account's issuer and the entry's stable ID its subject: the same person keeps one account across renames in the directory. Changing a directory's address therefore creates new accounts on the next sign-in.

**The directory's access rules** must let a person read their own entry and, when groups are searched, the groups (the person's own sign-in does both).

### Example: a POSIX-style tree

People under `ou=people`, groups as `groupOfNames` under `ou=groups`:

| Field | Value |
|---|---|
| Address | `ldaps://ldap.example.org` |
| Sign-in name | `uid={username},ou=people,dc=example,dc=org` |
| Group attribute of the person | `memberOf` (if the server maintains it), or leave empty and set *Search groups under* `ou=groups,dc=example,dc=org` with *Group filter* `(member={dn})` |
| Stable ID attribute | `entryUUID` |

For `posixGroup` groups that list usernames, use *Group filter* `(memberUid={username})`.

### Example: a directory with user principal names

People sign in as `name@example.org`; entries carry `objectGUID` and `memberOf`:

| Field | Value |
|---|---|
| Address | `ldaps://dc1.example.org` (or `ldap://dc1.example.org` with StartTLS) |
| Sign-in name | `{username}@example.org` |
| Search people under | `dc=example,dc=org` |
| User filter | `(userPrincipalName={username}@example.org)` |
| Stable ID attribute | `objectGUID` |
| Username attribute | `sAMAccountName` |
| Display name attribute | `displayName` |
| Group attribute of the person | `memberOf` |

### Trying it locally

```sh
bash infra/dev/directory/make-certs.sh       # once: a throwaway CA and server certificate (git-ignored)
docker compose -f infra/dev/compose.yaml --profile directory up -d --build directory
```

Then add a directory with address `ldaps://localhost:1636`, the CA from `infra/dev/directory/certs/ca.pem`, and sign-in name `uid={username},ou=people,dc=apelora,dc=test`. People (`infra/dev/directory/seed.ldif`; password `apelora-dev-only` for all, development only): `ada` (dev-admins, dev-operators), `oscar` (dev-operators), `vic` (no groups), `sam+ops` (dev-operators). Groups can come from `memberOf` or from a search under `ou=groups,dc=apelora,dc=test`. StartTLS is on `ldap://localhost:1389`. `ldaps://127.0.0.1:1636` shows a host-name mismatch on purpose. Stop it with `docker compose -f infra/dev/compose.yaml --profile directory down`.

### Troubleshooting directories

| Shown in the Console | Meaning and what to do |
|---|---|
| *Nothing answers at this address* | Wrong host or port, a firewall, or the server is down |
| *The directory did not answer in time* | Nothing answered within the deadline (10 s for a sign-in, 5 s for the status in the list) |
| *The certificate is not trusted* | Paste the certificate authority that signed the directory's certificate (PEM) |
| *The certificate is for another host name* | Use the host name in the certificate in the address (not an IP address, unless the certificate names it) |
| *The directory refused StartTLS* | The server does not offer StartTLS on that port: use `ldaps://` |
| *The TLS connection failed* | For example `ldaps://` pointed at a plain LDAP port, or no common TLS version (TLS 1.2 or later is required) |
| *Wrong username or password* (test sign-in) | The directory refused the bind. Check the sign-in name template |
| *Signed in, but the person's entry was not found* | The bind worked but the entry could not be read: check the base DN and user filter, and that the directory lets a person read their own entry |
| *The user filter found more than one person* | Make the filter match exactly one entry |
| *A search in the directory failed* | Often: the person may not read the groups. Check the directory's access rules |

People signing in see *The username or password is incorrect.* for a refused bind (the same for every way it can be wrong) and *The directory … cannot be reached right now* (`503 directory_unreachable`) when the directory cannot be used; other ways in keep working. Each failed directory sign-in is audited as `auth.directory.failed` with the username and a reason (`wrong`, `unreachable`, `entry_unreadable`, `disabled`), never the password; a directory that cannot be used is also logged at `warn` with the precise reason.

## 8. Turning API tokens off

Once people sign in with a provider, a local account or a directory, turn API tokens off under Identity & Access → Sign-in methods → **API tokens → Turn off API tokens…**. Every API token stops working at once; automation uses a service identity instead ([access and tokens](access-and-tokens.md)). `APELORA_LEGACY_TOKENS=disabled` in the control plane's environment turns them off for good; the Console then shows the setting without a button.

The server refuses a change that would lock everyone out, and changes nothing. Local accounts count as a way in when they are on and at least one account has a password and is not disabled:

| You try to… | The server answers |
|---|---|
| turn API tokens off while signed in with one | *you signed in with an API token: sign in with your identity provider first, then turn API tokens off* |
| turn API tokens off while no provider answers and no local account can sign in | *nothing was changed: no identity provider that answers is enabled and no local account can sign in, so nobody could sign in* |
| turn off or remove the last answering provider while API tokens are off and no local account can sign in | *nothing was changed: API tokens are off, no other identity provider answers and no local account can sign in, so nobody could sign in* |
| turn local accounts off while API tokens are off and no provider answers | *nothing was changed: API tokens are off and no identity provider answers, so without local accounts nobody could sign in* |
| turn local accounts off while signed in with a local account | *you signed in with a local account: sign in another way first, then turn local accounts off* |
| turn API tokens on when the environment turned them off | *API tokens are turned off by APELORA_LEGACY_TOKENS=disabled; change it there* |

## 9. Trying it on a workstation

### Development mode: no sign-in

When the control plane starts without a database, authentication is off and it only listens on the loopback address. It logs `DATABASE_URL is not set: authentication is DISABLED (development only, loopback)`.

Inside this repository, `.cargo/config.toml` sets `DATABASE_URL` to the local development database for every `cargo` command, so a plain `cargo run` turns authentication **on**. For development mode, set it to empty:

```sh
DATABASE_URL= cargo run -p apelora-control-plane   # API at http://127.0.0.1:8080, mock data
npm run dev:console                                # Fabric Console at http://127.0.0.1:5174
```

The Console opens without a sign-in page. Never use this mode on a shared machine or network; the control plane refuses to start without a database on any address other than loopback.

### A local identity provider

The repository includes a development identity provider (`infra/dev/dex.yaml`). Its user and password are for development only.

```sh
docker compose -f infra/dev/compose.yaml --profile oidc up -d   # PostgreSQL and the identity provider on 127.0.0.1:5556
cargo run -p apelora-control-plane                            # authentication on (database from .cargo/config.toml)
cargo run -p apelora-control-plane -- token create --name me --role fabric-admin
npm run dev:console
```

1. Open **http://127.0.0.1:5174** (not `localhost`: the provider only knows that address) and sign in with the token.
2. Identity & Access → Sign-in methods → **Add identity provider**: issuer `http://127.0.0.1:5556/dex`, audience `apelora-console`, browser client ID `apelora-console`. **Check connection**, then **Add provider**.
3. In a new tab, open the Console, choose **Continue with …** and sign in as `dev@apelora.test` with password `apelora-dev-only`.
4. Give that account a role from the first tab (section 5).

Stop it with `docker compose -f infra/dev/compose.yaml --profile oidc down`.

## 10. Messages and troubleshooting

### Messages on the sign-in pages

| Message | Why | What to do |
|---|---|---|
| That token was not accepted. It may have expired or been revoked. | The API token is wrong, revoked or expired | Ask for a new one (section 2) |
| Your session ended. Sign in again. | The credential you were using stopped working: expired, revoked, a session that timed out, or API tokens were turned off | Sign in again |
| You signed out. | You chose **Sign out** | Sign in again to continue |
| That code is not right, or was used already. Enter the newest code from your app. | The code is mistyped, older than a minute, or already used. Or the phone's clock is wrong | Wait for the next code. Set the phone's clock to automatic. Five wrong codes lock the account for 15 minutes |
| That recovery code is not right, or was used already. | Each recovery code works once | Use another one, or ask an administrator for **Reset password…** |
| The control plane could not be reached. Check your connection and try again. | The browser cannot reach the API | [The control plane or the worker is down](../runbooks/api-outage.md) |
| Sign-in is not set up yet | API tokens and local accounts are off and no identity provider is configured | An administrator sets a provider with the `APELORA_OIDC_*` settings, or turns API tokens back on (`APELORA_LEGACY_TOKENS`) |
| You signed in, but Apelora did not accept the identity provider's token: … | The provider signed you in, but the control plane refused its token. The reason follows (next rows) | Fix what the reason names |
| … the token lives longer than Apelora accepts | The provider issues tokens valid for more than one hour | Shorten the token lifetime at the provider |
| … the token has expired / is not valid yet | Usually clock drift between the provider and the control plane | Check both clocks |
| … the token is not meant for this API | The token's audience is not in the provider's **Audience** field | Add it there, or fix the provider's audience |
| … the token was issued to a client that is not allowed | The token's `azp` is not in **Clients a token must be issued to (azp)** | Add the client, or empty the field |
| … no identity provider set up here issues tokens for … | The token's issuer differs from every enabled provider's **Issuer URL** | Check trailing slashes and paths |
| … this account has been disabled | An administrator disabled your account | Ask an administrator (Identity & Access → Users) |
| … the identity provider … cannot be reached: … | The control plane cannot read that provider's signing keys | See *A provider shows Not reachable* below |
| This sign-in was not started in this tab. Sign in again. | The provider sent the browser back to a tab that did not start the sign-in, or the tab's storage was cleared | Start again from the button |
| The identity provider did not sign you in: … | The provider reported an error, for example you cancelled | Try again, or read the provider's reason |
| The identity provider did not answer (…) / names a different issuer than this control plane expects | The browser could not read the provider's discovery document, or it names another issuer | Check the issuer URL and the provider's cross-origin settings |
| The username or password is incorrect. | Wrong username or password, the account is locked for 15 minutes after five failures, it is disabled, or its setup link was not used yet. The page does not say which | An administrator sees the reason in the audit history (`auth.password.failed`) |
| Too many attempts from this address. Try again in … seconds. | More than 10 password attempts in a row came from your address (behind a shared proxy, everyone shares it) | Wait, then try again |
| The directory … cannot be reached right now | The directory cannot be used | Use another way in; see *Troubleshooting directories* |
| This setup link does not work | The setup link was used, is older than 24 hours, or was replaced by a reset | Ask an administrator for a new one |
| *token commands need DATABASE_URL* (command line) | `token create` ran without the environment file | Use the wrapper in section 2 |
| *--expires-in-days: tokens expire after 1–365 days* (command line) | The lifetime is out of range | Choose 1 to 365 |

### A provider shows *Not reachable*

The control plane could not read the provider's discovery document or keys; its tokens are refused until it answers. The error is shown in the list, and the control plane logs `identity provider not reachable: its tokens are refused until it answers (retried every minute)`. It retries every minute and logs `identity provider accepted for sign-in` once it answers. Check the issuer URL, DNS, TLS and firewalls between the control plane and the provider. The error says only what failed (the name did not resolve, the address is not allowed, no connection, TLS, an HTTP status, too large); the control plane's log has the details. *The provider's address is not allowed* means the name resolved to this computer, a link-local or another refused address: a provider on the control plane's own machine must be reached through an address other than loopback, for example its network address. Which certificate authorities the control plane trusts: [certificates and names](certificates-and-names.md).

### Server log: `credential refused`

Every refused token is logged at `warn` level as `credential refused`, never with the token itself. The fields:

| Field | Content |
|---|---|
| `method`, `path` | The request that was refused |
| `credential` | `identity-provider token`, `Apelora session`, `service token`, `API token` or `unrecognised` |
| `issuer` | The token's issuer for identity-provider tokens, otherwise `-` |
| `code`, `reason` | The error code (for example `invalid_token`) and the reason in words, the same as on the sign-in page |

Refusals are not written to the audit history (anyone could fill it with bad requests). A disabled account that signs in is recorded there as `auth.refused`. Password sign-ins are the exception, because they are limited per address: every attempt is audited (`auth.password.succeeded`, `auth.password.failed` with the username, the reason `unknown`, `wrong`, `locked` or `disabled`, and the client address; never the password), as are lockouts (`auth.locked`), setup (`auth.setup.completed`), password changes (`auth.password.changed`), sign-outs (`auth.signed_out`), and the administrator actions `identity.local_account.created`, `identity.local_account.reset` and `identity.local_accounts.enabled|disabled`. The server log has `password sign-in refused` with the username and reason, and `session issued` with the person's id. For more detail, run the control plane with `RUST_LOG=apelora_control_plane=debug,info`.

Someone's access must end now (a stolen token, a person who left): [revoke access](../runbooks/access-revocation.md).

## Before you rely on it

- Sign-in with an identity provider and with a directory has been tried with the development ones in this repository. It has not yet been tried with a production provider or directory: try yours with a test account first.
- The example for a directory with user principal names is written from documentation and has not been tried against such a directory.
- Creating the first token through the environment file (section 2) follows the example units; check the paths on your own installation once.
