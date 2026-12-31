// SPDX-License-Identifier: AGPL-3.0-only
//! Who holds which role now, for a periodic access review: one row for each way somebody or
//! something holds one. A person in two groups with the same role has two rows, since each has to
//! be ended on its own.

use serde_json::Value;
use sqlx::PgPool;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::Result;
use crate::local_accounts::LOCAL_ISSUER;

/// One role that is held now, how it came about and when its holder was last seen.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct HeldRole {
    /// `user`, `service`, `token`, or `group`: whoever signs in with an outside group.
    pub holder_type: String,
    pub holder_id: Uuid,
    pub holder: String,
    pub email: Option<String>,
    /// How a person signs in: `local`, a directory's name, or the provider's issuer. For an
    /// outside group, where its members come from.
    pub source: Option<String>,
    pub enabled: bool,
    pub builtin_role: Option<String>,
    pub custom_role: Option<String>,
    /// What a custom role allows: its name may say something else.
    pub custom_permissions: Option<Vec<String>>,
    pub scope_type: String,
    /// Names are not unique, so ids go with them.
    pub scope_id: Option<Uuid>,
    pub scope_name: Option<String>,
    pub via_group_id: Option<Uuid>,
    pub via_group: Option<String>,
    /// None for API tokens, which carry their role themselves.
    pub assignment_id: Option<Uuid>,
    pub conditions: Value,
    pub emergency: bool,
    /// When the holder got it: for a group's member, the later of joining and the assignment.
    pub since: OffsetDateTime,
    pub granted_by: Option<String>,
    /// As the audit trail names them, such as `user:<id>`: names change and are not unique.
    pub granted_by_ref: Option<String>,
    pub reason: Option<String>,
    pub expires_at: Option<OffsetDateTime>,
    /// A person's sign-ins, sessions and personal tokens all count.
    pub last_seen_at: Option<OffsetDateTime>,
    /// People only: two-step sign-in is on, or they signed in through a provider with a second
    /// factor.
    pub second_factor: Option<bool>,
}

/// Every role held now, by people, services, outside groups and API tokens, by holder.
pub async fn held_roles(pool: &PgPool) -> Result<Vec<HeldRole>> {
    Ok(sqlx::query_as(
        "WITH live AS (
             SELECT ra.*, c.name AS custom_role, c.permissions AS custom_permissions,
                    coalesce(ra.organization_id, ra.project_id, ra.application_id) AS scope_id,
                    coalesce(o.name, po.name || ' / ' || p.name, a.name, ra.pool) AS scope_name,
                    coalesce(by_user.username, by_user.subject, ra.created_by) AS granted_by
             FROM role_assignments ra
             LEFT JOIN custom_roles c ON c.id = ra.custom_role_id
             LEFT JOIN organizations o ON o.id = ra.organization_id
             LEFT JOIN projects p ON p.id = ra.project_id
             LEFT JOIN organizations po ON po.id = p.organization_id
             LEFT JOIN applications a ON a.id = ra.application_id
             LEFT JOIN users by_user ON ra.created_by = 'user:' || by_user.id::text
             WHERE ra.revoked_at IS NULL AND (ra.expires_at IS NULL OR ra.expires_at > now())
         ), person AS (
             SELECT l.*, l.principal_id AS user_id, NULL::uuid AS via_group_id, NULL::text AS via_group, l.created_at AS since
             FROM live l WHERE l.principal_type = 'user'
             UNION ALL
             SELECT l.*, m.user_id, g.id, coalesce(go.name || ' / ', '') || g.name, greatest(l.created_at, m.added_at)
             FROM live l JOIN groups g ON l.principal_type = 'group' AND g.id = l.principal_id
             LEFT JOIN organizations go ON go.id = g.organization_id
             JOIN group_members m ON m.group_id = g.id
         )
         SELECT 'user' AS holder_type, u.id AS holder_id, coalesce(u.username, u.subject) AS holder, u.email,
                CASE WHEN u.issuer = $1 THEN 'local' ELSE coalesce(d.name, u.issuer) END AS source,
                u.disabled_at IS NULL AS enabled, x.builtin_role, x.custom_role, x.custom_permissions,
                x.scope_type, x.scope_id, x.scope_name, x.via_group_id, x.via_group, x.id AS assignment_id, x.conditions, x.kind = 'emergency' AS emergency, x.since, x.granted_by,
                x.created_by AS granted_by_ref, x.reason,
                x.expires_at,
                greatest(u.last_seen_at, us.last_used_at, pt.last_used_at) AS last_seen_at,
                u.mfa_seen_at IS NOT NULL OR f.confirmed_at IS NOT NULL AS second_factor
         FROM person x JOIN users u ON u.id = x.user_id
         LEFT JOIN directories d ON d.url = u.issuer
         LEFT JOIN second_factors f ON f.user_id = u.id
         LEFT JOIN (SELECT user_id, max(last_used_at) AS last_used_at FROM user_sessions GROUP BY user_id) us ON us.user_id = u.id
         LEFT JOIN (SELECT user_id, max(last_used_at) AS last_used_at FROM personal_tokens GROUP BY user_id) pt ON pt.user_id = u.id
         UNION ALL
         SELECT 'group', g.id, coalesce(go.name || ' / ', '') || g.name, NULL, coalesce(d.name, g.external_source), true,
                l.builtin_role, l.custom_role, l.custom_permissions, l.scope_type, l.scope_id, l.scope_name, NULL, NULL,
                l.id, l.conditions, l.kind = 'emergency', l.created_at, l.granted_by, l.created_by, l.reason, l.expires_at, NULL, NULL
         FROM live l JOIN groups g ON l.principal_type = 'group' AND g.id = l.principal_id
         LEFT JOIN organizations go ON go.id = g.organization_id
         LEFT JOIN directories d ON g.external_source = 'directory:' || d.id::text
         WHERE g.external_name IS NOT NULL
         UNION ALL
         SELECT 'service', s.id, s.name, NULL, NULL, s.disabled_at IS NULL AND (s.expires_at IS NULL OR s.expires_at > now()),
                l.builtin_role, l.custom_role, l.custom_permissions, l.scope_type, l.scope_id, l.scope_name, NULL, NULL,
                l.id, l.conditions, l.kind = 'emergency', l.created_at, l.granted_by, l.created_by, l.reason,
                least(l.expires_at, s.expires_at), s.last_used_at, NULL
         FROM live l JOIN service_identities s ON l.principal_type = 'service' AND s.id = l.principal_id
         UNION ALL
         SELECT 'token', t.id, t.name, NULL, NULL, true, t.role, NULL, NULL, 'platform', NULL, NULL,
                NULL, NULL, NULL, '{}'::jsonb, false, t.created_at, NULL, NULL, NULL, t.expires_at, t.last_used_at, NULL
         FROM api_tokens t WHERE t.revoked_at IS NULL AND (t.expires_at IS NULL OR t.expires_at > now())
         ORDER BY holder_type DESC, holder, holder_id, scope_type, scope_name, since",
    )
    .bind(LOCAL_ISSUER)
    .fetch_all(pool)
    .await?)
}
