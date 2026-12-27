// SPDX-License-Identifier: AGPL-3.0-only
//! The error codes each operation can answer, by status, for the OpenAPI document: the
//! [`super::ErrorResponses`] modifier documents every status listed here and names its codes, so a
//! client knows which `error.code` values to handle. The codes the middleware can answer on any
//! request ([`EVERY_OPERATION`], [`CHANGES`], [`SIGNED_IN`]) and the path and query extractors' refusal of a
//! malformed parameter ([`PARAMETERS`]) are added there and not repeated here.
//! Read from the handlers and the helpers they call; update it with the handler. The tests keep the
//! table to operations that exist and codes the handlers use, give each code one status, and, in
//! every request test, fail on an error the document does not list ([`honest`]).

pub(super) type Codes = &'static [(&'static str, &'static [&'static str])];

/// What the middleware can answer on every operation: the rate limits (`rate_limit`).
pub(super) const EVERY_OPERATION: Codes = &[("429", &["rate_limited"])];

/// What the middleware can answer on every operation that changes something, while the database's
/// standby is away (`standby`).
pub(super) const CHANGES: Codes = &[("503", &["changes_wait"])];

/// What the middleware can answer on every operation outside the public routes: `authenticate`
/// (no credential or an unknown one, a disabled account, a legacy token with an unknown role, and
/// the database it reads every credential from) and the route gate.
pub(super) const SIGNED_IN: Codes = &[
    ("401", &["invalid_token", "unauthenticated"]),
    ("403", &["account_disabled", "forbidden"]),
    ("500", &["store_error"]),
    ("503", &["store_unavailable"]),
];

/// What an operation with a path parameter, or a query parameter that can be malformed, can answer:
/// [`super::extract`] refuses a value it cannot read as the handler's type.
pub(super) const PARAMETERS: Codes = &[("400", &["invalid_request"])];

/// An Incus refusal or failure, as `From<AdapterError>` maps it: what an operation that reads or
/// changes Incus can answer with 502.
const INCUS: &[&str] = &[
    "incus_api_error",
    "incus_authentication",
    "incus_bad_response",
    "incus_not_found",
    "incus_unreachable",
    "incus_unsupported_capability",
];

/// [`INCUS`], and a file that did not arrive.
const FILE_COPY: &[&str] = &[
    "file_copy_failed",
    "incus_api_error",
    "incus_authentication",
    "incus_bad_response",
    "incus_not_found",
    "incus_unreachable",
    "incus_unsupported_capability",
];

pub(super) const ERROR_CODES: &[(&str, Codes)] = &[
    (
        "acknowledge_alert",
        &[
            ("400", &["invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            ("409", &["already_acknowledged", "not_firing"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "add_group_member",
        &[
            ("403", &["forbidden", "membership_refused", "mfa_required"]),
            ("404", &["not_found"]),
            ("409", &["last_super_admin", "managed_by_provider"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "add_sector",
        &[
            ("400", &["invalid_request", "invalid_sector"]),
            ("403", &["forbidden", "mfa_required"]),
            ("409", &["already_exists"]),
            ("500", &["internal", "invalid_place"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "admit_machine",
        &[
            ("400", &["invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            ("409", &["admission_blocked", "not_a_member"]),
            ("502", INCUS),
            (
                "503",
                &["cluster_admin_not_configured", "database_not_configured"],
            ),
        ],
    ),
    (
        "alert_channels",
        &[
            ("403", &["forbidden", "mfa_required"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "alert_history",
        &[
            ("400", &["invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "alert_rules",
        &[
            ("403", &["forbidden", "mfa_required"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "alerts",
        &[
            ("403", &["forbidden", "mfa_required"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "application",
        &[
            ("400", &["invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            ("503", &["database_not_configured", "sector_not_configured"]),
        ],
    ),
    (
        "application_access",
        &[
            ("400", &["invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "application_draft",
        &[
            ("400", &["invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["no_draft", "not_found"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "application_events",
        &[
            ("400", &["invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "application_networks",
        &[
            ("403", &["forbidden", "mfa_required"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "application_operation",
        &[
            ("400", &["invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "application_operations",
        &[
            ("400", &["invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "application_secrets",
        &[
            ("400", &["invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "application_sectors",
        &[
            ("400", &["invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
            ("409", &["project_mismatch"]),
            ("500", &["invalid_place"]),
        ],
    ),
    (
        "application_status",
        &[
            ("400", &["invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            ("502", INCUS),
            ("503", &["sector_not_configured"]),
        ],
    ),
    (
        "application_version",
        &[
            ("400", &["invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "application_versions",
        &[
            ("400", &["invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "application_volumes",
        &[
            ("400", &["invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            ("502", INCUS),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "applications",
        &[
            ("403", &["forbidden", "mfa_required"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "approvals",
        &[
            ("403", &["forbidden", "mfa_required"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "approve_approval",
        &[
            (
                "403",
                &[
                    "approval_needs_a_person",
                    "forbidden",
                    "mfa_required",
                    "self_approval",
                ],
            ),
            ("404", &["not_found"]),
            ("409", &["approval_invalid"]),
            ("410", &["approval_expired"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "approve_machine",
        &[
            ("400", &["invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            (
                "409",
                &[
                    "already_a_member",
                    "approval_invalid",
                    "approval_pending",
                    "approval_required",
                ],
            ),
            ("502", INCUS),
            (
                "503",
                &["cluster_admin_not_configured", "database_not_configured"],
            ),
        ],
    ),
    (
        "archive_application",
        &[
            ("400", &["invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            ("409", &["still_running"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "assignments",
        &[
            ("400", &["invalid_request"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "audit",
        &[
            ("400", &["invalid_request"]),
            ("403", &["forbidden"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "audit_export",
        &[
            ("400", &["invalid_request"]),
            ("403", &["forbidden"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "back_up_volume",
        &[
            ("400", &["invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            ("409", &["backup_pool_missing"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "cancel_approval",
        &[
            ("403", &["forbidden"]),
            ("404", &["not_found"]),
            ("409", &["approval_invalid"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "cancel_job",
        &[
            ("400", &["invalid_request"]),
            ("403", &["forbidden", "mfa_required", "project_not_allowed"]),
            ("404", &["not_found"]),
            ("409", &["job_finished"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "capacity",
        &[("403", &["forbidden", "mfa_required"]), ("502", INCUS)],
    ),
    (
        "change_cluster_settings",
        &[
            ("400", &["invalid_request", "invalid_setting"]),
            ("403", &["forbidden", "mfa_required"]),
            (
                "409",
                &["approval_invalid", "approval_required", "nothing_to_change"],
            ),
            ("502", INCUS),
            (
                "503",
                &["cluster_admin_not_configured", "database_not_configured"],
            ),
        ],
    ),
    (
        "change_password",
        &[
            (
                "400",
                &["invalid_request", "weak_password", "wrong_password"],
            ),
            ("409", &["account_locked", "not_a_local_account"]),
            ("500", &["internal"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "change_sector",
        &[
            ("400", &["invalid_request", "invalid_sector"]),
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            ("500", &["invalid_place"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "change_state",
        &[
            ("400", &["invalid_request"]),
            ("403", &["forbidden", "mfa_required", "project_not_allowed"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "check_directory",
        &[
            ("400", &["invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
        ],
    ),
    (
        "check_identity_provider",
        &[
            ("400", &["invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
            ("502", &["provider_unreachable"]),
        ],
    ),
    (
        "cluster",
        &[("403", &["forbidden", "mfa_required"]), ("502", INCUS)],
    ),
    (
        "cluster_groups",
        &[("403", &["forbidden", "mfa_required"]), ("502", INCUS)],
    ),
    (
        "cluster_members",
        &[
            ("500", &["invalid_place"]),
            ("502", INCUS),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "cluster_recovery",
        &[("403", &["forbidden", "mfa_required"]), ("502", INCUS)],
    ),
    (
        "cluster_settings",
        &[("502", INCUS), ("503", &["cluster_admin_not_configured"])],
    ),
    (
        "complete_password_setup",
        &[
            (
                "400",
                &["invalid_request", "setup_invalid", "weak_password"],
            ),
            ("500", &["internal", "store_error"]),
            ("503", &["database_not_configured", "store_unavailable"]),
        ],
    ),
    (
        "confirm_fenced",
        &[
            ("400", &["confirmation_mismatch", "invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            (
                "409",
                &[
                    "approval_invalid",
                    "approval_required",
                    "member_not_offline",
                ],
            ),
            ("502", INCUS),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "confirm_second_factor",
        &[
            ("400", &["invalid_request", "wrong_code", "wrong_password"]),
            (
                "409",
                &[
                    "account_locked",
                    "not_a_local_account",
                    "second_factor_off",
                    "second_factor_on",
                ],
            ),
            ("500", &["internal"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "copy_file_in",
        &[
            ("400", &["invalid_request"]),
            (
                "403",
                &["forbidden", "mfa_required", "personal_token_refused"],
            ),
            ("404", &["not_found"]),
            (
                "409",
                &[
                    "approval_invalid",
                    "approval_required",
                    "file_exists",
                    "file_unavailable",
                    "instance_state_unknown",
                    "session_unavailable",
                    "too_many_sessions",
                ],
            ),
            ("413", &["file_too_large"]),
            ("502", FILE_COPY),
            (
                "503",
                &[
                    "console_disabled",
                    "database_not_configured",
                    "file_copy_disabled",
                ],
            ),
        ],
    ),
    (
        "copy_file_out",
        &[
            ("400", &["invalid_request"]),
            (
                "403",
                &["forbidden", "mfa_required", "personal_token_refused"],
            ),
            ("404", &["file_not_found", "not_found"]),
            (
                "409",
                &[
                    "approval_invalid",
                    "approval_required",
                    "file_unavailable",
                    "instance_state_unknown",
                    "session_unavailable",
                    "too_many_sessions",
                ],
            ),
            ("413", &["file_too_large"]),
            ("502", FILE_COPY),
            (
                "503",
                &[
                    "console_disabled",
                    "database_not_configured",
                    "file_copy_disabled",
                ],
            ),
        ],
    ),
    (
        "create_alert_channel",
        &[
            ("400", &["invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
            ("409", &["already_exists"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "create_alert_silence",
        &[
            ("400", &["invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "create_application",
        &[
            ("400", &["invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            ("409", &["already_exists", "conflict", "draft_conflict"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "create_assignment",
        &[
            ("400", &["invalid_request"]),
            ("403", &["assignment_refused", "forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            ("409", &["already_exists", "conflict", "user_disabled"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "create_directory",
        &[
            ("400", &["invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            (
                "409",
                &[
                    "already_exists",
                    "approval_invalid",
                    "approval_required",
                    "conflict",
                ],
            ),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "create_environment",
        &[
            ("400", &["invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            (
                "409",
                &[
                    "already_exists",
                    "conflict",
                    "incus_project_exists",
                    "reserved_name",
                ],
            ),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "create_group",
        &[
            ("400", &["invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            ("409", &["already_exists", "conflict"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "create_identity_provider",
        &[
            ("400", &["invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
            (
                "409",
                &[
                    "already_exists",
                    "approval_invalid",
                    "approval_required",
                    "conflict",
                ],
            ),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "create_instance",
        &[
            ("400", &["invalid_request"]),
            ("403", &["forbidden", "mfa_required", "project_not_allowed"]),
            ("404", &["not_found"]),
            (
                "409",
                &[
                    "image_architecture_mismatch",
                    "incus_project_exists",
                    "quota_exceeded",
                ],
            ),
            (
                "503",
                &[
                    "database_not_configured",
                    "incus_project_not_ready",
                    "quota_unverifiable",
                ],
            ),
        ],
    ),
    (
        "create_join_token",
        &[
            ("400", &["invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
            ("409", &["approval_invalid", "approval_required"]),
            ("502", INCUS),
            (
                "503",
                &["cluster_admin_not_configured", "database_not_configured"],
            ),
        ],
    ),
    (
        "create_local_account",
        &[
            ("400", &["invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
            (
                "409",
                &["already_exists", "approval_invalid", "approval_required"],
            ),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "create_my_token",
        &[
            ("400", &["invalid_request"]),
            ("403", &["people_only"]),
            ("409", &["too_many_tokens"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "create_organization",
        &[
            ("400", &["invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
            ("409", &["already_exists"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "create_project",
        &[
            ("400", &["invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            ("409", &["already_exists", "conflict"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "create_role",
        &[
            ("400", &["invalid_request"]),
            ("403", &["forbidden", "mfa_required", "would_escalate"]),
            ("409", &["already_exists"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "create_service_identity",
        &[
            ("400", &["invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
            ("409", &["already_exists"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "create_token",
        &[
            ("400", &["invalid_request"]),
            (
                "403",
                &[
                    "approval_unavailable",
                    "forbidden",
                    "mfa_required",
                    "token_exceeds_caller",
                ],
            ),
            ("409", &["approval_invalid", "approval_required"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "database_backups",
        &[
            ("403", &["forbidden", "mfa_required"]),
            ("500", &["internal"]),
        ],
    ),
    (
        "delete_alert_channel",
        &[
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "delete_application_volume",
        &[
            ("400", &["confirmation_mismatch", "invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            (
                "409",
                &["approval_invalid", "approval_required", "volume_in_use"],
            ),
            ("502", INCUS),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "delete_directory",
        &[
            ("400", &["confirmation_mismatch", "invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            ("409", &["approval_invalid", "approval_required"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "delete_identity_provider",
        &[
            ("400", &["confirmation_mismatch", "invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            (
                "409",
                &[
                    "approval_invalid",
                    "approval_required",
                    "mfa_unavailable",
                    "would_lock_out",
                ],
            ),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "delete_instance",
        &[
            ("400", &["invalid_request"]),
            ("403", &["forbidden", "mfa_required", "project_not_allowed"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "delete_policy",
        &[
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "delete_role",
        &[
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            ("409", &["conflict"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "delete_volume_backup",
        &[
            ("400", &["confirmation_mismatch", "invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            ("409", &["approval_invalid", "approval_required"]),
            ("502", INCUS),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "delete_volume_snapshot",
        &[
            ("400", &["invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            ("502", INCUS),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "deploy_application",
        &[
            (
                "400",
                &["invalid_request", "sector_unsupported", "unknown_sector"],
            ),
            (
                "403",
                &[
                    "forbidden",
                    "mfa_required",
                    "project_not_allowed",
                    "sector_not_admitted",
                ],
            ),
            ("404", &["not_found"]),
            (
                "409",
                &[
                    "already_exists",
                    "archived",
                    "confirmation_required",
                    "conflict",
                    "incus_project_exists",
                    "network_not_allowed",
                    "not_published",
                    "operation_in_progress",
                    "plan_conflict",
                    "project_mismatch",
                    "quota_exceeded",
                    "secret_not_set",
                    "sector_mismatch",
                    "sector_not_ready",
                    "sector_quota_unsupported",
                    "service_range_exhausted",
                ],
            ),
            ("502", INCUS),
            (
                "503",
                &[
                    "database_not_configured",
                    "incus_project_not_ready",
                    "quota_unverifiable",
                    "sector_not_configured",
                ],
            ),
        ],
    ),
    ("directories", &[("403", &["forbidden", "mfa_required"])]),
    (
        "disable_service_identity",
        &[
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "disable_user",
        &[
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            ("409", &["last_super_admin", "self_lockout"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "effective_settings",
        &[("403", &["forbidden", "mfa_required"])],
    ),
    (
        "enable_service_identity",
        &[
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "enable_user",
        &[
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            ("409", &["last_super_admin", "self_lockout"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "end_alert_silence",
        &[
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "end_my_sign_in",
        &[
            ("403", &["people_only"]),
            ("404", &["not_found"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "end_remote_session",
        &[
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "end_sign_in",
        &[
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "environments",
        &[
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "evacuate_member",
        &[
            ("400", &["confirmation_mismatch", "invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            (
                "409",
                &[
                    "approval_invalid",
                    "approval_required",
                    "evacuation_blocked",
                ],
            ),
            ("502", INCUS),
            (
                "503",
                &["cluster_admin_not_configured", "database_not_configured"],
            ),
        ],
    ),
    (
        "generate_application_secret",
        &[
            ("400", &["invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            ("409", &["secret_exists"]),
            ("500", &["secret_not_sealed"]),
            (
                "503",
                &["database_not_configured", "secret_store_not_configured"],
            ),
        ],
    ),
    (
        "grant_emergency_access",
        &[
            ("400", &["invalid_request"]),
            ("403", &["assignment_refused", "mfa_required"]),
            ("404", &["not_found"]),
            (
                "409",
                &["already_exists", "conflict", "self_grant", "user_disabled"],
            ),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "group_members",
        &[
            ("403", &["forbidden", "mfa_required"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    ("groups", &[("503", &["database_not_configured"])]),
    (
        "grow_application_volume",
        &[
            ("400", &["invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            ("502", INCUS),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "health_components",
        &[("403", &["forbidden", "mfa_required"])],
    ),
    (
        "health_servers",
        &[("403", &["forbidden", "mfa_required"]), ("502", INCUS)],
    ),
    (
        "export_volume_backup",
        &[
            ("400", &["invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            (
                "409",
                &[
                    "approval_invalid",
                    "approval_required",
                    "export_not_configured",
                ],
            ),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "identity_audit",
        &[
            ("400", &["invalid_request"]),
            ("403", &["forbidden"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    ("image_mirrors", &[("403", &["forbidden", "mfa_required"])]),
    (
        "lookup_image",
        &[
            ("400", &["invalid_request", "registry_not_listed"]),
            ("403", &["forbidden"]),
            ("404", &["image_not_found"]),
            (
                "502",
                &[
                    "image_unusable",
                    "registry_account_refused",
                    "registry_unreachable",
                ],
            ),
            ("503", &["secret_store_not_configured"]),
        ],
    ),
    (
        "registry_accounts",
        &[
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "set_registry_account",
        &[
            ("400", &["invalid_request", "registry_not_listed"]),
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            ("429", &["rate_limited"]),
            ("500", &["secret_not_sealed"]),
            ("502", &["registry_account_refused", "registry_unreachable"]),
            (
                "503",
                &["database_not_configured", "secret_store_not_configured"],
            ),
        ],
    ),
    (
        "remove_registry_account",
        &[
            ("400", &["confirmation_mismatch", "invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "import_volume_export",
        &[
            ("400", &["confirmation_mismatch", "invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            (
                "409",
                &[
                    "approval_invalid",
                    "approval_required",
                    "backup_pool_missing",
                ],
            ),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "incus_projects",
        &[("403", &["forbidden", "mfa_required"]), ("502", INCUS)],
    ),
    (
        "instance_console_log",
        &[
            ("400", &["invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            ("502", INCUS),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "instance_log",
        &[
            ("400", &["invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            ("502", INCUS),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "instance_logs",
        &[
            ("400", &["invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            ("502", INCUS),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "instance_page",
        &[
            ("400", &["invalid_request"]),
            ("403", &["forbidden", "mfa_required", "project_not_allowed"]),
            ("404", &["not_found"]),
            ("502", INCUS),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "instances",
        &[("403", &["forbidden", "mfa_required"]), ("502", INCUS)],
    ),
    (
        "job",
        &[
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "job_detail",
        &[
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "jobs",
        &[
            ("400", &["invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "join_tokens",
        &[
            ("403", &["forbidden", "mfa_required"]),
            ("502", INCUS),
            ("503", &["cluster_admin_not_configured"]),
        ],
    ),
    (
        "lookup_user",
        &[
            ("400", &["invalid_request"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "maas_commission",
        &[
            ("400", &["confirmation_mismatch", "invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            ("500", &["store_error"]),
            ("502", &["provisioner_unavailable"]),
            (
                "503",
                &["database_not_configured", "provisioner_not_configured"],
            ),
        ],
    ),
    (
        "maas_deploy",
        &[
            ("400", &["confirmation_mismatch", "invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            ("409", &["still_a_member"]),
            ("500", &["store_error"]),
            ("502", &["provisioner_unavailable"]),
            (
                "503",
                &[
                    "cluster_admin_not_configured",
                    "database_not_configured",
                    "provisioner_not_configured",
                ],
            ),
        ],
    ),
    (
        "maas_machines",
        &[
            ("403", &["forbidden", "mfa_required"]),
            ("502", &["provisioner_unavailable"]),
        ],
    ),
    (
        "maas_release",
        &[
            ("400", &["confirmation_mismatch", "invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            (
                "409",
                &["approval_invalid", "approval_required", "still_a_member"],
            ),
            ("500", &["store_error"]),
            ("502", &["provisioner_unavailable"]),
            (
                "503",
                &[
                    "cluster_admin_not_configured",
                    "database_not_configured",
                    "provisioner_not_configured",
                ],
            ),
        ],
    ),
    (
        "maas_test",
        &[
            ("400", &["confirmation_mismatch", "invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            ("409", &["machine_in_use"]),
            ("500", &["store_error"]),
            ("502", &["provisioner_unavailable"]),
            (
                "503",
                &["database_not_configured", "provisioner_not_configured"],
            ),
        ],
    ),
    (
        "machines",
        &[
            ("502", INCUS),
            (
                "503",
                &["cluster_admin_not_configured", "database_not_configured"],
            ),
        ],
    ),
    ("metrics", &[("403", &["forbidden", "mfa_required"])]),
    ("monitoring", &[("403", &["forbidden", "mfa_required"])]),
    (
        "move_instance",
        &[
            ("400", &["confirmation_mismatch", "invalid_request"]),
            ("403", &["forbidden", "mfa_required", "project_not_allowed"]),
            ("404", &["not_found"]),
            ("409", &["move_blocked"]),
            ("502", INCUS),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "my_sign_ins",
        &[
            ("403", &["people_only"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "my_tokens",
        &[
            ("403", &["people_only"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "network_settings",
        &[("403", &["forbidden", "mfa_required"]), ("502", INCUS)],
    ),
    (
        "networks",
        &[("403", &["forbidden", "mfa_required"]), ("502", INCUS)],
    ),
    (
        "open_remote_session",
        &[
            ("400", &["invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            (
                "409",
                &[
                    "approval_invalid",
                    "approval_required",
                    "instance_state_unknown",
                    "session_unavailable",
                    "too_many_sessions",
                ],
            ),
            (
                "503",
                &[
                    "console_disabled",
                    "database_not_configured",
                    "no_randomness",
                ],
            ),
        ],
    ),
    (
        "operate_application",
        &[
            ("400", &["invalid_request"]),
            ("403", &["forbidden", "mfa_required", "project_not_allowed"]),
            ("404", &["not_found"]),
            (
                "409",
                &[
                    "action_not_available",
                    "already_running",
                    "already_stopped",
                    "confirmation_required",
                    "member_unreachable",
                    "migration_blocked",
                    "not_deployed",
                    "nothing_deployed",
                    "nothing_to_do",
                    "operation_in_progress",
                    "sector_operation_unsupported",
                ],
            ),
            ("502", &["incus_unreachable"]),
            ("503", &["database_not_configured", "sector_not_configured"]),
        ],
    ),
    ("organizations", &[("503", &["database_not_configured"])]),
    (
        "orphan_volumes",
        &[
            ("403", &["forbidden", "mfa_required"]),
            ("502", INCUS),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "personal_tokens",
        &[
            ("403", &["forbidden", "mfa_required"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "plan_application",
        &[
            (
                "400",
                &["invalid_request", "sector_unsupported", "unknown_sector"],
            ),
            (
                "403",
                &[
                    "forbidden",
                    "mfa_required",
                    "project_not_allowed",
                    "sector_not_admitted",
                ],
            ),
            (
                "409",
                &[
                    "project_mismatch",
                    "secret_not_set",
                    "sector_mismatch",
                    "sector_not_ready",
                    "sector_quota_unsupported",
                ],
            ),
            ("502", INCUS),
            ("503", &["quota_unverifiable", "sector_not_configured"]),
        ],
    ),
    (
        "policies",
        &[
            ("403", &["forbidden", "mfa_required"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "preflight",
        &[("403", &["forbidden", "mfa_required"]), ("502", INCUS)],
    ),
    (
        "prepare_incus_project",
        &[
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            ("409", &["incus_project_exists"]),
            (
                "503",
                &["cluster_admin_not_configured", "database_not_configured"],
            ),
        ],
    ),
    (
        "preview_application_migration",
        &[
            ("400", &["invalid_request"]),
            ("403", &["forbidden", "mfa_required", "project_not_allowed"]),
            ("404", &["not_found"]),
            ("409", &["not_deployed", "sector_operation_unsupported"]),
            ("502", INCUS),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "preview_assignment",
        &[
            ("400", &["invalid_request"]),
            ("403", &["forbidden"]),
            ("404", &["not_found"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "preview_evacuation",
        &[
            ("400", &["invalid_request"]),
            ("404", &["not_found"]),
            ("502", INCUS),
        ],
    ),
    (
        "preview_instance_move",
        &[
            ("400", &["invalid_request"]),
            ("403", &["forbidden", "mfa_required", "project_not_allowed"]),
            ("404", &["not_found"]),
            ("502", INCUS),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "preview_machine_admission",
        &[
            ("400", &["invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            ("409", &["not_a_member"]),
            ("502", INCUS),
            (
                "503",
                &["cluster_admin_not_configured", "database_not_configured"],
            ),
        ],
    ),
    (
        "preview_member_removal",
        &[
            ("400", &["invalid_request"]),
            ("404", &["not_found"]),
            ("502", INCUS),
        ],
    ),
    (
        "preview_volume_restore",
        &[
            ("400", &["invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            ("502", INCUS),
            ("503", &["database_not_configured"]),
        ],
    ),
    ("projects", &[("503", &["database_not_configured"])]),
    (
        "publish_application",
        &[
            ("400", &["invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["no_draft", "not_found"]),
            ("409", &["already_published"]),
            ("422", &["draft_invalid"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "quota",
        &[
            ("400", &["invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    ("readiness", &[("503", &["not_ready"])]),
    (
        "register_machine",
        &[
            ("400", &["invalid_request", "unknown_machine"]),
            ("403", &["forbidden", "mfa_required"]),
            ("409", &["already_exists"]),
            ("502", &["provisioner_unavailable"]),
            (
                "503",
                &[
                    "cluster_admin_not_configured",
                    "database_not_configured",
                    "provisioner_not_configured",
                ],
            ),
        ],
    ),
    (
        "reject_approval",
        &[
            (
                "403",
                &[
                    "approval_needs_a_person",
                    "forbidden",
                    "mfa_required",
                    "self_approval",
                ],
            ),
            ("404", &["not_found"]),
            ("409", &["approval_invalid"]),
            ("410", &["approval_expired"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "remote_sessions",
        &[("403", &["forbidden", "mfa_required"])],
    ),
    (
        "remove_application_secret",
        &[
            ("400", &["confirmation_mismatch", "invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "remove_group_member",
        &[
            ("403", &["forbidden", "membership_refused", "mfa_required"]),
            ("404", &["not_found"]),
            ("409", &["last_super_admin", "managed_by_provider"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "remove_machine",
        &[
            ("400", &["invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            (
                "409",
                &["approval_invalid", "approval_required", "still_a_member"],
            ),
            ("502", INCUS),
            (
                "503",
                &["cluster_admin_not_configured", "database_not_configured"],
            ),
        ],
    ),
    (
        "remove_member",
        &[
            ("400", &["confirmation_mismatch", "invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            (
                "409",
                &["approval_invalid", "approval_required", "removal_blocked"],
            ),
            ("502", INCUS),
            (
                "503",
                &["cluster_admin_not_configured", "database_not_configured"],
            ),
        ],
    ),
    (
        "remove_second_factor",
        &[
            ("400", &["invalid_request", "wrong_code", "wrong_password"]),
            (
                "409",
                &[
                    "account_locked",
                    "mfa_unavailable",
                    "not_a_local_account",
                    "second_factor_off",
                ],
            ),
            ("500", &["internal"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "remove_sector",
        &[
            ("400", &["confirmation_mismatch", "invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            ("409", &["sector_in_use"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "request_approval",
        &[
            ("400", &["invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
            ("409", &["too_many_open_requests"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "reset_local_account",
        &[
            ("400", &["invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            (
                "409",
                &[
                    "approval_invalid",
                    "approval_required",
                    "mfa_unavailable",
                    "self_reset",
                ],
            ),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "restore_application",
        &[
            ("400", &["invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            ("409", &["still_running"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "restore_member",
        &[
            ("400", &["confirmation_mismatch", "invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            ("502", INCUS),
            (
                "503",
                &["cluster_admin_not_configured", "database_not_configured"],
            ),
        ],
    ),
    (
        "restore_volume_backup",
        &[
            ("400", &["confirmation_mismatch", "invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            (
                "409",
                &["approval_invalid", "approval_required", "restore_blocked"],
            ),
            ("502", INCUS),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "restore_volume_snapshot",
        &[
            ("400", &["confirmation_mismatch", "invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            (
                "409",
                &[
                    "approval_invalid",
                    "approval_required",
                    "volume_in_use",
                    "volume_missing",
                ],
            ),
            ("502", INCUS),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "retry_job",
        &[
            ("400", &["invalid_request"]),
            ("403", &["forbidden", "mfa_required", "project_not_allowed"]),
            ("404", &["not_found"]),
            (
                "409",
                &[
                    "already_retried",
                    "approval_invalid",
                    "approval_required",
                    "not_failed",
                    "not_retryable",
                    "superseded",
                ],
            ),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "revoke_assignment",
        &[
            ("400", &["invalid_request"]),
            ("403", &["forbidden", "mfa_required", "revocation_refused"]),
            ("404", &["not_found"]),
            ("409", &["last_super_admin"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "revoke_join_token",
        &[
            ("400", &["invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            ("502", INCUS),
            (
                "503",
                &["cluster_admin_not_configured", "database_not_configured"],
            ),
        ],
    ),
    (
        "revoke_my_token",
        &[
            ("403", &["people_only"]),
            ("404", &["not_found"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "revoke_personal_token",
        &[
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "revoke_token",
        &[
            ("404", &["not_found"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    ("roles", &[("503", &["database_not_configured"])]),
    (
        "rotate_my_token",
        &[
            ("400", &["invalid_request"]),
            ("403", &["people_only"]),
            ("404", &["not_found"]),
            ("409", &["already_rotated", "too_many_tokens"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "save_application_draft",
        &[
            ("400", &["invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            ("409", &["draft_conflict"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "save_policy",
        &[
            ("400", &["approval_not_enforceable", "invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            ("409", &["conflict", "mfa_unavailable"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "second_factor",
        &[
            ("409", &["not_a_local_account"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "sectors",
        &[
            ("403", &["forbidden", "mfa_required"]),
            ("500", &["invalid_place"]),
        ],
    ),
    (
        "service_identities",
        &[
            ("403", &["forbidden", "mfa_required"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "set_api_tokens",
        &[
            ("400", &["invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
            (
                "409",
                &[
                    "approval_invalid",
                    "approval_required",
                    "locked_by_environment",
                    "would_lock_out",
                ],
            ),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "set_application_secret",
        &[
            ("400", &["invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            ("500", &["secret_not_sealed"]),
            (
                "503",
                &["database_not_configured", "secret_store_not_configured"],
            ),
        ],
    ),
    (
        "set_group_external",
        &[
            ("400", &["invalid_request"]),
            ("403", &["forbidden", "membership_refused", "mfa_required"]),
            ("404", &["not_found"]),
            ("409", &["already_exists"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "set_local_accounts",
        &[
            ("400", &["invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
            (
                "409",
                &[
                    "approval_invalid",
                    "approval_required",
                    "mfa_unavailable",
                    "would_lock_out",
                ],
            ),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "set_quota",
        &[
            ("400", &["invalid_request", "quota_above_parent"]),
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "set_volume_schedules",
        &[
            ("400", &["invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            ("409", &["backup_pool_missing"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "sign_in_settings",
        &[("403", &["forbidden", "mfa_required"])],
    ),
    (
        "sign_in_with_password",
        &[
            (
                "400",
                &[
                    "directory_unavailable",
                    "invalid_request",
                    "local_accounts_disabled",
                ],
            ),
            (
                "401",
                &[
                    "invalid_code",
                    "invalid_credentials",
                    "second_factor_required",
                ],
            ),
            ("403", &["account_disabled"]),
            ("500", &["store_error"]),
            ("502", &["directory_entry_unreadable"]),
            (
                "503",
                &[
                    "database_not_configured",
                    "directory_unreachable",
                    "store_unavailable",
                ],
            ),
        ],
    ),
    (
        "sign_ins",
        &[
            ("403", &["forbidden", "mfa_required"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    ("sign_out", &[("503", &["database_not_configured"])]),
    (
        "start_second_factor",
        &[
            ("400", &["invalid_request", "wrong_password"]),
            (
                "409",
                &["account_locked", "not_a_local_account", "second_factor_on"],
            ),
            ("500", &["internal"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "storage_pool_usage",
        &[("403", &["forbidden", "mfa_required"]), ("502", INCUS)],
    ),
    (
        "storage_volumes",
        &[
            ("403", &["forbidden", "mfa_required"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "support_bundle",
        &[
            ("403", &["forbidden", "mfa_required"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    ("system", &[("403", &["forbidden", "mfa_required"])]),
    (
        "take_volume_snapshot",
        &[
            ("400", &["invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            ("409", &["snapshots_not_allowed", "volume_missing"]),
            ("502", INCUS),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "tenancy",
        &[
            ("403", &["forbidden", "mfa_required"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "test_alert_channel",
        &[
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            ("409", &["channel_disabled"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    ("tokens", &[("503", &["database_not_configured"])]),
    (
        "update_alert_channel",
        &[
            ("400", &["invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            ("409", &["already_exists"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "update_alert_rule",
        &[
            ("400", &["invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "update_application",
        &[
            ("400", &["invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "update_directory",
        &[
            ("400", &["invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            (
                "409",
                &[
                    "already_exists",
                    "approval_invalid",
                    "approval_required",
                    "conflict",
                ],
            ),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "update_identity_provider",
        &[
            ("400", &["invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            (
                "409",
                &[
                    "already_exists",
                    "approval_invalid",
                    "approval_required",
                    "conflict",
                    "mfa_unavailable",
                    "would_lock_out",
                ],
            ),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "upgrade_cluster",
        &[
            ("400", &["confirmation_mismatch", "invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            (
                "409",
                &[
                    "approval_invalid",
                    "approval_required",
                    "evacuation_blocked",
                    "no_upgrade",
                    "not_upgraded",
                    "upgrade_blocked",
                    "upgrade_in_progress",
                    "upgrade_step",
                ],
            ),
            ("502", INCUS),
            (
                "503",
                &["cluster_admin_not_configured", "database_not_configured"],
            ),
        ],
    ),
    (
        "users",
        &[
            ("403", &["forbidden", "mfa_required"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "volume_backups",
        &[
            ("400", &["invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "volume_exports",
        &[
            ("400", &["invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            ("503", &["database_not_configured"]),
        ],
    ),
    (
        "volume_snapshots",
        &[
            ("400", &["invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            ("502", INCUS),
            ("503", &["database_not_configured"]),
        ],
    ),
    ("whoami", &[("403", &["forbidden", "mfa_required"])]),
    (
        "withdraw_machine_approval",
        &[
            ("400", &["invalid_request"]),
            ("403", &["forbidden", "mfa_required"]),
            ("404", &["not_found"]),
            ("502", INCUS),
            (
                "503",
                &["cluster_admin_not_configured", "database_not_configured"],
            ),
        ],
    ),
];

/// The personal-token refusal of the route gate, on the routes it applies to.
const PERSONAL_TOKEN_REFUSED: Codes = &[("403", &["personal_token_refused"])];

/// The operation and route an error is listed for: `method` on the route `path`, and whether a
/// parameter of it can be refused (see [`refusable`]).
#[derive(Clone, Copy)]
pub(super) struct Op<'a> {
    pub operation: &'a str,
    pub method: &'a str,
    pub path: &'a str,
    pub parameters: bool,
}

/// Whether [`super::extract`] can refuse this parameter: any path parameter (a typed one that does
/// not parse, or text that is not UTF-8), and a query parameter that is required or is not free
/// text (a number, a flag, a UUID, a date, a choice).
pub(super) fn refusable(p: &utoipa::openapi::RefOr<utoipa::openapi::path::Parameter>) -> bool {
    use utoipa::openapi::path::ParameterIn;
    use utoipa::openapi::schema::{Schema, SchemaType, Type};
    use utoipa::openapi::{RefOr, Required};
    // A shared parameter the document only refers to: assume it can be refused.
    let RefOr::T(p) = p else { return true };
    let free_text = match &p.schema {
        Some(RefOr::T(Schema::Object(o))) => {
            let text = match &o.schema_type {
                SchemaType::Type(t) => *t == Type::String,
                SchemaType::Array(ts) => ts.iter().all(|t| matches!(t, Type::String | Type::Null)),
                SchemaType::AnyValue => false,
            };
            text && o.format.is_none() && o.enum_values.is_none()
        }
        _ => false,
    };
    match p.parameter_in {
        ParameterIn::Path => true,
        ParameterIn::Query => p.required == Required::True || !free_text,
        _ => false,
    }
}

/// Everything `op` can answer, by status: its handler's codes from the table and the middleware's
/// and the extractors'.
fn listed_for(op: Op<'_>) -> Vec<Codes> {
    let Op {
        operation,
        method,
        path,
        parameters,
    } = op;
    let mut out = vec![EVERY_OPERATION];
    if method != "GET" {
        out.push(CHANGES);
    }
    if !super::rate_limit::is_public_path(path) {
        out.push(SIGNED_IN);
    }
    if parameters {
        out.push(PARAMETERS);
    }
    if super::account::REFUSED_TO_PERSONAL_TOKENS.contains(&(method, path)) {
        out.push(PERSONAL_TOKEN_REFUSED);
    }
    out.extend(
        ERROR_CODES
            .iter()
            .filter(|(op, _)| *op == operation)
            .map(|(_, by)| *by),
    );
    out
}

/// The error statuses `op` can answer.
pub(super) fn statuses(op: Op<'_>) -> Vec<&'static str> {
    let mut out: Vec<&str> = listed_for(op)
        .into_iter()
        .flat_map(|by| by.iter().map(|(s, _)| *s))
        .collect();
    out.sort_unstable();
    out.dedup();
    out
}

/// The codes `op` can answer with `status`, sorted.
pub(super) fn codes(op: Op<'_>, status: &str) -> Vec<&'static str> {
    let mut out: Vec<&str> = listed_for(op)
        .into_iter()
        .flat_map(|by| by.iter().filter(|(s, _)| *s == status))
        .flat_map(|(_, c)| c.iter().copied())
        .collect();
    out.sort_unstable();
    out.dedup();
    out
}

/// In tests only, every request through [`super::router`] passes this layer: an error answered
/// with an `error.code` that the API document does not list for that operation and status fails
/// the test that made the request, so the document follows the code paths the tests reach. An error
/// without a code (the framework's plain text) from a documented operation fails it too; only
/// routes the document does not describe are left alone.
#[cfg(test)]
pub(super) mod honest {
    use std::collections::BTreeMap;
    use std::sync::OnceLock;

    use axum::extract::Request;
    use axum::middleware::Next;
    use axum::response::Response;
    use utoipa::OpenApi;

    struct Route {
        method: &'static str,
        /// `None` for a path parameter.
        segments: Vec<Option<String>>,
        operation: String,
        /// The documented error statuses, with the codes each description lists.
        errors: BTreeMap<String, Vec<String>>,
    }

    fn routes() -> &'static [Route] {
        static ROUTES: OnceLock<Vec<Route>> = OnceLock::new();
        ROUTES.get_or_init(|| {
            let api = super::super::ApiDoc::openapi();
            let mut out = Vec::new();
            for (path, item) in &api.paths.paths {
                for (method, op) in [
                    ("GET", &item.get),
                    ("PUT", &item.put),
                    ("POST", &item.post),
                    ("DELETE", &item.delete),
                    ("PATCH", &item.patch),
                ] {
                    let Some(op) = op else { continue };
                    let errors = op
                        .responses
                        .responses
                        .iter()
                        .filter(|(s, _)| s.as_str() >= "400")
                        .map(|(s, r)| {
                            let utoipa::openapi::RefOr::T(r) = r else {
                                return (s.clone(), Vec::new());
                            };
                            (s.clone(), listed(&r.description))
                        })
                        .collect();
                    out.push(Route {
                        method,
                        segments: path
                            .split('/')
                            .map(|s| (!s.starts_with('{')).then(|| s.to_owned()))
                            .collect(),
                        operation: op.operation_id.clone().unwrap_or_default(),
                        errors,
                    });
                }
            }
            out
        })
    }

    /// The codes a response description lists after "`error.code`:".
    pub(super) fn listed(description: &str) -> Vec<String> {
        description
            .split_once("`error.code`:")
            .map(|(_, list)| {
                list.split('`')
                    .skip(1)
                    .step_by(2)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The documented operation `method path` reaches: of the matching routes, the one with the
    /// most fixed segments (`/jobs/{id}/detail` before `/jobs/{id}/{x}`).
    fn route(method: &str, path: &str) -> Option<&'static Route> {
        let parts: Vec<&str> = path.split('/').collect();
        routes()
            .iter()
            .filter(|r| r.method == method && r.segments.len() == parts.len())
            .filter(|r| {
                r.segments
                    .iter()
                    .zip(&parts)
                    .all(|(s, p)| s.as_deref().is_none_or(|s| s == *p))
            })
            .max_by_key(|r| r.segments.iter().filter(|s| s.is_some()).count())
    }

    /// What is wrong with answering `status` and `code` (`None`: no error body with a code) to
    /// `method path`, if anything.
    pub(super) fn undocumented(
        method: &str,
        path: &str,
        status: &str,
        code: Option<&str>,
    ) -> Option<String> {
        let r = route(method, path)?;
        let Some(code) = code else {
            return Some(format!(
                "{} ({method} {path}) answered {status} without the error body and a code",
                r.operation
            ));
        };
        let Some(codes) = r.errors.get(status) else {
            return Some(format!(
                "{} ({method} {path}) answered {status} `{code}`, but its document has no {status}",
                r.operation
            ));
        };
        (!codes.iter().any(|c| c == code)).then(|| {
            format!(
                "{} ({method} {path}) answered {status} `{code}`, but its document lists only {codes:?} for {status}",
                r.operation
            )
        })
    }

    pub(in super::super) async fn check(req: Request, next: Next) -> Response {
        let method = req.method().as_str().to_owned();
        let path = req.uri().path().to_owned();
        let res = next.run(req).await;
        let code = res
            .extensions()
            .get::<super::super::requests::ErrorCode>()
            .map(|e| e.code);
        if (res.status().is_client_error() || res.status().is_server_error())
            && let Some(problem) = undocumented(&method, &path, res.status().as_str(), code)
        {
            panic!("the API document is not honest: {problem}");
        }
        res
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use utoipa::OpenApi;

    use super::*;

    /// Codes no documented operation answers: the terminal's websocket (`sessions::connect`), which
    /// is authenticated by its ticket; the route gate's refusal of a route without a rule, which a
    /// test keeps from happening (`identity_tests`); and the Incus adapter's configuration errors,
    /// which stop the control plane at start (a sector's answer `sector_not_configured`, and the
    /// tenancy and terminal calls turn theirs into their own codes).
    const NOT_IN_THE_DOCUMENT: &[&str] = &[
        "incus_invalid_config",
        "incus_not_configured",
        "origin_not_allowed",
        "route_not_authorizable",
        "ticket_invalid",
        "ticket_required",
    ];

    /// The shipping sources (no tests) of the control plane and the crates.
    fn sources(dir: &std::path::Path, out: &mut String) {
        for entry in std::fs::read_dir(dir).expect("read dir").flatten() {
            let path = entry.path();
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            if path.is_dir() {
                if name != "tests" {
                    sources(&path, out);
                }
            } else if name.ends_with(".rs")
                && name != "error_codes.rs"
                && name != "tests.rs"
                && !name.ends_with("_tests.rs")
            {
                out.push_str(&std::fs::read_to_string(&path).expect("read"));
                out.push('\n');
            }
        }
    }

    fn all_sources() -> String {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut code = String::new();
        sources(&root.join("src"), &mut code);
        sources(&root.join("../../crates"), &mut code);
        code
    }

    fn code_at(s: &str) -> Option<String> {
        let code: String = s
            .chars()
            .take_while(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == '_')
            .collect();
        (!code.is_empty() && s[code.len()..].starts_with('"')).then_some(code)
    }

    /// Every `StatusCode::X, "code"` pair in `source` (an `ApiError::new`, or a status and a code
    /// chosen together) and every `conflict("code", …)` helper (409), as (code, status).
    fn answered(source: &str) -> Vec<(String, u16)> {
        let flat = source.split_whitespace().collect::<Vec<_>>().join(" ");
        let mut out = Vec::new();
        for (i, _) in flat.match_indices("StatusCode::") {
            let rest = &flat[i + "StatusCode::".len()..];
            let name: String = rest
                .chars()
                .take_while(|c| c.is_ascii_uppercase() || *c == '_')
                .collect();
            let Some(code) = rest[name.len()..]
                .strip_prefix(',')
                .map(str::trim_start)
                .and_then(|r| r.strip_prefix('"'))
                .and_then(code_at)
            else {
                continue;
            };
            if let Some(status) = error_status(&name) {
                out.push((code, status));
            }
        }
        for (i, _) in flat.match_indices("conflict(") {
            let before = flat[..i].chars().next_back().unwrap_or(' ');
            if before.is_ascii_alphanumeric() || before == '_' {
                continue;
            }
            let after = flat[i + "conflict(".len()..].trim_start();
            if let Some(code) = after.strip_prefix('"').and_then(code_at) {
                out.push((code, 409));
            }
        }
        out
    }

    /// The number of an error status by its name; `None` for a success.
    fn error_status(name: &str) -> Option<u16> {
        use axum::http::StatusCode as S;
        if matches!(name, "OK" | "CREATED" | "ACCEPTED" | "NO_CONTENT" | "X") {
            return None;
        }
        let status = match name {
            "BAD_REQUEST" => S::BAD_REQUEST,
            "UNAUTHORIZED" => S::UNAUTHORIZED,
            "FORBIDDEN" => S::FORBIDDEN,
            "NOT_FOUND" => S::NOT_FOUND,
            "CONFLICT" => S::CONFLICT,
            "GONE" => S::GONE,
            "PAYLOAD_TOO_LARGE" => S::PAYLOAD_TOO_LARGE,
            "UNPROCESSABLE_ENTITY" => S::UNPROCESSABLE_ENTITY,
            "TOO_MANY_REQUESTS" => S::TOO_MANY_REQUESTS,
            "INTERNAL_SERVER_ERROR" => S::INTERNAL_SERVER_ERROR,
            "BAD_GATEWAY" => S::BAD_GATEWAY,
            "SERVICE_UNAVAILABLE" => S::SERVICE_UNAVAILABLE,
            "GATEWAY_TIMEOUT" => S::GATEWAY_TIMEOUT,
            other => panic!("add StatusCode::{other} to error_status"),
        };
        Some(status.as_u16())
    }

    /// The status of each documented code, from the table and the middleware's lists; fails on a
    /// code documented with two statuses.
    fn documented_status() -> BTreeMap<&'static str, &'static str> {
        let mut status_of: BTreeMap<&str, &str> = BTreeMap::new();
        let shared = [
            ("middleware", EVERY_OPERATION),
            ("middleware", CHANGES),
            ("middleware", SIGNED_IN),
            ("middleware", PERSONAL_TOKEN_REFUSED),
            ("extractors", PARAMETERS),
        ];
        let table = ERROR_CODES.iter().map(|(op, by)| (*op, *by));
        for (op, by) in shared.into_iter().chain(table) {
            for (status, codes) in by {
                for c in *codes {
                    let first = *status_of.entry(c).or_insert(status);
                    assert_eq!(
                        first, *status,
                        "{op}: {c} is answered with {first} elsewhere"
                    );
                }
            }
        }
        status_of
    }

    type Operation<'a> = (&'a str, &'static str, &'a utoipa::openapi::path::Operation);

    fn operations(api: &utoipa::openapi::OpenApi) -> Vec<Operation<'_>> {
        api.paths
            .paths
            .iter()
            .flat_map(|(path, i)| {
                [
                    ("GET", &i.get),
                    ("PUT", &i.put),
                    ("POST", &i.post),
                    ("DELETE", &i.delete),
                    ("PATCH", &i.patch),
                ]
                .into_iter()
                .filter_map(move |(m, o)| o.as_ref().map(|o| (path.as_str(), m, o)))
            })
            .collect()
    }

    #[test]
    fn every_listed_operation_exists_and_every_code_is_one_the_code_uses() {
        let api = super::super::ApiDoc::openapi();
        let ids: Vec<&str> = operations(&api)
            .iter()
            .filter_map(|(_, _, o)| o.operation_id.as_deref())
            .collect();
        let code = all_sources();
        for (op, by) in ERROR_CODES {
            assert!(ids.contains(op), "{op} is not an operation");
            for (status, codes) in *by {
                assert!(
                    status.len() == 3 && matches!(&status[..1], "4" | "5"),
                    "{op}: {status}"
                );
                for c in *codes {
                    assert!(
                        code.contains(&format!("\"{c}\"")),
                        "{op}: {c} is used nowhere"
                    );
                }
            }
        }
    }

    /// One code, one status: across the table and the middleware's lists, and in the code itself
    /// wherever a status and a code are written together.
    #[test]
    fn each_code_has_one_status_in_the_document_and_in_the_code() {
        let status_of = documented_status();
        let mut seen: BTreeMap<String, u16> = BTreeMap::new();
        for (code, status) in answered(&all_sources()) {
            let first = *seen.entry(code.clone()).or_insert(status);
            assert_eq!(
                first, status,
                "`{code}` is answered with {first} and {status}"
            );
            if let Some(doc) = status_of.get(code.as_str()) {
                assert_eq!(
                    doc.parse::<u16>().ok(),
                    Some(status),
                    "`{code}` is answered with {status} but documented with {doc}"
                );
            }
        }
        // The scan finds what it looks for.
        assert_eq!(seen.get("incus_unreachable"), Some(&502));
        assert_eq!(seen.get("last_super_admin"), Some(&409));
        assert_eq!(seen.get("store_unavailable"), Some(&503));
    }

    #[test]
    fn every_code_the_handlers_answer_is_documented() {
        let status_of = documented_status();
        let missing: BTreeSet<String> = answered(&all_sources())
            .into_iter()
            .map(|(c, _)| c)
            .filter(|c| !status_of.contains_key(c.as_str()))
            .filter(|c| !NOT_IN_THE_DOCUMENT.contains(&c.as_str()))
            .collect();
        assert!(missing.is_empty(), "documented nowhere: {missing:?}");
        for c in NOT_IN_THE_DOCUMENT {
            assert!(!status_of.contains_key(c), "{c} is documented after all");
        }
    }

    #[test]
    fn every_error_response_names_its_codes() {
        let api = super::super::ApiDoc::openapi();
        let mut without = Vec::new();
        for (path, method, op) in operations(&api) {
            for (status, r) in &op.responses.responses {
                let utoipa::openapi::RefOr::T(r) = r else {
                    continue;
                };
                if status.as_str() >= "400" && honest::listed(&r.description).is_empty() {
                    without.push(format!("{method} {path} {status}"));
                }
            }
        }
        assert!(
            without.is_empty(),
            "error responses without codes: {without:#?}"
        );
        // Documented: the status and its codes, the middleware's with the handler's.
        let ack = operations(&api)
            .into_iter()
            .find(|(_, _, o)| o.operation_id.as_deref() == Some("acknowledge_alert"))
            .expect("acknowledge_alert")
            .2;
        let utoipa::openapi::RefOr::T(r) = &ack.responses.responses["409"] else {
            panic!("409")
        };
        assert!(
            r.description
                .ends_with("`error.code`: `already_acknowledged`, `not_firing`."),
            "{}",
            r.description
        );
        let utoipa::openapi::RefOr::T(r) = &ack.responses.responses["403"] else {
            panic!("403")
        };
        assert_eq!(
            honest::listed(&r.description),
            ["account_disabled", "forbidden", "mfa_required"]
        );
    }

    #[test]
    fn the_request_check_finds_an_undocumented_error() {
        let path = "/api/v1/alerts/00000000-0000-0000-0000-000000000000/acknowledge";
        assert_eq!(
            honest::undocumented("POST", path, "409", Some("not_firing")),
            None
        );
        assert!(honest::undocumented("POST", path, "409", Some("sector_mismatch")).is_some());
        assert!(honest::undocumented("POST", path, "410", Some("not_firing")).is_some());
        // The framework's plain-text refusals carry no code: no longer left alone.
        assert!(honest::undocumented("POST", path, "400", None).is_some());
        assert_eq!(
            honest::undocumented("POST", "/api/v1/nowhere", "404", Some("x")),
            None
        );
        assert_eq!(
            honest::undocumented("POST", "/api/v1/nowhere", "404", None),
            None
        );
    }
}
