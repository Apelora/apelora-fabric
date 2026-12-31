// SPDX-License-Identifier: AGPL-3.0-only
//! The optional cache several control planes share (`APELORA_CACHE_URL`, ADR 0041): a Redis or
//! Valkey server that holds copies of readings for seconds.
//!
//! Nothing depends on it. Every value is a copy of something Incus can be asked again; a server
//! that is away, slow or empty makes pages slower, never wrong. After a failure it is left alone
//! for [`PAUSE`], so a server that is down costs one short wait now and then.
//!
//! A key names what wrote it: the installation, the Incus it uses and the exact build. Two
//! installations, or two releases during an upgrade, never read each other's values.

use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use apelora_metrics::CACHE_SHARED_FAILURES;
use redis::aio::{ConnectionManager, ConnectionManagerConfig};
use sha2::{Digest as _, Sha256};

/// Bump when the stored form changes without a new build version.
const FORMAT: u32 = 1;
const CONNECT: Duration = Duration::from_secs(1);
const ANSWER: Duration = Duration::from_millis(500);
/// How long the server is left alone after it failed.
const PAUSE: Duration = Duration::from_secs(5);
/// The turn to read is given up by itself after this long (its holder stopped).
const LOCK: Duration = Duration::from_secs(15);
/// Another control plane's reading is waited for this long at most.
const WAIT: Duration = Duration::from_secs(6);
const LOOK_AGAIN: Duration = Duration::from_millis(75);
/// A larger reading is not shared.
const MOST: usize = 32 * 1024 * 1024;

static AWAY: apelora_telemetry::Episode = apelora_telemetry::Episode::new();

pub struct Shared {
    server: ConnectionManager,
    prefix: String,
    paused_until: Mutex<Option<Instant>>,
}

/// A reading some control plane left.
pub struct Remote {
    pub at: jiff::Timestamp,
    /// How long ago it was begun.
    pub age: Duration,
    /// How long it is still kept.
    pub left: Duration,
    pub body: Vec<u8>,
}

pub enum Turn {
    Kept(Remote),
    /// Nobody has it: read, then `keep` it and `give_back` the turn.
    Mine(Lock),
    /// The cache cannot help now: read without it.
    Alone,
}

pub struct Lock {
    key: String,
    until: Instant,
}

/// What `APELORA_CACHE_URL` may be. The messages never repeat the URL: it can hold a password.
fn check(url: &str) -> Result<redis::ConnectionInfo, String> {
    let parsed =
        url::Url::parse(url).map_err(|e| format!("APELORA_CACHE_URL is not a URL: {e}"))?;
    let local = matches!(parsed.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
    // `#insecure` would turn the certificate check off.
    if parsed.fragment().is_some() {
        return Err("APELORA_CACHE_URL must not have a part after `#`: the server's certificate is always checked".into());
    }
    match parsed.scheme() {
        "rediss" => {}
        "redis" if local => {}
        "redis" => return Err(
            "APELORA_CACHE_URL: a cache on another host is reached over TLS only; use rediss://"
                .into(),
        ),
        other => {
            return Err(format!(
                "APELORA_CACHE_URL: {other}:// is not supported; use rediss://, or redis:// on this host"
            ));
        }
    }
    redis::IntoConnectionInfo::into_connection_info(url)
        .map_err(|e| format!("APELORA_CACHE_URL: {}", e.category()))
}

/// The system's certificate authorities and the organisation's (`APELORA_CA_BUNDLE`), as PEM: the
/// client replaces its own list with the one it is given.
fn authorities() -> Vec<u8> {
    use base64::Engine as _;
    let system = rustls_native_certs::load_native_certs().certs;
    let mut known = rustls::RootCertStore::empty();
    let mut pem = String::new();
    for cert in system.iter().chain(apelora_tls::installed().certificates()) {
        if known.add(cert.clone()).is_err() {
            continue;
        }
        pem.push_str("-----BEGIN CERTIFICATE-----\n");
        let text = base64::engine::general_purpose::STANDARD.encode(cert);
        for line in text.as_bytes().chunks(64) {
            pem.push_str(&String::from_utf8_lossy(line));
            pem.push('\n');
        }
        pem.push_str("-----END CERTIFICATE-----\n");
    }
    pem.into_bytes()
}

impl Shared {
    /// Checks the URL. The server itself is first asked when it is needed: a cache that is away
    /// never stops a start. `scope`: whatever tells this installation from every other.
    pub fn open(url: &str, scope: &[&str]) -> Result<Self, String> {
        let info = check(url)?;
        let tls = url.starts_with("rediss");
        let client = if tls {
            redis::Client::build_with_tls(
                info,
                redis::TlsCertificates {
                    client_tls: None,
                    root_cert: Some(authorities()),
                },
            )
        } else {
            redis::Client::open(info)
        }
        .map_err(|e| format!("APELORA_CACHE_URL: {}", e.category()))?;
        let config = ConnectionManagerConfig::new()
            .set_connection_timeout(Some(CONNECT))
            .set_response_timeout(Some(ANSWER))
            .set_number_of_retries(0);
        let server = ConnectionManager::new_lazy_with_config(client, config)
            .map_err(|e| format!("APELORA_CACHE_URL: {}", e.category()))?;
        let mut hash = Sha256::new();
        for part in scope {
            hash.update((part.len() as u64).to_be_bytes());
            hash.update(part.as_bytes());
        }
        let scope: String = hash.finalize()[..12]
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        Ok(Self {
            server,
            prefix: format!("apelora:{FORMAT}:{scope}"),
            paused_until: Mutex::new(None),
        })
    }

    fn paused(&self) -> bool {
        self.paused_until
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_some_and(|t| Instant::now() < t)
    }

    /// Runs one request; `None` when the server did not answer it, or is being left alone.
    async fn ask<T: redis::FromRedisValue>(&self, request: &redis::Pipeline) -> Option<T> {
        if self.paused() {
            return None;
        }
        // The client has its own limits; this one also covers a connection that is being made.
        let answer = tokio::time::timeout(
            CONNECT + ANSWER,
            request.query_async::<T>(&mut self.server.clone()),
        )
        .await;
        let error = match answer {
            Ok(Ok(v)) => {
                if AWAY.ends() {
                    tracing::info!("the shared cache answers again");
                }
                return Some(v);
            }
            Ok(Err(e)) => e.category().to_owned(),
            Err(_) => "no answer in time".to_owned(),
        };
        CACHE_SHARED_FAILURES.inc(&[]);
        *self
            .paused_until
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(Instant::now() + PAUSE);
        if AWAY.begins() {
            tracing::warn!(%error, "the shared cache (APELORA_CACHE_URL) does not answer: every control plane reads Incus for itself until it does");
        } else {
            tracing::debug!(%error, "the shared cache still does not answer");
        }
        None
    }

    fn key(&self, key: &str) -> String {
        format!("{}:{key}", self.prefix)
    }

    /// The reading kept under `key` when `fits` accepts it, or whose turn it is to make one. While
    /// another control plane reads, waits for its reading.
    pub async fn turn(&self, key: &str, fits: impl Fn(&Remote) -> bool) -> Turn {
        let (key, asked) = (self.key(key), Instant::now());
        let lock = format!("{key}:lock");
        loop {
            let mut look = redis::pipe();
            look.cmd("GET").arg(&key).cmd("PTTL").arg(&key);
            let Some((value, left)) = self.ask::<(Option<Vec<u8>>, i64)>(&look).await else {
                return Turn::Alone;
            };
            if let Some(r) = value.and_then(|v| unpack(&v, left)).filter(&fits) {
                return Turn::Kept(r);
            }
            let until = Instant::now() + LOCK;
            let mut take = redis::pipe();
            take.cmd("SET")
                .arg(&lock)
                .arg(1)
                .arg("NX")
                .arg("PX")
                .arg(LOCK.as_millis() as u64);
            match self.ask::<(Option<String>,)>(&take).await {
                None => return Turn::Alone,
                Some((Some(_),)) => return Turn::Mine(Lock { key: lock, until }),
                Some((None,)) if asked.elapsed() > WAIT => return Turn::Alone,
                Some((None,)) => tokio::time::sleep(LOOK_AGAIN).await,
            }
        }
    }

    /// Leaves a reading for the others: begun at `at`, made in `took`, kept for `keep`.
    pub async fn keep(
        &self,
        key: &str,
        at: jiff::Timestamp,
        took: Duration,
        keep: Duration,
        body: &[u8],
    ) {
        if body.len() > MOST {
            return;
        }
        let mut value = format!("{at} {} {}\n", took.as_millis(), keep.as_millis()).into_bytes();
        value.extend_from_slice(body);
        let mut put = redis::pipe();
        put.cmd("SET")
            .arg(self.key(key))
            .arg(value)
            .arg("PX")
            .arg(keep.as_millis() as u64)
            .ignore();
        let _: Option<()> = self.ask(&put).await;
    }

    /// Lets the next one read. Not when the turn may have run out: it could be someone else's.
    pub async fn give_back(&self, lock: Lock) {
        if Instant::now() + Duration::from_secs(1) < lock.until {
            let mut drop_it = redis::pipe();
            drop_it.cmd("DEL").arg(lock.key).ignore();
            let _: Option<()> = self.ask(&drop_it).await;
        }
    }
}

/// Ages come from how long the server still keeps the value, never from two machines' clocks.
fn unpack(value: &[u8], left_ms: i64) -> Option<Remote> {
    let end = value.iter().position(|b| *b == b'\n')?;
    let mut head = std::str::from_utf8(&value[..end]).ok()?.split(' ');
    let at = head.next()?.parse().ok()?;
    let took = Duration::from_millis(head.next()?.parse().ok()?);
    let keep = Duration::from_millis(head.next()?.parse().ok()?);
    let left = Duration::from_millis(u64::try_from(left_ms).ok()?).min(keep);
    Some(Remote {
        at,
        age: took + (keep - left),
        left,
        body: value[end + 1..].to_vec(),
    })
}
