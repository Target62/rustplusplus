//! Strongly typed identifiers. All internally generated ids are UUIDv7 (time ordered).

use serde::{Deserialize, Serialize};
use std::fmt;
use uuid::Uuid;

macro_rules! uuid_id {
    ($(#[$m:meta])* $name:ident) => {
        $(#[$m])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(pub Uuid);

        impl $name {
            /// New time-ordered (v7) id.
            pub fn new() -> Self { Self(Uuid::now_v7()) }
        }
        impl Default for $name { fn default() -> Self { Self::new() } }
        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { self.0.fmt(f) }
        }
        impl std::str::FromStr for $name {
            type Err = uuid::Error;
            fn from_str(s: &str) -> Result<Self, Self::Err> { Ok(Self(Uuid::parse_str(s)?)) }
        }
    };
}

uuid_id!(/// A recorded clip (local and cloud share the same id).
    ClipId);
uuid_id!(/// A CSL Capture user account (backend).
    UserId);
uuid_id!(/// A detected highlight.
    HighlightId);
uuid_id!(/// A registered, authorized Rust game server running the CSL telemetry plugin.
    ServerId);
uuid_id!(/// A tournament match as known by the CSL Capture backend.
    MatchId);
uuid_id!(/// A single telemetry event (assigned by the emitting plugin, unique per server).
    EventId);
uuid_id!(/// A multipart upload session.
    UploadId);
uuid_id!(/// A tournament (event/bracket) as known by the CSL Capture backend.
    TournamentId);
uuid_id!(/// A team within a tournament.
    TeamId);

/// A 64-bit SteamID (SteamID64) serialized as a **string** to survive JavaScript number precision.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SteamId(pub u64);

impl Serialize for SteamId {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.0.to_string())
    }
}
impl<'de> Deserialize<'de> for SteamId {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Raw {
            S(String),
            N(u64),
        }
        match Raw::deserialize(d)? {
            Raw::S(s) => s.parse().map(SteamId).map_err(serde::de::Error::custom),
            Raw::N(n) => Ok(SteamId(n)),
        }
    }
}
impl fmt::Display for SteamId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steam_id_round_trips_as_string() {
        let id = SteamId(76561198000000001);
        let json = serde_json::to_string(&id).unwrap();
        assert_eq!(json, "\"76561198000000001\"");
        assert_eq!(serde_json::from_str::<SteamId>(&json).unwrap(), id);
        assert_eq!(
            serde_json::from_str::<SteamId>("76561198000000001").unwrap(),
            id
        );
    }

    #[test]
    fn uuid_ids_are_time_ordered() {
        let a = ClipId::new();
        let b = ClipId::new();
        assert!(a <= b);
    }
}
