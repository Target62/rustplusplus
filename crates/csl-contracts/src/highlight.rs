//! Highlights: scored moments that should become clips.

use crate::ids::{EventId, HighlightId, MatchId, SteamId};
use crate::time::UnixMillis;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum HighlightKind {
    Kill,
    /// `count` kills within the multi-kill window.
    MultiKill {
        count: u32,
    },
    /// `count` consecutive kills without dying in the current round/match.
    KillStreak {
        count: u32,
    },
    /// Last player alive on their team who won the round against `opponents` players.
    Clutch {
        opponents: u32,
    },
    /// The player (or their team) eliminated an entire enemy team of `team_size`.
    TeamWipe {
        team_size: u32,
    },
    RoundWin,
    MatchWin,
    Headshot,
    LongShot {
        distance_m: f32,
    },
    /// User pressed the "clip that" hotkey.
    Manual,
}

/// Where a highlight came from. Only `Telemetry` highlights backed by server-signed events
/// are considered `verified` (see SECURITY.md).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum HighlightSource {
    Telemetry { verified: bool },
    Manual,
}

/// A time window on the **game-server wall clock** (Unix ms). The desktop converts it to the
/// capture timeline with [`crate::time::ClockMapping::server_unix_to_capture`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimeWindow {
    pub start_ms: UnixMillis,
    pub end_ms: UnixMillis,
}

impl TimeWindow {
    pub fn duration_ms(&self) -> i64 {
        self.end_ms - self.start_ms
    }
    pub fn overlaps(&self, other: &TimeWindow) -> bool {
        self.start_ms < other.end_ms && other.start_ms < self.end_ms
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Highlight {
    pub id: HighlightId,
    /// The player this highlight belongs to (whose recording should be clipped).
    pub player: SteamId,
    pub kinds: Vec<HighlightKind>,
    /// 0.0 ..= 100.0, higher is better. See csl-highlights for the scoring model.
    pub score: f32,
    /// Window to clip, including pre-roll and post-roll.
    pub window: TimeWindow,
    /// Time of the key moment inside `window` (e.g. the final kill), server Unix ms.
    pub peak_ms: UnixMillis,
    pub event_ids: Vec<EventId>,
    #[serde(default)]
    pub match_id: Option<MatchId>,
    #[serde(default)]
    pub round: Option<u32>,
    pub source: HighlightSource,
    /// Human readable, e.g. "Triple kill · 2v4 clutch".
    pub title: String,
}
