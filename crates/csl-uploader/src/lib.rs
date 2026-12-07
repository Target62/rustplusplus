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
//!
//! # `dev-loopback` guard (review R-08)
//!
//! The `dev-loopback` feature (http to loopback storage) is dev/test only. A build is rejected
//! when the feature is on and EITHER (a) `PROFILE == "release"` in `build.rs` (cargo sets this for
//! `release` and every custom profile inheriting it, even with debug assertions enabled), OR
//! (b) `debug_assertions` is off (the `compile_error!` below). Dev-profile builds and `cargo test`
//! (the self dev-dependency enables the feature) are allowed.
//!
//! `cargo test --release -p csl-uploader` is intentionally unsupported (R-13): the tests need the
//! feature, which a release build must never contain. Run csl-uploader tests in the dev profile.
// n-1: no FFI in this crate; the CLAUDE.md `unsafe` rule is compiler-enforced.
#![forbid(unsafe_code)]

// SEC-304c: http loopback upload storage is for debug builds against a local backend only
// (mirrors the desktop's SEC-211 guard). Release builds with the feature must not compile.
#[cfg(all(feature = "dev-loopback", not(debug_assertions)))]
compile_error!(
    "the `dev-loopback` feature of csl-uploader is dev only (http loopback upload storage); never build a release with it"
);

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
