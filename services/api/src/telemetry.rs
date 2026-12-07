//! Signed telemetry ingest: `POST /v1/telemetry/batch`.
//!
//! Pipeline: read the raw body -> look up the server named by `X-CSL-Server` (current secret
//! plus the previous one while its rotation grace lasts) -> [`csl_telemetry::ingest::verify_request_with`]
//! (signature over the **raw body bytes**, `X-CSL-Timestamp` skew, JSON decode, structural
//! validation incl. `X-CSL-Server == body.server_id`) -> persist in one transaction, with replay
//! protection by the Postgres [`crate::seqguard`] (ADR-0011 window), `event_id` dedupe and
//! match/round/roster state updates -> [`HighlightSink`] -> realtime fan-out.
//!
//! Status mapping: unknown server / missing or malformed headers / bad signature / skew -> 401
//! (indistinguishable, so server ids cannot be enumerated), malformed or invalid batch -> 400,
//! oversized body -> 413. Ack (`TelemetryAck`): `accepted` stored, `duplicates` replays,
//! `ignored` unknown event kinds (C-4) and `seq` values older than the replay window.

use crate::error::{ApiErr, ApiResult};
use crate::highlights::SinkBatch;
use crate::realtime;
use crate::state::{AppState, ClientIp, now_ms};
use axum::Json;
use axum::body::to_bytes;
use axum::extract::{Request, State};
use axum::http::HeaderMap;
use csl_contracts::api::TelemetryAck;
use csl_contracts::ids::{MatchId, ServerId};
use csl_contracts::telemetry::{HEADER_SERVER, TelemetryBatch, TelemetryEvent, TelemetryEventKind};
use csl_telemetry::batch::BatchLimits;
use csl_telemetry::ingest::{Headers, IngestError, verify_request_with};
use csl_telemetry::replay::{SeqGuardError, SeqOutcome};
use sqlx::{Postgres, Row, Transaction};
use std::collections::{BTreeSet, HashMap};
use uuid::Uuid;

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

struct HeaderView<'a>(&'a HeaderMap);

impl Headers for HeaderView<'_> {
    fn get(&self, name: &str) -> Option<&str> {
        self.0.get(name).and_then(|v| v.to_str().ok())
    }
}

/// Secrets currently acceptable for a server: `(current + unexpired previous, epoch)`.
async fn server_secrets(
    state: &AppState,
    server_id: Uuid,
) -> ApiResult<Option<(Vec<Vec<u8>>, i32)>> {
    let row = sqlx::query(
        "SELECT secret_enc, secret_epoch, prev_secret_enc, prev_secret_expires_at
         FROM game_servers WHERE id = $1 AND active",
    )
    .bind(server_id)
    .fetch_optional(&state.db)
    .await?;
    let Some(row) = row else { return Ok(None) };
    let open = |enc: &[u8]| {
        state.secrets.open(server_id.as_bytes(), enc).map_err(|_| {
            tracing::error!(server = %server_id, "cannot decrypt server secret (wrong CSL_SECRET_KEY?)");
            ApiErr::internal()
        })
    };
    let enc: Vec<u8> = row.try_get("secret_enc")?;
    let epoch: i32 = row.try_get("secret_epoch")?;
    let mut secrets = vec![open(&enc)?];
    let prev: Option<Vec<u8>> = row.try_get("prev_secret_enc")?;
    let prev_until: Option<i64> = row.try_get("prev_secret_expires_at")?;
    if let (Some(prev), Some(until)) = (prev, prev_until)
        && until > now_ms()
    {
        secrets.push(open(&prev)?);
    }
    Ok(Some((secrets, epoch)))
}

fn ingest_error(server: Option<Uuid>, e: &IngestError) -> ApiErr {
    match e {
        IngestError::BodyTooLarge => ApiErr::too_large("telemetry batch too large"),
        IngestError::Json(_) | IngestError::Batch(_) => {
            ApiErr::validation(format!("invalid telemetry batch: {e}"))
        }
        IngestError::MissingHeader(_)
        | IngestError::BadServerHeader
        | IngestError::UnknownServer
        | IngestError::Signature(_) => {
            tracing::warn!(?server, error = %e, "telemetry request rejected");
            ApiErr::unauthorized("invalid telemetry credentials")
        }
    }
}

/// Rules the backend needs on top of `csl_telemetry::batch::validate_batch`: a match cannot be
/// created without its key or without a roster. The map name (F-19) is validated by the library
/// (`BatchError::InvalidMapName`, i.e. `csl_contracts::telemetry::is_valid_map_name`) before
/// this runs; the duplicate check here was removed in T2.15 (F-34, review m-11) once
/// `tests::library_rejects_every_invalid_map_name` pinned the equivalence.
fn backend_checks(batch: &TelemetryBatch) -> Result<(), String> {
    for ev in &batch.events {
        if let TelemetryEventKind::MatchStarted { teams, .. } = &ev.kind {
            if ev.match_key.is_none() {
                return Err("match_started requires match_key".into());
            }
            if teams.is_empty() {
                return Err("match_started needs at least one team".into());
            }
        }
    }
    Ok(())
}

/// `POST /v1/telemetry/batch`
pub async fn ingest(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    headers: HeaderMap,
    req: Request,
) -> ApiResult<Json<TelemetryAck>> {
    state.check_rate(&format!("telemetry:{ip}"), 1200)?;
    let body = to_bytes(req.into_body(), state.cfg.telemetry_body_limit)
        .await
        .map_err(|_| ApiErr::too_large("telemetry batch too large"))?;

    let view = HeaderView(&headers);
    let header_server: Option<Uuid> = Headers::get(&view, HEADER_SERVER)
        .and_then(|s| s.trim().parse::<ServerId>().ok())
        .map(|s| s.0);
    let secrets = match header_server {
        Some(id) => server_secrets(&state, id).await?,
        None => None,
    };
    let epoch = secrets.as_ref().map_or(0, |(_, e)| *e);
    let lookup = |sid: ServerId| {
        secrets
            .as_ref()
            .filter(|_| Some(sid.0) == header_server)
            .map(|(s, _)| s.clone())
    };
    let verified = verify_request_with(&view, &body, lookup, now_ms(), &BatchLimits::default())
        .map_err(|e| ingest_error(header_server, &e))?;
    let server_id = verified.server_id.0;
    let batch = verified.batch;
    backend_checks(&batch).map_err(ApiErr::validation)?;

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
    crate::highlights::publish_all(state, server_id, &highlights).await;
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
        match crate::seqguard::check_and_record(&mut tx, ServerId(server_id), epoch, ev.seq).await {
            Ok(SeqOutcome::Fresh) => {}
            Ok(SeqOutcome::Duplicate) => {
                out.duplicates += 1;
                continue;
            }
            // Older than the replay window: cannot be told apart from a replay -> not stored.
            Err(SeqGuardError::TooOld { .. }) => {
                out.ignored += 1;
                continue;
            }
            Err(SeqGuardError::Storage(e)) => return Err(sqlx::Error::Protocol(e)),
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
            map,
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
                    tournament_name, format, region, status, started_at, map)
                 VALUES ($1,$2,$3,$4,$5,$6,$7,$8,'live',$9,$10)
                 ON CONFLICT (server_id, match_key) DO UPDATE SET
                    external_ref = COALESCE(EXCLUDED.external_ref, matches.external_ref),
                    tournament_id = COALESCE(EXCLUDED.tournament_id, matches.tournament_id),
                    tournament_name = COALESCE(EXCLUDED.tournament_name, matches.tournament_name),
                    format = EXCLUDED.format, region = EXCLUDED.region,
                    map = COALESCE(EXCLUDED.map, matches.map)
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
            .bind(map.as_deref())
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

#[cfg(test)]
mod tests {
    use csl_contracts::ids::{EventId, ServerId, SteamId};
    use csl_contracts::telemetry::{
        MAX_MAP_NAME_CHARS, Region, TeamFormat, TeamRoster, TelemetryBatch, TelemetryEvent,
        TelemetryEventKind, is_valid_map_name,
    };
    use csl_telemetry::batch::{BatchError, BatchLimits, validate_batch};

    fn start_with_map(server: ServerId, map: &str, now: i64) -> TelemetryBatch {
        TelemetryBatch {
            protocol: csl_contracts::PROTOCOL_VERSION,
            server_id: server,
            plugin_version: "t".into(),
            events: vec![TelemetryEvent {
                event_id: EventId::new(),
                seq: 1,
                occurred_at: now,
                match_key: Some("m".into()),
                round: None,
                kind: TelemetryEventKind::MatchStarted {
                    format: TeamFormat::TwoVTwo,
                    region: Region::Eu,
                    teams: vec![TeamRoster {
                        team_key: "a".into(),
                        name: "A".into(),
                        players: vec![SteamId(76_561_198_000_000_001)],
                    }],
                    external_ref: None,
                    tournament_name: None,
                    map: Some(map.to_owned()),
                },
            }],
        }
    }

    /// F-34 / m-11: the ingest path (`verify_request_with` → `validate_batch` with
    /// `BatchLimits::default()`) rejects exactly the map names `is_valid_map_name` rejects, so
    /// the API needs no map check of its own.
    #[test]
    fn library_rejects_every_invalid_map_name() {
        let server = ServerId::new();
        let now = 1_800_000_000_000;
        let long_ok = "M".repeat(MAX_MAP_NAME_CHARS);
        let too_long = "M".repeat(MAX_MAP_NAME_CHARS + 1);
        let wide_ok = "\u{00e9}".repeat(MAX_MAP_NAME_CHARS);
        let corpus: Vec<&str> = vec![
            "",
            " ",
            "   ",
            "\t",
            "line\nbreak",
            "nul\0byte",
            "\u{202E}gnirts",
            "zero\u{200B}width",
            "\u{7f}del",
            &too_long,
            "Procedural Map",
            "Barren 4000",
            "Hapis Island",
            "custom_map-v2.1 (CSL)",
            "Карта",
            &long_ok,
            &wide_ok,
            " padded ",
        ];
        for map in corpus {
            let res = validate_batch(
                &start_with_map(server, map, now),
                server,
                now,
                &BatchLimits::default(),
            );
            if is_valid_map_name(map) {
                assert_eq!(res, Ok(()), "{map:?} is valid");
            } else {
                assert!(
                    matches!(res, Err(BatchError::InvalidMapName { index: 0 })),
                    "{map:?}: {res:?}"
                );
            }
        }
    }
}
