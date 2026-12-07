//! Read-only monitoring credentials (ADR-0016, F-64): the two `/v1/monitor/*` routes and the
//! admin endpoints that issue, list and revoke credentials. The credential check itself is
//! [`crate::auth::monitor::RequireMonitor`]; no other handler takes that extractor.
//!
//! The token is `csl_mon_<id>.<secret>` ([`csl_contracts::monitoring::MonitoringToken`]). Only
//! `SHA-256(secret)` is stored; the token is shown once, in the `201` response. Nothing in this
//! module logs or audits the token, the secret or the hash.

use crate::audit;
use crate::auth::monitor::{AUDIT_CREATE, AUDIT_REVOKE, AUDIT_TARGET, RequireMonitor};
use crate::auth::{RequireAdmin, require_recent_login};
use crate::crypto::{hash_token, random_token};
use crate::error::{ApiErr, ApiResult};
use crate::state::{AppJson, AppState, ClientIp, now_ms};
use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use csl_contracts::api::TelemetryEngineStats;
use csl_contracts::ids::{MonitoringCredentialId, UserId};
use csl_contracts::monitoring::{
    MAX_ACTIVE_MONITORING_CREDENTIALS, MonitoringCredentialCreateRequest,
    MonitoringCredentialCreated, MonitoringCredentialStatus, MonitoringCredentialSummary,
    MonitoringStorageHealth, MonitoringToken,
};
use serde_json::json;
use sqlx::Row;
use uuid::Uuid;

/// `pg_advisory_xact_lock` key serialising credential creation ("CSLMONCR").
const CREATE_LOCK_KEY: i64 = 0x4353_4C4D_4F4E_4352;
const DAY_MS: i64 = 86_400_000;

/// `GET /v1/monitor/storage` (monitoring credential or admin): the alerting subset of the
/// storage analytics. Aggregate SQL only, so no per-user data is even read.
pub async fn storage(
    State(state): State<AppState>,
    who: RequireMonitor,
) -> ApiResult<(HeaderMap, Json<MonitoringStorageHealth>)> {
    let c = crate::admin::storage_counters(&state).await?;
    let health = MonitoringStorageHealth {
        total_clips: c.total_clips,
        uploaded_clips: c.uploaded_clips,
        total_bytes: c.total_bytes,
        verified_clips: c.verified_clips,
        uploads_in_progress: c.uploads_in_progress,
        uploads_aborted: c.uploads_aborted,
        sha256_pending: c.sha256_pending,
        sha256_oldest_pending_at: c.sha256_oldest_pending_at,
        maintenance_job_panics: crate::cluster::health::summed_job_panics(&state).await?,
        cluster: crate::cluster::health::cluster_health_or_omit(&state).await,
    };
    Ok((who.headers(), Json(health)))
}

/// `GET /v1/monitor/telemetry` (monitoring credential or admin): the same delayed snapshot as
/// `GET /v1/admin/stats/telemetry`. 404 without a highlight engine.
pub async fn telemetry(
    State(state): State<AppState>,
    who: RequireMonitor,
) -> ApiResult<(HeaderMap, Json<TelemetryEngineStats>)> {
    let stats = state
        .sink
        .stats()
        .ok_or_else(|| ApiErr::not_found("no highlight engine attached"))?;
    Ok((who.headers(), Json(stats)))
}

fn summary_from_row(r: &sqlx::postgres::PgRow, now: i64) -> ApiResult<MonitoringCredentialSummary> {
    let revoked_at: Option<i64> = r.try_get("revoked_at")?;
    let expires_at: i64 = r.try_get("expires_at")?;
    Ok(MonitoringCredentialSummary {
        id: MonitoringCredentialId(r.try_get("id")?),
        name: r.try_get("name")?,
        status: MonitoringCredentialStatus::at(revoked_at, expires_at, now),
        created_at: r.try_get("created_at")?,
        created_by: r.try_get::<Option<Uuid>, _>("created_by")?.map(UserId),
        created_by_name: r.try_get("created_by_name")?,
        expires_at,
        last_used_at: r.try_get("last_used_at")?,
        last_used_ip: r.try_get("last_used_ip")?,
        revoked_at,
    })
}

const SUMMARY_SELECT: &str = "SELECT c.id, c.name, c.created_by, u.display_name AS created_by_name,
        c.created_at, c.expires_at, c.last_used_at, c.last_used_ip, c.revoked_at
     FROM monitoring_credentials c LEFT JOIN users u ON u.id = c.created_by";

/// `GET /v1/admin/monitoring-credentials` (admin): newest first. Never the secret or its hash.
pub async fn list(
    State(state): State<AppState>,
    RequireAdmin(_): RequireAdmin,
) -> ApiResult<Json<Vec<MonitoringCredentialSummary>>> {
    let rows = sqlx::query(&format!(
        "{SUMMARY_SELECT} ORDER BY c.created_at DESC, c.id DESC LIMIT 500"
    ))
    .fetch_all(&state.db)
    .await?;
    let now = now_ms();
    Ok(Json(
        rows.iter()
            .map(|r| summary_from_row(r, now))
            .collect::<ApiResult<_>>()?,
    ))
}

/// `POST /v1/admin/monitoring-credentials` (admin, recent login): `201` with the token, shown
/// once.
pub async fn create(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    RequireAdmin(admin): RequireAdmin,
    AppJson(req): AppJson<MonitoringCredentialCreateRequest>,
) -> ApiResult<(StatusCode, HeaderMap, Json<MonitoringCredentialCreated>)> {
    require_recent_login(&admin)?;
    req.validate().map_err(|m| {
        let field = if m.starts_with("expires_in_days") {
            "expires_in_days"
        } else {
            "name"
        };
        ApiErr::validation(m).with_extra("field", json!(field))
    })?;
    let name = req.name.trim().to_owned();
    let id = Uuid::now_v7();
    let secret = random_token();
    let token = MonitoringToken::format(MonitoringCredentialId(id), &secret)
        .ok_or_else(ApiErr::internal)?;
    let now = now_ms();
    let expires_at = now + i64::from(req.effective_days()) * DAY_MS;

    let mut tx = state.db.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(CREATE_LOCK_KEY)
        .execute(&mut *tx)
        .await?;
    let active: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM monitoring_credentials WHERE revoked_at IS NULL AND expires_at > $1",
    )
    .bind(now)
    .fetch_one(&mut *tx)
    .await?;
    if usize::try_from(active).unwrap_or(usize::MAX) >= MAX_ACTIVE_MONITORING_CREDENTIALS {
        return Err(ApiErr::conflict(format!(
            "{MAX_ACTIVE_MONITORING_CREDENTIALS} monitoring credentials are already active; \
             revoke one first"
        )));
    }
    sqlx::query(
        "INSERT INTO monitoring_credentials (id, name, secret_hash, created_by, created_at, expires_at)
         VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(id)
    .bind(&name)
    .bind(hash_token(&secret))
    .bind(admin.user_id.0)
    .bind(now)
    .bind(expires_at)
    .execute(&mut *tx)
    .await?;
    let row = sqlx::query(&format!("{SUMMARY_SELECT} WHERE c.id = $1"))
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;
    let credential = summary_from_row(&row, now)?;
    tx.commit().await?;

    audit::record(
        &state,
        Some(admin.user_id),
        AUDIT_CREATE,
        Some(AUDIT_TARGET),
        Some(id.to_string()),
        Some(&ip),
        json!({ "name": name, "expires_at": expires_at }),
    )
    .await;
    let mut headers = HeaderMap::new();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok((
        StatusCode::CREATED,
        headers,
        Json(MonitoringCredentialCreated { credential, token }),
    ))
}

/// `DELETE /v1/admin/monitoring-credentials/{id}` (admin, no step-up so an incident need not
/// wait for a re-login): `204`, idempotent, effective on the next request; `404` when unknown.
pub async fn revoke(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    RequireAdmin(admin): RequireAdmin,
    Path(id): Path<MonitoringCredentialId>,
) -> ApiResult<StatusCode> {
    let updated = sqlx::query(
        "UPDATE monitoring_credentials SET revoked_at = $2, revoked_by = $3
          WHERE id = $1 AND revoked_at IS NULL",
    )
    .bind(id.0)
    .bind(now_ms())
    .bind(admin.user_id.0)
    .execute(&state.db)
    .await?
    .rows_affected();
    if updated == 0 {
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM monitoring_credentials WHERE id = $1)",
        )
        .bind(id.0)
        .fetch_one(&state.db)
        .await?;
        if !exists {
            return Err(ApiErr::not_found("monitoring credential not found"));
        }
        return Ok(StatusCode::NO_CONTENT);
    }
    audit::record(
        &state,
        Some(admin.user_id),
        AUDIT_REVOKE,
        Some(AUDIT_TARGET),
        Some(id.0.to_string()),
        Some(&ip),
        json!({}),
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}
