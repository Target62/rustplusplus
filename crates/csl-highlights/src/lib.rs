//! # csl-highlights
//!
//! Server-side highlight detection from authoritative, HMAC-verified tournament telemetry
//! (ADR-0006). Pure Rust, no I/O, no async runtime, deterministic: time is always passed in
//! (`occurred_at` of events, `received_at` of batches, `now` of [`HighlightEngine::tick`]).
//! Nothing here reads game memory; telemetry is the only input.
//!
//! ```text
//! signed batch ─► backend verifies HMAC/replay ─► engine.ingest(server, event, meta)
//!                                                   │ dedupe · sanity · reorder buffer
//!                                                   ▼
//!                       per-match state machine (rosters, rounds, downs, streaks, clutches)
//!                                                   ▼
//!                          per-player pending highlight (moments → window/kinds/score)
//!                                                   ▼
//!          engine.tick(now) ─► Finalized(DetectedHighlight) ─► WS push to player's desktop
//! ```
//!
//! ## Decisions (summary; full rationale in `docs/agents/AGENT-04-highlights.md`)
//!
//! * **Ordering**: events are re-sorted by `(occurred_at, seq)` inside a reorder window
//!   (default 2 s) and processed when the per-server *frontier* passes them. The frontier is
//!   `max(occurred_at) − reorder_window` while events stream, and is advanced from the
//!   wall clock in `tick` (with an estimated server-clock offset and a grace period) when
//!   the server is idle. Events at or behind the frontier are rejected as late.
//! * **Stale events**: an event whose `occurred_at` is more than
//!   `IngestConfig::max_event_age_ms` (default 10 min) older than its batch's `received_at`
//!   is dropped (`IgnoreReason::ClockOutOfRange`, counted in `EngineStats::ignored_stale`).
//!   When that event is a `MatchStarted` (plugin backlog replay after an outage) the match
//!   gets no highlights at all, although the backend stored the telemetry. Plugin authors:
//!   see `plugins/oxide-csl-telemetry/README.md`. Event-id dedupe and the frontier guard replay
//!   independently of this window.
//! * **Kill credit**: a death credits the enemy who *downed* the victim (if the victim was
//!   downed by an enemy and not revived since — covers bleed-outs, finishes by the downer's
//!   teammates and even teamkills of a downed player); otherwise the enemy who killed them.
//!   A different finisher gets no credit by default ([`config::FinisherCredit::Downer`]).
//!   Downs are provisional moments until the victim dies; a revive retracts them.
//!   Teamkills, suicides and environmental deaths never credit anyone.
//! * **Streaks**: consecutive credited eliminations; reset on own death (any cause) and at
//!   match end; *kept* across round boundaries (surviving rounds is part of a streak) and
//!   across disconnects.
//! * **Clutch**: a player who is the only *standing* (alive, not downed, connected)
//!   participant of their team while ≥ 2 opponents stand; `opponents` = max standing
//!   opponents during the situation. Succeeds when every opposing team is eliminated or the
//!   player's team wins the round; cancelled when the player goes down/dies/disconnects or
//!   a teammate is revived/reconnects. Never in 1v1 or free-for-all.
//! * **Disconnects**: a disconnected participant counts as eliminated for clutch math and
//!   team-wipe detection, but never produces credit; reconnecting restores them.
//! * **Team wipe**: all participants of a team dead or disconnected with ≥ 1 credited death;
//!   credited to players whose latest elimination of that team is within
//!   `team_wipe_window_ms` of the wipe, scored by their share of the team's deaths.
//! * **Windows**: `[first − pre_roll(len), last + post_roll]`, pre-roll growing with action
//!   length, capped at `max_clip_ms`; overlapping/adjacent windows of a player merge; a
//!   highlight finalizes only when nothing can extend it (see [`config::EngineConfig::extension_horizon_ms`]).
//!
//! ## State lifetime (P-H5)
//!
//! A long-running backend feeds one engine for weeks; everything it retains is bounded and
//! [`HighlightEngine::state_counts`] reports it.
//!
//! * **A match ends** on `MatchEnded`, when a new `MatchStarted` on the same server
//!   supersedes it (closed without a winner), or when it received no event for
//!   `IngestConfig::match_idle_timeout_ms` (default 6 h) of frontier time (closed without a
//!   winner, `EngineStats::expired_matches`). An ended match is dropped once its last
//!   highlight is final; only each player's last clip end is carried to the server's next
//!   match (clip floors, dropped once older than any pre-roll can reach). Later events
//!   carrying its key are `OutsideMatch`, as before.
//! * **Scrim sessions** (free-for-all) end the same way when idle. While active they drop
//!   players whose state cannot influence a future highlight (see
//!   `IngestConfig::scrim_compact_players`); a player unseen for the idle timeout leaves the
//!   session, losing a streak or an unresolved down.
//! * **Dedupe ring**: once a server holds no match, no scrim and nothing buffered, every
//!   remembered event id is at or behind the frontier, so the ring is dropped. A repeat of
//!   such an event is still rejected, as `Late` (or `ClockOutOfRange` when also older than
//!   `max_event_age_ms`) instead of `Duplicate`; it never reaches match state.
//! * **Per server** the engine keeps a small record for ever (frontier, clock-offset estimate,
//!   up to 1024 backend `MatchId` bindings of matches it never saw start): the frontier is
//!   what rejects replays of everything already processed, so it must not be forgotten.
//!
//! Detection is unchanged by all of this except for matches and scrim players idle past the
//! timeout (`tests/state_bounds.rs`, `tests/snapshot_compat.rs`).
//!
//! ## Snapshots
//!
//! [`HighlightEngine::snapshot`] serializes the whole state, configuration included.
//! [`HighlightEngine::from_snapshot`] restores it with the stored configuration;
//! [`HighlightEngine::restore_with_config`] restores it under a configuration supplied by
//! the caller (e.g. the deployment's), starting from [`EngineSnapshot::config`] to change
//! single fields. Layout changes stay additive (new fields default), so every snapshot with
//! `version == SNAPSHOT_VERSION` restores; `tests/fixtures/` pins one written before P-H5.
// n-1: no FFI in this crate; the CLAUDE.md `unsafe` rule is compiler-enforced.
#![forbid(unsafe_code)]

pub mod config;
mod engine;
mod id;
mod matchstate;
mod output;
mod pending;
pub mod score;
pub mod title;

/// Synthetic telemetry generator and evaluation harness (feature `sim`; tests/benchmarks
/// only — it fabricates labelled *synthetic* matches and must never feed production).
#[cfg(feature = "sim")]
pub mod sim;
pub use config::{EngineConfig, FinisherCredit, ScoringConfig, ScrimPolicy};
pub use engine::{EngineSnapshot, HighlightEngine, IngestMeta, SNAPSHOT_VERSION};
pub use output::{DetectedHighlight, EngineOutput, EngineStateCounts, EngineStats, IgnoreReason};
pub use score::{Importance, ScoreBreakdown, ScoreComponent};

/// Invalid engine configuration.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ConfigError {
    #[error("invalid highlight engine config: {0}")]
    Invalid(&'static str),
}

/// Snapshot could not be restored.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SnapshotError {
    #[error("unsupported snapshot version {found} (expected {expected})")]
    Version { found: u32, expected: u32 },
    #[error(transparent)]
    Config(#[from] ConfigError),
}
