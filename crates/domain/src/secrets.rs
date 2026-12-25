// SPDX-License-Identifier: AGPL-3.0-only
//! What a module says about the secrets it needs (ADR 0033): which secret of its application, in
//! which file, and who may read that file. Never a value.

use serde::{Deserialize, Serialize};

use crate::InstanceKind;
use crate::storage::VolumeMount;

/// The directory in an instance that holds its secrets, one file each.
pub const SECRETS_DIR: &str = "/etc/apelora/secrets";
const MAX_SECRETS: usize = 16;
/// The largest id a file may belong to: what an unprivileged container maps.
const MAX_ID: u32 = 65_535;

/// One secret of the application, delivered as a file before the instance starts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "utoipa", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct SecretFile {
    /// The secret's name in the application.
    pub secret: String,
    /// The file's name in `/etc/apelora/secrets`: letters, digits, `.`, `_` and `-`.
    pub file: String,
    /// The user in the instance who may read it; nobody but root can otherwise.
    #[serde(default)]
    pub uid: u32,
    /// The file's group. The group gets no access.
    #[serde(default)]
    pub gid: u32,
    /// Which value the instance is made with. Set by the control plane, so that a replaced secret
    /// makes the instance outdated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

/// Whether `name` can name a secret. The same rule as the store's.
pub fn valid_secret_name(name: &str) -> bool {
    let plain = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit();
    name.len() <= 63
        && name.starts_with(plain)
        && name.chars().all(|c| plain(c) || "._-".contains(c))
}

/// Whether `file` is a plain file name: it becomes the last part of a path.
fn valid_file_name(file: &str) -> bool {
    let plain = |c: char| c.is_ascii_alphanumeric();
    file.len() <= 63
        && file.starts_with(plain)
        && file.chars().all(|c| plain(c) || "._-".contains(c))
}

/// Checks a module's secrets before anything is created.
pub fn validate_secrets(
    kind: InstanceKind,
    secrets: &[SecretFile],
    volumes: &[VolumeMount],
) -> Result<(), String> {
    if secrets.is_empty() {
        return Ok(());
    }
    if kind != InstanceKind::Container {
        return Err("secrets are delivered to containers only, not to virtual machines".into());
    }
    if secrets.len() > MAX_SECRETS {
        return Err(format!("at most {MAX_SECRETS} secrets per module"));
    }
    let mut files = std::collections::BTreeSet::new();
    for s in secrets {
        if !valid_secret_name(&s.secret) {
            // The name is not repeated: somebody may have put the value there.
            return Err("a secret's name is not valid".into());
        }
        if !valid_file_name(&s.file) {
            return Err(format!("invalid file name for a secret: {:?}", s.file));
        }
        if !files.insert(s.file.as_str()) {
            return Err(format!("two secrets use the file {}", s.file));
        }
        if s.uid > MAX_ID || s.gid > MAX_ID {
            return Err(format!(
                "the secret file {}: uid and gid are at most {MAX_ID}",
                s.file
            ));
        }
    }
    // A volume mounted over the directory would hide the files once the instance runs.
    if let Some(p) = volumes.iter().filter_map(|v| v.path.as_deref()).find(|p| {
        let p = p.trim_end_matches('/');
        format!("{SECRETS_DIR}/").starts_with(&format!("{p}/"))
            || p.starts_with(&format!("{SECRETS_DIR}/"))
    }) {
        return Err(format!(
            "a volume mounted at {p} would hide the module's secrets in {SECRETS_DIR}"
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(secret: &str, file: &str) -> SecretFile {
        SecretFile {
            secret: secret.into(),
            file: file.into(),
            uid: 999,
            gid: 999,
            version: None,
        }
    }

    fn mounted(path: &str) -> VolumeMount {
        serde_json::from_value(serde_json::json!({
            "name": "data", "sizeMib": 1024, "path": path, "class": "data-local"
        }))
        .expect("volume")
    }

    #[test]
    fn a_secret_file_stays_in_its_directory_and_is_not_hidden_by_a_volume() {
        let c = InstanceKind::Container;
        assert_eq!(
            validate_secrets(c, &[file("db", "password")], &[mounted("/var/lib/data")]),
            Ok(())
        );
        for bad in ["", "..", ".x", "a/b", "../passwd", "a b", "a\0"] {
            assert!(
                validate_secrets(c, &[file("db", bad)], &[]).is_err(),
                "{bad:?}"
            );
        }
        for path in [
            "/etc",
            "/etc/apelora/",
            "/etc/apelora/secrets",
            "/etc/apelora/secrets/x",
        ] {
            assert!(
                validate_secrets(c, &[file("db", "password")], &[mounted(path)]).is_err(),
                "{path}"
            );
        }
        assert!(validate_secrets(c, &[file("DB", "password")], &[]).is_err());
        assert!(validate_secrets(c, &[file("a", "x"), file("b", "x")], &[]).is_err());
        let root_of_the_host = SecretFile {
            uid: 100_000,
            ..file("db", "password")
        };
        assert!(validate_secrets(c, &[root_of_the_host], &[]).is_err());
        assert!(
            validate_secrets(InstanceKind::VirtualMachine, &[file("db", "password")], &[])
                .is_err_and(|e| e.contains("virtual machines"))
        );
    }
}
