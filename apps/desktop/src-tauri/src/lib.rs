//! CSL Capture desktop core (Tauri v2).
//!
//! The Rust core owns all I/O. The web UI talks to it only through the typed commands in
//! [`commands`] and the `app://…` events (API.md §5). See ARCHITECTURE.md §9.

mod clip_repo;
mod commands;
pub mod contracts_ext;
mod hotkeys;
mod integration;
mod logging;
mod settings_store;
mod state;
mod tray;

use crate::clip_repo::JsonClipRepository;
use crate::integration::{DisconnectedCloud, DisconnectedRecorder};
use crate::settings_store::SettingsStore;
use crate::state::{AppPaths, AppState, notify};
use csl_contracts::desktop::NoticeLevel;
use csl_contracts::settings::AppSettings;
use std::sync::atomic::Ordering;
use tauri::{App, AppHandle, Manager, WindowEvent};
use tauri_plugin_autostart::{MacosLauncher, ManagerExt};

/// Passed by the OS autostart entry so a login launch can be told apart from a user launch.
const AUTOSTART_ARG: &str = "--autostart";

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

    let settings = SettingsStore::load(paths.settings_file());
    let clips = JsonClipRepository::open(paths.clip_index())?;
    let state = AppState::new(
        paths,
        settings,
        Box::new(clips),
        Box::new(DisconnectedRecorder),
        Box::new(DisconnectedCloud),
    );
    let initial = state.settings.get();
    app.manage(state);

    let handle = app.handle().clone();
    apply_settings_side_effects(&handle, &handle.state::<AppState>(), None, &initial);
    tray::create(&handle)?;

    // "Start minimised" applies to the login launch; a user double-click always shows the UI.
    let launched_by_autostart = std::env::args().any(|a| a == AUTOSTART_ARG);
    if !(launched_by_autostart && initial.start_minimized) {
        tray::show_main_window(&handle);
    }
    Ok(())
}

/// Effects of a (new) settings value on the running app. `previous = None` at startup.
pub(crate) fn apply_settings_side_effects(
    app: &AppHandle,
    state: &AppState,
    previous: Option<&AppSettings>,
    next: &AppSettings,
) {
    // Video playback via the asset protocol is limited to the clips folder.
    let clips_dir = state.paths.clips_dir(next);
    if previous.is_none_or(|p| p.clips.output_dir != next.clips.output_dir) {
        if let Err(e) = app.asset_protocol_scope().allow_directory(&clips_dir, true) {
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
        tray::refresh(app, &state.status());
    }
    // P2 (T2.1): forward video/audio/replay changes to the recorder via `Configure`.
}

pub fn run() {
    let result = tauri::Builder::default()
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
        .setup(setup)
        .on_window_event(|window, event| {
            // Closing the window keeps CSL Capture running in the tray (the replay buffer must
            // survive); "Quit" in the tray menu exits.
            if let WindowEvent::CloseRequested { api, .. } = event {
                let quitting = window
                    .app_handle()
                    .try_state::<AppState>()
                    .is_some_and(|s| s.quitting.load(Ordering::SeqCst));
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
            commands::save_clip_now,
            commands::start_buffer,
            commands::stop_buffer,
            commands::upload_clip,
            commands::cancel_upload,
            commands::pause_upload,
            commands::sign_in,
            commands::sign_out,
            commands::get_me,
            commands::list_audio_devices,
            commands::list_encoders,
            commands::get_app_info,
            commands::open_folder,
        ])
        .run(tauri::generate_context!());
    if let Err(e) = result {
        tracing::error!(error = %e, "CSL Capture failed to start");
        eprintln!("CSL Capture failed to start: {e}");
        std::process::exit(1);
    }
}
