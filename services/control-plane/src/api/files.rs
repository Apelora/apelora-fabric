// SPDX-License-Identifier: AGPL-3.0-only
//! Copying one file into or out of a running module (ADR 0039).
//!
//! A copy is a terminal session in another form, so it has the session's rules
//! (`sessions`, the `secure-remote-access` skill): `instance.console` on the exact instance's
//! application, for a signed-in person, never for a personal token or a service identity; another
//! person's approval in production; the person's limit on requests; off where sessions are off.
//! It runs as the session's user, so it reaches the files a terminal reaches and no others.
//!
//! The bytes pass through in small pieces and are never stored. The audit trail has who, which
//! instance, the path, the direction, the number of bytes and their SHA-256, never the content.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use apelora_auth::Resource;
use apelora_domain::access::{GuestOs, SessionKind, availability};
use apelora_domain::is_valid_name;
use apelora_incus_adapter::{
    AdapterError, FileRefusal, GuestDownload, GuestFile, GuestUpload, valid_path,
};
use apelora_persistence::remote_sessions as records;
use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use futures_util::{StreamExt, stream};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use tokio::sync::{mpsc, oneshot};
use utoipa::{IntoParams, ToSchema};
use uuid::Uuid;

use super::authz::{audit_alone, audit_failed, audit_scoped, begin, commit, guard_on};
use super::deploy::{bad_request, store};
use super::extract::{Path, Query};
use super::manage::load;
use super::sessions::{
    RECHECK_FAILURES_TOLERATED, TICKETS_PER_MINUTE, approval_target, conflict, enabled, facts_of,
    instances_of, linux_program, not_found, permission_problem, refused, still_allowed,
};
use super::{ApiError, AppState, ErrorBody, Principal};

type Res<T> = Result<T, ApiError>;

/// How long the person's side may stand still before the copy is given up.
const STALL: Duration = Duration::from_secs(30);

/// How long the rest of a refused file is still read, so that a browser gets to see why.
const DRAIN: Duration = Duration::from_secs(60);

/// Copies that run now, by person, in this process.
static RUNNING: Mutex<Option<HashMap<Uuid, usize>>> = Mutex::new(None);

/// One running copy of a person; counts until it is dropped.
struct Running(Uuid);

impl Running {
    /// `None` when the person has `most` copies running already.
    fn start(person: Uuid, most: usize) -> Option<Self> {
        let mut all = RUNNING.lock().unwrap_or_else(PoisonError::into_inner);
        let n = all.get_or_insert_default().entry(person).or_default();
        if *n >= most {
            return None;
        }
        *n += 1;
        Some(Self(person))
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let mut all = RUNNING.lock().unwrap_or_else(PoisonError::into_inner);
        let all = all.get_or_insert_default();
        if let Some(n) = all.get_mut(&self.0) {
            *n -= 1;
            if *n == 0 {
                all.remove(&self.0);
            }
        }
    }
}

/// Which file of the instance.
#[derive(Deserialize, IntoParams)]
#[serde(rename_all = "camelCase")]
pub struct FileQuery {
    /// Absolute path of the file inside the instance.
    pub path: String,
    /// Read it as the module's root user, which needs `instance.root`.
    #[serde(default)]
    pub as_root: bool,
}

/// The session a copy has the rights of.
fn kind_of(as_root: bool) -> SessionKind {
    if as_root {
        SessionKind::RootTerminal
    } else {
        SessionKind::Terminal
    }
}

/// Where the file goes in the instance.
#[derive(Deserialize, IntoParams)]
#[serde(rename_all = "camelCase")]
pub struct FileTarget {
    /// Absolute path the file gets inside the instance. Its folder must exist.
    pub path: String,
    /// Replace a file that is there already; without it such a copy is refused.
    #[serde(default)]
    pub replace: bool,
    /// Write it as the module's root user, which needs `instance.root`. A new file belongs to
    /// root; a replaced one keeps its owner.
    #[serde(default)]
    pub as_root: bool,
}

/// A file that was copied into an instance.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CopiedFile {
    /// The instance's name in Incus.
    pub instance: String,
    /// The file's path in it.
    pub path: String,
    /// How many bytes were copied.
    pub bytes: u64,
    /// The SHA-256 of the bytes, in hexadecimal.
    pub sha256: String,
}

/// A copy that may begin: everything has been checked, the approval spent and the request recorded.
struct Copy {
    state: AppState,
    person: Principal,
    resource: Resource,
    /// `instance:<application>/<instance>`.
    target: String,
    id: Uuid,
    /// `in` or `out`, seen from the instance.
    direction: &'static str,
    kind: SessionKind,
    file: GuestFile,
    /// The approval this copy spent.
    approval: Option<Uuid>,
    _running: Running,
}

impl Copy {
    async fn begin(
        state: AppState,
        p: Principal,
        headers: &HeaderMap,
        (name, instance): (String, String),
        path: String,
        direction: &'static str,
        kind: SessionKind,
    ) -> Res<Self> {
        enabled(&state)?;
        if state.console.file_max == 0 {
            return Err(ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "file_copy_disabled",
                "copying files is turned off on this control plane",
            ));
        }
        if !is_valid_name(&instance) {
            return Err(bad_request("invalid instance name"));
        }
        if !valid_path(&path) {
            return Err(bad_request(
                "path must be the absolute path of a file, such as /tmp/report.txt, without control characters and at most 1024 bytes long",
            ));
        }
        let (row, resource) = load(&state, &p, &name).await?;
        let pool = store(&state)?;
        let target = approval_target(&name, &instance);
        let deny = async |reason: &str| {
            audit_failed(
                "file.denied",
                audit_alone(
                    pool,
                    &p,
                    "file.denied",
                    &target,
                    "denied",
                    Some(&resource),
                    &json!({ "reason": reason, "direction": direction, "path": path, "kind": kind.as_str() }),
                )
                .await,
            );
        };
        // The same questions in the same order as for a terminal (`sessions::open`).
        let Some(found) = instances_of(&state, &row).await? else {
            deny("incus unreadable").await;
            return Err(conflict(
                "instance_state_unknown",
                "the control plane cannot read Incus, so it does not know whether the instance is running; nothing was copied",
            ));
        };
        let Some((inst, os)) = found.into_iter().find(|(i, _)| i.name == instance) else {
            return Err(not_found(&format!(
                "instance {instance} of application {name}"
            )));
        };
        if os != GuestOs::Linux {
            return Err(bad_request(
                "files are copied into and out of Linux modules only",
            ));
        }
        if let Some(problem) = permission_problem(&p, kind, &resource) {
            deny(&problem).await;
            return Err(ApiError::new(StatusCode::FORBIDDEN, "forbidden", problem));
        }
        if let Err(reason) = availability(kind, &facts_of(&inst, &state)) {
            deny(&reason).await;
            return Err(conflict("session_unavailable", reason));
        }
        // `permission_problem` above let only people through.
        let Some(caller) = p.caller.as_deref() else {
            return Err(not_found("person"));
        };
        // Counted before the guest is asked anything, together with the requests for sessions.
        if let Err(why) = records::admit_request(pool, caller.id, TICKETS_PER_MINUTE).await? {
            let (reason, error) = refused(why);
            deny(reason).await;
            return Err(error);
        }
        // As many at once as sessions: each holds connections to Incus and a program in the guest.
        let Some(running) = Running::start(caller.id, state.console.max_per_user) else {
            deny("cap").await;
            return Err(conflict(
                "too_many_sessions",
                "you already copy the most files allowed at once; wait until one is done",
            ));
        };
        let soon = tokio::time::Instant::now() + Duration::from_secs(3);
        let shell = match linux_program(&state, &inst, kind, soon).await {
            Ok(shell) => shell,
            Err(reason) => {
                deny(reason).await;
                return Err(conflict("session_unavailable", reason));
            }
        };
        // Before anything is said about the instance's files, so that it cannot be learned
        // without the approval.
        let approval =
            match guard_on(&state, &p, headers, kind.permission(), &target, &resource).await {
                Ok(a) => a,
                Err(e) => {
                    deny("approval").await;
                    return Err(e);
                }
            };
        let user = state.console.user_for(kind);
        // A copy that cannot be recorded does not begin.
        let id = Uuid::new_v4();
        let mut tx = begin(pool).await?;
        audit_scoped(
            &mut tx,
            &p,
            "file.request",
            &target,
            "success",
            Some(&resource),
            &json!({
                "copy": id, "direction": direction, "path": path, "approval": approval,
                "runsAs": user.uid, "provider": state.provider.mode(),
            }),
        )
        .await?;
        commit(tx).await?;
        let file = GuestFile {
            project: inst.project,
            name: instance,
            shell: shell.to_owned(),
            uid: user.uid,
            gid: user.gid,
            path,
        };
        Ok(Self {
            state,
            person: p,
            resource,
            target,
            id,
            direction,
            kind,
            file,
            approval,
            _running: running,
        })
    }

    /// Records how the copy ended. `reason`: why it did not finish.
    async fn ended(&self, bytes: u64, hash: Sha256, reason: Option<&str>) -> String {
        let sha256: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
        if let Ok(pool) = store(&self.state) {
            let mut detail = json!({
                "copy": self.id, "direction": self.direction, "path": self.file.path,
                "bytes": bytes, "sha256": sha256, "runsAs": self.file.uid,
            });
            if let Some(reason) = reason {
                detail["reason"] = json!(reason);
            }
            audit_failed(
                "file.copy",
                audit_alone(
                    pool,
                    &self.person,
                    "file.copy",
                    &self.target,
                    if reason.is_none() {
                        "success"
                    } else {
                        "failed"
                    },
                    Some(&self.resource),
                    &detail,
                )
                .await,
            );
        }
        sha256
    }

    /// Resolves, with the reason, once the copy must stop: it has taken as long as a session may
    /// last, or the person may no longer do it (looked at as often as for a session).
    async fn limit(&self) -> &'static str {
        let ends = tokio::time::Instant::now() + self.state.console.max;
        let mut failures = 0;
        loop {
            let look = tokio::time::Instant::now() + self.state.console.recheck;
            if look >= ends {
                tokio::time::sleep_until(ends).await;
                return "max-duration";
            }
            tokio::time::sleep_until(look).await;
            let permission = self.kind.permission();
            match still_allowed(
                &self.state,
                self.id,
                &self.person,
                permission,
                &self.resource,
            )
            .await
            {
                Some(true) => failures = 0,
                Some(false) => return "access-revoked",
                None => {
                    failures += 1;
                    if failures >= RECHECK_FAILURES_TOLERATED {
                        return "access-unverifiable";
                    }
                }
            }
        }
    }

    /// Records that the guest did not do it, and what the caller is told. When it said no before
    /// anything was copied, for example because the folder does not exist, the approval is good
    /// for another try until it ends.
    async fn refused(&self, bytes: u64, hash: Sha256, why: &FileRefusal) -> ApiError {
        let reason = match why {
            FileRefusal::Incomplete => "incomplete",
            _ => "refused",
        };
        // The log gets the copy's id, by which the audit trail has the path.
        let mut error = self
            .explain(why)
            .with_detail(format!("copy {} was refused", self.id));
        let clean = !matches!(why, FileRefusal::Incomplete | FileRefusal::Failed(_));
        match self.approval.filter(|_| clean) {
            Some(approval) if self.give_back(approval).await => {
                error.message.push_str("; the approval is still good");
            }
            _ => {
                self.ended(bytes, hash, Some(reason)).await;
            }
        }
        error
    }

    /// Gives the approval back and records the refused copy, both or neither.
    async fn give_back(&self, approval: Uuid) -> bool {
        let given: Res<bool> = async {
            let mut tx = begin(store(&self.state)?).await?;
            let who = self.person.actor_ref();
            if let Err(why) =
                apelora_persistence::identity::give_back_approval_in(&mut tx, approval, &who)
                    .await?
            {
                tracing::warn!(copy = %self.id, %approval, %why, "files: the approval stays spent");
                return Ok(false);
            }
            audit_scoped(
                &mut tx,
                &self.person,
                "file.copy",
                &self.target,
                "failed",
                Some(&self.resource),
                &json!({
                    "copy": self.id, "direction": self.direction, "path": self.file.path,
                    "bytes": 0, "reason": "refused", "approvalGivenBack": approval,
                    "runsAs": self.file.uid,
                }),
            )
            .await?;
            commit(tx).await?;
            Ok(true)
        }
        .await;
        given.unwrap_or_else(|e| {
            tracing::warn!(copy = %self.id, %approval, error = %e.message, "files: the approval stays spent");
            false
        })
    }

    fn explain(&self, why: &FileRefusal) -> ApiError {
        let path = &self.file.path;
        let uid = self.file.uid;
        match why {
            FileRefusal::NotFound => ApiError::new(
                StatusCode::NOT_FOUND,
                "file_not_found",
                format!(
                    "there is no file {path}, or the session's user ({uid}) cannot look into its folder"
                ),
            ),
            FileRefusal::NotAFile => conflict(
                "file_unavailable",
                format!("{path} is not a file; only single files are copied"),
            ),
            FileRefusal::NoFolder => conflict(
                "file_unavailable",
                format!("the folder of {path} does not exist"),
            ),
            FileRefusal::Denied => conflict(
                "file_unavailable",
                if self.direction == "in" {
                    format!(
                        "the session's user ({uid}) may not write {path}; /tmp takes files from everyone"
                    )
                } else {
                    format!("the session's user ({uid}) may not read {path}")
                },
            ),
            FileRefusal::Exists => conflict(
                "file_exists",
                format!("{path} exists already; nothing was copied"),
            ),
            FileRefusal::TooLarge(size) => ApiError::new(
                StatusCode::PAYLOAD_TOO_LARGE,
                "file_too_large",
                format!(
                    "{path} has {size} bytes; at most {} may be copied",
                    self.state.console.file_max
                ),
            ),
            FileRefusal::Incomplete => ApiError::new(
                StatusCode::BAD_GATEWAY,
                "file_copy_failed",
                "the copy broke off before every byte had arrived; nothing was changed",
            ),
            FileRefusal::Failed(said) => ApiError::new(
                StatusCode::BAD_GATEWAY,
                "file_copy_failed",
                format!("the file could not be copied: {said}"),
            ),
        }
    }

    /// The instance could not be asked.
    async fn unreachable(&self, e: AdapterError) -> ApiError {
        tracing::warn!(copy = %self.id, error = %e, "files: a copy could not be started");
        self.ended(0, Sha256::new(), Some("not-started")).await;
        match e {
            AdapterError::NotFound(_) => not_found("instance"),
            AdapterError::Api { status: 409, .. } => {
                conflict("session_unavailable", "the instance is not running")
            }
            e => e.into(),
        }
    }
}

// ---- out --------------------------------------------------------------------------------------

/// Copies a file out of a running Linux module, read as the user a terminal session runs as. Needs
/// `instance.console` on the application; in production also an approval (`Apelora-Approval:
/// <id>`) of `instance.console` on `instance:<application>/<instance>`; with `asRoot`, both are
/// for `instance.root`. Not for personal tokens.
/// An answer that ends before `Content-Length` bytes is incomplete.
#[utoipa::path(get, path = "/api/v1/applications/{name}/instances/{instance}/file", tag = "sessions", operation_id = "copy_file_out",
    params(("name" = String, Path, description = "Application name"), ("instance" = String, Path, description = "Instance name"), FileQuery),
    responses((status = 200, description = "The file's content", content_type = "application/octet-stream", body = String),
        (status = 400, body = ErrorBody), (status = 403, body = ErrorBody), (status = 404, body = ErrorBody),
        (status = 409, body = ErrorBody), (status = 413, body = ErrorBody), (status = 429, body = ErrorBody)))]
pub(super) async fn copy_out(
    State(state): State<AppState>,
    Extension(p): Extension<Principal>,
    Path(at): Path<(String, String)>,
    Query(q): Query<FileQuery>,
    headers: HeaderMap,
) -> Res<Response> {
    let max = state.console.file_max;
    let copy = Copy::begin(state, p, &headers, at, q.path, "out", kind_of(q.as_root)).await?;
    let down = match copy.state.provider.read_guest_file(&copy.file, max).await {
        Ok(Ok(down)) => down,
        Ok(Err(why)) => {
            return Err(copy.refused(0, Sha256::new(), &why).await);
        }
        Err(e) => return Err(copy.unreachable(e).await),
    };
    let size = down.size;
    let (tx, rx) = mpsc::channel(4);
    // Its own task: how the copy ended is recorded also when the person goes away.
    tokio::spawn(send_out(copy, down, tx));
    let body = Body::from_stream(stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|piece| (piece, rx))
    }));
    let mut res = body.into_response();
    let h = res.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/octet-stream"),
    );
    // The name is the person's own path: the page that asked names the file.
    h.insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_static("attachment"),
    );
    h.insert(header::CONTENT_LENGTH, HeaderValue::from(size));
    Ok(res)
}

async fn send_out(
    copy: Copy,
    mut down: GuestDownload,
    to: mpsc::Sender<Result<Bytes, std::io::Error>>,
) {
    let size = down.size;
    let mut sent = 0u64;
    let mut hash = Sha256::new();
    let moving = async {
        while sent < size {
            let next = tokio::select! {
                next = tokio::time::timeout(STALL, down.chunk()) => next,
                () = to.closed() => return Some("client-closed"),
            };
            let mut piece = match next {
                Ok(Some(piece)) => piece,
                Ok(None) => return Some("incomplete"),
                Err(_) => return Some("stalled"),
            };
            // A file that grows meanwhile is copied as long as it was.
            piece.truncate(usize::try_from(size - sent).unwrap_or(usize::MAX));
            let (n, bytes) = (piece.len() as u64, Bytes::from(piece));
            hash.update(&bytes);
            match tokio::time::timeout(STALL, to.send(Ok(bytes))).await {
                Ok(Ok(())) => sent += n,
                Ok(Err(_)) => return Some("client-closed"),
                Err(_) => return Some("stalled"),
            }
        }
        None
    };
    let reason = tokio::select! {
        reason = moving => reason,
        reason = copy.limit() => Some(reason),
    };
    copy.ended(sent, hash, reason).await;
    if reason.is_some() {
        // Breaks the connection off, so that nobody takes the part for the whole.
        let cut = std::io::Error::other("the copy broke off");
        let _ = tokio::time::timeout(STALL, to.send(Err(cut))).await;
    }
}

// ---- in ---------------------------------------------------------------------------------------

/// Copies a file into a running Linux module, written as the user a terminal session runs as. The
/// body is the file; `Content-Length` is needed. The file appears, or changes, only once all of
/// it has arrived. Needs `instance.console` on the application; in production also an approval
/// (`Apelora-Approval: <id>`) of `instance.console` on `instance:<application>/<instance>`; with
/// `asRoot`, both are for `instance.root`. Not for personal tokens.
#[utoipa::path(put, path = "/api/v1/applications/{name}/instances/{instance}/file", tag = "sessions", operation_id = "copy_file_in",
    params(("name" = String, Path, description = "Application name"), ("instance" = String, Path, description = "Instance name"), FileTarget),
    request_body(content = String, content_type = "application/octet-stream", description = "The file's content"),
    responses((status = 200, body = CopiedFile), (status = 400, body = ErrorBody), (status = 403, body = ErrorBody),
        (status = 404, body = ErrorBody), (status = 409, body = ErrorBody), (status = 413, body = ErrorBody), (status = 429, body = ErrorBody)))]
pub(super) async fn copy_in(
    State(state): State<AppState>,
    Extension(p): Extension<Principal>,
    Path(at): Path<(String, String)>,
    Query(q): Query<FileTarget>,
    headers: HeaderMap,
    body: Body,
) -> Res<Json<CopiedFile>> {
    let max = state.console.file_max;
    let size = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok())
        .ok_or_else(|| bad_request("the size of the file (Content-Length) is needed"))?;
    if max != 0 && size > max {
        return Err(ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "file_too_large",
            format!("the file has {size} bytes; at most {max} may be copied"),
        ));
    }
    let copy = Copy::begin(state, p, &headers, at, q.path, "in", kind_of(q.as_root)).await?;
    let suffix = Uuid::new_v4().simple().to_string();
    let up = match copy
        .state
        .provider
        .write_guest_file(&copy.file, size, q.replace, &suffix)
        .await
    {
        Ok(up) => up,
        Err(e) => return Err(copy.unreachable(e).await),
    };
    let (to, rx) = mpsc::channel(4);
    let (done, result) = oneshot::channel();
    // Its own task: should the person go away, the bytes end early, the instance drops what it
    // has, and that is recorded.
    tokio::spawn(async move {
        let _ = done.send(take_in(copy, up, rx).await);
    });
    let mut body = body.into_data_stream();
    let mut to = Some(to);
    // Read to its end even when the instance has refused the file already: a browser shows the
    // answer only once it has sent everything. The size is bounded above, and so is the time.
    let mut refused = None;
    loop {
        let patience = tokio::time::Instant::now() + STALL;
        let until = refused.map_or(patience, |end: tokio::time::Instant| end.min(patience));
        let Ok(Some(Ok(piece))) = tokio::time::timeout_at(until, body.next()).await else {
            break;
        };
        if let Some(open) = &to
            && open.send(piece).await.is_err()
        {
            to = None;
            refused = Some(tokio::time::Instant::now() + DRAIN);
        }
    }
    drop(to);
    let copied = result.await.map_err(|_| {
        ApiError::new(
            StatusCode::BAD_GATEWAY,
            "file_copy_failed",
            "the copy's result was lost; look whether the file is there",
        )
    })?;
    copied.map(Json)
}

async fn take_in(
    copy: Copy,
    mut up: GuestUpload,
    mut from: mpsc::Receiver<Bytes>,
) -> Res<CopiedFile> {
    let mut bytes = 0u64;
    let mut hash = Sha256::new();
    let moving = async {
        while let Some(piece) = from.recv().await {
            hash.update(&piece);
            bytes += piece.len() as u64;
            if !up.send(piece.to_vec()).await {
                break;
            }
        }
        up.finish().await
    };
    let ended = tokio::select! {
        ended = moving => Ok(ended),
        reason = copy.limit() => Err(reason),
    };
    let (reason, error) = match ended {
        Ok(Ok(())) => {
            let sha256 = copy.ended(bytes, hash, None).await;
            return Ok(CopiedFile {
                instance: copy.file.name.clone(),
                path: copy.file.path.clone(),
                bytes,
                sha256,
            });
        }
        Ok(Err(why)) => return Err(copy.refused(bytes, hash, &why).await),
        Err(reason) => (
            reason,
            ApiError::new(
                StatusCode::BAD_GATEWAY,
                "file_copy_failed",
                if reason == "max-duration" {
                    "the copy took longer than a session may last; nothing was changed"
                } else {
                    "you may no longer copy files into this instance; nothing was changed"
                },
            ),
        ),
    };
    copy.ended(bytes, hash, Some(reason)).await;
    Err(error)
}
