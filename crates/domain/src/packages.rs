// SPDX-License-Identifier: AGPL-3.0-only
//! Extra packages of a module: names from the design that the deployment worker installs inside
//! the running instance with the distribution's own package manager (ADR 0039). Packages are only
//! ever added: one taken out of the design stays installed until the instance is rebuilt.

use crate::{ImageProtocol, InstanceSpec};

/// Instance config key with the packages Apelora has installed, separated by spaces. A rebuild
/// clears it, because the packages were on the root disk it replaces.
pub const PACKAGES_KEY: &str = "user.apelora.packages";

/// Most packages one module may list.
pub const MAX_PACKAGES: usize = 50;
/// Most characters of a package name.
pub const MAX_PACKAGE_NAME: usize = 100;

/// Whether `name` is a plain package name. The names become arguments of a package manager, so
/// none may become an option (`-y`), a path or URL, a package file, a pattern, a group (`@a`), or
/// the trailing `-` with which one of them removes a package. `a=1` and `a:i386` are refused too.
/// dnf still reads a version or an architecture in `a-1.2` and `a.i686`, which cannot be told from
/// a name; that changes only the module's own system.
pub fn is_valid_package(name: &str) -> bool {
    name.len() <= MAX_PACKAGE_NAME
        && name.starts_with(|c: char| c.is_ascii_alphanumeric())
        && !name.ends_with('-')
        && ![".rpm", ".deb", ".apk"]
            .iter()
            .any(|file| name.ends_with(file))
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'+' | b'-'))
}

/// Checks the packages of a spec: plain names, not too many, and an image that has a package
/// manager to install them with.
pub fn validate(spec: &InstanceSpec) -> Result<(), String> {
    if spec.packages.is_empty() {
        return Ok(());
    }
    if spec.source.protocol == ImageProtocol::Oci {
        return Err(
            "extra packages are installed in system containers and virtual machines only; an application container runs its image as it is"
                .into(),
        );
    }
    if spec.packages.len() > MAX_PACKAGES {
        return Err(format!("at most {MAX_PACKAGES} extra packages per module"));
    }
    if let Some(bad) = spec.packages.iter().find(|p| !is_valid_package(p)) {
        return Err(format!(
            "invalid package name {bad:?}: use the name only, letters, digits and . _ + - (at most {MAX_PACKAGE_NAME}), without a version, an option or a path"
        ));
    }
    Ok(())
}

/// The packages of `wanted` that are not in `installed`, each once, in the design's order.
pub fn missing(wanted: &[String], installed: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for p in wanted {
        if !installed.contains(p) && !out.contains(p) {
            out.push(p.clone());
        }
    }
    out
}

/// The packages an instance's [`PACKAGES_KEY`] names.
pub fn installed(label: Option<&str>) -> Vec<String> {
    label
        .unwrap_or_default()
        .split_ascii_whitespace()
        .map(str::to_owned)
        .collect()
}

/// The [`PACKAGES_KEY`] of an instance that had `before` once `added` are installed too.
pub fn label(before: &[String], added: &[String]) -> String {
    let all: std::collections::BTreeSet<&str> =
        before.iter().chain(added).map(String::as_str).collect();
    all.into_iter().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn only_plain_package_names_are_accepted() {
        for good in [
            "htop",
            "g++",
            "libstdc++6",
            "python3.12",
            "openssh-server",
            "0ad",
            "ca-certificates",
            "NetworkManager",
            "xorg-x11-fonts_misc",
        ] {
            assert!(is_valid_package(good), "{good}");
        }
        let long = "a".repeat(MAX_PACKAGE_NAME + 1);
        for bad in [
            "",
            "-y",
            "--allow-downgrades",
            "nginx-",
            "nginx=1.2",
            "nginx:i386",
            "nginx/stable",
            "/etc/passwd",
            "./x.deb",
            "x.rpm",
            "tool.apk",
            "https://example.test/x.rpm",
            "*",
            "lib*",
            "@development",
            "!nginx",
            "~nmutt",
            "a b",
            "a;b",
            "$(id)",
            "a\nb",
            "ngïnx",
            long.as_str(),
        ] {
            assert!(!is_valid_package(bad), "{bad:?}");
        }
    }

    #[test]
    fn what_is_missing_is_what_the_label_does_not_name() {
        let had = installed(Some("curl htop"));
        assert_eq!(
            missing(&names(&["git", "htop", "git", "jq"]), &had),
            names(&["git", "jq"])
        );
        assert_eq!(missing(&names(&["curl"]), &had), names(&[]));
        assert_eq!(label(&had, &names(&["git", "curl"])), "curl git htop");
        assert_eq!(installed(None), names(&[]));
        assert_eq!(installed(Some("")), names(&[]));
    }
}
