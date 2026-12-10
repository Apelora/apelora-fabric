// SPDX-License-Identifier: AGPL-3.0-only
//! The certificates each control plane reports (migration 0038), for the worker's expiry
//! alerts: the worker cannot read the control plane's files. Never key material.

use sqlx::FromRow;
use time::OffsetDateTime;

use crate::{Pool, Result};

/// Reports older than this are ignored and removed.
pub const STALE_AFTER_SECS: i64 = 86_400;

/// One certificate a control plane uses or trusts.
#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
pub struct CertificateReport {
    /// Which control plane: `control-plane@<host>`.
    pub reporter: String,
    /// The certificate's id on the list (`web`, `deploy`, `ca-bundle-…`).
    pub certificate: String,
    pub title: String,
    pub subject: String,
    pub not_after: OffsetDateTime,
    pub reported_at: OffsetDateTime,
}

/// What a control plane reports about one certificate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    pub certificate: String,
    pub title: String,
    pub subject: String,
    pub not_after: OffsetDateTime,
}

/// Replaces `reporter`'s rows with `reports`, and removes everyone's rows older than a day, in
/// one transaction.
pub async fn replace(pool: &Pool, reporter: &str, reports: &[Report]) -> Result<()> {
    let mut tx = crate::begin(pool).await?;
    sqlx::query(
        "DELETE FROM certificate_reports WHERE reporter = $1
            OR reported_at < now() - make_interval(secs => $2)",
    )
    .bind(reporter)
    .bind(STALE_AFTER_SECS as f64)
    .execute(&mut *tx)
    .await?;
    for r in reports {
        sqlx::query(
            "INSERT INTO certificate_reports (reporter, certificate, title, subject, not_after)
             VALUES ($1, $2, $3, $4, $5)
             ON CONFLICT (reporter, certificate) DO UPDATE SET title = EXCLUDED.title,
                subject = EXCLUDED.subject, not_after = EXCLUDED.not_after, reported_at = now()",
        )
        .bind(reporter)
        .bind(&r.certificate)
        .bind(&r.title)
        .bind(&r.subject)
        .bind(r.not_after)
        .execute(&mut *tx)
        .await?;
    }
    crate::commit(tx).await
}

/// Every report refreshed within the last day, oldest certificate first.
pub async fn current(pool: &Pool) -> Result<Vec<CertificateReport>> {
    Ok(sqlx::query_as::<_, CertificateReport>(
        "SELECT reporter, certificate, title, subject, not_after, reported_at
           FROM certificate_reports
          WHERE reported_at >= now() - make_interval(secs => $1)
          ORDER BY not_after, reporter, certificate",
    )
    .bind(STALE_AFTER_SECS as f64)
    .fetch_all(pool)
    .await?)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "test code")]
    use super::*;

    fn report(id: &str, days: i64) -> Report {
        Report {
            certificate: id.into(),
            title: format!("{id} certificate"),
            subject: format!("CN={id}"),
            not_after: OffsetDateTime::now_utc() + time::Duration::days(days),
        }
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    async fn a_report_replaces_the_reporter_s_rows_and_leaves_the_others(pool: Pool) {
        replace(
            &pool,
            "control-plane@a",
            &[report("web", 80), report("deploy", 5)],
        )
        .await
        .unwrap();
        replace(&pool, "control-plane@b", &[report("web", 40)])
            .await
            .unwrap();
        // `a` reloaded its web certificate and no longer has a deploy identity.
        replace(&pool, "control-plane@a", &[report("web", 90)])
            .await
            .unwrap();
        let rows = current(&pool).await.unwrap();
        let seen: Vec<(&str, &str)> = rows
            .iter()
            .map(|r| (r.reporter.as_str(), r.certificate.as_str()))
            .collect();
        assert_eq!(
            seen,
            [("control-plane@b", "web"), ("control-plane@a", "web")]
        );
        assert!(rows[1].not_after > rows[0].not_after);
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    async fn reports_older_than_a_day_are_ignored_and_then_removed(pool: Pool) {
        replace(&pool, "control-plane@gone", &[report("web", 3)])
            .await
            .unwrap();
        sqlx::query("UPDATE certificate_reports SET reported_at = now() - interval '25 hours'")
            .execute(&pool)
            .await
            .unwrap();
        assert!(current(&pool).await.unwrap().is_empty());
        replace(&pool, "control-plane@here", &[]).await.unwrap();
        let left: i64 = sqlx::query_scalar("SELECT count(*) FROM certificate_reports")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(left, 0);
    }
}
