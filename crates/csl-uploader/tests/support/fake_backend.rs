//! TEST-ONLY in-process fake of the CSL Capture backend's upload endpoints (API.md §1).
//!
//! Delegates to an object store: `InMemoryStore` (default) or `R2Store` pointed at moto when
//! `CSL_S3_TEST_ENDPOINT` is set. Never used outside tests.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, post};
use axum::{Json, Router};
use csl_contracts::api::{
    ApiError, ApiErrorCode, ClipConflict, CompleteUploadRequest, CompletedPart,
    CreateUploadRequest, CreateUploadResponse, PresignPartsRequest, PresignPartsResponse,
    PresignedPart, RegisterClipRequest,
};
use csl_contracts::clip::{ClipMetadata, UploadStatus};
use csl_contracts::ids::{ClipId, UploadId, UserId};
use csl_storage::{InMemoryStore, ObjectStore, PartEtag, R2Store, clip_object_key};

pub const TOKEN: &str = "test-token";

/// Concrete store wrapper so handler futures are provably `Send`.
#[derive(Clone)]
pub enum AnyStore {
    Mem(Arc<InMemoryStore>),
    R2(Arc<R2Store>),
}

impl AnyStore {
    async fn create(&self, key: &str, ct: &str) -> Result<String, csl_storage::StorageError> {
        match self {
            Self::Mem(s) => s.create_multipart(key, ct).await,
            Self::R2(s) => s.create_multipart(key, ct).await,
        }
    }
    /// `len` is the exact part length; it is signed into the URL (SEC-006), like the backend.
    fn presign(
        &self,
        key: &str,
        id: &str,
        n: u32,
        len: u64,
    ) -> Result<String, csl_storage::StorageError> {
        let ttl = Duration::from_secs(600);
        match self {
            Self::Mem(s) => s.presign_upload_part(key, id, n, len, ttl),
            Self::R2(s) => s.presign_upload_part(key, id, n, len, ttl),
        }
    }
    async fn list(&self, key: &str, id: &str) -> Result<Vec<PartEtag>, csl_storage::StorageError> {
        match self {
            Self::Mem(s) => s.list_parts(key, id).await,
            Self::R2(s) => s.list_parts(key, id).await,
        }
    }
    async fn complete(
        &self,
        key: &str,
        id: &str,
        parts: &[PartEtag],
    ) -> Result<(), csl_storage::StorageError> {
        match self {
            Self::Mem(s) => s.complete_multipart(key, id, parts).await,
            Self::R2(s) => s.complete_multipart(key, id, parts).await,
        }
    }
    async fn abort(&self, key: &str, id: &str) -> Result<(), csl_storage::StorageError> {
        match self {
            Self::Mem(s) => s.abort_multipart(key, id).await,
            Self::R2(s) => s.abort_multipart(key, id).await,
        }
    }
}

struct Session {
    clip_id: ClipId,
    key: String,
    store_upload_id: String,
    part_size: u64,
    part_count: u32,
    size: u64,
}

#[derive(Default)]
pub struct Counters {
    pub register: AtomicU32,
    pub create: AtomicU32,
    pub presign: AtomicU32,
    pub presigned_parts: AtomicU32,
    pub complete: AtomicU32,
    pub abort: AtomicU32,
    /// Parts reported as already completed by the most recent `create`.
    pub last_create_completed: AtomicU32,
}

/// An injected failure of one endpoint.
struct Fault {
    left: u32,
    status: u16,
    reason: Option<&'static str>,
    retry_after: Option<&'static str>,
    /// Extra top-level fields of the error body (e.g. `tier`, `limit_bytes`).
    extra: Option<serde_json::Value>,
}

pub struct Fake {
    store: AnyStore,
    user: UserId,
    part_size: u64,
    clips: Mutex<HashMap<ClipId, ClipMetadata>>,
    by_sha: Mutex<HashMap<String, ClipId>>,
    sessions: Mutex<HashMap<UploadId, Session>>,
    clip_session: Mutex<HashMap<ClipId, UploadId>>,
    /// endpoint name -> (remaining failures, status)
    faults: Mutex<HashMap<&'static str, Fault>>,
    pub counters: Counters,
}

impl Fake {
    pub fn new(store: AnyStore, part_size: u64) -> Arc<Self> {
        Arc::new(Self {
            store,
            user: UserId::new(),
            part_size,
            clips: Mutex::default(),
            by_sha: Mutex::default(),
            sessions: Mutex::default(),
            clip_session: Mutex::default(),
            faults: Mutex::default(),
            counters: Counters::default(),
        })
    }

    /// Make the next `times` calls of `endpoint` ("register", "create", "presign", "complete")
    /// answer with `status`.
    pub fn inject(&self, endpoint: &'static str, status: u16, times: u32) {
        self.inject_full(endpoint, status, times, None, None);
    }

    /// Like [`Self::inject`] with an error-body `reason` and a `Retry-After` header value.
    pub fn inject_full(
        &self,
        endpoint: &'static str,
        status: u16,
        times: u32,
        reason: Option<&'static str>,
        retry_after: Option<&'static str>,
    ) {
        self.faults.lock().unwrap().insert(
            endpoint,
            Fault {
                left: times,
                status,
                reason,
                retry_after,
                extra: None,
            },
        );
    }

    /// Like [`Self::inject_full`] with extra fields merged into the JSON error body.
    pub fn inject_extra(
        &self,
        endpoint: &'static str,
        status: u16,
        times: u32,
        reason: &'static str,
        retry_after: Option<&'static str>,
        extra: serde_json::Value,
    ) {
        self.inject_full(endpoint, status, times, Some(reason), retry_after);
        if let Some(f) = self.faults.lock().unwrap().get_mut(endpoint) {
            f.extra = Some(extra);
        }
    }

    fn fault(&self, endpoint: &'static str) -> Option<Response> {
        let mut f = self.faults.lock().unwrap();
        let fault = f.get_mut(endpoint)?;
        if fault.left == 0 {
            return None;
        }
        fault.left -= 1;
        let mut body = serde_json::json!({
            "code": "injected",
            "message": "injected failure",
            "reason": fault.reason,
        });
        if let Some(serde_json::Value::Object(extra)) = &fault.extra {
            for (k, v) in extra {
                body[k] = v.clone();
            }
        }
        let mut resp = (StatusCode::from_u16(fault.status).unwrap(), Json(body)).into_response();
        if let Some(ra) = fault.retry_after {
            resp.headers_mut()
                .insert("retry-after", ra.parse().unwrap());
        }
        Some(resp)
    }

    pub fn clip_session_exists(&self, clip: ClipId) -> bool {
        self.clip_session.lock().unwrap().contains_key(&clip)
    }

    pub fn router(self: &Arc<Self>) -> Router {
        Router::new()
            .route("/v1/clips", post(register))
            .route("/v1/clips/{id}/upload", post(create_upload))
            .route("/v1/uploads/{id}/parts", post(presign))
            .route("/v1/uploads/{id}/complete", post(complete))
            .route("/v1/uploads/{id}", delete(abort))
            .with_state(Arc::clone(self))
    }

    /// Serve on an ephemeral port; returns the origin URL.
    pub async fn serve(self: &Arc<Self>) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = self.router();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        format!("http://{addr}")
    }
}

fn err(status: u16, code: &str, message: &str) -> Response {
    (
        StatusCode::from_u16(status).unwrap(),
        Json(ApiError {
            code: code.into(),
            message: message.into(),
        }),
    )
        .into_response()
}

fn authed(headers: &HeaderMap) -> Option<Response> {
    let ok = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v == format!("Bearer {TOKEN}"));
    (!ok).then(|| err(401, "unauthorized", "bad token"))
}

fn storage_err(e: csl_storage::StorageError) -> Response {
    match e {
        csl_storage::StorageError::NotFound => err(404, "not_found", "no such upload"),
        csl_storage::StorageError::InvalidRequest(m) => err(400, "validation_failed", &m),
        other => err(502, "storage", &other.to_string()),
    }
}

async fn register(
    State(f): State<Arc<Fake>>,
    headers: HeaderMap,
    Json(body): Json<serde_json::Value>,
) -> Response {
    if let Some(r) = authed(&headers) {
        return r;
    }
    f.counters.register.fetch_add(1, Ordering::Relaxed);
    if let Some(r) = f.fault("register") {
        return r;
    }
    // ADR-0011 C-5: the dedicated DTO never carries local/server-owned state.
    for k in ["local_path", "owner", "upload", "favorite"] {
        assert!(body.get(k).is_none(), "`{k}` must never be sent: {body}");
    }
    let req: RegisterClipRequest = serde_json::from_value(body).expect("RegisterClipRequest");
    let sha = req.sha256.clone();
    let existing = f.by_sha.lock().unwrap().get(&sha).copied();
    if let Some(existing) = existing
        && existing != req.id
    {
        return (
            StatusCode::CONFLICT,
            Json(ClipConflict {
                code: ApiErrorCode::DuplicateClip.as_str().into(),
                message: format!("duplicate of clip {existing}"),
                existing_clip_id: existing,
                existing: f.clips.lock().unwrap().get(&existing).cloned(),
            }),
        )
            .into_response();
    }
    f.by_sha.lock().unwrap().insert(sha, req.id);
    let clip = req.into_clip_metadata(f.user);
    f.clips.lock().unwrap().insert(clip.id, clip.clone());
    Json(clip).into_response()
}

async fn create_upload(
    State(f): State<Arc<Fake>>,
    headers: HeaderMap,
    Path(id): Path<ClipId>,
    Json(req): Json<CreateUploadRequest>,
) -> Response {
    if let Some(r) = authed(&headers) {
        return r;
    }
    f.counters.create.fetch_add(1, Ordering::Relaxed);
    if let Some(r) = f.fault("create") {
        return r;
    }
    if !f.clips.lock().unwrap().contains_key(&id) {
        return err(404, "not_found", "clip not registered");
    }
    let key = clip_object_key(&f.user, &id);
    let part_count = req.size_bytes.div_ceil(f.part_size) as u32;

    let existing = f.clip_session.lock().unwrap().get(&id).copied();
    let (upload_id, store_id) = match existing {
        Some(u) => {
            let sid = f
                .sessions
                .lock()
                .unwrap()
                .get(&u)
                .unwrap()
                .store_upload_id
                .clone();
            (u, sid)
        }
        None => {
            let sid = match f.store.create(&key, &req.content_type).await {
                Ok(s) => s,
                Err(e) => return storage_err(e),
            };
            let u = UploadId::new();
            f.sessions.lock().unwrap().insert(
                u,
                Session {
                    clip_id: id,
                    key: key.clone(),
                    store_upload_id: sid.clone(),
                    part_size: f.part_size,
                    part_count,
                    size: req.size_bytes,
                },
            );
            f.clip_session.lock().unwrap().insert(id, u);
            (u, sid)
        }
    };
    let completed = match f.store.list(&key, &store_id).await {
        Ok(p) => p
            .into_iter()
            .map(|p| CompletedPart {
                part_number: p.part_number,
                etag: p.etag,
            })
            .collect::<Vec<_>>(),
        Err(e) => return storage_err(e),
    };
    f.counters
        .last_create_completed
        .store(completed.len() as u32, Ordering::Relaxed);
    Json(CreateUploadResponse {
        upload_id,
        clip_id: id,
        part_size: f.part_size,
        part_count,
        completed_parts: completed,
    })
    .into_response()
}

fn lookup(f: &Fake, id: UploadId) -> Option<(String, String, u32, ClipId)> {
    f.sessions.lock().unwrap().get(&id).map(|s| {
        (
            s.key.clone(),
            s.store_upload_id.clone(),
            s.part_count,
            s.clip_id,
        )
    })
}

/// Exact length of part `n` (all parts but the last are `part_size`).
fn part_len(f: &Fake, id: UploadId, n: u32) -> u64 {
    f.sessions.lock().unwrap().get(&id).map_or(0, |s| {
        if n < s.part_count {
            s.part_size
        } else {
            s.size - u64::from(s.part_count - 1) * s.part_size
        }
    })
}

async fn presign(
    State(f): State<Arc<Fake>>,
    headers: HeaderMap,
    Path(id): Path<UploadId>,
    Json(req): Json<PresignPartsRequest>,
) -> Response {
    if let Some(r) = authed(&headers) {
        return r;
    }
    f.counters.presign.fetch_add(1, Ordering::Relaxed);
    if let Some(r) = f.fault("presign") {
        return r;
    }
    let Some((key, sid, count, _)) = lookup(&f, id) else {
        return err(404, "not_found", "unknown upload");
    };
    let mut parts = Vec::new();
    for n in req.part_numbers {
        if n == 0 || n > count {
            return err(400, "validation_failed", "part number out of range");
        }
        match f.store.presign(&key, &sid, n, part_len(&f, id, n)) {
            Ok(url) => parts.push(PresignedPart {
                part_number: n,
                url,
                expires_at: csl_uploader_now_ms() + 600_000,
            }),
            Err(e) => return storage_err(e),
        }
    }
    f.counters
        .presigned_parts
        .fetch_add(parts.len() as u32, Ordering::Relaxed);
    Json(PresignPartsResponse { parts }).into_response()
}

fn csl_uploader_now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64
}

async fn complete(
    State(f): State<Arc<Fake>>,
    headers: HeaderMap,
    Path(id): Path<UploadId>,
    Json(req): Json<CompleteUploadRequest>,
) -> Response {
    if let Some(r) = authed(&headers) {
        return r;
    }
    f.counters.complete.fetch_add(1, Ordering::Relaxed);
    if let Some(r) = f.fault("complete") {
        return r;
    }
    let Some((key, sid, _, clip_id)) = lookup(&f, id) else {
        return err(404, "not_found", "unknown upload");
    };
    let parts: Vec<PartEtag> = req
        .parts
        .into_iter()
        .map(|p| PartEtag {
            part_number: p.part_number,
            etag: p.etag,
        })
        .collect();
    if let Err(e) = f.store.complete(&key, &sid, &parts).await {
        return storage_err(e);
    }
    f.sessions.lock().unwrap().remove(&id);
    f.clip_session.lock().unwrap().remove(&clip_id);
    let mut clip = f.clips.lock().unwrap().get(&clip_id).cloned().unwrap();
    clip.upload = UploadStatus::Uploaded { uploaded_at: 1 };
    Json(clip).into_response()
}

async fn abort(
    State(f): State<Arc<Fake>>,
    headers: HeaderMap,
    Path(id): Path<UploadId>,
) -> Response {
    if let Some(r) = authed(&headers) {
        return r;
    }
    f.counters.abort.fetch_add(1, Ordering::Relaxed);
    let Some((key, sid, _, clip_id)) = lookup(&f, id) else {
        return err(404, "not_found", "unknown upload");
    };
    if let Err(e) = f.store.abort(&key, &sid).await {
        return storage_err(e);
    }
    f.sessions.lock().unwrap().remove(&id);
    f.clip_session.lock().unwrap().remove(&clip_id);
    StatusCode::NO_CONTENT.into_response()
}
