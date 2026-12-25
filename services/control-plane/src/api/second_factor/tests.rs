use super::*;

/// RFC 6238, appendix B (SHA-1), its last six digits; and RFC 4648's base32 examples.
#[test]
fn codes_and_base32_match_the_published_examples() {
    let secret = b"12345678901234567890";
    for (unix, code) in [
        (59, "287082"),
        (1_111_111_109, "081804"),
        (1_111_111_111, "050471"),
        (1_234_567_890, "005924"),
        (2_000_000_000, "279037"),
        (20_000_000_000, "353130"),
    ] {
        assert_eq!(code_at(secret, unix / STEP_SECS), code);
        assert_eq!(step_of(secret, code, unix), Some(unix / STEP_SECS));
        assert_eq!(step_of(secret, code, unix + 30), Some(unix / STEP_SECS));
        assert_eq!(step_of(secret, code, unix + 90), None, "too old");
    }
    for (plain, encoded) in [
        ("f", "MY"),
        ("fo", "MZXQ"),
        ("fooba", "MZXW6YTB"),
        ("foobar", "MZXW6YTBOI"),
    ] {
        assert_eq!(base32(plain.as_bytes()), encoded);
    }
}

#[tokio::test]
async fn a_sealed_secret_opens_only_with_its_password_and_for_its_person() {
    let (secret, user) = ([7; SECRET_LEN], Uuid::new_v4());
    let a = seal(&secret, user, "correct horse battery".into())
        .await
        .expect("seal");
    let b = seal(&secret, user, "correct horse battery".into())
        .await
        .expect("seal");
    assert_ne!(a, b, "a new salt and nonce each time");
    assert!(!a.windows(4).any(|w| w == [7; 4]), "not in clear");
    let opened = |sealed: Vec<u8>, user, pw: &str| {
        let pw = pw.to_owned();
        async move { super::unseal(&sealed, user, pw).await.expect("open") }
    };
    assert_eq!(
        opened(a.clone(), user, "correct horse battery").await,
        Some(secret)
    );
    assert_eq!(opened(a.clone(), user, "another password").await, None);
    assert_eq!(
        opened(a.clone(), Uuid::new_v4(), "correct horse battery").await,
        None
    );
    let mut cut = a;
    cut.truncate(20);
    assert_eq!(opened(cut, user, "correct horse battery").await, None);
}

#[test]
fn recovery_codes_are_distinct_and_read_back_however_they_are_typed() {
    let codes = recovery_codes().expect("codes");
    let set: std::collections::HashSet<_> = codes.iter().collect();
    assert_eq!((codes.len(), set.len(), codes[0].len()), (10, 10, 19));
    let typed = format!(" {} ", codes[0].to_lowercase().replace('-', " "));
    assert_eq!(normalize(&typed), codes[0].replace('-', ""));
}
