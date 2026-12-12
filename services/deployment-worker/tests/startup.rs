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

/// The pool settings are read before the worker connects: a wrong one stops it at start with
/// the setting's name.
#[test]
fn a_wrong_pool_setting_stops_the_worker_before_it_connects() {
    for (name, value) in [
        ("APELORA_DATABASE_MAX_CONNECTIONS", "1001"),
        ("APELORA_DATABASE_STATEMENT_TIMEOUT_SECS", "-1"),
    ] {
        let mut c = Command::new(env!("CARGO_BIN_EXE_apelora-deployment-worker"));
        for (k, _) in std::env::vars() {
            if k.starts_with("APELORA_") || k == "RUST_LOG" {
                c.env_remove(k);
            }
        }
        let out = c
            .env("DATABASE_URL", "postgres://nobody:none@127.0.0.1:1/apelora")
            .env("APELORA_WORKER_METRICS_ADDR", "off")
            .env(name, value)
            .output()
            .expect("run the worker");
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        let stdout = String::from_utf8_lossy(&out.stdout);
        let line = stdout
            .lines()
            .find(|l| l.contains("startup refused"))
            .unwrap_or_else(|| panic!("no startup line in {stdout:?}"));
        assert!(line.contains(name), "{line}");
    }
}

/// systemd stops a service with SIGTERM: the worker stops claiming jobs, records itself as
/// stopped (the Health page shows it stopped, not lost) and exits 0.
#[cfg(unix)]
#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn sigterm_stops_the_worker_cleanly(pool: sqlx::PgPool) {
    use std::time::{Duration, Instant};

    let base = std::env::var("DATABASE_URL").expect("DATABASE_URL for database tests");
    let database = pool
        .connect_options()
        .get_database()
        .expect("the test database's name")
        .to_owned();
    let (prefix, _) = base.rsplit_once('/').expect("a database URL");
    let url = format!("{prefix}/{database}");
    let mut c = tokio::process::Command::new(env!("CARGO_BIN_EXE_apelora-deployment-worker"));
    for (k, _) in std::env::vars() {
        if k.starts_with("APELORA_") || k == "RUST_LOG" {
            c.env_remove(k);
        }
    }
    let mut child = c
        .env("DATABASE_URL", &url)
        .env("APELORA_WORKER_ID", "sigterm-test")
        .env("APELORA_WORKER_METRICS_ADDR", "off")
        .env("APELORA_LOG_FORMAT", "json")
        .stdout(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .expect("start the worker");
    let started = Instant::now();
    loop {
        let seen: Option<String> =
            sqlx::query_scalar("SELECT id FROM worker_heartbeats WHERE id = 'sigterm-test'")
                .fetch_optional(&pool)
                .await
                .expect("heartbeats");
        if seen.is_some() {
            break;
        }
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "the worker registered"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let pid = child.id().expect("pid").to_string();
    let sent = std::process::Command::new("kill")
        .args(["-TERM", &pid])
        .status()
        .expect("kill");
    assert!(sent.success());
    let status = tokio::time::timeout(Duration::from_secs(10), child.wait())
        .await
        .expect("stops within ten seconds")
        .expect("wait");
    assert_eq!(status.code(), Some(0), "{status:?}");
    let stopped: bool = sqlx::query_scalar(
        "SELECT stopped_at IS NOT NULL FROM worker_heartbeats WHERE id = 'sigterm-test'",
    )
    .fetch_one(&pool)
    .await
    .expect("row");
    assert!(stopped, "recorded as stopped");
}

/// A worker on a schema that a newer release only expanded runs and says so; once a newer
/// release removes what it uses, it stops as on SIGTERM (recorded as stopped) and exits 1, so
/// systemd starts it again and the start refuses the schema with the reason (ADR 0025).
#[cfg(unix)]
#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn a_worker_runs_on_an_expanded_schema_and_stops_when_a_newer_release_removes_what_it_uses(
    pool: sqlx::PgPool,
) {
    use std::time::{Duration, Instant};
    use tokio::io::AsyncReadExt;

    let latest = apelora_persistence::schema::latest();
    let newer = |version: i64, description: String| {
        let pool = pool.clone();
        async move {
            sqlx::query(
                "INSERT INTO _sqlx_migrations (version, description, success, checksum, execution_time)
                 VALUES ($1, $2, true, '\\x00', 0)",
            )
            .bind(version)
            .bind(description)
            .execute(&pool)
            .await
            .expect("a newer release's migration");
        }
    };
    newer(latest + 1, "expand add job priority".into()).await;

    let base = std::env::var("DATABASE_URL").expect("DATABASE_URL for database tests");
    let database = pool
        .connect_options()
        .get_database()
        .expect("the test database's name")
        .to_owned();
    let (prefix, _) = base.rsplit_once('/').expect("a database URL");
    let url = format!("{prefix}/{database}");
    let mut c = tokio::process::Command::new(env!("CARGO_BIN_EXE_apelora-deployment-worker"));
    for (k, _) in std::env::vars() {
        if k.starts_with("APELORA_") || k == "RUST_LOG" {
            c.env_remove(k);
        }
    }
    let mut child = c
        .env("DATABASE_URL", &url)
        .env("APELORA_WORKER_ID", "schema-test")
        .env("APELORA_WORKER_METRICS_ADDR", "off")
        .env("APELORA_DATABASE_MIGRATE_ON_START", "0")
        .stdout(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .expect("start the worker");
    let started = Instant::now();
    loop {
        let seen: Option<String> =
            sqlx::query_scalar("SELECT id FROM worker_heartbeats WHERE id = 'schema-test'")
                .fetch_optional(&pool)
                .await
                .expect("heartbeats");
        if seen.is_some() {
            break;
        }
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "the worker started on the expanded schema"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    newer(
        latest + 2,
        format!("contract after {} drop the old column", latest + 1),
    )
    .await;
    let status = tokio::time::timeout(
        apelora_persistence::schema::WATCH_EVERY * 2 + Duration::from_secs(10),
        child.wait(),
    )
    .await
    .expect("stops within two looks at the schema")
    .expect("wait");
    assert_eq!(status.code(), Some(1), "{status:?}");
    let mut out = String::new();
    child
        .stdout
        .take()
        .expect("stdout")
        .read_to_string(&mut out)
        .await
        .expect("log");
    assert!(
        out.contains("only add to it") && out.contains(&(latest + 1).to_string()),
        "the start notes the newer schema: {out}"
    );
    assert!(
        out.contains("worker stopped: the database's schema changed")
            && out.contains(&format!("Of those, {} may change", latest + 2)),
        "{out}"
    );
    let stopped: bool = sqlx::query_scalar(
        "SELECT stopped_at IS NOT NULL FROM worker_heartbeats WHERE id = 'schema-test'",
    )
    .fetch_one(&pool)
    .await
    .expect("row");
    assert!(stopped, "recorded as stopped, as on SIGTERM");
}

/// A wrong job slot setting (ADR 0026) stops the worker before it runs anything: it exits 1,
/// names the setting, and never registers a heartbeat.
#[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
async fn a_wrong_job_slot_setting_stops_the_worker_before_it_runs_anything(pool: sqlx::PgPool) {
    let base = std::env::var("DATABASE_URL").expect("DATABASE_URL for database tests");
    let database = pool
        .connect_options()
        .get_database()
        .expect("the test database's name")
        .to_owned();
    let (prefix, _) = base.rsplit_once('/').expect("a database URL");
    let url = format!("{prefix}/{database}");
    let mut c = tokio::process::Command::new(env!("CARGO_BIN_EXE_apelora-deployment-worker"));
    for (k, _) in std::env::vars() {
        if k.starts_with("APELORA_") || k == "RUST_LOG" {
            c.env_remove(k);
        }
    }
    let out = c
        .env("DATABASE_URL", &url)
        .env("APELORA_WORKER_ID", "slots-test")
        .env("APELORA_WORKER_METRICS_ADDR", "off")
        .env("APELORA_WORKER_JOBS", "0")
        .output()
        .await
        .expect("run the worker");
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("APELORA_WORKER_JOBS"), "{stdout}");
    let seen: Option<String> =
        sqlx::query_scalar("SELECT id FROM worker_heartbeats WHERE id = 'slots-test'")
            .fetch_optional(&pool)
            .await
            .expect("heartbeats");
    assert_eq!(seen, None, "nothing ran");
}
