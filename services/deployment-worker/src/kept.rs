// SPDX-License-Identifier: AGPL-3.0-only
//! Kept volumes decide where their instance goes. Incus places an instance without looking at a
//! volume on a member's own pool, and a volume that is missing there would be made anew, empty:
//! a module deployed again would start without its data, and its record would then point at the
//! new volume. So the records are read before an instance is created and before a volume is.

use apelora_domain::storage::{Server, VolumeMount, server_of, volume_name};
use apelora_incus_adapter::Provider;
use apelora_persistence::{Pool, instance_volumes};

use crate::lifecycle::Failure;

/// Where an instance may be created, going by the volumes recorded for it.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Home {
    /// It has no kept data on a member's own pool: Incus chooses.
    Anywhere,
    /// Its data is on this member.
    On(String),
    /// Its data cannot be reached now; the reason. Worth trying again.
    Later(String),
    /// Its data is gone or in several places: a person decides. The reason, with what to do.
    Never(String),
}

/// Looks up the volumes `mounts` names for `instance`. A volume nobody recorded is a new one.
pub(crate) async fn home(
    pool: &Pool,
    provider: &Provider,
    project: &str,
    instance: &str,
    mounts: &[VolumeMount],
) -> Result<Home, Failure> {
    let mut kept = instance_volumes(pool, project, instance).await?;
    kept.retain(|r| {
        mounts.iter().any(|m| {
            m.pool.as_deref() == Some(&r.storage_pool)
                && volume_name(instance, &m.name) == r.incus_name
        })
    });
    if kept.is_empty() {
        return Ok(Home::Anywhere);
    }
    let members = provider.cluster_members().await?;
    let mut home: Option<String> = None;
    for r in kept {
        let volume = &r.incus_name;
        let missing = |why: String| {
            Home::Never(format!(
                "{why}. Creating {instance} now would start it with an empty volume: restore {volume} from a backup first, or delete the volume in Apelora to start empty"
            ))
        };
        match server_of(&r.member, &members) {
            Server::Reachable => {}
            Server::Unreachable(status) => {
                return Ok(Home::Later(format!(
                    "volume {volume} of {instance} is on {}, which is {status}",
                    r.member
                )));
            }
            Server::Gone => {
                return Ok(missing(format!(
                    "volume {volume} was on {}, which is no longer in the cluster",
                    r.member
                )));
            }
        }
        let member = Some(r.member.as_str()).filter(|m| !m.is_empty() && *m != "none");
        if provider
            .volume(project, &r.storage_pool, member, volume)
            .await?
            .is_none()
        {
            return Ok(missing(format!("volume {volume} is not in Incus any more")));
        }
        let Some(member) = member else { continue };
        match &home {
            Some(h) if h != member => {
                return Ok(Home::Never(format!(
                    "the volumes of {instance} are on different servers ({h} and {member}): it can only run where all of them are"
                )));
            }
            _ => home = Some(member.to_owned()),
        }
        // Read above, but an evacuated member takes no new instances.
        if let Some(m) = members
            .iter()
            .find(|m| m.name == member && m.status != "Online")
        {
            return Ok(Home::Later(format!(
                "volume {volume} of {instance} is on {member}, which is {}",
                m.status
            )));
        }
    }
    Ok(home.map_or(Home::Anywhere, Home::On))
}

#[cfg(test)]
mod tests {
    use apelora_incus_adapter::{MockIncus, Provider};
    use apelora_persistence::{Pool, application_volumes, enqueue_job, get_job};
    use serde_json::{Value, json};

    const NAME: &str = "shop-db-01";
    const VOLUME: &str = "apelora/local/mock-member-02/shop-db-01-data";

    fn spec() -> Value {
        json!({ "project": "apelora", "name": NAME, "kind": "container", "start": true,
            "source": { "protocol": "oci", "server": "https://registry.example", "alias": "postgres:18" },
            "owner": { "application": "shop", "module": "db-01", "replica": 1 },
            "volumes": [{ "name": "data", "sizeMib": 1024, "path": "/data", "pool": "local" }] })
    }

    async fn job(pool: &Pool, provider: &Provider, kind: &str, payload: Value) -> (String, String) {
        let id = enqueue_job(pool, kind, None, &payload, None)
            .await
            .expect("enqueue")
            .id();
        // One attempt: a job that would be tried again shows its reason at once.
        sqlx::query("UPDATE jobs SET max_attempts = 1 WHERE id = $1")
            .bind(id)
            .execute(pool)
            .await
            .expect("cap");
        while crate::run_once(pool, provider, "test").await.expect("run") {}
        let j = get_job(pool, id).await.expect("job");
        (j.status, j.last_error.unwrap_or_default())
    }

    fn set(m: &MockIncus, member: usize, status: &str) {
        m.members.lock().expect("members")[member].status = status.into();
    }

    /// The database ran on member 02 and was removed; its volume is kept there. Incus would now
    /// place it on member 01.
    async fn removed(pool: &Pool) -> (MockIncus, Provider) {
        let m = MockIncus::default();
        let provider = Provider::Mock(m.clone());
        apelora_persistence::ensure_application(pool, "shop")
            .await
            .expect("application");
        set(&m, 0, "Offline");
        let (status, why) = job(pool, &provider, "instance.create", spec()).await;
        assert_eq!(status, "succeeded", "{why}");
        set(&m, 0, "Online");
        let target = json!({ "project": "apelora", "name": NAME });
        let (status, why) = job(pool, &provider, "instance.delete", target).await;
        assert_eq!(status, "succeeded", "{why}");
        assert!(m.storage().volumes.contains_key(VOLUME));
        (m, provider)
    }

    async fn place(provider: &Provider) -> Option<String> {
        provider
            .instance("apelora", NAME)
            .await
            .expect("read")
            .map(|i| i.location)
    }

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_module_deployed_again_goes_to_the_server_that_has_its_volume(pool: Pool) {
        let (m, provider) = removed(&pool).await;
        let (status, why) = job(&pool, &provider, "instance.create", spec()).await;
        assert_eq!(status, "succeeded", "{why}");
        assert_eq!(place(&provider).await.as_deref(), Some("mock-member-02"));
        assert_eq!(m.storage().volumes.len(), 1, "no second, empty volume");
        // A module that never had a volume goes where Incus places it.
        let mut other = spec();
        other["name"] = json!("shop-db-01-r2");
        let (status, why) = job(&pool, &provider, "instance.create", other).await;
        assert_eq!(status, "succeeded", "{why}");
        let placed = provider.instance("apelora", "shop-db-01-r2").await;
        assert_eq!(
            placed.expect("read").expect("made").location,
            "mock-member-01"
        );
    }

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn no_module_starts_empty_while_its_volume_is_out_of_reach_or_lost(pool: Pool) {
        let (m, provider) = removed(&pool).await;
        for down in ["Offline", "Evacuated"] {
            set(&m, 1, down);
            let (status, why) = job(&pool, &provider, "instance.create", spec()).await;
            assert_eq!(status, "failed");
            assert!(
                why.contains(&format!("on mock-member-02, which is {down}")),
                "{why}"
            );
        }
        set(&m, 1, "Online");
        let volume = m.storage().volumes.remove(VOLUME).expect("volume");
        let (status, why) = job(&pool, &provider, "instance.create", spec()).await;
        assert_eq!(status, "failed");
        assert!(why.contains("is not in Incus any more"), "{why}");
        assert!(
            why.contains("restore shop-db-01-data from a backup"),
            "{why}"
        );
        m.storage().volumes.insert(VOLUME.into(), volume);
        let gone = m.members.lock().expect("members").remove(1);
        let (status, why) = job(&pool, &provider, "instance.create", spec()).await;
        assert_eq!(status, "failed");
        assert!(why.contains("no longer in the cluster"), "{why}");
        assert_eq!(place(&provider).await, None, "nothing was made");
        let v = application_volumes(&pool, "shop").await.expect("records");
        assert_eq!(v[0].member, "mock-member-02", "the record still says where");
        // Back again: so is the module.
        m.members.lock().expect("members").push(gone);
        let (status, why) = job(&pool, &provider, "instance.create", spec()).await;
        assert_eq!(status, "succeeded", "{why}");
        assert_eq!(place(&provider).await.as_deref(), Some("mock-member-02"));
    }

    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn a_volume_lost_with_its_server_is_made_again_from_the_backup(pool: Pool) {
        let (m, provider) = removed(&pool).await;
        m.storage()
            .contents
            .insert(VOLUME.into(), Default::default());
        let backup = json!({ "application": "shop", "project": "apelora", "module": "db-01",
            "volume": "shop-db-01-data", "pool": "local", "member": "mock-member-02",
            "sizeMib": 1024, "backupPool": "backup" });
        let (status, why) = job(&pool, &provider, "volume.backup", backup).await;
        assert_eq!(status, "succeeded", "{why}");
        let b = apelora_persistence::volume_backups(&pool, "shop", "shop-db-01-data")
            .await
            .expect("backups")
            .remove(0);
        // It had grown since the backup.
        let restore = json!({ "application": "shop", "project": "apelora", "module": "db-01",
            "volume": "shop-db-01-data", "pool": "local", "member": "mock-member-02",
            "sizeMib": 2048, "backup": b.name, "backupPool": b.storage_pool,
            "backupMember": b.member, "recreateOn": "mock-member-03" });

        // The volume is still there: nothing is made.
        let (status, why) = job(&pool, &provider, "volume.restore", restore.clone()).await;
        assert_eq!(status, "failed");
        assert!(why.contains("is in Incus after all"), "{why}");
        set(&m, 1, "Offline");
        let (status, why) = job(&pool, &provider, "volume.restore", restore.clone()).await;
        assert_eq!(status, "failed");
        assert!(why.contains("in the cluster again"), "{why}");

        // Its server left the cluster, and its volumes with it.
        m.members.lock().expect("members").remove(1);
        m.storage().volumes.remove(VOLUME);
        let (status, why) = job(&pool, &provider, "volume.restore", restore.clone()).await;
        assert_eq!(status, "succeeded", "{why}");
        let made = "apelora/local/mock-member-03/shop-db-01-data";
        assert_eq!(m.storage().volumes[made].size_mib, Some(2048));
        let v = application_volumes(&pool, "shop").await.expect("records");
        assert_eq!((v.len(), v[0].member.as_str()), (1, "mock-member-03"));
        // Asked again, it does not write over what is there now.
        let (status, why) = job(&pool, &provider, "volume.restore", restore).await;
        assert_eq!(status, "failed");
        assert!(why.contains("on mock-member-03 already"), "{why}");
        // The module is created next to it.
        let (status, why) = job(&pool, &provider, "instance.create", spec()).await;
        assert_eq!(status, "succeeded", "{why}");
        assert_eq!(place(&provider).await.as_deref(), Some("mock-member-03"));
    }
}
