# ADR 0023 — Schema changes are run by the database owner; the services run with least privilege

Status: **accepted** (2026-12-10, owner's standing instruction: decide by best practice and record it) · Date: 2026-12-10 · Amended by [ADR 0025](0025-schema-changes-expand-then-contract.md) (2026-12-12): a program accepts a newer schema whose unknown migrations only expanded it, and running services watch the schema

## Context

Until now both services applied Apelora's schema changes whenever they connected to PostgreSQL
(`crates/persistence/src/lib.rs`, `MIGRATOR.run`), and so did the command line tools (`token`,
`identity`). Two problems follow (enterprise readiness review, item A7):

- **The audit trail is only as strong as the services' password.** The services' role owns
  every table. The audit table's triggers refuse updates, deletes and truncation (migration
  0022), but the owner can disable or drop a trigger. Anyone holding the services' database
  password can therefore rewrite the audit trail.
- **Upgrades happen by surprise.** Running `token create` from a newer binary, or starting a
  newer worker on one host, upgrades the live database for every other process, and schema
  changes cannot be undone without a restore.

An older binary already refuses a newer schema (sqlx stops at a migration it does not know), but
the message is sqlx's, not one an administrator can act on.

## Decision

1. **Two database roles.** The role that owns the database (`apelora` in the install guide)
   changes the schema and nothing else uses it. The services connect as a separate login role
   (`apelora_service`) that owns nothing.
2. **`apelora-control-plane migrate`** applies the pending migrations, connected as the owner
   (`DATABASE_URL` of the owner), under sqlx's advisory lock, so two runs at once are safe. With
   `--service-role <role>` or `APELORA_DATABASE_SERVICE_ROLE`, it then grants that role the
   services' privileges. Running it again applies nothing and grants again. It refuses a schema
   newer than its build, a migration left half applied, and a service role that is the owner, a
   superuser or a member of the owner's role (which would hold the owner's rights).
3. **The services' privileges** are granted by `migrate`, all of them on every run, so tables
   added by new migrations are covered and a privilege added by hand is taken back:
   `CONNECT` on the database; `USAGE` but not `CREATE` on the schema; `SELECT`, `INSERT`,
   `UPDATE`, `DELETE` on every table, without `TRUNCATE`, `REFERENCES` or `TRIGGER`; on
   `audit_events` only `SELECT` and `INSERT`; on `_sqlx_migrations` only `SELECT`; `USAGE` and
   `SELECT` on sequences. Without ownership the role cannot alter, drop or disable anything.
   The role itself is created once by the PostgreSQL superuser (the install guide's step 2),
   because creating roles needs a right the owner does not have.
4. **Every program checks the schema when it connects** (`apelora_persistence::schema::prepare`):
   - newer than its build: refused, naming the unknown migrations and saying to run the release
     that applied them or restore the backup taken before the upgrade (amended by ADR 0025:
     accepted when every unknown migration only expanded the schema);
   - a migration recorded as failed, or one whose checksum differs from the build's: refused;
   - older than its build: refused with "run `apelora-control-plane migrate` as the database
     owner", unless the service applies schema changes at start (point 6) and its role may;
   - then every table must be readable and writable by the role, or the program refuses to
     start, naming the tables and the `migrate` command that grants them.
5. **The command line tools never change the schema.** `token` and `identity` connect with the
   check of point 4 and nothing more.
6. **Transition: `APELORA_DATABASE_MIGRATE_ON_START`.** `1` keeps the old behaviour: a service
   whose role owns the database applies pending changes when it starts. `0` leaves that to
   `migrate`. The default stays `1` for the alpha releases, and each start logs a deprecation
   warning while the setting is not set. The default becomes `0` in the first beta, together
   with the expand-then-contract rule for schema changes (review item A8). The install guide sets
   up new installations with two roles and `0` from now on, and says how to convert an existing
   one.

### Why the transition keeps the old default for now

- **The protection comes from the role split, not from the setting.** A service connected as
  `apelora_service` cannot change the schema whatever the setting says: `CREATE` is not granted.
  The setting only matters for installations where the services' role owns the database, and
  for those, refusing to start adds nothing to the audit trail's protection.
- **Existing installations must keep starting.** Alpha installations upgrade by following the
  previous release's notes, which have no `migrate` step. With the default turned off at once, a
  binary-only upgrade would stop both services until someone read the log.
- **Development and CI rely on it.** `cargo run`, the end-to-end tests and the lab scripts start
  the services on a database that the same build must bring up to date.
- **The surprise upgrade from a command line tool is closed at once** by point 5, independent of
  the setting.
- A deprecation with a warning at every start and a named release for the change is the usual
  way to change a default that people rely on.

## Consequences

- An installation set up with two roles has an append-only audit trail that holds against the
  services' own credentials. Only the owner's password, kept off the services' hosts, can change
  the schema or its triggers.
- Upgrading gains a step: stop the services, back up, `migrate`, start them
  (`scripts/ops/upgrade.sh` prints it; the install guide and the offline-update runbook list it).
- A restore with `--no-owner --no-acl` (as the restore scripts do) loses the grants. Running
  `migrate` after a restore grants them again; the runbooks say so.
- A forgotten grant stops a service at start with the table names, not at its first write.
- The worker checks the schema when it starts, not before each job. A worker left running on
  another host during an upgrade still uses its old queries on the new schema until it restarts.
  That check, and running the previous release against the new schema in CI, belong to A8.
  (Done by ADR 0025: running services look at the schema every 15 seconds and stop when they can
  no longer use it, and CI runs the previous release on every change's schema.)
- `migrate` reads the owner's credentials from the administrator's environment. The install guide
  keeps them in `/etc/apelora/migrate.env`, `root:root` `0600`, which no unit loads.

## Alternatives

- **Grants in a migration.** A migration runs as the owner, which cannot create roles, and the
  role name would be fixed in a file whose checksum cannot change. Restores without access lists
  would also lose the grants until the next migration.
- **`ALTER DEFAULT PRIVILEGES` for future tables.** Covers new tables but not a restored database,
  and the audit table's narrower grant has to be applied anyway. Granting the whole set on each
  `migrate` covers both.
- **Decide by ownership: migrate whenever the role owns the database.** Implicit, and a newer
  binary with the owner's credentials would still upgrade the database by surprise.
- **Turn the default off now.** The secure end state, but it breaks every existing installation's
  next upgrade for no gain in the audit trail's protection (see above).
- **A separate migration program.** One more artefact to build, sign and install. The control
  plane is already the administrator's command line tool.
