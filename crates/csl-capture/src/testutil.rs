//! Test-only helpers: generate real H.264/HEVC/AAC elementary streams with ffmpeg and
//! validate MP4 output with ffprobe/ffmpeg. Compiled only for `cargo test`.

use crate::audio::{AudioTrackConfig, track_id_for_role};
use crate::buffer::{EncodedPacket, VIDEO_TRACK};
use crate::mux::{VideoCodecConfig, aac, nal};
use bytes::Bytes;
use csl_contracts::clip::{AudioRole, VideoCodec};
use std::path::Path;
use std::process::Command;
use std::sync::OnceLock;

/// Sources stamped on fixture AUs: a fixture Mix carries game audio only.
pub fn fixture_sources(role: AudioRole) -> csl_audio::SourceSet {
    match role {
        AudioRole::Mix => csl_audio::SourceSet::only(AudioRole::Game),
        r => csl_audio::SourceSet::only(r),
    }
}

/// Whether `ffmpeg` and `ffprobe` (with libx264) can be run.
pub fn ffmpeg_available() -> bool {
    static AVAILABLE: OnceLock<bool> = OnceLock::new();
    *AVAILABLE.get_or_init(|| {
        let ok = |bin: &str| {
            Command::new(bin)
                .arg("-version")
                .output()
                .is_ok_and(|o| o.status.success())
        };
        ok("ffmpeg") && ok("ffprobe")
    })
}

/// Return early from a test (with a clear message) when ffmpeg is not installed.
macro_rules! require_ffmpeg {
    () => {
        if !$crate::testutil::ffmpeg_available() {
            eprintln!(
                "SKIPPED {}: ffmpeg/ffprobe not found on PATH (install ffmpeg with libx264 to run)",
                module_path!()
            );
            return;
        }
    };
}
pub(crate) use require_ffmpeg;

fn run(cmd: &mut Command) {
    let out = cmd.output().expect("spawn ffmpeg");
    assert!(
        out.status.success(),
        "{:?} failed: {}",
        cmd,
        String::from_utf8_lossy(&out.stderr)
    );
}

/// Exact rational frame time: `base + k * 1e6 / fps` (floor), the same rule the pacer uses.
pub fn frame_time(base_us: i64, k: i64, fps: u32) -> i64 {
    base_us + (k * 1_000_000).div_euclid(i64::from(fps))
}

pub struct VideoFixture {
    pub config: VideoCodecConfig,
    pub packets: Vec<EncodedPacket>,
    pub fps: u32,
}

/// Encode `frames` frames of `testsrc2` with libx264 (`bframes` B-frames, GOP = 1 s) and
/// return access units with capture timestamps starting at `base_us`.
pub fn h264_fixture(
    dir: &Path,
    fps: u32,
    frames: u32,
    bframes: u32,
    size: (u32, u32),
    base_us: i64,
) -> VideoFixture {
    let out = dir.join(format!("v_{fps}_{bframes}_{frames}.h264"));
    run(Command::new("ffmpeg")
        .args(["-v", "error", "-y", "-f", "lavfi", "-i"])
        .arg(format!("testsrc2=size={}x{}:rate={fps}", size.0, size.1))
        .args(["-frames:v", &frames.to_string()])
        .args([
            "-c:v", "libx264", "-preset", "veryfast", "-pix_fmt", "yuv420p",
        ])
        .args(["-bf", &bframes.to_string(), "-g", &fps.to_string()])
        .args(["-keyint_min", &fps.to_string(), "-sc_threshold", "0"])
        .args(["-x264-params", "b-adapt=0", "-f", "h264"])
        .arg(&out));
    let data = std::fs::read(&out).expect("read h264");
    let aus = nal::split_access_units(VideoCodec::H264, &data);
    assert_eq!(aus.len(), frames as usize, "access unit split");
    let config = VideoCodecConfig::from_annex_b(VideoCodec::H264, &aus[0]).expect("config");
    let sps = config
        .parameter_sets
        .iter()
        .find(|s| nal::h264_nal_type(s) == nal::H264_NAL_SPS)
        .expect("sps");
    let sps = nal::parse_h264_sps(sps).expect("parse sps");

    // Display order from POC (reset at every IDR).
    let max_lsb = 1i64 << sps.log2_max_poc_lsb;
    let mut display = vec![0i64; aus.len()];
    let mut period_start = 0usize;
    let mut pocs: Vec<i64> = Vec::new();
    let (mut msb, mut prev_lsb) = (0i64, 0i64);
    let flush = |display: &mut Vec<i64>, start: usize, pocs: &[i64]| {
        let mut order: Vec<usize> = (0..pocs.len()).collect();
        order.sort_by_key(|&i| pocs[i]);
        for (rank, &i) in order.iter().enumerate() {
            display[start + i] = (start + rank) as i64;
        }
    };
    for (i, au) in aus.iter().enumerate() {
        let key = nal::is_keyframe(VideoCodec::H264, au);
        if key && i > 0 {
            flush(&mut display, period_start, &pocs);
            period_start = i;
            pocs.clear();
            msb = 0;
            prev_lsb = 0;
        }
        let slice = nal::annex_b_nals(au)
            .find(|n| (1..=5).contains(&nal::h264_nal_type(n)))
            .expect("slice");
        let lsb = i64::from(
            nal::h264_slice_poc_lsb(slice, &sps)
                .expect("poc")
                .unwrap_or(0),
        );
        if lsb < prev_lsb && prev_lsb - lsb >= max_lsb / 2 {
            msb += max_lsb;
        } else if lsb > prev_lsb && lsb - prev_lsb > max_lsb / 2 {
            msb -= max_lsb;
        }
        prev_lsb = lsb;
        pocs.push(msb + lsb);
    }
    flush(&mut display, period_start, &pocs);
    let delay = (0..aus.len())
        .map(|i| i as i64 - display[i])
        .max()
        .unwrap_or(0)
        .max(0);
    let packets = aus
        .into_iter()
        .enumerate()
        .map(|(i, au)| {
            let d = display[i];
            EncodedPacket {
                track: VIDEO_TRACK,
                keyframe: nal::is_keyframe(VideoCodec::H264, &au),
                pts_us: frame_time(base_us, d, fps),
                dts_us: frame_time(base_us, i as i64 - delay, fps),
                duration_us: frame_time(base_us, d + 1, fps) - frame_time(base_us, d, fps),
                data: Bytes::from(au),
                sources: csl_audio::SourceSet::EMPTY,
            }
        })
        .collect();
    VideoFixture {
        config,
        packets,
        fps,
    }
}

/// HEVC (libx265, no B-frames, closed GOP of 1 s).
pub fn hevc_fixture(
    dir: &Path,
    fps: u32,
    frames: u32,
    size: (u32, u32),
    base_us: i64,
) -> VideoFixture {
    let out = dir.join(format!("v_{fps}_{frames}.h265"));
    run(Command::new("ffmpeg")
        .args(["-v", "error", "-y", "-f", "lavfi", "-i"])
        .arg(format!("testsrc2=size={}x{}:rate={fps}", size.0, size.1))
        .args(["-frames:v", &frames.to_string()])
        .args([
            "-c:v",
            "libx265",
            "-preset",
            "ultrafast",
            "-pix_fmt",
            "yuv420p",
        ])
        .arg("-x265-params")
        .arg(format!(
            "bframes=0:open-gop=0:keyint={fps}:min-keyint={fps}:scenecut=0:log-level=error"
        ))
        .args(["-f", "hevc"])
        .arg(&out));
    let data = std::fs::read(&out).expect("read hevc");
    let aus = nal::split_access_units(VideoCodec::Hevc, &data);
    assert_eq!(aus.len(), frames as usize, "access unit split");
    let config = VideoCodecConfig::from_annex_b(VideoCodec::Hevc, &aus[0]).expect("config");
    let packets = aus
        .into_iter()
        .enumerate()
        .map(|(i, au)| {
            let i = i as i64;
            EncodedPacket {
                track: VIDEO_TRACK,
                keyframe: nal::is_keyframe(VideoCodec::Hevc, &au),
                pts_us: frame_time(base_us, i, fps),
                dts_us: frame_time(base_us, i, fps),
                duration_us: frame_time(base_us, i + 1, fps) - frame_time(base_us, i, fps),
                data: Bytes::from(au),
                sources: csl_audio::SourceSet::EMPTY,
            }
        })
        .collect();
    VideoFixture {
        config,
        packets,
        fps,
    }
}

pub struct AudioFixture {
    pub config: AudioTrackConfig,
    pub packets: Vec<EncodedPacket>,
}

/// Encoder delay of FFmpeg's native AAC encoder (its `initial_padding`).
pub const FFMPEG_AAC_PRIMING: u32 = 1024;

/// AAC-LC sine tone, ADTS headers stripped, stamped like `csl-audio` does: the audio content
/// starts at `base_us`, so AU `k` has `pts_us` = time of timeline sample `k·1024 − priming`
/// (AU 0 begins one frame before `base_us`).
pub fn aac_fixture(
    dir: &Path,
    role: AudioRole,
    sample_rate: u32,
    channels: u16,
    seconds: f64,
    base_us: i64,
) -> AudioFixture {
    let freq = 220 + 110 * track_id_for_role(role);
    aac_fixture_from(
        dir,
        role,
        &format!("sine=frequency={freq}:sample_rate={sample_rate}"),
        sample_rate,
        channels,
        seconds,
        base_us,
    )
}

/// Like [`aac_fixture`] with any lavfi audio source (e.g. an `aevalsrc` click).
pub fn aac_fixture_from(
    dir: &Path,
    role: AudioRole,
    lavfi: &str,
    sample_rate: u32,
    channels: u16,
    seconds: f64,
    base_us: i64,
) -> AudioFixture {
    let out = dir.join(format!(
        "a_{role:?}_{sample_rate}_{channels}_{}.aac",
        lavfi.len()
    ));
    run(Command::new("ffmpeg")
        .args(["-v", "error", "-y", "-f", "lavfi", "-i"])
        .arg(lavfi)
        .args(["-t", &seconds.to_string(), "-ac", &channels.to_string()])
        .args(["-c:a", "aac", "-b:a", "96k", "-f", "adts"])
        .arg(&out));
    let data = std::fs::read(&out).expect("read aac");
    let frames = aac::parse_adts(&data).expect("adts");
    assert!(!frames.is_empty());
    assert_eq!(frames[0].sample_rate, sample_rate);
    assert_eq!(frames[0].object_type, 2);
    let rate = i64::from(sample_rate);
    let priming = i64::from(FFMPEG_AAC_PRIMING);
    let t = |k: i64| base_us + ((k * 1024 - priming) * 1_000_000).div_euclid(rate);
    let packets = frames
        .iter()
        .enumerate()
        .map(|(i, f)| {
            let i = i as i64;
            EncodedPacket {
                track: track_id_for_role(role),
                pts_us: t(i),
                dts_us: t(i),
                duration_us: t(i + 1) - t(i),
                keyframe: true,
                data: Bytes::copy_from_slice(f.payload),
                sources: fixture_sources(role),
            }
        })
        .collect();
    AudioFixture {
        config: AudioTrackConfig {
            role,
            sample_rate,
            channels,
            bitrate_kbps: 96,
            audio_specific_config: aac::aac_lc_asc(sample_rate, channels),
            priming_samples: FFMPEG_AAC_PRIMING,
        },
        packets,
    }
}

/// `ffprobe -show_streams -show_format -count_packets` as JSON.
pub fn ffprobe(path: &Path) -> serde_json::Value {
    let out = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-show_streams",
            "-show_format",
            "-count_packets",
        ])
        .args(["-of", "json"])
        .arg(path)
        .output()
        .expect("spawn ffprobe");
    assert!(
        out.status.success(),
        "ffprobe failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).expect("ffprobe json")
}

/// Fully decode every stream; returns ffmpeg's error output (empty = clean).
pub fn decode_errors(path: &Path) -> String {
    let out = Command::new("ffmpeg")
        .args(["-v", "warning", "-xerror", "-i"])
        .arg(path)
        .args(["-map", "0", "-f", "null", "-"])
        .output()
        .expect("spawn ffmpeg");
    let mut s = String::from_utf8_lossy(&out.stderr).into_owned();
    if !out.status.success() {
        s.push_str(&format!("\nexit status {}", out.status));
    }
    s
}

/// Decode audio stream `index` of `path` to mono `f32` at its own sample rate.
pub fn decode_audio_mono(path: &Path, index: usize) -> Vec<f32> {
    let out = Command::new("ffmpeg")
        .args(["-v", "error", "-i"])
        .arg(path)
        .args([
            "-map",
            &format!("0:a:{index}"),
            "-ac",
            "1",
            "-f",
            "f32le",
            "-",
        ])
        .output()
        .expect("spawn ffmpeg");
    assert!(
        out.status.success(),
        "decode failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    out.stdout
        .chunks_exact(4)
        .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        .collect()
}

/// Index of the sample with the largest magnitude.
pub fn peak_index(samples: &[f32]) -> usize {
    samples
        .iter()
        .enumerate()
        .fold((0, 0.0f32), |(bi, bv), (i, v)| {
            if v.abs() > bv { (i, v.abs()) } else { (bi, bv) }
        })
        .0
}

/// Parse a JSON number that ffprobe emits as a string.
pub fn jf(v: &serde_json::Value) -> f64 {
    v.as_str()
        .and_then(|s| s.parse().ok())
        .or_else(|| v.as_f64())
        .unwrap_or(f64::NAN)
}

// ---------------------------------------------------------------------------------------
// csl-audio test doubles: a streaming FFmpeg AAC encoder and synthetic capture sources.
// ---------------------------------------------------------------------------------------

/// **Test only.** `csl_audio::AacEncoder` backed by an `ffmpeg` child process (native AAC
/// encoder, 1024 samples of priming), streaming f32 PCM in and ADTS out, so the real
/// csl-audio DSP pipeline can produce real, decodable AAC on Linux.
pub struct FfmpegAacEncoder {
    info: csl_audio::aac::AacEncoderInfo,
    child: std::process::Child,
    stdin: Option<std::process::ChildStdin>,
    aus: std::sync::mpsc::Receiver<Vec<u8>>,
    reader: Option<std::thread::JoinHandle<()>>,
    blocks_in: u64,
    aus_out: u64,
}

impl FfmpegAacEncoder {
    pub fn spawn(sample_rate: u32, channels: u16, bitrate_kbps: u32) -> csl_audio::Result<Self> {
        use std::io::Read;
        use std::process::Stdio;
        let err = |e: std::io::Error| csl_audio::AudioError::Encoder(format!("ffmpeg: {e}"));
        let mut child = Command::new("ffmpeg")
            .args(["-v", "error", "-probesize", "32", "-analyzeduration", "0"])
            .args(["-f", "f32le", "-ar", &sample_rate.to_string()])
            .args(["-ac", &channels.to_string(), "-i", "pipe:0"])
            .args(["-c:a", "aac", "-b:a", &format!("{bitrate_kbps}k")])
            .args(["-f", "adts", "-flush_packets", "1", "pipe:1"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .map_err(err)?;
        let mut stdout = child.stdout.take().expect("piped stdout");
        let (tx, aus) = std::sync::mpsc::channel();
        let reader = std::thread::spawn(move || {
            let mut buf = Vec::new();
            let mut chunk = [0u8; 16 * 1024];
            loop {
                let n = match stdout.read(&mut chunk) {
                    Ok(0) | Err(_) => return,
                    Ok(n) => n,
                };
                buf.extend_from_slice(&chunk[..n]);
                // Complete ADTS frames: 12-bit sync, 13-bit frame length.
                while buf.len() >= 7 {
                    assert!(buf[0] == 0xFF && buf[1] & 0xF0 == 0xF0, "ADTS sync");
                    let header = if buf[1] & 1 == 1 { 7 } else { 9 };
                    let len = (usize::from(buf[3] & 3) << 11)
                        | (usize::from(buf[4]) << 3)
                        | usize::from(buf[5] >> 5);
                    if buf.len() < len {
                        break;
                    }
                    let au = buf[header..len].to_vec();
                    buf.drain(..len);
                    if tx.send(au).is_err() {
                        return;
                    }
                }
            }
        });
        Ok(Self {
            info: csl_audio::aac::AacEncoderInfo {
                sample_rate,
                channels,
                bitrate_kbps,
                priming_samples: FFMPEG_AAC_PRIMING,
                audio_specific_config: csl_audio::aac::audio_specific_config(
                    sample_rate,
                    channels,
                )?,
                name: "FFmpeg AAC (test only)".into(),
            },
            stdin: child.stdin.take(),
            child,
            aus,
            reader: Some(reader),
            blocks_in: 0,
            aus_out: 0,
        })
    }

    /// Take available AUs, never more than one per input block (FFmpeg emits one extra AU
    /// at the end for its priming).
    fn take(&mut self, out: &mut Vec<Vec<u8>>, wait: bool) {
        loop {
            if self.aus_out >= self.blocks_in {
                return;
            }
            let au = if wait {
                self.aus.recv().ok()
            } else {
                self.aus.try_recv().ok()
            };
            let Some(au) = au else { return };
            out.push(au);
            self.aus_out += 1;
        }
    }
}

impl csl_audio::AacEncoder for FfmpegAacEncoder {
    fn info(&self) -> &csl_audio::aac::AacEncoderInfo {
        &self.info
    }

    fn encode(&mut self, pcm: &[f32], out: &mut Vec<Vec<u8>>) -> csl_audio::Result<()> {
        use std::io::Write;
        let bytes: Vec<u8> = pcm.iter().flat_map(|s| s.to_le_bytes()).collect();
        self.stdin
            .as_mut()
            .ok_or_else(|| csl_audio::AudioError::Encoder("flushed".into()))?
            .write_all(&bytes)
            .map_err(|e| csl_audio::AudioError::Encoder(format!("ffmpeg stdin: {e}")))?;
        self.blocks_in += 1;
        self.take(out, false);
        Ok(())
    }

    fn flush(&mut self, out: &mut Vec<Vec<u8>>) -> csl_audio::Result<()> {
        drop(self.stdin.take());
        self.take(out, true);
        if let Some(r) = self.reader.take() {
            let _ = r.join();
        }
        let _ = self.child.wait();
        Ok(())
    }
}

impl Drop for FfmpegAacEncoder {
    fn drop(&mut self) {
        drop(self.stdin.take());
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Factory for [`FfmpegAacEncoder`]s.
pub struct FfmpegAacFactory;

impl csl_audio::AacEncoderFactory for FfmpegAacFactory {
    fn create(
        &self,
        _role: AudioRole,
        sample_rate: u32,
        channels: u16,
        bitrate_kbps: u32,
    ) -> csl_audio::Result<Box<dyn csl_audio::AacEncoder>> {
        Ok(Box::new(FfmpegAacEncoder::spawn(
            sample_rate,
            channels,
            bitrate_kbps,
        )?))
    }
}

/// Signal of a [`SynthAudioSource`].
#[derive(Debug, Clone, Copy)]
pub enum SynthSignal {
    /// A one-sample impulse at every capture-clock multiple of `period_us`.
    Clicks { period_us: i64, amp: f32 },
    /// A continuous sine.
    Tone { freq: f32, amp: f32 },
}

/// **Test only.** A real-time `csl_audio::CaptureSource` stamping 10 ms packets of 48 kHz
/// stereo on the shared capture clock ([`crate::clock::now_us`]) with exact sample times.
/// Setting `lost` simulates an unplugged endpoint: one `DeviceLost` error, then silence
/// (no packets) — exactly what the WASAPI sources do while they retry.
pub struct SynthAudioSource {
    pub role: AudioRole,
    pub signal: SynthSignal,
    pub start_us: i64,
    pub next_frame: i64,
    pub lost: std::sync::Arc<std::sync::atomic::AtomicBool>,
    reported_lost: bool,
    /// Reported (once, before the first packet) like a WASAPI source on that route, e.g.
    /// `SystemLoopback` for the opt-in Game fallback (SEC-301). `None`: never reported.
    pub route: Option<csl_audio::SourceRoute>,
}

impl SynthAudioSource {
    pub const RATE: i64 = 48_000;

    pub fn new(
        role: AudioRole,
        signal: SynthSignal,
        start_us: i64,
        lost: std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) -> Self {
        Self {
            role,
            signal,
            start_us,
            next_frame: 0,
            lost,
            reported_lost: false,
            route: None,
        }
    }

    fn time_of(&self, frame: i64) -> i64 {
        self.start_us + (frame * 1_000_000).div_euclid(Self::RATE)
    }

    fn sample(&self, frame: i64) -> f32 {
        match self.signal {
            SynthSignal::Clicks { period_us, amp } => {
                // The first sample at or after each multiple of the period.
                let t = self.time_of(frame);
                let prev = self.time_of(frame - 1);
                if t.div_euclid(period_us) != prev.div_euclid(period_us) {
                    amp
                } else {
                    0.0
                }
            }
            SynthSignal::Tone { freq, amp } => {
                let n = frame as f64 / Self::RATE as f64;
                amp * (std::f64::consts::TAU * f64::from(freq) * n).sin() as f32
            }
        }
    }
}

impl csl_audio::CaptureSource for SynthAudioSource {
    fn role(&self) -> AudioRole {
        self.role
    }

    fn poll(&mut self, out: &mut Vec<csl_audio::SourceEvent>) {
        use std::sync::atomic::Ordering;
        if let Some(route) = self.route.take() {
            out.push(csl_audio::SourceEvent::Route(route));
        }
        if self.lost.load(Ordering::Acquire) {
            if !self.reported_lost {
                self.reported_lost = true;
                out.push(csl_audio::SourceEvent::Error(
                    csl_audio::AudioError::DeviceLost(format!("{:?} endpoint removed", self.role)),
                ));
            }
            return;
        }
        let now = crate::clock::now_us();
        while self.time_of(self.next_frame + 480) <= now {
            let samples = (self.next_frame..self.next_frame + 480)
                .flat_map(|f| {
                    let v = self.sample(f);
                    [v, v]
                })
                .collect();
            out.push(csl_audio::SourceEvent::Packet(csl_audio::SourcePacket {
                sample_rate: Self::RATE as u32,
                samples,
                timestamp_us: self.time_of(self.next_frame),
                device_position: Some(self.next_frame as u64),
                discontinuity: false,
            }));
            self.next_frame += 480;
        }
    }
}
