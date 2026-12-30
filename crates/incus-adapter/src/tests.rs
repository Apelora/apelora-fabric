// Contract tests: the real client against a local fixture server that answers with
// response shapes from Incus's API specification. Evidence level: CONTRACT VERIFIED
// (spec-shaped fixtures), not a real Incus server.

use std::collections::HashMap;
use std::sync::Arc;

use axum::Router;
use axum::http::{StatusCode, Uri};
use axum::response::IntoResponse;
use serde_json::{Value, json};

use super::*;

fn sync(metadata: Value) -> (u16, Value) {
    (
        200,
        json!({ "type": "sync", "status": "Success", "status_code": 200, "operation": "", "error_code": 0, "error": "", "metadata": metadata }),
    )
}

fn error(code: u16, msg: &str) -> (u16, Value) {
    (
        code,
        json!({ "type": "error", "error": msg, "error_code": code }),
    )
}

/// Serves `path?query` -> (status, body); anything else is a 404 error envelope.
async fn fixture_server(routes: Vec<(&'static str, (u16, Value))>) -> String {
    let table: Arc<HashMap<String, (u16, Value)>> =
        Arc::new(routes.into_iter().map(|(k, v)| (k.to_owned(), v)).collect());
    let app = Router::new().fallback(move |uri: Uri| {
        let table = table.clone();
        async move {
            let key = uri
                .path_and_query()
                .map(|p| p.as_str().to_owned())
                .unwrap_or_default();
            let (status, body) = table
                .get(&key)
                .cloned()
                .unwrap_or_else(|| error(404, "not found"));
            (
                StatusCode::from_u16(status).expect("status"),
                axum::Json(body),
            )
                .into_response()
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move { axum::serve(listener, app).await.expect("serve") });
    format!("http://{addr}")
}

fn server_json(clustered: bool) -> Value {
    json!({
        "api_extensions": ["storage_zfs_remove_snapshots", "clustering", "instances"],
        "api_status": "stable", "api_version": "1.0", "auth": "trusted", "auth_methods": ["tls"],
        "config": {}, "public": false,
        "environment": { "server_clustered": clustered, "server_version": "7.0.2", "server_name": "node-1", "kernel_version": "6.12.0", "storage": "zfs" }
    })
}

#[tokio::test]
async fn reads_server_info_and_extensions() {
    let base = fixture_server(vec![("/1.0", sync(server_json(true)))]).await;
    let p = Provider::Incus(IncusClient::plain_for_tests(&base));
    let info = p.server_info().await.expect("info");
    assert_eq!(info.server_version.as_deref(), Some("7.0.2"));
    assert_eq!(info.kernel_version.as_deref(), Some("6.12.0"));
    assert!(info.clustered);
    assert_eq!(info.auth, "trusted");
    // The member that answered: Apelora's requests reach it (OCI images are offered for its
    // architecture only).
    assert_eq!(info.server_name.as_deref(), Some("node-1"));
    assert_eq!(p.require_extension("clustering").await, Ok(()));
    assert_eq!(
        p.require_extension("no_such_extension").await,
        Err(AdapterError::UnsupportedCapability(
            "no_such_extension".into()
        ))
    );
}

#[tokio::test]
async fn maps_cluster_members() {
    let base = fixture_server(vec![
        ("/1.0", sync(server_json(true))),
        ("/1.0/cluster/members?recursion=1", sync(json!([
            { "server_name": "node-1", "url": "https://10.0.0.1:8443", "roles": ["database-leader", "database"], "status": "Online", "message": "Fully operational", "architecture": "x86_64", "failure_domain": "rack-a", "database": true, "groups": ["default"], "config": {}, "description": "" },
            { "server_name": "node-2", "url": "https://10.0.0.2:8443", "roles": ["database"], "status": "Offline", "message": "No heartbeat", "architecture": "aarch64", "failure_domain": "rack-b", "database": true, "groups": [], "config": {}, "description": "" }
        ]))),
    ]).await;
    let members = Provider::Incus(IncusClient::plain_for_tests(&base))
        .cluster_members()
        .await
        .expect("members");
    assert_eq!(members.len(), 2);
    assert_eq!(members[0].name, "node-1");
    assert_eq!(members[0].roles, vec!["database-leader", "database"]);
    assert_eq!(members[1].status, "Offline");
    assert_eq!(members[1].failure_domain, "rack-b");
}

/// Shapes read from the test cluster (Incus 7.0.1, 2026-10-21): groups with `config: null`,
/// the admin identity's `/1.0` config, and the configuration metadata with its defaults.
#[tokio::test]
async fn reads_cluster_groups_settings_and_defaults() {
    let mut admin_view = server_json(true);
    admin_view["config"] = json!({
        "cluster.join_token_expiry": "30M",
        "core.https_address": "[::]:8443",
        "core.trust_password": "never-leaves-the-adapter",
        "instances.placement.scriptlet": "def instance_placement(r, c): return"
    });
    let base = fixture_server(vec![
        ("/1.0", sync(admin_view)),
        ("/1.0/cluster/groups?recursion=1", sync(json!([
            { "description": "Default cluster group", "members": ["node-1", "node-2"], "config": null, "name": "default", "used_by": null },
            { "description": "", "members": null, "config": null, "name": "empty", "used_by": null }
        ]))),
        ("/1.0/metadata/configuration", sync(json!({ "configs": { "server": {
            "cluster": { "keys": [
                { "cluster.offline_threshold": { "defaultdesc": "`20`", "scope": "global", "shortdesc": "", "type": "integer" } },
                { "cluster.https_address": { "scope": "local", "shortdesc": "", "type": "string" } }
            ] },
            "images": { "keys": [ { "images.auto_update_cached": { "defaultdesc": "`true`", "type": "bool" } } ] }
        } } }))),
    ])
    .await;
    let p = Provider::Incus(IncusClient::plain_for_tests(&base));
    let groups = p.cluster_groups().await.expect("groups");
    assert_eq!(groups.len(), 2);
    assert_eq!(groups[0].members, vec!["node-1", "node-2"]);
    assert!(groups[1].members.is_empty());

    let config = p
        .server_config(&["cluster.join_token_expiry", "cluster.max_voters"])
        .await
        .expect("config");
    assert_eq!(
        config.len(),
        1,
        "only asked-for keys that are set: {config:?}"
    );
    assert_eq!(config["cluster.join_token_expiry"], "30M");

    let defaults = p.config_defaults().await.expect("defaults");
    assert_eq!(defaults["cluster.offline_threshold"], "20");
    assert_eq!(defaults["images.auto_update_cached"], "true");
    assert!(
        !defaults.contains_key("cluster.https_address"),
        "no default documented"
    );
}

#[tokio::test]
async fn standalone_server_has_no_members_and_skips_the_cluster_call() {
    // No /1.0/cluster/members route: calling it would 404.
    let base = fixture_server(vec![("/1.0", sync(server_json(false)))]).await;
    let members = Provider::Incus(IncusClient::plain_for_tests(&base))
        .cluster_members()
        .await
        .expect("members");
    assert!(members.is_empty());
}

/// Seen on Incus 7.0.1: an instance on an offline member is listed with `config: null`.
#[tokio::test]
async fn instances_on_an_unreachable_member_are_listed_with_unknown_labels() {
    let base = fixture_server(vec![(
        "/1.0/instances?recursion=1&all-projects=true",
        sync(json!([
            { "name": "shop-web-01", "project": "apelora", "type": "container", "status": "Error", "location": "node-2", "architecture": "aarch64", "description": "", "config": null, "expanded_config": null },
            { "name": "shop-web-01-r2", "project": "apelora", "type": "container", "status": "Running", "location": "node-1", "architecture": "aarch64", "description": "",
              "config": { "user.apelora.managed": "true", "user.apelora.application": "shop", "user.apelora.module": "web-01", "user.apelora.replica": "2" }, "expanded_config": {} }
        ])),
    )]).await;
    let list = Provider::Incus(IncusClient::plain_for_tests(&base))
        .instances()
        .await
        .expect("an outage must not fail the whole inventory");
    assert_eq!(
        list.iter()
            .map(|i| (i.name.as_str(), i.unreachable, i.managed))
            .collect::<Vec<_>>(),
        [
            ("shop-web-01", true, false),
            ("shop-web-01-r2", false, true)
        ]
    );
    assert_eq!(list[1].owner.as_ref().map(|o| o.replica), Some(2));
}

#[tokio::test]
async fn maps_instance_kinds_and_ignores_unknown_fields() {
    let base = fixture_server(vec![(
        "/1.0/instances?recursion=1&all-projects=true",
        sync(json!([
            { "name": "web-01", "project": "shop", "type": "container", "status": "Running", "status_code": 103, "location": "node-1", "architecture": "x86_64", "description": "", "config": { "user.apelora.managed": "true" }, "devices": {}, "a_future_field": 1 },
            { "name": "win-01", "project": "default", "type": "virtual-machine", "status": "Stopped", "status_code": 102, "location": "node-2", "architecture": "x86_64", "description": "" },
            { "name": "odd-01", "type": "something-new" }
        ])),
    )]).await;
    let list = Provider::Incus(IncusClient::plain_for_tests(&base))
        .instances()
        .await
        .expect("instances");
    assert_eq!(
        list.iter().map(|i| i.kind).collect::<Vec<_>>(),
        vec![
            InstanceKind::Container,
            InstanceKind::VirtualMachine,
            InstanceKind::Unknown
        ]
    );
    assert_eq!(list[0].project, "shop");
    assert_eq!(
        list.iter().map(|i| i.managed).collect::<Vec<_>>(),
        vec![true, false, false],
        "only the ownership marker makes an instance Apelora's"
    );
    assert!(
        list.iter().all(|i| !i.unreachable),
        "a missing config is empty, not unknown"
    );
    assert_eq!(
        list[2].project, "",
        "missing fields default instead of failing"
    );
}

#[tokio::test]
async fn reads_projects_networks_and_pools() {
    let base = fixture_server(vec![
        ("/1.0/projects?recursion=1", sync(json!([{ "name": "default", "description": "Default Incus project", "config": {}, "used_by": [] }, { "name": "apelora", "description": "", "config": { "restricted": "true", "features.images": "true" }, "used_by": [] }]))),
        ("/1.0/networks?recursion=1&all-projects=true", sync(json!([{ "name": "incusbr0", "project": "default", "type": "bridge", "managed": true, "status": "Created", "description": "", "locations": ["node-1"], "config": {}, "used_by": [] },
            // Unmanaged host interfaces have no locations (null, as Incus 7.0.1 sends them).
            { "name": "eth0", "project": "default", "type": "physical", "managed": false, "status": "", "description": "", "locations": null, "config": {}, "used_by": [] }]))),
        ("/1.0/storage-pools?recursion=1", sync(json!([{ "name": "local", "driver": "zfs", "status": "Created", "description": "", "locations": ["node-1"], "config": {}, "used_by": [] }]))),
    ]).await;
    let p = Provider::Incus(IncusClient::plain_for_tests(&base));
    let projects = p.projects().await.expect("projects");
    assert_eq!(
        projects
            .iter()
            .map(|p| (p.name.as_str(), p.restricted))
            .collect::<Vec<_>>(),
        [("default", false), ("apelora", true)]
    );
    let nets = p.networks().await.expect("networks");
    assert_eq!((nets[0].kind.as_str(), nets[0].managed), ("bridge", true));
    assert_eq!(nets[0].locations, ["node-1"]);
    assert!(nets[1].locations.is_empty());
    assert_eq!(p.storage_pools().await.expect("pools")[0].driver, "zfs");
}

#[tokio::test]
async fn operations_accept_flat_and_grouped_shapes() {
    let op = |id: &str, status: &str| json!({ "id": id, "class": "task", "description": "Creating instance", "status": status, "status_code": 103, "err": "", "location": "node-1", "may_cancel": false, "created_at": "2026-10-20T00:00:00Z", "updated_at": "2026-10-20T00:00:01Z", "resources": {}, "metadata": {} });
    let flat = fixture_server(vec![(
        "/1.0/operations?recursion=1&all-projects=true",
        sync(json!([op("a", "Running")])),
    )])
    .await;
    assert_eq!(
        IncusClient::plain_for_tests(&flat)
            .operations()
            .await
            .expect("ops")[0]
            .id,
        "a"
    );
    let grouped = fixture_server(vec![(
        "/1.0/operations?recursion=1&all-projects=true",
        sync(json!({ "running": [op("b", "Running")], "success": [op("c", "Success")] })),
    )])
    .await;
    let mut ids: Vec<String> = IncusClient::plain_for_tests(&grouped)
        .operations()
        .await
        .expect("ops")
        .into_iter()
        .map(|o| o.id)
        .collect();
    ids.sort();
    assert_eq!(ids, vec!["b", "c"]);
}

#[tokio::test]
async fn error_envelopes_become_typed_errors() {
    let base = fixture_server(vec![
        ("/1.0", error(403, "not authorized")),
        (
            "/1.0/projects?recursion=1",
            error(500, "database is locked"),
        ),
    ])
    .await;
    let p = Provider::Incus(IncusClient::plain_for_tests(&base));
    // Errors name the request and the status, so a log line says what was refused.
    assert_eq!(
        p.server_info().await,
        Err(AdapterError::Authentication(
            "GET /1.0: HTTP 403: not authorized".into()
        ))
    );
    assert_eq!(
        p.projects().await,
        Err(AdapterError::Api {
            status: 500,
            message: "GET /1.0/projects?recursion=1: database is locked".into()
        })
    );
    assert!(matches!(
        p.storage_pools().await,
        Err(AdapterError::NotFound(_))
    ));
}

#[tokio::test]
async fn a_reply_that_is_not_json_keeps_its_http_status() {
    // A proxy in front of Incus answering with its own error page.
    let app = Router::new()
        .route(
            "/1.0",
            axum::routing::get(|| async { (StatusCode::BAD_GATEWAY, "<html>bad gateway</html>") }),
        )
        .route(
            "/1.0/projects",
            axum::routing::get(|| async { (StatusCode::UNAUTHORIZED, "<html>sign in</html>") }),
        )
        .route(
            "/1.0/networks",
            axum::routing::get(|| async { (StatusCode::OK, "<html>portal</html>") }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move { axum::serve(listener, app).await.expect("serve") });
    let c = IncusClient::plain_for_tests(&format!("http://{addr}"));
    match c.server_info().await {
        Err(AdapterError::Api { status, message }) => {
            assert_eq!(status, 502);
            assert!(message.starts_with("GET /1.0: HTTP 502"), "{message}");
        }
        other => panic!("expected an API error, got {other:?}"),
    }
    assert!(
        matches!(c.projects().await, Err(AdapterError::Authentication(m)) if m.contains("HTTP 401")),
        "a refusal by a proxy is still an authentication problem"
    );
    assert!(
        matches!(c.networks().await, Err(AdapterError::Decode(m)) if m.contains("HTTP 200")),
        "a success status with a body that is not JSON is a bad response"
    );
}

#[test]
fn request_paths_in_messages_keep_only_naming_parameters() {
    assert_eq!(
        client::loggable("/1.0/instances/web?project=apelora&target=m1"),
        "/1.0/instances/web?project=apelora&target=m1"
    );
    assert_eq!(
        client::loggable("/1.0/x?project=p&secret=abc&token"),
        "/1.0/x?project=p"
    );
    assert_eq!(client::loggable("/1.0/x?secret=abc"), "/1.0/x");
    assert_eq!(client::loggable("/1.0"), "/1.0");
}

#[tokio::test]
async fn unreachable_server_is_a_connectivity_error() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    drop(listener);
    let res = IncusClient::plain_for_tests(&format!("http://{addr}"))
        .server_info()
        .await;
    assert!(matches!(res, Err(AdapterError::Connectivity(_))), "{res:?}");
    // The message says what failed, without Incus's address or port.
    let message = res.err().map(|e| e.to_string()).unwrap_or_default();
    assert!(
        message.contains("Connection refused") || message.contains("connect"),
        "{message}"
    );
    assert!(!message.contains(&addr.port().to_string()), "{message}");
}

#[test]
fn mtls_refuses_plain_http_and_bad_certificates() {
    let cfg = IncusConfig {
        url: "http://incus.invalid:8443".into(),
        client_cert_pem: vec![],
        client_key_pem: vec![],
        server_cert_pem: vec![],
        tls_server_name: None,
        trust: crate::ServerTrust::Pinned,
    };
    assert!(matches!(
        IncusClient::mtls(&cfg),
        Err(AdapterError::InvalidConfig(_))
    ));
    let cfg = IncusConfig {
        url: "https://incus.invalid:8443".into(),
        client_cert_pem: b"not a cert".to_vec(),
        client_key_pem: b"not a key".to_vec(),
        server_cert_pem: b"nope".to_vec(),
        tls_server_name: None,
        trust: crate::ServerTrust::Pinned,
    };
    assert!(matches!(
        IncusClient::mtls(&cfg),
        Err(AdapterError::InvalidConfig(_))
    ));
    assert!(
        !format!("{cfg:?}").contains("not a key"),
        "debug output must not reveal key material"
    );
}

#[tokio::test]
async fn mock_is_labelled_and_claims_no_version() {
    let p = Provider::Mock(MockIncus::default());
    assert_eq!(p.mode(), ProviderMode::Mock);
    let info = p.server_info().await.expect("info");
    assert_eq!(info.server_version, None);
    assert!(
        p.cluster_members()
            .await
            .expect("members")
            .iter()
            .all(|m| m.name.starts_with("mock-"))
    );
    assert!(
        p.instances()
            .await
            .expect("instances")
            .iter()
            .all(|i| i.name.starts_with("mock-"))
    );
}

// ---- Lifecycle writes -------------------------------------------------------------------

type Recorded = Arc<std::sync::Mutex<Vec<(String, Value)>>>;

/// Routes on "METHOD path?query" and records every request with its JSON body.
async fn recording_server(routes: Vec<(&'static str, (u16, Value))>) -> (String, Recorded) {
    let table: Arc<HashMap<String, (u16, Value)>> =
        Arc::new(routes.into_iter().map(|(k, v)| (k.to_owned(), v)).collect());
    let seen: Recorded = Arc::default();
    let log = seen.clone();
    let app = Router::new().fallback(
        move |method: axum::http::Method, uri: Uri, body: axum::body::Bytes| {
            let (table, log) = (table.clone(), log.clone());
            async move {
                let key = format!(
                    "{method} {}",
                    uri.path_and_query().map(|p| p.as_str()).unwrap_or_default()
                );
                log.lock().expect("log").push((
                    key.clone(),
                    serde_json::from_slice(&body).unwrap_or(Value::Null),
                ));
                let (status, body) = table
                    .get(&key)
                    .cloned()
                    .unwrap_or_else(|| error(404, "not found"));
                (
                    StatusCode::from_u16(status).expect("status"),
                    axum::Json(body),
                )
                    .into_response()
            }
        },
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move { axum::serve(listener, app).await.expect("serve") });
    (format!("http://{addr}"), seen)
}

const OP: &str = "5f4c3b2a-1d0e-4f9a-8b7c-6d5e4f3a2b1c";

fn accepted() -> (u16, Value) {
    (
        202,
        json!({ "type": "async", "status": "Operation created", "status_code": 100,
                "operation": format!("/1.0/operations/{OP}"), "error_code": 0, "error": "",
                "metadata": { "id": OP, "class": "task", "status": "Running", "status_code": 103 } }),
    )
}

fn operation(status: &str, err: &str) -> (u16, Value) {
    sync(
        json!({ "id": OP, "class": "task", "description": "Creating instance", "status": status, "err": err, "may_cancel": false }),
    )
}

fn oci_spec() -> InstanceSpec {
    InstanceSpec {
        project: "apelora".into(),
        name: "web-01".into(),
        kind: InstanceKind::Container,
        source: apelora_domain::ImageSource {
            protocol: apelora_domain::ImageProtocol::Oci,
            server: "https://registry.example".into(),
            alias: "nginx:1.29".into(),
            fingerprint: None,
        },
        profiles: vec!["default".into()],
        config: [("limits.cpu".to_owned(), "1".to_owned())].into(),
        start: true,
        architectures: vec![],
        owner: None,
        network: None,
        volumes: Vec::new(),
        root_pool: None,
        secrets: Vec::new(),
        packages: Vec::new(),
    }
}

#[tokio::test]
async fn create_sends_the_spec_with_the_ownership_marker_and_returns_the_operation() {
    let (base, seen) = recording_server(vec![
        ("POST /1.0/instances?project=apelora", accepted()),
        (
            "GET /1.0/operations/5f4c3b2a-1d0e-4f9a-8b7c-6d5e4f3a2b1c/wait?timeout=15",
            operation("Success", ""),
        ),
    ])
    .await;
    let p = Provider::Incus(IncusClient::plain_for_tests(&base));
    let op = p.create_instance(&oci_spec()).await.expect("create");
    assert_eq!(op, OP);
    assert_eq!(
        p.wait_operation(&op, std::time::Duration::from_secs(60))
            .await,
        Ok(OperationOutcome::Succeeded)
    );
    let (_, body) = seen.lock().expect("log")[0].clone();
    assert_eq!(body["name"], "web-01");
    assert_eq!(body["type"], "container");
    assert_eq!(
        body["source"],
        json!({ "type": "image", "protocol": "oci", "server": "https://registry.example", "alias": "nginx:1.29" })
    );
    assert_eq!(body["config"]["user.apelora.managed"], "true");
    assert_eq!(body["profiles"], json!(["default"]));
    assert_eq!(body["config"]["limits.cpu"], "1");
    assert_eq!(body["start"], true);
}

/// A fake Incus that answers each `METHOD path?query` after its delay; anything else is a 404.
async fn slow_server(routes: Vec<(&'static str, std::time::Duration, (u16, Value))>) -> String {
    type Table = HashMap<String, (std::time::Duration, (u16, Value))>;
    let table: Arc<Table> = Arc::new(
        routes
            .into_iter()
            .map(|(k, d, v)| (k.to_owned(), (d, v)))
            .collect(),
    );
    let app = Router::new().fallback(move |method: axum::http::Method, uri: Uri| {
        let table = table.clone();
        async move {
            let key = format!(
                "{method} {}",
                uri.path_and_query().map(|p| p.as_str()).unwrap_or_default()
            );
            let (delay, (status, body)) = table
                .get(&key)
                .cloned()
                .unwrap_or_else(|| (std::time::Duration::ZERO, error(404, "not found")));
            tokio::time::sleep(delay).await;
            (
                StatusCode::from_u16(status).expect("status"),
                axum::Json(body),
            )
                .into_response()
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move { axum::serve(listener, app).await.expect("serve") });
    format!("http://{addr}")
}

/// A12 (2026-12-12): Incus answers a create only after it has asked the image's registry, and
/// took 30 s to pass on Docker Hub's refusal while the client gave up at 20 s, so the job said
/// "operation timed out". A create (and a rebuild) waits longer than an ordinary request, and
/// Incus's own answer is what the caller sees.
#[tokio::test]
async fn a_create_incus_answers_slowly_returns_incus_answer_not_a_timeout() {
    use std::time::Duration;
    let refusal = "Failed getting image: toomanyrequests: You have reached your unauthenticated pull rate limit";
    let base = slow_server(vec![
        (
            "POST /1.0/instances?project=apelora",
            Duration::from_millis(1500),
            error(500, refusal),
        ),
        (
            "GET /1.0/instances/web-01?project=apelora",
            Duration::ZERO,
            sync(
                json!({ "name": "web-01", "status": "Stopped", "architecture": "x86_64",
                "config": { "user.apelora.managed": "true" } }),
            ),
        ),
        (
            "POST /1.0/instances/web-01/rebuild?project=apelora",
            Duration::from_millis(1500),
            accepted(),
        ),
        (
            "GET /1.0",
            Duration::from_millis(1500),
            sync(server_json(true)),
        ),
    ])
    .await;
    // Ordinary requests get 1 s here, requests that make Incus contact an image server 5 s.
    let c = IncusClient::plain_for_tests(&base)
        .with_limits_for_tests(Duration::from_secs(1), Duration::from_secs(5));
    let p = Provider::Incus(c);
    let err = p.create_instance(&oci_spec()).await.expect_err("refused");
    assert!(
        matches!(&err, AdapterError::Api { status: 500, message } if message.contains("toomanyrequests")),
        "{err:?}"
    );
    assert_eq!(
        p.rebuild_instance(&oci_spec(), None)
            .await
            .expect("rebuild started"),
        OP
    );
    // An ordinary request still gives up at its own limit, and says so plainly.
    let slow = p.server_info().await.expect_err("too slow");
    assert!(
        matches!(&slow, AdapterError::Connectivity(m) if m.contains("GET /1.0: Incus did not answer within 1 s")),
        "{slow:?}"
    );
}

/// 2026-12-29: Incus gives each member 30 s for its part of the instance list and then answers
/// without it, while the client left after 20 s, at every address in turn. For half an hour of
/// slow network nothing was supervised. The list waits longer than an ordinary read.
#[tokio::test]
async fn an_instance_list_that_waited_for_a_slow_member_is_used() {
    use std::time::Duration;
    let base = slow_server(vec![(
        "GET /1.0/instances?recursion=1&all-projects=true",
        Duration::from_millis(1500),
        sync(json!([
            { "name": "shop-web-01", "project": "apelora", "type": "container", "status": "Error", "location": "node-2", "config": null },
            { "name": "shop-web-02", "project": "apelora", "type": "container", "status": "Running", "location": "node-1",
              "config": { "user.apelora.managed": "true" } }
        ])),
    )])
    .await;
    let c = IncusClient::plain_for_tests(&base)
        .with_limits_for_tests(Duration::from_secs(1), Duration::from_secs(5));
    let list = Provider::Incus(c).instances().await.expect("the list");
    assert_eq!(
        list.iter().map(|i| i.unreachable).collect::<Vec<_>>(),
        [true, false]
    );
}

const FP: &str = "0f5b9e1c2d3a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f9012345678";

#[tokio::test]
async fn a_pinned_image_is_requested_by_fingerprint() {
    let (base, seen) =
        recording_server(vec![("POST /1.0/instances?project=apelora", accepted())]).await;
    let p = Provider::Incus(IncusClient::plain_for_tests(&base));
    let mut spec = oci_spec();
    spec.kind = InstanceKind::VirtualMachine;
    spec.source = apelora_domain::ImageSource {
        protocol: apelora_domain::ImageProtocol::Simplestreams,
        server: "https://images.example".into(),
        alias: "debian/13".into(),
        fingerprint: Some(FP.into()),
    };
    spec.profiles = vec![];
    p.create_instance(&spec).await.expect("create");
    let (_, body) = seen.lock().expect("log")[0].clone();
    assert_eq!(body["type"], "virtual-machine");
    assert_eq!(
        body["profiles"],
        json!(["default"]),
        "named: without a list Incus uses the image's own, and a cached image can carry an empty one (no root disk)"
    );
    assert_eq!(
        body["source"],
        json!({ "type": "image", "protocol": "simplestreams", "server": "https://images.example",
                "alias": "debian/13", "fingerprint": FP })
    );
}

/// The mirrors are one setting for the process: every test that needs one sets the same rules, for
/// upstreams no other test uses, and other servers stay usable.
fn use_mirrors() {
    crate::set_image_mirrors(
        apelora_domain::images::ImageMirrors::parse(
            "https://upstream-only-in-this-test.example=https://images.mirror.internal,\
             https://mirrored-only-in-this-test.example=https://oci.mirror.internal",
            false,
        )
        .expect("rules"),
    );
}

#[tokio::test]
async fn images_come_from_the_installations_mirror_with_the_pin_kept() {
    use_mirrors();
    let (base, seen) =
        recording_server(vec![("POST /1.0/instances?project=apelora", accepted())]).await;
    let p = Provider::Incus(IncusClient::plain_for_tests(&base));
    let mut spec = oci_spec();
    spec.source = apelora_domain::ImageSource {
        protocol: apelora_domain::ImageProtocol::Simplestreams,
        server: "https://upstream-only-in-this-test.example".into(),
        alias: "debian/13".into(),
        fingerprint: Some(FP.into()),
    };
    p.create_instance(&spec).await.expect("create");
    let (_, body) = seen.lock().expect("log")[0].clone();
    assert_eq!(body["source"]["server"], "https://images.mirror.internal");
    assert_eq!(body["source"]["fingerprint"], FP);
    assert_eq!(body["source"]["alias"], "debian/13");
}

/// The account goes into the address of its own registry, as Incus takes one, and nowhere else.
#[tokio::test]
async fn an_account_goes_to_its_registry_and_never_to_a_mirror() {
    use_mirrors();
    let login = crate::RegistryLogin {
        username: "robot$pull%7e".into(),
        password: "p@ss/w:rd%41%+#? é".into(),
    };
    assert!(!format!("{login:?}").contains("p@ss"));
    let (base, seen) =
        recording_server(vec![("POST /1.0/instances?project=apelora", accepted())]).await;
    let p = Provider::Incus(IncusClient::plain_for_tests(&base));
    for server in [
        "https://registry.example:5000",
        "https://mirrored-only-in-this-test.example",
    ] {
        let mut spec = oci_spec();
        spec.source.server = server.into();
        p.create_instance_on(&spec, None, Some(&login))
            .await
            .expect("create");
    }
    let seen = seen.lock().expect("log");
    let sent = seen[0].1["source"]["server"].as_str().expect("server");
    let url = reqwest::Url::parse(sent).expect("url");
    assert_eq!(
        (url.host_str(), url.port()),
        (Some("registry.example"), Some(5000))
    );
    assert!(!sent.ends_with('/') && !sent.contains("p@ss/"), "{sent}");
    // What Incus reads out of it.
    let decoded = |text: &str| {
        let (mut bytes, mut rest) = (Vec::new(), text.as_bytes());
        while let Some((&b, after)) = rest.split_first() {
            if b == b'%' {
                let hex = std::str::from_utf8(&after[..2]).expect("ascii");
                bytes.push(u8::from_str_radix(hex, 16).expect("two hex digits"));
                rest = &after[2..];
            } else {
                bytes.push(b);
                rest = after;
            }
        }
        String::from_utf8(bytes).expect("text")
    };
    assert_eq!(decoded(url.username()), login.username);
    assert_eq!(decoded(url.password().expect("password")), login.password);
    assert_eq!(seen[1].1["source"]["server"], "https://oci.mirror.internal");
    for (_, body) in seen.iter() {
        assert!(!body["config"].to_string().contains("p@ss"));
    }
}

#[tokio::test]
async fn invalid_specs_never_reach_incus() {
    let (base, seen) = recording_server(vec![]).await;
    let p = Provider::Incus(IncusClient::plain_for_tests(&base));
    let bad = InstanceSpec {
        name: "../../1.0/cluster".into(),
        ..oci_spec()
    };
    assert!(matches!(
        p.create_instance(&bad).await,
        Err(AdapterError::InvalidConfig(_))
    ));
    assert!(matches!(
        p.wait_operation("../evil", std::time::Duration::from_secs(1))
            .await,
        Err(AdapterError::InvalidConfig(_))
    ));
    assert!(seen.lock().expect("log").is_empty());
}

#[tokio::test]
async fn reads_ownership_and_reports_failed_operations() {
    let (base, seen) = recording_server(vec![
        (
            "GET /1.0/instances/web-01?project=apelora",
            sync(
                json!({ "name": "web-01", "status": "Running", "architecture": "aarch64",
                        "config": { "user.apelora.managed": "true", "image.os": "Debian", "volatile.base_image": FP } }),
            ),
        ),
        (
            "GET /1.0/instances/theirs?project=apelora",
            sync(json!({ "name": "theirs", "status": "Running", "config": {} })),
        ),
        ("PUT /1.0/instances/web-01/state?project=apelora", accepted()),
        ("DELETE /1.0/instances/web-01?project=apelora", accepted()),
        (
            "GET /1.0/operations/5f4c3b2a-1d0e-4f9a-8b7c-6d5e4f3a2b1c/wait?timeout=15",
            operation("Failure", "Failed to stop instance"),
        ),
    ])
    .await;
    let p = Provider::Incus(IncusClient::plain_for_tests(&base));
    assert_eq!(
        p.instance("apelora", "web-01").await,
        Ok(Some(InstanceState {
            status: "Running".into(),
            managed: true,
            architecture: "aarch64".into(),
            base_image: Some(FP.into()),
            location: String::new(),
            volume_devices: Vec::new(),
            kind: InstanceKind::Unknown,
            stateful: false,
            limits: Default::default(),
            packages: Vec::new(),
            built_from: None,
            settings: Default::default(),
        }))
    );
    assert_eq!(
        p.instance("apelora", "theirs")
            .await
            .map(|s| s.map(|s| s.managed)),
        Ok(Some(false))
    );
    assert_eq!(p.instance("apelora", "gone").await, Ok(None));
    let op = p
        .change_state("apelora", "web-01", InstanceAction::Stop, true)
        .await
        .expect("stop");
    assert_eq!(
        p.wait_operation(&op, std::time::Duration::from_secs(60))
            .await,
        Ok(OperationOutcome::Failed("Failed to stop instance".into()))
    );
    assert_eq!(
        p.delete_instance("apelora", "web-01").await.as_deref(),
        Ok(OP)
    );
    let log = seen.lock().expect("log").clone();
    let state = log
        .iter()
        .find(|(k, _)| k.starts_with("PUT"))
        .expect("state request");
    assert_eq!(
        state.1,
        json!({ "action": "stop", "timeout": 30, "force": true })
    );
}

#[tokio::test]
async fn a_sync_reply_to_a_write_is_not_mistaken_for_an_operation() {
    let (base, _) = recording_server(vec![(
        "DELETE /1.0/instances/web-01?project=apelora",
        sync(json!({})),
    )])
    .await;
    let p = Provider::Incus(IncusClient::plain_for_tests(&base));
    assert!(matches!(
        p.delete_instance("apelora", "web-01").await,
        Err(AdapterError::Decode(_))
    ));
}

#[tokio::test]
async fn mock_lifecycle_is_shared_between_clones_and_marks_ownership() {
    let a = Provider::Mock(MockIncus::default());
    let b = a.clone();
    a.create_instance(&InstanceSpec {
        project: "default".into(),
        ..oci_spec()
    })
    .await
    .expect("create");
    assert_eq!(
        b.instance("default", "web-01").await,
        Ok(Some(InstanceState {
            status: "Running".into(),
            managed: true,
            architecture: "x86_64".into(),
            base_image: None,
            location: "mock-member-01".into(),
            volume_devices: Vec::new(),
            kind: InstanceKind::Container,
            stateful: false,
            limits: std::collections::BTreeMap::from([("limits.cpu".to_owned(), "1".to_owned())]),
            packages: Vec::new(),
            built_from: Some(apelora_domain::plan::spec_fingerprint(&InstanceSpec {
                name: "web-01".into(),
                config: [("limits.cpu".to_owned(), "1".to_owned())].into(),
                ..oci_spec()
            })),
            settings: std::collections::BTreeMap::from([("limits.cpu".to_owned(), "1".to_owned())]),
        }))
    );
    assert_eq!(
        b.instance("default", "mock-web-01")
            .await
            .map(|s| s.map(|s| s.managed)),
        Ok(Some(false)),
        "seeded instances are not Apelora's"
    );
    assert!(matches!(
        b.delete_instance("default", "web-01").await,
        Err(AdapterError::Api { status: 400, .. })
    ));
    b.change_state("default", "web-01", InstanceAction::Stop, false)
        .await
        .expect("stop");
    b.delete_instance("default", "web-01")
        .await
        .expect("delete");
    assert_eq!(a.instance("default", "web-01").await, Ok(None));
    assert_eq!(a.instances().await.map(|v| v.len()), Ok(4));
}

fn token_op(id: &str, member: &str, secret: &str) -> Value {
    json!({ "id": id, "class": "token", "description": "Cluster join token", "status": "Running", "status_code": 103,
            "metadata": { "serverName": member, "secret": secret, "fingerprint": "ab12",
                          "addresses": ["192.0.2.10:8443"], "expiresAt": "2026-10-20T03:00:00.123456789Z" } })
}

#[tokio::test]
async fn join_tokens_are_created_listed_and_revoked_without_exposing_secrets() {
    let other = "0d0e0f00-1111-4222-8333-444455556666";
    let (base, seen) = recording_server(vec![
        (
            "POST /1.0/cluster/members",
            (
                202,
                json!({ "type": "async", "status": "Operation created", "status_code": 100,
                        "operation": format!("/1.0/operations/{OP}"), "error_code": 0, "error": "",
                        "metadata": token_op(OP, "member-2", "s3cr3t") }),
            ),
        ),
        (
            "GET /1.0/operations?recursion=1",
            sync(json!({ "running": [
                token_op(OP, "member-2", "s3cr3t"),
                { "id": other, "class": "task", "status": "Running", "metadata": {} },
            ] })),
        ),
        (
            "DELETE /1.0/operations/5f4c3b2a-1d0e-4f9a-8b7c-6d5e4f3a2b1c",
            sync(json!({})),
        ),
    ])
    .await;
    let p = Provider::Incus(IncusClient::plain_for_tests(&base));

    let t = p.create_join_token("member-2").await.expect("token");
    assert_eq!(t.member_name, "member-2");
    assert_eq!(t.expires_at, "2026-10-20T03:00:00.123456789Z");
    use base64::Engine as _;
    let decoded: Value = serde_json::from_slice(
        &base64::engine::general_purpose::STANDARD
            .decode(&t.token)
            .expect("base64"),
    )
    .expect("json");
    assert_eq!(
        decoded,
        json!({ "server_name": "member-2", "fingerprint": "ab12", "addresses": ["192.0.2.10:8443"],
                "secret": "s3cr3t", "expires_at": "2026-10-20T03:00:00.123456789Z" }),
        "the format `incus admin init` accepts"
    );
    assert!(!format!("{t:?}").contains(&t.token));

    let pending = p.join_tokens().await.expect("list");
    assert_eq!(
        pending,
        vec![PendingJoin {
            member_name: "member-2".into(),
            expires_at: "2026-10-20T03:00:00.123456789Z".into()
        }]
    );
    assert_eq!(p.revoke_join_token("member-2").await, Ok(true));
    assert_eq!(p.revoke_join_token("member-9").await, Ok(false));
    let log = seen.lock().expect("log").clone();
    assert_eq!(log[0].1, json!({ "server_name": "member-2" }));
    assert!(
        log.iter()
            .any(|(k, _)| k == &format!("DELETE /1.0/operations/{OP}"))
    );
    assert!(
        !log.iter()
            .any(|(k, _)| k.contains(other) && k.starts_with("DELETE")),
        "other operations are never cancelled"
    );
    assert!(matches!(
        p.create_join_token("../x").await,
        Err(AdapterError::InvalidConfig(_))
    ));
}

#[tokio::test]
async fn mock_join_tokens_are_labelled_and_refuse_existing_members() {
    let p = Provider::Mock(MockIncus::default());
    let t = p.create_join_token("mock-member-04").await.expect("token");
    assert!(t.token.starts_with("mock-"));
    assert_eq!(p.join_tokens().await.expect("list").len(), 1);
    assert!(p.create_join_token("mock-member-01").await.is_err());
    assert_eq!(p.revoke_join_token("mock-member-04").await, Ok(true));
    assert!(p.join_tokens().await.expect("list").is_empty());
}

#[tokio::test]
async fn network_objects_are_created_once_never_adopted_and_addresses_are_read() {
    let (base, seen) = recording_server(vec![
        ("GET /1.0/networks/shop?project=apelora", error(404, "not found")),
        ("POST /1.0/networks?project=apelora", sync(json!({}))),
        (
            "GET /1.0/network-acls/shop-web-01?project=apelora",
            sync(json!({ "name": "shop-web-01", "config": { "user.apelora.managed": "true", "user.apelora.application": "shop" } })),
        ),
        (
            "GET /1.0/network-address-sets/shop-web-01?project=apelora",
            sync(json!({ "name": "shop-web-01", "config": {} })),
        ),
        (
            "GET /1.0/instances/shop-web-01/state?project=apelora",
            sync(json!({ "status": "Running", "network": { "eth0": { "addresses": [
                { "family": "inet", "address": "10.13.53.2", "scope": "global" },
                { "family": "inet6", "address": "fe80::1", "scope": "link" },
                { "family": "inet6", "address": "fd42::2", "scope": "global" } ] },
                "lo": { "addresses": [{ "family": "inet", "address": "127.0.0.1", "scope": "local" }] } } })),
        ),
        (
            "GET /1.0/instances/stopped/state?project=apelora",
            sync(json!({ "status": "Stopped", "network": null })),
        ),
        // A virtual machine names its interface itself. The one Incus gave it has a device on
        // the member (`host_name`); a bridge a program made inside the machine has none.
        (
            "GET /1.0/instances/shop-vm-01/state?project=apelora",
            sync(json!({ "status": "Running", "network": {
                "docker0": { "host_name": "", "addresses": [{ "family": "inet", "address": "172.17.0.1", "scope": "global" }] },
                "enp5s0": { "host_name": "tap91ce9c0f", "addresses": [{ "family": "inet", "address": "10.13.53.9", "scope": "global" }] },
                "lo": { "host_name": "", "addresses": [{ "family": "inet", "address": "127.0.0.1", "scope": "local" }] } } })),
        ),
    ])
    .await;
    let c = IncusClient::plain_for_tests(&base);
    c.ensure_network("apelora", "shop", "incusbr0", "shop")
        .await
        .expect("created");
    c.ensure_acl("apelora", "shop-web-01", "shop")
        .await
        .expect("already ours");
    assert!(
        matches!(
            c.ensure_address_set("apelora", "shop-web-01", "shop").await,
            Err(AdapterError::Api { status: 409, .. })
        ),
        "an object without Apelora's marker is never adopted"
    );
    assert_eq!(
        c.instance_addresses("apelora", "shop-web-01").await,
        Ok(vec!["10.13.53.2/32".to_owned(), "fd42::2/128".to_owned()])
    );
    assert_eq!(c.instance_addresses("apelora", "stopped").await, Ok(vec![]));
    assert_eq!(
        c.instance_addresses("apelora", "shop-vm-01").await,
        Ok(vec!["10.13.53.9/32".to_owned()])
    );
    let log = seen.lock().expect("log").clone();
    let created = log
        .iter()
        .find(|(k, _)| k.starts_with("POST /1.0/networks"))
        .expect("post");
    assert_eq!(
        created.1,
        json!({ "name": "shop", "type": "ovn", "description": "Apelora application network",
                "config": { "network": "incusbr0", "dns.domain": "shop.internal", "dns.search": "shop.internal,incus",
                            "user.apelora.managed": "true", "user.apelora.application": "shop" } }),
        "its name domain is there before the first instance: a later change splits their names"
    );
}

/// Incus keeps a network whose creation it refused as `Errored`, and answers every change to it
/// with an error: it is removed, and so made again, when it is this application's.
#[tokio::test]
async fn a_network_whose_creation_failed_is_made_again() {
    let network = |status: &str, application: &str| {
        sync(json!({ "name": "shop", "type": "ovn", "status": status,
            "config": { "user.apelora.managed": "true", "user.apelora.application": application } }))
    };
    for (status, application, expect) in [
        ("Errored", "shop", vec!["DELETE"]),
        ("Created", "shop", vec![]),
        // Another worker may be making it right now.
        ("Pending", "shop", vec![]),
        ("Errored", "other", vec![]),
    ] {
        let (base, seen) = recording_server(vec![
            (
                "GET /1.0/networks/shop?project=apelora",
                network(status, application),
            ),
            ("DELETE /1.0/networks/shop?project=apelora", sync(json!({}))),
        ])
        .await;
        let done = IncusClient::plain_for_tests(&base)
            .ensure_network("apelora", "shop", "incusbr0", "shop")
            .await;
        assert_eq!(done.is_ok(), application == "shop", "{status}: {done:?}");
        let log = seen.lock().expect("log").clone();
        let changes: Vec<&str> = log
            .iter()
            .filter_map(|(k, _)| k.split_once(' '))
            .map(|(m, _)| m)
            .filter(|m| *m != "GET")
            .collect();
        assert_eq!(changes, expect, "{status} of {application}");
    }
}

/// The network's first resolvers (`user.apelora.dns.upstream`) are recorded whether or not the
/// application has a resolver module, and stay when a resolver module is removed: every
/// module's name lookup rules are built from them.
#[tokio::test]
async fn the_first_resolvers_are_recorded_without_a_resolver_and_kept_when_one_leaves() {
    let put = "PUT /1.0/networks/shop?project=apelora";
    let get = "GET /1.0/networks/shop?project=apelora";
    let written = |seen: &Recorded| {
        let log = seen.lock().expect("log").clone();
        log.iter()
            .rev()
            .find(|(k, _)| k == put)
            .map(|(_, body)| body["config"].clone())
            .expect("put")
    };
    // No resolver module: the resolvers learned from an instance are recorded.
    let (base, seen) = recording_server(vec![
        (
            get,
            sync(
                json!({ "name": "shop", "description": "Apelora application network",
                "config": { "network": "incusbr0", "ipv4.address": "10.176.242.1/24" } }),
            ),
        ),
        (put, sync(json!({}))),
    ])
    .await;
    let c = IncusClient::plain_for_tests(&base);
    c.publish_service_dns(
        "apelora",
        "shop",
        "shop",
        "",
        Some(""),
        Some("10.8.171.1,fd42::1"),
    )
    .await
    .expect("published");
    let config = written(&seen);
    assert_eq!(
        config["user.apelora.dns.upstream"],
        json!("10.8.171.1,fd42::1"),
        "{config}"
    );
    assert!(config.get("dns.nameservers").is_none(), "{config}");
    assert_eq!(config["ipv4.address"], json!("10.176.242.1/24"));
    // While the resolver is not ready (`None`), they are recorded all the same.
    c.publish_service_dns("apelora", "shop", "shop", "", None, Some("10.8.171.1"))
        .await
        .expect("published");
    assert_eq!(
        written(&seen)["user.apelora.dns.upstream"],
        json!("10.8.171.1")
    );

    // A resolver module was advertised and is removed: its nameservers go, the first
    // resolvers stay, also when this sync did not learn them again.
    let (base, seen) = recording_server(vec![
        (
            get,
            sync(
                json!({ "name": "shop", "description": "Apelora application network",
                "config": { "network": "incusbr0", "dns.nameservers": "10.176.242.7",
                    "user.apelora.dns.via": "resolver",
                    "user.apelora.dns.upstream": "10.8.171.1" } }),
            ),
        ),
        (put, sync(json!({}))),
    ])
    .await;
    let c = IncusClient::plain_for_tests(&base);
    c.publish_service_dns("apelora", "shop", "shop", "", Some(""), None)
        .await
        .expect("published");
    let config = written(&seen);
    assert!(config.get("dns.nameservers").is_none(), "{config}");
    assert!(config.get("user.apelora.dns.via").is_none(), "{config}");
    assert_eq!(
        config["user.apelora.dns.upstream"],
        json!("10.8.171.1"),
        "{config}"
    );
}

/// The mock reports the recorded first resolvers on the network, as Incus does, so the sync
/// and the Console's Networks page read them from the same place.
#[tokio::test]
async fn the_mock_network_reports_its_recorded_first_resolvers() {
    let p = Provider::Mock(MockIncus::default());
    p.ensure_network("apelora", "shop", "incusbr0", "shop")
        .await
        .expect("network");
    let recorded = async || {
        p.network("apelora", "shop")
            .await
            .expect("read")
            .expect("network")
            .config
            .get("user.apelora.dns.upstream")
            .cloned()
    };
    assert_eq!(recorded().await, None);
    p.publish_service_dns("apelora", "shop", "shop", "", Some(""), Some("192.0.2.53"))
        .await
        .expect("published");
    assert_eq!(recorded().await.as_deref(), Some("192.0.2.53"));
    p.publish_service_dns("apelora", "shop", "shop", "", Some(""), None)
        .await
        .expect("published");
    assert_eq!(
        recorded().await.as_deref(),
        Some("192.0.2.53"),
        "kept without a resolver module"
    );
}

/// The health check reply rule is the one rule with a source port. It is read back as it was
/// written, so a sync sees it unchanged; Incus reports the field empty, or not at all, on the
/// other rules, and both read as no source port.
#[tokio::test]
async fn an_acl_rule_keeps_its_source_port_when_written_and_read() {
    use apelora_domain::network::AclRule;
    let reply = AclRule {
        action: "allow".into(),
        source: String::new(),
        destination: "10.176.242.254/32".into(),
        protocol: "tcp".into(),
        destination_port: String::new(),
        source_port: "80,443".into(),
        state: "enabled".into(),
        description: "health check reply".into(),
    };
    let to_db = AclRule {
        destination: "$shop-db-01".into(),
        destination_port: "5432".into(),
        source_port: String::new(),
        description: "to db-01".into(),
        ..reply.clone()
    };
    let (base, seen) = recording_server(vec![
        (
            "PUT /1.0/network-acls/shop-web-01?project=apelora",
            sync(json!({})),
        ),
        (
            "GET /1.0/network-acls?recursion=1&project=apelora",
            sync(json!([{ "name": "shop-web-01",
                "config": { "user.apelora.managed": "true", "user.apelora.application": "shop" },
                "ingress": [],
                "egress": [
                    { "action": "allow", "destination": "$shop-db-01", "protocol": "tcp",
                      "destination_port": "5432", "source_port": "", "icmp_type": "", "icmp_code": "",
                      "state": "enabled", "description": "to db-01" },
                    { "action": "allow", "destination": "10.176.242.254/32", "protocol": "tcp",
                      "source_port": "80,443", "state": "enabled", "description": "health check reply" }
                ] }])),
        ),
    ])
    .await;
    let c = IncusClient::plain_for_tests(&base);
    let egress = [to_db, reply];
    c.set_acl_rules("apelora", "shop-web-01", &[], &egress, "shop")
        .await
        .expect("written");
    let log = seen.lock().expect("log").clone();
    assert_eq!(
        log[0].1["egress"],
        json!([
            { "action": "allow", "destination": "$shop-db-01", "protocol": "tcp",
              "destination_port": "5432", "state": "enabled", "description": "to db-01" },
            { "action": "allow", "destination": "10.176.242.254/32", "protocol": "tcp",
              "source_port": "80,443", "state": "enabled", "description": "health check reply" }
        ]),
        "a rule without a source port does not send the field"
    );
    let acls = c.network_acls("apelora").await.expect("acls");
    assert_eq!(acls[0].egress, egress, "read back as written");
}

/// The load balancer's state (`backend_health`, each backend's ports with a status): a backend
/// OVN has not checked yet is `unknown`; one without ports says nothing either; and a state with
/// no health at all (`backend_health: null`) leaves every backend out rather than failing, so
/// the supervisor can see the missing entries and repair them.
#[tokio::test]
async fn load_balancer_health_reads_each_backend_and_tolerates_none() {
    let state = "/1.0/networks/shop/load-balancers/198.18.100.1/state?project=apelora";
    let none = "/1.0/networks/shop/load-balancers/198.18.100.2/state?project=apelora";
    let base = fixture_server(vec![
        (
            state,
            sync(json!({ "backend_health": {
                "r1": { "address": "10.0.0.2", "ports": [{ "protocol": "tcp", "port": 80, "status": "online" }] },
                "r2": { "address": "10.0.0.3", "ports": [{ "protocol": "tcp", "port": 80, "status": "unknown" }] },
                "r3": { "address": "10.0.0.4", "ports": [] }
            } })),
        ),
        (none, sync(json!({ "backend_health": null }))),
    ])
    .await;
    let c = IncusClient::plain_for_tests(&base);
    assert_eq!(
        c.load_balancer_health("apelora", "shop", "198.18.100.1")
            .await
            .expect("state"),
        [("r1", "online"), ("r2", "unknown"), ("r3", "unknown")]
            .map(|(b, s)| (b.to_owned(), s.to_owned()))
    );
    assert_eq!(
        c.load_balancer_health("apelora", "shop", "198.18.100.2")
            .await
            .expect("a state without health is not an error"),
        Vec::<(String, String)>::new()
    );
}

#[tokio::test]
async fn an_instance_is_created_on_the_member_that_is_named_and_the_name_is_checked() {
    let (base, seen) = recording_server(vec![(
        "POST /1.0/instances?project=apelora&target=node-2",
        accepted(),
    )])
    .await;
    let p = Provider::Incus(IncusClient::plain_for_tests(&base));
    p.create_instance_on(&oci_spec(), Some("node-2"), None)
        .await
        .expect("create");
    let refused = p.create_instance_on(&oci_spec(), Some("a&b=c"), None).await;
    assert!(refused.is_err(), "never part of another query");
    assert_eq!(seen.lock().expect("log").len(), 1);
}

#[tokio::test]
async fn an_attached_instance_gets_its_nic_on_the_application_network_with_its_acl() {
    let (base, seen) =
        recording_server(vec![("POST /1.0/instances?project=apelora", accepted())]).await;
    let mut spec = oci_spec();
    spec.network = Some(apelora_domain::network::attachment(
        "shop", "web-01", "incusbr0",
    ));
    IncusClient::plain_for_tests(&base)
        .create_instance(&spec, None, "https://registry.example")
        .await
        .expect("create");
    let (_, body) = seen.lock().expect("log")[0].clone();
    assert_eq!(
        body["devices"]["eth0"],
        json!({ "type": "nic", "name": "eth0", "network": "shop", "security.acls": "shop-web-01",
                "security.acls.default.ingress.action": "reject", "security.acls.default.egress.action": "reject" })
    );
}

#[test]
fn volume_sizes_are_read_in_the_units_incus_stores() {
    use crate::client::parse_mib;
    assert_eq!(parse_mib("256MiB"), Some(256));
    assert_eq!(parse_mib("2GiB"), Some(2048));
    assert_eq!(parse_mib("1TiB"), Some(1024 * 1024));
    assert_eq!(parse_mib("1GB"), None);
    assert_eq!(parse_mib("GiB"), None);
    assert_eq!(parse_mib(""), None);
}

// Shapes as the four-member test cluster answered them (Incus 7.0.1, 2026-10-21), trimmed.
#[tokio::test]
async fn reads_member_resources_and_state() {
    let base = fixture_server(vec![
        (
            "/1.0/resources?target=node-1",
            sync(json!({
                "cpu": { "architecture": "aarch64", "sockets": [], "total": 4 },
                "memory": { "total": 8_589_934_592u64, "used": 1_011_253_248u64, "hugepages_total": 0 },
            })),
        ),
        (
            "/1.0/cluster/members/node-1/state",
            sync(json!({
                "sysinfo": { "uptime": 82003, "load_averages": [0.0, 0.01, 0.0], "total_ram": 8_326_721_536u64, "free_ram": 1_637_445_632u64, "processes": 180 },
                "storage_pools": {
                    "local": { "space": { "used": 2_403_594_240u64, "total": 21_474_836_480u64 }, "inodes": { "used": 0, "total": 0 } },
                },
            })),
        ),
    ])
    .await;
    let p = Provider::Incus(IncusClient::plain_for_tests(&base));
    let r = p.server_resources(Some("node-1")).await.expect("resources");
    assert_eq!(r.cpu_threads, Some(4));
    // Memory "used" comes from /1.0/resources (without caches), not total minus free RAM.
    let m = r.memory.expect("memory");
    assert_eq!(
        (m.used_bytes, m.total_bytes),
        (1_011_253_248, 8_589_934_592)
    );
    assert_eq!(r.load_averages, [0.0, 0.01, 0.0]);
    assert_eq!(r.uptime_secs, Some(82003));
    assert_eq!(r.pools.len(), 1);
    assert_eq!(r.pools[0].name, "local");
    assert_eq!(r.pools[0].total_bytes, 21_474_836_480);
    // A member that does not answer is an error, never zeros; bad names are refused first.
    assert!(matches!(
        p.server_resources(Some("node-2")).await,
        Err(AdapterError::NotFound(_))
    ));
    assert!(matches!(
        p.server_resources(Some("bad name")).await,
        Err(AdapterError::InvalidConfig(_))
    ));
}

#[tokio::test]
async fn reads_standalone_resources_with_pool_space() {
    let base = fixture_server(vec![
        (
            "/1.0/resources",
            sync(json!({ "cpu": { "total": 2 }, "memory": { "total": 0, "used": 0 } })),
        ),
        (
            "/1.0/storage-pools?recursion=1",
            sync(json!([{ "name": "default", "driver": "dir", "status": "Created" }])),
        ),
        (
            "/1.0/storage-pools/default/resources",
            sync(json!({ "space": { "used": 10, "total": 100 } })),
        ),
    ])
    .await;
    let p = Provider::Incus(IncusClient::plain_for_tests(&base));
    let r = p.server_resources(None).await.expect("resources");
    assert_eq!(r.cpu_threads, Some(2));
    assert_eq!(r.memory, None, "an unreported total is unknown, not zero");
    assert!(r.load_averages.is_empty() && r.uptime_secs.is_none());
    assert_eq!((r.pools[0].used_bytes, r.pools[0].total_bytes), (10, 100));
}

#[tokio::test]
async fn mock_resources_follow_member_status() {
    let mock = MockIncus::default();
    let p = Provider::Mock(mock.clone());
    let r = p
        .server_resources(Some("mock-member-02"))
        .await
        .expect("mock");
    assert_eq!(r.cpu_threads, Some(8));
    mock.members.lock().expect("members")[1].status = "Offline".into();
    assert!(matches!(
        p.server_resources(Some("mock-member-02")).await,
        Err(AdapterError::Connectivity(_))
    ));
    assert!(matches!(
        p.server_resources(Some("nope")).await,
        Err(AdapterError::NotFound(_))
    ));
    assert!(p.server_resources(None).await.is_ok());
}

#[test]
fn metrics_label_endpoints_by_template_never_by_name() {
    let t = client::endpoint_template;
    assert_eq!(t("/1.0"), "/1.0");
    assert_eq!(
        t("/1.0/instances/shop-web-01/state?project=apelora"),
        "/1.0/instances/{id}/state"
    );
    // An instance called like a fixed segment is still a name.
    assert_eq!(t("/1.0/instances/state"), "/1.0/instances/{id}");
    assert_eq!(
        t("/1.0/storage-pools/local/volumes/custom/shop-db-01-data?target=m1"),
        "/1.0/storage-pools/{id}/volumes/custom/{id}"
    );
    assert_eq!(
        t("/1.0/operations/0b7e4f3c-1111-2222-3333-444455556666/wait?timeout=15"),
        "/1.0/operations/{id}/wait"
    );
    assert_eq!(
        t("/1.0/networks/apelora-shop/load-balancers/10.0.0.5"),
        "/1.0/networks/{id}/load-balancers/{id}"
    );
    assert_eq!(t("/1.0/cluster/groups?recursion=1"), "/1.0/cluster/groups");
    assert_eq!(
        t("/1.0/metadata/configuration"),
        "/1.0/metadata/configuration"
    );
    assert_eq!(t("/1.0/something-new/x"), "/1.0/{id}/{id}");
}

#[tokio::test]
async fn each_request_is_counted_by_template_and_outcome_and_sets_reachability() {
    let base = fixture_server(vec![("/1.0", sync(server_json(true)))]).await;
    let p = Provider::Incus(IncusClient::plain_for_tests(&base));
    let ok_before = apelora_metrics::INCUS_REQUESTS.get(&["/1.0", "GET", "ok"]);
    p.server_info().await.expect("info");
    assert!(apelora_metrics::INCUS_REQUESTS.get(&["/1.0", "GET", "ok"]) >= ok_before + 1.0);
    assert!(apelora_metrics::INCUS_LAST_SUCCESS.get(&[]).is_some());
    let missing = "/1.0/instances/{id}";
    let before = apelora_metrics::INCUS_REQUESTS.get(&[missing, "GET", "not_found"]);
    assert_eq!(
        p.instance("apelora", "gone-one").await.expect("absent"),
        None
    );
    assert!(apelora_metrics::INCUS_REQUESTS.get(&[missing, "GET", "not_found"]) >= before + 1.0);
    // Nothing listens on port 9 of the loopback address: counted as unreachable.
    let down = Provider::Incus(IncusClient::plain_for_tests("http://127.0.0.1:9"));
    let before = apelora_metrics::INCUS_REQUESTS.get(&["/1.0", "GET", "unreachable"]);
    assert!(down.server_info().await.is_err());
    assert!(apelora_metrics::INCUS_REQUESTS.get(&["/1.0", "GET", "unreachable"]) >= before + 1.0);
    let text = apelora_metrics::render(false);
    assert!(!text.contains("gone-one"), "names never become labels");
}

#[tokio::test]
async fn cluster_settings_are_changed_with_only_the_named_keys_and_checked_values() {
    let (base, seen) = recording_server(vec![("PATCH /1.0", sync(json!({})))]).await;
    let p = Provider::Incus(IncusClient::plain_for_tests(&base));
    let changes = std::collections::BTreeMap::from([
        ("cluster.max_standby".to_owned(), Some("1".to_owned())),
        ("cluster.join_token_expiry".to_owned(), None),
    ]);
    p.set_server_config(&changes).await.expect("changed");
    {
        let seen = seen.lock().expect("log");
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].0, "PATCH /1.0");
        assert_eq!(
            seen[0].1,
            json!({ "config": { "cluster.max_standby": "1", "cluster.join_token_expiry": "" } }),
            "a removed key is sent empty; nothing else is sent"
        );
    }
    // Refused before any request: an unknown key, a bad value, nothing at all.
    for bad in [
        std::collections::BTreeMap::from([(
            "core.https_address".to_owned(),
            Some(":8443".to_owned()),
        )]),
        std::collections::BTreeMap::from([("cluster.max_voters".to_owned(), Some("4".to_owned()))]),
        std::collections::BTreeMap::new(),
    ] {
        let err = p.set_server_config(&bad).await.expect_err("refused");
        assert!(matches!(err, AdapterError::InvalidConfig(_)), "{err:?}");
    }
    assert_eq!(
        seen.lock().expect("log").len(),
        1,
        "no further request was made"
    );
}

#[tokio::test]
async fn the_mock_applies_and_removes_settings_in_its_own_configuration() {
    let p = Provider::Mock(MockIncus::default());
    let keys = ["cluster.max_standby", "cluster.max_voters"];
    p.set_server_config(&std::collections::BTreeMap::from([
        ("cluster.max_standby".to_owned(), Some("1".to_owned())),
        ("cluster.max_voters".to_owned(), Some("5".to_owned())),
    ]))
    .await
    .expect("set");
    let now = p.server_config(&keys).await.expect("read");
    assert_eq!(
        (
            now["cluster.max_standby"].as_str(),
            now["cluster.max_voters"].as_str()
        ),
        ("1", "5")
    );
    p.set_server_config(&std::collections::BTreeMap::from([(
        "cluster.max_standby".to_owned(),
        None,
    )]))
    .await
    .expect("unset");
    let now = p.server_config(&keys).await.expect("read");
    assert!(!now.contains_key("cluster.max_standby") && now["cluster.max_voters"] == "5");
}

fn instance_detail(status: &str, managed: bool) -> (u16, Value) {
    sync(json!({
        "name": "web-01", "status": status, "architecture": "x86_64",
        "config": if managed { json!({"user.apelora.managed": "true"}) } else { json!({}) },
    }))
}

fn exec_result(status: &str, ret: Option<i64>, err: &str) -> (u16, Value) {
    sync(
        json!({ "id": OP, "class": "task", "status": status, "err": err,
                 "metadata": ret.map_or(Value::Null, |r| json!({ "return": r })) }),
    )
}

fn probe_command() -> Vec<String> {
    vec!["pg_isready".into(), "-q".into()]
}

#[tokio::test]
async fn a_readiness_command_runs_without_a_terminal_as_the_given_user_and_its_exit_status_is_read()
{
    let exec = "POST /1.0/instances/web-01/exec?project=apelora";
    let wait = "GET /1.0/operations/5f4c3b2a-1d0e-4f9a-8b7c-6d5e4f3a2b1c/wait?timeout=5";
    for (ret, want) in [(0, 0), (3, 3)] {
        let (base, seen) = recording_server(vec![
            (
                "GET /1.0/instances/web-01?project=apelora",
                instance_detail("Running", true),
            ),
            (exec, accepted()),
            (wait, exec_result("Success", Some(ret), "")),
        ])
        .await;
        let p = Provider::Incus(IncusClient::plain_for_tests(&base));
        let run = p
            .run_probe("apelora", "web-01", &probe_command(), 65534, 5)
            .await
            .expect("run");
        assert_eq!(
            run,
            ProbeRun {
                exit: Some(want),
                timed_out: false,
                error: None
            }
        );
        let seen = seen.lock().expect("log");
        let body = &seen.iter().find(|(k, _)| k == exec).expect("exec call").1;
        assert_eq!(body["command"], json!(["pg_isready", "-q"]));
        assert_eq!(body["interactive"], json!(false));
        assert_eq!(body["wait-for-websocket"], json!(false));
        assert_eq!(
            body["record-output"],
            json!(false),
            "output is discarded, not stored in the instance"
        );
        assert_eq!(
            (&body["user"], &body["group"]),
            (&json!(65534), &json!(65534)),
            "not root"
        );
        assert_eq!(body["cwd"], json!("/"));
        assert!(body["environment"]["PATH"].is_string());
    }
}

#[tokio::test]
async fn a_command_still_running_at_the_limit_is_cancelled_and_reported_as_too_slow() {
    let (base, seen) = recording_server(vec![
        (
            "GET /1.0/instances/web-01?project=apelora",
            instance_detail("Running", true),
        ),
        (
            "POST /1.0/instances/web-01/exec?project=apelora",
            accepted(),
        ),
        (
            "GET /1.0/operations/5f4c3b2a-1d0e-4f9a-8b7c-6d5e4f3a2b1c/wait?timeout=3",
            exec_result("Running", None, ""),
        ),
        (
            "DELETE /1.0/operations/5f4c3b2a-1d0e-4f9a-8b7c-6d5e4f3a2b1c",
            sync(json!({})),
        ),
    ])
    .await;
    let p = Provider::Incus(IncusClient::plain_for_tests(&base));
    let run = p
        .run_probe("apelora", "web-01", &probe_command(), 65534, 3)
        .await
        .expect("run");
    assert_eq!(
        run,
        ProbeRun {
            exit: None,
            timed_out: true,
            error: None
        }
    );
    assert!(
        seen.lock()
            .expect("log")
            .iter()
            .any(|(k, _)| k == "DELETE /1.0/operations/5f4c3b2a-1d0e-4f9a-8b7c-6d5e4f3a2b1c"),
        "the stray command is stopped"
    );
}

#[tokio::test]
async fn a_command_incus_could_not_start_says_so_instead_of_an_exit_status() {
    let (base, _) = recording_server(vec![
        (
            "GET /1.0/instances/web-01?project=apelora",
            instance_detail("Running", true),
        ),
        (
            "POST /1.0/instances/web-01/exec?project=apelora",
            accepted(),
        ),
        (
            "GET /1.0/operations/5f4c3b2a-1d0e-4f9a-8b7c-6d5e4f3a2b1c/wait?timeout=5",
            exec_result("Failure", None, "Failed to run: no such file"),
        ),
    ])
    .await;
    let p = Provider::Incus(IncusClient::plain_for_tests(&base));
    let run = p
        .run_probe("apelora", "web-01", &probe_command(), 65534, 5)
        .await
        .expect("run");
    assert_eq!((run.exit, run.timed_out), (None, false));
    assert_eq!(run.error.as_deref(), Some("Failed to run: no such file"));
}

#[tokio::test]
async fn nothing_is_run_in_a_stopped_or_foreign_instance_or_with_a_bad_request() {
    for (status, managed) in [("Stopped", true), ("Running", false)] {
        let (base, seen) = recording_server(vec![(
            "GET /1.0/instances/web-01?project=apelora",
            instance_detail(status, managed),
        )])
        .await;
        let p = Provider::Incus(IncusClient::plain_for_tests(&base));
        let err = p
            .run_probe("apelora", "web-01", &probe_command(), 65534, 5)
            .await
            .expect_err("refused");
        assert!(
            matches!(err, AdapterError::Api { status: 409, .. }),
            "{err:?}"
        );
        assert!(
            !seen
                .lock()
                .expect("log")
                .iter()
                .any(|(k, _)| k.starts_with("POST")),
            "no exec call"
        );
    }
    let p = Provider::Mock(MockIncus::default());
    for (project, name, command) in [
        ("apelora", "../x", probe_command()),
        ("", "web-01", probe_command()),
        ("apelora", "web-01", vec![]),
    ] {
        assert!(matches!(
            p.run_probe(project, name, &command, 65534, 5).await,
            Err(AdapterError::InvalidConfig(_))
        ));
    }
}

#[tokio::test]
async fn the_mock_runs_nothing_and_answers_as_told() {
    let mock = MockIncus::default();
    let p = Provider::Mock(mock.clone());
    let (project, name) = {
        let all = mock.instances.lock().expect("lock");
        let i = all
            .iter()
            .find(|i| i.instance.managed && i.instance.status == "Running");
        match i {
            Some(i) => (i.instance.project.clone(), i.instance.name.clone()),
            None => return, // no managed running seed instance to probe
        }
    };
    let ok = p
        .run_probe(&project, &name, &probe_command(), 65534, 5)
        .await
        .expect("run");
    assert_eq!(ok.exit, Some(0), "unlisted instances pass");
    mock.probe_results
        .lock()
        .expect("lock")
        .insert(name.clone(), ProbeBehaviour::Exit(2));
    assert_eq!(
        p.run_probe(&project, &name, &probe_command(), 65534, 5)
            .await
            .expect("run")
            .exit,
        Some(2)
    );
    mock.probe_results
        .lock()
        .expect("lock")
        .insert(name.clone(), ProbeBehaviour::TimesOut);
    assert!(
        p.run_probe(&project, &name, &probe_command(), 65534, 5)
            .await
            .expect("run")
            .timed_out
    );
    mock.probe_results.lock().expect("lock").insert(
        name.clone(),
        ProbeBehaviour::CannotRun("no such file".into()),
    );
    assert_eq!(
        p.run_probe(&project, &name, &probe_command(), 65534, 5)
            .await
            .expect("run")
            .error
            .as_deref(),
        Some("no such file")
    );
    assert_eq!(mock.probes_run.lock().expect("lock").len(), 4);
}

#[tokio::test]
async fn an_instances_limits_are_read_and_changed_in_place_with_only_the_resizable_keys() {
    let (base, seen) = recording_server(vec![
        (
            "GET /1.0/instances/web-01?project=apelora",
            sync(json!({ "name": "web-01", "status": "Running", "architecture": "x86_64",
                "config": { "user.apelora.managed": "true", "limits.cpu": "1", "limits.memory": "512MiB", "limits.cpu.allowance": "50ms/100ms", "user.other": "x" } })),
        ),
        ("PATCH /1.0/instances/web-01?project=apelora", accepted()),
    ])
    .await;
    let p = Provider::Incus(IncusClient::plain_for_tests(&base));
    let now = p
        .instance("apelora", "web-01")
        .await
        .expect("read")
        .expect("exists");
    assert_eq!(
        now.limits,
        std::collections::BTreeMap::from([
            ("limits.cpu".to_owned(), "1".to_owned()),
            ("limits.cpu.allowance".to_owned(), "50ms/100ms".to_owned()),
            ("limits.memory".to_owned(), "512MiB".to_owned()),
        ]),
        "only the limits Apelora writes, never other config"
    );
    let changes = std::collections::BTreeMap::from([
        ("limits.memory".to_owned(), Some("1024MiB".to_owned())),
        ("limits.cpu.allowance".to_owned(), None),
    ]);
    let op = p
        .set_instance_limits("apelora", "web-01", &changes)
        .await
        .expect("patched");
    assert_eq!(op.as_deref(), Some(OP));
    let seen = seen.lock().expect("log");
    let patch = seen
        .iter()
        .find(|(k, _)| k.starts_with("PATCH"))
        .expect("patch call");
    assert_eq!(
        patch.1,
        json!({ "config": { "limits.memory": "1024MiB", "limits.cpu.allowance": "" } }),
        "a removed limit is sent empty; nothing else is sent"
    );
}

#[tokio::test]
async fn a_limits_change_incus_answers_at_once_is_done_without_an_operation() {
    // REAL INCUS TESTED: a running container's configuration PATCH is answered synchronously.
    let (base, _) = recording_server(vec![
        (
            "GET /1.0/instances/web-01?project=apelora",
            sync(json!({ "name": "web-01", "status": "Running", "config": { "user.apelora.managed": "true" } })),
        ),
        ("PATCH /1.0/instances/web-01?project=apelora", sync(json!({}))),
    ])
    .await;
    let p = Provider::Incus(IncusClient::plain_for_tests(&base));
    let changes =
        std::collections::BTreeMap::from([("limits.cpu".to_owned(), Some("2".to_owned()))]);
    assert_eq!(
        p.set_instance_limits("apelora", "web-01", &changes)
            .await
            .expect("patched"),
        None
    );
}

#[tokio::test]
async fn limits_outside_the_resizable_keys_or_not_plain_values_never_reach_incus() {
    let (base, seen) = recording_server(vec![
        ("GET /1.0/instances/web-01?project=apelora", sync(json!({ "name": "web-01", "status": "Running", "config": { "user.apelora.managed": "true" } }))),
        ("GET /1.0/instances/theirs?project=apelora", sync(json!({ "name": "theirs", "status": "Running", "config": {} }))),
        ("PATCH /1.0/instances/theirs?project=apelora", accepted()),
    ])
    .await;
    let p = Provider::Incus(IncusClient::plain_for_tests(&base));
    let one =
        |k: &str, v: &str| std::collections::BTreeMap::from([(k.to_owned(), Some(v.to_owned()))]);
    for bad in [
        one("security.privileged", "true"),
        one("raw.lxc", "x"),
        one("user.apelora.managed", "false"),
        one("limits.memory", "1GiB; reboot"),
        one("limits.memory", &"9".repeat(40)),
        std::collections::BTreeMap::new(),
    ] {
        let err = p
            .set_instance_limits("apelora", "web-01", &bad)
            .await
            .expect_err("refused");
        assert!(matches!(err, AdapterError::InvalidConfig(_)), "{err:?}");
    }
    // An instance Apelora does not own is not changed.
    let err = p
        .set_instance_limits("apelora", "theirs", &one("limits.cpu", "2"))
        .await
        .expect_err("refused");
    assert!(
        matches!(err, AdapterError::Api { status: 409, .. }),
        "{err:?}"
    );
    assert!(
        !seen
            .lock()
            .expect("log")
            .iter()
            .any(|(k, _)| k.starts_with("PATCH")),
        "no change was sent"
    );
}

#[tokio::test]
async fn the_mock_changes_and_removes_limits_and_refuses_foreign_instances() {
    let p = Provider::Mock(MockIncus::default());
    let spec = oci_spec();
    p.create_instance(&spec).await.expect("create");
    let one = |k: &str, v: Option<&str>| {
        std::collections::BTreeMap::from([(k.to_owned(), v.map(str::to_owned))])
    };
    p.set_instance_limits(
        &spec.project,
        &spec.name,
        &one("limits.memory", Some("2GiB")),
    )
    .await
    .expect("set");
    let now = p
        .instance(&spec.project, &spec.name)
        .await
        .expect("read")
        .expect("exists");
    assert_eq!(
        now.limits.get("limits.memory").map(String::as_str),
        Some("2GiB")
    );
    p.set_instance_limits(&spec.project, &spec.name, &one("limits.memory", None))
        .await
        .expect("unset");
    let now = p
        .instance(&spec.project, &spec.name)
        .await
        .expect("read")
        .expect("exists");
    assert!(!now.limits.contains_key("limits.memory"));
    assert!(
        matches!(
            p.set_instance_limits("default", "mock-web-01", &one("limits.cpu", Some("2")))
                .await,
            Err(AdapterError::Api { status: 409, .. })
        ),
        "a seeded instance Apelora does not own"
    );
    assert!(matches!(
        p.set_instance_limits(&spec.project, "nope", &one("limits.cpu", Some("2")))
            .await,
        Err(AdapterError::NotFound(_))
    ));
}

#[tokio::test]
async fn ensure_treats_already_exists_as_ours_when_the_object_carries_our_marker() {
    // Incus words it differently for a network that another request finished creating.
    for (status, refusal) in [
        (400, "The network address set already exists"),
        (500, "The network is already created"),
    ] {
        ensured_by_another_request(status, refusal).await;
    }
}

async fn ensured_by_another_request(status: u16, refusal: &'static str) {
    // GET 404, POST "already exists", GET ours: two workers, or a GET that lagged a POST
    // on another member. The fixture answers in that order.
    let gets = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
    let count = gets.clone();
    let owned = json!({
        "name": "shop-web-01",
        "config": { "user.apelora.managed": "true", "user.apelora.application": "shop" }
    });
    let app = Router::new().fallback(move |method: axum::http::Method, uri: Uri| {
        let (count, owned) = (count.clone(), owned.clone());
        async move {
            let path = uri.path_and_query().map(|p| p.as_str()).unwrap_or_default();
            let (status, body) = match (method.as_str(), path) {
                ("GET", "/1.0/network-address-sets/shop-web-01?project=apelora") => {
                    let n = count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    if n == 0 {
                        error(404, "not found")
                    } else {
                        sync(owned)
                    }
                }
                ("POST", "/1.0/network-address-sets?project=apelora") => error(status, refusal),
                _ => error(404, "not found"),
            };
            (
                StatusCode::from_u16(status).expect("status"),
                axum::Json(body),
            )
                .into_response()
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move { axum::serve(listener, app).await.expect("serve") });
    let c = IncusClient::plain_for_tests(&format!("http://{addr}"));
    c.ensure_address_set("apelora", "shop-web-01", "shop")
        .await
        .expect("created by the other request, still ours");
}

#[tokio::test]
async fn a_rebuild_sends_the_designs_image_and_settings_change_only_design_keys() {
    let (base, seen) = recording_server(vec![
        (
            "GET /1.0/instances/web-01?project=apelora",
            sync(json!({ "name": "web-01", "status": "Stopped", "architecture": "x86_64",
                "config": { "user.apelora.managed": "true", "user.apelora.spec": "image=a,settings=b,storage=c",
                    "environment.MODE": "blue", "environment.OLD": "x", "volatile.uuid": "u" } })),
        ),
        ("POST /1.0/instances/web-01/rebuild?project=apelora", accepted()),
        ("PATCH /1.0/instances/web-01?project=apelora", accepted()),
    ])
    .await;
    let p = Provider::Incus(IncusClient::plain_for_tests(&base));
    let now = p
        .instance("apelora", "web-01")
        .await
        .expect("read")
        .expect("exists");
    assert_eq!(
        now.built_from.as_deref(),
        Some("image=a,settings=b,storage=c")
    );
    assert_eq!(
        now.settings.keys().collect::<Vec<_>>(),
        ["environment.MODE", "environment.OLD"],
        "only the settings a design sets"
    );
    let spec = InstanceSpec {
        project: "apelora".into(),
        name: "web-01".into(),
        config: [("environment.MODE".to_owned(), "green".to_owned())].into(),
        ..oci_spec()
    };
    assert_eq!(p.rebuild_instance(&spec, None).await.as_deref(), Ok(OP));
    let patch = apelora_domain::plan::settings_patch(&now.settings, &spec);
    p.apply_settings("apelora", "web-01", &patch, &[])
        .await
        .expect("patched");
    // Nothing but design settings and what it is built from can be sent.
    let bad =
        std::collections::BTreeMap::from([("security.privileged".to_owned(), "true".to_owned())]);
    assert!(matches!(
        p.apply_settings("apelora", "web-01", &bad, &[]).await,
        Err(AdapterError::InvalidConfig(_))
    ));
    let seen = seen.lock().expect("log");
    let body = |k: &str| {
        seen.iter()
            .find(|(c, _)| c.starts_with(k))
            .map(|(_, b)| b.clone())
            .unwrap_or_else(|| panic!("no {k} call"))
    };
    assert_eq!(
        body("POST /1.0/instances/web-01/rebuild")["source"]["protocol"],
        "oci"
    );
    assert_eq!(
        body("PATCH"),
        json!({ "config": { "environment.MODE": "green", "environment.OLD": "",
            "user.apelora.spec": apelora_domain::plan::spec_fingerprint(&spec) },
            "profiles": ["default"] }),
        "the design's settings, a dropped one removed, the new fingerprint; volatile keys untouched"
    );
    assert_eq!(
        seen.iter().filter(|(c, _)| c.starts_with("PATCH")).count(),
        1
    );
}

// ---- Write fence (enterprise review A6) -----------------------------------------------------

/// A fence that answers from a switch and counts how often it was asked.
#[derive(Default)]
struct Switch {
    refuse: std::sync::atomic::AtomicBool,
    asked: std::sync::atomic::AtomicUsize,
}

impl WriteFence for Switch {
    fn confirm(
        &self,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), String>> + Send + '_>> {
        Box::pin(async move {
            self.asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if self.refuse.load(std::sync::atomic::Ordering::SeqCst) {
                Err("the job's lease is gone".into())
            } else {
                Ok(())
            }
        })
    }
}

/// The real client asks its fence before every request that is not a read, once per request,
/// and sends nothing the fence refuses; reads are never fenced.
#[tokio::test]
async fn a_fenced_client_asks_before_each_write_and_sends_none_it_refuses() {
    let (base, seen) = recording_server(vec![
        (
            "GET /1.0/instances/web-01?project=apelora",
            sync(
                json!({ "name": "web-01", "status": "Running", "config": { "user.apelora.managed": "true" } }),
            ),
        ),
        ("PUT /1.0/instances/web-01/state?project=apelora", accepted()),
        ("DELETE /1.0/instances/web-01?project=apelora", accepted()),
    ])
    .await;
    let fence = Arc::new(Switch::default());
    let p = Provider::Incus(IncusClient::plain_for_tests(&base)).fenced(fence.clone());
    let asked = || fence.asked.load(std::sync::atomic::Ordering::SeqCst);

    assert!(
        p.instance("apelora", "web-01")
            .await
            .expect("read")
            .is_some()
    );
    assert_eq!(asked(), 0, "a read is not fenced");
    p.change_state("apelora", "web-01", InstanceAction::Stop, false)
        .await
        .expect("allowed");
    assert_eq!(asked(), 1, "asked once for the one write");

    fence
        .refuse
        .store(true, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(
        p.change_state("apelora", "web-01", InstanceAction::Start, false)
            .await,
        Err(AdapterError::WriteRefused("the job's lease is gone".into()))
    );
    assert_eq!(
        p.delete_instance("apelora", "web-01").await,
        Err(AdapterError::WriteRefused("the job's lease is gone".into()))
    );
    assert_eq!(
        p.create_instance(&oci_spec()).await,
        Err(AdapterError::WriteRefused("the job's lease is gone".into()))
    );
    assert!(
        p.instance("apelora", "web-01")
            .await
            .expect("read")
            .is_some()
    );
    let sent: Vec<String> = seen
        .lock()
        .expect("log")
        .iter()
        .map(|(k, _)| k.clone())
        .filter(|k| !k.starts_with("GET "))
        .collect();
    assert_eq!(
        sent,
        ["PUT /1.0/instances/web-01/state?project=apelora"],
        "only the write the fence allowed reached the server"
    );

    // The same server through a client without the fence: it is not asked.
    Provider::Incus(IncusClient::plain_for_tests(&base))
        .delete_instance("apelora", "web-01")
        .await
        .expect("sent");
    assert_eq!(asked(), 4);
}

/// The mock asks its fence before every change and keeps its cluster as it was when refused;
/// an unfenced clone shares the same cluster and is not asked.
#[tokio::test]
async fn a_fenced_mock_refuses_changes_and_keeps_its_cluster() {
    let plain = Provider::Mock(MockIncus::default());
    plain
        .create_instance(&InstanceSpec {
            project: "default".into(),
            ..oci_spec()
        })
        .await
        .expect("create");
    let fence = Arc::new(Switch::default());
    let p = plain.fenced(fence.clone());
    fence
        .refuse
        .store(true, std::sync::atomic::Ordering::SeqCst);
    assert!(matches!(
        p.change_state("default", "web-01", InstanceAction::Stop, true)
            .await,
        Err(AdapterError::WriteRefused(_))
    ));
    assert!(matches!(
        p.delete_instance("default", "web-01").await,
        Err(AdapterError::WriteRefused(_))
    ));
    assert!(matches!(
        p.ensure_network("default", "shop-net", "UPLINK", "shop")
            .await,
        Err(AdapterError::WriteRefused(_))
    ));
    assert_eq!(
        p.instance("default", "web-01")
            .await
            .map(|s| s.map(|s| s.status)),
        Ok(Some("Running".into())),
        "reads still answer, and nothing changed"
    );
    assert_eq!(fence.asked.load(std::sync::atomic::Ordering::SeqCst), 3);
    plain
        .change_state("default", "web-01", InstanceAction::Stop, true)
        .await
        .expect("the unfenced clone changes the same cluster");
    assert_eq!(
        p.instance("default", "web-01")
            .await
            .map(|s| s.map(|s| s.status)),
        Ok(Some("Stopped".into()))
    );
    assert_eq!(fence.asked.load(std::sync::atomic::Ordering::SeqCst), 3);
}

/// Fencing a fenced provider again adds the new fence after the first (ADR 0027: the plane's
/// fence on the worker's provider, then the job's lease): a change asks both, in that order,
/// and is not sent when either refuses. The once-fenced provider keeps only its own fence.
#[tokio::test]
async fn a_provider_fenced_twice_asks_both_fences_in_order() {
    let (base, seen) = recording_server(vec![(
        "PUT /1.0/instances/web-01/state?project=apelora",
        accepted(),
    )])
    .await;
    let (plane, lease) = (Arc::new(Switch::default()), Arc::new(Switch::default()));
    let asked = |f: &Arc<Switch>| f.asked.load(std::sync::atomic::Ordering::SeqCst);
    for p in [
        Provider::Incus(IncusClient::plain_for_tests(&base)),
        Provider::Mock(MockIncus::default()),
    ] {
        let once = p.fenced(plane.clone());
        let twice = once.fenced(lease.clone());
        let (plane_before, lease_before) = (asked(&plane), asked(&lease));
        // The mock knows no web-01: its answer after both fences agree does not matter here.
        let _ = twice
            .change_state("apelora", "web-01", InstanceAction::Stop, false)
            .await;
        assert_eq!(asked(&plane), plane_before + 1, "the first fence is asked");
        assert_eq!(asked(&lease), lease_before + 1, "the second fence is asked");

        plane
            .refuse
            .store(true, std::sync::atomic::Ordering::SeqCst);
        assert_eq!(
            twice
                .change_state("apelora", "web-01", InstanceAction::Stop, false)
                .await,
            Err(AdapterError::WriteRefused("the job's lease is gone".into()))
        );
        assert_eq!(
            asked(&lease),
            lease_before + 1,
            "a refusal by the first fence ends the check"
        );
        plane
            .refuse
            .store(false, std::sync::atomic::Ordering::SeqCst);
        lease
            .refuse
            .store(true, std::sync::atomic::Ordering::SeqCst);
        assert!(matches!(
            twice
                .change_state("apelora", "web-01", InstanceAction::Stop, false)
                .await,
            Err(AdapterError::WriteRefused(_))
        ));
        lease
            .refuse
            .store(false, std::sync::atomic::Ordering::SeqCst);
        // The provider fenced once is not asked about the lease.
        let lease_now = asked(&lease);
        let _ = once
            .change_state("apelora", "web-01", InstanceAction::Stop, false)
            .await;
        assert_eq!(asked(&lease), lease_now);
    }
    let sent = seen
        .lock()
        .expect("log")
        .iter()
        .filter(|(k, _)| k.starts_with("PUT "))
        .count();
    assert_eq!(
        sent, 2,
        "only the changes both fences allowed reached the server"
    );
}

/// Every method of `Provider` is either a read or a change, and every change asks the mock's
/// fence first (`self.mock_fence().await?`), so a fenced mock refuses what a fenced client
/// would. A new method fails here until it is put in one of the lists.
#[test]
fn every_provider_method_is_a_read_or_a_fenced_change() {
    const READS: &[&str] = &[
        "certificates",
        "mode",
        "server_info",
        "require_extension",
        "cluster_members",
        "cluster_groups",
        "server_config",
        "config_defaults",
        "instances",
        "projects",
        "networks",
        "storage_pools",
        "instance",
        "instance_view",
        "instance_logs",
        "instance_log",
        "console_log",
        "image_architecture",
        "join_tokens",
        "read_instance_file",
        "owned_network_objects",
        "member_server_info",
        "server_resources",
        "instance_uuid",
        "load_balancer_health",
        "owned_load_balancers",
        "instance_addresses",
        "has_secret_files",
        "volume",
        "volume_snapshots",
        "custom_volumes",
        "network_acls",
        "address_sets",
        "load_balancers",
        "network",
        "project_config",
        "wait_operation",
        "mock_deploy_fingerprint",
        "tenancy_project",
        "tenancy_project_use",
        "tenancy_profile",
        "trust_entry",
        "plane_record",
        // Set up or ask the fence; not changes themselves.
        "fenced",
        "mock_fence",
        // Private helpers: `exec_ok` runs through `run_probe`, `finish` waits on an operation,
        // `owned_volume` reads one.
        "exec_ok",
        "finish",
        "finish_long",
        "owned_volume",
        "volume_archive",
    ];
    const CHANGES: &[&str] = &[
        "open_shell",
        "install_packages",
        "record_packages",
        "read_guest_file",
        "write_guest_file",
        "set_server_config",
        "create_instance",
        "create_instance_on",
        "rebuild_instance",
        "write_secret_files",
        "apply_settings",
        "set_instance_limits",
        "change_state",
        "delete_instance",
        "create_join_token",
        "revoke_join_token",
        "publish_service_dns",
        "install_dns_resolver",
        "ensure_network",
        "ensure_acl",
        "set_acl_rules",
        "ensure_address_set",
        "set_addresses",
        "delete_network_object",
        "set_member_held",
        "member_state",
        "move_instance",
        "remove_member",
        "ensure_load_balancer",
        "reapply_health_check",
        "delete_load_balancer",
        "run_probe",
        "ensure_volume",
        "attach_volume",
        "grow_volume",
        "snapshot_volume",
        "restore_volume",
        "delete_snapshot",
        "copy_volume",
        "delete_volume",
        "refresh_volume",
        "archive_volume",
        "delete_volume_archive",
        "import_volume",
        "create_tenancy_project",
        "update_tenancy_project",
        "delete_tenancy_project",
        "update_tenancy_profile",
        "set_trust_projects",
        "write_plane_record",
    ];
    let mut seen = Vec::new();
    for source in [
        include_str!("lib.rs"),
        include_str!("tenancy.rs"),
        include_str!("plane.rs"),
        include_str!("guest.rs"),
    ] {
        let start = source.find("\nimpl Provider {").expect("impl Provider");
        // The block ends at the first line that closes something at column 0.
        let block = &source[start + 1..];
        let block = &block[..block.find("\n}\n").expect("end of impl Provider")];
        let mut fns: Vec<(usize, &str)> = Vec::new();
        for prefix in [
            "\n    pub async fn ",
            "\n    pub(crate) async fn ",
            "\n    async fn ",
            "\n    pub fn ",
            "\n    pub(crate) fn ",
            "\n    fn ",
        ] {
            for (i, _) in block.match_indices(prefix) {
                let rest = &block[i + prefix.len()..];
                fns.push((i, &rest[..rest.find(['(', '<']).expect("name")]));
            }
        }
        for (i, name) in &fns {
            let next = fns
                .iter()
                .map(|(j, _)| *j)
                .filter(|j| j > i)
                .min()
                .unwrap_or(block.len());
            let fenced = block[*i..next].contains("self.mock_fence().await?;");
            match (READS.contains(name), CHANGES.contains(name)) {
                (true, false) => assert!(!fenced, "{name} is listed as a read but is fenced"),
                (false, true) => assert!(
                    fenced,
                    "{name} changes Incus: it must call self.mock_fence().await? first"
                ),
                _ => panic!("Provider::{name}: add it to READS or CHANGES"),
            }
            seen.push(*name);
        }
    }
    for name in CHANGES.iter().chain(READS) {
        assert!(
            seen.contains(name),
            "{name} is listed but is not a Provider method"
        );
    }
}

/// The archive calls as Incus's API specification describes them: the backup is made with a
/// body that asks for a portable, volume-only gzip archive that expires, downloaded from
/// `…/export` in pieces, deleted, and an archive file becomes a new volume through an
/// `application/octet-stream` body naming it in `X-Incus-name`, then labelled with `PATCH`.
#[tokio::test]
async fn volume_archives_are_made_downloaded_deleted_and_imported_through_the_documented_calls() {
    type Seen = Arc<std::sync::Mutex<Vec<(String, HashMap<String, String>, Vec<u8>)>>>;
    let seen: Seen = Arc::default();
    let log = seen.clone();
    let archive: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
    let served = archive.clone();
    let app = Router::new().fallback(
        move |method: axum::http::Method,
              uri: Uri,
              headers: axum::http::HeaderMap,
              body: axum::body::Bytes| {
            let (log, served) = (log.clone(), served.clone());
            async move {
                let key = format!(
                    "{method} {}",
                    uri.path_and_query().map(|p| p.as_str()).unwrap_or_default()
                );
                let h = headers
                    .iter()
                    .map(|(k, v)| (k.as_str().to_owned(), v.to_str().unwrap_or("").to_owned()))
                    .collect();
                log.lock().expect("log").push((key.clone(), h, body.to_vec()));
                let json = |(status, body): (u16, Value)| {
                    (StatusCode::from_u16(status).expect("status"), axum::Json(body)).into_response()
                };
                match key.as_str() {
                    "GET /1.0/storage-pools/backup/volumes/custom/shop-db-bk/backups/apelora-export-1/export?project=apelora&target=node-2" => {
                        (StatusCode::OK, served).into_response()
                    }
                    "POST /1.0/storage-pools/backup/volumes/custom/shop-db-bk/backups?project=apelora&target=node-2"
                    | "DELETE /1.0/storage-pools/backup/volumes/custom/shop-db-bk/backups/apelora-export-1?project=apelora&target=node-2"
                    | "POST /1.0/storage-pools/backup/volumes/custom?project=apelora&target=node-3"
                    | "PATCH /1.0/storage-pools/backup/volumes/custom/shop-db-im?project=apelora&target=node-3" => json(accepted()),
                    k if k.starts_with("GET /1.0/operations/") => json(operation("Success", "")),
                    _ => json(error(404, "not found")),
                }
            }
        },
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move { axum::serve(listener, app).await.expect("serve") });
    let c = IncusClient::plain_for_tests(&format!("http://{addr}"));
    let p = Provider::Incus(c.clone());

    let op = c
        .create_volume_archive(
            "apelora",
            "backup",
            Some("node-2"),
            "shop-db-bk",
            "apelora-export-1",
            "2026-12-13T10:00:00Z",
        )
        .await
        .expect("archive");
    assert_eq!(op.as_deref(), Some(OP));
    let mut got = p
        .volume_archive(
            "apelora",
            "backup",
            Some("node-2"),
            "shop-db-bk",
            "apelora-export-1",
        )
        .await
        .expect("download");
    assert_eq!(got.length, Some(archive.len() as u64));
    let mut read = Vec::new();
    while let Some(piece) = got.chunk().await.expect("piece") {
        read.extend_from_slice(&piece);
    }
    assert_eq!(read, archive, "every byte, in order");
    assert!(
        p.delete_volume_archive(
            "apelora",
            "backup",
            Some("node-2"),
            "shop-db-bk",
            "apelora-export-1"
        )
        .await
        .expect("deleted")
    );
    let dir = std::env::temp_dir().join(format!("apelora-import-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("dir");
    let file = dir.join("archive.tar.gz");
    std::fs::write(&file, b"an archive").expect("write");
    let f = tokio::fs::File::open(&file).await.expect("open");
    p.import_volume(
        "apelora",
        "backup",
        Some("node-3"),
        "shop-db-im",
        "shop",
        "shop-db-data",
        f,
        10,
    )
    .await
    .expect("imported");
    std::fs::remove_dir_all(&dir).expect("cleanup");

    let seen = seen.lock().expect("log");
    let call = |k: &str| {
        seen.iter()
            .find(|(c, _, _)| c == k)
            .unwrap_or_else(|| {
                panic!(
                    "no call {k}: {:?}",
                    seen.iter().map(|s| &s.0).collect::<Vec<_>>()
                )
            })
            .clone()
    };
    let (_, _, body) = call(
        "POST /1.0/storage-pools/backup/volumes/custom/shop-db-bk/backups?project=apelora&target=node-2",
    );
    let body: Value = serde_json::from_slice(&body).expect("json");
    assert_eq!(
        body,
        json!({ "name": "apelora-export-1", "expires_at": "2026-12-13T10:00:00Z", "volume_only": true,
                "optimized_storage": false, "compression_algorithm": "gzip" })
    );
    let (_, headers, body) =
        call("POST /1.0/storage-pools/backup/volumes/custom?project=apelora&target=node-3");
    assert_eq!(body, b"an archive");
    assert_eq!(headers["content-type"], "application/octet-stream");
    assert_eq!(headers["x-incus-name"], "shop-db-im");
    let (_, _, body) = call(
        "PATCH /1.0/storage-pools/backup/volumes/custom/shop-db-im?project=apelora&target=node-3",
    );
    let body: Value = serde_json::from_slice(&body).expect("json");
    assert_eq!(
        body,
        json!({ "config": { "user.apelora.managed": "true", "user.apelora.application": "shop",
                            "user.apelora.backup-of": "shop-db-data" } })
    );
}

/// A volume of a program that does not run as root belongs to its user from the start (ADR 0034);
/// without an owner nothing is asked of Incus, whose default is root.
#[tokio::test]
async fn a_new_volume_belongs_to_the_owner_it_was_given() {
    let bodies = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Value>::new()));
    let log = bodies.clone();
    let app = axum::Router::new().fallback(move |body: axum::body::Bytes| {
        let log = log.clone();
        async move {
            log.lock()
                .expect("log")
                .push(serde_json::from_slice(&body).expect("json"));
            axum::Json(
                json!({ "type": "sync", "status": "Success", "status_code": 200, "metadata": {} }),
            )
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move { axum::serve(listener, app).await.expect("serve") });
    let c = IncusClient::plain_for_tests(&format!("http://{addr}"));
    let owner: apelora_domain::Owner =
        serde_json::from_value(json!({ "application": "shop", "module": "web", "replica": 1 }))
            .expect("owner");
    for (mount, config) in [
        (
            json!({ "name": "data", "sizeMib": 64, "path": "/data", "pool": "local", "owner": { "uid": 1000, "gid": 50 } }),
            (json!("1000"), json!("50")),
        ),
        (
            json!({ "name": "data", "sizeMib": 64, "path": "/data", "pool": "local" }),
            (Value::Null, Value::Null),
        ),
    ] {
        let mount = serde_json::from_value(mount).expect("volume");
        c.create_volume("apelora", Some("node-1"), "shop-web-data", &mount, &owner)
            .await
            .expect("created");
        let body = bodies.lock().expect("log").pop().expect("a request");
        let got = &body["config"];
        assert_eq!(
            (got["initial.uid"].clone(), got["initial.gid"].clone()),
            config
        );
        assert_eq!(got["size"], "64MiB");
    }
}

/// The mock models what an export needs: an archive holds the volume's data, it refuses as
/// Incus does without `restricted.backups=allow`, a download can break part-way, and an import
/// makes a labelled volume with the same data.
#[tokio::test]
async fn the_mock_archives_and_imports_volume_data() {
    let m = MockIncus::default();
    let p = Provider::Mock(m.clone());
    let key = "apelora/backup/mock-member-02/shop-db-bk";
    m.storage().volumes.insert(
        key.into(),
        VolumeState {
            managed: true,
            application: Some("shop".into()),
            content: "filesystem".into(),
            size_mib: Some(512),
            location: "mock-member-02".into(),
            used_by: Vec::new(),
        },
    );
    let data: Vec<u8> = (0..100_000u32).map(|i| (i % 7) as u8).collect();
    m.storage().contents.insert(key.into(), data.clone());

    m.storage().backups_blocked = true;
    let refused = p
        .archive_volume(
            "apelora",
            "backup",
            Some("mock-member-02"),
            "shop-db-bk",
            "shop",
            "x1",
        )
        .await
        .expect_err("refused");
    assert!(
        refused
            .to_string()
            .contains("doesn't allow for backup creation"),
        "{refused}"
    );
    m.storage().backups_blocked = false;

    p.archive_volume(
        "apelora",
        "backup",
        Some("mock-member-02"),
        "shop-db-bk",
        "shop",
        "x1",
    )
    .await
    .expect("archived");
    let mut a = p
        .volume_archive(
            "apelora",
            "backup",
            Some("mock-member-02"),
            "shop-db-bk",
            "x1",
        )
        .await
        .expect("read");
    let mut bytes = Vec::new();
    while let Some(piece) = a.chunk().await.expect("piece") {
        bytes.extend_from_slice(&piece);
    }
    assert_eq!(a.length, Some(bytes.len() as u64));

    m.storage().cut_archive.insert("shop-db-bk".into());
    let mut cut = p
        .volume_archive(
            "apelora",
            "backup",
            Some("mock-member-02"),
            "shop-db-bk",
            "x1",
        )
        .await
        .expect("read");
    let mut ended = None;
    loop {
        match cut.chunk().await {
            Ok(Some(_)) => {}
            Ok(None) => break,
            Err(e) => {
                ended = Some(e);
                break;
            }
        }
    }
    assert!(
        ended.is_some(),
        "a broken download ends with an error, never quietly"
    );

    assert!(
        p.delete_volume_archive(
            "apelora",
            "backup",
            Some("mock-member-02"),
            "shop-db-bk",
            "x1"
        )
        .await
        .expect("deleted")
    );
    assert!(m.storage().archives.is_empty());

    let dir = std::env::temp_dir().join(format!("apelora-mock-import-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("dir");
    let file = dir.join("a.tar.gz");
    std::fs::write(&file, &bytes).expect("write");
    let f = tokio::fs::File::open(&file).await.expect("open");
    p.import_volume(
        "apelora",
        "backup",
        Some("mock-member-03"),
        "shop-db-im",
        "shop",
        "shop-db-data",
        f,
        bytes.len() as u64,
    )
    .await
    .expect("imported");
    let f = tokio::fs::File::open(&file).await.expect("open");
    let again = p
        .import_volume(
            "apelora",
            "backup",
            Some("mock-member-03"),
            "shop-db-im",
            "shop",
            "shop-db-data",
            f,
            bytes.len() as u64,
        )
        .await
        .expect_err("a taken name is refused");
    assert!(again.to_string().contains("already exists"), "{again}");
    std::fs::remove_dir_all(&dir).expect("cleanup");
    let st = m.storage();
    let new = "apelora/backup/mock-member-03/shop-db-im";
    assert_eq!(st.contents[new], data, "the same data");
    assert_eq!(st.volumes[new].size_mib, Some(512));
    assert_eq!(st.backup_of[new], "shop-db-data");
    assert_eq!(st.volumes[new].application.as_deref(), Some("shop"));
}

/// Secret files through the instance file API (ADR 0033): what was there is removed first, since
/// Incus keeps the owner and mode of a file it writes over; then the directories, then each file,
/// readable by its owner only. A refusal never repeats a value.
#[tokio::test]
async fn secret_files_replace_what_was_there_and_belong_to_their_reader_only() {
    type Seen = Arc<std::sync::Mutex<Vec<(String, String, Vec<u8>)>>>;
    let seen: Seen = Arc::default();
    let log = seen.clone();
    let app = Router::new().fallback(
        move |method: axum::http::Method,
              uri: Uri,
              headers: axum::http::HeaderMap,
              body: axum::body::Bytes| {
            let log = log.clone();
            async move {
                let query = uri.query().unwrap_or_default().to_owned();
                let h = |k: &str| {
                    headers
                        .get(format!("x-incus-{k}"))
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("-")
                        .to_owned()
                };
                let (path, kind) = (uri.path().to_owned(), h("type"));
                log.lock().expect("log").push((
                    format!("{method} {path}?{query}"),
                    format!("{kind} {}:{} {}", h("uid"), h("gid"), h("mode")),
                    body.to_vec(),
                ));
                let (status, body) = if path.contains("/full/") && kind == "file" {
                    error(500, "no space left on device")
                } else if path.contains("/nested/") && method == "DELETE" && query.contains("sub&")
                {
                    // Not empty until what is in it is gone.
                    let gone = log
                        .lock()
                        .expect("log")
                        .iter()
                        .any(|(url, ..)| url.contains("DELETE") && url.contains("sub%2Finner"));
                    if gone {
                        sync(json!({}))
                    } else {
                        error(500, "directory not empty")
                    }
                } else if path.contains("/nested/") && method == "GET" {
                    let inside = query.contains("sub&");
                    sync(json!([if inside { "inner" } else { "sub" }]))
                } else if path.contains("/new/") && method == "GET" {
                    error(404, "file does not exist")
                } else if method == "GET" {
                    sync(json!(["old", "password"]))
                } else {
                    sync(json!({}))
                };
                (
                    StatusCode::from_u16(status).expect("status"),
                    axum::Json(body),
                )
                    .into_response()
            }
        },
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move { axum::serve(listener, app).await.expect("serve") });
    let c = IncusClient::plain_for_tests(&format!("http://{addr}"));
    let file = crate::SecretFileContent {
        file: "password".into(),
        uid: 999,
        gid: 998,
        content: b"correct horse".to_vec(),
    };
    let files = std::slice::from_ref(&file);
    let calls = |name: &str| -> Vec<(String, String, Vec<u8>)> {
        let prefix = format!("/1.0/instances/{name}/files?path=%2Fetc%2Fapelora");
        std::mem::take(&mut *seen.lock().expect("log"))
            .into_iter()
            .map(|(url, headers, body)| {
                let url = url.replace(&prefix, "…").replace("&project=apelora", "");
                (url, headers, body)
            })
            .collect()
    };
    let call = |url: &str, headers: &str, body: &[u8]| (url.into(), headers.into(), body.into());
    let written = [
        call("POST …", "directory 0:0 0755", b""),
        call("POST …%2Fsecrets", "directory 0:0 0755", b""),
        call(
            "POST …%2Fsecrets%2Fpassword",
            "file 999:998 0400",
            b"correct horse",
        ),
    ];
    let removed = [
        call("GET …%2Fsecrets", "- -:- -", b""),
        call("DELETE …%2Fsecrets%2Fold", "- -:- -", b""),
        call("DELETE …%2Fsecrets%2Fpassword", "- -:- -", b""),
    ];

    c.write_secret_files("apelora", "shop-db-01", files)
        .await
        .expect("replace");
    assert_eq!(calls("shop-db-01"), [&removed[..], &written[..]].concat());
    c.write_secret_files("apelora", "new", files)
        .await
        .expect("first time");
    assert_eq!(calls("new"), [&removed[..1], &written[..]].concat());
    c.write_secret_files("apelora", "shop-db-01", &[])
        .await
        .expect("dropped");
    assert_eq!(calls("shop-db-01"), removed);

    // A directory that somebody made there does not keep the files out.
    c.write_secret_files("apelora", "nested", &[])
        .await
        .expect("emptied");
    let urls: Vec<_> = calls("nested").into_iter().map(|c| c.0).collect();
    assert_eq!(
        urls,
        [
            "GET …%2Fsecrets",
            "DELETE …%2Fsecrets%2Fsub",
            "GET …%2Fsecrets%2Fsub",
            "DELETE …%2Fsecrets%2Fsub%2Finner",
            "DELETE …%2Fsecrets%2Fsub",
        ]
    );

    let refused = c.write_secret_files("apelora", "full", files).await;
    let said = refused.expect_err("Incus refused").to_string();
    assert!(said.contains("no space left"), "{said}");
    assert!(!said.contains("correct horse"), "{said}");
    assert!(
        !format!("{file:?}").contains("correct horse") && !format!("{file:?}").contains("99, 111"),
        "{file:?}"
    );
}
