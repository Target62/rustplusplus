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
    /// Linear gain 0.0 ..= 2.0 (1.0 = unity). Never non-finite on the wire ([`crate::float`]).
    #[serde(with = "crate::float::finite")]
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
    /// Disabled source at unity gain (opt-in sources, ADR-0013).
    pub fn off() -> Self {
        Self {
            enabled: false,
            ..Self::on()
        }
    }
}

/// Audio capture. Privacy defaults (ADR-0013, SEC-004): game on; voice chat and microphone
/// **off** (opt-in). When enabled, voice/mic are written only to their own tracks and are kept
/// out of the Mix track unless `include_voice_in_mix` is set.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AudioSettings {
    /// Game audio: per-process loopback of the game executable.
    pub game: AudioSourceSettings,
    /// Voice chat: per-process loopback of the voice app. Default off.
    pub voice: AudioSourceSettings,
    pub voice_process_names: Vec<String>,
    /// Default off.
    pub microphone: AudioSourceSettings,
    /// Write Game/Voice/Mic as separate tracks in addition to the Mix track.
    pub separate_tracks: bool,
    /// Also mix enabled voice/mic sources into the Mix track (track 0). Default false: the
    /// Mix track then contains game audio only.
    #[serde(default)]
    pub include_voice_in_mix: bool,
    pub sample_rate: u32,
    pub bitrate_kbps: u32,
    /// When per-process game audio capture (WASAPI process loopback, Windows 10 build 19041+)
    /// is not supported, record the **whole default output device** into the Game track
    /// instead: that captures every app's sound, including voice chat. Default `false`
    /// (ADR-0013, SEC-301): the Game track then stays silent and the recorder reports
    /// [`crate::recorder::GameAudioMode::Unavailable`]. When on and in use, the Game and Mix
    /// tracks are labelled as possibly carrying voice (`sources: ["game","voice"]`), so the
    /// upload gate removes them unless voice uploads are allowed.
    #[serde(default)]
    pub allow_system_loopback_fallback: bool,
}

impl Default for AudioSettings {
    fn default() -> Self {
        Self {
            game: AudioSourceSettings::on(),
            voice: AudioSourceSettings::off(),
            voice_process_names: vec!["Discord.exe".into()],
            microphone: AudioSourceSettings::off(),
            separate_tracks: true,
            include_voice_in_mix: false,
            sample_rate: 48_000,
            bitrate_kbps: 160,
            allow_system_loopback_fallback: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReplaySettings {
    pub enabled: bool,
    /// Length of the rolling replay buffer (10..=600, default
    /// [`DEFAULT_REPLAY_BUFFER_SECONDS`]).
    pub buffer_seconds: u32,
    /// Hard memory cap for the encoded buffer, MiB (128..=16384, default
    /// [`DEFAULT_REPLAY_MEMORY_MB`]). When the cap is hit the oldest GOPs are evicted first,
    /// so a too small cap shortens the buffer instead of failing.
    pub max_memory_mb: u32,
}

/// Default replay buffer length (F-04a, ADR-0011). A server-side highlight can be finalized up
/// to ~107 s after the start of its window (100 s replay budget + 2 s reorder delay + 5 s
/// grace, AGENT-04 report) plus network/push latency; 150 s leaves ~40 s of margin so the
/// window is still buffered when `HighlightDetected` arrives.
pub const DEFAULT_REPLAY_BUFFER_SECONDS: u32 = 150;

/// Default replay memory cap. Sized for the default 1080p60 VBR profile at its 45 Mbit/s peak:
/// 45 Mbit/s × 150 s = 844 MB (805 MiB) video, 4 AAC tracks × 160 kbit/s × 150 s = 12 MB,
/// and one extra 1 s GOP kept for keyframe snapping (≈ 6 MB) ≈ 823 MiB, so 1024 MiB leaves
/// ~20 % headroom for packet bookkeeping. The average case (30 Mbit/s target) uses ≈ 550 MiB.
pub const DEFAULT_REPLAY_MEMORY_MB: u32 = 1024;

impl Default for ReplaySettings {
    fn default() -> Self {
        Self {
            enabled: true,
            buffer_seconds: DEFAULT_REPLAY_BUFFER_SECONDS,
            max_memory_mb: DEFAULT_REPLAY_MEMORY_MB,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClipSettings {
    pub auto_clip: bool,
    /// Ignore highlights scored below this (0..=100).
    #[serde(with = "crate::float::finite")]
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
    /// Upload Voice/Microphone tracks (ADR-0013). Default false: the uploader strips them
    /// (and the Mix only carries voice when `audio.include_voice_in_mix` was on at recording).
    #[serde(default)]
    pub upload_voice_tracks: bool,
}

impl Default for UploadSettings {
    fn default() -> Self {
        Self {
            auto_upload: false,
            max_upload_kbps: 0,
            throttle_during_match: true,
            in_match_max_upload_kbps: 2_000,
            upload_voice_tracks: false,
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

// ---------------------------------------------------------------- validation (C-3)

/// Accepted ranges. The UI should use the same bounds for its inputs. The recorder accepts a
/// wider technical range (`csl-capture` `validate_config`); these are the product limits.
pub mod limits {
    use std::ops::RangeInclusive;
    pub const FPS: RangeInclusive<u32> = 30..=240;
    pub const KEYFRAME_INTERVAL_MS: RangeInclusive<u32> = 100..=10_000;
    pub const FIT_WIDTH: RangeInclusive<u32> = 16..=7_680;
    pub const FIT_HEIGHT: RangeInclusive<u32> = 16..=4_320;
    pub const VIDEO_KBPS: RangeInclusive<u32> = 500..=150_000;
    pub const QP: RangeInclusive<u8> = 0..=51;
    pub const VOLUME: RangeInclusive<f32> = 0.0..=2.0;
    pub const AUDIO_SAMPLE_RATES: [u32; 2] = [44_100, 48_000];
    pub const AUDIO_KBPS: RangeInclusive<u32> = 64..=320;
    pub const MAX_VOICE_PROCESSES: usize = 16;
    pub const BUFFER_SECONDS: RangeInclusive<u32> = 10..=600;
    pub const MEMORY_MB: RangeInclusive<u32> = 128..=16_384;
    pub const SCORE: RangeInclusive<f32> = 0.0..=100.0;
    pub const ROLL_MS: RangeInclusive<u32> = 0..=60_000;
    pub const MANUAL_CLIP_SECONDS: RangeInclusive<u32> = 5..=600;
    pub const MONITOR_INDEX: RangeInclusive<u32> = 0..=15;
    pub const MAX_TEXT: usize = 260;
}

/// One invalid setting. `field` is a dotted path (e.g. `"video.fps"`) the UI can map to its
/// input; returned (as a list) by `save_settings` when validation fails.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SettingsError {
    pub field: String,
    pub message: String,
}

#[derive(Default)]
struct Issues(Vec<SettingsError>);

impl Issues {
    fn push(&mut self, field: &str, message: String) {
        self.0.push(SettingsError {
            field: field.to_owned(),
            message,
        });
    }
    fn range<T: PartialOrd + std::fmt::Debug>(
        &mut self,
        field: &str,
        v: T,
        r: &std::ops::RangeInclusive<T>,
    ) {
        if !r.contains(&v) {
            self.push(field, format!("{v:?} is outside {r:?}"));
        }
    }
    fn text(&mut self, field: &str, s: &str) {
        if s.trim().is_empty() || s.chars().count() > limits::MAX_TEXT {
            self.push(
                field,
                format!("must be 1..={} characters", limits::MAX_TEXT),
            );
        }
    }
}

impl AppSettings {
    /// Check every documented range (C-3). Call before persisting settings from the UI and
    /// after loading a settings file; a file that fails validation should be repaired field by
    /// field from [`AppSettings::default`] rather than fed to the recorder.
    pub fn validate(&self) -> Result<(), Vec<SettingsError>> {
        use limits as l;
        let mut e = Issues::default();
        let v = &self.video;
        e.range("video.fps", v.fps, &l::FPS);
        e.range(
            "video.keyframe_interval_ms",
            v.keyframe_interval_ms,
            &l::KEYFRAME_INTERVAL_MS,
        );
        if let Resolution::Fit { width, height } = v.resolution {
            e.range("video.resolution.width", width, &l::FIT_WIDTH);
            e.range("video.resolution.height", height, &l::FIT_HEIGHT);
        }
        match v.rate_control {
            RateControl::Cbr { kbps } => e.range("video.rate_control.kbps", kbps, &l::VIDEO_KBPS),
            RateControl::Vbr {
                target_kbps,
                max_kbps,
            } => {
                e.range(
                    "video.rate_control.target_kbps",
                    target_kbps,
                    &l::VIDEO_KBPS,
                );
                e.range("video.rate_control.max_kbps", max_kbps, &l::VIDEO_KBPS);
                if max_kbps < target_kbps {
                    e.push(
                        "video.rate_control.max_kbps",
                        "must be >= target_kbps".into(),
                    );
                }
            }
            RateControl::Cqp { qp } => e.range("video.rate_control.qp", qp, &l::QP),
        }
        match &v.capture_target {
            CaptureTarget::GameWindow { exe_name } => {
                e.text("video.capture_target.exe_name", exe_name)
            }
            CaptureTarget::Monitor { index } => {
                e.range("video.capture_target.index", *index, &l::MONITOR_INDEX)
            }
        }

        let a = &self.audio;
        for (field, s) in [
            ("audio.game", &a.game),
            ("audio.voice", &a.voice),
            ("audio.microphone", &a.microphone),
        ] {
            if !s.volume.is_finite() || !l::VOLUME.contains(&s.volume) {
                e.push(
                    &format!("{field}.volume"),
                    format!("{} is outside {:?}", s.volume, l::VOLUME),
                );
            }
            if let Some(id) = &s.device_id {
                e.text(&format!("{field}.device_id"), id);
            }
        }
        if a.voice_process_names.len() > l::MAX_VOICE_PROCESSES {
            e.push(
                "audio.voice_process_names",
                format!("at most {} entries", l::MAX_VOICE_PROCESSES),
            );
        }
        for n in &a.voice_process_names {
            e.text("audio.voice_process_names", n);
        }
        if !l::AUDIO_SAMPLE_RATES.contains(&a.sample_rate) {
            e.push(
                "audio.sample_rate",
                format!("must be one of {:?}", l::AUDIO_SAMPLE_RATES),
            );
        }
        e.range("audio.bitrate_kbps", a.bitrate_kbps, &l::AUDIO_KBPS);
        // `audio.allow_system_loopback_fallback` (SEC-301) is a plain opt-in flag: both values
        // are valid, and the privacy rule is its default (off), not a range.

        let r = &self.replay;
        e.range(
            "replay.buffer_seconds",
            r.buffer_seconds,
            &l::BUFFER_SECONDS,
        );
        e.range("replay.max_memory_mb", r.max_memory_mb, &l::MEMORY_MB);

        let c = &self.clips;
        if !c.min_score.is_finite() || !l::SCORE.contains(&c.min_score) {
            e.push(
                "clips.min_score",
                format!("{} is outside {:?}", c.min_score, l::SCORE),
            );
        }
        e.range("clips.pre_roll_ms", c.pre_roll_ms, &l::ROLL_MS);
        e.range("clips.post_roll_ms", c.post_roll_ms, &l::ROLL_MS);
        e.range(
            "clips.manual_clip_seconds",
            c.manual_clip_seconds,
            &l::MANUAL_CLIP_SECONDS,
        );
        if c.manual_clip_seconds > r.buffer_seconds {
            e.push(
                "clips.manual_clip_seconds",
                "must not exceed replay.buffer_seconds".into(),
            );
        }
        if let Some(dir) = &c.output_dir {
            e.text("clips.output_dir", dir);
            // SEC-206: a local, absolute folder only (no UNC/device/relative paths). The
            // desktop additionally requires a fixed local drive (needs the file system).
            // Windows (the product) applies the Windows rules only; dev hosts also accept a
            // Windows path so settings files and tests are portable.
            use crate::paths::{PathFlavor, check_local_dir};
            let host = check_local_dir(dir, PathFlavor::host());
            let portable = cfg!(not(windows)) && check_local_dir(dir, PathFlavor::Windows).is_ok();
            if let Err(why) = host
                && !portable
            {
                e.push("clips.output_dir", why.to_string());
            }
        }

        let h = &self.hotkeys;
        e.text("hotkeys.save_clip", &h.save_clip);
        e.text("hotkeys.toggle_buffer", &h.toggle_buffer);
        if h.save_clip.eq_ignore_ascii_case(&h.toggle_buffer) {
            e.push(
                "hotkeys.toggle_buffer",
                "must differ from hotkeys.save_clip".into(),
            );
        }
        if e.0.is_empty() { Ok(()) } else { Err(e.0) }
    }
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

    #[test]
    fn defaults_are_valid_and_buffer_is_150s() {
        let s = AppSettings::default();
        assert_eq!(s.validate(), Ok(()));
        assert_eq!(s.replay.buffer_seconds, 150);
    }

    /// SEC-301: capturing the whole output device for game audio is opt-in, and settings
    /// files written before the field existed read as "off".
    #[test]
    fn system_loopback_fallback_is_opt_in() {
        let s = AppSettings::default();
        assert!(!s.audio.allow_system_loopback_fallback);
        let mut v = serde_json::to_value(&s.audio).unwrap();
        v.as_object_mut()
            .unwrap()
            .remove("allow_system_loopback_fallback");
        let old: AudioSettings = serde_json::from_value(v).unwrap();
        assert!(!old.allow_system_loopback_fallback);
        assert_eq!(old, s.audio);
        let mut on = AppSettings::default();
        on.audio.allow_system_loopback_fallback = true;
        assert_eq!(on.validate(), Ok(()));
        let json = serde_json::to_string(&on.audio).unwrap();
        assert!(
            json.contains(r#""allow_system_loopback_fallback":true"#),
            "{json}"
        );
    }

    #[test]
    fn clips_folder_must_be_local_and_absolute() {
        let mut s = AppSettings::default();
        for ok in [r"D:\Clips", r"C:\Users\p\Videos\CSL Capture"] {
            s.clips.output_dir = Some(ok.into());
            assert_eq!(s.validate(), Ok(()), "{ok}");
        }
        for bad in [
            r"\\attacker.example\share\clips",
            r"\\?\UNC\attacker.example\share",
            r"\\.\pipe\csl",
            "//attacker.example/share",
            "relative/clips",
            r"C:\clips\..\..\Windows",
            r"C:\clips\CON",
        ] {
            s.clips.output_dir = Some(bad.into());
            let fields: Vec<String> = s
                .validate()
                .unwrap_err()
                .into_iter()
                .map(|e| e.field)
                .collect();
            assert_eq!(fields, ["clips.output_dir"], "{bad}");
        }
    }

    #[test]
    fn out_of_range_values_are_reported_per_field() {
        let mut s = AppSettings::default();
        s.video.fps = 500;
        s.audio.microphone.volume = f32::NAN;
        s.audio.game.volume = 3.0;
        s.replay.buffer_seconds = 5;
        s.clips.min_score = 101.0;
        s.video.rate_control = RateControl::Vbr {
            target_kbps: 40_000,
            max_kbps: 20_000,
        };
        s.hotkeys.toggle_buffer = "alt+f10".into();
        let fields: Vec<String> = s
            .validate()
            .unwrap_err()
            .into_iter()
            .map(|e| e.field)
            .collect();
        for f in [
            "video.fps",
            "audio.microphone.volume",
            "audio.game.volume",
            "replay.buffer_seconds",
            "clips.min_score",
            "video.rate_control.max_kbps",
            "clips.manual_clip_seconds",
            "hotkeys.toggle_buffer",
        ] {
            assert!(fields.iter().any(|x| x == f), "{f} missing in {fields:?}");
        }
    }
}
