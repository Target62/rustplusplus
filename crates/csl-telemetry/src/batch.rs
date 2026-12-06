//! Structural validation of a decoded [`TelemetryBatch`].
//!
//! Signature verification only proves the batch came from a holder of the server secret; this
//! module bounds what such a holder (or a buggy plugin) can make the backend store: protocol
//! version, batch size, header/body server agreement, strictly increasing `seq`, plausible
//! `occurred_at`, and bounded string/roster sizes.

use csl_contracts::ids::{EventId, ServerId};
use csl_contracts::telemetry::{
    MAX_BATCH_EVENTS, TelemetryBatch, TelemetryEvent, TelemetryEventKind, is_valid_map_name,
};
use std::collections::HashSet;

/// The only protocol version this crate understands.
pub const PROTOCOL_VERSION: u32 = 1;

/// Tunable bounds. [`BatchLimits::default`] is what production uses.
#[derive(Debug, Clone)]
pub struct BatchLimits {
    pub max_events: usize,
    /// Events may not be timestamped further than this into the future (clock skew allowance).
    pub max_future_ms: i64,
    /// Events older than this are rejected (the plugin spills to disk and retries, so this is
    /// generous: 72 h).
    pub max_age_ms: i64,
    pub max_plugin_version_len: usize,
    pub max_key_len: usize,
    pub max_name_len: usize,
    pub max_weapon_len: usize,
    pub max_text_len: usize,
    pub max_teams: usize,
    pub max_players_per_team: usize,
    pub max_round: u32,
    pub max_distance_m: f32,
}

impl Default for BatchLimits {
    fn default() -> Self {
        Self {
            max_events: MAX_BATCH_EVENTS,
            max_future_ms: 60_000,
            max_age_ms: 72 * 3600 * 1000,
            max_plugin_version_len: 128,
            max_key_len: 128,
            max_name_len: 128,
            max_weapon_len: 64,
            max_text_len: 256,
            max_teams: 16,
            max_players_per_team: 32,
            max_round: 10_000,
            max_distance_m: 10_000.0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BatchError {
    #[error("unsupported protocol version {got} (supported: {supported})")]
    UnsupportedProtocol { got: u32, supported: u32 },
    #[error("too many events: {got} (max {max})")]
    TooManyEvents { got: usize, max: usize },
    #[error("server id in body does not match X-CSL-Server header")]
    ServerMismatch,
    #[error("event {index}: seq {seq} is not greater than the previous event's seq")]
    NonMonotonicSeq { index: usize, seq: u64 },
    #[error("event {index}: duplicate event_id {event_id} within batch")]
    DuplicateEventId { index: usize, event_id: EventId },
    #[error("event {index}: occurred_at is too far in the future")]
    TimestampInFuture { index: usize },
    #[error("event {index}: occurred_at is too old")]
    TimestampTooOld { index: usize },
    #[error("event {index}: field `{field}` exceeds {max} bytes")]
    FieldTooLong {
        index: usize,
        field: &'static str,
        max: usize,
    },
    #[error("event {index}: invalid map name (1..=64 printable characters)")]
    InvalidMapName { index: usize },
    #[error("event {index}: field `{field}` is empty")]
    FieldEmpty { index: usize, field: &'static str },
    #[error("event {index}: too many teams ({got}, max {max})")]
    TooManyTeams {
        index: usize,
        got: usize,
        max: usize,
    },
    #[error("event {index}: team roster too large ({got}, max {max})")]
    RosterTooLarge {
        index: usize,
        got: usize,
        max: usize,
    },
    #[error("event {index}: round out of range")]
    RoundOutOfRange { index: usize },
    #[error("event {index}: distance_m out of range")]
    BadDistance { index: usize },
}

/// Validate `batch` against `header_server` (the `X-CSL-Server` value) at receive time
/// `now_ms` (Unix ms). Empty batches are valid (plugin heartbeat).
pub fn validate_batch(
    batch: &TelemetryBatch,
    header_server: ServerId,
    now_ms: i64,
    limits: &BatchLimits,
) -> Result<(), BatchError> {
    if batch.protocol != PROTOCOL_VERSION {
        return Err(BatchError::UnsupportedProtocol {
            got: batch.protocol,
            supported: PROTOCOL_VERSION,
        });
    }
    if batch.server_id != header_server {
        return Err(BatchError::ServerMismatch);
    }
    if batch.events.len() > limits.max_events {
        return Err(BatchError::TooManyEvents {
            got: batch.events.len(),
            max: limits.max_events,
        });
    }
    if batch.plugin_version.len() > limits.max_plugin_version_len {
        return Err(BatchError::FieldTooLong {
            index: 0,
            field: "plugin_version",
            max: limits.max_plugin_version_len,
        });
    }
    let mut prev_seq: Option<u64> = None;
    let mut ids = HashSet::with_capacity(batch.events.len());
    for (index, ev) in batch.events.iter().enumerate() {
        if prev_seq.is_some_and(|p| ev.seq <= p) {
            return Err(BatchError::NonMonotonicSeq { index, seq: ev.seq });
        }
        prev_seq = Some(ev.seq);
        if !ids.insert(ev.event_id) {
            return Err(BatchError::DuplicateEventId {
                index,
                event_id: ev.event_id,
            });
        }
        validate_event(index, ev, now_ms, limits)?;
    }
    Ok(())
}

fn check_len(index: usize, field: &'static str, v: &str, max: usize) -> Result<(), BatchError> {
    if v.len() > max {
        Err(BatchError::FieldTooLong { index, field, max })
    } else {
        Ok(())
    }
}

fn check_opt(
    index: usize,
    field: &'static str,
    v: &Option<String>,
    max: usize,
) -> Result<(), BatchError> {
    v.as_deref()
        .map_or(Ok(()), |s| check_len(index, field, s, max))
}

fn check_key(index: usize, field: &'static str, v: &str, max: usize) -> Result<(), BatchError> {
    if v.is_empty() {
        return Err(BatchError::FieldEmpty { index, field });
    }
    check_len(index, field, v, max)
}

fn check_distance(index: usize, d: Option<f32>, max: f32) -> Result<(), BatchError> {
    match d {
        Some(v) if !v.is_finite() || !(0.0..=max).contains(&v) => {
            Err(BatchError::BadDistance { index })
        }
        _ => Ok(()),
    }
}

fn validate_event(
    index: usize,
    ev: &TelemetryEvent,
    now_ms: i64,
    l: &BatchLimits,
) -> Result<(), BatchError> {
    if ev.occurred_at > now_ms.saturating_add(l.max_future_ms) {
        return Err(BatchError::TimestampInFuture { index });
    }
    if ev.occurred_at < now_ms.saturating_sub(l.max_age_ms) {
        return Err(BatchError::TimestampTooOld { index });
    }
    check_opt(index, "match_key", &ev.match_key, l.max_key_len)?;
    if ev.round.is_some_and(|r| r > l.max_round) {
        return Err(BatchError::RoundOutOfRange { index });
    }
    match &ev.kind {
        TelemetryEventKind::MatchStarted {
            teams,
            external_ref,
            tournament_name,
            map,
            ..
        } => {
            if map.as_deref().is_some_and(|m| !is_valid_map_name(m)) {
                return Err(BatchError::InvalidMapName { index });
            }
            if teams.len() > l.max_teams {
                return Err(BatchError::TooManyTeams {
                    index,
                    got: teams.len(),
                    max: l.max_teams,
                });
            }
            for t in teams {
                check_key(index, "team_key", &t.team_key, l.max_key_len)?;
                check_len(index, "team_name", &t.name, l.max_name_len)?;
                if t.players.len() > l.max_players_per_team {
                    return Err(BatchError::RosterTooLarge {
                        index,
                        got: t.players.len(),
                        max: l.max_players_per_team,
                    });
                }
            }
            check_opt(index, "external_ref", external_ref, l.max_text_len)?;
            check_opt(index, "tournament_name", tournament_name, l.max_text_len)?;
        }
        TelemetryEventKind::MatchEnded {
            winner_team_key,
            reason,
        } => {
            check_opt(index, "winner_team_key", winner_team_key, l.max_key_len)?;
            check_opt(index, "reason", reason, l.max_text_len)?;
        }
        TelemetryEventKind::RoundStarted { round } => {
            if *round > l.max_round {
                return Err(BatchError::RoundOutOfRange { index });
            }
        }
        TelemetryEventKind::RoundEnded {
            round,
            winner_team_key,
        } => {
            if *round > l.max_round {
                return Err(BatchError::RoundOutOfRange { index });
            }
            check_opt(index, "winner_team_key", winner_team_key, l.max_key_len)?;
        }
        TelemetryEventKind::PlayerDowned {
            weapon, distance_m, ..
        }
        | TelemetryEventKind::PlayerKilled {
            weapon, distance_m, ..
        } => {
            check_opt(index, "weapon", weapon, l.max_weapon_len)?;
            check_distance(index, *distance_m, l.max_distance_m)?;
        }
        // Unknown kinds (newer plugin) pass: only the envelope is checked; ingest ignores and
        // counts them (ADR-0011, C-4).
        TelemetryEventKind::PlayerRevived { .. }
        | TelemetryEventKind::PlayerDisconnected { .. }
        | TelemetryEventKind::Unknown => {}
        TelemetryEventKind::TeamEliminated { team_key } => {
            check_key(index, "team_key", team_key, l.max_key_len)?;
        }
        TelemetryEventKind::PlayerConnected { display_name, .. } => {
            check_opt(index, "display_name", display_name, l.max_name_len)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use csl_contracts::ids::SteamId;
    use csl_contracts::telemetry::{Region, TeamFormat, TeamRoster};

    const NOW: i64 = 1_700_000_000_000;

    fn ev(seq: u64, kind: TelemetryEventKind) -> TelemetryEvent {
        TelemetryEvent {
            event_id: EventId::new(),
            seq,
            occurred_at: NOW - 1000,
            match_key: Some("m".into()),
            round: Some(1),
            kind,
        }
    }

    fn kill(seq: u64) -> TelemetryEvent {
        ev(
            seq,
            TelemetryEventKind::PlayerKilled {
                attacker: Some(SteamId(1)),
                victim: SteamId(2),
                weapon: Some("rifle.ak".into()),
                distance_m: Some(10.0),
                headshot: false,
            },
        )
    }

    fn batch(server: ServerId, events: Vec<TelemetryEvent>) -> TelemetryBatch {
        TelemetryBatch {
            protocol: PROTOCOL_VERSION,
            server_id: server,
            plugin_version: "csl-telemetry/1.0.0 (Carbon)".into(),
            events,
        }
    }

    fn check(b: &TelemetryBatch, s: ServerId) -> Result<(), BatchError> {
        validate_batch(b, s, NOW, &BatchLimits::default())
    }

    #[test]
    fn accepts_valid_and_empty() {
        let s = ServerId::new();
        assert_eq!(
            check(&batch(s, vec![kill(1), kill(2), kill(10)]), s),
            Ok(())
        );
        assert_eq!(check(&batch(s, vec![]), s), Ok(()));
    }

    #[test]
    fn rejects_protocol_server_and_size() {
        let s = ServerId::new();
        let mut b = batch(s, vec![kill(1)]);
        b.protocol = 2;
        assert!(matches!(
            check(&b, s),
            Err(BatchError::UnsupportedProtocol { .. })
        ));
        let b = batch(s, vec![kill(1)]);
        assert_eq!(check(&b, ServerId::new()), Err(BatchError::ServerMismatch));
        let big = batch(s, (1..=(MAX_BATCH_EVENTS as u64 + 1)).map(kill).collect());
        assert!(matches!(
            check(&big, s),
            Err(BatchError::TooManyEvents { .. })
        ));
        let max = batch(s, (1..=MAX_BATCH_EVENTS as u64).map(kill).collect());
        assert_eq!(check(&max, s), Ok(()));
    }

    #[test]
    fn rejects_non_monotonic_and_duplicate_ids() {
        let s = ServerId::new();
        let b = batch(s, vec![kill(5), kill(5)]);
        assert!(matches!(
            check(&b, s),
            Err(BatchError::NonMonotonicSeq { index: 1, .. })
        ));
        let b = batch(s, vec![kill(5), kill(4)]);
        assert!(matches!(
            check(&b, s),
            Err(BatchError::NonMonotonicSeq { .. })
        ));
        let a = kill(1);
        let mut c = kill(2);
        c.event_id = a.event_id;
        assert!(matches!(
            check(&batch(s, vec![a, c]), s),
            Err(BatchError::DuplicateEventId { index: 1, .. })
        ));
    }

    #[test]
    fn rejects_bad_timestamps() {
        let s = ServerId::new();
        let mut e = kill(1);
        e.occurred_at = NOW + 61_000;
        assert!(matches!(
            check(&batch(s, vec![e]), s),
            Err(BatchError::TimestampInFuture { .. })
        ));
        let mut e = kill(1);
        e.occurred_at = NOW + 59_000;
        assert_eq!(check(&batch(s, vec![e]), s), Ok(()));
        let mut e = kill(1);
        e.occurred_at = NOW - 73 * 3600 * 1000;
        assert!(matches!(
            check(&batch(s, vec![e]), s),
            Err(BatchError::TimestampTooOld { .. })
        ));
    }

    #[test]
    fn rejects_oversized_fields_and_rosters() {
        let s = ServerId::new();
        let long = "x".repeat(300);
        let e = ev(
            1,
            TelemetryEventKind::PlayerKilled {
                attacker: None,
                victim: SteamId(2),
                weapon: Some(long),
                distance_m: None,
                headshot: false,
            },
        );
        assert!(matches!(
            check(&batch(s, vec![e]), s),
            Err(BatchError::FieldTooLong {
                field: "weapon",
                ..
            })
        ));
        let roster = |n: usize| TeamRoster {
            team_key: "a".into(),
            name: "A".into(),
            players: (0..n as u64).map(SteamId).collect(),
        };
        let mk = |teams| {
            ev(
                1,
                TelemetryEventKind::MatchStarted {
                    format: TeamFormat::EightVEight,
                    region: Region::Na,
                    teams,
                    external_ref: None,
                    tournament_name: None,
                    map: None,
                },
            )
        };
        assert_eq!(
            check(&batch(s, vec![mk(vec![roster(8), roster(8)])]), s),
            Ok(())
        );
        assert!(matches!(
            check(&batch(s, vec![mk(vec![roster(33)])]), s),
            Err(BatchError::RosterTooLarge { .. })
        ));
        assert!(matches!(
            check(&batch(s, vec![mk((0..17).map(|_| roster(1)).collect())]), s),
            Err(BatchError::TooManyTeams { .. })
        ));
        let mut bad = roster(1);
        bad.team_key.clear();
        assert!(matches!(
            check(&batch(s, vec![mk(vec![bad])]), s),
            Err(BatchError::FieldEmpty { .. })
        ));
    }

    #[test]
    fn rejects_bad_distance_and_round() {
        let s = ServerId::new();
        for d in [f32::NAN, -1.0, 1.0e9, f32::INFINITY] {
            let e = ev(
                1,
                TelemetryEventKind::PlayerDowned {
                    attacker: None,
                    victim: SteamId(2),
                    weapon: None,
                    distance_m: Some(d),
                    headshot: false,
                },
            );
            assert!(matches!(
                check(&batch(s, vec![e]), s),
                Err(BatchError::BadDistance { .. })
            ));
        }
        let mut e = kill(1);
        e.round = Some(10_001);
        assert!(matches!(
            check(&batch(s, vec![e]), s),
            Err(BatchError::RoundOutOfRange { .. })
        ));
    }

    #[test]
    fn match_started_map_name_is_validated() {
        let s = ServerId::new();
        let mk = |map: Option<String>| {
            ev(
                1,
                TelemetryEventKind::MatchStarted {
                    format: TeamFormat::EightVEight,
                    region: Region::Na,
                    teams: vec![],
                    external_ref: None,
                    tournament_name: None,
                    map,
                },
            )
        };
        for ok in [
            None,
            Some("Procedural Map".to_string()),
            Some("x".repeat(64)),
        ] {
            assert_eq!(check(&batch(s, vec![mk(ok)]), s), Ok(()));
        }
        for bad in [
            "".to_string(),
            "   ".into(),
            "a\nb".into(),
            "evil\u{202E}gpj".into(),
            "x".repeat(65),
        ] {
            assert_eq!(
                check(&batch(s, vec![mk(Some(bad))]), s),
                Err(BatchError::InvalidMapName { index: 0 })
            );
        }
    }
}
