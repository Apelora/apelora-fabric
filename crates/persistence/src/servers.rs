// SPDX-License-Identifier: AGPL-3.0-only
//! Which PostgreSQL server the services use when `DATABASE_URL` names more than one: a first
//! server and its standby (design `docs/design/database-standby.md`).
//!
//! `postgres://user:pw@db-1:5432,db-2:5432/apelora?…` is PostgreSQL's own form for several
//! servers, so `psql` and `pg_dump` read the same URL. The driver takes one server. So Apelora
//! asks every server whether it takes changes (it is not in recovery), and connects to that one.
//! A promotion raises the timeline: of two servers that both take changes, the one with the
//! higher timeline was promoted last, and the other is an old first server that nobody stopped.
//!
//! While a service runs, [`Database::taken_over`] keeps asking. Once another server has taken
//! over, the service exits, and systemd starts it again on the new one. It does not point its
//! pool at the new server, because the driver has no time limit of its own: a connection that
//! was busy when its server vanished keeps its place in the pool until TCP gives up, which takes
//! many minutes. Everything a service needs to go on is in the database.

use std::time::Duration;

use sqlx::postgres::{PgConnectOptions, PgConnection};
use sqlx::{Connection as _, Row as _};

use crate::transport;

/// How long one server has to answer.
const ANSWER: Duration = Duration::from_secs(3);
/// How often a running service asks the servers: normally, and once its own does not answer.
const CALM: Duration = Duration::from_secs(5);
const WORRIED: Duration = Duration::from_secs(1);

/// The servers `DATABASE_URL` names, each allowed by the transport policy.
#[derive(Clone)]
pub struct Database {
    servers: Vec<Server>,
}

#[derive(Clone)]
struct Server {
    /// `host:port`, for logs.
    name: String,
    options: PgConnectOptions,
    warning: Option<String>,
}

/// The server a service connected to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chosen {
    index: usize,
    /// What it said when it was asked; `None` with a single server, which is not asked.
    said: Option<State>,
    /// Something the administrator must put right, to log at start.
    pub notice: Option<String>,
}

/// What a server says about itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct State {
    /// The same for a server and its standbys, different for unrelated databases.
    system: i64,
    /// The timeline it writes; `None` while it is a standby.
    writes: Option<i64>,
}

impl Database {
    /// Reads `DATABASE_URL` and checks each server against the transport policy
    /// ([`transport::transport`]). An error never contains the URL: it holds a password.
    pub fn read(url: &str, get: impl Fn(&str) -> Option<String>) -> Result<Self, String> {
        let servers = one_url_each(url)?
            .into_iter()
            .map(|url| {
                let warning = transport::transport(&url, &get)?.warning();
                let options = transport::options(&url, &get)?;
                Ok(Server {
                    name: format!("{}:{}", options.get_host(), options.get_port()),
                    options,
                    warning,
                })
            })
            .collect::<Result<Vec<_>, String>>()?;
        Ok(Self { servers })
    }

    /// What to log at start about connections that are not verified.
    pub fn warnings(&self) -> impl Iterator<Item = &str> {
        self.servers.iter().filter_map(|s| s.warning.as_deref())
    }

    /// The server to connect to. With one server, that one. With several, the one that takes
    /// changes; while none does, asks again until `wait` is over.
    pub async fn choose(&self, wait: Duration) -> Result<Chosen, String> {
        if self.servers.len() == 1 {
            return Ok(Chosen {
                index: 0,
                said: None,
                notice: None,
            });
        }
        let until = tokio::time::Instant::now() + wait;
        loop {
            let said = self.ask().await;
            let states: Vec<_> = said.iter().map(|s| s.as_ref().ok().copied()).collect();
            if let Some((a, b)) = unrelated(&states) {
                return Err(format!(
                    "DATABASE_URL names {} and {}, which are not a server and its standby: they hold different databases",
                    self.servers[a].name, self.servers[b].name
                ));
            }
            if let Some(index) = newest_writer(&states) {
                return Ok(Chosen {
                    index,
                    said: states[index],
                    notice: self.second_writer(&states, index),
                });
            }
            if tokio::time::Instant::now() >= until {
                let each = self.servers.iter().zip(&said).map(|(s, said)| match said {
                    Ok(_) => format!("{} is a standby", s.name),
                    Err(e) => format!("{}: {e}", s.name),
                });
                return Err(format!(
                    "no server in DATABASE_URL takes changes ({})",
                    each.collect::<Vec<_>>().join("; ")
                ));
            }
            tokio::time::sleep(WORRIED).await;
        }
    }

    /// How to connect to the chosen server.
    pub fn options(&self, chosen: &Chosen) -> PgConnectOptions {
        self.servers[chosen.index].options.clone()
    }

    /// Resolves, saying which, once another server has taken over from the chosen one. Never
    /// with a single server.
    pub async fn taken_over(&self, chosen: &Chosen) -> String {
        let Some(State {
            system,
            writes: Some(timeline),
        }) = chosen.said
        else {
            return std::future::pending().await;
        };
        let mut every = CALM;
        loop {
            tokio::time::sleep(every).await;
            let states: Vec<_> = self
                .ask()
                .await
                .into_iter()
                // A server that now holds something else is not a successor.
                .map(|s| s.ok().filter(|s| s.system == system))
                .collect();
            let ours = states[chosen.index].is_some_and(|s| s.writes.is_some());
            every = if ours { CALM } else { WORRIED };
            if let Some(index) = newest_writer(&states)
                && index != chosen.index
                && states[index].is_some_and(|s| s.writes > Some(timeline))
            {
                return format!(
                    "{} has taken over from {}",
                    self.servers[index].name, self.servers[chosen.index].name
                );
            }
        }
    }

    /// A second server that takes changes besides the `used` one.
    fn second_writer(&self, states: &[Option<State>], used: usize) -> Option<String> {
        let other = states
            .iter()
            .enumerate()
            .position(|(i, s)| i != used && s.is_some_and(|s| s.writes.is_some()))?;
        Some(format!(
            "two database servers take changes: {} is used, stop {}",
            self.servers[used].name, self.servers[other].name
        ))
    }

    /// Every server's answer, asked at the same time.
    async fn ask(&self) -> Vec<Result<State, String>> {
        let asked: Vec<_> = self
            .servers
            .iter()
            .map(|s| tokio::spawn(state(s.options.clone())))
            .collect();
        let mut said = Vec::with_capacity(asked.len());
        for a in asked {
            said.push(a.await.unwrap_or_else(|e| Err(e.to_string())));
        }
        said
    }
}

async fn state(options: PgConnectOptions) -> Result<State, String> {
    let ask = async {
        let mut c = PgConnection::connect_with(&options).await?;
        // The first eight digits of a log file's name are the timeline. A standby writes none.
        let row = sqlx::query(
            "SELECT (SELECT system_identifier FROM pg_control_system()) AS system,
                    CASE WHEN pg_is_in_recovery() THEN NULL
                         ELSE ('x' || lpad(left(pg_walfile_name(pg_current_wal_lsn()), 8), 16, '0'))::bit(64)::bigint
                    END AS writes",
        )
        .fetch_one(&mut c)
        .await?;
        let state = State {
            system: row.try_get("system")?,
            writes: row.try_get("writes")?,
        };
        let _ = c.close().await;
        Ok::<_, sqlx::Error>(state)
    };
    match tokio::time::timeout(ANSWER, ask).await {
        Ok(r) => r.map_err(|e| e.to_string()),
        Err(_) => Err(format!("no answer within {} s", ANSWER.as_secs())),
    }
}

/// The server that takes changes; of several, the one promoted last, then the one named first.
fn newest_writer(states: &[Option<State>]) -> Option<usize> {
    let timeline = |s: &Option<State>| s.and_then(|s| s.writes);
    let newest = states.iter().filter_map(timeline).max()?;
    states.iter().position(|s| timeline(s) == Some(newest))
}

/// Two servers that answered and hold different databases.
fn unrelated(states: &[Option<State>]) -> Option<(usize, usize)> {
    let mut known = states
        .iter()
        .enumerate()
        .filter_map(|(i, s)| s.map(|s| (i, s.system)));
    let (first, system) = known.next()?;
    known.find(|(_, s)| *s != system).map(|(i, _)| (first, i))
}

/// The URL of each server named in `url`: everything else in it is common to all.
fn one_url_each(url: &str) -> Result<Vec<String>, String> {
    let Some((scheme, rest)) = url.split_once("://") else {
        return Ok(vec![url.to_owned()]);
    };
    let (authority, tail) = rest.split_at(rest.find(['/', '?', '#']).unwrap_or(rest.len()));
    let (user, hosts) = match authority.rfind('@') {
        Some(at) => authority.split_at(at + 1),
        None => ("", authority),
    };
    if !hosts.contains(',') {
        return Ok(vec![url.to_owned()]);
    }
    hosts
        .split(',')
        .map(|host| {
            let host = host.trim();
            if host.is_empty() {
                return Err(
                    "DATABASE_URL has an empty server name: write host1:5432,host2:5432".to_owned(),
                );
            }
            Ok(format!("{scheme}://{user}{host}{tail}"))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server(system: i64, writes: Option<i64>) -> Option<State> {
        Some(State { system, writes })
    }

    #[test]
    fn a_url_names_one_server_or_several() {
        for one in [
            "postgres://a:pw@db.internal:5432/apelora?sslmode=verify-full",
            "postgres://a:p,w@db.internal/apelora",
            "postgres://a@%2Fvar%2Frun%2Fpostgresql/apelora",
            "postgres:///apelora?host=/var/run/postgresql",
        ] {
            assert_eq!(one_url_each(one), Ok(vec![one.to_owned()]));
        }
        assert_eq!(
            one_url_each("postgres://a:p,w@db-1:5432,[fd00::2]:5433/apelora?sslmode=verify-full"),
            Ok(vec![
                "postgres://a:p,w@db-1:5432/apelora?sslmode=verify-full".to_owned(),
                "postgres://a:p,w@[fd00::2]:5433/apelora?sslmode=verify-full".to_owned(),
            ])
        );
        let e = one_url_each("postgres://a:secret@db-1,,db-2/apelora").expect_err("empty");
        assert!(!e.contains("secret"), "{e}");
    }

    #[test]
    fn every_server_must_pass_the_transport_policy() {
        let read = |url: &str| Database::read(url, |_| None).map(|d| d.servers.len());
        assert_eq!(
            read("postgres://a:pw@db-1,db-2/apelora?sslmode=verify-full"),
            Ok(2)
        );
        // The first is on this host, the second is not.
        let e = read("postgres://a:pw@127.0.0.1,db-2/apelora").expect_err("plain text");
        assert!(e.contains("db-2") && !e.contains("pw@"), "{e}");
    }

    #[test]
    fn the_server_promoted_last_is_used() {
        assert_eq!(newest_writer(&[None, None]), None);
        assert_eq!(newest_writer(&[None, server(1, None)]), None);
        assert_eq!(
            newest_writer(&[server(1, None), server(1, Some(1))]),
            Some(1)
        );
        // An old first server that nobody stopped.
        assert_eq!(
            newest_writer(&[server(1, Some(1)), server(1, Some(2))]),
            Some(1)
        );
        assert_eq!(
            newest_writer(&[server(1, Some(3)), server(1, Some(3))]),
            Some(0)
        );
    }

    #[test]
    fn unrelated_servers_are_noticed() {
        assert_eq!(
            unrelated(&[server(7, Some(1)), None, server(7, None)]),
            None
        );
        assert_eq!(
            unrelated(&[None, server(7, Some(1)), server(8, Some(1))]),
            Some((1, 2))
        );
    }
}
