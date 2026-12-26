// SPDX-License-Identifier: AGPL-3.0-only
//! The account at an image's registry (ADR 0035): the one of the organisation the application
//! belongs to. It is opened when Incus is asked for the image, and is never logged and never part
//! of a job, an outcome or an error.

use apelora_domain::{ImageProtocol, InstanceSpec};
use apelora_incus_adapter::RegistryLogin;
use apelora_persistence::{Pool, StoreError, registry_accounts};

use crate::secrets::{KEY_FILE, KeySource};

/// The account for the image of `spec`; `None` when its organisation has none at that registry.
/// The inner error says why one that is there cannot be used: without it the image would be
/// refused, or be counted for this whole installation at a registry that limits downloads.
pub(crate) async fn login(
    pool: &Pool,
    keys: KeySource<'_>,
    spec: &InstanceSpec,
) -> Result<Result<Option<RegistryLogin>, String>, StoreError> {
    let Some(owner) = spec
        .owner
        .as_ref()
        .filter(|_| spec.source.protocol == ImageProtocol::Oci)
    else {
        return Ok(Ok(None));
    };
    let server = apelora_domain::images::normalise(&spec.source.server);
    // Not needed at a mirror, so an account that does not open must not stop the job either.
    if !apelora_incus_adapter::takes_an_account(&server) {
        return Ok(Ok(None));
    }
    let Some(stored) = registry_accounts::of_application(pool, &owner.application, &server).await?
    else {
        return Ok(Ok(None));
    };
    let whose = format!("the account of {} at {server}", stored.organization);
    Ok(match keys() {
        Ok(Some(k)) => stored
            .open(&k)
            .map(|a| {
                Some(RegistryLogin {
                    username: a.username,
                    password: a.password,
                })
            })
            .map_err(|e| format!("{whose}: {e}")),
        Ok(None) => Err(format!(
            "{whose} cannot be used: this worker has no key file ({KEY_FILE})"
        )),
        Err(e) => Err(e),
    })
}

/// Incus's message, with what to do when it is about a registry that wanted a sign-in.
pub(crate) fn explain(message: &str) -> String {
    let m = message.to_ascii_lowercase();
    let about_an_image = m.contains("skopeo") || m.contains("docker://");
    if about_an_image
        && [
            "authentication required",
            "unauthorized",
            "access to the resource is denied",
        ]
        .iter()
        .any(|w| m.contains(w))
    {
        format!(
            "the registry wants a sign-in, or refuses the account it was given: check the organisation's registry accounts in the Fabric Console ({message})"
        )
    } else {
        message.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::explain;

    #[test]
    fn a_registry_that_wants_a_sign_in_is_told_from_other_refusals() {
        // As Incus 7.8 answers it.
        let refused = "Incus API error 500: POST /1.0/instances?project=apelora: Failed to run: skopeo --insecure-policy inspect docker://registry.example/acme/shop:1 --no-tags: exit status 1 (Error: reading manifest 1 in registry.example/acme/shop: authentication required)";
        let said = explain(refused);
        assert!(said.contains("registry accounts in the Fabric Console"));
        assert!(said.contains(refused), "Incus's own words stay");
        for other in [
            "Incus API error 403: POST /1.0/instances: Unauthorized",
            "Failed to run: skopeo inspect: manifest unknown",
        ] {
            assert_eq!(explain(other), other);
        }
    }
}
