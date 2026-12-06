//! Deterministic simulations of the complete pipeline (sources → sync → resample → mix →
//! "encoder" → timestamps) with skewed source clocks, timestamp jitter, dropouts and stalls,
//! run in simulated time (no sleeping).
//!
//! Each synthetic source emits single-sample impulses ("markers") at known *true* capture
//! times. The separate-track output is decoded (PCM test encoder) and every marker is located
//! with sub-sample precision; its offset from the true capture time is exactly the A/V sync
//! error a viewer would see against video stamped on the same capture clock.

use crate::aac::testing::{PcmTestEncoder, PcmTestEncoderFactory};
use crate::aac::{AAC_FRAME_SAMPLES, EncodedAudioFrame};
use crate::engine::{CoreConfig, EngineCore};
use crate::resampler::ResamplerQuality;
use crate::sync::{SourcePacket, SyncConfig};
use csl_contracts::clip::AudioRole;
use csl_contracts::settings::AudioSettings;
use std::collections::{HashMap, VecDeque};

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
}

pub(crate) struct SimSource {
    cfg: SimSourceCfg,
    true_rate: f64,
    epoch_us: f64,
    next_frame: u64,
    marker_every: u64,
    discontinuity: bool,
    rng: Rng,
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
            delivered_markers: Vec::new(),
        }
    }

    fn frame_time(&self, n: u64) -> f64 {
        self.epoch_us + self.cfg.start_us + n as f64 * 1e6 / self.true_rate
    }

    fn outage_at(&self, t_us: f64) -> Option<OutageKind> {
        let rel = (t_us - self.epoch_us) / 1e6;
        self.cfg
            .outages
            .iter()
            .find(|o| rel >= o.at_s && rel < o.at_s + o.dur_s)
            .map(|o| o.kind)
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
                        samples[2 * i] = v;
                        samples[2 * i + 1] = v;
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

/// Locates markers in one decoded track.
struct MarkerAnalyzer {
    rate: u32,
    epoch_us: i64,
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
    fn new(rate: u32, epoch_us: i64, mut markers_us: Vec<f64>) -> Self {
        markers_us.sort_by(f64::total_cmp);
        let pending = markers_us
            .into_iter()
            .map(|t| (t - epoch_us as f64) * rate as f64 / 1e6)
            .collect();
        Self {
            rate,
            epoch_us,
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
        self.buf.extend(pcm.chunks_exact(2).map(|s| s[0]));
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
}

pub(crate) struct SourceResult {
    pub role: AudioRole,
    pub skew_ppm: f64,
    pub errors: Vec<(f64, f64)>,
    pub missing: usize,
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
    let mut core =
        EngineCore::new(cfg, &settings, &roles, &factory, epoch_us).expect("engine core builds");
    let mut sources: Vec<SimSource> = p
        .sources
        .iter()
        .map(|c| SimSource::new(c.clone(), epoch_us))
        .collect();

    // First pass is streaming: markers are generated as we go, so analyzers receive the
    // expected marker list lazily. Collect frames per role and analyse incrementally.
    let mut analyzers: HashMap<AudioRole, MarkerAnalyzer> = HashMap::new();
    let mut seen_markers: HashMap<AudioRole, usize> = HashMap::new();
    for s in &p.sources {
        analyzers.insert(
            s.role,
            MarkerAnalyzer::new(p.out_rate, epoch_us, Vec::new()),
        );
        seen_markers.insert(s.role, 0);
    }
    let mut packets = Vec::new();
    let mut frames = Vec::new();
    let end_us = epoch_us as f64 + p.duration_s * 1e6;
    let mut now = epoch_us as f64;
    while now < end_us {
        now += p.tick_us;
        let rel = (now - epoch_us as f64) / 1e6;
        if p.engine_hiccups
            .iter()
            .any(|(at, d)| rel >= *at && rel < at + d)
        {
            continue;
        }
        let now_i = now as i64;
        for (i, src) in sources.iter_mut().enumerate() {
            src.generate(now, &mut packets);
            for pkt in packets.drain(..) {
                core.push(i, &pkt, now_i);
            }
            // Register newly delivered markers with the analyzer.
            let role = src.cfg.role;
            let seen = seen_markers.get_mut(&role).expect("role registered");
            let an = analyzers.get_mut(&role).expect("role registered");
            for t in &src.delivered_markers[*seen..] {
                an.pending
                    .push_back((t - epoch_us as f64) * p.out_rate as f64 / 1e6);
            }
            *seen = src.delivered_markers.len();
        }
        core.process(now_i, &mut frames).expect("process");
        for f in frames.drain(..) {
            if let Some(an) = analyzers.get_mut(&f.role) {
                an.feed(&f, p.priming);
            }
        }
    }
    let stats = core.stats();
    let per_source = p
        .sources
        .iter()
        .map(|s| {
            let an = analyzers.remove(&s.role).expect("role registered");
            SourceResult {
                role: s.role,
                skew_ppm: s.skew_ppm,
                errors: an.errors,
                missing: an.missing,
            }
        })
        .collect();
    SimResult { per_source, stats }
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
        },
    ]
}

/// Per-source figures of merit.
pub(crate) struct Figures {
    pub role: AudioRole,
    pub count: usize,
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
            .expect("stats for role");
        let worst = s
            .errors
            .iter()
            .filter(|(t, _)| *t > 30.0)
            .max_by(|a, b| a.1.abs().total_cmp(&b.1.abs()))
            .copied()
            .unwrap_or_default();
        summary.push_str(&format!(
            "{:?}: skew {:+.0} ppm est {:+.1} ppm | markers {} missing {} | err mean {:+.1} rms {:.1} max {:.1} µs (at {:.0} s) final {:.1} µs | buffered max {:.1} ms late {} overflow {} | silence {} dropped {} disc {} anchors {} underruns {}\n",
            s.role,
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
            count: settled.len(),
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
        let role = f.role;
        assert!(
            f.count as f64 > (duration_s - 30.0) / 4.0 * 0.8,
            "{role:?}: too few markers measured"
        );
        assert!(f.max_abs_us < 2_000.0, "{role:?}: max A/V error");
        assert!(f.final_max_us < 1_000.0, "{role:?}: final error");
        assert!(f.rms_us < 500.0, "{role:?}: rms error");
        assert!(f.drift_err_ppm.abs() < 25.0, "{role:?}: drift estimate");
        // Bounded buffering: deadline (150 ms) + worst engine stall (300 ms) + margin.
        assert!(f.max_buffered_s < 0.75, "{role:?}: buffering");
        assert_eq!(f.overflow, 0, "{role:?}: overflow");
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
        };
        let res = run(&p);
        let summary = check(&res, duration_s, p.out_rate);
        eprintln!("{summary}");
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
        };
        let res = run(&p);
        let summary = check(&res, duration_s, p.out_rate);
        eprintln!("{summary}");
    }
}
