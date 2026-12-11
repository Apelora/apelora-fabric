// Sectors (ADR 0008, ADR 0018) through the real router: mock provider, where every registered
// sector is a mock cluster of its own (MOCK VERIFIED), and a real PostgreSQL.

#![allow(clippy::unwrap_used)] // test fixtures: a failed unwrap is the failure

use serde_json::json;

use super::identity_tests::{code, lab, world};
use super::*;
use apelora_incus_adapter::MockIncus;

fn place() -> apelora_metrics::Place {
    apelora_metrics::Place::from_env(|key| std::env::var(key).ok()).expect("place")
}

#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn sectors_are_registered_read_counted_as_sites_and_forgotten(pool: Pool) {
    let l = lab(pool.clone());
    let w = world(&l).await;
    let home = place();

    // Only the home sector at first, connected, and no second site.
    let (st, v) = l.req("GET", "/api/v1/sectors", &w.admin, None).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["items"].as_array().unwrap().len(), 1, "{v}");
    assert_eq!(v["items"][0]["home"], true);
    assert_eq!(v["items"][0]["name"], home.sector.as_str());
    assert_eq!(v["items"][0]["state"], "connected");
    assert!(v["note"].as_str().unwrap().contains("admits its project"));

    // Refused: what is not a sector, the home sector's name, a credentials name that looks like
    // a file.
    for (body, why) in [
        (
            json!({ "name": "Rack B", "site": "site-b", "url": "https://b.example:8443", "credentials": "SITE_B" }),
            "invalid_sector",
        ),
        (
            json!({ "name": "rack-b1", "site": "site-b", "url": "http://b.example:8443", "credentials": "SITE_B" }),
            "invalid_sector",
        ),
        (
            json!({ "name": "rack-b1", "site": "site-b", "url": "https://b.example:8443", "credentials": "/etc/apelora/b.key" }),
            "invalid_sector",
        ),
        (
            json!({ "name": home.sector, "site": "site-b", "url": "https://b.example:8443", "credentials": "SITE_B" }),
            "already_exists",
        ),
    ] {
        let (st, b) = l
            .req("POST", "/api/v1/sectors", &w.admin, Some(body.clone()))
            .await;
        assert_eq!(code(&b), Some(why), "{body} → {st} {b}");
    }

    let other_site = if home.site == "site-b" {
        "site-c"
    } else {
        "site-b"
    };
    let (st, b) = l
        .req(
            "POST",
            "/api/v1/sectors",
            &w.admin,
            Some(json!({ "name": "rack-b1", "site": other_site, "url": "https://incus.b.example:8443/", "credentials": "SITE_B" })),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "{b}");
    assert_eq!(b["home"], false);
    assert_eq!(b["url"], "https://incus.b.example:8443", "{b}");
    assert_eq!(b["state"], "connected", "the mock sector answers: {b}");
    assert_eq!(
        b["credentialVars"],
        json!([
            "APELORA_SECTOR_SITE_B_CLIENT_CERT",
            "APELORA_SECTOR_SITE_B_CLIENT_KEY",
            "APELORA_SECTOR_SITE_B_SERVER_CERT"
        ])
    );
    let (st, b) = l
        .req(
            "POST",
            "/api/v1/sectors",
            &w.admin,
            Some(json!({ "name": "rack-b1", "site": other_site, "url": "https://incus.b.example:8443", "credentials": "SITE_B" })),
        )
        .await;
    assert_eq!(
        (st, code(&b)),
        (StatusCode::CONFLICT, Some("already_exists")),
        "{b}"
    );

    // A connected sector in another site lets the members report name it for a second
    // deployment (still not started).
    let (st, r) = l
        .req("GET", "/api/v1/cluster/members", &w.admin, None)
        .await;
    assert_eq!(st, StatusCode::OK, "{r}");
    assert_eq!(r["sites"]["connectedSites"], 2, "{r}");
    assert_eq!(r["sites"]["planned"], true, "{r}");
    assert!(
        r["sites"]["survival"].as_str().unwrap().contains("rack-b1"),
        "{r}"
    );

    // Forgetting it needs the name typed again, and is audited with the registration.
    let (st, b) = l
        .req(
            "DELETE",
            &super::tests::confirmed("/api/v1/sectors/rack-b1", "rack-b"),
            &w.admin,
            None,
        )
        .await;
    assert_eq!(
        (st, code(&b)),
        (StatusCode::BAD_REQUEST, Some("confirmation_mismatch")),
        "{b}"
    );
    let (st, b) = l
        .req(
            "DELETE",
            &super::tests::confirmed("/api/v1/sectors/rack-b1", "rack-b1"),
            &w.admin,
            None,
        )
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT, "{b}");
    let (st, b) = l
        .req(
            "DELETE",
            &super::tests::confirmed("/api/v1/sectors/rack-b1", "rack-b1"),
            &w.admin,
            None,
        )
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND, "{b}");
    let (_, v) = l.req("GET", "/api/v1/sectors", &w.admin, None).await;
    assert_eq!(v["items"].as_array().unwrap().len(), 1, "{v}");
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT action, target FROM audit_events WHERE action LIKE 'sector.%' ORDER BY id",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        rows,
        vec![
            ("sector.add".to_owned(), "sector:rack-b1".to_owned()),
            ("sector.remove".to_owned(), "sector:rack-b1".to_owned())
        ]
    );
}

#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn only_platform_administrators_register_sectors(pool: Pool) {
    let l = lab(pool);
    let w = world(&l).await;
    let viewer_id = l.user("sub-vic", "vic").await;
    let viewer = l.token("sub-vic", "vic");
    let (st, g) = l
        .grant(
            &w.admin,
            viewer_id,
            "viewer",
            json!({ "type": "project", "id": w.acme_prod }),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "{g}");
    let (st, b) = l.req("GET", "/api/v1/sectors", &viewer, None).await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{b}");
    let (st, b) = l
        .req(
            "POST",
            "/api/v1/sectors",
            &viewer,
            Some(json!({ "name": "rack-b1", "site": "site-b", "url": "https://b.example:8443", "credentials": "SITE_B" })),
        )
        .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{b}");
}

fn home_mock(l: &super::identity_tests::Lab) -> MockIncus {
    match &*l.state.provider {
        Provider::Mock(m) => m.clone(),
        Provider::Incus(_) => unreachable!("tests use the mock"),
    }
}

fn other_site() -> &'static str {
    if place().site == "site-b" {
        "site-c"
    } else {
        "site-b"
    }
}

async fn register(l: &super::identity_tests::Lab, admin: &str, name: &str) {
    let (st, b) = l
        .req(
            "POST",
            "/api/v1/sectors",
            admin,
            Some(json!({ "name": name, "site": other_site(), "url": format!("https://{name}.example:8443"), "credentials": "SITE_B" })),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "{b}");
}

/// ADR 0018, end to end through the router and the worker on the mock (MOCK VERIFIED): a
/// sector admits a project, the application is planned and deployed there, its instance runs in
/// that sector's cluster and not on the home sector, it stays there, and the sector cannot be
/// forgotten meanwhile.
#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn an_application_is_deployed_into_a_sector_that_admits_its_project_and_stays_there(
    pool: Pool,
) {
    let l = lab(pool.clone());
    let w = world(&l).await;
    let home = place();
    register(&l, &w.admin, "rack-b1").await;
    let design = |sector: Option<&str>| {
        let mut b = json!({ "project": "apelora", "document": {}, "modules": [super::tests::module("web-01")] });
        if let Some(s) = sector {
            b["sector"] = json!(s);
        }
        b
    };

    // Not admitted yet: only the home sector is offered, and asking for rack-b1 is refused.
    let (st, c) = l
        .req(
            "GET",
            "/api/v1/applications/shop/sectors?project=apelora",
            &w.admin,
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{c}");
    assert_eq!(c["current"], home.sector.as_str());
    assert_eq!(c["fixed"], false);
    assert_eq!(c["items"].as_array().unwrap().len(), 1, "{c}");
    let (st, b) = l
        .req(
            "POST",
            "/api/v1/applications/shop/plan",
            &w.admin,
            Some(design(Some("rack-b1"))),
        )
        .await;
    assert_eq!(
        (st, code(&b)),
        (StatusCode::FORBIDDEN, Some("sector_not_admitted")),
        "{b}"
    );
    let (st, b) = l
        .req(
            "POST",
            "/api/v1/applications/shop/plan",
            &w.admin,
            Some(design(Some("rack-zz"))),
        )
        .await;
    assert_eq!(
        (st, code(&b)),
        (StatusCode::BAD_REQUEST, Some("unknown_sector")),
        "{b}"
    );

    // An infrastructure administrator admits the project; the sector's identity sees it.
    let (st, s) = l
        .req(
            "PATCH",
            "/api/v1/sectors/rack-b1",
            &w.admin,
            Some(json!({ "projects": ["apelora", "apelora", "ghost"] })),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{s}");
    assert_eq!(s["projects"][0]["name"], "apelora");
    assert_eq!(s["projects"][0]["ready"], true, "{s}");
    assert_eq!(s["projects"][1]["name"], "ghost");
    assert_eq!(s["projects"][1]["ready"], false, "{s}");
    assert!(
        s["projects"][1]["detail"]
            .as_str()
            .unwrap()
            .contains("no project ghost"),
        "{s}"
    );
    let (st, b) = l
        .req(
            "PATCH",
            "/api/v1/sectors/rack-b1",
            &w.admin,
            Some(json!({ "projects": ["Not A Project"] })),
        )
        .await;
    assert_eq!(
        (st, code(&b)),
        (StatusCode::BAD_REQUEST, Some("invalid_sector"))
    );
    let (st, c) = l
        .req(
            "GET",
            "/api/v1/applications/shop/sectors?project=apelora",
            &w.admin,
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{c}");
    let names: Vec<&str> = c["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, [home.sector.as_str(), "rack-b1"]);

    // Volumes are not built in other sectors: refused before anything is saved.
    let mut with_volume = design(Some("rack-b1"));
    with_volume["modules"][0]["spec"]["volumes"] =
        json!([{ "name": "data", "path": "/data", "sizeMib": 64, "class": "data-local" }]);
    let (st, b) = l
        .req(
            "POST",
            "/api/v1/applications/shop/plan",
            &w.admin,
            Some(with_volume),
        )
        .await;
    assert_eq!(
        (st, code(&b)),
        (StatusCode::BAD_REQUEST, Some("sector_unsupported")),
        "{b}"
    );

    // Planned and deployed into rack-b1, with connections not enforced there.
    let mut planned = design(Some("rack-b1"));
    planned["connections"] = json!([]);
    let (st, plan) = l
        .req(
            "POST",
            "/api/v1/applications/shop/plan",
            &w.admin,
            Some(planned),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{plan}");
    assert_eq!(plan["items"][0]["action"], "create", "{plan}");
    let (st, d) = l
        .req(
            "POST",
            "/api/v1/applications/shop/deployments",
            &w.admin,
            Some(design(Some("rack-b1"))),
        )
        .await;
    assert_eq!(st, StatusCode::ACCEPTED, "{d}");
    assert_eq!(d["sector"], "rack-b1");
    let job = d["jobs"][0]["jobId"].as_str().unwrap().to_owned();
    super::tests::drain(&l.pool, &l.state.provider).await;
    let (st, j) = l
        .req("GET", &format!("/api/v1/jobs/{job}"), &w.admin, None)
        .await;
    assert_eq!(st, StatusCode::OK, "{j}");
    assert_eq!(
        (j["status"].as_str(), j["sector"].as_str()),
        (Some("succeeded"), Some("rack-b1")),
        "{j}"
    );

    let m = home_mock(&l);
    let there = Provider::Mock(m.sector("rack-b1"))
        .instance("apelora", "shop-web-01")
        .await
        .unwrap()
        .expect("created in rack-b1");
    assert_eq!(there.status, "Running");
    assert_eq!(
        Provider::Mock(m.clone())
            .instance("apelora", "shop-web-01")
            .await
            .unwrap(),
        None,
        "nothing on the home sector"
    );
    let (st, s) = l
        .req("GET", "/api/v1/applications/shop/status", &w.admin, None)
        .await;
    assert_eq!(st, StatusCode::OK, "{s}");
    assert_eq!(s["sector"], "rack-b1");
    assert_eq!(s["items"][0]["status"], "Running", "{s}");
    assert!(
        s["items"][0]["location"]
            .as_str()
            .unwrap()
            .starts_with("rack-b1-member-"),
        "{s}"
    );

    let (st, a) = l
        .req("GET", "/api/v1/applications/shop", &w.admin, None)
        .await;
    assert_eq!(st, StatusCode::OK, "{a}");
    assert_eq!(a["application"]["sector"], "rack-b1", "{a}");
    assert_eq!(a["application"]["deployment"]["status"], "running", "{a}");
    assert_eq!(a["modules"][0]["instances"][0]["status"], "Running", "{a}");

    // It stays: no sector named keeps it there; the home sector is refused; rack-b1 cannot be
    // forgotten while it lives there.
    let (st, d) = l
        .req(
            "POST",
            "/api/v1/applications/shop/deployments",
            &w.admin,
            Some(design(None)),
        )
        .await;
    assert_eq!(st, StatusCode::ACCEPTED, "{d}");
    assert_eq!(d["sector"], "rack-b1");
    assert_eq!(d["plan"]["items"][0]["action"], "keep", "{d}");
    let (st, b) = l
        .req(
            "POST",
            "/api/v1/applications/shop/deployments",
            &w.admin,
            Some(design(Some(home.sector.as_str()))),
        )
        .await;
    assert_eq!(
        (st, code(&b)),
        (StatusCode::CONFLICT, Some("sector_mismatch")),
        "{b}"
    );
    let (st, c) = l
        .req(
            "GET",
            "/api/v1/applications/shop/sectors?project=apelora",
            &w.admin,
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{c}");
    assert_eq!(
        (c["current"].as_str(), c["fixed"].as_bool()),
        (Some("rack-b1"), Some(true))
    );
    assert_eq!(c["items"].as_array().unwrap().len(), 1, "{c}");
    let (st, b) = l
        .req(
            "DELETE",
            &super::tests::confirmed("/api/v1/sectors/rack-b1", "rack-b1"),
            &w.admin,
            None,
        )
        .await;
    assert_eq!(
        (st, code(&b)),
        (StatusCode::CONFLICT, Some("sector_in_use")),
        "{b}"
    );

    // Moving its replicas between rack-b1's servers is not built: refused before anything starts.
    let (st, b) = l
        .req(
            "POST",
            "/api/v1/applications/shop/operations",
            &w.admin,
            Some(json!({ "action": "migrate", "target": "rack-b1-member-02", "confirmDisruption": true })),
        )
        .await;
    assert_eq!(
        (st, code(&b)),
        (StatusCode::CONFLICT, Some("sector_operation_unsupported")),
        "{b}"
    );

    // Stopping it works in rack-b1 too.
    let (st, o) = l
        .req(
            "POST",
            "/api/v1/applications/shop/operations",
            &w.admin,
            Some(json!({ "action": "stop", "confirmDisruption": true })),
        )
        .await;
    assert_eq!(st, StatusCode::ACCEPTED, "{o}");
    {
        super::tests::drain(&l.pool, &l.state.provider).await;
        let now = Provider::Mock(m.sector("rack-b1"))
            .instance("apelora", "shop-web-01")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(now.status, "Stopped", "{o}");
    }

    // Audited: the admitted projects and the deployment's sector.
    let rows: Vec<(String, serde_json::Value)> = sqlx::query_as(
        "SELECT action, detail FROM audit_events WHERE action IN ('sector.update', 'application.deploy.requested') ORDER BY id",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(rows[0].0, "sector.update");
    assert_eq!(rows[0].1["projects"]["after"], json!(["apelora", "ghost"]));
    assert!(
        rows.iter()
            .any(|(a, d)| a == "application.deploy.requested" && d["sector"] == "rack-b1"),
        "{rows:?}"
    );
}

/// ADR 0018: a sector admits environments by their Incus project, its administrator prepares the
/// project there, and quotas (counted on the home sector only) keep an environment at home.
#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn an_environment_deploys_into_a_sector_only_when_admitted_prepared_and_without_quotas(
    pool: Pool,
) {
    let l = lab(pool.clone());
    let w = world(&l).await;
    register(&l, &w.admin, "rack-b1").await;
    let designer_id = l.user("sub-dee", "dee").await;
    let (st, g) = l
        .grant(
            &w.admin,
            designer_id,
            "project-administrator",
            json!({ "type": "project", "id": w.acme_prod }),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "{g}");
    let dee = l.token("sub-dee", "dee");
    let project = "acme-prod-live";
    let body = json!({ "project": project, "document": {}, "modules": [super::tests::module("web-01")], "sector": "rack-b1" });

    // The project administrator cannot open a sector to their environment themselves.
    let (st, b) = l
        .req(
            "PATCH",
            "/api/v1/sectors/rack-b1",
            &dee,
            Some(json!({ "projects": [project] })),
        )
        .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{b}");
    let (st, b) = l
        .req(
            "POST",
            "/api/v1/applications/shop/plan",
            &dee,
            Some(body.clone()),
        )
        .await;
    assert_eq!(
        (st, code(&b)),
        (StatusCode::FORBIDDEN, Some("sector_not_admitted")),
        "{b}"
    );
    let (st, _) = l
        .req(
            "PATCH",
            "/api/v1/sectors/rack-b1",
            &w.admin,
            Some(json!({ "projects": [project] })),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let (st, c) = l
        .req(
            "GET",
            &format!("/api/v1/applications/shop/sectors?project={project}"),
            &dee,
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{c}");
    assert_eq!(c["items"].as_array().unwrap().len(), 2, "{c}");

    // Admitted, but the sector's administrator has not prepared the project there yet.
    let (st, b) = l
        .req(
            "POST",
            "/api/v1/applications/shop/plan",
            &dee,
            Some(body.clone()),
        )
        .await;
    assert_eq!(
        (st, code(&b)),
        (StatusCode::CONFLICT, Some("sector_not_ready")),
        "{b}"
    );
    let sector = home_mock(&l).sector("rack-b1");
    {
        let mut t = sector.tenancy();
        t.projects.insert(
            project.to_owned(),
            apelora_domain::tenancy::TenancyIncusProject {
                name: project.to_owned(),
                description: String::new(),
                config: [("restricted".to_owned(), "true".to_owned())].into(),
            },
        );
        let deploy = t
            .trust
            .get_mut(apelora_incus_adapter::MOCK_DEPLOY_FINGERPRINT)
            .unwrap();
        deploy.projects.push(project.to_owned());
    }
    let (st, plan) = l
        .req(
            "POST",
            "/api/v1/applications/shop/plan",
            &dee,
            Some(body.clone()),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{plan}");

    // A quota on the environment keeps it at home.
    let (st, env) = l
        .req(
            "GET",
            &format!("/api/v1/identity/projects/{}/environments", w.acme_prod),
            &w.admin,
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{env}");
    let env = env["items"][0]["id"].as_str().unwrap().to_owned();
    let (st, q) = l
        .req(
            "PUT",
            &format!("/api/v1/identity/quotas/environment/{env}"),
            &w.admin,
            Some(json!({ "instances": 5 })),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{q}");
    let (st, b) = l
        .req(
            "POST",
            "/api/v1/applications/shop/deployments",
            &dee,
            Some(body),
        )
        .await;
    assert_eq!(
        (st, code(&b)),
        (StatusCode::CONFLICT, Some("sector_quota_unsupported")),
        "{b}"
    );
    let queued: i64 = sqlx::query_scalar("SELECT count(*) FROM jobs")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(queued, 0, "nothing was queued");
}
