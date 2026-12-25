// SPDX-License-Identifier: AGPL-3.0-only
// Secrets of applications through the real router, against PostgreSQL (ADR 0033): who may set,
// generate, list and remove one; that no answer, audit entry or outbox message holds a value; and
// what happens without a key file.

use apelora_persistence::secrets::Keys;
use serde_json::{Value, json};

use super::identity_tests::Lab;
use super::storage_tests::deployed_shop;
use super::tests::confirmed;
use super::*;
use uuid::Uuid;

const SECRETS: &str = "/api/v1/applications/shop/secrets";
const DB: &str = "/api/v1/applications/shop/secrets/db-password";
const VALUE: &str = "correct horse battery staple";

/// A key file's content for the tests.
pub(super) fn keys() -> Keys {
    Keys::parse("AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE=").expect("keys")
}

fn code(b: &Value) -> Option<&str> {
    b["error"]["code"].as_str()
}

/// The stored value, opened as the worker would.
async fn opened(l: &Lab, name: &str) -> Option<String> {
    let app: Uuid = sqlx::query_scalar("SELECT id FROM applications WHERE name = 'shop'")
        .fetch_one(&l.pool)
        .await
        .expect("application");
    let (place, sealed) = apelora_persistence::secrets::sealed(&l.pool, app, name)
        .await
        .expect("read")?;
    let value = keys().open(&place, &sealed).expect("open");
    Some(String::from_utf8(value.0).expect("text"))
}

#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn a_secret_is_set_replaced_generated_and_removed_and_never_shown(pool: Pool) {
    let (mut l, _mock, s) = deployed_shop(pool).await;
    l.state = l.state.clone().with_secret_keys(Some(keys()));
    let o = s.owner.clone();
    let (st, list) = l.req("GET", SECRETS, &o, None).await;
    assert_eq!(st, StatusCode::OK, "{list}");
    assert_eq!(list, json!({ "configured": true, "items": [] }));

    let mut answers = Vec::new();
    for version in [1, 2] {
        let (st, a) = l.req("PUT", DB, &o, Some(json!({ "value": VALUE }))).await;
        assert_eq!(st, StatusCode::OK, "{a}");
        assert_eq!(a["version"], json!(version));
        answers.push(a);
    }
    assert_eq!(opened(&l, "db-password").await.as_deref(), Some(VALUE));

    // Generating keeps a secret that is set, unless it is told to replace it.
    let generate = format!("{DB}/generate");
    let (st, e) = l.req("POST", &generate, &o, Some(json!({}))).await;
    assert_eq!(
        (st, code(&e)),
        (StatusCode::CONFLICT, Some("secret_exists"))
    );
    assert_eq!(opened(&l, "db-password").await.as_deref(), Some(VALUE));
    let (st, a) = l
        .req("POST", &generate, &o, Some(json!({ "replace": true })))
        .await;
    assert_eq!((st, &a["version"]), (StatusCode::OK, &json!(3)), "{a}");
    let made = opened(&l, "db-password").await.expect("generated");
    assert_eq!(made.len(), 43);
    answers.push(a);
    let (_, list) = l.req("GET", SECRETS, &o, None).await;
    assert_eq!(list["items"][0]["name"], json!("db-password"));
    answers.push(list);

    // No value in any answer, audit entry, or message to other systems.
    let mut kept: Vec<String> = sqlx::query_scalar(
        "SELECT row_to_json(a)::text FROM audit_events a
         UNION ALL SELECT row_to_json(o)::text FROM outbox o",
    )
    .fetch_all(&l.pool)
    .await
    .expect("rows");
    assert!(kept.iter().any(|r| r.contains("application.secret.set")));
    kept.extend(answers.iter().map(Value::to_string));
    for text in kept {
        assert!(!text.contains(VALUE) && !text.contains(&made), "{text}");
    }

    // Removing needs the name typed again.
    let (st, e) = l.req("DELETE", &confirmed(DB, "db"), &o, None).await;
    assert_eq!(
        (st, code(&e)),
        (StatusCode::BAD_REQUEST, Some("confirmation_mismatch"))
    );
    let remove = confirmed(DB, "db-password");
    let (st, _) = l.req("DELETE", &remove, &o, None).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let (st, _) = l.req("DELETE", &remove, &o, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    assert_eq!(opened(&l, "db-password").await, None);
}

#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn a_bad_name_or_value_is_refused_without_repeating_it(pool: Pool) {
    let (mut l, _mock, s) = deployed_shop(pool).await;
    l.state = l.state.clone().with_secret_keys(Some(keys()));
    let long = "x".repeat(apelora_persistence::secrets::MAX_VALUE + 1);
    for body in [
        json!({ "value": "" }),
        json!({ "value": long }),
        json!({ "value": 4_815_162_342_u64 }),
        json!({ "password": VALUE }),
    ] {
        let (st, e) = l.req("PUT", DB, &s.owner, Some(body)).await;
        assert_eq!(
            (st, code(&e)),
            (StatusCode::BAD_REQUEST, Some("invalid_request"))
        );
        let text = e.to_string();
        assert!(
            !text.contains("4815162342") && !text.contains(VALUE),
            "{text}"
        );
    }
    for name in ["DB", ".hidden", "a%20b", "..%2Fshadow"] {
        let path = format!("{SECRETS}/{name}");
        let (st, _) = l
            .req("PUT", &path, &s.owner, Some(json!({ "value": VALUE })))
            .await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{name}");
    }
    let (_, list) = l.req("GET", SECRETS, &s.owner, None).await;
    assert_eq!(list["items"], json!([]));
}

#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn secrets_need_their_permission_on_the_exact_application_and_a_key_file(pool: Pool) {
    let (mut l, _mock, s) = deployed_shop(pool).await;
    // Without a key file nothing is stored, and the answer says what to set.
    let (st, list) = l.req("GET", SECRETS, &s.owner, None).await;
    assert_eq!((st, &list["configured"]), (StatusCode::OK, &json!(false)));
    let (st, e) = l
        .req("PUT", DB, &s.owner, Some(json!({ "value": VALUE })))
        .await;
    assert_eq!(
        (st, code(&e)),
        (
            StatusCode::SERVICE_UNAVAILABLE,
            Some("secret_store_not_configured")
        )
    );
    assert!(e.to_string().contains("APELORA_SECRET_KEY_FILE"));
    l.state = l.state.clone().with_secret_keys(Some(keys()));

    let org = |id: Uuid| json!({ "type": "organization", "id": id });
    let project = json!({ "type": "project", "id": s.w.acme_prod });
    let person = |sub: &'static str, name: &'static str, role: &'static str, scope: Value| {
        let (l, s) = (&l, &s);
        async move {
            let id = l.user(sub, name).await;
            let (st, g) = l.grant(&s.w.admin, id, role, scope).await;
            assert_eq!(st, StatusCode::CREATED, "{role}: {g}");
            l.token(sub, name)
        }
    };
    let other = person("sub-bob", "bob", "organization-owner", org(s.w.other)).await;
    let viewer = person("sub-vic", "vic", "viewer", org(s.w.acme)).await;
    let designer = person("sub-dee", "dee", "application-designer", project.clone()).await;
    let operator = person("sub-oz", "oz", "application-operator", project).await;
    let remove = confirmed(DB, "db-password");
    let generate = format!("{DB}/generate");
    let calls = [
        ("PUT", DB, Some(json!({ "value": VALUE }))),
        ("POST", generate.as_str(), Some(json!({ "replace": true }))),
        ("DELETE", remove.as_str(), None),
    ];
    for (method, path, body) in &calls {
        for (who, token, want) in [
            ("another organisation", &other, StatusCode::NOT_FOUND),
            ("a viewer", &viewer, StatusCode::FORBIDDEN),
            ("a designer", &designer, StatusCode::FORBIDDEN),
        ] {
            let (st, _) = l.req(method, path, token, body.clone()).await;
            assert_eq!(st, want, "{who}: {method}");
        }
        let (st, _) =
            super::tests::send(l.state.clone(), method, path, "", body.clone(), None).await;
        assert_eq!(st, StatusCode::UNAUTHORIZED, "{method}");
        let (st, b) = l.req(method, path, &operator, body.clone()).await;
        assert!(st.is_success(), "an operator: {method}: {st} {b}");
    }
    let (st, _) = l.req("GET", SECRETS, &other, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = l.req("GET", SECRETS, &viewer, None).await;
    assert_eq!(st, StatusCode::OK);
}

#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn a_design_deploys_only_with_its_secrets_set_and_a_replaced_one_makes_it_outdated(
    pool: Pool,
) {
    let (mut l, _mock, s) = deployed_shop(pool).await;
    l.state = l.state.clone().with_secret_keys(Some(keys()));
    let o = s.owner.clone();
    let body = |version: Option<&str>| {
        let mut db = super::storage_tests::module("db-01", "stateful", true);
        db["spec"]["secrets"] = json!([{ "secret": "db-password", "file": "password", "uid": 999,
            "gid": 999 }]);
        if let Some(v) = version {
            db["spec"]["secrets"][0]["version"] = json!(v);
        }
        json!({ "project": "acme-prod-live", "document": {}, "version": 1, "confirmDisruption": true, "modules": [db] })
    };
    let plan = "/api/v1/applications/shop/plan";
    let deploy = "/api/v1/applications/shop/deployments";

    for path in [plan, deploy] {
        let (st, e) = l.req("POST", path, &o, Some(body(None))).await;
        assert_eq!(
            (st, code(&e)),
            (StatusCode::CONFLICT, Some("secret_not_set")),
            "{path}: {e}"
        );
        let said = e["error"]["message"].as_str().unwrap_or_default();
        assert!(said.contains("db-password (module db-01)"), "{said}");
        // Which value an instance is made with is not the caller's to say.
        let (st, e) = l.req("POST", path, &o, Some(body(Some("a-1")))).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{path}: {e}");
    }

    let (st, _) = l.req("PUT", DB, &o, Some(json!({ "value": VALUE }))).await;
    assert_eq!(st, StatusCode::OK);
    let (st, p) = l.req("POST", plan, &o, Some(body(None))).await;
    assert_eq!(st, StatusCode::OK, "{p}");
    let item = p["items"]
        .as_array()
        .and_then(|a| a.iter().find(|i| i["module"] == "db-01"))
        .expect("the module");
    assert!(
        item["outdated"].to_string().contains("secrets"),
        "the instance was made without the secret: {item}"
    );
    let (st, d) = l.req("POST", deploy, &o, Some(body(None))).await;
    assert_eq!(st, StatusCode::ACCEPTED, "{d}");
    // What is recorded and what the worker gets name the secret and its value's version only.
    let kept: Vec<String> = sqlx::query_scalar(
        "SELECT row_to_json(d)::text FROM application_deployments d
         UNION ALL SELECT row_to_json(o)::text FROM application_operations o
         UNION ALL SELECT row_to_json(j)::text FROM jobs j",
    )
    .fetch_all(&l.pool)
    .await
    .expect("records");
    let naming: Vec<&String> = kept.iter().filter(|t| t.contains("db-password")).collect();
    assert!(!naming.is_empty());
    let first = stamp(&l).await;
    assert!(naming.iter().all(|t| t.contains(&first)), "{naming:?}");
    assert!(!kept.iter().any(|t| t.contains(VALUE)));

    // The stamp the plan compares changes with the value.
    let (_, _) = l
        .req(
            "POST",
            &format!("{DB}/generate"),
            &o,
            Some(json!({ "replace": true })),
        )
        .await;
    assert_ne!(stamp(&l).await, first);
}

/// The value's version as plans and instances carry it.
async fn stamp(l: &Lab) -> String {
    let app: Uuid = sqlx::query_scalar("SELECT id FROM applications WHERE name = 'shop'")
        .fetch_one(&l.pool)
        .await
        .expect("application");
    let all = apelora_persistence::secrets::list(&l.pool, app).await;
    all.expect("list")[0].stamp()
}
