//! Spawns the real `csl-recorder` binary in `--stdio` mode and drives the protocol.
//! On non-Windows hosts the binary has no capture backend, so `StartBuffer` must be
//! refused with `EncoderUnavailable`.

use csl_capture::crash::{ExitKind, classify_exit};
use csl_capture::ipc::{FrameReader, write_frame};
use csl_contracts::recorder::{
    MAX_FRAME_BYTES, RecorderCommand, RecorderConfig, RecorderErrorCode, RecorderEvent,
    RecorderRequest, check_hello,
};
use std::io::Write;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

struct Recorder {
    child: Child,
    stdin: Option<ChildStdin>,
    reader: FrameReader<ChildStdout>,
    /// `$CSL_CRASH_DIR` of the child (never the user's real crash folder).
    crash_dir: tempfile::TempDir,
}

impl Recorder {
    fn spawn() -> Self {
        Self::spawn_with(&[])
    }

    fn spawn_with(extra: &[&str]) -> Self {
        let crash_dir = tempfile::tempdir().expect("tempdir");
        let mut child = Command::new(env!("CARGO_BIN_EXE_csl-recorder"))
            .arg("--stdio")
            .arg("--log-level")
            .arg("warn")
            .args(extra)
            .env("CSL_CRASH_DIR", crash_dir.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn csl-recorder");
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().expect("stdout");
        let mut r = Self {
            child,
            stdin,
            reader: FrameReader::new(stdout),
            crash_dir,
        };
        // Handshake exactly as the desktop supervisor does it (ADR-0011, C-12).
        let first = r.reader.read_event().expect("read hello").expect("hello");
        let (build, pid) = check_hello(&first).expect("valid hello");
        assert!(build.starts_with("csl-recorder/"), "{build}");
        assert_eq!(pid, r.child.id(), "hello carries the recorder pid");
        r
    }

    fn send(&mut self, id: u64, command: RecorderCommand) {
        let stdin = self.stdin.as_mut().expect("stdin open");
        write_frame(
            stdin,
            &RecorderRequest {
                request_id: id,
                command,
            },
        )
        .expect("write");
    }

    fn raw(&mut self, bytes: &[u8]) {
        let stdin = self.stdin.as_mut().expect("stdin open");
        stdin.write_all(bytes).expect("write");
        stdin.flush().expect("flush");
    }

    /// Next event that is not an unsolicited status update.
    fn next(&mut self) -> RecorderEvent {
        loop {
            match self.reader.read_event().expect("read event") {
                Some(RecorderEvent::Status {
                    request_id: None, ..
                }) => continue,
                Some(ev) => return ev,
                None => panic!("recorder closed stdout unexpectedly"),
            }
        }
    }

    fn wait_exit(&mut self) -> std::process::ExitStatus {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            if let Some(s) = self.child.try_wait().expect("try_wait") {
                return s;
            }
            assert!(Instant::now() < deadline, "recorder did not exit");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn frame(body: &[u8]) -> Vec<u8> {
    let mut v = (body.len() as u32).to_le_bytes().to_vec();
    v.extend_from_slice(body);
    v
}

#[test]
fn protocol_session_over_stdio() {
    let mut r = Recorder::spawn();

    r.send(1, RecorderCommand::Ping);
    assert_eq!(r.next(), RecorderEvent::Pong { request_id: 1 });

    r.send(2, RecorderCommand::GetClock);
    match r.next() {
        RecorderEvent::Clock {
            request_id: 2,
            capture_us,
            unix_ms,
        } => {
            assert!(capture_us > 0);
            assert!(unix_ms > 1_600_000_000_000);
        }
        other => panic!("unexpected {other:?}"),
    }

    r.send(
        3,
        RecorderCommand::Configure {
            config: RecorderConfig {
                video: Default::default(),
                audio: Default::default(),
                replay: Default::default(),
            },
        },
    );
    assert_eq!(r.next(), RecorderEvent::Ack { request_id: 3 });

    r.send(4, RecorderCommand::GetStatus);
    assert!(matches!(
        r.next(),
        RecorderEvent::Status {
            request_id: Some(4),
            ..
        }
    ));

    // A well-framed but invalid request is answered and the session continues.
    r.raw(&frame(br#"{"request_id": 5, "command": {"type": "nope"}}"#));
    match r.next() {
        RecorderEvent::Nack {
            request_id: 5,
            error,
        } => {
            assert_eq!(error.code, RecorderErrorCode::InvalidRequest)
        }
        other => panic!("unexpected {other:?}"),
    }

    if !cfg!(windows) {
        r.send(6, RecorderCommand::StartBuffer);
        match r.next() {
            RecorderEvent::Nack {
                request_id: 6,
                error,
            } => {
                assert_eq!(error.code, RecorderErrorCode::EncoderUnavailable)
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    r.send(7, RecorderCommand::Shutdown);
    assert_eq!(r.next(), RecorderEvent::Ack { request_id: 7 });
    let status = r.wait_exit();
    assert_eq!(classify_exit(status.code()), ExitKind::Clean);
    assert!(
        crash_files(&r).is_empty(),
        "no crash report on a clean exit"
    );
}

fn crash_files(r: &Recorder) -> Vec<std::path::PathBuf> {
    let Ok(rd) = std::fs::read_dir(r.crash_dir.path()) else {
        return Vec::new();
    };
    let mut v: Vec<_> = rd.map(|e| e.expect("dir entry").path()).collect();
    v.sort();
    v
}

/// F-13c: a panic in any thread writes a crash report (with the last status sent to the
/// desktop) and exits with the panic code, distinct from a clean shutdown.
#[cfg(feature = "dev-synthetic")]
#[test]
fn panic_writes_a_crash_report_and_exits_with_the_panic_code() {
    let mut r = Recorder::spawn_with(&["--dev-crash", "panic:1500"]);
    r.send(1, RecorderCommand::GetStatus);
    assert!(matches!(
        r.next(),
        RecorderEvent::Status {
            request_id: Some(1),
            ..
        }
    ));
    let status = r.wait_exit();
    assert_eq!(status.code(), Some(csl_capture::crash::exit_code::PANIC));
    assert_eq!(classify_exit(status.code()), ExitKind::Panic);
    let files = crash_files(&r);
    assert_eq!(files.len(), 1, "{files:?}");
    let name = files[0].file_name().unwrap().to_string_lossy().into_owned();
    assert!(
        name.starts_with("crash-") && name.ends_with(".json"),
        "{name}"
    );
    let report: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&files[0]).unwrap()).unwrap();
    assert_eq!(report["kind"], "panic");
    assert!(
        report["build"]
            .as_str()
            .unwrap()
            .starts_with("csl-recorder/")
    );
    assert!(!report["os"].as_str().unwrap().is_empty());
    assert_eq!(report["thread"], "csl-dev-crash");
    assert!(
        report["message"]
            .as_str()
            .unwrap()
            .contains("--dev-crash panic")
    );
    assert!(
        report["location"]
            .as_str()
            .unwrap()
            .contains("csl-recorder.rs")
    );
    assert!(!report["backtrace"].as_str().unwrap().is_empty());
    assert_eq!(report["pid"], r.child.id());
    assert!(report["last_status"]["state"].is_string(), "{report}");
}

/// F-13c on Windows: an unhandled native exception writes a minidump and the process exits
/// with the exception code.
#[cfg(all(windows, feature = "dev-synthetic"))]
#[test]
fn native_crash_writes_a_minidump() {
    let mut r = Recorder::spawn_with(&["--dev-crash", "native:500"]);
    let status = r.wait_exit();
    assert_eq!(
        classify_exit(status.code()),
        ExitKind::NativeCrash(0xC000_0005)
    );
    let files = crash_files(&r);
    let dump = files
        .iter()
        .find(|p| p.extension().is_some_and(|e| e == "dmp"))
        .unwrap_or_else(|| panic!("no minidump in {files:?}"));
    let bytes = std::fs::read(dump).unwrap();
    assert!(bytes.starts_with(b"MDMP"), "not a minidump");
    // Thread info + referenced memory, not full memory: well under 64 MiB.
    assert!(bytes.len() < 64 << 20, "{} bytes", bytes.len());
}

#[test]
fn oversized_frame_closes_the_session() {
    let mut r = Recorder::spawn();
    r.raw(&((MAX_FRAME_BYTES + 1) as u32).to_le_bytes());
    match r.next() {
        RecorderEvent::Error { error } => assert!(!error.recoverable),
        other => panic!("unexpected {other:?}"),
    }
    let status = r.wait_exit();
    assert_eq!(classify_exit(status.code()), ExitKind::Failure);
    assert!(crash_files(&r).is_empty());
}

#[test]
fn closing_stdin_stops_the_recorder() {
    let mut r = Recorder::spawn();
    r.send(1, RecorderCommand::Ping);
    assert_eq!(r.next(), RecorderEvent::Pong { request_id: 1 });
    r.stdin = None;
    assert_eq!(classify_exit(r.wait_exit().code()), ExitKind::Clean);
}

/// SEC-206: `--clips-root` confines `SaveClip` over the real binary; a clips root that is
/// itself unsafe is a usage error.
#[test]
fn clips_root_confines_save_clip() {
    use csl_contracts::ids::ClipId;
    use csl_contracts::recorder::SaveClipRequest;
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("clips");
    let root_arg = root.to_string_lossy().into_owned();
    let mut r = Recorder::spawn_with(&["--clips-root", &root_arg]);
    assert!(root.is_dir(), "the clips root is created");
    let mut save = |id: u64, path: &std::path::Path| {
        r.send(
            id,
            RecorderCommand::SaveClip {
                request: SaveClipRequest {
                    clip_id: ClipId::new(),
                    start_us: 0,
                    end_us: 1,
                    output_path: path.to_string_lossy().into_owned(),
                },
            },
        );
        match r.next() {
            RecorderEvent::Nack { request_id, error } if request_id == id => error.code,
            other => panic!("unexpected {other:?}"),
        }
    };
    assert_eq!(
        save(1, &dir.path().join("outside.mp4")),
        RecorderErrorCode::InvalidRequest
    );
    assert_eq!(
        save(2, &root.join("..").join("escape.mp4")),
        RecorderErrorCode::InvalidRequest
    );
    // Inside the root the path passes; the request then fails because nothing is buffering.
    assert_eq!(
        save(3, &root.join("ok.mp4")),
        RecorderErrorCode::NotBuffering
    );
    assert!(!dir.path().join("outside.mp4").exists());

    let out = Command::new(env!("CARGO_BIN_EXE_csl-recorder"))
        .args(["--stdio", "--clips-root", "relative/clips"])
        .env("CSL_CRASH_DIR", dir.path())
        .stdin(Stdio::null())
        .output()
        .expect("run");
    assert_eq!(classify_exit(out.status.code()), ExitKind::Usage);
    assert!(out.stdout.is_empty());
}

#[test]
fn bad_arguments_exit_with_usage_error() {
    let out = Command::new(env!("CARGO_BIN_EXE_csl-recorder"))
        .arg("--bogus")
        .output()
        .expect("run");
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(classify_exit(out.status.code()), ExitKind::Usage);
    assert!(out.stdout.is_empty());
}
