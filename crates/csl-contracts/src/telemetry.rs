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
//! Normative ingest rules (DECISIONS.md ADR-0011 §C-9/C-10/C-11 has the full text):
//!
//! * **Whole-request rejection** only for: bad/missing auth headers or signature, timestamp
//!   outside ±300 s, unknown/inactive server (all `401`); `X-CSL-Server != body.server_id`,
//!   unsupported `protocol`, malformed envelope, more than [`MAX_BATCH_EVENTS`] events or an
//!   invalid known event (`400`); body over 1 MiB (`413`). The signature covers
//!   `{timestamp}.{body}` only, so the backend **must** check the header against
//!   `body.server_id` and verify with the header server's secret.
//! * Otherwise the answer is `200` [`crate::api::TelemetryAck`] `{accepted, duplicates,
//!   ignored}`, also for partially or fully replayed batches.
//! * An event is a **duplicate** (dropped, counted, never reprocessed) when its `event_id` or its
//!   `(server, secret epoch, seq)` was accepted before. A lower `seq` that was never seen is
//!   **accepted** (late/out-of-order delivery); bounded-memory guards may reject unseen `seq`
//!   values older than [`REPLAY_WINDOW`] below the high-water mark (counted as `ignored`).
//! * Events of a kind this build does not know parse as [`TelemetryEventKind::Unknown`]; they
//!   are counted as `ignored` and not stored (C-4). They never reject the batch.
//! * The plugin persists `seq` across restarts (it never reuses a value for the lifetime of a
//!   secret); after a secret rotation the backend starts a new epoch, so the plugin may keep
//!   counting or restart.
//! * A match is identified by `(server_id, match_key)`; plugins should use a UUID (or another
//!   value never reused on that server) as `match_key`.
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
/// Unseen `seq` values at least this far below a server's high-water mark may be rejected by
/// bounded-memory replay guards (`csl_telemetry::replay::WINDOW` uses the same value).
/// Unseen values inside the window must be accepted.
pub const REPLAY_WINDOW: u64 = 1024;
/// Maximum length (Unicode scalar values) of a map name ([`is_valid_map_name`], F-19).
pub const MAX_MAP_NAME_CHARS: usize = 64;

/// Map names (`MatchStarted.map`, `MatchContext.map`, `LiveMatch.map`) are short, printable
/// strings: 1..=[`MAX_MAP_NAME_CHARS`] characters, not blank, no control characters and no
/// invisible formatting/bidi characters (which could spoof text in the admin UI). Producers
/// that cannot satisfy this send `None` instead of guessing.
pub fn is_valid_map_name(s: &str) -> bool {
    let n = s.chars().count();
    (1..=MAX_MAP_NAME_CHARS).contains(&n)
        && !s.trim().is_empty()
        && s.chars().all(|c| {
            !c.is_control()
                && !matches!(
                    c,
                    '\u{200B}'..='\u{200F}'
                        | '\u{202A}'..='\u{202E}'
                        | '\u{2060}'..='\u{2069}'
                        | '\u{FEFF}'
                )
        })
}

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
    /// Strictly increasing per server for the lifetime of the server secret, persisted by the
    /// plugin across restarts (never reused). Replay/dedupe rules: module docs.
    pub seq: u64,
    /// Game-server wall clock when the event happened.
    pub occurred_at: UnixMillis,
    /// Plugin-chosen key of the match this event belongs to, if a match is active. The backend
    /// identifies a match by `(server_id, match_key)`, so the key must never be reused on the
    /// same server (recommended: a UUID).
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
    /// Any other format, including formats this build does not know yet (forward compatible).
    #[serde(other)]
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
    /// Any other region, including regions this build does not know yet (forward compatible).
    #[serde(other)]
    Other,
}

impl Region {
    pub const NAMES: [&'static str; 3] = ["na", "eu", "other"];

    /// Strict variant for *input* DTOs where the value is chosen by a person (e.g.
    /// `RegisterServerRequest`): unknown strings are an error instead of falling back to
    /// [`Region::Other`]. Use with `#[serde(deserialize_with = "Region::deserialize_strict")]`.
    pub fn deserialize_strict<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        match s.as_str() {
            "na" => Ok(Region::Na),
            "eu" => Ok(Region::Eu),
            "other" => Ok(Region::Other),
            _ => Err(serde::de::Error::unknown_variant(&s, &Self::NAMES)),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamRoster {
    /// Plugin-local team key (stable within a match).
    pub team_key: String,
    pub name: String,
    pub players: Vec<SteamId>,
}

/// What happened. Forward compatible (ADR-0011, C-4): a `type` this build does not know
/// deserializes as [`TelemetryEventKind::Unknown`] (its other fields are discarded) instead of
/// failing the whole batch; ingest ignores and counts it. New fields on known kinds are
/// ignored by older readers (no `deny_unknown_fields` anywhere).
///
/// Kills: `attacker == None` means environment/NPC/fall damage; `attacker == Some(victim)`
/// means suicide (C-17). Neither counts as a player kill for highlights.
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
        /// Map / level name as the game server reports it (F-19), e.g. `"Procedural Map"`.
        /// `None` (field omitted) when the server does not know it; never inferred. When
        /// present it must satisfy [`is_valid_map_name`] (backend rejects the batch otherwise).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        map: Option<String>,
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
        #[serde(default, with = "crate::float::opt_finite")]
        distance_m: Option<f32>,
        #[serde(default)]
        headshot: bool,
    },
    /// A player died. `attacker` is `None` for environment/NPC deaths and equals `victim` for
    /// suicides.
    PlayerKilled {
        #[serde(default)]
        attacker: Option<SteamId>,
        victim: SteamId,
        #[serde(default)]
        weapon: Option<String>,
        #[serde(default, with = "crate::float::opt_finite")]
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
    /// An event kind this build does not know (sent by a newer plugin). Serializes as
    /// `{"type":"unknown"}`; plugins never emit it.
    #[serde(other)]
    Unknown,
}

impl TelemetryEventKind {
    /// Whether this build knows the event kind.
    pub fn is_known(&self) -> bool {
        !matches!(self, Self::Unknown)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_kind_does_not_reject_the_batch() {
        let body = serde_json::json!({
            "protocol": 1,
            "server_id": "01920000-0000-7000-8000-0000000005e7",
            "plugin_version": "future",
            "events": [
                {"event_id": "01920000-0000-7000-8000-000000000e01", "seq": 1, "occurred_at": 1,
                 "kind": {"type": "round_started", "round": 1, "new_field": true}},
                {"event_id": "01920000-0000-7000-8000-000000000e02", "seq": 2, "occurred_at": 2,
                 "kind": {"type": "vehicle_destroyed", "who": "76561198000000001"}}
            ]
        });
        let b: TelemetryBatch = serde_json::from_value(body).unwrap();
        assert_eq!(
            b.events[0].kind,
            TelemetryEventKind::RoundStarted { round: 1 }
        );
        assert_eq!(b.events[1].kind, TelemetryEventKind::Unknown);
        assert!(!b.events[1].kind.is_known());
    }

    #[test]
    fn map_name_is_optional_additive_and_validated() {
        // F-19: old producers (no `map`) still parse; `None` is omitted on the wire.
        let old = serde_json::json!({"type": "match_started", "format": "2v2", "region": "eu",
            "teams": []});
        let k: TelemetryEventKind = serde_json::from_value(old.clone()).unwrap();
        let TelemetryEventKind::MatchStarted { map, .. } = &k else {
            panic!("wrong kind")
        };
        assert!(map.is_none());
        assert!(serde_json::to_value(&k).unwrap().get("map").is_none());
        let mut new = old;
        new["map"] = "Procedural Map".into();
        let k: TelemetryEventKind = serde_json::from_value(new).unwrap();
        assert!(
            matches!(k, TelemetryEventKind::MatchStarted { map: Some(ref m), .. }
            if m == "Procedural Map")
        );

        for ok in [
            "Procedural Map",
            "HapisIsland",
            "Ŝtrandkarte 3",
            &"x".repeat(64),
        ] {
            assert!(is_valid_map_name(ok), "{ok:?}");
        }
        for bad in [
            "",
            "   ",
            &"x".repeat(65),
            "map\nname",
            "tab\there",
            "\u{202E}paM",
            "zero\u{200B}width",
            "\u{0007}",
        ] {
            assert!(!is_valid_map_name(bad), "{bad:?}");
        }
    }

    #[test]
    fn unknown_format_and_region_map_to_other() {
        assert_eq!(
            serde_json::from_str::<TeamFormat>("\"3v3\"").unwrap(),
            TeamFormat::Other
        );
        assert_eq!(
            serde_json::from_str::<Region>("\"oce\"").unwrap(),
            Region::Other
        );
        assert_eq!(
            serde_json::from_str::<TeamFormat>("\"5v5\"").unwrap(),
            TeamFormat::FiveVFive
        );
    }

    #[test]
    fn kill_event_wire_format() {
        let ev = TelemetryEvent {
            event_id: EventId::new(),
            seq: 7,
            occurred_at: 1_700_000_000_000,
            match_key: Some("m-1".into()),
            round: Some(3),
            kind: TelemetryEventKind::PlayerKilled {
                attacker: Some(SteamId(76561198000000001)),
                victim: SteamId(76561198000000002),
                weapon: Some("rifle.ak".into()),
                distance_m: Some(42.5),
                headshot: true,
            },
        };
        let v: serde_json::Value = serde_json::to_value(&ev).unwrap();
        assert_eq!(v["kind"]["type"], "player_killed");
        assert_eq!(v["kind"]["attacker"], "76561198000000001");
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
