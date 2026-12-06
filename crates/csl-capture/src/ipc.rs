//! Length-prefixed JSON framing for the desktop ↔ recorder protocol
//! (`csl_contracts::recorder`).
//!
//! A frame is a `u32` little-endian byte length followed by that many bytes of UTF-8 JSON.
//! Frames larger than [`MAX_FRAME_BYTES`] are rejected on both the write and the read side;
//! an oversized length prefix on read is reported **before** reading the body, and the
//! stream must then be closed because it can no longer be re-synchronised.

use csl_contracts::recorder::{MAX_FRAME_BYTES, RecorderEvent, RecorderRequest};
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::io::{self, Read, Write};

#[derive(Debug, thiserror::Error)]
pub enum IpcError {
    #[error("frame of {0} bytes exceeds the {MAX_FRAME_BYTES}-byte limit")]
    FrameTooLarge(usize),
    #[error("stream ended in the middle of a frame")]
    Truncated,
    /// The frame was read completely but is not a valid message. The stream is still in
    /// sync; the peer may continue.
    #[error("invalid message: {0}")]
    Decode(#[source] serde_json::Error),
    #[error("failed to encode message: {0}")]
    Encode(#[source] serde_json::Error),
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),
}

impl IpcError {
    /// Whether the connection can keep being used after this error.
    pub fn is_recoverable(&self) -> bool {
        matches!(self, IpcError::Decode(_))
    }
}

/// Serialize `msg` and write it as one frame (header and body in a single `write_all`).
pub fn write_frame<W: Write, T: Serialize>(w: &mut W, msg: &T) -> Result<(), IpcError> {
    let mut buf = Vec::with_capacity(256);
    buf.extend_from_slice(&[0; 4]);
    serde_json::to_writer(&mut buf, msg).map_err(IpcError::Encode)?;
    let len = buf.len() - 4;
    if len > MAX_FRAME_BYTES {
        return Err(IpcError::FrameTooLarge(len));
    }
    buf[..4].copy_from_slice(&(len as u32).to_le_bytes());
    w.write_all(&buf)?;
    w.flush()?;
    Ok(())
}

/// Reads frames from a byte stream, reusing one buffer.
#[derive(Debug)]
pub struct FrameReader<R> {
    inner: R,
    buf: Vec<u8>,
}

impl<R: Read> FrameReader<R> {
    pub fn new(inner: R) -> Self {
        Self {
            inner,
            buf: Vec::new(),
        }
    }

    pub fn into_inner(self) -> R {
        self.inner
    }

    /// Read one raw frame body. `Ok(None)` on a clean end of stream (before a header).
    pub fn read_raw(&mut self) -> Result<Option<&[u8]>, IpcError> {
        let mut header = [0u8; 4];
        let mut got = 0;
        while got < 4 {
            match self.inner.read(&mut header[got..]) {
                Ok(0) if got == 0 => return Ok(None),
                Ok(0) => return Err(IpcError::Truncated),
                Ok(n) => got += n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e.into()),
            }
        }
        let len = u32::from_le_bytes(header) as usize;
        if len > MAX_FRAME_BYTES {
            return Err(IpcError::FrameTooLarge(len));
        }
        self.buf.clear();
        self.buf.resize(len, 0);
        self.inner.read_exact(&mut self.buf).map_err(|e| {
            if e.kind() == io::ErrorKind::UnexpectedEof {
                IpcError::Truncated
            } else {
                IpcError::Io(e)
            }
        })?;
        Ok(Some(&self.buf))
    }

    /// Read and decode one message. `Ok(None)` on a clean end of stream.
    pub fn read<T: DeserializeOwned>(&mut self) -> Result<Option<T>, IpcError> {
        match self.read_raw()? {
            None => Ok(None),
            Some(body) => serde_json::from_slice(body)
                .map(Some)
                .map_err(IpcError::Decode),
        }
    }

    pub fn read_request(&mut self) -> Result<Option<RecorderRequest>, IpcError> {
        self.read()
    }

    pub fn read_event(&mut self) -> Result<Option<RecorderEvent>, IpcError> {
        self.read()
    }
}

/// Best-effort extraction of `request_id` from an undecodable request body, so the
/// recorder can still answer with a `Nack`.
pub fn salvage_request_id(body: &[u8]) -> Option<u64> {
    serde_json::from_slice::<serde_json::Value>(body)
        .ok()?
        .get("request_id")?
        .as_u64()
}

#[cfg(test)]
mod tests {
    use super::*;
    use csl_contracts::ids::ClipId;
    use csl_contracts::recorder::{RecorderCommand, RecorderConfig, SaveClipRequest};
    use std::io::Cursor;

    fn requests() -> Vec<RecorderRequest> {
        let cmds = vec![
            RecorderCommand::Ping,
            RecorderCommand::Configure {
                config: RecorderConfig {
                    video: Default::default(),
                    audio: Default::default(),
                    replay: Default::default(),
                },
            },
            RecorderCommand::StartBuffer,
            RecorderCommand::SaveClip {
                request: SaveClipRequest {
                    clip_id: ClipId::new(),
                    start_us: 1,
                    end_us: 2,
                    output_path: "C:\\clips\\a.mp4".into(),
                },
            },
            RecorderCommand::GetStatus,
            RecorderCommand::GetClock,
            RecorderCommand::StopBuffer,
            RecorderCommand::Shutdown,
        ];
        cmds.into_iter()
            .enumerate()
            .map(|(i, command)| RecorderRequest {
                request_id: i as u64 + 1,
                command,
            })
            .collect()
    }

    #[test]
    fn round_trip_all_commands() {
        let mut wire = Vec::new();
        let reqs = requests();
        for r in &reqs {
            write_frame(&mut wire, r).unwrap();
        }
        let mut rd = FrameReader::new(Cursor::new(wire));
        for r in &reqs {
            assert_eq!(&rd.read_request().unwrap().unwrap(), r);
        }
        assert!(rd.read_request().unwrap().is_none(), "clean EOF");
    }

    #[test]
    fn header_is_little_endian_length() {
        let mut wire = Vec::new();
        write_frame(&mut wire, &RecorderEvent::Pong { request_id: 7 }).unwrap();
        let len = u32::from_le_bytes(wire[..4].try_into().unwrap()) as usize;
        assert_eq!(len, wire.len() - 4);
        assert_eq!(&wire[4..], br#"{"type":"pong","request_id":7}"#);
    }

    #[test]
    fn every_truncation_is_detected() {
        let mut wire = Vec::new();
        write_frame(&mut wire, &requests()[1]).unwrap();
        for cut in 1..wire.len() {
            let mut rd = FrameReader::new(Cursor::new(&wire[..cut]));
            let err = rd.read_request().unwrap_err();
            assert!(matches!(err, IpcError::Truncated), "cut {cut}: {err}");
            assert!(!err.is_recoverable());
        }
    }

    #[test]
    fn oversized_frames_are_rejected_without_reading_body() {
        let mut wire = ((MAX_FRAME_BYTES + 1) as u32).to_le_bytes().to_vec();
        wire.extend_from_slice(b"{}");
        let mut rd = FrameReader::new(Cursor::new(wire));
        assert!(matches!(
            rd.read_raw(),
            Err(IpcError::FrameTooLarge(n)) if n == MAX_FRAME_BYTES + 1
        ));
        let mut rd = FrameReader::new(Cursor::new(u32::MAX.to_le_bytes().to_vec()));
        assert!(matches!(rd.read_raw(), Err(IpcError::FrameTooLarge(_))));
        // Exactly the limit is accepted (as a frame; the JSON is garbage).
        let mut wire = (MAX_FRAME_BYTES as u32).to_le_bytes().to_vec();
        wire.resize(4 + MAX_FRAME_BYTES, b' ');
        let mut rd = FrameReader::new(Cursor::new(wire));
        assert_eq!(rd.read_raw().unwrap().unwrap().len(), MAX_FRAME_BYTES);
        // Writing an oversized message fails before touching the stream.
        let mut out = Vec::new();
        let huge = RecorderEvent::Error {
            error: csl_contracts::recorder::RecorderError {
                code: csl_contracts::recorder::RecorderErrorCode::Internal,
                message: "x".repeat(MAX_FRAME_BYTES),
                recoverable: true,
            },
        };
        assert!(matches!(
            write_frame(&mut out, &huge),
            Err(IpcError::FrameTooLarge(_))
        ));
        assert!(out.is_empty());
    }

    #[test]
    fn garbage_body_is_recoverable() {
        let mut wire = Vec::new();
        for body in [
            &b"not json"[..],
            br#"{"request_id":5,"command":{"type":"nope"}}"#,
        ] {
            wire.extend_from_slice(&(body.len() as u32).to_le_bytes());
            wire.extend_from_slice(body);
        }
        let ping = requests().remove(0);
        write_frame(&mut wire, &ping).unwrap();
        let mut rd = FrameReader::new(Cursor::new(wire));
        let e = rd.read_request().unwrap_err();
        assert!(e.is_recoverable());
        let e = rd.read_request().unwrap_err();
        assert!(e.is_recoverable());
        assert_eq!(rd.read_request().unwrap().unwrap(), ping);
        assert_eq!(
            salvage_request_id(br#"{"request_id":5,"command":{"type":"nope"}}"#),
            Some(5)
        );
        assert_eq!(salvage_request_id(b"{"), None);
    }

    #[test]
    fn fuzz_random_streams_never_panic() {
        // Deterministic pseudo-random byte streams, including plausible headers.
        let mut state = 0x1234_5678_9abc_def0u64;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        for _ in 0..2_000 {
            let len = (next() % 64) as usize;
            let mut data: Vec<u8> = (0..len).map(|_| next() as u8).collect();
            if next() % 2 == 0 && data.len() >= 4 {
                let l = (next() % 70) as u32;
                data[..4].copy_from_slice(&l.to_le_bytes());
            }
            let mut rd = FrameReader::new(Cursor::new(data));
            for _ in 0..8 {
                match rd.read_request() {
                    Ok(None) => break,
                    Ok(Some(_)) => {}
                    Err(e) if e.is_recoverable() => {}
                    Err(_) => break,
                }
            }
        }
    }

    /// Reader that returns one byte per call and an interruption in between.
    struct Trickle {
        data: Vec<u8>,
        pos: usize,
        interrupt: bool,
    }
    impl Read for Trickle {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.interrupt = !self.interrupt;
            if self.interrupt {
                return Err(io::ErrorKind::Interrupted.into());
            }
            if self.pos >= self.data.len() || buf.is_empty() {
                return Ok(0);
            }
            buf[0] = self.data[self.pos];
            self.pos += 1;
            Ok(1)
        }
    }

    #[test]
    fn partial_reads_and_interrupts() {
        let mut wire = Vec::new();
        let reqs = requests();
        for r in &reqs {
            write_frame(&mut wire, r).unwrap();
        }
        let mut rd = FrameReader::new(Trickle {
            data: wire,
            pos: 0,
            interrupt: false,
        });
        for r in reqs {
            assert_eq!(rd.read_request().unwrap().unwrap(), r);
        }
        assert!(rd.read_request().unwrap().is_none());
    }
}
