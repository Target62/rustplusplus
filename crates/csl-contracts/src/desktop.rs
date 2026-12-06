//! Types exchanged between the desktop web UI and the desktop Rust core (Tauri commands and
//! events). Command names and payloads are listed in API.md §Desktop. The UI receives these
//! as TypeScript types mirrored in `apps/desktop/src/lib/contracts.ts` (kept in sync by a
//! test that round-trips fixtures; see TESTING.md).

use crate::clip::{ClipMetadata, VideoCodec};
use crate::ids::ClipId;
use crate::realtime::LiveMatch;
use crate::recorder::RecorderStatus;
use serde::{Deserialize, Serialize};

/// Default and maximum page size of [`ClipQuery`] (C-16).
pub const CLIP_QUERY_DEFAULT_LIMIT: u32 = 50;
pub const CLIP_QUERY_MAX_LIMIT: u32 = 200;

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

/// `list_clips` query. Every field is optional on the wire (C-16): `{}` means "newest first,
/// first page of [`CLIP_QUERY_DEFAULT_LIMIT`]". `limit` is capped at [`CLIP_QUERY_MAX_LIMIT`]
/// by consumers via [`ClipQuery::effective_limit`] (0 also means the default).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClipQuery {
    #[serde(default)]
    pub search: Option<String>,
    #[serde(default)]
    pub favorites_only: bool,
    #[serde(default)]
    pub match_only: bool,
    #[serde(default, with = "crate::float::opt_finite")]
    pub min_score: Option<f32>,
    #[serde(default)]
    pub sort: ClipSort,
    #[serde(default = "default_clip_query_limit")]
    pub limit: u32,
    #[serde(default)]
    pub offset: u32,
}

fn default_clip_query_limit() -> u32 {
    CLIP_QUERY_DEFAULT_LIMIT
}

impl Default for ClipQuery {
    fn default() -> Self {
        Self {
            search: None,
            favorites_only: false,
            match_only: false,
            min_score: None,
            sort: ClipSort::default(),
            limit: CLIP_QUERY_DEFAULT_LIMIT,
            offset: 0,
        }
    }
}

impl ClipQuery {
    /// `limit` clamped to `1..=CLIP_QUERY_MAX_LIMIT`, with 0 meaning the default.
    pub fn effective_limit(&self) -> u32 {
        match self.limit {
            0 => CLIP_QUERY_DEFAULT_LIMIT,
            n => n.min(CLIP_QUERY_MAX_LIMIT),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClipSort {
    #[default]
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

// ---------------------------------------------------------------- command payloads (C-6)

/// Direction of an audio endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AudioDeviceKind {
    /// Capture endpoint (microphone, line-in).
    Input,
    /// Render endpoint (speakers, headphones).
    Output,
}

/// One entry of `list_audio_devices` (mirror of `csl_audio::devices::AudioDevice`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioDeviceInfo {
    /// WASAPI endpoint id; stored in `AudioSourceSettings.device_id`.
    pub id: String,
    /// Friendly name, e.g. "Microphone (Elgato Wave:3)".
    pub name: String,
    pub kind: AudioDeviceKind,
    /// Default endpoint (console role) of its direction.
    pub is_default: bool,
}

/// GPU/encoder vendor of an [`EncoderInfo`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EncoderVendor {
    Nvidia,
    Amd,
    Intel,
    /// Microsoft software MFT.
    Microsoft,
    #[serde(other)]
    Other,
}

/// One entry of `list_encoders`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EncoderInfo {
    /// Stable identifier the recorder understands (e.g. the MFT CLSID).
    pub id: String,
    /// Display name, e.g. "NVIDIA NVENC H.264 Encoder MFT".
    pub name: String,
    pub vendor: EncoderVendor,
    pub codecs: Vec<VideoCodec>,
    /// Hardware (GPU) encoder; `false` for software MFTs.
    pub hardware: bool,
}

/// `update_clip` payload: a patch — absent fields are left unchanged.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateClipRequest {
    pub id: ClipId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub favorite: Option<bool>,
    /// Replaces the whole tag list when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tags: Option<Vec<String>>,
}

/// Limits shared by the desktop library and the backend (`POST /v1/clips`).
pub const MAX_CLIP_TITLE_CHARS: usize = 200;
pub const MAX_CLIP_TAGS: usize = 20;
pub const MAX_CLIP_TAG_CHARS: usize = 40;

impl UpdateClipRequest {
    /// Title 1..=200 characters (after trimming), at most 20 tags of 1..=40 characters.
    pub fn validate(&self) -> Result<(), String> {
        if let Some(t) = &self.title {
            let n = t.trim().chars().count();
            if n == 0 || n > MAX_CLIP_TITLE_CHARS {
                return Err(format!(
                    "title must be 1..={MAX_CLIP_TITLE_CHARS} characters"
                ));
            }
        }
        if let Some(tags) = &self.tags
            && (tags.len() > MAX_CLIP_TAGS
                || tags.iter().any(|t| {
                    let n = t.trim().chars().count();
                    n == 0 || n > MAX_CLIP_TAG_CHARS
                }))
        {
            return Err(format!(
                "tags: at most {MAX_CLIP_TAGS}, each 1..={MAX_CLIP_TAG_CHARS} characters"
            ));
        }
        Ok(())
    }
}

/// `delete_clip` payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeleteClipRequest {
    pub id: ClipId,
    /// Also delete the `.mp4` from disk (otherwise only the library entry is removed).
    #[serde(default)]
    pub delete_file: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clip_query_defaults_and_cap() {
        let q: ClipQuery = serde_json::from_str("{}").unwrap();
        assert_eq!(q, ClipQuery::default());
        assert_eq!(q.effective_limit(), CLIP_QUERY_DEFAULT_LIMIT);
        let q: ClipQuery = serde_json::from_str(r#"{"limit":100000,"sort":"score"}"#).unwrap();
        assert_eq!(q.effective_limit(), CLIP_QUERY_MAX_LIMIT);
        assert_eq!(q.sort, ClipSort::Score);
    }

    #[test]
    fn update_clip_patch() {
        let id = ClipId::new();
        let p: UpdateClipRequest =
            serde_json::from_value(serde_json::json!({"id": id, "favorite": true})).unwrap();
        assert_eq!(p.title, None);
        assert!(p.validate().is_ok());
        assert_eq!(
            serde_json::to_value(&p).unwrap(),
            serde_json::json!({"id": id, "favorite": true})
        );
        let bad = UpdateClipRequest {
            title: Some("  ".into()),
            ..p
        };
        assert!(bad.validate().is_err());
    }
}
