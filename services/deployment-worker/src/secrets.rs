// SPDX-License-Identifier: AGPL-3.0-only
//! Opens the secrets of an application for an instance that needs them (ADR 0033). Values exist
//! only on the way from the database to the instance's files: they are never logged, and never
//! part of a job, an outcome or an error.

use std::path::Path;

use apelora_domain::InstanceSpec;
use apelora_incus_adapter::SecretFileContent;
use apelora_persistence::secrets::{Keys, sealed};
use apelora_persistence::{Pool, StoreError};

pub(crate) const KEY_FILE: &str = "APELORA_SECRET_KEY_FILE";

/// Where the keys come from: `None` when no key file is set, an error when it cannot be used.
/// `Sync`, so a job that holds one can move between threads.
pub type KeySource<'a> = &'a (dyn Fn() -> Result<Option<Keys>, String> + Sync);

/// The keys in `APELORA_SECRET_KEY_FILE`, read each time, so a new key needs no restart.
pub fn keys_from_env() -> Result<Option<Keys>, String> {
    match std::env::var(KEY_FILE) {
        Ok(p) if !p.trim().is_empty() => Keys::load(Path::new(p.trim()))
            .map(Some)
            .map_err(|e| format!("{KEY_FILE}: {e}")),
        _ => Ok(None),
    }
}

/// The secret files of `spec` with the newest value of each secret. The inner error says why the
/// instance cannot have them, in words for the person who deployed it; trying again does not help
/// until somebody changed something.
pub(crate) async fn open(
    pool: &Pool,
    keys: KeySource<'_>,
    spec: &InstanceSpec,
) -> Result<Result<Vec<SecretFileContent>, String>, StoreError> {
    if spec.secrets.is_empty() {
        return Ok(Ok(Vec::new()));
    }
    let Some(owner) = &spec.owner else {
        return Ok(Err(
            "secrets belong to an application; this instance has none".into(),
        ));
    };
    let keys = match keys() {
        Ok(Some(k)) => k,
        Ok(None) => {
            return Ok(Err(format!(
                "module {} needs secrets, but this worker has no key file ({KEY_FILE})",
                owner.module
            )));
        }
        Err(e) => return Ok(Err(e)),
    };
    let Some(app) =
        apelora_persistence::lifecycle::application_row(pool, &owner.application).await?
    else {
        return Ok(Err(format!(
            "application {} does not exist any more",
            owner.application
        )));
    };
    let mut files = Vec::with_capacity(spec.secrets.len());
    for s in &spec.secrets {
        let Some((place, stored)) = sealed(pool, app.id, &s.secret).await? else {
            return Ok(Err(format!(
                "secret {} of application {} is not set",
                s.secret, owner.application
            )));
        };
        match keys.open(&place, &stored) {
            Ok(v) => files.push(SecretFileContent {
                file: s.file.clone(),
                uid: s.uid,
                gid: s.gid,
                content: v.0,
            }),
            Err(e) => {
                return Ok(Err(format!(
                    "secret {} of application {}: {e}",
                    s.secret, owner.application
                )));
            }
        }
    }
    Ok(Ok(files))
}

#[cfg(test)]
#[path = "secrets_tests.rs"]
mod tests;
