// SPDX-License-Identifier: AGPL-3.0-only
//! Discover console programs without executing guest code before approval.
use super::{ANSWER_LIMIT, IncusClient, file_query, unsent};
use crate::{AdapterError, Provider};
use apelora_domain::{Instance, access::SessionKind, is_valid_name};
use reqwest::{Method, Response, header::HeaderMap};

impl Provider {
    /// Given an observed, authorized Linux instance, return only a server-selected
    /// absolute path. Never execute a path supplied by the guest or browser.
    pub async fn console_program(
        &self,
        instance: &Instance,
        kind: SessionKind,
        uid: u32,
        gid: u32,
    ) -> Result<Option<&'static str>, AdapterError> {
        if !instance.managed
            || instance.unreachable
            || instance.status != "Running"
            || !is_valid_name(&instance.name)
            || !is_valid_name(&instance.project)
        {
            return Err(AdapterError::InvalidConfig("invalid console target".into()));
        }
        let alternatives: &[&'static str] = match kind {
            SessionKind::Terminal => &["/usr/bin/sh", "/bin/bash", "/bin/ash", "/bin/dash"],
            SessionKind::ValkeyCli => &["/usr/bin/valkey-cli"],
            SessionKind::Psql => &["/usr/local/bin/psql"],
            SessionKind::Mysql => &["/usr/local/bin/mysql", "/usr/bin/mariadb"],
            SessionKind::Powershell | SessionKind::Rdp => return Ok(None),
        };
        let Some(program) = kind.command().and_then(|cmd| cmd.first()) else {
            return Ok(None);
        };
        let Provider::Incus(client) = self else {
            return Ok((kind == SessionKind::Terminal).then_some(*program));
        };
        for path in std::iter::once(program).chain(alternatives) {
            if client
                .executable(&instance.project, &instance.name, path, uid, gid)
                .await?
            {
                return Ok(Some(*path));
            }
        }
        Ok(None)
    }
}

fn invalid() -> AdapterError {
    AdapterError::Decode("cannot verify console program metadata".into())
}

fn executable_bits(headers: &HeaderMap, uid: u32, gid: u32) -> Result<bool, AdapterError> {
    let get = |key| {
        headers
            .get(key)
            .and_then(|v| v.to_str().ok())
            .ok_or_else(invalid)
    };
    let mode = u32::from_str_radix(get("x-incus-mode")?, 8).map_err(|_| invalid())?;
    let owner: u32 = get("x-incus-uid")?.parse().map_err(|_| invalid())?;
    let group: u32 = get("x-incus-gid")?.parse().map_err(|_| invalid())?;
    let mask = if uid == 0 {
        0o111
    } else if uid == owner {
        0o100
    } else if gid == group {
        0o010
    } else {
        0o001
    };
    Ok(mode & mask != 0)
}

// Incus reports absolute link targets. Follow only expected binary directories and
// the packaged PostgreSQL wrapper, with no traversal, query or control characters.
fn binary_target(path: &str) -> bool {
    if path == "/usr/share/postgresql-common/pg_wrapper" {
        return true;
    }
    path.rsplit_once('/').is_some_and(|(dir, name)| {
        matches!(
            dir,
            "/bin" | "/usr/bin" | "/usr/local/bin" | "/etc/alternatives"
        ) && !matches!(name, "" | "." | "..")
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
    })
}

impl IncusClient {
    async fn program_file(
        &self,
        project: &str,
        name: &str,
        path: &str,
        method: Method,
    ) -> Result<Response, AdapterError> {
        let query = file_query(path, project);
        let query = query.as_str();
        let method = &method;
        self.across(true, |ep| async move {
            ep.http
                .request(
                    method.clone(),
                    format!("{}/1.0/instances/{name}/files?{query}", ep.base),
                )
                .send()
                .await
                .map_err(|e| unsent("console program metadata", ANSWER_LIMIT, e))
        })
        .await
    }

    async fn executable(
        &self,
        project: &str,
        name: &str,
        path: &str,
        uid: u32,
        gid: u32,
    ) -> Result<bool, AdapterError> {
        let mut path = path.to_owned();
        for _ in 0..4 {
            let head = self
                .program_file(project, name, &path, Method::HEAD)
                .await?;
            match head.status().as_u16() {
                404 => return Ok(false),
                200 => (),
                status => {
                    return Err(AdapterError::Api {
                        status,
                        message: "cannot inspect console program".into(),
                    });
                }
            }
            match head
                .headers()
                .get("x-incus-type")
                .and_then(|h| h.to_str().ok())
            {
                Some("file") => return executable_bits(head.headers(), uid, gid),
                Some("directory") => return Ok(false),
                Some("symlink") => (),
                _ => return Err(invalid()),
            }
            // Read only a link, never download a binary. Recheck type in case of replacement.
            let mut link = self.program_file(project, name, &path, Method::GET).await?;
            if link.status() == 404 {
                return Ok(false);
            }
            if link.status() != 200
                || link
                    .headers()
                    .get("x-incus-type")
                    .is_none_or(|v| v != "symlink")
            {
                return Err(invalid());
            }
            let mut bytes = Vec::new();
            while let Some(chunk) = link.chunk().await.map_err(|_| invalid())? {
                if bytes.len() + chunk.len() > 256 {
                    return Err(invalid());
                }
                bytes.extend_from_slice(&chunk);
            }
            path = String::from_utf8(bytes).map_err(|_| invalid())?;
            if !binary_target(&path) {
                return Ok(false);
            }
        }
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn checks_the_configured_user_and_group_and_limits_links() {
        let mut h = HeaderMap::new();
        assert!(executable_bits(&h, 1000, 1000).is_err());
        h.insert("x-incus-mode", "0750".parse().expect("valid metadata"));
        h.insert("x-incus-uid", "1".parse().expect("valid metadata"));
        h.insert("x-incus-gid", "2".parse().expect("valid metadata"));
        assert!(executable_bits(&h, 1, 1000).expect("valid metadata"));
        assert!(executable_bits(&h, 1000, 2).expect("valid metadata"));
        assert!(!executable_bits(&h, 1000, 1000).expect("valid metadata"));
        h.insert("x-incus-mode", "0644".parse().expect("valid metadata"));
        assert!(!executable_bits(&h, 0, 0).expect("valid metadata"));
        assert!(binary_target("/bin/busybox"));
        assert!(binary_target("/usr/bin/dash"));
        for path in [
            "/bin/..",
            "/etc/passwd",
            "/bin/../etc/passwd",
            "/bin/sh?project=x",
            "/proc/self/exe",
        ] {
            assert!(!binary_target(path));
        }
    }

    #[tokio::test]
    async fn metadata_only_for_binaries_and_bounded_link_resolution() {
        use axum::{
            Router,
            http::{StatusCode, Uri},
            response::IntoResponse,
        };
        let app = Router::new().fallback(|method: Method, uri: Uri| async move {
            let file = [
                ("x-incus-type", "file"),
                ("x-incus-mode", "0755"),
                ("x-incus-uid", "0"),
                ("x-incus-gid", "0"),
            ];
            let link = [("x-incus-type", "symlink")];
            assert_eq!(uri.path(), "/1.0/instances/cache/files");
            match (method, uri.query().unwrap_or_default()) {
                (Method::HEAD, "path=%2Fbin%2Fsh&project=shop") => link.into_response(),
                (Method::GET, "path=%2Fbin%2Fsh&project=shop") => {
                    (link, "/bin/dash").into_response()
                }
                (
                    Method::HEAD,
                    "path=%2Fbin%2Fdash&project=shop"
                    | "path=%2Fusr%2Flocal%2Fbin%2Fpsql&project=shop"
                    | "path=%2Fusr%2Fbin%2Fmysql&project=shop",
                ) => file.into_response(),
                (Method::HEAD, "path=%2Fbin%2Floop&project=shop") => link.into_response(),
                (Method::GET, "path=%2Fbin%2Floop&project=shop") => {
                    (link, "/bin/loop").into_response()
                }
                (Method::HEAD, "path=%2Fusr%2Fbin%2Fpsql&project=shop") => {
                    StatusCode::NOT_FOUND.into_response()
                }
                (Method::HEAD, _) => StatusCode::FORBIDDEN.into_response(),
                _ => StatusCode::METHOD_NOT_ALLOWED.into_response(),
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("listen");
        let base = format!("http://{}", listener.local_addr().expect("address"));
        let task = tokio::spawn(async move { axum::serve(listener, app).await.expect("fixture") });
        let client = IncusClient::plain_for_tests(&base);
        assert!(
            client
                .executable("shop", "cache", "/bin/sh", 1000, 1000)
                .await
                .expect("link")
        );
        assert!(
            !client
                .executable("shop", "cache", "/bin/loop", 1000, 1000)
                .await
                .expect("cycle")
        );
        let mut i: Instance = serde_json::from_value(serde_json::json!({
            "name":"cache", "project":"shop", "status":"Running","managed":true,
            "kind":"container","location":"test","architecture":"aarch64","description":""
        }))
        .expect("instance");
        let provider = Provider::Incus(client);
        for (kind, path) in [
            (SessionKind::Psql, "/usr/local/bin/psql"),
            (SessionKind::Mysql, "/usr/bin/mysql"),
        ] {
            assert_eq!(
                provider
                    .console_program(&i, kind, 1000, 1000)
                    .await
                    .expect("executable"),
                Some(path)
            );
        }
        assert!(
            provider
                .console_program(&i, SessionKind::ValkeyCli, 1000, 1000)
                .await
                .is_err()
        );
        i.managed = false;
        assert!(
            provider
                .console_program(&i, SessionKind::Mysql, 1000, 1000)
                .await
                .is_err()
        );
        task.abort();
    }
}
