// SPDX-License-Identifier: AGPL-3.0-only
//! A small client for an S3-compatible object store, for volume exports with write-once
//! retention (ADR 0028, amendment 1).
//!
//! The worker signs each request itself (signature version 4, HMAC-SHA256) and sends it with the
//! HTTP client already in the tree, built through [`apelora_tls::outbound`]. It uses only the
//! calls an export needs: read the bucket's object lock settings, write an object, write one in
//! parts, read an object's size, checksum and retention back, and (for the drill's proof) try to
//! delete a version. Every object it writes carries a SHA-256 checksum and compliance-mode
//! retention until a date, so nobody, Apelora included, can delete or change it before then.
//!
//! The access key and the secret reach the worker as files (ADR 0024 decision 8). They are read
//! for each export, never logged, never put in an error, and [`Credentials`] prints neither.

use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use base64::Engine as _;
use hmac::{Hmac, KeyInit, Mac};
use sha2::{Digest as _, Sha256};
use time::OffsetDateTime;

/// How long the worker waits to connect to the store.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// How long one request may take, a part of up to [`MAX_PART`] included.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(600);
/// The smallest part the store accepts (except the last one).
pub const MIN_PART: usize = 16 * 1024 * 1024;
/// The largest part the worker sends: it holds one part in memory.
pub const MAX_PART: usize = 512 * 1024 * 1024;
/// The most parts one object may have.
pub const MAX_PARTS: u64 = 10_000;
/// The longest retention the worker accepts, in days (100 years).
pub const MAX_RETAIN_DAYS: u32 = 36_500;
/// The most of an error answer the worker reads.
const MAX_ERROR_BODY: usize = 16 * 1024;
/// The most of any other answer it reads, except an object it downloads.
const MAX_ANSWER: usize = 1024 * 1024;

/// Where exports go in the object store (`APELORA_EXPORT_STORE_*`, `APELORA_EXPORT_RETAIN_DAYS`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoreSettings {
    /// The store's address: `https://host[:port]`, or `http://` to a loopback address only.
    pub url: reqwest::Url,
    /// The bucket, which must have object lock on.
    pub bucket: String,
    /// The region the requests are signed for.
    pub region: String,
    /// The file that holds the access key id.
    pub access_key_path: PathBuf,
    /// The file that holds the secret access key.
    pub secret_key_path: PathBuf,
    /// How many days each object is retained in compliance mode.
    pub retain_days: u32,
}

impl StoreSettings {
    /// The settings, `None` when `APELORA_EXPORT_STORE_URL` is not set.
    pub fn from_env(get: impl Fn(&str) -> Option<String>) -> Result<Option<Self>, String> {
        let value = |k: &str| {
            get(k)
                .map(|v| v.trim().to_owned())
                .filter(|v| !v.is_empty())
        };
        let Some(url) = value("APELORA_EXPORT_STORE_URL") else {
            for k in [
                "APELORA_EXPORT_STORE_BUCKET",
                "APELORA_EXPORT_STORE_ACCESS_KEY_FILE",
                "APELORA_EXPORT_STORE_SECRET_KEY_FILE",
                "APELORA_EXPORT_RETAIN_DAYS",
            ] {
                if value(k).is_some() {
                    return Err(format!(
                        "{k} is set without APELORA_EXPORT_STORE_URL: set the object store's address too, or remove {k}"
                    ));
                }
            }
            return Ok(None);
        };
        let url = store_url(&url)?;
        let bucket = value("APELORA_EXPORT_STORE_BUCKET")
            .ok_or("APELORA_EXPORT_STORE_BUCKET: name the bucket exports go to")?;
        if !valid_bucket(&bucket) {
            return Err(format!(
                "APELORA_EXPORT_STORE_BUCKET: {bucket:?} is not a bucket name (3 to 63 lowercase letters, digits, dots and hyphens, starting and ending with a letter or digit)"
            ));
        }
        let region = value("APELORA_EXPORT_STORE_REGION").unwrap_or_else(|| "us-east-1".into());
        if region.len() > 64
            || !region
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        {
            return Err(format!(
                "APELORA_EXPORT_STORE_REGION: {region:?} is not a region name (lowercase letters, digits and hyphens)"
            ));
        }
        let path = |k: &str| -> Result<PathBuf, String> {
            let p = PathBuf::from(value(k).ok_or_else(|| {
                format!("{k}: name the file that holds it (the store's credentials reach the worker as files)")
            })?);
            if !p.is_absolute() {
                return Err(format!("{k}: give an absolute path, not {}", p.display()));
            }
            Ok(p)
        };
        let access_key_path = path("APELORA_EXPORT_STORE_ACCESS_KEY_FILE")?;
        let secret_key_path = path("APELORA_EXPORT_STORE_SECRET_KEY_FILE")?;
        let retain_days = value("APELORA_EXPORT_RETAIN_DAYS")
            .ok_or("APELORA_EXPORT_RETAIN_DAYS: say how many days each export is kept, write-once, in the object store")?;
        let retain_days = retain_days
            .parse::<u32>()
            .ok()
            .filter(|d| (1..=MAX_RETAIN_DAYS).contains(d))
            .ok_or_else(|| {
                format!(
                    "APELORA_EXPORT_RETAIN_DAYS: a whole number of days from 1 to {MAX_RETAIN_DAYS}, not {retain_days:?}"
                )
            })?;
        Ok(Some(Self {
            url,
            bucket,
            region,
            access_key_path,
            secret_key_path,
            retain_days,
        }))
    }

    /// The date an object written at `now` is retained until, to the second.
    pub fn retain_until(&self, now: OffsetDateTime) -> OffsetDateTime {
        (now + time::Duration::days(i64::from(self.retain_days)))
            .replace_nanosecond(0)
            .unwrap_or(now)
    }
}

/// Checks the store's address: https, or http to a loopback address (a gateway on the same host);
/// no user, path, query or fragment.
fn store_url(text: &str) -> Result<reqwest::Url, String> {
    let url = reqwest::Url::parse(text).map_err(|e| {
        format!("APELORA_EXPORT_STORE_URL: not an address ({e}); give https://host[:port]")
    })?;
    let host = url.host_str().unwrap_or_default();
    let loopback = host == "localhost"
        || host
            .trim_start_matches('[')
            .trim_end_matches(']')
            .parse::<std::net::IpAddr>()
            .is_ok_and(|a| a.is_loopback());
    match url.scheme() {
        "https" => {}
        "http" if loopback => {}
        _ => {
            return Err(
                "APELORA_EXPORT_STORE_URL: use https (http only to a loopback address, for a gateway on this host)".into(),
            );
        }
    }
    if host.is_empty()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err("APELORA_EXPORT_STORE_URL: give only https://host[:port], without a user, path or query (the bucket is APELORA_EXPORT_STORE_BUCKET)".into());
    }
    Ok(url)
}

/// A bucket name the store accepts in a path.
pub fn valid_bucket(name: &str) -> bool {
    let b = name.as_bytes();
    (3..=63).contains(&b.len())
        && b.iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'.' || *c == b'-')
        && b.first().is_some_and(u8::is_ascii_alphanumeric)
        && b.last().is_some_and(u8::is_ascii_alphanumeric)
        && !name.contains("..")
}

/// The store's access key id and secret, read from their files. Neither is ever printed.
#[derive(Clone)]
pub struct Credentials {
    access_key_id: String,
    secret_access_key: String,
}

impl std::fmt::Debug for Credentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Credentials(not shown)")
    }
}

impl Credentials {
    /// For tests: credentials given directly.
    pub fn new(access_key_id: &str, secret_access_key: &str) -> Self {
        Self {
            access_key_id: access_key_id.to_owned(),
            secret_access_key: secret_access_key.to_owned(),
        }
    }

    /// Reads both files. Refuses a file that is not a regular file, that anyone but its owner
    /// and group may read or write, that is empty, or that holds more than one word. Errors name
    /// the setting and the path, never the content.
    pub fn read(s: &StoreSettings) -> Result<Self, String> {
        Ok(Self {
            access_key_id: read_credential_file(
                "APELORA_EXPORT_STORE_ACCESS_KEY_FILE",
                &s.access_key_path,
            )?,
            secret_access_key: read_credential_file(
                "APELORA_EXPORT_STORE_SECRET_KEY_FILE",
                &s.secret_key_path,
            )?,
        })
    }
}

fn read_credential_file(setting: &str, path: &Path) -> Result<String, String> {
    let shown = path.display();
    let meta = std::fs::metadata(path)
        .map_err(|e| format!("{setting}: cannot read {shown}: {}", e.kind()))?;
    if !meta.is_file() {
        return Err(format!("{setting}: {shown} is not a regular file"));
    }
    if meta.mode() & 0o007 != 0 {
        return Err(format!(
            "{setting}: {shown} can be read or changed by every user of this host; make it readable by the worker only (mode 0600, or 0640 with the worker's group)"
        ));
    }
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("{setting}: cannot read {shown}: {}", e.kind()))?;
    let value = text.trim();
    if value.is_empty() || value.contains(char::is_whitespace) || value.len() > 256 {
        return Err(format!(
            "{setting}: {shown} must hold exactly one value on one line"
        ));
    }
    Ok(value.to_owned())
}

/// Lowercase hexadecimal.
pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Standard base64, as checksum headers carry it.
pub fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

/// The store's checksum of an object written in parts: SHA-256 of the parts' SHA-256 digests
/// one after the other, in base64, with `-<number of parts>`.
pub fn composite_sha256(parts: &[[u8; 32]]) -> String {
    let mut h = Sha256::new();
    for p in parts {
        h.update(p);
    }
    format!("{}-{}", b64(&h.finalize()), parts.len())
}

/// Percent-encodes `s` as signature version 4 asks: letters, digits and `-._~` stay, and `/`
/// stays when `keep_slash` (object keys in a path).
pub fn uri_encode(s: &str, keep_slash: bool) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) || (keep_slash && b == b'/') {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn hmac(key: &[u8], data: &[u8]) -> Vec<u8> {
    let mut m =
        <Hmac<Sha256> as KeyInit>::new_from_slice(key).expect("HMAC takes keys of any length");
    m.update(data);
    m.finalize().into_bytes().to_vec()
}

/// One request to sign.
pub struct ToSign<'a> {
    pub method: &'a str,
    /// `host[:port]`, as sent in the `Host` header.
    pub host: &'a str,
    /// The path, already encoded.
    pub path: &'a str,
    /// The query's pairs, not encoded; a key alone has an empty value.
    pub query: &'a [(&'a str, &'a str)],
    /// The headers besides `host`, `x-amz-date` and `x-amz-content-sha256`, lowercase names.
    pub headers: &'a [(&'a str, &'a str)],
    /// The body's SHA-256 in hexadecimal.
    pub payload_sha256: &'a str,
    pub at: OffsetDateTime,
    pub region: &'a str,
}

/// What a signed request sends: the encoded query, and the headers to add, `authorization`
/// among them.
#[derive(Debug, PartialEq, Eq)]
pub struct Signed {
    pub query: String,
    pub headers: Vec<(String, String)>,
}

/// Signs a request with signature version 4 for the `s3` service.
pub fn sign(r: &ToSign<'_>, c: &Credentials) -> Signed {
    let date = format!(
        "{:04}{:02}{:02}",
        r.at.year(),
        u8::from(r.at.month()),
        r.at.day()
    );
    let stamp = format!(
        "{date}T{:02}{:02}{:02}Z",
        r.at.hour(),
        r.at.minute(),
        r.at.second()
    );
    let mut query: Vec<(String, String)> = r
        .query
        .iter()
        .map(|(k, v)| (uri_encode(k, false), uri_encode(v, false)))
        .collect();
    query.sort();
    let query = query
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("&");
    let mut headers: Vec<(String, String)> = r
        .headers
        .iter()
        .map(|(k, v)| (k.to_ascii_lowercase(), v.trim().to_owned()))
        .collect();
    headers.push(("host".into(), r.host.to_owned()));
    headers.push(("x-amz-content-sha256".into(), r.payload_sha256.to_owned()));
    headers.push(("x-amz-date".into(), stamp.clone()));
    headers.sort();
    let canonical_headers: String = headers.iter().map(|(k, v)| format!("{k}:{v}\n")).collect();
    let signed_headers = headers
        .iter()
        .map(|(k, _)| k.as_str())
        .collect::<Vec<_>>()
        .join(";");
    let canonical = format!(
        "{}\n{}\n{}\n{}\n{}\n{}",
        r.method, r.path, query, canonical_headers, signed_headers, r.payload_sha256
    );
    let scope = format!("{date}/{}/s3/aws4_request", r.region);
    let to_sign = format!(
        "AWS4-HMAC-SHA256\n{stamp}\n{scope}\n{}",
        hex(&Sha256::digest(canonical.as_bytes()))
    );
    let key = [r.region.as_bytes(), b"s3", b"aws4_request"].iter().fold(
        hmac(
            format!("AWS4{}", c.secret_access_key).as_bytes(),
            date.as_bytes(),
        ),
        |k, part| hmac(&k, part),
    );
    let signature = hex(&hmac(&key, to_sign.as_bytes()));
    let mut out: Vec<(String, String)> = headers.into_iter().filter(|(k, _)| k != "host").collect();
    out.push((
        "authorization".into(),
        format!(
            "AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={signed_headers}, Signature={signature}",
            c.access_key_id
        ),
    ));
    Signed {
        query,
        headers: out,
    }
}

/// The text of the first `<name>` element in `xml`, unescaped.
pub fn xml_text(xml: &str, name: &str) -> Option<String> {
    let open = format!("<{name}>");
    let close = format!("</{name}>");
    let start = xml.find(&open)? + open.len();
    let end = start + xml[start..].find(&close)?;
    Some(
        xml[start..end]
            .replace("&quot;", "\"")
            .replace("&apos;", "'")
            .replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&amp;", "&"),
    )
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn rfc3339(at: OffsetDateTime) -> String {
    at.format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_default()
}

/// One part written.
#[derive(Debug, Clone)]
pub struct Part {
    pub number: u32,
    pub etag: String,
    pub sha256: [u8; 32],
}

/// An object as the store describes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObjectInfo {
    pub length: u64,
    /// The `x-amz-checksum-sha256` the store returned, if any.
    pub sha256: Option<String>,
    pub version: Option<String>,
}

/// An object's retention as the store reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Retention {
    pub mode: String,
    pub until: OffsetDateTime,
}

/// A refusal the store answered, with its code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    pub status: u16,
    pub code: String,
    pub message: String,
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.message.is_empty() {
            write!(f, "{} (HTTP {})", self.code, self.status)
        } else {
            write!(f, "{}: {} (HTTP {})", self.code, self.message, self.status)
        }
    }
}

/// Why a request did not succeed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoreError {
    /// The store could not be reached or the answer could not be read.
    Transport(String),
    /// The store answered with a refusal.
    Refused(Refusal),
}

impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Transport(t) => f.write_str(t),
            Self::Refused(r) => r.fmt(f),
        }
    }
}

type Answer = (reqwest::StatusCode, reqwest::header::HeaderMap, Vec<u8>);

/// The object store client for one bucket.
#[derive(Clone)]
pub struct Store {
    http: reqwest::Client,
    url: reqwest::Url,
    host: String,
    bucket: String,
    region: String,
    credentials: Credentials,
}

impl std::fmt::Debug for Store {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Store")
            .field("host", &self.host)
            .field("bucket", &self.bucket)
            .finish_non_exhaustive()
    }
}

impl Store {
    /// A client for the settings' bucket with these credentials: outbound TLS through the
    /// shared trust bundle (`APELORA_CA_BUNDLE`, installed at start), no redirects.
    pub fn new(s: &StoreSettings, credentials: Credentials) -> Result<Self, String> {
        Self::with_trust(s, credentials, apelora_tls::installed())
    }

    /// [`Self::new`] with the authorities of `bundle` added to the system's, instead of the
    /// installed bundle: for tests, which cannot install one per test.
    pub fn with_trust(
        s: &StoreSettings,
        credentials: Credentials,
        bundle: &apelora_tls::Bundle,
    ) -> Result<Self, String> {
        let http = bundle
            .merge_into(reqwest::Client::builder())
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(REQUEST_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| format!("cannot build the object store client: {}", e.without_url()))?;
        let host = match s.url.port() {
            Some(p) => format!("{}:{p}", s.url.host_str().unwrap_or_default()),
            None => s.url.host_str().unwrap_or_default().to_owned(),
        };
        Ok(Self {
            http,
            url: s.url.clone(),
            host,
            bucket: s.bucket.clone(),
            region: s.region.clone(),
            credentials,
        })
    }

    /// The bucket's name.
    pub fn bucket(&self) -> &str {
        &self.bucket
    }

    async fn send(
        &self,
        method: reqwest::Method,
        key: Option<&str>,
        query: &[(&str, &str)],
        headers: &[(&str, &str)],
        body: Vec<u8>,
    ) -> Result<Answer, StoreError> {
        self.send_reading(method, key, query, headers, body, false)
            .await
    }

    /// [`Self::send`], reading a successful answer whole when `whole`.
    async fn send_reading(
        &self,
        method: reqwest::Method,
        key: Option<&str>,
        query: &[(&str, &str)],
        headers: &[(&str, &str)],
        body: Vec<u8>,
        whole: bool,
    ) -> Result<Answer, StoreError> {
        let path = match key {
            Some(k) => format!("/{}/{}", self.bucket, uri_encode(k, true)),
            None => format!("/{}", self.bucket),
        };
        let payload = hex(&Sha256::digest(&body));
        let signed = sign(
            &ToSign {
                method: method.as_str(),
                host: &self.host,
                path: &path,
                query,
                headers,
                payload_sha256: &payload,
                at: OffsetDateTime::now_utc(),
                region: &self.region,
            },
            &self.credentials,
        );
        let mut url = self.url.clone();
        url.set_path(&path);
        url.set_query((!signed.query.is_empty()).then_some(signed.query.as_str()));
        let mut req = self.http.request(method, url).body(body);
        for (k, v) in &signed.headers {
            req = req.header(k.as_str(), v.as_str());
        }
        let res = req
            .send()
            .await
            .map_err(|e| StoreError::Transport(transport(&e, &self.url)))?;
        let status = res.status();
        let headers = res.headers().clone();
        let mut body = Vec::new();
        let mut res = res;
        while let Some(chunk) = res
            .chunk()
            .await
            .map_err(|e| StoreError::Transport(transport(&e, &self.url)))?
        {
            // A refusal is read only so far, and so is any other answer except an object
            // downloaded on purpose: a store that answers with more cannot fill the memory.
            let limit = match (status.is_success(), whole) {
                (true, true) => usize::MAX,
                (true, false) => MAX_ANSWER,
                (false, _) => MAX_ERROR_BODY,
            };
            if body.len() < limit {
                body.extend_from_slice(&chunk);
            }
        }
        if !status.is_success() {
            return Err(StoreError::Refused(refusal(status, &body)));
        }
        Ok((status, headers, body))
    }

    /// Checks the bucket has object lock on; refuses otherwise.
    pub async fn check_object_lock(&self) -> Result<(), String> {
        let lock = self
            .send(
                reqwest::Method::GET,
                None,
                &[("object-lock", "")],
                &[],
                Vec::new(),
            )
            .await;
        match lock {
            Ok((_, _, body)) => {
                let text = String::from_utf8_lossy(&body);
                if xml_text(&text, "ObjectLockEnabled").as_deref() == Some("Enabled") {
                    Ok(())
                } else {
                    Err(no_lock(&self.bucket))
                }
            }
            Err(StoreError::Refused(r))
                if r.status == 404 && r.code.contains("ObjectLockConfiguration") =>
            {
                Err(no_lock(&self.bucket))
            }
            Err(e) => Err(format!(
                "the object store did not say whether bucket {} has object lock: {e}",
                self.bucket
            )),
        }
    }

    fn lock_headers(until: &str) -> [(&'static str, &str); 2] {
        [
            ("x-amz-object-lock-mode", "COMPLIANCE"),
            ("x-amz-object-lock-retain-until-date", until),
        ]
    }

    /// Writes a small object with its SHA-256 and compliance-mode retention until `until`.
    /// Returns its version.
    pub async fn put_object(
        &self,
        key: &str,
        body: Vec<u8>,
        content_type: &str,
        until: OffsetDateTime,
    ) -> Result<Option<String>, String> {
        let sum = b64(&Sha256::digest(&body));
        let until = rfc3339(until);
        let mut headers = vec![
            ("content-type", content_type),
            ("x-amz-checksum-sha256", sum.as_str()),
        ];
        headers.extend(Self::lock_headers(&until));
        let (_, h, _) = self
            .send(reqwest::Method::PUT, Some(key), &[], &headers, body)
            .await
            .map_err(|e| format!("the object store refused to write {key}: {e}"))?;
        if let Some(echo) = header(&h, "x-amz-checksum-sha256")
            && echo != sum
        {
            return Err(format!(
                "the object store recorded another SHA-256 for {key} than the one sent"
            ));
        }
        Ok(header(&h, "x-amz-version-id"))
    }

    /// Starts an object written in parts, with SHA-256 checksums and compliance-mode retention
    /// until `until`. Returns the upload's id.
    pub async fn start_upload(&self, key: &str, until: OffsetDateTime) -> Result<String, String> {
        let until = rfc3339(until);
        let mut headers = vec![
            ("content-type", "application/octet-stream"),
            ("x-amz-checksum-algorithm", "SHA256"),
        ];
        headers.extend(Self::lock_headers(&until));
        let (_, _, body) = self
            .send(
                reqwest::Method::POST,
                Some(key),
                &[("uploads", "")],
                &headers,
                Vec::new(),
            )
            .await
            .map_err(|e| format!("the object store refused to start writing {key}: {e}"))?;
        xml_text(&String::from_utf8_lossy(&body), "UploadId")
            .filter(|id| !id.is_empty())
            .ok_or_else(|| format!("the object store started writing {key} without an upload id"))
    }

    /// Writes part `number` (from 1) of an upload with its SHA-256.
    pub async fn upload_part(
        &self,
        key: &str,
        upload: &str,
        number: u32,
        body: Vec<u8>,
    ) -> Result<Part, String> {
        let digest: [u8; 32] = Sha256::digest(&body).into();
        let sum = b64(&digest);
        let n = number.to_string();
        let (_, h, _) = self
            .send(
                reqwest::Method::PUT,
                Some(key),
                &[("partNumber", &n), ("uploadId", upload)],
                &[("x-amz-checksum-sha256", &sum)],
                body,
            )
            .await
            .map_err(|e| format!("the object store refused part {number} of {key}: {e}"))?;
        if let Some(echo) = header(&h, "x-amz-checksum-sha256")
            && echo != sum
        {
            return Err(format!(
                "the object store recorded another SHA-256 for part {number} of {key}"
            ));
        }
        let etag = header(&h, "etag").ok_or_else(|| {
            format!("the object store wrote part {number} of {key} without an ETag")
        })?;
        Ok(Part {
            number,
            etag,
            sha256: digest,
        })
    }

    /// Completes an upload from its parts. Returns the object's version.
    pub async fn complete_upload(
        &self,
        key: &str,
        upload: &str,
        parts: &[Part],
    ) -> Result<Option<String>, String> {
        let mut xml = String::from(
            "<CompleteMultipartUpload xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\">",
        );
        for p in parts {
            xml.push_str(&format!(
                "<Part><PartNumber>{}</PartNumber><ETag>{}</ETag><ChecksumSHA256>{}</ChecksumSHA256></Part>",
                p.number,
                xml_escape(&p.etag),
                b64(&p.sha256)
            ));
        }
        xml.push_str("</CompleteMultipartUpload>");
        let (status, h, body) = self
            .send(
                reqwest::Method::POST,
                Some(key),
                &[("uploadId", upload)],
                &[("content-type", "application/xml")],
                xml.into_bytes(),
            )
            .await
            .map_err(|e| format!("the object store refused to complete {key}: {e}"))?;
        // A store may answer 200 and put its refusal in the body.
        let text = String::from_utf8_lossy(&body);
        if text.contains("<Error>") {
            return Err(format!(
                "the object store refused to complete {key}: {}",
                refusal(status, &body)
            ));
        }
        Ok(header(&h, "x-amz-version-id"))
    }

    /// Abandons an upload, so its parts do not stay in the bucket. Failures are only logged.
    pub async fn abort_upload(&self, key: &str, upload: &str) {
        if let Err(e) = self
            .send(
                reqwest::Method::DELETE,
                Some(key),
                &[("uploadId", upload)],
                &[],
                Vec::new(),
            )
            .await
        {
            tracing::warn!(bucket = %self.bucket, key, error = %e, "export: an unfinished upload could not be abandoned; the bucket's rule for unfinished uploads removes its parts");
        }
    }

    /// An object's size, SHA-256 checksum and version, as the store reports them.
    pub async fn head(&self, key: &str, version: Option<&str>) -> Result<ObjectInfo, StoreError> {
        let query: Vec<(&str, &str)> = version.map(|v| ("versionId", v)).into_iter().collect();
        let (_, h, _) = self
            .send(
                reqwest::Method::HEAD,
                Some(key),
                &query,
                &[("x-amz-checksum-mode", "ENABLED")],
                Vec::new(),
            )
            .await?;
        Ok(ObjectInfo {
            length: header(&h, "content-length")
                .and_then(|l| l.parse().ok())
                .unwrap_or(0),
            sha256: header(&h, "x-amz-checksum-sha256"),
            version: header(&h, "x-amz-version-id"),
        })
    }

    /// An object's retention, as the store reports it.
    pub async fn retention(&self, key: &str, version: Option<&str>) -> Result<Retention, String> {
        let mut query = vec![("retention", "")];
        if let Some(v) = version {
            query.push(("versionId", v));
        }
        let (_, _, body) = self
            .send(reqwest::Method::GET, Some(key), &query, &[], Vec::new())
            .await
            .map_err(|e| format!("the object store did not give the retention of {key}: {e}"))?;
        let text = String::from_utf8_lossy(&body);
        let mode = xml_text(&text, "Mode").unwrap_or_default();
        let until = xml_text(&text, "RetainUntilDate")
            .and_then(|d| {
                OffsetDateTime::parse(d.trim(), &time::format_description::well_known::Rfc3339).ok()
            })
            .ok_or_else(|| format!("the object store gave {key} no retention date"))?;
        Ok(Retention { mode, until })
    }

    /// Reads an object version whole (small objects: the manifest, the checksum file).
    pub async fn get(&self, key: &str, version: Option<&str>) -> Result<Vec<u8>, StoreError> {
        let query: Vec<(&str, &str)> = version.map(|v| ("versionId", v)).into_iter().collect();
        let (_, _, body) = self
            .send_reading(
                reqwest::Method::GET,
                Some(key),
                &query,
                &[],
                Vec::new(),
                true,
            )
            .await?;
        Ok(body)
    }

    /// Asks the store to delete one version (the drill's proof that it refuses while the
    /// retention runs). Apelora never deletes exports from the store otherwise.
    pub async fn delete_version(&self, key: &str, version: &str) -> Result<(), StoreError> {
        self.send(
            reqwest::Method::DELETE,
            Some(key),
            &[("versionId", version)],
            &[],
            Vec::new(),
        )
        .await
        .map(|_| ())
    }

    /// Asks the store to shorten a version's retention (the drill's proof that compliance mode
    /// refuses it).
    pub async fn shorten_retention(
        &self,
        key: &str,
        version: &str,
        until: OffsetDateTime,
    ) -> Result<(), StoreError> {
        let xml = format!(
            "<Retention xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\"><Mode>COMPLIANCE</Mode><RetainUntilDate>{}</RetainUntilDate></Retention>",
            rfc3339(until)
        );
        let sum = b64(&Sha256::digest(xml.as_bytes()));
        self.send(
            reqwest::Method::PUT,
            Some(key),
            &[("retention", ""), ("versionId", version)],
            &[
                ("content-type", "application/xml"),
                ("x-amz-checksum-sha256", &sum),
                ("x-amz-bypass-governance-retention", "true"),
            ],
            xml.into_bytes(),
        )
        .await
        .map(|_| ())
    }
}

fn no_lock(bucket: &str) -> String {
    format!(
        "bucket {bucket} does not have object lock on: exports to an object store must be write-once; create a bucket with object lock enabled (it cannot be added to most existing buckets) and point APELORA_EXPORT_STORE_BUCKET at it. Nothing was exported"
    )
}

fn header(h: &reqwest::header::HeaderMap, name: &str) -> Option<String> {
    h.get(name)
        .and_then(|v| v.to_str().ok())
        .map(|v| v.trim().to_owned())
}

/// What a failed request says, without its URL. A refused certificate says which setting
/// fixes it (ADR 0028 amendment 2), not the TLS library's words.
fn transport(e: &reqwest::Error, store: &reqwest::Url) -> String {
    use apelora_tls::CertificateRefusal as R;
    let host = store.host_str().unwrap_or_default();
    if let Some(refusal) = apelora_tls::certificate_refusal(e) {
        return match refusal {
            R::Untrusted => format!(
                "the object store's certificate is not signed by an authority this worker trusts: put the certificate of the authority that signed it (PEM) in the file {} names, then restart the worker",
                apelora_tls::CA_BUNDLE
            ),
            R::WrongName => format!(
                "the object store's certificate does not name {host}: give the host name it was issued for in APELORA_EXPORT_STORE_URL, or have the store's certificate cover {host}"
            ),
            R::OutsideValidity => "the object store's certificate has expired or is not valid yet: have it renewed (or check this host's clock)".into(),
            R::Other(why) => format!("the object store's certificate was refused: {why}"),
        };
    }
    let what = if e.is_timeout() {
        "did not answer in time"
    } else if e.is_connect() {
        "could not be reached"
    } else {
        "did not complete the request"
    };
    let mut detail = String::new();
    let mut source = std::error::Error::source(e);
    while let Some(s) = source {
        detail = s.to_string();
        source = s.source();
    }
    if detail.is_empty() {
        format!("the object store {what}")
    } else {
        format!("the object store {what}: {detail}")
    }
}

fn refusal(status: reqwest::StatusCode, body: &[u8]) -> Refusal {
    let text = String::from_utf8_lossy(&body[..body.len().min(MAX_ERROR_BODY)]);
    let clean = |s: String| -> String {
        s.chars()
            .filter(|c| !c.is_control())
            .take(300)
            .collect::<String>()
    };
    Refusal {
        status: status.as_u16(),
        code: xml_text(&text, "Code")
            .map(clean)
            .unwrap_or_else(|| status.canonical_reason().unwrap_or("Error").to_owned()),
        message: xml_text(&text, "Message").map(clean).unwrap_or_default(),
    }
}

#[cfg(test)]
#[path = "objectstore_tests.rs"]
mod tests;
