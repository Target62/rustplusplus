//! Server-side object storage: Cloudflare R2 (S3 API) multipart orchestration and presigning.
//!
//! Owner: Agent 06 (Cloud & R2). The [`ObjectStore`] trait is the seam used by the backend
//! (Agent 08); its signatures were frozen for P1; T2.2b (Agent 08b) added the signed part length (SEC-006),
//! `list_parts_detailed`, `presign_put` (thumbnails) and GET response overrides (SEC-014).
//! The desktop never sees credentials: it only receives presigned URLs produced here.
// n-1: no FFI in this crate; the CLAUDE.md `unsafe` rule is compiler-enforced.
#![forbid(unsafe_code)]

use std::time::Duration;

mod config;
mod fetch;
mod keys;
#[cfg(feature = "test-util")]
mod memory;
mod plan;
mod r2;

pub use config::{R2Config, Secret, env};
pub use fetch::{ObjectDigest, StreamHasher, ranged_get, streaming_sha256, streaming_sha256_with};
pub use keys::{
    APPROVED_PREFIX, CLIPS_PREFIX, THUMBS_PREFIX, approved_object_key, clip_object_key,
    parse_clip_key, thumbnail_object_key, validate_object_key,
};
#[cfg(feature = "test-util")]
pub use memory::{InMemoryStore, ParsedUrl};
pub use plan::{
    DEFAULT_PART_SIZE, MAX_GET_URL_TTL, MAX_PART_SIZE, MAX_PART_URL_TTL, MAX_PARTS, MIN_PART_SIZE,
    PartPlan, clamp_get_ttl, clamp_part_ttl, plan_parts, plan_parts_with,
};
pub use r2::R2Store;

/// Result of a single uploaded part, as reported back by the client.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartEtag {
    pub part_number: u32,
    pub etag: String,
}

/// One uploaded part as reported by the provider's `ListParts` (SEC-006: sizes are checked
/// against the upload plan before completion).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartInfo {
    pub part_number: u32,
    pub etag: String,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObjectHead {
    pub size_bytes: u64,
    pub etag: Option<String>,
    pub content_type: Option<String>,
    /// Provider `Last-Modified` (for R2/S3: when the object was written/assembled). `None` when
    /// the provider did not send it or it could not be parsed.
    pub last_modified: Option<std::time::SystemTime>,
}

#[derive(Debug, thiserror::Error)]
pub enum StorageError {
    #[error("object or upload not found")]
    NotFound,
    #[error("invalid request: {0}")]
    InvalidRequest(String),
    #[error("storage backend error (status {status:?}): {message}")]
    Backend {
        status: Option<u16>,
        message: String,
    },
    #[error("transport error: {0}")]
    Transport(String),
}

/// Object store operations needed by CSL Capture. Implementations: `R2Store` (S3 API) and an
/// in-memory store for unit tests of dependants (test/dev only).
#[allow(async_fn_in_trait)]
pub trait ObjectStore: Send + Sync {
    /// Start a multipart upload; returns the provider's upload id.
    async fn create_multipart(&self, key: &str, content_type: &str)
    -> Result<String, StorageError>;
    /// Presigned `PUT` URL for one part (1-based `part_number`).
    ///
    /// SEC-006: `content_length` is the exact size this part must have (the planned part size,
    /// or the remainder for the last part). Implementations bind it into the URL (R2/S3: the
    /// `content-length` header is one of the SigV4 signed headers), so a `PUT` with any other
    /// length is rejected by the provider with a signature mismatch.
    fn presign_upload_part(
        &self,
        key: &str,
        upload_id: &str,
        part_number: u32,
        content_length: u64,
        ttl: Duration,
    ) -> Result<String, StorageError>;
    /// Parts already uploaded (for resume).
    async fn list_parts(&self, key: &str, upload_id: &str) -> Result<Vec<PartEtag>, StorageError>;
    /// Parts already uploaded, with their stored sizes (verification before completion).
    async fn list_parts_detailed(
        &self,
        key: &str,
        upload_id: &str,
    ) -> Result<Vec<PartInfo>, StorageError>;
    async fn complete_multipart(
        &self,
        key: &str,
        upload_id: &str,
        parts: &[PartEtag],
    ) -> Result<(), StorageError>;
    async fn abort_multipart(&self, key: &str, upload_id: &str) -> Result<(), StorageError>;
    /// Presigned `GET` URL (admin downloads / previews). SEC-014: for `.mp4` keys the URL pins
    /// `response-content-type=video/mp4` and `response-content-disposition=attachment`, for
    /// `.jpg` keys `response-content-type=image/jpeg` (inline; thumbnails).
    fn presign_get(&self, key: &str, ttl: Duration) -> Result<String, StorageError>;
    /// Presigned single-object `PUT` for small objects (thumbnails). `content_type` and
    /// `content_length` are signed, so the client must send exactly these header values.
    /// The TTL is clamped like part URLs (<= 15 min).
    fn presign_put(
        &self,
        key: &str,
        content_type: &str,
        content_length: u64,
        ttl: Duration,
    ) -> Result<String, StorageError>;
    async fn head(&self, key: &str) -> Result<Option<ObjectHead>, StorageError>;
    async fn delete(&self, key: &str) -> Result<(), StorageError>;
}
