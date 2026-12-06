//! Persistent `AppSettings` (JSON in the app config dir) with validation.
//!
//! The validation rules below are mirrored by `src/lib/settingsValidation.ts` so the UI can
//! show inline errors before saving; the core re-validates every save.

use crate::contracts_ext::{CommandError, FieldError};
use csl_contracts::settings::{AppSettings, CaptureTarget, RateControl, Resolution};
use std::fs;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::RwLock;
use tauri_plugin_global_shortcut::Shortcut;

pub const FPS_RANGE: (u32, u32) = (30, 240);
pub const FIT_WIDTH_RANGE: (u32, u32) = (640, 7680);
pub const FIT_HEIGHT_RANGE: (u32, u32) = (360, 4320);
pub const BITRATE_KBPS_RANGE: (u32, u32) = (2_000, 150_000);
pub const VBR_MAX_KBPS: u32 = 200_000;
pub const QP_MAX: u8 = 51;
pub const KEYFRAME_MS_RANGE: (u32, u32) = (250, 10_000);
pub const VOLUME_MAX: f32 = 2.0;
pub const AUDIO_BITRATE_RANGE: (u32, u32) = (64, 320);
pub const SAMPLE_RATES: [u32; 2] = [44_100, 48_000];
pub const BUFFER_SECONDS_RANGE: (u32, u32) = (10, 1_200);
pub const BUFFER_MEMORY_MB_RANGE: (u32, u32) = (256, 16_384);
pub const PRE_ROLL_MS_MAX: u32 = 60_000;
pub const POST_ROLL_MS_MAX: u32 = 30_000;
pub const MANUAL_CLIP_SECONDS_RANGE: (u32, u32) = (5, 300);
pub const UPLOAD_KBPS_RANGE: (u32, u32) = (256, 1_000_000);
pub const IN_MATCH_UPLOAD_KBPS_RANGE: (u32, u32) = (128, 1_000_000);
pub const MONITOR_INDEX_MAX: u32 = 15;

struct Issues(Vec<FieldError>);

impl Issues {
    fn push(&mut self, field: &str, message: impl Into<String>) {
        self.0.push(FieldError {
            field: field.into(),
            message: message.into(),
        });
    }
    fn range(&mut self, field: &str, value: u32, (lo, hi): (u32, u32), unit: &str) {
        if value < lo || value > hi {
            self.push(field, format!("Must be between {lo} and {hi}{unit}."));
        }
    }
}

fn is_exe_name(name: &str) -> bool {
    let trimmed = name.trim();
    trimmed.len() > 4
        && trimmed.to_ascii_lowercase().ends_with(".exe")
        && !trimmed.contains(['/', '\\', ':'])
}

/// Absolute path on the host, or a Windows absolute path (drive or UNC) when validated
/// elsewhere (tests run on Linux).
fn is_absolute_path(p: &str) -> bool {
    let b = p.as_bytes();
    Path::new(p).is_absolute()
        || (b.len() >= 3
            && b[0].is_ascii_alphabetic()
            && b[1] == b':'
            && matches!(b[2], b'\\' | b'/'))
        || p.starts_with("\\\\")
}

/// Validate settings. Returns every problem at once so the UI can mark all fields.
pub fn validate(s: &AppSettings) -> Result<(), Vec<FieldError>> {
    let mut v = Issues(Vec::new());

    // Video
    v.range("video.fps", s.video.fps, FPS_RANGE, " fps");
    if let Resolution::Fit { width, height } = s.video.resolution {
        v.range("video.resolution.width", width, FIT_WIDTH_RANGE, " px");
        v.range("video.resolution.height", height, FIT_HEIGHT_RANGE, " px");
    }
    match s.video.rate_control {
        RateControl::Cbr { kbps } => {
            v.range("video.rate_control.kbps", kbps, BITRATE_KBPS_RANGE, " kbps")
        }
        RateControl::Vbr {
            target_kbps,
            max_kbps,
        } => {
            v.range(
                "video.rate_control.target_kbps",
                target_kbps,
                BITRATE_KBPS_RANGE,
                " kbps",
            );
            if max_kbps < target_kbps {
                v.push(
                    "video.rate_control.max_kbps",
                    "Peak bitrate must be at least the target bitrate.",
                );
            } else if max_kbps > VBR_MAX_KBPS {
                v.push(
                    "video.rate_control.max_kbps",
                    format!("Must be at most {VBR_MAX_KBPS} kbps."),
                );
            }
        }
        RateControl::Cqp { qp } => {
            if qp > QP_MAX {
                v.push(
                    "video.rate_control.qp",
                    format!("Must be between 0 and {QP_MAX}."),
                );
            }
        }
    }
    v.range(
        "video.keyframe_interval_ms",
        s.video.keyframe_interval_ms,
        KEYFRAME_MS_RANGE,
        " ms",
    );
    match &s.video.capture_target {
        CaptureTarget::GameWindow { exe_name } => {
            if !is_exe_name(exe_name) {
                v.push(
                    "video.capture_target.exe_name",
                    "Enter an executable name such as RustClient.exe.",
                );
            }
        }
        CaptureTarget::Monitor { index } => {
            if *index > MONITOR_INDEX_MAX {
                v.push("video.capture_target.index", "Unknown monitor.");
            }
        }
    }

    // Audio
    for (name, src) in [
        ("game", &s.audio.game),
        ("voice", &s.audio.voice),
        ("microphone", &s.audio.microphone),
    ] {
        if !src.volume.is_finite() || src.volume < 0.0 || src.volume > VOLUME_MAX {
            v.push(
                &format!("audio.{name}.volume"),
                "Volume must be between 0% and 200%.",
            );
        }
        if let Some(id) = &src.device_id {
            if id.trim().is_empty() {
                v.push(&format!("audio.{name}.device_id"), "Invalid device.");
            }
        }
    }
    if s.audio.voice.enabled && s.audio.voice_process_names.is_empty() {
        v.push(
            "audio.voice_process_names",
            "Add at least one voice app (e.g. Discord.exe) or turn voice capture off.",
        );
    }
    if s.audio.voice_process_names.iter().any(|n| !is_exe_name(n)) {
        v.push(
            "audio.voice_process_names",
            "Each voice app must be an executable name such as Discord.exe.",
        );
    }
    if !SAMPLE_RATES.contains(&s.audio.sample_rate) {
        v.push(
            "audio.sample_rate",
            "Sample rate must be 44.1 kHz or 48 kHz.",
        );
    }
    v.range(
        "audio.bitrate_kbps",
        s.audio.bitrate_kbps,
        AUDIO_BITRATE_RANGE,
        " kbps",
    );

    // Replay buffer
    v.range(
        "replay.buffer_seconds",
        s.replay.buffer_seconds,
        BUFFER_SECONDS_RANGE,
        " s",
    );
    v.range(
        "replay.max_memory_mb",
        s.replay.max_memory_mb,
        BUFFER_MEMORY_MB_RANGE,
        " MB",
    );

    // Clips
    if !s.clips.min_score.is_finite() || !(0.0..=100.0).contains(&s.clips.min_score) {
        v.push("clips.min_score", "Must be between 0 and 100.");
    }
    if s.clips.pre_roll_ms > PRE_ROLL_MS_MAX {
        v.push("clips.pre_roll_ms", "Must be at most 60 s.");
    }
    if s.clips.post_roll_ms > POST_ROLL_MS_MAX {
        v.push("clips.post_roll_ms", "Must be at most 30 s.");
    }
    v.range(
        "clips.manual_clip_seconds",
        s.clips.manual_clip_seconds,
        MANUAL_CLIP_SECONDS_RANGE,
        " s",
    );
    if s.clips.manual_clip_seconds > s.replay.buffer_seconds {
        v.push(
            "clips.manual_clip_seconds",
            "Cannot be longer than the replay buffer.",
        );
    }
    if let Some(dir) = &s.clips.output_dir {
        if dir.trim().is_empty() || !is_absolute_path(dir) {
            v.push("clips.output_dir", "Choose an absolute folder path.");
        }
    }

    // Uploads
    if s.upload.max_upload_kbps != 0 {
        v.range(
            "upload.max_upload_kbps",
            s.upload.max_upload_kbps,
            UPLOAD_KBPS_RANGE,
            " kbps (or 0 for unlimited)",
        );
    }
    v.range(
        "upload.in_match_max_upload_kbps",
        s.upload.in_match_max_upload_kbps,
        IN_MATCH_UPLOAD_KBPS_RANGE,
        " kbps",
    );

    // Hotkeys
    let save = Shortcut::from_str(&s.hotkeys.save_clip);
    let toggle = Shortcut::from_str(&s.hotkeys.toggle_buffer);
    if save.is_err() {
        v.push("hotkeys.save_clip", "Not a valid shortcut.");
    }
    if toggle.is_err() {
        v.push("hotkeys.toggle_buffer", "Not a valid shortcut.");
    }
    if let (Ok(a), Ok(b)) = (save, toggle) {
        if a == b {
            v.push(
                "hotkeys.toggle_buffer",
                "Must differ from the save-clip shortcut.",
            );
        }
    }

    if v.0.is_empty() { Ok(()) } else { Err(v.0) }
}

/// Settings persisted as pretty JSON at `<app config dir>/settings.json`.
pub struct SettingsStore {
    path: PathBuf,
    current: RwLock<AppSettings>,
}

impl SettingsStore {
    /// Load from disk. A missing file yields defaults; an unreadable or invalid file is moved
    /// aside (`settings.invalid-<unix_ms>.json`) and replaced by defaults so the app can start.
    pub fn load(path: PathBuf) -> Self {
        let settings = match fs::read_to_string(&path) {
            Ok(text) => match serde_json::from_str::<AppSettings>(&text) {
                Ok(s) if validate(&s).is_ok() => s,
                Ok(_) | Err(_) => {
                    tracing::warn!(path = %path.display(), "settings invalid; using defaults");
                    let ts = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_millis())
                        .unwrap_or_default();
                    let aside = path.with_file_name(format!("settings.invalid-{ts}.json"));
                    if let Err(e) = fs::rename(&path, &aside) {
                        tracing::warn!(error = %e, "could not move invalid settings aside");
                    }
                    AppSettings::default()
                }
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => AppSettings::default(),
            Err(e) => {
                tracing::warn!(error = %e, "could not read settings; using defaults");
                AppSettings::default()
            }
        };
        Self {
            path,
            current: RwLock::new(settings),
        }
    }

    pub fn get(&self) -> AppSettings {
        match self.current.read() {
            Ok(g) => g.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }

    /// Validate, persist atomically (write temp file + rename), then update the cache.
    pub fn save(&self, settings: AppSettings) -> Result<AppSettings, CommandError> {
        validate(&settings).map_err(CommandError::validation)?;
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| CommandError::io("Could not create the settings folder", &e))?;
        }
        let json = serde_json::to_vec_pretty(&settings)
            .map_err(|e| CommandError::internal(format!("serialize settings: {e}")))?;
        let tmp = self.path.with_extension("json.tmp");
        fs::write(&tmp, json).map_err(|e| CommandError::io("Could not write settings", &e))?;
        fs::rename(&tmp, &self.path)
            .map_err(|e| CommandError::io("Could not replace settings", &e))?;
        match self.current.write() {
            Ok(mut g) => *g = settings.clone(),
            Err(poisoned) => *poisoned.into_inner() = settings.clone(),
        }
        Ok(settings)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fields(s: &AppSettings) -> Vec<String> {
        validate(s)
            .err()
            .unwrap_or_default()
            .into_iter()
            .map(|f| f.field)
            .collect()
    }

    #[test]
    fn defaults_are_valid() {
        assert_eq!(validate(&AppSettings::default()), Ok(()));
    }

    #[test]
    fn rejects_out_of_range_values() {
        let mut s = AppSettings::default();
        s.video.fps = 25;
        s.video.rate_control = RateControl::Vbr {
            target_kbps: 20_000,
            max_kbps: 10_000,
        };
        s.clips.min_score = 120.0;
        s.clips.manual_clip_seconds = 600;
        s.hotkeys.toggle_buffer = s.hotkeys.save_clip.clone();
        let f = fields(&s);
        assert!(f.contains(&"video.fps".to_string()));
        assert!(f.contains(&"video.rate_control.max_kbps".to_string()));
        assert!(f.contains(&"clips.min_score".to_string()));
        assert!(f.contains(&"clips.manual_clip_seconds".to_string()));
        assert!(f.contains(&"hotkeys.toggle_buffer".to_string()));
    }

    #[test]
    fn rejects_bad_hotkey_and_relative_dir() {
        let mut s = AppSettings::default();
        s.hotkeys.save_clip = "Banana+Q".into();
        s.clips.output_dir = Some("relative/dir".into());
        let f = fields(&s);
        assert!(f.contains(&"hotkeys.save_clip".to_string()));
        assert!(f.contains(&"clips.output_dir".to_string()));
        s.clips.output_dir = Some("D:\\Clips".into());
        s.hotkeys.save_clip = "Ctrl+Shift+S".into();
        assert_eq!(validate(&s), Ok(()));
    }

    #[test]
    fn save_and_reload_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let store = SettingsStore::load(path.clone());
        assert_eq!(store.get(), AppSettings::default());
        let mut s = store.get();
        s.video.fps = 144;
        store.save(s.clone()).unwrap();
        assert_eq!(SettingsStore::load(path).get(), s);
    }

    #[test]
    fn invalid_save_is_rejected_and_not_persisted() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let store = SettingsStore::load(path.clone());
        let mut s = store.get();
        s.video.fps = 1_000;
        let err = store.save(s).unwrap_err();
        assert_eq!(err.code, crate::contracts_ext::ErrorCode::ValidationFailed);
        assert_eq!(err.fields[0].field, "video.fps");
        assert!(!path.exists());
    }

    #[test]
    fn corrupt_file_is_moved_aside() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        fs::write(&path, "{ not json").unwrap();
        let store = SettingsStore::load(path.clone());
        assert_eq!(store.get(), AppSettings::default());
        assert!(!path.exists());
        let moved = fs::read_dir(dir.path()).unwrap().count();
        assert_eq!(moved, 1);
    }
}
