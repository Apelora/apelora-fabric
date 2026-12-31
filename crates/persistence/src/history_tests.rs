// The lists that open pages ask for every few seconds: what they answer, and that PostgreSQL
// answers them from an index instead of reading the whole table (migration 0057).

use apelora_auth::AccessFilter;
use sqlx::Execute;

use super::identity::*;
use super::*;

const APPS: i32 = 120;

/// 120 applications in three organizations, 6,000 jobs and 6,000 audit events.
async fn filled(pool: &PgPool) -> Vec<Uuid> {
    for sql in [
        "INSERT INTO organizations (id, slug, name) SELECT md5('o' || i)::uuid, 'org-' || i, 'Org ' || i FROM generate_series(0, 2) i",
        "INSERT INTO projects (id, organization_id, slug, name) SELECT md5('p' || i)::uuid, md5('o' || i)::uuid, 'main', 'Main' FROM generate_series(0, 2) i",
        "INSERT INTO applications (id, name, project_id) SELECT md5('a' || i)::uuid, 'app-' || i, md5('p' || i % 3)::uuid FROM generate_series(0, 119) i",
        "INSERT INTO jobs (id, kind, application_id, payload, status, created_at, updated_at)
         SELECT md5('j' || i)::uuid, (ARRAY['instance.create', 'network.sync', 'volume.backup'])[1 + i % 3],
                CASE WHEN i % 50 = 0 THEN NULL ELSE md5('a' || i % 120)::uuid END,
                jsonb_build_object('project', 'p', 'name', 'app-' || i % 300),
                CASE WHEN i % 40 = 0 THEN 'failed' ELSE 'succeeded' END,
                now() - (i / 2) * interval '1 minute', now() - (i / 2) * interval '1 minute' FROM generate_series(1, 6000) i",
        "INSERT INTO audit_events (at, actor, action, target, scope)
         SELECT now() - i * interval '1 minute', 'user:' || i % 7, (ARRAY['role.granted', 'application.deploy'])[1 + i % 2], 't-' || i % 9,
                CASE WHEN i % 10 = 0 THEN NULL ELSE jsonb_build_object('organization', md5('o' || i % 3)::uuid, 'project', md5('p' || i % 3)::uuid,
                    'application', md5('a' || i % 120)::uuid) END FROM generate_series(1, 40000) i",
        "ANALYZE",
    ] {
        sqlx::query(sql).execute(pool).await.expect(sql);
    }
    sqlx::query_scalar("SELECT md5('a' || i)::uuid FROM generate_series(0, $1 - 1) i ORDER BY i")
        .bind(APPS)
        .fetch_all(pool)
        .await
        .expect("ids")
}

fn limited(organizations: Vec<Uuid>, applications: Vec<Uuid>) -> AccessFilter {
    AccessFilter::Limited {
        organizations,
        projects: vec![],
        applications,
    }
}

async fn org(pool: &PgPool, n: i32) -> Uuid {
    sqlx::query_scalar("SELECT md5('o' || $1)::uuid")
        .bind(n)
        .fetch_one(pool)
        .await
        .expect("org")
}

async fn plan(pool: &PgPool, mut statement: sqlx::QueryBuilder<'static, sqlx::Postgres>) -> String {
    let mut query = statement.build();
    let arguments = query.take_arguments().expect("encoded").expect("arguments");
    let sql = format!("EXPLAIN {}", query.sql());
    sqlx::query_scalar_with::<_, String, _>(&sql, arguments)
        .fetch_all(pool)
        .await
        .expect("plan")
        .join("\n")
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn the_jobs_list_answers_what_each_filter_asks(pool: PgPool) {
    let apps = filled(&pool).await;
    let expected = async |condition: &str| -> Vec<Uuid> {
        sqlx::query_scalar(&format!(
            "SELECT j.id FROM jobs j LEFT JOIN applications a ON a.id = j.application_id LEFT JOIN projects p ON p.id = a.project_id
             WHERE {condition} ORDER BY j.created_at DESC, j.id LIMIT 40"
        ))
        .fetch_all(&pool)
        .await
        .expect("expected")
    };
    let mine = limited(vec![org(&pool, 1).await], vec![apps[0]]);
    let reached = "(p.organization_id = md5('o1')::uuid OR a.id = md5('a0')::uuid)";
    for (q, condition) in [
        (JobQuery::default(), "true"),
        (
            JobQuery {
                status: Some("failed".into()),
                ..Default::default()
            },
            "j.status = 'failed'",
        ),
        (
            JobQuery {
                kind_prefix: Some("network.".into()),
                ..Default::default()
            },
            "j.kind = 'network.sync'",
        ),
        (
            JobQuery {
                kind_prefix: Some("network_".into()),
                ..Default::default()
            },
            "false",
        ),
        (
            JobQuery {
                application: Some("app-4".into()),
                ..Default::default()
            },
            "a.name = 'app-4'",
        ),
        (
            JobQuery {
                application: Some("app-5".into()),
                status: Some("failed".into()),
                ..Default::default()
            },
            "a.name = 'app-5' AND j.status = 'failed'",
        ),
        (
            JobQuery {
                application: Some("nothing".into()),
                ..Default::default()
            },
            "false",
        ),
    ] {
        for (scope, reach) in [
            (None, "true"),
            (Some(&AccessFilter::All), "true"),
            (Some(&mine), reached),
        ] {
            let got: Vec<Uuid> = job_history(&pool, scope, &q, 40)
                .await
                .expect("jobs")
                .iter()
                .map(|j| j.id)
                .collect();
            assert_eq!(
                got,
                expected(&format!("{condition} AND {reach}")).await,
                "{q:?} {scope:?}"
            );
        }
    }
    let nobody = limited(vec![], vec![]);
    assert!(
        job_history(&pool, Some(&nobody), &JobQuery::default(), 40)
            .await
            .expect("jobs")
            .is_empty()
    );
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn paging_through_the_jobs_shows_each_once(pool: PgPool) {
    filled(&pool).await;
    let mine = limited(vec![org(&pool, 2).await], vec![]);
    for scope in [None, Some(&mine)] {
        let (mut q, mut seen) = (JobQuery::default(), Vec::new());
        // Two jobs share each creation time, so pages of an odd size end between them.
        while let page = job_history(&pool, scope, &q, 333).await.expect("page")
            && let Some(last) = page.last()
        {
            q.after = Some((last.created_at, last.id));
            seen.extend(page.iter().map(|j| j.id));
        }
        let distinct: std::collections::HashSet<_> = seen.iter().collect();
        let all: i64 = sqlx::query_scalar("SELECT count(*) FROM jobs j LEFT JOIN applications a ON a.id = j.application_id WHERE $1 OR a.project_id = md5('p2')::uuid")
            .bind(scope.is_none())
            .fetch_one(&pool)
            .await
            .expect("count");
        assert_eq!((seen.len() as i64, distinct.len() as i64), (all, all));
    }
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn a_limited_reader_of_the_audit_trail_sees_their_scopes_once(pool: PgPool) {
    let apps = filled(&pool).await;
    // Application 1 is in organization 1: its events are reached twice and shown once.
    let mine = limited(vec![org(&pool, 1).await], vec![apps[1], apps[3]]);
    let reached = "((scope->>'organization')::uuid = md5('o1')::uuid OR (scope->>'application')::uuid = md5('a3')::uuid)";
    for (q, condition) in [
        (AuditQuery::default(), "true"),
        (
            AuditQuery {
                action_prefix: Some("role.".into()),
                ..Default::default()
            },
            "action = 'role.granted'",
        ),
        (
            AuditQuery {
                target: Some("t-4".into()),
                actor: Some("user:3".into()),
                ..Default::default()
            },
            "target = 't-4' AND actor = 'user:3'",
        ),
        (
            AuditQuery {
                outcome: Some("denied".into()),
                ..Default::default()
            },
            "false",
        ),
        (
            AuditQuery {
                before: Some(3000),
                ..Default::default()
            },
            "id < 3000",
        ),
    ] {
        for (filter, reach) in [(&AccessFilter::All, "true"), (&mine, reached)] {
            let got: Vec<i64> = audit_history(&pool, filter, &q, 60)
                .await
                .expect("events")
                .iter()
                .map(|e| e.id)
                .collect();
            let want: Vec<i64> = sqlx::query_scalar(&format!("SELECT id FROM audit_events WHERE {condition} AND {reach} ORDER BY id DESC LIMIT 60"))
                .fetch_all(&pool)
                .await
                .expect("expected");
            assert_eq!(got, want, "{q:?} {filter:?}");
        }
    }
    let nobody = limited(vec![], vec![]);
    assert!(
        audit_history(&pool, &nobody, &AuditQuery::default(), 60)
            .await
            .expect("events")
            .is_empty()
    );
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn no_open_page_reads_a_whole_table(pool: PgPool) {
    let apps = filled(&pool).await;
    let mine = limited(vec![org(&pool, 1).await], vec![apps[0]]);
    let failed = JobQuery {
        status: Some("failed".into()),
        ..Default::default()
    };
    let of_one = JobQuery {
        application: Some("app-4".into()),
        ..Default::default()
    };
    for (statement, index) in [
        (
            job_history_statement(None, &JobQuery::default(), 101),
            "jobs_newest",
        ),
        (
            job_history_statement(None, &failed, 101),
            "jobs_status_newest",
        ),
        (
            job_history_statement(None, &of_one, 101),
            "jobs_application_newest",
        ),
        (
            job_history_statement(Some(&mine), &JobQuery::default(), 101),
            "jobs_application_newest",
        ),
        (
            {
                let (before, after) = LATEST_NETWORK_SYNC.split_once("$1").expect("$1");
                let mut q = sqlx::QueryBuilder::new(before);
                q.push_bind(apps[0]).push(after);
                q
            },
            "jobs_network_sync_newest",
        ),
        (
            audit_history_statement(&mine, &AuditQuery::default(), 101),
            "audit_events_organization",
        ),
    ] {
        let plan = plan(&pool, statement).await;
        assert!(plan.contains(index), "{index} is not used:\n{plan}");
        assert!(
            !plan.contains("Seq Scan on jobs") && !plan.contains("Seq Scan on audit_events"),
            "{plan}"
        );
    }
}
