// SPDX-License-Identifier: AGPL-3.0-only
//! Looks an image up in its container registry (ADR 0034): which digest a name has now, and what
//! the image says about itself, so a module of one's own is pinned to one build and its ports,
//! volumes and user need not be typed. Read-only; anonymous, or with the account an organization
//! has at the registry (ADR 0035, `registry_accounts.rs`).
//!
//! The caller names the registry, so only listed ones are asked (`APELORA_IMAGE_REGISTRIES` and
//! the image mirrors): anything else would let a caller look around in this host's network. What a
//! registry answers is untrusted: sizes are limited, digests are computed from what was received,
//! and its own texts are never passed on or logged. A registry may send a lookup on to another host
//! (its token service, its file store), but not to this computer or a link-local address
//! ([`forbidden_address`]), unless that host is listed itself.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::Duration;

use apelora_domain::images::{Coverage, ImageMirrors, normalise};
use apelora_domain::outbound::forbidden_address;
use apelora_persistence::registry_accounts::Account;
use axum::extract::State;
use axum::http::{Method, StatusCode};
use axum::{Extension, Json};
use reqwest::header::{ACCEPT, WWW_AUTHENTICATE};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use utoipa::{IntoParams, ToSchema};

use super::extract::Query;
use super::{ApiError, AppState, ErrorBody, Principal, authz};

/// The setting that names the registries a lookup may ask.
pub const REGISTRIES: &str = "APELORA_IMAGE_REGISTRIES";
/// Asked when the setting is absent.
pub const DEFAULT_REGISTRIES: &str = "https://docker.io,https://ghcr.io,https://quay.io";

/// A whole lookup, waiting for a free place included.
const DEADLINE: Duration = Duration::from_secs(20);
/// Lookups at the same time; more wait inside their deadline.
const AT_ONCE: usize = 8;
/// Of these, for one caller, so that one never keeps the others waiting. More are refused.
const PER_CALLER: usize = 2;
/// How many accounts one lookup tries: a person can belong to several organizations.
pub(super) const ACCOUNTS: usize = 3;
/// How often a lookup is sent on to another address.
const REDIRECTS: usize = 4;
/// The largest manifest or image configuration that is read.
const MAX_BODY: usize = 2 * 1024 * 1024;
/// How many ports, volumes and variables of an image are passed on.
const MAX_LISTED: usize = 32;

const MANIFESTS: &str = "application/vnd.oci.image.index.v1+json, \
    application/vnd.docker.distribution.manifest.list.v2+json, \
    application/vnd.oci.image.manifest.v1+json, \
    application/vnd.docker.distribution.manifest.v2+json";

/// Which image to look up.
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
#[serde(deny_unknown_fields)]
pub struct ImageQuery {
    /// The registry, for example `https://ghcr.io`.
    pub server: String,
    /// The image's name in it with a tag or a digest: `acme/shop:1.4`, or
    /// `acme/shop@sha256:<64 hex digits>`. Without either, the tag `latest`.
    pub alias: String,
}

/// An image as its registry has it now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ImageLookup {
    /// The registry that was named (not the mirror that may have answered).
    pub server: String,
    /// The image pinned to its build: `acme/shop@sha256:…`. Deploy this.
    pub alias: String,
    /// The tag that was looked up; none when a digest was given.
    pub tag: Option<String>,
    /// Processors the image is built for, as Incus names them (`x86_64`, `aarch64`). Empty when it
    /// is built for none that Apelora knows.
    pub architectures: Vec<String>,
    /// The user its program runs as, as the image gives it (`1000`, `1000:1000`, `nginx`); none is
    /// root.
    pub user: Option<String>,
    /// The program and its arguments, unless a module gives its own.
    pub command: Vec<String>,
    /// The ports it says it listens on.
    pub ports: Vec<ImagePort>,
    /// The directories it says it keeps data in.
    pub volumes: Vec<String>,
    /// The names of the environment variables it sets. Values are left out.
    pub environment: Vec<String>,
}

/// A port an image says it listens on.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ImagePort {
    /// 1 to 65535.
    pub number: u16,
    /// `tcp` or `udp`.
    pub transport: String,
}

/// The registries a lookup may ask, and the client that asks them.
pub struct Registries {
    listed: Vec<String>,
    client: Option<reqwest::Client>,
    places: tokio::sync::Semaphore,
    /// Lookups under way, by caller.
    busy: Mutex<HashMap<String, usize>>,
    trusted: Trusted,
    /// Tests only: a registry on loopback without TLS.
    plain: bool,
}

/// Hosts an administrator named (listed registries, mirrors, this service's proxy): they may be
/// anywhere. Every other host was named by a registry.
#[derive(Clone, Default)]
struct Trusted(Arc<RwLock<HashSet<String>>>);

/// Why a connection was not made: the registry named an address Apelora never connects to.
#[derive(Debug)]
struct Forbidden;

impl std::fmt::Display for Forbidden {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the registry sent the lookup on to an address that is not allowed")
    }
}

impl std::error::Error for Forbidden {}

impl Trusted {
    fn add(&self, address: &str) {
        let host = url::Url::parse(address)
            .ok()
            .and_then(|u| u.host_str().map(str::to_ascii_lowercase));
        if let Some(h) = host {
            self.0
                .write()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(h);
        }
    }

    fn has(&self, host: &str) -> bool {
        self.0
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(&host.to_ascii_lowercase())
    }

    /// An address written in a URL. Names are checked when they are looked up, below.
    fn allows(&self, url: &url::Url) -> bool {
        let ip = match url.host() {
            Some(url::Host::Ipv4(a)) => IpAddr::V4(a),
            Some(url::Host::Ipv6(a)) => IpAddr::V6(a),
            _ => return true,
        };
        !forbidden_address(ip) || url.host_str().is_some_and(|h| self.has(h))
    }
}

/// Looks names up and refuses one that stands for a forbidden address, so the check and the
/// connection use the same answer.
impl reqwest::dns::Resolve for Trusted {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let anywhere = self.has(name.as_str());
        Box::pin(async move {
            let found: Vec<SocketAddr> =
                tokio::net::lookup_host((name.as_str(), 0)).await?.collect();
            if !anywhere && found.iter().any(|a| forbidden_address(a.ip())) {
                return Err(Forbidden.into());
            }
            Ok(Box::new(found.into_iter()) as reqwest::dns::Addrs)
        })
    }
}

/// A caller's place among the lookups under way; given back when dropped.
struct Place<'a> {
    busy: &'a Mutex<HashMap<String, usize>>,
    who: String,
}

impl Drop for Place<'_> {
    fn drop(&mut self) {
        let mut busy = self.busy.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(n) = busy.get_mut(&self.who) {
            *n -= 1;
            if *n == 0 {
                busy.remove(&self.who);
            }
        }
    }
}

impl Default for Registries {
    fn default() -> Self {
        // The default list always parses (a test reads it).
        Self::parse(DEFAULT_REGISTRIES).unwrap_or_else(|_| Self::of(Vec::new(), false))
    }
}

impl Registries {
    /// `APELORA_IMAGE_REGISTRIES`: `https://` addresses separated by commas, or `none`.
    pub fn from_env(get: impl Fn(&str) -> Option<String>) -> Result<Self, String> {
        match get(REGISTRIES).filter(|v| !v.trim().is_empty()) {
            None => Ok(Self::default()),
            Some(v) => Self::parse(&v).map_err(|e| format!("{REGISTRIES}: {e}")),
        }
    }

    fn parse(list: &str) -> Result<Self, String> {
        let mut out = Vec::new();
        if list.trim() != "none" {
            for item in list.split(',').map(str::trim).filter(|i| !i.is_empty()) {
                let url = url::Url::parse(item)
                    .ok()
                    .filter(|u| u.scheme() == "https" && u.host_str().is_some())
                    .ok_or_else(|| format!("{item:?}: a registry is an https:// address"))?;
                if !url.username().is_empty() || url.password().is_some() {
                    // Never the item itself: it holds a password.
                    return Err("credentials do not belong in a registry's address".into());
                }
                if url.query().is_some() || url.fragment().is_some() {
                    return Err(format!("{item:?}: only a host, a port and a path"));
                }
                out.push(normalise(item));
            }
        }
        Ok(Self::of(out, false))
    }

    fn of(listed: Vec<String>, plain: bool) -> Self {
        let trusted = Trusted::default();
        listed.iter().for_each(|r| trusted.add(r));
        // With a proxy, names are looked up by it; its own may stand for this computer.
        ["HTTPS_PROXY", "https_proxy", "ALL_PROXY", "all_proxy"]
            .iter()
            .filter_map(|k| std::env::var(k).ok())
            .for_each(|p| trusted.add(&p));
        let hops = trusted.clone();
        let client = apelora_tls::outbound(reqwest::Client::builder())
            .timeout(DEADLINE)
            .connect_timeout(Duration::from_secs(5))
            // A registry hands its files over from another host; never without TLS. The client
            // leaves the authorization header out when the host changes.
            .redirect(reqwest::redirect::Policy::custom(move |a| {
                if !hops.allows(a.url()) {
                    a.error(Forbidden)
                } else if a.previous().len() > REDIRECTS {
                    a.error("too many redirects")
                } else {
                    a.follow()
                }
            }))
            .dns_resolver(trusted.clone())
            .https_only(!plain)
            .build()
            .inspect_err(|e| tracing::error!(error = %e, "cannot build the registry client"))
            .ok();
        Self {
            listed,
            client,
            places: tokio::sync::Semaphore::new(AT_ONCE),
            busy: Mutex::default(),
            trusted,
            plain,
        }
    }

    fn place(&self, who: &str) -> Result<Place<'_>, ApiError> {
        let mut busy = self.busy.lock().unwrap_or_else(PoisonError::into_inner);
        let n = busy.entry(who.to_owned()).or_default();
        if *n >= PER_CALLER {
            return Err(ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                "rate_limited",
                "Your earlier image lookups are still running. Try again when they have ended.",
            ));
        }
        *n += 1;
        Ok(Place {
            busy: &self.busy,
            who: who.to_owned(),
        })
    }

    /// The address to ask for images of `server`: its mirror, or itself when it is listed.
    fn address(&self, server: &str, mirrors: &ImageMirrors) -> Result<String, ApiError> {
        match mirrors.coverage(server) {
            Coverage::Mirrored(to) => Ok(to),
            Coverage::Upstream if self.listed.contains(&normalise(server)) => Ok(normalise(server)),
            Coverage::Refused => Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "registry_not_listed",
                "This installation takes images only from its mirrors, and has none for this registry.",
            )),
            Coverage::Upstream => Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "registry_not_listed",
                format!(
                    "Apelora does not look images up in this registry{}. Type the image with its digest (name@sha256:…), or ask an administrator to add the registry to {REGISTRIES}.",
                    self.names()
                ),
            )),
        }
    }

    /// The listed registries for a refusal: ", only in quay.io and ghcr.io", or nothing.
    fn names(&self) -> String {
        let hosts: Vec<&str> = self
            .listed
            .iter()
            .map(|r| r.split_once("://").map_or(r.as_str(), |(_, h)| h))
            .collect();
        match hosts.as_slice() {
            [] => String::new(),
            [one] => format!(", only in {one}"),
            [first @ .., last] => format!(", only in {} and {last}", first.join(", ")),
        }
    }

    /// Registries without TLS on this computer.
    #[cfg(test)]
    pub(super) fn plain(listed: Vec<String>) -> Self {
        Self::of(listed, true)
    }

    /// The registries an account can be for: listed, a host without a path, and not mirrored.
    pub(super) fn for_accounts(&self, mirrors: &ImageMirrors) -> Vec<String> {
        self.listed
            .iter()
            .filter(|r| mirrors.coverage(r) == Coverage::Upstream)
            .filter(|r| self.plain || !r.trim_start_matches("https://").contains('/'))
            .cloned()
            .collect()
    }

    /// Signs in at the account's registry, so that a wrong password is found when it is typed.
    /// `false`: the registry let Apelora in without asking for an account, so it is not known
    /// whether this one is right.
    pub(super) async fn try_account(&self, who: &str, account: &Account) -> Result<bool, ApiError> {
        let _mine = self.place(who)?;
        let client = self
            .client
            .as_ref()
            .ok_or_else(|| unreachable("the client could not be started"))?;
        tokio::time::timeout(DEADLINE, async {
            let _place = self.places.acquire().await;
            let mut asked = Asked::new(self, client, &account.server, "", Some(account))?;
            let url = format!("{}/v2/", asked.origin);
            match asked.ask(Method::GET, &url).await?.status().as_u16() {
                200 => Ok(!matches!(asked.pass, Pass::None)),
                401 | 403 => Err(account_refused()),
                code => Err(unreachable(format!("HTTP {code}"))),
            }
        })
        .await
        .map_err(|_| unreachable("no answer in time"))?
    }

    /// The digest the tag of an image has now, for the check that runs by itself. Asks for the
    /// answer's header only, which Docker Hub does not count as a download.
    pub(super) async fn newest(
        &self,
        server: &str,
        image: &str,
        mirrors: &ImageMirrors,
        account: Option<&Account>,
    ) -> Result<String, ApiError> {
        let name = Name::parse(image).map_err(invalid)?;
        let address = self.address(server, mirrors)?;
        self.trusted.add(&address);
        let client = self
            .client
            .as_ref()
            .ok_or_else(|| unreachable("the client could not be started"))?;
        tokio::time::timeout(DEADLINE, async {
            let _place = self.places.acquire().await;
            let account = account.filter(|_| address == normalise(server));
            Asked::new(self, client, &address, &name.repository, account)?
                .digest(&name)
                .await
        })
        .await
        .map_err(|_| unreachable("no answer in time"))?
    }

    /// `accounts` are those the caller's organizations have at the registry: the first with which
    /// the image is found is used. A mirror is asked without one.
    async fn lookup(
        &self,
        who: &str,
        q: &ImageQuery,
        mirrors: &ImageMirrors,
        accounts: &[Account],
    ) -> Result<ImageLookup, ApiError> {
        let name = Name::parse(&q.alias).map_err(invalid)?;
        // Only ever a listed registry or a mirror from the settings.
        let address = self.address(&q.server, mirrors)?;
        self.trusted.add(&address);
        let _mine = self.place(who)?;
        let client = self
            .client
            .as_ref()
            .ok_or_else(|| unreachable("the client could not be started"))?;
        let found = tokio::time::timeout(DEADLINE, async {
            let _place = self.places.acquire().await;
            let mirrored = address != normalise(&q.server);
            let mut with: Vec<Option<&Account>> = accounts.iter().map(Some).collect();
            if mirrored || with.is_empty() {
                with = vec![None];
            }
            let mut found = Err(not_found());
            for account in with.into_iter().take(ACCOUNTS) {
                let mut asked = Asked::new(self, client, &address, &name.repository, account)?;
                found = asked.image(&name).await;
                if found.is_ok() {
                    break;
                }
            }
            if let Err(e) = &mut found
                && !mirrored
                && accounts.len() > ACCOUNTS
            {
                e.message.push_str(&format!(
                    " More of your organizations have an account at this registry than Apelora tries: it tried {ACCOUNTS}. You can type the image with its digest (name@sha256:…) instead."
                ));
            }
            found
        })
        .await
        .map_err(|_| unreachable("no answer in time"))??;
        Ok(ImageLookup {
            server: normalise(&q.server),
            ..found
        })
    }
}

fn invalid(why: String) -> ApiError {
    ApiError::new(StatusCode::BAD_REQUEST, "invalid_request", why)
}

fn unreachable(cause: impl Into<String>) -> ApiError {
    ApiError::new(
        StatusCode::BAD_GATEWAY,
        "registry_unreachable",
        "The registry does not answer as it should right now. Try again in a minute; if it stays, check the control plane's way to it.",
    )
    .with_detail(cause)
}

fn unusable(why: &str) -> ApiError {
    ApiError::new(StatusCode::BAD_GATEWAY, "image_unusable", why)
}

fn not_found() -> ApiError {
    ApiError::new(
        StatusCode::NOT_FOUND,
        "image_not_found",
        "The registry has no image with this name and tag that Apelora may read. Check the spelling. If the image needs a sign-in, an owner of your organization adds an account for the registry in the Fabric Console.",
    )
}

/// The code of [`account_refused`].
pub(super) const REFUSED: &str = "registry_account_refused";

/// Its account was not accepted, or may not read the image: many registries do not say which.
pub(super) fn account_refused() -> ApiError {
    ApiError::new(
        StatusCode::BAD_GATEWAY,
        REFUSED,
        "The registry refuses your organization's account. Check the user name, the password, and what the account may read there.",
    )
}

/// An image's name inside a registry.
struct Name {
    repository: String,
    /// A tag, or `sha256:<hex>`.
    reference: String,
    pinned: bool,
}

impl Name {
    fn parse(alias: &str) -> Result<Self, String> {
        let alias = alias.trim();
        let (rest, digest) = match alias.split_once('@') {
            Some((r, d)) => (r, Some(d)),
            None => (alias, None),
        };
        let (repository, tag) = match rest.rsplit_once(':') {
            Some((r, t)) => (r, Some(t)),
            None => (rest, None),
        };
        // Parts of lowercase letters and digits, joined by single separators: no empty part, no
        // `.` or `..`, nothing that changes the request's path.
        let part = |p: &str| {
            let b = p.as_bytes();
            let edge = |c: u8| c.is_ascii_lowercase() || c.is_ascii_digit();
            !b.is_empty()
                && edge(b[0])
                && edge(b[b.len() - 1])
                && b.iter().all(|c| edge(*c) || b"._-".contains(c))
        };
        if repository.len() > 128 || !repository.split('/').all(part) {
            return Err(format!(
                "{repository:?} is not an image name: lowercase letters, digits and . _ - in parts separated by /"
            ));
        }
        if let Some(d) = digest {
            if !d.strip_prefix("sha256:").is_some_and(|h| {
                h.len() == 64
                    && h.bytes()
                        .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
            }) {
                return Err("a digest is sha256: and 64 lowercase hex digits".into());
            }
            return Ok(Self {
                repository: repository.into(),
                reference: d.into(),
                pinned: true,
            });
        }
        let tag = tag.unwrap_or("latest");
        let ok = (1..=128).contains(&tag.len())
            && !tag.starts_with(['.', '-'])
            && tag
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c));
        if !ok {
            return Err(format!("{tag:?} is not a tag: letters, digits and . _ -"));
        }
        Ok(Self {
            repository: repository.into(),
            reference: tag.into(),
            pinned: false,
        })
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Manifest {
    #[serde(default)]
    manifests: Vec<Descriptor>,
    config: Option<Descriptor>,
}

#[derive(Deserialize)]
struct Descriptor {
    digest: String,
    platform: Option<Platform>,
}

#[derive(Deserialize)]
struct Platform {
    #[serde(default)]
    os: String,
    #[serde(default)]
    architecture: String,
}

#[derive(Deserialize)]
struct Configuration {
    #[serde(default)]
    os: String,
    #[serde(default)]
    architecture: String,
    #[serde(default)]
    config: Option<Defaults>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
struct Defaults {
    user: Option<String>,
    exposed_ports: Option<BTreeMap<String, serde_json::Value>>,
    env: Option<Vec<String>>,
    entrypoint: Option<Vec<String>>,
    cmd: Option<Vec<String>>,
    volumes: Option<BTreeMap<String, serde_json::Value>>,
}

/// The processors modules can be placed by, from a registry's names.
fn architecture(name: &str) -> Option<&'static str> {
    match name {
        "amd64" => Some("x86_64"),
        "arm64" => Some("aarch64"),
        _ => None,
    }
}

/// What is sent with a request to a registry.
enum Pass {
    None,
    /// From the registry's token service.
    Token(String),
    /// The account itself.
    Account,
}

/// One lookup's conversation with a registry.
struct Asked<'a> {
    registries: &'a Registries,
    client: &'a reqwest::Client,
    origin: String,
    /// The repository with the path a mirror's address may have in front.
    repository: String,
    account: Option<&'a Account>,
    pass: Pass,
}

impl<'a> Asked<'a> {
    fn new(
        registries: &'a Registries,
        client: &'a reqwest::Client,
        address: &str,
        repository: &str,
        account: Option<&'a Account>,
    ) -> Result<Self, ApiError> {
        let url =
            url::Url::parse(address).map_err(|_| unreachable("the address cannot be read"))?;
        // The API of docker.io is on another host.
        let origin = match url.host_str() {
            Some("docker.io") => "https://registry-1.docker.io".to_owned(),
            _ => url.origin().ascii_serialization(),
        };
        let prefix = url.path().trim_matches('/');
        Ok(Self {
            registries,
            client,
            origin,
            repository: if prefix.is_empty() {
                repository.to_owned()
            } else {
                format!("{prefix}/{repository}")
            },
            account,
            pass: Pass::None,
        })
    }

    async fn image(&mut self, name: &Name) -> Result<ImageLookup, ApiError> {
        let top = self.get(&format!("manifests/{}", name.reference)).await?;
        let digest = digest_of(&top);
        if name.pinned && digest != name.reference {
            return Err(unusable(
                "The registry sent something else than the digest names.",
            ));
        }
        let manifest: Manifest = read(&top)?;
        let (architectures, manifest) = if manifest.manifests.is_empty() {
            (None, manifest)
        } else {
            let linux: Vec<(&'static str, &str)> = manifest
                .manifests
                .iter()
                .filter_map(|d| {
                    let p = d.platform.as_ref().filter(|p| p.os == "linux")?;
                    Some((architecture(&p.architecture)?, d.digest.as_str()))
                })
                .collect();
            let (_, one) = *linux.first().ok_or_else(no_processor)?;
            let one = self.verified("manifests", one).await?;
            let mut list: Vec<String> = linux.iter().map(|(a, _)| (*a).to_owned()).collect();
            list.sort();
            list.dedup();
            (Some(list), read::<Manifest>(&one)?)
        };
        let config = manifest.config.ok_or_else(|| {
            unusable("This is not a container image, or one in a format that is no longer used.")
        })?;
        let config: Configuration = read(&self.verified("blobs", &config.digest).await?)?;
        let architectures = match architectures {
            Some(a) => a,
            None if config.os == "linux" => {
                vec![
                    architecture(&config.architecture)
                        .ok_or_else(no_processor)?
                        .to_owned(),
                ]
            }
            None => return Err(no_processor()),
        };
        let d = config.config.unwrap_or_default();
        let clean =
            |s: &String| !s.is_empty() && s.len() <= 255 && !s.chars().any(char::is_control);
        let mut ports: Vec<ImagePort> = d
            .exposed_ports
            .unwrap_or_default()
            .keys()
            .filter_map(|k| port(k))
            .collect();
        ports.sort();
        ports.dedup();
        ports.truncate(MAX_LISTED);
        Ok(ImageLookup {
            server: String::new(),
            alias: format!("{}@{digest}", name.repository),
            tag: (!name.pinned).then(|| name.reference.clone()),
            architectures,
            user: d.user.filter(clean),
            command: d
                .entrypoint
                .unwrap_or_default()
                .into_iter()
                .chain(d.cmd.unwrap_or_default())
                .filter(clean)
                .take(MAX_LISTED)
                .collect(),
            ports,
            volumes: d
                .volumes
                .unwrap_or_default()
                .into_keys()
                .filter(clean)
                .take(MAX_LISTED)
                .collect(),
            environment: d
                .env
                .unwrap_or_default()
                .iter()
                .filter_map(|e| e.split_once('=').map(|(n, _)| n.to_owned()))
                .filter(clean)
                .take(MAX_LISTED)
                .collect(),
        })
    }

    /// The digest of what a name stands for: as the registry states it, or computed from the
    /// manifest when it does not.
    async fn digest(&mut self, name: &Name) -> Result<String, ApiError> {
        let path = format!("manifests/{}", name.reference);
        let url = format!("{}/v2/{}/{path}", self.origin, self.repository);
        let answer = self.ask(Method::HEAD, &url).await?;
        let stated = answer
            .headers()
            .get("docker-content-digest")
            .and_then(|v| v.to_str().ok())
            .filter(|d| Name::parse(&format!("x@{d}")).is_ok());
        match (answer.status().as_u16(), stated) {
            (200, Some(d)) => Ok(d.to_owned()),
            // Also for a registry that does not answer such a question.
            _ => Ok(digest_of(&self.get(&path).await?)),
        }
    }

    /// A file of the image by its digest, which must be what arrives.
    async fn verified(&mut self, kind: &str, digest: &str) -> Result<Vec<u8>, ApiError> {
        // The digest came from the registry: it goes into a path, so its form is checked.
        Name::parse(&format!("x@{digest}")).map_err(|_| {
            unusable("The registry's answer names a file by a digest Apelora does not know.")
        })?;
        let body = self.get(&format!("{kind}/{digest}")).await?;
        if digest_of(&body) == digest {
            Ok(body)
        } else {
            Err(unusable(
                "The registry sent something else than the digest names.",
            ))
        }
    }

    async fn get(&mut self, path: &str) -> Result<Vec<u8>, ApiError> {
        let url = format!("{}/v2/{}/{path}", self.origin, self.repository);
        let answer = self.ask(Method::GET, &url).await?;
        match answer.status().as_u16() {
            200 => body(answer).await,
            401 | 403 if self.account.is_some() => Err(account_refused()),
            401 | 403 | 404 => Err(not_found()),
            code => Err(unreachable(format!("HTTP {code}"))),
        }
    }

    /// The registry's answer, after signing in the way it asks for.
    async fn ask(&mut self, method: Method, url: &str) -> Result<reqwest::Response, ApiError> {
        let answer = self.send(method.clone(), url).await?;
        if answer.status() != StatusCode::UNAUTHORIZED || !matches!(self.pass, Pass::None) {
            return Ok(answer);
        }
        // Only the registry itself says where to sign in. A host it sent the request on to could
        // name a token service of its own, and would be given the account.
        if answer.url().origin().ascii_serialization() != self.origin {
            return Ok(answer);
        }
        let wants = answer
            .headers()
            .get(WWW_AUTHENTICATE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default();
        self.pass = match (Challenge::parse(wants), self.account) {
            (Some(c), _) => Pass::Token(self.token(&c).await?),
            // Not a token service: the registry wants the name and the password itself.
            (None, Some(_)) if wants.to_ascii_lowercase().starts_with("basic") => Pass::Account,
            _ => return Err(not_found()),
        };
        self.send(method, url).await
    }

    async fn send(&self, method: Method, url: &str) -> Result<reqwest::Response, ApiError> {
        let r = self.client.request(method, url).header(ACCEPT, MANIFESTS);
        let r = match (&self.pass, self.account) {
            (Pass::Token(t), _) => r.bearer_auth(t),
            (Pass::Account, Some(a)) => r.basic_auth(&a.username, Some(&a.password)),
            _ => r,
        };
        r.send().await.map_err(failed)
    }

    /// A token for reading this one repository: the one a public registry gives to anybody, or
    /// the account's.
    async fn token(&self, c: &Challenge) -> Result<String, ApiError> {
        let mut url = url::Url::parse(&c.realm)
            .map_err(|_| unreachable("the token service's address cannot be read"))?;
        if url.scheme() != "https" && !self.registries.plain {
            return Err(unreachable("the token service is not on https"));
        }
        if !self.registries.trusted.allows(&url) {
            return Err(forbidden());
        }
        {
            let mut q = url.query_pairs_mut();
            if let Some(s) = &c.service {
                q.append_pair("service", s);
            }
            if !self.repository.is_empty() {
                q.append_pair("scope", &format!("repository:{}:pull", self.repository));
            }
        }
        let mut ask = self.client.get(url);
        if let Some(a) = self.account {
            ask = ask.basic_auth(&a.username, Some(&a.password));
        }
        let answer = ask.send().await.map_err(failed)?;
        match answer.status().as_u16() {
            200 => {}
            401 | 403 if self.account.is_some() => return Err(account_refused()),
            401 | 403 | 404 => return Err(not_found()),
            code => return Err(unreachable(format!("token service: HTTP {code}"))),
        }
        #[derive(Deserialize)]
        struct Token {
            token: Option<String>,
            access_token: Option<String>,
        }
        let t: Token = read(&body(answer).await?)?;
        t.token
            .or(t.access_token)
            .ok_or_else(|| unreachable("the token service gave no token"))
    }
}

fn no_processor() -> ApiError {
    unusable("The image is not built for Linux on x86-64 or ARM64.")
}

fn forbidden() -> ApiError {
    unusable(
        "The registry sent the lookup on to an address Apelora does not connect to: this computer, or a link-local one.",
    )
}

fn failed(e: reqwest::Error) -> ApiError {
    let mut cause = std::error::Error::source(&e);
    while let Some(c) = cause {
        if c.is::<Forbidden>() {
            return forbidden();
        }
        cause = c.source();
    }
    unreachable(if e.is_timeout() {
        "timeout".to_owned()
    } else {
        format!("{:?}", e.without_url())
    })
}

async fn body(mut answer: reqwest::Response) -> Result<Vec<u8>, ApiError> {
    let mut out = Vec::new();
    while let Some(chunk) = answer.chunk().await.map_err(failed)? {
        if out.len() + chunk.len() > MAX_BODY {
            return Err(unusable(
                "The image's description is larger than Apelora reads.",
            ));
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

fn read<T: serde::de::DeserializeOwned>(body: &[u8]) -> Result<T, ApiError> {
    // Never serde's own words: they can repeat the answer, which has no useful limit.
    serde_json::from_slice(body).map_err(|e| {
        unreachable(format!(
            "unreadable answer: {:?} error at line {} column {}",
            e.classify(),
            e.line(),
            e.column()
        ))
    })
}

fn digest_of(body: &[u8]) -> String {
    let hex: String = Sha256::digest(body)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    format!("sha256:{hex}")
}

/// `8080/tcp`, `53/udp` or `8080`.
fn port(text: &str) -> Option<ImagePort> {
    let (n, transport) = text.split_once('/').unwrap_or((text, "tcp"));
    let number = n.parse().ok().filter(|n| *n > 0)?;
    matches!(transport, "tcp" | "udp").then(|| ImagePort {
        number,
        transport: transport.into(),
    })
}

/// Where a registry says a token is to be had.
struct Challenge {
    realm: String,
    service: Option<String>,
}

impl Challenge {
    /// `Bearer realm="https://…",service="…",scope="…"`. The scope is not taken over: some
    /// registries send an example.
    fn parse(header: &str) -> Option<Self> {
        let (scheme, mut rest) = header.split_once(' ')?;
        if !scheme.eq_ignore_ascii_case("bearer") {
            return None;
        }
        let mut found = BTreeMap::new();
        while let Some((key, after)) = rest.split_once("=\"") {
            let (value, next) = after.split_once('"')?;
            found.insert(
                key.trim_matches([' ', ',']).to_ascii_lowercase(),
                value.to_owned(),
            );
            rest = next;
        }
        Some(Self {
            realm: found.remove("realm")?,
            service: found.remove("service"),
        })
    }
}

/// Looks a container image up in its registry: the digest its name has now, and the processors,
/// ports, directories, user and command it was built with. Deploy the answered `alias`, which names
/// one build; a tag can move. Asks only the registries in `APELORA_IMAGE_REGISTRIES` and this
/// installation's image mirrors. Signs in with the account that an organization of the caller has
/// at the registry, when there is one (`registry_accounts`); without one, an image that needs a
/// sign-in is not found. Changes nothing. Needs `application.design` on any application.
#[utoipa::path(get, path = "/api/v1/images/lookup", tag = "applications", operation_id = "lookup_image",
    params(ImageQuery),
    responses((status = 200, body = ImageLookup), (status = 401, body = ErrorBody), (status = 403, body = ErrorBody)))]
pub(super) async fn lookup_image(
    State(state): State<AppState>,
    Extension(p): Extension<Principal>,
    Query(q): Query<ImageQuery>,
) -> Result<Json<ImageLookup>, ApiError> {
    if !authz::holds_anywhere(&p, "application.design") {
        return Err(authz::forbidden("application.design", false));
    }
    let accounts = super::registry_accounts::of_caller(&state, &p, &q.server).await?;
    state
        .registries
        .lookup(&p.actor_ref(), &q, &state.image_mirrors, &accounts)
        .await
        .map(Json)
}

#[cfg(test)]
#[path = "registry_tests.rs"]
pub(super) mod registry_tests;
