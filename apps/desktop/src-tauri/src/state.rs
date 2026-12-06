//! Shared application state managed by Tauri, plus status/notice broadcasting.

use crate::clip_repo::ClipRepository;
use crate::contracts_ext::events;
use crate::integration::{Cloud, Recorder};
use crate::settings_store::SettingsStore;
use csl_contracts::desktop::{AppStatus, Notice, NoticeLevel};
use csl_contracts::recorder::{RecorderState, RecorderStatus};
use csl_contracts::settings::AppSettings;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_notification::NotificationExt;

/// Folders resolved once at startup.
#[derive(Debug, Clone)]
pub struct AppPaths {
    pub config_dir: PathBuf,
    pub data_dir: PathBuf,
    pub logs_dir: PathBuf,
    /// `%USERPROFILE%\Videos\CSL Capture` (ClipSettings::output_dir = None).
    pub default_clips_dir: PathBuf,
}

impl AppPaths {
    pub fn settings_file(&self) -> PathBuf {
        self.config_dir.join("settings.json")
    }
    pub fn clip_index(&self) -> PathBuf {
        self.data_dir.join("library").join("clips.json")
    }
    pub fn clips_dir(&self, settings: &AppSettings) -> PathBuf {
        settings
            .clips
            .output_dir
            .as_ref()
            .map(PathBuf::from)
            .unwrap_or_else(|| self.default_clips_dir.clone())
    }
}

pub struct AppState {
    pub paths: AppPaths,
    pub settings: SettingsStore,
    pub clips: Box<dyn ClipRepository>,
    pub recorder: Box<dyn Recorder>,
    pub cloud: Box<dyn Cloud>,
    status: Mutex<AppStatus>,
    /// Set by the tray "Quit" item so the close handler lets the window go.
    pub quitting: AtomicBool,
}

impl AppState {
    pub fn new(
        paths: AppPaths,
        settings: SettingsStore,
        clips: Box<dyn ClipRepository>,
        recorder: Box<dyn Recorder>,
        cloud: Box<dyn Cloud>,
    ) -> Self {
        let status = AppStatus {
            recorder: idle_recorder_status(),
            recorder_connected: recorder.is_connected(),
            signed_in: false,
            realtime_connected: false,
            live_match: None,
            uploads_active: 0,
            uploads_queued: 0,
        };
        Self {
            paths,
            settings,
            clips,
            recorder,
            cloud,
            status: Mutex::new(status),
            quitting: AtomicBool::new(false),
        }
    }

    pub fn status(&self) -> AppStatus {
        match self.status.lock() {
            Ok(g) => g.clone(),
            Err(p) => p.into_inner().clone(),
        }
    }

    /// Apply `f` to the status; when it changed, emit `app://status` and refresh the tray.
    /// This is the only way status reaches the UI (push, never polled).
    #[allow(dead_code)] // first callers arrive with the recorder supervisor / realtime client (P2)
    pub fn update_status(&self, app: &AppHandle, f: impl FnOnce(&mut AppStatus)) {
        let snapshot = {
            let mut guard = match self.status.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            let before = guard.clone();
            f(&mut guard);
            if *guard == before {
                return;
            }
            guard.clone()
        };
        if let Err(e) = app.emit(events::STATUS, &snapshot) {
            tracing::warn!(error = %e, "emit status failed");
        }
        crate::tray::refresh(app, &snapshot);
    }
}

pub fn idle_recorder_status() -> RecorderStatus {
    RecorderStatus {
        state: RecorderState::Idle,
        encoder: None,
        capture_width: 0,
        capture_height: 0,
        fps_actual: 0.0,
        frames_dropped: 0,
        buffered_ms: 0,
        buffered_bytes: 0,
        encode_latency_us: 0,
        target_process: None,
    }
}

/// Toast in the UI (`app://notification`); when the main window is hidden (tray) or
/// minimised, also raise a native OS notification so the player sees it in-game.
pub fn notify(app: &AppHandle, level: NoticeLevel, title: &str, body: &str) {
    let notice = Notice {
        level,
        title: title.into(),
        body: body.into(),
    };
    if let Err(e) = app.emit(events::NOTIFICATION, &notice) {
        tracing::warn!(error = %e, "emit notice failed");
    }
    let window_visible = app
        .get_webview_window("main")
        .map(|w| w.is_visible().unwrap_or(false) && !w.is_minimized().unwrap_or(false))
        .unwrap_or(false);
    if !window_visible {
        if let Err(e) = app.notification().builder().title(title).body(body).show() {
            tracing::warn!(error = %e, "native notification failed");
        }
    }
}
