//! The upload queue and its worker.
//!
//! One clip is uploaded at a time (FIFO); within a clip, 2-4 parts are PUT concurrently. All state
//! needed to resume (registration, multipart session, completed part ETags, hash) is persisted
//! through [`UploadStateStore`] after every step, so a crash or restart continues where it left
//! off without re-sending completed parts.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use csl_contracts::api::{CompletedPart, CreateUploadRequest, PresignedPart, RegisterClipRequest};
use csl_contracts::clip::{ClipMetadata, UploadStatus};
use csl_contracts::desktop::UploadProgress;
use csl_contracts::ids::ClipId;
use csl_contracts::settings::UploadSettings;
use csl_contracts::time::UnixMillis;
use serde::{Deserialize, Serialize};
use tokio::sync::{Notify, mpsc};
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};

use crate::backend::{BackendClient, RegisterOutcome};
use crate::config::UploaderConfig;
use crate::error::{ApiReason, BackendError, UploadError, is_auth_failure_text};
use crate::limiter::BandwidthLimiter;
use crate::state::{UploadItem, UploadSession, UploadStateStore};
use crate::transfer::{PartRequest, PutOutcome, put_part, sha256_file};

/// Notifications for the desktop core (forwarded to the UI as `app://upload-progress` etc.).
#[derive(Debug, Clone, PartialEq)]
pub enum UploadEvent {
    /// Status of a clip's upload changed.
    Status {
        clip_id: ClipId,
        status: UploadStatus,
    },
    /// Periodic progress while uploading.
    Progress(UploadProgress),
    /// Upload finished and the backend confirmed the clip.
    Completed { clip: Box<ClipMetadata> },
    /// The backend already has this content (409 on register); nothing was uploaded. The local
    /// clip should be linked to `existing_clip_id` when known.
    Duplicate {
        clip_id: ClipId,
        existing_clip_id: Option<ClipId>,
    },
}

/// Why the last run of an upload failed (the typed counterpart of the `error` text of
/// `UploadStatus::Failed`). Cleared when the item is queued again.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct UploadFailure {
    /// The API error body's `reason` (e.g. `not_mp4`, `quarantined`, `quota_exceeded`).
    pub reason: Option<ApiReason>,
    /// HTTP status of the failing backend call, if it was a backend answer.
    pub http_status: Option<u16>,
    /// `Retry-After` the server sent with it.
    pub retry_after: Option<Duration>,
    pub retryable: bool,
    /// `limit_bytes` of a `quota_exceeded` / `daily_upload_cap` answer: the tier's stored-bytes
    /// quota or per-24 h byte cap.
    #[serde(default)]
    pub limit_bytes: Option<u64>,
    /// `tier` of a `quota_exceeded` / `daily_upload_cap` answer (e.g. `player`, `unverified`).
    #[serde(default)]
    pub tier: Option<String>,
    /// The upload failed because the account was not authenticated (401 after a token refresh,
    /// or no token available). [`Uploader::auth_restored`] re-queues such items.
    #[serde(default)]
    pub auth_failed: bool,
}

/// One row of [`Uploader::snapshot`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QueueEntry {
    pub clip_id: ClipId,
    pub status: UploadStatus,
    /// The item is queued but the server is at upload capacity (429 `upload_capacity`); it is
    /// waiting (`Retry-After`) and retries without consuming attempts.
    pub waiting_for_capacity: bool,
    /// Typed details of the last failure while `status` is `Failed`.
    pub failure: Option<UploadFailure>,
    /// When the next attempt is due (Unix ms): while `waiting_for_capacity`, the end of the
    /// current wait; for a failed item with a scheduled automatic retry (including the
    /// `Retry-After` of a `daily_upload_cap`), that retry. `None` when nothing is scheduled.
    #[serde(default)]
    pub next_retry_at: Option<UnixMillis>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Intent {
    Pause,
    Cancel,
}

struct Entry {
    item: UploadItem,
    run: Option<CancellationToken>,
    sent: Option<Arc<AtomicU64>>,
    intent: Option<Intent>,
    retry_at: Option<Instant>,
    auto_retries: u32,
    waiting_for_capacity: bool,
    failure: Option<UploadFailure>,
    /// Wall-clock counterpart of `retry_at` / the capacity wait, for [`QueueEntry`].
    next_retry_ms: Option<UnixMillis>,
    /// [`Uploader::auth_restored`] already re-queued this item since it last made progress.
    auth_requeued: bool,
}

#[derive(Default)]
struct State {
    entries: HashMap<ClipId, Entry>,
    order: Vec<ClipId>,
}

enum Outcome {
    Done(Box<ClipMetadata>),
    Duplicate(Option<ClipId>),
}

struct Inner {
    cfg: UploaderConfig,
    backend: Arc<dyn BackendClient>,
    store: Arc<dyn UploadStateStore>,
    http: reqwest::Client,
    limiter: BandwidthLimiter,
    events: mpsc::Sender<UploadEvent>,
    state: Mutex<State>,
    wake: Notify,
    shutdown: CancellationToken,
}

/// Handle to the upload queue. Cheap to share via `Arc`; dropping it does not stop the worker,
/// call [`Uploader::shutdown`].
pub struct Uploader {
    inner: Arc<Inner>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

pub(crate) fn now_ms() -> UnixMillis {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

impl Uploader {
    /// Load persisted items and start the worker. Items that were uploading or had failed with a
    /// retryable error resume as queued; paused and permanently failed items keep their status.
    pub async fn start(
        cfg: UploaderConfig,
        backend: Arc<dyn BackendClient>,
        store: Arc<dyn UploadStateStore>,
        limiter: BandwidthLimiter,
    ) -> Result<(Self, mpsc::Receiver<UploadEvent>), UploadError> {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(15))
            // SEC-211: a presigned URL is never followed to another place.
            .redirect(reqwest::redirect::Policy::none())
            .user_agent(concat!("csl-uploader/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|e| UploadError::Fatal(format!("cannot build HTTP client: {e}")))?;
        Self::start_with_client(cfg, backend, store, limiter, http).await
    }

    /// Like [`Self::start`] with a caller-supplied HTTP client for the part PUTs. The client
    /// must not follow redirects (`redirect::Policy::none()`, SEC-211).
    pub async fn start_with_client(
        cfg: UploaderConfig,
        backend: Arc<dyn BackendClient>,
        store: Arc<dyn UploadStateStore>,
        limiter: BandwidthLimiter,
        http: reqwest::Client,
    ) -> Result<(Self, mpsc::Receiver<UploadEvent>), UploadError> {
        let (tx, rx) = mpsc::channel(cfg.event_buffer.max(16));
        let mut state = State::default();
        let mut items = store.load_all().await?;
        items.sort_by_key(|i| i.queued_at);
        for mut item in items {
            // A restart is a natural retry point for transient failures.
            let requeue = match &item.status {
                UploadStatus::Failed { retryable, error } => {
                    // An authentication failure is re-tried once after a restart too: the user
                    // may have signed in again; if not, it fails the same way (once, no loop).
                    *retryable || is_auth_failure_text(error)
                }
                _ => false,
            };
            if requeue {
                item.status = UploadStatus::Queued;
            }
            state.order.push(item.clip.id);
            state.entries.insert(
                item.clip.id,
                Entry {
                    item,
                    run: None,
                    sent: None,
                    intent: None,
                    retry_at: None,
                    auto_retries: 0,
                    waiting_for_capacity: false,
                    failure: None,
                    next_retry_ms: None,
                    auth_requeued: false,
                },
            );
        }
        let inner = Arc::new(Inner {
            cfg,
            backend,
            store,
            http,
            limiter,
            events: tx,
            state: Mutex::new(state),
            wake: Notify::new(),
            shutdown: CancellationToken::new(),
        });
        let worker = tokio::spawn(Arc::clone(&inner).worker_loop());
        Ok((
            Self {
                inner,
                worker: Mutex::new(Some(worker)),
            },
            rx,
        ))
    }

    /// The limiter shared by all part uploads (change rates at runtime through it).
    pub fn limiter(&self) -> &BandwidthLimiter {
        &self.inner.limiter
    }

    /// Apply the user's upload settings (normal vs in-match throttle).
    pub fn apply_settings(&self, settings: &UploadSettings, match_live: bool) {
        self.inner.limiter.apply_settings(settings, match_live);
    }

    /// Queue a clip (`clip.local_path` must be set). Returns `false` if it is already queued.
    pub async fn enqueue(&self, clip: ClipMetadata) -> Result<bool, UploadError> {
        self.enqueue_for(clip, None).await
    }

    /// Like [`Uploader::enqueue`], recording `owner` (the signed-in account, SEC-302) on the item
    /// so [`Uploader::auth_restored_for`] can re-queue only that account's uploads.
    pub async fn enqueue_for(
        &self,
        clip: ClipMetadata,
        owner: Option<String>,
    ) -> Result<bool, UploadError> {
        let inner = &self.inner;
        if clip.local_path.is_none() {
            return Err(UploadError::Fatal("clip has no local_path".into()));
        }
        if inner.lock().entries.contains_key(&clip.id) {
            return Ok(false);
        }
        let item = UploadItem {
            sha256: clip.sha256.clone(),
            clip,
            queued_at: now_ms(),
            status: UploadStatus::Queued,
            registered: false,
            session: None,
            completed_parts: Vec::new(),
            owner,
        };
        inner.store.save(&item).await?;
        let id = item.clip.id;
        {
            let mut st = inner.lock();
            if st.entries.contains_key(&id) {
                return Ok(false);
            }
            st.order.push(id);
            st.entries.insert(
                id,
                Entry {
                    item,
                    run: None,
                    sent: None,
                    intent: None,
                    retry_at: None,
                    auto_retries: 0,
                    waiting_for_capacity: false,
                    failure: None,
                    next_retry_ms: None,
                    auth_requeued: false,
                },
            );
        }
        inner.emit_status(id, UploadStatus::Queued).await;
        inner.wake.notify_one();
        Ok(true)
    }

    /// Pause one upload (in-flight parts are abandoned; completed parts are kept).
    pub async fn pause(&self, id: ClipId) {
        let inner = &self.inner;
        let persisted = {
            let mut st = inner.lock();
            let Some(e) = st.entries.get_mut(&id) else {
                return;
            };
            if let Some(run) = &e.run {
                e.intent = Some(Intent::Pause);
                run.cancel();
                None
            } else if matches!(
                e.item.status,
                UploadStatus::Queued | UploadStatus::Failed { .. }
            ) {
                e.item.status = UploadStatus::Paused;
                e.retry_at = None;
                e.next_retry_ms = None;
                Some(e.item.clone())
            } else {
                None
            }
        };
        if let Some(item) = persisted {
            inner.persist(&item).await;
            inner.emit_status(id, UploadStatus::Paused).await;
        }
    }

    /// Resume a paused upload.
    pub async fn resume(&self, id: ClipId) {
        let inner = &self.inner;
        let persisted = {
            let mut st = inner.lock();
            let Some(e) = st.entries.get_mut(&id) else {
                return;
            };
            if e.run.is_some() {
                // Pause requested but not yet effective: undo; the run ends as "interrupted" and
                // is picked up again.
                e.intent = None;
                None
            } else if matches!(e.item.status, UploadStatus::Paused) {
                e.item.status = UploadStatus::Queued;
                Some(e.item.clone())
            } else {
                None
            }
        };
        if let Some(item) = persisted {
            inner.persist(&item).await;
            inner.emit_status(id, UploadStatus::Queued).await;
            inner.wake.notify_one();
        }
    }

    /// Re-queue a failed upload immediately.
    pub async fn retry(&self, id: ClipId) {
        let inner = &self.inner;
        let persisted = {
            let mut st = inner.lock();
            let Some(e) = st.entries.get_mut(&id) else {
                return;
            };
            if matches!(e.item.status, UploadStatus::Failed { .. }) && e.run.is_none() {
                e.item.status = UploadStatus::Queued;
                e.retry_at = None;
                e.next_retry_ms = None;
                e.auto_retries = 0;
                e.auth_requeued = false;
                e.failure = None;
                Some(e.item.clone())
            } else {
                None
            }
        };
        if let Some(item) = persisted {
            inner.persist(&item).await;
            inner.emit_status(id, UploadStatus::Queued).await;
            inner.wake.notify_one();
        }
    }

    /// The account is authenticated again (the desktop calls this after a successful sign-in,
    /// not on every token refresh): re-queue every upload that failed for lack of authentication.
    ///
    /// Policy (F-50): such uploads are re-queued automatically, but only once per failure
    /// episode. An item that was re-queued here and fails authentication again without having
    /// sent any data stays `Failed` until the user retries it (or the app restarts, which also
    /// re-queues it once), so a revoked account cannot loop. Items failed for any other reason,
    /// paused or running are untouched. Returns how many items were re-queued.
    pub async fn auth_restored(&self) -> usize {
        self.auth_restored_for(None).await
    }

    /// [`Uploader::auth_restored`] limited to one account (SEC-302). With `Some(owner)` only
    /// items whose [`UploadItem::owner`] equals `owner` are re-queued; items of another account
    /// and items without an owner stay failed. With `None` nothing is filtered.
    pub async fn auth_restored_for(&self, owner: Option<&str>) -> usize {
        let inner = &self.inner;
        let requeued: Vec<UploadItem> = {
            let mut st = inner.lock();
            let mut out = Vec::new();
            for e in st.entries.values_mut() {
                if e.run.is_some() || e.auth_requeued {
                    continue;
                }
                if owner.is_some() && e.item.owner.as_deref() != owner {
                    continue;
                }
                let auth = match &e.item.status {
                    UploadStatus::Failed { error, .. } => {
                        e.failure.as_ref().is_some_and(|f| f.auth_failed)
                            || is_auth_failure_text(error)
                    }
                    _ => false,
                };
                if auth {
                    e.item.status = UploadStatus::Queued;
                    e.retry_at = None;
                    e.next_retry_ms = None;
                    e.auto_retries = 0;
                    e.auth_requeued = true;
                    e.failure = None;
                    out.push(e.item.clone());
                }
            }
            out
        };
        for item in &requeued {
            inner.persist(item).await;
            inner.emit_status(item.clip.id, UploadStatus::Queued).await;
        }
        if !requeued.is_empty() {
            inner.wake.notify_one();
        }
        requeued.len()
    }

    /// Cancel and forget an upload; aborts the multipart session on a best-effort basis.
    pub async fn cancel(&self, id: ClipId) {
        let inner = &self.inner;
        let removed = {
            let mut st = inner.lock();
            let Some(e) = st.entries.get_mut(&id) else {
                return;
            };
            if let Some(run) = &e.run {
                e.intent = Some(Intent::Cancel);
                run.cancel();
                None
            } else {
                let item = st.entries.remove(&id).map(|e| e.item);
                st.order.retain(|x| *x != id);
                item
            }
        };
        if let Some(item) = removed {
            inner.discard(item).await;
        }
    }

    pub async fn pause_all(&self) {
        for id in self.ids() {
            self.pause(id).await;
        }
    }

    pub async fn resume_all(&self) {
        for id in self.ids() {
            self.resume(id).await;
        }
    }

    fn ids(&self) -> Vec<ClipId> {
        self.inner.lock().order.clone()
    }

    /// Current queue contents in order.
    pub fn snapshot(&self) -> Vec<QueueEntry> {
        let st = self.inner.lock();
        st.order
            .iter()
            .filter_map(|id| st.entries.get(id))
            .map(|e| QueueEntry {
                clip_id: e.item.clip.id,
                status: e.live_status(),
                waiting_for_capacity: e.waiting_for_capacity,
                failure: e.failure.clone(),
                next_retry_at: e.next_retry_ms,
            })
            .collect()
    }

    /// Number of (active, queued) items, for `AppStatus`.
    pub fn counts(&self) -> (u32, u32) {
        let st = self.inner.lock();
        let active = st.entries.values().filter(|e| e.run.is_some()).count() as u32;
        let queued = st
            .entries
            .values()
            .filter(|e| e.run.is_none() && matches!(e.item.status, UploadStatus::Queued))
            .count() as u32;
        (active, queued)
    }

    /// Stop the worker. The running upload is interrupted and stays persisted as queued.
    pub async fn shutdown(&self) {
        self.inner.shutdown.cancel();
        let handle = self.worker.lock().unwrap_or_else(|p| p.into_inner()).take();
        if let Some(h) = handle {
            let _ = h.await;
        }
    }
}

impl Entry {
    fn live_status(&self) -> UploadStatus {
        if self.run.is_some() {
            UploadStatus::Uploading {
                bytes_sent: self.sent.as_ref().map_or(0, |s| s.load(Ordering::Relaxed)),
                bytes_total: self.item.clip.size_bytes,
            }
        } else {
            self.item.status.clone()
        }
    }
}

/// State shared by the tasks of one run (one clip).
struct RunCtx {
    http: reqwest::Client,
    limiter: BandwidthLimiter,
    file: PathBuf,
    size: u64,
    part_size: u64,
    chunk: usize,
    sent: Arc<AtomicU64>,
    token: CancellationToken,
    cfg: UploaderConfig,
}

impl RunCtx {
    fn range(&self, part: u32) -> (u64, u64) {
        let start = u64::from(part - 1) * self.part_size;
        (start, (start + self.part_size).min(self.size) - start)
    }
}

struct UrlEntry {
    part: PresignedPart,
    issued: Instant,
    /// Lifetime at issue time (`None` when it looked already expired, e.g. clock skew).
    ttl: Option<Duration>,
}

impl UrlEntry {
    fn new(part: PresignedPart, margin: Duration) -> Self {
        let remaining = Duration::from_millis((part.expires_at - now_ms()).max(0) as u64);
        Self {
            part,
            issued: Instant::now(),
            ttl: (remaining > margin).then_some(remaining),
        }
    }
    fn is_stale(&self, margin: Duration) -> bool {
        self.ttl
            .is_some_and(|ttl| self.issued.elapsed() + margin >= ttl)
    }
}

enum PartResult {
    Stored { part: u32, etag: String },
    NeedFreshUrl { part: u32 },
    SessionGone,
    Failed(UploadError),
    Cancelled,
}

async fn part_task(ctx: Arc<RunCtx>, part: u32, url: UrlEntry) -> PartResult {
    let (offset, len) = ctx.range(part);
    let mut retries = 0u32;
    loop {
        if ctx.token.is_cancelled() {
            return PartResult::Cancelled;
        }
        if url.is_stale(ctx.cfg.url_refresh_margin) {
            return PartResult::NeedFreshUrl { part };
        }
        let attempt = put_part(PartRequest {
            http: &ctx.http,
            url: &url.part.url,
            file: &ctx.file,
            offset,
            len,
            limiter: &ctx.limiter,
            chunk: ctx.chunk,
            sent: &ctx.sent,
        });
        let outcome = tokio::select! {
            () = ctx.token.cancelled() => return PartResult::Cancelled,
            o = attempt => o,
        };
        match outcome {
            PutOutcome::Stored { etag } => return PartResult::Stored { part, etag },
            PutOutcome::UrlRejected => return PartResult::NeedFreshUrl { part },
            PutOutcome::SessionGone => return PartResult::SessionGone,
            PutOutcome::Fatal(msg) => return PartResult::Failed(UploadError::Fatal(msg)),
            PutOutcome::Retry(why) => {
                retries += 1;
                if retries >= ctx.cfg.backoff.max_attempts {
                    return PartResult::Failed(UploadError::Transient(format!(
                        "part {part} failed after {retries} attempts: {why}"
                    )));
                }
                let delay = ctx.cfg.backoff.delay(retries);
                debug!(part, retries, ?delay, %why, "part upload failed; retrying");
                tokio::select! {
                    () = ctx.token.cancelled() => return PartResult::Cancelled,
                    () = tokio::time::sleep(delay) => {}
                }
            }
        }
    }
}

impl Inner {
    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        // INVARIANT: no panics while the lock is held, so it cannot be poisoned.
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    async fn emit(&self, ev: UploadEvent) {
        let _ = self.events.send(ev).await;
    }

    async fn emit_status(&self, clip_id: ClipId, status: UploadStatus) {
        self.emit(UploadEvent::Status { clip_id, status }).await;
    }

    async fn persist(&self, item: &UploadItem) {
        if let Err(e) = self.store.save(item).await {
            warn!(clip = %item.clip.id, error = %e, "failed to persist upload state");
        }
    }

    /// Forget an item: best-effort abort of its multipart session, drop persisted state.
    async fn discard(&self, item: UploadItem) {
        if let Some(session) = &item.session
            && let Err(e) = self.backend.abort_upload(session.upload_id).await
        {
            warn!(error = %e, "could not abort multipart upload (lifecycle rule will clean up)");
        }
        if let Err(e) = self.store.remove(item.clip.id).await {
            warn!(error = %e, "failed to remove upload state");
        }
        self.emit_status(item.clip.id, UploadStatus::NotUploaded)
            .await;
    }

    fn pick_next(&self) -> (Option<ClipId>, Option<Instant>) {
        let st = self.lock();
        let now = Instant::now();
        let mut earliest: Option<Instant> = None;
        for id in &st.order {
            let Some(e) = st.entries.get(id) else {
                continue;
            };
            if e.run.is_some() {
                continue;
            }
            match &e.item.status {
                UploadStatus::Queued => return (Some(*id), None),
                UploadStatus::Failed {
                    retryable: true, ..
                } => {
                    if let Some(at) = e.retry_at {
                        if at <= now {
                            return (Some(*id), None);
                        }
                        earliest = Some(earliest.map_or(at, |x| x.min(at)));
                    }
                }
                _ => {}
            }
        }
        (None, earliest)
    }

    async fn worker_loop(self: Arc<Self>) {
        loop {
            if self.shutdown.is_cancelled() {
                break;
            }
            let (next, wake_at) = self.pick_next();
            match next {
                Some(id) => self.run_item(id).await,
                None => {
                    let sleep = async {
                        match wake_at {
                            Some(at) => tokio::time::sleep_until(at).await,
                            None => std::future::pending().await,
                        }
                    };
                    tokio::select! {
                        () = self.shutdown.cancelled() => break,
                        () = self.wake.notified() => {}
                        () = sleep => {}
                    }
                }
            }
        }
    }

    async fn run_item(self: &Arc<Self>, id: ClipId) {
        let token = self.shutdown.child_token();
        let sent = Arc::new(AtomicU64::new(0));
        let (mut item, total) = {
            let mut st = self.lock();
            let Some(e) = st.entries.get_mut(&id) else {
                return;
            };
            e.run = Some(token.clone());
            e.failure = None;
            e.sent = Some(Arc::clone(&sent));
            e.intent = None;
            e.retry_at = None;
            e.next_retry_ms = None;
            e.item.status = UploadStatus::Queued;
            (e.item.clone(), e.item.clip.size_bytes)
        };
        self.emit_status(
            id,
            UploadStatus::Uploading {
                bytes_sent: 0,
                bytes_total: total,
            },
        )
        .await;

        let stop_progress = CancellationToken::new();
        let ticker = tokio::spawn(Arc::clone(self).progress_ticker(
            id,
            total,
            Arc::clone(&sent),
            stop_progress.clone(),
        ));

        let result = self.process(&mut item, &token, &sent).await;

        stop_progress.cancel();
        let _ = ticker.await;

        let intent = {
            let mut st = self.lock();
            st.entries.get_mut(&id).and_then(|e| {
                e.run = None;
                e.sent = None;
                e.intent.take()
            })
        };

        match result {
            Ok(outcome) => self.finish_ok(id, item, outcome, total).await,
            Err(UploadError::Cancelled) => match intent {
                Some(Intent::Cancel) => {
                    {
                        let mut st = self.lock();
                        st.entries.remove(&id);
                        st.order.retain(|x| *x != id);
                    }
                    self.discard(item).await;
                }
                Some(Intent::Pause) => {
                    item.status = UploadStatus::Paused;
                    self.store_entry(id, item.clone());
                    self.persist(&item).await;
                    self.emit_status(id, UploadStatus::Paused).await;
                }
                None => {
                    // Shutdown (or a pause that was undone): stays queued.
                    item.status = UploadStatus::Queued;
                    self.store_entry(id, item.clone());
                    self.persist(&item).await;
                    if !self.shutdown.is_cancelled() {
                        self.emit_status(id, UploadStatus::Queued).await;
                        self.wake.notify_one();
                    }
                }
            },
            Err(err) => {
                let retryable = err.is_retryable();
                let status = UploadStatus::Failed {
                    error: err.to_string(),
                    retryable,
                };
                warn!(clip = %id, error = %err, retryable, "upload failed");
                item.status = status.clone();
                {
                    let mut st = self.lock();
                    if let Some(e) = st.entries.get_mut(&id) {
                        e.item = item.clone();
                        e.waiting_for_capacity = false;
                        e.failure = Some(UploadFailure {
                            reason: err.reason().cloned(),
                            http_status: match &err {
                                UploadError::Backend(b) => b.status(),
                                _ => None,
                            },
                            retry_after: match &err {
                                UploadError::Backend(b) => b.retry_after(),
                                _ => None,
                            },
                            retryable,
                            limit_bytes: match &err {
                                UploadError::Backend(b) => b.limit_bytes(),
                                _ => None,
                            },
                            tier: match &err {
                                UploadError::Backend(b) => b.tier().map(str::to_owned),
                                _ => None,
                            },
                            auth_failed: err.is_auth(),
                        });
                        // The one-requeue guard of `auth_restored` resets once the run got
                        // somewhere (or failed for another reason).
                        if !err.is_auth() || sent.load(Ordering::Relaxed) > 0 {
                            e.auth_requeued = false;
                        }
                        if retryable && e.auto_retries < self.cfg.auto_retry.max_retries {
                            e.auto_retries += 1;
                            let delay = self.auto_retry_delay(&err, e.auto_retries);
                            e.retry_at = Some(Instant::now() + delay);
                            e.next_retry_ms = Some(
                                now_ms()
                                    .saturating_add(i64::try_from(delay.as_millis()).unwrap_or(0)),
                            );
                        }
                    }
                }
                self.persist(&item).await;
                self.emit_status(id, status).await;
            }
        }
    }

    /// Delay before the queue's automatic retry number `n`. A `daily_upload_cap` answer carries
    /// the moment the 24 h window frees up in `Retry-After`: the retry waits for it (plus one
    /// second of margin, capped by `max_daily_cap_wait`) instead of the generic backoff.
    fn auto_retry_delay(&self, err: &UploadError, n: u32) -> Duration {
        if let UploadError::Backend(b) = err
            && b.is_daily_cap()
            && let Some(ra) = b.retry_after()
        {
            return ra
                .saturating_add(Duration::from_secs(1))
                .min(self.cfg.max_daily_cap_wait);
        }
        self.cfg.auto_retry.backoff.delay(n)
    }

    fn store_entry(&self, id: ClipId, item: UploadItem) {
        if let Some(e) = self.lock().entries.get_mut(&id) {
            e.item = item;
        }
    }

    async fn finish_ok(&self, id: ClipId, item: UploadItem, outcome: Outcome, total: u64) {
        {
            let mut st = self.lock();
            st.entries.remove(&id);
            st.order.retain(|x| *x != id);
        }
        if let Err(e) = self.store.remove(id).await {
            warn!(error = %e, "failed to remove finished upload from state store");
        }
        let uploaded = UploadStatus::Uploaded {
            uploaded_at: now_ms(),
        };
        match outcome {
            Outcome::Done(clip) => {
                info!(clip = %id, bytes = total, "upload complete");
                self.emit(UploadEvent::Progress(UploadProgress {
                    clip_id: id,
                    bytes_sent: total,
                    bytes_total: total,
                    bytes_per_sec: 0,
                }))
                .await;
                self.emit_status(id, uploaded).await;
                self.emit(UploadEvent::Completed { clip }).await;
            }
            Outcome::Duplicate(existing) => {
                info!(clip = %id, ?existing, "clip already on the server; skipping upload");
                // Nothing was uploaded for this id; make sure no dangling session remains.
                drop(item);
                self.emit_status(id, uploaded).await;
                self.emit(UploadEvent::Duplicate {
                    clip_id: id,
                    existing_clip_id: existing,
                })
                .await;
            }
        }
    }

    async fn progress_ticker(
        self: Arc<Self>,
        id: ClipId,
        total: u64,
        sent: Arc<AtomicU64>,
        stop: CancellationToken,
    ) {
        let mut last = sent.load(Ordering::Relaxed);
        let mut last_t = Instant::now();
        let mut rate = 0.0f64;
        loop {
            tokio::select! {
                () = stop.cancelled() => return,
                () = tokio::time::sleep(self.cfg.progress_interval) => {}
            }
            let now = Instant::now();
            let cur = sent.load(Ordering::Relaxed);
            let dt = now.duration_since(last_t).as_secs_f64().max(1e-3);
            let inst = cur.saturating_sub(last) as f64 / dt;
            rate = if rate == 0.0 {
                inst
            } else {
                0.6 * rate + 0.4 * inst
            };
            last = cur;
            last_t = now;
            let _ = self.events.try_send(UploadEvent::Progress(UploadProgress {
                clip_id: id,
                bytes_sent: cur.min(total),
                bytes_total: total,
                bytes_per_sec: rate as u64,
            }));
        }
    }

    /// Run `f` with exponential backoff for retryable backend errors. Cancellable.
    ///
    /// * 429 `upload_capacity`: waits `max(Retry-After, backoff)` plus jitter; these waits do not
    ///   consume attempts but are capped in total by `max_capacity_wait` (then the error is
    ///   returned and, being retryable, the queue's auto-retry takes over). The item is flagged
    ///   `waiting_for_capacity` meanwhile.
    /// * other retryable errors count against `backoff.max_attempts`; a `Retry-After` (429/503)
    ///   raises the delay to at least that long (capped by `max_retry_after`).
    async fn retrying<T, F, Fut>(
        &self,
        id: ClipId,
        token: &CancellationToken,
        mut f: F,
    ) -> Result<T, UploadError>
    where
        F: FnMut() -> Fut,
        Fut: std::future::Future<Output = Result<T, BackendError>>,
    {
        let mut attempt = 0u32;
        let mut capacity_waits = 0u32;
        let mut capacity_waited = Duration::ZERO;
        let result = loop {
            let r = tokio::select! {
                () = token.cancelled() => break Err(UploadError::Cancelled),
                r = f() => r,
            };
            let delay = match r {
                Ok(v) => break Ok(v),
                Err(e) if e.is_capacity() => {
                    capacity_waits += 1;
                    let base = self.cfg.backoff.delay(capacity_waits);
                    let wanted = e.retry_after().unwrap_or_default().max(base);
                    let delay = wanted.mul_f64(1.0 + 0.25 * fastrand::f64());
                    if capacity_waited.saturating_add(delay) > self.cfg.max_capacity_wait {
                        break Err(UploadError::Backend(e));
                    }
                    capacity_waited += delay;
                    debug!(
                        ?delay,
                        ?capacity_waited,
                        "server at upload capacity; waiting"
                    );
                    self.set_waiting(id, true, Some(delay));
                    delay
                }
                // A spent daily cap frees up hours later: waiting here would only hold the
                // worker; fail now and let the queue's auto-retry honour `Retry-After`.
                Err(e) if e.is_daily_cap() => break Err(UploadError::Backend(e)),
                Err(e) if e.is_retryable() && attempt + 1 < self.cfg.backoff.max_attempts => {
                    attempt += 1;
                    let backoff = self.cfg.backoff.delay(attempt);
                    let delay = e
                        .retry_after()
                        .map_or(backoff, |ra| ra.min(self.cfg.max_retry_after).max(backoff));
                    debug!(error = %e, attempt, ?delay, "backend call failed; retrying");
                    delay
                }
                Err(e) => break Err(UploadError::Backend(e)),
            };
            tokio::select! {
                () = token.cancelled() => break Err(UploadError::Cancelled),
                () = tokio::time::sleep(delay) => {}
            }
        };
        if capacity_waits > 0 {
            self.set_waiting(id, false, None);
        }
        result
    }

    fn set_waiting(&self, id: ClipId, waiting: bool, next: Option<Duration>) {
        if let Some(e) = self.lock().entries.get_mut(&id) {
            e.waiting_for_capacity = waiting;
            e.next_retry_ms =
                next.map(|d| now_ms().saturating_add(i64::try_from(d.as_millis()).unwrap_or(0)));
        }
    }

    async fn process(
        self: &Arc<Self>,
        item: &mut UploadItem,
        token: &CancellationToken,
        sent: &Arc<AtomicU64>,
    ) -> Result<Outcome, UploadError> {
        let path = PathBuf::from(
            item.clip
                .local_path
                .clone()
                .ok_or_else(|| UploadError::Fatal("clip has no local_path".into()))?,
        );
        let meta = tokio::fs::metadata(&path)
            .await
            .map_err(|e| UploadError::Fatal(format!("{}: {e}", path.display())))?;
        if meta.len() != item.clip.size_bytes {
            return Err(UploadError::Fatal(format!(
                "file size {} differs from recorded size {}",
                meta.len(),
                item.clip.size_bytes
            )));
        }
        if meta.len() == 0 {
            return Err(UploadError::Fatal("file is empty".into()));
        }

        // 1. hash (once)
        let sha = match &item.sha256 {
            Some(s) => s.clone(),
            None => {
                let s = sha256_file(
                    &path,
                    self.cfg.hash_chunk_bytes,
                    self.cfg.hash_chunk_pause,
                    token,
                )
                .await?;
                item.sha256 = Some(s.clone());
                self.persist(item).await;
                s
            }
        };

        // 2. register (idempotent) / dedupe
        if !item.registered {
            // ADR-0011 C-5 / ADR-0014: dedicated DTO (no owner/local path; a telemetry highlight
            // travels as a `highlight_id` reference only).
            let wire = RegisterClipRequest::from_clip(&item.clip, sha.clone());
            let backend = Arc::clone(&self.backend);
            match self
                .retrying(item.clip.id, token, || {
                    let backend = Arc::clone(&backend);
                    let wire = wire.clone();
                    async move { backend.register_clip(&wire).await }
                })
                .await?
            {
                RegisterOutcome::Registered => {
                    item.registered = true;
                    self.persist(item).await;
                }
                RegisterOutcome::Duplicate { existing } => {
                    return Ok(Outcome::Duplicate(existing));
                }
            }
        }

        // 3. multipart session, restarted if the server lost it
        let mut restarts = 0;
        loop {
            match self.upload_session(item, &path, &sha, token, sent).await {
                Err(UploadError::SessionGone) if restarts < self.cfg.max_session_restarts => {
                    restarts += 1;
                    warn!(clip = %item.clip.id, restarts, "multipart session lost; restarting upload");
                    item.session = None;
                    item.completed_parts.clear();
                    sent.store(0, Ordering::Relaxed);
                    self.persist(item).await;
                }
                other => return other,
            }
        }
    }

    async fn upload_session(
        self: &Arc<Self>,
        item: &mut UploadItem,
        path: &std::path::Path,
        sha: &str,
        token: &CancellationToken,
        sent: &Arc<AtomicU64>,
    ) -> Result<Outcome, UploadError> {
        let size = item.clip.size_bytes;
        let clip_id = item.clip.id;
        let req = CreateUploadRequest {
            size_bytes: size,
            sha256: sha.to_owned(),
            content_type: self.cfg.content_type.clone(),
        };
        let backend = Arc::clone(&self.backend);
        let resp = self
            .retrying(item.clip.id, token, || {
                let backend = Arc::clone(&backend);
                let req = req.clone();
                async move { backend.create_upload(clip_id, &req).await }
            })
            .await?;

        if resp.part_size == 0
            || resp.part_count == 0
            || size.div_ceil(resp.part_size) != u64::from(resp.part_count)
        {
            return Err(UploadError::Fatal(format!(
                "backend returned an inconsistent part plan (part_size {}, part_count {}, size {size})",
                resp.part_size, resp.part_count
            )));
        }
        // The server's list of parts is authoritative.
        item.session = Some(UploadSession {
            upload_id: resp.upload_id,
            part_size: resp.part_size,
            part_count: resp.part_count,
        });
        item.completed_parts = resp
            .completed_parts
            .iter()
            .filter(|p| (1..=resp.part_count).contains(&p.part_number))
            .cloned()
            .collect();
        item.completed_parts.sort_by_key(|p| p.part_number);
        item.completed_parts.dedup_by_key(|p| p.part_number);
        self.persist(item).await;

        let ctx = Arc::new(RunCtx {
            http: self.http.clone(),
            limiter: self.limiter.clone(),
            file: path.to_path_buf(),
            size,
            part_size: resp.part_size,
            chunk: self.cfg.send_chunk_bytes,
            sent: Arc::clone(sent),
            token: token.clone(),
            cfg: self.cfg.clone(),
        });
        let already: u64 = item
            .completed_parts
            .iter()
            .map(|p| ctx.range(p.part_number).1)
            .sum();
        sent.store(already, Ordering::Relaxed);

        let done: HashSet<u32> = item.completed_parts.iter().map(|p| p.part_number).collect();
        let mut pending: VecDeque<u32> = (1..=resp.part_count)
            .filter(|n| !done.contains(n))
            .collect();
        debug!(
            clip = %clip_id,
            total_parts = resp.part_count,
            resumed_parts = done.len(),
            "starting part uploads"
        );

        let upload_id = resp.upload_id;
        let margin = self.cfg.url_refresh_margin;
        let conc = self.cfg.concurrency();
        let mut urls: HashMap<u32, UrlEntry> = HashMap::new();
        let mut refreshes: HashMap<u32, u32> = HashMap::new();
        let mut set: JoinSet<PartResult> = JoinSet::new();

        let run: Result<(), UploadError> = async {
            while !pending.is_empty() || !set.is_empty() {
                while set.len() < conc {
                    let Some(n) = pending.pop_front() else { break };
                    let fresh = urls.get(&n).is_some_and(|u| !u.is_stale(margin));
                    if !fresh {
                        let mut batch = vec![n];
                        batch.extend(
                            pending
                                .iter()
                                .copied()
                                .filter(|m| !urls.get(m).is_some_and(|u| !u.is_stale(margin)))
                                .take(self.cfg.presign_batch.saturating_sub(1)),
                        );
                        let backend = Arc::clone(&self.backend);
                        let parts = self
                            .retrying(item.clip.id, token, || {
                                let backend = Arc::clone(&backend);
                                let batch = batch.clone();
                                async move { backend.presign_parts(upload_id, &batch).await }
                            })
                            .await
                            .map_err(session_gone_on_404)?;
                        for p in parts {
                            // SEC-211: refuse before any byte is sent.
                            self.cfg.url_policy.check(&p.url)?;
                            if batch.contains(&p.part_number) {
                                urls.insert(p.part_number, UrlEntry::new(p, margin));
                            }
                        }
                    }
                    let Some(url) = urls.remove(&n) else {
                        return Err(UploadError::Fatal(format!(
                            "backend did not return a URL for part {n}"
                        )));
                    };
                    set.spawn(part_task(Arc::clone(&ctx), n, url));
                }

                let joined = tokio::select! {
                    () = token.cancelled() => return Err(UploadError::Cancelled),
                    j = set.join_next() => j,
                };
                let Some(joined) = joined else { break };
                let result =
                    joined.map_err(|e| UploadError::Fatal(format!("part task failed: {e}")))?;
                match result {
                    PartResult::Stored { part, etag } => {
                        item.completed_parts.push(CompletedPart {
                            part_number: part,
                            etag,
                        });
                        self.persist(item).await;
                    }
                    PartResult::NeedFreshUrl { part } => {
                        let c = refreshes.entry(part).or_insert(0);
                        *c += 1;
                        if *c > self.cfg.max_url_refreshes_per_part {
                            return Err(UploadError::Fatal(format!(
                                "storage keeps rejecting presigned URLs for part {part}"
                            )));
                        }
                        debug!(
                            part,
                            "presigned URL expired or rejected; requesting a new one"
                        );
                        pending.push_front(part);
                    }
                    PartResult::SessionGone => return Err(UploadError::SessionGone),
                    PartResult::Failed(e) => return Err(e),
                    PartResult::Cancelled => return Err(UploadError::Cancelled),
                }
            }
            Ok(())
        }
        .await;
        set.abort_all();
        run?;

        // complete
        item.completed_parts.sort_by_key(|p| p.part_number);
        item.completed_parts.dedup_by_key(|p| p.part_number);
        if item.completed_parts.len() != resp.part_count as usize {
            return Err(UploadError::Fatal(format!(
                "expected {} completed parts, have {}",
                resp.part_count,
                item.completed_parts.len()
            )));
        }
        let parts = item.completed_parts.clone();
        let backend = Arc::clone(&self.backend);
        let clip = self
            .retrying(item.clip.id, token, || {
                let backend = Arc::clone(&backend);
                let parts = parts.clone();
                async move { backend.complete_upload(upload_id, &parts).await }
            })
            .await
            .map_err(session_gone_on_404)?;
        Ok(Outcome::Done(Box::new(clip)))
    }
}

fn session_gone_on_404(e: UploadError) -> UploadError {
    match e {
        UploadError::Backend(b) if b.status() == Some(404) => UploadError::SessionGone,
        other => other,
    }
}
