//! csl-audio CPU benchmarks (no WASAPI, no AAC encoder: a null encoder stands in).
//!
//! ```text
//! audio_bench chain [secs=120] [runs=5]   full EngineCore chain, 3 sources, per-10 ms-tick distribution
//! audio_bench parts [secs=120]            resampler / gain+limiter+meter alone, per 10 ms block
//! audio_bench drift                       SourceSync drift-controller convergence time
//! ```
//!
//! Real-time factor (RTF) = CPU seconds spent / audio seconds produced; RTF 0.01 = 1 % of one core.

use csl_audio::aac::{AacEncoder, AacEncoderFactory, AacEncoderInfo, audio_specific_config};
use csl_audio::engine::{CoreConfig, EngineCore};
use csl_audio::format::{Downmixer, InputFormat, SampleFormat, speaker};
use csl_audio::mixer::{GainRamp, Level, Limiter};
use csl_audio::resampler::{Resampler, ResamplerQuality};
use csl_audio::sync::{SourcePacket, SourceSync, SyncConfig};
use csl_audio::timeline::TimelineFifo;
use csl_contracts::clip::AudioRole;
use csl_contracts::settings::AudioSettings;
use csl_perf::{Dist, Rng, host_banner, timer_overhead_ns};
use std::time::Instant;

struct NullEncoder(AacEncoderInfo);

impl AacEncoder for NullEncoder {
    fn info(&self) -> &AacEncoderInfo {
        &self.0
    }
    fn encode(&mut self, pcm: &[f32], out: &mut Vec<Vec<u8>>) -> csl_audio::Result<()> {
        let s: f32 = pcm.iter().step_by(64).sum();
        out.push(vec![(s.to_bits() & 0xff) as u8]);
        Ok(())
    }
    fn flush(&mut self, _out: &mut Vec<Vec<u8>>) -> csl_audio::Result<()> {
        Ok(())
    }
}

struct NullFactory;

impl AacEncoderFactory for NullFactory {
    fn create(
        &self,
        _role: AudioRole,
        sample_rate: u32,
        channels: u16,
        bitrate_kbps: u32,
    ) -> csl_audio::Result<Box<dyn AacEncoder>> {
        Ok(Box::new(NullEncoder(AacEncoderInfo {
            sample_rate,
            channels,
            bitrate_kbps,
            priming_samples: 1024,
            audio_specific_config: audio_specific_config(sample_rate, channels)?,
            name: "null".into(),
        })))
    }
}

struct Src {
    fmt: InputFormat,
    skew_ppm: f64,
    next_frame: u64,
    down: Downmixer,
}

fn mk(rate: u32, ch: u16, sf: SampleFormat, mask: u32, skew: f64) -> Src {
    let fmt = InputFormat {
        sample_rate: rate,
        channels: ch,
        sample_format: sf,
        channel_mask: mask,
    };
    Src {
        fmt,
        skew_ppm: skew,
        next_frame: 0,
        down: Downmixer::new(fmt).expect("format"),
    }
}

fn tone(s: &Src, n: u64, bytes: &mut Vec<u8>) {
    bytes.clear();
    for k in 0..n {
        let v = 0.3 * (((s.next_frame + k) % 100_000) as f32 * 0.0618).sin();
        for _ in 0..s.fmt.channels {
            match s.fmt.sample_format {
                SampleFormat::I16 => bytes.extend(((v * 32767.0) as i16).to_le_bytes()),
                _ => bytes.extend(v.to_le_bytes()),
            }
        }
    }
}

/// One run; returns per-tick nanoseconds (convert + push of every source + process).
fn chain_run(seconds: u32, srcs: &mut [Src], overhead: f64) -> (Vec<f64>, u64) {
    let settings = AudioSettings::default();
    let cfg = CoreConfig::from_settings(&settings).expect("config");
    let roles = [AudioRole::Game, AudioRole::Voice, AudioRole::Microphone];
    let epoch = 1_000_000i64;
    let mut core =
        EngineCore::new(cfg, &settings, &roles[..srcs.len()], &NullFactory, epoch).expect("core");
    let mut frames = Vec::new();
    let mut bytes = Vec::new();
    let mut ticks_ns = Vec::with_capacity(seconds as usize * 100);
    let mut emitted = 0u64;
    for s in srcs.iter_mut() {
        s.next_frame = 0;
    }
    for tick in 1..=seconds * 100 {
        let now = epoch + i64::from(tick) * 10_000;
        // Raw device bytes are synthesised outside the timed region (not part of the product).
        let mut raw: Vec<(usize, i64, u64, Vec<u8>)> = Vec::new();
        for (i, s) in srcs.iter_mut().enumerate() {
            let rate = f64::from(s.fmt.sample_rate) * (1.0 + s.skew_ppm * 1e-6);
            let n = u64::from(s.fmt.sample_rate / 100);
            let t0 = epoch + (s.next_frame as f64 * 1e6 / rate) as i64;
            tone(s, n, &mut bytes);
            raw.push((i, t0, s.next_frame, bytes.clone()));
            s.next_frame += n;
        }
        let t = Instant::now();
        for (i, t0, pos, b) in &raw {
            let s = &mut srcs[*i];
            let mut samples = Vec::new();
            s.down.convert(b, &mut samples);
            let pkt = SourcePacket {
                sample_rate: s.fmt.sample_rate,
                samples,
                timestamp_us: *t0,
                device_position: Some(*pos),
                discontinuity: false,
            };
            core.push(*i, &pkt, now);
        }
        core.process(now, &mut frames).expect("process");
        ticks_ns.push((t.elapsed().as_nanos() as f64 - overhead).max(0.0));
        emitted += frames.len() as u64;
        frames.clear();
    }
    (ticks_ns, emitted)
}

fn chain(seconds: u32, runs: usize) {
    let overhead = timer_overhead_ns();
    println!("# timer overhead {overhead:.0} ns subtracted per tick");
    for (label, make) in [
        (
            "3 x 48 kHz stereo f32 (+250/-180/+90 ppm skew)",
            Box::new(|| {
                vec![
                    mk(48_000, 2, SampleFormat::F32, speaker::STEREO, 250.0),
                    mk(48_000, 2, SampleFormat::F32, speaker::STEREO, -180.0),
                    mk(48_000, 2, SampleFormat::F32, speaker::STEREO, 90.0),
                ]
            }) as Box<dyn Fn() -> Vec<Src>>,
        ),
        (
            "mixed formats: game 48k stereo f32, voice 48k stereo f32, mic 44.1k mono i16",
            Box::new(|| {
                vec![
                    mk(48_000, 2, SampleFormat::F32, speaker::STEREO, 250.0),
                    mk(48_000, 2, SampleFormat::F32, speaker::STEREO, -180.0),
                    mk(44_100, 1, SampleFormat::I16, speaker::MONO, 90.0),
                ]
            }),
        ),
    ] {
        println!("## chain: {label}; Mix + 3 separate tracks, sinc, limiter, meters, null encoder");
        let _ = chain_run(5, &mut make(), overhead);
        let mut all = Vec::new();
        for r in 0..runs {
            let (mut t, emitted) = chain_run(seconds, &mut make(), overhead);
            let total_s: f64 = t.iter().sum::<f64>() / 1e9;
            let rtf = total_s / f64::from(seconds);
            println!(
                "run {r}: per 10 ms tick {}  | RTF {rtf:.5} ({:.3} % of one core) | frames out {emitted}",
                Dist::of(&mut t).line("ns"),
                rtf * 100.0
            );
            all.extend(t);
        }
        let mean: f64 = all.iter().sum::<f64>() / all.len() as f64;
        let d = Dist::of(&mut all);
        println!(
            "ALL {runs} runs: {}\n     pooled RTF (mean) {:.5}; p99-based worst-case RTF {:.5} (p99 tick / 10 ms)",
            d.line("ns"),
            mean / 1e7,
            d.p99 / 1e7
        );
    }
}

fn parts(seconds: u32) {
    let overhead = timer_overhead_ns();
    let blocks = seconds as usize * 100;
    // Resampler, 3 sources, per 10 ms block.
    for (label, in_rate, q, adjust) in [
        (
            "sinc 48k->48k, adjust +250 ppm",
            48_000u32,
            ResamplerQuality::Sinc,
            250e-6,
        ),
        (
            "sinc 44.1k->48k, adjust -180 ppm",
            44_100,
            ResamplerQuality::Sinc,
            -180e-6,
        ),
        (
            "linear 48k->48k, adjust +250 ppm",
            48_000,
            ResamplerQuality::Linear,
            250e-6,
        ),
    ] {
        let mut rs: Vec<Resampler> = (0..3)
            .map(|_| {
                let mut r = Resampler::new(in_rate, 48_000, q);
                r.set_adjust(adjust);
                r
            })
            .collect();
        let n = (in_rate / 100) as usize;
        let input: Vec<f32> = (0..n * 2)
            .map(|i| 0.3 * (i as f32 * 0.0618).sin())
            .collect();
        let mut out = Vec::new();
        let mut t_ns = Vec::with_capacity(blocks);
        for b in 0..blocks + 100 {
            let t = Instant::now();
            for r in rs.iter_mut() {
                out.clear();
                r.process(&input, &mut out);
            }
            let ns = t.elapsed().as_nanos() as f64 - overhead;
            if b >= 100 {
                t_ns.push(ns.max(0.0));
            }
        }
        let d = Dist::of(&mut t_ns);
        println!(
            "resampler {label}, 3 instances per 10 ms block: {}  RTF(mean) {:.5} ({:.3} % of one core)",
            d.line("ns"),
            d.mean / 1e7,
            d.mean / 1e7 * 100.0
        );
    }
    // Mixer part: per-source gain ramp, summation (inline), limiter, meter on 480 stereo frames.
    let mut ramps: Vec<GainRamp> = (0..3).map(|_| GainRamp::new(0.8, 480)).collect();
    let mut lim = Limiter::new(48_000, 0.891_250_9, 0.1);
    let mut rng = Rng(7);
    let bufs: Vec<Vec<f32>> = (0..3)
        .map(|_| (0..960).map(|_| (rng.unit() as f32 - 0.5) * 0.6).collect())
        .collect();
    let mut work = bufs.clone();
    let mut mix = vec![0.0f32; 960];
    let mut t_ns = Vec::with_capacity(blocks);
    for b in 0..blocks + 100 {
        for (w, o) in work.iter_mut().zip(&bufs) {
            w.copy_from_slice(o);
        }
        let t = Instant::now();
        mix.fill(0.0);
        for (r, w) in ramps.iter_mut().zip(work.iter_mut()) {
            r.apply(w);
            for (m, s) in mix.iter_mut().zip(w.iter()) {
                *m += *s;
            }
        }
        lim.process(&mut mix);
        let lv = Level::measure(&mix);
        std::hint::black_box(lv);
        let ns = t.elapsed().as_nanos() as f64 - overhead;
        if b >= 100 {
            t_ns.push(ns.max(0.0));
        }
    }
    let d = Dist::of(&mut t_ns);
    println!(
        "mixer (3x GainRamp + sum + Limiter + Level, 480 stereo frames; sum loop is harness code): {}  RTF(mean) {:.5}",
        d.line("ns"),
        d.mean / 1e7
    );
}

/// Drift-controller convergence for `SourceSync` (the production loop filter).
fn drift() {
    println!(
        "## drift controller: SourceSync defaults (acquire 15 s @ 0.5 rad/s then track 0.1 rad/s), 48 kHz stereo, 10 ms packets, capture-timestamp jitter uniform +-1 ms (deterministic seed)"
    );
    println!(
        "skew_ppm | t(|err|<20ppm) | t(|err|<10ppm, stays) | t(|err|<5ppm, stays) | |phase| p99 after 60 s | final err ppm"
    );
    for skew in [0.0f64, 50.0, 250.0, -250.0, 500.0, -500.0] {
        let cfg = SyncConfig::default();
        let epoch = 1_000_000i64;
        let mut sync = SourceSync::new(cfg, epoch);
        let mut fifo = TimelineFifo::new(0, 48_000);
        let mut rng = Rng(42);
        let rate = 48_000.0 * (1.0 + skew * 1e-6);
        let total_s = 300u32;
        let mut next_frame = 0u64;
        let mut errs = Vec::new(); // (t_s, err_ppm, phase_us)
        let mut out = vec![0.0f32; 960];
        for tick in 1..=total_s * 100 {
            let t0 = epoch + (next_frame as f64 * 1e6 / rate) as i64;
            let jitter = ((rng.unit() * 2.0 - 1.0) * 1000.0) as i64;
            let samples: Vec<f32> = (0..960)
                .map(|i| 0.2 * ((next_frame * 2 + i) as f32 * 0.03).sin())
                .collect();
            let pkt = SourcePacket {
                sample_rate: 48_000,
                samples,
                timestamp_us: t0 + jitter,
                device_position: Some(next_frame),
                discontinuity: false,
            };
            next_frame += 480;
            sync.push(&pkt, &mut fifo);
            // Drain the timeline so the FIFO never overflows.
            let end = fifo.end();
            let want = (out.len() / 2) as i64;
            let mut idx = end - fifo.buffered_frames() as i64;
            while fifo.covers(idx, want as usize) {
                fifo.read(idx, &mut out);
                idx += want;
            }
            let st = sync.stats();
            errs.push((
                f64::from(tick) / 100.0,
                st.drift_ppm - skew,
                st.phase_error_us,
            ));
        }
        let first_stay = |thr: f64| -> Option<f64> {
            // earliest t after which |err| stays below thr for the rest of the run
            let mut t = None;
            for (ts, e, _) in errs.iter().rev() {
                if e.abs() >= thr {
                    break;
                }
                t = Some(*ts);
            }
            t
        };
        let first_hit = |thr: f64| errs.iter().find(|(_, e, _)| e.abs() < thr).map(|x| x.0);
        let mut ph: Vec<f64> = errs
            .iter()
            .filter(|x| x.0 > 60.0)
            .map(|x| x.2.abs())
            .collect();
        let phd = Dist::of(&mut ph);
        let f = |o: Option<f64>| o.map_or("never".to_string(), |v| format!("{v:.1} s"));
        println!(
            "{skew:>8} | {:>14} | {:>21} | {:>20} | {:>8.0} us | {:+.2}",
            f(first_hit(20.0)),
            f(first_stay(10.0)),
            f(first_stay(5.0)),
            phd.p99,
            errs.last().map_or(0.0, |x| x.1)
        );
    }
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    host_banner();
    let num = |i: usize, d: u32| a.get(i).and_then(|s| s.parse().ok()).unwrap_or(d);
    match a.get(1).map(String::as_str) {
        Some("chain") => chain(num(2, 120), num(3, 5) as usize),
        Some("parts") => parts(num(2, 120)),
        Some("drift") => drift(),
        _ => eprintln!("usage: audio_bench chain|parts|drift"),
    }
}
