//! Types exchanged between the desktop web UI and the desktop Rust core (Tauri commands and
//! events). Command names and payloads are listed in API.md §Desktop. The UI receives these
//! as TypeScript types mirrored in `apps/desktop/src/lib/contracts.ts` (kept in sync by a
//! test that round-trips fixtures; see TESTING.md).

use crate::clip::ClipMetadata;
use crate::ids::ClipId;
use crate::realtime::LiveMatch;
use crate::recorder::RecorderStatus;
use serde::{Deserialize, Serialize};

/// Emitted to the UI as event `app://status` whenever anything changes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AppStatus {
    pub recorder: RecorderStatus,
    /// Recorder process is running and connected.
    pub recorder_connected: bool,
    pub signed_in: bool,
    pub realtime_connected: bool,
    #[serde(default)]
    pub live_match: Option<LiveMatch>,
    pub uploads_active: u32,
    pub uploads_queued: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClipQuery {
    #[serde(default)]
    pub search: Option<String>,
    #[serde(default)]
    pub favorites_only: bool,
    #[serde(default)]
    pub match_only: bool,
    #[serde(default)]
    pub min_score: Option<f32>,
    pub sort: ClipSort,
    pub limit: u32,
    pub offset: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClipSort {
    Newest,
    Oldest,
    Score,
    Size,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClipList {
    pub items: Vec<ClipMetadata>,
    pub total: u64,
}

/// Emitted as `app://clip-saved`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClipSavedNotice {
    pub clip: ClipMetadata,
}

/// Emitted as `app://upload-progress`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UploadProgress {
    pub clip_id: ClipId,
    pub bytes_sent: u64,
    pub bytes_total: u64,
    pub bytes_per_sec: u64,
}

/// Emitted as `app://notification` for toasts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Notice {
    pub level: NoticeLevel,
    pub title: String,
    pub body: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoticeLevel {
    Info,
    Success,
    Warning,
    Error,
}
