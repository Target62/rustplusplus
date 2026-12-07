//! Mix-bus building blocks: smoothed per-source gain, peak limiter and level meters.
//!
//! * [`GainRamp`] — linear gain ramps (20 ms) whenever the target changes, so volume slider
//!   moves and enable/disable never produce zipper noise or clicks.
//! * [`Limiter`] — stereo-linked peak limiter, instantaneous attack / exponential release,
//!   threshold −1 dBFS, **zero latency** (no look-ahead, so timestamps are untouched). The
//!   output never exceeds the threshold; signals below it pass bit-exactly once the envelope
//!   has released.
//! * [`Level`] / [`MeterWindow`] — peak and RMS per block / per window for the UI VU display.

/// Linear gain smoother.
#[derive(Debug, Clone)]
pub struct GainRamp {
    current: f32,
    target: f32,
    step: f32,
    remaining: u32,
    ramp_frames: u32,
}

impl GainRamp {
    pub fn new(gain: f32, ramp_frames: u32) -> Self {
        Self {
            current: gain,
            target: gain,
            step: 0.0,
            remaining: 0,
            ramp_frames: ramp_frames.max(1),
        }
    }

    pub fn current(&self) -> f32 {
        self.current
    }

    pub fn target(&self) -> f32 {
        self.target
    }

    pub fn set_target(&mut self, gain: f32) {
        let gain = if gain.is_finite() { gain.max(0.0) } else { 0.0 };
        if gain == self.target {
            return;
        }
        self.target = gain;
        self.remaining = self.ramp_frames;
        self.step = (gain - self.current) / self.ramp_frames as f32;
    }

    /// Apply to interleaved stereo `buf` in place.
    pub fn apply(&mut self, buf: &mut [f32]) {
        let mut frames = buf.chunks_exact_mut(2);
        while self.remaining > 0 {
            let Some(f) = frames.next() else { return };
            self.remaining -= 1;
            self.current = if self.remaining == 0 {
                self.target
            } else {
                self.current + self.step
            };
            f[0] *= self.current;
            f[1] *= self.current;
        }
        let g = self.current;
        if g == 1.0 {
            return;
        }
        for f in frames {
            f[0] *= g;
            f[1] *= g;
        }
    }
}

/// Stereo-linked peak limiter.
#[derive(Debug, Clone)]
pub struct Limiter {
    threshold: f32,
    release_coef: f32,
    env: f32,
    /// Lowest gain applied since the last [`Limiter::take_min_gain`].
    min_gain: f32,
    /// Frames turned down since creation.
    limited_frames: u64,
}

/// −1 dBFS.
pub const LIMITER_THRESHOLD: f32 = 0.891_250_9;

impl Limiter {
    pub fn new(sample_rate: u32, threshold: f32, release_secs: f32) -> Self {
        Self {
            threshold,
            release_coef: (-1.0 / (release_secs * sample_rate as f32)).exp(),
            env: 0.0,
            min_gain: 1.0,
            limited_frames: 0,
        }
    }

    pub fn process(&mut self, buf: &mut [f32]) {
        for f in buf.chunks_exact_mut(2) {
            let peak = f[0].abs().max(f[1].abs());
            self.env = peak.max(self.env * self.release_coef);
            if self.env > self.threshold {
                let g = self.threshold / self.env;
                f[0] *= g;
                f[1] *= g;
                self.min_gain = self.min_gain.min(g);
                self.limited_frames += 1;
            }
        }
    }

    /// Frames turned down (gain < 1) since creation: how often a sum of sources went above
    /// the threshold. Nothing is clipped; these frames were made quieter.
    pub fn limited_frames(&self) -> u64 {
        self.limited_frames
    }

    /// Lowest gain applied since the previous call (1.0 = no limiting), for diagnostics.
    pub fn take_min_gain(&mut self) -> f32 {
        std::mem::replace(&mut self.min_gain, 1.0)
    }
}

/// Block level meter.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Level {
    /// Linear peak (max |sample|) of the last block.
    pub peak: f32,
    /// Linear RMS of the last block (both channels).
    pub rms: f32,
}

impl Level {
    pub fn measure(buf: &[f32]) -> Self {
        if buf.is_empty() {
            return Self::default();
        }
        let mut peak = 0.0f32;
        let mut sum = 0.0f64;
        for s in buf {
            peak = peak.max(s.abs());
            sum += (*s as f64) * (*s as f64);
        }
        Self {
            peak,
            rms: (sum / buf.len() as f64).sqrt() as f32,
        }
    }

    pub fn peak_dbfs(&self) -> f32 {
        to_dbfs(self.peak)
    }

    pub fn rms_dbfs(&self) -> f32 {
        to_dbfs(self.rms)
    }
}

/// Level accumulated over a metering window of several blocks (e.g. one recorder status
/// interval): maximum peak and mean energy, so short transients are not missed by a reader
/// that samples less often than blocks are produced.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct MeterWindow {
    pub peak: f32,
    pub sum_sq: f64,
    /// Interleaved samples accumulated (0 = empty window).
    pub samples: u64,
}

impl MeterWindow {
    /// Add one measured block of `samples` interleaved samples.
    pub fn add(&mut self, level: &Level, samples: usize) {
        self.peak = self.peak.max(level.peak);
        self.sum_sq += f64::from(level.rms) * f64::from(level.rms) * samples as f64;
        self.samples += samples as u64;
    }

    pub fn merge(&mut self, other: &MeterWindow) {
        self.peak = self.peak.max(other.peak);
        self.sum_sq += other.sum_sq;
        self.samples += other.samples;
    }

    pub fn is_empty(&self) -> bool {
        self.samples == 0
    }

    pub fn peak_dbfs(&self) -> f32 {
        to_dbfs(self.peak)
    }

    pub fn rms_dbfs(&self) -> f32 {
        if self.samples == 0 {
            return to_dbfs(0.0);
        }
        to_dbfs((self.sum_sq / self.samples as f64).sqrt() as f32)
    }
}

/// Linear → dBFS, floored at −120 dB.
pub fn to_dbfs(v: f32) -> f32 {
    if v <= 1e-6 { -120.0 } else { 20.0 * v.log10() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::TAU;

    fn sine(frames: usize, amp: f32) -> Vec<f32> {
        (0..frames)
            .flat_map(|n| {
                let v = amp * (TAU * 997.0 * n as f32 / 48_000.0).sin();
                [v, v]
            })
            .collect()
    }

    #[test]
    fn gain_accuracy_after_ramp() {
        let mut g = GainRamp::new(1.0, 960);
        g.set_target(0.5);
        let mut buf = sine(48_000, 0.5);
        g.apply(&mut buf);
        let lvl = Level::measure(&buf[960 * 2 * 2..]);
        let expected_rms = 0.25 / 2f32.sqrt();
        let err_db = 20.0 * (lvl.rms / expected_rms).log10();
        assert!(err_db.abs() < 0.01, "gain error {err_db} dB");
        assert_eq!(g.current(), 0.5);
        // Unity gain is bit exact; 2.0 doubles exactly.
        let src = sine(1000, 0.3);
        let mut a = src.clone();
        GainRamp::new(1.0, 960).apply(&mut a);
        assert_eq!(a, src);
        let mut b = src.clone();
        GainRamp::new(2.0, 960).apply(&mut b);
        assert!(b.iter().zip(&src).all(|(x, y)| *x == 2.0 * y));
    }

    #[test]
    fn gain_changes_have_no_zipper_steps() {
        // Constant DC through a ramp: consecutive gains differ by at most one ramp step.
        let mut g = GainRamp::new(1.0, 960);
        let mut buf = vec![1.0f32; 4_800 * 2];
        g.set_target(0.0);
        g.apply(&mut buf[..2_000]);
        g.set_target(2.0); // retarget mid-ramp
        g.apply(&mut buf[2_000..]);
        let max_jump = buf
            .chunks_exact(2)
            .zip(buf.chunks_exact(2).skip(1))
            .map(|(a, b)| (b[0] - a[0]).abs())
            .fold(0.0f32, f32::max);
        assert!(max_jump <= 2.0 / 960.0 * 1.01, "jump {max_jump}");
        assert_eq!(*buf.last().unwrap(), 2.0);
    }

    #[test]
    fn limiter_prevents_clipping_and_is_transparent_below_threshold() {
        let mut lim = Limiter::new(48_000, LIMITER_THRESHOLD, 0.1);
        // Two full-scale sources summed → peak 2.0.
        let mut loud = sine(48_000, 2.0);
        lim.process(&mut loud);
        let peak = loud.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        assert!(peak <= LIMITER_THRESHOLD + 1e-6, "peak {peak}");
        assert!(lim.take_min_gain() < 0.5);
        // Every frame whose envelope went over the threshold is counted (most of the sine).
        assert!(lim.limited_frames() > 24_000, "{}", lim.limited_frames());
        // Sustained gain reduction settles near threshold/2.0 (no pumping to silence).
        let tail = Level::measure(&loud[24_000..]);
        assert!(tail.peak > 0.85, "{tail:?}");

        let mut lim = Limiter::new(48_000, LIMITER_THRESHOLD, 0.1);
        let quiet = sine(48_000, 0.5);
        let mut q = quiet.clone();
        lim.process(&mut q);
        assert_eq!(q, quiet);
        assert_eq!(lim.take_min_gain(), 1.0);
        assert_eq!(lim.limited_frames(), 0);
    }

    #[test]
    fn limiter_releases_after_peak() {
        let mut lim = Limiter::new(48_000, LIMITER_THRESHOLD, 0.1);
        let mut buf = sine(4_800, 1.8);
        buf.extend(sine(48_000, 0.4));
        lim.process(&mut buf);
        // One second later the quiet signal is no longer attenuated.
        let src = sine(48_000, 0.4);
        let tail_out = &buf[buf.len() - 4_800..];
        let tail_in = &src[src.len() - 4_800..];
        for (o, i) in tail_out.iter().zip(tail_in) {
            assert!((o - i).abs() < 1e-6);
        }
    }

    #[test]
    fn levels_and_silence() {
        let mut w = MeterWindow::default();
        assert_eq!(w.rms_dbfs(), -120.0);
        w.add(&Level::measure(&[0.5; 64]), 64);
        w.add(&Level::measure(&[0.0; 64]), 64);
        assert!((w.peak_dbfs() - (-6.02)).abs() < 0.01);
        // Mean energy of half 0.5, half silence = 0.125 → RMS 0.354 (−9.03 dBFS).
        assert!((w.rms_dbfs() - (-9.03)).abs() < 0.01, "{}", w.rms_dbfs());
        let mut m = MeterWindow::default();
        m.merge(&w);
        assert_eq!(m, w);
        let l = Level::measure(&[0.0; 64]);
        assert_eq!(l.peak, 0.0);
        assert_eq!(l.rms_dbfs(), -120.0);
        let l = Level::measure(&sine(48_000, 1.0));
        assert!((l.rms_dbfs() + 3.01).abs() < 0.02, "{}", l.rms_dbfs());
        assert!(l.peak_dbfs().abs() < 0.01);
    }
}
