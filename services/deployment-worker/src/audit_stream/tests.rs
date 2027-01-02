// SPDX-License-Identifier: AGPL-3.0-only
// Test fixtures use fixed tokens on purpose; this file is left out of code scanning.

use std::sync::atomic::Ordering;

use apelora_persistence::{Pool, audit, audit_seals, outbox};
use serde_json::{Value, json};

use super::*;
use crate::outbox::relay_once;
use crate::webhook::tests::{Receiver, receiver};

/// Counts what the log got.
#[derive(Default)]
struct Log(Mutex<Vec<i64>>);

impl Sink for Log {
    fn name(&self) -> &'static str {
        "log"
    }
    fn deliver<'a>(&'a self, m: &'a Message) -> Delivery<'a> {
        Box::pin(async move {
            self.0.lock().expect("lock").push(m.id);
            Ok(())
        })
    }
}

fn settings(url: &str, token: Option<&str>) -> impl Fn(&str) -> Option<String> + use<> {
    let (url, token) = (url.to_owned(), token.map(str::to_owned));
    move |k: &str| match k {
        URL_SETTING => Some(url.clone()),
        AUTHORIZATION_SETTING => token.clone(),
        _ => None,
    }
}

fn stream(r: &Receiver, log: &Arc<Log>, token: Option<&str>, rest: Duration) -> Arc<dyn Sink> {
    let trusted = reqwest::Certificate::from_der(&r.cert).expect("cert");
    AuditStream::configured(
        settings(&r.url, token),
        Some(log.clone()),
        reqwest::Client::builder().tls_certs_only([trusted]),
        rest,
    )
    .expect("settings")
    .expect("a sink")
}

fn bodies(r: &Receiver) -> Vec<Value> {
    let seen = r.seen.lock().expect("lock");
    seen.iter()
        .map(|(_, b)| serde_json::from_slice(b).expect("json"))
        .collect()
}

async fn entry(pool: &Pool, action: &str) {
    audit(pool, "user:1", action, "shop", &json!({ "replicas": 3 }))
        .await
        .expect("audit");
}

async fn due_now(pool: &Pool) {
    sqlx::query("UPDATE outbox SET next_attempt_at = now()")
        .execute(pool)
        .await
        .expect("due");
}

#[test]
fn settings_are_checked_and_a_refusal_never_repeats_a_value() {
    let log = || Some(Arc::new(Log::default()) as Arc<dyn Sink>);
    let name = |r: Result<Option<Arc<dyn Sink>>, String>| r.expect("ok").map(|s| s.name());
    assert_eq!(name(AuditStream::from_env(|_| None, log())), Some("log"));
    assert_eq!(name(AuditStream::from_env(|_| None, None)), None);
    for good in [
        "https://logs.example/in?source=apelora",
        "http://127.0.0.1:8088/",
        "http://localhost/",
        "http://[::1]:9/",
    ] {
        let sink = AuditStream::from_env(settings(good, None), log());
        assert_eq!(name(sink), Some("log and audit stream"), "{good}");
    }
    for bad in [
        "http://logs.example/hunter2",
        "http://127.0.0.1.hunter2.example/",
        "ftp://hunter2/",
        "https://u:hunter2@logs.example/",
        "https://hunter2@logs.example/",
        "https://:hunter2@logs.example/",
        "hunter2",
    ] {
        let refusal = AuditStream::from_env(settings(bad, None), log())
            .err()
            .expect(bad);
        assert!(
            refusal.contains(URL_SETTING) && !refusal.contains("hunter2"),
            "{refusal}"
        );
    }
    let refusal = AuditStream::from_env(settings("https://x/", Some("hunter2\n2")), log());
    let refusal = refusal.err().expect("a line end in a header");
    assert!(refusal.contains(AUTHORIZATION_SETTING) && !refusal.contains("hunter2"));
    let off = AuditStream::from_env(settings("https://x/", None), None);
    assert!(off.err().expect("no relay").contains("APELORA_OUTBOX_SINK"));
    let lonely = |k: &str| (k == AUTHORIZATION_SETTING).then(|| "hunter2".to_owned());
    let refusal = AuditStream::from_env(lonely, log())
        .err()
        .expect("no address");
    assert!(refusal.contains(URL_SETTING) && !refusal.contains("hunter2"));
}

#[test]
fn one_word_is_a_bearer_token_and_a_scheme_is_kept() {
    for (given, sent) in [("t0k3n", "Bearer t0k3n"), ("Basic dTpw", "Basic dTpw")] {
        let header = authorization_of(given).expect("header");
        assert_eq!(header, sent);
        assert!(header.is_sensitive(), "never shown by a debug line");
    }
}

#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn entries_and_seals_reach_the_collector_in_full_and_the_log_as_before(pool: Pool) {
    let (r, log) = (receiver(200).await, Arc::new(Log::default()));
    let sink = stream(&r, &log, Some("t0k3n"), REST);
    entry(&pool, "application.deploy").await;
    let seal = json!({ "seal": 7, "lastEvent": 1, "events": 1, "digest": "abc" });
    outbox::enqueue(&pool, audit_seals::TOPIC, &seal)
        .await
        .expect("seal");
    outbox::enqueue(&pool, "test.other", &json!({}))
        .await
        .expect("other");

    let pass = relay_once(&pool, sink.as_ref(), None).await.expect("pass");
    assert_eq!((pass.delivered, pass.failed, pass.pending), (3, 0, 0));
    assert_eq!(
        log.0.lock().expect("lock").len(),
        3,
        "the log gets everything"
    );
    let got = bodies(&r);
    assert_eq!(got.len(), 2, "the collector gets the audit trail only");
    assert_eq!(got[0]["topic"], "audit.recorded");
    assert_eq!(got[0]["action"], "application.deploy");
    assert_eq!(got[0]["detail"]["replicas"], 3);
    assert!(got[0]["id"].is_i64() && got[0]["at"].is_string());
    assert_eq!(got[1]["topic"], "audit.sealed");
    assert_eq!(got[1]["digest"], "abc");
    let (head, _) = r.seen.lock().expect("lock")[0].clone();
    for line in [
        "content-type: application/json",
        "authorization: bearer t0k3n",
        &format!("apelora-event-id: {}", got[0]["eventId"]),
    ] {
        assert!(head.contains(line), "{line} in {head}");
    }
}

#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn a_collector_that_is_down_is_left_alone_and_gets_everything_later_in_order(pool: Pool) {
    let (r, log) = (receiver(503).await, Arc::new(Log::default()));
    let sink = stream(&r, &log, None, Duration::from_secs(1));
    for action in ["a.one", "a.two", "a.three"] {
        entry(&pool, action).await;
    }
    let pass = relay_once(&pool, sink.as_ref(), None).await.expect("pass");
    assert_eq!((pass.delivered, pass.failed, pass.pending), (0, 1, 3));
    assert_eq!(bodies(&r).len(), 1, "one attempt, not one for each entry");
    assert_eq!(
        log.0.lock().expect("lock").len(),
        3,
        "the log does not wait"
    );
    // Put off again and again: still one attempt each, with the reason.
    for _ in 0..3 {
        due_now(&pool).await;
        relay_once(&pool, sink.as_ref(), None).await.expect("pass");
    }
    assert_eq!(bodies(&r).len(), 1);
    let waiting: Vec<(i32, String, bool)> = sqlx::query_as(
        "SELECT attempts, last_error, next_attempt_at > now() + interval '25 s' FROM outbox ORDER BY id",
    )
    .fetch_all(&pool)
    .await
    .expect("rows");
    let put_off = "waits for the collector, which did not take an entry".to_owned();
    assert_eq!(waiting, vec![(1, put_off, true); 3]);

    // It is back, and the time to wait has passed.
    r.status.store(200, Ordering::Relaxed);
    due_now(&pool).await;
    tokio::time::sleep(Duration::from_millis(1100)).await;
    let pass = relay_once(&pool, sink.as_ref(), None).await.expect("pass");
    assert_eq!((pass.delivered, pass.pending), (3, 0));
    let actions: Vec<_> = bodies(&r).iter().map(|b| b["action"].clone()).collect();
    assert_eq!(actions, ["a.one", "a.one", "a.two", "a.three"]);
    assert_eq!(
        log.0.lock().expect("lock").len(),
        3,
        "the log has each entry once"
    );
}

#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn an_entry_the_collector_refuses_does_not_hold_back_the_others(pool: Pool) {
    let r = receiver(200).await;
    entry(&pool, "a.one").await;
    entry(&pool, "a.two").await;
    // What is about one entry, and what would meet them all.
    for (status, attempts) in [
        (400, 2),
        (413, 2),
        (422, 2),
        (302, 1),
        (401, 1),
        (403, 1),
        (404, 1),
        (429, 1),
        (500, 1),
    ] {
        r.status.store(status, Ordering::Relaxed);
        r.seen.lock().expect("lock").clear();
        due_now(&pool).await;
        let sink = stream(&r, &Arc::new(Log::default()), None, REST);
        let pass = relay_once(&pool, sink.as_ref(), None).await.expect("pass");
        assert_eq!(
            (pass.delivered, pass.failed, pass.pending),
            (0, attempts, 2),
            "{status}"
        );
        assert_eq!(bodies(&r).len(), attempts, "{status}");
    }
}

/// Nobody listens there. Alerts still leave, and first.
#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn alerts_leave_while_the_collector_is_gone(pool: Pool) {
    let log = Arc::new(Log::default());
    let sink = AuditStream::configured(
        settings("http://127.0.0.1:1/", None),
        Some(log.clone()),
        reqwest::Client::builder(),
        REST,
    )
    .expect("settings")
    .expect("a sink");
    entry(&pool, "a.one").await;
    entry(&pool, "a.two").await;
    let alert = outbox::enqueue(&pool, apelora_persistence::alerts::ALERT_TOPIC, &json!({}))
        .await
        .expect("alert");
    let pass = relay_once(&pool, sink.as_ref(), None).await.expect("pass");
    assert_eq!((pass.delivered, pass.failed, pass.pending), (1, 1, 2));
    let logged = log.0.lock().expect("lock").clone();
    assert_eq!((logged.first(), logged.len()), (Some(&alert), 3));
}
