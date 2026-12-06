//! Local clip library on `csl-localdb` (SQLite, WAL) — replaces the T1.07 JSON index.
//!
//! * [`Library`] is the only way the core touches clip rows.
//! * [`Library::migrate_json_index`] imports the T1.07 `library/clips.json` once and renames
//!   it to `clips.json.migrated` (the clip files themselves are never touched).
//! * [`clip_from_saved`] turns a recorder `ClipSaved` into a library entry.

use crate::contracts_ext::{CommandError, UpdateClipRequest};
use csl_contracts::clip::{AudioTrackInfo, ClipMetadata, MatchContext, UploadStatus, VideoInfo};
use csl_contracts::desktop::{ClipList, ClipQuery};
use csl_contracts::highlight::Highlight;
use csl_contracts::ids::ClipId;
use csl_contracts::time::UnixMillis;
use csl_localdb::{LocalDb, LocalDbError};
use std::path::Path;

impl From<LocalDbError> for CommandError {
    fn from(e: LocalDbError) -> Self {
        match e {
            LocalDbError::NotFound => CommandError::not_found("Clip"),
            other => {
                tracing::error!(error = %other, "local database error");
                CommandError::internal(format!("Local database error: {other}"))
            }
        }
    }
}

/// Normalise a user patch: trims, de-duplicates/lower-cases tags, then applies the shared
/// limits of [`UpdateClipRequest::validate`].
pub fn sanitize_patch(mut req: UpdateClipRequest) -> Result<UpdateClipRequest, CommandError> {
    req.title = req.title.map(|t| t.trim().to_owned());
    req.tags = req.tags.map(|tags| {
        let mut out: Vec<String> = Vec::new();
        for t in tags {
            let t = t.trim().to_lowercase();
            if !t.is_empty() && !out.contains(&t) {
                out.push(t);
            }
        }
        out
    });
    req.validate()
        .map_err(|m| CommandError::invalid("clip", capitalize(&m)))?;
    Ok(req)
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

#[derive(Clone, Debug)]
pub struct Library {
    db: LocalDb,
}

impl Library {
    pub fn new(db: LocalDb) -> Self {
        Self { db }
    }

    pub fn db(&self) -> &LocalDb {
        &self.db
    }

    pub fn list(&self, query: &ClipQuery) -> Result<ClipList, CommandError> {
        let mut q = query.clone();
        q.limit = q.effective_limit();
        Ok(self.db.list_clips(&q)?)
    }

    pub fn get(&self, id: ClipId) -> Result<Option<ClipMetadata>, CommandError> {
        Ok(self.db.get_clip(id)?)
    }

    pub fn require(&self, id: ClipId) -> Result<ClipMetadata, CommandError> {
        self.get(id)?.ok_or_else(|| CommandError::not_found("Clip"))
    }

    pub fn upsert(&self, clip: &ClipMetadata) -> Result<(), CommandError> {
        Ok(self.db.upsert_clip(clip)?)
    }

    pub fn update(&self, req: UpdateClipRequest) -> Result<ClipMetadata, CommandError> {
        let req = sanitize_patch(req)?;
        Ok(self
            .db
            .update_clip(req.id, req.title, req.favorite, req.tags)?)
    }

    pub fn set_upload_status(
        &self,
        id: ClipId,
        status: UploadStatus,
    ) -> Result<ClipMetadata, CommandError> {
        Ok(self.db.set_clip_upload_status(id, status)?)
    }

    pub fn remove(&self, id: ClipId) -> Result<bool, CommandError> {
        Ok(self.db.delete_clip(id)?)
    }

    /// One-time import of the T1.07 JSON index. Returns the number of imported clips. A
    /// missing file is not an error; an unreadable one is moved aside like before.
    pub fn migrate_json_index(&self, path: &Path) -> Result<usize, CommandError> {
        let bytes = match std::fs::read(path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
            Err(e) => return Err(CommandError::io("Reading the old clip index", &e)),
        };
        let clips: Vec<ClipMetadata> = match serde_json::from_slice(&bytes) {
            Ok(c) => c,
            Err(e) => {
                tracing::error!(error = %e, "old clip index is corrupt; not imported");
                let _ = std::fs::rename(path, path.with_extension("json.corrupt"));
                return Ok(0);
            }
        };
        let mut imported = 0;
        for clip in &clips {
            // Never overwrite a row that already exists (a partial earlier import, or a clip
            // saved since): the database is the newer source of truth.
            if self.db.get_clip(clip.id)?.is_none() {
                self.db.upsert_clip(clip)?;
                imported += 1;
            }
        }
        let done = path.with_extension("json.migrated");
        std::fs::rename(path, &done)
            .map_err(|e| CommandError::io("Renaming the old clip index", &e))?;
        tracing::info!(imported, total = clips.len(), "migrated JSON clip index");
        Ok(imported)
    }
}

/// What the core knew about a clip when it asked the recorder to save it.
#[derive(Debug, Clone, PartialEq)]
pub struct PendingClip {
    pub created_at: UnixMillis,
    pub title: String,
    pub highlight: Option<Highlight>,
    pub match_context: Option<MatchContext>,
}

/// The fields of `RecorderEvent::ClipSaved` the library needs.
#[derive(Debug, Clone, PartialEq)]
pub struct SavedFile {
    pub clip_id: ClipId,
    pub path: String,
    pub duration_ms: u64,
    pub size_bytes: u64,
    pub video: VideoInfo,
    pub audio_tracks: Vec<AudioTrackInfo>,
}

/// Library entry for a file the recorder just wrote. `pending = None` happens when the desktop
/// restarted between `SaveClip` and `ClipSaved` (the recorder still finished the file).
pub fn clip_from_saved(
    saved: SavedFile,
    pending: Option<PendingClip>,
    now: UnixMillis,
) -> ClipMetadata {
    let p = pending.unwrap_or(PendingClip {
        created_at: now,
        title: "Clip".into(),
        highlight: None,
        match_context: None,
    });
    ClipMetadata {
        id: saved.clip_id,
        owner: None,
        created_at: p.created_at,
        title: p.title,
        duration_ms: saved.duration_ms,
        video: saved.video,
        audio_tracks: saved.audio_tracks,
        size_bytes: saved.size_bytes,
        sha256: None,
        highlight: p.highlight,
        match_context: p.match_context,
        local_path: Some(saved.path),
        upload: UploadStatus::NotUploaded,
        favorite: false,
        tags: Vec::new(),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use csl_contracts::clip::VideoCodec;
    use csl_contracts::desktop::ClipSort;

    pub fn video() -> VideoInfo {
        VideoInfo {
            codec: VideoCodec::H264,
            width: 1920,
            height: 1080,
            fps: 60.0,
            bitrate_kbps: 30_000,
            encoder: None,
        }
    }

    pub fn clip(title: &str, created_at: i64) -> ClipMetadata {
        clip_from_saved(
            SavedFile {
                clip_id: ClipId::new(),
                path: format!("/clips/{title}.mp4"),
                duration_ms: 20_000,
                size_bytes: created_at as u64,
                video: video(),
                audio_tracks: vec![],
            },
            Some(PendingClip {
                created_at,
                title: title.into(),
                highlight: None,
                match_context: None,
            }),
            0,
        )
    }

    fn lib() -> Library {
        Library::new(LocalDb::open_in_memory().unwrap())
    }

    #[test]
    fn queries_go_through_sqlite_with_the_contract_limit() {
        let l = lib();
        for (i, t) in ["Alpha", "Bravo", "Charlie"].iter().enumerate() {
            l.upsert(&clip(t, i as i64 + 1)).unwrap();
        }
        let all = l.list(&ClipQuery::default()).unwrap();
        assert_eq!(all.total, 3);
        assert_eq!(all.items[0].title, "Charlie");
        let q = ClipQuery {
            sort: ClipSort::Oldest,
            limit: 0, // 0 = default page, never "no rows"
            ..ClipQuery::default()
        };
        assert_eq!(l.list(&q).unwrap().items[0].title, "Alpha");
        let q = ClipQuery {
            search: Some("brav".into()),
            ..ClipQuery::default()
        };
        assert_eq!(l.list(&q).unwrap().items[0].title, "Bravo");
    }

    #[test]
    fn patch_is_sanitized_and_validated() {
        let l = lib();
        let c = clip("Alpha", 1);
        l.upsert(&c).unwrap();
        let updated = l
            .update(UpdateClipRequest {
                id: c.id,
                title: Some("  Ace on B  ".into()),
                favorite: Some(true),
                tags: Some(vec!["Clutch".into(), "clutch".into(), " ".into()]),
            })
            .unwrap();
        assert_eq!(updated.title, "Ace on B");
        assert_eq!(updated.tags, ["clutch"]);
        assert!(updated.favorite);
        let err = l
            .update(UpdateClipRequest {
                id: c.id,
                title: Some("   ".into()),
                favorite: None,
                tags: None,
            })
            .unwrap_err();
        assert_eq!(err.code, crate::contracts_ext::ErrorCode::ValidationFailed);
        let missing = l
            .update(UpdateClipRequest {
                id: ClipId::new(),
                title: None,
                favorite: Some(true),
                tags: None,
            })
            .unwrap_err();
        assert_eq!(missing.code, crate::contracts_ext::ErrorCode::NotFound);
    }

    #[test]
    fn json_index_is_migrated_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clips.json");
        let a = clip("Alpha", 1);
        let b = clip("Bravo", 2);
        std::fs::write(
            &path,
            serde_json::to_vec(&vec![a.clone(), b.clone()]).unwrap(),
        )
        .unwrap();
        let l = lib();
        // A row that already exists in SQLite wins over the old index.
        let mut newer = a.clone();
        newer.title = "Alpha (renamed)".into();
        l.upsert(&newer).unwrap();
        assert_eq!(l.migrate_json_index(&path).unwrap(), 1);
        assert!(!path.exists());
        assert!(dir.path().join("clips.json.migrated").exists());
        assert_eq!(l.get(a.id).unwrap().unwrap().title, "Alpha (renamed)");
        assert_eq!(l.get(b.id).unwrap().unwrap(), b);
        // Second run: nothing to do.
        assert_eq!(l.migrate_json_index(&path).unwrap(), 0);
    }

    #[test]
    fn corrupt_json_index_is_moved_aside() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clips.json");
        std::fs::write(&path, b"{ nope").unwrap();
        assert_eq!(lib().migrate_json_index(&path).unwrap(), 0);
        assert!(dir.path().join("clips.json.corrupt").exists());
    }

    #[test]
    fn saved_clip_without_pending_gets_defaults() {
        let c = clip_from_saved(
            SavedFile {
                clip_id: ClipId::new(),
                path: "/x.mp4".into(),
                duration_ms: 1,
                size_bytes: 2,
                video: video(),
                audio_tracks: vec![],
            },
            None,
            42,
        );
        assert_eq!(c.created_at, 42);
        assert_eq!(c.title, "Clip");
        assert_eq!(c.upload, UploadStatus::NotUploaded);
        assert_eq!(c.local_path.as_deref(), Some("/x.mp4"));
    }
}
