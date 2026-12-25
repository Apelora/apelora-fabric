// SPDX-License-Identifier: AGPL-3.0-only
//! The access policy a new installation starts with (ADR 0032, point 10): changes to
//! infrastructure and security need a sign-in with a second factor.
//!
//! It is saved once, when the schema is created, and only while nobody has used the
//! installation. One that was upgraded keeps the rules its administrators chose, and a policy
//! they turned off or deleted never comes back: saving it leaves an audit row.

use serde_json::json;
use sqlx::PgPool;

use crate::Result;
use crate::identity::{AuditEntry, audit_event, save_policy};

/// Its name, as *Access policies* shows it.
pub const NAME: &str = "administrators-need-a-second-factor";

/// Any constant: two runs of `migrate` at once must not both find the installation unused.
const LOCK: i64 = 0x6170_656c_6f72_6101;

/// Saves the policy when this installation is new. Returns whether it did.
pub(crate) async fn save(pool: &PgPool) -> Result<bool> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(LOCK)
        .execute(&mut *tx)
        .await?;
    let used: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM audit_events) OR EXISTS (SELECT 1 FROM users)
             OR EXISTS (SELECT 1 FROM api_tokens) OR EXISTS (SELECT 1 FROM service_identities)
             OR EXISTS (SELECT 1 FROM access_policies)",
    )
    .fetch_one(&mut *tx)
    .await?;
    if used {
        return Ok(false);
    }
    let parameters = json!({ "infrastructure": true });
    save_policy(&mut *tx, NAME, "mfa", &parameters, true, "apelora").await?;
    audit_event(
        &mut *tx,
        &AuditEntry {
            actor: "migrate",
            actor_type: "system",
            actor_name: None,
            action: "access_policy.save",
            target: NAME,
            outcome: "success",
            scope: None,
            detail: &json!({ "kind": "mfa", "enabled": true, "parameters": parameters, "reason": "new installation" }),
        },
    )
    .await?;
    tx.commit().await?;
    Ok(true)
}
