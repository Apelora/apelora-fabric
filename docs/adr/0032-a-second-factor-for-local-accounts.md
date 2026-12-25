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
   **unless an identity provider here reports a second factor.** Then only the provider's counts.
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
- Whether the provider answers is judged when it is loaded. While none does, local second factors
  count, which is also the way back when the provider is gone.
- Disabling the last person with a second factor is not refused. Two people who remove the last two
  at the same moment are not refused either. The way back is an API token made on the server.
- After going back to a release without second factors, the password alone signs in. A password
  changed there leaves the app's secret unreadable: a recovery code or a reset still helps.
- Administrative roles do not require a second factor by default yet, and security keys are not
  built.

## Alternatives considered

- **A setting for whether local second factors count.** One more switch that can be wrong. The
  provider's own settings already say whether it brings a second factor.
- **A key file for all secrets.** Better against guessing. It belongs to the secret store, and one
  more file that every control plane needs and every backup must carry is a decision for there. The
  stored form can move to it later at each person's sign-in.
- **Security keys first.** They resist phishing, and need a fixed host name with TLS that small
  installations often lack. They come next.
- **Codes by e-mail or text message.** Weaker, and Apelora sends neither.
- **An administrator who turns the second factor off without a password reset.** Whoever asks for
  that may be the one who stole the password.
