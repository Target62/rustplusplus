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
use crate::ratelimit::Limit;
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
use sqlx::Row;
use std::collections::{BTreeSet, HashMap, HashSet};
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
    state.limit(Limit::TelemetryIp, &ip)?;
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
        // ADR-0018 task 10: in `postgres` mode the fan-out runs from the listener (the outbox
        // row and `in` written by `persist_batch`), on every instance including this one:
        // exactly one delivery path. `single` keeps the direct call.
        if !state.bus.is_cluster() {
            realtime::publish_ingest(&state, &outcome).await;
        }
        // ADR-0018 task 14: in `postgres` mode the engine leader feeds from the outbox row that
        // `persist_batch` wrote; ingest never calls the sink there.
        if !state.bus.is_cluster() {
            run_highlights(&state, ServerId(server_id), &outcome).await;
        }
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
///
/// T2.15 (review m-1 / perf H1): set-based. Per batch, independent of its size: the seq guard
/// ([`crate::seqguard::check_and_record_batch`]: state-row lock, one mark update, one `unnest`
/// insert into the seen set), one lookup of the batch's existing matches, one `unnest` insert of
/// all fresh events (`ON CONFLICT DO NOTHING RETURNING seq` tells which were new), then the
/// state changes in `seq` order. Kill/revive `alive` flips are coalesced into one `unnest`
/// update per run of such events (flushed before any other state change, so ordering against
/// round starts and roster changes is preserved). Only match/round boundary events still cost
/// their own statements. Outcomes are identical to the former per-event loop.
pub async fn persist_batch(
    state: &AppState,
    server_id: Uuid,
    epoch: i32,
    batch: &TelemetryBatch,
) -> Result<IngestOutcome, sqlx::Error> {
    let mut events: Vec<&TelemetryEvent> = batch.events.iter().collect();
    events.sort_by_key(|e| e.seq);
    let mut ignored_kinds = 0u32;
    let received = now_ms();

    // Unknown kinds (newer plugin) are not stored and do not touch the replay guard (C-4).
    let known: Vec<&TelemetryEvent> = events
        .into_iter()
        .filter(|ev| {
            let k = ev.kind.is_known();
            if !k {
                ignored_kinds += 1;
            }
            k
        })
        .collect();
    if known.is_empty() {
        return Ok(IngestOutcome {
            ignored: ignored_kinds,
            ..IngestOutcome::default()
        });
    }

    // ADR-0018 task 10: the transaction runs through the commit helper. In `single` mode the
    // body runs once and nothing is sent or written beyond today's statements; in `postgres`
    // mode its last statement is the outbox row plus the `in` notification, and a `54000` at
    // commit re-runs the whole body (outbox row included) without the notification.
    let known = &known;
    let cluster = state.bus.is_cluster();
    state
        .bus
        .transact_owned(&state.db, |mut tx| async move {
            let r = persist_in(
                &mut tx,
                server_id,
                epoch,
                known,
                ignored_kinds,
                received,
                cluster,
            )
            .await;
            (tx, r)
        })
        .await
}

/// The transaction body of [`persist_batch`] (it may run twice, see there; the commit belongs
/// to the helper). `known` are the batch's known-kind events, ascending `seq`; `ignored_kinds`
/// the unknown ones already counted.
async fn persist_in(
    btx: &mut crate::cluster::BusTx,
    server_id: Uuid,
    epoch: i32,
    known: &[&TelemetryEvent],
    ignored_kinds: u32,
    received: i64,
    cluster: bool,
) -> Result<IngestOutcome, sqlx::Error> {
    let mut out = IngestOutcome {
        ignored: ignored_kinds,
        ..IngestOutcome::default()
    };
    let tx: &mut sqlx::PgConnection = btx.conn();
    let seqs: Vec<u64> = known.iter().map(|e| e.seq).collect();
    let outcomes =
        crate::seqguard::check_and_record_batch(&mut *tx, ServerId(server_id), epoch, &seqs)
            .await
            .map_err(|e| sqlx::Error::Protocol(e.to_string()))?;
    let mut fresh: Vec<&TelemetryEvent> = Vec::with_capacity(known.len());
    for (ev, outcome) in known.iter().copied().zip(outcomes) {
        match outcome {
            Ok(SeqOutcome::Fresh) => fresh.push(ev),
            Ok(SeqOutcome::Duplicate) => out.duplicates += 1,
            // Older than the replay window: cannot be told apart from a replay -> not stored.
            Err(SeqGuardError::TooOld { .. }) => out.ignored += 1,
            Err(SeqGuardError::Storage(e)) => return Err(sqlx::Error::Protocol(e)),
        }
    }
    if fresh.is_empty() {
        return Ok(out);
    }

    // Matches of this batch that already exist (one query instead of one per event).
    let keys: Vec<String> = fresh
        .iter()
        .filter_map(|e| e.match_key.clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let existing: HashMap<String, Uuid> = if keys.is_empty() {
        HashMap::new()
    } else {
        sqlx::query_as::<_, (String, Uuid)>(
            "SELECT match_key, id FROM matches WHERE server_id = $1 AND match_key = ANY($2)",
        )
        .bind(server_id)
        .bind(&keys)
        .fetch_all(&mut *tx)
        .await?
        .into_iter()
        .collect()
    };

    // One bulk insert. Rows are written with the match id known so far (existing matches);
    // events of a match created by this batch get theirs in the fix-up below.
    let n = fresh.len();
    let (mut b_seq, mut b_event, mut b_occ, mut b_match) = (
        Vec::with_capacity(n),
        Vec::with_capacity(n),
        Vec::with_capacity(n),
        Vec::with_capacity(n),
    );
    let (mut b_key, mut b_round, mut b_kind, mut b_inv, mut b_payload) = (
        Vec::with_capacity(n),
        Vec::with_capacity(n),
        Vec::with_capacity(n),
        Vec::with_capacity(n),
        Vec::with_capacity(n),
    );
    for ev in &fresh {
        let payload = serde_json::to_value(ev).unwrap_or_default();
        b_kind.push(
            payload
                .get("kind")
                .and_then(|k| k.get("type"))
                .and_then(|t| t.as_str())
                .unwrap_or("unknown")
                .to_owned(),
        );
        b_payload.push(payload.to_string());
        b_seq.push(i64::try_from(ev.seq).unwrap_or(i64::MAX));
        b_event.push(ev.event_id.0);
        b_occ.push(ev.occurred_at);
        b_match.push(ev.match_key.as_ref().and_then(|k| existing.get(k).copied()));
        b_key.push(ev.match_key.clone());
        b_round.push(ev.round.and_then(|r| i32::try_from(r).ok()));
        b_inv.push(pg_bigint_array(&involved(&ev.kind)));
    }
    let inserted: HashSet<i64> = sqlx::query_scalar(
        "INSERT INTO telemetry_events (server_id, secret_epoch, seq, event_id, occurred_at,
            received_at, match_id, match_key, round, kind, involved, payload)
         SELECT $1, $2, u.seq, u.event_id, u.occurred_at, $3, u.match_id, u.match_key, u.round,
                u.kind, u.involved::bigint[], u.payload::jsonb
         FROM unnest($4::bigint[], $5::uuid[], $6::bigint[], $7::uuid[], $8::text[], $9::int[],
                     $10::text[], $11::text[], $12::text[])
              AS u(seq, event_id, occurred_at, match_id, match_key, round, kind, involved, payload)
         ON CONFLICT DO NOTHING
         RETURNING seq",
    )
    .bind(server_id)
    .bind(epoch)
    .bind(received)
    .bind(&b_seq)
    .bind(&b_event)
    .bind(&b_occ)
    .bind(&b_match)
    .bind(&b_key)
    .bind(&b_round)
    .bind(&b_kind)
    .bind(&b_inv)
    .bind(&b_payload)
    .fetch_all(&mut *tx)
    .await?
    .into_iter()
    .collect();

    let mut alive = AliveUpdates::default();
    let mut fixups: (Vec<i64>, Vec<Uuid>) = (Vec::new(), Vec::new());
    for (i, ev) in fresh.into_iter().enumerate() {
        if !inserted.contains(&b_seq[i]) {
            // Same event id already stored under another seq (a plugin resend).
            out.duplicates += 1;
            continue;
        }
        let match_id: Option<Uuid> = ev.match_key.as_ref().and_then(|key| {
            out.match_ids
                .get(key)
                .or_else(|| existing.get(key))
                .copied()
                .or_else(|| {
                    matches!(ev.kind, TelemetryEventKind::MatchStarted { .. }).then(Uuid::now_v7)
                })
        });
        if let (Some(id), None) = (match_id, b_match[i]) {
            fixups.0.push(b_seq[i]);
            fixups.1.push(id);
        }
        let resolved = match &ev.kind {
            TelemetryEventKind::PlayerKilled { victim, .. } => {
                if let Some(id) = match_id {
                    alive.set(id, victim.0, false);
                    out.touched.insert(id);
                }
                match_id
            }
            TelemetryEventKind::PlayerRevived { player, .. } => {
                if let Some(id) = match_id {
                    alive.set(id, player.0, true);
                    out.touched.insert(id);
                }
                match_id
            }
            _ => {
                alive.flush(&mut *tx).await?;
                apply_state(&mut *tx, server_id, ev, match_id, &mut out).await?
            }
        };
        if let (Some(key), Some(id)) = (&ev.match_key, resolved) {
            out.match_ids.insert(key.clone(), id);
        }
        out.event_matches.push(resolved);
        out.accepted.push(ev.clone());
    }
    alive.flush(&mut *tx).await?;
    if !fixups.0.is_empty() {
        sqlx::query(
            "UPDATE telemetry_events t SET match_id = u.match_id
             FROM unnest($3::bigint[], $4::uuid[]) AS u(seq, match_id)
             WHERE t.server_id = $1 AND t.secret_epoch = $2 AND t.seq = u.seq",
        )
        .bind(server_id)
        .bind(epoch)
        .bind(&fixups.0)
        .bind(&fixups.1)
        .execute(&mut *tx)
        .await?;
    }
    // ADR-0018 task 10, Decision 2: the outbox row is the LAST statement of the transaction,
    // after the seq-guard row lock (held since `check_and_record_batch`), so one server's
    // outbox ids are in commit order; `created_at` is `clock_timestamp()` (table default), so
    // it is close to the commit. Written in `postgres` mode only, also in the re-run after a
    // `54000` (catch-up finds the row); `single` mode never writes the cluster tables.
    if cluster && !out.accepted.is_empty() {
        let outbox_seqs: Vec<i64> = out
            .accepted
            .iter()
            .map(|e| i64::try_from(e.seq).unwrap_or(i64::MAX))
            .collect();
        let touched: Vec<Uuid> = out.touched.iter().copied().collect();
        let ended = serde_json::Value::Array(
            out.ended
                .iter()
                .map(|(id, winner)| serde_json::json!([id.to_string(), winner]))
                .collect(),
        );
        let outbox: i64 = sqlx::query_scalar(
            "INSERT INTO realtime_outbox (server_id, secret_epoch, seqs, touched, ended, event_matches)
             VALUES ($1, $2, $3, $4, $5, $6) RETURNING id",
        )
        .bind(server_id)
        .bind(epoch)
        .bind(&outbox_seqs)
        .bind(&touched)
        .bind(&ended)
        .bind(&out.event_matches)
        .fetch_one(&mut *tx)
        .await?;
        btx.send(crate::cluster::Message::In { outbox }).await?;
    }
    Ok(out)
}

/// Postgres array literal of SteamID64s (`{1,2}`), cast to `bigint[]` in SQL. `unnest` cannot
/// take a ragged 2-D array, so each row's array travels as text.
fn pg_bigint_array(ids: &[i64]) -> String {
    let inner: Vec<String> = ids.iter().map(i64::to_string).collect();
    format!("{{{}}}", inner.join(","))
}

/// Pending `match_players.alive` changes of a run of kill/revive events; the last change of a
/// player wins, exactly as if applied one by one.
#[derive(Default)]
struct AliveUpdates {
    index: HashMap<(Uuid, i64), usize>,
    matches: Vec<Uuid>,
    players: Vec<i64>,
    alive: Vec<bool>,
}

impl AliveUpdates {
    fn set(&mut self, match_id: Uuid, steam: u64, alive: bool) {
        let steam = i64::try_from(steam).unwrap_or(0);
        match self.index.get(&(match_id, steam)) {
            Some(&i) => self.alive[i] = alive,
            None => {
                self.index.insert((match_id, steam), self.alive.len());
                self.matches.push(match_id);
                self.players.push(steam);
                self.alive.push(alive);
            }
        }
    }

    async fn flush(&mut self, tx: &mut sqlx::PgConnection) -> Result<(), sqlx::Error> {
        if self.alive.is_empty() {
            return Ok(());
        }
        sqlx::query(
            "UPDATE match_players m SET alive = u.alive
             FROM unnest($1::uuid[], $2::bigint[], $3::bool[]) AS u(match_id, steam_id, alive)
             WHERE m.match_id = u.match_id AND m.steam_id = u.steam_id",
        )
        .bind(&self.matches)
        .bind(&self.players)
        .bind(&self.alive)
        .execute(&mut *tx)
        .await?;
        *self = Self::default();
        Ok(())
    }
}

async fn apply_state(
    tx: &mut sqlx::PgConnection,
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
                    .fetch_one(&mut *tx)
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
            .fetch_one(&mut *tx)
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
                .execute(&mut *tx)
                .await?;
                for p in &t.players {
                    sqlx::query(
                        "INSERT INTO match_players (match_id, steam_id, team_key) VALUES ($1,$2,$3)
                         ON CONFLICT (match_id, steam_id) DO UPDATE SET team_key = EXCLUDED.team_key",
                    )
                    .bind(id)
                    .bind(i64::try_from(p.0).unwrap_or(0))
                    .bind(&t.team_key)
                    .execute(&mut *tx)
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
                .execute(&mut *tx)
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
                .execute(&mut *tx)
                .await?;
                sqlx::query("UPDATE matches SET current_round = $2 WHERE id = $1")
                    .bind(id)
                    .bind(r)
                    .execute(&mut *tx)
                    .await?;
                sqlx::query("UPDATE match_players SET alive = true WHERE match_id = $1")
                    .bind(id)
                    .execute(&mut *tx)
                    .await?;
                sqlx::query("UPDATE match_teams SET eliminated = false WHERE match_id = $1")
                    .bind(id)
                    .execute(&mut *tx)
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
                .execute(&mut *tx)
                .await?;
                if let Some(w) = winner_team_key {
                    sqlx::query("UPDATE match_teams SET score = score + 1 WHERE match_id = $1 AND team_key = $2")
                        .bind(id)
                        .bind(w)
                        .execute(&mut *tx)
                        .await?;
                }
                out.touched.insert(id);
            }
        }
        K::TeamEliminated { team_key } => {
            if let Some(id) = match_id {
                sqlx::query("UPDATE match_teams SET eliminated = true WHERE match_id = $1 AND team_key = $2")
                    .bind(id)
                    .bind(team_key)
                    .execute(&mut *tx)
                    .await?;
                out.touched.insert(id);
            }
        }
        // `Unknown` never reaches here (filtered in `persist_batch`); kills and revives are
        // coalesced there (`AliveUpdates`).
        K::PlayerKilled { .. }
        | K::PlayerRevived { .. }
        | K::PlayerDowned { .. }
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
