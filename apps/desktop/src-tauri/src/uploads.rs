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

use crate::auth::{Auth, UploaderTokens};
use crate::contracts_ext::{
    CommandError, ErrorCode, MAX_THUMBNAIL_BYTES, REASON_QUARANTINED, UploadDetail,
};
use crate::hub::{StatusHub, UiSink, notice};
use crate::library::Library;
use crate::media::{MediaTools, PRIVATE_ROLES};
use async_trait::async_trait;
use csl_contracts::api::CompletedPart;
use csl_contracts::clip::{ClipMetadata, UploadStatus};
use csl_contracts::desktop::NoticeLevel;
use csl_contracts::ids::{ClipId, UploadId};
use csl_contracts::settings::UploadSettings;
use csl_contracts::time::UnixMillis;
use csl_localdb::{LocalDb, UploadQueueState};
use csl_uploader::{
    ApiReason, BandwidthLimiter, QueueEntry, ReqwestBackend, StateError, UploadEvent, UploadItem,
    UploadSession, UploadStateStore, Uploader, UploaderConfig,
};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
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

/// [`UploadStateStore`] over the `csl-localdb` upload queue.
#[derive(Clone)]
pub struct LocalDbStateStore {
    db: LocalDb,
}

impl LocalDbStateStore {
    pub fn new(db: LocalDb) -> Self {
        Self { db }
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

fn load_blocking(db: &LocalDb) -> Result<Vec<UploadItem>, StateError> {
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
            // Finished, or nothing to resume from: forget it.
            remove_blocking(db, id)?;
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
        });
    }
    Ok(out)
}

fn remove_blocking(db: &LocalDb, id: ClipId) -> Result<(), StateError> {
    db.remove_upload(id).map_err(io)?;
    db.delete_setting(&item_key(id)).map_err(io)?;
    Ok(())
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
        blocking(move || load_blocking(&db)).await
    }
    async fn save(&self, item: &UploadItem) -> Result<(), StateError> {
        let db = self.db.clone();
        let item = item.clone();
        blocking(move || save_blocking(&db, &item)).await
    }
    async fn remove(&self, clip_id: ClipId) -> Result<(), StateError> {
        let db = self.db.clone();
        blocking(move || remove_blocking(&db, clip_id)).await
    }
}

/// The copy of `clip` that may leave the PC (ADR-0013). `Ok(None)`: upload the original.
pub fn private_tracks(clip: &ClipMetadata) -> bool {
    clip.audio_tracks
        .iter()
        .any(|t| PRIVATE_ROLES.contains(&t.role))
}

/// Remove Voice/Mic tracks into `staging` when needed. Blocking.
pub fn prepare_for_upload(
    clip: &ClipMetadata,
    upload_voice_tracks: bool,
    media: &dyn MediaTools,
    staging_dir: &Path,
) -> Result<ClipMetadata, CommandError> {
    if upload_voice_tracks || !private_tracks(clip) {
        return Ok(clip.clone());
    }
    let src = clip
        .local_path
        .as_deref()
        .map(PathBuf::from)
        .ok_or_else(|| CommandError::not_found("The clip file"))?;
    std::fs::create_dir_all(staging_dir)
        .map_err(|e| CommandError::io("Could not prepare the upload", &e))?;
    let dst = staging_dir.join(format!("{}.mp4", clip.id));
    let out = media.remux_without_roles(&src, &dst, &PRIVATE_ROLES)?;
    // Fail closed: never upload a file that still carries a private track.
    if out.audio_roles.iter().any(|r| PRIVATE_ROLES.contains(r)) {
        let _ = std::fs::remove_file(&dst);
        return Err(CommandError::internal(
            "Voice tracks could not be removed from this clip, so it was not uploaded.",
        ));
    }
    let mut copy = clip.clone();
    copy.audio_tracks
        .retain(|t| !PRIVATE_ROLES.contains(&t.role));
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

/// Is this a JPEG we are willing to upload?
pub fn check_thumbnail(bytes: &[u8]) -> Result<(), CommandError> {
    if bytes.is_empty() || bytes.len() > MAX_THUMBNAIL_BYTES {
        return Err(CommandError::invalid(
            "jpeg_base64",
            format!(
                "Thumbnails must be between 1 byte and {} KiB.",
                MAX_THUMBNAIL_BYTES / 1024
            ),
        ));
    }
    if !bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return Err(CommandError::invalid("jpeg_base64", "Not a JPEG image."));
    }
    Ok(())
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

pub struct UploadService {
    deps: UploadDeps,
    uploader: Option<Uploader>,
    settings: Mutex<UploadSettings>,
    match_live: AtomicBool,
    /// Last [`UploadDetail`] pushed per clip (only non-idle ones are kept).
    details: Mutex<HashMap<ClipId, UploadDetail>>,
}

impl UploadService {
    /// Start the queue (resuming persisted uploads) and the event pump.
    pub async fn start(deps: UploadDeps, settings: UploadSettings) -> Arc<Self> {
        let mut rx = None;
        let uploader = match &deps.auth {
            None => None,
            Some(auth) => {
                let tokens = Arc::new(UploaderTokens(Arc::clone(auth)));
                let started = match ReqwestBackend::new(auth.base_url(), tokens) {
                    Ok(backend) => {
                        let store = Arc::new(LocalDbStateStore::new(deps.library.db().clone()));
                        Uploader::start(
                            UploaderConfig::default(),
                            Arc::new(backend),
                            store,
                            BandwidthLimiter::unlimited(),
                        )
                        .await
                        .map_err(|e| e.to_string())
                    }
                    Err(e) => Err(e.to_string()),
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

    pub fn apply_settings(&self, s: &UploadSettings) {
        *self.settings.lock().unwrap_or_else(|p| p.into_inner()) = s.clone();
        if let Some(u) = &self.uploader {
            u.apply_settings(s, self.match_live.load(Ordering::SeqCst));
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
    pub async fn upload(&self, clip: ClipMetadata) -> Result<(), CommandError> {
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
            match entry.status {
                UploadStatus::Paused => uploader.resume(clip.id).await,
                UploadStatus::Failed { .. } => uploader.retry(clip.id).await,
                _ => {}
            }
            return Ok(());
        }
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
        uploader
            .enqueue(prepared)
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
        let mut cache = self.lock_details();
        for e in &snapshot {
            let next = detail_for(e, cache.get(&e.clip_id), None);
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

    /// Re-read the queue entry of `id` and push its [`UploadDetail`] if it changed.
    /// `failed_at`: the entry just failed (fresh `Retry-After`).
    fn sync_detail(&self, id: ClipId, failed_at: Option<UnixMillis>) {
        let Some(u) = &self.uploader else { return };
        let entry = u.snapshot().into_iter().find(|e| e.clip_id == id);
        let next = {
            let mut cache = self.lock_details();
            let prev = cache.get(&id).cloned();
            let next = match &entry {
                Some(e) => detail_for(e, prev.as_ref(), failed_at),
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
                    self.remove_staging(clip_id);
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
    use csl_contracts::clip::{AudioCodec, AudioRole, AudioTrackInfo};

    fn track(role: AudioRole) -> AudioTrackInfo {
        AudioTrackInfo {
            index: 0,
            role,
            codec: AudioCodec::Aac,
            sample_rate: 48_000,
            channels: 2,
            bitrate_kbps: 160,
            sources: Some(vec![role]),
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

    struct FakeMedia;
    impl MediaTools for FakeMedia {
        fn list_encoders(&self) -> Result<Vec<crate::contracts_ext::EncoderInfo>, CommandError> {
            Ok(vec![])
        }
        fn list_audio_devices(
            &self,
        ) -> Result<Vec<crate::contracts_ext::AudioDeviceInfo>, CommandError> {
            Ok(vec![])
        }
        fn remux_without_roles(
            &self,
            src: &Path,
            dst: &Path,
            drop: &[AudioRole],
        ) -> Result<Remuxed, CommandError> {
            assert_eq!(drop, PRIVATE_ROLES);
            std::fs::copy(src, dst).unwrap();
            Ok(Remuxed {
                size_bytes: 7,
                audio_roles: vec![AudioRole::Mix],
            })
        }
    }

    #[test]
    fn voice_tracks_are_stripped_unless_opted_in() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("c.mp4");
        std::fs::write(&src, b"mp4").unwrap();
        let mut c = clip("v", 1);
        c.local_path = Some(src.display().to_string());
        c.sha256 = Some("x".into());
        c.audio_tracks = vec![
            track(AudioRole::Mix),
            track(AudioRole::Voice),
            track(AudioRole::Microphone),
        ];
        let staging = dir.path().join("staging");

        let same = prepare_for_upload(&c, true, &FakeMedia, &staging).unwrap();
        assert_eq!(same, c);

        let out = prepare_for_upload(&c, false, &FakeMedia, &staging).unwrap();
        assert_eq!(out.audio_tracks, vec![track(AudioRole::Mix)]);
        assert_eq!(out.size_bytes, 7);
        assert_eq!(out.sha256, None);
        assert!(
            out.local_path
                .unwrap()
                .starts_with(&*staging.display().to_string())
        );

        // No private tracks: nothing to do.
        c.audio_tracks = vec![track(AudioRole::Game)];
        assert_eq!(
            prepare_for_upload(&c, false, &FakeMedia, &staging).unwrap(),
            c
        );

        // Fail closed when the file cannot be remuxed (not an MP4 written by our muxer).
        c.audio_tracks = vec![track(AudioRole::Voice)];
        let err = prepare_for_upload(&c, false, &crate::media::NativeMedia, &staging).unwrap_err();
        assert_eq!(err.code, crate::contracts_ext::ErrorCode::Internal);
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
            }),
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
    fn thumbnails_must_be_small_jpegs() {
        assert!(check_thumbnail(&[0xFF, 0xD8, 0xFF, 0xE0]).is_ok());
        assert!(check_thumbnail(b"\x89PNG").is_err());
        assert!(check_thumbnail(&[]).is_err());
        let mut big = vec![0u8; MAX_THUMBNAIL_BYTES + 1];
        big[..3].copy_from_slice(&[0xFF, 0xD8, 0xFF]);
        assert!(check_thumbnail(&big).is_err());
    }
}
