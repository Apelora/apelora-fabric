# Changing the database schema

This page is for anyone who adds a migration to `crates/persistence/migrations`. After it, you can
name the migration so that the previous release keeps running on the new schema, split a change
that removes something across two releases, and read the tests and the CI job that check it.

## Before you start

- A checkout of this repository and the Rust toolchain it pins (`rust-toolchain.toml`).
- A PostgreSQL 18 database for the tests: `docker compose -f infra/dev/compose.yaml up -d`.
- The rule in one sentence: **a release only adds to the schema; it removes something only once
  no supported release still uses it.** This is called *expand, then contract*.

## Why the rule exists

During an upgrade, the database is migrated before every service runs the new release. For a
while the previous release runs on the new schema. If the upgrade goes wrong, the administrator
puts the previous release back, on the same database. Both only work when the previous release
can still read and write the new schema.

Each program checks this itself. When it starts, and every 15 seconds while it runs, it reads
the names of the migrations it does not know from `_sqlx_migrations`. It runs on the schema when
each of them only expanded it. Otherwise it refuses to start, or stops if it is already running.

## Add a migration that only adds

Most changes only add: a new table, a new column, a new index, a looser check.

1. **Take the next free number.** List the folder and add one to the highest number:

   ```sh
   ls crates/persistence/migrations | tail -3
   ```

2. **Name the file `<number>_expand_<what>.sql`.** For example
   `0041_expand_job_priority.sql`. The word `expand` comes right after the number. A word that
   says what changes follows it.
3. **Write only statements that add.** See *What counts as expand* below. A new column must be
   nullable or have a default, because the previous release keeps inserting rows without it.
4. **Make the new release cope with rows the previous release writes.** While both run, the
   previous release writes rows that have only the old columns. Read the new column with a
   fallback, or fill it with a default.
5. **Run the rule's test:**

   ```sh
   cargo test -p apelora-persistence migration_rule
   ```

   You should see `3 passed`. A failure names the migration and the statement that breaks the
   rule.

6. **Run the full Rust checks** (`cargo test --workspace`). The CI job `previous-release` then
   runs the newest published release on your schema (see *How CI checks it*).

## Remove, rename or narrow something

A rename, a type change, a dropped column or a new `NOT NULL` breaks the previous release. Split
the change across two releases.

1. **In the release that needs the change, expand.** Add the new table or column with an expand
   migration. Make the code write both the old and the new place, and read only the new one.
   If existing rows need the new column, fill it in the same migration (a backfill `UPDATE`).
2. **Publish that release.** The previous release still runs on its schema, because nothing it
   uses has gone.
3. **In a later release, contract.** Add a migration named
   `<number>_contract_after_<m>_<what>.sql`. `<m>` is the number of the expand migration from
   step 1: the first migration whose release no longer uses what you remove. For example
   `0047_contract_after_41_drop_jobs_old_priority.sql`.
4. **Remove the code that wrote the old place** in the same change as the contract migration.

A release whose newest migration is `<m>` or later runs on the contracted schema. An older
release refuses it with "may change or remove what this program uses", and the CI job fails if
the newest published release is one of them. When that happens, wait one more release before
contracting.

If a change cannot be split, use `<m>` equal to the migration's own number. Every earlier
release then refuses the schema. Say so in the release notes, because the upgrade must stop every
service first and going back needs the backup.

## If something goes wrong

| What you see | Why | What to do |
|---|---|---|
| `its file name must say what it does to earlier releases` | The migration's name has no `expand_` or `contract_after_<m>_` after its number. | Rename the file. A migration that is already in a published release is never renamed. |
| `an expand migration must not drop a column` (or rename, change a type, …) | The migration is named expand but contains a statement that breaks the previous release. | Move that statement to a later contract migration, or rename this one to a contract if it must happen now. |
| `contract after N must name this migration or an earlier one that exists` | `<m>` is later than the migration itself, or no migration has that number. | Use the number of the expand migration whose release stopped using what you remove. |
| CI job **Previous release on the new schema** fails with `refused the schema` | The newest published release does not accept the schema. A contract names an `<m>` it does not have, or the rule's test missed a breaking statement. | Postpone the contraction, or change the migration so that it only adds. |
| CI job fails with `migration(s) N of vX are no longer in crates/persistence/migrations` | A migration that a release published was removed or renumbered. | Restore it. Published migrations never change; their checksums are checked at every start. |
| CI job fails with `a checksum` or `attestation` | The downloaded release archives could not be verified. | Do not work around it. Re-run the job once; if it fails again, report it as a security issue (`SECURITY.md`). |

## Details

### What counts as expand

| Expand (allowed) | Not expand (needs a contract) |
|---|---|
| `CREATE TABLE`, `CREATE INDEX`, `CREATE VIEW` | `DROP TABLE`, `DROP VIEW`, `DROP TYPE`, `DROP SEQUENCE` |
| `ADD COLUMN` that is nullable or has a `DEFAULT` | `ADD COLUMN … NOT NULL` without a `DEFAULT` |
| `ALTER COLUMN … SET DEFAULT` | `ALTER COLUMN … TYPE`, `SET NOT NULL` |
| `DROP CONSTRAINT` that loosened a check | `DROP COLUMN`, any `RENAME` |
| `UPDATE` that fills a new column | `TRUNCATE`, `DELETE` of rows the previous release reads |
| A new trigger that only adds rows elsewhere | A new `CHECK` or `UNIQUE` that the previous release's writes can break |

The rule's test reads the SQL by keywords and catches the left column's opposites listed in its
messages. It cannot see the meaning of a new check or a `DELETE`; the CI job and your review
catch those.

`DROP NOT NULL` passes the test, and the schema change itself is harmless. But the previous
release reads that column as always present, so the new release must not write an empty value
there until a later release has contracted.

### Where the rule lives in the code

| What | Where |
|---|---|
| The kinds and how a name is read | `Change` in `crates/persistence/src/schema.rs` |
| The last migration written before the rule | `RULE_BASELINE` (40) in the same file |
| The start and running checks | `schema::prepare`, `schema::watch` (every `WATCH_EVERY`, 15 s) |
| The rule's test | `crates/persistence/src/migration_rule_tests.rs` |
| The CI job | `previous-release` in `.github/workflows/ci.yml`, running `scripts/ci/previous-release-schema.sh` |

### How CI checks it

The job `previous-release` runs whenever Rust code changes. It:

1. finds the newest release tag in the history (the same order as the API compatibility check);
2. downloads that release's control plane and worker for Linux, and checks their SHA-256 sums
   and build-provenance attestations;
3. migrates a fresh database with the change's own `apelora-control-plane migrate`, granting a
   least-privilege service role;
4. runs the previous release as that role, with schema changes at start off: `token create`,
   both services until ready, a signed-in API call, a job queued through the API and finished by
   the worker (mock provider), and a clean stop on `SIGTERM`.

Releases up to v0.1.0-alpha.16 were made before the rule and refuse any newer schema. While one of
them is the newest release, the job only checks that it refuses a schema with migrations it does
not know, and says so in a notice.

To run the job on your machine (Linux, with Docker for the PostgreSQL client):

```sh
export DATABASE_URL=postgres://apelora:apelora-dev-only@127.0.0.1:15432/apelora
export APELORA_PG_CLIENT_IMAGE=postgres:18-alpine
cargo build -p apelora-control-plane
bash scripts/ci/previous-release-schema.sh
```

`DATABASE_URL` must name a role that may create roles and databases. The script creates a
database and two roles with random names and drops them when it ends. On macOS, the release's
Linux programs do not run; `--download-only <empty directory>` still fetches and verifies them.

## Before you rely on it

- The rule's test and the running checks are covered by unit and integration tests against
  PostgreSQL 18.
- The CI job runs the real published release. Until a release with the rule is published, it can
  only show that the previous release refuses a newer schema, not that it runs on one.
- The rule's test reads SQL by keywords. It does not prove that a migration is safe; review the
  meaning of every new constraint and every `DELETE`.

## Further reading

- [ADR 0025](../adr/0025-schema-changes-expand-then-contract.md): the decision and the
  alternatives.
- [ADR 0023](../adr/0023-schema-changes-run-by-the-owner-services-run-least-privilege.md): who
  runs `migrate` and what the services' role may do.
- [CI](CI.md): the other jobs.
