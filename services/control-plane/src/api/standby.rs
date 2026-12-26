// SPDX-License-Identifier: AGPL-3.0-only
//! While changes are held up by the database's standby (`apelora_persistence::standby`), a
//! request that changes something is refused at once instead of waiting without end with a
//! database connection in its hand, and every other request reads through the reserve.

use std::sync::Arc;

use apelora_persistence::standby::Standby;
use axum::extract::{Request, State};
use axum::http::{Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::{Router, middleware};

use super::{ApiError, AppState, Auth};

/// Seconds a refused client waits before it tries again.
const TRY_AGAIN: u64 = 5;

/// `routes` with the pool, and with the reserve while changes are held up.
pub(super) fn router(state: AppState, routes: impl Fn(AppState) -> Router) -> Router {
    let Some(standby) = state.standby.clone() else {
        return routes(state);
    };
    let reading = routes(AppState {
        auth: Auth::Tokens(standby.reserve().clone()),
        ..state.clone()
    });
    let choose = middleware::from_fn_with_state((standby, reading), choose);
    Router::new().fallback_service(tower::Layer::layer(&choose, routes(state)))
}

async fn choose(
    State((standby, mut reading)): State<(Arc<Standby>, Router)>,
    req: Request,
    next: Next,
) -> Response {
    if standby.held_up().is_none() {
        return next.run(req).await;
    }
    match tower::Service::call(&mut reading, req).await {
        Ok(response) => response,
        Err(never) => match never {},
    }
}

/// Refuses what changes something while changes are held up. A terminal session is a change: it
/// is recorded before it opens.
pub(super) async fn refuse_changes(
    State(state): State<AppState>,
    req: Request,
    next: Next,
) -> Response {
    let reads = matches!(*req.method(), Method::GET | Method::HEAD | Method::OPTIONS)
        && !req.headers().contains_key(header::UPGRADE);
    match state.standby.as_ref().and_then(|s| s.held_up()) {
        Some(why) if !reads => ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "changes_wait",
            format!("{why}, so Apelora takes no changes and no sign-ins now. This request changed nothing. Try again when the standby is back."),
        )
        .with_retry_after(TRY_AGAIN)
        .into_response(),
        _ => next.run(req).await,
    }
}

/// Watches for as long as the process runs, and says in the log and as a metric when changes
/// begin to be held up and when they go on.
pub async fn watch(standby: Arc<Standby>) {
    apelora_metrics::DB_CHANGES_HELD.set(&[], 0.0);
    standby
        .watch(|held_up| {
            apelora_metrics::DB_CHANGES_HELD.set(&[], f64::from(u8::from(held_up.is_some())));
            match held_up {
                Some(why) => {
                    tracing::error!("changes are refused until the standby is back: {why}")
                }
                None => {
                    tracing::info!("the database's standby confirms changes again: changes go on")
                }
            }
        })
        .await;
}
