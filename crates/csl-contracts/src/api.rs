//! REST DTOs shared by backend, desktop and admin dashboard. Endpoint list: API.md.
//! All endpoints are under `/v1`, JSON bodies, bearer-token auth unless marked public.
//! Errors use [`ApiError`].

use crate::clip::ClipMetadata;
use crate::ids::{ClipId, SteamId, UploadId, UserId};
use crate::time::UnixMillis;
use serde::{Deserialize, Serialize};

/// Uniform error body for every non-2xx response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiError {
    /// Machine readable, e.g. "unauthorized", "not_found", "validation_failed".
    pub code: String,
    pub message: String,
}

// ---------------------------------------------------------------- auth (device flow)

/// `POST /v1/auth/device` (public). The desktop starts a login; the user completes Steam
/// OpenID sign-in in their browser at `verification_url`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceAuthStart {
    pub device_code: String,
    /// Short code displayed in the app and the browser so the user can confirm the pairing.
    pub user_code: String,
    pub verification_url: String,
    pub expires_in_s: u32,
    pub poll_interval_s: u32,
}

/// `POST /v1/auth/device/token` (public) body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceTokenRequest {
    pub device_code: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum DeviceTokenResponse {
    Pending,
    Expired,
    Denied,
    Complete { tokens: TokenPair },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenPair {
    pub access_token: String,
    pub access_expires_at: UnixMillis,
    /// Rotating refresh token; store in the OS credential vault (Windows Credential Manager).
    pub refresh_token: String,
}

/// `POST /v1/auth/refresh` (public) body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefreshRequest {
    pub refresh_token: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Player,
    Editor,
    Admin,
}

/// `GET /v1/me`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Me {
    pub user_id: UserId,
    pub steam_id: SteamId,
    pub display_name: String,
    #[serde(default)]
    pub avatar_url: Option<String>,
    pub roles: Vec<Role>,
    /// Linked CSL (8v8.gg) account, when the CSL directory integration is available.
    #[serde(default)]
    pub csl_account: Option<CslAccountLink>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CslAccountLink {
    pub csl_player_id: String,
    pub display_name: String,
    #[serde(default)]
    pub team_name: Option<String>,
    pub linked_at: UnixMillis,
}

// ---------------------------------------------------------------- clips & uploads

/// `POST /v1/clips` — register clip metadata before uploading. Idempotent on `id`.
/// `sha256` + `size_bytes` are used to detect duplicates (`409` with existing clip id).
pub type RegisterClipRequest = ClipMetadata;

/// `POST /v1/clips/{id}/upload` — start (or resume) a multipart upload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateUploadRequest {
    pub size_bytes: u64,
    pub sha256: String,
    pub content_type: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateUploadResponse {
    pub upload_id: UploadId,
    pub clip_id: ClipId,
    /// Every part except the last has exactly this size.
    pub part_size: u64,
    pub part_count: u32,
    /// Parts already uploaded (when resuming) — skip these.
    #[serde(default)]
    pub completed_parts: Vec<CompletedPart>,
}

/// `POST /v1/uploads/{upload_id}/parts` — get short-lived presigned URLs for some parts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PresignPartsRequest {
    pub part_numbers: Vec<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PresignedPart {
    /// 1-based, as in S3.
    pub part_number: u32,
    /// HTTP `PUT` this URL with exactly the part's bytes. No credentials needed.
    pub url: String,
    pub expires_at: UnixMillis,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PresignPartsResponse {
    pub parts: Vec<PresignedPart>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompletedPart {
    pub part_number: u32,
    /// ETag header returned by R2 for the part PUT (quotes preserved).
    pub etag: String,
}

/// `POST /v1/uploads/{upload_id}/complete`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompleteUploadRequest {
    pub parts: Vec<CompletedPart>,
}

// `DELETE /v1/uploads/{upload_id}` aborts the multipart upload (no body).

// ---------------------------------------------------------------- time sync

/// `GET /v1/time` (public)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerTime {
    pub server_time_ms: UnixMillis,
}

// ---------------------------------------------------------------- pagination

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Page<T> {
    pub items: Vec<T>,
    /// Opaque cursor for the next page; `None` when exhausted.
    #[serde(default)]
    pub next_cursor: Option<String>,
}
