//! Persistence of the upload queue so uploads resume across app restarts.
//!
//! The trait is intentionally tiny (load all / save one / remove one). The JSON-file
//! implementation here is used until `csl-localdb` provides a SQLite one.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use async_trait::async_trait;
use csl_contracts::api::CompletedPart;
use csl_contracts::clip::{ClipMetadata, UploadStatus};
use csl_contracts::ids::{ClipId, UploadId};
use csl_contracts::time::UnixMillis;
use serde::{Deserialize, Serialize};
use tokio::io::AsyncWriteExt;
use tokio::sync::Mutex;

use crate::error::StateError;

/// The server-side multipart session an item is attached to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UploadSession {
    pub upload_id: UploadId,
    pub part_size: u64,
    pub part_count: u32,
}

/// One queued/in-progress upload. Everything needed to resume after a restart.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UploadItem {
    /// Clip metadata as known locally; `local_path` is the file to upload.
    pub clip: ClipMetadata,
    pub queued_at: UnixMillis,
    /// Persisted values: `Queued`, `Paused` or `Failed` (a running upload is stored as `Queued`).
    pub status: UploadStatus,
    /// Lowercase hex SHA-256 of the file, once computed.
    #[serde(default)]
    pub sha256: Option<String>,
    /// `POST /v1/clips` succeeded.
    #[serde(default)]
    pub registered: bool,
    #[serde(default)]
    pub session: Option<UploadSession>,
    /// Parts confirmed uploaded for `session` (part number + ETag).
    #[serde(default)]
    pub completed_parts: Vec<CompletedPart>,
    /// Account that queued the item (SEC-302): user id or SteamID, chosen by the caller.
    /// `None` for items persisted before this field existed or queued without an owner.
    #[serde(default)]
    pub owner: Option<String>,
}

/// Where queue state is persisted.
#[async_trait]
pub trait UploadStateStore: Send + Sync {
    async fn load_all(&self) -> Result<Vec<UploadItem>, StateError>;
    /// Insert or replace the item (keyed by `item.clip.id`).
    async fn save(&self, item: &UploadItem) -> Result<(), StateError>;
    async fn remove(&self, clip_id: ClipId) -> Result<(), StateError>;
}

/// Non-persistent store (tests; or a deliberate "don't resume after restart" mode).
#[derive(Debug, Default)]
pub struct InMemoryStateStore {
    items: Mutex<BTreeMap<ClipId, UploadItem>>,
}

impl InMemoryStateStore {
    pub fn new() -> Self {
        Self::default()
    }
}

#[async_trait]
impl UploadStateStore for InMemoryStateStore {
    async fn load_all(&self) -> Result<Vec<UploadItem>, StateError> {
        Ok(self.items.lock().await.values().cloned().collect())
    }
    async fn save(&self, item: &UploadItem) -> Result<(), StateError> {
        self.items.lock().await.insert(item.clip.id, item.clone());
        Ok(())
    }
    async fn remove(&self, clip_id: ClipId) -> Result<(), StateError> {
        self.items.lock().await.remove(&clip_id);
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
struct FileFormat {
    version: u32,
    items: Vec<UploadItem>,
}

const FORMAT_VERSION: u32 = 1;

/// JSON file store with atomic replace (`write tmp` -> `fsync` -> `rename`), so a crash never
/// leaves a half-written file. A corrupt file is moved aside (`*.corrupt`) and the queue starts
/// empty; the clip library remains the source of truth for which clips exist.
#[derive(Debug)]
pub struct JsonFileStateStore {
    path: PathBuf,
    items: Mutex<Option<BTreeMap<ClipId, UploadItem>>>,
}

impl JsonFileStateStore {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            items: Mutex::new(None),
        }
    }

    async fn read_file(path: &Path) -> Result<BTreeMap<ClipId, UploadItem>, StateError> {
        let bytes = match tokio::fs::read(path).await {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
            Err(e) => return Err(StateError::Io(e.to_string())),
        };
        match serde_json::from_slice::<FileFormat>(&bytes) {
            Ok(f) if f.version == FORMAT_VERSION => {
                Ok(f.items.into_iter().map(|i| (i.clip.id, i)).collect())
            }
            Ok(f) => Err(StateError::Encoding(format!(
                "unsupported state file version {}",
                f.version
            ))),
            Err(e) => {
                let aside = path.with_extension("corrupt");
                tracing::warn!(error = %e, ?aside, "upload state file is corrupt; moving it aside");
                let _ = tokio::fs::rename(path, &aside).await;
                Ok(BTreeMap::new())
            }
        }
    }

    async fn write_file(
        path: &Path,
        items: &BTreeMap<ClipId, UploadItem>,
    ) -> Result<(), StateError> {
        let doc = FileFormat {
            version: FORMAT_VERSION,
            items: items.values().cloned().collect(),
        };
        let bytes =
            serde_json::to_vec_pretty(&doc).map_err(|e| StateError::Encoding(e.to_string()))?;
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            tokio::fs::create_dir_all(dir)
                .await
                .map_err(|e| StateError::Io(e.to_string()))?;
        }
        let tmp = path.with_extension("tmp");
        let io = |e: std::io::Error| StateError::Io(e.to_string());
        let mut f = tokio::fs::File::create(&tmp).await.map_err(io)?;
        f.write_all(&bytes).await.map_err(io)?;
        f.sync_all().await.map_err(io)?;
        drop(f);
        tokio::fs::rename(&tmp, path).await.map_err(io)?;
        Ok(())
    }

    async fn with_items<R>(
        &self,
        f: impl FnOnce(&mut BTreeMap<ClipId, UploadItem>) -> R,
        persist: bool,
    ) -> Result<R, StateError> {
        let mut guard = self.items.lock().await;
        if guard.is_none() {
            *guard = Some(Self::read_file(&self.path).await?);
        }
        let map = guard.as_mut().expect("loaded above"); // INVARIANT: set just above
        let out = f(map);
        if persist {
            Self::write_file(&self.path, map).await?;
        }
        Ok(out)
    }
}

#[async_trait]
impl UploadStateStore for JsonFileStateStore {
    async fn load_all(&self) -> Result<Vec<UploadItem>, StateError> {
        self.with_items(|m| m.values().cloned().collect(), false)
            .await
    }
    async fn save(&self, item: &UploadItem) -> Result<(), StateError> {
        self.with_items(
            |m| {
                m.insert(item.clip.id, item.clone());
            },
            true,
        )
        .await
    }
    async fn remove(&self, clip_id: ClipId) -> Result<(), StateError> {
        self.with_items(
            |m| {
                m.remove(&clip_id);
            },
            true,
        )
        .await
    }
}

#[cfg(test)]
pub(crate) fn sample_item(path: &str) -> UploadItem {
    use csl_contracts::clip::{VideoCodec, VideoInfo};
    UploadItem {
        clip: ClipMetadata {
            id: ClipId::new(),
            owner: None,
            created_at: 1_700_000_000_000,
            title: "t".into(),
            duration_ms: 1000,
            video: VideoInfo {
                codec: VideoCodec::H264,
                width: 1920,
                height: 1080,
                fps: 60.0,
                bitrate_kbps: 20_000,
                encoder: None,
            },
            audio_tracks: vec![],
            size_bytes: 10,
            sha256: None,
            highlight: None,
            match_context: None,
            local_path: Some(path.into()),
            upload: UploadStatus::Queued,
            favorite: false,
            tags: vec![],
        },
        queued_at: 1,
        status: UploadStatus::Queued,
        sha256: None,
        registered: false,
        session: None,
        completed_parts: vec![],
        owner: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn json_store_round_trips_across_instances() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sub/uploads.json");
        let store = JsonFileStateStore::new(&path);
        assert!(store.load_all().await.unwrap().is_empty());

        let mut a = sample_item("/x/a.mp4");
        a.session = Some(UploadSession {
            upload_id: UploadId::new(),
            part_size: 5,
            part_count: 2,
        });
        a.completed_parts.push(CompletedPart {
            part_number: 1,
            etag: "\"abc\"".into(),
        });
        let b = sample_item("/x/b.mp4");
        store.save(&a).await.unwrap();
        store.save(&b).await.unwrap();
        assert!(!path.with_extension("tmp").exists());

        let reopened = JsonFileStateStore::new(&path);
        let mut loaded = reopened.load_all().await.unwrap();
        loaded.sort_by_key(|i| i.clip.id);
        assert_eq!(loaded.len(), 2);
        assert!(loaded.contains(&a) && loaded.contains(&b));

        reopened.remove(a.clip.id).await.unwrap();
        let again = JsonFileStateStore::new(&path).load_all().await.unwrap();
        assert_eq!(again, vec![b]);
    }

    #[tokio::test]
    async fn corrupt_file_is_moved_aside() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("uploads.json");
        std::fs::write(&path, b"{ not json").unwrap();
        let store = JsonFileStateStore::new(&path);
        assert!(store.load_all().await.unwrap().is_empty());
        assert!(path.with_extension("corrupt").exists());
        store.save(&sample_item("/x/c.mp4")).await.unwrap();
        assert_eq!(
            JsonFileStateStore::new(&path)
                .load_all()
                .await
                .unwrap()
                .len(),
            1
        );
    }
}
