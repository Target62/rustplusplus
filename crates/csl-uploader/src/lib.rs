//! Desktop upload client: resumable multipart uploads via presigned URLs, queue, bandwidth
//! limiting, dedupe.
//!
//! Owner: Agent 06 (Cloud & R2). No Tauri/UI dependency: the desktop core owns authentication
//! (it supplies a [`TokenProvider`]) and forwards [`UploadEvent`]s to the UI.
//!
//! Flow per clip (see ARCHITECTURE.md §8, ADR-0009): hash the file -> `POST /v1/clips`
//! (409 = already on the server, done) -> `POST /v1/clips/{id}/upload` (start or resume; the
//! response lists parts already stored) -> presigned part URLs in batches -> PUT parts directly
//! to R2 (2-4 concurrently, shared [`BandwidthLimiter`], retries with backoff, re-presign on
//! expiry) -> `POST /v1/uploads/{id}/complete`. Progress is persisted through an
//! [`UploadStateStore`] after every step so uploads survive restarts.
//!
//! The desktop never holds R2 credentials; it only ever sees presigned URLs.

mod backend;
mod config;
mod error;
mod limiter;
mod state;
mod transfer;
mod url_policy;
mod worker;

pub use backend::{BackendClient, RegisterOutcome, ReqwestBackend, TokenProvider};
pub use config::{AutoRetry, BackoffPolicy, UploaderConfig};
pub use error::{ApiReason, BackendError, StateError, UploadError};
pub use limiter::BandwidthLimiter;
pub use state::{
    InMemoryStateStore, JsonFileStateStore, UploadItem, UploadSession, UploadStateStore,
};
pub use transfer::sha256_file;
pub use url_policy::{UrlPolicy, UrlPolicyError, parse_host_list};
pub use worker::{QueueEntry, UploadEvent, UploadFailure, Uploader};
