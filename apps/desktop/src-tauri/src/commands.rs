//! Tauri commands (API.md §5). Names and argument keys are snake_case exactly as documented;
//! every failure rejects with a [`CommandError`] `{code, message, fields?}`.

use crate::clip_repo::{ClipPatch, RepoError, sanitize_patch};
use crate::contracts_ext::{
    AppInfo, AudioDeviceInfo, CommandError, EncoderInfo, ErrorCode, FieldError, FolderKind,
};
use crate::state::{AppState, notify};
use csl_contracts::api::{DeviceAuthStart, Me};
use csl_contracts::clip::ClipMetadata;
use csl_contracts::desktop::{AppStatus, ClipList, ClipQuery, NoticeLevel};
use csl_contracts::ids::ClipId;
use csl_contracts::settings::AppSettings;
use std::path::{Path, PathBuf};
use tauri::{AppHandle, Manager, State};
use tauri_plugin_opener::OpenerExt;

type CmdResult<T> = Result<T, CommandError>;

impl From<RepoError> for CommandError {
    fn from(e: RepoError) -> Self {
        tracing::error!(error = %e, "clip repository error");
        match e {
            RepoError::Io(io) => CommandError::io("Clip library", &io),
            RepoError::Corrupt(_) => CommandError::internal("The clip library index is damaged."),
        }
    }
}

#[tauri::command(rename_all = "snake_case")]
pub fn get_status(state: State<'_, AppState>) -> AppStatus {
    state.status()
}

#[tauri::command(rename_all = "snake_case")]
pub fn get_settings(state: State<'_, AppState>) -> AppSettings {
    state.settings.get()
}

#[tauri::command(rename_all = "snake_case")]
pub fn save_settings(
    app: AppHandle,
    state: State<'_, AppState>,
    settings: AppSettings,
) -> CmdResult<AppSettings> {
    let previous = state.settings.get();
    let saved = state.settings.save(settings)?;
    crate::apply_settings_side_effects(&app, &state, Some(&previous), &saved);
    Ok(saved)
}

#[tauri::command(rename_all = "snake_case")]
pub fn list_clips(state: State<'_, AppState>, query: ClipQuery) -> CmdResult<ClipList> {
    Ok(state.clips.list(&query)?)
}

#[tauri::command(rename_all = "snake_case")]
pub fn get_clip(state: State<'_, AppState>, id: ClipId) -> CmdResult<ClipMetadata> {
    state
        .clips
        .get(id)?
        .ok_or_else(|| CommandError::not_found("Clip"))
}

#[tauri::command(rename_all = "snake_case")]
pub fn update_clip(
    state: State<'_, AppState>,
    id: ClipId,
    title: Option<String>,
    favorite: Option<bool>,
    tags: Option<Vec<String>>,
) -> CmdResult<ClipMetadata> {
    let patch = sanitize_patch(ClipPatch {
        title,
        favorite,
        tags,
    })
    .map_err(|message| {
        CommandError::validation(vec![FieldError {
            field: "clip".into(),
            message,
        }])
    })?;
    state
        .clips
        .update(id, &patch)?
        .ok_or_else(|| CommandError::not_found("Clip"))
}

/// Only regular `.mp4` files (never symlinks or directories) are ever deleted.
fn delete_clip_file(path: &Path) -> CmdResult<()> {
    let meta = match std::fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(CommandError::io("Could not inspect the clip file", &e)),
    };
    let is_mp4 = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("mp4"));
    if !meta.file_type().is_file() || !is_mp4 {
        return Err(CommandError::new(
            ErrorCode::ValidationFailed,
            "Refusing to delete something that is not a clip file.",
        ));
    }
    std::fs::remove_file(path).map_err(|e| CommandError::io("Could not delete the clip file", &e))
}

#[tauri::command(rename_all = "snake_case")]
pub fn delete_clip(state: State<'_, AppState>, id: ClipId, delete_file: bool) -> CmdResult<()> {
    let clip = state
        .clips
        .get(id)?
        .ok_or_else(|| CommandError::not_found("Clip"))?;
    if delete_file {
        if let Some(p) = &clip.local_path {
            delete_clip_file(Path::new(p))?;
        }
    }
    state.clips.remove(id)?;
    Ok(())
}

#[tauri::command(rename_all = "snake_case")]
pub fn reveal_clip(app: AppHandle, state: State<'_, AppState>, id: ClipId) -> CmdResult<()> {
    let clip = state
        .clips
        .get(id)?
        .ok_or_else(|| CommandError::not_found("Clip"))?;
    let path = clip
        .local_path
        .map(PathBuf::from)
        .filter(|p| p.exists())
        .ok_or_else(|| CommandError::not_found("The clip file"))?;
    app.opener()
        .reveal_item_in_dir(&path)
        .map_err(|e| CommandError::internal(format!("Could not open Explorer: {e}")))
}

#[tauri::command(rename_all = "snake_case")]
pub fn save_clip_now(state: State<'_, AppState>, seconds: Option<u32>) -> CmdResult<ClipId> {
    let settings = state.settings.get();
    let seconds = seconds
        .unwrap_or(settings.clips.manual_clip_seconds)
        .clamp(5, settings.replay.buffer_seconds.max(5));
    state.recorder.save_clip_now(seconds)
}

#[tauri::command(rename_all = "snake_case")]
pub fn start_buffer(state: State<'_, AppState>) -> CmdResult<()> {
    state.recorder.start_buffer()
}

#[tauri::command(rename_all = "snake_case")]
pub fn stop_buffer(state: State<'_, AppState>) -> CmdResult<()> {
    state.recorder.stop_buffer()
}

#[tauri::command(rename_all = "snake_case")]
pub fn upload_clip(state: State<'_, AppState>, id: ClipId) -> CmdResult<()> {
    state
        .clips
        .get(id)?
        .ok_or_else(|| CommandError::not_found("Clip"))?;
    state.cloud.upload(id)
}

#[tauri::command(rename_all = "snake_case")]
pub fn cancel_upload(state: State<'_, AppState>, id: ClipId) -> CmdResult<()> {
    state.cloud.cancel_upload(id)
}

/// Desktop addition (not in API.md yet): pause keeps the resumable multipart session.
#[tauri::command(rename_all = "snake_case")]
pub fn pause_upload(state: State<'_, AppState>, id: ClipId) -> CmdResult<()> {
    state.cloud.pause_upload(id)
}

#[tauri::command(rename_all = "snake_case")]
pub fn sign_in(app: AppHandle, state: State<'_, AppState>) -> CmdResult<DeviceAuthStart> {
    let start = state.cloud.sign_in()?;
    if let Err(e) = app
        .opener()
        .open_url(start.verification_url.clone(), None::<&str>)
    {
        tracing::warn!(error = %e, "could not open the browser for sign-in");
    }
    Ok(start)
}

#[tauri::command(rename_all = "snake_case")]
pub fn sign_out(state: State<'_, AppState>) -> CmdResult<()> {
    state.cloud.sign_out()
}

#[tauri::command(rename_all = "snake_case")]
pub fn get_me(state: State<'_, AppState>) -> CmdResult<Option<Me>> {
    state.cloud.me()
}

#[tauri::command(rename_all = "snake_case")]
pub fn list_audio_devices(state: State<'_, AppState>) -> CmdResult<Vec<AudioDeviceInfo>> {
    state.recorder.list_audio_devices()
}

#[tauri::command(rename_all = "snake_case")]
pub fn list_encoders(state: State<'_, AppState>) -> CmdResult<Vec<EncoderInfo>> {
    state.recorder.list_encoders()
}

#[tauri::command(rename_all = "snake_case")]
pub fn get_app_info(app: AppHandle, state: State<'_, AppState>) -> AppInfo {
    let cfg = app.config();
    let p = &state.paths;
    AppInfo {
        name: cfg
            .product_name
            .clone()
            .unwrap_or_else(|| "CSL Capture".into()),
        version: app.package_info().version.to_string(),
        identifier: cfg.identifier.clone(),
        tauri_version: tauri::VERSION.into(),
        protocol_version: csl_contracts::PROTOCOL_VERSION,
        config_dir: p.config_dir.display().to_string(),
        data_dir: p.data_dir.display().to_string(),
        logs_dir: p.logs_dir.display().to_string(),
        clips_dir: p.clips_dir(&state.settings.get()).display().to_string(),
    }
}

#[tauri::command(rename_all = "snake_case")]
pub fn open_folder(app: AppHandle, state: State<'_, AppState>, kind: FolderKind) -> CmdResult<()> {
    let dir = match kind {
        FolderKind::Clips => state.paths.clips_dir(&state.settings.get()),
        FolderKind::Logs => state.paths.logs_dir.clone(),
        FolderKind::Data => state.paths.data_dir.clone(),
    };
    std::fs::create_dir_all(&dir).map_err(|e| CommandError::io("Could not create folder", &e))?;
    app.opener()
        .open_path(dir.display().to_string(), None::<&str>)
        .map_err(|e| CommandError::internal(format!("Could not open folder: {e}")))
}

/// Shared by the global hotkey and the tray: save a manual clip, reporting the outcome as a
/// notice (there is no calling UI to return an error to).
pub fn save_clip_from_shortcut(app: &AppHandle) {
    let state = app.state::<AppState>();
    let seconds = state.settings.get().clips.manual_clip_seconds;
    match state.recorder.save_clip_now(seconds) {
        Ok(_) => notify(
            app,
            NoticeLevel::Info,
            "Saving clip…",
            &format!("Saving the last {seconds} seconds."),
        ),
        Err(e) => notify(app, NoticeLevel::Warning, "Clip not saved", &e.message),
    }
}

/// Tray / hotkey toggle of the replay buffer.
pub fn toggle_buffer_from_shortcut(app: &AppHandle) {
    let state = app.state::<AppState>();
    let buffering = !matches!(
        state.status().recorder.state,
        csl_contracts::recorder::RecorderState::Idle
            | csl_contracts::recorder::RecorderState::Error
    );
    let result = if buffering {
        state.recorder.stop_buffer()
    } else {
        state.recorder.start_buffer()
    };
    if let Err(e) = result {
        notify(
            app,
            NoticeLevel::Warning,
            "Replay buffer unavailable",
            &e.message,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_to_delete_non_mp4() {
        let dir = tempfile::tempdir().unwrap();
        let txt = dir.path().join("notes.txt");
        std::fs::write(&txt, "x").unwrap();
        let err = delete_clip_file(&txt).unwrap_err();
        assert_eq!(err.code, ErrorCode::ValidationFailed);
        assert!(txt.exists());
        // Directories named like clips are refused too.
        let fake = dir.path().join("dir.mp4");
        std::fs::create_dir(&fake).unwrap();
        assert!(delete_clip_file(&fake).is_err());
    }

    #[test]
    fn deletes_mp4_and_tolerates_missing() {
        let dir = tempfile::tempdir().unwrap();
        let mp4 = dir.path().join("clip.MP4");
        std::fs::write(&mp4, "x").unwrap();
        delete_clip_file(&mp4).unwrap();
        assert!(!mp4.exists());
        delete_clip_file(&mp4).unwrap();
    }
}
