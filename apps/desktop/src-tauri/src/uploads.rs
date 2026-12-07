//! Cloud uploads: `csl-uploader` wired to the local DB, the auth session and the UI.
//!
//! * [`LocalDbStateStore`] persists the uploader queue in the `upload_queue`/`upload_parts`
//!   tables of `csl-localdb` (state, multipart session, completed parts) plus a small KV
//!   record per item (`upload_item:<id>`: the clip snapshot that is uploaded, SHA-256,
//!   registration flag) so uploads resume after a restart.
//! * ADR-0013: unless `upload.upload_voice_tracks` is on, Voice/Microphone tracks are removed
//!   into a staging copy (`<data>/upload-staging/<id>.mp4`) before the clip is queued. If that
//!   cannot be done the upload is refused (fail closed); the original file is never changed.
//! * Thumbnails: the UI renders the poster frame (it already decodes clips for the library) and
//!   hands a JPEG to `set_clip_thumbnail`; it is kept at `<data>/thumbnails/<id>.jpg` and sent
//!   with `POST /v1/clips/{id}/thumbnail` → PUT → `…/complete` once the clip is uploaded.
//! * While a match is live the in-match bandwidth limit applies (`throttle_during_match`).
//! * F-35: what `UploadStatus` cannot say (the API `reason` of a failure, a wait for server
//!   upload capacity) is read from `Uploader::snapshot()` and pushed as [`UploadDetail`]
//!   (`app://upload-detail`, `get_upload_details`).
//! * F-41: a realtime `clip_quarantined` marks the local clip failed for good (reason
//!   `quarantined`, no retry) and tells the player.
//! * SEC-302: the queue is bound to the account that queued each clip (see [`UploadService`]).
//! * SEC-303: turning "Upload voice tracks" off stops and re-prepares unfinished uploads that
//!   were prepared with voice; a resume or retry re-runs the SEC-201 gate when needed.

use crate::auth::{Auth, ConfirmedSession, UploaderTokens};
use crate::contracts_ext::{
    CommandError, ErrorCode, MAX_THUMBNAIL_BYTES, REASON_OTHER_ACCOUNT, REASON_OWNER_UNKNOWN,
    REASON_QUARANTINED, UploadDetail,
};
use crate::hub::{StatusHub, UiSink, notice};
use crate::library::Library;
use crate::media::{AudioTrackLayout, MediaTools, PRIVATE_ROLES};
use async_trait::async_trait;
use csl_contracts::api::CompletedPart;
use csl_contracts::clip::{
    AudioCodec, AudioRole, AudioTrackInfo, ClipMetadata, UploadStatus,
    tracks_may_contain_private_audio,
};
use csl_contracts::desktop::{ClipQuery, ClipSort, NoticeLevel};
use csl_contracts::ids::{ClipId, UploadId};
use csl_contracts::settings::UploadSettings;
use csl_contracts::time::UnixMillis;
use csl_localdb::{LocalDb, UploadQueueState};
use csl_uploader::{
    ApiReason, BackendClient, BandwidthLimiter, QueueEntry, ReqwestBackend, StateError,
    UploadEvent, UploadItem, UploadSession, UploadStateStore, Uploader, UploaderConfig,
};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

const CONTENT_TYPE: &str = "video/mp4";

fn item_key(id: ClipId) -> String {
    format!("upload_item:{id}")
}

fn thumb_flag_key(id: ClipId) -> String {
    format!("thumb_uploaded:{id}")
}

/// The `(reason: x)` suffix `csl-uploader` puts on API failures (and the desktop on a
/// quarantine), so a `Failed.error` read back from the library still names its reason.
pub fn reason_in_error(error: &str) -> Option<&str> {
    let start = error.rfind("(reason: ")? + "(reason: ".len();
    let rest = &error[start..];
    let reason = &rest[..rest.find(')')?];
    (!reason.is_empty()).then_some(reason)
}

/// API reasons after which uploading the same clip again cannot succeed.
fn is_permanent_reason(reason: &str) -> bool {
    reason == ApiReason::NotMp4.as_str() || reason == REASON_QUARANTINED
}

/// The `Failed.error` stored for a clip the server quarantined (F-41). `server_reason` is the
/// realtime message's reason (today `sha256_mismatch`), reduced to a short snake_case token.
pub fn quarantine_error(server_reason: &str) -> String {
    let token: String = server_reason
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
        .take(64)
        .collect();
    let token = if token.is_empty() {
        "unspecified"
    } else {
        &token
    };
    format!("clip quarantined by CSL Capture cloud: {token} (reason: {REASON_QUARANTINED})")
}

/// [`UploadDetail`] of a queue entry. `failed_at` is set when the failure is new (a status
/// event): the `Retry-After` then becomes an absolute time; otherwise the previous one is kept.
fn detail_for(
    e: &QueueEntry,
    prev: Option<&UploadDetail>,
    failed_at: Option<UnixMillis>,
) -> UploadDetail {
    let Some(f) = &e.failure else {
        return UploadDetail {
            waiting_for_capacity: e.waiting_for_capacity,
            // The end of a capacity wait; nothing is scheduled otherwise.
            next_retry_at: e.next_retry_at.filter(|_| e.waiting_for_capacity),
            ..UploadDetail::idle(e.clip_id)
        };
    };
    let retry_after_at = f.retry_after.and_then(|d| match failed_at {
        Some(at) => Some(at.saturating_add(i64::try_from(d.as_millis()).unwrap_or(i64::MAX))),
        None => prev.and_then(|p| p.retry_after_at),
    });
    UploadDetail {
        clip_id: e.clip_id,
        waiting_for_capacity: e.waiting_for_capacity,
        reason: f.reason.as_ref().map(|r| r.as_str().to_owned()),
        http_status: f.http_status,
        retryable: f.retryable,
        retry_after_at,
        next_retry_at: e.next_retry_at,
        limit_bytes: f.limit_bytes,
        tier: f.tier.clone(),
    }
}

/// KV part of a persisted [`UploadItem`] (the rest lives in the queue tables).
#[derive(Debug, Serialize, Deserialize)]
struct ItemMeta {
    clip: ClipMetadata,
    queued_at: UnixMillis,
    #[serde(default)]
    sha256: Option<String>,
    #[serde(default)]
    registered: bool,
    /// For `Failed` items: whether the failure was transient.
    #[serde(default)]
    retryable: bool,
}

/// KV: the account (user id) whose session is stored on this PC and was confirmed for
/// uploads (SEC-302). Removed when a session ends or a new sign-in starts.
const UPLOAD_ACCOUNT_KEY: &str = "upload_account";

fn local_key(id: ClipId) -> String {
    format!("upload_local:{id}")
}

/// KV marker: the one-time clean-up of owner records that older builds left behind after an
/// upload ended ([`sweep_orphan_records`], SEC-315) has run.
const LOCAL_SWEEP_KEY: &str = "upload_local_sweep";

/// What the desktop knows about a queued upload that `csl-uploader` does not keep
/// (`upload_local:<id>`). SEC-315: it lives only while the upload is queued: written at
/// enqueue, removed when the queue forgets the entry (cancelled, uploaded, already on the
/// server, cancelled with a deleted account; see [`LocalDbStateStore::remove`]) and when the
/// clip is deleted.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct UploadLocal {
    /// SEC-302: user id of the account that queued it. `None`: queued by an older build; it
    /// uploads only after the signed-in player confirms it goes to their account (SEC-315,
    /// [`UploadService::adopt`]).
    #[serde(default)]
    owner: Option<String>,
    /// SEC-302/303: paused by the app (account gate, voice consent), not by the player; the
    /// app resumes it when its owner is signed in again.
    #[serde(default)]
    held: bool,
    /// SEC-303: prepared while "Upload voice tracks" was on (the original file, voice kept).
    #[serde(default)]
    voice_opt_in: bool,
}

fn read_local(db: &LocalDb, id: ClipId) -> UploadLocal {
    db.get_json(&local_key(id))
        .ok()
        .flatten()
        .unwrap_or_default()
}

/// Would the queue start this entry on its own (now, on a retry timer or at the next start)?
/// Failures the server will refuse again are left alone.
fn runs_on_its_own(status: &UploadStatus) -> bool {
    match status {
        UploadStatus::Queued | UploadStatus::Uploading { .. } => true,
        UploadStatus::Failed { error, .. } => {
            !reason_in_error(error).is_some_and(is_permanent_reason)
        }
        UploadStatus::Paused | UploadStatus::NotUploaded | UploadStatus::Uploaded { .. } => false,
    }
}

/// SEC-302/303 at start-up: which persisted uploads may run before anyone is confirmed.
#[derive(Debug, Clone)]
struct LoadGate {
    /// The confirmed account of the stored session (`None`: nobody).
    account: Option<String>,
    /// "Upload voice tracks" is on now.
    voice_on: bool,
}

/// Clips whose upload copy is being prepared by [`UploadService::enqueue_new`] (shared by the
/// service and the state store).
type PreparingSet = Arc<Mutex<HashSet<ClipId>>>;

/// [`UploadStateStore`] over the `csl-localdb` upload queue.
#[derive(Clone)]
pub struct LocalDbStateStore {
    db: LocalDb,
    gate: Option<LoadGate>,
    /// SEC-315: an owner record is not removed while a new copy of the same clip is being
    /// prepared (the record is already the new entry's).
    preparing: PreparingSet,
}

impl LocalDbStateStore {
    /// Without the start-up gate (store tests).
    #[cfg(test)]
    pub fn new(db: LocalDb) -> Self {
        Self {
            db,
            gate: None,
            preparing: PreparingSet::default(),
        }
    }

    /// SEC-302/303: at load, an upload that would run on its own is held (loaded as paused)
    /// unless it belongs to `account`, and one prepared with voice is held while
    /// `voice_on` is off. [`UploadService`] resumes or re-prepares held items later.
    fn with_gate(
        db: LocalDb,
        account: Option<String>,
        voice_on: bool,
        preparing: PreparingSet,
    ) -> Self {
        Self {
            db,
            gate: Some(LoadGate { account, voice_on }),
            preparing,
        }
    }
}

fn io(e: impl std::fmt::Display) -> StateError {
    StateError::Io(e.to_string())
}

fn queue_state(status: &UploadStatus) -> UploadQueueState {
    match status {
        UploadStatus::Uploading { .. } => UploadQueueState::Uploading,
        UploadStatus::Paused => UploadQueueState::Paused,
        UploadStatus::Failed { .. } => UploadQueueState::Failed,
        UploadStatus::Uploaded { .. } => UploadQueueState::Done,
        UploadStatus::Queued | UploadStatus::NotUploaded => UploadQueueState::Queued,
    }
}

fn save_blocking(db: &LocalDb, item: &UploadItem) -> Result<(), StateError> {
    let id = item.clip.id;
    let sha = item.sha256.as_deref().unwrap_or("");
    let row = db
        .enqueue_upload(id, item.clip.size_bytes, sha, CONTENT_TYPE)
        .map_err(io)?;

    // State (only on change: `Failed` bumps the attempt counter).
    let state = queue_state(&item.status);
    let error = match &item.status {
        UploadStatus::Failed { error, .. } => Some(error.as_str()),
        _ => None,
    };
    if row.state != state || row.last_error.as_deref() != error {
        db.set_upload_state(id, state, error).map_err(io)?;
    }

    // Multipart session.
    let stored = row.upload_id.as_deref();
    match &item.session {
        Some(s) if stored != Some(s.upload_id.to_string().as_str()) => {
            if stored.is_some() {
                db.reset_upload_session(id).map_err(io)?;
            }
            db.set_upload_session(id, &s.upload_id.to_string(), s.part_size, s.part_count)
                .map_err(io)?;
        }
        None if stored.is_some() => db.reset_upload_session(id).map_err(io)?,
        _ => {}
    }

    // Completed parts (idempotent per part number; only new ones are written).
    if item.session.is_some() && !item.completed_parts.is_empty() {
        let have = db.upload_parts(id).map_err(io)?;
        for p in &item.completed_parts {
            if !have
                .iter()
                .any(|(n, etag)| *n == p.part_number && *etag == p.etag)
            {
                db.record_upload_part(id, p.part_number, &p.etag)
                    .map_err(io)?;
            }
        }
    }

    let meta = ItemMeta {
        clip: item.clip.clone(),
        queued_at: item.queued_at,
        sha256: item.sha256.clone(),
        registered: item.registered,
        retryable: matches!(
            item.status,
            UploadStatus::Failed {
                retryable: true,
                ..
            }
        ),
    };
    db.set_json(&item_key(id), &meta).map_err(io)
}

fn load_blocking(db: &LocalDb, gate: Option<&LoadGate>) -> Result<Vec<UploadItem>, StateError> {
    let mut out = Vec::new();
    for row in db.list_uploads(&[]).map_err(io)? {
        let id = row.clip_id;
        let meta: Option<ItemMeta> = match db.get_json(&item_key(id)) {
            Ok(m) => m,
            Err(e) => {
                tracing::warn!(clip = %id, error = %e, "unreadable upload record; dropping it");
                None
            }
        };
        let Some(meta) = meta.filter(|_| row.state != UploadQueueState::Done) else {
            // Finished, or nothing to resume from: forget it (and its owner record, SEC-315).
            remove_blocking(db, id, true)?;
            continue;
        };
        let status = match row.state {
            UploadQueueState::Paused => UploadStatus::Paused,
            UploadQueueState::Failed => UploadStatus::Failed {
                error: row.last_error.clone().unwrap_or_default(),
                retryable: meta.retryable,
            },
            // A running upload is resumed as queued.
            _ => UploadStatus::Queued,
        };
        let status = match gate {
            Some(gate) if runs_on_its_own(&status) => {
                let mut local = read_local(db, id);
                let foreign = local.owner.is_none() || local.owner != gate.account;
                let consent_gone = local.voice_opt_in && !gate.voice_on;
                if foreign || consent_gone {
                    local.held = true;
                    db.set_json(&local_key(id), &local).map_err(io)?;
                    UploadStatus::Paused
                } else {
                    status
                }
            }
            _ => status,
        };
        let session = match (&row.upload_id, row.part_size, row.part_count) {
            (Some(u), Some(part_size), Some(part_count)) => match u.parse::<UploadId>() {
                Ok(upload_id) => Some(UploadSession {
                    upload_id,
                    part_size,
                    part_count,
                }),
                Err(_) => None,
            },
            _ => None,
        };
        let completed_parts = if session.is_some() {
            db.upload_parts(id)
                .map_err(io)?
                .into_iter()
                .map(|(part_number, etag)| CompletedPart { part_number, etag })
                .collect()
        } else {
            Vec::new()
        };
        out.push(UploadItem {
            clip: meta.clip,
            queued_at: meta.queued_at,
            status,
            sha256: meta.sha256,
            registered: meta.registered,
            session,
            completed_parts,
            // The uploader's copy of the SEC-302 owner (for `auth_restored_for`); the desktop
            // record stays the authority.
            owner: read_local(db, id).owner,
        });
    }
    if let Err(e) = sweep_orphan_records(db) {
        tracing::warn!(error = %e, "could not remove the records of ended uploads");
    }
    Ok(out)
}

/// Forget a queue entry. `forget_owner`: also its owner record (SEC-315; not while a new copy
/// of the clip is being prepared, whose record is already written).
fn remove_blocking(db: &LocalDb, id: ClipId, forget_owner: bool) -> Result<(), StateError> {
    db.remove_upload(id).map_err(io)?;
    db.delete_setting(&item_key(id)).map_err(io)?;
    if forget_owner {
        db.delete_setting(&local_key(id)).map_err(io)?;
    }
    Ok(())
}

/// SEC-315, once per PC: builds before it kept the owner record of an upload after it was
/// cancelled or finished. Remove every record of a library clip that is not queued.
fn sweep_orphan_records(db: &LocalDb) -> Result<(), StateError> {
    if db.get_json::<u32>(LOCAL_SWEEP_KEY).map_err(io)?.is_some() {
        return Ok(());
    }
    let queued: HashSet<ClipId> = db
        .list_uploads(&[])
        .map_err(io)?
        .into_iter()
        .map(|row| row.clip_id)
        .collect();
    let mut query = ClipQuery {
        sort: ClipSort::Oldest,
        limit: 500,
        ..ClipQuery::default()
    };
    loop {
        let page = db.list_clips(&query).map_err(io)?;
        if page.items.is_empty() {
            break;
        }
        for clip in &page.items {
            if !queued.contains(&clip.id) {
                db.delete_setting(&local_key(clip.id)).map_err(io)?;
            }
        }
        query.offset = query
            .offset
            .saturating_add(u32::try_from(page.items.len()).unwrap_or(u32::MAX));
    }
    db.set_json(LOCAL_SWEEP_KEY, &1u32).map_err(io)
}

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, StateError> + Send + 'static,
) -> Result<T, StateError> {
    tokio::task::spawn_blocking(f).await.map_err(io)?
}

#[async_trait]
impl UploadStateStore for LocalDbStateStore {
    async fn load_all(&self) -> Result<Vec<UploadItem>, StateError> {
        let db = self.db.clone();
        let gate = self.gate.clone();
        blocking(move || load_blocking(&db, gate.as_ref())).await
    }
    async fn save(&self, item: &UploadItem) -> Result<(), StateError> {
        let db = self.db.clone();
        let item = item.clone();
        blocking(move || save_blocking(&db, &item)).await
    }
    /// The queue forgets an entry: it was cancelled (by the player, a re-preparation or with
    /// its deleted account) or it ended on the server (uploaded, or already there). SEC-315:
    /// its owner record goes with it, in the same step, so no crash can leave it behind.
    async fn remove(&self, clip_id: ClipId) -> Result<(), StateError> {
        let db = self.db.clone();
        let preparing = Arc::clone(&self.preparing);
        blocking(move || {
            // Held while deleting: a preparation of a new copy writes its record only after.
            let preparing = preparing.lock().unwrap_or_else(|p| p.into_inner());
            remove_blocking(&db, clip_id, !preparing.contains(&clip_id))
        })
        .await
    }
}

/// Whether the clip's recorded audio may carry Voice/Microphone (ADR-0013, SEC-201): a
/// separate Voice/Mic track, or a Mix whose sources include them or are unknown (older clip).
pub fn private_tracks(clip: &ClipMetadata) -> bool {
    tracks_may_contain_private_audio(&clip.audio_tracks)
}

/// SEC-201: why a clip whose audio may carry voice cannot be uploaded while "Upload voice
/// tracks" is off. Shown as is in the UI.
pub const VOICE_IN_MIX_REFUSED: &str = "This clip was not uploaded: its game-audio mix may \
     contain voice chat or your microphone (\"Voice in the mix\" was on, or game audio was \
     recorded from your whole PC), and \"Upload voice tracks\" is off. Turn on \"Upload voice \
     tracks\" in Settings → Uploads to upload it with voices.";
/// SEC-301: the clip's game audio came from the opt-in whole-PC fallback (`Game (system
/// loopback)`), so every audio track may carry voice chat.
pub const WHOLE_PC_AUDIO_REFUSED: &str = "This clip was not uploaded: its game audio was \
     recorded from your whole PC (game-only capture was unavailable), so it may contain voice \
     chat, and \"Upload voice tracks\" is off. Turn on \"Upload voice tracks\" in Settings → \
     Uploads to upload it with that audio.";
pub const UNKNOWN_MIX_REFUSED: &str = "This clip was not uploaded: it was recorded by an older \
     version of CSL Capture, which did not record whether its game-audio mix contains voice \
     chat, and \"Upload voice tracks\" is off. Turn on \"Upload voice tracks\" in Settings → \
     Uploads to upload it anyway.";
pub const VOICE_NOT_REMOVED: &str =
    "Voice could not be removed from this clip, so it was not uploaded.";

/// SEC-301: a Game track that may carry more than the game: the opt-in whole-PC fallback
/// (`Game (system loopback)`, read back as `[game, voice]`).
fn whole_pc_game_track(t: &AudioTrackLayout) -> bool {
    t.role == Some(AudioRole::Game) && t.may_contain_private_audio()
}

fn layout_may_contain_voice(tracks: &[AudioTrackLayout]) -> bool {
    tracks
        .iter()
        .any(AudioTrackLayout::may_contain_private_audio)
}

/// Metadata of the audio tracks actually in a file: role, sources and order from `layout`,
/// codec details from the original track of the same role. Unidentified tracks are not
/// listed (they never survive the strip; when voice uploads are on they are uploaded as is).
fn tracks_from_layout(
    layout: &[AudioTrackLayout],
    original: &[AudioTrackInfo],
) -> Vec<AudioTrackInfo> {
    layout
        .iter()
        .filter_map(|t| t.role.map(|role| (role, t.sources.clone())))
        .enumerate()
        .map(|(index, (role, sources))| {
            let like = original
                .iter()
                .find(|o| o.role == role)
                .or_else(|| original.first());
            AudioTrackInfo {
                index: u32::try_from(index).unwrap_or(u32::MAX),
                role,
                codec: like.map_or(AudioCodec::Aac, |o| o.codec),
                sample_rate: like.map_or(48_000, |o| o.sample_rate),
                channels: like.map_or(2, |o| o.channels),
                bitrate_kbps: like.map_or(0, |o| o.bitrate_kbps),
                sources,
            }
        })
        .collect()
}

/// The copy of `clip` that may leave the PC (ADR-0013, SEC-201). Decided from the **file**,
/// not from the stored metadata:
/// * "Upload voice tracks" on: the original is uploaded.
/// * Otherwise the file's audio tracks are probed. Without any track that may carry voice the
///   original is uploaded. Else every track that may carry Voice/Mic (separate tracks, a Mix
///   with voice or of unknown content, unidentified tracks) is removed into `staging_dir`.
/// * Fail closed: if a kept track may still carry voice, or the strip would leave a clip that
///   had audio with none (the voice was only in the Mix), the upload is refused with a
///   message. Blocking.
pub fn prepare_for_upload(
    clip: &ClipMetadata,
    upload_voice_tracks: bool,
    media: &dyn MediaTools,
    staging_dir: &Path,
) -> Result<ClipMetadata, CommandError> {
    if upload_voice_tracks {
        return Ok(clip.clone());
    }
    let src = clip
        .local_path
        .as_deref()
        .map(PathBuf::from)
        .ok_or_else(|| CommandError::not_found("The clip file"))?;
    let layout = media.probe_audio_tracks(&src)?;
    if !layout_may_contain_voice(&layout) {
        let mut same = clip.clone();
        same.audio_tracks = tracks_from_layout(&layout, &clip.audio_tracks);
        return Ok(same);
    }
    std::fs::create_dir_all(staging_dir)
        .map_err(|e| CommandError::io("Could not prepare the upload", &e))?;
    let dst = staging_dir.join(format!("{}.mp4", clip.id));
    let out = media.remux_without_roles(&src, &dst, &PRIVATE_ROLES)?;
    let refuse = |message: &str| {
        let _ = std::fs::remove_file(&dst);
        Err(CommandError::new(ErrorCode::ValidationFailed, message))
    };
    // Defence in depth: never upload a file that still may carry voice.
    if layout_may_contain_voice(&out.audio_tracks) {
        return refuse(VOICE_NOT_REMOVED);
    }
    // The voice was in the only audio there was (the Mix): refuse rather than silently
    // uploading a clip without sound.
    if out.audio_tracks.is_empty() {
        let unknown = layout.iter().any(|t| t.sources.is_none());
        return refuse(if layout.iter().any(whole_pc_game_track) {
            WHOLE_PC_AUDIO_REFUSED
        } else if unknown {
            UNKNOWN_MIX_REFUSED
        } else {
            VOICE_IN_MIX_REFUSED
        });
    }
    let mut copy = clip.clone();
    copy.audio_tracks = tracks_from_layout(&out.audio_tracks, &clip.audio_tracks);
    copy.size_bytes = out.size_bytes;
    copy.sha256 = None;
    copy.local_path = Some(dst.display().to_string());
    Ok(copy)
}

/// `upload_clip` on a clip the server will never accept again.
fn permanent_failure(reason: &str) -> CommandError {
    CommandError::new(
        ErrorCode::ValidationFailed,
        if reason == REASON_QUARANTINED {
            "CSL Capture cloud quarantined this clip because its content did not match its \
             fingerprint, so it will not be uploaded again."
        } else {
            "CSL Capture cloud rejected this file because it is not a valid video, so it will \
             not be uploaded again."
        },
    )
}

/// SEC-302: resume/retry of an upload another account queued.
fn other_account_error() -> CommandError {
    CommandError::new(
        ErrorCode::ValidationFailed,
        "This upload was queued while another account was signed in, so it will not upload to \
         your account. Cancel it, then upload the clip again to send it with your account.",
    )
}

/// SEC-315: resume/retry of an upload queued by an older build, without the confirmation.
fn owner_unknown_error() -> CommandError {
    CommandError::new(
        ErrorCode::ValidationFailed,
        "This upload was queued before accounts were tracked. Open Uploads and confirm which \
         account it goes to, or cancel it.",
    )
}

/// SEC-315: the account named in the confirmation is not the one signed in any more.
fn account_changed_error() -> CommandError {
    CommandError::new(
        ErrorCode::ValidationFailed,
        "The signed-in account changed, so this upload was not sent. Check the account and \
         confirm again.",
    )
}

/// F-47 / SEC-209: the backend refuses thumbnails below this size (`ThumbnailUploadRequest`
/// docs in csl-contracts; `MIN_THUMBNAIL_BYTES` in services/api), so the app refuses them first.
pub const MIN_THUMBNAIL_BYTES: usize = 128;

/// Is this a JPEG we are willing to upload? `128 B..=MAX_THUMBNAIL_BYTES`, and a JPEG SOI
/// followed directly by a JFIF (`APP0`) or Exif (`APP1`) header, as the backend checks.
pub fn check_thumbnail(bytes: &[u8]) -> Result<(), CommandError> {
    if bytes.len() < MIN_THUMBNAIL_BYTES || bytes.len() > MAX_THUMBNAIL_BYTES {
        return Err(CommandError::invalid(
            "jpeg_base64",
            format!(
                "Thumbnails must be between {MIN_THUMBNAIL_BYTES} bytes and {} KiB.",
                MAX_THUMBNAIL_BYTES / 1024
            ),
        ));
    }
    if !has_jpeg_header(bytes) {
        return Err(CommandError::invalid(
            "jpeg_base64",
            "Not a JPEG image with a JFIF or Exif header.",
        ));
    }
    Ok(())
}

/// `FF D8` (SOI), then `FF E0 <len> "JFIF\0"` or `FF E1 <len> "Exif\0\0"`.
fn has_jpeg_header(b: &[u8]) -> bool {
    match b {
        [0xFF, 0xD8, 0xFF, 0xE0, _, _, rest @ ..] => rest.starts_with(b"JFIF\0"),
        [0xFF, 0xD8, 0xFF, 0xE1, _, _, rest @ ..] => rest.starts_with(b"Exif\0\0"),
        _ => false,
    }
}

pub struct UploadDeps {
    pub library: Arc<Library>,
    pub sink: Arc<dyn UiSink>,
    pub hub: Arc<StatusHub>,
    pub media: Arc<dyn MediaTools>,
    /// `None` when no API endpoint is configured: uploads are unavailable.
    pub auth: Option<Arc<Auth>>,
    pub data_dir: PathBuf,
}

/// SEC-302: the upload queue is bound to an account.
///
/// * Every enqueued clip records the account that queued it ([`UploadLocal::owner`]).
/// * When the session ends (sign-out, revocation, account deletion) or a new sign-in starts,
///   every upload that would run on its own is paused ("held") and the token gate
///   ([`ConfirmedSession`]) hands the queue no token until the new session's account is known.
///   Staging copies are deleted when a session ends.
/// * Once `GET /v1/me` names the account ([`UploadService::account_confirmed`]), only its own
///   held uploads are resumed (re-prepared when their staging copy is gone or voice consent was
///   withdrawn), the other accounts' stay paused and show "another account", and only then is
///   `Uploader::auth_restored_for(account)` called.
/// * At start-up, persisted uploads of anyone but the stored session's confirmed account are
///   loaded paused ([`LocalDbStateStore::with_gate`]).
pub struct UploadService {
    deps: UploadDeps,
    uploader: Option<Uploader>,
    settings: Mutex<UploadSettings>,
    match_live: AtomicBool,
    /// Last [`UploadDetail`] pushed per clip (only non-idle ones are kept).
    details: Mutex<HashMap<ClipId, UploadDetail>>,
    /// SEC-302: the session generation the queue may use tokens of.
    confirmed: ConfirmedSession,
    /// SEC-302: user id of the confirmed account; `None` while nobody is confirmed.
    account: Mutex<Option<String>>,
    /// Clips whose upload copy is being prepared by [`Self::enqueue_new`]. The event pump
    /// handles the end of the previous entry (e.g. the cancel inside [`Self::reprepare`])
    /// later and must not delete the new staging copy. Held while deleting, so a preparation
    /// starts only after that deletion. Shared with the state store (SEC-315 owner records).
    preparing: PreparingSet,
}

/// Removes the clip from [`UploadService::preparing`] when the preparation ends either way.
struct Preparing<'a>(&'a Mutex<HashSet<ClipId>>, ClipId);

impl Drop for Preparing<'_> {
    fn drop(&mut self) {
        self.0
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&self.1);
    }
}

impl UploadService {
    /// Start the queue (resuming persisted uploads) and the event pump.
    pub async fn start(deps: UploadDeps, settings: UploadSettings) -> Arc<Self> {
        Self::start_with(deps, settings, |auth, confirmed| {
            let tokens = Arc::new(UploaderTokens {
                auth: Arc::clone(auth),
                confirmed,
            });
            ReqwestBackend::new(auth.base_url(), tokens)
                .map(|b| Arc::new(b) as Arc<dyn BackendClient>)
                .map_err(|e| e.to_string())
        })
        .await
    }

    /// [`Self::start`] with the backend built by `backend` (tests use a fake one).
    async fn start_with(
        deps: UploadDeps,
        settings: UploadSettings,
        backend: impl FnOnce(&Arc<Auth>, ConfirmedSession) -> Result<Arc<dyn BackendClient>, String>,
    ) -> Arc<Self> {
        let db = deps.library.db().clone();
        // SEC-302: the stored session's account, if it was confirmed before; its uploads may
        // resume right away. Everything else waits for `account_confirmed`.
        let stored_account = match &deps.auth {
            Some(auth) if auth.is_signed_in() => {
                db.get_json::<String>(UPLOAD_ACCOUNT_KEY).ok().flatten()
            }
            _ => None,
        };
        let confirmed: ConfirmedSession =
            Arc::new(Mutex::new(match (&deps.auth, &stored_account) {
                (Some(auth), Some(_)) => Some(auth.generation()),
                _ => None,
            }));
        let preparing = PreparingSet::default();
        let mut rx = None;
        let uploader = match &deps.auth {
            None => None,
            Some(auth) => {
                let started = match backend(auth, Arc::clone(&confirmed)) {
                    Ok(backend) => {
                        let store = Arc::new(LocalDbStateStore::with_gate(
                            db.clone(),
                            stored_account.clone(),
                            settings.upload_voice_tracks,
                            Arc::clone(&preparing),
                        ));
                        // SEC-211: presigned part URLs must be https on an allowed host.
                        let config = UploaderConfig {
                            url_policy: crate::url_policy::uploader_policy(auth.base_url()),
                            ..UploaderConfig::default()
                        };
                        Uploader::start(config, backend, store, BandwidthLimiter::unlimited())
                            .await
                            .map_err(|e| e.to_string())
                    }
                    Err(e) => Err(e),
                };
                match started {
                    Ok((u, events)) => {
                        rx = Some(events);
                        Some(u)
                    }
                    Err(e) => {
                        tracing::error!(error = %e, "upload queue failed to start");
                        None
                    }
                }
            }
        };
        let svc = Arc::new(Self {
            deps,
            uploader,
            settings: Mutex::new(settings.clone()),
            match_live: AtomicBool::new(false),
            details: Mutex::new(HashMap::new()),
            confirmed,
            account: Mutex::new(stored_account),
            preparing,
        });
        svc.apply_settings(&settings);
        if let Some(mut rx) = rx {
            let me = Arc::clone(&svc);
            tokio::spawn(async move {
                while let Some(ev) = rx.recv().await {
                    me.on_event(ev).await;
                }
            });
            svc.refresh_counts();
        }
        svc
    }

    fn uploader(&self) -> Result<&Uploader, CommandError> {
        self.uploader
            .as_ref()
            .ok_or_else(|| CommandError::not_integrated("Cloud uploads"))
    }

    fn staging_dir(&self) -> PathBuf {
        self.deps.data_dir.join("upload-staging")
    }

    pub fn thumbnail_path(&self, id: ClipId) -> PathBuf {
        self.deps
            .data_dir
            .join("thumbnails")
            .join(format!("{id}.jpg"))
    }

    pub fn apply_settings(self: &Arc<Self>, s: &UploadSettings) {
        let was_voice_on = std::mem::replace(
            &mut *self.settings.lock().unwrap_or_else(|p| p.into_inner()),
            s.clone(),
        )
        .upload_voice_tracks;
        let Some(u) = &self.uploader else { return };
        u.apply_settings(s, self.match_live.load(Ordering::SeqCst));
        // SEC-303: withdrawing voice consent reaches uploads that have not happened yet.
        if was_voice_on && !s.upload_voice_tracks {
            let me = Arc::clone(self);
            tokio::spawn(async move { me.voice_consent_withdrawn().await });
        }
    }

    /// SEC-303: "Upload voice tracks" was turned off. Every unfinished upload that was prepared
    /// with voice (or whose tracks may carry voice) is stopped. The signed-in account's own are
    /// prepared again under the new setting (voice removed, or refused); the others stay held
    /// and are prepared again when their owner signs in.
    async fn voice_consent_withdrawn(self: Arc<Self>) {
        let Some(u) = &self.uploader else { return };
        let account = self.current_account();
        for e in u.snapshot() {
            let id = e.clip_id;
            if !self.voice_needs_reprepare(id) {
                continue;
            }
            let mut local = self.local(id);
            if !runs_on_its_own(&e.status) {
                // Paused: prepared again when it is resumed (`upload`).
                continue;
            }
            if account.is_some() && local.owner == account {
                self.reprepare_and_report(id).await;
            } else {
                local.held = true;
                self.set_local(id, &local);
                u.pause(id).await;
                self.remove_staging(id);
            }
        }
        self.refresh_counts();
    }

    // ------------------------------------------------------------------ SEC-302 account gate

    fn local(&self, id: ClipId) -> UploadLocal {
        read_local(self.deps.library.db(), id)
    }

    fn set_local(&self, id: ClipId, local: &UploadLocal) {
        if let Err(e) = self.deps.library.db().set_json(&local_key(id), local) {
            tracing::warn!(clip = %id, error = %e, "could not store the upload record");
        }
    }

    /// The account confirmed for uploads, if any.
    pub fn current_account(&self) -> Option<String> {
        self.account
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    fn set_confirmed(&self, generation: Option<u64>) -> Option<u64> {
        std::mem::replace(
            &mut *self.confirmed.lock().unwrap_or_else(|p| p.into_inner()),
            generation,
        )
    }

    /// Pause an upload on the app's behalf (released by [`Self::account_confirmed`]).
    async fn hold(&self, u: &Uploader, id: ClipId) {
        let mut local = self.local(id);
        if !local.held {
            local.held = true;
            self.set_local(id, &local);
        }
        u.pause(id).await;
    }

    /// A sign-in is starting: until its account is confirmed, a restart must not resume
    /// anything (the stored session may change under it).
    pub fn sign_in_started(&self) {
        let _ = self.deps.library.db().delete_setting(UPLOAD_ACCOUNT_KEY);
    }

    /// SEC-302: the session ended (`ended`: sign-out, revocation, account deletion; staging
    /// copies are deleted) or was replaced by a sign-in whose account is not known yet. No
    /// token goes to the queue and every upload that would run on its own is held.
    pub async fn session_ended(&self, ended: bool) {
        self.set_confirmed(None);
        *self.account.lock().unwrap_or_else(|p| p.into_inner()) = None;
        let _ = self.deps.library.db().delete_setting(UPLOAD_ACCOUNT_KEY);
        let Some(u) = &self.uploader else { return };
        let entries = u.snapshot();
        for e in &entries {
            if runs_on_its_own(&e.status) {
                self.hold(u, e.clip_id).await;
            }
            if ended {
                self.remove_staging(e.clip_id);
            }
        }
        for e in &entries {
            self.sync_detail(e.clip_id, None);
        }
        self.refresh_counts();
    }

    /// SEC-302: `DELETE /v1/me` succeeded for `account`. Its uploads are cancelled (their
    /// staging copies and, SEC-315, their owner records go with them: the queue's `remove`);
    /// other accounts' stay held.
    pub async fn account_deleted(&self, account: Option<String>) {
        if let (Some(u), Some(account)) = (&self.uploader, account.as_deref()) {
            for e in u.snapshot() {
                if self.local(e.clip_id).owner.as_deref() == Some(account) {
                    u.cancel(e.clip_id).await;
                    self.remove_staging(e.clip_id);
                }
            }
        }
        self.session_ended(true).await;
    }

    /// SEC-302: `GET /v1/me` on session `generation` named `account`. Its own held uploads
    /// resume (or are prepared again), every other account's are held, and only then does the
    /// queue get tokens again. On a newly confirmed session (a sign-in), uploads that failed
    /// for lack of a session are re-queued (`Uploader::auth_restored`, F-50): at that point
    /// only the account's own can be among them.
    pub async fn account_confirmed(self: &Arc<Self>, account: String, generation: u64) {
        let Some(auth) = &self.deps.auth else { return };
        if auth.generation() != generation {
            return; // A newer sign-in replaced that session meanwhile.
        }
        *self.account.lock().unwrap_or_else(|p| p.into_inner()) = Some(account.clone());
        if let Err(e) = self
            .deps
            .library
            .db()
            .set_json(UPLOAD_ACCOUNT_KEY, &account)
        {
            tracing::warn!(error = %e, "could not store the upload account");
        }
        let Some(u) = &self.uploader else {
            self.set_confirmed(Some(generation));
            return;
        };
        let entries = u.snapshot();
        for e in &entries {
            let id = e.clip_id;
            let mut local = self.local(id);
            if local.owner.as_deref() == Some(account.as_str()) {
                if local.held || (runs_on_its_own(&e.status) && self.voice_needs_reprepare(id)) {
                    local.held = false;
                    self.set_local(id, &local);
                    if self.needs_reprepare(id) {
                        let me = Arc::clone(self);
                        tokio::spawn(async move { me.reprepare_and_report(id).await });
                    } else {
                        u.resume(id).await;
                    }
                }
            } else if runs_on_its_own(&e.status) {
                self.hold(u, id).await;
            }
        }
        let newly = self.set_confirmed(Some(generation)) != Some(generation);
        if newly {
            // Defence in depth: the uploader also filters by owner (items of an older build
            // without one stay failed until the player confirms and retries them).
            let requeued = u.auth_restored_for(Some(&account)).await;
            if requeued > 0 {
                tracing::info!(requeued, "uploads re-queued after sign-in");
            }
        }
        for e in &entries {
            self.sync_detail(e.clip_id, None);
        }
        self.refresh_counts();
    }

    /// The confirmed account, asking `GET /v1/me` when none is confirmed for the current
    /// session yet.
    async fn require_account(self: &Arc<Self>, auth: &Auth) -> Result<String, CommandError> {
        let generation = auth.generation();
        let confirmed = *self.confirmed.lock().unwrap_or_else(|p| p.into_inner());
        if confirmed == Some(generation)
            && let Some(account) = self.current_account()
        {
            return Ok(account);
        }
        let me = auth.me().await.map_err(CommandError::from)?;
        self.account_confirmed(me.user_id.to_string(), generation)
            .await;
        match self.current_account() {
            Some(a) if a == me.user_id.to_string() => Ok(a),
            _ => Err(CommandError::network(
                "Could not confirm which account is signed in. Try again.",
            )),
        }
    }

    // ------------------------------------------------------------------ SEC-303 voice consent

    /// The queued item was prepared with voice (or its tracks may carry voice) and voice
    /// uploads are off now.
    fn voice_needs_reprepare(&self, id: ClipId) -> bool {
        let voice_on = self
            .settings
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .upload_voice_tracks;
        if voice_on {
            return false;
        }
        if self.local(id).voice_opt_in {
            return true;
        }
        self.deps
            .library
            .db()
            .get_json::<ItemMeta>(&item_key(id))
            .ok()
            .flatten()
            .is_some_and(|m| tracks_may_contain_private_audio(&m.clip.audio_tracks))
    }

    /// The queued item cannot be resumed as it is: voice consent was withdrawn, or its
    /// staging copy was deleted when a session ended.
    fn needs_reprepare(&self, id: ClipId) -> bool {
        if self.voice_needs_reprepare(id) {
            return true;
        }
        let staging = self.staging_dir();
        self.deps
            .library
            .db()
            .get_json::<ItemMeta>(&item_key(id))
            .ok()
            .flatten()
            .and_then(|m| m.clip.local_path)
            .is_some_and(|p| Path::new(&p).starts_with(&staging) && !Path::new(&p).is_file())
    }

    /// Drop the queued item and queue the library clip again through `prepare_for_upload`
    /// under the current settings and account (SEC-201 gate at upload time).
    async fn reprepare(self: &Arc<Self>, id: ClipId) -> Result<(), CommandError> {
        let u = self.uploader()?;
        // A running upload stops at its next checkpoint; then it can be removed at once.
        u.pause(id).await;
        for _ in 0..600 {
            match u.snapshot().into_iter().find(|e| e.clip_id == id) {
                Some(e) if matches!(e.status, UploadStatus::Uploading { .. }) => {
                    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                }
                _ => break,
            }
        }
        u.cancel(id).await;
        self.remove_staging(id);
        if u.snapshot().iter().any(|e| e.clip_id == id) {
            return Err(CommandError::internal(
                "The previous upload is still stopping. Try again in a moment.",
            ));
        }
        let account = self
            .current_account()
            .ok_or_else(CommandError::not_signed_in)?;
        let clip = self.deps.library.require(id)?;
        self.enqueue_new(clip, account).await
    }

    /// [`Self::reprepare`] in the background: a refusal is told to the player.
    async fn reprepare_and_report(self: &Arc<Self>, id: ClipId) {
        if let Err(e) = self.reprepare(id).await {
            tracing::warn!(clip = %id, error = %e.message, "upload not prepared again");
            let title = self
                .deps
                .library
                .get(id)
                .ok()
                .flatten()
                .map(|c| c.title)
                .unwrap_or_else(|| "A clip".into());
            self.deps.sink.notice(&notice(
                NoticeLevel::Warning,
                "Upload stopped",
                format!("\u{201c}{title}\u{201d} was not uploaded: {}", e.message),
            ));
        }
    }

    /// A match went live / ended: switch between the normal and in-match limits.
    pub fn set_match_live(&self, live: bool) {
        if self.match_live.swap(live, Ordering::SeqCst) != live {
            let s = self
                .settings
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .clone();
            if let Some(u) = &self.uploader {
                u.apply_settings(&s, live);
            }
        }
    }

    fn refresh_counts(&self) {
        let Some(u) = &self.uploader else { return };
        let (active, queued) = u.counts();
        if let Some(s) = self.deps.hub.update(|s| {
            s.uploads_active = active;
            s.uploads_queued = queued;
        }) {
            self.deps.sink.status(&s);
        }
    }

    /// `upload_clip`: queue (or resume/retry) the upload of a library clip.
    pub async fn upload(self: &Arc<Self>, clip: ClipMetadata) -> Result<(), CommandError> {
        // Not MP4 / quarantined: the server will refuse this clip again (F-35, F-41). The
        // reason survives restarts in the library's `Failed.error`.
        if let UploadStatus::Failed { error, .. } = &clip.upload
            && let Some(reason) = reason_in_error(error).filter(|r| is_permanent_reason(r))
        {
            return Err(permanent_failure(reason));
        }
        let uploader = self.uploader()?;
        let auth = self
            .deps
            .auth
            .as_ref()
            .ok_or_else(|| CommandError::not_integrated("Cloud uploads"))?;
        if !auth.is_signed_in() {
            return Err(CommandError::not_signed_in());
        }
        let account = self.require_account(auth).await?;
        let entry = uploader
            .snapshot()
            .into_iter()
            .find(|e| e.clip_id == clip.id);
        if let Some(reason) = entry
            .as_ref()
            .and_then(|e| e.failure.as_ref())
            .and_then(|f| f.reason.as_ref())
            .filter(|r| is_permanent_reason(r.as_str()))
        {
            return Err(permanent_failure(reason.as_str()));
        }
        if let Some(entry) = entry {
            let id = clip.id;
            let mut local = self.local(id);
            match local.owner.as_deref() {
                // SEC-302: never into another account's library.
                Some(owner) if owner != account => return Err(other_account_error()),
                // SEC-315: queued by an older build. Only `adopt` (the player confirmed the
                // account by name) gives it an owner; Resume alone never does.
                None => return Err(owner_unknown_error()),
                Some(_) => {}
            }
            local.held = false;
            self.set_local(id, &local);
            let stopped = matches!(
                entry.status,
                UploadStatus::Paused | UploadStatus::Failed { .. }
            );
            // SEC-303 / SEC-302: re-run the SEC-201 gate when voice consent was withdrawn or
            // the staging copy is gone.
            if stopped && self.needs_reprepare(id) {
                return self.reprepare(id).await;
            }
            match entry.status {
                UploadStatus::Paused => uploader.resume(id).await,
                UploadStatus::Failed { .. } => uploader.retry(id).await,
                _ => {}
            }
            self.sync_detail(id, None);
            return Ok(());
        }
        self.enqueue_new(clip, account).await
    }

    /// SEC-315, `adopt_upload`: the signed-in player confirmed that `clip`'s held upload, queued
    /// by an older build that did not record the account, goes to their account `user_id`
    /// (the account the confirmation named). It is refused when someone else is signed in by
    /// now, when the upload has an owner already that is not `user_id`, or when it is not
    /// queued. Then it resumes like [`Self::upload`] (re-prepared under today's settings when
    /// needed).
    pub async fn adopt(
        self: &Arc<Self>,
        clip: ClipMetadata,
        user_id: &str,
    ) -> Result<(), CommandError> {
        let uploader = self.uploader()?;
        let auth = self
            .deps
            .auth
            .as_ref()
            .ok_or_else(|| CommandError::not_integrated("Cloud uploads"))?;
        if !auth.is_signed_in() {
            return Err(CommandError::not_signed_in());
        }
        let account = self.require_account(auth).await?;
        if account != user_id {
            return Err(account_changed_error());
        }
        let id = clip.id;
        if !uploader.snapshot().iter().any(|e| e.clip_id == id) {
            return Err(CommandError::not_found("The queued upload"));
        }
        let mut local = self.local(id);
        match local.owner.as_deref() {
            None => {
                tracing::info!(clip = %id, "upload of an older build adopted by the signed-in account");
                local.owner = Some(account);
                self.set_local(id, &local);
            }
            Some(owner) if owner == account => {}
            Some(_) => return Err(other_account_error()),
        }
        // Owned now: `upload` checks the account again and resumes it.
        self.upload(clip).await
    }

    /// Prepare (SEC-201 gate) and queue a clip that is not in the queue, owned by `account`.
    async fn enqueue_new(&self, clip: ClipMetadata, account: String) -> Result<(), CommandError> {
        let uploader = self.uploader()?;
        if matches!(clip.upload, UploadStatus::Uploaded { .. }) {
            return Ok(());
        }
        if !clip
            .local_path
            .as_deref()
            .is_some_and(|p| Path::new(p).is_file())
        {
            return Err(CommandError::not_found("The clip file"));
        }
        let id = clip.id;
        self.preparing
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(id);
        let _preparing = Preparing(&self.preparing, id);
        let voice_ok = self
            .settings
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .upload_voice_tracks;
        let media = Arc::clone(&self.deps.media);
        let staging = self.staging_dir();
        let prepared = tokio::task::spawn_blocking(move || {
            prepare_for_upload(&clip, voice_ok, media.as_ref(), &staging)
        })
        .await
        .map_err(|e| CommandError::internal(e.to_string()))??;
        // Recorded before the queue can start it (SEC-302, SEC-303).
        self.set_local(
            id,
            &UploadLocal {
                owner: Some(account.clone()),
                held: false,
                voice_opt_in: voice_ok,
            },
        );
        uploader
            .enqueue_for(prepared, Some(account))
            .await
            .map_err(|e| CommandError::internal(format!("Could not queue the upload: {e}")))?;
        self.refresh_counts();
        Ok(())
    }

    pub async fn pause(&self, id: ClipId) -> Result<(), CommandError> {
        self.uploader()?.pause(id).await;
        self.refresh_counts();
        Ok(())
    }

    pub async fn cancel(&self, id: ClipId) -> Result<(), CommandError> {
        self.uploader()?.cancel(id).await;
        self.refresh_counts();
        Ok(())
    }

    /// The clip is being deleted: stop its upload and drop the derived files.
    pub async fn forget(&self, id: ClipId) {
        if let Some(u) = &self.uploader {
            u.cancel(id).await;
        }
        self.remove_staging(id);
        self.lock_details().remove(&id);
        let _ = std::fs::remove_file(self.thumbnail_path(id));
        let _ = self.deps.library.db().delete_setting(&thumb_flag_key(id));
        let _ = self.deps.library.db().delete_setting(&local_key(id));
    }

    /// `set_clip_thumbnail`: store the poster JPEG and upload it if the clip is already up.
    pub async fn set_thumbnail(
        self: &Arc<Self>,
        id: ClipId,
        jpeg: Vec<u8>,
    ) -> Result<(), CommandError> {
        check_thumbnail(&jpeg)?;
        let clip = self.deps.library.require(id)?;
        let path = self.thumbnail_path(id);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)
                .map_err(|e| CommandError::io("Could not store the thumbnail", &e))?;
        }
        let tmp = path.with_extension("jpg.tmp");
        std::fs::write(&tmp, &jpeg)
            .and_then(|()| std::fs::rename(&tmp, &path))
            .map_err(|e| CommandError::io("Could not store the thumbnail", &e))?;
        if matches!(clip.upload, UploadStatus::Uploaded { .. }) {
            let me = Arc::clone(self);
            tokio::spawn(async move { me.upload_thumbnail(id).await });
        }
        Ok(())
    }

    async fn upload_thumbnail(&self, id: ClipId) {
        let Some(auth) = &self.deps.auth else { return };
        let db = self.deps.library.db();
        if db
            .get_json::<bool>(&thumb_flag_key(id))
            .ok()
            .flatten()
            .unwrap_or(false)
        {
            return;
        }
        let Ok(jpeg) = std::fs::read(self.thumbnail_path(id)) else {
            return; // The UI has not produced one yet; it will call set_clip_thumbnail.
        };
        match auth.upload_thumbnail(id, jpeg).await {
            Ok(()) => {
                let _ = db.set_json(&thumb_flag_key(id), &true);
            }
            Err(e) => tracing::warn!(clip = %id, error = %e, "thumbnail upload failed"),
        }
    }

    /// The queue entry of `id` ended: remove its staging copy, unless a new copy is being
    /// prepared or was queued meanwhile (the event is handled after the fact).
    fn remove_ended_staging(&self, id: ClipId) {
        let preparing = self.preparing.lock().unwrap_or_else(|p| p.into_inner());
        let queued_again = self
            .uploader
            .as_ref()
            .is_some_and(|u| u.snapshot().iter().any(|e| e.clip_id == id));
        if !preparing.contains(&id) && !queued_again {
            self.remove_staging(id);
        }
    }

    fn remove_staging(&self, id: ClipId) {
        let p = self.staging_dir().join(format!("{id}.mp4"));
        if p.exists()
            && let Err(e) = std::fs::remove_file(&p)
        {
            tracing::warn!(error = %e, path = %p.display(), "could not remove staging copy");
        }
    }

    fn lock_details(&self) -> std::sync::MutexGuard<'_, HashMap<ClipId, UploadDetail>> {
        // INVARIANT: nothing panics while the lock is held.
        self.details.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// `get_upload_details`: every clip with something to report (failure reason, capacity
    /// wait, quarantine).
    pub fn details(&self) -> Vec<UploadDetail> {
        let snapshot = self
            .uploader
            .as_ref()
            .map(Uploader::snapshot)
            .unwrap_or_default();
        let notes: HashMap<ClipId, &'static str> = snapshot
            .iter()
            .filter_map(|e| self.account_note(e.clip_id).map(|n| (e.clip_id, n)))
            .collect();
        let mut cache = self.lock_details();
        for e in &snapshot {
            let mut next = detail_for(e, cache.get(&e.clip_id), None);
            if let Some(note) = notes.get(&e.clip_id) {
                next.reason = Some((*note).to_owned());
            }
            if next == UploadDetail::idle(e.clip_id) {
                cache.remove(&e.clip_id);
            } else {
                cache.insert(e.clip_id, next);
            }
        }
        let mut out: Vec<UploadDetail> = cache.values().cloned().collect();
        out.sort_by_key(|d| d.clip_id.0);
        out
    }

    /// SEC-302: the `reason` a queued upload shows while someone is signed in who did not
    /// queue it: `other_account`, or `owner_unknown` for an upload of an older build (SEC-315:
    /// the UI asks the player to confirm the account before it resumes it).
    fn account_note(&self, id: ClipId) -> Option<&'static str> {
        let account = self.current_account()?;
        match self.local(id).owner {
            Some(owner) if owner != account => Some(REASON_OTHER_ACCOUNT),
            None => Some(REASON_OWNER_UNKNOWN),
            _ => None,
        }
    }

    /// Re-read the queue entry of `id` and push its [`UploadDetail`] if it changed.
    /// `failed_at`: the entry just failed (fresh `Retry-After`).
    fn sync_detail(&self, id: ClipId, failed_at: Option<UnixMillis>) {
        let Some(u) = &self.uploader else { return };
        let entry = u.snapshot().into_iter().find(|e| e.clip_id == id);
        let note = entry.as_ref().and_then(|_| self.account_note(id));
        let next = {
            let mut cache = self.lock_details();
            let prev = cache.get(&id).cloned();
            let next = match &entry {
                Some(e) => {
                    let mut d = detail_for(e, prev.as_ref(), failed_at);
                    if let Some(note) = note {
                        d.reason = Some(note.to_owned());
                    }
                    d
                }
                // Left the queue. A quarantine note outlives the queue entry.
                None if prev
                    .as_ref()
                    .is_some_and(|p| p.reason.as_deref() == Some(REASON_QUARANTINED)) =>
                {
                    return;
                }
                None => UploadDetail::idle(id),
            };
            let idle = next == UploadDetail::idle(id);
            if prev.as_ref() == Some(&next) || (prev.is_none() && idle) {
                return;
            }
            if idle {
                cache.remove(&id);
            } else {
                cache.insert(id, next.clone());
            }
            next
        };
        self.deps.sink.upload_detail(&next);
    }

    /// Realtime `clip_quarantined` (F-41): the server deleted the uploaded object because its
    /// bytes did not match the declared sha256. The local clip is marked failed with reason
    /// `quarantined` (not retryable; `upload` refuses it from now on, also after a restart)
    /// and the player is told. The local file is not touched.
    pub fn on_quarantined(&self, id: ClipId, server_reason: &str) {
        let failed = UploadStatus::Failed {
            error: quarantine_error(server_reason),
            retryable: false,
        };
        let clip = match self.deps.library.set_upload_status(id, failed) {
            Ok(clip) => clip,
            Err(e) => {
                tracing::info!(clip = %id, error = %e.message, "quarantine for a clip not in this library");
                return;
            }
        };
        tracing::warn!(clip = %id, reason = server_reason, "clip quarantined by the server");
        let detail = UploadDetail {
            reason: Some(REASON_QUARANTINED.to_owned()),
            ..UploadDetail::idle(id)
        };
        self.lock_details().insert(id, detail.clone());
        let sink = &self.deps.sink;
        sink.clip_updated(&clip);
        sink.upload_detail(&detail);
        sink.notice(&notice(
            NoticeLevel::Warning,
            "Upload rejected",
            format!(
                "\u{201c}{}\u{201d} was removed from CSL Capture cloud because its content did not \
                 match its fingerprint. It will not be retried. The clip is still on this PC.",
                clip.title
            ),
        ));
    }

    async fn on_event(self: &Arc<Self>, ev: UploadEvent) {
        let lib = &self.deps.library;
        let sink = &self.deps.sink;
        match ev {
            UploadEvent::Status { clip_id, status } => {
                let terminal = matches!(
                    status,
                    UploadStatus::NotUploaded | UploadStatus::Uploaded { .. }
                );
                let failed_at =
                    matches!(status, UploadStatus::Failed { .. }).then(crate::util::now_ms);
                if let UploadStatus::Failed {
                    error,
                    retryable: false,
                } = &status
                {
                    sink.notice(&notice(NoticeLevel::Error, "Upload failed", error.clone()));
                }
                match lib.set_upload_status(clip_id, status) {
                    Ok(clip) => sink.clip_updated(&clip),
                    Err(e) => {
                        tracing::debug!(clip = %clip_id, error = %e.message, "upload status for unknown clip")
                    }
                }
                if terminal {
                    self.remove_ended_staging(clip_id);
                }
                self.sync_detail(clip_id, failed_at);
                self.refresh_counts();
            }
            UploadEvent::Progress(p) => {
                sink.upload_progress(&p);
                // A capacity wait starts and ends inside a run, without a status change;
                // progress ticks (only while a run is active) are where it shows up.
                self.sync_detail(p.clip_id, None);
            }
            UploadEvent::Completed { clip: server } => {
                let id = server.id;
                if let Ok(Some(mut local)) = lib.get(id) {
                    local.owner = server.owner.or(local.owner);
                    if local.sha256.is_none() && !private_tracks(&local) {
                        local.sha256 = server.sha256.clone();
                    }
                    local.upload = UploadStatus::Uploaded {
                        uploaded_at: crate::util::now_ms(),
                    };
                    if lib.upsert(&local).is_ok() {
                        sink.clip_updated(&local);
                    }
                }
                self.remove_staging(id);
                let me = Arc::clone(self);
                tokio::spawn(async move { me.upload_thumbnail(id).await });
            }
            UploadEvent::Duplicate {
                clip_id,
                existing_clip_id,
            } => {
                tracing::info!(clip = %clip_id, ?existing_clip_id, "clip already uploaded");
                sink.notice(&notice(
                    NoticeLevel::Info,
                    "Already uploaded",
                    "This clip is already in your CSL Capture cloud library.",
                ));
                self.remove_staging(clip_id);
            }
        }
    }

    pub async fn shutdown(&self) {
        if let Some(u) = &self.uploader {
            u.shutdown().await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::tests::clip;
    use crate::media::Remuxed;

    /// A track as the recorder writes it with ADR-0013 defaults (Mix = game only).
    fn track(role: AudioRole) -> AudioTrackInfo {
        AudioTrackInfo {
            index: 0,
            role,
            codec: AudioCodec::Aac,
            sample_rate: 48_000,
            channels: 2,
            bitrate_kbps: 160,
            sources: Some(vec![if role == AudioRole::Mix {
                AudioRole::Game
            } else {
                role
            }]),
        }
    }

    fn item(c: ClipMetadata) -> UploadItem {
        UploadItem {
            clip: c,
            queued_at: 5,
            status: UploadStatus::Queued,
            sha256: None,
            registered: false,
            session: None,
            completed_parts: Vec::new(),
            owner: None,
        }
    }

    #[tokio::test]
    async fn localdb_store_round_trips_queue_state() {
        let db = LocalDb::open_in_memory().unwrap();
        let store = LocalDbStateStore::new(db.clone());
        let mut a = item(clip("a", 1));
        store.save(&a).await.unwrap();
        a.sha256 = Some("ab".repeat(32));
        a.registered = true;
        a.session = Some(UploadSession {
            upload_id: UploadId::new(),
            part_size: 8 << 20,
            part_count: 3,
        });
        a.completed_parts = vec![CompletedPart {
            part_number: 1,
            etag: "\"e1\"".into(),
        }];
        store.save(&a).await.unwrap();
        a.completed_parts.push(CompletedPart {
            part_number: 2,
            etag: "\"e2\"".into(),
        });
        a.status = UploadStatus::Uploading {
            bytes_sent: 1,
            bytes_total: 2,
        };
        store.save(&a).await.unwrap();

        let mut b = item(clip("b", 2));
        b.status = UploadStatus::Failed {
            error: "offline".into(),
            retryable: true,
        };
        store.save(&b).await.unwrap();
        store.save(&b).await.unwrap();
        assert_eq!(db.upload_item(b.clip.id).unwrap().unwrap().attempts, 1);

        let loaded = store.load_all().await.unwrap();
        assert_eq!(loaded.len(), 2);
        let la = loaded.iter().find(|i| i.clip.id == a.clip.id).unwrap();
        // A running upload resumes as queued with its session and parts.
        assert_eq!(la.status, UploadStatus::Queued);
        assert_eq!(la.session, a.session);
        assert_eq!(la.completed_parts, a.completed_parts);
        assert_eq!(la.sha256, a.sha256);
        assert!(la.registered);
        let lb = loaded.iter().find(|i| i.clip.id == b.clip.id).unwrap();
        assert_eq!(lb.status, b.status);

        // A new session replaces the old parts.
        a.session = Some(UploadSession {
            upload_id: UploadId::new(),
            part_size: 8 << 20,
            part_count: 3,
        });
        a.completed_parts.clear();
        store.save(&a).await.unwrap();
        assert!(db.upload_parts(a.clip.id).unwrap().is_empty());

        store.remove(a.clip.id).await.unwrap();
        store.remove(b.clip.id).await.unwrap();
        assert!(store.load_all().await.unwrap().is_empty());
        assert!(
            db.get_json::<serde_json::Value>(&item_key(a.clip.id))
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn rows_without_a_record_are_dropped() {
        let db = LocalDb::open_in_memory().unwrap();
        let c = clip("orphan", 1);
        db.enqueue_upload(c.id, 1, "", CONTENT_TYPE).unwrap();
        let store = LocalDbStateStore::new(db.clone());
        assert!(store.load_all().await.unwrap().is_empty());
        assert!(db.upload_item(c.id).unwrap().is_none());
    }

    /// A clip file whose audio tracks are `layout`. The remux follows the rules of
    /// `csl_capture::mux::remux_without_roles` (drop every track that may carry a dropped role
    /// and every unidentified track) unless `broken` is set (then it keeps everything).
    struct FakeMedia {
        layout: Vec<AudioTrackLayout>,
        broken: bool,
    }

    fn media(layout: Vec<AudioTrackLayout>) -> FakeMedia {
        FakeMedia {
            layout,
            broken: false,
        }
    }

    /// `layout(Mix, Some(&[Game]))`; `sources = None` means unknown (legacy / unidentified).
    fn layout(role: Option<AudioRole>, sources: Option<&[AudioRole]>) -> AudioTrackLayout {
        AudioTrackLayout {
            track_id: 2,
            role,
            sources: sources.map(<[AudioRole]>::to_vec),
            handler_name: String::new(),
        }
    }

    impl MediaTools for FakeMedia {
        fn list_encoders(&self) -> Result<Vec<crate::contracts_ext::EncoderInfo>, CommandError> {
            Ok(vec![])
        }
        fn list_audio_devices(
            &self,
        ) -> Result<Vec<crate::contracts_ext::AudioDeviceInfo>, CommandError> {
            Ok(vec![])
        }
        fn probe_audio_tracks(&self, _: &Path) -> Result<Vec<AudioTrackLayout>, CommandError> {
            Ok(self.layout.clone())
        }
        fn remux_without_roles(
            &self,
            src: &Path,
            dst: &Path,
            drop: &[AudioRole],
        ) -> Result<Remuxed, CommandError> {
            assert_eq!(drop, PRIVATE_ROLES);
            std::fs::copy(src, dst).unwrap();
            let kept = self
                .layout
                .iter()
                .filter(|t| {
                    self.broken
                        || (t.role.is_some()
                            && !t.role.is_some_and(|r| drop.contains(&r))
                            && !drop.iter().any(|r| t.may_contain(*r)))
                })
                .cloned()
                .collect();
            Ok(Remuxed {
                size_bytes: 7,
                audio_tracks: kept,
            })
        }
    }

    fn clip_file(dir: &Path, tracks: Vec<AudioTrackInfo>) -> ClipMetadata {
        let src = dir.join("c.mp4");
        std::fs::write(&src, b"mp4").unwrap();
        let mut c = clip("v", 1);
        c.local_path = Some(src.display().to_string());
        c.sha256 = Some("x".into());
        c.audio_tracks = tracks;
        c
    }

    const GAME: &[AudioRole] = &[AudioRole::Game];
    const VOICE: &[AudioRole] = &[AudioRole::Voice];
    const MIC: &[AudioRole] = &[AudioRole::Microphone];
    const GAME_VOICE: &[AudioRole] = &[AudioRole::Game, AudioRole::Voice];

    #[test]
    fn voice_tracks_are_stripped_unless_opted_in() {
        let dir = tempfile::tempdir().unwrap();
        let c = clip_file(
            dir.path(),
            vec![
                track(AudioRole::Mix),
                track(AudioRole::Voice),
                track(AudioRole::Microphone),
            ],
        );
        let file = media(vec![
            layout(Some(AudioRole::Mix), Some(GAME)),
            layout(Some(AudioRole::Voice), Some(VOICE)),
            layout(Some(AudioRole::Microphone), Some(MIC)),
        ]);
        let staging = dir.path().join("staging");

        let same = prepare_for_upload(&c, true, &file, &staging).unwrap();
        assert_eq!(same, c);

        let out = prepare_for_upload(&c, false, &file, &staging).unwrap();
        assert_eq!(out.audio_tracks, vec![track(AudioRole::Mix)]);
        assert_eq!(out.size_bytes, 7);
        assert_eq!(out.sha256, None);
        assert!(
            out.local_path
                .unwrap()
                .starts_with(&*staging.display().to_string())
        );

        // No private tracks in the file: the original is uploaded.
        let c = clip_file(dir.path(), vec![track(AudioRole::Game)]);
        let file = media(vec![layout(Some(AudioRole::Game), Some(GAME))]);
        assert_eq!(prepare_for_upload(&c, false, &file, &staging).unwrap(), c);

        // Fail closed when the file cannot be read (not an MP4 written by our muxer).
        let c = clip_file(dir.path(), vec![track(AudioRole::Voice)]);
        let err = prepare_for_upload(&c, false, &crate::media::NativeMedia, &staging).unwrap_err();
        assert_eq!(err.code, ErrorCode::Internal);
    }

    /// SEC-201 / m-18: voice mixed into the Mix must not reach an upload while "Upload voice
    /// tracks" is off; the decision comes from the file, not the stored roles.
    #[test]
    fn sec_201_voice_in_the_mix_is_never_uploaded_without_opt_in() {
        let dir = tempfile::tempdir().unwrap();
        let staging = dir.path().join("staging");
        let mut voice_mix = track(AudioRole::Mix);
        voice_mix.sources = Some(GAME_VOICE.to_vec());

        // `separate_tracks = false`: the Mix is the only audio and carries voice → refused,
        // with the reason; nothing is left in staging.
        let c = clip_file(dir.path(), vec![voice_mix.clone()]);
        assert!(private_tracks(&c));
        let file = media(vec![layout(Some(AudioRole::Mix), Some(GAME_VOICE))]);
        let err = prepare_for_upload(&c, false, &file, &staging).unwrap_err();
        assert_eq!(err.code, ErrorCode::ValidationFailed);
        assert_eq!(err.message, VOICE_IN_MIX_REFUSED);
        assert!(!staging.join(format!("{}.mp4", c.id)).exists());
        // Opted in: the original goes up unchanged.
        assert_eq!(prepare_for_upload(&c, true, &file, &staging).unwrap(), c);

        // Stored metadata says "game only" but the file says otherwise: the file wins.
        let c = clip_file(dir.path(), vec![track(AudioRole::Mix)]);
        assert!(!private_tracks(&c));
        let err = prepare_for_upload(&c, false, &file, &staging).unwrap_err();
        assert_eq!(err.message, VOICE_IN_MIX_REFUSED);

        // Separate tracks + voice in the Mix: Mix, Voice and Mic are dropped, Game is kept, and
        // the metadata lists only what the uploaded file has.
        let c = clip_file(
            dir.path(),
            vec![
                voice_mix,
                track(AudioRole::Game),
                track(AudioRole::Voice),
                track(AudioRole::Microphone),
            ],
        );
        let file = media(vec![
            layout(Some(AudioRole::Mix), Some(GAME_VOICE)),
            layout(Some(AudioRole::Game), Some(GAME)),
            layout(Some(AudioRole::Voice), Some(VOICE)),
            layout(Some(AudioRole::Microphone), Some(MIC)),
        ]);
        let out = prepare_for_upload(&c, false, &file, &staging).unwrap();
        assert_eq!(out.audio_tracks, vec![track(AudioRole::Game)]);
        assert!(!private_tracks(&out));

        // Older clip, Mix of unknown content and nothing else: refused (unknown = may carry voice).
        let mut legacy = track(AudioRole::Mix);
        legacy.sources = None;
        let c = clip_file(dir.path(), vec![legacy]);
        assert!(private_tracks(&c));
        let file = media(vec![layout(Some(AudioRole::Mix), None)]);
        let err = prepare_for_upload(&c, false, &file, &staging).unwrap_err();
        assert_eq!(err.message, UNKNOWN_MIX_REFUSED);

        // An unidentified audio track is not uploaded either.
        let c = clip_file(dir.path(), vec![track(AudioRole::Game)]);
        let file = media(vec![
            layout(Some(AudioRole::Game), Some(GAME)),
            layout(None, None),
        ]);
        let out = prepare_for_upload(&c, false, &file, &staging).unwrap();
        assert_eq!(out.audio_tracks, vec![track(AudioRole::Game)]);

        // Defence in depth: a remux that kept a voice-carrying track is refused.
        let c = clip_file(dir.path(), vec![track(AudioRole::Game)]);
        let file = FakeMedia {
            layout: vec![
                layout(Some(AudioRole::Game), Some(GAME)),
                layout(Some(AudioRole::Voice), Some(VOICE)),
            ],
            broken: true,
        };
        let err = prepare_for_upload(&c, false, &file, &staging).unwrap_err();
        assert_eq!(err.message, VOICE_NOT_REMOVED);
        assert!(!staging.join(format!("{}.mp4", c.id)).exists());

        // A clip without any audio is uploaded as it is.
        let c = clip_file(dir.path(), vec![]);
        assert_eq!(
            prepare_for_upload(&c, false, &media(vec![]), &staging).unwrap(),
            c
        );
    }

    /// SEC-301: a clip recorded with the opt-in whole-PC fallback. Its Game track is
    /// `Game (system loopback)` (`[game, voice]`) and its Mix carries the same, so with
    /// "Upload voice tracks" off both are stripped, nothing audible is left and the upload is
    /// refused. Same gate as SEC-201: decided from the file, not from the stored roles.
    #[test]
    fn sec_301_whole_pc_game_audio_is_never_uploaded_without_opt_in() {
        let dir = tempfile::tempdir().unwrap();
        let staging = dir.path().join("staging");
        let loopback = |role| {
            let mut t = track(role);
            t.sources = Some(GAME_VOICE.to_vec());
            t
        };

        // Separate tracks: Mix and Game both carry voice → both dropped → refused.
        let c = clip_file(
            dir.path(),
            vec![loopback(AudioRole::Mix), loopback(AudioRole::Game)],
        );
        assert!(private_tracks(&c));
        let file = media(vec![
            layout(Some(AudioRole::Mix), Some(GAME_VOICE)),
            layout(Some(AudioRole::Game), Some(GAME_VOICE)),
        ]);
        let err = prepare_for_upload(&c, false, &file, &staging).unwrap_err();
        assert_eq!(err.code, ErrorCode::ValidationFailed);
        assert_eq!(err.message, WHOLE_PC_AUDIO_REFUSED);
        assert!(!staging.join(format!("{}.mp4", c.id)).exists());
        // Opted in: the original goes up unchanged.
        assert_eq!(prepare_for_upload(&c, true, &file, &staging).unwrap(), c);

        // Stored metadata from before SEC-301 says "game only"; the file decides.
        let c = clip_file(
            dir.path(),
            vec![track(AudioRole::Mix), track(AudioRole::Game)],
        );
        assert!(!private_tracks(&c));
        let err = prepare_for_upload(&c, false, &file, &staging).unwrap_err();
        assert_eq!(err.message, WHOLE_PC_AUDIO_REFUSED);

        // Voice chat recorded on its own track as well: Mix, Game and Voice all go.
        let c = clip_file(
            dir.path(),
            vec![
                loopback(AudioRole::Mix),
                loopback(AudioRole::Game),
                track(AudioRole::Voice),
            ],
        );
        let file = media(vec![
            layout(Some(AudioRole::Mix), Some(GAME_VOICE)),
            layout(Some(AudioRole::Game), Some(GAME_VOICE)),
            layout(Some(AudioRole::Voice), Some(VOICE)),
        ]);
        let err = prepare_for_upload(&c, false, &file, &staging).unwrap_err();
        assert_eq!(err.message, WHOLE_PC_AUDIO_REFUSED);

        // Fallback without separate tracks: the file holds only `Mix (Game + Voice)`, which
        // reads like "Voice in the mix"; the refusal names both causes.
        let c = clip_file(dir.path(), vec![loopback(AudioRole::Mix)]);
        let file = media(vec![layout(Some(AudioRole::Mix), Some(GAME_VOICE))]);
        let err = prepare_for_upload(&c, false, &file, &staging).unwrap_err();
        assert_eq!(err.message, VOICE_IN_MIX_REFUSED);
        assert!(err.message.contains("recorded from your whole PC"));

        // Defence in depth: a strip that kept the whole-PC Game track is refused.
        let c = clip_file(dir.path(), vec![loopback(AudioRole::Game)]);
        let file = FakeMedia {
            layout: vec![layout(Some(AudioRole::Game), Some(GAME_VOICE))],
            broken: true,
        };
        let err = prepare_for_upload(&c, false, &file, &staging).unwrap_err();
        assert_eq!(err.message, VOICE_NOT_REMOVED);
    }

    /// SEC-301 end to end on a real file: csl-capture's muxer writes a clip whose Game audio
    /// came from the system-loopback fallback (`Game (system loopback)`, `Mix (Game + Voice)`),
    /// and the desktop gate with the real probe/remux (`NativeMedia`) refuses it, while a
    /// process-loopback clip of the same shape is uploaded as it is.
    #[test]
    fn sec_301_system_loopback_file_is_refused_by_the_real_gate() {
        use crate::media::NativeMedia;
        use csl_audio::{SourceRoute, SourceSet};
        let dir = tempfile::tempdir().unwrap();
        let staging = dir.path().join("staging");
        let roles = [AudioRole::Mix, AudioRole::Game];

        let src = dir.path().join("fallback.mp4");
        write_tiny_clip(
            &src,
            &roles,
            SourceRoute::SystemLoopback.sources(AudioRole::Game),
        );
        let probed = NativeMedia.probe_audio_tracks(&src).unwrap();
        let names: Vec<&str> = probed.iter().map(|t| t.handler_name.as_str()).collect();
        assert_eq!(names, ["Mix (Game + Voice)", "Game (system loopback)"]);
        for t in &probed {
            assert_eq!(t.sources.as_deref(), Some(GAME_VOICE), "{}", t.handler_name);
        }
        let mut c = clip_file(dir.path(), vec![]);
        c.local_path = Some(src.display().to_string());
        c.audio_tracks = vec![track(AudioRole::Mix), track(AudioRole::Game)];
        let err = prepare_for_upload(&c, false, &NativeMedia, &staging).unwrap_err();
        assert_eq!(err.code, ErrorCode::ValidationFailed);
        assert_eq!(err.message, WHOLE_PC_AUDIO_REFUSED);
        assert!(!staging.join(format!("{}.mp4", c.id)).exists());
        assert_eq!(
            prepare_for_upload(&c, true, &NativeMedia, &staging).unwrap(),
            c
        );

        // Game-only capture: nothing to strip, the original is uploaded.
        let src = dir.path().join("process.mp4");
        write_tiny_clip(&src, &roles, SourceSet::only(AudioRole::Game));
        c.local_path = Some(src.display().to_string());
        let out = prepare_for_upload(&c, false, &NativeMedia, &staging).unwrap();
        assert_eq!(out.local_path, c.local_path);
        let kept: Vec<AudioRole> = out.audio_tracks.iter().map(|t| t.role).collect();
        assert_eq!(kept, roles);
        assert!(!private_tracks(&out));
    }

    /// A tiny H.264 + AAC clip written by csl-capture's muxer; every audio AU of every track
    /// is stamped with `sources` (as csl-audio stamps them).
    fn write_tiny_clip(path: &Path, roles: &[AudioRole], sources: csl_audio::SourceSet) {
        use csl_capture::buffer::EncodedPacket;
        use csl_capture::mux::{
            MuxAudioTrack, MuxOptions, MuxVideoTrack, VideoCodecConfig, aac, write_mp4,
        };
        let pps = vec![0x68, 0xce, 0x3c, 0x80];
        let cfg = VideoCodecConfig::from_parameter_sets(
            csl_contracts::clip::VideoCodec::H264,
            vec![baseline_sps(4, 3), pps],
        )
        .unwrap();
        let video: Vec<EncodedPacket> = (0..10i64)
            .map(|i| EncodedPacket {
                track: 0,
                pts_us: i * 16_667,
                dts_us: i * 16_667,
                duration_us: 16_667,
                keyframe: i == 0,
                data: vec![0, 0, 0, 1, if i == 0 { 0x65 } else { 0x41 }, 0x88, 1].into(),
                sources: csl_audio::SourceSet::EMPTY,
            })
            .collect();
        let configs: Vec<csl_audio::AudioTrackConfig> = roles
            .iter()
            .map(|&role| csl_audio::AudioTrackConfig {
                role,
                sample_rate: 48_000,
                channels: 2,
                bitrate_kbps: 128,
                audio_specific_config: aac::aac_lc_asc(48_000, 2),
                priming_samples: 1024,
            })
            .collect();
        let packets: Vec<Vec<EncodedPacket>> = (0..roles.len())
            .map(|t| {
                (0..9i64)
                    .map(|k| EncodedPacket {
                        track: t as u32 + 1,
                        pts_us: k * 21_333 - 21_333,
                        dts_us: k * 21_333 - 21_333,
                        duration_us: 21_333,
                        keyframe: true,
                        data: vec![0x21, 0x10, 0x04, k as u8].into(),
                        sources,
                    })
                    .collect()
            })
            .collect();
        let audio: Vec<MuxAudioTrack<'_>> = configs
            .iter()
            .zip(&packets)
            .map(|(config, packets)| MuxAudioTrack { config, packets })
            .collect();
        write_mp4(
            path,
            MuxVideoTrack {
                config: &cfg,
                packets: &video,
            },
            &audio,
            &MuxOptions::default(),
        )
        .unwrap();
    }

    /// Minimal baseline-profile SPS (`w_mbs` × `h_mbs` macroblocks), as csl-capture's mux tests.
    fn baseline_sps(w_mbs: u32, h_mbs: u32) -> Vec<u8> {
        let mut bits: Vec<bool> = Vec::new();
        let ue = |bits: &mut Vec<bool>, v: u32| {
            let v = v + 1;
            let n = 32 - v.leading_zeros();
            bits.extend(std::iter::repeat_n(false, n as usize - 1));
            for i in (0..n).rev() {
                bits.push((v >> i) & 1 == 1);
            }
        };
        ue(&mut bits, 0); // sps id
        ue(&mut bits, 0); // log2_max_frame_num_minus4
        ue(&mut bits, 2); // poc type
        ue(&mut bits, 1); // max_num_ref_frames
        bits.push(false); // gaps
        ue(&mut bits, w_mbs - 1);
        ue(&mut bits, h_mbs - 1);
        bits.extend([true, true, false, false]); // frame_mbs_only, direct_8x8, cropping, vui
        bits.push(true); // rbsp stop bit
        while !bits.len().is_multiple_of(8) {
            bits.push(false);
        }
        let mut out = vec![0x67, 66, 0xc0, 10];
        for chunk in bits.chunks(8) {
            out.push(chunk.iter().fold(0u8, |acc, &b| (acc << 1) | u8::from(b)));
        }
        out
    }

    #[test]
    fn reasons_are_read_back_from_the_failure_text() {
        assert_eq!(
            reason_in_error(
                "backend: backend returned 400: validation_failed: uploaded object is not an MP4 \
                 video (reason: not_mp4)"
            ),
            Some("not_mp4")
        );
        assert_eq!(
            reason_in_error("Connection reset while uploading part 3"),
            None
        );
        assert_eq!(reason_in_error("broken (reason: )"), None);
        assert_eq!(reason_in_error("broken (reason: x"), None);
        let q = quarantine_error("sha256_mismatch");
        assert_eq!(reason_in_error(&q), Some(REASON_QUARANTINED));
        assert!(q.contains("sha256_mismatch"), "{q}");
        // The server's reason is reduced to a short token; it cannot inject a second suffix.
        let odd = quarantine_error("x) (reason: not_mp4");
        assert_eq!(reason_in_error(&odd), Some(REASON_QUARANTINED));
        assert!(quarantine_error("").contains("unspecified"));
        assert!(is_permanent_reason("not_mp4") && is_permanent_reason("quarantined"));
        for r in [
            "quota_exceeded",
            "daily_upload_cap",
            "upload_capacity",
            "brand_new",
        ] {
            assert!(!is_permanent_reason(r), "{r}");
        }
    }

    #[test]
    fn details_carry_reason_capacity_wait_and_a_stable_retry_time() {
        use csl_uploader::UploadFailure;
        use std::time::Duration;
        let id = ClipId::new();
        let waiting = QueueEntry {
            clip_id: id,
            status: UploadStatus::Uploading {
                bytes_sent: 0,
                bytes_total: 10,
            },
            waiting_for_capacity: true,
            failure: None,
            next_retry_at: None,
        };
        let d = detail_for(&waiting, None, None);
        assert!(d.waiting_for_capacity && d.reason.is_none() && !d.retryable);
        assert_ne!(d, UploadDetail::idle(id));

        let failed = |reason: ApiReason, retryable: bool| QueueEntry {
            clip_id: id,
            status: UploadStatus::Failed {
                error: format!("x (reason: {reason})"),
                retryable,
            },
            waiting_for_capacity: false,
            failure: Some(UploadFailure {
                reason: Some(reason),
                http_status: Some(429),
                retry_after: Some(Duration::from_secs(90)),
                retryable,
                ..UploadFailure::default()
            }),
            next_retry_at: None,
        };
        let cap = failed(ApiReason::DailyUploadCap, true);
        let first = detail_for(&cap, None, Some(1_000));
        assert_eq!(
            first,
            UploadDetail {
                clip_id: id,
                waiting_for_capacity: false,
                reason: Some("daily_upload_cap".into()),
                http_status: Some(429),
                retryable: true,
                retry_after_at: Some(91_000),
                next_retry_at: None,
                limit_bytes: None,
                tier: None,
            }
        );
        // Read again later without a new failure: the same absolute time, so no new event.
        assert_eq!(detail_for(&cap, Some(&first), None), first);
        // A new failure restarts the clock.
        assert_eq!(
            detail_for(&cap, Some(&first), Some(5_000)).retry_after_at,
            Some(95_000)
        );
        // Unknown reasons pass through verbatim for the UI's generic message.
        let other = detail_for(
            &failed(ApiReason::Other("brand_new".into()), false),
            None,
            Some(0),
        );
        assert_eq!(other.reason.as_deref(), Some("brand_new"));
        assert!(!other.retryable);
    }

    #[test]
    fn f59_details_carry_limit_tier_and_the_queues_next_retry() {
        use csl_uploader::UploadFailure;
        use std::time::Duration;
        let id = ClipId::new();
        // Capacity wait inside a run: the end of the wait.
        let waiting = QueueEntry {
            clip_id: id,
            status: UploadStatus::Queued,
            waiting_for_capacity: true,
            failure: None,
            next_retry_at: Some(7_000),
        };
        assert_eq!(detail_for(&waiting, None, None).next_retry_at, Some(7_000));
        // Not waiting and not failed: nothing to report, whatever the entry says.
        let idle = QueueEntry {
            waiting_for_capacity: false,
            ..waiting.clone()
        };
        assert_eq!(detail_for(&idle, None, None), UploadDetail::idle(id));

        // Daily cap: limit and tier as the server sent them; the queue's own retry time.
        let cap = QueueEntry {
            clip_id: id,
            status: UploadStatus::Failed {
                error: "daily upload limit reached (reason: daily_upload_cap)".into(),
                retryable: true,
            },
            waiting_for_capacity: false,
            failure: Some(UploadFailure {
                reason: Some(ApiReason::DailyUploadCap),
                http_status: Some(429),
                retry_after: Some(Duration::from_secs(60)),
                retryable: true,
                limit_bytes: Some(21_474_836_480),
                tier: Some("rostered".into()),
                auth_failed: false,
            }),
            next_retry_at: Some(61_000),
        };
        let d = detail_for(&cap, None, Some(0));
        assert_eq!(d.limit_bytes, Some(21_474_836_480));
        assert_eq!(d.tier.as_deref(), Some("rostered"));
        assert_eq!(d.retry_after_at, Some(60_000));
        assert_eq!(d.next_retry_at, Some(61_000));
        // Automatic retries used up: nothing scheduled, the rest stays.
        let exhausted = QueueEntry {
            next_retry_at: None,
            ..cap.clone()
        };
        let e = detail_for(&exhausted, Some(&d), None);
        assert_eq!(e.next_retry_at, None);
        assert_eq!(e.limit_bytes, Some(21_474_836_480));
        // Additive on the wire: an older payload without the new fields still decodes.
        let old: UploadDetail = serde_json::from_value(serde_json::json!({
            "clip_id": id,
            "waiting_for_capacity": false,
            "retryable": true,
        }))
        .unwrap();
        assert_eq!(
            old,
            UploadDetail {
                retryable: true,
                ..UploadDetail::idle(id)
            }
        );
    }

    fn jpeg(header: &[u8], len: usize) -> Vec<u8> {
        let mut v = header.to_vec();
        v.resize(len, 0);
        v
    }

    #[test]
    fn thumbnails_must_be_small_jpegs() {
        const JFIF: &[u8] = b"\xFF\xD8\xFF\xE0\x00\x10JFIF\x00";
        const EXIF: &[u8] = b"\xFF\xD8\xFF\xE1\x00\x10Exif\x00\x00";
        assert!(check_thumbnail(&jpeg(JFIF, MIN_THUMBNAIL_BYTES)).is_ok());
        assert!(check_thumbnail(&jpeg(EXIF, 4096)).is_ok());
        assert!(check_thumbnail(&jpeg(JFIF, MAX_THUMBNAIL_BYTES)).is_ok());
        // F-47: too small for the backend, even with a valid header.
        assert!(check_thumbnail(&jpeg(JFIF, MIN_THUMBNAIL_BYTES - 1)).is_err());
        assert!(check_thumbnail(&[0xFF, 0xD8, 0xFF, 0xE0]).is_err());
        assert!(check_thumbnail(&[]).is_err());
        // A bare SOI, another APPn segment or another format.
        assert!(check_thumbnail(&jpeg(b"\xFF\xD8\xFF\xDB", 1024)).is_err());
        assert!(check_thumbnail(&jpeg(b"\xFF\xD8\xFF\xE0\x00\x10JFXX\x00", 1024)).is_err());
        assert!(check_thumbnail(&jpeg(b"\x89PNG\r\n\x1a\n", 1024)).is_err());
        assert!(check_thumbnail(&jpeg(JFIF, MAX_THUMBNAIL_BYTES + 1)).is_err());
    }

    // ------------------------------------------------------------------ SEC-302 / SEC-303

    #[tokio::test]
    async fn sec_302_startup_holds_uploads_of_anyone_but_the_confirmed_account() {
        let db = LocalDb::open_in_memory().unwrap();
        let plain = LocalDbStateStore::new(db.clone());
        let own = item(clip("own", 1));
        let mut other = item(clip("other", 2));
        other.status = UploadStatus::Failed {
            error: "backend: unauthorized".into(),
            retryable: false,
        };
        let legacy = item(clip("legacy", 3));
        let mut user_paused = item(clip("paused", 4));
        user_paused.status = UploadStatus::Paused;
        for i in [&own, &other, &legacy, &user_paused] {
            plain.save(i).await.unwrap();
        }
        let owned = |owner: &str| UploadLocal {
            owner: Some(owner.into()),
            ..UploadLocal::default()
        };
        db.set_json(&local_key(own.clip.id), &owned("user-a"))
            .unwrap();
        db.set_json(&local_key(other.clip.id), &owned("user-b"))
            .unwrap();
        db.set_json(&local_key(user_paused.clip.id), &owned("user-b"))
            .unwrap();

        let status = |items: &[UploadItem], id: ClipId| {
            items
                .iter()
                .find(|i| i.clip.id == id)
                .unwrap()
                .status
                .clone()
        };
        // Stored session confirmed as A: only A's upload may run.
        let loaded = LocalDbStateStore::with_gate(
            db.clone(),
            Some("user-a".into()),
            false,
            PreparingSet::default(),
        )
        .load_all()
        .await
        .unwrap();
        assert_eq!(status(&loaded, own.clip.id), UploadStatus::Queued);
        assert_eq!(status(&loaded, other.clip.id), UploadStatus::Paused);
        assert_eq!(status(&loaded, legacy.clip.id), UploadStatus::Paused);
        assert_eq!(status(&loaded, user_paused.clip.id), UploadStatus::Paused);
        assert!(read_local(&db, other.clip.id).held);
        assert!(read_local(&db, legacy.clip.id).held);
        assert!(
            !read_local(&db, user_paused.clip.id).held,
            "paused by the player"
        );

        // Nobody confirmed (signed out, or a sign-in was under way): nothing runs.
        let loaded = LocalDbStateStore::with_gate(db.clone(), None, false, PreparingSet::default())
            .load_all()
            .await
            .unwrap();
        assert_eq!(status(&loaded, own.clip.id), UploadStatus::Paused);

        // SEC-303: prepared with voice, and voice uploads are off now.
        let db = LocalDb::open_in_memory().unwrap();
        LocalDbStateStore::new(db.clone()).save(&own).await.unwrap();
        db.set_json(
            &local_key(own.clip.id),
            &UploadLocal {
                voice_opt_in: true,
                ..owned("user-a")
            },
        )
        .unwrap();
        let loaded = LocalDbStateStore::with_gate(
            db.clone(),
            Some("user-a".into()),
            false,
            PreparingSet::default(),
        )
        .load_all()
        .await
        .unwrap();
        assert_eq!(status(&loaded, own.clip.id), UploadStatus::Paused);
        let loaded =
            LocalDbStateStore::with_gate(db, Some("user-a".into()), true, PreparingSet::default())
                .load_all()
                .await
                .unwrap();
        assert_eq!(status(&loaded, own.clip.id), UploadStatus::Queued);
    }

    /// Fake upload API: registers on behalf of whoever the test says is signed in on the
    /// server, after asking the app's token gate for a token like the real backend does, and
    /// stops there (registration is where an upload lands in an account).
    struct RecordingBackend {
        tokens: UploaderTokens,
        signed_in_as: Mutex<String>,
        registered: Mutex<Vec<(ClipId, String, Vec<AudioTrackInfo>)>>,
        parts: std::sync::atomic::AtomicU32,
        /// The server already has the content: the upload ends as uploaded at registration.
        duplicate: AtomicBool,
    }

    #[async_trait]
    impl BackendClient for RecordingBackend {
        async fn register_clip(
            &self,
            r: &csl_contracts::api::RegisterClipRequest,
        ) -> Result<csl_uploader::RegisterOutcome, csl_uploader::BackendError> {
            use csl_uploader::TokenProvider;
            self.tokens.access_token().await?;
            let who = self.signed_in_as.lock().unwrap().clone();
            self.registered
                .lock()
                .unwrap()
                .push((r.id, who, r.audio_tracks.clone()));
            if self.duplicate.load(Ordering::SeqCst) {
                return Ok(csl_uploader::RegisterOutcome::Duplicate { existing: None });
            }
            Err(csl_uploader::BackendError::Decode(
                "test backend stops after registration".into(),
            ))
        }
        async fn create_upload(
            &self,
            _: ClipId,
            _: &csl_contracts::api::CreateUploadRequest,
        ) -> Result<csl_contracts::api::CreateUploadResponse, csl_uploader::BackendError> {
            Err(csl_uploader::BackendError::Decode("unused".into()))
        }
        async fn presign_parts(
            &self,
            _: UploadId,
            _: &[u32],
        ) -> Result<Vec<csl_contracts::api::PresignedPart>, csl_uploader::BackendError> {
            self.parts.fetch_add(1, Ordering::SeqCst);
            Err(csl_uploader::BackendError::Decode("unused".into()))
        }
        async fn complete_upload(
            &self,
            _: UploadId,
            _: &[CompletedPart],
        ) -> Result<ClipMetadata, csl_uploader::BackendError> {
            Err(csl_uploader::BackendError::Decode("unused".into()))
        }
        async fn abort_upload(&self, _: UploadId) -> Result<(), csl_uploader::BackendError> {
            Ok(())
        }
    }

    struct Harness {
        svc: Arc<UploadService>,
        backend: Arc<RecordingBackend>,
        auth: Arc<Auth>,
        library: Arc<Library>,
        _api: Arc<crate::auth::tests::FakeApi>,
    }

    impl Harness {
        async fn start(dir: &Path, file: FakeMedia, voice: bool) -> Self {
            let api = Arc::new(crate::auth::tests::FakeApi::default());
            let base = crate::auth::tests::serve(Arc::clone(&api)).await;
            let store = crate::token_store::MemoryStore::default();
            crate::token_store::TokenStore::save(&store, "family").unwrap();
            let auth = Auth::new(crate::auth::http_client().unwrap(), &base, Box::new(store));
            let library = Arc::new(Library::new(LocalDb::open_in_memory().unwrap()));
            let slot: Arc<Mutex<Option<Arc<RecordingBackend>>>> = Arc::default();
            let svc = UploadService::start_with(
                UploadDeps {
                    library: Arc::clone(&library),
                    sink: Arc::new(crate::hub::testing::RecordingSink::default()),
                    hub: Arc::new(StatusHub::new()),
                    media: Arc::new(file),
                    auth: Some(Arc::clone(&auth)),
                    data_dir: dir.to_path_buf(),
                },
                UploadSettings {
                    upload_voice_tracks: voice,
                    ..UploadSettings::default()
                },
                |auth, confirmed| {
                    let b = Arc::new(RecordingBackend {
                        tokens: UploaderTokens {
                            auth: Arc::clone(auth),
                            confirmed,
                        },
                        signed_in_as: Mutex::new(String::new()),
                        registered: Mutex::default(),
                        parts: Default::default(),
                        duplicate: AtomicBool::new(false),
                    });
                    *slot.lock().unwrap() = Some(Arc::clone(&b));
                    Ok(b as Arc<dyn BackendClient>)
                },
            )
            .await;
            let backend = slot.lock().unwrap().clone().unwrap();
            Self {
                svc,
                backend,
                auth,
                library,
                _api: api,
            }
        }

        /// The server now sees `user` signed in, and `GET /v1/me` confirmed it.
        async fn sign_in_as(&self, user: &str) {
            *self.backend.signed_in_as.lock().unwrap() = user.into();
            self.svc
                .account_confirmed(user.into(), self.auth.generation())
                .await;
        }

        fn registered(&self) -> Vec<(ClipId, String, Vec<AudioTrackInfo>)> {
            self.backend.registered.lock().unwrap().clone()
        }

        fn status(&self, id: ClipId) -> Option<UploadStatus> {
            self.svc
                .uploader
                .as_ref()
                .unwrap()
                .snapshot()
                .into_iter()
                .find(|e| e.clip_id == id)
                .map(|e| e.status)
        }

        /// A clip of `size` bytes in the library.
        fn clip(
            &self,
            dir: &Path,
            name: &str,
            size: usize,
            tracks: Vec<AudioTrackInfo>,
        ) -> ClipMetadata {
            let src = dir.join(format!("{name}.mp4"));
            std::fs::write(&src, vec![b'x'; size]).unwrap();
            let mut c = clip(name, 1);
            c.local_path = Some(src.display().to_string());
            c.size_bytes = size as u64;
            c.sha256 = Some("ab".repeat(32));
            c.audio_tracks = tracks;
            self.library.upsert(&c).unwrap();
            c
        }
    }

    async fn eventually(what: &str, mut f: impl FnMut() -> bool) {
        for _ in 0..250 {
            if f() {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        panic!("not reached: {what}");
    }

    fn is_failed(s: Option<UploadStatus>) -> bool {
        matches!(s, Some(UploadStatus::Failed { .. }))
    }

    /// SEC-302: queue as A, sign out, sign in as B: nothing uploads into B. A gets it back.
    #[tokio::test]
    async fn sec_302_queue_as_a_sign_out_sign_in_as_b_nothing_uploads() {
        let dir = tempfile::tempdir().unwrap();
        let h = Harness::start(
            dir.path(),
            media(vec![layout(Some(AudioRole::Mix), Some(GAME))]),
            false,
        )
        .await;
        h.sign_in_as("user-a").await;
        let c = h.clip(dir.path(), "a1", 3, vec![track(AudioRole::Mix)]);
        h.svc.upload(c.clone()).await.unwrap();
        eventually("registered as A", || h.registered().len() == 1).await;
        assert_eq!(h.registered()[0].1, "user-a");
        eventually("A's attempt ended", || is_failed(h.status(c.id))).await;

        // A signs out: the upload is held.
        h.svc.session_ended(true).await;
        assert_eq!(h.status(c.id), Some(UploadStatus::Paused));
        // While nobody is confirmed, the queue gets no token even if something ran.
        assert!(
            csl_uploader::TokenProvider::access_token(&h.backend.tokens)
                .await
                .is_err(),
            "token gate closed"
        );

        // B signs in on the same PC.
        h.sign_in_as("user-b").await;
        tokio::time::sleep(std::time::Duration::from_millis(400)).await;
        assert_eq!(h.registered().len(), 1, "nothing was registered into B");
        assert_eq!(h.status(c.id), Some(UploadStatus::Paused));
        let detail = h.svc.details().into_iter().find(|d| d.clip_id == c.id);
        assert_eq!(
            detail.and_then(|d| d.reason).as_deref(),
            Some(REASON_OTHER_ACCOUNT)
        );
        // B cannot resume it either.
        let err = h.svc.upload(c.clone()).await.unwrap_err();
        assert_eq!(err.code, ErrorCode::ValidationFailed);
        assert!(err.message.contains("another account"), "{err:?}");
        assert_eq!(h.registered().len(), 1);
        assert_eq!(h.backend.parts.load(Ordering::SeqCst), 0);

        // A signs in again: A's upload goes on, into A.
        h.svc.session_ended(true).await;
        h.sign_in_as("user-a").await;
        eventually("registered as A again", || h.registered().len() == 2).await;
        assert!(h.registered().iter().all(|(_, who, _)| who == "user-a"));
        h.svc.shutdown().await;
    }

    /// SEC-303: consent withdrawn after queueing reaches the queued item. Enqueue with voice
    /// on, pause, turn voice off, resume: what is sent is the copy without voice. An item that
    /// would run on its own is prepared again at once.
    #[tokio::test]
    async fn sec_303_turning_voice_off_reaches_queued_uploads() {
        let dir = tempfile::tempdir().unwrap();
        let file = media(vec![
            layout(Some(AudioRole::Mix), Some(GAME)),
            layout(Some(AudioRole::Voice), Some(VOICE)),
        ]);
        let h = Harness::start(dir.path(), file, true).await;
        h.sign_in_as("user-a").await;
        let has_voice = |tracks: &[AudioTrackInfo]| {
            tracks
                .iter()
                .any(|t| matches!(t.role, AudioRole::Voice | AudioRole::Microphone))
        };
        let voice_tracks = vec![track(AudioRole::Mix), track(AudioRole::Voice)];

        // 1. Queued with voice on (opted in), then paused.
        let c1 = h.clip(dir.path(), "c1", 7, voice_tracks.clone());
        h.svc.upload(c1.clone()).await.unwrap();
        eventually("c1 registered", || h.registered().len() == 1).await;
        assert!(has_voice(&h.registered()[0].2), "opted in: voice included");
        eventually("c1 attempt ended", || is_failed(h.status(c1.id))).await;
        h.svc.pause(c1.id).await.unwrap();
        assert_eq!(h.status(c1.id), Some(UploadStatus::Paused));

        // Voice uploads off, then resume: the SEC-201 gate runs again.
        h.svc.apply_settings(&UploadSettings::default());
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        assert_eq!(h.registered().len(), 1, "a paused upload stays paused");
        h.svc.upload(c1.clone()).await.unwrap();
        eventually("c1 registered again", || h.registered().len() == 2).await;
        let (id, _, tracks) = h.registered()[1].clone();
        assert_eq!(id, c1.id);
        assert!(!has_voice(&tracks), "{tracks:?}");
        assert!(!h.svc.local(c1.id).voice_opt_in);
        // SEC-315: the cancel inside the re-preparation does not cost the new entry its owner.
        assert_eq!(h.svc.local(c1.id).owner.as_deref(), Some("user-a"));

        // 2. An upload that would retry on its own is prepared again at once.
        h.svc.apply_settings(&UploadSettings {
            upload_voice_tracks: true,
            ..UploadSettings::default()
        });
        let c2 = h.clip(dir.path(), "c2", 7, voice_tracks);
        h.svc.upload(c2.clone()).await.unwrap();
        eventually("c2 registered", || h.registered().len() == 3).await;
        assert!(has_voice(&h.registered()[2].2));
        eventually("c2 attempt ended", || is_failed(h.status(c2.id))).await;
        h.svc.apply_settings(&UploadSettings::default());
        eventually("c2 registered again", || h.registered().len() == 4).await;
        let (id, _, tracks) = h.registered()[3].clone();
        assert_eq!(id, c2.id);
        assert!(!has_voice(&tracks), "{tracks:?}");

        // Nothing with voice was sent after consent was withdrawn, and no part at all.
        assert_eq!(
            h.registered()
                .iter()
                .filter(|(_, _, t)| has_voice(t))
                .count(),
            2
        );
        assert_eq!(h.backend.parts.load(Ordering::SeqCst), 0);
        h.svc.shutdown().await;
    }

    // ------------------------------------------------------------------ SEC-315

    fn stored_local(h: &Harness, id: ClipId) -> Option<UploadLocal> {
        h.library.db().get_json(&local_key(id)).unwrap()
    }

    fn note(h: &Harness, id: ClipId) -> Option<String> {
        h.svc
            .details()
            .into_iter()
            .find(|d| d.clip_id == id)
            .and_then(|d| d.reason)
    }

    /// SEC-315 (a): an upload queued by an older build (no owner record) is never adopted by
    /// Resume. Only `adopt` with the signed-in account's id gives it an owner, and only then
    /// does it upload, into that account.
    #[tokio::test]
    async fn sec_315_upload_of_an_older_build_needs_the_players_confirmation() {
        let dir = tempfile::tempdir().unwrap();
        let h = Harness::start(
            dir.path(),
            media(vec![layout(Some(AudioRole::Mix), Some(GAME))]),
            false,
        )
        .await;
        h.sign_in_as("user-a").await;
        let c = h.clip(dir.path(), "legacy", 3, vec![track(AudioRole::Mix)]);
        h.svc.upload(c.clone()).await.unwrap();
        eventually("registered as A", || h.registered().len() == 1).await;
        eventually("attempt ended", || is_failed(h.status(c.id))).await;
        h.svc.session_ended(true).await;
        // As an older build left it: queued, without an owner record.
        h.library.db().delete_setting(&local_key(c.id)).unwrap();

        // B signs in on the same PC: the upload stays held and says why.
        h.sign_in_as("user-b").await;
        assert_eq!(h.status(c.id), Some(UploadStatus::Paused));
        assert_eq!(note(&h, c.id).as_deref(), Some(REASON_OWNER_UNKNOWN));

        // Resume / Retry alone does not adopt it.
        let err = h.svc.upload(c.clone()).await.unwrap_err();
        assert_eq!(err.code, ErrorCode::ValidationFailed);
        assert!(
            err.message.contains("before accounts were tracked"),
            "{err:?}"
        );
        assert_eq!(h.svc.local(c.id).owner, None);

        // A confirmation that named another account (A, signed out since) is refused.
        let err = h.svc.adopt(c.clone(), "user-a").await.unwrap_err();
        assert_eq!(err.code, ErrorCode::ValidationFailed);
        assert!(err.message.contains("account changed"), "{err:?}");
        assert_eq!(h.svc.local(c.id).owner, None);
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        assert_eq!(
            h.registered().len(),
            1,
            "nothing uploaded without a confirmation"
        );
        assert_eq!(h.status(c.id), Some(UploadStatus::Paused));

        // B confirms: it uploads into B, and the record names B from now on.
        h.svc.adopt(c.clone(), "user-b").await.unwrap();
        assert_eq!(h.svc.local(c.id).owner.as_deref(), Some("user-b"));
        eventually("registered as B", || h.registered().len() == 2).await;
        assert_eq!(h.registered()[1].1, "user-b");
        assert_eq!(note(&h, c.id), None);

        // Owned by B now: A cannot adopt it, by Resume or by confirming.
        eventually("B's attempt ended", || is_failed(h.status(c.id))).await;
        h.svc.session_ended(true).await;
        h.sign_in_as("user-a").await;
        assert_eq!(note(&h, c.id).as_deref(), Some(REASON_OTHER_ACCOUNT));
        let err = h.svc.adopt(c.clone(), "user-a").await.unwrap_err();
        assert!(err.message.contains("another account"), "{err:?}");
        assert_eq!(h.svc.local(c.id).owner.as_deref(), Some("user-b"));

        // Nothing queued: nothing to adopt.
        let other = h.clip(dir.path(), "not-queued", 3, vec![track(AudioRole::Mix)]);
        let err = h.svc.adopt(other, "user-a").await.unwrap_err();
        assert_eq!(err.code, ErrorCode::NotFound);
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        assert_eq!(h.registered().len(), 2);
        assert_eq!(h.backend.parts.load(Ordering::SeqCst), 0);
        h.svc.shutdown().await;
    }

    /// SEC-315 (b): the owner record lives only while the upload is queued. It goes when the
    /// player cancels the upload, when the upload finishes, and when the account is deleted.
    #[tokio::test]
    async fn sec_315_owner_record_ends_with_the_upload() {
        let dir = tempfile::tempdir().unwrap();
        let h = Harness::start(
            dir.path(),
            media(vec![layout(Some(AudioRole::Mix), Some(GAME))]),
            false,
        )
        .await;
        let tracks = || vec![track(AudioRole::Mix)];

        // Cancelled by the player.
        h.sign_in_as("user-a").await;
        let cancelled = h.clip(dir.path(), "cancelled", 3, tracks());
        h.svc.upload(cancelled.clone()).await.unwrap();
        eventually("registered", || h.registered().len() == 1).await;
        eventually("attempt ended", || is_failed(h.status(cancelled.id))).await;
        assert_eq!(
            stored_local(&h, cancelled.id)
                .and_then(|l| l.owner)
                .as_deref(),
            Some("user-a")
        );
        h.svc.cancel(cancelled.id).await.unwrap();
        assert_eq!(h.status(cancelled.id), None);
        assert_eq!(
            stored_local(&h, cancelled.id),
            None,
            "cancelled: record gone"
        );

        // Finished (the server already had it: uploaded at registration).
        h.backend.duplicate.store(true, Ordering::SeqCst);
        let finished = h.clip(dir.path(), "finished", 3, tracks());
        h.svc.upload(finished.clone()).await.unwrap();
        eventually("finished", || {
            h.status(finished.id).is_none()
                && matches!(
                    h.library.get(finished.id).unwrap().map(|c| c.upload),
                    Some(UploadStatus::Uploaded { .. })
                )
        })
        .await;
        assert_eq!(stored_local(&h, finished.id), None, "uploaded: record gone");
        h.backend.duplicate.store(false, Ordering::SeqCst);

        // Account deleted: its uploads and their records go; another account's stay.
        h.svc.session_ended(true).await;
        h.sign_in_as("user-b").await;
        let of_b = h.clip(dir.path(), "of-b", 3, tracks());
        h.svc.upload(of_b.clone()).await.unwrap();
        eventually("B's registered", || h.registered().len() == 3).await;
        eventually("B's attempt ended", || is_failed(h.status(of_b.id))).await;
        h.svc.session_ended(true).await;
        h.sign_in_as("user-a").await;
        let of_a = h.clip(dir.path(), "of-a", 3, tracks());
        h.svc.upload(of_a.clone()).await.unwrap();
        eventually("A's registered", || h.registered().len() == 4).await;
        eventually("A's attempt ended", || is_failed(h.status(of_a.id))).await;
        h.svc.account_deleted(Some("user-a".into())).await;
        assert_eq!(h.status(of_a.id), None);
        assert_eq!(
            stored_local(&h, of_a.id),
            None,
            "account deleted: record gone"
        );
        assert_eq!(h.status(of_b.id), Some(UploadStatus::Paused));
        let kept = stored_local(&h, of_b.id).unwrap();
        assert_eq!(kept.owner.as_deref(), Some("user-b"));
        assert!(kept.held);
        h.svc.shutdown().await;
    }

    /// SEC-315 (b), at start-up: records of uploads that ended (a finished row; and, once,
    /// what older builds left behind for clips that are not queued) are removed; queued
    /// uploads keep theirs.
    #[tokio::test]
    async fn sec_315_startup_forgets_records_of_uploads_that_ended() {
        let db = LocalDb::open_in_memory().unwrap();
        let store = LocalDbStateStore::new(db.clone());
        let queued = item(clip("queued", 1));
        let mut done = item(clip("done", 2));
        done.status = UploadStatus::Uploaded { uploaded_at: 5 };
        let old = clip("uploaded by an older build", 3);
        for c in [&queued.clip, &done.clip, &old] {
            db.upsert_clip(c).unwrap();
        }
        store.save(&queued).await.unwrap();
        store.save(&done).await.unwrap();
        let owned = UploadLocal {
            owner: Some("user-a".into()),
            voice_opt_in: true,
            ..UploadLocal::default()
        };
        for c in [&queued.clip, &done.clip, &old] {
            db.set_json(&local_key(c.id), &owned).unwrap();
        }

        let loaded = LocalDbStateStore::with_gate(
            db.clone(),
            Some("user-a".into()),
            true,
            PreparingSet::default(),
        )
        .load_all()
        .await
        .unwrap();
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].clip.id, queued.clip.id);
        // The uploader gets the owner too (`auth_restored_for`).
        assert_eq!(loaded[0].owner.as_deref(), Some("user-a"));
        assert_eq!(
            read_local(&db, queued.clip.id).owner.as_deref(),
            Some("user-a")
        );
        assert_eq!(
            db.get_json::<UploadLocal>(&local_key(done.clip.id))
                .unwrap(),
            None
        );
        assert_eq!(
            db.get_json::<UploadLocal>(&local_key(old.id)).unwrap(),
            None
        );

        // The queue forgetting an entry removes its record too, unless a new copy of the same
        // clip is being prepared (that record already belongs to the new entry).
        let preparing = PreparingSet::default();
        let store = LocalDbStateStore::with_gate(db.clone(), None, true, Arc::clone(&preparing));
        preparing.lock().unwrap().insert(queued.clip.id);
        store.remove(queued.clip.id).await.unwrap();
        assert!(
            db.get_json::<UploadLocal>(&local_key(queued.clip.id))
                .unwrap()
                .is_some()
        );
        store.save(&queued).await.unwrap();
        preparing.lock().unwrap().clear();
        store.remove(queued.clip.id).await.unwrap();
        assert_eq!(
            db.get_json::<UploadLocal>(&local_key(queued.clip.id))
                .unwrap(),
            None
        );
    }
}
