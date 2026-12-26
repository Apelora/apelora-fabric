// SPDX-License-Identifier: AGPL-3.0-only
// Accounts at registries through the real router, against PostgreSQL and a stand-in registry that
// wants a sign-in (ADR 0035): who may set, list and remove one, whose lookups use it, and that no
// answer or audit entry holds the password.

use std::sync::{Arc, Mutex};

use apelora_domain::images::ImageMirrors;
use axum::Router;
use axum::extract::Request;
use axum::http::header;
use axum::response::IntoResponse;
use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use serde_json::{Value, json};

use super::super::identity_tests::{Lab, World, code, lab_with, world};
use super::super::registry::Registries;
use super::super::registry::registry_tests::shop;
use super::super::secrets_tests::keys;
use super::super::tests::confirmed;
use super::super::*;
use super::*;

/// Requests: the address and the authorization header of each.
type Seen = Arc<Mutex<Vec<(String, Option<String>)>>>;

pub(crate) const PASSWORD: &str = "p@ss/w:rd %41 é";

struct Stand {
    address: String,
    seen: Seen,
}

/// A registry holding `acme/shop:1.4` for `puller` alone. With `tokens` it sends callers to its
/// token service; without, it wants the name and the password on every request.
async fn stand(tokens: bool) -> Stand {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let address = format!("http://{}", l.local_addr().expect("address"));
    let seen: Seen = Arc::default();
    let (files, _) = shop();
    let (log, me) = (seen.clone(), address.clone());
    let account = format!(
        "Basic {}",
        BASE64_STANDARD.encode(format!("puller:{PASSWORD}"))
    );
    let app = Router::new().fallback(move |req: Request| {
        let (log, me, files, account) = (log.clone(), me.clone(), files.clone(), account.clone());
        async move {
            let path = req.uri().path().to_owned();
            let auth = req
                .headers()
                .get(header::AUTHORIZATION)
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned);
            log.lock()
                .expect("log")
                .push((req.uri().to_string(), auth.clone()));
            let signed_in = auth.as_deref() == Some(&account);
            if tokens && path == "/token" {
                return if signed_in {
                    Json(json!({ "token": "for-the-puller" })).into_response()
                } else {
                    StatusCode::UNAUTHORIZED.into_response()
                };
            }
            let (allowed, challenge) = if tokens {
                (
                    auth.as_deref() == Some("Bearer for-the-puller"),
                    format!("Bearer realm=\"{me}/token\",service=\"stand\""),
                )
            } else {
                (signed_in, "Basic realm=\"stand\"".to_owned())
            };
            if !allowed {
                return (
                    StatusCode::UNAUTHORIZED,
                    [(header::WWW_AUTHENTICATE, challenge)],
                )
                    .into_response();
            }
            match path.strip_prefix("/v2/") {
                Some("") => StatusCode::OK.into_response(),
                Some(p) if files.contains_key(p) => files[p].1.clone().into_response(),
                _ => StatusCode::NOT_FOUND.into_response(),
            }
        }
    });
    tokio::spawn(async move { axum::serve(l, app).await });
    Stand { address, seen }
}

/// Lists a stand-in registry that wants a sign-in. It speaks no TLS, which the table refuses.
async fn listed(state: &mut AppState, pool: &Pool, tokens: bool) -> Stand {
    let stand = stand(tokens).await;
    *state = state
        .clone()
        .with_secret_keys(Some(keys()))
        .with_registries(Registries::plain(vec![stand.address.clone()]));
    sqlx::query(
        "ALTER TABLE registry_accounts DROP CONSTRAINT IF EXISTS registry_accounts_server_check",
    )
    .execute(pool)
    .await
    .expect("plain http in this test");
    stand
}

/// The same for another test file: the registry's address.
pub(crate) async fn private(state: &mut AppState, pool: &Pool) -> String {
    listed(state, pool, true).await.address
}

fn path(org: Uuid) -> String {
    format!("/api/v1/identity/organizations/{org}/registry-accounts")
}

fn account(server: &str, password: &str) -> Option<Value> {
    Some(json!({ "server": server, "username": "puller", "password": password }))
}

fn lookup(server: &str) -> String {
    format!("/api/v1/images/lookup?server={server}&alias=acme/shop:1.4")
}

/// A person with one role at one scope.
async fn person(l: &Lab, w: &World, sub: &str, role: &str, scope: Value) -> String {
    let id = l.user(sub, sub).await;
    let (st, v) = l.grant(&w.admin, id, role, scope).await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    l.token(sub, sub)
}

#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn an_account_with_a_token_service_opens_images_to_its_organisation_alone(pool: Pool) {
    from_set_to_removed(pool, true).await;
}

#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn an_account_without_a_token_service_opens_images_to_its_organisation_alone(pool: Pool) {
    from_set_to_removed(pool, false).await;
}

async fn from_set_to_removed(pool: Pool, tokens: bool) {
    let mut l = lab_with(pool.clone(), false);
    let s = listed(&mut l.state, &pool, tokens).await;
    let w = world(&l).await;
    let owner = person(
        &l,
        &w,
        "sub-owner",
        "organization-owner",
        json!({ "type": "organization", "id": w.acme }),
    )
    .await;
    let designer = person(
        &l,
        &w,
        "sub-designer",
        "application-designer",
        json!({ "type": "project", "id": w.acme_prod }),
    )
    .await;
    let other = person(
        &l,
        &w,
        "sub-other",
        "organization-owner",
        json!({ "type": "organization", "id": w.other }),
    )
    .await;

    let (st, v) = l.req("GET", &path(w.acme), &owner, None).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(
        v,
        json!({ "configured": true, "items": [], "registries": [s.address] })
    );
    let (st, v) = l.req("GET", &lookup(&s.address), &designer, None).await;
    assert_eq!(
        (st, code(&v)),
        (StatusCode::NOT_FOUND, Some("image_not_found")),
        "{v}"
    );

    // A wrong password is refused and not kept.
    let (st, v) = l
        .req("PUT", &path(w.acme), &owner, account(&s.address, "wrong"))
        .await;
    assert_eq!(
        (st, code(&v)),
        (StatusCode::BAD_GATEWAY, Some("registry_account_refused")),
        "{v}"
    );
    let (_, v) = l.req("GET", &path(w.acme), &owner, None).await;
    assert_eq!(v["items"], json!([]));
    let failed: Value = sqlx::query_scalar(
        "SELECT detail FROM audit_events WHERE action = 'registry_account.set' AND outcome = 'failed'",
    )
    .fetch_one(&pool)
    .await
    .expect("a refused sign-in is recorded");
    assert_eq!(failed["registry"], json!(s.address));
    assert_eq!(failed["username"], json!("puller"));
    assert_eq!(failed["reason"], json!("registry_account_refused"));

    // The address may be written with a slash at its end.
    let (st, set) = l
        .req(
            "PUT",
            &path(w.acme),
            &owner,
            account(&format!("{}/", s.address), PASSWORD),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{set}");
    assert_eq!(set["checked"], json!(true), "{set}");
    let set = set["account"].clone();
    assert_eq!(set["server"], json!(s.address));
    assert_eq!(set["username"], json!("puller"));
    let (_, list) = l.req("GET", &path(w.acme), &owner, None).await;
    assert_eq!(list["items"], json!([set]));

    // Whoever designs in the organisation finds the image; the other organisation does not,
    // and nothing of the account is sent for it.
    let (st, found) = l.req("GET", &lookup(&s.address), &designer, None).await;
    assert_eq!(st, StatusCode::OK, "{found}");
    s.seen.lock().expect("log").clear();
    let (st, v) = l.req("GET", &lookup(&s.address), &other, None).await;
    assert_eq!(
        (st, code(&v)),
        (StatusCode::NOT_FOUND, Some("image_not_found")),
        "{v}"
    );
    let seen = s.seen.lock().expect("log").clone();
    assert!(
        !seen.is_empty() && seen.iter().all(|(_, a)| a.is_none()),
        "{seen:?}"
    );

    // Neither a designer nor another organisation's owner manages the accounts.
    let one = format!("{}/{}", path(w.acme), set["id"].as_str().expect("id"));
    for who in [&designer, &other] {
        for (method, at, body) in [
            ("GET", path(w.acme), None),
            ("PUT", path(w.acme), account(&s.address, PASSWORD)),
            ("DELETE", confirmed(&one, &s.address), None),
        ] {
            let (st, v) = l.req(method, &at, who, body).await;
            assert!(
                [StatusCode::FORBIDDEN, StatusCode::NOT_FOUND].contains(&st),
                "{method}: {st} {v}"
            );
        }
    }
    // The other owner cannot remove it through an organisation of theirs either.
    let through = format!("{}/{}", path(w.other), set["id"].as_str().expect("id"));
    let (st, _) = l
        .req("DELETE", &confirmed(through, &s.address), &other, None)
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    let (st, v) = l
        .req("DELETE", &confirmed(&one, "https://ghcr.io"), &owner, None)
        .await;
    assert_eq!(
        (st, code(&v)),
        (StatusCode::BAD_REQUEST, Some("confirmation_mismatch"))
    );
    let (st, _) = l
        .req("DELETE", &confirmed(&one, &s.address), &owner, None)
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let (st, _) = l.req("GET", &lookup(&s.address), &designer, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    let audited: Vec<Value> = sqlx::query_scalar(
        "SELECT to_jsonb(a) FROM audit_events a WHERE action LIKE 'registry_account.%' ORDER BY id",
    )
    .fetch_all(&pool)
    .await
    .expect("audit");
    assert!(audited.len() >= 2, "{audited:?}");
    for text in [
        json!(audited).to_string(),
        list.to_string(),
        found.to_string(),
    ] {
        assert!(!text.contains("p@ss"), "{text}");
    }
}

/// A registry with one answer for every request.
async fn always(answer: impl IntoResponse + Clone + Send + Sync + 'static) -> String {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let address = format!("http://{}", l.local_addr().expect("address"));
    let app = Router::new().fallback(move || {
        let answer = answer.clone();
        async move { answer }
    });
    tokio::spawn(async move { axum::serve(l, app).await });
    address
}

fn puller(server: &str) -> Account {
    Account {
        server: server.to_owned(),
        username: "puller".into(),
        password: PASSWORD.into(),
    }
}

/// A registry may keep its files on another host. That host is not asked where to sign in: it
/// would name a token service of its own and be given the password.
#[tokio::test]
async fn a_host_the_registry_sends_on_to_does_not_get_the_account() {
    for tokens in [true, false] {
        let other = stand(tokens).await;
        let registry = always((
            StatusCode::TEMPORARY_REDIRECT,
            [(header::LOCATION, format!("{}/v2/", other.address))],
        ))
        .await;
        let e = Registries::plain(vec![registry.clone(), other.address.clone()])
            .try_account("user:me", &puller(&registry))
            .await
            .expect_err("not signed in");
        assert_eq!(e.code, "registry_account_refused");
        let seen = other.seen.lock().expect("log").clone();
        assert!(
            !seen.is_empty() && seen.iter().all(|(_, a)| a.is_none()),
            "{seen:?}"
        );
    }
}

#[tokio::test]
async fn an_account_nobody_asked_for_is_not_called_right() {
    let open = always(StatusCode::OK).await;
    let checked = Registries::plain(vec![open.clone()])
        .try_account("user:me", &puller(&open))
        .await
        .expect("let in");
    assert!(!checked);
}

#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn a_lookup_says_when_it_did_not_try_every_account(pool: Pool) {
    let mut l = lab_with(pool.clone(), false);
    let s = listed(&mut l.state, &pool, false).await;
    let w = world(&l).await;
    let mut conn = pool.acquire().await.expect("connection");
    let refused = Account {
        password: "wrong".into(),
        ..puller(&s.address)
    };
    for (n, org) in ["a", "b", "c", "d"].into_iter().enumerate() {
        let org: Uuid = sqlx::query_scalar(
            "INSERT INTO organizations (id, name, slug) VALUES (gen_random_uuid(), $1, $1) RETURNING id",
        )
        .bind(format!("aaa-{org}"))
        .fetch_one(&pool)
        .await
        .expect("organisation");
        db::set_in(&mut conn, &keys(), org, &refused, ("test", "test"))
            .await
            .expect("write")
            .expect("sealed");
        s.seen.lock().expect("log").clear();
        let (st, v) = l.req("GET", &lookup(&s.address), &w.admin, None).await;
        assert_eq!(
            (st, code(&v)),
            (StatusCode::BAD_GATEWAY, Some("registry_account_refused")),
            "{v}"
        );
        assert_eq!(v.to_string().contains("it tried 3"), n == 3, "{v}");
        let seen = s.seen.lock().expect("log").clone();
        let with = seen.iter().filter(|(_, a)| a.is_some()).count();
        assert_eq!(with, (n + 1).min(3), "{seen:?}");
    }
}

#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn an_account_is_refused_where_it_could_not_be_kept_or_used(pool: Pool) {
    let mut l = lab_with(pool.clone(), false);
    let s = listed(&mut l.state, &pool, true).await;
    let w = world(&l).await;
    let put = |body: Option<Value>| {
        let (l, w) = (&l, &w);
        async move { l.req("PUT", &path(w.acme), &w.admin, body).await }
    };

    for (server, user, password, expect) in [
        (
            "https://elsewhere.example",
            "puller",
            PASSWORD,
            "registry_not_listed",
        ),
        (s.address.as_str(), "", PASSWORD, "invalid_request"),
        (s.address.as_str(), "a:b", PASSWORD, "invalid_request"),
        (s.address.as_str(), "puller", "", "invalid_request"),
        (
            s.address.as_str(),
            "puller",
            "two\nlines",
            "invalid_request",
        ),
    ] {
        let (st, v) = put(Some(
            json!({ "server": server, "username": user, "password": password }),
        ))
        .await;
        assert_eq!(
            (st, code(&v)),
            (StatusCode::BAD_REQUEST, Some(expect)),
            "{server} {user:?}: {v}"
        );
    }
    // A body that cannot be read is not repeated.
    let (st, v) = put(Some(
        json!({ "server": s.address, "username": "puller", "password": 5, "hint": "p@ss" }),
    ))
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert!(!v.to_string().contains("p@ss"), "{v}");
    assert!(
        s.seen.lock().expect("log").is_empty(),
        "nothing was sent anywhere"
    );

    // An organisation that does not exist.
    let (st, _) = l
        .req("GET", &path(Uuid::from_u128(99)), &w.admin, None)
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // Without a key file nothing is taken; the list says so.
    l.state = l.state.clone().with_secret_keys(None);
    let (_, v) = l.req("GET", &path(w.acme), &w.admin, None).await;
    assert_eq!(v["configured"], json!(false), "{v}");
    let (st, v) = l
        .req(
            "PUT",
            &path(w.acme),
            &w.admin,
            account(&s.address, PASSWORD),
        )
        .await;
    assert_eq!(
        (st, code(&v)),
        (
            StatusCode::SERVICE_UNAVAILABLE,
            Some("secret_store_not_configured")
        ),
        "{v}"
    );
}

#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn where_a_mirror_stands_in_no_account_is_opened_or_taken(pool: Pool) {
    const REGISTRY: &str = "https://registry.invalid";
    let mut l = lab_with(pool.clone(), false);
    l.state = l
        .state
        .clone()
        .with_registries(Registries::plain(vec![REGISTRY.into()]));
    let w = world(&l).await;
    let mut conn = pool.acquire().await.expect("connection");
    db::set_in(
        &mut conn,
        &keys(),
        w.acme,
        &Account {
            server: REGISTRY.into(),
            username: "puller".into(),
            password: PASSWORD.into(),
        },
        ("test", "test"),
    )
    .await
    .expect("write")
    .expect("sealed");
    drop(conn);

    // No key file: a lookup that needs the account says so; one at the mirror does not need it.
    let (st, v) = l.req("GET", &lookup(REGISTRY), &w.admin, None).await;
    assert_eq!(
        (st, code(&v)),
        (
            StatusCode::SERVICE_UNAVAILABLE,
            Some("secret_store_not_configured")
        ),
        "{v}"
    );
    l.state = l.state.clone().with_image_mirrors(
        ImageMirrors::parse(&format!("{REGISTRY}=https://mirror.invalid"), false).expect("mirrors"),
    );
    let (st, v) = l.req("GET", &lookup(REGISTRY), &w.admin, None).await;
    assert_eq!(
        (st, code(&v)),
        (StatusCode::BAD_GATEWAY, Some("registry_unreachable")),
        "{v}"
    );

    l.state = l.state.clone().with_secret_keys(Some(keys()));
    let (_, list) = l.req("GET", &path(w.acme), &w.admin, None).await;
    assert_eq!(list["registries"], json!([]), "none may have an account");
    let (st, v) = l
        .req("PUT", &path(w.acme), &w.admin, account(REGISTRY, PASSWORD))
        .await;
    assert_eq!(
        (st, code(&v)),
        (StatusCode::BAD_REQUEST, Some("registry_not_listed")),
        "{v}"
    );
}
