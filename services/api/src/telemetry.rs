//! Signed telemetry ingest: `POST /v1/telemetry/batch`.
//!
//! Pipeline: look up the server (`X-CSL-Server`) -> decrypt its secret -> verify
//! `X-CSL-Signature` over the **raw body bytes** and `X-CSL-Timestamp` (±300 s) -> parse and
//! validate the batch -> persist events deduplicated by `(server, epoch, seq)` / `event_id`
//! (late and out-of-order events are accepted) while updating match/round/roster state in
//! the same transaction -> [`HighlightSink`] -> realtime fan-out.

use crate::error::{ApiErr, ApiResult};
use crate::highlights::SinkBatch;
use crate::realtime;
use crate::state::{AppState, ClientIp, now_ms};
use axum::Json;
use axum::body::to_bytes;
use axum::extract::{Request, State};
use axum::http::HeaderMap;
use csl_contracts::PROTOCOL_VERSION;
use csl_contracts::api::TelemetryAck;
use csl_contracts::highlight::Highlight;
use csl_contracts::ids::{MatchId, ServerId};
use csl_contracts::telemetry::{
    HEADER_SERVER, HEADER_SIGNATURE, HEADER_TIMESTAMP, MAX_BATCH_EVENTS, TelemetryBatch,
    TelemetryEvent, TelemetryEventKind,
};
use csl_telemetry::signing;
use sqlx::{Postgres, Row, Transaction};
use std::collections::{BTreeSet, HashMap};
use uuid::Uuid;

const MAX_FUTURE_EVENT_MS: i64 = 3_600_000;

/// What a persisted batch changed; drives realtime publication.
#[derive(Default)]
pub struct IngestOutcome {
    /// Newly accepted events, ascending `seq`.
    pub accepted: Vec<TelemetryEvent>,
    pub duplicates: u32,
    /// Events of a kind this build does not know (newer plugin): not stored (ADR-0011, C-4).
    pub ignored: u32,
    /// Plugin `match_key` -> backend match id for matches referenced by accepted events.
    pub match_ids: HashMap<String, Uuid>,
    /// Matches whose live state changed.
    pub touched: BTreeSet<Uuid>,
    /// Matches that ended in this batch: (match id, winner team key).
    pub ended: Vec<(Uuid, Option<String>)>,
    /// Backend match id per accepted event (parallel to `accepted`).
    pub event_matches: Vec<Option<Uuid>>,
}

/// P2 SEAM: replace this body with `csl_telemetry::ingest::validate_batch` once Agent 05's
/// batch validation lands. Until then: structural bounds only.
pub fn validate_batch(batch: &TelemetryBatch, now_ms: i64) -> Result<(), String> {
    if batch.protocol != PROTOCOL_VERSION {
        return Err(format!("unsupported protocol {}", batch.protocol));
    }
    if batch.events.len() > MAX_BATCH_EVENTS {
        return Err(format!("too many events (max {MAX_BATCH_EVENTS})"));
    }
    if batch.plugin_version.chars().count() > 128 {
        return Err("plugin_version too long".into());
    }
    for ev in &batch.events {
        if ev.occurred_at <= 0 || ev.occurred_at > now_ms + MAX_FUTURE_EVENT_MS {
            return Err(format!(
                "event {} has an implausible occurred_at",
                ev.event_id
            ));
        }
        if ev
            .match_key
            .as_deref()
            .is_some_and(|k| k.is_empty() || k.chars().count() > 128)
        {
            return Err("match_key must be 1..=128 characters".into());
        }
        if ev.round.is_some_and(|r| r > 10_000) {
            return Err("round out of range".into());
        }
        if let TelemetryEventKind::MatchStarted {
            teams,
            external_ref,
            tournament_name,
            ..
        } = &ev.kind
        {
            if ev.match_key.is_none() {
                return Err("match_started requires match_key".into());
            }
            if teams.is_empty() || teams.len() > 16 {
                return Err("match_started needs 1..=16 teams".into());
            }
            if teams.iter().any(|t| {
                t.team_key.is_empty()
                    || t.team_key.chars().count() > 64
                    || t.name.chars().count() > 100
                    || t.players.len() > 64
            }) {
                return Err("invalid team roster".into());
            }
            if external_ref
                .as_deref()
                .is_some_and(|s| s.chars().count() > 200)
                || tournament_name
                    .as_deref()
                    .is_some_and(|s| s.chars().count() > 200)
            {
                return Err("external_ref/tournament_name too long".into());
            }
        }
    }
    Ok(())
}

fn tag(kind: &TelemetryEventKind) -> String {
    serde_json::to_value(kind)
        .ok()
        .and_then(|v| v.get("type").and_then(|t| t.as_str().map(str::to_owned)))
        .unwrap_or_else(|| "unknown".into())
}

fn involved(kind: &TelemetryEventKind) -> Vec<i64> {
    let ids: Vec<Option<u64>> = match kind {
        TelemetryEventKind::PlayerDowned {
            attacker, victim, ..
        }
        | TelemetryEventKind::PlayerKilled {
            attacker, victim, ..
        } => {
            vec![attacker.map(|a| a.0), Some(victim.0)]
        }
        TelemetryEventKind::PlayerRevived { player, reviver } => {
            vec![Some(player.0), reviver.map(|r| r.0)]
        }
        TelemetryEventKind::PlayerConnected { player, .. }
        | TelemetryEventKind::PlayerDisconnected { player } => vec![Some(player.0)],
        _ => vec![],
    };
    ids.into_iter()
        .flatten()
        .filter_map(|i| i64::try_from(i).ok())
        .collect()
}

/// `POST /v1/telemetry/batch`
pub async fn ingest(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    headers: HeaderMap,
    req: Request,
) -> ApiResult<Json<TelemetryAck>> {
    state.check_rate(&format!("telemetry:{ip}"), 1200)?;
    let unauthorized = || ApiErr::unauthorized("invalid telemetry credentials");
    let hdr = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());

    let server_id = hdr(HEADER_SERVER)
        .and_then(|s| Uuid::parse_str(s.trim()).ok())
        .ok_or_else(unauthorized)?;
    let timestamp = hdr(HEADER_TIMESTAMP).ok_or_else(unauthorized)?;
    let signature = hdr(HEADER_SIGNATURE).ok_or_else(unauthorized)?;

    let body = to_bytes(req.into_body(), state.cfg.telemetry_body_limit)
        .await
        .map_err(|_| ApiErr::too_large("telemetry batch too large"))?;

    let row =
        sqlx::query("SELECT secret_enc, secret_epoch FROM game_servers WHERE id = $1 AND active")
            .bind(server_id)
            .fetch_optional(&state.db)
            .await?;
    let Some(row) = row else {
        tracing::warn!(server = %server_id, "telemetry from unknown or inactive server");
        return Err(unauthorized());
    };
    let enc: Vec<u8> = row.try_get("secret_enc")?;
    let epoch: i32 = row.try_get("secret_epoch")?;
    let secret = state
        .secrets
        .open(server_id.as_bytes(), &enc)
        .map_err(|_| {
            tracing::error!(server = %server_id, "cannot decrypt server secret (wrong CSL_SECRET_KEY?)");
            ApiErr::internal()
        })?;
    if let Err(e) = signing::verify(&secret, timestamp, &body, signature, now_ms() / 1000) {
        tracing::warn!(server = %server_id, error = %e, "telemetry signature rejected");
        return Err(unauthorized());
    }

    let batch: TelemetryBatch = serde_json::from_slice(&body)
        .map_err(|e| ApiErr::validation(format!("invalid telemetry batch: {e}")))?;
    if batch.server_id.0 != server_id {
        return Err(ApiErr::validation("server_id does not match X-CSL-Server"));
    }
    validate_batch(&batch, now_ms()).map_err(ApiErr::validation)?;

    let outcome = persist_batch(&state, server_id, epoch, &batch).await?;
    sqlx::query("UPDATE game_servers SET last_seen_at = $2 WHERE id = $1")
        .bind(server_id)
        .bind(now_ms())
        .execute(&state.db)
        .await?;
    let ack = TelemetryAck {
        accepted: u32::try_from(outcome.accepted.len()).unwrap_or(u32::MAX),
        duplicates: outcome.duplicates,
        ignored: outcome.ignored,
    };

    if !outcome.accepted.is_empty() {
        // Realtime and highlight handling must never fail the ingest: events are already durable.
        realtime::publish_ingest(&state, &outcome).await;
        run_highlights(&state, ServerId(server_id), &outcome).await;
    }
    Ok(Json(ack))
}

async fn run_highlights(state: &AppState, server_id: ServerId, outcome: &IngestOutcome) {
    let match_ids: HashMap<String, MatchId> = outcome
        .match_ids
        .iter()
        .map(|(k, v)| (k.clone(), MatchId(*v)))
        .collect();
    let highlights = state
        .sink
        .process(SinkBatch {
            server_id,
            events: &outcome.accepted,
            match_ids: &match_ids,
            now_ms: now_ms(),
        })
        .await;
    for h in highlights {
        if let Err(e) = store_and_push_highlight(state, &h, &match_ids).await {
            tracing::error!(error = %e, highlight = %h.id, "failed to persist highlight");
        }
    }
}

async fn store_and_push_highlight(
    state: &AppState,
    h: &Highlight,
    match_ids: &HashMap<String, MatchId>,
) -> Result<(), sqlx::Error> {
    let steam = i64::try_from(h.player.0).unwrap_or(0);
    let user: Option<Uuid> = sqlx::query_scalar("SELECT id FROM users WHERE steam_id = $1")
        .bind(steam)
        .fetch_optional(&state.db)
        .await?;
    let match_id = h
        .match_id
        .filter(|m| match_ids.values().any(|v| v == m))
        .map(|m| m.0);
    let kinds: Vec<String> = h.kinds.iter().map(crate::clips::kind_tag).collect();
    let events: Vec<Uuid> = h.event_ids.iter().map(|e| e.0).collect();
    let now = now_ms();
    let inserted = sqlx::query(
        "INSERT INTO highlights (id, user_id, player_steam_id, match_id, round, score, kinds, title,
            window_start, window_end, peak_ms, event_ids, body, status, created_at)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,'detected',$14)
         ON CONFLICT (id) DO NOTHING",
    )
    .bind(h.id.0)
    .bind(user)
    .bind(steam)
    .bind(match_id)
    .bind(h.round.and_then(|r| i32::try_from(r).ok()))
    .bind(h.score)
    .bind(&kinds)
    .bind(&h.title)
    .bind(h.window.start_ms)
    .bind(h.window.end_ms)
    .bind(h.peak_ms)
    .bind(&events)
    .bind(serde_json::to_value(h).unwrap_or_default())
    .bind(now)
    .execute(&state.db)
    .await?
    .rows_affected();
    if inserted == 0 {
        return Ok(());
    }
    if let Some(user) = user {
        let delivered = state.hub.send(
            csl_contracts::ids::UserId(user),
            &csl_contracts::realtime::ServerMessage::HighlightDetected {
                highlight: h.clone(),
            },
        );
        if delivered > 0 {
            sqlx::query(
                "UPDATE highlights SET status = 'delivered' WHERE id = $1 AND status = 'detected'",
            )
            .bind(h.id.0)
            .execute(&state.db)
            .await?;
        }
    }
    Ok(())
}

/// Persist a validated batch in one transaction.
pub async fn persist_batch(
    state: &AppState,
    server_id: Uuid,
    epoch: i32,
    batch: &TelemetryBatch,
) -> Result<IngestOutcome, sqlx::Error> {
    let mut events: Vec<&TelemetryEvent> = batch.events.iter().collect();
    events.sort_by_key(|e| e.seq);
    let mut tx = state.db.begin().await?;
    let mut out = IngestOutcome::default();
    let received = now_ms();

    for ev in events {
        if !ev.kind.is_known() {
            out.ignored += 1;
            continue;
        }
        let mut match_id: Option<Uuid> = None;
        if let Some(key) = &ev.match_key {
            match_id = match out.match_ids.get(key) {
                Some(id) => Some(*id),
                None => {
                    let found: Option<Uuid> = sqlx::query_scalar(
                        "SELECT id FROM matches WHERE server_id = $1 AND match_key = $2",
                    )
                    .bind(server_id)
                    .bind(key)
                    .fetch_optional(&mut *tx)
                    .await?;
                    found.or_else(|| {
                        matches!(ev.kind, TelemetryEventKind::MatchStarted { .. })
                            .then(Uuid::now_v7)
                    })
                }
            };
        }
        let seq = i64::try_from(ev.seq).unwrap_or(i64::MAX);
        let inserted = sqlx::query(
            "INSERT INTO telemetry_events (server_id, secret_epoch, seq, event_id, occurred_at,
                received_at, match_id, match_key, round, kind, involved, payload)
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12)
             ON CONFLICT DO NOTHING",
        )
        .bind(server_id)
        .bind(epoch)
        .bind(seq)
        .bind(ev.event_id.0)
        .bind(ev.occurred_at)
        .bind(received)
        .bind(match_id)
        .bind(&ev.match_key)
        .bind(ev.round.and_then(|r| i32::try_from(r).ok()))
        .bind(tag(&ev.kind))
        .bind(involved(&ev.kind))
        .bind(serde_json::to_value(ev).unwrap_or_default())
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if inserted == 0 {
            out.duplicates += 1;
            continue;
        }
        let resolved = apply_state(&mut tx, server_id, ev, match_id, &mut out).await?;
        if let (Some(key), Some(id)) = (&ev.match_key, resolved) {
            out.match_ids.insert(key.clone(), id);
        }
        out.event_matches.push(resolved);
        out.accepted.push(ev.clone());
    }
    tx.commit().await?;
    Ok(out)
}

async fn apply_state(
    tx: &mut Transaction<'_, Postgres>,
    server_id: Uuid,
    ev: &TelemetryEvent,
    match_id: Option<Uuid>,
    out: &mut IngestOutcome,
) -> Result<Option<Uuid>, sqlx::Error> {
    use TelemetryEventKind as K;
    let now = now_ms();
    let mut resolved = match_id;
    match &ev.kind {
        K::MatchStarted {
            format,
            region,
            teams,
            external_ref,
            tournament_name,
        } => {
            let Some(key) = &ev.match_key else {
                return Ok(None);
            };
            let tournament_id: Option<Uuid> = match tournament_name {
                Some(name) if !name.trim().is_empty() => Some(
                    sqlx::query_scalar(
                        "INSERT INTO tournaments (id, name, created_at) VALUES ($1,$2,$3)
                         ON CONFLICT (lower(name)) DO UPDATE SET name = tournaments.name
                         RETURNING id",
                    )
                    .bind(Uuid::now_v7())
                    .bind(name.trim())
                    .bind(now)
                    .fetch_one(&mut **tx)
                    .await?,
                ),
                _ => None,
            };
            let id: Uuid = sqlx::query_scalar(
                "INSERT INTO matches (id, server_id, match_key, external_ref, tournament_id,
                    tournament_name, format, region, status, started_at)
                 VALUES ($1,$2,$3,$4,$5,$6,$7,$8,'live',$9)
                 ON CONFLICT (server_id, match_key) DO UPDATE SET
                    external_ref = COALESCE(EXCLUDED.external_ref, matches.external_ref),
                    tournament_id = COALESCE(EXCLUDED.tournament_id, matches.tournament_id),
                    tournament_name = COALESCE(EXCLUDED.tournament_name, matches.tournament_name),
                    format = EXCLUDED.format, region = EXCLUDED.region
                 RETURNING id",
            )
            .bind(match_id.unwrap_or_else(Uuid::now_v7))
            .bind(server_id)
            .bind(key)
            .bind(external_ref)
            .bind(tournament_id)
            .bind(tournament_name.as_ref().map(|s| s.trim().to_owned()))
            .bind(enum_name(format))
            .bind(enum_name(region))
            .bind(ev.occurred_at)
            .fetch_one(&mut **tx)
            .await?;
            resolved = Some(id);
            for t in teams {
                sqlx::query(
                    "INSERT INTO match_teams (match_id, team_key, name) VALUES ($1,$2,$3)
                     ON CONFLICT (match_id, team_key) DO UPDATE SET name = EXCLUDED.name",
                )
                .bind(id)
                .bind(&t.team_key)
                .bind(&t.name)
                .execute(&mut **tx)
                .await?;
                for p in &t.players {
                    sqlx::query(
                        "INSERT INTO match_players (match_id, steam_id, team_key) VALUES ($1,$2,$3)
                         ON CONFLICT (match_id, steam_id) DO UPDATE SET team_key = EXCLUDED.team_key",
                    )
                    .bind(id)
                    .bind(i64::try_from(p.0).unwrap_or(0))
                    .bind(&t.team_key)
                    .execute(&mut **tx)
                    .await?;
                }
            }
            out.touched.insert(id);
        }
        K::MatchEnded {
            winner_team_key,
            reason,
        } => {
            if let Some(id) = match_id {
                sqlx::query(
                    "UPDATE matches SET status = 'ended', ended_at = $2, winner_team_key = $3, end_reason = $4
                     WHERE id = $1",
                )
                .bind(id)
                .bind(ev.occurred_at)
                .bind(winner_team_key)
                .bind(reason)
                .execute(&mut **tx)
                .await?;
                out.ended.push((id, winner_team_key.clone()));
            }
        }
        K::RoundStarted { round } => {
            if let Some(id) = match_id {
                let r = i32::try_from(*round).unwrap_or(i32::MAX);
                sqlx::query(
                    "INSERT INTO rounds (match_id, round, started_at) VALUES ($1,$2,$3)
                     ON CONFLICT (match_id, round) DO UPDATE SET started_at = EXCLUDED.started_at",
                )
                .bind(id)
                .bind(r)
                .bind(ev.occurred_at)
                .execute(&mut **tx)
                .await?;
                sqlx::query("UPDATE matches SET current_round = $2 WHERE id = $1")
                    .bind(id)
                    .bind(r)
                    .execute(&mut **tx)
                    .await?;
                sqlx::query("UPDATE match_players SET alive = true WHERE match_id = $1")
                    .bind(id)
                    .execute(&mut **tx)
                    .await?;
                sqlx::query("UPDATE match_teams SET eliminated = false WHERE match_id = $1")
                    .bind(id)
                    .execute(&mut **tx)
                    .await?;
                out.touched.insert(id);
            }
        }
        K::RoundEnded {
            round,
            winner_team_key,
        } => {
            if let Some(id) = match_id {
                let r = i32::try_from(*round).unwrap_or(i32::MAX);
                sqlx::query(
                    "INSERT INTO rounds (match_id, round, ended_at, winner_team_key) VALUES ($1,$2,$3,$4)
                     ON CONFLICT (match_id, round) DO UPDATE SET
                        ended_at = EXCLUDED.ended_at, winner_team_key = EXCLUDED.winner_team_key",
                )
                .bind(id)
                .bind(r)
                .bind(ev.occurred_at)
                .bind(winner_team_key)
                .execute(&mut **tx)
                .await?;
                if let Some(w) = winner_team_key {
                    sqlx::query("UPDATE match_teams SET score = score + 1 WHERE match_id = $1 AND team_key = $2")
                        .bind(id)
                        .bind(w)
                        .execute(&mut **tx)
                        .await?;
                }
                out.touched.insert(id);
            }
        }
        K::PlayerKilled { victim, .. } => {
            if let Some(id) = match_id {
                sqlx::query(
                    "UPDATE match_players SET alive = false WHERE match_id = $1 AND steam_id = $2",
                )
                .bind(id)
                .bind(i64::try_from(victim.0).unwrap_or(0))
                .execute(&mut **tx)
                .await?;
                out.touched.insert(id);
            }
        }
        K::PlayerRevived { player, .. } => {
            if let Some(id) = match_id {
                sqlx::query(
                    "UPDATE match_players SET alive = true WHERE match_id = $1 AND steam_id = $2",
                )
                .bind(id)
                .bind(i64::try_from(player.0).unwrap_or(0))
                .execute(&mut **tx)
                .await?;
                out.touched.insert(id);
            }
        }
        K::TeamEliminated { team_key } => {
            if let Some(id) = match_id {
                sqlx::query("UPDATE match_teams SET eliminated = true WHERE match_id = $1 AND team_key = $2")
                    .bind(id)
                    .bind(team_key)
                    .execute(&mut **tx)
                    .await?;
                out.touched.insert(id);
            }
        }
        // `Unknown` never reaches here (filtered in `persist_batch`).
        K::PlayerDowned { .. }
        | K::PlayerConnected { .. }
        | K::PlayerDisconnected { .. }
        | K::Unknown => {}
    }
    Ok(resolved)
}

/// serde name of a unit-variant enum (`"5v5"`, `"na"`).
pub fn enum_name<T: serde::Serialize>(v: &T) -> String {
    serde_json::to_value(v)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_else(|| "other".into())
}
