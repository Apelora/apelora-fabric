// Volume exports through the real router, against PostgreSQL and the mock Incus (ADR 0028):
// an export of a backup is queued as a `volume.export` job with its audit row, refused while
// exports are not configured; a volume's exports are listed; an import needs the file name typed
// and a backup pool, and is queued as a `volume.import` job. Each route is checked for who may use
// it (another tenant's application answers 404, missing permission 403, no token 401). The work
// itself is tested in the worker (`export_tests.rs`).

use serde_json::{Value, json};

use super::identity_tests::Lab;
use super::storage_tests::{VOLUME, deployed_shop, job_status};
use super::*;

/// A backup of the shop's database volume, taken through the API.
async fn backup(l: &Lab, token: &str) -> String {
    let (st, b) = l
        .req("POST", &format!("{VOLUME}/backups"), token, None)
        .await;
    assert_eq!(st, StatusCode::ACCEPTED, "{b}");
    super::manage_tests::settle(l).await;
    assert_eq!(job_status(l, &b["jobId"]).await.0, "succeeded");
    let (_, list) = l
        .req("GET", &format!("{VOLUME}/backups"), token, None)
        .await;
    list["items"][0]["name"]
        .as_str()
        .expect("a backup")
        .to_owned()
}

/// Records an export of `backup` as the worker would, and returns its id.
async fn recorded_export(l: &Lab, backup: &str) -> uuid::Uuid {
    let id = uuid::Uuid::new_v4();
    let short = &id.simple().to_string()[..8];
    let location = format!("shop/shop-db-01-data/{backup}.{short}.tar.gz.age");
    let recipients = vec!["age1examplerecipient".to_owned()];
    let recorded = apelora_persistence::exports::record_export(
        &l.pool,
        &apelora_persistence::exports::NewExport {
            id,
            application: "shop",
            project: "acme-prod-live",
            module: "db-01",
            source: "shop-db-01-data",
            backup,
            backup_taken_at: time::OffsetDateTime::now_utc(),
            size_mib: 1024,
            target: "directory",
            location: &location,
            bucket: None,
            object_version: None,
            retain_until: None,
            archive_bytes: 4096,
            archive_sha256: &"a".repeat(64),
            encrypted_bytes: 4300,
            encrypted_sha256: &"b".repeat(64),
            recipients: &recipients,
            scheduled: false,
        },
    )
    .await
    .expect("record");
    assert!(recorded);
    id
}

async fn job(l: &Lab, id: &Value) -> apelora_persistence::JobView {
    let id: uuid::Uuid = id.as_str().expect("job id").parse().expect("uuid");
    apelora_persistence::get_job(&l.pool, id)
        .await
        .expect("job")
}

async fn audited(l: &Lab, action: &str, job: &Value) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM audit_events WHERE action = $1 AND detail->>'jobId' = $2",
    )
    .bind(action)
    .bind(job.as_str().unwrap_or_default())
    .fetch_one(&l.pool)
    .await
    .expect("audit")
}

#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn a_backup_is_exported_and_an_export_imported_through_queued_jobs(pool: Pool) {
    let (mut l, _mock, s) = deployed_shop(pool).await;
    let o = s.owner.clone();
    let name = backup(&l, &o).await;
    let export = format!("{VOLUME}/backups/{name}/export");

    // Without an export directory the control plane refuses, and says what to set.
    let (st, list) = l.req("GET", &format!("{VOLUME}/exports"), &o, None).await;
    assert_eq!(st, StatusCode::OK, "{list}");
    assert_eq!(list, json!({ "configured": false, "items": [] }));
    let (st, e) = l.req("POST", &export, &o, None).await;
    assert_eq!(
        (st, e["error"]["code"].as_str()),
        (StatusCode::CONFLICT, Some("export_not_configured")),
        "{e}"
    );
    assert!(
        e["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("APELORA_EXPORT_DIR")
    );

    // Configured: an unknown backup is 404, a known one is queued with its audit row.
    l.state = l.state.clone().with_exports(true);
    let (st, _) = l
        .req("POST", &format!("{VOLUME}/backups/nope/export"), &o, None)
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, a) = l.req("POST", &export, &o, None).await;
    assert_eq!(st, StatusCode::ACCEPTED, "{a}");
    let j = job(&l, &a["jobId"]).await;
    assert_eq!(j.kind, "volume.export");
    assert_eq!(
        j.payload,
        json!({ "application": "shop", "project": "acme-prod-live", "module": "db-01",
            "volume": "shop-db-01-data", "backup": name })
    );
    assert_eq!(
        audited(&l, "application.volume.export.requested", &a["jobId"]).await,
        1
    );

    // The list shows what the worker recorded.
    let id = recorded_export(&l, &name).await;
    let (st, list) = l.req("GET", &format!("{VOLUME}/exports"), &o, None).await;
    assert_eq!(st, StatusCode::OK, "{list}");
    assert_eq!(list["configured"], json!(true));
    assert_eq!(list["target"], json!("directory"));
    assert_eq!(list.get("retainDays"), None, "a directory has no retention");
    let item = &list["items"][0];
    assert_eq!(item.get("retainUntil"), None);
    assert_eq!(item["id"], json!(id));
    assert_eq!(item["backup"], json!(name));
    assert_eq!(item["target"], json!("directory"));
    assert_eq!(item["recipients"], json!(["age1examplerecipient"]));
    assert_eq!(item["prunedAt"], Value::Null);
    let file = item["file"].as_str().expect("file").to_owned();
    let typed = file.rsplit('/').next().expect("name").to_owned();

    // Import: the file name must be typed; an unknown export is 404.
    let import = format!("{VOLUME}/exports/{id}/import");
    let (st, e) = l
        .req(
            "POST",
            &import,
            &o,
            Some(json!({ "confirm": "shop-db-01-data" })),
        )
        .await;
    assert_eq!(
        (st, e["error"]["code"].as_str()),
        (StatusCode::BAD_REQUEST, Some("confirmation_mismatch")),
        "{e}"
    );
    let (st, _) = l
        .req(
            "POST",
            &format!("{VOLUME}/exports/{}/import", uuid::Uuid::new_v4()),
            &o,
            Some(json!({ "confirm": typed })),
        )
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, i) = l
        .req("POST", &import, &o, Some(json!({ "confirm": typed })))
        .await;
    assert_eq!(st, StatusCode::ACCEPTED, "{i}");
    let j = job(&l, &i["jobId"]).await;
    assert_eq!(j.kind, "volume.import");
    assert_eq!(j.payload["export"], json!(id));
    assert_eq!(j.payload["backupPool"], json!("mock-backup"));
    assert_eq!(j.payload["member"], json!("mock-member-01"));
    let backup_name = j.payload["backupName"].as_str().expect("backup name");
    assert!(
        backup_name.starts_with("shop-db-01-data-im-"),
        "{backup_name}"
    );
    assert_eq!(
        audited(&l, "application.volume.import.requested", &i["jobId"]).await,
        1
    );

    // An export of another volume of the application is not this volume's.
    let (st, _) = l
        .req(
            "POST",
            &format!("/api/v1/applications/shop/volumes/other/exports/{id}/import"),
            &o,
            Some(json!({ "confirm": typed })),
        )
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // Without a backup pool there is nowhere to import into.
    l.state = l.state.clone().with_backup_pool(None);
    let (st, e) = l
        .req("POST", &import, &o, Some(json!({ "confirm": typed })))
        .await;
    assert_eq!(
        (st, e["error"]["code"].as_str()),
        (StatusCode::CONFLICT, Some("backup_pool_missing")),
        "{e}"
    );
}

#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn export_routes_check_the_exact_application_and_the_permission(pool: Pool) {
    let (mut l, _mock, s) = deployed_shop(pool).await;
    l.state = l.state.clone().with_exports(true);
    let name = backup(&l, &s.owner).await;
    let id = recorded_export(&l, &name).await;
    let list = format!("{VOLUME}/exports");
    let export = format!("{VOLUME}/backups/{name}/export");
    let import = format!("{VOLUME}/exports/{id}/import");
    let body = json!({ "confirm": "x" });

    // Another organisation's owner: the volume does not exist for them.
    let bob = l.user("sub-bob", "bob").await;
    l.grant(
        &s.w.admin,
        bob,
        "organization-owner",
        json!({ "type": "organization", "id": s.w.other }),
    )
    .await;
    let other = l.token("sub-bob", "bob");
    for (method, path, b) in [
        ("GET", &list, None),
        ("POST", &export, None),
        ("POST", &import, Some(body.clone())),
    ] {
        let (st, _) = l.req(method, path, &other, b).await;
        assert_eq!(st, StatusCode::NOT_FOUND, "{method} {path}");
    }

    // A viewer lists the exports but may not export or import.
    let vic = l.user("sub-vic", "vic").await;
    l.grant(
        &s.w.admin,
        vic,
        "viewer",
        json!({ "type": "organization", "id": s.w.acme }),
    )
    .await;
    let viewer = l.token("sub-vic", "vic");
    let (st, _) = l.req("GET", &list, &viewer, None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = l.req("POST", &export, &viewer, None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = l.req("POST", &import, &viewer, Some(body.clone())).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let jobs: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM jobs WHERE kind IN ('volume.export', 'volume.import')",
    )
    .fetch_one(&l.pool)
    .await
    .expect("jobs");
    assert_eq!(jobs, 0, "nothing was queued for refused requests");

    // No token.
    for (method, path) in [("GET", &list), ("POST", &export), ("POST", &import)] {
        let (st, _) = super::tests::send(l.state.clone(), method, path, "", None, None).await;
        assert_eq!(st, StatusCode::UNAUTHORIZED, "{method} {path}");
    }
}

#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn exports_to_an_object_store_are_listed_with_their_bucket_version_and_retention(pool: Pool) {
    let (mut l, _mock, s) = deployed_shop(pool).await;
    let o = s.owner.clone();
    let name = backup(&l, &o).await;
    l.state = l
        .state
        .clone()
        .with_exports(true)
        .with_export_store(Some(30));
    let id = uuid::Uuid::new_v4();
    let short = &id.simple().to_string()[..8];
    let key = format!("shop/shop-db-01-data/{name}.{short}.tar.gz.age");
    // To the second, as the worker records it: PostgreSQL keeps microseconds and a Linux clock
    // gives nanoseconds, so an unrounded time would not read back equal.
    let until = (time::OffsetDateTime::now_utc() + time::Duration::days(30))
        .replace_nanosecond(0)
        .expect("whole second");
    apelora_persistence::exports::record_export(
        &l.pool,
        &apelora_persistence::exports::NewExport {
            id,
            application: "shop",
            project: "acme-prod-live",
            module: "db-01",
            source: "shop-db-01-data",
            backup: &name,
            backup_taken_at: time::OffsetDateTime::now_utc(),
            size_mib: 1024,
            target: "object-store",
            location: &key,
            bucket: Some("apelora-exports"),
            object_version: Some("v-1"),
            retain_until: Some(until),
            archive_bytes: 4096,
            archive_sha256: &"a".repeat(64),
            encrypted_bytes: 4300,
            encrypted_sha256: &"b".repeat(64),
            recipients: &["age1examplerecipient".to_owned()],
            scheduled: false,
        },
    )
    .await
    .expect("record");
    let (st, list) = l.req("GET", &format!("{VOLUME}/exports"), &o, None).await;
    assert_eq!(st, StatusCode::OK, "{list}");
    assert_eq!(list["target"], json!("object-store"));
    assert_eq!(list["retainDays"], json!(30));
    let item = &list["items"][0];
    assert_eq!(item["target"], json!("object-store"));
    assert_eq!(item["file"], json!(key));
    assert_eq!(item["bucket"], json!("apelora-exports"));
    assert_eq!(item["versionId"], json!("v-1"));
    assert_eq!(item["retainUntil"], json!(super::admin::rfc3339(until)));

    // It is imported the same way as a file from a directory: its name typed.
    let typed = key.rsplit('/').next().expect("name");
    let (st, i) = l
        .req(
            "POST",
            &format!("{VOLUME}/exports/{id}/import"),
            &o,
            Some(json!({ "confirm": typed })),
        )
        .await;
    assert_eq!(st, StatusCode::ACCEPTED, "{i}");
}
