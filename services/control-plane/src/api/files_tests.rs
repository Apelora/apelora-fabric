// Copying files through the real router against PostgreSQL and the mock Incus, whose instances
// keep files in memory. Evidence: MOCK VERIFIED for the control plane's behaviour; the scripts
// that run in an instance are covered by the adapter's contract tests (tests/exec.rs).

// Test fixtures: a failed `unwrap` is the failure.
#![allow(clippy::unwrap_used)]

use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::http::{HeaderMap, Request, header};
use futures_util::{StreamExt, stream};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tower::ServiceExt;

use super::identity_tests::code;
use super::manage_tests::settle;
use super::sessions::ConsoleSettings;
use super::sessions_tests::{DB, Rig, WEB, call, rig};
use super::*;

fn url(instance: &str, query: &str) -> String {
    format!("/api/v1/applications/shop/instances/{instance}/file?{query}")
}

/// Sends `body` as it is, with a `Content-Length` of `size`.
async fn send(
    state: AppState,
    method: &str,
    path: &str,
    token: &str,
    approval: Option<&str>,
    size: Option<usize>,
    body: Body,
) -> (StatusCode, HeaderMap, Result<Bytes, axum::Error>) {
    let mut req = Request::builder()
        .method(method)
        .uri(path)
        .header(header::AUTHORIZATION, format!("Bearer {token}"));
    if let Some(a) = approval {
        req = req.header("apelora-approval", a);
    }
    if let Some(n) = size {
        req = req.header(header::CONTENT_LENGTH, n);
    }
    let res = router(state)
        .oneshot(req.body(body).unwrap())
        .await
        .unwrap();
    let (status, headers) = (res.status(), res.headers().clone());
    let body = res.into_body().collect().await.map(|b| b.to_bytes());
    (status, headers, body)
}

fn value(body: Result<Bytes, axum::Error>) -> Value {
    serde_json::from_slice(&body.unwrap()).unwrap_or(Value::Null)
}

impl Rig {
    fn console(&self, change: impl FnOnce(&mut ConsoleSettings)) -> AppState {
        let mut console = ConsoleSettings::default();
        change(&mut console);
        self.l.state.clone().with_console(console)
    }

    /// Bob copies `content` in, with an approval of his own.
    async fn copy_in(&self, state: AppState, query: &str, content: &[u8]) -> (StatusCode, Value) {
        let approval = self.approval(&self.bob, WEB).await;
        let (path, size) = (url(WEB, query), Some(content.len()));
        let body = Body::from(content.to_vec());
        let (s, _, b) = send(state, "PUT", &path, &self.bob, Some(&approval), size, body).await;
        (s, value(b))
    }

    async fn copy_out(
        &self,
        state: AppState,
        query: &str,
    ) -> (StatusCode, HeaderMap, Result<Bytes, axum::Error>) {
        let approval = self.approval(&self.bob, WEB).await;
        let path = url(WEB, query);
        let empty = Body::empty();
        send(state, "GET", &path, &self.bob, Some(&approval), None, empty).await
    }

    /// The audit rows of ended copies, once there are `n`.
    async fn copies(&self, n: usize) -> Vec<Value> {
        for _ in 0..100 {
            let rows = self.audit("file.copy").await;
            if rows.len() >= n {
                return rows;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("{n} copies were never recorded");
    }

    fn file(&self, path: &str) -> Option<Vec<u8>> {
        let key = (format!("acme-prod-live/{WEB}"), path.to_owned());
        self.mock.guests().files.get(&key).cloned()
    }
}

#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn a_file_is_copied_in_and_out_and_the_audit_trail_has_no_content(pool: Pool) {
    let r = rig(pool).await;
    let state = r.l.state.clone();
    let content = b"needle-content ".repeat(40_000);
    let sha = Sha256::digest(&content)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();

    // Production: no approval, no copy, and nothing about the file is said.
    for method in ["GET", "PUT"] {
        let size = (method == "PUT").then_some(0);
        let path = url(WEB, "path=/tmp/absent");
        let empty = Body::empty();
        let (s, _, b) = send(state.clone(), method, &path, &r.bob, None, size, empty).await;
        let b = value(b);
        assert_eq!(
            (s, code(&b)),
            (StatusCode::CONFLICT, Some("approval_required")),
            "{b}"
        );
    }

    let (s, b) = r
        .copy_in(state.clone(), "path=/tmp/a%20b%27.txt", &content)
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(
        b,
        json!({ "instance": WEB, "path": "/tmp/a b'.txt", "bytes": content.len(), "sha256": sha })
    );
    assert_eq!(r.file("/tmp/a b'.txt").as_deref(), Some(&content[..]));

    let (s, h, b) = r.copy_out(state.clone(), "path=/tmp/a%20b%27.txt").await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(b.unwrap(), content);
    assert_eq!(h[header::CONTENT_TYPE], "application/octet-stream");
    assert_eq!(h[header::CONTENT_LENGTH], content.len().to_string());
    assert_eq!(h[header::CONTENT_DISPOSITION], "attachment");
    assert_eq!(h["x-content-type-options"], "nosniff");
    assert_eq!(h[header::CACHE_CONTROL], "no-store");

    let asked = r.audit("file.request").await;
    let ended = r.copies(2).await;
    assert_eq!((asked.len(), ended.len()), (2, 2));
    for (i, direction) in ["in", "out"].into_iter().enumerate() {
        assert_eq!(asked[i]["direction"], direction);
        assert_eq!(asked[i]["runsAs"], 1000);
        assert!(asked[i]["approval"].is_string());
        assert_eq!(asked[i]["copy"], ended[i]["copy"]);
        assert_eq!(ended[i]["path"], "/tmp/a b'.txt");
        assert_eq!(ended[i]["bytes"], content.len());
        assert_eq!(ended[i]["sha256"], sha);
        assert!(ended[i].get("reason").is_none());
    }
    let trail: String = sqlx::query_scalar("SELECT string_agg(detail::text, '') FROM audit_events")
        .fetch_one(&r.l.pool)
        .await
        .unwrap();
    assert!(!trail.contains("needle-content"));
}

#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn only_who_may_open_a_terminal_there_may_copy(pool: Pool) {
    let r = rig(pool).await;
    let (s, t) =
        r.l.req(
            "POST",
            "/api/v1/me/tokens",
            &r.bob,
            Some(json!({ "name": "laptop", "expiresInDays": 1 })),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{t}");
    let personal = t["token"].as_str().unwrap().to_owned();
    let (legacy, _) = apelora_persistence::create_token(&r.l.pool, "ci", "fabric-admin", None)
        .await
        .unwrap();
    let ask = async |token: &str, instance: &str, method: &str| {
        let size = (method == "PUT").then_some(1);
        let path = url(instance, "path=/tmp/x");
        let (s, _, b) = send(
            r.l.state.clone(),
            method,
            &path,
            token,
            None,
            size,
            Body::from("x"),
        )
        .await;
        (s, code(&value(b)).unwrap_or_default().to_owned())
    };
    for method in ["GET", "PUT"] {
        for token in [&r.dave, &r.erin, &legacy] {
            assert_eq!(ask(token, WEB, method).await.0, StatusCode::FORBIDDEN);
        }
        assert_eq!(
            ask(&personal, WEB, method).await,
            (StatusCode::FORBIDDEN, "personal_token_refused".into())
        );
        assert_eq!(ask(&r.mallory, WEB, method).await.0, StatusCode::NOT_FOUND);
        assert_eq!(
            ask(&r.bob, "shop-nope", method).await,
            (StatusCode::NOT_FOUND, "not_found".into())
        );
        assert_eq!(
            ask(&r.bob, "bad_name", method).await.0,
            StatusCode::BAD_REQUEST
        );
    }
    assert!(r.mock.guests().files.is_empty());

    // An approval is for one instance, one person and one copy or session.
    let approval = r.approval(&r.bob, DB).await;
    let path = url(WEB, "path=/tmp/x");
    let (s, _, b) = send(
        r.l.state.clone(),
        "PUT",
        &path,
        &r.bob,
        Some(&approval),
        Some(1),
        Body::from("x"),
    )
    .await;
    assert_eq!(
        (s, code(&value(b))),
        (StatusCode::CONFLICT, Some("approval_invalid"))
    );
}

#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn what_cannot_be_copied_is_said_and_changes_nothing(pool: Pool) {
    let r = rig(pool).await;
    let small = || r.console(|c| c.file_max = 10);
    let said = |(s, b): (StatusCode, Value)| (s, code(&b).unwrap_or_default().to_owned());
    assert_eq!(
        r.copy_in(small(), "path=/tmp/a", b"0123456789").await.0,
        StatusCode::OK
    );
    assert_eq!(
        said(r.copy_in(small(), "path=/tmp/b", b"0123456789a").await),
        (StatusCode::PAYLOAD_TOO_LARGE, "file_too_large".into())
    );
    assert_eq!(
        said(r.copy_in(small(), "path=/tmp/a", b"new").await),
        (StatusCode::CONFLICT, "file_exists".into())
    );
    assert_eq!(r.file("/tmp/a").as_deref(), Some(&b"0123456789"[..]));
    assert_eq!(
        r.copy_in(small(), "path=/tmp/a&replace=true", b"new")
            .await
            .0,
        StatusCode::OK
    );
    assert_eq!(r.file("/tmp/a").as_deref(), Some(&b"new"[..]));
    assert_eq!(
        said(r.copy_in(small(), "path=/etc/passwd", b"x").await),
        (StatusCode::CONFLICT, "file_unavailable".into())
    );
    let out = async |state, path: &str| {
        let (s, _, b) = r.copy_out(state, path).await;
        (s, code(&value(b)).unwrap_or_default().to_owned())
    };
    assert_eq!(
        out(small(), "path=/tmp/none").await,
        (StatusCode::NOT_FOUND, "file_not_found".into())
    );
    assert_eq!(
        out(r.console(|c| c.file_max = 2), "path=/tmp/a").await,
        (StatusCode::PAYLOAD_TOO_LARGE, "file_too_large".into())
    );
    for bad in ["path=tmp/a", "path=/tmp/", "path=/tmp/a%0Ab", "x=1"] {
        assert_eq!(
            out(small(), bad).await,
            (StatusCode::BAD_REQUEST, "invalid_request".into()),
            "{bad}"
        );
    }
    // Without its size a file is not taken.
    let (s, _, _) = send(
        small(),
        "PUT",
        &url(WEB, "path=/tmp/c"),
        &r.bob,
        None,
        None,
        Body::from("x"),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);

    // Turned off, alone or with the sessions.
    let off = r.console(|c| c.file_max = 0);
    assert_eq!(
        out(off, "path=/tmp/a").await,
        (StatusCode::SERVICE_UNAVAILABLE, "file_copy_disabled".into())
    );
    let off = r.console(|c| c.enabled = false);
    assert_eq!(
        out(off, "path=/tmp/a").await,
        (StatusCode::SERVICE_UNAVAILABLE, "console_disabled".into())
    );
}

#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn copies_count_with_sessions_and_a_refusal_keeps_the_approval(pool: Pool) {
    let r = rig(pool).await;
    for _ in 0..10 {
        apelora_persistence::remote_sessions::count_request(&r.l.pool, r.bob_id)
            .await
            .unwrap();
    }
    let approval = r.approval(&r.bob, WEB).await;
    let path = url(WEB, "path=/tmp/a");
    let (s, h, b) = send(
        r.l.state.clone(),
        "GET",
        &path,
        &r.bob,
        Some(&approval),
        None,
        Body::empty(),
    )
    .await;
    assert_eq!(
        (s, code(&value(b))),
        (StatusCode::TOO_MANY_REQUESTS, Some("rate_limited"))
    );
    assert!(h.contains_key(header::RETRY_AFTER));
    let state: String = sqlx::query_scalar("SELECT state FROM approvals WHERE id = $1")
        .bind(approval.parse::<uuid::Uuid>().unwrap())
        .fetch_one(&r.l.pool)
        .await
        .unwrap();
    assert_eq!(state, "approved", "still unspent");
    assert_eq!(r.audit("file.denied").await[0]["reason"], "rate");
}

#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn a_slip_gives_the_approval_back_and_a_copy_spends_it(pool: Pool) {
    let r = rig(pool).await;
    let approval = r.approval(&r.bob, WEB).await;
    let copy = async |method: &str, path: &str| {
        let size = (method == "PUT").then_some(1);
        let body = Body::from(if size.is_some() { "x" } else { "" });
        let at = url(WEB, &format!("path={path}"));
        let state = r.l.state.clone();
        let (s, _, b) = send(state, method, &at, &r.bob, Some(&approval), size, body).await;
        let said = value(b)["error"]["message"].clone();
        (s, said.as_str().unwrap_or_default().to_owned())
    };
    // The folder is not there, the user may not write, there is no such file: nothing happened.
    for (method, path) in [
        ("PUT", "/opt/shop/a"),
        ("PUT", "/etc/a"),
        ("GET", "/tmp/none"),
    ] {
        let (s, said) = copy(method, path).await;
        assert!(s.is_client_error(), "{path}: {s}");
        assert!(said.ends_with("; the approval is still good"), "{said}");
    }
    assert_eq!(copy("PUT", "/tmp/a").await.0, StatusCode::OK);
    let (s, said) = copy("PUT", "/tmp/b").await;
    assert_eq!(s, StatusCode::CONFLICT);
    assert_eq!(
        said,
        "the approval has been used already; ask for a new one"
    );
    assert!(r.file("/tmp/b").is_none());
    // Each try is on the record, and says that it gave the approval back.
    let tries = r.copies(4).await;
    let back = tries
        .iter()
        .filter(|t| t["approvalGivenBack"] == json!(approval));
    assert_eq!((back.count(), tries.len()), (3, 4), "{tries:?}");
}

#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn a_copy_as_root_needs_its_own_permission_and_approval(pool: Pool) {
    let r = rig(pool).await;
    let rosa = r.rosa().await;
    let copy = async |method: &str, token: &str, approval: &str, query: &str| {
        let size = (method == "PUT").then_some(1);
        let body = Body::from(if size.is_some() { "x" } else { "" });
        let (state, at) = (r.l.state.clone(), url(WEB, query));
        send(state, method, &at, token, Some(approval), size, body)
            .await
            .0
    };
    let as_root = "path=/etc/shop.conf&asRoot=true";
    let terminal = r.approval(&r.bob, WEB).await;
    let s = copy("PUT", &r.bob, &terminal, as_root).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let terminal = r.approval(&rosa, WEB).await;
    let s = copy("PUT", &rosa, &terminal, as_root).await;
    assert_eq!(s, StatusCode::CONFLICT, "an approval for a terminal");
    let s = copy("PUT", &rosa, &terminal, "path=/etc/shop.conf").await;
    assert_eq!(s, StatusCode::CONFLICT, "only root may write there");
    assert!(r.file("/etc/shop.conf").is_none());
    for method in ["PUT", "GET"] {
        let root = r.approval_of("instance.root", &rosa, WEB).await;
        assert_eq!(copy(method, &rosa, &root, as_root).await, StatusCode::OK);
    }
    assert_eq!(r.file("/etc/shop.conf").as_deref(), Some(&b"x"[..]));
    let ran: Vec<Value> = r.audit("file.request").await;
    let ran: Vec<&Value> = ran.iter().map(|d| &d["runsAs"]).collect();
    assert_eq!(ran, [&json!(1000), &json!(0), &json!(0)]);
    // The refused one gave its approval back; every row says on its own who it ran as.
    let mut ended: Vec<i64> = r
        .audit("file.copy")
        .await
        .iter()
        .map(|d| d["runsAs"].as_i64().unwrap())
        .collect();
    ended.sort_unstable();
    assert_eq!(ended, [0, 0, 1000]);
}

#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn a_stopped_instance_takes_no_file(pool: Pool) {
    let r = rig(pool).await;
    let stop = Some(json!({ "action": "stop", "confirmDisruption": true }));
    let path = "/api/v1/applications/shop/operations";
    let (s, b) = call(r.l.state.clone(), "POST", path, &r.s.owner, stop, &[]).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{b}");
    settle(&r.l).await;
    let (s, b) = r.copy_in(r.l.state.clone(), "path=/tmp/a", b"x").await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::CONFLICT, Some("session_unavailable"))
    );
}

#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn a_copy_that_breaks_off_changes_nothing_and_is_recorded(pool: Pool) {
    let r = rig(pool).await;
    let path = url(WEB, "path=/tmp/a");
    // The body ends before its announced size.
    let approval = r.approval(&r.bob, WEB).await;
    let (s, _, b) = send(
        r.l.state.clone(),
        "PUT",
        &path,
        &r.bob,
        Some(&approval),
        Some(100),
        Body::from("only this"),
    )
    .await;
    assert_eq!(
        (s, code(&value(b))),
        (StatusCode::BAD_GATEWAY, Some("file_copy_failed"))
    );
    // The person goes away in the middle: the request is dropped.
    let approval = r.approval(&r.bob, WEB).await;
    let endless =
        Body::from_stream(stream::iter([Ok::<_, std::io::Error>("part")]).chain(stream::pending()));
    let gone = send(
        r.l.state.clone(),
        "PUT",
        &path,
        &r.bob,
        Some(&approval),
        Some(100),
        endless,
    );
    assert!(
        tokio::time::timeout(Duration::from_secs(2), gone)
            .await
            .is_err()
    );
    let ended = r.copies(2).await;
    assert_eq!(
        (&ended[0]["reason"], &ended[0]["bytes"]),
        (&json!("incomplete"), &json!(9))
    );
    assert_eq!(
        (&ended[1]["reason"], &ended[1]["bytes"]),
        (&json!("incomplete"), &json!(4))
    );
    assert_eq!(r.file("/tmp/a"), None);

    // The person loses their access in the middle.
    let state = r.console(|c| c.recheck = Duration::from_millis(100));
    let approval = r.approval(&r.bob, WEB).await;
    let endless =
        Body::from_stream(stream::iter([Ok::<_, std::io::Error>("part")]).chain(stream::pending()));
    let (token, path) = (r.bob.clone(), path.clone());
    let copy = tokio::spawn(async move {
        send(
            state,
            "PUT",
            &path,
            &token,
            Some(&approval),
            Some(100),
            endless,
        )
        .await
    });
    tokio::time::sleep(Duration::from_millis(500)).await;
    let disable = format!("/api/v1/identity/users/{}/disable", r.bob_id);
    let (s, b) = r.l.req("POST", &disable, &r.s.w.admin, None).await;
    assert!(s.is_success(), "{b}");
    assert_eq!(r.copies(3).await[2]["reason"], "access-revoked");
    assert_eq!(r.file("/tmp/a"), None);
    copy.abort();
}

#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn a_person_copies_only_so_many_files_at_once(pool: Pool) {
    let r = rig(pool).await;
    let state = r.console(|c| c.max_per_user = 1);
    // An upload whose bytes do not come: it runs until its sender goes away.
    let (never, body) = tokio::sync::mpsc::channel::<Result<Bytes, std::io::Error>>(1);
    let body = Body::from_stream(futures_util::stream::unfold(body, |mut b| async move {
        b.recv().await.map(|piece| (piece, b))
    }));
    let approval = r.approval(&r.bob, WEB).await;
    let (first, person) = (state.clone(), r.bob.clone());
    let slow = tokio::spawn(async move {
        let path = url(WEB, "path=/tmp/slow");
        send(first, "PUT", &path, &person, Some(&approval), Some(4), body).await
    });
    for _ in 0..100 {
        if !r.audit("file.request").await.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let (s, b) = r.copy_in(state.clone(), "path=/tmp/b", b"x").await;
    assert_eq!(
        (s, code(&b)),
        (StatusCode::CONFLICT, Some("too_many_sessions"))
    );
    assert_eq!(r.audit("file.denied").await[0]["reason"], "cap");
    drop(never);
    let (s, _, _) = slow.await.unwrap();
    assert_eq!(s, StatusCode::BAD_GATEWAY, "it broke off");
    let (s, b) = r.copy_in(state, "path=/tmp/b", b"x").await;
    assert_eq!(s, StatusCode::OK, "{b}");
}
