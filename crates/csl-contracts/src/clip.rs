//! Clip metadata shared by recorder, desktop library, backend and admin dashboard.

use crate::highlight::Highlight;
use crate::ids::{ClipId, MatchId, TournamentId, UserId};
use crate::telemetry::{Region, TeamFormat};
use crate::time::UnixMillis;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VideoCodec {
    H264,
    Hevc,
    Av1,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AudioCodec {
    Aac,
    Opus,
}

/// Role of an audio track inside a clip. Track 0 is always `Mix` when present so that
/// ordinary players play sensible audio.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AudioRole {
    Mix,
    Game,
    /// Voice chat application (Discord).
    Voice,
    Microphone,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VideoInfo {
    pub codec: VideoCodec,
    pub width: u32,
    pub height: u32,
    /// Nominal frame rate (frames per second). Never non-finite on the wire
    /// ([`crate::float`]).
    #[serde(with = "crate::float::finite")]
    pub fps: f32,
    pub bitrate_kbps: u32,
    /// e.g. "NVIDIA NVENC H.264 (Media Foundation)".
    #[serde(default)]
    pub encoder: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AudioTrackInfo {
    pub index: u32,
    pub role: AudioRole,
    pub codec: AudioCodec,
    pub sample_rate: u32,
    pub channels: u16,
    pub bitrate_kbps: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MatchContext {
    pub match_id: MatchId,
    #[serde(default)]
    pub tournament_id: Option<TournamentId>,
    #[serde(default)]
    pub tournament_name: Option<String>,
    pub format: TeamFormat,
    pub region: Region,
    #[serde(default)]
    pub round: Option<u32>,
    /// Team display names, own team first when known.
    #[serde(default)]
    pub teams: Vec<String>,
    /// Map / level name reported by the game server's telemetry plugin (F-19). `None` (field
    /// omitted) when unknown; never inferred from anything else. See
    /// [`crate::telemetry::is_valid_map_name`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub map: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum UploadStatus {
    NotUploaded,
    Queued,
    Uploading { bytes_sent: u64, bytes_total: u64 },
    Paused,
    Uploaded { uploaded_at: UnixMillis },
    Failed { error: String, retryable: bool },
}

/// A clip as stored in the desktop library and as **returned** by the backend. It is never a
/// request body: clients register clips with [`crate::api::RegisterClipRequest`], which has no
/// `owner`, `local_path` or `upload` (ADR-0011, C-5). The backend always fills `owner` and
/// `upload` from its own state and never returns `local_path`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClipMetadata {
    pub id: ClipId,
    #[serde(default)]
    pub owner: Option<UserId>,
    pub created_at: UnixMillis,
    pub title: String,
    pub duration_ms: u64,
    pub video: VideoInfo,
    #[serde(default)]
    pub audio_tracks: Vec<AudioTrackInfo>,
    pub size_bytes: u64,
    /// Lowercase hex SHA-256 of the file. Used for dedupe and integrity.
    #[serde(default)]
    pub sha256: Option<String>,
    #[serde(default)]
    pub highlight: Option<Highlight>,
    #[serde(default)]
    pub match_context: Option<MatchContext>,
    /// Absolute path on the user's machine (desktop only; never sent to the backend).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_path: Option<String>,
    pub upload: UploadStatus,
    #[serde(default)]
    pub favorite: bool,
    #[serde(default)]
    pub tags: Vec<String>,
}
