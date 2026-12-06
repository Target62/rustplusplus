//! Desktop wire types that API.md §5 describes but `csl-contracts` does not define (yet).
//!
//! These are mirrored by hand in `src/lib/contracts.ts` and covered by the fixture round-trip
//! test like every other contract type. They are listed as *contract change requests* in
//! `docs/agents/AGENT-07-desktop-ui.md`; once Agent 01 adds them to `csl_contracts::desktop`
//! this module becomes a re-export.

use csl_contracts::clip::VideoCodec;
use csl_contracts::ids::EventId;
use csl_contracts::time::UnixMillis;
use serde::{Deserialize, Serialize};

/// Machine-readable error code returned (as `CommandError.code`) by every failing command.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    /// The `csl-recorder` process is not running / not connected (P2 integration pending).
    RecorderUnavailable,
    /// The feature depends on a component that is not wired into the desktop core yet
    /// (backend auth, cloud uploads, audio device enumeration).
    NotIntegrated,
    NotSignedIn,
    NotFound,
    ValidationFailed,
    Io,
    Internal,
}

/// A single invalid field reported with `ErrorCode::ValidationFailed`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FieldError {
    /// Dotted path into the request payload, e.g. `video.fps`.
    pub field: String,
    pub message: String,
}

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
            "The recorder is not running. Recording controls become available once the \
             csl-recorder process is connected.",
        )
    }
    pub fn not_integrated(what: &str) -> Self {
        Self::new(
            ErrorCode::NotIntegrated,
            format!("{what} is not connected in this build yet."),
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
    pub fn io(context: &str, err: &std::io::Error) -> Self {
        Self::new(ErrorCode::Io, format!("{context}: {err}"))
    }
    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::Internal, message)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AudioDeviceKind {
    Input,
    Output,
}

/// `list_audio_devices` item (API.md §5).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioDeviceInfo {
    pub id: String,
    pub name: String,
    pub kind: AudioDeviceKind,
    pub is_default: bool,
}

/// `list_encoders` item (API.md §5).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EncoderInfo {
    pub id: String,
    pub name: String,
    pub vendor: String,
    pub codecs: Vec<VideoCodec>,
    pub hardware: bool,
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
}

/// `open_folder` argument (desktop addition).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FolderKind {
    Clips,
    Logs,
    Data,
}

/// `app://feed` payload (desktop addition): forwarded `ServerMessage::FeedEvent` for the
/// tournament kill feed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FeedItem {
    pub event_id: EventId,
    pub text: String,
    pub occurred_at: UnixMillis,
}

/// Event names emitted by the core (API.md §5 + `app://feed`).
pub mod events {
    pub const STATUS: &str = "app://status";
    pub const CLIP_SAVED: &str = "app://clip-saved";
    pub const UPLOAD_PROGRESS: &str = "app://upload-progress";
    pub const NOTIFICATION: &str = "app://notification";
    pub const HIGHLIGHT: &str = "app://highlight";
    pub const FEED: &str = "app://feed";
}
