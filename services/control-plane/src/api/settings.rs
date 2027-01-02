// SPDX-License-Identifier: AGPL-3.0-only
//! Effective settings (Console plan, Administration, P1): every `APELORA_*` setting the control
//! plane and the worker read, with the value this control plane runs with, whether it is the
//! default, and where it came from; plus the sign-in settings saved in the Console.
//!
//! **Values are shown by allow-list.** A value appears only when [`SETTINGS`] marks the setting
//! `shown` *and* its name does not suggest a secret ([`secret_name`]) *and* [`scrub`] leaves it
//! unchanged (it does not contain anything that looks like a token, key or password). Variables
//! whose name the administrator chooses ([`OTHER_SETTINGS`]: BMC passwords, webhook secrets, a
//! sector's identity files) follow the same rule as their family. Everything else, and every
//! `APELORA_*` variable this version does not know, says only that it is set.
//! Paths to certificate and key files are not shown either.
//!
//! The control plane reads its environment once at start; this view shows that snapshot
//! (`AppState::with_environment`). The worker does not report its settings anywhere Apelora can
//! read: the worker rows below say which settings it reads, and the Health page shows each
//! worker's version.

use apelora_auth::Resource;
use axum::extract::State;
use axum::{Extension, Json};
use serde::Serialize;
use utoipa::ToSchema;

use super::authz::allow;
use super::{ApiError, AppState, ErrorBody, Principal};

/// Where a setting is read.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Reads {
    ControlPlane,
    Worker,
    Both,
    /// The web development servers (`npm run dev`, `npm run dev:console`), not a service.
    DevServer,
    /// `apelora-dns`, inside an application's resolver module (documented, never in [`SETTINGS`]).
    DnsResolver,
}

impl Reads {
    fn names(self) -> Vec<String> {
        match self {
            Reads::ControlPlane => vec!["control-plane".into()],
            Reads::Worker => vec!["worker".into()],
            Reads::Both => vec!["control-plane".into(), "worker".into()],
            Reads::DevServer => vec!["web-dev-server".into()],
            Reads::DnsResolver => vec!["dns-resolver".into()],
        }
    }

    /// The words the settings reference uses.
    fn label(self) -> &'static str {
        match self {
            Reads::ControlPlane => "control plane",
            Reads::Worker => "worker",
            Reads::Both => "control plane and worker",
            Reads::DevServer => "web development servers",
            Reads::DnsResolver => "DNS resolver",
        }
    }
}

/// The task a setting belongs to. The settings reference has one section per group, in this
/// order.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Group {
    Database,
    Incus,
    Serving,
    Trust,
    SignIn,
    Networking,
    Storage,
    Jobs,
    Replicas,
    Fencing,
    Alerts,
    Observability,
    Sessions,
    Sectors,
    Development,
}

impl Group {
    pub const ALL: [Group; 15] = [
        Group::Database,
        Group::Incus,
        Group::Serving,
        Group::Trust,
        Group::SignIn,
        Group::Networking,
        Group::Storage,
        Group::Jobs,
        Group::Replicas,
        Group::Fencing,
        Group::Alerts,
        Group::Observability,
        Group::Sessions,
        Group::Sectors,
        Group::Development,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Group::Database => "Database",
            Group::Incus => "Incus connection",
            Group::Serving => "Serving the API",
            Group::Trust => "Certificates and trust",
            Group::SignIn => "Sign-in",
            Group::Networking => "Networking",
            Group::Storage => "Storage and backups",
            Group::Jobs => "Jobs",
            Group::Replicas => "Replicas, health and updates",
            Group::Fencing => "Fencing failed servers",
            Group::Alerts => "Alerts and audit messages",
            Group::Observability => "Logs, metrics and traces",
            Group::Sessions => "Terminal and remote desktop sessions",
            Group::Sectors => "Sectors and place",
            Group::Development => "Development only",
        }
    }

    pub fn intro(self) -> &'static str {
        match self {
            Group::Database => {
                "Apelora keeps its state in PostgreSQL: designs, deployments, jobs, people, roles and the audit trail. \
                 Both services connect to the same database, each through a few connections of its own. \
                 They check at start, and every 15 seconds while they run, that its schema is one they can use: the one they were built for, or a newer one that a later release only added to ([ADR 0025](../adr/0025-schema-changes-expand-then-contract.md)). \
                 `apelora-control-plane migrate`, run as the database's owner, changes the schema ([ADR 0023](../adr/0023-schema-changes-run-by-the-owner-services-run-least-privilege.md)). \
                 PostgreSQL cancels a statement of the services that runs longer than a limit, 30 seconds unless changed. \
                 A database on another host must be reached over TLS with a verified certificate, `sslmode=verify-full`, or the services refuse to start ([certificates and names](../guides/certificates-and-names.md)). \
                 Backing up that database is a separate task, done by scripts ([database backup runbook](../runbooks/apelora-database-backup.md))."
            }
            Group::Incus => {
                "Apelora reaches Incus only through its REST API, over TLS with client certificates. \
                 It uses two Incus identities ([ADR 0003](../adr/0003-incus-identities-and-cluster-join.md)). \
                 The *deploy identity* is restricted to Apelora's projects. Both services use it for instances, volumes and networks. \
                 The *admin identity* is unrestricted. Only the control plane uses it, for cluster administration such as join tokens and new projects. \
                 Without `APELORA_INCUS_URL`, each process uses its own simulated cluster (the *mock provider*), and every page says \"Mock\"."
            }
            Group::Serving => {
                "Where the control plane's API listens, how it protects the connection, and how fast one client may call it. \
                 On any address other than loopback, the control plane needs TLS of its own or a TLS-terminating proxy in front, and a database. \
                 Otherwise it refuses to start. \
                 The rate limits are kept in memory, per control plane process. A refused request gets `429 rate_limited` with a `Retry-After` header."
            }
            Group::Trust => {
                "Which certificate authorities Apelora trusts when it connects to other servers ([certificates and names](../guides/certificates-and-names.md)). \
                 Every connection Apelora makes checks the server's certificate against the system's root certificates (PostgreSQL: the public roots built into Apelora). \
                 `APELORA_CA_BUNDLE` adds your organisation's authorities to them, once, for every connection. \
                 A setting for one connection, such as `APELORA_MAAS_CA` or a directory's own authority, replaces the bundle for that connection. \
                 The control plane's own web certificate is under [Serving the API](#serving-the-api)."
            }
            Group::SignIn => {
                "How people and programs prove who they are ([signing in](../guides/signing-in.md)). \
                 These settings set up one identity provider (OIDC) from the environment. \
                 More providers, local accounts and directories are set up in the Fabric Console, in addition to this one. \
                 The environment's provider cannot be changed or removed there. \
                 Sign-in needs `DATABASE_URL`: without a database, no one signs in and every caller acts as an administrator."
            }
            Group::Networking => {
                "Apelora gives each application its own OVN network, with rules compiled from the connections drawn in the Studio ([servers and network](../guides/servers-and-network.md)). \
                 That needs an uplink network in Incus. \
                 Service addresses are the stable addresses modules reach each other at. \
                 The resolver module answers name lookups for them inside an application ([ADR 0004](../adr/0004-service-discovery.md))."
            }
            Group::Storage => {
                "Incus storage pools that hold module volumes and their backups ([storage](STORAGE.md)). \
                 Each volume class in a design maps to one pool. \
                 A design whose volumes have no pool configured cannot be deployed."
            }
            Group::Jobs => {
                "Each worker runs several jobs at once, each in its own *slot* ([ADR 0026](../adr/0026-jobs-run-side-by-side-recovery-first.md)). \
                 Recovery jobs come first: they bring back instances from a failed server, lost or unhealthy replicas, and an application's networks after its instances moved. \
                 A worker claims them before anything else and keeps its last free slot for them, so a recovery never waits behind deployments or backups. \
                 The other limits hold back ordinary jobs only. They count the jobs the worker itself is running, so each worker applies them on its own. \
                 A worker with an invalid value refuses to start."
            }
            Group::Replicas => {
                "The worker's replica supervisor checks every replica, restarts unhealthy ones and replaces those on a failed server. \
                 Only one worker supervises at a time: the one holding the `replica-supervisor` lease. \
                 Any worker can take it over, so give every worker the same values. \
                 Most of these settings fall back to their default, without a message, when the value cannot be read."
            }
            Group::Fencing => {
                "Before Apelora restarts a module from shared storage on another server, it makes sure the failed server is off: it *fences* it ([ADR 0013](../adr/0013-fencing-before-restart.md), [ADR 0014](../adr/0014-bmc-power-off-fencing.md), [member failure runbook](../runbooks/member-failure.md)). \
                 Three things count as proof. The server's storage lease is dead, read by the fence probe. A person confirms the server is off. Or Apelora switches the server off through its BMC (baseboard management controller), directly or through MAAS. \
                 The supervising worker does the fencing, so every worker needs the same settings and secrets. \
                 The control plane also uses MAAS to list and install machines ([installing a server with MAAS](../design/provisioner-maas.md))."
            }
            Group::Alerts => {
                "The worker evaluates the built-in alert rules and delivers notifications ([alerts runbook](../runbooks/alerts.md)). \
                 Audit messages and alert notifications leave through the *outbox relay*, run by one worker at a time. \
                 Secrets for alert channels are environment variables on every worker."
            }
            Group::Observability => {
                "What the services write to their logs, where they serve metrics, and where they send traces ([monitoring](MONITORING.md)). \
                 A wrong log setting never stops a service: it writes a message and uses the default."
            }
            Group::Sessions => {
                "Terminal, PowerShell and remote desktop sessions into modules, brokered by the control plane ([terminal sessions](../guides/terminal-sessions.md)). \
                 Sessions need a database. \
                 PowerShell and remote desktop are off by default: neither has been run against a Windows guest."
            }
            Group::Sectors => {
                "Where this installation sits, and how it reaches other Incus clusters registered as *sectors* ([ADR 0008](../adr/0008-sectors.md), [global fabric](GLOBAL-FABRIC.md)). \
                 Region, site and sector name this control plane's own cluster, the *home sector*."
            }
            Group::Development => {
                "Settings for working on Apelora itself and for the disposable test cluster. Never use them in production."
            }
        }
    }
}

/// One setting this version reads, with what an administrator needs to set it.
pub struct Setting {
    pub name: &'static str,
    pub group: Group,
    pub reads: Reads,
    /// What applies when it is not set; `None`: the feature is off or the value is computed.
    pub default: Option<&'static str>,
    /// The reference's Default column when `default` is `None` (empty: "None").
    pub unset: &'static str,
    /// The value may be shown (still subject to [`secret_name`] and [`scrub`]).
    pub shown: bool,
    /// What it does: one or two sentences, also shown in the Console.
    pub what: &'static str,
    /// When it must be set (`No` when never).
    pub required: &'static str,
    /// Allowed values and format.
    pub values: &'static str,
    /// A value to copy and adapt (a path, address or name, never a real secret).
    pub example: &'static str,
    /// What happens when it is wrong: refused at start, a fall-back, or an error at use.
    pub wrong: &'static str,
    /// Settings read with it or checked against it.
    pub related: &'static [&'static str],
}

/// The fields every declaration starts from.
const BASE: Setting = Setting {
    name: "",
    group: Group::Development,
    reads: Reads::ControlPlane,
    default: None,
    unset: "",
    shown: true,
    what: "",
    required: "No",
    values: "",
    example: "",
    wrong: "",
    related: &[],
};

use Group::{
    Alerts, Database, Development, Fencing, Incus, Jobs, Networking, Observability, Replicas,
    Sectors, Serving, Sessions, SignIn, Storage, Trust,
};
use Reads::{Both, DevServer, DnsResolver, Worker};

/// Refused at start, for the integer settings of the session limits.
const STOPS: &str = "Outside the range or not a number: the control plane refuses to start.";

/// Every setting the control plane and the worker read (a test compares this with the source).
pub const SETTINGS: &[Setting] = &[
    // Database
    Setting {
        name: "DATABASE_URL",
        group: Database,
        reads: Both,
        shown: false,
        what: "The PostgreSQL database that holds Apelora's state. Both services check at start, and every 15 seconds while they run, that its schema is one they can use (ADR 0025). For `apelora-control-plane migrate`, the URL of the role that owns the database.",
        required: "Yes, except for development on loopback",
        values: "A PostgreSQL connection URL. It holds a password. On this host (a Unix socket, `localhost`, `127.0.0.1` or `::1`), any `sslmode`. On another host, `sslmode=verify-full`: TLS, with the server's certificate and name checked. For a certificate from a private CA, put that CA in `APELORA_CA_BUNDLE`, or add `sslrootcert=` and the path of the CA's PEM file, readable by the services; `sslrootcert` replaces the bundle for this connection. The standard `PGSSLMODE` and `PGSSLROOTCERT` variables count too. A database server and its standby are written as `host1:5432,host2:5432`: the service uses the one that takes changes, and starts again on the other within seconds once that one is promoted. Each server must meet the same rules.",
        example: "`postgres://apelora:PASSWORD@db.internal:5432/apelora?sslmode=verify-full&sslrootcert=/etc/apelora/db-ca.crt`",
        wrong: "Another host without `sslmode=verify-full`: the service refuses to start and says why, unless `APELORA_DATABASE_ALLOW_PLAINTEXT=1`. A certificate that is not signed by a trusted CA or does not name the host as written in the URL: the service stops at start with a TLS error. Unreachable or refused: the service stops at start with the database's error. Two servers that are not a server and its standby: the service refuses to start. Not set: the control plane runs without sign-in, every caller acts as an administrator, it listens only on loopback, and anything that needs the database answers 503. The worker logs a warning and exits.",
        related: &[
            "APELORA_DATABASE_ALLOW_PLAINTEXT",
            "APELORA_DATABASE_MIGRATE_ON_START",
            "APELORA_DATABASE_MAX_CONNECTIONS",
            "APELORA_DATABASE_STATEMENT_TIMEOUT_SECS",
            "APELORA_CA_BUNDLE",
            "APELORA_API_ADDR",
            "APELORA_MOCK_WORKER",
        ],
        ..BASE
    },
    Setting {
        name: "APELORA_DATABASE_ALLOW_PLAINTEXT",
        group: Database,
        reads: Both,
        default: Some("0"),
        what: "Lets the services reach PostgreSQL on another host without a verified certificate (`sslmode` other than `verify-full`). Every start then logs a warning. Use it only on a network you trust, while you set up TLS on the database.",
        required: "No",
        values: "`1`, `true` or `yes`; `0`, `false` or `no`.",
        example: "`1`",
        wrong: "Another value: the service refuses to start. Set when it is not needed: no effect, since a database on this host or with `verify-full` needs no exception.",
        related: &["DATABASE_URL"],
        ..BASE
    },
    Setting {
        name: "APELORA_DATABASE_MIGRATE_ON_START",
        group: Database,
        reads: Both,
        default: Some("1"),
        what: "Whether a service applies schema changes when it starts. With `0`, only `apelora-control-plane migrate`, run by the administrator as the database owner, changes the schema; a service whose database is older than it needs refuses to start and says to run it. A newer schema is refused either way, unless a later release only added to it (ADR 0025). The default `1` is deprecated and becomes `0` in the first beta: while it is not set, each start logs a warning.",
        required: "Recommended: `0`, with the services connecting as a role that cannot change the schema (ADR 0023)",
        values: "`1`, `true` or `yes`; `0`, `false` or `no`.",
        example: "`0`",
        wrong: "Another value: the service refuses to start. `1` with a role that may not change the schema: a pending schema change stops the service at start with the command to run, as with `0`.",
        related: &["DATABASE_URL", "APELORA_DATABASE_SERVICE_ROLE"],
        ..BASE
    },
    Setting {
        name: "APELORA_DATABASE_MAX_CONNECTIONS",
        group: Database,
        reads: Both,
        default: Some("10"),
        what: "The most connections one service opens to PostgreSQL at once. Each control plane and each worker has its own connections, opened when needed and closed after ten minutes unused. A request that finds them all busy waits for one to come free, for up to 10 seconds. The worker keeps one open all the time, to hear about new jobs at once. Each service opens one more to watch the database's standby, and up to four more to read with while changes wait for it.",
        values: "A whole number from `4` to `1000`. Keep the sum over every service, plus a few for backups, `apelora-control-plane migrate` and administrators, below PostgreSQL's `max_connections` (100 unless changed). More connections rarely make PostgreSQL faster: each busy connection is a process that competes for the same CPU cores and disks.",
        example: "`20`",
        wrong: "Not a whole number in that range: the service refuses to start. Too high for the server: PostgreSQL refuses connections beyond its `max_connections` (`too many connections`), and requests that needed one fail with `503 store_unavailable`. Too low: requests wait for a connection, and fail with `503 store_unavailable` after 10 seconds.",
        related: &["APELORA_DATABASE_STATEMENT_TIMEOUT_SECS", "DATABASE_URL"],
        ..BASE
    },
    Setting {
        name: "APELORA_DATABASE_STATEMENT_TIMEOUT_SECS",
        group: Database,
        reads: Both,
        default: Some("30"),
        what: "How long one database statement of a service may run before PostgreSQL cancels it (PostgreSQL's `statement_timeout`). Time spent waiting for a lock counts. Apelora's statements normally take milliseconds, so one that runs this long is stuck, and the limit gives its connection and its locks back. Schema changes are never limited: `apelora-control-plane migrate` runs them without it, and so does a service that applies them at start.",
        values: "Whole seconds from `0` to `3600`. `0` means no limit, which is not recommended: one stuck statement then holds its connection until PostgreSQL restarts, and a few of them leave none for anyone else. It replaces a `statement_timeout` given in `DATABASE_URL`.",
        example: "`60`",
        wrong: "Not a whole number in that range: the service refuses to start. Too short: statements that would have finished are cancelled. The request fails with `500 store_error`, and the log has `canceling statement due to statement timeout`. A worker's job stops at that statement and is tried again later, as after any other database error.",
        related: &["APELORA_DATABASE_MAX_CONNECTIONS", "DATABASE_URL"],
        ..BASE
    },
    Setting {
        name: "APELORA_DATABASE_SERVICE_ROLE",
        group: Database,
        what: "The PostgreSQL role the services connect as. `apelora-control-plane migrate` grants it what they need after it applies the schema changes: read and write Apelora's tables, read and append to the audit trail, and nothing that changes the schema. Read only by `migrate` (`--service-role` replaces it).",
        unset: "None: `migrate` grants nothing, and the services must connect as the database owner",
        required: "With a separate role for the services (recommended)",
        values: "An existing role name of lowercase letters, digits and `_`. Not the owner, not a superuser and not a member of the owner's role: `migrate` refuses those.",
        example: "`apelora_service`",
        wrong: "A role that does not exist, or one `migrate` refuses: `migrate` stops before changing anything and says why. Not set while the services use their own role: they refuse to start, naming the tables they cannot use.",
        related: &["APELORA_DATABASE_MIGRATE_ON_START", "DATABASE_URL"],
        ..BASE
    },
    Setting {
        name: "APELORA_DB_BACKUP_DIR",
        group: Database,
        what: "The directory where the database backup and restore-drill scripts leave their records. Administration then shows whether backups are recent and a restore was verified. Apelora only reads it.",
        unset: "None: the backup check is off",
        values: "A directory path the control plane can read. It is the scripts' `APELORA_BACKUP_DIR`.",
        example: "`/srv/apelora-backups`",
        wrong: "Not checked at start. A missing or unreadable directory shows as unreadable on Administration.",
        related: &["APELORA_RESTORE_DRILL_RECORD"],
        ..BASE
    },
    Setting {
        name: "APELORA_JOB_RETENTION_DAYS",
        group: Database,
        reads: Worker,
        default: Some("90"),
        what: "How many days finished jobs (succeeded, failed or cancelled) and their attempts are kept. Older ones are deleted in small batches every 10 minutes by the worker holding the `job-retention` lease. Queued and running jobs and the audit trail are never deleted.",
        values: "Whole days from `0` to `36500`. `0` keeps jobs for ever.",
        example: "`30`",
        wrong: "Not a whole number in that range: the worker refuses to start.",
        related: &["APELORA_DB_BACKUP_DIR"],
        ..BASE
    },
    // Incus connection
    Setting {
        name: "APELORA_INCUS_URL",
        group: Incus,
        reads: Both,
        what: "The Incus API addresses of the cluster's members, tried in the order given. Requests go to one address; when it makes no connection, or a read gets no answer, they go to the next, and the address that answers is used from then on (ADR 0029). Give at least two members, so that losing the one in use does not stop Apelora. The members' addresses from Incus's member list are tried after these (`APELORA_INCUS_MEMBER_DISCOVERY`).",
        unset: "None: the mock provider",
        required: "Yes, to run on a real cluster",
        values: "One or more `https://` URLs with a host, separated by commas. The port defaults to 8443. Every address is verified with the same trust: the members of a cluster present one cluster certificate.",
        example: "`https://10.0.0.11:8443,https://10.0.0.12:8443,https://10.0.0.13:8443`",
        wrong: "An address that is not https or has no host: the service refuses to start. Unreachable: the service starts, tries the next address, and when none answers, health, preflight and jobs report the error. An address that presents another certificate is never used.",
        related: &[
            "APELORA_INCUS_MEMBER_DISCOVERY",
            "APELORA_INCUS_CLIENT_CERT",
            "APELORA_INCUS_CLIENT_KEY",
            "APELORA_INCUS_SERVER_CERT",
            "APELORA_INCUS_TLS_SERVER_NAME",
        ],
        ..BASE
    },
    Setting {
        name: "APELORA_INCUS_MEMBER_DISCOVERY",
        group: Incus,
        reads: Both,
        default: Some("on"),
        what: "Whether the members' addresses are read from Incus's member list (`GET /1.0/cluster/members`, every 5 minutes) and tried after the ones in `APELORA_INCUS_URL` when those stop answering. The same applies to the admin identity and to every registered sector. These are the addresses the members use among themselves (`cluster.https_address`).",
        values: "`on` or `off`. Turn it off when the members' cluster addresses are on a network Apelora cannot or must not reach: then only the addresses in `APELORA_INCUS_URL` are used.",
        example: "`off`",
        wrong: "Another value: the service refuses to start. On, with cluster addresses Apelora cannot reach: harmless, but each such address costs up to 5 seconds when every configured one has failed.",
        related: &["APELORA_INCUS_URL"],
        ..BASE
    },
    Setting {
        name: "APELORA_INCUS_CLIENT_CERT",
        group: Incus,
        reads: Both,
        shown: false,
        what: "The certificate file of the restricted deploy identity.",
        required: "With `APELORA_INCUS_URL`",
        values: "Path of a PEM X.509 v3 certificate.",
        example: "`/etc/apelora/deploy.crt`",
        wrong: "Missing or unreadable: the service refuses to start. A certificate Incus does not trust, or that is not granted a project, fails at use. Preflight names the project it cannot see.",
        related: &["APELORA_INCUS_CLIENT_KEY", "APELORA_DEPLOY_PROJECTS"],
        ..BASE
    },
    Setting {
        name: "APELORA_INCUS_CLIENT_KEY",
        group: Incus,
        reads: Both,
        shown: false,
        what: "The private key file of the restricted deploy identity.",
        required: "With `APELORA_INCUS_URL`",
        values: "Path of a PEM private key that matches `APELORA_INCUS_CLIENT_CERT`.",
        example: "`/etc/apelora/deploy.key`",
        wrong: "Missing or unreadable: the service refuses to start.",
        related: &["APELORA_INCUS_CLIENT_CERT"],
        ..BASE
    },
    Setting {
        name: "APELORA_INCUS_SERVER_CERT",
        group: Incus,
        reads: Both,
        shown: false,
        what: "The Incus cluster's certificate. Apelora trusts only this certificate: it is pinned. Not used when `APELORA_INCUS_TRUST=ca`.",
        required: "With `APELORA_INCUS_URL`, unless `APELORA_INCUS_TRUST=ca`",
        values: "Path of a PEM certificate: the self-signed certificate Incus makes for itself. A certificate an authority issued cannot be pinned: use `APELORA_INCUS_TRUST=ca` for it.",
        example: "`/etc/apelora/cluster.crt`",
        wrong: "Missing or unreadable, or not valid for the expected name: the service refuses to start. Set together with `APELORA_INCUS_TRUST=ca`: the service refuses to start. A certificate other than the one Incus presents, or one an authority issued, fails every call with a TLS error.",
        related: &["APELORA_INCUS_TRUST", "APELORA_INCUS_TLS_SERVER_NAME"],
        ..BASE
    },
    Setting {
        name: "APELORA_INCUS_TLS_SERVER_NAME",
        group: Incus,
        reads: Both,
        what: "The name to expect in the Incus server certificate, when it is not the host in `APELORA_INCUS_URL`.",
        unset: "The URL's host. When pinning, `unspecified` if the pinned certificate does not cover the host",
        values: "A name the server certificate covers.",
        example: "`incus.internal`",
        wrong: "Not in the pinned certificate: the service refuses to start. Not in a certificate checked by authority (`APELORA_INCUS_TRUST=ca`): every call fails with a TLS error. When it differs from the URL's host, that host is resolved once at start and a host that does not resolve stops the start.",
        related: &[
            "APELORA_INCUS_URL",
            "APELORA_INCUS_SERVER_CERT",
            "APELORA_INCUS_TRUST",
        ],
        ..BASE
    },
    Setting {
        name: "APELORA_INCUS_TRUST",
        group: Incus,
        reads: Both,
        default: Some("pin"),
        what: "How both services check the Incus server's certificate. `pin` trusts only the certificate in `APELORA_INCUS_SERVER_CERT`. `ca` trusts a certificate that an authority in `APELORA_CA_BUNDLE` issued for the server's name, so a renewed Incus certificate needs no change in Apelora.",
        values: "`pin` or `ca`.",
        example: "`ca`",
        wrong: "Another value, `ca` without `APELORA_CA_BUNDLE`, or `ca` with `APELORA_INCUS_SERVER_CERT` also set: the service refuses to start and says which. With `ca`, a certificate no authority in the bundle issued, or one that does not cover the name, fails every call with a TLS error.",
        related: &[
            "APELORA_CA_BUNDLE",
            "APELORA_INCUS_SERVER_CERT",
            "APELORA_INCUS_TLS_SERVER_NAME",
        ],
        ..BASE
    },
    // Certificates and trust
    Setting {
        name: "APELORA_CA_BUNDLE",
        group: Trust,
        reads: Both,
        shown: false,
        what: "Certificate authorities to trust besides the system's roots, for every connection Apelora makes: the identity provider, directories, MAAS, BMCs, alert webhooks, image mirrors, traces, the object store volume exports go to, PostgreSQL when `DATABASE_URL` has no `sslrootcert`, and Incus with `APELORA_INCUS_TRUST=ca`. For PostgreSQL the bundle is added to the public roots built into Apelora, not to the system's. Read at start: after changing the file, restart both services. Certificates renewed by an authority already in it need no restart.",
        unset: "None: the system's root certificates only",
        required: "With `APELORA_INCUS_TRUST=ca`, and when your organisation's authority issued a certificate Apelora checks",
        values: "Path of a PEM file of 1 to 500 CA certificates, with no private key in it.",
        example: "`/etc/apelora/ca-bundle.pem`",
        wrong: "Set but missing or unreadable, with no certificate, with more than 500, or with a private key in it: the service refuses to start and says which. An authority missing from it: connections to the servers it issued certificates for fail with a certificate error.",
        related: &[
            "APELORA_INCUS_TRUST",
            "APELORA_MAAS_CA",
            "APELORA_EXPORT_STORE_URL",
            "DATABASE_URL",
        ],
        ..BASE
    },
    Setting {
        name: "APELORA_INCUS_ADMIN_CLIENT_CERT",
        group: Incus,
        shown: false,
        what: "The certificate file of the unrestricted admin identity. It creates join tokens, evacuates and removes members, creates environment projects and manages machines. Never give it to the worker.",
        unset: "None: cluster administration is off",
        required: "For cluster administration and tenancy",
        values: "Path of a PEM X.509 v3 certificate. Set it with `APELORA_INCUS_ADMIN_CLIENT_KEY`.",
        example: "`/etc/apelora/admin.crt`",
        wrong: "Only one of the pair set, or a file unreadable: the control plane refuses to start. Not set: those actions answer `503 cluster_admin_not_configured`.",
        related: &["APELORA_INCUS_ADMIN_CLIENT_KEY", "APELORA_INCUS_URL"],
        ..BASE
    },
    Setting {
        name: "APELORA_INCUS_ADMIN_CLIENT_KEY",
        group: Incus,
        shown: false,
        what: "The private key file of the unrestricted admin identity.",
        required: "With `APELORA_INCUS_ADMIN_CLIENT_CERT`",
        values: "Path of a PEM private key.",
        example: "`/etc/apelora/admin.key`",
        wrong: "Only one of the pair set, or a file unreadable: the control plane refuses to start.",
        related: &["APELORA_INCUS_ADMIN_CLIENT_CERT"],
        ..BASE
    },
    Setting {
        name: "APELORA_DEPLOY_PROJECTS",
        group: Incus,
        reads: Both,
        default: Some("apelora"),
        what: "The Incus projects Apelora may deploy into, besides each environment's own project. The worker reads only the first, as the default of `APELORA_PLANE_PROJECT`.",
        values: "Project names separated by commas. A name is 1 to 63 letters, digits and `-`, starting with a letter.",
        example: "`apelora,apelora-lab`",
        wrong: "An invalid name: the control plane refuses to start. A project missing in Incus or not granted to the deploy identity: preflight fails and names it. An empty value allows no project: deployments outside an environment's project are refused.",
        related: &["APELORA_INCUS_CLIENT_CERT", "APELORA_PLANE_PROJECT"],
        ..BASE
    },
    Setting {
        name: "APELORA_PLANE_PROJECT",
        group: Incus,
        reads: Both,
        unset: "The first of `APELORA_DEPLOY_PROJECTS`, or `apelora` when that is empty",
        what: "The Incus project that holds this plane's record on the home cluster: the profile `apelora-plane`, which names the Apelora plane that drives the cluster and its epoch ([ADR 0027](../adr/0027-one-plane-drives-a-cluster.md)). The worker checks it before every change it sends to Incus, and `apelora-control-plane plane advance` writes it. Set it to the same value for the worker and for the command.",
        values: "A project name the deploy identity may use: 1 to 63 letters, digits and `-`, starting with a letter.",
        example: "`apelora`",
        wrong: "An invalid name: the worker and the `plane` commands refuse to start. A project the deploy identity cannot use: the worker changes nothing on the home cluster and logs why.",
        related: &["APELORA_DEPLOY_PROJECTS", "APELORA_INCUS_CLIENT_CERT"],
        ..BASE
    },
    Setting {
        name: "APELORA_IMAGE_MIRRORS",
        group: Incus,
        reads: Both,
        what: "Image servers inside your network to use instead of public ones ([disconnected installations](DISCONNECTED.md)). The worker uses them when it creates instances. The control plane checks them in preflight.",
        unset: "None: images come from the catalog's servers",
        values: "`upstream=mirror` pairs separated by commas. Both sides are `https://` URLs without credentials. Each upstream appears once.",
        example: "`https://images.linuxcontainers.org=https://mirror.internal/images`",
        wrong: "A malformed pair, a URL that is not https, credentials in a URL or an upstream listed twice: the service refuses to start. A mirror that does not answer: preflight fails.",
        related: &["APELORA_IMAGE_SERVERS"],
        ..BASE
    },
    Setting {
        name: "APELORA_IMAGE_SERVERS",
        group: Incus,
        reads: Both,
        default: Some("any"),
        what: "Whether instances may use image servers that are not mirrors.",
        values: "`any`, or `mirrors-only`: every image must come from a mirror.",
        example: "`mirrors-only`",
        wrong: "Another value, or `mirrors-only` with no mirror: the service refuses to start. An image from a server that is not a mirror fails when the instance is created.",
        related: &["APELORA_IMAGE_MIRRORS", "APELORA_IMAGE_REGISTRIES"],
        ..BASE
    },
    Setting {
        name: "APELORA_IMAGE_REGISTRIES",
        group: Incus,
        default: Some("https://docker.io,https://ghcr.io,https://quay.io"),
        what: "The container registries in which the Studio can look up an image of your own ([ADR 0034](../adr/0034-your-own-images-are-looked-up-and-pinned.md)). The control plane asks only these and your image mirrors, and follows them to the token services and file stores they name. An organisation can keep an account for images that need a sign-in only at one of these ([ADR 0035](../adr/0035-registry-accounts-belong-to-an-organisation.md)). The list does not limit what may be deployed: `APELORA_IMAGE_SERVERS` does.",
        values: "`https://` addresses separated by commas, without credentials, or `none`. The list replaces the default one.",
        example: "`https://docker.io,https://registry.example.org`",
        wrong: "An address that is not https, or one with credentials: the control plane refuses to start. A registry that is not listed: the lookup is refused, and an image from it can be used by typing its digest.",
        related: &[
            "APELORA_IMAGE_MIRRORS",
            "APELORA_IMAGE_SERVERS",
            "APELORA_IMAGE_CHECK_HOURS",
        ],
        ..BASE
    },
    Setting {
        name: "APELORA_IMAGE_CHECK_HOURS",
        group: Incus,
        default: Some("24"),
        what: "How often the control plane asks the registries whether the tags of deployed images of your own have a newer build ([ADR 0034](../adr/0034-your-own-images-are-looked-up-and-pinned.md)). It only tells, on the application and as an alert. It asks the registries in `APELORA_IMAGE_REGISTRIES` and your image mirrors, with the organisation's account when there is one.",
        values: "Hours, 1 to 720. `0` turns the check off.",
        example: "`168`",
        wrong: "Another value: the control plane refuses to start.",
        related: &["APELORA_IMAGE_REGISTRIES"],
        ..BASE
    },
    // Serving the API
    Setting {
        name: "APELORA_API_ADDR",
        group: Serving,
        default: Some("127.0.0.1:8080"),
        what: "The address and port the API listens on.",
        values: "`IP:port`, or `[IPv6]:port`. Host names are refused.",
        example: "`0.0.0.0:8443`",
        wrong: "Unreadable: the control plane refuses to start (`AddrParseError`). A port in use: it stops when it binds. Not loopback without TLS or a proxy, or without a database: it refuses to start and says which is missing.",
        related: &["APELORA_TLS_CERT", "APELORA_BEHIND_PROXY", "DATABASE_URL"],
        ..BASE
    },
    Setting {
        name: "APELORA_TLS_CERT",
        group: Serving,
        shown: false,
        what: "The certificate chain the API serves HTTPS with. With TLS, the API also sends HSTS. When the file changes, or on `SIGHUP`, the control plane loads the new certificate without a restart: new connections get it, open ones carry on.",
        unset: "None: plain HTTP",
        required: "On an address other than loopback, unless behind a proxy",
        values: "Path of a PEM certificate chain. Set it with `APELORA_TLS_KEY`.",
        example: "`/etc/apelora/tls/api.crt`",
        wrong: "Only one of the pair set, a file unreadable, no certificate in it, or a key that does not match: the control plane refuses to start and says which. A new certificate that is unreadable, does not match the key, has expired or is not yet valid: the control plane keeps serving the old one, logs an error, records a failed `tls.certificate.reload` in the audit trail and shows it under Administration → System.",
        related: &[
            "APELORA_TLS_KEY",
            "APELORA_BEHIND_PROXY",
            "APELORA_API_ADDR",
        ],
        ..BASE
    },
    Setting {
        name: "APELORA_TLS_KEY",
        group: Serving,
        shown: false,
        what: "The private key of `APELORA_TLS_CERT`.",
        required: "With `APELORA_TLS_CERT`",
        values: "Path of a PEM private key. When renewing, replace the key before or together with the certificate: a pair that does not match is not loaded until it does.",
        example: "`/etc/apelora/tls/api.key`",
        wrong: "Only one of the pair set, unreadable, or not matching the certificate: the control plane refuses to start.",
        related: &["APELORA_TLS_CERT"],
        ..BASE
    },
    Setting {
        name: "APELORA_BEHIND_PROXY",
        group: Serving,
        default: Some("0"),
        what: "Says that a proxy in front terminates TLS, so the API may serve plain HTTP on an address other than loopback. Ignored when the API has TLS of its own.",
        required: "On an address other than loopback, without TLS",
        values: "`1`, `true` or `yes`; `0`, `false` or `no`.",
        example: "`1`",
        wrong: "Another value: the control plane refuses to start. Set without `APELORA_TRUSTED_PROXIES`: a warning, and every client shares the proxy's rate limits.",
        related: &["APELORA_TRUSTED_PROXIES", "APELORA_TLS_CERT"],
        ..BASE
    },
    Setting {
        name: "APELORA_TRUSTED_PROXIES",
        group: Serving,
        what: "The proxies whose `X-Forwarded-For` header is believed. The client address found there is used for rate limits, sign-in throttling and the audit of sessions.",
        unset: "This host itself (`127.0.0.0/8`, `::1`), where the web server usually runs. A list replaces it",
        values: "Addresses or CIDR ranges, IPv4 or IPv6, separated by commas. Empty: no proxy is believed.",
        example: "`10.0.0.5,10.0.1.0/24`",
        wrong: "An entry that is not an address or range: the control plane refuses to start.",
        related: &["APELORA_BEHIND_PROXY"],
        ..BASE
    },
    Setting {
        name: "APELORA_INVENTORY_CACHE_SECS",
        group: Serving,
        default: Some("2"),
        what: "How many seconds pages may show the same reading of what the cluster runs (ADR 0041). Every open page asks every few seconds, and the answer is the same for everyone, so one reading from Incus serves all who ask at about the same time. What the servers have left (processors, memory, storage) is kept for 10 seconds. Plans, deployments and every check before a change always ask Incus itself.",
        values: "Whole seconds from `0` to `60`. `0` keeps nothing: every page reads Incus, which a cluster with many instances answers in seconds.",
        example: "`5`",
        wrong: "Not a whole number in that range: the control plane refuses to start. Higher: less work for Incus, and pages are up to that much behind, except that an application's own page always shows its finished jobs.",
        related: &["APELORA_CACHE_URL"],
        ..BASE
    },
    Setting {
        name: "APELORA_CACHE_URL",
        group: Serving,
        shown: false,
        what: "A Redis or Valkey server through which several control planes share those readings, so that one of them asks Incus and the others get its answer (ADR 0041). It holds only copies, for seconds. When it is away, each control plane asks Incus for itself. One control plane does not need it.",
        unset: "None: each control plane keeps its own readings in memory",
        values: "`rediss://USER:PASSWORD@host:6379/0`: TLS, with the server's certificate checked against the system's authorities and `APELORA_CA_BUNDLE`. On this host (`localhost`, `127.0.0.1` or `::1`) also `redis://`. It can hold a password. The user needs the commands `GET`, `PTTL`, `SET` and `DEL` on keys that begin with `apelora:`. Give the server a memory limit and the `allkeys-lru` policy, and no persistence: what is lost is read again.",
        example: "`rediss://apelora:PASSWORD@cache.internal:6379/0`",
        wrong: "Not such a URL, or `redis://` to another host: the control plane refuses to start. A server that does not answer or refuses the password: a warning in the log, `apelora_cache_shared_failures` goes up, and pages read Incus as without it. It is tried again every 5 seconds.",
        related: &["APELORA_INVENTORY_CACHE_SECS", "APELORA_CA_BUNDLE"],
        ..BASE
    },
    Setting {
        name: "APELORA_RATE_LIMIT_PUBLIC_PER_MIN",
        group: Serving,
        default: Some("120"),
        what: "Requests per minute, per client address, to public paths: health, sign-in, the OpenAPI document and session connections. With a database, also every request without a token. Each control plane process counts its own.",
        values: "A whole number from 0 to 1000000. `0` turns this limit off.",
        example: "`300`",
        wrong: "Outside the range or not a number: the control plane refuses to start.",
        related: &["APELORA_RATE_LIMIT_PUBLIC_BURST", "APELORA_TRUSTED_PROXIES"],
        ..BASE
    },
    Setting {
        name: "APELORA_RATE_LIMIT_PUBLIC_BURST",
        group: Serving,
        default: Some("60"),
        what: "Public requests one client address may make at once, before the per-minute rate applies.",
        values: "A whole number from 0 to 1000000. `0` turns this limit off.",
        example: "`100`",
        wrong: "Outside the range or not a number: the control plane refuses to start.",
        related: &["APELORA_RATE_LIMIT_PUBLIC_PER_MIN"],
        ..BASE
    },
    Setting {
        name: "APELORA_RATE_LIMIT_FAILED_AUTH_PER_MIN",
        group: Serving,
        default: Some("10"),
        what: "Refused tokens per minute, per client address. Past the limit, every request with a token from that address gets 429 before its token is checked. Counted over all control plane processes.",
        values: "A whole number from 0 to 1000000. `0` turns this limit off.",
        example: "`20`",
        wrong: "Outside the range or not a number: the control plane refuses to start.",
        related: &["APELORA_RATE_LIMIT_FAILED_AUTH_BURST"],
        ..BASE
    },
    Setting {
        name: "APELORA_RATE_LIMIT_FAILED_AUTH_BURST",
        group: Serving,
        default: Some("20"),
        what: "Refused tokens one client address may send at once, before the per-minute rate applies.",
        values: "A whole number from 0 to 1000000. `0` turns this limit off.",
        example: "`40`",
        wrong: "Outside the range or not a number: the control plane refuses to start.",
        related: &["APELORA_RATE_LIMIT_FAILED_AUTH_PER_MIN"],
        ..BASE
    },
    Setting {
        name: "APELORA_RATE_LIMIT_WRITES_PER_MIN",
        group: Serving,
        default: Some("600"),
        what: "Changes per minute, per caller: every request other than GET, HEAD and OPTIONS. Each control plane process counts its own.",
        values: "A whole number from 0 to 1000000. `0` turns this limit off.",
        example: "`1200`",
        wrong: "Outside the range or not a number: the control plane refuses to start.",
        related: &["APELORA_RATE_LIMIT_WRITES_BURST"],
        ..BASE
    },
    Setting {
        name: "APELORA_RATE_LIMIT_WRITES_BURST",
        group: Serving,
        default: Some("200"),
        what: "Changes one caller may make at once, before the per-minute rate applies.",
        values: "A whole number from 0 to 1000000. `0` turns this limit off.",
        example: "`400`",
        wrong: "Outside the range or not a number: the control plane refuses to start.",
        related: &["APELORA_RATE_LIMIT_WRITES_PER_MIN"],
        ..BASE
    },
    Setting {
        name: "APELORA_RATE_LIMIT_MAX_CLIENTS",
        group: Serving,
        default: Some("10000"),
        what: "How many clients each limit keeps track of. When it is full, clients with an unused allowance are forgotten first, then the least recent.",
        values: "A whole number from 1 to 10000000.",
        example: "`50000`",
        wrong: "Outside the range or not a number: the control plane refuses to start.",
        related: &["APELORA_RATE_LIMIT_PUBLIC_PER_MIN"],
        ..BASE
    },
    // Sign-in
    Setting {
        name: "APELORA_OIDC_ISSUER",
        group: SignIn,
        what: "The identity provider whose tokens the API accepts. It must equal the tokens' `iss` exactly: a trailing `/` matters.",
        unset: "None: no provider from the environment",
        required: "For sign-in through a provider set by the environment",
        values: "The provider's issuer URL. With `APELORA_OIDC_CLIENT_ID`, it must be `https://`.",
        example: "`https://id.example.test/realms/apelora`",
        wrong: "Without `APELORA_OIDC_AUDIENCE` or `APELORA_OIDC_JWKS_URL`, or not https for browser sign-in: the control plane refuses to start. A different issuer: it starts, and every token is refused as issued by a different provider.",
        related: &[
            "APELORA_OIDC_AUDIENCE",
            "APELORA_OIDC_JWKS_URL",
            "APELORA_OIDC_CLIENT_ID",
        ],
        ..BASE
    },
    Setting {
        name: "APELORA_OIDC_AUDIENCE",
        group: SignIn,
        what: "The names this API has at the provider. A token's `aud` must contain one of them.",
        required: "With `APELORA_OIDC_ISSUER`",
        values: "Names separated by commas. Exact and case-sensitive.",
        example: "`apelora-api`",
        wrong: "Missing with the issuer: the control plane refuses to start. Wrong: every token is refused as not meant for this API.",
        related: &["APELORA_OIDC_ISSUER", "APELORA_OIDC_AUTHORIZED_PARTIES"],
        ..BASE
    },
    Setting {
        name: "APELORA_OIDC_JWKS_URL",
        group: SignIn,
        what: "Where the provider publishes the keys that sign its tokens. Apelora reads them at the first token and again when a new key appears, at most once a minute.",
        required: "With `APELORA_OIDC_ISSUER`",
        values: "An `https://` URL. `http://` only to localhost.",
        example: "`https://id.example.test/realms/apelora/protocol/openid-connect/certs`",
        wrong: "Missing with the issuer, or not https: the control plane refuses to start. Unreachable: it starts, and every token is refused until the keys can be read.",
        related: &["APELORA_OIDC_ISSUER"],
        ..BASE
    },
    Setting {
        name: "APELORA_OIDC_CLIENT_ID",
        group: SignIn,
        what: "The provider's public client for the Studio and the Console. With it, the sign-in page shows a button for this provider. It has no secret.",
        unset: "None: tokens are accepted, but there is no sign-in button",
        required: "For a sign-in button",
        values: "The client id registered at the provider.",
        example: "`apelora-console`",
        wrong: "Without the issuer, audience and key set, or with an issuer that is not https: the control plane refuses to start. A wrong id fails at the provider when someone signs in.",
        related: &[
            "APELORA_OIDC_ISSUER",
            "APELORA_OIDC_SCOPES",
            "APELORA_OIDC_LABEL",
        ],
        ..BASE
    },
    Setting {
        name: "APELORA_OIDC_SCOPES",
        group: SignIn,
        default: Some("openid profile email"),
        what: "The scopes the sign-in page asks the provider for. Read only with `APELORA_OIDC_CLIENT_ID`.",
        values: "Scopes separated by spaces, including `openid`.",
        example: "`openid profile email groups`",
        wrong: "Without `openid`, empty, or separated by commas: the control plane refuses to start.",
        related: &["APELORA_OIDC_CLIENT_ID"],
        ..BASE
    },
    Setting {
        name: "APELORA_OIDC_LABEL",
        group: SignIn,
        default: Some("your organization"),
        what: "The provider's name on the sign-in button and in the Console. Read only with `APELORA_OIDC_CLIENT_ID`.",
        values: "Any text.",
        example: "`Example Corp`",
        wrong: "Nothing is checked.",
        related: &["APELORA_OIDC_CLIENT_ID"],
        ..BASE
    },
    Setting {
        name: "APELORA_OIDC_GROUPS_CLAIM",
        group: SignIn,
        default: Some("groups"),
        what: "The token claim that holds the person's groups. Group mappings in the Console turn them into roles.",
        values: "A claim name. The claim must be a list of names.",
        example: "`roles`",
        wrong: "A claim the token does not have: the person signs in with no groups, so no group roles.",
        related: &["APELORA_OIDC_USERNAME_CLAIM"],
        ..BASE
    },
    Setting {
        name: "APELORA_OIDC_USERNAME_CLAIM",
        group: SignIn,
        default: Some("preferred_username"),
        what: "The token claim that holds the person's user name.",
        values: "A claim name. The claim must be text of at most 255 characters.",
        example: "`email`",
        wrong: "A claim the token does not have: the person signs in without a user name.",
        related: &["APELORA_OIDC_GROUPS_CLAIM"],
        ..BASE
    },
    Setting {
        name: "APELORA_OIDC_MFA_AMR",
        group: SignIn,
        default: Some("mfa,otp,hwk"),
        what: "Values of the token's `amr` claim that prove multi-factor sign-in. One match is enough. Role assignments that require multi-factor count only then.",
        values: "Values separated by commas. A value replaces the whole default list.",
        example: "`mfa,hwk,swk`",
        wrong: "Values the provider never sends: people who did use multi-factor are treated as if they did not.",
        related: &["APELORA_OIDC_MFA_ACR"],
        ..BASE
    },
    Setting {
        name: "APELORA_OIDC_MFA_ACR",
        group: SignIn,
        what: "Values of the token's `acr` claim that also prove multi-factor sign-in, in addition to `APELORA_OIDC_MFA_AMR`.",
        unset: "None: `acr` is not used",
        values: "Values separated by commas, matched exactly.",
        example: "`gold`",
        wrong: "A value the provider never sends: it never matches.",
        related: &["APELORA_OIDC_MFA_AMR"],
        ..BASE
    },
    Setting {
        name: "APELORA_OIDC_AUTHORIZED_PARTIES",
        group: SignIn,
        what: "The clients a token must have been issued to (its `azp` claim).",
        unset: "None: `azp` is not checked",
        values: "Client ids separated by commas, matched exactly.",
        example: "`apelora-console,apelora-cli`",
        wrong: "A token without `azp`, or from a client not listed, is refused.",
        related: &["APELORA_OIDC_CLIENT_ID", "APELORA_OIDC_AUDIENCE"],
        ..BASE
    },
    Setting {
        name: "APELORA_LEGACY_TOKENS",
        group: SignIn,
        default: Some("enabled"),
        what: "Whether the old platform-wide API tokens (`apl_`) are accepted. Personal and service tokens are not affected. The Console has the same switch, and a token must pass both.",
        values: "`disabled`, `off`, `false` or `0` refuse them; `enabled`, `on`, `true` or `1` accept them. Lower case.",
        example: "`disabled`",
        wrong: "Another value, such as `Disabled`: the control plane refuses to start and names the values it accepts. Turned off here, the Console cannot turn them back on.",
        related: &["APELORA_OIDC_ISSUER"],
        ..BASE
    },
    // Networking
    Setting {
        name: "APELORA_NETWORK_UPLINK",
        group: Networking,
        what: "The Incus network that each application's own OVN network connects through.",
        unset: "None: applications share their project's network, and connections are not enforced",
        required: "With `APELORA_SERVICE_ADDRESSES`, and to enforce connections",
        values: "An Incus network name: 1 to 63 letters, digits and `-`, starting with a letter.",
        example: "`UPLINK`",
        wrong: "An invalid name: the control plane refuses to start. A network missing in Incus: Administration → Networks warns, and deployments fail in Incus. After a change, an Incus project that Apelora did not create may not use the new network until you allow it: `409 network_not_allowed`.",
        related: &["APELORA_SERVICE_ADDRESSES"],
        ..BASE
    },
    Setting {
        name: "APELORA_SERVICE_ADDRESSES",
        group: Networking,
        what: "The address ranges Apelora gives service addresses from. They must be routed to the uplink.",
        unset: "None: modules get no service addresses, and nothing is published",
        values: "Ranges separated by commas: IPv4 from /16 to /30, or IPv6 from /112 to /126, with no host bits set.",
        example: "`198.18.100.0/24`",
        wrong: "A range outside those sizes, with host bits set, or without `APELORA_NETWORK_UPLINK`: the control plane refuses to start. Not routed: Administration → Networks warns. All addresses taken: `409 service_range_exhausted`.",
        related: &["APELORA_NETWORK_UPLINK"],
        ..BASE
    },
    Setting {
        name: "APELORA_DNS_BINARY",
        group: Networking,
        reads: Worker,
        what: "The `apelora-dns` program the worker copies into an application's resolver module.",
        unset: "`apelora-dns` next to the worker program",
        values: "Path of a Linux executable built for the cluster.",
        example: "`/usr/local/lib/apelora/apelora-dns`",
        wrong: "Not checked at start. Missing, or not a Linux executable: the network job of an application with a resolver fails and is retried.",
        related: &["APELORA_DNS_RECORDS_FILE"],
        ..BASE
    },
    // Storage and backups
    Setting {
        name: "APELORA_VOLUME_POOL",
        group: Storage,
        what: "The Incus storage pool behind the `data-local` volume class. It also holds root disks of environment projects when Incus's default profile has none.",
        unset: "None: designs with volumes cannot be deployed",
        required: "For designs with `data-local` volumes",
        values: "A pool name: 1 to 63 letters, digits and `-`, starting with a letter.",
        example: "`local`",
        wrong: "An invalid name: the control plane refuses to start. A pool missing in Incus: preflight fails, and deployments with volumes are refused.",
        related: &["APELORA_SHARED_POOL", "APELORA_BACKUP_POOL"],
        ..BASE
    },
    Setting {
        name: "APELORA_SHARED_POOL",
        group: Storage,
        what: "The shared storage pool behind the `data-replicated` volume class. A module on it can restart on another server after its server fails and is fenced.",
        unset: "None: designs with replicated volumes cannot be deployed",
        required: "For designs with `data-replicated` volumes",
        values: "A pool name whose driver all servers share: `lvmcluster` or `ceph`.",
        example: "`shared`",
        wrong: "An invalid name: the control plane refuses to start. A missing pool, or one that is not shared: deployments with replicated volumes are refused and say why.",
        related: &["APELORA_FENCE_PROBE", "APELORA_VOLUME_POOL"],
        ..BASE
    },
    Setting {
        name: "APELORA_BACKUP_POOL",
        group: Storage,
        reads: Both,
        what: "The storage pool that volume backups are copied to. The control plane uses it for backups people start and before a restore. The worker uses it for scheduled backups.",
        unset: "None: no backups",
        required: "For volume backups and restores",
        values: "A pool name: 1 to 63 letters, digits and `-`, starting with a letter. Use the same value for both services.",
        example: "`backup`",
        wrong: "An invalid name: the service refuses to start. A missing pool: each backup fails with Incus's error. Not set: backups answer `409 backup_pool_missing`, and scheduled ones are recorded as not configured.",
        related: &["APELORA_VOLUME_POOL"],
        ..BASE
    },
    Setting {
        name: "APELORA_SECRET_KEY_FILE",
        group: Storage,
        reads: Both,
        shown: false,
        what: "The key file that applications' secrets and the accounts of organisations at registries ([ADR 0035](../adr/0035-registry-accounts-belong-to-an-organisation.md)) are encrypted with before they go into the database ([ADR 0033](../adr/0033-application-secrets-are-sealed-and-arrive-as-files.md)). The control plane encrypts with the first key. The worker opens a secret to write it into an instance. Both open an account to ask its registry for an image. Without the file every stored secret is lost, so back it up apart from the database.",
        unset: "None: no secret can be set, and a design that needs one is refused",
        required: "For secrets of applications and accounts at registries, on the control plane and every worker",
        values: "An absolute path to a file with one key of 32 bytes in base64 on each line, the newest first; `#` comments and blank lines are ignored. Users outside the file's owner and group must have no access to it. Use the same file for both services.",
        example: "`/etc/apelora/secret.key`",
        wrong: "Missing, not a key file, or open to every user of the host: the service refuses to start and never prints a key. A file without the key a secret was encrypted with: the deployment that needs the secret fails and names the key's id.",
        related: &["APELORA_DB_BACKUP_DIR"],
        ..BASE
    },
    Setting {
        name: "APELORA_EXPORT_DIR",
        group: Storage,
        reads: Both,
        what: "The directory volume backups are exported to, encrypted, usually a mount of the organisation's storage ([ADR 0028](../adr/0028-volume-exports-leave-the-cluster-encrypted.md)). The worker writes the files; the control plane only offers the export when it is set. The directory must hold a file named `.apelora-export-target`, so an unmounted share is never written to.",
        unset: "None: backups cannot be exported",
        required: "For volume exports, on the control plane and every worker",
        values: "An absolute path the worker's user can write. Use the same value for both services.",
        example: "`/srv/apelora-exports`",
        wrong: "Not absolute, or set together with `APELORA_EXPORT_STORE_URL`: the service refuses to start. Set on the worker without `APELORA_EXPORT_AGE_RECIPIENTS`, or without the `age` program: the worker refuses to start. No marker file, or not writable: each export fails and says why.",
        related: &[
            "APELORA_EXPORT_AGE_RECIPIENTS",
            "APELORA_EXPORT_KEEP",
            "APELORA_EXPORT_STORE_URL",
            "APELORA_BACKUP_POOL",
        ],
        ..BASE
    },
    Setting {
        name: "APELORA_EXPORT_AGE_RECIPIENTS",
        group: Storage,
        reads: Worker,
        what: "A file of the public age keys (`age1...`, one per line) every export is encrypted to. The private keys stay with the organisation; Apelora never holds them and cannot read an export.",
        unset: "None: exports are off",
        required: "When `APELORA_EXPORT_DIR` or `APELORA_EXPORT_STORE_URL` is set",
        values: "An absolute path to a file with one `age1...` public key per line; `#` comments and blank lines are ignored.",
        example: "`/etc/apelora/export-recipients.txt`",
        wrong: "Missing, empty, a line that is not a public key, or a private key in the file: the worker refuses to start, without printing the file.",
        related: &["APELORA_EXPORT_DIR"],
        ..BASE
    },
    Setting {
        name: "APELORA_EXPORT_KEEP",
        group: Storage,
        reads: Worker,
        default: Some("0"),
        what: "How many exports of each volume stay in the export directory. After an export, the oldest beyond this number are deleted; only files Apelora recorded are touched. `0` keeps every export. Not used with an object store, where `APELORA_EXPORT_RETAIN_DAYS` keeps them.",
        values: "A whole number from 0 to 10000.",
        example: "`14`",
        wrong: "Not a number or out of range, or above 0 with an object store: the worker refuses to start.",
        related: &["APELORA_EXPORT_DIR"],
        ..BASE
    },
    Setting {
        name: "APELORA_EXPORT_SCHEDULED",
        group: Storage,
        reads: Worker,
        default: Some("0"),
        what: "Export every scheduled backup as soon as it is taken, so the organisation's storage holds a copy of each.",
        values: "`1` (on) or `0` (off).",
        example: "`1`",
        wrong: "Any other value: the worker refuses to start.",
        related: &["APELORA_EXPORT_DIR"],
        ..BASE
    },
    Setting {
        name: "APELORA_EXPORT_STORE_URL",
        group: Storage,
        reads: Both,
        what: "The address of an S3-compatible object store that volume backups are exported to, encrypted and write-once, instead of a directory ([ADR 0028](../adr/0028-volume-exports-leave-the-cluster-encrypted.md), amendment 1). The worker uploads each export itself; Incus never sees the store. The control plane only offers exports when it is set.",
        unset: "None: exports go to `APELORA_EXPORT_DIR`, or are off",
        required: "For exports to an object store, on the control plane and every worker",
        values: "`https://host[:port]`, without a path: requests name the bucket in the path. `http://` only to a loopback address (a gateway on the same host). The store's certificate must name that host and come from one of the system's authorities or from one in `APELORA_CA_BUNDLE` (your organisation's own authority: [ADR 0028](../adr/0028-volume-exports-leave-the-cluster-encrypted.md), amendment 2).",
        example: "`https://objects.example.org`",
        wrong: "Not https to another host, with a path or a user, or set together with `APELORA_EXPORT_DIR`: the service refuses to start. The bucket has no object lock: the worker refuses to start. The store cannot be reached, or its certificate is refused: the worker logs it at start, and each export fails and says why. A certificate from an authority the worker does not trust names `APELORA_CA_BUNDLE`; one that does not name the host says so.",
        related: &[
            "APELORA_CA_BUNDLE",
            "APELORA_EXPORT_STORE_BUCKET",
            "APELORA_EXPORT_RETAIN_DAYS",
            "APELORA_EXPORT_AGE_RECIPIENTS",
        ],
        ..BASE
    },
    Setting {
        name: "APELORA_EXPORT_STORE_BUCKET",
        group: Storage,
        reads: Worker,
        what: "The bucket exports are written to. It must have object lock on: each export is retained in compliance mode, so nobody, Apelora included, can delete or change it before its retention ends.",
        required: "With `APELORA_EXPORT_STORE_URL`",
        values: "A bucket name: 3 to 63 lowercase letters, digits, dots and hyphens. Create it with object lock enabled.",
        example: "`apelora-exports`",
        wrong: "Missing or not a bucket name: the worker refuses to start. A bucket without object lock: the worker refuses to start, and an export fails without writing anything.",
        related: &["APELORA_EXPORT_STORE_URL"],
        ..BASE
    },
    Setting {
        name: "APELORA_EXPORT_STORE_REGION",
        group: Storage,
        reads: Worker,
        default: Some("us-east-1"),
        what: "The region the worker signs its requests to the object store for. Most stores on premises accept the default.",
        values: "Lowercase letters, digits and hyphens.",
        example: "`eu-central-1`",
        wrong: "Not a region name: the worker refuses to start. A region the store does not expect: each request is refused and the export says why.",
        related: &["APELORA_EXPORT_STORE_URL"],
        ..BASE
    },
    Setting {
        name: "APELORA_EXPORT_STORE_ACCESS_KEY_FILE",
        group: Storage,
        reads: Worker,
        shown: false,
        what: "A file holding the access key id of the object store account Apelora writes with. Give that account the right to write objects in the bucket and read them back, nothing else. Read for each export, so a replaced file is used by the next one.",
        required: "With `APELORA_EXPORT_STORE_URL`",
        values: "An absolute path to a file with the key id on one line, readable by the worker only (mode `0600`, or `0640` with the worker's group).",
        example: "`/etc/apelora/export-store-access-key`",
        wrong: "Missing, readable by every user, empty or more than one word: each export fails and names the setting and the file, never its contents.",
        related: &["APELORA_EXPORT_STORE_SECRET_KEY_FILE"],
        ..BASE
    },
    Setting {
        name: "APELORA_EXPORT_STORE_SECRET_KEY_FILE",
        group: Storage,
        reads: Worker,
        shown: false,
        what: "A file holding the secret access key of the same account. It never leaves the worker: requests are signed with it, it is not sent, logged or shown.",
        required: "With `APELORA_EXPORT_STORE_URL`",
        values: "An absolute path to a file with the secret on one line, readable by the worker only (mode `0600`, or `0640` with the worker's group).",
        example: "`/etc/apelora/export-store-secret-key`",
        wrong: "Missing, readable by every user, empty or more than one word: each export fails and names the setting and the file, never its contents.",
        related: &["APELORA_EXPORT_STORE_ACCESS_KEY_FILE"],
        ..BASE
    },
    Setting {
        name: "APELORA_EXPORT_RETAIN_DAYS",
        group: Storage,
        reads: Both,
        what: "How many days each export in the object store is retained write-once (compliance mode). Until then the store refuses to delete it or change it, also to Apelora and to the store's administrators. Apelora deletes nothing in the bucket; a lifecycle rule of the bucket removes exports after their retention.",
        required: "With `APELORA_EXPORT_STORE_URL`",
        values: "A whole number of days from 1 to 36500. Use the same value for both services.",
        example: "`90`",
        wrong: "Missing or out of range: the service refuses to start. Set without `APELORA_EXPORT_STORE_URL`: the worker refuses to start.",
        related: &["APELORA_EXPORT_STORE_URL", "APELORA_EXPORT_KEEP"],
        ..BASE
    },
    Setting {
        name: "APELORA_IMPORT_DIR",
        group: Storage,
        reads: Worker,
        what: "The directory the worker reads decrypted exports from when someone imports one. A person who holds the private key decrypts the export and puts the archive here; the worker checks it against the recorded SHA-256, imports it and deletes it.",
        unset: "None: exports cannot be imported",
        required: "For importing exports",
        values: "An absolute path to a directory only the worker's user can write (mode 0700). An archive is taken only with mode 0600 and one link, owned by that user.",
        example: "`/srv/apelora-imports`",
        wrong: "Not absolute: the worker refuses to start. A missing file, a different checksum, or a file or directory others could change: the import fails and says why.",
        related: &["APELORA_EXPORT_DIR", "APELORA_BACKUP_POOL"],
        ..BASE
    },
    // Jobs
    Setting {
        name: "APELORA_WORKER_JOBS",
        group: Jobs,
        reads: Worker,
        default: Some("4"),
        what: "How many jobs this worker runs at once. Ordinary jobs use all but the last free slot, which is kept for recovery jobs. Running jobs share the worker's database connections (`APELORA_DATABASE_MAX_CONNECTIONS`); each holds one only while it reads or writes, not while Incus works, so the default 10 connections serve 16 slots.",
        values: "A whole number from `1` to `16`. With `1`, the worker runs one job at a time and keeps no slot for recovery.",
        example: "`8`",
        wrong: "Not a whole number in that range: the worker refuses to start.",
        related: &[
            "APELORA_WORKER_SECTOR_JOBS",
            "APELORA_WORKER_KIND_JOBS",
            "APELORA_DATABASE_MAX_CONNECTIONS",
        ],
        ..BASE
    },
    Setting {
        name: "APELORA_WORKER_SECTOR_JOBS",
        group: Jobs,
        reads: Worker,
        unset: "Half of `APELORA_WORKER_JOBS`, rounded down, and at least 1: `2` with the default 4 slots",
        what: "How many jobs this worker runs at once in any one registered sector before it leaves that sector's ordinary jobs queued ([another Incus cluster as a sector](../guides/sectors.md)). A sector that is slow or out of reach then holds only these slots, and the others keep serving the home sector and the other sectors. Jobs of the home sector are limited by the slots only.",
        values: "A whole number from `1` to `APELORA_WORKER_JOBS`.",
        example: "`3`",
        wrong: "Not a whole number in that range: the worker refuses to start.",
        related: &["APELORA_WORKER_JOBS"],
        ..BASE
    },
    Setting {
        name: "APELORA_WORKER_KIND_JOBS",
        group: Jobs,
        reads: Worker,
        unset: "`instance.packages=2,instance.move=1,volume.backup=1,volume.restore=1,volume.export=1,volume.import=1`",
        what: "How many ordinary jobs of a kind this worker runs at once. Moves, backups, restores, exports and imports copy whole instances or volumes, so by default one of each runs at a time. Installing packages waits for a distribution's servers, so two of those run at a time. A kind you name replaces its default; the kinds you do not name keep theirs.",
        values: "A comma-separated list of `kind=number`. The kind is one the worker runs: `application.operation`, `instance.create`, `instance.start`, `instance.stop`, `instance.restart`, `instance.delete`, `instance.rebuild`, `instance.resize`, `instance.packages`, `instance.move`, `volume.backup`, `volume.restore`, `volume.export`, `volume.import`, `network.sync` or `network.resync`. The number is from `1` to `APELORA_WORKER_JOBS`. `instance.recover` cannot be limited.",
        example: "`volume.backup=2,instance.move=2`",
        wrong: "Not in that form, an unknown kind, `instance.recover`, or a number out of range: the worker refuses to start.",
        related: &["APELORA_WORKER_JOBS"],
        ..BASE
    },
    // Replicas, health and updates
    Setting {
        name: "APELORA_WORKER_ID",
        group: Replicas,
        reads: Worker,
        what: "This worker's name in heartbeats, leases and the Health page. Give each worker its own.",
        unset: "`worker-<process id>`",
        values: "Any text.",
        example: "`worker-db1`",
        wrong: "Two workers with the same name share one heartbeat, and the leases cannot tell them apart.",
        related: &[],
        ..BASE
    },
    Setting {
        name: "APELORA_SUPERVISE_SECS",
        group: Replicas,
        reads: Worker,
        default: Some("30"),
        what: "Seconds between two passes of the replica supervisor. Health is checked once per pass.",
        values: "Whole seconds. `0` turns the supervisor off: no health restarts, no replacement, no fencing.",
        example: "`15`",
        wrong: "Not a whole number: `30`, without a message.",
        related: &[
            "APELORA_RECOVER_AFTER_SECS",
            "APELORA_HEALTH_FAIL_AFTER_SECS",
        ],
        ..BASE
    },
    Setting {
        name: "APELORA_RECOVER_AFTER_SECS",
        group: Replicas,
        reads: Worker,
        default: Some("120"),
        what: "How long a server must be offline before the stateless replicas on it are replaced elsewhere. A new supervising worker starts counting again.",
        values: "Whole seconds.",
        example: "`300`",
        wrong: "Not a whole number: `120`, without a message.",
        related: &["APELORA_SUPERVISE_SECS", "APELORA_BMC_FENCE_AFTER_SECS"],
        ..BASE
    },
    Setting {
        name: "APELORA_REBALANCE",
        group: Replicas,
        reads: Worker,
        what: "Moves a stateless replica that shares a server with another replica of its module, one move per pass.",
        unset: "None: off",
        values: "`1` turns it on. Anything else leaves it off.",
        example: "`1`",
        wrong: "Another value, such as `true`: off, without a message.",
        related: &["APELORA_SUPERVISE_SECS"],
        ..BASE
    },
    Setting {
        name: "APELORA_PROBE_UID",
        group: Replicas,
        reads: Worker,
        default: Some("65534"),
        what: "The user a module's readiness command runs as inside its instances. The default is `nobody`, not root.",
        values: "A user id.",
        example: "`1000`",
        wrong: "Not a number: `65534`, without a message. `0` runs it as root, with a warning.",
        related: &["APELORA_HEALTH_FAIL_AFTER_SECS"],
        ..BASE
    },
    Setting {
        name: "APELORA_HEALTH_FAIL_AFTER_SECS",
        group: Replicas,
        reads: Worker,
        default: Some("20"),
        what: "How long a replica's checks must fail before it counts as unhealthy.",
        values: "Seconds, 0 or more. Fractions are allowed.",
        example: "`40`",
        wrong: "Negative or not a number: `20`, without a message.",
        related: &[
            "APELORA_HEALTH_RESTART_AFTER_SECS",
            "APELORA_SUPERVISE_SECS",
        ],
        ..BASE
    },
    Setting {
        name: "APELORA_HEALTH_RESTART_AFTER_SECS",
        group: Replicas,
        reads: Worker,
        default: Some("60"),
        what: "How long a stateless replica stays unhealthy before it is restarted. It counts from the moment it became unhealthy.",
        values: "Seconds, 0 or more. Fractions are allowed.",
        example: "`120`",
        wrong: "Negative or not a number: `60`, without a message.",
        related: &["APELORA_HEALTH_FAIL_AFTER_SECS"],
        ..BASE
    },
    Setting {
        name: "APELORA_UPDATE_HEALTHY_SECS",
        group: Replicas,
        reads: Worker,
        default: Some("20"),
        what: "In a rolling update, how long a new replica must stay healthy before an old one is removed. Without a service address, it only has to be running.",
        values: "Whole seconds from 0 to 86400.",
        example: "`60`",
        wrong: "Outside the range or not a number: `20`, without a message.",
        related: &["APELORA_UPDATE_TIMEOUT_SECS", "APELORA_UPDATE_DRAIN_SECS"],
        ..BASE
    },
    Setting {
        name: "APELORA_UPDATE_TIMEOUT_SECS",
        group: Replicas,
        reads: Worker,
        default: Some("300"),
        what: "In a rolling update, how long a new replica has to become healthy. Past it, the update stops: the new replica is removed and the old ones keep serving.",
        values: "Whole seconds from 0 to 86400.",
        example: "`600`",
        wrong: "Outside the range or not a number: `300`, without a message.",
        related: &["APELORA_UPDATE_HEALTHY_SECS"],
        ..BASE
    },
    Setting {
        name: "APELORA_UPDATE_DRAIN_SECS",
        group: Replicas,
        reads: Worker,
        default: Some("5"),
        what: "In a rolling update, how long an old replica keeps running after it left its service address, so requests in progress can finish.",
        values: "Whole seconds from 0 to 86400.",
        example: "`30`",
        wrong: "Outside the range or not a number: `5`, without a message.",
        related: &["APELORA_UPDATE_HEALTHY_SECS"],
        ..BASE
    },
    Setting {
        name: "APELORA_DRAIN_WAIT_SECS",
        group: Replicas,
        default: Some("30"),
        what: "When a server is evacuated or restored, how long to wait for its replicas to leave their service addresses first. Past it, the move goes ahead and says so.",
        values: "Whole seconds from 0 to 600. `0` skips the wait.",
        example: "`60`",
        wrong: "Outside the range or not a number: the control plane refuses to start. `0` logs a warning.",
        related: &["APELORA_UPDATE_DRAIN_SECS"],
        ..BASE
    },
    // Fencing failed servers
    Setting {
        name: "APELORA_FENCE_PROBE",
        group: Fencing,
        reads: Worker,
        default: Some("off"),
        what: "How the worker reads the shared storage's leases, to learn whether a failed server is really off. `ssh` runs one fixed command on a healthy server.",
        values: "`off` or `ssh`.",
        example: "`ssh`",
        wrong: "Another value: the worker refuses to start. Off: a failed server on shared storage is fenced only by a person or a BMC.",
        related: &[
            "APELORA_FENCE_PROBE_KEY",
            "APELORA_FENCE_PROBE_KNOWN_HOSTS",
            "APELORA_FENCE_PROBE_USER",
            "APELORA_FENCE_PROBE_TARGETS",
            "APELORA_FENCE_LOCKSPACE",
        ],
        ..BASE
    },
    Setting {
        name: "APELORA_FENCE_PROBE_KEY",
        group: Fencing,
        reads: Worker,
        shown: false,
        what: "The SSH private key of the fence probe. Each server allows it to run only the lease reading.",
        required: "With `APELORA_FENCE_PROBE=ssh`",
        values: "Path of an SSH private key file.",
        example: "`/etc/apelora/fence-probe.key`",
        wrong: "Missing or not a file: the worker refuses to start. Refused by a server: the probe fails for that server, which is then not fenced by its lease.",
        related: &["APELORA_FENCE_PROBE", "APELORA_FENCE_PROBE_KNOWN_HOSTS"],
        ..BASE
    },
    Setting {
        name: "APELORA_FENCE_PROBE_KNOWN_HOSTS",
        group: Fencing,
        reads: Worker,
        shown: false,
        what: "The servers' SSH host keys the fence probe trusts. No other key is accepted.",
        required: "With `APELORA_FENCE_PROBE=ssh`",
        values: "Path of a `known_hosts` file.",
        example: "`/etc/apelora/fence-probe.known_hosts`",
        wrong: "Missing or not a file: the worker refuses to start. A host key that does not match: the probe fails for that server.",
        related: &["APELORA_FENCE_PROBE_TARGETS"],
        ..BASE
    },
    Setting {
        name: "APELORA_FENCE_PROBE_USER",
        group: Fencing,
        reads: Worker,
        default: Some("apelora-fence"),
        what: "The account the fence probe signs in as on each server.",
        values: "1 to 63 letters, digits and `-`, starting with a letter.",
        example: "`apelora-fence`",
        wrong: "An invalid name: the worker refuses to start.",
        related: &["APELORA_FENCE_PROBE_KEY"],
        ..BASE
    },
    Setting {
        name: "APELORA_FENCE_PROBE_TARGETS",
        group: Fencing,
        reads: Worker,
        what: "Where the fence probe reaches each server, when not at the host of its Incus address.",
        unset: "The host of each server's Incus address, port 22",
        values: "`member=host[:port]` entries separated by commas.",
        example: "`server-1=10.0.0.11,server-2=10.0.0.12:2222`",
        wrong: "A malformed entry, port or host: the worker refuses to start.",
        related: &["APELORA_FENCE_PROBE_KNOWN_HOSTS"],
        ..BASE
    },
    Setting {
        name: "APELORA_FENCE_LOCKSPACE",
        group: Fencing,
        reads: Worker,
        what: "The shared volume group's lockspace the fence probe reads.",
        unset: "The only `lvm_` lockspace joined",
        required: "When a server has joined more than one `lvm_` lockspace",
        values: "A lockspace name.",
        example: "`lvm_shared`",
        wrong: "Not checked at start. Not joined, or not set with several joined: the probe fails for that server and says why.",
        related: &["APELORA_FENCE_PROBE", "APELORA_SHARED_POOL"],
        ..BASE
    },
    Setting {
        name: "APELORA_BMC_MAP",
        group: Fencing,
        reads: Worker,
        shown: false,
        what: "A JSON file that names the BMC of each server Apelora may switch off. Each entry names its provider (`redfish`, `ipmi`, `maas`, or `lima` in the lab), its address and user, the variable holding its password, and the hardware UUID the BMC must report. It holds no passwords.",
        unset: "None: no fencing through a BMC",
        values: "Path of a JSON file. The fields are in the [member failure runbook](../runbooks/member-failure.md).",
        example: "`/etc/apelora/bmc.json`",
        wrong: "Unreadable, or any wrong field: the worker refuses to start and names the server and field. At use, a BMC that cannot be read or reports another UUID is not switched off, and a warning is logged.",
        related: &[
            "APELORA_BMC_FENCE_AFTER_SECS",
            "APELORA_BMC_SECRET_<NAME>",
            "APELORA_MAAS_URL",
            "APELORA_BMC_ALLOW_LAB",
        ],
        ..BASE
    },
    Setting {
        name: "APELORA_BMC_FENCE_AFTER_SECS",
        group: Fencing,
        reads: Worker,
        default: Some("30"),
        what: "How long a server must be offline before it is switched off through its BMC and fenced. It counts from the first supervisor pass that saw it offline.",
        values: "Whole seconds from 20 to 3600.",
        example: "`60`",
        wrong: "Outside the range or not a number: the worker refuses to start, even without a BMC map.",
        related: &["APELORA_BMC_MAP"],
        ..BASE
    },
    Setting {
        name: "APELORA_MAAS_URL",
        group: Fencing,
        reads: Both,
        what: "The MAAS region API. The control plane lists and installs machines through it. The worker switches off servers whose BMC entry names `maas`.",
        unset: "None: only machines added by hand",
        required: "With `APELORA_MAAS_API_KEY`, and for `maas` entries in the BMC map",
        values: "`https://host[:port][/MAAS]`.",
        example: "`https://maas.internal:5443/MAAS`",
        wrong: "Not https, or set without the API key: the control plane refuses to start. A `maas` entry without it: the worker refuses to start. MAAS unreachable: `502 provisioner_unavailable`, and nothing is switched off.",
        related: &["APELORA_MAAS_API_KEY", "APELORA_MAAS_CA", "APELORA_BMC_MAP"],
        ..BASE
    },
    Setting {
        name: "APELORA_MAAS_API_KEY",
        group: Fencing,
        reads: Both,
        shown: false,
        what: "The API key of a MAAS user kept for Apelora. Read once at start.",
        required: "With `APELORA_MAAS_URL`",
        values: "`consumer:token:secret`.",
        example: "`CONSUMER:TOKEN:SECRET`",
        wrong: "Not three parts, or set without the URL: the service refuses to start. A key MAAS refuses: each call fails.",
        related: &["APELORA_MAAS_URL"],
        ..BASE
    },
    Setting {
        name: "APELORA_MAAS_CA",
        group: Fencing,
        reads: Both,
        what: "The certificate authority that signed MAAS's certificate, when the system's roots do not cover it. For MAAS, it replaces `APELORA_CA_BUNDLE`.",
        unset: "The system's root certificates and `APELORA_CA_BUNDLE`",
        values: "Path of a PEM certificate file.",
        example: "`/etc/apelora/maas-ca.crt`",
        wrong: "Missing or not PEM: the service refuses to start. An empty value counts as not set.",
        related: &["APELORA_MAAS_URL", "APELORA_CA_BUNDLE"],
        ..BASE
    },
    // Alerts and audit messages
    Setting {
        name: "APELORA_ALERT_EVALUATE_SECS",
        group: Alerts,
        reads: Worker,
        default: Some("30"),
        what: "How often the built-in alert rules are evaluated. One worker evaluates at a time.",
        values: "`0` turns it off on this worker. Otherwise whole seconds from 5 to 3600.",
        example: "`60`",
        wrong: "Another value: the worker refuses to start. No worker evaluating: the Alerts page says alerts may be out of date.",
        related: &["APELORA_RESTORE_DRILL_RECORD"],
        ..BASE
    },
    Setting {
        name: "APELORA_RESTORE_DRILL_RECORD",
        group: Alerts,
        reads: Worker,
        what: "The restore drill's result file. The restore-age rule warns when the last verified restore is too old.",
        unset: "None: the rule shows Not set up",
        values: "Path of `restore-drill-last-verified.json`, readable on the worker's host.",
        example: "`/srv/apelora-backups/restore-drill-last-verified.json`",
        wrong: "Not checked at start. Missing: the rule fires. Unreadable or in another format: the rule shows unavailable.",
        related: &["APELORA_DB_BACKUP_DIR", "APELORA_ALERT_EVALUATE_SECS"],
        ..BASE
    },
    Setting {
        name: "APELORA_OUTBOX_SINK",
        group: Alerts,
        reads: Worker,
        default: Some("log"),
        what: "Where the outbox relay sends audit messages. The same relay delivers alert notifications to webhooks.",
        values: "`log` writes them as log lines. `off` runs no relay on this worker: no audit messages and no alert notifications from it.",
        example: "`off`",
        wrong: "Another value: the worker refuses to start. Off on every worker: messages wait, and the outbox and leader alerts fire.",
        related: &["APELORA_ALERT_SECRET_<NAME>", "APELORA_AUDIT_STREAM_URL"],
        ..BASE
    },
    Setting {
        name: "APELORA_AUDIT_STREAM_URL",
        group: Alerts,
        reads: Worker,
        shown: false,
        what: "Your log collector's address. The worker sends every audit entry and every seal there, in full, one HTTPS POST with a JSON object each.",
        values: "An `https://` address, without a user name or password. `http://` only for a collector on the worker's own host (`localhost` or a loopback address).",
        example: "`https://logs.example.org:8443/apelora`",
        wrong: "Not such an address, or set together with `APELORA_OUTBOX_SINK=off`: the worker refuses to start. A collector that does not answer 2xx: entries wait, and the outbox alert fires.",
        related: &[
            "APELORA_AUDIT_STREAM_TOKEN",
            "APELORA_OUTBOX_SINK",
            "APELORA_CA_BUNDLE",
        ],
        ..BASE
    },
    Setting {
        name: "APELORA_AUDIT_STREAM_TOKEN",
        group: Alerts,
        reads: Worker,
        shown: false,
        what: "What the worker sends in the `Authorization` header to the log collector.",
        unset: "None: no such header",
        values: "One word is sent as `Bearer <word>`. With a space in it, the value is sent as it is, for collectors that want another scheme.",
        example: "`Basic <base64 of user:password>`",
        wrong: "Set without the address, or with characters a header cannot hold: the worker refuses to start. Refused by the collector: entries wait, with the reason `the collector answered 401`.",
        related: &["APELORA_AUDIT_STREAM_URL"],
        ..BASE
    },
    // Logs, metrics and traces
    Setting {
        name: "RUST_LOG",
        group: Observability,
        reads: Both,
        default: Some("info"),
        what: "Which log lines are written, by level and by part of the program.",
        values: "A filter: a level (`error`, `warn`, `info`, `debug`, `trace`), or levels per module.",
        example: "`info,apelora_deployment_worker=debug`",
        wrong: "Not a valid filter: a message, and logging at `info`.",
        related: &["APELORA_LOG_FORMAT"],
        ..BASE
    },
    Setting {
        name: "APELORA_LOG_FORMAT",
        group: Observability,
        reads: Both,
        default: Some("text"),
        what: "Whether log lines are plain text or JSON. Either way each line starts with its time in RFC 3339, in UTC, with microseconds (`2026-12-10T09:30:00.123456Z`).",
        values: "`text` or `json`, lower case. Text is coloured only when standard output is a terminal, so files and the journal get no colour codes. JSON lines carry `service` (`control-plane` or `deployment-worker`), so both programs can share one log store.",
        example: "`json`",
        wrong: "Another value: a message, and text.",
        related: &["RUST_LOG"],
        ..BASE
    },
    Setting {
        name: "APELORA_OTLP_ENDPOINT",
        group: Observability,
        reads: Both,
        default: Some("off"),
        what: "Where to send traces of requests and jobs, over OTLP/HTTP. `/v1/traces` is added to the path.",
        values: "`off`, or an `http://` or `https://` URL inside the installation.",
        example: "`http://127.0.0.1:4318`",
        wrong: "Not a URL, no scheme, or a scheme other than `http` or `https`: a warning at start that says why, and traces stay off. A receiver that is down: spans are dropped.",
        related: &[],
        ..BASE
    },
    Setting {
        name: "APELORA_METRICS_ADDR",
        group: Observability,
        default: Some("off"),
        what: "A second listener for the control plane's `/metrics`, without sign-in. The API address serves `/metrics` too, with sign-in.",
        values: "`off`, or `IP:port`.",
        example: "`127.0.0.1:9470`",
        wrong: "Not an address: the control plane refuses to start. Not loopback: a warning, because anyone who reaches it reads the metrics.",
        related: &["APELORA_WORKER_METRICS_ADDR"],
        ..BASE
    },
    Setting {
        name: "APELORA_WORKER_METRICS_ADDR",
        group: Observability,
        reads: Both,
        default: Some("127.0.0.1:9471"),
        what: "Where the worker serves `/metrics` and `/healthz`, without sign-in. The control plane only shows it in Monitoring.",
        values: "`off`, or `IP:port`.",
        example: "`10.0.0.5:9471`",
        wrong: "Not an address, or the port in use: the worker refuses to start. Not loopback: a warning.",
        related: &["APELORA_METRICS_ADDR"],
        ..BASE
    },
    // Terminal and remote desktop sessions
    Setting {
        name: "APELORA_CONSOLE_ACCESS",
        group: Sessions,
        default: Some("enabled"),
        what: "Turns every kind of session off or on: terminal, PowerShell and remote desktop.",
        values: "`enabled`; `disabled` or `off`.",
        example: "`disabled`",
        wrong: "Another value, such as `on`: the control plane refuses to start. Off: opening a session answers `503 console_disabled`.",
        related: &["APELORA_CONSOLE_POWERSHELL", "APELORA_RDP_GATEWAY"],
        ..BASE
    },
    Setting {
        name: "APELORA_CONSOLE_UID",
        group: Sessions,
        default: Some("1000"),
        what: "The user a Linux terminal session runs as inside the instance. A terminal as root, which needs a permission of its own (`instance.root`), always runs as user 0.",
        values: "A user id from 0 to 4000000000.",
        example: "`1001`",
        wrong: "Outside the range: the control plane refuses to start. `0` runs sessions as root, with a warning.",
        related: &["APELORA_CONSOLE_GID"],
        ..BASE
    },
    Setting {
        name: "APELORA_CONSOLE_GID",
        group: Sessions,
        default: Some("1000"),
        what: "The group a Linux terminal session runs as inside the instance.",
        values: "A group id from 0 to 4000000000.",
        example: "`1001`",
        wrong: STOPS,
        related: &["APELORA_CONSOLE_UID"],
        ..BASE
    },
    Setting {
        name: "APELORA_CONSOLE_IDLE_SECS",
        group: Sessions,
        default: Some("900"),
        what: "A session with no typing for this long ends.",
        values: "Whole seconds from 30 to 86400.",
        example: "`600`",
        wrong: STOPS,
        related: &["APELORA_CONSOLE_MAX_SECS"],
        ..BASE
    },
    Setting {
        name: "APELORA_CONSOLE_MAX_SECS",
        group: Sessions,
        default: Some("3600"),
        what: "A session ends this long after it opened, even while in use.",
        values: "Whole seconds from 60 to 28800.",
        example: "`7200`",
        wrong: STOPS,
        related: &["APELORA_CONSOLE_IDLE_SECS"],
        ..BASE
    },
    Setting {
        name: "APELORA_CONSOLE_MAX_SESSIONS",
        group: Sessions,
        default: Some("3"),
        what: "How many sessions, open or about to open, one person may have at once.",
        values: "A whole number from 1 to 20.",
        example: "`5`",
        wrong: STOPS,
        related: &[],
        ..BASE
    },
    Setting {
        name: "APELORA_CONSOLE_FILE_MAX_MIB",
        group: Sessions,
        default: Some("64"),
        what: "The largest file, in MiB, that may be copied into or out of a module. `0` turns copying files off; terminals stay on. Files pass through the control plane, so the proxy in front of it must let bodies of this size through: `client_max_body_size` in `api-proxy.conf`.",
        values: "A whole number from 0 to 1024.",
        example: "`256`",
        wrong: STOPS,
        related: &["APELORA_CONSOLE_ACCESS", "APELORA_CONSOLE_UID"],
        ..BASE
    },
    Setting {
        name: "APELORA_CONSOLE_POWERSHELL",
        group: Sessions,
        default: Some("disabled"),
        what: "Offers PowerShell sessions into Windows modules.",
        values: "`enabled`; `disabled` or `off`.",
        example: "`enabled`",
        wrong: "Another value, such as `1`: the control plane refuses to start.",
        related: &["APELORA_CONSOLE_ACCESS"],
        ..BASE
    },
    Setting {
        name: "APELORA_RDP_GATEWAY",
        group: Sessions,
        default: Some("disabled"),
        what: "Offers remote desktop sessions into Windows modules. The person runs `apelora-desktop-tunnel`, and the control plane relays the connection without decrypting it ([design](../design/remote-desktop.md)).",
        values: "`enabled`; `disabled` or `off`.",
        example: "`enabled`",
        wrong: "Another value, such as `1`: the control plane refuses to start.",
        related: &["APELORA_CONSOLE_ACCESS"],
        ..BASE
    },
    Setting {
        name: "APELORA_ALLOWED_ORIGINS",
        group: Sessions,
        what: "Web addresses, besides the API's own, that the Studio or the Console may open sessions from. It applies only to session connections: the API has no other cross-origin access.",
        unset: "None: only pages served under the API's own host",
        required: "When the Studio or the Console is served under another host name than the API",
        values: "Origins separated by commas: `http://` or `https://`, a host and an optional port, no path.",
        example: "`https://studio.example.test`",
        wrong: "A value that is not an origin: the control plane refuses to start. A page from an origin not listed cannot open sessions.",
        related: &["APELORA_CONSOLE_ACCESS"],
        ..BASE
    },
    // Sectors and place
    Setting {
        name: "APELORA_REGION",
        group: Sectors,
        reads: Both,
        default: Some("default"),
        what: "The region of this installation. It labels metrics and alert notifications, and appears in Monitoring and the site report.",
        values: "1 to 63 lowercase letters, digits and `-`, starting and ending with a letter or digit.",
        example: "`eu-west`",
        wrong: "Another form: the service refuses to start.",
        related: &["APELORA_SITE", "APELORA_SECTOR"],
        ..BASE
    },
    Setting {
        name: "APELORA_SITE",
        group: Sectors,
        reads: Both,
        default: Some("default"),
        what: "The site (data centre) of this installation's own cluster. Used like the region, and to tell whether a registered sector is in another site.",
        values: "1 to 63 lowercase letters, digits and `-`, starting and ending with a letter or digit.",
        example: "`dc1`",
        wrong: "Another form: the service refuses to start.",
        related: &["APELORA_REGION", "APELORA_SECTOR"],
        ..BASE
    },
    Setting {
        name: "APELORA_SECTOR",
        group: Sectors,
        reads: Both,
        default: Some("default"),
        what: "The name of this installation's own cluster, the home sector. No registered sector may have the same name.",
        values: "1 to 63 lowercase letters, digits and `-`, starting and ending with a letter or digit.",
        example: "`dc1-a`",
        wrong: "Another form: the service refuses to start.",
        related: &["APELORA_SITE", "APELORA_SECTOR_<CREDENTIALS>_CLIENT_CERT"],
        ..BASE
    },
    // Development only
    Setting {
        name: "APELORA_MOCK_WORKER",
        group: Development,
        what: "Runs the deployment worker inside the control plane, on the same simulated cluster, so deployments show their instances. The control plane then reads the worker's settings too.",
        unset: "None: off",
        values: "`1`. Anything else is ignored. Needs a build with `--features dev-worker`.",
        example: "`1`",
        wrong: "Without the build feature, without `DATABASE_URL`, or with `APELORA_INCUS_URL`: the control plane refuses to start.",
        related: &["DATABASE_URL", "APELORA_INCUS_URL", "APELORA_WORKER_ID"],
        ..BASE
    },
    Setting {
        name: "APELORA_MOCK_ARCHITECTURES",
        group: Development,
        reads: Both,
        what: "Gives the simulated cluster's three servers these architectures, in order, to try a cluster that mixes them. The first server is the one Apelora connects to, so OCI modules run on its architecture.",
        unset: "None: every simulated server is `x86_64`",
        values: "One to three architecture names as Incus writes them, separated by commas. Servers not listed stay `x86_64`. Ignored when `APELORA_INCUS_URL` is set.",
        example: "`x86_64,aarch64`",
        wrong: "A name Incus does not use (for example `arm64`), or more than three: the service refuses to start and says why.",
        related: &["APELORA_INCUS_URL", "APELORA_MOCK_WORKER"],
        ..BASE
    },
    Setting {
        name: "APELORA_BMC_ALLOW_LAB",
        group: Development,
        reads: Worker,
        what: "Allows `lima` entries in the BMC map: a provider that force-stops a VM of the disposable test cluster.",
        unset: "None: `lima` entries are refused",
        required: "For `lima` entries",
        values: "`1`. Anything else leaves it off.",
        example: "`1`",
        wrong: "A `lima` entry without it: the worker refuses to start.",
        related: &["APELORA_BMC_MAP"],
        ..BASE
    },
    Setting {
        name: "APELORA_API_URL",
        group: Development,
        reads: DevServer,
        default: Some("http://127.0.0.1:8080"),
        what: "Where the Studio's and the Console's development and preview servers send `/api`. It must be in the shell's environment: no `.env` file is read.",
        values: "A URL.",
        example: "`http://127.0.0.1:8081`",
        wrong: "Wrong: every API call from the page fails. An empty value is used as given.",
        related: &["APELORA_API_ADDR"],
        ..BASE
    },
];

/// Settings that are documented but not listed one by one by `GET /api/v1/settings`: variables
/// whose names an administrator chooses (one that is set is listed under its own name as one of
/// its family, shown by the family's rule: secrets and file paths never), and those of the DNS resolver, which
/// runs inside a module.
pub const OTHER_SETTINGS: &[Setting] = &[
    Setting {
        name: "APELORA_BMC_SECRET_<NAME>",
        group: Fencing,
        reads: Worker,
        shown: false,
        what: "The password of a BMC. The `secretRef` of its entry in `APELORA_BMC_MAP` is this variable's full name. Read at each use, never stored or logged.",
        required: "For each `redfish` or `ipmi` entry, on every worker",
        values: "The name is `APELORA_BMC_SECRET_` and then capital letters, digits and `_`, at most 80 characters in all. The value is the password.",
        example: "`APELORA_BMC_SECRET_RACK1`",
        wrong: "A bad name in the map: the worker refuses to start. Not set or refused at use: the server is not switched off, and a warning is logged.",
        related: &["APELORA_BMC_MAP"],
        ..BASE
    },
    Setting {
        name: "APELORA_ALERT_SECRET_<NAME>",
        group: Alerts,
        reads: Worker,
        shown: false,
        what: "The signing secret of a webhook alert channel. The channel's `secretRef` is this variable's full name. Read at each delivery, never stored or logged.",
        required: "For each webhook channel, on every worker",
        values: "The name is `APELORA_ALERT_SECRET_` and then 1 to 64 capital letters, digits and `_`. The value is the HMAC key.",
        example: "`APELORA_ALERT_SECRET_OPS`",
        wrong: "A bad name: the channel is refused with 400. Not set: each delivery fails and is retried, and the channel shows Failing. After setting it, restart the workers.",
        related: &["APELORA_OUTBOX_SINK"],
        ..BASE
    },
    Setting {
        name: "APELORA_SECTOR_<CREDENTIALS>_CLIENT_CERT",
        group: Sectors,
        reads: Both,
        shown: false,
        what: "The client certificate for a registered sector, restricted to the projects it admits. `<CREDENTIALS>` is the name given as `credentials` when the sector was registered. Read each time the sector is checked or a job runs there, never stored (ADR 0018).",
        required: "For each registered sector",
        values: "Path of a PEM certificate. `<CREDENTIALS>` is 1 to 40 capital letters, digits and `_`.",
        example: "`APELORA_SECTOR_DC2_CLIENT_CERT=/etc/apelora/dc2.crt`",
        wrong: "Not set or unreadable: the sector shows `not-configured` and says why. Refused by the sector: it shows `unreachable`. The control plane never refuses to start for it.",
        related: &[
            "APELORA_SECTOR_<CREDENTIALS>_CLIENT_KEY",
            "APELORA_SECTOR_<CREDENTIALS>_SERVER_CERT",
            "APELORA_SECTOR_<CREDENTIALS>_TLS_SERVER_NAME",
        ],
        ..BASE
    },
    Setting {
        name: "APELORA_SECTOR_<CREDENTIALS>_CLIENT_KEY",
        group: Sectors,
        reads: Both,
        shown: false,
        what: "The private key of that client certificate.",
        required: "For each registered sector",
        values: "Path of a PEM private key.",
        example: "`APELORA_SECTOR_DC2_CLIENT_KEY=/etc/apelora/dc2.key`",
        wrong: "Not set or unreadable: the sector shows `not-configured`.",
        related: &["APELORA_SECTOR_<CREDENTIALS>_CLIENT_CERT"],
        ..BASE
    },
    Setting {
        name: "APELORA_SECTOR_<CREDENTIALS>_SERVER_CERT",
        group: Sectors,
        reads: Both,
        shown: false,
        what: "The registered sector's Incus certificate, pinned like `APELORA_INCUS_SERVER_CERT`.",
        required: "For each registered sector",
        values: "Path of a PEM certificate.",
        example: "`APELORA_SECTOR_DC2_SERVER_CERT=/etc/apelora/dc2-cluster.crt`",
        wrong: "Not set or unreadable: the sector shows `not-configured`. Not the sector's certificate: it shows `unreachable`.",
        related: &["APELORA_SECTOR_<CREDENTIALS>_CLIENT_CERT"],
        ..BASE
    },
    Setting {
        name: "APELORA_SECTOR_<CREDENTIALS>_TLS_SERVER_NAME",
        group: Sectors,
        reads: Both,
        what: "The name the registered sector's certificate is checked against, when the certificate does not cover the address in its URL, like `APELORA_INCUS_TLS_SERVER_NAME`.",
        required: "When the sector's certificate names a host name but its URL is an address",
        values: "A host name the certificate covers.",
        example: "`APELORA_SECTOR_DC2_TLS_SERVER_NAME=incus-dc2`",
        wrong: "Not set or not in the certificate: the sector shows `unreachable` with a certificate error.",
        related: &["APELORA_SECTOR_<CREDENTIALS>_SERVER_CERT"],
        ..BASE
    },
    Setting {
        name: "APELORA_SECTOR_<CREDENTIALS>_TRUST",
        group: Sectors,
        reads: Both,
        default: Some("pin"),
        what: "How the registered sector's Incus certificate is checked, like `APELORA_INCUS_TRUST`: `pin` trusts only `APELORA_SECTOR_<CREDENTIALS>_SERVER_CERT`, `ca` trusts what an authority in `APELORA_CA_BUNDLE` issued for the sector's name.",
        values: "`pin` or `ca`.",
        example: "`APELORA_SECTOR_DC2_TRUST=ca`",
        wrong: "Another value, `ca` without `APELORA_CA_BUNDLE`, or `ca` with the sector's server certificate also set: the sector shows `not-configured` with the reason.",
        related: &[
            "APELORA_CA_BUNDLE",
            "APELORA_SECTOR_<CREDENTIALS>_SERVER_CERT",
        ],
        ..BASE
    },
    Setting {
        name: "APELORA_DNS_RECORDS_FILE",
        group: Networking,
        reads: DnsResolver,
        default: Some("/etc/apelora-dns.records"),
        what: "The service names the resolver answers. The worker writes this file. It is read again on every query.",
        values: "Path of a file of `name address` lines. Keep the default: the worker writes there.",
        example: "`/etc/apelora-dns.records`",
        wrong: "Missing: no names are answered and every lookup is forwarded. Bad lines are skipped.",
        related: &["APELORA_DNS_UPSTREAM_FILE", "APELORA_DNS_BINARY"],
        ..BASE
    },
    Setting {
        name: "APELORA_DNS_UPSTREAM_FILE",
        group: Networking,
        reads: DnsResolver,
        default: Some("/etc/apelora-dns.upstream"),
        what: "The resolvers every other lookup is forwarded to. The worker writes this file. It is read again on every query.",
        values: "Path of a file of IP addresses. Keep the default: the worker writes there.",
        example: "`/etc/apelora-dns.upstream`",
        wrong: "Missing: forwarded lookups fail (SERVFAIL). Bad entries are skipped.",
        related: &["APELORA_DNS_RECORDS_FILE"],
        ..BASE
    },
];

/// The settings reference as a Markdown document (`docs/architecture/SETTINGS.md`, generated from
/// [`SETTINGS`] and [`OTHER_SETTINGS`] so that it cannot drift: a test compares it with the
/// committed file).
pub fn markdown() -> String {
    use std::fmt::Write;
    let mut out = String::from(
        "# Settings reference\n\n\
         This page lists every setting of the Apelora control plane and deployment worker, grouped by task. \
         Find the task, then the setting. Each setting says, in the same order: what it does, which service reads it, \
         whether it is required, its default, its allowed values, an example, what happens when it is wrong, \
         and which settings go with it.\n\n\
         Generated by `apelora-control-plane settings` (`npm run settings:doc`) from the list the control plane itself \
         reports at `GET /api/v1/settings`. Do not edit by hand: change the declarations in \
         `services/control-plane/src/api/settings.rs`, following the [writing standard](../development/WRITING.md), and regenerate.\n\n\
         ## How settings work\n\n\
         - Every setting is an environment variable.\n\
         - Each service reads its environment once, at start. After a change, restart the service.\n\
         - The example systemd units give both services `/etc/apelora/apelora.env`, and the control plane also \
         `/etc/apelora/control-plane.env`, for the settings only it reads, such as the admin identity \
         ([installing Apelora](../guides/installing-apelora.md#5-configure)). A setting both services read must have the same value for both.\n\
         - A setting that is not set takes its default.\n\
         - Most wrong values stop the service at start, with a message that names the setting. \
         Each setting's *If it is wrong* says when a service carries on instead.\n\
         - *Administration → Settings* in the Fabric Console shows the values this control plane runs with. \
         It never shows secrets or the paths of key and certificate files: those settings say so. \
         It cannot show a worker's values.\n\
         - A development control plane started with `APELORA_MOCK_WORKER=1` runs the worker inside itself, so it reads the worker's settings too.\n\n\
         ## Groups\n\n",
    );
    let all = || SETTINGS.iter().chain(OTHER_SETTINGS);
    for g in Group::ALL {
        let _ = writeln!(out, "- [{}](#{})", g.title(), anchor(g.title()));
    }
    for g in Group::ALL {
        // Declaration order: the setting a reader needs first comes first.
        let rows: Vec<&Setting> = all().filter(|x| x.group == g).collect();
        let _ = write!(out, "\n## {}\n\n{}\n", g.title(), g.intro());
        for x in rows {
            let default = match (x.default, x.unset) {
                (Some(d), _) => format!("`{d}`"),
                (None, "") => "None".to_owned(),
                (None, text) => text.to_owned(),
            };
            let never = if x.shown {
                ""
            } else {
                " The Console never shows its value."
            };
            let related = if x.related.is_empty() {
                "None".to_owned()
            } else {
                x.related
                    .iter()
                    .map(|r| format!("`{r}`"))
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            let _ = write!(
                out,
                "\n### `{}`\n\n{}{never}\n\n\
                 - **Read by:** {}\n\
                 - **Required:** {}\n\
                 - **Default:** {}\n\
                 - **Allowed values:** {}\n\
                 - **Example:** {}\n\
                 - **If it is wrong:** {}\n\
                 - **Related:** {}\n",
                x.name,
                x.what,
                x.reads.label(),
                x.required,
                default,
                x.values,
                x.example,
                x.wrong,
                related,
            );
        }
    }
    out.push_str(
        "\n## Before you rely on it\n\n\
         - A Debian shell and Valkey CLI have run through the Studio on the test cluster. PowerShell and remote desktop sessions have not been tried on a Windows guest.\n\
         - Fencing through a BMC was tried in the lab with a provider that stops a virtual machine. The Redfish and IPMI providers were tried only against test servers, never real hardware.\n\
         - MAAS was used to list machines in the lab. Installing machines through it was not tried on hardware.\n\
         - Alerts have not been tried on the test cluster.\n\
         - What is verified, how and when, is in [current state](current-state.md).\n",
    );
    out
}

/// The heading anchor GitHub and the website give a title: lower case, spaces to `-`, other
/// punctuation dropped.
fn anchor(title: &str) -> String {
    title
        .to_lowercase()
        .chars()
        .filter_map(|c| match c {
            ' ' => Some('-'),
            c if c.is_alphanumeric() || c == '-' => Some(c),
            _ => None,
        })
        .collect()
}

/// Names that suggest a secret: their values are never shown, whatever [`SETTINGS`] says.
pub fn secret_name(name: &str) -> bool {
    let n = name.to_ascii_uppercase();
    n == "DATABASE_URL"
        || n.split('_').any(|w| {
            [
                "SECRET",
                "SECRETS",
                "PASSWORD",
                "PASSWD",
                "PASS",
                "TOKEN",
                "KEY",
                "KEYS",
                "CERT",
                "CERTS",
                "CREDENTIAL",
                "CREDENTIALS",
                "PRIVATE",
                "DSN",
            ]
            .contains(&w)
        })
}

/// Text with anything that looks like a credential replaced: Apelora tokens (`apl_`, `aps_`,
/// `apu_`, `apw_`, `apt_` with their hex), PEM blocks (keys and certificates), bearer values,
/// JSON web tokens and the password in a URL's user information. Used on every value shown here
/// and on everything written into a support bundle.
pub fn scrub(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let b = text.as_bytes();
    let mut i = 0;
    while i < b.len() {
        let rest = &text[i..];
        // PEM block: everything from BEGIN to the end of the matching END line.
        if rest.starts_with("-----BEGIN") {
            let end = rest
                .find("-----END")
                .and_then(|e| rest[e + 8..].find("-----").map(|f| e + 8 + f + 5))
                .unwrap_or(rest.len());
            out.push_str("[redacted PEM block]");
            i += end;
            continue;
        }
        // Apelora tokens.
        if let Some(prefix) = ["apl_", "aps_", "apu_", "apw_", "apt_"]
            .iter()
            .find(|p| rest.starts_with(**p))
            && (i == 0 || !b[i - 1].is_ascii_alphanumeric())
        {
            let hex = rest[4..].bytes().take_while(u8::is_ascii_hexdigit).count();
            if hex >= 32 {
                out.push_str(prefix);
                out.push_str("[redacted]");
                i += 4 + hex;
                continue;
            }
        }
        // Bearer values.
        if rest
            .get(..7)
            .is_some_and(|w| w.eq_ignore_ascii_case("bearer "))
        {
            let v = rest[7..]
                .bytes()
                .take_while(|c| !c.is_ascii_whitespace() && *c != b'"' && *c != b'\'')
                .count();
            if v > 0 {
                out.push_str(&rest[..7]);
                out.push_str("[redacted]");
                i += 7 + v;
                continue;
            }
        }
        // JSON web tokens: eyJ… . … . …
        if rest.starts_with("eyJ") && (i == 0 || !b[i - 1].is_ascii_alphanumeric()) {
            let n = rest
                .bytes()
                .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.'))
                .count();
            if n > 20 && rest[..n].matches('.').count() >= 2 {
                out.push_str("[redacted token]");
                i += n;
                continue;
            }
        }
        // user:password@ after a URL scheme.
        if let Some(after) = rest.strip_prefix("://") {
            let auth = after
                .find(['/', '?', '#', ' ', '"', '\n'])
                .map_or(after, |e| &after[..e]);
            if let Some(at) = auth.rfind('@')
                && let Some(colon) = auth[..at].find(':')
            {
                out.push_str("://");
                out.push_str(&auth[..colon]);
                out.push_str(":[redacted]@");
                i += 3 + at + 1;
                continue;
            }
        }
        let c = rest.chars().next().unwrap_or(' ');
        out.push(c);
        i += c.len_utf8();
    }
    out
}

/// The variables a process was started with that this view may describe: `APELORA_*`,
/// `DATABASE_URL` and `RUST_LOG`. Taken once at start (`main.rs`).
pub fn snapshot(vars: impl IntoIterator<Item = (String, String)>) -> Vec<(String, String)> {
    let mut v: Vec<(String, String)> = vars
        .into_iter()
        .filter(|(k, _)| k.starts_with("APELORA_") || k == "DATABASE_URL" || k == "RUST_LOG")
        .collect();
    v.sort();
    v
}

/// One setting and the value in use. Secrets are never shown.
#[derive(Serialize, ToSchema, Debug, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct EffectiveSetting {
    /// The setting's name: an environment variable, or the key of a setting saved in the Console.
    pub name: String,
    /// The value in use, when it may be shown (the default when not set).
    pub value: Option<String>,
    /// Set in the environment (or saved in the Console).
    pub set: bool,
    /// The default applies (not set, or set to the default).
    pub is_default: bool,
    /// What applies when it is not set; absent when the feature is then off.
    pub default: Option<String>,
    /// `environment`, `default`, `not set` or `console`.
    pub source: String,
    /// Why the value is not shown: `secret` (a secret or a key or certificate file),
    /// `looks like a credential`, `unknown setting`; absent when shown or not set.
    pub hidden: Option<String>,
    /// Which processes read it: `control-plane`, `worker`, `web-dev-server`.
    pub read_by: Vec<String>,
    /// What the setting does.
    pub description: String,
    /// A setting this version reads; `false` for an `APELORA_*` variable it ignores (a typo?).
    pub known: bool,
}

/// A deployment worker that reported in.
#[derive(Serialize, ToSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct SettingsWorker {
    /// The worker's identifier.
    pub id: String,
    /// The host it runs on, as it reported.
    pub host: String,
    /// The Apelora version it reported.
    pub version: String,
    /// RFC 3339: when it last reported.
    pub last_seen: String,
}

/// The settings this control plane runs with, and the workers it has seen.
#[derive(Serialize, ToSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct EffectiveSettings {
    /// Environment settings of this control plane, in name order, then the variables set whose
    /// name the administrator chose (BMC passwords, webhook secrets, a sector's identity files;
    /// known, secrets never shown) and unknown `APELORA_*` variables.
    pub items: Vec<EffectiveSetting>,
    /// Sign-in settings saved in the Console.
    pub saved: Vec<EffectiveSetting>,
    /// Workers seen in the last day. They do not report their settings: the worker's values
    /// are those of its own environment, which Apelora cannot read.
    pub workers: Vec<SettingsWorker>,
    /// RFC 3339: when this control plane read its environment.
    pub read_at: String,
}

/// The settings view for an environment snapshot.
pub fn effective(env: &[(String, String)]) -> Vec<EffectiveSetting> {
    let get = |name: &str| env.iter().find(|(k, _)| k == name).map(|(_, v)| v.clone());
    let mut out: Vec<EffectiveSetting> = SETTINGS
        .iter()
        .map(|d| {
            let value = get(d.name).filter(|v| !v.trim().is_empty());
            let set = value.is_some();
            let is_default = match (&value, d.default) {
                (None, _) => true,
                (Some(v), Some(def)) => v.trim() == def,
                (Some(_), None) => false,
            };
            let (shown, hidden) = match &value {
                None => (d.default.map(str::to_owned), None),
                Some(v) => visible(d, d.name, v),
            };
            EffectiveSetting {
                name: d.name.into(),
                value: shown,
                set,
                is_default,
                default: d.default.map(str::to_owned),
                source: if set {
                    "environment"
                } else if d.default.is_some() {
                    "default"
                } else {
                    "not set"
                }
                .into(),
                hidden: hidden.map(str::to_owned),
                read_by: d.reads.names(),
                description: d.what.into(),
                known: true,
            }
        })
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    // Variables whose name the administrator chooses: listed as one of their family, shown by the
    // same rule as any setting (secrets and paths to key and certificate files never are).
    // Variables that look like settings but are not read: listed (a typo is a common cause of
    // "the setting does nothing"), never shown.
    for (k, v) in env {
        if !k.starts_with("APELORA_") || SETTINGS.iter().any(|d| d.name == k) {
            continue;
        }
        if let Some(d) = family(k) {
            let (value, hidden) = visible(d, k, v);
            out.push(EffectiveSetting {
                name: k.clone(),
                value,
                set: true,
                is_default: false,
                default: None,
                source: "environment".into(),
                hidden: hidden.map(str::to_owned),
                read_by: d.reads.names(),
                description: format!("One of {}. {}", d.name, d.what),
                known: true,
            });
        } else {
            out.push(EffectiveSetting {
                name: k.clone(),
                value: None,
                set: true,
                is_default: false,
                default: None,
                source: "environment".into(),
                hidden: Some("unknown setting".into()),
                read_by: vec![],
                description: "Not a setting this version reads: check the name".into(),
                known: false,
            });
        }
    }
    out
}

/// A set value as the view may show it, or why it is hidden: shown only when the setting is
/// marked `shown`, its name does not suggest a secret, and [`scrub`] leaves it unchanged.
fn visible(d: &Setting, name: &str, v: &str) -> (Option<String>, Option<&'static str>) {
    if !d.shown || secret_name(name) {
        (None, Some("secret"))
    } else if scrub(v) != v {
        (None, Some("looks like a credential"))
    } else {
        (Some(v.chars().take(512).collect()), None)
    }
}

/// The family in [`OTHER_SETTINGS`] a variable whose name the administrator chooses belongs to:
/// `APELORA_BMC_SECRET_RACK1` is one of `APELORA_BMC_SECRET_<NAME>`. The part in angle brackets
/// is one or more capital letters, digits and `_`; each family's length limit is checked where
/// the name is used (the BMC map, the alert channel, the sector's registration).
fn family(name: &str) -> Option<&'static Setting> {
    OTHER_SETTINGS.iter().find(|d| {
        let Some((prefix, rest)) = d.name.split_once('<') else {
            return false;
        };
        let Some((_, suffix)) = rest.split_once('>') else {
            return false;
        };
        name.strip_prefix(prefix)
            .and_then(|n| n.strip_suffix(suffix))
            .is_some_and(|part| {
                !part.is_empty()
                    && part
                        .bytes()
                        .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == b'_')
            })
    })
}

/// The settings this control plane runs with: every setting the control plane and the worker
/// read, the value when it may be shown (never a secret, a key or a certificate path), whether
/// it is the default and where it came from; sign-in settings saved in the Console; the workers
/// seen recently. Needs `cluster.view` on the platform.
#[utoipa::path(get, path = "/api/v1/settings", tag = "system", operation_id = "effective_settings",
    responses((status = 200, body = EffectiveSettings), (status = 401, body = ErrorBody),
        (status = 403, body = ErrorBody), (status = 503, body = ErrorBody)))]
pub(super) async fn effective_settings(
    State(state): State<AppState>,
    Extension(p): Extension<Principal>,
) -> Result<Json<EffectiveSettings>, ApiError> {
    allow(&p, "cluster.view", &Resource::platform())?;
    Ok(Json(report(&state).await?))
}

/// The report, also written into the support bundle.
pub(super) async fn report(state: &AppState) -> Result<EffectiveSettings, ApiError> {
    let saved = vec![
        // Named by the keys they are stored under.
        saved(
            super::sessions_auth::LOCAL_ACCOUNTS,
            if state.local_accounts_enabled() {
                "on"
            } else {
                "off"
            },
            "off",
            "Sign-in with local accounts (Identity & Access → Sign-in)",
        ),
        saved(
            super::auth_config::API_TOKENS,
            if state.api_tokens_accepted() {
                "accepted"
            } else {
                "refused"
            },
            "accepted",
            "Legacy API tokens accepted (also needs APELORA_LEGACY_TOKENS)",
        ),
    ];
    let workers = match &state.auth {
        super::Auth::Tokens(pool) => apelora_persistence::status::workers(pool)
            .await?
            .into_iter()
            .map(|w| SettingsWorker {
                id: w.id,
                host: w.host,
                version: w.version,
                last_seen: super::admin::rfc3339(w.last_seen),
            })
            .collect(),
        super::Auth::DisabledForDevelopment => vec![],
    };
    Ok(EffectiveSettings {
        items: effective(&state.environment),
        saved,
        workers,
        read_at: state.started_at.to_string(),
    })
}

fn saved(name: &str, value: &str, default: &str, what: &str) -> EffectiveSetting {
    EffectiveSetting {
        name: name.into(),
        value: Some(value.into()),
        set: value != default,
        is_default: value == default,
        default: Some(default.into()),
        source: if value == default {
            "default"
        } else {
            "console"
        }
        .into(),
        hidden: None,
        read_by: vec!["control-plane".into()],
        description: what.into(),
        known: true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Built at run time, so the repository's secret scan never sees a token-shaped literal.
    fn planted() -> String {
        format!("apl_{}", "0123456789abcdef".repeat(4))
    }

    /// A PEM block, built at run time for the same reason.
    fn pem(body: &str) -> String {
        let label = ["PRIVATE", "KEY"].join(" ");
        format!("-----BEGIN {label}-----\n{body}\n-----END {label}-----")
    }

    fn env(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        snapshot(pairs.iter().map(|(k, v)| ((*k).into(), (*v).into())))
    }

    fn find<'a>(items: &'a [EffectiveSetting], name: &str) -> &'a EffectiveSetting {
        items.iter().find(|s| s.name == name).expect(name)
    }

    #[test]
    fn values_are_shown_only_when_allowed_and_never_for_secrets() {
        let items = effective(&env(&[
            ("APELORA_API_ADDR", "0.0.0.0:8080"),
            ("APELORA_DEPLOY_PROJECTS", "apelora"),
            ("APELORA_TLS_KEY", "/etc/apelora/tls/api.key"),
            ("APELORA_INCUS_CLIENT_CERT", "/etc/apelora/incus/client.crt"),
            (
                "DATABASE_URL",
                "postgres://apelora:hunter2-planted@db.internal/apelora",
            ),
            ("APELORA_OIDC_LABEL", &planted()),
            ("APELORA_WEBHOOK_SECRET", "planted-webhook-secret"),
            ("APELORA_TYPO_ADDR", "planted-unknown-value"),
            ("HOME", "/root"),
        ]));
        let addr = find(&items, "APELORA_API_ADDR");
        assert_eq!(addr.value.as_deref(), Some("0.0.0.0:8080"));
        assert_eq!(
            (addr.source.as_str(), addr.is_default),
            ("environment", false)
        );
        let projects = find(&items, "APELORA_DEPLOY_PROJECTS");
        assert!(projects.is_default && projects.set, "set to its default");
        let unset = find(&items, "APELORA_CONSOLE_IDLE_SECS");
        assert_eq!(
            (unset.value.as_deref(), unset.source.as_str(), unset.set),
            (Some("900"), "default", false)
        );
        assert_eq!(find(&items, "APELORA_VOLUME_POOL").source, "not set");
        for name in [
            "APELORA_TLS_KEY",
            "APELORA_INCUS_CLIENT_CERT",
            "DATABASE_URL",
        ] {
            let s = find(&items, name);
            assert!(s.set && s.value.is_none(), "{name}");
            assert_eq!(s.hidden.as_deref(), Some("secret"), "{name}");
        }
        let label = find(&items, "APELORA_OIDC_LABEL");
        assert_eq!(
            (label.value.as_deref(), label.hidden.as_deref()),
            (None, Some("looks like a credential"))
        );
        let typo = find(&items, "APELORA_TYPO_ADDR");
        assert!(!typo.known && typo.value.is_none());
        assert!(
            items.iter().all(|s| s.name != "HOME"),
            "only Apelora's settings"
        );
        let all = serde_json::to_string(&items).expect("json");
        for planted in [
            planted().as_str(),
            "hunter2-planted",
            "planted-webhook-secret",
            "planted-unknown-value",
            "/etc/apelora/tls/api.key",
        ] {
            assert!(!all.contains(planted), "{planted} leaked");
        }
    }

    /// Variables whose name the administrator chooses (BMC passwords, webhook secrets, a
    /// sector's identity files) are recognised as their family, shown only by its rule (secrets
    /// never), and never reported as unknown; a name outside the family's shape still is.
    #[test]
    fn variables_named_by_the_administrator_are_known_and_secrets_never_shown() {
        let items = effective(&env(&[
            ("APELORA_BMC_SECRET_RACK1", "planted-bmc-password"),
            ("APELORA_ALERT_SECRET_OPS", "planted-hmac-key"),
            ("APELORA_SECTOR_SITE_B_CLIENT_CERT", "/srv/planted/b.crt"),
            ("APELORA_SECTOR_SITE_B_CLIENT_KEY", "/srv/planted/b.key"),
            ("APELORA_SECTOR_DC2_SERVER_CERT", "/srv/planted/dc2.crt"),
            ("APELORA_SECTOR_DC2_TLS_SERVER_NAME", "incus-dc2"),
            ("APELORA_SECTOR_DC2_TRUST", "ca"),
            ("APELORA_BMC_SECRET_", "planted-empty-name"),
            ("APELORA_ALERT_SECRET_ops", "planted-lower-case"),
            ("APELORA_SECTOR__CLIENT_CERT", "planted-no-credentials"),
        ]));
        for (name, family) in [
            ("APELORA_BMC_SECRET_RACK1", "APELORA_BMC_SECRET_<NAME>"),
            ("APELORA_ALERT_SECRET_OPS", "APELORA_ALERT_SECRET_<NAME>"),
            (
                "APELORA_SECTOR_SITE_B_CLIENT_CERT",
                "APELORA_SECTOR_<CREDENTIALS>_CLIENT_CERT",
            ),
            (
                "APELORA_SECTOR_SITE_B_CLIENT_KEY",
                "APELORA_SECTOR_<CREDENTIALS>_CLIENT_KEY",
            ),
            (
                "APELORA_SECTOR_DC2_SERVER_CERT",
                "APELORA_SECTOR_<CREDENTIALS>_SERVER_CERT",
            ),
        ] {
            let s = find(&items, name);
            assert!(s.known, "{name} is a known family");
            assert!(s.set && s.value.is_none(), "{name}");
            assert_eq!(s.hidden.as_deref(), Some("secret"), "{name}");
            assert_eq!(s.source, "environment", "{name}");
            assert!(s.description.contains(family), "{name}: {}", s.description);
            assert!(!s.read_by.is_empty(), "{name}");
        }
        for name in [
            "APELORA_BMC_SECRET_",
            "APELORA_ALERT_SECRET_ops",
            "APELORA_SECTOR__CLIENT_CERT",
        ] {
            assert!(!find(&items, name).known, "{name} is not a valid name");
        }
        // A family that is not a secret follows the same rule as any setting: shown.
        let name = find(&items, "APELORA_SECTOR_DC2_TLS_SERVER_NAME");
        assert!(name.known && name.hidden.is_none(), "{name:?}");
        assert_eq!(name.value.as_deref(), Some("incus-dc2"));
        let trust = find(&items, "APELORA_SECTOR_DC2_TRUST");
        assert!(trust.known && trust.hidden.is_none(), "{trust:?}");
        assert_eq!(trust.value.as_deref(), Some("ca"));
        let all = serde_json::to_string(&items).expect("json");
        assert!(!all.contains("planted"), "a value leaked: {all}");
    }

    #[test]
    fn secret_looking_names_are_never_shown_even_if_listed() {
        for name in [
            "APELORA_TLS_KEY",
            "APELORA_X_PASSWORD",
            "APELORA_X_TOKEN",
            "APELORA_X_SECRET",
            "APELORA_INCUS_SERVER_CERT",
            "DATABASE_URL",
        ] {
            assert!(secret_name(name), "{name}");
        }
        for name in ["APELORA_API_ADDR", "APELORA_REGION", "RUST_LOG"] {
            assert!(!secret_name(name), "{name}");
        }
        for d in SETTINGS {
            if secret_name(d.name) {
                assert!(!d.shown, "{} looks secret but is marked shown", d.name);
            }
        }
    }

    #[test]
    fn scrub_removes_tokens_keys_bearer_values_and_url_passwords() {
        let text = format!(
            "token {t} and aps_{h} and apt_{h}\nAuthorization: Bearer abc.def.ghi\n{key}\njwt eyJhbGciOiJFUzI1NiJ9.eyJzdWIiOiJ4In0.c2lnbmF0dXJlcGxhbnRlZA url postgres://u:pw-planted@h/db keep apl_short and https://example.test/path",
            h = "f".repeat(64),
            t = planted(),
            key = pem("MIIplanted"),
        );
        let s = scrub(&text);
        let token = planted();
        for gone in [
            token.as_str(),
            &"f".repeat(64),
            "abc.def.ghi",
            "MIIplanted",
            "c2lnbmF0dXJlcGxhbnRlZA",
            "pw-planted",
        ] {
            assert!(!s.contains(gone), "{gone} left in {s}");
        }
        for kept in [
            "apl_[redacted]",
            "Bearer [redacted]",
            "[redacted PEM block]",
            "postgres://u:[redacted]@h/db",
            "apl_short",
            "https://example.test/path",
        ] {
            assert!(s.contains(kept), "{kept} missing in {s}");
        }
        assert_eq!(scrub("plain text: ünïcode"), "plain text: ünïcode");
    }

    /// Every documented setting answers the reference's questions: what it does, when it is
    /// required, its values, an example and what happens when it is wrong; its related settings
    /// exist; and every group has settings, in the reference in the declared order.
    #[test]
    fn every_setting_is_documented_completely() {
        let all: Vec<&Setting> = SETTINGS.iter().chain(OTHER_SETTINGS).collect();
        let mut names: Vec<&str> = all.iter().map(|x| x.name).collect();
        names.sort_unstable();
        let before = names.len();
        names.dedup();
        assert_eq!(names.len(), before, "a setting is declared twice");
        for x in &all {
            for (field, text) in [
                ("what", x.what),
                ("required", x.required),
                ("values", x.values),
                ("example", x.example),
                ("wrong", x.wrong),
            ] {
                assert!(!text.trim().is_empty(), "{}: {field} is empty", x.name);
            }
            for r in x.related {
                assert!(*r != x.name, "{} names itself as related", x.name);
                assert!(
                    all.iter().any(|y| y.name == *r),
                    "{}: related {r} is not a setting",
                    x.name
                );
            }
        }
        let doc = markdown();
        let mut at = 0;
        for g in Group::ALL {
            assert!(all.iter().any(|x| x.group == g), "{g:?} has no settings");
            let heading = format!("\n## {}\n", g.title());
            let found = doc[at..]
                .find(&heading)
                .unwrap_or_else(|| panic!("{heading:?} missing or out of order"));
            at += found + heading.len();
        }
        for x in &all {
            assert!(doc.contains(&format!("\n### `{}`\n", x.name)), "{}", x.name);
        }
    }

    #[test]
    fn group_anchors_follow_the_heading_rule() {
        assert_eq!(
            anchor("Logs, metrics and traces"),
            "logs-metrics-and-traces"
        );
        assert_eq!(anchor("Sign-in"), "sign-in");
        assert_eq!(anchor("Incus connection"), "incus-connection");
    }

    /// Every `APELORA_*` name the services read is in [`SETTINGS`], so a new setting cannot be
    /// missing from the Administration page.
    #[test]
    fn every_setting_the_services_read_is_listed() {
        let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
        let mut missing = Vec::new();
        let mut files = Vec::new();
        for dir in [
            "services/control-plane/src",
            "services/deployment-worker/src",
            "crates/incus-adapter/src",
            "crates/persistence/src",
            "crates/metrics/src",
            "crates/telemetry/src",
            "crates/tls/src",
        ] {
            let mut stack = vec![std::path::PathBuf::from(root).join(dir)];
            while let Some(d) = stack.pop() {
                for e in std::fs::read_dir(&d).expect("dir").flatten() {
                    let p = e.path();
                    if p.is_dir() {
                        stack.push(p);
                    } else if p.extension().is_some_and(|x| x == "rs")
                        && !p.to_string_lossy().contains("test")
                    {
                        files.push(p);
                    }
                }
            }
        }
        for f in files {
            let text = std::fs::read_to_string(&f).expect("read");
            let text = text.split("#[cfg(test)]").next().unwrap_or("");
            for (i, _) in text.match_indices("\"APELORA_") {
                let name: String = text[i + 1..]
                    .chars()
                    .take_while(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || *c == '_')
                    .collect();
                // Prefixes assembled at run time (`APELORA_RATE_LIMIT_{name}_PER_MIN`) and the
                // build-time commit are covered by their full names or are not run-time settings.
                let partial = name.ends_with('_') || text[i + 1 + name.len()..].starts_with('{');
                if partial || name == "APELORA_BUILD_COMMIT" {
                    continue;
                }
                if !SETTINGS
                    .iter()
                    .chain(OTHER_SETTINGS)
                    .any(|d| d.name == name)
                {
                    missing.push(format!("{name} ({})", f.display()));
                }
            }
        }
        missing.sort();
        missing.dedup();
        assert!(
            missing.is_empty(),
            "add these to settings::SETTINGS: {missing:#?}"
        );
    }
}
