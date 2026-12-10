// SPDX-License-Identifier: AGPL-3.0-only
//! The path and query extractors every handler uses: axum's, with their refusals answered like
//! every other error ([`ApiError`]: the JSON error body and a documented code) instead of the
//! framework's plain text. A value that cannot be read is `400 invalid_request`; the message names
//! the parameter and what it should be, never the value (it may be long, or not meant for logs).
//! Handlers import these, never `axum::extract::{Path, Query}`; a test below keeps it that way.

use axum::extract::path::ErrorKind;
use axum::extract::rejection::{PathRejection, QueryRejection};
use axum::extract::{FromRequestParts, RawPathParams};
use axum::http::StatusCode;
use axum::http::request::Parts;
use serde::de::DeserializeOwned;

use super::ApiError;

/// The request's path parameters, read as `T` (a value, a tuple or a struct, as with axum's).
#[derive(Debug)]
pub struct Path<T>(pub T);

/// The request's query string, read as `T`.
#[derive(Debug)]
pub struct Query<T>(pub T);

impl<T, S> FromRequestParts<S> for Path<T>
where
    T: DeserializeOwned + Send,
    S: Send + Sync,
{
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, ApiError> {
        match axum::extract::Path::<T>::from_request_parts(parts, state).await {
            Ok(axum::extract::Path(v)) => Ok(Self(v)),
            Err(e) => {
                let names = match RawPathParams::from_request_parts(parts, state).await {
                    Ok(p) => p.iter().map(|(k, _)| k.to_owned()).collect(),
                    Err(_) => Vec::new(),
                };
                Err(path_refused(&e, &names))
            }
        }
    }
}

impl<T, S> FromRequestParts<S> for Query<T>
where
    T: DeserializeOwned,
    S: Send + Sync,
{
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, ApiError> {
        axum::extract::Query::<T>::try_from_uri(&parts.uri)
            .map(|axum::extract::Query(v)| Self(v))
            .map_err(|e| query_refused(&e))
    }
}

fn invalid(message: String) -> ApiError {
    ApiError::new(StatusCode::BAD_REQUEST, "invalid_request", message)
}

/// What a path parameter of `expected_type` (a Rust type name) or with this parse `message`
/// should be, for people.
fn should_be(expected_type: &str, message: &str) -> &'static str {
    let t = expected_type.rsplit("::").next().unwrap_or(expected_type);
    if t == "Uuid" || message.starts_with("UUID") {
        " is not a valid UUID"
    } else if matches!(
        t,
        "i8" | "i16" | "i32" | "i64" | "u8" | "u16" | "u32" | "u64" | "usize" | "isize"
    ) {
        " is not a whole number"
    } else {
        " is not valid"
    }
}

/// The refusal for a path that cannot be read as the handler's type; `names` are the route's
/// parameters in order, to name one reported by its position.
fn path_refused(e: &PathRejection, names: &[String]) -> ApiError {
    let PathRejection::FailedToDeserializePathParams(e) = e else {
        return route_mismatch();
    };
    let (key, why) = match e.kind() {
        ErrorKind::ParseErrorAtKey {
            key, expected_type, ..
        } => (Some(key.as_str()), should_be(expected_type, "")),
        ErrorKind::ParseErrorAtIndex {
            index,
            expected_type,
            ..
        } => (
            names.get(*index).map(String::as_str),
            should_be(expected_type, ""),
        ),
        ErrorKind::ParseError { expected_type, .. } => (
            (names.len() == 1).then(|| names[0].as_str()),
            should_be(expected_type, ""),
        ),
        ErrorKind::DeserializeError { key, message, .. } => {
            (Some(key.as_str()), should_be("", message))
        }
        ErrorKind::InvalidUtf8InPathParam { key } => (Some(key.as_str()), " is not valid UTF-8"),
        ErrorKind::Message(message) => (
            (names.len() == 1).then(|| names[0].as_str()),
            should_be("", message),
        ),
        _ => return route_mismatch(),
    };
    match key {
        Some(key) => invalid(format!("`{key}` in the path{why}")),
        None => invalid(format!("a parameter in the path{why}")),
    }
}

/// The route and its handler disagree about the path's parameters: a bug, not the caller's error.
fn route_mismatch() -> ApiError {
    ApiError::new(
        StatusCode::INTERNAL_SERVER_ERROR,
        "internal",
        "the route's path parameters do not match its handler",
    )
}

/// The refusal for a query string that cannot be read as the handler's type. axum reports the
/// field and the reason as `<field>: <reason>`, or the reason alone for a missing field; only the
/// field's name is repeated.
fn query_refused(e: &QueryRejection) -> ApiError {
    const PREFIX: &str = "Failed to deserialize query string: ";
    let text = e.body_text();
    let detail = text.strip_prefix(PREFIX).unwrap_or(&text);
    if let Some(field) = detail
        .strip_prefix("missing field `")
        .and_then(|r| r.split_once('`'))
        .map(|(f, _)| f)
        .filter(|f| is_name(f))
    {
        return invalid(format!("`{field}` is required in the query"));
    }
    match detail
        .split_once(": ")
        .map(|(f, _)| f)
        .filter(|f| is_name(f))
    {
        Some(field) => invalid(format!("`{field}` in the query is not valid")),
        None => invalid("the query string is not valid".into()),
    }
}

/// A field name or a path to one (`limit`, `items[0].name`), as opposed to text from a value.
fn is_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '[' | ']'))
}

#[cfg(test)]
mod tests {
    use axum::Router;
    use axum::body::Body;
    use axum::http::Request;
    use axum::routing::get;
    use http_body_util::BodyExt;
    use serde::Deserialize;
    use serde_json::Value;
    use tower::ServiceExt;
    use uuid::Uuid;

    use super::{Path, Query};

    #[derive(Deserialize)]
    struct Paging {
        #[allow(dead_code)]
        limit: Option<i64>,
        confirm: String,
    }

    fn app() -> Router {
        Router::new()
            .route("/jobs/{id}", get(|Path(_): Path<Uuid>| async {}))
            .route(
                "/groups/{group}/users/{user}",
                get(|Path(_): Path<(Uuid, i32)>| async {}),
            )
            .route("/apps/{name}", get(|Path(_): Path<String>| async {}))
            .route(
                "/remove",
                get(|Query(q): Query<Paging>| async move { q.confirm }),
            )
    }

    /// The status, `content-type`, `error.code` and `error.message` of `GET uri`.
    async fn answer(uri: &str) -> (u16, String, String, String) {
        let req = Request::get(uri).body(Body::empty()).expect("request");
        let res = app().oneshot(req).await.expect("response");
        let status = res.status().as_u16();
        let kind = res
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_owned();
        let bytes = res.into_body().collect().await.expect("body").to_bytes();
        let v: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        let s = |p: &str| {
            v.pointer(p)
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned()
        };
        (status, kind, s("/error/code"), s("/error/message"))
    }

    fn refused(message: &str) -> (u16, String, String, String) {
        (
            400,
            "application/json".into(),
            "invalid_request".into(),
            message.into(),
        )
    }

    #[tokio::test]
    async fn a_refused_path_names_the_parameter_and_what_it_should_be() {
        let uuid = Uuid::nil();
        let two = format!("/groups/{uuid}/users/nope-1234");
        for (uri, message) in [
            ("/jobs/nope-1234", "`id` in the path is not a valid UUID"),
            (two.as_str(), "`user` in the path is not a whole number"),
            (
                "/groups/nope-1234/users/7",
                "`group` in the path is not a valid UUID",
            ),
            ("/apps/%FF%FE", "`name` in the path is not valid UTF-8"),
        ] {
            assert_eq!(answer(uri).await, refused(message), "{uri}");
        }
        assert_eq!(answer(&format!("/jobs/{uuid}")).await.0, 200);
    }

    #[tokio::test]
    async fn a_refused_query_names_the_field_and_not_the_value() {
        for (uri, message) in [
            (
                "/remove?limit=12abc&confirm=y",
                "`limit` in the query is not valid",
            ),
            ("/remove?limit=1", "`confirm` is required in the query"),
        ] {
            assert_eq!(answer(uri).await, refused(message), "{uri}");
        }
        assert_eq!(answer("/remove?confirm=y").await.0, 200);
    }

    #[test]
    fn a_field_name_is_told_from_a_value() {
        assert!(super::is_name("limit"));
        assert!(super::is_name("items[0].name"));
        assert!(!super::is_name("a value: with spaces"));
        assert!(!super::is_name(""));
    }

    /// The ways a source reaches axum's own path or query extractor (or the module that holds
    /// them), read from whitespace-collapsed text.
    fn unchecked(source: &str) -> Vec<String> {
        const BANNED: &[&str] = &[
            "Path",
            "Query",
            "self",
            "rejection::PathRejection",
            "rejection::QueryRejection",
        ];
        let flat = source.split_whitespace().collect::<Vec<_>>().join(" ");
        let mut out = Vec::new();
        for (i, _) in flat.match_indices("axum::extract") {
            let rest = &flat[i + "axum::extract".len()..];
            let Some(rest) = rest.strip_prefix("::") else {
                // The module itself (`use axum::extract;`) reaches `extract::Path`.
                out.push("axum::extract".to_owned());
                continue;
            };
            let prefix: String = rest
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | ':'))
                .collect();
            let items: Vec<String> = if let Some(group) = rest[prefix.len()..].strip_prefix('{') {
                let (mut depth, mut end) = (1, group.len());
                for (j, c) in group.char_indices() {
                    depth += match c {
                        '{' => 1,
                        '}' => -1,
                        _ => 0,
                    };
                    if depth == 0 {
                        end = j;
                        break;
                    }
                }
                group[..end]
                    .replace("rejection::{", "rejection::")
                    .replace('}', "")
                    .split(',')
                    .map(|s| format!("{prefix}{}", s.trim()))
                    .collect()
            } else {
                vec![prefix]
            };
            for item in items {
                let name = item.split(" as ").next().unwrap_or_default().trim();
                if BANNED.contains(&name) {
                    out.push(format!("axum::extract::{name}"));
                }
            }
        }
        out
    }

    fn sources(dir: &std::path::Path, out: &mut Vec<(std::path::PathBuf, String)>) {
        for entry in std::fs::read_dir(dir).expect("read dir").flatten() {
            let path = entry.path();
            if path.is_dir() {
                sources(&path, out);
            } else if path.extension().is_some_and(|e| e == "rs")
                && !path.ends_with("api/extract.rs")
            {
                let text = std::fs::read_to_string(&path).expect("read");
                out.push((path, text));
            }
        }
    }

    /// Handlers take [`Path`] and [`Query`] from this module: axum's own answer a malformed value
    /// with plain text and no code. Fails when a file imports or names them again.
    #[test]
    fn no_handler_uses_the_frameworks_path_or_query() {
        let mut files = Vec::new();
        sources(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
            &mut files,
        );
        assert!(files.len() > 20, "{}", files.len());
        let found: Vec<String> = files
            .iter()
            .flat_map(|(path, text)| {
                unchecked(text)
                    .into_iter()
                    .map(move |u| format!("{}: {u}", path.display()))
            })
            .collect();
        assert!(
            found.is_empty(),
            "use api::extract::{{Path, Query}} instead: {found:#?}"
        );
        // The scan finds what it looks for.
        let samples: &[(&str, &[&str])] = &[
            (
                "use axum::extract::{Path, State};",
                &["axum::extract::Path"],
            ),
            (
                "use axum::extract::{\n    Query as Q,\n    State,\n};",
                &["axum::extract::Query"],
            ),
            ("x: axum::extract::Query<F>,", &["axum::extract::Query"]),
            (
                "use axum::extract::rejection::{JsonRejection, PathRejection};",
                &["axum::extract::rejection::PathRejection"],
            ),
            (
                "use axum::extract::{rejection::QueryRejection, State};",
                &["axum::extract::rejection::QueryRejection"],
            ),
            ("use axum::extract;", &["axum::extract"]),
            (
                "use axum::extract::{self, State};",
                &["axum::extract::self"],
            ),
            ("use axum::extract::{MatchedPath, Request, State};", &[]),
            ("use super::extract::{Path, Query};", &[]),
            ("use axum::extract::rejection::JsonRejection;", &[]),
        ];
        for (source, want) in samples {
            assert_eq!(unchecked(source), *want, "{source}");
        }
    }
}
