// SPDX-License-Identifier: AGPL-3.0-only
//! Registered sectors: other Incus clusters, by name, site, address and the name of their
//! credentials (migration 0035), the Incus projects each admits, and the sector each application
//! lives in (migration 0037, ADR 0018). Nothing secret is stored.

use apelora_domain::sites::SectorRegistration;
use sqlx::FromRow;
use time::OffsetDateTime;

use crate::{Pool, Result, StoreError};

#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
pub struct SectorRow {
    pub name: String,
    pub site: String,
    pub url: String,
    pub credentials: String,
    pub added_by: String,
    pub added_at: OffsetDateTime,
    /// The Incus projects (environments) that may deploy into this sector; none at first.
    pub projects: Vec<String>,
}

impl SectorRow {
    pub fn registration(&self) -> SectorRegistration {
        SectorRegistration {
            name: self.name.clone(),
            site: self.site.clone(),
            url: self.url.clone(),
            credentials: self.credentials.clone(),
        }
    }
}

pub async fn list(pool: &Pool) -> Result<Vec<SectorRow>> {
    Ok(sqlx::query_as::<_, SectorRow>(
        "SELECT name, site, url, credentials, added_by, added_at, projects FROM sectors ORDER BY site, name",
    )
    .fetch_all(pool)
    .await?)
}

/// Adds a sector; `Conflict` when the name is taken.
pub async fn add(
    conn: &mut sqlx::PgConnection,
    r: &SectorRegistration,
    by: &str,
) -> Result<SectorRow> {
    sqlx::query_as::<_, SectorRow>(
        "INSERT INTO sectors (name, site, url, credentials, added_by) VALUES ($1, $2, $3, $4, $5)
         RETURNING name, site, url, credentials, added_by, added_at, projects",
    )
    .bind(&r.name)
    .bind(&r.site)
    .bind(&r.url)
    .bind(&r.credentials)
    .bind(by)
    .fetch_one(conn)
    .await
    .map_err(|e| match &e {
        sqlx::Error::Database(d) if d.is_unique_violation() => {
            StoreError::Exists(format!("sector {} is already registered", r.name))
        }
        _ => StoreError::Database(e),
    })
}

/// One registered sector by name.
pub async fn get(pool: &Pool, name: &str) -> Result<Option<SectorRow>> {
    Ok(sqlx::query_as::<_, SectorRow>(
        "SELECT name, site, url, credentials, added_by, added_at, projects FROM sectors WHERE name = $1",
    )
    .bind(name)
    .fetch_optional(pool)
    .await?)
}

/// Replaces the projects a sector admits; returns the earlier list, `None` when the sector is not
/// registered.
pub async fn set_projects(
    conn: &mut sqlx::PgConnection,
    name: &str,
    projects: &[String],
) -> Result<Option<Vec<String>>> {
    let before: Option<Vec<String>> =
        sqlx::query_scalar("SELECT projects FROM sectors WHERE name = $1 FOR UPDATE")
            .bind(name)
            .fetch_optional(&mut *conn)
            .await?;
    if before.is_some() {
        sqlx::query("UPDATE sectors SET projects = $2 WHERE name = $1")
            .bind(name)
            .bind(projects)
            .execute(&mut *conn)
            .await?;
    }
    Ok(before)
}

/// Forgets a sector; returns whether it was there. `Conflict` while an application is recorded
/// in it.
pub async fn remove(conn: &mut sqlx::PgConnection, name: &str) -> Result<bool> {
    match sqlx::query("DELETE FROM sectors WHERE name = $1")
        .bind(name)
        .execute(conn)
        .await
    {
        Ok(done) => Ok(done.rows_affected() == 1),
        // `ON DELETE RESTRICT` answers 23001 (restrict_violation), not 23503.
        Err(sqlx::Error::Database(d))
            if d.is_foreign_key_violation() || d.code().as_deref() == Some("23001") =>
        {
            Err(StoreError::Conflict(format!(
                "applications are deployed in sector {name}; delete them first"
            )))
        }
        Err(e) => Err(StoreError::Database(e)),
    }
}

/// Where an application lives: its sector (`None` for the home sector) and whether it has been
/// deployed, which fixes the sector.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApplicationSector {
    pub sector: Option<String>,
    pub deployed: bool,
}

/// The sector of the application with this name; `None` when there is no such application.
pub async fn application_sector(
    db: impl sqlx::PgExecutor<'_>,
    application: &str,
) -> Result<Option<ApplicationSector>> {
    let row: Option<(Option<String>, bool)> = sqlx::query_as(
        "SELECT a.sector, EXISTS (SELECT 1 FROM application_deployments d WHERE d.application_id = a.id)
         FROM applications a WHERE a.name = $1",
    )
    .bind(application)
    .fetch_optional(db)
    .await?;
    Ok(row.map(|(sector, deployed)| ApplicationSector { sector, deployed }))
}

/// Records the application's sector inside the deployment's transaction. Its first deployment
/// chooses it; afterwards a different one is a `Conflict` (moving is not built). Locks the
/// application's row so two first deployments cannot choose two sectors.
pub async fn pin_application_in(
    conn: &mut sqlx::PgConnection,
    application_id: uuid::Uuid,
    sector: Option<&str>,
) -> Result<()> {
    let (current, deployed): (Option<String>, bool) = sqlx::query_as(
        "SELECT a.sector, EXISTS (SELECT 1 FROM application_deployments d WHERE d.application_id = a.id)
         FROM applications a WHERE a.id = $1 FOR UPDATE",
    )
    .bind(application_id)
    .fetch_one(&mut *conn)
    .await?;
    if current.as_deref() == sector {
        return Ok(());
    }
    if deployed {
        return Err(StoreError::Conflict(format!(
            "the application lives in {}; moving it to {} is not built",
            current.map_or_else(|| "the home sector".to_owned(), |s| format!("sector {s}")),
            sector.map_or_else(|| "the home sector".to_owned(), |s| format!("sector {s}"))
        )));
    }
    sqlx::query("UPDATE applications SET sector = $2 WHERE id = $1")
        .bind(application_id)
        .bind(sector)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    async fn register(pool: &Pool, name: &str) {
        let mut tx = crate::begin(pool).await.expect("tx");
        add(
            &mut tx,
            &SectorRegistration {
                name: name.into(),
                site: "site-b".into(),
                url: "https://b.example:8443".into(),
                credentials: "SITE_B".into(),
            },
            "user:test",
        )
        .await
        .expect("add");
        tx.commit().await.expect("commit");
    }

    async fn deployed(pool: &Pool, app: uuid::Uuid) {
        crate::record_deployment(
            pool,
            &crate::NewDeployment {
                application_id: app,
                project: "apelora",
                revision: 1,
                desired: &json!([{ "module": "web" }]),
                connections: None,
                uplink: None,
                service_range: None,
                published: None,
            },
        )
        .await
        .expect("record");
    }

    async fn pin(pool: &Pool, app: uuid::Uuid, sector: Option<&str>) -> Result<()> {
        let mut tx = crate::begin(pool).await.expect("tx");
        pin_application_in(&mut tx, app, sector).await?;
        tx.commit().await.expect("commit");
        Ok(())
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    async fn the_first_deployment_chooses_the_sector_and_fixes_it(pool: Pool) {
        register(&pool, "b").await;
        let app = crate::create_application(&pool, "shop").await.expect("app");
        assert_eq!(
            application_sector(&pool, "shop").await.expect("read"),
            Some(ApplicationSector {
                sector: None,
                deployed: false
            })
        );
        // Not deployed yet: the choice can still change.
        pin(&pool, app.id, Some("b")).await.expect("to b");
        pin(&pool, app.id, None).await.expect("back home");
        pin(&pool, app.id, Some("b")).await.expect("to b again");
        deployed(&pool, app.id).await;
        pin(&pool, app.id, Some("b")).await.expect("same sector");
        let err = pin(&pool, app.id, None)
            .await
            .expect_err("moving is refused");
        assert!(
            matches!(&err, StoreError::Conflict(m) if m.contains("lives in sector b")),
            "{err}"
        );
        assert_eq!(
            application_sector(&pool, "shop").await.expect("read"),
            Some(ApplicationSector {
                sector: Some("b".into()),
                deployed: true
            })
        );
        assert_eq!(application_sector(&pool, "none").await.expect("read"), None);
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    async fn jobs_go_to_their_applications_sector_and_home_loops_never_see_it(pool: Pool) {
        register(&pool, "b").await;
        let away = crate::create_application(&pool, "away").await.expect("app");
        let home = crate::create_application(&pool, "home").await.expect("app");
        pin(&pool, away.id, Some("b")).await.expect("pin");
        deployed(&pool, away.id).await;
        deployed(&pool, home.id).await;
        for (app, key) in [(Some(away.id), "a"), (Some(home.id), "h"), (None, "n")] {
            crate::enqueue_job(&pool, "noop", app, &json!({}), Some(key))
                .await
                .expect("enqueue");
        }
        let mut seen = std::collections::BTreeMap::new();
        while let Some(job) = crate::claim_job(&pool, "w", 30).await.expect("claim") {
            seen.insert(job.application_id, job.sector.clone());
            assert_eq!(
                crate::get_job(&pool, job.id).await.expect("job").sector,
                job.sector
            );
            crate::complete_job(&pool, &job, "w", &crate::Outcome::Succeeded)
                .await
                .expect("complete");
        }
        assert_eq!(seen[&Some(away.id)], Some("b".to_owned()));
        assert_eq!(seen[&Some(home.id)], None);
        assert_eq!(seen[&None], None);
        let names: Vec<String> = crate::list_deployments(&pool)
            .await
            .expect("list")
            .into_iter()
            .map(|d| d.application)
            .collect();
        assert_eq!(names, ["home"]);
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    async fn a_sector_admits_projects_and_cannot_be_forgotten_while_used(pool: Pool) {
        register(&pool, "b").await;
        assert!(
            get(&pool, "b")
                .await
                .expect("get")
                .expect("b")
                .projects
                .is_empty()
        );
        let mut tx = crate::begin(&pool).await.expect("tx");
        let before = set_projects(&mut tx, "b", &["apelora".to_owned()])
            .await
            .expect("set");
        assert_eq!(before, Some(Vec::new()));
        assert_eq!(set_projects(&mut tx, "zz", &[]).await.expect("set"), None);
        tx.commit().await.expect("commit");
        assert_eq!(
            get(&pool, "b").await.expect("get").expect("b").projects,
            ["apelora"]
        );
        let app = crate::create_application(&pool, "shop").await.expect("app");
        pin(&pool, app.id, Some("b")).await.expect("pin");
        let mut tx = crate::begin(&pool).await.expect("tx");
        let err = remove(&mut tx, "b").await.expect_err("in use");
        assert!(matches!(err, StoreError::Conflict(_)), "{err}");
        drop(tx);
        pin(&pool, app.id, None).await.expect("home again");
        let mut tx = crate::begin(&pool).await.expect("tx");
        assert!(remove(&mut tx, "b").await.expect("remove"));
        tx.commit().await.expect("commit");
    }
}
