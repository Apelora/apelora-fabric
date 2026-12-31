// SPDX-License-Identifier: AGPL-3.0-only
//! Organisations, projects, environments, people, groups, roles, assignments, service
//! identities, access policies, approvals and the audit trail.
//!
//! Every list function takes an [`AccessFilter`] computed by the authorisation engine and
//! applies it in SQL, so a caller can never read rows outside the scopes they hold. Writes that
//! change who may do what also take the acting principal's name and are audited by the caller.

use std::collections::{BTreeSet, HashMap};

use apelora_auth::{
    AccessFilter, Approval, ApprovalState, Assignment, AssignmentKind, Conditions, CustomRole,
    Engine, EnvKind, Policies, PrincipalRef, Resource, RoleRef, Scope,
};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{FromRow, PgPool, Postgres, QueryBuilder, Row};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::pool::{DO_NOT_WAIT, USE_RECORDED_EVERY};
use crate::{Result, StoreError};

pub const DEFAULT_ORGANIZATION: Uuid = Uuid::from_u128(1);
pub const DEFAULT_PROJECT: Uuid = Uuid::from_u128(2);
pub const DEFAULT_ENVIRONMENT: Uuid = Uuid::from_u128(3);

/// `(organizations, projects, applications)` ids as SQL arrays.
pub(crate) fn arrays(f: &AccessFilter) -> (Vec<Uuid>, Vec<Uuid>, Vec<Uuid>) {
    match f {
        AccessFilter::All => (vec![], vec![], vec![]),
        AccessFilter::Limited {
            organizations,
            projects,
            applications,
        } => (
            organizations.clone(),
            projects.clone(),
            applications.clone(),
        ),
    }
}
pub(crate) fn all(f: &AccessFilter) -> bool {
    matches!(f, AccessFilter::All)
}

fn db_conflict(e: sqlx::Error, what: &str) -> StoreError {
    match &e {
        sqlx::Error::Database(d) if d.is_unique_violation() => {
            StoreError::Exists(format!("{what} already exists"))
        }
        sqlx::Error::Database(d)
            if d.is_foreign_key_violation() || d.code().as_deref() == Some("23001") =>
        {
            StoreError::Conflict(format!(
                "{what} is still in use or refers to something that does not exist"
            ))
        }
        _ => StoreError::Database(e),
    }
}

// ---- organizations, projects, environments --------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, FromRow)]
pub struct OrganizationRow {
    pub id: Uuid,
    pub slug: String,
    pub name: String,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    pub disabled_at: Option<OffsetDateTime>,
}

pub async fn create_organization(
    db: impl sqlx::PgExecutor<'_>,
    slug: &str,
    name: &str,
) -> Result<OrganizationRow> {
    sqlx::query_as("INSERT INTO organizations (id, slug, name) VALUES ($1, $2, $3) RETURNING id, slug, name, created_at, disabled_at")
        .bind(Uuid::new_v4())
        .bind(slug)
        .bind(name)
        .fetch_one(db)
        .await
        .map_err(|e| db_conflict(e, "an organization with that identifier"))
}

pub async fn organization(pool: &PgPool, id: Uuid) -> Result<Option<OrganizationRow>> {
    Ok(sqlx::query_as(
        "SELECT id, slug, name, created_at, disabled_at FROM organizations WHERE id = $1",
    )
    .bind(id)
    .fetch_optional(pool)
    .await?)
}

/// Organisations the filter reaches: those named directly, and those that contain a reachable project.
pub async fn list_organizations(pool: &PgPool, f: &AccessFilter) -> Result<Vec<OrganizationRow>> {
    let (orgs, projects, _) = arrays(f);
    Ok(sqlx::query_as(
        "SELECT o.id, o.slug, o.name, o.created_at, o.disabled_at FROM organizations o
         WHERE $1 OR o.id = ANY($2) OR EXISTS (SELECT 1 FROM projects p WHERE p.organization_id = o.id AND p.id = ANY($3))
         ORDER BY o.slug",
    )
    .bind(all(f))
    .bind(orgs)
    .bind(projects)
    .fetch_all(pool)
    .await?)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, FromRow)]
pub struct ProjectRow {
    pub id: Uuid,
    pub organization_id: Uuid,
    pub organization_slug: String,
    pub slug: String,
    pub name: String,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

const PROJECT_COLS: &str =
    "p.id, p.organization_id, o.slug AS organization_slug, p.slug, p.name, p.created_at";

pub async fn create_project(
    db: impl sqlx::PgExecutor<'_>,
    organization_id: Uuid,
    slug: &str,
    name: &str,
) -> Result<ProjectRow> {
    sqlx::query_as(&format!(
        "WITH p AS (INSERT INTO projects (id, organization_id, slug, name) VALUES ($1, $2, $3, $4) RETURNING *)
         SELECT {PROJECT_COLS} FROM p JOIN organizations o ON o.id = p.organization_id"
    ))
    .bind(Uuid::new_v4())
    .bind(organization_id)
    .bind(slug)
    .bind(name)
    .fetch_one(db)
    .await
    .map_err(|e| db_conflict(e, "a project with that identifier"))
}

pub async fn project(pool: &PgPool, id: Uuid) -> Result<Option<ProjectRow>> {
    Ok(sqlx::query_as(&format!("SELECT {PROJECT_COLS} FROM projects p JOIN organizations o ON o.id = p.organization_id WHERE p.id = $1")).bind(id).fetch_optional(pool).await?)
}

pub async fn list_projects(pool: &PgPool, f: &AccessFilter) -> Result<Vec<ProjectRow>> {
    let (orgs, projects, apps) = arrays(f);
    Ok(sqlx::query_as(&format!(
        "SELECT {PROJECT_COLS} FROM projects p JOIN organizations o ON o.id = p.organization_id
         WHERE $1 OR p.organization_id = ANY($2) OR p.id = ANY($3)
            OR EXISTS (SELECT 1 FROM applications a WHERE a.project_id = p.id AND a.id = ANY($4))
         ORDER BY o.slug, p.slug"
    ))
    .bind(all(f))
    .bind(orgs)
    .bind(projects)
    .bind(apps)
    .fetch_all(pool)
    .await?)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, FromRow)]
pub struct EnvironmentRow {
    pub id: Uuid,
    pub project_id: Uuid,
    pub slug: String,
    pub name: String,
    pub kind: String,
    pub incus_project: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    /// `pending`, `created` or `adopted` (migration 0027; ADR 0012).
    pub incus_state: String,
    /// Why the Incus project is still pending, or what the last check found.
    pub incus_detail: String,
}

/// The columns of [`EnvironmentRow`], for a query over `environments e`.
pub const ENV_COLS: &str = "e.id, e.project_id, e.slug, e.name, e.kind, e.incus_project, e.created_at, e.incus_state, e.incus_detail";

pub async fn create_environment(
    db: impl sqlx::PgExecutor<'_>,
    project_id: Uuid,
    slug: &str,
    name: &str,
    kind: EnvKind,
    incus_project: Option<&str>,
) -> Result<EnvironmentRow> {
    sqlx::query_as("INSERT INTO environments AS e (id, project_id, slug, name, kind, incus_project) VALUES ($1,$2,$3,$4,$5,$6) RETURNING e.id, e.project_id, e.slug, e.name, e.kind, e.incus_project, e.created_at, e.incus_state, e.incus_detail")
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(slug)
        .bind(name)
        .bind(kind.as_str())
        .bind(incus_project)
        .fetch_one(db)
        .await
        .map_err(|e| db_conflict(e, "an environment with that identifier or Incus project"))
}

pub async fn list_environments(pool: &PgPool, project_id: Uuid) -> Result<Vec<EnvironmentRow>> {
    Ok(sqlx::query_as(&format!(
        "SELECT {ENV_COLS} FROM environments e WHERE e.project_id = $1 ORDER BY e.slug"
    ))
    .bind(project_id)
    .fetch_all(pool)
    .await?)
}

/// The Incus projects environments map to, sorted.
pub async fn environment_incus_projects(pool: &PgPool) -> Result<Vec<String>> {
    Ok(sqlx::query_scalar::<_, String>(
        "SELECT DISTINCT incus_project FROM environments WHERE incus_project IS NOT NULL ORDER BY 1",
    )
    .fetch_all(pool)
    .await?)
}

fn env_with_org(r: &sqlx::postgres::PgRow) -> (EnvironmentRow, Uuid) {
    (
        EnvironmentRow {
            id: r.get("id"),
            project_id: r.get("project_id"),
            slug: r.get("slug"),
            name: r.get("name"),
            kind: r.get("kind"),
            incus_project: r.get("incus_project"),
            created_at: r.get("created_at"),
            incus_state: r.get("incus_state"),
            incus_detail: r.get("incus_detail"),
        },
        r.get("organization_id"),
    )
}

/// The environment that owns an Incus project, with the ancestry needed to authorise against it.
pub async fn environment_by_incus_project(
    pool: &PgPool,
    incus_project: &str,
) -> Result<Option<(EnvironmentRow, Uuid)>> {
    let row = sqlx::query(&format!("SELECT {ENV_COLS}, p.organization_id FROM environments e JOIN projects p ON p.id = e.project_id WHERE e.incus_project = $1"))
        .bind(incus_project)
        .fetch_optional(pool)
        .await?;
    Ok(row.as_ref().map(env_with_org))
}

pub async fn environment_by_id(pool: &PgPool, id: Uuid) -> Result<Option<(EnvironmentRow, Uuid)>> {
    let row = sqlx::query(&format!("SELECT {ENV_COLS}, p.organization_id FROM environments e JOIN projects p ON p.id = e.project_id WHERE e.id = $1")).bind(id).fetch_optional(pool).await?;
    Ok(row.as_ref().map(env_with_org))
}

/// Everything needed to authorise a request about an application, resolved from the database.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppContext {
    pub application_id: Uuid,
    pub name: String,
    pub organization_id: Uuid,
    pub project_id: Uuid,
    pub environment_id: Option<Uuid>,
    pub environment_kind: Option<EnvKind>,
    pub incus_project: Option<String>,
    pub archived: bool,
}

impl AppContext {
    pub fn resource(&self) -> Resource {
        Resource::application(
            self.organization_id,
            self.project_id,
            self.application_id,
            self.environment_kind,
        )
    }
}

pub async fn application_context(
    db: impl sqlx::PgExecutor<'_>,
    name: &str,
) -> Result<Option<AppContext>> {
    let row = sqlx::query(
        "SELECT a.id, a.name, p.organization_id, a.project_id, a.environment_id, e.kind, e.incus_project,
                a.archived_at IS NOT NULL AS archived
         FROM applications a JOIN projects p ON p.id = a.project_id LEFT JOIN environments e ON e.id = a.environment_id WHERE a.name = $1",
    )
    .bind(name)
    .fetch_optional(db)
    .await?;
    Ok(row.map(|r| AppContext {
        application_id: r.get("id"),
        name: r.get("name"),
        organization_id: r.get("organization_id"),
        project_id: r.get("project_id"),
        environment_id: r.get("environment_id"),
        environment_kind: r
            .get::<Option<String>, _>("kind")
            .and_then(|k| EnvKind::parse(&k)),
        incus_project: r.get("incus_project"),
        archived: r.get("archived"),
    }))
}

pub async fn application_context_by_id(pool: &PgPool, id: Uuid) -> Result<Option<AppContext>> {
    let name: Option<String> = sqlx::query_scalar("SELECT name FROM applications WHERE id = $1")
        .bind(id)
        .fetch_optional(pool)
        .await?;
    match name {
        Some(n) => application_context(pool, &n).await,
        None => Ok(None),
    }
}

/// Filters and the page position for the jobs list.
#[derive(Debug, Default, Clone)]
pub struct JobQuery {
    /// `pending`, `running`, `succeeded`, `failed` or `cancelled`.
    pub status: Option<String>,
    /// Kinds starting with this, e.g. `instance.` or `volume.restore`.
    pub kind_prefix: Option<String>,
    /// The application's name, exactly.
    pub application: Option<String>,
    /// Only jobs older than this one: its creation time and id (the last job of the previous page).
    pub after: Option<(OffsetDateTime, Uuid)>,
}

/// Jobs newest first (ties by id), at most `limit` (1-500). `scope: None` is the whole
/// platform, including jobs that belong to no application; `Some` limits the list to the
/// applications the filter reaches. Callers ask for one more than they show to learn whether
/// another page exists.
///
/// Only the filters that are set are in the statement, so that each form is answered from an
/// index (migration 0057); `history_tests.rs` guards that.
pub async fn job_history(
    pool: &PgPool,
    scope: Option<&AccessFilter>,
    q: &JobQuery,
    limit: i64,
) -> Result<Vec<crate::JobView>> {
    Ok(job_history_statement(scope, q, limit.clamp(1, 500))
        .build_query_as()
        .fetch_all(pool)
        .await?)
}

pub(crate) fn job_history_statement(
    scope: Option<&AccessFilter>,
    q: &JobQuery,
    limit: i64,
) -> QueryBuilder<'static, Postgres> {
    let mut sql = QueryBuilder::new(format!("SELECT {} FROM ", crate::JOB_COLS));
    match scope.filter(|f| !all(f)) {
        None => {
            sql.push("jobs j WHERE true");
            if let Some(name) = &q.application {
                sql.push(" AND j.application_id = (SELECT id FROM applications WHERE name = ")
                    .push_bind(name.clone())
                    .push(")");
            }
            job_filters(&mut sql, q);
        }
        // The newest of each application the caller reaches, then the newest of those.
        Some(f) => {
            let (orgs, projects, apps) = arrays(f);
            sql.push("(SELECT a.id FROM applications a JOIN projects p ON p.id = a.project_id WHERE (p.organization_id = ANY(")
                .push_bind(orgs)
                .push(") OR a.project_id = ANY(")
                .push_bind(projects)
                .push(") OR a.id = ANY(")
                .push_bind(apps)
                .push("))");
            if let Some(name) = &q.application {
                sql.push(" AND a.name = ").push_bind(name.clone());
            }
            sql.push(
                ") mine CROSS JOIN LATERAL (SELECT * FROM jobs j WHERE j.application_id = mine.id",
            );
            job_filters(&mut sql, q);
            sql.push(" ORDER BY j.created_at DESC, j.id LIMIT ")
                .push_bind(limit)
                .push(") j");
        }
    }
    sql.push(" ORDER BY j.created_at DESC, j.id LIMIT ")
        .push_bind(limit);
    sql
}

fn job_filters(sql: &mut QueryBuilder<'_, Postgres>, q: &JobQuery) {
    if let Some(status) = &q.status {
        sql.push(" AND j.status = ").push_bind(status.clone());
    }
    if let Some(prefix) = &q.kind_prefix {
        sql.push(" AND j.kind LIKE ").push_bind(like_prefix(prefix));
    }
    if let Some((at, id)) = q.after {
        // The first condition alone lets the index start there.
        sql.push(" AND j.created_at <= ")
            .push_bind(at)
            .push(" AND (j.created_at < ")
            .push_bind(at)
            .push(" OR j.id > ")
            .push_bind(id)
            .push(")");
    }
}

/// Creates the application inside a project and environment, or returns the existing one if it
/// is already there. An application with that name in another project is a conflict.
pub async fn ensure_application_in(
    pool: &PgPool,
    name: &str,
    project_id: Uuid,
    environment_id: Option<Uuid>,
) -> Result<crate::Application> {
    ensure_application_in_tx(
        &mut *pool.acquire().await?,
        name,
        project_id,
        environment_id,
    )
    .await
}

/// [`ensure_application_in`] (the `_tx` form, as its name already ends in `_in`) inside the caller's transaction (`&mut tx`), so it commits or rolls back
/// with the caller's change and audit row; its own transaction becomes a savepoint.
pub async fn ensure_application_in_tx(
    conn: &mut sqlx::PgConnection,
    name: &str,
    project_id: Uuid,
    environment_id: Option<Uuid>,
) -> Result<crate::Application> {
    sqlx::query("INSERT INTO applications (id, name, project_id, environment_id) VALUES ($1, $2, $3, $4) ON CONFLICT (name) DO NOTHING")
        .bind(Uuid::new_v4())
        .bind(name)
        .bind(project_id)
        .bind(environment_id)
        .execute(&mut *conn)
        .await?;
    let row = sqlx::query("SELECT id, name, project_id FROM applications WHERE name = $1")
        .bind(name)
        .fetch_one(&mut *conn)
        .await?;
    if row.get::<Uuid, _>("project_id") != project_id {
        return Err(StoreError::Exists(format!(
            "an application named {name} already exists"
        )));
    }
    Ok(crate::Application {
        id: row.get("id"),
        name: row.get("name"),
    })
}

/// Applications the filter reaches, with their latest revision.
pub async fn list_applications_scoped(
    pool: &PgPool,
    f: &AccessFilter,
) -> Result<Vec<crate::ApplicationSummary>> {
    let (orgs, projects, apps) = arrays(f);
    Ok(sqlx::query_as(
        "SELECT a.id, a.name, max(r.revision) AS latest_revision, a.created_at
         FROM applications a JOIN projects p ON p.id = a.project_id LEFT JOIN application_revisions r ON r.application_id = a.id
         WHERE $1 OR p.organization_id = ANY($2) OR a.project_id = ANY($3) OR a.id = ANY($4)
         GROUP BY a.id ORDER BY a.name",
    )
    .bind(all(f))
    .bind(orgs)
    .bind(projects)
    .bind(apps)
    .fetch_all(pool)
    .await?)
}

// ---- users and groups -----------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, FromRow)]
pub struct UserRow {
    pub id: Uuid,
    pub issuer: String,
    pub subject: String,
    pub username: Option<String>,
    pub email: Option<String>,
    pub display_name: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    pub last_seen_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub disabled_at: Option<OffsetDateTime>,
}

const USER_COLS: &str =
    "id, issuer, subject, username, email, display_name, created_at, last_seen_at, disabled_at";

/// Remembers that a person signed in through their provider with a second factor, and whether one
/// of the provider's groups made them a Platform Super Admin. Writes only what is new.
pub async fn saw_second_factor(pool: &PgPool, user: Uuid, provider_admin: bool) -> Result<()> {
    sqlx::query(
        "UPDATE users SET mfa_seen_at = coalesce(mfa_seen_at, now()), mfa_provider_admin = $2
         WHERE id = $1 AND (mfa_seen_at IS NULL OR mfa_provider_admin <> $2)",
    )
    .bind(user)
    .bind(provider_admin)
    .execute(pool)
    .await?;
    Ok(())
}

/// Forgets who used a second factor through this issuer: what counts as one there has changed, or
/// the provider is gone. Whoever still gives one is seen again at their next request.
pub async fn forget_second_factors(db: impl sqlx::PgExecutor<'_>, issuer: &str) -> Result<()> {
    sqlx::query(
        "UPDATE users SET mfa_seen_at = NULL, mfa_provider_admin = false
         WHERE mfa_seen_at IS NOT NULL AND rtrim(issuer, '/') = $1",
    )
    .bind(issuer.trim_end_matches('/'))
    .execute(db)
    .await?;
    Ok(())
}

/// Whether an enabled person has signed in through one of these issuers with a second factor.
pub async fn second_factor_seen(pool: &PgPool, issuers: &[String]) -> Result<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM users WHERE disabled_at IS NULL AND mfa_seen_at IS NOT NULL
             AND rtrim(issuer, '/') = ANY($1))",
    )
    .bind(sources(issuers))
    .fetch_one(pool)
    .await?)
}

/// [`second_factor_seen`] for somebody who is a Platform Super Admin now: by a standing
/// assignment of their own, through a group, or through one of the provider's groups (as of their
/// last sign-in with a second factor). Emergency grants do not count: they end within hours. Nor
/// does a role limited to some environments: it does not reach the policies.
pub async fn super_admin_with_second_factor(pool: &PgPool, issuers: &[String]) -> Result<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM users u
             JOIN role_assignments ra ON ra.builtin_role = 'platform-super-admin' AND ra.scope_type = 'platform'
                 AND ra.kind = 'standard' AND ra.revoked_at IS NULL AND (ra.expires_at IS NULL OR ra.expires_at > now())
                 AND jsonb_typeof(ra.conditions->'environments') IS DISTINCT FROM 'array'
             WHERE u.disabled_at IS NULL AND u.mfa_seen_at IS NOT NULL AND rtrim(u.issuer, '/') = ANY($1)
               AND ((ra.principal_type = 'user' AND ra.principal_id = u.id)
                 OR (ra.principal_type = 'group' AND ra.principal_id IN (SELECT group_id FROM group_members WHERE user_id = u.id))
                 OR (ra.principal_type = 'group' AND u.mfa_provider_admin AND ra.principal_id IN
                        (SELECT id FROM groups WHERE external_source = rtrim(u.issuer, '/')))))",
    )
    .bind(sources(issuers))
    .fetch_one(pool)
    .await?)
}

/// Issuers as groups record them and tokens are matched: without a trailing slash.
fn sources(issuers: &[String]) -> Vec<&str> {
    issuers.iter().map(|i| i.trim_end_matches('/')).collect()
}

/// First sign-in creates the user; later ones refresh the profile and the last-seen time.
pub async fn upsert_user(
    db: impl sqlx::PgExecutor<'_>,
    issuer: &str,
    subject: &str,
    username: Option<&str>,
    email: Option<&str>,
    display_name: Option<&str>,
) -> Result<UserRow> {
    write_user(db, "", (issuer, subject), username, email, display_name).await
}

/// [`upsert_user`] for a request with an identity provider's token, which every such request
/// does: it does not wait for a standby ([`crate::pool::DO_NOT_WAIT`]).
pub async fn user_seen(
    pool: &PgPool,
    issuer: &str,
    subject: &str,
    username: Option<&str>,
    email: Option<&str>,
    display_name: Option<&str>,
) -> Result<UserRow> {
    let only = format!("WHERE {DO_NOT_WAIT}");
    write_user(
        pool,
        &only,
        (issuer, subject),
        username,
        email,
        display_name,
    )
    .await
}

async fn write_user(
    db: impl sqlx::PgExecutor<'_>,
    only: &str,
    (issuer, subject): (&str, &str),
    username: Option<&str>,
    email: Option<&str>,
    display_name: Option<&str>,
) -> Result<UserRow> {
    Ok(sqlx::query_as(&format!(
        "INSERT INTO users (id, issuer, subject, username, email, display_name, last_seen_at) SELECT $1,$2,$3,$4,$5,$6, now() {only}
         ON CONFLICT (issuer, subject) DO UPDATE SET username = EXCLUDED.username, email = EXCLUDED.email, display_name = EXCLUDED.display_name, last_seen_at = now()
         RETURNING {USER_COLS}"
    ))
    .bind(Uuid::new_v4())
    .bind(issuer)
    .bind(subject)
    .bind(username)
    .bind(email)
    .bind(display_name)
    .fetch_one(db)
    .await?)
}

pub async fn user(db: impl sqlx::PgExecutor<'_>, id: Uuid) -> Result<Option<UserRow>> {
    Ok(
        sqlx::query_as(&format!("SELECT {USER_COLS} FROM users WHERE id = $1"))
            .bind(id)
            .fetch_optional(db)
            .await?,
    )
}

/// A person by exact user name or e-mail address (case-insensitive), for adding them to a scope.
pub async fn find_user(pool: &PgPool, query: &str) -> Result<Option<UserRow>> {
    Ok(sqlx::query_as(&format!("SELECT {USER_COLS} FROM users WHERE lower(username) = lower($1) OR lower(email) = lower($1) ORDER BY created_at LIMIT 1")).bind(query).fetch_optional(pool).await?)
}

/// Disables or re-enables a person. Disabling also revokes every Apelora session they hold
/// (password and directory sign-ins), in the same transaction; returns how many.
/// Unguarded: to disable someone on a person's behalf use [`guarded_change`].
pub async fn set_user_disabled(pool: &PgPool, id: Uuid, disabled: bool) -> Result<u64> {
    set_user_disabled_in(&mut *pool.acquire().await?, id, disabled).await
}

/// [`set_user_disabled`] inside the caller's transaction (`&mut tx`), so it commits or rolls back
/// with the caller's change and audit row; its own transaction becomes a savepoint.
pub async fn set_user_disabled_in(
    conn: &mut sqlx::PgConnection,
    id: Uuid,
    disabled: bool,
) -> Result<u64> {
    let mut tx = sqlx::Connection::begin(&mut *conn).await?;
    let n = sqlx::query("UPDATE users SET disabled_at = CASE WHEN $2 THEN COALESCE(disabled_at, now()) ELSE NULL END WHERE id = $1").bind(id).bind(disabled).execute(&mut *tx).await?.rows_affected();
    if n == 0 {
        return Err(StoreError::NotFound(format!("user {id}")));
    }
    let revoked = if disabled {
        // Their personal tokens would be refused anyway; revoking them means re-enabling the
        // person does not bring old credentials back.
        crate::personal_tokens::revoke_all_in(&mut tx, id, "disabled").await?;
        crate::user_sessions::revoke_all_in(&mut tx, id, None).await?
    } else {
        0
    };
    tx.commit().await?;
    Ok(revoked)
}

/// Users visible under the filter: everyone for a platform-wide grant, otherwise people who
/// hold an assignment (directly or through a group) in a scope the filter reaches.
pub async fn list_users(pool: &PgPool, f: &AccessFilter) -> Result<Vec<UserRow>> {
    let (orgs, projects, apps) = arrays(f);
    Ok(sqlx::query_as(&format!(
        "SELECT {USER_COLS} FROM users u WHERE $1 OR EXISTS (
            SELECT 1 FROM role_assignments ra
            LEFT JOIN projects rp ON rp.id = ra.project_id
            LEFT JOIN applications rapp ON rapp.id = ra.application_id
            LEFT JOIN projects ap ON ap.id = rapp.project_id
            WHERE ra.revoked_at IS NULL
              AND ((ra.principal_type = 'user' AND ra.principal_id = u.id)
                   OR (ra.principal_type = 'group' AND ra.principal_id IN (SELECT group_id FROM group_members WHERE user_id = u.id)))
              AND (ra.organization_id = ANY($2) OR rp.organization_id = ANY($2) OR ap.organization_id = ANY($2)
                   OR ra.project_id = ANY($3) OR rapp.project_id = ANY($3)
                   OR ra.application_id = ANY($4)))
         ORDER BY u.username NULLS LAST, u.created_at"
    ))
    .bind(all(f))
    .bind(orgs)
    .bind(projects)
    .bind(apps)
    .fetch_all(pool)
    .await?)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, FromRow)]
pub struct GroupRow {
    pub id: Uuid,
    pub organization_id: Option<Uuid>,
    pub name: String,
    pub external_name: Option<String>,
    /// Who may assert membership of the external group: an OpenID Connect issuer, or
    /// `directory:<id>`. `None` on a mapping made before sources were recorded (migration 0033):
    /// it matches nothing until an administrator sets the source.
    pub external_source: Option<String>,
    pub description: String,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

const GROUP_COLS: &str =
    "id, organization_id, name, external_name, external_source, description, created_at";

/// A group outside Apelora that a group mirrors: its name as `source` spells it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExternalGroup<'a> {
    /// An OpenID Connect issuer, or `directory:<id>`.
    pub source: &'a str,
    /// The group's name in the source's tokens, or a directory group's full DN.
    pub name: &'a str,
}

/// The source of a directory's groups, as recorded with a mapping and a session.
pub fn directory_source(directory: Uuid) -> String {
    format!("directory:{directory}")
}

pub async fn create_group(
    db: impl sqlx::PgExecutor<'_>,
    organization_id: Option<Uuid>,
    name: &str,
    external: Option<ExternalGroup<'_>>,
    description: &str,
) -> Result<GroupRow> {
    sqlx::query_as(&format!("INSERT INTO groups (id, organization_id, name, external_name, external_source, description) VALUES ($1,$2,$3,$4,$5,$6) RETURNING {GROUP_COLS}"))
        .bind(Uuid::new_v4())
        .bind(organization_id)
        .bind(name)
        .bind(external.map(|e| e.name))
        .bind(external.map(|e| e.source))
        .bind(description)
        .fetch_one(db)
        .await
        .map_err(|e| db_conflict(e, "a group with that name, or a mapping of that source's group"))
}

/// Maps a group onto a group of `external.source` (or changes the mapping).
pub async fn set_group_external(
    db: impl sqlx::PgExecutor<'_>,
    id: Uuid,
    external: ExternalGroup<'_>,
) -> Result<GroupRow> {
    sqlx::query_as(&format!(
        "UPDATE groups SET external_name = $2, external_source = $3 WHERE id = $1 RETURNING {GROUP_COLS}"
    ))
    .bind(id)
    .bind(external.name)
    .bind(external.source)
    .fetch_optional(db)
    .await
    .map_err(|e| db_conflict(e, "a mapping of that source's group"))?
    .ok_or_else(|| StoreError::NotFound(format!("group {id}")))
}

/// Gives mappings made before sources were recorded (migration 0033) a source, once: only when
/// the caller found exactly one source, and only the first time it is asked (the marker in
/// `platform_settings` goes from `pending` to `done` in the same transaction, with an audit row
/// `group.sources.backfill` by the control plane). Returns how many mappings were bound and how
/// many are still without a source, or `None` when it had run already.
pub async fn backfill_group_sources(
    pool: &PgPool,
    only_source: Option<&str>,
) -> Result<Option<Backfill>> {
    let mut tx = pool.begin().await?;
    let claimed = sqlx::query(
        "UPDATE platform_settings SET value = '\"done\"'::jsonb, updated_at = now(), updated_by = 'control-plane'
         WHERE key = 'identity.group_sources_backfill' AND value = '\"pending\"'::jsonb",
    )
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if claimed == 0 {
        return Ok(None);
    }
    let bound = match only_source {
        Some(source) => {
            sqlx::query(
                "UPDATE groups SET external_source = $1 WHERE external_name IS NOT NULL AND external_source IS NULL",
            )
            .bind(source)
            .execute(&mut *tx)
            .await?
            .rows_affected()
        }
        None => 0,
    };
    let unbound: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM groups WHERE external_name IS NOT NULL AND external_source IS NULL",
    )
    .fetch_one(&mut *tx)
    .await?;
    audit_event(
        &mut *tx,
        &AuditEntry {
            actor: "control-plane",
            actor_type: "system",
            actor_name: None,
            action: "group.sources.backfill",
            target: only_source.unwrap_or("-"),
            outcome: "success",
            scope: None,
            detail: &json!({ "bound": bound, "source": only_source, "stillWithoutSource": unbound }),
        },
    )
    .await?;
    tx.commit().await?;
    Ok(Some(Backfill {
        bound,
        without_source: u64::try_from(unbound).unwrap_or_default(),
    }))
}

/// What [`backfill_group_sources`] did: mappings bound to the only source, and mappings left
/// without one (they match nobody until an administrator sets a source).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Backfill {
    pub bound: u64,
    pub without_source: u64,
}

pub async fn group(pool: &PgPool, id: Uuid) -> Result<Option<GroupRow>> {
    Ok(
        sqlx::query_as(&format!("SELECT {GROUP_COLS} FROM groups WHERE id = $1"))
            .bind(id)
            .fetch_optional(pool)
            .await?,
    )
}

/// Platform groups are visible only to a platform-wide grant; organization groups to the
/// organization's scope.
pub async fn list_groups(pool: &PgPool, f: &AccessFilter) -> Result<Vec<GroupRow>> {
    let (orgs, projects, _) = arrays(f);
    Ok(sqlx::query_as(&format!(
        "SELECT {GROUP_COLS} FROM groups g WHERE $1 OR g.organization_id = ANY($2)
            OR g.organization_id IN (SELECT organization_id FROM projects WHERE id = ANY($3)) ORDER BY g.name"
    ))
    .bind(all(f))
    .bind(orgs)
    .bind(projects)
    .fetch_all(pool)
    .await?)
}

pub async fn add_group_member(
    db: impl sqlx::PgExecutor<'_>,
    group_id: Uuid,
    user_id: Uuid,
    by: &str,
) -> Result<()> {
    sqlx::query("INSERT INTO group_members (group_id, user_id, added_by) VALUES ($1,$2,$3) ON CONFLICT DO NOTHING").bind(group_id).bind(user_id).bind(by).execute(db).await.map_err(|e| db_conflict(e, "that membership"))?;
    Ok(())
}

/// Unguarded: on a person's behalf use [`change_keeping_a_super_admin`].
pub async fn remove_group_member(
    db: impl sqlx::PgExecutor<'_>,
    group_id: Uuid,
    user_id: Uuid,
) -> Result<()> {
    sqlx::query("DELETE FROM group_members WHERE group_id = $1 AND user_id = $2")
        .bind(group_id)
        .bind(user_id)
        .execute(db)
        .await?;
    Ok(())
}

pub async fn group_members(pool: &PgPool, group_id: Uuid) -> Result<Vec<UserRow>> {
    Ok(sqlx::query_as(&format!("SELECT {USER_COLS} FROM users WHERE id IN (SELECT user_id FROM group_members WHERE group_id = $1) ORDER BY username NULLS LAST")).bind(group_id).fetch_all(pool).await?)
}

/// Groups a person belongs to: by local membership, and by the group names their credential
/// carries, matched only against mappings of the credential's own `source` (its issuer, or
/// `directory:<id>`). Without a source, or for a mapping without one, names match nothing.
pub async fn groups_of(
    db: impl sqlx::PgExecutor<'_>,
    user_id: Uuid,
    source: Option<&str>,
    token_groups: &BTreeSet<String>,
) -> Result<BTreeSet<Uuid>> {
    let names: Vec<String> = token_groups.iter().cloned().collect();
    let rows = sqlx::query(
        "SELECT id FROM groups WHERE id IN (SELECT group_id FROM group_members WHERE user_id = $1)
            OR ($3::text IS NOT NULL AND external_source = $3 AND external_name = ANY($2))",
    )
    .bind(user_id)
    .bind(names)
    .bind(source)
    .fetch_all(db)
    .await?;
    Ok(rows.into_iter().map(|r| r.get("id")).collect())
}

/// Groups the person belongs to by membership recorded in Apelora (not by identity-provider claim).
pub async fn member_groups(pool: &PgPool, user_id: Uuid) -> Result<BTreeSet<Uuid>> {
    let rows = sqlx::query("SELECT group_id FROM group_members WHERE user_id = $1")
        .bind(user_id)
        .fetch_all(pool)
        .await?;
    Ok(rows.into_iter().map(|r| r.get("group_id")).collect())
}

/// Of these groups, those that mirror an identity-provider group (they have an external name).
pub async fn external_groups(pool: &PgPool, ids: &BTreeSet<Uuid>) -> Result<BTreeSet<Uuid>> {
    let ids: Vec<Uuid> = ids.iter().copied().collect();
    let rows =
        sqlx::query("SELECT id FROM groups WHERE id = ANY($1) AND external_name IS NOT NULL")
            .bind(ids)
            .fetch_all(pool)
            .await?;
    Ok(rows.into_iter().map(|r| r.get("id")).collect())
}

// ---- roles and assignments ------------------------------------------------------------------

pub async fn create_custom_role(
    db: impl sqlx::PgExecutor<'_>,
    name: &str,
    description: &str,
    permissions: &BTreeSet<String>,
    by: &str,
) -> Result<CustomRole> {
    let id = Uuid::new_v4();
    sqlx::query("INSERT INTO custom_roles (id, name, description, permissions, created_by) VALUES ($1,$2,$3,$4,$5)")
        .bind(id)
        .bind(name)
        .bind(description)
        .bind(permissions.iter().cloned().collect::<Vec<_>>())
        .bind(by)
        .execute(db)
        .await
        .map_err(|e| db_conflict(e, "a role with that name"))?;
    Ok(CustomRole {
        id,
        name: name.to_owned(),
        description: description.to_owned(),
        permissions: permissions.clone(),
    })
}

pub async fn list_custom_roles(db: impl sqlx::PgExecutor<'_>) -> Result<Vec<CustomRole>> {
    let rows =
        sqlx::query("SELECT id, name, description, permissions FROM custom_roles ORDER BY name")
            .fetch_all(db)
            .await?;
    Ok(rows
        .into_iter()
        .map(|r| CustomRole {
            id: r.get("id"),
            name: r.get("name"),
            description: r.get("description"),
            permissions: r.get::<Vec<String>, _>("permissions").into_iter().collect(),
        })
        .collect())
}

pub async fn custom_role(pool: &PgPool, id: Uuid) -> Result<Option<CustomRole>> {
    Ok(list_custom_roles(pool)
        .await?
        .into_iter()
        .find(|r| r.id == id))
}

/// Refuses while any assignment (even a revoked one, which the audit trail still refers to) uses the role.
pub async fn delete_custom_role(db: impl sqlx::PgExecutor<'_>, id: Uuid) -> Result<()> {
    let n = sqlx::query("DELETE FROM custom_roles WHERE id = $1")
        .bind(id)
        .execute(db)
        .await
        .map_err(|e| db_conflict(e, "the role"))?
        .rows_affected();
    if n == 0 {
        Err(StoreError::NotFound(format!("role {id}")))
    } else {
        Ok(())
    }
}

#[derive(Debug, Clone)]
pub struct NewAssignment {
    pub principal: PrincipalRef,
    pub role: RoleRef,
    pub scope: Scope,
    pub conditions: Conditions,
    pub kind: AssignmentKind,
    pub expires_at: Option<OffsetDateTime>,
    pub reason: Option<String>,
    pub created_by: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AssignmentRow {
    pub id: Uuid,
    pub principal_type: String,
    pub principal_id: Uuid,
    pub builtin_role: Option<String>,
    pub custom_role_id: Option<Uuid>,
    pub scope: Scope,
    pub conditions: Value,
    pub kind: String,
    #[serde(with = "time::serde::rfc3339::option")]
    pub expires_at: Option<OffsetDateTime>,
    pub reason: Option<String>,
    pub created_by: String,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    pub revoked_at: Option<OffsetDateTime>,
}

fn scope_columns(
    s: &Scope,
) -> (
    &'static str,
    Option<Uuid>,
    Option<Uuid>,
    Option<Uuid>,
    Option<String>,
) {
    match s {
        Scope::Platform => ("platform", None, None, None, None),
        Scope::Organization { id } => ("organization", Some(*id), None, None, None),
        Scope::Project { id } => ("project", None, Some(*id), None, None),
        Scope::Application { id } => ("application", None, None, Some(*id), None),
        Scope::Pool { name } => ("pool", None, None, None, Some(name.clone())),
    }
}

fn scope_from(row: &sqlx::postgres::PgRow) -> Option<Scope> {
    match row.get::<String, _>("scope_type").as_str() {
        "platform" => Some(Scope::Platform),
        "organization" => row
            .get::<Option<Uuid>, _>("organization_id")
            .map(|id| Scope::Organization { id }),
        "project" => row
            .get::<Option<Uuid>, _>("project_id")
            .map(|id| Scope::Project { id }),
        "application" => row
            .get::<Option<Uuid>, _>("application_id")
            .map(|id| Scope::Application { id }),
        "pool" => row
            .get::<Option<String>, _>("pool")
            .map(|name| Scope::Pool { name }),
        _ => None,
    }
}

fn principal_columns(p: &PrincipalRef) -> (&'static str, Uuid) {
    match p {
        PrincipalRef::User { id } => ("user", *id),
        PrincipalRef::Group { id } => ("group", *id),
        PrincipalRef::Service { id } => ("service", *id),
    }
}

pub async fn insert_assignment(db: impl sqlx::PgExecutor<'_>, a: &NewAssignment) -> Result<Uuid> {
    let id = Uuid::new_v4();
    let (st, org, proj, app, pool_name) = scope_columns(&a.scope);
    let (pt, pid) = principal_columns(&a.principal);
    let (builtin, custom) = match &a.role {
        RoleRef::Builtin { key } => (Some(key.clone()), None),
        RoleRef::Custom { id } => (None, Some(*id)),
    };
    sqlx::query(
        "INSERT INTO role_assignments (id, principal_type, principal_id, builtin_role, custom_role_id, scope_type, organization_id, project_id, application_id, pool, conditions, kind, expires_at, reason, created_by)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15)",
    )
    .bind(id)
    .bind(pt)
    .bind(pid)
    .bind(builtin)
    .bind(custom)
    .bind(st)
    .bind(org)
    .bind(proj)
    .bind(app)
    .bind(pool_name)
    .bind(serde_json::to_value(&a.conditions).unwrap_or_else(|_| json!({})))
    .bind(if a.kind == AssignmentKind::Emergency { "emergency" } else { "standard" })
    .bind(a.expires_at)
    .bind(&a.reason)
    .bind(&a.created_by)
    .execute(db)
    .await
    .map_err(|e| db_conflict(e, "that assignment"))?;
    Ok(id)
}

/// Unguarded: on a person's behalf use [`change_keeping_a_super_admin`].
pub async fn revoke_assignment(db: impl sqlx::PgExecutor<'_>, id: Uuid, by: &str) -> Result<()> {
    let n = sqlx::query("UPDATE role_assignments SET revoked_at = now(), revoked_by = $2 WHERE id = $1 AND revoked_at IS NULL").bind(id).bind(by).execute(db).await?.rows_affected();
    if n == 0 {
        Err(StoreError::NotFound(format!("assignment {id}")))
    } else {
        Ok(())
    }
}

fn to_row(r: &sqlx::postgres::PgRow) -> Option<AssignmentRow> {
    Some(AssignmentRow {
        id: r.get("id"),
        principal_type: r.get("principal_type"),
        principal_id: r.get("principal_id"),
        builtin_role: r.get("builtin_role"),
        custom_role_id: r.get("custom_role_id"),
        scope: scope_from(r)?,
        conditions: r.get("conditions"),
        kind: r.get("kind"),
        expires_at: r.get("expires_at"),
        reason: r.get("reason"),
        created_by: r.get("created_by"),
        created_at: r.get("created_at"),
        revoked_at: r.get("revoked_at"),
    })
}

const ASSIGNMENT_COLS: &str = "id, principal_type, principal_id, builtin_role, custom_role_id, scope_type, organization_id, project_id, application_id, pool, conditions, kind, expires_at, reason, created_by, created_at, revoked_at";

pub async fn assignment(pool: &PgPool, id: Uuid) -> Result<Option<AssignmentRow>> {
    let row = sqlx::query(&format!(
        "SELECT {ASSIGNMENT_COLS} FROM role_assignments WHERE id = $1"
    ))
    .bind(id)
    .fetch_optional(pool)
    .await?;
    Ok(row.as_ref().and_then(to_row))
}

/// Assignments in scopes the filter reaches (including those of a project's applications),
/// optionally only those of one principal. Revoked ones are included for the audit view.
pub async fn list_assignments(
    pool: &PgPool,
    f: &AccessFilter,
    principal: Option<PrincipalRef>,
    include_revoked: bool,
) -> Result<Vec<AssignmentRow>> {
    let (orgs, projects, apps) = arrays(f);
    let (pt, pid) = principal
        .map(|p| principal_columns(&p))
        .map_or((None, None), |(t, i)| (Some(t), Some(i)));
    let rows = sqlx::query(&format!(
        "SELECT {ASSIGNMENT_COLS} FROM role_assignments ra
         WHERE ($5 OR ra.revoked_at IS NULL)
           AND ($6::text IS NULL OR (ra.principal_type = $6 AND ra.principal_id = $7))
           AND ($1 OR ra.organization_id = ANY($2) OR ra.project_id = ANY($3) OR ra.application_id = ANY($4)
                OR ra.project_id IN (SELECT id FROM projects WHERE organization_id = ANY($2))
                OR ra.application_id IN (SELECT id FROM applications WHERE project_id = ANY($3) OR project_id IN (SELECT id FROM projects WHERE organization_id = ANY($2))))
         ORDER BY ra.created_at DESC LIMIT 1000"
    ))
    .bind(all(f))
    .bind(orgs)
    .bind(projects)
    .bind(apps)
    .bind(include_revoked)
    .bind(pt)
    .bind(pid)
    .fetch_all(pool)
    .await?;
    Ok(rows.iter().filter_map(to_row).collect())
}

/// Builds the decision engine for a caller: their live assignments (their own and their
/// groups'), the custom roles those use, and the enabled access policies.
pub async fn load_engine(pool: &PgPool, principals: &[PrincipalRef]) -> Result<Engine> {
    load_engine_in(&mut *pool.acquire().await?, principals).await
}

/// [`load_engine`] on a connection the caller holds: every signed-in request loads one, and each
/// connection taken from the pool costs two more trips to the database.
pub async fn load_engine_in(
    conn: &mut sqlx::PgConnection,
    principals: &[PrincipalRef],
) -> Result<Engine> {
    let (types, ids): (Vec<String>, Vec<Uuid>) = principals
        .iter()
        .map(|p| {
            let (t, i) = principal_columns(p);
            (t.to_owned(), i)
        })
        .unzip();
    let rows = sqlx::query(&format!(
        "SELECT {ASSIGNMENT_COLS} FROM role_assignments ra
         WHERE ra.revoked_at IS NULL AND (ra.expires_at IS NULL OR ra.expires_at > now())
           AND EXISTS (SELECT 1 FROM unnest($1::text[], $2::uuid[]) AS p(t, i) WHERE p.t = ra.principal_type AND p.i = ra.principal_id)"
    ))
    .bind(types)
    .bind(ids)
    .fetch_all(&mut *conn)
    .await?;
    let mut assignments = Vec::new();
    for r in &rows {
        let Some(scope) = scope_from(r) else { continue };
        let principal = match (
            r.get::<String, _>("principal_type").as_str(),
            r.get::<Uuid, _>("principal_id"),
        ) {
            ("user", id) => PrincipalRef::User { id },
            ("group", id) => PrincipalRef::Group { id },
            ("service", id) => PrincipalRef::Service { id },
            _ => continue,
        };
        let role = match (
            r.get::<Option<String>, _>("builtin_role"),
            r.get::<Option<Uuid>, _>("custom_role_id"),
        ) {
            (Some(key), None) => RoleRef::Builtin { key },
            (None, Some(id)) => RoleRef::Custom { id },
            _ => continue,
        };
        assignments.push(Assignment {
            id: r.get("id"),
            principal,
            role,
            scope,
            conditions: serde_json::from_value(r.get::<Value, _>("conditions")).unwrap_or_default(),
            expires_at: r
                .get::<Option<OffsetDateTime>, _>("expires_at")
                .map(|t| t.unix_timestamp()),
            revoked: false,
            kind: if r.get::<String, _>("kind") == "emergency" {
                AssignmentKind::Emergency
            } else {
                AssignmentKind::Standard
            },
        });
    }
    let custom_ids: Vec<Uuid> = assignments
        .iter()
        .filter_map(|a| {
            if let RoleRef::Custom { id } = a.role {
                Some(id)
            } else {
                None
            }
        })
        .collect();
    let mut custom_roles = HashMap::new();
    if !custom_ids.is_empty() {
        for c in list_custom_roles(&mut *conn).await? {
            if custom_ids.contains(&c.id) {
                custom_roles.insert(c.id, c);
            }
        }
    }
    Ok(Engine {
        assignments,
        custom_roles,
        policies: load_policies(&mut *conn).await?,
    })
}

// ---- access policies ------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, FromRow)]
pub struct PolicyRow {
    pub id: Uuid,
    pub name: String,
    pub kind: String,
    pub parameters: Value,
    pub enabled: bool,
    pub updated_by: String,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
}

pub async fn list_policies(db: impl sqlx::PgExecutor<'_>) -> Result<Vec<PolicyRow>> {
    Ok(sqlx::query_as("SELECT id, name, kind, parameters, enabled, updated_by, updated_at FROM access_policies ORDER BY name").fetch_all(db).await?)
}

pub async fn save_policy(
    db: impl sqlx::PgExecutor<'_>,
    name: &str,
    kind: &str,
    parameters: &Value,
    enabled: bool,
    by: &str,
) -> Result<PolicyRow> {
    sqlx::query_as(
        "INSERT INTO access_policies (id, name, kind, parameters, enabled, updated_by) VALUES ($1,$2,$3,$4,$5,$6)
         ON CONFLICT (name) DO UPDATE SET kind = EXCLUDED.kind, parameters = EXCLUDED.parameters, enabled = EXCLUDED.enabled, updated_by = EXCLUDED.updated_by, updated_at = now()
         RETURNING id, name, kind, parameters, enabled, updated_by, updated_at",
    )
    .bind(Uuid::new_v4())
    .bind(name)
    .bind(kind)
    .bind(parameters)
    .bind(enabled)
    .bind(by)
    .fetch_one(db)
    .await
    .map_err(|e| db_conflict(e, "that policy"))
}

pub async fn delete_policy(db: impl sqlx::PgExecutor<'_>, id: Uuid) -> Result<()> {
    let n = sqlx::query("DELETE FROM access_policies WHERE id = $1")
        .bind(id)
        .execute(db)
        .await?
        .rows_affected();
    if n == 0 {
        Err(StoreError::NotFound(format!("policy {id}")))
    } else {
        Ok(())
    }
}

pub async fn load_policies(db: impl sqlx::PgExecutor<'_>) -> Result<Policies> {
    let mut p = Policies::default();
    for row in list_policies(db).await?.into_iter().filter(|r| r.enabled) {
        match row.kind.as_str() {
            "mfa" => {
                if let Some(list) = row.parameters.get("environments").and_then(Value::as_array) {
                    p.mfa_for_environments.extend(
                        list.iter()
                            .filter_map(Value::as_str)
                            .filter_map(EnvKind::parse),
                    );
                }
                if row
                    .parameters
                    .get("infrastructure")
                    .and_then(Value::as_bool)
                    == Some(true)
                {
                    p.mfa_for_infrastructure = true;
                }
            }
            "approval" => {
                if let Some(list) = row.parameters.get("actions").and_then(Value::as_array) {
                    p.extra_approval
                        .extend(list.iter().filter_map(Value::as_str).map(str::to_owned));
                }
            }
            _ => {}
        }
    }
    Ok(p)
}

// ---- service identities ---------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, FromRow)]
pub struct ServiceIdentityRow {
    pub id: Uuid,
    pub name: String,
    pub kind: String,
    pub credential_ref: Option<String>,
    pub restrictions: Value,
    pub created_by: String,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    pub expires_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub disabled_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub last_used_at: Option<OffsetDateTime>,
}

const SERVICE_COLS: &str = "id, name, kind, credential_ref, restrictions, created_by, created_at, expires_at, disabled_at, last_used_at";

fn hash(token: &str) -> Vec<u8> {
    Sha256::digest(token.as_bytes()).to_vec()
}

/// Registers a service identity. Automation identities also get an API token, returned once.
pub async fn create_service_identity(
    db: impl sqlx::PgExecutor<'_>,
    name: &str,
    kind: &str,
    credential_ref: Option<&str>,
    restrictions: &Value,
    expires_at: Option<OffsetDateTime>,
    by: &str,
) -> Result<(ServiceIdentityRow, Option<String>)> {
    let token = if kind == "automation" {
        let mut bytes = [0u8; 32];
        getrandom::fill(&mut bytes)
            .map_err(|e| StoreError::Conflict(format!("no randomness available: {e}")))?;
        Some(format!(
            "aps_{}",
            bytes.iter().map(|b| format!("{b:02x}")).collect::<String>()
        ))
    } else {
        None
    };
    let row = sqlx::query_as(&format!(
        "INSERT INTO service_identities (id, name, kind, credential_ref, restrictions, token_hash, created_by, expires_at) VALUES ($1,$2,$3,$4,$5,$6,$7,$8) RETURNING {SERVICE_COLS}"
    ))
    .bind(Uuid::new_v4())
    .bind(name)
    .bind(kind)
    .bind(credential_ref)
    .bind(restrictions)
    .bind(token.as_deref().map(hash))
    .bind(by)
    .bind(expires_at)
    .fetch_one(db)
    .await
    .map_err(|e| db_conflict(e, "a service identity with that name"))?;
    Ok((row, token))
}

pub async fn list_service_identities(pool: &PgPool) -> Result<Vec<ServiceIdentityRow>> {
    Ok(sqlx::query_as(&format!(
        "SELECT {SERVICE_COLS} FROM service_identities ORDER BY name"
    ))
    .fetch_all(pool)
    .await?)
}

pub async fn set_service_identity_disabled(
    db: impl sqlx::PgExecutor<'_>,
    id: Uuid,
    disabled: bool,
) -> Result<()> {
    let n = sqlx::query("UPDATE service_identities SET disabled_at = CASE WHEN $2 THEN COALESCE(disabled_at, now()) ELSE NULL END WHERE id = $1").bind(id).bind(disabled).execute(db).await?.rows_affected();
    if n == 0 {
        Err(StoreError::NotFound(format!("service identity {id}")))
    } else {
        Ok(())
    }
}

/// The automation identity a presented API token belongs to, if it is live.
pub async fn authenticate_service(
    pool: &PgPool,
    token: &str,
) -> Result<Option<ServiceIdentityRow>> {
    let row = sqlx::query_as::<_, ServiceIdentityRow>(&format!(
        "WITH live AS (
             SELECT * FROM service_identities
             WHERE token_hash = $1 AND kind = 'automation' AND disabled_at IS NULL AND (expires_at IS NULL OR expires_at > now())),
         used AS (
             UPDATE service_identities SET last_used_at = now()
             WHERE id IN (SELECT id FROM live) AND (last_used_at IS NULL OR last_used_at < now() - {USE_RECORDED_EVERY})
               AND {DO_NOT_WAIT})
         SELECT {SERVICE_COLS} FROM live"
    ))
    .bind(hash(token))
    .fetch_optional(pool)
    .await?;
    Ok(row)
}

// ---- approvals ------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, FromRow)]
pub struct ApprovalRow {
    pub id: Uuid,
    pub action: String,
    pub target: String,
    pub requester: String,
    pub approver: Option<String>,
    pub state: String,
    pub reason: String,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub expires_at: OffsetDateTime,
}

const APPROVAL_COLS: &str =
    "id, action, target, requester, approver, state, reason, created_at, expires_at";

fn state_of(s: &str) -> ApprovalState {
    match s {
        "approved" => ApprovalState::Approved,
        "rejected" => ApprovalState::Rejected,
        "cancelled" => ApprovalState::Cancelled,
        "consumed" => ApprovalState::Consumed,
        _ => ApprovalState::Pending,
    }
}
fn state_name(s: ApprovalState) -> &'static str {
    match s {
        ApprovalState::Pending => "pending",
        ApprovalState::Approved => "approved",
        ApprovalState::Rejected => "rejected",
        ApprovalState::Cancelled => "cancelled",
        ApprovalState::Consumed => "consumed",
    }
}
fn domain(r: &ApprovalRow) -> Approval {
    Approval {
        action: r.action.clone(),
        target: r.target.clone(),
        requester: r.requester.clone(),
        approver: r.approver.clone(),
        state: state_of(&r.state),
        expires_at: r.expires_at.unix_timestamp(),
    }
}

pub async fn request_approval(
    db: impl sqlx::PgExecutor<'_>,
    action: &str,
    target: &str,
    requester: &str,
    reason: &str,
) -> Result<ApprovalRow> {
    let a = Approval::request(
        action,
        target,
        requester,
        OffsetDateTime::now_utc().unix_timestamp(),
    );
    Ok(sqlx::query_as(&format!("INSERT INTO approvals (id, action, target, requester, reason, expires_at) VALUES ($1,$2,$3,$4,$5, to_timestamp($6)) RETURNING {APPROVAL_COLS}"))
        .bind(Uuid::new_v4())
        .bind(action)
        .bind(target)
        .bind(requester)
        .bind(reason)
        .bind(a.expires_at as f64)
        .fetch_one(db)
        .await?)
}

/// How many requests this person has waiting for a decision.
pub async fn count_open_approvals(pool: &PgPool, requester: &str) -> Result<i64> {
    Ok(sqlx::query_scalar(
        "SELECT count(*) FROM approvals WHERE requester = $1 AND state = 'pending' AND expires_at > now()",
    )
    .bind(requester)
    .fetch_one(pool)
    .await?)
}

/// Open requests for any of these actions, newest first (at most 500), whoever asked.
pub async fn list_open_approvals_for(pool: &PgPool, actions: &[&str]) -> Result<Vec<ApprovalRow>> {
    let actions: Vec<String> = actions.iter().map(|a| (*a).to_owned()).collect();
    Ok(sqlx::query_as(&format!(
        "SELECT {APPROVAL_COLS} FROM approvals WHERE action = ANY($1) AND state = 'pending' AND expires_at > now() ORDER BY created_at DESC LIMIT 500"
    ))
    .bind(actions)
    .fetch_all(pool)
    .await?)
}

pub async fn approval(pool: &PgPool, id: Uuid) -> Result<Option<ApprovalRow>> {
    Ok(sqlx::query_as(&format!(
        "SELECT {APPROVAL_COLS} FROM approvals WHERE id = $1"
    ))
    .bind(id)
    .fetch_optional(pool)
    .await?)
}

pub async fn list_approvals(
    pool: &PgPool,
    requester: Option<&str>,
    only_open: bool,
) -> Result<Vec<ApprovalRow>> {
    Ok(sqlx::query_as(&format!(
        "SELECT {APPROVAL_COLS} FROM approvals WHERE ($1::text IS NULL OR requester = $1) AND (NOT $2 OR (state = 'pending' AND expires_at > now())) ORDER BY created_at DESC LIMIT 200"
    ))
    .bind(requester)
    .bind(only_open)
    .fetch_all(pool)
    .await?)
}

/// Approves or rejects. `approver_may` is the caller's authorisation check for the action.
pub async fn decide_approval(
    pool: &PgPool,
    id: Uuid,
    approver: &str,
    approver_may: bool,
    approve: bool,
) -> Result<std::result::Result<ApprovalRow, apelora_auth::ApprovalError>> {
    decide_approval_in(
        &mut *pool.acquire().await?,
        id,
        approver,
        approver_may,
        approve,
    )
    .await
}

/// [`decide_approval`] inside the caller's transaction (`&mut tx`), so it commits or rolls back
/// with the caller's change and audit row; its own transaction becomes a savepoint.
pub async fn decide_approval_in(
    conn: &mut sqlx::PgConnection,
    id: Uuid,
    approver: &str,
    approver_may: bool,
    approve: bool,
) -> Result<std::result::Result<ApprovalRow, apelora_auth::ApprovalError>> {
    let mut tx = sqlx::Connection::begin(&mut *conn).await?;
    let Some(row) = sqlx::query_as::<_, ApprovalRow>(&format!(
        "SELECT {APPROVAL_COLS} FROM approvals WHERE id = $1 FOR UPDATE"
    ))
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Err(StoreError::NotFound(format!("approval {id}")));
    };
    let now = OffsetDateTime::now_utc().unix_timestamp();
    match domain(&row).decide(approver, approver_may, approve, now) {
        Err(e) => Ok(Err(e)),
        Ok(next) => {
            let updated = sqlx::query_as(&format!("UPDATE approvals SET state = $2, approver = $3, decided_at = now(), expires_at = to_timestamp($4) WHERE id = $1 RETURNING {APPROVAL_COLS}"))
                .bind(id)
                .bind(state_name(next.state))
                .bind(&next.approver)
                .bind(next.expires_at as f64)
                .fetch_one(&mut *tx)
                .await?;
            tx.commit().await?;
            Ok(Ok(updated))
        }
    }
}

pub async fn cancel_approval(
    pool: &PgPool,
    id: Uuid,
    who: &str,
) -> Result<std::result::Result<ApprovalRow, apelora_auth::ApprovalError>> {
    cancel_approval_in(&mut *pool.acquire().await?, id, who).await
}

/// [`cancel_approval`] inside the caller's transaction (`&mut tx`), so it commits or rolls back
/// with the caller's change and audit row; its own transaction becomes a savepoint.
pub async fn cancel_approval_in(
    conn: &mut sqlx::PgConnection,
    id: Uuid,
    who: &str,
) -> Result<std::result::Result<ApprovalRow, apelora_auth::ApprovalError>> {
    let mut tx = sqlx::Connection::begin(&mut *conn).await?;
    let Some(row) = sqlx::query_as::<_, ApprovalRow>(&format!(
        "SELECT {APPROVAL_COLS} FROM approvals WHERE id = $1 FOR UPDATE"
    ))
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Err(StoreError::NotFound(format!("approval {id}")));
    };
    match domain(&row).cancel(who) {
        Err(e) => Ok(Err(e)),
        Ok(next) => {
            let updated = sqlx::query_as(&format!(
                "UPDATE approvals SET state = $2 WHERE id = $1 RETURNING {APPROVAL_COLS}"
            ))
            .bind(id)
            .bind(state_name(next.state))
            .fetch_one(&mut *tx)
            .await?;
            tx.commit().await?;
            Ok(Ok(updated))
        }
    }
}

/// Spends an approval for exactly this action and target, once. Atomic: two concurrent
/// attempts cannot both succeed.
pub async fn consume_approval(
    pool: &PgPool,
    id: Uuid,
    action: &str,
    target: &str,
    who: &str,
) -> Result<std::result::Result<ApprovalRow, apelora_auth::ApprovalError>> {
    consume_approval_in(&mut *pool.acquire().await?, id, action, target, who).await
}

/// [`consume_approval`] inside the caller's transaction (`&mut tx`), so it commits or rolls back
/// with the caller's change and audit row; its own transaction becomes a savepoint.
pub async fn consume_approval_in(
    conn: &mut sqlx::PgConnection,
    id: Uuid,
    action: &str,
    target: &str,
    who: &str,
) -> Result<std::result::Result<ApprovalRow, apelora_auth::ApprovalError>> {
    let mut tx = sqlx::Connection::begin(&mut *conn).await?;
    let Some(row) = sqlx::query_as::<_, ApprovalRow>(&format!(
        "SELECT {APPROVAL_COLS} FROM approvals WHERE id = $1 FOR UPDATE"
    ))
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Err(StoreError::NotFound(format!("approval {id}")));
    };
    let now = OffsetDateTime::now_utc().unix_timestamp();
    match domain(&row).consume(action, target, who, now) {
        Err(e) => Ok(Err(e)),
        Ok(next) => {
            let updated = sqlx::query_as(&format!("UPDATE approvals SET state = $2, consumed_at = now() WHERE id = $1 RETURNING {APPROVAL_COLS}")).bind(id).bind(state_name(next.state)).fetch_one(&mut *tx).await?;
            tx.commit().await?;
            Ok(Ok(updated))
        }
    }
}

/// Gives a spent approval back to `who`, who spent it, because the action was refused before
/// anything happened. Part of the caller's transaction, with the audit row that says so.
pub async fn give_back_approval_in(
    conn: &mut sqlx::PgConnection,
    id: Uuid,
    who: &str,
) -> Result<std::result::Result<(), apelora_auth::ApprovalError>> {
    let mut tx = sqlx::Connection::begin(&mut *conn).await?;
    let Some(row) = sqlx::query_as::<_, ApprovalRow>(&format!(
        "SELECT {APPROVAL_COLS} FROM approvals WHERE id = $1 FOR UPDATE"
    ))
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Err(StoreError::NotFound(format!("approval {id}")));
    };
    match domain(&row).give_back(who) {
        Err(e) => Ok(Err(e)),
        Ok(next) => {
            sqlx::query("UPDATE approvals SET state = $2, consumed_at = NULL WHERE id = $1")
                .bind(id)
                .bind(state_name(next.state))
                .execute(&mut *tx)
                .await?;
            tx.commit().await?;
            Ok(Ok(()))
        }
    }
}

// ---- audit ----------------------------------------------------------------------------------

/// One audit record. `scope` names the organization, project and application involved so the
/// trail can be filtered by what a reader is allowed to see.
pub struct AuditEntry<'a> {
    pub actor: &'a str,
    pub actor_type: &'a str,
    /// The name the actor has now (a username, a token's or service identity's name).
    pub actor_name: Option<&'a str>,
    pub action: &'a str,
    pub target: &'a str,
    pub outcome: &'a str,
    pub scope: Option<&'a Resource>,
    pub detail: &'a Value,
}

/// Records an audit row and its outbox message (topic [`crate::outbox::AUDIT_TOPIC`], the row
/// as the API shows it) in one statement. Inside the caller's transaction (`&mut *tx`) both
/// commit or roll back with the change they describe; on a pool they are written on their own
/// (for events that change nothing in this database: refusals, failed attempts, exports).
pub async fn audit_event(db: impl sqlx::PgExecutor<'_>, e: &AuditEntry<'_>) -> Result<()> {
    let scope = e.scope.map(|r| json!({ "organization": r.organization, "project": r.project, "application": r.application }));
    let name = e
        .actor_name
        .map(|n| n.chars().take(200).collect::<String>());
    sqlx::query(
        "WITH a AS (
            INSERT INTO audit_events (actor, actor_type, actor_name, action, target, outcome, scope, detail)
            VALUES ($1,$2,$3,$4,$5,$6,$7,$8)
            RETURNING id, at, actor, actor_type, actor_name, action, target, outcome, scope, detail)
         INSERT INTO outbox (topic, payload)
         SELECT $9, jsonb_build_object('id', id, 'at', at, 'actor', actor, 'actorType', actor_type,
                'actorName', actor_name, 'action', action, 'target', target, 'outcome', outcome,
                'scope', scope, 'detail', detail)
         FROM a",
    )
    .bind(e.actor)
    .bind(e.actor_type)
    .bind(name)
    .bind(e.action)
    .bind(e.target)
    .bind(e.outcome)
    .bind(scope)
    .bind(e.detail)
    .bind(crate::outbox::AUDIT_TOPIC)
    .execute(db)
    .await?;
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Serialize, FromRow)]
pub struct AuditRow {
    pub id: i64,
    #[serde(with = "time::serde::rfc3339")]
    pub at: OffsetDateTime,
    pub actor: String,
    pub actor_type: String,
    pub actor_name: Option<String>,
    pub action: String,
    pub target: String,
    pub outcome: String,
    pub scope: Option<Value>,
    pub detail: Value,
}

pub(crate) const AUDIT_COLS: &str =
    "id, at, actor, actor_type, actor_name, action, target, outcome, scope, detail";

/// What to read from the audit trail. Every field narrows; `None` does not.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AuditQuery {
    /// The actor's stable id (`user:<uuid>`, `token:<name>`, …) or, ignoring case, the name
    /// they had when they acted.
    pub actor: Option<String>,
    /// The exact target.
    pub target: Option<String>,
    /// Actions starting with this, e.g. `role.`.
    pub action_prefix: Option<String>,
    /// `success`, `denied` or `failed`.
    pub outcome: Option<String>,
    /// At or after this time.
    pub from: Option<OffsetDateTime>,
    /// Before this time.
    pub to: Option<OffsetDateTime>,
    /// Only events older than this id (paging, newest first).
    pub before: Option<i64>,
}

/// `LIKE` treats `%`, `_` and the backslash specially; a prefix is matched literally.
fn like_prefix(p: &str) -> String {
    let mut out = String::with_capacity(p.len() + 1);
    for c in p.chars() {
        if matches!(c, '%' | '_' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('%');
    out
}

/// Newest first, at most `limit` (1–1,000). Platform-wide readers see everything (including
/// events with no scope); others see only events that name an organization, project or
/// application they may read. Every filter is served by an index (migrations 0022 and 0057);
/// only the filters that are set are in the statement.
pub async fn audit_history(
    pool: &PgPool,
    f: &AccessFilter,
    q: &AuditQuery,
    limit: i64,
) -> Result<Vec<AuditRow>> {
    Ok(audit_history_statement(f, q, limit.clamp(1, 1000))
        .build_query_as()
        .fetch_all(pool)
        .await?)
}

pub(crate) fn audit_history_statement(
    f: &AccessFilter,
    q: &AuditQuery,
    limit: i64,
) -> QueryBuilder<'static, Postgres> {
    let mut sql = QueryBuilder::new(format!("SELECT {AUDIT_COLS} FROM audit_events e WHERE "));
    if all(f) {
        sql.push("true");
        audit_filters(&mut sql, q);
    } else {
        // The newest of each organization, project and application, then the newest of those.
        // An event that several of them name is there once.
        let (orgs, projects, apps) = arrays(f);
        sql.push("e.id IN (SELECT id FROM (");
        for (i, (key, ids)) in [
            ("organization", orgs),
            ("project", projects),
            ("application", apps),
        ]
        .into_iter()
        .enumerate()
        {
            if i > 0 {
                sql.push(" UNION ");
            }
            sql.push("SELECT n.id FROM unnest(")
                .push_bind(ids)
                .push(format!(
                    "::uuid[]) AS mine(id) CROSS JOIN LATERAL (SELECT e.id FROM audit_events e
                     WHERE e.scope IS NOT NULL AND (e.scope->>'{key}')::uuid = mine.id"
                ));
            audit_filters(&mut sql, q);
            sql.push(" ORDER BY e.id DESC LIMIT ")
                .push_bind(limit)
                .push(") n");
        }
        sql.push(") reached ORDER BY id DESC LIMIT ")
            .push_bind(limit)
            .push(")");
    }
    sql.push(" ORDER BY e.id DESC LIMIT ").push_bind(limit);
    sql
}

fn audit_filters(sql: &mut QueryBuilder<'_, Postgres>, q: &AuditQuery) {
    if let Some(prefix) = &q.action_prefix {
        sql.push(" AND e.action LIKE ")
            .push_bind(like_prefix(prefix));
    }
    if let Some(outcome) = &q.outcome {
        sql.push(" AND e.outcome = ").push_bind(outcome.clone());
    }
    if let Some(before) = q.before {
        sql.push(" AND e.id < ").push_bind(before);
    }
    if let Some(actor) = &q.actor {
        sql.push(" AND (e.actor = ")
            .push_bind(actor.clone())
            .push(" OR lower(e.actor_name) = lower(")
            .push_bind(actor.clone())
            .push("))");
    }
    if let Some(target) = &q.target {
        sql.push(" AND e.target = ").push_bind(target.clone());
    }
    if let Some(from) = q.from {
        sql.push(" AND e.at >= ").push_bind(from);
    }
    if let Some(to) = q.to {
        sql.push(" AND e.at < ").push_bind(to);
    }
}

/// Audits a sign-in with an identity provider's token at most once per person per
/// `period_secs`: the first request of each period writes `auth.oidc.signed_in` (and its outbox
/// message), later ones write nothing, so valid tokens cannot fill the trail. Race-safe: the
/// conditional update takes the person's row lock, so of two concurrent first requests only one
/// records. Returns whether this request recorded it.
pub async fn audit_provider_sign_in(
    pool: &PgPool,
    user_id: Uuid,
    period_secs: f64,
    detail: &Value,
) -> Result<bool> {
    let mut tx = pool.begin().await?;
    let due = sqlx::query_scalar::<_, String>(
        "UPDATE users SET sign_in_audited_at = now()
         WHERE id = $1 AND (sign_in_audited_at IS NULL OR sign_in_audited_at <= now() - make_interval(secs => $2))
         RETURNING coalesce(username, email, subject)",
    )
    .bind(user_id)
    .bind(period_secs)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(name) = due else {
        return Ok(false);
    };
    let actor = format!("user:{user_id}");
    audit_event(
        &mut *tx,
        &AuditEntry {
            actor: &actor,
            actor_type: "user",
            actor_name: Some(&name),
            action: "auth.oidc.signed_in",
            target: &actor,
            outcome: "success",
            scope: None,
            detail,
        },
    )
    .await?;
    tx.commit().await?;
    Ok(true)
}

/// Count of live platform-super-admin assignments; used by `identity bootstrap`. The guard
/// against losing the last one counts people instead ([`change_keeping_a_super_admin`]).
pub async fn super_admin_count(pool: &PgPool) -> Result<i64> {
    Ok(sqlx::query_scalar("SELECT count(*) FROM role_assignments WHERE builtin_role = 'platform-super-admin' AND scope_type = 'platform' AND revoked_at IS NULL AND (expires_at IS NULL OR expires_at > now()) AND kind = 'standard'").fetch_one(pool).await?)
}

/// A change that can take away someone's platform super admin role.
#[derive(Debug, Clone, Copy)]
pub enum SuperAdminChange<'a> {
    DisableUser(Uuid),
    RevokeAssignment { id: Uuid, by: &'a str },
    RemoveGroupMember { group: Uuid, user: Uuid },
}

/// Taken by every [`SuperAdminChange`] so that they run one at a time: two changes that each
/// leave one super admin cannot both commit and leave none.
const SUPER_ADMIN_LOCK: i64 = 0x6170_6c72_5f73_6131;

/// Enabled people holding a live, standard platform-super-admin assignment at platform scope,
/// directly or through a group membership recorded in Apelora. Membership by an identity
/// provider's group claim is not known until that person signs in, so it does not count.
const ENABLED_SUPER_ADMINS: &str = "SELECT count(DISTINCT u.id) FROM users u
    JOIN role_assignments ra ON ra.builtin_role = 'platform-super-admin' AND ra.scope_type = 'platform'
        AND ra.kind = 'standard' AND ra.revoked_at IS NULL AND (ra.expires_at IS NULL OR ra.expires_at > now())
        AND ((ra.principal_type = 'user' AND ra.principal_id = u.id)
             OR (ra.principal_type = 'group' AND ra.principal_id IN (SELECT group_id FROM group_members WHERE user_id = u.id)))
    WHERE u.disabled_at IS NULL";

/// Enabled platform super admins (see [`ENABLED_SUPER_ADMINS`]).
pub async fn enabled_super_admins(pool: &PgPool) -> Result<i64> {
    Ok(sqlx::query_scalar(ENABLED_SUPER_ADMINS)
        .fetch_one(pool)
        .await?)
}

/// Makes the change unless it would leave no enabled platform super admin where there was at
/// least one; returns `false` (and changes nothing) in that case. Race-safe: the change and both
/// counts run in one transaction under a transaction-scoped advisory lock that every such change
/// takes, and each statement sees what the previous holder of the lock committed.
pub async fn change_keeping_a_super_admin(
    pool: &PgPool,
    change: SuperAdminChange<'_>,
) -> Result<bool> {
    Ok(guarded_change(pool, change).await?.is_some())
}

/// [`change_keeping_a_super_admin`] inside the caller's transaction: the advisory lock is held
/// until the caller commits, so the audit row is written under it too.
pub async fn change_keeping_a_super_admin_in(
    conn: &mut sqlx::PgConnection,
    change: SuperAdminChange<'_>,
) -> Result<bool> {
    Ok(guarded_change_in(conn, change).await?.is_some())
}

/// [`change_keeping_a_super_admin`], returning `None` when refused and otherwise how many
/// Apelora sessions the change revoked: disabling a person ends their sessions in the same
/// transaction; the other changes revoke none.
pub async fn guarded_change(pool: &PgPool, change: SuperAdminChange<'_>) -> Result<Option<u64>> {
    guarded_change_in(&mut *pool.acquire().await?, change).await
}

/// [`guarded_change`] inside the caller's transaction (`&mut tx`), so it commits or rolls back
/// with the caller's change and audit row; its own transaction becomes a savepoint.
pub async fn guarded_change_in(
    conn: &mut sqlx::PgConnection,
    change: SuperAdminChange<'_>,
) -> Result<Option<u64>> {
    let mut tx = sqlx::Connection::begin(&mut *conn).await?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(SUPER_ADMIN_LOCK)
        .execute(&mut *tx)
        .await?;
    let before: i64 = sqlx::query_scalar(ENABLED_SUPER_ADMINS)
        .fetch_one(&mut *tx)
        .await?;
    let n = match change {
        SuperAdminChange::DisableUser(id) => sqlx::query(
            "UPDATE users SET disabled_at = COALESCE(disabled_at, now()) WHERE id = $1",
        )
        .bind(id)
        .execute(&mut *tx)
        .await?
        .rows_affected(),
        SuperAdminChange::RevokeAssignment { id, by } => sqlx::query(
            "UPDATE role_assignments SET revoked_at = now(), revoked_by = $2 WHERE id = $1 AND revoked_at IS NULL",
        )
        .bind(id)
        .bind(by)
        .execute(&mut *tx)
        .await?
        .rows_affected(),
        // Removing someone who is not a member changes nothing, and is not an error.
        SuperAdminChange::RemoveGroupMember { group, user } => {
            sqlx::query("DELETE FROM group_members WHERE group_id = $1 AND user_id = $2")
                .bind(group)
                .bind(user)
                .execute(&mut *tx)
                .await?;
            1
        }
    };
    if n == 0 {
        return Err(StoreError::NotFound(match change {
            SuperAdminChange::DisableUser(id) => format!("user {id}"),
            SuperAdminChange::RevokeAssignment { id, .. } => format!("assignment {id}"),
            SuperAdminChange::RemoveGroupMember { group, .. } => format!("group {group}"),
        }));
    }
    let after: i64 = sqlx::query_scalar(ENABLED_SUPER_ADMINS)
        .fetch_one(&mut *tx)
        .await?;
    if before > 0 && after == 0 {
        tx.rollback().await?;
        return Ok(None);
    }
    let revoked = match change {
        SuperAdminChange::DisableUser(id) => {
            // Refused anyway while disabled; revoked so re-enabling brings no old credential back.
            crate::personal_tokens::revoke_all_in(&mut tx, id, "disabled").await?;
            crate::user_sessions::revoke_all_in(&mut tx, id, None).await?
        }
        _ => 0,
    };
    tx.commit().await?;
    Ok(Some(revoked))
}
