//! System tray: open, start/stop buffer, save clip, quit. The icon and menu mirror
//! `AppStatus` (refreshed by the core's status pushes, see `TauriSink`).

use crate::Quitting;
use crate::core::Core;
use csl_contracts::desktop::AppStatus;
use csl_contracts::recorder::RecorderState;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::Ordering;
use tauri::image::Image;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, Wry};

const TRAY_ID: &str = "csl-tray";
const ICON_IDLE: &[u8] = include_bytes!("../icons/tray/idle@2x.png");
const ICON_RECORDING: &[u8] = include_bytes!("../icons/tray/recording@2x.png");

pub struct TrayItems {
    status: MenuItem<Wry>,
    toggle: MenuItem<Wry>,
    save: MenuItem<Wry>,
}

#[derive(Default)]
pub struct TrayHandles(Mutex<Option<TrayItems>>);

pub fn show_main_window(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
    }
}

pub fn create(app: &AppHandle) -> tauri::Result<()> {
    let open = MenuItem::with_id(app, "open", "Open CSL Capture", true, None::<&str>)?;
    let status = MenuItem::with_id(app, "status", "Recorder not running", false, None::<&str>)?;
    let toggle = MenuItem::with_id(app, "toggle", "Start replay buffer", false, None::<&str>)?;
    let save = MenuItem::with_id(app, "save", "Save clip", false, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "Quit CSL Capture", true, None::<&str>)?;
    let menu = Menu::with_items(
        app,
        &[
            &open,
            &PredefinedMenuItem::separator(app)?,
            &status,
            &toggle,
            &save,
            &PredefinedMenuItem::separator(app)?,
            &quit,
        ],
    )?;

    TrayIconBuilder::with_id(TRAY_ID)
        .icon(Image::from_bytes(ICON_IDLE)?)
        .tooltip("CSL Capture — recorder not running")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "open" => show_main_window(app),
            "toggle" => crate::commands::toggle_buffer_from_shortcut(app),
            "save" => crate::commands::save_clip_from_shortcut(app),
            "quit" => {
                app.state::<Quitting>().0.store(true, Ordering::SeqCst);
                app.exit(0);
            }
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_main_window(tray.app_handle());
            }
        })
        .build(app)?;

    if let Some(handles) = app.try_state::<TrayHandles>()
        && let Ok(mut g) = handles.0.lock()
    {
        *g = Some(TrayItems {
            status,
            toggle,
            save,
        });
    }
    let status = app.state::<Arc<Core>>().status();
    refresh(app, &status);
    Ok(())
}

/// Human readable tray state, also used for the tooltip.
fn describe(status: &AppStatus) -> (&'static str, bool) {
    if !status.recorder_connected {
        return ("Recorder not running", false);
    }
    match status.recorder.state {
        RecorderState::Buffering => ("Replay buffer recording", true),
        RecorderState::WaitingForTarget => ("Waiting for Rust to start", false),
        RecorderState::Idle => ("Replay buffer off", false),
        RecorderState::Error => ("Recorder error", false),
    }
}

pub fn refresh(app: &AppHandle, status: &AppStatus) {
    let (label, recording) = describe(status);
    let active = status.recorder_connected
        && matches!(
            status.recorder.state,
            RecorderState::Buffering | RecorderState::WaitingForTarget
        );
    if let Some(tray) = app.tray_by_id(TRAY_ID) {
        let bytes = if recording { ICON_RECORDING } else { ICON_IDLE };
        if let Ok(img) = Image::from_bytes(bytes) {
            let _ = tray.set_icon(Some(img));
        }
        let _ = tray.set_tooltip(Some(format!("CSL Capture — {label}")));
    }
    let Some(handles) = app.try_state::<TrayHandles>() else {
        return;
    };
    let Ok(guard) = handles.0.lock() else {
        return;
    };
    if let Some(items) = guard.as_ref() {
        let Some(core) = app.try_state::<Arc<Core>>() else {
            return;
        };
        let settings = core.get_settings();
        let _ = items.status.set_text(label);
        let _ = items.toggle.set_text(if active {
            "Stop replay buffer"
        } else {
            "Start replay buffer"
        });
        let _ = items.toggle.set_enabled(status.recorder_connected);
        let _ = items.save.set_text(format!(
            "Save last {} s\t{}",
            settings.clips.manual_clip_seconds, settings.hotkeys.save_clip
        ));
        let _ = items
            .save
            .set_enabled(recording && status.recorder_connected);
    }
}
