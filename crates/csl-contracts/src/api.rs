//! REST DTOs shared by backend, desktop and admin dashboard. Endpoint list: API.md.
//! All endpoints are under `/v1`, JSON bodies, bearer-token auth unless marked public.
//! Errors use [`ApiError`].

use crate::clip::{AudioTrackInfo, ClipMetadata, MatchContext, UploadStatus, VideoInfo};
use crate::highlight::{Highlight, HighlightKind, HighlightSource};
use crate::ids::{ClipId, HighlightId, SteamId, UploadId, UserId};
use crate::time::UnixMillis;
use serde::{Deserialize, Serialize};

/// Uniform error body for every non-2xx response. Endpoints may add extra fields (e.g.
/// [`ClipConflict`]); clients ignore fields they do not know.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiError {
    /// Machine readable; one of [`ApiErrorCode`] (kept a plain string on the wire so that new
    /// codes never break older clients; use [`ApiError::kind`] to match).
    pub code: String,
    pub message: String,
}

impl ApiError {
    pub fn new(code: ApiErrorCode, message: impl Into<String>) -> Self {
        Self {
            code: code.as_str().to_owned(),
            message: message.into(),
        }
    }
    /// Typed view of [`ApiError::code`]; unknown codes map to [`ApiErrorCode::Unknown`].
    pub fn kind(&self) -> ApiErrorCode {
        ApiErrorCode::from_code(&self.code)
    }
}

/// Error codes used in [`ApiError::code`] and [`crate::realtime::ServerMessage::Error`]
/// (C-15). Serializes as the snake_case string; unknown strings deserialize as `Unknown`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApiErrorCode {
    /// 400 — malformed or out-of-range input.
    ValidationFailed,
    /// 401 — missing/invalid/expired credentials (bearer token or telemetry signature).
    Unauthorized,
    /// 403 — authenticated but not allowed.
    Forbidden,
    /// 403 — a sensitive staff action (role change, server secret operation) needs a session
    /// that started recently; sign in again and retry. The body also carries
    /// `reauth_window_s`. Added in T2.8 (F-25); older clients decode it as `Unknown` (403).
    ReauthRequired,
    /// 404 — unknown resource, or one the caller may not see (no existence oracle).
    NotFound,
    /// 409 — state conflict (e.g. clip id owned by someone else).
    Conflict,
    /// 409 — `POST /v1/clips`: same content already registered; body is [`ClipConflict`].
    DuplicateClip,
    /// 413 — body or clip too large / quota exceeded.
    TooLarge,
    /// 429 — rate limited; honour `Retry-After`.
    RateLimited,
    /// Legacy (T1.08): device-token polling too fast as HTTP 429. Since ADR-0011 the backend
    /// answers `200 DeviceTokenResponse::SlowDown` instead; kept so old bodies still match.
    SlowDown,
    /// 502 — object storage failed.
    StorageError,
    /// 500.
    Internal,
    /// A code this build does not know.
    #[serde(other)]
    Unknown,
}

impl ApiErrorCode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ValidationFailed => "validation_failed",
            Self::Unauthorized => "unauthorized",
            Self::Forbidden => "forbidden",
            Self::ReauthRequired => "reauth_required",
            Self::NotFound => "not_found",
            Self::Conflict => "conflict",
            Self::DuplicateClip => "duplicate_clip",
            Self::TooLarge => "too_large",
            Self::RateLimited => "rate_limited",
            Self::SlowDown => "slow_down",
            Self::StorageError => "storage_error",
            Self::Internal => "internal",
            Self::Unknown => "unknown",
        }
    }
    pub fn from_code(code: &str) -> Self {
        serde_json::from_value(serde_json::Value::String(code.to_owned())).unwrap_or(Self::Unknown)
    }
}

impl std::fmt::Display for ApiErrorCode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The optional `reason` field of an [`ApiError`] body (API.md §1; review m-25, T2.15). It
/// refines `code` for clients whose behaviour depends on it (retry classification of the
/// uploader). On the wire a plain snake_case string next to `code` and `message`; unknown
/// strings deserialize as [`ApiReason::Unknown`], so new reasons never break older clients.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApiReason {
    /// `413 too_large`: the account's stored-bytes quota is used up.
    QuotaExceeded,
    /// `429 rate_limited`: the per-24 h upload cap is reached (`Retry-After`).
    DailyUploadCap,
    /// `429 rate_limited`: the server's global in-flight upload cap is full; retry after
    /// `Retry-After` (T2.8, F-25). Waiting is expected.
    UploadCapacity,
    /// `400 validation_failed` on upload complete: the object is not an MP4 (F-25). Permanent.
    NotMp4,
    /// `409 conflict`: the clip was quarantined after a sha256 mismatch (T2.9, F-27).
    /// Permanent; delete and re-register.
    Quarantined,
    /// A reason this build does not know.
    #[serde(other)]
    Unknown,
}

impl ApiReason {
    /// Every reason this build knows (not `Unknown`).
    pub const ALL: [Self; 5] = [
        Self::QuotaExceeded,
        Self::DailyUploadCap,
        Self::UploadCapacity,
        Self::NotMp4,
        Self::Quarantined,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::QuotaExceeded => "quota_exceeded",
            Self::DailyUploadCap => "daily_upload_cap",
            Self::UploadCapacity => "upload_capacity",
            Self::NotMp4 => "not_mp4",
            Self::Quarantined => "quarantined",
            Self::Unknown => "unknown",
        }
    }

    /// Typed view of a wire string; unknown strings map to [`ApiReason::Unknown`].
    pub fn from_reason(reason: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|r| r.as_str() == reason)
            .unwrap_or(Self::Unknown)
    }
}

impl std::fmt::Display for ApiReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Only the optional `reason` of an error body, for clients that decode [`ApiError`] and the
/// reason separately (`ApiError` itself stays `{code, message}` so existing struct literals and
/// older peers are unaffected).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiErrorReason {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<ApiReason>,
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

/// `POST /v1/auth/device/token` response (always HTTP 200 unless the request itself is bad or
/// rate limited per IP).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum DeviceTokenResponse {
    Pending,
    /// Polling too fast (RFC 8628 `slow_down`, F-08c): wait `interval_s` seconds between
    /// polls from now on (the server raised the interval).
    SlowDown {
        interval_s: u32,
    },
    Expired,
    Denied,
    Complete {
        tokens: TokenPair,
    },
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

/// `POST /v1/clips` — register clip metadata before uploading (ADR-0011, C-5).
///
/// A dedicated DTO, not [`ClipMetadata`]: it has **no** `owner` (the backend takes the owner
/// from the bearer token), **no** `local_path` (privacy: the user's paths never leave the
/// machine) and **no** `upload`/`favorite` (server/local state). `sha256` is required.
///
/// Answers: `201` [`ClipMetadata`] (registered), `200` [`ClipMetadata`] (same `id` already
/// registered by the same user — idempotent), `409` [`ClipConflict`] with code
/// `duplicate_clip` (same `sha256` already registered by this user: do not upload again),
/// `409` [`ApiError`] `conflict` (the `id` belongs to another user).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RegisterClipRequest {
    pub id: ClipId,
    pub created_at: UnixMillis,
    pub title: String,
    pub duration_ms: u64,
    pub video: VideoInfo,
    #[serde(default)]
    pub audio_tracks: Vec<AudioTrackInfo>,
    pub size_bytes: u64,
    /// Lowercase hex SHA-256 of the file (64 chars).
    pub sha256: String,
    /// ADR-0014 (SEC-002): the server-authored highlight this clip was saved for — the `id` of
    /// the highlight received in `ServerMessage::HighlightDetected`. The backend copies kinds,
    /// score, window and match context from **its own** row and marks the clip verified only if
    /// that highlight belongs to the caller's SteamID. Nothing the client says about the
    /// highlight's content is trusted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub highlight_id: Option<HighlightId>,
    /// Hotkey ("clip that") clips: a client-authored highlight. `source` must be `manual` and
    /// every kind `manual` ([`RegisterClipRequest::validate_highlight`]); it is never verified.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manual_highlight: Option<Highlight>,
    /// **Deprecated** pre-ADR-0014 field (`"highlight"`, a full client highlight). Accepted for
    /// one release, never serialized: a telemetry-sourced one only contributes its `id` (as
    /// [`RegisterClipRequest::highlight_id`]), a manual one is treated as `manual_highlight`.
    #[serde(default, rename = "highlight", skip_serializing)]
    pub legacy_highlight: Option<Highlight>,
    /// Claimed match; kept only if the owner is on that match's roster.
    #[serde(default)]
    pub match_context: Option<MatchContext>,
    #[serde(default)]
    pub tags: Vec<String>,
}

impl RegisterClipRequest {
    /// Build the wire request from a local library entry (drops `owner`, `local_path`,
    /// `upload`, `favorite`). A telemetry highlight becomes a `highlight_id` reference, a manual
    /// one is sent as `manual_highlight`.
    pub fn from_clip(clip: &ClipMetadata, sha256: impl Into<String>) -> Self {
        let (highlight_id, manual_highlight) = match &clip.highlight {
            Some(h) if h.source == HighlightSource::Manual => (None, Some(h.clone())),
            Some(h) => (Some(h.id), None),
            None => (None, None),
        };
        Self {
            id: clip.id,
            created_at: clip.created_at,
            title: clip.title.clone(),
            duration_ms: clip.duration_ms,
            video: clip.video.clone(),
            audio_tracks: clip.audio_tracks.clone(),
            size_bytes: clip.size_bytes,
            sha256: sha256.into(),
            highlight_id,
            manual_highlight,
            legacy_highlight: None,
            match_context: clip.match_context.clone(),
            tags: clip.tags.clone(),
        }
    }

    /// The server highlight this clip references: `highlight_id`, else the `id` of a deprecated
    /// telemetry-sourced `highlight`.
    pub fn effective_highlight_id(&self) -> Option<HighlightId> {
        self.highlight_id.or_else(|| {
            self.legacy_highlight
                .as_ref()
                .filter(|h| h.source != HighlightSource::Manual)
                .map(|h| h.id)
        })
    }

    /// The client-authored manual highlight: `manual_highlight`, else a deprecated manual
    /// `highlight`.
    pub fn effective_manual_highlight(&self) -> Option<&Highlight> {
        self.manual_highlight.as_ref().or_else(|| {
            self.legacy_highlight
                .as_ref()
                .filter(|h| h.source == HighlightSource::Manual)
        })
    }

    /// ADR-0014: a client may only author `manual` highlights (source and every kind).
    pub fn validate_highlight(&self) -> Result<(), &'static str> {
        if let Some(h) = &self.manual_highlight
            && h.source != HighlightSource::Manual
        {
            return Err("manual_highlight.source must be manual");
        }
        if let Some(h) = self.effective_manual_highlight()
            && (h.kinds.is_empty() || h.kinds.iter().any(|k| *k != HighlightKind::Manual))
        {
            return Err("manual_highlight.kinds must all be manual");
        }
        Ok(())
    }

    /// Server side: the metadata to store for `owner` (not uploaded yet, no local path). The
    /// highlight is the (unverified) manual one; the backend replaces it with its own row when
    /// [`RegisterClipRequest::effective_highlight_id`] resolves.
    pub fn into_clip_metadata(self, owner: UserId) -> ClipMetadata {
        let highlight = self.effective_manual_highlight().cloned();
        ClipMetadata {
            id: self.id,
            owner: Some(owner),
            created_at: self.created_at,
            title: self.title,
            duration_ms: self.duration_ms,
            video: self.video,
            audio_tracks: self.audio_tracks,
            size_bytes: self.size_bytes,
            sha256: Some(self.sha256),
            highlight,
            match_context: self.match_context,
            local_path: None,
            upload: UploadStatus::NotUploaded,
            favorite: false,
            tags: self.tags,
        }
    }
}

/// `409` body of `POST /v1/clips` when the same content is already registered (F-06a). A
/// superset of [`ApiError`] (`code` = `duplicate_clip`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClipConflict {
    pub code: String,
    pub message: String,
    /// The already registered clip with the same `sha256` (same owner).
    pub existing_clip_id: ClipId,
    /// Its metadata, when the server includes it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub existing: Option<ClipMetadata>,
}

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

/// `GET /health` (public, no `/v1` prefix).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Health {
    /// `"ok"`.
    pub status: String,
}

// ---------------------------------------------------------------- pagination

/// Default and maximum `limit` of cursor-paginated endpoints.
pub const DEFAULT_PAGE_LIMIT: u32 = 50;
pub const MAX_PAGE_LIMIT: u32 = 200;

/// Query parameters of every cursor-paginated `GET` (`?cursor=&limit=`). Endpoints add their
/// own filters next to these.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageQuery {
    /// Opaque cursor from a previous [`Page::next_cursor`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    /// Page size; default [`DEFAULT_PAGE_LIMIT`], clamped to `1..=MAX_PAGE_LIMIT`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

impl PageQuery {
    pub fn effective_limit(&self) -> u32 {
        self.limit
            .unwrap_or(DEFAULT_PAGE_LIMIT)
            .clamp(1, MAX_PAGE_LIMIT)
    }
}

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

/// F-27: state of the server-side check of a clip's client-declared `sha256` against the
/// bytes in object storage (asynchronous; see API.md "Upload integrity").
///
/// Until a clip is `verified`, its `sha256` is only what the uploading client declared.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Sha256Verification {
    /// Not checked yet (not uploaded yet, queued, or being retried after a storage error).
    #[default]
    Pending,
    /// The stored object hashes to the declared `sha256`.
    Verified,
    /// The stored object does **not** hash to the declared `sha256`: the clip is quarantined
    /// (object deleted; hidden from the queue, collections and downloads).
    Mismatch,
    /// The check could not be completed after its retries (storage errors, object missing).
    /// The declared hash stays unverified; operators may re-queue it.
    Error,
    /// A state this build does not know (sent by a newer backend).
    #[serde(other)]
    Unknown,
}

/// SEC-305: how the server's own read of an uploaded file's audio track names ended
/// ([`FileAudioCheck::outcome`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileAudioCheckOutcome {
    /// Every track's `hdlr` box was read; [`FileAudioCheck::contains_private_audio`] is set.
    Checked,
    /// `moov` is larger than the server's 16 MiB buffer cap (or has unknown length): not read.
    /// Since T2.39 a non-faststart file (`moov` after the media data) is read, not this.
    BeyondScanLimit,
    /// The object has no top-level `moov` box (including a box that runs to the end of the file).
    NoMoov,
    /// The object ends inside a box, or a box claims more bytes than the object has.
    Truncated,
    /// A box length or structure is invalid (or too many tracks).
    Malformed,
    /// An outcome this build does not know (sent by a newer backend). Use
    /// [`FileAudioCheck::contains_private_audio`] as given.
    #[serde(other)]
    Unknown,
}

/// SEC-305 (ADR-0013 amendment 3): the server's own check of an uploaded clip's audio tracks,
/// read from the stored MP4's `hdlr` names with [`crate::audio_names`] — as opposed to the
/// client-declared [`crate::clip::AudioTrackInfo::sources`]. **Staff-only** (admin queue); never
/// part of a player-facing type. The backend records it and warns; it never rejects a clip on it.
///
/// Build it with [`FileAudioCheck::from_audio_track_names`] or [`FileAudioCheck::unreadable`];
/// combine it with the declared flag with [`FileAudioCheck::effective_contains_private_audio`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileAudioCheck {
    pub outcome: FileAudioCheckOutcome,
    /// What the file says: `Some(true)` when any audio track's name is private or unrecognised
    /// (fail closed), `Some(false)` when every audio track is recognised and clean (or there is
    /// no audio track). `None` = could not tell (any outcome other than `checked`).
    #[serde(default)]
    pub contains_private_audio: Option<bool>,
    /// The file may carry private audio but the client's declaration said it does not
    /// (`contains_private_audio == Some(true)` while the declared tracks are clean). The server
    /// logs a warning; the dashboard shows "declared vs found". Always `false` unless `checked`.
    #[serde(default)]
    pub declared_understates: bool,
    /// Audio tracks whose name is not in the recorder's vocabulary
    /// ([`crate::audio_names::AudioNameClass::Unrecognised`]); each counts as private. `0` unless
    /// `checked`.
    #[serde(default)]
    pub unrecognised_tracks: u32,
}

impl FileAudioCheck {
    /// The result of a successful read. `audio_track_names` are the `hdlr` names of the file's
    /// **audio** (`soun`) tracks only, each cut at its first NUL; `declared_private` is the
    /// client-declared flag ([`crate::clip::tracks_may_contain_private_audio`] on the
    /// registered tracks).
    pub fn from_audio_track_names<'a>(
        declared_private: bool,
        audio_track_names: impl IntoIterator<Item = &'a str>,
    ) -> Self {
        use crate::audio_names::{AudioNameClass, classify_audio_handler_name};
        let mut found = false;
        let mut unrecognised: u32 = 0;
        for name in audio_track_names {
            let class = classify_audio_handler_name(name);
            found |= class.may_contain_private_audio();
            if class == AudioNameClass::Unrecognised {
                unrecognised = unrecognised.saturating_add(1);
            }
        }
        Self {
            outcome: FileAudioCheckOutcome::Checked,
            contains_private_audio: Some(found),
            declared_understates: found && !declared_private,
            unrecognised_tracks: unrecognised,
        }
    }

    /// The file could not be read (`outcome` other than `checked`): nothing is known.
    pub fn unreadable(outcome: FileAudioCheckOutcome) -> Self {
        Self {
            outcome,
            contains_private_audio: None,
            declared_understates: false,
            unrecognised_tracks: 0,
        }
    }

    /// The effective flag ([`AdminClipItem::contains_private_audio`]): **declared OR found**.
    /// A check that could not tell (or is absent) leaves the declared value.
    pub fn effective_contains_private_audio(
        declared_private: bool,
        check: Option<&FileAudioCheck>,
    ) -> bool {
        declared_private || check.is_some_and(|c| c.contains_private_audio == Some(true))
    }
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
    /// Short-lived (<= 10 min) presigned `GET` of the clip's JPEG thumbnail
    /// (`thumbs/{user_id}/{clip_id}.jpg`); absent when the owner has not uploaded one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thumbnail_url: Option<String>,
    /// Display name of `assigned_editor` (editors cannot read the admin-only user list).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assigned_editor_name: Option<String>,
    /// F-27 (additive): whether `clip.sha256` was checked against the stored bytes. Absent in
    /// responses of older backends (= `pending`).
    #[serde(default)]
    pub sha256_verification: Sha256Verification,
    /// F-27 (additive): when the clip was quarantined (declared `sha256` did not match the
    /// stored bytes; the object was deleted). Omitted when not quarantined.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quarantined_at: Option<UnixMillis>,
    /// F-53 (additive, ADR-0013 amendment): the registered audio tracks may carry Voice or
    /// Microphone audio ([`AudioTrackInfo::may_contain_private_audio`] on any track: a Voice or
    /// Microphone track, or a Mix whose `sources` are unknown or include them). Staff-visible
    /// only; the backend records it and never rejects on it (the user may have opted in to
    /// upload voice tracks). Omitted when `false`; absent from older backends = `false`.
    ///
    /// SEC-305 (T2.32): this stays the **effective** flag — declared OR found by
    /// [`AdminClipItem::file_audio_check`] ([`FileAudioCheck::effective_contains_private_audio`]).
    #[serde(default, skip_serializing_if = "is_false")]
    pub contains_private_audio: bool,
    /// SEC-305 (additive, T2.32, staff-only): the server's own check of the stored file's audio
    /// track names. Omitted when the file was not checked: not uploaded yet, check pending,
    /// object gone, clip checked before this field existed, or an older backend.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_audio_check: Option<FileAudioCheck>,
}

fn is_false(b: &bool) -> bool {
    !*b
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
    /// Uploaded clips whose declared sha256 is still `pending` verification (T2.15, m-4).
    /// Additive: missing reads as 0.
    #[serde(default)]
    pub sha256_pending: u64,
    /// `uploaded_at` (Unix ms) of the oldest of those clips; absent when there is none. The
    /// verifier runs every minute by default, so an age of more than a few minutes means it is
    /// not running (disabled, or failing on every instance): alert on it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256_oldest_pending_at: Option<i64>,
    /// Maintenance job runs that panicked (F-58, additive; missing reads as 0). In the default
    /// `single` cluster mode: this process's own count since it started, reset on restart. In
    /// `CSL_CLUSTER_MODE=postgres` (ADR-0018 Decision 7): the sum over live instances
    /// (`api_instances` rows seen within 60 s on the database clock, the same window as
    /// [`ClusterHealth::live_instances`]), so a restarted or departed instance's count drops
    /// out. In both modes a decrease means a restart, not a recovery; any increase is worth an
    /// alert.
    #[serde(default)]
    pub maintenance_job_panics: u64,
    /// Cluster health (ADR-0018 Decision 7, RE-7). Present only in `CSL_CLUSTER_MODE=postgres`;
    /// absent in the default `single` mode, so `single`-mode payloads are byte-identical to
    /// those before it existed. Additive under ADR-0003: older readers ignore it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cluster: Option<ClusterHealth>,
}

/// The optional `cluster` object of [`StorageAnalytics`] and
/// [`crate::monitoring::MonitoringStorageHealth`] (ADR-0018 Decision 7, RE-7; T2.101).
/// Aggregate health of the API instances sharing one database, as ADR-0016 requires of monitor
/// views: no user, server or instance identity. Every value is cluster-wide, read from the
/// database, so any instance gives the same answer (up to the moment it is read);
/// `notify_queue_ppm` is wider still, server-wide. Times are measured on the database clock.
///
/// Additive: a reader ignores fields it does not know. The non-`Option` fields are always
/// present when the object is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClusterHealth {
    /// `api_instances` rows whose `last_seen_at` is less than 60 s old, the answering instance
    /// included (the same window as the summed `maintenance_job_panics`).
    pub live_instances: u32,
    /// A live `api_instances` row lists the `engine` role **and** its `leader_pid` holds the
    /// engine lock in `pg_locks` (`granted`, `database` = the current database). A lock held by
    /// a squatter, or a row whose pid does not hold the lock, is `false` (RE-16). Alert after
    /// 2 min of `false`.
    pub engine_leader_present: bool,
    /// The same rule for the `maintenance` role and its lock (RE-16). Alert after 2 min of
    /// `false`.
    pub maintenance_leader_present: bool,
    /// Age in seconds of the oldest enabled maintenance-leader job (Decision 5): the time since
    /// its `maintenance_runs.last_success_at`, or, for a job without a row yet, the current
    /// maintenance leader's tenure (`now − maintenance_since`). Disabled jobs (interval `0`)
    /// are left out. Absent when no enabled job has an age: every job is disabled, or no job
    /// has a row and there is no maintenance leader.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oldest_job_age_s: Option<u64>,
    /// Enabled maintenance-leader jobs whose age (as in `oldest_job_age_s`) is more than 3 × the
    /// job's own interval: the Decision 5 alert condition, counted on the server because the
    /// intervals differ per job (T2.101). A job without an age is not counted. Alert when > 0.
    pub stale_jobs: u32,
    /// Maintenance-leader jobs whose interval is `0`. Reported, never healthy (Decision 5).
    pub disabled_jobs: u32,
    /// Seconds since the engine leader last wrote `engine_stats_snapshots.written_at`. The
    /// counters in that row are at least 60 s older still (SEC-307); this is the age of the
    /// write, not of the data. Absent when there is no row (no engine leader has written yet,
    /// or no highlight engine is attached). Alert above 120 s.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub engine_stats_age_s: Option<u64>,
    /// `pg_notification_queue_usage()` in parts per million, rounded up (so a non-empty queue
    /// never reads 0), `0..=1_000_000`. An integer because this type derives `Eq`.
    /// **Server-wide** (ADR-0018 T2.110): PostgreSQL has one notification queue per server,
    /// shared by every database on it, so the value includes other databases' traffic and is
    /// not this deployment's alone. It is still the right alert input, because a full queue
    /// fails this deployment's `NOTIFY` commits whichever database filled it. Alert above
    /// 10,000 (1 %) and on growth sustained for 5 min.
    pub notify_queue_ppm: u32,
    /// `true` when the `config_fp` or the `key_check` of two live `api_instances` rows differ
    /// (Decision 7). Which one differs is in the `error` log, not here.
    pub config_mismatch: bool,
}

/// Highlight-engine ingest counters (T2.15, F-34). Counted since the engine for that game
/// server was created; they survive restarts through the engine snapshot. Served at least 60 s
/// old (SEC-307) in both cluster modes:
/// * default `single` mode: the counters of this process's own engine, 60–75 s old for a
///   steady poller. One instance runs in this mode (ADR-0018).
/// * `CSL_CLUSTER_MODE=postgres` (ADR-0018 Decision 7): every instance serves the engine
///   leader's counters from its stats row in the database, so every instance gives the same
///   answer, 60–85 s old for a steady poller. After a leader change the answer is the empty
///   result for the first 60 s. The restore replay after a leader change is not counted, so
///   events that arrive while no engine leader exists are missing from them (R105-10: about
///   45 s of a server's ingest per failover at most on a direct connection; ADR-0018 T2.110).
///
/// Counters can come out low, never high. Additive; unknown fields are ignored and missing ones
/// read as 0.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HighlightEngineCounters {
    /// Events handed to the engine.
    pub received: u64,
    /// Events accepted into the reorder buffer.
    pub accepted: u64,
    /// Events whose `occurred_at` is implausibly far from their batch's receive time (too old
    /// or too far in the future); `ignored_stale` is the too-old subset.
    pub ignored_clock: u64,
    /// Events older than `max_event_age_ms` at receive time (e.g. a plugin replaying spilled
    /// telemetry after a long outage). A dropped `match_started` loses that match's highlights:
    /// alert on any increase.
    pub ignored_stale: u64,
    /// Events behind the engine's processing frontier.
    pub ignored_late: u64,
    /// Events already seen (event-id dedupe).
    pub ignored_duplicate: u64,
    /// Kill events outside an active match.
    pub ignored_outside_match: u64,
    /// Highlights not yet final.
    pub pending: u64,
}

/// One game server's highlight engine in [`TelemetryEngineStats`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerEngineCounters {
    pub server_id: ServerId,
    #[serde(flatten)]
    pub counters: HighlightEngineCounters,
}

/// `GET /v1/admin/stats/telemetry` (admin; T2.15, F-34): highlight-engine health. Where the
/// numbers come from in each cluster mode, and how old they are, is on
/// [`HighlightEngineCounters`]; in `postgres` mode "all engines" are the engine leader's.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelemetryEngineStats {
    /// The engine's `max_event_age_ms` (`CSL_HIGHLIGHT_MAX_EVENT_AGE_MS`).
    pub max_event_age_ms: i64,
    /// Sum over `servers`.
    pub totals: HighlightEngineCounters,
    /// Ordered by server id.
    #[serde(default)]
    pub servers: Vec<ServerEngineCounters>,
    /// T2.21 (additive): matches / scrim sessions closed after `match_idle_timeout_ms` without
    /// an event, summed over all engines. Absent from older servers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expired_matches: Option<u64>,
    /// T2.21 (additive): sizes of the state the engines retain, summed over all engines.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<EngineStateSummary>,
}

/// Retained highlight-engine state, summed over all engines (`TelemetryEngineStats::state`).
/// A steadily growing value with no traffic indicates a state leak.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct EngineStateSummary {
    pub servers: u64,
    pub matches: u64,
    pub ended_matches: u64,
    pub scrims: u64,
    pub players: u64,
    pub pending: u64,
    pub buffered: u64,
    pub dedupe_ids: u64,
    pub bound_match_ids: u64,
    pub floors: u64,
}

/// `POST /v1/admin/servers`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegisterServerRequest {
    pub name: String,
    /// Strict: an unknown region is a `400`, not a silent `other` (ADR-0011).
    #[serde(deserialize_with = "Region::deserialize_strict")]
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

/// `200` response of `POST /v1/telemetry/batch`, also for (partially) replayed batches.
/// `accepted + duplicates + ignored == events.len()`. Semantics: `csl_contracts::telemetry`
/// module docs and ADR-0011.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelemetryAck {
    /// Newly stored and processed.
    pub accepted: u32,
    /// Already seen (`event_id` or `(epoch, seq)`); dropped.
    pub duplicates: u32,
    /// Not stored: unknown event kind (newer plugin) or `seq` outside the replay window.
    /// Absent in pre-ADR-0011 answers (= 0).
    #[serde(default)]
    pub ignored: u32,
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

// ---------------------------------------------------------------- T2.2b (additive, Agent 08b)
//
// Collections editing, clip thumbnails and account export (SEC-009). Endpoints: API.md.

/// `PATCH /v1/admin/collections/{id}` (editor) → [`Collection`]. Absent fields are left
/// unchanged; an empty (or whitespace-only) `description` clears it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateCollectionRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// `PUT /v1/admin/collections/{id}/items` (editor) → [`CollectionDetail`]. The complete new
/// order: must be a permutation of the collection's current items (else `400`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReorderCollectionRequest {
    pub clip_ids: Vec<ClipId>,
}

/// The only accepted thumbnail media type.
pub const THUMBNAIL_CONTENT_TYPE: &str = "image/jpeg";
/// Maximum thumbnail size (512 KiB).
pub const MAX_THUMBNAIL_BYTES: u64 = 524_288;

/// `POST /v1/clips/{id}/thumbnail` (owner) → [`DownloadUrl`]-shaped `{url, expires_at}`: a
/// presigned `PUT` that only accepts exactly `Content-Type: image/jpeg` and
/// `Content-Length: size_bytes`. Then `POST /v1/clips/{id}/thumbnail/complete` (204).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThumbnailUploadRequest {
    /// Must be [`THUMBNAIL_CONTENT_TYPE`].
    pub content_type: String,
    /// `128..=MAX_THUMBNAIL_BYTES` (since SEC-209 the backend refuses smaller files, and the
    /// stored bytes must start with a JPEG SOI + JFIF/Exif header).
    pub size_bytes: u64,
}

/// `GET /v1/me/export` — everything the backend stores about the caller (GDPR Art. 15/20).
///
/// SEC-208 (additive, ADR-0011): `format_version` 2 adds `clip_states`, `audit`, `matches` and
/// `telemetry_events_count`; all four default to empty / `0` when read from a version-1 file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AccountExport {
    /// Export schema version (currently 2).
    pub format_version: u32,
    pub exported_at: UnixMillis,
    pub profile: AccountProfile,
    /// All registered clips (metadata only; video bytes are downloaded separately).
    pub clips: Vec<ClipMetadata>,
    /// Login sessions (token families), newest first. Tokens themselves are never exported.
    pub sessions: Vec<AccountSession>,
    /// Server-detected highlights for the caller's SteamID.
    pub highlights: Vec<Highlight>,
    /// Server-side state of each clip in `clips` (review, thumbnail, integrity check), which
    /// `ClipMetadata` does not carry. Same order as `clips`.
    #[serde(default)]
    pub clip_states: Vec<AccountClipState>,
    /// Audit-log entries about the caller, oldest first: the caller's own actions (with the
    /// IP address recorded for them) and actions other users took on the caller's account
    /// (without the other user's id or IP).
    #[serde(default)]
    pub audit: Vec<AccountAuditEntry>,
    /// Tournament matches whose roster lists the caller's SteamID, newest first.
    #[serde(default)]
    pub matches: Vec<AccountMatch>,
    /// Number of stored raw telemetry events that name the caller's SteamID (kept for at most
    /// the telemetry retention period; the events also name other players, so they are not
    /// exported verbatim).
    #[serde(default)]
    pub telemetry_events_count: u64,
}

/// Server-side state of one of the caller's clips ([`AccountExport::clip_states`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountClipState {
    pub clip_id: ClipId,
    pub review_status: ReviewStatus,
    /// The editor's note to the player, if any.
    #[serde(default)]
    pub review_note: Option<String>,
    #[serde(default)]
    pub reviewed_at: Option<UnixMillis>,
    /// Whether a thumbnail (`thumbs/{user_id}/{clip_id}.jpg`) is stored.
    #[serde(default)]
    pub has_thumbnail: bool,
    #[serde(default)]
    pub sha256_verification: Sha256Verification,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quarantined_at: Option<UnixMillis>,
}

/// One audit-log entry about the caller ([`AccountExport::audit`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountAuditEntry {
    pub at: UnixMillis,
    /// E.g. `auth.login`, `clip.delete`, `user.set_roles`.
    pub action: String,
    #[serde(default)]
    pub target_type: Option<String>,
    #[serde(default)]
    pub target_id: Option<String>,
    /// `true`: the caller performed the action; `false`: another user acted on the caller's
    /// account (their identity is not exported).
    pub by_me: bool,
    /// Client IP recorded for the caller's own actions; always `None` when `by_me` is false.
    #[serde(default)]
    pub ip: Option<String>,
}

/// A match the caller was rostered on ([`AccountExport::matches`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountMatch {
    pub match_id: crate::ids::MatchId,
    /// The caller's team.
    pub team_key: String,
    #[serde(default)]
    pub tournament_name: Option<String>,
    #[serde(default)]
    pub map: Option<String>,
    pub started_at: UnixMillis,
    #[serde(default)]
    pub ended_at: Option<UnixMillis>,
    #[serde(default)]
    pub winner_team_key: Option<String>,
    /// Teams with names and final (or current) scores.
    #[serde(default)]
    pub teams: Vec<AdminMatchTeam>,
    /// Round results, ascending.
    #[serde(default)]
    pub rounds: Vec<AccountRoundResult>,
}

/// One round of an [`AccountMatch`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountRoundResult {
    pub round: u32,
    #[serde(default)]
    pub winner_team_key: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountProfile {
    pub user_id: UserId,
    pub steam_id: SteamId,
    pub display_name: String,
    #[serde(default)]
    pub avatar_url: Option<String>,
    pub roles: Vec<Role>,
    pub created_at: UnixMillis,
    pub last_login_at: UnixMillis,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountSession {
    pub id: uuid::Uuid,
    pub created_at: UnixMillis,
    pub last_refreshed_at: UnixMillis,
    pub expires_at: UnixMillis,
    #[serde(default)]
    pub revoked_at: Option<UnixMillis>,
    #[serde(default)]
    pub revoked_reason: Option<String>,
    /// The session that requested the export.
    #[serde(default)]
    pub current: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clip::{VideoCodec, VideoInfo};

    fn clip() -> ClipMetadata {
        ClipMetadata {
            id: ClipId::new(),
            owner: Some(UserId::new()),
            created_at: 1,
            title: "t".into(),
            duration_ms: 1000,
            video: VideoInfo {
                codec: VideoCodec::H264,
                width: 1920,
                height: 1080,
                fps: 60.0,
                bitrate_kbps: 20_000,
                encoder: None,
            },
            audio_tracks: vec![],
            size_bytes: 10,
            sha256: None,
            highlight: None,
            match_context: None,
            local_path: Some("C:\\Users\\me\\Videos\\x.mp4".into()),
            upload: UploadStatus::Queued,
            favorite: true,
            tags: vec!["a".into()],
        }
    }

    #[test]
    fn register_request_never_carries_local_state() {
        let c = clip();
        let req = RegisterClipRequest::from_clip(&c, "ab".repeat(32));
        let v = serde_json::to_value(&req).unwrap();
        for k in ["owner", "local_path", "upload", "favorite"] {
            assert!(v.get(k).is_none(), "{k} leaked: {v}");
        }
        // A legacy body (full ClipMetadata incl. owner/local_path) still parses; the extra
        // fields are dropped.
        let mut legacy = serde_json::to_value(&c).unwrap();
        legacy["sha256"] = serde_json::json!("ab".repeat(32));
        let parsed: RegisterClipRequest = serde_json::from_value(legacy).unwrap();
        assert_eq!(parsed, req);
        let owner = UserId::new();
        let stored = parsed.into_clip_metadata(owner);
        assert_eq!(stored.owner, Some(owner));
        assert_eq!(stored.local_path, None);
        assert_eq!(stored.upload, UploadStatus::NotUploaded);
        // sha256 is required.
        let mut no_sha = serde_json::to_value(&req).unwrap();
        no_sha.as_object_mut().unwrap().remove("sha256");
        assert!(serde_json::from_value::<RegisterClipRequest>(no_sha).is_err());
    }

    fn highlight(source: HighlightSource, kinds: Vec<HighlightKind>) -> Highlight {
        Highlight {
            id: HighlightId::new(),
            player: SteamId(76_561_198_000_000_001),
            kinds,
            score: 99.0,
            window: crate::highlight::TimeWindow::new(1_000, 2_000).unwrap(),
            peak_ms: 1_500,
            event_ids: vec![],
            match_id: None,
            round: None,
            source,
            title: "x".into(),
        }
    }

    /// ADR-0014: telemetry highlights travel as a reference only; clients author only manual
    /// highlights; the deprecated `highlight` field is mapped, never trusted.
    #[test]
    fn register_request_highlight_is_a_reference_or_manual() {
        let mut c = clip();
        let tele = highlight(
            HighlightSource::Telemetry { verified: true },
            vec![HighlightKind::TeamWipe { team_size: 4 }],
        );
        c.highlight = Some(tele.clone());
        let req = RegisterClipRequest::from_clip(&c, "ab".repeat(32));
        assert_eq!(req.highlight_id, Some(tele.id));
        assert!(req.manual_highlight.is_none());
        let v = serde_json::to_value(&req).unwrap();
        assert!(v.get("highlight").is_none() && v.get("manual_highlight").is_none());
        assert!(req.validate_highlight().is_ok());
        assert!(
            req.clone()
                .into_clip_metadata(UserId::new())
                .highlight
                .is_none()
        );

        // Legacy body: only the id of a telemetry highlight is used.
        let mut legacy = serde_json::to_value(&c).unwrap();
        legacy["sha256"] = serde_json::json!("ab".repeat(32));
        let parsed: RegisterClipRequest = serde_json::from_value(legacy).unwrap();
        assert_eq!(parsed.effective_highlight_id(), Some(tele.id));
        assert!(parsed.effective_manual_highlight().is_none());
        assert!(parsed.into_clip_metadata(UserId::new()).highlight.is_none());

        // Manual highlight: allowed with manual kinds only.
        let manual = highlight(HighlightSource::Manual, vec![HighlightKind::Manual]);
        c.highlight = Some(manual.clone());
        let req = RegisterClipRequest::from_clip(&c, "ab".repeat(32));
        assert_eq!(req.highlight_id, None);
        assert_eq!(req.manual_highlight.as_ref(), Some(&manual));
        assert!(req.validate_highlight().is_ok());
        assert_eq!(
            req.into_clip_metadata(UserId::new()).highlight,
            Some(manual)
        );

        let mut forged = RegisterClipRequest::from_clip(&c, "ab".repeat(32));
        forged.manual_highlight = Some(highlight(
            HighlightSource::Manual,
            vec![HighlightKind::Manual, HighlightKind::Headshot],
        ));
        assert!(forged.validate_highlight().is_err());
        forged.manual_highlight = Some(highlight(
            HighlightSource::Telemetry { verified: true },
            vec![HighlightKind::Manual],
        ));
        assert!(forged.validate_highlight().is_err());
        forged.manual_highlight = Some(highlight(HighlightSource::Manual, vec![]));
        assert!(forged.validate_highlight().is_err());
    }

    #[test]
    fn error_codes() {
        let e: ApiError = serde_json::from_str(r#"{"code":"teapot","message":"x"}"#).unwrap();
        assert_eq!(e.kind(), ApiErrorCode::Unknown);
        assert_eq!(e.code, "teapot", "unknown codes survive a round trip");
        let e = ApiError::new(ApiErrorCode::DuplicateClip, "dup");
        assert_eq!(e.code, "duplicate_clip");
        assert_eq!(e.kind(), ApiErrorCode::DuplicateClip);
        for c in [
            ApiErrorCode::ValidationFailed,
            ApiErrorCode::Unauthorized,
            ApiErrorCode::Forbidden,
            ApiErrorCode::ReauthRequired,
            ApiErrorCode::NotFound,
            ApiErrorCode::Conflict,
            ApiErrorCode::DuplicateClip,
            ApiErrorCode::TooLarge,
            ApiErrorCode::RateLimited,
            ApiErrorCode::SlowDown,
            ApiErrorCode::StorageError,
            ApiErrorCode::Internal,
            ApiErrorCode::Unknown,
        ] {
            assert_eq!(
                serde_json::to_value(c).unwrap(),
                serde_json::json!(c.as_str())
            );
            assert_eq!(ApiErrorCode::from_code(c.as_str()), c);
        }
        // A ClipConflict is readable as a plain ApiError.
        let id = ClipId::new();
        let body = serde_json::to_vec(&ClipConflict {
            code: "duplicate_clip".into(),
            message: "dup".into(),
            existing_clip_id: id,
            existing: None,
        })
        .unwrap();
        assert_eq!(
            serde_json::from_slice::<ApiError>(&body).unwrap().kind(),
            ApiErrorCode::DuplicateClip
        );
    }

    #[test]
    fn slow_down_and_ack_compat() {
        assert_eq!(
            serde_json::to_value(DeviceTokenResponse::SlowDown { interval_s: 10 }).unwrap(),
            serde_json::json!({"status": "slow_down", "interval_s": 10})
        );
        let ack: TelemetryAck = serde_json::from_str(r#"{"accepted":1,"duplicates":2}"#).unwrap();
        assert_eq!(ack.ignored, 0);
        assert_eq!(PageQuery::default().effective_limit(), DEFAULT_PAGE_LIMIT);
        assert_eq!(
            PageQuery {
                cursor: None,
                limit: Some(0)
            }
            .effective_limit(),
            1
        );
        assert_eq!(
            PageQuery {
                cursor: None,
                limit: Some(9999)
            }
            .effective_limit(),
            MAX_PAGE_LIMIT
        );
    }

    /// F-27: `sha256_verification` / `quarantined_at` are additive; older payloads parse.
    #[test]
    fn admin_clip_item_sha256_state_is_additive() {
        let item = AdminClipItem {
            clip: clip(),
            owner_steam_id: SteamId(76_561_198_000_000_001),
            owner_display_name: "p".into(),
            verified: false,
            review_status: ReviewStatus::Pending,
            review_note: None,
            assigned_editor: None,
            tournament_name: None,
            thumbnail_url: None,
            assigned_editor_name: None,
            sha256_verification: Sha256Verification::Mismatch,
            quarantined_at: Some(5),
            contains_private_audio: false,
            file_audio_check: None,
        };
        let mut v = serde_json::to_value(&item).unwrap();
        assert_eq!(v["sha256_verification"], "mismatch");
        assert_eq!(v["quarantined_at"], 5);
        let o = v.as_object_mut().unwrap();
        o.remove("sha256_verification");
        o.remove("quarantined_at");
        let old: AdminClipItem = serde_json::from_value(v).unwrap();
        assert_eq!(old.sha256_verification, Sha256Verification::Pending);
        assert_eq!(old.quarantined_at, None);
        for (s, want) in [
            ("pending", Sha256Verification::Pending),
            ("verified", Sha256Verification::Verified),
            ("mismatch", Sha256Verification::Mismatch),
            ("error", Sha256Verification::Error),
            ("skipped", Sha256Verification::Unknown),
        ] {
            assert_eq!(
                serde_json::from_value::<Sha256Verification>(serde_json::json!(s)).unwrap(),
                want
            );
        }
    }

    /// SEC-305 (T2.32): the server's file check is additive, staff-only, and combines with the
    /// declared flag as declared OR found.
    #[test]
    fn file_audio_check_is_additive_and_fails_closed() {
        let mut item = AdminClipItem {
            clip: clip(),
            owner_steam_id: SteamId(76_561_198_000_000_001),
            owner_display_name: "p".into(),
            verified: false,
            review_status: ReviewStatus::Pending,
            review_note: None,
            assigned_editor: None,
            tournament_name: None,
            thumbnail_url: None,
            assigned_editor_name: None,
            sha256_verification: Sha256Verification::Verified,
            quarantined_at: None,
            contains_private_audio: false,
            file_audio_check: None,
        };
        // Absent when not checked; older payloads parse to `None`.
        let v = serde_json::to_value(&item).unwrap();
        assert!(v.get("file_audio_check").is_none());
        assert_eq!(serde_json::from_value::<AdminClipItem>(v).unwrap(), item);

        // Declared clean, file carries voice: found, understated, effective flag private.
        let check = FileAudioCheck::from_audio_track_names(false, ["Mix (Game + Voice)", "Game"]);
        assert_eq!(check.outcome, FileAudioCheckOutcome::Checked);
        assert_eq!(check.contains_private_audio, Some(true));
        assert!(check.declared_understates);
        assert_eq!(check.unrecognised_tracks, 0);
        assert!(FileAudioCheck::effective_contains_private_audio(
            false,
            Some(&check)
        ));
        item.contains_private_audio = true;
        item.file_audio_check = Some(check.clone());
        let v = serde_json::to_value(&item).unwrap();
        assert_eq!(
            v["file_audio_check"],
            serde_json::json!({
                "outcome": "checked",
                "contains_private_audio": true,
                "declared_understates": true,
                "unrecognised_tracks": 0
            })
        );
        assert_eq!(serde_json::from_value::<AdminClipItem>(v).unwrap(), item);

        // Unrecognised names fail closed and are counted; declared private is not understated.
        let odd = FileAudioCheck::from_audio_track_names(true, ["SoundHandler", "mix (game)"]);
        assert_eq!(odd.contains_private_audio, Some(true));
        assert_eq!(odd.unrecognised_tracks, 2);
        assert!(!odd.declared_understates);
        // Clean file, declared private: the declaration wins (OR).
        let clean = FileAudioCheck::from_audio_track_names(true, ["Mix (Game)", "Game"]);
        assert_eq!(clean.contains_private_audio, Some(false));
        assert!(FileAudioCheck::effective_contains_private_audio(
            true,
            Some(&clean)
        ));
        assert!(!FileAudioCheck::effective_contains_private_audio(
            false,
            Some(&clean)
        ));
        // No audio tracks: nothing private.
        let silent = FileAudioCheck::from_audio_track_names(false, []);
        assert_eq!(silent.contains_private_audio, Some(false));
        // Could not tell: declared value kept.
        let unread = FileAudioCheck::unreadable(FileAudioCheckOutcome::BeyondScanLimit);
        assert_eq!(unread.contains_private_audio, None);
        assert!(!FileAudioCheck::effective_contains_private_audio(
            false,
            Some(&unread)
        ));
        assert!(!FileAudioCheck::effective_contains_private_audio(
            false, None
        ));

        // Golden outcome strings; unknown outcomes from a newer backend stay decodable, and a
        // minimal object (only `outcome`) parses.
        for (s, want) in [
            ("checked", FileAudioCheckOutcome::Checked),
            ("beyond_scan_limit", FileAudioCheckOutcome::BeyondScanLimit),
            ("no_moov", FileAudioCheckOutcome::NoMoov),
            ("truncated", FileAudioCheckOutcome::Truncated),
            ("malformed", FileAudioCheckOutcome::Malformed),
            ("rescanning", FileAudioCheckOutcome::Unknown),
        ] {
            assert_eq!(
                serde_json::from_value::<FileAudioCheckOutcome>(serde_json::json!(s)).unwrap(),
                want
            );
        }
        let min: FileAudioCheck =
            serde_json::from_value(serde_json::json!({"outcome": "no_moov"})).unwrap();
        assert_eq!(
            min,
            FileAudioCheck::unreadable(FileAudioCheckOutcome::NoMoov)
        );
    }

    /// SEC-208: the version-2 export fields are additive; a version-1 export still decodes.
    #[test]
    fn account_export_v2_fields_default_for_v1_files() {
        let v1 = serde_json::json!({
            "format_version": 1,
            "exported_at": 1,
            "profile": {
                "user_id": UserId::new(),
                "steam_id": "76561198000000001",
                "display_name": "p",
                "roles": ["player"],
                "created_at": 1,
                "last_login_at": 1
            },
            "clips": [],
            "sessions": [],
            "highlights": []
        });
        let e: AccountExport = serde_json::from_value(v1).unwrap();
        assert!(e.clip_states.is_empty() && e.audit.is_empty() && e.matches.is_empty());
        assert_eq!(e.telemetry_events_count, 0);
        let state = AccountClipState {
            clip_id: ClipId::new(),
            review_status: ReviewStatus::NeedsEdit,
            review_note: Some("trim".into()),
            reviewed_at: Some(2),
            has_thumbnail: true,
            sha256_verification: Sha256Verification::Verified,
            quarantined_at: None,
        };
        let v = serde_json::to_value(&state).unwrap();
        assert_eq!(v["review_status"], "needs_edit");
        assert!(v.get("quarantined_at").is_none());
        assert_eq!(
            serde_json::from_value::<AccountClipState>(v).unwrap(),
            state
        );
    }

    /// m-25 (T2.15): golden wire strings of `ApiReason`; unknown reasons stay decodable.
    #[test]
    fn api_reason_golden_and_forward_compatible() {
        let golden = [
            (ApiReason::QuotaExceeded, "quota_exceeded"),
            (ApiReason::DailyUploadCap, "daily_upload_cap"),
            (ApiReason::UploadCapacity, "upload_capacity"),
            (ApiReason::NotMp4, "not_mp4"),
            (ApiReason::Quarantined, "quarantined"),
        ];
        assert_eq!(golden.len(), ApiReason::ALL.len());
        for (r, wire) in golden {
            assert_eq!(serde_json::to_value(r).unwrap(), wire);
            assert_eq!(r.as_str(), wire);
            assert_eq!(ApiReason::from_reason(wire), r);
            assert_eq!(serde_json::from_value::<ApiReason>(wire.into()).unwrap(), r);
        }
        assert_eq!(ApiReason::from_reason("future_reason"), ApiReason::Unknown);
        let body = r#"{"code":"rate_limited","message":"m","reason":"upload_capacity","x":1}"#;
        let e: ApiError = serde_json::from_str(body).unwrap();
        assert_eq!(e.kind(), ApiErrorCode::RateLimited);
        let r: ApiErrorReason = serde_json::from_str(body).unwrap();
        assert_eq!(r.reason, Some(ApiReason::UploadCapacity));
        let r: ApiErrorReason =
            serde_json::from_str(r#"{"code":"x","message":"m","reason":"later"}"#).unwrap();
        assert_eq!(r.reason, Some(ApiReason::Unknown));
        let r: ApiErrorReason = serde_json::from_str(r#"{"code":"x","message":"m"}"#).unwrap();
        assert_eq!(r.reason, None);
        assert_eq!(
            serde_json::to_string(&ApiErrorReason::default()).unwrap(),
            "{}"
        );
    }

    /// F-34 (T2.15): golden `TelemetryEngineStats`; counters are flattened per server and
    /// missing counters read as 0.
    #[test]
    fn telemetry_engine_stats_golden() {
        let server = ServerId(uuid::Uuid::from_u128(1));
        let stats = TelemetryEngineStats {
            max_event_age_ms: 600_000,
            totals: HighlightEngineCounters {
                received: 10,
                accepted: 7,
                ignored_clock: 3,
                ignored_stale: 2,
                ..Default::default()
            },
            servers: vec![ServerEngineCounters {
                server_id: server,
                counters: HighlightEngineCounters {
                    received: 10,
                    accepted: 7,
                    ignored_clock: 3,
                    ignored_stale: 2,
                    ..Default::default()
                },
            }],
            expired_matches: None,
            state: None,
        };
        let golden = serde_json::json!({
            "max_event_age_ms": 600000,
            "totals": {"received": 10, "accepted": 7, "ignored_clock": 3, "ignored_stale": 2,
                       "ignored_late": 0, "ignored_duplicate": 0, "ignored_outside_match": 0,
                       "pending": 0},
            "servers": [{"server_id": "00000000-0000-0000-0000-000000000001",
                         "received": 10, "accepted": 7, "ignored_clock": 3, "ignored_stale": 2,
                         "ignored_late": 0, "ignored_duplicate": 0, "ignored_outside_match": 0,
                         "pending": 0}]
        });
        assert_eq!(serde_json::to_value(&stats).unwrap(), golden);
        assert_eq!(
            serde_json::from_value::<TelemetryEngineStats>(golden).unwrap(),
            stats
        );
        let sparse: TelemetryEngineStats = serde_json::from_value(serde_json::json!({
            "max_event_age_ms": 1, "totals": {"ignored_stale": 1, "new_counter": 5}
        }))
        .unwrap();
        assert_eq!(sparse.totals.ignored_stale, 1);
        assert!(sparse.servers.is_empty());
    }
}
