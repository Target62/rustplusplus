//! Highlights: the seam between telemetry ingest and the `csl-highlights` engine, plus
//! persistence and push of the engine's final highlights.
//!
//! * [`HighlightSink`] is what ingest talks to. [`EngineSink`] is the production
//!   implementation; [`NoHighlights`] is a null sink for builds/tests without an engine.
//! * **Engine instances.** One [`csl_highlights::HighlightEngine`] per *game server* (created on
//!   first telemetry). The engine keeps per-match state keyed by the plugin `match_key` inside
//!   (so effectively `(server_id, match_key)`), but its reorder frontier, clock-offset estimate,
//!   clip floors and "a new match closes the earlier ones" rule are server scoped, so a
//!   per-match engine would change detection semantics. Engines of idle servers cost ~200 KB.
//! * **Ticking.** [`spawn_background`] calls `tick(now)` every `CSL_HIGHLIGHT_TICK_MS`
//!   (default 500 ms, AGENT-04: 250..=1000) so highlights finalize when the plugin goes quiet.
//! * **Persistence.** Dirty engines are snapshotted into `highlight_engine_snapshots` every
//!   `CSL_HIGHLIGHT_SNAPSHOT_S` (default 5 s) and on shutdown; [`EngineSink::restore`] loads the
//!   snapshots at startup and replays `telemetry_events` received since the snapshot (minus a
//!   safety margin; the engine de-duplicates by event id), so a crash loses nothing.
//! * **Health (F-34).** Events the engine drops for their timestamps are counted in
//!   `EngineStats::ignored_clock` / `ignored_stale` (older than `CSL_HIGHLIGHT_MAX_EVENT_AGE_MS`,
//!   default 10 min, at receive time). Every increase is logged at `warn` with the server, and
//!   [`HighlightSink::stats`] feeds `GET /v1/admin/stats/telemetry`. A restored snapshot is
//!   loaded with the deployment's engine config (`HighlightEngine::restore_with_config`), so
//!   the environment wins over whatever config the snapshot was taken with.
//! * **Output.** Only `Finalized` highlights are stored (`highlights`, server-authored per
//!   ADR-0014: kinds, score, window, event ids, player SteamID, match, round) and pushed as
//!   `HighlightDetected` to the owning user (looked up by SteamID). A player without an account
//!   keeps the row (`user_id` NULL) for admin use. `Provisional` updates are never pushed:
//!   a "highlight incoming" hint reveals competitive information mid-round (ADR-0012).

use crate::state::{AppState, now_ms};
use async_trait::async_trait;
use csl_contracts::api::{
    EngineStateSummary, HighlightEngineCounters, ServerEngineCounters, TelemetryEngineStats,
};
use csl_contracts::highlight::Highlight;
use csl_contracts::ids::{MatchId, ServerId, UserId};
use csl_contracts::realtime::ServerMessage;
use csl_contracts::telemetry::TelemetryEvent;
use csl_highlights::{
    EngineConfig, EngineOutput, EngineSnapshot, EngineStats, HighlightEngine, IngestMeta,
    SnapshotError,
};
use sqlx::{PgPool, Row};
use std::collections::HashMap;
use std::sync::Mutex;
use uuid::Uuid;

pub struct SinkBatch<'a> {
    pub server_id: ServerId,
    /// Newly accepted events of this request, ascending by `seq`.
    pub events: &'a [TelemetryEvent],
    /// Plugin `match_key` -> backend match id for the matches referenced by `events`.
    pub match_ids: &'a HashMap<String, MatchId>,
    /// Server clock "now" (Unix ms), useful for finalising debounced highlights.
    pub now_ms: i64,
}

#[async_trait]
pub trait HighlightSink: Send + Sync {
    /// Newly accepted events (already persisted); returns highlights that became final.
    async fn process(&self, batch: SinkBatch<'_>) -> Vec<Highlight>;

    /// Wall-clock tick: highlights that became final because time passed.
    async fn tick(&self, _now_ms: i64) -> Vec<(ServerId, Highlight)> {
        Vec::new()
    }

    /// Persist volatile state (called periodically and on shutdown).
    async fn flush(&self) {}

    /// Engine health counters for `GET /v1/admin/stats/telemetry` (F-34); `None` when no
    /// engine is attached.
    fn stats(&self) -> Option<TelemetryEngineStats> {
        None
    }
}

/// No highlight engine attached: nothing is detected (tests, tools).
pub struct NoHighlights;

#[async_trait]
impl HighlightSink for NoHighlights {
    async fn process(&self, _batch: SinkBatch<'_>) -> Vec<Highlight> {
        Vec::new()
    }
}

// ---------------------------------------------------------------------------- engine sink

struct Slot {
    engine: HighlightEngine,
    dirty: bool,
}

/// Production sink backed by `csl-highlights`.
pub struct EngineSink {
    db: PgPool,
    cfg: EngineConfig,
    engines: Mutex<HashMap<ServerId, Slot>>,
    /// SEC-307: delayed view served by [`HighlightSink::stats`].
    stats_delay: std::time::Duration,
    stats_ring: Mutex<std::collections::VecDeque<(std::time::Instant, TelemetryEngineStats)>>,
}

/// SEC-307: the admin telemetry endpoint serves counters at least this old (ADR-0012/0012a).
pub const DEFAULT_STATS_DELAY: std::time::Duration = std::time::Duration::from_secs(60);

/// Replay this much telemetry before a snapshot's `taken_at`: a batch is persisted (and gets its
/// `received_at`) slightly before it reaches the engine, so a snapshot can be newer than events
/// it does not contain yet. Replayed duplicates are dropped by the engine.
const REPLAY_MARGIN_MS: i64 = 120_000;

fn finalized(outputs: Vec<EngineOutput>, into: &mut Vec<Highlight>) {
    for o in outputs {
        match o {
            EngineOutput::Finalized(d) => into.push(d.highlight),
            // Provisional: never pushed (ADR-0012). Retracted: provisional-only, nothing stored.
            // Ignored: diagnostics, counted in the engine stats.
            EngineOutput::Provisional(_)
            | EngineOutput::Retracted { .. }
            | EngineOutput::Ignored { .. } => {}
        }
    }
}

fn counters(stats: &EngineStats, pending: usize) -> HighlightEngineCounters {
    HighlightEngineCounters {
        received: stats.received,
        accepted: stats.accepted,
        ignored_clock: stats.ignored_clock,
        ignored_stale: stats.ignored_stale,
        ignored_late: stats.ignored_late,
        ignored_duplicate: stats.ignored_duplicate,
        ignored_outside_match: stats.ignored_outside_match,
        pending: u64::try_from(pending).unwrap_or(u64::MAX),
    }
}

/// F-34: log at `warn` when a batch made the engine drop events for their timestamps.
fn warn_on_clock_drops(server: ServerId, before: (u64, u64), after: &EngineStats) {
    let stale = after.ignored_stale.saturating_sub(before.0);
    let clock = after.ignored_clock.saturating_sub(before.1);
    if stale > 0 || clock > 0 {
        tracing::warn!(
            server = %server.0,
            stale,
            clock,
            total_stale = after.ignored_stale,
            total_clock = after.ignored_clock,
            "highlight engine ignored telemetry events for their timestamps (stale: older than \
             CSL_HIGHLIGHT_MAX_EVENT_AGE_MS at receive time; clock: implausible occurred_at); \
             highlights of those events are lost"
        );
    }
}

impl EngineSink {
    pub fn new(db: PgPool, cfg: EngineConfig) -> Result<Self, csl_highlights::ConfigError> {
        // Fail at startup, not on the first batch, if the engine config is invalid.
        HighlightEngine::new(cfg.clone())?;
        Ok(Self {
            db,
            cfg,
            engines: Mutex::new(HashMap::new()),
            stats_delay: DEFAULT_STATS_DELAY,
            stats_ring: Mutex::new(std::collections::VecDeque::new()),
        })
    }

    /// Override the SEC-307 stats delay (`Duration::ZERO` serves live counters: tests only).
    #[must_use]
    pub fn with_stats_delay(mut self, delay: std::time::Duration) -> Self {
        self.stats_delay = delay;
        self
    }

    /// Delayed counters (SEC-307). Every call records a live snapshot (at most one per
    /// `delay / 4`) and returns the newest snapshot that is at least `delay` old, so a caller
    /// never sees data younger than `delay`, however rarely it polls. Before any snapshot is
    /// old enough, the result is empty (zero totals, no servers).
    fn delayed_stats(&self) -> Option<TelemetryEngineStats> {
        let live = self.live_stats()?;
        if self.stats_delay.is_zero() {
            return Some(live);
        }
        let now = std::time::Instant::now();
        let mut ring = self.stats_ring.lock().unwrap_or_else(|p| p.into_inner());
        let due = ring
            .back()
            .is_none_or(|(t, _)| now.duration_since(*t) >= self.stats_delay / 4);
        let max_event_age_ms = live.max_event_age_ms;
        if due {
            ring.push_back((now, live));
        }
        // Keep the newest old-enough snapshot and everything younger; drop the older ones.
        let old_enough = |t: &std::time::Instant| now.duration_since(*t) >= self.stats_delay;
        let newest_old = ring.iter().rposition(|(t, _)| old_enough(t));
        match newest_old {
            Some(i) => {
                ring.drain(..i);
                ring.front().map(|(_, s)| s.clone())
            }
            None => Some(TelemetryEngineStats {
                max_event_age_ms,
                totals: HighlightEngineCounters::default(),
                servers: Vec::new(),
                expired_matches: Some(0),
                state: Some(EngineStateSummary::default()),
            }),
        }
    }

    /// Live per-server counters. Not served to admins (SEC-307); tests and diagnostics only.
    pub fn live_stats(&self) -> Option<TelemetryEngineStats> {
        let g = self.lock();
        let mut servers: Vec<ServerEngineCounters> = g
            .iter()
            .map(|(id, s)| ServerEngineCounters {
                server_id: *id,
                counters: counters(s.engine.stats(), s.engine.pending_count()),
            })
            .collect();
        let mut expired_matches = 0u64;
        let mut state = EngineStateSummary::default();
        for s in g.values() {
            expired_matches += s.engine.stats().expired_matches;
            let c = s.engine.state_counts();
            let n = |v: usize| u64::try_from(v).unwrap_or(u64::MAX);
            state.servers += n(c.servers);
            state.matches += n(c.matches);
            state.ended_matches += n(c.ended_matches);
            state.scrims += n(c.scrims);
            state.players += n(c.players);
            state.pending += n(c.pending);
            state.buffered += n(c.buffered);
            state.dedupe_ids += n(c.dedupe_ids);
            state.bound_match_ids += n(c.bound_match_ids);
            state.floors += n(c.floors);
        }
        drop(g);
        servers.sort_by_key(|s| s.server_id);
        let mut totals = HighlightEngineCounters::default();
        for s in &servers {
            let c = &s.counters;
            totals.received += c.received;
            totals.accepted += c.accepted;
            totals.ignored_clock += c.ignored_clock;
            totals.ignored_stale += c.ignored_stale;
            totals.ignored_late += c.ignored_late;
            totals.ignored_duplicate += c.ignored_duplicate;
            totals.ignored_outside_match += c.ignored_outside_match;
            totals.pending += c.pending;
        }
        Some(TelemetryEngineStats {
            max_event_age_ms: self.cfg.ingest.max_event_age_ms,
            totals,
            servers,
            expired_matches: Some(expired_matches),
            state: Some(state),
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<ServerId, Slot>> {
        self.engines.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn slot<'a>(&self, map: &'a mut HashMap<ServerId, Slot>, server: ServerId) -> &'a mut Slot {
        map.entry(server).or_insert_with(|| Slot {
            // INVARIANT: the config was validated in `new`.
            engine: HighlightEngine::new(self.cfg.clone()).expect("validated engine config"),
            dirty: false,
        })
    }

    /// Number of servers with a live engine (metrics/tests).
    pub fn engine_count(&self) -> usize {
        self.lock().len()
    }

    /// Open (not yet final) highlights across all engines (metrics/tests).
    pub fn pending_count(&self) -> usize {
        self.lock().values().map(|s| s.engine.pending_count()).sum()
    }

    /// Load persisted snapshots and replay telemetry received since. Returns the highlights that
    /// finalized during the replay (the caller stores/pushes them; storage is idempotent).
    pub async fn restore(&self) -> Result<Vec<(ServerId, Highlight)>, sqlx::Error> {
        let rows =
            sqlx::query("SELECT server_id, snapshot, taken_at FROM highlight_engine_snapshots")
                .fetch_all(&self.db)
                .await?;
        let mut out = Vec::new();
        for row in rows {
            let server = ServerId(row.try_get("server_id")?);
            let taken_at: i64 = row.try_get("taken_at")?;
            let snap: serde_json::Value = row.try_get("snapshot")?;
            // The deployment's whole engine config wins over the one stored in the snapshot
            // (tuning changes, `CSL_HIGHLIGHT_MAX_EVENT_AGE_MS` included, apply after a restart).
            let engine = match serde_json::from_value::<EngineSnapshot>(snap)
                .map_err(|e| e.to_string())
                .and_then(|s| {
                    HighlightEngine::restore_with_config(s, self.cfg.clone())
                        .map_err(|e: SnapshotError| e.to_string())
                }) {
                Ok(e) => e,
                Err(e) => {
                    tracing::warn!(server = %server.0, error = %e,
                        "discarding unusable highlight engine snapshot");
                    continue;
                }
            };
            let mut slot = Slot {
                engine,
                dirty: false,
            };
            let events = sqlx::query(
                "SELECT payload, received_at FROM telemetry_events
                 WHERE server_id = $1 AND received_at >= $2 ORDER BY received_at, seq",
            )
            .bind(server.0)
            .bind(taken_at - REPLAY_MARGIN_MS)
            .fetch_all(&self.db)
            .await?;
            let mut found = Vec::new();
            let mut replayed = 0usize;
            for r in events {
                let payload: serde_json::Value = r.try_get("payload")?;
                let received: i64 = r.try_get("received_at")?;
                let Ok(ev) = serde_json::from_value::<TelemetryEvent>(payload) else {
                    continue;
                };
                finalized(
                    slot.engine
                        .ingest(server, &ev, IngestMeta::verified(received)),
                    &mut found,
                );
                replayed += 1;
            }
            slot.dirty = replayed > 0;
            tracing::info!(server = %server.0, replayed, pending = slot.engine.pending_count(),
                "highlight engine restored");
            out.extend(found.into_iter().map(|h| (server, h)));
            self.lock().insert(server, slot);
        }
        Ok(out)
    }

    /// Persist the snapshot of every dirty engine.
    pub async fn save_snapshots(&self) -> Result<usize, sqlx::Error> {
        let dirty: Vec<(ServerId, EngineSnapshot)> = {
            let mut g = self.lock();
            g.iter_mut()
                .filter(|(_, s)| s.dirty)
                .map(|(id, s)| {
                    s.dirty = false;
                    (*id, s.engine.snapshot())
                })
                .collect()
        };
        let taken_at = now_ms();
        let mut saved = 0;
        for (server, snap) in dirty {
            let json = match serde_json::to_value(&snap) {
                Ok(v) => v,
                Err(e) => {
                    tracing::error!(error = %e, "cannot serialize highlight engine snapshot");
                    continue;
                }
            };
            let res = sqlx::query(
                "INSERT INTO highlight_engine_snapshots (server_id, snapshot, taken_at)
                 VALUES ($1,$2,$3)
                 ON CONFLICT (server_id) DO UPDATE SET snapshot = EXCLUDED.snapshot,
                    taken_at = EXCLUDED.taken_at",
            )
            .bind(server.0)
            .bind(json)
            .bind(taken_at)
            .execute(&self.db)
            .await;
            match res {
                Ok(_) => saved += 1,
                Err(e) => {
                    // keep it dirty so the next round retries
                    if let Some(s) = self.lock().get_mut(&server) {
                        s.dirty = true;
                    }
                    return Err(e);
                }
            }
        }
        Ok(saved)
    }
}

#[async_trait]
impl HighlightSink for EngineSink {
    async fn process(&self, batch: SinkBatch<'_>) -> Vec<Highlight> {
        let mut found = Vec::new();
        let mut g = self.lock();
        let slot = self.slot(&mut g, batch.server_id);
        for (key, id) in batch.match_ids {
            slot.engine.bind_match_id(batch.server_id, key, *id);
        }
        let meta = IngestMeta::verified(batch.now_ms);
        let st = slot.engine.stats();
        let before = (st.ignored_stale, st.ignored_clock);
        for ev in batch.events {
            finalized(slot.engine.ingest(batch.server_id, ev, meta), &mut found);
        }
        warn_on_clock_drops(batch.server_id, before, slot.engine.stats());
        slot.dirty = true;
        found
    }

    fn stats(&self) -> Option<TelemetryEngineStats> {
        self.delayed_stats()
    }

    async fn tick(&self, now_ms: i64) -> Vec<(ServerId, Highlight)> {
        let mut out = Vec::new();
        let mut g = self.lock();
        for (server, slot) in g.iter_mut() {
            let mut found = Vec::new();
            finalized(slot.engine.tick(now_ms), &mut found);
            if !found.is_empty() {
                slot.dirty = true;
            }
            out.extend(found.into_iter().map(|h| (*server, h)));
        }
        out
    }

    async fn flush(&self) {
        if let Err(e) = self.save_snapshots().await {
            tracing::warn!(error = %e, "persisting highlight engine snapshots failed");
        }
    }
}

// ---------------------------------------------------------------------------- publish

/// Store (idempotently) and push every highlight; failures are logged, never propagated: the
/// telemetry is already durable and the engine will not re-emit a finalized highlight.
pub async fn publish_all(state: &AppState, server_id: ServerId, highlights: &[Highlight]) {
    for h in highlights {
        if let Err(e) = store_and_push(state, server_id, h).await {
            tracing::error!(error = %e, highlight = %h.id, "failed to persist highlight");
        }
    }
}

/// Insert the server-authored highlight (ADR-0014) and push `HighlightDetected` to the owning
/// user if they have an account. Idempotent by highlight id.
pub async fn store_and_push(
    state: &AppState,
    server_id: ServerId,
    h: &Highlight,
) -> Result<(), sqlx::Error> {
    let steam = i64::try_from(h.player.0).unwrap_or(0);
    let user: Option<Uuid> = sqlx::query_scalar("SELECT id FROM users WHERE steam_id = $1")
        .bind(steam)
        .fetch_optional(&state.db)
        .await?;
    let match_id: Option<Uuid> = match h.match_id {
        Some(m) => {
            sqlx::query_scalar("SELECT id FROM matches WHERE id = $1")
                .bind(m.0)
                .fetch_optional(&state.db)
                .await?
        }
        None => None,
    };
    let kinds: Vec<String> = h.kinds.iter().map(crate::clips::kind_tag).collect();
    let events: Vec<Uuid> = h.event_ids.iter().map(|e| e.0).collect();
    let inserted = sqlx::query(
        "INSERT INTO highlights (id, user_id, player_steam_id, match_id, round, score, kinds, title,
            window_start, window_end, peak_ms, event_ids, body, status, created_at, server_id)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,'detected',$14,$15)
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
    .bind(now_ms())
    .bind(server_id.0)
    .execute(&state.db)
    .await?
    .rows_affected();
    if inserted == 0 {
        return Ok(());
    }
    if let Some(user) = user {
        let delivered = state.hub.send(
            UserId(user),
            &ServerMessage::HighlightDetected {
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

/// Background task: tick the sink, publish what finalized, persist snapshots periodically.
pub fn spawn_background(state: AppState) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(state.cfg.highlight_tick);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut snap = tokio::time::interval(
            state
                .cfg
                .highlight_snapshot_every
                .max(std::time::Duration::from_secs(1)),
        );
        snap.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = tick.tick() => {
                    for (server, h) in state.sink.tick(now_ms()).await {
                        publish_all(&state, server, std::slice::from_ref(&h)).await;
                    }
                }
                _ = snap.tick() => state.sink.flush().await,
            }
        }
    })
}
