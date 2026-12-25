// SPDX-License-Identifier: AGPL-3.0-only
//! The expand-then-contract rule (ADR 0025), checked on every migration file in
//! `crates/persistence/migrations`: a migration after the baseline says in its name what it does
//! to earlier releases' programs, a contract names an earlier migration, and an expand does not
//! contain the statements that break a program built before it. The rule and how to stage a
//! change are in the rust-control-plane skill and `docs/development/SCHEMA-CHANGES.md`.

use super::MIGRATOR;
use super::schema::{Change, RULE_BASELINE};

/// Why a migration breaks the rule; empty when it keeps it.
fn violations(version: i64, description: &str, sql: &str, versions: &[i64]) -> Vec<String> {
    if version <= RULE_BASELINE {
        return Vec::new();
    }
    let name = format!("migration {version} ({description})");
    match Change::of(description) {
        None => vec![format!(
            "{name}: its file name must say what it does to earlier releases: {version:04}_expand_<what>.sql when it only adds, or {version:04}_contract_after_<m>_<what>.sql when it removes or narrows what programs built with migration m or later no longer use (ADR 0025)"
        )],
        Some(Change::Contract { after }) if after > version || !versions.contains(&after) => {
            vec![format!(
                "{name}: `contract after {after}` must name this migration or an earlier one that exists: the first migration whose release no longer uses what this one removes"
            )]
        }
        Some(Change::Contract { .. }) => Vec::new(),
        Some(Change::Expand) => breaking_statements(sql)
            .into_iter()
            .map(|why| {
                format!(
                    "{name}: an expand migration must not {why}; a program built before it would fail. Stage the change: expand now, contract in a later release (docs/development/SCHEMA-CHANGES.md)"
                )
            })
            .collect(),
    }
}

/// The statements in `sql` that break a program built before it, in words. Comments are
/// ignored; the check reads keywords, so it errs towards reporting.
fn breaking_statements(sql: &str) -> Vec<&'static str> {
    let text: String = sql
        .lines()
        .map(|l| l.split("--").next().unwrap_or(""))
        .collect::<Vec<_>>()
        .join(" ")
        .to_uppercase();
    let mut found = Vec::new();
    for statement in text.split(';') {
        let words: Vec<&str> = statement.split_whitespace().collect();
        let has = |seq: &[&str]| words.windows(seq.len()).any(|w| w == seq);
        // `CREATE TRIGGER … BEFORE TRUNCATE ON …` names the event; it empties nothing.
        let trigger =
            words.first() == Some(&"CREATE") && words.iter().take(4).any(|w| *w == "TRIGGER");
        for (seq, why) in [
            (&["DROP", "TABLE"][..], "drop a table"),
            (&["DROP", "VIEW"][..], "drop a view"),
            (&["DROP", "MATERIALIZED", "VIEW"][..], "drop a view"),
            (&["DROP", "SEQUENCE"][..], "drop a sequence"),
            (&["DROP", "TYPE"][..], "drop a type"),
            (&["DROP", "SCHEMA"][..], "drop a schema"),
            (&["RENAME"][..], "rename anything"),
            (
                &["SET", "NOT", "NULL"][..],
                "make an existing column required",
            ),
            (&["TRUNCATE"][..], "empty a table"),
        ] {
            if trigger && seq == ["TRUNCATE"] {
                continue;
            }
            if has(seq) && !found.contains(&why) {
                found.push(why);
            }
        }
        // ALTER TABLE …: its clauses, separated by commas outside parentheses.
        if words.first() != Some(&"ALTER") || words.get(1) != Some(&"TABLE") {
            continue;
        }
        for clause in clauses(statement) {
            let c: Vec<&str> = clause.split_whitespace().collect();
            let at = |i: usize| c.get(i).copied().unwrap_or("");
            // The first clause starts with `ALTER TABLE [IF EXISTS] [ONLY] <name>`.
            let mut from = 0;
            if at(0) == "ALTER" && at(1) == "TABLE" {
                from = 2;
                if at(from) == "IF" {
                    from += 2;
                }
                if at(from) == "ONLY" {
                    from += 1;
                }
                from += 1;
            }
            let start = (from..c.len())
                .find(|i| matches!(c[*i], "ADD" | "DROP" | "ALTER"))
                .unwrap_or(c.len());
            let (verb, next) = (at(start), at(start + 1));
            let why = match verb {
                "DROP" if next != "CONSTRAINT" => Some("drop a column"),
                "ALTER" if c[start..].contains(&"TYPE") => Some("change a column's type"),
                "ADD"
                    if !matches!(
                        next,
                        "CONSTRAINT" | "PRIMARY" | "UNIQUE" | "CHECK" | "FOREIGN" | "EXCLUDE"
                    ) && clause.contains("NOT NULL")
                        && !clause.contains("DEFAULT") =>
                {
                    Some("add a required column without a default")
                }
                _ => None,
            };
            if let Some(why) = why
                && !found.contains(&why)
            {
                found.push(why);
            }
        }
    }
    found
}

/// The clauses of one statement, split at commas that are not inside parentheses.
fn clauses(statement: &str) -> Vec<String> {
    let (mut out, mut current, mut depth) = (Vec::new(), String::new(), 0_i32);
    for ch in statement.chars() {
        match ch {
            '(' => depth += 1,
            ')' => depth -= 1,
            ',' if depth == 0 => {
                out.push(std::mem::take(&mut current));
                continue;
            }
            _ => {}
        }
        current.push(ch);
    }
    out.push(current);
    out
}

#[test]
fn every_migration_keeps_the_expand_then_contract_rule() {
    let versions: Vec<i64> = MIGRATOR.iter().map(|m| m.version).collect();
    let broken: Vec<String> = MIGRATOR
        .iter()
        .filter(|m| !m.migration_type.is_down_migration())
        .flat_map(|m| violations(m.version, &m.description, &m.sql, &versions))
        .collect();
    assert!(broken.is_empty(), "{broken:#?}");
}

#[test]
fn a_migration_after_the_baseline_must_say_what_it_does_to_earlier_programs() {
    let next = RULE_BASELINE + 1;
    let versions = [RULE_BASELINE, next];
    assert!(violations(RULE_BASELINE, "token builtin roles", "", &versions).is_empty());
    for unnamed in [
        "job priority",
        "expand",
        "contract drop old column",
        "contract after x y",
    ] {
        let v = violations(next, unnamed, "", &versions);
        assert_eq!(v.len(), 1, "{unnamed}: {v:?}");
        assert!(v[0].contains("_expand_<what>.sql"), "{}", v[0]);
    }
    assert!(violations(next, "expand add job priority", "", &versions).is_empty());
    let own = format!("contract after {next} drop the old column");
    assert!(violations(next, &own, "", &versions).is_empty());
    let earlier = format!("contract after {RULE_BASELINE} drop the old column");
    assert!(violations(next, &earlier, "", &versions).is_empty());
    for after in [next + 1, 7_777] {
        let later = format!("contract after {after} drop the old column");
        let v = violations(next, &later, "", &versions);
        assert!(
            v.len() == 1 && v[0].contains(&format!("contract after {after}")),
            "{v:?}"
        );
    }
}

#[test]
fn an_expand_migration_may_only_add() {
    let adds = "-- A new table and a nullable column; dropping this table later is a contract.
        CREATE TABLE job_limits (kind TEXT PRIMARY KEY, max_running INT NOT NULL);
        ALTER TABLE jobs ADD COLUMN priority INT NOT NULL DEFAULT 0,
            ADD COLUMN note TEXT,
            ADD CONSTRAINT jobs_priority_range CHECK (priority BETWEEN 0 AND 9);
        ALTER TABLE jobs DROP CONSTRAINT IF EXISTS jobs_kind_check;
        ALTER TABLE jobs ALTER COLUMN note SET DEFAULT '';
        CREATE INDEX jobs_by_priority ON jobs (priority, created_at);
        CREATE TRIGGER job_limits_no_truncate BEFORE TRUNCATE ON job_limits
            FOR EACH STATEMENT EXECUTE FUNCTION job_limits_append_only();
        UPDATE jobs SET priority = 5 WHERE kind = 'instance.recover';";
    assert_eq!(breaking_statements(adds), Vec::<&str>::new());

    for (sql, why) in [
        ("DROP TABLE job_limits;", "drop a table"),
        ("drop view job_summary", "drop a view"),
        ("ALTER TABLE jobs DROP COLUMN note;", "drop a column"),
        ("ALTER TABLE jobs DROP note;", "drop a column"),
        (
            "ALTER TABLE jobs RENAME COLUMN note TO remark;",
            "rename anything",
        ),
        ("ALTER TABLE jobs RENAME TO work;", "rename anything"),
        (
            "ALTER TABLE jobs ALTER COLUMN priority TYPE BIGINT;",
            "change a column's type",
        ),
        (
            "ALTER TABLE jobs ALTER COLUMN priority SET DATA TYPE BIGINT;",
            "change a column's type",
        ),
        (
            "ALTER TABLE jobs ALTER COLUMN note SET NOT NULL;",
            "make an existing column required",
        ),
        (
            "ALTER TABLE jobs ADD COLUMN owner TEXT NOT NULL;",
            "add a required column without a default",
        ),
        (
            "ALTER TABLE jobs ADD owner TEXT NOT NULL, ADD COLUMN x INT;",
            "add a required column without a default",
        ),
        ("TRUNCATE jobs;", "empty a table"),
        (
            "CREATE TRIGGER t BEFORE TRUNCATE ON x EXECUTE FUNCTION f(); TRUNCATE x;",
            "empty a table",
        ),
        (
            "CREATE FUNCTION f() RETURNS void LANGUAGE sql AS $$ TRUNCATE jobs $$;",
            "empty a table",
        ),
    ] {
        assert_eq!(breaking_statements(sql), vec![why], "{sql}");
    }
    let next = RULE_BASELINE + 1;
    let v = violations(
        next,
        "expand drop the old column",
        "ALTER TABLE jobs DROP COLUMN note;",
        &[next],
    );
    assert!(
        v.len() == 1 && v[0].contains("must not drop a column"),
        "{v:?}"
    );
    // The same statement is what a contract is for.
    let contract = format!("contract after {next} drop the old column");
    assert!(
        violations(
            next,
            &contract,
            "ALTER TABLE jobs DROP COLUMN note;",
            &[next]
        )
        .is_empty()
    );
}
