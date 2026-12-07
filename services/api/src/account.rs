//! SEC-009: self-service account export and deletion, plus the retention hooks of
//! `docs/security/privacy-data-inventory.md` §2.
//!
//! * `GET /v1/me/export` — [`AccountExport`]: profile, roles, clips (metadata), sessions,
//!   the highlights detected for the user's SteamID and (SEC-208, format 2) the server-side
//!   clip state (review status/note, thumbnail, integrity check), the audit entries about the
//!   user (own actions with their IP; actions on the account without the actor), the matches
//!   whose roster names the SteamID with teams and round results, and the number of raw
//!   telemetry events naming the SteamID (GDPR Art. 15 / 20).
//! * `DELETE /v1/me` — erasure (Art. 17). SEC-204: needs a recent sign-in (session at most
//!   `CSL_STAFF_REAUTH_WINDOW_S`, default 10 min, old; else `403 reauth_required`), like role
//!   changes. Staged so that the database is consistent first and no object is ever orphaned:
//!   1. all sessions are revoked, open multipart uploads aborted (best effort; the bucket's
//!      abort-incomplete-multipart rule covers failures);
//!   2. in one transaction: every object key of the user (clip, `approved/` copy, thumbnail) is
//!      queued in `pending_object_deletions`, the audit trail is anonymised (actor, IP, user
//!      target and personal detail fields `steam_id`, `owner`, `editor`), the highlights
//!      detected for the user's SteamID are deleted (SEC-207), and the `users` row is deleted
//!      — which cascades to roles, sessions, device requests, clips, uploads and unlinks
//!      collections, review/assignment references;
//!   3. the queued objects are deleted right away; failures stay queued and are retried by
//!      [`process_pending_deletions`] (hook for the maintenance loop).
//!
//!   The last remaining admin cannot delete their account (`409`).
//!
//!   Kept after deletion (SEC-207, documented in SECURITY.md): tournament records produced by
//!   the game servers about every player, users and non-users alike — raw `telemetry_events`
//!   naming the SteamID (deleted by the telemetry retention, default 90 d) and the
//!   `matches`/`match_teams`/`match_players`/`rounds` rosters and results (no retention rule
//!   yet: lead/CSL decision). They are keyed by SteamID, not by the deleted account.
//! * [`retention_tick`] applies the proposed retention periods (audit log, raw telemetry,
//!   unclipped highlights, clip rows whose object expired). Intended to be called from the
//!   maintenance loop (Agent 08a owns `maintenance.rs`); every period is configurable and `0`
//!   disables that rule.

use crate::audit;
use crate::auth::{AuthUser, require_recent_login, revoke_user_families};
use crate::clips::{CLIP_COLS, clip_from_row};
use crate::error::{ApiErr, ApiResult};
use crate::ratelimit::Limit;
use crate::state::{AppState, now_ms};
use axum::Json;
use axum::extract::State;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use csl_contracts::api::{
    AccountAuditEntry, AccountClipState, AccountExport, AccountMatch, AccountProfile,
    AccountRoundResult, AccountSession, AdminMatchTeam,
};
use csl_contracts::highlight::Highlight;
use csl_contracts::ids::{ClipId, MatchId, SteamId, UserId};
use serde_json::json;
use sqlx::Row;
use std::collections::HashMap;
use std::sync::LazyLock;
use uuid::Uuid;

/// Version of the [`AccountExport`] layout.
pub const EXPORT_FORMAT_VERSION: u32 = 2;
const EXPORT_MAX_HIGHLIGHTS: i64 = 10_000;
const EXPORT_MAX_AUDIT: i64 = 10_000;
const EXPORT_MAX_MATCHES: i64 = 5_000;
const DAY_MS: i64 = 24 * 60 * 60 * 1000;

/// `GET /v1/me/export`
pub async fn export(State(state): State<AppState>, user: AuthUser) -> ApiResult<Response> {
    state.limit(Limit::AccountExportUser, user.user_id)?;
    let u = sqlx::query(
        "SELECT steam_id, display_name, avatar_url, created_at, last_login_at FROM users WHERE id = $1",
    )
    .bind(user.user_id.0)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| ApiErr::unauthorized("unknown user"))?;
    let steam: i64 = u.try_get("steam_id")?;
    let profile = AccountProfile {
        user_id: user.user_id,
        steam_id: SteamId(u64::try_from(steam).unwrap_or(0)),
        display_name: u.try_get("display_name")?,
        avatar_url: u.try_get("avatar_url")?,
        roles: user.roles.clone(),
        created_at: u.try_get("created_at")?,
        last_login_at: u.try_get("last_login_at")?,
    };

    let clips = sqlx::query(&format!(
        "SELECT {CLIP_COLS} FROM clips c WHERE c.owner_id = $1 ORDER BY c.created_at, c.id"
    ))
    .bind(user.user_id.0)
    .fetch_all(&state.db)
    .await?
    .iter()
    .map(clip_from_row)
    .collect::<ApiResult<Vec<_>>>()?;

    let sessions = sqlx::query(
        "SELECT id, created_at, last_refreshed_at, expires_at, revoked_at, revoked_reason
         FROM token_families WHERE user_id = $1 ORDER BY created_at DESC",
    )
    .bind(user.user_id.0)
    .fetch_all(&state.db)
    .await?
    .iter()
    .map(|r| {
        let id: Uuid = r.try_get("id")?;
        Ok(AccountSession {
            id,
            created_at: r.try_get("created_at")?,
            last_refreshed_at: r.try_get("last_refreshed_at")?,
            expires_at: r.try_get("expires_at")?,
            revoked_at: r.try_get("revoked_at")?,
            revoked_reason: r.try_get("revoked_reason")?,
            current: id == user.family_id,
        })
    })
    .collect::<Result<Vec<_>, sqlx::Error>>()?;

    let bodies: Vec<serde_json::Value> = sqlx::query_scalar(
        "SELECT body FROM highlights WHERE player_steam_id = $1 OR user_id = $2
         ORDER BY created_at, id LIMIT $3",
    )
    .bind(steam)
    .bind(user.user_id.0)
    .bind(EXPORT_MAX_HIGHLIGHTS)
    .fetch_all(&state.db)
    .await?;
    let highlights: Vec<Highlight> = bodies
        .into_iter()
        .filter_map(|b| serde_json::from_value(b).ok())
        .collect();

    let clip_states = export_clip_states(&state, user.user_id).await?;
    let audit = export_audit(&state, user.user_id).await?;
    let matches = export_matches(&state, steam).await?;
    let telemetry_events: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM telemetry_events WHERE involved @> ARRAY[$1]::bigint[]",
    )
    .bind(steam)
    .fetch_one(&state.db)
    .await?;

    let body = AccountExport {
        format_version: EXPORT_FORMAT_VERSION,
        exported_at: now_ms(),
        profile,
        clips,
        sessions,
        highlights,
        clip_states,
        audit,
        matches,
        telemetry_events_count: u64::try_from(telemetry_events).unwrap_or(0),
    };
    let mut resp = Json(body).into_response();
    resp.headers_mut().insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_static("attachment; filename=\"csl-account-export.json\""),
    );
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(resp)
}

/// SEC-208: server-side state of the user's clips, in the order of the exported `clips`.
async fn export_clip_states(
    state: &AppState,
    uid: UserId,
) -> Result<Vec<AccountClipState>, sqlx::Error> {
    sqlx::query(
        "SELECT id, review_status, review_note, reviewed_at, has_thumbnail, sha256_verified,
                quarantined_at
         FROM clips WHERE owner_id = $1 ORDER BY created_at, id",
    )
    .bind(uid.0)
    .fetch_all(&state.db)
    .await?
    .iter()
    .map(|r| {
        Ok(AccountClipState {
            clip_id: ClipId(r.try_get("id")?),
            review_status: crate::admin::parse_review(&r.try_get::<String, _>("review_status")?),
            review_note: r.try_get("review_note")?,
            reviewed_at: r.try_get("reviewed_at")?,
            has_thumbnail: r.try_get("has_thumbnail")?,
            sha256_verification: crate::admin::parse_sha256_state(
                &r.try_get::<String, _>("sha256_verified")?,
            ),
            quarantined_at: r.try_get("quarantined_at")?,
        })
    })
    .collect()
}

/// SEC-208: audit entries about the user. Own actions carry their IP; entries where another
/// user acted on this account carry neither that user's id nor their IP.
async fn export_audit(
    state: &AppState,
    uid: UserId,
) -> Result<Vec<AccountAuditEntry>, sqlx::Error> {
    sqlx::query(
        "SELECT at, action, target_type, target_id,
                COALESCE(actor_user_id = $1, false) AS by_me,
                CASE WHEN actor_user_id = $1 THEN ip END AS ip
         FROM audit_log
         WHERE actor_user_id = $1 OR (target_type = 'user' AND target_id = $2)
         ORDER BY at, id LIMIT $3",
    )
    .bind(uid.0)
    .bind(uid.0.to_string())
    .bind(EXPORT_MAX_AUDIT)
    .fetch_all(&state.db)
    .await?
    .iter()
    .map(|r| {
        Ok(AccountAuditEntry {
            at: r.try_get("at")?,
            action: r.try_get("action")?,
            target_type: r.try_get("target_type")?,
            target_id: r.try_get("target_id")?,
            by_me: r.try_get("by_me")?,
            ip: r.try_get("ip")?,
        })
    })
    .collect()
}

/// SEC-208: matches whose roster names `steam`, newest first, with teams and round results.
async fn export_matches(state: &AppState, steam: i64) -> Result<Vec<AccountMatch>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT m.id, mp.team_key, m.tournament_name, m.map, m.started_at, m.ended_at,
                m.winner_team_key
         FROM match_players mp JOIN matches m ON m.id = mp.match_id
         WHERE mp.steam_id = $1 ORDER BY m.started_at DESC, m.id LIMIT $2",
    )
    .bind(steam)
    .bind(EXPORT_MAX_MATCHES)
    .fetch_all(&state.db)
    .await?;
    let ids: Vec<Uuid> = rows
        .iter()
        .map(|r| r.try_get("id"))
        .collect::<Result<_, _>>()?;
    let mut teams: HashMap<Uuid, Vec<AdminMatchTeam>> = HashMap::new();
    for t in sqlx::query(
        "SELECT match_id, team_key, name, score FROM match_teams
         WHERE match_id = ANY($1) ORDER BY match_id, team_key",
    )
    .bind(&ids)
    .fetch_all(&state.db)
    .await?
    {
        let score: i32 = t.try_get("score")?;
        teams
            .entry(t.try_get("match_id")?)
            .or_default()
            .push(AdminMatchTeam {
                team_key: t.try_get("team_key")?,
                name: t.try_get("name")?,
                score: u32::try_from(score).unwrap_or(0),
            });
    }
    let mut rounds: HashMap<Uuid, Vec<AccountRoundResult>> = HashMap::new();
    for r in sqlx::query(
        "SELECT match_id, round, winner_team_key FROM rounds
         WHERE match_id = ANY($1) ORDER BY match_id, round",
    )
    .bind(&ids)
    .fetch_all(&state.db)
    .await?
    {
        let round: i32 = r.try_get("round")?;
        rounds
            .entry(r.try_get("match_id")?)
            .or_default()
            .push(AccountRoundResult {
                round: u32::try_from(round).unwrap_or(0),
                winner_team_key: r.try_get("winner_team_key")?,
            });
    }
    rows.iter()
        .map(|r| {
            let id: Uuid = r.try_get("id")?;
            Ok(AccountMatch {
                match_id: MatchId(id),
                team_key: r.try_get("team_key")?,
                tournament_name: r.try_get("tournament_name")?,
                map: r.try_get("map")?,
                started_at: r.try_get("started_at")?,
                ended_at: r.try_get("ended_at")?,
                winner_team_key: r.try_get("winner_team_key")?,
                teams: teams.remove(&id).unwrap_or_default(),
                rounds: rounds.remove(&id).unwrap_or_default(),
            })
        })
        .collect()
}

/// `DELETE /v1/me` — `204`. See the module docs for the stages.
pub async fn delete(State(state): State<AppState>, user: AuthUser) -> ApiResult<StatusCode> {
    state.limit(Limit::AccountDeleteUser, user.user_id)?;
    // SEC-204: irreversible, so a stolen (still valid) access token alone is not enough.
    require_recent_login(&user)?;
    let uid = user.user_id;

    if user.is_admin() {
        let others: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM user_roles WHERE role = 'admin' AND user_id <> $1",
        )
        .bind(uid.0)
        .fetch_one(&state.db)
        .await?;
        if others == 0 {
            return Err(ApiErr::conflict(
                "the last admin cannot delete their account; grant admin to someone else first",
            ));
        }
    }

    // Stage 1: no further activity.
    revoke_user_families(&state, uid, None, "account_deleted").await?;
    let active = sqlx::query(
        "SELECT object_key, provider_upload_id FROM uploads
         WHERE owner_id = $1 AND state IN ('created', 'uploading')",
    )
    .bind(uid.0)
    .fetch_all(&state.db)
    .await?;
    for r in &active {
        let key: String = r.try_get("object_key")?;
        let pid: String = r.try_get("provider_upload_id")?;
        if let Err(e) = state.store.abort_multipart(&key, &pid).await
            && !matches!(e, csl_storage::StorageError::NotFound)
        {
            tracing::warn!(error = %e, "abort of multipart upload failed during account deletion");
        }
    }

    // Stage 2: one transaction for every row change.
    let mut tx = state.db.begin().await?;
    let locked = sqlx::query("SELECT id FROM users WHERE id = $1 FOR UPDATE")
        .bind(uid.0)
        .fetch_optional(&mut *tx)
        .await?;
    if locked.is_none() {
        return Err(ApiErr::unauthorized("unknown user"));
    }
    let clip_rows = sqlx::query("SELECT id, object_key FROM clips WHERE owner_id = $1")
        .bind(uid.0)
        .fetch_all(&mut *tx)
        .await?;
    let mut keys = Vec::with_capacity(clip_rows.len() * 3);
    for r in &clip_rows {
        let clip = ClipId(r.try_get("id")?);
        keys.push(r.try_get::<String, _>("object_key")?);
        keys.push(csl_storage::approved_object_key(&uid, &clip));
        keys.push(csl_storage::thumbnail_object_key(&uid, &clip));
    }
    keys.sort();
    keys.dedup();
    sqlx::query(
        "INSERT INTO pending_object_deletions (object_key, reason, created_at)
         SELECT k, 'account_deleted', $2 FROM unnest($1::text[]) AS k
         ON CONFLICT (object_key) DO NOTHING",
    )
    .bind(&keys)
    .bind(now_ms())
    .execute(&mut *tx)
    .await?;
    anonymise_audit(&mut tx, uid).await?;
    // SEC-207: the highlights detected for the user exist to serve the user's clipping; they go
    // with the account (no other account can reference them: ADR-0014 binds a highlight to the
    // SteamID of the clip owner).
    let highlights_deleted =
        sqlx::query("DELETE FROM highlights WHERE player_steam_id = $1 OR user_id = $2")
            .bind(i64::try_from(user.steam_id.0).unwrap_or(-1))
            .bind(uid.0)
            .execute(&mut *tx)
            .await?
            .rows_affected();
    sqlx::query("DELETE FROM users WHERE id = $1")
        .bind(uid.0)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;

    // Stage 3: delete the objects now, within a time budget (m-8: a user with many clips or
    // a slow store must not hit the request timeout after the account is already gone);
    // leftovers stay queued and are retried by the maintenance hook. Cancelling mid-way is
    // safe: a key's queue row is removed only after its object is gone.
    let left = match tokio::time::timeout(
        state.cfg.account_delete_inline_budget,
        delete_queued(&state, &keys),
    )
    .await
    {
        Ok(left) => left?,
        Err(_) => {
            let left: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM pending_object_deletions WHERE object_key = ANY($1)",
            )
            .bind(&keys)
            .fetch_one(&state.db)
            .await?;
            tracing::info!(
                objects_pending = left,
                "account deletion: object deletion continues in the background job"
            );
            usize::try_from(left).unwrap_or(0)
        }
    };
    audit::record(
        &state,
        None,
        "account.delete",
        Some("user"),
        None,
        // No IP: the record must not re-identify the erased user.
        None,
        json!({
            "clips": clip_rows.len(),
            "highlights": highlights_deleted,
            "objects_pending": left,
        }),
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

/// Remove the user from the audit trail: actor id and IP of their own actions, the user id as a
/// target, and personal fields (`owner`, `steam_id`, and `editor` of `clip.assign`, SEC-207)
/// in details.
async fn anonymise_audit(conn: &mut sqlx::PgConnection, uid: UserId) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE audit_log SET actor_user_id = NULL, ip = NULL, details = details - 'steam_id'
         WHERE actor_user_id = $1",
    )
    .bind(uid.0)
    .execute(&mut *conn)
    .await?;
    sqlx::query(
        "UPDATE audit_log SET target_id = NULL, details = details - 'steam_id'
         WHERE target_type = 'user' AND target_id = $1",
    )
    .bind(uid.0.to_string())
    .execute(&mut *conn)
    .await?;
    sqlx::query("UPDATE audit_log SET details = details - 'owner' WHERE details->>'owner' = $1")
        .bind(uid.0.to_string())
        .execute(&mut *conn)
        .await?;
    // SEC-207: the deleted user as the assigned editor of a clip.
    sqlx::query(
        "UPDATE audit_log SET details = details - 'editor' || '{\"editor_deleted\": true}'
         WHERE details->>'editor' = $1",
    )
    .bind(uid.0.to_string())
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// Try to delete the given queued keys; returns how many remain queued.
pub(crate) async fn delete_queued(state: &AppState, keys: &[String]) -> Result<usize, sqlx::Error> {
    let mut left = 0;
    for key in keys {
        match state.store.delete(key).await {
            Ok(()) | Err(csl_storage::StorageError::NotFound) => {
                sqlx::query("DELETE FROM pending_object_deletions WHERE object_key = $1")
                    .bind(key)
                    .execute(&state.db)
                    .await?;
            }
            Err(e) => {
                left += 1;
                tracing::warn!(error = %e, "queued object deletion failed; will retry");
                sqlx::query(
                    "UPDATE pending_object_deletions SET attempts = attempts + 1, last_error = $2
                     WHERE object_key = $1",
                )
                .bind(key)
                .bind(e.to_string().chars().take(500).collect::<String>())
                .execute(&state.db)
                .await?;
            }
        }
    }
    Ok(left)
}

/// Maintenance hook: retry up to `limit` queued object deletions (oldest first). Returns the
/// number of objects deleted.
pub async fn process_pending_deletions(state: &AppState, limit: i64) -> Result<usize, sqlx::Error> {
    let keys: Vec<String> = sqlx::query_scalar(
        "SELECT object_key FROM pending_object_deletions ORDER BY attempts, created_at LIMIT $1",
    )
    .bind(limit.max(1))
    .fetch_all(&state.db)
    .await?;
    let left = delete_queued(state, &keys).await?;
    Ok(keys.len() - left)
}

// ------------------------------------------------------------------ retention

/// Retention periods in days (`0` disables a rule). Env: `CSL_RETENTION_AUDIT_AUTH_DAYS` (90),
/// `CSL_RETENTION_AUDIT_DAYS` (365), `CSL_RETENTION_TELEMETRY_DAYS` (90),
/// `CSL_RETENTION_HIGHLIGHT_DAYS` (90, highlights not referenced by a clip),
/// `CSL_CLIP_OBJECT_LIFETIME_DAYS` (90, must match the bucket's `clips/` lifecycle rule).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetentionPolicy {
    pub audit_auth_days: u32,
    pub audit_days: u32,
    pub telemetry_days: u32,
    pub highlight_days: u32,
    pub clip_object_days: u32,
}

impl Default for RetentionPolicy {
    fn default() -> Self {
        Self {
            audit_auth_days: 90,
            audit_days: 365,
            telemetry_days: 90,
            highlight_days: 90,
            clip_object_days: 90,
        }
    }
}

impl RetentionPolicy {
    pub fn from_lookup(get: impl Fn(&str) -> Option<String>) -> Result<Self, String> {
        let d = Self::default();
        let days = |name: &str, default: u32| -> Result<u32, String> {
            get(name).map_or(Ok(default), |v| {
                v.trim()
                    .parse::<u32>()
                    .ok()
                    .filter(|d| *d <= 36_500)
                    .ok_or_else(|| format!("{name} must be a number of days (0 disables)"))
            })
        };
        Ok(Self {
            audit_auth_days: days("CSL_RETENTION_AUDIT_AUTH_DAYS", d.audit_auth_days)?,
            audit_days: days("CSL_RETENTION_AUDIT_DAYS", d.audit_days)?,
            telemetry_days: days("CSL_RETENTION_TELEMETRY_DAYS", d.telemetry_days)?,
            highlight_days: days("CSL_RETENTION_HIGHLIGHT_DAYS", d.highlight_days)?,
            clip_object_days: days("CSL_CLIP_OBJECT_LIFETIME_DAYS", d.clip_object_days)?,
        })
    }
}

pub static RETENTION: LazyLock<RetentionPolicy> = LazyLock::new(|| {
    RetentionPolicy::from_lookup(|k| std::env::var(k).ok()).unwrap_or_else(|e| {
        tracing::error!(error = %e, "invalid retention configuration; using defaults");
        RetentionPolicy::default()
    })
});

/// What one [`retention_tick`] removed.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct RetentionReport {
    pub audit_rows: u64,
    pub telemetry_rows: u64,
    pub highlight_rows: u64,
    pub expired_clips: u64,
}

fn cutoff(now: i64, days: u32) -> Option<i64> {
    (days > 0).then(|| now - i64::from(days) * DAY_MS)
}

/// Maintenance hook: apply `policy` once. Batched (`batch` rows / clip HEADs per rule) so a
/// tick stays short; call it periodically (e.g. hourly).
pub async fn retention_tick(
    state: &AppState,
    policy: &RetentionPolicy,
    batch: i64,
) -> Result<RetentionReport, sqlx::Error> {
    let now = now_ms();
    let batch = batch.max(1);
    let mut rep = RetentionReport::default();
    if let Some(c) = cutoff(now, policy.audit_auth_days) {
        rep.audit_rows += sqlx::query(
            "DELETE FROM audit_log WHERE id IN (SELECT id FROM audit_log
               WHERE at < $1 AND action LIKE 'auth.%' LIMIT $2)",
        )
        .bind(c)
        .bind(batch)
        .execute(&state.db)
        .await?
        .rows_affected();
    }
    if let Some(c) = cutoff(now, policy.audit_days) {
        rep.audit_rows += sqlx::query(
            "DELETE FROM audit_log WHERE id IN (SELECT id FROM audit_log WHERE at < $1 LIMIT $2)",
        )
        .bind(c)
        .bind(batch)
        .execute(&state.db)
        .await?
        .rows_affected();
    }
    if let Some(c) = cutoff(now, policy.telemetry_days) {
        rep.telemetry_rows = sqlx::query(
            "DELETE FROM telemetry_events WHERE (server_id, secret_epoch, seq) IN (
               SELECT server_id, secret_epoch, seq FROM telemetry_events
               WHERE received_at < $1 LIMIT $2)",
        )
        .bind(c)
        .bind(batch)
        .execute(&state.db)
        .await?
        .rows_affected();
    }
    if let Some(c) = cutoff(now, policy.highlight_days) {
        rep.highlight_rows = sqlx::query(
            "DELETE FROM highlights h WHERE h.id IN (
               SELECT h2.id FROM highlights h2 WHERE h2.created_at < $1
                 AND NOT EXISTS (SELECT 1 FROM clips c WHERE c.highlight_id = h2.id)
               LIMIT $2)",
        )
        .bind(c)
        .bind(batch)
        .execute(&state.db)
        .await?
        .rows_affected();
    }
    if let Some(c) = cutoff(now, policy.clip_object_days) {
        // F-27: quarantined clips (object already deleted) expire like uploaded ones; the
        // audit entry of the quarantine follows the audit retention.
        let gone: Vec<(Uuid, Uuid)> = sqlx::query_as(
            "DELETE FROM clips WHERE id IN (SELECT id FROM clips
               WHERE quarantined_at IS NOT NULL AND quarantined_at < $1 LIMIT $2)
             RETURNING id, owner_id",
        )
        .bind(c)
        .bind(batch)
        .fetch_all(&state.db)
        .await?;
        let thumbs: Vec<String> = gone
            .iter()
            .map(|(id, owner)| csl_storage::thumbnail_object_key(&UserId(*owner), &ClipId(*id)))
            .collect();
        sqlx::query(
            "INSERT INTO pending_object_deletions (object_key, reason, created_at)
             SELECT k, 'clip_expired', $2 FROM unnest($1::text[]) AS k
             ON CONFLICT DO NOTHING",
        )
        .bind(&thumbs)
        .bind(now)
        .execute(&state.db)
        .await?;
        rep.expired_clips += u64::try_from(gone.len()).unwrap_or(0);

        // Rows whose object the bucket lifecycle has removed (HEAD says gone).
        let rows = sqlx::query(
            "SELECT id, owner_id, object_key FROM clips
             WHERE upload_status = 'uploaded' AND uploaded_at < $1
             ORDER BY uploaded_at LIMIT $2",
        )
        .bind(c)
        .bind(batch)
        .fetch_all(&state.db)
        .await?;
        for r in rows {
            let id: Uuid = r.try_get("id")?;
            let owner: Uuid = r.try_get("owner_id")?;
            let key: String = r.try_get("object_key")?;
            match state.store.head(&key).await {
                Ok(None) => {
                    let thumb = csl_storage::thumbnail_object_key(&UserId(owner), &ClipId(id));
                    sqlx::query(
                        "INSERT INTO pending_object_deletions (object_key, reason, created_at)
                         VALUES ($1, 'clip_expired', $2) ON CONFLICT DO NOTHING",
                    )
                    .bind(&thumb)
                    .bind(now)
                    .execute(&state.db)
                    .await?;
                    rep.expired_clips += sqlx::query("DELETE FROM clips WHERE id = $1")
                        .bind(id)
                        .execute(&state.db)
                        .await?
                        .rows_affected();
                }
                Ok(Some(_)) => {}
                Err(e) => {
                    tracing::warn!(error = %e, "retention: object HEAD failed; skipping tick");
                    break;
                }
            }
        }
    }
    Ok(rep)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retention_env() {
        let p = RetentionPolicy::from_lookup(|k| {
            (k == "CSL_RETENTION_AUDIT_DAYS").then(|| "0".to_owned())
        })
        .unwrap();
        assert_eq!(p.audit_days, 0);
        assert_eq!(p.audit_auth_days, 90);
        assert!(cutoff(1_000, 0).is_none());
        assert_eq!(cutoff(DAY_MS * 2, 1), Some(DAY_MS));
        assert!(RetentionPolicy::from_lookup(|_| Some("x".into())).is_err());
    }
}
