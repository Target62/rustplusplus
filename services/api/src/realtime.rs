//! Realtime: `GET /v1/realtime` WebSocket, live-match queries and ingest fan-out.
//!
//! Auth (SEC-013): `Sec-WebSocket-Protocol: csl.v1, bearer.<token>` (what the desktop sends;
//! keeps the token out of URLs and therefore out of proxy/CDN access logs) or, for non-browser
//! clients, `Authorization: Bearer <token>`. A token in the query string (`?access_token=`) is
//! refused with `400` and never looked up. The server selects `csl.v1`, sends
//! `Hello` first, answers `Ping` with `Pong`, pushes `MatchUpdate` / `MatchEnded` /
//! `FeedEvent` / `HighlightDetected`, and processes `HighlightAck`. It pings every
//! `ws_heartbeat`, closes after `ws_idle_timeout` without any inbound frame, and closes when the
//! token family is revoked (logout, refresh-reuse) or its refresh lifetime ends, and (F-45) when
//! the access token presented at the upgrade expires (`Goodbye { token_expired }`, a per-socket
//! timer; the desktop refreshes and reconnects); each of these deliberate closes is preceded by
//! `Goodbye { reason }`.
//!
//! SEC-021: upgrades are rate limited per client IP bucket (before the token is looked up) and
//! per user, and the number of concurrent sockets is capped per user and per IP bucket
//! ([`crate::hub::Hub::acquire_socket`]); over a limit the handshake is answered `429
//! rate_limited` with `Retry-After`.
//!
//! F-31: revocation is pushed. Every revocation path (`auth::revoke_family`,
//! `auth::revoke_user_families` — logout, `DELETE /v1/me`, role changes — and refresh-token
//! reuse in `auth::rotate_refresh`) calls [`crate::hub::Hub::revoke_families`] after its commit,
//! which signals the socket out of band (not through the bounded message queue); the session
//! sends `Goodbye { session_revoked }` and closes at once. In `postgres` mode the bus (ADR-0018)
//! carries the revocation to every instance; the periodic re-check every `CSL_WS_REVALIDATE_S`
//! (default 60 s) stays as the backstop for a lost notification and for family expiry. An unparsable client frame is
//! answered with `Error` (after 10 of them: `Goodbye { protocol_violation }` + close); an
//! unknown-but-well-formed message type is ignored (ADR-0011). A consumer whose bounded queue
//! overflows is disconnected (see [`crate::hub`]).

use crate::auth::{AuthUser, authenticate_token, bearer_from_headers};
use crate::error::{ApiErr, ApiResult};
use crate::hub::{CapExceeded, SocketCaps, SocketPermit};
use crate::ratelimit::Limit;
use crate::state::{AppState, ClientIp, now_ms};
use crate::telemetry::IngestOutcome;
use axum::Json;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::{RawQuery, State};
use axum::http::HeaderMap;
use axum::response::Response;
use csl_contracts::PROTOCOL_VERSION;
use csl_contracts::api::{ApiErrorCode, Role};
use csl_contracts::ids::{EventId, HighlightId, MatchId, UserId};
use csl_contracts::realtime::{ClientMessage, GoodbyeReason, LiveMatch, LiveTeam, ServerMessage};
use csl_contracts::telemetry::TelemetryEventKind;
use sqlx::Row;
use std::collections::HashMap;
use uuid::Uuid;

pub const SUBPROTOCOL: &str = "csl.v1";
const MAX_WS_MESSAGE: usize = 64 * 1024;
/// `Retry-After` for a refused socket over the concurrency cap (SEC-021).
const CAP_RETRY_AFTER_S: u64 = 30;

fn token_from_subprotocol(headers: &HeaderMap) -> Option<String> {
    headers
        .get("sec-websocket-protocol")?
        .to_str()
        .ok()?
        .split(',')
        .map(str::trim)
        .find_map(|p| p.strip_prefix("bearer.").map(str::to_owned))
}

/// SEC-013: whether the query string carries a credential parameter.
fn query_has_token(query: Option<&str>) -> bool {
    query.is_some_and(|q| {
        url::form_urlencoded::parse(q.as_bytes())
            .any(|(k, _)| k.eq_ignore_ascii_case("access_token") || k.eq_ignore_ascii_case("token"))
    })
}

/// Rate-limit / cap bucket of a resolved client IP string (IPv4 /32, IPv6 /64).
fn ip_bucket(ip: &str) -> String {
    ip.parse()
        .map(crate::ratelimit::ip_bucket)
        .unwrap_or_else(|_| ip.to_owned())
}

/// `GET /v1/realtime`
pub async fn ws_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
    ClientIp(ip): ClientIp,
    ws: WebSocketUpgrade,
) -> Result<Response, ApiErr> {
    if query_has_token(query.as_deref()) {
        return Err(ApiErr::validation(
            "tokens in the URL are not accepted; send `Sec-WebSocket-Protocol: csl.v1, \
             bearer.<token>`",
        ));
    }
    // SEC-308: once shutdown has begun, a new socket would only hold up the graceful drain.
    if state.hub.is_closing() {
        return Err(ApiErr::unavailable("server is shutting down", 5));
    }
    let bucket = ip_bucket(&ip);
    // SEC-021: counted before the token lookup, so unauthenticated floods are limited too.
    state.limit(Limit::WsUpgradeIp, &bucket)?;
    let token = token_from_subprotocol(&headers)
        .or_else(|| bearer_from_headers(&headers))
        .ok_or_else(|| ApiErr::unauthorized("missing bearer token"))?;
    let user = authenticate_token(&state, &token).await?;
    state.limit(Limit::WsUpgradeUser, user.user_id)?;
    let caps = SocketCaps {
        per_user: state.cfg.ws_max_per_user,
        per_ip: state.cfg.ws_max_per_ip,
    };
    let permit = state
        .hub
        .acquire_socket(user.user_id, &bucket, caps)
        .map_err(|which| {
            tracing::warn!(user = %user.user_id, ?which, "realtime socket cap reached");
            let mut e = ApiErr::rate_limited(CAP_RETRY_AFTER_S);
            e.message = match which {
                CapExceeded::User => "too many open realtime connections for this account",
                CapExceeded::Ip => "too many open realtime connections from this address",
            }
            .to_owned();
            e
        })?;
    Ok(ws
        .protocols([SUBPROTOCOL])
        .max_message_size(MAX_WS_MESSAGE)
        .max_frame_size(MAX_WS_MESSAGE)
        .on_upgrade(move |socket| session(socket, state, user, permit)))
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

async fn session(mut socket: WebSocket, state: AppState, user: AuthUser, permit: SocketPermit) {
    // F-31: registered with its token family, so a revocation reaches it immediately.
    let mut sub = state.hub.subscribe_session(
        user.user_id,
        user.has_role(Role::Editor),
        Some(user.family_id),
    );
    let (id, user_id) = (sub.id, user.user_id);
    run_session(&mut socket, &state, &user, &mut sub.rx, &mut sub.revoked).await;
    state.hub.unsubscribe(user_id, id);
    // SEC-021: the slot is released only once the socket is gone.
    drop(permit);
}

/// Whether the socket's token family is still valid (not revoked, not past its lifetime).
async fn family_alive(state: &AppState, user: &AuthUser) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM token_families
                        WHERE id = $1 AND revoked_at IS NULL AND expires_at > $2)",
    )
    .bind(user.family_id)
    .bind(now_ms())
    .fetch_one(&state.db)
    .await
}

async fn run_session(
    socket: &mut WebSocket,
    state: &AppState,
    user: &AuthUser,
    rx: &mut tokio::sync::mpsc::Receiver<ServerMessage>,
    revoked: &mut tokio::sync::oneshot::Receiver<GoodbyeReason>,
) {
    // F-31: a revocation committed between the token check of the upgrade request and the hub
    // registration above would have missed this socket; the registration happened first, so
    // any later revocation is pushed and this check sees every earlier one.
    if matches!(family_alive(state, user).await, Ok(false)) {
        goodbye(
            socket,
            GoodbyeReason::SessionRevoked,
            1008,
            "session revoked",
        )
        .await;
        return;
    }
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
    // F-45: the socket lives no longer than the access token it was opened with. A per-socket
    // timer (no polling); a token that expired between the upgrade and here fires at once.
    let token_left = u64::try_from(user.access_expires_at - now_ms()).unwrap_or(0);
    let token_expiry = tokio::time::sleep(std::time::Duration::from_millis(token_left));
    tokio::pin!(token_expiry);
    let mut last_inbound = tokio::time::Instant::now();
    let mut bad_frames = 0u32;
    // `false` once the hub dropped the revocation sender (slow consumer, handled below).
    let mut revocable = true;

    loop {
        tokio::select! {
            // Revocation first: once signalled, nothing else is delivered.
            biased;
            r = &mut *revoked, if revocable => match r {
                Ok(GoodbyeReason::ServerShutdown) => {
                    // m-5: 1001 "going away", not a policy close: the client just reconnects.
                    goodbye(socket, GoodbyeReason::ServerShutdown, 1001, "server shutting down").await;
                    return;
                }
                Ok(reason) => {
                    goodbye(socket, reason, 1008, "session revoked").await;
                    return;
                }
                Err(_) => revocable = false,
            },
            () = &mut token_expiry => {
                goodbye(socket, GoodbyeReason::TokenExpired, 1008, "access token expired").await;
                return;
            }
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
            // Backstop (F-31): revocations on another API instance, family expiry.
            _ = revalidate.tick() => {
                if matches!(family_alive(state, user).await, Ok(false)) {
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

/// The ADR-0012 view of a match: score, size and round, **never** the alive count (ADR-0012a,
/// SEC-202: this is the only view any realtime or REST caller gets, staff included).
async fn live_match(
    state: &AppState,
    match_id: Uuid,
    own_team_key: Option<String>,
) -> Result<Option<LiveMatch>, sqlx::Error> {
    let Some(m) = sqlx::query(
        "SELECT format, region, tournament_name, current_round, started_at, map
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
                (SELECT count(*) FROM match_players p WHERE p.match_id = t.match_id AND p.team_key = t.team_key) AS size
         FROM match_teams t WHERE t.match_id = $1 ORDER BY t.team_key",
    )
    .bind(match_id)
    .fetch_all(&state.db)
    .await?;
    let mut live_teams = Vec::with_capacity(teams.len());
    for t in teams {
        let score: i32 = t.try_get("score")?;
        let size: i64 = t.try_get("size")?;
        live_teams.push(LiveTeam {
            team_key: t.try_get("team_key")?,
            name: t.try_get("name")?,
            score: u32::try_from(score).unwrap_or(0),
            // ADR-0012 / ADR-0012a: the live alive count is withheld from everyone.
            alive: None,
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
        map: m.try_get("map")?,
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
    // ADR-0012 / ADR-0012a: the same view without alive counts for every caller; a staff
    // account that is not on a live roster gets `null`, like any other non-player.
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
//
// ADR-0012 (SEC-003) and ADR-0012a (SEC-202) enforcement. Every recipient of a match's
// messages gets the *player view*, whether it is a roster member or a staff observer (an
// editor/admin connection that is not on the roster; it receives the same messages with
// `own_team_key: None`). While a round is live: `MatchUpdate` only on match/round boundaries
// (never per kill: the timing of an update would reveal that someone died), always with
// `alive: None`; **no** `FeedEvent`s. When a round ends, the round's kill feed is sent first
// (replayed from the stored telemetry, ascending), followed by `RoundEnded` and the score
// `MatchUpdate`. A kill that arrives after its round already ended (late/out-of-order delivery)
// is sent immediately. Own highlights (`HighlightDetected`) are pushed to their owner as soon as
// they finalize; the desktop holds the notification until `RoundEnded`.
//
// There is no live staff branch any more (SEC-202): a caster/observer view with a broadcast
// delay needs a CSL product decision first (ADR-0012a).

struct Member {
    user: UserId,
    team_key: String,
}

/// Roster members of `match_id` that are connected right now.
async fn connected_members(state: &AppState, match_id: Uuid) -> Result<Vec<Member>, sqlx::Error> {
    if state.hub.connected_users().is_empty() {
        return Ok(vec![]);
    }
    let rows = sqlx::query(
        "SELECT u.id AS user_id, mp.team_key FROM match_players mp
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
                team_key: r.try_get("team_key")?,
            });
        }
    }
    Ok(out)
}

/// Push `MatchUpdate`, `RoundEnded`, `MatchEnded` and kill-feed `FeedEvent`s for a persisted
/// batch, applying ADR-0012. Best effort: failures are logged, never propagated (the events
/// are already durable).
pub async fn publish_ingest(state: &AppState, outcome: &IngestOutcome) {
    if let Err(e) = publish_inner(state, outcome).await {
        tracing::warn!(error = %e, "realtime publication failed");
    }
}

fn kill_text(
    names: &HashMap<i64, String>,
    attacker: Option<u64>,
    victim: u64,
    weapon: Option<&str>,
    headshot: bool,
) -> String {
    let name = |id: u64| {
        names
            .get(&(id as i64))
            .cloned()
            .unwrap_or_else(|| format!("Player {id}"))
    };
    match attacker {
        Some(a) => format!(
            "{} killed {}{}{}",
            name(a),
            name(victim),
            weapon.map(|w| format!(" with {w}")).unwrap_or_default(),
            if headshot { " (headshot)" } else { "" }
        ),
        None => format!("{} died", name(victim)),
    }
}

fn feed_event(
    names: &HashMap<i64, String>,
    ev: &csl_contracts::telemetry::TelemetryEvent,
) -> Option<ServerMessage> {
    let TelemetryEventKind::PlayerKilled {
        attacker,
        victim,
        weapon,
        headshot,
        ..
    } = &ev.kind
    else {
        return None;
    };
    Some(ServerMessage::FeedEvent {
        event_id: EventId(ev.event_id.0),
        text: kill_text(
            names,
            attacker.map(|a| a.0),
            victim.0,
            weapon.as_deref(),
            *headshot,
        ),
        occurred_at: ev.occurred_at,
    })
}

fn kill_steam_ids(ev: &csl_contracts::telemetry::TelemetryEvent, into: &mut Vec<i64>) {
    if let TelemetryEventKind::PlayerKilled {
        attacker, victim, ..
    } = &ev.kind
    {
        into.extend(attacker.iter().filter_map(|a| i64::try_from(a.0).ok()));
        into.extend(i64::try_from(victim.0).ok());
    }
}

async fn display_names(
    state: &AppState,
    steam_ids: &[i64],
) -> Result<HashMap<i64, String>, sqlx::Error> {
    if steam_ids.is_empty() {
        return Ok(HashMap::new());
    }
    Ok(
        sqlx::query("SELECT steam_id, display_name FROM users WHERE steam_id = ANY($1)")
            .bind(steam_ids)
            .fetch_all(&state.db)
            .await?
            .into_iter()
            .filter_map(|r| Some((r.try_get("steam_id").ok()?, r.try_get("display_name").ok()?)))
            .collect(),
    )
}

/// Who receives a match's messages: a connected roster member (`team_key` set, every
/// connection of the user) or a staff observer (`team_key: None`, staff connections only).
/// Both get exactly the same ADR-0012 player view (ADR-0012a).
struct Recipient {
    user: UserId,
    team_key: Option<String>,
    observer: bool,
}

impl Recipient {
    fn send(&self, state: &AppState, msg: &ServerMessage) {
        if self.observer {
            state.hub.send_staff(self.user, msg);
        } else {
            state.hub.send(self.user, msg);
        }
    }
}

pub(crate) async fn publish_inner(
    state: &AppState,
    outcome: &IngestOutcome,
) -> Result<(), sqlx::Error> {
    if state.hub.connected_users().is_empty() {
        return Ok(());
    }
    let staff: Vec<UserId> = state.hub.connected_staff();

    // (match, round) pairs whose round ended in this batch.
    let mut round_ends: Vec<(Uuid, u32, Option<String>)> = Vec::new();
    // Matches whose visible state changed (boundaries only; ADR-0012).
    let mut boundary: std::collections::BTreeSet<Uuid> = std::collections::BTreeSet::new();
    for (ev, mid) in outcome.accepted.iter().zip(&outcome.event_matches) {
        let Some(mid) = mid else { continue };
        match &ev.kind {
            TelemetryEventKind::RoundEnded {
                round,
                winner_team_key,
            } => {
                round_ends.push((*mid, *round, winner_team_key.clone()));
                boundary.insert(*mid);
            }
            TelemetryEventKind::MatchStarted { .. } | TelemetryEventKind::RoundStarted { .. } => {
                boundary.insert(*mid);
            }
            _ => {}
        }
    }

    // Recipients per match: connected roster members, then staff observers (connected staff
    // not on the roster). A staff member on the roster is a member like everyone else.
    let mut recipients: HashMap<Uuid, Vec<Recipient>> = HashMap::new();
    for id in outcome
        .touched
        .iter()
        .copied()
        .chain(outcome.ended.iter().map(|(id, _)| *id))
        .chain(outcome.event_matches.iter().flatten().copied())
    {
        if let std::collections::hash_map::Entry::Vacant(slot) = recipients.entry(id) {
            let members = connected_members(state, id).await?;
            let mut list: Vec<Recipient> = members
                .iter()
                .map(|m| Recipient {
                    user: m.user,
                    team_key: Some(m.team_key.clone()),
                    observer: false,
                })
                .collect();
            list.extend(
                staff
                    .iter()
                    .filter(|u| !members.iter().any(|m| m.user == **u))
                    .map(|u| Recipient {
                        user: *u,
                        team_key: None,
                        observer: true,
                    }),
            );
            slot.insert(list);
        }
    }
    let to = |mid: &Uuid| -> &[Recipient] { recipients.get(mid).map_or(&[], Vec::as_slice) };

    let mut steam_ids: Vec<i64> = Vec::new();
    for ev in &outcome.accepted {
        kill_steam_ids(ev, &mut steam_ids);
    }
    // The withheld kill feed of every round that ended in this batch.
    let mut round_dumps: Vec<(Uuid, u32, Vec<csl_contracts::telemetry::TelemetryEvent>)> =
        Vec::new();
    for (mid, round, _) in &round_ends {
        if to(mid).is_empty() {
            continue;
        }
        let r = i32::try_from(*round).unwrap_or(i32::MAX);
        let rows = sqlx::query(
            "SELECT payload FROM telemetry_events
             WHERE match_id = $1 AND round = $2 AND kind = 'player_killed'
             ORDER BY occurred_at, seq",
        )
        .bind(mid)
        .bind(r)
        .fetch_all(&state.db)
        .await?;
        let evs: Vec<_> = rows
            .into_iter()
            .filter_map(|r| {
                serde_json::from_value::<csl_contracts::telemetry::TelemetryEvent>(
                    r.try_get("payload").ok()?,
                )
                .ok()
            })
            .collect();
        for ev in &evs {
            kill_steam_ids(ev, &mut steam_ids);
        }
        round_dumps.push((*mid, *round, evs));
    }
    let names = display_names(state, &steam_ids).await?;

    let mut ended_rounds: HashMap<(Uuid, i32), bool> = HashMap::new();
    // Kills in this batch are never sent live. A kill of a round that had already ended before
    // this batch (late delivery) is sent now; kills of a round ending in this batch go out with
    // its dump below; everything else waits for its `RoundEnded`.
    for (ev, mid) in outcome.accepted.iter().zip(&outcome.event_matches) {
        let Some(mid) = mid else { continue };
        let Some(msg) = feed_event(&names, ev) else {
            continue;
        };
        let rs = to(mid);
        if rs.is_empty() {
            continue;
        }
        let round = ev.round;
        let in_this_dump = round_ends
            .iter()
            .any(|(m, r, _)| m == mid && Some(*r) == round);
        if in_this_dump {
            continue;
        }
        let Some(r) = round.and_then(|r| i32::try_from(r).ok()) else {
            continue; // unknown round: withhold (never leak)
        };
        // m-6: one lookup per (match, round) of the batch, not one per kill.
        let ended = match ended_rounds.get(&(*mid, r)) {
            Some(e) => *e,
            None => {
                let e: bool = sqlx::query_scalar(
                    "SELECT EXISTS (SELECT 1 FROM rounds WHERE match_id = $1 AND round = $2 AND ended_at IS NOT NULL)",
                )
                .bind(mid)
                .bind(r)
                .fetch_one(&state.db)
                .await?;
                ended_rounds.insert((*mid, r), e);
                e
            }
        };
        if ended {
            for rc in rs {
                rc.send(state, &msg);
            }
        }
    }

    // Round end: the withheld feed first, then `RoundEnded`.
    for (mid, round, evs) in &round_dumps {
        let winner = round_ends
            .iter()
            .find(|(m, r, _)| m == mid && r == round)
            .and_then(|(_, _, w)| w.clone());
        let feed: Vec<ServerMessage> = evs.iter().filter_map(|e| feed_event(&names, e)).collect();
        let end = ServerMessage::RoundEnded {
            match_id: MatchId(*mid),
            round: *round,
            winner_team_key: winner,
        };
        for rc in to(mid) {
            for f in &feed {
                rc.send(state, f);
            }
            rc.send(state, &end);
        }
    }

    // Match state, on boundaries only.
    let ended: Vec<Uuid> = outcome.ended.iter().map(|(id, _)| *id).collect();
    for id in &outcome.touched {
        if ended.contains(id) || !boundary.contains(id) {
            continue;
        }
        let rs = to(id);
        if rs.is_empty() {
            continue;
        }
        if let Some(base) = live_match(state, *id, None).await? {
            for rc in rs {
                let mut live = base.clone();
                live.own_team_key = rc.team_key.clone();
                rc.send(state, &ServerMessage::MatchUpdate { live });
            }
        }
    }
    for (id, winner) in &outcome.ended {
        let msg = ServerMessage::MatchEnded {
            match_id: MatchId(*id),
            winner_team_key: winner.clone(),
        };
        for rc in to(id) {
            rc.send(state, &msg);
        }
    }
    Ok(())
}
