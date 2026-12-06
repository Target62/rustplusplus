//! Telemetry simulator: deterministic, scripted, **signed** `TelemetryBatch` generation.
//!
//! Generates what an authorized CSL server plugin would send (`POST /v1/telemetry/batch`) for
//! realistic matches (1v1 .. 8v8) and for scripted highlight and adversarial scenarios. The
//! bytes in [`SignedRequest::body`] are exactly the bytes covered by the signature.
//!
//! Everything is deterministic for a given [`SimConfig`] (seeded RNG, no wall-clock reads in the
//! generators), so tests and P2 end-to-end runs are reproducible. Nothing here is compiled into
//! production crates: it lives in the QA test crate only.

use csl_contracts::PROTOCOL_VERSION;
use csl_contracts::ids::{EventId, ServerId, SteamId};
use csl_contracts::telemetry::{
    HEADER_SERVER, HEADER_SIGNATURE, HEADER_TIMESTAMP, MAX_BATCH_EVENTS, MAX_SIGNATURE_SKEW_SECS,
    Region, TeamFormat, TeamRoster, TelemetryBatch, TelemetryEvent, TelemetryEventKind,
};
use csl_telemetry::signing::sign;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use uuid::Uuid;

/// Path of the ingest endpoint.
pub const INGEST_PATH: &str = "/v1/telemetry/batch";

/// Dev-only default secret. Never use outside local QA runs.
pub const DEFAULT_SECRET: &str = "csl-qa-dev-secret";
/// Fixed default server id used by local QA runs.
pub const DEFAULT_SERVER_ID: &str = "01920000-0000-7000-8000-0000000005e7";

/// Body of a successful ingest response (`{accepted, duplicates}`; see API.md).
///
/// NOTE: this type is *not* defined in `csl-contracts` (reported as a contract gap).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct IngestAck {
    pub accepted: u32,
    pub duplicates: u32,
}

/// All scenarios the simulator can script.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Scenario {
    /// Full best-of-3 matches at each format.
    Match1v1,
    Match2v2,
    Match5v5,
    Match8v8,
    /// 5v5: last alive player wins a 1v3.
    Clutch,
    /// 5v5: one team eliminates the whole enemy team (size 5) without losing a player.
    TeamWipe,
    /// 5v5: one player kills four enemies within ~7 s.
    MultiKill,
    /// 2v2: a player kills a teammate (must not count as a kill/highlight).
    TeamKill,
    /// 2v2: the second batch repeats events (same event_id and seq) of the first.
    Duplicates,
    /// 2v2: events inside a batch in descending order, plus a late low-seq batch.
    OutOfOrder,
    /// 2v2: fresh signature over events whose seq numbers were already accepted.
    ReplayedSeq,
    /// 2v2: tampered body, wrong secret and malformed signature header.
    BadSignature,
    /// 2v2: timestamps outside (and just inside) the +-300 s window.
    SkewedTimestamp,
    /// 501 events in one batch (limit is 500).
    OversizeBatch,
    /// Header `X-CSL-Server` differs from `server_id` in the body.
    ServerMismatch,
}

impl Scenario {
    pub const ALL: [Scenario; 15] = [
        Scenario::Match1v1,
        Scenario::Match2v2,
        Scenario::Match5v5,
        Scenario::Match8v8,
        Scenario::Clutch,
        Scenario::TeamWipe,
        Scenario::MultiKill,
        Scenario::TeamKill,
        Scenario::Duplicates,
        Scenario::OutOfOrder,
        Scenario::ReplayedSeq,
        Scenario::BadSignature,
        Scenario::SkewedTimestamp,
        Scenario::OversizeBatch,
        Scenario::ServerMismatch,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Scenario::Match1v1 => "match-1v1",
            Scenario::Match2v2 => "match-2v2",
            Scenario::Match5v5 => "match-5v5",
            Scenario::Match8v8 => "match-8v8",
            Scenario::Clutch => "clutch",
            Scenario::TeamWipe => "team-wipe",
            Scenario::MultiKill => "multi-kill",
            Scenario::TeamKill => "team-kill",
            Scenario::Duplicates => "duplicates",
            Scenario::OutOfOrder => "out-of-order",
            Scenario::ReplayedSeq => "replayed-seq",
            Scenario::BadSignature => "bad-signature",
            Scenario::SkewedTimestamp => "skewed-timestamp",
            Scenario::OversizeBatch => "oversize-batch",
            Scenario::ServerMismatch => "server-mismatch",
        }
    }

    pub fn describe(self) -> &'static str {
        match self {
            Scenario::Match1v1 => "full best-of-3 1v1 match with random duels",
            Scenario::Match2v2 => "full best-of-3 2v2 match",
            Scenario::Match5v5 => "full best-of-3 5v5 match",
            Scenario::Match8v8 => "full best-of-3 8v8 match (16 players)",
            Scenario::Clutch => "5v5, last alive player kills 3 opponents and wins the round",
            Scenario::TeamWipe => "5v5, one team wipes the whole enemy team without losses",
            Scenario::MultiKill => "5v5, one player gets 4 kills within ~7 s",
            Scenario::TeamKill => "2v2, teamkill must not be counted as a kill",
            Scenario::Duplicates => "2v2, second batch re-sends three already accepted events",
            Scenario::OutOfOrder => "2v2, reversed event order in a batch and a late low-seq batch",
            Scenario::ReplayedSeq => "2v2, valid signature but seq numbers already accepted",
            Scenario::BadSignature => "2v2, three requests that must fail authentication",
            Scenario::SkewedTimestamp => "2v2, signed timestamps beyond +-300 s are rejected",
            Scenario::OversizeBatch => "501 events in one batch must be rejected",
            Scenario::ServerMismatch => "header server id differs from body server id",
        }
    }

    pub fn from_name(name: &str) -> Option<Scenario> {
        Scenario::ALL.into_iter().find(|s| s.name() == name)
    }
}

/// What a correct backend should do with a request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Expectation {
    /// 2xx with exactly these counters.
    Accepted { accepted: u32, duplicates: u32 },
    /// 401, nothing stored.
    Unauthorized,
    /// Any 4xx, nothing stored.
    Rejected,
    /// Either a 4xx or a 2xx with `accepted == 0` (replay protection may be reported either way).
    NoneAccepted,
    /// The contract does not define the outcome; report it, assert nothing.
    Unspecified { note: String },
}

impl Expectation {
    /// Check an actual HTTP response against the expectation.
    pub fn check(&self, status: u16, body: &str) -> Result<(), String> {
        let ack = || serde_json::from_str::<IngestAck>(body).ok();
        match self {
            Expectation::Accepted {
                accepted,
                duplicates,
            } => {
                if !(200..300).contains(&status) {
                    return Err(format!("expected 2xx, got {status}: {body}"));
                }
                match ack() {
                    Some(a) if a.accepted == *accepted && a.duplicates == *duplicates => Ok(()),
                    Some(a) => Err(format!(
                        "expected accepted={accepted} duplicates={duplicates}, got accepted={} duplicates={}",
                        a.accepted, a.duplicates
                    )),
                    None => Err(format!("response is not an ingest ack: {body}")),
                }
            }
            Expectation::Unauthorized => {
                if status == 401 {
                    Ok(())
                } else {
                    Err(format!("expected 401, got {status}: {body}"))
                }
            }
            Expectation::Rejected => {
                if (400..500).contains(&status) {
                    Ok(())
                } else {
                    Err(format!("expected a 4xx rejection, got {status}: {body}"))
                }
            }
            Expectation::NoneAccepted => {
                let rejected = (400..500).contains(&status);
                let nothing_stored =
                    (200..300).contains(&status) && ack().is_some_and(|a| a.accepted == 0);
                if rejected || nothing_stored {
                    Ok(())
                } else {
                    Err(format!(
                        "expected a 4xx or 2xx with accepted=0, got {status}: {body}"
                    ))
                }
            }
            Expectation::Unspecified { .. } => Ok(()),
        }
    }
}

/// One HTTP request the simulator would send.
#[derive(Debug, Clone)]
pub struct SignedRequest {
    pub label: String,
    /// Value for `X-CSL-Server`.
    pub server_header: String,
    /// Value for `X-CSL-Timestamp` (Unix seconds, decimal).
    pub timestamp: String,
    /// Value for `X-CSL-Signature`.
    pub signature: String,
    /// Raw JSON body; the signature covers exactly these bytes.
    pub body: Vec<u8>,
    pub expect: Expectation,
    /// Number of events in the body (0 when the body is not a batch).
    pub event_count: usize,
}

impl SignedRequest {
    pub fn headers(&self) -> [(&'static str, &str); 3] {
        [
            (HEADER_SERVER, self.server_header.as_str()),
            (HEADER_TIMESTAMP, self.timestamp.as_str()),
            (HEADER_SIGNATURE, self.signature.as_str()),
        ]
    }
}

/// Facts a correct highlight engine must derive from a scenario (ground truth for P2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum GroundTruth {
    /// Total legitimate (enemy) kills credited to `player` over the scenario.
    Kills { player: SteamId, count: u32 },
    /// `count` kills by `player` inside `within_ms`.
    MultiKill {
        player: SteamId,
        count: u32,
        within_ms: i64,
    },
    /// `player` was last alive on their team against `opponents` live enemies and won the round.
    Clutch {
        player: SteamId,
        opponents: u32,
        round: u32,
    },
    /// `team_key` eliminated an entire enemy team of `team_size`.
    TeamWipe {
        team_key: String,
        team_size: u32,
        round: u32,
    },
    /// A same-team kill: must never be counted as a kill or produce a highlight.
    TeamKill { attacker: SteamId, victim: SteamId },
}

/// A generated scenario: requests in send order plus ground truth.
#[derive(Debug, Clone)]
pub struct Plan {
    pub scenario: Scenario,
    pub requests: Vec<SignedRequest>,
    pub truth: Vec<GroundTruth>,
}

impl Plan {
    /// All events across requests whose expectation is not an auth failure (for analysis).
    pub fn all_events(&self) -> Vec<TelemetryEvent> {
        self.requests
            .iter()
            .filter_map(|r| serde_json::from_slice::<TelemetryBatch>(&r.body).ok())
            .flat_map(|b| b.events)
            .collect()
    }
}

/// Simulator configuration. Everything that influences output is here (fully deterministic).
#[derive(Debug, Clone)]
pub struct SimConfig {
    pub server_id: ServerId,
    pub secret: Vec<u8>,
    pub plugin_version: String,
    pub seed: u64,
    /// "Now" for request timestamps; the last event happens ~1 s before it.
    pub now_unix_s: i64,
    /// Max events per request (<= 500).
    pub chunk_size: usize,
    pub match_key: String,
    /// `seq` of the first event (default 1). A plugin's `seq` increases per server across
    /// matches, so several plans replayed against one registered server need disjoint ranges.
    pub first_seq: u64,
}

impl SimConfig {
    pub fn new(now_unix_s: i64) -> Self {
        Self {
            // INVARIANT: DEFAULT_SERVER_ID is a valid UUID literal.
            server_id: DEFAULT_SERVER_ID.parse().expect("valid default server id"),
            secret: DEFAULT_SECRET.as_bytes().to_vec(),
            plugin_version: "csl-telemetry-sim/0.1 (QA)".into(),
            seed: 1,
            now_unix_s,
            chunk_size: 100,
            match_key: "sim-match-1".into(),
            first_seq: 1,
        }
    }
}

// ---------------------------------------------------------------------------- RNG

/// SplitMix64: tiny, deterministic, good enough for scenario noise.
#[derive(Debug, Clone)]
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(seed.wrapping_add(0x9E37_79B9_7F4A_7C15))
    }
    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    /// Uniform in `lo..hi` (hi exclusive, `hi > lo`).
    pub fn range(&mut self, lo: i64, hi: i64) -> i64 {
        lo + (self.next_u64() % ((hi - lo) as u64)) as i64
    }
    pub fn chance(&mut self, percent: u64) -> bool {
        self.next_u64() % 100 < percent
    }
    pub fn pick(&mut self, len: usize) -> usize {
        (self.next_u64() % len as u64) as usize
    }
}

// ---------------------------------------------------------------------------- match builder

const WEAPONS: [(&str, i64, i64); 7] = [
    ("rifle.ak", 5, 120),
    ("rifle.lr300", 5, 140),
    ("smg.mp5", 3, 60),
    ("pistol.python", 3, 50),
    ("rifle.bolt", 60, 320),
    ("shotgun.pump", 2, 25),
    ("bow.hunting", 5, 70),
];

struct Team {
    key: String,
    name: String,
    players: Vec<SteamId>,
    alive: Vec<bool>,
}

impl Team {
    fn alive_count(&self) -> usize {
        self.alive.iter().filter(|a| **a).count()
    }
}

struct MatchBuilder {
    rng: Rng,
    id_base_ms: i64,
    teams: Vec<Team>,
    events: Vec<TelemetryEvent>,
    t_ms: i64,
    seq: u64,
    match_key: String,
    round: u32,
    kills: BTreeMap<SteamId, u32>,
    truth: Vec<GroundTruth>,
    scores: [u32; 2],
}

fn team_size(format: TeamFormat) -> usize {
    format.team_size().unwrap_or(1) as usize
}

impl MatchBuilder {
    fn new(cfg: &SimConfig, format: TeamFormat, region: Region) -> Self {
        let size = team_size(format);
        let mk = |idx: usize, key: &str, name: &str| Team {
            key: key.into(),
            name: name.into(),
            players: (0..size)
                .map(|i| SteamId(76_561_198_000_000_000 + (idx as u64) * 1_000 + i as u64 + 1))
                .collect(),
            alive: vec![true; size],
        };
        let mut b = Self {
            rng: Rng::new(cfg.seed),
            id_base_ms: cfg.now_unix_s * 1000 - 3_600_000,
            teams: vec![
                mk(0, "t-alpha", "Alpha Wolves"),
                mk(1, "t-bravo", "Bravo Squad"),
            ],
            events: Vec::new(),
            t_ms: 0,
            seq: cfg.first_seq.max(1),
            match_key: cfg.match_key.clone(),
            round: 0,
            kills: BTreeMap::new(),
            truth: Vec::new(),
            scores: [0, 0],
        };
        let roster: Vec<TeamRoster> = b
            .teams
            .iter()
            .map(|t| TeamRoster {
                team_key: t.key.clone(),
                name: t.name.clone(),
                players: t.players.clone(),
            })
            .collect();
        b.emit(
            TelemetryEventKind::MatchStarted {
                format,
                region,
                teams: roster,
                external_ref: Some(format!("sim-{}", cfg.seed)),
                tournament_name: Some("CSL QA Cup".into()),
                map: None,
            },
            0,
        );
        let players: Vec<SteamId> = b.teams.iter().flat_map(|t| t.players.clone()).collect();
        for (i, p) in players.into_iter().enumerate() {
            b.emit(
                TelemetryEventKind::PlayerConnected {
                    player: p,
                    display_name: Some(format!("sim_player_{i}")),
                },
                150,
            );
        }
        b
    }

    fn event_id(&mut self) -> EventId {
        // UUIDv7-shaped, deterministic: millisecond clock + RNG bytes.
        let mut rand = [0u8; 10];
        let a = self.rng.next_u64().to_le_bytes();
        let b = self.rng.next_u64().to_le_bytes();
        rand[..8].copy_from_slice(&a);
        rand[8..].copy_from_slice(&b[..2]);
        let ms = (self.id_base_ms + self.t_ms) as u64;
        EventId(uuid::Builder::from_unix_timestamp_millis(ms, &rand).into_uuid())
    }

    /// Append an event `advance_ms` after the previous one.
    fn emit(&mut self, kind: TelemetryEventKind, advance_ms: i64) {
        self.t_ms += advance_ms;
        let ev = TelemetryEvent {
            event_id: self.event_id(),
            seq: self.seq,
            occurred_at: self.t_ms, // rebased in `finish`
            match_key: Some(self.match_key.clone()),
            round: if self.round > 0 {
                Some(self.round)
            } else {
                None
            },
            kind,
        };
        self.seq += 1;
        self.events.push(ev);
    }

    fn start_round(&mut self, advance_ms: i64) {
        self.round += 1;
        for t in &mut self.teams {
            t.alive.iter_mut().for_each(|a| *a = true);
        }
        let round = self.round;
        self.emit(TelemetryEventKind::RoundStarted { round }, advance_ms);
    }

    fn player(&self, team: usize, idx: usize) -> SteamId {
        self.teams[team].players[idx]
    }

    /// `attacker` (team, index) kills `victim`. Emits `PlayerDowned` first when `down` is set.
    /// Returns true if the victim's team is now eliminated (and emits `TeamEliminated`).
    fn kill(
        &mut self,
        attacker: (usize, usize),
        victim: (usize, usize),
        advance_ms: i64,
        down: bool,
    ) -> bool {
        assert!(self.teams[victim.0].alive[victim.1], "victim already dead");
        assert!(self.teams[attacker.0].alive[attacker.1], "attacker is dead");
        let (name, lo, hi) = WEAPONS[self.rng.pick(WEAPONS.len())];
        let dist = self.rng.range(lo, hi) as f32 + 0.5;
        let headshot = self.rng.chance(25);
        let att = self.player(attacker.0, attacker.1);
        let vic = self.player(victim.0, victim.1);
        let mut advance = advance_ms;
        if down {
            let down_gap = self.rng.range(800, 2500).min(advance_ms.max(1));
            self.emit(
                TelemetryEventKind::PlayerDowned {
                    attacker: Some(att),
                    victim: vic,
                    weapon: Some(name.into()),
                    distance_m: Some(dist),
                    headshot: false,
                },
                advance - down_gap,
            );
            advance = down_gap;
        }
        self.emit(
            TelemetryEventKind::PlayerKilled {
                attacker: Some(att),
                victim: vic,
                weapon: Some(name.into()),
                distance_m: Some(dist),
                headshot,
            },
            advance,
        );
        self.teams[victim.0].alive[victim.1] = false;
        if attacker.0 == victim.0 {
            self.truth.push(GroundTruth::TeamKill {
                attacker: att,
                victim: vic,
            });
        } else {
            *self.kills.entry(att).or_insert(0) += 1;
        }
        if self.teams[victim.0].alive_count() == 0 {
            let key = self.teams[victim.0].key.clone();
            self.emit(TelemetryEventKind::TeamEliminated { team_key: key }, 50);
            true
        } else {
            false
        }
    }

    fn end_round(&mut self, winner: usize, advance_ms: i64) {
        let round = self.round;
        let key = self.teams[winner].key.clone();
        self.scores[winner] += 1;
        self.emit(
            TelemetryEventKind::RoundEnded {
                round,
                winner_team_key: Some(key),
            },
            advance_ms,
        );
    }

    fn end_match(&mut self, winner: usize, reason: &str, advance_ms: i64) {
        let key = self.teams[winner].key.clone();
        self.emit(
            TelemetryEventKind::MatchEnded {
                winner_team_key: Some(key),
                reason: Some(reason.into()),
            },
            advance_ms,
        );
    }

    fn alive_indices(&self, team: usize) -> Vec<usize> {
        self.teams[team]
            .alive
            .iter()
            .enumerate()
            .filter_map(|(i, a)| a.then_some(i))
            .collect()
    }

    /// Random fight until one team is eliminated; `bias` (0..100) = chance team 0 wins a duel.
    fn random_round(&mut self, bias: u64) -> usize {
        self.start_round(5_000);
        loop {
            let a_wins = self.rng.chance(bias);
            let (win, lose) = if a_wins { (0, 1) } else { (1, 0) };
            let wi = self.alive_indices(win);
            let li = self.alive_indices(lose);
            let w = wi[self.rng.pick(wi.len())];
            let l = li[self.rng.pick(li.len())];
            let gap = self.rng.range(3_000, 25_000);
            let down = self.rng.chance(60);
            if self.kill((win, w), (lose, l), gap, down) {
                self.end_round(win, 500);
                return win;
            }
            if self.rng.chance(8) {
                // a short disconnect/reconnect blip: harmless noise a real server produces
                let p = self.player(lose, self.alive_indices(lose)[0]);
                self.emit(TelemetryEventKind::PlayerDisconnected { player: p }, 300);
                self.emit(
                    TelemetryEventKind::PlayerConnected {
                        player: p,
                        display_name: None,
                    },
                    2_000,
                );
            }
        }
    }

    fn finish_kills_truth(&mut self) {
        let kills: Vec<GroundTruth> = self
            .kills
            .iter()
            .map(|(p, c)| GroundTruth::Kills {
                player: *p,
                count: *c,
            })
            .collect();
        // Kills first, scripted facts after.
        let mut t = kills;
        t.append(&mut self.truth);
        self.truth = t;
    }

    /// Rebase times so the final event is 1 s before `now`, and return events + truth.
    fn finish(mut self, now_unix_s: i64) -> (Vec<TelemetryEvent>, Vec<GroundTruth>) {
        self.finish_kills_truth();
        let last = self.events.last().map_or(0, |e| e.occurred_at);
        let shift = now_unix_s * 1000 - 1_000 - last;
        for e in &mut self.events {
            e.occurred_at += shift;
        }
        (self.events, self.truth)
    }
}

fn full_match(cfg: &SimConfig, format: TeamFormat) -> (Vec<TelemetryEvent>, Vec<GroundTruth>) {
    let mut m = MatchBuilder::new(cfg, format, Region::Eu);
    // Best of 3; seed decides who is stronger.
    let bias = 40 + (cfg.seed % 21);
    while m.scores[0] < 2 && m.scores[1] < 2 {
        m.random_round(bias);
    }
    let winner = if m.scores[0] > m.scores[1] { 0 } else { 1 };
    m.end_match(winner, "round_limit", 3_000);
    m.finish(cfg.now_unix_s)
}

/// Scripted 5v5 clutch: alpha a0 survives against 3 and wins the round.
fn clutch(cfg: &SimConfig) -> (Vec<TelemetryEvent>, Vec<GroundTruth>) {
    let mut m = MatchBuilder::new(cfg, TeamFormat::FiveVFive, Region::Na);
    m.start_round(5_000);
    // a0 takes two early, widely spaced kills (not part of the clutch sequence)
    m.kill((0, 0), (1, 0), 12_000, true);
    m.kill((0, 0), (1, 1), 35_000, true);
    // bravo picks off the rest of alpha
    m.kill((1, 2), (0, 1), 20_000, true);
    m.kill((1, 3), (0, 2), 9_000, true);
    m.kill((1, 4), (0, 3), 11_000, true);
    m.kill((1, 2), (0, 4), 8_000, true);
    // a0 (1) vs b2,b3,b4 (3): the clutch
    m.kill((0, 0), (1, 2), 10_000, true);
    m.kill((0, 0), (1, 3), 8_000, true);
    let eliminated = m.kill((0, 0), (1, 4), 9_000, true);
    assert!(eliminated);
    m.end_round(0, 500);
    m.end_match(0, "forfeit", 2_000);
    let a0 = m.player(0, 0);
    m.truth.push(GroundTruth::Clutch {
        player: a0,
        opponents: 3,
        round: 1,
    });
    m.finish(cfg.now_unix_s)
}

fn team_wipe(cfg: &SimConfig) -> (Vec<TelemetryEvent>, Vec<GroundTruth>) {
    let mut m = MatchBuilder::new(cfg, TeamFormat::FiveVFive, Region::Eu);
    m.start_round(5_000);
    // alpha players 0, 1 and 2 share the five kills; nobody on alpha dies
    let killers = [0usize, 0, 1, 1, 2];
    let mut eliminated = false;
    for (victim, killer) in killers.iter().enumerate() {
        eliminated = m.kill((0, *killer), (1, victim), 7_000, true);
    }
    assert!(eliminated);
    m.end_round(0, 500);
    m.end_match(0, "forfeit", 2_000);
    m.truth.push(GroundTruth::TeamWipe {
        team_key: "t-alpha".into(),
        team_size: 5,
        round: 1,
    });
    m.finish(cfg.now_unix_s)
}

fn multi_kill(cfg: &SimConfig) -> (Vec<TelemetryEvent>, Vec<GroundTruth>) {
    let mut m = MatchBuilder::new(cfg, TeamFormat::FiveVFive, Region::Eu);
    m.start_round(5_000);
    m.kill((0, 0), (1, 0), 15_000, false);
    // 4 kills, 2.2 s apart => 3 intervals = 6.6 s
    for v in 1..4 {
        m.kill((0, 0), (1, v), 2_200, false);
    }
    // much later a teammate finishes the round
    m.kill((0, 1), (1, 4), 25_000, false);
    m.end_round(0, 500);
    m.end_match(0, "forfeit", 2_000);
    let a0 = m.player(0, 0);
    m.truth.push(GroundTruth::MultiKill {
        player: a0,
        count: 4,
        within_ms: 6_600 + 1_000,
    });
    m.finish(cfg.now_unix_s)
}

fn team_kill(cfg: &SimConfig) -> (Vec<TelemetryEvent>, Vec<GroundTruth>) {
    let mut m = MatchBuilder::new(cfg, TeamFormat::TwoVTwo, Region::Eu);
    m.start_round(5_000);
    m.kill((0, 0), (1, 0), 5_000, true); // legitimate
    m.kill((0, 0), (0, 1), 15_000, false); // teamkill
    m.kill((1, 1), (0, 0), 15_000, true); // alpha eliminated
    m.end_round(1, 500);
    m.end_match(1, "forfeit", 2_000);
    m.finish(cfg.now_unix_s)
}

fn short_2v2(cfg: &SimConfig) -> (Vec<TelemetryEvent>, Vec<GroundTruth>) {
    let mut m = MatchBuilder::new(cfg, TeamFormat::TwoVTwo, Region::Eu);
    m.start_round(5_000);
    m.kill((0, 0), (1, 0), 10_000, true);
    m.kill((1, 1), (0, 1), 12_000, true);
    m.kill((0, 0), (1, 1), 9_000, true);
    m.end_round(0, 500);
    m.end_match(0, "forfeit", 2_000);
    m.finish(cfg.now_unix_s)
}

// ---------------------------------------------------------------------------- packaging

fn batch(cfg: &SimConfig, events: Vec<TelemetryEvent>) -> TelemetryBatch {
    TelemetryBatch {
        protocol: PROTOCOL_VERSION,
        server_id: cfg.server_id,
        plugin_version: cfg.plugin_version.clone(),
        events,
    }
}

/// Serialize + sign a batch the way a plugin would.
fn package(
    cfg: &SimConfig,
    label: &str,
    b: &TelemetryBatch,
    timestamp_s: i64,
    expect: Expectation,
) -> SignedRequest {
    // INVARIANT: TelemetryBatch always serializes.
    let body = serde_json::to_vec(b).expect("batch serializes");
    let timestamp = timestamp_s.to_string();
    let signature = sign(&cfg.secret, &timestamp, &body);
    SignedRequest {
        label: label.into(),
        server_header: cfg.server_id.to_string(),
        timestamp,
        signature,
        body,
        expect,
        event_count: b.events.len(),
    }
}

fn chunked(cfg: &SimConfig, label: &str, events: &[TelemetryEvent]) -> Vec<SignedRequest> {
    let size = cfg.chunk_size.clamp(1, MAX_BATCH_EVENTS);
    events
        .chunks(size)
        .enumerate()
        .map(|(i, chunk)| {
            package(
                cfg,
                &format!("{label} batch {}", i + 1),
                &batch(cfg, chunk.to_vec()),
                cfg.now_unix_s + i as i64,
                Expectation::Accepted {
                    accepted: chunk.len() as u32,
                    duplicates: 0,
                },
            )
        })
        .collect()
}

/// Generate the full plan for a scenario.
pub fn plan(scenario: Scenario, cfg: &SimConfig) -> Plan {
    let now = cfg.now_unix_s;
    let (requests, truth) = match scenario {
        Scenario::Match1v1 | Scenario::Match2v2 | Scenario::Match5v5 | Scenario::Match8v8 => {
            let format = match scenario {
                Scenario::Match1v1 => TeamFormat::OneVOne,
                Scenario::Match2v2 => TeamFormat::TwoVTwo,
                Scenario::Match5v5 => TeamFormat::FiveVFive,
                _ => TeamFormat::EightVEight,
            };
            let (events, truth) = full_match(cfg, format);
            (chunked(cfg, scenario.name(), &events), truth)
        }
        Scenario::Clutch => {
            let (e, t) = clutch(cfg);
            (chunked(cfg, "clutch", &e), t)
        }
        Scenario::TeamWipe => {
            let (e, t) = team_wipe(cfg);
            (chunked(cfg, "team-wipe", &e), t)
        }
        Scenario::MultiKill => {
            let (e, t) = multi_kill(cfg);
            (chunked(cfg, "multi-kill", &e), t)
        }
        Scenario::TeamKill => {
            let (e, t) = team_kill(cfg);
            (chunked(cfg, "team-kill", &e), t)
        }
        Scenario::Duplicates => {
            let (e, t) = short_2v2(cfg);
            let split = e.len() - 4;
            let first = e[..split].to_vec();
            // second batch repeats the last 3 events of the first and adds the rest
            let second = e[split - 3..].to_vec();
            let reqs = vec![
                package(
                    cfg,
                    "duplicates first",
                    &batch(cfg, first),
                    now,
                    Expectation::Accepted {
                        accepted: split as u32,
                        duplicates: 0,
                    },
                ),
                package(
                    cfg,
                    "duplicates second (3 repeated)",
                    &batch(cfg, second),
                    now + 1,
                    Expectation::Accepted {
                        accepted: 4,
                        duplicates: 3,
                    },
                ),
            ];
            (reqs, t)
        }
        Scenario::OutOfOrder => {
            let (e, t) = short_2v2(cfg);
            let split = e.len() / 2;
            let mut reversed = e[..split].to_vec();
            reversed.reverse();
            let late: Vec<TelemetryEvent> = e[split..].to_vec();
            let mut late_then_old = late.clone();
            // the very first (lowest seq) event arrives again, after higher seqs were accepted
            late_then_old.push(e[0].clone());
            let note = "seq must be strictly increasing; contract does not define whether a \
                        lower unseen seq is rejected or accepted"
                .to_string();
            let reqs = vec![
                package(
                    cfg,
                    "out-of-order: reversed batch",
                    &batch(cfg, reversed),
                    now,
                    Expectation::Unspecified { note: note.clone() },
                ),
                package(
                    cfg,
                    "out-of-order: late batch + low seq",
                    &batch(cfg, late_then_old),
                    now + 1,
                    Expectation::Unspecified { note },
                ),
            ];
            (reqs, t)
        }
        Scenario::ReplayedSeq => {
            let (e, t) = short_2v2(cfg);
            let n = 6.min(e.len());
            let original = e[..n].to_vec();
            let first = package(
                cfg,
                "replayed-seq: original",
                &batch(cfg, original.clone()),
                now,
                Expectation::Accepted {
                    accepted: n as u32,
                    duplicates: 0,
                },
            );
            // identical bytes, identical timestamp+signature: transport-level replay
            let mut byte_replay = first.clone();
            byte_replay.label = "replayed-seq: byte-identical resend".into();
            byte_replay.expect = Expectation::NoneAccepted;
            // fresh signature, new event ids, but the SAME seq numbers
            let mut forged = original;
            for ev in &mut forged {
                ev.event_id = EventId(Uuid::from_u128(ev.event_id.0.as_u128() ^ 0xFFFF));
            }
            let seq_replay = package(
                cfg,
                "replayed-seq: new event ids, old seq",
                &batch(cfg, forged),
                now + 1,
                Expectation::NoneAccepted,
            );
            (vec![first, byte_replay, seq_replay], t)
        }
        Scenario::BadSignature => {
            let (e, t) = short_2v2(cfg);
            let b = batch(cfg, e);
            let good = package(cfg, "good", &b, now, Expectation::Unauthorized);
            let mut tampered = good.clone();
            tampered.label = "bad-signature: body tampered after signing".into();
            tampered.body.extend_from_slice(b" ");
            let mut wrong_secret_cfg = cfg.clone();
            wrong_secret_cfg.secret = b"definitely-not-the-secret".to_vec();
            let wrong = package(
                &wrong_secret_cfg,
                "bad-signature: wrong secret",
                &b,
                now,
                Expectation::Unauthorized,
            );
            let mut malformed = good;
            malformed.label = "bad-signature: malformed header".into();
            malformed.signature = "v2=deadbeef".into();
            (vec![tampered, wrong, malformed], t)
        }
        Scenario::SkewedTimestamp => {
            let (e, t) = short_2v2(cfg);
            let b = batch(cfg, e);
            let skew = MAX_SIGNATURE_SKEW_SECS;
            let reqs = vec![
                package(
                    cfg,
                    "skew: +400 s (rejected)",
                    &b,
                    now + skew + 100,
                    Expectation::Unauthorized,
                ),
                package(
                    cfg,
                    "skew: -400 s (rejected)",
                    &b,
                    now - skew - 100,
                    Expectation::Unauthorized,
                ),
                package(
                    cfg,
                    "skew: +290 s (inside window, accepted)",
                    &b,
                    now + skew - 10,
                    Expectation::Accepted {
                        accepted: b.events.len() as u32,
                        duplicates: 0,
                    },
                ),
            ];
            (reqs, t)
        }
        Scenario::OversizeBatch => {
            let (e, t) = short_2v2(cfg);
            let mut events = Vec::with_capacity(MAX_BATCH_EVENTS + 1);
            let mut seq = cfg.first_seq.max(1);
            while events.len() <= MAX_BATCH_EVENTS {
                for ev in &e {
                    if events.len() > MAX_BATCH_EVENTS {
                        break;
                    }
                    let mut c = ev.clone();
                    c.seq = seq;
                    c.event_id = EventId(Uuid::from_u128(
                        0x0192_0000_0000_7000_8000_0000_0000_0000 | u128::from(seq),
                    ));
                    seq += 1;
                    events.push(c);
                }
            }
            (
                vec![package(
                    cfg,
                    "oversize: 501 events",
                    &batch(cfg, events),
                    now,
                    Expectation::Rejected,
                )],
                t,
            )
        }
        Scenario::ServerMismatch => {
            let (e, t) = short_2v2(cfg);
            let mut r = package(
                cfg,
                "server-mismatch: header names another server",
                &batch(cfg, e),
                now,
                Expectation::Rejected,
            );
            r.server_header = Uuid::from_u128(0xdead_beef).to_string();
            (vec![r], t)
        }
    };
    Plan {
        scenario,
        requests,
        truth,
    }
}
