//! Highlights: scored moments that should become clips.

use crate::ids::{EventId, HighlightId, MatchId, SteamId};
use crate::time::UnixMillis;
use serde::{Deserialize, Serialize};
use std::fmt;

/// What made a moment notable.
///
/// Forward compatible (ADR-0011, C-4): a kind added by a newer backend deserializes as
/// [`HighlightKind::Unknown`] on older desktops instead of rejecting the whole highlight
/// (which would lose the clip). Consumers treat `Unknown` as "some highlight" (generic title,
/// no score contribution). Producers never emit it.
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
        #[serde(with = "crate::float::finite")]
        distance_m: f32,
    },
    /// User pressed the "clip that" hotkey.
    Manual,
    /// A kind this build does not know (sent by a newer peer). Serializes as
    /// `{"type":"unknown"}`; never produced deliberately.
    #[serde(other)]
    Unknown,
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
///
/// Invariant (ADR-0011, C-14): `start_ms < end_ms`. Enforced on deserialization and by
/// [`TimeWindow::new`]; the fields stay public for literal construction by trusted code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "RawTimeWindow")]
pub struct TimeWindow {
    pub start_ms: UnixMillis,
    pub end_ms: UnixMillis,
}

#[derive(Deserialize)]
struct RawTimeWindow {
    start_ms: UnixMillis,
    end_ms: UnixMillis,
}

impl TryFrom<RawTimeWindow> for TimeWindow {
    type Error = InvalidRange;
    fn try_from(r: RawTimeWindow) -> Result<Self, Self::Error> {
        Self::new(r.start_ms, r.end_ms)
    }
}

/// A range whose end is not after its start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidRange {
    pub start: i64,
    pub end: i64,
}

impl fmt::Display for InvalidRange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "invalid range: end ({}) must be after start ({})",
            self.end, self.start
        )
    }
}

impl std::error::Error for InvalidRange {}

impl TimeWindow {
    /// Checked constructor: `end_ms` must be strictly after `start_ms`.
    pub fn new(start_ms: UnixMillis, end_ms: UnixMillis) -> Result<Self, InvalidRange> {
        if end_ms > start_ms {
            Ok(Self { start_ms, end_ms })
        } else {
            Err(InvalidRange {
                start: start_ms,
                end: end_ms,
            })
        }
    }
    /// `end_ms - start_ms` (saturating; positive for every valid window).
    pub fn duration_ms(&self) -> i64 {
        self.end_ms.saturating_sub(self.start_ms)
    }
    pub fn overlaps(&self, other: &TimeWindow) -> bool {
        self.start_ms < other.end_ms && other.start_ms < self.end_ms
    }
    /// Whether the invariant holds (useful for literal-constructed values).
    pub fn is_valid(&self) -> bool {
        self.end_ms > self.start_ms
    }
}

/// Valid range of [`Highlight::score`] (and of `ClipSettings.min_score`).
pub const SCORE_RANGE: std::ops::RangeInclusive<f32> = 0.0..=100.0;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Highlight {
    pub id: HighlightId,
    /// The player this highlight belongs to (whose recording should be clipped).
    pub player: SteamId,
    pub kinds: Vec<HighlightKind>,
    /// 0.0 ..= 100.0 ([`SCORE_RANGE`]), higher is better. See csl-highlights for the scoring
    /// model. Never non-finite on the wire (see [`crate::float`]).
    #[serde(with = "crate::float::finite")]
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn time_window_rejects_inverted_and_empty() {
        assert!(serde_json::from_str::<TimeWindow>(r#"{"start_ms":2000,"end_ms":1000}"#).is_err());
        assert!(serde_json::from_str::<TimeWindow>(r#"{"start_ms":1000,"end_ms":1000}"#).is_err());
        let w: TimeWindow = serde_json::from_str(r#"{"start_ms":1000,"end_ms":2000}"#).unwrap();
        assert_eq!(w, TimeWindow::new(1000, 2000).unwrap());
        assert_eq!(w.duration_ms(), 1000);
        assert!(TimeWindow::new(5, 5).is_err());
    }

    #[test]
    fn unknown_highlight_kind_is_tolerated() {
        let k: Vec<HighlightKind> =
            serde_json::from_str(r#"[{"type":"kill"},{"type":"ace","extra":1}]"#).unwrap();
        assert_eq!(k, vec![HighlightKind::Kill, HighlightKind::Unknown]);
        assert_eq!(
            serde_json::to_string(&HighlightKind::Unknown).unwrap(),
            r#"{"type":"unknown"}"#
        );
    }
}
