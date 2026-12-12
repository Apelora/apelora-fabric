// SPDX-License-Identifier: AGPL-3.0-only
//! The multi-factor access policies (kind `mfa`): what their *infrastructure* option covers, and
//! whom the policies govern. Found while writing the hardening guide (2026-12-12): the option
//! covered every permission that is not a tenant one, reads included, so a metrics collector's
//! service identity was refused `/metrics`.

use crate::evaluate::fixtures::{NOW, assign, engine, id, user, world};
use crate::evaluate::{AccessFilter, Denial, PrincipalRef, Subject};
use crate::permission::{Class, PERMISSIONS};
use crate::role::Builtin;
use crate::scope::{EnvKind, Resource, Scope};

/// Changes to the cluster, networks, storage and hardware.
const CHANGES: &[&str] = &[
    "cluster.manage",
    "cluster.evacuate",
    "cluster.evacuate_unsafe",
    "cluster.fence_confirm",
    "cluster.sensitive_change",
    "network.manage",
    "storage.manage",
    "hardware.commission",
    "hardware.deploy",
    "hardware.power",
    "hardware.delete",
    "machine.enrol",
    "quota.manage",
];

/// Reads, monitoring and alerts: outside the option.
const NOT_COVERED: &[&str] = &[
    "cluster.view",
    "hardware.view",
    "fabric.metrics.read",
    "support.bundle",
    "alert.respond",
    "alert.configure",
];

#[test]
fn the_infrastructure_option_covers_changes_and_security_permissions_and_no_reads() {
    let mut e = engine(vec![assign(
        1,
        PrincipalRef::User { id: id(1) },
        Builtin::PlatformSuperAdmin,
        Scope::Platform,
    )]);
    e.policies.mfa_for_infrastructure = true;
    let person = user(1);
    let with_mfa = Subject {
        mfa: true,
        ..user(1)
    };
    // Every security permission stays covered: a session without a second factor must not be
    // able to switch the rule off, change sign-in settings or mint a credential around it.
    let security = PERMISSIONS
        .iter()
        .filter(|p| p.class == Class::Security)
        .map(|p| p.id);
    for p in CHANGES.iter().copied().chain(security) {
        let d = e.check(&person, p, &Resource::platform(), NOW);
        assert_eq!(d.denial, Some(Denial::MfaRequired), "{p}");
        assert!(
            e.check(&with_mfa, p, &Resource::platform(), NOW).allowed,
            "{p}"
        );
    }
    for p in NOT_COVERED {
        assert!(
            e.check(&person, p, &Resource::platform(), NOW).allowed,
            "{p} changes nothing in the cluster, networks, storage or hardware"
        );
        assert_eq!(e.filter(&person, p, NOW), AccessFilter::All, "{p}");
    }
}

#[test]
fn a_metrics_collector_scrapes_under_both_policies_and_a_service_identity_is_not_exempt() {
    let w = world();
    let svc = Subject {
        service: Some(id(90)),
        ..Subject::default()
    };
    let me = PrincipalRef::Service { id: id(90) };
    let mut e = engine(vec![
        assign(1, me, Builtin::MetricsReader, Scope::Platform),
        assign(2, me, Builtin::FabricAdministrator, Scope::Platform),
        assign(
            3,
            me,
            Builtin::ApplicationOperator,
            Scope::Project { id: w.acme_prod },
        ),
    ]);
    e.policies.mfa_for_infrastructure = true;
    e.policies.mfa_for_environments = vec![EnvKind::Production];
    // Reading metrics is not covered, so the collector keeps scraping.
    assert!(
        e.check(&svc, "fabric.metrics.read", &Resource::platform(), NOW)
            .allowed
    );
    // A service identity cannot give a second factor, so it cannot do what a policy covers: a
    // person without one could otherwise act through a machine credential.
    assert_eq!(
        e.check(&svc, "cluster.manage", &Resource::platform(), NOW)
            .denial,
        Some(Denial::MfaRequired)
    );
    assert_eq!(
        e.check(&svc, "application.deploy", &w.portal_res(), NOW)
            .denial,
        Some(Denial::MfaRequired)
    );
    let dev = Resource::application(w.acme, w.acme_prod, id(14), Some(EnvKind::Development));
    assert!(
        e.check(&svc, "application.deploy", &dev, NOW).allowed,
        "outside the policy's environments its role applies as before"
    );
}
