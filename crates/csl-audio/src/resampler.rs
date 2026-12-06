//! Stereo polyphase windowed-sinc resampler with continuously adjustable ratio.
//!
//! ## Why a local implementation (and not `rubato`)
//! The drift controller in [`crate::sync`] needs to know, at any time and to a fraction of a
//! sample, *which input position the next output sample will be taken from* (to predict where
//! a packet lands on the capture timeline), and it nudges the ratio every packet (~100×/s) by
//! a few ppm. This resampler is built around a single `f64` phase accumulator, so:
//! * ratio changes are phase-continuous (no buffer re-chunking, no click), at any granularity;
//! * the exact input position of the next output is exposed ([`Resampler::pending_input_frames`]);
//! * the kernel is centred, i.e. **zero group delay** in timestamp terms — the output sample at
//!   input position `p` represents the instant of input `p`;
//! * no allocation on the hot path, arbitrary input chunk sizes, no dependency churn.
//!
//! ## Kernel
//! Kaiser-windowed sinc (β = 8.0), 16 zero crossings per side at unity ratio (32 taps), cutoff
//! 0.91 × the lower Nyquist (≈ 21.8 kHz at 48 kHz — above the ~16–17 kHz low-pass that AAC-LC
//! applies at 160 kbit/s anyway). The kernel is tabulated at 512 phases with linear
//! interpolation between neighbouring phases; every phase row is normalised to unity DC gain.
//! For down-sampling the kernel is widened by `in/out` so the transition band stays the same in
//! absolute Hz. A cheap linear-interpolation mode exists for long simulations.

/// Kernel quality.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResamplerQuality {
    /// Production: 32-tap (at unity ratio) Kaiser-windowed sinc, ≥ 85 dB SNR on test tones (Kaiser β = 8 passband ripple bound).
    Sinc,
    /// Two-tap linear interpolation. Identical timing semantics; used for very long
    /// simulations where audio fidelity is irrelevant.
    Linear,
}

const KAISER_BETA: f64 = 8.0;
const ZERO_CROSSINGS: usize = 16;
const PHASES: usize = 512;
const CUTOFF: f64 = 0.91;

/// Streaming stereo resampler (interleaved `f32`).
#[derive(Debug, Clone)]
pub struct Resampler {
    in_rate: u32,
    out_rate: u32,
    quality: ResamplerQuality,
    /// Nominal input frames advanced per output frame (`in_rate / out_rate`).
    nominal_step: f64,
    /// Current relative ratio adjustment (`+1e-6` = 1 ppm more output per input).
    adjust: f64,
    /// Effective step = `nominal_step / (1 + adjust)`.
    step: f64,
    /// Taps per side.
    half: usize,
    /// `(PHASES + 1) × 2·half` coefficients (sinc mode only).
    table: Vec<f32>,
    /// Interleaved stereo input history + not yet consumed input.
    buf: Vec<f32>,
    /// Position (in input frames, relative to `buf` frame 0) of the next output frame.
    pos: f64,
    coefs: Vec<f32>,
}

impl Resampler {
    pub fn new(in_rate: u32, out_rate: u32, quality: ResamplerQuality) -> Self {
        assert!(in_rate > 0 && out_rate > 0, "sample rates must be non-zero");
        let nominal_step = in_rate as f64 / out_rate as f64;
        let (half, table) = match quality {
            ResamplerQuality::Linear => (1, Vec::new()),
            ResamplerQuality::Sinc => {
                // Relative cutoff in units of the *input* Nyquist frequency.
                let scale = (out_rate as f64 / in_rate as f64).min(1.0);
                let half = (ZERO_CROSSINGS as f64 / scale).ceil() as usize;
                (half, build_table(half, CUTOFF * scale))
            }
        };
        let mut r = Self {
            in_rate,
            out_rate,
            quality,
            nominal_step,
            adjust: 0.0,
            step: nominal_step,
            half,
            table,
            buf: Vec::new(),
            pos: 0.0,
            coefs: vec![0.0; 2 * half],
        };
        r.reset();
        r
    }

    pub fn in_rate(&self) -> u32 {
        self.in_rate
    }

    pub fn out_rate(&self) -> u32 {
        self.out_rate
    }

    pub fn quality(&self) -> ResamplerQuality {
        self.quality
    }

    /// Discard all state. The next input frame will map to the next output frame exactly.
    pub fn reset(&mut self) {
        self.buf.clear();
        self.buf.resize((self.half - 1) * 2, 0.0);
        self.pos = (self.half - 1) as f64;
    }

    /// Set the relative ratio adjustment (e.g. `250e-6` = +250 ppm more output samples per
    /// input sample). Phase-continuous; takes effect from the next output sample.
    pub fn set_adjust(&mut self, adjust: f64) {
        self.adjust = adjust;
        self.step = self.nominal_step / (1.0 + adjust);
    }

    pub fn adjust(&self) -> f64 {
        self.adjust
    }

    /// Current effective input frames per output frame.
    pub fn step(&self) -> f64 {
        self.step
    }

    /// Input frames already fed but not yet reached by the output position
    /// (i.e. distance from the next output's input position to the next input frame).
    pub fn pending_input_frames(&self) -> f64 {
        (self.buf.len() / 2) as f64 - self.pos
    }

    /// Additional input frames required before the frame currently at the input end can be
    /// output (filter look-ahead).
    pub fn lookahead_frames(&self) -> usize {
        self.half
    }

    /// Resample `input` (interleaved stereo) and append the result to `out`.
    /// Returns the number of output frames produced.
    pub fn process(&mut self, input: &[f32], out: &mut Vec<f32>) -> usize {
        debug_assert!(input.len().is_multiple_of(2));
        self.buf.extend_from_slice(input);
        self.run(out)
    }

    /// Feed `frames` frames of silence.
    pub fn process_silence(&mut self, frames: usize, out: &mut Vec<f32>) -> usize {
        self.buf.resize(self.buf.len() + frames * 2, 0.0);
        self.run(out)
    }

    fn run(&mut self, out: &mut Vec<f32>) -> usize {
        let frames = self.buf.len() / 2;
        let half = self.half;
        let mut produced = 0;
        match self.quality {
            ResamplerQuality::Linear => loop {
                let i = self.pos as usize;
                if i + 1 >= frames {
                    break;
                }
                let f = (self.pos - i as f64) as f32;
                let a = &self.buf[i * 2..i * 2 + 4];
                out.push(a[0] + (a[2] - a[0]) * f);
                out.push(a[1] + (a[3] - a[1]) * f);
                self.pos += self.step;
                produced += 1;
            },
            ResamplerQuality::Sinc => {
                let taps = 2 * half;
                loop {
                    let i = self.pos as usize;
                    if i + half >= frames {
                        break;
                    }
                    let ph = (self.pos - i as f64) * PHASES as f64;
                    let p0 = (ph as usize).min(PHASES - 1);
                    let frac = (ph - p0 as f64) as f32;
                    let r0 = &self.table[p0 * taps..(p0 + 1) * taps];
                    let r1 = &self.table[(p0 + 1) * taps..(p0 + 2) * taps];
                    for ((c, a), b) in self.coefs.iter_mut().zip(r0).zip(r1) {
                        *c = a + (b - a) * frac;
                    }
                    let start = (i + 1 - half) * 2;
                    let window = &self.buf[start..start + taps * 2];
                    let (mut l, mut r) = (0.0f32, 0.0f32);
                    for (c, x) in self.coefs.iter().zip(window.chunks_exact(2)) {
                        l += c * x[0];
                        r += c * x[1];
                    }
                    out.push(l);
                    out.push(r);
                    self.pos += self.step;
                    produced += 1;
                }
            }
        }
        // Drop history that can no longer be referenced.
        let keep_from = ((self.pos as usize) + 1).saturating_sub(half).min(frames);
        if keep_from > 0 {
            self.buf.drain(..keep_from * 2);
            self.pos -= keep_from as f64;
        }
        produced
    }
}

/// Modified Bessel function of the first kind, order 0 (power series).
fn bessel_i0(x: f64) -> f64 {
    let mut sum = 1.0;
    let mut term = 1.0;
    let q = x * x / 4.0;
    for k in 1..64 {
        term *= q / (k * k) as f64;
        sum += term;
        if term < sum * 1e-17 {
            break;
        }
    }
    sum
}

/// Build `(PHASES + 1)` rows of `2·half` taps. Row `p` holds the kernel for fractional
/// position `p / PHASES`; tap `j` multiplies input frame `i + j − (half − 1)`.
fn build_table(half: usize, cutoff: f64) -> Vec<f32> {
    let taps = 2 * half;
    let i0b = bessel_i0(KAISER_BETA);
    let mut table = Vec::with_capacity((PHASES + 1) * taps);
    for p in 0..=PHASES {
        let frac = p as f64 / PHASES as f64;
        let row: Vec<f64> = (0..taps)
            .map(|j| {
                let t = j as f64 - (half as f64 - 1.0) - frac;
                let u = t / half as f64;
                if u.abs() >= 1.0 {
                    return 0.0;
                }
                let w = bessel_i0(KAISER_BETA * (1.0 - u * u).sqrt()) / i0b;
                let x = std::f64::consts::PI * cutoff * t;
                let sinc = if x.abs() < 1e-12 { 1.0 } else { x.sin() / x };
                cutoff * sinc * w
            })
            .collect();
        let sum: f64 = row.iter().sum();
        table.extend(row.iter().map(|v| (v / sum) as f32));
    }
    table
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::TAU;

    fn sine(rate: u32, freq: f64, frames: usize, amp: f64) -> Vec<f32> {
        (0..frames)
            .flat_map(|n| {
                let v = (amp * (TAU * freq * n as f64 / rate as f64).sin()) as f32;
                [v, -v]
            })
            .collect()
    }

    /// SNR (dB) of `out` against the ideal sine evaluated at the recorded input positions.
    fn snr_db(out: &[f32], positions: &[f64], in_rate: u32, freq: f64, skip: usize) -> f64 {
        let (mut sig, mut err) = (0.0f64, 0.0f64);
        for (k, p) in positions.iter().enumerate().skip(skip) {
            let ideal = (TAU * freq * p / in_rate as f64).sin() * 0.5;
            let l = out[2 * k] as f64;
            let r = out[2 * k + 1] as f64;
            sig += ideal * ideal * 2.0;
            err += (l - ideal).powi(2) + (r + ideal).powi(2);
        }
        10.0 * (sig / err).log10()
    }

    /// Run in chunks, recording the input position of every output frame.
    fn run_tracked(
        r: &mut Resampler,
        input: &[f32],
        chunk: usize,
        mut on_chunk: impl FnMut(usize, &mut Resampler),
    ) -> (Vec<f32>, Vec<f64>) {
        let mut out = Vec::new();
        let mut positions = Vec::new();
        let mut fed = 0usize;
        for (ci, c) in input.chunks(chunk * 2).enumerate() {
            on_chunk(ci, r);
            // Input index of the next output = fed − pending (absolute, first input = 0).
            let p0 = fed as f64 - r.pending_input_frames();
            let step = r.step();
            let n = r.process(c, &mut out);
            fed += c.len() / 2;
            positions.extend((0..n).map(|k| p0 + k as f64 * step));
        }
        (out, positions)
    }

    #[test]
    fn passband_tone_is_accurate_44k1_to_48k() {
        let mut r = Resampler::new(44_100, 48_000, ResamplerQuality::Sinc);
        let input = sine(44_100, 1_000.0, 44_100, 0.5);
        let (out, pos) = run_tracked(&mut r, &input, 441, |_, _| {});
        let expected = 48_000.0 * (44_100.0 - 16.0) / 44_100.0;
        assert!(
            (out.len() as f64 / 2.0 - expected).abs() < 2.0,
            "{}",
            out.len() / 2
        );
        let snr = snr_db(&out, &pos, 44_100, 1_000.0, 64);
        assert!(snr > 85.0, "SNR {snr:.1} dB");
        // 15 kHz is still in the passband.
        let mut r = Resampler::new(44_100, 48_000, ResamplerQuality::Sinc);
        let input = sine(44_100, 15_000.0, 44_100, 0.5);
        let (out, pos) = run_tracked(&mut r, &input, 441, |_, _| {});
        let snr = snr_db(&out, &pos, 44_100, 15_000.0, 64);
        assert!(snr > 60.0, "15 kHz SNR {snr:.1} dB");
    }

    #[test]
    fn downsampling_rejects_aliases() {
        // 30 kHz at 96 kHz must not alias into the 48 kHz output (would land at 18 kHz).
        let mut r = Resampler::new(96_000, 48_000, ResamplerQuality::Sinc);
        let input = sine(96_000, 30_000.0, 96_000, 0.5);
        let mut out = Vec::new();
        r.process(&input, &mut out);
        let rms = (out[400..].iter().map(|v| (*v as f64).powi(2)).sum::<f64>()
            / (out.len() - 400) as f64)
            .sqrt();
        let db = 20.0 * (rms / (0.5 / 2f64.sqrt())).log10();
        assert!(db < -70.0, "alias level {db:.1} dB");
        // While 1 kHz passes cleanly.
        let mut r = Resampler::new(96_000, 48_000, ResamplerQuality::Sinc);
        let input = sine(96_000, 1_000.0, 96_000, 0.5);
        let (out, pos) = run_tracked(&mut r, &input, 960, |_, _| {});
        let snr = snr_db(&out, &pos, 96_000, 1_000.0, 64);
        assert!(snr > 80.0, "SNR {snr:.1} dB");
    }

    #[test]
    fn ratio_steering_is_click_free() {
        // Flip between −1000 and +1000 ppm every 10 ms chunk: worst case steering.
        let mut r = Resampler::new(48_000, 48_000, ResamplerQuality::Sinc);
        let input = sine(48_000, 1_000.0, 96_000, 0.5);
        let (out, pos) = run_tracked(&mut r, &input, 480, |ci, r| {
            r.set_adjust(if ci % 2 == 0 { 1e-3 } else { -1e-3 })
        });
        let snr = snr_db(&out, &pos, 48_000, 1_000.0, 64);
        assert!(snr > 85.0, "SNR with steering {snr:.1} dB");
        // Largest sample-to-sample step stays that of a 1 kHz sine (no discontinuity).
        let max_step = out
            .chunks_exact(2)
            .zip(out.chunks_exact(2).skip(1))
            .skip(64)
            .map(|(a, b)| (b[0] - a[0]).abs())
            .fold(0.0f32, f32::max);
        let sine_max_step = (TAU * 1_000.0 / 48_000.0 * 0.5) as f32;
        assert!(
            max_step < sine_max_step * 1.01,
            "{max_step} vs {sine_max_step}"
        );
    }

    #[test]
    fn adjust_changes_output_count_exactly() {
        for adj in [-1e-3, -3e-4, 0.0, 3e-4, 1e-3] {
            let mut r = Resampler::new(48_000, 48_000, ResamplerQuality::Linear);
            r.set_adjust(adj);
            let input = vec![0.0f32; 480_000 * 2];
            let mut out = Vec::new();
            let n = r.process(&input, &mut out);
            let expected = 480_000.0 * (1.0 + adj);
            assert!(
                (n as f64 - expected).abs() <= 2.0,
                "adj {adj}: {n} vs {expected}"
            );
        }
    }

    #[test]
    fn dc_gain_is_unity_at_every_phase() {
        let mut r = Resampler::new(44_100, 48_000, ResamplerQuality::Sinc);
        let input: Vec<f32> = std::iter::repeat_n([0.5f32, -0.25], 20_000)
            .flatten()
            .collect();
        let mut out = Vec::new();
        r.process(&input, &mut out);
        for f in out.chunks_exact(2).skip(32) {
            assert!(
                (f[0] - 0.5).abs() < 1e-5 && (f[1] + 0.25).abs() < 1e-5,
                "{f:?}"
            );
        }
    }

    #[test]
    fn timing_is_zero_delay_and_chunking_invariant() {
        // An impulse at input frame 1000 at equal rates appears at output frame 1000.
        let mut input = vec![0.0f32; 4_000];
        input[2_000] = 1.0;
        let mut a = Resampler::new(48_000, 48_000, ResamplerQuality::Sinc);
        let mut out_a = Vec::new();
        a.process(&input, &mut out_a);
        let peak = out_a
            .chunks_exact(2)
            .enumerate()
            .max_by(|x, y| x.1[0].total_cmp(&y.1[0]))
            .map(|(i, _)| i)
            .unwrap_or(0);
        assert_eq!(peak, 1000);
        // Same result with odd chunk sizes.
        let mut b = Resampler::new(48_000, 48_000, ResamplerQuality::Sinc);
        let mut out_b = Vec::new();
        for c in input.chunks(2 * 7) {
            b.process(c, &mut out_b);
        }
        assert_eq!(out_a, out_b);
        assert_eq!(a.pending_input_frames(), b.pending_input_frames());
    }

    #[test]
    fn linear_quality_tracks_positions() {
        let mut r = Resampler::new(8_000, 4_000, ResamplerQuality::Linear);
        let input: Vec<f32> = (0..100).flat_map(|n| [n as f32, n as f32]).collect();
        let mut out = Vec::new();
        r.process(&input, &mut out);
        // Output k sits at input position 2k.
        for (k, f) in out.chunks_exact(2).enumerate() {
            assert!((f[0] - 2.0 * k as f32).abs() < 1e-4);
        }
    }
}
