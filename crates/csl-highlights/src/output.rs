//! Engine outputs and counters.

use crate::config::EngineConfig;
use crate::score::ScoreBreakdown;
use csl_contracts::highlight::Highlight;
use csl_contracts::ids::{EventId, HighlightId, ServerId, SteamId};
use serde::{Deserialize, Serialize};

/// A highlight with the context the backend needs to route and persist it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DetectedHighlight {
    pub server_id: ServerId,
    /// Plugin-local match key (`None` for free-for-all scrim sessions).
    pub match_key: Option<String>,
    /// CSL / 8v8.gg match reference from `MatchStarted`, if configured.
    pub external_ref: Option<String>,
    pub highlight: Highlight,
    pub breakdown: ScoreBreakdown,
}

/// Why an event was dropped without affecting match state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IgnoreReason {
    /// Caller did not verify the batch signature and `accept_unverified` is off.
    Unverified,
    /// Same `event_id` already seen on this server.
    Duplicate,
    /// Older than the processing frontier (beyond the reorder window).
    Late,
    /// `occurred_at` implausibly far from `received_at`.
    ClockOutOfRange,
    /// No active match for the event (and scrim policy is `Ignore`).
    OutsideMatch,
    /// Kill/down/revive between rounds of a round-based match.
    OutsideRound,
    /// Victim (or subject) not on any roster of the match.
    UnknownPlayer,
    /// `MatchStarted` without a `match_key`.
    MissingMatchKey,
    /// `MatchStarted` for a key that is already active.
    DuplicateMatchStart,
    /// Contradicts the current state (e.g. victim already dead, revive of a standing player).
    StaleState,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum EngineOutput {
    /// A pending highlight changed (UI hint: "highlight incoming"). Not final: the window,
    /// kinds and score may still change, and it may be retracted.
    Provisional(Box<DetectedHighlight>),
    /// Final highlight: push to the player's desktop.
    Finalized(Box<DetectedHighlight>),
    /// A provisional highlight will not be finalized (revived victim, below threshold).
    Retracted {
        server_id: ServerId,
        player: SteamId,
        highlight_id: HighlightId,
    },
    /// The event was dropped. Diagnostics only.
    Ignored {
        server_id: ServerId,
        event_id: EventId,
        reason: IgnoreReason,
    },
}

/// Monotonic counters for metrics. Serialized with the snapshot.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct EngineStats {
    pub received: u64,
    pub accepted: u64,
    pub processed: u64,
    pub ignored_unverified: u64,
    pub ignored_duplicate: u64,
    pub ignored_late: u64,
    /// Events whose `occurred_at` is implausibly far from `received_at` (too old OR too far
    /// in the future); `ignored_stale` is the too-old subset.
    pub ignored_clock: u64,
    /// Subset of `ignored_clock`: events older than `IngestConfig::max_event_age_ms` relative
    /// to their batch's receive time (QA-E2E-03). A `MatchStarted` dropped here loses the whole
    /// match's highlights; alert on a non-zero rate.
    pub ignored_stale: u64,
    pub ignored_outside_match: u64,
    pub ignored_outside_round: u64,
    pub ignored_unknown_player: u64,
    pub ignored_other: u64,
    pub teamkills: u64,
    pub suicides: u64,
    pub environmental_deaths: u64,
    pub credited_eliminations: u64,
    /// Credits confirmed after their highlight was already finalized (no clip change).
    pub late_credits: u64,
    /// Moments that fell inside an already-finalized clip of the player.
    pub late_moments: u64,
    pub team_wipes: u64,
    /// Wipe contributors whose highlight was no longer open.
    pub wipe_unattached: u64,
    pub clutches: u64,
    pub provisional: u64,
    pub finalized: u64,
    pub suppressed_low_score: u64,
    pub retracted: u64,
    /// Matches and scrim sessions closed by `IngestConfig::match_idle_timeout_ms` (no
    /// `MatchEnded`, no superseding `MatchStarted`). A rising count means plugins stop
    /// mid-match.
    pub expired_matches: u64,
}

/// Sizes of the engine's retained state (metrics and tests). Every count is bounded on a
/// long-running server: see the crate docs, "State lifetime".
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EngineStateCounts {
    /// Servers the engine has seen (one small record each, kept for the late-event guard).
    pub servers: usize,
    /// Keyed matches held, live or ended with highlights still open.
    pub matches: usize,
    /// Subset of `matches` that already ended (waiting for their last highlights).
    pub ended_matches: usize,
    /// Free-for-all scrim sessions held.
    pub scrims: usize,
    /// Players tracked across held matches and scrims.
    pub players: usize,
    /// Open (not yet final) highlights.
    pub pending: usize,
    /// Events in reorder buffers.
    pub buffered: usize,
    /// Event ids in dedupe rings.
    pub dedupe_ids: usize,
    /// Backend `MatchId` bindings.
    pub bound_match_ids: usize,
    /// Per-player clip floors carried between matches.
    pub floors: usize,
}

impl EngineStats {
    pub(crate) fn count_ignored(&mut self, r: IgnoreReason) {
        match r {
            IgnoreReason::Unverified => self.ignored_unverified += 1,
            IgnoreReason::Duplicate => self.ignored_duplicate += 1,
            IgnoreReason::Late => self.ignored_late += 1,
            IgnoreReason::ClockOutOfRange => self.ignored_clock += 1,
            IgnoreReason::OutsideMatch => self.ignored_outside_match += 1,
            IgnoreReason::OutsideRound => self.ignored_outside_round += 1,
            IgnoreReason::UnknownPlayer => self.ignored_unknown_player += 1,
            IgnoreReason::MissingMatchKey
            | IgnoreReason::DuplicateMatchStart
            | IgnoreReason::StaleState => self.ignored_other += 1,
        }
    }
}

/// Mutable processing context threaded through the state machine.
pub(crate) struct Ctx<'a> {
    pub cfg: &'a EngineConfig,
    pub server_id: ServerId,
    pub out: &'a mut Vec<EngineOutput>,
    pub stats: &'a mut EngineStats,
}

impl Ctx<'_> {
    pub fn ignore(&mut self, event_id: EventId, reason: IgnoreReason) {
        self.stats.count_ignored(reason);
        self.out.push(EngineOutput::Ignored {
            server_id: self.server_id,
            event_id,
            reason,
        });
    }
}
