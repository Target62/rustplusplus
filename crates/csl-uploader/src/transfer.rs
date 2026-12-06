//! File hashing and the single-part PUT to a presigned URL.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use bytes::Bytes;
use futures_util::stream;
use reqwest::header::{CONTENT_LENGTH, ETAG};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio_util::sync::CancellationToken;

use crate::error::UploadError;
use crate::limiter::BandwidthLimiter;

/// Streaming SHA-256 of a file in `chunk` sized reads. Cooperative (yields after each chunk,
/// optionally sleeps `pause`) so it does not compete with the game; checks `cancel` between chunks.
pub async fn sha256_file(
    path: &Path,
    chunk: usize,
    pause: Duration,
    cancel: &CancellationToken,
) -> Result<String, UploadError> {
    let io = |e: std::io::Error| UploadError::Io(format!("{}: {e}", path.display()));
    let mut file = tokio::fs::File::open(path).await.map_err(io)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; chunk.max(4096)];
    loop {
        if cancel.is_cancelled() {
            return Err(UploadError::Cancelled);
        }
        let n = file.read(&mut buf).await.map_err(io)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        if pause.is_zero() {
            tokio::task::yield_now().await;
        } else {
            tokio::time::sleep(pause).await;
        }
    }
    Ok(hex(&hasher.finalize()))
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        // INVARIANT: writing to a String cannot fail.
        let _ = write!(s, "{b:02x}");
    }
    s
}

/// How a single PUT attempt ended.
#[derive(Debug)]
pub enum PutOutcome {
    /// Stored; the ETag exactly as returned (quotes preserved).
    Stored { etag: String },
    /// The storage rejected the URL (403: expired or invalid signature). Ask for a new one.
    UrlRejected,
    /// The multipart upload is gone (404).
    SessionGone,
    /// Transient failure; retry the same URL.
    Retry(String),
    /// Permanent failure (other 4xx, local file problem).
    Fatal(String),
}

/// Everything needed to PUT one part.
pub struct PartRequest<'a> {
    pub http: &'a reqwest::Client,
    pub url: &'a str,
    pub file: &'a Path,
    pub offset: u64,
    pub len: u64,
    pub limiter: &'a BandwidthLimiter,
    pub chunk: usize,
    /// Bytes handed to the network so far, across parts (progress).
    pub sent: &'a Arc<AtomicU64>,
}

/// Upper bound for one attempt: generous for slow links and throttling, finite for stalls.
fn attempt_timeout(len: u64, limiter: &BandwidthLimiter) -> Duration {
    let floor_rate = match limiter.rate_bytes_per_sec() {
        0 => 25_000, // assume at least ~200 kbit/s when unlimited
        r => r.clamp(1, 25_000),
    };
    Duration::from_secs(60) + Duration::from_secs(len / floor_rate * 2)
}

/// PUT bytes `[offset, offset+len)` of `file` to `url`, paced by the limiter.
pub async fn put_part(req: PartRequest<'_>) -> PutOutcome {
    let attempt_bytes = Arc::new(AtomicU64::new(0));
    let file_failed = Arc::new(AtomicBool::new(false));

    let mut file = match tokio::fs::File::open(req.file).await {
        Ok(f) => f,
        Err(e) => return PutOutcome::Fatal(format!("cannot open {}: {e}", req.file.display())),
    };
    if let Err(e) = file.seek(std::io::SeekFrom::Start(req.offset)).await {
        return PutOutcome::Fatal(format!("seek failed: {e}"));
    }

    struct St {
        file: tokio::fs::File,
        remaining: u64,
        limiter: BandwidthLimiter,
        chunk: u64,
        sent: Arc<AtomicU64>,
        attempt: Arc<AtomicU64>,
        failed: Arc<AtomicBool>,
    }
    let st = St {
        file,
        remaining: req.len,
        limiter: req.limiter.clone(),
        chunk: req.chunk.max(1024) as u64,
        sent: Arc::clone(req.sent),
        attempt: Arc::clone(&attempt_bytes),
        failed: Arc::clone(&file_failed),
    };
    let body_stream = stream::unfold(st, |mut st| async move {
        if st.remaining == 0 {
            return None;
        }
        let n = st.remaining.min(st.chunk) as usize;
        st.limiter.acquire(n).await;
        let mut buf = vec![0u8; n];
        if let Err(e) = st.file.read_exact(&mut buf).await {
            st.failed.store(true, Ordering::Relaxed);
            st.remaining = 0;
            return Some((Err(e), st));
        }
        st.remaining -= n as u64;
        st.sent.fetch_add(n as u64, Ordering::Relaxed);
        st.attempt.fetch_add(n as u64, Ordering::Relaxed);
        Some((Ok::<Bytes, std::io::Error>(Bytes::from(buf)), st))
    });

    let timeout = attempt_timeout(req.len, req.limiter);
    let request = req
        .http
        .put(req.url)
        .header(CONTENT_LENGTH, req.len)
        .body(reqwest::Body::wrap_stream(body_stream))
        .send();

    let result = tokio::time::timeout(timeout, request).await;
    let outcome = match result {
        Err(_) => PutOutcome::Retry("part upload timed out".into()),
        Ok(Err(e)) => {
            if file_failed.load(Ordering::Relaxed) {
                PutOutcome::Fatal(format!(
                    "reading {} failed (file changed or removed?)",
                    req.file.display()
                ))
            } else {
                PutOutcome::Retry(format!("network error: {}", e.without_url()))
            }
        }
        Ok(Ok(resp)) => {
            let status = resp.status();
            if status.is_success() {
                match resp.headers().get(ETAG).and_then(|v| v.to_str().ok()) {
                    Some(etag) if !etag.is_empty() => PutOutcome::Stored {
                        etag: etag.to_owned(),
                    },
                    _ => PutOutcome::Retry("storage response without ETag".into()),
                }
            } else {
                match status.as_u16() {
                    403 => PutOutcome::UrlRejected,
                    404 => PutOutcome::SessionGone,
                    408 | 425 | 429 | 500..=599 => PutOutcome::Retry(format!("HTTP {status}")),
                    s => PutOutcome::Fatal(format!("storage rejected the part with HTTP {s}")),
                }
            }
        }
    };
    if !matches!(outcome, PutOutcome::Stored { .. }) {
        // Roll back this attempt's contribution to the progress counter.
        req.sent
            .fetch_sub(attempt_bytes.load(Ordering::Relaxed), Ordering::Relaxed);
    }
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn hashes_like_sha256() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("f.bin");
        let data: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();
        std::fs::write(&p, &data).unwrap();
        let got = sha256_file(&p, 64 * 1024, Duration::ZERO, &CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(got, hex(&Sha256::digest(&data)));
        // known vector for empty input
        let e = dir.path().join("empty");
        std::fs::write(&e, b"").unwrap();
        assert_eq!(
            sha256_file(&e, 4096, Duration::ZERO, &CancellationToken::new())
                .await
                .unwrap(),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }

    #[tokio::test]
    async fn hashing_can_be_cancelled() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("f.bin");
        std::fs::write(&p, vec![1u8; 100_000]).unwrap();
        let t = CancellationToken::new();
        t.cancel();
        assert!(matches!(
            sha256_file(&p, 4096, Duration::ZERO, &t).await,
            Err(UploadError::Cancelled)
        ));
    }
}
