// SPDX-License-Identifier: AGPL-3.0-only
//! The audit trail's chain of digests (ADR 0031).
//!
//! [`seal`] adds a seal over the entries since the last one: SHA-256 over the previous seal's
//! digest and each entry in turn. [`verify`] computes the chain again and names the first seal
//! that no longer matches. Triggers and rights already keep the services from changing an entry;
//! the chain shows what somebody with more rights than the services did.
//!
//! **What it cannot show by itself:** whoever can write the database as its owner can also
//! compute a new chain. So each seal is a message in the outbox too, which the relay writes to
//! the worker's log. Compare with a copy of that log kept elsewhere ([`verify`]'s `expect`).
//!
//! **Only settled entries are sealed.** An entry's id is taken before its transaction commits, so
//! a lower id can appear after a higher one. A pass remembers the newest id and the transactions
//! running then ([`Settling`]), and a later pass seals up to that id once they have all ended.

use serde_json::json;
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use time::OffsetDateTime;

use crate::{Result, StoreError};

/// The topic of the message each seal writes.
pub const TOPIC: &str = "audit.sealed";
/// Most entries one seal covers, so a pass over an old trail stays in short transactions.
pub const MAX_EVENTS: i64 = 5_000;
/// What the first seal's digest starts from. Names the format: a change to [`ENTRY`] needs a
/// new one and a way to read both.
const START: &str = "apelora-audit-seal/1";

/// One entry as the text the digest covers. Every column is named, so a column a later release
/// adds changes nothing here. jsonb puts keys in one order and escapes line ends.
const ENTRY: &str =
    "jsonb_build_array(id, (extract(epoch FROM at) * 1000000)::bigint, actor, actor_type,
        actor_name, action, target, outcome, scope, detail)::text";

/// One link of the chain.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct Seal {
    pub id: i64,
    pub last_event: i64,
    pub events: i64,
    pub digest: String,
    pub sealed_at: OffsetDateTime,
}

/// Where the trail stood at an earlier pass.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settling {
    newest: i64,
    /// The first transaction id that had not begun then.
    horizon: String,
}

/// The newest entry now, to be sealed by a later pass.
pub async fn settling(pool: &PgPool) -> Result<Settling> {
    // The id first: whoever took a lower one had begun by then, so the horizon covers them.
    let newest = sqlx::query_scalar("SELECT coalesce(max(id), 0) FROM audit_events")
        .fetch_one(pool)
        .await?;
    let horizon = sqlx::query_scalar("SELECT pg_snapshot_xmax(pg_current_snapshot())::text")
        .fetch_one(pool)
        .await?;
    Ok(Settling { newest, horizon })
}

async fn newest_seal(db: impl sqlx::PgExecutor<'_>) -> Result<Option<Seal>> {
    Ok(sqlx::query_as(
        "SELECT id, last_event, events, digest, sealed_at FROM audit_seals ORDER BY id DESC LIMIT 1",
    )
    .fetch_optional(db)
    .await?)
}

/// Adds one seal over the settled entries after the last seal, at most [`MAX_EVENTS`]. `None`:
/// nothing to seal yet, or another worker is sealing.
pub async fn seal(pool: &PgPool, settled: &Settling) -> Result<Option<Seal>> {
    let mut tx = pool.begin().await?;
    let ready: bool = sqlx::query_scalar(
        "SELECT pg_snapshot_xmin(pg_current_snapshot()) >= $1::text::xid8
            AND pg_try_advisory_xact_lock(hashtext('apelora-audit-seal'))",
    )
    .bind(&settled.horizon)
    .fetch_one(&mut *tx)
    .await?;
    if !ready {
        return Ok(None);
    }
    let last = newest_seal(&mut *tx).await?;
    let (id, after, previous) = match &last {
        Some(s) => (s.id + 1, s.last_event, s.digest.as_str()),
        None => (1, 0, START),
    };
    let rows: Vec<(i64, String)> = sqlx::query_as(&format!(
        "SELECT id, {ENTRY} FROM audit_events WHERE id > $1 AND id <= $2 ORDER BY id LIMIT $3"
    ))
    .bind(after)
    .bind(settled.newest)
    .bind(MAX_EVENTS)
    .fetch_all(&mut *tx)
    .await?;
    let Some((last_event, _)) = rows.last() else {
        return Ok(None);
    };
    let mut hash = start(previous);
    for (_, entry) in &rows {
        add(&mut hash, entry);
    }
    let sealed: Seal = sqlx::query_as(
        "INSERT INTO audit_seals (id, last_event, events, digest) VALUES ($1, $2, $3, $4)
         RETURNING id, last_event, events, digest, sealed_at",
    )
    .bind(id)
    .bind(last_event)
    .bind(rows.len() as i64)
    .bind(finish(hash))
    .fetch_one(&mut *tx)
    .await?;
    crate::outbox::enqueue(
        &mut *tx,
        TOPIC,
        &json!({ "seal": sealed.id, "lastEvent": sealed.last_event, "events": sealed.events, "digest": sealed.digest }),
    )
    .await?;
    tx.commit().await?;
    Ok(Some(sealed))
}

fn start(previous: &str) -> Sha256 {
    let mut hash = Sha256::new();
    add(&mut hash, previous);
    hash
}

fn add(hash: &mut Sha256, line: &str) {
    hash.update(line.as_bytes());
    hash.update(b"\n");
}

fn finish(hash: Sha256) -> String {
    hash.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// What [`verify`] found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verified {
    pub seals: i64,
    /// Entries the matching seals cover.
    pub events: i64,
    /// Newer entries that no seal covers yet.
    pub unsealed: i64,
    pub newest: Option<Seal>,
    /// The first thing that does not match, in a sentence; `None` when everything does.
    pub problem: Option<String>,
}

/// Computes the whole chain again. `expect` is a seal's number and digest from a copy kept
/// outside this database.
pub async fn verify(pool: &PgPool, expect: Option<(i64, &str)>) -> Result<Verified> {
    let mut out = Verified {
        seals: 0,
        events: 0,
        unsealed: 0,
        newest: None,
        problem: None,
    };
    let mut after = 0;
    let mut previous = START.to_owned();
    // The alert's record remembers how long the chain was: the newest seals may be gone.
    let known: Option<i64> = sqlx::query_scalar("SELECT seals FROM audit_seal_check")
        .fetch_optional(pool)
        .await?;
    loop {
        let next: Option<Seal> = sqlx::query_as(
            "SELECT id, last_event, events, digest, sealed_at FROM audit_seals WHERE id > $1 ORDER BY id LIMIT 1",
        )
        .bind(out.seals)
        .fetch_optional(pool)
        .await?;
        let Some(s) = next else { break };
        if s.id != out.seals + 1 {
            out.problem = Some(format!("seal {} is missing", out.seals + 1));
            return Ok(out);
        }
        // Read without the limit a seal has: entries slipped in make it longer, and only the
        // first one too many matters.
        let entries: Vec<String> = sqlx::query_scalar(&format!(
            "SELECT {ENTRY} FROM audit_events WHERE id > $1 AND id <= $2 ORDER BY id LIMIT $3"
        ))
        .bind(after)
        .bind(s.last_event)
        .bind(s.events + 1)
        .fetch_all(pool)
        .await?;
        let mut hash = start(&previous);
        for e in &entries {
            add(&mut hash, e);
        }
        let what = match (entries.len() as i64).cmp(&s.events) {
            std::cmp::Ordering::Less => Some("entries were removed"),
            std::cmp::Ordering::Greater => Some("entries were added"),
            std::cmp::Ordering::Equal if finish(hash) != s.digest => {
                Some("an entry or the seal was changed")
            }
            std::cmp::Ordering::Equal => None,
        };
        if let Some(what) = what {
            out.problem = Some(format!(
                "{what} among the audit entries {} to {}, after seal {} was made at {}",
                after + 1,
                s.last_event,
                s.id,
                s.sealed_at
                    .format(&time::format_description::well_known::Rfc3339)
                    .unwrap_or_default()
            ));
            return Ok(out);
        }
        if let Some((id, digest)) = expect
            && id == s.id
            && digest != s.digest
        {
            out.problem = Some(format!(
                "seal {id} is not the one in your copy: the chain was written again after that seal, or the database was restored to an earlier time"
            ));
            return Ok(out);
        }
        out.seals = s.id;
        out.events += s.events;
        after = s.last_event;
        previous.clone_from(&s.digest);
        out.newest = Some(s);
    }
    let needed = known.max(expect.map(|(id, _)| id)).unwrap_or(0);
    if out.seals < needed {
        out.problem = Some(format!(
            "the newest seals are gone: there are {}, and there were at least {needed}",
            out.seals
        ));
    }
    out.unsealed = sqlx::query_scalar("SELECT count(*) FROM audit_events WHERE id > $1")
        .bind(after)
        .fetch_one(pool)
        .await?;
    Ok(out)
}

/// The last check of the chain, for the alert.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct Check {
    pub checked_at: OffsetDateTime,
    pub problem: Option<String>,
}

pub async fn last_check(pool: &PgPool) -> Result<Option<Check>> {
    Ok(
        sqlx::query_as("SELECT checked_at, problem FROM audit_seal_check")
            .fetch_optional(pool)
            .await?,
    )
}

/// Records a check. The number of seals never goes down, so a chain that got shorter stays a
/// problem.
pub async fn record_check(pool: &PgPool, v: &Verified) -> Result<()> {
    let done = sqlx::query(
        "INSERT INTO audit_seal_check (checked_at, seals, events, problem) VALUES (now(), $1, $2, $3)
         ON CONFLICT (one) DO UPDATE SET checked_at = excluded.checked_at, events = excluded.events,
             seals = greatest(audit_seal_check.seals, excluded.seals), problem = excluded.problem",
    )
    .bind(v.seals)
    .bind(v.events)
    .bind(&v.problem)
    .execute(pool)
    .await?;
    if done.rows_affected() == 1 {
        Ok(())
    } else {
        Err(StoreError::Conflict(
            "the audit check was not recorded".into(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn event(pool: &PgPool, target: &str) {
        crate::audit(
            pool,
            "user:t",
            "test.run",
            target,
            &json!({"b": 1, "a": "x\ny"}),
        )
        .await
        .expect("audit");
    }

    async fn sealed(pool: &PgPool) -> Option<Seal> {
        let s = settling(pool).await.expect("settling");
        // Other tests' transactions, in other databases of this server, end soon.
        for _ in 0..200 {
            if let Some(done) = seal(pool, &s).await.expect("seal") {
                return Some(done);
            }
            let xmin: bool = sqlx::query_scalar(
                "SELECT pg_snapshot_xmin(pg_current_snapshot()) >= $1::text::xid8",
            )
            .bind(&s.horizon)
            .fetch_one(pool)
            .await
            .expect("xmin");
            if xmin {
                return seal(pool, &s).await.expect("seal");
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        panic!("the entries never settled");
    }

    /// Three seals: entries 1 and 2, 3 and 4, 5.
    async fn chain(pool: &PgPool) -> Vec<Seal> {
        let mut seals = Vec::new();
        for targets in [&["a", "b"][..], &["c", "d"], &["e"]] {
            for t in targets {
                event(pool, t).await;
            }
            seals.push(sealed(pool).await.expect("a seal"));
        }
        assert_eq!(sealed(pool).await, None, "nothing new");
        seals
    }

    /// What somebody with the owner's rights can do and the services cannot.
    async fn tamper(pool: &PgPool, table: &str, sql: &str) {
        for s in [
            format!("ALTER TABLE {table} DISABLE TRIGGER USER"),
            sql.to_owned(),
            format!("ALTER TABLE {table} ENABLE TRIGGER USER"),
        ] {
            sqlx::query(&s).execute(pool).await.expect(&s);
        }
    }

    async fn problem(pool: &PgPool) -> String {
        verify(pool, None)
            .await
            .expect("verify")
            .problem
            .expect("a problem")
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    async fn an_untouched_trail_verifies_and_each_seal_is_a_message(pool: PgPool) {
        let empty = verify(&pool, None).await.expect("verify");
        assert_eq!((empty.seals, empty.problem), (0, None));
        let seals = chain(&pool).await;
        assert_eq!(
            seals.iter().map(|s| s.events).collect::<Vec<_>>(),
            [2, 2, 1]
        );
        event(&pool, "f").await;
        let v = verify(&pool, None).await.expect("verify");
        assert_eq!((v.seals, v.events, v.unsealed), (3, 5, 1));
        assert_eq!(v.problem, None);
        let told: Vec<String> = sqlx::query_scalar(
            "SELECT payload ->> 'digest' FROM outbox WHERE topic = $1 ORDER BY id",
        )
        .bind(TOPIC)
        .fetch_all(&pool)
        .await
        .expect("outbox");
        assert_eq!(
            told,
            seals.iter().map(|s| s.digest.clone()).collect::<Vec<_>>()
        );
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    async fn a_changed_entry_is_found(pool: PgPool) {
        chain(&pool).await;
        tamper(
            &pool,
            "audit_events",
            "UPDATE audit_events SET actor = 'user:other' WHERE target = 'c'",
        )
        .await;
        assert!(problem(&pool).await.starts_with(
            "an entry or the seal was changed among the audit entries 3 to 4, after seal 2"
        ));
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    async fn a_removed_entry_is_found(pool: PgPool) {
        chain(&pool).await;
        tamper(
            &pool,
            "audit_events",
            "DELETE FROM audit_events WHERE target = 'b'",
        )
        .await;
        assert!(problem(&pool).await.starts_with("entries were removed"));
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    async fn an_entry_slipped_in_is_found(pool: PgPool) {
        // An id that no entry has, as a rolled back transaction leaves.
        event(&pool, "a").await;
        sqlx::query("SELECT nextval('audit_events_id_seq')")
            .execute(&pool)
            .await
            .expect("gap");
        event(&pool, "b").await;
        sealed(&pool).await.expect("a seal");
        assert_eq!(
            verify(&pool, None).await.expect("verify").problem,
            None,
            "a gap is no problem"
        );
        sqlx::query("INSERT INTO audit_events (id, actor, action, target) VALUES (2, 'user:x', 'test.run', 'late')")
            .execute(&pool)
            .await
            .expect("slip in");
        assert!(problem(&pool).await.starts_with("entries were added"));
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    async fn a_chain_that_lost_seals_or_was_written_again_is_found(pool: PgPool) {
        let seals = chain(&pool).await;
        let v = verify(&pool, None).await.expect("verify");
        record_check(&pool, &v).await.expect("record");
        assert_eq!(
            last_check(&pool).await.expect("read").expect("row").problem,
            None
        );

        tamper(&pool, "audit_seals", "DELETE FROM audit_seals WHERE id = 3").await;
        let v = verify(&pool, None).await.expect("verify");
        assert_eq!(
            v.problem.as_deref(),
            Some("the newest seals are gone: there are 2, and there were at least 3")
        );
        record_check(&pool, &v).await.expect("record");
        assert!(
            problem(&pool).await.contains("at least 3"),
            "a check does not forget it"
        );
        tamper(&pool, "audit_seals", "DELETE FROM audit_seals WHERE id = 1").await;
        assert_eq!(problem(&pool).await, "seal 1 is missing");

        // Everything written again by somebody who can: only a copy kept elsewhere shows it.
        tamper(&pool, "audit_seals", "DELETE FROM audit_seals").await;
        tamper(
            &pool,
            "audit_events",
            "UPDATE audit_events SET actor = 'user:other' WHERE target = 'a'",
        )
        .await;
        for _ in 0..3 {
            event(&pool, "more").await;
            sealed(&pool).await.expect("a seal");
        }
        assert_eq!(verify(&pool, None).await.expect("verify").problem, None);
        let first = &seals[0];
        let v = verify(&pool, Some((first.id, &first.digest)))
            .await
            .expect("verify");
        assert!(
            v.problem
                .expect("found")
                .starts_with("seal 1 is not the one in your copy")
        );
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    async fn an_entry_whose_transaction_still_runs_holds_the_seal_back(pool: PgPool) {
        let mut slow = pool.begin().await.expect("begin");
        sqlx::query("INSERT INTO audit_events (actor, action, target) VALUES ('user:slow', 'test.run', 'slow')")
            .execute(&mut *slow)
            .await
            .expect("slow");
        event(&pool, "quick").await;
        let s = settling(&pool).await.expect("settling");
        assert_eq!(
            seal(&pool, &s).await.expect("seal"),
            None,
            "a lower id may still appear"
        );
        slow.commit().await.expect("commit");
        assert_eq!(sealed(&pool).await.expect("a seal").events, 2);
        assert_eq!(verify(&pool, None).await.expect("verify").problem, None);
    }
}
