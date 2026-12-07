//! `RequireMonitor`: the only extractor that accepts a monitoring credential (ADR-0016, F-64).
//!
//! A bearer starting with `csl_mon_` is verified here: strict parse, one indexed lookup by id,
//! constant-time comparison of `SHA-256(secret)`, expiry and revocation (no cache, so a revoke
//! takes effect on the next request). Every failure is the same `401 unauthorized`; failures
//! count against the per-IP `AuthIp` bucket. Any other bearer is resolved as a user and must be
//! an admin, so an operator can test a poller with a personal session.

use crate::audit;
use crate::auth::{AuthUser, bearer_from_headers};
use crate::crypto::hash_token;
use crate::error::{ApiErr, ApiResult};
use crate::ratelimit::Limit;
use crate::state::{AppState, ClientIp, now_ms};
use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderName, HeaderValue};
use csl_contracts::ids::MonitoringCredentialId;
use csl_contracts::monitoring::{MonitoringToken, is_monitoring_token};
use serde_json::json;
use sqlx::Row;
use subtle::ConstantTimeEq;

/// Response header carrying the credential's `expires_at` (Unix ms).
pub const EXPIRES_HEADER: &str = "x-csl-credential-expires-at";
/// `last_used_at`/`last_used_ip` are written at most this often per credential.
pub const LAST_USED_WRITE_INTERVAL_MS: i64 = 60_000;
/// At most one `monitoring_credential.rejected` audit row per credential per this interval.
pub const REJECTED_AUDIT_INTERVAL_MS: i64 = 3_600_000;
const DAY_MS: i64 = 86_400_000;

pub const AUDIT_CREATE: &str = "monitoring_credential.create";
pub const AUDIT_REVOKE: &str = "monitoring_credential.revoke";
pub const AUDIT_USE: &str = "monitoring_credential.use";
pub const AUDIT_REJECTED: &str = "monitoring_credential.rejected";
pub const AUDIT_TARGET: &str = "monitoring_credential";

/// Who is calling a `/v1/monitor/*` route.
#[derive(Debug)]
pub enum RequireMonitor {
    /// A valid monitoring credential.
    Credential {
        id: MonitoringCredentialId,
        expires_at: i64,
    },
    /// An admin access token (testing a poller with a personal session).
    Admin(AuthUser),
}

impl RequireMonitor {
    /// Response headers for this caller: `X-CSL-Credential-Expires-At` for a credential.
    pub fn headers(&self) -> HeaderMap {
        let mut h = HeaderMap::new();
        if let Self::Credential { expires_at, .. } = self {
            h.insert(
                HeaderName::from_static(EXPIRES_HEADER),
                HeaderValue::from(*expires_at),
            );
        }
        h
    }
}

fn invalid() -> ApiErr {
    ApiErr::unauthorized("invalid or expired token")
}

/// Count a failed monitoring-token authentication against the per-IP bucket, then answer with
/// the one uniform `401` (or `429` when the IP is over its budget).
fn fail(state: &AppState, ip: &str) -> ApiErr {
    match state.limit(Limit::AuthIp, ip) {
        Ok(()) => invalid(),
        Err(limited) => limited,
    }
}

impl FromRequestParts<AppState> for RequireMonitor {
    type Rejection = ApiErr;
    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, ApiErr> {
        let token = bearer_from_headers(&parts.headers)
            .ok_or_else(|| ApiErr::unauthorized("missing bearer token"))?;
        if !is_monitoring_token(&token) {
            let user = AuthUser::from_request_parts(parts, state).await?;
            return if user.is_admin() {
                Ok(Self::Admin(user))
            } else {
                Err(ApiErr::forbidden("admin role required"))
            };
        }
        let ClientIp(ip) = match ClientIp::from_request_parts(parts, state).await {
            Ok(ip) => ip,
            Err(never) => match never {},
        };
        authenticate_credential(state, &token, &ip).await
    }
}

async fn authenticate_credential(
    state: &AppState,
    token: &str,
    ip: &str,
) -> ApiResult<RequireMonitor> {
    let Some(parsed) = MonitoringToken::parse(token) else {
        return Err(fail(state, ip));
    };
    let id = parsed.id;
    let row = sqlx::query(
        "SELECT secret_hash, expires_at, revoked_at FROM monitoring_credentials WHERE id = $1",
    )
    .bind(id.0)
    .fetch_optional(&state.db)
    .await?;
    let now = now_ms();
    // Compare against a zero hash when the id is unknown, so both paths do the same work.
    let (stored, expires_at, revoked_at) = match &row {
        Some(r) => (
            r.try_get::<Vec<u8>, _>("secret_hash")?,
            r.try_get::<i64, _>("expires_at")?,
            r.try_get::<Option<i64>, _>("revoked_at")?,
        ),
        None => (vec![0u8; 32], 0, None),
    };
    let secret_ok = bool::from(stored.ct_eq(&hash_token(parsed.secret)));
    if row.is_none() {
        return Err(fail(state, ip));
    }
    let reason = if !secret_ok {
        Some("bad_secret")
    } else if revoked_at.is_some() {
        Some("revoked")
    } else if now >= expires_at {
        Some("expired")
    } else {
        None
    };
    if let Some(reason) = reason {
        record_rejected(state, id, ip, reason).await;
        return Err(fail(state, ip));
    }
    state.limit(Limit::MonitorCredential, id.0)?;
    record_use(state, id, ip, now).await?;
    Ok(RequireMonitor::Credential { id, expires_at })
}

/// `last_used_*` (at most once a minute) and the `.use` audit row (first request of a UTC day).
/// The row lock taken by the `WITH ... FOR UPDATE` makes the decision atomic across instances.
async fn record_use(
    state: &AppState,
    id: MonitoringCredentialId,
    ip: &str,
    now: i64,
) -> ApiResult<()> {
    let row = sqlx::query(
        "WITH old AS (SELECT last_used_at FROM monitoring_credentials WHERE id = $1 FOR UPDATE)
         UPDATE monitoring_credentials c SET last_used_at = $2, last_used_ip = $3
           FROM old
          WHERE c.id = $1 AND (old.last_used_at IS NULL OR old.last_used_at < $2 - $4)
      RETURNING old.last_used_at AS previous",
    )
    .bind(id.0)
    .bind(now)
    .bind(ip)
    .bind(LAST_USED_WRITE_INTERVAL_MS)
    .fetch_optional(&state.db)
    .await?;
    if let Some(row) = row {
        let previous: Option<i64> = row.try_get("previous")?;
        if previous.is_none_or(|p| p / DAY_MS != now / DAY_MS) {
            audit::record(
                state,
                None,
                AUDIT_USE,
                Some(AUDIT_TARGET),
                Some(id.0.to_string()),
                Some(ip),
                json!({}),
            )
            .await;
        }
    }
    Ok(())
}

/// `monitoring_credential.rejected`: a well-formed token for a known id that failed. At most
/// one row per credential per [`REJECTED_AUDIT_INTERVAL_MS`]; the advisory lock keeps
/// concurrent failures from writing two. Never records the token, the secret or any hash.
async fn record_rejected(state: &AppState, id: MonitoringCredentialId, ip: &str, reason: &str) {
    let now = now_ms();
    let res: Result<(), sqlx::Error> = async {
        let mut tx = state.db.begin().await?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
            .bind(format!("{AUDIT_REJECTED}:{}", id.0))
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "INSERT INTO audit_log (at, actor_user_id, action, target_type, target_id, ip, details)
             SELECT $1, NULL, $2, $3, $4, $5, $6
              WHERE NOT EXISTS (SELECT 1 FROM audit_log
                                 WHERE action = $2 AND target_type = $3 AND target_id = $4
                                   AND at > $1 - $7)",
        )
        .bind(now)
        .bind(AUDIT_REJECTED)
        .bind(AUDIT_TARGET)
        .bind(id.0.to_string())
        .bind(ip)
        .bind(json!({ "reason": reason }))
        .bind(REJECTED_AUDIT_INTERVAL_MS)
        .execute(&mut *tx)
        .await?;
        tx.commit().await
    }
    .await;
    if let Err(e) = res {
        tracing::error!(error = %e, "failed to write monitoring rejection audit row");
    }
}
