// SPDX-License-Identifier: AGPL-3.0-only
//! A cheap local guard against what code scanning reports as "cleartext logging of sensitive
//! information" (CodeQL `rust/cleartext-logging`), so `cargo test` catches it before a push
//! instead of the scan after it. It reads the Rust files the scan reads (everything under
//! `crates/` and `services/` except `tests.rs`, `*_tests.rs` and `tests/`, as in
//! `.github/codeql/codeql-config.yml`), inline `mod tests` included, and checks three rules:
//!
//! 1. A log, print, panic or assertion-message macro does not print a value whose name looks
//!    secret (certificate, key, secret, token, password, passphrase, API or auth key).
//! 2. Those macros do not print a configuration with `{:?}` or `?` (`{cfg:?}`, `?settings`):
//!    a derived `Debug` prints every field, keys and tokens included.
//! 3. A text parameter or binding whose name the scan reads as a credential (`cert`, `secret`,
//!    `password`, …) does not hold a setting name or a path: the scan treats every message built
//!    from it as the secret itself (alerts #61-#65: `cert` held the name
//!    `APELORA_INCUS_CLIENT_CERT`). Name it for what it holds: `cert_file_var`, `cert_path`.
//!
//! The scan follows values through calls and error strings, which this test cannot; it only sees
//! what a macro names directly, and the scan on main stays the backstop
//! (`scripts/security/code-scanning.sh`). A finding that is intended behaviour (a one-time token
//! shown to the person who created it) goes into `ALLOWED` with the reason. Fix the code first:
//! see the `security-review` skill.

use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Ident(String),
    Str(String),
    Punct(char),
    Lit,
}

#[derive(Debug, Clone)]
struct T {
    tok: Tok,
    line: usize,
}

/// Rust source as tokens: comments dropped, strings kept whole with the line they start on.
fn lex(src: &str) -> Vec<T> {
    let b: Vec<char> = src.chars().collect();
    let (mut i, mut line, mut out) = (0, 1, Vec::new());
    let push = |out: &mut Vec<T>, tok, line| out.push(T { tok, line });
    while i < b.len() {
        let c = b[i];
        let at = |k: usize| b.get(i + k).copied();
        if c == '\n' {
            line += 1;
            i += 1;
        } else if c.is_whitespace() {
            i += 1;
        } else if c == '/' && at(1) == Some('/') {
            while i < b.len() && b[i] != '\n' {
                i += 1;
            }
        } else if c == '/' && at(1) == Some('*') {
            let mut depth = 0;
            while i < b.len() {
                if b[i] == '/' && b.get(i + 1) == Some(&'*') {
                    depth += 1;
                    i += 2;
                } else if b[i] == '*' && b.get(i + 1) == Some(&'/') {
                    depth -= 1;
                    i += 2;
                    if depth == 0 {
                        break;
                    }
                } else {
                    line += usize::from(b[i] == '\n');
                    i += 1;
                }
            }
        } else if let Some((text, next, lines)) = raw_string(&b, i) {
            push(&mut out, Tok::Str(text), line);
            line += lines;
            i = next;
        } else if c == '"' || (c == 'b' && at(1) == Some('"')) {
            let start = line;
            let mut j = i + if c == 'b' { 2 } else { 1 };
            let s = j;
            while j < b.len() && b[j] != '"' {
                if b[j] == '\\' {
                    j += 1;
                }
                if j < b.len() && b[j] == '\n' {
                    line += 1;
                }
                j += 1;
            }
            push(
                &mut out,
                Tok::Str(b[s..j.min(b.len())].iter().collect()),
                start,
            );
            i = j + 1;
        } else if c == '\'' {
            if at(1) == Some('\\') {
                let mut j = i + 2;
                while j < b.len() && b[j] != '\'' {
                    j += 1;
                }
                i = j + 1;
                push(&mut out, Tok::Lit, line);
            } else if at(2) == Some('\'') {
                i += 3;
                push(&mut out, Tok::Lit, line);
            } else {
                // A lifetime.
                i += 1;
                while i < b.len() && (b[i].is_alphanumeric() || b[i] == '_') {
                    i += 1;
                }
            }
        } else if c.is_alphabetic() || c == '_' {
            let s = i;
            while i < b.len() && (b[i].is_alphanumeric() || b[i] == '_') {
                i += 1;
            }
            push(&mut out, Tok::Ident(b[s..i].iter().collect()), line);
        } else if c.is_ascii_digit() {
            while i < b.len() && (b[i].is_alphanumeric() || b[i] == '_') {
                i += 1;
            }
            push(&mut out, Tok::Lit, line);
        } else {
            push(&mut out, Tok::Punct(c), line);
            i += 1;
        }
    }
    out
}

/// `r"…"`, `r#"…"#`, `br"…"` at `i`: the text, the index after it and the newlines it spans.
fn raw_string(b: &[char], i: usize) -> Option<(String, usize, usize)> {
    let mut j = match (b.get(i), b.get(i + 1)) {
        (Some('r'), _) => i + 1,
        (Some('b'), Some('r')) => i + 2,
        _ => return None,
    };
    if i > 0 && (b[i - 1].is_alphanumeric() || b[i - 1] == '_') {
        return None;
    }
    let mut hashes = 0;
    while b.get(j) == Some(&'#') {
        hashes += 1;
        j += 1;
    }
    if b.get(j) != Some(&'"') {
        return None;
    }
    let s = j + 1;
    let mut k = s;
    while k < b.len() && !(b[k] == '"' && (0..hashes).all(|h| b.get(k + 1 + h) == Some(&'#'))) {
        k += 1;
    }
    let text: String = b[s..k.min(b.len())].iter().collect();
    let lines = text.matches('\n').count();
    Some((text, k + 1 + hashes, lines))
}

/// CodeQL's name heuristics for passwords, secrets and certificates, restated from its shared
/// `SensitiveDataHeuristics.qll`: a variable, parameter or field named like this is treated as
/// holding the secret itself, whatever it really holds.
fn scan_reads_as_secret(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    let before = |i: usize, w: &[&str]| w.iter().any(|p| n[..i].ends_with(p));
    let not_sensitive = [
        "redact",
        "censor",
        "obfuscate",
        "hash",
        "md5",
        "sha",
        "random",
        "certain",
        "concert",
        "secretar",
        "wildcard",
        "coauthor",
        "accountant",
        "accountab",
        "accounting",
        "accounted",
        "path",
    ]
    .iter()
    .any(|w| n.contains(w))
        || n.match_indices("crypt").any(|(i, _)| !before(i, &["unen"]))
        || n.match_indices("encode").any(|(i, _)| !before(i, &["un"]))
        || n.match_indices("file").any(|(i, _)| !before(i, &["pro"]))
        || n.starts_with("url")
        || n.contains("_url");
    if not_sensitive {
        return false;
    }
    let secret = n
        .match_indices("secret")
        .any(|(i, _)| !before(i, &["is", "is_"]))
        || n.contains("confidential")
        || n.match_indices("trusted").any(|(i, _)| {
            let rest = &n[i + 7..];
            !before(i, &["un", "un_", "is", "is_"])
                && !rest.starts_with("_iter")
                && !rest.starts_with("schema")
                && !rest.starts_with("_schema")
        });
    let password = ["passwd", "password", "passcode", "passphrase", "oauth"]
        .iter()
        .any(|w| n.contains(w))
        || n.match_indices("pass")
            .any(|(i, _)| n[i + 4..].get(1..).is_some_and(|r| r.starts_with("phrase")))
        || [
            "authkey",
            "auth_key",
            "authenticationkey",
            "authentication_key",
            "authorizationkey",
            "authorization_key",
            "authorisation_key",
        ]
        .iter()
        .any(|w| n.contains(w))
        || ["apikey", "api_key", "apitok", "api_tok"]
            .iter()
            .any(|w| n.contains(w))
        || n.split('_').any(|s| s == "mfa");
    let certificate = n.match_indices("cert").any(|(i, _)| {
        let rest = &n[i + 4..];
        !["format", "name", "ification"]
            .iter()
            .any(|w| rest.contains(w))
    });
    secret || password || certificate
}

/// What this repository treats as secret on top of the scan's heuristics: tokens and key
/// material. A name that says it holds something about the secret (its kind, id, length,
/// expiry, fingerprint, the variable or file it comes from) is fine to print.
fn looks_secret(name: &str) -> bool {
    if scan_reads_as_secret(name) {
        return true;
    }
    let n = name.to_ascii_lowercase();
    let about = [
        "name",
        "names",
        "kind",
        "var",
        "vars",
        "len",
        "count",
        "id",
        "ids",
        "label",
        "prefix",
        "issuer",
        "type",
        "mode",
        "ttl",
        "expiry",
        "expires",
        "at",
        "path",
        "file",
        "url",
        "hash",
        "digest",
        "fingerprint",
        "ref",
        "source",
        "status",
        "state",
        "error",
        "err",
    ];
    if n.split('_').any(|s| about.contains(&s)) {
        return false;
    }
    let segments: Vec<&str> = n.split('_').collect();
    segments.iter().any(|s| *s == "token" || *s == "tokens")
        || [
            "private_key",
            "privkey",
            "key_pem",
            "signing_key",
            "secret_key",
            "client_key",
        ]
        .iter()
        .any(|w| n.contains(w))
}

/// A value that is a configuration: printing it with `Debug` prints every field.
fn is_config(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    ["config", "cfg", "conf", "configuration", "settings"].contains(&n.as_str())
        || ["_config", "_cfg", "_conf", "_settings"]
            .iter()
            .any(|s| n.ends_with(s))
}

const PRINTING: &[&str] = &[
    "print",
    "println",
    "eprint",
    "eprintln",
    "panic",
    "unreachable",
    "todo",
    "unimplemented",
    "assert",
    "assert_eq",
    "assert_ne",
    "debug_assert",
    "debug_assert_eq",
    "debug_assert_ne",
];
const TRACING: &[&str] = &["trace", "debug", "info", "warn", "error", "event"];

/// Calls that turn a value into something safe to print.
fn is_safe_call(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    [
        "redact",
        "scrub",
        "shown",
        "mask",
        "fingerprint",
        "hash",
        "digest",
        "len",
        "is_",
        "count",
        "kind",
        "without_url",
        "sha",
    ]
    .iter()
    .any(|w| n.contains(w))
}

struct Hit {
    line: usize,
    rule: u8,
    what: String,
}

/// The identifiers in an expression that name a value (not a call, macro, path or constant),
/// or `None` when the expression passes through a call that makes it safe to print.
fn value_names(expr: &[T]) -> Option<Vec<String>> {
    let mut names = Vec::new();
    for (k, t) in expr.iter().enumerate() {
        let Tok::Ident(w) = &t.tok else { continue };
        let next = expr.get(k + 1).map(|t| &t.tok);
        let next2 = expr.get(k + 2).map(|t| &t.tok);
        let call = matches!(next, Some(Tok::Punct('(')))
            || (matches!(next, Some(Tok::Punct(':'))) && matches!(next2, Some(Tok::Punct(':'))));
        if call && is_safe_call(w) && matches!(next, Some(Tok::Punct('('))) {
            return None;
        }
        let constant = w
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_');
        let keyword = [
            "as", "self", "Self", "mut", "ref", "if", "else", "match", "true", "false",
        ]
        .contains(&w.as_str());
        if !call && !constant && !keyword && !matches!(next, Some(Tok::Punct('!'))) {
            names.push(w.clone());
        }
    }
    Some(names)
}

/// `{}`, `{0:?}`, `{name}` in a format string: (argument, printed with `Debug`).
fn placeholders(fmt: &str) -> Vec<(String, bool)> {
    let mut out = Vec::new();
    let mut rest = fmt;
    while let Some(i) = rest.find('{') {
        let after = &rest[i + 1..];
        if let Some(escaped) = after.strip_prefix('{') {
            rest = escaped;
            continue;
        }
        let Some(end) = after.find('}') else { break };
        let inner = &after[..end];
        let (arg, spec) = inner.split_once(':').unwrap_or((inner, ""));
        out.push((arg.trim().to_owned(), spec.contains('?')));
        rest = &after[end + 1..];
    }
    out
}

fn split_args(tokens: &[T]) -> Vec<&[T]> {
    let mut args = Vec::new();
    let (mut depth, mut start) = (0i32, 0);
    for (k, t) in tokens.iter().enumerate() {
        match t.tok {
            Tok::Punct('(' | '[' | '{') => depth += 1,
            Tok::Punct(')' | ']' | '}') => depth -= 1,
            Tok::Punct(',') if depth == 0 => {
                args.push(&tokens[start..k]);
                start = k + 1;
            }
            _ => {}
        }
    }
    if start < tokens.len() {
        args.push(&tokens[start..]);
    }
    args
}

/// The tokens between the delimiter at `open` and its match, and the index after the match.
fn group(tokens: &[T], open: usize) -> (&[T], usize) {
    let mut depth = 0;
    for (k, t) in tokens.iter().enumerate().skip(open) {
        match t.tok {
            Tok::Punct('(' | '[' | '{') => depth += 1,
            Tok::Punct(')' | ']' | '}') => {
                depth -= 1;
                if depth == 0 {
                    return (&tokens[open + 1..k], k + 1);
                }
            }
            _ => {}
        }
    }
    (&tokens[open + 1..], tokens.len())
}

/// `name = value` (a named format argument or a `tracing` field): the value part.
fn named_value(arg: &[T]) -> (Option<String>, &[T]) {
    let eq = arg.iter().position(|t| t.tok == Tok::Punct('='));
    match eq {
        Some(p)
            if p > 0
                && arg.get(p + 1).map(|t| &t.tok) != Some(&Tok::Punct('='))
                && arg[..p]
                    .iter()
                    .all(|t| matches!(t.tok, Tok::Ident(_) | Tok::Punct('.'))) =>
        {
            let name = match &arg[p - 1].tok {
                Tok::Ident(w) => Some(w.clone()),
                _ => None,
            };
            (name, &arg[p + 1..])
        }
        _ => (None, arg),
    }
}

/// What a printing or `tracing` macro prints: (expression or captured name, with `Debug`).
fn printed(name: &str, args: &[&[T]]) -> Vec<(Vec<T>, bool)> {
    let fmt_at = match name {
        "assert" | "debug_assert" => Some(1),
        "assert_eq" | "assert_ne" | "debug_assert_eq" | "debug_assert_ne" => Some(2),
        _ if TRACING.contains(&name) => args
            .iter()
            .position(|a| a.len() == 1 && matches!(a[0].tok, Tok::Str(_))),
        _ => Some(0),
    };
    // `assert_eq!` also prints both sides with `Debug` when it fails, but the scan does not treat
    // that as a log, and test fixtures compare secrets on purpose; only the message counts here.
    let mut out: Vec<(Vec<T>, bool)> = Vec::new();
    if TRACING.contains(&name) {
        for a in &args[..fmt_at.unwrap_or(args.len())] {
            if a.len() >= 2
                && a[1].tok == Tok::Punct(':')
                && a.get(2).map(|t| &t.tok) != Some(&Tok::Punct(':'))
            {
                continue; // `target: …`, `parent: …`
            }
            let (_, value) = named_value(a);
            let debug = value.first().map(|t| &t.tok) == Some(&Tok::Punct('?'));
            out.push((value.to_vec(), debug));
        }
    }
    let Some(f) = fmt_at else { return out };
    let Some(Tok::Str(fmt)) = args.get(f).and_then(|a| a.first()).map(|t| &t.tok) else {
        return out;
    };
    let line = args[f][0].line;
    let rest = &args[f + 1..];
    let positional: Vec<&[T]> = rest
        .iter()
        .filter(|a| named_value(a).0.is_none())
        .copied()
        .collect();
    let mut next = 0;
    for (arg, debug) in placeholders(fmt) {
        let expr: Option<Vec<T>> = if arg.is_empty() {
            next += 1;
            positional.get(next - 1).map(|a| a.to_vec())
        } else if let Ok(n) = arg.parse::<usize>() {
            positional.get(n).map(|a| a.to_vec())
        } else if let Some(a) = rest
            .iter()
            .find(|a| named_value(a).0.as_deref() == Some(arg.as_str()))
        {
            Some(named_value(a).1.to_vec())
        } else {
            Some(vec![T {
                tok: Tok::Ident(arg.clone()),
                line,
            }])
        };
        if let Some(e) = expr {
            out.push((e, debug));
        }
    }
    out
}

fn type_is_text(ty: &[T]) -> bool {
    let s: String = ty
        .iter()
        .filter_map(|t| match &t.tok {
            Tok::Ident(w) => Some(w.clone()),
            Tok::Punct(c) => Some(c.to_string()),
            _ => None,
        })
        .collect();
    let s = s.replace("mut", "");
    [
        "&str",
        "String",
        "&String",
        "Option<&str>",
        "Option<String>",
        "&Option<String>",
    ]
    .contains(&s.as_str())
        || (s.starts_with('&') && s.ends_with("str") && s.len() <= 8)
}

/// Whether a function body looks `name` up (passes it to a call that reads a setting or a file)
/// or writes it into a message (`{name}` in a string): what a setting name or a path is used
/// for, and never what a secret should be used for.
fn used_as_name(body: &[T], name: &str) -> bool {
    let lookup = ["get", "var", "read", "file", "open", "load"];
    body.iter().enumerate().any(|(j, t)| match &t.tok {
        Tok::Str(s) => s.contains(&format!("{{{name}}}")) || s.contains(&format!("{{{name}:")),
        Tok::Ident(callee) if body.get(j + 1).map(|t| &t.tok) == Some(&Tok::Punct('(')) => {
            let c = callee.to_ascii_lowercase();
            lookup.iter().any(|w| c.contains(w))
                && split_args(group(body, j + 1).0).iter().any(|a| {
                    let idents: Vec<&T> = a
                        .iter()
                        .filter(|t| !matches!(t.tok, Tok::Punct('&')))
                        .collect();
                    matches!(&idents[..], [T { tok: Tok::Ident(w), .. }] if w == name)
                })
        }
        _ => false,
    })
}

/// Rule 3: a credential-looking name that holds a setting name or a path.
fn misnamed_holders(tokens: &[T], hits: &mut Vec<Hit>) {
    for k in 0..tokens.len() {
        match &tokens[k].tok {
            Tok::Ident(w) if w == "fn" => {
                let Some(open) =
                    (k..tokens.len().min(k + 40)).find(|&j| tokens[j].tok == Tok::Punct('('))
                else {
                    continue;
                };
                let (params, after) = group(tokens, open);
                // The body: the first `{` after the signature, unless a `;` ends a declaration.
                let body = (after..tokens.len())
                    .find(|&j| matches!(tokens[j].tok, Tok::Punct('{' | ';')))
                    .filter(|&j| tokens[j].tok == Tok::Punct('{'))
                    .map_or(&[][..], |j| group(tokens, j).0);
                for p in split_args(params) {
                    let Some(colon) = p.iter().position(|t| t.tok == Tok::Punct(':')) else {
                        continue;
                    };
                    let pat: Vec<&String> = p[..colon]
                        .iter()
                        .filter_map(|t| match &t.tok {
                            Tok::Ident(w) if w != "mut" => Some(w),
                            _ => None,
                        })
                        .collect();
                    if let [name] = pat[..]
                        && scan_reads_as_secret(name)
                        && type_is_text(&p[colon + 1..])
                        && used_as_name(body, name)
                    {
                        hits.push(Hit {
                            line: p[0].line,
                            rule: 3,
                            what: format!(
                                "parameter `{name}` is named like a credential but is looked up or \
                                 put into a message like a setting name or a path"
                            ),
                        });
                    }
                }
            }
            Tok::Ident(w) if w == "let" => {
                let end = (k..tokens.len())
                    .find(|&j| tokens[j].tok == Tok::Punct(';'))
                    .unwrap_or(tokens.len());
                let stmt = &tokens[k + 1..end];
                let Some(eq) = stmt.iter().position(|t| t.tok == Tok::Punct('=')) else {
                    continue;
                };
                // The pattern ends at its type annotation, if any.
                let pat_end = stmt[..eq]
                    .iter()
                    .position(|t| t.tok == Tok::Punct(':'))
                    .unwrap_or(eq);
                let (pat, value) = (&stmt[..pat_end], &stmt[eq + 1..]);
                let holds_setting_name = value.iter().enumerate().any(|(j, t)| match &t.tok {
                    Tok::Str(s) => s.starts_with("APELORA_"),
                    Tok::Ident(f) => {
                        (f.ends_with("_var") || f.ends_with("_vars") || f.ends_with("_var_name"))
                            && value.get(j + 1).map(|t| &t.tok) == Some(&Tok::Punct('('))
                    }
                    _ => false,
                });
                if !holds_setting_name {
                    continue;
                }
                for t in pat {
                    if let Tok::Ident(name) = &t.tok
                        && scan_reads_as_secret(name)
                    {
                        hits.push(Hit {
                            line: t.line,
                            rule: 3,
                            what: format!(
                                "`{name}` holds a setting name and is named like a credential"
                            ),
                        });
                    }
                }
            }
            _ => {}
        }
    }
}

fn check(src: &str) -> Vec<Hit> {
    let tokens = lex(src);
    let mut hits = Vec::new();
    let mut k = 0;
    while k + 2 < tokens.len() {
        let (Tok::Ident(name), Tok::Punct('!'), Tok::Punct('(' | '[' | '{')) =
            (&tokens[k].tok, &tokens[k + 1].tok, &tokens[k + 2].tok)
        else {
            k += 1;
            continue;
        };
        if !(PRINTING.contains(&name.as_str()) || TRACING.contains(&name.as_str())) {
            k += 1;
            continue;
        }
        let (inner, _) = group(&tokens, k + 2);
        let args = split_args(inner);
        for (expr, debug) in printed(name, &args) {
            let Some(names) = value_names(&expr) else {
                continue;
            };
            let line = expr.first().map_or(tokens[k].line, |t| t.line);
            if let Some(n) = names.iter().find(|n| looks_secret(n)) {
                hits.push(Hit {
                    line,
                    rule: 1,
                    what: format!("{name}! prints `{n}`"),
                });
            } else if debug && let Some(n) = names.iter().find(|n| is_config(n)) {
                hits.push(Hit {
                    line,
                    rule: 2,
                    what: format!("{name}! prints configuration `{n}` with Debug"),
                });
            }
        }
        // Nested macros (a `format!` inside a `panic!`) are visited when the loop reaches them.
        k += 3;
    }
    misnamed_holders(&tokens, &mut hits);
    hits
}

/// Findings that describe intended behaviour: (file, finding, why). Keep this list short; each
/// entry is a decision someone can review.
const ALLOWED: &[(&str, &str, &str)] = &[
    (
        "services/control-plane/src/main.rs",
        "println! prints `secret`",
        "`token create` exists to show the new token once, to the person at the terminal; the \
         matching code scanning alert was dismissed with that reason",
    ),
    (
        "services/control-plane/src/api/auth_config.rs",
        "info! prints `api_tokens`",
        "the yes/no setting that says whether API tokens are accepted, not a token",
    ),
];

/// The files code scanning reads (`.github/codeql/codeql-config.yml`).
fn scanned_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let p = e.path();
        let name = e.file_name().to_string_lossy().into_owned();
        if p.is_dir() {
            if !["tests", "target", "node_modules"].contains(&name.as_str()) {
                scanned_files(&p, out);
            }
        } else if name.ends_with(".rs") && name != "tests.rs" && !name.ends_with("_tests.rs") {
            out.push(p);
        }
    }
}

#[test]
fn shipping_code_never_prints_values_named_like_secrets() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut files = Vec::new();
    for top in ["crates", "services"] {
        scanned_files(&root.join(top), &mut files);
    }
    files.sort();
    assert!(files.len() > 50, "found only {} files", files.len());
    let mut report = Vec::new();
    for f in &files {
        let src = std::fs::read_to_string(f).expect("read source");
        let rel = f.strip_prefix(&root).unwrap_or(f).display().to_string();
        for h in check(&src) {
            if ALLOWED
                .iter()
                .any(|(file, what, _)| *file == rel && *what == h.what)
            {
                continue;
            }
            report.push(format!("{rel}:{} rule {}: {}", h.line, h.rule, h.what));
        }
    }
    assert!(
        report.is_empty(),
        "values named like secrets reach a message (see this file's header and the \
         security-review skill; fix the code, or add a reviewed entry to ALLOWED):\n{}",
        report.join("\n")
    );
}

#[test]
fn the_check_finds_what_code_scanning_reports() {
    let found = |src: &str| -> Vec<u8> { check(src).iter().map(|h| h.rule).collect() };
    // Rule 1: the value itself, captured, positional, named or as a tracing field.
    assert_eq!(found(r#"fn f() { tracing::info!("token {token}"); }"#), [1]);
    assert_eq!(
        found(r#"fn f() { println!("{}", cfg.client_key_pem); }"#),
        [1]
    );
    assert_eq!(
        found(r#"fn f() { warn!(secret = %s.join_secret, "joined"); }"#),
        [1]
    );
    assert_eq!(found(r#"fn f() { eprintln!("{x}", x = password); }"#), [1]);
    assert_eq!(
        found(r#"fn f() { assert_eq!(a, b, "{}", server_cert); }"#),
        [1]
    );
    assert_eq!(found(r#"fn f() { assert!(ok, "{api_key}"); }"#), [1]);
    assert_eq!(
        found(r#"fn f() { panic!("bad: {e}", e = session.secret); }"#),
        [1]
    );
    // Rule 2: a configuration printed with Debug.
    assert_eq!(
        found(r#"fn f() { tracing::debug!(?config, "loaded"); }"#),
        [2]
    );
    assert_eq!(found(r#"fn f() { println!("{:?}", incus_cfg); }"#), [2]);
    assert_eq!(found(r#"fn f() { info!("{settings:#?}"); }"#), [2]);
    // Rule 3: the shape of alerts #61-#65.
    assert_eq!(
        found("fn connect(get: G, cert: &str, key: &str) { read(cert); }"),
        [3]
    );
    assert_eq!(
        found("fn f() { let [cert, key] = credential_vars(c); }"),
        [3]
    );
    assert_eq!(
        found(r#"fn f() { let secret = "APELORA_ALERT_SECRET_X"; }"#),
        [3]
    );
    // Fine: about the secret, not the secret; made safe; a constant; a comment; allowed.
    for ok in [
        r#"fn f() { info!("{token_kind} {cert_path} {key_file_var} {cert_name}"); }"#,
        r#"fn f() { info!(fingerprint = %fingerprint(&cert), "pinned"); }"#,
        r#"fn f() { warn!("refused: {}", redact(&token)); }"#,
        r#"fn f() { warn!("{CLIENT_CERT} is required"); }"#,
        r#"fn f() { println!("{}", token.len()); }"#,
        "fn f() { // println!(\"{token}\");\n }",
        r#"fn f() { assert_eq!(secret, stored.secret, "the token round-trips"); }"#,
        "fn connect(cert_file_var: &str, client_cert_pem: &[u8]) { read(cert_file_var); }",
        "fn verify(password: &str) -> bool { argon2::verify(password, HASH) }",
        "trait Login { fn bind(&self, password: &str); }",
        r#"fn f() { let cert = std::fs::read(path); }"#,
        r#"fn f() { let chain: Vec<CertificateDer> = load_var("APELORA_X"); }"#,
        r#"fn f() { info!("{}", cfg.url); }"#,
        r#"fn f() { let s = format!("{token}"); }"#,
    ] {
        assert_eq!(found(ok), Vec::<u8>::new(), "{ok}");
    }
}
