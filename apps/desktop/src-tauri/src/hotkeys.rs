//! Global shortcuts (save clip, toggle buffer) driven by `settings.hotkeys`.

use crate::core::Core;
use crate::notify;
use csl_contracts::desktop::NoticeLevel;
use csl_contracts::settings::HotkeySettings;
use std::str::FromStr;
use std::sync::Arc;
use tauri::plugin::TauriPlugin;
use tauri::{AppHandle, Manager, Wry};
use tauri_plugin_global_shortcut::{Builder, GlobalShortcutExt, Shortcut, ShortcutState};

pub fn plugin() -> TauriPlugin<Wry> {
    Builder::new()
        .with_handler(|app, shortcut, event| {
            if event.state() != ShortcutState::Pressed {
                return;
            }
            let Some(core) = app.try_state::<Arc<Core>>() else {
                return;
            };
            let hotkeys = core.get_settings().hotkeys;
            if Shortcut::from_str(&hotkeys.save_clip).ok().as_ref() == Some(shortcut) {
                crate::commands::save_clip_from_shortcut(app);
            } else if Shortcut::from_str(&hotkeys.toggle_buffer).ok().as_ref() == Some(shortcut) {
                crate::commands::toggle_buffer_from_shortcut(app);
            }
        })
        .build()
}

/// (Re-)register the configured shortcuts. A shortcut taken by another application is
/// reported to the user instead of failing the settings save.
pub fn register(app: &AppHandle, hotkeys: &HotkeySettings) {
    let gs = app.global_shortcut();
    if let Err(e) = gs.unregister_all() {
        tracing::warn!(error = %e, "unregister shortcuts failed");
    }
    for (what, accel) in [
        ("Save clip", &hotkeys.save_clip),
        ("Toggle replay buffer", &hotkeys.toggle_buffer),
    ] {
        let Ok(shortcut) = Shortcut::from_str(accel) else {
            tracing::warn!(accel, "invalid shortcut in settings");
            continue;
        };
        if let Err(e) = gs.register(shortcut) {
            tracing::warn!(accel, error = %e, "shortcut registration failed");
            notify(
                app,
                NoticeLevel::Warning,
                "Shortcut unavailable",
                &format!("{what} ({accel}) is already used by another application."),
            );
        }
    }
}
