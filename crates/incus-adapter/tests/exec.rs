// SPDX-License-Identifier: AGPL-3.0-only
//! Interactive sessions over real mutual-TLS handshakes and real websocket upgrades against a
//! local server that speaks Incus's exec protocol as documented (an asynchronous exec operation
//! whose metadata carries one secret per channel; the data and control sockets of the operation
//! are then opened with those secrets). Evidence: CONTRACT VERIFIED; not a real Incus server.

// Test fixtures: a failed `unwrap` is the failure.
#![allow(clippy::unwrap_used, clippy::result_large_err)]

mod common;

use std::collections::BTreeMap;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;

use apelora_incus_adapter::{
    AdapterError, FileRefusal, GuestFile, IncusClient, PackageFailure, Provider, ShellInput,
    ShellRequest, ShellSession,
};
use common::{Pem, cfg, incus_like};
use futures_util::{SinkExt, StreamExt};
use rustls::RootCertStore;
use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::server::WebPkiClientVerifier;
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio_rustls::TlsAcceptor;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};

const OP: &str = "11111111-2222-4333-8444-555555555555";
const DATA_SECRET: &str = "data-secret-do-not-log";
const CONTROL_SECRET: &str = "control-secret-do-not-log";
const STDIN_SECRET: &str = "stdin-secret-do-not-log";
const STDOUT_SECRET: &str = "stdout-secret-do-not-log";
const STDERR_SECRET: &str = "stderr-secret-do-not-log";
/// What the fixture's process writes first on standard output: not text, so any re-encoding
/// would show.
const HELLO: &[u8] = &[0x03, 0x00, 0x00, 0x13, 0xff, 0xfe, 0x80];

/// A stream that first replays bytes already read from it.
struct Replay<S> {
    head: Vec<u8>,
    inner: S,
}

impl<S: AsyncRead + Unpin> AsyncRead for Replay<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        if !self.head.is_empty() {
            let n = self.head.len().min(buf.remaining());
            let rest = self.head.split_off(n);
            buf.put_slice(&std::mem::replace(&mut self.head, rest));
            return Poll::Ready(Ok(()));
        }
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Replay<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write(cx, buf)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

#[derive(Default)]
struct Seen {
    /// Bodies of the exec calls.
    exec: Vec<Value>,
    /// Requests that were not websockets: "METHOD path".
    http: Vec<String>,
    /// Messages received on the control socket.
    control: Vec<Value>,
    /// Bytes received on a separate standard-input socket (sessions without a terminal).
    stdin: Vec<u8>,
    /// Bodies of the instance's changes.
    patches: Vec<Value>,
    /// The program of the last exec call, when the fixture runs them.
    program: Option<Program>,
    /// Which of its input, output and error are connected.
    connected: std::collections::BTreeSet<String>,
}

/// A program the fixture really runs, on this machine.
struct Program {
    stdin: Option<tokio::process::ChildStdin>,
    stdout: Option<tokio::process::ChildStdout>,
    stderr: Option<tokio::process::ChildStderr>,
    pid: Option<u32>,
    /// Its exit status, once it has ended; 127 when there is no such program.
    exit: tokio::sync::watch::Receiver<Option<i32>>,
}

fn start(body: &Value, path: &std::path::Path) -> Program {
    let args: Vec<&str> = body["command"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a.as_str().unwrap())
        .collect();
    // A name is looked up in `path` only: this machine's own package manager is never started.
    let program = if args[0].starts_with('/') {
        args[0].into()
    } else {
        path.join(args[0])
    };
    let search = format!("{}:/usr/bin:/bin", path.display());
    let (tx, exit) = tokio::sync::watch::channel(None);
    let piped = || std::process::Stdio::piped();
    let child = tokio::process::Command::new(program)
        .args(&args[1..])
        .env_clear()
        .env("PATH", search)
        .stdin(piped())
        .stdout(piped())
        .stderr(piped())
        .spawn();
    let Ok(mut child) = child else {
        tx.send_replace(Some(127));
        return Program {
            stdin: None,
            stdout: None,
            stderr: None,
            pid: None,
            exit,
        };
    };
    let program = Program {
        stdin: child.stdin.take(),
        stdout: child.stdout.take(),
        stderr: child.stderr.take(),
        pid: child.id(),
        exit,
    };
    tokio::spawn(async move {
        let status = child.wait().await.unwrap();
        tx.send_replace(Some(status.code().unwrap_or(137)));
    });
    program
}

/// Sends a stream of the program the way Incus does: binary messages, then an empty text message.
async fn mirror(
    ws: &mut tokio_tungstenite::WebSocketStream<impl AsyncRead + AsyncWrite + Unpin>,
    from: Option<impl AsyncRead + Unpin>,
) {
    if let Some(mut from) = from {
        let mut chunk = vec![0u8; 32 * 1024];
        while let Ok(n) = from.read(&mut chunk).await {
            if n == 0
                || ws
                    .send(Message::Binary(chunk[..n].to_vec().into()))
                    .await
                    .is_err()
            {
                break;
            }
        }
    }
    let _ = ws.send(Message::Text(String::new().into())).await;
    let _ = ws.close(None).await;
}

#[derive(Clone)]
struct Fixture {
    status: &'static str,
    managed: bool,
    /// Does the fixture's exec call hand out the right secret for the data socket?
    data_secret_ok: bool,
    /// Runs the programs asked for without a terminal, looking for them in this folder.
    runs: Option<std::path::PathBuf>,
}

fn envelope(kind: &str, metadata: Value) -> String {
    let extra = if kind == "async" {
        format!(r#","operation":"/1.0/operations/{OP}""#)
    } else {
        String::new()
    };
    format!(
        r#"{{"type":"{kind}","status":"Success","status_code":200,"error_code":0,"error":""{extra},"metadata":{metadata}}}"#
    )
}

async fn respond(tls: &mut (impl AsyncWrite + Unpin), body: &str) {
    let r = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = tls.write_all(r.as_bytes()).await;
    let _ = tls.shutdown().await;
}

async fn serve_one(
    mut tls: tokio_rustls::server::TlsStream<tokio::net::TcpStream>,
    fx: Fixture,
    seen: Arc<Mutex<Seen>>,
) {
    // Read the request head (and the body of a POST).
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let head_end = loop {
        let n = tls.read(&mut chunk).await.unwrap_or(0);
        if n == 0 {
            return;
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break i + 4;
        }
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
    let first = head.lines().next().unwrap_or_default().to_owned();
    let mut parts = first.split(' ');
    let (method, path) = (
        parts.next().unwrap_or_default().to_owned(),
        parts.next().unwrap_or_default().to_owned(),
    );
    if head.to_lowercase().contains("upgrade: websocket") {
        let is_data = path.contains(&format!("secret={DATA_SECRET}"));
        let is_control = path.contains(&format!("secret={CONTROL_SECRET}"));
        let stream_of = |secret: &str| path.contains(&format!("secret={secret}"));
        let (is_stdin, is_stdout, is_stderr) = (
            stream_of(STDIN_SECRET),
            stream_of(STDOUT_SECRET),
            stream_of(STDERR_SECRET),
        );
        // Incus starts a program once its input, output and error are connected, without waiting
        // for the control channel. An operation that has ended refuses it.
        let over = if fx.runs.is_some() && is_control {
            let exit = {
                let seen = seen.lock().unwrap();
                (seen.connected.len() == 3).then(|| seen.program.as_ref().unwrap().exit.clone())
            };
            match exit {
                Some(mut exit) => {
                    let ended = exit.wait_for(Option::is_some);
                    tokio::time::timeout(Duration::from_millis(500), ended)
                        .await
                        .is_ok()
                }
                None => false,
            }
        } else {
            if !is_control {
                seen.lock().unwrap().connected.insert(path.clone());
            }
            false
        };
        let allowed = !over
            && path.starts_with(&format!("/1.0/operations/{OP}/websocket?"))
            && ((is_data && fx.data_secret_ok) || is_control || is_stdin || is_stdout || is_stderr);
        let stream = Replay {
            head: buf,
            inner: tls,
        };
        let check = |_: &Request, resp: Response| -> Result<Response, ErrorResponse> {
            if allowed {
                Ok(resp)
            } else {
                Err(ErrorResponse::new(Some("forbidden".into())))
            }
        };
        let Ok(mut ws) = tokio_tungstenite::accept_hdr_async(stream, check).await else {
            return;
        };
        if fx.runs.is_some() && !is_control {
            if is_stdin {
                let mut to = seen.lock().unwrap().program.as_mut().unwrap().stdin.take();
                while let Some(Ok(m)) = ws.next().await {
                    match (m, &mut to) {
                        (Message::Binary(b), Some(to)) => {
                            if to.write_all(&b).await.is_err() {
                                break;
                            }
                        }
                        // The end of the input.
                        (Message::Text(_), _) => to = None,
                        _ => {}
                    }
                }
            } else if is_stdout {
                let from = seen.lock().unwrap().program.as_mut().unwrap().stdout.take();
                mirror(&mut ws, from).await;
            } else {
                let from = seen.lock().unwrap().program.as_mut().unwrap().stderr.take();
                mirror(&mut ws, from).await;
            }
            return;
        }
        if is_stdin {
            while let Some(Ok(m)) = ws.next().await {
                if let Message::Binary(b) = m {
                    seen.lock().unwrap().stdin.extend_from_slice(&b);
                }
            }
            return;
        }
        if is_stderr {
            let _ = ws
                .send(Message::Binary(b"noise on stderr".to_vec().into()))
                .await;
            let _ = ws.close(None).await;
            return;
        }
        if is_stdout {
            let _ = ws.send(Message::Binary(HELLO.to_vec().into())).await;
            for _ in 0..150 {
                if !seen.lock().unwrap().stdin.is_empty() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            let _ = ws.send(Message::Binary(vec![0x00, 0xff].into())).await;
            let _ = ws.close(None).await;
            return;
        }
        if is_control {
            while let Some(Ok(m)) = ws.next().await {
                if let Message::Text(t) = m
                    && let Ok(v) = serde_json::from_str::<Value>(&t)
                {
                    let mut seen = seen.lock().unwrap();
                    if let (Some(signal), Some(pid)) = (
                        v["signal"].as_i64(),
                        seen.program.as_ref().and_then(|p| p.pid),
                    ) {
                        let _ = std::process::Command::new("/bin/kill")
                            .args([format!("-{signal}"), pid.to_string()])
                            .status();
                    }
                    seen.control.push(v);
                }
            }
        } else {
            let _ = ws.send(Message::Binary(b"$ ".to_vec().into())).await;
            while let Some(Ok(m)) = ws.next().await {
                match m {
                    Message::Binary(b) if b.as_ref() == b"exit\r" => {
                        let _ = ws
                            .send(Message::Binary(b"logout\r\n".to_vec().into()))
                            .await;
                        let _ = ws.close(None).await;
                        return;
                    }
                    Message::Binary(b) => {
                        let mut out = b"echo:".to_vec();
                        out.extend_from_slice(&b);
                        let _ = ws.send(Message::Binary(out.into())).await;
                    }
                    Message::Close(_) => return,
                    _ => {}
                }
            }
        }
        return;
    }
    // Plain request.
    let content_length = head
        .lines()
        .find_map(|l| {
            l.to_lowercase()
                .strip_prefix("content-length:")
                .map(|v| v.trim().parse::<usize>().unwrap_or(0))
        })
        .unwrap_or(0);
    while buf.len() < head_end + content_length {
        let n = tls.read(&mut chunk).await.unwrap_or(0);
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    seen.lock().unwrap().http.push(format!("{method} {path}"));
    let body = if method == "GET" && path.starts_with("/1.0/instances/web-01") {
        envelope(
            "sync",
            json!({
                "name": "web-01", "status": fx.status, "architecture": "x86_64",
                "config": if let Some(p) = seen.lock().unwrap().patches.last() {
                    let mut c = p["config"].clone();
                    c["user.apelora.managed"] = json!("true");
                    c
                } else if fx.managed { json!({"user.apelora.managed": "true"}) } else { json!({}) },
            }),
        )
    } else if method == "PATCH" && path.starts_with("/1.0/instances/web-01") {
        let v = serde_json::from_slice(&buf[head_end..head_end + content_length]).unwrap();
        seen.lock().unwrap().patches.push(v);
        envelope("sync", json!({}))
    } else if method == "GET" && path.starts_with(&format!("/1.0/operations/{OP}/wait")) {
        let exit = seen
            .lock()
            .unwrap()
            .program
            .as_ref()
            .map(|p| p.exit.clone());
        let mut exit = exit.expect("a program was started");
        let ended = tokio::time::timeout(Duration::from_secs(2), exit.wait_for(|e| e.is_some()));
        let ended = ended.await.ok().map(|e| e.unwrap().unwrap());
        envelope(
            "sync",
            match ended {
                None => json!({"id": OP, "status": "Running"}),
                Some(127) => {
                    json!({"id": OP, "status": "Failure", "err": "Command not found", "metadata": {"return": 127}})
                }
                Some(exit) => json!({"id": OP, "status": "Success", "metadata": {"return": exit}}),
            },
        )
    } else if method == "POST" && path.starts_with("/1.0/instances/web-01/exec") {
        let v: Value = serde_json::from_slice(&buf[head_end..head_end + content_length])
            .unwrap_or(Value::Null);
        if let Some(path) = &fx.runs {
            let program = start(&v, path);
            let mut seen = seen.lock().unwrap();
            seen.program = Some(program);
            seen.connected.clear();
        }
        let fds = if v["interactive"] == json!(false) {
            json!({"0": STDIN_SECRET, "1": STDOUT_SECRET, "2": STDERR_SECRET, "control": CONTROL_SECRET})
        } else {
            json!({"0": DATA_SECRET, "control": CONTROL_SECRET})
        };
        seen.lock().unwrap().exec.push(v);
        envelope(
            "async",
            json!({"id": OP, "class": "websocket", "status": "Running", "status_code": 103,
                   "metadata": {"fds": fds}}),
        )
    } else if method == "DELETE" && path.starts_with(&format!("/1.0/operations/{OP}")) {
        envelope("sync", json!({}))
    } else {
        r#"{"type":"error","error":"not found","error_code":404,"metadata":null}"#.to_owned()
    };
    respond(&mut tls, &body).await;
}

async fn server(server: &Pem, trusted_client: &Pem, fx: Fixture) -> (u16, Arc<Mutex<Seen>>) {
    let mut roots = RootCertStore::empty();
    roots.add(trusted_client.der.clone()).expect("root");
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let verifier = WebPkiClientVerifier::builder_with_provider(Arc::new(roots), provider.clone())
        .build()
        .expect("verifier");
    let config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("protocol versions")
        .with_client_cert_verifier(verifier)
        .with_single_cert(
            vec![server.der.clone()],
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(server.key_der.clone())),
        )
        .expect("server config");
    let acceptor = TlsAcceptor::from(Arc::new(config));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let seen = Arc::new(Mutex::new(Seen::default()));
    let shared = seen.clone();
    tokio::spawn(async move {
        loop {
            let Ok((tcp, _)) = listener.accept().await else {
                return;
            };
            let (acceptor, fx, seen) = (acceptor.clone(), fx.clone(), shared.clone());
            tokio::spawn(async move {
                if let Ok(tls) = acceptor.accept(tcp).await {
                    serve_one(tls, fx, seen).await;
                }
            });
        }
    });
    (port, seen)
}

fn request() -> ShellRequest {
    ShellRequest {
        project: "apelora".into(),
        name: "web-01".into(),
        command: vec!["/bin/sh".into()],
        uid: Some(1000),
        gid: Some(1000),
        cwd: Some("/tmp".into()),
        env: BTreeMap::from([("TERM".to_owned(), "xterm-256color".to_owned())]),
        cols: 100,
        rows: 30,
        interactive: true,
    }
}

async fn connect(fx: Fixture) -> (Provider, Arc<Mutex<Seen>>) {
    let srv = incus_like(&["unspecified"], false);
    let client = incus_like(&[], true);
    let (port, seen) = server(&srv, &client, fx).await;
    let c = IncusClient::mtls(&cfg(port, "127.0.0.1", &client, &srv, None)).expect("client");
    (Provider::Incus(c), seen)
}

fn running() -> Fixture {
    Fixture {
        status: "Running",
        managed: true,
        data_secret_ok: true,
        runs: None,
    }
}

async fn next_output(s: &mut ShellSession) -> Option<String> {
    tokio::time::timeout(Duration::from_secs(5), s.output.recv())
        .await
        .expect("output in time")
        .map(|b| String::from_utf8_lossy(&b).to_string())
}

#[tokio::test]
async fn a_session_carries_typed_bytes_and_output_over_the_instances_exec_sockets() {
    let (p, seen) = connect(running()).await;
    let mut s = p.open_shell(&request()).await.expect("session");
    assert_eq!(next_output(&mut s).await.as_deref(), Some("$ "));
    s.input
        .send(ShellInput::Data(b"ls\r".to_vec()))
        .await
        .unwrap();
    assert_eq!(next_output(&mut s).await.as_deref(), Some("echo:ls\r"));
    s.input
        .send(ShellInput::Resize {
            cols: 120,
            rows: 40,
        })
        .await
        .unwrap();
    s.input
        .send(ShellInput::Data(b"exit\r".to_vec()))
        .await
        .unwrap();
    assert_eq!(next_output(&mut s).await.as_deref(), Some("logout\r\n"));
    assert_eq!(
        next_output(&mut s).await,
        None,
        "the output ends with the process"
    );

    let seen = seen.lock().unwrap();
    let body = &seen.exec[0];
    assert_eq!(body["command"], json!(["/bin/sh"]));
    assert_eq!(body["interactive"], json!(true));
    assert_eq!(body["wait-for-websocket"], json!(true));
    assert_eq!(body["user"], json!(1000), "not root");
    assert_eq!(body["group"], json!(1000));
    assert_eq!(body["width"], json!(100));
    assert_eq!(body["height"], json!(30));
    assert_eq!(body["record-output"], json!(false));
    assert_eq!(body["environment"]["TERM"], json!("xterm-256color"));
    assert!(
        seen.control
            .contains(&json!({"command":"window-resize","args":{"width":"120","height":"40"}})),
        "{:?}",
        seen.control
    );
}

#[tokio::test]
async fn a_session_without_a_terminal_carries_bytes_unchanged_over_separate_streams() {
    let (p, seen) = connect(running()).await;
    let relay = ShellRequest {
        command: vec!["powershell.exe".into(), "-NoProfile".into()],
        uid: None,
        gid: None,
        cwd: None,
        env: BTreeMap::new(),
        cols: 0,
        rows: 0,
        interactive: false,
        ..request()
    };
    let mut s = p.open_shell(&relay).await.expect("session");
    let first = tokio::time::timeout(Duration::from_secs(5), s.output.recv())
        .await
        .expect("output in time")
        .expect("bytes");
    assert_eq!(first, HELLO, "standard output arrives byte for byte");
    s.input
        .send(ShellInput::Data(vec![0x03, 0x00, 0xff, 0x0d, 0x0a]))
        .await
        .unwrap();
    let next = tokio::time::timeout(Duration::from_secs(5), s.output.recv())
        .await
        .expect("output in time")
        .expect("bytes");
    assert_eq!(next, vec![0x00, 0xff], "standard error is not mixed in");
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), s.output.recv())
            .await
            .expect("end in time"),
        None,
        "the session ends with standard output"
    );
    let seen = seen.lock().unwrap();
    assert_eq!(seen.stdin, vec![0x03, 0x00, 0xff, 0x0d, 0x0a]);
    let body = &seen.exec[0];
    assert_eq!(body["interactive"], json!(false));
    assert!(body.get("width").is_none() && body.get("height").is_none());
    assert_eq!(body["record-output"], json!(false));
}

#[tokio::test]
async fn a_request_without_a_user_sends_none() {
    let (p, seen) = connect(running()).await;
    let mut r = request();
    (r.uid, r.gid, r.cwd) = (None, None, None);
    let mut s = p.open_shell(&r).await.expect("session");
    assert_eq!(next_output(&mut s).await.as_deref(), Some("$ "));
    let seen = seen.lock().unwrap();
    for key in ["user", "group", "cwd"] {
        assert!(seen.exec[0].get(key).is_none(), "{key} must be absent");
    }
}

#[tokio::test]
async fn dropping_the_session_hangs_up() {
    let (p, seen) = connect(running()).await;
    let mut s = p.open_shell(&request()).await.expect("session");
    assert_eq!(next_output(&mut s).await.as_deref(), Some("$ "));
    drop(s);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        seen.lock()
            .unwrap()
            .control
            .contains(&json!({"command":"signal","signal":1})),
        "a consumer that goes away ends the process"
    );
}

#[tokio::test]
async fn hanging_up_sends_a_hangup_signal_on_the_control_socket() {
    let (p, seen) = connect(running()).await;
    let mut s = p.open_shell(&request()).await.expect("session");
    assert_eq!(next_output(&mut s).await.as_deref(), Some("$ "));
    s.input.send(ShellInput::Hangup).await.unwrap();
    assert_eq!(next_output(&mut s).await, None);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(
        seen.lock()
            .unwrap()
            .control
            .contains(&json!({"command":"signal","signal":1}))
    );
}

#[tokio::test]
async fn a_stopped_or_foreign_instance_is_refused_before_any_exec_call() {
    for fx in [
        Fixture {
            status: "Stopped",
            ..running()
        },
        Fixture {
            managed: false,
            ..running()
        },
    ] {
        let (p, seen) = connect(fx).await;
        let err = p.open_shell(&request()).await.expect_err("refused");
        assert!(
            matches!(err, AdapterError::Api { status: 409, .. }),
            "{err:?}"
        );
        assert!(seen.lock().unwrap().exec.is_empty(), "nothing was started");
    }
}

#[tokio::test]
async fn a_refused_websocket_cancels_the_operation_and_never_leaks_the_secret() {
    let (p, seen) = connect(Fixture {
        data_secret_ok: false,
        ..running()
    })
    .await;
    let err = p.open_shell(&request()).await.expect_err("refused");
    let text = format!("{err:?} {err}");
    assert!(matches!(err, AdapterError::Connectivity(_)), "{text}");
    assert!(
        !text.contains(DATA_SECRET) && !text.contains(CONTROL_SECRET),
        "{text}"
    );
    assert!(
        seen.lock()
            .unwrap()
            .http
            .iter()
            .any(|r| r == &format!("DELETE /1.0/operations/{OP}")),
        "the unused exec operation is cancelled"
    );
}

#[tokio::test]
async fn an_untrusted_server_certificate_is_not_accepted_for_sessions_either() {
    let srv = incus_like(&["unspecified"], false);
    let impostor_pin = incus_like(&["unspecified"], false);
    let client = incus_like(&[], true);
    let (port, seen) = server(&srv, &client, running()).await;
    let c =
        IncusClient::mtls(&cfg(port, "127.0.0.1", &client, &impostor_pin, None)).expect("client");
    let err = Provider::Incus(c)
        .open_shell(&request())
        .await
        .expect_err("pinned certificate mismatch");
    assert!(matches!(err, AdapterError::Connectivity(_)), "{err:?}");
    assert!(seen.lock().unwrap().exec.is_empty());
}

#[tokio::test]
async fn the_mock_provider_runs_a_labelled_fake_shell_and_refuses_unknown_instances() {
    let p = Provider::Mock(apelora_incus_adapter::MockIncus::default());
    let err = p
        .open_shell(&request())
        .await
        .expect_err("no such instance");
    assert!(matches!(err, AdapterError::NotFound(_)), "{err:?}");
}

// ---- programs with an exit status: the fixture really runs them --------------------------------

/// An empty folder of this test's own, removed with it.
struct Folder(std::path::PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("apelora-exec-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Folder(dir)
    }

    fn path(&self, name: &str) -> String {
        self.0.join(name).to_str().unwrap().to_owned()
    }

    /// A program that notes how it was called in `calls`, then runs `body`.
    fn program(&self, name: &str, body: &str) {
        use std::os::unix::fs::PermissionsExt;
        let at = self.0.join(name);
        std::fs::write(
            &at,
            format!(
                "#!/bin/sh\necho \"{name} $*\" >> {}\n{body}\n",
                self.path("calls")
            ),
        )
        .unwrap();
        std::fs::set_permissions(&at, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn calls(&self) -> Vec<String> {
        std::fs::read_to_string(self.0.join("calls"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    fn names(&self) -> Vec<String> {
        let mut all: Vec<String> = std::fs::read_dir(&self.0)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        all.sort();
        all
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

async fn running_programs(folder: &Folder) -> (Provider, Arc<Mutex<Seen>>) {
    connect(Fixture {
        runs: Some(folder.0.clone()),
        ..running()
    })
    .await
}

fn file(path: String) -> GuestFile {
    GuestFile {
        project: "apelora".into(),
        name: "web-01".into(),
        shell: "/bin/sh".into(),
        uid: 1000,
        gid: 1000,
        path,
    }
}

async fn write(
    p: &Provider,
    path: String,
    announced: u64,
    content: &[u8],
    replace: bool,
) -> Result<(), FileRefusal> {
    let mut up = p
        .write_guest_file(&file(path), announced, replace, "a1b2c3")
        .await
        .expect("started");
    for piece in content.chunks(10_000) {
        if !up.send(piece.to_vec()).await {
            break;
        }
    }
    tokio::time::timeout(Duration::from_secs(20), up.finish())
        .await
        .expect("in time")
}

async fn read(p: &Provider, path: String, max: u64) -> Result<Vec<u8>, FileRefusal> {
    let mut down = p
        .read_guest_file(&file(path), max)
        .await
        .expect("started")?;
    let mut out = Vec::new();
    while let Some(b) = tokio::time::timeout(Duration::from_secs(20), down.chunk())
        .await
        .expect("in time")
    {
        out.extend_from_slice(&b);
    }
    assert_eq!(out.len() as u64, down.size);
    Ok(out)
}

#[tokio::test]
async fn a_file_goes_in_and_comes_out_unchanged_as_the_sessions_user() {
    let dir = Folder::new("copy");
    let (p, seen) = running_programs(&dir).await;
    // Every byte value, larger than all the buffers on the way together.
    let content: Vec<u8> = (0..3_000_000u32).map(|i| (i % 251) as u8).collect();
    // A name a shell would take apart, if one ever saw it as anything but an argument.
    let name = "it's $(touch owned) `x`; -rf \"q\" é.bin";
    let size = content.len() as u64;
    assert_eq!(
        write(&p, dir.path(name), size, &content, false).await,
        Ok(())
    );
    assert_eq!(std::fs::read(dir.0.join(name)).unwrap(), content);
    assert_eq!(dir.names(), [name], "nothing else is left behind");
    assert_eq!(read(&p, dir.path(name), size).await, Ok(content));

    let seen = seen.lock().unwrap();
    for body in &seen.exec {
        assert_eq!(body["user"], json!(1000), "not root");
        assert_eq!(body["group"], json!(1000));
        assert_eq!(body["interactive"], json!(false));
        assert_eq!(body["record-output"], json!(false));
        let command = body["command"].as_array().unwrap();
        assert_eq!(command[4], json!(dir.path(name)), "an argument of its own");
        assert!(!command[2].as_str().unwrap().contains("owned"));
    }
    assert!(
        !seen.http.iter().any(|r| r.contains("/files")),
        "never through Incus's file API: {:?}",
        seen.http
    );
}

#[tokio::test]
async fn a_copy_that_breaks_off_or_is_refused_changes_nothing() {
    use std::os::unix::fs::PermissionsExt;
    let dir = Folder::new("refused");
    let (p, _) = running_programs(&dir).await;
    std::fs::write(dir.0.join("there"), b"old").unwrap();
    std::fs::set_permissions(dir.0.join("there"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let there = || dir.path("there");
    assert_eq!(
        write(&p, there(), 3, b"new", false).await,
        Err(FileRefusal::Exists)
    );
    assert_eq!(
        write(&p, there(), 100, b"short", true).await,
        Err(FileRefusal::Incomplete)
    );
    assert_eq!(std::fs::read(dir.0.join("there")).unwrap(), b"old");
    assert_eq!(dir.names(), ["there"], "what had arrived is removed");
    assert_eq!(write(&p, there(), 3, b"new", true).await, Ok(()));
    assert_eq!(std::fs::read(dir.0.join("there")).unwrap(), b"new");
    let mode = std::fs::metadata(dir.0.join("there"))
        .unwrap()
        .permissions();
    assert_eq!(mode.mode() & 0o777, 0o755, "a program stays one");
    let mode_of = |name: &str| {
        std::fs::metadata(dir.0.join(name))
            .unwrap()
            .permissions()
            .mode()
            & 0o777
    };
    std::fs::write(dir.0.join("secret"), b"old").unwrap();
    std::fs::set_permissions(dir.0.join("secret"), std::fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(write(&p, dir.path("secret"), 3, b"new", true).await, Ok(()));
    assert_eq!(mode_of("secret"), 0o600, "a private file stays private");
    assert_eq!(write(&p, dir.path("fresh"), 3, b"new", false).await, Ok(()));
    assert_eq!(mode_of("fresh"), 0o644);

    assert_eq!(
        write(&p, dir.path("no/such/x"), 1, b"x", false).await,
        Err(FileRefusal::NoFolder)
    );
    let folder = dir.0.to_str().unwrap().to_owned();
    assert_eq!(
        write(&p, folder.clone(), 1, b"x", true).await,
        Err(FileRefusal::NotAFile)
    );
    assert_eq!(read(&p, folder, 10).await, Err(FileRefusal::NotAFile));
    assert_eq!(
        read(&p, dir.path("absent"), 10).await,
        Err(FileRefusal::NotFound)
    );
    assert_eq!(read(&p, there(), 2).await, Err(FileRefusal::TooLarge(3)));
    std::fs::write(dir.0.join("empty"), b"").unwrap();
    assert_eq!(read(&p, dir.path("empty"), 0).await, Ok(Vec::new()));

    for bad in ["relative", "/", "/tmp/", "/tmp/a\nb", ""] {
        assert!(
            matches!(
                p.read_guest_file(&file(bad.into()), 1).await,
                Err(AdapterError::InvalidConfig(_))
            ),
            "{bad:?}"
        );
    }
}

/// An upload takes a while, and any program in the guest may put something at its path meanwhile.
#[tokio::test]
async fn what_appears_at_the_path_during_a_copy_is_not_replaced_or_followed() {
    let dir = Folder::new("raced");
    let other = Folder::new("raced-other");
    let (p, _) = running_programs(&dir).await;
    for (name, replace, refused) in [
        ("file", false, FileRefusal::Exists),
        ("folder", false, FileRefusal::NotAFile),
        ("folder", true, FileRefusal::NotAFile),
    ] {
        let at = dir.0.join(name);
        let mut up = p
            .write_guest_file(&file(dir.path(name)), 8, replace, "a1b2c3")
            .await
            .expect("started");
        assert!(up.send(b"half".to_vec()).await);
        let temporary = dir.0.join(".apelora-copy-a1b2c3");
        for _ in 0..200 {
            if temporary.exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(temporary.exists(), "the copy is under way");
        if name == "file" {
            std::fs::write(&at, b"mine").unwrap();
        } else {
            std::os::unix::fs::symlink(&other.0, &at).unwrap();
        }
        assert!(up.send(b"half".to_vec()).await);
        assert_eq!(up.finish().await, Err(refused), "{name}, replace {replace}");
        if name == "file" {
            assert_eq!(std::fs::read(&at).unwrap(), b"mine");
        }
        std::fs::remove_file(&at).unwrap();
        assert_eq!(dir.names(), Vec::<String>::new());
        assert_eq!(
            other.names(),
            Vec::<String>::new(),
            "nothing lands in the folder"
        );
    }
}

/// Whoever may write to the folder may also rename a link over the copy's temporary file. By name,
/// a copy as root would then hand its owner and permissions to the file the link leads to.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_link_in_the_place_of_the_temporary_file_changes_nothing_elsewhere() {
    use std::os::unix::fs::PermissionsExt;
    let dir = Folder::new("swapped");
    let other = Folder::new("swapped-other");
    let (p, _) = running_programs(&dir).await;
    // As long as the copy, so that a count of its bytes by name would not notice either.
    let victim = other.0.join("shadow");
    std::fs::write(&victim, b"password").unwrap();
    std::fs::set_permissions(&victim, std::fs::Permissions::from_mode(0o600)).unwrap();
    std::fs::write(dir.0.join("app.conf"), b"old").unwrap();
    std::fs::set_permissions(
        dir.0.join("app.conf"),
        std::fs::Permissions::from_mode(0o666),
    )
    .unwrap();
    let mut up = p
        .write_guest_file(&file(dir.path("app.conf")), 8, true, "a1b2c3")
        .await
        .expect("started");
    assert!(up.send(b"half".to_vec()).await);
    let temporary = dir.0.join(".apelora-copy-a1b2c3");
    // Swapped only once the first bytes are in it: the copy has opened it by then.
    for _ in 0..200 {
        if std::fs::metadata(&temporary).is_ok_and(|m| m.len() == 4) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(std::fs::metadata(&temporary).unwrap().len(), 4);
    std::os::unix::fs::symlink(&victim, dir.0.join("link")).unwrap();
    std::fs::rename(dir.0.join("link"), &temporary).unwrap();
    assert!(up.send(b"half".to_vec()).await);
    let _ = up.finish().await;
    assert_eq!(std::fs::read(&victim).unwrap(), b"password");
    let mode = std::fs::metadata(&victim).unwrap().permissions().mode();
    assert_eq!(
        mode & 0o777,
        0o600,
        "the file the link leads to is as it was"
    );
}

#[tokio::test]
async fn a_dropped_copy_stops_and_cleans_up() {
    let dir = Folder::new("dropped");
    let (p, seen) = running_programs(&dir).await;
    let mut up = p
        .write_guest_file(&file(dir.path("half")), 1_000_000, false, "a1b2c3")
        .await
        .expect("started");
    assert!(up.send(vec![7; 1000]).await);
    drop(up);
    let mut left = dir.names();
    for _ in 0..100 {
        if left.is_empty() && !seen.lock().unwrap().control.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        left = dir.names();
    }
    assert!(left.is_empty(), "{left:?}");
}

async fn install(p: &Provider, names: &[&str], budget: Duration) -> Result<(), PackageFailure> {
    let names: Vec<String> = names.iter().map(|n| (*n).to_owned()).collect();
    p.install_packages("apelora", "web-01", &names, Duration::ZERO, budget)
        .await
        .expect("answered")
}

const LONG: Duration = Duration::from_secs(60);

#[tokio::test]
async fn packages_are_installed_by_the_guests_own_manager_as_root_and_recorded() {
    let dir = Folder::new("apt");
    dir.program("apt-get", "");
    dir.program("dpkg", "");
    let (p, seen) = running_programs(&dir).await;
    assert_eq!(install(&p, &["htop", "g++"], LONG).await, Ok(()));
    assert_eq!(
        dir.calls(),
        [
            "apt-get --version",
            "dpkg --force-confold --configure -a",
            "apt-get -q -o APT::Update::Error-Mode=any update",
            "apt-get -q -y --no-remove -o DPkg::Lock::Timeout=120 -o Dpkg::Options::=--force-confold -o APT::Cmd::Pattern-Only=true install htop g++",
        ]
    );
    {
        let seen = seen.lock().unwrap();
        assert!(seen.exec.iter().all(|b| b["user"] == json!(0)));
        assert_eq!(
            seen.patches,
            [json!({"config": {"user.apelora.packages": "g++ htop"}})]
        );
    }
    // More, later: added to what is recorded.
    assert_eq!(install(&p, &["jq"], LONG).await, Ok(()));
    assert_eq!(
        seen.lock().unwrap().patches[1]["config"]["user.apelora.packages"],
        json!("g++ htop jq")
    );
}

#[tokio::test]
async fn each_other_manager_is_found_by_its_program() {
    for (program, line) in [
        ("dnf", "dnf -y install htop"),
        ("apk", "apk --wait 120 --no-cache add htop"),
        ("zypper", "zypper --non-interactive install htop"),
    ] {
        let dir = Folder::new(program);
        // zypper also ends with 102 when it has installed something that asks for a restart.
        dir.program(
            program,
            if program == "zypper" {
                r#"[ "$1" = --version ] || exit 102"#
            } else {
                ""
            },
        );
        let (p, _) = running_programs(&dir).await;
        assert_eq!(install(&p, &["htop"], LONG).await, Ok(()), "{program}");
        assert_eq!(dir.calls()[1], line);
    }
    let none = Folder::new("none");
    let (p, seen) = running_programs(&none).await;
    assert!(matches!(
        install(&p, &["htop"], LONG).await,
        Err(PackageFailure::Final(why)) if why.contains("no package manager")
    ));
    assert!(seen.lock().unwrap().patches.is_empty());
}

#[tokio::test]
async fn a_failed_installation_says_the_managers_last_lines_and_records_nothing() {
    let dir = Folder::new("fails");
    dir.program(
        "apk",
        r#"[ "$1" = --version ] && exit 0
echo "fetch https://user:hunter2@mirror.example/APKINDEX"
printf '\033[31mERROR:\033[0m unable to select packages:\n  nosuch (no such package)\n' >&2
exit 1"#,
    );
    let (p, seen) = running_programs(&dir).await;
    let Err(PackageFailure::Final(why)) = install(&p, &["nosuch"], LONG).await else {
        panic!("it cannot succeed, now or later")
    };
    assert_eq!(
        why,
        "apk ended with status 1: fetch https://mirror.example/APKINDEX | ERROR: unable to select packages: | nosuch (no such package)"
    );
    assert!(seen.lock().unwrap().patches.is_empty());
    // It could not read the package lists: that may pass.
    dir.program(
        "apk",
        r#"[ "$1" = --version ] && exit 0
printf 'WARNING: fetching main: temporary error\\nERROR: unable to select packages:\\n  htop (no such package)\\n' >&2
exit 1"#,
    );
    assert!(matches!(
        install(&p, &["htop"], LONG).await,
        Err(PackageFailure::Failed(_))
    ));
}

#[tokio::test]
async fn an_installation_that_takes_too_long_is_stopped() {
    let dir = Folder::new("slow");
    dir.program(
        "dnf",
        r#"[ "$1" = --version ] && exit 0
echo "Downloading Packages:"
exec sleep 60"#,
    );
    let (p, seen) = running_programs(&dir).await;
    let Err(PackageFailure::Failed(why)) = install(&p, &["htop"], Duration::from_millis(500)).await
    else {
        panic!("it cannot succeed")
    };
    assert!(
        why.starts_with("dnf was stopped") && why.ends_with("Downloading Packages:"),
        "{why}"
    );
    for _ in 0..50 {
        if !seen.lock().unwrap().control.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(
        seen.lock().unwrap().control[0],
        json!({"command": "signal", "signal": 15})
    );
}
