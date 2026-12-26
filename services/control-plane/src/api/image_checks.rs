// SPDX-License-Identifier: AGPL-3.0-only
//! Asks registries whether the tags of the images that run have a newer build (ADR 0034), so that
//! somebody is told while the design is closed. It only tells: an image changes when a person
//! deploys. Each check is taken in the database first, so several control planes share the work.

use std::collections::HashMap;
use std::time::Duration;

use apelora_domain::images::{Coverage, normalise};
use apelora_persistence::image_checks::{self as db, Due};
use apelora_persistence::registry_accounts;
use serde::Serialize;
use tokio::time::MissedTickBehavior;
use utoipa::ToSchema;
use uuid::Uuid;

use super::admin::rfc3339;
use super::{ApiError, AppState, Auth};

/// How often each image is asked about, in hours; `0` turns the check off.
pub const HOURS: &str = "APELORA_IMAGE_CHECK_HOURS";
const DEFAULT_HOURS: u32 = 24;
/// How often due checks are looked for, and how many are done each time: a few registries are
/// asked at an even pace, never all at once.
const LOOK_EVERY: Duration = Duration::from_secs(300);
const AT_A_TIME: i64 = 20;
/// The wait after a check without an answer.
const RETRY: Duration = Duration::from_secs(6 * 3600);

/// `APELORA_IMAGE_CHECK_HOURS`: 1 to 720, or 0; `None` when it is off.
pub fn every_from_env(get: impl Fn(&str) -> Option<String>) -> Result<Option<Duration>, String> {
    let hours = match get(HOURS)
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
    {
        None => DEFAULT_HOURS,
        Some(v) => v
            .parse()
            .ok()
            .filter(|h| *h <= 720)
            .ok_or_else(|| format!("{HOURS}={v:?}: use 0 (off) or 1 to 720 hours"))?,
    };
    Ok((hours > 0).then(|| Duration::from_secs(u64::from(hours) * 3600)))
}

/// What a registry says about an image that runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "kebab-case")]
pub enum ImageNews {
    /// What runs is the build the tag has.
    Newest,
    /// The tag has another build by now.
    Newer,
    /// The registry has not answered yet: `problem` says why.
    NotChecked,
}

/// An image of your own that runs, and whether its tag has a newer build. Checked once a day
/// unless `APELORA_IMAGE_CHECK_HOURS` says otherwise.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ImageStatus {
    /// The modules that run it.
    pub modules: Vec<String>,
    /// The image with the tag it was looked up by, for example `ghcr.io/acme/shop:1.4`.
    pub image: String,
    pub state: ImageNews,
    /// Since when a newer build is known (RFC 3339); absent when there is none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub newer_since: Option<String>,
    /// When the registry last answered (RFC 3339); absent when it never did.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checked_at: Option<String>,
    /// Why the last check had no answer; absent when it had one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
}

impl ImageStatus {
    pub(super) fn of(c: db::ImageCheck, modules: Vec<String>) -> Self {
        Self {
            modules,
            image: c.name(),
            state: match (c.newer_since, c.checked_at) {
                (Some(_), _) => ImageNews::Newer,
                (None, Some(_)) => ImageNews::Newest,
                (None, None) => ImageNews::NotChecked,
            },
            newer_since: c.newer_since.map(rfc3339),
            checked_at: c.checked_at.map(rfc3339),
            problem: c.problem,
        }
    }
}

/// Runs the check until the process ends. Without a database there is nothing to check.
pub async fn run(state: AppState, every: Duration) {
    let mut tick = tokio::time::interval(LOOK_EVERY);
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        tick.tick().await;
        if let Err(e) = check_due(&state, every).await {
            tracing::warn!(error = %e.cause(), "the images that run could not be checked for newer builds");
        }
    }
}

/// Checks what is due now; how many were checked.
pub(super) async fn check_due(state: &AppState, every: Duration) -> Result<usize, ApiError> {
    let Auth::Tokens(pool) = &state.auth else {
        return Ok(0);
    };
    db::forget(pool).await?;
    let due = db::take_due(pool, AT_A_TIME).await?;
    // Applications of one organisation that run the same image share the answer.
    let mut had: HashMap<(Uuid, String, String), Result<String, String>> = HashMap::new();
    for d in &due {
        let image = format!(
            "{}:{}",
            d.deployed.split('@').next().unwrap_or_default(),
            d.tag
        );
        let key = (d.organization_id, d.server.clone(), image.clone());
        let answer = match had.get(&key) {
            Some(a) => a.clone(),
            None => {
                let a = ask(state, pool, d, &image).await.map_err(|e| {
                    tracing::info!(application = %d.application, registry = %d.server, %image, error = %e.cause(), "a registry did not say whether an image has a newer build");
                    e.message().to_owned()
                });
                had.insert(key, a.clone());
                a
            }
        };
        let next = if answer.is_ok() {
            every
        } else {
            every.min(RETRY)
        };
        db::record(
            pool,
            d,
            answer.as_deref().map_err(String::as_str),
            next.as_secs_f64(),
        )
        .await?;
    }
    Ok(due.len())
}

/// The digest the tag has now, asked with the account of the application's organisation.
async fn ask(
    state: &AppState,
    pool: &apelora_persistence::Pool,
    d: &Due,
    image: &str,
) -> Result<String, ApiError> {
    let server = normalise(&d.server);
    let stored = match state.image_mirrors.coverage(&server) {
        Coverage::Upstream => {
            registry_accounts::of_organization(pool, d.organization_id, &server).await?
        }
        _ => None,
    };
    let account = match stored {
        None => None,
        Some(s) => Some(s.open(super::secrets::keys(state)?).map_err(|e| {
            tracing::error!(organization = %s.organization, registry = %server, error = %e, "a registry account does not open; set it again");
            super::registry::account_refused()
        })?),
    };
    state
        .registries
        .newest(&server, image, &state.image_mirrors, account.as_ref())
        .await
}

#[cfg(test)]
#[path = "image_checks_tests.rs"]
mod tests;
