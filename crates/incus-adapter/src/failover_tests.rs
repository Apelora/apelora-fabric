// SPDX-License-Identifier: AGPL-3.0-only
//! The client keeps reaching a cluster when the member it talks to stops answering (S10,
//! ADR 0029): contract tests against fake Incus servers, one per address. Evidence level:
//! CONTRACT VERIFIED.
#![allow(clippy::unwrap_used, reason = "test fixtures")]

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::Router;
use axum::http::{StatusCode, Uri};
use axum::response::IntoResponse;
use serde_json::{Value, json};

use super::*;

type Seen = Arc<std::sync::Mutex<Vec<String>>>;

/// One fake member: answers `METHOD path?query` from its table after the route's delay (a 404
/// for anything else), records what it was asked, and stops when `stop` is sent: it then
/// refuses new connections and closes the ones it has, like a member whose daemon is gone.
struct Member {
    base: String,
    seen: Seen,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
}

impl Member {
    async fn start(routes: Vec<(&str, Duration, (u16, Value))>) -> Self {
        type Table = HashMap<String, (Duration, (u16, Value))>;
        let table: Arc<Table> = Arc::new(
            routes
                .into_iter()
                .map(|(k, d, v)| (k.to_owned(), (d, v)))
                .collect(),
        );
        let seen: Seen = Arc::default();
        let log = seen.clone();
        let app = Router::new().fallback(move |method: axum::http::Method, uri: Uri| {
            let (table, log) = (table.clone(), log.clone());
            async move {
                let key = format!(
                    "{method} {}",
                    uri.path_and_query().map(|p| p.as_str()).unwrap_or_default()
                );
                log.lock().unwrap().push(key.clone());
                let (delay, (status, body)) = table
                    .get(&key)
                    .cloned()
                    .unwrap_or_else(|| (Duration::ZERO, error(404, "not found")));
                tokio::time::sleep(delay).await;
                (StatusCode::from_u16(status).unwrap(), axum::Json(body)).into_response()
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        tokio::spawn(async move {
            axum::serve(listener, app)
                .with_graceful_shutdown(async {
                    let _ = stopped.await;
                })
                .await
                .unwrap();
        });
        Self {
            base: format!("http://{addr}"),
            seen,
            stop: Some(stop),
        }
    }

    fn asked(&self, what: &str) -> usize {
        self.seen
            .lock()
            .unwrap()
            .iter()
            .filter(|k| *k == what)
            .count()
    }

    fn asked_anything(&self) -> usize {
        self.seen.lock().unwrap().len()
    }

    /// Stops answering: the port refuses connections from now on.
    async fn fail(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        // Wait until the port really refuses (the server closes its connections first).
        let addr = self.base.trim_start_matches("http://").to_owned();
        for _ in 0..200 {
            if tokio::net::TcpStream::connect(&addr).await.is_err() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("the fake member at {addr} kept accepting connections");
    }

    fn address(&self) -> String {
        self.base.trim_start_matches("http://").to_owned()
    }
}

/// An address nothing listens on: connections are refused.
async fn refused() -> String {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    drop(l);
    format!("http://{addr}")
}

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

const OP: &str = "5f4c3b2a-1d0e-4f9a-8b7c-6d5e4f3a2b1c";

fn accepted() -> (u16, Value) {
    (
        202,
        json!({ "type": "async", "status": "Operation created", "status_code": 100,
                "operation": format!("/1.0/operations/{OP}"), "error_code": 0, "error": "",
                "metadata": { "id": OP, "class": "task", "status": "Running", "status_code": 103 } }),
    )
}

fn server(name: &str) -> (u16, Value) {
    sync(json!({
        "api_extensions": ["clustering"], "api_status": "stable", "api_version": "1.0",
        "auth": "trusted", "auth_methods": ["tls"], "config": {}, "public": false,
        "environment": { "server_clustered": true, "server_version": "7.7", "server_name": name }
    }))
}

const NOW: Duration = Duration::ZERO;
const STOP: &str = "PUT /1.0/instances/web-01/state?project=apelora";

fn switches(connection: &str) -> f64 {
    apelora_metrics::INCUS_ENDPOINT_SWITCHES.get(&[connection])
}

/// Counts how often it was asked; refuses from the `refuse_from`-th time on (1-based).
struct CountingFence {
    asked: AtomicUsize,
    refuse_from: usize,
}

impl crate::WriteFence for CountingFence {
    fn confirm(
        &self,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), String>> + Send + '_>> {
        let n = self.asked.fetch_add(1, Ordering::SeqCst) + 1;
        let refuse = n >= self.refuse_from;
        Box::pin(async move {
            if refuse {
                Err("this plane no longer drives the cluster".into())
            } else {
                Ok(())
            }
        })
    }
}

/// S10: the member in `APELORA_INCUS_URL` was lost and nothing was replaced. With several
/// addresses, the client moves to the next one, and stays there.
#[tokio::test]
async fn a_member_that_stops_answering_is_left_for_the_next_address() {
    let mut first = Member::start(vec![("GET /1.0", NOW, server("one"))]).await;
    let second = Member::start(vec![("GET /1.0", NOW, server("two"))]).await;
    let c = IncusClient::plain_for_tests(&format!("{},{}", first.base, second.base))
        .with_connection_name("t-stops-answering");
    let p = Provider::Incus(c.clone());
    let info = p.server_info().await.unwrap();
    assert_eq!(info.server_name.as_deref(), Some("one"));
    assert_eq!(c.address_in_use(), Some(first.address()));
    assert_eq!(second.asked_anything(), 0, "the second address waits");

    first.fail().await;
    let info = p.server_info().await.expect("answered by the next address");
    assert_eq!(info.server_name.as_deref(), Some("two"));
    assert_eq!(c.address_in_use(), Some(second.address()));
    assert_eq!(switches("t-stops-answering"), 1.0);
    // Later requests go to the address in use, without trying the lost one first.
    p.server_info().await.unwrap();
    assert_eq!(second.asked("GET /1.0"), 2);
    assert_eq!(switches("t-stops-answering"), 1.0);
    assert_eq!(
        apelora_metrics::INCUS_ENDPOINT.get(&["t-stops-answering"]),
        Some(2.0),
        "the second address in the list"
    );
    assert_eq!(
        apelora_metrics::INCUS_ENDPOINTS.get(&["t-stops-answering"]),
        Some(2.0)
    );
}

/// A change that never reached Incus (no connection) is sent to the next address, and every
/// fence is asked again before it goes: switching never skips the plane or lease check.
#[tokio::test]
async fn a_change_no_member_received_goes_to_the_next_address_after_the_fences_again() {
    let dead = refused().await;
    let live = Member::start(vec![(STOP, NOW, accepted())]).await;
    let fence = Arc::new(CountingFence {
        asked: AtomicUsize::new(0),
        refuse_from: usize::MAX,
    });
    let c = IncusClient::plain_for_tests(&format!("{dead},{}", live.base))
        .with_connection_name("t-change-not-received");
    let p = Provider::Incus(c).fenced(fence.clone());
    let op = p
        .change_state("apelora", "web-01", InstanceAction::Stop, false)
        .await
        .expect("sent to the next address");
    assert_eq!(op, OP);
    assert_eq!(live.asked(STOP), 1);
    assert_eq!(
        fence.asked.load(Ordering::SeqCst),
        2,
        "once per address tried"
    );

    // A fence that refuses on the second ask: nothing reaches the next address.
    let live = Member::start(vec![(STOP, NOW, accepted())]).await;
    let fence = Arc::new(CountingFence {
        asked: AtomicUsize::new(0),
        refuse_from: 2,
    });
    let c = IncusClient::plain_for_tests(&format!("{dead},{}", live.base))
        .with_connection_name("t-change-fenced");
    let p = Provider::Incus(c).fenced(fence.clone());
    let err = p
        .change_state("apelora", "web-01", InstanceAction::Stop, false)
        .await
        .expect_err("fenced");
    assert!(matches!(err, AdapterError::WriteRefused(_)), "{err:?}");
    assert_eq!(live.asked_anything(), 0);
}

/// A change a member received and did not answer in time may have been done: it is not sent
/// again (the job's retry reads the state first). The next request goes to the next address.
#[tokio::test]
async fn a_change_a_member_received_but_never_answered_is_not_sent_again() {
    let silent = Member::start(vec![(STOP, Duration::from_secs(5), accepted())]).await;
    let live = Member::start(vec![
        (STOP, NOW, accepted()),
        ("GET /1.0", NOW, server("two")),
    ])
    .await;
    let c = IncusClient::plain_for_tests(&format!("{},{}", silent.base, live.base))
        .with_limits_for_tests(Duration::from_millis(500), Duration::from_millis(500))
        .with_connection_name("t-change-unanswered");
    let p = Provider::Incus(c.clone());
    let err = p
        .change_state("apelora", "web-01", InstanceAction::Stop, false)
        .await
        .expect_err("no answer");
    assert!(matches!(err, AdapterError::Connectivity(_)), "{err:?}");
    assert_eq!(silent.asked(STOP), 1);
    assert_eq!(live.asked(STOP), 0, "never sent twice");
    assert_eq!(c.address_in_use(), Some(live.address()));
    let info = p.server_info().await.unwrap();
    assert_eq!(info.server_name.as_deref(), Some("two"));
}

/// A read that got no answer is asked at the next address: reads change nothing.
#[tokio::test]
async fn a_read_without_an_answer_is_asked_at_the_next_address() {
    let silent = Member::start(vec![("GET /1.0", Duration::from_secs(5), server("one"))]).await;
    let live = Member::start(vec![("GET /1.0", NOW, server("two"))]).await;
    let c = IncusClient::plain_for_tests(&format!("{},{}", silent.base, live.base))
        .with_limits_for_tests(Duration::from_millis(500), Duration::from_millis(500))
        .with_connection_name("t-read-unanswered");
    let info = Provider::Incus(c).server_info().await.unwrap();
    assert_eq!(info.server_name.as_deref(), Some("two"));
}

/// An answer is an answer, an HTTP error included: Incus is reachable there, so the client
/// stays, and the error is the caller's.
#[tokio::test]
async fn an_http_error_incus_answered_never_switches() {
    let erring = Member::start(vec![("GET /1.0", NOW, error(500, "database is busy"))]).await;
    let other = Member::start(vec![("GET /1.0", NOW, server("two"))]).await;
    let c = IncusClient::plain_for_tests(&format!("{},{}", erring.base, other.base))
        .with_connection_name("t-http-error");
    let p = Provider::Incus(c.clone());
    for _ in 0..2 {
        let err = p.server_info().await.expect_err("Incus's error");
        assert!(
            matches!(&err, AdapterError::Api { status: 500, .. }),
            "{err:?}"
        );
    }
    assert_eq!(other.asked_anything(), 0);
    assert_eq!(c.address_in_use(), Some(erring.address()));
    assert_eq!(switches("t-http-error"), 0.0);
}

/// With one address given, the client learns the other members' addresses from Incus's member
/// list, and uses them once the given one stops answering.
#[tokio::test]
async fn members_incus_lists_are_used_when_the_given_address_stops_answering() {
    let second = Member::start(vec![("GET /1.0", NOW, server("two"))]).await;
    let members = sync(json!([
        { "server_name": "one", "url": "placeholder", "status": "Online", "roles": [] },
        { "server_name": "two", "url": second.base, "status": "Online", "roles": [] }
    ]));
    let mut first = Member::start(vec![
        ("GET /1.0", NOW, server("one")),
        ("GET /1.0/cluster/members?recursion=1", NOW, members),
    ])
    .await;
    let c = IncusClient::plain_for_tests(&first.base)
        .with_member_discovery(true)
        .with_connection_name("t-learnt");
    let p = Provider::Incus(c.clone());
    p.server_info().await.unwrap();
    assert_eq!(first.asked("GET /1.0/cluster/members?recursion=1"), 1);
    first.fail().await;
    let info = p.server_info().await.expect("a learnt address answers");
    assert_eq!(info.server_name.as_deref(), Some("two"));
    assert_eq!(c.address_in_use(), Some(second.address()));
}

/// When no address answers, the caller gets the connectivity error, as with one address.
#[tokio::test]
async fn no_address_answering_is_a_connectivity_error() {
    let (a, b) = (refused().await, refused().await);
    let c = IncusClient::plain_for_tests(&format!("{a},{b}")).with_connection_name("t-none");
    let err = Provider::Incus(c).server_info().await.expect_err("down");
    assert!(matches!(err, AdapterError::Connectivity(_)), "{err:?}");
}
