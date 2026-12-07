//! CSL Capture desktop core (Tauri v2).
//!
//! The Rust core owns all I/O. The web UI talks to it only through the typed commands in
//! [`commands`] and the `app://…` events (API.md §5). See ARCHITECTURE.md §9.
//!
//! [`core::Core`] holds the app logic independent of Tauri; this file wires it to Tauri:
//! events ([`TauriSink`]), tray, hotkeys, autostart, and a graceful shutdown on exit.

// SEC-211: http loopback upload storage is for debug builds against a local backend only.
#[cfg(all(feature = "dev-loopback", not(debug_assertions)))]
compile_error!(
    "the `dev-loopback` feature is dev only (http loopback upload storage); never build a release with it"
);

mod auth;
mod commands;
pub mod contracts_ext;
mod core;
mod hotkeys;
mod hub;
mod library;
mod logging;
mod media;
mod realtime;
mod recorder;
mod round_gate;
mod settings_store;
mod sysmem;
mod timesync;
mod token_store;
mod tray;
mod uploads;
mod url_policy;
mod util;

use crate::contracts_ext::{AuthEvent, FeedItem, RecorderHealth, UploadDetail, events};
use crate::core::{ApiConfig, AppPaths, Core, CoreConfig};
use crate::hub::{UiSink, notice};
use crate::recorder::{Backoff, Launcher, ProcessLauncher};
use csl_contracts::clip::ClipMetadata;
use csl_contracts::desktop::{AppStatus, ClipSavedNotice, Notice, NoticeLevel, UploadProgress};
use csl_contracts::highlight::Highlight;
use csl_contracts::settings::AppSettings;
use serde::Serialize;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use tauri::{App, AppHandle, Emitter, Manager, RunEvent, WindowEvent};
use tauri_plugin_autostart::{MacosLauncher, ManagerExt};
use tauri_plugin_notification::NotificationExt;

/// Passed by the OS autostart entry so a login launch can be told apart from a user launch.
const AUTOSTART_ARG: &str = "--autostart";

/// Set by the tray "Quit" item so the close handler lets the window go.
#[derive(Default)]
pub struct Quitting(pub AtomicBool);

/// API origin: `CSL_API_BASE_URL` at build time (release/CI); in debug builds `CSL_API_URL`
/// at run time overrides it (local backend). `None`: cloud features report "not available".
fn api_base_url() -> Option<String> {
    let runtime = if cfg!(debug_assertions) {
        std::env::var("CSL_API_URL").ok()
    } else {
        None
    };
    runtime
        .or_else(|| option_env!("CSL_API_BASE_URL").map(str::to_owned))
        .map(|s| s.trim().trim_end_matches('/').to_owned())
        .filter(|s| {
            s.starts_with("https://") || (cfg!(debug_assertions) && s.starts_with("http://"))
        })
}

/// Pushes core events to the webview (`app://…`) and keeps the tray in sync.
struct TauriSink {
    app: AppHandle,
}

impl TauriSink {
    fn emit<T: Serialize + Clone>(&self, event: &str, payload: &T) {
        if let Err(e) = self.app.emit(event, payload) {
            tracing::warn!(event, error = %e, "emit failed");
        }
    }

    fn window_visible(&self) -> bool {
        self.app
            .get_webview_window("main")
            .map(|w| w.is_visible().unwrap_or(false) && !w.is_minimized().unwrap_or(false))
            .unwrap_or(false)
    }

    /// Native OS notification when the player cannot see the window (in game / tray).
    fn native(&self, title: &str, body: &str) {
        if !self.window_visible()
            && let Err(e) = self
                .app
                .notification()
                .builder()
                .title(title)
                .body(body)
                .show()
        {
            tracing::warn!(error = %e, "native notification failed");
        }
    }
}

impl UiSink for TauriSink {
    fn status(&self, status: &AppStatus) {
        self.emit(events::STATUS, status);
        tray::refresh(&self.app, status);
    }
    fn clip_saved(&self, n: &ClipSavedNotice) {
        self.emit(events::CLIP_SAVED, n);
        self.native("Clip saved", &n.clip.title);
    }
    fn clip_updated(&self, clip: &ClipMetadata) {
        self.emit(events::CLIP_UPDATED, clip);
    }
    fn upload_progress(&self, p: &UploadProgress) {
        self.emit(events::UPLOAD_PROGRESS, p);
    }
    fn upload_detail(&self, d: &UploadDetail) {
        self.emit(events::UPLOAD_DETAIL, d);
    }
    fn notice(&self, n: &Notice) {
        self.emit(events::NOTIFICATION, n);
        self.native(&n.title, &n.body);
    }
    fn highlight(&self, h: &Highlight) {
        self.emit(events::HIGHLIGHT, h);
    }
    fn feed(&self, item: &FeedItem) {
        self.emit(events::FEED, item);
    }
    fn recorder_health(&self, h: &RecorderHealth) {
        self.emit(events::RECORDER, h);
    }
    fn auth(&self, ev: &AuthEvent) {
        self.emit(events::AUTH, ev);
    }
}

fn resolve_paths(app: &App) -> Result<AppPaths, Box<dyn std::error::Error>> {
    let p = app.path();
    let config_dir = p.app_config_dir()?;
    let data_dir = p.app_data_dir()?;
    let logs_dir = p.app_log_dir()?;
    let default_clips_dir = p
        .video_dir()
        .unwrap_or_else(|_| data_dir.join("clips"))
        .join("CSL Capture");
    Ok(AppPaths {
        config_dir,
        data_dir,
        logs_dir,
        default_clips_dir,
    })
}

fn setup(app: &mut App) -> Result<(), Box<dyn std::error::Error>> {
    let paths = resolve_paths(app)?;
    if let Some(guard) = logging::init(&paths.logs_dir) {
        app.manage(guard);
    }
    tracing::info!(version = %app.package_info().version, "CSL Capture starting");

    let handle = app.handle().clone();
    let launcher = ProcessLauncher::discover()
        .map(|l| Arc::new(l) as Arc<dyn Launcher>)
        .map_err(|e| e.to_string());
    let api = api_base_url().map(|base_url| ApiConfig {
        token_store: token_store::platform_store(&base_url, paths.config_dir.clone()),
        base_url,
    });
    if api.is_none() {
        tracing::warn!("no API endpoint configured (CSL_API_BASE_URL); cloud features disabled");
    }
    // SEC-304(b): which storage hosts uploads may go to (warns when not pinned in a release).
    if let Some(api) = &api {
        url_policy::log_upload_hosts(&api.base_url);
    }
    let core = tauri::async_runtime::block_on(Core::start(CoreConfig {
        paths,
        sink: Arc::new(TauriSink {
            app: handle.clone(),
        }),
        media: Arc::new(media::NativeMedia),
        launcher,
        recorder_backoff: Backoff::default(),
        api,
    }))
    .map_err(|e| e.message)?;
    let initial = core.get_settings();
    app.manage(core);

    apply_settings_side_effects(&handle, None, &initial);
    tray::create(&handle)?;

    // "Start minimised" applies to the login launch; a user double-click always shows the UI.
    let launched_by_autostart = std::env::args().any(|a| a == AUTOSTART_ARG);
    if !(launched_by_autostart && initial.start_minimized) {
        tray::show_main_window(&handle);
    }
    Ok(())
}

/// Tauri-side effects of a (new) settings value. `previous = None` at startup. The core's
/// own effects (recorder `Configure`, upload limits) run in `Core::save_settings`.
pub(crate) fn apply_settings_side_effects(
    app: &AppHandle,
    previous: Option<&AppSettings>,
    next: &AppSettings,
) {
    let core = app.state::<Arc<Core>>();
    // Video playback via the asset protocol is limited to the current clips folder (SEC-210):
    // the static scope is empty, the folder is allowed here, and a folder that is no longer
    // the clips folder is forbidden again (Tauri scopes cannot remove an allow entry; forbid
    // wins over allow).
    let clips_dir = core.paths.clips_dir(next);
    let old_dir = previous.map(|p| core.paths.clips_dir(p));
    if old_dir.as_ref() != Some(&clips_dir) {
        let scope = app.asset_protocol_scope();
        if let Some(old) = &old_dir
            && let Err(e) = scope.forbid_directory(old, true)
        {
            tracing::warn!(error = %e, dir = %old.display(), "asset scope forbid failed");
        }
        if scope.is_forbidden(clips_dir.join("clip.mp4")) {
            // A folder used earlier in this run (or inside one): forbidden until restart.
            notify(
                app,
                NoticeLevel::Info,
                "Restart to play clips here",
                "CSL Capture saves new clips in this folder now. To play them in the app, \
                 restart CSL Capture.",
            );
        } else if let Err(e) = scope.allow_directory(&clips_dir, true) {
            tracing::warn!(error = %e, dir = %clips_dir.display(), "asset scope update failed");
        }
    }
    if previous.is_none_or(|p| p.hotkeys != next.hotkeys) {
        hotkeys::register(app, &next.hotkeys);
    }
    if let Some(prev) = previous {
        if prev.launch_on_startup != next.launch_on_startup {
            let autolaunch = app.autolaunch();
            let result = if next.launch_on_startup {
                autolaunch.enable()
            } else {
                autolaunch.disable()
            };
            if let Err(e) = result {
                tracing::warn!(error = %e, "autostart update failed");
                notify(
                    app,
                    NoticeLevel::Warning,
                    "Launch on startup",
                    "Windows did not accept the startup setting. Try again or check your \
                     startup apps.",
                );
            }
        }
        tray::refresh(app, &core.status());
    }
}

/// Toast from the Tauri layer (hotkeys, tray, autostart).
pub(crate) fn notify(app: &AppHandle, level: NoticeLevel, title: &str, body: &str) {
    TauriSink { app: app.clone() }.notice(&notice(level, title, body));
}

pub fn run() {
    let app = tauri::Builder::default()
        // Must be registered first: a second launch focuses the running instance instead.
        .plugin(tauri_plugin_single_instance::init(|app, _argv, _cwd| {
            tray::show_main_window(app);
        }))
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_autostart::init(
            MacosLauncher::LaunchAgent,
            Some(vec![AUTOSTART_ARG]),
        ))
        .plugin(hotkeys::plugin())
        .manage(tray::TrayHandles::default())
        .manage(Quitting::default())
        .setup(setup)
        .on_window_event(|window, event| {
            // Closing the window keeps CSL Capture running in the tray (the replay buffer must
            // survive); "Quit" in the tray menu exits.
            if let WindowEvent::CloseRequested { api, .. } = event {
                let quitting = window
                    .app_handle()
                    .try_state::<Quitting>()
                    .is_some_and(|q| q.0.load(Ordering::SeqCst));
                if !quitting {
                    api.prevent_close();
                    let _ = window.hide();
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            commands::get_status,
            commands::get_settings,
            commands::save_settings,
            commands::list_clips,
            commands::get_clip,
            commands::update_clip,
            commands::delete_clip,
            commands::reveal_clip,
            commands::set_clip_thumbnail,
            commands::save_clip_now,
            commands::start_buffer,
            commands::stop_buffer,
            commands::get_recorder_health,
            commands::upload_clip,
            commands::cancel_upload,
            commands::adopt_upload,
            commands::pause_upload,
            commands::get_upload_details,
            commands::sign_in,
            commands::sign_out,
            commands::get_me,
            commands::export_account_data,
            commands::delete_account,
            commands::list_audio_devices,
            commands::list_encoders,
            commands::get_app_info,
            commands::open_folder,
            commands::get_first_run,
            commands::complete_first_run,
        ])
        .build(tauri::generate_context!());
    let app = match app {
        Ok(a) => a,
        Err(e) => {
            tracing::error!(error = %e, "CSL Capture failed to start");
            eprintln!("CSL Capture failed to start: {e}");
            std::process::exit(1);
        }
    };
    app.run(|app, event| {
        if let RunEvent::Exit = event {
            // Stop the recorder gracefully (it finishes a clip being written) and persist the
            // upload queue before the process ends.
            if let Some(core) = app.try_state::<Arc<Core>>() {
                let core = Arc::clone(&core);
                tauri::async_runtime::block_on(core.shutdown());
            }
            tracing::info!("CSL Capture stopped");
        }
    });
}
