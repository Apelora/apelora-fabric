// SPDX-License-Identifier: AGPL-3.0-only
//! Who changes the schema, and what a program does with a schema it was not built for
//! (ADR 0023).
//!
//! - [`migrate`] applies the pending migrations. Only `apelora-control-plane migrate` calls it,
//!   connected as the role that owns the database. With a service role named, it then grants
//!   that role what the services need and nothing more ([`grant_service_role`]). A new
//!   installation starts with the policy of [`crate::first_policy`].
//! - [`prepare`] runs when a service or a command line tool connects. A schema that a migration
//!   left half applied is always refused, and so is a schema newer than this build, unless every
//!   newer migration only expanded it or removed only what this build no longer uses
//!   ([`Change`], ADR 0025). A schema older than this build is brought up to date only when the
//!   caller asks for [`OnConnect::Migrate`] (the services while [`MIGRATE_ON_START`] is on) and
//!   the role may change the schema; otherwise it is refused with the command to run. Then every
//!   table must be readable and writable by the role, so a forgotten grant stops the service at
//!   start, not at its first write.
//! - [`watch`] runs while a service runs, and resolves when the schema has become one
//!   [`prepare`] would refuse, so the service stops instead of running old queries on it.
//!
//! **Expand, then contract (ADR 0025).** Every migration after [`RULE_BASELINE`] says in its
//! file name what it does to the programs of earlier releases: `<n>_expand_<what>.sql` only adds
//! (a program built before it runs on the schema unchanged), `<n>_contract_after_<m>_<what>.sql`
//! removes or narrows what programs built with migration `m` or later no longer use. sqlx keeps
//! the name in `_sqlx_migrations.description`, so a program that does not know a migration
//! still reads what it does.

use std::collections::BTreeMap;
use std::time::Duration;

use sqlx::PgPool;
use sqlx::Row;

use crate::{MIGRATOR, Result, StoreError};

/// Migrations up to this number were written before the expand-then-contract rule (ADR 0025)
/// and say nothing about it in their names. Every later one does, and every program that can
/// run on a newer schema knows all of these.
pub const RULE_BASELINE: i64 = 40;

/// What a migration does to the programs of earlier releases (ADR 0025), declared in its file
/// name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    /// `<n>_expand_<what>.sql`: only adds (a table, a column that may be empty or has a default,
    /// an index, a wider check). A program built before it runs on the schema unchanged.
    Expand,
    /// `<n>_contract_after_<m>_<what>.sql`: removes or narrows what programs built with migration
    /// `after` or later no longer use. Older programs refuse the schema. `after` equal to the
    /// migration's own number means every earlier program refuses it.
    Contract { after: i64 },
}

impl Change {
    /// What a migration's description declares: sqlx's description is the file name after the
    /// number, without `.sql`, with `_` as spaces. `None` when it declares nothing, or names no
    /// change after the kind.
    pub fn of(description: &str) -> Option<Change> {
        let words: Vec<&str> = description.split_whitespace().collect();
        match words.as_slice() {
            ["expand", _, ..] => Some(Change::Expand),
            ["contract", "after", n, _, ..] => {
                n.parse().ok().map(|after| Change::Contract { after })
            }
            _ => None,
        }
    }

    /// Whether a program whose newest migration is `known` may run on a schema with this one.
    pub fn allows(self, known: i64) -> bool {
        match self {
            Change::Expand => true,
            Change::Contract { after } => after <= known,
        }
    }
}

/// How often a running service looks at the schema again ([`watch`]).
pub const WATCH_EVERY: Duration = Duration::from_secs(15);

/// `0` stops the services from applying schema changes when they start; `apelora-control-plane
/// migrate` does it instead. `1` is the default for now (deprecated; see [`on_start`]).
pub const MIGRATE_ON_START: &str = "APELORA_DATABASE_MIGRATE_ON_START";

/// The role `migrate` grants the services' privileges to (it is the user in the services'
/// `DATABASE_URL`).
pub const SERVICE_ROLE: &str = "APELORA_DATABASE_SERVICE_ROLE";

/// What [`prepare`] does with a schema older than this build.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnConnect {
    /// Apply the pending migrations, if the role may change the schema.
    Migrate,
    /// Refuse, naming `apelora-control-plane migrate`.
    Check,
}

/// The services' choice, read from [`MIGRATE_ON_START`]. The second value is `true` when the
/// setting is not set, so the caller logs the deprecation warning.
pub fn on_start(
    get: impl Fn(&str) -> Option<String>,
) -> std::result::Result<(OnConnect, bool), String> {
    match get(MIGRATE_ON_START).as_deref().map(str::trim) {
        None | Some("") => Ok((OnConnect::Migrate, true)),
        Some("1" | "true" | "yes") => Ok((OnConnect::Migrate, false)),
        Some("0" | "false" | "no") => Ok((OnConnect::Check, false)),
        Some(other) => Err(format!(
            "{MIGRATE_ON_START} must be 0 (apelora-control-plane migrate changes the schema) or 1 (the services change it when they start); got {other:?}"
        )),
    }
}

/// The warning a service logs at every start while [`MIGRATE_ON_START`] is not set.
pub const DEPRECATED_DEFAULT: &str = "APELORA_DATABASE_MIGRATE_ON_START is not set, so this service applies schema changes when it starts. That default is deprecated and becomes 0 in the first beta: run `apelora-control-plane migrate` as the database owner when you upgrade, connect the services with a role that cannot change the schema, and set APELORA_DATABASE_MIGRATE_ON_START=0 (docs/guides/installing-apelora.md, Upgrading Apelora)";

/// The schema compared with the migrations this build carries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    /// Every migration this build has is applied, and nothing else.
    Current { version: i64 },
    /// Migrations this build has are not applied yet. `applied` is the newest applied one
    /// (`None`: an empty database).
    Behind {
        applied: Option<i64>,
        pending: Vec<i64>,
    },
    /// The database has migrations this build does not know, and each of them only expanded
    /// the schema or removed only what this build no longer uses ([`Change`]): a newer release
    /// applied them, and this program runs on the schema. `version` is this build's newest.
    Compatible { version: i64, newer: Vec<i64> },
    /// The database has migrations this build does not know, and `blocking` (some or all of
    /// them) may change or remove what it uses: a newer release applied them.
    Ahead {
        unknown: Vec<i64>,
        known: i64,
        blocking: Vec<i64>,
    },
    /// A migration failed part way, or an applied one differs from this build's copy.
    Damaged(String),
}

/// The newest migration this build carries.
pub fn latest() -> i64 {
    MIGRATOR.iter().map(|m| m.version).max().unwrap_or(0)
}

/// Reads `_sqlx_migrations` and compares it with [`MIGRATOR`]. Changes nothing.
pub async fn status(pool: &PgPool) -> Result<Status> {
    let exists: bool =
        sqlx::query_scalar("SELECT to_regclass('public._sqlx_migrations') IS NOT NULL")
            .fetch_one(pool)
            .await?;
    if exists
        && !sqlx::query_scalar::<_, bool>(
            "SELECT has_table_privilege('_sqlx_migrations', 'SELECT')",
        )
        .fetch_one(pool)
        .await?
    {
        return Err(not_granted(pool, &["_sqlx_migrations".to_owned()]).await?);
    }
    let rows = if exists {
        sqlx::query(
            "SELECT version, description, success, checksum FROM _sqlx_migrations ORDER BY version",
        )
        .fetch_all(pool)
        .await?
    } else {
        Vec::new()
    };
    // version → (checksum, description)
    let mut applied = BTreeMap::new();
    for row in rows {
        let version: i64 = row.try_get("version")?;
        if !row.try_get::<bool, _>("success")? {
            return Ok(Status::Damaged(format!(
                "migration {version} failed part way and is recorded as not successful. Restore the backup taken before the upgrade (docs/runbooks/apelora-database-backup.md)"
            )));
        }
        applied.insert(
            version,
            (
                row.try_get::<Vec<u8>, _>("checksum")?,
                row.try_get::<String, _>("description")?,
            ),
        );
    }
    let known: BTreeMap<i64, &[u8]> = MIGRATOR
        .iter()
        .filter(|m| !m.migration_type.is_down_migration())
        .map(|m| (m.version, &*m.checksum))
        .collect();
    let newest = latest();
    let unknown: Vec<i64> = applied
        .keys()
        .filter(|v| !known.contains_key(v))
        .copied()
        .collect();
    let blocking: Vec<i64> = unknown
        .iter()
        .filter(|v| !allows(&applied[*v].1, newest))
        .copied()
        .collect();
    if !blocking.is_empty() {
        return Ok(Status::Ahead {
            unknown,
            known: newest,
            blocking,
        });
    }
    if let Some((version, _)) = applied
        .iter()
        .find(|(v, (sum, _))| known.get(v).is_some_and(|k| k != &sum.as_slice()))
    {
        return Ok(Status::Damaged(format!(
            "migration {version} in the database differs from the copy in this program (apelora {}). The database was migrated by a different build of this release: install the build that migrated it, or restore the backup taken before the upgrade",
            apelora_domain::VERSION
        )));
    }
    let pending: Vec<i64> = known
        .keys()
        .filter(|v| !applied.contains_key(v))
        .copied()
        .collect();
    match (pending.is_empty(), unknown.is_empty()) {
        (true, true) => Ok(Status::Current { version: newest }),
        (true, false) => Ok(Status::Compatible {
            version: newest,
            newer: unknown,
        }),
        (false, true) => Ok(Status::Behind {
            applied: applied.keys().next_back().copied(),
            pending,
        }),
        // Newer migrations applied over a gap: never filled in under them.
        (false, false) => Ok(Status::Damaged(format!(
            "the database has migration(s) {} from a newer release but lacks migration(s) {} of this program: it was migrated by a build without them. Run the release that migrated it, or restore the backup taken before the upgrade",
            numbers(&unknown),
            numbers(&pending)
        ))),
    }
}

fn numbers(versions: &[i64]) -> String {
    versions
        .iter()
        .map(i64::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

const RUN_MIGRATE: &str = "Run `apelora-control-plane migrate` as the database owner first (docs/guides/installing-apelora.md, Upgrading Apelora)";

fn behind(applied: Option<i64>, pending: &[i64], why: &str) -> StoreError {
    let first = pending.first().copied().unwrap_or_default();
    let last = pending.last().copied().unwrap_or_default();
    let what = match applied {
        None => "the database has no Apelora schema yet".to_owned(),
        Some(v) if first == last => format!(
            "the database's schema is older than this program needs: it is at migration {v}, and migration {last} is not applied"
        ),
        Some(v) => format!(
            "the database's schema is older than this program needs: it is at migration {v}, and {} migrations from {first} to {last} are not applied",
            pending.len()
        ),
    };
    StoreError::Schema(format!("{what}{why}. {RUN_MIGRATE}"))
}

fn ahead(unknown: &[i64], known: i64, blocking: &[i64]) -> StoreError {
    let which = if blocking == unknown {
        String::new()
    } else {
        format!(
            " Of those, {} may change or remove what this program uses; the others only add to the schema (ADR 0025).",
            numbers(blocking)
        )
    };
    StoreError::Schema(format!(
        "the database's schema is newer than this program: it has migration(s) {}, and apelora {} knows migrations up to {known}.{which} A newer release upgraded this database. Run that release, or restore the backup taken before the upgrade (docs/guides/installing-apelora.md, Upgrading Apelora)",
        numbers(unknown),
        apelora_domain::VERSION
    ))
}

/// What a service logs at start, and `token` and `identity` print, on a schema that a newer
/// release only expanded ([`Status::Compatible`]).
pub fn compatible_note(newer: &[i64], version: i64) -> String {
    format!(
        "the database's schema is newer than this program: migration(s) {} from a newer release only add to it or remove what this program no longer uses (ADR 0025), so apelora {} (migrations up to {version}) runs on it. Upgrade this program to the release that applied them",
        numbers(newer),
        apelora_domain::VERSION
    )
}

/// Whether the connected role may create tables in the schema (the owner may; the services'
/// least-privilege role may not).
async fn may_change_schema(pool: &PgPool) -> Result<bool> {
    Ok(
        sqlx::query_scalar("SELECT has_schema_privilege(current_user, 'public', 'CREATE')")
            .fetch_one(pool)
            .await?,
    )
}

/// What a service or a command line tool does when it connects; see the module documentation.
pub async fn prepare(pool: &PgPool, on: OnConnect) -> Result<()> {
    match status(pool).await? {
        Status::Current { .. } | Status::Compatible { .. } => {}
        Status::Ahead {
            unknown,
            known,
            blocking,
        } => return Err(ahead(&unknown, known, &blocking)),
        Status::Damaged(why) => return Err(StoreError::Schema(why)),
        Status::Behind { applied, pending } => match on {
            OnConnect::Check => return Err(behind(applied, &pending, "")),
            OnConnect::Migrate if !may_change_schema(pool).await? => {
                return Err(behind(
                    applied,
                    &pending,
                    ", and this service's database role may not change the schema",
                ));
            }
            OnConnect::Migrate => migrate_without_limit(pool).await?,
        },
    }
    check_privileges(pool).await?;
    // Not only after migrating: a service that stopped in between makes up for it.
    if on == OnConnect::Migrate {
        crate::first_policy::save(pool).await?;
    }
    Ok(())
}

/// The note a program logs after connecting when a newer release only expanded the schema
/// ([`Status::Compatible`]); `None` otherwise.
pub async fn newer_note(pool: &PgPool) -> Result<Option<String>> {
    Ok(match status(pool).await? {
        Status::Compatible { newer, version } => Some(compatible_note(&newer, version)),
        _ => None,
    })
}

/// Resolves, with the refusal [`prepare`] would give at start, once the schema has become one
/// this program cannot use: a newer release changed or removed what it uses, a migration failed
/// part way, the database was put back to an older schema, or the role lost its right to read
/// the schema's version. Looks every `every`. A check that fails for another reason (the
/// database is unreachable for a moment) is not a schema change: the next one decides.
pub async fn watch(pool: &PgPool, every: Duration) -> StoreError {
    loop {
        tokio::time::sleep(every).await;
        match status(pool).await {
            Ok(Status::Current { .. } | Status::Compatible { .. }) => {}
            Ok(Status::Ahead {
                unknown,
                known,
                blocking,
            }) => return ahead(&unknown, known, &blocking),
            Ok(Status::Behind { applied, pending }) => {
                return behind(
                    applied,
                    &pending,
                    " (the database was put back to an older schema while this program ran)",
                );
            }
            Ok(Status::Damaged(why)) => return StoreError::Schema(why),
            Err(e @ StoreError::Schema(_)) => return e,
            Err(_) => {}
        }
    }
}

/// Applies the pending migrations at start on a connection of their own, with the services'
/// statement limit off: a schema change is never cut off part way (`pool` module). The
/// connection is closed afterwards, not given back to the pool without its limit.
async fn migrate_without_limit(pool: &PgPool) -> Result<()> {
    let mut conn = pool.acquire().await?;
    let ran = async {
        sqlx::query("SET statement_timeout = 0")
            .execute(&mut *conn)
            .await?;
        MIGRATOR.run(&mut *conn).await?;
        Ok::<_, StoreError>(())
    }
    .await;
    let closed = conn.close().await;
    ran?;
    Ok(closed?)
}

/// Refuses a role that cannot read and write every table, naming the tables.
async fn check_privileges(pool: &PgPool) -> Result<()> {
    let missing: Vec<String> = sqlx::query_scalar(
        "SELECT c.relname::text FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
         WHERE n.nspname = 'public' AND c.relkind IN ('r', 'p') AND c.relname <> '_sqlx_migrations'
           AND NOT (has_table_privilege(c.oid, 'SELECT') AND has_table_privilege(c.oid, 'INSERT'))
         ORDER BY 1",
    )
    .fetch_all(pool)
    .await?;
    if missing.is_empty() {
        return Ok(());
    }
    Err(not_granted(pool, &missing).await?)
}

/// The refusal for a role that lacks the services' privileges on `missing`.
async fn not_granted(pool: &PgPool, missing: &[String]) -> Result<StoreError> {
    let role: String = sqlx::query_scalar("SELECT current_user::text")
        .fetch_one(pool)
        .await?;
    let shown = missing
        .iter()
        .take(5)
        .cloned()
        .collect::<Vec<_>>()
        .join(", ");
    let more = if missing.len() > 5 {
        format!(" and {} more", missing.len() - 5)
    } else {
        String::new()
    };
    Ok(StoreError::Schema(format!(
        "the database role {role} cannot read and write the table(s) {shown}{more}. Run `apelora-control-plane migrate` as the database owner with {SERVICE_ROLE}={role}, which grants them"
    )))
}

/// What [`migrate`] would do, read without changing anything.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Planned {
    /// The migrations it would apply, oldest first.
    pub pending: Vec<i64>,
    /// Whether the release that made the schema what it is now still runs on it afterwards
    /// (ADR 0025), so an upgrade can be undone without restoring the database.
    pub previous_release_runs: bool,
}

/// Compares the schema with this build for `migrate --plan`. Refuses what [`migrate`] refuses.
pub async fn plan(pool: &PgPool) -> Result<Planned> {
    match status(pool).await? {
        Status::Current { .. } | Status::Compatible { .. } => Ok(Planned {
            pending: Vec::new(),
            previous_release_runs: true,
        }),
        Status::Behind { applied, pending } => Ok(Planned {
            previous_release_runs: applied.is_none_or(|known| {
                MIGRATOR
                    .iter()
                    .filter(|m| pending.contains(&m.version))
                    .all(|m| allows(&m.description, known))
            }),
            pending,
        }),
        Status::Ahead {
            unknown,
            known,
            blocking,
        } => Err(ahead(&unknown, known, &blocking)),
        Status::Damaged(why) => Err(StoreError::Schema(why)),
    }
}

/// Whether a program whose newest migration is `known` runs on a schema with the migration
/// described so. One that does not say (before the rule) counts as breaking.
fn allows(description: &str, known: i64) -> bool {
    Change::of(description).is_some_and(|c| c.allows(known))
}

/// What [`migrate`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Migrated {
    /// The migrations applied by this run, oldest first; empty when the schema was current.
    pub applied: Vec<i64>,
    /// The newest migration now applied.
    pub version: i64,
    /// The role the services' privileges were granted to, if one was named.
    pub granted: Option<String>,
    /// This is a new installation, and it got the policy of [`crate::first_policy`].
    pub first_policy: bool,
}

/// Applies the pending migrations (under sqlx's advisory lock, so two runs at once are safe),
/// then grants `service_role` the services' privileges. Running it again changes nothing and
/// grants again. Refuses a schema newer than this build or a damaged one, and checks the role
/// before any migration runs.
pub async fn migrate(pool: &PgPool, service_role: Option<&str>) -> Result<Migrated> {
    if let Some(role) = service_role {
        check_service_role(pool, role).await?;
    }
    let applied = match status(pool).await? {
        Status::Current { .. } => Vec::new(),
        Status::Behind { pending, .. } => {
            if !may_change_schema(pool).await? {
                let role: String = sqlx::query_scalar("SELECT current_user::text")
                    .fetch_one(pool)
                    .await?;
                return Err(StoreError::Schema(format!(
                    "the database role {role} may not create tables, so it cannot apply the {} pending migration(s). Run migrate with the DATABASE_URL of the role that owns the database",
                    pending.len()
                )));
            }
            MIGRATOR.run(pool).await?;
            pending
        }
        Status::Ahead {
            unknown,
            known,
            blocking,
        } => return Err(ahead(&unknown, known, &blocking)),
        // The services of this release may run on it, but its grants are the newer release's
        // to make: an older list could give the services more than that release allows.
        Status::Compatible { newer, version } => {
            return Err(StoreError::Schema(format!(
                "the database's schema is newer than this program: it has migration(s) {}, and apelora {} knows migrations up to {version}. This release's services run on it, but its migrate changes nothing there: run migrate from the release that applied them (docs/guides/installing-apelora.md, Upgrading Apelora)",
                numbers(&newer),
                apelora_domain::VERSION
            )));
        }
        Status::Damaged(why) => return Err(StoreError::Schema(why)),
    };
    let first_policy = crate::first_policy::save(pool).await?;
    if let Some(role) = service_role {
        grant_service_role(pool, role).await?;
    }
    Ok(Migrated {
        applied,
        version: latest(),
        granted: service_role.map(str::to_owned),
        first_policy,
    })
}

/// A role name `migrate` accepts: what `CREATE ROLE` takes without quotes.
fn valid_role_name(role: &str) -> bool {
    let mut chars = role.chars();
    role.len() <= 63
        && chars
            .next()
            .is_some_and(|c| c.is_ascii_lowercase() || c == '_')
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

/// The service role must exist, must not be the connected role, a superuser, or able to act as
/// the connected role (a member of it would hold the owner's rights, and the grants would mean
/// nothing).
async fn check_service_role(pool: &PgPool, role: &str) -> Result<()> {
    if !valid_role_name(role) {
        return Err(StoreError::Schema(format!(
            "{SERVICE_ROLE} must be a PostgreSQL role name of lowercase letters, digits and _ (at most 63); got {role:?}"
        )));
    }
    let row = sqlx::query(
        "SELECT r.rolsuper, r.rolname = current_user AS is_me,
                pg_has_role(r.oid, (SELECT oid FROM pg_roles WHERE rolname = current_user), 'MEMBER') AS acts_as_me
         FROM pg_roles r WHERE r.rolname = $1",
    )
    .bind(role)
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else {
        return Err(StoreError::Schema(format!(
            "the role {role} does not exist. Create it as the PostgreSQL superuser first (docs/guides/installing-apelora.md, step 2)"
        )));
    };
    if row.try_get::<bool, _>("is_me")? {
        return Err(StoreError::Schema(format!(
            "{SERVICE_ROLE} names {role}, the role migrate is connected as. The services need a role of their own that does not own the database"
        )));
    }
    if row.try_get::<bool, _>("rolsuper")? || row.try_get::<bool, _>("acts_as_me")? {
        return Err(StoreError::Schema(format!(
            "the role {role} is a superuser or a member of the database owner's role, so it could change the schema and the audit trail. Give the services a plain login role"
        )));
    }
    Ok(())
}

/// The services' privileges, given to `role` (`%2$I`) in this database (`%1$I`). Each run
/// grants and revokes the whole set again, so tables added by new migrations are covered, and a
/// privilege granted by hand that the services must not have is taken back.
const GRANTS: &[&str] = &[
    "GRANT CONNECT ON DATABASE %1$I TO %2$I",
    "GRANT USAGE ON SCHEMA public TO %2$I",
    "REVOKE CREATE ON SCHEMA public FROM %2$I",
    "GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA public TO %2$I",
    "REVOKE TRUNCATE, REFERENCES, TRIGGER ON ALL TABLES IN SCHEMA public FROM %2$I",
    // The audit trail is read and appended to, never changed: its triggers refuse changes, and
    // without UPDATE and DELETE the role cannot reach them; without ownership it cannot drop
    // or disable them either.
    "REVOKE UPDATE, DELETE ON audit_events, audit_seals FROM %2$I",
    // The services read the schema's version at start (`prepare`) and never write it.
    "REVOKE INSERT, UPDATE, DELETE ON _sqlx_migrations FROM %2$I",
    "GRANT USAGE, SELECT ON ALL SEQUENCES IN SCHEMA public TO %2$I",
    "REVOKE UPDATE ON ALL SEQUENCES IN SCHEMA public FROM %2$I",
];

/// Grants `role` the services' privileges, in one transaction. The statements are built by
/// PostgreSQL's `format('%I')`, so the names are quoted as identifiers.
pub async fn grant_service_role(pool: &PgPool, role: &str) -> Result<()> {
    if !valid_role_name(role) {
        return Err(StoreError::Schema(format!(
            "{SERVICE_ROLE} must be a PostgreSQL role name of lowercase letters, digits and _; got {role:?}"
        )));
    }
    let mut tx = pool.begin().await?;
    for template in GRANTS {
        let statement: String = sqlx::query_scalar("SELECT format($1, current_database(), $2)")
            .bind(template)
            .bind(role)
            .fetch_one(&mut *tx)
            .await?;
        sqlx::query(&statement).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_setting_is_on_by_default_and_says_so() {
        assert_eq!(on_start(|_| None), Ok((OnConnect::Migrate, true)));
        let set = |v: &'static str| move |_: &str| Some(v.to_owned());
        assert_eq!(on_start(set("1")), Ok((OnConnect::Migrate, false)));
        assert_eq!(on_start(set("0")), Ok((OnConnect::Check, false)));
        assert_eq!(on_start(set(" no ")), Ok((OnConnect::Check, false)));
        let e = on_start(set("maybe")).expect_err("refused");
        assert!(e.contains(MIGRATE_ON_START) && e.contains("maybe"), "{e}");
    }

    #[test]
    fn role_names_are_plain_identifiers() {
        assert!(valid_role_name("apelora_service"));
        assert!(valid_role_name("_svc2"));
        for bad in [
            "",
            "Apelora",
            "2svc",
            "svc;drop",
            "svc\"",
            "a b",
            &"a".repeat(64),
        ] {
            assert!(!valid_role_name(bad), "{bad:?}");
        }
    }

    #[test]
    fn latest_is_the_newest_migration_file() {
        let newest = std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/migrations"))
            .expect("migrations")
            .filter_map(|e| {
                e.ok()?
                    .file_name()
                    .to_str()?
                    .split('_')
                    .next()?
                    .parse::<i64>()
                    .ok()
            })
            .max();
        assert_eq!(Some(latest()), newest);
    }
}
