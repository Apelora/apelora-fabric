use sqlx::PgPool;

use super::*;
use crate::create_application;

const ADA: Write<'static> = Write {
    by: "user:ada",
    by_name: "Ada",
    replace: true,
};

fn line(fill: u8) -> String {
    STANDARD.encode([fill; KEY_LEN])
}

fn keys(fills: &[u8]) -> Keys {
    Keys::parse(&fills.iter().map(|f| line(*f) + "\n").collect::<String>()).expect("keys")
}

fn place() -> Place {
    Place {
        owner: Owner::Application(Uuid::new_v4()),
        secret: Uuid::new_v4(),
        version: 3,
    }
}

const VALUE: &[u8] = b"correct horse battery staple";

#[test]
fn a_sealed_secret_opens_only_in_its_own_place() {
    let (keys, at) = (keys(&[1]), place());
    let Owner::Application(application) = at.owner else {
        unreachable!("an application's")
    };
    let value = Value(VALUE.to_vec());
    let a = keys.seal(&at, &value).expect("seal");
    let b = keys.seal(&at, &value).expect("seal");
    assert_ne!(a, b, "a new data key and nonce each time");
    for stored in [&a.sealed, &a.wrapped_key] {
        assert!(!stored.windows(5).any(|w| VALUE.windows(5).any(|v| v == w)));
    }
    assert_eq!(keys.open(&at, &a).expect("open").0, VALUE);
    for wrong in [
        Place {
            owner: Owner::Application(Uuid::new_v4()),
            ..at
        },
        // The same id in the other table.
        Place {
            owner: Owner::Organization(application),
            ..at
        },
        Place {
            secret: Uuid::new_v4(),
            ..at
        },
        Place { version: 2, ..at },
    ] {
        assert_eq!(keys.open(&wrong, &a).err(), Some(SealError::Damaged));
    }
    // The data key of one version does not open the data of another.
    let mixed = Sealed {
        sealed: b.sealed,
        ..a.clone()
    };
    assert_eq!(keys.open(&at, &mixed).err(), Some(SealError::Damaged));
    let mut changed = a.clone();
    *changed.sealed.last_mut().expect("a tag") ^= 1;
    assert_eq!(keys.open(&at, &changed).err(), Some(SealError::Damaged));
    let cut = Sealed {
        sealed: vec![0; 4],
        ..a
    };
    assert_eq!(keys.open(&at, &cut).err(), Some(SealError::Damaged));
}

#[test]
fn a_new_key_goes_on_top_and_the_old_one_still_opens() {
    let at = place();
    let old = keys(&[1]).seal(&at, &Value(VALUE.to_vec())).expect("seal");
    let both = keys(&[2, 1]);
    assert_eq!(both.open(&at, &old).expect("open").0, VALUE);
    let new = both.seal(&at, &Value(VALUE.to_vec())).expect("seal");
    assert_eq!(new.key_id, both.current());
    assert_ne!(new.key_id, old.key_id);
    assert_eq!(
        keys(&[2]).open(&at, &old).err(),
        Some(SealError::UnknownKey(old.key_id))
    );
}

#[test]
fn a_bad_key_file_is_refused_without_repeating_it() {
    for (text, why) in [
        (String::new(), "no key"),
        ("# only a comment\n".into(), "no key"),
        (format!("{}\nnot-a-key\n", line(1)), "line 2"),
        (STANDARD.encode([7; 16]), "line 1"),
        (format!("{0}\n\n{0}\n", line(1)), "line 3 repeats"),
    ] {
        let e = Keys::parse(&text).expect_err("refused");
        assert!(e.contains(why), "{e}");
        assert!(!e.contains("not-a-key") && !e.contains(&line(1)), "{e}");
    }
    assert!(!format!("{:?}", keys(&[1])).contains(&line(1)));
    assert_eq!(format!("{:?}", Value(VALUE.to_vec())), "<redacted>");
}

#[cfg(unix)]
#[test]
fn a_key_file_that_everybody_can_read_is_refused() {
    use std::os::unix::fs::PermissionsExt as _;
    let path = std::env::temp_dir().join(format!("apelora-key-{}", Uuid::new_v4()));
    std::fs::write(&path, line(1)).expect("write");
    let mode =
        |m| std::fs::set_permissions(&path, std::fs::Permissions::from_mode(m)).expect("mode");
    mode(0o644);
    let open = Keys::load(&path);
    mode(0o440);
    let closed = Keys::load(&path);
    std::fs::remove_file(&path).expect("remove");
    assert!(open.expect_err("refused").contains("every user"));
    assert!(closed.is_ok());
    assert!(Keys::load(&path).expect_err("gone").contains("key file"));
}

#[test]
fn a_name_never_becomes_a_path() {
    for ok in ["db-password", "a", "tls.key", "0_x"] {
        assert!(valid_name(ok), "{ok}");
    }
    for bad in [
        "",
        ".",
        "..",
        "../x",
        "a/b",
        "A",
        "-a",
        "a b",
        "a\n",
        &"a".repeat(64),
    ] {
        assert!(!valid_name(bad), "{bad:?}");
    }
}

#[sqlx::test]
async fn a_replaced_secret_is_the_next_version_and_belongs_to_one_application(pool: PgPool) {
    let keys = keys(&[1]);
    let shop = create_application(&pool, "shop").await.expect("app").id;
    let blog = create_application(&pool, "blog").await.expect("app").id;
    let mut c = pool.acquire().await.expect("connection");
    for (value, version) in [(b"first", 1), (b"other", 2)] {
        let Set::Done(l) = set_in(&mut c, &keys, shop, "db", &Value(value.to_vec()), &ADA)
            .await
            .expect("set")
        else {
            panic!("sealed")
        };
        assert_eq!((l.version, l.updated_by.as_str()), (version, "user:ada"));
    }
    let only_new = Write {
        replace: false,
        ..ADA
    };
    let kept = set_in(
        &mut c,
        &keys,
        shop,
        "db",
        &Value(b"third".to_vec()),
        &only_new,
    )
    .await;
    assert!(matches!(kept, Ok(Set::Exists)), "a set secret is kept");
    let listed = list(&pool, shop).await.expect("list");
    assert_eq!(listed.len(), 1);
    let (at, s) = sealed(&pool, shop, "db")
        .await
        .expect("read")
        .expect("there");
    assert_eq!(keys.open(&at, &s).expect("open").0, b"other");
    assert!(sealed(&pool, blog, "db").await.expect("read").is_none());
    assert!(!remove_in(&mut c, blog, "db").await.expect("remove"));
    assert!(remove_in(&mut c, shop, "db").await.expect("remove"));
    assert!(list(&pool, shop).await.expect("list").is_empty());
}

#[sqlx::test]
async fn two_people_who_set_one_name_at_once_both_succeed(pool: PgPool) {
    let app = create_application(&pool, "shop").await.expect("app").id;
    let set = |value: &'static [u8]| {
        let pool = pool.clone();
        async move {
            let mut tx = pool.begin().await.expect("begin");
            set_in(
                &mut tx,
                &keys(&[1]),
                app,
                "db",
                &Value(value.to_vec()),
                &ADA,
            )
            .await
            .expect("set");
            tx.commit().await.expect("commit");
        }
    };
    tokio::join!(set(b"one"), set(b"two"), set(b"three"));
    let (at, s) = sealed(&pool, app, "db")
        .await
        .expect("read")
        .expect("there");
    assert_eq!(at.version, 3);
    assert!(keys(&[1]).open(&at, &s).is_ok());
}

#[sqlx::test]
async fn a_value_set_after_an_older_copy_was_restored_is_not_taken_for_the_one_before(
    pool: PgPool,
) {
    let app = create_application(&pool, "shop").await.expect("app").id;
    let mut c = pool.acquire().await.expect("connection");
    let mut stamps = Vec::new();
    // The copy was made after the first value.
    let first = set_in(&mut c, &keys(&[1]), app, "db", &Value(b"x".to_vec()), &ADA).await;
    assert!(matches!(first, Ok(Set::Done(_))));
    for _ in 0..2 {
        let done = set_in(&mut c, &keys(&[1]), app, "db", &Value(b"x".to_vec()), &ADA).await;
        let Ok(Set::Done(l)) = done else {
            panic!("sealed")
        };
        stamps.push(l.stamp());
        // As a restore does: the row counts from where it was.
        sqlx::query("UPDATE application_secrets SET version = 1")
            .execute(&mut *c)
            .await
            .expect("restored");
    }
    assert!(stamps[0].starts_with("2-") && stamps[1].starts_with("2-"));
    assert_ne!(stamps[0], stamps[1]);
}

#[sqlx::test]
async fn secrets_that_still_need_an_older_key_are_named(pool: PgPool) {
    let app = create_application(&pool, "shop").await.expect("app").id;
    let mut c = pool.acquire().await.expect("connection");
    for (name, by) in [("a", 1), ("b", 2), ("c", 3)] {
        let done = set_in(&mut c, &keys(&[by]), app, name, &Value(b"x".to_vec()), &ADA).await;
        assert!(matches!(done, Ok(Set::Done(_))));
    }
    let (older, lost) = sealed_with_other_keys(&pool, &keys(&[3, 2]))
        .await
        .expect("read");
    assert_eq!(
        (older, lost),
        (vec!["shop/b".to_owned()], vec!["shop/a".to_owned()])
    );
}
