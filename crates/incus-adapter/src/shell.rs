// SPDX-License-Identifier: AGPL-3.0-only
//! Sessions inside an instance through Incus exec: with a terminal (a shell, PowerShell), or
//! without one for a byte stream that must pass unchanged (the remote desktop relay). The adapter
//! hands the control plane two bounded channels; the browser never sees an Incus address,
//! certificate or secret. The mock provider answers with a labelled fake shell (or, without a
//! terminal, echoes the bytes back) and touches nothing.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use reqwest::Method;
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;

use crate::client::IncusClient;
use crate::{AdapterError, MockIncus};

/// Largest chunk of output or input handed over at once.
pub const MAX_CHUNK: usize = 16 * 1024;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// A send that takes longer than this means the other side has stopped reading: end the session
/// rather than wait, so timers and limits keep working.
const SEND_TIMEOUT: Duration = Duration::from_secs(5);

/// What to start in which instance, and as whom.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellRequest {
    pub project: String,
    pub name: String,
    /// The program and its arguments (e.g. `["/bin/sh"]`).
    pub command: Vec<String>,
    /// Numeric user and group inside the instance (Linux guests). Not root unless the operator
    /// chose so. `None` sends no user, for guests where numeric ids mean nothing.
    pub uid: Option<u32>,
    pub gid: Option<u32>,
    pub cwd: Option<String>,
    pub env: BTreeMap<String, String>,
    pub cols: u16,
    pub rows: u16,
    /// With a terminal. Without one, standard input and output are separate channels that carry
    /// bytes unchanged, and the size is ignored.
    pub interactive: bool,
}

/// What the person typed or did to the terminal window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShellInput {
    Data(Vec<u8>),
    Resize {
        cols: u16,
        rows: u16,
    },
    /// End the session: the process gets a hang-up.
    Hangup,
}

/// An open session. `output` ends (returns `None`) when the process exits or the channel breaks.
#[derive(Debug)]
pub struct ShellSession {
    pub input: mpsc::Sender<ShellInput>,
    pub output: mpsc::Receiver<Vec<u8>>,
}

impl ShellRequest {
    fn check(&self) -> Result<(), AdapterError> {
        let bad = |m: &str| Err(AdapterError::InvalidConfig(m.to_owned()));
        if !apelora_domain::is_valid_name(&self.project)
            || !apelora_domain::is_valid_name(&self.name)
        {
            return bad("invalid project or instance name");
        }
        // 4096: the scripts for a file copy are one argument each.
        if self.command.is_empty() || self.command.iter().any(|c| c.is_empty() || c.len() > 4096) {
            return bad("a session needs a command");
        }
        if self.interactive
            && (self.cols == 0 || self.rows == 0 || self.cols > 1000 || self.rows > 1000)
        {
            return bad("the terminal size is out of range");
        }
        Ok(())
    }
}

// ---- mock -------------------------------------------------------------------------------------

/// The fake shell the mock provider runs: a few built-in commands, nothing executed anywhere.
#[derive(Debug)]
pub struct MockShell {
    instance: String,
    uid: u32,
    line: Vec<u8>,
}

impl MockShell {
    pub fn new(instance: &str, uid: u32) -> Self {
        Self {
            instance: instance.to_owned(),
            uid,
            line: Vec::new(),
        }
    }

    pub fn banner(&self) -> Vec<u8> {
        format!(
            "MOCK session for {}: no real instance is behind this terminal.\r\nTry: hostname, id, exit\r\n$ ",
            self.instance
        )
        .into_bytes()
    }

    /// Feeds typed bytes; returns what to show and whether the session ended.
    pub fn feed(&mut self, bytes: &[u8]) -> (Vec<u8>, bool) {
        let mut out = Vec::new();
        for &b in bytes {
            match b {
                b'\r' | b'\n' => {
                    out.extend_from_slice(b"\r\n");
                    let cmd = String::from_utf8_lossy(&self.line).trim().to_owned();
                    self.line.clear();
                    match cmd.as_str() {
                        "" => {}
                        "exit" | "logout" => {
                            out.extend_from_slice(b"logout\r\n");
                            return (out, true);
                        }
                        "hostname" => {
                            out.extend_from_slice(format!("{}\r\n", self.instance).as_bytes())
                        }
                        "id" => out.extend_from_slice(
                            format!("uid={0} gid={0} (mock)\r\n", self.uid).as_bytes(),
                        ),
                        other => out.extend_from_slice(
                            format!(
                                "{}: command not found (mock shell)\r\n",
                                other.split(' ').next().unwrap_or("")
                            )
                            .as_bytes(),
                        ),
                    }
                    out.extend_from_slice(b"$ ");
                }
                0x03 => {
                    self.line.clear();
                    out.extend_from_slice(b"^C\r\n$ ");
                }
                0x04 if self.line.is_empty() => {
                    out.extend_from_slice(b"logout\r\n");
                    return (out, true);
                }
                0x7f | 0x08 => {
                    if self.line.pop().is_some() {
                        out.extend_from_slice(b"\x08 \x08");
                    }
                }
                0x20..=0x7e => {
                    self.line.push(b);
                    out.push(b);
                }
                _ => {}
            }
        }
        (out, false)
    }
}

impl MockIncus {
    /// A labelled fake shell for a running, managed instance; refuses anything else the way
    /// the real adapter does.
    pub fn open_shell(&self, req: &ShellRequest) -> Result<ShellSession, AdapterError> {
        req.check()?;
        let found = self
            .instances
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .find(|i| i.instance.project == req.project && i.instance.name == req.name)
            .map(|i| (i.instance.managed, i.instance.status.clone()));
        match found {
            None => Err(AdapterError::NotFound(format!(
                "instance {}/{}",
                req.project, req.name
            ))),
            Some((false, _)) => Err(AdapterError::Api {
                status: 409,
                message: "the instance is not managed by Apelora".into(),
            }),
            Some((true, status)) if status != "Running" => Err(AdapterError::Api {
                status: 409,
                message: format!("the instance is {}", status.to_lowercase()),
            }),
            Some(_) => {
                let (in_tx, mut in_rx) = mpsc::channel::<ShellInput>(32);
                let (out_tx, out_rx) = mpsc::channel::<Vec<u8>>(64);
                if !req.interactive {
                    // No terminal: hand every byte back unchanged, so a relay can be tested
                    // end to end without a guest.
                    tokio::spawn(async move {
                        while let Some(ShellInput::Data(d)) = in_rx.recv().await {
                            if out_tx.send(d).await.is_err() {
                                return;
                            }
                        }
                    });
                    return Ok(ShellSession {
                        input: in_tx,
                        output: out_rx,
                    });
                }
                let mut shell = MockShell::new(&req.name, req.uid.unwrap_or(0));
                tokio::spawn(async move {
                    if out_tx.send(shell.banner()).await.is_err() {
                        return;
                    }
                    while let Some(input) = in_rx.recv().await {
                        match input {
                            ShellInput::Data(d) => {
                                let (out, done) = shell.feed(&d);
                                if !out.is_empty() && out_tx.send(out).await.is_err() {
                                    return;
                                }
                                if done {
                                    return;
                                }
                            }
                            ShellInput::Resize { .. } => {}
                            ShellInput::Hangup => return,
                        }
                    }
                });
                Ok(ShellSession {
                    input: in_tx,
                    output: out_rx,
                })
            }
        }
    }
}

// ---- Incus ------------------------------------------------------------------------------------

/// How to reach Incus's websocket endpoints with exactly the HTTP client's trust rules: the
/// pinned server certificate, our client certificate and the name the pinned certificate carries.
#[derive(Clone)]
pub(crate) struct WsTarget {
    pub connect_host: String,
    pub port: u16,
    /// Name the pinned certificate is verified against (and sent as SNI).
    pub server_name: String,
    pub tls: Arc<rustls::ClientConfig>,
}

impl std::fmt::Debug for WsTarget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WsTarget")
            .field("connect_host", &self.connect_host)
            .field("port", &self.port)
            .finish_non_exhaustive()
    }
}

impl WsTarget {
    pub(crate) fn build(
        client_cert_pem: &[u8],
        client_key_pem: &[u8],
        // The pinned server certificate, or in CA mode the trust bundle.
        roots: rustls::RootCertStore,
        connect_host: String,
        port: u16,
        server_name: String,
    ) -> Result<Self, AdapterError> {
        use rustls_pki_types::pem::PemObject;
        use rustls_pki_types::{CertificateDer, PrivateKeyDer};
        let invalid = |what: &str, e: &dyn std::fmt::Display| {
            AdapterError::InvalidConfig(format!("{what}: {e}"))
        };
        let chain: Vec<CertificateDer<'static>> = CertificateDer::pem_slice_iter(client_cert_pem)
            .collect::<Result<_, _>>()
            .map_err(|e| invalid("client certificate", &e))?;
        let key =
            PrivateKeyDer::from_pem_slice(client_key_pem).map_err(|e| invalid("client key", &e))?;
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let tls = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|e| invalid("TLS", &e))?
            .with_root_certificates(roots)
            .with_client_auth_cert(chain, key)
            .map_err(|e| invalid("client certificate/key", &e))?;
        Ok(Self {
            connect_host,
            port,
            server_name,
            tls: Arc::new(tls),
        })
    }
}

type Ws =
    tokio_tungstenite::WebSocketStream<tokio_rustls::client::TlsStream<tokio::net::TcpStream>>;

fn ws_config() -> WebSocketConfig {
    WebSocketConfig::default()
        .max_message_size(Some(4 * MAX_CHUNK))
        .max_frame_size(Some(2 * MAX_CHUNK))
}

impl WsTarget {
    /// Opens a websocket to an Incus path such as `/1.0/operations/<id>/websocket?secret=<s>`.
    /// Errors never include the path: it carries a one-time secret.
    async fn connect(&self, path_and_query: &str) -> Result<Ws, AdapterError> {
        let fail = |m: String| AdapterError::Connectivity(m);
        let tcp = tokio::net::TcpStream::connect((self.connect_host.as_str(), self.port))
            .await
            .map_err(|e| fail(format!("websocket: {e}")))?;
        let name = rustls_pki_types::ServerName::try_from(self.server_name.clone())
            .map_err(|e| fail(format!("websocket: TLS name: {e}")))?;
        let tls = tokio_rustls::TlsConnector::from(self.tls.clone())
            .connect(name, tcp)
            .await
            .map_err(|e| fail(format!("websocket: TLS: {e}")))?;
        let host = if self.server_name.contains(':') {
            format!("[{}]", self.server_name)
        } else {
            self.server_name.clone()
        };
        let request = format!("wss://{host}:{}{path_and_query}", self.port)
            .into_client_request()
            .map_err(|_| fail("websocket: invalid address".into()))?;
        let (ws, _) = tokio_tungstenite::client_async_with_config(request, tls, Some(ws_config()))
            .await
            .map_err(|e| fail(format!("websocket: {}", ws_error(&e))))?;
        Ok(ws)
    }
}

/// A short reason that cannot contain the request (and with it the secret).
fn ws_error(e: &tokio_tungstenite::tungstenite::Error) -> String {
    use tokio_tungstenite::tungstenite::Error as E;
    match e {
        E::Http(r) => format!("refused with HTTP {}", r.status()),
        E::Io(e) => e.to_string(),
        other => other.to_string(),
    }
}

impl IncusClient {
    /// Starts `req.command` in a running, Apelora-owned instance with a terminal and returns the
    /// channels of the session.
    pub async fn open_shell(&self, req: &ShellRequest) -> Result<ShellSession, AdapterError> {
        let (_, mut sockets) = self.attach(req).await?;
        let control = sockets
            .pop()
            .ok_or_else(|| AdapterError::Decode("no control".into()))?;
        if req.interactive {
            let data = sockets
                .pop()
                .ok_or_else(|| AdapterError::Decode("no data".into()))?;
            return Ok(pump(data, control));
        }
        let mut it = sockets.into_iter();
        match (it.next(), it.next(), it.next()) {
            (Some(stdin), Some(stdout), Some(stderr)) => {
                Ok(pump_streams(stdin, stdout, stderr, control))
            }
            _ => Err(AdapterError::Decode("missing exec channels".into())),
        }
    }

    /// Runs `req.command` without a terminal in a running, Apelora-owned instance, to its end:
    /// its input, its output and how it ended. `stall`: how long the program or the caller may
    /// leave the other waiting before the run is stopped.
    pub(crate) async fn run_program(
        &self,
        req: &ShellRequest,
        stall: Duration,
    ) -> Result<GuestRun, AdapterError> {
        if req.interactive {
            return Err(AdapterError::InvalidConfig(
                "a program with an exit status runs without a terminal".into(),
            ));
        }
        let (id, sockets) = self.attach(req).await?;
        let mut it = sockets.into_iter();
        match (it.next(), it.next(), it.next(), it.next()) {
            (Some(stdin), Some(stdout), Some(stderr), Some(control)) => {
                let client = self.clone();
                let ended = async move { client.wait_exit(&id).await };
                Ok(pump_run([stdin, stdout, stderr, control], ended, stall))
            }
            _ => Err(AdapterError::Decode("missing exec channels".into())),
        }
    }

    /// Waits for an exec operation to end and reads the program's exit status. Asked from the
    /// start: Incus forgets an operation a few seconds after it ends.
    async fn wait_exit(&self, id: &str) -> Result<i32, AdapterError> {
        let mut misses = 0;
        loop {
            let waited = self
                .get::<Value>(&format!("/1.0/operations/{id}/wait?timeout=15"))
                .await;
            let op = match waited {
                Ok(op) => op,
                Err(AdapterError::Connectivity(_)) if misses < 3 => {
                    misses += 1;
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    continue;
                }
                Err(e) => return Err(e),
            };
            misses = 0;
            let exit = op["metadata"]["return"]
                .as_i64()
                .and_then(|r| i32::try_from(r).ok());
            match (op["status"].as_str().unwrap_or_default(), exit) {
                ("Success", Some(exit)) => return Ok(exit),
                ("Success", None) => {
                    return Err(AdapterError::Decode(
                        "the exec operation has no exit status".into(),
                    ));
                }
                ("Failure" | "Cancelled", _) => {
                    return Err(AdapterError::Api {
                        status: 500,
                        message: op["err"]
                            .as_str()
                            .filter(|e| !e.is_empty())
                            .unwrap_or("Incus could not run the program")
                            .to_owned(),
                    });
                }
                _ => {}
            }
        }
    }

    /// Starts `req.command` and connects to its channels. Returns them in Incus's order: the
    /// terminal, or standard input, output and error; then the control channel. Also returns the
    /// operation.
    async fn attach(&self, req: &ShellRequest) -> Result<(String, Vec<Ws>), AdapterError> {
        req.check()?;
        self.ws_target()?;
        match self.instance(&req.project, &req.name).await? {
            None => {
                return Err(AdapterError::NotFound(format!(
                    "instance {}/{}",
                    req.project, req.name
                )));
            }
            Some(s) if !s.managed => {
                return Err(AdapterError::Api {
                    status: 409,
                    message: "the instance is not managed by Apelora".into(),
                });
            }
            Some(s) if s.status != "Running" => {
                return Err(AdapterError::Api {
                    status: 409,
                    message: format!("the instance is {}", s.status.to_lowercase()),
                });
            }
            Some(_) => {}
        }
        let mut body = json!({
            "command": req.command,
            "environment": req.env,
            "wait-for-websocket": true,
            "interactive": req.interactive,
            "record-output": false,
        });
        if req.interactive {
            body["width"] = json!(req.cols);
            body["height"] = json!(req.rows);
        }
        if let Some(uid) = req.uid {
            body["user"] = json!(uid);
        }
        if let Some(gid) = req.gid {
            body["group"] = json!(gid);
        }
        if let Some(cwd) = &req.cwd {
            body["cwd"] = json!(cwd);
        }
        let path = format!("/1.0/instances/{}/exec?project={}", req.name, req.project);
        let env = self.call::<Value>(Method::POST, &path, Some(&body)).await?;
        let op = env.metadata.unwrap_or(Value::Null);
        let id = op["id"].as_str().unwrap_or_default().to_owned();
        let fd = |k: &str| op["metadata"]["fds"][k].as_str().map(str::to_owned);
        // With a terminal one channel carries both directions; without one, Incus hands out
        // standard input, output and error separately.
        let names: &[&str] = if req.interactive {
            &["0", "control"]
        } else {
            &["0", "1", "2", "control"]
        };
        let Some(secrets) = names.iter().map(|k| fd(k)).collect::<Option<Vec<String>>>() else {
            return Err(AdapterError::Decode(
                "the exec response has no websocket channels".into(),
            ));
        };
        if !crate::client::is_operation_id(&id) {
            return Err(AdapterError::Decode("the exec operation has no id".into()));
        }
        // The secrets go into a URL; accept only what a secret looks like.
        let plain = |x: &str| {
            !x.is_empty()
                && x.len() <= 128
                && x.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
        };
        if !secrets.iter().all(|x| plain(x)) {
            self.cancel_operation(&id).await;
            return Err(AdapterError::Decode(
                "the exec channels have unexpected secrets".into(),
            ));
        }
        let ws = self.ws_target()?;
        let socket = |secret: &str| format!("/1.0/operations/{id}/websocket?secret={secret}");
        let connected = tokio::time::timeout(CONNECT_TIMEOUT, async {
            // The control channel first: Incus starts the program as soon as the others are there,
            // and one that ends at once takes the operation with it.
            let (last, others) = secrets
                .split_last()
                .ok_or_else(|| AdapterError::Decode("no exec channels".into()))?;
            let control = ws.connect(&socket(last)).await?;
            let mut sockets = Vec::with_capacity(secrets.len());
            for secret in others {
                sockets.push(ws.connect(&socket(secret)).await?);
            }
            sockets.push(control);
            Ok::<_, AdapterError>(sockets)
        })
        .await;
        match connected {
            Ok(Ok(sockets)) => Ok((id, sockets)),
            Ok(Err(e)) => {
                self.cancel_operation(&id).await;
                Err(e)
            }
            Err(_) => {
                self.cancel_operation(&id).await;
                Err(AdapterError::Connectivity(
                    "websocket: timed out connecting to the session".into(),
                ))
            }
        }
    }

    /// How to open websockets at the address in use: the exec call just answered there, and
    /// its operation's websockets are served (or forwarded) by that member.
    fn ws_target(&self) -> Result<WsTarget, AdapterError> {
        self.endpoints.in_use().ws.clone().ok_or_else(|| {
            AdapterError::UnsupportedCapability("interactive sessions need a TLS connection".into())
        })
    }

    /// Best effort: stop an exec operation nobody will ever attach to.
    async fn cancel_operation(&self, id: &str) {
        let _ = self
            .call::<Value>(Method::DELETE, &format!("/1.0/operations/{id}"), None)
            .await;
    }
}

/// Sends within [`SEND_TIMEOUT`]; false when the other side is gone or has stopped reading.
async fn send_within<S>(sink: &mut S, m: Message) -> bool
where
    S: futures_util::Sink<Message> + Unpin,
{
    matches!(
        tokio::time::timeout(SEND_TIMEOUT, sink.send(m)).await,
        Ok(Ok(()))
    )
}

/// Moves bytes between the channels and the two websockets until either side ends. Nothing here
/// waits forever on a peer that has stopped reading: a stalled side ends the session.
fn pump(data: Ws, control: Ws) -> ShellSession {
    let (in_tx, mut in_rx) = mpsc::channel::<ShellInput>(32);
    let (out_tx, out_rx) = mpsc::channel::<Vec<u8>>(64);
    tokio::spawn(async move {
        let (mut data_w, mut data_r) = data.split();
        let (mut ctl_w, mut ctl_r) = control.split();
        let mut control_open = true;
        'session: loop {
            tokio::select! {
                msg = data_r.next() => match msg {
                    Some(Ok(Message::Binary(b))) => {
                        if !matches!(tokio::time::timeout(SEND_TIMEOUT, out_tx.send(b.to_vec())).await, Ok(Ok(()))) { break 'session; }
                    }
                    Some(Ok(Message::Text(t))) => {
                        if !matches!(tokio::time::timeout(SEND_TIMEOUT, out_tx.send(t.as_bytes().to_vec())).await, Ok(Ok(()))) { break 'session; }
                    }
                    Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break 'session,
                    Some(Ok(_)) => {}
                },
                // The control channel only matters for what we send; drain whatever arrives, and
                // stop polling it once it has ended (it would otherwise be ready forever).
                c = ctl_r.next(), if control_open => {
                    if matches!(c, None | Some(Err(_))) { control_open = false; }
                }
                input = in_rx.recv() => match input {
                    Some(ShellInput::Data(d)) => {
                        for chunk in d.chunks(MAX_CHUNK) {
                            if !send_within(&mut data_w, Message::Binary(chunk.to_vec().into())).await { break 'session; }
                        }
                    }
                    Some(ShellInput::Resize { cols, rows }) => {
                        let m = json!({"command": "window-resize", "args": {"width": cols.to_string(), "height": rows.to_string()}});
                        if control_open { let _ = send_within(&mut ctl_w, Message::Text(m.to_string().into())).await; }
                    }
                    // Hung up on purpose, or the consumer went away: the process gets SIGHUP.
                    Some(ShellInput::Hangup) | None => {
                        let m = json!({"command": "signal", "signal": 1});
                        if control_open { let _ = send_within(&mut ctl_w, Message::Text(m.to_string().into())).await; }
                        break 'session;
                    }
                },
            }
        }
        let _ = tokio::time::timeout(SEND_TIMEOUT, data_w.close()).await;
        let _ = tokio::time::timeout(SEND_TIMEOUT, ctl_w.close()).await;
    });
    ShellSession {
        input: in_tx,
        output: out_rx,
    }
}

/// Like [`pump`], for a session without a terminal: input goes to standard input, standard
/// output comes back unchanged, standard error is read and dropped (it would otherwise stall the
/// process once its buffer filled). The session ends when standard output ends.
fn pump_streams(stdin: Ws, stdout: Ws, stderr: Ws, control: Ws) -> ShellSession {
    let (in_tx, mut in_rx) = mpsc::channel::<ShellInput>(32);
    let (out_tx, out_rx) = mpsc::channel::<Vec<u8>>(64);
    tokio::spawn(async move {
        let (mut in_w, mut in_r) = stdin.split();
        let (mut out_w, mut out_r) = stdout.split();
        let (mut err_w, mut err_r) = stderr.split();
        let (mut ctl_w, mut ctl_r) = control.split();
        let (mut err_open, mut ctl_open, mut in_open) = (true, true, true);
        'session: loop {
            tokio::select! {
                msg = out_r.next() => match msg {
                    Some(Ok(Message::Binary(b))) => {
                        if !matches!(tokio::time::timeout(SEND_TIMEOUT, out_tx.send(b.to_vec())).await, Ok(Ok(()))) { break 'session; }
                    }
                    Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break 'session,
                    Some(Ok(_)) => {}
                },
                e = err_r.next(), if err_open => {
                    if matches!(e, None | Some(Err(_)) | Some(Ok(Message::Close(_)))) { err_open = false; }
                }
                c = ctl_r.next(), if ctl_open => {
                    if matches!(c, None | Some(Err(_))) { ctl_open = false; }
                }
                // Incus never writes to the standard-input socket; drain its closing.
                i = in_r.next(), if in_open => {
                    if matches!(i, None | Some(Err(_)) | Some(Ok(Message::Close(_)))) { in_open = false; }
                }
                input = in_rx.recv() => match input {
                    Some(ShellInput::Data(d)) => {
                        for chunk in d.chunks(MAX_CHUNK) {
                            if !send_within(&mut in_w, Message::Binary(chunk.to_vec().into())).await { break 'session; }
                        }
                    }
                    Some(ShellInput::Resize { .. }) => {}
                    Some(ShellInput::Hangup) | None => {
                        let m = json!({"command": "signal", "signal": 15});
                        if ctl_open { let _ = send_within(&mut ctl_w, Message::Text(m.to_string().into())).await; }
                        break 'session;
                    }
                },
            }
        }
        for w in [&mut in_w, &mut out_w, &mut err_w, &mut ctl_w] {
            let _ = tokio::time::timeout(SEND_TIMEOUT, w.close()).await;
        }
    });
    ShellSession {
        input: in_tx,
        output: out_rx,
    }
}

/// A program running in a guest without a terminal.
#[derive(Debug)]
pub(crate) struct GuestRun {
    /// Its standard input. Dropping it is the end of the input.
    pub input: mpsc::Sender<Vec<u8>>,
    /// Its standard output, until it closes it. Dropping it stops the program.
    pub output: mpsc::Receiver<Vec<u8>>,
    /// How it ended, once it has.
    pub ended: oneshot::Receiver<RunEnded>,
}

/// How a program in a guest ended.
#[derive(Debug)]
pub(crate) struct RunEnded {
    /// Its exit status, or why there is none.
    pub exit: Result<i32, AdapterError>,
    /// The last of what it wrote to standard error.
    pub errors: Vec<u8>,
}

/// How much of a program's standard error is kept.
const ERRORS_KEPT: usize = 4 * 1024;
/// How long a program may take to end once it was told to, and output may follow its end.
const LAST_WORDS: Duration = Duration::from_secs(5);

/// Appends to `kept` and drops its beginning beyond `max` bytes.
pub(crate) fn keep_last(kept: &mut Vec<u8>, more: &[u8], max: usize) {
    kept.extend_from_slice(more);
    if kept.len() > max {
        kept.drain(..kept.len() - max);
    }
}

/// Moves a program's bytes and waits for its exit status (`ended`). In both directions Incus
/// marks the end of a stream with an empty text message, before it closes the websocket.
fn pump_run(
    [stdin, stdout, stderr, control]: [Ws; 4],
    ended: impl Future<Output = Result<i32, AdapterError>> + Send + 'static,
    stall: Duration,
) -> GuestRun {
    let (in_tx, mut in_rx) = mpsc::channel::<Vec<u8>>(8);
    let (out_tx, out_rx) = mpsc::channel::<Vec<u8>>(8);
    let (end_tx, end_rx) = oneshot::channel();
    tokio::spawn(async move {
        let (mut in_w, mut in_r) = stdin.split();
        let (mut out_w, mut out_r) = stdout.split();
        let (mut err_w, mut err_r) = stderr.split();
        let (mut ctl_w, mut ctl_r) = control.split();
        let (mut out_open, mut err_open, mut ctl_open, mut in_open) = (true, true, true, true);
        let mut feeding = true;
        let mut errors = Vec::new();
        let mut exit = None;
        let mut ended = std::pin::pin!(ended);
        while exit.is_none() || out_open || err_open {
            tokio::select! {
                msg = out_r.next(), if out_open => match msg {
                    Some(Ok(Message::Binary(b))) => {
                        if !matches!(tokio::time::timeout(stall, out_tx.send(b.to_vec())).await, Ok(Ok(()))) { break; }
                    }
                    Some(Ok(Message::Text(_) | Message::Close(_))) | None | Some(Err(_)) => out_open = false,
                    Some(Ok(_)) => {}
                },
                msg = err_r.next(), if err_open => match msg {
                    Some(Ok(Message::Binary(b))) => keep_last(&mut errors, &b, ERRORS_KEPT),
                    Some(Ok(Message::Text(_) | Message::Close(_))) | None | Some(Err(_)) => err_open = false,
                    Some(Ok(_)) => {}
                },
                c = ctl_r.next(), if ctl_open => {
                    if matches!(c, None | Some(Err(_))) { ctl_open = false; }
                }
                // Incus never writes to the standard-input socket; drain its closing.
                i = in_r.next(), if in_open => {
                    if matches!(i, None | Some(Err(_)) | Some(Ok(Message::Close(_)))) { in_open = false; }
                }
                input = in_rx.recv(), if feeding => {
                    let sent = tokio::time::timeout(stall, async {
                        match &input {
                            Some(d) => for chunk in d.chunks(MAX_CHUNK) {
                                in_w.send(Message::Binary(chunk.to_vec().into())).await?;
                            },
                            None => in_w.send(Message::Text(String::new().into())).await?,
                        }
                        Ok::<(), tokio_tungstenite::tungstenite::Error>(())
                    })
                    .await;
                    match sent {
                        Ok(Ok(())) => feeding = input.is_some(),
                        // The program ended, or closed its input: its exit status says why.
                        Ok(Err(_)) => {
                            feeding = false;
                            in_rx.close();
                        }
                        Err(_) => break,
                    }
                }
                () = out_tx.closed() => break,
                r = &mut ended, if exit.is_none() => {
                    exit = Some(r);
                    // Nothing reads the input any more: whoever feeds it hears so.
                    feeding = false;
                    in_rx.close();
                }
                // Something the program left behind may hold its output open.
                () = tokio::time::sleep(LAST_WORDS), if exit.is_some() => break,
            }
        }
        let exit = match exit {
            Some(exit) => exit,
            None => {
                // Stopped: asked to end first, so that it can clean up. Closing the control
                // channel kills what is left of it.
                let m = json!({"command": "signal", "signal": 15});
                if ctl_open {
                    let _ = send_within(&mut ctl_w, Message::Text(m.to_string().into())).await;
                }
                // A shell acts on the signal once what it runs has read its input to the end.
                if feeding {
                    let _ = send_within(&mut in_w, Message::Text(String::new().into())).await;
                }
                match tokio::time::timeout(LAST_WORDS, ended).await {
                    Ok(exit) => exit,
                    Err(_) => Err(AdapterError::Connectivity(
                        "the program was stopped before it ended".into(),
                    )),
                }
            }
        };
        drop(out_tx);
        let _ = end_tx.send(RunEnded { exit, errors });
        for w in [&mut in_w, &mut out_w, &mut err_w, &mut ctl_w] {
            let _ = tokio::time::timeout(SEND_TIMEOUT, w.close()).await;
        }
    });
    GuestRun {
        input: in_tx,
        output: out_rx,
        ended: end_rx,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_mock_shell_runs_a_few_commands_and_ends_on_exit() {
        let mut sh = MockShell::new("web-01", 1000);
        assert!(String::from_utf8_lossy(&sh.banner()).contains("MOCK"));
        let (out, done) = sh.feed(b"hostname\r");
        assert!(!done);
        assert!(String::from_utf8_lossy(&out).contains("web-01"));
        let (out, _) = sh.feed(b"rm -rf /\r");
        assert!(String::from_utf8_lossy(&out).contains("command not found"));
        let (_, done) = sh.feed(b"exit\r");
        assert!(done);
        let mut sh = MockShell::new("web-01", 1000);
        assert!(
            sh.feed(&[0x04]).1,
            "Ctrl-D on an empty line ends the session"
        );
    }

    #[test]
    fn requests_with_bad_names_commands_or_sizes_are_refused() {
        let ok = ShellRequest {
            project: "apelora".into(),
            name: "web-01".into(),
            command: vec!["/bin/sh".into()],
            uid: Some(1000),
            gid: Some(1000),
            cwd: Some("/tmp".into()),
            env: BTreeMap::new(),
            cols: 80,
            rows: 24,
            interactive: true,
        };
        assert!(ok.check().is_ok());
        let relay = ShellRequest {
            cols: 0,
            rows: 0,
            interactive: false,
            ..ok.clone()
        };
        assert!(
            relay.check().is_ok(),
            "the size means nothing without a terminal"
        );
        for bad in [
            ShellRequest {
                name: "../x".into(),
                ..ok.clone()
            },
            ShellRequest {
                project: String::new(),
                ..ok.clone()
            },
            ShellRequest {
                command: vec![],
                ..ok.clone()
            },
            ShellRequest {
                cols: 0,
                ..ok.clone()
            },
            ShellRequest {
                rows: 5000,
                ..ok.clone()
            },
        ] {
            assert!(bad.check().is_err(), "{bad:?}");
        }
    }
}
