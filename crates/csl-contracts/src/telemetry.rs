//! Tournament telemetry emitted by the authorized CSL server-side plugin running on a Rust
//! game server (see `plugins/oxide-csl-telemetry`). Delivered to the backend as a signed batch:
//!
//! ```text
//! POST /v1/telemetry/batch
//! X-CSL-Server:    <ServerId>
//! X-CSL-Timestamp: <unix seconds>
//! X-CSL-Signature: v1=<hex(HMAC-SHA256(server_secret, "{timestamp}.{raw_body}"))>
//! body: TelemetryBatch (JSON)
//! ```
//!
//! The backend rejects batches with bad signatures, timestamps outside ±300 s, or `seq`
//! values it has already accepted (replay protection). See SECURITY.md §Telemetry authenticity.
//!
//! The game client is never involved in producing telemetry; nothing here reads game memory.

use crate::ids::{EventId, ServerId, SteamId};
use crate::time::UnixMillis;
use serde::{Deserialize, Serialize};

/// HTTP header names for signed telemetry.
pub const HEADER_SERVER: &str = "X-CSL-Server";
pub const HEADER_TIMESTAMP: &str = "X-CSL-Timestamp";
pub const HEADER_SIGNATURE: &str = "X-CSL-Signature";
/// Allowed clock skew between plugin and backend for signed requests.
pub const MAX_SIGNATURE_SKEW_SECS: i64 = 300;
/// Maximum events per batch accepted by the backend.
pub const MAX_BATCH_EVENTS: usize = 500;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TelemetryBatch {
    pub protocol: u32,
    pub server_id: ServerId,
    /// Plugin build identifier, e.g. "csl-telemetry/1.0.0 (Carbon)".
    pub plugin_version: String,
    pub events: Vec<TelemetryEvent>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TelemetryEvent {
    pub event_id: EventId,
    /// Strictly increasing per server for the lifetime of the server secret.
    pub seq: u64,
    /// Game-server wall clock when the event happened.
    pub occurred_at: UnixMillis,
    /// Plugin-local key of the match this event belongs to, if a match is active.
    #[serde(default)]
    pub match_key: Option<String>,
    #[serde(default)]
    pub round: Option<u32>,
    pub kind: TelemetryEventKind,
}

/// Competitive format of a CSL match.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TeamFormat {
    #[serde(rename = "1v1")]
    OneVOne,
    #[serde(rename = "2v2")]
    TwoVTwo,
    #[serde(rename = "5v5")]
    FiveVFive,
    #[serde(rename = "8v8")]
    EightVEight,
    Other,
}

impl TeamFormat {
    pub fn team_size(self) -> Option<u32> {
        match self {
            Self::OneVOne => Some(1),
            Self::TwoVTwo => Some(2),
            Self::FiveVFive => Some(5),
            Self::EightVEight => Some(8),
            Self::Other => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Region {
    Na,
    Eu,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamRoster {
    /// Plugin-local team key (stable within a match).
    pub team_key: String,
    pub name: String,
    pub players: Vec<SteamId>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TelemetryEventKind {
    MatchStarted {
        format: TeamFormat,
        region: Region,
        teams: Vec<TeamRoster>,
        /// Identifier of the match in CSL's own systems (e.g. 8v8.gg), when the server
        /// operator configured it. Opaque to CSL Capture.
        #[serde(default)]
        external_ref: Option<String>,
        #[serde(default)]
        tournament_name: Option<String>,
    },
    MatchEnded {
        #[serde(default)]
        winner_team_key: Option<String>,
        #[serde(default)]
        reason: Option<String>,
    },
    RoundStarted {
        round: u32,
    },
    RoundEnded {
        round: u32,
        #[serde(default)]
        winner_team_key: Option<String>,
    },
    /// A player entered the wounded ("downed") state.
    PlayerDowned {
        #[serde(default)]
        attacker: Option<SteamId>,
        victim: SteamId,
        #[serde(default)]
        weapon: Option<String>,
        #[serde(default)]
        distance_m: Option<f32>,
        #[serde(default)]
        headshot: bool,
    },
    /// A player died. `attacker` is `None` for environmental/suicide deaths.
    PlayerKilled {
        #[serde(default)]
        attacker: Option<SteamId>,
        victim: SteamId,
        #[serde(default)]
        weapon: Option<String>,
        #[serde(default)]
        distance_m: Option<f32>,
        #[serde(default)]
        headshot: bool,
    },
    PlayerRevived {
        player: SteamId,
        #[serde(default)]
        reviver: Option<SteamId>,
    },
    TeamEliminated {
        team_key: String,
    },
    PlayerConnected {
        player: SteamId,
        #[serde(default)]
        display_name: Option<String>,
    },
    PlayerDisconnected {
        player: SteamId,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kill_event_wire_format() {
        let ev = TelemetryEvent {
            event_id: EventId::new(),
            seq: 7,
            occurred_at: 1_700_000_000_000,
            match_key: Some("m-1".into()),
            round: Some(3),
            kind: TelemetryEventKind::PlayerKilled {
                attacker: Some(SteamId(1)),
                victim: SteamId(2),
                weapon: Some("rifle.ak".into()),
                distance_m: Some(42.5),
                headshot: true,
            },
        };
        let v: serde_json::Value = serde_json::to_value(&ev).unwrap();
        assert_eq!(v["kind"]["type"], "player_killed");
        assert_eq!(v["kind"]["attacker"], "1");
        let back: TelemetryEvent = serde_json::from_value(v).unwrap();
        assert_eq!(back, ev);
    }

    #[test]
    fn team_format_wire_names() {
        assert_eq!(
            serde_json::to_string(&TeamFormat::EightVEight).unwrap(),
            "\"8v8\""
        );
        assert_eq!(TeamFormat::FiveVFive.team_size(), Some(5));
    }
}
