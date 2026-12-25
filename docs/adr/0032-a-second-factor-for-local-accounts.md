# ADR 0032 — A second factor for local accounts

Status: **accepted** (2026-12-25, following [ADR 0024](0024-enterprise-roadmap-decisions.md), decision 10) · Date: 2026-12-25

## Context

Identity providers bring their own multi-factor sign-in. Local accounts had none
([ADR 0007](0007-sign-in-methods.md), point 6), so access policies that require multi-factor
refused them, and an installation without an identity provider could not use such policies at all.
[ADR 0024](0024-enterprise-roadmap-decisions.md) decided on one-time codes first.

What the design has to respect:

- **The server must know the app's secret** to check a code, unlike a password. A copy of the
  database must not hand it out.
- **Apelora has no secret store yet** (ADR 0024, decision 8), so there is no key to encrypt it with
  that is not next to the database.
- **People lose phones.** The way back must not be weaker than the front door.

## Decision

1. **Six-digit codes from an authenticator app** (RFC 6238 with SHA-1 and 30 seconds, which every
   app supports). One step either way is accepted for clocks that differ. Each code works once.
2. **The secret is encrypted with the person's password.** AES-256-GCM, bound to the person, with a
   key that Argon2id derives from the password and a salt of its own. Every use needs the password
   in the same request. Changing the password encrypts the secret again.
3. **The person turns it on.** Password, then the QR code, then a first code. Until that code is
   right, sign-in stays as it was. Turning it on ends the person's other sessions.
4. **Ten recovery codes**, 80 random bits each, shown once and stored as SHA-256. Each works once,
   with the password.
5. **Sign-in asks for the code after the right password** (`second_factor_required`). A wrong code
   counts towards the account's lock like a wrong password, and the right password without a code
   does not start the count again.
6. **A session that gave a code counts as multi-factor** for access policies and role conditions,
   **unless an identity provider here brings one** (point 11). Then only the provider's counts.
   People turn on their own second factor, so a thief with the password of an account that has none
   can turn on the thief's. Where a provider already protects the installation, that would be a way
   around it. Personal tokens never count.
7. **An administrator's password reset removes the second factor.** It is the way back for somebody
   who lost both the phone and the codes.
8. **The last one is protected.** While an access policy requires multi-factor and nothing else here
   can give it, the last local account with a second factor cannot remove it or be reset, and local
   accounts cannot be turned off.

9. **What came first wins.** Checking a password and a code takes a while, and requests run side by
   side. Before a sign-in, a password change or a change of the second factor is written, it holds
   the account's row and checks again: a lock, a reset, another password or a second factor turned
   on in the meantime refuses it.
10. **A new installation asks administrators for a second factor.** When `migrate`, or a service
    that may change the schema, makes the tables of a new installation, it saves an enabled
    multi-factor policy, `administrators-need-a-second-factor`, that covers changes to
    infrastructure and security. It is an ordinary policy: administrators change it, turn it off
    or delete it, and it does not come back. An installation that anybody has used gets nothing,
    so an upgrade changes no rule. The first API token is exempt, so setting up works, and an
    administrator who signs in without a second factor can always set one up. `whoami` says so
    (`mfaNeeded`), and the Console offers it.
11. **A provider counts by what it did, not by its settings.** Almost every provider has the default
    values that count as multi-factor, whether it sends them or not. So:
    - Local second factors stop counting while a Platform Super Admin has signed in through a
      provider with a second factor. This is asked anew each time: the provider answers, the
      person is enabled, and the role stands, neither ended, nor from emergency access, nor limited to some environments. Until then
      the administrator who adds the provider keeps working, and when that role ends, local second
      factors count again.
    - A provider counts as a way to give a second factor once an enabled person has given one
      through it. That decides whether a policy can be saved, and whether the last such provider
      may be changed or removed while a policy needs it. With another issuer, or with one of its
      values taken out, it has to be shown again.

## Consequences


- An installation without an identity provider can require multi-factor for infrastructure,
  security and production.
- A database copy still allows guessing. Whoever finds the password by guessing against its hash can
  also read the app's secret.
- The answer to a right password differs from the answer to a wrong one. That is how sign-in with
  two steps works, and the lock and the limit per address apply to both.
- Whoever can reset passwords can take a second factor away. The reset is audited and ends the
  person's sessions, but a second person's approval is not asked for.
- Without such a provider, a policy is only as strong as the accounts that have not turned it on
  yet: the first person to use a stolen password can. Turning it on is audited as
  `auth.second_factor.enabled`. People with administrative roles turn it on when their account is
  made.
- After the first administrator signs in through the provider with a second factor, one who has only
  a local account can no longer change what the policy covers. They need an account at the provider.
- Whether the provider answers is judged when it is loaded, and its keys stay in memory. When the
  provider goes down, local second factors count again after the control plane restarts. A provider
  set in the environment counts as answering until its settings are taken out.
- Which of the provider's groups a person is in is known from their last sign-in with a second
  factor. Somebody who is a Platform Super Admin only through such a group, leaves it and never
  signs in again still counts, until they are disabled or the group loses the role.
- A provider that stops sending its values, while its settings here stay the same, still counts.
  If nobody can then give a second factor, the way back is an API token.
- A custom role that may change access policies does not count. Where nobody at the provider is a
  Platform Super Admin, local second factors keep counting next to the provider's.
- Disabling the last person with a second factor is not refused. Two people who remove the last two
  at the same moment are not refused either. The way back is an API token made on the server.
- After going back to a release without second factors, the password alone signs in. A password
  changed there leaves the app's secret unreadable: a recovery code or a reset still helps.
- A new installation whose people sign in only through a directory, or through a provider that
  reports no second factor, must give one administrator a local account with two-step sign-in, or
  turn the policy off. Until then only API tokens change infrastructure and security.
- In a new installation, service identities and personal tokens cannot change infrastructure until an administrator
  narrows the policy.
- An installation made before this keeps its rules. Its administrators add the policy themselves
  ([hardening, section 6.3](../guides/hardening-apelora.md#63-multi-factor-rules)).
- Security keys are not built.

## Alternatives considered

- **A multi-factor condition on every administrative role assignment, by default.** It would hide
  what such a role may read as well, and change what an existing API call does.
- **The policy for upgraded installations too.** It would stop automation that works today, and
  lock out administrators whose provider reports no second factor.
- **A setting for whether local second factors count.** One more switch that can be wrong. The
  sign-ins already say whether it brings a second factor.
- **A key file for all secrets.** Better against guessing. It belongs to the secret store, and one
  more file that every control plane needs and every backup must carry is a decision for there. The
  stored form can move to it later at each person's sign-in.
- **Security keys first.** They resist phishing, and need a fixed host name with TLS that small
  installations often lack. They come next.
- **Codes by e-mail or text message.** Weaker, and Apelora sends neither.
- **An administrator who turns the second factor off without a password reset.** Whoever asks for
  that may be the one who stole the password.
