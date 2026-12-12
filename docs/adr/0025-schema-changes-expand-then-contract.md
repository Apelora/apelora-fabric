# ADR 0025 — Schema changes expand first and contract a release later; the previous release runs on the new schema

Status: **accepted** (2026-12-12, owner's standing instruction: decide by best practice and record it) · Date: 2026-12-12 · Amends [ADR 0023](0023-schema-changes-run-by-the-owner-services-run-least-privilege.md), point 4

## Context

[ADR 0023](0023-schema-changes-run-by-the-owner-services-run-least-privilege.md) made the database
owner run every schema change (`apelora-control-plane migrate`) and made every program refuse a
schema newer than its build. That refusal is safe but rigid (enterprise readiness review, item A8):

- **An upgrade stops everything at once.** The moment `migrate` adds a migration, every program of
  the previous release refuses the database at its next start. Services cannot be replaced one
  host at a time, and a service that restarts during the upgrade window does not come back.
- **Going back needs a restore.** Putting the previous release's programs back after an upgrade
  fails at their first start, so the only way back is the backup taken before `migrate`, with
  everything written since lost.
- **A program that keeps running does not notice.** The worker and the control plane check the
  schema when they start. One left running on another host keeps its old queries on the new
  schema until it restarts (ADR 0023, consequences).
- **Nothing tests that an old program survives a new schema.** Whether a migration breaks the
  previous release is found out during an upgrade, not before the change is merged.

## Decision

1. **Expand, then contract.** A schema change that removes or narrows something is split across
   releases. The release that needs the change *expands*: it adds the new table, column or
   index, writes both the old and the new shape where both are read, and stops reading the old
   one. A later release *contracts*: it removes what no program of a supported release still uses.
   Between the two, the previous release and the new one both run on the schema.
2. **Each migration declares its kind in its file name**, so that a program that does not know
   the migration can still read what it does:
   - `<n>_expand_<what>.sql` only adds: a table, a column that may be empty or has a default, an
     index, a looser check. A program built before it runs on the schema unchanged.
   - `<n>_contract_after_<m>_<what>.sql` removes or narrows what programs built with migration `m`
     or later no longer use. Programs whose newest migration is older than `m` refuse the
     schema. `m` equal to `n` means every earlier program refuses it.

   sqlx records the part of the name after the number in `_sqlx_migrations.description`, with
   spaces for underscores. That column is where an older program reads the kind; no new table
   or column is needed. Migrations up to `RULE_BASELINE` (40) predate the rule and declare
   nothing; every program that applies this rule knows all of them.
3. **A program accepts a newer schema** (this amends ADR 0023, point 4) when every migration it
   does not know is an expand migration, or a contract migration whose `m` is not newer than the
   program's own newest migration, and every migration it does know is applied unchanged. It
   logs which newer migrations it found and that it should be upgraded. It refuses, as before,
   a schema with any other unknown migration, naming the migrations that may change or remove what
   it uses. A schema that lacks one of the program's own migrations while having newer ones is
   damaged and refused.
4. **Running services watch the schema.** The control plane and the worker look at the schema
   again every 15 seconds (`schema::WATCH_EVERY`). When it has become one they would refuse at
   start, they log why, shut down the way they do on `SIGTERM`, and exit with status 1, so that the service
   manager's restart shows the refusal and its message.
5. **`migrate` of the older release does not touch a newer schema.** It refuses with a message
   that says its services run on it and to run `migrate` from the release that applied the newer
   migrations. The grants belong to the newer release, which may have added tables.
6. **The rule is checked by tests and in CI:**
   - a unit test reads every migration after the baseline and fails when its name declares no
     kind, when a contract names a later migration than itself, or when an expand migration
     contains a statement that removes or narrows (`DROP TABLE`, dropping a column, `RENAME`,
     changing a column's type, `SET NOT NULL`, adding a `NOT NULL` column without a default,
     `TRUNCATE`);
   - a CI job (`previous-release`) downloads the newest release's published control plane and
     worker, checks their checksums and build-provenance attestations, migrates a fresh database
     with the change's own `migrate`, and runs the previous release on it as the least-privilege
     service role: a command line tool, both services' readiness, a signed-in API call, a job
     queued through the API and finished by the worker, and a clean stop. A contract migration
     whose `m` is newer than the previous release's newest migration fails the job; that is the
     signal to postpone the contraction one release.
7. **Releases made before the rule** (up to v0.1.0-alpha.16) refuse every newer schema. Until a
   release with the rule is published, the CI job checks only that the previous release refuses
   a schema with migrations it does not know, and says so in a notice.
8. **The first beta** turns `APELORA_DATABASE_MIGRATE_ON_START` off by default, as ADR 0023
   planned "together with the expand-then-contract rule". The rule is in place now; the default
   still changes with the first beta, which is a named release that administrators can prepare
   for.

## Why this design

- **The kind travels with the database.** An older program meets migrations it was never built
  with. Reading the kind from the name that sqlx already records is the only place it can come
  from without a new table, a new column, or a manifest to keep in step.
- **The author decides, the tests check.** Whether a change is compatible depends on what the
  programs do with the data, not only on the SQL. The author names the kind; the lint catches the
  common mistakes in expand migrations; the CI job catches the rest by running the real previous
  release.
- **Contract names the release it waits for.** `after_<m>` says which programs may still run.
  Older releases can tell from the number alone whether they are among them, so a contraction
  two releases later than its expansion is accepted by the release in between.
- **A running program stops rather than failing at random.** After a contraction, the first
  query that touches a removed column would fail in the middle of a job or a request. Stopping
  cleanly within 15 seconds, with the reason in the log, is easier to diagnose and leaves no job
  half done. A check every 15 seconds costs one small query per service.
- **The CI job uses the published release, not a rebuild.** That is the program administrators
  run, and checking its checksums and attestations is the same check the install guide asks of
  them.

## Consequences

- An upgrade within the rule no longer has to stop every service first. After a backup and
  `migrate`, the previous release keeps serving until each host is upgraded. The install guide's
  upgrade steps still stop the services, which is always safe; they say when it is not needed.
- Going back to the previous release after an upgrade whose migrations only expanded needs no
  restore: its programs start on the newer schema. When they refuse it ("newer than this
  program"), the backup taken before `migrate` is the way back, as before.
- Removing something from the schema takes two releases. Authors of a change that renames or
  retypes a column write the new column, a backfill and dual writes in one release, and the
  removal in a later one.
- An expand migration must not rely on data the previous release does not write. A new column
  that the new release requires is filled by a default or a backfill, because the previous release
  keeps inserting rows without it while both run.
- Long-running statements in a migration (index builds, backfills) now run while services serve.
  Authors keep them short or split them; `migrate` has no statement limit (A4), so the lock
  waits are the author's to bound.
- The CI job needs network access to download the release and `attestations: read`. It runs when
  Rust code changes, alongside the other Rust jobs.

## Alternatives

- **Keep refusing every newer schema.** Simple, but every upgrade stops every service and every
  rollback needs a restore.
- **A compatibility table written by each migration** (for example the oldest release that may
  still run). It needs its own migration, and the information would duplicate what the file
  name can say.
- **A version number per schema with a "minimum reader" field.** Common in other storage
  systems, but it collapses all migrations into one number and makes authors maintain it by
  hand. The per-migration kind is finer and is checked by the lint.
- **Compare the previous release's queries against the new schema statically.** sqlx's
  compile-time checks are not used in this repository, and running the real release finds what
  a static comparison would miss.
- **Run the previous release in CI from source** (check out the tag and build it). Slower and
  not what administrators run; the published archives are signed and attested.
