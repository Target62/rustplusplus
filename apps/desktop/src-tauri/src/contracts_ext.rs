//! Desktop wire types that `csl-contracts` does not define (yet).
//!
//! Since T2.0 (ADR-0011) the device/encoder lists, the clip patch/delete payloads and the
//! settings validation error live in `csl_contracts::desktop`/`settings`; they are re-exported
//! here so the rest of the desktop core has one import path. Everything defined below is still
//! desktop-local, mirrored by hand in `src/lib/contracts.ts`, covered by the fixture round-trip
//! test, and listed as a contract change request in `docs/agents/AGENT-07-desktop-ui.md`.

use csl_contracts::ids::{ClipId, EventId};
use csl_contracts::time::UnixMillis;
use serde::{Deserialize, Serialize};

pub use csl_contracts::desktop::{
    AudioDeviceInfo, AudioDeviceKind, DeleteClipRequest, EncoderInfo, EncoderVendor,
    UpdateClipRequest,
};
pub use csl_contracts::settings::SettingsError;

/// Machine-readable error code returned (as `CommandError.code`) by every failing command.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    /// The `csl-recorder` process is not running / not connected.
    RecorderUnavailable,
    /// The recorder is connected but refused the request (`Nack`), e.g. encoder unavailable.
    RecorderError,
    /// The feature depends on a component that is not wired into this build (missing helper
    /// from another crate, no backend URL configured).
    NotIntegrated,
    NotSignedIn,
    /// SEC-204: the action needs a fresh login (`403 reauth_required`); sign in again, then retry.
    ReauthRequired,
    NotFound,
    ValidationFailed,
    /// The CSL Capture backend could not be reached or answered with an error.
    Network,
    Io,
    Internal,
}

/// A single invalid field reported with `ErrorCode::ValidationFailed`. Same shape as
/// `csl_contracts::settings::SettingsError` (`{field, message}`).
pub type FieldError = SettingsError;

/// Error body of every rejected desktop command (`invoke` rejects with this object).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[error("{message}")]
pub struct CommandError {
    pub code: ErrorCode,
    pub message: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<FieldError>,
}

impl CommandError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            fields: Vec::new(),
        }
    }
    pub fn recorder_unavailable() -> Self {
        Self::new(
            ErrorCode::RecorderUnavailable,
            "The recorder is not running. Recording controls come back as soon as the \
             csl-recorder process is connected.",
        )
    }
    pub fn not_integrated(what: &str) -> Self {
        Self::new(
            ErrorCode::NotIntegrated,
            format!("{what} is not available in this build yet."),
        )
    }
    pub fn not_signed_in() -> Self {
        Self::new(
            ErrorCode::NotSignedIn,
            "Sign in with Steam first (Tournament → Account).",
        )
    }
    pub fn not_found(what: &str) -> Self {
        Self::new(ErrorCode::NotFound, format!("{what} was not found."))
    }
    pub fn validation(fields: Vec<FieldError>) -> Self {
        Self {
            code: ErrorCode::ValidationFailed,
            message: "Some values are invalid.".into(),
            fields,
        }
    }
    pub fn invalid(field: &str, message: impl Into<String>) -> Self {
        Self::validation(vec![FieldError {
            field: field.into(),
            message: message.into(),
        }])
    }
    pub fn network(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::Network, message)
    }
    pub fn io(context: &str, err: &std::io::Error) -> Self {
        Self::new(ErrorCode::Io, format!("{context}: {err}"))
    }
    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::Internal, message)
    }
}

/// `get_app_info` (desktop addition): version and the folders shown in Settings → About.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppInfo {
    pub name: String,
    pub version: String,
    pub identifier: String,
    pub tauri_version: String,
    pub protocol_version: u32,
    pub config_dir: String,
    pub data_dir: String,
    pub logs_dir: String,
    /// Effective clips folder (settings `clips.output_dir` or the default).
    pub clips_dir: String,
    /// F-81: recorder crash reports and minidumps (`csl_capture::crash::crash_dir()`, shared by
    /// the in-process handler and the WER fallback).
    pub crash_dir: String,
    /// Backend origin this build talks to (`None`: cloud features unavailable).
    #[serde(default)]
    pub api_base_url: Option<String>,
    /// T77-11: installed physical memory in bytes (Windows `GlobalMemoryStatusEx`; Linux dev
    /// builds `/proc/meminfo`). Settings warns when a suggested replay memory limit is a large
    /// share of it. `None` when the OS does not report it.
    #[serde(default)]
    pub total_memory_bytes: Option<u64>,
}

/// `open_folder` argument (desktop addition). Only these fixed folders can be opened; the
/// command never takes a path from the UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FolderKind {
    Clips,
    Logs,
    Data,
    /// F-81: `csl_capture::crash::crash_dir()` (recorder crash reports, minidumps, WER dumps).
    Crashes,
}

/// `app://feed` payload (desktop addition). ADR-0012: only items that are public once a round
/// is over — round/match results and the player's own highlights (released after the round
/// ended). The backend's kill-feed `FeedEvent`s are not forwarded to the player UI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FeedItem {
    pub event_id: EventId,
    pub text: String,
    pub occurred_at: UnixMillis,
}

/// Supervisor view of the recorder process (`app://recorder`, `get_recorder_health`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum RecorderProcessState {
    /// Launching / waiting for the `Hello` handshake.
    #[default]
    Starting,
    /// Connected and configured.
    Running,
    /// Exited unexpectedly; restarting after a backoff.
    Restarting,
    /// Not restarted (version mismatch, missing binary, app quitting).
    Stopped,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct RecorderHealth {
    pub state: RecorderProcessState,
    /// Unexpected exits since the app started.
    pub crash_count: u32,
    /// Last failure (exit code, handshake error, …), human readable.
    #[serde(default)]
    pub last_error: Option<String>,
    /// Recorder build from its `Hello`, e.g. `csl-recorder/0.1.0`.
    #[serde(default)]
    pub build: Option<String>,
    #[serde(default)]
    pub pid: Option<u32>,
    /// When `state == restarting`: delay before the next launch.
    #[serde(default)]
    pub restart_in_ms: Option<u64>,
}

/// Outcome of the device-code sign-in started by `sign_in` (`app://auth`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum AuthEvent {
    /// Still waiting for the browser approval.
    Pending {
        user_code: String,
    },
    /// Signed in; `app://status` follows with `signed_in: true`.
    Complete,
    Denied,
    Expired,
    /// Network/backend failure while polling; sign-in must be restarted.
    Failed {
        message: String,
    },
}

/// `get_first_run` / `complete_first_run`: the privacy step (ADR-0013) shown once.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct FirstRunState {
    pub privacy_acknowledged: bool,
}

/// `export_account_data` result: where the JSON export was written.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportResult {
    pub path: String,
    pub bytes: u64,
}

/// `set_clip_thumbnail` argument: a JPEG poster frame generated by the UI (≤ 512 KiB).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipThumbnail {
    pub id: ClipId,
    /// Base64 (standard alphabet) of the JPEG bytes.
    pub jpeg_base64: String,
}

/// Largest thumbnail the backend accepts.
pub const MAX_THUMBNAIL_BYTES: usize = csl_contracts::api::MAX_THUMBNAIL_BYTES as usize;

/// API `reason` the desktop records itself when the server quarantines an uploaded clip
/// (`clip_quarantined`, F-41). Same string as the 409 `reason: quarantined` (API.md §1).
pub const REASON_QUARANTINED: &str = "quarantined";

/// SEC-302 (desktop-recorded `UploadDetail.reason`): the upload was queued by another account
/// than the one signed in now. It stays paused and never uploads into this account.
pub const REASON_OTHER_ACCOUNT: &str = "other_account";

/// SEC-302 (desktop-recorded): an upload queued by an older build, so the account that queued
/// it is not known. It stays paused until the signed-in player resumes it.
pub const REASON_OWNER_UNKNOWN: &str = "owner_unknown";

/// `app://upload-detail` / `get_upload_details` (F-35, F-41; desktop addition, lead decision
/// T2.12: `UploadStatus` in csl-contracts stays unchanged). What the upload queue knows about a
/// clip beyond its `UploadStatus`: the typed API `reason` of the last failure and whether the
/// item is waiting for server upload capacity. Built from `csl_uploader::Uploader::snapshot()`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UploadDetail {
    pub clip_id: ClipId,
    /// Queued/uploading, but the server is at upload capacity (429 `upload_capacity`): the
    /// queue waits and retries on its own. A waiting state, not a failure.
    pub waiting_for_capacity: bool,
    /// The API error body's `reason` of the last failure, verbatim (`not_mp4`,
    /// `quota_exceeded`, `daily_upload_cap`, `upload_capacity`, `quarantined`, or a reason this
    /// build does not know). `None` while nothing failed or when the failure had no reason.
    /// SEC-302: the desktop sets `other_account` / `owner_unknown` on uploads held because
    /// they were not queued by the signed-in account.
    #[serde(default)]
    pub reason: Option<String>,
    /// HTTP status of the failing backend call, when it was a backend answer.
    #[serde(default)]
    pub http_status: Option<u16>,
    /// Whether the failure is transient (the queue retries it). `false` while nothing failed.
    pub retryable: bool,
    /// The server's `Retry-After` as an absolute time (Unix ms): not before this moment will a
    /// retry succeed (daily cap, capacity). `None` when the server sent none.
    #[serde(default)]
    pub retry_after_at: Option<UnixMillis>,
    /// F-59: when the queue itself tries again (Unix ms): the end of the current capacity wait,
    /// or the scheduled automatic retry of a failed upload (for `daily_upload_cap`, after the
    /// server's `Retry-After`). `None` when nothing is scheduled (e.g. automatic retries are
    /// used up): then only a manual retry starts it again.
    #[serde(default)]
    pub next_retry_at: Option<UnixMillis>,
    /// F-59: `limit_bytes` the server sent with `quota_exceeded` (stored-bytes quota) or
    /// `daily_upload_cap` (bytes per 24 h).
    #[serde(default)]
    pub limit_bytes: Option<u64>,
    /// F-59: the account's upload `tier` the server sent with those two reasons, verbatim.
    #[serde(default)]
    pub tier: Option<String>,
}

impl UploadDetail {
    /// Nothing to report beyond the `UploadStatus`.
    pub fn idle(clip_id: ClipId) -> Self {
        Self {
            clip_id,
            waiting_for_capacity: false,
            reason: None,
            http_status: None,
            retryable: false,
            retry_after_at: None,
            next_retry_at: None,
            limit_bytes: None,
            tier: None,
        }
    }
}

/// Event names emitted by the core (API.md §5 + desktop additions).
pub mod events {
    pub const STATUS: &str = "app://status";
    pub const CLIP_SAVED: &str = "app://clip-saved";
    pub const CLIP_UPDATED: &str = "app://clip-updated";
    pub const UPLOAD_PROGRESS: &str = "app://upload-progress";
    /// Desktop addition (F-35/F-41): [`super::UploadDetail`] whenever it changes.
    pub const UPLOAD_DETAIL: &str = "app://upload-detail";
    pub const NOTIFICATION: &str = "app://notification";
    pub const HIGHLIGHT: &str = "app://highlight";
    pub const FEED: &str = "app://feed";
    pub const RECORDER: &str = "app://recorder";
    pub const AUTH: &str = "app://auth";
}
