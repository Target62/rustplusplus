//! The audio engine: sources → sync/resample → mix → AAC → [`EncodedAudioFrame`]s.
//!
//! * [`EngineCore`] is the platform-independent, single-threaded pipeline. It is driven by
//!   explicit timestamps (`process(now_us)`), so it runs identically in real time and in fast
//!   simulations.
//! * [`AudioEngine`] runs an [`EngineCore`] on a dedicated thread over a set of
//!   [`CaptureSource`]s (WASAPI on Windows, synthetic in tests), and hands encoded frames to the
//!   recorder over a bounded channel. When every source wakes the engine itself
//!   ([`CaptureSource::set_waker`], the WASAPI sources do) the thread sleeps until the next
//!   block can be emitted ([`EngineCore::next_block`]: its end has passed and every source that
//!   lacked it has delivered since, or it is overdue) or a control message arrives; otherwise
//!   it polls every [`EngineOptions::poll_interval`] (m-19).
//!
//! ## Emission rule and latency
//! The mixer emits 1024-frame blocks of the timeline in order. A block is emitted as soon as
//! every source has buffered it, or once it is older than `deadline_us` (default 150 ms); a
//! source that has not delivered by then contributes silence for that block (counted as an
//! underrun if the source was active) and its late data is discarded. A source that reported
//! [`SourceEvent::Detached`] (a voice-app slot with no app running, F-03d) is not waited
//! for at all: it contributes silence until it reports [`SourceEvent::Attached`]. Encoded frames therefore
//! reach the recorder at most ≈ `deadline_us` + one block + encoder delay after their capture
//! time. Track layout: Mix (always track 0), then Game, Voice, Microphone (each only when
//! `separate_tracks` is set and the source is enabled).
//!
//! ## Several sources of one role (F-03d)
//! Voice is captured by one source per running voice app (`procgroup`, at most
//! [`crate::procgroup::VOICE_SOURCE_CAP`]). Each source of a role is an *input* with its own
//! clock alignment, drift correction, resampler and FIFO; a block of the role is the sum of its
//! inputs, then the role's gain. The role keeps one track, one meter and one
//! [`SourceStats`] entry (per-input figures in [`SourceStats::inputs`]). A sum above full
//! scale is not clipped: the track and mix limiters (−1 dBFS, zero latency) turn it down and
//! count the frames ([`SourceStats::track_limited_frames`], [`AudioStats::mix_limited_frames`]).
//!
//! ## Wake-up timing and timer granularity (m-19, T2.84)
//! When the event-driven engine thread wakes up never changes *what* is emitted or its
//! `pts_us`: timestamps come from the timeline index, and every deadline is an absolute
//! capture time re-checked against the clock after each wake-up, so a late wake-up cannot
//! accumulate over a session. It only delays when frames reach the recorder.
//!
//! Wake-ups come from two places:
//! * **Source notifications** ([`SourceWaker`]) end the wait at once on every platform (a
//!   condvar notify is not tied to the timer tick). They are the primary trigger: in steady
//!   state the last packet a block needs arrives *after* the block end (a WASAPI packet is
//!   delivered once its last frame is captured), so its notification emits the block.
//! * **Timed waits** (block end when every source has already delivered, the overdue
//!   deadline, the stats period) are a backstop. On Linux they are precise to tens of µs. On
//!   Windows, std's `Condvar::wait_timeout` passes the kernel a timeout rounded *up* to whole
//!   milliseconds (`WaitOnAddress`; `SleepConditionVariableSRW` on the win7 target), and the
//!   wait ends on the next system timer tick: 15.625 ms by default, and since Windows 10
//!   2004 not guaranteed finer unless this process raises the timer resolution itself.
//!   A timed wake-up can therefore be up to ≈ 1 ms + one tick (≈ 16.6 ms) late. Any packet
//!   notification in the meantime (every ≈ 10 ms per WASAPI source) re-evaluates the
//!   deadline, so with one source delivering the extra delay is about one packet period at
//!   most; with every source silent (overdue emission only) it is up to one tick on top of
//!   the 150 ms deadline.
//!
//! The engine deliberately does **not** raise the timer resolution (`timeBeginPeriod`): it
//! would cost power for the whole session to shave at most one tick off a path that has a
//! 150 ms budget and no effect on A/V sync. Nor does it wake early by a margin: on a tick
//! grid, asking for the exact deadline already yields the first tick at or after it, and an
//! earlier request only adds a wake-up that finds the block not yet ready. The behaviour is
//! simulated in `sim.rs` (exact vs 15.625 ms-tick timer; the tick model over 4 simulated
//! hours); on hardware it shows in [`AudioStats::engine_wakeups`] and
//! [`AudioStats::emit_lateness_mean_us`].
//!
//! ## Privacy (ADR-0013)
//! Voice and Microphone are mixed into the Mix track only when
//! `AudioSettings::include_voice_in_mix` is set; otherwise they exist only in their own
//! tracks. A voice/mic source that would end up in no track at all (`separate_tracks` off and
//! not included in the mix) is not captured ([`enabled_source_roles`]). Every encoded frame
//! carries the [`SourceSet`] it may contain (SEC-201): the Mix track's frames name every source
//! mixed into the blocks they can carry, so a clip says truthfully whether its Mix has voice
//! even when "voice in the mix" was toggled live inside the replay window.
//!
//! ## Capture routes (SEC-301)
//! A source reports how it captures with [`SourceEvent::Route`]. On
//! [`SourceRoute::SystemLoopback`] (the opt-in Game fallback: the whole output device, voice
//! chat included) its blocks are labelled `{role, Game, Voice}`, so the Game track's frames and,
//! through the mix, the Mix track's frames say they may carry voice. When the route changes
//! back, the wide label stays on until everything captured on the old route has left the FIFO,
//! the resampler and the encoders (fail closed).

use crate::aac::{
    AAC_FRAME_SAMPLES, AacEncoderFactory, AudioTrackConfig, EncodedAudioFrame, TrackEncoder,
};
use crate::error::{AudioError, Result};
use crate::mixer::{GainRamp, LIMITER_THRESHOLD, Level, Limiter, MeterWindow};
use crate::resampler::ResamplerQuality;
use crate::route::SourceRoute;
use crate::sources::SourceSet;
use crate::sync::{SourcePacket, SourceSync, SyncConfig};
use crate::timeline::TimelineFifo;
use csl_contracts::clip::AudioRole;
use csl_contracts::recorder::{AudioSourceStatus, GameAudioMode, RecorderError};
use csl_contracts::settings::{AudioSettings, AudioSourceSettings};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender, TryRecvError, TrySendError};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

const BLOCK: usize = AAC_FRAME_SAMPLES;
/// Blocks of source history an AU is stamped with (SEC-201). An AU emitted while encoding
/// block `k` carries samples of blocks `k - delay - 1 ..= k` (encoder delay in AUs, plus one
/// block of MDCT overlap); 8 covers an encoder delay of up to 6 AUs (MF AAC: 1, FDK/HE-AAC:
/// ≤ 3). With a longer delay a track is stamped with every source it carried since start
/// instead (fail closed, logged by [`EngineCore::new`]).
const SOURCE_HISTORY_BLOCKS: u32 = 8;

/// After a source leaves [`SourceRoute::SystemLoopback`], its blocks keep the wide label for
/// this many frames past its production frontier: the resampler still holds a few input
/// frames of the old stream (a sinc filter's length, far below one block).
const ROUTE_TAIL_FRAMES: i64 = 2 * BLOCK as i64;

/// Union of the per-block source bytes in `history` (see [`Track::stamp`]).
fn history_sources(history: u64) -> SourceSet {
    let mut bits = 0u8;
    for i in 0..SOURCE_HISTORY_BLOCKS {
        bits |= (history >> (8 * i)) as u8;
    }
    SourceSet::from_bits(bits)
}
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
    /// How the following packets are captured (SEC-301). Must be sent **before** the first
    /// packet captured on a new route. A source that never sends one is
    /// [`SourceRoute::Direct`] (it carries only its own role).
    Route(SourceRoute),
    /// The source has a stream again (F-03d: a voice app started in its slot). Sent before
    /// the first packet of that stream.
    Attached,
    /// The source has nothing to capture (its voice app quit, or no voice app for its slot).
    /// Sent after the last packet of the ended stream. Until [`SourceEvent::Attached`] the
    /// engine does not wait for it (it holds up no block and counts no underruns) and mixes
    /// silence for it, so its track stays continuous. Sources start attached; a source that
    /// never sends this behaves as before (blocks wait for it up to the deadline).
    Detached,
}

/// A producer of timestamped audio packets. Implementations must not block in `poll`.
/// A source that may capture more than its own role (system loopback) must say so with
/// [`SourceEvent::Route`]. Several sources may share a role (F-03d: one per voice app): the
/// engine aligns each on its own and sums them into the role's track.
pub trait CaptureSource: Send {
    fn role(&self) -> AudioRole;
    /// Drain everything captured since the previous call.
    fn poll(&mut self, out: &mut Vec<SourceEvent>);
    /// Release OS resources. Called once when the engine stops.
    fn stop(&mut self) {}
    /// Offer an event-driven wake-up (m-19), called once on the engine thread before the
    /// first [`CaptureSource::poll`]. A source that queues its events from another thread
    /// keeps `waker`, calls [`SourceWaker::packets`] after queueing packets and
    /// [`SourceWaker::event`] after queueing any other event, and returns `true`. When every
    /// source does, the engine thread sleeps until the next block can be emitted instead of
    /// polling. Default `false` (e.g. sources that generate data inside `poll`): the engine
    /// then polls every [`EngineOptions::poll_interval`].
    fn set_waker(&mut self, waker: SourceWaker) -> bool {
        let _ = waker;
        false
    }
    /// The engine has consumed a packet polled from this source and hands its sample buffer
    /// back for reuse (m-19: no allocation per packet). Default: the buffer is dropped.
    fn recycle(&mut self, samples: Vec<f32>) {
        let _ = samples;
    }
}

/// Engine statistics publication period (capture µs).
pub(crate) const STATS_INTERVAL_US: i64 = 100_000;
/// Longest single wait of the event-driven engine thread (capture µs): bounds the effect of a
/// clock that does not advance in real time.
const MAX_WAIT_US: i64 = STATS_INTERVAL_US;
/// Retry step of the bounded-wait frame send.
const SEND_RETRY: Duration = Duration::from_millis(1);

#[derive(Debug, Default)]
pub(crate) struct WakeState {
    /// A control message or a non-packet source event is queued: handle it at once.
    pub(crate) urgent: bool,
    /// Sources (bit = source index) that queued packets since the engine last woke.
    pub(crate) delivered: u64,
}

/// Event-driven wait (m-19): `None` when the engine thread should run now, otherwise the
/// capture time to sleep until; a notification ([`WakeHub::notify`]) ends the sleep sooner
/// and the decision is taken again with the new `st`.
///
/// It runs now when something urgent is queued, `timer_us` (stats) or the block's overdue
/// time is reached, or the block's end is reached and every source in `plan.missing` has
/// delivered since the previous wake-up. The deadlines are absolute and exact: on a coarse
/// timer (Windows, see the module docs) the sleep ends at the first tick at or after them,
/// which no earlier request could improve on.
pub(crate) fn wake_deadline(
    plan: &NextBlock,
    timer_us: i64,
    st: &WakeState,
    now: i64,
) -> Option<i64> {
    let timer_us = timer_us.min(plan.overdue_us);
    if st.urgent || now >= timer_us {
        return None;
    }
    let data_ready = plan.missing & !st.delivered == 0;
    if !data_ready {
        // Waiting for data: a source notification is the expected wake-up, the timer only a
        // backstop (overdue block or stats).
        return Some(timer_us);
    }
    if now >= plan.end_us {
        return None;
    }
    Some(plan.end_us.min(timer_us))
}

/// Timeout of one condvar wait towards `until` (at least 1 µs, at most [`MAX_WAIT_US`]).
/// Windows rounds it up to whole milliseconds and to the next timer tick.
pub(crate) fn timed_wait(until: i64, now: i64) -> Duration {
    Duration::from_micros((until - now).clamp(1, MAX_WAIT_US) as u64)
}

/// What the engine thread waits on (m-19): control messages and source notifications.
#[derive(Debug, Default)]
struct WakeHub {
    state: Mutex<WakeState>,
    cv: Condvar,
}

impl WakeHub {
    fn notify(&self, urgent: bool, delivered: u64) {
        let mut st = lock(&self.state);
        st.urgent |= urgent;
        st.delivered |= delivered;
        drop(st);
        self.cv.notify_one();
    }

    /// Wake-up flags since the previous call (cleared).
    fn take(st: &mut WakeState) {
        *st = WakeState::default();
    }

    /// Polling mode: wait up to `timeout` or until something urgent is queued.
    fn wait_polling(&self, timeout: Duration) {
        let st = lock(&self.state);
        let (mut st, _) = self
            .cv
            .wait_timeout_while(st, timeout, |st| !st.urgent)
            .unwrap_or_else(|p| p.into_inner());
        Self::take(&mut st);
    }

    /// Event-driven mode: sleep until [`wake_deadline`] says the engine should run. A timed
    /// wake-up may come late by up to one system timer tick on Windows and early on any
    /// platform (spurious wake-up); either way the deadline is re-checked against `clock`.
    fn wait_event_driven(&self, plan: &NextBlock, timer_us: i64, clock: &ClockFn) {
        let mut st = lock(&self.state);
        loop {
            let now = clock();
            let Some(until) = wake_deadline(plan, timer_us, &st, now) else {
                break;
            };
            st = self
                .cv
                .wait_timeout(st, timed_wait(until, now))
                .unwrap_or_else(|p| p.into_inner())
                .0;
        }
        Self::take(&mut st);
    }
}

/// Lets a [`CaptureSource`] that captures on its own thread wake the engine thread (m-19).
#[derive(Debug, Clone)]
pub struct SourceWaker {
    hub: Arc<WakeHub>,
    bit: u64,
}

impl SourceWaker {
    /// Packets were queued for the next [`CaptureSource::poll`].
    pub fn packets(&self) {
        self.hub.notify(false, self.bit);
    }

    /// A route change or error was queued: the engine handles it at once.
    pub fn event(&self) {
        self.hub.notify(true, self.bit);
    }
}

/// Wake-up bit of source `index` (sources beyond the 64th share the last bit, which only makes
/// the engine wake up more often for them).
pub(crate) fn source_bit(index: usize) -> u64 {
    1u64 << index.min(63)
}

/// When the block at the emission cursor can be emitted (see [`EngineCore::next_block`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NextBlock {
    /// Earliest capture time (µs) at which it can be emitted: its end is in the past.
    pub end_us: i64,
    /// Capture time (µs) from which it is emitted even if a source has not delivered it.
    pub overdue_us: i64,
    /// Sources (bit = source index) whose buffered data does not cover it yet.
    pub missing: u64,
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

/// Whether `role` is a privacy-sensitive source (voice chat, microphone; ADR-0013).
pub fn is_voice_role(role: AudioRole) -> bool {
    matches!(role, AudioRole::Voice | AudioRole::Microphone)
}

/// Whether a source of `role` contributes to the Mix track (ADR-0013: voice/mic only when
/// `include_voice_in_mix`).
pub fn role_in_mix(role: AudioRole, include_voice_in_mix: bool) -> bool {
    match role {
        AudioRole::Game => true,
        AudioRole::Voice | AudioRole::Microphone => include_voice_in_mix,
        AudioRole::Mix => false,
    }
}

/// Source roles to capture for `settings`, in canonical track order: enabled sources that end
/// up in at least one track (a voice/mic source that is neither mixed nor written to its own
/// track is not captured at all).
pub fn enabled_source_roles(settings: &AudioSettings) -> Vec<AudioRole> {
    [AudioRole::Game, AudioRole::Voice, AudioRole::Microphone]
        .into_iter()
        .filter(|r| source_settings(settings, *r).is_some_and(|s| s.enabled))
        .filter(|r| settings.separate_tracks || role_in_mix(*r, settings.include_voice_in_mix))
        .collect()
}

/// Whether switching a running engine from `old` to `new` needs a restart (new sources,
/// tracks, devices or encoder settings). Volume changes and — as long as the captured
/// sources stay the same — `include_voice_in_mix` are applied live with
/// [`AudioEngine::set_volumes`].
pub fn requires_restart(old: &AudioSettings, new: &AudioSettings) -> bool {
    enabled_source_roles(old) != enabled_source_roles(new)
        || old.separate_tracks != new.separate_tracks
        || old.sample_rate != new.sample_rate
        || old.bitrate_kbps != new.bitrate_kbps
        || old.voice_process_names != new.voice_process_names
        || old.game.device_id != new.game.device_id
        || old.voice.device_id != new.voice.device_id
        || old.microphone.device_id != new.microphone.device_id
        || old.allow_system_loopback_fallback != new.allow_system_loopback_fallback
}

fn target_gain(s: &AudioSourceSettings) -> f32 {
    if s.enabled && s.volume.is_finite() {
        s.volume.clamp(0.0, 2.0)
    } else {
        0.0
    }
}

/// Statistics of one capture source (input) of a role, e.g. one voice app (F-03d).
#[derive(Debug, Clone, PartialEq)]
pub struct InputStats {
    /// Has a stream to capture ([`SourceEvent::Attached`] / [`SourceEvent::Detached`]).
    pub attached: bool,
    /// Delivered a packet within the last second.
    pub active: bool,
    /// Pre-gain peak of the last block (dBFS).
    pub peak_dbfs: f32,
    pub drift_ppm: f64,
    pub adjust_ppm: f64,
    pub phase_error_us: f64,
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
    pub route: SourceRoute,
}

/// Per-role statistics for the UI and diagnostics. A role captured by several inputs (voice
/// apps, F-03d) reports sums of their counters, the largest buffer figures, the clock figures
/// (`drift_ppm`, `adjust_ppm`, `phase_error_us`) of its first active input, the widest route,
/// and every input in [`SourceStats::inputs`].
#[derive(Debug, Clone, PartialEq)]
pub struct SourceStats {
    pub role: AudioRole,
    /// Delivered a packet within the last second (any input).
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
    /// How the source is capturing (last [`SourceEvent::Route`]).
    pub route: SourceRoute,
    /// Frames of the role's own track (`separate_tracks`) the limiter turned down since
    /// start: the summed inputs times the gain went above −1 dBFS. 0 without an own track.
    pub track_limited_frames: u64,
    /// The role's inputs in push order (one per capture source).
    pub inputs: Vec<InputStats>,
}

/// Engine statistics snapshot.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct AudioStats {
    pub sources: Vec<SourceStats>,
    pub mix_peak_dbfs: f32,
    pub mix_rms_dbfs: f32,
    /// Lowest limiter gain on the mix since the previous snapshot (1.0 = not limiting).
    pub mix_limiter_min_gain: f32,
    /// Frames of the Mix track the limiter turned down since start (the summed sources went
    /// above −1 dBFS; nothing is clipped, but this many frames were made quieter).
    pub mix_limited_frames: u64,
    pub blocks_emitted: u64,
    pub frames_sent: u64,
    /// Encoded frames dropped because the consumer did not keep up (no room in the frame
    /// channel within [`EngineOptions::frame_send_timeout`]) or is gone.
    pub frames_dropped: u64,
    /// Times the engine thread woke up to poll its sources (m-19).
    pub engine_wakeups: u64,
    /// Capture time up to which audio has been emitted.
    pub emitted_until_us: i64,
    /// `now − emitted_until` at the last processing step.
    pub latency_us: i64,
    /// Blocks emitted because every source had delivered them (the other blocks of
    /// `blocks_emitted` went out at their deadline, with silence for the missing sources).
    pub ready_blocks: u64,
    /// Mean of `now − block end` at the emission of the `ready_blocks`, since start (T2.84):
    /// how long after its end a complete block reached the encoders. It is packet delivery
    /// (the packet that completes a block arrives after the block end) plus the engine
    /// thread's wake-up delay (scheduling; on Windows up to one timer tick for a timed
    /// wake-up). Does not affect `pts_us`.
    pub emit_lateness_mean_us: i64,
    /// Largest such lateness since start.
    pub emit_lateness_max_us: i64,
}

/// One capture source of a role: its own clock alignment (drift correction, resampling) and
/// timeline FIFO.
struct InputSlot {
    sync: SourceSync,
    fifo: TimelineFifo,
    /// Pre-gain level of the last block.
    level: Level,
    underruns: u64,
    errors: u64,
    last_packet_wall_us: Option<i64>,
    route: SourceRoute,
    /// Sources captured on an earlier, wider route, still buffered before `wide_until`.
    wide: SourceSet,
    wide_until: i64,
    /// Has a stream ([`SourceEvent::Detached`]): only an attached input holds up emission.
    attached: bool,
}

impl InputSlot {
    /// Sources the block starting at timeline index `cursor` may carry from this input.
    fn block_sources(&self, role: AudioRole, cursor: i64) -> SourceSet {
        let current = self.route.sources(role);
        if cursor < self.wide_until {
            current.union(self.wide)
        } else {
            current
        }
    }

    /// The block at `cursor` must wait for this input (up to the deadline).
    fn holds_up(&self, cursor: i64) -> bool {
        self.attached && !self.fifo.covers(cursor, BLOCK)
    }

    fn active(&self, now_us: i64) -> bool {
        self.last_packet_wall_us
            .is_some_and(|t| now_us - t < ACTIVE_WINDOW_US)
    }

    fn stats(&self, now_us: i64) -> InputStats {
        let st = self.sync.stats();
        InputStats {
            attached: self.attached,
            active: self.active(now_us),
            peak_dbfs: self.level.peak_dbfs(),
            drift_ppm: st.drift_ppm,
            adjust_ppm: st.adjust_ppm,
            phase_error_us: st.phase_error_us,
            underruns: self.underruns,
            late_frames: self.fifo.late_frames,
            overflow_frames: self.fifo.overflow_frames,
            silence_inserted_frames: st.silence_inserted_frames,
            dropped_input_frames: st.dropped_input_frames,
            discontinuities: st.discontinuities,
            reanchors: st.reanchors,
            packets: st.packets,
            buffered_frames: self.fifo.buffered_frames(),
            max_buffered_frames: self.fifo.max_buffered_frames,
            errors: self.errors,
            route: self.route,
        }
    }
}

/// One source role: its inputs are summed, then the role's gain is applied; the result goes
/// to the role's own track and/or the mix.
struct SourceSlot {
    role: AudioRole,
    /// At least one.
    inputs: Vec<InputSlot>,
    gain: GainRamp,
    track: Option<usize>,
    /// Post-gain level of the last block.
    level: Level,
}

/// The route a role reports for several inputs: the widest one (labels fail closed).
fn widest_route(inputs: &[InputStats]) -> SourceRoute {
    if inputs
        .iter()
        .any(|i| i.route == SourceRoute::SystemLoopback)
    {
        SourceRoute::SystemLoopback
    } else if !inputs.is_empty() && inputs.iter().all(|i| i.route == SourceRoute::Unavailable) {
        SourceRoute::Unavailable
    } else {
        SourceRoute::Direct
    }
}

struct Track {
    encoder: TrackEncoder,
    limiter: Limiter,
    buf: Vec<f32>,
    /// Sources in each of the last [`SOURCE_HISTORY_BLOCKS`] blocks, one byte per block (newest
    /// in the low byte): the AUs are stamped with their union (SEC-201, SEC-301).
    history: u64,
    /// Every source carried since start; stamped instead of the history when the encoder's
    /// delay is longer than the history (fail closed).
    ever: SourceSet,
    history_exact: bool,
}

impl Track {
    /// Record what the block about to be encoded carries and stamp the AUs it can produce.
    /// Allocation-free (a shift and a byte fold).
    fn stamp(&mut self, block: SourceSet) {
        self.history = (self.history << 8) | u64::from(block.bits());
        self.ever = self.ever.union(block);
        self.encoder.set_sources(if self.history_exact {
            history_sources(self.history)
        } else {
            self.ever
        });
    }
}

/// The single-threaded pipeline.
pub struct EngineCore {
    cfg: CoreConfig,
    epoch_us: i64,
    cursor: i64,
    deadline_frames: i64,
    /// One per role, in order of first appearance in `roles`.
    sources: Vec<SourceSlot>,
    /// Capture source index (order of `roles`) → (role slot, input of that slot).
    input_map: Vec<(usize, usize)>,
    /// Track 0 is the mix.
    tracks: Vec<Track>,
    mix_level: Level,
    /// ADR-0013: whether Voice/Microphone are added to the Mix track.
    include_voice_in_mix: bool,
    /// Metering windows since the last [`EngineCore::take_meters`]: index 0 = Mix, then one
    /// per source.
    meters: Vec<MeterWindow>,
    mix_limiter_min_gain: f32,
    blocks_emitted: u64,
    /// Blocks emitted with every source present, and the sum / maximum of their emission
    /// lateness (`now − end`, µs).
    ready_blocks: u64,
    ready_lateness_sum_us: i64,
    ready_lateness_max_us: i64,
    scratch: Vec<f32>,
    /// Second block buffer for summing the inputs of a role.
    input_scratch: Vec<f32>,
    last_now_us: i64,
}

impl EngineCore {
    /// Build the pipeline. `roles` lists the sources in the order packets will be pushed with
    /// [`EngineCore::push`]; normally [`enabled_source_roles`]. A role may be listed several
    /// times (F-03d: one capture source per voice app): its sources are aligned one by one and
    /// summed into one track.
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
            let priming = enc.info().priming_samples;
            let history_exact = priming.div_ceil(BLOCK as u32) + 2 <= SOURCE_HISTORY_BLOCKS;
            if !history_exact {
                tracing::warn!(
                    role = ?role,
                    priming,
                    "AAC encoder delay exceeds the source history: frames are stamped with every source carried since start"
                );
            }
            tracks.push(Track {
                encoder: TrackEncoder::new(role, enc, epoch_us, 0),
                limiter: Limiter::new(rate, LIMITER_THRESHOLD, LIMITER_RELEASE_SECS),
                buf: vec![0.0; BLOCK * 2],
                history: 0,
                ever: SourceSet::EMPTY,
                history_exact,
            });
            Ok(tracks.len() - 1)
        };
        make_track(AudioRole::Mix)?;
        let ramp = (GAIN_RAMP_SECS * rate as f64) as u32;
        let fifo_max = (cfg.fifo_max_us * rate as i64 / 1_000_000) as usize;
        let mut sources: Vec<SourceSlot> = Vec::new();
        let mut input_map = Vec::with_capacity(roles.len());
        for role in roles {
            let Some(s) = source_settings(settings, *role) else {
                return Err(AudioError::InvalidConfig(
                    "Mix is not a capture source".into(),
                ));
            };
            let input = InputSlot {
                sync: SourceSync::new(cfg.sync.clone(), epoch_us),
                fifo: TimelineFifo::new(0, fifo_max),
                level: Level::default(),
                underruns: 0,
                errors: 0,
                last_packet_wall_us: None,
                route: SourceRoute::Direct,
                wide: SourceSet::EMPTY,
                wide_until: i64::MIN,
                attached: true,
            };
            if let Some(slot) = sources.iter().position(|x| x.role == *role) {
                input_map.push((slot, sources[slot].inputs.len()));
                sources[slot].inputs.push(input);
                continue;
            }
            let track = if cfg.separate_tracks {
                Some(make_track(*role)?)
            } else {
                None
            };
            input_map.push((sources.len(), 0));
            sources.push(SourceSlot {
                role: *role,
                inputs: vec![input],
                gain: GainRamp::new(target_gain(s), ramp),
                track,
                level: Level::default(),
            });
        }
        let deadline_frames = cfg.deadline_us * rate as i64 / 1_000_000;
        let meters = vec![MeterWindow::default(); 1 + sources.len()];
        Ok(Self {
            cfg,
            epoch_us,
            cursor: 0,
            deadline_frames,
            sources,
            input_map,
            tracks,
            mix_level: Level::default(),
            include_voice_in_mix: settings.include_voice_in_mix,
            meters,
            mix_limiter_min_gain: 1.0,
            blocks_emitted: 0,
            ready_blocks: 0,
            ready_lateness_sum_us: 0,
            ready_lateness_max_us: 0,
            scratch: vec![0.0; BLOCK * 2],
            input_scratch: vec![0.0; BLOCK * 2],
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

    /// Update gains / enable flags of the running sources (ramped) and whether voice/mic are
    /// mixed into the Mix track (ADR-0013; takes effect at the next block).
    pub fn set_volumes(&mut self, settings: &AudioSettings) {
        self.include_voice_in_mix = settings.include_voice_in_mix;
        for s in &mut self.sources {
            if let Some(src) = source_settings(settings, s.role) {
                s.gain.set_target(target_gain(src));
            }
        }
    }

    /// Feed one packet of source `index` (order of `roles` given to [`EngineCore::new`]).
    /// `wall_us` is the capture-clock time at which the packet was received (activity tracking).
    pub fn push(&mut self, index: usize, pkt: &SourcePacket, wall_us: i64) {
        if let Some((_, s)) = self.input_mut(index) {
            s.sync.push(pkt, &mut s.fifo);
            s.last_packet_wall_us = Some(wall_us);
        }
    }

    /// Role and input state of capture source `index`.
    fn input_mut(&mut self, index: usize) -> Option<(AudioRole, &mut InputSlot)> {
        let &(slot, input) = self.input_map.get(index)?;
        let s = self.sources.get_mut(slot)?;
        Some((s.role, s.inputs.get_mut(input)?))
    }

    /// Source `index` now captures on `route` (SEC-301; call before pushing packets captured
    /// on it). Leaving a wider route keeps the wide label on the blocks that may still carry
    /// audio captured on it.
    pub fn set_route(&mut self, index: usize, route: SourceRoute) {
        let Some((role, s)) = self.input_mut(index) else {
            return;
        };
        let old = s.route.sources(role);
        if old != SourceSet::only(role) {
            s.wide = s.wide.union(old);
            s.wide_until = s.wide_until.max(s.sync.next_out() + ROUTE_TAIL_FRAMES);
        }
        s.route = route;
    }

    /// Source `index` has a stream (`true`, [`SourceEvent::Attached`]) or nothing to capture
    /// (`false`, [`SourceEvent::Detached`]): a detached source holds up no block and counts no
    /// underruns; what it buffered before is still mixed.
    pub fn set_attached(&mut self, index: usize, attached: bool) {
        if let Some((_, s)) = self.input_mut(index) {
            s.attached = attached;
        }
    }

    /// Record a source error for statistics.
    pub fn note_error(&mut self, index: usize) {
        if let Some((_, s)) = self.input_mut(index) {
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
                .flat_map(|s| &s.inputs)
                .all(|i| !i.holds_up(self.cursor));
            let overdue = now_idx - end >= self.deadline_frames;
            if !ready && !overdue {
                break;
            }
            if ready {
                let lateness = now_us - self.index_time_ceil(end);
                self.ready_blocks += 1;
                self.ready_lateness_sum_us = self.ready_lateness_sum_us.saturating_add(lateness);
                self.ready_lateness_max_us = self.ready_lateness_max_us.max(lateness);
            }
            self.mix_block(now_us, out)?;
        }
        Ok(())
    }

    /// When the block at the emission cursor can be emitted by [`EngineCore::process`]: from
    /// `end_us` once no source is `missing` it any more, and from `overdue_us` regardless
    /// (m-19: lets the engine thread sleep until then instead of polling).
    pub fn next_block(&self) -> NextBlock {
        let end = self.cursor + BLOCK as i64;
        let missing = self
            .input_map
            .iter()
            .enumerate()
            .filter(|(_, (s, k))| self.sources[*s].inputs[*k].holds_up(self.cursor))
            .fold(0u64, |m, (i, _)| m | source_bit(i));
        NextBlock {
            end_us: self.index_time_ceil(end),
            overdue_us: self.index_time_ceil(end + self.deadline_frames),
            missing,
        }
    }

    /// Earliest capture time whose [`EngineCore::now_index`] is at least `index`.
    fn index_time_ceil(&self, index: i64) -> i64 {
        let rate = i128::from(self.cfg.sample_rate);
        let n = i128::from(index) * 1_000_000;
        // Ceiling division (`rate` > 0).
        let us = -((-n).div_euclid(rate));
        self.epoch_us + us as i64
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
        let include_voice = self.include_voice_in_mix;
        let mut mixed = SourceSet::EMPTY;
        let cursor = self.cursor;
        for (i, s) in self.sources.iter_mut().enumerate() {
            // Sum the role's inputs (F-03d: several voice apps). The sum may exceed full
            // scale; the track and mix limiters below bring it back under −1 dBFS (counted in
            // the stats), there is no hard clipping.
            let mut carried = SourceSet::EMPTY;
            for (k, input) in s.inputs.iter_mut().enumerate() {
                let buf = if k == 0 {
                    &mut self.scratch
                } else {
                    &mut self.input_scratch
                };
                let present = input.fifo.read(cursor, buf);
                // Underrun: the input is streaming but its data for this block has not
                // arrived by the deadline (its production frontier is still before the block
                // end).
                let delivering = input
                    .last_packet_wall_us
                    .is_some_and(|t| now_us - t < UNDERRUN_WINDOW_US);
                if present < BLOCK
                    && input.attached
                    && delivering
                    && input.sync.next_out() < cursor + BLOCK as i64
                {
                    input.underruns += 1;
                }
                input.level = Level::measure(buf);
                if k > 0 {
                    for (a, b) in self.scratch.iter_mut().zip(&self.input_scratch) {
                        *a += *b;
                    }
                }
                carried = carried.union(input.block_sources(s.role, cursor));
            }
            s.gain.apply(&mut self.scratch);
            s.level = Level::measure(&self.scratch);
            if let Some(m) = self.meters.get_mut(i + 1) {
                m.add(&s.level, self.scratch.len());
            }
            if role_in_mix(s.role, include_voice) {
                mixed = mixed.union(carried);
                for (m, v) in mix.buf.iter_mut().zip(&self.scratch) {
                    *m += v;
                }
            }
            if let Some(t) = s.track {
                // Track indices ≥ 1 live in `rest`.
                if let Some(track) = rest.get_mut(t - 1) {
                    track.buf.copy_from_slice(&self.scratch);
                    track.stamp(carried);
                }
            }
        }
        mix.limiter.process(&mut mix.buf);
        self.mix_level = Level::measure(&mix.buf);
        if let Some(m) = self.meters.first_mut() {
            m.add(&self.mix_level, mix.buf.len());
        }
        self.mix_limiter_min_gain = self.mix_limiter_min_gain.min(mix.limiter.take_min_gain());
        // An AU emitted now can carry samples of the last few blocks (encoder delay + MDCT
        // overlap), so it is stamped with every source mixed into any of them.
        mix.stamp(mixed);
        mix.encoder.encode(&mix.buf, out)?;
        for t in rest {
            t.limiter.process(&mut t.buf);
            t.encoder.encode(&t.buf, out)?;
        }
        self.cursor += BLOCK as i64;
        self.blocks_emitted += 1;
        Ok(())
    }

    /// Roles of the metering windows: Mix, then the sources in push order.
    pub fn meter_roles(&self) -> Vec<AudioRole> {
        std::iter::once(AudioRole::Mix)
            .chain(self.sources.iter().map(|s| s.role))
            .collect()
    }

    /// Metering windows accumulated since the previous call (Mix first, then the sources in
    /// push order, see [`EngineCore::meter_roles`]); resets them.
    pub fn take_meters(&mut self) -> Vec<MeterWindow> {
        let n = self.meters.len();
        std::mem::replace(&mut self.meters, vec![MeterWindow::default(); n])
    }

    /// Statistics snapshot (resets the limiter min-gain window).
    pub fn stats(&mut self) -> AudioStats {
        let now = self.last_now_us;
        let sources = self
            .sources
            .iter()
            .map(|s| {
                let inputs: Vec<InputStats> = s.inputs.iter().map(|i| i.stats(now)).collect();
                let sum = |f: fn(&InputStats) -> u64| inputs.iter().map(f).sum::<u64>();
                let max = |f: fn(&InputStats) -> usize| inputs.iter().map(f).max().unwrap_or(0);
                // Clock figures: the first input delivering audio (else the first attached).
                let clock = inputs
                    .iter()
                    .find(|i| i.active)
                    .or_else(|| inputs.iter().find(|i| i.attached))
                    .or(inputs.first());
                SourceStats {
                    role: s.role,
                    active: inputs.iter().any(|i| i.active),
                    peak_dbfs: s.level.peak_dbfs(),
                    rms_dbfs: s.level.rms_dbfs(),
                    gain: s.gain.current(),
                    drift_ppm: clock.map_or(0.0, |i| i.drift_ppm),
                    adjust_ppm: clock.map_or(0.0, |i| i.adjust_ppm),
                    phase_error_us: clock.map_or(0.0, |i| i.phase_error_us),
                    underruns: sum(|i| i.underruns),
                    late_frames: sum(|i| i.late_frames),
                    overflow_frames: sum(|i| i.overflow_frames),
                    silence_inserted_frames: sum(|i| i.silence_inserted_frames),
                    dropped_input_frames: sum(|i| i.dropped_input_frames),
                    discontinuities: sum(|i| i.discontinuities),
                    reanchors: sum(|i| i.reanchors),
                    packets: sum(|i| i.packets),
                    buffered_frames: max(|i| i.buffered_frames),
                    max_buffered_frames: max(|i| i.max_buffered_frames),
                    errors: sum(|i| i.errors),
                    route: widest_route(&inputs),
                    track_limited_frames: s
                        .track
                        .and_then(|t| self.tracks.get(t))
                        .map_or(0, |t| t.limiter.limited_frames()),
                    inputs,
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
            mix_limited_frames: self
                .tracks
                .first()
                .map_or(0, |t| t.limiter.limited_frames()),
            blocks_emitted: self.blocks_emitted,
            frames_sent: 0,
            frames_dropped: 0,
            engine_wakeups: 0,
            emitted_until_us,
            latency_us: now - emitted_until_us,
            ready_blocks: self.ready_blocks,
            emit_lateness_mean_us: self
                .ready_lateness_sum_us
                .checked_div(self.ready_blocks as i64)
                .unwrap_or(0),
            emit_lateness_max_us: self.ready_lateness_max_us,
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
    /// Engine thread polling period, used only when a source is not event-driven
    /// ([`CaptureSource::set_waker`]); otherwise the thread sleeps until the next block can be
    /// emitted. Control messages ([`AudioEngine::set_volumes`], stop) wake it either way.
    pub poll_interval: Duration,
    /// How long the engine thread waits for room in a full frame channel before it drops
    /// encoded frames (`AudioStats::frames_dropped`); one budget per batch of frames, so a
    /// stalled consumer delays the engine by at most this much per step. Default 20 ms, just
    /// under one AAC frame (21.3 ms at 48 kHz).
    pub frame_send_timeout: Duration,
}

impl Default for EngineOptions {
    fn default() -> Self {
        Self {
            game_process: "RustClient.exe".into(),
            frame_queue: 1024,
            poll_interval: Duration::from_millis(5),
            frame_send_timeout: Duration::from_millis(20),
        }
    }
}

enum Control {
    Volumes(AudioSettings),
    Stop,
}

/// Capture-clock source used by the engine thread.
pub type ClockFn = Arc<dyn Fn() -> i64 + Send + Sync>;

/// Metering shared between the engine thread (accumulates) and the reader (takes).
#[derive(Debug, Clone, Default)]
struct SharedMeters {
    roles: Vec<AudioRole>,
    windows: Vec<MeterWindow>,
}

impl SharedMeters {
    fn merge(&mut self, windows: &[MeterWindow]) {
        if self.windows.len() != windows.len() {
            self.windows = vec![MeterWindow::default(); windows.len()];
        }
        for (a, b) in self.windows.iter_mut().zip(windows) {
            a.merge(b);
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// Threaded audio engine.
pub struct AudioEngine {
    track_configs: Vec<AudioTrackConfig>,
    priming: Vec<u32>,
    epoch_us: i64,
    frames: Receiver<EncodedAudioFrame>,
    errors: Receiver<RecorderError>,
    control: Sender<Control>,
    wake: Arc<WakeHub>,
    stats: Arc<Mutex<AudioStats>>,
    meters: Arc<Mutex<SharedMeters>>,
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
        let meters = Arc::new(Mutex::new(SharedMeters {
            roles: core.meter_roles(),
            windows: core.take_meters(),
        }));
        let meters_thread = Arc::clone(&meters);
        let wake = Arc::new(WakeHub::default());
        let wake_thread = Arc::clone(&wake);
        let thread = std::thread::Builder::new()
            .name("csl-audio-engine".into())
            .spawn(move || {
                engine_thread(
                    core,
                    sources,
                    EngineIo {
                        frames: FrameSender::new(frame_tx, options.frame_send_timeout),
                        control: control_rx,
                        wake: wake_thread,
                    },
                    Published {
                        errors: error_tx,
                        stats: stats_thread,
                        meters: meters_thread,
                    },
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
            wake,
            stats,
            meters,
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
    /// If the consumer falls behind for longer than [`EngineOptions::frame_send_timeout`],
    /// new frames are dropped (`AudioStats::frames_dropped`).
    pub fn frames(&self) -> &Receiver<EncodedAudioFrame> {
        &self.frames
    }

    /// Move the frame receiver out of the engine, e.g. to a dedicated consumer thread (the
    /// engine itself is not `Sync`). The receiver yields every frame including the encoder
    /// flush at [`AudioEngine::stop`] and disconnects once the engine thread has ended.
    /// Afterwards [`AudioEngine::frames`] returns an empty, disconnected receiver.
    pub fn take_frames(&mut self) -> Receiver<EncodedAudioFrame> {
        let (_, empty) = mpsc::sync_channel(0);
        std::mem::replace(&mut self.frames, empty)
    }

    /// Recoverable/unrecoverable errors reported since the last call.
    pub fn take_errors(&self) -> Vec<RecorderError> {
        self.errors.try_iter().collect()
    }

    /// Live update of per-source volume / enable flags (smoothed, no restart).
    pub fn set_volumes(&self, settings: &AudioSettings) -> Result<()> {
        self.control
            .send(Control::Volumes(settings.clone()))
            .map_err(|_| AudioError::NotRunning)?;
        self.wake.notify(true, 0);
        Ok(())
    }

    pub fn stats(&self) -> AudioStats {
        lock(&self.stats).clone()
    }

    /// Per-source meters for the recorder status / UI VU meters (F-03b): Mix first, then the
    /// captured sources in track order. Levels are the peak and RMS over everything mixed
    /// since the previous call (the window is reset; if no block was mixed in between, the
    /// last block's levels are repeated). `connected` = the source delivered audio within the
    /// last second (Mix: any source did).
    pub fn source_status(&self) -> Vec<AudioSourceStatus> {
        let stats = self.stats();
        let (roles, windows) = {
            let mut m = lock(&self.meters);
            let n = m.windows.len();
            let w = std::mem::replace(&mut m.windows, vec![MeterWindow::default(); n]);
            (m.roles.clone(), w)
        };
        let any_active = stats.sources.iter().any(|s| s.active);
        roles
            .iter()
            .enumerate()
            .map(|(i, role)| {
                let window = windows.get(i).copied().unwrap_or_default();
                let src = i.checked_sub(1).and_then(|j| stats.sources.get(j));
                let (last_rms, last_peak) = match src {
                    Some(s) => (s.rms_dbfs, s.peak_dbfs),
                    None => (stats.mix_rms_dbfs, stats.mix_peak_dbfs),
                };
                let (level_db, peak_db) = if window.is_empty() {
                    (last_rms, last_peak)
                } else {
                    (window.rms_dbfs(), window.peak_dbfs())
                };
                AudioSourceStatus {
                    role: *role,
                    level_db,
                    peak_db,
                    drift_ppm: src.map_or(0.0, |s| s.drift_ppm as f32),
                    connected: src.map_or(any_active, |s| s.active),
                }
            })
            .collect()
    }

    /// How the Game source is capturing (SEC-301): process loopback, the opt-in system-loopback
    /// fallback, or nothing. `None` when no Game source is running.
    pub fn game_audio_mode(&self) -> Option<GameAudioMode> {
        lock(&self.stats)
            .sources
            .iter()
            .find(|s| s.role == AudioRole::Game)
            .map(|s| s.route.game_audio_mode())
    }

    /// Stop capture, flush the encoders (remaining frames are delivered to `frames()` if
    /// there is room within [`EngineOptions::frame_send_timeout`]) and return the final
    /// statistics.
    pub fn stop(mut self) -> AudioStats {
        self.shutdown();
        self.stats()
    }

    fn shutdown(&mut self) {
        let _ = self.control.send(Control::Stop);
        self.wake.notify(true, 0);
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

/// State the engine thread publishes for readers.
struct Published {
    errors: Sender<RecorderError>,
    stats: Arc<Mutex<AudioStats>>,
    meters: Arc<Mutex<SharedMeters>>,
}

/// Hands encoded frames to the consumer over the bounded frame channel (m-19): when the
/// channel is full it waits for room, up to `timeout` per batch, before dropping frames.
struct FrameSender {
    tx: SyncSender<EncodedAudioFrame>,
    timeout: Duration,
    sent: u64,
    dropped: u64,
}

impl FrameSender {
    fn new(tx: SyncSender<EncodedAudioFrame>, timeout: Duration) -> Self {
        Self {
            tx,
            timeout,
            sent: 0,
            dropped: 0,
        }
    }

    /// Send (or count as dropped) every frame of `frames`, in order. Blocks at most `timeout`
    /// in total; once the budget is spent the rest of the batch is only sent if there is room.
    /// A disconnected consumer drops at once.
    fn send_all(&mut self, frames: &mut Vec<EncodedAudioFrame>) {
        let mut deadline: Option<Instant> = None;
        for mut frame in frames.drain(..) {
            loop {
                match self.tx.try_send(frame) {
                    Ok(()) => {
                        self.sent += 1;
                        break;
                    }
                    Err(TrySendError::Disconnected(_)) => {
                        self.dropped += 1;
                        break;
                    }
                    Err(TrySendError::Full(back)) => {
                        let now = Instant::now();
                        let until = *deadline.get_or_insert(now + self.timeout);
                        if now >= until {
                            self.dropped += 1;
                            break;
                        }
                        frame = back;
                        std::thread::sleep((until - now).min(SEND_RETRY));
                    }
                }
            }
        }
    }
}

/// Channels the engine thread works with.
struct EngineIo {
    frames: FrameSender,
    control: Receiver<Control>,
    wake: Arc<WakeHub>,
}

fn engine_thread(
    mut core: EngineCore,
    mut sources: Vec<Box<dyn CaptureSource>>,
    io: EngineIo,
    published: Published,
    options: EngineOptions,
    clock: ClockFn,
) {
    let EngineIo {
        frames: mut sender,
        control: control_rx,
        wake,
    } = io;
    let mut events = Vec::new();
    let mut frames = Vec::new();
    let mut wakeups = 0u64;
    let mut last_stats = clock();
    // m-19: sleep until the next block can be emitted when every source wakes the engine
    // itself; otherwise poll (sources that only produce data inside `poll`).
    let mut event_driven = true;
    for (i, src) in sources.iter_mut().enumerate() {
        let waker = SourceWaker {
            hub: Arc::clone(&wake),
            bit: source_bit(i),
        };
        event_driven &= src.set_waker(waker);
    }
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
        let mut route_changed = false;
        for (i, src) in sources.iter_mut().enumerate() {
            src.poll(&mut events);
            for ev in events.drain(..) {
                match ev {
                    SourceEvent::Packet(p) => {
                        core.push(i, &p, now);
                        src.recycle(p.samples);
                    }
                    SourceEvent::Error(e) => {
                        tracing::warn!(role = ?src.role(), error = %e, "audio source error");
                        core.note_error(i);
                        let _ = published.errors.send(e.to_recorder_error());
                    }
                    SourceEvent::Route(route) => {
                        tracing::info!(role = ?src.role(), ?route, "audio source route");
                        core.set_route(i, route);
                        route_changed = true;
                    }
                    SourceEvent::Attached => {
                        tracing::debug!(role = ?src.role(), source = i, "audio source attached");
                        core.set_attached(i, true);
                    }
                    SourceEvent::Detached => {
                        tracing::debug!(role = ?src.role(), source = i, "audio source detached");
                        core.set_attached(i, false);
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
            let _ = published.errors.send(e.to_recorder_error());
            stopping = true;
        }
        sender.send_all(&mut frames);
        // A route change is published at once: the desktop warns while game audio is captured
        // from the whole output device (SEC-301).
        if stopping || route_changed || now - last_stats >= STATS_INTERVAL_US {
            last_stats = now;
            let mut snapshot = core.stats();
            snapshot.frames_sent = sender.sent;
            snapshot.frames_dropped = sender.dropped;
            snapshot.engine_wakeups = wakeups;
            *lock(&published.stats) = snapshot;
            let windows = core.take_meters();
            lock(&published.meters).merge(&windows);
        }
        if !stopping {
            if event_driven {
                wake.wait_event_driven(&core.next_block(), last_stats + STATS_INTERVAL_US, &clock);
            } else {
                wake.wait_polling(options.poll_interval);
            }
            wakeups += 1;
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

    /// DC source levels per role for the ADR-0013 tests.
    fn dc_level(role: AudioRole) -> f32 {
        match role {
            AudioRole::Game => 0.1,
            AudioRole::Voice => 0.2,
            AudioRole::Microphone => 0.3,
            AudioRole::Mix => 0.0,
        }
    }

    /// Run `blocks` of DC input through a core; returns the decoded PCM per output role.
    fn run_dc(
        core: &mut EngineCore,
        roles: &[AudioRole],
        from: i64,
        to: i64,
    ) -> Vec<EncodedAudioFrame> {
        let mut frames = Vec::new();
        for k in from..to {
            for (i, role) in roles.iter().enumerate() {
                let pkt = SourcePacket {
                    sample_rate: 48_000,
                    samples: vec![dc_level(*role); 960],
                    timestamp_us: k * 10_000,
                    device_position: Some(k as u64 * 480),
                    discontinuity: false,
                };
                core.push(i, &pkt, k * 10_000 + 10_000);
            }
            core.process(k * 10_000 + 10_000, &mut frames).unwrap();
        }
        frames
    }

    fn steady(frames: &[EncodedAudioFrame], role: AudioRole) -> f32 {
        let pcm: Vec<f32> = frames
            .iter()
            .filter(|f| f.role == role)
            .flat_map(|f| PcmTestEncoder::decode(&f.data))
            .collect();
        assert!(pcm.len() > 40_000, "{role:?}: {} samples", pcm.len());
        // Middle of the run, after the resampler start-up transient.
        let mid = &pcm[pcm.len() / 2..pcm.len() / 2 + 2_000];
        let v = mid[0];
        assert!(
            mid.iter().all(|x| (x - v).abs() < 1e-3),
            "{role:?} not steady"
        );
        v
    }

    #[test]
    fn adr0013_voice_and_mic_are_kept_out_of_the_mix_by_default() {
        let mut s = settings();
        s.include_voice_in_mix = false;
        let roles = enabled_source_roles(&s);
        assert_eq!(
            roles,
            [AudioRole::Game, AudioRole::Voice, AudioRole::Microphone]
        );
        let cfg = CoreConfig::from_settings(&s).unwrap();
        let factory = PcmTestEncoderFactory { priming: 0 };
        let mut core = EngineCore::new(cfg, &s, &roles, &factory, 0).unwrap();
        let frames = run_dc(&mut core, &roles, 0, 100);
        // Mix = game only; voice/mic only in their own tracks.
        assert!((steady(&frames, AudioRole::Mix) - 0.1).abs() < 1e-3);
        assert!((steady(&frames, AudioRole::Game) - 0.1).abs() < 1e-3);
        assert!((steady(&frames, AudioRole::Voice) - 0.2).abs() < 1e-3);
        assert!((steady(&frames, AudioRole::Microphone) - 0.3).abs() < 1e-3);
        let meters = core.take_meters();
        assert_eq!(core.meter_roles()[0], AudioRole::Mix);
        // Peaks include the resampler's start-up ringing on the DC step (< 15 %).
        assert!(
            (0.099..0.115).contains(&meters[0].peak),
            "mix meter = mix content: {:?}",
            meters[0]
        );
        assert!(
            (0.299..0.345).contains(&meters[3].peak),
            "mic meter {:?}",
            meters[3]
        );
        assert!(core.take_meters().iter().all(|m| m.is_empty()), "reset");

        // Opt in live: voice and mic join the mix (after the 20 ms gain/flag change).
        s.include_voice_in_mix = true;
        core.set_volumes(&s);
        let frames = run_dc(&mut core, &roles, 100, 200);
        assert!((steady(&frames, AudioRole::Mix) - 0.6).abs() < 1e-3);
        assert!((steady(&frames, AudioRole::Voice) - 0.2).abs() < 1e-3);
    }

    /// Peak |sample| of one PCM-test AU.
    fn au_peak(f: &EncodedAudioFrame) -> f32 {
        PcmTestEncoder::decode(&f.data)
            .into_iter()
            .fold(0.0f32, |m, v| m.max(v.abs()))
    }

    /// SEC-201: every Mix AU is stamped with the sources mixed into it, including across a
    /// live "voice in the mix" toggle and the encoder delay; separate tracks carry their role.
    #[test]
    fn mix_frames_are_stamped_with_the_sources_mixed_into_them() {
        let mut s = settings();
        s.include_voice_in_mix = false;
        let roles = enabled_source_roles(&s);
        let cfg = CoreConfig::from_settings(&s).unwrap();
        // 1024 samples of delay, like MF AAC: an AU carries the previous block's samples.
        let factory = PcmTestEncoderFactory { priming: 1024 };
        let mut core = EngineCore::new(cfg, &s, &roles, &factory, 0).unwrap();
        let mut frames = run_dc(&mut core, &roles, 0, 100);
        s.include_voice_in_mix = true;
        core.set_volumes(&s);
        frames.extend(run_dc(&mut core, &roles, 100, 200));
        s.include_voice_in_mix = false;
        core.set_volumes(&s);
        frames.extend(run_dc(&mut core, &roles, 200, 300));
        core.finish(3_000_000, &mut frames).unwrap();

        for f in frames.iter().filter(|f| f.role != AudioRole::Mix) {
            assert_eq!(f.sources, SourceSet::only(f.role), "{:?}", f.role);
        }
        let mix: Vec<&EncodedAudioFrame> =
            frames.iter().filter(|f| f.role == AudioRole::Mix).collect();
        let all = SourceSet::from_iter(AudioRole::SOURCES);
        // Truthful: an AU whose samples carry voice/mic (game alone is 0.1) says so.
        let mut with_voice = 0;
        for (i, f) in mix.iter().enumerate() {
            assert!(f.sources.contains(AudioRole::Game), "AU {i}");
            if au_peak(f) > 0.15 {
                with_voice += 1;
                assert_eq!(
                    f.sources, all,
                    "AU {i} carries voice but is stamped {:?}",
                    f.sources
                );
            }
        }
        assert!(with_voice > 30, "{with_voice} AUs with voice");
        // Not sticky: game only before the opt-in and again soon after the opt-out.
        let game = SourceSet::only(AudioRole::Game);
        assert!(mix[..40].iter().all(|f| f.sources == game));
        assert!(mix[mix.len() - 40..].iter().all(|f| f.sources == game));
        let stamped = mix.iter().filter(|f| f.sources.contains_private()).count();
        assert!(
            stamped <= with_voice + 2 * SOURCE_HISTORY_BLOCKS as usize,
            "{stamped} stamped vs {with_voice} carrying voice"
        );

        // An encoder delay longer than the history: fail closed (stamp everything ever mixed).
        let mut s = settings();
        s.include_voice_in_mix = true;
        let cfg = CoreConfig::from_settings(&s).unwrap();
        let factory = PcmTestEncoderFactory { priming: 10 * 1024 };
        let mut core = EngineCore::new(cfg, &s, &roles, &factory, 0).unwrap();
        let _ = run_dc(&mut core, &roles, 0, 20);
        s.include_voice_in_mix = false;
        core.set_volumes(&s);
        let later = run_dc(&mut core, &roles, 20, 200);
        assert!(
            later
                .iter()
                .filter(|f| f.role == AudioRole::Mix)
                .all(|f| f.sources == all)
        );
    }

    /// SEC-301: a source on system loopback (the whole output device) is labelled
    /// `{Game, Voice}` in its own track and in the Mix, from the first block that can hold
    /// audio captured on that route to the last one, across the encoder delay; and it is not
    /// sticky once the source is back on process loopback.
    #[test]
    fn system_loopback_frames_are_stamped_as_voice_and_not_sticky() {
        // Privacy defaults: game only, voice and microphone off, separate tracks.
        let s = AudioSettings::default();
        let roles = enabled_source_roles(&s);
        assert_eq!(roles, [AudioRole::Game]);
        let cfg = CoreConfig::from_settings(&s).unwrap();
        let factory = PcmTestEncoderFactory { priming: 1024 };
        let mut core = EngineCore::new(cfg, &s, &roles, &factory, 0).unwrap();
        let feed = |core: &mut EngineCore, from: i64, to: i64, level: f32| {
            let mut out = Vec::new();
            for k in from..to {
                let pkt = SourcePacket {
                    sample_rate: 48_000,
                    samples: vec![level; 960],
                    timestamp_us: k * 10_000,
                    device_position: Some(k as u64 * 480),
                    discontinuity: false,
                };
                core.push(0, &pkt, k * 10_000 + 10_000);
                core.process(k * 10_000 + 10_000, &mut out).unwrap();
            }
            out
        };
        // Process loopback (game alone: 0.1), then the fallback (whole device: 0.5), then
        // process loopback again.
        let mut frames = feed(&mut core, 0, 100, 0.1);
        core.set_route(0, SourceRoute::SystemLoopback);
        assert_eq!(core.stats().sources[0].route, SourceRoute::SystemLoopback);
        frames.extend(feed(&mut core, 100, 200, 0.5));
        core.set_route(0, SourceRoute::Direct);
        frames.extend(feed(&mut core, 200, 400, 0.1));
        core.finish(4_000_000, &mut frames).unwrap();

        let game = SourceSet::only(AudioRole::Game);
        let loopback = SourceSet::from_iter([AudioRole::Game, AudioRole::Voice]);
        for role in [AudioRole::Game, AudioRole::Mix] {
            let track: Vec<&EncodedAudioFrame> = frames.iter().filter(|f| f.role == role).collect();
            assert!(track.len() > 180, "{role:?}: {}", track.len());
            // Truthful: every AU holding system-loopback samples says it may carry voice.
            let mut carrying = 0;
            for (i, f) in track.iter().enumerate() {
                assert!(
                    f.sources == game || f.sources == loopback,
                    "{role:?} AU {i}"
                );
                if au_peak(f) > 0.15 {
                    carrying += 1;
                    assert_eq!(
                        f.sources, loopback,
                        "{role:?} AU {i} carries loopback audio"
                    );
                }
            }
            assert!(
                carrying > 40,
                "{role:?}: {carrying} AUs with loopback audio"
            );
            // Not sticky: game only before the switch and again after the tail has left.
            assert!(track[..40].iter().all(|f| f.sources == game), "{role:?}");
            assert!(
                track[track.len() - 40..].iter().all(|f| f.sources == game),
                "{role:?}"
            );
            let labelled = track.iter().filter(|f| f.sources == loopback).count();
            let slack =
                2 * SOURCE_HISTORY_BLOCKS as usize + (ROUTE_TAIL_FRAMES as usize / BLOCK) + 4;
            assert!(
                labelled <= carrying + slack,
                "{role:?}: {labelled} labelled vs {carrying} carrying"
            );
        }
        assert_eq!(core.stats().sources[0].route, SourceRoute::Direct);
    }

    /// A WASAPI-like fake: reports system loopback before its first packet, as
    /// `win::capture` does when the opt-in fallback is in use.
    struct SystemLoopbackFake {
        tone: ToneSource,
        reported: bool,
    }

    impl CaptureSource for SystemLoopbackFake {
        fn role(&self) -> AudioRole {
            self.tone.role
        }
        fn poll(&mut self, out: &mut Vec<SourceEvent>) {
            if !std::mem::replace(&mut self.reported, true) {
                out.push(SourceEvent::Route(SourceRoute::SystemLoopback));
            }
            self.tone.poll(out);
        }
    }

    /// SEC-301 through the threaded engine: the Game and Mix frames of a source on system
    /// loopback are stamped `{Game, Voice}` from the first one, and the engine reports the
    /// mode for `RecorderStatus.game_audio_mode`.
    #[test]
    fn threaded_engine_labels_a_system_loopback_source_and_reports_the_mode() {
        let base = std::time::Instant::now();
        let clock: ClockFn = Arc::new(move || 5_000_000 + base.elapsed().as_micros() as i64);
        let s = AudioSettings::default();
        let source = SystemLoopbackFake {
            tone: ToneSource {
                role: AudioRole::Game,
                clock: Arc::clone(&clock),
                next_frame: 0,
                start_us: clock(),
                amp: 0.2,
            },
            reported: false,
        };
        let mut engine = AudioEngine::start_with(
            &s,
            vec![Box::new(source)],
            Box::new(PcmTestEncoderFactory { priming: 1024 }),
            EngineOptions {
                frame_queue: 1 << 16,
                ..EngineOptions::default()
            },
            Arc::clone(&clock),
        )
        .unwrap();
        let rx = engine.take_frames();
        let mut frames: Vec<EncodedAudioFrame> = Vec::new();
        wait_for("system loopback reported", || {
            (engine.game_audio_mode() == Some(GameAudioMode::SystemLoopback)).then_some(())
        });
        wait_for("game frames", || {
            frames.extend(rx.try_iter());
            (frames.iter().filter(|f| f.role == AudioRole::Game).count() >= 20).then_some(())
        });
        engine.stop();
        frames.extend(rx.try_iter());
        let loopback = SourceSet::from_iter([AudioRole::Game, AudioRole::Voice]);
        for role in [AudioRole::Mix, AudioRole::Game] {
            let track: Vec<&EncodedAudioFrame> = frames.iter().filter(|f| f.role == role).collect();
            assert!(!track.is_empty(), "{role:?}");
            assert!(
                track.iter().all(|f| f.sources == loopback),
                "{role:?}: {:?}",
                track.iter().map(|f| f.sources).collect::<Vec<_>>()
            );
        }
    }

    /// A source that never reports a route captures only its own role (process loopback, an
    /// input endpoint), and an engine without a Game source reports no game audio mode.
    #[test]
    fn sources_default_to_the_direct_route() {
        let s = settings();
        let roles = enabled_source_roles(&s);
        let cfg = CoreConfig::from_settings(&s).unwrap();
        let factory = PcmTestEncoderFactory { priming: 0 };
        let mut core = EngineCore::new(cfg, &s, &roles, &factory, 0).unwrap();
        assert!(
            core.stats()
                .sources
                .iter()
                .all(|s| s.route == SourceRoute::Direct)
        );
        let clock: ClockFn = Arc::new(|| 0);
        let mic_only = AudioEngine::start_with(
            &s,
            vec![Box::new(ToneSource {
                role: AudioRole::Microphone,
                clock: Arc::clone(&clock),
                next_frame: 0,
                start_us: 0,
                amp: 0.2,
            })],
            Box::new(PcmTestEncoderFactory { priming: 0 }),
            EngineOptions::default(),
            clock,
        )
        .unwrap();
        assert_eq!(mic_only.game_audio_mode(), None);
        mic_only.stop();
    }

    #[test]
    fn adr0013_track_layout_and_capture_set() {
        let mut s = settings();
        s.include_voice_in_mix = false;
        // Voice disabled: no Voice track, not captured.
        s.voice.enabled = false;
        assert_eq!(
            enabled_source_roles(&s),
            [AudioRole::Game, AudioRole::Microphone]
        );
        // Single-track recordings never capture voice/mic unless they go into the mix.
        s.voice.enabled = true;
        s.separate_tracks = false;
        assert_eq!(enabled_source_roles(&s), [AudioRole::Game]);
        s.include_voice_in_mix = true;
        assert_eq!(
            enabled_source_roles(&s),
            [AudioRole::Game, AudioRole::Voice, AudioRole::Microphone]
        );
        // Defaults (ADR-0013): game only.
        assert_eq!(
            enabled_source_roles(&AudioSettings::default()),
            [AudioRole::Game]
        );
        assert!(!role_in_mix(AudioRole::Voice, false));
        assert!(role_in_mix(AudioRole::Game, false));
    }

    #[test]
    fn restart_classification() {
        let a = settings();
        let mut b = a.clone();
        b.game.volume = 0.5;
        b.microphone.volume = 1.5;
        assert!(!requires_restart(&a, &b), "volumes are live");
        b.include_voice_in_mix = false;
        assert!(
            !requires_restart(&a, &b),
            "mix inclusion is live with separate tracks"
        );
        b.voice.enabled = false;
        assert!(requires_restart(&a, &b), "source set changed");
        let mut c = a.clone();
        c.microphone.device_id = Some("{mic}".into());
        assert!(requires_restart(&a, &c));
        let mut d = a.clone();
        d.separate_tracks = false;
        d.include_voice_in_mix = false;
        assert!(requires_restart(&a, &d));
        let mut e = a.clone();
        e.bitrate_kbps = 128;
        assert!(requires_restart(&a, &e));
        // SEC-301: the Game capture route is chosen when the source starts.
        let mut f = a.clone();
        f.allow_system_loopback_fallback = true;
        assert!(requires_restart(&a, &f), "fallback opt-in/out restarts");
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

    /// Poll `cond` every few ms until it holds; panics with `what` after a generous deadline.
    /// F-44: the threaded test waits for observable conditions instead of sleeping a fixed
    /// time and counting frames, so CPU starvation only slows it down. The deadline only
    /// bounds a genuine hang: the slowest of 30 runs on 4 cores with 4 busy-loop hogs, the
    /// rest of the suite and other workspace builds running took 54 s.
    fn wait_for<T>(what: &str, mut cond: impl FnMut() -> Option<T>) -> T {
        const DEADLINE: Duration = Duration::from_secs(180);
        let start = std::time::Instant::now();
        loop {
            if let Some(v) = cond() {
                return v;
            }
            assert!(start.elapsed() < DEADLINE, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(5));
        }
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
        let mut engine = AudioEngine::start_with(
            &s,
            sources,
            Box::new(PcmTestEncoderFactory { priming: 0 }),
            // Room for minutes of frames: a starved test thread must not cause drops.
            EngineOptions {
                frame_queue: 1 << 16,
                ..EngineOptions::default()
            },
            Arc::clone(&clock),
        )
        .unwrap();
        assert_eq!(engine.track_configs().len(), 4);
        // Own the receiver so the encoder flush at `stop` is received too.
        let rx = engine.take_frames();
        let mut frames: Vec<EncodedAudioFrame> = Vec::new();
        let mix_peaks = |frames: &[EncodedAudioFrame]| -> Vec<f32> {
            let mut mix: Vec<&EncodedAudioFrame> =
                frames.iter().filter(|f| f.role == AudioRole::Mix).collect();
            mix.sort_by_key(|f| f.pts_us);
            mix.into_iter().map(au_peak).collect()
        };

        // 1. Meters: every source connected and at the tone's level (0.2 sine: peak −14 dBFS,
        //    RMS −17 dBFS; the in-phase mix of three is louder). Windows that straddle the
        //    start-up are skipped; the first steady window is checked in full.
        let meters = wait_for("steady meters", || {
            frames.extend(rx.try_iter());
            let m = engine.source_status();
            (m.len() == 4 && m.iter().all(|m| m.connected && m.level_db > -18.0)).then_some(m)
        });
        let roles: Vec<AudioRole> = meters.iter().map(|m| m.role).collect();
        assert_eq!(
            roles,
            [
                AudioRole::Mix,
                AudioRole::Game,
                AudioRole::Voice,
                AudioRole::Microphone
            ]
        );
        for m in &meters {
            assert!(m.peak_db > -15.0 && m.peak_db <= 0.0, "{m:?}");
            assert!(m.level_db < m.peak_db, "{m:?}");
            assert!(m.drift_ppm.abs() < 1_000.0, "{m:?}");
        }
        // 2. Three in-phase 0.2 tones → ≈0.6 in the Mix.
        wait_for("loud mix frames", || {
            frames.extend(rx.try_iter());
            (mix_peaks(&frames).iter().filter(|p| **p > 0.5).count() >= 10).then_some(())
        });

        // 3. Live volume change without restart: the Mix goes silent.
        let mut silenced = settings();
        silenced.game.volume = 0.0;
        silenced.voice.enabled = false;
        silenced.microphone.volume = 0.0;
        engine.set_volumes(&silenced).unwrap();
        wait_for("silent mix frames", || {
            frames.extend(rx.try_iter());
            let p = mix_peaks(&frames);
            (p.len() >= 5 && p[p.len() - 5..].iter().all(|v| *v == 0.0)).then_some(())
        });
        let live = wait_for("all sources active with low latency", || {
            frames.extend(rx.try_iter());
            let st = engine.stats();
            (st.sources.len() == 3
                && st.sources.iter().all(|s| s.active && s.packets > 0)
                && st.latency_us < 500_000)
                .then_some(st)
        });
        assert_eq!(live.sources.len(), 3);

        // 4. Stop: the flush is delivered, nothing was dropped, the Mix is gap-free.
        let receiver_frames = engine.stop();
        frames.extend(rx.try_iter());
        assert!(receiver_frames.frames_sent > 0, "{receiver_frames:?}");
        assert_eq!(receiver_frames.frames_dropped, 0);
        frames.sort_by_key(|f| f.pts_us);
        let mix: Vec<&EncodedAudioFrame> =
            frames.iter().filter(|f| f.role == AudioRole::Mix).collect();
        for w in mix.windows(2) {
            assert_eq!(w[0].pts_us + w[0].duration_us, w[1].pts_us);
        }
        assert_eq!(au_peak(mix[mix.len() - 1]), 0.0);
        // SEC-201: voice is mixed in (`include_voice_in_mix`), so every Mix AU says so.
        let all = SourceSet::from_iter(AudioRole::SOURCES);
        assert!(mix.iter().all(|f| f.sources == all));
        assert!(
            frames
                .iter()
                .filter(|f| f.role != AudioRole::Mix)
                .all(|f| f.sources == SourceSet::only(f.role))
        );
    }

    // ---- m-19: event-driven engine thread, bounded-wait frame send, buffer reuse ----

    /// `next_block` names the exact capture times at which `process` emits the pending block:
    /// from `end_us` once nothing is missing, from `overdue_us` regardless.
    #[test]
    fn next_block_matches_process_emission_times() {
        let s = AudioSettings::default();
        let roles = [AudioRole::Game, AudioRole::Microphone];
        let cfg = CoreConfig::from_settings(&s).unwrap();
        let factory = PcmTestEncoderFactory { priming: 0 };
        let epoch = 1_000_000;
        let mut core = EngineCore::new(cfg, &s, &roles, &factory, epoch).unwrap();
        let packet = |k: i64| SourcePacket {
            sample_rate: 48_000,
            samples: vec![0.1; 960],
            timestamp_us: epoch + k * 10_000,
            device_position: Some(k as u64 * 480),
            discontinuity: false,
        };
        let mut out = Vec::new();
        let mut step = |core: &mut EngineCore, now_us: i64| -> u64 {
            let before = core.blocks_emitted;
            core.process(now_us, &mut out).unwrap();
            core.blocks_emitted - before
        };
        let nb = core.next_block();
        // Block 0 ends at 1024 / 48 kHz = 21 333.3 µs; overdue 150 ms (7 200 frames) later.
        assert_eq!(nb.end_us, epoch + 21_334);
        assert_eq!(nb.overdue_us, epoch + 171_334);
        assert_eq!(nb.missing, 0b11);
        // Only the Game source delivers: the Microphone is missing until the deadline.
        for k in 0..20 {
            core.push(0, &packet(k), epoch + k * 10_000);
        }
        let nb = core.next_block();
        assert_eq!(nb.missing, 0b10);
        assert_eq!(step(&mut core, nb.end_us), 0);
        assert_eq!(step(&mut core, nb.overdue_us - 1), 0);
        assert_eq!(step(&mut core, nb.overdue_us), 1);
        // Both deliver: each next block goes out at its end, not a microsecond earlier.
        let first = core.next_block();
        for k in 0..40 {
            core.push(1, &packet(k), epoch + k * 10_000);
        }
        for k in 20..40 {
            core.push(0, &packet(k), epoch + k * 10_000);
        }
        let mut nb = core.next_block();
        assert_eq!(
            nb,
            NextBlock {
                missing: 0,
                ..first
            }
        );
        // Catch up to block 1 (already past its end), then step block by block.
        assert_eq!(step(&mut core, nb.end_us - 1), 0);
        while nb.missing == 0 && nb.end_us < epoch + 300_000 {
            assert_eq!(step(&mut core, nb.end_us - 1), 0, "early at {}", nb.end_us);
            assert_eq!(step(&mut core, nb.end_us), 1, "late at {}", nb.end_us);
            let next = core.next_block();
            assert!(next.end_us - nb.end_us == 21_333 || next.end_us - nb.end_us == 21_334);
            nb = next;
        }
        assert!(nb.end_us >= epoch + 300_000, "{nb:?}");
    }

    /// T2.84: emission lateness is `now − block end`, counted only for blocks every source
    /// delivered (blocks emitted at their deadline are underruns, not wake-up delays).
    #[test]
    fn emission_lateness_counts_ready_blocks_from_their_end() {
        let s = AudioSettings::default();
        let cfg = CoreConfig::from_settings(&s).unwrap();
        let factory = PcmTestEncoderFactory { priming: 0 };
        let epoch = 1_000_000;
        let mut core = EngineCore::new(cfg, &s, &[AudioRole::Game], &factory, epoch).unwrap();
        // 100 ms of data: blocks 0..=3 (ends 21.3 .. 85.3 ms) are complete, block 4 is not.
        for k in 0..10 {
            core.push(
                0,
                &SourcePacket {
                    sample_rate: 48_000,
                    samples: vec![0.1; 960],
                    timestamp_us: epoch + k * 10_000,
                    device_position: Some(k as u64 * 480),
                    discontinuity: false,
                },
                epoch + k * 10_000,
            );
        }
        let mut out = Vec::new();
        let b0 = core.next_block();
        assert_eq!(b0.missing, 0);
        core.process(b0.end_us + 3_000, &mut out).unwrap();
        let b1 = core.next_block();
        core.process(b1.end_us + 7_000, &mut out).unwrap();
        let st = core.stats();
        assert_eq!((st.blocks_emitted, st.ready_blocks), (2, 2));
        assert_eq!(
            (st.emit_lateness_mean_us, st.emit_lateness_max_us),
            (5_000, 7_000)
        );
        // Catching up emits blocks 2 and 3 in one step; each is measured from its own end.
        let b2 = core.next_block();
        let now = b2.end_us + 25_000;
        core.process(now, &mut out).unwrap();
        let st = core.stats();
        assert_eq!((st.blocks_emitted, st.ready_blocks), (4, 4));
        let b3_end = b2.end_us + 21_333; // ±1 µs of rounding
        let sum = 3_000 + 7_000 + 25_000 + (now - b3_end);
        assert!((st.emit_lateness_mean_us - sum / 4).abs() <= 1, "{st:?}");
        assert_eq!(st.emit_lateness_max_us, 25_000);
        // Block 4 lacks data and goes out at its deadline: not a ready block.
        let b4 = core.next_block();
        assert_ne!(b4.missing, 0);
        core.process(b4.overdue_us + 40_000, &mut out).unwrap();
        let st = core.stats();
        assert!(st.blocks_emitted > 4);
        assert_eq!(st.ready_blocks, 4);
        assert_eq!(st.emit_lateness_max_us, 25_000);
    }

    /// T2.84: the event-driven wait runs the engine as soon as a notification makes the block
    /// emittable, sleeps to absolute deadlines (never early) and catches up at once after a
    /// late (coarse-timer) wake-up.
    #[test]
    fn wake_deadline_runs_on_notifications_and_sleeps_to_absolute_deadlines() {
        let plan = NextBlock {
            end_us: 1_000,
            overdue_us: 151_000,
            missing: 0b101,
        };
        let st = |urgent, delivered| WakeState { urgent, delivered };
        // Data missing: sleep until the backstop (stats timer or overdue, whichever is first);
        // the expected wake-up is the notification of the missing source.
        assert_eq!(
            wake_deadline(&plan, 100_000, &st(false, 0), 0),
            Some(100_000)
        );
        assert_eq!(
            wake_deadline(&plan, 200_000, &st(false, 0), 0),
            Some(151_000)
        );
        assert_eq!(
            wake_deadline(&plan, 100_000, &st(false, 0b001), 2_000),
            Some(100_000)
        );
        // Every missing source delivered after the block end: run now.
        assert_eq!(
            wake_deadline(&plan, 100_000, &st(false, 0b111), 2_000),
            None
        );
        // Delivered before the block end: sleep exactly until it.
        assert_eq!(
            wake_deadline(&plan, 100_000, &st(false, 0b101), 500),
            Some(1_000)
        );
        assert_eq!(
            wake_deadline(&plan, 100_000, &st(false, 0b101), 999),
            Some(1_000)
        );
        assert_eq!(
            wake_deadline(&plan, 1_000, &st(false, 0b101), 999),
            Some(1_000)
        );
        // A wake-up one Windows tick late runs at once; nothing is pushed further out.
        assert_eq!(wake_deadline(&plan, 100_000, &st(false, 0), 116_625), None);
        assert_eq!(wake_deadline(&plan, 200_000, &st(false, 0), 166_625), None);
        assert_eq!(
            wake_deadline(&plan, 100_000, &st(false, 0b101), 16_625),
            None
        );
        // Control messages and route/error events: at once.
        assert_eq!(wake_deadline(&plan, 100_000, &st(true, 0), 0), None);
        // One wait is ≥ 1 µs (no busy loop) and ≤ the 100 ms cap.
        assert_eq!(timed_wait(1_000, 1_000), Duration::from_micros(1));
        assert_eq!(timed_wait(1_000, 999), Duration::from_micros(1));
        assert_eq!(timed_wait(10_000_000, 0), Duration::from_millis(100));
    }

    fn test_frame(n: i64) -> EncodedAudioFrame {
        EncodedAudioFrame {
            role: AudioRole::Mix,
            pts_us: n * 21_333,
            duration_us: 21_333,
            data: vec![0; 4],
            sources: SourceSet::EMPTY,
        }
    }

    /// A full channel is waited on (up to the timeout) instead of dropping at once.
    #[test]
    fn bounded_send_waits_for_room_instead_of_dropping() {
        let (tx, rx) = mpsc::sync_channel(1);
        let mut sender = FrameSender::new(tx, Duration::from_secs(60));
        sender.send_all(&mut vec![test_frame(0)]);
        // The consumer frees the slot 20 ms later, then takes the next frame too.
        let consumer = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            let a = rx.recv().unwrap();
            let b = rx.recv().unwrap();
            (a.pts_us, b.pts_us, rx)
        });
        let mut batch = vec![test_frame(1)];
        sender.send_all(&mut batch);
        assert!(batch.is_empty());
        let (a, b, _rx) = consumer.join().unwrap();
        assert_eq!((a, b), (0, 21_333));
        assert_eq!((sender.sent, sender.dropped), (2, 0));
    }

    /// A stalled consumer: the batch waits once for the timeout, then every frame that finds
    /// no room is counted as dropped; a vanished consumer drops at once.
    #[test]
    fn bounded_send_drops_after_one_timeout_per_batch_and_counts() {
        let timeout = Duration::from_millis(200);
        let (tx, rx) = mpsc::sync_channel(1);
        let mut sender = FrameSender::new(tx, timeout);
        let t = Instant::now();
        sender.send_all(&mut (0..6).map(test_frame).collect());
        let elapsed = t.elapsed();
        assert_eq!((sender.sent, sender.dropped), (1, 5));
        assert!(elapsed >= timeout, "{elapsed:?}");
        // One budget for the batch, not one per frame (5 × 200 ms).
        assert!(elapsed < 4 * timeout, "{elapsed:?}");
        assert_eq!(rx.try_recv().unwrap().pts_us, 0);

        drop(rx);
        let mut sender = FrameSender::new(sender.tx, Duration::from_secs(60));
        let t = Instant::now();
        sender.send_all(&mut (0..3).map(test_frame).collect());
        assert_eq!((sender.sent, sender.dropped), (0, 3));
        assert!(t.elapsed() < Duration::from_secs(30));
    }

    /// Bound for the "stops at once" tests (T2.84, review T77-08). `stop()` takes one wake-up
    /// (a condvar notify: µs), a `finish` of at most a few blocks through the PCM test encoder,
    /// one frame batch into a channel with room, and joining the sources one after another
    /// (a push source thread sleeps up to 10 ms between packets). Measured on the 4-vCPU dev
    /// container (13 runs, full suite in parallel): 0.6–2.8 ms with one pull source, 12–33 ms
    /// with three push sources (their joins). An engine that waits out its poll interval (1 h
    /// in these tests), or regresses to a multi-second stop, fails. 500 ms is ~15× the slowest
    /// measured stop: margin for a loaded CI runner descheduling the test for several time
    /// slices, so it does not flake.
    const PROMPT_STOP: Duration = Duration::from_millis(500);

    fn assert_prompt_stop(elapsed: Duration) {
        eprintln!("stop took {elapsed:?}");
        assert!(elapsed < PROMPT_STOP, "stop took {elapsed:?}");
    }

    /// A WASAPI-like push source: a producer thread queues 10 ms tone packets in real time,
    /// reusing the buffers the engine recycles, and wakes the engine.
    struct PushSource {
        role: AudioRole,
        rx: Receiver<SourceEvent>,
        waker: Arc<std::sync::OnceLock<SourceWaker>>,
        recycled: SyncSender<Vec<f32>>,
        reused: Arc<std::sync::atomic::AtomicU64>,
        stop: Arc<std::sync::atomic::AtomicBool>,
        thread: Option<JoinHandle<()>>,
    }

    impl PushSource {
        fn spawn(role: AudioRole, clock: ClockFn, start_us: i64) -> Self {
            use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
            let (tx, rx) = mpsc::channel();
            let (recycled, buffers) = mpsc::sync_channel::<Vec<f32>>(32);
            let waker: Arc<std::sync::OnceLock<SourceWaker>> = Arc::default();
            let reused = Arc::new(AtomicU64::new(0));
            let stop = Arc::new(AtomicBool::new(false));
            let (w, r, st) = (Arc::clone(&waker), Arc::clone(&reused), Arc::clone(&stop));
            let thread = std::thread::spawn(move || {
                let mut next_frame = 0u64;
                while !st.load(Ordering::SeqCst) {
                    let t0 = start_us + (next_frame as i64 * 1_000_000) / 48_000;
                    let due = t0 + 10_000;
                    let now = clock();
                    if now < due {
                        std::thread::sleep(Duration::from_micros((due - now) as u64));
                        continue;
                    }
                    let mut samples = match buffers.try_recv() {
                        Ok(b) => {
                            r.fetch_add(1, Ordering::Relaxed);
                            b
                        }
                        Err(_) => Vec::new(),
                    };
                    assert!(samples.is_empty(), "recycled buffers come back empty");
                    samples.extend((0..480u64).flat_map(|i| {
                        let n = (next_frame + i) as f32;
                        let v = 0.2 * (std::f32::consts::TAU * 1_000.0 * n / 48_000.0).sin();
                        [v, v]
                    }));
                    let pkt = SourcePacket {
                        sample_rate: 48_000,
                        samples,
                        timestamp_us: t0,
                        device_position: Some(next_frame),
                        discontinuity: false,
                    };
                    if tx.send(SourceEvent::Packet(pkt)).is_err() {
                        return;
                    }
                    if let Some(w) = w.get() {
                        w.packets();
                    }
                    next_frame += 480;
                }
            });
            Self {
                role,
                rx,
                waker,
                recycled,
                reused,
                stop,
                thread: Some(thread),
            }
        }
    }

    impl CaptureSource for PushSource {
        fn role(&self) -> AudioRole {
            self.role
        }
        fn poll(&mut self, out: &mut Vec<SourceEvent>) {
            out.extend(self.rx.try_iter());
        }
        fn set_waker(&mut self, waker: SourceWaker) -> bool {
            self.waker.set(waker).is_ok()
        }
        fn recycle(&mut self, mut samples: Vec<f32>) {
            samples.clear();
            let _ = self.recycled.try_send(samples);
        }
        fn stop(&mut self) {
            self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
            if let Some(t) = self.thread.take() {
                t.join().unwrap();
            }
        }
    }

    /// m-19: with event-driven sources the engine needs no polling at all (the poll interval
    /// is an hour), produces a gap-free Mix without drops, wakes up about twice per block
    /// instead of every 5 ms, hands sample buffers back for reuse and stops at once.
    #[test]
    fn event_driven_engine_wakes_per_block_not_per_poll_and_stops_at_once() {
        let base = Instant::now();
        let clock: ClockFn = Arc::new(move || 5_000_000 + base.elapsed().as_micros() as i64);
        let s = settings();
        let start = clock();
        let sources: Vec<PushSource> = [AudioRole::Game, AudioRole::Voice, AudioRole::Microphone]
            .into_iter()
            .map(|role| PushSource::spawn(role, Arc::clone(&clock), start))
            .collect();
        let reused: Vec<_> = sources.iter().map(|s| Arc::clone(&s.reused)).collect();
        let mut engine = AudioEngine::start_with(
            &s,
            sources
                .into_iter()
                .map(|s| Box::new(s) as Box<dyn CaptureSource>)
                .collect(),
            Box::new(PcmTestEncoderFactory { priming: 0 }),
            EngineOptions {
                frame_queue: 1 << 16,
                poll_interval: Duration::from_secs(3_600),
                ..EngineOptions::default()
            },
            Arc::clone(&clock),
        )
        .unwrap();
        let rx = engine.take_frames();
        let mut frames: Vec<EncodedAudioFrame> = Vec::new();
        let a = wait_for("steady capture", || {
            frames.extend(rx.try_iter());
            let st = engine.stats();
            (st.blocks_emitted >= 10 && st.sources.iter().all(|s| s.active)).then_some(st)
        });
        let b = wait_for("47 more blocks (1 s)", || {
            frames.extend(rx.try_iter());
            let st = engine.stats();
            (st.blocks_emitted >= a.blocks_emitted + 47).then_some(st)
        });
        let blocks = (b.blocks_emitted - a.blocks_emitted) as f64;
        let wakeups = (b.engine_wakeups - a.engine_wakeups) as f64;
        let elapsed_s = (b.emitted_until_us - a.emitted_until_us) as f64 / 1e6;
        eprintln!(
            "event-driven engine: {wakeups} wake-ups for {blocks} blocks in {elapsed_s:.3} s \
             ({:.1}/s; polling every 5 ms: 200/s); emission lateness of {} complete blocks: \
             mean {} µs, max {} µs",
            wakeups / elapsed_s,
            b.ready_blocks,
            b.emit_lateness_mean_us,
            b.emit_lateness_max_us,
        );
        // ≈ 2 per block (block end + last source's packet) + 10 stats/s ≈ 104/s; 5 ms
        // polling is 200/s ≈ 4.3 per block.
        assert!(
            wakeups <= 3.0 * blocks,
            "{wakeups} wake-ups for {blocks} blocks"
        );
        assert!(b.latency_us < 500_000, "{b:?}");
        assert!(b.ready_blocks > 0, "{b:?}");
        assert!(b.emit_lateness_mean_us < 500_000, "{b:?}");
        let t = Instant::now();
        let fin = engine.stop();
        assert_prompt_stop(t.elapsed());
        frames.extend(rx.try_iter());
        assert_eq!(fin.frames_dropped, 0);
        assert_eq!(fin.frames_sent as usize, frames.len());
        let mut mix: Vec<&EncodedAudioFrame> =
            frames.iter().filter(|f| f.role == AudioRole::Mix).collect();
        mix.sort_by_key(|f| f.pts_us);
        assert!(mix.len() >= 57);
        for w in mix.windows(2) {
            assert_eq!(w[0].pts_us + w[0].duration_us, w[1].pts_us);
        }
        for r in &reused {
            assert!(
                r.load(std::sync::atomic::Ordering::Relaxed) > 0,
                "no buffer reused"
            );
        }
    }

    /// m-19: a polling engine (sources without a waker) still wakes at once for a control
    /// message and for stop, however long its poll interval.
    #[test]
    fn polling_engine_wakes_for_control_messages_and_stop() {
        let base = Instant::now();
        let clock: ClockFn = Arc::new(move || 5_000_000 + base.elapsed().as_micros() as i64);
        let s = settings();
        let engine = AudioEngine::start_with(
            &s,
            vec![Box::new(ToneSource {
                role: AudioRole::Game,
                clock: Arc::clone(&clock),
                next_frame: 0,
                start_us: clock(),
                amp: 0.2,
            })],
            Box::new(PcmTestEncoderFactory { priming: 0 }),
            EngineOptions {
                poll_interval: Duration::from_secs(3_600),
                ..EngineOptions::default()
            },
            Arc::clone(&clock),
        )
        .unwrap();
        // Past the stats period, so the next wake-up publishes its count.
        std::thread::sleep(Duration::from_millis(150));
        assert_eq!(engine.stats().engine_wakeups, 0);
        engine.set_volumes(&s).unwrap();
        wait_for("woken by set_volumes", || {
            (engine.stats().engine_wakeups == 1).then_some(())
        });
        let t = Instant::now();
        let fin = engine.stop();
        assert_prompt_stop(t.elapsed());
        assert_eq!(fin.engine_wakeups, 2);
        assert!(fin.blocks_emitted > 0);
    }

    /// Push one 10 ms DC packet (packet `k`, 48 kHz) of capture source `index`.
    fn push_dc(core: &mut EngineCore, index: usize, level: f32, k: i64) {
        let pkt = SourcePacket {
            sample_rate: 48_000,
            samples: vec![level; 960],
            timestamp_us: k * 10_000,
            device_position: Some(k as u64 * 480),
            discontinuity: false,
        };
        core.push(index, &pkt, k * 10_000 + 10_000);
    }

    /// Left channel of `role`'s track, decoded and concatenated in pts order (priming 0, so
    /// sample `n` is timeline index `n`). Asserts the track is gap-free.
    fn track_pcm(frames: &[EncodedAudioFrame], role: AudioRole) -> Vec<f32> {
        let mut au: Vec<&EncodedAudioFrame> = frames.iter().filter(|f| f.role == role).collect();
        au.sort_by_key(|f| f.pts_us);
        for w in au.windows(2) {
            assert_eq!(w[0].pts_us + w[0].duration_us, w[1].pts_us, "{role:?} gap");
        }
        au.iter()
            .flat_map(|f| PcmTestEncoder::decode(&f.data))
            .step_by(2)
            .collect()
    }

    /// Every sample of `pcm[from..to]` is `v` (± 1e-3).
    fn assert_level(pcm: &[f32], from: usize, to: usize, v: f32, what: &str) {
        let seg = &pcm[from..to];
        assert!(
            seg.iter().all(|x| (x - v).abs() < 1e-3),
            "{what}: expected {v}, got {:?}..{:?}",
            seg.first(),
            seg.last()
        );
    }

    /// F-03d: two voice apps are two capture sources of the Voice role, each aligned on its
    /// own and summed into the one Voice track (and the mix). A sum above full scale is
    /// brought under −1 dBFS by the track and mix limiters, never clipped, and counted.
    #[test]
    fn voice_inputs_are_summed_into_one_track_and_limited_not_clipped() {
        let s = settings();
        let roles = [AudioRole::Game, AudioRole::Voice, AudioRole::Voice];
        let cfg = CoreConfig::from_settings(&s).unwrap();
        let factory = PcmTestEncoderFactory { priming: 0 };
        let mut core = EngineCore::new(cfg, &s, &roles, &factory, 0).unwrap();
        let tracks: Vec<AudioRole> = core.track_configs().iter().map(|t| t.role).collect();
        assert_eq!(tracks, [AudioRole::Mix, AudioRole::Game, AudioRole::Voice]);
        assert_eq!(
            core.meter_roles(),
            [AudioRole::Mix, AudioRole::Game, AudioRole::Voice]
        );
        let mut frames = Vec::new();
        for k in 0..100 {
            push_dc(&mut core, 0, 0.1, k);
            push_dc(&mut core, 1, 0.2, k);
            push_dc(&mut core, 2, 0.3, k);
            core.process(k * 10_000 + 10_000, &mut frames).unwrap();
        }
        assert!((steady(&frames, AudioRole::Voice) - 0.5).abs() < 1e-3);
        assert!((steady(&frames, AudioRole::Mix) - 0.6).abs() < 1e-3);
        let st = core.stats();
        assert_eq!(st.sources.len(), 2);
        let voice = &st.sources[1];
        assert_eq!(voice.role, AudioRole::Voice);
        assert_eq!(voice.inputs.len(), 2);
        assert_eq!(voice.packets, 200);
        assert!(voice.inputs.iter().all(|i| i.attached && i.packets == 100));
        assert!((voice.inputs[1].peak_dbfs - 20.0 * 0.3f32.log10()).abs() < 0.5);
        assert_eq!(voice.track_limited_frames, 0);
        assert_eq!(st.mix_limited_frames, 0);
        assert_eq!(st.sources[0].inputs.len(), 1);

        // Both apps loud at once: 0.6 + 0.6 = 1.2 > full scale.
        let mut frames = Vec::new();
        for k in 100..200 {
            push_dc(&mut core, 0, 0.1, k);
            push_dc(&mut core, 1, 0.6, k);
            push_dc(&mut core, 2, 0.6, k);
            core.process(k * 10_000 + 10_000, &mut frames).unwrap();
        }
        let voice = steady(&frames, AudioRole::Voice);
        assert!((voice - LIMITER_THRESHOLD).abs() < 1e-3, "voice {voice}");
        assert!((steady(&frames, AudioRole::Mix) - LIMITER_THRESHOLD).abs() < 1e-3);
        let peak = frames.iter().map(au_peak).fold(0.0f32, f32::max);
        assert!(peak <= LIMITER_THRESHOLD + 1e-6, "peak {peak}");
        let st = core.stats();
        assert!(
            st.sources[1].track_limited_frames > 40_000,
            "{:?}",
            st.sources[1]
        );
        assert!(st.mix_limited_frames > 40_000);
        assert_eq!(st.sources[0].track_limited_frames, 0);
    }

    /// F-03d appear / disappear: a voice app without a stream (detached) does not hold up
    /// emission; one that starts mid-recording joins the sum, one that quits leaves it, and
    /// the Voice track stays gap-free throughout with no underruns counted for the absent app.
    #[test]
    fn voice_input_appears_and_disappears_without_a_gap() {
        let s = settings();
        let roles = [AudioRole::Game, AudioRole::Voice, AudioRole::Voice];
        let cfg = CoreConfig::from_settings(&s).unwrap();
        let factory = PcmTestEncoderFactory { priming: 0 };
        let mut core = EngineCore::new(cfg, &s, &roles, &factory, 0).unwrap();
        let mut frames = Vec::new();
        let step = |core: &mut EngineCore, frames: &mut Vec<_>, k: i64, b: bool| {
            push_dc(core, 0, 0.1, k);
            push_dc(core, 1, 0.2, k);
            if b {
                push_dc(core, 2, 0.3, k);
            }
            core.process(k * 10_000 + 10_000, frames).unwrap();
        };
        // Phase 1 (0–0.5 s): the second app's source is attached but delivers nothing, so
        // blocks wait for it until their deadline (the behaviour without Detached).
        for k in 0..50 {
            step(&mut core, &mut frames, k, false);
        }
        assert_eq!(core.next_block().missing, source_bit(2));
        let held = core.stats();
        assert!(held.latency_us >= 150_000, "{held:?}");
        assert_eq!(held.ready_blocks, 0);
        // It reports that it has nothing to capture: everything game + voice 1 covers goes
        // out at once.
        core.set_attached(2, false);
        assert_eq!(core.next_block().missing, 0);
        core.process(500_000, &mut frames).unwrap();
        assert!(core.stats().latency_us < 25_000);
        // Phase 2 (0.5–1.5 s): detached.
        for k in 50..150 {
            step(&mut core, &mut frames, k, false);
        }
        let st = core.stats();
        assert!(st.ready_blocks > 40, "{st:?}");
        assert!(st.latency_us < 25_000, "{st:?}");
        // Phase 3 (1.5–2.5 s): the app starts (attached before its first packet).
        core.set_attached(2, true);
        for k in 150..250 {
            step(&mut core, &mut frames, k, true);
        }
        // Phase 4 (2.5–3.5 s): it quits (detached after its last packet).
        core.set_attached(2, false);
        for k in 250..350 {
            step(&mut core, &mut frames, k, false);
        }
        core.finish(3_500_000, &mut frames).unwrap();
        let st = core.stats();
        let voice = &st.sources[1];
        assert_eq!(voice.inputs[1].underruns, 0, "{voice:?}");
        assert_eq!(voice.inputs[1].late_frames, 0, "{voice:?}");
        assert_eq!(voice.inputs[1].packets, 100);
        assert!(!voice.inputs[1].attached && voice.inputs[0].attached);
        assert_eq!(voice.underruns, 0);
        let pcm = track_pcm(&frames, AudioRole::Voice);
        let mix = track_pcm(&frames, AudioRole::Mix);
        assert_eq!(pcm.len() as u64, st.blocks_emitted * BLOCK as u64);
        assert_eq!(pcm.len(), mix.len());
        assert!(pcm.len() >= 3_400 * 48);
        let ms = |t: usize| t * 48;
        assert_level(&pcm, ms(100), ms(1_490), 0.2, "voice 1 only");
        assert_level(&pcm, ms(1_510), ms(2_490), 0.5, "both apps");
        assert_level(&pcm, ms(2_510), ms(3_400), 0.2, "voice 1 only again");
        assert_level(&mix, ms(1_510), ms(2_490), 0.6, "mix with both apps");
    }

    /// A source that has nothing to capture: reports `Detached` once and never delivers.
    struct AbsentSource;

    impl CaptureSource for AbsentSource {
        fn role(&self) -> AudioRole {
            AudioRole::Voice
        }
        fn poll(&mut self, _out: &mut Vec<SourceEvent>) {}
        fn set_waker(&mut self, _waker: SourceWaker) -> bool {
            true
        }
    }

    /// A source that reports `Detached` on its first poll (and wakes the engine for it).
    struct DetachingSource {
        sent: bool,
    }

    impl CaptureSource for DetachingSource {
        fn role(&self) -> AudioRole {
            AudioRole::Voice
        }
        fn poll(&mut self, out: &mut Vec<SourceEvent>) {
            if !std::mem::replace(&mut self.sent, true) {
                out.push(SourceEvent::Detached);
            }
        }
        fn set_waker(&mut self, waker: SourceWaker) -> bool {
            waker.event();
            true
        }
    }

    /// F-03d on the threaded, event-driven engine: an empty voice slot that reports
    /// `Detached` lets complete blocks go out on the data notifications, while one that stays
    /// silent without saying so holds every block until its deadline. The UI still sees one
    /// Voice meter.
    #[test]
    fn threaded_engine_does_not_wait_for_a_detached_voice_slot() {
        let run = |detaching: bool| {
            let base = Instant::now();
            let clock: ClockFn = Arc::new(move || 5_000_000 + base.elapsed().as_micros() as i64);
            let mut s = settings();
            s.microphone.enabled = false;
            let start = clock();
            let empty: Box<dyn CaptureSource> = if detaching {
                Box::new(DetachingSource { sent: false })
            } else {
                Box::new(AbsentSource)
            };
            let engine = AudioEngine::start_with(
                &s,
                vec![
                    Box::new(PushSource::spawn(
                        AudioRole::Game,
                        Arc::clone(&clock),
                        start,
                    )),
                    Box::new(PushSource::spawn(
                        AudioRole::Voice,
                        Arc::clone(&clock),
                        start,
                    )),
                    empty,
                ],
                Box::new(PcmTestEncoderFactory { priming: 0 }),
                EngineOptions {
                    frame_queue: 1 << 16,
                    poll_interval: Duration::from_secs(3_600),
                    ..EngineOptions::default()
                },
                Arc::clone(&clock),
            )
            .unwrap();
            wait_for("30 blocks", || {
                let st = engine.stats();
                (st.blocks_emitted >= 30).then_some(())
            });
            let status = engine.source_status();
            let fin = engine.stop();
            (fin, status)
        };
        let (fin, status) = run(true);
        let roles: Vec<AudioRole> = status.iter().map(|s| s.role).collect();
        assert_eq!(roles, [AudioRole::Mix, AudioRole::Game, AudioRole::Voice]);
        let voice = &fin.sources[1];
        assert_eq!(voice.inputs.len(), 2);
        assert!(!voice.inputs[1].attached && voice.inputs[1].underruns == 0);
        assert!(
            fin.ready_blocks * 10 >= fin.blocks_emitted * 8,
            "detached slot held up emission: {fin:?}"
        );
        let (held, _) = run(false);
        assert!(
            held.ready_blocks * 10 <= held.blocks_emitted,
            "a silent attached slot should hold blocks to their deadline: {held:?}"
        );
    }
}
