// SPDX-License-Identifier: AGPL-3.0-only
//! A worker that cannot start says why through its log and exits 1, so systemd restarts it
//! instead of treating the stop as finished.

use std::process::Command;

#[test]
fn without_a_database_the_worker_logs_an_error_and_exits_1() {
    let mut c = Command::new(env!("CARGO_BIN_EXE_apelora-deployment-worker"));
    for (k, _) in std::env::vars() {
        if k.starts_with("APELORA_") || k == "RUST_LOG" {
            c.env_remove(k);
        }
    }
    let out = c
        .env("DATABASE_URL", "")
        .env("APELORA_LOG_FORMAT", "json")
        .output()
        .expect("run the worker");
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let line = stdout
        .lines()
        .find(|l| l.contains("startup refused"))
        .unwrap_or_else(|| panic!("no startup line in {stdout:?}"));
    let v: serde_json::Value = serde_json::from_str(line).expect("JSON");
    assert_eq!(v["level"], "ERROR");
    assert_eq!(v["service"], "deployment-worker");
    assert!(
        v["fields"]["error"]
            .as_str()
            .is_some_and(|e| e.contains("DATABASE_URL")),
        "{line}"
    );
}
