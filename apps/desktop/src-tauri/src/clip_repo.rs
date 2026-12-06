//! Local clip library index.
//!
//! [`ClipRepository`] is deliberately narrow so that the SQLite implementation from
//! `csl-localdb` (Agent 08, P2) can replace [`JsonClipRepository`] without touching commands.
//! The JSON index lives at `<app data dir>/library/clips.json` and is rewritten atomically.

use csl_contracts::clip::ClipMetadata;
use csl_contracts::desktop::{ClipList, ClipQuery, ClipSort};
use csl_contracts::ids::ClipId;
use std::fs;
use std::path::PathBuf;
use std::sync::Mutex;

/// Hard cap on `ClipQuery.limit` to keep IPC payloads small.
pub const MAX_PAGE: u32 = 500;
pub const MAX_TITLE_CHARS: usize = 120;
pub const MAX_TAGS: usize = 16;
pub const MAX_TAG_CHARS: usize = 32;

#[derive(Debug, thiserror::Error)]
pub enum RepoError {
    #[error("clip index I/O: {0}")]
    Io(#[from] std::io::Error),
    #[error("clip index is corrupt: {0}")]
    Corrupt(#[from] serde_json::Error),
}

/// Partial update applied by `update_clip`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ClipPatch {
    pub title: Option<String>,
    pub favorite: Option<bool>,
    pub tags: Option<Vec<String>>,
}

pub trait ClipRepository: Send + Sync {
    fn list(&self, query: &ClipQuery) -> Result<ClipList, RepoError>;
    fn get(&self, id: ClipId) -> Result<Option<ClipMetadata>, RepoError>;
    /// Insert or replace by id (used when the recorder reports `ClipSaved`).
    #[allow(dead_code)] // first production caller: recorder supervisor (P2, T2.1)
    fn upsert(&self, clip: ClipMetadata) -> Result<(), RepoError>;
    /// Returns `None` when the id is unknown.
    fn update(&self, id: ClipId, patch: &ClipPatch) -> Result<Option<ClipMetadata>, RepoError>;
    /// Removes the index entry and returns it.
    fn remove(&self, id: ClipId) -> Result<Option<ClipMetadata>, RepoError>;
}

/// Pure query evaluation shared by repository implementations and tests.
pub fn apply_query(clips: &[ClipMetadata], q: &ClipQuery) -> ClipList {
    let needle = q
        .search
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_lowercase);
    let mut items: Vec<&ClipMetadata> = clips
        .iter()
        .filter(|c| !q.favorites_only || c.favorite)
        .filter(|c| !q.match_only || c.match_context.is_some())
        .filter(|c| match q.min_score {
            Some(min) => c.highlight.as_ref().is_some_and(|h| h.score >= min),
            None => true,
        })
        .filter(|c| match &needle {
            Some(n) => haystack(c).contains(n.as_str()),
            None => true,
        })
        .collect();
    match q.sort {
        ClipSort::Newest => items.sort_by_key(|c| std::cmp::Reverse(c.created_at)),
        ClipSort::Oldest => items.sort_by_key(|c| c.created_at),
        ClipSort::Size => items.sort_by_key(|c| std::cmp::Reverse(c.size_bytes)),
        ClipSort::Score => items.sort_by(|a, b| {
            let sa = a.highlight.as_ref().map_or(-1.0, |h| h.score);
            let sb = b.highlight.as_ref().map_or(-1.0, |h| h.score);
            sb.total_cmp(&sa).then(b.created_at.cmp(&a.created_at))
        }),
    }
    let total = items.len() as u64;
    let limit = q.limit.clamp(1, MAX_PAGE) as usize;
    let items = items
        .into_iter()
        .skip(q.offset as usize)
        .take(limit)
        .cloned()
        .collect();
    ClipList { items, total }
}

fn haystack(c: &ClipMetadata) -> String {
    let mut s = c.title.to_lowercase();
    for t in &c.tags {
        s.push('\n');
        s.push_str(&t.to_lowercase());
    }
    if let Some(h) = &c.highlight {
        s.push('\n');
        s.push_str(&h.title.to_lowercase());
    }
    if let Some(m) = &c.match_context {
        if let Some(name) = &m.tournament_name {
            s.push('\n');
            s.push_str(&name.to_lowercase());
        }
        for team in &m.teams {
            s.push('\n');
            s.push_str(&team.to_lowercase());
        }
    }
    s
}

/// Normalise a user-supplied patch: trims, enforces lengths, de-duplicates tags.
pub fn sanitize_patch(patch: ClipPatch) -> Result<ClipPatch, String> {
    let title = match patch.title {
        Some(t) => {
            let t = t.trim().to_string();
            if t.is_empty() {
                return Err("Title cannot be empty.".into());
            }
            if t.chars().count() > MAX_TITLE_CHARS {
                return Err(format!(
                    "Title must be at most {MAX_TITLE_CHARS} characters."
                ));
            }
            Some(t)
        }
        None => None,
    };
    let tags = match patch.tags {
        Some(tags) => {
            let mut out: Vec<String> = Vec::new();
            for t in tags {
                let t = t.trim().to_lowercase();
                if t.is_empty() {
                    continue;
                }
                if t.chars().count() > MAX_TAG_CHARS {
                    return Err(format!("Tags must be at most {MAX_TAG_CHARS} characters."));
                }
                if !out.contains(&t) {
                    out.push(t);
                }
            }
            if out.len() > MAX_TAGS {
                return Err(format!("At most {MAX_TAGS} tags."));
            }
            Some(out)
        }
        None => None,
    };
    Ok(ClipPatch {
        title,
        favorite: patch.favorite,
        tags,
    })
}

pub struct JsonClipRepository {
    path: PathBuf,
    clips: Mutex<Vec<ClipMetadata>>,
}

impl JsonClipRepository {
    /// Opens (or creates) the index. A corrupt index is moved aside and an empty library is
    /// started rather than refusing to launch; the files on disk are untouched.
    pub fn open(path: PathBuf) -> Result<Self, RepoError> {
        let clips = match fs::read(&path) {
            Ok(bytes) => match serde_json::from_slice::<Vec<ClipMetadata>>(&bytes) {
                Ok(c) => c,
                Err(e) => {
                    tracing::error!(error = %e, "clip index corrupt; starting a new one");
                    let aside = path.with_extension("corrupt.json");
                    fs::rename(&path, aside)?;
                    Vec::new()
                }
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(e.into()),
        };
        Ok(Self {
            path,
            clips: Mutex::new(clips),
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<ClipMetadata>> {
        match self.clips.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    fn persist(&self, clips: &[ClipMetadata]) -> Result<(), RepoError> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp = self.path.with_extension("json.tmp");
        fs::write(&tmp, serde_json::to_vec(clips)?)?;
        fs::rename(&tmp, &self.path)?;
        Ok(())
    }
}

impl ClipRepository for JsonClipRepository {
    fn list(&self, query: &ClipQuery) -> Result<ClipList, RepoError> {
        Ok(apply_query(&self.lock(), query))
    }

    fn get(&self, id: ClipId) -> Result<Option<ClipMetadata>, RepoError> {
        Ok(self.lock().iter().find(|c| c.id == id).cloned())
    }

    fn upsert(&self, clip: ClipMetadata) -> Result<(), RepoError> {
        let mut clips = self.lock();
        match clips.iter_mut().find(|c| c.id == clip.id) {
            Some(existing) => *existing = clip,
            None => clips.push(clip),
        }
        self.persist(&clips)
    }

    fn update(&self, id: ClipId, patch: &ClipPatch) -> Result<Option<ClipMetadata>, RepoError> {
        let mut clips = self.lock();
        let Some(clip) = clips.iter_mut().find(|c| c.id == id) else {
            return Ok(None);
        };
        if let Some(t) = &patch.title {
            clip.title = t.clone();
        }
        if let Some(f) = patch.favorite {
            clip.favorite = f;
        }
        if let Some(tags) = &patch.tags {
            clip.tags = tags.clone();
        }
        let updated = clip.clone();
        self.persist(&clips)?;
        Ok(Some(updated))
    }

    fn remove(&self, id: ClipId) -> Result<Option<ClipMetadata>, RepoError> {
        let mut clips = self.lock();
        let Some(pos) = clips.iter().position(|c| c.id == id) else {
            return Ok(None);
        };
        let removed = clips.remove(pos);
        self.persist(&clips)?;
        Ok(Some(removed))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use csl_contracts::clip::{UploadStatus, VideoCodec, VideoInfo};
    use csl_contracts::highlight::{Highlight, HighlightKind, HighlightSource, TimeWindow};
    use csl_contracts::ids::{HighlightId, SteamId};

    fn clip(title: &str, created_at: i64, score: Option<f32>, favorite: bool) -> ClipMetadata {
        ClipMetadata {
            id: ClipId::new(),
            owner: None,
            created_at,
            title: title.into(),
            duration_ms: 20_000,
            video: VideoInfo {
                codec: VideoCodec::H264,
                width: 1920,
                height: 1080,
                fps: 60.0,
                bitrate_kbps: 30_000,
                encoder: None,
            },
            audio_tracks: vec![],
            size_bytes: created_at as u64,
            sha256: None,
            highlight: score.map(|score| Highlight {
                id: HighlightId::new(),
                player: SteamId(1),
                kinds: vec![HighlightKind::Kill],
                score,
                window: TimeWindow {
                    start_ms: 0,
                    end_ms: 1,
                },
                peak_ms: 0,
                event_ids: vec![],
                match_id: None,
                round: None,
                source: HighlightSource::Manual,
                title: "Kill".into(),
            }),
            match_context: None,
            local_path: None,
            upload: UploadStatus::NotUploaded,
            favorite,
            tags: vec!["ranked".into()],
        }
    }

    fn query() -> ClipQuery {
        ClipQuery {
            search: None,
            favorites_only: false,
            match_only: false,
            min_score: None,
            sort: ClipSort::Newest,
            limit: 50,
            offset: 0,
        }
    }

    #[test]
    fn filters_sorts_and_pages() {
        let clips = vec![
            clip("Alpha", 1, Some(10.0), false),
            clip("Bravo", 3, Some(90.0), true),
            clip("Charlie", 2, None, true),
        ];
        let all = apply_query(&clips, &query());
        assert_eq!(all.total, 3);
        assert_eq!(all.items[0].title, "Bravo");

        let fav = apply_query(
            &clips,
            &ClipQuery {
                favorites_only: true,
                sort: ClipSort::Oldest,
                ..query()
            },
        );
        assert_eq!(
            fav.items
                .iter()
                .map(|c| c.title.as_str())
                .collect::<Vec<_>>(),
            ["Charlie", "Bravo"]
        );

        let scored = apply_query(
            &clips,
            &ClipQuery {
                min_score: Some(50.0),
                ..query()
            },
        );
        assert_eq!(scored.total, 1);

        let search = apply_query(
            &clips,
            &ClipQuery {
                search: Some("  charl ".into()),
                ..query()
            },
        );
        assert_eq!(search.items[0].title, "Charlie");

        let paged = apply_query(
            &clips,
            &ClipQuery {
                sort: ClipSort::Score,
                limit: 1,
                offset: 1,
                ..query()
            },
        );
        assert_eq!(paged.total, 3);
        assert_eq!(paged.items[0].title, "Alpha");
    }

    #[test]
    fn json_repository_persists_updates() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("library/clips.json");
        let repo = JsonClipRepository::open(path.clone()).unwrap();
        let c = clip("Alpha", 1, None, false);
        let id = c.id;
        repo.upsert(c).unwrap();
        let patch = sanitize_patch(ClipPatch {
            title: Some("  Ace on B  ".into()),
            favorite: Some(true),
            tags: Some(vec!["Clutch".into(), "clutch".into(), " ".into()]),
        })
        .unwrap();
        let updated = repo.update(id, &patch).unwrap().unwrap();
        assert_eq!(updated.title, "Ace on B");
        assert_eq!(updated.tags, ["clutch"]);

        let reopened = JsonClipRepository::open(path).unwrap();
        assert_eq!(reopened.get(id).unwrap().unwrap(), updated);
        assert!(reopened.remove(id).unwrap().is_some());
        assert!(reopened.get(id).unwrap().is_none());
        assert!(
            reopened
                .update(id, &ClipPatch::default())
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn rejects_empty_title() {
        assert!(
            sanitize_patch(ClipPatch {
                title: Some("   ".into()),
                ..ClipPatch::default()
            })
            .is_err()
        );
    }
}
