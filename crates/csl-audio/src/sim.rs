//! Deterministic simulations of the complete pipeline (sources → sync → resample → mix →
//! "encoder" → timestamps) with skewed source clocks, timestamp jitter, dropouts and stalls,
//! run in simulated time (no sleeping).
//!
//! Each synthetic source emits single-sample impulses ("markers") at known *true* capture
//! times. The separate-track output is decoded (PCM test encoder) and every marker is located
//! with sub-sample precision; its offset from the true capture time is exactly the A/V sync
//! error a viewer would see against video stamped on the same capture clock.
//!
//! The engine thread is modelled either as polling on a fixed tick or as the m-19
//! event-driven thread ([`WakeModel::EventDriven`]): the production [`wake_deadline`] decision,
//! woken by a notification at each packet delivery and by timed waits that end exactly
//! (Linux) or on a 15.625 ms timer tick after rounding up to whole ms (Windows default,
//! T2.84).

use crate::aac::testing::{PcmTestEncoder, PcmTestEncoderFactory};
use crate::aac::{AAC_FRAME_SAMPLES, EncodedAudioFrame};
use crate::engine::{
    CoreConfig, EngineCore, STATS_INTERVAL_US, WakeState, source_bit, timed_wait, wake_deadline,
};
use crate::resampler::ResamplerQuality;
use crate::sync::{SourcePacket, SyncConfig};
use csl_contracts::clip::AudioRole;
use csl_contracts::settings::AudioSettings;
use std::collections::VecDeque;
use std::time::Duration;

/// xorshift64* — deterministic, dependency-free.
pub(crate) struct Rng(u64);

impl Rng {
    pub(crate) fn new(seed: u64) -> Self {
        Self(seed.max(1))
    }
    pub(crate) fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    /// Uniform in [0, 1).
    pub(crate) fn uniform(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum OutageKind {
    /// Packets lost, next packet carries `DATA_DISCONTINUITY` (device position jumps).
    Flagged,
    /// Source silent (no packets, no flag); device position keeps running.
    Stall,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Outage {
    pub at_s: f64,
    pub dur_s: f64,
    pub kind: OutageKind,
}

#[derive(Debug, Clone)]
pub(crate) struct SimSourceCfg {
    pub role: AudioRole,
    pub nominal_rate: u32,
    pub skew_ppm: f64,
    /// Frames per packet (WASAPI default period ≈ 10 ms).
    pub packet_frames: usize,
    /// Uniform timestamp jitter amplitude (±µs).
    pub jitter_us: f64,
    /// Probability of a late timestamp spike per packet and its maximum size (µs).
    pub spike_prob: f64,
    pub spike_us: f64,
    pub use_positions: bool,
    /// True capture time of the first frame relative to the engine epoch (µs).
    pub start_us: f64,
    pub outages: Vec<Outage>,
    pub marker_interval_s: f64,
    pub seed: u64,
    /// Channel the markers are written to (`None`: both). Sources sharing a track (several
    /// voice apps, F-03d) use different channels so their markers never mix.
    pub marker_channel: Option<usize>,
    /// (at_s, dur_s) periods in which the source's app is not running (F-03d): no packets,
    /// and the engine is told [`crate::SourceEvent::Detached`] for them.
    pub absent: Vec<(f64, f64)>,
}

impl SimSourceCfg {
    /// Seconds of the run in which the source's app is running.
    fn present_s(&self, duration_s: f64) -> f64 {
        duration_s
            - self
                .absent
                .iter()
                .map(|(at, d)| (at + d).min(duration_s) - at.min(duration_s))
                .sum::<f64>()
    }
}

pub(crate) struct SimSource {
    cfg: SimSourceCfg,
    true_rate: f64,
    epoch_us: f64,
    next_frame: u64,
    marker_every: u64,
    discontinuity: bool,
    rng: Rng,
    /// [`SimSource::next_delivery`] state (independent of `next_frame`): first frame of the
    /// packet after the announced one, and the announced delivery time.
    notify_frame: u64,
    notify_at: Option<f64>,
    /// True capture times (µs, absolute) of markers that were delivered.
    pub delivered_markers: Vec<f64>,
}

impl SimSource {
    pub(crate) fn new(cfg: SimSourceCfg, epoch_us: i64) -> Self {
        let true_rate = cfg.nominal_rate as f64 * (1.0 + cfg.skew_ppm * 1e-6);
        let marker_every = (cfg.marker_interval_s * cfg.nominal_rate as f64) as u64;
        let rng = Rng::new(cfg.seed);
        Self {
            cfg,
            true_rate,
            epoch_us: epoch_us as f64,
            next_frame: 0,
            marker_every,
            discontinuity: false,
            rng,
            notify_frame: 0,
            notify_at: None,
            delivered_markers: Vec::new(),
        }
    }

    /// Capture time of the first packet delivery after `after_us` (a packet is delivered when
    /// its last frame has been captured, as in [`SimSource::generate`]; packets lost to an
    /// outage are never delivered). `after_us` must not decrease between calls.
    fn next_delivery(&mut self, after_us: f64) -> f64 {
        if let Some(at) = self.notify_at
            && at > after_us
        {
            return at;
        }
        loop {
            let n0 = self.notify_frame;
            let n1 = n0 + self.cfg.packet_frames as u64;
            self.notify_frame = n1;
            let at = self.frame_time(n1);
            if at > after_us && self.outage_at(self.frame_time(n0)).is_none() {
                self.notify_at = Some(at);
                return at;
            }
        }
    }

    fn frame_time(&self, n: u64) -> f64 {
        self.epoch_us + self.cfg.start_us + n as f64 * 1e6 / self.true_rate
    }

    fn outage_at(&self, t_us: f64) -> Option<OutageKind> {
        if self.absent_at(t_us) {
            return Some(OutageKind::Stall);
        }
        let rel = (t_us - self.epoch_us) / 1e6;
        self.cfg
            .outages
            .iter()
            .find(|o| rel >= o.at_s && rel < o.at_s + o.dur_s)
            .map(|o| o.kind)
    }

    /// The source's app is not running at capture time `t_us`.
    fn absent_at(&self, t_us: f64) -> bool {
        let rel = (t_us - self.epoch_us) / 1e6;
        self.cfg
            .absent
            .iter()
            .any(|(at, d)| rel >= *at && rel < at + d)
    }

    /// Produce all packets whose last frame was captured before `now_us`.
    pub(crate) fn generate(&mut self, now_us: f64, out: &mut Vec<SourcePacket>) {
        loop {
            let n0 = self.next_frame;
            let n1 = n0 + self.cfg.packet_frames as u64;
            if self.frame_time(n1) > now_us {
                return;
            }
            self.next_frame = n1;
            let t0 = self.frame_time(n0);
            if let Some(kind) = self.outage_at(t0) {
                if kind == OutageKind::Flagged {
                    self.discontinuity = true;
                }
                continue;
            }
            // Markers: symmetric 3-sample pulse [0.4, 0.8, 0.4] centred on frame m (its
            // centroid is exactly m, and it survives decimation without an anti-alias filter).
            let mut samples = vec![0.0f32; self.cfg.packet_frames * 2];
            let first_marker = n0.saturating_sub(1).div_ceil(self.marker_every) * self.marker_every;
            let mut m = first_marker.max(self.marker_every);
            while m <= n1 {
                for (off, v) in [(-1i64, 0.4f32), (0, 0.8), (1, 0.4)] {
                    let n = m as i64 + off;
                    if n >= n0 as i64 && n < n1 as i64 {
                        let i = (n - n0 as i64) as usize;
                        match self.cfg.marker_channel {
                            None => {
                                samples[2 * i] = v;
                                samples[2 * i + 1] = v;
                            }
                            Some(c) => samples[2 * i + c.min(1)] = v,
                        }
                    }
                }
                if m >= n0 && m < n1 {
                    self.delivered_markers.push(self.frame_time(m));
                }
                m += self.marker_every;
            }
            let mut jitter = (self.rng.uniform() * 2.0 - 1.0) * self.cfg.jitter_us;
            if self.rng.uniform() < self.cfg.spike_prob {
                jitter += self.rng.uniform() * self.cfg.spike_us;
            }
            out.push(SourcePacket {
                sample_rate: self.cfg.nominal_rate,
                samples,
                timestamp_us: (t0 + jitter).round() as i64,
                device_position: self.cfg.use_positions.then_some(n0),
                discontinuity: std::mem::take(&mut self.discontinuity),
            });
        }
    }
}

/// Locates the markers of one source in one channel of its role's decoded track.
struct MarkerAnalyzer {
    rate: u32,
    epoch_us: i64,
    channel: usize,
    /// Expected marker positions (fractional timeline index) not yet measured.
    pending: VecDeque<f64>,
    buf: VecDeque<f32>,
    buf_start: i64,
    next_index: i64,
    window: i64,
    /// (true time s since epoch, error µs)
    errors: Vec<(f64, f64)>,
    missing: usize,
}

impl MarkerAnalyzer {
    fn new(rate: u32, epoch_us: i64, channel: usize, mut markers_us: Vec<f64>) -> Self {
        markers_us.sort_by(f64::total_cmp);
        let pending = markers_us
            .into_iter()
            .map(|t| (t - epoch_us as f64) * rate as f64 / 1e6)
            .collect();
        Self {
            rate,
            epoch_us,
            channel: channel.min(1),
            pending,
            buf: VecDeque::new(),
            buf_start: 0,
            next_index: 0,
            window: (rate / 20) as i64,
            errors: Vec::new(),
            missing: 0,
        }
    }

    fn feed(&mut self, f: &EncodedAudioFrame, priming: u32) {
        // First timeline index of this AU, recovered from its pts (exact inverse of floor).
        let num = (f.pts_us - self.epoch_us) as i128 * self.rate as i128;
        let first = num.div_euclid(1_000_000) as i64 + i64::from(num.rem_euclid(1_000_000) != 0);
        assert_eq!(
            first,
            self.next_index - priming as i64,
            "AU pts not contiguous with previous AU"
        );
        self.next_index += AAC_FRAME_SAMPLES as i64;
        let pcm = PcmTestEncoder::decode(&f.data);
        if self.buf.is_empty() {
            self.buf_start = first;
        }
        self.buf
            .extend(pcm.chunks_exact(2).map(|s| s[self.channel]));
        let end = self.buf_start + self.buf.len() as i64;
        while let Some(&expected) = self.pending.front() {
            let center = expected.round() as i64;
            if center + self.window >= end {
                break;
            }
            self.pending.pop_front();
            let lo = (center - self.window).max(self.buf_start);
            let hi = center + self.window;
            if hi < self.buf_start {
                // Region already discarded (data arrived after its deadline).
                self.missing += 1;
                continue;
            }
            let (mut best, mut best_v) = (lo, 0.0f32);
            for i in lo..=hi {
                let v = self.buf[(i - self.buf_start) as usize];
                if v > best_v {
                    best_v = v;
                    best = i;
                }
            }
            if best_v < 0.1 {
                self.missing += 1;
                continue;
            }
            // Centroid over ±3 samples: exact for the linear kernel, sub-sample for sinc.
            let (mut wsum, mut isum) = (0.0f64, 0.0f64);
            for i in (best - 3).max(self.buf_start)..=(best + 3).min(end - 1) {
                let v = self.buf[(i - self.buf_start) as usize].max(0.0) as f64;
                wsum += v;
                isum += v * i as f64;
            }
            let measured = isum / wsum;
            let err_us = (measured - expected) * 1e6 / self.rate as f64;
            let t_s = expected / self.rate as f64;
            self.errors.push((t_s, err_us));
        }
        // Keep only what pending markers may still need.
        let keep_from = self
            .pending
            .front()
            .map_or(end, |e| e.round() as i64 - self.window - 8)
            .min(end);
        while self.buf_start < keep_from && !self.buf.is_empty() {
            self.buf.pop_front();
            self.buf_start += 1;
        }
    }
}

pub(crate) struct SimResult {
    pub per_source: Vec<SourceResult>,
    pub stats: crate::engine::AudioStats,
    pub wake: WakeFigures,
}

/// How the engine thread ran.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct WakeFigures {
    /// Engine runs (poll + process steps).
    pub wakeups: u64,
    /// Largest `now − overdue time` of a block emitted at its deadline (a source missing),
    /// over runs not displaced by an engine hiccup: how late the backstop timer fired.
    pub overdue_late_max_us: i64,
    /// Runs that emitted an overdue block.
    pub overdue_runs: u64,
}

/// When the simulated engine thread runs.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum WakeModel {
    /// Every `tick_us` (the engine with a pull source).
    Polling,
    /// The m-19 event-driven thread with the given timer behaviour.
    EventDriven(TimerModel),
}

/// When a timed condvar wait ends.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum TimerModel {
    /// At its timeout (Linux: within tens of µs).
    Exact,
    /// Windows (std `Condvar::wait_timeout`): the timeout is rounded up to whole milliseconds
    /// and the wait ends on the first system timer tick at or after that (`tick_us` grid).
    Tick { tick_us: u64 },
}

impl TimerModel {
    /// Default Windows timer resolution (64 Hz).
    pub(crate) const WINDOWS_DEFAULT: Self = Self::Tick { tick_us: 15_625 };

    fn expiry(self, now: i64, wait: Duration) -> i64 {
        let wait_us = wait.as_micros() as u64;
        match self {
            Self::Exact => now + wait_us as i64,
            Self::Tick { tick_us } => {
                let due = now as u64 + wait_us.div_ceil(1_000) * 1_000;
                (due.div_ceil(tick_us) * tick_us) as i64
            }
        }
    }
}

pub(crate) struct SourceResult {
    pub role: AudioRole,
    /// Which input of its role this source is (`AudioStats` → `SourceStats::inputs`).
    pub input: usize,
    pub skew_ppm: f64,
    pub errors: Vec<(f64, f64)>,
    pub missing: usize,
    /// Markers the source emits in the seconds its app runs (after the 30 s settling).
    pub expected_markers: f64,
}

pub(crate) struct SimParams {
    pub out_rate: u32,
    pub quality: ResamplerQuality,
    pub duration_s: f64,
    pub tick_us: f64,
    /// (at_s, dur_s) periods where the engine thread does not run (scheduler hiccups).
    pub engine_hiccups: Vec<(f64, f64)>,
    pub priming: u32,
    pub sources: Vec<SimSourceCfg>,
    pub wake: WakeModel,
}

/// The simulated engine thread's state.
struct SimEngine {
    core: EngineCore,
    sources: Vec<SimSource>,
    /// One per source.
    analyzers: Vec<MarkerAnalyzer>,
    seen_markers: Vec<usize>,
    /// What the engine was last told about each source (`Attached` / `Detached`).
    attached: Vec<bool>,
    packets: Vec<SourcePacket>,
    frames: Vec<EncodedAudioFrame>,
    epoch_us: i64,
    out_rate: u32,
    priming: u32,
}

impl SimEngine {
    /// One run of the engine thread at capture time `now`: poll every source, process, and
    /// analyse the frames. Returns `now − overdue time` when a block lacking a source's data
    /// is emitted at its deadline in this run.
    fn step(&mut self, now: f64) -> Option<i64> {
        let now_i = now as i64;
        for (i, src) in self.sources.iter_mut().enumerate() {
            // F-03d: the capture slot says `Attached` before the first packet of a stream
            // and `Detached` after its last one.
            let absent = src.absent_at(now);
            if !absent && !self.attached[i] {
                self.core.set_attached(i, true);
                self.attached[i] = true;
            }
            src.generate(now, &mut self.packets);
            for pkt in self.packets.drain(..) {
                self.core.push(i, &pkt, now_i);
            }
            if absent && self.attached[i] {
                self.core.set_attached(i, false);
                self.attached[i] = false;
            }
            // Register newly delivered markers with the analyzer.
            let an = &mut self.analyzers[i];
            for t in &src.delivered_markers[self.seen_markers[i]..] {
                an.pending
                    .push_back((t - self.epoch_us as f64) * self.out_rate as f64 / 1e6);
            }
            self.seen_markers[i] = src.delivered_markers.len();
        }
        let nb = self.core.next_block();
        let overdue = (nb.missing != 0 && now_i >= nb.overdue_us).then(|| now_i - nb.overdue_us);
        self.core.process(now_i, &mut self.frames).expect("process");
        for f in self.frames.drain(..) {
            for (src, an) in self.sources.iter().zip(&mut self.analyzers) {
                if src.cfg.role == f.role {
                    an.feed(&f, self.priming);
                }
            }
        }
        overdue
    }

    /// When the event-driven engine thread runs next after running at `now`: the production
    /// [`wake_deadline`] decision, a notification at every packet delivery, and timed waits
    /// that end as `timer` says.
    fn next_wake(&mut self, now: i64, last_stats: i64, timer: TimerModel) -> i64 {
        let plan = self.core.next_block();
        let mut st = WakeState::default();
        let mut now = now;
        while let Some(until) = wake_deadline(&plan, last_stats + STATS_INTERVAL_US, &st, now) {
            let expiry = timer.expiry(now, timed_wait(until, now));
            let after = now as f64;
            let first = self
                .sources
                .iter_mut()
                .map(|s| s.next_delivery(after))
                .fold(f64::INFINITY, f64::min);
            if first < expiry as f64 {
                // Notified: the condvar wait ends at once, whatever the timer resolution.
                now = first.ceil() as i64;
                for (i, s) in self.sources.iter_mut().enumerate() {
                    if s.next_delivery(after) <= now as f64 {
                        st.delivered |= source_bit(i);
                    }
                }
            } else {
                now = expiry;
            }
        }
        now
    }
}

pub(crate) fn run(p: &SimParams) -> SimResult {
    let epoch_us = 1_000_000_000i64;
    // ADR-0013 made voice/mic opt-in; the simulation exercises all three sources.
    let mut settings = AudioSettings::default();
    settings.voice.enabled = true;
    settings.microphone.enabled = true;
    let cfg = CoreConfig {
        sample_rate: p.out_rate,
        bitrate_kbps: 160,
        separate_tracks: true,
        deadline_us: 150_000,
        fifo_max_us: 2_000_000,
        sync: SyncConfig {
            out_rate: p.out_rate,
            quality: p.quality,
            ..SyncConfig::default()
        },
    };
    let roles: Vec<AudioRole> = p.sources.iter().map(|s| s.role).collect();
    let factory = PcmTestEncoderFactory { priming: p.priming };
    let core =
        EngineCore::new(cfg, &settings, &roles, &factory, epoch_us).expect("engine core builds");
    let sources: Vec<SimSource> = p
        .sources
        .iter()
        .map(|c| SimSource::new(c.clone(), epoch_us))
        .collect();

    // First pass is streaming: markers are generated as we go, so analyzers receive the
    // expected marker list lazily. Collect frames per role and analyse incrementally.
    let analyzers = p
        .sources
        .iter()
        .map(|s| {
            MarkerAnalyzer::new(
                p.out_rate,
                epoch_us,
                s.marker_channel.unwrap_or(0),
                Vec::new(),
            )
        })
        .collect();
    let mut engine = SimEngine {
        core,
        sources,
        analyzers,
        seen_markers: vec![0; p.sources.len()],
        attached: vec![true; p.sources.len()],
        packets: Vec::new(),
        frames: Vec::new(),
        epoch_us,
        out_rate: p.out_rate,
        priming: p.priming,
    };
    let mut wake = WakeFigures::default();
    let note = |overdue: Option<i64>, displaced: bool, wake: &mut WakeFigures| {
        wake.wakeups += 1;
        if let Some(late) = overdue {
            wake.overdue_runs += 1;
            if !displaced {
                wake.overdue_late_max_us = wake.overdue_late_max_us.max(late);
            }
        }
    };
    // End of the engine hiccup (scheduler stall) covering `t_us`, if any.
    let hiccup_end = |t_us: f64| -> Option<f64> {
        let rel = (t_us - epoch_us as f64) / 1e6;
        p.engine_hiccups
            .iter()
            .find(|(at, d)| rel >= *at && rel < at + d)
            .map(|(at, d)| epoch_us as f64 + (at + d) * 1e6)
    };
    let end_us = epoch_us as f64 + p.duration_s * 1e6;
    match p.wake {
        WakeModel::Polling => {
            let mut now = epoch_us as f64;
            let mut displaced = false;
            while now < end_us {
                now += p.tick_us;
                if hiccup_end(now).is_some() {
                    displaced = true;
                    continue;
                }
                let overdue = engine.step(now);
                note(overdue, std::mem::take(&mut displaced), &mut wake);
            }
        }
        WakeModel::EventDriven(timer) => {
            let mut now = epoch_us;
            let mut last_stats = epoch_us;
            while (now as f64) < end_us {
                now = engine.next_wake(now, last_stats, timer);
                // A descheduled thread runs when the hiccup ends.
                let displaced = match hiccup_end(now as f64) {
                    Some(resume) => {
                        now = resume.ceil() as i64;
                        true
                    }
                    None => false,
                };
                let overdue = engine.step(now as f64);
                note(overdue, displaced, &mut wake);
                if now - last_stats >= STATS_INTERVAL_US {
                    last_stats = now;
                }
            }
        }
    }
    let stats = engine.core.stats();
    let per_source = p
        .sources
        .iter()
        .zip(engine.analyzers)
        .enumerate()
        .map(|(i, (s, an))| SourceResult {
            role: s.role,
            input: p.sources[..i].iter().filter(|x| x.role == s.role).count(),
            skew_ppm: s.skew_ppm,
            errors: an.errors,
            missing: an.missing,
            expected_markers: (s.present_s(p.duration_s) - 30.0) / s.marker_interval_s,
        })
        .collect();
    SimResult {
        per_source,
        stats,
        wake,
    }
}

/// The three-source scenario used by the drift tests: ±300 ppm skews, jitter with late
/// spikes, flagged dropouts, unflagged gaps (no device positions), long stalls.
pub(crate) fn scenario(rate_scale: f64, duration_s: f64) -> Vec<SimSourceCfg> {
    let r = |hz: f64| (hz * rate_scale).round() as u32;
    let periodic = |every_s: f64, dur_s: f64, kind: OutageKind| -> Vec<Outage> {
        let mut v = Vec::new();
        let mut t = every_s;
        while t < duration_s {
            v.push(Outage {
                at_s: t,
                dur_s,
                kind,
            });
            t += every_s;
        }
        v
    };
    let mut game_outages = periodic(17.0 * 60.0 + 3.0, 0.05, OutageKind::Flagged);
    game_outages.push(Outage {
        at_s: duration_s * 0.25,
        dur_s: (duration_s * 0.05).min(30.0),
        kind: OutageKind::Stall,
    });
    let mut voice_outages = periodic(23.0 * 60.0 + 7.0, 0.1, OutageKind::Stall);
    voice_outages.push(Outage {
        at_s: duration_s * 0.5,
        dur_s: (duration_s * 0.05).min(120.0),
        kind: OutageKind::Stall,
    });
    let mic_outages = periodic(7.0 * 60.0 + 11.0, 0.02, OutageKind::Flagged);
    vec![
        SimSourceCfg {
            role: AudioRole::Game,
            nominal_rate: r(48_000.0),
            skew_ppm: 300.0,
            packet_frames: (r(48_000.0) / 100) as usize,
            jitter_us: 1_000.0,
            spike_prob: 0.005,
            spike_us: 8_000.0,
            use_positions: true,
            start_us: 0.0,
            outages: game_outages,
            marker_interval_s: 4.0,
            seed: 1,
            marker_channel: None,
            absent: Vec::new(),
        },
        SimSourceCfg {
            role: AudioRole::Voice,
            nominal_rate: r(44_100.0),
            skew_ppm: -300.0,
            packet_frames: (r(44_100.0) / 100) as usize,
            jitter_us: 1_000.0,
            spike_prob: 0.005,
            spike_us: 8_000.0,
            use_positions: false,
            start_us: 300_000.0,
            outages: voice_outages,
            marker_interval_s: 4.0,
            seed: 2,
            marker_channel: None,
            absent: Vec::new(),
        },
        SimSourceCfg {
            role: AudioRole::Microphone,
            nominal_rate: r(96_000.0),
            skew_ppm: 150.0,
            packet_frames: (r(96_000.0) / 100) as usize,
            jitter_us: 500.0,
            spike_prob: 0.002,
            spike_us: 5_000.0,
            use_positions: true,
            start_us: 5_000_000.0,
            outages: mic_outages,
            marker_interval_s: 4.0,
            seed: 3,
            marker_channel: None,
            absent: Vec::new(),
        },
    ]
}

/// F-03d: the drift scenario with a second voice app (TeamSpeak-like) on the Voice track, with
/// its own clock (+200 ppm, 48 kHz, no device positions) and its markers on the right channel
/// (the first voice app's on the left). `absent`: when it is not running (see
/// [`two_voice_apps_absences`]).
pub(crate) fn two_voice_apps_scenario(
    rate_scale: f64,
    duration_s: f64,
    absent: Vec<(f64, f64)>,
) -> Vec<SimSourceCfg> {
    let r = |hz: f64| (hz * rate_scale).round() as u32;
    let mut sources = scenario(rate_scale, duration_s);
    sources[1].marker_channel = Some(0);
    sources.insert(
        2,
        SimSourceCfg {
            role: AudioRole::Voice,
            nominal_rate: r(48_000.0),
            skew_ppm: 200.0,
            packet_frames: (r(48_000.0) / 100) as usize,
            jitter_us: 1_000.0,
            spike_prob: 0.005,
            spike_us: 8_000.0,
            use_positions: false,
            start_us: 0.0,
            outages: vec![Outage {
                at_s: duration_s * 0.55,
                dur_s: 0.1,
                kind: OutageKind::Stall,
            }],
            marker_interval_s: 4.0,
            seed: 4,
            marker_channel: Some(1),
            absent,
        },
    );
    sources
}

/// The second voice app is not running when the recording starts, quits and restarts twice
/// (10 % of the run, then 37 s) and restarts once within 0.2 s (a gap shorter than the
/// re-anchor threshold: bridged with silence on the same anchor).
pub(crate) fn two_voice_apps_absences(duration_s: f64) -> Vec<(f64, f64)> {
    vec![
        (0.0, duration_s * 0.1),
        (duration_s * 0.3, duration_s * 0.1),
        (duration_s * 0.7, 37.0),
        (duration_s * 0.9, 0.2),
    ]
}

/// Per-source figures of merit.
pub(crate) struct Figures {
    pub role: AudioRole,
    pub input: usize,
    pub count: usize,
    pub expected: f64,
    pub max_abs_us: f64,
    pub final_max_us: f64,
    pub rms_us: f64,
    pub drift_err_ppm: f64,
    pub max_buffered_s: f64,
    pub overflow: u64,
}

/// Summarise and assert; the summary is printed before any assertion fires.
pub(crate) fn check(res: &SimResult, duration_s: f64, out_rate: u32) -> String {
    let mut summary = String::new();
    let mut figs = Vec::new();
    for s in &res.per_source {
        let settled: Vec<f64> = s
            .errors
            .iter()
            .filter(|(t, _)| *t > 30.0)
            .map(|(_, e)| *e)
            .collect();
        let n = settled.len().max(1) as f64;
        let max_abs = settled.iter().fold(0.0f64, |m, e| m.max(e.abs()));
        let mean = settled.iter().sum::<f64>() / n;
        let rms = (settled.iter().map(|e| e * e).sum::<f64>() / n).sqrt();
        let final_from = duration_s - 600.0_f64.min(duration_s / 4.0);
        let final_max = s
            .errors
            .iter()
            .filter(|(t, _)| *t > final_from)
            .fold(0.0f64, |m, (_, e)| m.max(e.abs()));
        let st = res
            .stats
            .sources
            .iter()
            .find(|x| x.role == s.role)
            .and_then(|x| x.inputs.get(s.input))
            .expect("stats for the input");
        let worst = s
            .errors
            .iter()
            .filter(|(t, _)| *t > 30.0)
            .max_by(|a, b| a.1.abs().total_cmp(&b.1.abs()))
            .copied()
            .unwrap_or_default();
        summary.push_str(&format!(
            "{:?}#{}: skew {:+.0} ppm est {:+.1} ppm | markers {} missing {} | err mean {:+.1} rms {:.1} max {:.1} µs (at {:.0} s) final {:.1} µs | buffered max {:.1} ms late {} overflow {} | silence {} dropped {} disc {} anchors {} underruns {}\n",
            s.role,
            s.input,
            s.skew_ppm,
            st.drift_ppm,
            settled.len(),
            s.missing,
            mean,
            rms,
            max_abs,
            worst.0,
            final_max,
            st.max_buffered_frames as f64 * 1e3 / out_rate as f64,
            st.late_frames,
            st.overflow_frames,
            st.silence_inserted_frames,
            st.dropped_input_frames,
            st.discontinuities,
            st.reanchors,
            st.underruns,
        ));
        figs.push(Figures {
            role: s.role,
            input: s.input,
            count: settled.len(),
            expected: s.expected_markers,
            max_abs_us: max_abs,
            final_max_us: final_max,
            rms_us: rms,
            drift_err_ppm: st.drift_ppm - s.skew_ppm,
            max_buffered_s: st.max_buffered_frames as f64 / out_rate as f64,
            overflow: st.overflow_frames,
        });
    }
    eprintln!("{summary}");
    for f in &figs {
        let role = format!("{:?}#{}", f.role, f.input);
        assert!(
            f.count as f64 > f.expected * 0.8,
            "{role}: too few markers measured"
        );
        assert!(f.max_abs_us < 2_000.0, "{role}: max A/V error");
        assert!(f.final_max_us < 1_000.0, "{role}: final error");
        assert!(f.rms_us < 500.0, "{role}: rms error");
        assert!(f.drift_err_ppm.abs() < 25.0, "{role}: drift estimate");
        // Bounded buffering: deadline (150 ms) + worst engine stall (300 ms) + margin.
        assert!(f.max_buffered_s < 0.75, "{role}: buffering");
        assert_eq!(f.overflow, 0, "{role}: overflow");
    }
    summary
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 4 simulated hours, full pipeline at a 1/24-scaled sample rate (2 kHz timeline,
    /// sources at 2 / 1.8375 / 4 kHz) with the linear kernel so it runs in seconds in debug
    /// builds. Timing behaviour (µs, ppm) is rate-independent; see the release-mode test below
    /// for the same scenario at full 48 kHz with the production sinc kernel.
    #[test]
    fn four_hours_skew_jitter_dropouts_scaled_rate() {
        let duration_s = 4.0 * 3600.0;
        let p = SimParams {
            out_rate: 2_000,
            quality: ResamplerQuality::Linear,
            duration_s,
            tick_us: 10_000.0,
            engine_hiccups: vec![(1000.0, 0.12), (7000.0, 0.14), (12_000.0, 0.3)],
            priming: 1024,
            sources: scenario(1.0 / 24.0, duration_s),
            wake: WakeModel::Polling,
        };
        let res = run(&p);
        let summary = check(&res, duration_s, p.out_rate);
        eprintln!("{summary}");
    }

    /// Production configuration (48 kHz, sinc) for 4 simulated hours. ~1–2 min in release;
    /// ignored in debug builds: `cargo test -p csl-audio --release -- --include-ignored`.
    #[test]
    #[cfg_attr(debug_assertions, ignore = "slow in debug; run with --release")]
    fn four_hours_skew_jitter_dropouts_full_rate() {
        let duration_s = 4.0 * 3600.0;
        let p = SimParams {
            out_rate: 48_000,
            quality: ResamplerQuality::Sinc,
            duration_s,
            tick_us: 10_000.0,
            engine_hiccups: vec![(1000.0, 0.12), (7000.0, 0.14), (12_000.0, 0.3)],
            priming: 2112,
            sources: scenario(1.0, duration_s),
            wake: WakeModel::Polling,
        };
        let res = run(&p);
        let summary = check(&res, duration_s, p.out_rate);
        eprintln!("{summary}");
    }

    fn wake_summary(name: &str, res: &SimResult) -> String {
        let st = &res.stats;
        format!(
            "{name}: {} engine runs for {} blocks ({:.2}/block); {} complete blocks: emission \
             lateness mean {} µs max {} µs; {} runs emitted an overdue block, timer late by \
             ≤ {} µs",
            res.wake.wakeups,
            st.blocks_emitted,
            res.wake.wakeups as f64 / st.blocks_emitted.max(1) as f64,
            st.ready_blocks,
            st.emit_lateness_mean_us,
            st.emit_lateness_max_us,
            res.wake.overdue_runs,
            res.wake.overdue_late_max_us,
        )
    }

    /// One timed wait on the Windows model ends at most this long after its deadline: the
    /// timeout is rounded up to whole ms (< 1 ms) and the wait ends on the next 15.625 ms tick.
    const WINDOWS_TIMER_SLACK_US: i64 = 1_000 + 15_625;

    /// T2.84: the Windows timer model ends timed waits on the tick grid, never early, and at
    /// most one ms round-up plus one tick late.
    #[test]
    fn windows_timer_model_rounds_up_to_ms_then_tick() {
        let t = TimerModel::WINDOWS_DEFAULT;
        let ms = |v| Duration::from_micros(v);
        // From a tick boundary, 1 µs .. 15.625 ms all end on the next tick.
        assert_eq!(t.expiry(15_625, ms(1)), 31_250);
        assert_eq!(t.expiry(15_625, ms(14_625)), 31_250);
        // 15 ms + 1 µs rounds up to 16 ms, past the next tick.
        assert_eq!(t.expiry(15_625, ms(15_001)), 46_875);
        assert_eq!(TimerModel::Exact.expiry(15_625, ms(1)), 15_626);
        let mut rng = Rng::new(7);
        for _ in 0..100_000 {
            let now = (rng.next_u64() % 10_000_000_000) as i64;
            let wait = 1 + (rng.next_u64() % 100_000) as i64;
            let end = t.expiry(now, ms(wait as u64));
            assert!(end >= now + wait && end - (now + wait) < WINDOWS_TIMER_SLACK_US);
            assert_eq!(end % 15_625, 0);
        }
    }

    /// T2.84 (review T77-08): the same 4-hour scenario as above, driven by the event-driven
    /// engine on the default Windows timer (timed waits rounded to ms, ending on 15.625 ms
    /// ticks). A/V sync meets the same bounds as the polling engine: wake-up timing never
    /// enters `pts_us`, and late timed wake-ups do not accumulate.
    #[test]
    fn four_hours_event_driven_windows_timer_scaled_rate() {
        let duration_s = 4.0 * 3600.0;
        let p = SimParams {
            out_rate: 2_000,
            quality: ResamplerQuality::Linear,
            duration_s,
            tick_us: 10_000.0,
            engine_hiccups: vec![(1000.0, 0.12), (7000.0, 0.14), (12_000.0, 0.3)],
            priming: 1024,
            sources: scenario(1.0 / 24.0, duration_s),
            wake: WakeModel::EventDriven(TimerModel::WINDOWS_DEFAULT),
        };
        let res = run(&p);
        check(&res, duration_s, p.out_rate);
        eprintln!("{}", wake_summary("windows timer", &res));
        assert!(res.wake.overdue_late_max_us < WINDOWS_TIMER_SLACK_US);
        assert!(res.stats.ready_blocks > 9 * res.stats.blocks_emitted / 10);
    }

    /// Scenario for the wake-up comparison: the drift scenario plus 3 s in which every source
    /// is silent at once, so blocks go out on the backstop timer alone.
    fn all_silent_scenario(duration_s: f64) -> Vec<SimSourceCfg> {
        let mut sources = scenario(1.0, duration_s);
        for s in &mut sources {
            s.outages.push(Outage {
                at_s: 60.0,
                dur_s: 3.0,
                kind: OutageKind::Stall,
            });
        }
        sources
    }

    /// T2.84: 48 kHz timeline (real block and packet durations), event-driven engine, exact
    /// (Linux) vs Windows default timer. Wake-ups are data-driven: a complete block goes out
    /// on the notification of the packet that completes it, so the coarse timer adds no
    /// emission latency to complete blocks, and at most one tick (+ 1 ms round-up) to a block
    /// emitted at its deadline while every source is silent. A/V figures are unaffected. The
    /// linear kernel keeps it fast in debug builds; wake-up timing does not depend on it.
    #[test]
    fn event_driven_exact_vs_windows_timer_full_rate() {
        let duration_s = 120.0;
        let params = |timer| SimParams {
            out_rate: 48_000,
            quality: ResamplerQuality::Linear,
            duration_s,
            tick_us: 10_000.0,
            engine_hiccups: vec![],
            priming: 1024,
            sources: all_silent_scenario(duration_s),
            wake: WakeModel::EventDriven(timer),
        };
        let (exact, win) = std::thread::scope(|s| {
            let exact = s.spawn(|| run(&params(TimerModel::Exact)));
            let win = run(&params(TimerModel::WINDOWS_DEFAULT));
            (exact.join().expect("exact-timer run"), win)
        });
        check(&exact, duration_s, 48_000);
        check(&win, duration_s, 48_000);
        eprintln!(
            "{}\n{}",
            wake_summary("exact timer", &exact),
            wake_summary("windows timer", &win)
        );
        for res in [&exact, &win] {
            // About two runs per block (block end + completing packet) plus 10 stats/s.
            assert!(res.wake.wakeups < 3 * res.stats.blocks_emitted);
            // The all-silent window emits ~140 blocks at their deadline.
            assert!(res.wake.overdue_runs > 100);
        }
        assert!(exact.wake.overdue_late_max_us <= 1, "{:?}", exact.wake);
        assert!(
            win.wake.overdue_late_max_us < WINDOWS_TIMER_SLACK_US,
            "{:?}",
            win.wake
        );
        assert!(
            win.wake.overdue_late_max_us > 1_000,
            "the tick model was not exercised"
        );
        // Complete blocks: no extra lateness from the coarse timer.
        let (e, w) = (&exact.stats, &win.stats);
        assert!(e.ready_blocks > 4_000 && w.ready_blocks > 4_000);
        assert!(
            w.emit_lateness_mean_us <= e.emit_lateness_mean_us + 1_000,
            "{} vs {}",
            w.emit_lateness_mean_us,
            e.emit_lateness_mean_us
        );
        assert!(
            w.emit_lateness_max_us <= e.emit_lateness_max_us + WINDOWS_TIMER_SLACK_US,
            "{} vs {}",
            w.emit_lateness_max_us,
            e.emit_lateness_max_us
        );
        // The same timeline is emitted.
        assert!(e.blocks_emitted.abs_diff(w.blocks_emitted) <= 1);
    }

    /// Full 48 kHz production chain over a shorter span (runs in debug).
    #[test]
    fn three_minutes_full_rate_sinc() {
        let duration_s = 180.0;
        let p = SimParams {
            out_rate: 48_000,
            quality: ResamplerQuality::Sinc,
            duration_s,
            tick_us: 10_000.0,
            engine_hiccups: vec![(100.0, 0.13)],
            priming: 1024,
            sources: scenario(1.0, duration_s),
            wake: WakeModel::Polling,
        };
        let res = run(&p);
        let summary = check(&res, duration_s, p.out_rate);
        eprintln!("{summary}");
    }

    /// F-03d checks on a two-voice-app run: both apps measured on the one Voice track, the
    /// second app never underruns while it is not running, and complete blocks are not held
    /// back by the absent app.
    fn check_two_voice_apps(res: &SimResult, long_absences: u64) {
        let voice = res
            .stats
            .sources
            .iter()
            .find(|s| s.role == AudioRole::Voice)
            .expect("voice stats");
        assert_eq!(voice.inputs.len(), 2);
        assert_eq!(
            res.per_source
                .iter()
                .filter(|s| s.role == AudioRole::Voice)
                .count(),
            2
        );
        // The first start and each restart after a long absence are anchored on the new
        // stream.
        assert!(voice.inputs[1].reanchors > long_absences, "{voice:?}");
        assert_eq!(voice.inputs[1].overflow_frames, 0);
        assert_eq!(voice.track_limited_frames, 0, "markers do not add up");
    }

    /// F-03d over 4 simulated hours (1/24-scaled rate, linear kernel), event-driven engine on
    /// the Windows timer model: two voice apps with opposite clock skews summed into the one
    /// Voice track, the second starting mid-recording, quitting and restarting. Every source
    /// meets the same A/V bounds as the single-app runs (no drift over hours, including the
    /// app whose stream restarted), and blocks still go out on the data notifications.
    #[test]
    fn four_hours_two_voice_apps_appear_and_disappear_scaled_rate() {
        let duration_s = 4.0 * 3600.0;
        let p = SimParams {
            out_rate: 2_000,
            quality: ResamplerQuality::Linear,
            duration_s,
            tick_us: 10_000.0,
            engine_hiccups: vec![(1000.0, 0.12), (7000.0, 0.14), (12_000.0, 0.3)],
            priming: 1024,
            sources: two_voice_apps_scenario(
                1.0 / 24.0,
                duration_s,
                two_voice_apps_absences(duration_s),
            ),
            wake: WakeModel::EventDriven(TimerModel::WINDOWS_DEFAULT),
        };
        let res = run(&p);
        check(&res, duration_s, p.out_rate);
        check_two_voice_apps(&res, 2);
        eprintln!("{}", wake_summary("two voice apps", &res));
        assert!(res.stats.ready_blocks > 9 * res.stats.blocks_emitted / 10);
    }

    /// F-03d on the production chain (48 kHz, sinc) over a shorter span (runs in debug). The
    /// second app starts at 15 s, quits for 10 s at 60 s and restarts within 0.2 s at 120 s,
    /// leaving it enough time after its last re-anchor for the drift estimate check.
    #[test]
    fn three_minutes_two_voice_apps_full_rate_sinc() {
        let duration_s = 180.0;
        let p = SimParams {
            out_rate: 48_000,
            quality: ResamplerQuality::Sinc,
            duration_s,
            tick_us: 10_000.0,
            engine_hiccups: vec![(100.0, 0.13)],
            priming: 1024,
            sources: two_voice_apps_scenario(
                1.0,
                duration_s,
                vec![(0.0, 15.0), (60.0, 10.0), (120.0, 0.2)],
            ),
            wake: WakeModel::EventDriven(TimerModel::Exact),
        };
        let res = run(&p);
        check(&res, duration_s, p.out_rate);
        check_two_voice_apps(&res, 1);
    }
}
