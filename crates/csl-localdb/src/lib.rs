//! Desktop local SQLite database: clip library, settings, upload queue persistence.
//!
//! Owner: Agent 08 (Backend & Database).
//!
//! * One [`LocalDb`] handle wraps a single `rusqlite::Connection` behind a `Mutex`; it is
//!   `Clone + Send + Sync` and cheap to share (all operations are short, WAL mode keeps other
//!   processes — e.g. a support tool — from blocking us).
//! * Schema migrations are forward-only and tracked with `PRAGMA user_version`.
//! * Clips are stored as the full `ClipMetadata` JSON plus indexed columns used by
//!   [`LocalDb::list_clips`] (the implementation of `csl_contracts::desktop::ClipQuery`).
//! * The upload queue ([`UploadQueueItem`] + completed parts) is shaped so that the
//!   `UploadStateStore` trait of `csl-uploader` can be implemented on top of it without
//!   further schema work (P2 seam: see [`LocalDb::upload_item`], [`LocalDb::set_upload_session`],
//!   [`LocalDb::record_upload_part`], [`LocalDb::upload_parts`]).

#![forbid(unsafe_code)]

use csl_contracts::clip::{ClipMetadata, UploadStatus};
use csl_contracts::desktop::{ClipList, ClipQuery, ClipSort};
use csl_contracts::ids::ClipId;
use csl_contracts::settings::AppSettings;
use rusqlite::{Connection, OptionalExtension, params, params_from_iter, types::Value};
use serde::{Serialize, de::DeserializeOwned};
use std::path::Path;
use std::str::FromStr;
use std::sync::{Arc, Mutex, MutexGuard};

#[derive(Debug, thiserror::Error)]
pub enum LocalDbError {
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("not found")]
    NotFound,
    #[error("database schema version {found} is newer than supported {supported}")]
    SchemaTooNew { found: i64, supported: i64 },
    #[error("corrupt row: {0}")]
    Corrupt(String),
}

pub type Result<T> = std::result::Result<T, LocalDbError>;

/// Forward-only migrations; index + 1 == resulting `user_version`.
const MIGRATIONS: &[&str] = &[
    // v1: clips, settings, upload queue
    r#"
    CREATE TABLE clips (
        id              TEXT PRIMARY KEY,
        created_at      INTEGER NOT NULL,
        title           TEXT NOT NULL,
        favorite        INTEGER NOT NULL DEFAULT 0,
        size_bytes      INTEGER NOT NULL,
        duration_ms     INTEGER NOT NULL,
        sha256          TEXT,
        score           REAL,
        match_id        TEXT,
        upload_state    TEXT NOT NULL,
        search_text     TEXT NOT NULL,
        metadata        TEXT NOT NULL
    );
    CREATE INDEX clips_created_idx ON clips (created_at DESC);
    CREATE INDEX clips_score_idx ON clips (score DESC);
    CREATE INDEX clips_size_idx ON clips (size_bytes DESC);
    CREATE INDEX clips_match_idx ON clips (match_id) WHERE match_id IS NOT NULL;
    CREATE INDEX clips_fav_idx ON clips (favorite) WHERE favorite = 1;
    CREATE INDEX clips_sha_idx ON clips (sha256) WHERE sha256 IS NOT NULL;

    CREATE TABLE settings (
        key         TEXT PRIMARY KEY,
        value       TEXT NOT NULL,
        updated_at  INTEGER NOT NULL
    );

    CREATE TABLE upload_queue (
        clip_id         TEXT PRIMARY KEY,
        state           TEXT NOT NULL,
        size_bytes      INTEGER NOT NULL,
        sha256          TEXT NOT NULL,
        content_type    TEXT NOT NULL DEFAULT 'video/mp4',
        upload_id       TEXT,
        part_size       INTEGER,
        part_count      INTEGER,
        attempts        INTEGER NOT NULL DEFAULT 0,
        last_error      TEXT,
        enqueued_at     INTEGER NOT NULL,
        updated_at      INTEGER NOT NULL
    );
    CREATE INDEX upload_queue_state_idx ON upload_queue (state, enqueued_at);

    CREATE TABLE upload_parts (
        clip_id         TEXT NOT NULL REFERENCES upload_queue(clip_id) ON DELETE CASCADE,
        part_number     INTEGER NOT NULL,
        etag            TEXT NOT NULL,
        PRIMARY KEY (clip_id, part_number)
    );
    "#,
];

/// Thread-safe handle to the desktop database.
#[derive(Clone)]
pub struct LocalDb {
    conn: Arc<Mutex<Connection>>,
}

impl std::fmt::Debug for LocalDb {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("LocalDb")
    }
}

impl LocalDb {
    /// Open (creating and migrating if needed) the database file at `path`.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let conn = Connection::open(path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        Self::init(conn)
    }

    /// In-memory database (tests, dev tooling).
    pub fn open_in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(mut conn: Connection) -> Result<Self> {
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        migrate(&mut conn)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    fn lock(&self) -> MutexGuard<'_, Connection> {
        // A poisoned mutex only means another thread panicked mid-operation; SQLite
        // transactions are atomic so the connection is still consistent.
        self.conn.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Current schema version (`PRAGMA user_version`).
    pub fn schema_version(&self) -> Result<i64> {
        Ok(self
            .lock()
            .query_row("PRAGMA user_version", [], |r| r.get(0))?)
    }

    // ------------------------------------------------------------------ clips

    /// Insert or replace a clip (keyed by id).
    pub fn upsert_clip(&self, clip: &ClipMetadata) -> Result<()> {
        let row = ClipRow::from_clip(clip)?;
        let conn = self.lock();
        conn.execute(
            "INSERT INTO clips (id, created_at, title, favorite, size_bytes, duration_ms, sha256,
                                score, match_id, upload_state, search_text, metadata)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)
             ON CONFLICT(id) DO UPDATE SET
                created_at=excluded.created_at, title=excluded.title, favorite=excluded.favorite,
                size_bytes=excluded.size_bytes, duration_ms=excluded.duration_ms,
                sha256=excluded.sha256, score=excluded.score, match_id=excluded.match_id,
                upload_state=excluded.upload_state, search_text=excluded.search_text,
                metadata=excluded.metadata",
            params![
                row.id,
                row.created_at,
                row.title,
                row.favorite,
                row.size_bytes,
                row.duration_ms,
                row.sha256,
                row.score,
                row.match_id,
                row.upload_state,
                row.search_text,
                row.metadata
            ],
        )?;
        Ok(())
    }

    pub fn get_clip(&self, id: ClipId) -> Result<Option<ClipMetadata>> {
        let conn = self.lock();
        let json: Option<String> = conn
            .query_row(
                "SELECT metadata FROM clips WHERE id = ?1",
                [id.to_string()],
                |r| r.get(0),
            )
            .optional()?;
        json.map(|j| Ok(serde_json::from_str(&j)?)).transpose()
    }

    /// Find a clip by content hash (duplicate detection before upload).
    pub fn find_clip_by_sha256(&self, sha256: &str) -> Result<Option<ClipMetadata>> {
        let conn = self.lock();
        let json: Option<String> = conn
            .query_row(
                "SELECT metadata FROM clips WHERE sha256 = ?1 LIMIT 1",
                [sha256],
                |r| r.get(0),
            )
            .optional()?;
        json.map(|j| Ok(serde_json::from_str(&j)?)).transpose()
    }

    /// Implements `ClipQuery`: search (title/tags/match/tournament/teams), favorites,
    /// match-only, minimum highlight score, sort, paging; `total` ignores limit/offset.
    pub fn list_clips(&self, q: &ClipQuery) -> Result<ClipList> {
        let mut conds: Vec<String> = Vec::new();
        let mut args: Vec<Value> = Vec::new();
        if let Some(s) = q.search.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            for term in s.split_whitespace() {
                conds.push("search_text LIKE ? ESCAPE '\\'".into());
                args.push(Value::Text(format!(
                    "%{}%",
                    like_escape(&term.to_lowercase())
                )));
            }
        }
        if q.favorites_only {
            conds.push("favorite = 1".into());
        }
        if q.match_only {
            conds.push("match_id IS NOT NULL".into());
        }
        if let Some(min) = q.min_score {
            conds.push("score >= ?".into());
            args.push(Value::Real(f64::from(min)));
        }
        let where_sql = if conds.is_empty() {
            String::new()
        } else {
            format!(" WHERE {}", conds.join(" AND "))
        };
        let order = match q.sort {
            ClipSort::Newest => "created_at DESC, id DESC",
            ClipSort::Oldest => "created_at ASC, id ASC",
            ClipSort::Score => "COALESCE(score, -1) DESC, created_at DESC, id DESC",
            ClipSort::Size => "size_bytes DESC, created_at DESC, id DESC",
        };
        let conn = self.lock();
        let total: i64 = conn.query_row(
            &format!("SELECT COUNT(*) FROM clips{where_sql}"),
            params_from_iter(args.iter()),
            |r| r.get(0),
        )?;
        let mut list_args = args.clone();
        list_args.push(Value::Integer(i64::from(q.limit)));
        list_args.push(Value::Integer(i64::from(q.offset)));
        let mut stmt = conn.prepare(&format!(
            "SELECT metadata FROM clips{where_sql} ORDER BY {order} LIMIT ? OFFSET ?"
        ))?;
        let rows = stmt.query_map(params_from_iter(list_args.iter()), |r| {
            r.get::<_, String>(0)
        })?;
        let mut items = Vec::new();
        for json in rows {
            items.push(serde_json::from_str(&json?)?);
        }
        Ok(ClipList {
            items,
            total: u64::try_from(total).unwrap_or(0),
        })
    }

    /// Update title / favorite / tags; returns the updated clip.
    pub fn update_clip(
        &self,
        id: ClipId,
        title: Option<String>,
        favorite: Option<bool>,
        tags: Option<Vec<String>>,
    ) -> Result<ClipMetadata> {
        let mut clip = self.get_clip(id)?.ok_or(LocalDbError::NotFound)?;
        if let Some(t) = title {
            clip.title = t;
        }
        if let Some(f) = favorite {
            clip.favorite = f;
        }
        if let Some(t) = tags {
            clip.tags = t;
        }
        self.upsert_clip(&clip)?;
        Ok(clip)
    }

    pub fn set_clip_upload_status(&self, id: ClipId, status: UploadStatus) -> Result<ClipMetadata> {
        let mut clip = self.get_clip(id)?.ok_or(LocalDbError::NotFound)?;
        clip.upload = status;
        self.upsert_clip(&clip)?;
        Ok(clip)
    }

    /// Delete a clip row (and any queued upload for it). Returns whether a row existed.
    pub fn delete_clip(&self, id: ClipId) -> Result<bool> {
        let conn = self.lock();
        let key = id.to_string();
        conn.execute("DELETE FROM upload_queue WHERE clip_id = ?1", [&key])?;
        Ok(conn.execute("DELETE FROM clips WHERE id = ?1", [&key])? > 0)
    }

    // --------------------------------------------------------------- settings

    pub fn get_json<T: DeserializeOwned>(&self, key: &str) -> Result<Option<T>> {
        let conn = self.lock();
        let v: Option<String> = conn
            .query_row("SELECT value FROM settings WHERE key = ?1", [key], |r| {
                r.get(0)
            })
            .optional()?;
        v.map(|s| Ok(serde_json::from_str(&s)?)).transpose()
    }

    pub fn set_json<T: Serialize>(&self, key: &str, value: &T) -> Result<()> {
        let json = serde_json::to_string(value)?;
        let conn = self.lock();
        conn.execute(
            "INSERT INTO settings (key, value, updated_at) VALUES (?1, ?2, ?3)
             ON CONFLICT(key) DO UPDATE SET value=excluded.value, updated_at=excluded.updated_at",
            params![key, json, now_ms()],
        )?;
        Ok(())
    }

    pub fn delete_setting(&self, key: &str) -> Result<bool> {
        Ok(self
            .lock()
            .execute("DELETE FROM settings WHERE key = ?1", [key])?
            > 0)
    }

    /// `AppSettings` convenience (stored under key `app_settings`); defaults when unset.
    pub fn load_app_settings(&self) -> Result<AppSettings> {
        Ok(self.get_json(APP_SETTINGS_KEY)?.unwrap_or_default())
    }

    pub fn save_app_settings(&self, s: &AppSettings) -> Result<()> {
        self.set_json(APP_SETTINGS_KEY, s)
    }

    // ----------------------------------------------------------- upload queue

    /// Add a clip to the upload queue (idempotent: an existing row is left untouched, so
    /// progress survives re-enqueueing). Returns the current row.
    pub fn enqueue_upload(
        &self,
        clip_id: ClipId,
        size_bytes: u64,
        sha256: &str,
        content_type: &str,
    ) -> Result<UploadQueueItem> {
        {
            let conn = self.lock();
            let now = now_ms();
            conn.execute(
                "INSERT OR IGNORE INTO upload_queue
                   (clip_id, state, size_bytes, sha256, content_type, enqueued_at, updated_at)
                 VALUES (?1, 'queued', ?2, ?3, ?4, ?5, ?5)",
                params![
                    clip_id.to_string(),
                    size_bytes as i64,
                    sha256,
                    content_type,
                    now
                ],
            )?;
        }
        self.upload_item(clip_id)?.ok_or(LocalDbError::NotFound)
    }

    pub fn upload_item(&self, clip_id: ClipId) -> Result<Option<UploadQueueItem>> {
        let conn = self.lock();
        let item = conn
            .query_row(
                &format!("{UPLOAD_SELECT} WHERE clip_id = ?1"),
                [clip_id.to_string()],
                UploadQueueItem::from_row,
            )
            .optional()?;
        item.transpose()
    }

    /// Queue items in the given states, oldest first. Empty `states` = all.
    pub fn list_uploads(&self, states: &[UploadQueueState]) -> Result<Vec<UploadQueueItem>> {
        let conn = self.lock();
        let (sql, args): (String, Vec<Value>) = if states.is_empty() {
            (
                format!("{UPLOAD_SELECT} ORDER BY enqueued_at, clip_id"),
                vec![],
            )
        } else {
            let ph = vec!["?"; states.len()].join(",");
            (
                format!("{UPLOAD_SELECT} WHERE state IN ({ph}) ORDER BY enqueued_at, clip_id"),
                states
                    .iter()
                    .map(|s| Value::Text(s.as_str().to_owned()))
                    .collect(),
            )
        };
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params_from_iter(args.iter()), UploadQueueItem::from_row)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r??);
        }
        Ok(out)
    }

    /// Persist the server-assigned multipart session (after `POST /v1/clips/{id}/upload`).
    pub fn set_upload_session(
        &self,
        clip_id: ClipId,
        upload_id: &str,
        part_size: u64,
        part_count: u32,
    ) -> Result<()> {
        let n = self.lock().execute(
            "UPDATE upload_queue SET upload_id=?2, part_size=?3, part_count=?4, updated_at=?5
             WHERE clip_id=?1",
            params![
                clip_id.to_string(),
                upload_id,
                part_size as i64,
                part_count,
                now_ms()
            ],
        )?;
        if n == 0 {
            Err(LocalDbError::NotFound)
        } else {
            Ok(())
        }
    }

    /// Record a finished part (idempotent per part number).
    pub fn record_upload_part(&self, clip_id: ClipId, part_number: u32, etag: &str) -> Result<()> {
        let conn = self.lock();
        conn.execute(
            "INSERT INTO upload_parts (clip_id, part_number, etag) VALUES (?1,?2,?3)
             ON CONFLICT(clip_id, part_number) DO UPDATE SET etag=excluded.etag",
            params![clip_id.to_string(), part_number, etag],
        )?;
        conn.execute(
            "UPDATE upload_queue SET updated_at=?2 WHERE clip_id=?1",
            params![clip_id.to_string(), now_ms()],
        )?;
        Ok(())
    }

    /// Completed `(part_number, etag)` pairs ordered by part number.
    pub fn upload_parts(&self, clip_id: ClipId) -> Result<Vec<(u32, String)>> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT part_number, etag FROM upload_parts WHERE clip_id=?1 ORDER BY part_number",
        )?;
        let rows = stmt.query_map([clip_id.to_string()], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    /// Forget the multipart session and parts (e.g. server says the upload expired).
    pub fn reset_upload_session(&self, clip_id: ClipId) -> Result<()> {
        let conn = self.lock();
        let key = clip_id.to_string();
        conn.execute("DELETE FROM upload_parts WHERE clip_id=?1", [&key])?;
        conn.execute(
            "UPDATE upload_queue SET upload_id=NULL, part_size=NULL, part_count=NULL, updated_at=?2
             WHERE clip_id=?1",
            params![key, now_ms()],
        )?;
        Ok(())
    }

    /// Change state; `error` is stored for `Failed` (and cleared otherwise). `Failed`
    /// increments the attempt counter.
    pub fn set_upload_state(
        &self,
        clip_id: ClipId,
        state: UploadQueueState,
        error: Option<&str>,
    ) -> Result<()> {
        let bump = i64::from(state == UploadQueueState::Failed);
        let n = self.lock().execute(
            "UPDATE upload_queue SET state=?2, last_error=?3, attempts=attempts+?4, updated_at=?5
             WHERE clip_id=?1",
            params![clip_id.to_string(), state.as_str(), error, bump, now_ms()],
        )?;
        if n == 0 {
            Err(LocalDbError::NotFound)
        } else {
            Ok(())
        }
    }

    pub fn remove_upload(&self, clip_id: ClipId) -> Result<bool> {
        Ok(self.lock().execute(
            "DELETE FROM upload_queue WHERE clip_id=?1",
            [clip_id.to_string()],
        )? > 0)
    }
}

const APP_SETTINGS_KEY: &str = "app_settings";

const UPLOAD_SELECT: &str = "SELECT clip_id, state, size_bytes, sha256, content_type, upload_id,
    part_size, part_count, attempts, last_error, enqueued_at, updated_at FROM upload_queue";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UploadQueueState {
    Queued,
    Uploading,
    Paused,
    Failed,
    Done,
}

impl UploadQueueState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Uploading => "uploading",
            Self::Paused => "paused",
            Self::Failed => "failed",
            Self::Done => "done",
        }
    }
}

impl FromStr for UploadQueueState {
    type Err = LocalDbError;
    fn from_str(s: &str) -> Result<Self> {
        Ok(match s {
            "queued" => Self::Queued,
            "uploading" => Self::Uploading,
            "paused" => Self::Paused,
            "failed" => Self::Failed,
            "done" => Self::Done,
            other => return Err(LocalDbError::Corrupt(format!("upload state {other}"))),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UploadQueueItem {
    pub clip_id: ClipId,
    pub state: UploadQueueState,
    pub size_bytes: u64,
    pub sha256: String,
    pub content_type: String,
    /// Server-assigned `UploadId` (UUID string) once the multipart session exists.
    pub upload_id: Option<String>,
    pub part_size: Option<u64>,
    pub part_count: Option<u32>,
    pub attempts: u32,
    pub last_error: Option<String>,
    pub enqueued_at: i64,
    pub updated_at: i64,
}

impl UploadQueueItem {
    fn from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Result<Self>> {
        let clip_id: String = r.get(0)?;
        let state: String = r.get(1)?;
        let size: i64 = r.get(2)?;
        let part_size: Option<i64> = r.get(6)?;
        let attempts: i64 = r.get(8)?;
        let built = (|| -> Result<Self> {
            Ok(Self {
                clip_id: ClipId::from_str(&clip_id)
                    .map_err(|e| LocalDbError::Corrupt(format!("clip id: {e}")))?,
                state: state.parse()?,
                size_bytes: size as u64,
                sha256: r.get(3)?,
                content_type: r.get(4)?,
                upload_id: r.get(5)?,
                part_size: part_size.map(|v| v as u64),
                part_count: r.get(7)?,
                attempts: attempts as u32,
                last_error: r.get(9)?,
                enqueued_at: r.get(10)?,
                updated_at: r.get(11)?,
            })
        })();
        Ok(built)
    }
}

struct ClipRow {
    id: String,
    created_at: i64,
    title: String,
    favorite: bool,
    size_bytes: i64,
    duration_ms: i64,
    sha256: Option<String>,
    score: Option<f64>,
    match_id: Option<String>,
    upload_state: &'static str,
    search_text: String,
    metadata: String,
}

impl ClipRow {
    fn from_clip(c: &ClipMetadata) -> Result<Self> {
        let mut search = vec![c.title.to_lowercase()];
        search.extend(c.tags.iter().map(|t| t.to_lowercase()));
        if let Some(h) = &c.highlight {
            search.push(h.title.to_lowercase());
        }
        let mut match_id = c.match_context.as_ref().map(|m| m.match_id.to_string());
        if let Some(m) = &c.match_context {
            if let Some(t) = &m.tournament_name {
                search.push(t.to_lowercase());
            }
            search.extend(m.teams.iter().map(|t| t.to_lowercase()));
        }
        if match_id.is_none() {
            match_id = c
                .highlight
                .as_ref()
                .and_then(|h| h.match_id)
                .map(|m| m.to_string());
        }
        Ok(Self {
            id: c.id.to_string(),
            created_at: c.created_at,
            title: c.title.clone(),
            favorite: c.favorite,
            size_bytes: i64::try_from(c.size_bytes).unwrap_or(i64::MAX),
            duration_ms: i64::try_from(c.duration_ms).unwrap_or(i64::MAX),
            sha256: c.sha256.clone(),
            score: c.highlight.as_ref().map(|h| f64::from(h.score)),
            match_id,
            upload_state: upload_state_name(&c.upload),
            search_text: search.join("\u{1f}"),
            metadata: serde_json::to_string(c)?,
        })
    }
}

fn upload_state_name(s: &UploadStatus) -> &'static str {
    match s {
        UploadStatus::NotUploaded => "not_uploaded",
        UploadStatus::Queued => "queued",
        UploadStatus::Uploading { .. } => "uploading",
        UploadStatus::Paused => "paused",
        UploadStatus::Uploaded { .. } => "uploaded",
        UploadStatus::Failed { .. } => "failed",
    }
}

fn like_escape(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn migrate(conn: &mut Connection) -> Result<()> {
    let current: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    let supported = MIGRATIONS.len() as i64;
    if current > supported {
        return Err(LocalDbError::SchemaTooNew {
            found: current,
            supported,
        });
    }
    for (i, sql) in MIGRATIONS.iter().enumerate().skip(current as usize) {
        let tx = conn.transaction()?;
        tx.execute_batch(sql)?;
        tx.pragma_update(None, "user_version", (i + 1) as i64)?;
        tx.commit()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use csl_contracts::clip::{VideoCodec, VideoInfo};
    use csl_contracts::highlight::{Highlight, HighlightKind, HighlightSource, TimeWindow};
    use csl_contracts::ids::{HighlightId, MatchId, SteamId};

    fn clip(title: &str, created: i64, size: u64) -> ClipMetadata {
        ClipMetadata {
            id: ClipId::new(),
            owner: None,
            created_at: created,
            title: title.into(),
            duration_ms: 20_000,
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
            sha256: Some(format!("{created:064x}")),
            highlight: None,
            match_context: None,
            local_path: Some("C:\\clips\\a.mp4".into()),
            upload: UploadStatus::NotUploaded,
            favorite: false,
            tags: vec![],
        }
    }

    fn with_highlight(mut c: ClipMetadata, score: f32) -> ClipMetadata {
        c.highlight = Some(Highlight {
            id: HighlightId::new(),
            player: SteamId(76561198000000001),
            kinds: vec![HighlightKind::Kill],
            score,
            window: TimeWindow {
                start_ms: 0,
                end_ms: 1000,
            },
            peak_ms: 500,
            event_ids: vec![],
            match_id: Some(MatchId::new()),
            round: None,
            source: HighlightSource::Telemetry { verified: true },
            title: "Triple kill".into(),
        });
        c
    }

    fn q() -> ClipQuery {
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
    fn migrations_set_user_version_and_are_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("lib.db");
        {
            let db = LocalDb::open(&path).unwrap();
            assert_eq!(db.schema_version().unwrap(), MIGRATIONS.len() as i64);
        }
        let db = LocalDb::open(&path).unwrap();
        assert_eq!(db.schema_version().unwrap(), MIGRATIONS.len() as i64);
    }

    #[test]
    fn rejects_newer_schema() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("lib.db");
        {
            let c = Connection::open(&path).unwrap();
            c.pragma_update(None, "user_version", 99).unwrap();
        }
        assert!(matches!(
            LocalDb::open(&path),
            Err(LocalDbError::SchemaTooNew { found: 99, .. })
        ));
    }

    #[test]
    fn clip_round_trip_and_wal() {
        let dir = tempfile::tempdir().unwrap();
        let db = LocalDb::open(dir.path().join("lib.db")).unwrap();
        let c = clip("Ace on dome", 1000, 5);
        db.upsert_clip(&c).unwrap();
        assert_eq!(db.get_clip(c.id).unwrap().unwrap(), c);
        let mode: String = db
            .lock()
            .query_row("PRAGMA journal_mode", [], |r| r.get(0))
            .unwrap();
        assert_eq!(mode, "wal");
        assert!(db.delete_clip(c.id).unwrap());
        assert!(db.get_clip(c.id).unwrap().is_none());
        assert!(!db.delete_clip(c.id).unwrap());
    }

    #[test]
    fn query_filters_sorts_pages() {
        let db = LocalDb::open_in_memory().unwrap();
        let a = clip("Ace on dome", 1000, 300);
        let mut b = with_highlight(clip("Clutch 1v3", 2000, 100), 80.0);
        b.favorite = true;
        b.tags = vec!["Montage".into()];
        let c = with_highlight(clip("100% rifle_spray", 3000, 200), 20.0);
        for x in [&a, &b, &c] {
            db.upsert_clip(x).unwrap();
        }
        let ids = |l: ClipList| l.items.iter().map(|i| i.title.clone()).collect::<Vec<_>>();

        let all = db.list_clips(&q()).unwrap();
        assert_eq!(all.total, 3);
        assert_eq!(ids(all), ["100% rifle_spray", "Clutch 1v3", "Ace on dome"]);

        let mut query = q();
        query.sort = ClipSort::Oldest;
        assert_eq!(ids(db.list_clips(&query).unwrap())[0], "Ace on dome");
        query.sort = ClipSort::Size;
        assert_eq!(ids(db.list_clips(&query).unwrap())[0], "Ace on dome");
        query.sort = ClipSort::Score;
        assert_eq!(ids(db.list_clips(&query).unwrap())[0], "Clutch 1v3");

        let mut query = q();
        query.favorites_only = true;
        assert_eq!(ids(db.list_clips(&query).unwrap()), ["Clutch 1v3"]);
        let mut query = q();
        query.match_only = true;
        assert_eq!(db.list_clips(&query).unwrap().total, 2);
        let mut query = q();
        query.min_score = Some(50.0);
        assert_eq!(ids(db.list_clips(&query).unwrap()), ["Clutch 1v3"]);
        let mut query = q();
        query.search = Some("montage".into());
        assert_eq!(ids(db.list_clips(&query).unwrap()), ["Clutch 1v3"]);
        // LIKE wildcards in user input are literal
        query.search = Some("100%".into());
        assert_eq!(ids(db.list_clips(&query).unwrap()), ["100% rifle_spray"]);
        query.search = Some("_".into());
        assert_eq!(db.list_clips(&query).unwrap().total, 1);

        let mut query = q();
        query.limit = 2;
        query.offset = 2;
        let page = db.list_clips(&query).unwrap();
        assert_eq!(page.total, 3);
        assert_eq!(page.items.len(), 1);
    }

    #[test]
    fn update_and_find_by_hash() {
        let db = LocalDb::open_in_memory().unwrap();
        let c = clip("old", 5, 1);
        db.upsert_clip(&c).unwrap();
        let u = db
            .update_clip(c.id, Some("new".into()), Some(true), Some(vec!["x".into()]))
            .unwrap();
        assert_eq!(
            (u.title.as_str(), u.favorite, u.tags.len()),
            ("new", true, 1)
        );
        assert!(
            db.find_clip_by_sha256(c.sha256.as_deref().unwrap())
                .unwrap()
                .is_some()
        );
        assert!(matches!(
            db.update_clip(ClipId::new(), None, None, None),
            Err(LocalDbError::NotFound)
        ));
        let s = db
            .set_clip_upload_status(c.id, UploadStatus::Uploaded { uploaded_at: 9 })
            .unwrap();
        assert!(matches!(s.upload, UploadStatus::Uploaded { .. }));
    }

    #[test]
    fn settings_kv_and_app_settings() {
        let db = LocalDb::open_in_memory().unwrap();
        assert_eq!(db.get_json::<u32>("n").unwrap(), None);
        db.set_json("n", &5u32).unwrap();
        db.set_json("n", &6u32).unwrap();
        assert_eq!(db.get_json::<u32>("n").unwrap(), Some(6));
        assert!(db.delete_setting("n").unwrap());
        let mut s = db.load_app_settings().unwrap();
        assert_eq!(s, AppSettings::default());
        s.launch_on_startup = true;
        db.save_app_settings(&s).unwrap();
        assert!(db.load_app_settings().unwrap().launch_on_startup);
    }

    #[test]
    fn upload_queue_resume_state() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("q.db");
        let id = ClipId::new();
        {
            let db = LocalDb::open(&path).unwrap();
            let it = db.enqueue_upload(id, 100, "abc", "video/mp4").unwrap();
            assert_eq!(it.state, UploadQueueState::Queued);
            db.set_upload_session(id, "up-1", 5_242_880, 20).unwrap();
            db.set_upload_state(id, UploadQueueState::Uploading, None)
                .unwrap();
            db.record_upload_part(id, 2, "\"e2\"").unwrap();
            db.record_upload_part(id, 1, "\"e1\"").unwrap();
            db.record_upload_part(id, 1, "\"e1b\"").unwrap();
        }
        // restart: state survives
        let db = LocalDb::open(&path).unwrap();
        let it = db.upload_item(id).unwrap().unwrap();
        assert_eq!(it.upload_id.as_deref(), Some("up-1"));
        assert_eq!((it.part_size, it.part_count), (Some(5_242_880), Some(20)));
        assert_eq!(
            db.upload_parts(id).unwrap(),
            vec![(1, "\"e1b\"".to_string()), (2, "\"e2\"".to_string())]
        );
        // re-enqueue does not reset progress
        let again = db.enqueue_upload(id, 100, "abc", "video/mp4").unwrap();
        assert_eq!(again.state, UploadQueueState::Uploading);
        db.set_upload_state(id, UploadQueueState::Failed, Some("net"))
            .unwrap();
        let it = db.upload_item(id).unwrap().unwrap();
        assert_eq!((it.attempts, it.last_error.as_deref()), (1, Some("net")));
        assert_eq!(
            db.list_uploads(&[UploadQueueState::Failed]).unwrap().len(),
            1
        );
        assert!(
            db.list_uploads(&[UploadQueueState::Queued])
                .unwrap()
                .is_empty()
        );
        db.reset_upload_session(id).unwrap();
        assert!(db.upload_parts(id).unwrap().is_empty());
        assert!(db.upload_item(id).unwrap().unwrap().upload_id.is_none());
        assert!(db.remove_upload(id).unwrap());
        assert!(db.list_uploads(&[]).unwrap().is_empty());
    }

    #[test]
    fn handle_is_shareable_across_threads() {
        let db = LocalDb::open_in_memory().unwrap();
        let handles: Vec<_> = (0..4)
            .map(|i| {
                let db = db.clone();
                std::thread::spawn(move || {
                    for j in 0..10 {
                        db.upsert_clip(&clip("t", i * 100 + j, 1)).unwrap();
                    }
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
        assert_eq!(db.list_clips(&q()).unwrap().total, 40);
    }
}
