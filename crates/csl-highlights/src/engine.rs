//! The [`HighlightEngine`]: per-server ingest (dedupe, sanity checks, reorder buffer),
//! frontier-driven processing and finalization, and serde snapshots.

use crate::config::{EngineConfig, ScrimPolicy};
use crate::matchstate::MatchState;
use crate::output::{Ctx, EngineOutput, EngineStateCounts, EngineStats, IgnoreReason};
use crate::{ConfigError, SnapshotError};
use csl_contracts::ids::{EventId, MatchId, ServerId, SteamId};
use csl_contracts::telemetry::{TelemetryEvent, TelemetryEventKind};
use csl_contracts::time::UnixMillis;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet, VecDeque};

/// Version of the [`EngineSnapshot`] layout.
pub const SNAPSHOT_VERSION: u32 = 1;

/// Per-event ingest metadata supplied by the caller (the backend telemetry endpoint).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct IngestMeta {
    /// The batch carrying the event passed HMAC verification and replay protection.
    pub verified: bool,
    /// Backend wall clock when the batch was received (Unix ms).
    pub received_at_ms: UnixMillis,
}

impl IngestMeta {
    pub fn verified(received_at_ms: UnixMillis) -> Self {
        Self {
            verified: true,
            received_at_ms,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct BufKey {
    t: i64,
    seq: u64,
    id: EventId,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Buffered {
    event: TelemetryEvent,
    verified: bool,
}

impl Buffered {
    fn key(&self) -> BufKey {
        BufKey {
            t: self.event.occurred_at,
            seq: self.event.seq,
            id: self.event.event_id,
        }
    }
}

mod buffer_serde {
    use super::{BufKey, Buffered};
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use std::collections::BTreeMap;

    pub fn serialize<S: Serializer>(
        m: &BTreeMap<BufKey, Buffered>,
        s: S,
    ) -> Result<S::Ok, S::Error> {
        let v: Vec<&Buffered> = m.values().collect();
        v.serialize(s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        d: D,
    ) -> Result<BTreeMap<BufKey, Buffered>, D::Error> {
        let v = Vec::<Buffered>::deserialize(d)?;
        Ok(v.into_iter().map(|b| (b.key(), b)).collect())
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct ServerState {
    #[serde(with = "buffer_serde")]
    buffer: BTreeMap<BufKey, Buffered>,
    /// Rebuilt from `seen_order` on restore.
    #[serde(skip)]
    seen: HashSet<EventId>,
    seen_order: VecDeque<EventId>,
    /// All events with `occurred_at <= frontier` have been processed; anything arriving at
    /// or below it is late.
    frontier: Option<i64>,
    /// Max `occurred_at` accepted.
    watermark: Option<i64>,
    /// Estimate of `server_clock − backend_clock − min_latency` (conservative: never ahead).
    clock_offset: Option<i64>,
    last_received: Option<i64>,
    active: Option<String>,
    matches: BTreeMap<String, MatchState>,
    scrim: Option<MatchState>,
    /// `MatchId`s bound by the backend, possibly before the match state exists.
    match_ids: BTreeMap<String, MatchId>,
    /// End of each player's last clip from matches already dropped, so a following match
    /// on this server never overlaps it. Pruned once older than any possible pre-roll.
    #[serde(default)]
    floors: BTreeMap<SteamId, i64>,
}

impl ServerState {
    fn remember(&mut self, id: EventId, cap: usize) {
        if self.seen.insert(id) {
            self.seen_order.push_back(id);
            while self.seen_order.len() > cap {
                if let Some(old) = self.seen_order.pop_front() {
                    self.seen.remove(&old);
                }
            }
        }
    }

    fn observe_clock(&mut self, occurred_at: i64, received_at: i64, max_skew: i64) {
        let sample = (occurred_at - received_at).clamp(-max_skew, max_skew);
        let est = match (self.clock_offset, self.last_received) {
            // Decay 1 ms per second so the estimate follows slow drift downwards.
            (Some(o), Some(lr)) => sample.max(o - (received_at - lr).max(0) / 1_000),
            _ => sample,
        };
        self.clock_offset = Some(est);
        self.last_received = Some(
            self.last_received
                .map_or(received_at, |l| l.max(received_at)),
        );
    }

    fn matches_mut(&mut self) -> impl Iterator<Item = &mut MatchState> {
        self.matches.values_mut().chain(self.scrim.iter_mut())
    }

    fn advance(&mut self, ctx: &mut Ctx<'_>, target: i64) {
        if self.frontier.is_some_and(|f| target <= f) {
            return;
        }
        self.frontier = Some(target);
        while let Some(entry) = self.buffer.first_entry() {
            if entry.key().t > target {
                break;
            }
            let b = entry.remove();
            let t = b.event.occurred_at;
            for m in self.matches_mut() {
                m.finalize_due(ctx, t, false);
            }
            self.process(ctx, b);
            for m in self.matches_mut() {
                m.flush_provisional(ctx);
            }
        }
        for m in self.matches_mut() {
            m.finalize_due(ctx, target, true);
        }
        self.expire_idle(ctx, target);
        let idle: Vec<String> = self
            .matches
            .iter()
            .filter(|(_, m)| m.is_idle())
            .map(|(k, _)| k.clone())
            .collect();
        for k in idle {
            if let Some(m) = self.matches.remove(&k) {
                m.merge_floors_into(&mut self.floors);
            }
            self.match_ids.remove(&k);
        }
        if let Some(m) = self.scrim.take_if(|m| m.is_idle()) {
            m.merge_floors_into(&mut self.floors);
        }
        // A new window can reach back at most one clip length plus pre-roll from the
        // frontier (clutch extents included); older floors are irrelevant.
        let w = &ctx.cfg.windows;
        let horizon = target.saturating_sub(w.max_clip_ms + w.pre_roll_max_ms);
        self.floors.retain(|_, end| *end >= horizon);
        if let Some(m) = self.scrim.as_mut() {
            // A recovered down credit reaches back up to the replay budget, and its window
            // a pre-roll and a clip further.
            let reach = w.replay_budget_ms + w.pre_roll_max_ms + w.max_clip_ms;
            m.compact_ffa(ctx.cfg, target, target.saturating_sub(reach));
        }
        self.forget_if_quiescent();
    }

    /// Ends matches (and the scrim session) idle past `IngestConfig::match_idle_timeout_ms`.
    fn expire_idle(&mut self, ctx: &mut Ctx<'_>, target: i64) {
        let mut expired = false;
        for (k, m) in &mut self.matches {
            if m.expire_if_idle(ctx, target) {
                expired = true;
                if self.active.as_ref() == Some(k) {
                    self.active = None;
                }
            }
        }
        if let Some(m) = self.scrim.as_mut() {
            expired |= m.expire_if_idle(ctx, target);
        }
        if expired {
            // Nothing should be pending any more (timeout > replay budget); be safe anyway.
            for m in self.matches_mut() {
                m.finalize_due(ctx, target, true);
            }
        }
    }

    /// With no match, no scrim and nothing buffered, every remembered event id is at or behind
    /// the frontier, so a repeat of it is already rejected (as `Late`, or `ClockOutOfRange` if
    /// it is also older than `max_event_age_ms`) without the dedupe ring: drop the ring so an
    /// idle server holds no per-event state. Only the `IgnoreReason` of such a repeat changes
    /// (it was `Duplicate`); no repeat can reach match state either way.
    fn forget_if_quiescent(&mut self) {
        if self.seen_order.is_empty()
            || !self.buffer.is_empty()
            || !self.matches.is_empty()
            || self.scrim.is_some()
        {
            return;
        }
        self.seen = HashSet::new();
        self.seen_order = VecDeque::new();
    }

    fn process(&mut self, ctx: &mut Ctx<'_>, b: Buffered) {
        ctx.stats.processed += 1;
        let ev = &b.event;
        if let TelemetryEventKind::MatchStarted {
            format,
            teams,
            external_ref,
            ..
        } = &ev.kind
        {
            let Some(key) = &ev.match_key else {
                ctx.ignore(ev.event_id, IgnoreReason::MissingMatchKey);
                return;
            };
            if self.matches.get(key).is_some_and(|m| !m.ended) {
                ctx.ignore(ev.event_id, IgnoreReason::DuplicateMatchStart);
                return;
            }
            if let Some(old) = self.active.take()
                && let Some(m) = self.matches.get_mut(&old)
            {
                m.abandon(ctx, ev);
            }
            // Close out every earlier match on this server (players' footage would overlap
            // otherwise) and carry their clip floors over to the new match.
            let mut floors = self.floors.clone();
            for m in self.matches.values_mut() {
                m.force_finalize(ctx, ev.occurred_at);
                m.merge_floors_into(&mut floors);
            }
            self.matches.retain(|_, m| !m.is_idle());
            let mut m = MatchState::new(
                key.clone(),
                *format,
                teams,
                external_ref.clone(),
                self.match_ids.get(key).copied(),
                ev.occurred_at,
            );
            m.seed_floors(floors);
            self.matches.insert(key.clone(), m);
            self.active = Some(key.clone());
            return;
        }

        let in_match = ev
            .match_key
            .as_ref()
            .and_then(|k| self.matches.get_mut(k))
            .filter(|m| !m.ended);
        let m = match in_match {
            Some(m) => m,
            None => {
                let combat = matches!(
                    ev.kind,
                    TelemetryEventKind::PlayerKilled { .. }
                        | TelemetryEventKind::PlayerDowned { .. }
                        | TelemetryEventKind::PlayerRevived { .. }
                );
                // Only events without a match key are scrim material; a key of an unknown or
                // ended match is simply outside any active match.
                if combat
                    && ev.match_key.is_none()
                    && ctx.cfg.ingest.scrim_policy == ScrimPolicy::FreeForAll
                {
                    // An expired session still holding open highlights (cannot happen with a
                    // valid config) is closed out; the new kill starts a fresh session.
                    if let Some(mut old) = self.scrim.take_if(|m| m.ended) {
                        old.force_finalize(ctx, ev.occurred_at);
                        old.merge_floors_into(&mut self.floors);
                    }
                    self.scrim
                        .get_or_insert_with(|| MatchState::new_ffa(ev.occurred_at))
                } else {
                    ctx.ignore(ev.event_id, IgnoreReason::OutsideMatch);
                    return;
                }
            }
        };
        m.apply(ctx, ev, b.verified);
        if matches!(ev.kind, TelemetryEventKind::MatchEnded { .. })
            && self.active.is_some()
            && self.active == ev.match_key
        {
            self.active = None;
        }
    }
}

/// Serializable engine state for persistence across backend restarts.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EngineSnapshot {
    pub version: u32,
    config: EngineConfig,
    servers: BTreeMap<ServerId, ServerState>,
    stats: EngineStats,
}

/// Telemetry-driven highlight detector. Deterministic: identical inputs (events, metadata,
/// tick times) yield identical outputs; it never reads a clock or an RNG.
#[derive(Debug, Clone)]
pub struct HighlightEngine {
    cfg: EngineConfig,
    servers: BTreeMap<ServerId, ServerState>,
    stats: EngineStats,
}

impl HighlightEngine {
    pub fn new(config: EngineConfig) -> Result<Self, ConfigError> {
        config.validate()?;
        Ok(Self {
            cfg: config,
            servers: BTreeMap::new(),
            stats: EngineStats::default(),
        })
    }

    pub fn config(&self) -> &EngineConfig {
        &self.cfg
    }

    pub fn stats(&self) -> &EngineStats {
        &self.stats
    }

    /// Number of open (not yet finalized) highlights across all servers.
    pub fn pending_count(&self) -> usize {
        self.servers
            .values()
            .flat_map(|s| s.matches.values().chain(s.scrim.iter()))
            .map(MatchState::pending_len)
            .sum()
    }

    /// Sizes of the retained state (see [`EngineStateCounts`]).
    pub fn state_counts(&self) -> EngineStateCounts {
        let mut c = EngineStateCounts {
            servers: self.servers.len(),
            ..EngineStateCounts::default()
        };
        for s in self.servers.values() {
            c.matches += s.matches.len();
            c.ended_matches += s.matches.values().filter(|m| m.ended).count();
            c.scrims += usize::from(s.scrim.is_some());
            for m in s.matches.values().chain(s.scrim.iter()) {
                c.players += m.player_count();
                c.pending += m.pending_len();
            }
            c.buffered += s.buffer.len();
            c.dedupe_ids += s.seen_order.len();
            c.bound_match_ids += s.match_ids.len();
            c.floors += s.floors.len();
        }
        c
    }

    /// Processing frontier of a server (server clock, ms), if any event was processed.
    pub fn frontier(&self, server_id: ServerId) -> Option<UnixMillis> {
        self.servers.get(&server_id).and_then(|s| s.frontier)
    }

    /// Associates the backend's `MatchId` with a plugin match key so highlights carry it.
    /// May be called before or after the `MatchStarted` event is processed.
    pub fn bind_match_id(&mut self, server_id: ServerId, match_key: &str, match_id: MatchId) {
        let s = self.servers.entry(server_id).or_default();
        if let Some(m) = s.matches.get_mut(match_key) {
            m.match_id = Some(match_id);
        }
        s.match_ids.insert(match_key.to_owned(), match_id);
        // Bound ids for matches never seen are pruned to keep memory bounded.
        while s.match_ids.len() > 1_024 {
            s.match_ids.pop_first();
        }
    }

    /// Feeds one telemetry event. Returns provisional/final highlights and diagnostics
    /// produced by events that became processable.
    pub fn ingest(
        &mut self,
        server_id: ServerId,
        event: &TelemetryEvent,
        meta: IngestMeta,
    ) -> Vec<EngineOutput> {
        let mut out = Vec::new();
        let cfg = &self.cfg;
        let mut ctx = Ctx {
            cfg,
            server_id,
            out: &mut out,
            stats: &mut self.stats,
        };
        ctx.stats.received += 1;
        if !meta.verified && !cfg.ingest.accept_unverified {
            ctx.ignore(event.event_id, IgnoreReason::Unverified);
            return out;
        }
        let server = self.servers.entry(server_id).or_default();
        if server.seen.contains(&event.event_id) {
            ctx.ignore(event.event_id, IgnoreReason::Duplicate);
            return out;
        }
        let t = event.occurred_at;
        let rx = meta.received_at_ms;
        let too_old = t < rx.saturating_sub(cfg.ingest.max_event_age_ms);
        if too_old || t > rx.saturating_add(cfg.ingest.max_future_skew_ms) {
            if too_old {
                ctx.stats.ignored_stale += 1;
            }
            ctx.ignore(event.event_id, IgnoreReason::ClockOutOfRange);
            return out;
        }
        if server.frontier.is_some_and(|f| t <= f) {
            ctx.ignore(event.event_id, IgnoreReason::Late);
            return out;
        }
        ctx.stats.accepted += 1;
        server.remember(event.event_id, cfg.ingest.dedupe_capacity);
        server.observe_clock(t, rx, cfg.ingest.max_future_skew_ms);
        let b = Buffered {
            event: sanitize(event),
            verified: meta.verified,
        };
        server.buffer.insert(b.key(), b);
        let wm = server.watermark.map_or(t, |w| w.max(t));
        server.watermark = Some(wm);
        server.advance(&mut ctx, wm - cfg.ingest.reorder_window_ms);
        out
    }

    /// Feeds a batch (convenience; same as calling [`Self::ingest`] per event).
    pub fn ingest_batch<'a>(
        &mut self,
        server_id: ServerId,
        events: impl IntoIterator<Item = &'a TelemetryEvent>,
        meta: IngestMeta,
    ) -> Vec<EngineOutput> {
        let mut out = Vec::new();
        for e in events {
            out.extend(self.ingest(server_id, e, meta));
        }
        out
    }

    /// Advances every server's frontier from the backend wall clock (`now_ms`, Unix ms) and
    /// finalizes highlights whose post-roll has elapsed and that nothing can extend any more.
    /// Call periodically (e.g. every 250–1000 ms).
    pub fn tick(&mut self, now_ms: UnixMillis) -> Vec<EngineOutput> {
        let mut out = Vec::new();
        let cfg = &self.cfg;
        for (sid, s) in &mut self.servers {
            let Some(off) = s.clock_offset else { continue };
            let target = now_ms
                .saturating_add(off)
                .saturating_sub(cfg.ingest.reorder_window_ms + cfg.ingest.clock_grace_ms);
            let mut ctx = Ctx {
                cfg,
                server_id: *sid,
                out: &mut out,
                stats: &mut self.stats,
            };
            s.advance(&mut ctx, target);
        }
        out
    }

    /// Serializable copy of the full state (config included).
    pub fn snapshot(&self) -> EngineSnapshot {
        EngineSnapshot {
            version: SNAPSHOT_VERSION,
            config: self.cfg.clone(),
            servers: self.servers.clone(),
            stats: self.stats.clone(),
        }
    }

    /// Restores an engine from a snapshot, running it with the configuration stored in the
    /// snapshot. Same as `restore_with_config(snapshot, snapshot.config().clone())`.
    pub fn from_snapshot(snapshot: EngineSnapshot) -> Result<Self, SnapshotError> {
        let config = snapshot.config.clone();
        Self::restore_with_config(snapshot, config)
    }

    /// Restores the state of `snapshot` but runs it with `config`; the configuration stored
    /// in the snapshot is ignored. Use this when the deployment's configuration must win over
    /// the one the snapshot was taken with (e.g. an environment override of
    /// `ingest.max_event_age_ms`). To change only some fields, start from
    /// [`EngineSnapshot::config`]:
    ///
    /// ```
    /// # use csl_highlights::{EngineConfig, HighlightEngine};
    /// # let snapshot = HighlightEngine::new(EngineConfig::default()).unwrap().snapshot();
    /// let mut config = snapshot.config().clone();
    /// config.ingest.max_event_age_ms = 30 * 60 * 1_000;
    /// let engine = HighlightEngine::restore_with_config(snapshot, config).unwrap();
    /// assert_eq!(engine.config().ingest.max_event_age_ms, 1_800_000);
    /// ```
    ///
    /// `config` is validated like in [`Self::new`]. Snapshots of every earlier layout with
    /// `version == SNAPSHOT_VERSION` restore (fields added since default). Restored state is
    /// read under the new configuration from the next event on: ingest settings apply to new
    /// events only (`dedupe_capacity` trims the ring to the newest ids); window, detection
    /// and scoring settings also shape highlights that were open at snapshot time. Change
    /// those only between matches if open highlights must be built exactly as before.
    pub fn restore_with_config(
        snapshot: EngineSnapshot,
        config: EngineConfig,
    ) -> Result<Self, SnapshotError> {
        if snapshot.version != SNAPSHOT_VERSION {
            return Err(SnapshotError::Version {
                found: snapshot.version,
                expected: SNAPSHOT_VERSION,
            });
        }
        config.validate()?;
        let mut servers = snapshot.servers;
        for s in servers.values_mut() {
            while s.seen_order.len() > config.ingest.dedupe_capacity {
                s.seen_order.pop_front();
            }
            s.seen = s.seen_order.iter().copied().collect();
        }
        Ok(Self {
            cfg: config,
            servers,
            stats: snapshot.stats,
        })
    }
}

impl EngineSnapshot {
    /// Configuration the engine had when the snapshot was taken.
    pub fn config(&self) -> &EngineConfig {
        &self.config
    }
}

/// Drops non-finite / negative distances so state stays serializable and sane.
fn sanitize(e: &TelemetryEvent) -> TelemetryEvent {
    let mut e = e.clone();
    if let TelemetryEventKind::PlayerKilled { distance_m, .. }
    | TelemetryEventKind::PlayerDowned { distance_m, .. } = &mut e.kind
        && distance_m.is_some_and(|d| !d.is_finite() || d < 0.0)
    {
        *distance_m = None;
    }
    e
}
