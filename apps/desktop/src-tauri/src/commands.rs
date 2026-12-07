//! Tauri commands (API.md §5). Names and argument keys are snake_case exactly as documented;
//! every failure rejects with a [`CommandError`] `{code, message, fields?}`. The logic lives in
//! [`Core`]; these are thin adapters plus the bits that need Tauri (opener, paths).

use crate::contracts_ext::{
    AppInfo, AudioDeviceInfo, ClipThumbnail, CommandError, EncoderInfo, ExportResult,
    FirstRunState, FolderKind, RecorderHealth, UpdateClipRequest, UploadDetail,
};
use crate::core::Core;
use csl_contracts::api::{DeviceAuthStart, Me};
use csl_contracts::clip::ClipMetadata;
use csl_contracts::desktop::{AppStatus, ClipList, ClipQuery, NoticeLevel};
use csl_contracts::ids::{ClipId, UserId};
use csl_contracts::recorder::RecorderState;
use csl_contracts::settings::AppSettings;
use std::path::PathBuf;
use std::sync::Arc;
use tauri::{AppHandle, Manager, State};
use tauri_plugin_opener::OpenerExt;

type CmdResult<T> = Result<T, CommandError>;
type CoreState<'a> = State<'a, Arc<Core>>;

#[tauri::command(rename_all = "snake_case")]
pub fn get_status(core: CoreState<'_>) -> AppStatus {
    core.status()
}

#[tauri::command(rename_all = "snake_case")]
pub fn get_settings(core: CoreState<'_>) -> AppSettings {
    core.get_settings()
}

#[tauri::command(rename_all = "snake_case")]
pub async fn save_settings(
    app: AppHandle,
    core: CoreState<'_>,
    settings: AppSettings,
) -> CmdResult<AppSettings> {
    let (previous, saved) = core.save_settings(settings)?;
    crate::apply_settings_side_effects(&app, Some(&previous), &saved);
    Ok(saved)
}

#[tauri::command(rename_all = "snake_case")]
pub fn list_clips(core: CoreState<'_>, query: ClipQuery) -> CmdResult<ClipList> {
    core.list_clips(&query)
}

#[tauri::command(rename_all = "snake_case")]
pub fn get_clip(core: CoreState<'_>, id: ClipId) -> CmdResult<ClipMetadata> {
    core.get_clip(id)
}

#[tauri::command(rename_all = "snake_case")]
pub fn update_clip(
    core: CoreState<'_>,
    id: ClipId,
    title: Option<String>,
    favorite: Option<bool>,
    tags: Option<Vec<String>>,
) -> CmdResult<ClipMetadata> {
    core.update_clip(UpdateClipRequest {
        id,
        title,
        favorite,
        tags,
    })
}

#[tauri::command(rename_all = "snake_case")]
pub async fn delete_clip(core: CoreState<'_>, id: ClipId, delete_file: bool) -> CmdResult<()> {
    core.delete_clip(id, delete_file).await
}

#[tauri::command(rename_all = "snake_case")]
pub fn reveal_clip(app: AppHandle, core: CoreState<'_>, id: ClipId) -> CmdResult<()> {
    let clip = core.get_clip(id)?;
    let path = clip
        .local_path
        .map(PathBuf::from)
        .filter(|p| p.exists())
        .ok_or_else(|| CommandError::not_found("The clip file"))?;
    app.opener()
        .reveal_item_in_dir(&path)
        .map_err(|e| CommandError::internal(format!("Could not open Explorer: {e}")))
}

/// Desktop addition: poster frame (JPEG) rendered by the UI, uploaded with the clip.
#[tauri::command(rename_all = "snake_case")]
pub async fn set_clip_thumbnail(core: CoreState<'_>, thumbnail: ClipThumbnail) -> CmdResult<()> {
    core.set_clip_thumbnail(thumbnail).await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn save_clip_now(core: CoreState<'_>, seconds: Option<u32>) -> CmdResult<ClipId> {
    core.save_clip_now(seconds).await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn start_buffer(core: CoreState<'_>) -> CmdResult<()> {
    core.start_buffer().await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn stop_buffer(core: CoreState<'_>) -> CmdResult<()> {
    core.stop_buffer().await
}

#[tauri::command(rename_all = "snake_case")]
pub fn get_recorder_health(core: CoreState<'_>) -> RecorderHealth {
    core.recorder_health()
}

#[tauri::command(rename_all = "snake_case")]
pub async fn upload_clip(core: CoreState<'_>, id: ClipId) -> CmdResult<()> {
    core.upload_clip(id).await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn cancel_upload(core: CoreState<'_>, id: ClipId) -> CmdResult<()> {
    core.cancel_upload(id).await
}

/// Desktop addition (SEC-315, not in API.md yet): the signed-in player confirmed that an upload
/// queued by an older build (no account recorded) goes to their account `user_id`, the account
/// the confirmation named. Refused if someone else is signed in by now.
#[tauri::command(rename_all = "snake_case")]
pub async fn adopt_upload(core: CoreState<'_>, id: ClipId, user_id: UserId) -> CmdResult<()> {
    core.adopt_upload(id, user_id).await
}

/// Desktop addition (not in API.md yet): pause keeps the resumable multipart session.
#[tauri::command(rename_all = "snake_case")]
pub async fn pause_upload(core: CoreState<'_>, id: ClipId) -> CmdResult<()> {
    core.pause_upload(id).await
}

/// Desktop addition (F-35/F-41): failure reasons and capacity waits of the upload queue.
#[tauri::command(rename_all = "snake_case")]
pub fn get_upload_details(core: CoreState<'_>) -> Vec<UploadDetail> {
    core.upload_details()
}

/// Starts the device-code flow, opens the browser and reports the outcome on `app://auth`.
#[tauri::command(rename_all = "snake_case")]
pub async fn sign_in(app: AppHandle, core: CoreState<'_>) -> CmdResult<DeviceAuthStart> {
    let start = core.sign_in().await?;
    if let Err(e) = app
        .opener()
        .open_url(start.verification_url.clone(), None::<&str>)
    {
        tracing::warn!(error = %e, "could not open the browser for sign-in");
    }
    Ok(start)
}

#[tauri::command(rename_all = "snake_case")]
pub async fn sign_out(core: CoreState<'_>) -> CmdResult<()> {
    core.sign_out().await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn get_me(core: CoreState<'_>) -> CmdResult<Option<Me>> {
    core.get_me().await
}

/// Desktop addition: `GET /v1/me/export` saved to the Downloads folder, then revealed.
#[tauri::command(rename_all = "snake_case")]
pub async fn export_account_data(app: AppHandle, core: CoreState<'_>) -> CmdResult<ExportResult> {
    let dir = app
        .path()
        .download_dir()
        .unwrap_or_else(|_| core.paths.data_dir.join("exports"));
    let result = core.export_account_data(&dir).await?;
    if let Err(e) = app.opener().reveal_item_in_dir(&result.path) {
        tracing::warn!(error = %e, "could not reveal the export");
    }
    Ok(result)
}

/// Desktop addition: `DELETE /v1/me` (the UI asks for confirmation first).
#[tauri::command(rename_all = "snake_case")]
pub async fn delete_account(core: CoreState<'_>) -> CmdResult<()> {
    core.delete_account().await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn list_audio_devices(core: CoreState<'_>) -> CmdResult<Vec<AudioDeviceInfo>> {
    core.list_audio_devices().await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn list_encoders(core: CoreState<'_>) -> CmdResult<Vec<EncoderInfo>> {
    core.list_encoders().await
}

#[tauri::command(rename_all = "snake_case")]
pub fn get_first_run(core: CoreState<'_>) -> FirstRunState {
    core.first_run()
}

#[tauri::command(rename_all = "snake_case")]
pub fn complete_first_run(core: CoreState<'_>) -> CmdResult<FirstRunState> {
    core.complete_first_run()
}

#[tauri::command(rename_all = "snake_case")]
pub fn get_app_info(app: AppHandle, core: CoreState<'_>) -> AppInfo {
    let cfg = app.config();
    let p = &core.paths;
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
        clips_dir: p.clips_dir(&core.get_settings()).display().to_string(),
        api_base_url: core.api_base_url(),
    }
}

#[tauri::command(rename_all = "snake_case")]
pub fn open_folder(app: AppHandle, core: CoreState<'_>, kind: FolderKind) -> CmdResult<()> {
    let dir = match kind {
        FolderKind::Clips => core.paths.clips_dir(&core.get_settings()),
        FolderKind::Logs => core.paths.logs_dir.clone(),
        FolderKind::Data => core.paths.data_dir.clone(),
    };
    std::fs::create_dir_all(&dir).map_err(|e| CommandError::io("Could not create folder", &e))?;
    app.opener()
        .open_path(dir.display().to_string(), None::<&str>)
        .map_err(|e| CommandError::internal(format!("Could not open folder: {e}")))
}

/// Shared by the global hotkey and the tray: save a manual clip of the last N seconds,
/// reporting the outcome as a notice (there is no calling UI to return an error to).
pub fn save_clip_from_shortcut(app: &AppHandle) {
    let core = Arc::clone(&app.state::<Arc<Core>>());
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let seconds = core.get_settings().clips.manual_clip_seconds;
        match core.save_clip_now(None).await {
            Ok(_) => crate::notify(
                &app,
                NoticeLevel::Info,
                "Saving clip…",
                &format!("Saving the last {seconds} seconds."),
            ),
            Err(e) => crate::notify(&app, NoticeLevel::Warning, "Clip not saved", &e.message),
        }
    });
}

/// Tray / hotkey toggle of the replay buffer.
pub fn toggle_buffer_from_shortcut(app: &AppHandle) {
    let core = Arc::clone(&app.state::<Arc<Core>>());
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let buffering = !matches!(
            core.status().recorder.state,
            RecorderState::Idle | RecorderState::Error
        );
        let result = if buffering {
            core.stop_buffer().await
        } else {
            core.start_buffer().await
        };
        if let Err(e) = result {
            crate::notify(
                &app,
                NoticeLevel::Warning,
                "Replay buffer unavailable",
                &e.message,
            );
        }
    });
}
