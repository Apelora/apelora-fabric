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

/// Records a migration from a newer release, as its `migrate` would (ADR 0025).
async fn newer_migration(pool: &sqlx::PgPool, version: i64, description: &str) {
    sqlx::query(
        "INSERT INTO _sqlx_migrations (version, description, success, checksum, execution_time)
         VALUES ($1, $2, true, '\\x00', 0)",
    )
    .bind(version)
    .bind(description)
    .execute(pool)
    .await
    .expect("a newer release's migration");
}

/// A control plane on a schema that a newer release only expanded serves and says so; once a
/// newer release removes what it uses, it stops as on SIGTERM and exits 1 (ADR 0025).
#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn a_control_plane_runs_on_an_expanded_schema_and_stops_when_a_newer_release_removes_what_it_uses(
    pool: sqlx::PgPool,
) {
    use std::io::Read;
    use std::time::{Duration, Instant};

    let latest = apelora_persistence::schema::latest();
    newer_migration(&pool, latest + 1, "expand add job priority").await;
    let base = std::env::var("DATABASE_URL").expect("DATABASE_URL for database tests");
    let database = pool
        .connect_options()
        .get_database()
        .expect("the test database's name")
        .to_owned();
    let (prefix, _) = base.rsplit_once('/').expect("a database URL");
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .and_then(|l| l.local_addr())
        .expect("a free port")
        .port();
    let mut child = control_plane()
        .env("DATABASE_URL", format!("{prefix}/{database}"))
        .env("APELORA_API_ADDR", format!("127.0.0.1:{port}"))
        .env("APELORA_DATABASE_MIGRATE_ON_START", "0")
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("start the control plane");
    let started = Instant::now();
    while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
        if let Some(status) = child.try_wait().expect("wait") {
            panic!("the control plane stopped at start: {status:?}");
        }
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "the control plane listens on the expanded schema"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    newer_migration(
        &pool,
        latest + 2,
        &format!("contract after {} drop the old column", latest + 1),
    )
    .await;
    let deadline =
        Instant::now() + apelora_persistence::schema::WATCH_EVERY * 2 + Duration::from_secs(30);
    let status = loop {
        if let Some(status) = child.try_wait().expect("wait") {
            break status;
        }
        if Instant::now() > deadline {
            child.kill().expect("kill");
            panic!("the control plane did not stop on a schema it cannot use");
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    assert_eq!(status.code(), Some(1), "{status:?}");
    let mut out = String::new();
    child
        .stdout
        .take()
        .expect("stdout")
        .read_to_string(&mut out)
        .expect("log");
    assert!(
        out.contains("only add to it") && out.contains(&(latest + 1).to_string()),
        "the start notes the newer schema: {out}"
    );
    assert!(
        out.contains("control plane stopped: the database's schema changed")
            && out.contains(&format!("Of those, {} may change", latest + 2)),
        "{out}"
    );
}
