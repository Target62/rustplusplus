//! Synthetic telemetry for tests, evaluation and benchmarks (feature `sim`).
//!
//! * [`Script`] — hand-written scenarios with deterministic event ids and `seq`.
//! * [`generator`] — seeded random match generator with ground-truth labels and delivery noise.
//! * [`eval`] — runs the engine over generated matches and measures precision/recall.
//!
//! Everything here is synthetic and labelled as such; it is never used on production paths.

pub mod eval;
pub mod generator;

use crate::{DetectedHighlight, EngineOutput, HighlightEngine, IngestMeta};
use csl_contracts::ids::{EventId, ServerId, SteamId};
use csl_contracts::telemetry::{
    Region, TeamFormat, TeamRoster, TelemetryEvent, TelemetryEventKind,
};
use uuid::Uuid;

/// SplitMix64: tiny, fast, deterministic PRNG (no external dependency).
#[derive(Debug, Clone)]
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(seed ^ 0x9e37_79b9_7f4a_7c15)
    }
    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
    /// Uniform in `[0, 1)`.
    pub fn f64(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }
    pub fn chance(&mut self, p: f64) -> bool {
        self.f64() < p
    }
    /// Uniform in `[lo, hi]`.
    pub fn range(&mut self, lo: i64, hi: i64) -> i64 {
        if hi <= lo {
            return lo;
        }
        lo + (self.next_u64() % ((hi - lo + 1) as u64)) as i64
    }
    pub fn pick<'a, T>(&mut self, xs: &'a [T]) -> Option<&'a T> {
        if xs.is_empty() {
            None
        } else {
            Some(&xs[(self.next_u64() % xs.len() as u64) as usize])
        }
    }
}

/// Deterministic server id for tests.
pub fn server(n: u128) -> ServerId {
    ServerId(Uuid::from_u128(
        0x5e5e_0000_0000_0000_0000_0000_0000_0000 | n,
    ))
}

/// Optional shot details for kills and downs.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Shot {
    pub weapon: Option<String>,
    pub distance_m: Option<f32>,
    pub headshot: bool,
}

impl Shot {
    pub fn weapon(w: &str, distance_m: f32) -> Self {
        Self {
            weapon: Some(w.to_owned()),
            distance_m: Some(distance_m),
            headshot: false,
        }
    }
    pub fn headshot(mut self) -> Self {
        self.headshot = true;
        self
    }
}

/// Builder for hand-written scenarios. Times are server Unix ms; ids and `seq` are
/// deterministic functions of `(seed, counter)`.
#[derive(Debug, Clone)]
pub struct Script {
    pub match_key: Option<String>,
    pub now: i64,
    pub events: Vec<TelemetryEvent>,
    seed: u64,
    seq: u64,
}

impl Script {
    pub fn new(seed: u64, start_ms: i64) -> Self {
        Self {
            match_key: None,
            now: start_ms,
            events: Vec::new(),
            seed,
            seq: 0,
        }
    }

    pub fn wait(&mut self, ms: i64) -> &mut Self {
        self.now += ms;
        self
    }

    pub fn at(&mut self, t: i64) -> &mut Self {
        self.now = t;
        self
    }

    pub fn next_event_id(&self) -> EventId {
        EventId(Uuid::from_u128(
            (u128::from(self.seed) << 64) | u128::from(self.seq + 1),
        ))
    }

    /// Appends an event with the current match key.
    pub fn push(&mut self, kind: TelemetryEventKind) -> EventId {
        let key = self.match_key.clone();
        self.push_with_key(kind, key)
    }

    pub fn push_with_key(
        &mut self,
        kind: TelemetryEventKind,
        match_key: Option<String>,
    ) -> EventId {
        let id = self.next_event_id();
        self.seq += 1;
        self.events.push(TelemetryEvent {
            event_id: id,
            seq: self.seq,
            occurred_at: self.now,
            match_key,
            round: None,
            kind,
        });
        id
    }

    pub fn match_started(
        &mut self,
        key: &str,
        format: TeamFormat,
        teams: &[(&str, &[u64])],
    ) -> EventId {
        self.match_key = Some(key.to_owned());
        let teams = teams
            .iter()
            .map(|(k, ps)| TeamRoster {
                team_key: (*k).to_owned(),
                name: format!("Team {k}"),
                players: ps.iter().map(|p| SteamId(*p)).collect(),
            })
            .collect();
        self.push(TelemetryEventKind::MatchStarted {
            format,
            region: Region::Eu,
            teams,
            external_ref: Some(format!("8v8gg-{key}")),
            tournament_name: Some("CSL Synthetic Cup".to_owned()),
            map: None,
        })
    }

    pub fn match_ended(&mut self, winner: Option<&str>) -> EventId {
        self.push(TelemetryEventKind::MatchEnded {
            winner_team_key: winner.map(str::to_owned),
            reason: None,
        })
    }

    pub fn round_started(&mut self, round: u32) -> EventId {
        self.push(TelemetryEventKind::RoundStarted { round })
    }

    pub fn round_ended(&mut self, round: u32, winner: Option<&str>) -> EventId {
        self.push(TelemetryEventKind::RoundEnded {
            round,
            winner_team_key: winner.map(str::to_owned),
        })
    }

    pub fn kill(&mut self, attacker: Option<u64>, victim: u64) -> EventId {
        self.kill_with(attacker, victim, Shot::default())
    }

    pub fn kill_with(&mut self, attacker: Option<u64>, victim: u64, shot: Shot) -> EventId {
        self.push(TelemetryEventKind::PlayerKilled {
            attacker: attacker.map(SteamId),
            victim: SteamId(victim),
            weapon: shot.weapon,
            distance_m: shot.distance_m,
            headshot: shot.headshot,
        })
    }

    pub fn down(&mut self, attacker: Option<u64>, victim: u64) -> EventId {
        self.down_with(attacker, victim, Shot::default())
    }

    pub fn down_with(&mut self, attacker: Option<u64>, victim: u64, shot: Shot) -> EventId {
        self.push(TelemetryEventKind::PlayerDowned {
            attacker: attacker.map(SteamId),
            victim: SteamId(victim),
            weapon: shot.weapon,
            distance_m: shot.distance_m,
            headshot: shot.headshot,
        })
    }

    pub fn revive(&mut self, player: u64, reviver: Option<u64>) -> EventId {
        self.push(TelemetryEventKind::PlayerRevived {
            player: SteamId(player),
            reviver: reviver.map(SteamId),
        })
    }

    pub fn team_eliminated(&mut self, team_key: &str) -> EventId {
        self.push(TelemetryEventKind::TeamEliminated {
            team_key: team_key.to_owned(),
        })
    }

    pub fn disconnect(&mut self, p: u64) -> EventId {
        self.push(TelemetryEventKind::PlayerDisconnected { player: SteamId(p) })
    }

    pub fn connect(&mut self, p: u64) -> EventId {
        self.push(TelemetryEventKind::PlayerConnected {
            player: SteamId(p),
            display_name: None,
        })
    }
}

/// Everything the engine produced while driving a sequence.
#[derive(Debug, Clone, Default)]
pub struct DriveResult {
    pub outputs: Vec<EngineOutput>,
}

impl DriveResult {
    pub fn finalized(&self) -> Vec<&DetectedHighlight> {
        self.outputs
            .iter()
            .filter_map(|o| match o {
                EngineOutput::Finalized(d) => Some(d.as_ref()),
                _ => None,
            })
            .collect()
    }

    pub fn provisional(&self) -> Vec<&DetectedHighlight> {
        self.outputs
            .iter()
            .filter_map(|o| match o {
                EngineOutput::Provisional(d) => Some(d.as_ref()),
                _ => None,
            })
            .collect()
    }

    pub fn for_player(&self, p: u64) -> Vec<&DetectedHighlight> {
        self.finalized()
            .into_iter()
            .filter(|d| d.highlight.player == SteamId(p))
            .collect()
    }
}

/// Delivers `(event, received_at)` pairs in the given order, ticking the engine every
/// `tick_ms` of receive time, then ticks far past the end so everything finalizes.
pub fn drive(
    engine: &mut HighlightEngine,
    server_id: ServerId,
    deliveries: &[(TelemetryEvent, i64)],
    tick_ms: i64,
) -> DriveResult {
    let mut out = Vec::new();
    let mut next_tick: Option<i64> = None;
    let mut last_rx = i64::MIN;
    for (ev, rx) in deliveries {
        let mut t = next_tick.unwrap_or(*rx);
        while t <= *rx {
            out.extend(engine.tick(t));
            t += tick_ms.max(1);
        }
        next_tick = Some(t);
        out.extend(engine.ingest(server_id, ev, IngestMeta::verified(*rx)));
        last_rx = last_rx.max(*rx);
    }
    if last_rx > i64::MIN {
        out.extend(engine.tick(last_rx + 600_000));
    }
    DriveResult { outputs: out }
}

/// Delivers events in order with a fixed latency (`received_at = occurred_at + latency`).
pub fn drive_in_order(
    engine: &mut HighlightEngine,
    server_id: ServerId,
    events: &[TelemetryEvent],
) -> DriveResult {
    let d: Vec<(TelemetryEvent, i64)> = events
        .iter()
        .map(|e| (e.clone(), e.occurred_at + 250))
        .collect();
    drive(engine, server_id, &d, 500)
}
