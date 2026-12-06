//! IPC between the desktop core and the `csl-recorder` process.
//!
//! Transport: Windows named pipe `\\.\pipe\csl-capture-recorder-<session>` (local only,
//! ACL restricted to the current user). Framing: 4-byte little-endian length prefix followed
//! by a UTF-8 JSON document. Max frame 1 MiB. Every command carries a `request_id`; the
//! recorder answers with `RecorderEvent::Ack`/`RecorderEvent::Nack` with the same id and
//! may emit unsolicited events (status, clip saved, errors) at any time.

use crate::clip::{AudioTrackInfo, VideoInfo};
use crate::ids::ClipId;
use crate::settings::{AudioSettings, ReplaySettings, VideoSettings};
use crate::time::{CaptureMicros, UnixMillis};
use serde::{Deserialize, Serialize};

pub const MAX_FRAME_BYTES: usize = 1 << 20;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecorderConfig {
    pub video: VideoSettings,
    pub audio: AudioSettings,
    pub replay: ReplaySettings,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SaveClipRequest {
    pub clip_id: ClipId,
    /// Capture timeline range to save. The recorder snaps `start_us` back to the previous
    /// keyframe and clamps both ends to what is buffered.
    pub start_us: CaptureMicros,
    pub end_us: CaptureMicros,
    /// Absolute output path of the `.mp4` file to write.
    pub output_path: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RecorderCommand {
    Ping,
    /// Apply configuration. Restarts the pipeline if it is running.
    Configure {
        config: RecorderConfig,
    },
    /// Start capturing into the replay buffer.
    StartBuffer,
    StopBuffer,
    SaveClip {
        request: SaveClipRequest,
    },
    GetStatus,
    /// Report a capture/wall clock pair (used to build a ClockMapping).
    GetClock,
    Shutdown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecorderRequest {
    pub request_id: u64,
    pub command: RecorderCommand,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecorderState {
    Idle,
    /// Buffering but the capture target is not present (game not running).
    WaitingForTarget,
    Buffering,
    Error,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecorderStatus {
    pub state: RecorderState,
    #[serde(default)]
    pub encoder: Option<String>,
    #[serde(default)]
    pub capture_width: u32,
    #[serde(default)]
    pub capture_height: u32,
    /// Measured encoded frames per second over the last second.
    #[serde(default)]
    pub fps_actual: f32,
    #[serde(default)]
    pub frames_dropped: u64,
    #[serde(default)]
    pub buffered_ms: u64,
    #[serde(default)]
    pub buffered_bytes: u64,
    /// Average encode latency per frame (µs).
    #[serde(default)]
    pub encode_latency_us: u64,
    #[serde(default)]
    pub target_process: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RecorderEvent {
    Ack {
        request_id: u64,
    },
    Nack {
        request_id: u64,
        error: RecorderError,
    },
    Pong {
        request_id: u64,
    },
    Status {
        request_id: Option<u64>,
        status: RecorderStatus,
    },
    Clock {
        request_id: u64,
        unix_ms: UnixMillis,
        capture_us: CaptureMicros,
    },
    ClipSaved {
        clip_id: ClipId,
        path: String,
        /// Actual saved range after keyframe snapping/clamping.
        start_us: CaptureMicros,
        end_us: CaptureMicros,
        duration_ms: u64,
        size_bytes: u64,
        video: VideoInfo,
        audio_tracks: Vec<AudioTrackInfo>,
    },
    ClipFailed {
        clip_id: ClipId,
        error: RecorderError,
    },
    Error {
        error: RecorderError,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecorderErrorCode {
    InvalidRequest,
    NotBuffering,
    RangeNotBuffered,
    EncoderUnavailable,
    CaptureUnavailable,
    AudioDeviceLost,
    Io,
    DeviceRemoved,
    Internal,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecorderError {
    pub code: RecorderErrorCode,
    pub message: String,
    /// The recorder recovered (or will retry) on its own.
    pub recoverable: bool,
}
