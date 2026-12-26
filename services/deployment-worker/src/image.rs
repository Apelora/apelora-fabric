// SPDX-License-Identifier: AGPL-3.0-only
//! The image of a rebuild is brought to the instance's server before the instance is stopped.
//!
//! Incus rebuilds only a stopped instance and downloads the image while it does, so a module that
//! runs as one instance was down for the whole download, and a registry that did not answer was
//! found out only after the stop. Apelora's Incus identity may not add images by themselves (they
//! live in a project it has no rights in). So a placeholder instance is created from the image on
//! the same server, never started, and deleted: Incus keeps the image as it keeps any it
//! downloaded for an instance, uses it for the rebuild and removes it when it is not used any more.

use apelora_domain::InstanceSpec;
use apelora_incus_adapter::{
    AdapterError, InstanceState, OperationOutcome, Provider, RegistryLogin,
};
use apelora_persistence::{ClaimedJob, Pool, record_operation};
use sha2::{Digest as _, Sha256};

use crate::lifecycle::{Failure, OPERATION_BUDGET, remove};

/// Whether a rebuild of `now` to `spec` needs another image.
pub(crate) fn needed(spec: &InstanceSpec, now: &InstanceState) -> bool {
    let want = apelora_domain::plan::spec_fingerprint(spec);
    now.built_from.as_deref().is_none_or(|b| {
        apelora_domain::plan::outdated_parts(b, &want)
            .iter()
            .any(|p| p == "image")
    })
}

/// An instance that only holds the image of `spec`: the same name for every attempt, so that one
/// left behind by a worker that ended is found and removed by the next.
fn placeholder(spec: &InstanceSpec) -> InstanceSpec {
    let id: String = Sha256::digest(format!("{}/{}", spec.project, spec.name))
        .iter()
        .take(8)
        .map(|b| format!("{b:02x}"))
        .collect();
    InstanceSpec {
        name: format!("apelora-image-{id}"),
        // Projects with a quota want both; it never runs, so it takes as little of it as it can.
        config: [("limits.cpu", "1"), ("limits.memory", "128MiB")]
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .into(),
        start: false,
        owner: None,
        network: None,
        volumes: Vec::new(),
        secrets: Vec::new(),
        ..spec.clone()
    }
}

/// Whether Incus's answer says that the image cannot be had, rather than that there is no room or
/// no right for one more instance.
fn about_the_image(message: &str) -> bool {
    let m = message.to_ascii_lowercase();
    m.contains("image") && !m.contains("reached maximum")
}

/// Brings the image of `spec` to the server of the running instance `now`. An image that cannot be
/// had is an error, and the instance is left running. Where the placeholder itself is refused (a
/// quota, for example), the rebuild goes on and downloads the image while the instance is stopped.
pub(crate) async fn bring(
    pool: &Pool,
    provider: &Provider,
    job: &ClaimedJob,
    worker: &str,
    spec: &InstanceSpec,
    now: &InstanceState,
    login: Option<&RegistryLogin>,
) -> Result<(), Failure> {
    let hold = placeholder(spec);
    let (project, name) = (spec.project.as_str(), spec.name.as_str());
    let member = Some(now.location.as_str()).filter(|m| !m.is_empty() && *m != "none");
    let tidy = async || {
        if let Err(why) = remove(provider, project, &hold.name).await {
            tracing::warn!(instance = %format!("{project}/{}", hold.name), error = %why, "the placeholder that brought an image could not be removed; the next update of the module removes it");
        }
    };
    tidy().await;
    let refused = match provider.create_instance_on(&hold, member, login).await {
        Ok(op) => {
            record_operation(pool, job, worker, Some(&op)).await?;
            tracing::info!(incus_operation = %op, instance = %format!("{project}/{name}"), image = %spec.source.alias, "bringing the image before the instance is stopped");
            let done = provider.wait_operation(&op, OPERATION_BUDGET).await?;
            if matches!(done, OperationOutcome::StillRunning) {
                // The next attempt waits for it.
                return Err(Failure::Retry(format!(
                    "the image of {project}/{name} is still being downloaded; the instance keeps running meanwhile"
                )));
            }
            record_operation(pool, job, worker, None).await?;
            tidy().await;
            match done {
                OperationOutcome::Failed(e) => e,
                _ => return Ok(()),
            }
        }
        Err(AdapterError::Api { message, .. }) => message,
        Err(e) => return Err(e.into()),
    };
    if about_the_image(&refused) {
        return Err(Failure::Retry(format!(
            "the new image of {project}/{name} cannot be had, and the instance keeps running as it is: {}",
            crate::registry::explain(&refused)
        )));
    }
    tracing::warn!(instance = %format!("{project}/{name}"), error = %refused, "the image could not be brought ahead; it is downloaded while the instance is stopped");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_answer_about_the_image_keeps_an_update_from_going_on() {
        for (message, image) in [
            (
                "Failed getting remote image info: Failed to run: skopeo inspect: manifest unknown",
                true,
            ),
            ("Failed creating instance from image: no space left", true),
            (
                "Reached maximum number of instances in project \"image-lab\"",
                false,
            ),
            ("This cluster member cannot be targeted", false),
        ] {
            assert_eq!(about_the_image(message), image, "{message}");
        }
    }
}
