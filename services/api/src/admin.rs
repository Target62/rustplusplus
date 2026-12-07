//! Admin / editor endpoints (`/v1/admin/*`). RBAC is enforced by the `RequireEditor` /
//! `RequireAdmin` extractors on every handler; every state-changing action is audited.

use crate::audit;
use crate::auth::{
    RequireAdmin, RequireEditor, parse_roles, require_recent_login, revoke_user_families, role_str,
};
use crate::clips::{CLIP_COLS, clip_from_row};
use crate::crypto::random_token;
use crate::error::{ApiErr, ApiResult, is_unique_violation};
use crate::page;
use crate::state::{AppJson, AppState, ClientIp, now_ms};
use crate::telemetry::enum_name;
use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use csl_contracts::api::{
    AddCollectionItemRequest, AdminClipItem, AdminMatch, AdminMatchTeam, AdminTournament,
    AdminUser, AssignRequest, Collection, CollectionDetail, CreateCollectionRequest, DownloadUrl,
    FileAudioCheck, FileAudioCheckOutcome, GameServerInfo, Page, PageQuery, RegisterServerRequest,
    ReorderCollectionRequest, ReviewRequest, ReviewStatus, Role, ServerSecret, SetRolesRequest,
    Sha256Verification, StorageAnalytics, StorageByDay, StorageByStatus, StorageByUser,
    UpdateCollectionRequest,
};
use csl_contracts::ids::{ClipId, MatchId, ServerId, SteamId, TournamentId, UserId};
use serde::Deserialize;
use serde_json::json;
use sqlx::postgres::PgRow;
use sqlx::{Postgres, QueryBuilder, Row};
use std::time::Duration;
use uuid::Uuid;

fn like(s: &str) -> String {
    format!(
        "%{}%",
        s.trim()
            .replace('\\', "\\\\")
            .replace('%', "\\%")
            .replace('_', "\\_")
    )
}

/// A full 17-digit SteamID64 (shorter digit strings are treated as name fragments).
fn steam_id_arg(s: &str) -> Option<i64> {
    (s.len() == 17 && s.bytes().all(|b| b.is_ascii_digit()))
        .then(|| s.parse().ok())
        .flatten()
}

/// `clips.review_status` (names from csl-contracts, [`crate::wire`]).
fn review_str(s: ReviewStatus) -> String {
    crate::wire::as_wire(&s)
}

pub(crate) fn parse_review(s: &str) -> ReviewStatus {
    crate::wire::from_wire(s).unwrap_or(ReviewStatus::Pending)
}

/// `clips.sha256_verified` (F-27).
pub(crate) fn parse_sha256_state(s: &str) -> Sha256Verification {
    crate::wire::from_wire(s).unwrap_or(Sha256Verification::Unknown)
}

const ITEM_COLS: &str = "c.created_at, c.highlight_score, c.review_status, c.review_note, \
    c.assigned_editor, c.tournament_name, u.steam_id AS owner_steam, u.display_name AS owner_name, \
    c.has_thumbnail, ae.display_name AS assigned_editor_name, c.sha256_verified, c.quarantined_at, \
    c.file_audio_outcome, c.file_private_audio, c.file_audio_declared_understates, \
    c.file_audio_unrecognised";

/// Joins required by [`ITEM_COLS`] (clips aliased `c`).
const ITEM_JOINS: &str =
    "JOIN users u ON u.id = c.owner_id LEFT JOIN users ae ON ae.id = c.assigned_editor";

/// Thumbnail links are short-lived (≤ 10 min) presigned GETs.
const THUMBNAIL_URL_TTL_S: u64 = 600;

fn thumbnail_url(state: &AppState, row: &PgRow) -> ApiResult<Option<String>> {
    if !row.try_get::<bool, _>("has_thumbnail")? {
        return Ok(None);
    }
    let owner: Uuid = row.try_get("owner_id")?;
    let clip: Uuid = row.try_get("id")?;
    let key = csl_storage::thumbnail_object_key(&UserId(owner), &ClipId(clip));
    let ttl = Duration::from_secs(state.cfg.download_ttl_s.clamp(1, THUMBNAIL_URL_TTL_S));
    match state.store.presign_get(&key, ttl) {
        Ok(url) => Ok(Some(url)),
        Err(e) => {
            tracing::warn!(error = %e, "thumbnail presign failed");
            Ok(None)
        }
    }
}

/// SEC-305: the stored server file check; `None` when the clip was never checked. An outcome
/// string this build does not know reads back as `Unknown`. Staff-only: only [`item_from_row`]
/// reads these columns.
fn file_audio_check_from_row(row: &PgRow) -> ApiResult<Option<FileAudioCheck>> {
    let Some(outcome) = row.try_get::<Option<String>, _>("file_audio_outcome")? else {
        return Ok(None);
    };
    let outcome = serde_json::from_value(serde_json::Value::String(outcome))
        .unwrap_or(FileAudioCheckOutcome::Unknown);
    Ok(Some(FileAudioCheck {
        outcome,
        contains_private_audio: row.try_get("file_private_audio")?,
        declared_understates: row.try_get("file_audio_declared_understates")?,
        unrecognised_tracks: u32::try_from(row.try_get::<i32, _>("file_audio_unrecognised")?)
            .unwrap_or(0),
    }))
}

fn item_from_row(state: &AppState, row: &PgRow) -> ApiResult<AdminClipItem> {
    let clip = clip_from_row(row)?;
    let steam: i64 = row.try_get("owner_steam")?;
    let file_audio_check = file_audio_check_from_row(row)?;
    Ok(AdminClipItem {
        // F-53: derived from the stored metadata (JSONB), so it covers clips registered
        // before this field existed; an absent `sources` fails closed (ADR-0013 amendment).
        // SEC-305: effective flag = declared OR found in the file.
        contains_private_audio: FileAudioCheck::effective_contains_private_audio(
            csl_contracts::clip::tracks_may_contain_private_audio(&clip.audio_tracks),
            file_audio_check.as_ref(),
        ),
        thumbnail_url: thumbnail_url(state, row)?,
        assigned_editor_name: row.try_get("assigned_editor_name")?,
        verified: row.try_get("verified")?,
        clip,
        owner_steam_id: SteamId(u64::try_from(steam).unwrap_or(0)),
        owner_display_name: row.try_get("owner_name")?,
        review_status: parse_review(&row.try_get::<String, _>("review_status")?),
        review_note: row.try_get("review_note")?,
        assigned_editor: row
            .try_get::<Option<Uuid>, _>("assigned_editor")?
            .map(UserId),
        tournament_name: row.try_get("tournament_name")?,
        sha256_verification: parse_sha256_state(&row.try_get::<String, _>("sha256_verified")?),
        quarantined_at: row.try_get("quarantined_at")?,
        file_audio_check,
    })
}

async fn fetch_item(state: &AppState, id: Uuid) -> ApiResult<Option<AdminClipItem>> {
    let row = sqlx::query(&format!(
        "SELECT {CLIP_COLS}, {ITEM_COLS} FROM clips c {ITEM_JOINS} WHERE c.id = $1"
    ))
    .bind(id)
    .fetch_optional(&state.db)
    .await?;
    row.as_ref().map(|r| item_from_row(state, r)).transpose()
}

/// `GET /v1/admin/clips/{id}` (editor+): one queue item, whatever its upload/review state.
pub async fn clip_get(
    State(state): State<AppState>,
    RequireEditor(_): RequireEditor,
    Path(id): Path<ClipId>,
) -> ApiResult<Json<AdminClipItem>> {
    fetch_item(&state, id.0)
        .await?
        .map(Json)
        .ok_or_else(|| ApiErr::not_found("clip not found"))
}

// ------------------------------------------------------------------ highlight queue

#[derive(Deserialize)]
pub struct QueueQuery {
    /// Tournament id (UUID) or case-insensitive name fragment.
    tournament: Option<String>,
    /// Backend match id.
    #[serde(rename = "match")]
    match_id: Option<Uuid>,
    /// Team name fragment.
    team: Option<String>,
    /// SteamID64 or display-name fragment.
    player: Option<String>,
    /// Highlight kind tag, e.g. `multi_kill`, `clutch`.
    kind: Option<String>,
    min_score: Option<f32>,
    status: Option<String>,
    verified: Option<bool>,
    /// F-51: `pending`, `verified`, `mismatch` or `error` (the `Sha256Verification` serde
    /// names; `unknown` is a decoding fallback, never stored, and is rejected).
    sha256_verification: Option<String>,
    assigned_to: Option<Uuid>,
    /// Clip registration time, Unix ms, inclusive lower bound.
    created_from: Option<i64>,
    /// Clip registration time, Unix ms, exclusive upper bound.
    created_to: Option<i64>,
    /// `newest` (default), `oldest`, `score`.
    sort: Option<String>,
    cursor: Option<String>,
    limit: Option<u32>,
}

/// `GET /v1/admin/highlights`
pub async fn queue(
    State(state): State<AppState>,
    RequireEditor(_): RequireEditor,
    Query(q): Query<QueueQuery>,
) -> ApiResult<Json<Page<AdminClipItem>>> {
    let limit = page::limit(q.limit);
    let sort = q.sort.as_deref().unwrap_or("newest");
    if !matches!(sort, "newest" | "oldest" | "score") {
        return Err(ApiErr::validation("sort must be newest, oldest or score"));
    }
    let mut qb: QueryBuilder<Postgres> = QueryBuilder::new(format!(
        "SELECT {CLIP_COLS}, {ITEM_COLS} FROM clips c {ITEM_JOINS} \
         WHERE c.upload_status = 'uploaded' AND c.quarantined_at IS NULL"
    ));
    if let Some(t) = q.tournament.as_deref().filter(|t| !t.is_empty()) {
        match Uuid::parse_str(t) {
            Ok(id) => {
                qb.push(" AND c.tournament_id = ").push_bind(id);
            }
            Err(_) => {
                qb.push(" AND c.tournament_name ILIKE ").push_bind(like(t));
            }
        }
    }
    if let Some(m) = q.match_id {
        qb.push(" AND c.match_id = ").push_bind(m);
    }
    if let Some(t) = q.team.as_deref().filter(|t| !t.is_empty()) {
        // H2 (T2.15): the joined-names condition uses the trigram index
        // `clips_team_names_trgm_idx`; the per-element EXISTS keeps the exact semantics.
        let pattern = like(t);
        qb.push(" AND csl_team_names_text(c.team_names) ILIKE ")
            .push_bind(pattern.clone())
            .push(" AND EXISTS (SELECT 1 FROM unnest(c.team_names) tn WHERE tn ILIKE ")
            .push_bind(pattern)
            .push(")");
    }
    if let Some(p) = q.player.as_deref().map(str::trim).filter(|p| !p.is_empty()) {
        if let Some(steam) = steam_id_arg(p) {
            qb.push(" AND (c.player_steam_id = ")
                .push_bind(steam)
                .push(" OR u.steam_id = ")
                .push_bind(steam)
                .push(")");
        } else {
            qb.push(" AND u.display_name ILIKE ").push_bind(like(p));
        }
    }
    if let Some(k) = q.kind.as_deref().filter(|k| !k.is_empty()) {
        qb.push(" AND ")
            .push_bind(k.to_owned())
            .push(" = ANY(c.highlight_kinds)");
    }
    if let Some(s) = q.min_score {
        qb.push(" AND c.highlight_score >= ").push_bind(s);
    }
    if let Some(s) = q.status.as_deref() {
        if !matches!(s, "pending" | "approved" | "rejected" | "needs_edit") {
            return Err(ApiErr::validation("invalid status filter"));
        }
        qb.push(" AND c.review_status = ").push_bind(s.to_owned());
    }
    if let Some(v) = q.verified {
        qb.push(" AND c.verified = ").push_bind(v);
    }
    if let Some(v) = q.sha256_verification.as_deref() {
        let state = match crate::wire::from_wire::<Sha256Verification>(v) {
            Some(s) if s != Sha256Verification::Unknown => crate::wire::as_wire(&s),
            _ => {
                return Err(ApiErr::validation(
                    "sha256_verification must be pending, verified, mismatch or error",
                )
                .with_extra("field", json!("sha256_verification")));
            }
        };
        qb.push(" AND c.sha256_verified = ").push_bind(state);
    }
    if let Some(a) = q.assigned_to {
        qb.push(" AND c.assigned_editor = ").push_bind(a);
    }
    if let (Some(from), Some(to)) = (q.created_from, q.created_to)
        && from > to
    {
        return Err(ApiErr::validation(
            "created_from must not be after created_to",
        ));
    }
    if let Some(from) = q.created_from {
        qb.push(" AND c.created_at >= ").push_bind(from);
    }
    if let Some(to) = q.created_to {
        qb.push(" AND c.created_at < ").push_bind(to);
    }
    if let Some(cur) = q.cursor.as_deref() {
        let (key, id) = page::decode(cur)?;
        let bad = || ApiErr::validation("invalid cursor");
        match sort {
            "score" => {
                let k: f32 = key.parse().map_err(|_| bad())?;
                qb.push(" AND (c.highlight_score, c.id) < (")
                    .push_bind(k)
                    .push(", ")
                    .push_bind(id)
                    .push(")");
            }
            s => {
                let k: i64 = key.parse().map_err(|_| bad())?;
                qb.push(if s == "oldest" {
                    " AND (c.created_at, c.id) > ("
                } else {
                    " AND (c.created_at, c.id) < ("
                })
                .push_bind(k)
                .push(", ")
                .push_bind(id)
                .push(")");
            }
        }
    }
    qb.push(match sort {
        "oldest" => " ORDER BY c.created_at ASC, c.id ASC",
        "score" => " ORDER BY c.highlight_score DESC, c.id DESC",
        _ => " ORDER BY c.created_at DESC, c.id DESC",
    });
    qb.push(" LIMIT ").push_bind(limit + 1);

    // H2: unnamed statement, so every run is planned with its actual filter values (a cached
    // generic plan cannot tell a rare substring from one most clips match, and would pick the
    // trigram bitmap scan + sort for both).
    let rows = qb.build().persistent(false).fetch_all(&state.db).await?;
    let take = usize::try_from(limit).unwrap_or(50);
    let mut items = Vec::new();
    for r in rows.iter().take(take) {
        items.push(item_from_row(&state, r)?);
    }
    let mut next_cursor = None;
    if rows.len() > take
        && let Some(last) = rows.get(take - 1)
    {
        let id: Uuid = last.try_get("id")?;
        let key = if sort == "score" {
            last.try_get::<f32, _>("highlight_score")?.to_string()
        } else {
            last.try_get::<i64, _>("created_at")?.to_string()
        };
        next_cursor = Some(page::encode(&key, id));
    }
    Ok(Json(Page { items, next_cursor }))
}

/// `GET /v1/admin/clips/{id}/download` — presigned GET for the original file.
pub async fn download(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    RequireEditor(user): RequireEditor,
    Path(id): Path<ClipId>,
) -> ApiResult<Json<DownloadUrl>> {
    let row =
        sqlx::query("SELECT object_key, upload_status, quarantined_at FROM clips WHERE id = $1")
            .bind(id.0)
            .fetch_optional(&state.db)
            .await?
            .ok_or_else(|| ApiErr::not_found("clip not found"))?;
    let status: String = row.try_get("upload_status")?;
    if row.try_get::<Option<i64>, _>("quarantined_at")?.is_some() {
        // F-27: the uploaded bytes did not match the declared sha256; the object is gone.
        return Err(ApiErr::conflict("clip is quarantined")
            .with_reason(csl_contracts::api::ApiReason::Quarantined));
    }
    if status != "uploaded" {
        return Err(ApiErr::conflict("clip has not been uploaded"));
    }
    let key: String = row.try_get("object_key")?;
    let ttl = Duration::from_secs(state.cfg.download_ttl_s);
    let url = state.store.presign_get(&key, ttl)?;
    audit::record(
        &state,
        Some(user.user_id),
        "clip.download",
        Some("clip"),
        Some(id.to_string()),
        Some(&ip),
        json!({}),
    )
    .await;
    Ok(Json(DownloadUrl {
        url,
        expires_at: now_ms() + i64::try_from(state.cfg.download_ttl_s).unwrap_or(600) * 1000,
    }))
}

/// `POST /v1/admin/clips/{id}/review`
pub async fn review(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    RequireEditor(user): RequireEditor,
    Path(id): Path<ClipId>,
    AppJson(req): AppJson<ReviewRequest>,
) -> ApiResult<Json<AdminClipItem>> {
    if req
        .note
        .as_deref()
        .is_some_and(|n| n.chars().count() > 2000)
    {
        return Err(ApiErr::validation("note too long"));
    }
    let updated = sqlx::query(
        "UPDATE clips SET review_status = $2, review_note = $3, reviewed_by = $4, reviewed_at = $5
         WHERE id = $1 AND upload_status = 'uploaded'",
    )
    .bind(id.0)
    .bind(review_str(req.status))
    .bind(&req.note)
    .bind(user.user_id.0)
    .bind(now_ms())
    .execute(&state.db)
    .await?
    .rows_affected();
    if updated == 0 {
        return Err(ApiErr::not_found("uploaded clip not found"));
    }
    audit::record(
        &state,
        Some(user.user_id),
        "clip.review",
        Some("clip"),
        Some(id.to_string()),
        Some(&ip),
        json!({ "status": review_str(req.status) }),
    )
    .await;
    let item = fetch_item(&state, id.0)
        .await?
        .ok_or_else(ApiErr::internal)?;
    Ok(Json(item))
}

/// `POST /v1/admin/clips/{id}/assign` (admin)
pub async fn assign(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    RequireAdmin(user): RequireAdmin,
    Path(id): Path<ClipId>,
    AppJson(req): AppJson<AssignRequest>,
) -> ApiResult<Json<AdminClipItem>> {
    let is_editor: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM user_roles WHERE user_id = $1 AND role IN ('editor','admin'))",
    )
    .bind(req.editor_user_id.0)
    .fetch_one(&state.db)
    .await?;
    if !is_editor {
        return Err(ApiErr::validation(
            "assignee must have the editor or admin role",
        ));
    }
    let updated = sqlx::query(
        "UPDATE clips SET assigned_editor = $2, assigned_at = $3 WHERE id = $1 AND upload_status = 'uploaded'",
    )
    .bind(id.0)
    .bind(req.editor_user_id.0)
    .bind(now_ms())
    .execute(&state.db)
    .await?
    .rows_affected();
    if updated == 0 {
        return Err(ApiErr::not_found("uploaded clip not found"));
    }
    audit::record(
        &state,
        Some(user.user_id),
        "clip.assign",
        Some("clip"),
        Some(id.to_string()),
        Some(&ip),
        json!({ "editor": req.editor_user_id.to_string() }),
    )
    .await;
    let item = fetch_item(&state, id.0)
        .await?
        .ok_or_else(ApiErr::internal)?;
    Ok(Json(item))
}

// ------------------------------------------------------------------ collections

fn collection_from_row(r: &PgRow) -> ApiResult<Collection> {
    let count: i64 = r.try_get("item_count")?;
    Ok(Collection {
        id: r.try_get("id")?,
        name: r.try_get("name")?,
        description: r.try_get("description")?,
        created_by: r.try_get::<Option<Uuid>, _>("created_by")?.map(UserId),
        created_at: r.try_get("created_at")?,
        item_count: u32::try_from(count).unwrap_or(0),
    })
}

const COLLECTION_SELECT: &str = "SELECT c.id, c.name, c.description, c.created_by, c.created_at, \
    (SELECT count(*) FROM collection_items i WHERE i.collection_id = c.id) AS item_count \
    FROM collections c";

/// `GET /v1/admin/collections`
pub async fn collections_list(
    State(state): State<AppState>,
    RequireEditor(_): RequireEditor,
    Query(q): Query<PageQuery>,
) -> ApiResult<Json<Page<Collection>>> {
    let limit = page::limit(q.limit);
    let (ts, id) = page::decode_i64(q.cursor.as_deref())?;
    let rows = sqlx::query(&format!(
        "{COLLECTION_SELECT} WHERE ($1::bigint IS NULL OR (c.created_at, c.id) < ($1, $2))
         ORDER BY c.created_at DESC, c.id DESC LIMIT $3"
    ))
    .bind(ts)
    .bind(id)
    .bind(limit + 1)
    .fetch_all(&state.db)
    .await?;
    let take = usize::try_from(limit).unwrap_or(50);
    let items = rows
        .iter()
        .take(take)
        .map(collection_from_row)
        .collect::<ApiResult<Vec<_>>>()?;
    let next_cursor = if rows.len() > take {
        items
            .last()
            .map(|c| page::encode(&c.created_at.to_string(), c.id))
    } else {
        None
    };
    Ok(Json(Page { items, next_cursor }))
}

/// `POST /v1/admin/collections`
pub async fn collection_create(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    RequireEditor(user): RequireEditor,
    AppJson(req): AppJson<CreateCollectionRequest>,
) -> ApiResult<(StatusCode, Json<Collection>)> {
    let name = req.name.trim();
    if name.is_empty() || name.chars().count() > 120 {
        return Err(ApiErr::validation("name must be 1..=120 characters"));
    }
    if req
        .description
        .as_deref()
        .is_some_and(|d| d.chars().count() > 2000)
    {
        return Err(ApiErr::validation("description too long"));
    }
    let id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO collections (id, name, description, created_by, created_at) VALUES ($1,$2,$3,$4,$5)",
    )
    .bind(id)
    .bind(name)
    .bind(&req.description)
    .bind(user.user_id.0)
    .bind(now_ms())
    .execute(&state.db)
    .await?;
    audit::record(
        &state,
        Some(user.user_id),
        "collection.create",
        Some("collection"),
        Some(id.to_string()),
        Some(&ip),
        json!({ "name": name }),
    )
    .await;
    let row = sqlx::query(&format!("{COLLECTION_SELECT} WHERE c.id = $1"))
        .bind(id)
        .fetch_one(&state.db)
        .await?;
    Ok((StatusCode::CREATED, Json(collection_from_row(&row)?)))
}

async fn collection_detail(state: &AppState, id: Uuid) -> ApiResult<CollectionDetail> {
    let row = sqlx::query(&format!("{COLLECTION_SELECT} WHERE c.id = $1"))
        .bind(id)
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(|| ApiErr::not_found("collection not found"))?;
    let rows = sqlx::query(&format!(
        "SELECT {CLIP_COLS}, {ITEM_COLS} FROM collection_items ci
         JOIN clips c ON c.id = ci.clip_id {ITEM_JOINS}
         WHERE ci.collection_id = $1 AND c.quarantined_at IS NULL
         ORDER BY ci.position, ci.added_at"
    ))
    .bind(id)
    .fetch_all(&state.db)
    .await?;
    Ok(CollectionDetail {
        collection: collection_from_row(&row)?,
        items: rows
            .iter()
            .map(|r| item_from_row(state, r))
            .collect::<ApiResult<_>>()?,
    })
}

/// `GET /v1/admin/collections/{id}`
pub async fn collection_get(
    State(state): State<AppState>,
    RequireEditor(_): RequireEditor,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<CollectionDetail>> {
    Ok(Json(collection_detail(&state, id).await?))
}

fn validate_collection_text(name: Option<&str>, description: Option<&str>) -> ApiResult<()> {
    if let Some(n) = name
        && (n.is_empty() || n.chars().count() > 120)
    {
        return Err(ApiErr::validation("name must be 1..=120 characters"));
    }
    if description.is_some_and(|d| d.chars().count() > 2000) {
        return Err(ApiErr::validation("description too long"));
    }
    Ok(())
}

/// Lock a collection row for the rest of `tx` (serialises item/position changes); 404 if absent.
async fn lock_collection(tx: &mut sqlx::PgConnection, id: Uuid) -> ApiResult<()> {
    sqlx::query("SELECT id FROM collections WHERE id = $1 FOR UPDATE")
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| ApiErr::not_found("collection not found"))?;
    Ok(())
}

/// Renumber positions to `0..n` keeping the current order.
pub(crate) async fn compact_positions(
    tx: &mut sqlx::PgConnection,
    id: Uuid,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE collection_items ci SET position = r.rn - 1
         FROM (SELECT clip_id, row_number() OVER (ORDER BY position, added_at, clip_id) AS rn
               FROM collection_items WHERE collection_id = $1) r
         WHERE ci.collection_id = $1 AND ci.clip_id = r.clip_id",
    )
    .bind(id)
    .execute(&mut *tx)
    .await?;
    Ok(())
}

/// `PATCH /v1/admin/collections/{id}` (editor+) — `{name?, description?}`; an empty
/// `description` clears it.
pub async fn collection_update(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    RequireEditor(user): RequireEditor,
    Path(id): Path<Uuid>,
    AppJson(req): AppJson<UpdateCollectionRequest>,
) -> ApiResult<Json<Collection>> {
    let name = req.name.as_deref().map(str::trim);
    validate_collection_text(name, req.description.as_deref())?;
    let updated = sqlx::query(
        "UPDATE collections SET name = COALESCE($2, name),
                description = CASE WHEN $3::text IS NULL THEN description ELSE NULLIF($3, '') END
         WHERE id = $1",
    )
    .bind(id)
    .bind(name)
    .bind(&req.description)
    .execute(&state.db)
    .await?
    .rows_affected();
    if updated == 0 {
        return Err(ApiErr::not_found("collection not found"));
    }
    audit::record(
        &state,
        Some(user.user_id),
        "collection.update",
        Some("collection"),
        Some(id.to_string()),
        Some(&ip),
        json!({ "name": name, "description_changed": req.description.is_some() }),
    )
    .await;
    let row = sqlx::query(&format!("{COLLECTION_SELECT} WHERE c.id = $1"))
        .bind(id)
        .fetch_one(&state.db)
        .await?;
    Ok(Json(collection_from_row(&row)?))
}

/// `DELETE /v1/admin/collections/{id}` (editor+) — the collection and its item list (clips are
/// kept). `204`.
pub async fn collection_delete(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    RequireEditor(user): RequireEditor,
    Path(id): Path<Uuid>,
) -> ApiResult<StatusCode> {
    let name: Option<String> =
        sqlx::query_scalar("DELETE FROM collections WHERE id = $1 RETURNING name")
            .bind(id)
            .fetch_optional(&state.db)
            .await?;
    let Some(name) = name else {
        return Err(ApiErr::not_found("collection not found"));
    };
    audit::record(
        &state,
        Some(user.user_id),
        "collection.delete",
        Some("collection"),
        Some(id.to_string()),
        Some(&ip),
        json!({ "name": name }),
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

/// `DELETE /v1/admin/collections/{id}/items/{clip_id}` (editor+) — remaining items keep their
/// order (positions are renumbered `0..n`). `204`.
pub async fn collection_remove_item(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    RequireEditor(user): RequireEditor,
    Path((id, clip_id)): Path<(Uuid, ClipId)>,
) -> ApiResult<StatusCode> {
    let mut tx = state.db.begin().await?;
    lock_collection(&mut tx, id).await?;
    let removed =
        sqlx::query("DELETE FROM collection_items WHERE collection_id = $1 AND clip_id = $2")
            .bind(id)
            .bind(clip_id.0)
            .execute(&mut *tx)
            .await?
            .rows_affected();
    if removed == 0 {
        return Err(ApiErr::not_found("clip is not in this collection"));
    }
    compact_positions(&mut tx, id).await?;
    tx.commit().await?;
    audit::record(
        &state,
        Some(user.user_id),
        "collection.remove_item",
        Some("collection"),
        Some(id.to_string()),
        Some(&ip),
        json!({ "clip": clip_id.to_string() }),
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

/// `PUT /v1/admin/collections/{id}/items` (editor+) — `{clip_ids}` must be a permutation of
/// the collection's current items (`400` otherwise, e.g. after a concurrent change; reload and
/// retry). Returns the reordered [`CollectionDetail`].
pub async fn collection_reorder(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    RequireEditor(user): RequireEditor,
    Path(id): Path<Uuid>,
    AppJson(req): AppJson<ReorderCollectionRequest>,
) -> ApiResult<Json<CollectionDetail>> {
    let wanted: Vec<Uuid> = req.clip_ids.iter().map(|c| c.0).collect();
    let mut tx = state.db.begin().await?;
    lock_collection(&mut tx, id).await?;
    let mut current: Vec<Uuid> =
        sqlx::query_scalar("SELECT clip_id FROM collection_items WHERE collection_id = $1")
            .bind(id)
            .fetch_all(&mut *tx)
            .await?;
    let mut sorted = wanted.clone();
    sorted.sort_unstable();
    current.sort_unstable();
    if sorted != current {
        return Err(ApiErr::validation(
            "clip_ids must be a permutation of the collection's current items",
        )
        .with_extra("item_count", json!(current.len())));
    }
    sqlx::query(
        "UPDATE collection_items ci SET position = (x.ord - 1)::integer
         FROM unnest($2::uuid[]) WITH ORDINALITY AS x(clip_id, ord)
         WHERE ci.collection_id = $1 AND ci.clip_id = x.clip_id",
    )
    .bind(id)
    .bind(&wanted)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    audit::record(
        &state,
        Some(user.user_id),
        "collection.reorder",
        Some("collection"),
        Some(id.to_string()),
        Some(&ip),
        json!({ "items": wanted.len() }),
    )
    .await;
    Ok(Json(collection_detail(&state, id).await?))
}

/// `POST /v1/admin/collections/{id}/items`
pub async fn collection_add_item(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    RequireEditor(user): RequireEditor,
    Path(id): Path<Uuid>,
    AppJson(req): AppJson<AddCollectionItemRequest>,
) -> ApiResult<(StatusCode, Json<Collection>)> {
    let exists: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM collections WHERE id = $1)")
            .bind(id)
            .fetch_one(&state.db)
            .await?;
    if !exists {
        return Err(ApiErr::not_found("collection not found"));
    }
    // F-27: a quarantined clip (object deleted) cannot be curated.
    let clip_ok: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM clips WHERE id = $1 AND quarantined_at IS NULL)",
    )
    .bind(req.clip_id.0)
    .fetch_one(&state.db)
    .await?;
    if !clip_ok {
        return Err(ApiErr::not_found("clip not found"));
    }
    let mut tx = state.db.begin().await?;
    // Serialise position updates per collection.
    sqlx::query("SELECT id FROM collections WHERE id = $1 FOR UPDATE")
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;
    let position: i32 = match req.position {
        Some(p) => {
            let p = i32::try_from(p).map_err(|_| ApiErr::validation("position out of range"))?;
            sqlx::query("UPDATE collection_items SET position = position + 1 WHERE collection_id = $1 AND position >= $2")
                .bind(id)
                .bind(p)
                .execute(&mut *tx)
                .await?;
            p
        }
        None => sqlx::query_scalar(
            "SELECT COALESCE(MAX(position) + 1, 0) FROM collection_items WHERE collection_id = $1",
        )
        .bind(id)
        .fetch_one(&mut *tx)
        .await?,
    };
    let ins = sqlx::query(
        "INSERT INTO collection_items (collection_id, clip_id, position, added_by, added_at)
         VALUES ($1,$2,$3,$4,$5)",
    )
    .bind(id)
    .bind(req.clip_id.0)
    .bind(position)
    .bind(user.user_id.0)
    .bind(now_ms())
    .execute(&mut *tx)
    .await;
    match ins {
        Ok(_) => {}
        Err(e) if is_unique_violation(&e) => {
            return Err(ApiErr::conflict("clip is already in this collection"));
        }
        Err(e) => return Err(e.into()),
    }
    tx.commit().await?;
    audit::record(
        &state,
        Some(user.user_id),
        "collection.add_item",
        Some("collection"),
        Some(id.to_string()),
        Some(&ip),
        json!({ "clip": req.clip_id.to_string() }),
    )
    .await;
    let row = sqlx::query(&format!("{COLLECTION_SELECT} WHERE c.id = $1"))
        .bind(id)
        .fetch_one(&state.db)
        .await?;
    Ok((StatusCode::CREATED, Json(collection_from_row(&row)?)))
}

// ------------------------------------------------------------------ storage analytics

/// Grace period for the previous server secret after a rotation, seconds
/// (`CSL_SECRET_ROTATION_GRACE_S`, default 900; `0` = the old secret stops working at once).
pub static SECRET_ROTATION_GRACE_S: std::sync::LazyLock<u64> =
    std::sync::LazyLock::new(|| match std::env::var("CSL_SECRET_ROTATION_GRACE_S") {
        Err(_) => 900,
        Ok(v) => v.trim().parse::<u64>().unwrap_or_else(|_| {
            tracing::error!("CSL_SECRET_ROTATION_GRACE_S is not a number; using 900");
            900
        }),
    });

fn rotation_grace_until(now: i64) -> Option<i64> {
    let grace = *SECRET_ROTATION_GRACE_S;
    (grace > 0).then(|| now.saturating_add(i64::try_from(grace.min(86_400)).unwrap_or(900) * 1000))
}

/// `GET /v1/admin/stats/telemetry` (admin; T2.15, F-34): highlight-engine health counters,
/// notably `ignored_stale` / `ignored_clock`. The process's own counters in `single` mode, cluster-wide in `postgres` mode (ADR-0018; delayed, SEC-307). 404 when this build runs
/// without a highlight engine.
pub async fn telemetry_stats(
    State(state): State<AppState>,
    RequireAdmin(_): RequireAdmin,
) -> ApiResult<Json<csl_contracts::api::TelemetryEngineStats>> {
    state
        .sink
        .stats()
        .map(Json)
        .ok_or_else(|| ApiErr::not_found("no highlight engine attached"))
}

/// Aggregate storage counters shared by `GET /v1/admin/storage` and `GET /v1/monitor/storage`
/// (ADR-0016). Aggregate SQL only: no per-user and no per-day rows.
pub(crate) struct StorageCounters {
    pub total_clips: u64,
    pub uploaded_clips: u64,
    pub total_bytes: u64,
    pub verified_clips: u64,
    pub uploads_in_progress: u64,
    pub uploads_aborted: u64,
    pub sha256_pending: u64,
    pub sha256_oldest_pending_at: Option<i64>,
}

pub(crate) async fn storage_counters(state: &AppState) -> ApiResult<StorageCounters> {
    let totals = sqlx::query(
        "SELECT count(*) AS total,
                count(*) FILTER (WHERE upload_status = 'uploaded') AS uploaded,
                COALESCE(sum(size_bytes) FILTER (WHERE upload_status = 'uploaded'), 0)::bigint AS bytes,
                count(*) FILTER (WHERE upload_status = 'uploaded' AND verified) AS verified,
                count(*) FILTER (WHERE upload_status = 'uploaded' AND sha256_verified = 'pending')
                    AS sha_pending,
                min(uploaded_at) FILTER (WHERE upload_status = 'uploaded'
                                         AND sha256_verified = 'pending') AS sha_oldest
         FROM clips",
    )
    .fetch_one(&state.db)
    .await?;
    let uploads = sqlx::query(
        "SELECT count(*) FILTER (WHERE state IN ('creating','created','uploading')) AS active,
                count(*) FILTER (WHERE state = 'aborted') AS aborted
         FROM uploads",
    )
    .fetch_one(&state.db)
    .await?;
    let u = |v: i64| u64::try_from(v).unwrap_or(0);
    Ok(StorageCounters {
        total_clips: u(totals.try_get("total")?),
        uploaded_clips: u(totals.try_get("uploaded")?),
        total_bytes: u(totals.try_get("bytes")?),
        verified_clips: u(totals.try_get("verified")?),
        uploads_in_progress: u(uploads.try_get("active")?),
        uploads_aborted: u(uploads.try_get("aborted")?),
        sha256_pending: u(totals.try_get("sha_pending")?),
        sha256_oldest_pending_at: totals.try_get("sha_oldest")?,
    })
}

/// `GET /v1/admin/storage`
pub async fn storage(
    State(state): State<AppState>,
    RequireAdmin(_): RequireAdmin,
) -> ApiResult<Json<StorageAnalytics>> {
    let c = storage_counters(&state).await?;
    let by_status = sqlx::query(
        "SELECT review_status, count(*) AS clips, COALESCE(sum(size_bytes), 0)::bigint AS bytes
         FROM clips WHERE upload_status = 'uploaded' GROUP BY review_status ORDER BY review_status",
    )
    .fetch_all(&state.db)
    .await?;
    let top = sqlx::query(
        "SELECT u.id, u.display_name, count(*) AS clips, COALESCE(sum(c.size_bytes), 0)::bigint AS bytes
         FROM clips c JOIN users u ON u.id = c.owner_id WHERE c.upload_status = 'uploaded'
         GROUP BY u.id, u.display_name ORDER BY bytes DESC, u.id LIMIT 10",
    )
    .fetch_all(&state.db)
    .await?;
    let days = sqlx::query(
        "SELECT to_char(to_timestamp(uploaded_at / 1000.0) AT TIME ZONE 'UTC', 'YYYY-MM-DD') AS day,
                count(*) AS clips, COALESCE(sum(size_bytes), 0)::bigint AS bytes
         FROM clips WHERE upload_status = 'uploaded' AND uploaded_at >= $1
         GROUP BY 1 ORDER BY 1",
    )
    .bind(now_ms() - 30 * 86_400_000)
    .fetch_all(&state.db)
    .await?;
    let u = |v: i64| u64::try_from(v).unwrap_or(0);
    Ok(Json(StorageAnalytics {
        total_clips: c.total_clips,
        uploaded_clips: c.uploaded_clips,
        total_bytes: c.total_bytes,
        verified_clips: c.verified_clips,
        uploads_in_progress: c.uploads_in_progress,
        uploads_aborted: c.uploads_aborted,
        by_review_status: by_status
            .iter()
            .map(|r| {
                Ok(StorageByStatus {
                    review_status: parse_review(&r.try_get::<String, _>("review_status")?),
                    clips: u(r.try_get("clips")?),
                    bytes: u(r.try_get("bytes")?),
                })
            })
            .collect::<ApiResult<_>>()?,
        top_users: top
            .iter()
            .map(|r| {
                Ok(StorageByUser {
                    user_id: UserId(r.try_get("id")?),
                    display_name: r.try_get("display_name")?,
                    clips: u(r.try_get("clips")?),
                    bytes: u(r.try_get("bytes")?),
                })
            })
            .collect::<ApiResult<_>>()?,
        by_day: days
            .iter()
            .map(|r| {
                Ok(StorageByDay {
                    day: r.try_get("day")?,
                    clips: u(r.try_get("clips")?),
                    bytes: u(r.try_get("bytes")?),
                })
            })
            .collect::<ApiResult<_>>()?,
        sha256_pending: c.sha256_pending,
        sha256_oldest_pending_at: c.sha256_oldest_pending_at,
        maintenance_job_panics: crate::cluster::health::summed_job_panics(&state).await?,
        cluster: crate::cluster::health::cluster_health_or_omit(&state).await,
    }))
}

// ------------------------------------------------------------------ game servers

fn server_info(r: &PgRow) -> ApiResult<GameServerInfo> {
    let region: String = r.try_get("region")?;
    Ok(GameServerInfo {
        server_id: ServerId(r.try_get("id")?),
        name: r.try_get("name")?,
        region: serde_json::from_value(json!(region))
            .unwrap_or(csl_contracts::telemetry::Region::Other),
        active: r.try_get("active")?,
        created_at: r.try_get("created_at")?,
        rotated_at: r.try_get("rotated_at")?,
        last_seen_at: r.try_get("last_seen_at")?,
    })
}

/// `GET /v1/admin/servers`
pub async fn servers_list(
    State(state): State<AppState>,
    RequireAdmin(_): RequireAdmin,
) -> ApiResult<Json<Vec<GameServerInfo>>> {
    let rows = sqlx::query(
        "SELECT id, name, region, active, created_at, rotated_at, last_seen_at
         FROM game_servers ORDER BY created_at DESC, id",
    )
    .fetch_all(&state.db)
    .await?;
    Ok(Json(
        rows.iter().map(server_info).collect::<ApiResult<_>>()?,
    ))
}

/// `POST /v1/admin/servers` — returns the secret exactly once.
pub async fn servers_register(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    RequireAdmin(user): RequireAdmin,
    AppJson(req): AppJson<RegisterServerRequest>,
) -> ApiResult<(StatusCode, Json<ServerSecret>)> {
    require_recent_login(&user)?;
    let name = req.name.trim();
    if name.is_empty() || name.chars().count() > 100 {
        return Err(ApiErr::validation("name must be 1..=100 characters"));
    }
    let id = Uuid::now_v7();
    let secret = random_token();
    let enc = state.secrets.seal(id.as_bytes(), secret.as_bytes());
    sqlx::query(
        "INSERT INTO game_servers (id, name, region, secret_enc, created_by, created_at)
         VALUES ($1,$2,$3,$4,$5,$6)",
    )
    .bind(id)
    .bind(name)
    .bind(enum_name(&req.region))
    .bind(enc)
    .bind(user.user_id.0)
    .bind(now_ms())
    .execute(&state.db)
    .await?;
    audit::record(
        &state,
        Some(user.user_id),
        "server.register",
        Some("server"),
        Some(id.to_string()),
        Some(&ip),
        json!({ "name": name }),
    )
    .await;
    Ok((
        StatusCode::CREATED,
        Json(ServerSecret {
            server_id: ServerId(id),
            secret,
        }),
    ))
}

/// `POST /v1/admin/servers/{id}/rotate` — new secret (old one stops working immediately).
pub async fn servers_rotate(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    RequireAdmin(user): RequireAdmin,
    Path(id): Path<ServerId>,
) -> ApiResult<Json<ServerSecret>> {
    require_recent_login(&user)?;
    let secret = random_token();
    let enc = state.secrets.seal(id.0.as_bytes(), secret.as_bytes());
    let updated = sqlx::query(
        // SEC-028: rotation never re-activates a deactivated server, and the previous secret
        // stays valid for `CSL_SECRET_ROTATION_GRACE_S` so the plugin can be reconfigured
        // without dropping telemetry (SET uses the pre-update `secret_enc`).
        "UPDATE game_servers SET prev_secret_enc = CASE WHEN $4::bigint IS NULL THEN NULL
                                                        ELSE secret_enc END,
                prev_secret_expires_at = $4,
                secret_enc = $2, secret_epoch = secret_epoch + 1, rotated_at = $3
         WHERE id = $1",
    )
    .bind(id.0)
    .bind(enc)
    .bind(now_ms())
    .bind(rotation_grace_until(now_ms()))
    .execute(&state.db)
    .await?
    .rows_affected();
    if updated == 0 {
        return Err(ApiErr::not_found("server not found"));
    }
    audit::record(
        &state,
        Some(user.user_id),
        "server.rotate",
        Some("server"),
        Some(id.to_string()),
        Some(&ip),
        json!({ "previous_secret_grace_s": *SECRET_ROTATION_GRACE_S }),
    )
    .await;
    Ok(Json(ServerSecret {
        server_id: id,
        secret,
    }))
}

/// `DELETE /v1/admin/servers/{id}` — deactivate (telemetry from it is rejected).
pub async fn servers_deactivate(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    RequireAdmin(user): RequireAdmin,
    Path(id): Path<ServerId>,
) -> ApiResult<StatusCode> {
    let updated = sqlx::query("UPDATE game_servers SET active = false WHERE id = $1")
        .bind(id.0)
        .execute(&state.db)
        .await?
        .rows_affected();
    if updated == 0 {
        return Err(ApiErr::not_found("server not found"));
    }
    audit::record(
        &state,
        Some(user.user_id),
        "server.deactivate",
        Some("server"),
        Some(id.to_string()),
        Some(&ip),
        json!({}),
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

// ------------------------------------------------------------------ users & roles

const USER_SELECT: &str = "SELECT u.id, u.steam_id, u.display_name, u.avatar_url, u.created_at, u.last_login_at, \
    COALESCE((SELECT array_agg(r.role) FROM user_roles r WHERE r.user_id = u.id), '{}') AS roles FROM users u";

fn admin_user(r: &PgRow) -> ApiResult<AdminUser> {
    let steam: i64 = r.try_get("steam_id")?;
    Ok(AdminUser {
        user_id: UserId(r.try_get("id")?),
        steam_id: SteamId(u64::try_from(steam).unwrap_or(0)),
        display_name: r.try_get("display_name")?,
        avatar_url: r.try_get("avatar_url")?,
        roles: parse_roles(&r.try_get::<Vec<String>, _>("roles")?),
        created_at: r.try_get("created_at")?,
        last_login_at: r.try_get("last_login_at")?,
    })
}

#[derive(Deserialize)]
pub struct UsersQuery {
    query: Option<String>,
    cursor: Option<String>,
    limit: Option<u32>,
}

/// `GET /v1/admin/users`
pub async fn users_list(
    State(state): State<AppState>,
    RequireAdmin(_): RequireAdmin,
    Query(q): Query<UsersQuery>,
) -> ApiResult<Json<Page<AdminUser>>> {
    let limit = page::limit(q.limit);
    let (ts, id) = page::decode_i64(q.cursor.as_deref())?;
    let mut qb: QueryBuilder<Postgres> = QueryBuilder::new(format!("{USER_SELECT} WHERE true"));
    if let Some(s) = q.query.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        qb.push(" AND (u.display_name ILIKE ").push_bind(like(s));
        if let Some(steam) = steam_id_arg(s) {
            qb.push(" OR u.steam_id = ").push_bind(steam);
        }
        qb.push(")");
    }
    if let (Some(ts), Some(id)) = (ts, id) {
        qb.push(" AND (u.created_at, u.id) < (")
            .push_bind(ts)
            .push(", ")
            .push_bind(id)
            .push(")");
    }
    qb.push(" ORDER BY u.created_at DESC, u.id DESC LIMIT ")
        .push_bind(limit + 1);
    let rows = qb.build().fetch_all(&state.db).await?;
    let take = usize::try_from(limit).unwrap_or(50);
    let items = rows
        .iter()
        .take(take)
        .map(admin_user)
        .collect::<ApiResult<Vec<_>>>()?;
    let next_cursor = if rows.len() > take {
        items
            .last()
            .map(|u| page::encode(&u.created_at.to_string(), u.user_id.0))
    } else {
        None
    };
    Ok(Json(Page { items, next_cursor }))
}

/// `GET /v1/admin/users/{id}/roles`
pub async fn user_roles_get(
    State(state): State<AppState>,
    RequireAdmin(_): RequireAdmin,
    Path(id): Path<UserId>,
) -> ApiResult<Json<AdminUser>> {
    let row = sqlx::query(&format!("{USER_SELECT} WHERE u.id = $1"))
        .bind(id.0)
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(|| ApiErr::not_found("user not found"))?;
    Ok(Json(admin_user(&row)?))
}

/// `POST /v1/admin/users/{id}/roles` — replace the role set.
pub async fn user_roles_set(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    RequireAdmin(actor): RequireAdmin,
    Path(id): Path<UserId>,
    AppJson(req): AppJson<SetRolesRequest>,
) -> ApiResult<Json<AdminUser>> {
    // SEC-005: role changes need a fresh sign-in.
    require_recent_login(&actor)?;
    if id == actor.user_id && !req.roles.contains(&Role::Admin) {
        return Err(ApiErr::conflict(
            "admins cannot remove their own admin role",
        ));
    }
    let mut wanted: Vec<Role> = req.roles.clone();
    wanted.push(Role::Player);
    wanted.sort_by_key(|r| role_str(*r));
    wanted.dedup();
    let before = sqlx::query(&format!("{USER_SELECT} WHERE u.id = $1"))
        .bind(id.0)
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(|| ApiErr::not_found("user not found"))?;
    let before = admin_user(&before)?;

    let names: Vec<String> = wanted.iter().map(|r| role_str(*r)).collect();
    let mut tx = state.db.begin().await?;
    sqlx::query("DELETE FROM user_roles WHERE user_id = $1 AND NOT (role = ANY($2))")
        .bind(id.0)
        .bind(&names)
        .execute(&mut *tx)
        .await?;
    for n in &names {
        sqlx::query(
            "INSERT INTO user_roles (user_id, role, granted_by, granted_at) VALUES ($1,$2,$3,$4)
             ON CONFLICT DO NOTHING",
        )
        .bind(id.0)
        .bind(n)
        .bind(actor.user_id.0)
        .bind(now_ms())
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    // Existing sessions of the target were issued under the old roles (and the old lifetime
    // policy): end them so the new role set and SEC-005 lifetimes apply from the next login.
    let mut before_names: Vec<String> = before.roles.iter().map(|r| role_str(*r)).collect();
    before_names.sort();
    before_names.dedup();
    let mut after_sorted = names.clone();
    after_sorted.sort();
    let changed = before_names != after_sorted;
    let revoked = if changed {
        let keep = (id == actor.user_id).then_some(actor.family_id);
        revoke_user_families(&state, id, keep, "roles_changed")
            .await?
            .len()
    } else {
        0
    };
    audit::record(
        &state,
        Some(actor.user_id),
        "user.set_roles",
        Some("user"),
        Some(id.to_string()),
        Some(&ip),
        json!({
            "before": before.roles.iter().map(|r| role_str(*r)).collect::<Vec<_>>(),
            "after": names,
            "sessions_revoked": revoked,
        }),
    )
    .await;
    let row = sqlx::query(&format!("{USER_SELECT} WHERE u.id = $1"))
        .bind(id.0)
        .fetch_one(&state.db)
        .await?;
    Ok(Json(admin_user(&row)?))
}

// ------------------------------------------------------------------ tournaments & matches

/// `GET /v1/admin/tournaments`
pub async fn tournaments(
    State(state): State<AppState>,
    RequireEditor(_): RequireEditor,
    Query(q): Query<PageQuery>,
) -> ApiResult<Json<Page<AdminTournament>>> {
    let limit = page::limit(q.limit);
    let (ts, id) = page::decode_i64(q.cursor.as_deref())?;
    let rows = sqlx::query(
        "SELECT t.id, t.name, t.created_at,
                (SELECT count(*) FROM matches m WHERE m.tournament_id = t.id) AS match_count
         FROM tournaments t
         WHERE ($1::bigint IS NULL OR (t.created_at, t.id) < ($1, $2))
         ORDER BY t.created_at DESC, t.id DESC LIMIT $3",
    )
    .bind(ts)
    .bind(id)
    .bind(limit + 1)
    .fetch_all(&state.db)
    .await?;
    let take = usize::try_from(limit).unwrap_or(50);
    let items = rows
        .iter()
        .take(take)
        .map(|r| {
            let c: i64 = r.try_get("match_count")?;
            Ok(AdminTournament {
                id: TournamentId(r.try_get("id")?),
                name: r.try_get("name")?,
                match_count: u32::try_from(c).unwrap_or(0),
                created_at: r.try_get("created_at")?,
            })
        })
        .collect::<ApiResult<Vec<_>>>()?;
    let next_cursor = if rows.len() > take {
        items
            .last()
            .map(|t| page::encode(&t.created_at.to_string(), t.id.0))
    } else {
        None
    };
    Ok(Json(Page { items, next_cursor }))
}

#[derive(Deserialize)]
pub struct MatchesQuery {
    tournament: Option<Uuid>,
    /// `live` or `ended`.
    status: Option<String>,
    cursor: Option<String>,
    limit: Option<u32>,
}

/// `GET /v1/admin/matches`
pub async fn matches(
    State(state): State<AppState>,
    RequireEditor(_): RequireEditor,
    Query(q): Query<MatchesQuery>,
) -> ApiResult<Json<Page<AdminMatch>>> {
    let limit = page::limit(q.limit);
    let (ts, id) = page::decode_i64(q.cursor.as_deref())?;
    let mut qb: QueryBuilder<Postgres> = QueryBuilder::new(
        "SELECT m.id, m.server_id, m.format, m.region, m.tournament_id, m.tournament_name,
                m.external_ref, m.status, m.started_at, m.ended_at,
                COALESCE((SELECT jsonb_agg(jsonb_build_object('team_key', t.team_key, 'name', t.name, 'score', t.score)
                                           ORDER BY t.team_key)
                          FROM match_teams t WHERE t.match_id = m.id), '[]'::jsonb) AS teams,
                (SELECT count(*) FROM clips c WHERE c.match_id = m.id AND c.upload_status = 'uploaded') AS clip_count
         FROM matches m WHERE true",
    );
    if let Some(t) = q.tournament {
        qb.push(" AND m.tournament_id = ").push_bind(t);
    }
    if let Some(s) = q.status.as_deref() {
        if !matches!(s, "live" | "ended") {
            return Err(ApiErr::validation("status must be live or ended"));
        }
        qb.push(" AND m.status = ").push_bind(s.to_owned());
    }
    if let (Some(ts), Some(id)) = (ts, id) {
        qb.push(" AND (m.started_at, m.id) < (")
            .push_bind(ts)
            .push(", ")
            .push_bind(id)
            .push(")");
    }
    qb.push(" ORDER BY m.started_at DESC, m.id DESC LIMIT ")
        .push_bind(limit + 1);
    let rows = qb.build().fetch_all(&state.db).await?;
    let take = usize::try_from(limit).unwrap_or(50);
    let mut items = Vec::new();
    for r in rows.iter().take(take) {
        let teams: serde_json::Value = r.try_get("teams")?;
        let teams = teams
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|t| AdminMatchTeam {
                        team_key: t["team_key"].as_str().unwrap_or_default().to_owned(),
                        name: t["name"].as_str().unwrap_or_default().to_owned(),
                        score: t["score"]
                            .as_u64()
                            .and_then(|s| u32::try_from(s).ok())
                            .unwrap_or(0),
                    })
                    .collect()
            })
            .unwrap_or_default();
        let format: String = r.try_get("format")?;
        let region: String = r.try_get("region")?;
        let clip_count: i64 = r.try_get("clip_count")?;
        items.push(AdminMatch {
            id: MatchId(r.try_get("id")?),
            server_id: ServerId(r.try_get("server_id")?),
            format: serde_json::from_value(json!(format))
                .unwrap_or(csl_contracts::telemetry::TeamFormat::Other),
            region: serde_json::from_value(json!(region))
                .unwrap_or(csl_contracts::telemetry::Region::Other),
            tournament_id: r
                .try_get::<Option<Uuid>, _>("tournament_id")?
                .map(TournamentId),
            tournament_name: r.try_get("tournament_name")?,
            external_ref: r.try_get("external_ref")?,
            status: r.try_get("status")?,
            started_at: r.try_get("started_at")?,
            ended_at: r.try_get("ended_at")?,
            teams,
            clip_count: u32::try_from(clip_count).unwrap_or(0),
        });
    }
    let next_cursor = if rows.len() > take {
        items
            .last()
            .map(|m| page::encode(&m.started_at.to_string(), m.id.0))
    } else {
        None
    };
    Ok(Json(Page { items, next_cursor }))
}
