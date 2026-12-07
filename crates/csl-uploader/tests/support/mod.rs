//! Shared helpers for the end-to-end tests. TEST-ONLY.
#![allow(dead_code)]

pub mod blob;
pub mod fake_backend;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use csl_contracts::clip::{ClipMetadata, UploadStatus, VideoCodec, VideoInfo};
use csl_contracts::ids::ClipId;
use csl_storage::InMemoryStore;
use csl_uploader::{
    AutoRetry, BackendError, BackoffPolicy, ReqwestBackend, TokenProvider, UploadEvent,
    UploaderConfig,
};
use sha2::{Digest, Sha256};
use tokio::sync::mpsc::Receiver;

use blob::BlobServer;
use fake_backend::{AnyStore, Fake, TOKEN};

pub fn fast_config() -> UploaderConfig {
    UploaderConfig {
        part_concurrency: 3,
        backoff: BackoffPolicy {
            base: Duration::from_millis(20),
            max: Duration::from_millis(200),
            max_attempts: 6,
        },
        progress_interval: Duration::from_millis(50),
        auto_retry: AutoRetry {
            max_retries: 0,
            backoff: BackoffPolicy {
                base: Duration::from_millis(50),
                max: Duration::from_millis(200),
                max_attempts: u32::MAX,
            },
        },
        // Local http fixtures (moto / in-memory blob server): explicit dev-only allowance.
        url_policy: csl_uploader::UrlPolicy::default().allow_loopback_http(),
        ..UploaderConfig::default()
    }
}

pub fn pattern(len: usize, seed: u8) -> Vec<u8> {
    let mut x = u32::from(seed) + 1;
    (0..len)
        .map(|_| {
            x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (x >> 24) as u8
        })
        .collect()
}

pub fn sha_hex(data: &[u8]) -> String {
    Sha256::digest(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub fn write_file(dir: &Path, name: &str, data: &[u8]) -> PathBuf {
    let p = dir.join(name);
    std::fs::write(&p, data).unwrap();
    p
}

pub fn clip_for(path: &Path, size: u64) -> ClipMetadata {
    ClipMetadata {
        id: ClipId::new(),
        owner: None,
        created_at: 1_700_000_000_000,
        title: "test clip".into(),
        duration_ms: 30_000,
        video: VideoInfo {
            codec: VideoCodec::H264,
            width: 1920,
            height: 1080,
            fps: 60.0,
            bitrate_kbps: 20_000,
            encoder: None,
        },
        audio_tracks: vec![],
        size_bytes: size,
        sha256: None,
        highlight: None,
        match_context: None,
        local_path: Some(path.to_string_lossy().into_owned()),
        upload: UploadStatus::Queued,
        favorite: false,
        tags: vec![],
    }
}

pub struct StaticToken;

#[async_trait::async_trait]
impl TokenProvider for StaticToken {
    async fn access_token(&self) -> Result<String, BackendError> {
        Ok(TOKEN.to_owned())
    }
}

/// Everything for an in-memory test: fake backend + raw blob server + store.
pub struct MemEnv {
    pub fake: Arc<Fake>,
    pub blob: BlobServer,
    pub store: Arc<InMemoryStore>,
    pub backend: Arc<ReqwestBackend>,
    pub origin: String,
}

impl MemEnv {
    pub async fn new(part_size: u64) -> Self {
        let (listener, base_url) = BlobServer::bind().await;
        let store = Arc::new(InMemoryStore::new(base_url.clone()).with_min_part_size(1));
        let blob = BlobServer::start(listener, Arc::clone(&store), base_url);
        let fake = Fake::new(AnyStore::Mem(Arc::clone(&store)), part_size);
        let origin = fake.serve().await;
        let backend = Arc::new(ReqwestBackend::new(origin.clone(), Arc::new(StaticToken)).unwrap());
        Self {
            fake,
            blob,
            store,
            backend,
            origin,
        }
    }
}

/// Wait for an event matching `pred`, failing the test after `timeout`.
pub async fn wait_for<T>(
    rx: &mut Receiver<UploadEvent>,
    timeout: Duration,
    mut pred: impl FnMut(&UploadEvent) -> Option<T>,
) -> T {
    let fut = async {
        loop {
            let ev = rx.recv().await.expect("event channel closed");
            if let Some(v) = pred(&ev) {
                return v;
            }
        }
    };
    tokio::time::timeout(timeout, fut)
        .await
        .expect("timed out waiting for upload event")
}

pub async fn wait_completed(rx: &mut Receiver<UploadEvent>, id: ClipId) -> ClipMetadata {
    wait_for(rx, Duration::from_secs(60), |e| match e {
        UploadEvent::Completed { clip } if clip.id == id => Some((**clip).clone()),
        UploadEvent::Status {
            clip_id,
            status: UploadStatus::Failed { error, .. },
        } if *clip_id == id => panic!("upload failed: {error}"),
        _ => None,
    })
    .await
}
