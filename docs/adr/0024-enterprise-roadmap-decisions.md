# ADR 0024 — Decisions on the enterprise readiness questions

Status: **accepted** (2026-12-11, owner: "do what is recommended") · Date: 2026-12-11

## Context

The [enterprise readiness review](../design/enterprise-readiness.md) left fifteen questions for the owner, each with options and a recommendation. The owner accepted the recommendations. This record states each decision once, so later work and documents can point here instead of repeating them. Decision 6 was already made on 2026-12-10 in an amendment to [ADR 0010](0010-disconnected-installations.md).

## Decision

1. **Availability target for Apelora's plane:** 99.9 % per month, for the API and for the recovery path. Meeting it needs a plane that survives the loss of one host (review items B1, B2). Until then the target is a goal, not a promise.
2. **Recovery targets for Apelora's database:**
   - In production, continuous archiving is required, for a recovery point of about one minute.
   - The enterprise tier adds a synchronous standby, so no committed change is lost.
   - Recovery time is one hour.
3. **Where the plane runs:** outside the cluster it manages, for production. Running it on that cluster is for evaluation installations only, and the install guide says so.
4. **Release policy:** a stable line every six months, with twelve months of security fixes. Whether to add a long-term line is decided after the first customer. Until the first stable line, alphas and betas are rolling releases.
5. **Incus releases a stable line supports:** the newest Incus release when the line is made, plus its fixes, for the life of the line. ADR 0017 (follow the newest Incus) is revisited for stable lines when the first one is made.
6. **Release signing key:** as decided on 2026-12-10, a maintainer signs offline with a hardware-backed key ([release signing](../development/RELEASE-SIGNING.md)). Still open: the owner makes the key pair and names the holders. Releases stay unsigned until then.
7. **API freeze and deprecation:**
   - API v1 is frozen at the first beta.
   - After that, a field or operation that is deprecated keeps working for at least two minor releases or six months, whichever is longer.
   - Before the beta, breaking changes are still allowed. Each one is listed in the release notes (issue #49).
8. **First form of the secret store:** built in, with a key file. A pluggable key provider comes later (review item C5). Secrets reach programs as files, never as settings.
9. **Audit retention and tamper evidence:**
   - Each installation chooses a retention period, 400 days by default.
   - Audit rows are archived monthly, and a chained digest is recorded daily.
   - A write-once export is an option.
10. **Multi-factor sign-in for local accounts:**
    - One-time codes come first, then security keys.
    - Administrative roles require a second factor by default.
    - Legacy tokens are retired at the first stable release.
11. **Contributor licensing:** before any outside code is accepted, contributors sign a contributor licence agreement reviewed by a lawyer. Until it exists, outside code contributions are not merged. Issues and reports are welcome.
12. **What the subscription tiers contain:**
    - Tiers sell service: response targets, supported stable lines, advance notice of security advisories, and help with upgrades.
    - Every security and availability feature stays in the free Community edition.
13. **Independent assessment:** an external security assessment once review tier A is done. A vendor certification is decided when the first enterprise buyer asks for one.
14. **Automatic dependency merges:**
    - Updates wait a few days after release before they are proposed.
    - A person reviews every update to code that ships.
    - Automatic merging stays only for updates that do not ship: CI actions and development-only packages.
15. **Backup targets, in order:** a mounted directory first, then an object store with write-once retention, then another sector.

## Consequences

- Each decision is now part of the roadmap item it unblocks. The table in the review shows which item that is.
- Decisions 3, 7 and 14 take effect now:
  - The install guide marks the plane on the cluster it manages as for evaluation only.
  - The API guide states the freeze and deprecation rule.
  - Dependency updates wait, and only updates that do not ship merge automatically.
- The other decisions take effect when their feature is built. Until then, documents must not claim them as built.
- Decisions 6 and 11 need the owner: the signing key pair, and a lawyer's review of the agreement.
