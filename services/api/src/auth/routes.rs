//! Auth endpoints: device flow, Steam OpenID browser pages, refresh, logout, `/v1/me`.

use super::steam::{self, VerifyError};
use super::{
    AuthUser, RefreshOutcome, create_family, issue_tokens, parse_roles, revoke_family,
    rotate_refresh,
};
use crate::audit;
use crate::crypto::{hash_token, normalize_user_code, random_token, random_user_code};
use crate::error::{ApiErr, ApiResult, is_unique_violation};
use crate::state::{AppJson, AppState, ClientIp, html_escape, now_ms};
use axum::Json;
use axum::extract::{Query, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use csl_contracts::api::{
    DeviceAuthStart, DeviceTokenRequest, DeviceTokenResponse, Me, RefreshRequest, Role, TokenPair,
};
use csl_contracts::ids::{SteamId, UserId};
use serde::Deserialize;
use serde_json::json;
use sqlx::Row;
use std::collections::HashMap;
use subtle::ConstantTimeEq;
use uuid::Uuid;

// ------------------------------------------------------------------ device flow

/// `POST /v1/auth/device`
pub async fn device_start(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
) -> ApiResult<Json<DeviceAuthStart>> {
    state.check_rate(&format!("auth:{ip}"), state.cfg.rl_auth_ip_per_min)?;
    let now = now_ms();
    let device_code = random_token();
    let ttl = state.cfg.device_code_ttl_s;
    for _ in 0..8 {
        let user_code = random_user_code();
        let res = sqlx::query(
            "INSERT INTO device_auth_requests
               (id, device_code_hash, user_code, status, created_at, expires_at, poll_interval_s)
             VALUES ($1, $2, $3, 'pending', $4, $5, $6)",
        )
        .bind(Uuid::now_v7())
        .bind(hash_token(&device_code))
        .bind(&user_code)
        .bind(now)
        .bind(now + i64::try_from(ttl).unwrap_or(600) * 1000)
        .bind(i32::try_from(state.cfg.device_poll_interval_s).unwrap_or(5))
        .execute(&state.db)
        .await;
        match res {
            Ok(_) => {
                let verification_url = format!(
                    "{}/auth/steam/start?user_code={}",
                    state.cfg.public_base_url, user_code
                );
                return Ok(Json(DeviceAuthStart {
                    device_code,
                    user_code,
                    verification_url,
                    expires_in_s: u32::try_from(ttl).unwrap_or(600),
                    poll_interval_s: state.cfg.device_poll_interval_s,
                }));
            }
            Err(e) if is_unique_violation(&e) => continue,
            Err(e) => return Err(e.into()),
        }
    }
    Err(ApiErr::internal())
}

/// `POST /v1/auth/device/token`
pub async fn device_token(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    AppJson(req): AppJson<DeviceTokenRequest>,
) -> ApiResult<Json<DeviceTokenResponse>> {
    state.check_rate(&format!("poll:{ip}"), state.cfg.rl_device_poll_ip_per_min)?;
    let now = now_ms();
    let hash = hash_token(&req.device_code);
    let Some(row) = sqlx::query(
        "SELECT id, status, user_id, expires_at, last_polled_at, poll_interval_s
         FROM device_auth_requests WHERE device_code_hash = $1",
    )
    .bind(&hash)
    .fetch_optional(&state.db)
    .await?
    else {
        return Ok(Json(DeviceTokenResponse::Expired));
    };
    let id: Uuid = row.try_get("id")?;
    let status: String = row.try_get("status")?;
    let expires_at: i64 = row.try_get("expires_at")?;
    let last_polled: Option<i64> = row.try_get("last_polled_at")?;
    let interval: i32 = row.try_get("poll_interval_s")?;

    if expires_at <= now && status != "consumed" {
        return Ok(Json(DeviceTokenResponse::Expired));
    }
    match status.as_str() {
        "denied" => Ok(Json(DeviceTokenResponse::Denied)),
        "consumed" => Ok(Json(DeviceTokenResponse::Expired)),
        "pending" => {
            // 200 ms tolerance for client timer jitter.
            let too_fast = last_polled.is_some_and(|l| now - l < i64::from(interval) * 1000 - 200);
            let new_interval = if too_fast {
                (interval + 5).min(60)
            } else {
                interval
            };
            sqlx::query(
                "UPDATE device_auth_requests SET last_polled_at = $2, poll_interval_s = $3 WHERE id = $1",
            )
            .bind(id)
            .bind(now)
            .bind(new_interval)
            .execute(&state.db)
            .await?;
            if too_fast {
                // RFC 8628 `slow_down` as a 200 body (ADR-0011, F-08c).
                return Ok(Json(DeviceTokenResponse::SlowDown {
                    interval_s: u32::try_from(new_interval).unwrap_or(5),
                }));
            }
            Ok(Json(DeviceTokenResponse::Pending))
        }
        "approved" => {
            // Single use: only the caller that flips approved -> consumed gets the tokens.
            let claimed = sqlx::query(
                "UPDATE device_auth_requests SET status = 'consumed'
                 WHERE id = $1 AND status = 'approved' RETURNING user_id",
            )
            .bind(id)
            .fetch_optional(&state.db)
            .await?;
            let Some(claimed) = claimed else {
                return Ok(Json(DeviceTokenResponse::Expired));
            };
            let user_id = UserId(claimed.try_get("user_id")?);
            let family = create_family(&state, user_id).await?;
            let mut conn = state.db.acquire().await?;
            let tokens = issue_tokens(&state, &mut conn, user_id, family).await?;
            audit::record(
                &state,
                Some(user_id),
                "auth.login",
                Some("token_family"),
                Some(family.to_string()),
                Some(&ip),
                json!({ "method": "steam_device" }),
            )
            .await;
            Ok(Json(DeviceTokenResponse::Complete { tokens }))
        }
        _ => Err(ApiErr::internal()),
    }
}

// ------------------------------------------------------------------ browser pages

fn page(status: StatusCode, title: &str, body: &str) -> Response {
    let html = format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
         <title>{t}</title><style>\
         body{{font-family:system-ui,sans-serif;background:#0f1115;color:#e8eaed;display:flex;\
         align-items:center;justify-content:center;min-height:100vh;margin:0}}\
         main{{max-width:28rem;padding:2rem;background:#171a21;border-radius:12px;text-align:center}}\
         .code{{font-size:2.2rem;letter-spacing:.2em;font-weight:700;margin:1rem 0}}\
         a.btn{{display:inline-block;margin:.5rem;padding:.7rem 1.4rem;border-radius:8px;\
         background:#2a6df4;color:#fff;text-decoration:none}}\
         a.sec{{background:#2b2f3a}}</style></head><body><main>{b}</main></body></html>",
        t = html_escape(title),
        b = body
    );
    let mut resp = (status, axum::response::Html(html)).into_response();
    let h = resp.headers_mut();
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(
            "default-src 'none'; style-src 'unsafe-inline'; frame-ancestors 'none'",
        ),
    );
    h.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    resp
}

fn error_page(status: StatusCode, msg: &str) -> Response {
    page(
        status,
        "CSL Capture sign-in",
        &format!("<h1>Sign-in failed</h1><p>{}</p>", html_escape(msg)),
    )
}

#[derive(Deserialize)]
pub struct StartQuery {
    user_code: Option<String>,
    confirm: Option<String>,
}

struct PendingRequest {
    id: Uuid,
    code: String,
}

async fn find_pending(state: &AppState, user_code: Option<&str>) -> ApiResult<PendingRequest> {
    let code = user_code
        .and_then(normalize_user_code)
        .ok_or_else(|| ApiErr::validation("invalid code"))?;
    let row = sqlx::query(
        "SELECT id FROM device_auth_requests
         WHERE user_code = $1 AND status = 'pending' AND expires_at > $2",
    )
    .bind(&code)
    .bind(now_ms())
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| ApiErr::not_found("code not found or expired"))?;
    Ok(PendingRequest {
        id: row.try_get("id")?,
        code,
    })
}

/// `GET /auth/steam/start?user_code=` — confirmation page; with `confirm=1` redirects to Steam.
pub async fn steam_start(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    Query(q): Query<StartQuery>,
) -> Response {
    if let Err(e) = state.check_rate(&format!("auth:{ip}"), state.cfg.rl_auth_ip_per_min) {
        return e.into_response();
    }
    let req = match find_pending(&state, q.user_code.as_deref()).await {
        Ok(r) => r,
        Err(e) => {
            return error_page(
                e.status,
                "This sign-in code is invalid or has expired. Start again from CSL Capture.",
            );
        }
    };
    let code_esc = html_escape(&req.code);
    if q.confirm.as_deref() != Some("1") {
        return page(
            StatusCode::OK,
            "Confirm sign-in",
            &format!(
                "<h1>Sign in to CSL Capture</h1>\
                 <p>Make sure this code matches the one shown in the CSL Capture app:</p>\
                 <div class=\"code\">{code_esc}</div>\
                 <a class=\"btn\" href=\"/auth/steam/start?user_code={code_esc}&amp;confirm=1\">Continue with Steam</a>\
                 <a class=\"btn sec\" href=\"/auth/steam/deny?user_code={code_esc}\">Cancel</a>\
                 <p style=\"opacity:.6;font-size:.85rem\">If you did not start this from CSL Capture, close this page.</p>"
            ),
        );
    }
    let login_state = random_token();
    let updated = sqlx::query(
        "UPDATE device_auth_requests SET login_state_hash = $2 WHERE id = $1 AND status = 'pending'",
    )
    .bind(req.id)
    .bind(hash_token(&login_state))
    .execute(&state.db)
    .await;
    if updated.is_err() {
        return ApiErr::internal().into_response();
    }
    let return_to = steam::return_to_url(&state.cfg.public_base_url, &req.code, &login_state);
    let target = steam::build_checkid_url(
        &state.cfg.steam_openid_endpoint,
        &state.cfg.public_base_url,
        &return_to,
    );
    redirect(&target)
}

fn redirect(target: &str) -> Response {
    match HeaderValue::from_str(target) {
        Ok(v) => {
            let mut resp = StatusCode::FOUND.into_response();
            resp.headers_mut().insert(header::LOCATION, v);
            resp.headers_mut()
                .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            resp
        }
        Err(_) => ApiErr::internal().into_response(),
    }
}

/// `GET /auth/steam/deny?user_code=` — the user cancelled; the app sees `denied`.
pub async fn steam_deny(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    Query(q): Query<StartQuery>,
) -> Response {
    if let Err(e) = state.check_rate(&format!("auth:{ip}"), state.cfg.rl_auth_ip_per_min) {
        return e.into_response();
    }
    let req = match find_pending(&state, q.user_code.as_deref()).await {
        Ok(r) => r,
        Err(e) => return error_page(e.status, "This sign-in code is invalid or has expired."),
    };
    let _ = sqlx::query(
        "UPDATE device_auth_requests SET status = 'denied' WHERE id = $1 AND status = 'pending'",
    )
    .bind(req.id)
    .execute(&state.db)
    .await;
    audit::record(
        &state,
        None,
        "auth.device_denied",
        None,
        None,
        Some(&ip),
        json!({}),
    )
    .await;
    page(
        StatusCode::OK,
        "Sign-in cancelled",
        "<h1>Sign-in cancelled</h1><p>You can close this tab.</p>",
    )
}

/// `GET /auth/steam/callback` — Steam returns here; verify, link user, approve the device request.
pub async fn steam_callback(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    if let Err(e) = state.check_rate(&format!("auth:{ip}"), state.cfg.rl_auth_ip_per_min) {
        return e.into_response();
    }
    match steam_callback_inner(&state, &ip, &params).await {
        Ok(name) => page(
            StatusCode::OK,
            "Signed in",
            &format!(
                "<h1>You are signed in</h1><p>Welcome, {}.</p>\
                 <p>Return to CSL Capture — it will finish signing in automatically. You can close this tab.</p>",
                html_escape(&name)
            ),
        ),
        Err(CallbackError::Api(e)) => {
            audit::record(
                &state,
                None,
                "auth.login_failed",
                None,
                None,
                Some(&ip),
                json!({ "reason": e.message }),
            )
            .await;
            error_page(e.status, &e.message)
        }
    }
}

enum CallbackError {
    Api(ApiErr),
}

impl From<ApiErr> for CallbackError {
    fn from(e: ApiErr) -> Self {
        Self::Api(e)
    }
}
impl From<sqlx::Error> for CallbackError {
    fn from(e: sqlx::Error) -> Self {
        Self::Api(e.into())
    }
}

async fn steam_callback_inner(
    state: &AppState,
    ip: &str,
    params: &HashMap<String, String>,
) -> Result<String, CallbackError> {
    let user_code = params
        .get("user_code")
        .and_then(|c| normalize_user_code(c))
        .ok_or_else(|| ApiErr::validation("missing or invalid code"))?;
    let login_state = params
        .get("state")
        .filter(|s| !s.is_empty() && s.len() < 128)
        .ok_or_else(|| ApiErr::validation("missing state"))?;

    let row = sqlx::query(
        "SELECT id, login_state_hash FROM device_auth_requests
         WHERE user_code = $1 AND status = 'pending' AND expires_at > $2",
    )
    .bind(&user_code)
    .bind(now_ms())
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| ApiErr::not_found("sign-in request not found or expired"))?;
    let request_id: Uuid = row.try_get("id")?;
    let stored: Option<Vec<u8>> = row.try_get("login_state_hash")?;
    let ok = stored
        .as_deref()
        .is_some_and(|s| bool::from(s.ct_eq(&hash_token(login_state))));
    if !ok {
        return Err(ApiErr::validation("sign-in state mismatch; start again").into());
    }

    let expected_return_to =
        steam::return_to_url(&state.cfg.public_base_url, &user_code, login_state);
    let steam_id = match steam::verify_assertion(state, params, &expected_return_to).await {
        Ok(id) => id,
        Err(VerifyError::Upstream(m)) => {
            tracing::warn!(error = %m, "steam verification unavailable");
            return Err(ApiErr::bad_gateway("Steam could not be reached; try again").into());
        }
        Err(VerifyError::Db(e)) => return Err(e.into()),
        Err(VerifyError::Replay) => {
            return Err(ApiErr::validation("this sign-in response was already used").into());
        }
        Err(e) => {
            tracing::warn!(error = %e, "steam assertion rejected");
            return Err(ApiErr::validation("Steam sign-in could not be verified").into());
        }
    };

    let profile = steam::fetch_profile(state, steam_id).await;
    let user = upsert_user(state, steam_id, profile).await?;

    // Approve exactly once.
    let approved = sqlx::query(
        "UPDATE device_auth_requests SET status = 'approved', user_id = $2, approved_at = $3
         WHERE id = $1 AND status = 'pending'",
    )
    .bind(request_id)
    .bind(user.0.0)
    .bind(now_ms())
    .execute(&state.db)
    .await?
    .rows_affected();
    if approved == 0 {
        return Err(ApiErr::conflict("sign-in request already completed").into());
    }
    audit::record(
        state,
        Some(user.0),
        "auth.steam_verified",
        Some("user"),
        Some(user.0.to_string()),
        Some(ip),
        json!({ "steam_id": steam_id.to_string() }),
    )
    .await;
    Ok(user.1)
}

/// Create or update the user for a verified SteamID; returns (id, display name).
async fn upsert_user(
    state: &AppState,
    steam_id: u64,
    profile: Option<(String, Option<String>)>,
) -> Result<(UserId, String), sqlx::Error> {
    let now = now_ms();
    let fetched = profile.is_some();
    let (name, avatar) = profile.unwrap_or_else(|| (format!("Player {steam_id}"), None));
    let row = sqlx::query(
        "INSERT INTO users (id, steam_id, display_name, avatar_url, created_at, last_login_at)
         VALUES ($1, $2, $3, $4, $5, $5)
         ON CONFLICT (steam_id) DO UPDATE SET
            last_login_at = EXCLUDED.last_login_at,
            display_name  = CASE WHEN $6 THEN EXCLUDED.display_name ELSE users.display_name END,
            avatar_url    = COALESCE(EXCLUDED.avatar_url, users.avatar_url)
         RETURNING id, display_name",
    )
    .bind(Uuid::now_v7())
    .bind(i64::try_from(steam_id).unwrap_or(0))
    .bind(&name)
    .bind(avatar)
    .bind(now)
    .bind(fetched)
    .fetch_one(&state.db)
    .await?;
    let id = UserId(row.try_get("id")?);
    let display: String = row.try_get("display_name")?;
    ensure_role(state, id, Role::Player, None).await?;
    if state.cfg.bootstrap_admin_steam_ids.contains(&steam_id) {
        ensure_role(state, id, Role::Admin, None).await?;
    }
    Ok((id, display))
}

pub async fn ensure_role(
    state: &AppState,
    user: UserId,
    role: Role,
    granted_by: Option<UserId>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO user_roles (user_id, role, granted_by, granted_at) VALUES ($1,$2,$3,$4)
         ON CONFLICT DO NOTHING",
    )
    .bind(user.0)
    .bind(super::role_str(role))
    .bind(granted_by.map(|u| u.0))
    .bind(now_ms())
    .execute(&state.db)
    .await?;
    Ok(())
}

// ------------------------------------------------------------------ refresh / logout / me

/// `POST /v1/auth/refresh`
pub async fn refresh(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    AppJson(req): AppJson<RefreshRequest>,
) -> ApiResult<Json<TokenPair>> {
    state.check_rate(&format!("auth:{ip}"), state.cfg.rl_auth_ip_per_min)?;
    match rotate_refresh(&state, &req.refresh_token).await? {
        RefreshOutcome::Rotated { pair, .. } => Ok(Json(pair)),
        RefreshOutcome::Invalid => Err(ApiErr::unauthorized("invalid refresh token")),
        RefreshOutcome::Reuse { user_id, family_id } => {
            tracing::warn!(user = %user_id, family = %family_id, "refresh token reuse detected; family revoked");
            audit::record(
                &state,
                Some(user_id),
                "auth.refresh_reuse",
                Some("token_family"),
                Some(family_id.to_string()),
                Some(&ip),
                json!({}),
            )
            .await;
            Err(ApiErr::unauthorized(
                "refresh token already used; please sign in again",
            ))
        }
    }
}

/// `POST /v1/auth/logout` — revokes the caller's whole token family.
pub async fn logout(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    user: AuthUser,
) -> ApiResult<StatusCode> {
    revoke_family(&state, user.family_id, "logout").await?;
    audit::record(
        &state,
        Some(user.user_id),
        "auth.logout",
        Some("token_family"),
        Some(user.family_id.to_string()),
        Some(&ip),
        json!({}),
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

/// `GET /v1/me`
pub async fn me(State(state): State<AppState>, user: AuthUser) -> ApiResult<Json<Me>> {
    let row = sqlx::query("SELECT display_name, avatar_url FROM users WHERE id = $1")
        .bind(user.user_id.0)
        .fetch_one(&state.db)
        .await?;
    Ok(Json(Me {
        user_id: user.user_id,
        steam_id: SteamId(user.steam_id.0),
        display_name: row.try_get("display_name")?,
        avatar_url: row.try_get("avatar_url")?,
        roles: parse_roles(
            &user
                .roles
                .iter()
                .map(|r| super::role_str(*r).to_owned())
                .collect::<Vec<_>>(),
        ),
        csl_account: None,
    }))
}
