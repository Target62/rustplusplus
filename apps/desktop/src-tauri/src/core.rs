//! The desktop core, independent of Tauri: owns the library, settings, recorder supervisor,
//! account session, upload queue and realtime client, and implements every command. lib.rs
//! wires it to Tauri (commands, events, tray, hotkeys); tests drive it directly.
//!
//! ADR-0012 (no live information advantage):
//! * `MatchUpdate` is shown without any `alive` counts (also stripped here, defence in depth).
//! * Kill-feed `FeedEvent`s are never forwarded to the player UI.
//! * Everything that reveals a telemetry highlight (toast, `app://highlight`,
//!   `app://clip-saved`, the clip in the library list) is held by the [`RoundGate`] until the
//!   round or match ends.

use crate::auth::{Auth, http_client};
use crate::contracts_ext::{
    AudioDeviceInfo, AuthEvent, ClipThumbnail, CommandError, EncoderInfo, ErrorCode, ExportResult,
    FeedItem, FirstRunState, RecorderHealth, RecorderProcessState, UpdateClipRequest, UploadDetail,
};
use crate::hub::{StatusHub, UiSink, idle_recorder_status, notice};
use crate::library::{Library, PendingClip, SavedFile, clip_from_saved};
use crate::media::MediaTools;
use crate::realtime::{RealtimeHandle, RealtimeHandler, SessionSource, realtime_url};
use crate::recorder::{
    Backoff, CallError, ClipSavedEvent, Launcher, RecorderHandle, RecorderObserver,
};
use crate::round_gate::{Deferred, RoundGate};
use crate::settings_store::SettingsStore;
use crate::token_store::TokenStore;
use crate::uploads::{UploadDeps, UploadService};
use crate::util::{file_stamp, now_ms};
use base64::Engine;
use csl_contracts::api::{DeviceAuthStart, Me};
use csl_contracts::clip::{ClipMetadata, MatchContext};
use csl_contracts::desktop::{
    AppStatus, ClipList, ClipQuery, ClipSavedNotice, Notice, NoticeLevel,
};
use csl_contracts::highlight::{Highlight, HighlightKind, HighlightSource, TimeWindow};
use csl_contracts::ids::{ClipId, EventId, HighlightId, UserId};
use csl_contracts::realtime::{ClientMessage, LiveMatch, ServerMessage};
use csl_contracts::recorder::{
    GameAudioMode, RecorderCommand, RecorderConfig, RecorderError, RecorderStatus, SaveClipRequest,
};
use csl_contracts::settings::{AppSettings, ClipSettings};
use csl_contracts::time::UnixMillis;
use csl_localdb::LocalDb;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};
use std::time::Duration;
use tokio::sync::mpsc;

type CmdResult<T> = Result<T, CommandError>;

/// Extra time after the end of a highlight window before `SaveClip` is sent, so the encoder
/// has flushed the last GOP of the post-roll.
const POST_ROLL_MARGIN_US: i64 = 1_500_000;
/// Never wait longer than this for a highlight's post-roll (bogus windows).
const MAX_POST_ROLL_WAIT: Duration = Duration::from_secs(120);
/// After (re)connecting, a live match is announced within this time or there is none.
const MATCH_ANNOUNCE_GRACE: Duration = Duration::from_secs(10);
const SEEN_HIGHLIGHTS: usize = 256;
const FIRST_RUN_KEY: &str = "first_run";

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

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
    pub fn database(&self) -> PathBuf {
        self.data_dir.join("csl-capture.db")
    }
    /// T1.07 files, migrated once.
    pub fn legacy_settings(&self) -> PathBuf {
        self.config_dir.join("settings.json")
    }
    pub fn legacy_clip_index(&self) -> PathBuf {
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

/// How the account backend is reached (`None` in [`CoreConfig::api`]: cloud features are
/// reported as not available).
pub struct ApiConfig {
    pub base_url: String,
    pub token_store: Box<dyn TokenStore>,
}

pub struct CoreConfig {
    pub paths: AppPaths,
    pub sink: Arc<dyn UiSink>,
    pub media: Arc<dyn MediaTools>,
    /// `Err`: why the recorder cannot be launched (shown in the UI).
    pub launcher: Result<Arc<dyn Launcher>, String>,
    pub recorder_backoff: Backoff,
    pub api: Option<ApiConfig>,
}

pub struct Core {
    me_ref: Weak<Core>,
    pub paths: AppPaths,
    pub settings: SettingsStore,
    pub library: Arc<Library>,
    pub hub: Arc<StatusHub>,
    sink: Arc<dyn UiSink>,
    media: Arc<dyn MediaTools>,
    auth: Option<Arc<Auth>>,
    uploads: Arc<UploadService>,
    recorder: OnceLock<RecorderHandle>,
    recorder_unavailable: Option<String>,
    /// Kept to update `--clips-root` (SEC-206) before a recorder restart.
    launcher: Option<Arc<dyn Launcher>>,
    realtime: OnceLock<RealtimeHandle>,
    pending: Mutex<HashMap<ClipId, Requested>>,
    gate: Mutex<RoundGate>,
    /// Highlight clips saved while their round is live: not listed until released.
    hidden: Mutex<HashSet<ClipId>>,
    seen_highlights: Mutex<VecDeque<HighlightId>>,
    me: Mutex<Option<Me>>,
    live: Mutex<Option<LiveMatch>>,
    match_updates: AtomicU64,
    /// SEC-301: whether the last game audio mode the recorder reported was whole-PC capture
    /// (`None` until one is reported). Kept across recorder restarts, so the warning is raised
    /// once per change, not once per (re)connection.
    game_audio_whole_pc: Mutex<Option<bool>>,
}

/// SEC-301 (ADR-0013 amendment 2): the Game track records the whole PC, voice chat included.
/// Same wording as the UI's persistent warning (`src/lib/gameAudio.ts`).
pub const WHOLE_PC_GAME_AUDIO_TITLE: &str = "Game audio includes voice chat";
pub const WHOLE_PC_GAME_AUDIO: &str = "Game audio is being recorded from your whole PC, including \
     voice chat. It won't be uploaded unless you allow voice uploads.";

/// Whether `mode` means the Game track may carry every app's sound. A mode from a newer
/// recorder (`Unknown`) is treated the same way (fail closed).
/// D17-09: the rotated sign-in could not be written to the OS credential store. The session
/// goes on from memory; it is saved again on a later token request.
pub fn sign_in_not_saved_notice() -> Notice {
    notice(
        NoticeLevel::Warning,
        "Couldn't save your sign-in",
        "You're still signed in, but Windows couldn't store your sign-in. CSL Capture keeps \
         trying; if it can't, you may need to sign in again after restarting.",
    )
}

fn game_audio_is_whole_pc(mode: GameAudioMode) -> bool {
    matches!(mode, GameAudioMode::SystemLoopback | GameAudioMode::Unknown)
}

/// A `SaveClip` this desktop sent and is still waiting for. SEC-205: a `ClipSaved` is accepted
/// only for one of these, and only for the exact file that was requested.
#[derive(Debug, Clone)]
struct Requested {
    clip: PendingClip,
    /// The file the recorder was asked to write.
    output: PathBuf,
    /// The clips folder in force when the clip was requested.
    clips_dir: PathBuf,
}

fn has_mp4_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("mp4"))
}

/// SEC-205: the path in a recorder `ClipSaved` is untrusted (the pipe peer is not
/// authenticated end to end yet). Accept it only when it is a regular `.mp4` file (not a
/// symlink) whose canonical path is inside the canonical clips folder and is the file that was
/// requested.
pub fn verify_saved_path(reported: &str, requested: &Path, clips_dir: &Path) -> Result<(), String> {
    let reported = Path::new(reported);
    if !has_mp4_extension(reported) {
        return Err("not an .mp4 file".into());
    }
    let meta = std::fs::symlink_metadata(reported).map_err(|e| format!("not readable: {e}"))?;
    if !meta.file_type().is_file() {
        return Err("not a regular file".into());
    }
    let canon = std::fs::canonicalize(reported).map_err(|e| format!("not resolvable: {e}"))?;
    let dir = std::fs::canonicalize(clips_dir)
        .map_err(|e| format!("clips folder not resolvable: {e}"))?;
    if canon.parent() != Some(dir.as_path()) {
        return Err("outside the clips folder".into());
    }
    let wanted = std::fs::canonicalize(requested)
        .map_err(|e| format!("requested file not resolvable: {e}"))?;
    if canon != wanted {
        return Err("not the requested file".into());
    }
    Ok(())
}

/// Whether `path` resolves to a file directly or indirectly inside one of `dirs`.
fn inside_any(path: &Path, dirs: &[PathBuf]) -> bool {
    let Ok(canon) = std::fs::canonicalize(path) else {
        return false;
    };
    dirs.iter()
        .filter_map(|d| std::fs::canonicalize(d).ok())
        .any(|d| canon.starts_with(&d) && canon != d)
}

fn map_call(e: CallError) -> CommandError {
    match e {
        CallError::NotConnected => CommandError::recorder_unavailable(),
        CallError::Refused(err) => CommandError::new(ErrorCode::RecorderError, err.message),
        other => CommandError::new(ErrorCode::RecorderError, other.to_string()),
    }
}

/// Highlight window widened by the user's pre/post-roll (server wall clock).
pub fn clip_window(h: &Highlight, clips: &ClipSettings) -> (UnixMillis, UnixMillis) {
    let start = h
        .window
        .start_ms
        .min(h.peak_ms.saturating_sub(i64::from(clips.pre_roll_ms)));
    let end = h
        .window
        .end_ms
        .max(h.peak_ms.saturating_add(i64::from(clips.post_roll_ms)));
    (start, end)
}

pub fn match_context(live: &LiveMatch) -> MatchContext {
    let mut teams: Vec<_> = live.teams.iter().collect();
    // Own team first when known.
    teams.sort_by_key(|t| Some(&t.team_key) != live.own_team_key.as_ref());
    MatchContext {
        match_id: live.match_id,
        tournament_id: None,
        tournament_name: live.tournament_name.clone(),
        format: live.format,
        region: live.region,
        round: live.round,
        teams: teams.into_iter().map(|t| t.name.clone()).collect(),
        // F-19: carried over exactly as the server reported it; never inferred.
        map: live.map.clone(),
    }
}

/// `clip-YYYYMMDD-HHMMSS-<8 hex>.mp4` in `dir`.
pub fn clip_file_name(id: ClipId, unix_ms: UnixMillis) -> String {
    let hex = id.to_string().replace('-', "");
    let short = &hex[hex.len().saturating_sub(8)..];
    format!("clip-{}-{short}.mp4", file_stamp(unix_ms))
}

/// Only regular `.mp4` files (never symlinks or directories) are ever deleted.
pub fn delete_clip_file(path: &Path) -> CmdResult<()> {
    let meta = match std::fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(CommandError::io("Could not inspect the clip file", &e)),
    };
    if !meta.file_type().is_file() || !has_mp4_extension(path) {
        return Err(CommandError::new(
            ErrorCode::ValidationFailed,
            "Refusing to delete something that is not a clip file.",
        ));
    }
    std::fs::remove_file(path).map_err(|e| CommandError::io("Could not delete the clip file", &e))
}

impl Core {
    /// Open the database (migrating T1.07 files), restore the session, resume uploads, and
    /// start the recorder supervisor and the realtime client.
    pub async fn start(cfg: CoreConfig) -> CmdResult<Arc<Self>> {
        let paths = cfg.paths;
        std::fs::create_dir_all(&paths.data_dir)
            .map_err(|e| CommandError::io("Could not create the data folder", &e))?;
        let db = LocalDb::open(paths.database())?;
        let library = Arc::new(Library::new(db.clone()));
        let legacy_index = paths.legacy_clip_index();
        if legacy_index.exists() {
            match library.migrate_json_index(&legacy_index) {
                Ok(n) => tracing::info!(imported = n, "clip index migrated"),
                Err(e) => tracing::warn!(error = %e.message, "clip index migration failed"),
            }
        }
        let legacy_settings = paths.legacy_settings();
        let settings = SettingsStore::load(db, Some(&legacy_settings));
        let current = settings.get();

        let auth = match cfg.api {
            Some(api) => Some(Auth::new(http_client()?, &api.base_url, api.token_store)),
            None => None,
        };
        let hub = Arc::new(StatusHub::new());
        let uploads = UploadService::start(
            UploadDeps {
                library: Arc::clone(&library),
                sink: Arc::clone(&cfg.sink),
                hub: Arc::clone(&hub),
                media: Arc::clone(&cfg.media),
                auth: auth.clone(),
                data_dir: paths.data_dir.clone(),
            },
            current.upload.clone(),
        )
        .await;

        let (launcher, recorder_unavailable) = match cfg.launcher {
            Ok(l) => (Some(l), None),
            Err(why) => (None, Some(why)),
        };
        let core = Arc::new_cyclic(|me_ref| Core {
            me_ref: me_ref.clone(),
            paths,
            settings,
            library,
            hub,
            sink: cfg.sink,
            media: cfg.media,
            auth,
            uploads,
            recorder: OnceLock::new(),
            recorder_unavailable,
            launcher: launcher.clone(),
            realtime: OnceLock::new(),
            pending: Mutex::new(HashMap::new()),
            gate: Mutex::new(RoundGate::default()),
            hidden: Mutex::new(HashSet::new()),
            seen_highlights: Mutex::new(VecDeque::new()),
            me: Mutex::new(None),
            live: Mutex::new(None),
            match_updates: AtomicU64::new(0),
            game_audio_whole_pc: Mutex::new(None),
        });

        // Recorder.
        match launcher {
            Some(l) => {
                // SEC-206: the recorder may only write inside the clips folder.
                l.set_clips_root(core.paths.clips_dir(&current));
                let handle = crate::recorder::spawn(
                    l,
                    Arc::clone(&core) as Arc<dyn RecorderObserver>,
                    cfg.recorder_backoff,
                );
                let _ = core.recorder.set(handle);
            }
            None => {
                let why = core.recorder_unavailable.clone().unwrap_or_default();
                tracing::error!(%why, "recorder unavailable");
                core.sink.recorder_health(&core.recorder_health());
            }
        }

        // Account + realtime.
        if let Some(auth) = &core.auth {
            core.set_status(|s| s.signed_in = auth.is_signed_in());
            let rt = crate::realtime::spawn(
                realtime_url(auth.base_url()),
                Arc::clone(auth) as Arc<dyn SessionSource>,
                Arc::clone(&core) as Arc<dyn RealtimeHandler>,
            );
            let _ = core.realtime.set(rt);
            let weak = Arc::downgrade(&core);
            let mut rx = auth.subscribe();
            tokio::spawn(async move {
                loop {
                    let signed_in = *rx.borrow_and_update();
                    let Some(core) = weak.upgrade() else { return };
                    core.on_signed_in(signed_in);
                    drop(core);
                    if rx.changed().await.is_err() {
                        return;
                    }
                }
            });
            // D17-09: the sign-in works from memory but is not in the credential store.
            let weak = Arc::downgrade(&core);
            let mut rx = auth.subscribe_unsaved();
            tokio::spawn(async move {
                while rx.changed().await.is_ok() {
                    if !*rx.borrow_and_update() {
                        continue;
                    }
                    let Some(core) = weak.upgrade() else { return };
                    core.offer(Deferred::Notice(sign_in_not_saved_notice()));
                }
            });
        }
        Ok(core)
    }

    fn arc(&self) -> Option<Arc<Self>> {
        self.me_ref.upgrade()
    }

    fn set_status(&self, f: impl FnOnce(&mut AppStatus)) {
        if let Some(s) = self.hub.update(f) {
            self.sink.status(&s);
        }
    }

    pub fn status(&self) -> AppStatus {
        self.hub.get()
    }

    pub fn api_base_url(&self) -> Option<String> {
        self.auth.as_ref().map(|a| a.base_url().to_owned())
    }

    fn recorder(&self) -> CmdResult<&RecorderHandle> {
        self.recorder
            .get()
            .ok_or_else(CommandError::recorder_unavailable)
    }

    fn auth(&self) -> CmdResult<&Arc<Auth>> {
        self.auth
            .as_ref()
            .ok_or_else(|| CommandError::not_integrated("CSL Capture cloud"))
    }

    pub fn recorder_health(&self) -> RecorderHealth {
        match (self.recorder.get(), &self.recorder_unavailable) {
            (Some(r), _) => r.health(),
            (None, why) => RecorderHealth {
                state: RecorderProcessState::Stopped,
                last_error: why.clone(),
                ..RecorderHealth::default()
            },
        }
    }

    // ------------------------------------------------------------------ gate / delivery

    fn deliver(&self, item: Deferred) {
        match item {
            Deferred::Notice(n) => self.sink.notice(&n),
            Deferred::Highlight(h) => self.sink.highlight(&h),
            Deferred::ClipSaved(n) => {
                lock(&self.hidden).remove(&n.clip.id);
                self.sink.clip_saved(&n);
                let settings = self.settings.get();
                let signed_in = self.auth.as_ref().is_some_and(|a| a.is_signed_in());
                if settings.upload.auto_upload && signed_in {
                    let uploads = Arc::clone(&self.uploads);
                    let clip = n.clip;
                    tokio::spawn(async move {
                        if let Err(e) = uploads.upload(clip).await {
                            tracing::warn!(error = %e.message, "auto-upload not queued");
                        }
                    });
                }
            }
        }
    }

    fn release(&self, items: Vec<Deferred>) {
        for i in items {
            self.deliver(i);
        }
    }

    /// Deliver now, or hold while a round is live.
    fn offer(&self, item: Deferred) {
        let now = lock(&self.gate).offer(item);
        if let Some(i) = now {
            self.deliver(i);
        }
    }

    fn end_live_match(&self) {
        let released = lock(&self.gate).match_over();
        *lock(&self.live) = None;
        self.set_status(|s| s.live_match = None);
        self.uploads.set_match_live(false);
        self.release(released);
    }

    fn on_signed_in(&self, signed_in: bool) {
        self.set_status(|s| s.signed_in = signed_in);
        if signed_in {
            if let Some(core) = self.arc() {
                tokio::spawn(async move {
                    if let Err(e) = core.get_me().await {
                        tracing::debug!(error = %e.message, "profile not loaded");
                    }
                });
            }
        } else {
            *lock(&self.me) = None;
            self.end_live_match();
            // SEC-302: sign-out, revocation, expired session or account deletion.
            let uploads = Arc::clone(&self.uploads);
            tokio::spawn(async move { uploads.session_ended(true).await });
        }
    }

    // ------------------------------------------------------------------ settings

    pub fn get_settings(&self) -> AppSettings {
        self.settings.get()
    }

    pub fn save_settings(&self, next: AppSettings) -> CmdResult<(AppSettings, AppSettings)> {
        let previous = self.settings.get();
        let saved = self.settings.save(next)?;
        self.apply_settings(&previous, &saved);
        Ok((previous, saved))
    }

    /// Core side effects of a settings change (Tauri ones are in lib.rs).
    fn apply_settings(&self, prev: &AppSettings, next: &AppSettings) {
        self.uploads.apply_settings(&next.upload);
        let Some(rec) = self.recorder.get().cloned() else {
            return;
        };
        // SEC-206: `--clips-root` is a launch argument, so a new clips folder needs a restart
        // (which also applies every other setting through the start-up `Configure`).
        let (old_dir, new_dir) = (self.paths.clips_dir(prev), self.paths.clips_dir(next));
        if old_dir != new_dir
            && let Some(l) = &self.launcher
        {
            l.set_clips_root(new_dir);
            rec.restart();
            return;
        }
        let reconfigure =
            prev.video != next.video || prev.audio != next.audio || prev.replay != next.replay;
        let toggle = prev.replay.enabled != next.replay.enabled;
        if !(reconfigure || toggle) || !rec.is_connected() {
            return;
        }
        let config = RecorderConfig {
            video: next.video.clone(),
            audio: next.audio.clone(),
            replay: next.replay.clone(),
        };
        let enabled = next.replay.enabled;
        let sink = Arc::clone(&self.sink);
        tokio::spawn(async move {
            let mut result = Ok(());
            if reconfigure {
                result = rec.command(RecorderCommand::Configure { config }).await;
            }
            if result.is_ok() && toggle {
                let cmd = if enabled {
                    RecorderCommand::StartBuffer
                } else {
                    RecorderCommand::StopBuffer
                };
                result = rec.command(cmd).await;
            }
            if let Err(e) = result {
                sink.notice(&notice(
                    NoticeLevel::Warning,
                    "Recorder settings not applied",
                    map_call(e).message,
                ));
            }
        });
    }

    /// SEC-301: the toast / native notification for a new game audio mode, raised once each
    /// time capture switches to the whole PC. `None` (no Game source running) changes nothing,
    /// so a recorder restart that comes back in the same mode stays quiet. The persistent
    /// warning in the UI follows `RecorderStatus.game_audio_mode` itself.
    fn game_audio_changed(&self, mode: Option<GameAudioMode>) -> Option<Notice> {
        let whole_pc = game_audio_is_whole_pc(mode?);
        let previous = lock(&self.game_audio_whole_pc).replace(whole_pc);
        (whole_pc && previous != Some(true)).then(|| {
            notice(
                NoticeLevel::Warning,
                WHOLE_PC_GAME_AUDIO_TITLE,
                WHOLE_PC_GAME_AUDIO,
            )
        })
    }

    pub fn first_run(&self) -> FirstRunState {
        self.library
            .db()
            .get_json(FIRST_RUN_KEY)
            .ok()
            .flatten()
            .unwrap_or_default()
    }

    pub fn complete_first_run(&self) -> CmdResult<FirstRunState> {
        let s = FirstRunState {
            privacy_acknowledged: true,
        };
        self.library.db().set_json(FIRST_RUN_KEY, &s)?;
        Ok(s)
    }

    // ------------------------------------------------------------------ library

    pub fn list_clips(&self, query: &ClipQuery) -> CmdResult<ClipList> {
        let mut list = self.library.list(query)?;
        let hidden = lock(&self.hidden);
        if !hidden.is_empty() {
            let before = list.items.len();
            list.items.retain(|c| !hidden.contains(&c.id));
            list.total = list
                .total
                .saturating_sub((before - list.items.len()) as u64);
        }
        Ok(list)
    }

    pub fn get_clip(&self, id: ClipId) -> CmdResult<ClipMetadata> {
        if lock(&self.hidden).contains(&id) {
            return Err(CommandError::not_found("Clip"));
        }
        self.library.require(id)
    }

    pub fn update_clip(&self, req: UpdateClipRequest) -> CmdResult<ClipMetadata> {
        self.library.update(req)
    }

    pub async fn delete_clip(&self, id: ClipId, delete_file: bool) -> CmdResult<()> {
        let clip = self.library.require(id)?;
        self.uploads.forget(id).await;
        if delete_file && let Some(p) = &clip.local_path {
            let path = Path::new(p);
            // SEC-205: only files inside the clips folder (current or default) are deleted.
            let dirs = [
                self.paths.clips_dir(&self.settings.get()),
                self.paths.default_clips_dir.clone(),
            ];
            if path.exists() && !inside_any(path, &dirs) {
                return Err(CommandError::new(
                    ErrorCode::ValidationFailed,
                    "This file is outside your clips folder, so CSL Capture will not delete it. \
                     Remove the clip from the library only, or delete the file yourself.",
                ));
            }
            delete_clip_file(path)?;
        }
        self.library.remove(id)?;
        Ok(())
    }

    pub async fn set_clip_thumbnail(&self, t: ClipThumbnail) -> CmdResult<()> {
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(t.jpeg_base64.as_bytes())
            .map_err(|_| CommandError::invalid("jpeg_base64", "Not valid base64."))?;
        self.uploads.set_thumbnail(t.id, bytes).await
    }

    // ------------------------------------------------------------------ recorder

    pub async fn start_buffer(&self) -> CmdResult<()> {
        self.recorder()?
            .command(RecorderCommand::StartBuffer)
            .await
            .map_err(map_call)
    }

    pub async fn stop_buffer(&self) -> CmdResult<()> {
        self.recorder()?
            .command(RecorderCommand::StopBuffer)
            .await
            .map_err(map_call)
    }

    async fn request_clip(
        &self,
        start_us: i64,
        end_us: i64,
        pending: PendingClip,
        settings: &AppSettings,
    ) -> CmdResult<ClipId> {
        let rec = self.recorder()?;
        let id = ClipId::new();
        let dir = self.paths.clips_dir(settings);
        std::fs::create_dir_all(&dir)
            .map_err(|e| CommandError::io("Could not create the clips folder", &e))?;
        let output = dir.join(clip_file_name(id, pending.created_at));
        let request = SaveClipRequest {
            clip_id: id,
            start_us,
            end_us,
            output_path: output.display().to_string(),
        };
        if request.validate().is_err() {
            return Err(CommandError::new(
                ErrorCode::RecorderError,
                "The clip time range is empty.",
            ));
        }
        lock(&self.pending).insert(
            id,
            Requested {
                clip: pending,
                output,
                clips_dir: dir,
            },
        );
        match rec.command(RecorderCommand::SaveClip { request }).await {
            Ok(()) => Ok(id),
            Err(e) => {
                lock(&self.pending).remove(&id);
                Err(map_call(e))
            }
        }
    }

    /// Manual clip of the last `seconds` (hotkey, tray, Home button).
    pub async fn save_clip_now(&self, seconds: Option<u32>) -> CmdResult<ClipId> {
        let settings = self.settings.get();
        let seconds = seconds
            .unwrap_or(settings.clips.manual_clip_seconds)
            .clamp(5, settings.replay.buffer_seconds.max(5));
        let (unix_ms, capture_us) = self.recorder()?.clock().await.map_err(map_call)?;
        let start_us = capture_us - i64::from(seconds) * 1_000_000;
        let live = lock(&self.live).clone();
        let player = lock(&self.me).as_ref().map(|m| m.steam_id);
        // A manual highlight is attached only when we know whose clip it is.
        let highlight = player.and_then(|player| {
            let window = TimeWindow::new(unix_ms - i64::from(seconds) * 1000, unix_ms).ok()?;
            Some(Highlight {
                id: HighlightId::new(),
                player,
                kinds: vec![HighlightKind::Manual],
                score: 0.0,
                window,
                peak_ms: unix_ms,
                event_ids: Vec::new(),
                match_id: live.as_ref().map(|l| l.match_id),
                round: live.as_ref().and_then(|l| l.round),
                source: HighlightSource::Manual,
                title: "Manual clip".into(),
            })
        });
        let pending = PendingClip {
            created_at: unix_ms,
            title: "Manual clip".into(),
            highlight,
            match_context: live.as_ref().map(match_context),
        };
        self.request_clip(start_us, capture_us, pending, &settings)
            .await
    }

    /// Map a server highlight to the capture timeline, wait for its post-roll, save it.
    async fn save_highlight(&self, h: &Highlight, settings: &AppSettings) -> CmdResult<ClipId> {
        let rec = self.recorder()?;
        let (unix_ms, capture_us) = rec.clock().await.map_err(map_call)?;
        let asked_at = tokio::time::Instant::now();
        let ts = self
            .realtime
            .get()
            .map(|r| r.time_sync())
            .unwrap_or_default();
        let mapping = ts.mapping(unix_ms, capture_us).map_err(|_| {
            CommandError::internal("The server clock offset is implausible; highlight skipped.")
        })?;
        let (start_ms, end_ms) = clip_window(h, &settings.clips);
        let mut start_us = mapping.server_unix_to_capture(start_ms);
        let end_us = mapping.server_unix_to_capture(end_ms);
        let max_len = i64::from(settings.replay.buffer_seconds) * 1_000_000;
        start_us = start_us.max(end_us - max_len);
        let wait_us = end_us + POST_ROLL_MARGIN_US - capture_us;
        if wait_us > 0 {
            let wait = Duration::from_micros(wait_us as u64).min(MAX_POST_ROLL_WAIT);
            tokio::time::sleep_until(asked_at + wait).await;
        }
        let pending = PendingClip {
            created_at: h.peak_ms,
            title: h.title.clone(),
            highlight: Some(h.clone()),
            match_context: lock(&self.live).as_ref().map(match_context),
        };
        self.request_clip(start_us, end_us, pending, settings).await
    }

    fn on_highlight(&self, h: Highlight, out: mpsc::UnboundedSender<ClientMessage>) {
        {
            let mut seen = lock(&self.seen_highlights);
            if seen.contains(&h.id) {
                return;
            }
            if seen.len() == SEEN_HIGHLIGHTS {
                seen.pop_front();
            }
            seen.push_back(h.id);
        }
        self.offer(Deferred::Highlight(Box::new(h.clone())));
        let settings = self.settings.get();
        let wanted = settings.clips.auto_clip && h.score >= settings.clips.min_score;
        let Some(core) = self.arc().filter(|_| wanted) else {
            let _ = out.send(ClientMessage::HighlightAck {
                highlight_id: h.id,
                saved: false,
            });
            return;
        };
        tokio::spawn(async move {
            let saved = core.save_highlight(&h, &settings).await;
            if let Err(e) = &saved {
                tracing::warn!(highlight = %h.id, error = %e.message, "highlight not saved");
                core.offer(Deferred::Notice(notice(
                    NoticeLevel::Warning,
                    "Highlight not saved",
                    e.message.clone(),
                )));
            }
            let _ = out.send(ClientMessage::HighlightAck {
                highlight_id: h.id,
                saved: saved.is_ok(),
            });
        });
    }

    fn team_name(&self, key: Option<&str>) -> Option<String> {
        let key = key?;
        lock(&self.live)
            .as_ref()?
            .teams
            .iter()
            .find(|t| t.team_key == key)
            .map(|t| t.name.clone())
    }

    fn feed(&self, text: String) {
        self.sink.feed(&FeedItem {
            event_id: EventId::new(),
            text,
            occurred_at: now_ms(),
        });
    }

    // ------------------------------------------------------------------ uploads

    pub async fn upload_clip(&self, id: ClipId) -> CmdResult<()> {
        if lock(&self.hidden).contains(&id) {
            return Err(CommandError::not_found("Clip"));
        }
        let clip = self.library.require(id)?;
        self.uploads.upload(clip).await
    }

    /// SEC-315: see [`UploadService::adopt`].
    pub async fn adopt_upload(&self, id: ClipId, user_id: UserId) -> CmdResult<()> {
        if lock(&self.hidden).contains(&id) {
            return Err(CommandError::not_found("Clip"));
        }
        let clip = self.library.require(id)?;
        self.uploads.adopt(clip, &user_id.to_string()).await
    }

    pub async fn cancel_upload(&self, id: ClipId) -> CmdResult<()> {
        self.uploads.cancel(id).await
    }

    pub async fn pause_upload(&self, id: ClipId) -> CmdResult<()> {
        self.uploads.pause(id).await
    }

    pub fn upload_details(&self) -> Vec<UploadDetail> {
        self.uploads.details()
    }

    // ------------------------------------------------------------------ account

    pub async fn sign_in(&self) -> CmdResult<DeviceAuthStart> {
        let auth = Arc::clone(self.auth()?);
        let start = auth.start_device().await?;
        // SEC-302: the stored session may change under a restart from here on.
        self.uploads.sign_in_started();
        self.sink.auth(&AuthEvent::Pending {
            user_code: start.user_code.clone(),
        });
        let sink = Arc::clone(&self.sink);
        let poll_start = start.clone();
        let poller = Arc::clone(&auth);
        let uploads = Arc::clone(&self.uploads);
        let task = tokio::spawn(async move {
            let ev = poller.poll_device(&poll_start).await;
            sink.auth(&ev);
            if ev == AuthEvent::Complete {
                // Not part of the poll task (a new sign-in or a sign-out aborts that).
                tokio::spawn(async move {
                    // SEC-302: the new session may be another account. Hold the queue until
                    // `GET /v1/me` names it; then only its own uploads go on, and the ones
                    // that failed for lack of a session are re-queued (F-50, auth_restored).
                    uploads.session_ended(false).await;
                    let generation = poller.generation();
                    match poller.me().await {
                        Ok(me) => {
                            uploads
                                .account_confirmed(me.user_id.to_string(), generation)
                                .await;
                        }
                        Err(e) => {
                            tracing::warn!(error = %e, "account not confirmed; uploads stay paused");
                        }
                    }
                    // SEC-312: a re-login replaced a session; revoke it on the server.
                    poller.revoke_replaced().await;
                });
            }
        });
        auth.set_poll_task(task);
        Ok(start)
    }

    pub async fn sign_out(&self) -> CmdResult<()> {
        self.auth()?.sign_out().await;
        Ok(())
    }

    /// `None` when signed out.
    pub async fn get_me(&self) -> CmdResult<Option<Me>> {
        let auth = self.auth()?;
        if !auth.is_signed_in() {
            return Ok(None);
        }
        let generation = auth.generation();
        match auth.me().await {
            Ok(me) => {
                *lock(&self.me) = Some(me.clone());
                // SEC-302: the queue may now run this account's uploads (and only those).
                self.uploads
                    .account_confirmed(me.user_id.to_string(), generation)
                    .await;
                Ok(Some(me))
            }
            Err(crate::auth::AuthError::NotSignedIn | crate::auth::AuthError::SessionExpired) => {
                Ok(None)
            }
            Err(e) => Err(e.into()),
        }
    }

    /// `GET /v1/me/export` into `dir/csl-capture-export-<stamp>.json`.
    pub async fn export_account_data(&self, dir: &Path) -> CmdResult<ExportResult> {
        let bytes = self.auth()?.export().await?;
        std::fs::create_dir_all(dir)
            .map_err(|e| CommandError::io("Could not create the export folder", &e))?;
        let path = dir.join(format!("csl-capture-export-{}.json", file_stamp(now_ms())));
        std::fs::write(&path, &bytes)
            .map_err(|e| CommandError::io("Could not write the export", &e))?;
        Ok(ExportResult {
            path: path.display().to_string(),
            bytes: bytes.len() as u64,
        })
    }

    /// `DELETE /v1/me`. Local clips stay on this PC.
    pub async fn delete_account(&self) -> CmdResult<()> {
        let account = self.uploads.current_account();
        self.auth()?.delete_account().await?;
        // SEC-302: nothing of the deleted account uploads later, into any account.
        self.uploads.account_deleted(account).await;
        Ok(())
    }

    // ------------------------------------------------------------------ devices

    pub async fn list_audio_devices(&self) -> CmdResult<Vec<AudioDeviceInfo>> {
        let media = Arc::clone(&self.media);
        tokio::task::spawn_blocking(move || media.list_audio_devices())
            .await
            .map_err(|e| CommandError::internal(e.to_string()))?
    }

    pub async fn list_encoders(&self) -> CmdResult<Vec<EncoderInfo>> {
        let media = Arc::clone(&self.media);
        tokio::task::spawn_blocking(move || media.list_encoders())
            .await
            .map_err(|e| CommandError::internal(e.to_string()))?
    }

    /// Stop the realtime client, the recorder (graceful `Shutdown`) and the upload worker.
    pub async fn shutdown(&self) {
        if let Some(rt) = self.realtime.get() {
            rt.shutdown();
        }
        if let Some(rec) = self.recorder.get() {
            rec.shutdown().await;
        }
        self.uploads.shutdown().await;
    }
}

impl RecorderObserver for Core {
    fn session_config(&self) -> (RecorderConfig, bool) {
        let s = self.settings.get();
        let enabled = s.replay.enabled;
        (
            RecorderConfig {
                video: s.video,
                audio: s.audio,
                replay: s.replay,
            },
            enabled,
        )
    }

    fn connected(&self, connected: bool) {
        self.set_status(|s| {
            s.recorder_connected = connected;
            if !connected {
                s.recorder = idle_recorder_status();
            }
        });
    }

    fn status(&self, status: RecorderStatus) {
        let mode = status.game_audio_mode;
        self.set_status(|s| s.recorder = status);
        if let Some(n) = self.game_audio_changed(mode) {
            self.sink.notice(&n);
        }
    }

    fn clip_saved(&self, ev: ClipSavedEvent) {
        // SEC-205: only clips this desktop asked for, at exactly the requested path.
        let Some(req) = lock(&self.pending).remove(&ev.clip_id) else {
            tracing::warn!(clip_id = %ev.clip_id, "ClipSaved for a clip that was not requested; ignored");
            return;
        };
        if let Err(why) = verify_saved_path(&ev.path, &req.output, &req.clips_dir) {
            tracing::warn!(clip_id = %ev.clip_id, why, "ClipSaved path rejected");
            let n = Deferred::Notice(notice(
                NoticeLevel::Warning,
                "Clip not added",
                "The recorder reported a file that is not the clip CSL Capture asked for, so \
                 it was not added to your library.",
            ));
            match req.clip.highlight.as_ref() {
                Some(h) if h.source != HighlightSource::Manual => self.offer(n),
                _ => self.deliver(n),
            }
            return;
        }
        let clip = clip_from_saved(
            SavedFile {
                clip_id: ev.clip_id,
                path: req.output.display().to_string(),
                duration_ms: ev.duration_ms,
                size_bytes: ev.size_bytes,
                video: ev.video,
                audio_tracks: ev.audio_tracks,
            },
            Some(req.clip),
            now_ms(),
        );
        if let Err(e) = self.library.upsert(&clip) {
            self.sink.notice(&notice(
                NoticeLevel::Error,
                "Clip saved but not added to the library",
                e.message,
            ));
            return;
        }
        let reveals_highlight = clip
            .highlight
            .as_ref()
            .is_some_and(|h| h.source != HighlightSource::Manual);
        let id = clip.id;
        let item = Deferred::ClipSaved(Box::new(ClipSavedNotice { clip }));
        if reveals_highlight {
            let mut gate = lock(&self.gate);
            if gate.is_closed() {
                lock(&self.hidden).insert(id);
                gate.offer(item);
                return;
            }
        }
        self.deliver(item);
    }

    fn clip_failed(&self, clip_id: ClipId, error: RecorderError) {
        let pending = lock(&self.pending).remove(&clip_id);
        let n = Deferred::Notice(notice(
            NoticeLevel::Warning,
            "Clip not saved",
            error.message,
        ));
        match pending.and_then(|p| p.clip.highlight) {
            Some(h) if h.source != HighlightSource::Manual => self.offer(n),
            _ => self.deliver(n),
        }
    }

    fn recorder_error(&self, error: RecorderError) {
        self.sink.notice(&notice(
            NoticeLevel::Warning,
            "Recorder problem",
            error.message,
        ));
    }

    fn startup_refused(&self, command: &'static str, error: RecorderError) {
        self.sink.notice(&notice(
            NoticeLevel::Error,
            "Recorder could not start",
            format!("{command}: {}", error.message),
        ));
    }

    fn health(&self, health: RecorderHealth, crashed: bool) {
        self.sink.recorder_health(&health);
        if crashed {
            let wait = health
                .restart_in_ms
                .map(|ms| format!(" Restarting in {} s.", ms.div_ceil(1000)))
                .unwrap_or_default();
            self.sink.notice(&notice(
                NoticeLevel::Warning,
                "Recorder stopped unexpectedly",
                format!(
                    "This happened {} time{} since CSL Capture started.{wait}",
                    health.crash_count,
                    if health.crash_count == 1 { "" } else { "s" }
                ),
            ));
        } else if health.state == RecorderProcessState::Stopped
            && let Some(err) = &health.last_error
        {
            self.sink.notice(&notice(
                NoticeLevel::Error,
                "Recorder unavailable",
                err.clone(),
            ));
        }
    }
}

impl RealtimeHandler for Core {
    fn connected(&self, connected: bool) {
        self.set_status(|s| s.realtime_connected = connected);
        if !connected {
            return;
        }
        // If no `MatchUpdate` arrives soon after (re)connecting, nothing is live any more.
        let seen = self.match_updates.load(Ordering::SeqCst);
        let weak = self.me_ref.clone();
        tokio::spawn(async move {
            tokio::time::sleep(MATCH_ANNOUNCE_GRACE).await;
            if let Some(core) = weak.upgrade()
                && core.match_updates.load(Ordering::SeqCst) == seen
                && core.hub.get().realtime_connected
            {
                core.end_live_match();
            }
        });
    }

    fn message(&self, msg: ServerMessage, out: &mpsc::UnboundedSender<ClientMessage>) {
        match msg {
            ServerMessage::MatchUpdate { mut live } => {
                // ADR-0012: never show alive counts to a player, whatever the server sent.
                for t in &mut live.teams {
                    t.alive = None;
                }
                self.match_updates.fetch_add(1, Ordering::SeqCst);
                let released = lock(&self.gate).match_update(live.match_id, live.round);
                *lock(&self.live) = Some(live.clone());
                self.set_status(|s| s.live_match = Some(live));
                self.uploads.set_match_live(true);
                self.release(released);
            }
            ServerMessage::RoundEnded {
                match_id,
                round,
                winner_team_key,
            } => {
                // M-3: a round end of another match than the live one is stale.
                if !lock(&self.gate).is_current(match_id) {
                    tracing::debug!(round, "RoundEnded for another match ignored");
                    return;
                }
                let released = lock(&self.gate).round_ended(match_id, round);
                let text = match self.team_name(winner_team_key.as_deref()) {
                    Some(team) => format!("Round {round} won by {team}"),
                    None => format!("Round {round} ended"),
                };
                self.feed(text);
                self.release(released);
            }
            ServerMessage::MatchEnded {
                match_id,
                winner_team_key,
            } => {
                // M-3: a late `MatchEnded` of a previous match must not end the live one.
                if !lock(&self.gate).is_current(match_id) {
                    tracing::debug!("MatchEnded for another match ignored");
                    return;
                }
                let text = match self.team_name(winner_team_key.as_deref()) {
                    Some(team) => format!("Match over — {team} won"),
                    None => "Match over".to_owned(),
                };
                self.feed(text);
                self.end_live_match();
            }
            ServerMessage::HighlightDetected { highlight } => {
                self.on_highlight(highlight, out.clone());
            }
            // ADR-0012: kill-feed events are not shown to players.
            ServerMessage::FeedEvent { .. } => {}
            ServerMessage::ClipQuarantined { clip_id, reason } => {
                self.uploads.on_quarantined(clip_id, &reason);
            }
            _ => {}
        }
    }

    /// F-31: logout elsewhere, refresh-token reuse, a role change or account deletion ends this
    /// session at once. The account is already signed out (status `signed_in: false` follows);
    /// say why, once.
    fn session_revoked(&self) {
        self.sink.notice(&notice(
            NoticeLevel::Warning,
            "Logged out",
            "CSL Capture cloud ended this session (you logged out elsewhere or your account \
             changed). Your clips stay on this PC. Login with Steam to continue.",
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hub::testing::{Ev, RecordingSink};
    use crate::library::tests::video;
    use crate::media::NativeMedia;
    use csl_contracts::ids::{MatchId, SteamId};
    use csl_contracts::realtime::LiveTeam;
    use csl_contracts::telemetry::{Region, TeamFormat};

    pub(crate) fn paths(dir: &Path) -> AppPaths {
        AppPaths {
            config_dir: dir.join("config"),
            data_dir: dir.join("data"),
            logs_dir: dir.join("logs"),
            default_clips_dir: dir.join("clips"),
        }
    }

    async fn core_without_recorder(dir: &Path) -> (Arc<Core>, Arc<RecordingSink>) {
        let sink = Arc::new(RecordingSink::default());
        let core = Core::start(CoreConfig {
            paths: paths(dir),
            sink: Arc::clone(&sink) as Arc<dyn UiSink>,
            media: Arc::new(NativeMedia),
            launcher: Err("no recorder in this test".into()),
            recorder_backoff: Backoff::default(),
            api: None,
        })
        .await
        .unwrap();
        (core, sink)
    }

    fn live(round: Option<u32>) -> LiveMatch {
        LiveMatch {
            match_id: MatchId::new(),
            format: TeamFormat::FiveVFive,
            region: Region::Eu,
            tournament_name: Some("Cup".into()),
            teams: vec![
                LiveTeam {
                    team_key: "a".into(),
                    name: "Alpha".into(),
                    score: 1,
                    alive: Some(3),
                    size: 5,
                },
                LiveTeam {
                    team_key: "b".into(),
                    name: "Bravo".into(),
                    score: 0,
                    alive: Some(1),
                    size: 5,
                },
            ],
            round,
            started_at: 0,
            own_team_key: Some("b".into()),
            map: None,
        }
    }

    fn highlight() -> Highlight {
        Highlight {
            id: HighlightId::new(),
            player: SteamId::new(76_561_198_000_000_001).unwrap(),
            kinds: vec![HighlightKind::Clutch { opponents: 3 }],
            score: 80.0,
            window: TimeWindow::new(1_000, 9_000).unwrap(),
            peak_ms: 7_000,
            event_ids: vec![],
            match_id: None,
            round: Some(4),
            source: HighlightSource::Telemetry { verified: true },
            title: "1v3 clutch".into(),
        }
    }

    fn saved_event(id: ClipId, path: &Path) -> ClipSavedEvent {
        ClipSavedEvent {
            clip_id: id,
            path: path.display().to_string(),
            start_us: 0,
            end_us: 1,
            duration_ms: 10_000,
            size_bytes: 1_000,
            video: video(),
            audio_tracks: vec![],
        }
    }

    /// Registers `clip` as requested (as `request_clip` does), writes the file the recorder
    /// would have written and returns the matching `ClipSaved`.
    fn requested(core: &Core, id: ClipId, clip: PendingClip) -> ClipSavedEvent {
        let dir = core.paths.clips_dir(&core.settings.get());
        std::fs::create_dir_all(&dir).unwrap();
        let output = dir.join(clip_file_name(id, clip.created_at));
        std::fs::write(&output, b"mp4").unwrap();
        lock(&core.pending).insert(
            id,
            Requested {
                clip,
                output: output.clone(),
                clips_dir: dir,
            },
        );
        saved_event(id, &output)
    }

    fn clutch() -> PendingClip {
        PendingClip {
            created_at: 5,
            title: "1v3 clutch".into(),
            highlight: Some(highlight()),
            match_context: None,
        }
    }

    #[test]
    fn window_and_file_names() {
        let h = highlight();
        let c = ClipSettings::default();
        // Peak 7 s, pre-roll 8 s, post-roll 4 s: [min(1000, -1000), max(9000, 11000)].
        assert_eq!(clip_window(&h, &c), (-1_000, 11_000));
        let id = ClipId::new();
        let name = clip_file_name(id, 1_796_591_109_000);
        assert!(name.starts_with("clip-20261206-210509-"), "{name}");
        assert!(name.ends_with(".mp4") && name.len() == "clip-20261206-210509-12345678.mp4".len());
        let ctx = match_context(&live(Some(2)));
        assert_eq!(ctx.teams, vec!["Bravo", "Alpha"]);
        assert_eq!(ctx.round, Some(2));
        // F-19: the map is copied as reported, and stays unknown when the server sent none.
        assert_eq!(ctx.map, None);
        let mut with_map = live(Some(2));
        with_map.map = Some("Boulderfields".into());
        assert_eq!(
            match_context(&with_map).map.as_deref(),
            Some("Boulderfields")
        );
    }

    #[test]
    fn refuses_to_delete_non_mp4() {
        let dir = tempfile::tempdir().unwrap();
        let txt = dir.path().join("notes.txt");
        std::fs::write(&txt, "x").unwrap();
        assert_eq!(
            delete_clip_file(&txt).unwrap_err().code,
            ErrorCode::ValidationFailed
        );
        assert!(txt.exists());
        let fake = dir.path().join("dir.mp4");
        std::fs::create_dir(&fake).unwrap();
        assert!(delete_clip_file(&fake).is_err());
        let mp4 = dir.path().join("clip.MP4");
        std::fs::write(&mp4, "x").unwrap();
        delete_clip_file(&mp4).unwrap();
        assert!(!mp4.exists());
        delete_clip_file(&mp4).unwrap();
    }

    #[tokio::test]
    async fn adr_0012_strips_alive_and_holds_highlight_reveals_until_round_end() {
        let dir = tempfile::tempdir().unwrap();
        let (core, sink) = core_without_recorder(dir.path()).await;
        sink.take();
        let (out, mut acks) = mpsc::unbounded_channel();
        let live4 = live(Some(4));

        core.message(
            ServerMessage::MatchUpdate {
                live: live4.clone(),
            },
            &out,
        );
        let status = core.status();
        let teams = &status.live_match.as_ref().unwrap().teams;
        assert!(teams.iter().all(|t| t.alive.is_none()));

        // Kill feed is dropped.
        core.message(
            ServerMessage::FeedEvent {
                event_id: EventId::new(),
                text: "Alpha killed Bravo".into(),
                occurred_at: 1,
            },
            &out,
        );
        // A highlight during the round: no UI push; auto-clip fails (no recorder) → nack.
        core.message(
            ServerMessage::HighlightDetected {
                highlight: highlight(),
            },
            &out,
        );
        let ack = tokio::time::timeout(Duration::from_secs(5), acks.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(
            ack,
            ClientMessage::HighlightAck { saved: false, .. }
        ));

        // A highlight clip saved during the round is stored but hidden.
        let id = ClipId::new();
        core.clip_saved(requested(&core, id, clutch()));
        assert!(core.library.get(id).unwrap().is_some());
        assert_eq!(core.list_clips(&ClipQuery::default()).unwrap().total, 0);
        assert!(core.get_clip(id).is_err());

        let during: Vec<_> = sink.take();
        assert!(
            during.iter().all(|e| matches!(e, Ev::Status(_))),
            "{during:?}"
        );

        // Round over: everything is released, with a result line in the feed.
        core.message(
            ServerMessage::RoundEnded {
                match_id: live4.match_id,
                round: 4,
                winner_team_key: Some("b".into()),
            },
            &out,
        );
        let after = sink.take();
        assert!(
            after
                .iter()
                .any(|e| matches!(e, Ev::Highlight(h) if h.title == "1v3 clutch"))
        );
        assert!(
            after
                .iter()
                .any(|e| matches!(e, Ev::ClipSaved(c) if c.id == id))
        );
        assert!(
            after
                .iter()
                .any(|e| matches!(e, Ev::Notice(n) if n.title == "Highlight not saved"))
        );
        assert!(
            after
                .iter()
                .any(|e| matches!(e, Ev::Feed(f) if f.text == "Round 4 won by Bravo"))
        );
        assert_eq!(core.list_clips(&ClipQuery::default()).unwrap().total, 1);

        // Duplicate highlight ids are ignored.
        let h = highlight();
        core.message(
            ServerMessage::HighlightDetected {
                highlight: h.clone(),
            },
            &out,
        );
        let _ = acks.recv().await;
        core.message(ServerMessage::HighlightDetected { highlight: h }, &out);
        assert!(
            tokio::time::timeout(Duration::from_millis(200), acks.recv())
                .await
                .is_err()
        );

        core.message(
            ServerMessage::MatchEnded {
                match_id: live4.match_id,
                winner_team_key: Some("b".into()),
            },
            &out,
        );
        assert!(core.status().live_match.is_none());
        assert!(
            sink.take()
                .iter()
                .any(|e| matches!(e, Ev::Feed(f) if f.text == "Match over — Bravo won"))
        );
    }

    /// Code review M-3: match A's `MatchEnded` is lost; in match B's round 2 a highlight clip
    /// stays hidden, and late `RoundEnded`/`MatchEnded` messages of match A change nothing.
    #[tokio::test]
    async fn m3_round_gate_is_keyed_by_match_id() {
        let dir = tempfile::tempdir().unwrap();
        let (core, sink) = core_without_recorder(dir.path()).await;
        let (out, _acks) = mpsc::unbounded_channel();
        let a = live(Some(5));
        let mut b = live(Some(2));
        b.match_id = MatchId::new();

        core.message(ServerMessage::MatchUpdate { live: a.clone() }, &out);
        core.message(
            ServerMessage::RoundEnded {
                match_id: a.match_id,
                round: 5,
                winner_team_key: None,
            },
            &out,
        );
        // No MatchEnded for A. Match B, round 2, is live.
        core.message(ServerMessage::MatchUpdate { live: b.clone() }, &out);
        sink.take();

        let id = ClipId::new();
        core.clip_saved(requested(&core, id, clutch()));
        assert_eq!(core.list_clips(&ClipQuery::default()).unwrap().total, 0);

        // Stale messages of match A: still hidden, match B still live.
        core.message(
            ServerMessage::RoundEnded {
                match_id: a.match_id,
                round: 6,
                winner_team_key: None,
            },
            &out,
        );
        core.message(
            ServerMessage::MatchEnded {
                match_id: a.match_id,
                winner_team_key: None,
            },
            &out,
        );
        assert_eq!(core.list_clips(&ClipQuery::default()).unwrap().total, 0);
        assert_eq!(
            core.status().live_match.map(|m| m.match_id),
            Some(b.match_id)
        );
        assert!(
            sink.take().iter().all(|e| matches!(e, Ev::Status(_))),
            "nothing revealed mid-round"
        );

        // B's round 2 ends: released.
        core.message(
            ServerMessage::RoundEnded {
                match_id: b.match_id,
                round: 2,
                winner_team_key: None,
            },
            &out,
        );
        assert_eq!(core.list_clips(&ClipQuery::default()).unwrap().total, 1);
    }

    /// End to end with the real `csl-recorder` (`--features dev-synthetic`, stdio transport):
    /// launch → Hello → Configure → StartBuffer → SaveClip → ClipSaved → library row.
    /// Needs `ffmpeg` (test video) and builds the recorder from the workspace when
    /// `CSL_RECORDER_PATH` is not set.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn real_recorder_saves_a_clip_into_the_library() {
        use crate::recorder::launcher::Transport;
        use crate::recorder::{ProcessLauncher, launcher::is_usable_binary};
        use csl_contracts::recorder::RecorderState;
        use std::process::Command;

        let dir = tempfile::tempdir().unwrap();
        let video_file = dir.path().join("synthetic.h264");
        let ffmpeg = Command::new("ffmpeg")
            .args(["-hide_banner", "-loglevel", "error", "-f", "lavfi", "-i"])
            .arg("testsrc2=size=640x360:rate=60")
            .args([
                "-t", "4", "-c:v", "libx264", "-bf", "0", "-g", "60", "-f", "h264",
            ])
            .arg(&video_file)
            .status();
        if !ffmpeg.is_ok_and(|s| s.success()) {
            eprintln!("SKIPPED: ffmpeg is needed to generate the synthetic capture");
            return;
        }
        let exe = match std::env::var_os("CSL_RECORDER_PATH") {
            Some(p) => PathBuf::from(p),
            None => {
                let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
                let built = Command::new(env!("CARGO"))
                    .current_dir(&root)
                    .args([
                        "build",
                        "-q",
                        "-p",
                        "csl-capture",
                        "--features",
                        "dev-synthetic",
                    ])
                    .args(["--bin", "csl-recorder"])
                    .status()
                    .unwrap();
                assert!(built.success(), "building csl-recorder failed");
                root.join("target/debug/csl-recorder")
            }
        };
        assert!(is_usable_binary(&exe), "{}", exe.display());

        let sink = Arc::new(RecordingSink::default());
        let launcher = ProcessLauncher {
            exe,
            extra_args: vec![
                "--dev-synthetic-video".into(),
                video_file.display().to_string(),
                "--dev-synthetic-fps".into(),
                "60".into(),
            ],
            transport: Transport::Stdio,
            log_level: None,
            clips_root: std::sync::Mutex::new(None),
        };
        let core = Core::start(CoreConfig {
            paths: paths(dir.path()),
            sink: Arc::clone(&sink) as Arc<dyn UiSink>,
            media: Arc::new(NativeMedia),
            launcher: Ok(Arc::new(launcher)),
            recorder_backoff: Backoff::default(),
            api: None,
        })
        .await
        .unwrap();

        // Connected, configured and buffering a few seconds.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        loop {
            let s = core.status();
            if s.recorder_connected
                && s.recorder.state == RecorderState::Buffering
                && s.recorder.buffered_ms >= 2_500
            {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "recorder never buffered: {s:?} {:?}",
                core.recorder_health()
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let health = core.recorder_health();
        assert_eq!(health.state, RecorderProcessState::Running);
        assert_eq!(health.crash_count, 0);

        let id = core.save_clip_now(Some(5)).await.unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        let saved = loop {
            let found = sink.take().into_iter().find_map(|e| match e {
                Ev::ClipSaved(c) if c.id == id => Some(c),
                _ => None,
            });
            if let Some(c) = found {
                break c;
            }
            assert!(tokio::time::Instant::now() < deadline, "no ClipSaved");
            tokio::time::sleep(Duration::from_millis(100)).await;
        };

        let row = core.library.get(id).unwrap().expect("library row");
        assert_eq!(row, *saved);
        assert_eq!(row.title, "Manual clip");
        assert!(row.duration_ms >= 1_000, "{}", row.duration_ms);
        let path = PathBuf::from(row.local_path.as_deref().unwrap());
        assert!(path.starts_with(dir.path().join("clips")));
        assert!(
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("clip-")
        );
        assert_eq!(std::fs::metadata(&path).unwrap().len(), row.size_bytes);
        assert_eq!(core.list_clips(&ClipQuery::default()).unwrap().total, 1);

        core.shutdown().await;
        assert_eq!(core.recorder_health().state, RecorderProcessState::Stopped);
        assert!(!core.status().recorder_connected);
    }

    #[tokio::test]
    async fn manual_clip_saved_outside_a_round_is_delivered_at_once() {
        let dir = tempfile::tempdir().unwrap();
        let (core, sink) = core_without_recorder(dir.path()).await;
        assert_eq!(
            core.save_clip_now(None).await.unwrap_err().code,
            ErrorCode::RecorderUnavailable
        );
        assert_eq!(core.recorder_health().state, RecorderProcessState::Stopped);
        sink.take();
        let id = ClipId::new();
        let manual = PendingClip {
            created_at: 5,
            title: "Manual clip".into(),
            highlight: None,
            match_context: None,
        };
        core.clip_saved(requested(&core, id, manual));
        let evs = sink.take();
        assert!(
            evs.iter()
                .any(|e| matches!(e, Ev::ClipSaved(c) if c.id == id))
        );
        // Cloud features say so honestly when no endpoint is configured.
        assert_eq!(
            core.sign_in().await.unwrap_err().code,
            ErrorCode::NotIntegrated
        );
        assert_eq!(
            core.upload_clip(id).await.unwrap_err().code,
            ErrorCode::NotIntegrated
        );
        // First-run privacy step.
        assert!(!core.first_run().privacy_acknowledged);
        core.complete_first_run().unwrap();
        assert!(core.first_run().privacy_acknowledged);
        core.shutdown().await;
    }

    /// SEC-205: `ClipSaved` paths from the recorder are untrusted.
    #[tokio::test]
    async fn sec_205_clip_saved_only_for_requested_clips_at_the_requested_path() {
        let dir = tempfile::tempdir().unwrap();
        let (core, sink) = core_without_recorder(dir.path()).await;
        let outside = dir.path().join("private");
        std::fs::create_dir_all(&outside).unwrap();
        let victim = outside.join("holiday.mp4");
        std::fs::write(&victim, b"mp4").unwrap();
        sink.take();

        // A clip id this desktop never requested.
        let stray = ClipId::new();
        core.clip_saved(saved_event(stray, &victim));
        assert!(core.library.get(stray).unwrap().is_none());

        // A requested id but another file (outside the clips folder).
        let id = ClipId::new();
        let ev = requested(&core, id, clutch());
        core.clip_saved(saved_event(id, &victim));
        assert!(core.library.get(id).unwrap().is_none());
        assert!(
            sink.take()
                .iter()
                .any(|e| matches!(e, Ev::Notice(n) if n.title == "Clip not added"))
        );
        // The pending entry is consumed: a later correct event is not accepted either.
        core.clip_saved(ev);
        assert!(core.library.get(id).unwrap().is_none());

        // Another `.mp4` inside the clips folder is not the requested file.
        let id = ClipId::new();
        let ev = requested(&core, id, clutch());
        let sibling = Path::new(&ev.path).with_file_name("other.mp4");
        std::fs::write(&sibling, b"mp4").unwrap();
        core.clip_saved(saved_event(id, &sibling));
        assert!(core.library.get(id).unwrap().is_none());

        // The requested file is accepted.
        let id = ClipId::new();
        core.clip_saved(requested(&core, id, clutch()));
        assert!(core.library.get(id).unwrap().is_some());
        assert!(victim.exists());
        core.shutdown().await;
    }

    #[test]
    fn sec_205_verify_saved_path() {
        let dir = tempfile::tempdir().unwrap();
        let clips = dir.path().join("clips");
        std::fs::create_dir_all(&clips).unwrap();
        let ok = clips.join("clip-1.mp4");
        std::fs::write(&ok, b"x").unwrap();
        let s = |p: &Path| p.display().to_string();
        assert!(verify_saved_path(&s(&ok), &ok, &clips).is_ok());
        // Wrong extension, missing file, a directory, a traversal out of the folder.
        let txt = clips.join("clip-1.txt");
        std::fs::write(&txt, b"x").unwrap();
        assert!(verify_saved_path(&s(&txt), &txt, &clips).is_err());
        let missing = clips.join("missing.mp4");
        assert!(verify_saved_path(&s(&missing), &missing, &clips).is_err());
        let sub = clips.join("d.mp4");
        std::fs::create_dir_all(&sub).unwrap();
        assert!(verify_saved_path(&s(&sub), &sub, &clips).is_err());
        let out = dir.path().join("out.mp4");
        std::fs::write(&out, b"x").unwrap();
        let dotdot = clips.join("..").join("out.mp4");
        assert!(verify_saved_path(&s(&dotdot), &dotdot, &clips).is_err());
        #[cfg(unix)]
        {
            // A symlink inside the folder pointing outside it.
            let link = clips.join("link.mp4");
            std::os::unix::fs::symlink(&out, &link).unwrap();
            assert!(verify_saved_path(&s(&link), &link, &clips).is_err());
        }
    }

    #[tokio::test]
    async fn sec_205_delete_file_only_inside_the_clips_folder() {
        let dir = tempfile::tempdir().unwrap();
        let (core, _sink) = core_without_recorder(dir.path()).await;
        let outside = dir.path().join("elsewhere.mp4");
        std::fs::write(&outside, b"mp4").unwrap();
        let mut clip = crate::library::tests::clip("imported", 1);
        clip.local_path = Some(outside.display().to_string());
        core.library.upsert(&clip).unwrap();
        assert_eq!(
            core.delete_clip(clip.id, true).await.unwrap_err().code,
            ErrorCode::ValidationFailed
        );
        assert!(outside.exists());
        // Removing it from the library only still works.
        core.delete_clip(clip.id, false).await.unwrap();
        assert!(outside.exists());

        // A clip inside the folder is deleted with its file.
        let id = ClipId::new();
        let ev = requested(&core, id, clutch());
        core.clip_saved(ev.clone());
        core.delete_clip(id, true).await.unwrap();
        assert!(!Path::new(&ev.path).exists());
        core.shutdown().await;
    }

    #[tokio::test]
    async fn quarantined_clip_fails_for_good_and_the_player_is_told() {
        let dir = tempfile::tempdir().unwrap();
        let (core, sink) = core_without_recorder(dir.path()).await;
        let mut clip = crate::library::tests::clip("Team wipe at outpost", 1);
        clip.upload = csl_contracts::clip::UploadStatus::Uploaded { uploaded_at: 5 };
        core.library.upsert(&clip).unwrap();
        sink.take();

        let (out, _rx) = mpsc::unbounded_channel();
        core.message(
            ServerMessage::ClipQuarantined {
                clip_id: clip.id,
                reason: "sha256_mismatch".into(),
            },
            &out,
        );
        let stored = core.library.require(clip.id).unwrap();
        assert!(
            matches!(
                &stored.upload,
                csl_contracts::clip::UploadStatus::Failed { error, retryable: false }
                    if error.ends_with("(reason: quarantined)")
            ),
            "{:?}",
            stored.upload
        );
        let evs = sink.take();
        assert!(
            evs.iter()
                .any(|e| matches!(e, Ev::ClipUpdated(c) if c.id == clip.id))
        );
        assert!(
            evs.iter().any(|e| matches!(e, Ev::Detail(d)
            if d.clip_id == clip.id && d.reason.as_deref() == Some("quarantined") && !d.retryable))
        );
        assert!(evs.iter().any(|e| matches!(e, Ev::Notice(n)
            if n.title == "Upload rejected" && n.body.contains("Team wipe at outpost"))));
        assert_eq!(
            core.upload_details()
                .iter()
                .filter(|d| d.clip_id == clip.id)
                .count(),
            1
        );

        // No retry, manual or automatic: the reason is stored with the clip (survives restarts).
        let err = core.upload_clip(clip.id).await.unwrap_err();
        assert_eq!(err.code, ErrorCode::ValidationFailed);
        assert!(
            err.message.contains("will not be uploaded again"),
            "{err:?}"
        );

        // A clip this PC does not know (e.g. linked to another upload) is ignored.
        core.message(
            ServerMessage::ClipQuarantined {
                clip_id: ClipId::new(),
                reason: "sha256_mismatch".into(),
            },
            &out,
        );
        assert!(sink.take().is_empty());
        core.shutdown().await;
    }

    /// SEC-301: whole-PC game audio is announced once per change through the notice channel
    /// (toast, and a native notification while the window is hidden); the status carries the
    /// mode for the persistent warning.
    #[tokio::test]
    async fn sec_301_whole_pc_game_audio_is_announced_once_per_change() {
        let dir = tempfile::tempdir().unwrap();
        let (core, sink) = core_without_recorder(dir.path()).await;
        sink.take();
        let report = |mode: Option<GameAudioMode>, buffered_ms: u64| {
            RecorderObserver::status(
                core.as_ref(),
                RecorderStatus {
                    state: csl_contracts::recorder::RecorderState::Buffering,
                    buffered_ms,
                    game_audio_mode: mode,
                    ..RecorderStatus::default()
                },
            );
            sink.take()
                .into_iter()
                .filter_map(|e| match e {
                    Ev::Notice(n) => Some(n),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let warned = |n: &[Notice]| {
            matches!(n, [n] if n.level == NoticeLevel::Warning
                && n.title == WHOLE_PC_GAME_AUDIO_TITLE
                && n.body.contains("including voice chat")
                && n.body.contains("won't be uploaded unless you allow voice uploads"))
        };

        assert!(report(Some(GameAudioMode::ProcessLoopback), 1).is_empty());
        assert!(report(None, 2).is_empty());
        let n = report(Some(GameAudioMode::SystemLoopback), 3);
        assert!(warned(&n), "{n:?}");
        assert_eq!(
            core.status().recorder.game_audio_mode,
            Some(GameAudioMode::SystemLoopback)
        );
        // Further status frames in the same mode, a gap without a Game source (restart) and a
        // newer recorder's unknown mode (also whole PC) do not repeat it.
        assert!(report(Some(GameAudioMode::SystemLoopback), 4).is_empty());
        assert!(report(None, 5).is_empty());
        assert!(report(Some(GameAudioMode::SystemLoopback), 6).is_empty());
        assert!(report(Some(GameAudioMode::Unknown), 7).is_empty());
        // Unavailable is shown in the UI only; switching back to whole PC warns again.
        assert!(report(Some(GameAudioMode::Unavailable), 8).is_empty());
        assert!(warned(&report(Some(GameAudioMode::Unknown), 9)));
        assert!(report(Some(GameAudioMode::ProcessLoopback), 10).is_empty());
        assert!(warned(&report(Some(GameAudioMode::SystemLoopback), 11)));
        core.shutdown().await;
    }

    #[tokio::test]
    async fn revoked_session_is_explained_once() {
        let dir = tempfile::tempdir().unwrap();
        let (core, sink) = core_without_recorder(dir.path()).await;
        sink.take();
        RealtimeHandler::session_revoked(core.as_ref());
        let evs = sink.take();
        assert!(
            matches!(&evs[..], [Ev::Notice(n)] if n.title == "Logged out" && n.body.contains("Login with Steam")),
            "{evs:?}"
        );
        core.shutdown().await;
    }
    /// D17-09: a rotated sign-in that the credential store refused is reported once as a
    /// warning toast; the session itself goes on.
    #[tokio::test]
    async fn unsaved_sign_in_is_reported_as_a_warning() {
        let dir = tempfile::tempdir().unwrap();
        let api = Arc::new(crate::auth::tests::FakeApi::default());
        let base = crate::auth::tests::serve(Arc::clone(&api)).await;
        let store = crate::token_store::FlakyStore::default();
        store.save("family-0").unwrap();
        store.set_failing(true);
        let sink = Arc::new(RecordingSink::default());
        let core = Core::start(CoreConfig {
            paths: paths(dir.path()),
            sink: Arc::clone(&sink) as Arc<dyn UiSink>,
            media: Arc::new(NativeMedia),
            launcher: Err("no recorder in this test".into()),
            recorder_backoff: Backoff::default(),
            api: Some(ApiConfig {
                base_url: base,
                token_store: Box::new(store.clone()),
            }),
        })
        .await
        .unwrap();
        let auth = Arc::clone(core.auth().unwrap());
        assert!(auth.access_token().await.is_ok());
        assert!(auth.is_signed_in());

        let mut warnings = Vec::new();
        for _ in 0..100 {
            warnings.extend(sink.take().into_iter().filter_map(|e| match e {
                Ev::Notice(n) if n.title == "Couldn't save your sign-in" => Some(n),
                _ => None,
            }));
            if !warnings.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(warnings, vec![sign_in_not_saved_notice()]);
        assert_eq!(warnings[0].level, NoticeLevel::Warning);
        assert!(warnings[0].body.contains("sign in again after restarting"));
        core.shutdown().await;
    }
}
