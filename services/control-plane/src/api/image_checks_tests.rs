// SPDX-License-Identifier: AGPL-3.0-only
// The check for newer builds against PostgreSQL and a stand-in registry that wants a sign-in: what
// the application then says, whose account is used, and that nothing is asked twice.

use std::time::Duration;

use apelora_persistence::{NewDeployment, Pool, record_deployment};
use axum::http::StatusCode;
use serde_json::{Value, json};
use uuid::Uuid;

use super::super::identity_tests::{Lab, lab_with, world};
use super::super::registry::registry_tests::shop;
use super::super::registry_accounts::tests::{PASSWORD, private};
use super::*;

const DAY: Duration = Duration::from_secs(86_400);

/// An application of `project` whose modules `web` and `jobs` run `acme/shop@<digest>`.
async fn runs(pool: &Pool, project: Uuid, name: &str, server: &str, digest: &str) {
    let app = apelora_persistence::lifecycle::create_application_full(
        pool, name, project, None, "", "box", "user:ada",
    )
    .await
    .expect("application")
    .id;
    let alias = format!("acme/shop@{digest}");
    let document = json!({ "catalog": { "classes": [
        { "runtime": { "image": { "registry": server, "reference": alias, "tag": "1.4" } } } ] } });
    sqlx::query("INSERT INTO application_revisions (id, application_id, revision, document, created_by) VALUES ($1, $2, 1, $3, 'user:ada')")
        .bind(Uuid::new_v4()).bind(app).bind(document).execute(pool).await.expect("revision");
    let module = |id: &str| {
        json!({ "module": id, "spec": { "project": "apelora", "name": format!("{name}-{id}"),
        "kind": "container", "source": { "protocol": "oci", "server": server, "alias": alias } } })
    };
    record_deployment(
        pool,
        &NewDeployment {
            application_id: app,
            project: "apelora",
            revision: 1,
            desired: &json!([module("web"), module("jobs")]),
            connections: None,
            uplink: None,
            service_range: None,
            published: None,
        },
    )
    .await
    .expect("deployed");
}

async fn images(l: &Lab, who: &str, app: &str) -> Value {
    let (st, v) = l
        .req("GET", &format!("/api/v1/applications/{app}"), who, None)
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    v["application"]["deployment"]["images"].clone()
}

#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn an_application_says_that_its_image_has_a_newer_build(pool: Pool) {
    let mut l = lab_with(pool.clone(), false);
    let server = private(&mut l.state, &pool).await;
    let w = world(&l).await;
    let (st, v) = l
        .req(
            "PUT",
            &format!(
                "/api/v1/identity/organizations/{}/registry-accounts",
                w.acme
            ),
            &w.admin,
            Some(json!({ "server": server, "username": "puller", "password": PASSWORD })),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let (_, newest) = shop();
    let old = format!("sha256:{}", "a".repeat(64));
    runs(&pool, w.acme_prod, "behind", &server, &old).await;
    runs(&pool, w.acme_prod, "ahead", &server, &newest).await;
    runs(&pool, w.other_proj, "elsewhere", &server, &old).await;
    assert_eq!(
        images(&l, &w.admin, "behind").await,
        json!([]),
        "not asked yet"
    );

    assert_eq!(check_due(&l.state, DAY).await.expect("checked"), 3);
    assert_eq!(
        check_due(&l.state, DAY).await.expect("checked"),
        0,
        "once a day"
    );

    let name = format!("{server}/acme/shop:1.4");
    let v = images(&l, &w.admin, "behind").await;
    assert_eq!(v[0]["state"], "newer", "{v}");
    assert_eq!(v[0]["image"], json!(name));
    assert_eq!(v[0]["modules"], json!(["web", "jobs"]));
    assert!(v[0]["newerSince"].is_string() && v[0]["checkedAt"].is_string());
    let v = images(&l, &w.admin, "ahead").await;
    assert_eq!(v[0]["state"], "newest", "{v}");
    assert!(v[0]["newerSince"].is_null() && v[0]["problem"].is_null());
    // The other organisation has no account there, and is not helped by this one's.
    let v = images(&l, &w.admin, "elsewhere").await;
    assert_eq!(v[0]["state"], "not-checked", "{v}");
    assert!(
        v[0]["problem"]
            .as_str()
            .is_some_and(|p| p.contains("adds an account for the registry")),
        "{v}"
    );
    // The list says the same as the application's page.
    let (_, list) = l.req("GET", "/api/v1/applications", &w.admin, None).await;
    let of = |n: &str| {
        list["items"]
            .as_array()
            .expect("items")
            .iter()
            .find(|a| a["name"] == n)
            .expect("listed")["deployment"]["images"][0]["state"]
            .clone()
    };
    assert_eq!(
        (of("behind"), of("ahead")),
        (json!("newer"), json!("newest"))
    );
}

#[test]
fn the_check_is_set_in_hours() {
    let of = |v: Option<&str>| every_from_env(|_| v.map(str::to_owned));
    assert_eq!(of(None), Ok(Some(DAY)));
    assert_eq!(of(Some(" ")), Ok(Some(DAY)));
    assert_eq!(of(Some("0")), Ok(None));
    assert_eq!(of(Some("168")), Ok(Some(7 * DAY)));
    for wrong in ["-1", "721", "daily"] {
        let why = of(Some(wrong)).expect_err("refused");
        assert!(why.contains(HOURS), "{wrong}");
    }
}
