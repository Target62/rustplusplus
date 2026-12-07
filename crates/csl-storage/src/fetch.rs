//! Reusable object-reading helpers over presigned `GET` URLs: a bounded streaming SHA-256 and a
//! ranged `GET` of an object prefix (F-55; the same logic `services/api/src/store.rs` carried).
//!
//! Both helpers work with any presigned URL, so they are independent of [`crate::ObjectStore`]
//! (whose futures are not object safe). They never buffer a whole object: the hasher keeps one
//! network chunk at a time and the ranged read keeps at most `len` bytes.

use std::sync::LazyLock;
use std::time::Duration;

use sha2::{Digest, Sha256};

use crate::StorageError;

/// SHA-256 of an object as produced by [`StreamHasher`] / [`streaming_sha256`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ObjectDigest {
    pub sha256: [u8; 32],
    /// Bytes hashed (`max_bytes + 1` when the input was longer than allowed).
    pub bytes: u64,
}

impl ObjectDigest {
    /// Lowercase hex of [`Self::sha256`] (64 characters).
    pub fn sha256_hex(&self) -> String {
        hex_lower(&self.sha256)
    }

    /// Whether the input was longer than the hasher's `max_bytes`.
    pub fn exceeded(&self, max_bytes: u64) -> bool {
        self.bytes > max_bytes
    }
}

fn hex_lower(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push(char::from(DIGITS[usize::from(b >> 4)]));
        s.push(char::from(DIGITS[usize::from(b & 15)]));
    }
    s
}

/// Incremental SHA-256 that reads at most `max_bytes + 1` bytes of its input: a longer input is
/// reported as `bytes > max_bytes` (so the caller can compare with a declared size) without the
/// excess being hashed.
#[derive(Debug, Clone)]
pub struct StreamHasher {
    hasher: Sha256,
    bytes: u64,
    limit: u64,
}

impl StreamHasher {
    pub fn new(max_bytes: u64) -> Self {
        Self {
            hasher: Sha256::new(),
            bytes: 0,
            limit: max_bytes.saturating_add(1),
        }
    }

    /// Feed a chunk; only as many bytes as still fit under `max_bytes + 1` are hashed. Returns
    /// `true` while more input is wanted and `false` once the limit is reached (stop reading).
    pub fn update(&mut self, chunk: &[u8]) -> bool {
        let room = usize::try_from(self.limit - self.bytes).unwrap_or(usize::MAX);
        let take = &chunk[..chunk.len().min(room)];
        self.hasher.update(take);
        self.bytes += u64::try_from(take.len()).unwrap_or(u64::MAX);
        self.bytes < self.limit
    }

    /// Bytes hashed so far.
    pub fn bytes(&self) -> u64 {
        self.bytes
    }

    pub fn finish(self) -> ObjectDigest {
        ObjectDigest {
            sha256: self.hasher.finalize().into(),
            bytes: self.bytes,
        }
    }
}

fn user_agent() -> String {
    concat!("csl-storage/", env!("CARGO_PKG_VERSION")).to_owned()
}

/// Client for [`streaming_sha256`]: no total timeout (objects are multi-GB); a connection that
/// delivers no data for 60 s fails.
static STREAM_HTTP: LazyLock<Result<reqwest::Client, String>> = LazyLock::new(|| {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .read_timeout(Duration::from_secs(60))
        .redirect(reqwest::redirect::Policy::none())
        .user_agent(user_agent())
        .build()
        .map_err(|e| e.to_string())
});

/// Client for [`ranged_get`]: whole call bounded to 30 s.
static RANGE_HTTP: LazyLock<Result<reqwest::Client, String>> = LazyLock::new(|| {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(30))
        .redirect(reqwest::redirect::Policy::none())
        .user_agent(user_agent())
        .build()
        .map_err(|e| e.to_string())
});

fn transport(e: reqwest::Error) -> StorageError {
    StorageError::Transport(e.without_url().to_string())
}

/// `GET url`, hashing the body chunk by chunk (constant memory); stops after `max_bytes + 1`
/// bytes. `Ok(None)` on `404`; any other non-`200` status is `StorageError::Backend` with that
/// status (callers may disambiguate a `403` with a `HEAD`, as S3-compatible stores can answer
/// `403` for a missing key). There is no overall timeout: bound the call yourself.
pub async fn streaming_sha256(
    url: &str,
    max_bytes: u64,
) -> Result<Option<ObjectDigest>, StorageError> {
    streaming_sha256_with(url, max_bytes, &mut |_| {}).await
}

/// Like [`streaming_sha256`], but `on_chunk` also sees every body byte, exactly once and in
/// order, from the same single `GET` (SEC-305: the backend scans the container's first bytes
/// without a second request). `on_chunk` receives only bytes up to `max_bytes`: the one extra
/// sentinel byte that makes [`ObjectDigest::exceeded`] work is hashed but not passed on. It is
/// called synchronously between network reads, so keep it cheap; the `Send` bound lets the
/// future run on a multi-threaded runtime. A transport error mid-stream returns `Err`, after
/// `on_chunk` has seen the bytes received so far.
pub async fn streaming_sha256_with(
    url: &str,
    max_bytes: u64,
    on_chunk: &mut (dyn FnMut(&[u8]) + Send),
) -> Result<Option<ObjectDigest>, StorageError> {
    let http = STREAM_HTTP
        .as_ref()
        .map_err(|e| StorageError::Transport(e.clone()))?;
    let mut resp = http.get(url).send().await.map_err(transport)?;
    match resp.status().as_u16() {
        200 => {}
        404 => return Ok(None),
        s => {
            return Err(StorageError::Backend {
                status: Some(s),
                message: "GET failed".into(),
            });
        }
    }
    let mut hasher = StreamHasher::new(max_bytes);
    loop {
        let Some(chunk) = resp.chunk().await.map_err(transport)? else {
            break;
        };
        let before = hasher.bytes();
        let more = hasher.update(&chunk);
        // Tap only what was accepted and is within `max_bytes` (not the sentinel byte).
        let tap = max_bytes
            .saturating_sub(before)
            .min(hasher.bytes() - before);
        let tap = usize::try_from(tap).unwrap_or(chunk.len()).min(chunk.len());
        if tap > 0 {
            on_chunk(&chunk[..tap]);
        }
        if !more {
            break;
        }
    }
    Ok(Some(hasher.finish()))
}

/// `GET url` with `Range: bytes=0-{len-1}`; at most `len` bytes are buffered and the connection
/// is dropped after them even if the server ignored the range. `Ok(None)` on `404`, an empty
/// vector on `416` (empty object). `len == 0` returns an empty vector without a request.
pub async fn ranged_get(url: &str, len: u32) -> Result<Option<Vec<u8>>, StorageError> {
    if len == 0 {
        return Ok(Some(Vec::new()));
    }
    let http = RANGE_HTTP
        .as_ref()
        .map_err(|e| StorageError::Transport(e.clone()))?;
    let want = usize::try_from(len).unwrap_or(usize::MAX);
    let mut resp = http
        .get(url)
        .header(reqwest::header::RANGE, format!("bytes=0-{}", len - 1))
        .send()
        .await
        .map_err(transport)?;
    match resp.status().as_u16() {
        200 | 206 => {}
        404 => return Ok(None),
        416 => return Ok(Some(Vec::new())),
        s => {
            return Err(StorageError::Backend {
                status: Some(s),
                message: "ranged GET failed".into(),
            });
        }
    }
    let mut out = Vec::with_capacity(want.min(64 * 1024));
    while out.len() < want {
        match resp.chunk().await.map_err(transport)? {
            Some(c) => out.extend_from_slice(&c[..c.len().min(want - out.len())]),
            None => break,
        }
    }
    Ok(Some(out))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn sha_hex(data: &[u8]) -> String {
        hex_lower(&Sha256::digest(data))
    }

    #[test]
    fn hasher_matches_one_shot_and_chunking_is_irrelevant() {
        let data: Vec<u8> = (0..10_000u32).map(|i| (i % 251) as u8).collect();
        let mut h = StreamHasher::new(u64::MAX);
        for c in data.chunks(7) {
            assert!(h.update(c));
        }
        let d = h.finish();
        assert_eq!(d.bytes, 10_000);
        assert_eq!(d.sha256_hex(), sha_hex(&data));
        assert_eq!(d.sha256_hex().len(), 64);
    }

    #[test]
    fn hasher_reads_at_most_max_plus_one() {
        let mut h = StreamHasher::new(10);
        assert!(h.update(&[1; 4]));
        assert!(!h.update(&[1; 100])); // limit reached: stop reading
        let d = h.finish();
        assert_eq!(d.bytes, 11);
        assert!(d.exceeded(10));
        assert_eq!(d.sha256_hex(), sha_hex(&[1; 11]));
        // Exactly max_bytes is not "exceeded".
        let mut h = StreamHasher::new(4);
        assert!(h.update(&[9; 4]));
        let d = h.finish();
        assert!(!d.exceeded(4));
        assert_eq!(d.bytes, 4);
    }

    /// Tiny HTTP server: answers every connection with `reply(request_head)`.
    async fn serve(reply: impl Fn(&str) -> Vec<u8> + Send + Sync + 'static) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            loop {
                let Ok((mut s, _)) = listener.accept().await else {
                    return;
                };
                let mut buf = vec![0u8; 4096];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let head = String::from_utf8_lossy(&buf[..n]).into_owned();
                let _ = s.write_all(&reply(&head)).await;
                let _ = s.shutdown().await;
            }
        });
        format!("http://{addr}/obj")
    }

    fn response(status: &str, body: &[u8]) -> Vec<u8> {
        let mut r = format!(
            "HTTP/1.1 {status}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
            body.len()
        )
        .into_bytes();
        r.extend_from_slice(body);
        r
    }

    #[tokio::test]
    async fn streaming_sha256_over_http() {
        let body: Vec<u8> = (0..50_000u32).map(|i| (i % 253) as u8).collect();
        let b = body.clone();
        let url = serve(move |_| response("200 OK", &b)).await;
        let d = streaming_sha256(&url, 1 << 20).await.unwrap().unwrap();
        assert_eq!(d.bytes, 50_000);
        assert_eq!(d.sha256_hex(), sha_hex(&body));
        // Longer than allowed: reports max + 1 without reading on.
        let d = streaming_sha256(&url, 1000).await.unwrap().unwrap();
        assert_eq!(d.bytes, 1001);
        assert_eq!(d.sha256_hex(), sha_hex(&body[..1001]));
    }

    #[tokio::test]
    async fn streaming_sha256_status_mapping() {
        let url = serve(|_| response("404 Not Found", b"")).await;
        assert_eq!(streaming_sha256(&url, 10).await.unwrap(), None);
        let url = serve(|_| response("403 Forbidden", b"")).await;
        assert!(matches!(
            streaming_sha256(&url, 10).await,
            Err(StorageError::Backend {
                status: Some(403),
                ..
            })
        ));
    }

    #[tokio::test]
    async fn streaming_sha256_with_taps_every_byte_once_in_order() {
        let body: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
        let b = body.clone();
        let url = serve(move |_| response("200 OK", &b)).await;
        let mut seen = Vec::new();
        let d = streaming_sha256_with(&url, 1 << 20, &mut |c| seen.extend_from_slice(c))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(seen, body);
        assert_eq!(d.sha256_hex(), sha_hex(&body));
    }

    #[tokio::test]
    async fn streaming_sha256_with_sees_nothing_past_max_bytes() {
        let body: Vec<u8> = (0..50_000u32).map(|i| (i % 253) as u8).collect();
        let b = body.clone();
        let url = serve(move |_| response("200 OK", &b)).await;
        let mut seen = Vec::new();
        let d = streaming_sha256_with(&url, 1000, &mut |c| seen.extend_from_slice(c))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(seen, &body[..1000]);
        assert!(d.exceeded(1000));
        assert_eq!(d.sha256_hex(), sha_hex(&body[..1001]));
        // Exactly max_bytes long: everything is tapped, not exceeded.
        let mut seen = Vec::new();
        let d = streaming_sha256_with(&url, 50_000, &mut |c| seen.extend_from_slice(c))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(seen, body);
        assert!(!d.exceeded(50_000));
    }

    #[tokio::test]
    async fn streaming_sha256_with_404_and_error_paths_do_not_tap() {
        let mut calls = 0u32;
        let url = serve(|_| response("404 Not Found", b"")).await;
        assert_eq!(
            streaming_sha256_with(&url, 10, &mut |_| calls += 1)
                .await
                .unwrap(),
            None
        );
        let url = serve(|_| response("403 Forbidden", b"nope")).await;
        assert!(matches!(
            streaming_sha256_with(&url, 10, &mut |_| calls += 1).await,
            Err(StorageError::Backend {
                status: Some(403),
                ..
            })
        ));
        // Connection refused: transport error.
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        drop(l);
        assert!(matches!(
            streaming_sha256_with(&format!("http://{addr}/x"), 10, &mut |_| calls += 1).await,
            Err(StorageError::Transport(_))
        ));
        // Truncated body (content-length larger than sent): tapped bytes so far, then Err.
        let url = serve(|_| {
            let mut r =
                b"HTTP/1.1 200 OK\r\ncontent-length: 100\r\nconnection: close\r\n\r\n".to_vec();
            r.extend_from_slice(b"abc");
            r
        })
        .await;
        let mut seen = Vec::new();
        let r = streaming_sha256_with(&url, 1000, &mut |c| seen.extend_from_slice(c)).await;
        assert!(matches!(r, Err(StorageError::Transport(_))));
        assert!(seen.len() <= 3);
        assert_eq!(calls, 0);
    }

    /// The tapped future must be `Send` (axum/tokio tasks).
    #[test]
    fn streaming_sha256_with_future_is_send() {
        fn assert_send<T: Send>(_: &T) {}
        let mut f = |_: &[u8]| {};
        let fut = streaming_sha256_with("http://127.0.0.1:1/", 1, &mut f);
        assert_send(&fut);
    }

    #[tokio::test]
    async fn ranged_get_sends_range_and_caps_the_body() {
        let seen = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
        let s2 = seen.clone();
        // A server that ignores the range and returns 100 bytes.
        let url = serve(move |head| {
            *s2.lock().unwrap() = head.to_ascii_lowercase();
            response("200 OK", &[7u8; 100])
        })
        .await;
        let got = ranged_get(&url, 16).await.unwrap().unwrap();
        assert_eq!(got, vec![7u8; 16]);
        assert!(seen.lock().unwrap().contains("range: bytes=0-15"));
        // Shorter object than asked.
        let url = serve(|_| response("206 Partial Content", b"abc")).await;
        assert_eq!(ranged_get(&url, 16).await.unwrap().unwrap(), b"abc");
        assert_eq!(ranged_get(&url, 0).await.unwrap().unwrap(), b"");
    }

    #[tokio::test]
    async fn ranged_get_status_mapping() {
        let url = serve(|_| response("404 Not Found", b"")).await;
        assert_eq!(ranged_get(&url, 8).await.unwrap(), None);
        let url = serve(|_| response("416 Range Not Satisfiable", b"")).await;
        assert_eq!(ranged_get(&url, 8).await.unwrap(), Some(Vec::new()));
        let url = serve(|_| response("500 Internal Server Error", b"")).await;
        assert!(matches!(
            ranged_get(&url, 8).await,
            Err(StorageError::Backend {
                status: Some(500),
                ..
            })
        ));
    }
}
