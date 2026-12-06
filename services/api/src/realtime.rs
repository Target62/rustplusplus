//! Realtime: `GET /v1/realtime` WebSocket, live-match queries and ingest fan-out.
//!
//! Auth: `Sec-WebSocket-Protocol: csl.v1, bearer.<token>` (preferred; keeps the token out of
//! URLs and logs) or `?access_token=<token>`. The server selects `csl.v1`, sends
//! `Hello` first, answers `Ping` with `Pong`, pushes `MatchUpdate` / `MatchEnded` /
//! `FeedEvent` / `HighlightDetected`, and processes `HighlightAck`. It pings every
//! `ws_heartbeat`, closes after `ws_idle_timeout` without any inbound frame, and closes when the
//! token family is revoked (logout, refresh-reuse) or its refresh lifetime ends; each of these
//! deliberate closes is preceded by `Goodbye { reason }`. An unparsable client frame is
//! answered with `Error` (after 10 of them: `Goodbye { protocol_violation }` + close); an
//! unknown-but-well-formed message type is ignored (ADR-0011). A consumer whose bounded queue
//! overflows is disconnected (see [`crate::hub`]).

use crate::auth::{AuthUser, authenticate_token, bearer_from_headers};
use crate::error::{ApiErr, ApiResult};
use crate::state::{AppState, now_ms};
use crate::telemetry::IngestOutcome;
use axum::Json;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Query, State};
use axum::http::HeaderMap;
use axum::response::Response;
use csl_contracts::PROTOCOL_VERSION;
use csl_contracts::api::ApiErrorCode;
use csl_contracts::ids::{EventId, HighlightId, MatchId, UserId};
use csl_contracts::realtime::{ClientMessage, GoodbyeReason, LiveMatch, LiveTeam, ServerMessage};
use csl_contracts::telemetry::TelemetryEventKind;
use serde::Deserialize;
use sqlx::Row;
use std::collections::HashMap;
use uuid::Uuid;

pub const SUBPROTOCOL: &str = "csl.v1";
const MAX_WS_MESSAGE: usize = 64 * 1024;

#[derive(Deserialize)]
pub struct WsQuery {
    access_token: Option<String>,
}

fn token_from_subprotocol(headers: &HeaderMap) -> Option<String> {
    headers
        .get("sec-websocket-protocol")?
        .to_str()
        .ok()?
        .split(',')
        .map(str::trim)
        .find_map(|p| p.strip_prefix("bearer.").map(str::to_owned))
}

/// `GET /v1/realtime`
pub async fn ws_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<WsQuery>,
    ws: WebSocketUpgrade,
) -> Result<Response, ApiErr> {
    let token = token_from_subprotocol(&headers)
        .or_else(|| bearer_from_headers(&headers))
        .or(q.access_token)
        .ok_or_else(|| ApiErr::unauthorized("missing bearer token"))?;
    let user = authenticate_token(&state, &token).await?;
    Ok(ws
        .protocols([SUBPROTOCOL])
        .max_message_size(MAX_WS_MESSAGE)
        .max_frame_size(MAX_WS_MESSAGE)
        .on_upgrade(move |socket| session(socket, state, user)))
}

async fn send_msg(socket: &mut WebSocket, msg: &ServerMessage) -> bool {
    match serde_json::to_string(msg) {
        Ok(text) => socket.send(Message::Text(text.into())).await.is_ok(),
        Err(_) => false,
    }
}

/// `ServerMessage::Goodbye` followed by the close frame (C-13).
async fn goodbye(socket: &mut WebSocket, reason: GoodbyeReason, code: u16, text: &'static str) {
    if send_msg(socket, &ServerMessage::Goodbye { reason }).await {
        close(socket, code, text).await;
    }
}

async fn close(socket: &mut WebSocket, code: u16, reason: &'static str) {
    let _ = socket
        .send(Message::Close(Some(CloseFrame {
            code,
            reason: reason.into(),
        })))
        .await;
}

async fn session(mut socket: WebSocket, state: AppState, user: AuthUser) {
    let mut sub = state.hub.subscribe(user.user_id);
    let (id, user_id) = (sub.id, user.user_id);
    run_session(&mut socket, &state, &user, &mut sub.rx).await;
    state.hub.unsubscribe(user_id, id);
}

async fn run_session(
    socket: &mut WebSocket,
    state: &AppState,
    user: &AuthUser,
    rx: &mut tokio::sync::mpsc::Receiver<ServerMessage>,
) {
    if !send_msg(
        socket,
        &ServerMessage::Hello {
            protocol: PROTOCOL_VERSION,
            server_time_ms: now_ms(),
        },
    )
    .await
    {
        return;
    }
    // Catch the client up on a match already in progress.
    match current_live_match(state, user).await {
        Ok(Some(live)) => {
            if !send_msg(socket, &ServerMessage::MatchUpdate { live }).await {
                return;
            }
        }
        Ok(None) => {}
        Err(e) => tracing::warn!(error = %e.message, "live match lookup failed"),
    }

    let mut heartbeat = tokio::time::interval(state.cfg.ws_heartbeat);
    heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    heartbeat.tick().await;
    let mut revalidate = tokio::time::interval(state.cfg.ws_revalidate);
    revalidate.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    revalidate.tick().await;
    let mut last_inbound = tokio::time::Instant::now();
    let mut bad_frames = 0u32;

    loop {
        tokio::select! {
            inbound = socket.recv() => {
                let Some(Ok(msg)) = inbound else { return };
                last_inbound = tokio::time::Instant::now();
                match msg {
                    Message::Text(text) => match serde_json::from_str::<ClientMessage>(&text) {
                        Ok(ClientMessage::Ping { client_time_ms }) => {
                            let pong = ServerMessage::Pong { client_time_ms, server_time_ms: now_ms() };
                            if !send_msg(socket, &pong).await { return; }
                        }
                        Ok(ClientMessage::HighlightAck { highlight_id, saved }) => {
                            if let Err(e) = ack_highlight(state, user.user_id, highlight_id, saved).await {
                                tracing::warn!(error = %e, "highlight ack failed");
                            }
                        }
                        // Message type from a newer desktop: ignored (ADR-0011).
                        Ok(ClientMessage::Unknown) => {}
                        Err(_) => {
                            bad_frames += 1;
                            if bad_frames > 10 {
                                goodbye(socket, GoodbyeReason::ProtocolViolation, 1008, "too many invalid messages").await;
                                return;
                            }
                            let err = ServerMessage::Error {
                                code: ApiErrorCode::ValidationFailed.as_str().to_owned(),
                                message: "invalid message".to_owned(),
                            };
                            if !send_msg(socket, &err).await { return; }
                        }
                    },
                    Message::Binary(_) => {
                        close(socket, 1003, "binary frames not supported").await;
                        return;
                    }
                    Message::Close(_) => return,
                    Message::Ping(_) | Message::Pong(_) => {}
                }
            }
            outbound = rx.recv() => {
                match outbound {
                    Some(msg) => { if !send_msg(socket, &msg).await { return; } }
                    None => {
                        close(socket, 1013, "slow consumer").await;
                        return;
                    }
                }
            }
            _ = heartbeat.tick() => {
                if last_inbound.elapsed() > state.cfg.ws_idle_timeout {
                    goodbye(socket, GoodbyeReason::IdleTimeout, 1001, "idle timeout").await;
                    return;
                }
                if socket.send(Message::Ping(Vec::new().into())).await.is_err() { return; }
            }
            _ = revalidate.tick() => {
                let alive: Result<bool, sqlx::Error> = sqlx::query_scalar(
                    "SELECT EXISTS (SELECT 1 FROM token_families
                                    WHERE id = $1 AND revoked_at IS NULL AND expires_at > $2)",
                )
                .bind(user.family_id)
                .bind(now_ms())
                .fetch_one(&state.db)
                .await;
                if matches!(alive, Ok(false)) {
                    goodbye(socket, GoodbyeReason::SessionRevoked, 1008, "session revoked").await;
                    return;
                }
            }
        }
    }
}

async fn ack_highlight(
    state: &AppState,
    user: UserId,
    id: HighlightId,
    saved: bool,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE highlights SET status = $3, acked_at = $4
         WHERE id = $1 AND user_id = $2 AND status IN ('detected', 'delivered')",
    )
    .bind(id.0)
    .bind(user.0)
    .bind(if saved { "saved" } else { "skipped" })
    .bind(now_ms())
    .execute(&state.db)
    .await?;
    Ok(())
}

// ------------------------------------------------------------------ live matches

pub async fn live_match(
    state: &AppState,
    match_id: Uuid,
    own_team_key: Option<String>,
) -> Result<Option<LiveMatch>, sqlx::Error> {
    let Some(m) = sqlx::query(
        "SELECT format, region, tournament_name, current_round, started_at
         FROM matches WHERE id = $1",
    )
    .bind(match_id)
    .fetch_optional(&state.db)
    .await?
    else {
        return Ok(None);
    };
    let teams = sqlx::query(
        "SELECT t.team_key, t.name, t.score,
                (SELECT count(*) FROM match_players p WHERE p.match_id = t.match_id AND p.team_key = t.team_key) AS size,
                (SELECT count(*) FROM match_players p WHERE p.match_id = t.match_id AND p.team_key = t.team_key AND p.alive) AS alive
         FROM match_teams t WHERE t.match_id = $1 ORDER BY t.team_key",
    )
    .bind(match_id)
    .fetch_all(&state.db)
    .await?;
    let mut live_teams = Vec::with_capacity(teams.len());
    for t in teams {
        let score: i32 = t.try_get("score")?;
        let size: i64 = t.try_get("size")?;
        let alive: i64 = t.try_get("alive")?;
        live_teams.push(LiveTeam {
            team_key: t.try_get("team_key")?,
            name: t.try_get("name")?,
            score: u32::try_from(score).unwrap_or(0),
            alive: u32::try_from(alive).unwrap_or(0),
            size: u32::try_from(size).unwrap_or(0),
        });
    }
    let format: String = m.try_get("format")?;
    let region: String = m.try_get("region")?;
    let round: Option<i32> = m.try_get("current_round")?;
    Ok(Some(LiveMatch {
        match_id: MatchId(match_id),
        format: serde_json::from_value(serde_json::Value::String(format))
            .unwrap_or(csl_contracts::telemetry::TeamFormat::Other),
        region: serde_json::from_value(serde_json::Value::String(region))
            .unwrap_or(csl_contracts::telemetry::Region::Other),
        tournament_name: m.try_get("tournament_name")?,
        teams: live_teams,
        round: round.and_then(|r| u32::try_from(r).ok()),
        started_at: m.try_get("started_at")?,
        own_team_key,
    }))
}

/// The user's most recent live match, if any.
pub async fn current_live_match(state: &AppState, user: &AuthUser) -> ApiResult<Option<LiveMatch>> {
    let row = sqlx::query(
        "SELECT m.id, mp.team_key FROM matches m
         JOIN match_players mp ON mp.match_id = m.id AND mp.steam_id = $1
         WHERE m.status = 'live' ORDER BY m.started_at DESC LIMIT 1",
    )
    .bind(i64::try_from(user.steam_id.0).unwrap_or(0))
    .fetch_optional(&state.db)
    .await?;
    let Some(row) = row else { return Ok(None) };
    Ok(live_match(state, row.try_get("id")?, row.try_get("team_key")?).await?)
}

/// `GET /v1/matches/live`
pub async fn matches_live(
    State(state): State<AppState>,
    user: AuthUser,
) -> ApiResult<Json<Option<LiveMatch>>> {
    Ok(Json(current_live_match(&state, &user).await?))
}

// ------------------------------------------------------------------ fan-out

struct Member {
    user: UserId,
    steam: i64,
    team_key: String,
}

async fn connected_members(state: &AppState, match_id: Uuid) -> Result<Vec<Member>, sqlx::Error> {
    if state.hub.connected_users().is_empty() {
        return Ok(vec![]);
    }
    let rows = sqlx::query(
        "SELECT u.id AS user_id, mp.steam_id, mp.team_key FROM match_players mp
         JOIN users u ON u.steam_id = mp.steam_id WHERE mp.match_id = $1",
    )
    .bind(match_id)
    .fetch_all(&state.db)
    .await?;
    let mut out = Vec::new();
    for r in rows {
        let user = UserId(r.try_get("user_id")?);
        if state.hub.is_connected(user) {
            out.push(Member {
                user,
                steam: r.try_get("steam_id")?,
                team_key: r.try_get("team_key")?,
            });
        }
    }
    Ok(out)
}

/// Push `MatchUpdate`, `MatchEnded` and kill-feed `FeedEvent`s for a persisted batch.
/// Best effort: failures are logged, never propagated (events are already durable).
pub async fn publish_ingest(state: &AppState, outcome: &IngestOutcome) {
    if let Err(e) = publish_inner(state, outcome).await {
        tracing::warn!(error = %e, "realtime publication failed");
    }
}

async fn publish_inner(state: &AppState, outcome: &IngestOutcome) -> Result<(), sqlx::Error> {
    if state.hub.connected_users().is_empty() {
        return Ok(());
    }
    let mut members: HashMap<Uuid, Vec<Member>> = HashMap::new();
    for id in outcome
        .touched
        .iter()
        .copied()
        .chain(outcome.ended.iter().map(|(id, _)| *id))
    {
        if let std::collections::hash_map::Entry::Vacant(slot) = members.entry(id) {
            slot.insert(connected_members(state, id).await?);
        }
    }

    // Feed events for kills.
    let mut steam_ids: Vec<i64> = Vec::new();
    for ev in &outcome.accepted {
        if let TelemetryEventKind::PlayerKilled {
            attacker, victim, ..
        } = &ev.kind
        {
            steam_ids.extend(attacker.iter().map(|a| a.0 as i64));
            steam_ids.push(victim.0 as i64);
        }
    }
    let names: HashMap<i64, String> = if steam_ids.is_empty() {
        HashMap::new()
    } else {
        sqlx::query("SELECT steam_id, display_name FROM users WHERE steam_id = ANY($1)")
            .bind(&steam_ids)
            .fetch_all(&state.db)
            .await?
            .into_iter()
            .filter_map(|r| Some((r.try_get("steam_id").ok()?, r.try_get("display_name").ok()?)))
            .collect()
    };
    let name = |id: u64| {
        names
            .get(&(id as i64))
            .cloned()
            .unwrap_or_else(|| format!("Player {id}"))
    };
    for (ev, match_id) in outcome.accepted.iter().zip(&outcome.event_matches) {
        let Some(mid) = match_id else { continue };
        let Some(ms) = members.get(mid) else { continue };
        if let TelemetryEventKind::PlayerKilled {
            attacker,
            victim,
            weapon,
            headshot,
            ..
        } = &ev.kind
        {
            let text = match attacker {
                Some(a) => format!(
                    "{} killed {}{}{}",
                    name(a.0),
                    name(victim.0),
                    weapon
                        .as_deref()
                        .map(|w| format!(" with {w}"))
                        .unwrap_or_default(),
                    if *headshot { " (headshot)" } else { "" }
                ),
                None => format!("{} died", name(victim.0)),
            };
            let msg = ServerMessage::FeedEvent {
                event_id: EventId(ev.event_id.0),
                text,
                occurred_at: ev.occurred_at,
            };
            for m in ms {
                state.hub.send(m.user, &msg);
            }
        }
    }

    // Match state.
    let ended: Vec<Uuid> = outcome.ended.iter().map(|(id, _)| *id).collect();
    for id in &outcome.touched {
        if ended.contains(id) {
            continue;
        }
        let Some(ms) = members.get(id).filter(|m| !m.is_empty()) else {
            continue;
        };
        if let Some(base) = live_match(state, *id, None).await? {
            for m in ms {
                let mut live = base.clone();
                live.own_team_key = Some(m.team_key.clone());
                let _ = m.steam;
                state.hub.send(m.user, &ServerMessage::MatchUpdate { live });
            }
        }
    }
    for (id, winner) in &outcome.ended {
        if let Some(ms) = members.get(id) {
            let msg = ServerMessage::MatchEnded {
                match_id: MatchId(*id),
                winner_team_key: winner.clone(),
            };
            for m in ms {
                state.hub.send(m.user, &msg);
            }
        }
    }
    Ok(())
}
