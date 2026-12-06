// Registers the app's own commands in the build manifest. With an explicit command list, Tauri
// generates one `allow-<command>` permission per command and denies any command that a
// capability file does not grant (see capabilities/main.json).

/// Every desktop command (API.md §5 plus the documented `get_app_info` / `open_folder` /
/// `pause_upload` additions). Must match the `tauri::generate_handler!` list in src/lib.rs.
const COMMANDS: &[&str] = &[
    "get_status",
    "get_settings",
    "save_settings",
    "list_clips",
    "get_clip",
    "update_clip",
    "delete_clip",
    "reveal_clip",
    "save_clip_now",
    "start_buffer",
    "stop_buffer",
    "upload_clip",
    "cancel_upload",
    "pause_upload",
    "sign_in",
    "sign_out",
    "get_me",
    "list_audio_devices",
    "list_encoders",
    "get_app_info",
    "open_folder",
];

fn main() {
    tauri_build::try_build(
        tauri_build::Attributes::new()
            .app_manifest(tauri_build::AppManifest::new().commands(COMMANDS)),
    )
    .expect("failed to run tauri-build");
}
