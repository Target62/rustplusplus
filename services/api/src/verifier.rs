//! F-27 (QA-E2E-01): asynchronous verification of the `sha256` a client declares for a clip.
//!
//! The desktop PUTs clips straight to R2 (ADR-0009), so the API never sees the bytes and
//! `complete` cannot hash them (see [`crate::integrity`] for what *is* checked synchronously).
//! Until this job has run, `clips.sha256` is only **client-declared**.
//!
//! # Job
//!
//! Runs from the maintenance task ([`crate::maintenance`]) every `CSL_MAINT_SHA256_INTERVAL_S`
//! (default 60 s; `0` disables). One run ([`run_once`]):
//!
//! 1. **Claims** up to `CSL_MAINT_SHA256_BATCH` (20) uploaded clips with
//!    `sha256_verified = 'pending'` whose `sha256_next_attempt_at` has passed, oldest first, but
//!    stops adding clips once their sizes exceed `CSL_MAINT_SHA256_MAX_BYTES` (20 GiB; the first
//!    clip is always taken so a clip larger than the budget still progresses). The claim is one
//!    `UPDATE … FROM (SELECT … FOR UPDATE SKIP LOCKED)` that pushes `sha256_next_attempt_at`
//!    forward by a **lease** and increments `sha256_attempts`: concurrent runs on other API
//!    instances skip claimed rows, and a run that dies leaves the clip to be retried when the
//!    lease ends. No transaction is held while hashing. The lease accounts for queueing
//!    inside the batch (T2.15, m-3): a clip's budget is its per-object timeout + 60 s, and the
//!    clip of rank `k` gets `now + (budgets of clips 1..k-1) / concurrency + own budget`, an
//!    upper bound on when it finishes since workers take clips in rank order; before, every
//!    clip got only its own budget and the last ones of a slow batch could be re-claimed by
//!    another instance before they started.
//! 2. **Hashes** the claimed objects, at most `CSL_MAINT_SHA256_CONCURRENCY` (2) at a time,
//!    with [`crate::store::Store::hash_object_with`]: one presigned `GET` streamed chunk by
//!    chunk into SHA-256 (constant memory, never the whole object; at most `size + 1` bytes
//!    are read). SEC-305: the same chunks feed a fresh [`crate::mp4_tracks::Mp4Scanner`] per
//!    attempt. It skips every box by length up to the object size and buffers only a `moov` of
//!    at most 16 MiB, so non-faststart files are read (F-66). On a hash match the resulting
//!    [`FileAudioCheck`] is stored with the verdict (`file_audio_*` columns, staff-only on the
//!    admin item). It never rejects or quarantines (ADR-0013 amendment 3): when the declaration
//!    understates what the file carries, a warning is logged and an `audit_log` row
//!    ([`AUDIT_FILE_AUDIO_UNDERSTATED`], target = the clip) is written (R-11). Each object has
//!    a timeout of 120 s + size / 4 MiB/s.
//! 3. **Records** the outcome, guarded by `sha256_verified = 'pending'` (idempotent):
//!    * equal → `verified`;
//!    * different → `mismatch` + **quarantine** ([`quarantine`]);
//!    * storage error, timeout or a byte count different from the declared size → retried
//!      with exponential backoff (1 min, 2, 4, … capped at 1 h); after
//!      `CSL_MAINT_SHA256_MAX_ATTEMPTS` (5) claims → `error` (stays unverified; an operator can
//!      re-queue with `UPDATE clips SET sha256_verified = 'pending', sha256_attempts = 0 …`);
//!    * object missing → `error` at once (nothing to retry).
//!
//! # File audio recheck (F-67)
//!
//! Clips verified before the file audio check existed are given one by [`request_file_audio_recheck`]
//! (`csl-api recheck-file-audio [LIMIT]`), which only sets `file_audio_recheck_requested`; the verifier
//! loop then runs [`recheck_once`]: same stream, same scanner, check recorded, flag cleared, and
//! `sha256_verified` / `upload_status` untouched, with one exception (R-03): when the stored
//! bytes no longer hash to the verified sha256, the clip is quarantined exactly like a mismatch
//! found by the main verifier (below). See the function docs.
//!
//! # Quarantine (mismatch)
//!
//! In one transaction: the clip becomes `upload_status = 'not_uploaded'` with
//! `quarantined_at`, which hides it from the editor queue, review/assign, downloads, storage
//! analytics and match clip counts (all of them require `uploaded`); it is removed from every
//! collection (positions compacted); its objects (clip, `approved/` copy and, SEC-209, the
//! thumbnail, with `has_thumbnail` cleared) are queued in
//! `pending_object_deletions`; an `audit_log` row `clip.quarantine` records the declared and
//! the actual hash. After the commit the objects are deleted right away (failures stay queued
//! for the pending-deletions job) and the owner's open sockets get
//! `ServerMessage::ClipQuarantined` (through the hub; in `postgres` mode the bus reaches every instance, ADR-0018).
//! The clip row stays (the owner sees it as not uploaded; `GET /v1/admin/clips/{id}` shows
//! `sha256_verification: mismatch`); uploading it again is refused, the owner deletes it.
//!
//! **Delete rather than move to a `quarantine/` prefix:** S3/R2 have no move — it would be a
//! server-side copy (multipart `UploadPartCopy` above 5 GiB, not in the `ObjectStore` trait,
//! which belongs to another agent) plus a delete, i.e. more provider calls that can fail half
//! way, and it would keep content that is by definition not what the user claimed to upload
//! (possibly hostile) in the bucket with no workflow that needs it. The forensic record that
//! matters (owner, declared and actual hash, size) is in the audit log.
//!
//! # Duplicate detection
//!
//! `409 duplicate_clip` keeps considering `pending` (and `verified`/`error`) hashes and ignores
//! `mismatch` ones (unique index `clips_owner_sha_idx … WHERE sha256_verified <> 'mismatch'`).
//! Restricting it to verified hashes would break its purpose: the desktop re-registers a clip
//! after a crash or reinstall *before* or while it is uploaded, i.e. long before the
//! asynchronous check, and would create duplicate rows (and double quota) in exactly the case
//! dedupe exists for. Trusting a pending hash is safe because dedupe is per owner: a client
//! that lies can only make *its own* later registration collide, and the lie is undone once
//! the verifier quarantines the clip (the hash stops counting).

use crate::mp4_tracks::{Layout, MAX_MOOV_BYTES, Mp4Scanner, UnknownReason, file_audio_check};
use crate::state::{AppState, now_ms};
use csl_contracts::api::FileAudioCheck;
use csl_contracts::ids::{ClipId, UserId};
use csl_contracts::realtime::ServerMessage;
use futures_util::StreamExt;
use serde_json::json;
use sqlx::Row;
use std::time::Duration;
use uuid::Uuid;

/// Assumed minimum throughput from object storage when sizing per-object timeouts.
const MIN_BYTES_PER_S: u64 = 4 * 1024 * 1024;
/// Fixed part of the per-object timeout.
const BASE_TIMEOUT: Duration = Duration::from_secs(120);
/// Lease margin beyond the per-object timeout.
const LEASE_MARGIN: Duration = Duration::from_secs(60);
/// First retry delay; doubles per attempt.
const RETRY_BASE: Duration = Duration::from_secs(60);
const RETRY_MAX: Duration = Duration::from_secs(3600);
/// Reason code of [`ServerMessage::ClipQuarantined`] and of the audit entry.
pub const REASON_SHA256_MISMATCH: &str = "sha256_mismatch";
/// Audit action written when a clip's declared audio understates what its file carries (R-11).
pub const AUDIT_FILE_AUDIO_UNDERSTATED: &str = "clip.file_audio_understated";

/// `CSL_MAINT_SHA256_*` (part of [`crate::maintenance::MaintenanceConfig`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifierConfig {
    /// `None` = disabled.
    pub every: Option<Duration>,
    /// Clips claimed per run.
    pub batch: i64,
    /// Object bytes per run (the first clip is always taken).
    pub max_bytes: u64,
    /// Objects hashed at the same time.
    pub concurrency: usize,
    /// Claims before a clip that keeps failing becomes `error`.
    pub max_attempts: i32,
}

impl Default for VerifierConfig {
    fn default() -> Self {
        Self {
            every: Some(Duration::from_secs(60)),
            batch: 20,
            max_bytes: 20 * 1024 * 1024 * 1024,
            concurrency: 2,
            max_attempts: 5,
        }
    }
}

/// Per-object timeout: 120 s + size at 4 MiB/s.
pub fn object_timeout(size: u64) -> Duration {
    BASE_TIMEOUT + Duration::from_secs(size / MIN_BYTES_PER_S)
}

/// Delay before claim number `attempts + 1` after a transient failure.
pub fn retry_delay(attempts: i32) -> Duration {
    let exp = u32::try_from(attempts.saturating_sub(1).clamp(0, 16)).unwrap_or(16);
    RETRY_BASE.saturating_mul(1u32 << exp).min(RETRY_MAX)
}

fn ms(d: Duration) -> i64 {
    i64::try_from(d.as_millis()).unwrap_or(i64::MAX)
}

/// What one [`run_once`] did.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct VerifyReport {
    pub claimed: usize,
    pub verified: usize,
    pub mismatched: usize,
    /// Transient failures that will be retried.
    pub retried: usize,
    /// Clips that became `error`.
    pub failed: usize,
}

#[derive(Debug, Clone)]
struct Claimed {
    id: Uuid,
    owner: Uuid,
    key: String,
    size: u64,
    declared: String,
    attempts: i32,
    /// The client-declared flag: any registered audio track may carry voice or microphone
    /// (unreadable metadata fails closed).
    declared_private: bool,
}

enum Outcome {
    /// The bytes hash to the declared value; the SEC-305 file audio check came from the same
    /// stream.
    Match(FileAudioCheck),
    Mismatch(String),
    Transient(String),
    Missing,
}

/// Claim a bounded batch (see the module docs). The lease is computed per clip from its size
/// and its rank in the batch (m-3), and the batch is returned in rank order.
async fn claim(state: &AppState, cfg: &VerifierConfig) -> Result<Vec<Claimed>, sqlx::Error> {
    let now = now_ms();
    let rows = sqlx::query(
        "WITH cand AS (
             SELECT id, size_bytes, sha256_next_attempt_at, uploaded_at FROM clips
             WHERE upload_status = 'uploaded' AND sha256_verified = 'pending'
               AND sha256 IS NOT NULL AND sha256_next_attempt_at <= $1
             ORDER BY sha256_next_attempt_at, uploaded_at, id
             LIMIT $2
             FOR UPDATE SKIP LOCKED
         ), budget AS (
             SELECT id,
                    sum(size_bytes) OVER w AS running,
                    row_number() OVER w AS rn
             FROM cand
             WINDOW w AS (ORDER BY sha256_next_attempt_at, uploaded_at, id
                          ROWS BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW)
         )
         UPDATE clips c
         SET sha256_attempts = c.sha256_attempts + 1,
             -- m-3: queue-aware lease. Clip `rn` starts once the clips ahead of it leave a
             -- worker free: with `$6` workers that is at most (their budgets) / $6 from now
             -- (greedy list scheduling keeps every worker busy until then). Its own budget is
             -- added on top. budget = $4 (base timeout + margin) + size / $5 (bytes per ms).
             sha256_next_attempt_at = $1 + (
                 ((b.rn - 1) * $4 + (b.running - c.size_bytes) * 1000 / $5) / $6
                 + $4 + c.size_bytes::numeric * 1000 / $5
             )::bigint
         FROM budget b
         WHERE c.id = b.id AND (b.rn = 1 OR b.running <= $3)
         RETURNING c.id, c.owner_id, c.object_key, c.size_bytes, c.sha256, c.sha256_attempts,
                   c.metadata, b.rn",
    )
    .bind(now)
    .bind(cfg.batch.max(1))
    .bind(i64::try_from(cfg.max_bytes).unwrap_or(i64::MAX))
    .bind(ms(BASE_TIMEOUT + LEASE_MARGIN))
    .bind(i64::try_from(MIN_BYTES_PER_S).unwrap_or(i64::MAX))
    .bind(i64::try_from(cfg.concurrency.max(1)).unwrap_or(1))
    .fetch_all(&state.db)
    .await?;
    let mut claimed = rows
        .iter()
        .map(|r| {
            Ok((
                r.try_get::<i64, _>("rn")?,
                Claimed {
                    id: r.try_get("id")?,
                    owner: r.try_get("owner_id")?,
                    key: r.try_get("object_key")?,
                    size: u64::try_from(r.try_get::<i64, _>("size_bytes")?).unwrap_or(0),
                    declared: r
                        .try_get::<Option<String>, _>("sha256")?
                        .unwrap_or_default()
                        .to_ascii_lowercase(),
                    attempts: r.try_get("sha256_attempts")?,
                    declared_private: declared_private(r.try_get("id")?, r.try_get("metadata")?),
                },
            ))
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;
    // RETURNING order is unspecified: hash in lease (rank) order, which the leases assume.
    claimed.sort_by_key(|(rn, _)| *rn);
    Ok(claimed.into_iter().map(|(_, c)| c).collect())
}

/// The declared private-audio flag of stored clip metadata. Fails closed: metadata that does
/// not parse counts as declared private, so a clip is never reported as "understated" because of
/// a read problem here.
fn declared_private(clip: Uuid, metadata: serde_json::Value) -> bool {
    match serde_json::from_value::<csl_contracts::clip::ClipMetadata>(metadata) {
        Ok(m) => csl_contracts::clip::tracks_may_contain_private_audio(&m.audio_tracks),
        Err(e) => {
            // R-15: this also hides `declared_understates` for the clip, so make it visible.
            tracing::warn!(
                %clip, error = %e,
                "stored clip metadata does not parse; treating the declaration as private"
            );
            true
        }
    }
}

async fn hash(state: &AppState, c: &Claimed) -> Outcome {
    // SEC-305: a fresh scanner per attempt (a retry restarts at byte 0), walking up to the
    // object size (F-66; the tap never sees more). It sees the same
    // stream as the hash and stops buffering once `moov` has been read.
    let mut scanner = Some(Mp4Scanner::new(c.size, MAX_MOOV_BYTES));
    let mut tap = |chunk: &[u8]| {
        if let Some(s) = scanner.as_mut() {
            s.push(chunk);
        }
    };
    let fut = state.store.hash_object_with(&c.key, c.size, &mut tap);
    match tokio::time::timeout(object_timeout(c.size), fut).await {
        Err(_) => Outcome::Transient("timed out".into()),
        Ok(Err(e)) => Outcome::Transient(e.to_string()),
        Ok(Ok(None)) => Outcome::Missing,
        Ok(Ok(Some(d))) if d.bytes != c.size => {
            Outcome::Transient(format!("read {} bytes, expected {}", d.bytes, c.size))
        }
        Ok(Ok(Some(d))) => {
            let actual = d.sha256_hex();
            if actual == c.declared {
                let layout = scanner
                    .take()
                    .map_or(Layout::Unknown(UnknownReason::NoMoov), Mp4Scanner::finish);
                Outcome::Match(file_audio_check(&layout, c.declared_private))
            } else {
                Outcome::Mismatch(actual)
            }
        }
    }
}

/// Mark a pending clip `verified` or `error`; false when it was no longer pending.
async fn finish(
    state: &AppState,
    id: Uuid,
    verdict: &str,
    error: Option<&str>,
    file_audio: Option<&FileAudioCheck>,
) -> Result<bool, sqlx::Error> {
    let outcome = file_audio.and_then(|f| {
        serde_json::to_value(f.outcome)
            .ok()
            .and_then(|v| v.as_str().map(str::to_owned))
    });
    let now = now_ms();
    Ok(sqlx::query(
        "UPDATE clips SET sha256_verified = $2, sha256_checked_at = $3, sha256_last_error = $4,
                file_audio_outcome = $5, file_private_audio = $6,
                file_audio_declared_understates = $7, file_audio_unrecognised = $8,
                file_audio_checked_at = CASE WHEN $5::text IS NULL THEN NULL ELSE $3 END
         WHERE id = $1 AND sha256_verified = 'pending'",
    )
    .bind(id)
    .bind(verdict)
    .bind(now)
    .bind(error)
    .bind(outcome)
    .bind(file_audio.and_then(|f| f.contains_private_audio))
    .bind(file_audio.is_some_and(|f| f.declared_understates))
    .bind(file_audio.map_or(0, |f| {
        i32::try_from(f.unrecognised_tracks).unwrap_or(i32::MAX)
    }))
    .execute(&state.db)
    .await?
    .rows_affected()
        == 1)
}

/// R-11: warn and write an audit row when a recorded check says the declaration understates the
/// file. Called only when the check was actually stored for the clip. `source` is `verifier` or
/// `recheck`.
async fn report_understated(state: &AppState, clip: Uuid, check: &FileAudioCheck, source: &str) {
    if !check.declared_understates {
        return;
    }
    tracing::warn!(
        %clip,
        "clip file has audio tracks that may carry voice or microphone audio but the registration declared none"
    );
    crate::audit::record(
        state,
        None,
        AUDIT_FILE_AUDIO_UNDERSTATED,
        Some("clip"),
        Some(clip.to_string()),
        None,
        json!({
            "source": source,
            "outcome": check.outcome,
            "unrecognised_tracks": check.unrecognised_tracks,
        }),
    )
    .await;
}

/// Which `VerifyReport` counter a clip ends up in.
enum Tally {
    Verified,
    Mismatched,
    Retried,
    Failed,
}

/// Verify one claimed clip.
async fn verify_one(
    state: &AppState,
    cfg: &VerifierConfig,
    c: Claimed,
) -> Result<Tally, sqlx::Error> {
    match hash(state, &c).await {
        Outcome::Match(check) => {
            // ADR-0013 amendment 3: record, warn and audit, never reject or quarantine on it.
            if finish(state, c.id, "verified", None, Some(&check)).await? {
                report_understated(state, c.id, &check, "verifier").await;
            }
            Ok(Tally::Verified)
        }
        Outcome::Mismatch(actual) => {
            tracing::warn!(clip = %c.id, "uploaded bytes do not match the declared sha256; quarantining");
            quarantine(
                state,
                ClipId(c.id),
                UserId(c.owner),
                &c.key,
                c.size,
                &c.declared,
                &actual,
            )
            .await?;
            Ok(Tally::Mismatched)
        }
        Outcome::Missing => {
            tracing::warn!(clip = %c.id, "sha256 verification: object missing");
            finish(state, c.id, "error", Some("object missing"), None).await?;
            Ok(Tally::Failed)
        }
        Outcome::Transient(why) => {
            let why: String = why.chars().take(500).collect();
            if c.attempts >= cfg.max_attempts {
                tracing::warn!(clip = %c.id, error = %why, "sha256 verification failed; giving up");
                finish(state, c.id, "error", Some(&why), None).await?;
                Ok(Tally::Failed)
            } else {
                tracing::info!(clip = %c.id, error = %why, attempt = c.attempts, "sha256 verification failed; will retry");
                sqlx::query(
                    "UPDATE clips SET sha256_next_attempt_at = $2, sha256_last_error = $3
                     WHERE id = $1 AND sha256_verified = 'pending'",
                )
                .bind(c.id)
                .bind(now_ms().saturating_add(ms(retry_delay(c.attempts))))
                .bind(&why)
                .execute(&state.db)
                .await?;
                Ok(Tally::Retried)
            }
        }
    }
}

/// One verifier run (see the module docs).
pub async fn run_once(state: &AppState) -> Result<VerifyReport, sqlx::Error> {
    let cfg = &state.cfg.maintenance.sha256;
    let claimed = claim(state, cfg).await?;
    let mut rep = VerifyReport {
        claimed: claimed.len(),
        ..VerifyReport::default()
    };
    let mut results = futures_util::stream::iter(claimed)
        .map(|c| verify_one(state, cfg, c))
        .buffer_unordered(cfg.concurrency.max(1));
    let mut first_err = None;
    while let Some(r) = results.next().await {
        match r {
            Ok(Tally::Verified) => rep.verified += 1,
            Ok(Tally::Mismatched) => rep.mismatched += 1,
            Ok(Tally::Retried) => rep.retried += 1,
            Ok(Tally::Failed) => rep.failed += 1,
            // Keep going: the clip's lease expires and it is retried.
            Err(e) => {
                tracing::warn!(error = %e, "sha256 verification bookkeeping failed");
                first_err.get_or_insert(e);
            }
        }
    }
    let done = rep.verified + rep.mismatched + rep.retried + rep.failed;
    match first_err {
        // Nothing could be recorded at all: report the database problem.
        Some(e) if done == 0 => Err(e),
        _ => Ok(rep),
    }
}

/// Quarantine a clip whose stored bytes hash to `actual` instead of the declared `declared`
/// (see the module docs). Idempotent: does nothing unless the clip is still `pending` and
/// `uploaded`.
pub async fn quarantine(
    state: &AppState,
    clip: ClipId,
    owner: UserId,
    key: &str,
    size: u64,
    declared: &str,
    actual: &str,
) -> Result<bool, sqlx::Error> {
    quarantine_from(state, clip, owner, key, size, declared, actual, "pending").await
}

/// [`quarantine`] for a clip currently in `from` (`pending` for the main verifier, `verified`
/// for a file audio recheck that finds the bytes changed, R-03). The same transaction: object
/// deletion queued, `quarantined_at`, collections, audit row; it also clears a pending recheck
/// flag.
#[allow(clippy::too_many_arguments)]
async fn quarantine_from(
    state: &AppState,
    clip: ClipId,
    owner: UserId,
    key: &str,
    size: u64,
    declared: &str,
    actual: &str,
    from: &str,
) -> Result<bool, sqlx::Error> {
    let now = now_ms();
    // ADR-0018 task 9: the `cq` goes out inside this transaction (a rolled-back quarantine
    // sends nothing) through the commit helper; a `54000` at commit re-runs the whole body
    // without notifications, so a full notification queue never stops a quarantine.
    let Some(keys) = state
        .bus
        .transact_owned(&state.db, |mut tx| async move {
            let r =
                quarantine_tx(&mut tx, clip, owner, key, size, declared, actual, from, now).await;
            (tx, r)
        })
        .await?
    else {
        return Ok(false);
    };

    if crate::account::delete_queued(state, &keys).await? > 0 {
        tracing::warn!(clip = %clip, "quarantined object deletion queued for retry");
    }
    // `single`: the direct hub call, as always. `postgres`: exactly one delivery path, the
    // listener's `cq` handler (Decision 2), which reads the owner from the row.
    let delivered = if state.bus.is_cluster() {
        0
    } else {
        state.hub.send(
            owner,
            &ServerMessage::ClipQuarantined {
                clip_id: clip,
                reason: REASON_SHA256_MISMATCH.into(),
            },
        )
    };
    if state.bus.is_cluster() {
        // R97-07: delivery is the `cq` listener's, so there is no local socket count to log.
        tracing::info!(clip = %clip, delivery = "bus", "clip quarantined");
    } else {
        tracing::info!(clip = %clip, notified_sockets = delivered, "clip quarantined");
    }
    Ok(true)
}

/// The transaction body of [`quarantine_from`]: `Some(object keys queued for deletion)` when
/// the clip was quarantined, `None` when it no longer qualifies (nothing was written; the
/// helper commits the empty transaction).
#[allow(clippy::too_many_arguments)]
async fn quarantine_tx(
    tx: &mut crate::cluster::BusTx,
    clip: ClipId,
    owner: UserId,
    key: &str,
    size: u64,
    declared: &str,
    actual: &str,
    from: &str,
    now: i64,
) -> Result<Option<Vec<String>>, sqlx::Error> {
    // Lock order as the collection endpoints: collections first, then their items.
    let collections: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM collections WHERE id IN
           (SELECT collection_id FROM collection_items WHERE clip_id = $1)
         ORDER BY id FOR UPDATE",
    )
    .bind(clip.0)
    .fetch_all(tx.conn())
    .await?;
    let changed = sqlx::query(
        "UPDATE clips SET sha256_verified = 'mismatch', sha256_checked_at = $2,
                quarantined_at = $2, sha256_last_error = NULL,
                upload_status = 'not_uploaded', uploaded_at = NULL,
                has_thumbnail = false, thumbnail_updated_at = NULL,
                file_audio_recheck_requested = false
         WHERE id = $1 AND sha256_verified = $3 AND upload_status = 'uploaded'
           AND quarantined_at IS NULL",
    )
    .bind(clip.0)
    .bind(now)
    .bind(from)
    .execute(tx.conn())
    .await?
    .rows_affected();
    if changed == 0 {
        return Ok(None);
    }
    sqlx::query("DELETE FROM collection_items WHERE clip_id = $1")
        .bind(clip.0)
        .execute(tx.conn())
        .await?;
    for c in &collections {
        crate::admin::compact_positions(tx.conn(), *c).await?;
    }
    // SEC-209: the uploader-supplied thumbnail goes with the bytes it claimed to depict.
    let keys = vec![
        key.to_owned(),
        csl_storage::approved_object_key(&owner, &clip),
        csl_storage::thumbnail_object_key(&owner, &clip),
    ];
    sqlx::query(
        "INSERT INTO pending_object_deletions (object_key, reason, created_at)
         SELECT k, $2, $3 FROM unnest($1::text[]) AS k
         ON CONFLICT (object_key) DO NOTHING",
    )
    .bind(&keys)
    .bind(REASON_SHA256_MISMATCH)
    .bind(now)
    .execute(tx.conn())
    .await?;
    // System action (no actor); `owner` is anonymised with the account (SEC-009).
    sqlx::query(
        "INSERT INTO audit_log (at, actor_user_id, action, target_type, target_id, ip, details)
         VALUES ($1, NULL, 'clip.quarantine', 'clip', $2, NULL, $3)",
    )
    .bind(now)
    .bind(clip.to_string())
    .bind(json!({
        "owner": owner.to_string(),
        "reason": REASON_SHA256_MISMATCH,
        "declared_sha256": declared,
        "actual_sha256": actual,
        "detected_by": if from == "pending" { "verifier" } else { "file_audio_recheck" },
        "size_bytes": size,
        "object_deleted": true,
        "thumbnail_deleted": true,
        "collections_removed": collections.iter().map(Uuid::to_string).collect::<Vec<_>>(),
    }))
    .execute(tx.conn())
    .await?;
    tx.send(crate::cluster::Message::Cq { clip: clip.0 })
        .await?;
    Ok(Some(keys))
}

// ------------------------------------------------------------------ F-67: file audio recheck

/// Audit action of an operator request ([`request_file_audio_recheck`]).
pub const AUDIT_RECHECK_REQUESTED: &str = "clips.file_audio_recheck_requested";
/// Audit action of a recheck that gave up (object missing or changed, storage kept failing).
pub const AUDIT_RECHECK_FAILED: &str = "clip.file_audio_recheck_failed";

/// Result of [`request_file_audio_recheck`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecheckRequest {
    /// Clips newly marked by this call.
    pub marked: u64,
    /// Marked clips (this call or earlier ones) the verifier has not finished yet.
    pub awaiting: u64,
    /// Eligible clips still unmarked (run the command again to mark the next batch). Zero
    /// together with `awaiting == 0` means the backlog is done.
    pub remaining: u64,
    /// Clips a recheck gave up on (object missing or changed, storage kept failing) that this
    /// call did not consider because `include_failed` was off. Not part of `remaining`.
    pub gave_up: u64,
}

/// Options of [`request_file_audio_recheck`].
#[derive(Debug, Clone, Copy)]
pub struct RecheckOptions<'a> {
    /// Marks at most this many clips.
    pub limit: i64,
    /// Also mark clips whose last recheck gave up (`file_audio_recheck_failed_at`); they are
    /// otherwise left alone so the operator's loop terminates (R-04).
    pub include_failed: bool,
    /// Who asked (CLI: `user@host`); recorded in the audit row (R-10).
    pub operator: &'a str,
}

/// SQL predicate of the clips a recheck can still help (R-04, R-05): verified, uploaded, not
/// quarantined clips that were never checked, or whose stored outcome is unreadable and that no
/// recheck has looked at yet (`file_audio_rechecked_at`; a recheck that stays unreadable is final
/// until the scanner changes, which keeps the operator loop finite).
const RECHECK_ELIGIBLE: &str = "upload_status = 'uploaded' AND sha256_verified = 'verified'
    AND quarantined_at IS NULL AND sha256 IS NOT NULL
    AND (file_audio_checked_at IS NULL
         OR (file_audio_outcome IS DISTINCT FROM 'checked' AND file_audio_rechecked_at IS NULL))";

/// F-67: give clips that were verified before the SEC-305 file audio check existed (no
/// `file_audio_checked_at`), or whose check was unreadable (R-05), a check, without touching
/// their verification state.
///
/// Marks at most `limit` such clips by setting `file_audio_recheck_requested`; the verifier
/// loop ([`recheck_once`]) picks them up, re-streams each object and records the check. The
/// clip stays `sha256_verified = 'verified'` and `uploaded` throughout, so players and the
/// editor queue never see a change (a recheck that finds changed bytes quarantines the clip, R-03).
/// Only `uploaded`, `verified`, not quarantined clips are marked (a mismatch or a quarantined
/// clip has no object to check). Idempotent and bounded: already marked clips are skipped, and
/// clips whose last recheck gave up are skipped too unless `include_failed` (R-04); they are
/// counted in [`RecheckRequest::gave_up`]. One `audit_log` row
/// (`clips.file_audio_recheck_requested`, no actor: an operator action on the database) records
/// each call that marked something: operator, limit, the `uploaded_at` range and the first and
/// last clip id (R-10).
pub async fn request_file_audio_recheck(
    db: &sqlx::PgPool,
    opts: RecheckOptions<'_>,
) -> Result<RecheckRequest, sqlx::Error> {
    let limit = opts.limit.max(0);
    let rows: Vec<(Uuid, Option<i64>)> = sqlx::query_as(&format!(
        "UPDATE clips SET file_audio_recheck_requested = true,
                file_audio_recheck_attempts = 0, file_audio_recheck_next_at = 0
         WHERE id IN (
             SELECT id FROM clips
             WHERE {RECHECK_ELIGIBLE} AND NOT file_audio_recheck_requested
               AND ($2 OR file_audio_recheck_failed_at IS NULL)
             ORDER BY file_audio_recheck_failed_at NULLS FIRST, uploaded_at, id
             LIMIT $1
             FOR UPDATE SKIP LOCKED)
         RETURNING id, uploaded_at"
    ))
    .bind(limit)
    .bind(opts.include_failed)
    .fetch_all(db)
    .await?;
    let marked = rows.len() as u64;
    if marked > 0 {
        let mut rows = rows;
        rows.sort_by_key(|(id, at)| (*at, *id));
        let (first, last) = (rows[0], rows[rows.len() - 1]);
        sqlx::query(
            "INSERT INTO audit_log (at, actor_user_id, action, target_type, target_id, ip, details)
             VALUES ($1, NULL, $2, 'clip', NULL, NULL, $3)",
        )
        .bind(now_ms())
        .bind(AUDIT_RECHECK_REQUESTED)
        .bind(json!({
            "marked": marked,
            "limit": limit,
            "include_failed": opts.include_failed,
            "operator": opts.operator,
            "first_clip_id": first.0.to_string(),
            "last_clip_id": last.0.to_string(),
            "uploaded_at_min": first.1,
            "uploaded_at_max": last.1,
        }))
        .execute(db)
        .await?;
    }
    let (awaiting, remaining, gave_up): (i64, i64, i64) = sqlx::query_as(&format!(
        "SELECT count(*) FILTER (WHERE file_audio_recheck_requested),
                count(*) FILTER (WHERE NOT file_audio_recheck_requested
                                   AND ($1 OR file_audio_recheck_failed_at IS NULL)),
                count(*) FILTER (WHERE NOT file_audio_recheck_requested AND NOT $1
                                   AND file_audio_recheck_failed_at IS NOT NULL)
         FROM clips WHERE {RECHECK_ELIGIBLE}"
    ))
    .bind(opts.include_failed)
    .fetch_one(db)
    .await?;
    Ok(RecheckRequest {
        marked,
        awaiting: u64::try_from(awaiting).unwrap_or(0),
        remaining: u64::try_from(remaining).unwrap_or(0),
        gave_up: u64::try_from(gave_up).unwrap_or(0),
    })
}

/// What one [`recheck_once`] did.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct RecheckReport {
    pub claimed: usize,
    /// Checks recorded.
    pub checked: usize,
    /// Transient failures that will be retried.
    pub retried: usize,
    /// Clips given up on (flag cleared, audit entry written).
    pub failed: usize,
}

/// Claim a bounded batch of marked clips (same lease idea as [`claim`], on the recheck columns,
/// so it never competes with the `pending` queue). Quarantined or no longer uploaded clips are
/// never claimed.
async fn claim_recheck(
    state: &AppState,
    cfg: &VerifierConfig,
) -> Result<Vec<Claimed>, sqlx::Error> {
    let now = now_ms();
    let rows = sqlx::query(
        "WITH cand AS (
             SELECT id, size_bytes, file_audio_recheck_next_at AS nxt FROM clips
             WHERE file_audio_recheck_requested AND upload_status = 'uploaded'
               AND sha256_verified = 'verified' AND quarantined_at IS NULL
               AND sha256 IS NOT NULL AND file_audio_recheck_next_at <= $1
             ORDER BY file_audio_recheck_next_at, id
             LIMIT $2
             FOR UPDATE SKIP LOCKED
         ), budget AS (
             SELECT id, sum(size_bytes) OVER w AS running, row_number() OVER w AS rn
             FROM cand
             WINDOW w AS (ORDER BY nxt, id ROWS BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW)
         )
         UPDATE clips c
         SET file_audio_recheck_attempts = c.file_audio_recheck_attempts + 1,
             file_audio_recheck_next_at = $1 + (
                 ((b.rn - 1) * $4 + (b.running - c.size_bytes) * 1000 / $5) / $6
                 + $4 + c.size_bytes::numeric * 1000 / $5
             )::bigint
         FROM budget b
         WHERE c.id = b.id AND (b.rn = 1 OR b.running <= $3)
         RETURNING c.id, c.owner_id, c.object_key, c.size_bytes, c.sha256,
                   c.file_audio_recheck_attempts, c.metadata, b.rn",
    )
    .bind(now)
    .bind(cfg.batch.max(1))
    .bind(i64::try_from(cfg.max_bytes).unwrap_or(i64::MAX))
    .bind(ms(BASE_TIMEOUT + LEASE_MARGIN))
    .bind(i64::try_from(MIN_BYTES_PER_S).unwrap_or(i64::MAX))
    .bind(i64::try_from(cfg.concurrency.max(1)).unwrap_or(1))
    .fetch_all(&state.db)
    .await?;
    let mut claimed = rows
        .iter()
        .map(|r| {
            Ok((
                r.try_get::<i64, _>("rn")?,
                Claimed {
                    id: r.try_get("id")?,
                    owner: r.try_get("owner_id")?,
                    key: r.try_get("object_key")?,
                    size: u64::try_from(r.try_get::<i64, _>("size_bytes")?).unwrap_or(0),
                    declared: r
                        .try_get::<Option<String>, _>("sha256")?
                        .unwrap_or_default()
                        .to_ascii_lowercase(),
                    attempts: r.try_get("file_audio_recheck_attempts")?,
                    declared_private: declared_private(r.try_get("id")?, r.try_get("metadata")?),
                },
            ))
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;
    claimed.sort_by_key(|(rn, _)| *rn);
    Ok(claimed.into_iter().map(|(_, c)| c).collect())
}

/// Record the check of a rechecked clip. `sha256_verified`, `sha256_checked_at`, `upload_status`
/// and the review state are not touched. Guarded so a clip quarantined meanwhile is left alone.
async fn finish_recheck(
    state: &AppState,
    id: Uuid,
    check: &FileAudioCheck,
) -> Result<bool, sqlx::Error> {
    let outcome = serde_json::to_value(check.outcome)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned));
    Ok(sqlx::query(
        "UPDATE clips SET file_audio_outcome = $2, file_private_audio = $3,
                file_audio_declared_understates = $4, file_audio_unrecognised = $5,
                file_audio_checked_at = $6, file_audio_rechecked_at = $6,
                file_audio_recheck_requested = false, file_audio_recheck_failed_at = NULL
         WHERE id = $1 AND file_audio_recheck_requested AND sha256_verified = 'verified'
           AND upload_status = 'uploaded' AND quarantined_at IS NULL",
    )
    .bind(id)
    .bind(outcome)
    .bind(check.contains_private_audio)
    .bind(check.declared_understates)
    .bind(i32::try_from(check.unrecognised_tracks).unwrap_or(i32::MAX))
    .bind(now_ms())
    .execute(&state.db)
    .await?
    .rows_affected()
        == 1)
}

/// Stop rechecking a clip without a check (its verification state stays as it was) and leave an
/// audit entry saying why.
async fn give_up_recheck(state: &AppState, c: &Claimed, why: &str) -> Result<(), sqlx::Error> {
    let now = now_ms();
    let changed = sqlx::query(
        "UPDATE clips SET file_audio_recheck_requested = false, file_audio_recheck_failed_at = $2
         WHERE id = $1 AND file_audio_recheck_requested",
    )
    .bind(c.id)
    .bind(now)
    .execute(&state.db)
    .await?
    .rows_affected();
    if changed == 1 {
        audit_recheck_failed(state, c, why, now).await?;
    }
    Ok(())
}

/// After [`quarantine_from`] cleared the recheck flag: remember the failure on the row (so the
/// clip is not marked again) and write the failure audit entry.
async fn mark_recheck_failed(state: &AppState, c: &Claimed, why: &str) -> Result<(), sqlx::Error> {
    let now = now_ms();
    sqlx::query("UPDATE clips SET file_audio_recheck_failed_at = $2 WHERE id = $1")
        .bind(c.id)
        .bind(now)
        .execute(&state.db)
        .await?;
    audit_recheck_failed(state, c, why, now).await
}

async fn audit_recheck_failed(
    state: &AppState,
    c: &Claimed,
    why: &str,
    now: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO audit_log (at, actor_user_id, action, target_type, target_id, ip, details)
         VALUES ($1, NULL, $2, 'clip', $3, NULL, $4)",
    )
    .bind(now)
    .bind(AUDIT_RECHECK_FAILED)
    .bind(c.id.to_string())
    .bind(json!({ "reason": why, "attempts": c.attempts, "size_bytes": c.size }))
    .execute(&state.db)
    .await?;
    Ok(())
}

async fn recheck_one(
    state: &AppState,
    cfg: &VerifierConfig,
    c: Claimed,
) -> Result<Tally, sqlx::Error> {
    match hash(state, &c).await {
        Outcome::Match(check) => {
            if finish_recheck(state, c.id, &check).await? {
                report_understated(state, c.id, &check, "recheck").await;
            }
            Ok(Tally::Verified)
        }
        // R-03: the object no longer matches what was verified. No check is recorded for other
        // bytes; the clip is quarantined exactly like a mismatch found by the main verifier
        // (object deleted, `quarantined_at`, audit), then the failure is audited as well.
        Outcome::Mismatch(actual) => {
            tracing::warn!(clip = %c.id, "file audio recheck: stored bytes differ from the verified sha256; quarantining");
            let why = format!("object changed since verification: {actual}");
            let quarantined = quarantine_from(
                state,
                ClipId(c.id),
                UserId(c.owner),
                &c.key,
                c.size,
                &c.declared,
                &actual,
                "verified",
            )
            .await?;
            if quarantined {
                mark_recheck_failed(state, &c, &why).await?;
            } else {
                // No longer a verified, uploaded clip (quarantined or deleted meanwhile).
                give_up_recheck(state, &c, &why).await?;
            }
            Ok(Tally::Failed)
        }
        Outcome::Missing => {
            tracing::warn!(clip = %c.id, "file audio recheck: object missing");
            give_up_recheck(state, &c, "object missing").await?;
            Ok(Tally::Failed)
        }
        Outcome::Transient(why) => {
            let why: String = why.chars().take(500).collect();
            if c.attempts >= cfg.max_attempts {
                give_up_recheck(state, &c, &why).await?;
                Ok(Tally::Failed)
            } else {
                tracing::info!(clip = %c.id, error = %why, attempt = c.attempts, "file audio recheck failed; will retry");
                sqlx::query(
                    "UPDATE clips SET file_audio_recheck_next_at = $2
                     WHERE id = $1 AND file_audio_recheck_requested",
                )
                .bind(c.id)
                .bind(now_ms().saturating_add(ms(retry_delay(c.attempts))))
                .execute(&state.db)
                .await?;
                Ok(Tally::Retried)
            }
        }
    }
}

/// One pass over clips marked by [`request_file_audio_recheck`] (see there); called by the
/// verifier loop after [`run_once`], with the same batch, byte, concurrency and attempt limits.
pub async fn recheck_once(state: &AppState) -> Result<RecheckReport, sqlx::Error> {
    let cfg = &state.cfg.maintenance.sha256;
    let claimed = claim_recheck(state, cfg).await?;
    let mut rep = RecheckReport {
        claimed: claimed.len(),
        ..RecheckReport::default()
    };
    let mut results = futures_util::stream::iter(claimed)
        .map(|c| recheck_one(state, cfg, c))
        .buffer_unordered(cfg.concurrency.max(1));
    let mut first_err = None;
    while let Some(r) = results.next().await {
        match r {
            Ok(Tally::Verified) => rep.checked += 1,
            Ok(Tally::Retried) => rep.retried += 1,
            Ok(Tally::Failed | Tally::Mismatched) => rep.failed += 1,
            Err(e) => {
                tracing::warn!(error = %e, "file audio recheck bookkeeping failed");
                first_err.get_or_insert(e);
            }
        }
    }
    match first_err {
        Some(e) if rep.checked + rep.retried + rep.failed == 0 => Err(e),
        _ => Ok(rep),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timeouts_and_backoff() {
        assert_eq!(object_timeout(0), Duration::from_secs(120));
        assert_eq!(
            object_timeout(4 * 1024 * 1024 * 1024),
            Duration::from_secs(120 + 1024)
        );
        assert_eq!(retry_delay(1), Duration::from_secs(60));
        assert_eq!(retry_delay(2), Duration::from_secs(120));
        assert_eq!(retry_delay(4), Duration::from_secs(480));
        assert_eq!(retry_delay(10), Duration::from_secs(3600));
        assert_eq!(retry_delay(i32::MAX), Duration::from_secs(3600));
        assert_eq!(retry_delay(0), Duration::from_secs(60));
    }
}
