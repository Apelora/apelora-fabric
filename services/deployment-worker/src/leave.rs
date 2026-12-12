// SPDX-License-Identifier: AGPL-3.0-only
//! A replica leaves its service addresses before it is stopped and deleted.
//!
//! OVN sends a load balancer's requests to every backend it lists. Deleting a replica that is
//! still listed fails the requests it is sent until a later network sync removes it (A12,
//! 2026-12-12: scaling back from eight replicas to two deleted six backends at once, and
//! requests failed in the seconds before the sync). So an `instance.delete` of an
//! application's replica that is still a backend first drains it (the same drain an evacuation
//! uses, which the sync leaves out), queues a sync of the application and waits, without using
//! an attempt, until the replica is no longer listed; then it waits [`LEAVE_GRACE`] for OVN to
//! apply the change and deletes. If the replica is the only backend there is nothing to send
//! its requests to instead, and if OVN's health check calls it offline it is sent nothing: it
//! is deleted at once. A replica that does not leave within
//! [`LEAVE_WAIT`] (the sync keeps failing) is deleted anyway, with a warning. The replicas of an
//! application that is being removed from the project (no deployment recorded there) are
//! deleted at once: the removal's own sync takes the service addresses away.

use std::time::Duration;

use apelora_domain::network::network_name;
use apelora_incus_adapter::{AdapterError, Provider};
use apelora_persistence::drains::{Drain, drain, drained_secs_ago};
use apelora_persistence::{ClaimedJob, JobOrigin, Outcome, Pool, StoreError};

/// Who records the drain of a replica that is about to be deleted.
pub(crate) const LEAVE_BY: &str = "instance.delete";
/// How long a delete waits for its replica to leave its service addresses.
pub(crate) const LEAVE_WAIT: Duration = Duration::from_secs(60);
/// How often it looks.
const LEAVE_LOOK_SECS: u32 = 2;
/// How long OVN gets to apply the load balancer change before the replica stops.
#[cfg(not(test))]
const LEAVE_GRACE: Duration = Duration::from_secs(2);
#[cfg(test)]
const LEAVE_GRACE: Duration = Duration::from_millis(10);

/// `Some(outcome)` when the delete must wait for the replica to leave first; `None` when it
/// can go ahead.
pub(crate) async fn before_delete(
    pool: &Pool,
    provider: &Provider,
    job: &ClaimedJob,
    project: &str,
    name: &str,
) -> Result<Option<Outcome>, StoreError> {
    let Some(application_id) = job.application_id else {
        return Ok(None);
    };
    let Some(application) =
        apelora_persistence::jobs::application_name(pool, application_id).await?
    else {
        return Ok(None);
    };
    // An application with no deployment in the project is being removed: nothing keeps serving,
    // and a sync queued here would supersede the removal's own sync, which takes the service
    // addresses and the network away (lab, 2026-12-12).
    if !apelora_persistence::lifecycle::deployments_of(pool, application_id)
        .await?
        .iter()
        .any(|d| d.project == project)
    {
        return Ok(None);
    }
    let instance = match provider.instance(project, name).await {
        Ok(Some(i)) if i.managed => i,
        // Gone, not Apelora's, or unreadable: the delete itself decides and says why.
        Ok(_) | Err(_) => return Ok(None),
    };
    let lbs = match provider
        .load_balancers(project, &network_name(&application))
        .await
    {
        Ok(l) => l,
        Err(AdapterError::NotFound(_)) => Vec::new(),
        Err(e) => {
            return Ok(Some(Outcome::Failed(format!(
                "cannot read the service addresses {name} may serve before deleting it: {e}"
            ))));
        }
    };
    // Each backend's description starts with its instance's name (`network::services`).
    let serves = |d: &str| d.split_whitespace().next() == Some(name);
    let listed = lbs
        .iter()
        .filter(|lb| lb.backends.iter().any(|b| serves(&b.description)))
        .collect::<Vec<_>>();
    let waited = drained_secs_ago(pool, project, name, LEAVE_BY).await?;
    if listed.is_empty() {
        if waited.is_some() {
            tracing::info!(instance = %format!("{project}/{name}"), "lifecycle: the replica has left its service address; deleting it");
            tokio::time::sleep(LEAVE_GRACE).await;
        }
        return Ok(None);
    }
    if listed
        .iter()
        .all(|lb| lb.backends.iter().all(|b| serves(&b.description)))
    {
        tracing::info!(instance = %format!("{project}/{name}"), "lifecycle: the replica is the last backend of its service address; deleting it without waiting");
        return Ok(None);
    }
    // A backend OVN's health check calls offline is sent nothing: no need to wait for it.
    let mut sent_requests = false;
    for lb in &listed {
        let health = provider
            .load_balancer_health(project, &network_name(&application), &lb.listen_address)
            .await
            .unwrap_or_default();
        sent_requests |= lb
            .backends
            .iter()
            .filter(|b| serves(&b.description))
            .any(|b| {
                !health
                    .iter()
                    .any(|(n, status)| *n == b.name && status == "offline")
            });
    }
    if !sent_requests {
        tracing::info!(instance = %format!("{project}/{name}"), "lifecycle: the replica's health check is offline, so it gets no requests; deleting it without waiting");
        return Ok(None);
    }
    match waited {
        None => {
            drain(
                pool,
                &[Drain {
                    project: project.to_owned(),
                    instance: name.to_owned(),
                    from_member: instance.location.clone(),
                }],
                LEAVE_BY,
            )
            .await?;
            let mut conn = pool.acquire().await?;
            apelora_persistence::enqueue_job_from(
                &mut conn,
                "network.resync",
                Some(application_id),
                &serde_json::json!({ "application": application }),
                None,
                &JobOrigin {
                    request_id: job.request_id.as_deref(),
                    ..Default::default()
                },
            )
            .await?;
            tracing::info!(instance = %format!("{project}/{name}"), %application, "lifecycle: the replica leaves its service address before it is deleted; network sync queued");
            Ok(Some(Outcome::Waiting(LEAVE_LOOK_SECS)))
        }
        Some(secs) if secs < LEAVE_WAIT.as_secs_f64() => {
            tracing::debug!(instance = %format!("{project}/{name}"), waited_secs = secs, "lifecycle: waiting for the replica to leave its service address");
            Ok(Some(Outcome::Waiting(LEAVE_LOOK_SECS)))
        }
        Some(secs) => {
            tracing::warn!(instance = %format!("{project}/{name}"), waited_secs = secs, "lifecycle: the replica is still a backend of its service address; deleting it anyway");
            Ok(None)
        }
    }
}
