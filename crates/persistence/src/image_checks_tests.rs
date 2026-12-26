// SPDX-License-Identifier: AGPL-3.0-only
use serde_json::{Value, json};
use sqlx::PgPool;

use super::*;
use crate::identity::{create_organization, create_project};
use crate::lifecycle::create_application_full;
use crate::{NewDeployment, record_deployment};

const GHCR: &str = "https://ghcr.io";

fn build(d: char) -> String {
    format!("acme/shop@{}", digest(d))
}
fn digest(d: char) -> String {
    format!("sha256:{}", d.to_string().repeat(64))
}
fn image(d: char, tag: Value) -> Value {
    json!({ "runtime": { "image": { "registry": GHCR, "reference": build(d), "tag": tag } } })
}
fn module(id: &str, protocol: &str, alias: &str) -> Value {
    json!({ "module": id, "spec": { "source": { "protocol": protocol, "server": GHCR, "alias": alias } } })
}

/// An application that runs `desired`, deployed from a document with `classes`.
async fn deploy(pool: &PgPool, app: Uuid, revision: i32, desired: Value, document: Value) {
    sqlx::query("INSERT INTO application_revisions (id, application_id, revision, document, created_by) VALUES ($1, $2, $3, $4, 'user:ada')")
        .bind(Uuid::new_v4()).bind(app).bind(revision).bind(document).execute(pool).await.expect("revision");
    record_deployment(
        pool,
        &NewDeployment {
            application_id: app,
            project: "apelora",
            revision,
            desired: &desired,
            connections: None,
            uplink: None,
            service_range: None,
            published: None,
        },
    )
    .await
    .expect("deployed");
}

async fn application(pool: &PgPool, name: &str) -> (Uuid, Uuid) {
    let o = create_organization(pool, name, name).await.expect("org").id;
    let p = create_project(pool, o, "web", "Web")
        .await
        .expect("project")
        .id;
    let a = create_application_full(pool, name, p, None, "", "box", "user:ada")
        .await
        .expect("app")
        .id;
    (o, a)
}

async fn due_now(pool: &PgPool) {
    sqlx::query("UPDATE image_checks SET next_at = now()")
        .execute(pool)
        .await
        .expect("due");
}

#[sqlx::test]
async fn a_newer_build_is_known_until_it_runs(pool: PgPool) {
    let (org, app) = application(&pool, "shop").await;
    let classes = |d: char| json!({ "catalog": { "classes": [image(d, json!("1.4"))] } });
    deploy(
        &pool,
        app,
        1,
        json!([module("web", "oci", &build('a'))]),
        classes('a'),
    )
    .await;

    let due = take_due(&pool, 10).await.expect("due");
    assert_eq!(due.len(), 1);
    let d = &due[0];
    assert_eq!(
        (
            d.organization_id,
            d.server.as_str(),
            d.deployed.as_str(),
            d.tag.as_str()
        ),
        (org, GHCR, build('a').as_str(), "1.4")
    );
    assert!(
        take_due(&pool, 10).await.expect("due").is_empty(),
        "taken by one"
    );
    assert!(
        current(&pool, None).await.expect("read").is_empty(),
        "nobody answered yet"
    );

    record(&pool, d, Ok(&digest('a')), 3600.0)
        .await
        .expect("recorded");
    let now = current(&pool, Some(&[app])).await.expect("read");
    assert_eq!((now.len(), now[0].newer_since), (1, None));
    assert!(now[0].checked_at.is_some());
    assert!(
        take_due(&pool, 10).await.expect("due").is_empty(),
        "asked again only when it is time"
    );

    due_now(&pool).await;
    let due = take_due(&pool, 10).await.expect("due");
    record(&pool, &due[0], Ok(&digest('b')), 3600.0)
        .await
        .expect("recorded");
    let first = current(&pool, None).await.expect("read")[0]
        .newer_since
        .expect("newer");
    // A registry that does not answer takes nothing back, and says so.
    record(&pool, &due[0], Err("no answer"), 3600.0)
        .await
        .expect("recorded");
    let now = current(&pool, None).await.expect("read");
    assert_eq!(
        (now[0].newer_since, now[0].problem.as_deref()),
        (Some(first), Some("no answer"))
    );
    record(&pool, &due[0], Ok(&digest('c')), 3600.0)
        .await
        .expect("recorded");
    let now = current(&pool, None).await.expect("read");
    assert_eq!(
        (now[0].newer_since, now[0].problem.as_deref()),
        (Some(first), None),
        "since the first one"
    );

    // Deployed: the old build is no longer spoken of, and the new one is asked about.
    deploy(
        &pool,
        app,
        2,
        json!([module("web", "oci", &build('c'))]),
        classes('c'),
    )
    .await;
    assert!(current(&pool, None).await.expect("read").is_empty());
    assert_eq!(
        take_due(&pool, 10).await.expect("due")[0].deployed,
        build('c')
    );
    // The replaced build is forgotten after a while.
    sqlx::query("UPDATE image_checks SET next_at = now() - interval '8 days' WHERE deployed = $1")
        .bind(build('a'))
        .execute(&pool)
        .await
        .expect("aged");
    assert_eq!(forget(&pool).await.expect("forgotten"), 1);
}

#[sqlx::test]
async fn only_what_runs_under_a_tag_is_asked_for(pool: PgPool) {
    let (_, app) = application(&pool, "shop").await;
    let desired = json!([
        module("tagged", "oci", &build('a')),
        module("by-digest", "oci", &build('b')),
        module("catalog", "oci", &build('c')),
        module("odd-tag", "oci", &build('d')),
        module("system", "simplestreams", "debian/13"),
    ]);
    let mut version_only = image('c', Value::Null);
    version_only["runtime"]["image"]["version"] = json!("3.16.0");
    let document = json!({ "catalog": { "classes": [
        image('a', json!("1.4")), image('b', Value::Null), version_only, image('d', json!("../../secrets")),
        image('e', json!("9")), { "runtime": "text" }, 7,
    ] } });
    deploy(&pool, app, 1, desired, document).await;
    let due = take_due(&pool, 10).await.expect("due");
    assert_eq!(
        due.iter().map(|d| d.deployed.clone()).collect::<Vec<_>>(),
        [build('a')]
    );

    // Documents of any shape are passed over.
    for (n, document) in [
        json!(null),
        json!([]),
        json!({ "catalog": 1 }),
        json!({ "catalog": { "classes": {} } }),
    ]
    .into_iter()
    .enumerate()
    {
        let (_, other) = application(&pool, &format!("odd-{n}")).await;
        deploy(
            &pool,
            other,
            1,
            json!([module("web", "oci", &build('a'))]),
            document,
        )
        .await;
    }
    assert!(take_due(&pool, 10).await.expect("due").is_empty());
}

#[sqlx::test]
async fn a_check_that_stopped_says_nothing_and_an_archived_application_neither(pool: PgPool) {
    let (_, app) = application(&pool, "shop").await;
    deploy(
        &pool,
        app,
        1,
        json!([module("web", "oci", &build('a'))]),
        json!({ "catalog": { "classes": [image('a', json!("1.4"))] } }),
    )
    .await;
    let due = take_due(&pool, 1).await.expect("due");
    record(&pool, &due[0], Ok(&digest('b')), 3600.0)
        .await
        .expect("recorded");
    assert_eq!(current(&pool, None).await.expect("read").len(), 1);
    assert!(
        current(&pool, Some(&[Uuid::new_v4()]))
            .await
            .expect("read")
            .is_empty()
    );
    sqlx::query("UPDATE image_checks SET next_at = now() - interval '25 hours'")
        .execute(&pool)
        .await
        .expect("late");
    assert!(current(&pool, None).await.expect("read").is_empty());

    due_now(&pool).await;
    sqlx::query("UPDATE applications SET archived_at = now()")
        .execute(&pool)
        .await
        .expect("archived");
    assert!(take_due(&pool, 1).await.expect("due").is_empty());
    assert!(current(&pool, None).await.expect("read").is_empty());
}

#[sqlx::test]
async fn several_control_planes_never_take_the_same_check(pool: PgPool) {
    for n in 0..6 {
        let (_, app) = application(&pool, &format!("shop-{n}")).await;
        deploy(
            &pool,
            app,
            1,
            json!([module("web", "oci", &build('a'))]),
            json!({ "catalog": { "classes": [image('a', json!("1.4"))] } }),
        )
        .await;
    }
    let (a, b, c) = tokio::join!(
        take_due(&pool, 10),
        take_due(&pool, 10),
        take_due(&pool, 10)
    );
    let mut all: Vec<Uuid> = [a, b, c]
        .into_iter()
        .flat_map(|r| r.expect("due"))
        .map(|d| d.application_id)
        .collect();
    assert_eq!(all.len(), 6);
    all.sort();
    all.dedup();
    assert_eq!(all.len(), 6);
}

fn tagged(n: usize) -> String {
    format!("acme/shop@sha256:{n:064x}")
}
fn class(alias: &str, tag: &str) -> Value {
    json!({ "runtime": { "image": { "registry": GHCR, "reference": alias, "tag": tag } } })
}

/// What one tenant sends must not stop the check for the others.
#[sqlx::test]
async fn an_address_no_registry_has_is_passed_over(pool: PgPool) {
    // Random enough not to be compressed below the size an index row can have.
    let long: String = (0..600).map(|_| Uuid::new_v4().to_string()).collect();
    let with_sign_in = "https://puller:not-a-real-one@ghcr.io".to_owned();
    for (n, server) in [format!("https://{long}"), with_sign_in].iter().enumerate() {
        let (_, app) = application(&pool, &format!("odd-{n}")).await;
        let mut m = module("web", "oci", &build('a'));
        m["spec"]["source"]["server"] = json!(server);
        let mut c = image('a', json!("1.4"));
        c["runtime"]["image"]["registry"] = json!(server);
        deploy(
            &pool,
            app,
            1,
            json!([m]),
            json!({ "catalog": { "classes": [c] } }),
        )
        .await;
    }
    let (_, app) = application(&pool, "shop").await;
    let long = format!("{}@{}", long.to_lowercase(), digest('b'));
    deploy(
        &pool,
        app,
        1,
        json!([
            module("long", "oci", &long),
            module("web", "oci", &build('a'))
        ]),
        json!({ "catalog": { "classes": [class(&long, "1.4"), image('a', json!("1.4"))] } }),
    )
    .await;
    let due = take_due(&pool, 10).await.expect("due");
    assert_eq!(
        due.iter()
            .map(|d| (d.application.as_str(), d.deployed.clone()))
            .collect::<Vec<_>>(),
        [("shop", build('a'))]
    );
}

#[sqlx::test]
async fn a_document_with_very_many_classes_is_read_in_time(pool: PgPool) {
    let (_, app) = application(&pool, "shop").await;
    let modules: Vec<Value> = (0..200)
        .map(|n| module(&format!("m{n}"), "oci", &tagged(n)))
        .collect();
    let classes: Vec<Value> = (0..10_000).map(|n| class(&tagged(n), "1.4")).collect();
    deploy(
        &pool,
        app,
        1,
        json!(modules),
        json!({ "catalog": { "classes": classes } }),
    )
    .await;
    // Compared pair by pair this took half a minute.
    let due = tokio::time::timeout(std::time::Duration::from_secs(10), take_due(&pool, 500))
        .await
        .expect("in time")
        .expect("due");
    assert_eq!(due.len(), 200);
}

#[sqlx::test]
async fn many_images_of_one_organisation_do_not_keep_the_others_waiting(pool: PgPool) {
    let (_, shop) = application(&pool, "shop").await;
    deploy(
        &pool,
        shop,
        1,
        json!([module("web", "oci", &build('a'))]),
        json!({ "catalog": { "classes": [image('a', json!("1.4"))] } }),
    )
    .await;
    assert_eq!(take_due(&pool, 10).await.expect("due").len(), 1);
    due_now(&pool).await;

    // Never asked about, and so first in line; one of its builds under a thousand tags.
    let (_, many) = application(&pool, "many").await;
    let modules: Vec<Value> = (0..50)
        .map(|n| module(&format!("m{n}"), "oci", &tagged(n)))
        .collect();
    let mut classes: Vec<Value> = (0..50).map(|n| class(&tagged(n), "1")).collect();
    classes.extend((0..1000).map(|n| class(&tagged(0), &format!("1.{n}"))));
    deploy(
        &pool,
        many,
        1,
        json!(modules),
        json!({ "catalog": { "classes": classes } }),
    )
    .await;
    let due = take_due(&pool, 4).await.expect("due");
    assert_eq!(due.len(), 4);
    assert!(due.iter().any(|d| d.application == "shop"), "{due:?}");
    assert_eq!(
        take_due(&pool, 500).await.expect("due").len(),
        47,
        "one tag for each build"
    );
}

#[sqlx::test]
async fn a_build_deployed_under_another_tag_is_asked_about_again(pool: PgPool) {
    let (_, app) = application(&pool, "shop").await;
    let desired = json!([module("web", "oci", &build('a'))]);
    let classes = |tag: &str| json!({ "catalog": { "classes": [image('a', json!(tag))] } });
    deploy(&pool, app, 1, desired.clone(), classes("1.4")).await;
    let due = take_due(&pool, 1).await.expect("due");
    record(&pool, &due[0], Ok(&digest('b')), 3600.0)
        .await
        .expect("recorded");
    deploy(&pool, app, 2, desired, classes("1.5")).await;
    let due = take_due(&pool, 1).await.expect("due");
    assert_eq!(due[0].tag, "1.5");
    assert!(
        current(&pool, None).await.expect("read").is_empty(),
        "what was known was about 1.4"
    );
    assert!(take_due(&pool, 1).await.expect("due").is_empty());
}
