//! Authentication: opaque bearer tokens, refresh rotation with reuse detection, RBAC extractors.
//!
//! SEC-005: sessions (token families) of editors/admins are short-lived: refresh tokens expire
//! after `CSL_STAFF_REFRESH_IDLE_S` (12 h) without use and the family after
//! `CSL_STAFF_SESSION_MAX_S` (7 d) from login, also when a player is promoted mid-session
//! (applied at the next refresh). Role changes and account deletion (SEC-204) require a recent
//! login ([`require_recent_login`]).

pub mod browser;
pub mod monitor;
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
    /// When this session (token family) was created, i.e. the Steam login time.
    pub session_started_at: i64,
    /// When the access token used for this request expires (Unix ms). F-45: a realtime socket
    /// is closed with `Goodbye { token_expired }` at this instant.
    pub access_expires_at: i64,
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

/// `user_roles.role` (names from csl-contracts, [`crate::wire`]).
pub fn role_str(r: Role) -> String {
    crate::wire::as_wire(&r)
}

pub fn parse_roles(names: &[String]) -> Vec<Role> {
    let mut roles = vec![Role::Player];
    for n in names {
        let Some(r) = crate::wire::from_wire::<Role>(n) else {
            continue;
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
///
/// ADR-0016: a monitoring credential (`csl_mon_` prefix) is refused here with `403` before any
/// database access. Every user-route extractor and the realtime upgrade go through this function,
/// so a route added later is closed to monitoring credentials by default; only
/// [`monitor::RequireMonitor`] accepts them.
pub async fn authenticate_token(state: &AppState, token: &str) -> ApiResult<AuthUser> {
    if csl_contracts::monitoring::is_monitoring_token(token) {
        // The id is not secret; the secret and the token itself are never logged.
        let id = csl_contracts::monitoring::MonitoringToken::parse(token).map(|t| t.id);
        tracing::warn!(credential = ?id, "monitoring credential presented on a non-monitor route");
        return Err(ApiErr::forbidden(
            "monitoring credentials can only read /v1/monitor/*",
        ));
    }
    let row = sqlx::query(
        "SELECT a.user_id, a.family_id, a.expires_at, u.steam_id, f.created_at AS family_created_at,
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
        session_started_at: row.try_get("family_created_at")?,
        access_expires_at: row.try_get("expires_at")?,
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

/// SEC-005 step-up: sensitive actions need a session that started at most
/// `CSL_STAFF_REAUTH_WINDOW_S` (default 600 s) ago: staff role changes and server-secret
/// operations, and (SEC-204) `DELETE /v1/me` for every user. `403 {code: "reauth_required"}`
/// otherwise; the client signs in again (device flow) and retries.
pub fn require_recent_login(user: &AuthUser) -> ApiResult<()> {
    let window = browser::POLICY.staff_reauth_window_s;
    if now_ms() - user.session_started_at <= to_ms(window) {
        return Ok(());
    }
    Err(ApiErr::reauth_required(window))
}

// ------------------------------------------------------------------ token lifecycle

const STAFF_ROLES_SQL: &str = "EXISTS (SELECT 1 FROM user_roles r WHERE r.user_id = f.user_id \
     AND r.role IN ('editor', 'admin'))";

pub async fn create_family(state: &AppState, user_id: UserId) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::now_v7();
    let now = now_ms();
    // m-10: insert and staff clamp in one transaction, so a staff family never exists with
    // the player lifetime (not even after a crash between the two statements).
    let mut tx = state.db.begin().await?;
    sqlx::query(
        "INSERT INTO token_families (id, user_id, created_at, last_refreshed_at, expires_at)
         VALUES ($1, $2, $3, $3, $4)",
    )
    .bind(id)
    .bind(user_id.0)
    .bind(now)
    .bind(now + to_ms(state.cfg.refresh_ttl_s))
    .execute(&mut *tx)
    .await?;
    // Staff sessions get the short absolute lifetime right away.
    clamp_staff_family(&mut tx, id).await?;
    tx.commit().await?;
    Ok(id)
}

/// Apply the staff lifetime to `family_id` if its user holds editor/admin; returns the
/// family's (possibly shortened) `expires_at`, whether it is a staff session, and its
/// `revoked_at`. The `UPDATE` takes the family row lock and `RETURNING` reads the latest
/// committed version, so under READ COMMITTED this is the fresh read that a joined
/// `SELECT … FOR UPDATE OF t` cannot give (ADR-0017, D17-04 (i)). Lock order everywhere is
/// token row, then family row; the revoke paths lock only families, so there is no cycle.
async fn clamp_staff_family(
    conn: &mut sqlx::PgConnection,
    family_id: Uuid,
) -> Result<(i64, bool, Option<i64>), sqlx::Error> {
    let row = sqlx::query(&format!(
        "UPDATE token_families f
            SET expires_at = CASE WHEN {STAFF_ROLES_SQL}
                                  THEN LEAST(f.expires_at, f.created_at + $2)
                                  ELSE f.expires_at END
          WHERE f.id = $1
          RETURNING f.expires_at, f.revoked_at, {STAFF_ROLES_SQL} AS staff"
    ))
    .bind(family_id)
    .bind(to_ms(browser::POLICY.staff_session_max_s))
    .fetch_one(&mut *conn)
    .await?;
    Ok((
        row.try_get("expires_at")?,
        row.try_get("staff")?,
        row.try_get("revoked_at")?,
    ))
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
    let (family_expires, staff, _) = clamp_staff_family(conn, family_id).await?;
    let refresh_ttl = if staff {
        state
            .cfg
            .refresh_ttl_s
            .min(browser::POLICY.staff_refresh_idle_s)
    } else {
        state.cfg.refresh_ttl_s
    };
    let access_expires = (now + to_ms(state.cfg.access_ttl_s)).min(family_expires);
    let refresh_expires = (now + to_ms(refresh_ttl)).min(family_expires);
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
    .bind(refresh_expires)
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
    tx.commit().await?;
    // F-31: close the family's open sockets now (Goodbye { session_revoked }).
    state.hub.revoke_families(&[family_id]);
    Ok(())
}

/// Revoke every live session of `user_id` except `keep` (role changes, account deletion).
/// Returns the revoked family ids.
pub async fn revoke_user_families(
    state: &AppState,
    user_id: UserId,
    keep: Option<Uuid>,
    reason: &str,
) -> Result<Vec<Uuid>, sqlx::Error> {
    let mut tx = state.db.begin().await?;
    let ids: Vec<Uuid> = sqlx::query_scalar(
        "UPDATE token_families SET revoked_at = $2, revoked_reason = $3
         WHERE user_id = $1 AND revoked_at IS NULL AND ($4::uuid IS NULL OR id <> $4)
         RETURNING id",
    )
    .bind(user_id.0)
    .bind(now_ms())
    .bind(reason)
    .bind(keep)
    .fetch_all(&mut *tx)
    .await?;
    sqlx::query("DELETE FROM access_tokens WHERE family_id = ANY($1)")
        .bind(&ids)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    // F-31: close their open sockets now (Goodbye { session_revoked }).
    state.hub.revoke_families(&ids);
    Ok(ids)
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
        "SELECT t.id, t.family_id, t.expires_at AS t_exp, t.used_at, f.user_id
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
    let t_exp: i64 = row.try_get("t_exp")?;
    // A player promoted to staff mid-session gets the staff lifetime from now on (SEC-005).
    // D17-04 (i): the family is re-read after the token row lock (the joined row may be a
    // stale snapshot if we waited on a transaction that revoked the family).
    let (f_exp, _, revoked_at) = clamp_staff_family(&mut tx, family_id).await?;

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
        // F-31: close the family's open sockets now.
        state.hub.revoke_families(&[family_id]);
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
