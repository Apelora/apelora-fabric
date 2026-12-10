// SPDX-License-Identifier: AGPL-3.0-only
//! Apelora on the organisation's PKI (ADR 0019, design `docs/design/certificates-and-names.md`
//! §3.4): one list of every certificate the control plane uses or trusts (Administration →
//! System, `GET /api/v1/system`), the reload of the web certificate without a restart, and the
//! reports the worker's expiry alerts read (`certificate_reports`).
//!
//! Never key material: only what a certificate says about itself.

use std::sync::Arc;
use std::time::Duration;

use apelora_tls::CertificateInfo;
use serde::Serialize;
use serde_json::json;
use utoipa::ToSchema;

use super::AppState;
use crate::serve::{Reload, WebCertificate};

/// A certificate within this many days of its end is `expiring` (the 30-day alert's default).
pub const EXPIRING_DAYS: i64 = 30;
/// How often the control plane reports its certificates for the alerts.
pub const REPORT_EVERY: Duration = Duration::from_secs(600);
/// How often the web certificate's files are checked for a change.
pub const WEB_CHECK_EVERY: Duration = Duration::from_secs(5);
/// How long the list waits for an Incus server to present its certificate (CA mode).
const PROBE: Duration = Duration::from_secs(4);

/// One certificate Apelora uses or trusts, and when it expires.
#[derive(Serialize, ToSchema, Debug, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CertificateStatus {
    /// Stable id on the list: `web` (and `web-chain-1`… for its intermediates), `deploy`,
    /// `admin`, `server` (the Incus server certificate), `sector-<name>-client`,
    /// `sector-<name>-server`, `ca-bundle-<fingerprint>`, `maas-ca`, `directory-<name>`.
    pub certificate: String,
    /// What it is, in a few words ("Web and API certificate").
    pub title: String,
    /// Where Apelora uses it.
    pub used_for: String,
    /// The setting, or the Console page, that names it.
    pub setting: Option<String>,
    /// The subject's distinguished name; empty when the certificate could not be read.
    pub subject: String,
    /// Who issued it; equal to the subject for a self-signed certificate.
    pub issuer: String,
    /// The DNS names and addresses it is valid for.
    pub names: Vec<String>,
    /// SHA-256 fingerprint of the certificate, lower-case hex.
    pub sha256: String,
    /// When it stops being valid, RFC 3339; empty when it could not be read.
    pub expires_at: String,
    /// Whole days left; negative once expired.
    pub days_left: i64,
    /// `ok`, `expiring` (within 30 days), `expired`, or `unreadable` (see `note`).
    pub state: String,
    /// Anything else to know: where the certificate was read, a refused reload, why it could
    /// not be read.
    pub note: Option<String>,
}

/// When a certificate expires, as the list says it: (RFC 3339, whole days left, state).
pub fn expiry(not_after: i64, now: i64) -> (String, i64, &'static str) {
    let days_left = (not_after - now).div_euclid(86_400);
    let at = time::OffsetDateTime::from_unix_timestamp(not_after)
        .ok()
        .and_then(|t| {
            t.format(&time::format_description::well_known::Rfc3339)
                .ok()
        })
        .unwrap_or_default();
    let state = if not_after <= now {
        "expired"
    } else if days_left < EXPIRING_DAYS {
        "expiring"
    } else {
        "ok"
    };
    (at, days_left, state)
}

/// One entry before it is judged against the clock.
struct Entry {
    id: String,
    title: String,
    used_for: String,
    setting: Option<String>,
    info: Result<CertificateInfo, String>,
    note: Option<String>,
}

impl Entry {
    fn new(id: impl Into<String>, title: impl Into<String>, used_for: impl Into<String>) -> Self {
        Entry {
            id: id.into(),
            title: title.into(),
            used_for: used_for.into(),
            setting: None,
            info: Err("not read".into()),
            note: None,
        }
    }
    fn setting(mut self, s: impl Into<String>) -> Self {
        self.setting = Some(s.into());
        self
    }
    fn info(mut self, i: Result<CertificateInfo, String>) -> Self {
        self.info = i;
        self
    }
    fn note(mut self, n: Option<String>) -> Self {
        self.note = n;
        self
    }

    fn status(self, now: i64) -> CertificateStatus {
        match self.info {
            Ok(i) => {
                let (expires_at, days_left, state) = expiry(i.not_after, now);
                CertificateStatus {
                    certificate: self.id,
                    title: self.title,
                    used_for: self.used_for,
                    setting: self.setting,
                    subject: i.subject,
                    issuer: i.issuer,
                    names: i.names,
                    sha256: i.sha256,
                    expires_at,
                    days_left,
                    state: state.into(),
                    note: self.note,
                }
            }
            Err(why) => CertificateStatus {
                certificate: self.id,
                title: self.title,
                used_for: self.used_for,
                setting: self.setting,
                subject: String::new(),
                issuer: String::new(),
                names: Vec::new(),
                sha256: String::new(),
                expires_at: String::new(),
                days_left: 0,
                state: "unreadable".into(),
                note: Some(match self.note {
                    Some(n) => format!("{why}. {n}"),
                    None => why,
                }),
            },
        }
    }
}

fn rfc3339(t: i64) -> String {
    expiry(t, t).0
}

/// The web certificate's chain: the server's own certificate first, then its intermediates.
fn web(web: &WebCertificate) -> Vec<Entry> {
    let refused = web.refused().map(|(at, why)| {
        format!(
            "A new file was refused at {}: {why}. The certificate shown is still in use.",
            rfc3339(at)
        )
    });
    web.chain()
        .into_iter()
        .enumerate()
        .map(|(i, c)| {
            if i == 0 {
                Entry::new("web", "Web and API certificate", "HTTPS for the API, the Console and the Studio, served by the control plane itself. Reloaded without a restart when its files change or on SIGHUP.")
                    .setting("APELORA_TLS_CERT")
                    .note(refused.clone())
            } else {
                Entry::new(
                    format!("web-chain-{i}"),
                    "Web and API certificate: intermediate authority",
                    "Sent after the web certificate, so clients can check it against their own trusted authorities.",
                )
                .setting("APELORA_TLS_CERT")
            }
            .info(Ok(c))
        })
        .collect()
}

/// The Incus identities and the server certificate of one cluster (`prefix` empty for the home
/// cluster). In CA mode the server certificate is the one presented in a handshake, so Incus is
/// asked once when none has been seen yet.
async fn incus(
    provider: &apelora_incus_adapter::Provider,
    ids: (&str, &str),
    titles: (&str, &str),
    settings: (&str, &str, &str),
) -> Vec<Entry> {
    let Some(mut certs) = provider.certificates() else {
        return Vec::new();
    };
    if certs.server.is_none() {
        let _ = tokio::time::timeout(PROBE, provider.server_info()).await;
        if let Some(again) = provider.certificates() {
            certs = again;
        }
    }
    let (client_setting, server_setting, trust_setting) = settings;
    let server = Entry::new(
        ids.1,
        titles.1,
        if certs.trust == "ca" {
            "Presented by Incus in the latest handshake. Trusted because it chains to the trust bundle and names the expected host (CA mode)."
        } else {
            "Pinned: the only certificate Apelora accepts from this Incus."
        },
    )
    .setting(if certs.trust == "ca" {
        trust_setting
    } else {
        server_setting
    });
    vec![
        Entry::new(
            ids.0,
            titles.0,
            "The client certificate Apelora signs in to Incus with.",
        )
        .setting(client_setting)
        .info(Ok(certs.client)),
        match certs.server {
            Some(s) => server.info(Ok(s)),
            None => server.info(Err(
                "Incus has not presented its certificate yet: it could not be reached".into(),
            )),
        },
    ]
}

/// Every certificate this control plane uses or trusts, in the order of the list.
async fn entries(state: &AppState) -> Vec<Entry> {
    let mut out = Vec::new();
    if let Some(w) = &state.web {
        out.extend(web(w));
    }
    out.extend(
        incus(
            &state.provider,
            ("deploy", "server"),
            ("Incus deploy identity", "Incus server certificate"),
            (
                "APELORA_INCUS_CLIENT_CERT",
                "APELORA_INCUS_SERVER_CERT",
                "APELORA_INCUS_TRUST",
            ),
        )
        .await,
    );
    if let Some(admin_identity) = state.admin.as_deref().and_then(|a| a.certificates()) {
        out.insert(
            out.iter().position(|e| e.id == "server").unwrap_or(out.len()),
            Entry::new(
                "admin",
                "Incus admin identity",
                "The unrestricted client certificate, control plane only: join tokens, evacuation, cluster settings and environment projects.",
            )
            .setting("APELORA_INCUS_ADMIN_CLIENT_CERT")
            .info(Ok(admin_identity.client)),
        );
    }
    if let super::Auth::Tokens(pool) = &state.auth {
        match apelora_persistence::sectors::list(pool).await {
            Ok(rows) => {
                for row in rows {
                    let vars = apelora_domain::sites::credential_vars(&row.credentials);
                    match super::sectors::connect(state, &row) {
                        Ok(p) => out.extend(
                            incus(
                                &p,
                                (
                                    &format!("sector-{}-client", row.name),
                                    &format!("sector-{}-server", row.name),
                                ),
                                (
                                    &format!("Sector {}: Incus identity", row.name),
                                    &format!("Sector {}: Incus server certificate", row.name),
                                ),
                                (
                                    &vars[0],
                                    &vars[2],
                                    &apelora_domain::sites::trust_var(&row.credentials),
                                ),
                            )
                            .await,
                        ),
                        Err(e) => out.push(
                            Entry::new(
                                format!("sector-{}", row.name),
                                format!("Sector {}: Incus certificates", row.name),
                                "The identity and server certificate Apelora uses to reach this sector.",
                            )
                            .setting(vars[0].clone())
                            .info(Err(e.message().to_owned())),
                        ),
                    }
                }
            }
            Err(e) => tracing::warn!(error = %e, "certificates: the sectors could not be read"),
        }
    }
    for c in apelora_tls::installed().certificates() {
        let info = apelora_tls::describe(c);
        let id = match &info {
            Ok(i) => format!("ca-bundle-{}", &i.sha256[..12]),
            Err(_) => "ca-bundle".into(),
        };
        out.push(
            Entry::new(id, "Trusted authority (trust bundle)", "Added to the system's trusted authorities for every outgoing connection: identity providers, directories, MAAS, BMCs, webhooks, image mirrors and traces. Trusted alone for Incus in CA mode.")
                .setting(apelora_tls::CA_BUNDLE)
                .info(info),
        );
    }
    if let Some(path) = env(state, "APELORA_MAAS_CA") {
        let entry = || {
            Entry::new(
                "maas-ca",
                "MAAS authority",
                "Trusted for MAAS instead of the trust bundle (the system's authorities still apply). Read when the control plane starts.",
            )
            .setting("APELORA_MAAS_CA")
        };
        match std::fs::read(&path)
            .map_err(|e| format!("cannot read {path}: {e}"))
            .and_then(|pem| apelora_tls::describe_pem(&pem))
        {
            Ok(list) => out.extend(list.into_iter().enumerate().map(|(i, c)| {
                let e = entry().info(Ok(c));
                if i == 0 {
                    e
                } else {
                    Entry {
                        id: format!("maas-ca-{i}"),
                        ..e
                    }
                }
            })),
            Err(e) => out.push(entry().info(Err(e))),
        }
    }
    if let super::Auth::Tokens(pool) = &state.auth {
        match apelora_persistence::directories::list_directories(pool).await {
            Ok(dirs) => {
                for d in dirs {
                    let Some(pem) = d.ca_pem.as_deref().filter(|p| !p.trim().is_empty()) else {
                        continue;
                    };
                    let entry = |i: usize| {
                        Entry::new(
                            if i == 0 {
                                format!("directory-{}", d.name)
                            } else {
                                format!("directory-{}-{i}", d.name)
                            },
                            format!("Directory authority: {}", d.name),
                            format!("Trusted for sign-in through the directory {}, instead of the trust bundle and the system's authorities.", d.name),
                        )
                        .setting("Identity & Access → Sign-in")
                    };
                    match apelora_tls::describe_pem(pem.as_bytes()) {
                        Ok(list) => out.extend(
                            list.into_iter()
                                .enumerate()
                                .map(|(i, c)| entry(i).info(Ok(c))),
                        ),
                        Err(e) => out.push(entry(0).info(Err(e))),
                    }
                }
            }
            Err(e) => tracing::warn!(error = %e, "certificates: the directories could not be read"),
        }
    }
    out
}

/// A setting's value as this process started with it.
fn env(state: &AppState, name: &str) -> Option<String> {
    state
        .environment
        .iter()
        .find(|(k, _)| k == name)
        .map(|(_, v)| v.trim().to_owned())
        .filter(|v| !v.is_empty())
}

/// Every certificate this control plane uses or trusts, with its expiry.
pub(super) async fn inventory(state: &AppState) -> Vec<CertificateStatus> {
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    entries(state)
        .await
        .into_iter()
        .map(|e| e.status(now))
        .collect()
}

/// `control-plane@<host>`: which control plane a report comes from.
fn reporter() -> String {
    let host = std::fs::read_to_string("/proc/sys/kernel/hostname")
        .ok()
        .or_else(|| std::env::var("HOSTNAME").ok())
        .map(|h| {
            h.trim()
                .chars()
                .filter(|c| !c.is_control())
                .take(180)
                .collect::<String>()
        })
        .filter(|h| !h.is_empty())
        .unwrap_or_else(|| "unknown".into());
    format!("control-plane@{host}")
}

/// Writes this control plane's certificates for the worker's expiry alerts (needs a database).
pub(super) async fn report(state: &AppState) {
    let super::Auth::Tokens(pool) = &state.auth else {
        return;
    };
    let reports: Vec<apelora_persistence::certificates::Report> = inventory(state)
        .await
        .into_iter()
        .filter_map(|c| {
            let at = time::OffsetDateTime::parse(
                &c.expires_at,
                &time::format_description::well_known::Rfc3339,
            )
            .ok()?;
            Some(apelora_persistence::certificates::Report {
                certificate: c.certificate,
                title: c.title,
                subject: c.subject,
                not_after: at,
            })
        })
        .collect();
    if let Err(e) = apelora_persistence::certificates::replace(pool, &reporter(), &reports).await {
        tracing::warn!(error = %e, "certificates: the report for the expiry alerts could not be written");
    }
}

/// Starts the background work: the web certificate's reload (files and SIGHUP) and the reports
/// for the alerts every ten minutes. SIGHUP is always caught, so `systemctl reload` never stops
/// a control plane that serves plain HTTP behind a proxy.
pub fn start(state: &AppState) {
    let ask = Arc::new(tokio::sync::Notify::new());
    #[cfg(unix)]
    {
        let ask = ask.clone();
        let serving_tls = state.web.is_some();
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::hangup()) {
            Ok(mut hup) => {
                tokio::spawn(async move {
                    while hup.recv().await.is_some() {
                        if serving_tls {
                            tracing::info!("SIGHUP: reading the web certificate again");
                            ask.notify_one();
                        } else {
                            tracing::info!(
                                "SIGHUP: nothing to reload, this control plane serves no certificate of its own (APELORA_TLS_CERT is not set)"
                            );
                        }
                    }
                });
            }
            Err(e) => {
                tracing::warn!(error = %e, "SIGHUP cannot be caught; the web certificate is still reloaded when its files change");
            }
        }
    }
    if let Some(web) = state.web.clone() {
        let s = state.clone();
        tokio::spawn(crate::serve::watch(
            web,
            WEB_CHECK_EVERY,
            ask,
            move |o: &Reload| on_reload(&s, o),
        ));
    }
    let s = state.clone();
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(REPORT_EVERY);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tick.tick().await;
            report(&s).await;
        }
    });
}

/// Logs a reload or a refusal, audits it, and reports the certificates again.
fn on_reload(state: &AppState, outcome: &Reload) {
    let (outcome_word, detail) = match outcome {
        Reload::Reloaded { trigger, change } => {
            tracing::info!(
                trigger,
                previous = %change.previous.subject,
                subject = %change.current.subject,
                not_after = %rfc3339(change.current.not_after),
                "web certificate reloaded: new connections use it, open ones finish on the old one"
            );
            (
                "success",
                json!({
                    "trigger": trigger,
                    "subject": change.current.subject,
                    "issuer": change.current.issuer,
                    "notAfter": rfc3339(change.current.not_after),
                    "sha256": change.current.sha256,
                    "previous": {
                        "subject": change.previous.subject,
                        "notAfter": rfc3339(change.previous.not_after),
                        "sha256": change.previous.sha256,
                    },
                }),
            )
        }
        Reload::Refused { trigger, error } => {
            tracing::error!(trigger, %error, "web certificate refused: the certificate in use stays until the files are fixed");
            ("failed", json!({ "trigger": trigger, "error": error }))
        }
        Reload::Unchanged { trigger } => {
            tracing::info!(
                trigger,
                "web certificate unchanged: the files hold the certificate in use"
            );
            return;
        }
    };
    let state = state.clone();
    let detail = detail.clone();
    tokio::spawn(async move {
        if let super::Auth::Tokens(pool) = &state.auth {
            let target = state
                .web
                .as_deref()
                .map(|w| w.cert_path().to_owned())
                .unwrap_or_default();
            if let Err(e) = apelora_persistence::audit_outcome(
                pool,
                "control-plane",
                "tls.certificate.reload",
                &target,
                outcome_word,
                &detail,
            )
            .await
            {
                tracing::error!(error = %e, "the web certificate's reload could not be audited");
            }
        }
        report(&state).await;
    });
}

#[cfg(test)]
mod tests {
    #[test]
    fn certificates_warn_a_month_ahead_and_say_when_they_expired() {
        let now = 1_800_000_000;
        let day = 86_400;
        let s = |t| super::expiry(t, now);
        assert_eq!((s(now + 90 * day).1, s(now + 90 * day).2), (90, "ok"));
        assert_eq!(s(now + 29 * day + 5).2, "expiring");
        assert_eq!((s(now - day).1, s(now - day).2), (-1, "expired"));
        assert!(s(now).0.starts_with("2027-01-15"));
    }
}
