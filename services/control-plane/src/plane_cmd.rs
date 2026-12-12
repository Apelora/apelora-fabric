// SPDX-License-Identifier: AGPL-3.0-only
//! `apelora-control-plane plane show` and `plane advance [--take-over]` (enterprise review A9,
//! ADR 0027).
//!
//! `advance` makes this plane the newest copy of itself: in one database transaction it locks
//! the plane's row, reads the record on the home cluster (required) and in every registered
//! sector it can reach, sets the epoch to one more than the highest it found, writes the home
//! record (conditional on the tag it read), then each sector's it can, clears the restore flag
//! and writes the audit row. Every worker of an older copy then stops at its next check, and
//! this plane's workers raise any record the command could not reach.

use apelora_incus_adapter::plane::{PLANE_PROFILE, sector_record_project};
use apelora_incus_adapter::{PlaneRead, PlaneRecord, PlaneWrite, PlaneWritten, Provider};
use apelora_persistence::Pool;
use serde_json::json;

/// What one cluster's record was found to be, before the advance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    /// `home` or the sector's name.
    pub cluster: String,
    pub project: Option<String>,
    /// The record, `None` when there is none yet, or why it could not be read.
    pub record: Result<Option<PlaneRecord>, String>,
}

/// What `plane advance` did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Advanced {
    pub id: String,
    pub from: i64,
    pub to: i64,
    /// Per sector: written, or why not (the plane's workers raise it later).
    pub sectors: Vec<(String, Result<(), String>)>,
}

fn record_of(read: &PlaneRead) -> Result<Option<PlaneRecord>, String> {
    match read {
        PlaneRead::Absent => Ok(None),
        PlaneRead::Present { record, .. } => record.clone().map(Some),
    }
}

/// A sector's connection and the project of its record, or why it has none.
type SectorConnection = Result<(Provider, String), String>;

/// Every registered sector's connection and record project, or why it has none.
fn sectors(
    rows: &[apelora_persistence::sectors::SectorRow],
    home: &Provider,
    env: &impl Fn(&str) -> Option<String>,
) -> Vec<(String, SectorConnection)> {
    rows.iter()
        .map(|row| {
            let connection = apelora_incus_adapter::config::sector_provider(
                env,
                &row.name,
                &row.url,
                &row.credentials,
                home,
            )
            .and_then(|p| {
                sector_record_project(&row.projects)
                    .map(|project| (p, project))
                    .ok_or_else(|| "it admits no project, so it holds no record".to_owned())
            });
            (row.name.clone(), connection)
        })
        .collect()
}

/// The plane's row, and the record of the home cluster and of every registered sector.
pub async fn show(
    pool: &Pool,
    home: &Provider,
    project: &str,
    env: impl Fn(&str) -> Option<String>,
) -> Result<(apelora_persistence::plane::PlaneRow, Vec<Found>), String> {
    let row = apelora_persistence::plane::get(pool)
        .await
        .map_err(|e| e.to_string())?;
    let mut found = vec![Found {
        cluster: "home".into(),
        project: Some(project.to_owned()),
        record: match home.plane_record(project).await {
            Ok(read) => record_of(&read),
            Err(e) => Err(e.to_string()),
        },
    }];
    let rows = apelora_persistence::sectors::list(pool)
        .await
        .map_err(|e| e.to_string())?;
    for (name, connection) in sectors(&rows, home, &env) {
        found.push(match connection {
            Ok((p, project)) => Found {
                cluster: name,
                record: match p.plane_record(&project).await {
                    Ok(read) => record_of(&read),
                    Err(e) => Err(e.to_string()),
                },
                project: Some(project),
            },
            Err(why) => Found {
                cluster: name,
                project: None,
                record: Err(why),
            },
        });
    }
    Ok((row, found))
}

/// Advances this plane's epoch (see the module's documentation). `by` is who ran it, for the
/// row and the audit. Nothing changes when the home record cannot be read or written, or when
/// another plane is recorded anywhere and `take_over` is not given.
pub async fn advance(
    pool: &Pool,
    home: &Provider,
    project: &str,
    env: impl Fn(&str) -> Option<String>,
    take_over: bool,
    by: &str,
) -> Result<Advanced, String> {
    let mut tx = apelora_persistence::begin(pool)
        .await
        .map_err(|e| e.to_string())?;
    let row = apelora_persistence::plane::lock(&mut tx)
        .await
        .map_err(|e| e.to_string())?;
    let id = row.id.to_string();
    let home_read = home.plane_record(project).await.map_err(|e| {
        format!("cannot read the plane record on the home cluster (project {project}): {e}. Nothing was changed")
    })?;
    let rows = apelora_persistence::sectors::list(pool)
        .await
        .map_err(|e| e.to_string())?;
    let mut targets: Vec<(String, Provider, String, PlaneRead)> = Vec::new();
    let mut skipped: Vec<(String, Result<(), String>)> = Vec::new();
    for (name, connection) in sectors(&rows, home, &env) {
        match connection {
            Ok((p, project)) => match p.plane_record(&project).await {
                Ok(read) => targets.push((name, p, project, read)),
                Err(e) => skipped.push((name, Err(format!("cannot read its record: {e}")))),
            },
            Err(why) => skipped.push((name, Err(why))),
        }
    }
    // Another plane anywhere is replaced only on purpose; the newest epoch of any record counts.
    let mut highest = row.epoch;
    let all = std::iter::once(("home", project, &home_read)).chain(
        targets
            .iter()
            .map(|(n, _, p, r)| (n.as_str(), p.as_str(), r)),
    );
    for (cluster, at, read) in all {
        if let PlaneRead::Present { record: Ok(r), .. } = read {
            if r.id != id && !take_over {
                return Err(format!(
                    "another Apelora plane ({}) is recorded on {cluster} (project {at}); this plane is {id}. Run `plane advance --take-over` only once that plane is stopped for good. Nothing was changed",
                    r.id
                ));
            }
            highest = highest.max(r.epoch);
        }
    }
    let record = PlaneRecord {
        id: id.clone(),
        epoch: highest + 1,
    };
    match write(home, project, &record, &home_read).await {
        Ok(PlaneWritten::Written) => {}
        Ok(PlaneWritten::Raced) => {
            return Err(format!(
                "the plane record on the home cluster (project {project}) changed while it was being advanced; run the command again. Nothing was changed"
            ));
        }
        Err(e) => {
            return Err(format!(
                "cannot write the plane record on the home cluster (project {project}): {e}. Nothing was changed"
            ));
        }
    }
    let mut done = skipped;
    for (name, p, project, read) in &targets {
        let result = match write(p, project, &record, read).await {
            Ok(PlaneWritten::Written) => Ok(()),
            Ok(PlaneWritten::Raced) => Err("its record changed meanwhile".to_owned()),
            Err(e) => Err(e.to_string()),
        };
        done.push((name.clone(), result));
    }
    done.sort_by(|a, b| a.0.cmp(&b.0));
    let advanced = apelora_persistence::plane::advance(&mut tx, record.epoch, by)
        .await
        .map_err(|e| e.to_string())?;
    let sectors_detail: serde_json::Map<String, serde_json::Value> = done
        .iter()
        .map(|(n, r)| {
            (
                n.clone(),
                json!(match r {
                    Ok(()) => "written".to_owned(),
                    Err(why) => format!("not written: {why}"),
                }),
            )
        })
        .collect();
    apelora_persistence::audit(
        &mut *tx,
        "cli",
        "plane.advance",
        &id,
        &json!({
            "from": row.epoch,
            "to": advanced.epoch,
            "takeOver": take_over,
            "wasRestored": row.advance_required,
            "project": project,
            "sectors": sectors_detail,
            "by": by,
        }),
    )
    .await
    .map_err(|e| e.to_string())?;
    apelora_persistence::commit(tx).await.map_err(|e| {
        format!(
            "the home record now holds epoch {}, but the database did not record it ({e}); this plane's workers stop until you run `plane advance` again",
            record.epoch
        )
    })?;
    Ok(Advanced {
        id,
        from: row.epoch,
        to: advanced.epoch,
        sectors: done,
    })
}

/// Creates the record where there is none, else replaces the one read, conditional on its tag.
async fn write(
    p: &Provider,
    project: &str,
    record: &PlaneRecord,
    read: &PlaneRead,
) -> Result<PlaneWritten, apelora_incus_adapter::AdapterError> {
    match read {
        PlaneRead::Absent => {
            p.write_plane_record(project, record, PlaneWrite::Create)
                .await
        }
        PlaneRead::Present {
            etag: Some(etag), ..
        } => {
            p.write_plane_record(project, record, PlaneWrite::Replace { etag })
                .await
        }
        PlaneRead::Present { etag: None, .. } => {
            Err(apelora_incus_adapter::AdapterError::Decode(format!(
                "Incus gave the {PLANE_PROFILE} profile no tag, so it cannot be changed safely"
            )))
        }
    }
}

/// Text for `plane show`.
pub fn render(row: &apelora_persistence::plane::PlaneRow, found: &[Found]) -> String {
    let mut out = format!(
        "This plane: {} at epoch {}{}\n",
        row.id,
        row.epoch,
        if row.advance_required {
            " (restored from a backup: run `plane advance` before starting the worker)"
        } else {
            ""
        }
    );
    if let (Some(at), Some(by)) = (row.advanced_at, &row.advanced_by) {
        out.push_str(&format!("Last advanced: {at} by {by}\n"));
    }
    for f in found {
        let at = f
            .project
            .as_deref()
            .map_or_else(String::new, |p| format!(" (project {p})"));
        let state = match &f.record {
            Ok(None) => "no record yet".to_owned(),
            Ok(Some(r)) if r.id == row.id.to_string() && r.epoch == row.epoch => {
                format!("this plane at epoch {}", r.epoch)
            }
            Ok(Some(r)) if r.id == row.id.to_string() && r.epoch < row.epoch => format!(
                "this plane at an older epoch {} (its workers raise it)",
                r.epoch
            ),
            Ok(Some(r)) if r.id == row.id.to_string() => format!(
                "a NEWER copy of this plane at epoch {}: this copy's workers change nothing",
                r.epoch
            ),
            Ok(Some(r)) => format!(
                "ANOTHER plane {} at epoch {}: this plane's workers change nothing",
                r.id, r.epoch
            ),
            Err(why) => format!("unknown: {why}"),
        };
        out.push_str(&format!("{}{at}: {state}\n", f.cluster));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use apelora_incus_adapter::MockIncus;
    use apelora_incus_adapter::plane::{PLANE_EPOCH_KEY, PLANE_ID_KEY};
    use std::collections::BTreeMap;

    fn none(_: &str) -> Option<String> {
        None
    }

    fn config(id: &str, epoch: i64) -> BTreeMap<String, String> {
        BTreeMap::from([
            (PLANE_ID_KEY.to_owned(), id.to_owned()),
            (PLANE_EPOCH_KEY.to_owned(), epoch.to_string()),
        ])
    }

    async fn add_sector(pool: &Pool, name: &str, projects: &str) {
        let mut tx = apelora_persistence::begin(pool).await.expect("tx");
        apelora_persistence::sectors::add(
            &mut tx,
            &apelora_domain::sites::SectorRegistration {
                name: name.into(),
                site: "site-b".into(),
                url: format!("https://{name}.invalid:8443"),
                credentials: name.to_uppercase(),
            },
            "user:test",
        )
        .await
        .expect("sector");
        sqlx::query("UPDATE sectors SET projects = $1::text[] WHERE name = $2")
            .bind(projects)
            .bind(name)
            .execute(&mut *tx)
            .await
            .expect("admit");
        apelora_persistence::commit(tx).await.expect("commit");
    }

    /// A restored plane advances past the newest epoch recorded anywhere, writes the home
    /// record and each sector's, clears the restore flag and audits it.
    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn advance_raises_the_epoch_past_every_record_and_clears_the_restore_flag(pool: Pool) {
        sqlx::query("UPDATE plane SET advance_required = true")
            .execute(&pool)
            .await
            .expect("flag");
        let me = apelora_persistence::plane::get(&pool).await.expect("row");
        let id = me.id.to_string();
        let home = MockIncus::default();
        home.put_plane_config("apelora", config(&id, 1));
        add_sector(&pool, "b", "{shop,accounts}").await;
        home.sector("b")
            .put_plane_config("accounts", config(&id, 4));
        add_sector(&pool, "c", "{}").await;
        let done = advance(
            &pool,
            &Provider::Mock(home.clone()),
            "apelora",
            none,
            false,
            "cli:ada",
        )
        .await
        .expect("advanced");
        assert_eq!((done.from, done.to), (1, 5), "past the sector's epoch 4");
        assert_eq!(home.plane_config("apelora"), Some(config(&id, 5)));
        assert_eq!(
            home.sector("b").plane_config("accounts"),
            Some(config(&id, 5))
        );
        assert_eq!(done.sectors[0], ("b".to_owned(), Ok(())));
        assert!(
            done.sectors[1]
                .1
                .as_ref()
                .is_err_and(|e| e.contains("admits no project"))
        );
        let row = apelora_persistence::plane::get(&pool).await.expect("row");
        assert_eq!(row.epoch, 5);
        assert!(!row.advance_required);
        assert_eq!(row.advanced_by.as_deref(), Some("cli:ada"));
        let audited: serde_json::Value = sqlx::query_scalar(
            "SELECT detail FROM audit_events WHERE action = 'plane.advance' AND target = $1",
        )
        .bind(&id)
        .fetch_one(&pool)
        .await
        .expect("audit");
        assert_eq!(audited["from"], 1);
        assert_eq!(audited["to"], 5);
        assert_eq!(audited["wasRestored"], true);
        assert_eq!(audited["sectors"]["b"], "written");

        let (row, found) = show(&pool, &Provider::Mock(home.clone()), "apelora", none)
            .await
            .expect("show");
        let text = render(&row, &found);
        assert!(
            text.contains("home (project apelora): this plane at epoch 5"),
            "{text}"
        );
        assert!(
            text.contains("b (project accounts): this plane at epoch 5"),
            "{text}"
        );
    }

    /// Another plane's record is replaced only with `--take-over`; without it nothing changes.
    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn another_planes_record_is_replaced_only_on_take_over(pool: Pool) {
        let home = MockIncus::default();
        let theirs = config("8d3f0f53-6a0e-4c43-9f43-3b0f3b6a1b11", 7);
        home.put_plane_config("apelora", theirs.clone());
        let p = Provider::Mock(home.clone());
        let refused = advance(&pool, &p, "apelora", none, false, "cli:ada")
            .await
            .expect_err("refused");
        assert!(refused.contains("another Apelora plane"), "{refused}");
        assert_eq!(home.plane_config("apelora"), Some(theirs));
        assert_eq!(
            apelora_persistence::plane::get(&pool)
                .await
                .expect("row")
                .epoch,
            1
        );

        let done = advance(&pool, &p, "apelora", none, true, "cli:ada")
            .await
            .expect("taken over");
        assert_eq!(done.to, 8);
        assert_eq!(home.plane_config("apelora"), Some(config(&done.id, 8)));
    }

    /// Without the home record nothing changes: the newest epoch could not be known.
    #[sqlx::test(migrator = "apelora_persistence::MIGRATOR")]
    async fn advance_changes_nothing_when_the_home_record_cannot_be_read(pool: Pool) {
        let home = MockIncus::default();
        home.set_plane_unreachable(true);
        let refused = advance(
            &pool,
            &Provider::Mock(home.clone()),
            "apelora",
            none,
            false,
            "cli:ada",
        )
        .await
        .expect_err("refused");
        assert!(refused.contains("Nothing was changed"), "{refused}");
        assert_eq!(
            apelora_persistence::plane::get(&pool)
                .await
                .expect("row")
                .epoch,
            1
        );
    }
}
