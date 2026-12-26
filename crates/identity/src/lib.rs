// SPDX-License-Identifier: AGPL-3.0-only
//! OIDC access-token validation for the control plane.
//!
//! The identity provider (Keycloak or any OpenID Connect provider) authenticates people. This
//! crate only decides whether a bearer token it issued is acceptable *to Apelora*: genuine
//! signature from a key in the provider's published key set, from the expected issuer, meant
//! for this API (audience), within its validity window, and carrying the claims Apelora needs.
//! What the person may then do is decided by `apelora-auth` from Apelora's own role assignments,
//! never from the token's claims alone.
//!
//! **Not yet validated against a running Keycloak.** The tests use locally generated keys and a
//! static key set; see `docs/architecture/IDENTITY-AND-AUTHORIZATION.md`.

use std::collections::BTreeSet;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};

use jsonwebtoken::jwk::{Jwk, JwkSet};
use jsonwebtoken::{Algorithm, DecodingKey, Header, Validation, decode, decode_header};
use serde_json::{Map, Value};
use tokio::sync::RwLock;

#[derive(Debug, Clone)]
pub struct OidcConfig {
    /// Exact `iss` value the provider puts in its tokens (for Keycloak, the realm URL).
    pub issuer: String,
    /// The API's own identifier(s); a token must name at least one in `aud`.
    pub audiences: Vec<String>,
    /// Accepted signature algorithms. Never `none`, never a shared-secret (HS*) algorithm.
    pub algorithms: Vec<Algorithm>,
    pub leeway_secs: i64,
    /// Name of the claim that lists the person's groups (a flat array of strings).
    pub groups_claim: String,
    pub username_claim: String,
    /// `amr` values that count as multi-factor authentication.
    pub mfa_amr: Vec<String>,
    /// `acr` values that count as multi-factor authentication.
    pub mfa_acr: Vec<String>,
    /// When non-empty, `azp` (the client the token was issued to) must be one of these.
    pub authorized_parties: Vec<String>,
    /// Refuse tokens whose lifetime (`exp` − `iat`) exceeds this many seconds.
    pub max_lifetime_secs: i64,
}

impl OidcConfig {
    pub fn new(issuer: impl Into<String>, audience: impl Into<String>) -> Self {
        Self {
            issuer: issuer.into(),
            audiences: vec![audience.into()],
            algorithms: vec![Algorithm::RS256, Algorithm::ES256],
            leeway_secs: 30,
            groups_claim: "groups".into(),
            username_claim: "preferred_username".into(),
            mfa_amr: vec!["mfa".into(), "otp".into(), "hwk".into()],
            mfa_acr: Vec::new(),
            authorized_parties: Vec::new(),
            max_lifetime_secs: 3600,
        }
    }
}

/// A person (or other subject) whose token has been accepted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    pub issuer: String,
    pub subject: String,
    pub username: Option<String>,
    pub email: Option<String>,
    pub name: Option<String>,
    /// Group names from the token, as the provider spelled them.
    pub groups: BTreeSet<String>,
    pub mfa: bool,
    pub expires_at: i64,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum TokenError {
    #[error("the token is not a well-formed signed token")]
    Malformed,
    #[error("the token uses a signature algorithm Apelora does not accept")]
    UnsupportedAlgorithm,
    /// Names the token's key id (a public identifier, not key material).
    #[error("the token was signed with a key the identity provider does not publish (key id {})", .0.as_deref().unwrap_or("none"))]
    UnknownKey(Option<String>),
    #[error("the token signature is not valid")]
    BadSignature,
    #[error("the token has expired")]
    Expired,
    #[error("the token is not valid yet")]
    NotYetValid,
    /// Issuer and audience values are public identifiers: naming them shows a misconfiguration
    /// (e.g. a trailing slash, or the client id where the API's identifier was expected).
    #[error(
        "the token was issued by a different identity provider ({received}; expected {expected})"
    )]
    WrongIssuer { expected: String, received: String },
    #[error(
        "the token is not meant for this API (audience {received}; expected one of {expected})"
    )]
    WrongAudience { expected: String, received: String },
    #[error("the token was issued to a client that is not allowed")]
    UnauthorizedParty,
    #[error("the token lives longer than Apelora accepts")]
    TooLong,
    #[error("the token lacks the {0} claim")]
    MissingClaim(&'static str),
    #[error("the identity provider's keys cannot be read: {0}")]
    KeysUnavailable(String),
}

/// A value taken from an unverified token, made safe to show in a message or a log line:
/// control characters dropped, at most 120 characters.
fn shown(v: &str) -> String {
    let mut out: String = v.chars().filter(|c| !c.is_control()).take(120).collect();
    if v.chars().count() > 120 {
        out.push('…');
    }
    out
}

enum Keys {
    Static(JwkSet),
    Remote {
        url: String,
        /// Shared with the verifiers made from this one by [`Verifier::with_config`].
        cache: Arc<RwLock<Cache>>,
        min_refresh: Duration,
    },
}

struct Cache {
    set: Option<JwkSet>,
    fetched: Option<Instant>,
}

pub struct Verifier {
    cfg: OidcConfig,
    keys: Keys,
}

impl Verifier {
    /// Uses a fixed key set (tests, or a provider whose keys are pinned in configuration).
    pub fn with_keys(cfg: OidcConfig, keys: JwkSet) -> Arc<Self> {
        Arc::new(Self {
            cfg,
            keys: Keys::Static(keys),
        })
    }

    /// Reads the provider's published key set (`jwks_uri`) over TLS and re-reads it when a token
    /// names an unknown key id, at most once per `min_refresh`.
    pub fn with_remote_keys(
        cfg: OidcConfig,
        jwks_url: &str,
        min_refresh: Duration,
    ) -> Result<Arc<Self>, TokenError> {
        Self::remote(cfg, jwks_url, min_refresh, None)
    }

    /// [`Verifier::with_remote_keys`] that starts with the key set [`discover`] just read, so the
    /// first token needs no request to the provider.
    pub fn with_known_keys(
        cfg: OidcConfig,
        jwks_url: &str,
        min_refresh: Duration,
        known: JwkSet,
    ) -> Result<Arc<Self>, TokenError> {
        Self::remote(cfg, jwks_url, min_refresh, Some(known))
    }

    fn remote(
        cfg: OidcConfig,
        jwks_url: &str,
        min_refresh: Duration,
        set: Option<JwkSet>,
    ) -> Result<Arc<Self>, TokenError> {
        if !secure_url(jwks_url) {
            return Err(TokenError::KeysUnavailable(
                "the key set URL must use https".into(),
            ));
        }
        Ok(Arc::new(Self {
            cfg,
            keys: Keys::Remote {
                url: jwks_url.to_owned(),
                cache: Arc::new(RwLock::new(Cache { set, fetched: None })),
                min_refresh,
            },
        }))
    }

    /// The same provider's keys under other settings (its audiences or claims changed).
    pub fn with_config(&self, cfg: OidcConfig) -> Arc<Self> {
        let keys = match &self.keys {
            Keys::Static(set) => Keys::Static(set.clone()),
            Keys::Remote {
                url,
                cache,
                min_refresh,
            } => Keys::Remote {
                url: url.clone(),
                cache: cache.clone(),
                min_refresh: *min_refresh,
            },
        };
        Arc::new(Self { cfg, keys })
    }

    /// Reads the published key set again, so a key the provider withdrew stops counting even when
    /// no token names a new one. When it cannot be read, the keys read before stay.
    pub async fn refresh_keys(&self) -> Result<(), TokenError> {
        let Keys::Remote { url, cache, .. } = &self.keys else {
            return Ok(());
        };
        let set = fetch_key_set(url).await?;
        let mut c = cache.write().await;
        c.set = Some(set);
        c.fetched = Some(Instant::now());
        Ok(())
    }

    pub fn config(&self) -> &OidcConfig {
        &self.cfg
    }

    async fn key_for(&self, kid: Option<&str>, alg: Algorithm) -> Result<DecodingKey, TokenError> {
        let find = |set: &JwkSet| -> Option<Jwk> {
            match kid {
                Some(k) => set.find(k).cloned(),
                // Without a key id, accept only an unambiguous single key.
                None if set.keys.len() == 1 => set.keys.first().cloned(),
                None => None,
            }
        };
        let jwk = match &self.keys {
            Keys::Static(set) => find(set),
            Keys::Remote {
                url,
                cache,
                min_refresh,
            } => {
                let cached = cache.read().await.set.as_ref().and_then(find);
                if let Some(j) = cached {
                    Some(j)
                } else {
                    let mut c = cache.write().await;
                    let stale = c.fetched.is_none_or(|t| t.elapsed() >= *min_refresh);
                    if stale {
                        c.set = Some(fetch_key_set(url).await?);
                        c.fetched = Some(Instant::now());
                    }
                    c.set.as_ref().and_then(find)
                }
            }
        };
        let jwk = jwk.ok_or_else(|| TokenError::UnknownKey(kid.map(shown)))?;
        // The key must be meant for signatures and for this algorithm family.
        if let Some(a) = jwk.common.key_algorithm
            && format!("{a:?}") != format!("{alg:?}")
        {
            return Err(TokenError::UnsupportedAlgorithm);
        }
        DecodingKey::from_jwk(&jwk).map_err(|_| TokenError::UnknownKey(kid.map(shown)))
    }

    /// Validates the token at time `now` (seconds since the epoch) and returns who it is for.
    pub async fn verify(&self, token: &str, now: i64) -> Result<Identity, TokenError> {
        let header: Header = decode_header(token).map_err(|_| TokenError::Malformed)?;
        if !self.cfg.algorithms.contains(&header.alg) {
            return Err(TokenError::UnsupportedAlgorithm);
        }
        let key = self.key_for(header.kid.as_deref(), header.alg).await?;
        let mut v = Validation::new(header.alg);
        v.algorithms = vec![header.alg];
        // Time, issuer and audience are checked below against `now`, with precise errors.
        v.validate_exp = false;
        v.validate_nbf = false;
        v.validate_aud = false;
        v.required_spec_claims = BTreeSet::new().into_iter().collect();
        let data = decode::<Map<String, Value>>(token, &key, &v).map_err(|e| {
            use jsonwebtoken::errors::ErrorKind as K;
            match e.kind() {
                K::InvalidSignature | K::InvalidEcdsaKey | K::InvalidRsaKey(_) => {
                    TokenError::BadSignature
                }
                K::InvalidAlgorithm | K::InvalidAlgorithmName | K::MissingAlgorithm => {
                    TokenError::UnsupportedAlgorithm
                }
                _ => TokenError::Malformed,
            }
        })?;
        let c = data.claims;

        let issuer = c
            .get("iss")
            .and_then(Value::as_str)
            .ok_or(TokenError::MissingClaim("iss"))?;
        if issuer != self.cfg.issuer {
            return Err(TokenError::WrongIssuer {
                expected: self.cfg.issuer.clone(),
                received: shown(issuer),
            });
        }
        let aud_ok = match c.get("aud") {
            Some(Value::String(a)) => self.cfg.audiences.iter().any(|x| x == a),
            Some(Value::Array(list)) => list
                .iter()
                .filter_map(Value::as_str)
                .any(|a| self.cfg.audiences.iter().any(|x| x == a)),
            _ => return Err(TokenError::MissingClaim("aud")),
        };
        if !aud_ok {
            let received = match c.get("aud") {
                Some(Value::Array(list)) => list
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(", "),
                Some(v) => v.as_str().unwrap_or_default().to_owned(),
                None => String::new(),
            };
            return Err(TokenError::WrongAudience {
                expected: self.cfg.audiences.join(", "),
                received: shown(&received),
            });
        }
        let exp = c
            .get("exp")
            .and_then(Value::as_i64)
            .ok_or(TokenError::MissingClaim("exp"))?;
        if exp + self.cfg.leeway_secs <= now {
            return Err(TokenError::Expired);
        }
        if let Some(nbf) = c.get("nbf").and_then(Value::as_i64)
            && nbf - self.cfg.leeway_secs > now
        {
            return Err(TokenError::NotYetValid);
        }
        let iat = c
            .get("iat")
            .and_then(Value::as_i64)
            .ok_or(TokenError::MissingClaim("iat"))?;
        if iat - self.cfg.leeway_secs > now {
            return Err(TokenError::NotYetValid);
        }
        if exp - iat > self.cfg.max_lifetime_secs {
            return Err(TokenError::TooLong);
        }
        let subject = c
            .get("sub")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty() && s.len() <= 255)
            .ok_or(TokenError::MissingClaim("sub"))?;
        if !self.cfg.authorized_parties.is_empty() {
            let azp = c.get("azp").and_then(Value::as_str);
            if !azp.is_some_and(|a| self.cfg.authorized_parties.iter().any(|p| p == a)) {
                return Err(TokenError::UnauthorizedParty);
            }
        }

        let text = |name: &str| {
            c.get(name)
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty() && s.len() <= 255)
                .map(str::to_owned)
        };
        let groups: BTreeSet<String> = c
            .get(&self.cfg.groups_claim)
            .and_then(Value::as_array)
            .map(|l| {
                l.iter()
                    .filter_map(Value::as_str)
                    .map(|g| g.trim_start_matches('/').to_owned())
                    .filter(|g| !g.is_empty() && g.len() <= 255)
                    .take(200)
                    .collect()
            })
            .unwrap_or_default();
        let amr_mfa = c.get("amr").and_then(Value::as_array).is_some_and(|l| {
            l.iter()
                .filter_map(Value::as_str)
                .any(|a| self.cfg.mfa_amr.iter().any(|m| m == a))
        });
        let acr_mfa = c
            .get("acr")
            .and_then(Value::as_str)
            .is_some_and(|a| self.cfg.mfa_acr.iter().any(|m| m == a));

        Ok(Identity {
            issuer: issuer.to_owned(),
            subject: subject.to_owned(),
            username: text(&self.cfg.username_claim),
            email: text("email"),
            name: text("name"),
            groups,
            mfa: amr_mfa || acr_mfa,
            expires_at: exp,
        })
    }
}

/// Is this bearer value shaped like a signed token (three dot-separated parts)? Used to tell
/// OIDC tokens from Apelora API tokens before verifying anything.
pub fn looks_like_jwt(s: &str) -> bool {
    let mut parts = s.split('.');
    matches!((parts.next(), parts.next(), parts.next(), parts.next()), (Some(a), Some(b), Some(c), None) if !a.is_empty() && !b.is_empty() && !c.is_empty())
}

/// The `iss` claim of a signed token, read **without verifying anything**. Only used to pick
/// which configured provider's verifier checks the token; the verifier then checks it fully.
pub fn unverified_issuer(token: &str) -> Option<String> {
    use base64::Engine as _;
    let payload = token.split('.').nth(1)?;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload.trim_end_matches('='))
        .ok()?;
    serde_json::from_slice::<Value>(&bytes)
        .ok()?
        .get("iss")?
        .as_str()
        .map(str::to_owned)
}

/// What a provider publishes about itself (`<issuer>/.well-known/openid-configuration`).
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
pub struct Discovery {
    pub issuer: String,
    pub authorization_endpoint: String,
    pub token_endpoint: String,
    pub jwks_uri: String,
}

/// https, or plain http to this computer (a development identity provider). The URL is parsed:
/// plain http needs a host that is exactly `localhost`, `127.0.0.1` or `::1`, without user
/// information, so `http://localhost.example.org` or `http://127.0.0.1@example.org` are refused.
pub fn secure_url(u: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(u) else {
        return false;
    };
    match url.scheme() {
        "https" => url.host_str().is_some_and(|h| !h.is_empty()),
        "http" => {
            url.username().is_empty()
                && url.password().is_none()
                && url
                    .host_str()
                    .is_some_and(|h| matches!(h, "localhost" | "127.0.0.1" | "[::1]"))
        }
        _ => false,
    }
}

/// The largest discovery document or key set read: real ones are a few KiB.
const MAX_DOCUMENT: usize = 256 * 1024;

/// Why a document could not be read, in words for the caller: coarse on purpose, so the check
/// cannot be used to map what answers where, and never the URL, an address or the provider's
/// own text. The details go to the log.
const NOT_RESOLVED: &str = "the provider's name did not resolve";
const ADDRESS_REFUSED: &str = "the provider's address is not allowed (this computer, link-local, multicast or unspecified addresses are never asked)";

/// The addresses a URL's host stands for, every one checked against
/// [`apelora_domain::outbound::forbidden_address`]. Loopback is allowed only for the
/// development form, a plain `http://` URL, which [`secure_url`] accepts only for `localhost`,
/// `127.0.0.1` and `[::1]`. Private ranges (RFC 1918, IPv6 unique-local) stay allowed: an
/// organisation's own identity provider usually lives there. `Some((host, addresses))` for a
/// name, which the request then connects to exactly; `None` for an address in the URL.
async fn checked_addresses(
    url: &reqwest::Url,
) -> Result<Option<(String, Vec<SocketAddr>)>, &'static str> {
    let host = url.host_str().ok_or(NOT_RESOLVED)?;
    let port = url.port_or_known_default().unwrap_or(443);
    let development = url.scheme() == "http";
    let literal = host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .parse::<IpAddr>()
        .ok();
    let addrs: Vec<SocketAddr> = match literal {
        Some(ip) => vec![SocketAddr::new(ip, port)],
        None => tokio::time::timeout(
            Duration::from_secs(5),
            tokio::net::lookup_host((host, port)),
        )
        .await
        .map_err(|_| NOT_RESOLVED)?
        .map_err(|e| {
            tracing::warn!(host, error = %e, "identity provider: the name did not resolve");
            NOT_RESOLVED
        })?
        .collect(),
    };
    if addrs.is_empty() {
        return Err(NOT_RESOLVED);
    }
    if let Some(a) = addrs.iter().find(|a| {
        apelora_domain::outbound::forbidden_address(a.ip())
            && !(development && a.ip().is_loopback())
    }) {
        tracing::warn!(host, address = %a.ip(), "identity provider: address refused");
        return Err(ADDRESS_REFUSED);
    }
    Ok(literal.is_none().then(|| (host.to_owned(), addrs)))
}

/// The coarse reason for a request that got no answer.
fn coarse(e: &reqwest::Error) -> &'static str {
    let tls = {
        let mut cur: Option<&(dyn std::error::Error + 'static)> = Some(e);
        let mut found = false;
        while let Some(c) = cur {
            let text = c.to_string().to_lowercase();
            if text.contains("certificate") || text.contains("tls") || text.contains("handshake") {
                found = true;
            }
            cur = c.source();
        }
        found
    };
    if e.is_timeout() {
        "the provider did not answer within 5 s"
    } else if e.is_connect() && tls {
        "TLS with the provider failed (its certificate was not accepted, or the handshake failed)"
    } else if e.is_connect() {
        "could not connect to the provider"
    } else {
        "the request to the provider failed"
    }
}

/// Reads a JSON document from someone else's URL (a discovery document or a key set): the
/// host's addresses resolved and checked here and connected to exactly ([`checked_addresses`]),
/// no redirects, 5 s in all, at most [`MAX_DOCUMENT`] read, trusting the system roots and the
/// trust bundle (`APELORA_CA_BUNDLE`). Errors name `what` and a coarse
/// reason; the URL and the error's detail go to the log.
async fn fetch_json<T: serde::de::DeserializeOwned>(
    url: &str,
    what: &str,
) -> Result<T, TokenError> {
    let refused = |reason: &str| TokenError::KeysUnavailable(format!("{what}: {reason}"));
    let parsed = reqwest::Url::parse(url).map_err(|_| refused("the URL is not valid"))?;
    let pinned = checked_addresses(&parsed).await.map_err(refused)?;
    let mut builder = apelora_tls::outbound(reqwest::Client::builder())
        .timeout(Duration::from_secs(5))
        .redirect(reqwest::redirect::Policy::none());
    if let Some((host, addrs)) = &pinned {
        builder = builder.resolve_to_addrs(host, addrs);
    }
    let client = builder
        .build()
        .map_err(|_| refused("the HTTP client could not be built"))?;
    let res = client.get(parsed).send().await.map_err(|e| {
        let reason = coarse(&e);
        tracing::warn!(url, what, error = %e.without_url(), "identity provider: request failed");
        refused(reason)
    })?;
    let mut res = successful(res).map_err(|e| refused(&e))?;
    let too_large = || refused("larger than 256 KiB");
    if res
        .content_length()
        .is_some_and(|n| n > MAX_DOCUMENT as u64)
    {
        return Err(too_large());
    }
    let mut body = Vec::new();
    while let Some(chunk) = res.chunk().await.map_err(|e| {
        let reason = coarse(&e);
        tracing::warn!(url, what, error = %e.without_url(), "identity provider: reading the answer failed");
        refused(reason)
    })? {
        if body.len() + chunk.len() > MAX_DOCUMENT {
            return Err(too_large());
        }
        body.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&body).map_err(|e| {
        tracing::warn!(url, what, error = %e, "identity provider: not the document expected");
        refused("not the JSON document expected")
    })
}

async fn fetch_key_set(url: &str) -> Result<JwkSet, TokenError> {
    let fetched = fetch_json::<JwkSet>(url, "key set").await;
    apelora_metrics::IDP_KEY_FETCHES
        .inc(&["key_set", if fetched.is_ok() { "ok" } else { "error" }]);
    fetched
}

/// A response with a success status, or the reason (a redirect is not followed and is refused).
fn successful(res: reqwest::Response) -> Result<reqwest::Response, String> {
    let status = res.status();
    if status.is_success() {
        Ok(res)
    } else if status.is_redirection() {
        Err(format!(
            "HTTP {}: redirects are not followed",
            status.as_u16()
        ))
    } else {
        Err(format!("HTTP {}", status.as_u16()))
    }
}

/// Reads a provider's discovery document and checks that it names the same issuer and secure
/// endpoints; then reads its key set and returns it too.
pub async fn discover(issuer: &str) -> Result<(Discovery, JwkSet), TokenError> {
    let result = discover_once(issuer).await;
    apelora_metrics::IDP_KEY_FETCHES
        .inc(&["discovery", if result.is_ok() { "ok" } else { "error" }]);
    result
}

async fn discover_once(issuer: &str) -> Result<(Discovery, JwkSet), TokenError> {
    let issuer = issuer.trim_end_matches('/');
    if !secure_url(issuer) {
        return Err(TokenError::KeysUnavailable(
            "the issuer must be an https:// URL".into(),
        ));
    }
    let doc: Discovery = fetch_json(
        &format!("{issuer}/.well-known/openid-configuration"),
        "discovery document",
    )
    .await?;
    if doc.issuer.trim_end_matches('/') != issuer {
        tracing::warn!(issuer, named = %doc.issuer, "identity provider: the discovery document names another issuer");
        return Err(TokenError::KeysUnavailable(
            "discovery document: it names another issuer than the one asked for (check the issuer URL, a trailing slash included)".into(),
        ));
    }
    if [
        &doc.authorization_endpoint,
        &doc.token_endpoint,
        &doc.jwks_uri,
    ]
    .into_iter()
    .any(|u| !secure_url(u))
    {
        return Err(TokenError::KeysUnavailable(
            "discovery document: it names an endpoint that is not https".into(),
        ));
    }
    let keys: JwkSet = fetch_json(&doc.jwks_uri, "key set").await?;
    Ok((doc, keys))
}

#[cfg(test)]
mod tests;
