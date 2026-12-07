//! Engine tests, including an end-to-end run with the synthetic backend (real libx264/AAC
//! packets replayed in real time) that saves a clip and validates it with ffprobe.

use super::*;
use crate::synthetic::{SyntheticAudio, SyntheticBackend, SyntheticVideo};
use crate::testutil::{decode_errors, ffprobe, jf, require_ffmpeg};
use csl_contracts::clip::AudioRole;
use csl_contracts::ids::ClipId;
use csl_contracts::settings::{AudioSettings, VideoSettings};
use std::path::Path;
use std::process::Command;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::Receiver;

struct Client {
    handle: Option<EngineHandle>,
    events: Receiver<RecorderEvent>,
    unsolicited: Vec<RecorderEvent>,
    next_id: u64,
}

fn reply_id(ev: &RecorderEvent) -> Option<u64> {
    match ev {
        RecorderEvent::Ack { request_id }
        | RecorderEvent::Nack { request_id, .. }
        | RecorderEvent::Pong { request_id }
        | RecorderEvent::Clock { request_id, .. } => Some(*request_id),
        RecorderEvent::Status { request_id, .. } => *request_id,
        _ => None,
    }
}

impl Client {
    fn new<B: MediaBackend>(backend: B) -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            handle: Some(spawn_engine(backend, tx).unwrap()),
            events: rx,
            unsolicited: Vec::new(),
            next_id: 1,
        }
    }

    fn request(&mut self, command: RecorderCommand) -> RecorderEvent {
        let id = self.next_id;
        self.next_id += 1;
        assert!(self.handle.as_ref().unwrap().send(RecorderRequest {
            request_id: id,
            command
        }));
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let ev = self
                .events
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .expect("reply within 30 s");
            if reply_id(&ev) == Some(id) {
                return ev;
            }
            self.unsolicited.push(ev);
        }
    }

    /// Wait for an unsolicited event matching `f` (already received ones count).
    fn wait_for(&mut self, what: &str, f: impl Fn(&RecorderEvent) -> bool) -> RecorderEvent {
        if let Some(i) = self.unsolicited.iter().position(&f) {
            return self.unsolicited.remove(i);
        }
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let ev = self
                .events
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap_or_else(|_| panic!("timed out waiting for {what}"));
            if f(&ev) {
                return ev;
            }
            self.unsolicited.push(ev);
        }
    }

    fn wait_state(&mut self, state: RecorderState) {
        self.wait_for(&format!("{state:?}"), |e| {
            matches!(e, RecorderEvent::Status { request_id: None, status } if status.state == state)
        });
    }

    fn shutdown(mut self) {
        assert!(matches!(
            self.request(RecorderCommand::Shutdown),
            RecorderEvent::Ack { .. }
        ));
        self.handle.take().unwrap().join();
    }
}

fn config(fps: u32) -> RecorderConfig {
    RecorderConfig {
        video: VideoSettings {
            fps,
            keyframe_interval_ms: 1_000,
            ..VideoSettings::default()
        },
        // ADR-0013 made voice/mic opt-in; these tests exercise all four tracks.
        audio: {
            let mut a = AudioSettings::default();
            a.voice.enabled = true;
            a.microphone.enabled = true;
            a
        },
        replay: ReplaySettings {
            enabled: true,
            buffer_seconds: 10,
            max_memory_mb: 256,
        },
    }
}

fn nack_code(ev: &RecorderEvent) -> RecorderErrorCode {
    match ev {
        RecorderEvent::Nack { error, .. } => error.code.clone(),
        other => panic!("expected Nack, got {other:?}"),
    }
}

fn synthetic_backend(dir: &Path) -> SyntheticBackend {
    let v = dir.join("src.h264");
    let a = dir.join("src.aac");
    let ok = Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=320x240:rate=60",
        ])
        .args([
            "-t", "2", "-c:v", "libx264", "-preset", "veryfast", "-bf", "0",
        ])
        .args(["-g", "60", "-pix_fmt", "yuv420p", "-f", "h264"])
        .arg(&v)
        .status()
        .unwrap()
        .success();
    assert!(ok);
    let ok = Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=48000",
        ])
        .args([
            "-t", "2", "-ac", "2", "-c:a", "aac", "-b:a", "128k", "-f", "adts",
        ])
        .arg(&a)
        .status()
        .unwrap()
        .success();
    assert!(ok);
    let video =
        SyntheticVideo::from_annex_b(VideoCodec::H264, &std::fs::read(&v).unwrap(), 60).unwrap();
    let audio = SyntheticAudio::from_adts(&std::fs::read(&a).unwrap()).unwrap();
    SyntheticBackend::new(video, Some(audio))
}

fn save(c: &mut Client, start_us: i64, end_us: i64, path: &Path) -> (ClipId, RecorderEvent) {
    let clip_id = ClipId::new();
    let ack = c.request(RecorderCommand::SaveClip {
        request: SaveClipRequest {
            clip_id,
            start_us,
            end_us,
            output_path: path.to_string_lossy().into_owned(),
        },
    });
    assert!(matches!(ack, RecorderEvent::Ack { .. }), "{ack:?}");
    let done = c.wait_for("clip result", |e| match e {
        RecorderEvent::ClipSaved { clip_id: id, .. }
        | RecorderEvent::ClipFailed { clip_id: id, .. } => *id == clip_id,
        _ => false,
    });
    (clip_id, done)
}

#[test]
fn end_to_end_buffer_and_save() {
    require_ffmpeg!();
    let dir = tempfile::tempdir().unwrap();
    let mut c = Client::new(synthetic_backend(dir.path()));

    assert!(matches!(
        c.request(RecorderCommand::Ping),
        RecorderEvent::Pong { .. }
    ));
    assert_eq!(
        nack_code(&c.request(RecorderCommand::StartBuffer)),
        RecorderErrorCode::InvalidRequest
    );
    let mut bad = config(60);
    bad.video.fps = 10;
    assert_eq!(
        nack_code(&c.request(RecorderCommand::Configure { config: bad })),
        RecorderErrorCode::InvalidRequest
    );
    assert!(matches!(
        c.request(RecorderCommand::Configure { config: config(60) }),
        RecorderEvent::Ack { .. }
    ));
    assert!(matches!(
        c.request(RecorderCommand::StartBuffer),
        RecorderEvent::Ack { .. }
    ));
    c.wait_state(RecorderState::Buffering);
    std::thread::sleep(Duration::from_millis(3_200));

    let RecorderEvent::Status { status, .. } = c.request(RecorderCommand::GetStatus) else {
        panic!("status")
    };
    assert_eq!(status.state, RecorderState::Buffering);
    assert!(
        (45.0..=75.0).contains(&status.fps_actual),
        "fps_actual {}",
        status.fps_actual
    );
    assert!(status.buffered_ms >= 2_000, "{status:?}");
    assert!(status.buffered_bytes > 0);
    assert_eq!((status.capture_width, status.capture_height), (320, 240));
    assert!(status.encoder.as_deref().unwrap().contains("Synthetic"));
    // P-H4: every encoded frame of the ~3 s run is in the 10 s window.
    let h = status
        .encode_latency_histogram
        .expect("latency histogram while buffering");
    assert!(h.is_consistent(), "{h:?}");
    assert!((100..=11 * 75).contains(&h.samples), "{h:?}");
    // The smoothed mean lies within the window's range.
    assert!(
        status.encode_latency_us <= u64::from(h.max_us),
        "{status:?}"
    );

    let RecorderEvent::Clock {
        capture_us: now, ..
    } = c.request(RecorderCommand::GetClock)
    else {
        panic!("clock")
    };

    // 1. A range fully in the past.
    let (start, end) = (now - 2_000_000, now - 500_000);
    let out = dir.path().join("clips").join("past.mp4");
    let (clip_id, ev) = save(&mut c, start, end, &out);
    let RecorderEvent::ClipSaved {
        clip_id: id,
        path,
        start_us,
        end_us,
        duration_ms,
        size_bytes,
        video,
        audio_tracks,
    } = ev
    else {
        panic!("expected ClipSaved, got {ev:?}")
    };
    assert_eq!(id, clip_id);
    assert_eq!(Path::new(&path), out);
    assert!(
        start_us <= start && start_us > start - 1_100_000,
        "keyframe snap"
    );
    assert!((end_us - end).abs() < 60_000, "end {end_us} vs {end}");
    assert_eq!(size_bytes, std::fs::metadata(&out).unwrap().len());
    assert_eq!((video.width, video.height, video.fps), (320, 240, 60.0));
    assert_eq!(video.codec, VideoCodec::H264);
    assert!(video.bitrate_kbps > 0);
    let roles: Vec<AudioRole> = audio_tracks.iter().map(|t| t.role).collect();
    assert_eq!(
        roles,
        [
            AudioRole::Mix,
            AudioRole::Game,
            AudioRole::Voice,
            AudioRole::Microphone
        ]
    );
    let probe = ffprobe(&out);
    let streams = probe["streams"].as_array().unwrap();
    assert_eq!(streams.len(), 5);
    let file_ms = jf(&probe["format"]["duration"]) * 1000.0;
    assert!(
        (file_ms - duration_ms as f64).abs() < 60.0,
        "ClipSaved duration {duration_ms} ms vs file {file_ms} ms"
    );
    assert!((duration_ms as i64 - (end - start) / 1000) >= -60);
    let errs = decode_errors(&out);
    assert!(errs.trim().is_empty(), "{errs}");

    // 2. A range that ends in the future (post-roll): the saver waits for it.
    let RecorderEvent::Clock {
        capture_us: now, ..
    } = c.request(RecorderCommand::GetClock)
    else {
        panic!("clock")
    };
    let out2 = dir.path().join("post.mp4");
    let (_, ev) = save(&mut c, now - 1_000_000, now + 1_000_000, &out2);
    let RecorderEvent::ClipSaved { end_us, .. } = ev else {
        panic!("expected ClipSaved, got {ev:?}")
    };
    assert!(end_us >= now + 1_000_000 - 20_000, "post-roll included");
    assert!(decode_errors(&out2).trim().is_empty());

    // 3. Invalid requests.
    let rel = c.request(RecorderCommand::SaveClip {
        request: SaveClipRequest {
            clip_id: ClipId::new(),
            start_us: now - 1,
            end_us: now,
            output_path: "relative.mp4".into(),
        },
    });
    assert_eq!(nack_code(&rel), RecorderErrorCode::InvalidRequest);
    // SEC-206 / SEC-011: network, device and non-mp4 targets, and existing files, are refused
    // before anything is written.
    for bad in [
        r"\\attacker.example\share\clip.mp4".to_owned(),
        "//attacker.example/share/clip.mp4".to_owned(),
        r"\\?\C:\clip.mp4".to_owned(),
        dir.path().join("clip.exe").to_string_lossy().into_owned(),
        out2.to_string_lossy().into_owned(),
    ] {
        let ev = c.request(RecorderCommand::SaveClip {
            request: SaveClipRequest {
                clip_id: ClipId::new(),
                start_us: now - 1_000_000,
                end_us: now,
                output_path: bad.clone(),
            },
        });
        assert_eq!(nack_code(&ev), RecorderErrorCode::InvalidRequest, "{bad}");
    }
    assert!(
        decode_errors(&out2).trim().is_empty(),
        "existing clip untouched"
    );
    let (_, ev) = save(
        &mut c,
        now - 1_000_000_000,
        now - 900_000_000,
        &dir.path().join("old.mp4"),
    );
    match ev {
        RecorderEvent::ClipFailed { error, .. } => {
            assert_eq!(error.code, RecorderErrorCode::RangeNotBuffered)
        }
        other => panic!("expected ClipFailed, got {other:?}"),
    }
    assert!(!dir.path().join("old.mp4").exists());

    // 4. Stop; the buffer can still be saved from afterwards.
    assert!(matches!(
        c.request(RecorderCommand::StopBuffer),
        RecorderEvent::Ack { .. }
    ));
    c.wait_state(RecorderState::Idle);
    let (_, ev) = save(
        &mut c,
        now - 1_000_000,
        now,
        &dir.path().join("after_stop.mp4"),
    );
    assert!(matches!(ev, RecorderEvent::ClipSaved { .. }), "{ev:?}");

    // 5. P-H4: reading status does not reset the window; a new buffering run starts it empty.
    let samples = |c: &mut Client| match c.request(RecorderCommand::GetStatus) {
        RecorderEvent::Status { status, .. } => status.encode_latency_histogram.map(|h| h.samples),
        other => panic!("status: {other:?}"),
    };
    let before = samples(&mut c).expect("window still holds the stopped run");
    assert_eq!(samples(&mut c), Some(before));
    assert!(matches!(
        c.request(RecorderCommand::StartBuffer),
        RecorderEvent::Ack { .. }
    ));
    c.wait_state(RecorderState::Buffering);
    let after = samples(&mut c).unwrap_or(0);
    assert!(after < before, "window restarted: {after} < {before}");
    c.shutdown();
}

/// Video from the synthetic backend, audio through the **real** csl-audio pipeline (sync,
/// resampling, mixing, limiting, timestamping) fed by synthetic sources on the capture clock
/// and encoded by FFmpeg's AAC encoder (test-only stand-in for the Media Foundation MFT).
struct AvBackend {
    video: SyntheticBackend,
    /// Simulates unplugging the Game endpoint.
    game_lost: Arc<AtomicBool>,
    /// Route the Game source reports before its first packet (SEC-301).
    game_route: Option<csl_audio::SourceRoute>,
}

/// Clicks every 250 ms on the capture clock (Game), a continuous tone (Voice).
const CLICK_PERIOD_US: i64 = 250_000;

impl MediaBackend for AvBackend {
    type Source = crate::synthetic::SyntheticSource;
    type Encoder = crate::synthetic::SyntheticEncoder;
    fn open_source(&self, s: &VideoSettings) -> Result<Self::Source, PipelineError> {
        self.video.open_source(s)
    }
    fn open_encoder(
        &self,
        s: &VideoSettings,
        src: &Self::Source,
    ) -> Result<Self::Encoder, PipelineError> {
        self.video.open_encoder(s, src)
    }
    fn open_audio(&self, _video: &VideoSettings) -> Option<Box<dyn crate::audio::AudioFeed>> {
        use crate::testutil::{FfmpegAacFactory, SynthAudioSource, SynthSignal};
        let lost = self.game_lost.clone();
        let game_route = self.game_route;
        Some(Box::new(crate::audio::CslAudioFeed::new(Box::new(
            move |settings: &AudioSettings| {
                let start = clock::now_us();
                let sources: Vec<Box<dyn csl_audio::CaptureSource>> =
                    csl_audio::enabled_source_roles(settings)
                        .into_iter()
                        .map(|role| {
                            let (signal, lost) = match role {
                                AudioRole::Game => (
                                    SynthSignal::Clicks {
                                        period_us: CLICK_PERIOD_US,
                                        amp: 0.8,
                                    },
                                    lost.clone(),
                                ),
                                _ => (
                                    SynthSignal::Tone {
                                        freq: 440.0,
                                        amp: 0.2,
                                    },
                                    Arc::new(AtomicBool::new(false)),
                                ),
                            };
                            let mut src = SynthAudioSource::new(role, signal, start, lost);
                            if role == AudioRole::Game {
                                src.route = game_route;
                            }
                            Box::new(src) as Box<dyn csl_audio::CaptureSource>
                        })
                        .collect();
                csl_audio::AudioEngine::start_with(
                    settings,
                    sources,
                    Box::new(FfmpegAacFactory),
                    csl_audio::EngineOptions::default(),
                    Arc::new(clock::now_us),
                )
            },
        ))))
    }
}

fn rms(x: &[f32]) -> f32 {
    (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
}

/// `(pts, duration)` in seconds of every packet of stream `index`, in presentation time (edit
/// lists applied, so an AAC pre-roll frame has a negative pts), from `ffprobe -show_packets`.
fn packet_spans(path: &Path, index: usize) -> Vec<(f64, f64)> {
    let out = Command::new("ffprobe")
        .args(["-v", "error", "-select_streams", &index.to_string()])
        .args([
            "-show_entries",
            "packet=pts_time,duration_time",
            "-of",
            "csv=p=0",
        ])
        .arg(path)
        .output()
        .expect("spawn ffprobe");
    assert!(out.status.success(), "ffprobe packets failed");
    let mut spans: Vec<(f64, f64)> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| {
            let mut f = l.split(',').map(str::trim).filter(|f| !f.is_empty());
            Some((f.next()?.parse().ok()?, f.next()?.parse().ok()?))
        })
        .collect();
    spans.sort_by(|a, b| a.0.total_cmp(&b.0));
    spans
}

/// F-02a end to end: csl-audio → AudioFeed → replay buffer → muxer. Proves track layout
/// (Mix, Game, Voice; ADR-0013: Voice not in the Mix), A/V alignment in the saved MP4 (each
/// audio track is one gap-free run of AAC frames that covers the video from its first to its
/// last frame to within one AAC frame, from the file's packet timestamps; capture-clock clicks
/// decode at their exact time), live volume updates without a restart, status meters, and a
/// lost audio device reported as a recoverable error while video keeps buffering.
///
/// Load-robust (lead, T2.13b): no fixed sleeps decide what is in the clip. The clip range is
/// chosen after the audio meters show every source flowing, one GOP later so even the
/// keyframe the clip snaps back to has audio, and the saver waits for audio delivery
/// (`saver::wait_for_range`); every assertion is on timestamps read from the file.
#[test]
fn audio_pipeline_end_to_end_alignment() {
    require_ffmpeg!();
    let dir = tempfile::tempdir().unwrap();
    let game_lost = Arc::new(AtomicBool::new(false));
    let mut c = Client::new(AvBackend {
        video: synthetic_backend(dir.path()),
        game_lost: game_lost.clone(),
        game_route: None,
    });
    let mut cfg = config(60);
    cfg.audio.voice.enabled = true;
    cfg.audio.microphone.enabled = false;
    cfg.audio.include_voice_in_mix = false;
    cfg.audio.bitrate_kbps = 128;
    assert!(matches!(
        c.request(RecorderCommand::Configure {
            config: cfg.clone()
        }),
        RecorderEvent::Ack { .. }
    ));
    assert!(matches!(
        c.request(RecorderCommand::StartBuffer),
        RecorderEvent::Ack { .. }
    ));
    c.wait_state(RecorderState::Buffering);

    // Status meters (~4 Hz from csl-audio): wait until every source is flowing.
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    let status = loop {
        let RecorderEvent::Status { status, .. } = c.request(RecorderCommand::GetStatus) else {
            panic!("status")
        };
        let voice_ok = status
            .audio
            .get(2)
            .is_some_and(|v| (-21.0..-13.0).contains(&v.peak_db));
        if status.audio.len() == 3 && status.audio.iter().all(|a| a.connected) && voice_ok {
            break status;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "audio never flowed: {:?}",
            status.audio
        );
        std::thread::sleep(Duration::from_millis(20));
    };
    let roles: Vec<AudioRole> = status.audio.iter().map(|a| a.role).collect();
    assert_eq!(roles, [AudioRole::Mix, AudioRole::Game, AudioRole::Voice]);
    let RecorderEvent::Clock {
        capture_us: audio_flowing,
        ..
    } = c.request(RecorderCommand::GetClock)
    else {
        panic!("clock")
    };
    // The synthetic stream has a keyframe every 60 frames (1 s); the clip starts at the
    // keyframe before `clip_start`, which is then after audio started.
    let clip_start = audio_flowing + 1_200_000;
    let clip_end = clip_start + 2_000_000;

    // Live volume change: acknowledged without restarting video or audio.
    let mut louder = cfg.clone();
    louder.audio.game.volume = 0.5;
    let buffered_before = status.buffered_ms;
    assert!(matches!(
        c.request(RecorderCommand::Configure {
            config: louder.clone()
        }),
        RecorderEvent::Ack { .. }
    ));
    let RecorderEvent::Status { status, .. } = c.request(RecorderCommand::GetStatus) else {
        panic!("status")
    };
    assert_eq!(status.state, RecorderState::Buffering);
    assert!(status.buffered_ms >= buffered_before, "buffer kept");
    let restarted = c.unsolicited.iter().any(|e| {
        matches!(e, RecorderEvent::Status { request_id: None, status }
            if status.state != RecorderState::Buffering)
    });
    assert!(!restarted, "no restart: {:?}", c.unsolicited);

    // Save the clip once its range is in the past (the saver waits for late video/audio).
    loop {
        let RecorderEvent::Clock { capture_us, .. } = c.request(RecorderCommand::GetClock) else {
            panic!("clock")
        };
        if capture_us >= clip_end {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let out = dir.path().join("av.mp4");
    let (_, ev) = save(&mut c, clip_start, clip_end, &out);
    let RecorderEvent::ClipSaved {
        start_us,
        audio_tracks,
        ..
    } = ev
    else {
        panic!("expected ClipSaved, got {ev:?}")
    };
    let roles: Vec<AudioRole> = audio_tracks.iter().map(|t| t.role).collect();
    assert_eq!(roles, [AudioRole::Mix, AudioRole::Game, AudioRole::Voice]);
    // SEC-201: each track says what it carries; voice is not in the Mix (ADR-0013 default).
    let sources: Vec<Option<Vec<AudioRole>>> =
        audio_tracks.iter().map(|t| t.sources.clone()).collect();
    assert_eq!(
        sources,
        [
            Some(vec![AudioRole::Game]),
            Some(vec![AudioRole::Game]),
            Some(vec![AudioRole::Voice])
        ]
    );
    assert!(!audio_tracks[0].may_contain_private_audio());
    let probe = ffprobe(&out);
    let streams = probe["streams"].as_array().unwrap();
    assert_eq!(streams.len(), 4);
    let names: Vec<&str> = streams
        .iter()
        .map(|s| s["tags"]["handler_name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["Video", "Mix (Game)", "Game", "Voice"]);
    // Alignment from the file's own packet timestamps (not ffprobe's per-stream start +
    // duration, which double-counts an edit-list offset).
    let aac_frame = 1024.0 / 48_000.0;
    let tick = 1e-4; // ffprobe prints 6 decimals; one 48 kHz sample is 2.1e-5 s
    let video = packet_spans(&out, 0);
    let v_start = video.first().expect("video packets").0;
    let v_end = video.iter().map(|&(p, d)| p + d).fold(f64::MIN, f64::max);
    assert!(v_start.abs() < 1e-3, "video starts at {v_start}");
    assert!(v_end - v_start > 1.9, "video spans {v_start}..{v_end}");
    for (index, s) in streams.iter().enumerate().skip(1) {
        let name = &s["tags"]["handler_name"];
        assert_eq!(s["codec_name"], "aac");
        let aus = packet_spans(&out, index);
        for w in aus.windows(2) {
            let gap = w[1].0 - (w[0].0 + w[0].1);
            assert!(gap.abs() < tick, "{name}: gap of {gap} s at {}", w[1].0);
        }
        // The frame that covers the first video frame, with one pre-roll frame before it.
        let first = aus
            .iter()
            .position(|&(p, d)| p + d > v_start + tick)
            .expect("audio reaches the video");
        assert!(
            aus[first].0 <= v_start + tick,
            "{name}: audio starts at {} after video {v_start}",
            aus[first].0
        );
        assert!(first >= 1, "{name}: no AAC pre-roll frame");
        // The last frame starts before the video ends and reaches it: the audio ends within
        // one AAC frame after the video.
        let (last_pts, last_dur) = *aus.last().expect("audio packets");
        let a_end = last_pts + last_dur;
        assert!(
            last_pts < v_end && a_end >= v_end - tick && a_end - v_end < aac_frame + tick,
            "{name}: audio ends at {a_end}, video at {v_end}"
        );
    }
    let errs = decode_errors(&out);
    assert!(errs.trim().is_empty(), "{errs}");

    // Sample-accurate alignment: every click (a multiple of 250 ms on the capture clock)
    // decodes at (click time − first video frame time) in the file, ±1 ms.
    let rate = 48_000.0;
    for (track, name) in [(0usize, "Mix"), (1, "Game")] {
        let pcm = crate::testutil::decode_audio_mono(&out, track);
        let a_start = jf(&streams[1 + track]["start_time"]);
        let first = (start_us + 50_000).div_euclid(CLICK_PERIOD_US) + 1;
        let mut checked = 0;
        for k in first.. {
            let click_us = k * CLICK_PERIOD_US;
            let expected_s = (click_us - start_us) as f64 / 1e6;
            let centre = ((expected_s - a_start) * rate) as i64;
            if centre + 1_000 >= pcm.len() as i64 {
                break;
            }
            let lo = (centre - 480).max(0) as usize;
            let window = &pcm[lo..centre as usize + 480];
            let found_s = a_start + (lo + crate::testutil::peak_index(window)) as f64 / rate;
            assert!(
                (found_s - expected_s).abs() < 0.001,
                "{name}: click {k} at {found_s:.5} s, expected {expected_s:.5} s"
            );
            checked += 1;
        }
        assert!(checked >= 6, "{name}: only {checked} clicks checked");
    }
    // ADR-0013: the Voice tone is in its own track but not in the Mix.
    let mix = crate::testutil::decode_audio_mono(&out, 0);
    let voice = crate::testutil::decode_audio_mono(&out, 2);
    let quiet: Vec<f32> = mix
        .chunks(480)
        .filter(|c| c.iter().all(|v| v.abs() < 0.05))
        .flatten()
        .copied()
        .collect();
    assert!(
        quiet.len() > mix.len() / 2,
        "mix is mostly silence between clicks"
    );
    assert!(
        rms(&quiet) < 0.003,
        "mix carries voice: rms {}",
        rms(&quiet)
    );
    let r = rms(&voice[4_800..voice.len() - 4_800]);
    // 0.2 sine on both channels; the mono downmix sums L+R at −3 dB each → RMS 0.2.
    assert!((0.18..0.22).contains(&r), "voice tone rms {r}");

    // SEC-201: opt in to "voice in the mix" live (no restart). A clip spanning the switch
    // reports voice in its Mix (metadata and file), and the upload strip removes that Mix.
    let mut voice_in_mix = louder.clone();
    voice_in_mix.audio.include_voice_in_mix = true;
    let RecorderEvent::Clock {
        capture_us: toggled,
        ..
    } = c.request(RecorderCommand::GetClock)
    else {
        panic!("clock")
    };
    assert!(matches!(
        c.request(RecorderCommand::Configure {
            config: voice_in_mix
        }),
        RecorderEvent::Ack { .. }
    ));
    // A range from before the switch to 1.5 s after it (the saver waits for the audio).
    let (from, to) = (toggled - 500_000, toggled + 1_500_000);
    loop {
        let RecorderEvent::Clock { capture_us, .. } = c.request(RecorderCommand::GetClock) else {
            panic!("clock")
        };
        if capture_us >= to {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let out2 = dir.path().join("av-voice-in-mix.mp4");
    let (_, ev) = save(&mut c, from, to, &out2);
    let RecorderEvent::ClipSaved { audio_tracks, .. } = ev else {
        panic!("expected ClipSaved, got {ev:?}")
    };
    assert_eq!(
        audio_tracks[0].sources.as_deref(),
        Some(&[AudioRole::Game, AudioRole::Voice][..])
    );
    assert!(csl_contracts::clip::tracks_may_contain_private_audio(
        &audio_tracks[..1]
    ));
    let probe = ffprobe(&out2);
    let names: Vec<&str> = probe["streams"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["tags"]["handler_name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["Video", "Mix (Game + Voice)", "Game", "Voice"]);
    let probed = crate::mux::probe_audio_tracks(&out2).unwrap();
    assert!(probed[0].may_contain_private_audio() && !probed[1].may_contain_private_audio());
    let stripped = dir.path().join("upload.mp4");
    let info = crate::mux::remux_without_roles(
        &out2,
        &stripped,
        &[AudioRole::Voice, AudioRole::Microphone],
    )
    .unwrap();
    assert_eq!(info.audio_roles, [AudioRole::Game]);
    assert_eq!(info.dropped, [AudioRole::Mix, AudioRole::Voice]);
    assert!(
        info.audio_tracks
            .iter()
            .all(|t| !t.may_contain_private_audio())
    );

    // Unplug the Game endpoint: recoverable AudioDeviceLost, video keeps buffering.
    game_lost.store(true, Ordering::Release);
    let ev = c.wait_for("AudioDeviceLost", |e| {
        matches!(e, RecorderEvent::Error { error }
            if error.code == RecorderErrorCode::AudioDeviceLost)
    });
    let RecorderEvent::Error { error } = ev else {
        unreachable!()
    };
    assert!(error.recoverable, "{error:?}");
    std::thread::sleep(Duration::from_millis(1_300));
    let RecorderEvent::Status { status, .. } = c.request(RecorderCommand::GetStatus) else {
        panic!("status")
    };
    assert_eq!(status.state, RecorderState::Buffering);
    // Video continues (a rate, not a wall-clock threshold: CPU load lowers fps_actual).
    assert!(status.fps_actual > 0.0, "video continues: {status:?}");
    let game = status
        .audio
        .iter()
        .find(|a| a.role == AudioRole::Game)
        .unwrap();
    assert!(!game.connected, "{game:?}");

    assert!(matches!(
        c.request(RecorderCommand::StopBuffer),
        RecorderEvent::Ack { .. }
    ));
    let RecorderEvent::Status { status, .. } = c.request(RecorderCommand::GetStatus) else {
        panic!("status")
    };
    assert!(status.audio.is_empty(), "meters cleared when stopped");
    c.shutdown();
}

/// SEC-301 end to end (synthetic video, the real csl-audio pipeline): with the opt-in fallback,
/// a Game source on system loopback is reported in `RecorderStatus.game_audio_mode` (pushed
/// unsolicited too), its clip's Game and Mix tracks are declared and named as possibly
/// carrying voice, and the fail-closed strip leaves no audio.
#[test]
fn system_loopback_game_audio_is_reported_labelled_and_stripped() {
    use csl_contracts::recorder::GameAudioMode;
    require_ffmpeg!();
    let dir = tempfile::tempdir().unwrap();
    let mut c = Client::new(AvBackend {
        video: synthetic_backend(dir.path()),
        game_lost: Arc::new(AtomicBool::new(false)),
        game_route: Some(csl_audio::SourceRoute::SystemLoopback),
    });
    let mut cfg = config(60);
    // Privacy defaults (game only, separate tracks) plus the opt-in.
    cfg.audio = AudioSettings {
        allow_system_loopback_fallback: true,
        bitrate_kbps: 128,
        ..AudioSettings::default()
    };
    assert!(matches!(
        c.request(RecorderCommand::Configure { config: cfg }),
        RecorderEvent::Ack { .. }
    ));
    assert!(matches!(
        c.request(RecorderCommand::StartBuffer),
        RecorderEvent::Ack { .. }
    ));
    c.wait_state(RecorderState::Buffering);
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    loop {
        let RecorderEvent::Status { status, .. } = c.request(RecorderCommand::GetStatus) else {
            panic!("status")
        };
        if status.game_audio_mode == Some(GameAudioMode::SystemLoopback)
            && status.audio.len() == 2
            && status.audio.iter().all(|a| a.connected)
        {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "never reported: {status:?}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        c.unsolicited.iter().any(|e| matches!(
            e,
            RecorderEvent::Status { request_id: None, status }
                if status.game_audio_mode == Some(GameAudioMode::SystemLoopback)
        )),
        "mode change pushed: {:?}",
        c.unsolicited
    );
    let now = |c: &mut Client| match c.request(RecorderCommand::GetClock) {
        RecorderEvent::Clock { capture_us, .. } => capture_us,
        other => panic!("clock: {other:?}"),
    };
    let clip_start = now(&mut c) + 200_000;
    let clip_end = clip_start + 1_000_000;
    while now(&mut c) < clip_end + 300_000 {
        std::thread::sleep(Duration::from_millis(20));
    }
    let path = dir.path().join("fallback.mp4");
    let (_, done) = save(&mut c, clip_start, clip_end, &path);
    let RecorderEvent::ClipSaved { audio_tracks, .. } = done else {
        panic!("save failed: {done:?}")
    };
    let declared: Vec<(AudioRole, Option<Vec<AudioRole>>)> = audio_tracks
        .iter()
        .map(|t| (t.role, t.sources.clone()))
        .collect();
    let game_voice = Some(vec![AudioRole::Game, AudioRole::Voice]);
    assert_eq!(
        declared,
        [
            (AudioRole::Mix, game_voice.clone()),
            (AudioRole::Game, game_voice)
        ]
    );
    assert!(csl_contracts::clip::tracks_may_contain_private_audio(
        &audio_tracks
    ));
    let names: Vec<String> = crate::mux::probe_audio_tracks(&path)
        .unwrap()
        .into_iter()
        .map(|t| t.handler_name)
        .collect();
    assert_eq!(names, ["Mix (Game + Voice)", "Game (system loopback)"]);
    let out = dir.path().join("stripped.mp4");
    let info =
        crate::mux::remux_without_roles(&path, &out, &[AudioRole::Voice, AudioRole::Microphone])
            .unwrap();
    assert_eq!(info.dropped, [AudioRole::Mix, AudioRole::Game]);
    assert!(
        info.audio_tracks.is_empty(),
        "no audio left: refused upstream"
    );
    c.shutdown();
}

#[test]
fn waits_for_target_and_recovers() {
    require_ffmpeg!();
    let dir = tempfile::tempdir().unwrap();
    let backend = synthetic_backend(dir.path());
    let present = backend.target_switch();
    present.store(false, Ordering::Release);
    let mut c = Client::new(backend);
    let mut cfg = config(30);
    cfg.audio.game.enabled = false;
    cfg.audio.voice.enabled = false;
    cfg.audio.microphone.enabled = false;
    assert!(matches!(
        c.request(RecorderCommand::Configure { config: cfg }),
        RecorderEvent::Ack { .. }
    ));
    assert!(matches!(
        c.request(RecorderCommand::StartBuffer),
        RecorderEvent::Ack { .. }
    ));
    c.wait_state(RecorderState::WaitingForTarget);
    present.store(true, Ordering::Release);
    c.wait_state(RecorderState::Buffering);
    std::thread::sleep(Duration::from_millis(500));
    present.store(false, Ordering::Release);
    c.wait_state(RecorderState::WaitingForTarget);
    let RecorderEvent::Status { status, .. } = c.request(RecorderCommand::GetStatus) else {
        panic!()
    };
    assert_eq!(status.state, RecorderState::WaitingForTarget);
    assert!(status.buffered_ms > 0, "buffer survives target loss");
    c.shutdown();
}

/// SEC-206: with a clips root (`csl-recorder --clips-root`), `SaveClip` targets outside it are
/// refused before the buffer state is even looked at; targets inside pass the path check.
#[test]
fn clips_root_confines_save_clip_targets() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("clips");
    let policy = output::OutputPolicy::with_clips_root(&root.to_string_lossy()).unwrap();
    let (tx, rx) = mpsc::channel();
    let mut c = Client {
        handle: Some(spawn_engine_with(UnsupportedBackend, tx, policy).unwrap()),
        events: rx,
        unsolicited: Vec::new(),
        next_id: 1,
    };
    let mut save_to = |p: &Path| {
        c.request(RecorderCommand::SaveClip {
            request: SaveClipRequest {
                clip_id: ClipId::new(),
                start_us: 0,
                end_us: 1,
                output_path: p.to_string_lossy().into_owned(),
            },
        })
    };
    for outside in [
        dir.path().join("x.mp4"),
        dir.path().join("clips2").join("x.mp4"),
        root.join("..").join("x.mp4"),
    ] {
        assert_eq!(
            nack_code(&save_to(&outside)),
            RecorderErrorCode::InvalidRequest,
            "{}",
            outside.display()
        );
    }
    // Inside the root the path is accepted; the request then fails for the real reason.
    assert_eq!(
        nack_code(&save_to(&root.join("x.mp4"))),
        RecorderErrorCode::NotBuffering
    );
    c.shutdown();
}

#[test]
fn unsupported_backend_reports_encoder_unavailable() {
    let mut c = Client::new(UnsupportedBackend);
    assert!(matches!(
        c.request(RecorderCommand::Configure { config: config(60) }),
        RecorderEvent::Ack { .. }
    ));
    assert_eq!(
        nack_code(&c.request(RecorderCommand::StartBuffer)),
        RecorderErrorCode::EncoderUnavailable
    );
    let RecorderEvent::Status { status, .. } = c.request(RecorderCommand::GetStatus) else {
        panic!()
    };
    assert_eq!(status.state, RecorderState::Error);
    let tmp = tempfile::tempdir().unwrap();
    let ev = c.request(RecorderCommand::SaveClip {
        request: SaveClipRequest {
            clip_id: ClipId::new(),
            start_us: 0,
            end_us: 1,
            output_path: tmp.path().join("x.mp4").to_string_lossy().into_owned(),
        },
    });
    assert_eq!(nack_code(&ev), RecorderErrorCode::NotBuffering);
    let mut av1 = config(60);
    av1.video.codec = VideoCodec::Av1;
    assert_eq!(
        nack_code(&c.request(RecorderCommand::Configure { config: av1 })),
        RecorderErrorCode::EncoderUnavailable
    );
    // Dropping the client without Shutdown must not hang.
    drop(c);
}
