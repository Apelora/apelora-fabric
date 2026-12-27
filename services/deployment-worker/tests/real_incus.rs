// SPDX-License-Identifier: AGPL-3.0-only
//! REAL INCUS TESTED evidence: instance lifecycle through the job queue against a disposable
//! Incus cluster. Ignored by default; run only against the throwaway test cluster:
//!
//! ```sh
//! bash scripts/test-cluster/up.sh && source ~/.config/apelora/test-cluster/env
//! DATABASE_URL=… cargo test -p apelora-deployment-worker --test real_incus -- --ignored --test-threads 1
//! ```
//!
//! Every test creates uniquely named instances in the deploy project and deletes them again.

use apelora_deployment_worker::run_once;
use apelora_domain::ProviderMode;
use apelora_incus_adapter::{InstanceState, Provider, config::provider_from_env};
use apelora_persistence::{JobView, Pool, enqueue_job, get_job};
use serde_json::{Value, json};

fn real_incus() -> Provider {
    let provider = provider_from_env(|k| std::env::var(k).ok()).expect("Incus configuration");
    assert_eq!(
        provider.mode(),
        ProviderMode::Incus,
        "APELORA_INCUS_URL is not set: these tests never run against the mock"
    );
    provider
}

fn project() -> String {
    std::env::var("APELORA_DEPLOY_PROJECTS")
        .ok()
        .and_then(|p| p.split(',').next().map(str::to_owned))
        .unwrap_or_else(|| "apelora".into())
}

fn unique(prefix: &str) -> String {
    format!(
        "{prefix}-{}",
        &uuid::Uuid::new_v4().simple().to_string()[..8]
    )
}

/// Runs the worker until the job is final, including retries after backoff (a VM still
/// booting may ignore its first shutdown request, for example), for at most ten minutes.
async fn finish(pool: &Pool, provider: &Provider, kind: &str, payload: &Value) -> JobView {
    let id = enqueue_job(pool, kind, None, payload, None)
        .await
        .expect("enqueue")
        .id();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(600);
    loop {
        while run_once(pool, provider, "real-incus-test")
            .await
            .expect("run")
        {}
        let job = get_job(pool, id).await.expect("job");
        if matches!(job.status.as_str(), "succeeded" | "failed") {
            return job;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "{kind} still {} after ten minutes: {:?}",
            job.status,
            job.last_error
        );
        if let Some(e) = &job.last_error {
            eprintln!("{kind}: attempt {} will be retried: {e}", job.attempts);
        }
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    }
}

async fn converge(pool: &Pool, provider: &Provider, kind: &str, payload: &Value) {
    let job = finish(pool, provider, kind, payload).await;
    assert_eq!(job.status, "succeeded", "{kind}: {:?}", job.last_error);
}

async fn status(provider: &Provider, project: &str, name: &str) -> Option<InstanceState> {
    provider.instance(project, name).await.expect("instance")
}

/// create (started) → stop → start → delete, checking Incus's own view after every step.
/// Returns the image fingerprint and architecture Incus used.
async fn lifecycle(pool: Pool, kind: &str, source: Value) -> (String, String) {
    let provider = real_incus();
    let project = project();
    let name = unique("apl-it");
    let target = json!({ "project": project, "name": name });
    let spec =
        json!({ "project": project, "name": name, "kind": kind, "source": source, "start": true });

    converge(&pool, &provider, "instance.create", &spec).await;
    let created = status(&provider, &project, &name).await.expect("created");
    assert_eq!(
        (created.status.as_str(), created.managed),
        ("Running", true)
    );
    let image = created
        .base_image
        .clone()
        .expect("Incus records the base image");
    eprintln!(
        "{project}/{name}: {kind} on {} from image {image}",
        created.architecture
    );

    // Creating again converges without another Incus call, also when pinned to what Incus
    // reports; a different pin is refused, not "fixed".
    converge(&pool, &provider, "instance.create", &spec).await;
    let mut pinned = spec.clone();
    pinned["architectures"] = json!([created.architecture]);
    if spec["source"]["protocol"] == "simplestreams" {
        pinned["source"]["fingerprint"] = json!(image);
    }
    converge(&pool, &provider, "instance.create", &pinned).await;
    let mut other = spec.clone();
    other["architectures"] = json!([if created.architecture == "x86_64" {
        "aarch64"
    } else {
        "x86_64"
    }]);
    let job = finish(&pool, &provider, "instance.create", &other).await;
    assert_eq!(job.status, "failed");
    assert_eq!(job.attempts, 1, "refused without retrying");

    converge(&pool, &provider, "instance.stop", &target).await;
    assert_eq!(
        status(&provider, &project, &name).await.map(|s| s.status),
        Some("Stopped".into())
    );
    converge(&pool, &provider, "instance.start", &target).await;
    assert_eq!(
        status(&provider, &project, &name).await.map(|s| s.status),
        Some("Running".into())
    );

    // Deleting a running instance stops it first; deleting twice is a no-op.
    converge(&pool, &provider, "instance.delete", &target).await;
    assert_eq!(status(&provider, &project, &name).await, None);
    converge(&pool, &provider, "instance.delete", &target).await;
    (image, created.architecture)
}

#[ignore = "needs a disposable Incus: scripts/test-cluster/up.sh"]
#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn system_container_lifecycle(pool: Pool) {
    let source = json!({ "protocol": "simplestreams", "server": "https://images.linuxcontainers.org", "alias": "debian/13" });
    let (image, architecture) = lifecycle(pool.clone(), "container", source.clone()).await;

    // A new instance pinned to that fingerprint is built from exactly that image.
    let provider = real_incus();
    let project = project();
    let name = unique("apl-pin");
    let mut pinned = source;
    pinned["fingerprint"] = json!(image);
    let spec = json!({ "project": project, "name": name, "kind": "container", "source": pinned,
                       "architectures": [architecture], "start": false });
    converge(&pool, &provider, "instance.create", &spec).await;
    let created = status(&provider, &project, &name).await.expect("created");
    assert_eq!(created.base_image.as_deref(), Some(image.as_str()));
    assert_eq!(created.status, "Stopped");
    converge(
        &pool,
        &provider,
        "instance.delete",
        &json!({ "project": project, "name": name }),
    )
    .await;
}

/// A spec no member can run is refused before anything is created.
#[ignore = "needs a disposable Incus: scripts/test-cluster/up.sh"]
#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn unsupported_architecture_is_refused_before_creating(pool: Pool) {
    let provider = real_incus();
    let project = project();
    let members = provider.cluster_members().await.expect("members");
    let other = if members.iter().any(|m| m.architecture == "x86_64") {
        "riscv64"
    } else {
        "x86_64"
    };
    let name = unique("apl-arch");
    let spec = json!({ "project": project, "name": name, "kind": "container", "start": true,
                       "source": { "protocol": "simplestreams", "server": "https://images.linuxcontainers.org", "alias": "debian/13" },
                       "architectures": [other] });
    let job = finish(&pool, &provider, "instance.create", &spec).await;
    assert_eq!((job.status.as_str(), job.attempts), ("failed", 1));
    assert!(
        job.last_error
            .as_deref()
            .is_some_and(|e| e.contains("supported architecture")),
        "{:?}",
        job.last_error
    );
    assert_eq!(status(&provider, &project, &name).await, None);
}

/// Issue #84: a pin declared for another architecture than its image's is refused before
/// anything is created. Needs `APELORA_TEST_PINNED_IMAGE`: the fingerprint of a build of
/// `debian/13` on images.linuxcontainers.org (the test skips without it). Its architecture is
/// read from Incus, or from the image server when Incus does not hold the image.
#[ignore = "needs a disposable Incus: scripts/test-cluster/up.sh"]
#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn a_pin_declared_for_another_architecture_is_refused_before_creating(pool: Pool) {
    let Ok(fingerprint) = std::env::var("APELORA_TEST_PINNED_IMAGE") else {
        eprintln!("APELORA_TEST_PINNED_IMAGE is not set: skipped");
        return;
    };
    let provider = real_incus();
    let project = project();
    let name = unique("apl-pin-arch");
    let mut spec = json!({ "project": project, "name": name, "kind": "container", "start": true,
                           "source": { "protocol": "simplestreams", "server": "https://images.linuxcontainers.org",
                                       "alias": "debian/13", "fingerprint": fingerprint } });
    let image = provider
        .image_architecture(&serde_json::from_value(spec.clone()).expect("spec"))
        .await
        .expect("read")
        .expect("Incus or the image server knows the image");
    let other = if image == "x86_64" {
        "aarch64"
    } else {
        "x86_64"
    };
    eprintln!("{fingerprint} is built for {image}; declared {other}");
    spec["architectures"] = json!([other]);
    let job = finish(&pool, &provider, "instance.create", &spec).await;
    assert_eq!((job.status.as_str(), job.attempts), ("failed", 1));
    assert_eq!(
        job.last_error,
        Some(format!(
            "image {fingerprint} is built for {image}, not for the declared {other}; nothing was created"
        ))
    );
    assert_eq!(status(&provider, &project, &name).await, None);
}

#[ignore = "needs a disposable Incus: scripts/test-cluster/up.sh"]
#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn oci_container_lifecycle(pool: Pool) {
    lifecycle(
        pool,
        "container",
        json!({ "protocol": "oci", "server": "https://docker.io", "alias": "library/nginx:1.29" }),
    )
    .await;
}

/// Pinned by the registry's multi-architecture index digest (nginx 1.29 as of 2026-10-20);
/// Incus resolves the platform's manifest from it.
#[ignore = "needs a disposable Incus: scripts/test-cluster/up.sh"]
#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn oci_container_pinned_by_digest_lifecycle(pool: Pool) {
    lifecycle(
        pool,
        "container",
        json!({ "protocol": "oci", "server": "https://docker.io",
                "alias": "library/nginx@sha256:1881968aff6f7cdcc4b888c00a11f4ce241ad7ec957e0cb4a9e19e93a3ff87ea" }),
    )
    .await;
}

#[ignore = "needs a disposable Incus with nested virtualisation: scripts/test-cluster/up.sh"]
#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn virtual_machine_lifecycle(pool: Pool) {
    lifecycle(
        pool,
        "virtual-machine",
        json!({ "protocol": "simplestreams", "server": "https://images.linuxcontainers.org", "alias": "debian/13" }),
    )
    .await;
}

/// The worker refuses to stop or delete an instance it did not create.
#[ignore = "needs a disposable Incus: scripts/test-cluster/up.sh"]
#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn unowned_instances_are_refused(pool: Pool) {
    let provider = real_incus();
    let Ok(name) = std::env::var("APELORA_TEST_UNOWNED_INSTANCE") else {
        panic!(
            "set APELORA_TEST_UNOWNED_INSTANCE to an instance in the deploy project that Apelora did not create"
        );
    };
    let project = project();
    let before = status(&provider, &project, &name)
        .await
        .expect("the unowned instance exists");
    assert!(!before.managed);
    let target = json!({ "project": project, "name": name });
    for kind in ["instance.stop", "instance.delete"] {
        let job = finish(&pool, &provider, kind, &target).await;
        assert_eq!(job.status, "failed", "{kind}");
        assert_eq!(job.attempts, 1, "{kind}: refused without retrying");
    }
    assert_eq!(status(&provider, &project, &name).await, Some(before));
}

/// Every catalog runtime runs: the requests come from the catalog itself
/// (`npm run -s runtime-requests -w @apelora/module-catalog > requests.json`).
#[ignore = "needs a disposable Incus and APELORA_TEST_CATALOG_REQUESTS"]
#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn catalog_runtimes_run(pool: Pool) {
    let path = std::env::var("APELORA_TEST_CATALOG_REQUESTS")
        .expect("APELORA_TEST_CATALOG_REQUESTS: a file written by the runtime-requests script");
    let entries: Vec<Value> =
        serde_json::from_str(&std::fs::read_to_string(&path).expect("read requests"))
            .expect("json");
    assert!(!entries.is_empty(), "the catalog has no runtimes");
    let provider = real_incus();
    let project = project();
    let volume_pool = std::env::var("APELORA_TEST_VOLUME_POOL").unwrap_or_else(|_| "local".into());
    let app = "apl-catalog-test";
    for entry in entries {
        let name = unique("apl-cat");
        let mut spec = entry["request"].clone();
        spec["project"] = json!(project);
        spec["name"] = json!(name);
        spec["owner"] = json!({ "application": app, "module": entry["class"], "replica": 1 });
        // The control plane picks the pool from the volume class; here it is the test pool.
        for v in spec
            .get_mut("volumes")
            .and_then(Value::as_array_mut)
            .into_iter()
            .flatten()
        {
            v["pool"] = json!(volume_pool);
        }
        for f in spec
            .get_mut("secrets")
            .and_then(Value::as_array_mut)
            .into_iter()
            .flatten()
        {
            f["version"] = json!(generated_secret(&pool, app, &f["secret"]).await.0);
        }
        converge(&pool, &provider, "instance.create", &spec).await;
        let s = status(&provider, &project, &name).await.expect("created");
        assert_eq!((s.status.as_str(), s.managed), ("Running", true), "{entry}");
        if let Some(check) = entry["check"].as_str() {
            // The software takes a while to start; its settings must be the ones asked for.
            let command = ["sh".to_owned(), "-c".to_owned(), check.to_owned()];
            let mut passed = false;
            for _ in 0..30 {
                let run = provider
                    .run_probe(&project, &name, &command, 0, 10)
                    .await
                    .expect("run the check");
                if run.exit == Some(0) {
                    passed = true;
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_secs(3)).await;
            }
            assert!(
                passed,
                "{}: the check never passed: {check}",
                entry["class"]
            );
        }
        eprintln!(
            "{} {}: running on {} ({}) from image {}{}",
            entry["class"],
            entry["config"],
            s.location,
            s.architecture,
            s.base_image.as_deref().unwrap_or("?"),
            if entry["check"].is_string() {
                ", its check passed inside"
            } else {
                ""
            }
        );
        let member = Some(s.location.clone()).filter(|m| !m.is_empty() && m != "none");
        converge(
            &pool,
            &provider,
            "instance.delete",
            &json!({ "project": project, "name": name }),
        )
        .await;
        for v in spec["volumes"].as_array().into_iter().flatten() {
            let volume = format!("{name}-{}", v["name"].as_str().expect("volume name"));
            provider
                .delete_volume(&project, &volume_pool, member.as_deref(), &volume, app)
                .await
                .expect("delete the test volume");
        }
    }
}

/// Sets a secret of the application to a value nobody sees, sealed with the key file the worker
/// opens it with (`APELORA_SECRET_KEY_FILE`). Returns the version instances are made with, and the
/// value.
async fn generated_secret(pool: &Pool, application: &str, name: &Value) -> (String, String) {
    use apelora_persistence::secrets::{Keys, Set, Value as Secret, Write, set_in};
    let file = std::env::var("APELORA_SECRET_KEY_FILE")
        .expect("APELORA_SECRET_KEY_FILE: a key file made for this run");
    let keys = Keys::load(std::path::Path::new(&file)).expect("key file");
    let app = apelora_persistence::ensure_application(pool, application)
        .await
        .expect("application");
    let text = uuid::Uuid::new_v4().simple().to_string();
    let value = Secret(text.clone().into_bytes());
    let write = Write {
        by: "test",
        by_name: "test",
        replace: true,
    };
    let mut c = pool.acquire().await.expect("connection");
    let name = name.as_str().expect("secret name");
    match set_in(&mut c, &keys, app.id, name, &value, &write).await {
        Ok(Set::Done(s)) => (s.stamp(), text),
        _ => panic!("the secret was not set"),
    }
}

/// A secret follows its instance (ADR 0033): written before the first start, written again with its
/// new value when the image is rebuilt, and gone once the design drops it. An instance that never got
/// it is started by nobody.
#[ignore = "needs a disposable Incus and a key file in APELORA_SECRET_KEY_FILE"]
#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn a_secret_follows_its_instance_through_a_rebuild_and_leaves_with_the_design(pool: Pool) {
    let provider = real_incus();
    let project = project();
    let (name, half) = (unique("apl-sec"), unique("apl-sec"));
    let app = "apl-secret-test";
    let secret = json!("api-key");
    let spec = |name: &str, alias: &str, version: Option<&str>| {
        let secrets = version.map_or_else(
            || json!([]),
            |v| json!([{ "secret": "api-key", "file": "key", "uid": 101, "gid": 102, "version": v }]),
        );
        json!({ "project": project, "name": name, "kind": "container", "start": true,
            "source": { "protocol": "simplestreams", "server": "https://images.linuxcontainers.org",
                "alias": alias },
            "owner": { "application": app, "module": "web-01", "replica": 1 }, "secrets": secrets })
    };
    // Whether the instance runs `release` and has `value` in the file, for its reader only.
    let has = async |release: &str, value: &str| {
        let command = format!(
            "[ \"$(stat -c '%a %u:%g' /etc/apelora/secrets/key)\" = '400 101:102' ] && [ \"$(cat /etc/apelora/secrets/key)\" = {value} ] && grep -q '^VERSION_ID={release}' /etc/os-release"
        );
        let command = ["sh".to_owned(), "-c".to_owned(), command];
        let run = provider.run_probe(&project, &name, &command, 0, 10).await;
        run.expect("look inside").exit == Some(0)
    };
    let (v1, one) = generated_secret(&pool, app, &secret).await;
    let first = spec(&name, "alpine/3.24", Some(&v1));
    converge(&pool, &provider, "instance.create", &first).await;
    assert!(has("3.24", &one).await, "written before the first start");

    let (v2, two) = generated_secret(&pool, app, &secret).await;
    let second = spec(&name, "alpine/3.25", Some(&v2));
    converge(&pool, &provider, "instance.rebuild", &second).await;
    assert!(has("3.25", &two).await, "written again with the new image");
    assert!(!has("3.25", &one).await);

    // The image cannot be had: it is fetched before anything stops, so the instance goes on running.
    let missing = spec(&name, "alpine/does-not-exist", Some(&v2));
    apelora_persistence::enqueue_job(&pool, "instance.rebuild", None, &missing, None)
        .await
        .expect("queue");
    apelora_deployment_worker::run_once(&pool, &provider, "test")
        .await
        .expect("one attempt");
    sqlx::query("DELETE FROM jobs WHERE status = 'pending'")
        .execute(&pool)
        .await
        .expect("no other attempt");
    let s = status(&provider, &project, &name).await.expect("exists");
    assert_eq!(
        s.status, "Running",
        "never stopped for an image it cannot have"
    );
    assert!(has("3.25", &two).await, "as it was");

    // A new value alone, though somebody made a directory beside the file.
    // What people put on its disk stays.
    let mess = [
        "mkdir",
        "-p",
        "/etc/apelora/secrets/a/b",
        "/opt/people-put-this",
    ]
    .map(str::to_owned);
    let made = provider.run_probe(&project, &name, &mess, 0, 10).await;
    assert_eq!(made.expect("make it").exit, Some(0));
    let (v3, three) = generated_secret(&pool, app, &secret).await;
    let third = spec(&name, "alpine/3.25", Some(&v3));
    converge(&pool, &provider, "instance.rebuild", &third).await;
    assert!(has("3.25", &three).await, "the new value");
    let kept = ["test", "-d", "/opt/people-put-this"].map(str::to_owned);
    let kept = provider.run_probe(&project, &name, &kept, 0, 10).await;
    assert_eq!(kept.expect("look").exit, Some(0), "the disk is kept");

    let dropped = spec(&name, "alpine/3.25", None);
    converge(&pool, &provider, "instance.rebuild", &dropped).await;
    let s = status(&provider, &project, &name).await.expect("exists");
    assert_eq!(s.status, "Running");
    assert!(!has("3.25", &three).await, "gone with the design");

    let waiting: apelora_domain::InstanceSpec =
        serde_json::from_value(spec(&half, "alpine/3.25", Some(&v2))).expect("spec");
    let op = provider.create_instance(&waiting).await.expect("create");
    let limit = std::time::Duration::from_secs(120);
    provider.wait_operation(&op, limit).await.expect("created");
    let start = provider
        .change_state(
            &project,
            &half,
            apelora_domain::InstanceAction::Start,
            false,
        )
        .await;
    assert!(start.is_err_and(|e| e.to_string().contains("secrets")));
    let s = status(&provider, &project, &half).await.expect("exists");
    assert_eq!(s.status, "Stopped");
    for n in [&name, &half] {
        let target = json!({ "project": project, "name": n });
        converge(&pool, &provider, "instance.delete", &target).await;
    }
}

/// An instance created without its volume (the worker stopped, or the pool was full) is refused
/// to whoever starts it, and a repeated deployment gives it the volume and starts it.
#[ignore = "needs a disposable Incus: scripts/test-cluster/up.sh"]
#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn an_instance_without_its_volume_is_not_started_until_it_has_it(pool: Pool) {
    let provider = real_incus();
    let project = project();
    let application = unique("apl-half");
    let name = format!("{application}-db");
    apelora_persistence::ensure_application(&pool, &application)
        .await
        .expect("application");
    let payload = json!({ "project": project, "name": name, "kind": "container", "start": true,
        "source": { "protocol": "simplestreams", "server": "https://images.linuxcontainers.org", "alias": "alpine/3.24" },
        "owner": { "application": application, "module": "db", "replica": 1 },
        "volumes": [{ "name": "data", "sizeMib": 128, "path": "/srv/data", "pool": "local" }] });
    let spec: apelora_domain::InstanceSpec = serde_json::from_value(payload.clone()).expect("spec");
    let op = provider.create_instance(&spec).await.expect("create");
    let limit = std::time::Duration::from_secs(180);
    provider.wait_operation(&op, limit).await.expect("created");

    let target = json!({ "project": project, "name": name });
    let refused = finish(&pool, &provider, "instance.start", &target).await;
    assert_eq!(refused.status, "failed");
    let why = refused.last_error.unwrap_or_default();
    assert!(why.contains("not given its volumes"), "{why}");
    let s = status(&provider, &project, &name).await.expect("exists");
    assert_eq!(s.status, "Stopped");

    converge(&pool, &provider, "instance.rebuild", &payload).await;
    let s = status(&provider, &project, &name).await.expect("exists");
    assert_eq!(s.status, "Running");
    assert_eq!(s.volume_devices, ["vol-data"]);
    let command = ["sh", "-c", "grep -q ' /srv/data ' /proc/mounts"].map(str::to_owned);
    let run = provider.run_probe(&project, &name, &command, 0, 10).await;
    assert_eq!(run.expect("look inside").exit, Some(0), "mounted");

    converge(&pool, &provider, "instance.delete", &target).await;
    provider
        .delete_volume(
            &project,
            "local",
            Some(&s.location),
            &format!("{name}-data"),
            &application,
        )
        .await
        .expect("volume deleted");
}

/// A rebuild stops the instance only once its new image is on its server: a tag that does not exist
/// costs no time without the module, and a download is not part of the time it is down. Prints
/// that time; delete the second image from Incus first to have the download in the run.
#[ignore = "needs a disposable Incus: scripts/test-cluster/up.sh"]
#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn an_instance_runs_until_its_new_image_is_on_its_server(pool: Pool) {
    let provider = real_incus();
    let (project, name) = (project(), unique("apl-img"));
    let target = json!({ "project": project, "name": name });
    let with = |image: &str| {
        json!({ "project": project, "name": name, "kind": "container", "start": true,
            "source": { "protocol": "oci", "server": "https://docker.io", "alias": image } })
    };
    converge(
        &pool,
        &provider,
        "instance.create",
        &with("library/nginx:1.29"),
    )
    .await;
    let before = status(&provider, &project, &name).await.expect("exists");

    // How long the instance is not running while `work` goes on.
    let down = async |work: &mut (dyn Future<Output = JobView> + Unpin)| {
        let (started, mut down) = (std::time::Instant::now(), std::time::Duration::ZERO);
        let mut last = started;
        loop {
            tokio::select! {
                job = &mut *work => return (job, down, started.elapsed()),
                () = tokio::time::sleep(std::time::Duration::from_millis(200)) => {
                    let s = status(&provider, &project, &name).await.expect("exists");
                    if s.status != "Running" {
                        down += last.elapsed();
                    }
                    last = std::time::Instant::now();
                }
            }
        }
    };

    let gone = with("library/nginx:no-such-tag");
    let mut work = Box::pin(finish(&pool, &provider, "instance.rebuild", &gone));
    let (job, time, _) = down(&mut work).await;
    assert_eq!(job.status, "failed");
    let why = job.last_error.unwrap_or_default();
    assert!(why.contains("keeps running"), "{why}");
    assert!(time.is_zero(), "it was down for {time:?}");
    let s = status(&provider, &project, &name).await.expect("exists");
    assert_eq!(s, before, "untouched");

    let new = with("prom/prometheus:v2.53.0");
    let mut work = Box::pin(finish(&pool, &provider, "instance.rebuild", &new));
    let (job, time, all) = down(&mut work).await;
    assert_eq!(job.status, "succeeded", "{:?}", job.last_error);
    eprintln!("rebuilt in {all:.1?}, not running for {time:.1?} of it");
    let s = status(&provider, &project, &name).await.expect("exists");
    assert_eq!(s.status, "Running");
    assert_ne!(s.base_image, before.base_image);
    let left = provider.instances().await.expect("instances");
    assert!(
        !left.iter().any(|i| i.name.starts_with("apelora-image-")),
        "a placeholder is left"
    );
    converge(&pool, &provider, "instance.delete", &target).await;
}

/// What Incus answers to the deploy identity at `path`, as text.
fn incus_says(path: &str) -> String {
    let env = |k: &str| std::env::var(k).unwrap_or_else(|_| panic!("{k} is not set"));
    let (url, name) = (
        env("APELORA_INCUS_URL"),
        env("APELORA_INCUS_TLS_SERVER_NAME"),
    );
    let at = url.trim_start_matches("https://").trim_end_matches('/');
    let port = at.rsplit(':').next().expect("port");
    let out = std::process::Command::new("curl")
        .args([
            "-sS",
            "--fail",
            "--cacert",
            &env("APELORA_INCUS_SERVER_CERT"),
        ])
        .args(["--cert", &env("APELORA_INCUS_CLIENT_CERT")])
        .args(["--key", &env("APELORA_INCUS_CLIENT_KEY")])
        .args(["--connect-to", &format!("{name}:{port}:{at}")])
        .arg(format!("https://{name}:{port}{path}"))
        .output()
        .expect("curl");
    assert!(
        out.status.success(),
        "{path}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).expect("text")
}

/// An image that needs a sign-in (ADR 0035): Incus fetches it with the account of the
/// application's organisation, on creation and on an update, and its API shows the password
/// nowhere (its database and its log are another matter: see the script). Another organisation's application does not get it, not even from Incus's cache.
#[ignore = "needs a disposable Incus and its private registry: scripts/test-cluster/private-registry.sh"]
#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn an_image_that_needs_a_sign_in_is_fetched_with_the_organisations_account(pool: Pool) {
    use apelora_persistence::registry_accounts::{Account, set_in};
    let env = |k: &str| std::env::var(k).unwrap_or_else(|_| panic!("{k} is not set"));
    let provider = real_incus();
    let (project, server) = (project(), env("APELORA_TEST_REGISTRY"));
    let (name, stranger) = (unique("apl-reg"), unique("apl-reg"));
    let spec = |name: &str, application: &str, tag: &str| {
        json!({ "project": project, "name": name, "kind": "container", "start": true,
            "source": { "protocol": "oci", "server": server, "alias": format!("acme/private:{tag}") },
            "owner": { "application": application, "module": "web-01", "replica": 1 } })
    };
    let ours = apelora_persistence::ensure_application(&pool, "apl-reg-ours")
        .await
        .expect("application");
    let key = std::fs::read_to_string(env("APELORA_SECRET_KEY_FILE")).expect("key file");
    let keys = apelora_persistence::secrets::Keys::parse(&key).expect("keys");
    let password = env("REGISTRY_PASSWORD");
    let account = Account {
        server: server.clone(),
        username: env("REGISTRY_USER"),
        password: password.clone(),
    };

    // Before the organisation has an account: refused, with what to do.
    let first = spec(&name, "apl-reg-ours", "1");
    let job = finish(&pool, &provider, "instance.create", &first).await;
    let why = job.last_error.unwrap_or_default();
    assert_eq!(job.status, "failed", "{why}");
    assert!(why.contains("registry accounts"), "{why}");

    let mut conn = pool.acquire().await.expect("connection");
    let organization = sqlx::query_scalar(
        "SELECT p.organization_id FROM applications a JOIN projects p ON p.id = a.project_id
         WHERE a.id = $1",
    )
    .bind(ours.id)
    .fetch_one(&pool)
    .await
    .expect("organisation");
    set_in(&mut conn, &keys, organization, &account, ("test", "test"))
        .await
        .expect("written")
        .expect("sealed");
    drop(conn);
    converge(&pool, &provider, "instance.create", &first).await;
    let one = status(&provider, &project, &name).await.expect("created");
    assert_eq!(one.status, "Running");
    let second = spec(&name, "apl-reg-ours", "2");
    converge(&pool, &provider, "instance.rebuild", &second).await;
    let two = status(&provider, &project, &name).await.expect("exists");
    assert_eq!(two.status, "Running");
    assert_ne!(one.base_image, two.base_image);

    // As it is written in the URL, and as it was typed.
    let hex = password
        .split('@')
        .next()
        .expect("the part made for this run");
    for path in [
        format!("/1.0/instances/{name}?project={project}"),
        format!("/1.0/instances?recursion=2&project={project}"),
        format!("/1.0/images?recursion=1&project={project}"),
        format!("/1.0/operations?recursion=1&project={project}"),
    ] {
        let said = incus_says(&path);
        assert!(!said.contains(hex), "{path} shows the password");
    }
    let jobs: Vec<String> = sqlx::query_scalar("SELECT to_jsonb(j)::text FROM jobs j")
        .fetch_all(&pool)
        .await
        .expect("jobs");
    assert!(jobs.iter().all(|j| !j.contains(hex)), "a job holds it");

    // The image is in Incus's cache now. An application that nobody gave the account to is
    // refused all the same.
    let other = spec(&stranger, "apl-reg-unknown", "2");
    let job = finish(&pool, &provider, "instance.create", &other).await;
    assert_eq!(job.status, "failed");
    assert!(status(&provider, &project, &stranger).await.is_none());

    let target = json!({ "project": project, "name": name });
    converge(&pool, &provider, "instance.delete", &target).await;
}

/// A join token issued through the admin identity is listed (without its secret) and revoked.
/// The deploy identity cannot issue one. Nothing joins: the name is never used by a server.
#[ignore = "needs a disposable Incus with the admin identity: scripts/test-cluster/up.sh"]
#[tokio::test]
async fn join_tokens_need_the_admin_identity_and_can_be_revoked() {
    use apelora_incus_adapter::config::admin_provider_from_env;
    let deploy = real_incus();
    let admin = admin_provider_from_env(|k| std::env::var(k).ok(), &deploy)
        .expect("admin configuration")
        .expect("APELORA_INCUS_ADMIN_CLIENT_CERT/KEY are set");
    let member = unique("apl-join");
    assert!(
        deploy.create_join_token(&member).await.is_err(),
        "the project-restricted identity must not issue join tokens"
    );
    let token = admin.create_join_token(&member).await.expect("token");
    assert_eq!(token.member_name, member);
    assert!(token.token.len() > 40);
    let pending = admin.join_tokens().await.expect("list");
    assert!(pending.iter().any(|p| p.member_name == member));
    assert!(!format!("{pending:?}").contains(&token.token));
    assert_eq!(admin.revoke_join_token(&member).await, Ok(true));
    assert!(
        !admin
            .join_tokens()
            .await
            .expect("list")
            .iter()
            .any(|p| p.member_name == member)
    );
    assert_eq!(admin.revoke_join_token(&member).await, Ok(false));
}

/// Two replicas of a stateless module land on different members (the anti-affinity
/// scriptlet, scripts/test-cluster/placement.sh), and the supervisor brings back a lost one,
/// again on the member without a sibling. Needs two members and the scriptlet installed.
#[ignore = "needs a disposable two-member Incus with the placement scriptlet: scripts/test-cluster/placement.sh"]
#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn replicas_spread_across_members_and_lost_ones_return(pool: Pool) {
    use apelora_deployment_worker::supervisor::supervise_once;
    use apelora_domain::plan::{DesiredModule, deploy_spec};

    let provider = real_incus();
    let project = project();
    let application = unique("apl-ha");
    let app = apelora_persistence::ensure_application(&pool, &application)
        .await
        .expect("application");
    let web: DesiredModule = serde_json::from_value(json!({
        "module": "web-01",
        "spec": { "project": "", "name": "", "kind": "container", "start": true,
                  "source": { "protocol": "simplestreams", "server": "https://images.linuxcontainers.org", "alias": "debian/13" } },
        "replicas": 2,
        "availability": "stateless",
    }))
    .expect("desired");
    let names = [
        format!("{application}-web-01"),
        format!("{application}-web-01-r2"),
    ];
    for replica in 1..=2 {
        let spec = deploy_spec(&application, &project, &web, replica, None);
        converge(
            &pool,
            &provider,
            "instance.create",
            &serde_json::to_value(&spec).expect("json"),
        )
        .await;
    }
    let desired = json!([web]);
    apelora_persistence::record_deployment(
        &pool,
        &apelora_persistence::NewDeployment {
            application_id: app.id,
            project: &project,
            revision: 1,
            desired: &desired,
            connections: None,
            uplink: None,
            service_range: None,
            published: None,
        },
    )
    .await
    .expect("record");

    let locations = async || {
        let all = provider.instances().await.expect("instances");
        names
            .iter()
            .map(|n| {
                all.iter()
                    .find(|i| &i.name == n)
                    .map(|i| i.location.clone())
            })
            .collect::<Vec<_>>()
    };
    let before = locations().await;
    eprintln!("replicas placed on {before:?}");
    assert!(before.iter().all(Option::is_some), "both replicas exist");
    assert_ne!(before[0], before[1], "replicas share a member");

    // Lose replica 2; the supervisor queues its recreation and the worker carries it out.
    let lost = json!({ "project": project, "name": names[1] });
    converge(&pool, &provider, "instance.delete", &lost).await;
    assert_eq!(
        supervise_once(&pool, &provider).await.expect("supervise"),
        vec![names[1].clone()]
    );
    while run_once(&pool, &provider, "real-incus-test")
        .await
        .expect("run")
    {}
    let after = locations().await;
    eprintln!("after recreation: {after:?}");
    assert_eq!(after[0], before[0]);
    assert!(after[1].is_some(), "the lost replica is back");
    assert_ne!(
        after[0], after[1],
        "the recreated replica avoided its sibling's member"
    );
    assert_eq!(
        status(&provider, &project, &names[1])
            .await
            .map(|s| (s.status, s.managed)),
        Some(("Running".into(), true))
    );

    for n in &names {
        converge(
            &pool,
            &provider,
            "instance.delete",
            &json!({ "project": project, "name": n }),
        )
        .await;
    }
}

/// Runs a probe command as root until the guest answers (a VM listed Running may not have its
/// agent up yet; on the nested lab that took over three minutes), for at most ten minutes; returns
/// its exit status.
async fn exec_when_ready(provider: &Provider, project: &str, name: &str, script: &str) -> i32 {
    let command = ["sh".to_owned(), "-c".to_owned(), script.to_owned()];
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(600);
    loop {
        match provider.run_probe(project, name, &command, 0, 15).await {
            Ok(run) if run.exit.is_some() => return run.exit.unwrap_or(-1),
            other => assert!(
                std::time::Instant::now() < deadline,
                "{name} did not answer `{script}` within ten minutes: {other:?}"
            ),
        }
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    }
}

/// Two replicas of a stateless module (`module`, with `replicas: 2`) on one member: one
/// supervisor pass with rebalancing on queues one audited move of the highest-named replica to
/// another member, the worker carries it out, and the next pass has nothing to do. A VM with
/// live migration on must keep running through the move (same boot, same memory); one without
/// it is stopped and started on the new member. Needs two members and member targeting allowed.
async fn replicas_sharing_a_member_are_spread(pool: Pool, prefix: &str, module: Value) {
    use apelora_deployment_worker::supervisor::Supervisor;
    use apelora_domain::plan::{DesiredModule, deploy_spec};

    let provider = real_incus();
    let project = project();
    let online: Vec<String> = provider
        .cluster_members()
        .await
        .expect("members")
        .into_iter()
        .filter(|m| m.status == "Online")
        .map(|m| m.name)
        .collect();
    assert!(online.len() >= 2, "needs two online members");
    let application = unique(prefix);
    let app = apelora_persistence::ensure_application(&pool, &application)
        .await
        .expect("application");
    let web: DesiredModule = serde_json::from_value(module).expect("desired");
    let vm = web.spec.kind == apelora_domain::InstanceKind::VirtualMachine;
    let live = vm
        && web
            .spec
            .config
            .get("migration.stateful")
            .is_some_and(|v| v == "true");
    let names = [
        format!("{application}-{}", web.module),
        format!("{application}-{}-r2", web.module),
    ];
    for replica in 1..=2 {
        let spec = deploy_spec(&application, &project, &web, replica, None);
        converge(
            &pool,
            &provider,
            "instance.create",
            &serde_json::to_value(&spec).expect("json"),
        )
        .await;
    }
    let location = async |n: &str| {
        status(&provider, &project, n)
            .await
            .expect("exists")
            .location
    };
    // Put both on one member, as a migration of the whole application would.
    let shared = location(&names[0]).await;
    let second = location(&names[1]).await;
    if second != shared {
        converge(
            &pool,
            &provider,
            "instance.move",
            &json!({ "project": project, "name": names[1],
            "application": application, "from": second, "target": shared, "live": live,
            "startAfter": true, "volumes": [] }),
        )
        .await;
    }
    assert_eq!(
        location(&names[1]).await,
        shared,
        "both replicas share {shared}"
    );
    // A VM's boot and memory, to compare after the move: its boot id, kept on a tmpfs. Not
    // `cmp`: it compares sizes first, and a `/proc` file reports size 0.
    const SAME_BOOT: &str =
        r#"test "$(cat /run/apelora-boot-id)" = "$(cat /proc/sys/kernel/random/boot_id)""#;
    if vm {
        assert_eq!(
            exec_when_ready(
                &provider,
                &project,
                &names[1],
                "cat /proc/sys/kernel/random/boot_id > /run/apelora-boot-id"
            )
            .await,
            0
        );
        assert_eq!(
            exec_when_ready(&provider, &project, &names[1], SAME_BOOT).await,
            0
        );
    }
    apelora_persistence::record_deployment(
        &pool,
        &apelora_persistence::NewDeployment {
            application_id: app.id,
            project: &project,
            revision: 1,
            desired: &json!([web]),
            connections: None,
            uplink: None,
            service_range: None,
            published: None,
        },
    )
    .await
    .expect("record");

    let started = std::time::Instant::now();
    let mut supervisor = Supervisor::new(std::time::Duration::from_secs(3600)).with_rebalance(true);
    let queued = supervisor.pass(&pool, &provider).await.expect("pass");
    assert_eq!(
        queued,
        vec![names[1].clone()],
        "one move, of the highest name"
    );
    let jobs = apelora_persistence::recent_jobs(&pool, 50)
        .await
        .expect("jobs");
    let moves: Vec<_> = jobs.iter().filter(|j| j.kind == "instance.move").collect();
    let job = moves
        .iter()
        .find(|j| j.payload["name"] == names[1].as_str() && j.payload["target"] != shared)
        .expect("the rebalance move was queued");
    assert_eq!(
        job.payload["live"],
        json!(live),
        "planned live only for a VM with live migration on"
    );
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(600);
    let done = loop {
        while run_once(&pool, &provider, "real-incus-test")
            .await
            .expect("run")
        {}
        let j = get_job(&pool, job.id).await.expect("job");
        if matches!(j.status.as_str(), "succeeded" | "failed") {
            break j;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the move is still {} after ten minutes: {:?}",
            j.status,
            j.last_error
        );
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    };
    let took = started.elapsed().as_secs_f64();
    assert_eq!(
        (done.status.as_str(), done.attempts),
        ("succeeded", 1),
        "{:?}",
        done.last_error
    );
    let moved = status(&provider, &project, &names[1])
        .await
        .expect("exists");
    assert_ne!(moved.location, shared, "the replica left the shared member");
    assert!(online.contains(&moved.location), "to an Online member");
    assert_eq!((moved.status.as_str(), moved.managed), ("Running", true));
    assert_eq!(
        location(&names[0]).await,
        shared,
        "the other replica stayed"
    );
    let kept_running = if vm {
        let same = exec_when_ready(&provider, &project, &names[1], SAME_BOOT).await == 0;
        assert_eq!(
            same, live,
            "a VM with live migration keeps its boot and memory; one without restarts"
        );
        if same { "kept running" } else { "restarted" }
    } else {
        "stopped and started"
    };
    eprintln!(
        "{} ({:?}) moved {shared} → {} in {took:.1} s, {kept_running}, {}",
        names[1], web.spec.kind, moved.location, moved.status
    );
    let audit = apelora_persistence::recent_audit(&pool, 50)
        .await
        .expect("audit");
    assert!(
        audit
            .iter()
            .any(|e| e.action == "application.replica.rebalance" && e.target.ends_with(&names[1])),
        "audited"
    );
    assert!(
        supervisor
            .pass(&pool, &provider)
            .await
            .expect("pass")
            .is_empty(),
        "spread: nothing more to move"
    );

    for n in &names {
        converge(
            &pool,
            &provider,
            "instance.delete",
            &json!({ "project": project, "name": n }),
        )
        .await;
    }
}

const DEBIAN_13: &str = "debian/13";

#[ignore = "needs a disposable Incus with two members and member targeting allowed: scripts/test-cluster/up.sh"]
#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn replicas_sharing_a_member_are_spread_by_the_rebalancer(pool: Pool) {
    replicas_sharing_a_member_are_spread(pool, "apl-rb", json!({
        "module": "web-01",
        "spec": { "project": "", "name": "", "kind": "container", "start": true,
                  "source": { "protocol": "simplestreams", "server": "https://images.linuxcontainers.org", "alias": DEBIAN_13 } },
        "replicas": 2,
        "availability": "stateless",
    }))
    .await;
}

/// The VM path with live migration on, as Studio's "Keep running when moved" deploys it (root
/// disk on the profile's pool, `local` on the lab).
#[ignore = "needs a disposable Incus with two members and member targeting allowed: scripts/test-cluster/up.sh"]
#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn vm_replicas_sharing_a_member_are_spread_live_by_the_rebalancer(pool: Pool) {
    replicas_sharing_a_member_are_spread(pool, "apl-rbv", json!({
        "module": "vm-01",
        "spec": { "project": "", "name": "", "kind": "virtual-machine", "start": true,
                  "source": { "protocol": "simplestreams", "server": "https://images.linuxcontainers.org", "alias": DEBIAN_13 },
                  "config": { "migration.stateful": "true", "cluster.evacuate": "live-migrate", "limits.memory": "1GiB" } },
        "replicas": 2,
        "availability": "stateless",
    }))
    .await;
}

/// The VM path without live migration: the spreader may not ask for a live move Incus refuses.
#[ignore = "needs a disposable Incus with two members and member targeting allowed: scripts/test-cluster/up.sh"]
#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn vm_replicas_without_live_migration_are_spread_with_a_restart(pool: Pool) {
    replicas_sharing_a_member_are_spread(pool, "apl-rbc", json!({
        "module": "vm-01",
        "spec": { "project": "", "name": "", "kind": "virtual-machine", "start": true,
                  "source": { "protocol": "simplestreams", "server": "https://images.linuxcontainers.org", "alias": DEBIAN_13 },
                  "config": { "limits.memory": "1GiB" } },
        "replicas": 2,
        "availability": "stateless",
    }))
    .await;
}

/// A volume is created on the member Incus placed its instance on (Incus does not follow a
/// member-local volume), attached before the instance starts, and kept when the instance is
/// deleted. Needs a pool named by `APELORA_TEST_VOLUME_POOL` (default `local`).
#[ignore = "needs a disposable Incus: scripts/test-cluster/up.sh"]
#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn volumes_follow_the_instance_and_outlive_it(pool: Pool) {
    let provider = real_incus();
    let project = project();
    let volume_pool = std::env::var("APELORA_TEST_VOLUME_POOL").unwrap_or_else(|_| "local".into());
    let name = unique("apl-vol");
    let spec = json!({ "project": project, "name": name, "kind": "container", "start": true,
        "source": { "protocol": "simplestreams", "server": "https://images.linuxcontainers.org", "alias": "debian/13" },
        "owner": { "application": "apl-volume-test", "module": "db", "replica": 1 },
        "volumes": [{ "name": "data", "sizeMib": 256, "path": "/srv/data", "pool": volume_pool }] });
    converge(&pool, &provider, "instance.create", &spec).await;
    let created = status(&provider, &project, &name).await.expect("created");
    assert_eq!(created.status, "Running");
    assert_eq!(created.volume_devices, vec!["vol-data".to_owned()]);
    let volume_name = format!("{name}-data");
    let member = Some(created.location.as_str()).filter(|m| !m.is_empty() && *m != "none");
    let volume = provider
        .volume(&project, &volume_pool, member, &volume_name)
        .await
        .expect("read volume")
        .expect("volume on the instance's member");
    assert_eq!(volume.size_mib, Some(256));
    assert_eq!(volume.application.as_deref(), Some("apl-volume-test"));
    assert!(volume.managed);
    assert_eq!(volume.used_by.len(), 1, "{:?}", volume.used_by);

    // It grows while the instance runs; a shrink is refused before it reaches Incus.
    provider
        .grow_volume(
            &project,
            &volume_pool,
            member,
            &volume_name,
            "apl-volume-test",
            512,
        )
        .await
        .expect("grow");
    let grown = provider
        .volume(&project, &volume_pool, member, &volume_name)
        .await
        .expect("read volume")
        .expect("volume");
    assert_eq!(grown.size_mib, Some(512));
    assert!(
        provider
            .grow_volume(
                &project,
                &volume_pool,
                member,
                &volume_name,
                "apl-volume-test",
                256
            )
            .await
            .is_err(),
        "a shrink must be refused"
    );

    // Snapshots: taken while running (crash-consistent), restored only once the instance stops.
    let (app, vp) = ("apl-volume-test", volume_pool.as_str());
    provider
        .snapshot_volume(&project, vp, member, &volume_name, app, "snap0")
        .await
        .expect("snapshot");
    let snaps = provider
        .volume_snapshots(&project, vp, member, &volume_name)
        .await
        .expect("list snapshots");
    assert_eq!(
        snaps.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(),
        ["snap0"]
    );
    assert!(
        provider
            .restore_volume(&project, vp, member, &volume_name, app, "snap0")
            .await
            .is_err(),
        "Incus refuses a restore while the instance runs"
    );
    converge(
        &pool,
        &provider,
        "instance.stop",
        &json!({ "project": project, "name": name }),
    )
    .await;
    provider
        .restore_volume(&project, vp, member, &volume_name, app, "snap0")
        .await
        .expect("restore after stop");
    provider
        .delete_snapshot(&project, vp, member, &volume_name, app, "snap0")
        .await
        .expect("delete snapshot");
    assert!(
        provider
            .volume_snapshots(&project, vp, member, &volume_name)
            .await
            .expect("list snapshots")
            .is_empty()
    );

    // Creating again converges without a second volume or device.
    converge(&pool, &provider, "instance.create", &spec).await;
    converge(
        &pool,
        &provider,
        "instance.delete",
        &json!({ "project": project, "name": name }),
    )
    .await;
    let kept = provider
        .volume(&project, &volume_pool, member, &volume_name)
        .await
        .expect("read volume")
        .expect("volume kept after the instance is deleted");
    assert!(kept.used_by.is_empty());
    assert!(
        provider
            .delete_volume(&project, &volume_pool, member, &volume_name, "someone-else")
            .await
            .is_err(),
        "another application's volume must not be deleted"
    );
    assert_eq!(
        provider
            .delete_volume(
                &project,
                &volume_pool,
                member,
                &volume_name,
                "apl-volume-test"
            )
            .await,
        Ok(true)
    );
}

/// A module that is removed and deployed again gets its kept volume back, on the server that holds
/// it, also when Incus would now place it on another one.
#[ignore = "needs a disposable Incus cluster of two or more members: scripts/test-cluster/up.sh"]
#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn a_module_deployed_again_returns_to_its_kept_volume(pool: Pool) {
    let provider = real_incus();
    let project = project();
    let app = unique("apl-back");
    apelora_persistence::ensure_application(&pool, &app)
        .await
        .expect("application");
    let (filler, name) = (format!("{app}-filler"), format!("{app}-db-01"));
    let of = |n: &str| json!({ "project": project, "name": n });
    let mut spec = json!({ "project": project, "name": filler, "kind": "container", "start": true,
        "source": { "protocol": "simplestreams", "server": "https://images.linuxcontainers.org", "alias": "alpine/3.22" } });
    // The filler takes the member with the fewest instances, the database another one. Without
    // the filler, the first member is the better place again.
    converge(&pool, &provider, "instance.create", &spec).await;
    spec["name"] = json!(name);
    spec["owner"] = json!({ "application": app, "module": "db-01", "replica": 1 });
    spec["volumes"] =
        json!([{ "name": "data", "sizeMib": 128, "path": "/srv/data", "pool": "local" }]);
    converge(&pool, &provider, "instance.create", &spec).await;
    let first = status(&provider, &project, &name).await.expect("created");
    let write = "echo kept > /srv/data/marker && sync";
    assert_eq!(exec_when_ready(&provider, &project, &name, write).await, 0);
    converge(&pool, &provider, "instance.delete", &of(&filler)).await;
    converge(&pool, &provider, "instance.delete", &of(&name)).await;

    converge(&pool, &provider, "instance.create", &spec).await;
    let again = status(&provider, &project, &name).await.expect("created");
    let read = "grep -qx kept /srv/data/marker";
    let found = exec_when_ready(&provider, &project, &name, read).await;
    converge(&pool, &provider, "instance.delete", &of(&name)).await;
    for m in std::collections::BTreeSet::from([&first.location, &again.location]) {
        provider
            .delete_volume(&project, "local", Some(m), &format!("{name}-data"), &app)
            .await
            .expect("delete the test volume");
    }
    assert_eq!(
        (again.location.as_str(), found),
        (first.location.as_str(), 0),
        "it runs where its data is, with its data"
    );
}

/// A backup is a copy, through a short-lived snapshot, into the backup pool on another member;
/// it carries the size and Apelora's labels, and the snapshot is removed again. Needs a second
/// pool named by `APELORA_TEST_BACKUP_POOL` (default `backup`) on every member.
#[ignore = "needs a disposable Incus with a backup pool: scripts/test-cluster/backup-pool.sh"]
#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn a_backup_is_copied_to_another_member(pool: Pool) {
    let provider = real_incus();
    let project = project();
    let backup_pool = std::env::var("APELORA_TEST_BACKUP_POOL").unwrap_or_else(|_| "backup".into());
    let name = unique("apl-bk");
    let spec = json!({ "project": project, "name": name, "kind": "container", "start": true,
        "source": { "protocol": "simplestreams", "server": "https://images.linuxcontainers.org", "alias": "debian/13" },
        "owner": { "application": "apl-backup-test", "module": "db", "replica": 1 },
        "volumes": [{ "name": "data", "sizeMib": 128, "path": "/srv/data", "pool": "local" }] });
    converge(&pool, &provider, "instance.create", &spec).await;
    let created = status(&provider, &project, &name).await.expect("created");
    let volume = format!("{name}-data");
    let req = apelora_deployment_worker::storage::BackupRequest {
        application: "apl-backup-test".into(),
        project: project.clone(),
        module: "db".into(),
        volume: volume.clone(),
        pool: "local".into(),
        member: created.location.clone(),
        size_mib: 128,
        backup_pool: backup_pool.clone(),
    };
    let (backup, to, snapshot) = apelora_deployment_worker::storage::back_up(
        &provider,
        &req,
        time::OffsetDateTime::now_utc(),
    )
    .await
    .expect("backup");
    assert!(snapshot.starts_with("bk-"));
    assert_ne!(to, created.location, "the backup is on another member");
    let copy = provider
        .volume(&project, &backup_pool, Some(&to), &backup)
        .await
        .expect("read backup")
        .expect("backup exists");
    assert_eq!(
        (copy.size_mib, copy.application.as_deref(), copy.managed),
        (Some(128), Some("apl-backup-test"), true)
    );
    let member = Some(created.location.as_str());
    assert!(
        provider
            .volume_snapshots(&project, "local", member, &volume)
            .await
            .expect("snapshots")
            .is_empty(),
        "the temporary snapshot is gone"
    );
    converge(
        &pool,
        &provider,
        "instance.delete",
        &json!({ "project": project, "name": name }),
    )
    .await;
    for (p, m, v) in [
        (backup_pool.as_str(), Some(to.as_str()), backup.as_str()),
        ("local", member, volume.as_str()),
    ] {
        assert_eq!(
            provider
                .delete_volume(&project, p, m, v, "apl-backup-test")
                .await,
            Ok(true),
            "{v}"
        );
    }
}

/// Moves through the `instance.move` job: a container with a volume stops, its volume is copied
/// to the new member, it moves and starts there and the old copy is deleted; a VM with live
/// migration moves while running. Needs `restricted.cluster.target=allow` on the project and a
/// second online member.
#[ignore = "needs a disposable Incus with two members and member targeting allowed: scripts/test-cluster/up.sh"]
#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn instances_move_with_their_volumes_and_vms_move_live(pool: Pool) {
    let provider = real_incus();
    let project = project();
    apelora_persistence::ensure_application(&pool, "apl-move-test")
        .await
        .expect("application");
    let members: Vec<String> = provider
        .cluster_members()
        .await
        .expect("members")
        .into_iter()
        .filter(|m| m.status == "Online")
        .map(|m| m.name)
        .collect();
    assert!(members.len() >= 2, "needs two online members");
    let other = |from: &str| {
        members
            .iter()
            .find(|m| *m != from)
            .expect("another member")
            .clone()
    };

    // A container with a volume.
    let name = unique("apl-mv");
    converge(&pool, &provider, "instance.create", &json!({ "project": project, "name": name, "kind": "container", "start": true,
        "source": { "protocol": "simplestreams", "server": "https://images.linuxcontainers.org", "alias": "debian/13" },
        "owner": { "application": "apl-move-test", "module": "db", "replica": 1 },
        "volumes": [{ "name": "data", "sizeMib": 128, "path": "/srv/data", "pool": "local" }] })).await;
    let from = status(&provider, &project, &name)
        .await
        .expect("created")
        .location;
    let to = other(&from);
    let volume = format!("{name}-data");
    converge(&pool, &provider, "instance.move", &json!({ "project": project, "name": name, "application": "apl-move-test",
        "from": from, "target": to, "live": false, "startAfter": true, "volumes": [{ "pool": "local", "name": volume }] })).await;
    let moved = status(&provider, &project, &name).await.expect("exists");
    assert_eq!(
        (moved.location.as_str(), moved.status.as_str()),
        (to.as_str(), "Running")
    );
    assert!(
        provider
            .volume(&project, "local", Some(&to), &volume)
            .await
            .expect("read")
            .is_some()
    );
    assert!(
        provider
            .volume(&project, "local", Some(&from), &volume)
            .await
            .expect("read")
            .is_none(),
        "old copy deleted"
    );
    converge(
        &pool,
        &provider,
        "instance.delete",
        &json!({ "project": project, "name": name }),
    )
    .await;
    assert_eq!(
        provider
            .delete_volume(&project, "local", Some(&to), &volume, "apl-move-test")
            .await,
        Ok(true)
    );

    // A VM with live migration.
    let vm = unique("apl-mvm");
    converge(&pool, &provider, "instance.create", &json!({ "project": project, "name": vm, "kind": "virtual-machine", "start": true,
        "source": { "protocol": "simplestreams", "server": "https://images.linuxcontainers.org", "alias": "debian/13" },
        "config": { "migration.stateful": "true", "limits.memory": "1GiB" },
        "owner": { "application": "apl-move-test", "module": "vm", "replica": 1 } })).await;
    let from = status(&provider, &project, &vm)
        .await
        .expect("created")
        .location;
    let to = other(&from);
    converge(
        &pool,
        &provider,
        "instance.move",
        &json!({ "project": project, "name": vm, "application": "apl-move-test",
        "from": from, "target": to, "live": true, "startAfter": true }),
    )
    .await;
    let moved = status(&provider, &project, &vm).await.expect("exists");
    assert_eq!(
        (moved.location.as_str(), moved.status.as_str()),
        (to.as_str(), "Running")
    );
    converge(
        &pool,
        &provider,
        "instance.delete",
        &json!({ "project": project, "name": vm }),
    )
    .await;
}

/// HA slice B, the instance part (ADR 0013): a module whose root disk and volume are on the
/// shared pool is created with both there, its volume belongs to no member, and it moves to
/// another member without anything being copied. Killing a member is not done here: that is
/// `scripts/test-cluster/ha-drill.sh` (plan first). Needs the clustered LVM pool
/// (`scripts/test-cluster/shared-storage.sh`, `APELORA_TEST_SHARED_POOL`, default `shared`) and
/// member targeting allowed.
#[ignore = "needs a disposable Incus with the shared pool: scripts/test-cluster/shared-storage.sh"]
#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn shared_pool_instances_keep_their_disks_on_it_and_move_without_copying(pool: Pool) {
    let provider = real_incus();
    let project = project();
    let shared = std::env::var("APELORA_TEST_SHARED_POOL").unwrap_or_else(|_| "shared".into());
    let driver = provider
        .storage_pools()
        .await
        .expect("pools")
        .into_iter()
        .find(|p| p.name == shared)
        .map(|p| p.driver)
        .expect("the shared pool exists");
    assert!(
        apelora_domain::storage::is_shared_driver(&driver),
        "{shared} uses {driver}"
    );
    let app = "apelora-ha-test";
    apelora_persistence::ensure_application(&pool, app)
        .await
        .expect("application");
    let name = unique("apelora-ha-test");
    let volume = format!("{name}-data");
    converge(&pool, &provider, "instance.create", &json!({ "project": project, "name": name, "kind": "container", "start": true,
        "source": { "protocol": "simplestreams", "server": "https://images.linuxcontainers.org", "alias": "debian/13" },
        "owner": { "application": app, "module": "db", "replica": 1 }, "rootPool": shared,
        "volumes": [{ "name": "data", "sizeMib": 256, "path": "/srv/data", "class": "data-replicated", "pool": shared }] })).await;
    let created = status(&provider, &project, &name).await.expect("created");
    assert_eq!(created.status, "Running");
    assert_eq!(created.volume_devices, vec!["vol-data".to_owned()]);
    let view = provider
        .instance_view(&project, &name)
        .await
        .expect("view")
        .expect("exists");
    let root = view
        .disks
        .iter()
        .find(|d| d.path.as_deref() == Some("/"))
        .expect("root disk");
    assert_eq!(
        root.pool.as_deref(),
        Some(shared.as_str()),
        "{:?}",
        view.disks
    );
    let v = provider
        .volume(&project, &shared, None, &volume)
        .await
        .expect("read volume")
        .expect("the volume is on the shared pool, without a member");
    assert!(v.managed && v.used_by.len() == 1, "{v:?}");
    let recorded = apelora_persistence::application_volumes(&pool, app)
        .await
        .expect("volumes");
    assert_eq!(
        (
            recorded[0].storage_pool.as_str(),
            recorded[0].member.as_str()
        ),
        (shared.as_str(), "")
    );

    // A cold move: nothing to copy, it runs on the other member with the same disks.
    let to = provider
        .cluster_members()
        .await
        .expect("members")
        .into_iter()
        .find(|m| m.status == "Online" && m.name != created.location)
        .map(|m| m.name)
        .expect("another online member");
    let started = std::time::Instant::now();
    converge(
        &pool,
        &provider,
        "instance.move",
        &json!({ "project": project, "name": name, "application": app,
        "from": created.location, "target": to, "live": false, "startAfter": true, "volumes": [] }),
    )
    .await;
    let moved = status(&provider, &project, &name).await.expect("exists");
    assert_eq!(
        (moved.location.as_str(), moved.status.as_str()),
        (to.as_str(), "Running")
    );
    eprintln!(
        "{project}/{name}: moved from {} to {to} on {shared} in {:.1} s (stop, relink, start)",
        created.location,
        started.elapsed().as_secs_f64()
    );
    assert!(
        provider
            .volume(&project, &shared, None, &volume)
            .await
            .expect("read volume")
            .is_some_and(|v| v.used_by.len() == 1),
        "the same volume, still attached"
    );

    converge(
        &pool,
        &provider,
        "instance.delete",
        &json!({ "project": project, "name": name }),
    )
    .await;
    assert_eq!(
        provider
            .delete_volume(&project, &shared, None, &volume, app)
            .await,
        Ok(true)
    );
}

#[ignore = "needs a disposable Incus: scripts/test-cluster/up.sh"]
#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn a_running_container_is_resized_in_place_and_answers_readiness_commands(pool: Pool) {
    let provider = real_incus();
    let project = project();
    let name = unique("apl-resize");
    let target = json!({ "project": project, "name": name });
    let spec = json!({ "project": project, "name": name, "kind": "container", "start": true,
        "source": { "protocol": "simplestreams", "server": "https://images.linuxcontainers.org", "alias": "debian/13" },
        "config": { "limits.cpu": "1", "limits.memory": "512MiB" } });
    converge(&pool, &provider, "instance.create", &spec).await;
    let cpus = |provider: Provider, project: String, name: String, want: &'static str| async move {
        let script = format!("[ \"$(nproc)\" = \"{want}\" ]");
        provider
            .run_probe(&project, &name, &["sh".into(), "-c".into(), script], 0, 10)
            .await
            .expect("probe")
            .exit
    };
    let ready = |args: &[&str], uid: u32, secs: u8| {
        let provider = provider.clone();
        let (p, n) = (project.clone(), name.clone());
        let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
        async move { provider.run_probe(&p, &n, &args, uid, secs).await }
    };

    // A readiness command reports only its exit status; a hanging one is stopped at its limit;
    // one that cannot be started says so; neither of the last two is an exit status.
    assert_eq!(ready(&["true"], 0, 10).await.expect("run").exit, Some(0));
    assert_eq!(ready(&["false"], 0, 10).await.expect("run").exit, Some(1));
    let hang = ready(&["sleep", "30"], 0, 2).await.expect("run");
    assert!(hang.timed_out && hang.exit.is_none(), "{hang:?}");
    let missing = ready(&["/nonexistent/binary"], 0, 5).await;
    assert!(
        missing.as_ref().map(|r| r.exit != Some(0)).unwrap_or(true),
        "{missing:?}"
    );
    // As an unprivileged user (uid 1000) it cannot read root's files.
    assert_eq!(
        ready(&["cat", "/etc/shadow"], 1000, 5)
            .await
            .expect("run")
            .exit,
        Some(1),
        "an unprivileged user cannot read /etc/shadow"
    );
    assert_eq!(
        cpus(provider.clone(), project.clone(), name.clone(), "1").await,
        Some(0),
        "one CPU before"
    );

    // Resize while it runs: it stays Running, Incus has the new limits, the guest sees two CPUs.
    let resize = json!({ "project": project, "name": name,
        "limits": { "limits.cpu": "2", "limits.memory": "1024MiB" } });
    converge(&pool, &provider, "instance.resize", &resize).await;
    let after = status(&provider, &project, &name).await.expect("exists");
    assert_eq!(after.status, "Running", "resizing does not stop it");
    assert_eq!(
        after.limits.get("limits.cpu").map(String::as_str),
        Some("2")
    );
    assert_eq!(
        after.limits.get("limits.memory").map(String::as_str),
        Some("1024MiB")
    );
    assert_eq!(
        cpus(provider.clone(), project.clone(), name.clone(), "2").await,
        Some(0),
        "two CPUs after"
    );
    // The same job again changes nothing; an instance that is not there fails without retry.
    converge(&pool, &provider, "instance.resize", &resize).await;
    let ghost = json!({ "project": project, "name": unique("apl-ghost"),
        "limits": { "limits.cpu": "2" } });
    assert_eq!(
        finish(&pool, &provider, "instance.resize", &ghost)
            .await
            .status,
        "failed"
    );

    converge(&pool, &provider, "instance.delete", &target).await;
    assert_eq!(status(&provider, &project, &name).await, None);
}

/// Files go in and out byte for byte, and every refusal keeps its own reason. A refusal comes from
/// a program that ends at once: on the lab (2026-12-27) each was reported as "cannot reach the
/// Incus server", because Incus had ended the operation before the last channel was connected.
#[ignore = "needs a disposable Incus: scripts/test-cluster/up.sh"]
#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn files_are_copied_and_refusals_say_why(pool: Pool) {
    use apelora_incus_adapter::{FileRefusal, GuestFile, PackageFailure};
    use std::time::Duration;
    let provider = real_incus();
    let project = project();
    let name = unique("apl-files");
    let spec = json!({ "project": project, "name": name, "kind": "container", "start": true,
        "source": { "protocol": "simplestreams", "server": "https://images.linuxcontainers.org", "alias": "alpine/3.22" } });
    converge(&pool, &provider, "instance.create", &spec).await;
    assert_eq!(exec_when_ready(&provider, &project, &name, "true").await, 0);
    let at = |path: &str| GuestFile {
        project: project.clone(),
        name: name.clone(),
        shell: "/bin/sh".into(),
        uid: 1000,
        gid: 1000,
        path: path.into(),
    };
    let write = |path: &'static str, content: Vec<u8>, replace: bool| {
        let (provider, file) = (provider.clone(), at(path));
        async move {
            let size = content.len() as u64;
            let mut up = provider
                .write_guest_file(&file, size, replace, "a1b2c3")
                .await
                .expect("started");
            for piece in content.chunks(32 * 1024) {
                if !up.send(piece.to_vec()).await {
                    break;
                }
            }
            up.finish().await
        }
    };
    let read = |path: &'static str| {
        let (provider, file) = (provider.clone(), at(path));
        async move {
            let mut down = provider
                .read_guest_file(&file, 64 << 20)
                .await
                .expect("started")?;
            let mut out = Vec::new();
            while let Some(b) = down.chunk().await {
                out.extend_from_slice(&b);
            }
            Ok::<_, FileRefusal>(out)
        }
    };
    let content: Vec<u8> = (0..5_000_000u32).map(|i| (i % 251) as u8).collect();
    assert_eq!(write("/tmp/a b.bin", content.clone(), false).await, Ok(()));
    assert_eq!(read("/tmp/a b.bin").await, Ok(content));

    // Several times each: which of the two ends first is a race.
    for _ in 0..5 {
        for (path, why) in [
            ("/tmp/a b.bin", FileRefusal::Exists),
            ("/etc/new.conf", FileRefusal::Denied),
            ("/no/such/folder", FileRefusal::NoFolder),
        ] {
            assert_eq!(write(path, b"x".to_vec(), false).await, Err(why), "{path}");
        }
        for (path, why) in [
            ("/etc/shadow", FileRefusal::Denied),
            ("/tmp/none", FileRefusal::NotFound),
            ("/etc", FileRefusal::NotAFile),
        ] {
            assert_eq!(read(path).await, Err(why), "{path}");
        }
        let unknown = provider
            .install_packages(
                &project,
                &name,
                &["no-such-package-apelora".into()],
                Duration::from_secs(20),
                Duration::from_secs(120),
            )
            .await
            .expect("answered");
        match unknown {
            // `Failed` while a package server does not answer: worth another attempt.
            Err(PackageFailure::Final(why) | PackageFailure::Failed(why)) => {
                assert!(why.contains("no-such-package-apelora"), "{why}");
            }
            other => panic!("refused by the package manager: {other:?}"),
        }
    }
    converge(
        &pool,
        &provider,
        "instance.delete",
        &json!({ "project": project, "name": name }),
    )
    .await;
}

/// The restore a person starts in the Console, through the same jobs: back up, change the data,
/// stop the instance, `volume.restore` (a safety backup first), start and read the data back.
#[ignore = "needs a disposable Incus with a backup pool: scripts/test-cluster/backup-pool.sh"]
#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn a_volume_is_restored_from_its_backup_with_a_safety_backup_first(pool: Pool) {
    let provider = real_incus();
    let project = project();
    let backup_pool = std::env::var("APELORA_TEST_BACKUP_POOL").unwrap_or_else(|_| "backup".into());
    let app = unique("apl-rs");
    apelora_persistence::ensure_application(&pool, &app)
        .await
        .expect("application");
    let name = format!("{app}-db-01");
    let target = json!({ "project": project, "name": name });
    let spec = json!({ "project": project, "name": name, "kind": "container", "start": true,
        "source": { "protocol": "simplestreams", "server": "https://images.linuxcontainers.org", "alias": "debian/13" },
        "owner": { "application": app, "module": "db-01", "replica": 1 },
        "volumes": [{ "name": "data", "sizeMib": 128, "path": "/srv/data", "pool": "local" }] });
    converge(&pool, &provider, "instance.create", &spec).await;
    let created = status(&provider, &project, &name).await.expect("created");
    let volume = format!("{name}-data");
    let sh = |script: &'static str| {
        let provider = provider.clone();
        let (p, n) = (project.clone(), name.clone());
        async move {
            provider
                .run_probe(&p, &n, &["sh".into(), "-c".into(), script.into()], 0, 10)
                .await
                .expect("probe")
                .exit
        }
    };
    assert_eq!(sh("echo first > /srv/data/marker && sync").await, Some(0));

    // Back up (the job the Console's "Back up now" queues).
    let backup_payload = json!({ "application": app, "project": project, "module": "db-01",
        "volume": volume, "pool": "local", "member": created.location, "sizeMib": 128, "backupPool": backup_pool });
    converge(&pool, &provider, "volume.backup", &backup_payload).await;
    let backup = apelora_persistence::volume_backups(&pool, &app, &volume)
        .await
        .expect("backups")
        .pop()
        .expect("a backup is recorded");

    // The data changes after the backup; then the instance stops, as the restore requires.
    assert_eq!(sh("echo second > /srv/data/marker && sync").await, Some(0));
    let running = json!({ "application": app, "project": project, "module": "db-01", "volume": volume,
        "pool": "local", "member": created.location, "sizeMib": 128, "backup": backup.name,
        "backupPool": backup.storage_pool, "backupMember": backup.member, "safetyPool": backup_pool });
    let refused = finish(&pool, &provider, "volume.restore", &running).await;
    assert_eq!(refused.status, "failed", "refused while the instance runs");
    assert!(
        refused.last_error.unwrap_or_default().contains("stop"),
        "the reason says to stop it"
    );
    converge(&pool, &provider, "instance.stop", &target).await;
    converge(&pool, &provider, "volume.restore", &running).await;
    converge(&pool, &provider, "instance.start", &target).await;
    assert_eq!(
        sh("grep -qx first /srv/data/marker").await,
        Some(0),
        "the data is the backup's"
    );
    let backups = apelora_persistence::volume_backups(&pool, &app, &volume)
        .await
        .expect("backups");
    assert!(
        backups.iter().any(|b| b.before_restore.is_some()),
        "the safety backup is recorded with the restore: {backups:?}"
    );

    converge(&pool, &provider, "instance.delete", &target).await;
    let member = Some(created.location.as_str());
    for b in &backups {
        let m = Some(b.member.as_str());
        let _ = provider
            .delete_volume(&project, &b.storage_pool, m, &b.name, &app)
            .await;
    }
    let _ = provider
        .delete_volume(&project, "local", member, &volume, &app)
        .await;
}

/// A busy database survives the restore a person starts in the Console. For each PostgreSQL of the
/// catalog: backed up while clients write to it, damaged, stopped with its clients still connected,
/// restored and started. The data is whole, holds what was committed before the backup and nothing
/// written after it, and the safety backup brings the later state back.
#[ignore = "needs a disposable Incus with a backup pool, APELORA_TEST_CATALOG_REQUESTS and a key file in APELORA_SECRET_KEY_FILE"]
#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn a_busy_database_is_restored_from_its_backup(pool: Pool) {
    let path = std::env::var("APELORA_TEST_CATALOG_REQUESTS")
        .expect("APELORA_TEST_CATALOG_REQUESTS: a file written by the runtime-requests script");
    let entries: Vec<Value> =
        serde_json::from_str(&std::fs::read_to_string(&path).expect("read requests"))
            .expect("json");
    let databases: Vec<_> = entries
        .iter()
        .filter(|e| e["class"] == "postgresql")
        .collect();
    assert!(!databases.is_empty(), "the catalog has no PostgreSQL");
    for entry in databases {
        busy_database(&pool, entry).await;
    }
}

/// The transfers pgbench makes keep four sums equal, so a half-restored transaction shows; the
/// checks read every table and index, which a damaged page would fail.
const DATABASE_IS_WHOLE: &str = r#"
    q() { psql -v ON_ERROR_STOP=1 -Atc "$1"; }
    [ "$(q 'select (select sum(abalance) from pgbench_accounts) = (select sum(delta) from pgbench_history)
        and (select sum(tbalance) from pgbench_tellers) = (select sum(delta) from pgbench_history)
        and (select sum(bbalance) from pgbench_branches) = (select sum(delta) from pgbench_history)
        and (select count(*) from pgbench_accounts) = 1000000')" = t ] || exit 3
    PATH="$PATH:$(ls -d /usr/lib/postgresql/*/bin)"
    command -v pg_amcheck >/dev/null || exit 4
    pg_amcheck -d "$PGDATABASE" --install-missing --heapallindexed >/dev/null 2>&1 || exit 5
    [ "$(stat -c '%a %u' /var/lib/postgresql/data/pgdata)" = '700 999' ] || exit 6
    [ "$(q 'show data_checksums')" = on ] || exit 7
    "#;

async fn busy_database(pool: &Pool, entry: &Value) {
    let provider = real_incus();
    let project = project();
    let backup_pool = std::env::var("APELORA_TEST_BACKUP_POOL").unwrap_or_else(|_| "backup".into());
    let app = unique("apl-pg");
    let name = format!("{app}-db-01");
    let volume = format!("{name}-data");
    let target = json!({ "project": project, "name": name });
    let mut spec = entry["request"].clone();
    spec["project"] = json!(project);
    spec["name"] = json!(name);
    spec["owner"] = json!({ "application": app, "module": "db-01", "replica": 1 });
    spec["volumes"][0]["pool"] = json!("local");
    let size = spec["volumes"][0]["sizeMib"].clone();
    let database = spec["config"]["environment.POSTGRES_DB"]
        .as_str()
        .expect("a database")
        .to_owned();
    let version = generated_secret(pool, &app, &spec["secrets"][0]["secret"]).await;
    spec["secrets"][0]["version"] = json!(version.0);
    converge(pool, &provider, "instance.create", &spec).await;
    let member = status(&provider, &project, &name)
        .await
        .expect("created")
        .location;
    let run = |script: &str| {
        let (provider, project, name) = (provider.clone(), project.clone(), name.clone());
        let command = [
            "sh".to_owned(),
            "-c".to_owned(),
            format!("export PGUSER=postgres PGDATABASE={database}; {script}"),
        ];
        async move {
            provider
                .run_probe(&project, &name, &command, 0, 15)
                .await
                .expect("probe")
                .exit
        }
    };
    // Its own check: the password from the secret works, a wrong one does not.
    let check = entry["check"].as_str().expect("the catalog's check");
    let ready = || async {
        for _ in 0..40 {
            if run(check).await == Some(0) {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        }
        panic!("{name} never passed its check: {check}");
    };
    let sql = |statement: &str| {
        run(&format!(
            "psql -v ON_ERROR_STOP=1 -Atqc \"{statement}\" | grep -qvx f"
        ))
    };
    ready().await;
    assert_eq!(run("pgbench -i -q -s 10 >/dev/null 2>&1").await, Some(0));
    let marks = "create table marks (at text primary key); insert into marks values ('before'); select true";
    assert_eq!(sql(marks).await, Some(0));

    assert_eq!(run(&clients("")).await, Some(0), "the clients write");
    let backup_payload = json!({ "application": app, "project": project, "module": "db-01",
        "volume": volume, "pool": "local", "member": member, "sizeMib": size, "backupPool": backup_pool });
    converge(pool, &provider, "volume.backup", &backup_payload).await;
    let backups = || async {
        apelora_persistence::volume_backups(pool, &app, &volume)
            .await
            .expect("backups")
    };
    let backup = backups().await.pop().expect("a backup is recorded");
    assert_ne!(backup.member, member, "the backup is on another member");
    assert_eq!(
        sql("insert into marks values ('after'); select true").await,
        Some(0)
    );

    // Someone drops a table while the clients are at work, then stops the database under them.
    assert_eq!(
        sql("drop table pgbench_tellers; select true").await,
        Some(0)
    );
    assert_eq!(run(&clients("-S")).await, Some(0), "clients stay connected");
    let stopping = std::time::Instant::now();
    let stop = finish(pool, &provider, "instance.stop", &target).await;
    eprintln!(
        "{} {}: stop {} after {:?} and {} attempt(s): {:?}",
        entry["class"],
        entry["config"]["version"],
        stop.status,
        stopping.elapsed(),
        stop.attempts,
        stop.last_error
    );
    assert_eq!((stop.status.as_str(), stop.attempts), ("succeeded", 1));

    let restore = |from: &apelora_persistence::BackupRecord, safety: Option<&str>| {
        json!({ "application": app, "project": project, "module": "db-01", "volume": volume,
            "pool": "local", "member": member, "sizeMib": size, "backup": from.name,
            "backupPool": from.storage_pool, "backupMember": from.member, "safetyPool": safety })
    };
    converge(
        pool,
        &provider,
        "volume.restore",
        &restore(&backup, Some(&backup_pool)),
    )
    .await;
    converge(pool, &provider, "instance.start", &target).await;
    ready().await;
    assert_eq!(run(DATABASE_IS_WHOLE).await, Some(0), "whole after restore");
    assert_eq!(
        sql("select string_agg(at, ',') = 'before' from marks").await,
        Some(0),
        "what was committed before the backup, and nothing after it"
    );
    // It takes writes again.
    assert_eq!(
        run("pgbench -n -c 8 -j 2 -T 3 >/dev/null 2>&1").await,
        Some(0)
    );
    assert_eq!(run(DATABASE_IS_WHOLE).await, Some(0), "whole after writes");

    // The safety backup holds the state the restore replaced.
    let safety = backups()
        .await
        .into_iter()
        .find(|b| b.before_restore.is_some())
        .expect("a safety backup");
    converge(pool, &provider, "instance.stop", &target).await;
    converge(pool, &provider, "volume.restore", &restore(&safety, None)).await;
    converge(pool, &provider, "instance.start", &target).await;
    ready().await;
    assert_eq!(
        sql("select count(*) = 2 and to_regclass('pgbench_tellers') is null from marks").await,
        Some(0),
        "the state before the restore is back"
    );

    converge(pool, &provider, "instance.delete", &target).await;
    for b in backups().await {
        provider
            .delete_volume(&project, &b.storage_pool, Some(&b.member), &b.name, &app)
            .await
            .expect("delete a test backup");
    }
    provider
        .delete_volume(&project, "local", Some(&member), &volume, &app)
        .await
        .expect("delete the test volume");
}

/// A server is lost for good with the database on it. Nothing starts empty in its place, and the
/// backup is made into a volume on a server that is left, where the module then runs with its data.
/// `APELORA_TEST_DOOMED_MEMBER` is lost by the shell command `APELORA_TEST_LOSE_MEMBER` (switch it
/// off, then `incus cluster remove --force`): run it on a cluster made for this.
#[ignore = "loses a cluster member for good: docs/development/TEST-CLUSTER.md, Lose a server"]
#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn a_database_lost_with_its_server_is_restored_onto_another_one(pool: Pool) {
    let env = |k: &str| std::env::var(k).unwrap_or_else(|_| panic!("{k} is not set"));
    let (doomed, lose) = (
        env("APELORA_TEST_DOOMED_MEMBER"),
        env("APELORA_TEST_LOSE_MEMBER"),
    );
    let requests = std::fs::read_to_string(env("APELORA_TEST_CATALOG_REQUESTS")).expect("read");
    let entries: Vec<Value> = serde_json::from_str(&requests).expect("json");
    let entry = entries
        .iter()
        .rfind(|e| e["class"] == "postgresql")
        .expect("the catalog's newest PostgreSQL");
    let (provider, project) = (real_incus(), project());
    let app = unique("apl-lost");
    let name = format!("{app}-db-01");
    let volume = format!("{name}-data");
    let mut spec = entry["request"].clone();
    spec["project"] = json!(project);
    spec["name"] = json!(name);
    spec["owner"] = json!({ "application": app, "module": "db-01", "replica": 1 });
    spec["volumes"][0]["pool"] = json!("local");
    spec["volumes"][0]["sizeMib"] = json!(2048);
    let version = generated_secret(&pool, &app, &spec["secrets"][0]["secret"]).await;
    spec["secrets"][0]["version"] = json!(version.0);
    let on = serde_json::from_value(spec.clone()).expect("spec");
    let op = provider
        .create_instance_on(&on, Some(&doomed), None)
        .await
        .expect("create");
    provider
        .wait_operation(&op, std::time::Duration::from_secs(300))
        .await
        .expect("created");
    converge(&pool, &provider, "instance.create", &spec).await;
    let database = spec["config"]["environment.POSTGRES_DB"]
        .as_str()
        .expect("db");
    let run = |script: &str| {
        let script = format!("export PGUSER=postgres PGDATABASE={database}; {script}");
        let (provider, project, name) = (&provider, &project, &name);
        async move { exec_when_ready(provider, project, name, &script).await }
    };
    // The server that first sets the database up listens on no address.
    let up = "for _ in 1 2 3 4 5 6 7 8 9 10; do [ -n \"$(psql -Atc 'show listen_addresses')\" ] && exit 0; sleep 1; done; exit 1";
    assert_eq!(run(up).await, 0);
    assert_eq!(run("pgbench -i -q -s 10 >/dev/null 2>&1").await, 0);
    assert_eq!(
        run("psql -qc \"create table marks as select 'before' as at\"").await,
        0
    );
    assert_eq!(run(&clients("")).await, 0);
    let mut volume_payload = json!({ "application": app, "project": project, "module": "db-01",
        "volume": volume, "pool": "local", "member": doomed, "sizeMib": 2048, "backupPool": "backup" });
    converge(&pool, &provider, "volume.backup", &volume_payload).await;
    let backup = apelora_persistence::volume_backups(&pool, &app, &volume)
        .await
        .expect("backups")
        .remove(0);
    assert_ne!(backup.member, doomed);

    let lost = tokio::process::Command::new("sh")
        .args(["-c", &lose])
        .status()
        .await
        .expect("run APELORA_TEST_LOSE_MEMBER");
    assert!(lost.success(), "the server is lost");
    let members = provider.cluster_members().await.expect("members");
    assert!(members.iter().all(|m| m.name != doomed), "{members:?}");
    assert_eq!(status(&provider, &project, &name).await, None);

    let refused = finish(&pool, &provider, "instance.create", &spec).await;
    let why = refused.last_error.unwrap_or_default();
    assert_eq!(refused.status, "failed");
    assert!(why.contains("no longer in the cluster"), "{why}");
    volume_payload["backup"] = json!(backup.name);
    volume_payload["backupMember"] = json!(backup.member);
    volume_payload["recreateOn"] = json!(backup.member);
    let restoring = std::time::Instant::now();
    converge(&pool, &provider, "volume.restore", &volume_payload).await;
    converge(&pool, &provider, "instance.create", &spec).await;
    assert_eq!(run(up).await, 0);
    eprintln!("restored and running after {:?}", restoring.elapsed());
    let now = status(&provider, &project, &name).await.expect("created");
    assert_eq!(now.location, backup.member);
    assert_eq!(run(DATABASE_IS_WHOLE).await, 0);
    let marked = "[ \"$(psql -Atc 'select at from marks')\" = before ]";
    assert_eq!(run(marked).await, 0);

    let target = json!({ "project": project, "name": name });
    converge(&pool, &provider, "instance.delete", &target).await;
    for (at, name) in [("local", &volume), ("backup", &backup.name)] {
        provider
            .delete_volume(&project, at, Some(&backup.member), name, &app)
            .await
            .expect("delete a test volume");
    }
}

/// Starts eight clients that work without a pause until the database goes away (`-S`: they only
/// read), and passes once all of them are connected.
fn clients(mode: &str) -> String {
    format!(
        "nohup pgbench -n {mode} -c 8 -j 2 -T 3600 >/tmp/pgbench.log 2>&1 </dev/null &
        sleep 3; [ \"$(psql -Atc \"select count(*) = 8 from pg_stat_activity where application_name = 'pgbench'\")\" = t ]"
    )
}

/// The instance detail and logs the Console shows, read from a real running container: facts,
/// addresses and disks, the log files Incus keeps, a bounded tail of each and the console log.
#[ignore = "needs a disposable Incus: scripts/test-cluster/up.sh"]
#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn a_real_instance_has_a_detail_log_files_and_a_bounded_console_log(pool: Pool) {
    let provider = real_incus();
    let project = project();
    let name = unique("apl-logs");
    let target = json!({ "project": project, "name": name });
    let spec = json!({ "project": project, "name": name, "kind": "container", "start": true,
        "source": { "protocol": "simplestreams", "server": "https://images.linuxcontainers.org", "alias": "debian/13" },
        "config": { "limits.cpu": "1", "limits.memory": "512MiB" } });
    converge(&pool, &provider, "instance.create", &spec).await;

    let view = provider
        .instance_view(&project, &name)
        .await
        .expect("detail")
        .expect("exists");
    assert_eq!(
        (view.name.as_str(), view.status.as_str()),
        (name.as_str(), "Running")
    );
    assert_eq!(view.limits.cpu.as_deref(), Some("1"));
    assert_eq!(view.limits.memory.as_deref(), Some("512MiB"));
    assert!(
        view.usage.is_some(),
        "a running container reports its usage"
    );
    assert!(!view.disks.is_empty(), "the root disk is listed");

    let files = provider
        .instance_logs(&project, &name)
        .await
        .expect("log files");
    eprintln!("log files: {files:?}");
    assert!(!files.is_empty(), "Incus keeps log files for a container");
    for f in &files {
        let tail = provider
            .instance_log(&project, &name, f, 1024)
            .await
            .expect("a log file");
        assert!(tail.content.len() <= 1024, "{f}: a tail is bounded");
        assert!(
            !tail.truncated || tail.size > 1024,
            "{f}: truncated only when larger"
        );
    }
    // A name that is not one of the listed files is refused before it reaches Incus.
    assert!(
        provider
            .instance_log(&project, &name, "../../etc/passwd", 1024)
            .await
            .is_err()
    );
    let console = provider.console_log(&project, &name, 1024).await;
    eprintln!(
        "console: {:?}",
        console.as_ref().map(|c| (c.size, c.truncated))
    );
    assert!(console.is_ok(), "{console:?}");

    converge(&pool, &provider, "instance.delete", &target).await;
}

/// A cluster setting is changed through the administrator identity and put back exactly as it
/// was (set or unset), as the Console's change does after its review and approval. The
/// project-restricted deploy identity must not be able to change it.
#[ignore = "needs a disposable Incus with the admin identity: scripts/test-cluster/up.sh"]
#[tokio::test]
async fn a_cluster_setting_is_changed_by_the_admin_identity_and_restored() {
    use apelora_incus_adapter::config::admin_provider_from_env;
    use std::collections::BTreeMap;
    let deploy = real_incus();
    let admin = admin_provider_from_env(|k| std::env::var(k).ok(), &deploy)
        .expect("admin configuration")
        .expect("APELORA_INCUS_ADMIN_CLIENT_CERT/KEY are set");
    let key = "cluster.max_standby";
    let before = admin
        .server_config(&[key])
        .await
        .expect("read")
        .get(key)
        .cloned();
    let wanted = if before.as_deref() == Some("1") {
        "2"
    } else {
        "1"
    };
    let change = |v: Option<&str>| BTreeMap::from([(key.to_owned(), v.map(str::to_owned))]);
    assert!(
        deploy
            .set_server_config(&change(Some(wanted)))
            .await
            .is_err(),
        "the project-restricted identity must not change cluster settings"
    );
    admin
        .set_server_config(&change(Some(wanted)))
        .await
        .expect("changed");
    let now = admin.server_config(&[key]).await.expect("read");
    assert_eq!(now.get(key).map(String::as_str), Some(wanted));
    admin
        .set_server_config(&change(before.as_deref()))
        .await
        .expect("restored");
    let after = admin.server_config(&[key]).await.expect("read");
    assert_eq!(after.get(key), before.as_ref(), "put back as it was");
    // A key outside the allowed list never reaches Incus.
    assert!(
        admin
            .set_server_config(&BTreeMap::from([(
                "core.https_address".to_owned(),
                Some(":8443".to_owned())
            )]))
            .await
            .is_err()
    );
}

/// Application operations on the real cluster (ADR 0015): a graceful shutdown, an immediate stop
/// (its instance jobs carry `force`) and a migration of every instance to another member, each
/// confirmed against what Incus reports. Needs a second online member and member targeting
/// allowed on the project, like the move test above.
#[ignore = "needs a disposable Incus with two members and member targeting allowed: scripts/test-cluster/up.sh"]
#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn an_application_is_shut_down_stopped_at_once_and_migrated(pool: Pool) {
    use apelora_persistence::lifecycle::{NewOperation, create_operation, get_operation};
    let provider = real_incus();
    let project = project();
    let app = apelora_persistence::ensure_application(&pool, "apl-op-test")
        .await
        .expect("application");
    let names = [unique("apl-op-web"), unique("apl-op-db")];
    for (module, name) in ["web", "db"].iter().zip(&names) {
        converge(&pool, &provider, "instance.create", &json!({ "project": project, "name": name, "kind": "container", "start": true,
            "source": { "protocol": "simplestreams", "server": "https://images.linuxcontainers.org", "alias": "debian/13" },
            "owner": { "application": "apl-op-test", "module": module, "replica": 1 } })).await;
    }
    let step = |module: &str, name: &str, payload: Option<Value>| {
        let mut s =
            json!({ "project": project, "name": name, "module": module, "state": "pending" });
        if let Some(p) = payload {
            s["payload"] = p;
        }
        s
    };
    let run = |kind: &'static str, phases: Value| {
        let (pool, provider, project, app_id) =
            (pool.clone(), provider.clone(), project.clone(), app.id);
        async move {
            let (op, _) = create_operation(
                &pool,
                &NewOperation {
                    application_id: app_id,
                    project: &project,
                    kind,
                    phases: &phases,
                    requested_by: "real-incus-test",
                    confirmed: true,
                    key: None,
                    request_id: None,
                },
            )
            .await
            .expect("operation");
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(600);
            loop {
                while run_once(&pool, &provider, "real-incus-test")
                    .await
                    .expect("run")
                {}
                let now = get_operation(&pool, op.id)
                    .await
                    .expect("read")
                    .expect("row");
                if matches!(now.state.as_str(), "succeeded" | "failed" | "cancelled") {
                    return now;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "{kind} still {} after ten minutes",
                    now.state
                );
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            }
        }
    };
    let both = |action: &str| {
        json!([
            { "action": action, "state": "pending", "steps": [step("web", &names[0], None)] },
            { "action": action, "state": "pending", "steps": [step("db", &names[1], None)] },
        ])
    };
    let statuses = || async {
        let mut v = Vec::new();
        for n in &names {
            v.push(status(&provider, &project, n).await.expect("exists").status);
        }
        v
    };

    // Shut down: graceful, in order.
    let done = run("shutdown", both("stop")).await;
    assert_eq!(done.state, "succeeded", "{:?}", done.error);
    assert_eq!(statuses().await, ["Stopped", "Stopped"]);

    // Start and Restart through their operations, providers first: both end up running.
    let done = run("start", both("start")).await;
    assert_eq!(done.state, "succeeded", "{:?}", done.error);
    assert_eq!(statuses().await, ["Running", "Running"]);
    let restart = json!([
        { "action": "stop", "state": "pending", "steps": [step("web", &names[0], None)] },
        { "action": "start", "state": "pending", "steps": [step("web", &names[0], None)] },
    ]);
    let done = run("restart", restart).await;
    assert_eq!(done.state, "succeeded", "{:?}", done.error);
    assert_eq!(statuses().await, ["Running", "Running"]);

    // Stop at once: the instance jobs say `force`, and Incus agrees they are stopped.
    let done = run("stop", both("poweroff")).await;
    assert_eq!(done.state, "succeeded", "{:?}", done.error);
    assert_eq!(statuses().await, ["Stopped", "Stopped"]);
    let forced: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM jobs WHERE kind = 'instance.stop' AND payload->>'force' = 'true'",
    )
    .fetch_one(&pool)
    .await
    .expect("count");
    assert_eq!(forced, 2);
    for n in &names {
        converge(
            &pool,
            &provider,
            "instance.start",
            &json!({ "project": project, "name": n }),
        )
        .await;
    }

    // Migrate both to a member that runs neither, confirmed on the new member and running again.
    let members: Vec<String> = provider
        .cluster_members()
        .await
        .expect("members")
        .into_iter()
        .filter(|m| m.status == "Online")
        .map(|m| m.name)
        .collect();
    let mut at = Vec::new();
    for n in &names {
        at.push(
            status(&provider, &project, n)
                .await
                .expect("exists")
                .location,
        );
    }
    let target = members
        .iter()
        .find(|m| !at.contains(m))
        .or_else(|| members.iter().find(|m| **m != at[0]))
        .expect("a target member")
        .clone();
    let steps: Vec<Value> = names
        .iter()
        .zip(["web", "db"])
        .zip(&at)
        .filter(|((_, _), from)| **from != target)
        .map(|((n, module), from)| {
            step(module, n, Some(json!({ "project": project, "name": n, "application": "apl-op-test", "from": from, "target": target, "live": false, "startAfter": true, "volumes": [] })))
        })
        .collect();
    assert!(!steps.is_empty(), "something has to move");
    let done = run(
        "migrate",
        json!([{ "action": "migrate", "state": "pending", "steps": steps }]),
    )
    .await;
    assert_eq!(done.state, "succeeded", "{:?}", done.error);
    for n in &names {
        let now = status(&provider, &project, n).await.expect("exists");
        assert_eq!(
            (now.location.as_str(), now.status.as_str()),
            (target.as_str(), "Running"),
            "{n}"
        );
    }
    for n in &names {
        converge(
            &pool,
            &provider,
            "instance.delete",
            &json!({ "project": project, "name": n }),
        )
        .await;
    }
}

/// Updating a stateful module rebuilds its instance in place (issue #48, slice 3): stopped,
/// rebuilt from another image, given the design's settings and started again on the same member,
/// with its volume still attached and its data on it; what was on the root disk is gone.
#[ignore = "needs a disposable Incus with a volume pool: docs/development/TEST-CLUSTER.md"]
#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn a_stateful_instance_is_rebuilt_in_place_keeping_its_volume_and_data(pool: Pool) {
    let provider = real_incus();
    let project = project();
    let volume_pool = std::env::var("APELORA_TEST_VOLUME_POOL").unwrap_or_else(|_| "local".into());
    let name = unique("apl-rbd");
    let spec = |alias: &str, mode: &str| {
        json!({ "project": project, "name": name, "kind": "container", "start": true,
            "source": { "protocol": "simplestreams", "server": "https://images.linuxcontainers.org", "alias": alias },
            "config": { "environment.MODE": mode },
            "owner": { "application": "apl-rebuild-test", "module": "db", "replica": 1 },
            "volumes": [{ "name": "data", "sizeMib": 256, "path": "/srv/data", "pool": volume_pool }] })
    };
    converge(
        &pool,
        &provider,
        "instance.create",
        &spec("debian/12", "blue"),
    )
    .await;
    let before = status(&provider, &project, &name).await.expect("created");
    let sh = |script: &str| {
        let (provider, p, n) = (provider.clone(), project.clone(), name.clone());
        let args = vec!["sh".to_owned(), "-c".to_owned(), script.to_owned()];
        async move {
            provider
                .run_probe(&p, &n, &args, 0, 20)
                .await
                .expect("run")
                .exit
        }
    };
    assert_eq!(
        sh("echo kept > /srv/data/f && echo gone > /root/g").await,
        Some(0)
    );

    converge(
        &pool,
        &provider,
        "instance.rebuild",
        &spec("debian/13", "green"),
    )
    .await;
    let after = status(&provider, &project, &name)
        .await
        .expect("still there");
    assert_eq!(
        (after.status.as_str(), after.location.as_str()),
        ("Running", before.location.as_str()),
        "the same instance, on the same member, running"
    );
    assert_eq!(after.volume_devices, ["vol-data"]);
    assert_eq!(
        sh("grep -q trixie /etc/os-release").await,
        Some(0),
        "rebuilt from debian/13"
    );
    assert_eq!(
        sh("[ \"$(cat /srv/data/f)\" = kept ]").await,
        Some(0),
        "the volume's data is kept"
    );
    assert_eq!(
        sh("[ ! -e /root/g ]").await,
        Some(0),
        "the old root disk is gone"
    );
    assert_eq!(
        sh("[ \"$MODE\" = green ]").await,
        Some(0),
        "the design's setting"
    );
    let built: apelora_domain::InstanceSpec =
        serde_json::from_value(spec("debian/13", "green")).expect("spec");
    assert_eq!(
        after.built_from.as_deref(),
        Some(apelora_domain::plan::spec_fingerprint(&built).as_str())
    );

    converge(
        &pool,
        &provider,
        "instance.delete",
        &json!({ "project": project, "name": name }),
    )
    .await;
    let member = Some(after.location.as_str()).filter(|m| !m.is_empty() && *m != "none");
    assert_eq!(
        provider
            .delete_volume(
                &project,
                &volume_pool,
                member,
                &format!("{name}-data"),
                "apl-rebuild-test"
            )
            .await,
        Ok(true)
    );
}

/// A volume backed up, exported encrypted to a directory, and brought back (ADR 0028): the
/// export job has Incus write an archive of the backup copy, encrypts it with `age` to the
/// recipients file and writes it with its checksum and manifest; the file holds none of the
/// volume's data and does not open with another key; decrypted with the organisation's key and
/// put in the import directory, the import job makes a new volume of it in the backup pool on
/// another member; restored into the module's volume, the data written before the backup is back.
///
/// The worker reads its settings as in production; the lab script sets them
/// (`scripts/test-cluster/export-drill.sh`): `APELORA_EXPORT_DIR` (holding
/// `.apelora-export-target`), `APELORA_EXPORT_AGE_RECIPIENTS`, `APELORA_IMPORT_DIR`, and
/// `APELORA_TEST_AGE_IDENTITY`, the private key, which stands in for the organisation's.
#[ignore = "needs a disposable Incus with a backup pool, restricted.backups=allow and age: scripts/test-cluster/export-drill.sh"]
#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn a_volume_is_exported_encrypted_and_restored_from_the_export(pool: Pool) {
    export_and_restore(pool, None).await;
}

/// The same with an object store (ADR 0028 amendment 1): the export goes to a bucket with object
/// lock, in parts with their SHA-256, retained in compliance mode; the test downloads the
/// version the export recorded, as an operator would, and shows that the store refuses to delete
/// it, to shorten its retention or to change it before the retention ends. The lab script sets
/// `APELORA_EXPORT_STORE_*` and `APELORA_EXPORT_RETAIN_DAYS` instead of `APELORA_EXPORT_DIR`.
/// Over https, the store's authority comes from `APELORA_CA_BUNDLE`, installed here as the
/// worker installs it at start (ADR 0028 amendment 2).
#[ignore = "needs a disposable Incus, a backup pool, an S3-compatible store with object lock and age: scripts/test-cluster/export-drill.sh run object-store"]
#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn a_volume_is_exported_to_an_object_store_write_once_and_restored_from_it(pool: Pool) {
    let bundle =
        apelora_tls::Bundle::from_env(|k| std::env::var(k).ok()).expect("APELORA_CA_BUNDLE");
    if let Some(path) = bundle.path() {
        eprintln!(
            "evidence: outbound connections also trust the {} authorities in {path}",
            bundle.certificates().len()
        );
    }
    apelora_tls::install(bundle);
    let settings =
        apelora_deployment_worker::objectstore::StoreSettings::from_env(|k| std::env::var(k).ok())
            .expect("object store settings")
            .expect("APELORA_EXPORT_STORE_URL is not set");
    export_and_restore(pool, Some(settings)).await;
}

async fn export_and_restore(
    pool: Pool,
    store: Option<apelora_deployment_worker::objectstore::StoreSettings>,
) {
    let env = |k: &str| std::env::var(k).unwrap_or_else(|_| panic!("{k} is not set"));
    let (import_dir, identity) = (
        std::path::PathBuf::from(env("APELORA_IMPORT_DIR")),
        env("APELORA_TEST_AGE_IDENTITY"),
    );
    let export_dir = match &store {
        None => std::path::PathBuf::from(env("APELORA_EXPORT_DIR")),
        // Where the operator downloads the export to, beside the import directory.
        Some(_) => {
            let d = import_dir.with_file_name("download");
            std::fs::create_dir_all(&d).expect("download directory");
            d
        }
    };
    let provider = real_incus();
    let project = project();
    let backup_pool = std::env::var("APELORA_TEST_BACKUP_POOL").unwrap_or_else(|_| "backup".into());
    let application = unique("apl-ex");
    let name = format!("{application}-db");
    let volume = format!("{name}-data");
    let marker = format!("apelora-a13-{}", uuid::Uuid::new_v4().simple());
    apelora_persistence::ensure_application(&pool, &application)
        .await
        .expect("application");
    let spec = json!({ "project": project, "name": name, "kind": "container", "start": true,
        "source": { "protocol": "simplestreams", "server": "https://images.linuxcontainers.org", "alias": "debian/13" },
        "owner": { "application": application, "module": "db", "replica": 1 },
        "volumes": [{ "name": "data", "sizeMib": 128, "path": "/srv/data", "pool": "local" }] });
    converge(&pool, &provider, "instance.create", &spec).await;
    let member = status(&provider, &project, &name)
        .await
        .expect("created")
        .location;
    assert_eq!(
        exec_when_ready(
            &provider,
            &project,
            &name,
            &format!("echo {marker} > /srv/data/marker && sync")
        )
        .await,
        0
    );
    eprintln!("evidence: {name} on {member} wrote {marker} to its volume {volume}");
    if store.is_some() {
        // 40 MiB that does not compress, so the archive goes to the store in several parts.
        assert_eq!(
            exec_when_ready(
                &provider,
                &project,
                &name,
                "head -c 41943040 /dev/urandom > /srv/data/fill && sync"
            )
            .await,
            0
        );
    }

    // 1. Backed up: a copy in the backup pool on another member.
    converge(
        &pool,
        &provider,
        "volume.backup",
        &json!({ "application": application,
        "project": project, "module": "db", "volume": volume, "pool": "local", "member": member,
        "sizeMib": 128, "backupPool": backup_pool }),
    )
    .await;
    let backup = apelora_persistence::volume_backups(&pool, &application, &volume)
        .await
        .expect("backups")
        .pop()
        .expect("a backup");
    eprintln!(
        "evidence: backup {} in pool {} on {}",
        backup.name, backup.storage_pool, backup.member
    );

    // 2. Exported, encrypted, to the directory.
    let job = finish(
        &pool,
        &provider,
        "volume.export",
        &json!({ "application": application,
        "project": project, "module": "db", "volume": volume, "backup": backup.name }),
    )
    .await;
    assert_eq!(job.status, "succeeded", "export: {:?}", job.last_error);
    let record = apelora_persistence::exports::export_record(&pool, job.id)
        .await
        .expect("read")
        .expect("the export is recorded");
    let file = export_dir.join(&record.location);
    let opened = match &store {
        None => None,
        Some(st) => Some(
            apelora_deployment_worker::export::open_store(st)
                .await
                .expect("the store with object lock"),
        ),
    };
    if let Some(bucket) = &opened {
        // Downloaded as an operator would: the version the export recorded.
        assert_eq!(record.target, "object-store");
        let version = record.object_version.as_deref();
        let bytes = bucket
            .get(&record.location, version)
            .await
            .expect("download the export");
        std::fs::create_dir_all(file.parent().expect("parent")).expect("download directory");
        std::fs::write(&file, &bytes).expect("write the download");
        for suffix in [".sha256", ".json"] {
            let beside = bucket
                .get(&format!("{}{suffix}", record.location), None)
                .await
                .expect("the object beside the export");
            std::fs::write(format!("{}{suffix}", file.display()), beside).expect("write");
        }
        let head = bucket.head(&record.location, version).await.expect("head");
        let kept = bucket
            .retention(&record.location, version)
            .await
            .expect("retention");
        eprintln!(
            "evidence: object {} in bucket {:?}, version {:?}, {} bytes, store SHA-256 {:?}, retention {} until {}",
            record.location,
            record.bucket,
            record.object_version,
            head.length,
            head.sha256,
            kept.mode,
            kept.until
        );
        assert_eq!(kept.mode, "COMPLIANCE");
        assert_eq!(Some(kept.until), record.retain_until);
    }
    let encrypted = std::fs::read(&file).expect("the encrypted file");
    eprintln!(
        "evidence: export {} ({} bytes encrypted, archive {} bytes, archive SHA-256 {})",
        file.display(),
        encrypted.len(),
        record.archive_bytes,
        record.archive_sha256
    );
    assert!(encrypted.starts_with(b"age-encryption.org/v1\n"));
    assert_eq!(encrypted.len() as i64, record.encrypted_bytes);
    let windows = |hay: &[u8], needle: &[u8]| hay.windows(needle.len()).any(|w| w == needle);
    assert!(
        !windows(&encrypted, marker.as_bytes()) && !windows(&encrypted, b"ustar"),
        "the encrypted file shows neither the data nor the archive"
    );
    for (suffix, what) in [(".sha256", "checksum"), (".json", "manifest")] {
        let beside = std::path::PathBuf::from(format!("{}{suffix}", file.display()));
        assert!(beside.is_file(), "the {what} is beside the export");
    }
    // Unreadable without the key: another identity cannot open it.
    let stranger = export_dir.with_file_name("a13-stranger-identity");
    let made = std::process::Command::new("age-keygen")
        .arg("-o")
        .arg(&stranger)
        .output()
        .expect("age-keygen");
    assert!(made.status.success());
    let wrong = std::process::Command::new("age")
        .args(["--decrypt", "-i"])
        .arg(&stranger)
        .arg(&file)
        .output()
        .expect("age");
    std::fs::remove_file(&stranger).expect("remove the stranger's key");
    assert!(
        !wrong.status.success(),
        "another key does not open the export"
    );
    eprintln!(
        "evidence: age --decrypt with another key: {} ({})",
        wrong.status,
        String::from_utf8_lossy(&wrong.stderr).trim()
    );

    // Write-once: before its retention ends the store refuses to delete the export's version,
    // to shorten its retention, or to let a write to the same name change it.
    if let (Some(bucket), Some(version)) = (&opened, record.object_version.as_deref()) {
        use apelora_deployment_worker::objectstore::StoreError;
        let refused = |r: Result<(), StoreError>, what: &str| match r {
            Err(StoreError::Refused(e)) => eprintln!("evidence: {what} refused: {e}"),
            other => panic!("{what} was not refused: {other:?}"),
        };
        refused(
            bucket.delete_version(&record.location, version).await,
            "deleting the export's version",
        );
        refused(
            bucket
                .shorten_retention(
                    &record.location,
                    version,
                    time::OffsetDateTime::now_utc() + time::Duration::minutes(1),
                )
                .await,
            "shortening its retention",
        );
        let other = bucket
            .put_object(
                &record.location,
                b"not the export".to_vec(),
                "application/octet-stream",
                time::OffsetDateTime::now_utc() + time::Duration::days(1),
            )
            .await
            .expect("a write to the same name");
        let still = bucket
            .get(&record.location, Some(version))
            .await
            .expect("the export's version");
        assert_eq!(still, encrypted, "the export's version is unchanged");
        eprintln!(
            "evidence: a write to the same name made version {other:?}; version {version} still holds the export, byte for byte ({} bytes)",
            still.len()
        );
    }

    // 3. The data changes after the export.
    assert_eq!(
        exec_when_ready(
            &provider,
            &project,
            &name,
            "echo changed > /srv/data/marker && sync"
        )
        .await,
        0
    );

    // 4. Decrypted where the key is, put in the import directory, imported as a new volume.
    let staged = import_dir
        .join(apelora_domain::storage::staged_name(&record.location).expect("staged name"));
    let out = std::process::Command::new("age")
        .args(["--decrypt", "-i", &identity, "-o"])
        .arg(&staged)
        .arg(&file)
        .output()
        .expect("age");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    // As the runbook puts it there: only the worker's user may change it.
    std::fs::set_permissions(&staged, std::os::unix::fs::PermissionsExt::from_mode(0o600))
        .expect("mode 0600");
    let imported_name = format!("{volume}-im-a13");
    let job = finish(
        &pool,
        &provider,
        "volume.import",
        &json!({ "application": application,
        "project": project, "module": "db", "volume": volume, "member": member,
        "export": record.id, "backupPool": backup_pool, "backupName": imported_name }),
    )
    .await;
    assert_eq!(job.status, "succeeded", "import: {:?}", job.last_error);
    assert!(
        !staged.exists(),
        "the decrypted archive is deleted once imported"
    );
    let copy = apelora_persistence::volume_backups(&pool, &application, &volume)
        .await
        .expect("backups")
        .into_iter()
        .find(|b| b.imported_from == Some(record.id))
        .expect("the import is recorded as a backup");
    let incus_copy = provider
        .volume(&project, &backup_pool, Some(&copy.member), &copy.name)
        .await
        .expect("read")
        .expect("the imported volume exists in Incus");
    assert_ne!(copy.member, member, "on another member than the volume's");
    assert_eq!(
        incus_copy.application.as_deref(),
        Some(application.as_str())
    );
    eprintln!(
        "evidence: imported as volume {} in pool {} on {}",
        copy.name, copy.storage_pool, copy.member
    );

    // 5. Restored from the imported backup: the data from before the export is back.
    let target = json!({ "project": project, "name": name });
    converge(&pool, &provider, "instance.stop", &target).await;
    converge(
        &pool,
        &provider,
        "volume.restore",
        &json!({ "application": application,
        "project": project, "module": "db", "volume": volume, "pool": "local", "member": member,
        "sizeMib": 128, "backup": copy.name, "backupPool": copy.storage_pool,
        "backupMember": copy.member }),
    )
    .await;
    converge(&pool, &provider, "instance.start", &target).await;
    assert_eq!(
        exec_when_ready(
            &provider,
            &project,
            &name,
            &format!("grep -qx {marker} /srv/data/marker")
        )
        .await,
        0,
        "the volume holds the data from before the export"
    );
    eprintln!("evidence: after the restore {name} reads {marker} from {volume}");

    // Clean up everything this test made.
    converge(&pool, &provider, "instance.delete", &target).await;
    let mut volumes = vec![("local".to_owned(), member.clone(), volume.clone())];
    for b in apelora_persistence::volume_backups(&pool, &application, &volume)
        .await
        .expect("backups")
    {
        volumes.push((b.storage_pool, b.member, b.name));
    }
    for (p, m, v) in volumes {
        assert_eq!(
            provider
                .delete_volume(&project, &p, Some(&m), &v, &application)
                .await,
            Ok(true),
            "{v}"
        );
    }
    // The export's files in a directory (or the download of it); objects in the store stay
    // until their retention ends, which is the point.
    for f in [
        file.clone(),
        format!("{}.sha256", file.display()).into(),
        format!("{}.json", file.display()).into(),
    ] {
        std::fs::remove_file(f).expect("remove the export's files");
    }
}
