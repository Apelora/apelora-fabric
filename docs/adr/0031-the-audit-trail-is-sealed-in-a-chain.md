# ADR 0031 — The audit trail is sealed in a chain of digests

Status: **accepted** (2026-12-25, following [ADR 0024](0024-enterprise-roadmap-decisions.md), decision 9) · Date: 2026-12-25

## Context

Apelora's services can add audit entries and never change one
([ADR 0023](0023-schema-changes-run-by-the-owner-services-run-least-privilege.md)). The owner of
the database and the PostgreSQL superuser still can, and nothing would show it.
[ADR 0024](0024-enterprise-roadmap-decisions.md) decided on a chained digest.

What the design has to respect:

- **Writing an audit entry must stay cheap.** It happens in the transaction of every change. A
  chain computed there would make every change wait for the one before it.
- **Entries do not commit in the order of their numbers.** A transaction takes its number early
  and may commit late.
- **Whoever can write everything in the database can also write a new chain.** A chain kept only
  there proves little against them.

## Decision

1. **The worker seals entries afterwards.** Every ten minutes it adds a row to `audit_seals`. Its
   digest is SHA-256 over the digest of the seal before it and each entry since, with all ten
   columns, in order. One seal covers at most 5,000 entries. A trail that existed before this
   change is sealed as it is found.
2. **Only settled entries are sealed.** A pass notes the newest entry, and a later pass seals up to
   it once every transaction that ran at that moment has ended. No entry can then appear below a
   seal, so one that does was slipped in.
3. **Each seal leaves the database.** It is a message in the outbox, and the relay writes its number
   and digest to the worker's log. An installation that collects its logs elsewhere has the copy
   that a new chain cannot match.
4. **The chain is checked every day, and on demand.** The worker computes all of it once a day and
   raises the built-in alert `audit-altered` (critical) when something does not match.
   `apelora-control-plane audit verify` does the same check. With `--expect <seal>:<digest>` it
   also compares with a seal from the log.
5. **The services can add seals and not change them**, by triggers and by rights, like the entries.
6. **No leader lease.** A lock in the database lets one worker at a time add a seal. A new lease
   would also raise a false "Nobody holds a leader role" after going back to an older release.

ADR 0024 says a daily digest. Ten minutes leaves less time in which a change goes unnoticed, and
costs one small row, only when there are new entries.

## Consequences

- Changed, removed and added entries are found, and so are missing seals. The message names the
  range of entries, not the entry.
- **What is not found:** a change made before an entry is sealed (ten to twenty minutes); and a
  chain written again by somebody with the owner's rights, unless a seal is compared with a copy
  kept elsewhere.
- The check stops at the first mismatch, and an altered trail stays altered: the alert lasts until
  somebody silences it.
- The daily check reads the whole trail, in parts of one seal each.
- The digest names its columns, so a new column in `audit_events` changes nothing. Covering it needs
  a second format, told apart by the text the first digest starts from.
- Retention has to keep the chain checkable: an archive must take whole seals, and the check must be
  able to start after the last archived one. Pseudonymisation must not change a sealed entry in
  place. Neither is built.

## Alternatives considered

- **A digest on each entry, computed when it is written.** Every change would wait for the entry
  before it.
- **Signing the seals.** The key would lie on the same host as the services. A copy in the log
  collection gives the same proof without a key to guard.
- **Only write-once exports.** They prove what was exported, and say nothing about the database that
  people look at. They remain an option of ADR 0024.
