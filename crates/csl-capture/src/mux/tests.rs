//! Muxer tests: real libx264/libx265/AAC streams generated with ffmpeg, output validated with
//! ffprobe and a full ffmpeg decode.

use super::*;
use crate::testutil::{
    AudioFixture, VideoFixture, aac_fixture, decode_errors, ffprobe, h264_fixture, hevc_fixture,
    jf, require_ffmpeg,
};
use csl_contracts::clip::AudioRole;
use serde_json::Value;

const BASE_US: i64 = 7_000_000_123;

fn mux(path: &Path, v: &VideoFixture, a: &[&AudioFixture], opts: MuxOptions) -> MuxSummary {
    let audio: Vec<MuxAudioTrack<'_>> = a
        .iter()
        .map(|f| MuxAudioTrack {
            config: &f.config,
            packets: &f.packets,
        })
        .collect();
    write_mp4(
        path,
        MuxVideoTrack {
            config: &v.config,
            packets: &v.packets,
        },
        &audio,
        &opts,
    )
    .expect("mux")
}

fn streams(probe: &Value) -> &Vec<Value> {
    probe["streams"].as_array().expect("streams")
}

fn assert_clean_decode(path: &Path) {
    let errs = decode_errors(path);
    assert!(errs.trim().is_empty(), "decode errors: {errs}");
}

fn check_video_stream(s: &Value, codec: &str, v: &VideoFixture) {
    assert_eq!(s["codec_type"], "video");
    assert_eq!(s["codec_name"], codec);
    assert_eq!(s["width"].as_u64().unwrap() as u32, v.config.width);
    assert_eq!(s["height"].as_u64().unwrap() as u32, v.config.height);
    let n = v.packets.len() as f64;
    assert_eq!(jf(&s["nb_frames"]), n, "nb_frames");
    assert_eq!(jf(&s["nb_read_packets"]), n, "nb_read_packets");
    let expected = n / f64::from(v.fps);
    let dur = jf(&s["duration"]);
    assert!(
        (dur - expected).abs() <= 1.5 / f64::from(v.fps) + 0.002,
        "video duration {dur} vs {expected}"
    );
    let r = s["r_frame_rate"].as_str().unwrap();
    assert_eq!(r, format!("{}/1", v.fps), "frame rate");
    assert_eq!(s["tags"]["handler_name"], "Video");
}

fn check_audio_stream(s: &Value, a: &AudioFixture, default: bool) {
    assert_eq!(s["codec_type"], "audio");
    assert_eq!(s["codec_name"], "aac");
    assert_eq!(s["profile"], "LC");
    assert_eq!(jf(&s["sample_rate"]) as u32, a.config.sample_rate);
    assert_eq!(s["channels"].as_u64().unwrap() as u16, a.config.channels);
    let name = match a.config.role {
        AudioRole::Mix => "Mix",
        AudioRole::Game => "Game",
        AudioRole::Voice => "Voice",
        AudioRole::Microphone => "Microphone",
    };
    assert_eq!(s["tags"]["handler_name"], name);
    assert_eq!(
        s["disposition"]["default"].as_u64().unwrap(),
        u64::from(default)
    );
}

#[test]
fn h264_60fps_two_audio_tracks() {
    require_ffmpeg!();
    let dir = tempfile::tempdir().unwrap();
    let v = h264_fixture(dir.path(), 60, 180, 0, (320, 240), BASE_US);
    let mix = aac_fixture(dir.path(), AudioRole::Mix, 48_000, 2, 3.2, BASE_US);
    let game = aac_fixture(dir.path(), AudioRole::Game, 48_000, 2, 3.2, BASE_US);
    let out = dir.path().join("clip.mp4");
    let summary = mux(&out, &v, &[&mix, &game], MuxOptions::default());
    assert!(!part_path(&out).exists());
    assert_eq!(summary.video_frames, 180);
    assert_eq!(summary.size_bytes, fs::metadata(&out).unwrap().len());
    assert!(!summary.used_co64);

    let p = ffprobe(&out);
    let s = streams(&p);
    assert_eq!(s.len(), 3);
    check_video_stream(&s[0], "h264", &v);
    check_audio_stream(&s[1], &mix, true);
    check_audio_stream(&s[2], &game, false);
    // Faststart: moov precedes mdat.
    let bytes = fs::read(&out).unwrap();
    let moov = bytes.windows(4).position(|w| w == b"moov").unwrap();
    let mdat = bytes.windows(4).position(|w| w == b"mdat").unwrap();
    assert!(moov < mdat);
    let fmt_dur = jf(&p["format"]["duration"]);
    assert!((fmt_dur - 3.0).abs() < 0.25, "format duration {fmt_dur}");
    assert_clean_decode(&out);
}

#[test]
fn h264_144fps_bframes_five_tracks() {
    require_ffmpeg!();
    let dir = tempfile::tempdir().unwrap();
    let v = h264_fixture(dir.path(), 144, 288, 2, (320, 180), BASE_US);
    assert!(
        v.packets.iter().any(|p| p.pts_us != p.dts_us),
        "fixture must contain B-frames"
    );
    let a: Vec<AudioFixture> = [
        (AudioRole::Mix, 2),
        (AudioRole::Game, 2),
        (AudioRole::Voice, 2),
        (AudioRole::Microphone, 1),
    ]
    .into_iter()
    .map(|(r, ch)| aac_fixture(dir.path(), r, 48_000, ch, 2.2, BASE_US))
    .collect();
    let refs: Vec<&AudioFixture> = a.iter().collect();
    let out = dir.path().join("clip.mp4");
    mux(&out, &v, &refs, MuxOptions::default());
    let bytes = fs::read(&out).unwrap();
    assert!(bytes.windows(4).any(|w| w == b"ctts"), "ctts expected");

    let p = ffprobe(&out);
    let s = streams(&p);
    assert_eq!(s.len(), 5);
    check_video_stream(&s[0], "h264", &v);
    for (i, f) in a.iter().enumerate() {
        check_audio_stream(&s[i + 1], f, i == 0);
    }
    // Presentation starts at 0 for video despite the B-frame decode delay.
    assert!(
        jf(&s[0]["start_time"]).abs() < 0.001,
        "{}",
        s[0]["start_time"]
    );
    assert_clean_decode(&out);
}

#[test]
fn h264_240fps_co64() {
    require_ffmpeg!();
    let dir = tempfile::tempdir().unwrap();
    let v = h264_fixture(dir.path(), 240, 480, 0, (256, 144), BASE_US);
    let mix = aac_fixture(dir.path(), AudioRole::Mix, 44_100, 2, 2.2, BASE_US);
    let out = dir.path().join("clip.mp4");
    let summary = mux(
        &out,
        &v,
        &[&mix],
        MuxOptions {
            force_co64: true,
            ..MuxOptions::default()
        },
    );
    assert!(summary.used_co64);
    let bytes = fs::read(&out).unwrap();
    assert!(bytes.windows(4).any(|w| w == b"co64"));
    assert!(!bytes.windows(4).any(|w| w == b"stco"));
    let p = ffprobe(&out);
    let s = streams(&p);
    assert_eq!(s.len(), 2);
    check_video_stream(&s[0], "h264", &v);
    check_audio_stream(&s[1], &mix, true);
    assert_clean_decode(&out);
}

#[test]
fn hevc_60fps() {
    require_ffmpeg!();
    let dir = tempfile::tempdir().unwrap();
    let v = hevc_fixture(dir.path(), 60, 120, (320, 240), BASE_US);
    assert_eq!(v.config.parameter_sets.len(), 3);
    let mix = aac_fixture(dir.path(), AudioRole::Mix, 48_000, 2, 2.2, BASE_US);
    let out = dir.path().join("clip.mp4");
    mux(&out, &v, &[&mix], MuxOptions::default());
    let p = ffprobe(&out);
    let s = streams(&p);
    assert_eq!(s.len(), 2);
    check_video_stream(&s[0], "hevc", &v);
    assert_eq!(s[0]["codec_tag_string"], "hvc1");
    assert_clean_decode(&out);
}

#[test]
fn edit_lists_align_audio_to_video_start() {
    require_ffmpeg!();
    let dir = tempfile::tempdir().unwrap();
    let v = h264_fixture(dir.path(), 60, 120, 0, (160, 120), BASE_US);
    // Mix starts 100 ms before the video, Mic starts 250 ms after it.
    let early = aac_fixture(
        dir.path(),
        AudioRole::Mix,
        48_000,
        2,
        2.5,
        BASE_US - 100_000,
    );
    let late = aac_fixture(
        dir.path(),
        AudioRole::Microphone,
        48_000,
        1,
        1.5,
        BASE_US + 250_000,
    );
    let out = dir.path().join("clip.mp4");
    mux(&out, &v, &[&early, &late], MuxOptions::default());
    let p = ffprobe(&out);
    let s = streams(&p);
    assert!(jf(&s[0]["start_time"]).abs() < 0.001);
    // The early track is trimmed by its edit (ffmpeg reports the skipped priming as a tiny
    // negative/zero start); the late track starts 250 ms in.
    assert!(
        jf(&s[1]["start_time"]).abs() < 0.03,
        "{}",
        s[1]["start_time"]
    );
    assert!(
        (jf(&s[2]["start_time"]) - 0.25).abs() < 0.03,
        "{}",
        s[2]["start_time"]
    );
    assert_clean_decode(&out);
}

#[test]
fn failure_leaves_no_files() {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("bad.mp4");
    let cfg = VideoCodecConfig {
        codec: VideoCodec::H264,
        width: 16,
        height: 16,
        parameter_sets: vec![],
    };
    let packets = vec![EncodedPacket {
        track: 0,
        pts_us: 0,
        dts_us: 0,
        duration_us: 1,
        keyframe: true,
        data: bytes::Bytes::from_static(b"not annex b"),
    }];
    let err = write_mp4(
        &out,
        MuxVideoTrack {
            config: &cfg,
            packets: &packets,
        },
        &[],
        &MuxOptions::default(),
    )
    .unwrap_err();
    assert!(matches!(err, MuxError::InvalidBitstream(_)), "{err}");
    assert!(!out.exists());
    assert!(!part_path(&out).exists());
    // Empty input.
    let err = write_mp4(
        &out,
        MuxVideoTrack {
            config: &cfg,
            packets: &[],
        },
        &[],
        &MuxOptions::default(),
    )
    .unwrap_err();
    assert!(matches!(err, MuxError::NoVideo));
    // AV1 is not supported.
    let av1 = VideoCodecConfig {
        codec: VideoCodec::Av1,
        ..cfg
    };
    assert!(matches!(
        write_mp4_to(
            &mut Vec::new(),
            MuxVideoTrack {
                config: &av1,
                packets: &packets
            },
            &[],
            &MuxOptions::default()
        ),
        Err(MuxError::UnsupportedCodec(VideoCodec::Av1))
    ));
}

/// Walk top-level boxes and check that every chunk offset lands inside `mdat` and the first
/// video sample is a valid length-prefixed NAL. Runs without ffmpeg using a hand-made stream.
#[test]
fn structure_without_ffmpeg() {
    // Minimal valid baseline SPS for 64x48 + PPS + fake slice NALs.
    let sps = baseline_sps(4, 3);
    assert_eq!(
        (
            nal::parse_h264_sps(&sps).unwrap().width,
            nal::parse_h264_sps(&sps).unwrap().height
        ),
        (64, 48)
    );
    let pps = vec![0x68, 0xce, 0x3c, 0x80];
    let cfg =
        VideoCodecConfig::from_parameter_sets(VideoCodec::H264, vec![pps.clone(), sps.clone()])
            .unwrap();
    assert_eq!(cfg.parameter_sets[0], sps, "SPS sorted first");
    let mut packets = Vec::new();
    for i in 0..10i64 {
        let mut au = vec![0, 0, 0, 1, 0x09, 0xf0]; // AUD (stripped)
        if i == 0 {
            au.extend_from_slice(&[0, 0, 0, 1]);
            au.extend_from_slice(&sps);
            au.extend_from_slice(&[0, 0, 1]);
            au.extend_from_slice(&pps);
        }
        au.extend_from_slice(&[
            0,
            0,
            1,
            if i == 0 { 0x65 } else { 0x41 },
            0x88,
            0x84,
            i as u8 + 1,
        ]);
        packets.push(EncodedPacket {
            track: 0,
            pts_us: i * 16_667,
            dts_us: i * 16_667,
            duration_us: 16_667,
            keyframe: i == 0,
            data: bytes::Bytes::from(au),
        });
    }
    let mut out = Vec::new();
    let s = write_mp4_to(
        &mut out,
        MuxVideoTrack {
            config: &cfg,
            packets: &packets,
        },
        &[],
        &MuxOptions::default(),
    )
    .unwrap();
    assert_eq!(s.size_bytes, out.len() as u64);
    assert_eq!(s.video_frames, 10);
    assert_eq!(s.video_bytes, 10 * (4 + 4));
    // Top-level boxes.
    let mut pos = 0;
    let mut names = Vec::new();
    let mut mdat_range = 0..0;
    while pos < out.len() {
        let size = u32::from_be_bytes(out[pos..pos + 4].try_into().unwrap()) as usize;
        let name = &out[pos + 4..pos + 8];
        names.push(String::from_utf8_lossy(name).into_owned());
        if name == b"mdat" {
            mdat_range = pos + 8..pos + size;
        }
        pos += size;
    }
    assert_eq!(pos, out.len());
    assert_eq!(names, ["ftyp", "moov", "mdat"]);
    // stco entries point into mdat; first sample = [0,0,0,4, 0x65, ...].
    let stco = out.windows(4).position(|w| w == b"stco").unwrap();
    let n = u32::from_be_bytes(out[stco + 8..stco + 12].try_into().unwrap());
    assert!(n >= 1);
    let off = u32::from_be_bytes(out[stco + 12..stco + 16].try_into().unwrap()) as usize;
    assert_eq!(off, mdat_range.start);
    assert_eq!(&out[off..off + 5], &[0, 0, 0, 4, 0x65]);
    // No stss when... there is one keyframe out of ten, so stss must exist.
    assert!(out.windows(4).any(|w| w == b"stss"));
    assert!(!out.windows(4).any(|w| w == b"ctts"));
}

/// Microbenchmarks (ring push, snapshot, muxer throughput). Ignored by default; run with
/// `cargo test --release -p csl-capture --lib microbench -- --ignored --nocapture`.
/// Workload: 1080p144-like stream at 50 Mbit/s (43 KB P-frames, 430 KB IDR every 2 s), two
/// 48 kHz AAC tracks (512 B per 1024-sample frame), 60 s buffer, 180 s of pushes.
#[test]
#[ignore = "benchmark; run explicitly in release mode"]
fn microbench() {
    use crate::buffer::{BufferLimits, ReplayBuffer};
    use std::time::Instant;

    const FPS: i64 = 144;
    let frame_us = 1_000_000 / FPS;
    let sps = baseline_sps(120, 68);
    let pps = vec![0x68, 0xce, 0x3c, 0x80];
    let cfg = VideoCodecConfig::from_parameter_sets(VideoCodec::H264, vec![sps, pps]).unwrap();
    let au = |key: bool, len: usize| {
        let mut v = vec![0, 0, 0, 1, if key { 0x65 } else { 0x41 }];
        v.resize(len, 0xab);
        bytes::Bytes::from(v)
    };
    let (key_au, p_au) = (au(true, 430_000), au(false, 43_000));
    let audio_au = bytes::Bytes::from(vec![0x21u8; 512]);
    let audio_cfg = |role| AudioTrackConfig {
        role,
        sample_rate: 48_000,
        channels: 2,
        bitrate_kbps: 192,
        audio_specific_config: aac::aac_lc_asc(48_000, 2),
    };

    // Interleaved like the capture thread and the audio feed push them.
    let seconds = 180;
    let mut packets = Vec::new();
    let mut next_audio = [0i64; 2];
    for i in 0..FPS * seconds {
        let pts = BASE_US + i * frame_us;
        let key = i % (2 * FPS) == 0;
        packets.push(EncodedPacket {
            track: 0,
            pts_us: pts,
            dts_us: pts,
            duration_us: frame_us,
            keyframe: key,
            data: if key { key_au.clone() } else { p_au.clone() },
        });
        for (t, next) in next_audio.iter_mut().enumerate() {
            while BASE_US + *next * 21_333 <= pts {
                packets.push(EncodedPacket {
                    track: t as u32 + 1,
                    pts_us: BASE_US + *next * 21_333,
                    dts_us: BASE_US + *next * 21_333,
                    duration_us: 21_333,
                    keyframe: true,
                    data: audio_au.clone(),
                });
                *next += 1;
            }
        }
    }
    let mut ring = ReplayBuffer::new(BufferLimits {
        max_duration_us: 60_000_000,
        max_bytes: 2048 * 1024 * 1024,
    });
    ring.set_video_config(cfg.clone());
    ring.set_audio_config(1, audio_cfg(AudioRole::Game));
    ring.set_audio_config(2, audio_cfg(AudioRole::Microphone));
    let n = packets.len();
    let t = Instant::now();
    for p in packets {
        ring.push(p).unwrap();
    }
    let push_ns = t.elapsed().as_nanos() as f64 / n as f64;
    println!(
        "ring push: {n} packets over 180 s (steady-state eviction): {push_ns:.0} ns/packet; buffered {} MB",
        ring.total_bytes() / (1024 * 1024)
    );

    let end = ring.video_end_us().unwrap();
    let iters = 200;
    let t = Instant::now();
    let mut snap = None;
    for _ in 0..iters {
        snap = Some(ring.snapshot(end - 30_000_000, end).unwrap());
    }
    let snap_ns = t.elapsed().as_nanos() as f64 / f64::from(iters);
    let snap = snap.unwrap();
    println!(
        "snapshot 30 s of 60 s ({} video + {} audio packets): {:.1} us",
        snap.video.len(),
        snap.audio.iter().map(|a| a.packets.len()).sum::<usize>(),
        snap_ns / 1000.0
    );

    let audio: Vec<MuxAudioTrack<'_>> = snap
        .audio
        .iter()
        .map(|a| MuxAudioTrack {
            config: a.config.as_deref().unwrap(),
            packets: &a.packets,
        })
        .collect();
    let video = MuxVideoTrack {
        config: &cfg,
        packets: &snap.video,
    };
    let mut out = Vec::with_capacity(256 * 1024 * 1024);
    let t = Instant::now();
    let s = write_mp4_to(&mut out, video, &audio, &MuxOptions::default()).unwrap();
    let secs = t.elapsed().as_secs_f64();
    println!(
        "mux to memory: {} MB in {:.1} ms = {:.0} MB/s",
        s.size_bytes / (1024 * 1024),
        secs * 1000.0,
        s.size_bytes as f64 / secs / 1e6
    );
    drop(out);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bench.mp4");
    let t = Instant::now();
    let s = write_mp4(&path, video, &audio, &MuxOptions::default()).unwrap();
    let secs = t.elapsed().as_secs_f64();
    println!(
        "mux to file (incl. fsync + rename): {} MB in {:.1} ms = {:.0} MB/s",
        s.size_bytes / (1024 * 1024),
        secs * 1000.0,
        s.size_bytes as f64 / secs / 1e6
    );
}

/// Build a baseline-profile SPS for `w_mbs` x `h_mbs` macroblocks.
fn baseline_sps(w_mbs: u32, h_mbs: u32) -> Vec<u8> {
    let mut bits: Vec<bool> = Vec::new();
    let ue = |bits: &mut Vec<bool>, v: u32| {
        let v = v + 1;
        let n = 32 - v.leading_zeros();
        bits.extend(std::iter::repeat_n(false, n as usize - 1));
        for i in (0..n).rev() {
            bits.push((v >> i) & 1 == 1);
        }
    };
    ue(&mut bits, 0); // sps id
    ue(&mut bits, 0); // log2_max_frame_num_minus4
    ue(&mut bits, 2); // poc type
    ue(&mut bits, 1); // max_num_ref_frames
    bits.push(false); // gaps
    ue(&mut bits, w_mbs - 1);
    ue(&mut bits, h_mbs - 1);
    bits.extend([true, true, false, false]); // frame_mbs_only, direct_8x8, cropping, vui
    bits.push(true); // rbsp stop bit
    while !bits.len().is_multiple_of(8) {
        bits.push(false);
    }
    let mut out = vec![0x67, 66, 0xc0, 10];
    for chunk in bits.chunks(8) {
        out.push(chunk.iter().fold(0u8, |acc, &b| (acc << 1) | u8::from(b)));
    }
    out
}
