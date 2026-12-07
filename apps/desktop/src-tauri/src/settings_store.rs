//! Persistent `AppSettings` (local database KV) with validation.
//!
//! The friendly rules below are mirrored by `src/lib/settingsValidation.ts` so the UI can show
//! inline errors before saving; the core re-validates every save, including the shared
//! `csl_contracts` limits ([`validate_all`]). Product limits here are equal to or stricter than
//! `csl_contracts::settings::limits`.

use crate::contracts_ext::{CommandError, FieldError};
use csl_contracts::settings::{AppSettings, CaptureTarget, RateControl, Resolution};
use csl_localdb::LocalDb;
use std::fs;
use std::path::Path;
use std::str::FromStr;
use std::sync::RwLock;
use tauri_plugin_global_shortcut::Shortcut;

pub const FPS_RANGE: (u32, u32) = (30, 240);
pub const FIT_WIDTH_RANGE: (u32, u32) = (640, 7680);
pub const FIT_HEIGHT_RANGE: (u32, u32) = (360, 4320);
pub const BITRATE_KBPS_RANGE: (u32, u32) = (2_000, 150_000);
pub const VBR_MAX_KBPS: u32 = 150_000;
pub const QP_MAX: u8 = 51;
pub const KEYFRAME_MS_RANGE: (u32, u32) = (250, 10_000);
pub const VOLUME_MAX: f32 = 2.0;
pub const AUDIO_BITRATE_RANGE: (u32, u32) = (64, 320);
pub const SAMPLE_RATES: [u32; 2] = [44_100, 48_000];
pub const BUFFER_SECONDS_RANGE: (u32, u32) = (10, 600);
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

/// SEC-206 / SEC-210: why `dir` cannot be the clips folder, if it cannot. The folder must be a
/// full local path (`X:\…`; no UNC, `\\?\`, `\\.\` device or relative paths — the shared
/// `csl_contracts::paths` rules the recorder applies too), on a local drive, and neither a
/// whole drive nor the user profile folder itself (the WebView may read the clips folder,
/// SEC-210). Dev hosts also accept a Windows path so settings files and tests are portable.
pub fn clips_dir_problem(dir: &str) -> Option<String> {
    use csl_contracts::paths::{PathFlavor, check_local_dir};
    let host = check_local_dir(dir, PathFlavor::host());
    let portable = cfg!(not(windows)) && check_local_dir(dir, PathFlavor::Windows).is_ok();
    if let Err(why) = host
        && !portable
    {
        return Some(format!("The clips folder {why}."));
    }
    let is_sep = |c: char| c == '\\' || c == '/';
    let below_drive = match dir.as_bytes() {
        [letter, b':', ..] if letter.is_ascii_alphabetic() => &dir[2..],
        _ => dir,
    };
    if below_drive.chars().all(is_sep) {
        return Some("Choose a folder, not a whole drive.".into());
    }
    let trimmed = dir.trim_end_matches(is_sep);
    if std::env::home_dir().is_some_and(|home| {
        let home = home.display().to_string();
        let home = home.trim_end_matches(is_sep);
        if cfg!(windows) {
            home.eq_ignore_ascii_case(trimmed)
        } else {
            home == trimmed
        }
    }) {
        return Some("Choose a folder inside your user folder, not the user folder itself.".into());
    }
    #[cfg(windows)]
    if !csl_capture::win::fs::is_local_drive(Path::new(dir)) {
        return Some("The clips folder must be on a local drive (not a network drive).".into());
    }
    None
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
        if let Some(id) = &src.device_id
            && id.trim().is_empty()
        {
            v.push(&format!("audio.{name}.device_id"), "Invalid device.");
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
        if dir.trim().is_empty() {
            v.push("clips.output_dir", "Choose an absolute folder path.");
        } else if let Some(why) = clips_dir_problem(dir) {
            v.push("clips.output_dir", &why);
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
    if let (Ok(a), Ok(b)) = (save, toggle)
        && a == b
    {
        v.push(
            "hotkeys.toggle_buffer",
            "Must differ from the save-clip shortcut.",
        );
    }

    if v.0.is_empty() { Ok(()) } else { Err(v.0) }
}

/// Local validation (friendly messages, desktop-only rules) plus the contracts'
/// [`AppSettings::validate`] for every field the local rules did not already report, so a
/// saved value always satisfies the shared limits (ADR-0011 C-3).
pub fn validate_all(s: &AppSettings) -> Result<(), Vec<FieldError>> {
    let mut errors = validate(s).err().unwrap_or_default();
    if let Err(shared) = s.validate() {
        for e in shared {
            if !errors.iter().any(|x| x.field == e.field) {
                errors.push(e);
            }
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

const SETTINGS_KEY: &str = "app_settings";

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or_default()
}

/// Settings persisted in the local database (`csl-localdb` KV, key `app_settings`).
pub struct SettingsStore {
    db: LocalDb,
    current: RwLock<AppSettings>,
}

impl SettingsStore {
    /// Load from the database. On the first start after T1.07 the old `settings.json` (if any)
    /// is imported once and renamed to `settings.json.migrated` (`.invalid` if it was
    /// unusable). An invalid stored value is kept under `app_settings.invalid-<unix_ms>` and
    /// replaced by defaults so the app can start.
    pub fn load(db: LocalDb, legacy_json: Option<&Path>) -> Self {
        let stored = db
            .get_json::<AppSettings>(SETTINGS_KEY)
            .unwrap_or_else(|e| {
                tracing::warn!(error = %e, "stored settings unreadable; using defaults");
                None
            });
        let settings = match stored {
            Some(s) if validate_all(&s).is_ok() => s,
            Some(s) => {
                tracing::warn!("stored settings invalid; using defaults");
                let _ = db.set_json(&format!("{SETTINGS_KEY}.invalid-{}", now_ms()), &s);
                AppSettings::default()
            }
            None => legacy_json
                .and_then(migrate_legacy_file)
                .unwrap_or_default(),
        };
        if let Err(e) = db.set_json(SETTINGS_KEY, &settings) {
            tracing::warn!(error = %e, "could not persist settings");
        }
        Self {
            db,
            current: RwLock::new(settings),
        }
    }

    pub fn get(&self) -> AppSettings {
        match self.current.read() {
            Ok(g) => g.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }

    /// Validate, persist (one SQLite statement, atomic), then update the cache.
    pub fn save(&self, settings: AppSettings) -> Result<AppSettings, CommandError> {
        validate_all(&settings).map_err(CommandError::validation)?;
        self.db
            .set_json(SETTINGS_KEY, &settings)
            .map_err(|e| CommandError::internal(format!("Could not save settings: {e}")))?;
        match self.current.write() {
            Ok(mut g) => *g = settings.clone(),
            Err(poisoned) => *poisoned.into_inner() = settings.clone(),
        }
        Ok(settings)
    }
}

/// T1.07 kept settings as JSON in the config dir. Import it once if it is valid.
fn migrate_legacy_file(path: &Path) -> Option<AppSettings> {
    let text = fs::read_to_string(path).ok()?;
    let parsed = serde_json::from_str::<AppSettings>(&text)
        .ok()
        .filter(|s| validate_all(s).is_ok());
    let suffix = if parsed.is_some() {
        "json.migrated"
    } else {
        "json.invalid"
    };
    if let Err(e) = fs::rename(path, path.with_extension(suffix)) {
        tracing::warn!(error = %e, "could not rename the old settings file");
    }
    if parsed.is_some() {
        tracing::info!("imported settings.json into the local database");
    }
    parsed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fields(s: &AppSettings) -> Vec<String> {
        validate_all(s)
            .err()
            .unwrap_or_default()
            .into_iter()
            .map(|f| f.field)
            .collect()
    }

    fn db() -> LocalDb {
        LocalDb::open_in_memory().unwrap()
    }

    #[test]
    fn defaults_are_valid() {
        assert_eq!(validate_all(&AppSettings::default()), Ok(()));
        // ADR-0013 privacy defaults.
        let d = AppSettings::default();
        assert!(!d.audio.voice.enabled && !d.audio.microphone.enabled);
        assert!(!d.audio.include_voice_in_mix && !d.upload.upload_voice_tracks);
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
        for want in [
            "video.fps",
            "video.rate_control.max_kbps",
            "clips.min_score",
            "clips.manual_clip_seconds",
            "hotkeys.toggle_buffer",
        ] {
            assert!(f.contains(&want.to_string()), "{want} missing in {f:?}");
        }
    }

    #[test]
    fn shared_contract_limits_are_enforced_too() {
        let mut s = AppSettings::default();
        // Allowed by the T1.07 local range, rejected by csl_contracts (10..=600).
        s.replay.buffer_seconds = 900;
        assert!(fields(&s).contains(&"replay.buffer_seconds".to_string()));
        // A field only the contracts check: too many voice apps.
        let mut s = AppSettings::default();
        s.audio.voice_process_names = (0..20).map(|i| format!("v{i}.exe")).collect();
        assert!(fields(&s).contains(&"audio.voice_process_names".to_string()));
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
        assert_eq!(validate_all(&s), Ok(()));
    }

    /// SEC-206 / SEC-210: UNC, device, relative and drive-root clips folders are refused.
    #[test]
    fn sec_206_clips_folder_must_be_a_local_folder() {
        for bad in [
            r"\\nas\share\clips",
            "//nas/share/clips",
            r"\\?\C:\clips",
            r"\\.\PhysicalDrive0",
            r"\??\C:\clips",
            r"\\?\UNC\nas\share",
            r"clips",
            r"C:clips",
            r"\clips",
            r"C:\clips\..\Windows",
            r"C:\",
            "C:/",
            r"D:\CON",
        ] {
            assert!(clips_dir_problem(bad).is_some(), "{bad}");
            let mut s = AppSettings::default();
            s.clips.output_dir = Some(bad.into());
            assert!(
                fields(&s).contains(&"clips.output_dir".to_string()),
                "{bad}"
            );
        }
        for ok in [
            r"D:\Clips",
            r"C:\Users\p\Videos\CSL Capture",
            "E:/Recordings/CSL",
        ] {
            assert_eq!(clips_dir_problem(ok), None, "{ok}");
        }
        if cfg!(unix) {
            assert!(clips_dir_problem("/").is_some());
            assert_eq!(clips_dir_problem("/home/p/Videos/CSL Capture"), None);
        }
        if let Some(home) = std::env::home_dir() {
            let home = home.display().to_string();
            assert!(clips_dir_problem(&home).is_some(), "{home}");
            assert!(clips_dir_problem(&format!("{home}/")).is_some(), "{home}/");
        }
    }

    #[test]
    fn save_and_reload_round_trip() {
        let db = db();
        let store = SettingsStore::load(db.clone(), None);
        assert_eq!(store.get(), AppSettings::default());
        let mut s = store.get();
        s.video.fps = 144;
        store.save(s.clone()).unwrap();
        assert_eq!(SettingsStore::load(db, None).get(), s);
    }

    /// SEC-301: the whole-PC game audio fallback is off by default, survives a save and a
    /// reload, and settings stored before the field existed load with it off.
    #[test]
    fn sec_301_system_loopback_fallback_round_trip() {
        let db = db();
        let store = SettingsStore::load(db.clone(), None);
        assert!(!store.get().audio.allow_system_loopback_fallback);
        let mut s = store.get();
        s.audio.allow_system_loopback_fallback = true;
        assert_eq!(store.save(s.clone()).unwrap(), s);
        let reloaded = SettingsStore::load(db.clone(), None).get();
        assert!(reloaded.audio.allow_system_loopback_fallback);
        assert_eq!(reloaded, s);

        // A value stored by an older build: no `allow_system_loopback_fallback` key.
        let mut old = serde_json::to_value(AppSettings::default()).unwrap();
        old["audio"]
            .as_object_mut()
            .unwrap()
            .remove("allow_system_loopback_fallback")
            .unwrap();
        old["audio"]["include_voice_in_mix"] = true.into();
        db.set_json(SETTINGS_KEY, &old).unwrap();
        let loaded = SettingsStore::load(db, None).get();
        assert!(!loaded.audio.allow_system_loopback_fallback);
        assert!(loaded.audio.include_voice_in_mix, "other values are kept");
    }

    #[test]
    fn invalid_save_is_rejected_and_not_persisted() {
        let db = db();
        let store = SettingsStore::load(db.clone(), None);
        let mut s = store.get();
        s.video.fps = 1_000;
        let err = store.save(s).unwrap_err();
        assert_eq!(err.code, crate::contracts_ext::ErrorCode::ValidationFailed);
        assert_eq!(err.fields[0].field, "video.fps");
        assert_eq!(SettingsStore::load(db, None).get(), AppSettings::default());
    }

    #[test]
    fn legacy_json_is_imported_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let mut s = AppSettings::default();
        s.video.fps = 120;
        fs::write(&path, serde_json::to_vec(&s).unwrap()).unwrap();
        let db = db();
        assert_eq!(SettingsStore::load(db.clone(), Some(&path)).get(), s);
        assert!(!path.exists());
        assert!(dir.path().join("settings.json.migrated").exists());
        // The database now owns the value; a reappearing file is ignored.
        fs::write(&path, b"{}").unwrap();
        assert_eq!(SettingsStore::load(db, Some(&path)).get(), s);
    }

    #[test]
    fn corrupt_legacy_file_falls_back_to_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        fs::write(&path, "{ not json").unwrap();
        let store = SettingsStore::load(db(), Some(&path));
        assert_eq!(store.get(), AppSettings::default());
        assert!(dir.path().join("settings.json.invalid").exists());
    }

    #[test]
    fn invalid_stored_value_is_kept_aside() {
        let db = db();
        let mut bad = AppSettings::default();
        bad.video.fps = 5;
        db.set_json(SETTINGS_KEY, &bad).unwrap();
        assert_eq!(
            SettingsStore::load(db.clone(), None).get(),
            AppSettings::default()
        );
        assert_eq!(db.load_app_settings().unwrap(), AppSettings::default());
    }
}
