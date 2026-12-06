//! Audit log (auth events and admin actions). Never stores tokens, secrets or request bodies.

use crate::state::{AppState, now_ms};
use csl_contracts::ids::UserId;
use serde_json::Value;

pub async fn record(
    state: &AppState,
    actor: Option<UserId>,
    action: &str,
    target_type: Option<&str>,
    target_id: Option<String>,
    ip: Option<&str>,
    details: Value,
) {
    let res = sqlx::query(
        "INSERT INTO audit_log (at, actor_user_id, action, target_type, target_id, ip, details)
         VALUES ($1, $2, $3, $4, $5, $6, $7)",
    )
    .bind(now_ms())
    .bind(actor.map(|u| u.0))
    .bind(action)
    .bind(target_type)
    .bind(target_id)
    .bind(ip)
    .bind(details)
    .execute(&state.db)
    .await;
    if let Err(e) = res {
        // Auditing must not break the request, but a failure must be visible.
        tracing::error!(error = %e, action, "failed to write audit log");
    }
}
