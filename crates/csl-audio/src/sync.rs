//! Clock alignment and drift correction of one capture source onto the capture timeline.
//!
//! ## Model
//! The engine owns an output timeline at `out_rate` (48 kHz) anchored at `epoch_us` on the
//! capture (QPC) clock: timeline frame `k` represents capture time `epoch_us + k / out_rate`.
//! Every source delivers packets stamped with the capture time of their first frame (WASAPI
//! `pu64QPCPosition`) and, when available, the device position (frame counter on the device
//! clock). The source's sample clock differs from QPC by up to a few hundred ppm and the
//! timestamps carry jitter.
//!
//! For each packet [`SourceSync`] computes where its first frame *will* land on the timeline
//! given the resampler state (`predicted`) and where it *should* land according to its
//! timestamp (`target`). The difference is the phase error `e`.
//!
//! * `|e|` above `reanchor_us` (first packet, stream restart, very long gap): the resampler is
//!   flushed and the stream is re-anchored exactly at `target` (no audio is synthesised for the
//!   gap; the timeline FIFO reads holes as silence).
//! * A gap (device position jump, `AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY`, or a timestamp
//!   jump beyond `gap_tolerance_us`): silence is inserted — the exact number of missing frames
//!   when the device position says so, otherwise derived from the timestamps.
//! * An overlap beyond tolerance: the overlapping input frames are dropped.
//! * Otherwise `e` drives a PI controller (after a 1-pole pre-filter with outlier clamping)
//!   whose output is the resampler's relative ratio adjustment, clamped to ±`max_adjust_ppm`.
//!   With error dynamics `de/dt = δ + u` (δ = source clock skew, u = adjustment) the control
//!   law `u = −(Kp·e + ∫Ki·e)` gives a critically damped second-order loop
//!   (`Kp = 2ζωn`, `Ki = ωn²`); the integrator converges to the skew, reported as `drift_ppm`.
//!   A wider bandwidth is used for the first seconds after (re)start ("acquisition") and a
//!   narrow one afterwards, so timestamp jitter averages out.

use crate::resampler::{Resampler, ResamplerQuality};
use crate::timeline::TimelineFifo;

/// One packet of captured audio, already converted to interleaved stereo `f32`.
#[derive(Debug, Clone, PartialEq)]
pub struct SourcePacket {
    /// Native sample rate of `samples`.
    pub sample_rate: u32,
    /// Interleaved stereo frames.
    pub samples: Vec<f32>,
    /// Capture-clock time (µs) of the first frame.
    pub timestamp_us: i64,
    /// Device position (frames, device clock) of the first frame, if known.
    pub device_position: Option<u64>,
    /// The device reported a glitch before this packet (`DATA_DISCONTINUITY`).
    pub discontinuity: bool,
}

impl SourcePacket {
    pub fn frames(&self) -> usize {
        self.samples.len() / 2
    }
}

/// Tuning of the synchroniser. Defaults are the production values.
#[derive(Debug, Clone, PartialEq)]
pub struct SyncConfig {
    pub out_rate: u32,
    pub quality: ResamplerQuality,
    /// Clamp of the resampler ratio adjustment (ppm).
    pub max_adjust_ppm: f64,
    /// Loop natural frequency during acquisition (rad/s).
    pub acquire_bandwidth: f64,
    /// Loop natural frequency in steady state (rad/s).
    pub track_bandwidth: f64,
    /// Seconds of acquisition after a (re)start.
    pub acquire_secs: f64,
    /// Seconds of acquisition bandwidth after a re-anchor (phase re-acquisition; the
    /// frequency estimate is kept).
    pub reacquire_secs: f64,
    pub damping: f64,
    /// Time constant of the error pre-filter (s).
    pub error_filter_secs: f64,
    /// Per-packet innovation clamp of the pre-filter (µs), rejects timestamp outliers.
    pub outlier_clamp_us: f64,
    /// Unflagged timestamp gap that triggers silence insertion (µs).
    pub gap_tolerance_us: f64,
    /// Unflagged timestamp overlap that triggers dropping (µs).
    pub overlap_tolerance_us: f64,
    /// Tolerance used when the device flagged a discontinuity without a usable position (µs).
    pub discontinuity_tolerance_us: f64,
    /// Errors beyond this re-anchor the stream instead of inserting/dropping (µs).
    pub reanchor_us: f64,
}

impl Default for SyncConfig {
    fn default() -> Self {
        Self {
            out_rate: 48_000,
            quality: ResamplerQuality::Sinc,
            max_adjust_ppm: 1_000.0,
            acquire_bandwidth: 0.5,
            track_bandwidth: 0.1,
            acquire_secs: 15.0,
            reacquire_secs: 5.0,
            damping: 1.0,
            error_filter_secs: 0.5,
            outlier_clamp_us: 4_000.0,
            gap_tolerance_us: 20_000.0,
            overlap_tolerance_us: 20_000.0,
            discontinuity_tolerance_us: 2_000.0,
            reanchor_us: 250_000.0,
        }
    }
}

/// Counters and controller state for diagnostics / UI.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SyncStats {
    /// Estimated source clock skew vs. the capture clock (ppm, + = source runs fast).
    pub drift_ppm: f64,
    /// Current resampler ratio adjustment (ppm).
    pub adjust_ppm: f64,
    /// Filtered phase error (µs, + = audio would play late).
    pub phase_error_us: f64,
    pub packets: u64,
    pub input_frames: u64,
    /// Input-rate frames of silence synthesised for gaps.
    pub silence_inserted_frames: u64,
    /// Input frames dropped because of overlaps.
    pub dropped_input_frames: u64,
    pub discontinuities: u64,
    pub reanchors: u64,
    /// Capture time of the last packet (µs).
    pub last_packet_us: Option<i64>,
}

/// Aligns one source to the output timeline.
#[derive(Debug)]
pub struct SourceSync {
    cfg: SyncConfig,
    epoch_us: i64,
    resampler: Option<Resampler>,
    /// Timeline index of the next frame the resampler will output.
    next_out: i64,
    expected_position: Option<u64>,
    filtered_err_us: f64,
    /// Integrator = frequency estimate (dimensionless; + = source fast).
    freq: f64,
    secs_since_start: f64,
    /// Use acquisition bandwidth while `secs_since_start` is below this.
    acquire_until: f64,
    scratch: Vec<f32>,
    stats: SyncStats,
}

impl SourceSync {
    pub fn new(cfg: SyncConfig, epoch_us: i64) -> Self {
        let acquire_until = cfg.acquire_secs;
        Self {
            cfg,
            epoch_us,
            resampler: None,
            next_out: 0,
            expected_position: None,
            filtered_err_us: 0.0,
            freq: 0.0,
            secs_since_start: 0.0,
            acquire_until,
            scratch: Vec::new(),
            stats: SyncStats::default(),
        }
    }

    pub fn stats(&self) -> &SyncStats {
        &self.stats
    }

    pub fn config(&self) -> &SyncConfig {
        &self.cfg
    }

    /// Timeline index of the next frame this source will write.
    pub fn next_out(&self) -> i64 {
        self.next_out
    }

    fn us_to_frames(&self, us: f64) -> f64 {
        us * self.cfg.out_rate as f64 / 1e6
    }

    fn frames_to_us(&self, frames: f64) -> f64 {
        frames * 1e6 / self.cfg.out_rate as f64
    }

    /// Predicted timeline position (fractional frames) of the next input frame.
    fn predicted(&self) -> f64 {
        match &self.resampler {
            Some(r) => self.next_out as f64 + r.pending_input_frames() / r.step(),
            None => self.next_out as f64,
        }
    }

    /// Ingest one packet; resampled output is written to `fifo`.
    pub fn push(&mut self, pkt: &SourcePacket, fifo: &mut TimelineFifo) {
        let frames = pkt.frames();
        if frames == 0 || pkt.sample_rate == 0 {
            return;
        }
        self.stats.packets += 1;
        self.stats.input_frames += frames as u64;
        self.stats.last_packet_us = Some(pkt.timestamp_us);
        let target = self.us_to_frames((pkt.timestamp_us - self.epoch_us) as f64);

        // (Re)create the resampler on first use or when the native rate changed
        // (device switched). A new device means a new clock: restart acquisition.
        let rate_changed = self
            .resampler
            .as_ref()
            .is_none_or(|r| r.in_rate() != pkt.sample_rate);
        let mut drop = 0usize;
        if rate_changed {
            if self.resampler.is_some() {
                self.flush(fifo);
                self.freq = 0.0;
            }
            self.resampler = Some(Resampler::new(
                pkt.sample_rate,
                self.cfg.out_rate,
                self.cfg.quality,
            ));
            self.anchor(target);
            self.secs_since_start = 0.0;
            self.acquire_until = self.cfg.acquire_secs;
        } else {
            // Overlap beyond what this packet holds is handled by the next packet(s).
            drop = self.align(pkt, target, fifo).min(frames);
        }
        self.expected_position = pkt.device_position.map(|p| p + frames as u64);

        // Drop input that overlaps already-placed audio.
        let input: &[f32] = &pkt.samples[drop * 2..];
        self.stats.dropped_input_frames += drop as u64;
        if input.is_empty() {
            return;
        }

        // Control update on the residual error of the first frame actually fed.
        let first_target = target + drop as f64 * self.cfg.out_rate as f64 / pkt.sample_rate as f64;
        let dt = frames as f64 / pkt.sample_rate as f64;
        self.control(first_target, dt);

        self.scratch.clear();
        // INVARIANT: the resampler was created above.
        let r = self.resampler.as_mut().expect("resampler exists");
        let produced = r.process(input, &mut self.scratch);
        fifo.write(self.next_out, &self.scratch);
        self.next_out += produced as i64;
    }

    /// Gap / overlap / discontinuity handling before the packet is fed. Returns the number
    /// of leading input frames of `pkt` to drop.
    fn align(&mut self, pkt: &SourcePacket, target: f64, fifo: &mut TimelineFifo) -> usize {
        // A continuous device position is the most reliable evidence; the WASAPI flag is
        // only used when positions are unavailable.
        let (flagged, position_gap) = match (pkt.device_position, self.expected_position) {
            (Some(pos), Some(expected)) => (
                pos != expected,
                Some(pos as i64 - expected as i64).filter(|g| *g != 0),
            ),
            _ => (pkt.discontinuity, None),
        };
        if flagged {
            self.stats.discontinuities += 1;
        }

        // Exact repair from the device position when it moved forward by a sane amount.
        let step = self.resampler.as_ref().map_or(1.0, |r| r.step());
        let mut used_position = false;
        if let Some(gap) = position_gap {
            let gap_us = gap as f64 * 1e6 / pkt.sample_rate as f64;
            if gap > 0 && gap_us < self.cfg.reanchor_us {
                self.insert_silence(gap as usize, fifo);
                used_position = true;
            }
        }

        let err_us = self.frames_to_us(self.predicted() - target);
        let (gap_tol, overlap_tol) = if flagged && !used_position {
            (
                self.cfg.discontinuity_tolerance_us,
                self.cfg.discontinuity_tolerance_us,
            )
        } else {
            (self.cfg.gap_tolerance_us, self.cfg.overlap_tolerance_us)
        };
        if err_us.abs() > self.cfg.reanchor_us {
            self.flush(fifo);
            self.anchor(target);
            // The anchor is a single (jittery) timestamp: re-acquire the phase quickly.
            self.acquire_until = self
                .acquire_until
                .max(self.secs_since_start + self.cfg.reacquire_secs);
            0
        } else if err_us < -gap_tol {
            // Late: audio is missing → silence.
            let frames = (self.us_to_frames(-err_us) * step).round() as usize;
            self.insert_silence(frames, fifo);
            0
        } else if err_us > overlap_tol {
            // Early: this time span is already covered → drop input.
            (self.us_to_frames(err_us) * step).round() as usize
        } else {
            0
        }
    }

    fn insert_silence(&mut self, input_frames: usize, fifo: &mut TimelineFifo) {
        self.stats.silence_inserted_frames += input_frames as u64;
        self.feed_silence(input_frames, fifo);
    }

    fn feed_silence(&mut self, input_frames: usize, fifo: &mut TimelineFifo) {
        if input_frames == 0 {
            return;
        }
        self.scratch.clear();
        // INVARIANT: only called once the resampler exists.
        let r = self.resampler.as_mut().expect("resampler exists");
        let produced = r.process_silence(input_frames, &mut self.scratch);
        fifo.write(self.next_out, &self.scratch);
        self.next_out += produced as i64;
    }

    /// Emit the resampler's look-ahead tail (so the last real samples are not lost).
    fn flush(&mut self, fifo: &mut TimelineFifo) {
        if let Some(r) = self.resampler.as_ref() {
            let tail = r.lookahead_frames();
            self.feed_silence(tail, fifo);
        }
    }

    fn anchor(&mut self, target: f64) {
        if let Some(r) = self.resampler.as_mut() {
            r.reset();
        }
        self.next_out = target.round() as i64;
        self.filtered_err_us = 0.0;
        self.stats.reanchors += 1;
    }

    fn control(&mut self, target: f64, dt: f64) {
        let err_us = self.frames_to_us(self.predicted() - target);
        let alpha = dt / (self.cfg.error_filter_secs + dt);
        let clamp = self.cfg.outlier_clamp_us;
        let innovation = (err_us - self.filtered_err_us).clamp(-clamp, clamp);
        self.filtered_err_us += alpha * innovation;

        self.secs_since_start += dt;
        let wn = if self.secs_since_start < self.acquire_until {
            self.cfg.acquire_bandwidth
        } else {
            self.cfg.track_bandwidth
        };
        let kp = 2.0 * self.cfg.damping * wn;
        let ki = wn * wn;
        let e = self.filtered_err_us * 1e-6;
        let max = self.cfg.max_adjust_ppm * 1e-6;
        self.freq = (self.freq + ki * e * dt).clamp(-max, max);
        let u = (-(kp * e + self.freq)).clamp(-max, max);
        if let Some(r) = self.resampler.as_mut() {
            r.set_adjust(u);
        }
        self.stats.drift_ppm = self.freq * 1e6;
        self.stats.adjust_ppm = u * 1e6;
        self.stats.phase_error_us = self.filtered_err_us;
    }
}

/// Sanitises device positions reported by a capture stream before they are trusted by
/// [`SourceSync`]: some endpoints (and possibly virtual loopback devices) report 0 or
/// non-advancing positions. Positions are passed through only once two consecutive packets
/// were contiguous, and are disabled again if they ever move backwards or stall.
#[derive(Debug, Clone, Default)]
pub struct DevicePositionFilter {
    last: Option<(u64, u64)>,
    trusted: bool,
}

impl DevicePositionFilter {
    pub fn new() -> Self {
        Self::default()
    }

    /// `position` of the first frame of a packet with `frames` frames.
    pub fn filter(&mut self, position: u64, frames: u64) -> Option<u64> {
        if let Some((last_pos, last_frames)) = self.last {
            let expected = last_pos + last_frames;
            if position == expected {
                self.trusted = true;
            } else if position < expected || position == last_pos {
                // Backwards or stalled: the counter is not usable (or the stream restarted).
                self.trusted = false;
            }
            // position > expected: a genuine gap; keep the current trust state.
        }
        self.last = Some((position, frames));
        self.trusted.then_some(position)
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pkt(ts_us: i64, frames: usize, pos: Option<u64>, disc: bool) -> SourcePacket {
        SourcePacket {
            sample_rate: 48_000,
            samples: vec![0.25; frames * 2],
            timestamp_us: ts_us,
            device_position: pos,
            discontinuity: disc,
        }
    }

    #[test]
    fn position_filter_requires_contiguity() {
        let mut f = DevicePositionFilter::new();
        assert_eq!(f.filter(0, 480), None);
        assert_eq!(f.filter(0, 480), None, "stalled counter is not trusted");
        assert_eq!(f.filter(480, 480), Some(480));
        assert_eq!(f.filter(960, 480), Some(960));
        assert_eq!(f.filter(4800, 480), Some(4800), "gap keeps trust");
        assert_eq!(f.filter(100, 480), None, "backwards drops trust");
    }

    #[test]
    fn first_packet_anchors_at_its_timestamp() {
        let epoch = 1_000_000;
        let mut s = SourceSync::new(SyncConfig::default(), epoch);
        let mut fifo = TimelineFifo::new(0, 96_000);
        // 100 ms after epoch → timeline index 4800; the sinc look-ahead (16 frames) is held.
        s.push(&pkt(epoch + 100_000, 480, Some(0), false), &mut fifo);
        assert_eq!(fifo.end(), 4800 + 480 - 16);
        assert!(fifo.covers(4800, 464));
        assert_eq!(s.stats().reanchors, 1);
    }

    #[test]
    fn position_gap_inserts_exact_silence() {
        let mut s = SourceSync::new(SyncConfig::default(), 0);
        let mut fifo = TimelineFifo::new(0, 96_000);
        s.push(&pkt(0, 480, Some(0), false), &mut fifo);
        s.push(&pkt(10_000, 480, Some(480), false), &mut fifo);
        // 3 packets lost; timestamp jittered by 700 µs, position exact.
        s.push(&pkt(50_700, 480, Some(2_400), true), &mut fifo);
        assert_eq!(s.stats().silence_inserted_frames, 1_440);
        assert_eq!(s.stats().discontinuities, 1);
        assert_eq!(s.stats().dropped_input_frames, 0);
    }

    #[test]
    fn timestamp_gap_and_overlap_without_positions() {
        let mut s = SourceSync::new(SyncConfig::default(), 0);
        let mut fifo = TimelineFifo::new(0, 96_000);
        s.push(&pkt(0, 480, None, false), &mut fifo);
        // 50 ms gap, no flag → 2400 frames of silence.
        s.push(&pkt(60_000, 480, None, false), &mut fifo);
        let sil = s.stats().silence_inserted_frames;
        assert!((2_399..=2_401).contains(&sil), "{sil}");
        // Overlap: packet claims to start 30 ms earlier than continuity (70 ms).
        s.push(&pkt(40_000, 480, None, false), &mut fifo);
        assert_eq!(s.stats().dropped_input_frames, 480);
        // Small jitter is absorbed by the controller, not by insert/drop.
        let before = s.stats().clone();
        s.push(&pkt(73_000, 480, None, false), &mut fifo);
        assert_eq!(
            s.stats().silence_inserted_frames,
            before.silence_inserted_frames
        );
        assert_eq!(s.stats().dropped_input_frames, before.dropped_input_frames);
    }

    #[test]
    fn long_gap_reanchors_and_rate_change_restarts() {
        let mut s = SourceSync::new(SyncConfig::default(), 0);
        let mut fifo = TimelineFifo::new(0, 960_000);
        s.push(&pkt(0, 480, Some(0), false), &mut fifo);
        s.push(&pkt(10_000_000, 480, Some(480_000), false), &mut fifo);
        assert_eq!(s.stats().reanchors, 2);
        assert_eq!(s.next_out(), 480_000 + 480 - 16);
        let mut p = pkt(10_010_000, 441, None, false);
        p.sample_rate = 44_100;
        p.samples.truncate(441 * 2);
        s.push(&p, &mut fifo);
        assert_eq!(s.stats().reanchors, 3);
        assert!(s.stats().drift_ppm.abs() < 1.0);
    }
}
