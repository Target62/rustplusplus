//! Backend -> desktop WebSocket protocol (`GET /v1/realtime`, bearer auth via
//! `Sec-WebSocket-Protocol: csl.v1, bearer.<token>` or `?access_token=`).
//! JSON text frames, one message per frame.

use crate::highlight::Highlight;
use crate::ids::{EventId, MatchId};
use crate::telemetry::{Region, TeamFormat};
use crate::time::UnixMillis;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMessage {
    /// Time-sync probe; server answers with `Pong`.
    Ping { client_time_ms: UnixMillis },
    /// Client saved (or decided not to save) the highlight.
    HighlightAck {
        highlight_id: crate::ids::HighlightId,
        saved: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LiveMatch {
    pub match_id: MatchId,
    pub format: TeamFormat,
    pub region: Region,
    #[serde(default)]
    pub tournament_name: Option<String>,
    pub teams: Vec<LiveTeam>,
    #[serde(default)]
    pub round: Option<u32>,
    pub started_at: UnixMillis,
    /// Team key of the connected user's team, if they are on a roster.
    #[serde(default)]
    pub own_team_key: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LiveTeam {
    pub team_key: String,
    pub name: String,
    pub score: u32,
    pub alive: u32,
    pub size: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerMessage {
    Hello {
        protocol: u32,
        server_time_ms: UnixMillis,
    },
    Pong {
        client_time_ms: UnixMillis,
        server_time_ms: UnixMillis,
    },
    /// The user's current match changed (started, round changed, score changed).
    MatchUpdate { live: LiveMatch },
    MatchEnded {
        match_id: MatchId,
        #[serde(default)]
        winner_team_key: Option<String>,
    },
    /// A highlight for the connected user. The desktop should save the window from its buffer.
    HighlightDetected { highlight: Highlight },
    /// Lightweight per-event notification for UI feeds (kill feed in the tournament view).
    FeedEvent {
        event_id: EventId,
        text: String,
        occurred_at: UnixMillis,
    },
}
