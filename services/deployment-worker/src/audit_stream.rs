// SPDX-License-Identifier: AGPL-3.0-only
//! The audit trail's copy in the organisation's log collection (ADR 0042).
//!
//! With `APELORA_AUDIT_STREAM_URL` set, the outbox relay sends each audit entry and each seal to
//! that address, one HTTPS POST with a JSON object each, next to the line [`LogSink`] writes. An
//! entry counts as delivered only when the collector answers 2xx, so a collector that is down gets
//! everything later, oldest first; one that lost its answer gets the same entry twice, with the
//! same `eventId`.
//!
//! The same relay delivers alerts, among them the one that says this stream is stuck. So after a
//! collector did not answer, the stream rests ([`REST`]) and its messages are put off together,
//! instead of each spending its own timeout. Their log lines are written meanwhile.
//!
//! The address is a setting of the host's administrator, not of a person in the Console, so it may
//! be any address the worker can reach. Errors name the setting and never its value, which may
//! hold a token, nor what the collector answered.
//!
//! [`LogSink`]: crate::outbox::LogSink

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use apelora_persistence::outbox::{AUDIT_TOPIC, Message};
use reqwest::header::{AUTHORIZATION, HeaderValue};

use crate::outbox::{Delivery, Sink};
use crate::webhook::{body_of, chain, coarse};

const URL_SETTING: &str = "APELORA_AUDIT_STREAM_URL";
const AUTHORIZATION_SETTING: &str = "APELORA_AUDIT_STREAM_TOKEN";
/// How long a collector that did not answer, or refuses whatever it is sent, is left alone.
const REST: Duration = Duration::from_secs(30);
/// Time to connect, and for the whole request.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
const TIMEOUT: Duration = Duration::from_secs(5);

/// Sends the audit trail to a collector, and everything to `log` as before.
pub struct AuditStream {
    client: reqwest::Client,
    url: reqwest::Url,
    authorization: Option<HeaderValue>,
    log: Arc<dyn Sink>,
    rest: Duration,
    resting_until: Mutex<Option<Instant>>,
}

impl AuditStream {
    /// `log` itself when no address is set; an error when a setting is wrong, or when this worker
    /// has no relay (`log` is `None`) to send anything with.
    pub fn from_env(
        get: impl Fn(&str) -> Option<String>,
        log: Option<Arc<dyn Sink>>,
    ) -> Result<Option<Arc<dyn Sink>>, String> {
        Self::configured(
            get,
            log,
            apelora_tls::outbound(reqwest::Client::builder()),
            REST,
        )
    }

    fn configured(
        get: impl Fn(&str) -> Option<String>,
        log: Option<Arc<dyn Sink>>,
        client: reqwest::ClientBuilder,
        rest: Duration,
    ) -> Result<Option<Arc<dyn Sink>>, String> {
        let set = |k: &str| {
            get(k)
                .map(|v| v.trim().to_owned())
                .filter(|v| !v.is_empty())
        };
        let Some(address) = set(URL_SETTING) else {
            if set(AUTHORIZATION_SETTING).is_some() {
                return Err(format!(
                    "{AUTHORIZATION_SETTING} is set, {URL_SETTING} is not"
                ));
            }
            return Ok(log);
        };
        let url = address_of(&address)?;
        let authorization = set(AUTHORIZATION_SETTING)
            .map(|v| authorization_of(&v))
            .transpose()?;
        let Some(log) = log else {
            return Err(format!(
                "{URL_SETTING} is set, but APELORA_OUTBOX_SINK=off runs no relay that could send anything there"
            ));
        };
        let client = client
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .user_agent(format!("apelora-audit/{}", apelora_domain::VERSION))
            .build()
            .map_err(|e| format!("cannot build the client for {URL_SETTING}: {e}"))?;
        Ok(Some(Arc::new(AuditStream {
            client,
            url,
            authorization,
            log,
            rest,
            resting_until: Mutex::new(None),
        })))
    }

    fn resting(&self) -> bool {
        self.resting_until
            .lock()
            .expect("not poisoned")
            .is_some_and(|until| Instant::now() < until)
    }

    fn rest_now(&self) {
        *self.resting_until.lock().expect("not poisoned") = Some(Instant::now() + self.rest);
    }

    async fn send(&self, m: &Message) -> Result<(), String> {
        let mut body = body_of(m);
        if let Some(o) = body.as_object_mut() {
            o.insert("topic".into(), m.topic.as_str().into());
        }
        let mut request = self
            .client
            .post(self.url.clone())
            .header("apelora-event-id", m.id.to_string())
            .json(&body);
        if let Some(value) = &self.authorization {
            request = request.header(AUTHORIZATION, value.clone());
        }
        let answer = request.send().await.map_err(|e| {
            let e = e.without_url();
            tracing::warn!(message_id = m.id, error = %chain(&e), "audit stream: the collector did not take an entry");
            self.rest_now();
            coarse(&e)
        })?;
        let status = answer.status();
        if status.is_success() {
            return Ok(());
        }
        // Any other refusal (a wrong address or token, too many requests, a broken collector)
        // would meet the next entry too.
        if !about_this_entry(status.as_u16()) {
            self.rest_now();
        }
        Err(format!("the collector answered {}", status.as_u16()))
    }
}

/// Bad request, too large, unprocessable: the next entry may still be taken.
fn about_this_entry(status: u16) -> bool {
    matches!(status, 400 | 413 | 422)
}

fn of_the_trail(m: &Message) -> bool {
    m.topic == AUDIT_TOPIC || m.topic == apelora_persistence::audit_seals::TOPIC
}

impl Sink for AuditStream {
    fn name(&self) -> &'static str {
        "log and audit stream"
    }

    fn ready(&self, m: &Message) -> bool {
        !of_the_trail(m) || !self.resting()
    }

    fn deliver<'a>(&'a self, m: &'a Message) -> Delivery<'a> {
        Box::pin(async move {
            // The log has it from the first attempt; the collector is what a later one is for.
            if !of_the_trail(m) || m.attempts == 0 {
                self.log.deliver(m).await?;
            }
            if !of_the_trail(m) {
                return Ok(());
            }
            if self.resting() {
                return Err("waits for the collector, which did not take an entry".into());
            }
            self.send(m).await
        })
    }
}

/// HTTPS, or plain HTTP to a collector on this computer. No user name or password in it.
fn address_of(value: &str) -> Result<reqwest::Url, String> {
    let url = reqwest::Url::parse(value).map_err(|_| format!("{URL_SETTING} is not a URL"))?;
    let here = match url.host_str().unwrap_or("") {
        "localhost" => true,
        h => h
            .trim_start_matches('[')
            .trim_end_matches(']')
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback()),
    };
    if url.scheme() != "https" && !(url.scheme() == "http" && here) {
        return Err(format!(
            "{URL_SETTING} must start with https:// (http:// only for a collector on this computer)"
        ));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(format!(
            "{URL_SETTING} must not hold a user name or password: use {AUTHORIZATION_SETTING}"
        ));
    }
    Ok(url)
}

/// The `Authorization` header: one word is a bearer token, `<scheme> <value>` is sent as it is.
fn authorization_of(value: &str) -> Result<HeaderValue, String> {
    let text = if value.contains(' ') {
        value.to_owned()
    } else {
        format!("Bearer {value}")
    };
    let mut header = HeaderValue::from_str(&text)
        .map_err(|_| format!("{AUTHORIZATION_SETTING} has characters a header cannot hold"))?;
    header.set_sensitive(true);
    Ok(header)
}

#[cfg(test)]
mod tests;
