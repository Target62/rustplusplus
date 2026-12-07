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
//! * **Cluster mode (ADR-0018 task 14).** With [`EngineSink::with_cluster`] (`postgres` mode)
//!   the sink is passive on every instance: `process` and `flush` do nothing (ingest does not
//!   call the sink, and nothing writes snapshots or stats over the pool), and `stats` serves
//!   the `engine_stats_snapshots` row. Only the engine leader ([`crate::cluster::engine`])
//!   drives the engines: [`EngineSink::restore_for_tenure`] on acquisition, then
//!   [`EngineSink::feed_outbox`] from the outbox per server, tick, and fenced writes. The restore
//!   replay is kept out of the SEC-307 counters (RE-22).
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
use std::sync::atomic::{AtomicBool, Ordering};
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
    /// Counters the restore replay added (RE-22): shown counters exclude them.
    replayed: ReplayCounts,
}

/// The part of [`EngineStats`] that a restore replay produced, subtracted from what the SEC-307
/// counters show (RE-22): the gap-free feed gives every outbox row to the engine once per tenure,
/// so live counting stays as it is today and the replay must not inflate it.
#[derive(Debug, Clone, Copy, Default)]
struct ReplayCounts {
    received: u64,
    accepted: u64,
    ignored_clock: u64,
    ignored_stale: u64,
    ignored_late: u64,
    ignored_duplicate: u64,
    ignored_outside_match: u64,
}

impl ReplayCounts {
    fn between(before: &EngineStats, after: &EngineStats) -> Self {
        let d = |a: u64, b: u64| a.saturating_sub(b);
        Self {
            received: d(after.received, before.received),
            accepted: d(after.accepted, before.accepted),
            ignored_clock: d(after.ignored_clock, before.ignored_clock),
            ignored_stale: d(after.ignored_stale, before.ignored_stale),
            ignored_late: d(after.ignored_late, before.ignored_late),
            ignored_duplicate: d(after.ignored_duplicate, before.ignored_duplicate),
            ignored_outside_match: d(after.ignored_outside_match, before.ignored_outside_match),
        }
    }
}

/// Production sink backed by `csl-highlights`.
pub struct EngineSink {
    db: PgPool,
    cfg: EngineConfig,
    engines: Mutex<HashMap<ServerId, Slot>>,
    /// SEC-307: delayed view served by [`HighlightSink::stats`].
    stats_delay: std::time::Duration,
    stats_ring: Mutex<std::collections::VecDeque<(std::time::Instant, TelemetryEngineStats)>>,
    /// ADR-0018 `postgres` mode: the sink is passive (see the module docs).
    cluster: AtomicBool,
    /// Engine-leader tenure: the engines exist and `feed_outbox` is allowed.
    tenure: AtomicBool,
    /// Per-server outbox watermark of the gap-free feed (RE-22); an async mutex because a feed
    /// holds it across its reads.
    watermarks: tokio::sync::Mutex<HashMap<Uuid, i64>>,
    /// The `engine_stats_snapshots` row as last read (cluster mode).
    row_stats: Mutex<Option<TelemetryEngineStats>>,
}

fn empty_stats(max_event_age_ms: i64) -> TelemetryEngineStats {
    TelemetryEngineStats {
        max_event_age_ms,
        totals: HighlightEngineCounters::default(),
        servers: Vec::new(),
        expired_matches: Some(0),
        state: Some(EngineStateSummary::default()),
    }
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

fn counters(stats: &EngineStats, replay: &ReplayCounts, pending: usize) -> HighlightEngineCounters {
    HighlightEngineCounters {
        received: stats.received.saturating_sub(replay.received),
        accepted: stats.accepted.saturating_sub(replay.accepted),
        ignored_clock: stats.ignored_clock.saturating_sub(replay.ignored_clock),
        ignored_stale: stats.ignored_stale.saturating_sub(replay.ignored_stale),
        ignored_late: stats.ignored_late.saturating_sub(replay.ignored_late),
        ignored_duplicate: stats
            .ignored_duplicate
            .saturating_sub(replay.ignored_duplicate),
        ignored_outside_match: stats
            .ignored_outside_match
            .saturating_sub(replay.ignored_outside_match),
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
            cluster: AtomicBool::new(false),
            tenure: AtomicBool::new(false),
            watermarks: tokio::sync::Mutex::new(HashMap::new()),
            row_stats: Mutex::new(None),
        })
    }

    /// `postgres` mode: the sink is passive on every instance; only the engine leader's driver
    /// ([`crate::cluster::engine`]) feeds, ticks and snapshots the engines.
    #[must_use]
    pub fn with_cluster(self) -> Self {
        self.cluster.store(true, Ordering::SeqCst);
        self
    }

    fn is_cluster(&self) -> bool {
        self.cluster.load(Ordering::SeqCst)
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
            None => Some(empty_stats(max_event_age_ms)),
        }
    }

    /// The leader's delayed counters for the stats row (SEC-307: never younger than the delay;
    /// the empty result until the ring holds data that old, which a newly elected leader's
    /// does not).
    pub fn leader_stats(&self) -> Option<TelemetryEngineStats> {
        self.delayed_stats()
    }

    /// Record the `engine_stats_snapshots` row as last read (cluster mode serves it).
    pub fn set_row_stats(&self, row: Option<TelemetryEngineStats>) {
        *self.row_stats.lock().unwrap_or_else(|p| p.into_inner()) = row;
    }

    /// Live per-server counters. Not served to admins (SEC-307); tests and diagnostics only.
    pub fn live_stats(&self) -> Option<TelemetryEngineStats> {
        let g = self.lock();
        let mut servers: Vec<ServerEngineCounters> = g
            .iter()
            .map(|(id, s)| ServerEngineCounters {
                server_id: *id,
                counters: counters(s.engine.stats(), &s.replayed, s.engine.pending_count()),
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
            replayed: ReplayCounts::default(),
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
        let mut conn = self.db.acquire().await?;
        Ok(self.restore_from(&mut conn, true).await?.0)
    }

    /// The restore of an engine leader (ADR-0018 task 14): a fresh tenure, then the snapshots
    /// and the `telemetry_events` replay and, **in the same read-only repeatable-read
    /// snapshot**, each restored server's highest outbox id, which becomes its feed watermark
    /// (a server without a snapshot keeps none, 0, so its outbox rows are fed). The replay is
    /// not counted into the SEC-307 counters (RE-22). Returns the highlights that finalized.
    pub async fn restore_for_tenure(&self) -> Result<Vec<(ServerId, Highlight)>, sqlx::Error> {
        self.begin_tenure().await;
        let mut tx = self.db.begin().await?;
        sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
            .execute(&mut *tx)
            .await?;
        let (found, servers) = self.restore_from(&mut tx, false).await?;
        let ids: Vec<Uuid> = servers.iter().map(|s| s.0).collect();
        let marks: Vec<(Uuid, i64)> = sqlx::query_as(
            "SELECT server_id, max(id) FROM realtime_outbox WHERE server_id = ANY($1)
              GROUP BY server_id",
        )
        .bind(&ids)
        .fetch_all(&mut *tx)
        .await?;
        tx.rollback().await?;
        *self.watermarks.lock().await = marks.into_iter().collect();
        self.tenure.store(true, Ordering::SeqCst);
        Ok(found)
    }

    async fn restore_from(
        &self,
        conn: &mut sqlx::PgConnection,
        count_replay: bool,
    ) -> Result<(Vec<(ServerId, Highlight)>, Vec<ServerId>), sqlx::Error> {
        let rows =
            sqlx::query("SELECT server_id, snapshot, taken_at FROM highlight_engine_snapshots")
                .fetch_all(&mut *conn)
                .await?;
        let mut out = Vec::new();
        let mut restored = Vec::new();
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
                replayed: ReplayCounts::default(),
            };
            let before = slot.engine.stats().clone();
            let events = sqlx::query(
                "SELECT payload, received_at FROM telemetry_events
                 WHERE server_id = $1 AND received_at >= $2 ORDER BY received_at, seq",
            )
            .bind(server.0)
            .bind(taken_at - REPLAY_MARGIN_MS)
            .fetch_all(&mut *conn)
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
            if !count_replay {
                slot.replayed = ReplayCounts::between(&before, slot.engine.stats());
            }
            slot.dirty = replayed > 0;
            tracing::info!(server = %server.0, replayed, pending = slot.engine.pending_count(),
                "highlight engine restored");
            out.extend(found.into_iter().map(|h| (server, h)));
            self.lock().insert(server, slot);
            restored.push(server);
        }
        Ok((out, restored))
    }

    // ------------------------------------------------------------------ engine leader (task 14)

    /// A new tenure starts from nothing: no engines, no watermarks, no stats ring (a newly
    /// elected leader writes the empty result until its own ring ages, SEC-307).
    async fn begin_tenure(&self) {
        self.tenure.store(false, Ordering::SeqCst);
        self.lock().clear();
        self.watermarks.lock().await.clear();
        self.stats_ring
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clear();
    }

    /// The tenure is over (demotion or shutdown): the engines are dropped **without** flushing.
    pub async fn end_tenure(&self) {
        self.begin_tenure().await;
    }

    /// Does this instance run the engines right now?
    pub fn tenure_active(&self) -> bool {
        self.tenure.load(Ordering::SeqCst)
    }

    /// The gap-free feed of one server from the outbox (RE-22): the rows with
    /// `watermark < id <= upto` (all rows above the watermark when `upto` is `None`), in id
    /// order, each event with its stored `received_at` and the match id of `event_matches`.
    /// An `upto` at or below the watermark is ignored. Returns the highlights that finalized.
    pub async fn feed_outbox(
        &self,
        server: Uuid,
        upto: Option<i64>,
    ) -> Result<Vec<Highlight>, sqlx::Error> {
        let mut wm = self.watermarks.lock().await;
        if !self.tenure_active() {
            return Ok(Vec::new());
        }
        let from = wm.get(&server).copied().unwrap_or(0);
        if upto.is_some_and(|x| x <= from) {
            return Ok(Vec::new());
        }
        let rows = sqlx::query(
            "SELECT id, secret_epoch, seqs, event_matches FROM realtime_outbox
              WHERE server_id = $1 AND id > $2 AND id <= $3 ORDER BY id",
        )
        .bind(server)
        .bind(from)
        .bind(upto.unwrap_or(i64::MAX))
        .fetch_all(&self.db)
        .await?;
        let mut found = Vec::new();
        let sid = ServerId(server);
        for row in rows {
            let id: i64 = row.try_get("id")?;
            let epoch: i32 = row.try_get("secret_epoch")?;
            let seqs: Vec<i64> = row.try_get("seqs")?;
            let matches: Option<Vec<Option<Uuid>>> = row.try_get("event_matches")?;
            let by_seq: HashMap<i64, Option<Uuid>> = matches
                .map(|m| seqs.iter().copied().zip(m).collect())
                .unwrap_or_default();
            let events = sqlx::query(
                "SELECT payload, seq, received_at FROM telemetry_events
                  WHERE server_id = $1 AND secret_epoch = $2 AND seq = ANY($3) ORDER BY seq",
            )
            .bind(server)
            .bind(epoch)
            .bind(&seqs)
            .fetch_all(&self.db)
            .await?;
            let mut g = self.lock();
            let slot = self.slot(&mut g, sid);
            let st = slot.engine.stats();
            let before = (st.ignored_stale, st.ignored_clock);
            for r in events {
                let payload: serde_json::Value = r.try_get("payload")?;
                let received: i64 = r.try_get("received_at")?;
                let seq: i64 = r.try_get("seq")?;
                let Ok(ev) = serde_json::from_value::<TelemetryEvent>(payload) else {
                    continue;
                };
                if let (Some(key), Some(Some(mid))) = (&ev.match_key, by_seq.get(&seq)) {
                    slot.engine.bind_match_id(sid, key, MatchId(*mid));
                }
                finalized(
                    slot.engine.ingest(sid, &ev, IngestMeta::verified(received)),
                    &mut found,
                );
            }
            warn_on_clock_drops(sid, before, slot.engine.stats());
            slot.dirty = true;
            drop(g);
            wm.insert(server, id);
        }
        // The last id of the range is the watermark even when the range had no rows of ours
        // (a rolled-back batch leaves a hole in the ids, never a late row).
        if let Some(x) = upto {
            let e = wm.entry(server).or_insert(0);
            *e = (*e).max(x);
        }
        Ok(found)
    }

    /// Servers whose newest outbox row is above their watermark, with that id (catch-up step 4
    /// and the 1 s feed while the leader's own `hb` sends fail).
    pub async fn servers_behind(&self) -> Result<Vec<(Uuid, i64)>, sqlx::Error> {
        let latest: Vec<(Uuid, i64)> =
            sqlx::query_as("SELECT server_id, max(id) FROM realtime_outbox GROUP BY server_id")
                .fetch_all(&self.db)
                .await?;
        let wm = self.watermarks.lock().await;
        Ok(latest
            .into_iter()
            .filter(|(s, id)| wm.get(s).copied().unwrap_or(0) < *id)
            .collect())
    }

    /// The dirty engines as fenced snapshot rows (marked clean; give them back with
    /// [`Self::mark_dirty`] if the write fails).
    pub fn take_snapshot_rows(&self) -> Vec<crate::cluster::leader::SnapshotRow> {
        let taken_at = now_ms();
        let mut g = self.lock();
        g.iter_mut()
            .filter(|(_, s)| s.dirty)
            .filter_map(|(id, s)| {
                let json = match serde_json::to_value(s.engine.snapshot()) {
                    Ok(v) => v,
                    Err(e) => {
                        tracing::error!(error = %e, "cannot serialize highlight engine snapshot");
                        return None;
                    }
                };
                s.dirty = false;
                Some(crate::cluster::leader::SnapshotRow {
                    server_id: id.0,
                    snapshot: json,
                    taken_at,
                })
            })
            .collect()
    }

    /// Mark the engines of `servers` dirty again (their snapshot write did not happen).
    pub fn mark_dirty(&self, servers: &[Uuid]) {
        let mut g = self.lock();
        for s in servers {
            if let Some(slot) = g.get_mut(&ServerId(*s)) {
                slot.dirty = true;
            }
        }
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
        if self.is_cluster() {
            // ADR-0018: the engine leader feeds from the outbox; ingest never calls this.
            return Vec::new();
        }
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
        if self.is_cluster() {
            // Every instance serves the leader's row (Decision 7); before the first row, the
            // empty result as before the first snapshot today.
            return Some(
                self.row_stats
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .clone()
                    .unwrap_or_else(|| empty_stats(self.cfg.ingest.max_event_age_ms)),
            );
        }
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
        if self.is_cluster() {
            // §12 item 5: nothing is written over the pool in `postgres` mode; the leader's
            // fenced flush is [`crate::cluster::engine`].
            return;
        }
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
