//! The recorder protocol server: connects a byte transport (named pipe or stdio) to an
//! [`engine`](crate::engine) instance.
//!
//! * The first frame written on every connection is `RecorderEvent::Hello` (IPC protocol
//!   version, build, pid); the desktop refuses a recorder with a different protocol
//!   (ADR-0011, C-12).
//! * One reader loop (the calling thread) decodes requests and forwards them to the engine.
//! * One writer thread serialises every event (responses and unsolicited) as frames.
//! * A frame that is complete but not a valid request is answered with a `Nack`
//!   (`InvalidRequest`) when its `request_id` can be salvaged, otherwise with an `Error`
//!   event; the connection stays usable.
//! * An oversized length prefix or a truncated frame cannot be re-synchronised: an `Error`
//!   event is sent and the session ends.
//! * End of stream (supervisor gone) stops the pipeline; `Shutdown` stops it gracefully.

use crate::engine::output::OutputPolicy;
use crate::engine::{MediaBackend, spawn_engine_with};
use crate::ipc::{FrameReader, IpcError, salvage_request_id, write_frame};
use csl_contracts::recorder::{
    IPC_PROTOCOL_VERSION, RecorderCommand, RecorderError, RecorderErrorCode, RecorderEvent,
    RecorderRequest,
};
use std::io::{Read, Write};
use std::sync::mpsc;

/// Build identifier sent in `Hello`.
pub const BUILD: &str = concat!("csl-recorder/", env!("CARGO_PKG_VERSION"));

/// The handshake frame this recorder sends first on every connection.
pub fn hello() -> RecorderEvent {
    RecorderEvent::Hello {
        protocol: IPC_PROTOCOL_VERSION,
        build: BUILD.to_owned(),
        pid: std::process::id(),
    }
}

/// Why [`serve`] returned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServeEnd {
    /// A `Shutdown` request was processed.
    Shutdown,
    /// The peer closed the stream.
    PeerClosed,
    /// The stream became unusable (oversized/truncated frame or I/O error).
    ProtocolError(String),
    /// The engine thread could not be started.
    StartFailed(String),
}

fn invalid(message: String) -> RecorderError {
    RecorderError {
        code: RecorderErrorCode::InvalidRequest,
        message,
        recoverable: true,
    }
}

/// Serve the recorder protocol on `reader`/`writer` until shutdown or disconnect, with the
/// default output policy (no clips root).
pub fn serve<B, R, W>(backend: B, reader: R, writer: W) -> ServeEnd
where
    B: MediaBackend,
    R: Read,
    W: Write + Send + 'static,
{
    serve_with(backend, reader, writer, OutputPolicy::without_root())
}

/// [`serve`] with an explicit `SaveClip` output policy (`--clips-root`, SEC-206).
pub fn serve_with<B, R, W>(backend: B, reader: R, mut writer: W, output: OutputPolicy) -> ServeEnd
where
    B: MediaBackend,
    R: Read,
    W: Write + Send + 'static,
{
    let (events_tx, events_rx) = mpsc::channel::<RecorderEvent>();
    // Queued before the engine exists, so it is always the first frame on the wire.
    let _ = events_tx.send(hello());
    let writer_thread = std::thread::Builder::new()
        .name("csl-ipc-writer".into())
        .spawn(move || {
            let mut broken = false;
            // Keeps receiving after a write failure so the engine's sends never fail.
            for ev in events_rx {
                if broken {
                    continue;
                }
                if let RecorderEvent::Status { status, .. } = &ev {
                    crate::crash::record_status(status);
                }
                if let Err(e) = write_frame(&mut writer, &ev) {
                    tracing::warn!(error = %e, "event write failed; dropping further events");
                    broken = true;
                }
            }
        });
    let writer_thread = match writer_thread {
        Ok(t) => t,
        Err(e) => return ServeEnd::StartFailed(format!("writer thread: {e}")),
    };
    let engine = match spawn_engine_with(backend, events_tx.clone(), output) {
        Ok(h) => h,
        Err(e) => {
            drop(events_tx);
            let _ = writer_thread.join();
            return ServeEnd::StartFailed(format!("engine thread: {e}"));
        }
    };

    let mut frames = FrameReader::new(reader);
    let end = loop {
        let body = match frames.read_raw() {
            Ok(Some(body)) => body,
            Ok(None) => break ServeEnd::PeerClosed,
            Err(e) => {
                let fatal = !matches!(e, IpcError::Io(_));
                if fatal {
                    let _ = events_tx.send(RecorderEvent::Error {
                        error: RecorderError {
                            code: RecorderErrorCode::InvalidRequest,
                            message: format!("protocol error, closing: {e}"),
                            recoverable: false,
                        },
                    });
                }
                break ServeEnd::ProtocolError(e.to_string());
            }
        };
        let request: RecorderRequest = match serde_json::from_slice(body) {
            Ok(r) => r,
            Err(e) => {
                let error = invalid(format!("invalid request: {e}"));
                let ev = match salvage_request_id(body) {
                    Some(request_id) => RecorderEvent::Nack { request_id, error },
                    None => RecorderEvent::Error { error },
                };
                let _ = events_tx.send(ev);
                continue;
            }
        };
        let shutdown = matches!(request.command, RecorderCommand::Shutdown);
        if !engine.send(request) {
            break ServeEnd::ProtocolError("engine exited".into());
        }
        if shutdown {
            break ServeEnd::Shutdown;
        }
    };
    drop(events_tx);
    if end == ServeEnd::Shutdown {
        // The engine acknowledges, stops the pipeline and exits by itself.
        engine.join();
    } else {
        // Dropping the handle terminates the pipeline and joins the engine thread.
        drop(engine);
    }
    let _ = writer_thread.join();
    end
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::UnsupportedBackend;
    use std::io::Cursor;
    use std::sync::{Arc, Mutex};

    #[derive(Clone, Default)]
    struct SharedBuf(Arc<Mutex<Vec<u8>>>);
    impl Write for SharedBuf {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0
                .lock()
                .map_err(|_| std::io::Error::other("poisoned"))?
                .extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn frame(body: &[u8]) -> Vec<u8> {
        let mut v = (body.len() as u32).to_le_bytes().to_vec();
        v.extend_from_slice(body);
        v
    }

    fn events(buf: &SharedBuf) -> Vec<RecorderEvent> {
        let data = buf.0.lock().unwrap().clone();
        let mut r = FrameReader::new(Cursor::new(data));
        let mut out = Vec::new();
        while let Some(ev) = r.read_event().unwrap() {
            out.push(ev);
        }
        out
    }

    fn req(id: u64, command: RecorderCommand) -> Vec<u8> {
        let mut v = Vec::new();
        write_frame(
            &mut v,
            &RecorderRequest {
                request_id: id,
                command,
            },
        )
        .unwrap();
        v
    }

    #[test]
    fn ping_garbage_and_shutdown() {
        let mut input = req(1, RecorderCommand::Ping);
        input.extend(frame(br#"{"request_id": 7, "command": {"type": "bogus"}}"#));
        input.extend(frame(b"not json"));
        input.extend(req(
            8,
            RecorderCommand::Configure {
                config: csl_contracts::recorder::RecorderConfig {
                    video: Default::default(),
                    audio: Default::default(),
                    replay: Default::default(),
                },
            },
        ));
        input.extend(req(2, RecorderCommand::StartBuffer));
        input.extend(req(3, RecorderCommand::Shutdown));
        input.extend(req(4, RecorderCommand::Ping)); // never read
        let out = SharedBuf::default();
        let end = serve(UnsupportedBackend, Cursor::new(input), out.clone());
        assert_eq!(end, ServeEnd::Shutdown);
        let ev = events(&out);
        assert!(
            ev.contains(&RecorderEvent::Pong { request_id: 1 }),
            "{ev:?}"
        );
        assert!(ev.iter().any(|e| matches!(e,
            RecorderEvent::Nack { request_id: 7, error } if error.code == RecorderErrorCode::InvalidRequest)));
        assert!(
            ev.iter()
                .any(|e| matches!(e, RecorderEvent::Error { error } if error.recoverable))
        );
        assert!(ev.iter().any(|e| matches!(e,
            RecorderEvent::Nack { request_id: 2, error } if error.code == RecorderErrorCode::EncoderUnavailable)));
        assert!(ev.contains(&RecorderEvent::Ack { request_id: 3 }), "{ev:?}");
        assert!(
            !ev.iter()
                .any(|e| matches!(e, RecorderEvent::Pong { request_id: 4 }))
        );
    }

    #[test]
    fn hello_is_the_first_frame_and_passes_the_desktop_check() {
        // Even with no input at all (peer connects and immediately hangs up).
        let out = SharedBuf::default();
        let end = serve(UnsupportedBackend, Cursor::new(Vec::new()), out.clone());
        assert_eq!(end, ServeEnd::PeerClosed);
        let ev = events(&out);
        assert_eq!(ev.len(), 1, "{ev:?}");
        let (build, pid) = csl_contracts::recorder::check_hello(&ev[0]).unwrap();
        assert_eq!(build, BUILD);
        assert_eq!(pid, std::process::id());

        // And before any response to the first request.
        let out = SharedBuf::default();
        let mut input = req(9, RecorderCommand::GetClock);
        input.extend(req(10, RecorderCommand::Shutdown));
        serve(UnsupportedBackend, Cursor::new(input), out.clone());
        let ev = events(&out);
        assert!(matches!(
            ev[0],
            RecorderEvent::Hello {
                protocol: IPC_PROTOCOL_VERSION,
                ..
            }
        ));
        assert!(
            !ev[1..]
                .iter()
                .any(|e| matches!(e, RecorderEvent::Hello { .. }))
        );
    }

    #[test]
    fn eof_and_oversized_frames_end_the_session() {
        let out = SharedBuf::default();
        let end = serve(
            UnsupportedBackend,
            Cursor::new(req(1, RecorderCommand::Ping)),
            out.clone(),
        );
        assert_eq!(end, ServeEnd::PeerClosed);
        assert_eq!(
            events(&out),
            vec![hello(), RecorderEvent::Pong { request_id: 1 }]
        );

        let out = SharedBuf::default();
        let input = ((csl_contracts::recorder::MAX_FRAME_BYTES + 1) as u32).to_le_bytes();
        let end = serve(UnsupportedBackend, Cursor::new(input.to_vec()), out.clone());
        assert!(matches!(end, ServeEnd::ProtocolError(_)));
        assert!(
            matches!(&events(&out)[..], [RecorderEvent::Hello { .. }, RecorderEvent::Error { error }] if !error.recoverable)
        );

        let out = SharedBuf::default();
        let mut input = req(1, RecorderCommand::Ping);
        input.extend_from_slice(&[10, 0, 0, 0, b'{']);
        let end = serve(UnsupportedBackend, Cursor::new(input), out.clone());
        assert!(matches!(end, ServeEnd::ProtocolError(_)));
    }
}
