//! Clip metadata endpoints: register, list, get, delete, thumbnail upload.
//!
//! Trust model (ADR-0011 C-5, ADR-0014): the request has no owner/local_path/upload; the owner
//! comes from the token. Clients never author verified highlights: a clip references a
//! server-authored highlight by `highlight_id` and the backend copies it from its own row
//! ([`server_highlight`]), verified only if it belongs to the caller's SteamID; a client
//! `manual_highlight` is stored as `source: manual`. `match_context` is kept only when the
//! owner is on that match's roster.

use crate::audit;
use crate::auth::AuthUser;
use crate::error::{ApiErr, ApiResult, is_unique_violation};
use crate::page;
use crate::ratelimit::Limit;
use crate::state::{AppJson, AppState, ClientIp, now_ms};
use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use csl_contracts::api::{
    DownloadUrl, MAX_THUMBNAIL_BYTES, Page, PageQuery, RegisterClipRequest, THUMBNAIL_CONTENT_TYPE,
    ThumbnailUploadRequest,
};
use csl_contracts::clip::{ClipMetadata, MatchContext, UploadStatus};
use csl_contracts::highlight::{Highlight, HighlightKind, HighlightSource};
use csl_contracts::ids::{ClipId, MatchId, TournamentId, UserId};
use serde_json::json;
use sqlx::Row;
use sqlx::postgres::PgRow;
use uuid::Uuid;

pub const MAX_CLIP_DURATION_MS: u64 = 4 * 3600 * 1000;

/// Columns needed to rebuild a [`ClipMetadata`]; alias the clips table as `c`.
pub const CLIP_COLS: &str = "c.id, c.owner_id, c.metadata, c.upload_status, c.uploaded_at, \
    c.size_bytes, c.verified, c.object_key, c.sha256";

pub fn object_key(owner: Uuid, clip: Uuid) -> String {
    format!("clips/{owner}/{clip}.mp4")
}

pub fn kind_tag(k: &HighlightKind) -> String {
    serde_json::to_value(k)
        .ok()
        .and_then(|v| v.get("type").and_then(|t| t.as_str().map(str::to_owned)))
        .unwrap_or_else(|| "unknown".to_owned())
}

/// Rebuild the public [`ClipMetadata`] from a row selected with [`CLIP_COLS`].
pub fn clip_from_row(row: &PgRow) -> ApiResult<ClipMetadata> {
    let mut clip: ClipMetadata = serde_json::from_value(row.try_get("metadata")?).map_err(|e| {
        tracing::error!(error = %e, "stored clip metadata is corrupt");
        ApiErr::internal()
    })?;
    let owner: Uuid = row.try_get("owner_id")?;
    let status: String = row.try_get("upload_status")?;
    let uploaded_at: Option<i64> = row.try_get("uploaded_at")?;
    let size: i64 = row.try_get("size_bytes")?;
    let verified: bool = row.try_get("verified")?;
    clip.owner = Some(csl_contracts::ids::UserId(owner));
    clip.local_path = None;
    clip.upload = match status.as_str() {
        "uploaded" => UploadStatus::Uploaded {
            uploaded_at: uploaded_at.unwrap_or(0),
        },
        "uploading" => UploadStatus::Uploading {
            bytes_sent: 0,
            bytes_total: u64::try_from(size).unwrap_or(0),
        },
        _ => UploadStatus::NotUploaded,
    };
    if let Some(h) = clip.highlight.as_mut()
        && matches!(h.source, HighlightSource::Telemetry { .. })
    {
        h.source = HighlightSource::Telemetry { verified };
    }
    clip.sha256 = row.try_get("sha256")?;
    Ok(clip)
}

fn validate(state: &AppState, c: &mut ClipMetadata) -> ApiResult<()> {
    c.title = c.title.trim().to_owned();
    if c.title.is_empty() || c.title.chars().count() > 200 {
        return Err(ApiErr::validation("title must be 1..=200 characters"));
    }
    if c.duration_ms == 0 || c.duration_ms > MAX_CLIP_DURATION_MS {
        return Err(ApiErr::validation("duration_ms out of range"));
    }
    if c.size_bytes == 0 {
        return Err(ApiErr::validation("size_bytes must be positive"));
    }
    if c.size_bytes > state.cfg.max_clip_bytes {
        return Err(ApiErr::too_large(format!(
            "clip exceeds the {} byte limit",
            state.cfg.max_clip_bytes
        )));
    }
    if let Some(s) = c.sha256.as_mut() {
        *s = s.to_ascii_lowercase();
        if s.len() != 64 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(ApiErr::validation("sha256 must be 64 hex characters"));
        }
    }
    if c.tags.len() > 20
        || c.tags
            .iter()
            .any(|t| t.is_empty() || t.chars().count() > 40)
    {
        return Err(ApiErr::validation(
            "tags: at most 20, each 1..=40 characters",
        ));
    }
    if c.audio_tracks.len() > 8 {
        return Err(ApiErr::validation("too many audio tracks"));
    }
    let v = &c.video;
    if !(1..=16384).contains(&v.width) || !(1..=16384).contains(&v.height) {
        return Err(ApiErr::validation("video dimensions out of range"));
    }
    if !v.fps.is_finite() || v.fps <= 0.0 || v.fps > 1000.0 {
        return Err(ApiErr::validation("video fps out of range"));
    }
    if let Some(h) = &c.highlight {
        if !h.score.is_finite() || !(0.0..=100.0).contains(&h.score) {
            return Err(ApiErr::validation("highlight score must be within 0..=100"));
        }
        if h.event_ids.len() > 200 || h.kinds.len() > 16 || h.title.chars().count() > 200 {
            return Err(ApiErr::validation("highlight too large"));
        }
    }
    if let Some(m) = &c.match_context
        && (m.teams.len() > 32 || m.teams.iter().any(|t| t.chars().count() > 100))
    {
        return Err(ApiErr::validation("match_context too large"));
    }
    Ok(())
}

/// ADR-0014 (SEC-002): the server-authored highlight `id`, if it exists **and** belongs to
/// `steam_id`. Returned exactly as the backend highlight engine stored it, with
/// `source = telemetry { verified: true }`; clients never supply highlight content.
pub async fn server_highlight(
    state: &AppState,
    id: Uuid,
    steam_id: u64,
) -> Result<Option<Highlight>, sqlx::Error> {
    let body: Option<serde_json::Value> =
        sqlx::query_scalar("SELECT body FROM highlights WHERE id = $1 AND player_steam_id = $2")
            .bind(id)
            .bind(i64::try_from(steam_id).unwrap_or(0))
            .fetch_optional(&state.db)
            .await?;
    let Some(body) = body else { return Ok(None) };
    match serde_json::from_value::<Highlight>(body) {
        Ok(mut h) if h.id.0 == id && h.player.0 == steam_id => {
            h.source = HighlightSource::Telemetry { verified: true };
            Ok(Some(h))
        }
        Ok(_) => Ok(None),
        Err(e) => {
            tracing::error!(error = %e, highlight = %id, "stored highlight body is corrupt");
            Ok(None)
        }
    }
}

struct MatchLink {
    match_id: Uuid,
    tournament_id: Option<Uuid>,
    tournament_name: Option<String>,
    teams: Vec<String>,
    /// F-19: as reported by the game server; `None` when unknown (never inferred).
    map: Option<String>,
}

/// Resolve a client-claimed match; only accepted if the owner is on its roster.
async fn link_match(
    state: &AppState,
    steam_id: u64,
    match_id: Uuid,
) -> Result<Option<(MatchLink, String, String)>, sqlx::Error> {
    let row = sqlx::query(
        "SELECT m.id, m.tournament_id, m.tournament_name, m.format, m.region, m.map,
                COALESCE((SELECT array_agg(t.name ORDER BY t.team_key) FROM match_teams t
                          WHERE t.match_id = m.id), '{}') AS teams
         FROM matches m JOIN match_players mp ON mp.match_id = m.id AND mp.steam_id = $2
         WHERE m.id = $1",
    )
    .bind(match_id)
    .bind(i64::try_from(steam_id).unwrap_or(0))
    .fetch_optional(&state.db)
    .await?;
    let Some(row) = row else { return Ok(None) };
    Ok(Some((
        MatchLink {
            match_id: row.try_get("id")?,
            tournament_id: row.try_get("tournament_id")?,
            tournament_name: row.try_get("tournament_name")?,
            teams: row.try_get("teams")?,
            map: row.try_get("map")?,
        },
        row.try_get("format")?,
        row.try_get("region")?,
    )))
}

/// `POST /v1/clips`
pub async fn register(
    State(state): State<AppState>,
    user: AuthUser,
    crate::state::AppJson(req): crate::state::AppJson<RegisterClipRequest>,
) -> ApiResult<(StatusCode, Json<ClipMetadata>)> {
    // Owner comes from the token; the DTO has no owner/local_path/upload (ADR-0011, C-5).
    // ADR-0014: clients only author manual highlights; telemetry ones are references.
    req.validate_highlight().map_err(ApiErr::validation)?;
    let highlight_ref = req.effective_highlight_id();
    let mut clip = req.into_clip_metadata(user.user_id);
    validate(&state, &mut clip)?;
    // F-53 (ADR-0013 amendment): defence in depth. The desktop strips private tracks unless the
    // user opted in, which the server cannot see, so a registration that carries them is not
    // an error: it is logged and flagged to staff on the admin item.
    if csl_contracts::clip::tracks_may_contain_private_audio(&clip.audio_tracks) {
        tracing::warn!(
            clip_id = %clip.id,
            user_id = %user.user_id,
            "clip registered with audio tracks that may contain voice or microphone audio"
        );
    }
    let owner = user.user_id.0;
    let clip_id = clip.id.0;

    // Idempotent on id.
    if let Some(existing) = fetch_clip(&state, clip_id).await? {
        return if existing.owner == Some(user.user_id) {
            Ok((StatusCode::OK, Json(existing)))
        } else {
            Err(ApiErr::conflict("clip id already in use"))
        };
    }
    // Duplicate content for this owner.
    if let Some(sha) = &clip.sha256
        && let Some(dup) = fetch_clip_by_sha(&state, owner, sha).await?
    {
        return Err(dup_error(&dup));
    }

    // Server-side truth for the highlight (ADR-0014) and match linkage. A manual highlight is
    // always the caller's and never verified; a referenced server highlight replaces it
    // wholesale (kinds, score, window, match) and is the only way to get `verified`.
    let mut verified = false;
    if let Some(h) = clip.highlight.as_mut() {
        h.source = HighlightSource::Manual;
        h.player = user.steam_id;
    }
    if let Some(hid) = highlight_ref
        && let Some(h) = server_highlight(&state, hid.0, user.steam_id.0).await?
    {
        clip.highlight = Some(h);
        verified = true;
    }
    let claimed_match: Option<Uuid> =
        clip.match_context
            .as_ref()
            .map(|m| m.match_id.0)
            .or_else(|| {
                clip.highlight
                    .as_ref()
                    .and_then(|h| h.match_id)
                    .map(|m| m.0)
            });
    let mut link: Option<MatchLink> = None;
    if let Some(mid) = claimed_match
        && let Some((l, format, region)) = link_match(&state, user.steam_id.0, mid).await?
    {
        let ctx = clip.match_context.take();
        clip.match_context = Some(MatchContext {
            match_id: MatchId(l.match_id),
            tournament_id: l.tournament_id.map(TournamentId),
            tournament_name: l.tournament_name.clone(),
            format: serde_json::from_value(json!(format))
                .unwrap_or(csl_contracts::telemetry::TeamFormat::Other),
            region: serde_json::from_value(json!(region))
                .unwrap_or(csl_contracts::telemetry::Region::Other),
            round: ctx.as_ref().and_then(|c| c.round),
            teams: l.teams.clone(),
            // Server truth only: a client-supplied `map` is discarded with the rest of `ctx`.
            map: l.map.clone(),
        });
        link = Some(l);
    } else {
        clip.match_context = None;
    }
    if let Some(h) = clip.highlight.as_mut()
        && link.is_none()
    {
        h.match_id = None;
    }

    clip.owner = Some(user.user_id);
    clip.local_path = None;
    clip.upload = UploadStatus::NotUploaded;
    let metadata = serde_json::to_value(&clip).map_err(|_| ApiErr::internal())?;
    let kinds: Vec<String> = clip
        .highlight
        .as_ref()
        .map(|h| h.kinds.iter().map(kind_tag).collect())
        .unwrap_or_default();
    let score = clip.highlight.as_ref().map_or(0.0, |h| h.score);
    let now = now_ms();

    let res = sqlx::query(
        "INSERT INTO clips (id, owner_id, created_at, registered_at, title, duration_ms, size_bytes,
            sha256, metadata, object_key, highlight_id, highlight_score, highlight_kinds,
            player_steam_id, verified, match_id, tournament_id, tournament_name, team_names)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,$19)
         ON CONFLICT (id) DO NOTHING",
    )
    .bind(clip_id)
    .bind(owner)
    .bind(clip.created_at)
    .bind(now)
    .bind(&clip.title)
    .bind(i64::try_from(clip.duration_ms).unwrap_or(i64::MAX))
    .bind(i64::try_from(clip.size_bytes).unwrap_or(i64::MAX))
    .bind(&clip.sha256)
    .bind(metadata)
    .bind(object_key(owner, clip_id))
    // A pending (unresolved) server-highlight reference is kept for re-resolution at upload
    // completion (`uploads::complete`).
    .bind(highlight_ref.map(|h| h.0).or(clip.highlight.as_ref().map(|h| h.id.0)))
    .bind(score)
    .bind(&kinds)
    .bind(clip.highlight.as_ref().map(|h| i64::try_from(h.player.0).unwrap_or(0)))
    .bind(verified)
    .bind(link.as_ref().map(|l| l.match_id))
    .bind(link.as_ref().and_then(|l| l.tournament_id))
    .bind(link.as_ref().and_then(|l| l.tournament_name.clone()))
    .bind(link.as_ref().map(|l| l.teams.clone()).unwrap_or_default())
    .execute(&state.db)
    .await;
    match res {
        Ok(r) if r.rows_affected() == 1 => {}
        Ok(_) => {
            // Lost a race with a concurrent identical registration.
            let existing = fetch_clip(&state, clip_id)
                .await?
                .ok_or_else(ApiErr::internal)?;
            return if existing.owner == Some(user.user_id) {
                Ok((StatusCode::OK, Json(existing)))
            } else {
                Err(ApiErr::conflict("clip id already in use"))
            };
        }
        Err(e) if is_unique_violation(&e) => {
            if let Some(sha) = &clip.sha256
                && let Some(dup) = fetch_clip_by_sha(&state, owner, sha).await?
            {
                return Err(dup_error(&dup));
            }
            return Err(ApiErr::conflict("duplicate clip"));
        }
        Err(e) => return Err(e.into()),
    }
    let stored = fetch_clip(&state, clip_id)
        .await?
        .ok_or_else(ApiErr::internal)?;
    Ok((StatusCode::CREATED, Json(stored)))
}

/// `409` [`csl_contracts::api::ClipConflict`] body (`duplicate_clip`, F-06a).
fn dup_error(existing: &ClipMetadata) -> ApiErr {
    ApiErr::duplicate_clip("a clip with the same content is already registered")
        .with_extra("existing_clip_id", json!(existing.id))
        .with_extra(
            "existing",
            serde_json::to_value(existing).unwrap_or_default(),
        )
}

pub async fn fetch_clip(state: &AppState, id: Uuid) -> ApiResult<Option<ClipMetadata>> {
    let row = sqlx::query(&format!("SELECT {CLIP_COLS} FROM clips c WHERE c.id = $1"))
        .bind(id)
        .fetch_optional(&state.db)
        .await?;
    row.as_ref().map(clip_from_row).transpose()
}

async fn fetch_clip_by_sha(
    state: &AppState,
    owner: Uuid,
    sha: &str,
) -> ApiResult<Option<ClipMetadata>> {
    // F-27: a hash the verifier proved wrong (quarantined clip) is not trusted for dedupe;
    // pending ones are (see `crate::verifier`, "Duplicate detection").
    let row = sqlx::query(&format!(
        "SELECT {CLIP_COLS} FROM clips c
         WHERE c.owner_id = $1 AND c.sha256 = $2 AND c.sha256_verified <> 'mismatch'"
    ))
    .bind(owner)
    .bind(sha)
    .fetch_optional(&state.db)
    .await?;
    row.as_ref().map(clip_from_row).transpose()
}

/// `GET /v1/clips`
pub async fn list(
    State(state): State<AppState>,
    user: AuthUser,
    Query(q): Query<PageQuery>,
) -> ApiResult<Json<Page<ClipMetadata>>> {
    let limit = page::limit(q.limit);
    let (cur_ts, cur_id) = page::decode_i64(q.cursor.as_deref())?;
    let rows = sqlx::query(&format!(
        "SELECT {CLIP_COLS}, c.created_at FROM clips c
         WHERE c.owner_id = $1 AND ($2::bigint IS NULL OR (c.created_at, c.id) < ($2, $3))
         ORDER BY c.created_at DESC, c.id DESC LIMIT $4"
    ))
    .bind(user.user_id.0)
    .bind(cur_ts)
    .bind(cur_id)
    .bind(limit + 1)
    .fetch_all(&state.db)
    .await?;
    let has_more = i64::try_from(rows.len()).unwrap_or(0) > limit;
    let take = usize::try_from(limit).unwrap_or(50);
    let mut items = Vec::new();
    let mut next_cursor = None;
    for row in rows.iter().take(take) {
        items.push(clip_from_row(row)?);
    }
    if has_more && let Some(last) = rows.get(take - 1) {
        let ts: i64 = last.try_get("created_at")?;
        let id: Uuid = last.try_get("id")?;
        next_cursor = Some(page::encode(&ts.to_string(), id));
    }
    Ok(Json(Page { items, next_cursor }))
}

/// `GET /v1/clips/{id}` — owner or editor/admin. Others get 404 (no existence oracle).
pub async fn get(
    State(state): State<AppState>,
    user: AuthUser,
    Path(id): Path<ClipId>,
) -> ApiResult<Json<ClipMetadata>> {
    let clip = fetch_clip(&state, id.0)
        .await?
        .filter(|c| c.owner == Some(user.user_id) || user.is_editor())
        .ok_or_else(|| ApiErr::not_found("clip not found"))?;
    Ok(Json(clip))
}

/// `DELETE /v1/clips/{id}` — owner or admin. Removes the object (and any open multipart).
pub async fn delete(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    user: AuthUser,
    Path(id): Path<ClipId>,
) -> ApiResult<StatusCode> {
    let row = sqlx::query("SELECT owner_id, object_key FROM clips WHERE id = $1")
        .bind(id.0)
        .fetch_optional(&state.db)
        .await?;
    let Some(row) = row else {
        return Err(ApiErr::not_found("clip not found"));
    };
    let owner: Uuid = row.try_get("owner_id")?;
    let key: String = row.try_get("object_key")?;
    let is_owner = owner == user.user_id.0;
    if !is_owner && !user.is_admin() {
        // Editors may *see* others' clips but not delete them; hide existence from players.
        return Err(if user.is_editor() {
            ApiErr::forbidden("only the owner or an admin can delete a clip")
        } else {
            ApiErr::not_found("clip not found")
        });
    }
    let active = sqlx::query(
        "SELECT provider_upload_id FROM uploads WHERE clip_id = $1 AND state IN ('created','uploading')",
    )
    .bind(id.0)
    .fetch_all(&state.db)
    .await?;
    for u in active {
        let upload_id: String = u.try_get("provider_upload_id")?;
        match state.store.abort_multipart(&key, &upload_id).await {
            Ok(()) | Err(csl_storage::StorageError::NotFound) => {}
            Err(e) => return Err(e.into()),
        }
    }
    match state.store.delete(&key).await {
        Ok(()) | Err(csl_storage::StorageError::NotFound) => {}
        Err(e) => return Err(e.into()),
    }
    let thumb = csl_storage::thumbnail_object_key(&UserId(owner), &id);
    match state.store.delete(&thumb).await {
        Ok(()) | Err(csl_storage::StorageError::NotFound) => {}
        Err(e) => return Err(e.into()),
    }
    sqlx::query("DELETE FROM clips WHERE id = $1")
        .bind(id.0)
        .execute(&state.db)
        .await?;
    if !is_owner {
        audit::record(
            &state,
            Some(user.user_id),
            "clip.delete",
            Some("clip"),
            Some(id.to_string()),
            Some(&ip),
            json!({ "owner": owner }),
        )
        .await;
    }
    Ok(StatusCode::NO_CONTENT)
}

// ------------------------------------------------------------------ thumbnails

/// SEC-209: smallest accepted thumbnail. A real 640×360 JPEG is tens of KiB; anything below
/// this cannot be a usable image (the JFIF/Exif header alone is 20 bytes).
pub const MIN_THUMBNAIL_BYTES: u64 = 128;

/// The owner of `id` (404 for everybody else, including staff: thumbnails come from the
/// recording desktop). `409` for a quarantined clip (SEC-209: its thumbnail was removed with
/// the mismatching bytes and must not come back).
async fn owned_clip_owner(state: &AppState, user: &AuthUser, id: ClipId) -> ApiResult<Uuid> {
    let row: Option<(Uuid, Option<i64>)> =
        sqlx::query_as("SELECT owner_id, quarantined_at FROM clips WHERE id = $1")
            .bind(id.0)
            .fetch_optional(&state.db)
            .await?;
    let (owner, quarantined) = row
        .filter(|(o, _)| *o == user.user_id.0)
        .ok_or_else(|| ApiErr::not_found("clip not found"))?;
    if quarantined.is_some() {
        return Err(ApiErr::conflict(
            "this clip was quarantined (its upload did not match its sha256); delete it",
        ));
    }
    Ok(owner)
}

/// `POST /v1/clips/{id}/thumbnail` — owner only. Returns a presigned PUT for
/// `thumbs/{user_id}/{clip_id}.jpg` that only accepts exactly `size_bytes` bytes with
/// `Content-Type: image/jpeg` (both signed). Finish with `…/thumbnail/complete`.
pub async fn thumbnail_upload(
    State(state): State<AppState>,
    user: AuthUser,
    Path(id): Path<ClipId>,
    AppJson(req): AppJson<ThumbnailUploadRequest>,
) -> ApiResult<Json<DownloadUrl>> {
    state.limit(Limit::PresignUser, user.user_id)?;
    if req.content_type != THUMBNAIL_CONTENT_TYPE {
        return Err(ApiErr::validation("content_type must be image/jpeg"));
    }
    if req.size_bytes < MIN_THUMBNAIL_BYTES {
        return Err(ApiErr::validation(format!(
            "size_bytes must be at least {MIN_THUMBNAIL_BYTES}"
        )));
    }
    if req.size_bytes > MAX_THUMBNAIL_BYTES {
        return Err(ApiErr::too_large(format!(
            "thumbnails are limited to {MAX_THUMBNAIL_BYTES} bytes"
        )));
    }
    let owner = owned_clip_owner(&state, &user, id).await?;
    let key = csl_storage::thumbnail_object_key(&UserId(owner), &id);
    let ttl_s = state.cfg.presign_ttl_s.min(900);
    let url = state
        .store
        .presign_put(
            &key,
            THUMBNAIL_CONTENT_TYPE,
            req.size_bytes,
            std::time::Duration::from_secs(ttl_s),
        )
        .map_err(|e| {
            tracing::error!(error = %e, "thumbnail presign failed");
            ApiErr::bad_gateway("object storage error")
        })?;
    Ok(Json(DownloadUrl {
        url,
        expires_at: now_ms() + i64::try_from(ttl_s).unwrap_or(900) * 1000,
    }))
}

/// `POST /v1/clips/{id}/thumbnail/complete` — owner only. Checks the stored object (HEAD:
/// present, `image/jpeg`, [`MIN_THUMBNAIL_BYTES`]..=[`MAX_THUMBNAIL_BYTES`]; SEC-209: a ranged
/// read of the first 16 bytes must be a JPEG SOI with a JFIF or Exif header,
/// [`crate::integrity::sniff_jpeg`]) and sets `has_thumbnail`. An object that fails a check is
/// deleted. `204`.
pub async fn thumbnail_complete(
    State(state): State<AppState>,
    user: AuthUser,
    Path(id): Path<ClipId>,
) -> ApiResult<StatusCode> {
    let owner = owned_clip_owner(&state, &user, id).await?;
    let key = csl_storage::thumbnail_object_key(&UserId(owner), &id);
    let head = state.store.head(&key).await.map_err(|e| {
        tracing::error!(error = %e, "thumbnail head failed");
        ApiErr::bad_gateway("object storage error")
    })?;
    let Some(head) = head else {
        return Err(ApiErr::conflict("the thumbnail has not been uploaded"));
    };
    let type_ok = head
        .content_type
        .as_deref()
        .is_some_and(|t| t.eq_ignore_ascii_case(THUMBNAIL_CONTENT_TYPE));
    let size_ok = (MIN_THUMBNAIL_BYTES..=MAX_THUMBNAIL_BYTES).contains(&head.size_bytes);
    if !type_ok || !size_ok {
        let _ = state.store.delete(&key).await;
        return Err(ApiErr::validation(
            "the uploaded thumbnail is not an image/jpeg of 128 to 524288 bytes; discarded",
        ));
    }
    let prefix = state
        .store
        .read_prefix(&key, crate::integrity::JPEG_SNIFF_BYTES)
        .await
        .map_err(|e| {
            tracing::error!(error = %e, "thumbnail read failed");
            ApiErr::bad_gateway("object storage error")
        })?
        .ok_or_else(|| ApiErr::conflict("the thumbnail has not been uploaded"))?;
    if !crate::integrity::sniff_jpeg(&prefix) {
        let _ = state.store.delete(&key).await;
        return Err(ApiErr::validation(
            "the uploaded thumbnail is not a JPEG (JFIF or Exif) image; discarded",
        ));
    }
    sqlx::query("UPDATE clips SET has_thumbnail = true, thumbnail_updated_at = $2 WHERE id = $1")
        .bind(id.0)
        .bind(now_ms())
        .execute(&state.db)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}
