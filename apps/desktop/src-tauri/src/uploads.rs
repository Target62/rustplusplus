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

use crate::auth::{Auth, UploaderTokens};
use crate::contracts_ext::{CommandError, MAX_THUMBNAIL_BYTES};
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
    BandwidthLimiter, ReqwestBackend, StateError, UploadEvent, UploadItem, UploadSession,
    UploadStateStore, Uploader, UploaderConfig,
};
use serde::{Deserialize, Serialize};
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
        let uploader = self.uploader()?;
        let auth = self
            .deps
            .auth
            .as_ref()
            .ok_or_else(|| CommandError::not_integrated("Cloud uploads"))?;
        if !auth.is_signed_in() {
            return Err(CommandError::not_signed_in());
        }
        if let Some(entry) = uploader
            .snapshot()
            .into_iter()
            .find(|e| e.clip_id == clip.id)
        {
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

    async fn on_event(self: &Arc<Self>, ev: UploadEvent) {
        let lib = &self.deps.library;
        let sink = &self.deps.sink;
        match ev {
            UploadEvent::Status { clip_id, status } => {
                let terminal = matches!(
                    status,
                    UploadStatus::NotUploaded | UploadStatus::Uploaded { .. }
                );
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
                self.refresh_counts();
            }
            UploadEvent::Progress(p) => sink.upload_progress(&p),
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
    fn thumbnails_must_be_small_jpegs() {
        assert!(check_thumbnail(&[0xFF, 0xD8, 0xFF, 0xE0]).is_ok());
        assert!(check_thumbnail(b"\x89PNG").is_err());
        assert!(check_thumbnail(&[]).is_err());
        let mut big = vec![0u8; MAX_THUMBNAIL_BYTES + 1];
        big[..3].copy_from_slice(&[0xFF, 0xD8, 0xFF]);
        assert!(check_thumbnail(&big).is_err());
    }
}
