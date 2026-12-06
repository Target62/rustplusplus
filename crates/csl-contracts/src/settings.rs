//! User-configurable settings persisted by the desktop app and sent to the recorder.

use crate::clip::VideoCodec;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EncoderPreference {
    /// Pick the best available hardware encoder, fall back to software.
    Auto,
    Nvidia,
    Amd,
    Intel,
    Software,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Resolution {
    /// Capture at the game window's native size.
    Native,
    /// Scale (GPU) to fit inside `width`x`height`, preserving aspect ratio.
    Fit { width: u32, height: u32 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RateControl {
    Cbr {
        kbps: u32,
    },
    Vbr {
        target_kbps: u32,
        max_kbps: u32,
    },
    /// Constant quality. Lower = better.
    Cqp {
        qp: u8,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum CaptureTarget {
    /// Capture the top-level window of the given process executable name.
    GameWindow { exe_name: String },
    /// Capture a whole monitor (0 = primary).
    Monitor { index: u32 },
}

impl Default for CaptureTarget {
    fn default() -> Self {
        Self::GameWindow {
            exe_name: "RustClient.exe".into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VideoSettings {
    pub fps: u32,
    pub resolution: Resolution,
    pub codec: VideoCodec,
    pub encoder: EncoderPreference,
    pub rate_control: RateControl,
    pub keyframe_interval_ms: u32,
    pub capture_target: CaptureTarget,
    pub capture_cursor: bool,
}

impl Default for VideoSettings {
    fn default() -> Self {
        Self {
            fps: 60,
            resolution: Resolution::Native,
            codec: VideoCodec::H264,
            encoder: EncoderPreference::Auto,
            rate_control: RateControl::Vbr {
                target_kbps: 30_000,
                max_kbps: 45_000,
            },
            keyframe_interval_ms: 1_000,
            capture_target: CaptureTarget::default(),
            capture_cursor: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AudioSourceSettings {
    pub enabled: bool,
    /// Linear gain 0.0 ..= 2.0 (1.0 = unity).
    pub volume: f32,
    /// Endpoint id (WASAPI device id). `None` = system default.
    #[serde(default)]
    pub device_id: Option<String>,
}

impl AudioSourceSettings {
    pub fn on() -> Self {
        Self {
            enabled: true,
            volume: 1.0,
            device_id: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AudioSettings {
    /// Game audio: per-process loopback of the game executable.
    pub game: AudioSourceSettings,
    /// Voice chat: per-process loopback of the voice app.
    pub voice: AudioSourceSettings,
    pub voice_process_names: Vec<String>,
    pub microphone: AudioSourceSettings,
    /// Write Game/Voice/Mic as separate tracks in addition to the Mix track.
    pub separate_tracks: bool,
    pub sample_rate: u32,
    pub bitrate_kbps: u32,
}

impl Default for AudioSettings {
    fn default() -> Self {
        Self {
            game: AudioSourceSettings::on(),
            voice: AudioSourceSettings::on(),
            voice_process_names: vec!["Discord.exe".into()],
            microphone: AudioSourceSettings::on(),
            separate_tracks: true,
            sample_rate: 48_000,
            bitrate_kbps: 160,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReplaySettings {
    pub enabled: bool,
    /// Length of the rolling replay buffer.
    pub buffer_seconds: u32,
    /// Hard memory cap for the encoded buffer.
    pub max_memory_mb: u32,
}

impl Default for ReplaySettings {
    fn default() -> Self {
        Self {
            enabled: true,
            buffer_seconds: 120,
            max_memory_mb: 1024,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClipSettings {
    pub auto_clip: bool,
    /// Ignore highlights scored below this (0..=100).
    pub min_score: f32,
    pub pre_roll_ms: u32,
    pub post_roll_ms: u32,
    pub manual_clip_seconds: u32,
    /// Output directory; `None` = `%USERPROFILE%\Videos\CSL Capture`.
    #[serde(default)]
    pub output_dir: Option<String>,
}

impl Default for ClipSettings {
    fn default() -> Self {
        Self {
            auto_clip: true,
            min_score: 20.0,
            pre_roll_ms: 8_000,
            post_roll_ms: 4_000,
            manual_clip_seconds: 30,
            output_dir: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UploadSettings {
    pub auto_upload: bool,
    /// 0 = unlimited.
    pub max_upload_kbps: u32,
    /// Throttle hard while a match is live to avoid network interference.
    pub throttle_during_match: bool,
    pub in_match_max_upload_kbps: u32,
}

impl Default for UploadSettings {
    fn default() -> Self {
        Self {
            auto_upload: false,
            max_upload_kbps: 0,
            throttle_during_match: true,
            in_match_max_upload_kbps: 2_000,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HotkeySettings {
    /// Accelerator string, e.g. "Alt+F10".
    pub save_clip: String,
    pub toggle_buffer: String,
}

impl Default for HotkeySettings {
    fn default() -> Self {
        Self {
            save_clip: "Alt+F10".into(),
            toggle_buffer: "Alt+F9".into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct AppSettings {
    pub video: VideoSettings,
    pub audio: AudioSettings,
    pub replay: ReplaySettings,
    pub clips: ClipSettings,
    pub upload: UploadSettings,
    pub hotkeys: HotkeySettings,
    #[serde(default)]
    pub launch_on_startup: bool,
    #[serde(default)]
    pub start_minimized: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn defaults_round_trip() {
        let s = AppSettings::default();
        let j = serde_json::to_string(&s).unwrap();
        assert_eq!(serde_json::from_str::<AppSettings>(&j).unwrap(), s);
    }
}
