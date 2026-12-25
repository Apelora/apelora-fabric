// SPDX-License-Identifier: AGPL-3.0-only
use apelora_auth::{AssignmentKind, EnvKind, PrincipalRef, Scope};
use apelora_persistence::Pool;
use apelora_persistence::identity as db;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::Value;
use tower::ServiceExt;

use super::super::identity_tests::{Lab, lab, new_assignment, world};
use super::*;

const PATH: &str = "/api/v1/identity/access-review";

async fn json_report(l: &Lab, token: &str) -> Vec<Value> {
    let (s, b) = l.req("GET", PATH, token, None).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    b["items"].as_array().expect("items").clone()
}

fn held<'a>(items: &'a [Value], holder: &str) -> Vec<&'a Value> {
    items.iter().filter(|i| i["holder"] == holder).collect()
}

#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn the_report_names_every_way_a_role_is_held(pool: Pool) {
    let l = lab(pool);
    let w = world(&l).await;
    let ada = l.user("sub-ada", "ada").await;
    let before = json_report(&l, &w.admin).await;
    assert!(held(&before, "ada").is_empty(), "no role, no entry");

    // The same role directly, for production only, and through a group.
    let project = Scope::Project { id: w.acme_prod };
    let mut own = new_assignment(ada, Builtin::ProjectAdministrator, project);
    own.conditions.environments = Some(vec![EnvKind::Production]);
    own.created_by = format!("user:{ada}");
    db::insert_assignment(&l.pool, &own).await.expect("own");
    let group = |name: &'static str, external: Option<&'static str>| {
        let pool = l.pool.clone();
        async move {
            sqlx::query_scalar::<_, Uuid>(
                "INSERT INTO groups (id, name, external_name, external_source)
                 VALUES (gen_random_uuid(), $1, $2, CASE WHEN $2 IS NOT NULL THEN 'https://idp.example' END) RETURNING id",
            )
            .bind(name)
            .bind(external)
            .fetch_one(&pool)
            .await
            .expect("group")
        }
    };
    let operators = group("Operators", None).await;
    sqlx::query("INSERT INTO group_members (group_id, user_id, added_by, added_at) VALUES ($1, $2, 'test', now() + interval '1 hour')")
        .bind(operators)
        .bind(ada)
        .execute(&l.pool)
        .await
        .expect("member");
    let outside = group("Outside", Some("fabric-admins")).await;
    let to = |id: Uuid| {
        let mut a = new_assignment(id, Builtin::FabricAdministrator, Scope::Platform);
        a.principal = PrincipalRef::Group { id };
        a
    };
    let through = db::insert_assignment(&l.pool, &to(operators))
        .await
        .expect("group role");
    db::insert_assignment(&l.pool, &to(outside))
        .await
        .expect("outside role");
    let mut gone = new_assignment(ada, Builtin::Auditor, Scope::Platform);
    gone.expires_at = Some(OffsetDateTime::now_utc() - time::Duration::minutes(1));
    db::insert_assignment(&l.pool, &gone).await.expect("ended");
    gone.kind = AssignmentKind::Emergency;
    gone.reason = Some("=an outage".into());
    gone.expires_at = Some(OffsetDateTime::now_utc() + time::Duration::hours(1));
    db::insert_assignment(&l.pool, &gone)
        .await
        .expect("emergency");
    apelora_persistence::create_token(&l.pool, "ci", "builtin:auditor", None)
        .await
        .expect("token");
    apelora_persistence::create_token(&l.pool, "old", "fabric-admin", None)
        .await
        .expect("token");

    let items = json_report(&l, &w.admin).await;
    let of = held(&items, "ada");
    assert_eq!(of.len(), 3, "an ended role is not held: {of:#?}");
    let find = |role: &str| {
        *of.iter()
            .find(|i| i["role"] == role)
            .unwrap_or_else(|| panic!("{role} in {of:#?}"))
    };
    let own = find(Builtin::ProjectAdministrator.name());
    assert_eq!(own["scopeType"], "project");
    assert_eq!(own["scope"], "acme / prod");
    assert_eq!(own["grantedBy"], "ada", "a person's name, not their id");
    assert_eq!(own["conditions"]["environments"][0], "production");
    assert_eq!(own["secondFactor"], false);
    assert!(own["viaGroup"].is_null() && own["lastSeenAt"].is_string());
    let by_group = find(Builtin::FabricAdministrator.name());
    assert_eq!(by_group["viaGroup"], "Operators");
    let joined: bool = sqlx::query_scalar(
        "SELECT $1::timestamptz > created_at + interval '30 minutes' FROM role_assignments WHERE id = $2",
    )
    .bind(
        OffsetDateTime::parse(
            by_group["since"].as_str().expect("since"),
            &time::format_description::well_known::Rfc3339,
        )
        .expect("time"),
    )
    .bind(through)
    .fetch_one(&l.pool)
    .await
    .expect("since");
    assert!(joined, "since they joined, not since the group has it");
    assert_eq!(find(Builtin::Auditor.name())["emergency"], true);

    let outside = held(&items, "Outside");
    assert_eq!(outside.len(), 1);
    assert_eq!(outside[0]["holderType"], "group");
    assert_eq!(outside[0]["source"], "https://idp.example");
    assert!(held(&items, "Operators").is_empty(), "its members are");
    assert_eq!(held(&items, "ci")[0]["role"], Builtin::Auditor.name());
    assert_eq!(held(&items, "ci")[0]["roleType"], "builtin");
    assert_eq!(held(&items, "old")[0]["role"], "fabric-admin");
    assert_eq!(held(&items, "old")[0]["roleType"], "legacy");
    assert_eq!(by_group["viaGroupId"], operators.to_string());
    assert_eq!(by_group["assignmentId"], through.to_string());
    assert_eq!(own["scopeId"], w.acme_prod.to_string());
    assert_eq!(own["grantedByRef"], format!("user:{ada}"));

    // Work through a personal token counts as being seen.
    let later = OffsetDateTime::now_utc() + time::Duration::hours(2);
    sqlx::query(
        "INSERT INTO personal_tokens (id, user_id, name, token_hash, expires_at, last_used_at)
         VALUES (gen_random_uuid(), $1, 'script', '\\x01', $2 + interval '1 day', $2)",
    )
    .bind(ada)
    .bind(later)
    .execute(&l.pool)
    .await
    .expect("personal token");
    let items = json_report(&l, &w.admin).await;
    let seen = held(&items, "ada")[0]["lastSeenAt"]
        .as_str()
        .and_then(|t| OffsetDateTime::parse(t, &time::format_description::well_known::Rfc3339).ok())
        .expect("seen");
    assert!((seen - later).abs() < time::Duration::seconds(1));

    // A second factor and a disabled account show.
    db::saw_second_factor(&l.pool, ada, false)
        .await
        .expect("seen");
    sqlx::query("UPDATE users SET disabled_at = now() WHERE id = $1")
        .bind(ada)
        .execute(&l.pool)
        .await
        .expect("disable");
    let items = json_report(&l, &w.admin).await;
    for i in held(&items, "ada") {
        assert_eq!(
            (&i["enabled"], &i["secondFactor"]),
            (&json!(false), &json!(true))
        );
    }

    // As CSV: the same entries, and text that looks like a formula stays text.
    let res = super::super::router(l.state.clone())
        .oneshot(
            Request::get(format!("{PATH}/export"))
                .header("authorization", format!("Bearer {}", w.admin))
                .body(Body::empty())
                .expect("request"),
        )
        .await
        .expect("answer");
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.headers()["content-type"], "text/csv; charset=utf-8");
    assert_eq!(res.headers()["cache-control"], "no-store");
    let text = res.into_body().collect().await.expect("body").to_bytes();
    let text = std::str::from_utf8(&text).expect("text");
    assert_eq!(text.lines().count(), items.len() + 1, "{text}");
    assert_eq!(
        text.lines().next().map(|h| h.split(',').count()),
        Some(24),
        "a name for each column"
    );
    assert!(text.contains(",'=an outage,"), "{text}");
    assert!(text.contains(",only production,"), "{text}");

    let audited: Vec<Value> = sqlx::query_scalar(
        "SELECT detail FROM audit_events WHERE action = 'access_review.exported' ORDER BY id DESC LIMIT 1",
    )
    .fetch_all(&l.pool)
    .await
    .expect("audit");
    assert_eq!(audited[0]["format"], "csv");
    assert_eq!(audited[0]["entries"], items.len());
}

/// Service identities, a custom role with a harmless name, and a local account's second factor.
#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn the_report_shows_what_a_name_hides(pool: Pool) {
    let l = lab(pool);
    let w = world(&l).await;
    let day = |n: i64| OffsetDateTime::now_utc() + time::Duration::days(n);
    let robot: Uuid = sqlx::query_scalar(
        "INSERT INTO service_identities (id, name, kind, created_by, expires_at) VALUES (gen_random_uuid(), 'robot', 'automation', 'test', $1) RETURNING id",
    )
    .bind(day(2))
    .fetch_one(&l.pool)
    .await
    .expect("identity");
    let role: Uuid = sqlx::query_scalar(
        "INSERT INTO custom_roles (id, name, permissions, created_by) VALUES (gen_random_uuid(), 'Read only', '{role.assign,user.manage}', 'test') RETURNING id",
    )
    .fetch_one(&l.pool)
    .await
    .expect("role");
    let mut a = new_assignment(robot, Builtin::Viewer, Scope::Platform);
    a.principal = PrincipalRef::Service { id: robot };
    a.role = apelora_auth::RoleRef::Custom { id: role };
    a.expires_at = Some(day(5));
    db::insert_assignment(&l.pool, &a).await.expect("assign");
    let lea: Uuid = sqlx::query_scalar(
        "INSERT INTO users (id, issuer, subject, username) VALUES (gen_random_uuid(), 'apelora:local', 'lea', 'lea') RETURNING id",
    )
    .fetch_one(&l.pool)
    .await
    .expect("person");
    sqlx::query("INSERT INTO local_credentials (user_id, created_by) VALUES ($1, 'test')")
        .bind(lea)
        .execute(&l.pool)
        .await
        .expect("local account");
    db::insert_assignment(
        &l.pool,
        &new_assignment(lea, Builtin::Viewer, Scope::Platform),
    )
    .await
    .expect("assign");
    sqlx::query("INSERT INTO second_factors (user_id, sealed) VALUES ($1, '\\x01')")
        .bind(lea)
        .execute(&l.pool)
        .await
        .expect("begun");

    let items = json_report(&l, &w.admin).await;
    let robot_row = held(&items, "robot")[0];
    assert_eq!(robot_row["holderType"], "service");
    assert_eq!(robot_row["role"], "Read only");
    assert_eq!(robot_row["roleType"], "custom");
    assert_eq!(
        robot_row["customPermissions"],
        json!(["role.assign", "user.manage"])
    );
    assert_eq!(robot_row["enabled"], true);
    let ends = robot_row["expiresAt"].as_str().expect("ends");
    assert!(
        ends < rfc3339(day(3)).as_str(),
        "with the identity, before the role: {ends}"
    );
    let lea_row = held(&items, "lea")[0];
    assert_eq!(lea_row["source"], "local");
    assert_eq!(lea_row["secondFactor"], false, "begun is not on");

    sqlx::query("UPDATE second_factors SET confirmed_at = now()")
        .execute(&l.pool)
        .await
        .expect("confirm");
    sqlx::query("UPDATE service_identities SET expires_at = now() - interval '1 second'")
        .execute(&l.pool)
        .await
        .expect("expire");
    let items = json_report(&l, &w.admin).await;
    assert_eq!(held(&items, "lea")[0]["secondFactor"], true);
    assert_eq!(held(&items, "robot")[0]["enabled"], false);
}

#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn only_somebody_who_may_audit_the_whole_installation_gets_the_report(pool: Pool) {
    let l = lab(pool);
    let w = world(&l).await;
    let eve = l.user("sub-eve", "eve").await;
    let token = l.token("sub-eve", "eve");
    for (scope, role, expected) in [
        (
            Scope::Project { id: w.acme_prod },
            Builtin::Auditor,
            StatusCode::FORBIDDEN,
        ),
        (
            Scope::Organization { id: w.acme },
            Builtin::Auditor,
            StatusCode::FORBIDDEN,
        ),
        (Scope::Platform, Builtin::Viewer, StatusCode::FORBIDDEN),
        (Scope::Platform, Builtin::Auditor, StatusCode::OK),
    ] {
        db::insert_assignment(&l.pool, &new_assignment(eve, role, scope.clone()))
            .await
            .expect("assign");
        for path in [PATH.to_owned(), format!("{PATH}/export")] {
            let (s, b) = l.req("GET", &path, &token, None).await;
            assert_eq!(s, expected, "{path} with {role:?} at {scope:?}: {b}");
        }
    }
}
