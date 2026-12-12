// SPDX-License-Identifier: AGPL-3.0-only
//! A refused setting is logged through the subscriber and the process exits 1, so systemd
//! restarts it and the log shows why.

use std::process::Command;

fn control_plane() -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_apelora-control-plane"));
    for (k, _) in std::env::vars() {
        if k.starts_with("APELORA_") || k == "DATABASE_URL" || k == "RUST_LOG" {
            c.env_remove(k);
        }
    }
    c
}

#[test]
fn a_refused_setting_is_logged_as_json_and_exits_1() {
    let out = control_plane()
        .env("APELORA_LOG_FORMAT", "json")
        .env("APELORA_API_ADDR", "not-an-address")
        .output()
        .expect("run the control plane");
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let line = stdout
        .lines()
        .find(|l| l.contains("startup refused"))
        .unwrap_or_else(|| panic!("no startup line in {stdout:?}"));
    let v: serde_json::Value = serde_json::from_str(line).expect("one JSON object per line");
    assert_eq!(v["level"], "ERROR");
    assert_eq!(v["service"], "control-plane");
    assert_eq!(v["fields"]["message"], "startup refused");
    assert!(v["fields"]["error"].as_str().is_some_and(|e| !e.is_empty()));
    // RFC 3339, UTC, microseconds: 2026-12-10T12:00:00.123456Z
    let ts = v["timestamp"].as_str().expect("timestamp");
    assert!(
        ts.len() == 27 && ts.ends_with('Z') && ts.as_bytes()[19] == b'.',
        "{ts}"
    );
}

/// The pool settings are read before the control plane connects: a wrong one stops it at start
/// with the setting's name, whether or not the database answers.
#[test]
fn a_wrong_pool_setting_stops_the_control_plane_before_it_connects() {
    for (name, value) in [
        ("APELORA_DATABASE_MAX_CONNECTIONS", "2"),
        ("APELORA_DATABASE_STATEMENT_TIMEOUT_SECS", "30s"),
    ] {
        let out = control_plane()
            .env("DATABASE_URL", "postgres://nobody:none@127.0.0.1:1/apelora")
            .env(name, value)
            .output()
            .expect("run the control plane");
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        let stdout = String::from_utf8_lossy(&out.stdout);
        let line = stdout
            .lines()
            .find(|l| l.contains("startup refused"))
            .unwrap_or_else(|| panic!("no startup line in {stdout:?}"));
        assert!(line.contains(name), "{line}");
    }
}

#[test]
fn text_lines_carry_no_colour_codes_when_not_on_a_terminal() {
    let out = control_plane()
        .env("APELORA_API_ADDR", "not-an-address")
        .output()
        .expect("run the control plane");
    assert_eq!(out.status.code(), Some(1));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("startup refused"), "{stdout}");
    assert!(!stdout.contains('\u{1b}'), "ANSI escape in {stdout:?}");
}

#[test]
fn a_failed_command_says_so_and_exits_1() {
    let out = control_plane()
        .arg("no-such-command")
        .output()
        .expect("run the control plane");
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("unknown arguments"));
}
