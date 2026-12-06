//! Seam between telemetry ingest and the highlight engine.
//!
//! P2 plugs `csl-highlights` in by implementing [`HighlightSink`]: the backend hands it every
//! batch of newly accepted events (ascending `seq`, already persisted) together with the
//! backend `MatchId` of each plugin `match_key`; the sink returns the highlights that became
//! final. The backend persists them, pushes `HighlightDetected` to the player's desktop and
//! stores them for the admin queue. In P1 the default is [`NoHighlights`] (no engine yet).

use async_trait::async_trait;
use csl_contracts::highlight::Highlight;
use csl_contracts::ids::{MatchId, ServerId};
use csl_contracts::telemetry::TelemetryEvent;
use std::collections::HashMap;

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
    async fn process(&self, batch: SinkBatch<'_>) -> Vec<Highlight>;
}

/// P1 default: no highlight engine is attached, so nothing is detected.
pub struct NoHighlights;

#[async_trait]
impl HighlightSink for NoHighlights {
    async fn process(&self, _batch: SinkBatch<'_>) -> Vec<Highlight> {
        Vec::new()
    }
}
