// SPDX-License-Identifier: AGPL-3.0-only
//! Tests for config.rs, in a file of their own so code scanning leaves them out (docs/development/CI.md, Code scanning).

use super::*;
use apelora_domain::ProviderMode;

#[test]
fn no_url_means_mock() {
    assert_eq!(
        provider_from_env(|_| None).expect("provider").mode(),
        ProviderMode::Mock
    );
}

#[tokio::test]
async fn the_mock_can_mix_architectures_and_refuses_what_incus_does_not_name() {
    let env = |v: &'static str| move |k: &str| (k == MOCK_ARCHITECTURES).then(|| v.to_owned());
    let p = provider_from_env(env("x86_64, aarch64")).expect("provider");
    let members = p.cluster_members().await.expect("members");
    let arch: Vec<&str> = members.iter().map(|m| m.architecture.as_str()).collect();
    assert_eq!(
        arch,
        ["x86_64", "aarch64", "x86_64"],
        "the rest stay x86_64"
    );
    let info = p.server_info().await.expect("server");
    assert_eq!(info.server_name.as_deref(), Some("mock-member-01"));
    assert_eq!(info.architectures, ["x86_64"]);
    // Seeded instances run on their member's architecture (mock-vm-01 is on the second).
    let vm = p.instances().await.expect("instances");
    let vm = vm.iter().find(|i| i.name == "mock-vm-01").expect("seeded");
    assert_eq!(vm.architecture, "aarch64");
    // The first one is the server Apelora's requests reach.
    let arm = provider_from_env(env("aarch64,x86_64")).expect("provider");
    assert_eq!(
        arm.server_info().await.expect("server").architectures,
        ["aarch64"]
    );
    for bad in ["arm64", "x86_64,x86_64,x86_64,aarch64"] {
        let Err(e) = provider_from_env(env(bad)) else {
            panic!("{bad} accepted");
        };
        assert!(e.starts_with("APELORA_MOCK_ARCHITECTURES: "), "{e}");
    }
    // Unset or empty: the default mock, every server x86_64.
    let p = provider_from_env(env(" ")).expect("provider");
    let members = p.cluster_members().await.expect("members");
    assert!(members.iter().all(|m| m.architecture == "x86_64"));
}

#[test]
fn admin_identity_is_optional_but_complete() {
    let mock = Provider::Mock(MockIncus::default());
    assert!(matches!(
        admin_provider_from_env(|_| None, &mock),
        Ok(Some(Provider::Mock(_)))
    ));
    let real = Provider::Incus(crate::IncusClient::plain_for_tests("http://127.0.0.1:1"));
    assert!(matches!(admin_provider_from_env(|_| None, &real), Ok(None)));
    let half = admin_provider_from_env(
        |k| (k == ADMIN_CLIENT_CERT).then(|| "/x/admin.crt".to_owned()),
        &real,
    )
    .expect_err("cert without key");
    assert!(half.contains("must be set together"), "{half}");
}

#[test]
fn url_without_certificates_refuses_to_start() {
    let err = provider_from_env(|k| (k == URL).then(|| "https://incus.invalid:8443".to_owned()))
        .expect_err("must fail");
    assert!(err.contains(CLIENT_CERT), "{err}");
}

#[test]
fn pinning_is_the_default_and_ca_mode_needs_the_bundle_and_no_pin() {
    let env = |pairs: &'static [(&'static str, &'static str)]| {
        move |k: &str| {
            pairs
                .iter()
                .find(|(n, _)| *n == k)
                .map(|(_, v)| (*v).to_owned())
        }
    };
    assert!(matches!(
        trust_from_env(&env(&[]), TRUST, SERVER_CERT),
        Ok(ServerTrust::Pinned)
    ));
    assert!(matches!(
        trust_from_env(&env(&[(TRUST, " pin ")]), TRUST, SERVER_CERT),
        Ok(ServerTrust::Pinned)
    ));
    let err = trust_from_env(&env(&[(TRUST, "chain")]), TRUST, SERVER_CERT).expect_err("refused");
    assert_eq!(
        err,
        "APELORA_INCUS_TRUST: expected pin or ca, got \"chain\""
    );
    let err = trust_from_env(&env(&[(TRUST, "ca")]), TRUST, SERVER_CERT).expect_err("refused");
    assert!(err.contains("needs APELORA_CA_BUNDLE"), "{err}");
    let err = trust_from_env(
        &env(&[(TRUST, "ca"), (SERVER_CERT, "/etc/apelora/cluster.crt")]),
        TRUST,
        SERVER_CERT,
    )
    .expect_err("refused");
    assert!(err.contains("unset APELORA_INCUS_SERVER_CERT"), "{err}");
    let err = trust_from_env(
        &env(&[(TRUST, "ca"), ("APELORA_CA_BUNDLE", "/nonexistent/ca.pem")]),
        TRUST,
        SERVER_CERT,
    )
    .expect_err("refused");
    assert!(err.contains("cannot read /nonexistent/ca.pem"), "{err}");
    // A sector has its own variable, read the same way.
    let var = apelora_domain::sites::trust_var("SITE_B");
    assert_eq!(var, "APELORA_SECTOR_SITE_B_TRUST");
}

#[test]
fn in_ca_mode_the_pinned_file_is_not_required() {
    let dir = std::env::temp_dir().join(format!("apelora-ca-mode-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("dir");
    let key = rcgen::KeyPair::generate().expect("key");
    let mut p = rcgen::CertificateParams::new(Vec::<String>::new()).expect("params");
    p.extended_key_usages = vec![rcgen::ExtendedKeyUsagePurpose::ClientAuth];
    let client = p.self_signed(&key).expect("client");
    let mut ca = rcgen::CertificateParams::new(Vec::<String>::new()).expect("params");
    ca.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
    let ca = ca.self_signed(&key).expect("ca");
    for (f, text) in [
        ("client.crt", client.pem()),
        ("client.key", key.serialize_pem()),
        ("ca.pem", ca.pem()),
    ] {
        std::fs::write(dir.join(f), text).expect("write");
    }
    let at = |f: &str| Some(dir.join(f).display().to_string());
    let env = |bundle: bool| {
        move |k: &str| match k {
            URL => Some("https://incus.invalid:8443".into()),
            TRUST => Some("ca".into()),
            CLIENT_CERT => at("client.crt"),
            CLIENT_KEY => at("client.key"),
            apelora_tls::CA_BUNDLE if bundle => at("ca.pem"),
            _ => None,
        }
    };
    // Without the bundle the message names the bundle, never the pinned file.
    let Err(err) = provider_from_env(env(false)) else {
        panic!("CA mode without a bundle must fail")
    };
    assert!(err.contains("needs APELORA_CA_BUNDLE"), "{err}");
    assert!(
        !err.contains(&format!("{SERVER_CERT} is required")),
        "{err}"
    );
    let p = provider_from_env(env(true)).expect("CA mode without a pinned file");
    let certs = p.certificates().expect("certificates");
    assert_eq!(certs.trust, "ca");
    assert!(certs.server.is_none(), "nothing presented yet");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn unreadable_certificate_paths_are_reported() {
    let err = provider_from_env(|k| {
        Some(if k == URL {
            "https://incus.invalid:8443".to_owned()
        } else {
            "/nonexistent/apelora.pem".to_owned()
        })
    })
    .expect_err("must fail");
    assert!(
        err.contains("cannot read /nonexistent/apelora.pem"),
        "{err}"
    );
}

#[test]
fn a_sector_needs_its_own_identity_files_unless_everything_is_mocked() {
    let mock = Provider::Mock(MockIncus::default());
    assert!(matches!(
        sector_provider(|_| None, "b", "https://b.example:8443", "SITE_B", &mock),
        Ok(Provider::Mock(_))
    ));
    let real = Provider::Incus(crate::IncusClient::plain_for_tests("http://127.0.0.1:1"));
    let err = sector_provider(|_| None, "b", "https://b.example:8443", "SITE_B", &real)
        .expect_err("no files");
    assert!(
        err.contains("APELORA_SECTOR_SITE_B_CLIENT_CERT is not set"),
        "{err}"
    );
    let err = sector_provider(
        |k| {
            k.starts_with("APELORA_SECTOR_SITE_B_")
                .then(|| "/nonexistent/x.pem".to_owned())
        },
        "b",
        "https://b.example:8443",
        "SITE_B",
        &real,
    )
    .expect_err("unreadable");
    // The setting, not the path: sector errors reach the sector list and job messages.
    assert!(
        err.contains("APELORA_SECTOR_SITE_B_CLIENT_CERT: the file it names cannot be read")
            && !err.contains("/nonexistent"),
        "{err}"
    );
}

#[tokio::test]
async fn each_mocked_sector_is_one_cluster_of_its_own_shared_by_every_clone() {
    let home = MockIncus::default();
    let b = |m: &MockIncus| {
        sector_provider(
            |_| None,
            "b",
            "https://b.invalid:8443",
            "B",
            &Provider::Mock(m.clone()),
        )
        .expect("mock sector")
    };
    let first = b(&home);
    assert!(first.instances().await.expect("list").is_empty());
    let names: Vec<String> = first
        .cluster_members()
        .await
        .expect("members")
        .into_iter()
        .map(|m| m.name)
        .collect();
    assert_eq!(names, ["b-member-01", "b-member-02", "b-member-03"]);
    let seeded = home.instances.lock().expect("lock")[0].clone();
    let Provider::Mock(m) = &first else {
        panic!("a mock sector")
    };
    m.instances.lock().expect("lock").push(seeded);
    // A clone of the home mock (another component of the same process) sees the same sector.
    assert_eq!(b(&home.clone()).instances().await.expect("list").len(), 1);
    let other = sector_provider(
        |_| None,
        "c",
        "https://c.invalid:8443",
        "C",
        &Provider::Mock(home.clone()),
    )
    .expect("mock sector");
    assert!(other.instances().await.expect("list").is_empty());
    assert_eq!(
        Provider::Mock(home).instances().await.expect("home").len(),
        4
    );
}

/// ADR 0029: `APELORA_INCUS_URL` takes several members' addresses, in order; every one must be
/// https, and `APELORA_INCUS_MEMBER_DISCOVERY` is `on` or `off`.
#[test]
fn several_member_addresses_are_kept_in_order_and_each_must_be_https() {
    let dir = std::env::temp_dir().join(format!("apelora-several-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("dir");
    let key = rcgen::KeyPair::generate().expect("key");
    let mut p = rcgen::CertificateParams::new(Vec::<String>::new()).expect("params");
    p.extended_key_usages = vec![rcgen::ExtendedKeyUsagePurpose::ClientAuth];
    let client = p.self_signed(&key).expect("client");
    let mut ca = rcgen::CertificateParams::new(Vec::<String>::new()).expect("params");
    ca.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
    let ca = ca.self_signed(&key).expect("ca");
    for (f, text) in [
        ("client.crt", client.pem()),
        ("client.key", key.serialize_pem()),
        ("ca.pem", ca.pem()),
    ] {
        std::fs::write(dir.join(f), text).expect("write");
    }
    let at = |f: &str| Some(dir.join(f).display().to_string());
    let env = |url: &'static str, discovery: Option<&'static str>| {
        move |k: &str| match k {
            URL => Some(url.into()),
            MEMBER_DISCOVERY => discovery.map(str::to_owned),
            TRUST => Some("ca".into()),
            CLIENT_CERT => at("client.crt"),
            CLIENT_KEY => at("client.key"),
            apelora_tls::CA_BUNDLE => at("ca.pem"),
            _ => None,
        }
    };
    let p = provider_from_env(env(
        "https://m1.invalid:8443, https://m2.invalid,https://m1.invalid:8443",
        None,
    ))
    .expect("several addresses");
    let Provider::Incus(c) = p else {
        panic!("a real client")
    };
    assert_eq!(
        c.addresses(),
        ["m1.invalid:8443", "m2.invalid:443"],
        "in order, each once"
    );
    assert_eq!(c.address_in_use().as_deref(), Some("m1.invalid:8443"));
    assert!(provider_from_env(env("https://m1.invalid:8443", Some("off"))).is_ok());
    let Err(err) = provider_from_env(env("https://m1.invalid:8443,http://m2.invalid:8443", None))
    else {
        panic!("plain HTTP accepted")
    };
    assert!(err.contains("https://"), "{err}");
    let Err(err) = provider_from_env(env("https://m1.invalid:8443", Some("yes"))) else {
        panic!("a bad discovery value accepted")
    };
    assert!(err.starts_with("APELORA_INCUS_MEMBER_DISCOVERY: "), "{err}");
    let _ = std::fs::remove_dir_all(&dir);
}
