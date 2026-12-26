// SPDX-License-Identifier: AGPL-3.0-only
//! Which images of applications have a newer build under their tag (ADR 0034). What runs is in the
//! deployment; the tag it was looked up by is in the classes embedded in the deployed revision.

use sqlx::{FromRow, PgExecutor, PgPool};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::Result;

/// A deployed build and the tag to ask for.
#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
pub struct Due {
    pub application_id: Uuid,
    pub application: String,
    /// The organisation whose account at the registry is used.
    pub organization_id: Uuid,
    pub server: String,
    /// `repository@sha256:…`.
    pub deployed: String,
    pub tag: String,
}

/// What is known about a deployed build.
#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
pub struct ImageCheck {
    pub application_id: Uuid,
    pub application: String,
    pub server: String,
    pub deployed: String,
    pub tag: String,
    /// Since when the tag has another build; `None` when what runs is the newest one known.
    pub newer_since: Option<OffsetDateTime>,
    pub checked_at: Option<OffsetDateTime>,
    pub problem: Option<String>,
}

impl ImageCheck {
    /// The image as people write it: `ghcr.io/acme/shop:1.4`.
    pub fn name(&self) -> String {
        let host = self
            .server
            .trim_start_matches("https://")
            .trim_end_matches('/');
        let repository = self.deployed.split('@').next().unwrap_or_default();
        format!("{host}/{repository}:{}", self.tag)
    }
}

/// How long a taken check stays with the control plane that took it.
const TAKEN_SECS: f64 = 900.0;

/// Takes up to `most` checks that are due, for this caller alone.
///
/// Both sides of the join are what a browser sent, and one bad row must not stop the check for
/// everybody. So the paths are lax, and anything of another shape is passed over: also a value too
/// long for the key, and an address with a sign-in in it, which would end up in a log. Each side is
/// reduced to its distinct values first: a document can hold thousands of classes. A build has one
/// tag, and the places go round the organisations, then their applications, so that nobody's many
/// images keep the others waiting.
pub async fn take_due(pool: &PgPool, most: i64) -> Result<Vec<Due>> {
    Ok(sqlx::query_as(
        "WITH deployed AS MATERIALIZED (
             SELECT DISTINCT d.application_id, d.revision, s->>'server' AS server, s->>'alias' AS deployed
             FROM application_deployments d
             JOIN applications a ON a.id = d.application_id AND a.archived_at IS NULL
             CROSS JOIN LATERAL jsonb_path_query(d.desired, '$[*].spec.source') s
             WHERE s->>'protocol' = 'oci'
               AND length(s->>'server') <= 200 AND s->>'server' !~ '[@[:space:]]'
               AND length(s->>'alias') <= 200 AND s->>'alias' ~ '^[^@[:space:]]+@sha256:[0-9a-f]{64}$'
         ), looked_up AS MATERIALIZED (
             SELECT r.application_id, rtrim(i->>'registry', '/') AS registry, i->>'reference' AS reference,
                    min(i->>'tag') AS tag
             FROM application_revisions r
             CROSS JOIN LATERAL jsonb_path_query(r.document, '$.catalog.classes[*].runtime.image') i
             WHERE (r.application_id, r.revision) IN (SELECT application_id, revision FROM deployed)
               AND i->>'tag' ~ '^[A-Za-z0-9_][A-Za-z0-9._-]{0,127}$'
             GROUP BY 1, 2, 3
         ), due AS (
             SELECT d.application_id, p.organization_id, d.server, d.deployed, l.tag, k.next_at,
                    row_number() OVER (PARTITION BY d.application_id ORDER BY k.next_at NULLS FIRST, d.deployed) AS nth
             FROM deployed d
             JOIN looked_up l ON l.application_id = d.application_id AND l.reference = d.deployed
                  AND l.registry = rtrim(d.server, '/')
             JOIN applications a ON a.id = d.application_id
             JOIN projects p ON p.id = a.project_id
             LEFT JOIN image_checks k ON k.application_id = d.application_id AND k.server = d.server
                  AND k.deployed = d.deployed
             WHERE k.next_at IS NULL OR k.next_at <= now() OR k.tag <> l.tag
         ), taken AS (
             INSERT INTO image_checks AS c (application_id, server, deployed, tag, next_at)
             SELECT application_id, server, deployed, tag, now() + make_interval(secs => $2)
             FROM due
             ORDER BY row_number() OVER (PARTITION BY organization_id ORDER BY nth, next_at NULLS FIRST),
                      next_at NULLS FIRST
             LIMIT $1
             ON CONFLICT (application_id, server, deployed) DO UPDATE SET
                 next_at = excluded.next_at, tag = excluded.tag,
                 -- What was known is about the tag it was asked for.
                 newest = CASE WHEN c.tag = excluded.tag THEN c.newest END,
                 newer_since = CASE WHEN c.tag = excluded.tag THEN c.newer_since END,
                 checked_at = CASE WHEN c.tag = excluded.tag THEN c.checked_at END,
                 problem = CASE WHEN c.tag = excluded.tag THEN c.problem END
                 WHERE c.next_at <= now() OR c.tag <> excluded.tag
             RETURNING application_id, server, deployed, tag
         )
         SELECT t.application_id, a.name AS application, p.organization_id, t.server, t.deployed, t.tag
         FROM taken t JOIN applications a ON a.id = t.application_id JOIN projects p ON p.id = a.project_id
         ORDER BY t.server, t.deployed, a.name",
    )
    .bind(most)
    .bind(TAKEN_SECS)
    .fetch_all(pool)
    .await?)
}

/// Records what the registry answered: the digest the tag has now, or why there is no answer.
/// An answer that was had before stays when a later check has none.
pub async fn record(
    db: impl PgExecutor<'_>,
    d: &Due,
    answer: std::result::Result<&str, &str>,
    next_secs: f64,
) -> Result<()> {
    sqlx::query(
        "UPDATE image_checks SET
             newest = COALESCE($5, newest),
             newer_since = CASE WHEN $5 IS NULL THEN newer_since
                                WHEN $5 = split_part(deployed, '@', 2) THEN NULL
                                ELSE COALESCE(newer_since, now()) END,
             checked_at = CASE WHEN $5 IS NULL THEN checked_at ELSE now() END,
             problem = left($6, 500),
             next_at = now() + make_interval(secs => $7)
         WHERE application_id = $1 AND server = $2 AND deployed = $3 AND tag = $4",
    )
    .bind(d.application_id)
    .bind(&d.server)
    .bind(&d.deployed)
    .bind(&d.tag)
    .bind(answer.ok())
    .bind(answer.err())
    .bind(next_secs)
    .execute(db)
    .await?;
    Ok(())
}

/// Forgets builds that nobody asks about any more: replaced ones, and all of them when the check
/// has been off for a week.
pub async fn forget(db: impl PgExecutor<'_>) -> Result<u64> {
    Ok(
        sqlx::query("DELETE FROM image_checks WHERE next_at < now() - interval '7 days'")
            .execute(db)
            .await?
            .rows_affected(),
    )
}

/// What is known about the builds that run now, of these applications or (`None`) of all. A check
/// that is a day late says nothing: it was turned off, or no control plane runs it.
pub async fn current(
    db: impl PgExecutor<'_>,
    applications: Option<&[Uuid]>,
) -> Result<Vec<ImageCheck>> {
    Ok(sqlx::query_as(
        "SELECT c.application_id, a.name AS application, c.server, c.deployed, c.tag, c.newer_since, c.checked_at, c.problem
         FROM image_checks c JOIN applications a ON a.id = c.application_id AND a.archived_at IS NULL
         WHERE ($1::uuid[] IS NULL OR c.application_id = ANY($1))
           AND c.next_at > now() - interval '1 day'
           AND (c.checked_at IS NOT NULL OR c.problem IS NOT NULL)
           AND EXISTS (SELECT 1 FROM application_deployments d WHERE d.application_id = c.application_id
               AND d.desired @> jsonb_build_array(jsonb_build_object('spec', jsonb_build_object('source',
                   jsonb_build_object('server', c.server, 'alias', c.deployed)))))
         ORDER BY a.name, c.deployed, c.tag",
    )
    .bind(applications)
    .fetch_all(db)
    .await?)
}

#[cfg(test)]
#[path = "image_checks_tests.rs"]
mod tests;
