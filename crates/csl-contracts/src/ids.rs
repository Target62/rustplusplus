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
uuid_id!(/// A read-only monitoring credential (ADR-0016; `csl_contracts::monitoring`).
    MonitoringCredentialId);

/// A 64-bit SteamID (SteamID64) of an **individual** account, serialized as a **string** to
/// survive JavaScript number precision.
///
/// Canonical wire form (ADR-0011, C-7/C-8): ASCII decimal digits only, no sign, no leading
/// zeros, no whitespace, value inside [`SteamId::MIN_INDIVIDUAL`]`..=`[`SteamId::MAX_INDIVIDUAL`]
/// (universe Public, type Individual, instance Desktop, account id 1..=2^32-1). Anything else
/// is rejected at deserialization. A JSON integer is still accepted (exact for Rust/C#
/// producers) but must be in the same range; serialization always produces the canonical
/// string.
///
/// The tuple field stays public so internal code and tests can build ids directly; only values
/// crossing a serde boundary are validated (use [`SteamId::new`] for checked construction).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SteamId(pub u64);

/// Why a SteamID64 was rejected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SteamIdError {
    /// Not a canonical decimal string (empty, sign, whitespace, leading zero, non-digit,
    /// overflow, negative or fractional number).
    NotCanonical,
    /// Well-formed number but not an individual (public universe) account id.
    OutOfRange(u64),
}

impl fmt::Display for SteamIdError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotCanonical => f.write_str(
                "SteamID64 must be a canonical decimal string (digits only, no sign or leading zeros)",
            ),
            Self::OutOfRange(v) => write!(
                f,
                "SteamID64 {v} is not an individual account id ({}..={})",
                SteamId::MIN_INDIVIDUAL,
                SteamId::MAX_INDIVIDUAL
            ),
        }
    }
}

impl std::error::Error for SteamIdError {}

impl SteamId {
    /// Smallest individual-account SteamID64 (account id 1).
    pub const MIN_INDIVIDUAL: u64 = 76_561_197_960_265_729;
    /// Largest individual-account SteamID64 (account id 2^32 - 1).
    pub const MAX_INDIVIDUAL: u64 = 76_561_202_255_233_023;

    /// Checked constructor: individual-account ids only.
    pub fn new(v: u64) -> Result<Self, SteamIdError> {
        if (Self::MIN_INDIVIDUAL..=Self::MAX_INDIVIDUAL).contains(&v) {
            Ok(Self(v))
        } else {
            Err(SteamIdError::OutOfRange(v))
        }
    }

    /// Whether the value is in the individual-account range.
    pub fn is_individual(self) -> bool {
        (Self::MIN_INDIVIDUAL..=Self::MAX_INDIVIDUAL).contains(&self.0)
    }

    /// Parse the canonical decimal form (see the type docs).
    pub fn parse(s: &str) -> Result<Self, SteamIdError> {
        let b = s.as_bytes();
        if b.is_empty() || b.len() > 20 || b[0] == b'0' || !b.iter().all(u8::is_ascii_digit) {
            return Err(SteamIdError::NotCanonical);
        }
        let v: u64 = s.parse().map_err(|_| SteamIdError::NotCanonical)?;
        Self::new(v)
    }
}

impl std::str::FromStr for SteamId {
    type Err = SteamIdError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl TryFrom<u64> for SteamId {
    type Error = SteamIdError;
    fn try_from(v: u64) -> Result<Self, Self::Error> {
        Self::new(v)
    }
}

impl Serialize for SteamId {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.0.to_string())
    }
}

impl<'de> Deserialize<'de> for SteamId {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl serde::de::Visitor<'_> for V {
            type Value = SteamId;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a canonical SteamID64 decimal string")
            }
            fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<SteamId, E> {
                SteamId::parse(v).map_err(E::custom)
            }
            fn visit_u64<E: serde::de::Error>(self, v: u64) -> Result<SteamId, E> {
                SteamId::new(v).map_err(E::custom)
            }
            fn visit_i64<E: serde::de::Error>(self, v: i64) -> Result<SteamId, E> {
                let v = u64::try_from(v).map_err(|_| E::custom(SteamIdError::NotCanonical))?;
                self.visit_u64(v)
            }
        }
        d.deserialize_any(V)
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
    fn steam_id_rejects_non_canonical_and_out_of_range() {
        for bad in [
            r#""+76561198012345678""#,
            r#""076561198012345678""#,
            r#"" 76561198012345678""#,
            r#""76561198012345678 ""#,
            r#""-76561198012345678""#,
            r#""7656119801234567a""#,
            r#""""#,
            r#""0""#,
            "0",
            r#""76561197960265728""#,
            r#""76561202255233024""#,
            r#""99999999999999999999999""#,
            "-1",
            "1.5",
            "null",
            "true",
        ] {
            assert!(
                serde_json::from_str::<SteamId>(bad).is_err(),
                "{bad} should be rejected"
            );
        }
        for good in [SteamId::MIN_INDIVIDUAL, SteamId::MAX_INDIVIDUAL] {
            let s = format!("\"{good}\"");
            assert_eq!(serde_json::from_str::<SteamId>(&s).unwrap(), SteamId(good));
        }
        assert_eq!(SteamId::new(1), Err(SteamIdError::OutOfRange(1)));
        assert!(!SteamId(7).is_individual());
        assert_eq!(
            "76561198000000001".parse::<SteamId>(),
            Ok(SteamId(76561198000000001))
        );
    }

    #[test]
    fn uuid_ids_are_time_ordered() {
        let a = ClipId::new();
        let b = ClipId::new();
        assert!(a <= b);
    }
}
