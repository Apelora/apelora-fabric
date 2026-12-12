// SPDX-License-Identifier: AGPL-3.0-only
//! The worker's metrics listener: `GET /metrics` (text exposition format, OpenMetrics on
//! request), `GET /healthz` (the process is alive) and `GET /readyz` (the database answers and
//! the worker is not stopping), and nothing else. It binds to
//! `127.0.0.1:9471` unless `APELORA_WORKER_METRICS_ADDR` says otherwise (`off` turns it off).
//! It has no authentication, so it belongs on loopback or a management network; see
//! `docs/architecture/MONITORING.md`.
//!
//! The job loop, the supervisor and the storage schedule record their own families; this module
//! adds the connection pool, sampled when a collector scrapes (at most every 15 s).

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use apelora_metrics as m;
use apelora_persistence::Pool;
use axum::Router;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;

const POOL_EVERY: Duration = Duration::from_secs(15);

/// Where to listen: the setting, the default, or `None` when turned off.
pub fn listen_addr(get: impl Fn(&str) -> Option<String>) -> Result<Option<SocketAddr>, String> {
    let v = get("APELORA_WORKER_METRICS_ADDR")
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| m::WORKER_METRICS_DEFAULT_ADDR.to_owned());
    if v == "off" {
        return Ok(None);
    }
    v.parse::<SocketAddr>()
        .map(Some)
        .map_err(|e| format!("APELORA_WORKER_METRICS_ADDR={v:?}: {e}"))
}

/// Set once the worker has been asked to stop ([`begin_stopping`]): `/readyz` answers 503 from
/// then on. One worker runs per process.
static STOPPING: AtomicBool = AtomicBool::new(false);

/// The worker was asked to stop: `/readyz` is not ready any more.
pub fn begin_stopping() {
    STOPPING.store(true, Ordering::Release);
}

#[derive(Clone)]
struct Listener {
    pool: Option<Pool>,
    sampled: Arc<tokio::sync::Mutex<Option<Instant>>>,
    /// The database is asked at most every 2 s, however often `/readyz` is.
    database: Arc<apelora_persistence::monitoring::DatabaseProbe>,
    unreachable: Arc<apelora_telemetry::Episode>,
    stopping: &'static AtomicBool,
    /// This worker's plane (ADR 0027): not ready while it is stopped.
    plane: Option<Arc<crate::plane::Plane>>,
}

async fn sample_pool(l: &Listener) {
    let Some(pool) = &l.pool else { return };
    let mut last = l.sampled.lock().await;
    if last.is_some_and(|t| t.elapsed() < POOL_EVERY) {
        return;
    }
    *last = Some(Instant::now());
    let s = apelora_persistence::monitoring::pool_sample(pool, Duration::from_secs(2)).await;
    m::DB_CONNECTIONS.replace([
        (vec!["in_use"], f64::from(s.in_use)),
        (vec!["idle"], f64::from(s.idle)),
        (vec!["max"], f64::from(s.max)),
    ]);
    match s.acquire_secs {
        Some(secs) => {
            m::DB_ACQUIRE.observe(&[], secs);
            m::DB_UP.set(&[], 1.0);
        }
        None => m::DB_UP.set(&[], 0.0),
    }
}

async fn metrics(State(l): State<Listener>, headers: HeaderMap) -> Response {
    sample_pool(&l).await;
    let om = m::wants_openmetrics(headers.get(header::ACCEPT).and_then(|v| v.to_str().ok()));
    (
        StatusCode::OK,
        [
            (
                header::CONTENT_TYPE,
                if om {
                    m::OPENMETRICS_CONTENT_TYPE
                } else {
                    m::TEXT_CONTENT_TYPE
                },
            ),
            (header::CACHE_CONTROL, "no-store"),
        ],
        m::render(om),
    )
        .into_response()
}

/// `/readyz`: 200 `{"status":"ready"}`, or 503 with the error body the API uses
/// (`not_ready`) and a short reason. The database's error goes to the log once per episode.
async fn ready(State(l): State<Listener>) -> Response {
    let json = |status: StatusCode, body: serde_json::Value| {
        (
            status,
            [
                (header::CONTENT_TYPE, "application/json"),
                (header::CACHE_CONTROL, "no-store"),
            ],
            body.to_string(),
        )
            .into_response()
    };
    let not_ready = |message: &str| {
        json(
            StatusCode::SERVICE_UNAVAILABLE,
            serde_json::json!({ "error": { "code": "not_ready", "message": message } }),
        )
    };
    if l.stopping.load(Ordering::Acquire) {
        return not_ready("the worker is stopping");
    }
    if let Some(why) = l.plane.as_ref().and_then(|p| p.stopped()) {
        return not_ready(&format!(
            "this worker changes nothing: its plane is not the one recorded in Incus ({why})"
        ));
    }
    let Some(pool) = &l.pool else {
        return not_ready("the worker has no database");
    };
    match l.database.check(pool).await {
        Ok(()) => {
            if l.unreachable.ends() {
                tracing::info!("readiness: the database answers again; ready");
            }
            json(StatusCode::OK, serde_json::json!({ "status": "ready" }))
        }
        Err(e) => {
            if l.unreachable.begins() {
                tracing::warn!(error = %e, "readiness: the database does not answer; not ready");
            } else {
                tracing::debug!(error = %e, "readiness: the database still does not answer");
            }
            not_ready("the database does not answer")
        }
    }
}

/// The listener's routes. `pool` is sampled for the pool families when given; with `plane`,
/// `/readyz` is not ready while the plane is stopped.
pub fn router(pool: Option<Pool>, plane: Option<Arc<crate::plane::Plane>>) -> Router {
    router_with(pool, &STOPPING, plane)
}

/// [`router`] with its own stop flag (tests).
fn router_with(
    pool: Option<Pool>,
    stopping: &'static AtomicBool,
    plane: Option<Arc<crate::plane::Plane>>,
) -> Router {
    Router::new()
        .route("/metrics", get(metrics))
        .route("/healthz", get(|| async { "ok\n" }))
        .route("/readyz", get(ready))
        .with_state(Listener {
            pool,
            sampled: Arc::default(),
            database: Arc::default(),
            unreachable: Arc::default(),
            stopping,
            plane,
        })
}

/// Serves the listener until the task is dropped.
pub async fn serve(
    listener: tokio::net::TcpListener,
    pool: Option<Pool>,
    plane: Option<Arc<crate::plane::Plane>>,
) {
    if let Err(e) = axum::serve(listener, router(pool, plane)).await {
        tracing::error!(error = %e, "metrics listener stopped");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_address_defaults_to_loopback_and_can_be_turned_off() {
        let none = |_: &str| None;
        let a = listen_addr(none).expect("default").expect("on");
        assert!(a.ip().is_loopback());
        assert_eq!(a.to_string(), m::WORKER_METRICS_DEFAULT_ADDR);
        let off = |_: &str| Some("off".to_owned());
        assert_eq!(listen_addr(off), Ok(None));
        let bad = |_: &str| Some("0.0.0.0".to_owned());
        assert!(listen_addr(bad).is_err());
    }

    async fn get_text(addr: SocketAddr, path: &str) -> (u16, String) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut s = tokio::net::TcpStream::connect(addr).await.expect("connect");
        s.write_all(
            format!("GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
                .as_bytes(),
        )
        .await
        .expect("write");
        let mut out = String::new();
        s.read_to_string(&mut out).await.expect("read");
        let status = out
            .split_whitespace()
            .nth(1)
            .and_then(|c| c.parse().ok())
            .unwrap_or(0);
        (status, out)
    }

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn the_listener_serves_metrics_and_liveness_only(pool: Pool) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        tokio::spawn(serve(listener, Some(pool.clone()), None));
        // A job through the real loop, so the job families have a sample.
        apelora_persistence::enqueue_job(&pool, "noop", None, &serde_json::json!({}), None)
            .await
            .expect("enqueue");
        let provider =
            apelora_incus_adapter::Provider::Mock(apelora_incus_adapter::MockIncus::default());
        assert!(
            crate::run_once(&pool, &provider, "metrics-test")
                .await
                .expect("run")
        );
        // An audit row's message through the relay, so the outbox families have samples.
        apelora_persistence::audit(&pool, "test", "test.event", "t", &serde_json::json!({}))
            .await
            .expect("audit");
        crate::outbox::relay_once(&pool, &crate::outbox::LogSink, None)
            .await
            .expect("relay");
        let (status, body) = get_text(addr, "/metrics").await;
        assert_eq!(status, 200);
        assert!(
            body.contains("apelora_outbox_deliveries_total{region=\"default\",site=\"default\",sector=\"default\",topic=\"audit.recorded\",outcome=\"delivered\"}"),
            "{body}"
        );
        for family in [
            "apelora_outbox_pending{",
            "apelora_outbox_oldest_pending_age_seconds{",
            "apelora_outbox_failing{",
        ] {
            assert!(body.contains(family), "{family}: {body}");
        }
        assert!(
            body.contains("content-type: text/plain; version=0.0.4"),
            "{body}"
        );
        assert!(
            body.contains("apelora_worker_job_attempts_total{region=\"default\",site=\"default\",sector=\"default\",kind=\"noop\",outcome=\"succeeded\"}"),
            "{body}"
        );
        assert!(body.contains("apelora_db_pool_connections{"), "{body}");
        assert!(
            body.contains(
                "apelora_db_up{region=\"default\",site=\"default\",sector=\"default\"} 1"
            ),
            "{body}"
        );
        let (status, body) = get_text(addr, "/healthz").await;
        assert_eq!((status, body.ends_with("ok\n")), (200, true));
        assert_eq!(get_text(addr, "/api/v1/jobs").await.0, 404);
    }

    async fn listen(router: Router) -> SocketAddr {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        tokio::spawn(async move { axum::serve(listener, router).await });
        addr
    }

    /// `/readyz`: ready while the database answers and the worker is not stopping; otherwise 503
    /// with a short reason and no error text, while `/healthz` keeps saying the process is alive.
    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn readiness_needs_the_database_and_ends_when_the_worker_stops(pool: Pool) {
        let stopping: &'static AtomicBool = Box::leak(Box::new(AtomicBool::new(false)));
        let addr = listen(router_with(Some(pool.clone()), stopping, None)).await;
        let (status, body) = get_text(addr, "/readyz").await;
        assert_eq!(status, 200, "{body}");
        assert!(body.ends_with(r#"{"status":"ready"}"#), "{body}");
        assert!(body.contains("application/json"), "{body}");
        stopping.store(true, Ordering::Release);
        let (status, body) = get_text(addr, "/readyz").await;
        assert_eq!(status, 503);
        assert!(
            body.ends_with(r#"{"error":{"code":"not_ready","message":"the worker is stopping"}}"#),
            "{body}"
        );
        assert_eq!(get_text(addr, "/healthz").await.0, 200);

        let fresh: &'static AtomicBool = Box::leak(Box::new(AtomicBool::new(false)));
        pool.close().await;
        let addr = listen(router_with(Some(pool), fresh, None)).await;
        let (status, body) = get_text(addr, "/readyz").await;
        assert_eq!(status, 503);
        assert!(
            body.ends_with(
                r#"{"error":{"code":"not_ready","message":"the database does not answer"}}"#
            ),
            "{body}"
        );
    }

    /// ADR 0027: `/readyz` is not ready while the worker's plane is stopped, and says why; it
    /// is ready again once the plane is the one recorded.
    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn readiness_ends_while_the_plane_is_stopped(pool: Pool) {
        let mock = apelora_incus_adapter::MockIncus::default();
        let plane = crate::plane::Plane::new(
            pool.clone(),
            "w".into(),
            apelora_incus_adapter::Provider::Mock(mock.clone()),
            "apelora".into(),
            crate::plane::TIMING,
        );
        let other = std::collections::BTreeMap::from([
            (
                apelora_incus_adapter::plane::PLANE_ID_KEY.to_owned(),
                "8d3f0f53-6a0e-4c43-9f43-3b0f3b6a1b11".to_owned(),
            ),
            (
                apelora_incus_adapter::plane::PLANE_EPOCH_KEY.to_owned(),
                "1".to_owned(),
            ),
        ]);
        mock.put_plane_config("apelora", other);
        plane.check_all().await;
        let stopping: &'static AtomicBool = Box::leak(Box::new(AtomicBool::new(false)));
        let addr = listen(router_with(
            Some(pool.clone()),
            stopping,
            Some(plane.clone()),
        ))
        .await;
        let (status, body) = get_text(addr, "/readyz").await;
        assert_eq!(status, 503, "{body}");
        assert!(
            body.contains("its plane is not the one recorded in Incus (another Apelora plane"),
            "{body}"
        );
        mock.put_plane_config("apelora", std::collections::BTreeMap::new());
        let me = apelora_persistence::plane::get(&pool).await.expect("plane");
        mock.put_plane_config(
            "apelora",
            std::collections::BTreeMap::from([
                (
                    apelora_incus_adapter::plane::PLANE_ID_KEY.to_owned(),
                    me.id.to_string(),
                ),
                (
                    apelora_incus_adapter::plane::PLANE_EPOCH_KEY.to_owned(),
                    me.epoch.to_string(),
                ),
            ]),
        );
        plane.check_all().await;
        assert_eq!(get_text(addr, "/readyz").await.0, 200);
    }
}
