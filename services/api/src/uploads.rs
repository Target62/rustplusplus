//! Multipart upload orchestration. The desktop never holds storage credentials: it asks us to
//! plan an upload, then for short-lived presigned part URLs, PUTs parts straight to R2, and
//! finally asks us to complete (we verify the part set and the final object size).

use crate::auth::AuthUser;
use crate::clips::{fetch_clip, kind_tag, server_highlight};
use crate::config::{MAX_PARTS, MIB, MIN_PART_SIZE};
use crate::error::{ApiErr, ApiResult, is_unique_violation};
use crate::state::{AppJson, AppState, now_ms};
use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use csl_contracts::api::{
    CompleteUploadRequest, CompletedPart, CreateUploadRequest, CreateUploadResponse,
    PresignPartsRequest, PresignPartsResponse, PresignedPart,
};
use csl_contracts::clip::ClipMetadata;
use csl_contracts::ids::{ClipId, UploadId};
use csl_storage::{PartEtag, StorageError};
use sqlx::Row;
use std::collections::BTreeSet;
use std::time::Duration;
use uuid::Uuid;

/// Only MP4 is accepted (content-type pinning).
pub const ALLOWED_CONTENT_TYPE: &str = "video/mp4";
const MAX_PRESIGN_PARTS_PER_REQUEST: usize = 200;

/// Plan a multipart upload: `(part_size, part_count)`.
///
/// Every part except the last has exactly `part_size` bytes, `part_size >= 5 MiB`
/// (S3/R2 minimum) and `part_count <= 10_000`.
pub fn plan_parts(size: u64, default_part_size: u64) -> (u64, u32) {
    let min_for_count = size.div_ceil(MAX_PARTS);
    let mut part_size = default_part_size.max(MIN_PART_SIZE).max(min_for_count);
    // Round up to whole MiB so part boundaries are tidy.
    part_size = part_size.div_ceil(MIB) * MIB;
    let count = size.div_ceil(part_size).max(1);
    (part_size, u32::try_from(count).unwrap_or(u32::MAX))
}

struct UploadRow {
    id: Uuid,
    clip_id: Uuid,
    owner_id: Uuid,
    object_key: String,
    provider_upload_id: String,
    state: String,
    size_bytes: i64,
    sha256: String,
    part_size: i64,
    part_count: i32,
}

impl UploadRow {
    fn from_row(r: &sqlx::postgres::PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: r.try_get("id")?,
            clip_id: r.try_get("clip_id")?,
            owner_id: r.try_get("owner_id")?,
            object_key: r.try_get("object_key")?,
            provider_upload_id: r.try_get("provider_upload_id")?,
            state: r.try_get("state")?,
            size_bytes: r.try_get("size_bytes")?,
            sha256: r.try_get("sha256")?,
            part_size: r.try_get("part_size")?,
            part_count: r.try_get("part_count")?,
        })
    }
}

const UPLOAD_COLS: &str = "id, clip_id, owner_id, object_key, provider_upload_id, state, \
    size_bytes, sha256, part_size, part_count";

async fn owned_upload(state: &AppState, user: &AuthUser, id: Uuid) -> ApiResult<UploadRow> {
    let row = sqlx::query(&format!("SELECT {UPLOAD_COLS} FROM uploads WHERE id = $1"))
        .bind(id)
        .fetch_optional(&state.db)
        .await?
        .map(|r| UploadRow::from_row(&r))
        .transpose()?
        .filter(|u| u.owner_id == user.user_id.0)
        .ok_or_else(|| ApiErr::not_found("upload not found"))?;
    Ok(row)
}

fn to_completed(parts: Vec<PartEtag>) -> Vec<CompletedPart> {
    let mut v: Vec<CompletedPart> = parts
        .into_iter()
        .map(|p| CompletedPart {
            part_number: p.part_number,
            etag: p.etag,
        })
        .collect();
    v.sort_by_key(|p| p.part_number);
    v
}

/// `POST /v1/clips/{id}/upload` — start or resume.
pub async fn create(
    State(state): State<AppState>,
    user: AuthUser,
    Path(clip_id): Path<ClipId>,
    AppJson(req): AppJson<CreateUploadRequest>,
) -> ApiResult<Json<CreateUploadResponse>> {
    let clip_row = sqlx::query(
        "SELECT owner_id, size_bytes, sha256, upload_status, object_key FROM clips WHERE id = $1",
    )
    .bind(clip_id.0)
    .fetch_optional(&state.db)
    .await?
    .filter(|r| r.try_get::<Uuid, _>("owner_id").ok() == Some(user.user_id.0))
    .ok_or_else(|| ApiErr::not_found("clip not found"))?;
    let clip_size: i64 = clip_row.try_get("size_bytes")?;
    let clip_sha: Option<String> = clip_row.try_get("sha256")?;
    let upload_status: String = clip_row.try_get("upload_status")?;
    let key: String = clip_row.try_get("object_key")?;

    if req.content_type != ALLOWED_CONTENT_TYPE {
        return Err(ApiErr::validation("content_type must be video/mp4"));
    }
    let sha = req.sha256.to_ascii_lowercase();
    if sha.len() != 64 || !sha.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(ApiErr::validation("sha256 must be 64 hex characters"));
    }
    if req.size_bytes == 0 {
        return Err(ApiErr::validation("size_bytes must be positive"));
    }
    if req.size_bytes > state.cfg.max_clip_bytes {
        return Err(ApiErr::too_large("clip exceeds the maximum size"));
    }
    if i64::try_from(req.size_bytes).ok() != Some(clip_size) {
        return Err(ApiErr::validation(
            "size_bytes does not match the registered clip",
        ));
    }
    if let Some(s) = &clip_sha
        && *s != sha
    {
        return Err(ApiErr::validation(
            "sha256 does not match the registered clip",
        ));
    }
    if upload_status == "uploaded" {
        return Err(ApiErr::conflict("clip is already uploaded"));
    }

    // Resume an active upload.
    let active = sqlx::query(&format!(
        "SELECT {UPLOAD_COLS} FROM uploads WHERE clip_id = $1 AND state IN ('created','uploading')"
    ))
    .bind(clip_id.0)
    .fetch_optional(&state.db)
    .await?
    .map(|r| UploadRow::from_row(&r))
    .transpose()?;
    if let Some(u) = active {
        match state
            .store
            .list_parts(&u.object_key, &u.provider_upload_id)
            .await
        {
            Ok(parts) => {
                return Ok(Json(CreateUploadResponse {
                    upload_id: UploadId(u.id),
                    clip_id,
                    part_size: u64::try_from(u.part_size).unwrap_or(0),
                    part_count: u32::try_from(u.part_count).unwrap_or(0),
                    completed_parts: to_completed(parts),
                }));
            }
            Err(StorageError::NotFound) => {
                // Provider lost/expired the session: retire it and start fresh.
                sqlx::query("UPDATE uploads SET state = 'aborted', updated_at = $2 WHERE id = $1")
                    .bind(u.id)
                    .bind(now_ms())
                    .execute(&state.db)
                    .await?;
            }
            Err(e) => return Err(e.into()),
        }
    }

    // Per-user quota (uploaded + in-flight clips, excluding this one).
    let used: i64 = sqlx::query_scalar(
        "SELECT COALESCE(SUM(size_bytes), 0)::bigint FROM clips
         WHERE owner_id = $1 AND id <> $2 AND upload_status IN ('uploaded', 'uploading')",
    )
    .bind(user.user_id.0)
    .bind(clip_id.0)
    .fetch_one(&state.db)
    .await?;
    let used = u64::try_from(used).unwrap_or(0);
    if used.saturating_add(req.size_bytes) > state.cfg.user_quota_bytes {
        return Err(ApiErr::too_large("storage quota exceeded"));
    }

    if clip_sha.is_none() {
        let r = sqlx::query("UPDATE clips SET sha256 = $2 WHERE id = $1 AND sha256 IS NULL")
            .bind(clip_id.0)
            .bind(&sha)
            .execute(&state.db)
            .await;
        match r {
            Ok(_) => {}
            Err(e) if is_unique_violation(&e) => {
                return Err(ApiErr::conflict(
                    "a clip with the same content is already registered",
                ));
            }
            Err(e) => return Err(e.into()),
        }
    }

    let (part_size, part_count) = plan_parts(req.size_bytes, state.cfg.default_part_size);
    let provider_id = state
        .store
        .create_multipart(&key, &req.content_type)
        .await?;
    let upload_id = Uuid::now_v7();
    let now = now_ms();
    let inserted = sqlx::query(
        "INSERT INTO uploads (id, clip_id, owner_id, object_key, provider_upload_id, state,
            size_bytes, sha256, content_type, part_size, part_count, created_at, updated_at)
         VALUES ($1,$2,$3,$4,$5,'created',$6,$7,$8,$9,$10,$11,$11)",
    )
    .bind(upload_id)
    .bind(clip_id.0)
    .bind(user.user_id.0)
    .bind(&key)
    .bind(&provider_id)
    .bind(i64::try_from(req.size_bytes).unwrap_or(i64::MAX))
    .bind(&sha)
    .bind(&req.content_type)
    .bind(i64::try_from(part_size).unwrap_or(i64::MAX))
    .bind(i32::try_from(part_count).unwrap_or(i32::MAX))
    .bind(now)
    .execute(&state.db)
    .await;
    if let Err(e) = inserted {
        // Lost a race with a concurrent create: release our provider session.
        let _ = state.store.abort_multipart(&key, &provider_id).await;
        return Err(if is_unique_violation(&e) {
            ApiErr::conflict("an upload for this clip is already in progress; retry to resume")
        } else {
            e.into()
        });
    }
    sqlx::query("UPDATE clips SET upload_status = 'uploading' WHERE id = $1")
        .bind(clip_id.0)
        .execute(&state.db)
        .await?;
    Ok(Json(CreateUploadResponse {
        upload_id: UploadId(upload_id),
        clip_id,
        part_size,
        part_count,
        completed_parts: vec![],
    }))
}

/// `POST /v1/uploads/{id}/parts` — presigned PUT URLs (TTL <= 15 min).
pub async fn presign(
    State(state): State<AppState>,
    user: AuthUser,
    Path(id): Path<UploadId>,
    AppJson(req): AppJson<PresignPartsRequest>,
) -> ApiResult<Json<PresignPartsResponse>> {
    state.check_rate(
        &format!("presign:{}", user.user_id),
        state.cfg.rl_presign_user_per_min,
    )?;
    let u = owned_upload(&state, &user, id.0).await?;
    if u.state != "created" && u.state != "uploading" {
        return Err(ApiErr::conflict("upload is not active"));
    }
    if req.part_numbers.is_empty() || req.part_numbers.len() > MAX_PRESIGN_PARTS_PER_REQUEST {
        return Err(ApiErr::validation(format!(
            "part_numbers must contain 1..={MAX_PRESIGN_PARTS_PER_REQUEST} entries"
        )));
    }
    let count = u32::try_from(u.part_count).unwrap_or(0);
    let wanted: BTreeSet<u32> = req.part_numbers.iter().copied().collect();
    if wanted.iter().any(|n| *n == 0 || *n > count) {
        return Err(ApiErr::validation(format!(
            "part numbers must be within 1..={count}"
        )));
    }
    let ttl = Duration::from_secs(state.cfg.presign_ttl_s);
    let expires_at = now_ms() + i64::try_from(state.cfg.presign_ttl_s).unwrap_or(900) * 1000;
    let mut parts = Vec::with_capacity(wanted.len());
    for n in wanted {
        let url = state
            .store
            .presign_upload_part(&u.object_key, &u.provider_upload_id, n, ttl)?;
        parts.push(PresignedPart {
            part_number: n,
            url,
            expires_at,
        });
    }
    sqlx::query("UPDATE uploads SET state = 'uploading', updated_at = $2 WHERE id = $1 AND state = 'created'")
        .bind(u.id)
        .bind(now_ms())
        .execute(&state.db)
        .await?;
    Ok(Json(PresignPartsResponse { parts }))
}

/// `POST /v1/uploads/{id}/complete`
pub async fn complete(
    State(state): State<AppState>,
    user: AuthUser,
    Path(id): Path<UploadId>,
    AppJson(req): AppJson<CompleteUploadRequest>,
) -> ApiResult<Json<ClipMetadata>> {
    let u = owned_upload(&state, &user, id.0).await?;
    match u.state.as_str() {
        "completed" => {
            // Idempotent retry.
            let clip = fetch_clip(&state, u.clip_id)
                .await?
                .ok_or_else(ApiErr::internal)?;
            return Ok(Json(clip));
        }
        "aborted" => return Err(ApiErr::conflict("upload was aborted")),
        _ => {}
    }
    let count = u32::try_from(u.part_count).unwrap_or(0);
    let mut seen = BTreeSet::new();
    for p in &req.parts {
        if p.part_number == 0 || p.part_number > count || p.etag.is_empty() || p.etag.len() > 256 {
            return Err(ApiErr::validation("invalid part entry"));
        }
        if !seen.insert(p.part_number) {
            return Err(ApiErr::validation("duplicate part number"));
        }
    }
    if seen.len() != usize::try_from(count).unwrap_or(0) {
        return Err(ApiErr::validation(format!(
            "all {count} parts are required (got {})",
            seen.len()
        )));
    }
    let mut parts: Vec<PartEtag> = req
        .parts
        .iter()
        .map(|p| PartEtag {
            part_number: p.part_number,
            etag: p.etag.clone(),
        })
        .collect();
    parts.sort_by_key(|p| p.part_number);

    match state
        .store
        .complete_multipart(&u.object_key, &u.provider_upload_id, &parts)
        .await
    {
        Ok(()) => {}
        Err(StorageError::InvalidRequest(m)) => return Err(ApiErr::validation(m)),
        Err(StorageError::NotFound) => {
            return Err(ApiErr::conflict(
                "upload session no longer exists at the provider",
            ));
        }
        Err(e) => return Err(e.into()),
    }

    let head = state.store.head(&u.object_key).await?;
    let declared = u64::try_from(u.size_bytes).unwrap_or(0);
    if head.as_ref().map(|h| h.size_bytes) != Some(declared) {
        // Wrong size: do not keep the object.
        let _ = state.store.delete(&u.object_key).await;
        let mut tx = state.db.begin().await?;
        sqlx::query("UPDATE uploads SET state = 'aborted', updated_at = $2 WHERE id = $1")
            .bind(u.id)
            .bind(now_ms())
            .execute(&mut *tx)
            .await?;
        sqlx::query("UPDATE clips SET upload_status = 'not_uploaded' WHERE id = $1")
            .bind(u.clip_id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        return Err(ApiErr::validation(
            "uploaded object size does not match the declared size; upload discarded",
        ));
    }

    // ADR-0014: a server-highlight reference that did not resolve at registration (the
    // highlight engine had not produced it yet) is resolved again now. Only the backend's own
    // row is ever copied into the clip.
    let pending: Option<(bool, Option<Uuid>)> =
        sqlx::query_as("SELECT verified, highlight_id FROM clips WHERE id = $1")
            .bind(u.clip_id)
            .fetch_optional(&state.db)
            .await?;
    let mut resolved = None;
    if let Some((false, Some(hid))) = pending
        && let Some(h) = server_highlight(&state, hid, user.steam_id.0).await?
    {
        let mut clip_now = fetch_clip(&state, u.clip_id)
            .await?
            .ok_or_else(ApiErr::internal)?;
        let kinds: Vec<String> = h.kinds.iter().map(kind_tag).collect();
        let (score, player) = (h.score, i64::try_from(h.player.0).unwrap_or(0));
        clip_now.highlight = Some(h);
        let metadata = serde_json::to_value(&clip_now).map_err(|_| ApiErr::internal())?;
        resolved = Some((metadata, score, kinds, player));
    }
    let now = now_ms();
    let mut tx = state.db.begin().await?;
    sqlx::query(
        "UPDATE uploads SET state = 'completed', updated_at = $2, completed_at = $2 WHERE id = $1",
    )
    .bind(u.id)
    .bind(now)
    .execute(&mut *tx)
    .await?;
    sqlx::query("UPDATE clips SET upload_status = 'uploaded', uploaded_at = $2 WHERE id = $1")
        .bind(u.clip_id)
        .bind(now)
        .execute(&mut *tx)
        .await?;
    if let Some((metadata, score, kinds, player)) = resolved {
        sqlx::query(
            "UPDATE clips SET metadata = $2, highlight_score = $3, highlight_kinds = $4,
                    player_steam_id = $5, verified = true
             WHERE id = $1",
        )
        .bind(u.clip_id)
        .bind(metadata)
        .bind(score)
        .bind(&kinds)
        .bind(player)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    let _ = u.sha256;
    let clip = fetch_clip(&state, u.clip_id)
        .await?
        .ok_or_else(ApiErr::internal)?;
    Ok(Json(clip))
}

/// `DELETE /v1/uploads/{id}` — abort.
pub async fn abort(
    State(state): State<AppState>,
    user: AuthUser,
    Path(id): Path<UploadId>,
) -> ApiResult<StatusCode> {
    let u = owned_upload(&state, &user, id.0).await?;
    match u.state.as_str() {
        "aborted" => return Ok(StatusCode::NO_CONTENT),
        "completed" => return Err(ApiErr::conflict("upload already completed")),
        _ => {}
    }
    match state
        .store
        .abort_multipart(&u.object_key, &u.provider_upload_id)
        .await
    {
        Ok(()) | Err(StorageError::NotFound) => {}
        Err(e) => return Err(e.into()),
    }
    let mut tx = state.db.begin().await?;
    sqlx::query("UPDATE uploads SET state = 'aborted', updated_at = $2 WHERE id = $1")
        .bind(u.id)
        .bind(now_ms())
        .execute(&mut *tx)
        .await?;
    sqlx::query("UPDATE clips SET upload_status = 'not_uploaded' WHERE id = $1 AND upload_status = 'uploading'")
        .bind(u.clip_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::GIB;

    #[test]
    fn part_plan_invariants() {
        for size in [
            1u64,
            MIB,
            5 * MIB,
            16 * MIB,
            16 * MIB + 1,
            100 * MIB,
            GIB,
            4 * GIB,
            100 * GIB,
            4_999_999_999_999,
        ] {
            let (ps, count) = plan_parts(size, 16 * MIB);
            assert!(ps >= MIN_PART_SIZE, "size {size}");
            assert!(u64::from(count) <= MAX_PARTS, "size {size}");
            assert!(u64::from(count) >= 1);
            // parts cover the object, and only the last may be short
            assert!(ps * u64::from(count) >= size);
            assert!(
                ps * u64::from(count - 1) < size,
                "size {size}: last part empty"
            );
        }
        assert_eq!(plan_parts(4 * GIB, 16 * MIB), (16 * MIB, 256));
        assert_eq!(plan_parts(10, 16 * MIB), (16 * MIB, 1));
        // tiny configured part size is lifted to the 5 MiB minimum
        assert_eq!(plan_parts(50 * MIB, MIB).0, 5 * MIB);
        // huge object forces larger parts to stay within 10k
        let (ps, count) = plan_parts(500 * GIB, 16 * MIB);
        assert!(u64::from(count) <= MAX_PARTS && ps > 16 * MIB);
    }
}
