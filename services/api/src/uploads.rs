//! Multipart upload orchestration. The desktop never holds storage credentials: it asks us to
//! plan an upload, then for short-lived presigned part URLs, PUTs parts straight to R2, and
//! finally asks us to complete (we verify the part set and the final object size).
//!
//! Security round 1 (Agent 08b):
//! * SEC-006 — every presigned part URL signs `content-length` (= the planned size of that
//!   part, see [`part_len`]); at complete we also compare the provider's `ListParts` sizes and
//!   ETags with the plan before asking it to assemble the object.
//! * SEC-007 / SEC-023 — tiered quotas and daily caps ([`crate::quota`]) checked under a row
//!   lock in the transaction that records the upload; per-user rate limits on create/complete.
//! * F-06a — complete is idempotent (also when a previous attempt completed at the provider but
//!   not in the database); resume reports only parts with the planned size as completed.
//! * SEC-030 — provider error text is never echoed to clients.
//!
//! T2.8 (F-25):
//! * Integrity at complete — after the part-plan and `HEAD` size checks, a ranged read of the
//!   first KiB must look like an MP4 ([`crate::integrity`], residual risk and the place of a
//!   full-hash verifier documented there). Non-MP4 objects are deleted, `400` with
//!   `reason: not_mp4`.
//! * Global in-flight cap — the declared sizes of all active (non-stale) multipart uploads may
//!   not exceed `CSL_UPLOAD_INFLIGHT_MAX_BYTES`; a new upload over it gets `429 rate_limited`,
//!   `reason: upload_capacity`, `Retry-After` ([`check_capacity`]). The bytes never pass
//!   through the API, so "in flight" means "promised to the provider and not yet completed".
//!
//! T2.13a (code review M-1) — **two-phase create**: the checks above run in a short
//! transaction that reserves the upload as a `creating` row (counted by quota, daily cap,
//! capacity and the one-active-upload-per-clip index) and commits, releasing the user row lock,
//! the capacity advisory lock and the pooled connection; the provider's
//! `CreateMultipartUpload` runs with no transaction open; a second short statement records
//! `provider_upload_id` and `state = 'created'`. A failed provider call marks the reservation
//! `aborted` (compensation); a reservation orphaned by a crash is aborted by
//! [`abort_stale_reservations`] (maintenance prune). The cap semantics are unchanged: the
//! reservation is committed under the advisory lock, so concurrent creates on any instance
//! cannot overshoot.
//!
//! T2.9 (F-27): `complete` still cannot hash the bytes (it never sees them), so the clip's
//! `sha256` stays client-declared (`sha256_verified = 'pending'`) until the asynchronous
//! verifier ([`crate::verifier`]) streams the object and either marks it `verified` or
//! quarantines the clip. A quarantined clip cannot be uploaded again (`409`,
//! `reason: quarantined`).

use crate::auth::AuthUser;
use crate::clips::{fetch_clip, kind_tag, server_highlight};
use crate::config::MIB;
use crate::error::{ApiErr, ApiResult, is_unique_violation};
use crate::ratelimit::Limit;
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
use csl_storage::{PartEtag, PartInfo, StorageError};
use sqlx::Row;
use std::collections::BTreeSet;
use std::time::Duration;
use uuid::Uuid;

/// Only MP4 is accepted (content-type pinning).
pub const ALLOWED_CONTENT_TYPE: &str = "video/mp4";
const MAX_PRESIGN_PARTS_PER_REQUEST: usize = 200;
/// `Retry-After` when the global in-flight cap is reached.
pub const CAPACITY_RETRY_AFTER_S: u64 = 60;
/// `pg_advisory_xact_lock` key serialising capacity decisions ("CSLUPCAP").
const CAPACITY_LOCK_KEY: i64 = 0x4353_4C55_5043_4150;
/// A `creating` reservation older than this is orphaned (the provider call has its own, much
/// shorter, HTTP timeout) and is aborted by [`abort_stale_reservations`].
pub const CREATING_STALE_MS: i64 = 10 * 60 * 1000;

/// F-25: refuse a new upload of `size` bytes when the active uploads' declared bytes plus `size`
/// exceed `CSL_UPLOAD_INFLIGHT_MAX_BYTES`. Runs in the (short) transaction that records the
/// `creating` reservation, under a transaction-scoped advisory lock, so concurrent creates (on
/// any API instance) cannot overshoot the cap. Uploads created longer than `CSL_UPLOAD_INFLIGHT_STALE_S` ago are
/// considered abandoned and do not count.
pub async fn check_capacity(
    tx: &mut sqlx::PgConnection,
    state: &AppState,
    size: u64,
) -> ApiResult<()> {
    let cap = state.cfg.upload_inflight_max_bytes;
    if cap == 0 {
        return Ok(());
    }
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(CAPACITY_LOCK_KEY)
        .execute(&mut *tx)
        .await?;
    let stale_ms = i64::try_from(state.cfg.upload_inflight_stale.as_millis()).unwrap_or(i64::MAX);
    let used: i64 = sqlx::query_scalar(
        "SELECT COALESCE(sum(size_bytes), 0)::bigint FROM uploads
         WHERE state IN ('creating', 'created', 'uploading') AND created_at >= $1",
    )
    .bind(now_ms().saturating_sub(stale_ms))
    .fetch_one(&mut *tx)
    .await?;
    let used = u64::try_from(used).unwrap_or(0);
    if used.saturating_add(size) > cap {
        tracing::warn!(used, size, cap, "global upload capacity reached");
        let mut e = ApiErr::rate_limited(CAPACITY_RETRY_AFTER_S);
        e.message = "upload capacity is temporarily exhausted; retry later".into();
        return Err(e.with_reason(csl_contracts::api::ApiReason::UploadCapacity));
    }
    Ok(())
}

/// Plan a multipart upload: `(part_size, part_count)`.
///
/// Every part except the last has exactly `part_size` bytes, `part_size >= 5 MiB`
/// (S3/R2 minimum) and `part_count <= 10_000`. T2.15 (m-11): the planning itself is
/// csl-storage's ([`csl_storage::plan_parts_with`], the one copy of the R2 part rules); the
/// configured size is rounded up to whole MiB first, as the API always did. Fails only for an
/// empty object or one beyond the multipart limit, both refused before planning.
pub fn plan_parts(size: u64, default_part_size: u64) -> ApiResult<(u64, u32)> {
    let p = csl_storage::plan_parts_with(size, default_part_size.div_ceil(MIB) * MIB)
        .map_err(|e| ApiErr::validation(e.to_string()))?;
    Ok((p.part_size, p.part_count))
}

/// Planned size of part `n` (1-based) of a `size`-byte object split into `count` parts of
/// `part_size`: all parts are equal except the last, which holds the remainder. 0 for a part
/// number outside the plan (no such part can be valid).
pub fn part_len(size: u64, part_size: u64, count: u32, n: u32) -> u64 {
    let plan = csl_storage::PartPlan {
        part_size,
        part_count: count,
        total_size: size,
    };
    plan.range(n).map_or(0, |(start, end)| end - start)
}

fn norm_etag(e: &str) -> &str {
    e.trim().trim_matches('"')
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

impl UploadRow {
    fn size(&self) -> u64 {
        u64::try_from(self.size_bytes).unwrap_or(0)
    }
    fn psize(&self) -> u64 {
        u64::try_from(self.part_size).unwrap_or(0)
    }
    fn count(&self) -> u32 {
        u32::try_from(self.part_count).unwrap_or(0)
    }
    fn expected_len(&self, n: u32) -> u64 {
        part_len(self.size(), self.psize(), self.count(), n)
    }
}

/// Parts the provider holds with exactly the planned size (others must be re-uploaded).
fn to_completed(u: &UploadRow, parts: Vec<PartInfo>) -> Vec<CompletedPart> {
    let mut v: Vec<CompletedPart> = parts
        .into_iter()
        .filter(|p| {
            p.part_number >= 1
                && p.part_number <= u.count()
                && p.size_bytes == u.expected_len(p.part_number)
        })
        .map(|p| CompletedPart {
            part_number: p.part_number,
            etag: p.etag,
        })
        .collect();
    v.sort_by_key(|p| p.part_number);
    v
}

/// Mark the clip's upload as abandoned (object discarded) after a failed verification.
async fn discard(state: &AppState, u: &UploadRow) -> ApiResult<()> {
    let _ = state
        .store
        .abort_multipart(&u.object_key, &u.provider_upload_id)
        .await;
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
    Ok(())
}

/// `POST /v1/clips/{id}/upload` — start or resume.
pub async fn create(
    State(state): State<AppState>,
    user: AuthUser,
    Path(clip_id): Path<ClipId>,
    AppJson(req): AppJson<CreateUploadRequest>,
) -> ApiResult<Json<CreateUploadResponse>> {
    state.limit(Limit::UploadCreateUser, user.user_id)?;
    let clip_row = sqlx::query(
        "SELECT owner_id, size_bytes, sha256, upload_status, object_key, quarantined_at
         FROM clips WHERE id = $1",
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
    // F-27: the bytes uploaded for this clip did not match its declared sha256.
    if clip_row
        .try_get::<Option<i64>, _>("quarantined_at")?
        .is_some()
    {
        return Err(ApiErr::conflict(
            "clip is quarantined (uploaded content did not match its sha256); delete it and \
             register it again",
        )
        .with_reason(csl_contracts::api::ApiReason::Quarantined));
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
            .list_parts_detailed(&u.object_key, &u.provider_upload_id)
            .await
        {
            Ok(parts) => {
                return Ok(Json(CreateUploadResponse {
                    upload_id: UploadId(u.id),
                    clip_id,
                    part_size: u.psize(),
                    part_count: u.count(),
                    completed_parts: to_completed(&u, parts),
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

    // Phase 1 (M-1): quota + daily cap under the user's row lock and the capacity check under
    // the advisory lock (SEC-007, SEC-023, F-25), in a short transaction that reserves the
    // upload as a `creating` row and commits. No network call while the locks are held; a
    // failed check costs no storage operation.
    let (part_size, part_count) = plan_parts(req.size_bytes, state.cfg.default_part_size)?;
    let upload_id = Uuid::now_v7();
    let mut tx = state.db.begin().await?;
    crate::quota::check_upload(&mut tx, &state, &user, clip_id.0, req.size_bytes).await?;
    check_capacity(&mut tx, &state, req.size_bytes).await?;

    if clip_sha.is_none() {
        let r = sqlx::query("UPDATE clips SET sha256 = $2 WHERE id = $1 AND sha256 IS NULL")
            .bind(clip_id.0)
            .bind(&sha)
            .execute(&mut *tx)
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
    let now = now_ms();
    let reserved = sqlx::query(
        "INSERT INTO uploads (id, clip_id, owner_id, object_key, provider_upload_id, state,
            size_bytes, sha256, content_type, part_size, part_count, created_at, updated_at)
         VALUES ($1,$2,$3,$4,'','creating',$5,$6,$7,$8,$9,$10,$10)",
    )
    .bind(upload_id)
    .bind(clip_id.0)
    .bind(user.user_id.0)
    .bind(&key)
    .bind(i64::try_from(req.size_bytes).unwrap_or(i64::MAX))
    .bind(&sha)
    .bind(&req.content_type)
    .bind(i64::try_from(part_size).unwrap_or(i64::MAX))
    .bind(i32::try_from(part_count).unwrap_or(i32::MAX))
    .bind(now)
    .execute(&mut *tx)
    .await;
    if let Err(e) = reserved {
        return Err(if is_unique_violation(&e) {
            ApiErr::conflict("an upload for this clip is already in progress; retry to resume")
        } else {
            e.into()
        });
    }
    sqlx::query("UPDATE clips SET upload_status = 'uploading' WHERE id = $1")
        .bind(clip_id.0)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;

    // Phase 2: the provider session, with no transaction or lock held.
    let provider_id = match state.store.create_multipart(&key, &req.content_type).await {
        Ok(id) => id,
        Err(e) => {
            if let Err(db) = release_reservation(&state, upload_id, clip_id.0).await {
                tracing::warn!(error = %db, "could not release an upload reservation; the maintenance prune will");
            }
            return Err(storage_err(e));
        }
    };

    // Phase 3: record the provider session. Zero rows: the reservation disappeared meanwhile
    // (clip or account deleted, or aborted as stale), so the provider session is released.
    let recorded = sqlx::query(
        "UPDATE uploads SET provider_upload_id = $2, state = 'created', updated_at = $3
         WHERE id = $1 AND state = 'creating'",
    )
    .bind(upload_id)
    .bind(&provider_id)
    .bind(now_ms())
    .execute(&state.db)
    .await;
    match recorded {
        Ok(r) if r.rows_affected() == 1 => {}
        other => {
            let _ = state.store.abort_multipart(&key, &provider_id).await;
            return Err(match other {
                Err(e) => {
                    if let Err(db) = release_reservation(&state, upload_id, clip_id.0).await {
                        tracing::warn!(error = %db, "could not release an upload reservation");
                    }
                    e.into()
                }
                Ok(_) => ApiErr::conflict("the upload was cancelled while it was being created"),
            });
        }
    }
    Ok(Json(CreateUploadResponse {
        upload_id: UploadId(upload_id),
        clip_id,
        part_size,
        part_count,
        completed_parts: vec![],
    }))
}

/// M-1 compensation: abort a `creating` reservation whose provider call failed and, unless the
/// clip has another active upload, return the clip to `not_uploaded` (so it stops counting
/// against the quota).
async fn release_reservation(
    state: &AppState,
    upload: Uuid,
    clip: Uuid,
) -> Result<(), sqlx::Error> {
    let mut tx = state.db.begin().await?;
    sqlx::query("UPDATE uploads SET state = 'aborted', updated_at = $2 WHERE id = $1 AND state = 'creating'")
        .bind(upload)
        .bind(now_ms())
        .execute(&mut *tx)
        .await?;
    reset_idle_clips(&mut tx, &[clip]).await?;
    tx.commit().await
}

/// Clips in `uploading` without any active upload go back to `not_uploaded`.
async fn reset_idle_clips(
    conn: &mut sqlx::PgConnection,
    clips: &[Uuid],
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE clips c SET upload_status = 'not_uploaded'
         WHERE c.id = ANY($1) AND c.upload_status = 'uploading'
           AND NOT EXISTS (SELECT 1 FROM uploads u WHERE u.clip_id = c.id
                           AND u.state IN ('creating', 'created', 'uploading'))",
    )
    .bind(clips)
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// Maintenance (M-1): abort `creating` reservations older than [`CREATING_STALE_MS`] (an
/// instance crashed between reserving and recording the provider session; no provider session
/// id was ever stored, and the bucket's abort-incomplete-multipart rule cleans up a session the
/// provider may have created). Returns how many were aborted.
pub async fn abort_stale_reservations(state: &AppState) -> Result<u64, sqlx::Error> {
    let mut tx = state.db.begin().await?;
    let clips: Vec<Uuid> = sqlx::query_scalar(
        "UPDATE uploads SET state = 'aborted', updated_at = $1
         WHERE state = 'creating' AND created_at < $2
         RETURNING clip_id",
    )
    .bind(now_ms())
    .bind(now_ms() - CREATING_STALE_MS)
    .fetch_all(&mut *tx)
    .await?;
    reset_idle_clips(&mut tx, &clips).await?;
    tx.commit().await?;
    Ok(u64::try_from(clips.len()).unwrap_or(0))
}

/// Outcome of one [`reap_stale_uploads`] run.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ReapReport {
    /// Uploads moved to `aborted`.
    pub reaped: u64,
    /// Uploads whose provider abort failed (not `NotFound`); they back off exponentially.
    pub provider_abort_failed: u64,
    /// Uploads left alone because the provider had already assembled the object (a `complete`
    /// is in flight or its answer was lost); see [`reap_stale_uploads`].
    pub assembled_at_provider: u64,
    /// Uploads reaped although an object of the declared size exists at the key, because they
    /// passed the hard bound ([`REAP_ASSEMBLED_GRACE`]); the object is kept.
    pub assembled_object_kept: u64,
}

/// Lease a claimed row holds against other reaper runs while the provider is being called.
const REAP_LEASE_MS: i64 = 10 * 60_000;
/// First backoff after a provider failure; doubles per consecutive failure up to the cap.
const REAP_BACKOFF_BASE_MS: i64 = 15 * 60_000;
const REAP_BACKOFF_CAP_MS: i64 = 24 * 3_600_000;
/// Provider failures after which one run stops (a brown-out: do not burn the run on it).
const REAP_MAX_FAILURES_PER_RUN: u64 = 10;
/// Wall-clock budget of one run (checked between uploads; one provider call can add its own
/// request timeout on top).
const REAP_RUN_BUDGET: Duration = Duration::from_secs(10 * 60);

/// An upload this much older than the reap age is reaped even if an object exists at its key
/// (a stale object of an earlier attempt must not pin the upload, its quota and the clip's
/// `uploading` state forever). The object is kept.
/// Clock-skew tolerance for the object's `Last-Modified` against the upload's `created_at`.
const REAP_ASSEMBLED_SKEW_MS: i64 = 5 * 60_000;

/// Whether a HEAD result is the object this upload's `complete` assembled: the size matches
/// and the object is not older than the upload (minus skew). An object from an earlier attempt
/// (same size, written before this upload existed) must not pin the row. A missing
/// `Last-Modified` falls back to the size check alone.
fn assembled_for_upload(head: &csl_storage::ObjectHead, declared: i64, created_at_ms: i64) -> bool {
    if i64::try_from(head.size_bytes) != Ok(declared) {
        return false;
    }
    let Some(modified) = head.last_modified else {
        return true;
    };
    let modified_ms = modified
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(i64::MIN, |d| {
            i64::try_from(d.as_millis()).unwrap_or(i64::MAX)
        });
    modified_ms >= created_at_ms - REAP_ASSEMBLED_SKEW_MS
}

const REAP_ASSEMBLED_GRACE: Duration = Duration::from_secs(7 * 86_400);

type ReapClaim = (Uuid, Uuid, Uuid, String, String, String, i64, i64);

/// Maintenance (F-77): abort uploads still in `created`/`uploading` more than `older_than`
/// after they were created (the bucket's abort-incomplete-multipart lifecycle would drop the
/// parts anyway, leaving the row and the clip's `uploading` slot, i.e. its quota, stuck).
///
/// Per upload, in three steps, none of which holds a lock across a provider call (T77-03):
/// 1. **Claim**: one statement picks the oldest eligible row (`FOR UPDATE SKIP LOCKED`, so a
///    row a live request holds is never waited for) and sets `reap_next_at` to a short lease.
/// 2. **Provider**: `abort_multipart`. `NotFound` / `NoSuchUpload` means either the session
///    expired or a `complete` already assembled it. The two are told apart with `HEAD` on the
///    object key (T77-02): if the object exists with the declared size and is not older than
///    the upload (`Last-Modified >= created_at - 5 min`; absent header counts as fresh) the row
///    is left alone for `complete` (or a later run) and nothing is reset. Any other error (or a failing `HEAD`) records
///    `reap_attempts` and an exponential `reap_next_at` backoff (15 min doubling, cap 24 h) so
///    the row moves behind newer ones.
/// 3. **Finalize**: a transaction re-locks the row and re-checks that it is still
///    `created`/`uploading` (a `complete` or client abort may have won meanwhile), then, like
///    a client abort, the row becomes `aborted`, the clip returns to `not_uploaded` unless it
///    has another active upload, and an `upload.reaped` audit row is written.
///
/// `ObjectStore::head` returns only size, etag and content type (no `Last-Modified`), so "the
/// object belongs to this upload" is judged by its size equalling the upload's declared size,
/// bounded by age: an upload older than `older_than` + [`REAP_ASSEMBLED_GRACE`] is reaped
/// even if such an object exists (the object is kept, the audit row says
/// `assembled_object_kept`), so a stale object cannot pin an upload for good.
///
/// A run ends after `batch` uploads were handled (reaped or skipped as assembled), after
/// [`REAP_MAX_FAILURES_PER_RUN`] provider failures, or after [`REAP_RUN_BUDGET`].
pub async fn reap_stale_uploads(
    state: &AppState,
    older_than: Duration,
    batch: i64,
) -> Result<ReapReport, sqlx::Error> {
    reap_stale_uploads_within(state, older_than, batch, REAP_RUN_BUDGET).await
}

/// [`reap_stale_uploads`] with an explicit run budget (tests).
pub async fn reap_stale_uploads_within(
    state: &AppState,
    older_than: Duration,
    batch: i64,
    budget: Duration,
) -> Result<ReapReport, sqlx::Error> {
    let cutoff = now_ms() - i64::try_from(older_than.as_millis()).unwrap_or(i64::MAX);
    let started = std::time::Instant::now();
    let hard_cutoff = cutoff - i64::try_from(REAP_ASSEMBLED_GRACE.as_millis()).unwrap_or(i64::MAX);
    let mut report = ReapReport::default();
    let mut handled: i64 = 0;
    while handled < batch
        && report.provider_abort_failed < REAP_MAX_FAILURES_PER_RUN
        && started.elapsed() < budget
    {
        let now = now_ms();
        let claimed: Option<ReapClaim> = sqlx::query_as(
            "UPDATE uploads SET reap_next_at = $3
              WHERE id = (SELECT id FROM uploads
                           WHERE state IN ('created', 'uploading') AND created_at < $1
                             AND reap_next_at <= $2
                           ORDER BY created_at
                           LIMIT 1
                             FOR UPDATE SKIP LOCKED)
          RETURNING id, clip_id, owner_id, object_key, provider_upload_id, state, created_at,
                    size_bytes",
        )
        .bind(cutoff)
        .bind(now)
        .bind(now + REAP_LEASE_MS)
        .fetch_optional(&state.db)
        .await?;
        let Some((id, clip_id, owner_id, key, provider_id, prev_state, created_at, declared)) =
            claimed
        else {
            break;
        };
        let mut kept = false;
        let provider = match state.store.abort_multipart(&key, &provider_id).await {
            Ok(()) => Ok(false),
            Err(StorageError::NotFound) => state
                .store
                .head(&key)
                .await
                .map(|h| h.is_some_and(|h| assembled_for_upload(&h, declared, created_at))),
            Err(e) => Err(e),
        };
        match provider {
            Ok(false) => {}
            Ok(true) if created_at >= hard_cutoff => {
                tracing::info!(upload = %id, "stale upload already assembled at the provider; leaving it for complete");
                report.assembled_at_provider += 1;
                handled += 1;
                continue;
            }
            Ok(true) => kept = true,
            Err(e) => {
                tracing::warn!(upload = %id, error = %e, "stale upload: provider call failed; backing off");
                sqlx::query(
                    "UPDATE uploads
                        SET reap_attempts = reap_attempts + 1,
                            reap_next_at = $2 + LEAST($3 * (1::bigint << LEAST(reap_attempts, 7)), $4)
                      WHERE id = $1",
                )
                .bind(id)
                .bind(now_ms())
                .bind(REAP_BACKOFF_BASE_MS)
                .bind(REAP_BACKOFF_CAP_MS)
                .execute(&state.db)
                .await?;
                report.provider_abort_failed += 1;
                continue;
            }
        }
        let mut tx = state.db.begin().await?;
        let still_active: Option<String> = sqlx::query_scalar(
            "SELECT state FROM uploads
              WHERE id = $1 AND state IN ('created', 'uploading')
                FOR UPDATE",
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?;
        if still_active.is_none() {
            // A complete or a client abort committed first; nothing left to do.
            tx.rollback().await?;
            continue;
        }
        let now = now_ms();
        sqlx::query("UPDATE uploads SET state = 'aborted', updated_at = $2 WHERE id = $1")
            .bind(id)
            .bind(now)
            .execute(&mut *tx)
            .await?;
        reset_idle_clips(&mut tx, &[clip_id]).await?;
        sqlx::query(
            "INSERT INTO audit_log (at, actor_user_id, action, target_type, target_id, details)
             VALUES ($1, NULL, 'upload.reaped', 'upload', $2, $3)",
        )
        .bind(now)
        .bind(id.to_string())
        .bind(serde_json::json!({
            "clip_id": clip_id,
            "owner_id": owner_id,
            "state": prev_state,
            "age_s": (now - created_at) / 1000,
            "assembled_object_kept": kept,
        }))
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        report.reaped += 1;
        report.assembled_object_kept += u64::from(kept);
        handled += 1;
    }
    Ok(report)
}

/// `POST /v1/uploads/{id}/parts` — presigned PUT URLs (TTL <= 15 min).
pub async fn presign(
    State(state): State<AppState>,
    user: AuthUser,
    Path(id): Path<UploadId>,
    AppJson(req): AppJson<PresignPartsRequest>,
) -> ApiResult<Json<PresignPartsResponse>> {
    state.limit(Limit::PresignUser, user.user_id)?;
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
        // SEC-006: the URL only accepts a body of exactly the planned part size.
        let url = state
            .store
            .presign_upload_part(
                &u.object_key,
                &u.provider_upload_id,
                n,
                u.expected_len(n),
                ttl,
            )
            .map_err(storage_err)?;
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
    state.limit(Limit::UploadCompleteUser, user.user_id)?;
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
        "creating" => return Err(ApiErr::conflict("upload is still being created")),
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

    // SEC-006: compare what the provider actually holds with the plan before assembling.
    // NotFound means the provider session is gone: either a previous complete went through
    // at the provider but not here (F-06a: finish it), or it expired.
    let assembled = match state
        .store
        .list_parts_detailed(&u.object_key, &u.provider_upload_id)
        .await
    {
        Ok(held) => {
            let by_number: std::collections::HashMap<u32, &PartInfo> =
                held.iter().map(|p| (p.part_number, p)).collect();
            for p in &parts {
                let Some(h) = by_number.get(&p.part_number) else {
                    return Err(ApiErr::validation(format!(
                        "part {} has not been uploaded",
                        p.part_number
                    )));
                };
                if norm_etag(&h.etag) != norm_etag(&p.etag) {
                    return Err(ApiErr::validation(format!(
                        "etag of part {} does not match the uploaded part",
                        p.part_number
                    )));
                }
                let want = u.expected_len(p.part_number);
                if h.size_bytes != want {
                    return Err(ApiErr::validation(format!(
                        "part {} has {} bytes, expected {}; re-upload it",
                        p.part_number, h.size_bytes, want
                    ))
                    .with_extra("part_number", serde_json::json!(p.part_number)));
                }
            }
            false
        }
        Err(StorageError::NotFound) => true,
        Err(e) => return Err(storage_err(e)),
    };

    let assembled = assembled
        || match state
            .store
            .complete_multipart(&u.object_key, &u.provider_upload_id, &parts)
            .await
        {
            Ok(()) => false,
            // Concurrent complete won the race at the provider.
            Err(StorageError::NotFound) => true,
            Err(StorageError::InvalidRequest(_)) => {
                return Err(ApiErr::validation(
                    "the storage provider rejected the part list; check part numbers and etags",
                ));
            }
            Err(e) => return Err(storage_err(e)),
        };

    let head = state.store.head(&u.object_key).await.map_err(storage_err)?;
    let declared = u.size();
    match head.as_ref().map(|h| h.size_bytes) {
        Some(n) if n == declared => {}
        None if assembled => {
            return Err(ApiErr::conflict(
                "upload session no longer exists at the provider; start a new upload",
            ));
        }
        _ => {
            // Wrong size: do not keep the object.
            discard(&state, &u).await?;
            return Err(ApiErr::validation(
                "uploaded object size does not match the declared size; upload discarded",
            ));
        }
    }

    // F-25: the content must be an MP4 (one ranged read of the first KiB; no full download).
    match crate::integrity::check_object(state.store.as_ref(), &u.object_key, declared).await {
        Ok(crate::integrity::Verdict::Ok) => {}
        Ok(crate::integrity::Verdict::Rejected(why)) => {
            tracing::warn!(upload = %u.id, reason = %why, "upload rejected by the MP4 content check");
            discard(&state, &u).await?;
            return Err(ApiErr::validation(format!(
                "uploaded object is not an MP4 video ({why}); upload discarded"
            ))
            .with_reason(csl_contracts::api::ApiReason::NotMp4));
        }
        Err(e) => return Err(storage_err(e)),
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
    // m-2: only an active upload can complete; a concurrent abort that committed first wins.
    let first = sqlx::query(
        "UPDATE uploads SET state = 'completed', updated_at = $2, completed_at = $2
         WHERE id = $1 AND state IN ('created', 'uploading')",
    )
    .bind(u.id)
    .bind(now)
    .execute(&mut *tx)
    .await?
    .rows_affected()
        == 1;
    if !first {
        tx.rollback().await?;
        let current: Option<String> = sqlx::query_scalar("SELECT state FROM uploads WHERE id = $1")
            .bind(u.id)
            .fetch_optional(&state.db)
            .await?;
        if current.as_deref() != Some("completed") {
            return Err(ApiErr::conflict("upload was aborted"));
        }
        // A concurrent complete already finalised the clip (F-06a).
        let clip = fetch_clip(&state, u.clip_id)
            .await?
            .ok_or_else(ApiErr::internal)?;
        return Ok(Json(clip));
    }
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
    // The declared hash (`u.sha256`) is checked asynchronously by `crate::verifier` (F-27).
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
        Err(e) => return Err(storage_err(e)),
    }
    let mut tx = state.db.begin().await?;
    // m-2: a concurrent complete that committed first wins (409); never flip it to aborted.
    let aborted = sqlx::query(
        "UPDATE uploads SET state = 'aborted', updated_at = $2
         WHERE id = $1 AND state IN ('creating', 'created', 'uploading')",
    )
    .bind(u.id)
    .bind(now_ms())
    .execute(&mut *tx)
    .await?
    .rows_affected()
        == 1;
    if !aborted {
        tx.rollback().await?;
        let current: Option<String> = sqlx::query_scalar("SELECT state FROM uploads WHERE id = $1")
            .bind(u.id)
            .fetch_optional(&state.db)
            .await?;
        return match current.as_deref() {
            Some("completed") => Err(ApiErr::conflict("upload already completed")),
            _ => Ok(StatusCode::NO_CONTENT),
        };
    }
    sqlx::query("UPDATE clips SET upload_status = 'not_uploaded' WHERE id = $1 AND upload_status = 'uploading'")
        .bind(u.clip_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

/// SEC-030: storage failures never echo provider text to clients.
fn storage_err(e: StorageError) -> ApiErr {
    match e {
        StorageError::NotFound => ApiErr::not_found("object not found"),
        StorageError::InvalidRequest(m) => {
            tracing::warn!(error = %m, "storage request rejected");
            ApiErr::validation("the storage provider rejected the request")
        }
        other => other.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{GIB, MAX_PARTS, MIN_PART_SIZE};

    #[test]
    fn part_lengths_cover_the_object() {
        for size in [
            1u64,
            5 * MIB,
            16 * MIB,
            16 * MIB + 1,
            100 * MIB + 7,
            4 * GIB,
        ] {
            let (ps, count) = plan_parts(size, 16 * MIB).unwrap();
            let total: u64 = (1..=count).map(|n| part_len(size, ps, count, n)).sum();
            assert_eq!(total, size, "size {size}");
            for n in 1..count {
                assert_eq!(part_len(size, ps, count, n), ps);
            }
            let last = part_len(size, ps, count, count);
            assert!(last >= 1 && last <= ps, "size {size}");
        }
    }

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
            let (ps, count) = plan_parts(size, 16 * MIB).unwrap();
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
        assert_eq!(plan_parts(4 * GIB, 16 * MIB).unwrap(), (16 * MIB, 256));
        assert_eq!(plan_parts(10, 16 * MIB).unwrap(), (16 * MIB, 1));
        // tiny configured part size is lifted to the 5 MiB minimum
        assert_eq!(plan_parts(50 * MIB, MIB).unwrap().0, 5 * MIB);
        // huge object forces larger parts to stay within 10k
        let (ps, count) = plan_parts(500 * GIB, 16 * MIB).unwrap();
        assert!(u64::from(count) <= MAX_PARTS && ps > 16 * MIB);
        // A configured size that is not a whole number of MiB is rounded up (as before m-11).
        assert_eq!(plan_parts(100 * MIB, 10_000_000).unwrap().0, 10 * MIB);
        // Outside the plan: no valid length.
        assert_eq!(part_len(10, 16 * MIB, 1, 0), 0);
        assert_eq!(part_len(10, 16 * MIB, 1, 2), 0);
        assert!(plan_parts(0, 16 * MIB).is_err());
    }
}
