// SPDX-License-Identifier: AGPL-3.0-only
//! Sign-in configured in the Fabric Console: the OpenID Connect identity providers whose tokens
//! this control plane accepts, whether API tokens are accepted, and whether local accounts
//! (username and password, see `sessions_auth`) are.
//!
//! Providers set by environment variables (`APELORA_OIDC_*`) keep working and are shown
//! read-only; providers saved here are added to them and applied without a restart: every save
//! reloads the verifiers. A token is checked by the provider that issued it (`iss`). Changing
//! these settings needs `platform.security.manage` and is audited. Guards stop an administrator
//! from locking everyone out: API tokens, the last answering provider and local accounts are
//! not turned off unless another way in remains (an answering provider, API tokens, or local
//! accounts that are on with at least one account set up), and not by someone signed in that way.

use super::extract::Query;
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::extract::Path;
use apelora_identity::{OidcConfig, Verifier, discover, secure_url};
use apelora_persistence::auth_settings::{self as db, ProviderFields, ProviderRecord};
use axum::extract::State;
use axum::extract::rejection::JsonRejection;
use axum::http::{HeaderMap, StatusCode};
use axum::{Extension, Json};
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa::ToSchema;
use uuid::Uuid;

use super::authz::{allow_platform, audit_as, guard};
use super::deploy::{bad_request, store};
use super::{ApiError, AppState, ErrorBody, OidcSignIn, Principal};

/// The saved key for "API tokens are accepted".
pub(super) const API_TOKENS: &str = "auth.api_tokens";

/// A provider saved in the Console, with its verifier (none until it answered once).
#[derive(Clone)]
pub struct RuntimeProvider {
    pub record: ProviderRecord,
    pub verifier: Option<Arc<Verifier>>,
    /// Why it did not answer when it was last asked. One that answered before keeps its verifier:
    /// tokens are checked with the keys read then.
    pub error: Option<String>,
    /// When it was last asked.
    pub asked: Option<Instant>,
}

impl RuntimeProvider {
    /// Enabled, and it answered when it was last asked.
    pub(super) fn answers(&self) -> bool {
        self.record.enabled && self.verifier.is_some() && self.error.is_none()
    }
}

/// Whether to ask a provider (again).
fn due(asked: Option<Instant>, failed: bool) -> bool {
    let after = if failed { RETRY_AFTER } else { ASK_EVERY };
    asked.is_none_or(|t| t.elapsed() >= after)
}

/// What the stored settings say right now; the environment's settings are applied on top.
#[derive(Clone, Default)]
pub struct AuthRuntime {
    pub providers: Vec<RuntimeProvider>,
    /// `None` until someone saves the setting: API tokens are accepted.
    pub api_tokens: Option<bool>,
    /// Sign-in with local accounts (default off).
    pub local_accounts: bool,
    /// Why the environment's provider did not answer when it was last asked, and when that was.
    pub environment_error: Option<String>,
    pub environment_asked: Option<Instant>,
}

impl AppState {
    pub(super) fn runtime(&self) -> Arc<AuthRuntime> {
        self.auth_runtime
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Changes what this process knows; nobody reads something in between.
    fn change_runtime<T>(&self, change: impl FnOnce(&mut AuthRuntime) -> T) -> T {
        let mut current = self.auth_runtime.write().unwrap_or_else(|e| e.into_inner());
        change(Arc::make_mut(&mut current))
    }

    /// Whether the environment's provider is set and answered when it was last asked.
    fn environment_answers(&self) -> bool {
        self.oidc.is_some() && self.runtime().environment_error.is_none()
    }

    /// The verifier for a token from `issuer`: the environment's provider, or an enabled saved one.
    pub(super) fn verifier_for(&self, issuer: Option<&str>) -> Result<Arc<Verifier>, String> {
        let issuer = issuer.map(|i| i.trim_end_matches('/'));
        if let Some(v) = &self.oidc
            && issuer.is_none_or(|i| i == v.config().issuer.trim_end_matches('/'))
        {
            return Ok(v.clone());
        }
        let rt = self.runtime();
        let enabled: Vec<&RuntimeProvider> =
            rt.providers.iter().filter(|p| p.record.enabled).collect();
        if self.oidc.is_none() && enabled.is_empty() {
            return Err(
                "sign-in with an identity provider is not set up on this control plane".into(),
            );
        }
        let Some(issuer) = issuer else {
            return Err("the token names no issuer".into());
        };
        match enabled.iter().find(|p| p.record.issuer == issuer) {
            Some(p) => p.verifier.clone().ok_or_else(|| {
                format!(
                    "the identity provider {} cannot be reached: {}",
                    p.record.name,
                    p.error.as_deref().unwrap_or("no key set")
                )
            }),
            None => Err(format!(
                "no identity provider set up here issues tokens for {issuer}"
            )),
        }
    }

    /// Whether people may sign in through `issuer`, whether it answers now or not.
    pub(super) fn accepts_issuer(&self, issuer: &str) -> bool {
        let issuer = issuer.trim_end_matches('/');
        self.oidc
            .as_ref()
            .is_some_and(|v| v.config().issuer.trim_end_matches('/') == issuer)
            || self
                .runtime()
                .providers
                .iter()
                .any(|p| p.record.enabled && p.record.issuer == issuer)
    }

    /// Whether API tokens are accepted: never when the environment turned them off.
    pub(super) fn api_tokens_accepted(&self) -> bool {
        self.legacy_tokens && self.runtime().api_tokens.unwrap_or(true)
    }

    /// Whether people may sign in with a local account (username and password).
    pub(super) fn local_accounts_enabled(&self) -> bool {
        self.runtime().local_accounts
    }

    /// Whether an identity provider other than `leaving` is enabled and answers.
    fn providers_answer(&self, leaving: Option<Uuid>) -> bool {
        self.environment_answers()
            || self
                .runtime()
                .providers
                .iter()
                .any(|x| x.answers() && Some(x.record.id) != leaving)
    }

    /// Whether a person can sign in here in a way Apelora counts as multi-factor: with an identity
    /// provider other than `leaving` that answers and that somebody has used a second factor
    /// with, or with a local account that has one. API tokens, personal tokens and directories
    /// never count.
    pub(super) async fn multi_factor_sign_in_possible(
        &self,
        leaving: Option<Uuid>,
    ) -> Result<bool, ApiError> {
        let pool = store(self)?;
        let issuers = self.multi_factor_issuers(leaving);
        Ok(
            apelora_persistence::identity::second_factor_seen(pool, &issuers).await?
                || (self.local_accounts_enabled()
                    && apelora_persistence::second_factor::anyone(pool, None).await?),
        )
    }

    /// The issuers, other than `leaving`, that answer and have `amr` or `acr` values that count as
    /// multi-factor. Whether they ever send one is another matter.
    fn multi_factor_issuers(&self, leaving: Option<Uuid>) -> Vec<String> {
        let counts = |c: &OidcConfig| !c.mfa_amr.is_empty() || !c.mfa_acr.is_empty();
        let mut out: Vec<String> = self
            .oidc
            .iter()
            .filter(|_| self.environment_answers())
            .map(|v| v.config())
            .filter(|c| counts(c))
            .map(|c| c.issuer.clone())
            .collect();
        out.extend(
            self.runtime()
                .providers
                .iter()
                .filter(|x| x.answers() && Some(x.record.id) != leaving)
                .filter(|x| x.verifier.as_ref().is_some_and(|v| counts(v.config())))
                .map(|x| x.record.issuer.clone()),
        );
        out
    }

    /// Whether a Platform Super Admin has signed in with a second factor through a provider that
    /// answers now. From then on a local second factor no longer counts (ADR 0032, points 6 and
    /// 11). Settings alone are not enough: most providers have the default values, and one that
    /// sends none of them, or knows no administrator, must not shut the local ones out.
    pub(super) async fn provider_brings_second_factor(&self) -> Result<bool, ApiError> {
        let issuers = self.multi_factor_issuers(None);
        if issuers.is_empty() {
            return Ok(false);
        }
        Ok(
            apelora_persistence::identity::super_admin_with_second_factor(store(self)?, &issuers)
                .await?,
        )
    }

    /// The providers people can sign in with from a browser.
    pub(super) fn sign_in_providers(&self) -> Vec<OidcSignIn> {
        let mut out: Vec<OidcSignIn> = self.sign_in.as_deref().cloned().into_iter().collect();
        for p in self
            .runtime()
            .providers
            .iter()
            .filter(|p| p.record.enabled && p.verifier.is_some())
        {
            if let Some(client_id) = &p.record.client_id {
                out.push(OidcSignIn {
                    issuer: p.record.issuer.clone(),
                    client_id: client_id.clone(),
                    scopes: p.record.scopes.clone(),
                    label: p.record.name.clone(),
                });
            }
        }
        out
    }
}

fn config_of(r: &ProviderRecord) -> OidcConfig {
    let mut cfg = OidcConfig::new(
        r.issuer.clone(),
        r.audiences.first().cloned().unwrap_or_default(),
    );
    cfg.audiences = r.audiences.clone();
    cfg.groups_claim = r.groups_claim.clone();
    cfg.username_claim = r.username_claim.clone();
    cfg.mfa_amr = r.mfa_amr.clone();
    cfg.mfa_acr = r.mfa_acr.clone();
    cfg.authorized_parties = r.authorized_parties.clone();
    cfg
}

/// How often the settings are read again without a notification, for one that was lost.
const READ_EVERY: Duration = Duration::from_secs(60);
/// The same while they cannot be read.
const READ_AGAIN: Duration = Duration::from_secs(5);
/// How often a provider that answers is asked again: keys it withdrew stop counting, and one that
/// went away is no longer taken for a way in.
const ASK_EVERY: Duration = Duration::from_secs(600);
/// A provider that did not answer is asked at the next reading, a minute later.
const RETRY_AFTER: Duration = Duration::from_secs(50);

/// Reads the saved settings and applies them, without asking any provider: what was turned off is
/// off, a provider that only got other settings keeps its keys, and a new one has none until
/// [`ask`] did.
pub(super) async fn read_saved(state: &AppState) -> Result<(), ApiError> {
    let super::Auth::Tokens(pool) = &state.auth else {
        return Ok(());
    };
    // One at a time: of two at once, the one that read first could be the last to store. Held for
    // the reading only, which has a time limit.
    let _one = state.auth_reloading.lock().await;
    let (records, [api_tokens, local_accounts]) =
        db::read(pool, [API_TOKENS, super::sessions_auth::LOCAL_ACCOUNTS]).await?;
    let api_tokens = api_tokens.and_then(|v| v.as_bool());
    let local_accounts = local_accounts.and_then(|v| v.as_bool()).unwrap_or(false);
    state.change_runtime(|now| {
        let mut changed = records.len() != now.providers.len()
            || api_tokens != now.api_tokens
            || local_accounts != now.local_accounts;
        now.providers = records
            .into_iter()
            .map(|record| {
                let was = now.providers.iter().find(|p| p.record.id == record.id);
                match was {
                    Some(p) if p.record == record => return p.clone(),
                    Some(p)
                        if p.record.enabled
                            && record.enabled
                            && p.record.issuer == record.issuer =>
                    {
                        changed = true;
                        return RuntimeProvider {
                            verifier: p
                                .verifier
                                .as_ref()
                                .map(|v| v.with_config(config_of(&record))),
                            record,
                            ..p.clone()
                        };
                    }
                    _ => changed = true,
                }
                RuntimeProvider {
                    record,
                    verifier: None,
                    error: None,
                    asked: None,
                }
            })
            .collect();
        now.api_tokens = api_tokens;
        now.local_accounts = local_accounts;
        if changed {
            tracing::info!(
                providers = now.providers.len(),
                api_tokens = ?api_tokens,
                local_accounts,
                "sign-in settings loaded"
            );
        }
    });
    Ok(())
}

/// Asks a saved provider for its keys, and keeps the answer unless its settings changed meanwhile.
async fn ask(state: &AppState, record: ProviderRecord) {
    let answer = match discover(&record.issuer).await {
        Ok((doc, keys)) => Verifier::with_known_keys(
            config_of(&record),
            &doc.jwks_uri,
            Duration::from_secs(60),
            keys,
        ),
        Err(e) => Err(e),
    };
    state.change_runtime(|now| {
        let Some(p) = now.providers.iter_mut().find(|p| p.record == record) else {
            return;
        };
        let (answered, failed) = (p.answers(), p.error.is_some());
        p.asked = Some(Instant::now());
        // Its state is logged when it changes, not every time it is asked.
        match answer {
            Ok(v) => {
                if !answered {
                    tracing::info!(provider = %record.name, issuer = %record.issuer, "identity provider accepted for sign-in");
                }
                p.verifier = Some(v);
                p.error = None;
            }
            Err(e) => {
                if !failed && p.verifier.is_some() {
                    tracing::warn!(provider = %record.name, issuer = %record.issuer, error = %e, "identity provider does not answer: its tokens are checked with the keys read before (retried every minute)");
                } else if !failed {
                    tracing::warn!(provider = %record.name, issuer = %record.issuer, error = %e, "identity provider not reachable: its tokens are refused until it answers (retried every minute)");
                } else {
                    tracing::debug!(provider = %record.name, error = %e, "identity provider still not reachable");
                }
                p.error = Some(e.to_string());
            }
        }
    });
}

/// Asks the environment's provider for its keys.
async fn ask_environment(state: &AppState) {
    let Some(v) = &state.oidc else { return };
    let error = v.refresh_keys().await.err().map(|e| e.to_string());
    state.change_runtime(|now| {
        now.environment_asked = Some(Instant::now());
        match (&error, &now.environment_error) {
            (Some(e), None) => tracing::warn!(issuer = %v.config().issuer, error = %e, "the environment's identity provider does not answer (retried every minute)"),
            (None, Some(_)) => tracing::info!(issuer = %v.config().issuer, "the environment's identity provider answers again"),
            _ => {}
        }
        now.environment_error = error;
    });
}

/// The saved providers to ask, and whether to ask the environment's: those that are [`due`], or
/// every enabled one.
fn to_ask(state: &AppState, all: bool) -> (Vec<ProviderRecord>, bool) {
    let now = state.runtime();
    let saved = now
        .providers
        .iter()
        .filter(|p| p.record.enabled && (all || due(p.asked, p.error.is_some())))
        .map(|p| p.record.clone())
        .collect();
    let environment = state.oidc.is_some()
        && (all || due(now.environment_asked, now.environment_error.is_some()));
    (saved, environment)
}

/// Asks these providers, all at once.
async fn ask_these(state: &AppState, (saved, environment): (Vec<ProviderRecord>, bool)) {
    let saved = saved.into_iter().map(|record| ask(state, record));
    futures_util::future::join(futures_util::future::join_all(saved), async {
        if environment {
            ask_environment(state).await;
        }
    })
    .await;
}

/// Reads the saved settings and asks the providers that are new or did not answer.
pub async fn reload(state: &AppState) -> Result<(), ApiError> {
    read_saved(state).await?;
    ask_these(state, to_ask(state, false)).await;
    Ok(())
}

/// Refuses API tokens until the settings are read: they may have been turned off, and this
/// process cannot tell.
pub fn refuse_api_tokens_until_read(state: &AppState) {
    state.change_runtime(|now| now.api_tokens = Some(false));
}

/// Starts a change to how people sign in, once the one before it is finished in every control
/// plane process, and reads what that one saved: what a guard finds from here on holds until the
/// transaction ends. The second value keeps the next change in this process waiting; hold it as
/// long.
pub(super) async fn change(
    state: &AppState,
) -> Result<(apelora_persistence::Tx, tokio::sync::MutexGuard<'_, ()>), ApiError> {
    let pool = store(state)?;
    // Those that wait here do not each hold a connection.
    let one = state.sign_in_changes.lock().await;
    let mut tx = super::authz::begin(pool).await?;
    db::hold(&mut tx).await?;
    read_saved(state).await?;
    Ok((tx, one))
}

/// Before a change that takes a way in away: finds out which providers answer now, not when they
/// were last asked. With API tokens accepted and `tokens_stay`, nothing depends on it. Not inside
/// [`change`]: a provider may take 20 s.
pub(super) async fn ask_ways_in(state: &AppState, tokens_stay: bool) -> Result<(), ApiError> {
    read_saved(state).await?;
    if !(tokens_stay && state.api_tokens_accepted()) {
        ask_these(state, to_ask(state, true)).await;
    }
    Ok(())
}

/// Keeps this process's sign-in settings the same as the saved ones, whichever control plane
/// process changed them: at once when the database announces a change, and every [`READ_EVERY`].
/// Providers are asked meanwhile, so one that is slow to answer holds nothing up.
pub async fn keep_current(state: AppState) {
    let super::Auth::Tokens(pool) = &state.auth else {
        return;
    };
    let (unread, unheard) = (
        apelora_telemetry::Episode::new(),
        apelora_telemetry::Episode::new(),
    );
    let mut listener = None;
    let mut asking = tokio::task::JoinSet::new();
    loop {
        // Listening comes before reading, so no change falls between the two.
        if listener.is_none() {
            match db::listen_for_changes(pool).await {
                Ok(l) => {
                    if unheard.ends() {
                        tracing::info!("listening for changed sign-in settings again");
                    }
                    listener = Some(l);
                }
                Err(e) if unheard.begins() => {
                    tracing::warn!(error = %e, "cannot listen for changed sign-in settings: a change made by another control plane process takes up to a minute to apply here");
                }
                Err(e) => {
                    tracing::debug!(error = %e, "still cannot listen for changed sign-in settings");
                }
            }
        }
        let wait = match read_saved(&state).await {
            Ok(()) => {
                if unread.ends() {
                    tracing::info!("sign-in settings could be read again");
                }
                READ_EVERY
            }
            Err(e) => {
                if unread.begins() {
                    tracing::warn!(error = %e.cause(), "sign-in settings could not be read; this process keeps the ones it has");
                }
                READ_AGAIN
            }
        };
        // One round at a time: a provider that changes during one is asked when it ends.
        if asking.is_empty() {
            let these = to_ask(&state, false);
            if !these.0.is_empty() || these.1 {
                let state = state.clone();
                asking.spawn(async move { ask_these(&state, these).await });
            }
        }
        let heard = async {
            match listener.as_mut() {
                Some(l) => l.try_recv().await,
                None => std::future::pending().await,
            }
        };
        let heard = tokio::select! {
            heard = heard => heard,
            Some(_) = asking.join_next() => continue,
            () = tokio::time::sleep(wait) => continue,
        };
        match (heard, listener.as_mut()) {
            // Several changes at once need one reading.
            (Ok(Some(_)), Some(l)) => while l.next_buffered().is_some() {},
            // The connection is gone, and what was announced since then with it.
            (heard, _) => {
                tracing::debug!(error = ?heard.err(), "the connection that listens for changed sign-in settings was lost");
                listener = None;
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        }
    }
}

// ---- API --------------------------------------------------------------------------------

/// Where an identity provider's settings come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "kebab-case")]
pub enum ProviderSource {
    /// Saved in the Console; editable.
    Console,
    /// Set by `APELORA_OIDC_*` environment variables; change it there.
    Environment,
}

/// An identity provider whose tokens the API accepts, and whether its signing keys could be read.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProviderView {
    /// The provider's id; absent for the provider set in the environment.
    pub id: Option<Uuid>,
    /// Where its settings come from: `console` (editable) or `environment`.
    pub source: ProviderSource,
    /// What the sign-in page calls it.
    pub name: String,
    /// The exact issuer its tokens carry (`iss`).
    pub issuer: String,
    /// The API's identifiers at the provider; a token must name at least one in `aud`.
    pub audiences: Vec<String>,
    /// The client the browser signs in with; absent when the provider is accepted for tokens only
    /// and is not offered on the sign-in page.
    pub client_id: Option<String>,
    /// Scopes the browser sign-in asks for.
    pub scopes: Vec<String>,
    /// The claim that lists the person's groups.
    pub groups_claim: String,
    /// The claim read as the username.
    pub username_claim: String,
    /// `amr` values that count as multi-factor sign-in.
    pub mfa_amr: Vec<String>,
    /// `acr` values that count as multi-factor sign-in.
    pub mfa_acr: Vec<String>,
    /// When not empty, a token's `azp` (the client it was issued to) must be one of these.
    pub authorized_parties: Vec<String>,
    /// Whether tokens from it are accepted.
    pub enabled: bool,
    /// Whether its key set could be read when it was last asked: when it was saved, then every ten
    /// minutes, and every minute while it does not answer.
    pub reachable: bool,
    /// Why the key set could not be read; absent when it could.
    pub error: Option<String>,
    /// Who saved it last; absent for the provider set in the environment.
    pub updated_by: Option<String>,
}

/// Whether legacy API tokens are accepted.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ApiTokenSetting {
    /// Legacy API tokens are accepted.
    pub enabled: bool,
    /// Turned off by `APELORA_LEGACY_TOKENS=disabled`: it cannot be turned on here.
    pub locked_by_environment: bool,
}

/// Every way people and automation sign in, as saved and as set in the environment. Secrets are
/// never included.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SignInSettings {
    /// Identity providers, each with whether its key set could be read.
    pub providers: Vec<ProviderView>,
    /// Whether legacy API tokens are accepted.
    pub api_tokens: ApiTokenSetting,
    /// Whether sign-in with local accounts is on, and how many accounts are ready.
    pub local_accounts: super::sessions_auth::LocalAccountSetting,
    /// Directories (LDAP with TLS), each checked with a TLS connection now.
    pub directories: Vec<super::directories::DirectoryView>,
}

/// The editable fields of a provider. Lists default to the provider defaults when left empty.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProviderInput {
    /// What the sign-in page calls it (1 to 60 characters).
    pub name: String,
    /// Its issuer URL: `https://`, or plain `http://` only to this computer. A trailing `/` is
    /// removed.
    pub issuer: String,
    /// The API's identifiers at the provider (at least one); a token must name one in `aud`.
    pub audiences: Vec<String>,
    /// The client the browser signs in with. Leave it out to accept the provider's tokens without
    /// offering it on the sign-in page.
    #[serde(default)]
    pub client_id: Option<String>,
    /// Scopes the browser sign-in asks for; must include `openid`. Empty: `openid`, `profile`,
    /// `email`.
    #[serde(default)]
    pub scopes: Vec<String>,
    /// The claim that lists the person's groups. Default `groups`.
    #[serde(default)]
    pub groups_claim: Option<String>,
    /// The claim read as the username. Default `preferred_username`.
    #[serde(default)]
    pub username_claim: Option<String>,
    /// `amr` values that count as multi-factor sign-in. Left out: `mfa`, `otp`, `hwk`; an empty
    /// list counts none.
    #[serde(default)]
    pub mfa_amr: Option<Vec<String>>,
    /// `acr` values that count as multi-factor sign-in. Default none.
    #[serde(default)]
    pub mfa_acr: Vec<String>,
    /// When not empty, a token's `azp` (the client it was issued to) must be one of these.
    #[serde(default)]
    pub authorized_parties: Vec<String>,
    /// Whether tokens from it are accepted. Default true.
    #[serde(default = "yes")]
    pub enabled: bool,
}

fn yes() -> bool {
    true
}

const fn is_claim_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | ':' | '/')
}

/// Checks a provider's fields and fills in the defaults. Pure, so it is tested directly.
pub fn validate(i: &ProviderInput) -> Result<ProviderFields, String> {
    let name = i.name.trim();
    if name.is_empty() || name.chars().count() > 60 || name.chars().any(char::is_control) {
        return Err("the name must be 1 to 60 characters".into());
    }
    let issuer = i.issuer.trim().trim_end_matches('/');
    if !secure_url(issuer) || issuer.contains(char::is_whitespace) {
        return Err("the issuer must be an https:// URL (plain http only to this computer)".into());
    }
    let tidy = |v: &[String]| -> Vec<String> {
        v.iter()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect()
    };
    let audiences = tidy(&i.audiences);
    if audiences.is_empty() {
        return Err(
            "name at least one audience: the identifier this API has at the provider".into(),
        );
    }
    let words = |v: &[String], what: &str| -> Result<Vec<String>, String> {
        let v = tidy(v);
        match v
            .iter()
            .find(|s| s.len() > 200 || !s.chars().all(is_claim_char))
        {
            Some(bad) => Err(format!(
                "{what}: {bad:?} has characters that are not allowed"
            )),
            None => Ok(v),
        }
    };
    let audiences = words(&audiences, "audience")?;
    let scopes = if i.scopes.iter().all(|s| s.trim().is_empty()) {
        vec!["openid".into(), "profile".into(), "email".into()]
    } else {
        words(&i.scopes, "scope")?
    };
    if !scopes.iter().any(|s| s == "openid") {
        return Err("the scopes must include openid".into());
    }
    let claim = |v: &Option<String>, default: &str, what: &str| -> Result<String, String> {
        let v = v
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(default);
        if v.len() > 100 || !v.chars().all(is_claim_char) {
            Err(format!(
                "the {what} claim has characters that are not allowed"
            ))
        } else {
            Ok(v.to_owned())
        }
    };
    let client_id = i
        .client_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    if let Some(c) = &client_id
        && (c.len() > 200 || !c.chars().all(is_claim_char))
    {
        return Err("the client ID has characters that are not allowed".into());
    }
    Ok(ProviderFields {
        name: name.to_owned(),
        issuer: issuer.to_owned(),
        audiences,
        client_id,
        scopes,
        groups_claim: claim(&i.groups_claim, "groups", "groups")?,
        username_claim: claim(&i.username_claim, "preferred_username", "username")?,
        mfa_amr: match &i.mfa_amr {
            None => vec!["mfa".into(), "otp".into(), "hwk".into()],
            Some(v) => words(v, "multi-factor method")?,
        },
        mfa_acr: words(&i.mfa_acr, "assurance level")?,
        authorized_parties: words(&i.authorized_parties, "authorized party")?,
        enabled: i.enabled,
    })
}

fn view(p: &RuntimeProvider) -> ProviderView {
    let r = &p.record;
    ProviderView {
        id: Some(r.id),
        source: ProviderSource::Console,
        name: r.name.clone(),
        issuer: r.issuer.clone(),
        audiences: r.audiences.clone(),
        client_id: r.client_id.clone(),
        scopes: r.scopes.clone(),
        groups_claim: r.groups_claim.clone(),
        username_claim: r.username_claim.clone(),
        mfa_amr: r.mfa_amr.clone(),
        mfa_acr: r.mfa_acr.clone(),
        authorized_parties: r.authorized_parties.clone(),
        enabled: r.enabled,
        reachable: p.answers(),
        error: p.error.clone(),
        updated_by: Some(r.updated_by.clone()),
    }
}

fn api_token_setting(state: &AppState) -> ApiTokenSetting {
    ApiTokenSetting {
        enabled: state.api_tokens_accepted(),
        locked_by_environment: !state.legacy_tokens,
    }
}

async fn settings(state: &AppState) -> Result<SignInSettings, ApiError> {
    let mut providers: Vec<ProviderView> = Vec::new();
    if let Some(v) = &state.oidc {
        let c = v.config();
        let sign_in = state.sign_in.as_deref();
        providers.push(ProviderView {
            id: None,
            source: ProviderSource::Environment,
            name: sign_in.map_or_else(|| "Environment".to_owned(), |s| s.label.clone()),
            issuer: c.issuer.clone(),
            audiences: c.audiences.clone(),
            client_id: sign_in.map(|s| s.client_id.clone()),
            scopes: sign_in.map(|s| s.scopes.clone()).unwrap_or_default(),
            groups_claim: c.groups_claim.clone(),
            username_claim: c.username_claim.clone(),
            mfa_amr: c.mfa_amr.clone(),
            mfa_acr: c.mfa_acr.clone(),
            authorized_parties: c.authorized_parties.clone(),
            enabled: true,
            reachable: state.environment_answers(),
            error: state.runtime().environment_error.clone(),
            updated_by: None,
        });
    }
    providers.extend(state.runtime().providers.iter().map(view));
    Ok(SignInSettings {
        providers,
        api_tokens: api_token_setting(state),
        local_accounts: super::sessions_auth::local_setting(state).await?,
        directories: Vec::new(),
    })
}

const MANAGE: &str = "platform.security.manage";

/// Sign-in settings: identity providers (saved and from the environment), whether API tokens
/// are accepted, and local accounts. Needs `platform.security.manage`.
#[utoipa::path(get, path = "/api/v1/identity/sign-in", tag = "identity", operation_id = "sign_in_settings",
    responses((status = 200, body = SignInSettings), (status = 401, body = ErrorBody), (status = 403, body = ErrorBody)))]
pub(super) async fn get_settings(
    State(state): State<AppState>,
    Extension(p): Extension<Principal>,
) -> Result<Json<SignInSettings>, ApiError> {
    allow_platform(&p, MANAGE)?;
    let mut s = settings(&state).await?;
    s.directories = super::directories::views(&state).await?;
    Ok(Json(s))
}

/// What a provider's discovery document says, read without saving anything.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProviderCheck {
    /// Where the browser signs in.
    pub authorization_endpoint: String,
    /// Where codes are exchanged for tokens.
    pub token_endpoint: String,
    /// Where its signing keys are published.
    pub jwks_uri: String,
    /// Signing keys the provider publishes now.
    pub keys: usize,
}

/// A provider to check.
#[derive(Deserialize, ToSchema)]
pub struct CheckRequest {
    /// Its issuer URL: `https://`, or plain `http://` only to this computer.
    pub issuer: String,
}

/// Reads a provider's discovery document and key set, without saving anything: what an
/// administrator checks before saving. Needs `platform.security.manage`.
#[utoipa::path(post, path = "/api/v1/identity/sign-in/check", tag = "identity", operation_id = "check_identity_provider",
    request_body = CheckRequest,
    responses((status = 200, body = ProviderCheck), (status = 400, body = ErrorBody), (status = 403, body = ErrorBody), (status = 502, body = ErrorBody)))]
pub(super) async fn check(
    Extension(p): Extension<Principal>,
    body: Result<Json<CheckRequest>, JsonRejection>,
) -> Result<Json<ProviderCheck>, ApiError> {
    allow_platform(&p, MANAGE)?;
    let Json(req) = body.map_err(|e| bad_request(e.body_text()))?;
    let issuer = req.issuer.trim().trim_end_matches('/');
    if !secure_url(issuer) {
        return Err(bad_request(
            "the issuer must be an https:// URL (plain http only to this computer)",
        ));
    }
    let (doc, keys) = discover(issuer).await.map_err(|e| {
        ApiError::new(
            StatusCode::BAD_GATEWAY,
            "provider_unreachable",
            e.to_string(),
        )
    })?;
    Ok(Json(ProviderCheck {
        authorization_endpoint: doc.authorization_endpoint,
        token_endpoint: doc.token_endpoint,
        jwks_uri: doc.jwks_uri,
        keys: keys.keys.len(),
    }))
}

async fn save(
    state: &AppState,
    p: &Principal,
    headers: &HeaderMap,
    id: Option<Uuid>,
    input: ProviderInput,
) -> Result<ProviderView, ApiError> {
    allow_platform(p, MANAGE)?;
    let fields = validate(&input).map_err(bad_request)?;
    // Asked before the change starts: a provider may take its time.
    if id.is_some() && !fields.enabled {
        ask_ways_in(state, true).await?;
    }
    let (mut tx, _one) = change(state).await?;
    let before = match id {
        Some(id) => Some(
            db::get_provider(&mut *tx, id)
                .await?
                .ok_or_else(no_provider)?,
        ),
        None => None,
    };
    if let Some(before) = &before {
        if before.enabled && !fields.enabled {
            lockout_guard(state, Some(before.id)).await?;
        }
        mfa_guard(state, before.id, Some(&fields)).await?;
    }
    if state
        .oidc
        .as_ref()
        .is_some_and(|v| v.config().issuer.trim_end_matches('/') == fields.issuer)
    {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "already_exists",
            "this issuer is already set up by environment variables",
        ));
    }
    let approval = guard(
        state,
        p,
        headers,
        MANAGE,
        &format!("identity-provider:{}", fields.issuer),
    )
    .await?;
    if let Some(before) = &before
        && !keeps_second_factor(before, &fields)
    {
        apelora_persistence::identity::forget_second_factors(&mut *tx, &before.issuer).await?;
    }
    let id = db::save_provider(&mut *tx, id, &fields, &p.actor_ref())
        .await
        .map_err(|e| match e {
            apelora_persistence::StoreError::Database(e)
                if e.to_string().contains("duplicate key") =>
            {
                ApiError::new(
                    StatusCode::CONFLICT,
                    "already_exists",
                    "another provider has this name or issuer",
                )
            }
            other => other.into(),
        })?;
    super::authz::audit_as(&mut tx, p, "identity.provider.saved", &fields.issuer,
        &json!({ "id": id, "name": fields.name, "enabled": fields.enabled, "audiences": fields.audiences, "clientId": fields.client_id, "approval": approval }))
        .await?;
    super::authz::commit(tx).await?;
    drop(_one);
    read_saved(state).await?;
    let find = || {
        let now = state.runtime();
        now.providers.iter().find(|x| x.record.id == id).cloned()
    };
    if let Some(saved) = find().filter(|x| x.record.enabled) {
        ask(state, saved.record).await;
    }
    let saved = find()
        // Only a concurrent removal (another administrator, another control plane) gets here.
        .ok_or_else(|| {
            tracing::warn!(provider = %fields.name, issuer = %fields.issuer, "sign-in: a saved provider was gone when the settings were reloaded");
            ApiError::new(
                StatusCode::CONFLICT,
                "conflict",
                "the provider was saved, but another change removed it before it could be shown; reload the sign-in settings and check the list",
            )
        })?;
    Ok(view(&saved))
}

/// Adds an identity provider; it is checked and applied at once. Needs
/// `platform.security.manage` (and an approval where the policy asks for one); audited.
#[utoipa::path(post, path = "/api/v1/identity/sign-in/providers", tag = "identity", operation_id = "create_identity_provider",
    request_body = ProviderInput,
    responses((status = 201, body = ProviderView), (status = 400, body = ErrorBody), (status = 403, body = ErrorBody), (status = 409, body = ErrorBody)))]
pub(super) async fn create(
    State(state): State<AppState>,
    Extension(p): Extension<Principal>,
    headers: HeaderMap,
    body: Result<Json<ProviderInput>, JsonRejection>,
) -> Result<(StatusCode, Json<ProviderView>), ApiError> {
    let Json(input) = body.map_err(|e| bad_request(e.body_text()))?;
    Ok((
        StatusCode::CREATED,
        Json(save(&state, &p, &headers, None, input).await?),
    ))
}

/// Changes a provider saved in the Console. Needs `platform.security.manage`; audited.
#[utoipa::path(put, path = "/api/v1/identity/sign-in/providers/{id}", tag = "identity", operation_id = "update_identity_provider",
    params(("id" = Uuid, Path, description = "Provider id")), request_body = ProviderInput,
    responses((status = 200, body = ProviderView), (status = 400, body = ErrorBody), (status = 403, body = ErrorBody), (status = 404, body = ErrorBody), (status = 409, body = ErrorBody)))]
pub(super) async fn update(
    State(state): State<AppState>,
    Extension(p): Extension<Principal>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    body: Result<Json<ProviderInput>, JsonRejection>,
) -> Result<Json<ProviderView>, ApiError> {
    let Json(input) = body.map_err(|e| bad_request(e.body_text()))?;
    Ok(Json(save(&state, &p, &headers, Some(id), input).await?))
}

/// The name typed again, as a query parameter: a `DELETE` carries no body.
#[derive(Deserialize, ToSchema, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ConfirmProvider {
    /// The provider's name again.
    pub confirm: String,
}

/// Removes a provider saved in the Console: people stop being able to sign in with it.
/// Its name must be typed again. Needs `platform.security.manage`; audited.
#[utoipa::path(delete, path = "/api/v1/identity/sign-in/providers/{id}", tag = "identity", operation_id = "delete_identity_provider",
    params(("id" = Uuid, Path, description = "Provider id"), ConfirmProvider),
    responses((status = 204), (status = 400, body = ErrorBody), (status = 403, body = ErrorBody), (status = 404, body = ErrorBody), (status = 409, body = ErrorBody)))]
pub(super) async fn delete(
    State(state): State<AppState>,
    Extension(p): Extension<Principal>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    query: Result<Query<ConfirmProvider>, ApiError>,
) -> Result<StatusCode, ApiError> {
    allow_platform(&p, MANAGE)?;
    let Query(req) = query?;
    ask_ways_in(&state, true).await?;
    let (mut tx, _one) = change(&state).await?;
    let existing = db::get_provider(&mut *tx, id)
        .await?
        .ok_or_else(no_provider)?;
    if req.confirm != existing.name {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "confirmation_mismatch",
            format!("type the provider's name ({}) to confirm", existing.name),
        ));
    }
    if existing.enabled {
        lockout_guard(&state, Some(id)).await?;
    }
    mfa_guard(&state, id, None).await?;
    let approval = guard(
        &state,
        &p,
        &headers,
        MANAGE,
        &format!("identity-provider:{}", existing.issuer),
    )
    .await?;
    db::delete_provider(&mut *tx, id).await?;
    apelora_persistence::identity::forget_second_factors(&mut *tx, &existing.issuer).await?;
    audit_as(
        &mut tx,
        &p,
        "identity.provider.deleted",
        &existing.issuer,
        &json!({ "id": id, "name": existing.name, "approval": approval }),
    )
    .await?;
    super::authz::commit(tx).await?;
    read_saved(&state).await?;
    Ok(StatusCode::NO_CONTENT)
}

fn no_provider() -> ApiError {
    ApiError::new(
        StatusCode::NOT_FOUND,
        "not_found",
        "not found: identity provider",
    )
}

/// Refuses a change that would leave nobody able to sign in: removing or disabling `leaving`
/// while API tokens are off, no other provider answers and local accounts are no way in (off,
/// or none set up). Asked inside [`change`], after [`ask_ways_in`]; so are the other guards.
async fn lockout_guard(state: &AppState, leaving: Option<Uuid>) -> Result<(), ApiError> {
    if state.api_tokens_accepted() || state.providers_answer(leaving) {
        return Ok(());
    }
    if super::sessions_auth::local_way_in(state).await? {
        return Ok(());
    }
    Err(ApiError::new(
        StatusCode::CONFLICT,
        "would_lock_out",
        "nothing was changed: API tokens are off, no other identity provider answers and no local account can sign in, so nobody could sign in",
    ))
}

/// Whether everything that counted as a second factor with this provider still does. Under another
/// issuer it is another provider. With a value less, those who used one may no longer be able to.
fn keeps_second_factor(before: &db::ProviderRecord, after: &ProviderFields) -> bool {
    before.issuer.trim_end_matches('/') == after.issuer.trim_end_matches('/')
        && before.mfa_amr.iter().all(|v| after.mfa_amr.contains(v))
        && before.mfa_acr.iter().all(|v| after.mfa_acr.contains(v))
}

/// Refuses a change to the provider `leaving` (removing it, turning it off, or saving it with
/// `replacement`'s settings) that would leave no multi-factor sign-in while an enabled
/// multi-factor policy asks for one: nobody could then do what the policy covers, nor change
/// the policy or the sign-in settings, which the policy covers too.
async fn mfa_guard(
    state: &AppState,
    leaving: Uuid,
    replacement: Option<&ProviderFields>,
) -> Result<(), ApiError> {
    let pool = store(state)?;
    let stored = db::get_provider(pool, leaving).await?;
    let still_counts = replacement
        .zip(stored.as_ref())
        .is_some_and(|(f, r)| f.enabled && keeps_second_factor(r, f));
    if still_counts || state.multi_factor_sign_in_possible(Some(leaving)).await? {
        return Ok(());
    }
    // One that nobody ever used a second factor with takes nothing away. A new installation has
    // the policy from the start, and must stay free to correct such a provider.
    let issuer = stored
        .filter(|r| r.enabled && (!r.mfa_amr.is_empty() || !r.mfa_acr.is_empty()))
        .map(|r| r.issuer);
    if !apelora_persistence::identity::second_factor_seen(pool, issuer.as_slice()).await? {
        return Ok(());
    }
    let policies = apelora_persistence::identity::load_policies(pool).await?;
    if !policies.mfa_for_infrastructure && policies.mfa_for_environments.is_empty() {
        return Ok(());
    }
    Err(ApiError::new(
        StatusCode::CONFLICT,
        "mfa_unavailable",
        "nothing was changed: an access policy needs a sign-in with a second factor, and after this change perhaps nobody could give one; first sign in once with a second factor through another provider, or turn on two-step sign-in for a local account, or turn the policy off until you have signed in with one again",
    ))
}

/// Refuses turning local accounts off while they are the only way in: API tokens are off and no
/// identity provider answers.
pub(super) fn guard_leaving_local_accounts(state: &AppState) -> Result<(), ApiError> {
    if state.api_tokens_accepted() || state.providers_answer(None) {
        return Ok(());
    }
    Err(ApiError::new(
        StatusCode::CONFLICT,
        "would_lock_out",
        "nothing was changed: API tokens are off and no identity provider answers, so without local accounts nobody could sign in",
    ))
}

/// Turns legacy API tokens on or off.
#[derive(Deserialize, ToSchema)]
pub struct ApiTokensRequest {
    /// Accept legacy API tokens.
    pub enabled: bool,
}

/// Turns API tokens on or off. Turning them off is refused while no other way in remains (an
/// identity provider that answers, or local accounts that are on with at least one account set
/// up), and for someone signed in with an API token (they would lock themselves out). Needs
/// `platform.security.manage`; audited.
#[utoipa::path(put, path = "/api/v1/identity/sign-in/api-tokens", tag = "identity", operation_id = "set_api_tokens",
    request_body = ApiTokensRequest,
    responses((status = 200, body = ApiTokenSetting), (status = 400, body = ErrorBody), (status = 403, body = ErrorBody), (status = 409, body = ErrorBody)))]
pub(super) async fn set_api_tokens(
    State(state): State<AppState>,
    Extension(p): Extension<Principal>,
    headers: HeaderMap,
    body: Result<Json<ApiTokensRequest>, JsonRejection>,
) -> Result<Json<ApiTokenSetting>, ApiError> {
    allow_platform(&p, MANAGE)?;
    let Json(req) = body.map_err(|e| bad_request(e.body_text()))?;
    if req.enabled && !state.legacy_tokens {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "locked_by_environment",
            "API tokens are turned off by APELORA_LEGACY_TOKENS=disabled; change it there",
        ));
    }
    if !req.enabled {
        if p.caller.is_none() {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "would_lock_out",
                "you signed in with an API token: sign in with your identity provider first, then turn API tokens off",
            ));
        }
        ask_ways_in(&state, false).await?;
    }
    let (mut tx, _one) = change(&state).await?;
    if !req.enabled
        && !state.providers_answer(None)
        && !super::sessions_auth::local_way_in(&state).await?
    {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "would_lock_out",
            "nothing was changed: no identity provider that answers is enabled and no local account can sign in, so nobody could sign in",
        ));
    }
    let approval = guard(&state, &p, &headers, MANAGE, "api-tokens").await?;
    db::set_setting(&mut *tx, API_TOKENS, &json!(req.enabled), &p.actor_ref()).await?;
    audit_as(
        &mut tx,
        &p,
        if req.enabled {
            "identity.api_tokens.enabled"
        } else {
            "identity.api_tokens.disabled"
        },
        "api-tokens",
        &json!({ "approval": approval }),
    )
    .await?;
    super::authz::commit(tx).await?;
    read_saved(&state).await?;
    Ok(Json(api_token_setting(&state)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input() -> ProviderInput {
        ProviderInput {
            name: "Example Corp".into(),
            issuer: "https://id.example.test/realms/apelora/".into(),
            audiences: vec![" apelora-api ".into(), "".into()],
            client_id: Some("apelora-console".into()),
            scopes: vec![],
            groups_claim: None,
            username_claim: Some("email".into()),
            mfa_amr: None,
            mfa_acr: vec![],
            authorized_parties: vec![],
            enabled: true,
        }
    }

    #[test]
    fn fields_are_tidied_and_defaults_filled_in() {
        let f = validate(&input()).expect("valid");
        assert_eq!(f.issuer, "https://id.example.test/realms/apelora");
        assert_eq!(f.audiences, vec!["apelora-api".to_owned()]);
        assert_eq!(f.scopes, vec!["openid", "profile", "email"]);
        assert_eq!(
            (f.groups_claim.as_str(), f.username_claim.as_str()),
            ("groups", "email")
        );
        assert_eq!(f.mfa_amr, vec!["mfa", "otp", "hwk"]);
    }

    #[test]
    fn unsafe_or_incomplete_settings_are_refused() {
        let bad = |f: fn(&mut ProviderInput)| {
            let mut i = input();
            f(&mut i);
            validate(&i).is_err()
        };
        assert!(
            bad(|i| i.issuer = "http://id.example.test".into()),
            "plain http to another host"
        );
        assert!(bad(|i| i.issuer = "https://id.example.test/a b".into()));
        assert!(bad(|i| i.audiences = vec![]));
        assert!(bad(|i| i.name = "".into()));
        assert!(
            bad(|i| i.scopes = vec!["profile".into()]),
            "openid is required"
        );
        assert!(bad(|i| i.groups_claim = Some("groups; drop".into())));
        assert!(bad(|i| i.client_id = Some("a b".into())));
        assert!(
            !bad(|i| i.issuer = "http://127.0.0.1:5556/dex".into()),
            "a local development provider"
        );
    }
}

#[cfg(test)]
#[path = "auth_config_tests.rs"]
mod process_tests;
