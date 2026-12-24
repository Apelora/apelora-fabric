// SPDX-License-Identifier: AGPL-3.0-only
//! Tests only (feature `test-util`): the log lines written on this thread, as JSON, so a test can
//! check a line's level, fields and spans the way an operator's log store would see them.
//!
//! The capture is this thread's default subscriber while the guard lives. Tokio's test runtime
//! (`#[tokio::test]`, `#[sqlx::test]`) runs on one thread, so tasks it spawns are captured too.

use std::sync::{Arc, Mutex};

use tracing_subscriber::EnvFilter;
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::layer::SubscriberExt;

/// Lines written since [`capture`], until it is dropped.
pub struct Captured {
    out: Arc<Mutex<Vec<u8>>>,
    _guard: tracing::subscriber::DefaultGuard,
    _silent: tracing::Dispatch,
}

/// Captures every line `filter` lets through (a `RUST_LOG` expression such as `debug`).
pub fn capture(filter: &str) -> Captured {
    let out = Arc::new(Mutex::new(Vec::new()));
    let subscriber = tracing_subscriber::registry()
        .with(EnvFilter::new(filter))
        .with(
            tracing_subscriber::fmt::layer()
                .json()
                .with_span_list(true)
                .with_writer(Shared(out.clone())),
        );
    // With only one registered subscriber, tracing can cache the interest of
    // whichever thread first reaches a log statement. An unrelated test with
    // no subscriber can then silence that statement here. Keep a second
    // dispatcher registered for the capture's lifetime, without installing it.
    let silent = tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default());
    Captured {
        out,
        _silent: silent,
        _guard: tracing::subscriber::set_default(subscriber),
    }
}

impl Captured {
    /// Every line so far, parsed.
    pub fn lines(&self) -> Vec<serde_json::Value> {
        let bytes = self.out.lock().unwrap_or_else(|e| e.into_inner()).clone();
        String::from_utf8_lossy(&bytes)
            .lines()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect()
    }

    /// The lines whose message is `message`.
    pub fn with_message(&self, message: &str) -> Vec<serde_json::Value> {
        self.lines()
            .into_iter()
            .filter(|l| l["fields"]["message"] == message)
            .collect()
    }

    /// Forgets the lines so far.
    pub fn clear(&self) {
        self.out.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }
}

#[derive(Clone)]
struct Shared(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Shared {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for Shared {
    type Writer = Shared;
    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

#[test]
fn another_thread_can_reach_a_log_statement_first() {
    fn emit() {
        tracing::debug!("capture thread check");
    }

    let logs = capture("debug");
    std::thread::spawn(emit).join().expect("other thread");
    assert!(logs.lines().is_empty());
    emit();
    assert_eq!(logs.with_message("capture thread check").len(), 1);
}
