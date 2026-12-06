//! CPU cost of the audio DSP chain (everything except WASAPI and the AAC encoder).
//!
//! Run: `cargo run -p csl-audio --release --example dsp_bench`
//!
//! Workload per 10 ms of audio: Game (48 kHz f32 stereo, +250 ppm), Voice (48 kHz f32
//! stereo, −180 ppm) and Microphone (44.1 kHz i16 mono, +90 ppm) packets are converted
//! from raw WASAPI bytes, synchronised/drift-corrected, resampled to 48 kHz with the
//! production sinc kernel, gain-ramped, mixed, limited, metered and handed to 4 track
//! encoders (a null encoder here, so AAC cost is excluded).

use csl_audio::aac::{AacEncoder, AacEncoderFactory, AacEncoderInfo, audio_specific_config};
use csl_audio::engine::{CoreConfig, EngineCore};
use csl_audio::format::{Downmixer, InputFormat, SampleFormat, speaker};
use csl_audio::sync::SourcePacket;
use csl_contracts::clip::AudioRole;
use csl_contracts::settings::AudioSettings;
use std::time::Instant;

struct NullEncoder(AacEncoderInfo);

impl AacEncoder for NullEncoder {
    fn info(&self) -> &AacEncoderInfo {
        &self.0
    }
    fn encode(&mut self, pcm: &[f32], out: &mut Vec<Vec<u8>>) -> csl_audio::Result<()> {
        // Touch the data so the optimiser cannot drop the chain.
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
    bytes: Vec<u8>,
    down: Downmixer,
}

fn run(seconds: u32) -> (f64, u64) {
    let settings = AudioSettings::default();
    let cfg = CoreConfig::from_settings(&settings).expect("config");
    let roles = [AudioRole::Game, AudioRole::Voice, AudioRole::Microphone];
    let epoch = 1_000_000i64;
    let mut core = EngineCore::new(cfg, &settings, &roles, &NullFactory, epoch).expect("core");
    let mk = |rate, ch, sf, mask, skew| {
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
            bytes: Vec::new(),
            down: Downmixer::new(fmt).expect("format"),
        }
    };
    let mut srcs = [
        mk(48_000, 2, SampleFormat::F32, speaker::STEREO, 250.0),
        mk(48_000, 2, SampleFormat::F32, speaker::STEREO, -180.0),
        mk(44_100, 1, SampleFormat::I16, speaker::MONO, 90.0),
    ];
    let mut frames = Vec::new();
    let mut samples = Vec::new();
    let mut emitted = 0u64;
    let ticks = seconds * 100;
    let start = Instant::now();
    for tick in 1..=ticks {
        let now = epoch + tick as i64 * 10_000;
        for (i, s) in srcs.iter_mut().enumerate() {
            let rate = s.fmt.sample_rate as f64 * (1.0 + s.skew_ppm * 1e-6);
            let n = (s.fmt.sample_rate / 100) as u64;
            let t0 = epoch + (s.next_frame as f64 * 1e6 / rate) as i64;
            // Synthesize raw device bytes (a tone) — counted in the measured time like the
            // real capture thread's copy would be.
            s.bytes.clear();
            for k in 0..n {
                let v = 0.3 * (((s.next_frame + k) % 100_000) as f32 * 0.0618).sin();
                for _ in 0..s.fmt.channels {
                    match s.fmt.sample_format {
                        SampleFormat::I16 => s.bytes.extend(((v * 32767.0) as i16).to_le_bytes()),
                        _ => s.bytes.extend(v.to_le_bytes()),
                    }
                }
            }
            samples.clear();
            s.down.convert(&s.bytes, &mut samples);
            let pkt = SourcePacket {
                sample_rate: s.fmt.sample_rate,
                samples: std::mem::take(&mut samples),
                timestamp_us: t0,
                device_position: Some(s.next_frame),
                discontinuity: false,
            };
            s.next_frame += n;
            core.push(i, &pkt, now);
            samples = pkt.samples;
        }
        core.process(now, &mut frames).expect("process");
        emitted += frames.len() as u64;
        frames.clear();
    }
    let us_per_block = start.elapsed().as_secs_f64() * 1e6 / ticks as f64;
    (us_per_block, emitted)
}

fn main() {
    let _ = run(5); // warm-up
    let mut results: Vec<f64> = (0..5).map(|_| run(120).0).collect();
    results.sort_by(f64::total_cmp);
    let median = results[results.len() / 2];
    println!(
        "DSP chain (3 sources → 4 tracks, sinc resampling, mix, limiter, meters; AAC excluded)"
    );
    println!("runs (µs per 10 ms of audio): {results:.1?}");
    println!(
        "median: {median:.1} µs per 10 ms block = {:.2} % of one core",
        median / 10_000.0 * 100.0
    );
}
