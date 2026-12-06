//! Async client side of the recorder framing (`csl_contracts::recorder` module docs):
//! u32 little-endian length + UTF-8 JSON, at most [`MAX_FRAME_BYTES`] per frame.

use csl_contracts::recorder::{MAX_FRAME_BYTES, RecorderEvent, RecorderRequest};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

#[derive(Debug, thiserror::Error)]
pub enum FrameError {
    #[error("recorder pipe I/O: {0}")]
    Io(#[from] std::io::Error),
    #[error("recorder frame of {0} bytes exceeds the 1 MiB limit")]
    TooLarge(usize),
    #[error("recorder sent an undecodable frame: {0}")]
    Decode(#[from] serde_json::Error),
}

/// Read one event; `Ok(None)` on a clean EOF at a frame boundary (recorder exited).
pub async fn read_event<R: AsyncRead + Unpin>(
    r: &mut R,
) -> Result<Option<RecorderEvent>, FrameError> {
    let mut len = [0u8; 4];
    match r.read_exact(&mut len).await {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e.into()),
    }
    let n = u32::from_le_bytes(len) as usize;
    if n > MAX_FRAME_BYTES {
        return Err(FrameError::TooLarge(n));
    }
    let mut body = vec![0u8; n];
    r.read_exact(&mut body).await?;
    Ok(Some(serde_json::from_slice(&body)?))
}

pub async fn write_request<W: AsyncWrite + Unpin>(
    w: &mut W,
    req: &RecorderRequest,
) -> Result<(), FrameError> {
    let body = serde_json::to_vec(req)?;
    if body.len() > MAX_FRAME_BYTES {
        return Err(FrameError::TooLarge(body.len()));
    }
    let mut frame = Vec::with_capacity(body.len() + 4);
    frame.extend_from_slice(&(body.len() as u32).to_le_bytes());
    frame.extend_from_slice(&body);
    w.write_all(&frame).await?;
    w.flush().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use csl_contracts::recorder::RecorderCommand;

    #[tokio::test]
    async fn round_trip_and_limits() {
        let (mut a, mut b) = tokio::io::duplex(4096);
        write_request(
            &mut a,
            &RecorderRequest {
                request_id: 7,
                command: RecorderCommand::Ping,
            },
        )
        .await
        .unwrap();
        // The request frame is valid JSON with the documented shape.
        let mut len = [0u8; 4];
        b.read_exact(&mut len).await.unwrap();
        let mut body = vec![0u8; u32::from_le_bytes(len) as usize];
        b.read_exact(&mut body).await.unwrap();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&body).unwrap(),
            serde_json::json!({"request_id": 7, "command": {"type": "ping"}})
        );

        // Event in the other direction.
        let ev = br#"{"type":"pong","request_id":7}"#;
        let mut frame = (ev.len() as u32).to_le_bytes().to_vec();
        frame.extend_from_slice(ev);
        b.write_all(&frame).await.unwrap();
        assert_eq!(
            read_event(&mut a).await.unwrap(),
            Some(RecorderEvent::Pong { request_id: 7 })
        );

        // Oversized length prefix is refused without allocating.
        b.write_all(&((MAX_FRAME_BYTES + 1) as u32).to_le_bytes())
            .await
            .unwrap();
        assert!(matches!(
            read_event(&mut a).await,
            Err(FrameError::TooLarge(_))
        ));
        drop(b);
        assert!(read_event(&mut a).await.unwrap().is_none());
    }
}
