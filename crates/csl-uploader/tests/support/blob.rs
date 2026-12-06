//! TEST-ONLY raw HTTP/1.1 server standing in for R2's part PUT endpoint, with failure injection.
//!
//! Hand-rolled on a TCP listener so tests can drop the connection in the middle of a body,
//! return arbitrary statuses, and measure when bytes arrive.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use csl_storage::InMemoryStore;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Accept the part.
    Ok,
    /// Read `after_bytes` of the body, then close the connection without answering.
    Drop { after_bytes: usize },
    /// Read the whole body, then answer with this status.
    Status(u16),
}

#[derive(Debug, Clone)]
pub struct PutInfo {
    pub part: u32,
    /// 1-based count of PUT attempts for this part so far (including this one).
    pub attempt: u32,
    pub content_length: usize,
}

type Policy = Arc<dyn Fn(&PutInfo) -> Action + Send + Sync>;

#[derive(Default)]
pub struct Stats {
    /// PUT attempts started per part.
    pub attempts: HashMap<u32, u32>,
    /// Successfully stored PUTs per part.
    pub stored: HashMap<u32, u32>,
    pub body_bytes: u64,
    pub first_byte: Option<Instant>,
    pub last_byte: Option<Instant>,
    pub saw_chunked: bool,
}

pub struct BlobServer {
    pub base_url: String,
    stats: Arc<Mutex<Stats>>,
    policy: Arc<Mutex<Policy>>,
}

impl BlobServer {
    /// Bind a listener; returns it with the base URL the store must be created with
    /// (`{base_url}/{key}?...` are the presigned URLs).
    pub async fn bind() -> (TcpListener, String) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}/blob", listener.local_addr().unwrap());
        (listener, base_url)
    }

    /// Serve PUTs on `listener`; bodies go to `store`.
    pub fn start(listener: TcpListener, store: Arc<InMemoryStore>, base_url: String) -> Self {
        let origin = base_url.trim_end_matches("/blob").to_owned();
        let stats = Arc::new(Mutex::new(Stats::default()));
        let policy: Arc<Mutex<Policy>> = Arc::new(Mutex::new(Arc::new(|_| Action::Ok)));
        let (st, po, origin2) = (stats.clone(), policy.clone(), origin.clone());
        tokio::spawn(async move {
            loop {
                let Ok((sock, _)) = listener.accept().await else {
                    return;
                };
                tokio::spawn(handle(
                    sock,
                    store.clone(),
                    st.clone(),
                    po.clone(),
                    origin2.clone(),
                ));
            }
        });
        Self {
            base_url,
            stats,
            policy,
        }
    }

    pub fn set_policy(&self, f: impl Fn(&PutInfo) -> Action + Send + Sync + 'static) {
        *self.policy.lock().unwrap() = Arc::new(f);
    }

    pub fn stats<R>(&self, f: impl FnOnce(&Stats) -> R) -> R {
        f(&self.stats.lock().unwrap())
    }

    pub fn attempts(&self, part: u32) -> u32 {
        self.stats(|s| s.attempts.get(&part).copied().unwrap_or(0))
    }

    pub fn stored(&self, part: u32) -> u32 {
        self.stats(|s| s.stored.get(&part).copied().unwrap_or(0))
    }
}

async fn handle(
    mut sock: TcpStream,
    store: Arc<InMemoryStore>,
    stats: Arc<Mutex<Stats>>,
    policy: Arc<Mutex<Policy>>,
    origin: String,
) {
    let mut buf = Vec::new();
    let mut tmp = vec![0u8; 16 * 1024];
    let header_end = loop {
        let Ok(n) = sock.read(&mut tmp).await else {
            return;
        };
        if n == 0 {
            return;
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break p + 4;
        }
    };
    let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
    let mut lines = head.lines();
    let request_line = lines.next().unwrap_or_default();
    let mut parts = request_line.split_whitespace();
    let (method, target) = (
        parts.next().unwrap_or_default().to_owned(),
        parts.next().unwrap_or_default().to_owned(),
    );
    let mut content_length: Option<usize> = None;
    let mut chunked = false;
    for l in lines {
        let l = l.to_ascii_lowercase();
        if let Some(v) = l.strip_prefix("content-length:") {
            content_length = v.trim().parse().ok();
        }
        if l.starts_with("transfer-encoding:") && l.contains("chunked") {
            chunked = true;
        }
    }
    if chunked {
        stats.lock().unwrap().saw_chunked = true;
    }
    let respond = |status: u16, extra: &str| {
        format!("HTTP/1.1 {status} X\r\n{extra}Content-Length: 0\r\nConnection: close\r\n\r\n")
    };
    let (Some(len), "PUT") = (content_length, method.as_str()) else {
        let _ = sock.write_all(respond(411, "").as_bytes()).await;
        return;
    };

    let url = format!("{origin}{target}");
    let part: u32 = target
        .split(['?', '&'])
        .find_map(|kv| kv.strip_prefix("partNumber="))
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let attempt = {
        let mut s = stats.lock().unwrap();
        let a = s.attempts.entry(part).or_insert(0);
        *a += 1;
        *a
    };
    let action = {
        let p = policy.lock().unwrap().clone();
        p(&PutInfo {
            part,
            attempt,
            content_length: len,
        })
    };

    let mut body: Vec<u8> = buf[header_end..].to_vec();
    let note = |n: usize| {
        if n == 0 {
            return;
        }
        let now = Instant::now();
        let mut s = stats.lock().unwrap();
        s.body_bytes += n as u64;
        s.first_byte.get_or_insert(now);
        s.last_byte = Some(now);
    };
    note(body.len());
    let want = match action {
        Action::Drop { after_bytes } => after_bytes.min(len),
        _ => len,
    };
    while body.len() < want {
        let Ok(n) = sock.read(&mut tmp).await else {
            return;
        };
        if n == 0 {
            return;
        }
        body.extend_from_slice(&tmp[..n]);
        note(n);
    }
    match action {
        Action::Drop { .. } => {} // socket dropped on return
        Action::Status(s) => {
            let _ = sock.write_all(respond(s, "").as_bytes()).await;
        }
        Action::Ok => match store.put_part_url(&url, &body) {
            Ok(etag) => {
                *stats.lock().unwrap().stored.entry(part).or_insert(0) += 1;
                let _ = sock
                    .write_all(respond(200, &format!("ETag: {etag}\r\n")).as_bytes())
                    .await;
            }
            Err(csl_storage::StorageError::Backend {
                status: Some(s), ..
            }) => {
                let _ = sock.write_all(respond(s, "").as_bytes()).await;
            }
            Err(_) => {
                let _ = sock.write_all(respond(400, "").as_bytes()).await;
            }
        },
    }
    let _ = sock.shutdown().await;
}
