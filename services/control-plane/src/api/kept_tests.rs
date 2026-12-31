// SPDX-License-Identifier: AGPL-3.0-only
// The kept readings and the cache control planes share: one reading for many, never an old one
// where a new one is needed, and never worse than reading Incus when the cache fails. The cache
// server is a few lines of its protocol, so it can also hang, refuse and answer nonsense;
// `against_a_real_server` runs the same on a real one.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use apelora_domain::{Instance, InstanceKind, Owner, ProviderMode};
use axum::http::StatusCode;
use serde_json::json;
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader};

use super::super::Pool;
use super::super::manage_tests::{deployed, mock_lab, shop};
use super::*;

const SEC: Duration = Duration::from_secs(1);

fn counting(
    reads: &Arc<AtomicU32>,
    takes: Duration,
) -> impl Future<Output = Result<Inventory, ApiError>> + Send + 'static {
    let reads = reads.clone();
    async move {
        let n = reads.fetch_add(1, Ordering::SeqCst) + 1;
        tokio::time::sleep(takes).await;
        Ok(Inventory::new(
            vec![instance(&format!("read-{n}"))],
            true,
            ProviderMode::Mock,
        ))
    }
}

fn instance(name: &str) -> Instance {
    Instance {
        name: name.into(),
        project: "p".into(),
        kind: InstanceKind::Container,
        status: "Running".into(),
        location: "node-1".into(),
        architecture: "x86_64".into(),
        description: "d".into(),
        managed: true,
        owner: Some(Owner {
            application: "shop".into(),
            module: "web".into(),
            replica: 2,
        }),
        evacuate: Some("stop".into()),
        unreachable: false,
        limits: [("limits.cpu".to_owned(), "2".to_owned())].into(),
        built_from: Some("fingerprint".into()),
        packages: vec!["curl".into()],
        evacuated_from: Some("node-2".into()),
        networks: vec!["net-1".into()],
    }
}

fn name(seen: &Seen<Inventory>) -> &str {
    &seen.value.items[0].name
}

fn readings(keep: Duration, shared: Option<Arc<Shared>>) -> Arc<Readings<Inventory>> {
    Arc::new(Readings::new("instances", keep, shared))
}

#[tokio::test]
async fn a_thousand_who_ask_at_once_cause_one_reading() {
    let (kept, reads) = (readings(60 * SEC, None), Arc::new(AtomicU32::new(0)));
    let mut all = tokio::task::JoinSet::new();
    for _ in 0..1000 {
        let (kept, read) = (kept.clone(), counting(&reads, SEC / 5));
        all.spawn(async move { kept.get("", None, read).await.map(|s| name(&s).to_owned()) });
    }
    for got in all.join_all().await {
        assert_eq!(got.expect("read"), "read-1");
    }
    assert_eq!(reads.load(Ordering::SeqCst), 1);
    let other = kept
        .get("east", None, counting(&reads, Duration::ZERO))
        .await
        .expect("read");
    assert_eq!(name(&other), "read-2", "another sector is another reading");
}

#[tokio::test]
async fn those_who_waited_get_a_reading_slower_than_it_is_kept() {
    // It is out of date the moment the last of them looks: they must not each read again.
    let (kept, reads) = (readings(SEC / 1000, None), Arc::new(AtomicU32::new(0)));
    let mut all = tokio::task::JoinSet::new();
    for _ in 0..50 {
        let (kept, read) = (kept.clone(), counting(&reads, SEC / 2));
        all.spawn(async move { kept.get("", None, read).await.is_ok() });
    }
    assert!(all.join_all().await.into_iter().all(|ok| ok));
    assert!(reads.load(Ordering::SeqCst) <= 2, "{reads:?}");
}

#[tokio::test]
async fn a_reading_goes_on_when_the_one_who_began_it_leaves() {
    let (kept, reads) = (readings(60 * SEC, None), Arc::new(AtomicU32::new(0)));
    let gone = tokio::time::timeout(SEC / 20, kept.get("", None, counting(&reads, SEC / 4))).await;
    assert!(gone.is_err());
    let seen = kept
        .get("", None, counting(&reads, SEC / 4))
        .await
        .expect("read");
    assert_eq!(name(&seen), "read-1");
}

#[tokio::test]
async fn a_page_never_shows_a_reading_from_before_the_change_it_reports() {
    let (kept, reads) = (readings(60 * SEC, None), Arc::new(AtomicU32::new(0)));
    let read = || counting(&reads, Duration::ZERO);
    kept.get("", None, read()).await.expect("read");
    tokio::time::sleep(SEC / 5).await;
    let same = kept.get("", Some(3600 * SEC), read()).await.expect("read");
    assert_eq!(name(&same), "read-1", "changed long before");
    let newer = kept.get("", Some(SEC / 20), read()).await.expect("read");
    assert_eq!(name(&newer), "read-2", "changed since");
    let list = kept.get("", None, read()).await.expect("read");
    assert_eq!(name(&list), "read-2", "everyone gets the newer one");
}

#[tokio::test]
async fn the_reading_before_is_shown_while_a_new_one_is_made_and_not_for_long() {
    let (kept, reads) = (readings(SEC / 2, None), Arc::new(AtomicU32::new(0)));
    kept.get("", None, counting(&reads, Duration::ZERO))
        .await
        .expect("read");
    tokio::time::sleep(SEC * 3 / 5).await;
    let slow = tokio::spawn({
        let (kept, read) = (kept.clone(), counting(&reads, 3 * SEC));
        async move { kept.get("", None, read).await.map(|s| name(&s).to_owned()) }
    });
    tokio::time::sleep(SEC / 10).await;
    let meanwhile = kept
        .get("", None, counting(&reads, Duration::ZERO))
        .await
        .expect("read");
    assert_eq!(name(&meanwhile), "read-1");
    tokio::time::sleep(SEC * 3 / 2).await;
    let later = kept
        .get("", None, counting(&reads, Duration::ZERO))
        .await
        .expect("read");
    assert_eq!(
        name(&later),
        "read-2",
        "by then it is too old: wait for the new one"
    );
    assert_eq!(slow.await.expect("task").expect("read"), "read-2");
}

#[tokio::test]
async fn a_failure_is_told_to_those_who_waited_and_tried_again_soon() {
    let (kept, reads) = (readings(60 * SEC, None), Arc::new(AtomicU32::new(0)));
    let failing = || {
        let reads = reads.clone();
        async move {
            reads.fetch_add(1, Ordering::SeqCst);
            tokio::time::sleep(SEC / 5).await;
            Err(ApiError::new(
                StatusCode::BAD_GATEWAY,
                "incus_unreachable",
                "away",
            ))
        }
    };
    let mut all = tokio::task::JoinSet::new();
    for _ in 0..100 {
        let (kept, read) = (kept.clone(), failing());
        all.spawn(async move { kept.get("", None, read).await.err().map(|e| e.code()) });
    }
    assert!(
        all.join_all()
            .await
            .iter()
            .all(|c| *c == Some("incus_unreachable"))
    );
    assert_eq!(reads.load(Ordering::SeqCst), 1);
    tokio::time::sleep(FAILURE + SEC / 10).await;
    let seen = kept
        .get("", None, counting(&reads, Duration::ZERO))
        .await
        .expect("back");
    assert_eq!(name(&seen), "read-2");
}

#[test]
fn a_shared_instance_keeps_what_its_api_form_leaves_out() {
    let one = Inventory::new(vec![instance("a")], false, ProviderMode::Incus);
    let back = <Inventory as Wire>::read(&one.write().expect("written")).expect("read");
    assert_eq!(back.items, one.items);
    assert!(!back.complete && back.mode == ProviderMode::Incus);
    assert_eq!(back.of("shop").len(), 1);
    assert!(<Inventory as Wire>::read(b"[]").is_none());
}

#[test]
fn how_long_is_a_whole_number_of_seconds_up_to_a_minute() {
    let of = |v: Option<&str>| inventory_from_env(|_| v.map(str::to_owned));
    assert_eq!(of(None), Ok(2 * SEC));
    assert_eq!(of(Some(" ")), Ok(2 * SEC));
    assert_eq!(of(Some("0")), Ok(Duration::ZERO));
    assert_eq!(of(Some("60")), Ok(60 * SEC));
    for wrong in ["61", "-1", "2.5", "two"] {
        assert!(of(Some(wrong)).is_err(), "{wrong}");
    }
}

// ---- the shared cache --------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq)]
enum Mood {
    Fine,
    Silent,
    Nonsense,
}

/// `GET`, `PTTL`, `SET … [NX] PX` and `DEL`, as much of the protocol as the cache uses.
#[derive(Clone)]
struct Server {
    port: u16,
    mood: Arc<Mutex<Mood>>,
    asked: Arc<AtomicU32>,
}

type Values = Arc<Mutex<HashMap<Vec<u8>, (Vec<u8>, Instant)>>>;

async fn request(r: &mut BufReader<tokio::net::tcp::OwnedReadHalf>) -> Option<Vec<Vec<u8>>> {
    async fn number(r: &mut BufReader<tokio::net::tcp::OwnedReadHalf>) -> Option<usize> {
        let mut line = String::new();
        r.read_line(&mut line).await.ok()?;
        line.trim_end().get(1..)?.parse().ok()
    }
    let mut parts = Vec::new();
    for _ in 0..number(r).await? {
        let mut part = vec![0; number(r).await? + 2];
        r.read_exact(&mut part).await.ok()?;
        part.truncate(part.len() - 2);
        parts.push(part);
    }
    Some(parts)
}

fn answer(values: &Values, parts: &[Vec<u8>]) -> Vec<u8> {
    let mut values = values.lock().expect("values");
    let now = Instant::now();
    values.retain(|_, (_, until)| *until > now);
    match parts[0].to_ascii_uppercase().as_slice() {
        b"GET" => match values.get(&parts[1]) {
            Some((v, _)) => [format!("${}\r\n", v.len()).as_bytes(), v, b"\r\n"].concat(),
            None => b"$-1\r\n".to_vec(),
        },
        b"PTTL" => {
            let left = values
                .get(&parts[1])
                .map_or(-2, |(_, u)| (*u - now).as_millis() as i64);
            format!(":{left}\r\n").into_bytes()
        }
        b"SET" => {
            if parts.contains(&b"NX".to_vec()) && values.contains_key(&parts[1]) {
                return b"$-1\r\n".to_vec();
            }
            let ms: u64 = String::from_utf8_lossy(parts.last().expect("px"))
                .parse()
                .expect("ms");
            values.insert(
                parts[1].clone(),
                (parts[2].clone(), now + Duration::from_millis(ms)),
            );
            b"+OK\r\n".to_vec()
        }
        b"DEL" => format!(":{}\r\n", u8::from(values.remove(&parts[1]).is_some())).into_bytes(),
        _ => b"+OK\r\n".to_vec(),
    }
}

async fn server() -> Server {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let s = Server {
        port: listener.local_addr().expect("address").port(),
        mood: Arc::new(Mutex::new(Mood::Fine)),
        asked: Arc::default(),
    };
    let (values, me) = (Values::default(), s.clone());
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let (values, me) = (values.clone(), me.clone());
            tokio::spawn(async move {
                let (read, mut write) = stream.into_split();
                let mut read = BufReader::new(read);
                while let Some(parts) = request(&mut read).await {
                    me.asked.fetch_add(1, Ordering::SeqCst);
                    let mood = *me.mood.lock().expect("mood");
                    let reply = match mood {
                        Mood::Fine => answer(&values, &parts),
                        Mood::Silent => continue,
                        Mood::Nonsense if parts[0] == b"GET" => b"$7\r\nwhat\n{}\r\n".to_vec(),
                        Mood::Nonsense => answer(&values, &parts),
                    };
                    if write.write_all(&reply).await.is_err() {
                        return;
                    }
                }
            });
        }
    });
    s
}

impl Server {
    fn url(&self) -> String {
        format!("redis://127.0.0.1:{}", self.port)
    }
    fn is(&self, mood: Mood) {
        *self.mood.lock().expect("mood") = mood;
    }
}

fn plane(url: &str, scope: &str, keep: Duration) -> Arc<Readings<Inventory>> {
    readings(
        keep,
        Some(Arc::new(Shared::open(url, &[scope]).expect("url"))),
    )
}

async fn control_planes_read_once_between_them(url: &str, scope: &str) {
    let reads = Arc::new(AtomicU32::new(0));
    let planes: Vec<_> = (0..4).map(|_| plane(url, scope, 5 * SEC)).collect();
    let mut all = tokio::task::JoinSet::new();
    for i in 0..200 {
        let (kept, read) = (planes[i % 4].clone(), counting(&reads, SEC / 2));
        all.spawn(async move { kept.get("", None, read).await.map(|s| name(&s).to_owned()) });
    }
    for got in all.join_all().await {
        assert_eq!(got.expect("read"), "read-1");
    }
    assert_eq!(reads.load(Ordering::SeqCst), 1);

    // A page that must show a change reads again, and the others then get that one.
    tokio::time::sleep(SEC / 5).await;
    let changed = Some(SEC / 20);
    let newer = planes[1]
        .get("", changed, counting(&reads, Duration::ZERO))
        .await
        .expect("read");
    assert_eq!(name(&newer), "read-2");
    let fresh = plane(url, scope, 5 * SEC);
    let seen = fresh
        .get("", None, counting(&reads, Duration::ZERO))
        .await
        .expect("read");
    assert_eq!(name(&seen), "read-2");
    assert_eq!(seen.value.items[0].packages, ["curl"]);

    let stranger = plane(url, &format!("{scope}-other"), 5 * SEC);
    let own = stranger
        .get("", None, counting(&reads, Duration::ZERO))
        .await
        .expect("read");
    assert_eq!(name(&own), "read-3", "another installation never sees them");
}

#[tokio::test]
async fn several_control_planes_read_once_between_them() {
    let s = server().await;
    control_planes_read_once_between_them(&s.url(), "a").await;
}

/// `scripts/ci/shared-cache.sh` starts one, with and without TLS, and runs this.
#[tokio::test]
#[ignore = "needs a cache server"]
async fn against_a_real_server() {
    let bundle = apelora_tls::Bundle::from_env(|k| std::env::var(k).ok()).expect("bundle");
    apelora_tls::install(bundle);
    let url = std::env::var("APELORA_TEST_CACHE_URL").expect("APELORA_TEST_CACHE_URL");
    control_planes_read_once_between_them(&url, &uuid::Uuid::new_v4().to_string()).await;
}

#[tokio::test]
async fn a_cache_that_is_away_silent_or_wrong_only_costs_a_moment() {
    let s = server().await;
    let nowhere = "redis://127.0.0.1:1".to_owned();
    for (mood, url) in [
        (Mood::Silent, s.url()),
        (Mood::Nonsense, s.url()),
        (Mood::Fine, nowhere),
    ] {
        s.is(mood);
        let reads = Arc::new(AtomicU32::new(0));
        let kept = plane(&url, "b", SEC / 100);
        let began = Instant::now();
        for n in 1..=5 {
            let seen = kept
                .get("", None, counting(&reads, Duration::ZERO))
                .await
                .expect("read");
            assert_eq!(name(&seen), format!("read-{n}"));
            tokio::time::sleep(SEC / 50).await;
        }
        // One wait for an answer, then it is left alone.
        assert!(began.elapsed() < 4 * SEC, "{:?}", began.elapsed());
    }
}

#[test]
fn a_cache_elsewhere_needs_a_checked_certificate() {
    let open = |url: &str| Shared::open(url, &[]).map(|_| ());
    let _runtime = tokio::runtime::Runtime::new().expect("runtime");
    let _in = _runtime.enter();
    for fine in [
        "redis://127.0.0.1:6379",
        "redis://localhost",
        "redis://[::1]:6379/2",
        "rediss://:secret@cache.internal:6379/1",
    ] {
        assert_eq!(open(fine), Ok(()), "{fine}");
    }
    for wrong in [
        "redis://:hunter2@cache.internal:6379",
        "redis://:hunter2@10.0.0.7",
        "redis://127.0.0.1.example.com",
        "rediss://:hunter2@cache.internal/#insecure",
        "http://:hunter2@127.0.0.1",
        "hunter2",
    ] {
        let said = open(wrong).expect_err(wrong);
        assert!(
            said.contains("APELORA_CACHE_URL") && !said.contains("hunter2"),
            "{said}"
        );
    }
}

// ---- through the API ---------------------------------------------------------------------------

#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn pages_show_the_kept_reading_and_changes_are_decided_on_what_runs_now(pool: Pool) {
    let (mut l, mock) = mock_lab(pool);
    l.state = l.state.clone().with_kept(Kept::new(60 * SEC, None));
    let s = shop(&l).await;
    deployed(&l, &s).await;
    let list = async || {
        let (st, b) = l.req("GET", "/api/v1/applications", &s.owner, None).await;
        assert_eq!(st, StatusCode::OK, "{b}");
        (
            b["items"][0]["deployment"]["status"].clone(),
            b["observedAt"].clone(),
        )
    };
    // The list may have been read before the deployment finished: the application's page, which
    // reports the finished jobs, reads again and the list then has it too.
    let (st, page) = l
        .req("GET", "/api/v1/applications/shop", &s.owner, None)
        .await;
    assert_eq!(st, StatusCode::OK, "{page}");
    assert_eq!(page["application"]["deployment"]["status"], "running");
    let before = list().await;
    assert_eq!(before.0, "running");

    mock.instances.lock().expect("lock").clear();
    assert_eq!(
        list().await,
        before,
        "the same reading, with the time it was made"
    );
    let module = |id: &str| {
        json!({ "module": id, "availability": "stateless", "spec": { "project": "ignored", "name": "ignored", "kind": "container",
        "start": true, "source": { "protocol": "oci", "server": "https://registry.example", "alias": "nginx:1.29" } } })
    };
    let body =
        json!({ "project": "acme-prod-live", "document": {}, "modules": [module("web-01")] });
    let (st, plan) = l
        .req(
            "POST",
            "/api/v1/applications/shop/plan",
            &s.owner,
            Some(body),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{plan}");
    assert_eq!(
        plan["items"][0]["action"], "create",
        "the plan sees that nothing runs: {plan}"
    );
}

#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn an_application_that_runs_again_is_not_archived_on_an_old_reading(pool: Pool) {
    let (mut l, mock) = mock_lab(pool);
    let s = shop(&l).await;
    deployed(&l, &s).await;
    let all_are = |status: &str| {
        for i in mock.instances.lock().expect("lock").iter_mut() {
            i.instance.status = status.into();
        }
    };
    l.state = l.state.clone().with_kept(Kept::new(60 * SEC, None));
    let shown = async || {
        let (_, b) = l.req("GET", "/api/v1/applications", &s.owner, None).await;
        b["items"][0]["deployment"]["status"].clone()
    };
    all_are("Stopped");
    assert_eq!(shown().await, "stopped");
    all_are("Running");
    assert_eq!(
        shown().await,
        "stopped",
        "the page may be behind for a moment"
    );
    let archive = async || {
        l.req("POST", "/api/v1/applications/shop/archive", &s.owner, None)
            .await
            .0
    };
    assert_eq!(archive().await, StatusCode::CONFLICT);
    all_are("Stopped");
    assert_ne!(archive().await, StatusCode::CONFLICT);
}
