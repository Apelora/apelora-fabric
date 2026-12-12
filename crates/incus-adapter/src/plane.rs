// SPDX-License-Identifier: AGPL-3.0-only
//! The plane record (enterprise review A9, ADR 0027): which Apelora plane drives a cluster, and
//! the newest epoch of that plane. It is the profile [`PLANE_PROFILE`] in one project, holding
//! [`PLANE_ID_KEY`] and [`PLANE_EPOCH_KEY`], read and written with the deploy identity through
//! Incus's profile endpoints:
//!
//! - `GET /1.0/profiles/apelora-plane?project=<p>` answers the profile with an `ETag`;
//! - `POST /1.0/profiles?project=<p>` creates it, and Incus refuses when one of that name exists
//!   (one database transaction: `cmd/incusd/profiles.go`, `profilesPost`);
//! - `PUT /1.0/profiles/apelora-plane?project=<p>` with `If-Match` replaces it, and Incus answers
//!   412 when the profile changed since that tag was read (`profilePut`, `util.EtagCheck`).
//!
//! The profile has no devices and is never attached to an instance.

use std::collections::BTreeMap;

use reqwest::Method;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::client::IncusClient;
use crate::{AdapterError, MockIncus, Provider};

/// The profile that holds the record.
pub const PLANE_PROFILE: &str = "apelora-plane";
/// The id of the plane that drives the cluster (a UUID).
pub const PLANE_ID_KEY: &str = "user.apelora.plane.id";
/// The newest epoch of that plane (a whole number from 1).
pub const PLANE_EPOCH_KEY: &str = "user.apelora.plane.epoch";
/// The profile's description, for whoever lists the project's profiles.
pub const PLANE_DESCRIPTION: &str = "Apelora plane record: the Apelora plane that drives this cluster. Written by Apelora; do not edit it or attach it to an instance (ADR 0027).";

/// A plane and its epoch, as the record holds them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaneRecord {
    pub id: String,
    pub epoch: i64,
}

/// The project that holds the home cluster's record: `APELORA_PLANE_PROJECT`, else the first of
/// `APELORA_DEPLOY_PROJECTS`, else `apelora`.
pub fn record_project_from_env(get: impl Fn(&str) -> Option<String>) -> Result<String, String> {
    let named = get("APELORA_PLANE_PROJECT")
        .map(|p| p.trim().to_owned())
        .filter(|p| !p.is_empty());
    let project = named.clone().unwrap_or_else(|| {
        get("APELORA_DEPLOY_PROJECTS")
            .unwrap_or_default()
            .split(',')
            .map(str::trim)
            .find(|p| !p.is_empty())
            .unwrap_or("apelora")
            .to_owned()
    });
    if !apelora_domain::is_valid_name(&project) {
        let setting = if named.is_some() {
            "APELORA_PLANE_PROJECT"
        } else {
            "APELORA_DEPLOY_PROJECTS"
        };
        return Err(format!("{setting}: invalid project name {project:?}"));
    }
    Ok(project)
}

/// The project that holds a sector's record: the first, by name, that it admits.
pub fn sector_record_project(admitted: &[String]) -> Option<String> {
    admitted.iter().min().cloned()
}

/// What the record project holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlaneRead {
    /// No [`PLANE_PROFILE`] in the project.
    Absent,
    /// The profile: its record, or why it cannot be read as one, and the tag to change it with.
    Present {
        record: Result<PlaneRecord, String>,
        etag: Option<String>,
    },
}

/// How to write the record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaneWrite<'a> {
    /// Create it; refused when it exists.
    Create,
    /// Replace the one read with this tag; refused when it changed since.
    Replace { etag: &'a str },
}

/// How a write ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaneWritten {
    Written,
    /// Someone else created, changed or removed it first: nothing was written. Read it again.
    Raced,
}

/// The record from a profile's configuration.
pub fn record_from_config(config: &BTreeMap<String, String>) -> Result<PlaneRecord, String> {
    let id = config
        .get(PLANE_ID_KEY)
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
        .ok_or_else(|| format!("the {PLANE_PROFILE} profile has no {PLANE_ID_KEY}"))?;
    let epoch = config
        .get(PLANE_EPOCH_KEY)
        .ok_or_else(|| format!("the {PLANE_PROFILE} profile has no {PLANE_EPOCH_KEY}"))?;
    let epoch = epoch
        .trim()
        .parse::<i64>()
        .ok()
        .filter(|e| *e >= 1)
        .ok_or_else(|| {
            format!("{PLANE_EPOCH_KEY} of the {PLANE_PROFILE} profile is not a whole number from 1: {epoch:?}")
        })?;
    Ok(PlaneRecord { id, epoch })
}

fn record_config(record: &PlaneRecord) -> BTreeMap<String, String> {
    BTreeMap::from([
        (PLANE_ID_KEY.to_owned(), record.id.clone()),
        (PLANE_EPOCH_KEY.to_owned(), record.epoch.to_string()),
    ])
}

/// The plane record of the mock, per project: the profile's configuration and a version that
/// every write raises (its tag).
#[derive(Debug, Clone, Default)]
pub struct MockPlaneRecords {
    pub profiles: BTreeMap<String, (BTreeMap<String, String>, u64)>,
    /// Reads that fail as if Incus did not answer (tests).
    pub unreachable: bool,
}

#[derive(Deserialize)]
struct WireProfile {
    #[serde(default)]
    config: BTreeMap<String, String>,
}

impl IncusClient {
    async fn plane_record(&self, project: &str) -> Result<PlaneRead, AdapterError> {
        let path = format!("/1.0/profiles/{PLANE_PROFILE}?project={project}");
        match self
            .call_tagged::<WireProfile>(Method::GET, &path, None, None)
            .await
        {
            Ok((env, etag)) => {
                let profile = env.metadata.ok_or_else(|| {
                    AdapterError::Decode(format!("{path}: response has no metadata"))
                })?;
                Ok(PlaneRead::Present {
                    record: record_from_config(&profile.config),
                    etag,
                })
            }
            Err(AdapterError::NotFound(_)) => Ok(PlaneRead::Absent),
            Err(e) => Err(e),
        }
    }

    async fn write_plane_record(
        &self,
        project: &str,
        record: &PlaneRecord,
        how: PlaneWrite<'_>,
    ) -> Result<PlaneWritten, AdapterError> {
        let config = record_config(record);
        let sent = match how {
            PlaneWrite::Create => {
                let body = json!({ "name": PLANE_PROFILE, "description": PLANE_DESCRIPTION, "config": config, "devices": {} });
                self.call_tagged::<Value>(
                    Method::POST,
                    &format!("/1.0/profiles?project={project}"),
                    Some(&body),
                    None,
                )
                .await
            }
            PlaneWrite::Replace { etag } => {
                let body =
                    json!({ "description": PLANE_DESCRIPTION, "config": config, "devices": {} });
                self.call_tagged::<Value>(
                    Method::PUT,
                    &format!("/1.0/profiles/{PLANE_PROFILE}?project={project}"),
                    Some(&body),
                    Some(etag),
                )
                .await
            }
        };
        match sent {
            Ok(_) => Ok(PlaneWritten::Written),
            // Changed since it was read (412), or removed since (404). A create that finds
            // nothing is a project Incus does not have or this identity cannot reach: an error.
            Err(AdapterError::Api { status: 412, .. }) => Ok(PlaneWritten::Raced),
            Err(AdapterError::NotFound(_)) if how != PlaneWrite::Create => Ok(PlaneWritten::Raced),
            // Incus reports a profile that exists as an internal error ("The profile already
            // exists"), not as 409.
            Err(AdapterError::Api { status, message })
                if how == PlaneWrite::Create
                    && (status == 409 || message.contains("already exists")) =>
            {
                Ok(PlaneWritten::Raced)
            }
            Err(e) => Err(e),
        }
    }
}

impl MockIncus {
    pub(crate) fn plane_records(&self) -> std::sync::MutexGuard<'_, MockPlaneRecords> {
        self.plane
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Sets the record profile's configuration in `project` as another writer would (tests);
    /// its tag changes.
    pub fn put_plane_config(&self, project: &str, config: BTreeMap<String, String>) {
        let mut records = self.plane_records();
        let version = records.profiles.get(project).map_or(1, |(_, v)| v + 1);
        records
            .profiles
            .insert(project.to_owned(), (config, version));
    }

    /// The record profile's configuration in `project`, if there is one (tests).
    pub fn plane_config(&self, project: &str) -> Option<BTreeMap<String, String>> {
        self.plane_records()
            .profiles
            .get(project)
            .map(|(c, _)| c.clone())
    }

    /// Makes reading the record fail as if Incus did not answer (tests).
    pub fn set_plane_unreachable(&self, unreachable: bool) {
        self.plane_records().unreachable = unreachable;
    }
}

impl Provider {
    /// The plane record in `project` (ADR 0027).
    pub async fn plane_record(&self, project: &str) -> Result<PlaneRead, AdapterError> {
        if !apelora_domain::is_valid_name(project) {
            return Err(AdapterError::InvalidConfig(format!(
                "invalid project name {project:?}"
            )));
        }
        match self {
            Provider::Mock(m) => {
                let records = m.plane_records();
                if records.unreachable {
                    return Err(AdapterError::Connectivity(format!(
                        "GET /1.0/profiles/{PLANE_PROFILE}?project={project}: the mock does not answer"
                    )));
                }
                Ok(match records.profiles.get(project) {
                    None => PlaneRead::Absent,
                    Some((config, version)) => PlaneRead::Present {
                        record: record_from_config(config),
                        etag: Some(format!("\"{version}\"")),
                    },
                })
            }
            Provider::Incus(c) => c.plane_record(project).await,
        }
    }

    /// Writes the plane record in `project`: creates it, or replaces the one read with a tag.
    /// [`PlaneWritten::Raced`] when another writer got there first; nothing was written then.
    pub async fn write_plane_record(
        &self,
        project: &str,
        record: &PlaneRecord,
        how: PlaneWrite<'_>,
    ) -> Result<PlaneWritten, AdapterError> {
        self.mock_fence().await?;
        if !apelora_domain::is_valid_name(project) {
            return Err(AdapterError::InvalidConfig(format!(
                "invalid project name {project:?}"
            )));
        }
        match self {
            Provider::Mock(m) => {
                let mut records = m.plane_records();
                let current = records.profiles.get(project).map(|(_, v)| *v);
                let version = match (how, current) {
                    (PlaneWrite::Create, None) => 1,
                    (PlaneWrite::Replace { etag }, Some(v)) if etag == format!("\"{v}\"") => v + 1,
                    _ => return Ok(PlaneWritten::Raced),
                };
                records
                    .profiles
                    .insert(project.to_owned(), (record_config(record), version));
                Ok(PlaneWritten::Written)
            }
            Provider::Incus(c) => c.write_plane_record(project, record, how).await,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::Router;
    use axum::body::Bytes;
    use axum::http::{HeaderMap, Method as HttpMethod, StatusCode, Uri};
    use axum::response::IntoResponse;
    use std::sync::{Arc, Mutex};

    /// Requests a fake Incus saw: method, path and query, `If-Match`, body.
    type Seen = Arc<Mutex<Vec<(String, String, Option<String>, Value)>>>;

    /// A fake Incus holding one profile per project the way Incus treats it: `GET` answers it
    /// with an `ETag`, `POST` refuses a name that exists with Incus's internal error, `PUT`
    /// refuses a stale `If-Match` with 412.
    async fn fake_incus() -> (String, Seen, Arc<Mutex<BTreeMap<String, (Value, u64)>>>) {
        let profiles: Arc<Mutex<BTreeMap<String, (Value, u64)>>> = Arc::default();
        let seen: Seen = Arc::default();
        let (state, log) = (profiles.clone(), seen.clone());
        let app = Router::new().fallback(
            move |method: HttpMethod, uri: Uri, headers: HeaderMap, body: Bytes| {
                let (state, log) = (state.clone(), log.clone());
                async move {
                    let path = uri.path().to_owned();
                    let project = uri
                        .query()
                        .and_then(|q| q.strip_prefix("project="))
                        .unwrap_or("default")
                        .to_owned();
                    let if_match = headers
                        .get("if-match")
                        .and_then(|v| v.to_str().ok())
                        .map(str::to_owned);
                    let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                    log.lock().expect("log").push((
                        method.to_string(),
                        uri.path_and_query().map(|p| p.to_string()).unwrap_or_default(),
                        if_match.clone(),
                        body.clone(),
                    ));
                    let error = |status: u16, message: &str| {
                        (
                            StatusCode::from_u16(status).expect("status"),
                            axum::Json(json!({ "type": "error", "error": message, "error_code": status })),
                        )
                            .into_response()
                    };
                    let ok = |metadata: Value, etag: Option<u64>| {
                        let mut r = axum::Json(json!({ "type": "sync", "status": "Success", "status_code": 200, "operation": "", "error_code": 0, "error": "", "metadata": metadata })).into_response();
                        if let Some(v) = etag {
                            r.headers_mut()
                                .insert("etag", format!("\"{v}\"").parse().expect("header"));
                        }
                        r
                    };
                    let mut profiles = state.lock().expect("state");
                    match (method.as_str(), path.as_str()) {
                        ("GET", "/1.0/profiles/apelora-plane") => match profiles.get(&project) {
                            Some((p, v)) => ok(p.clone(), Some(*v)),
                            None => error(404, "Profile not found"),
                        },
                        ("POST", "/1.0/profiles") => {
                            if project == "gone" {
                                return error(404, "Project not found");
                            }
                            if profiles.contains_key(&project) {
                                return error(500, "The profile already exists");
                            }
                            profiles.insert(project, (body, 1));
                            ok(json!({}), None)
                        }
                        ("PUT", "/1.0/profiles/apelora-plane") => match profiles.get(&project) {
                            None => error(404, "Profile not found"),
                            Some((_, v))
                                if if_match.as_deref().map(|t| t.trim_matches('"'))
                                    != Some(v.to_string().as_str()) =>
                            {
                                error(412, "ETag doesn't match")
                            }
                            Some((_, v)) => {
                                let next = v + 1;
                                profiles.insert(project, (body, next));
                                ok(json!({}), None)
                            }
                        },
                        _ => error(404, "not found"),
                    }
                }
            },
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        tokio::spawn(async move { axum::serve(listener, app).await.expect("serve") });
        (format!("http://{addr}"), seen, profiles)
    }

    fn record(epoch: i64) -> PlaneRecord {
        PlaneRecord {
            id: "6f1c1a44-0d1e-4f7e-9a51-0a6f5c1e2b33".into(),
            epoch,
        }
    }

    /// Against Incus's own rules: the record is absent, created once (a second create is a
    /// race, not an error), read back with its tag, replaced with that tag, and a replace with
    /// the old tag is a race. The requests carry the profile and `If-Match` as Incus expects.
    #[tokio::test]
    async fn the_record_is_created_once_and_replaced_only_with_a_current_tag() {
        let (base, seen, _) = fake_incus().await;
        let p = Provider::Incus(IncusClient::plain_for_tests(&base));
        assert_eq!(p.plane_record("apelora").await, Ok(PlaneRead::Absent));
        assert_eq!(
            p.write_plane_record("apelora", &record(1), PlaneWrite::Create)
                .await,
            Ok(PlaneWritten::Written)
        );
        assert_eq!(
            p.write_plane_record("apelora", &record(1), PlaneWrite::Create)
                .await,
            Ok(PlaneWritten::Raced),
            "a profile that exists is a race lost"
        );
        let PlaneRead::Present { record: got, etag } =
            p.plane_record("apelora").await.expect("read")
        else {
            panic!("present");
        };
        assert_eq!(got, Ok(record(1)));
        let etag = etag.expect("Incus tags a profile");
        assert_eq!(
            p.write_plane_record("apelora", &record(2), PlaneWrite::Replace { etag: &etag })
                .await,
            Ok(PlaneWritten::Written)
        );
        assert_eq!(
            p.write_plane_record("apelora", &record(3), PlaneWrite::Replace { etag: &etag })
                .await,
            Ok(PlaneWritten::Raced),
            "the tag read before the last write is stale"
        );
        assert!(matches!(
            p.plane_record("apelora").await,
            Ok(PlaneRead::Present {
                record: Ok(PlaneRecord { epoch: 2, .. }),
                ..
            })
        ));
        // Another project has its own record.
        assert_eq!(p.plane_record("apelora-lab").await, Ok(PlaneRead::Absent));

        let seen = seen.lock().expect("log").clone();
        let (_, path, _, body) = &seen[1];
        assert_eq!(path, "/1.0/profiles?project=apelora");
        assert_eq!(body["name"], "apelora-plane");
        assert_eq!(body["config"][PLANE_ID_KEY], record(1).id);
        assert_eq!(body["config"][PLANE_EPOCH_KEY], "1");
        assert_eq!(body["devices"], json!({}));
        let (method, path, if_match, body) = &seen[4];
        assert_eq!(method, "PUT");
        assert_eq!(path, "/1.0/profiles/apelora-plane?project=apelora");
        assert_eq!(if_match.as_deref(), Some(etag.as_str()));
        assert_eq!(body["config"][PLANE_EPOCH_KEY], "2");
    }

    /// A project that Incus does not have, or that this identity cannot reach, is an error the
    /// worker reports, not a race to retry: nothing else could have written the record there.
    #[tokio::test]
    async fn a_record_cannot_be_created_in_a_project_incus_does_not_have() {
        let (base, _, _) = fake_incus().await;
        let p = Provider::Incus(IncusClient::plain_for_tests(&base));
        assert_eq!(p.plane_record("gone").await, Ok(PlaneRead::Absent));
        let written = p
            .write_plane_record("gone", &record(1), PlaneWrite::Create)
            .await;
        assert!(
            matches!(written, Err(AdapterError::NotFound(_))),
            "{written:?}"
        );
    }

    /// A profile without the keys, or with an epoch that is not a whole number from 1, is
    /// reported as unreadable rather than taken as a record.
    #[test]
    fn a_record_with_missing_or_odd_keys_is_unreadable() {
        let config = |pairs: &[(&str, &str)]| {
            pairs
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect::<BTreeMap<_, _>>()
        };
        assert_eq!(
            record_from_config(&config(&[(PLANE_ID_KEY, "x"), (PLANE_EPOCH_KEY, " 7 ")])),
            Ok(PlaneRecord {
                id: "x".into(),
                epoch: 7
            })
        );
        for bad in [
            config(&[]),
            config(&[(PLANE_ID_KEY, "x")]),
            config(&[(PLANE_EPOCH_KEY, "1")]),
            config(&[(PLANE_ID_KEY, " "), (PLANE_EPOCH_KEY, "1")]),
            config(&[(PLANE_ID_KEY, "x"), (PLANE_EPOCH_KEY, "0")]),
            config(&[(PLANE_ID_KEY, "x"), (PLANE_EPOCH_KEY, "two")]),
        ] {
            assert!(record_from_config(&bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn the_record_project_comes_from_the_settings() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |k: &str| {
                pairs
                    .iter()
                    .find(|(n, _)| *n == k)
                    .map(|(_, v)| (*v).to_owned())
            }
        };
        assert_eq!(record_project_from_env(env(&[])), Ok("apelora".into()));
        assert_eq!(
            record_project_from_env(env(&[("APELORA_DEPLOY_PROJECTS", " ,lab, apelora")])),
            Ok("lab".into())
        );
        assert_eq!(
            record_project_from_env(env(&[("APELORA_DEPLOY_PROJECTS", "")])),
            Ok("apelora".into())
        );
        assert_eq!(
            record_project_from_env(env(&[
                ("APELORA_DEPLOY_PROJECTS", "lab"),
                ("APELORA_PLANE_PROJECT", "ops")
            ])),
            Ok("ops".into())
        );
        assert!(
            record_project_from_env(env(&[("APELORA_PLANE_PROJECT", "Bad_Name")]))
                .is_err_and(|e| e.starts_with("APELORA_PLANE_PROJECT"))
        );
        assert_eq!(
            sector_record_project(&["shop".into(), "accounts".into()]),
            Some("accounts".into())
        );
        assert_eq!(sector_record_project(&[]), None);
    }

    /// The mock keeps the record the same way: one create, tags that change on every write.
    #[tokio::test]
    async fn the_mock_models_the_record_and_its_tag() {
        let m = MockIncus::default();
        let p = Provider::Mock(m.clone());
        assert_eq!(p.plane_record("apelora").await, Ok(PlaneRead::Absent));
        assert_eq!(
            p.write_plane_record("apelora", &record(1), PlaneWrite::Create)
                .await,
            Ok(PlaneWritten::Written)
        );
        assert_eq!(
            p.write_plane_record("apelora", &record(1), PlaneWrite::Create)
                .await,
            Ok(PlaneWritten::Raced)
        );
        let PlaneRead::Present {
            etag: Some(etag), ..
        } = p.plane_record("apelora").await.expect("read")
        else {
            panic!("present with a tag");
        };
        // Another writer changes it: the tag read before is stale.
        m.put_plane_config("apelora", record_config(&record(5)));
        assert_eq!(
            p.write_plane_record("apelora", &record(2), PlaneWrite::Replace { etag: &etag })
                .await,
            Ok(PlaneWritten::Raced)
        );
        assert_eq!(m.plane_config("apelora"), Some(record_config(&record(5))));
        m.set_plane_unreachable(true);
        assert!(matches!(
            p.plane_record("apelora").await,
            Err(AdapterError::Connectivity(_))
        ));
    }
}
