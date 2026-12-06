//! Authentication: opaque bearer tokens, refresh rotation with reuse detection, RBAC extractors.

pub mod routes;
pub mod steam;

use crate::crypto::{hash_token, random_token};
use crate::error::{ApiErr, ApiResult};
use crate::state::{AppState, now_ms};
use axum::extract::FromRequestParts;
use axum::http::header::AUTHORIZATION;
use axum::http::request::Parts;
use csl_contracts::api::{Role, TokenPair};
use csl_contracts::ids::{SteamId, UserId};
use sqlx::Row;
use uuid::Uuid;

#[derive(Debug, Clone)]
pub struct AuthUser {
    pub user_id: UserId,
    pub steam_id: SteamId,
    pub family_id: Uuid,
    /// Sorted lowest to highest privilege; always contains `Player`.
    pub roles: Vec<Role>,
}

fn rank(r: Role) -> u8 {
    match r {
        Role::Player => 0,
        Role::Editor => 1,
        Role::Admin => 2,
    }
}

pub fn role_str(r: Role) -> &'static str {
    match r {
        Role::Player => "player",
        Role::Editor => "editor",
        Role::Admin => "admin",
    }
}

pub fn parse_roles(names: &[String]) -> Vec<Role> {
    let mut roles = vec![Role::Player];
    for n in names {
        let r = match n.as_str() {
            "editor" => Role::Editor,
            "admin" => Role::Admin,
            _ => continue,
        };
        if !roles.contains(&r) {
            roles.push(r);
        }
    }
    roles.sort_by_key(|r| rank(*r));
    roles
}

impl AuthUser {
    /// Hierarchy: admin implies editor implies player.
    pub fn has_role(&self, needed: Role) -> bool {
        self.roles.iter().any(|r| rank(*r) >= rank(needed))
    }
    pub fn is_admin(&self) -> bool {
        self.has_role(Role::Admin)
    }
    pub fn is_editor(&self) -> bool {
        self.has_role(Role::Editor)
    }
}

pub fn bearer_from_headers(headers: &axum::http::HeaderMap) -> Option<String> {
    let v = headers.get(AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = v.split_once(' ')?;
    if scheme.eq_ignore_ascii_case("bearer") && !token.trim().is_empty() {
        Some(token.trim().to_owned())
    } else {
        None
    }
}

/// Resolve an access token to its user (checks expiry and family revocation).
pub async fn authenticate_token(state: &AppState, token: &str) -> ApiResult<AuthUser> {
    let row = sqlx::query(
        "SELECT a.user_id, a.family_id, u.steam_id,
                COALESCE((SELECT array_agg(r.role) FROM user_roles r WHERE r.user_id = u.id), '{}') AS roles
         FROM access_tokens a
         JOIN token_families f ON f.id = a.family_id
         JOIN users u ON u.id = a.user_id
         WHERE a.token_hash = $1 AND a.expires_at > $2 AND f.revoked_at IS NULL AND f.expires_at > $2",
    )
    .bind(hash_token(token))
    .bind(now_ms())
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| ApiErr::unauthorized("invalid or expired token"))?;
    let roles: Vec<String> = row.try_get("roles")?;
    let steam: i64 = row.try_get("steam_id")?;
    Ok(AuthUser {
        user_id: UserId(row.try_get("user_id")?),
        steam_id: SteamId(u64::try_from(steam).unwrap_or(0)),
        family_id: row.try_get("family_id")?,
        roles: parse_roles(&roles),
    })
}

impl FromRequestParts<AppState> for AuthUser {
    type Rejection = ApiErr;
    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, ApiErr> {
        let token = bearer_from_headers(&parts.headers)
            .ok_or_else(|| ApiErr::unauthorized("missing bearer token"))?;
        authenticate_token(state, &token).await
    }
}

/// `editor` or `admin`.
pub struct RequireEditor(pub AuthUser);
/// `admin` only.
pub struct RequireAdmin(pub AuthUser);

impl FromRequestParts<AppState> for RequireEditor {
    type Rejection = ApiErr;
    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, ApiErr> {
        let u = AuthUser::from_request_parts(parts, state).await?;
        if u.is_editor() {
            Ok(Self(u))
        } else {
            Err(ApiErr::forbidden("editor role required"))
        }
    }
}

impl FromRequestParts<AppState> for RequireAdmin {
    type Rejection = ApiErr;
    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, ApiErr> {
        let u = AuthUser::from_request_parts(parts, state).await?;
        if u.is_admin() {
            Ok(Self(u))
        } else {
            Err(ApiErr::forbidden("admin role required"))
        }
    }
}

// ------------------------------------------------------------------ token lifecycle

pub async fn create_family(state: &AppState, user_id: UserId) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::now_v7();
    let now = now_ms();
    sqlx::query(
        "INSERT INTO token_families (id, user_id, created_at, last_refreshed_at, expires_at)
         VALUES ($1, $2, $3, $3, $4)",
    )
    .bind(id)
    .bind(user_id.0)
    .bind(now)
    .bind(now + to_ms(state.cfg.refresh_ttl_s))
    .execute(&state.db)
    .await?;
    Ok(id)
}

fn to_ms(secs: u64) -> i64 {
    i64::try_from(secs)
        .unwrap_or(i64::MAX / 1000)
        .saturating_mul(1000)
}

/// Mint a fresh access + refresh token inside `family_id`.
pub async fn issue_tokens(
    state: &AppState,
    conn: &mut sqlx::PgConnection,
    user_id: UserId,
    family_id: Uuid,
) -> Result<TokenPair, sqlx::Error> {
    let now = now_ms();
    let access = random_token();
    let refresh = random_token();
    let access_expires = now + to_ms(state.cfg.access_ttl_s);
    sqlx::query(
        "INSERT INTO access_tokens (token_hash, family_id, user_id, expires_at) VALUES ($1,$2,$3,$4)",
    )
    .bind(hash_token(&access))
    .bind(family_id)
    .bind(user_id.0)
    .bind(access_expires)
    .execute(&mut *conn)
    .await?;
    sqlx::query(
        "INSERT INTO refresh_tokens (id, family_id, token_hash, created_at, expires_at)
         VALUES ($1,$2,$3,$4,$5)",
    )
    .bind(Uuid::now_v7())
    .bind(family_id)
    .bind(hash_token(&refresh))
    .bind(now)
    .bind(now + to_ms(state.cfg.refresh_ttl_s))
    .execute(&mut *conn)
    .await?;
    Ok(TokenPair {
        access_token: access,
        access_expires_at: access_expires,
        refresh_token: refresh,
    })
}

pub async fn revoke_family(
    state: &AppState,
    family_id: Uuid,
    reason: &str,
) -> Result<(), sqlx::Error> {
    let mut tx = state.db.begin().await?;
    sqlx::query(
        "UPDATE token_families SET revoked_at = $2, revoked_reason = $3
         WHERE id = $1 AND revoked_at IS NULL",
    )
    .bind(family_id)
    .bind(now_ms())
    .bind(reason)
    .execute(&mut *tx)
    .await?;
    sqlx::query("DELETE FROM access_tokens WHERE family_id = $1")
        .bind(family_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await
}

pub enum RefreshOutcome {
    Rotated {
        pair: TokenPair,
        user_id: UserId,
    },
    Invalid,
    /// An already-used refresh token was presented; the family has been revoked.
    Reuse {
        user_id: UserId,
        family_id: Uuid,
    },
}

pub async fn rotate_refresh(
    state: &AppState,
    refresh_token: &str,
) -> Result<RefreshOutcome, sqlx::Error> {
    let now = now_ms();
    let mut tx = state.db.begin().await?;
    let Some(row) = sqlx::query(
        "SELECT t.id, t.family_id, t.expires_at AS t_exp, t.used_at, f.user_id,
                f.revoked_at, f.expires_at AS f_exp
         FROM refresh_tokens t JOIN token_families f ON f.id = t.family_id
         WHERE t.token_hash = $1 FOR UPDATE OF t",
    )
    .bind(hash_token(refresh_token))
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Ok(RefreshOutcome::Invalid);
    };
    let token_id: Uuid = row.try_get("id")?;
    let family_id: Uuid = row.try_get("family_id")?;
    let user_id = UserId(row.try_get("user_id")?);
    let used_at: Option<i64> = row.try_get("used_at")?;
    let revoked_at: Option<i64> = row.try_get("revoked_at")?;
    let t_exp: i64 = row.try_get("t_exp")?;
    let f_exp: i64 = row.try_get("f_exp")?;

    if revoked_at.is_some() || t_exp <= now || f_exp <= now {
        return Ok(RefreshOutcome::Invalid);
    }
    if used_at.is_some() {
        sqlx::query(
            "UPDATE token_families SET revoked_at = $2, revoked_reason = 'refresh_reuse'
             WHERE id = $1 AND revoked_at IS NULL",
        )
        .bind(family_id)
        .bind(now)
        .execute(&mut *tx)
        .await?;
        sqlx::query("DELETE FROM access_tokens WHERE family_id = $1")
            .bind(family_id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        return Ok(RefreshOutcome::Reuse { user_id, family_id });
    }
    sqlx::query("UPDATE refresh_tokens SET used_at = $2 WHERE id = $1")
        .bind(token_id)
        .bind(now)
        .execute(&mut *tx)
        .await?;
    sqlx::query("UPDATE token_families SET last_refreshed_at = $2 WHERE id = $1")
        .bind(family_id)
        .bind(now)
        .execute(&mut *tx)
        .await?;
    let pair = issue_tokens(state, &mut tx, user_id, family_id).await?;
    tx.commit().await?;
    Ok(RefreshOutcome::Rotated { pair, user_id })
}
