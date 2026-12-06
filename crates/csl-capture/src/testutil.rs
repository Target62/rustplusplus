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
