// SPDX-License-Identifier: AGPL-3.0-only
//! The example collector's alert rules (`infra/observe/alerts.yml`) name only metrics and labels
//! that Apelora exposes, carry what a person needs (severity, summary, a runbook that exists), and
//! cover the conditions the built-in alerts cannot report themselves. CI does not run the
//! collector's own rule checker; this keeps the file from drifting from the registry.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

const RULES: &str = include_str!("../../../infra/observe/alerts.yml");

/// Labels on every series that are not the family's own: the constant place labels and what the
/// collector adds to each target (`prometheus.yml`), plus the histogram bucket bound.
const ADDED: &[&str] = &[
    "region",
    "site",
    "sector",
    "job",
    "instance",
    "component",
    "le",
];

/// Every sample name the registry writes, with the label names allowed on it.
fn exposed() -> BTreeMap<String, BTreeSet<String>> {
    let labels: BTreeMap<&str, &[&str]> = apelora_metrics::FAMILIES
        .iter()
        .map(|f| (f.name(), f.label_names()))
        .collect();
    let mut out = BTreeMap::new();
    for line in apelora_metrics::render(false).lines() {
        let Some(rest) = line.strip_prefix("# TYPE ") else {
            continue;
        };
        let (name, kind) = rest.split_once(' ').expect("TYPE line");
        let base = if kind == "counter" {
            name.strip_suffix("_total").unwrap_or(name)
        } else {
            name
        };
        let own = labels.get(base).copied().unwrap_or_default();
        let allowed: BTreeSet<String> = own.iter().chain(ADDED).map(|l| (*l).to_owned()).collect();
        let samples = match kind {
            "histogram" => vec![
                format!("{name}_bucket"),
                format!("{name}_sum"),
                format!("{name}_count"),
            ],
            _ => vec![name.to_owned()],
        };
        for s in samples {
            out.insert(s, allowed.clone());
        }
    }
    out
}

/// One `- alert:` entry: its name and its `key: value` lines (nested keys flattened).
fn rules() -> Vec<(String, BTreeMap<String, String>)> {
    let mut out: Vec<(String, BTreeMap<String, String>)> = Vec::new();
    for line in RULES.lines() {
        let t = line.trim();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        assert!(
            !line.contains('\t'),
            "tabs are not YAML indentation: {line}"
        );
        if let Some(name) = t.strip_prefix("- alert: ") {
            out.push((name.trim().to_owned(), BTreeMap::new()));
        } else if let Some((key, value)) = t.split_once(':')
            && let Some((_, fields)) = out.last_mut()
        {
            let value = value.trim();
            if !value.is_empty() {
                let previous = fields.insert(key.trim().to_owned(), value.to_owned());
                assert!(previous.is_none(), "{key} twice in one rule");
            }
        }
    }
    out
}

/// Every `apelora_…` metric in an expression, with the label names its selector matches on.
fn selectors(expr: &str) -> Vec<(String, Vec<String>)> {
    let mut out = Vec::new();
    let mut rest = expr;
    while let Some(i) = rest.find("apelora_") {
        let before = rest[..i].chars().next_back();
        let tail = &rest[i..];
        let len = tail
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .unwrap_or(tail.len());
        let name = &tail[..len];
        let after = &tail[len..];
        let mut labels = Vec::new();
        if let Some(inner) = after.strip_prefix('{') {
            let inner = &inner[..inner.find('}').expect("closed selector")];
            for matcher in inner.split(',').filter(|m| !m.trim().is_empty()) {
                let label = matcher
                    .split(['=', '!'])
                    .next()
                    .expect("label")
                    .trim()
                    .to_owned();
                labels.push(label);
            }
        }
        if !before.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_') {
            out.push((name.to_owned(), labels));
        }
        rest = after;
    }
    out
}

#[test]
fn the_rules_name_only_metrics_and_labels_apelora_exposes() {
    let exposed = exposed();
    let rules = rules();
    assert!(rules.len() >= 6, "{} rules", rules.len());
    let mut names = BTreeSet::new();
    for (alert, fields) in &rules {
        assert!(names.insert(alert.clone()), "{alert} twice");
        let expr = fields
            .get("expr")
            .unwrap_or_else(|| panic!("{alert}: no expr"));
        assert_eq!(
            expr.matches('(').count(),
            expr.matches(')').count(),
            "{alert}: unbalanced"
        );
        let found = selectors(expr);
        assert!(!found.is_empty(), "{alert} watches no Apelora metric");
        for (metric, labels) in found {
            let allowed = exposed
                .get(&metric)
                .unwrap_or_else(|| panic!("{alert}: {metric} is not exposed by crates/metrics"));
            for l in labels {
                assert!(allowed.contains(&l), "{alert}: {metric} has no label {l}");
            }
        }
    }
}

#[test]
fn every_rule_says_how_bad_it_is_and_where_to_start() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for (alert, fields) in rules() {
        let severity = fields.get("severity").map(String::as_str);
        assert!(
            matches!(severity, Some("critical" | "warning")),
            "{alert}: severity {severity:?}"
        );
        assert!(fields.contains_key("summary"), "{alert}: no summary");
        assert!(
            fields.contains_key("description"),
            "{alert}: no description"
        );
        let runbook = fields
            .get("runbook")
            .unwrap_or_else(|| panic!("{alert}: no runbook"));
        let (file, anchor) = runbook.split_once('#').unwrap_or((runbook, ""));
        let text = std::fs::read_to_string(root.join(file))
            .unwrap_or_else(|e| panic!("{alert}: {file}: {e}"));
        if !anchor.is_empty() {
            let slugs: Vec<String> = text
                .lines()
                .filter_map(|l| l.strip_prefix('#'))
                .map(|h| {
                    h.trim_start_matches('#')
                        .trim()
                        .to_lowercase()
                        .chars()
                        .filter(|c| c.is_alphanumeric() || *c == ' ' || *c == '-')
                        .map(|c| if c == ' ' { '-' } else { c })
                        .collect()
                })
                .collect();
            assert!(
                slugs.iter().any(|s| s == anchor),
                "{alert}: {file} has no section #{anchor}"
            );
        }
    }
}

/// The conditions the review asked for (enterprise readiness A15): each has a rule.
#[test]
fn the_rules_cover_what_the_built_in_alerts_cannot_report() {
    let names: BTreeSet<String> = rules().into_iter().map(|(n, _)| n).collect();
    for needed in [
        "ApeloraNoAlertEvaluator",
        "ApeloraControlPlaneNotReady",
        "ApeloraJobFailuresRising",
        "ApeloraJobsNotClaimed",
        "ApeloraOutboxBacklog",
        "ApeloraDatabasePoolExhausted",
    ] {
        assert!(names.contains(needed), "missing {needed}");
    }
}

#[test]
fn the_selector_reader_finds_names_and_labels() {
    assert_eq!(
        selectors(r#"max(apelora_jobs{kind="x", status!~"a|b"}) or absent(apelora_db_up)"#),
        vec![
            (
                "apelora_jobs".to_owned(),
                vec!["kind".to_owned(), "status".to_owned()]
            ),
            ("apelora_db_up".to_owned(), vec![]),
        ]
    );
    let exposed = exposed();
    assert!(exposed.contains_key("apelora_worker_job_attempts_total"));
    assert!(exposed.contains_key("apelora_alert_evaluation_duration_seconds_count"));
    assert!(!exposed.contains_key("apelora_worker_job_attempts"));
}
