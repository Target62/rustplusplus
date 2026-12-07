//! Muxer tests: real libx264/libx265/AAC streams generated with ffmpeg, output validated with
//! ffprobe and a full ffmpeg decode.

use super::*;
use crate::testutil::{
    AudioFixture, FFMPEG_AAC_PRIMING, VideoFixture, aac_fixture, aac_fixture_from,
    decode_audio_mono, decode_errors, ffprobe, h264_fixture, hevc_fixture, jf, peak_index,
    require_ffmpeg,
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
        // Fixture Mix AUs are stamped as game-only (`testutil::fixture_sources`).
        AudioRole::Mix => "Mix (Game)",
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
    // The early track is trimmed by its edit (priming and lead-in skipped); the late track
    // starts 250 ms in, after its own priming.
    assert!(
        jf(&s[1]["start_time"]).abs() < 0.001,
        "{}",
        s[1]["start_time"]
    );
    assert!(
        (jf(&s[2]["start_time"]) - 0.25).abs() < 0.001,
        "{}",
        s[2]["start_time"]
    );
    assert_clean_decode(&out);
}

/// `elst` entries `(segment_duration, media_time)` of every track, in track order.
fn edit_lists(bytes: &[u8]) -> Vec<Vec<(u64, i64)>> {
    let mut out = Vec::new();
    let mut pos = 0;
    while let Some(i) = bytes[pos..].windows(4).position(|w| w == b"elst") {
        let at = pos + i + 4;
        let version = bytes[at];
        let n = u32::from_be_bytes(bytes[at + 4..at + 8].try_into().unwrap()) as usize;
        let mut p = at + 8;
        let mut entries = Vec::new();
        for _ in 0..n {
            if version == 1 {
                let d = u64::from_be_bytes(bytes[p..p + 8].try_into().unwrap());
                let m = i64::from_be_bytes(bytes[p + 8..p + 16].try_into().unwrap());
                entries.push((d, m));
                p += 20;
            } else {
                let d = u32::from_be_bytes(bytes[p..p + 4].try_into().unwrap());
                let m = i32::from_be_bytes(bytes[p + 4..p + 8].try_into().unwrap());
                entries.push((u64::from(d), i64::from(m)));
                p += 12;
            }
        }
        out.push(entries);
        pos = p;
    }
    out
}

/// F-02a: AAC encoder delay compensation. FFmpeg's AAC encoder has 1024 samples of priming;
/// the fixture is stamped like csl-audio (AU 0 one frame before the content start), the
/// muxer's edit list must skip exactly the priming, and a click must decode at its true time.
#[test]
fn aac_priming_is_trimmed_by_the_edit_list() {
    require_ffmpeg!();
    let dir = tempfile::tempdir().unwrap();
    let v = h264_fixture(dir.path(), 60, 120, 0, (160, 120), BASE_US);
    // A single-sample click 0.5 s into the audio content.
    let click = "aevalsrc='if(eq(n\\,24000)\\,0.9\\,0)':s=48000:d=2.4";
    let rate = 48_000.0;
    // (audio content start relative to the first video frame, expected click time in the file)
    let cases: [(i64, f64); 3] = [
        (0, 0.5),        // session start: audio and video start together
        (250_000, 0.75), // audio starts after the video (empty edit)
        (-300_000, 0.2), // mid-stream cut: audio buffered before the video start
    ];
    for (offset_us, expected_s) in cases {
        let a = aac_fixture_from(
            dir.path(),
            AudioRole::Mix,
            click,
            48_000,
            2,
            2.4,
            BASE_US + offset_us,
        );
        assert_eq!(a.config.priming_samples, FFMPEG_AAC_PRIMING);
        let out = dir.path().join(format!("priming_{offset_us}.mp4"));
        mux(&out, &v, &[&a], MuxOptions::default());
        // Edit list of the audio track: media_time skips the priming (plus the lead-in).
        let edits = edit_lists(&fs::read(&out).unwrap());
        let audio_edit = edits[1].last().copied().unwrap();
        let expected_media_time = i64::from(FFMPEG_AAC_PRIMING) + (-offset_us).max(0) * 48 / 1000;
        assert_eq!(audio_edit.1, expected_media_time, "elst {edits:?}");
        assert_eq!(edits[1].len(), if offset_us > 0 { 2 } else { 1 });

        let p = ffprobe(&out);
        let s = streams(&p);
        let start = jf(&s[1]["start_time"]);
        let expected_start = (offset_us.max(0) as f64) / 1e6;
        assert!(
            (start - expected_start).abs() < 0.001,
            "offset {offset_us}: audio start_time {start} vs {expected_start}"
        );
        // Duration within one AAC frame of the presented content (all decoded samples minus
        // the priming and the skipped lead-in; ffprobe reports the media duration when the
        // edit list starts with an empty edit, hence the one-frame tolerance).
        let decoded = (a.packets.len() * 1024) as f64 / rate;
        let content = decoded - 1024.0 / rate - (-offset_us).max(0) as f64 / 1e6;
        let dur = jf(&s[1]["duration"]);
        assert!(
            (dur - content).abs() <= 1024.0 / rate + 0.001,
            "offset {offset_us}: audio duration {dur} vs {content}"
        );
        // The click decodes at its capture time relative to the first video frame (±0.5 ms);
        // without the priming edit it would land 21.3 ms late.
        let pcm = decode_audio_mono(&out, 0);
        let at = start + peak_index(&pcm) as f64 / rate;
        assert!(
            (at - expected_s).abs() < 0.0005,
            "offset {offset_us}: click at {at:.5} s, expected {expected_s} s"
        );
        assert_clean_decode(&out);
    }
}

/// Per-packet hashes and timestamps of stream `spec` (e.g. `0:v:0`), via stream copy.
fn packet_hashes(path: &Path, spec: &str) -> String {
    let out = std::process::Command::new("ffmpeg")
        .args(["-v", "error", "-i"])
        .arg(path)
        .args(["-map", spec, "-c", "copy", "-f", "framemd5", "-"])
        .output()
        .expect("spawn ffmpeg");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    // Drop the comment header (it names the input).
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|l| !l.starts_with('#'))
        .collect::<Vec<_>>()
        .join("\n")
}

fn handler_names(probe: &Value) -> Vec<String> {
    streams(probe)
        .iter()
        .map(|s| s["tags"]["handler_name"].as_str().unwrap_or("").to_owned())
        .collect()
}

/// ADR-0013 upload stripping: remove Voice/Microphone without touching the other tracks.
#[test]
fn remux_drops_voice_tracks_bit_exactly() {
    require_ffmpeg!();
    let dir = tempfile::tempdir().unwrap();
    let v = h264_fixture(dir.path(), 60, 150, 2, (320, 180), BASE_US);
    let a: Vec<AudioFixture> = [
        AudioRole::Mix,
        AudioRole::Game,
        AudioRole::Voice,
        AudioRole::Microphone,
    ]
    .into_iter()
    .map(|r| aac_fixture(dir.path(), r, 48_000, 2, 2.7, BASE_US - 50_000))
    .collect();
    let refs: Vec<&AudioFixture> = a.iter().collect();
    for force_co64 in [false, true] {
        let src = dir.path().join(format!("src_{force_co64}.mp4"));
        mux(
            &src,
            &v,
            &refs,
            MuxOptions {
                force_co64,
                ..MuxOptions::default()
            },
        );
        let dst = dir
            .path()
            .join("upload")
            .join(format!("dst_{force_co64}.mp4"));
        let info =
            remux_without_roles(&src, &dst, &[AudioRole::Voice, AudioRole::Microphone]).unwrap();
        assert_eq!(info.audio_roles, [AudioRole::Mix, AudioRole::Game]);
        assert_eq!(info.dropped, [AudioRole::Voice, AudioRole::Microphone]);
        assert_eq!(info.size_bytes, fs::metadata(&dst).unwrap().len());
        assert!(info.size_bytes < fs::metadata(&src).unwrap().len());
        assert!(!part_path(&dst).exists());

        let bytes = fs::read(&dst).unwrap();
        let moov = bytes.windows(4).position(|w| w == b"moov").unwrap();
        let mdat = bytes.windows(4).position(|w| w == b"mdat").unwrap();
        assert!(moov < mdat, "faststart");
        assert_eq!(bytes.windows(4).any(|w| w == b"co64"), force_co64);
        let p = ffprobe(&dst);
        assert_eq!(handler_names(&p), ["Video", "Mix (Game)", "Game"]);
        let s = streams(&p);
        check_video_stream(&s[0], "h264", &v);
        check_audio_stream(&s[1], &a[0], true);
        check_audio_stream(&s[2], &a[1], false);
        let ps = ffprobe(&src);
        let ss = streams(&ps);
        for i in 0..3 {
            assert_eq!(s[i]["nb_read_packets"], ss[i]["nb_read_packets"]);
            assert_eq!(s[i]["start_time"], ss[i]["start_time"], "stream {i}");
            assert_eq!(s[i]["duration"], ss[i]["duration"], "stream {i}");
        }
        // Identical packets (payload hash, pts, dts, duration) for every kept stream.
        for spec in ["0:v:0", "0:a:0", "0:a:1"] {
            assert_eq!(
                packet_hashes(&src, spec),
                packet_hashes(&dst, spec),
                "{spec}"
            );
        }
        assert_clean_decode(&dst);
    }

    // Dropping the Mix makes the next audio track the default one; in-place rewrite.
    let src = dir.path().join("src_false.mp4");
    let game_hash = packet_hashes(&src, "0:a:1");
    let info = remux_without_roles(&src, &src, &[AudioRole::Mix]).unwrap();
    assert_eq!(
        info.audio_roles,
        [AudioRole::Game, AudioRole::Voice, AudioRole::Microphone]
    );
    let p = ffprobe(&src);
    let s = streams(&p);
    assert_eq!(s.len(), 4);
    assert_eq!(s[1]["tags"]["handler_name"], "Game");
    assert_eq!(s[1]["disposition"]["default"].as_u64(), Some(1));
    assert_eq!(s[2]["disposition"]["default"].as_u64(), Some(0));
    assert_eq!(packet_hashes(&src, "0:a:0"), game_hash);
    assert_clean_decode(&src);

    // Nothing to drop: a faithful copy.
    let copy = dir.path().join("copy.mp4");
    let info = remux_without_roles(&src, &copy, &[AudioRole::Voice]).unwrap();
    assert_eq!(info.dropped, [AudioRole::Voice]);
    let again = remux_without_roles(&copy, &copy, &[AudioRole::Voice]).unwrap();
    assert!(again.dropped.is_empty());
    assert_eq!(again.audio_roles, [AudioRole::Game, AudioRole::Microphone]);
    assert_clean_decode(&copy);
}

#[test]
fn remux_rejects_invalid_input_without_leaving_files() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("garbage.mp4");
    fs::write(&src, b"this is not an mp4 file at all").unwrap();
    let dst = dir.path().join("out.mp4");
    let err = remux_without_roles(&src, &dst, &[AudioRole::Voice]).unwrap_err();
    assert!(matches!(err, MuxError::InvalidMp4(_)), "{err}");
    assert!(!dst.exists() && !part_path(&dst).exists());
    // Missing source.
    let cfg_src = dir.path().join("missing.mp4");
    let err = remux_without_roles(&cfg_src, &dst, &[]).unwrap_err();
    assert!(matches!(err, MuxError::Io(_)), "{err}");
    // A hand-made muxer output cut in half (mdat truncated).
    let sps = baseline_sps(4, 3);
    let pps = vec![0x68, 0xce, 0x3c, 0x80];
    let cfg = VideoCodecConfig::from_parameter_sets(VideoCodec::H264, vec![sps, pps]).unwrap();
    let packets: Vec<EncodedPacket> = (0..10i64)
        .map(|i| EncodedPacket {
            track: 0,
            pts_us: i * 16_667,
            dts_us: i * 16_667,
            duration_us: 16_667,
            keyframe: i == 0,
            data: bytes::Bytes::from(vec![0, 0, 0, 1, if i == 0 { 0x65 } else { 0x41 }, 0x88, 1]),
            sources: csl_audio::SourceSet::EMPTY,
        })
        .collect();
    let mut buf = Vec::new();
    write_mp4_to(
        &mut buf,
        MuxVideoTrack {
            config: &cfg,
            packets: &packets,
        },
        &[],
        &MuxOptions::default(),
    )
    .unwrap();
    let whole = dir.path().join("whole.mp4");
    fs::write(&whole, &buf).unwrap();
    let ok = remux_without_roles(&whole, &dst, &[AudioRole::Voice]).unwrap();
    assert_eq!(
        fs::read(&dst).unwrap(),
        buf,
        "no-op remux is byte-identical"
    );
    assert!(ok.audio_roles.is_empty());
    fs::write(&whole, &buf[..buf.len() - 20]).unwrap();
    let err = remux_without_roles(&whole, &dst, &[]).unwrap_err();
    assert!(matches!(err, MuxError::InvalidMp4(_)), "{err}");
    assert!(
        dst.exists(),
        "a failed remux leaves an existing dst untouched"
    );
    assert!(!part_path(&dst).exists());
}

/// A tiny clip without ffmpeg: 10 H.264 frames + one dummy-AAC track per `(role, sources)`.
fn tiny_clip(path: &Path, tracks: &[(AudioRole, csl_audio::SourceSet)]) {
    let roles: Vec<AudioRole> = tracks.iter().map(|t| t.0).collect();
    tiny_clip_stamped(path, &roles, &|t, _| tracks[t].1);
}

/// [`tiny_clip`] with a per-AU stamp: `stamp(track index, AU index 0..9)`. Returns the
/// muxer's per-track source summary.
fn tiny_clip_stamped(
    path: &Path,
    roles: &[AudioRole],
    stamp: &dyn Fn(usize, i64) -> csl_audio::SourceSet,
) -> Vec<csl_audio::SourceSet> {
    let sps = baseline_sps(4, 3);
    let pps = vec![0x68, 0xce, 0x3c, 0x80];
    let cfg = VideoCodecConfig::from_parameter_sets(VideoCodec::H264, vec![sps, pps]).unwrap();
    let video: Vec<EncodedPacket> = (0..10i64)
        .map(|i| EncodedPacket {
            track: 0,
            pts_us: i * 16_667,
            dts_us: i * 16_667,
            duration_us: 16_667,
            keyframe: i == 0,
            data: bytes::Bytes::from(vec![0, 0, 0, 1, if i == 0 { 0x65 } else { 0x41 }, 0x88, 1]),
            sources: csl_audio::SourceSet::EMPTY,
        })
        .collect();
    let configs: Vec<AudioTrackConfig> = roles
        .iter()
        .map(|&role| AudioTrackConfig {
            role,
            sample_rate: 48_000,
            channels: 2,
            bitrate_kbps: 128,
            audio_specific_config: aac::aac_lc_asc(48_000, 2),
            priming_samples: 1024,
        })
        .collect();
    let packets: Vec<Vec<EncodedPacket>> = (0..roles.len())
        .map(|t| {
            (0..9i64)
                .map(|k| EncodedPacket {
                    track: t as u32 + 1,
                    pts_us: k * 21_333 - 21_333,
                    dts_us: k * 21_333 - 21_333,
                    duration_us: 21_333,
                    keyframe: true,
                    data: bytes::Bytes::from(vec![0x21, 0x10, 0x04, k as u8]),
                    sources: stamp(t, k),
                })
                .collect()
        })
        .collect();
    let audio: Vec<MuxAudioTrack<'_>> = configs
        .iter()
        .zip(&packets)
        .map(|(config, packets)| MuxAudioTrack { config, packets })
        .collect();
    let summary = write_mp4(
        path,
        MuxVideoTrack {
            config: &cfg,
            packets: &video,
        },
        &audio,
        &MuxOptions::default(),
    )
    .unwrap();
    assert_eq!(summary.audio_sources.len(), roles.len());
    summary.audio_sources
}

/// Overwrite the first occurrence of `from` (a handler name) with `to` (same length; NUL
/// padding ends the name early).
fn patch_name(path: &Path, from: &str, to: &[u8]) {
    assert_eq!(from.len(), to.len());
    let mut bytes = fs::read(path).unwrap();
    let at = bytes
        .windows(from.len())
        .position(|w| w == from.as_bytes())
        .unwrap();
    bytes[at..at + to.len()].copy_from_slice(to);
    fs::write(path, bytes).unwrap();
}

/// SEC-201 / SEC-212: the strip decides from the file and fails closed. A Mix with voice
/// mixed in, a legacy `Mix` (content unknown) and an unidentified audio track are removed
/// when private audio is dropped; only explicitly allowed unidentified tracks are kept.
#[test]
fn remux_fails_closed_on_voice_in_mix_legacy_and_unidentified_tracks() {
    use csl_audio::SourceSet;
    let dir = tempfile::tempdir().unwrap();
    let game = SourceSet::only(AudioRole::Game);
    let game_voice: SourceSet = [AudioRole::Game, AudioRole::Voice].into_iter().collect();
    let private = [AudioRole::Voice, AudioRole::Microphone];

    // Voice in the mix (`separate_tracks = false`: there is no Voice track at all).
    let src = dir.path().join("voice-in-mix.mp4");
    tiny_clip(&src, &[(AudioRole::Mix, game_voice)]);
    let probed = probe_audio_tracks(&src).unwrap();
    assert_eq!(probed.len(), 1);
    assert_eq!(probed[0].handler_name, "Mix (Game + Voice)");
    assert_eq!(probed[0].role, Some(AudioRole::Mix));
    assert_eq!(
        probed[0].sources.as_deref(),
        Some(&[AudioRole::Game, AudioRole::Voice][..])
    );
    assert!(probed[0].may_contain_private_audio());
    let out = dir.path().join("out.mp4");
    let info = remux_without_roles(&src, &out, &private).unwrap();
    assert_eq!(info.dropped, [AudioRole::Mix]);
    assert!(info.audio_tracks.is_empty() && info.audio_roles.is_empty());
    assert!(probe_audio_tracks(&out).unwrap().is_empty(), "video only");

    // Game-only Mix + separate tracks: only the private tracks go.
    let src = dir.path().join("separate.mp4");
    tiny_clip(
        &src,
        &[
            (AudioRole::Mix, game),
            (AudioRole::Game, game),
            (AudioRole::Voice, SourceSet::only(AudioRole::Voice)),
            (
                AudioRole::Microphone,
                SourceSet::only(AudioRole::Microphone),
            ),
        ],
    );
    let info = remux_without_roles(&src, &out, &private).unwrap();
    assert_eq!(info.audio_roles, [AudioRole::Mix, AudioRole::Game]);
    assert_eq!(info.dropped, [AudioRole::Voice, AudioRole::Microphone]);
    assert!(
        info.audio_tracks
            .iter()
            .all(|t| !t.may_contain_private_audio())
    );
    let ids: Vec<u32> = info.audio_tracks.iter().map(|t| t.track_id).collect();
    assert_eq!(ids, [2, 3], "track ids are kept");

    // Legacy bare "Mix" (written before SEC-201): unknown content → removed.
    let src = dir.path().join("legacy.mp4");
    tiny_clip(&src, &[(AudioRole::Mix, game), (AudioRole::Game, game)]);
    patch_name(&src, "Mix (Game)", b"Mix\0\0\0\0\0\0\0");
    let probed = probe_audio_tracks(&src).unwrap();
    assert_eq!(probed[0].role, Some(AudioRole::Mix));
    assert_eq!(probed[0].sources, None);
    assert!(probed[0].may_contain_private_audio());
    let info = remux_without_roles(&src, &out, &private).unwrap();
    assert_eq!(info.dropped, [AudioRole::Mix]);
    assert_eq!(info.audio_roles, [AudioRole::Game]);

    // An unidentified audio track (any other handler name) is removed unless allowed.
    let src = dir.path().join("unidentified.mp4");
    tiny_clip(&src, &[(AudioRole::Mix, game), (AudioRole::Game, game)]);
    patch_name(&src, "Mix (Game)", b"Commentary");
    let probed = probe_audio_tracks(&src).unwrap();
    assert_eq!(probed[0].role, None);
    assert_eq!(probed[0].handler_name, "Commentary");
    assert!(probed[0].may_contain_private_audio());
    let info = remux_without_roles(&src, &out, &private).unwrap();
    assert_eq!(info.dropped_unidentified, 1);
    assert!(info.dropped.is_empty());
    assert_eq!(info.audio_roles, [AudioRole::Game]);
    let names: Vec<String> = probe_audio_tracks(&out)
        .unwrap()
        .into_iter()
        .map(|t| t.handler_name)
        .collect();
    assert_eq!(names, ["Game"]);
    // Even with nothing to drop, an unidentified track is removed by default …
    let info = remux_without_roles(&src, &out, &[]).unwrap();
    assert_eq!(info.dropped_unidentified, 1);
    // … and kept only when the caller explicitly allows it.
    let info = remux_audio(
        &src,
        &out,
        &RemuxOptions {
            drop: &private,
            keep_unidentified_audio: true,
        },
    )
    .unwrap();
    assert_eq!(info.dropped_unidentified, 0);
    assert_eq!(info.audio_tracks.len(), 2);
    assert_eq!(info.audio_tracks[0].role, None);
    assert_eq!(info.audio_roles, [AudioRole::Game]);
}

/// SEC-301: a Game track captured with the opt-in system-loopback fallback (frames stamped
/// `{Game, Voice}` by csl-audio) is written as `Game (system loopback)` and read back as
/// `[game, voice]`, even when only part of the clip was captured that way. The desktop's
/// fail-closed strip then removes Game and Mix, leaving no audio, so the upload is refused
/// unless voice uploads are opted in.
#[test]
fn system_loopback_game_track_is_labelled_and_stripped_like_voice() {
    use csl_audio::SourceSet;
    use csl_contracts::clip::{AudioCodec, AudioTrackInfo, tracks_may_contain_private_audio};
    let dir = tempfile::tempdir().unwrap();
    let game = SourceSet::only(AudioRole::Game);
    let loopback = csl_audio::SourceRoute::SystemLoopback.sources(AudioRole::Game);
    let private = [AudioRole::Voice, AudioRole::Microphone];
    let roles = [AudioRole::Mix, AudioRole::Game];

    // The fallback switched on mid-clip (AU 5 onwards): the whole clip says so.
    let src = dir.path().join("fallback.mp4");
    let summary = tiny_clip_stamped(&src, &roles, &|_, k| if k >= 5 { loopback } else { game });
    assert_eq!(summary, [loopback, loopback]);
    let probed = probe_audio_tracks(&src).unwrap();
    let names: Vec<&str> = probed.iter().map(|t| t.handler_name.as_str()).collect();
    assert_eq!(names, ["Mix (Game + Voice)", "Game (system loopback)"]);
    for t in &probed {
        assert_eq!(
            t.sources.as_deref(),
            Some(&[AudioRole::Game, AudioRole::Voice][..]),
            "{}",
            t.handler_name
        );
        assert!(t.may_contain_private_audio(), "{}", t.handler_name);
    }
    assert_eq!(probed[1].role, Some(AudioRole::Game));
    // What the recorder reports in ClipSaved (and the desktop registers): private.
    let declared: Vec<AudioTrackInfo> = summary
        .iter()
        .zip(roles)
        .enumerate()
        .map(|(i, (s, role))| AudioTrackInfo {
            index: i as u32,
            role,
            codec: AudioCodec::Aac,
            sample_rate: 48_000,
            channels: 2,
            bitrate_kbps: 128,
            sources: Some(s.to_vec()),
        })
        .collect();
    assert!(tracks_may_contain_private_audio(&declared));
    // The strip with "upload voice tracks" off: nothing audible is left → refused upstream.
    let out = dir.path().join("out.mp4");
    let info = remux_without_roles(&src, &out, &private).unwrap();
    assert_eq!(info.dropped, [AudioRole::Mix, AudioRole::Game]);
    assert!(info.audio_tracks.is_empty() && info.audio_roles.is_empty());
    assert!(probe_audio_tracks(&out).unwrap().is_empty(), "video only");

    // Process loopback throughout: unchanged names, nothing removed.
    let src = dir.path().join("process.mp4");
    let summary = tiny_clip_stamped(&src, &roles, &|_, _| game);
    assert_eq!(summary, [game, game]);
    let names: Vec<String> = probe_audio_tracks(&src)
        .unwrap()
        .into_iter()
        .map(|t| t.handler_name)
        .collect();
    assert_eq!(names, ["Mix (Game)", "Game"]);
    let info = remux_without_roles(&src, &out, &private).unwrap();
    assert!(info.dropped.is_empty());
    assert_eq!(info.audio_roles, [AudioRole::Mix, AudioRole::Game]);

    // Separate Game track on system loopback, Mix built without it (Game not in the mix is
    // impossible today, but the file decides): only the Game track goes.
    let src = dir.path().join("game-only.mp4");
    tiny_clip(&src, &[(AudioRole::Mix, game), (AudioRole::Game, loopback)]);
    let info = remux_without_roles(&src, &out, &private).unwrap();
    assert_eq!(info.dropped, [AudioRole::Game]);
    assert_eq!(info.audio_roles, [AudioRole::Mix]);
}

/// SEC-313 (file side): a track's own private role counts whatever its sources list says.
#[test]
fn layout_own_private_role_is_always_private() {
    for role in [AudioRole::Voice, AudioRole::Microphone] {
        let t = AudioTrackLayout {
            track_id: 3,
            role: Some(role),
            sources: Some(vec![AudioRole::Game]),
            handler_name: "forged".into(),
        };
        assert!(
            t.may_contain(role) && t.may_contain_private_audio(),
            "{role:?}"
        );
    }
    let game = AudioTrackLayout {
        track_id: 2,
        role: Some(AudioRole::Game),
        sources: Some(vec![AudioRole::Game]),
        handler_name: "Game".into(),
    };
    assert!(!game.may_contain_private_audio());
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
        sources: csl_audio::SourceSet::EMPTY,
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
            sources: csl_audio::SourceSet::EMPTY,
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
        priming_samples: 1024,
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
            sources: csl_audio::SourceSet::EMPTY,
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
                    sources: csl_audio::SourceSet::only(AudioRole::Game),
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
