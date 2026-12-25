// SPDX-License-Identifier: AGPL-3.0-only
// The owner and service roles (ADR 0023), against a real PostgreSQL (see tests.rs for how to
// run). Each test starts from an empty database, makes a database owner and a service role of
// its own (roles are shared by the whole server, so their names are unique), and removes them
// at the end. The test's own connection is a superuser and stands in for the administrator.

use sqlx::postgres::PgPoolOptions;

use super::schema::{self, OnConnect, Status};
use super::*;

const PASSWORD: &str = "schema-test-only";

struct Roles {
    admin: PgPool,
    owner: PgPool,
    service: PgPool,
    owner_name: String,
    service_name: String,
}

async fn login(admin: &PgPool, role: &str) -> PgPool {
    let options = admin
        .connect_options()
        .as_ref()
        .clone()
        .username(role)
        .password(PASSWORD);
    PgPoolOptions::new()
        .max_connections(2)
        .connect_with(options)
        .await
        .expect("login")
}

/// A database owner (as `CREATE DATABASE … OWNER` makes it) and a plain login role.
async fn roles(admin: PgPool) -> Roles {
    let id = &Uuid::new_v4().simple().to_string()[..12];
    let owner_name = format!("t_owner_{id}");
    let service_name = format!("t_service_{id}");
    for role in [&owner_name, &service_name] {
        sqlx::query(&format!("CREATE ROLE {role} LOGIN PASSWORD '{PASSWORD}'"))
            .execute(&admin)
            .await
            .expect("create role");
    }
    let db: String = sqlx::query_scalar("SELECT current_database()::text")
        .fetch_one(&admin)
        .await
        .expect("database");
    sqlx::query(&format!("ALTER DATABASE \"{db}\" OWNER TO {owner_name}"))
        .execute(&admin)
        .await
        .expect("owner");
    Roles {
        owner: login(&admin, &owner_name).await,
        service: login(&admin, &service_name).await,
        admin,
        owner_name,
        service_name,
    }
}

impl Roles {
    async fn drop(self) {
        self.owner.close().await;
        self.service.close().await;
        let db: String = sqlx::query_scalar("SELECT current_database()::text")
            .fetch_one(&self.admin)
            .await
            .expect("database");
        for sql in [
            format!("ALTER DATABASE \"{db}\" OWNER TO current_user"),
            format!("REASSIGN OWNED BY {} TO current_user", self.owner_name),
            format!("DROP OWNED BY {}, {}", self.owner_name, self.service_name),
            format!("DROP ROLE {}, {}", self.owner_name, self.service_name),
        ] {
            sqlx::query(&sql)
                .execute(&self.admin)
                .await
                .unwrap_or_else(|e| panic!("{sql}: {e}"));
        }
    }
}

fn sqlstate(e: &sqlx::Error) -> String {
    match e {
        sqlx::Error::Database(d) => d.code().map(|c| c.into_owned()).unwrap_or_default(),
        other => format!("{other}"),
    }
}

async fn has_migrations_table(pool: &PgPool) -> bool {
    sqlx::query_scalar("SELECT to_regclass('public._sqlx_migrations') IS NOT NULL")
        .fetch_one(pool)
        .await
        .expect("regclass")
}

#[sqlx::test(migrations = false)]
async fn migrate_applies_every_migration_once_and_a_second_run_changes_nothing(pool: PgPool) {
    let r = roles(pool).await;
    let all = MIGRATOR.iter().count();

    let first = schema::migrate(&r.owner, Some(&r.service_name))
        .await
        .expect("first run");
    assert_eq!(first.applied.len(), all);
    assert_eq!(first.version, schema::latest());
    assert_eq!(first.granted.as_deref(), Some(r.service_name.as_str()));
    assert!(first.first_policy);

    let second = schema::migrate(&r.owner, Some(&r.service_name))
        .await
        .expect("second run");
    assert!(second.applied.is_empty(), "{second:?}");
    assert!(!second.first_policy);
    assert_eq!(second.version, schema::latest());
    assert_eq!(
        schema::status(&r.owner).await.expect("status"),
        Status::Current {
            version: schema::latest()
        }
    );
    // The services start against it with migrations at start off, and a tool connects.
    schema::prepare(&r.service, OnConnect::Check)
        .await
        .expect("service starts");
    r.drop().await;
}

#[sqlx::test(migrations = false)]
async fn the_service_role_cannot_change_the_audit_trail_or_the_schema(pool: PgPool) {
    let r = roles(pool).await;
    schema::migrate(&r.owner, Some(&r.service_name))
        .await
        .expect("migrate");
    let svc = &r.service;

    // What the services do: write and read their tables, append to the audit trail.
    let app = create_application(svc, "shop").await.expect("insert");
    sqlx::query("UPDATE applications SET name = 'shop-2' WHERE id = $1")
        .bind(app.id)
        .execute(svc)
        .await
        .expect("update");
    sqlx::query("INSERT INTO audit_events (actor, action, target) VALUES ('t', 'test.run', 'x')")
        .execute(svc)
        .await
        .expect("append an audit row");
    let rows: i64 =
        sqlx::query_scalar("SELECT count(*) FROM audit_events WHERE action = 'test.run'")
            .fetch_one(svc)
            .await
            .expect("read the audit trail");
    assert_eq!(rows, 1);
    // The worker seals the trail and records its check with these rights.
    sqlx::query("INSERT INTO audit_seals (id, last_event, events, digest) VALUES (1, 1, 1, repeat('0', 64))")
        .execute(svc)
        .await
        .expect("add a seal");
    let found = crate::audit_seals::verify(svc, None).await.expect("verify");
    assert!(found.problem.is_some(), "the made-up digest does not match");
    for _ in 0..2 {
        crate::audit_seals::record_check(svc, &found)
            .await
            .expect("record the check");
    }
    sqlx::query("DELETE FROM applications WHERE id = $1")
        .bind(app.id)
        .execute(svc)
        .await
        .expect("delete");

    // What they cannot: each is refused for want of the privilege (42501), before any trigger.
    for sql in [
        "UPDATE audit_events SET actor = 'someone-else'",
        "DELETE FROM audit_events",
        "TRUNCATE audit_events",
        "ALTER TABLE audit_events DISABLE TRIGGER audit_events_no_change",
        "DROP TRIGGER audit_events_no_change ON audit_events",
        "DROP TABLE audit_events",
        "UPDATE audit_seals SET digest = repeat('0', 64)",
        "DELETE FROM audit_seals",
        "TRUNCATE audit_seals",
        "CREATE TABLE planted (x int)",
        "ALTER TABLE jobs ADD COLUMN planted int",
        "INSERT INTO _sqlx_migrations (version, description, success, checksum, execution_time) VALUES (999999, 'planted', true, '\\x00', 0)",
        "DELETE FROM _sqlx_migrations",
        "TRUNCATE applications",
    ] {
        let e = sqlx::query(sql)
            .execute(svc)
            .await
            .expect_err(&format!("refused: {sql}"));
        assert_eq!(sqlstate(&e), "42501", "{sql}: {e}");
    }
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM audit_events WHERE action = 'test.run'")
            .fetch_one(svc)
            .await
            .expect("count"),
        1
    );
    r.drop().await;
}

#[sqlx::test(migrations = false)]
async fn a_schema_newer_than_this_build_is_refused_by_services_tools_and_migrate(pool: PgPool) {
    let r = roles(pool).await;
    schema::migrate(&r.owner, Some(&r.service_name))
        .await
        .expect("migrate");
    let newer = schema::latest() + 1;
    sqlx::query(
        "INSERT INTO _sqlx_migrations (version, description, success, checksum, execution_time)
         VALUES ($1, 'from a newer release', true, '\\x00', 0)",
    )
    .bind(newer)
    .execute(&r.admin)
    .await
    .expect("a newer release's migration");

    for (pool, on) in [
        (&r.service, OnConnect::Migrate),
        (&r.service, OnConnect::Check),
        (&r.owner, OnConnect::Migrate),
    ] {
        let e = schema::prepare(pool, on).await.expect_err("newer schema");
        let text = e.to_string();
        assert!(matches!(e, StoreError::Schema(_)), "{e:?}");
        assert!(
            text.contains("newer than this program") && text.contains(&newer.to_string()),
            "{text}"
        );
    }
    let e = schema::migrate(&r.owner, None).await.expect_err("migrate");
    assert!(e.to_string().contains("newer than this program"), "{e}");
    r.drop().await;
}

#[sqlx::test(migrations = false)]
async fn an_older_schema_is_applied_only_by_a_role_that_may_and_never_by_a_tool(pool: PgPool) {
    let r = roles(pool).await;

    // A command line tool never migrates, whoever it connects as.
    for pool in [&r.service, &r.owner] {
        let e = schema::prepare(pool, OnConnect::Check)
            .await
            .expect_err("empty database");
        let text = e.to_string();
        assert!(
            text.contains("no Apelora schema yet")
                && text.contains("apelora-control-plane migrate"),
            "{text}"
        );
        assert!(!has_migrations_table(&r.admin).await, "nothing was created");
    }

    // A service with migrations at start on, connected as the least-privilege role: refused
    // with the command to run, not a permission error.
    let e = schema::prepare(&r.service, OnConnect::Migrate)
        .await
        .expect_err("service role");
    let text = e.to_string();
    assert!(
        text.contains("may not change the schema")
            && text.contains("apelora-control-plane migrate"),
        "{text}"
    );
    assert!(!has_migrations_table(&r.admin).await);

    // An installation where the services' role owns the database keeps working.
    schema::prepare(&r.owner, OnConnect::Migrate)
        .await
        .expect("owner migrates at start");
    assert!(matches!(
        schema::status(&r.owner).await.expect("status"),
        Status::Current { .. }
    ));

    // One release behind: the message names where the database is.
    let latest = schema::latest();
    sqlx::query("DELETE FROM _sqlx_migrations WHERE version = $1")
        .bind(latest)
        .execute(&r.admin)
        .await
        .expect("forget the newest");
    let e = schema::prepare(&r.owner, OnConnect::Check)
        .await
        .expect_err("behind");
    let text = e.to_string();
    let previous = MIGRATOR
        .iter()
        .map(|m| m.version)
        .filter(|v| *v < latest)
        .max()
        .expect("an earlier migration");
    assert!(
        text.contains(&format!("at migration {previous}"))
            && text.contains(&format!("migration {latest} is not applied")),
        "{text}"
    );
    r.drop().await;
}

#[sqlx::test(migrations = false)]
async fn a_service_role_without_grants_is_refused_at_start(pool: PgPool) {
    let r = roles(pool).await;
    schema::migrate(&r.owner, None).await.expect("migrate");
    let e = schema::prepare(&r.service, OnConnect::Check)
        .await
        .expect_err("no grants");
    let text = e.to_string();
    assert!(
        text.contains(&r.service_name) && text.contains(schema::SERVICE_ROLE),
        "{text}"
    );

    schema::migrate(&r.owner, Some(&r.service_name))
        .await
        .expect("grant");
    schema::prepare(&r.service, OnConnect::Check)
        .await
        .expect("granted");
    r.drop().await;
}

#[sqlx::test(migrations = false)]
async fn migrate_refuses_a_service_role_that_could_act_as_the_owner(pool: PgPool) {
    let r = roles(pool).await;

    // The service role cannot run migrate itself.
    let e = schema::migrate(&r.service, None)
        .await
        .expect_err("not the owner");
    assert!(e.to_string().contains("may not create tables"), "{e}");

    for (role, expect) in [
        ("t_no_such_role_here", "does not exist"),
        (r.owner_name.as_str(), "the role migrate is connected as"),
        ("Bad-Name", "lowercase letters"),
    ] {
        let e = schema::migrate(&r.owner, Some(role)).await.expect_err(role);
        assert!(e.to_string().contains(expect), "{role}: {e}");
    }
    sqlx::query(&format!("GRANT {} TO {}", r.owner_name, r.service_name))
        .execute(&r.admin)
        .await
        .expect("membership");
    let e = schema::migrate(&r.owner, Some(&r.service_name))
        .await
        .expect_err("member of the owner");
    assert!(
        e.to_string().contains("member of the database owner"),
        "{e}"
    );
    assert!(
        !has_migrations_table(&r.admin).await,
        "the role is checked before any migration runs"
    );
    sqlx::query(&format!("REVOKE {} FROM {}", r.owner_name, r.service_name))
        .execute(&r.admin)
        .await
        .expect("revoke");
    r.drop().await;
}

/// Records a migration from a newer release, as its `migrate` would (ADR 0025): sqlx writes the
/// file name after the number as the description, with `_` as spaces.
async fn newer_migration(admin: &PgPool, version: i64, description: &str) {
    sqlx::query(
        "INSERT INTO _sqlx_migrations (version, description, success, checksum, execution_time)
         VALUES ($1, $2, true, '\\x00', 0)",
    )
    .bind(version)
    .bind(description)
    .execute(admin)
    .await
    .expect("a newer release's migration");
}

#[sqlx::test(migrations = false)]
async fn a_schema_that_a_newer_release_only_expanded_is_used_by_services_and_tools(pool: PgPool) {
    let r = roles(pool).await;
    schema::migrate(&r.owner, Some(&r.service_name))
        .await
        .expect("migrate");
    let latest = schema::latest();
    newer_migration(&r.admin, latest + 1, "expand add job priority").await;
    // A contract that removes only what programs with this build's newest migration no longer
    // use: this build is one of them.
    newer_migration(
        &r.admin,
        latest + 2,
        &format!("contract after {latest} drop the old column"),
    )
    .await;

    for (pool, on) in [
        (&r.service, OnConnect::Check),
        (&r.service, OnConnect::Migrate),
        (&r.owner, OnConnect::Migrate),
    ] {
        schema::prepare(pool, on)
            .await
            .expect("an expanded schema is accepted");
    }
    assert_eq!(
        schema::status(&r.service).await.expect("status"),
        Status::Compatible {
            version: latest,
            newer: vec![latest + 1, latest + 2],
        }
    );
    let note = schema::newer_note(&r.service)
        .await
        .expect("note")
        .expect("a newer schema is noted");
    assert!(
        note.contains(&format!("{}, {}", latest + 1, latest + 2)) && note.contains("ADR 0025"),
        "{note}"
    );

    // This release's migrate leaves a newer release's schema and grants alone.
    let e = schema::migrate(&r.owner, Some(&r.service_name))
        .await
        .expect_err("migrate");
    assert!(
        e.to_string().contains("newer than this program")
            && e.to_string().contains("release that applied them"),
        "{e}"
    );
    r.drop().await;
}

#[sqlx::test(migrations = false)]
async fn a_newer_schema_that_removed_what_this_build_uses_is_refused_naming_the_migration(
    pool: PgPool,
) {
    let r = roles(pool).await;
    schema::migrate(&r.owner, Some(&r.service_name))
        .await
        .expect("migrate");
    let latest = schema::latest();
    newer_migration(&r.admin, latest + 1, "expand add the new column").await;
    // Removes what programs before migration latest + 1 still use: this build is one of them.
    newer_migration(
        &r.admin,
        latest + 2,
        &format!("contract after {} drop the old column", latest + 1),
    )
    .await;
    assert_eq!(
        schema::status(&r.service).await.expect("status"),
        Status::Ahead {
            unknown: vec![latest + 1, latest + 2],
            known: latest,
            blocking: vec![latest + 2],
        }
    );
    for on in [OnConnect::Check, OnConnect::Migrate] {
        let text = schema::prepare(&r.service, on)
            .await
            .expect_err("refused")
            .to_string();
        assert!(
            text.contains("newer than this program")
                && text.contains(&format!("Of those, {} may change", latest + 2)),
            "{text}"
        );
    }
    assert_eq!(schema::newer_note(&r.service).await.expect("note"), None);
    r.drop().await;
}

#[sqlx::test(migrations = false)]
async fn newer_migrations_over_a_missing_one_of_this_build_are_refused(pool: PgPool) {
    let r = roles(pool).await;
    schema::migrate(&r.owner, Some(&r.service_name))
        .await
        .expect("migrate");
    let latest = schema::latest();
    sqlx::query("DELETE FROM _sqlx_migrations WHERE version = $1")
        .bind(latest)
        .execute(&r.admin)
        .await
        .expect("forget the newest");
    newer_migration(&r.admin, latest + 1, "expand add job priority").await;
    let text = schema::prepare(&r.owner, OnConnect::Migrate)
        .await
        .expect_err("a gap is never filled in under newer migrations")
        .to_string();
    assert!(
        text.contains(&format!("lacks migration(s) {latest}")),
        "{text}"
    );
    r.drop().await;
}

/// A running service looks at the schema again and stops once it may no longer use it, but
/// carries on while a newer release only expands it.
#[sqlx::test(migrations = false)]
async fn a_running_service_notices_when_the_schema_stops_being_one_it_can_use(pool: PgPool) {
    let r = roles(pool).await;
    schema::migrate(&r.owner, Some(&r.service_name))
        .await
        .expect("migrate");
    let latest = schema::latest();
    let every = std::time::Duration::from_millis(50);
    let service = r.service.clone();
    let watching = tokio::spawn(async move { schema::watch(&service, every).await });

    newer_migration(&r.admin, latest + 1, "expand add job priority").await;
    tokio::time::sleep(every * 6).await;
    assert!(
        !watching.is_finished(),
        "an expanded schema is still usable"
    );

    newer_migration(
        &r.admin,
        latest + 2,
        &format!("contract after {} drop the old column", latest + 1),
    )
    .await;
    let e = tokio::time::timeout(std::time::Duration::from_secs(5), watching)
        .await
        .expect("noticed within a few looks")
        .expect("watch task");
    assert!(
        e.to_string().contains("newer than this program")
            && e.to_string().contains(&(latest + 2).to_string()),
        "{e}"
    );
    r.drop().await;
}

/// `migrate --plan`: what an upgrade tool asks before it stops the services.
#[sqlx::test(migrations = false)]
async fn the_plan_says_what_is_pending_and_whether_going_back_needs_the_backup(pool: PgPool) {
    let r = roles(pool).await;
    schema::migrate(&r.owner, None).await.expect("migrate");
    let current = schema::plan(&r.owner).await.expect("plan");
    assert!(current.pending.is_empty() && current.previous_release_runs);

    // One release behind, and what is missing only expands: the earlier release runs on it.
    // (Every migration after 45 is forgotten, so later ones do not leave a gap.)
    let forget_from =
        |first: i64| sqlx::query("DELETE FROM _sqlx_migrations WHERE version >= $1").bind(first);
    forget_from(46).execute(&r.admin).await.expect("forget");
    let behind = schema::plan(&r.owner).await.expect("plan");
    assert_eq!(behind.pending.first(), Some(&46));
    let only_expands = MIGRATOR
        .iter()
        .filter(|m| m.version >= 46)
        .all(|m| schema::Change::of(&m.description) == Some(schema::Change::Expand));
    if only_expands {
        assert!(behind.previous_release_runs);
    }
    // From before the rule (ADR 0025) an earlier release cannot be promised to run.
    forget_from(40).execute(&r.admin).await.expect("forget");
    let applied = || {
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM _sqlx_migrations").fetch_one(&r.admin)
    };
    let before = applied().await.expect("count");
    let old = schema::plan(&r.owner).await.expect("plan");
    assert_eq!(old.pending.first(), Some(&40));
    assert!(!old.previous_release_runs);
    assert_eq!(applied().await.expect("count"), before, "nothing applied");
    r.drop().await;
}

/// ADR 0032, point 10: a new installation asks administrators for a second factor. One that is
/// in use keeps the rules its administrators chose, and a deleted policy stays deleted.
#[sqlx::test(migrations = false)]
async fn only_a_new_installation_gets_the_first_policy_and_only_once(pool: PgPool) {
    use crate::identity::{delete_policy, list_policies, load_policies};
    // Two at once: one saves it.
    let (a, b) = tokio::join!(schema::migrate(&pool, None), schema::migrate(&pool, None));
    let (a, b) = (a.expect("first"), b.expect("second"));
    assert!(a.first_policy ^ b.first_policy, "{a:?} {b:?}");
    let policies = list_policies(&pool).await.expect("policies");
    assert_eq!(policies.len(), 1);
    assert_eq!(policies[0].name, crate::first_policy::NAME);
    let load = async || load_policies(&pool).await.expect("load");
    assert!(load().await.mfa_for_infrastructure);
    let audited: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM audit_events WHERE action = 'access_policy.save' AND target = $1",
    )
    .bind(crate::first_policy::NAME)
    .fetch_one(&pool)
    .await
    .expect("audit");
    assert_eq!(audited, 1);

    delete_policy(&pool, policies[0].id).await.expect("delete");
    let again = schema::migrate(&pool, None).await.expect("again");
    assert!(!again.first_policy);
    assert!(!load().await.mfa_for_infrastructure);
}

/// An installation of an earlier release, in use, is upgraded.
#[sqlx::test]
async fn an_installation_in_use_never_gets_the_first_policy(pool: PgPool) {
    crate::create_token(&pool, "in-use", "fabric-admin", None)
        .await
        .expect("token");
    let done = schema::migrate(&pool, None).await.expect("migrate");
    assert!(!done.first_policy);
    assert!(
        crate::identity::list_policies(&pool)
            .await
            .expect("policies")
            .is_empty()
    );
}

/// The services make the schema of a new database too, while they may migrate at start.
#[sqlx::test(migrations = false)]
async fn a_service_that_makes_the_schema_saves_the_first_policy_too(pool: PgPool) {
    schema::prepare(&pool, OnConnect::Migrate)
        .await
        .expect("prepare");
    // One that stopped between the tables and the policy saves it at its next start.
    for table in ["access_policies", "audit_events", "outbox"] {
        sqlx::query(&format!("ALTER TABLE {table} DISABLE TRIGGER USER"))
            .execute(&pool)
            .await
            .expect("triggers");
        sqlx::query(&format!("DELETE FROM {table}"))
            .execute(&pool)
            .await
            .expect("as before");
    }
    schema::prepare(&pool, OnConnect::Check)
        .await
        .expect("tools");
    let policies = async || {
        crate::identity::list_policies(&pool)
            .await
            .expect("policies")
            .len()
    };
    assert_eq!(policies().await, 0);
    schema::prepare(&pool, OnConnect::Migrate)
        .await
        .expect("next start");
    assert_eq!(policies().await, 1);
}

/// Migration 0049 on an installation in use: who has signed in with a second factor comes from
/// the audit trail, and a provider's group that holds the administrator role counts for them.
#[sqlx::test(migrations = false)]
async fn an_upgrade_knows_who_used_a_second_factor_before(pool: PgPool) {
    for m in MIGRATOR.iter() {
        if m.version == 49 {
            sqlx::raw_sql(
                "INSERT INTO users (id, issuer, subject) VALUES
                     ('00000000-0000-0000-0000-000000000001', 'https://idp.example/', 'with'),
                     ('00000000-0000-0000-0000-000000000002', 'https://idp.example/', 'without'),
                     ('00000000-0000-0000-0000-000000000003', 'https://other.example', 'elsewhere');
                 INSERT INTO audit_events (actor, action, target, detail) VALUES
                     ('user:00000000-0000-0000-0000-000000000001', 'auth.oidc.signed_in', 'x', '{\"mfa\": true}'),
                     ('user:00000000-0000-0000-0000-000000000002', 'auth.oidc.signed_in', 'x', '{\"mfa\": false}'),
                     ('user:00000000-0000-0000-0000-000000000003', 'auth.oidc.signed_in', 'x', '{\"mfa\": true}');
                 INSERT INTO groups (id, name, external_name, external_source) VALUES
                     ('00000000-0000-0000-0000-0000000000aa', 'Admins', 'admins', 'https://idp.example');
                 INSERT INTO role_assignments (id, principal_type, principal_id, builtin_role, scope_type, created_by) VALUES
                     (gen_random_uuid(), 'group', '00000000-0000-0000-0000-0000000000aa', 'platform-super-admin', 'platform', 'test');",
            )
            .execute(&pool)
            .await
            .expect("an installation in use");
        }
        sqlx::raw_sql(&m.sql)
            .execute(&pool)
            .await
            .unwrap_or_else(|e| panic!("migration {}: {e}", m.version));
    }
    let rows: Vec<(String, bool, bool)> = sqlx::query_as(
        "SELECT subject, mfa_seen_at IS NOT NULL, mfa_provider_admin FROM users ORDER BY id",
    )
    .fetch_all(&pool)
    .await
    .expect("people");
    assert_eq!(
        rows,
        [
            ("with".into(), true, true),
            ("without".into(), false, false),
            ("elsewhere".into(), true, false),
        ]
    );
    for (issuer, expected) in [
        ("https://idp.example", true),
        ("https://other.example/", false),
    ] {
        assert_eq!(
            crate::identity::super_admin_with_second_factor(&pool, &[issuer.into()])
                .await
                .expect("answer"),
            expected,
            "{issuer}"
        );
    }
}
