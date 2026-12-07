//! Recorder supervisor (ADR-0002): launch `csl-recorder`, verify its `Hello` (ADR-0011 C-12),
//! send `Configure` then `StartBuffer`, route events, restart with exponential backoff after a
//! crash, and shut it down gracefully on exit.
//!
//! The supervisor is independent of Tauri: everything it learns goes to a
//! [`RecorderObserver`], and the rest of the core talks to it through a cheap, cloneable
//! [`RecorderHandle`].

use super::ipc::{read_event, write_request};
use super::launcher::{BoxWrite, LaunchError, Launcher, RecorderProcess};
use crate::contracts_ext::{RecorderHealth, RecorderProcessState};
use csl_contracts::ids::ClipId;
use csl_contracts::recorder::{
    RecorderCommand, RecorderConfig, RecorderError, RecorderEvent, RecorderRequest, RecorderStatus,
    check_hello,
};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{Notify, mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use tokio::time::Instant;

/// What the recorder reported when a clip file was finished.
#[derive(Debug, Clone, PartialEq)]
pub struct ClipSavedEvent {
    pub clip_id: ClipId,
    pub path: String,
    pub start_us: i64,
    pub end_us: i64,
    pub duration_ms: u64,
    pub size_bytes: u64,
    pub video: csl_contracts::clip::VideoInfo,
    pub audio_tracks: Vec<csl_contracts::clip::AudioTrackInfo>,
}

/// Receives everything the supervisor learns. Called from the supervisor task: keep it quick.
pub trait RecorderObserver: Send + Sync + 'static {
    /// Configuration to apply on every (re)connect and whether to start buffering.
    fn session_config(&self) -> (RecorderConfig, bool);
    fn connected(&self, connected: bool);
    fn status(&self, status: RecorderStatus);
    fn clip_saved(&self, event: ClipSavedEvent);
    fn clip_failed(&self, clip_id: ClipId, error: RecorderError);
    /// Unsolicited `Error` from the recorder.
    fn recorder_error(&self, error: RecorderError);
    /// A `Nack` for the start-up `Configure`/`StartBuffer`.
    fn startup_refused(&self, command: &'static str, error: RecorderError);
    fn health(&self, health: RecorderHealth, crashed: bool);
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CallError {
    #[error("the recorder is not connected")]
    NotConnected,
    #[error("{}", .0.message)]
    Refused(RecorderError),
    #[error("the recorder did not answer in time")]
    Timeout,
    #[error("the recorder connection closed")]
    Closed,
    #[error("unexpected recorder reply")]
    Unexpected,
}

#[derive(Debug, Clone, Copy)]
pub struct Backoff {
    pub base: Duration,
    pub max: Duration,
    /// A session that lasted at least this long resets the backoff.
    pub stable_after: Duration,
}

impl Default for Backoff {
    fn default() -> Self {
        Self {
            base: Duration::from_secs(1),
            max: Duration::from_secs(60),
            stable_after: Duration::from_secs(60),
        }
    }
}

impl Backoff {
    /// `base * 2^attempt`, capped at `max`.
    pub fn delay(&self, attempt: u32) -> Duration {
        self.base
            .saturating_mul(1u32.checked_shl(attempt.min(16)).unwrap_or(u32::MAX))
            .min(self.max)
    }
}

type Reply = oneshot::Sender<Result<RecorderEvent, CallError>>;

struct Call {
    command: RecorderCommand,
    reply: Reply,
}

/// Cloneable control surface of the supervised recorder.
#[derive(Clone)]
pub struct RecorderHandle {
    tx: mpsc::Sender<Call>,
    connected: Arc<AtomicBool>,
    health: Arc<Mutex<RecorderHealth>>,
    shutdown: watch::Sender<bool>,
    task: Arc<Mutex<Option<JoinHandle<()>>>>,
    restart: Arc<Notify>,
}

pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(10);
/// `Configure` restarts the capture pipeline; give it longer.
const CONFIGURE_TIMEOUT: Duration = Duration::from_secs(30);
const HELLO_TIMEOUT: Duration = Duration::from_secs(10);
/// How often `GetStatus` is sent while connected.
pub const STATUS_POLL: Duration = Duration::from_secs(2);

impl RecorderHandle {
    pub fn is_connected(&self) -> bool {
        self.connected.load(Ordering::SeqCst)
    }

    pub fn health(&self) -> RecorderHealth {
        self.health
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    /// Send a command and wait for its `Ack`/`Nack`/answer.
    pub async fn call(
        &self,
        command: RecorderCommand,
        timeout: Duration,
    ) -> Result<RecorderEvent, CallError> {
        if !self.is_connected() {
            return Err(CallError::NotConnected);
        }
        self.call_unchecked(command, timeout).await
    }

    async fn call_unchecked(
        &self,
        command: RecorderCommand,
        timeout: Duration,
    ) -> Result<RecorderEvent, CallError> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(Call { command, reply })
            .await
            .map_err(|_| CallError::Closed)?;
        match tokio::time::timeout(timeout, rx).await {
            Err(_) => Err(CallError::Timeout),
            Ok(Err(_)) => Err(CallError::Closed),
            Ok(Ok(r)) => r,
        }
    }

    /// `Ack` expected (Configure, StartBuffer, StopBuffer, SaveClip, Shutdown).
    pub async fn command(&self, command: RecorderCommand) -> Result<(), CallError> {
        let timeout = if matches!(command, RecorderCommand::Configure { .. }) {
            CONFIGURE_TIMEOUT
        } else {
            DEFAULT_TIMEOUT
        };
        match self.call(command, timeout).await? {
            RecorderEvent::Ack { .. } => Ok(()),
            _ => Err(CallError::Unexpected),
        }
    }

    /// Current `(unix_ms, capture_us)` pair of the recorder clock.
    pub async fn clock(&self) -> Result<(i64, i64), CallError> {
        match self
            .call(RecorderCommand::GetClock, DEFAULT_TIMEOUT)
            .await?
        {
            RecorderEvent::Clock {
                unix_ms,
                capture_us,
                ..
            } => Ok((unix_ms, capture_us)),
            _ => Err(CallError::Unexpected),
        }
    }

    /// Stop the recorder gracefully and launch it again at once (no backoff, not counted as a
    /// crash), e.g. after the clips folder changed (SEC-206: `--clips-root` is a launch
    /// argument). Also retries a recorder that could not be started.
    pub fn restart(&self) {
        self.restart.notify_one();
    }

    /// Ask the recorder to exit (`Shutdown`, then kill after a grace period) and stop
    /// supervising. Idempotent.
    pub async fn shutdown(&self) {
        let _ = self.shutdown.send(true);
        let task = self.task.lock().unwrap_or_else(|p| p.into_inner()).take();
        if let Some(t) = task
            && tokio::time::timeout(Duration::from_secs(8), t)
                .await
                .is_err()
        {
            tracing::warn!("recorder supervisor did not stop in time");
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum SessionEnd {
    Shutdown,
    /// [`RecorderHandle::restart`]: launch again at once.
    Restart,
    /// Unexpected exit/disconnect: restart with backoff.
    Crashed(String),
    /// Version skew or missing binary: restarting the same binary cannot help.
    Fatal(String),
}

/// Start supervising. The recorder is launched immediately.
pub fn spawn(
    launcher: Arc<dyn Launcher>,
    observer: Arc<dyn RecorderObserver>,
    backoff: Backoff,
) -> RecorderHandle {
    let (tx, rx) = mpsc::channel(64);
    let (shutdown, shutdown_rx) = watch::channel(false);
    let handle = RecorderHandle {
        tx,
        connected: Arc::new(AtomicBool::new(false)),
        health: Arc::new(Mutex::new(RecorderHealth::default())),
        shutdown,
        task: Arc::new(Mutex::new(None)),
        restart: Arc::new(Notify::new()),
    };
    let sup = Supervisor {
        launcher,
        observer,
        backoff,
        handle: handle.clone(),
        next_id: Arc::new(AtomicU64::new(1)),
    };
    let task = tokio::spawn(sup.run(rx, shutdown_rx));
    *handle.task.lock().unwrap_or_else(|p| p.into_inner()) = Some(task);
    handle
}

struct Supervisor {
    launcher: Arc<dyn Launcher>,
    observer: Arc<dyn RecorderObserver>,
    backoff: Backoff,
    handle: RecorderHandle,
    next_id: Arc<AtomicU64>,
}

impl Supervisor {
    fn set_health(&self, f: impl FnOnce(&mut RecorderHealth), crashed: bool) {
        let h = {
            let mut g = self.handle.health.lock().unwrap_or_else(|p| p.into_inner());
            f(&mut g);
            g.clone()
        };
        self.observer.health(h, crashed);
    }

    fn set_connected(&self, c: bool) {
        if self.handle.connected.swap(c, Ordering::SeqCst) != c {
            self.observer.connected(c);
        }
    }

    async fn run(self, mut rx: mpsc::Receiver<Call>, mut shutdown: watch::Receiver<bool>) {
        let mut attempt = 0u32;
        loop {
            // Commands queued while disconnected must not run against a new process.
            while let Ok(stale) = rx.try_recv() {
                let _ = stale.reply.send(Err(CallError::NotConnected));
            }
            self.set_health(
                |h| {
                    h.state = RecorderProcessState::Starting;
                    h.restart_in_ms = None;
                },
                false,
            );
            let started = Instant::now();
            let end = tokio::select! {
                launched = self.launcher.launch() => match launched {
                    Err(LaunchError::Missing(m)) => SessionEnd::Fatal(m),
                    Err(LaunchError::Failed(m)) => SessionEnd::Crashed(m),
                    Ok(p) => self.session(p, &mut rx, &mut shutdown).await,
                },
                _ = wait_true(&mut shutdown) => SessionEnd::Shutdown,
            };
            self.set_connected(false);
            match end {
                SessionEnd::Restart => {
                    tracing::info!("restarting the recorder");
                    attempt = 0;
                    self.set_health(|h| h.pid = None, false);
                }
                SessionEnd::Shutdown => {
                    self.set_health(
                        |h| {
                            h.state = RecorderProcessState::Stopped;
                            h.pid = None;
                        },
                        false,
                    );
                    return;
                }
                SessionEnd::Fatal(msg) => {
                    tracing::error!(error = %msg, "recorder cannot be started; not retrying");
                    self.set_health(
                        |h| {
                            h.state = RecorderProcessState::Stopped;
                            h.last_error = Some(msg);
                            h.pid = None;
                        },
                        true,
                    );
                    // Stay alive so calls get `NotConnected` until the app quits or a restart
                    // is asked for (e.g. a usable clips folder was chosen).
                    loop {
                        tokio::select! {
                            call = rx.recv() => match call {
                                Some(c) => { let _ = c.reply.send(Err(CallError::NotConnected)); }
                                None => return,
                            },
                            _ = wait_true(&mut shutdown) => return,
                            _ = self.handle.restart.notified() => break,
                        }
                    }
                    attempt = 0;
                }
                SessionEnd::Crashed(msg) => {
                    if started.elapsed() >= self.backoff.stable_after {
                        attempt = 0;
                    }
                    let delay = self.backoff.delay(attempt);
                    attempt = attempt.saturating_add(1);
                    tracing::warn!(error = %msg, ?delay, "recorder stopped unexpectedly");
                    self.set_health(
                        |h| {
                            h.state = RecorderProcessState::Restarting;
                            h.crash_count += 1;
                            h.last_error = Some(msg);
                            h.pid = None;
                            h.restart_in_ms = Some(delay.as_millis() as u64);
                        },
                        true,
                    );
                    let sleep = tokio::time::sleep(delay);
                    tokio::pin!(sleep);
                    loop {
                        tokio::select! {
                            _ = &mut sleep => break,
                            _ = self.handle.restart.notified() => break,
                            _ = wait_true(&mut shutdown) => {
                                self.set_health(|h| {
                                    h.state = RecorderProcessState::Stopped;
                                    h.restart_in_ms = None;
                                }, false);
                                return;
                            }
                            call = rx.recv() => match call {
                                Some(c) => { let _ = c.reply.send(Err(CallError::NotConnected)); }
                                None => return,
                            },
                        }
                    }
                }
            }
        }
    }

    async fn session(
        &self,
        proc: RecorderProcess,
        rx: &mut mpsc::Receiver<Call>,
        shutdown: &mut watch::Receiver<bool>,
    ) -> SessionEnd {
        let RecorderProcess {
            mut child,
            mut reader,
            mut writer,
        } = proc;

        // Handshake: the first frame must be our protocol's Hello.
        let first = match tokio::time::timeout(HELLO_TIMEOUT, read_event(&mut reader)).await {
            Err(_) => return kill(child, "recorder sent no Hello within 10 s".into()).await,
            Ok(Err(e)) => return kill(child, format!("reading Hello failed: {e}")).await,
            Ok(Ok(None)) => return exit_reason(child, "recorder exited before Hello").await,
            Ok(Ok(Some(ev))) => ev,
        };
        let hello = check_hello(&first);
        // SEC-205: `Hello.pid` is self-reported; it must be the process we started.
        if let (Ok((_, pid)), Some(spawned)) = (&hello, child.as_ref().and_then(|c| c.id()))
            && *pid != spawned
        {
            return kill(
                child,
                format!("recorder Hello names process {pid} but {spawned} was started"),
            )
            .await;
        }
        match hello {
            Ok((build, pid)) => {
                tracing::info!(build, pid, "recorder connected");
                let build = build.to_owned();
                self.set_health(
                    |h| {
                        h.state = RecorderProcessState::Running;
                        h.build = Some(build);
                        h.pid = Some(pid);
                        h.restart_in_ms = None;
                    },
                    false,
                );
            }
            Err(e) => {
                if let Some(c) = child.as_mut() {
                    let _ = c.kill().await;
                }
                return SessionEnd::Fatal(format!("{e}. Reinstall CSL Capture."));
            }
        }

        // Reads happen on their own task: `read_exact` is not cancellation safe in `select!`.
        let (ev_tx, mut ev_rx) = mpsc::channel::<Result<RecorderEvent, String>>(256);
        let reader_task = tokio::spawn(async move {
            loop {
                match read_event(&mut reader).await {
                    Ok(Some(ev)) => {
                        if ev_tx.send(Ok(ev)).await.is_err() {
                            return;
                        }
                    }
                    Ok(None) => return,
                    Err(e) => {
                        let _ = ev_tx.send(Err(e.to_string())).await;
                        return;
                    }
                }
            }
        });

        // Start-up sequence (Configure before StartBuffer) runs as ordinary calls.
        let startup = {
            let handle = self.handle.clone();
            let observer = Arc::clone(&self.observer);
            tokio::spawn(async move {
                let (config, start) = observer.session_config();
                match handle
                    .call_unchecked(RecorderCommand::Configure { config }, CONFIGURE_TIMEOUT)
                    .await
                {
                    Err(CallError::Refused(error)) => {
                        observer.startup_refused("Configure", error);
                        return false;
                    }
                    Ok(_) => {}
                    Err(e) => {
                        tracing::warn!(error = %e, "recorder Configure failed");
                        return false;
                    }
                }
                handle.connected.store(true, Ordering::SeqCst);
                observer.connected(true);
                if start {
                    match handle
                        .call_unchecked(RecorderCommand::StartBuffer, DEFAULT_TIMEOUT)
                        .await
                    {
                        Err(CallError::Refused(error)) => {
                            observer.startup_refused("StartBuffer", error)
                        }
                        Ok(_) => {}
                        Err(e) => tracing::warn!(error = %e, "recorder StartBuffer failed"),
                    }
                }
                true
            })
        };

        let mut pending: HashMap<u64, Reply> = HashMap::new();
        // The recorder pushes Status only when its state changes; poll it so buffer length,
        // fps and audio meters stay current in the UI and tray.
        let mut status_poll = tokio::time::interval(STATUS_POLL);
        status_poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let end = loop {
            tokio::select! {
                _ = status_poll.tick(), if self.handle.is_connected() => {
                    let req = RecorderRequest {
                        request_id: self.next_id.fetch_add(1, Ordering::Relaxed),
                        command: RecorderCommand::GetStatus,
                    };
                    if let Err(e) = write_request(&mut writer, &req).await {
                        break SessionEnd::Crashed(format!("writing to the recorder failed: {e}"));
                    }
                }
                ev = ev_rx.recv() => match ev {
                    Some(Ok(ev)) => self.dispatch(ev, &mut pending),
                    Some(Err(e)) => break SessionEnd::Crashed(format!("recorder protocol error: {e}")),
                    None => break SessionEnd::Crashed(String::new()),
                },
                call = rx.recv() => {
                    let Some(call) = call else { break SessionEnd::Shutdown };
                    let id = self.next_id.fetch_add(1, Ordering::Relaxed);
                    let req = RecorderRequest { request_id: id, command: call.command };
                    pending.retain(|_, r| !r.is_closed());
                    pending.insert(id, call.reply);
                    if let Err(e) = write_request(&mut writer, &req).await {
                        break SessionEnd::Crashed(format!("writing to the recorder failed: {e}"));
                    }
                }
                _ = wait_true(shutdown) => {
                    graceful_exit(&mut writer, &mut child, self.next_id.fetch_add(1, Ordering::Relaxed)).await;
                    break SessionEnd::Shutdown;
                }
                _ = self.handle.restart.notified() => {
                    graceful_exit(&mut writer, &mut child, self.next_id.fetch_add(1, Ordering::Relaxed)).await;
                    break SessionEnd::Restart;
                }
            }
        };
        startup.abort();
        reader_task.abort();
        for (_, r) in pending.drain() {
            let _ = r.send(Err(CallError::Closed));
        }
        match end {
            SessionEnd::Crashed(msg) if msg.is_empty() => {
                exit_reason(child, "recorder closed the connection").await
            }
            SessionEnd::Crashed(msg) => kill(child, msg).await,
            other => other,
        }
    }

    fn dispatch(&self, ev: RecorderEvent, pending: &mut HashMap<u64, Reply>) {
        let reply_to = match &ev {
            RecorderEvent::Ack { request_id }
            | RecorderEvent::Nack { request_id, .. }
            | RecorderEvent::Pong { request_id }
            | RecorderEvent::Clock { request_id, .. }
            | RecorderEvent::Status {
                request_id: Some(request_id),
                ..
            } => Some(*request_id),
            _ => None,
        };
        match &ev {
            RecorderEvent::Status { status, .. } => self.observer.status(status.clone()),
            RecorderEvent::ClipSaved {
                clip_id,
                path,
                start_us,
                end_us,
                duration_ms,
                size_bytes,
                video,
                audio_tracks,
            } => self.observer.clip_saved(ClipSavedEvent {
                clip_id: *clip_id,
                path: path.clone(),
                start_us: *start_us,
                end_us: *end_us,
                duration_ms: *duration_ms,
                size_bytes: *size_bytes,
                video: video.clone(),
                audio_tracks: audio_tracks.clone(),
            }),
            RecorderEvent::ClipFailed { clip_id, error } => {
                self.observer.clip_failed(*clip_id, error.clone())
            }
            RecorderEvent::Error { error } => self.observer.recorder_error(error.clone()),
            RecorderEvent::Hello { .. } => tracing::warn!("ignoring a second recorder Hello"),
            _ => {}
        }
        if let Some(id) = reply_to
            && let Some(r) = pending.remove(&id)
        {
            let _ = r.send(match ev {
                RecorderEvent::Nack { error, .. } => Err(CallError::Refused(error)),
                other => Ok(other),
            });
        }
    }
}

async fn wait_true(rx: &mut watch::Receiver<bool>) {
    if rx.wait_for(|v| *v).await.is_err() {
        std::future::pending::<()>().await;
    }
}

/// Ask for `Shutdown`, give the recorder 3 s to flush and exit, then kill it.
async fn graceful_exit(
    writer: &mut BoxWrite,
    child: &mut Option<tokio::process::Child>,
    request_id: u64,
) {
    let _ = write_request(
        writer,
        &RecorderRequest {
            request_id,
            command: RecorderCommand::Shutdown,
        },
    )
    .await;
    if let Some(c) = child.as_mut() {
        match tokio::time::timeout(Duration::from_secs(3), c.wait()).await {
            Ok(Ok(status)) => tracing::info!(%status, "recorder exited"),
            _ => {
                tracing::warn!("recorder did not exit after Shutdown; killing it");
                let _ = c.kill().await;
            }
        }
    }
}

async fn kill(child: Option<tokio::process::Child>, msg: String) -> SessionEnd {
    if let Some(mut c) = child {
        let _ = c.kill().await;
    }
    SessionEnd::Crashed(msg)
}

/// Describe how the process ended (exit code), killing it if it is somehow still alive.
async fn exit_reason(child: Option<tokio::process::Child>, what: &str) -> SessionEnd {
    let Some(mut c) = child else {
        return SessionEnd::Crashed(what.to_owned());
    };
    match tokio::time::timeout(Duration::from_secs(2), c.wait()).await {
        Ok(Ok(status)) => classify_exit(status.code(), what),
        _ => {
            let _ = c.kill().await;
            SessionEnd::Crashed(what.to_owned())
        }
    }
}

/// Restart policy from the recorder's exit code (`csl_capture::crash`, F-13c): restart with
/// backoff after a failure, panic (exit 3, crash report written), native crash (`0xC…`) or a
/// kill; do not restart after a clean exit or a usage error (exit 2: a packaging bug that a
/// restart of the same binary cannot fix).
pub(crate) fn classify_exit(code: Option<i32>, what: &str) -> SessionEnd {
    use csl_capture::crash::ExitKind;
    let kind = csl_capture::crash::classify_exit(code);
    let detail = match (kind, code) {
        (ExitKind::Panic, _) => "the recorder crashed; a crash report was saved".to_owned(),
        (ExitKind::NativeCrash(c), _) => format!("the recorder crashed (0x{c:08X})"),
        (ExitKind::Usage, _) => "the recorder rejected its command line".to_owned(),
        (_, Some(c)) => format!("exit code {c}"),
        (_, None) => "killed".to_owned(),
    };
    let msg = format!("{what} ({detail})");
    if kind.should_restart() {
        SessionEnd::Crashed(msg)
    } else {
        SessionEnd::Fatal(msg)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recorder::launcher::{BoxRead, LaunchError};
    use csl_contracts::recorder::{IPC_PROTOCOL_VERSION, RecorderErrorCode};
    use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};

    /// In-memory recorder: answers like the real one, can be told to crash.
    struct FakeLauncher {
        protocol: u32,
        launches: AtomicU64,
        /// Crash (close the stream) after this many requests in the first session.
        crash_after: Option<usize>,
    }

    async fn send_ev(w: &mut DuplexStream, ev: &RecorderEvent) {
        let body = serde_json::to_vec(ev).unwrap();
        let mut f = (body.len() as u32).to_le_bytes().to_vec();
        f.extend_from_slice(&body);
        w.write_all(&f).await.unwrap();
    }

    async fn read_req(r: &mut DuplexStream) -> Option<RecorderRequest> {
        let mut len = [0u8; 4];
        r.read_exact(&mut len).await.ok()?;
        let mut b = vec![0u8; u32::from_le_bytes(len) as usize];
        r.read_exact(&mut b).await.ok()?;
        serde_json::from_slice(&b).ok()
    }

    #[async_trait::async_trait]
    impl Launcher for FakeLauncher {
        async fn launch(&self) -> Result<RecorderProcess, LaunchError> {
            let n = self.launches.fetch_add(1, Ordering::SeqCst);
            let (ours, mut theirs) = tokio::io::duplex(1 << 16);
            let protocol = self.protocol;
            let crash_after = if n == 0 { self.crash_after } else { None };
            tokio::spawn(async move {
                send_ev(
                    &mut theirs,
                    &RecorderEvent::Hello {
                        protocol,
                        build: "fake/1".into(),
                        pid: 100 + n as u32,
                    },
                )
                .await;
                let mut handled = 0usize;
                while let Some(req) = read_req(&mut theirs).await {
                    if crash_after == Some(handled) {
                        return; // drop the stream: looks like a crash
                    }
                    handled += 1;
                    let id = req.request_id;
                    let ev = match req.command {
                        RecorderCommand::StartBuffer => RecorderEvent::Nack {
                            request_id: id,
                            error: RecorderError {
                                code: RecorderErrorCode::EncoderUnavailable,
                                message: "no encoder".into(),
                                recoverable: false,
                            },
                        },
                        RecorderCommand::GetClock => RecorderEvent::Clock {
                            request_id: id,
                            unix_ms: 1_000,
                            capture_us: 5_000,
                        },
                        _ => RecorderEvent::Ack { request_id: id },
                    };
                    send_ev(&mut theirs, &ev).await;
                }
            });
            let (r, w) = tokio::io::split(ours);
            Ok(RecorderProcess {
                child: None,
                reader: Box::pin(r) as BoxRead,
                writer: Box::pin(w) as BoxWrite,
            })
        }
    }

    #[derive(Default)]
    struct Obs {
        log: Mutex<Vec<String>>,
    }
    impl Obs {
        fn has(&self, s: &str) -> bool {
            self.log.lock().unwrap().iter().any(|l| l.contains(s))
        }
    }
    impl RecorderObserver for Obs {
        fn session_config(&self) -> (RecorderConfig, bool) {
            (
                RecorderConfig {
                    video: Default::default(),
                    audio: Default::default(),
                    replay: Default::default(),
                },
                true,
            )
        }
        fn connected(&self, c: bool) {
            self.log.lock().unwrap().push(format!("connected={c}"));
        }
        fn status(&self, _: RecorderStatus) {}
        fn clip_saved(&self, _: ClipSavedEvent) {}
        fn clip_failed(&self, _: ClipId, _: RecorderError) {}
        fn recorder_error(&self, _: RecorderError) {}
        fn startup_refused(&self, cmd: &'static str, e: RecorderError) {
            self.log
                .lock()
                .unwrap()
                .push(format!("refused {cmd} {:?}", e.code));
        }
        fn health(&self, h: RecorderHealth, crashed: bool) {
            self.log.lock().unwrap().push(format!(
                "health {:?} crashes={} crashed={crashed}",
                h.state, h.crash_count
            ));
        }
    }

    fn fast() -> Backoff {
        Backoff {
            base: Duration::from_millis(20),
            max: Duration::from_millis(80),
            stable_after: Duration::from_secs(60),
        }
    }

    async fn until(f: impl Fn() -> bool) {
        for _ in 0..200 {
            if f() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("condition not reached");
    }

    #[test]
    fn backoff_doubles_and_caps() {
        let b = Backoff::default();
        assert_eq!(b.delay(0), Duration::from_secs(1));
        assert_eq!(b.delay(3), Duration::from_secs(8));
        assert_eq!(b.delay(10), Duration::from_secs(60));
        assert_eq!(b.delay(u32::MAX), Duration::from_secs(60));
    }

    #[tokio::test]
    async fn configures_starts_and_reports_refusals() {
        let obs = Arc::new(Obs::default());
        let launcher = Arc::new(FakeLauncher {
            protocol: IPC_PROTOCOL_VERSION,
            launches: AtomicU64::new(0),
            crash_after: None,
        });
        let h = spawn(launcher, obs.clone(), fast());
        until(|| obs.has("refused StartBuffer EncoderUnavailable")).await;
        assert!(h.is_connected());
        assert_eq!(h.clock().await.unwrap(), (1_000, 5_000));
        let err = h.command(RecorderCommand::StartBuffer).await.unwrap_err();
        assert!(
            matches!(err, CallError::Refused(e) if e.code == RecorderErrorCode::EncoderUnavailable)
        );
        assert_eq!(h.health().build.as_deref(), Some("fake/1"));
        h.shutdown().await;
        assert!(!h.is_connected());
        assert!(matches!(
            h.call(RecorderCommand::Ping, DEFAULT_TIMEOUT).await,
            Err(CallError::NotConnected)
        ));
    }

    #[test]
    fn exit_codes_follow_the_crash_policy() {
        let restart = |code| matches!(classify_exit(code, "x"), SessionEnd::Crashed(_));
        assert!(restart(Some(1)));
        assert!(restart(Some(3)));
        assert!(restart(Some(0xC000_0005_u32 as i32)));
        assert!(restart(None));
        assert!(!restart(Some(0)));
        assert!(!restart(Some(2)));
        assert_eq!(
            classify_exit(Some(0xC000_0005_u32 as i32), "recorder exited"),
            SessionEnd::Crashed("recorder exited (the recorder crashed (0xC0000005))".into())
        );
    }

    #[tokio::test]
    async fn restarts_after_a_crash_and_counts_it() {
        let obs = Arc::new(Obs::default());
        let launcher = Arc::new(FakeLauncher {
            protocol: IPC_PROTOCOL_VERSION,
            launches: AtomicU64::new(0),
            crash_after: Some(1), // dies on StartBuffer, right after Configure
        });
        let h = spawn(launcher.clone(), obs.clone(), fast());
        until(|| obs.has("crashes=1 crashed=true")).await;
        until(|| launcher.launches.load(Ordering::SeqCst) >= 2 && h.is_connected()).await;
        assert_eq!(h.health().crash_count, 1);
        assert_eq!(h.health().state, RecorderProcessState::Running);
        assert_eq!(h.health().pid, Some(101));
        h.shutdown().await;
    }

    /// SEC-206: a clips-folder change relaunches the recorder at once, without counting a crash.
    #[tokio::test]
    async fn restart_relaunches_without_counting_a_crash() {
        let obs = Arc::new(Obs::default());
        let launcher = Arc::new(FakeLauncher {
            protocol: IPC_PROTOCOL_VERSION,
            launches: AtomicU64::new(0),
            crash_after: None,
        });
        let h = spawn(launcher.clone(), obs.clone(), fast());
        until(|| h.is_connected()).await;
        h.restart();
        until(|| launcher.launches.load(Ordering::SeqCst) >= 2 && h.is_connected()).await;
        assert_eq!(h.health().crash_count, 0);
        assert_eq!(h.health().pid, Some(101));
        h.shutdown().await;
    }

    #[tokio::test]
    async fn protocol_mismatch_is_fatal_and_not_retried() {
        let obs = Arc::new(Obs::default());
        let launcher = Arc::new(FakeLauncher {
            protocol: IPC_PROTOCOL_VERSION + 1,
            launches: AtomicU64::new(0),
            crash_after: None,
        });
        let h = spawn(launcher.clone(), obs.clone(), fast());
        until(|| h.health().state == RecorderProcessState::Stopped).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(launcher.launches.load(Ordering::SeqCst), 1);
        assert!(h.health().last_error.unwrap().contains("IPC protocol"));
        assert!(!h.is_connected());
        // An explicit restart (e.g. a new clips folder) tries once more.
        h.restart();
        until(|| launcher.launches.load(Ordering::SeqCst) == 2).await;
        h.shutdown().await;
    }
}
