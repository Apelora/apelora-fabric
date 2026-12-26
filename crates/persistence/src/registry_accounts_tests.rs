use sqlx::PgPool;

use super::*;
use crate::identity::{create_organization, create_project};
use crate::lifecycle::create_application_full;

const HUB: &str = "https://docker.io";
const ADA: (&str, &str) = ("user:ada", "Ada");

fn keys(fill: u8) -> Keys {
    use base64::Engine as _;
    Keys::parse(&base64::engine::general_purpose::STANDARD.encode([fill; 32])).expect("keys")
}

fn account(server: &str, password: &str) -> Account {
    Account {
        server: server.into(),
        username: "puller".into(),
        password: password.into(),
    }
}

/// An organisation with a project and an application in it: their ids.
async fn organization(pool: &PgPool, slug: &str) -> (Uuid, Uuid, Uuid) {
    let o = create_organization(pool, slug, slug)
        .await
        .expect("organisation")
        .id;
    let p = create_project(pool, o, "web", "Web")
        .await
        .expect("project")
        .id;
    let app = format!("{slug}-shop");
    let a = create_application_full(pool, &app, p, None, "", "box", "user:ada")
        .await
        .expect("application")
        .id;
    (o, p, a)
}

async fn set(pool: &PgPool, org: Uuid, a: &Account) -> Listed {
    let mut c = pool.acquire().await.expect("connection");
    set_in(&mut c, &keys(1), org, a, ADA)
        .await
        .expect("written")
        .expect("sealed")
}

#[sqlx::test]
async fn an_account_serves_the_applications_of_its_organisation_only(pool: PgPool) {
    let (acme, project, app) = organization(&pool, "acme").await;
    let (other, ..) = organization(&pool, "other").await;
    set(&pool, acme, &account(HUB, "first")).await;
    let second = set(&pool, acme, &account(HUB, "second")).await;
    assert_eq!((second.version, second.username.as_str()), (2, "puller"));

    let found = of_application(&pool, "acme-shop", HUB)
        .await
        .expect("read")
        .expect("some");
    assert_eq!(found.organization, "acme");
    let open = found.open(&keys(1)).expect("open");
    assert_eq!(open, account(HUB, "second"));
    assert!(!format!("{open:?} {found:?}").contains("second"));
    for (application, server) in [("other-shop", HUB), ("acme-shop", "https://ghcr.io")] {
        let none = of_application(&pool, application, server)
            .await
            .expect("read");
        assert!(none.is_none(), "{application} at {server}");
    }

    // Who may look an image up with it: whoever reaches something in the organisation.
    let limited = |organizations, projects, applications| AccessFilter::Limited {
        organizations,
        projects,
        applications,
    };
    for (f, n) in [
        (AccessFilter::All, 1),
        (limited(vec![acme], vec![], vec![]), 1),
        (limited(vec![], vec![project], vec![]), 1),
        (limited(vec![], vec![], vec![app]), 1),
        (limited(vec![other], vec![], vec![]), 0),
        (limited(vec![], vec![], vec![]), 0),
    ] {
        assert_eq!(
            reachable(&pool, &f, HUB, 9).await.expect("read").len(),
            n,
            "{f:?}"
        );
    }

    let mut c = pool.acquire().await.expect("connection");
    let gone = remove_in(&mut c, other, second.id).await.expect("run");
    assert_eq!(gone, None, "another organisation's");
    let gone = remove_in(&mut c, acme, second.id).await.expect("run");
    assert_eq!(gone.map(|g| g.server), Some(HUB.into()));
    assert!(list(&pool, acme).await.expect("read").is_empty());
}

/// Whoever can write to the database, and has no key, cannot send a password somewhere else.
#[sqlx::test]
async fn a_row_that_was_changed_in_the_database_does_not_open(pool: PgPool) {
    let (acme, ..) = organization(&pool, "acme").await;
    let (other, ..) = organization(&pool, "other").await;
    let at = set(&pool, acme, &account(HUB, "a password")).await.id;
    let raw: Vec<u8> = sqlx::query_scalar("SELECT sealed FROM registry_accounts")
        .fetch_one(&pool)
        .await
        .expect("row");
    assert!(!raw.windows(6).any(|w| w == b"a pass"));

    for (sql, application, server) in [
        (
            "UPDATE registry_accounts SET server = 'https://elsewhere.example' WHERE id = $1",
            "acme-shop",
            "https://elsewhere.example",
        ),
        (
            "UPDATE registry_accounts SET server = 'https://docker.io', organization_id = $2 WHERE id = $1",
            "other-shop",
            HUB,
        ),
    ] {
        let mut q = sqlx::query(sql).bind(at);
        if sql.contains("$2") {
            q = q.bind(other);
        }
        q.execute(&pool).await.expect("changed");
        let row = of_application(&pool, application, server)
            .await
            .expect("read")
            .expect("row");
        assert_eq!(row.open(&keys(1)).err(), Some(SealError::Damaged));
    }
    let (older, lost) = crate::secrets::sealed_with_other_keys(&pool, &keys(2))
        .await
        .expect("read");
    assert_eq!(
        (older.len(), lost),
        (0, vec![format!("other: account at {HUB}")])
    );
}
