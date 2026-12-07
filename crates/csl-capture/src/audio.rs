//! Consumer side of the audio interface shared with the audio engine (`csl-audio`).
//!
//! `csl-audio` produces, per track, an [`AudioTrackConfig`] and a stream of
//! [`EncodedAudioFrame`]s (raw AAC-LC access units, no ADTS, timestamped on the shared capture
//! clock, see [`crate::clock`]; `pts_us` is the capture time of the first PCM sample an AU
//! decodes to, encoder priming already applied). The recorder engine talks to any audio
//! producer through the [`AudioFeed`] trait; [`CslAudioFeed`] adapts a `csl_audio::AudioEngine`
//! (WASAPI + Media Foundation on Windows, synthetic sources in tests).
//!
//! Lifecycle (driven by the engine): `Configure`/`StartBuffer` → [`AudioFeed::start`];
//! `Configure` with only live-changeable audio settings (volumes, `include_voice_in_mix`) →
//! [`AudioFeed::update`]; every ~250 ms while running → [`AudioFeed::poll`] (errors such as
//! `AudioDeviceLost` and the per-source meters for `RecorderStatus.audio`); `StopBuffer`,
//! a restart or shutdown → [`AudioFeed::stop`]. Audio failures never stop video.

use crate::buffer::{EncodedPacket, SharedReplayBuffer};
use bytes::Bytes;
use csl_audio::AudioEngine;
use csl_contracts::clip::AudioRole;
use csl_contracts::recorder::{AudioSourceStatus, GameAudioMode, RecorderError};
use csl_contracts::settings::AudioSettings;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// One encoded AAC access unit (the `csl-audio` type).
pub use csl_audio::EncodedAudioFrame;

/// Static description of one encoded audio track, incl. the encoder's priming (the
/// `csl-audio` type).
pub use csl_audio::AudioTrackConfig;

/// Replay-buffer track id of an audio role. The MP4 track order (video, Mix, Game, Voice,
/// Microphone) follows the same order.
pub fn track_id_for_role(role: AudioRole) -> u32 {
    match role {
        AudioRole::Mix => 1,
        AudioRole::Game => 2,
        AudioRole::Voice => 3,
        AudioRole::Microphone => 4,
    }
}

pub fn role_for_track_id(track: u32) -> Option<AudioRole> {
    Some(match track {
        1 => AudioRole::Mix,
        2 => AudioRole::Game,
        3 => AudioRole::Voice,
        4 => AudioRole::Microphone,
        _ => return None,
    })
}

/// Where an [`AudioFeed`] delivers frames. Cheap to clone and `Send`; pushing takes the
/// replay-buffer lock for one O(1) insertion.
#[derive(Debug, Clone)]
pub struct AudioSink {
    buffer: SharedReplayBuffer,
    rejected: Arc<AtomicU64>,
}

impl AudioSink {
    pub fn new(buffer: SharedReplayBuffer) -> Self {
        Self {
            buffer,
            rejected: Arc::new(AtomicU64::new(0)),
        }
    }

    /// Store one frame in the replay buffer. Frames that are not strictly after the previous
    /// frame of the same track are counted and discarded (they cannot be muxed).
    pub fn push(&self, frame: EncodedAudioFrame) {
        let pkt = EncodedPacket {
            track: track_id_for_role(frame.role),
            pts_us: frame.pts_us,
            dts_us: frame.pts_us,
            duration_us: frame.duration_us,
            keyframe: true,
            data: Bytes::from(frame.data),
            sources: frame.sources,
        };
        if let Err(e) = self.buffer.push(pkt) {
            let n = self.rejected.fetch_add(1, Ordering::Relaxed);
            if n.is_multiple_of(1000) {
                tracing::warn!(error = %e, rejected = n + 1, "audio frame rejected");
            }
        }
    }

    /// Number of frames rejected so far.
    pub fn rejected(&self) -> u64 {
        self.rejected.load(Ordering::Relaxed)
    }
}

/// What a running feed reports on [`AudioFeed::poll`].
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AudioFeedReport {
    /// Problems since the previous poll (e.g. `AudioDeviceLost`, recoverable: the feed keeps
    /// retrying on its own). Forwarded as `RecorderEvent::Error`.
    pub errors: Vec<RecorderError>,
    /// Meters for `RecorderStatus.audio` (Mix first, then the captured sources).
    pub sources: Vec<AudioSourceStatus>,
    /// How game audio is captured, for `RecorderStatus.game_audio_mode` (SEC-301). `None`
    /// without a Game source.
    pub game_audio_mode: Option<GameAudioMode>,
}

/// An audio producer.
///
/// `start` begins capture/encoding and returns the configuration of every track it will
/// produce, in MP4 order (Mix, then Game, Voice, Microphone for the enabled sources); frames
/// are then pushed into `sink` from the feed's own threads until `stop`.
pub trait AudioFeed: Send {
    fn start(
        &mut self,
        settings: &AudioSettings,
        sink: AudioSink,
    ) -> Result<Vec<AudioTrackConfig>, RecorderError>;

    /// Apply new settings to the running feed without restarting it. Returns `false` when the
    /// change needs a restart (different sources, tracks, devices or encoder settings) or the
    /// feed does not support live changes; the engine then restarts the feed.
    fn update(&mut self, settings: &AudioSettings) -> bool {
        let _ = settings;
        false
    }

    /// Non-blocking status poll, called about four times per second while running.
    fn poll(&mut self) -> AudioFeedReport {
        AudioFeedReport::default()
    }

    fn stop(&mut self);
}

/// Starts a configured [`AudioEngine`] (the platform backend in production, synthetic sources
/// in tests).
pub type EngineStarter = Box<dyn FnMut(&AudioSettings) -> csl_audio::Result<AudioEngine> + Send>;

/// [`AudioFeed`] on top of `csl_audio::AudioEngine`.
///
/// A dedicated pump thread blocks on the engine's frame channel and pushes every frame into
/// the replay buffer (the channel is bounded; the audio thread never blocks on us). On `stop`
/// the engine flushes its encoders, the channel disconnects and the pump exits after storing
/// the last frames.
pub struct CslAudioFeed {
    starter: EngineStarter,
    running: Option<Running>,
}

struct Running {
    engine: AudioEngine,
    settings: AudioSettings,
    pump: JoinHandle<()>,
    /// Roles of the tracks the feed produces (MP4 order), for the stop summary.
    track_roles: Vec<AudioRole>,
    started: Instant,
}

impl CslAudioFeed {
    pub fn new(starter: EngineStarter) -> Self {
        Self {
            starter,
            running: None,
        }
    }

    /// The production feed: WASAPI capture (game = process tree of `game_process`, voice =
    /// `voice_process_names`, microphone endpoint) and Media Foundation AAC.
    #[cfg(windows)]
    pub fn windows(game_process: String) -> Self {
        Self::new(Box::new(move |settings: &AudioSettings| {
            AudioEngine::start_with_options(
                settings,
                csl_audio::EngineOptions {
                    game_process: game_process.clone(),
                    ..csl_audio::EngineOptions::default()
                },
            )
        }))
    }
}

impl AudioFeed for CslAudioFeed {
    fn start(
        &mut self,
        settings: &AudioSettings,
        sink: AudioSink,
    ) -> Result<Vec<AudioTrackConfig>, RecorderError> {
        self.stop();
        let mut engine = (self.starter)(settings).map_err(|e| e.to_recorder_error())?;
        let tracks = engine.track_configs().to_vec();
        let frames = engine.take_frames();
        let pump = std::thread::Builder::new()
            .name("csl-audio-pump".into())
            .spawn(move || {
                for frame in frames {
                    sink.push(frame);
                }
            })
            .map_err(|e| RecorderError {
                code: csl_contracts::recorder::RecorderErrorCode::Internal,
                message: format!("spawn audio pump: {e}"),
                recoverable: true,
            })?;
        tracing::info!(
            tracks = ?tracks.iter().map(|t| t.role).collect::<Vec<_>>(),
            priming = ?engine.priming_samples(),
            "audio feed started"
        );
        self.running = Some(Running {
            engine,
            settings: settings.clone(),
            pump,
            track_roles: tracks.iter().map(|t| t.role).collect(),
            started: Instant::now(),
        });
        Ok(tracks)
    }

    fn update(&mut self, settings: &AudioSettings) -> bool {
        let Some(r) = self.running.as_mut() else {
            return false;
        };
        if csl_audio::requires_restart(&r.settings, settings)
            || r.engine.set_volumes(settings).is_err()
        {
            return false;
        }
        r.settings = settings.clone();
        true
    }

    fn poll(&mut self) -> AudioFeedReport {
        match &self.running {
            Some(r) => AudioFeedReport {
                errors: r.engine.take_errors(),
                sources: r.engine.source_status(),
                game_audio_mode: r.engine.game_audio_mode(),
            },
            None => AudioFeedReport::default(),
        }
    }

    fn stop(&mut self) {
        if let Some(r) = self.running.take() {
            let stats = r.engine.stop();
            let lifetime = r.started.elapsed();
            if r.pump.join().is_err() {
                tracing::error!("audio pump thread panicked");
            }
            log_stop_summary(&StopSummary::new(&stats, &r.track_roles, lifetime));
        }
    }
}

/// Figures of the "audio feed stopped" log line, taken from the engine's final
/// [`csl_audio::AudioStats`]. Counts only: no device or process names.
#[derive(Debug, Clone, PartialEq)]
struct StopSummary {
    lifetime_ms: u64,
    frames_sent: u64,
    frames_dropped: u64,
    blocks_emitted: u64,
    /// Blocks emitted with every source present (the rest went out at their deadline).
    ready_blocks: u64,
    engine_wakeups: u64,
    /// `engine_wakeups` per second of the feed's lifetime, one decimal (0 for an empty
    /// lifetime).
    wakeups_per_s: f64,
    /// Mean / max `now − block end` at the emission of the `ready_blocks`.
    emit_lateness_mean_us: i64,
    emit_lateness_max_us: i64,
    mix_limited_frames: u64,
    /// Limited frames of each role's own track (`separate_tracks`), in track order; only roles
    /// that have an own track.
    track_limited: TrackLimited,
    /// Inputs (capture sources, one per voice-app slot) of the Voice role and how many of them
    /// had a stream at stop. 0/0 without a Voice source.
    voice_inputs: usize,
    voice_inputs_attached: usize,
}

impl StopSummary {
    fn new(stats: &csl_audio::AudioStats, track_roles: &[AudioRole], lifetime: Duration) -> Self {
        let secs = lifetime.as_secs_f64();
        let wakeups_per_s = if secs > 0.0 {
            (stats.engine_wakeups as f64 / secs * 10.0).round() / 10.0
        } else {
            0.0
        };
        let track_limited = TrackLimited(
            track_roles
                .iter()
                .filter(|&&role| role != AudioRole::Mix)
                .filter_map(|&role| {
                    let s = stats.sources.iter().find(|s| s.role == role)?;
                    Some((role, s.track_limited_frames))
                })
                .collect(),
        );
        let voice = stats.sources.iter().find(|s| s.role == AudioRole::Voice);
        Self {
            lifetime_ms: u64::try_from(lifetime.as_millis()).unwrap_or(u64::MAX),
            frames_sent: stats.frames_sent,
            frames_dropped: stats.frames_dropped,
            blocks_emitted: stats.blocks_emitted,
            ready_blocks: stats.ready_blocks,
            engine_wakeups: stats.engine_wakeups,
            wakeups_per_s,
            emit_lateness_mean_us: stats.emit_lateness_mean_us,
            emit_lateness_max_us: stats.emit_lateness_max_us,
            mix_limited_frames: stats.mix_limited_frames,
            track_limited,
            voice_inputs: voice.map_or(0, |v| v.inputs.len()),
            voice_inputs_attached: voice
                .map_or(0, |v| v.inputs.iter().filter(|i| i.attached).count()),
        }
    }
}

/// Per-role limited-frame counts, logged as `game:0,voice:12` (no spaces or `=`, so the line
/// stays key=value; `none` without own tracks).
#[derive(Debug, Clone, PartialEq, Default)]
struct TrackLimited(Vec<(AudioRole, u64)>);

impl std::fmt::Display for TrackLimited {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.0.is_empty() {
            return f.write_str("none");
        }
        for (i, (role, n)) in self.0.iter().enumerate() {
            if i > 0 {
                f.write_str(",")?;
            }
            let name = match role {
                AudioRole::Mix => "mix",
                AudioRole::Game => "game",
                AudioRole::Voice => "voice",
                AudioRole::Microphone => "microphone",
            };
            write!(f, "{name}:{n}")?;
        }
        Ok(())
    }
}

/// The one structured "audio feed stopped" line.
fn log_stop_summary(s: &StopSummary) {
    tracing::info!(
        lifetime_ms = s.lifetime_ms,
        frames_sent = s.frames_sent,
        frames_dropped = s.frames_dropped,
        blocks_emitted = s.blocks_emitted,
        ready_blocks = s.ready_blocks,
        engine_wakeups = s.engine_wakeups,
        wakeups_per_s = s.wakeups_per_s,
        emit_lateness_mean_us = s.emit_lateness_mean_us,
        emit_lateness_max_us = s.emit_lateness_max_us,
        mix_limited_frames = s.mix_limited_frames,
        track_limited_frames = %s.track_limited,
        voice_inputs = s.voice_inputs,
        voice_inputs_attached = s.voice_inputs_attached,
        "audio feed stopped"
    );
}

impl Drop for CslAudioFeed {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use csl_audio::{AudioStats, InputStats, SourceRoute, SourceStats};
    use std::sync::Mutex;

    fn input(attached: bool) -> InputStats {
        InputStats {
            attached,
            active: attached,
            peak_dbfs: -120.0,
            drift_ppm: 0.0,
            adjust_ppm: 0.0,
            phase_error_us: 0.0,
            underruns: 0,
            late_frames: 0,
            overflow_frames: 0,
            silence_inserted_frames: 0,
            dropped_input_frames: 0,
            discontinuities: 0,
            reanchors: 0,
            packets: 0,
            buffered_frames: 0,
            max_buffered_frames: 0,
            errors: 0,
            route: SourceRoute::Direct,
        }
    }

    fn source(role: AudioRole, track_limited_frames: u64, inputs: Vec<InputStats>) -> SourceStats {
        SourceStats {
            role,
            active: true,
            peak_dbfs: -120.0,
            rms_dbfs: -120.0,
            gain: 1.0,
            drift_ppm: 0.0,
            adjust_ppm: 0.0,
            phase_error_us: 0.0,
            underruns: 0,
            late_frames: 0,
            overflow_frames: 0,
            silence_inserted_frames: 0,
            dropped_input_frames: 0,
            discontinuities: 0,
            reanchors: 0,
            packets: 0,
            buffered_frames: 0,
            max_buffered_frames: 0,
            errors: 0,
            route: SourceRoute::Direct,
            track_limited_frames,
            inputs,
        }
    }

    /// Separate tracks for Game and Voice only, three voice-app slots (two attached).
    fn stats() -> AudioStats {
        AudioStats {
            sources: vec![
                source(AudioRole::Game, 3, vec![input(true)]),
                source(
                    AudioRole::Voice,
                    12,
                    vec![input(true), input(false), input(true)],
                ),
                source(AudioRole::Microphone, 0, vec![input(true)]),
            ],
            mix_limited_frames: 480,
            blocks_emitted: 1000,
            frames_sent: 2000,
            frames_dropped: 1,
            engine_wakeups: 1234,
            ready_blocks: 990,
            emit_lateness_mean_us: 4321,
            emit_lateness_max_us: 17_000,
            ..AudioStats::default()
        }
    }

    const TRACKS: [AudioRole; 3] = [AudioRole::Mix, AudioRole::Game, AudioRole::Voice];

    #[test]
    fn stop_summary_takes_the_engine_figures() {
        let s = StopSummary::new(&stats(), &TRACKS, Duration::from_secs(10));
        assert_eq!(s.lifetime_ms, 10_000);
        assert_eq!(s.wakeups_per_s, 123.4);
        assert_eq!(s.engine_wakeups, 1234);
        assert_eq!(s.ready_blocks, 990);
        assert_eq!(s.emit_lateness_mean_us, 4321);
        assert_eq!(s.emit_lateness_max_us, 17_000);
        assert_eq!(s.mix_limited_frames, 480);
        // Microphone has no own track, so it is not listed; Mix is `mix_limited_frames`.
        assert_eq!(
            s.track_limited,
            TrackLimited(vec![(AudioRole::Game, 3), (AudioRole::Voice, 12)])
        );
        assert_eq!(s.track_limited.to_string(), "game:3,voice:12");
        assert_eq!((s.voice_inputs, s.voice_inputs_attached), (3, 2));
    }

    #[test]
    fn stop_summary_without_own_tracks_voice_or_lifetime() {
        let mut st = stats();
        st.sources.retain(|s| s.role != AudioRole::Voice);
        let s = StopSummary::new(&st, &[AudioRole::Mix], Duration::ZERO);
        assert_eq!(s.wakeups_per_s, 0.0);
        assert_eq!(s.track_limited.to_string(), "none");
        assert_eq!((s.voice_inputs, s.voice_inputs_attached), (0, 0));
    }

    #[derive(Clone, Default)]
    struct Capture(Arc<Mutex<Vec<u8>>>);

    impl std::io::Write for Capture {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0
                .lock()
                .map_err(|_| std::io::Error::other("poisoned"))?
                .extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn stop_log_line_carries_every_field() {
        let cap = Capture::default();
        let writer = cap.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(move || writer.clone())
            .with_ansi(false)
            .without_time()
            .finish();
        let s = StopSummary::new(&stats(), &TRACKS, Duration::from_secs(10));
        tracing::subscriber::with_default(subscriber, || log_stop_summary(&s));
        let out = String::from_utf8(cap.0.lock().unwrap().clone()).unwrap();
        assert_eq!(out.lines().count(), 1, "one line: {out}");
        for field in [
            "audio feed stopped",
            "lifetime_ms=10000",
            "frames_sent=2000",
            "frames_dropped=1",
            "blocks_emitted=1000",
            "ready_blocks=990",
            "engine_wakeups=1234",
            "wakeups_per_s=123.4",
            "emit_lateness_mean_us=4321",
            "emit_lateness_max_us=17000",
            "mix_limited_frames=480",
            "track_limited_frames=game:3,voice:12",
            "voice_inputs=3",
            "voice_inputs_attached=2",
        ] {
            assert!(out.contains(field), "missing {field:?} in {out}");
        }
    }
}
