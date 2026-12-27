// SPDX-License-Identifier: AGPL-3.0-only
//! The image lookup against a stand-in registry on loopback: the token of a public registry, an
//! index for several processors, what is refused and what is never passed on.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::extract::Request;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde_json::json;

use super::*;

/// What the stand-in answers, by path, and the requests it saw (path, had a token).
struct Stub {
    address: String,
    seen: Arc<Mutex<Vec<(String, bool)>>>,
}

fn digest(v: &serde_json::Value) -> (String, Vec<u8>) {
    let b = serde_json::to_vec(v).expect("json");
    (digest_of(&b), b)
}

/// A registry with `files` (path below `/v2/` → body) that wants a token first.
async fn registry(files: HashMap<String, (u16, Vec<u8>)>) -> Stub {
    let seen: Arc<Mutex<Vec<(String, bool)>>> = Arc::default();
    let l = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let address = format!("http://{}", l.local_addr().expect("address"));
    let (log, me) = (seen.clone(), address.clone());
    let app = Router::new().fallback(move |req: Request| {
        let (log, me, files) = (log.clone(), me.clone(), files.clone());
        async move {
            let path = req.uri().path().to_owned();
            let token = req.headers().get(header::AUTHORIZATION).is_some_and(|v| v == "Bearer public");
            log.lock().expect("log").push((req.uri().to_string(), token));
            if path == "/token" {
                return axum::Json(json!({ "token": "public" })).into_response();
            }
            if !token {
                let mut r = Response::new(axum::body::Body::empty());
                *r.status_mut() = StatusCode::UNAUTHORIZED;
                r.headers_mut().insert(
                    header::WWW_AUTHENTICATE,
                    format!("Bearer realm=\"{me}/token\",service=\"stub\",scope=\"repository:user/image:pull\"").parse().expect("header"),
                );
                return r;
            }
            match path.strip_prefix("/v2/").and_then(|p| files.get(p)) {
                Some((status, body)) => (StatusCode::from_u16(*status).expect("status"), body.clone()).into_response(),
                None => (StatusCode::NOT_FOUND, "secret internals of the registry").into_response(),
            }
        }
    });
    tokio::spawn(async move { axum::serve(l, app).await });
    Stub { address, seen }
}

/// `acme/shop:1.4`, built for two processors, with an attestation entry as build tools add.
pub(crate) fn shop() -> (HashMap<String, (u16, Vec<u8>)>, String) {
    let (config, config_body) = digest(&json!({
        "os": "linux", "architecture": "amd64",
        "config": {
            "User": "1000:1000",
            "ExposedPorts": { "8080/tcp": {}, "53/udp": {}, "7000-7010/tcp": {} },
            "Env": ["PATH=/usr/bin", "SHOP_KEY=not-for-the-answer"],
            "Entrypoint": ["/shop"], "Cmd": ["serve"],
            "Volumes": { "/data": {} },
        }
    }));
    let (one, one_body) =
        digest(&json!({ "schemaVersion": 2, "config": { "digest": config }, "layers": [] }));
    let (index, index_body) = digest(&json!({ "schemaVersion": 2, "manifests": [
        { "digest": one, "platform": { "os": "linux", "architecture": "amd64" } },
        { "digest": one, "platform": { "os": "linux", "architecture": "arm64" } },
        { "digest": one, "platform": { "os": "unknown", "architecture": "unknown" } },
        { "digest": one, "platform": { "os": "linux", "architecture": "s390x" } },
    ] }));
    let files = HashMap::from([
        (
            "acme/shop/manifests/1.4".to_owned(),
            (200, index_body.clone()),
        ),
        (format!("acme/shop/manifests/{index}"), (200, index_body)),
        (format!("acme/shop/manifests/{one}"), (200, one_body)),
        (format!("acme/shop/blobs/{config}"), (200, config_body)),
    ]);
    (files, index)
}

async fn ask(stub: &Stub, alias: &str) -> Result<ImageLookup, ApiError> {
    Registries::of(vec![stub.address.clone()], true)
        .lookup(
            "user:me",
            &ImageQuery {
                server: stub.address.clone(),
                alias: alias.into(),
            },
            &ImageMirrors::default(),
            &[],
        )
        .await
}

#[tokio::test]
async fn a_tag_becomes_the_digest_it_names_now_with_what_the_image_says() {
    let (files, index) = shop();
    let stub = registry(files).await;
    let found = ask(&stub, "acme/shop:1.4").await.expect("found");
    assert_eq!(found.alias, format!("acme/shop@{index}"));
    assert_eq!(found.tag.as_deref(), Some("1.4"));
    assert_eq!(found.architectures, ["aarch64", "x86_64"]);
    assert_eq!(found.user.as_deref(), Some("1000:1000"));
    assert_eq!(found.command, ["/shop", "serve"]);
    assert_eq!(found.volumes, ["/data"]);
    assert_eq!(found.environment, ["PATH", "SHOP_KEY"], "names only");
    let ports: Vec<_> = found
        .ports
        .iter()
        .map(|p| (p.number, p.transport.as_str()))
        .collect();
    assert_eq!(ports, [(53, "udp"), (8080, "tcp")]);
    // The token is asked for this repository only, not for the scope the registry suggests.
    let seen = stub.seen.lock().expect("log").clone();
    let token = seen
        .iter()
        .find(|(p, _)| p.starts_with("/token"))
        .expect("a token request");
    assert!(
        token.0.contains("scope=repository%3Aacme%2Fshop%3Apull"),
        "{token:?}"
    );
    assert_eq!(
        seen.iter().filter(|(p, _)| p.starts_with("/token")).count(),
        1
    );
    // The digest finds the same image, without a tag.
    let pinned = ask(&stub, &found.alias).await.expect("found");
    assert_eq!((pinned.alias, pinned.tag), (found.alias, None));
}

#[tokio::test]
async fn an_answer_that_is_not_what_its_digest_names_is_refused() {
    let (mut files, index) = shop();
    for (path, (_, body)) in &mut files {
        if path.contains("/blobs/") {
            body.push(b' ');
        }
    }
    let stub = registry(files).await;
    let e = ask(&stub, "acme/shop:1.4").await.expect_err("refused");
    assert_eq!(e.code, "image_unusable");
    // The same for the image itself, when a digest was asked for.
    let (files, _) = shop();
    let other = files
        .get("acme/shop/manifests/1.4")
        .expect("the index")
        .1
        .clone();
    let wrong = format!("sha256:{}", "0".repeat(64));
    let stub = registry(HashMap::from([(
        format!("acme/shop/manifests/{wrong}"),
        (200, other),
    )]))
    .await;
    let e = ask(&stub, &format!("acme/shop@{wrong}"))
        .await
        .expect_err("refused");
    assert_eq!(e.code, "image_unusable");
    assert_ne!(wrong, index);
}

#[tokio::test]
async fn what_a_registry_answers_wrongly_never_reaches_the_caller() {
    let big = vec![b' '; MAX_BODY + 1];
    let (windows, windows_body) = digest(&json!({ "os": "windows", "architecture": "amd64" }));
    let only_windows =
        serde_json::to_vec(&json!({ "config": { "digest": windows } })).expect("json");
    let odd = serde_json::to_vec(&json!({ "config": { "digest": "../../../etc" } })).expect("json");
    let stub = registry(HashMap::from([
        ("a/big/manifests/1".to_owned(), (200, big)),
        (
            "a/busy/manifests/1".to_owned(),
            (429, b"internals".to_vec()),
        ),
        (
            "a/text/manifests/1".to_owned(),
            (200, b"internals".to_vec()),
        ),
        ("a/windows/manifests/1".to_owned(), (200, only_windows)),
        (format!("a/windows/blobs/{windows}"), (200, windows_body)),
        ("a/odd/manifests/1".to_owned(), (200, odd)),
        (
            "a/closed/manifests/1".to_owned(),
            (403, b"internals".to_vec()),
        ),
    ]))
    .await;
    for (name, code) in [
        ("a/big:1", "image_unusable"),
        ("a/busy:1", "registry_unreachable"),
        ("a/text:1", "registry_unreachable"),
        ("a/windows:1", "image_unusable"),
        ("a/odd:1", "image_unusable"),
        ("a/closed:1", "image_not_found"),
        ("a/missing:1", "image_not_found"),
    ] {
        let e = ask(&stub, name).await.expect_err(name);
        assert_eq!(e.code, code, "{name}");
        assert!(!e.message.contains("internals"), "{name}: {}", e.message);
    }
    let seen = stub.seen.lock().expect("log").clone();
    assert!(!seen.iter().any(|(p, _)| p.contains("etc")), "{seen:?}");
}

#[tokio::test]
async fn only_listed_registries_and_mirrors_are_asked() {
    let (files, index) = shop();
    // The mirror has its images below a path.
    let files = files
        .into_iter()
        .map(|(p, f)| (format!("hub/{p}"), f))
        .collect();
    let stub = registry(files).await;
    let r = Registries::of(vec!["https://registry.example".into()], true);
    let q = |server: &str| ImageQuery {
        server: server.into(),
        alias: "acme/shop:1.4".into(),
    };
    let e = r
        .lookup("user:me", &q(&stub.address), &ImageMirrors::default(), &[])
        .await
        .expect_err("not listed");
    assert_eq!(e.code, "registry_not_listed");
    assert!(
        e.message
            .contains("in this registry, only in registry.example."),
        "{}",
        e.message
    );
    assert!(
        stub.seen.lock().expect("log").is_empty(),
        "nothing was sent"
    );

    let mirrors =
        ImageMirrors::parse("https://docker.io=https://mirror.example/hub", true).expect("mirrors");
    assert_eq!(
        r.address("https://docker.io/", &mirrors).expect("mirrored"),
        "https://mirror.example/hub"
    );
    // Listed, but only mirrors may be used here.
    assert_eq!(
        r.address("https://registry.example", &mirrors)
            .expect_err("refused")
            .code,
        "registry_not_listed"
    );

    let name = Name::parse("acme/shop:1.4").expect("name");
    let client = r.client.clone().expect("client");
    // As `lookup` does for the mirror it is about to ask.
    r.trusted.add(&stub.address);
    let mut asked = Asked::new(
        &r,
        &client,
        &format!("{}/hub", stub.address),
        &name.repository,
        None,
    )
    .expect("address");
    assert_eq!(
        asked.image(&name).await.expect("found").alias,
        format!("acme/shop@{index}"),
        "without the mirror's path"
    );
}

/// A listed registry on this computer that sends every request on to `to`, or names it as its
/// token service.
async fn sends_on(to: &str, realm: bool) -> String {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let address = format!("http://{}", l.local_addr().expect("address"));
    let (name, value, status) = if realm {
        (
            header::WWW_AUTHENTICATE,
            format!("Bearer realm=\"{to}\""),
            StatusCode::UNAUTHORIZED,
        )
    } else {
        (
            header::LOCATION,
            to.to_owned(),
            StatusCode::TEMPORARY_REDIRECT,
        )
    };
    let app = Router::new().fallback(move || {
        let (name, value) = (name.clone(), value.clone());
        async move { (status, [(name, value)]) }
    });
    tokio::spawn(async move { axum::serve(l, app).await });
    address
}

#[tokio::test]
async fn a_registry_cannot_send_a_lookup_to_this_computer_or_a_link_local_address() {
    let other = tokio::net::TcpListener::bind("[::1]:0")
        .await
        .expect("bind");
    let port = other.local_addr().expect("address").port();
    for to in [
        format!("http://[::1]:{port}/"),
        // A name is judged by the address it stands for.
        format!("http://localhost:{port}/"),
        "http://169.254.169.254/latest".to_owned(),
        "http://[64:ff9b::a9fe:a9fe]/".to_owned(),
        "http://0.0.0.0/".to_owned(),
    ] {
        for realm in [false, true] {
            let stub = Stub {
                address: sends_on(&to, realm).await,
                seen: Arc::default(),
            };
            let e = ask(&stub, "acme/shop:1").await.expect_err("refused");
            assert_eq!(
                e.code, "image_unusable",
                "{to} realm={realm}: {}",
                e.message
            );
        }
    }
    let heard = tokio::time::timeout(Duration::from_millis(50), other.accept()).await;
    assert!(heard.is_err(), "nothing was connected to");
}

#[tokio::test]
async fn one_caller_has_two_lookups_at_a_time_and_gets_the_places_back() {
    let r = Registries::default();
    let first = r.place("user:me").expect("one");
    let _second = r.place("user:me").expect("two");
    let e = r.place("user:me").err().expect("refused");
    assert_eq!(
        (e.status, e.code),
        (StatusCode::TOO_MANY_REQUESTS, "rate_limited")
    );
    assert!(r.place("user:other").is_ok());
    drop(first);
    assert!(r.place("user:me").is_ok());
    assert_eq!(r.busy.lock().expect("busy").len(), 1, "nobody else is kept");
}

#[test]
fn an_unreadable_answer_is_not_repeated_in_the_log() {
    let long = format!("{{\"config\":\"{}\"}}", "secret".repeat(1000));
    let e = read::<Manifest>(long.as_bytes()).err().expect("refused");
    let detail = format!("{e:?}");
    assert!(!detail.contains("secret") && detail.len() < 600, "{detail}");
}

#[test]
fn names_that_could_change_the_request_are_refused() {
    for good in [
        "nginx",
        "library/nginx:1.29",
        "a/b/c_d/e-f:V1.2_3-rc.1",
        "acme/shop",
    ] {
        assert!(Name::parse(good).is_ok(), "{good}");
    }
    assert_eq!(Name::parse("acme/shop").expect("name").reference, "latest");
    for bad in [
        "",
        "/x",
        "x/",
        "a//b",
        "../x",
        "a/../b",
        "a/./b",
        "Acme/shop",
        "a b",
        "a?x=1",
        "a#b",
        "a%2f",
        "x:",
        "x:-1",
        "x:.",
        "x:a/b",
        "x@sha256:12",
        "x@md5:00",
        "x@sha512:00",
    ] {
        assert!(Name::parse(bad).is_err(), "{bad}");
    }
    assert!(Name::parse(&"a".repeat(129)).is_err());
}

#[test]
fn the_list_of_registries_is_checked_at_start() {
    assert_eq!(Registries::default().listed.len(), 3);
    let from = |v: &str| Registries::from_env(|_| Some(v.to_owned()));
    assert_eq!(
        from("https://Registry.example/, https://docker.io")
            .expect("list")
            .listed,
        ["https://registry.example", "https://docker.io"]
    );
    assert!(from("none").expect("none").listed.is_empty());
    assert_eq!(from("").expect("unset").listed.len(), 3);
    for bad in [
        "http://registry.example",
        "registry.example",
        "https://",
        "https://r.example?x=1",
    ] {
        assert!(from(bad).is_err(), "{bad}");
    }
    let Err(e) = from("https://me:hunter2@registry.example") else {
        panic!("credentials are refused")
    };
    assert!(!e.contains("hunter2"), "{e}");
}

/// The real registries answer as this reads them. Needs the internet:
/// `cargo test -p apelora-control-plane real_registries -- --ignored`.
#[tokio::test]
#[ignore = "asks public registries on the internet"]
async fn real_registries_answer() {
    let r = Registries::default();
    for (server, alias) in [
        ("https://docker.io", "library/nginx:1.30"),
        ("https://ghcr.io", "stefanprodan/podinfo:6.9.2"),
        ("https://quay.io", "prometheus/blackbox-exporter:v0.27.0"),
    ] {
        let q = ImageQuery {
            server: server.into(),
            alias: alias.into(),
        };
        let found = r.lookup("user:me", &q, &ImageMirrors::default(), &[]).await;
        println!("{found:?}");
        let found = found.expect(alias);
        assert!(
            found.architectures.contains(&"x86_64".to_owned()),
            "{alias}"
        );
        let newest = r
            .newest(server, alias, &ImageMirrors::default(), None)
            .await;
        let (_, pinned) = found.alias.split_once('@').expect("pinned");
        assert_eq!(newest.expect(alias), pinned, "{alias}");
    }
}

/// A registry without a sign-in that answers every request alike and notes its method.
async fn stating(digest: &'static str) -> (String, Arc<Mutex<Vec<String>>>) {
    let seen: Arc<Mutex<Vec<String>>> = Arc::default();
    let l = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let address = format!("http://{}", l.local_addr().expect("address"));
    let log = seen.clone();
    let app = Router::new().fallback(move |req: Request| {
        log.lock()
            .expect("log")
            .push(format!("{} {}", req.method(), req.uri()));
        async move { ([("docker-content-digest", digest)], "a manifest") }
    });
    tokio::spawn(async move { axum::serve(l, app).await });
    (address, seen)
}

#[tokio::test]
async fn the_newest_build_is_asked_for_without_a_download() {
    const STATED: &str = "sha256:cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc";
    let newest = |address: String| async move {
        Registries::of(vec![address.clone()], true)
            .newest(&address, "acme/shop:1.4", &ImageMirrors::default(), None)
            .await
    };
    let (address, seen) = stating(STATED).await;
    assert_eq!(newest(address).await.expect("an answer"), STATED);
    assert_eq!(
        *seen.lock().expect("log"),
        ["HEAD /v2/acme/shop/manifests/1.4"]
    );
    // A registry that states none, or something else, is read instead.
    let (address, seen) = stating("sha256:../../x").await;
    assert_eq!(
        newest(address).await.expect("an answer"),
        digest_of(b"a manifest")
    );
    assert_eq!(seen.lock().expect("log").len(), 2);

    let (files, index) = shop();
    let stub = registry(files).await;
    assert_eq!(newest(stub.address.clone()).await.expect("found"), index);
    // Only listed registries are asked, by this check too.
    let refused = Registries::of(Vec::new(), true)
        .newest(
            &stub.address,
            "acme/shop:1.4",
            &ImageMirrors::default(),
            None,
        )
        .await
        .expect_err("not listed");
    assert_eq!(refused.code, "registry_not_listed");
}
