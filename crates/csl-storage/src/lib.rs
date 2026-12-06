//! Server-side object storage: Cloudflare R2 (S3 API) multipart orchestration and presigning.
//!
//! Owner: Agent 06 (Cloud & R2). The [`ObjectStore`] trait is the seam used by the backend
//! (Agent 08); its signatures are frozen for P1 — propose changes via the agent report.
//! The desktop never sees credentials: it only receives presigned URLs produced here.

use std::time::Duration;

/// Result of a single uploaded part, as reported back by the client.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartEtag {
    pub part_number: u32,
    pub etag: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObjectHead {
    pub size_bytes: u64,
    pub etag: Option<String>,
    pub content_type: Option<String>,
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
    fn presign_upload_part(
        &self,
        key: &str,
        upload_id: &str,
        part_number: u32,
        ttl: Duration,
    ) -> Result<String, StorageError>;
    /// Parts already uploaded (for resume).
    async fn list_parts(&self, key: &str, upload_id: &str) -> Result<Vec<PartEtag>, StorageError>;
    async fn complete_multipart(
        &self,
        key: &str,
        upload_id: &str,
        parts: &[PartEtag],
    ) -> Result<(), StorageError>;
    async fn abort_multipart(&self, key: &str, upload_id: &str) -> Result<(), StorageError>;
    /// Presigned `GET` URL (admin downloads / previews).
    fn presign_get(&self, key: &str, ttl: Duration) -> Result<String, StorageError>;
    async fn head(&self, key: &str) -> Result<Option<ObjectHead>, StorageError>;
    async fn delete(&self, key: &str) -> Result<(), StorageError>;
}
