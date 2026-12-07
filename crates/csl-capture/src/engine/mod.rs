//! The recorder engine: a platform-independent state machine that turns
//! [`RecorderRequest`]s into [`RecorderEvent`]s and owns the replay buffer.
//!
//! Threads:
//! * **engine** (this module, normal priority): handles commands and capture reports, emits
//!   events. Never blocks on I/O.
//! * **capture** ([`capture`], above normal): source → pacer → encoder → ring buffer.
//! * **audio** (owned by the [`AudioFeed`]): pushes AAC frames into the ring buffer.
//! * **saver** ([`saver`], background priority): waits for the range, snapshots, muxes.
//!
//! Every request is answered exactly once with `Ack`, `Nack`, `Pong`, `Status` or `Clock`
//! carrying its `request_id`; `SaveClip` is acknowledged when queued and completes later
//! with `ClipSaved`/`ClipFailed`. Unsolicited `Status` (with `request_id: None`) is emitted
//! on every state change and `Error` for runtime failures.

pub mod backend;
mod capture;
pub mod output;
mod saver;

pub use backend::{
    CaptureEvent, CaptureInfo, CaptureSource, CapturedFrame, MediaBackend, PipelineError,
    UnsupportedBackend, VideoEncoder,
};

use crate::audio::{AudioFeed, AudioSink, AudioTrackConfig, track_id_for_role};
use crate::buffer::{BufferLimits, SharedReplayBuffer};
use crate::clock;
use crate::latency::LatencyWindow;
use crate::pacer::{MAX_FPS, MIN_FPS};
use capture::{CaptureParams, CaptureReport};
use csl_contracts::clip::VideoCodec;
use csl_contracts::recorder::{AudioSourceStatus, GameAudioMode};
use csl_contracts::recorder::{
    RecorderCommand, RecorderConfig, RecorderError, RecorderErrorCode, RecorderEvent,
    RecorderRequest, RecorderState, RecorderStatus, SaveClipRequest,
};
use csl_contracts::settings::{ReplaySettings, Resolution};
use csl_contracts::time::CaptureMicros;
use output::OutputPolicy;
use saver::{SaveJob, Saver};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// How long `StartBuffer` waits for the capture thread's first report.
const START_TIMEOUT: Duration = Duration::from_secs(15);
/// Audio feed poll period (errors, meters for `RecorderStatus.audio`): ~4 Hz.
const AUDIO_POLL: Duration = Duration::from_millis(250);

/// Input of the engine thread.
#[derive(Debug)]
pub(crate) enum EngineInput {
    Request(RecorderRequest),
    /// The host went away without `Shutdown`: stop everything and exit.
    Terminate,
    /// Report from a capture thread.
    Capture {
        generation: u64,
        report: CaptureReport,
    },
}

/// Counters shared with the capture thread.
#[derive(Debug, Default)]
pub(crate) struct LiveStats {
    frames_encoded: AtomicU64,
    frames_dropped: AtomicU64,
    /// Exponentially weighted moving average, µs.
    latency_ewma_us: AtomicU64,
    /// P-H4: the same samples, as a rolling 10 s histogram (lock-free, no allocation).
    latency_window: LatencyWindow,
    width: AtomicU32,
    height: AtomicU32,
    info: Mutex<(Option<String>, Option<String>)>,
}

impl LiveStats {
    pub(crate) fn frame_encoded(&self) {
        self.frames_encoded.fetch_add(1, Ordering::Relaxed);
    }
    pub(crate) fn frame_dropped(&self) {
        self.frames_dropped_add(1);
    }
    pub(crate) fn frames_dropped_add(&self, n: u64) {
        self.frames_dropped.fetch_add(n, Ordering::Relaxed);
    }
    /// One frame's encode latency `us`, measured (packet out) at capture-clock time `now_us`.
    /// Capture thread, once per encoded frame: no allocation, no lock.
    pub(crate) fn record_latency(&self, us: u64, now_us: CaptureMicros) {
        // EWMA with alpha = 1/16; single writer (capture thread), so load+store is fine.
        let old = self.latency_ewma_us.load(Ordering::Relaxed);
        let new = if old == 0 {
            us
        } else {
            old - old / 16 + us / 16
        };
        self.latency_ewma_us.store(new, Ordering::Relaxed);
        self.latency_window.record(us, now_us);
    }
    pub(crate) fn set_running(
        &self,
        w: u32,
        h: u32,
        encoder: String,
        target_process: Option<String>,
    ) {
        self.width.store(w, Ordering::Relaxed);
        self.height.store(h, Ordering::Relaxed);
        let mut info = self.info.lock().unwrap_or_else(|e| e.into_inner());
        *info = (Some(encoder), target_process);
    }
    fn info(&self) -> (Option<String>, Option<String>) {
        self.info.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

struct CaptureHandle {
    stop: Arc<AtomicBool>,
    join: JoinHandle<()>,
}

/// What the host loop should do after a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flow {
    Continue,
    Exit,
}

/// The recorder state machine, run on its own thread by [`spawn_engine`].
pub(crate) struct Engine<B: MediaBackend> {
    backend: Arc<B>,
    events: Sender<RecorderEvent>,
    inputs_tx: Sender<EngineInput>,
    config: Option<RecorderConfig>,
    state: RecorderState,
    ring: SharedReplayBuffer,
    stats: Arc<LiveStats>,
    capture: Option<CaptureHandle>,
    generation: u64,
    /// True while a capture thread is supposed to produce video.
    buffering: Arc<AtomicBool>,
    audio: Option<Box<dyn AudioFeed>>,
    audio_tracks: Vec<AudioTrackConfig>,
    /// Latest meters from the audio feed (refreshed every [`AUDIO_POLL`]).
    audio_status: Vec<AudioSourceStatus>,
    /// How game audio is captured (SEC-301), from the same poll.
    game_audio_mode: Option<GameAudioMode>,
    last_audio_poll: Instant,
    saver: Saver,
    /// Where `SaveClip` may write (SEC-206).
    output: OutputPolicy,
    fps_window: (Instant, u64),
    fps_actual: f32,
}

fn error(code: RecorderErrorCode, message: impl Into<String>) -> RecorderError {
    RecorderError {
        code,
        message: message.into(),
        recoverable: false,
    }
}

/// Validate a configuration before applying it.
pub fn validate_config(c: &RecorderConfig) -> Result<(), RecorderError> {
    let invalid = |m: String| Err(error(RecorderErrorCode::InvalidRequest, m));
    let v = &c.video;
    if !(MIN_FPS..=MAX_FPS).contains(&v.fps) {
        return invalid(format!("fps {} outside {MIN_FPS}..={MAX_FPS}", v.fps));
    }
    if !(100..=10_000).contains(&v.keyframe_interval_ms) {
        return invalid(format!(
            "keyframe_interval_ms {} outside 100..=10000",
            v.keyframe_interval_ms
        ));
    }
    if let Resolution::Fit { width, height } = v.resolution
        && (width < 16 || height < 16 || width > 7680 || height > 4320)
    {
        return invalid(format!(
            "resolution {width}x{height} outside 16x16..=7680x4320"
        ));
    }
    if v.codec == VideoCodec::Av1 {
        return Err(error(
            RecorderErrorCode::EncoderUnavailable,
            "AV1 recording is not supported yet (muxer: avc1/hvc1 only)",
        ));
    }
    let r: &ReplaySettings = &c.replay;
    if !(5..=3_600).contains(&r.buffer_seconds) {
        return invalid(format!(
            "buffer_seconds {} outside 5..=3600",
            r.buffer_seconds
        ));
    }
    if !(32..=32_768).contains(&r.max_memory_mb) {
        return invalid(format!(
            "max_memory_mb {} outside 32..=32768",
            r.max_memory_mb
        ));
    }
    Ok(())
}

impl<B: MediaBackend> Engine<B> {
    /// `inputs_tx` must be the sender of the channel whose receiver drives this engine
    /// (capture threads report through it).
    pub(crate) fn new(
        backend: B,
        events: Sender<RecorderEvent>,
        inputs_tx: Sender<EngineInput>,
        output: OutputPolicy,
    ) -> Self {
        let limits = BufferLimits::from_settings(&ReplaySettings::default());
        Self {
            backend: Arc::new(backend),
            saver: Saver::spawn(events.clone()),
            output,
            events,
            inputs_tx,
            config: None,
            state: RecorderState::Idle,
            ring: SharedReplayBuffer::new(limits),
            stats: Arc::new(LiveStats::default()),
            capture: None,
            generation: 0,
            buffering: Arc::new(AtomicBool::new(false)),
            audio: None,
            audio_tracks: Vec::new(),
            audio_status: Vec::new(),
            game_audio_mode: None,
            last_audio_poll: Instant::now(),
            fps_window: (Instant::now(), 0),
            fps_actual: 0.0,
        }
    }

    fn emit(&self, ev: RecorderEvent) {
        let _ = self.events.send(ev);
    }

    fn set_state(&mut self, state: RecorderState) {
        if self.state != state {
            self.state = state;
            self.emit(RecorderEvent::Status {
                request_id: None,
                status: self.status(),
            });
        }
    }

    /// Current status snapshot.
    pub(crate) fn status(&self) -> RecorderStatus {
        let b = self.ring.stats();
        let (encoder, target_process) = self.stats.info();
        let running = matches!(self.state, RecorderState::Buffering);
        RecorderStatus {
            state: self.state,
            encoder,
            capture_width: self.stats.width.load(Ordering::Relaxed),
            capture_height: self.stats.height.load(Ordering::Relaxed),
            fps_actual: if running { self.fps_actual } else { 0.0 },
            frames_dropped: self.stats.frames_dropped.load(Ordering::Relaxed),
            buffered_ms: (b.duration_us() / 1_000) as u64,
            buffered_bytes: b.bytes,
            encode_latency_us: self.stats.latency_ewma_us.load(Ordering::Relaxed),
            encode_latency_histogram: self.stats.latency_window.snapshot(clock::now_us()),
            target_process,
            audio: self.audio_status.clone(),
            game_audio_mode: self.game_audio_mode,
        }
    }

    /// Periodic housekeeping (fps measurement, audio feed poll). Called by [`Engine::run`]
    /// after every input and at least every 250 ms.
    pub(crate) fn tick(&mut self) {
        let (t0, n0) = self.fps_window;
        let elapsed = t0.elapsed();
        if elapsed >= Duration::from_millis(1_000) {
            let n = self.stats.frames_encoded.load(Ordering::Relaxed);
            self.fps_actual = ((n - n0) as f64 / elapsed.as_secs_f64()) as f32;
            self.fps_window = (Instant::now(), n);
        }
        if self.last_audio_poll.elapsed() >= AUDIO_POLL {
            self.last_audio_poll = Instant::now();
            self.poll_audio();
        }
    }

    /// Forward audio errors (video keeps running) and refresh the audio meters.
    fn poll_audio(&mut self) {
        let Some(feed) = self.audio.as_mut() else {
            return;
        };
        let report = feed.poll();
        self.audio_status = report.sources;
        if report.game_audio_mode != self.game_audio_mode {
            self.game_audio_mode = report.game_audio_mode;
            if self.game_audio_mode == Some(GameAudioMode::SystemLoopback) {
                tracing::warn!(
                    "game audio is captured from the whole output device (opted-in fallback): Game and Mix tracks are labelled as possibly containing voice"
                );
            }
            // Pushed at once so the desktop can warn while the fallback is active (SEC-301).
            self.emit(RecorderEvent::Status {
                request_id: None,
                status: self.status(),
            });
        }
        for mut error in report.errors {
            // Audio problems never stop video; the feed retries on its own.
            error.recoverable = true;
            tracing::warn!(code = ?error.code, message = %error.message, "audio error");
            self.emit(RecorderEvent::Error { error });
        }
    }

    /// Process one input. Returns [`Flow::Exit`] after `Shutdown`.
    pub(crate) fn handle_input(&mut self, input: EngineInput) -> Flow {
        match input {
            EngineInput::Request(req) => self.handle_request(req),
            EngineInput::Terminate => {
                self.shutdown();
                Flow::Exit
            }
            EngineInput::Capture { generation, report } => {
                self.handle_capture_report(generation, report);
                Flow::Continue
            }
        }
    }

    /// Run until `Shutdown` or until all senders are dropped.
    pub(crate) fn run(mut self, inputs: Receiver<EngineInput>) {
        loop {
            match inputs.recv_timeout(Duration::from_millis(250)) {
                Ok(input) => {
                    if self.handle_input(input) == Flow::Exit {
                        break;
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    self.shutdown();
                    break;
                }
            }
            self.tick();
        }
    }

    fn handle_capture_report(&mut self, generation: u64, report: CaptureReport) {
        if generation != self.generation || self.capture.is_none() {
            return; // stale report from a stopped capture thread
        }
        match report {
            CaptureReport::Running { .. } => self.set_state(RecorderState::Buffering),
            CaptureReport::WaitingForTarget(m) => {
                tracing::info!(reason = %m, "waiting for capture target");
                self.set_state(RecorderState::WaitingForTarget);
            }
            CaptureReport::Error(e) => self.emit(RecorderEvent::Error { error: e }),
            CaptureReport::Exited { fatal } => {
                if let Some(e) = fatal {
                    self.stop_pipeline();
                    self.emit(RecorderEvent::Error { error: e });
                    self.set_state(RecorderState::Error);
                }
            }
        }
    }

    fn handle_request(&mut self, req: RecorderRequest) -> Flow {
        let id = req.request_id;
        let reply = match req.command {
            RecorderCommand::Ping => Ok(RecorderEvent::Pong { request_id: id }),
            RecorderCommand::GetStatus => Ok(RecorderEvent::Status {
                request_id: Some(id),
                status: self.status(),
            }),
            RecorderCommand::GetClock => {
                let (unix_ms, capture_us) = clock::sample_clock_pair();
                Ok(RecorderEvent::Clock {
                    request_id: id,
                    unix_ms,
                    capture_us,
                })
            }
            RecorderCommand::Configure { config } => self.configure(config).map(|()| ack(id)),
            RecorderCommand::StartBuffer => self.start_buffer().map(|()| ack(id)),
            RecorderCommand::StopBuffer => {
                self.stop_pipeline();
                self.set_state(RecorderState::Idle);
                Ok(ack(id))
            }
            RecorderCommand::SaveClip { request } => self.save_clip(request).map(|()| ack(id)),
            RecorderCommand::Shutdown => {
                self.shutdown();
                self.emit(ack(id));
                return Flow::Exit;
            }
        };
        self.emit(reply.unwrap_or_else(|error| RecorderEvent::Nack {
            request_id: id,
            error,
        }));
        Flow::Continue
    }

    /// Apply a configuration. While buffering: buffer limits apply at once; audio-only
    /// changes are applied live (volumes, `include_voice_in_mix`) or by restarting just the
    /// audio feed, so video is never interrupted for them; any video change (or disabling the
    /// replay buffer) restarts the whole pipeline.
    fn configure(&mut self, config: RecorderConfig) -> Result<(), RecorderError> {
        validate_config(&config)?;
        self.ring
            .set_limits(BufferLimits::from_settings(&config.replay));
        let old = self.config.replace(config.clone());
        let Some(old) = old.filter(|_| self.capture.is_some()) else {
            return Ok(());
        };
        if old == config {
            return Ok(());
        }
        if old.video == config.video && old.replay.enabled == config.replay.enabled {
            if old.audio != config.audio {
                self.reconfigure_audio(&config);
            }
            return Ok(());
        }
        self.stop_pipeline();
        self.start_buffer()
    }

    fn reconfigure_audio(&mut self, config: &RecorderConfig) {
        if let Some(feed) = self.audio.as_mut()
            && feed.update(&config.audio)
        {
            tracing::info!("audio settings applied live");
            return;
        }
        tracing::info!("restarting the audio feed for new settings");
        self.stop_audio();
        self.start_audio(config);
    }

    fn start_buffer(&mut self) -> Result<(), RecorderError> {
        if self.capture.is_some() {
            return Ok(());
        }
        let config = self.config.clone().ok_or_else(|| {
            error(
                RecorderErrorCode::InvalidRequest,
                "Configure must be sent before StartBuffer",
            )
        })?;
        if !config.replay.enabled {
            return Err(error(
                RecorderErrorCode::InvalidRequest,
                "replay buffer is disabled in settings",
            ));
        }
        // P-H4: the latency window starts empty with every buffering run (no writer yet).
        self.stats.latency_window.reset();
        // Start the capture thread and wait for its first report.
        self.generation += 1;
        let stop = Arc::new(AtomicBool::new(false));
        let (first_tx, first_rx) = mpsc::channel::<EngineInput>();
        let params = CaptureParams {
            settings: config.video.clone(),
            ring: self.ring.clone(),
            stats: self.stats.clone(),
            stop: stop.clone(),
            reports: first_tx,
            generation: self.generation,
        };
        let backend = self.backend.clone();
        let join = std::thread::Builder::new()
            .name("csl-capture".into())
            .spawn(move || capture::run_capture_thread(backend, params))
            .map_err(|e| error(RecorderErrorCode::Internal, format!("spawn capture: {e}")))?;
        let first = first_rx.recv_timeout(START_TIMEOUT);
        // Forward everything after the first report to the engine's own queue.
        let forward = self.inputs_tx.clone();
        std::thread::Builder::new()
            .name("csl-capture-reports".into())
            .spawn(move || {
                for input in first_rx {
                    if forward.send(input).is_err() {
                        break;
                    }
                }
            })
            .map_err(|e| error(RecorderErrorCode::Internal, format!("spawn forwarder: {e}")))?;
        self.capture = Some(CaptureHandle { stop, join });
        self.buffering.store(true, Ordering::Release);
        match first {
            Ok(EngineInput::Capture {
                report: CaptureReport::Exited { fatal },
                ..
            }) => {
                self.stop_pipeline();
                let e = fatal
                    .unwrap_or_else(|| error(RecorderErrorCode::Internal, "capture thread exited"));
                self.set_state(RecorderState::Error);
                return Err(e);
            }
            Ok(EngineInput::Capture { generation, report }) => {
                self.handle_capture_report(generation, report)
            }
            Ok(EngineInput::Request(_) | EngineInput::Terminate) => {}
            Err(_) => {
                // Still initialising (e.g. a slow driver); the report will arrive later.
                tracing::warn!("capture thread did not report within {START_TIMEOUT:?}");
            }
        }
        self.start_audio(&config);
        Ok(())
    }

    fn start_audio(&mut self, config: &RecorderConfig) {
        let a = &config.audio;
        if !(a.game.enabled || a.voice.enabled || a.microphone.enabled) {
            return;
        }
        let Some(mut feed) = self.backend.open_audio(&config.video) else {
            tracing::info!("no audio backend available; recording video only");
            return;
        };
        // A new feed starts a new audio timeline: drop older audio so every buffered track
        // stays one continuous run of access units (the muxer relies on it).
        self.ring.lock().clear_audio();
        match feed.start(a, AudioSink::new(self.ring.clone())) {
            Ok(tracks) => {
                let mut ring = self.ring.lock();
                for t in &tracks {
                    ring.set_audio_config(track_id_for_role(t.role), t.clone());
                }
                drop(ring);
                self.audio_tracks = tracks;
                self.audio = Some(feed);
                self.last_audio_poll = Instant::now();
            }
            Err(mut e) => {
                // Audio problems never prevent video recording.
                e.recoverable = true;
                self.emit(RecorderEvent::Error { error: e });
            }
        }
    }

    fn stop_audio(&mut self) {
        if let Some(mut feed) = self.audio.take() {
            feed.stop();
        }
        self.audio_status.clear();
        self.game_audio_mode = None;
    }

    fn stop_pipeline(&mut self) {
        self.buffering.store(false, Ordering::Release);
        self.stop_audio();
        if let Some(c) = self.capture.take() {
            c.stop.store(true, Ordering::Release);
            if c.join.join().is_err() {
                tracing::error!("capture thread panicked");
            }
        }
        // Reports of the stopped thread are ignored from now on.
        self.generation += 1;
    }

    fn save_clip(&mut self, request: SaveClipRequest) -> Result<(), RecorderError> {
        // SEC-206 / SEC-011: the path is untrusted (see `output`).
        if let Err(e) = self.output.check(&request.output_path) {
            tracing::warn!(path = %request.output_path, error = %e, "SaveClip path refused");
            return Err(error(
                RecorderErrorCode::InvalidRequest,
                format!("{e}: {}", request.output_path),
            ));
        }
        if let Err(e) = request.validate() {
            return Err(error(RecorderErrorCode::InvalidRequest, e.to_string()));
        }
        let buffering = self.buffering.load(Ordering::Acquire);
        let stats = self.ring.stats();
        if !buffering && stats.video_packets == 0 {
            return Err(error(
                RecorderErrorCode::NotBuffering,
                "the replay buffer is empty and not running",
            ));
        }
        let max_ahead_us = self
            .config
            .as_ref()
            .map_or(120, |c| i64::from(c.replay.buffer_seconds))
            * 1_000_000;
        if request.end_us > clock::now_us() + max_ahead_us {
            return Err(error(
                RecorderErrorCode::InvalidRequest,
                "end_us is further in the future than the replay buffer length",
            ));
        }
        let fps = self.config.as_ref().map_or(0, |c| c.video.fps);
        let job = SaveJob {
            request,
            ring: self.ring.clone(),
            fps,
            encoder: self.stats.info().0,
            buffering: self.buffering.clone(),
        };
        self.saver
            .submit(job)
            .map_err(|_| error(RecorderErrorCode::Internal, "saver thread is not running"))
    }

    fn shutdown(&mut self) {
        self.stop_pipeline();
        self.saver.shutdown();
        self.state = RecorderState::Idle;
    }
}

fn ack(request_id: u64) -> RecorderEvent {
    RecorderEvent::Ack { request_id }
}

/// Handle to an engine running on its own thread.
pub struct EngineHandle {
    inputs: Sender<EngineInput>,
    join: Option<JoinHandle<()>>,
}

impl EngineHandle {
    /// Queue a request. Returns `false` if the engine has exited.
    pub fn send(&self, request: RecorderRequest) -> bool {
        self.inputs.send(EngineInput::Request(request)).is_ok()
    }

    /// Wait for the engine thread to finish (after `Shutdown`).
    pub fn join(mut self) {
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

impl Drop for EngineHandle {
    /// Dropping the handle without `Shutdown` stops the pipeline and the engine thread.
    fn drop(&mut self) {
        if let Some(j) = self.join.take() {
            let _ = self.inputs.send(EngineInput::Terminate);
            let _ = j.join();
        }
    }
}

/// Start an engine on a dedicated thread. Events are delivered to `events`. `SaveClip` paths
/// get the lexical/drive/no-overwrite checks only; see [`spawn_engine_with`].
pub fn spawn_engine<B: MediaBackend>(
    backend: B,
    events: Sender<RecorderEvent>,
) -> std::io::Result<EngineHandle> {
    spawn_engine_with(backend, events, OutputPolicy::without_root())
}

/// [`spawn_engine`] with an explicit output policy (e.g. a clips root, SEC-206).
pub fn spawn_engine_with<B: MediaBackend>(
    backend: B,
    events: Sender<RecorderEvent>,
    output: OutputPolicy,
) -> std::io::Result<EngineHandle> {
    let (tx, rx) = mpsc::channel();
    let inputs_tx = tx.clone();
    let join = std::thread::Builder::new()
        .name("csl-engine".into())
        .spawn(move || {
            crate::thread_role::set_current_thread_role(crate::thread_role::ThreadRole::Control);
            Engine::new(backend, events, inputs_tx, output).run(rx);
        })?;
    Ok(EngineHandle {
        inputs: tx,
        join: Some(join),
    })
}

#[cfg(test)]
mod tests;
