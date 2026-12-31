// SPDX-License-Identifier: AGPL-3.0-only
//! Interactive sessions into running modules: a terminal in a Linux module, PowerShell in
//! a Windows one. The contract is the `secure-remote-access` skill.
//!
//! - **Brokered.** The browser talks only to this API. The API opens the session to the
//!   instance through the Incus adapter; no Incus address, certificate or secret reaches the
//!   browser, and the instance never gets a route to Incus.
//! - **Authorised on the exact instance.** `instance.console` on the instance's application
//!   (`instance.root` for a terminal as the module's root user), for a signed-in *person* (service identities and legacy tokens never hold it). An instance
//!   the caller cannot see, or that is not Apelora's, answers 404. Production needs another
//!   person's approval, spent when the ticket is issued.
//! - **Short-lived single-use tickets.** `POST …/remote-sessions` issues a ticket (60 s, bound to the
//!   person, instance and browser origin). The websocket upgrade presents it in the
//!   `Sec-WebSocket-Protocol` header, never in a URL, and checks `Origin`.
//! - **Bounded.** Idle and absolute time limits, a cap on concurrent sessions per person, a
//!   rate limit on tickets, small messages, an input rate limit. Access is re-checked while a
//!   session runs, so a revoked role ends it.
//! - **Audited without content.** Who, which instance, start, end, why it ended, how many bytes
//!   moved. Keystrokes and screen content are never recorded.
//!
//! Tickets and open sessions are recorded in the database (ADR 0036), so any control plane process
//! takes a ticket, and lists and ends every session. The connection itself lives in the process
//! that serves it: a session does not survive that process.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::extract::Path;
use apelora_auth::Resource;
use apelora_domain::access::{Facts, GuestOs, SessionKind, availability};
use apelora_domain::{Instance, ProviderMode, is_valid_name};
use apelora_incus_adapter::{AdapterError, ShellInput, ShellRequest};
use apelora_persistence::remote_sessions::{self as records, Limits, Refusal, RemoteSession};
use apelora_persistence::{Pool, lifecycle as db};
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::{FromRequestParts, State};
use axum::http::header::{HOST, ORIGIN, SEC_WEBSOCKET_PROTOCOL};
use axum::http::request::Parts;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use futures_util::{StreamExt, stream};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use tokio::sync::oneshot;
use utoipa::ToSchema;
use uuid::Uuid;

use super::authz::{
    Caller, CallerKind, allow, audit_alone, audit_failed, audit_scoped, begin, commit, guard_on,
};
use super::deploy::{bad_request, store};
use super::manage::{desired_of, load, pick_deployment, resource_of};
use super::sessions_auth::{SessionMethod, SessionRef};
use super::{ApiError, AppState, Auth, ErrorBody, Principal};

type Res<T> = Result<T, ApiError>;

/// The websocket sub-protocol of a session; the ticket rides along as `ticket.<value>`.
pub const PROTOCOL: &str = "apelora.session.v1";
/// Where the browser opens the websocket after getting a ticket.
pub const CONNECT_PATH: &str = "/api/v1/remote-sessions/connect";

const MIB: u64 = 1024 * 1024;
const MAX_INBOUND: usize = 16 * 1024;
const MAX_INBOUND_BYTES_PER_SEC: usize = 256 * 1024;
pub(super) const TICKETS_PER_MINUTE: i64 = 10;

pub(super) const RECHECK_FAILURES_TOLERATED: u32 = 3;
/// How often a process says which sessions it still serves; well under `records::GONE_AFTER_SECS`.
const REPORT_EVERY: Duration = Duration::from_secs(10);
/// How often a process that serves sessions looks whether one was ended through another process.
const LOOK_EVERY: Duration = Duration::from_secs(1);
/// A peer that takes longer than this to accept a message has stopped reading.
const SEND_TIMEOUT: Duration = Duration::from_secs(5);

// ---- settings ---------------------------------------------------------------------------------

/// Limits and policy for interactive sessions (environment variables, all optional).
#[derive(Debug, Clone)]
pub struct ConsoleSettings {
    /// `APELORA_CONSOLE_ACCESS=disabled` turns the whole feature off.
    pub enabled: bool,
    /// The user and group a session runs as inside the instance (`APELORA_CONSOLE_UID`,
    /// `APELORA_CONSOLE_GID`). Never root unless the operator sets 0 on purpose.
    pub uid: u32,
    pub gid: u32,
    pub cwd: String,
    /// No typing for this long ends the session (`APELORA_CONSOLE_IDLE_SECS`).
    pub idle: Duration,
    /// A session never lasts longer than this (`APELORA_CONSOLE_MAX_SECS`).
    pub max: Duration,
    pub ticket_ttl: Duration,
    /// Open sessions plus unused tickets per person (`APELORA_CONSOLE_MAX_SESSIONS`).
    pub max_per_user: usize,
    /// How often a running session checks that its person may still have it.
    pub recheck: Duration,
    /// Browser origins besides the API's own host that may open a session
    /// (`APELORA_ALLOWED_ORIGINS`, comma separated, e.g. `https://studio.example.test`).
    pub allowed_origins: Vec<String>,
    /// Remote desktop sessions are turned on (`APELORA_RDP_GATEWAY=enabled`): the control plane
    /// relays a person's RDP client (through `apelora-desktop-tunnel`) to the guest's own RDP
    /// port. Off by default: not yet verified against a Windows guest.
    pub rdp_gateway: bool,
    /// Most bytes of a file copied into or out of a module (`APELORA_CONSOLE_FILE_MAX_MIB`);
    /// 0 turns copying off.
    pub file_max: u64,
    /// PowerShell sessions into Windows modules are turned on (`APELORA_CONSOLE_POWERSHELL=enabled`).
    /// Off by default: they have not been verified against a Windows guest.
    pub powershell: bool,
}

impl Default for ConsoleSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            uid: 1000,
            gid: 1000,
            cwd: "/tmp".into(),
            idle: Duration::from_secs(15 * 60),
            max: Duration::from_secs(60 * 60),
            ticket_ttl: Duration::from_secs(60),
            max_per_user: 3,
            recheck: Duration::from_secs(30),
            allowed_origins: Vec::new(),
            rdp_gateway: false,
            file_max: 64 * MIB,
            powershell: false,
        }
    }
}

/// Whom a session runs as inside a Linux module, and where.
pub(super) struct GuestUser {
    pub(super) uid: u32,
    pub(super) gid: u32,
    pub(super) cwd: String,
    home: String,
}

impl ConsoleSettings {
    /// Root for a terminal as root, the configured user for every other kind.
    pub(super) fn user_for(&self, kind: SessionKind) -> GuestUser {
        if kind == SessionKind::RootTerminal {
            return GuestUser {
                uid: 0,
                gid: 0,
                // Every image has it, and only root can put a file there.
                cwd: "/".into(),
                home: "/root".into(),
            };
        }
        GuestUser {
            uid: self.uid,
            gid: self.gid,
            cwd: self.cwd.clone(),
            home: self.cwd.clone(),
        }
    }

    pub fn from_env(get: impl Fn(&str) -> Option<String>) -> Result<Self, String> {
        let mut s = Self::default();
        let num = |key: &str, min: u64, max: u64| -> Result<Option<u64>, String> {
            match get(key).filter(|v| !v.trim().is_empty()) {
                None => Ok(None),
                Some(v) => v
                    .trim()
                    .parse::<u64>()
                    .ok()
                    .filter(|n| (min..=max).contains(n))
                    .map(Some)
                    .ok_or_else(|| format!("{key} must be a number from {min} to {max}")),
            }
        };
        if let Some(v) = get("APELORA_CONSOLE_ACCESS") {
            match v.trim() {
                "" | "enabled" => {}
                "disabled" | "off" => s.enabled = false,
                other => return Err(format!("APELORA_CONSOLE_ACCESS: unknown value {other:?}")),
            }
        }
        if let Some(v) = get("APELORA_CONSOLE_POWERSHELL") {
            match v.trim() {
                "" | "disabled" | "off" => {}
                "enabled" => s.powershell = true,
                other => {
                    return Err(format!(
                        "APELORA_CONSOLE_POWERSHELL: unknown value {other:?}"
                    ));
                }
            }
        }
        if let Some(v) = get("APELORA_RDP_GATEWAY") {
            match v.trim() {
                "" | "disabled" | "off" => {}
                "enabled" => s.rdp_gateway = true,
                other => return Err(format!("APELORA_RDP_GATEWAY: unknown value {other:?}")),
            }
        }
        if let Some(n) = num("APELORA_CONSOLE_UID", 0, 4_000_000_000)? {
            s.uid = n as u32;
        }
        if let Some(n) = num("APELORA_CONSOLE_GID", 0, 4_000_000_000)? {
            s.gid = n as u32;
        }
        if let Some(n) = num("APELORA_CONSOLE_IDLE_SECS", 30, 86_400)? {
            s.idle = Duration::from_secs(n);
        }
        if let Some(n) = num("APELORA_CONSOLE_MAX_SECS", 60, 28_800)? {
            s.max = Duration::from_secs(n);
        }
        if let Some(n) = num("APELORA_CONSOLE_MAX_SESSIONS", 1, 20)? {
            s.max_per_user = n as usize;
        }
        if let Some(n) = num("APELORA_CONSOLE_FILE_MAX_MIB", 0, 1024)? {
            s.file_max = n * MIB;
        }
        if let Some(list) = get("APELORA_ALLOWED_ORIGINS") {
            for o in list.split(',').map(str::trim).filter(|o| !o.is_empty()) {
                let o = o.trim_end_matches('/');
                let ok = (o.starts_with("https://") || o.starts_with("http://"))
                    && !o.contains(['?', '#'])
                    && o.matches('/').count() == 2;
                if !ok {
                    return Err(format!(
                        "APELORA_ALLOWED_ORIGINS: {o:?} is not an origin like https://studio.example.test"
                    ));
                }
                s.allowed_origins.push(o.to_owned());
            }
        }
        Ok(s)
    }
}

// ---- tickets and running sessions ---------------------------------------------------------------

/// What a spent ticket was issued for.
struct Ticket {
    id: Uuid,
    principal: Principal,
    resource: Resource,
    application: String,
    project: String,
    instance: String,
    module: String,
    kind: SessionKind,
    program: Option<String>,
    cols: u16,
    rows: u16,
    origin: Option<String>,
    approval: Option<Uuid>,
}

impl Ticket {
    /// The ticket's person as they are now: their sign-in and groups from when they asked, their
    /// roles from the database.
    async fn of(pool: &Pool, r: RemoteSession) -> Res<Option<Self>> {
        let Some(kind) = SessionKind::parse(&r.kind) else {
            return Ok(None);
        };
        // Without its program a Linux session would start as the instance's root user.
        let programs = kind.programs();
        let known = match r.program.as_deref() {
            Some(program) => programs.contains(&program),
            None => programs.is_empty(),
        };
        if !known {
            tracing::warn!(session = %r.id, kind = %r.kind, "session refused: its record names no program Apelora offers");
            return Ok(None);
        }
        let session = match (r.sign_in, r.sign_in_method.as_deref()) {
            (None, _) => None,
            (Some(id), method) => match method.and_then(SessionMethod::parse) {
                Some(method) => Some(SessionRef { id, method }),
                None => return Ok(None),
            },
        };
        let groups = r.groups.iter().copied().collect();
        let mut db = apelora_persistence::connection(pool).await?;
        let caller = super::caller_for(&mut db, CallerKind::User, r.user_id, groups, r.mfa).await?;
        drop(db);
        Ok(Some(Self {
            id: r.id,
            resource: r.resource(),
            principal: Principal {
                name: r.person,
                role: None,
                caller: Some(caller),
                session,
                personal_token: None,
            },
            application: r.application,
            project: r.incus_project,
            instance: r.instance,
            module: r.module,
            kind,
            program: r.program,
            cols: u16::try_from(r.cols).unwrap_or(80),
            rows: u16::try_from(r.rows).unwrap_or(24),
            origin: r.origin,
            approval: r.approval,
        }))
    }
}

/// A session this process serves.
struct Running {
    /// The last time the person typed (or the start). Idle time counts from here.
    last_input: time::OffsetDateTime,
    stop: Option<oneshot::Sender<&'static str>>,
}

#[derive(Default)]
struct Inner {
    running: HashMap<Uuid, Running>,
    /// [`Sessions::watch`] runs.
    watched: bool,
    /// The control plane is stopping: no ticket starts a session any more.
    closing: bool,
}

/// The sessions this process serves.
pub struct Sessions {
    /// Names this process in the records.
    process: Uuid,
    inner: Mutex<Inner>,
}

impl Default for Sessions {
    fn default() -> Self {
        Self {
            process: Uuid::new_v4(),
            inner: Mutex::default(),
        }
    }
}

fn digest(ticket: &str) -> [u8; 32] {
    Sha256::digest(ticket.as_bytes()).into()
}

fn random_ticket() -> Result<String, ApiError> {
    let mut b = [0u8; 32];
    getrandom::fill(&mut b).map_err(|_| {
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "no_randomness",
            "no secure randomness is available to make a session ticket",
        )
    })?;
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}

fn limits(cfg: &ConsoleSettings) -> Limits {
    Limits {
        requests_per_minute: TICKETS_PER_MINUTE,
        open: i64::try_from(cfg.max_per_user).unwrap_or(i64::MAX),
    }
}

impl Sessions {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Serves the session from here on. `None`: the control plane is stopping.
    fn start(self: &Arc<Self>, pool: &Pool, row: &RemoteSession) -> Option<Serving> {
        let id = row.id;
        let (tx, stop) = oneshot::channel();
        let mut g = self.lock();
        if g.closing {
            return None;
        }
        g.running.insert(
            id,
            Running {
                last_input: row
                    .last_input_at
                    .unwrap_or_else(time::OffsetDateTime::now_utc),
                stop: Some(tx),
            },
        );
        if !std::mem::replace(&mut g.watched, true) {
            tokio::spawn(self.clone().watch(pool.clone()));
        }
        Some(Serving {
            sessions: self.clone(),
            pool: pool.clone(),
            id,
            stop,
            forgotten: false,
        })
    }

    /// While this process serves sessions: says so in the records, and ends those that somebody
    /// ended through another process.
    async fn watch(self: Arc<Self>, pool: Pool) {
        let failing = apelora_telemetry::Episode::new();
        // The record says "seen now" when the session starts.
        let mut reported = Instant::now();
        loop {
            tokio::time::sleep(LOOK_EVERY).await;
            let serving: Vec<(Uuid, time::OffsetDateTime)> = {
                let mut g = self.lock();
                if g.running.is_empty() {
                    g.watched = false;
                    return;
                }
                g.running
                    .iter()
                    .map(|(id, r)| (*id, r.last_input))
                    .collect()
            };
            // Whoever must be cut off comes first: a report that fails does not keep that back.
            let look = async {
                for id in records::to_stop(&pool, self.process).await? {
                    self.stop(id, "terminated");
                }
                if reported.elapsed() < REPORT_EVERY {
                    return Ok(());
                }
                let recorded = records::report(&pool, self.process, &serving).await?;
                reported = Instant::now();
                for (id, _) in serving.iter().filter(|(id, _)| !recorded.contains(id)) {
                    // Without a record nobody could see it or end it.
                    if self.stop(*id, "terminated") {
                        tracing::warn!(session = %id, "sessions: an open session had no record and was ended");
                    }
                }
                Ok::<(), apelora_persistence::StoreError>(())
            };
            let error = match tokio::time::timeout(REPORT_EVERY, look).await {
                Ok(Ok(())) => {
                    if failing.ends() {
                        tracing::info!("sessions: the records of open sessions are kept again");
                    }
                    continue;
                }
                Ok(Err(e)) => e.to_string(),
                Err(_) => "no answer in time".to_owned(),
            };
            if failing.begins() {
                tracing::warn!(
                    error,
                    "sessions: the records of open sessions cannot be kept; a session ended through another control plane process goes on until they can"
                );
            }
        }
    }

    /// Tells a session this process serves to end; false when it does not serve it.
    fn stop(&self, id: Uuid, reason: &'static str) -> bool {
        let stop = self.lock().running.get_mut(&id).and_then(|r| r.stop.take());
        stop.is_some_and(|tx| tx.send(reason).is_ok())
    }

    /// Notes that the person typed, for the sessions list (the idle timer itself runs in the
    /// session's task).
    fn touch(&self, id: Uuid) {
        if let Some(r) = self.lock().running.get_mut(&id) {
            r.last_input = time::OffsetDateTime::now_utc();
        }
    }

    /// The control plane is stopping: tells every session it serves to close with `reason`, and
    /// starts no other. Returns how many were told.
    pub(super) fn close_all(&self, reason: &'static str) -> usize {
        let mut g = self.lock();
        g.closing = true;
        g.running
            .values_mut()
            .filter_map(|r| r.stop.take())
            .map(|stop| stop.send(reason).is_ok())
            .filter(|told| *told)
            .count()
    }

    /// True once [`Sessions::close_all`] has run.
    fn closing(&self) -> bool {
        self.lock().closing
    }

    /// Sessions this process serves now (each is released when its task ends).
    pub(super) fn running(&self) -> usize {
        self.lock().running.len()
    }
}

/// A session being served. Its slot and its record go however its task ends: normally, by a
/// panic, or because the websocket upgrade was never carried out.
struct Serving {
    sessions: Arc<Sessions>,
    pool: Pool,
    id: Uuid,
    stop: oneshot::Receiver<&'static str>,
    forgotten: bool,
}

async fn forget(pool: &Pool, id: Uuid) {
    match tokio::time::timeout(SEND_TIMEOUT, records::forget(pool, id)).await {
        Ok(Ok(())) => {}
        // It is no longer reported, so it stops counting after `records::GONE_AFTER_SECS`.
        Ok(Err(e)) => {
            tracing::warn!(session = %id, error = %e, "sessions: the record of an ended session could not be removed");
        }
        Err(_) => {
            tracing::warn!(session = %id, "sessions: the record of an ended session was not removed in time");
        }
    }
}

/// Every ten minutes, forgets what is long over, rate limits that are full again too. A session whose process went without a word gets
/// its end in the audit trail here (`process-gone`).
pub async fn tidy(state: AppState) {
    let Auth::Tokens(pool) = &state.auth else {
        return;
    };
    loop {
        tokio::time::sleep(Duration::from_secs(600)).await;
        if let Err(e) = tidy_once(pool).await {
            tracing::warn!(error = %e, "sessions: old records could not be removed; trying again in ten minutes");
        }
        if let Err(e) = apelora_persistence::rate_limits::forget_full(pool).await {
            tracing::warn!(error = %e, "rate limits: old records could not be removed; trying again in ten minutes");
        }
    }
}

pub(super) async fn tidy_once(pool: &Pool) -> apelora_persistence::Result<()> {
    let mut tx = begin(pool).await?;
    for s in records::forget_old(&mut tx).await? {
        apelora_persistence::identity::audit_event(
            &mut *tx,
            &apelora_persistence::identity::AuditEntry {
                actor: &format!("user:{}", s.user_id),
                actor_type: "user",
                actor_name: Some(&s.person),
                action: "session.close",
                target: &approval_target(&s.application, &s.instance),
                outcome: "success",
                scope: Some(&s.resource()),
                detail: &json!({ "session": s.id, "reason": "process-gone" }),
            },
        )
        .await?;
    }
    commit(tx).await
}

impl Serving {
    /// The session ended: takes its record away, then releases its slot.
    async fn done(mut self) {
        self.forgotten = true;
        forget(&self.pool, self.id).await;
    }
}

impl Drop for Serving {
    fn drop(&mut self) {
        self.sessions.lock().running.remove(&self.id);
        if !self.forgotten
            && let Ok(runtime) = tokio::runtime::Handle::try_current()
        {
            let (pool, id) = (self.pool.clone(), self.id);
            runtime.spawn(async move { forget(&pool, id).await });
        }
    }
}

// ---- wire types -------------------------------------------------------------------------------

fn rfc3339(t: time::OffsetDateTime) -> String {
    t.format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_default()
}

/// What a person may open on one instance, with the reason when not.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct KindAccess {
    /// An access method for this instance.
    pub kind: SessionKind,
    /// True when the caller may open this kind of session now.
    pub allowed: bool,
    /// Why it is not available (permission, state, set-up). Absent when allowed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Another person must approve first (production). The request goes through `/approvals`.
    pub approval_required: bool,
}

/// What the caller may open on one instance of the application.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct InstanceAccess {
    /// The instance's name in Incus.
    pub instance: String,
    /// The module it belongs to.
    pub module: String,
    /// `linux` or `windows`: decides which kinds of session it offers.
    pub guest_os: GuestOs,
    /// Its status as Incus reports it; sessions open only into a `Running` instance.
    pub status: String,
    /// Each kind of session, with whether it may be opened now.
    pub kinds: Vec<KindAccess>,
}

/// What the caller may open on each instance of the application now.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AccessList {
    /// One entry per instance.
    pub items: Vec<InstanceAccess>,
    /// Incus could be read just now. When false, `items` is empty and nothing may be opened.
    pub observed: bool,
    /// `incus`, or `mock` when sessions reach a labelled fake shell.
    pub provider: ProviderMode,
    /// A session ends after this many seconds without input.
    pub idle_secs: u64,
    /// A session ends this many seconds after it opened, whatever happens.
    pub max_secs: u64,
    /// The most bytes a file copied into or out of an instance may have. Whoever may open a
    /// terminal in a Linux instance may copy files; 0: copying is turned off.
    pub file_max_bytes: u64,
}

/// A session to open into a running instance.
#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct NewSession {
    /// One of the session kinds returned by the application access list.
    pub kind: SessionKind,
    /// The terminal's width in characters; 80 when omitted.
    #[serde(default = "default_cols")]
    pub cols: u16,
    /// The terminal's height in lines; 24 when omitted.
    #[serde(default = "default_rows")]
    pub rows: u16,
}

fn default_cols() -> u16 {
    80
}
fn default_rows() -> u16 {
    24
}

/// A single-use ticket that opens the session. It works once, from the page that asked for it,
/// until `expiresAt`.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SessionTicket {
    /// The session's id.
    pub id: Uuid,
    /// Shown once. Present it as the `ticket.<value>` sub-protocol when opening the websocket;
    /// never put it in a URL.
    pub ticket: String,
    /// When the unused ticket stops working (RFC 3339), about a minute after it was issued.
    pub expires_at: String,
    /// Path of the websocket, relative to the API.
    pub connect_path: String,
    /// The websocket sub-protocol to ask for, beside the ticket: `apelora.session.v1`.
    pub protocol: String,
    /// The kind of session.
    pub kind: SessionKind,
    /// The instance it opens into.
    pub instance: String,
    /// The session ends after this many seconds without input.
    pub idle_secs: u64,
    /// The session ends this many seconds after it opened, whatever happens.
    pub max_secs: u64,
    /// Where the instance lives: a `mock` provider's sessions talk to a labelled fake shell.
    pub provider: ProviderMode,
}

/// An open session.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SessionInfo {
    /// The session's id.
    pub id: Uuid,
    /// The application the instance belongs to.
    pub application: String,
    /// The instance it runs in.
    pub instance: String,
    /// An access method for this instance.
    pub kind: SessionKind,
    /// Who opened it.
    pub person: String,
    /// When it opened (RFC 3339).
    pub started_at: String,
    /// The absolute limit: the session ends then whatever happens.
    pub ends_by: String,
    /// When the person last typed (the start until they do).
    pub last_activity_at: String,
    /// When the session ends unless the person types before then.
    pub idle_ends_at: String,
    /// The caller's own session.
    pub mine: bool,
}

/// Open sessions the caller may see: their own, and those on applications they operate.
#[derive(Serialize, ToSchema)]
pub struct SessionList {
    /// One entry per session.
    pub items: Vec<SessionInfo>,
}

// ---- helpers ----------------------------------------------------------------------------------

pub(super) fn conflict(code: &'static str, msg: impl Into<String>) -> ApiError {
    ApiError::new(StatusCode::CONFLICT, code, msg)
}

pub(super) fn not_found(what: &str) -> ApiError {
    ApiError::new(
        StatusCode::NOT_FOUND,
        "not_found",
        format!("not found: {what}"),
    )
}

pub(super) fn enabled(state: &AppState) -> Res<()> {
    if state.console.enabled {
        Ok(())
    } else {
        Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "console_disabled",
            "interactive sessions are turned off on this control plane",
        ))
    }
}

/// The application's own instances Incus reports, with each module's guest system from the
/// recorded deployment. `None` when Incus cannot be read.
pub(super) async fn instances_of(
    state: &AppState,
    row: &db::ApplicationRow,
) -> Res<Option<Vec<(Instance, GuestOs)>>> {
    // Sessions run through the home sector's Incus only: an application in another sector has
    // no instance a session could open here (ADR 0018), whatever the home sector holds.
    if row.sector.is_some() {
        return Ok(Some(Vec::new()));
    }
    let pool = store(state)?;
    let deployments = db::deployments_of(pool, row.id).await?;
    let dep = pick_deployment(row, &deployments);
    let project = dep.as_ref().map(|d| d.project.clone());
    let desired = dep.as_ref().map(desired_of).unwrap_or_default();
    let Ok(all) = state.provider.instances().await else {
        return Ok(None);
    };
    let mut out: Vec<(Instance, GuestOs)> = all
        .into_iter()
        .filter(|i| {
            i.managed
                && project.as_deref() == Some(i.project.as_str())
                && i.owner.as_ref().is_some_and(|o| o.application == row.name)
        })
        .map(|i| {
            let os = i
                .owner
                .as_ref()
                .and_then(|o| desired.iter().find(|d| d.module == o.module))
                .map(|d| d.guest_os)
                .unwrap_or_default();
            (i, os)
        })
        .collect();
    out.sort_by(|a, b| a.0.name.cmp(&b.0.name));
    Ok(Some(out))
}

pub(super) fn facts_of(i: &Instance, state: &AppState) -> Facts {
    Facts {
        observed: true,
        found: true,
        status: i.status.clone(),
        unreachable: i.unreachable,
        rdp_gateway: state.console.rdp_gateway,
        powershell: state.console.powershell,
    }
}

/// Why the caller cannot use this kind of session on this application, or `None` if they can.
pub(super) fn permission_problem(
    p: &Principal,
    kind: SessionKind,
    res: &Resource,
) -> Option<String> {
    if !p
        .caller
        .as_ref()
        .is_some_and(|c| c.kind == super::authz::CallerKind::User)
    {
        return Some("interactive sessions are for signed-in people".into());
    }
    if p.personal_token.is_some() {
        return Some(
            "interactive sessions need you to sign in; a personal token cannot open one".into(),
        );
    }
    allow(p, kind.permission(), res)
        .err()
        .map(|_| format!("you do not have {} on this application", kind.permission()))
}

fn needs_approval(p: &Principal, kind: SessionKind, res: &Resource) -> bool {
    p.caller
        .as_ref()
        .is_some_and(|c| c.engine.needs_approval_on(kind.permission(), res))
}

/// The approval target for one instance (`instance:<application>/<instance>`).
pub(super) fn approval_target(application: &str, instance: &str) -> String {
    format!("instance:{application}/{instance}")
}

/// The application an approval target (`instance:<application>/<instance>`) refers to, as a
/// resource. `None` when the target is malformed or the application does not exist.
pub(super) async fn approval_resource(state: &AppState, target: &str) -> Res<Option<Resource>> {
    let Some(rest) = target.strip_prefix("instance:") else {
        return Ok(None);
    };
    let Some((application, instance)) = rest.split_once('/') else {
        return Ok(None);
    };
    if !is_valid_name(application) || !is_valid_name(instance) {
        return Ok(None);
    }
    let pool = store(state)?;
    Ok(db::application_row(pool, application)
        .await?
        .map(|r| resource_of(&r)))
}

// ---- GET /applications/{name}/access ----------------------------------------------------------

// A menu never executes code in a guest. Recheck the selected program at ticket issue,
// before spending an approval. A failed metadata request must never enable a session.
/// The audit reason and the answer for a request over a limit. A request rate is `429
/// rate_limited` with `Retry-After`; the number of sessions a person holds is not lifted by
/// waiting, so it is a conflict.
pub(super) fn refused(why: Refusal) -> (&'static str, ApiError) {
    match why {
        Refusal::Rate { retry_after_secs } => (
            "rate",
            ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                "rate_limited",
                format!(
                    "too many requests for sessions or files; try again in {retry_after_secs} s"
                ),
            )
            .with_retry_after(retry_after_secs),
        ),
        Refusal::Cap => (
            "cap",
            conflict(
                "too_many_sessions",
                "you already have the most sessions allowed; close one first",
            ),
        ),
    }
}

/// The command a session runs: the kind's command with the program the instance really has in
/// its place. bash would run `.bashrc` from the session's home directory, which is the working
/// directory (`/tmp` by default) and may be writable by anything in the guest, so it starts
/// without its start-up files.
fn session_command(command: &[&str], program: Option<&str>) -> Vec<String> {
    let mut command: Vec<String> = command.iter().map(|s| (*s).to_owned()).collect();
    if let Some(path) = program {
        command[0] = path.to_owned();
        if path.ends_with("/bash") {
            command.extend(["--norc".to_owned(), "--noprofile".to_owned()]);
        }
    }
    command
}

/// The environment of a Linux session. The home directory is the working directory, which other
/// processes in the guest may be able to write, so nothing is read from it or written to it: no
/// key bindings (`INPUTRC` for readline, `EDITRC` for libedit: a planted file could bind Enter to
/// a command run with the person's database sign-in) and no history (every person's session runs
/// as the same user, so a history file would show one person's commands to the next).
fn linux_env(home: &str) -> BTreeMap<String, String> {
    let mut env: BTreeMap<String, String> = [
        ("TERM", "xterm-256color"),
        ("HOME", home),
        ("LANG", "C.UTF-8"),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v.to_owned()))
    .collect();
    for name in [
        "INPUTRC",
        "EDITRC",
        "HISTFILE",
        "PSQL_HISTORY",
        "MYSQL_HISTFILE",
        "VALKEYCLI_HISTFILE",
    ] {
        env.insert(name.to_owned(), "/dev/null".to_owned());
    }
    env
}

pub(super) async fn linux_program(
    state: &AppState,
    i: &Instance,
    kind: SessionKind,
    deadline: tokio::time::Instant,
) -> Result<&'static str, &'static str> {
    if tokio::time::Instant::now() >= deadline {
        return Err("cannot verify the program on this instance right now");
    }
    let user = state.console.user_for(kind);
    let check = state.provider.console_program(i, kind, user.uid, user.gid);
    match tokio::time::timeout_at(deadline, check).await {
        Ok(Ok(Some(path))) => Ok(path),
        Ok(Ok(None)) if kind.is_shell() => {
            Err("no supported shell is executable by the session user")
        }
        Ok(Ok(None)) => Err("the client is missing or the session user cannot run it"),
        _ => Err("cannot verify the program on this instance right now"),
    }
}

async fn access_for(
    state: &AppState,
    p: &Principal,
    res: &Resource,
    i: Instance,
    os: GuestOs,
    deadline: tokio::time::Instant,
) -> InstanceAccess {
    let facts = facts_of(&i, state);
    let mut kinds = Vec::new();
    for &kind in SessionKind::offered_for(os) {
        // Offered only to who may be root, and only where that differs from the terminal.
        if kind == SessionKind::RootTerminal
            && (state.console.uid == 0 || permission_problem(p, kind, res).is_some())
        {
            continue;
        }
        let mut problem = if !state.console.enabled {
            Some("interactive sessions are turned off on this control plane".to_owned())
        } else {
            permission_problem(p, kind, res).or_else(|| availability(kind, &facts).err())
        };
        if os == GuestOs::Linux {
            if problem.is_none() {
                problem = linux_program(state, &i, kind, deadline)
                    .await
                    .err()
                    .map(str::to_owned);
            }
            // Keep the reason for an unavailable shell. Optional clients are listed only
            // when found, so a caller without console permission learns no guest inventory.
            if !kind.is_shell() && problem.is_some() {
                continue;
            }
        }
        kinds.push(KindAccess {
            kind,
            allowed: problem.is_none(),
            reason: problem,
            approval_required: needs_approval(p, kind, res),
        });
    }
    InstanceAccess {
        module: i
            .owner
            .as_ref()
            .map(|o| o.module.clone())
            .unwrap_or_default(),
        instance: i.name,
        guest_os: os,
        status: i.status,
        kinds,
    }
}

/// What the caller may open on each instance of the application now, with the reason when not.
/// This is the source for the interface's menu entries. Needs `application.view`.
#[utoipa::path(get, path = "/api/v1/applications/{name}/access", tag = "sessions", operation_id = "application_access",
    params(("name" = String, Path, description = "Application name")),
    responses((status = 200, body = AccessList), (status = 404, body = ErrorBody)))]
pub(super) async fn access(
    State(state): State<AppState>,
    Extension(p): Extension<Principal>,
    Path(name): Path<String>,
) -> Res<Json<AccessList>> {
    let (row, res) = load(&state, &p, &name).await?;
    let found = instances_of(&state, &row).await?;
    let observed = found.is_some();
    // Keep instance ordering and bound concurrent Incus requests across replicas.
    // One budget for the entire inventory, including queued instances.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(6);
    let items = stream::iter(found.unwrap_or_default())
        .map(|(i, os)| access_for(&state, &p, &res, i, os, deadline))
        .buffered(4)
        .collect()
        .await;
    Ok(Json(AccessList {
        items,
        observed,
        provider: state.provider.mode(),
        idle_secs: state.console.idle.as_secs(),
        max_secs: state.console.max.as_secs(),
        file_max_bytes: state.console.file_max,
    }))
}

// ---- POST /applications/{name}/instances/{instance}/remote-sessions ----------------------------------

fn origin_of(headers: &HeaderMap) -> Option<String> {
    headers
        .get(ORIGIN)
        .and_then(|v| v.to_str().ok())
        .map(|o| o.trim_end_matches('/').to_ascii_lowercase())
}

/// Opens a session: checks the caller, the instance and the approval rule, and answers with a
/// single-use ticket for the websocket. Needs `instance.console` (terminal, PowerShell),
/// `instance.root` (terminal as root) or `instance.desktop` (RDP) on the application; in
/// production also an approval (`Apelora-Approval: <id>`) of that permission on
/// `instance:<application>/<instance>`.
#[utoipa::path(post, path = "/api/v1/applications/{name}/instances/{instance}/remote-sessions", tag = "sessions", operation_id = "open_remote_session",
    params(("name" = String, Path, description = "Application name"), ("instance" = String, Path, description = "Instance name")),
    request_body = NewSession,
    responses((status = 201, body = SessionTicket), (status = 400, body = ErrorBody), (status = 403, body = ErrorBody),
        (status = 404, body = ErrorBody), (status = 409, body = ErrorBody), (status = 429, body = ErrorBody)))]
pub(super) async fn open(
    State(state): State<AppState>,
    Extension(p): Extension<Principal>,
    Path((name, instance)): Path<(String, String)>,
    headers: HeaderMap,
    body: Result<Json<NewSession>, axum::extract::rejection::JsonRejection>,
) -> Res<(StatusCode, Json<SessionTicket>)> {
    enabled(&state)?;
    let Json(req) = body.map_err(|e| bad_request(e.body_text()))?;
    if !is_valid_name(&instance) {
        return Err(bad_request("invalid instance name"));
    }
    if !(1..=1000).contains(&req.cols) || !(1..=1000).contains(&req.rows) {
        return Err(bad_request("the terminal size is out of range"));
    }
    let (row, res) = load(&state, &p, &name).await?;
    let pool = store(&state)?;
    let target = approval_target(&name, &instance);
    let deny = |outcome_reason: &str| {
        let (pool, p, res, target) = (pool.clone(), p.clone(), res.clone(), target.clone());
        let reason = outcome_reason.to_owned();
        async move {
            audit_failed(
                "session.denied",
                audit_alone(
                    &pool,
                    &p,
                    "session.denied",
                    &target,
                    "denied",
                    Some(&res),
                    &json!({ "reason": reason, "kind": req.kind.as_str() }),
                )
                .await,
            );
        }
    };

    // The exact instance: Apelora's, in this application, and visible to the caller (404 otherwise).
    let Some(found) = instances_of(&state, &row).await? else {
        deny("incus unreadable").await;
        return Err(conflict(
            "instance_state_unknown",
            "the control plane cannot read Incus, so it does not know whether the instance is running; no session was opened",
        ));
    };
    let Some((inst, os)) = found.into_iter().find(|(i, _)| i.name == instance) else {
        return Err(not_found(&format!(
            "instance {instance} of application {name}"
        )));
    };
    if !SessionKind::offered_for(os).contains(&req.kind) {
        return Err(bad_request(format!(
            "a {} module does not offer a {} session",
            match os {
                GuestOs::Linux => "Linux",
                GuestOs::Windows => "Windows",
            },
            req.kind.as_str()
        )));
    }
    if let Some(problem) = permission_problem(&p, req.kind, &res) {
        deny(&problem).await;
        return Err(ApiError::new(StatusCode::FORBIDDEN, "forbidden", problem));
    }
    if let Err(reason) = availability(req.kind, &facts_of(&inst, &state)) {
        deny(&reason).await;
        return Err(conflict("session_unavailable", reason));
    }
    // `permission_problem` above let only people through.
    let Some(caller) = p.caller.as_deref() else {
        return Err(not_found("person"));
    };
    let program = if os == GuestOs::Linux {
        // The program check asks Incus several questions: a person over a limit is refused first.
        let admitted = {
            let mut conn = pool
                .acquire()
                .await
                .map_err(apelora_persistence::StoreError::from)?;
            records::admit(&mut conn, caller.id, limits(&state.console)).await?
        };
        if let Err(why) = admitted {
            let (reason, error) = refused(why);
            deny(reason).await;
            return Err(error);
        }
        match linux_program(
            &state,
            &inst,
            req.kind,
            tokio::time::Instant::now() + Duration::from_secs(3),
        )
        .await
        {
            Ok(path) => Some(path),
            Err(reason) => {
                records::count_request(pool, caller.id).await?;
                deny(reason).await;
                return Err(conflict("session_unavailable", reason));
            }
        }
    } else {
        None
    };
    // Reserve the slot before spending the approval, so a refusal by a limit never burns a
    // single-use approval another person had to grant.
    let raw = random_ticket()?;
    let hash = digest(&raw);
    let id = Uuid::new_v4();
    let ticket = RemoteSession {
        id,
        user_id: caller.id,
        person: p.name.clone(),
        groups: caller.subject.groups.iter().copied().collect(),
        mfa: caller.subject.mfa,
        sign_in: p.session.map(|s| s.id),
        sign_in_method: p.session.map(|s| s.method.as_str().to_owned()),
        organization_id: res.organization,
        project_id: res.project,
        application_id: res.application,
        environment: res.environment.map(|e| e.as_str().to_owned()),
        pool: res.pool.clone(),
        application: name.clone(),
        incus_project: inst.project.clone(),
        instance: instance.clone(),
        module: inst
            .owner
            .as_ref()
            .map(|o| o.module.clone())
            .unwrap_or_default(),
        kind: req.kind.as_str().to_owned(),
        program: program.map(str::to_owned),
        cols: i32::from(req.cols),
        rows: i32::from(req.rows),
        origin: origin_of(&headers),
        approval: None,
        started_at: None,
        ends_by: None,
        idle_secs: None,
        last_input_at: None,
    };
    let ttl = state.console.ticket_ttl.as_secs_f64();
    let expires = match records::issue(pool, &hash, ttl, &ticket, limits(&state.console)).await? {
        Ok(expires) => expires,
        Err(why) => {
            let (reason, error) = refused(why);
            deny(reason).await;
            return Err(error);
        }
    };
    let approval = match guard_on(&state, &p, &headers, req.kind.permission(), &target, &res).await
    {
        Ok(a) => a,
        Err(e) => {
            forget(pool, id).await;
            deny("approval").await;
            return Err(e);
        }
    };
    // Nobody has the ticket yet: without its audit row it is never handed out.
    let recorded: Res<()> = async {
        let mut tx = begin(pool).await?;
        if let Some(approval) = approval {
            records::set_approval(&mut *tx, id, approval).await?;
        }
        audit_scoped(
            &mut tx,
            &p,
            "session.request",
            &target,
            "success",
            Some(&res),
            &json!({ "session": id, "kind": req.kind.as_str(), "approval": approval }),
        )
        .await?;
        Ok(commit(tx).await?)
    }
    .await;
    if let Err(e) = recorded {
        forget(pool, id).await;
        return Err(e);
    }
    Ok((
        StatusCode::CREATED,
        Json(SessionTicket {
            id,
            ticket: raw,
            expires_at: rfc3339(expires),
            connect_path: CONNECT_PATH.into(),
            protocol: PROTOCOL.into(),
            kind: req.kind,
            instance,
            idle_secs: state.console.idle.as_secs(),
            max_secs: state.console.max.as_secs(),
            provider: state.provider.mode(),
        }),
    ))
}

// ---- GET /remote-sessions, DELETE /remote-sessions/{id} ------------------------------------------------

/// Open sessions the caller started, and those on applications they may operate.
#[utoipa::path(get, path = "/api/v1/remote-sessions", tag = "sessions", operation_id = "remote_sessions",
    responses((status = 200, body = SessionList), (status = 401, body = ErrorBody)))]
pub(super) async fn list(
    State(state): State<AppState>,
    Extension(p): Extension<Principal>,
) -> Res<Json<SessionList>> {
    let me = p.caller.as_ref().map(|c| c.id);
    // Development mode has no database, and opens no sessions.
    let open = match &state.auth {
        Auth::Tokens(pool) => records::open(pool).await?,
        Auth::DisabledForDevelopment => Vec::new(),
    };
    let g = state.sessions.lock();
    let items = open
        .into_iter()
        .filter(|r| {
            Some(r.user_id) == me || allow(&p, "application.operate", &r.resource()).is_ok()
        })
        .filter_map(|r| {
            // For the sessions of this process the memory is a few seconds ahead of the record.
            let typed = g
                .running
                .get(&r.id)
                .map(|x| x.last_input)
                .or(r.last_input_at)?;
            Some(SessionInfo {
                id: r.id,
                kind: SessionKind::parse(&r.kind)?,
                application: r.application,
                instance: r.instance,
                person: r.person,
                started_at: rfc3339(r.started_at?),
                ends_by: rfc3339(r.ends_by?),
                last_activity_at: rfc3339(typed),
                idle_ends_at: rfc3339(typed + time::Duration::seconds(r.idle_secs?)),
                mine: Some(r.user_id) == me,
            })
        })
        .collect();
    Ok(Json(SessionList { items }))
}

/// Ends a session within about a second, whichever control plane process serves it. Allowed for
/// the person who has it and for whoever may operate its application. Anything else answers 404.
#[utoipa::path(delete, path = "/api/v1/remote-sessions/{id}", tag = "sessions", operation_id = "end_remote_session",
    params(("id" = Uuid, Path, description = "Session id")),
    responses((status = 204), (status = 404, body = ErrorBody)))]
pub(super) async fn terminate(
    State(state): State<AppState>,
    Extension(p): Extension<Principal>,
    Path(id): Path<Uuid>,
) -> Res<StatusCode> {
    let pool = store(&state)?;
    let me = p.caller.as_ref().map(|c| c.id);
    let session = records::opened(pool, id)
        .await?
        .filter(|r| {
            Some(r.user_id) == me || allow(&p, "application.operate", &r.resource()).is_ok()
        })
        .ok_or_else(|| not_found("session"))?;
    let mut tx = begin(pool).await?;
    records::ask_to_stop(&mut *tx, id).await?;
    audit_scoped(
        &mut tx,
        &p,
        "session.terminate",
        &approval_target(&session.application, &session.instance),
        "success",
        Some(&session.resource()),
        &json!({ "session": id }),
    )
    .await?;
    commit(tx).await?;
    // Served by another process, it ends there within about a second (`Sessions::watch`).
    state.sessions.stop(id, "terminated");
    Ok(StatusCode::NO_CONTENT)
}

// ---- GET /remote-sessions/connect (websocket) -------------------------------------------------

/// The client's address: the connection's peer, or the address a trusted proxy
/// (`APELORA_TRUSTED_PROXIES`) forwarded for, as the rate limits see it
/// (`rate_limit::client_ip`). `None` when the server runs without connection information.
pub(super) struct ClientAddress(pub(super) Option<IpAddr>);

impl FromRequestParts<AppState> for ClientAddress {
    type Rejection = std::convert::Infallible;
    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        Ok(ClientAddress(
            state
                .rate_limits
                .client_of(&parts.extensions, &parts.headers),
        ))
    }
}

fn ticket_from(headers: &HeaderMap) -> Option<String> {
    headers
        .get_all(SEC_WEBSOCKET_PROTOCOL)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .map(str::trim)
        .find_map(|p| p.strip_prefix("ticket."))
        // Anything else was never a ticket, and need not be looked up.
        .filter(|t| t.len() == 64 && t.bytes().all(|b| b.is_ascii_hexdigit()))
        .map(str::to_owned)
}

/// A browser's `Origin` is acceptable when it is this API's own host or one of the configured
/// origins. A request without `Origin` (not a browser) passes this test but must then match a
/// ticket that was also issued without one.
fn origin_allowed(origin: Option<&str>, host: Option<&str>, allowed: &[String]) -> bool {
    let Some(o) = origin else { return true };
    if allowed.iter().any(|a| a.eq_ignore_ascii_case(o)) {
        return true;
    }
    let authority = o
        .strip_prefix("https://")
        .or_else(|| o.strip_prefix("http://"));
    matches!((authority, host), (Some(a), Some(h)) if a.eq_ignore_ascii_case(h))
}

fn refuse(status: StatusCode, code: &'static str, msg: &'static str) -> Response {
    ApiError::new(status, code, msg).into_response()
}

/// The websocket of a session. Authenticated by its ticket alone, which is why it sits outside
/// the bearer-token layer: browsers cannot set headers on a websocket.
pub(super) async fn connect(
    State(state): State<AppState>,
    ws: WebSocketUpgrade,
    headers: HeaderMap,
    ClientAddress(client): ClientAddress,
) -> Response {
    if !state.console.enabled {
        return refuse(
            StatusCode::SERVICE_UNAVAILABLE,
            "console_disabled",
            "interactive sessions are turned off on this control plane",
        );
    }
    let origin = origin_of(&headers);
    let host = headers.get(HOST).and_then(|v| v.to_str().ok());
    if !origin_allowed(origin.as_deref(), host, &state.console.allowed_origins) {
        return refuse(
            StatusCode::FORBIDDEN,
            "origin_not_allowed",
            "this page may not open sessions on this control plane",
        );
    }
    if state.sessions.closing() {
        return refuse(
            StatusCode::SERVICE_UNAVAILABLE,
            "not_ready",
            "the control plane is stopping; open the session again in a moment",
        );
    }
    let Some(raw) = ticket_from(&headers) else {
        return refuse(
            StatusCode::UNAUTHORIZED,
            "ticket_required",
            "a session ticket is required",
        );
    };
    let Auth::Tokens(pool) = &state.auth else {
        return refuse(
            StatusCode::UNAUTHORIZED,
            "ticket_invalid",
            "the session ticket is unknown, used or expired",
        );
    };
    // Spending the ticket also counts the session as open, until `serving` is dropped.
    let spent = records::spend(
        pool,
        &digest(&raw),
        state.sessions.process,
        state.console.max.as_secs_f64(),
        i64::try_from(state.console.idle.as_secs()).unwrap_or(i64::MAX),
    )
    .await;
    let row = match spent {
        Ok(Some(row)) => row,
        Ok(None) => {
            return refuse(
                StatusCode::UNAUTHORIZED,
                "ticket_invalid",
                "the session ticket is unknown, used or expired",
            );
        }
        Err(e) => return ApiError::from(e).into_response(),
    };
    let Some(serving) = state.sessions.start(pool, &row) else {
        forget(pool, row.id).await;
        return refuse(
            StatusCode::SERVICE_UNAVAILABLE,
            "not_ready",
            "the control plane is stopping; open the session again in a moment",
        );
    };
    let ticket = match Ticket::of(pool, row).await {
        Ok(Some(t)) => t,
        Ok(None) => {
            // Another release issued it for something this one does not know.
            return refuse(
                StatusCode::UNAUTHORIZED,
                "ticket_invalid",
                "the session ticket is unknown, used or expired",
            );
        }
        Err(e) => return e.into_response(),
    };
    if ticket.origin != origin {
        // Spent above, so a stolen ticket cannot be retried from the right place either.
        audit_failed(
            "session.denied",
            audit_alone(
                pool,
                &ticket.principal,
                "session.denied",
                &approval_target(&ticket.application, &ticket.instance),
                "denied",
                Some(&ticket.resource),
                &json!({
                    "session": ticket.id, "kind": ticket.kind.as_str(),
                    "reason": "origin differs from the one the ticket was issued to",
                }),
            )
            .await,
        );
        return refuse(
            StatusCode::FORBIDDEN,
            "origin_not_allowed",
            "the session ticket was issued to another page",
        );
    }
    ws.protocols([PROTOCOL])
        .max_message_size(MAX_INBOUND)
        .max_frame_size(MAX_INBOUND)
        .on_upgrade(move |socket| run(state, ticket, serving, socket, client))
}

fn closing(reason: &'static str) -> Message {
    Message::Text(
        json!({ "type": "closed", "reason": reason })
            .to_string()
            .into(),
    )
}

/// Sends to the browser, giving up if it has stopped reading: a stalled client must not hold the
/// session's timers, limits and cleanup hostage.
async fn ws_send(socket: &mut WebSocket, m: Message) -> bool {
    matches!(
        tokio::time::timeout(SEND_TIMEOUT, socket.send(m)).await,
        Ok(Ok(()))
    )
}

async fn send_close(socket: &mut WebSocket, reason: &'static str) {
    let _ = ws_send(socket, closing(reason)).await;
    let _ = ws_send(
        socket,
        Message::Close(Some(CloseFrame {
            code: 1000,
            reason: reason.into(),
        })),
    )
    .await;
}

/// Does the person still hold the permission, is the account still enabled, and, when the
/// session was opened with an Apelora sign-in (`apu_`, carried in the ticket's principal), is
/// that sign-in still live (not signed out, revoked, reset or past its absolute expiry)?
/// Re-reads the sign-in, the account, their group memberships recorded in Apelora, and their
/// assignments. Groups that mirror an identity-provider group keep the value from sign-in: the
/// provider cannot be asked again without a token.
///
/// `id` names the session, or the copy of a file (`files`), in the logs.
pub(super) async fn still_allowed(
    state: &AppState,
    id: Uuid,
    person: &Principal,
    permission: &str,
    resource: &Resource,
) -> Option<bool> {
    let Auth::Tokens(pool) = &state.auth else {
        return Some(false);
    };
    let c: &Caller = person.caller.as_deref()?;
    // `None` (cannot tell) is logged: repeated, it ends the session as `access-unverifiable`.
    let unverifiable = |what: &str, e: &dyn std::fmt::Display| {
        tracing::warn!(session = %id, check = what, error = %e, "session: cannot re-check access");
    };
    let mut mfa = c.subject.mfa;
    if let Some(sign_in) = &person.session {
        match apelora_persistence::user_sessions::live_session_mfa(pool, sign_in.id).await {
            // A second factor that was taken away since no longer counts.
            Ok(Some(now)) => mfa &= now,
            Ok(None) => return Some(false),
            Err(e) => {
                unverifiable("sign-in", &e);
                return None;
            }
        }
    }
    match apelora_persistence::identity::user(pool, c.id).await {
        Ok(Some(u)) if u.disabled_at.is_none() => {
            // The way they signed in is still accepted: a session ends when it is turned off.
            let accepted = match person.session.map(|s| s.method) {
                Some(SessionMethod::Password) => state.local_accounts_enabled(),
                // Turning a directory off revokes the sign-ins of its people, read above.
                Some(SessionMethod::Directory) => true,
                None => state.accepts_issuer(&u.issuer),
            };
            if !accepted {
                return Some(false);
            }
        }
        Ok(_) => return Some(false),
        Err(e) => {
            unverifiable("account", &e);
            return None;
        }
    }
    let mut groups: BTreeSet<Uuid> = apelora_persistence::identity::member_groups(pool, c.id)
        .await
        .map_err(|e| unverifiable("groups", &e))
        .ok()?;
    groups.extend(
        apelora_persistence::identity::external_groups(pool, &c.subject.groups)
            .await
            .map_err(|e| unverifiable("identity-provider groups", &e))
            .ok()?,
    );
    let mut db = apelora_persistence::connection(pool)
        .await
        .map_err(|e| unverifiable("role assignments", &e))
        .ok()?;
    match super::caller_for(&mut db, c.kind, c.id, groups, mfa).await {
        Ok(fresh) => Some(fresh.check(permission, resource).allowed),
        Err(e) => {
            unverifiable("role assignments", &e.message);
            None
        }
    }
}

async fn run(
    state: AppState,
    ticket: Ticket,
    mut serving: Serving,
    socket: WebSocket,
    client: Option<IpAddr>,
) {
    serve(
        &state,
        &ticket,
        &mut serving.stop,
        &serving.pool,
        socket,
        client,
    )
    .await;
    serving.done().await;
}

async fn serve(
    state: &AppState,
    ticket: &Ticket,
    stop: &mut oneshot::Receiver<&'static str>,
    pool: &Pool,
    mut socket: WebSocket,
    client: Option<IpAddr>,
) {
    let cfg = state.console.clone();
    let target = approval_target(&ticket.application, &ticket.instance);
    let Some(command) = ticket.kind.command() else {
        send_close(&mut socket, "unsupported").await;
        return;
    };
    let source = client.map(|a| a.to_string());
    // The ticket can be up to a minute old: check the person once more before opening anything.
    let allowed = || {
        still_allowed(
            state,
            ticket.id,
            &ticket.principal,
            ticket.kind.permission(),
            &ticket.resource,
        )
    };
    match allowed().await {
        Some(true) => {}
        other => {
            let reason = if other == Some(false) {
                "access-revoked"
            } else {
                "access-unverifiable"
            };
            audit_failed(
                "session.open",
                audit_alone(
                    pool,
                    &ticket.principal,
                    "session.open",
                    &target,
                    "denied",
                    Some(&ticket.resource),
                    &json!({
                        "session": ticket.id, "kind": ticket.kind.as_str(),
                        "reason": reason, "source": source,
                    }),
                )
                .await,
            );
            send_close(&mut socket, reason).await;
            return;
        }
    }
    // Numeric users mean nothing in a Windows guest; do not pretend to drop privileges there.
    let linux = ticket.program.is_some();
    let command = session_command(command, ticket.program.as_deref());
    // A remote desktop carries the RDP byte stream between the person's client and the guest:
    // no terminal, no environment, nothing in it that Apelora reads.
    let interactive = ticket.kind.interactive();
    let user = cfg.user_for(ticket.kind);
    let req = ShellRequest {
        project: ticket.project.clone(),
        name: ticket.instance.clone(),
        command,
        uid: linux.then_some(user.uid),
        gid: linux.then_some(user.gid),
        cwd: linux.then_some(user.cwd),
        env: if linux {
            linux_env(&user.home)
        } else if interactive {
            [("TERM".to_owned(), "xterm-256color".to_owned())].into()
        } else {
            BTreeMap::new()
        },
        cols: ticket.cols,
        rows: ticket.rows,
        interactive,
    };
    let mut shell = match state.provider.open_shell(&req).await {
        Ok(s) => s,
        Err(e) => {
            let why = match &e {
                AdapterError::NotFound(_) => "the instance no longer exists",
                AdapterError::Api { status: 409, .. } => "the instance is not running",
                _ => "the control plane could not reach the instance",
            };
            tracing::warn!(session = %ticket.id, error = %e, "session could not be opened");
            audit_failed(
                "session.open",
                audit_alone(
                    pool,
                    &ticket.principal,
                    "session.open",
                    &target,
                    "failed",
                    Some(&ticket.resource),
                    &json!({ "session": ticket.id, "kind": ticket.kind.as_str(), "reason": why, "source": source }),
                )
            .await,
            );
            let _ = ws_send(
                &mut socket,
                Message::Text(
                    json!({ "type": "error", "message": why })
                        .to_string()
                        .into(),
                ),
            )
            .await;
            send_close(&mut socket, "error").await;
            return;
        }
    };
    // A session that cannot be recorded is not allowed to run.
    if audit_alone(
        pool,
        &ticket.principal,
        "session.open",
        &target,
        "success",
        Some(&ticket.resource),
        &json!({
            "session": ticket.id, "kind": ticket.kind.as_str(), "approval": ticket.approval,
            "source": source, "module": ticket.module, "runsAs": linux.then_some(user.uid),
            "program": ticket.program,
            "provider": state.provider.mode(),
        }),
    )
    .await
    .map_err(|e| tracing::error!(session = %ticket.id, error = %e, "audit: could not record session.open; the session is refused"))
    .is_err()
    {
        drop(shell);
        send_close(&mut socket, "error").await;
        return;
    }

    let started = Instant::now();
    let max_at = tokio::time::Instant::now() + cfg.max;
    let mut idle_at = tokio::time::Instant::now() + cfg.idle;
    let mut recheck = tokio::time::interval(cfg.recheck);
    recheck.reset();
    let (mut bytes_in, mut bytes_out) = (0usize, 0usize);
    let (mut window_start, mut window_bytes) = (Instant::now(), 0usize);
    let mut recheck_failures = 0u32;
    // The sessions list shows the last input; noting it at most once a second keeps the shared
    // lock off the typing path.
    let mut noted = Instant::now();

    // `biased`: the limits and the stop signal are looked at before any traffic, and every send
    // is bounded, so neither a flood of output nor a peer that stopped reading can keep a
    // session alive past its limits.
    let reason: &'static str = loop {
        tokio::select! {
            biased;
            _ = tokio::time::sleep_until(max_at) => break "max-duration",
            why = &mut *stop => break why.unwrap_or("terminated"),
            _ = tokio::time::sleep_until(idle_at) => break "idle",
            _ = recheck.tick() => {
                match allowed().await {
                    Some(true) => recheck_failures = 0,
                    Some(false) => break "access-revoked",
                    None => {
                        recheck_failures += 1;
                        if recheck_failures >= RECHECK_FAILURES_TOLERATED { break "access-unverifiable"; }
                    }
                }
            }
            out = shell.output.recv() => match out {
                Some(bytes) => {
                    bytes_out += bytes.len();
                    if !ws_send(&mut socket, Message::Binary(bytes.into())).await { break "stalled"; }
                }
                None => break "exited",
            },
            msg = socket.recv() => {
                let size = match &msg {
                    Some(Ok(Message::Binary(b))) => b.len(),
                    Some(Ok(Message::Text(t))) => t.len(),
                    _ => 0,
                };
                if size > 0 {
                    if window_start.elapsed() >= Duration::from_secs(1) {
                        (window_start, window_bytes) = (Instant::now(), 0);
                    }
                    window_bytes += size;
                    if window_bytes > MAX_INBOUND_BYTES_PER_SEC { break "rate-limited"; }
                }
                match msg {
                    Some(Ok(Message::Binary(b))) => {
                        bytes_in += b.len();
                        idle_at = tokio::time::Instant::now() + cfg.idle;
                        if noted.elapsed() >= Duration::from_secs(1) {
                            noted = Instant::now();
                            state.sessions.touch(ticket.id);
                        }
                        let sent = tokio::time::timeout(SEND_TIMEOUT, shell.input.send(ShellInput::Data(b.to_vec()))).await;
                        match sent {
                            Ok(Ok(())) => {}
                            Ok(Err(_)) => break "exited",
                            Err(_) => break "stalled",
                        }
                    }
                    Some(Ok(Message::Text(t))) if interactive => {
                        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&t)
                            && v["type"] == "resize"
                        {
                            let dim = |k: &str| v[k].as_u64().filter(|n| (1..=1000).contains(n)).map(|n| n as u16);
                            if let (Some(cols), Some(rows)) = (dim("cols"), dim("rows")) {
                                // Never wait on a resize; a full queue drops it.
                                let _ = shell.input.try_send(ShellInput::Resize { cols, rows });
                            }
                        }
                    }
                    Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break "client-closed",
                    Some(Ok(_)) => {}
                }
            },
        }
    };

    // Dropping the session hangs the process up and closes both channels to Incus; nothing waits
    // on a peer that may have stopped reading.
    drop(shell);
    send_close(&mut socket, reason).await;
    audit_failed(
        "session.close",
        audit_alone(
            pool,
            &ticket.principal,
            "session.close",
            &target,
            "success",
            Some(&ticket.resource),
            &json!({
                "session": ticket.id, "kind": ticket.kind.as_str(), "reason": reason,
                "seconds": started.elapsed().as_secs(), "bytesIn": bytes_in, "bytesOut": bytes_out,
            }),
        )
        .await,
    );
}

#[cfg(test)]
#[allow(clippy::unwrap_used)] // test fixtures: a failed unwrap is the failure
mod tests {
    use super::*;

    #[test]
    fn origins_must_match_the_host_or_the_allow_list() {
        let allowed = vec!["https://studio.example.test".to_owned()];
        assert!(origin_allowed(None, Some("api.example.test"), &allowed));
        assert!(origin_allowed(
            Some("https://api.example.test"),
            Some("api.example.test"),
            &allowed
        ));
        assert!(origin_allowed(
            Some("https://studio.example.test"),
            Some("api.example.test"),
            &allowed
        ));
        assert!(!origin_allowed(
            Some("https://evil.example.test"),
            Some("api.example.test"),
            &allowed
        ));
        assert!(!origin_allowed(
            Some("null"),
            Some("api.example.test"),
            &allowed
        ));
        assert!(!origin_allowed(
            Some("https://api.example.test.evil.test"),
            Some("api.example.test"),
            &[]
        ));
    }

    /// The Studio and the Fabric Console are two doors into the same sessions. When they reach
    /// the API on a host other than their own, each is listed by name; nothing else gets in.
    #[test]
    fn the_studio_and_the_console_are_listed_explicitly_and_a_third_origin_is_refused() {
        let s = ConsoleSettings::from_env(|k| {
            (k == "APELORA_ALLOWED_ORIGINS")
                .then(|| "http://127.0.0.1:5173, http://127.0.0.1:5174".to_owned())
        })
        .unwrap();
        let api = Some("127.0.0.1:8080");
        let ok = |o: &str| origin_allowed(Some(o), api, &s.allowed_origins);
        assert!(ok("http://127.0.0.1:5173"), "Studio");
        assert!(ok("http://127.0.0.1:5174"), "Fabric Console");
        assert!(ok("http://127.0.0.1:8080"), "the API's own host");
        for third in [
            "http://127.0.0.1:5175",
            "http://localhost:5174",
            "https://127.0.0.1:5174",
            "http://127.0.0.1:51740",
            "http://127.0.0.1",
        ] {
            assert!(!ok(third), "{third} is not configured");
        }
        // No wildcard: a `*` entry is refused as configuration.
        assert!(
            ConsoleSettings::from_env(|k| (k == "APELORA_ALLOWED_ORIGINS").then(|| "*".to_owned()))
                .is_err()
        );
    }

    #[test]
    fn the_ticket_is_read_only_from_the_protocol_header() {
        let mut h = HeaderMap::new();
        h.append(
            SEC_WEBSOCKET_PROTOCOL,
            format!("apelora.session.v1, ticket.{}", "a1".repeat(32))
                .parse()
                .unwrap(),
        );
        assert_eq!(ticket_from(&h), Some("a1".repeat(32)));
        for not_one in ["abc123".to_owned(), "g".repeat(64), "a".repeat(65)] {
            let value = format!("apelora.session.v1, ticket.{not_one}");
            h.insert(SEC_WEBSOCKET_PROTOCOL, value.parse().unwrap());
            assert_eq!(ticket_from(&h), None, "{not_one}");
        }
        assert_eq!(ticket_from(&HeaderMap::new()), None);
    }

    #[test]
    fn settings_are_validated() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            ConsoleSettings::from_env(move |k| {
                pairs
                    .iter()
                    .find(|(n, _)| *n == k)
                    .map(|(_, v)| (*v).to_owned())
            })
        };
        let d = env(&[]).unwrap();
        assert!(
            d.enabled && d.uid == 1000 && d.max_per_user == 3,
            "not root by default"
        );
        assert!(
            !env(&[("APELORA_CONSOLE_ACCESS", "disabled")])
                .unwrap()
                .enabled
        );
        assert!(env(&[("APELORA_CONSOLE_ACCESS", "maybe")]).is_err());
        assert!(env(&[("APELORA_CONSOLE_IDLE_SECS", "5")]).is_err());
        assert!(env(&[("APELORA_CONSOLE_MAX_SECS", "999999")]).is_err());
        assert!(env(&[("APELORA_ALLOWED_ORIGINS", "studio.example.test")]).is_err());
        assert!(env(&[("APELORA_ALLOWED_ORIGINS", "https://a.test/path")]).is_err());
        assert_eq!(
            env(&[(
                "APELORA_ALLOWED_ORIGINS",
                "https://a.test/, http://b.test:5173"
            )])
            .unwrap()
            .allowed_origins,
            vec!["https://a.test".to_owned(), "http://b.test:5173".to_owned()]
        );
    }

    #[test]
    fn tickets_are_long_random_and_never_repeat() {
        let Ok(a) = random_ticket() else {
            panic!("randomness")
        };
        let Ok(b) = random_ticket() else {
            panic!("randomness")
        };
        assert_ne!(a, b);
        for t in [&a, &b] {
            assert_eq!(t.len(), 64, "256 bits as hex");
            assert!(t.bytes().all(|c| c.is_ascii_hexdigit()));
        }
        assert_ne!(digest(&a), digest(&b));
        assert_eq!(digest("x"), digest("x"));
    }

    #[test]
    fn the_limits_are_what_the_documentation_says() {
        assert_eq!(MAX_INBOUND, 16 * 1024);
        assert_eq!(MAX_INBOUND_BYTES_PER_SEC, 256 * 1024);
        assert_eq!(TICKETS_PER_MINUTE, 10);
        let d = ConsoleSettings::default();
        assert_eq!(d.idle, Duration::from_secs(15 * 60));
        assert_eq!(d.max, Duration::from_secs(60 * 60));
        assert_eq!(d.ticket_ttl, Duration::from_secs(60));
        assert_eq!(d.recheck, Duration::from_secs(30));
    }

    #[test]
    fn a_linux_session_reads_no_start_up_file_and_keeps_no_history_in_its_shared_home() {
        let env = linux_env("/tmp");
        assert_eq!(env.get("HOME").map(String::as_str), Some("/tmp"));
        for name in [
            "INPUTRC",
            "EDITRC",
            "HISTFILE",
            "PSQL_HISTORY",
            "MYSQL_HISTFILE",
            "VALKEYCLI_HISTFILE",
        ] {
            assert_eq!(
                env.get(name).map(String::as_str),
                Some("/dev/null"),
                "{name}"
            );
        }
        // bash is the one shell that would run a file from the home directory by itself.
        assert_eq!(
            session_command(&["/bin/sh"], Some("/bin/bash")),
            ["/bin/bash", "--norc", "--noprofile"]
        );
        assert_eq!(
            session_command(&["/bin/sh"], Some("/usr/bin/sh")),
            ["/usr/bin/sh"]
        );
        assert_eq!(
            session_command(&["/usr/bin/psql", "-X", "-W"], Some("/usr/local/bin/psql")),
            ["/usr/local/bin/psql", "-X", "-W"]
        );
        assert_eq!(
            session_command(&["powershell.exe", "-NoLogo"], None),
            ["powershell.exe", "-NoLogo"]
        );
    }
}
