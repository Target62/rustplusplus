//! Backend -> desktop WebSocket protocol (`GET /v1/realtime`, bearer auth via
//! `Sec-WebSocket-Protocol: csl.v1, bearer.<token>`; a token in the query string is refused
//! since SEC-013).
//! JSON text frames, one message per frame.
//!
//! Forward compatibility (ADR-0011, C-4/C-13): both directions have an `Unknown` catch-all
//! variant, so a peer one release ahead can add message types without breaking the older side;
//! receivers ignore `Unknown` (it is not a protocol violation). Before closing a socket
//! deliberately the server sends [`ServerMessage::Goodbye`] with a reason, so clients do not
//! have to infer it from close codes.

use crate::highlight::Highlight;
use crate::ids::{ClipId, EventId, MatchId};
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
    /// A message type this server build does not know (sent by a newer desktop). Ignored.
    #[serde(other)]
    Unknown,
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
    /// Map / level name reported by the game server (F-19); `None` (omitted) when unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub map: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LiveTeam {
    pub team_key: String,
    pub name: String,
    pub score: u32,
    /// Players currently alive. **Withheld (`None`, field omitted) from every subscriber, staff
    /// included** (ADR-0012 / SEC-003, ADR-0012a / SEC-202: the alive count of the opposing
    /// team is a ghosting oracle). Reserved for a future delayed caster view that CSL would have
    /// to define first. Before ADR-0011 this was a required `u32`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alive: Option<u32>,
    pub size: u32,
}

/// Why the server is closing the socket (sent in [`ServerMessage::Goodbye`] right before the
/// close frame).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GoodbyeReason {
    /// The token family was revoked (logout elsewhere, refresh-token reuse). Sign in again.
    SessionRevoked,
    /// The access token expired. Refresh and reconnect.
    TokenExpired,
    /// No inbound frame for too long. Reconnect.
    IdleTimeout,
    /// Too many invalid frames. Fix the client; reconnect with backoff.
    ProtocolViolation,
    /// Server shutting down / redeploying. Reconnect with backoff.
    ServerShutdown,
    /// Any other (or newer) reason. Reconnect with backoff.
    #[serde(other)]
    Other,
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
    /// A round of the user's current match finished (ADR-0012). Clients use it to reveal the
    /// round's feed/kill information that was withheld while the round was live.
    RoundEnded {
        match_id: MatchId,
        round: u32,
        #[serde(default)]
        winner_team_key: Option<String>,
    },
    /// Lightweight per-event notification for UI feeds (kill feed in the tournament view).
    /// ADR-0012: for players this is only sent for rounds that have ended (no live kill feed
    /// during a round); enforcement in the backend is tracked by T2.2.
    FeedEvent {
        event_id: EventId,
        text: String,
        occurred_at: UnixMillis,
    },
    /// A client frame was rejected (unparsable / invalid). The socket stays open unless a
    /// `Goodbye` follows. `code` uses the [`crate::api::ApiErrorCode`] vocabulary.
    Error { code: String, message: String },
    /// The server is about to close the socket.
    Goodbye { reason: GoodbyeReason },
    /// F-27 (additive): one of the connected user's uploaded clips was quarantined and its
    /// stored object deleted. `reason` is a snake_case code; today only `sha256_mismatch`
    /// (the uploaded bytes do not hash to the `sha256` declared for the clip). Clients should
    /// show the clip as not uploaded; uploading that clip id again is refused (delete it and
    /// register it again).
    ClipQuarantined { clip_id: ClipId, reason: String },
    /// A message type this desktop build does not know (sent by a newer backend). Ignored.
    #[serde(other)]
    Unknown,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_messages_are_tolerated_both_ways() {
        let s: ServerMessage =
            serde_json::from_str(r#"{"type":"tournament_update","x":1}"#).unwrap();
        assert_eq!(s, ServerMessage::Unknown);
        let c: ClientMessage = serde_json::from_str(r#"{"type":"subscribe","topic":"x"}"#).unwrap();
        assert_eq!(c, ClientMessage::Unknown);
        let g: ServerMessage =
            serde_json::from_str(r#"{"type":"goodbye","reason":"maintenance_window"}"#).unwrap();
        assert_eq!(
            g,
            ServerMessage::Goodbye {
                reason: GoodbyeReason::Other
            }
        );
    }
}
