//! The audio engine: sources → sync/resample → mix → AAC → [`EncodedAudioFrame`]s.
//!
//! * [`EngineCore`] is the platform-independent, single-threaded pipeline. It is driven by
//!   explicit timestamps (`process(now_us)`), so it runs identically in real time and in fast
//!   simulations.
//! * [`AudioEngine`] runs an [`EngineCore`] on a dedicated thread, polling a set of
//!   [`CaptureSource`]s (WASAPI on Windows, synthetic in tests), and hands encoded frames to the
//!   recorder over a bounded channel.
//!
//! ## Emission rule and latency
//! The mixer emits 1024-frame blocks of the timeline in order. A block is emitted as soon as
//! every source has buffered it, or once it is older than `deadline_us` (default 150 ms); a
//! source that has not delivered by then contributes silence for that block (counted as an
//! underrun if the source was active) and its late data is discarded. Encoded frames therefore
//! reach the recorder at most ≈ `deadline_us` + one block + encoder delay after their capture
//! time. Track layout: Mix (always track 0), then Game, Voice, Microphone (each only when
//! `separate_tracks` is set and the source is enabled).

use crate::aac::{
    AAC_FRAME_SAMPLES, AacEncoderFactory, AudioTrackConfig, EncodedAudioFrame, TrackEncoder,
};
use crate::error::{AudioError, Result};
use crate::mixer::{GainRamp, LIMITER_THRESHOLD, Level, Limiter};
use crate::resampler::ResamplerQuality;
use crate::sync::{SourcePacket, SourceSync, SyncConfig};
use crate::timeline::TimelineFifo;
use csl_contracts::clip::AudioRole;
use csl_contracts::recorder::RecorderError;
use csl_contracts::settings::{AudioSettings, AudioSourceSettings};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

const BLOCK: usize = AAC_FRAME_SAMPLES;
/// Gain ramp length (20 ms at 48 kHz).
const GAIN_RAMP_SECS: f64 = 0.020;
const LIMITER_RELEASE_SECS: f32 = 0.100;
/// A source counts as active if it delivered a packet within this window.
const ACTIVE_WINDOW_US: i64 = 1_000_000;
/// A missing block counts as an underrun only if the source delivered this recently (a source
/// that stopped delivering altogether — idle loopback, unplugged mic — is not underrunning).
const UNDERRUN_WINDOW_US: i64 = 200_000;

/// What a capture source reports to the engine.
#[derive(Debug)]
pub enum SourceEvent {
    Packet(SourcePacket),
    /// A recoverable problem (device lost, target process gone, …). The source keeps retrying.
    Error(AudioError),
}

/// A producer of timestamped audio packets. Implementations must not block in `poll`.
pub trait CaptureSource: Send {
    fn role(&self) -> AudioRole;
    /// Drain everything captured since the previous call.
    fn poll(&mut self, out: &mut Vec<SourceEvent>);
    /// Release OS resources. Called once when the engine stops.
    fn stop(&mut self) {}
}

/// Core configuration.
#[derive(Debug, Clone, PartialEq)]
pub struct CoreConfig {
    /// Output (timeline) sample rate: 48 000 or 44 100.
    pub sample_rate: u32,
    pub bitrate_kbps: u32,
    pub separate_tracks: bool,
    pub deadline_us: i64,
    /// Per-source buffering cap.
    pub fifo_max_us: i64,
    pub sync: SyncConfig,
}

impl CoreConfig {
    pub fn from_settings(settings: &AudioSettings) -> Result<Self> {
        if settings.sample_rate != 48_000 && settings.sample_rate != 44_100 {
            return Err(AudioError::InvalidConfig(format!(
                "audio sample rate {} Hz (supported: 48000, 44100)",
                settings.sample_rate
            )));
        }
        if !(32..=512).contains(&settings.bitrate_kbps) {
            return Err(AudioError::InvalidConfig(format!(
                "audio bitrate {} kbit/s (supported: 32..=512)",
                settings.bitrate_kbps
            )));
        }
        Ok(Self {
            sample_rate: settings.sample_rate,
            bitrate_kbps: settings.bitrate_kbps,
            separate_tracks: settings.separate_tracks,
            deadline_us: 150_000,
            fifo_max_us: 2_000_000,
            sync: SyncConfig {
                out_rate: settings.sample_rate,
                quality: ResamplerQuality::Sinc,
                ..SyncConfig::default()
            },
        })
    }
}

/// Settings of one source role.
pub fn source_settings(settings: &AudioSettings, role: AudioRole) -> Option<&AudioSourceSettings> {
    match role {
        AudioRole::Game => Some(&settings.game),
        AudioRole::Voice => Some(&settings.voice),
        AudioRole::Microphone => Some(&settings.microphone),
        AudioRole::Mix => None,
    }
}

/// Source roles enabled in `settings`, in canonical track order.
pub fn enabled_source_roles(settings: &AudioSettings) -> Vec<AudioRole> {
    [AudioRole::Game, AudioRole::Voice, AudioRole::Microphone]
        .into_iter()
        .filter(|r| source_settings(settings, *r).is_some_and(|s| s.enabled))
        .collect()
}

fn target_gain(s: &AudioSourceSettings) -> f32 {
    if s.enabled && s.volume.is_finite() {
        s.volume.clamp(0.0, 2.0)
    } else {
        0.0
    }
}

/// Per-source statistics for the UI and diagnostics.
#[derive(Debug, Clone, PartialEq)]
pub struct SourceStats {
    pub role: AudioRole,
    /// Delivered a packet within the last second.
    pub active: bool,
    /// Post-gain peak / RMS of the last block (dBFS, −120 = silence) for VU meters.
    pub peak_dbfs: f32,
    pub rms_dbfs: f32,
    pub gain: f32,
    pub drift_ppm: f64,
    pub adjust_ppm: f64,
    pub phase_error_us: f64,
    /// Blocks emitted by deadline while this (active) source had not delivered.
    pub underruns: u64,
    pub late_frames: u64,
    pub overflow_frames: u64,
    pub silence_inserted_frames: u64,
    pub dropped_input_frames: u64,
    pub discontinuities: u64,
    pub reanchors: u64,
    pub packets: u64,
    pub buffered_frames: usize,
    pub max_buffered_frames: usize,
    pub errors: u64,
}

/// Engine statistics snapshot.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct AudioStats {
    pub sources: Vec<SourceStats>,
    pub mix_peak_dbfs: f32,
    pub mix_rms_dbfs: f32,
    /// Lowest limiter gain on the mix since the previous snapshot (1.0 = not limiting).
    pub mix_limiter_min_gain: f32,
    pub blocks_emitted: u64,
    pub frames_sent: u64,
    /// Encoded frames dropped because the consumer did not keep up.
    pub frames_dropped: u64,
    /// Capture time up to which audio has been emitted.
    pub emitted_until_us: i64,
    /// `now − emitted_until` at the last processing step.
    pub latency_us: i64,
}

struct SourceSlot {
    role: AudioRole,
    sync: SourceSync,
    fifo: TimelineFifo,
    gain: GainRamp,
    track: Option<usize>,
    level: Level,
    underruns: u64,
    errors: u64,
    last_packet_wall_us: Option<i64>,
}

struct Track {
    encoder: TrackEncoder,
    limiter: Limiter,
    buf: Vec<f32>,
}

/// The single-threaded pipeline.
pub struct EngineCore {
    cfg: CoreConfig,
    epoch_us: i64,
    cursor: i64,
    deadline_frames: i64,
    sources: Vec<SourceSlot>,
    /// Track 0 is the mix.
    tracks: Vec<Track>,
    mix_level: Level,
    mix_limiter_min_gain: f32,
    blocks_emitted: u64,
    scratch: Vec<f32>,
    last_now_us: i64,
}

impl EngineCore {
    /// Build the pipeline. `roles` lists the sources in the order packets will be pushed with
    /// [`EngineCore::push`]; normally [`enabled_source_roles`].
    pub fn new(
        cfg: CoreConfig,
        settings: &AudioSettings,
        roles: &[AudioRole],
        factory: &dyn AacEncoderFactory,
        epoch_us: i64,
    ) -> Result<Self> {
        let rate = cfg.sample_rate;
        let mut tracks = Vec::new();
        let mut make_track = |role: AudioRole| -> Result<usize> {
            let enc = factory.create(role, rate, 2, cfg.bitrate_kbps)?;
            if enc.info().sample_rate != rate || enc.info().channels != 2 {
                return Err(AudioError::Encoder(format!(
                    "encoder for {role:?} reports {} Hz / {} ch, expected {rate} Hz stereo",
                    enc.info().sample_rate,
                    enc.info().channels
                )));
            }
            tracks.push(Track {
                encoder: TrackEncoder::new(role, enc, epoch_us, 0),
                limiter: Limiter::new(rate, LIMITER_THRESHOLD, LIMITER_RELEASE_SECS),
                buf: vec![0.0; BLOCK * 2],
            });
            Ok(tracks.len() - 1)
        };
        make_track(AudioRole::Mix)?;
        let ramp = (GAIN_RAMP_SECS * rate as f64) as u32;
        let fifo_max = (cfg.fifo_max_us * rate as i64 / 1_000_000) as usize;
        let mut sources = Vec::new();
        for role in roles {
            let Some(s) = source_settings(settings, *role) else {
                return Err(AudioError::InvalidConfig(
                    "Mix is not a capture source".into(),
                ));
            };
            let track = if cfg.separate_tracks {
                Some(make_track(*role)?)
            } else {
                None
            };
            sources.push(SourceSlot {
                role: *role,
                sync: SourceSync::new(cfg.sync.clone(), epoch_us),
                fifo: TimelineFifo::new(0, fifo_max),
                gain: GainRamp::new(target_gain(s), ramp),
                track,
                level: Level::default(),
                underruns: 0,
                errors: 0,
                last_packet_wall_us: None,
            });
        }
        let deadline_frames = cfg.deadline_us * rate as i64 / 1_000_000;
        Ok(Self {
            cfg,
            epoch_us,
            cursor: 0,
            deadline_frames,
            sources,
            tracks,
            mix_level: Level::default(),
            mix_limiter_min_gain: 1.0,
            blocks_emitted: 0,
            scratch: vec![0.0; BLOCK * 2],
            last_now_us: epoch_us,
        })
    }

    pub fn epoch_us(&self) -> i64 {
        self.epoch_us
    }

    pub fn track_configs(&self) -> Vec<AudioTrackConfig> {
        self.tracks
            .iter()
            .map(|t| t.encoder.track_config())
            .collect()
    }

    /// Encoder delay of each track, in samples (same order as [`EngineCore::track_configs`]).
    pub fn priming_samples(&self) -> Vec<u32> {
        self.tracks
            .iter()
            .map(|t| t.encoder.info().priming_samples)
            .collect()
    }

    /// Update gains / enable flags of the running sources (ramped).
    pub fn set_volumes(&mut self, settings: &AudioSettings) {
        for s in &mut self.sources {
            if let Some(src) = source_settings(settings, s.role) {
                s.gain.set_target(target_gain(src));
            }
        }
    }

    /// Feed one packet of source `index` (order of `roles` given to [`EngineCore::new`]).
    /// `wall_us` is the capture-clock time at which the packet was received (activity tracking).
    pub fn push(&mut self, index: usize, pkt: &SourcePacket, wall_us: i64) {
        if let Some(s) = self.sources.get_mut(index) {
            s.sync.push(pkt, &mut s.fifo);
            s.last_packet_wall_us = Some(wall_us);
        }
    }

    /// Record a source error for statistics.
    pub fn note_error(&mut self, index: usize) {
        if let Some(s) = self.sources.get_mut(index) {
            s.errors += 1;
        }
    }

    fn now_index(&self, now_us: i64) -> i64 {
        ((now_us - self.epoch_us) as i128 * self.cfg.sample_rate as i128 / 1_000_000) as i64
    }

    /// Emit every block that is complete or overdue at `now_us`.
    pub fn process(&mut self, now_us: i64, out: &mut Vec<EncodedAudioFrame>) -> Result<()> {
        self.last_now_us = now_us;
        let now_idx = self.now_index(now_us);
        loop {
            let end = self.cursor + BLOCK as i64;
            if end > now_idx {
                break;
            }
            let ready = self
                .sources
                .iter()
                .all(|s| s.fifo.covers(self.cursor, BLOCK));
            let overdue = now_idx - end >= self.deadline_frames;
            if !ready && !overdue {
                break;
            }
            self.mix_block(now_us, out)?;
        }
        Ok(())
    }

    /// Emit everything up to `now_us` regardless of the deadline and drain the encoders.
    pub fn finish(&mut self, now_us: i64, out: &mut Vec<EncodedAudioFrame>) -> Result<()> {
        let now_idx = self.now_index(now_us);
        while self.cursor + BLOCK as i64 <= now_idx {
            self.mix_block(now_us, out)?;
        }
        for t in &mut self.tracks {
            t.encoder.flush(out)?;
        }
        Ok(())
    }

    fn mix_block(&mut self, now_us: i64, out: &mut Vec<EncodedAudioFrame>) -> Result<()> {
        let (mix, rest) = self
            .tracks
            .split_first_mut()
            .ok_or_else(|| AudioError::InvalidConfig("no mix track".into()))?;
        mix.buf.fill(0.0);
        for s in &mut self.sources {
            let present = s.fifo.read(self.cursor, &mut self.scratch);
            // Underrun: the source is streaming but its data for this block has not arrived
            // by the deadline (its production frontier is still before the block end).
            let delivering = s
                .last_packet_wall_us
                .is_some_and(|t| now_us - t < UNDERRUN_WINDOW_US);
            if present < BLOCK && delivering && s.sync.next_out() < self.cursor + BLOCK as i64 {
                s.underruns += 1;
            }
            s.gain.apply(&mut self.scratch);
            s.level = Level::measure(&self.scratch);
            for (m, v) in mix.buf.iter_mut().zip(&self.scratch) {
                *m += v;
            }
            if let Some(t) = s.track {
                // Track indices ≥ 1 live in `rest`.
                if let Some(track) = rest.get_mut(t - 1) {
                    track.buf.copy_from_slice(&self.scratch);
                }
            }
        }
        mix.limiter.process(&mut mix.buf);
        self.mix_level = Level::measure(&mix.buf);
        self.mix_limiter_min_gain = self.mix_limiter_min_gain.min(mix.limiter.take_min_gain());
        mix.encoder.encode(&mix.buf, out)?;
        for t in rest {
            t.limiter.process(&mut t.buf);
            t.encoder.encode(&t.buf, out)?;
        }
        self.cursor += BLOCK as i64;
        self.blocks_emitted += 1;
        Ok(())
    }

    /// Statistics snapshot (resets the limiter min-gain window).
    pub fn stats(&mut self) -> AudioStats {
        let now = self.last_now_us;
        let sources = self
            .sources
            .iter()
            .map(|s| {
                let st = s.sync.stats();
                SourceStats {
                    role: s.role,
                    active: s
                        .last_packet_wall_us
                        .is_some_and(|t| now - t < ACTIVE_WINDOW_US),
                    peak_dbfs: s.level.peak_dbfs(),
                    rms_dbfs: s.level.rms_dbfs(),
                    gain: s.gain.current(),
                    drift_ppm: st.drift_ppm,
                    adjust_ppm: st.adjust_ppm,
                    phase_error_us: st.phase_error_us,
                    underruns: s.underruns,
                    late_frames: s.fifo.late_frames,
                    overflow_frames: s.fifo.overflow_frames,
                    silence_inserted_frames: st.silence_inserted_frames,
                    dropped_input_frames: st.dropped_input_frames,
                    discontinuities: st.discontinuities,
                    reanchors: st.reanchors,
                    packets: st.packets,
                    buffered_frames: s.fifo.buffered_frames(),
                    max_buffered_frames: s.fifo.max_buffered_frames,
                    errors: s.errors,
                }
            })
            .collect();
        let emitted_until_us =
            crate::clock::timeline_to_us(self.epoch_us, self.cursor, self.cfg.sample_rate);
        AudioStats {
            sources,
            mix_peak_dbfs: self.mix_level.peak_dbfs(),
            mix_rms_dbfs: self.mix_level.rms_dbfs(),
            mix_limiter_min_gain: std::mem::replace(&mut self.mix_limiter_min_gain, 1.0),
            blocks_emitted: self.blocks_emitted,
            frames_sent: 0,
            frames_dropped: 0,
            emitted_until_us,
            latency_us: now - emitted_until_us,
        }
    }
}

/// Runtime options of the threaded engine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineOptions {
    /// Executable whose process tree is captured as the Game source.
    pub game_process: String,
    /// Capacity of the encoded-frame channel (all tracks together).
    pub frame_queue: usize,
    /// Engine thread polling period.
    pub poll_interval: Duration,
}

impl Default for EngineOptions {
    fn default() -> Self {
        Self {
            game_process: "RustClient.exe".into(),
            frame_queue: 1024,
            poll_interval: Duration::from_millis(5),
        }
    }
}

enum Control {
    Volumes(AudioSettings),
    Stop,
}

/// Capture-clock source used by the engine thread.
pub type ClockFn = Arc<dyn Fn() -> i64 + Send + Sync>;

/// Threaded audio engine.
pub struct AudioEngine {
    track_configs: Vec<AudioTrackConfig>,
    priming: Vec<u32>,
    epoch_us: i64,
    frames: Receiver<EncodedAudioFrame>,
    errors: Receiver<RecorderError>,
    control: Sender<Control>,
    stats: Arc<Mutex<AudioStats>>,
    thread: Option<JoinHandle<()>>,
}

impl AudioEngine {
    /// Start capturing with the platform backends (WASAPI + Media Foundation AAC).
    #[cfg(windows)]
    pub fn start(settings: &AudioSettings) -> Result<Self> {
        Self::start_with_options(settings, EngineOptions::default())
    }

    /// Start capturing with the platform backends and explicit options.
    #[cfg(windows)]
    pub fn start_with_options(settings: &AudioSettings, options: EngineOptions) -> Result<Self> {
        let roles = enabled_source_roles(settings);
        let sources = crate::win::create_sources(settings, &roles, &options)?;
        let factory = crate::win::mf_aac::MfAacEncoderFactory::new()?;
        Self::start_with(
            settings,
            sources,
            Box::new(factory),
            options,
            Arc::new(crate::clock::now_us),
        )
    }

    /// Audio capture needs Windows (WASAPI); other platforms only run the DSP core.
    #[cfg(not(windows))]
    pub fn start(_settings: &AudioSettings) -> Result<Self> {
        Err(AudioError::Unsupported)
    }

    /// Start the engine thread over explicit sources and encoders (used by the Windows
    /// constructor and by tests with synthetic sources).
    pub fn start_with(
        settings: &AudioSettings,
        sources: Vec<Box<dyn CaptureSource>>,
        factory: Box<dyn AacEncoderFactory>,
        options: EngineOptions,
        clock: ClockFn,
    ) -> Result<Self> {
        let cfg = CoreConfig::from_settings(settings)?;
        let roles: Vec<AudioRole> = sources.iter().map(|s| s.role()).collect();
        let epoch_us = clock();
        let mut core = EngineCore::new(cfg, settings, &roles, factory.as_ref(), epoch_us)?;
        let track_configs = core.track_configs();
        let priming = core.priming_samples();
        let (frame_tx, frames) = mpsc::sync_channel(options.frame_queue.max(1));
        let (error_tx, errors) = mpsc::channel();
        let (control, control_rx) = mpsc::channel();
        let stats = Arc::new(Mutex::new(core.stats()));
        let stats_thread = Arc::clone(&stats);
        let thread = std::thread::Builder::new()
            .name("csl-audio-engine".into())
            .spawn(move || {
                engine_thread(
                    core,
                    sources,
                    frame_tx,
                    error_tx,
                    control_rx,
                    stats_thread,
                    options,
                    clock,
                )
            })
            .map_err(|e| AudioError::Backend(format!("spawn engine thread: {e}")))?;
        Ok(Self {
            track_configs,
            priming,
            epoch_us,
            frames,
            errors,
            control,
            stats,
            thread: Some(thread),
        })
    }

    /// Output tracks: Mix first, then Game / Voice / Microphone when `separate_tracks`.
    pub fn track_configs(&self) -> &[AudioTrackConfig] {
        &self.track_configs
    }

    /// Encoder delay (samples) per track, informational — already folded into `pts_us`.
    pub fn priming_samples(&self) -> &[u32] {
        &self.priming
    }

    /// Capture time of timeline sample 0 (start of every track).
    pub fn epoch_us(&self) -> i64 {
        self.epoch_us
    }

    /// Bounded stream of encoded frames, interleaved across tracks, each track in pts order.
    /// If the consumer falls behind, new frames are dropped (`AudioStats::frames_dropped`).
    pub fn frames(&self) -> &Receiver<EncodedAudioFrame> {
        &self.frames
    }

    /// Recoverable/unrecoverable errors reported since the last call.
    pub fn take_errors(&self) -> Vec<RecorderError> {
        self.errors.try_iter().collect()
    }

    /// Live update of per-source volume / enable flags (smoothed, no restart).
    pub fn set_volumes(&self, settings: &AudioSettings) -> Result<()> {
        self.control
            .send(Control::Volumes(settings.clone()))
            .map_err(|_| AudioError::NotRunning)
    }

    pub fn stats(&self) -> AudioStats {
        match self.stats.lock() {
            Ok(s) => s.clone(),
            Err(p) => p.into_inner().clone(),
        }
    }

    /// Stop capture, flush the encoders (remaining frames are delivered to `frames()` if
    /// there is room) and return the final statistics.
    pub fn stop(mut self) -> AudioStats {
        self.shutdown();
        self.stats()
    }

    fn shutdown(&mut self) {
        let _ = self.control.send(Control::Stop);
        if let Some(t) = self.thread.take()
            && t.join().is_err()
        {
            tracing::error!("audio engine thread panicked");
        }
    }
}

impl Drop for AudioEngine {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[allow(clippy::too_many_arguments)]
fn engine_thread(
    mut core: EngineCore,
    mut sources: Vec<Box<dyn CaptureSource>>,
    frame_tx: SyncSender<EncodedAudioFrame>,
    error_tx: Sender<RecorderError>,
    control_rx: Receiver<Control>,
    stats: Arc<Mutex<AudioStats>>,
    options: EngineOptions,
    clock: ClockFn,
) {
    let mut events = Vec::new();
    let mut frames = Vec::new();
    let mut sent = 0u64;
    let mut dropped = 0u64;
    let mut last_stats = clock();
    let send = |frames: &mut Vec<EncodedAudioFrame>, sent: &mut u64, dropped: &mut u64| {
        for f in frames.drain(..) {
            match frame_tx.try_send(f) {
                Ok(()) => *sent += 1,
                Err(_) => *dropped += 1,
            }
        }
    };
    let mut stopping = false;
    while !stopping {
        loop {
            match control_rx.try_recv() {
                Ok(Control::Volumes(s)) => core.set_volumes(&s),
                Ok(Control::Stop) | Err(TryRecvError::Disconnected) => {
                    stopping = true;
                    break;
                }
                Err(TryRecvError::Empty) => break,
            }
        }
        let now = clock();
        for (i, src) in sources.iter_mut().enumerate() {
            src.poll(&mut events);
            for ev in events.drain(..) {
                match ev {
                    SourceEvent::Packet(p) => core.push(i, &p, now),
                    SourceEvent::Error(e) => {
                        tracing::warn!(role = ?src.role(), error = %e, "audio source error");
                        core.note_error(i);
                        let _ = error_tx.send(e.to_recorder_error());
                    }
                }
            }
        }
        let result = if stopping {
            core.finish(now, &mut frames)
        } else {
            core.process(now, &mut frames)
        };
        if let Err(e) = result {
            tracing::error!(error = %e, "audio encoder failure");
            let _ = error_tx.send(e.to_recorder_error());
            stopping = true;
        }
        send(&mut frames, &mut sent, &mut dropped);
        if stopping || now - last_stats >= 100_000 {
            last_stats = now;
            let mut snapshot = core.stats();
            snapshot.frames_sent = sent;
            snapshot.frames_dropped = dropped;
            match stats.lock() {
                Ok(mut s) => *s = snapshot,
                Err(p) => *p.into_inner() = snapshot,
            }
        }
        if !stopping {
            std::thread::sleep(options.poll_interval);
        }
    }
    for s in &mut sources {
        s.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::aac::testing::{PcmTestEncoder, PcmTestEncoderFactory};

    /// Real-time synthetic source: a 1 kHz tone at `amp`, 10 ms packets stamped with the
    /// shared test clock.
    struct ToneSource {
        role: AudioRole,
        clock: ClockFn,
        next_frame: u64,
        start_us: i64,
        amp: f32,
    }

    impl CaptureSource for ToneSource {
        fn role(&self) -> AudioRole {
            self.role
        }
        fn poll(&mut self, out: &mut Vec<SourceEvent>) {
            let now = (self.clock)();
            loop {
                let t0 = self.start_us + (self.next_frame as i64 * 1_000_000) / 48_000;
                if t0 + 10_000 > now {
                    return;
                }
                let samples = (0..480u64)
                    .flat_map(|i| {
                        let n = (self.next_frame + i) as f32;
                        let v = self.amp * (std::f32::consts::TAU * 1_000.0 * n / 48_000.0).sin();
                        [v, v]
                    })
                    .collect();
                out.push(SourceEvent::Packet(SourcePacket {
                    sample_rate: 48_000,
                    samples,
                    timestamp_us: t0,
                    device_position: Some(self.next_frame),
                    discontinuity: false,
                }));
                self.next_frame += 480;
            }
        }
    }

    fn settings() -> AudioSettings {
        // ADR-0013 made voice/mic opt-in; these tests exercise all three sources.
        let mut s = AudioSettings {
            separate_tracks: true,
            include_voice_in_mix: true,
            ..AudioSettings::default()
        };
        s.voice.enabled = true;
        s.microphone.enabled = true;
        s
    }

    #[test]
    fn config_validation() {
        let mut s = settings();
        assert!(CoreConfig::from_settings(&s).is_ok());
        s.sample_rate = 32_000;
        assert!(CoreConfig::from_settings(&s).is_err());
        s.sample_rate = 48_000;
        s.bitrate_kbps = 5;
        assert!(CoreConfig::from_settings(&s).is_err());
        let mut s = settings();
        s.voice.enabled = false;
        assert_eq!(
            enabled_source_roles(&s),
            vec![AudioRole::Game, AudioRole::Microphone]
        );
    }

    #[cfg(not(windows))]
    #[test]
    fn platform_start_is_unsupported_off_windows() {
        assert!(matches!(
            AudioEngine::start(&settings()),
            Err(AudioError::Unsupported)
        ));
    }

    #[test]
    fn track_layout_mix_first() {
        let s = settings();
        let roles = enabled_source_roles(&s);
        let factory = PcmTestEncoderFactory { priming: 0 };
        let cfg = CoreConfig::from_settings(&s).unwrap();
        let core = EngineCore::new(cfg, &s, &roles, &factory, 0).unwrap();
        let tracks: Vec<AudioRole> = core.track_configs().iter().map(|t| t.role).collect();
        assert_eq!(
            tracks,
            vec![
                AudioRole::Mix,
                AudioRole::Game,
                AudioRole::Voice,
                AudioRole::Microphone
            ]
        );
        let mut s2 = s.clone();
        s2.separate_tracks = false;
        let cfg = CoreConfig::from_settings(&s2).unwrap();
        let core = EngineCore::new(cfg, &s2, &roles, &factory, 0).unwrap();
        assert_eq!(core.track_configs().len(), 1);
    }

    #[test]
    fn mix_applies_gain_and_silent_source_is_exact_zero() {
        // Game at DC 0.25 with gain 2.0; the microphone never delivers.
        let mut s = settings();
        s.voice.enabled = false;
        s.game.volume = 2.0;
        let roles = enabled_source_roles(&s);
        let cfg = CoreConfig::from_settings(&s).unwrap();
        let factory = PcmTestEncoderFactory { priming: 0 };
        let mut core = EngineCore::new(cfg, &s, &roles, &factory, 0).unwrap();
        let mut frames = Vec::new();
        for k in 0..100i64 {
            let pkt = SourcePacket {
                sample_rate: 48_000,
                samples: vec![0.25f32; 960],
                timestamp_us: k * 10_000,
                device_position: Some(k as u64 * 480),
                discontinuity: false,
            };
            core.push(0, &pkt, k * 10_000 + 10_000);
            core.process(k * 10_000 + 10_000, &mut frames).unwrap();
        }
        core.finish(1_000_000, &mut frames).unwrap();
        let decode = |role: AudioRole| -> Vec<f32> {
            frames
                .iter()
                .filter(|f| f.role == role)
                .flat_map(|f| PcmTestEncoder::decode(&f.data))
                .collect()
        };
        let mix = decode(AudioRole::Mix);
        let mic = decode(AudioRole::Microphone);
        // 0.25 × 2.0 = 0.5 in the steady state (after the sinc start-up transient).
        assert!(mix[2_000..90_000].iter().all(|v| (v - 0.5).abs() < 1e-3));
        assert!(mic.iter().all(|v| *v == 0.0));
        let st = core.stats();
        assert!((st.sources[0].peak_dbfs - (-6.02)).abs() < 0.1, "{st:?}");
        assert_eq!(st.sources[1].peak_dbfs, -120.0);
        assert_eq!(
            st.sources[1].underruns, 0,
            "never-delivering source is not underrunning"
        );
    }

    #[test]
    fn threaded_engine_runs_live_volume_and_stops() {
        let base = std::time::Instant::now();
        let clock: ClockFn = Arc::new(move || 5_000_000 + base.elapsed().as_micros() as i64);
        let s = settings();
        let start = clock();
        let sources: Vec<Box<dyn CaptureSource>> =
            [AudioRole::Game, AudioRole::Voice, AudioRole::Microphone]
                .into_iter()
                .map(|role| {
                    Box::new(ToneSource {
                        role,
                        clock: Arc::clone(&clock),
                        next_frame: 0,
                        start_us: start,
                        amp: 0.2,
                    }) as Box<dyn CaptureSource>
                })
                .collect();
        let engine = AudioEngine::start_with(
            &s,
            sources,
            Box::new(PcmTestEncoderFactory { priming: 0 }),
            EngineOptions::default(),
            Arc::clone(&clock),
        )
        .unwrap();
        assert_eq!(engine.track_configs().len(), 4);
        std::thread::sleep(Duration::from_millis(500));
        let mut silenced = settings();
        silenced.game.volume = 0.0;
        silenced.voice.enabled = false;
        silenced.microphone.volume = 0.0;
        engine.set_volumes(&silenced).unwrap();
        std::thread::sleep(Duration::from_millis(500));
        let live = engine.stats();
        assert_eq!(live.sources.len(), 3);
        assert!(
            live.sources.iter().all(|s| s.active && s.packets > 0),
            "{live:?}"
        );
        let mut frames: Vec<EncodedAudioFrame> = engine.frames().try_iter().collect();
        let receiver_frames = engine.stop();
        assert!(receiver_frames.frames_sent > 0, "{receiver_frames:?}");
        assert_eq!(receiver_frames.frames_dropped, 0);
        frames.sort_by_key(|f| f.pts_us);
        let mix: Vec<&EncodedAudioFrame> =
            frames.iter().filter(|f| f.role == AudioRole::Mix).collect();
        assert!(mix.len() >= 20, "{} mix frames", mix.len());
        for w in mix.windows(2) {
            assert_eq!(w[0].pts_us + w[0].duration_us, w[1].pts_us);
        }
        let peak = |fs: &[&EncodedAudioFrame]| {
            fs.iter()
                .flat_map(|f| PcmTestEncoder::decode(&f.data))
                .fold(0.0f32, |m, v| m.max(v.abs()))
        };
        // Three in-phase 0.2 tones → ≈0.6 early; silence after the live volume change.
        assert!(peak(&mix[5..10]) > 0.5, "{}", peak(&mix[5..10]));
        assert_eq!(peak(&mix[mix.len() - 3..]), 0.0);
        assert!(live.latency_us < 500_000, "latency {}", live.latency_us);
    }
}
