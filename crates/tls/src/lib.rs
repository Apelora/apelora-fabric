// SPDX-License-Identifier: AGPL-3.0-only
//! Apelora on the organisation's PKI (ADR 0019, design `docs/design/certificates-and-names.md`
//! §3.4): one trust bundle for every outbound TLS connection, and reading certificates for the
//! certificate list.
//!
//! **The bundle.** `APELORA_CA_BUNDLE` names a PEM file of extra certificate authorities. Every
//! outbound HTTPS client Apelora builds adds them to the system's trusted roots
//! ([`outbound`]). A setting for one integration (`APELORA_MAAS_CA`, a directory's pasted
//! authority, a BMC's `ca`) overrides the bundle for that integration ([`outbound_with`]). Incus
//! in CA mode trusts the bundle *only*, never the system roots ([`Bundle::only`]).
//!
//! The bundle is read once, when a service starts ([`Bundle::from_env`], then [`install`]): a
//! changed bundle needs a restart. Certificates renewed by an authority already in it need
//! nothing.

use std::sync::OnceLock;

use rustls_pki_types::CertificateDer;
use rustls_pki_types::pem::PemObject;

/// The setting that names the bundle file.
pub const CA_BUNDLE: &str = "APELORA_CA_BUNDLE";

/// Most certificates a bundle may hold. An operating system's whole store is about 150; a
/// bundle is the organisation's own authorities, so this is generous.
pub const MAX_BUNDLE_CERTIFICATES: usize = 500;

/// The extra authorities from `APELORA_CA_BUNDLE` (empty when it is not set).
#[derive(Clone, Default)]
pub struct Bundle {
    path: Option<String>,
    certs: Vec<CertificateDer<'static>>,
}

impl std::fmt::Debug for Bundle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Bundle")
            .field("path", &self.path)
            .field("certificates", &self.certs.len())
            .finish()
    }
}

impl Bundle {
    /// Reads `APELORA_CA_BUNDLE`. Not set or empty: an empty bundle. Set: the file must be
    /// readable and hold 1 to [`MAX_BUNDLE_CERTIFICATES`] certificates and no private key;
    /// otherwise the service must refuse to start with the returned message.
    pub fn from_env(get: impl Fn(&str) -> Option<String>) -> Result<Bundle, String> {
        let Some(path) = get(CA_BUNDLE)
            .map(|p| p.trim().to_owned())
            .filter(|p| !p.is_empty())
        else {
            return Ok(Bundle::default());
        };
        let pem =
            std::fs::read(&path).map_err(|e| format!("{CA_BUNDLE}: cannot read {path}: {e}"))?;
        Bundle::from_pem(&path, &pem)
    }

    /// A bundle from PEM text; `path` is only for messages and the certificate list.
    pub fn from_pem(path: &str, pem: &[u8]) -> Result<Bundle, String> {
        let bad = |why: String| format!("{CA_BUNDLE} ({path}): {why}");
        if rustls_pki_types::PrivateKeyDer::from_pem_slice(pem).is_ok() {
            return Err(bad(
                "the file holds a private key; the bundle holds only certificates".into(),
            ));
        }
        let certs: Vec<CertificateDer<'static>> = CertificateDer::pem_slice_iter(pem)
            .collect::<Result<_, _>>()
            .map_err(|e| bad(format!("cannot read a PEM certificate: {e}")))?;
        if certs.is_empty() {
            return Err(bad(
                "no certificate found (expected PEM \"BEGIN CERTIFICATE\" blocks)".into(),
            ));
        }
        if certs.len() > MAX_BUNDLE_CERTIFICATES {
            return Err(bad(format!(
                "{} certificates; at most {MAX_BUNDLE_CERTIFICATES}",
                certs.len()
            )));
        }
        for (i, c) in certs.iter().enumerate() {
            describe(c).map_err(|e| bad(format!("certificate {}: {e}", i + 1)))?;
            let mut store = rustls::RootCertStore::empty();
            store
                .add(c.clone())
                .map_err(|e| bad(format!("certificate {} cannot be trusted: {e}", i + 1)))?;
        }
        Ok(Bundle {
            path: Some(path.to_owned()),
            certs,
        })
    }

    pub fn is_empty(&self) -> bool {
        self.certs.is_empty()
    }

    /// The file it was read from, when set.
    pub fn path(&self) -> Option<&str> {
        self.path.as_deref()
    }

    pub fn certificates(&self) -> &[CertificateDer<'static>] {
        &self.certs
    }

    /// The bundle's authorities as reqwest certificates.
    pub fn reqwest_certificates(&self) -> Vec<reqwest::Certificate> {
        self.certs
            .iter()
            .filter_map(|c| reqwest::Certificate::from_der(c.as_ref()).ok())
            .collect()
    }

    /// Adds the bundle to the system roots the client trusts (no change when empty).
    pub fn merge_into(&self, b: reqwest::ClientBuilder) -> reqwest::ClientBuilder {
        if self.is_empty() {
            b
        } else {
            b.tls_certs_merge(self.reqwest_certificates())
        }
    }

    /// Trusts the bundle and nothing else (Incus in CA mode). Refused when the bundle is empty:
    /// a client that trusts nothing cannot connect, and the message says which setting is missing.
    pub fn only(&self, b: reqwest::ClientBuilder) -> Result<reqwest::ClientBuilder, String> {
        if self.is_empty() {
            return Err(format!(
                "{CA_BUNDLE} is not set, so there is nothing to trust"
            ));
        }
        Ok(b.tls_certs_only(self.reqwest_certificates()))
    }

    /// The bundle alone as a rustls root store (Incus in CA mode, for websockets).
    pub fn root_store(&self) -> rustls::RootCertStore {
        let mut roots = rustls::RootCertStore::empty();
        roots.add_parsable_certificates(self.certs.iter().cloned());
        roots
    }
}

static INSTALLED: OnceLock<Bundle> = OnceLock::new();

/// Makes `bundle` the one every outbound client of this process uses. Call it once, at start,
/// before any client is built. Returns `false` (and changes nothing) when one is already set.
pub fn install(bundle: Bundle) -> bool {
    INSTALLED.set(bundle).is_ok()
}

/// The bundle [`install`] set; empty before that, and in tests that set none.
pub fn installed() -> &'static Bundle {
    static EMPTY: OnceLock<Bundle> = OnceLock::new();
    INSTALLED
        .get()
        .unwrap_or_else(|| EMPTY.get_or_init(Bundle::default))
}

/// An outbound client builder that trusts the system roots and the installed bundle.
pub fn outbound(b: reqwest::ClientBuilder) -> reqwest::ClientBuilder {
    installed().merge_into(b)
}

/// Like [`outbound`], except that an integration's own authority, when set, replaces the bundle
/// for that integration: the system roots and `specific`.
pub fn outbound_with(
    b: reqwest::ClientBuilder,
    specific: Option<Vec<reqwest::Certificate>>,
) -> reqwest::ClientBuilder {
    match specific {
        Some(certs) => b.tls_certs_merge(certs),
        None => outbound(b),
    }
}

// ---- refused certificates -------------------------------------------------------------------

/// Why an outbound connection refused the server's certificate, so a client can say which
/// setting fixes it instead of repeating the TLS library's words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CertificateRefusal {
    /// No authority the client trusts signed it (or its signature does not verify): the
    /// authority belongs in [`CA_BUNDLE`] (or the integration's own setting).
    Untrusted,
    /// It does not name the host the client connected to.
    WrongName,
    /// It has expired or is not valid yet.
    OutsideValidity,
    /// Another refusal, in the TLS library's words.
    Other(String),
}

/// The certificate refusal behind a failed connection, found anywhere in `error`'s chain of
/// causes (an HTTP client's error, or an I/O error that wraps the TLS one). `None` when the
/// connection failed for another reason.
pub fn certificate_refusal(
    error: &(dyn std::error::Error + 'static),
) -> Option<CertificateRefusal> {
    use rustls::CertificateError as C;
    match tls_error(error)? {
        rustls::Error::InvalidCertificate(c) => Some(match c {
            C::UnknownIssuer | C::BadSignature => CertificateRefusal::Untrusted,
            C::NotValidForName | C::NotValidForNameContext { .. } => CertificateRefusal::WrongName,
            C::Expired
            | C::ExpiredContext { .. }
            | C::NotValidYet
            | C::NotValidYetContext { .. } => CertificateRefusal::OutsideValidity,
            other => CertificateRefusal::Other(other.to_string()),
        }),
        _ => None,
    }
}

/// The TLS error in `error`'s chain of causes. An I/O error's `source` skips the error it wraps
/// (an HTTP client's connection error is an I/O error around an I/O error around the TLS one),
/// so each wrapped error is looked into as well.
fn tls_error<'a>(error: &'a (dyn std::error::Error + 'static)) -> Option<&'a rustls::Error> {
    let mut cause = Some(error);
    while let Some(e) = cause {
        if let Some(tls) = e.downcast_ref::<rustls::Error>() {
            return Some(tls);
        }
        if let Some(inner) = e
            .downcast_ref::<std::io::Error>()
            .and_then(std::io::Error::get_ref)
        {
            return tls_error(inner);
        }
        cause = e.source();
    }
    None
}

// ---- reading certificates -------------------------------------------------------------------

/// What the certificate list shows about one certificate. Never key material.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CertificateInfo {
    /// The subject's distinguished name, e.g. `CN=apelora.example.org, O=Example`.
    pub subject: String,
    pub issuer: String,
    /// DNS names and addresses the certificate is valid for (subject alternative names).
    pub names: Vec<String>,
    /// Unix seconds.
    pub not_before: i64,
    pub not_after: i64,
    /// Whether it may sign other certificates (a certificate authority).
    pub is_ca: bool,
    /// SHA-256 of the DER encoding, lower-case hex: the fingerprint `openssl x509 -fingerprint
    /// -sha256` prints, without the colons.
    pub sha256: String,
}

impl CertificateInfo {
    /// Signed by itself (a root, or a self-signed leaf such as Incus generates).
    pub fn self_signed(&self) -> bool {
        self.subject == self.issuer
    }
}

/// Reads one DER certificate.
pub fn describe(der: &[u8]) -> Result<CertificateInfo, String> {
    use sha2::{Digest, Sha256};
    use x509_parser::extensions::GeneralName;
    let (_, cert) =
        x509_parser::parse_x509_certificate(der).map_err(|e| format!("not a certificate: {e}"))?;
    let mut names = Vec::new();
    if let Ok(Some(san)) = cert.subject_alternative_name() {
        for n in &san.value.general_names {
            match n {
                GeneralName::DNSName(d) => names.push((*d).to_owned()),
                GeneralName::IPAddress(ip) => match ip.len() {
                    4 => names.push(
                        std::net::Ipv4Addr::from(<[u8; 4]>::try_from(*ip).unwrap_or_default())
                            .to_string(),
                    ),
                    16 => names.push(
                        std::net::Ipv6Addr::from(<[u8; 16]>::try_from(*ip).unwrap_or_default())
                            .to_string(),
                    ),
                    _ => {}
                },
                _ => {}
            }
        }
    }
    Ok(CertificateInfo {
        subject: cert.subject().to_string(),
        issuer: cert.issuer().to_string(),
        names,
        not_before: cert.validity().not_before.timestamp(),
        not_after: cert.validity().not_after.timestamp(),
        is_ca: cert.is_ca(),
        sha256: Sha256::digest(der)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect(),
    })
}

/// Reads every certificate in a PEM text, in order.
pub fn describe_pem(pem: &[u8]) -> Result<Vec<CertificateInfo>, String> {
    let certs: Vec<CertificateDer<'static>> = CertificateDer::pem_slice_iter(pem)
        .collect::<Result<_, _>>()
        .map_err(|e| format!("cannot read a PEM certificate: {e}"))?;
    if certs.is_empty() {
        return Err("no certificate found".into());
    }
    certs.iter().map(|c| describe(c)).collect()
}

#[cfg(test)]
mod tests;
