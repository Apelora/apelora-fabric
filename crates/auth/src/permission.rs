// SPDX-License-Identifier: AGPL-3.0-only
//! The permission catalogue. Every protected action in the API names exactly one permission
//! from this list; roles are sets of these ids. An id that is not listed here is never granted.

use serde::{Deserialize, Serialize};

use crate::scope::Level;

/// What kind of power a permission is. Only `Tenant` permissions can be granted below the
/// platform level, so an organization or project role can never reach physical servers,
/// the Incus cluster or the platform's own security settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "utoipa", derive(utoipa::ToSchema))]
#[serde(rename_all = "kebab-case")]
pub enum Class {
    /// Applications, projects, organizations and their members.
    Tenant,
    /// The cluster, networks, storage and physical hardware.
    Infrastructure,
    /// Platform identity, credentials, policy and emergency access.
    Security,
}

#[derive(Debug, Clone, Copy)]
pub struct PermissionDef {
    pub id: &'static str,
    pub class: Class,
    /// The narrowest level at which an assignment confers this permission.
    pub floor: Level,
    /// Needs a recorded approval from a second person before it may be carried out.
    pub approval: bool,
    pub description: &'static str,
}

const fn t(id: &'static str, floor: Level, description: &'static str) -> PermissionDef {
    PermissionDef {
        id,
        class: Class::Tenant,
        floor,
        approval: false,
        description,
    }
}
const fn i(
    id: &'static str,
    floor: Level,
    approval: bool,
    description: &'static str,
) -> PermissionDef {
    PermissionDef {
        id,
        class: Class::Infrastructure,
        floor,
        approval,
        description,
    }
}
const fn s(id: &'static str, description: &'static str) -> PermissionDef {
    PermissionDef {
        id,
        class: Class::Security,
        floor: Level::Platform,
        approval: false,
        description,
    }
}
/// A security permission that is carried out only after another person has approved it.
const fn s_approved(id: &'static str, description: &'static str) -> PermissionDef {
    PermissionDef {
        approval: true,
        ..s(id, description)
    }
}

use Level::{Application as App, Organization as Org, Platform as Plat, Pool, Project as Proj};

pub const PERMISSIONS: &[PermissionDef] = &[
    // --- organizations and projects
    t(
        "organization.view",
        Org,
        "See an organization and its projects",
    ),
    t(
        "organization.update",
        Org,
        "Rename an organization and change its settings",
    ),
    // Of the organization: an account opens images to everybody who designs in it (ADR 0035).
    t(
        "registry.manage",
        Org,
        "Set and remove an organization's accounts at container registries, without seeing their passwords",
    ),
    t("project.view", Proj, "See a project and its environments"),
    t("project.create", Org, "Create projects in an organization"),
    t("project.update", Proj, "Change a project"),
    t("project.delete", Proj, "Delete an empty project"),
    t(
        "environment.manage",
        Proj,
        "Create and change environments and their Incus project mapping requests",
    ),
    // --- applications
    t("application.view", App, "See applications and their status"),
    t("application.create", Proj, "Create an application"),
    t(
        "application.design",
        App,
        "Edit the application graph and preview a plan",
    ),
    t(
        "application.deploy",
        App,
        "Deploy a design to its environment",
    ),
    t(
        "application.operate",
        App,
        "Start, stop, restart and recover an application",
    ),
    t(
        "application.delete",
        App,
        "Remove an application and its instances",
    ),
    // Not part of deploying or operating: who runs an application need not set its passwords.
    t(
        "application.secret.manage",
        App,
        "Set, replace, generate and remove an application's secrets, without seeing their values",
    ),
    // Volume backups leaving the cluster and coming back (ADR 0028): their own permissions, not
    // part of `application.operate`, so they can be granted apart and an approval policy can
    // name them.
    t(
        "volume.export",
        App,
        "Send a copy of a volume backup out of the cluster, encrypted to the organization's key",
    ),
    t(
        "volume.import",
        App,
        "Bring an exported volume backup back into the cluster as a new backup of its volume",
    ),
    t("application.logs.read", App, "Read application logs"),
    t("application.metrics.read", App, "Read application metrics"),
    t(
        "capacity.view",
        App,
        "See how much CPU, memory and disk the cluster has free (totals and numbered servers, no names)",
    ),
    t(
        "instance.manage",
        Proj,
        "Create, change and delete single instances in a project's environments",
    ),
    // --- interactive access to running modules (brokered by the control plane)
    t(
        "instance.console",
        App,
        "Open a terminal or PowerShell session in a running module of the application, or copy a file into or out of it",
    ),
    // Apart from `instance.console`: root reads the module's secrets and changes everything in it.
    t(
        "instance.root",
        App,
        "Open a terminal as root in a running Linux module of the application, or copy a file into or out of it as root",
    ),
    t(
        "instance.desktop",
        App,
        "Open a remote desktop (RDP) session to a running Windows module of the application",
    ),
    // --- people and access inside a scope
    t("user.view", Proj, "See users with access in the scope"),
    t(
        "group.manage",
        Org,
        "Create groups and change their members",
    ),
    t(
        "role.assign",
        Proj,
        "Grant and revoke roles in the scope (never more than you hold)",
    ),
    t("audit.read", App, "Read audit events of the scope"),
    t(
        "approval.request",
        App,
        "Ask for approval of a protected action",
    ),
    t(
        "approval.grant",
        Proj,
        "Approve or reject another person's request",
    ),
    // --- infrastructure (platform or hardware pool scope only)
    i(
        "cluster.view",
        Plat,
        false,
        "See the Incus cluster, members, networks and storage pools",
    ),
    i(
        "cluster.manage",
        Plat,
        false,
        "Join tokens, enrolment holds and other cluster changes",
    ),
    i(
        "cluster.evacuate",
        Plat,
        false,
        "Evacuate a member when no workload would be left without service",
    ),
    i(
        "cluster.evacuate_unsafe",
        Plat,
        true,
        "Evacuate a member although some workload would lose service",
    ),
    i(
        "cluster.fence_confirm",
        Plat,
        true,
        "Confirm that a failed server is powered off, so its modules on shared storage restart on other servers",
    ),
    i(
        "cluster.sensitive_change",
        Plat,
        true,
        "Change cluster authentication, trust or other sensitive settings",
    ),
    i(
        "network.manage",
        Plat,
        false,
        "Manage networks, uplinks and address ranges",
    ),
    i(
        "storage.manage",
        Plat,
        false,
        "Manage storage pools and volume classes",
    ),
    i("hardware.view", Pool, false, "See physical machines"),
    i(
        "hardware.commission",
        Pool,
        false,
        "Commission and test physical machines",
    ),
    i(
        "hardware.deploy",
        Pool,
        false,
        "Install an operating system on a physical machine",
    ),
    i(
        "hardware.power",
        Pool,
        true,
        "Power a physical machine on, off or restart it",
    ),
    i(
        "hardware.delete",
        Pool,
        true,
        "Remove a physical machine from inventory or wipe it",
    ),
    i(
        "fabric.metrics.read",
        Plat,
        false,
        "Scrape the control plane's metrics (GET /metrics) and see how monitoring is set up",
    ),
    i(
        "support.bundle",
        Plat,
        false,
        "Download a support bundle: versions, settings without secrets, health, preflight, failed jobs and metrics",
    ),
    i(
        "machine.enrol",
        Plat,
        false,
        "Register machines and approve them to join the cluster",
    ),
    i(
        "alert.respond",
        Plat,
        false,
        "Acknowledge alerts and silence them for a time window",
    ),
    i(
        "alert.configure",
        Plat,
        false,
        "Change alert rules (on or off, thresholds, durations, severities) and notification channels (webhooks)",
    ),
    i(
        "quota.manage",
        Plat,
        false,
        "Set resource quotas on organizations, projects and environments (mirrored to Incus project limits)",
    ),
    // --- platform security (platform scope only)
    s("organization.create", "Create organizations"),
    s("role.manage", "Define custom roles"),
    s(
        "service_identity.manage",
        "Register and disable service identities",
    ),
    s(
        "access_policy.manage",
        "Change access policies (MFA and approval rules)",
    ),
    s("token.manage", "Create and revoke API tokens"),
    s_approved(
        "token.create_admin",
        "Create an API token with the fabric-admin role (needs another person's approval)",
    ),
    s(
        "platform.security.manage",
        "Change identity provider settings and other platform security",
    ),
    s(
        "platform.emergency_access",
        "Grant time-limited emergency access",
    ),
    s(
        "user.manage",
        "Create and reset local accounts, disable users and see every user",
    ),
];

pub fn permission(id: &str) -> Option<&'static PermissionDef> {
    PERMISSIONS.iter().find(|p| p.id == id)
}

/// Permission ids by class, for building roles.
pub fn ids_where(f: impl Fn(&PermissionDef) -> bool) -> Vec<&'static str> {
    PERMISSIONS.iter().filter(|p| f(p)).map(|p| p.id).collect()
}

/// Is the action carried out only after another person has approved it?
pub fn needs_approval(id: &str) -> bool {
    permission(id).is_some_and(|p| p.approval)
}

/// Changes to the cluster, networks, storage and hardware: with every security permission, what
/// the multi-factor policy's *infrastructure* option covers. Reading the cluster, metrics, support
/// bundles and alerts are not in it. Every infrastructure permission is sorted into this list or
/// out of it by a test, so a new one is a decision, not an accident.
pub fn changes_infrastructure(id: &str) -> bool {
    matches!(
        id,
        "cluster.manage"
            | "cluster.evacuate"
            | "cluster.evacuate_unsafe"
            | "cluster.fence_confirm"
            | "cluster.sensitive_change"
            | "network.manage"
            | "storage.manage"
            | "hardware.commission"
            | "hardware.deploy"
            | "hardware.power"
            | "hardware.delete"
            | "machine.enrol"
            | "quota.manage"
    )
}

/// Interactive sessions into a module. They are the most direct way to change a running
/// system, so they are never open to service identities or legacy tokens, and in production
/// they need a second person's approval.
pub fn is_interactive_access(id: &str) -> bool {
    matches!(
        id,
        "instance.console" | "instance.root" | "instance.desktop"
    )
}

/// [`needs_approval`] for a resource in an environment of the given kind. An environment whose
/// kind is not known is treated like production: a session is never easier to get by accident.
pub fn needs_approval_in(id: &str, environment: Option<crate::scope::EnvKind>) -> bool {
    needs_approval(id)
        || (is_interactive_access(id)
            && environment.is_none_or(|e| e == crate::scope::EnvKind::Production))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_unique_and_well_formed() {
        let mut seen = std::collections::HashSet::new();
        for p in PERMISSIONS {
            assert!(seen.insert(p.id), "duplicate {}", p.id);
            assert!(
                p.id.chars()
                    .all(|c| c.is_ascii_lowercase() || c == '.' || c == '_'),
                "{}",
                p.id
            );
            assert!(!p.description.is_empty());
        }
    }

    #[test]
    fn infrastructure_and_security_never_sit_below_platform_except_hardware_pools() {
        for p in PERMISSIONS {
            match p.class {
                Class::Tenant => {}
                Class::Security => assert_eq!(p.floor, Level::Platform, "{}", p.id),
                Class::Infrastructure => {
                    assert!(matches!(p.floor, Level::Platform | Level::Pool), "{}", p.id)
                }
            }
        }
    }

    #[test]
    fn the_protected_actions_need_approval() {
        for id in [
            "hardware.delete",
            "hardware.power",
            "cluster.evacuate_unsafe",
            "cluster.fence_confirm",
            "cluster.sensitive_change",
            "token.create_admin",
        ] {
            assert!(needs_approval(id), "{id}");
        }
        assert!(!needs_approval("token.manage"));
        assert_eq!(
            permission("token.create_admin").map(|p| (p.class, p.floor)),
            Some((Class::Security, Level::Platform))
        );
        assert!(!needs_approval("application.deploy"));
        // Asked for only where an approval policy names them.
        assert!(!needs_approval("volume.export"));
        assert!(!needs_approval("volume.import"));
        assert!(!needs_approval("no.such.permission"));
    }

    #[test]
    fn every_infrastructure_permission_is_sorted_into_changes_or_not() {
        // Infrastructure permissions that change nothing in the cluster, its networks, storage or
        // hardware. A new infrastructure permission must be added here or to
        // `changes_infrastructure`, so the multi-factor policy's reach stays deliberate.
        let not_changes = [
            "cluster.view",
            "hardware.view",
            "fabric.metrics.read",
            "support.bundle",
            "alert.respond",
            "alert.configure",
        ];
        for p in PERMISSIONS {
            if changes_infrastructure(p.id) {
                assert_eq!(p.class, Class::Infrastructure, "{}", p.id);
                assert!(!not_changes.contains(&p.id), "{}", p.id);
            } else if p.class == Class::Infrastructure {
                assert!(not_changes.contains(&p.id), "{} is not sorted", p.id);
            }
        }
        assert!(!changes_infrastructure("no.such.permission"));
    }

    #[test]
    fn interactive_access_needs_approval_only_in_production() {
        use crate::scope::EnvKind;
        for id in ["instance.console", "instance.root", "instance.desktop"] {
            assert!(!needs_approval(id));
            assert!(needs_approval_in(id, Some(EnvKind::Production)), "{id}");
            assert!(!needs_approval_in(id, Some(EnvKind::Staging)), "{id}");
            assert!(!needs_approval_in(id, Some(EnvKind::Development)), "{id}");
            assert!(!needs_approval_in(id, Some(EnvKind::Other)), "{id}");
            // An environment of unknown kind is not assumed to be safe.
            assert!(needs_approval_in(id, None), "{id}");
        }
        assert!(!needs_approval_in(
            "application.operate",
            Some(EnvKind::Production)
        ));
        assert!(needs_approval_in("hardware.delete", None));
    }
}
