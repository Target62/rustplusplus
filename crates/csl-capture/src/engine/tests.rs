//! Engine tests, including an end-to-end run with the synthetic backend (real libx264/AAC
//! packets replayed in real time) that saves a clip and validates it with ffprobe.

use super::*;
use crate::synthetic::{SyntheticAudio, SyntheticBackend, SyntheticVideo};
use crate::testutil::{decode_errors, ffprobe, jf, require_ffmpeg};
use csl_contracts::clip::AudioRole;
use csl_contracts::ids::ClipId;
use csl_contracts::settings::{AudioSettings, VideoSettings};
use std::process::Command;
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
    let ev = c.request(RecorderCommand::SaveClip {
        request: SaveClipRequest {
            clip_id: ClipId::new(),
            start_us: 0,
            end_us: 1,
            output_path: std::env::temp_dir()
                .join("x.mp4")
                .to_string_lossy()
                .into_owned(),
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
