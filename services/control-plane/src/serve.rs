// SPDX-License-Identifier: AGPL-3.0-only
//! How the API listens: plain HTTP on loopback, TLS of its own, or plain HTTP behind a declared
//! TLS-terminating proxy.
//!
//! - **Loopback** (`127.0.0.1`, `::1`): plain HTTP unless TLS is configured. Development and a
//!   proxy on the same host.
//! - **Any other address** needs either TLS (`APELORA_TLS_CERT` and `APELORA_TLS_KEY`, PEM files)
//!   or `APELORA_BEHIND_PROXY=1`, the operator's statement that only a proxy that terminates TLS
//!   can reach this address. Otherwise the process refuses to start: bearer tokens would cross
//!   the network in clear text.
//!
//! TLS uses rustls (already used to reach Incus), TLS 1.2 and 1.3, HTTP/1.1 (websockets for
//! terminal sessions). Handshakes run concurrently, at most [`MAX_HANDSHAKES`] at a time, each
//! bounded by [`HANDSHAKE_TIMEOUT`], so a slow or silent client cannot hold up others.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use apelora_telemetry::Episode;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Semaphore, mpsc};
use tokio_rustls::TlsAcceptor;
use tokio_rustls::server::TlsStream;

pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
pub const MAX_HANDSHAKES: usize = 256;

/// How to serve, decided from the address and the settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Listening {
    /// Plain HTTP on a loopback address.
    Loopback,
    /// TLS terminated here, with these PEM files.
    Tls { cert: String, key: String },
    /// Plain HTTP on a reachable address, behind a TLS-terminating proxy (declared).
    BehindProxy,
}

impl Listening {
    pub fn tls(&self) -> bool {
        matches!(self, Listening::Tls { .. })
    }
}

/// Decides how to listen on `addr`, or explains why it must not.
pub fn listening(
    addr: SocketAddr,
    get: impl Fn(&str) -> Option<String>,
) -> Result<Listening, String> {
    let set = |k: &str| {
        get(k)
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty())
    };
    let behind_proxy = match set("APELORA_BEHIND_PROXY").as_deref() {
        None | Some("0" | "false" | "no") => false,
        Some("1" | "true" | "yes") => true,
        Some(other) => {
            return Err(format!(
                "APELORA_BEHIND_PROXY must be 1 (a TLS-terminating proxy is in front) or 0; got {other:?}"
            ));
        }
    };
    let tls = match (set("APELORA_TLS_CERT"), set("APELORA_TLS_KEY")) {
        (Some(cert), Some(key)) => Some(Listening::Tls { cert, key }),
        (None, None) => None,
        (Some(_), None) => return Err(
            "APELORA_TLS_CERT is set but APELORA_TLS_KEY is not; set both (PEM files) or neither"
                .into(),
        ),
        (None, Some(_)) => return Err(
            "APELORA_TLS_KEY is set but APELORA_TLS_CERT is not; set both (PEM files) or neither"
                .into(),
        ),
    };
    if let Some(t) = tls {
        if behind_proxy {
            tracing::info!(
                "APELORA_BEHIND_PROXY is set, but TLS is configured here too: serving TLS"
            );
        }
        return Ok(t);
    }
    if addr.ip().is_loopback() {
        return Ok(Listening::Loopback);
    }
    if behind_proxy {
        return Ok(Listening::BehindProxy);
    }
    Err(format!(
        "refusing to serve plain HTTP on {addr}: bearer tokens would cross the network unencrypted. \
         Either set APELORA_TLS_CERT and APELORA_TLS_KEY (PEM certificate chain and private key), \
         or put a TLS-terminating proxy in front and set APELORA_BEHIND_PROXY=1 \
         (and APELORA_TRUSTED_PROXIES to its address), or listen on 127.0.0.1"
    ))
}

// ---- the web certificate, reloaded without a restart --------------------------------------------

/// What a reload replaced.
#[derive(Debug, Clone)]
pub struct Change {
    pub previous: apelora_tls::CertificateInfo,
    pub current: apelora_tls::CertificateInfo,
}

/// The outcome of one reload the watcher reports.
#[derive(Debug, Clone)]
pub enum Reload {
    /// The new certificate is in use for new connections.
    Reloaded {
        trigger: &'static str,
        change: Box<Change>,
    },
    /// The files were refused; the previous certificate stays in use.
    Refused {
        trigger: &'static str,
        error: String,
    },
    /// Asked to reload, and the files hold the certificate already in use.
    Unchanged { trigger: &'static str },
}

/// What is being served: the chain and key, what the chain says, and a digest of the two files
/// as they were read.
struct Served {
    certified: Arc<rustls::sign::CertifiedKey>,
    chain: Vec<apelora_tls::CertificateInfo>,
    digest: [u8; 32],
}

/// The API's own certificate (`APELORA_TLS_CERT`/`APELORA_TLS_KEY`). Every new handshake asks it
/// for the certificate, so a reload takes effect for the next connection while connections
/// already open finish on the certificate they started with. A new pair that does not parse, does
/// not match, or is outside its validity dates is refused and the old one stays.
pub struct WebCertificate {
    cert_path: String,
    key_path: String,
    served: RwLock<Served>,
    /// When (Unix seconds) and why the files on disk were last refused; cleared by a reload.
    refused: Mutex<Option<(i64, String)>>,
}

impl std::fmt::Debug for WebCertificate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never the key.
        f.debug_struct("WebCertificate")
            .field("cert_path", &self.cert_path)
            .finish_non_exhaustive()
    }
}

impl rustls::server::ResolvesServerCert for WebCertificate {
    fn resolve(
        &self,
        _hello: rustls::server::ClientHello<'_>,
    ) -> Option<Arc<rustls::sign::CertifiedKey>> {
        self.served.read().ok().map(|s| s.certified.clone())
    }
}

/// The certificate file's and the key file's contents, and a digest of both.
type Files = (Vec<u8>, Vec<u8>, [u8; 32]);

/// Both files, and a digest of their contents (to notice a change).
fn read_pair(cert_path: &str, key_path: &str) -> Result<Files, String> {
    use sha2::{Digest, Sha256};
    let c = std::fs::read(cert_path).map_err(|e| {
        format!("APELORA_TLS_CERT ({cert_path}): cannot read a PEM certificate chain: {e}")
    })?;
    let k = std::fs::read(key_path)
        .map_err(|e| format!("APELORA_TLS_KEY ({key_path}): cannot read a PEM private key: {e}"))?;
    let mut h = Sha256::new();
    h.update(&c);
    h.update([0]);
    h.update(&k);
    Ok((c, k, h.finalize().into()))
}

fn date(t: i64) -> String {
    time::OffsetDateTime::from_unix_timestamp(t)
        .map(|d| d.date().to_string())
        .unwrap_or_else(|_| t.to_string())
}

/// Parses and checks a chain and key. `now`: also refuse a certificate outside its validity
/// dates (reloads; at start there is no older certificate to keep).
fn parse_pair(
    cert_path: &str,
    key_path: &str,
    (cert_pem, key_pem, digest): Files,
    now: Option<i64>,
) -> Result<Served, String> {
    use rustls_pki_types::pem::PemObject;
    use rustls_pki_types::{CertificateDer, PrivateKeyDer};
    let chain: Vec<CertificateDer<'static>> = CertificateDer::pem_slice_iter(&cert_pem)
        .collect::<Result<_, _>>()
        .map_err(|e| {
            format!("APELORA_TLS_CERT ({cert_path}): cannot read a PEM certificate chain: {e}")
        })?;
    if chain.is_empty() {
        return Err(format!(
            "APELORA_TLS_CERT ({cert_path}): no certificate found (expected PEM \"BEGIN CERTIFICATE\")"
        ));
    }
    let described = chain
        .iter()
        .map(|c| apelora_tls::describe(c))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| format!("APELORA_TLS_CERT ({cert_path}): {e}"))?;
    let private = PrivateKeyDer::from_pem_slice(&key_pem)
        .map_err(|e| format!("APELORA_TLS_KEY ({key_path}): cannot read a PEM private key: {e}"))?;
    let provider = rustls::crypto::aws_lc_rs::default_provider();
    let pair =
        rustls::sign::CertifiedKey::from_der(chain, private, &provider).map_err(|e| match e {
            // Also what a pair says whose elliptic curve is written out as numbers.
            rustls::Error::InconsistentKeys(_) => format!(
                "APELORA_TLS_CERT ({cert_path}) and APELORA_TLS_KEY ({key_path}) do not form a \
                 usable pair: the key is another certificate's, or both were made by an openssl \
                 that writes out the curve instead of naming it, as macOS's does (make them again \
                 with -pkeyopt ec_param_enc:named_curve)"
            ),
            e => format!("APELORA_TLS_CERT/APELORA_TLS_KEY do not form a usable pair: {e}"),
        })?;
    let leaf = &described[0];
    if let Some(now) = now {
        if leaf.not_after <= now {
            return Err(format!(
                "APELORA_TLS_CERT ({cert_path}): the certificate expired on {}",
                date(leaf.not_after)
            ));
        }
        // A few minutes of clock difference between the authority and this host is normal.
        if leaf.not_before > now + 300 {
            return Err(format!(
                "APELORA_TLS_CERT ({cert_path}): the certificate is not valid until {}",
                date(leaf.not_before)
            ));
        }
    }
    Ok(Served {
        certified: Arc::new(pair),
        chain: described,
        digest,
    })
}

fn now() -> i64 {
    time::OffsetDateTime::now_utc().unix_timestamp()
}

impl WebCertificate {
    /// Reads the chain and key at start. A problem stops the start; an expired certificate is
    /// served with a warning (there is nothing older to keep).
    pub fn load(cert_path: &str, key_path: &str) -> Result<Arc<Self>, String> {
        let served = parse_pair(cert_path, key_path, read_pair(cert_path, key_path)?, None)?;
        if served.chain[0].not_after <= now() {
            tracing::warn!(cert_path, expired = %date(served.chain[0].not_after), "the API's TLS certificate has expired; replace it, it is picked up without a restart");
        }
        Ok(Arc::new(WebCertificate {
            cert_path: cert_path.to_owned(),
            key_path: key_path.to_owned(),
            served: RwLock::new(served),
            refused: Mutex::new(None),
        }))
    }

    /// The certificate file's path (`APELORA_TLS_CERT`).
    pub fn cert_path(&self) -> &str {
        &self.cert_path
    }

    /// TLS settings that ask this certificate at every handshake (HTTP/1.1 only).
    pub fn acceptor(self: &Arc<Self>) -> Result<TlsAcceptor, String> {
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let mut config = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|e| format!("TLS settings: {e}"))?
            .with_no_client_auth()
            .with_cert_resolver(self.clone());
        config.alpn_protocols = vec![b"http/1.1".to_vec()];
        Ok(TlsAcceptor::from(Arc::new(config)))
    }

    /// The chain in use, server certificate first.
    pub fn chain(&self) -> Vec<apelora_tls::CertificateInfo> {
        self.served
            .read()
            .map(|s| s.chain.clone())
            .unwrap_or_default()
    }

    /// When and why the files on disk were last refused, while the old certificate is served.
    pub fn refused(&self) -> Option<(i64, String)> {
        self.refused.lock().ok().and_then(|r| r.clone())
    }

    fn digest(&self) -> Option<[u8; 32]> {
        self.served.read().ok().map(|s| s.digest)
    }

    /// Reads the files again. `Ok(None)`: they hold the certificate already in use. `Err`: refused,
    /// and the certificate in use stays.
    pub fn reload(&self) -> Result<Option<Change>, String> {
        let result = read_pair(&self.cert_path, &self.key_path).and_then(|files| {
            if Some(files.2) == self.digest() {
                return Ok(None);
            }
            parse_pair(&self.cert_path, &self.key_path, files, Some(now())).map(Some)
        });
        let refused = |e: &String| {
            if let Ok(mut r) = self.refused.lock() {
                *r = Some((now(), e.clone()));
            }
        };
        match result {
            Ok(None) => {
                if let Ok(mut r) = self.refused.lock() {
                    *r = None;
                }
                Ok(None)
            }
            Ok(Some(new)) => {
                let current = new.chain[0].clone();
                let Ok(mut served) = self.served.write() else {
                    let e = "the certificate in use could not be replaced".to_owned();
                    refused(&e);
                    return Err(e);
                };
                let previous = served.chain[0].clone();
                *served = new;
                drop(served);
                if let Ok(mut r) = self.refused.lock() {
                    *r = None;
                }
                Ok(Some(Change { previous, current }))
            }
            Err(e) => {
                refused(&e);
                Err(e)
            }
        }
    }
}

/// Reloads `web` when its files change (checked every `every`, and only once two checks in a row
/// read the same contents, so a certificate and key written one after the other are taken
/// together) and whenever `ask` is notified (SIGHUP). Each reload and each refusal is reported
/// once; a refused pair is not tried again until the files change.
pub async fn watch(
    web: Arc<WebCertificate>,
    every: Duration,
    ask: Arc<tokio::sync::Notify>,
    report: impl Fn(&Reload),
) {
    let digest_of = |w: &WebCertificate| read_pair(&w.cert_path, &w.key_path).ok().map(|f| f.2);
    // The contents last acted on (served or refused), and those seen at the previous check.
    let mut handled = web.digest();
    let mut last = handled;
    let mut tick = tokio::time::interval(every);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let outcome = |trigger: &'static str, r: Result<Option<Change>, String>| match r {
        Ok(Some(change)) => Some(Reload::Reloaded {
            trigger,
            change: Box::new(change),
        }),
        Ok(None) => Some(Reload::Unchanged { trigger }),
        Err(error) => Some(Reload::Refused { trigger, error }),
    };
    loop {
        tokio::select! {
            _ = ask.notified() => {
                let r = web.reload();
                handled = digest_of(&web);
                last = handled;
                if let Some(o) = outcome("sighup", r) {
                    report(&o);
                }
            }
            _ = tick.tick() => {
                // Unreadable for a moment (being replaced): look again at the next check.
                let Some(now) = digest_of(&web) else { continue };
                if Some(now) == handled {
                    last = handled;
                    continue;
                }
                if Some(now) != last {
                    last = Some(now);
                    continue;
                }
                let r = web.reload();
                handled = Some(now);
                match outcome("file-change", r) {
                    Some(Reload::Unchanged { .. }) | None => {}
                    Some(o) => report(&o),
                }
            }
        }
    }
}

/// A listener that hands out connections after their TLS handshake.
pub struct TlsListener {
    ready: mpsc::Receiver<(TlsStream<TcpStream>, SocketAddr)>,
    local: SocketAddr,
}

impl TlsListener {
    pub fn new(tcp: TcpListener, acceptor: TlsAcceptor) -> std::io::Result<Self> {
        let local = tcp.local_addr()?;
        let (tx, ready) = mpsc::channel(64);
        let slots = Arc::new(Semaphore::new(MAX_HANDSHAKES));
        tokio::spawn(async move {
            // Anyone who can reach the address can make these happen, so each is reported once
            // when it starts and once when it ends, and counted (`apelora_tls_connections_dropped`).
            let (accept_failing, dropping) = (Episode::new(), Episode::new());
            loop {
                let (stream, peer) = match tcp.accept().await {
                    Ok(c) => {
                        if accept_failing.ends() {
                            tracing::info!("tls: accepting connections again");
                        }
                        c
                    }
                    Err(e) => {
                        if accept_failing.begins() {
                            tracing::warn!(error = %e, "tls: cannot accept connections; retrying");
                        } else {
                            tracing::debug!(error = %e, "tls: accept failed");
                        }
                        tokio::time::sleep(Duration::from_millis(50)).await;
                        continue;
                    }
                };
                if tx.is_closed() {
                    break;
                }
                let Ok(slot) = slots.clone().try_acquire_owned() else {
                    apelora_metrics::TLS_CONNECTIONS_DROPPED.inc(&["too_many_handshakes"]);
                    if dropping.begins() {
                        tracing::warn!(
                            client_ip = %peer.ip(),
                            limit = MAX_HANDSHAKES,
                            "tls: too many handshakes in progress; dropping new connections"
                        );
                    } else {
                        tracing::debug!(client_ip = %peer.ip(), "tls: connection dropped");
                    }
                    continue;
                };
                if dropping.ends() {
                    tracing::info!(
                        "tls: handshakes back under the limit; connections accepted again"
                    );
                }
                let (acceptor, tx) = (acceptor.clone(), tx.clone());
                tokio::spawn(async move {
                    let _slot = slot;
                    match tokio::time::timeout(HANDSHAKE_TIMEOUT, acceptor.accept(stream)).await {
                        Ok(Ok(tls)) => {
                            // Only fails when the server is shutting down.
                            let _ = tx.send((tls, peer)).await;
                        }
                        Ok(Err(e)) => {
                            apelora_metrics::TLS_CONNECTIONS_DROPPED.inc(&["failed"]);
                            tracing::debug!(client_ip = %peer.ip(), error = %e, "tls: handshake failed");
                        }
                        Err(_) => {
                            apelora_metrics::TLS_CONNECTIONS_DROPPED.inc(&["timed_out"]);
                            tracing::debug!(client_ip = %peer.ip(), "tls: handshake timed out");
                        }
                    }
                });
            }
        });
        Ok(Self { ready, local })
    }
}

impl axum::serve::Listener for TlsListener {
    type Io = TlsStream<TcpStream>;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        match self.ready.recv().await {
            Some(c) => c,
            // The accept loop ended: nothing more will come.
            None => std::future::pending().await,
        }
    }

    fn local_addr(&self) -> std::io::Result<Self::Addr> {
        Ok(self.local)
    }
}

#[cfg(test)]
mod tests;
