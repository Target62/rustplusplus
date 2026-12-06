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

// ---------------------------------------------------------------- admin (editor / admin roles)
//
// Added by Agent 08 (additive, non-breaking). Endpoints: API.md §Admin.

use crate::ids::{MatchId, ServerId, TournamentId};
use crate::telemetry::{Region, TeamFormat};

/// Editorial review state of a clip.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewStatus {
    Pending,
    Approved,
    Rejected,
    NeedsEdit,
}

/// One row of the editor queue (`GET /v1/admin/highlights`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AdminClipItem {
    /// Full clip metadata (`local_path` is never present).
    pub clip: ClipMetadata,
    pub owner_steam_id: SteamId,
    pub owner_display_name: String,
    /// Whether the highlight's events were confirmed against server telemetry.
    pub verified: bool,
    pub review_status: ReviewStatus,
    #[serde(default)]
    pub review_note: Option<String>,
    #[serde(default)]
    pub assigned_editor: Option<UserId>,
    #[serde(default)]
    pub tournament_name: Option<String>,
}

/// `POST /v1/admin/clips/{id}/review`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewRequest {
    pub status: ReviewStatus,
    #[serde(default)]
    pub note: Option<String>,
}

/// `POST /v1/admin/clips/{id}/assign`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssignRequest {
    pub editor_user_id: UserId,
}

/// `GET /v1/admin/clips/{id}/download`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DownloadUrl {
    pub url: String,
    pub expires_at: UnixMillis,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Collection {
    pub id: uuid::Uuid,
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    pub created_by: Option<UserId>,
    pub created_at: UnixMillis,
    pub item_count: u32,
}

/// `POST /v1/admin/collections`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateCollectionRequest {
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
}

/// `POST /v1/admin/collections/{id}/items`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddCollectionItemRequest {
    pub clip_id: ClipId,
    /// Position in the collection (0-based); appended when omitted.
    #[serde(default)]
    pub position: Option<u32>,
}

/// `GET /v1/admin/collections/{id}` — collection with its clips in order.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CollectionDetail {
    pub collection: Collection,
    pub items: Vec<AdminClipItem>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorageByUser {
    pub user_id: UserId,
    pub display_name: String,
    pub clips: u64,
    pub bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorageByDay {
    /// `YYYY-MM-DD` (UTC) of upload completion.
    pub day: String,
    pub clips: u64,
    pub bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorageByStatus {
    pub review_status: ReviewStatus,
    pub clips: u64,
    pub bytes: u64,
}

/// `GET /v1/admin/storage`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorageAnalytics {
    pub total_clips: u64,
    pub uploaded_clips: u64,
    pub total_bytes: u64,
    pub verified_clips: u64,
    pub uploads_in_progress: u64,
    pub uploads_aborted: u64,
    pub by_review_status: Vec<StorageByStatus>,
    pub top_users: Vec<StorageByUser>,
    /// Last 30 days, oldest first, only days with uploads.
    pub by_day: Vec<StorageByDay>,
}

/// `POST /v1/admin/servers`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegisterServerRequest {
    pub name: String,
    pub region: Region,
}

/// Response of `POST /v1/admin/servers` and `POST /v1/admin/servers/{id}/rotate`.
/// `secret` is shown exactly once; the HMAC key is the UTF-8 bytes of this string.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerSecret {
    pub server_id: ServerId,
    pub secret: String,
}

/// `GET /v1/admin/servers` (never contains the secret).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GameServerInfo {
    pub server_id: ServerId,
    pub name: String,
    pub region: Region,
    pub active: bool,
    pub created_at: UnixMillis,
    #[serde(default)]
    pub rotated_at: Option<UnixMillis>,
    #[serde(default)]
    pub last_seen_at: Option<UnixMillis>,
}

/// `{accepted, duplicates}` response of `POST /v1/telemetry/batch`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelemetryAck {
    pub accepted: u32,
    pub duplicates: u32,
}

/// `GET /v1/admin/users`, `GET /v1/admin/users/{id}/roles`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminUser {
    pub user_id: UserId,
    pub steam_id: SteamId,
    pub display_name: String,
    #[serde(default)]
    pub avatar_url: Option<String>,
    pub roles: Vec<Role>,
    pub created_at: UnixMillis,
    pub last_login_at: UnixMillis,
}

/// `POST /v1/admin/users/{id}/roles` — replaces the user's role set (`player` is implicit and
/// always present).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetRolesRequest {
    pub roles: Vec<Role>,
}

/// `GET /v1/admin/tournaments`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminTournament {
    pub id: TournamentId,
    pub name: String,
    pub match_count: u32,
    pub created_at: UnixMillis,
}

/// `GET /v1/admin/matches`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminMatch {
    pub id: MatchId,
    pub server_id: ServerId,
    pub format: TeamFormat,
    pub region: Region,
    #[serde(default)]
    pub tournament_id: Option<TournamentId>,
    #[serde(default)]
    pub tournament_name: Option<String>,
    #[serde(default)]
    pub external_ref: Option<String>,
    /// `live` or `ended`.
    pub status: String,
    pub started_at: UnixMillis,
    #[serde(default)]
    pub ended_at: Option<UnixMillis>,
    pub teams: Vec<AdminMatchTeam>,
    pub clip_count: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminMatchTeam {
    pub team_key: String,
    pub name: String,
    pub score: u32,
}
