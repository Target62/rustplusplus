//! Spawns the real `csl-recorder` binary in `--stdio` mode and drives the protocol.
//! On non-Windows hosts the binary has no capture backend, so `StartBuffer` must be
//! refused with `EncoderUnavailable`.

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
}

impl Recorder {
    fn spawn() -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_csl-recorder"))
            .arg("--stdio")
            .arg("--log-level")
            .arg("warn")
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
    assert!(r.wait_exit().success());
}

#[test]
fn oversized_frame_closes_the_session() {
    let mut r = Recorder::spawn();
    r.raw(&((MAX_FRAME_BYTES + 1) as u32).to_le_bytes());
    match r.next() {
        RecorderEvent::Error { error } => assert!(!error.recoverable),
        other => panic!("unexpected {other:?}"),
    }
    assert!(!r.wait_exit().success());
}

#[test]
fn closing_stdin_stops_the_recorder() {
    let mut r = Recorder::spawn();
    r.send(1, RecorderCommand::Ping);
    assert_eq!(r.next(), RecorderEvent::Pong { request_id: 1 });
    r.stdin = None;
    assert!(r.wait_exit().success());
}

#[test]
fn bad_arguments_exit_with_usage_error() {
    let out = Command::new(env!("CARGO_BIN_EXE_csl-recorder"))
        .arg("--bogus")
        .output()
        .expect("run");
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty());
}
