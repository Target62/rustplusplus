//! Auth endpoints: device flow, Steam OpenID browser pages, refresh, logout, `/v1/me`.

use super::browser::{
    self, CSRF_COOKIE, LOGIN_COOKIE, POLICY, RequestInfo, cookie, csrf_token, csrf_valid,
    error_page, page,
};
use super::steam::{self, VerifyError};
use super::{
    AuthUser, RefreshOutcome, create_family, issue_tokens, parse_roles, revoke_family,
    rotate_refresh,
};
use crate::audit;
use crate::crypto::{hash_token, normalize_user_code, random_token, random_user_code};
use crate::error::{ApiErr, ApiResult, is_unique_violation};
use crate::ratelimit::Limit;
use crate::ratelimit::bucket_key;
use crate::state::{AppJson, AppState, ClientIp, html_escape, now_ms};
use axum::Json;
use axum::extract::{Form, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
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
    headers: HeaderMap,
) -> ApiResult<Json<DeviceAuthStart>> {
    state.limit(Limit::AuthIp, &ip)?;
    // SEC-005/008: device requests are cheap to create and fill a table; a tighter per-IP
    // budget (per /64 for IPv6) plus a global cap on pending requests.
    state.limit(Limit::DeviceStartIp, &ip)?;
    let now = now_ms();
    let pending: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM device_auth_requests WHERE status = 'pending' AND expires_at > $1",
    )
    .bind(now)
    .fetch_one(&state.db)
    .await?;
    if pending >= POLICY.max_pending_device_requests {
        tracing::warn!(pending, "device-flow pending cap reached");
        return Err(ApiErr::rate_limited(60));
    }
    let user_agent: Option<String> = headers
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .map(|ua| ua.chars().filter(|c| !c.is_control()).take(200).collect());
    let device_code = random_token();
    let ttl = state.cfg.device_code_ttl_s;
    for _ in 0..8 {
        let user_code = random_user_code();
        let res = sqlx::query(
            "INSERT INTO device_auth_requests
               (id, device_code_hash, user_code, status, created_at, expires_at, poll_interval_s,
                requester_ip, requester_user_agent)
             VALUES ($1, $2, $3, 'pending', $4, $5, $6, $7, $8)",
        )
        .bind(Uuid::now_v7())
        .bind(hash_token(&device_code))
        .bind(&user_code)
        .bind(now)
        .bind(now + i64::try_from(ttl).unwrap_or(600) * 1000)
        .bind(i32::try_from(state.cfg.device_poll_interval_s).unwrap_or(5))
        .bind(&ip)
        .bind(&user_agent)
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
    state.limit(Limit::DevicePollIp, &ip)?;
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
            let roles: Vec<String> =
                sqlx::query_scalar("SELECT role FROM user_roles WHERE user_id = $1 ORDER BY role")
                    .bind(user_id.0)
                    .fetch_all(&state.db)
                    .await?;
            audit::record(
                &state,
                Some(user_id),
                "auth.login",
                Some("token_family"),
                Some(family.to_string()),
                Some(&ip),
                json!({ "method": "steam_device", "roles": roles }),
            )
            .await;
            Ok(Json(DeviceTokenResponse::Complete { tokens }))
        }
        _ => Err(ApiErr::internal()),
    }
}

// ------------------------------------------------------------------ browser pages
//
// SEC-001 / SEC-005 / SEC-012. `GET /auth/steam/start?user_code=` (the `verification_url`)
// only renders a confirmation page (requester time, IP, client; CSRF cookie). The user's
// explicit click `POST`s `/auth/steam/start` (CSRF-checked), which binds the request to this
// browser with the `__Host-csl_login` cookie and redirects to Steam. The callback approves the
// device only for the browser holding that cookie. `POST /auth/steam/deny` cancels
// (CSRF-checked). GETs never change state.

#[derive(Deserialize)]
pub struct StartQuery {
    user_code: Option<String>,
}

#[derive(Deserialize)]
pub struct ConfirmForm {
    user_code: Option<String>,
    csrf: Option<String>,
}

struct PendingRequest {
    id: Uuid,
    code: String,
    created_at: i64,
    requester_ip: Option<String>,
    requester_user_agent: Option<String>,
    browser_binding_hash: Option<Vec<u8>>,
}

/// Per-IP device-flow starts per minute: a sixth of the auth budget, but at least
/// `min(budget, 10)` (60/min → 10).
/// Look up a pending request by user code. Unknown/expired codes count against a per-IP
/// budget (`rl_auth_ip_per_min / 3`) so codes cannot be enumerated.
async fn find_pending(
    state: &AppState,
    ip: &str,
    user_code: Option<&str>,
) -> ApiResult<PendingRequest> {
    let miss = || state.limit(Limit::CodeMissIp, ip);
    let Some(code) = user_code.and_then(normalize_user_code) else {
        miss()?;
        return Err(ApiErr::validation("invalid code"));
    };
    let row = sqlx::query(
        "SELECT id, created_at, requester_ip, requester_user_agent, browser_binding_hash
         FROM device_auth_requests
         WHERE user_code = $1 AND status = 'pending' AND expires_at > $2",
    )
    .bind(&code)
    .bind(now_ms())
    .fetch_optional(&state.db)
    .await?;
    let Some(row) = row else {
        miss()?;
        return Err(ApiErr::not_found("code not found or expired"));
    };
    Ok(PendingRequest {
        id: row.try_get("id")?,
        code,
        created_at: row.try_get("created_at")?,
        requester_ip: row.try_get("requester_ip")?,
        requester_user_agent: row.try_get("requester_user_agent")?,
        browser_binding_hash: row.try_get("browser_binding_hash")?,
    })
}

fn lookup_error_page(e: &ApiErr) -> Response {
    if e.status == StatusCode::TOO_MANY_REQUESTS {
        return error_page(e.status, "Too many attempts. Wait a minute and try again.");
    }
    error_page(
        e.status,
        "This sign-in code is invalid or has expired. Start again from CSL Capture.",
    )
}

/// `GET /auth/steam/start?user_code=` (also `GET /auth/steam/deny`) — confirmation page.
/// Never changes state (link previews and prefetchers are harmless).
pub async fn steam_start(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    headers: HeaderMap,
    Query(q): Query<StartQuery>,
) -> Response {
    if let Err(e) = state.limit(Limit::AuthIp, &ip) {
        return e.into_response();
    }
    let req = match find_pending(&state, &ip, q.user_code.as_deref()).await {
        Ok(r) => r,
        Err(e) => return lookup_error_page(&e),
    };
    // Reuse the browser's CSRF cookie so several open tabs stay valid.
    let (csrf_cookie, fresh) = match cookie(&headers, CSRF_COOKIE) {
        Some(c) => (c, false),
        None => (random_token(), true),
    };
    let csrf = csrf_token(&state.cfg.secret_key, &req.code, &csrf_cookie);
    let different_network = req
        .requester_ip
        .as_deref()
        .is_some_and(|r| bucket_key(&format!("ip:{r}")) != bucket_key(&format!("ip:{ip}")));
    let body = browser::confirmation_body(&RequestInfo {
        code: &req.code,
        created_at: req.created_at,
        now: now_ms(),
        requester_ip: req.requester_ip.as_deref(),
        requester_user_agent: req.requester_user_agent.as_deref(),
        different_network,
        csrf: &csrf,
    });
    let mut resp = page(StatusCode::OK, "Confirm sign-in", &body);
    if fresh {
        resp.headers_mut()
            .append(header::SET_COOKIE, browser::csrf_cookie(&csrf_cookie));
    }
    resp
}

/// Validate a confirm/deny form post: same origin, CSRF cookie + token.
fn check_form(state: &AppState, headers: &HeaderMap, code: &str, form: &ConfirmForm) -> bool {
    if !browser::same_origin(headers, &state.cfg.public_base_url) {
        return false;
    }
    let (Some(c), Some(t)) = (cookie(headers, CSRF_COOKIE), form.csrf.as_deref()) else {
        return false;
    };
    csrf_valid(&state.cfg.secret_key, code, &c, t)
}

/// `POST /auth/steam/start` (form `user_code`, `csrf`, `confirm=1`) — the user's explicit
/// confirmation: bind the request to this browser and redirect (303) to Steam.
pub async fn steam_confirm(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    headers: HeaderMap,
    Form(form): Form<ConfirmForm>,
) -> Response {
    if let Err(e) = state.limit(Limit::AuthIp, &ip) {
        return e.into_response();
    }
    let req = match find_pending(&state, &ip, form.user_code.as_deref()).await {
        Ok(r) => r,
        Err(e) => return lookup_error_page(&e),
    };
    if !check_form(&state, &headers, &req.code, &form) {
        return error_page(
            StatusCode::FORBIDDEN,
            "This confirmation did not come from the sign-in page. Open the link from CSL \
             Capture again.",
        );
    }
    // A request already bound to another browser cannot be taken over (SEC-012); the same
    // browser may confirm again (back button / retry).
    let current = cookie(&headers, LOGIN_COOKIE).map(|c| hash_token(&c));
    if let Some(bound) = &req.browser_binding_hash
        && current.as_deref() != Some(bound.as_slice())
    {
        return error_page(
            StatusCode::CONFLICT,
            "This sign-in is already being completed in another browser. Start again from \
             CSL Capture.",
        );
    }
    let login_nonce = random_token();
    let login_state = random_token();
    let updated = sqlx::query(
        "UPDATE device_auth_requests SET login_state_hash = $2, browser_binding_hash = $3
         WHERE id = $1 AND status = 'pending'
           AND (browser_binding_hash IS NULL OR browser_binding_hash = $4)",
    )
    .bind(req.id)
    .bind(hash_token(&login_state))
    .bind(hash_token(&login_nonce))
    .bind(req.browser_binding_hash.as_deref())
    .execute(&state.db)
    .await;
    match updated {
        Ok(r) if r.rows_affected() == 1 => {}
        Ok(_) => {
            return error_page(
                StatusCode::CONFLICT,
                "This sign-in changed in the meantime. Start again from CSL Capture.",
            );
        }
        Err(e) => return ApiErr::from(e).into_response(),
    }
    let return_to = steam::return_to_url(&state.cfg.public_base_url, &req.code, &login_state);
    let target = steam::build_checkid_url(
        &state.cfg.steam_openid_endpoint,
        &state.cfg.public_base_url,
        &return_to,
    );
    let mut resp = redirect(&target);
    resp.headers_mut()
        .append(header::SET_COOKIE, browser::login_cookie(&login_nonce));
    resp
}

/// 303 See Other (the confirmation is a POST).
fn redirect(target: &str) -> Response {
    match HeaderValue::from_str(target) {
        Ok(v) => {
            let mut resp = StatusCode::SEE_OTHER.into_response();
            resp.headers_mut().insert(header::LOCATION, v);
            resp.headers_mut()
                .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            resp
        }
        Err(_) => ApiErr::internal().into_response(),
    }
}

/// `POST /auth/steam/deny` (form `user_code`, `csrf`) — the user cancelled; the app sees
/// `denied`.
pub async fn steam_deny(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    headers: HeaderMap,
    Form(form): Form<ConfirmForm>,
) -> Response {
    if let Err(e) = state.limit(Limit::AuthIp, &ip) {
        return e.into_response();
    }
    let req = match find_pending(&state, &ip, form.user_code.as_deref()).await {
        Ok(r) => r,
        Err(e) => return lookup_error_page(&e),
    };
    if !check_form(&state, &headers, &req.code, &form) {
        return error_page(
            StatusCode::FORBIDDEN,
            "This cancellation did not come from the sign-in page.",
        );
    }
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

/// `GET /auth/steam/callback` — Steam returns here; verify, link user, approve the device
/// request. The login cookie is required (SEC-001) and cleared whatever the outcome.
pub async fn steam_callback(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    headers: HeaderMap,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    if let Err(e) = state.limit(Limit::AuthIp, &ip) {
        return e.into_response();
    }
    let login_cookie = cookie(&headers, LOGIN_COOKIE);
    let mut resp = match steam_callback_inner(&state, &ip, &params, login_cookie.as_deref()).await {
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
    };
    resp.headers_mut()
        .append(header::SET_COOKIE, browser::clear_login_cookie());
    resp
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
    login_cookie: Option<&str>,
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
        "SELECT id, login_state_hash, browser_binding_hash FROM device_auth_requests
         WHERE user_code = $1 AND status = 'pending' AND expires_at > $2",
    )
    .bind(&user_code)
    .bind(now_ms())
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| ApiErr::not_found("sign-in request not found or expired"))?;
    let request_id: Uuid = row.try_get("id")?;
    // SEC-001: only the browser that confirmed the request may complete it. Checked before
    // anything is sent to Steam.
    let binding: Option<Vec<u8>> = row.try_get("browser_binding_hash")?;
    let bound = match (binding.as_deref(), login_cookie) {
        (Some(b), Some(c)) => bool::from(b.ct_eq(&hash_token(c))),
        _ => false,
    };
    if !bound {
        return Err(ApiErr::validation(
            "this sign-in must be finished in the browser where it was started; start again \
             from CSL Capture",
        )
        .into());
    }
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
        // SEC-018: the bootstrap list only creates the *first* admin. Once any admin exists it
        // is ignored, so a role removed through the API stays removed.
        let any_admin: bool =
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM user_roles WHERE role = 'admin')")
                .fetch_one(&state.db)
                .await?;
        if !any_admin {
            ensure_role(state, id, Role::Admin, None).await?;
            audit::record(
                state,
                Some(id),
                "auth.bootstrap_admin",
                Some("user"),
                Some(id.to_string()),
                None,
                json!({ "steam_id": steam_id.to_string() }),
            )
            .await;
            tracing::warn!(user = %id, "bootstrap admin granted; remove CSL_BOOTSTRAP_ADMIN_STEAM_IDS");
        } else {
            tracing::warn!(
                "CSL_BOOTSTRAP_ADMIN_STEAM_IDS is set but an admin already exists; ignored                  (remove the variable)"
            );
        }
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
    state.limit(Limit::AuthIp, &ip)?;
    match rotate_refresh(&state, &req.refresh_token, &ip).await? {
        RefreshOutcome::Rotated { pair, .. } => Ok(Json(pair)),
        RefreshOutcome::Invalid => Err(ApiErr::unauthorized("invalid refresh token")),
        // ADR-0017: the same pair again, without new rows. Audited once per token.
        RefreshOutcome::Replayed {
            pair,
            user_id,
            family_id,
            first_replay_after_s,
        } => {
            if let Some(seconds_since_use) = first_replay_after_s {
                audit::record(
                    &state,
                    Some(user_id),
                    "auth.refresh_grace",
                    Some("token_family"),
                    Some(family_id.to_string()),
                    Some(&ip),
                    json!({ "seconds_since_use": seconds_since_use }),
                )
                .await;
            }
            Ok(Json(pair))
        }
        RefreshOutcome::Reuse {
            user_id,
            family_id,
            reason,
        } => {
            tracing::warn!(
                user = %user_id,
                family = %family_id,
                reason = reason.as_str(),
                "refresh token reuse detected; family revoked"
            );
            audit::record(
                &state,
                Some(user_id),
                "auth.refresh_reuse",
                Some("token_family"),
                Some(family_id.to_string()),
                Some(&ip),
                json!({ "reason": reason.as_str() }),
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
                .map(|r| super::role_str(*r))
                .collect::<Vec<_>>(),
        ),
        csl_account: None,
    }))
}
