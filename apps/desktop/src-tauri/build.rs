// Registers the app's own commands in the build manifest. With an explicit command list, Tauri
// generates one `allow-<command>` permission per command and denies any command that a
// capability file does not grant (see capabilities/main.json).
//
// Sidecar: `bundle.externalBin = ["binaries/csl-recorder"]` makes tauri-build require
// `binaries/csl-recorder-<target triple>[.exe]`. Release builds stage the real recorder there
// (release.yml). For `cargo check`/`cargo test`/`tauri dev` in a fresh checkout an EMPTY
// placeholder is created; the app never launches an empty file (it then looks for
// `CSL_RECORDER_PATH` or the workspace `target/` in debug builds, see recorder/launcher.rs).

use std::path::PathBuf;

/// Every desktop command (API.md §5 plus the documented desktop additions). Must match the
/// `tauri::generate_handler!` list in src/lib.rs.
const COMMANDS: &[&str] = &[
    "get_status",
    "get_settings",
    "save_settings",
    "list_clips",
    "get_clip",
    "update_clip",
    "delete_clip",
    "reveal_clip",
    "set_clip_thumbnail",
    "save_clip_now",
    "start_buffer",
    "stop_buffer",
    "get_recorder_health",
    "upload_clip",
    "cancel_upload",
    "adopt_upload",
    "pause_upload",
    "get_upload_details",
    "sign_in",
    "sign_out",
    "get_me",
    "export_account_data",
    "delete_account",
    "list_audio_devices",
    "list_encoders",
    "get_app_info",
    "open_folder",
    "get_first_run",
    "complete_first_run",
];

fn ensure_sidecar_placeholder() {
    let (Ok(dir), Ok(target)) = (std::env::var("CARGO_MANIFEST_DIR"), std::env::var("TARGET"))
    else {
        return;
    };
    let ext = if target.contains("windows") {
        ".exe"
    } else {
        ""
    };
    let path = PathBuf::from(dir)
        .join("binaries")
        .join(format!("csl-recorder-{target}{ext}"));
    if !path.exists() {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if std::fs::write(&path, b"").is_ok() {
            println!(
                "cargo:warning=created an empty sidecar placeholder at {} (dev only)",
                path.display()
            );
        }
    }
}

fn main() {
    ensure_sidecar_placeholder();
    tauri_build::try_build(
        tauri_build::Attributes::new()
            .app_manifest(tauri_build::AppManifest::new().commands(COMMANDS)),
    )
    .expect("failed to run tauri-build");
}
