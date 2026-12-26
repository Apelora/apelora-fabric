// SPDX-License-Identifier: AGPL-3.0-only
// Secrets on their way into instances (ADR 0033), against PostgreSQL and the mock Incus: written
// before the first start and after a rebuild, taken away when the design drops them, and never in a
// job or an outcome. An instance without them does not start, whoever asks.

use apelora_domain::plan::{secrets_pending, spec_fingerprint};
use apelora_domain::{InstanceAction, SPEC_KEY};
use apelora_incus_adapter::{MockIncus, Provider};
use apelora_persistence::secrets::{Set, Value, Write, remove_in, set_in};
use apelora_persistence::{Outcome, claim_job, complete_job, create_application, enqueue_job};
use serde_json::json;

use super::*;
use crate::lifecycle::{Goal, run_with};

const NAME: &str = "shop-db-01";

fn keys() -> Result<Option<Keys>, String> {
    Keys::parse("AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE=").map(Some)
}

fn spec(alias: &str, version: Option<&str>) -> InstanceSpec {
    let secrets = version.map_or_else(
        || json!([]),
        |v| {
            json!([{ "secret": "db-password", "file": "password", "uid": 999, "gid": 998,
            "version": v }])
        },
    );
    serde_json::from_value(json!({
        "project": "apelora", "name": NAME, "kind": "container", "start": true,
        "source": { "protocol": "simplestreams", "server": "https://images.example", "alias": alias },
        "owner": { "application": "shop", "module": "db-01", "replica": 1 },
        "secrets": secrets,
    }))
    .expect("spec")
}

async fn set(pool: &Pool, value: &str) {
    let app = apelora_persistence::lifecycle::application_row(pool, "shop")
        .await
        .expect("read")
        .expect("application");
    let mut c = pool.acquire().await.expect("connection");
    let write = Write {
        by: "user:ada",
        by_name: "Ada",
        replace: true,
    };
    let keys = keys().expect("keys").expect("some");
    let value = Value(value.into());
    let done = set_in(&mut c, &keys, app.id, "db-password", &value, &write).await;
    assert!(matches!(done, Ok(Set::Done(_))));
}

/// Queues the job, runs it as the worker does, and returns how it ended.
async fn job(
    pool: &Pool,
    provider: &Provider,
    kind: &str,
    spec: &InstanceSpec,
    keys: KeySource<'_>,
) -> Outcome {
    let payload = serde_json::to_value(spec).expect("payload");
    enqueue_job(pool, kind, None, &payload, None)
        .await
        .expect("queue");
    let job = claim_job(pool, "test", 60)
        .await
        .expect("claim")
        .expect("a job");
    let goal = Goal::from_job(&job.kind, &job.payload)
        .expect("a lifecycle job")
        .expect("valid");
    let outcome = run_with(pool, provider, &job, "test", goal, keys)
        .await
        .expect("run");
    complete_job(pool, &job, "test", &outcome)
        .await
        .expect("complete");
    outcome
}

fn written(mock: &MockIncus) -> Option<Vec<(String, u32, u32, String)>> {
    mock.net()
        .secret_files
        .get(&format!("apelora/{NAME}"))
        .map(|files| {
            files
                .iter()
                .map(|f| {
                    let text = String::from_utf8(f.content.clone()).expect("text");
                    (f.file.clone(), f.uid, f.gid, text)
                })
                .collect()
        })
}

async fn state(provider: &Provider) -> Option<apelora_incus_adapter::InstanceState> {
    provider.instance("apelora", NAME).await.expect("read")
}

fn file(value: &str) -> Option<Vec<(String, u32, u32, String)>> {
    Some(vec![("password".into(), 999, 998, value.into())])
}

#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn secrets_are_written_before_the_first_start_again_after_a_change_and_removed_with_the_design(
    pool: Pool,
) {
    create_application(&pool, "shop").await.expect("app");
    set(&pool, "first value").await;
    let mock = MockIncus::default();
    let provider = Provider::Mock(mock.clone());

    let v1 = spec("debian/13", Some("aaaaaaaa-1"));
    let done = job(&pool, &provider, "instance.create", &v1, &keys).await;
    assert_eq!(done, Outcome::Succeeded);
    assert_eq!(written(&mock), file("first value"));
    let now = state(&provider).await.expect("exists");
    assert_eq!(now.status, "Running");
    assert_eq!(now.built_from, Some(spec_fingerprint(&v1)));

    // A replaced value: the same image, so nothing is rebuilt, and the file is written again.
    set(&pool, "second value").await;
    let v2 = spec("debian/13", Some("aaaaaaaa-2"));
    let done = job(&pool, &provider, "instance.rebuild", &v2, &keys).await;
    assert_eq!(done, Outcome::Succeeded);
    assert_eq!(written(&mock), file("second value"));
    assert!(mock.net().rebuilds.is_empty());

    // Another image takes the root disk, and the files with it: they are written again.
    let v3 = spec("debian/14", Some("aaaaaaaa-2"));
    let done = job(&pool, &provider, "instance.rebuild", &v3, &keys).await;
    assert_eq!(done, Outcome::Succeeded);
    assert_eq!(mock.net().rebuilds, [NAME]);
    assert_eq!(written(&mock), file("second value"));

    // The design needs no secret any more: the file goes, and the instance runs without it.
    let none = spec("debian/14", None);
    let done = job(&pool, &provider, "instance.rebuild", &none, &keys).await;
    assert_eq!(done, Outcome::Succeeded);
    assert_eq!(written(&mock), Some(vec![]));
    let now = state(&provider).await.expect("exists");
    assert_eq!(
        (now.status.as_str(), now.built_from),
        ("Running", Some(spec_fingerprint(&none)))
    );

    // Jobs name the secret and never hold it.
    let jobs: Vec<String> = sqlx::query_scalar("SELECT row_to_json(j)::text FROM jobs j")
        .fetch_all(&pool)
        .await
        .expect("jobs");
    assert!(jobs.iter().any(|j| j.contains("db-password")));
    assert!(!jobs.iter().any(|j| j.contains(" value")), "{jobs:?}");
}

#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn a_secret_that_cannot_be_opened_stops_the_job_before_anything_exists(pool: Pool) {
    create_application(&pool, "shop").await.expect("app");
    let mock = MockIncus::default();
    let provider = Provider::Mock(mock.clone());
    let v1 = spec("debian/13", Some("aaaaaaaa-1"));
    let refused = |o: Outcome| match o {
        Outcome::Rejected(why) => why,
        other => panic!("{other:?}"),
    };

    let why = refused(job(&pool, &provider, "instance.create", &v1, &keys).await);
    assert!(
        why.contains("secret db-password of application shop is not set"),
        "{why}"
    );
    set(&pool, "a value").await;
    let why = refused(job(&pool, &provider, "instance.create", &v1, &|| Ok(None)).await);
    assert!(why.contains("APELORA_SECRET_KEY_FILE"), "{why}");
    let other = || Keys::parse("AgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgI=").map(Some);
    let why = refused(job(&pool, &provider, "instance.create", &v1, &other).await);
    assert!(why.contains("does not hold key"), "{why}");
    assert!(!why.contains("a value"));
    assert!(state(&provider).await.is_none(), "nothing was created");

    // A running instance keeps running when its next version cannot have its secret.
    let done = job(&pool, &provider, "instance.create", &v1, &keys).await;
    assert_eq!(done, Outcome::Succeeded);
    let app = apelora_persistence::lifecycle::application_row(&pool, "shop")
        .await
        .expect("read")
        .expect("application");
    let mut c = pool.acquire().await.expect("connection");
    assert!(
        remove_in(&mut c, app.id, "db-password")
            .await
            .expect("remove")
    );
    drop(c);
    let v2 = spec("debian/13", Some("aaaaaaaa-2"));
    refused(job(&pool, &provider, "instance.rebuild", &v2, &keys).await);
    let now = state(&provider).await.expect("exists");
    assert_eq!(
        (now.status.as_str(), now.built_from),
        ("Running", Some(spec_fingerprint(&v1)))
    );
}

#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn an_instance_waiting_for_its_secrets_is_started_by_nobody_until_a_deployment_gives_them(
    pool: Pool,
) {
    create_application(&pool, "shop").await.expect("app");
    set(&pool, "a value").await;
    let mock = MockIncus::default();
    let provider = Provider::Mock(mock.clone());
    let v1 = spec("debian/13", Some("aaaaaaaa-1"));
    // The worker stopped right after it created the instance.
    provider.create_instance(&v1).await.expect("create");
    let now = state(&provider).await.expect("exists");
    assert_eq!(
        now.status, "Stopped",
        "created stopped, though the design starts it"
    );
    assert!(now.built_from.as_deref().is_some_and(secrets_pending));

    for kind in ["instance.start", "instance.restart"] {
        let done = job(&pool, &provider, kind, &v1, &keys).await;
        assert!(
            matches!(&done, Outcome::Rejected(why) if why.contains("not given its secrets")),
            "{kind}: {done:?}"
        );
    }
    let direct = provider
        .change_state("apelora", NAME, InstanceAction::Start, false)
        .await;
    assert!(direct.is_err_and(|e| e.to_string().contains("secrets")));

    // The same job again finishes it.
    let done = job(&pool, &provider, "instance.create", &v1, &keys).await;
    assert_eq!(done, Outcome::Succeeded);
    assert_eq!(written(&mock), file("a value"));

    // Stopped halfway through a rebuild for another image: the image is still rebuilt.
    let stop = provider
        .change_state("apelora", NAME, InstanceAction::Stop, true)
        .await;
    stop.expect("stop");
    let had = state(&provider).await.and_then(|s| s.built_from);
    let open = std::collections::BTreeMap::from([(
        SPEC_KEY.to_owned(),
        apelora_domain::plan::with_secrets_pending(had.as_deref()),
    )]);
    provider
        .apply_settings("apelora", NAME, &open, &[])
        .await
        .expect("mark");
    let v2 = spec("debian/14", Some("aaaaaaaa-1"));
    let done = job(&pool, &provider, "instance.rebuild", &v2, &keys).await;
    assert_eq!(done, Outcome::Succeeded);
    assert_eq!(mock.net().rebuilds, [NAME]);
    assert_eq!(written(&mock), file("a value"));
}

#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn a_rebuild_that_does_not_happen_leaves_an_instance_that_starts_as_it_was(pool: Pool) {
    create_application(&pool, "shop").await.expect("app");
    set(&pool, "a value").await;
    let mock = MockIncus::default();
    let provider = Provider::Mock(mock.clone());
    let v1 = spec("debian/13", Some("aaaaaaaa-1"));
    let done = job(&pool, &provider, "instance.create", &v1, &keys).await;
    assert_eq!(done, Outcome::Succeeded);

    // The image cannot be had, at any attempt.
    let v2 = spec("debian/14", Some("aaaaaaaa-1"));
    for _ in 0..2 {
        mock.net().rebuild_refusals = 1;
        let done = job(&pool, &provider, "instance.rebuild", &v2, &keys).await;
        assert!(
            matches!(&done, Outcome::Failed(why) if why.contains("registry unavailable")),
            "{done:?}"
        );
        sqlx::query("DELETE FROM jobs WHERE status = 'pending'")
            .execute(&pool)
            .await
            .expect("no second attempt by itself");
        let now = state(&provider).await.expect("exists");
        assert_eq!(
            (now.status.as_str(), now.built_from),
            ("Stopped", Some(spec_fingerprint(&v1)))
        );
    }
    // So the start that undoes the update brings it back, with the file it had.
    let done = job(&pool, &provider, "instance.start", &v1, &keys).await;
    assert_eq!(done, Outcome::Succeeded);
    assert_eq!(written(&mock), file("a value"));

    // A failure that took the files with the old disk: nothing starts it without them.
    mock.net().secret_files.clear();
    mock.net().rebuild_refusals = 1;
    job(&pool, &provider, "instance.rebuild", &v2, &keys).await;
    sqlx::query("DELETE FROM jobs WHERE status = 'pending'")
        .execute(&pool)
        .await
        .expect("no second attempt by itself");
    let done = job(&pool, &provider, "instance.start", &v1, &keys).await;
    assert!(matches!(done, Outcome::Rejected(_)), "{done:?}");
    // The next deployment finishes it.
    let done = job(&pool, &provider, "instance.rebuild", &v2, &keys).await;
    assert_eq!(done, Outcome::Succeeded);
    assert_eq!(written(&mock), file("a value"));
}

/// A module that runs as one instance is stopped only once its new image is on its server: a
/// registry that is down, or a tag that is gone, costs no time without it.
#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn an_instance_keeps_running_until_its_new_image_is_there(pool: Pool) {
    create_application(&pool, "shop").await.expect("app");
    let mock = MockIncus::default();
    let provider = Provider::Mock(mock.clone());
    let v1 = spec("debian/13", None);
    job(&pool, &provider, "instance.create", &v1, &keys).await;
    let before = state(&provider).await.expect("exists");
    let instances = async || provider.instances().await.expect("instances").len();
    let count = instances().await;

    let v2 = spec("debian/14", None);
    mock.net().create_refusals = vec![
        "Failed getting remote image info: Failed to run: skopeo inspect: no such host".into(),
    ];
    let done = job(&pool, &provider, "instance.rebuild", &v2, &keys).await;
    assert!(
        matches!(&done, Outcome::Failed(why) if why.contains("keeps running") && why.contains("no such host")),
        "{done:?}"
    );
    sqlx::query("DELETE FROM jobs WHERE status = 'pending'")
        .execute(&pool)
        .await
        .expect("no second attempt by itself");
    assert_eq!(state(&provider).await.as_ref(), Some(&before), "untouched");
    assert!(mock.net().rebuilds.is_empty());

    // The image can be had: fetched on the instance's own server, then used.
    mock.net().creations.clear();
    let done = job(&pool, &provider, "instance.rebuild", &v2, &keys).await;
    assert_eq!(done, Outcome::Succeeded);
    let fetched = mock.net().creations.clone();
    assert_eq!(fetched.len(), 1);
    assert_eq!(
        (fetched[0].1.as_str(), fetched[0].2.as_str()),
        ("debian/14", before.location.as_str())
    );
    assert_eq!(mock.net().rebuilds, [NAME]);
    assert_eq!(instances().await, count, "nothing is left of the fetch");

    // A project that has no room for one more instance is updated as before: stopped first.
    let v3 = spec("debian/15", None);
    mock.net().create_refusals =
        vec!["Reached maximum number of instances in project \"apelora\"".into()];
    let done = job(&pool, &provider, "instance.rebuild", &v3, &keys).await;
    assert_eq!(done, Outcome::Succeeded);
    assert_eq!(mock.net().rebuilds, [NAME, NAME]);

    // Settings alone need no image.
    let mut v4 = spec("debian/15", None);
    v4.config.insert("environment.MODE".into(), "blue".into());
    mock.net().creations.clear();
    let done = job(&pool, &provider, "instance.rebuild", &v4, &keys).await;
    assert_eq!(done, Outcome::Succeeded);
    assert!(mock.net().creations.is_empty());
}

/// An image from a registry where the organisation has an account is fetched with it, before the
/// first start and for an update; another application's organisation, and an instance of no
/// application, get nothing of it.
#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn an_image_is_fetched_with_the_account_of_the_applications_organisation(pool: Pool) {
    use apelora_persistence::registry_accounts::{Account, set_in};
    let app = create_application(&pool, "shop").await.expect("app");
    let org: uuid::Uuid = sqlx::query_scalar(
        "SELECT p.organization_id FROM applications a JOIN projects p ON p.id = a.project_id
         WHERE a.id = $1",
    )
    .bind(app.id)
    .fetch_one(&pool)
    .await
    .expect("organisation");
    let mut c = pool.acquire().await.expect("connection");
    let account = Account {
        server: "https://registry.example".into(),
        username: "puller".into(),
        password: "a registry password".into(),
    };
    let k = keys().expect("keys").expect("some");
    set_in(&mut c, &k, org, &account, ("user:ada", "Ada"))
        .await
        .expect("written")
        .expect("sealed");

    let from = |server: &str, tag: &str| {
        let mut s = spec(&format!("acme/shop:{tag}"), None);
        s.source.protocol = apelora_domain::ImageProtocol::Oci;
        s.source.server = server.into();
        s
    };
    let mock = MockIncus::default();
    let provider = Provider::Mock(mock.clone());
    let v1 = from("https://Registry.example/", "1");
    let done = job(&pool, &provider, "instance.create", &v1, &keys).await;
    assert_eq!(done, Outcome::Succeeded);
    let v2 = from("https://registry.example", "2");
    let done = job(&pool, &provider, "instance.rebuild", &v2, &keys).await;
    assert_eq!(done, Outcome::Succeeded);
    let logins = std::mem::take(&mut mock.net().logins);
    assert_eq!(
        logins.len(),
        3,
        "created, brought ahead, rebuilt: {logins:?}"
    );
    assert!(logins.iter().all(|(_, user)| user == "puller"));

    // Without the key file the module stays as it is, and the reason has no password in it.
    let v3 = from("https://registry.example", "3");
    let done = job(&pool, &provider, "instance.rebuild", &v3, &|| Ok(None)).await;
    let Outcome::Rejected(why) = done else {
        panic!("{done:?}")
    };
    assert!(why.contains("https://registry.example") && !why.contains("password"));
    assert_eq!(state(&provider).await.expect("exists").status, "Running");

    // Another registry, and an instance that belongs to no application.
    let done = job(
        &pool,
        &provider,
        "instance.rebuild",
        &from("https://ghcr.io", "4"),
        &keys,
    )
    .await;
    assert_eq!(done, Outcome::Succeeded);
    let mut nobody = from("https://registry.example", "1");
    (nobody.name, nobody.owner) = ("loose".into(), None);
    let done = job(&pool, &provider, "instance.create", &nobody, &keys).await;
    assert_eq!(done, Outcome::Succeeded);
    assert!(mock.net().logins.is_empty());

    // Once a mirror stands in for the registry, an account set before is not even opened: without
    // the key file the update goes on. The rules are the process's: no other test uses the name.
    const BEHIND: &str = "https://behind-a-mirror.example";
    let account = Account {
        server: BEHIND.into(),
        ..account
    };
    set_in(&mut c, &k, org, &account, ("user:ada", "Ada"))
        .await
        .expect("written")
        .expect("sealed");
    apelora_incus_adapter::set_image_mirrors(
        apelora_domain::images::ImageMirrors::parse(
            &format!("{BEHIND}=https://mirror.example"),
            false,
        )
        .expect("rules"),
    );
    let v5 = from(BEHIND, "5");
    let done = job(&pool, &provider, "instance.rebuild", &v5, &|| Ok(None)).await;
    assert_eq!(done, Outcome::Succeeded);
    assert!(mock.net().logins.is_empty());
}
