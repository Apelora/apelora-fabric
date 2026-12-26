// SPDX-License-Identifier: AGPL-3.0-only
//! `DATABASE_URL` with a first server and its standby, against two real PostgreSQL 18 servers
//! with streaming replication (`apelora_persistence::servers`). Ignored by default because it
//! needs docker:
//!
//! ```sh
//! cargo test -p apelora-persistence --test postgres_standby -- --ignored
//! ```

use std::process::Command;
use std::time::Duration;

use apelora_persistence::servers::Database;
use sqlx::Connection as _;

const PASSWORD: &str = "standby-test-only";

fn docker(args: &[&str]) -> String {
    let out = Command::new("docker").args(args).output().expect("docker");
    assert!(
        out.status.success(),
        "docker {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

/// Two containers on a network of their own, removed on drop.
struct Pair {
    name: String,
}

impl Drop for Pair {
    fn drop(&mut self) {
        let (first, standby) = (self.first(), self.standby());
        let _ = Command::new("docker")
            .args(["rm", "-fv", &first, &standby])
            .output();
        let _ = Command::new("docker")
            .args(["network", "rm", &self.name])
            .output();
    }
}

impl Pair {
    fn first(&self) -> String {
        format!("{}-1", self.name)
    }

    fn standby(&self) -> String {
        format!("{}-2", self.name)
    }

    fn start() -> Self {
        let pair = Pair {
            name: format!("apelora-standby-{}", uuid::Uuid::new_v4().simple()),
        };
        docker(&["network", "create", &pair.name]);
        let password = format!("POSTGRES_PASSWORD={PASSWORD}");
        docker(&[
            "run",
            "-d",
            "--name",
            &pair.first(),
            "--network",
            &pair.name,
            "-e",
            &password,
            "-p",
            "127.0.0.1::5432",
            "postgres:18-alpine",
        ]);
        wait_ready(&pair.first());
        sql(
            &pair.first(),
            &format!("CREATE ROLE service LOGIN PASSWORD '{PASSWORD}'"),
        );
        docker(&[
            "exec",
            &pair.first(),
            "sh",
            "-c",
            "echo 'host replication postgres all scram-sha-256' >> \"$PGDATA/pg_hba.conf\"",
        ]);
        sql(&pair.first(), "SELECT pg_reload_conf()");
        let copy = format!(
            "export PGPASSWORD={PASSWORD}; mkdir -p \"$PGDATA\"; chown postgres \"$PGDATA\"; chmod 700 \"$PGDATA\"; \
             gosu postgres pg_basebackup -h {} -U postgres -D \"$PGDATA\" -R -X stream && exec gosu postgres postgres",
            pair.first()
        );
        docker(&[
            "run",
            "-d",
            "--name",
            &pair.standby(),
            "--network",
            &pair.name,
            "-p",
            "127.0.0.1::5432",
            "postgres:18-alpine",
            "sh",
            "-c",
            &copy,
        ]);
        wait_ready(&pair.standby());
        pair
    }

    /// The URL with the standby named first, so that the order alone does not decide. As the
    /// services' role: it has no special rights.
    fn url(&self) -> String {
        format!(
            "postgres://service:{PASSWORD}@127.0.0.1:{},127.0.0.1:{}/postgres",
            port(&self.standby()),
            port(&self.first())
        )
    }
}

fn wait_ready(container: &str) {
    for _ in 0..120 {
        // Over TCP: while the image sets itself up, the server answers on its socket only.
        let ok = Command::new("docker")
            .args([
                "exec",
                container,
                "pg_isready",
                "-q",
                "-h",
                "127.0.0.1",
                "-U",
                "postgres",
            ])
            .status()
            .is_ok_and(|s| s.success());
        if ok {
            return;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    let logs = Command::new("docker")
        .args(["logs", container])
        .output()
        .expect("docker");
    panic!(
        "{container} did not start: {}",
        String::from_utf8_lossy(&logs.stderr)
    );
}

fn sql(container: &str, statement: &str) -> String {
    docker(&[
        "exec", container, "psql", "-U", "postgres", "-Atc", statement,
    ])
}

fn port(container: &str) -> String {
    let at = docker(&["port", container, "5432/tcp"]);
    at.rsplit(':').next().expect("port").to_owned()
}

async fn writes(database: &Database, wait: Duration) -> (u16, Option<String>) {
    let chosen = database.choose(wait).await.expect("a server");
    let options = database.options(&chosen);
    let mut c = sqlx::PgConnection::connect_with(&options)
        .await
        .expect("connect");
    let standby: bool = sqlx::query_scalar("SELECT pg_is_in_recovery()")
        .fetch_one(&mut c)
        .await
        .expect("asked");
    assert!(!standby, "a standby was chosen");
    (options.get_port(), chosen.notice)
}

#[tokio::test]
#[ignore = "needs docker"]
async fn the_services_follow_a_promoted_standby_and_not_the_old_server() {
    let pair = Pair::start();
    let second = Duration::from_secs(1);
    let database = Database::read(&pair.url(), |_| None).expect("url");
    let (first, standby): (u16, u16) = (
        port(&pair.first()).parse().expect("port"),
        port(&pair.standby()).parse().expect("port"),
    );
    assert_eq!(writes(&database, second).await, (first, None));

    let chosen = database.choose(second).await.expect("first");
    let watching = {
        let (database, chosen) = (database.clone(), chosen.clone());
        tokio::spawn(async move { database.taken_over(&chosen).await })
    };

    // The first server is lost. Until somebody promotes the standby, nothing takes changes.
    docker(&["kill", &pair.first()]);
    let e = database.choose(second).await.expect_err("only a standby");
    assert!(e.contains("is a standby") && !e.contains(PASSWORD), "{e}");
    assert!(!watching.is_finished());

    sql(&pair.standby(), "SELECT pg_promote()");
    let why = tokio::time::timeout(Duration::from_secs(20), watching)
        .await
        .expect("noticed")
        .expect("task");
    assert!(why.contains(&format!("{standby} has taken over")), "{why}");
    assert_eq!(writes(&database, second).await, (standby, None));

    // The old server comes back and takes changes too: it is not used, and the log says so.
    // (Docker gives it another port, so the URL is read again.)
    docker(&["start", &pair.first()]);
    wait_ready(&pair.first());
    let database = Database::read(&pair.url(), |_| None).expect("url");
    let (used, notice) = writes(&database, second).await;
    assert_eq!(used, port(&pair.standby()).parse::<u16>().expect("port"));
    let notice = notice.expect("two servers take changes");
    assert!(notice.contains("stop 127.0.0.1:"), "{notice}");
}
