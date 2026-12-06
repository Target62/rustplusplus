//! Seeded random match generator with ground-truth labels.
//!
//! The generator plays a round-based team match as a simple stochastic process (engagements
//! that down or kill, finishes by the downer or a teammate, bleed-outs, revives, teamkills,
//! suicides, disconnects/reconnects) and, *from the game facts it decides*, derives the
//! highlight labels the documented semantics call for (crate docs / AGENT-04 report). The
//! engine only sees the telemetry — delivered in batches, jittered out of order, with
//! duplicates, warm-up kills outside the match, and events about non-roster players.

use super::{Rng, Script, Shot};
use crate::config::{EngineConfig, FinisherCredit};
use csl_contracts::highlight::HighlightKind;
use csl_contracts::ids::{EventId, ServerId, SteamId};
use csl_contracts::telemetry::{TeamFormat, TelemetryEvent, TelemetryEventKind};

/// Delivery and game-noise parameters.
#[derive(Debug, Clone, PartialEq)]
pub struct Noise {
    /// Probability that an event is delivered twice.
    pub duplicate_rate: f64,
    /// Plugin batching interval.
    pub batch_interval_ms: i64,
    /// Random delay before an event enters a batch (creates out-of-order delivery).
    pub jitter_ms: i64,
    pub base_latency_ms: i64,
    /// Per-action probabilities of noise actions.
    pub teamkill_rate: f64,
    pub suicide_rate: f64,
    pub disconnect_rate: f64,
    pub outsider_rate: f64,
    /// Kill events emitted before `MatchStarted` (no match key).
    pub warmup_events: u32,
}

impl Default for Noise {
    fn default() -> Self {
        Self {
            duplicate_rate: 0.05,
            batch_interval_ms: 1_000,
            jitter_ms: 700,
            base_latency_ms: 150,
            teamkill_rate: 0.02,
            suicide_rate: 0.015,
            disconnect_rate: 0.015,
            outsider_rate: 0.01,
            warmup_events: 3,
        }
    }
}

impl Noise {
    /// In-order, duplicate-free delivery and no noise actions.
    pub fn none() -> Self {
        Self {
            duplicate_rate: 0.0,
            batch_interval_ms: 1,
            jitter_ms: 0,
            base_latency_ms: 100,
            teamkill_rate: 0.0,
            suicide_rate: 0.0,
            disconnect_rate: 0.0,
            outsider_rate: 0.0,
            warmup_events: 0,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct GenConfig {
    pub format: TeamFormat,
    pub rounds_to_win: u32,
    /// Probability an engagement downs instead of kills.
    pub down_rate: f64,
    /// Probability a down is revived when a teammate is standing.
    pub revive_rate: f64,
    pub headshot_rate: f64,
    pub noise: Noise,
    pub start_ms: i64,
}

impl GenConfig {
    pub fn new(format: TeamFormat) -> Self {
        Self {
            format,
            rounds_to_win: match format {
                TeamFormat::OneVOne => 5,
                TeamFormat::TwoVTwo => 4,
                _ => 3,
            },
            down_rate: 0.35,
            revive_rate: 0.25,
            headshot_rate: 0.25,
            noise: Noise::default(),
            start_ms: 1_800_000_000_000,
        }
    }
}

/// Ground-truth label: `player` deserves `kind` at `at_ms`; a detection matches when its
/// window overlaps `span`.
#[derive(Debug, Clone, PartialEq)]
pub struct Label {
    pub player: SteamId,
    pub kind: HighlightKind,
    pub at_ms: i64,
    pub span: (i64, i64),
}

#[derive(Debug, Clone)]
pub struct SimMatch {
    pub server_id: ServerId,
    pub match_key: String,
    /// Clean events in occurrence order.
    pub events: Vec<TelemetryEvent>,
    /// Noisy delivery order with `received_at`.
    pub deliveries: Vec<(TelemetryEvent, i64)>,
    pub labels: Vec<Label>,
    /// `(attacker, event)` of every teamkill.
    pub teamkills: Vec<(SteamId, EventId)>,
}

#[derive(Debug, Clone, PartialEq)]
enum L {
    Standing,
    Downed { by: usize, at: i64, shot: Shot },
    Dead,
}

#[derive(Debug, Clone)]
struct GP {
    id: SteamId,
    team: usize,
    life: L,
    connected: bool,
    participant: bool,
    streak: u32,
    clutch: Option<(i64, u32)>,
    skill: f64,
}

#[derive(Debug, Clone)]
struct Credit {
    player: usize,
    round: u32,
    anchor: i64,
    decisive: bool,
    shot: Shot,
}

struct Gen<'a> {
    rng: Rng,
    cfg: &'a GenConfig,
    ecfg: &'a EngineConfig,
    s: Script,
    players: Vec<GP>,
    team_keys: Vec<String>,
    round: u32,
    round_start: i64,
    /// Per team: credited (player, anchor) per death in the current round.
    deaths: Vec<Vec<Vec<(usize, i64)>>>,
    wiped: Vec<bool>,
    credits: Vec<Credit>,
    labels: Vec<Label>,
    teamkills: Vec<(SteamId, EventId)>,
}

/// Modelled wounded-state duration before bleeding out.
const BLEED_OUT_MS: i64 = 60_000;

const WEAPONS: &[(&str, f32)] = &[
    ("rifle.ak", 70.0),
    ("rifle.lr300", 60.0),
    ("rifle.bolt", 150.0),
    ("rifle.semiauto", 70.0),
    ("smg.mp5", 35.0),
    ("pistol.python", 25.0),
    ("shotgun.pump", 12.0),
    ("bow.hunting", 30.0),
];

/// Generates one match. `seed` fully determines the result.
pub fn generate(seed: u64, cfg: &GenConfig, ecfg: &EngineConfig) -> SimMatch {
    let size = cfg.format.team_size().unwrap_or(3) as usize;
    let mut rng = Rng::new(seed);
    let mut players = Vec::new();
    for team in 0..2 {
        for i in 0..size {
            players.push(GP {
                id: SteamId(
                    76_561_198_000_000_000 + seed % 1_000_000 * 100 + (team * 20 + i) as u64,
                ),
                team,
                life: L::Standing,
                connected: true,
                participant: true,
                streak: 0,
                clutch: None,
                skill: 0.5 + rng.f64(),
            });
        }
    }
    let mut g = Gen {
        rng,
        cfg,
        ecfg,
        s: Script::new(seed, cfg.start_ms),
        players,
        team_keys: vec!["alpha".to_owned(), "bravo".to_owned()],
        round: 0,
        round_start: cfg.start_ms,
        deaths: vec![Vec::new(), Vec::new()],
        wiped: vec![false, false],
        credits: Vec::new(),
        labels: Vec::new(),
        teamkills: Vec::new(),
    };
    let match_key = format!("m-{seed}");
    g.play(&match_key);
    let server_id = super::server(u128::from(seed % 7));
    let deliveries = g.deliver();
    SimMatch {
        server_id,
        match_key,
        events: g.s.events.clone(),
        deliveries,
        labels: g.labels,
        teamkills: g.teamkills,
    }
}

impl Gen<'_> {
    fn sid(&self, i: usize) -> u64 {
        self.players[i].id.0
    }

    fn live(&self, team: usize) -> usize {
        self.players
            .iter()
            .filter(|p| p.team == team && p.participant && p.connected && p.life != L::Dead)
            .count()
    }

    fn participants(&self, team: usize) -> usize {
        self.players
            .iter()
            .filter(|p| p.team == team && p.participant)
            .count()
    }

    fn standing(&self, team: usize) -> Vec<usize> {
        (0..self.players.len())
            .filter(|&i| {
                let p = &self.players[i];
                p.team == team && p.participant && p.connected && p.life == L::Standing
            })
            .collect()
    }

    fn random_shot(&mut self) -> Shot {
        if self.rng.chance(0.05) {
            return Shot::default();
        }
        let (w, typical) = *self.rng.pick(WEAPONS).unwrap_or(&WEAPONS[0]);
        let mut d = typical * (0.2 + 0.9 * self.rng.f64() as f32);
        if self.rng.chance(0.08) {
            d = typical * (1.5 + 2.5 * self.rng.f64() as f32);
        }
        let mut s = Shot::weapon(w, (d * 10.0).round() / 10.0);
        s.headshot = self.rng.chance(self.cfg.headshot_rate);
        s
    }

    fn play(&mut self, key: &str) {
        let n = &self.cfg.noise;
        // Warm-up kills before the match exists (no match key): must be ignored.
        for _ in 0..n.warmup_events {
            self.s.wait(2_000);
            let a = self.sid(0);
            let v = self.sid(self.players.len() - 1);
            self.s
                .push_with_key(kill_kind(Some(a), v, &Shot::default()), None);
        }
        self.s.wait(1_000);
        let teams: Vec<(String, Vec<u64>)> = (0..2)
            .map(|t| {
                (
                    self.team_keys[t].clone(),
                    self.players
                        .iter()
                        .filter(|p| p.team == t)
                        .map(|p| p.id.0)
                        .collect(),
                )
            })
            .collect();
        let refs: Vec<(&str, &[u64])> = teams
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_slice()))
            .collect();
        self.s.match_started(key, self.cfg.format, &refs);
        let mut wins = [0u32; 2];
        let mut final_round_start = self.s.now;
        while wins[0] < self.cfg.rounds_to_win && wins[1] < self.cfg.rounds_to_win {
            let w = self.play_round();
            wins[w] += 1;
            final_round_start = self.round_start;
        }
        let winner = if wins[0] >= self.cfg.rounds_to_win {
            0
        } else {
            1
        };
        self.s.wait(1_500);
        let end = self.s.now;
        let wk = self.team_keys[winner].clone();
        self.s.match_ended(Some(&wk));
        for p in 0..self.players.len() {
            if self.players[p].team == winner {
                self.labels.push(Label {
                    player: self.players[p].id,
                    kind: HighlightKind::MatchWin,
                    at_ms: end,
                    span: (final_round_start, end),
                });
            }
            self.players[p].streak = 0;
        }
        // A late kill for the ended match: must be ignored.
        self.s.wait(3_000);
        let (a, v) = (self.sid(0), self.sid(self.players.len() - 1));
        self.s.kill(Some(a), v);
        self.build_kill_labels();
    }

    fn play_round(&mut self) -> usize {
        self.round += 1;
        self.s.wait(self.rng.range(5_000, 15_000));
        for i in 0..self.players.len() {
            if !self.players[i].connected && self.rng.chance(0.7) {
                self.players[i].connected = true;
                let id = self.sid(i);
                self.s.connect(id);
            }
        }
        self.round_start = self.s.now;
        self.s.round_started(self.round);
        for p in &mut self.players {
            p.life = L::Standing;
            p.participant = p.connected;
            p.clutch = None;
        }
        self.deaths = vec![Vec::new(), Vec::new()];
        self.wiped = vec![false, false];
        self.reeval_clutch();

        let mut last_action = self.s.now;
        let loser = loop {
            if let Some(l) = (0..2).find(|&t| self.live(t) == 0) {
                break l;
            }
            let gap = if self.s.now - last_action < 12_000 && self.rng.chance(0.75) {
                self.rng.range(400, 6_000)
            } else {
                self.rng.range(12_000, 35_000)
            };
            self.s.wait(gap);
            last_action = self.s.now;
            self.step();
        };
        let winner = 1 - loser;
        self.s.wait(100);
        let lk = self.team_keys[loser].clone();
        self.s.team_eliminated(&lk);
        self.wipe(loser);
        self.reeval_clutch();
        let wk = self.team_keys[winner].clone();
        self.s.round_ended(self.round, Some(&wk));
        let t = self.s.now;
        // Winners still downed get up (their downers' credits are retracted).
        for p in &mut self.players {
            if matches!(p.life, L::Downed { .. }) {
                p.life = L::Standing;
            }
        }
        for i in 0..self.players.len() {
            if self.players[i].team == winner {
                if let Some((_, opp)) = self.players[i].clutch.take() {
                    self.clutch_label(i, opp, t);
                }
                self.labels.push(Label {
                    player: self.players[i].id,
                    kind: HighlightKind::RoundWin,
                    at_ms: t,
                    span: (self.round_start, t),
                });
            }
        }
        for p in &mut self.players {
            p.clutch = None;
        }
        winner
    }

    fn step(&mut self) {
        let downed: Vec<usize> = (0..self.players.len())
            .filter(|&i| matches!(self.players[i].life, L::Downed { .. }))
            .collect();
        // Wounded players bleed out after ~60 s in Rust.
        let now = self.s.now;
        if let Some(&v) = downed.iter().find(
            |&&i| matches!(self.players[i].life, L::Downed { at, .. } if now - at >= BLEED_OUT_MS),
        ) {
            self.kill(None, v, Shot::default());
            return;
        }
        let st = [self.standing(0), self.standing(1)];
        let can_engage = !st[0].is_empty() && !st[1].is_empty();
        if !downed.is_empty() && (!can_engage || self.rng.chance(0.45)) {
            let v = *self.rng.pick(&downed).unwrap_or(&downed[0]);
            self.resolve_down(v);
            return;
        }
        if !can_engage {
            return;
        }
        let n = self.cfg.noise.clone();
        let x = self.rng.f64();
        let mut acc = n.teamkill_rate;
        if x < acc {
            return self.teamkill();
        }
        acc += n.suicide_rate;
        if x < acc {
            let t = self.rng.range(0, 1) as usize;
            let v = *self.rng.pick(&st[t]).unwrap_or(&st[t][0]);
            let attacker = self.rng.chance(0.5).then_some(v);
            self.kill(attacker, v, Shot::default());
            return;
        }
        acc += n.disconnect_rate;
        if x < acc {
            let t = self.rng.range(0, 1) as usize;
            let v = *self.rng.pick(&st[t]).unwrap_or(&st[t][0]);
            self.players[v].connected = false;
            self.players[v].clutch = None;
            let id = self.sid(v);
            self.s.disconnect(id);
            self.reeval_clutch();
            return;
        }
        acc += n.outsider_rate;
        if x < acc {
            let a = st[0][0];
            let id = self.sid(a);
            // A valid individual SteamID64 that is never on a roster (ADR-0011: snapshots and
            // batches round-trip through serde, which rejects non-individual ids).
            self.s
                .kill(Some(id), 76_561_199_900_000_000 + self.round as u64);
            return;
        }
        // Reconnect a participant that dropped earlier this round.
        let dropped: Vec<usize> = (0..self.players.len())
            .filter(|&i| {
                let p = &self.players[i];
                p.participant && !p.connected && p.life != L::Dead
            })
            .collect();
        if !dropped.is_empty() && self.rng.chance(0.15) {
            let v = dropped[0];
            self.players[v].connected = true;
            let id = self.sid(v);
            self.s.connect(id);
            self.reeval_clutch();
            return;
        }
        self.engage(&st);
    }

    fn engage(&mut self, st: &[Vec<usize>; 2]) {
        let w0: f64 = st[0].iter().map(|&i| self.players[i].skill).sum();
        let w1: f64 = st[1].iter().map(|&i| self.players[i].skill).sum();
        let at = usize::from(self.rng.f64() * (w0 + w1) >= w0);
        let mut r = self.rng.f64() * if at == 0 { w0 } else { w1 };
        let mut attacker = st[at][0];
        for &i in &st[at] {
            r -= self.players[i].skill;
            attacker = i;
            if r <= 0.0 {
                break;
            }
        }
        let victim = *self.rng.pick(&st[1 - at]).unwrap_or(&st[1 - at][0]);
        let shot = self.random_shot();
        if self.rng.chance(self.cfg.down_rate) {
            let (a, v) = (self.sid(attacker), self.sid(victim));
            self.s.down_with(Some(a), v, shot.clone());
            self.players[victim].life = L::Downed {
                by: attacker,
                at: self.s.now,
                shot,
            };
            self.reeval_clutch();
        } else {
            self.kill(Some(attacker), victim, shot);
        }
    }

    fn resolve_down(&mut self, v: usize) {
        let L::Downed { by, .. } = self.players[v].life.clone() else {
            return;
        };
        let team = self.players[v].team;
        let mates: Vec<usize> = self.standing(team);
        let downer_up = self.players[by].life == L::Standing && self.players[by].connected;
        let dmates: Vec<usize> = self
            .standing(self.players[by].team)
            .into_iter()
            .filter(|&i| i != by)
            .collect();
        if !mates.is_empty() && self.rng.chance(self.cfg.revive_rate) {
            let r = *self.rng.pick(&mates).unwrap_or(&mates[0]);
            let (pid, rid) = (self.sid(v), self.sid(r));
            self.s.revive(pid, Some(rid));
            self.players[v].life = L::Standing;
            self.reeval_clutch();
        } else if downer_up && self.rng.chance(0.65) {
            let shot = self.random_shot();
            self.kill(Some(by), v, shot);
        } else if !dmates.is_empty() && self.rng.chance(0.6) {
            let f = *self.rng.pick(&dmates).unwrap_or(&dmates[0]);
            let shot = self.random_shot();
            self.kill(Some(f), v, shot);
        } else {
            self.kill(None, v, Shot::default());
        }
    }

    fn teamkill(&mut self) {
        let t = self.rng.range(0, 1) as usize;
        let st = self.standing(t);
        let victims: Vec<usize> = (0..self.players.len())
            .filter(|&i| {
                let p = &self.players[i];
                p.team == t && p.participant && p.connected && p.life != L::Dead
            })
            .collect();
        let Some(&a) = self.rng.pick(&st) else { return };
        let others: Vec<usize> = victims.into_iter().filter(|&i| i != a).collect();
        let Some(&v) = self.rng.pick(&others) else {
            return;
        };
        let shot = self.random_shot();
        let id = self.s.next_event_id();
        self.teamkills.push((self.players[a].id, id));
        self.kill(Some(a), v, shot);
    }

    /// Emits a kill and applies the documented credit rules.
    fn kill(&mut self, attacker: Option<usize>, v: usize, shot: Shot) {
        let a_id = attacker.map(|a| self.sid(a));
        let vid = self.sid(v);
        self.s.kill_with(a_id, vid, shot.clone());
        let t = self.s.now;
        let vteam = self.players[v].team;
        let mut credited: Vec<(usize, i64)> = Vec::new();
        let down = match &self.players[v].life {
            L::Downed { by, at, shot } => Some((*by, *at, shot.clone())),
            _ => None,
        };
        if let Some((d, at, dshot)) = &down {
            self.credit(*d, *at, true, dshot.clone());
            credited.push((*d, *at));
        }
        if let Some(a) = attacker.filter(|&a| a != v && self.players[a].team != vteam) {
            match &down {
                None => {
                    self.credit(a, t, true, shot);
                    credited.push((a, t));
                }
                Some((d, _, _)) if *d == a => {}
                Some(_) => {
                    if self.ecfg.detection.finisher_credit == FinisherCredit::Both {
                        self.credit(a, t, false, Shot::default());
                        credited.push((a, t));
                    }
                }
            }
        }
        for &(c, anchor) in &credited {
            self.players[c].streak += 1;
            let s = self.players[c].streak;
            if self.ecfg.detection.streak_thresholds.contains(&s) {
                self.labels.push(Label {
                    player: self.players[c].id,
                    kind: HighlightKind::KillStreak { count: s },
                    at_ms: anchor,
                    span: (anchor, anchor),
                });
            }
        }
        let p = &mut self.players[v];
        p.life = L::Dead;
        p.streak = 0;
        p.clutch = None;
        self.deaths[vteam].push(credited.clone());
        if self.participants(vteam) > 0 && self.live(vteam) == 0 {
            self.wipe(vteam);
        }
        self.reeval_clutch();
    }

    fn credit(&mut self, player: usize, anchor: i64, decisive: bool, shot: Shot) {
        self.credits.push(Credit {
            player,
            round: self.round,
            anchor,
            decisive,
            shot,
        });
    }

    fn wipe(&mut self, team: usize) {
        if self.wiped[team] {
            return;
        }
        self.wiped[team] = true;
        let t = self.s.now;
        let size = self.participants(team) as u32;
        if size >= self.ecfg.detection.min_team_wipe_size {
            let mut latest: Vec<Option<i64>> = vec![None; self.players.len()];
            for cs in &self.deaths[team] {
                for &(c, at) in cs {
                    latest[c] = Some(latest[c].map_or(at, |l: i64| l.max(at)));
                }
            }
            for (p, l) in latest.iter().enumerate() {
                let Some(l) = l else { continue };
                if t - l > self.ecfg.detection.team_wipe_window_ms {
                    continue;
                }
                self.labels.push(Label {
                    player: self.players[p].id,
                    kind: HighlightKind::TeamWipe { team_size: size },
                    at_ms: *l,
                    span: (*l, *l),
                });
            }
        }
        for i in 0..self.players.len() {
            let my = self.players[i].team;
            if self.players[i].clutch.is_some() && self.live(1 - my) == 0 {
                let (_, opp) = self.players[i].clutch.take().unwrap_or((t, 0));
                self.clutch_label(i, opp, t);
            }
        }
    }

    fn clutch_label(&mut self, p: usize, opponents: u32, t: i64) {
        self.labels.push(Label {
            player: self.players[p].id,
            kind: HighlightKind::Clutch { opponents },
            at_ms: t,
            span: (t, t),
        });
    }

    fn reeval_clutch(&mut self) {
        if self.cfg.format == TeamFormat::OneVOne {
            return;
        }
        let t = self.s.now;
        let st = [self.standing(0), self.standing(1)];
        for team in 0..2 {
            let alone = (st[team].len() == 1).then(|| st[team][0]);
            for i in 0..self.players.len() {
                if self.players[i].team == team
                    && self.players[i].clutch.is_some()
                    && alone != Some(i)
                {
                    self.players[i].clutch = None;
                }
            }
            if let Some(p) = alone {
                let opp = st[1 - team].len() as u32;
                match &mut self.players[p].clutch {
                    None if opp >= self.ecfg.detection.min_clutch_opponents => {
                        self.players[p].clutch = Some((t, opp));
                    }
                    Some(c) => c.1 = c.1.max(opp),
                    None => {}
                }
            }
        }
    }

    /// Kill / MultiKill / Headshot / LongShot labels from the credited eliminations.
    fn build_kill_labels(&mut self) {
        let mk = self.ecfg.detection.multikill_window_ms;
        for p in 0..self.players.len() {
            let mut cs: Vec<&Credit> = self.credits.iter().filter(|c| c.player == p).collect();
            cs.sort_by_key(|c| (c.round, c.anchor));
            let id = self.players[p].id;
            let mut i = 0;
            while i < cs.len() {
                let mut j = i + 1;
                while j < cs.len()
                    && cs[j].round == cs[i].round
                    && cs[j].anchor - cs[j - 1].anchor <= mk
                {
                    j += 1;
                }
                let n = (j - i) as u32;
                let at = cs[j - 1].anchor;
                self.labels.push(Label {
                    player: id,
                    kind: if n > 1 {
                        HighlightKind::MultiKill { count: n }
                    } else {
                        HighlightKind::Kill
                    },
                    at_ms: at,
                    span: (at, at),
                });
                i = j;
            }
            for c in cs.iter().filter(|c| c.decisive) {
                if c.shot.headshot {
                    self.labels.push(Label {
                        player: id,
                        kind: HighlightKind::Headshot,
                        at_ms: c.anchor,
                        span: (c.anchor, c.anchor),
                    });
                }
                if let Some(d) = c.shot.distance_m {
                    let thr = self
                        .ecfg
                        .detection
                        .longshot_threshold(c.shot.weapon.as_deref());
                    if d >= thr {
                        self.labels.push(Label {
                            player: id,
                            kind: HighlightKind::LongShot { distance_m: d },
                            at_ms: c.anchor,
                            span: (c.anchor, c.anchor),
                        });
                    }
                }
            }
        }
    }

    /// Batches, jitters and duplicates the clean stream.
    fn deliver(&mut self) -> Vec<(TelemetryEvent, i64)> {
        let n = self.cfg.noise.clone();
        let mut d: Vec<(i64, u64, TelemetryEvent)> = Vec::with_capacity(self.s.events.len() * 2);
        for e in &self.s.events {
            let pre = e.occurred_at + self.rng.range(0, n.jitter_ms);
            let b = n.batch_interval_ms.max(1);
            let send = (pre + b - 1).div_euclid(b) * b;
            let rx = send + n.base_latency_ms + self.rng.range(0, 100);
            d.push((rx, self.rng.next_u64(), e.clone()));
            if self.rng.chance(n.duplicate_rate) {
                d.push((
                    rx + self.rng.range(0, 1_500),
                    self.rng.next_u64(),
                    e.clone(),
                ));
            }
        }
        d.sort_by_key(|(rx, tie, _)| (*rx, *tie));
        d.into_iter().map(|(rx, _, e)| (e, rx)).collect()
    }
}

fn kill_kind(a: Option<u64>, v: u64, shot: &Shot) -> TelemetryEventKind {
    TelemetryEventKind::PlayerKilled {
        attacker: a.map(SteamId),
        victim: SteamId(v),
        weapon: shot.weapon.clone(),
        distance_m: shot.distance_m,
        headshot: shot.headshot,
    }
}
