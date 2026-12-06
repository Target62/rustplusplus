//! QA highlight oracle: derives the highlight labels a correct engine must produce from a
//! telemetry event stream, and scores engine output (precision / recall per kind).
//!
//! This is an **independent** reading of the documented detection semantics
//! (`csl_highlights::config::DetectionConfig` docs and AGENT-04's report), written by QA without
//! reusing engine code, so that an end-to-end run cross-validates the engine against the QA
//! simulator. Where the semantics leave room (thresholds hit within 300 ms, a
//! downed-but-not-dead opponent when a clutch starts), the label is marked
//! *ambiguous* and excluded from both precision and recall; the number of such labels is
//! reported so a run cannot silently become vacuous.
//!
//! Modelled rules (default engine configuration):
//! * **Elimination credit** goes to the player who downed the victim (finisher credit
//!   `Downer`), else to the killer; same-team kills (teamkills) and suicides credit nobody.
//!   The elimination's *anchor* time is the down time if there was a down, else the kill time.
//! * **MultiKill{n}**: a maximal chain of n >= 2 credited eliminations of one player in one round
//!   whose consecutive anchors are at most `multikill_window_ms` (10 s) apart.
//! * **Clutch{k}**: when a team is first reduced to one standing player while k >= 2 opponents
//!   stand, and that team then wins the round.
//! * **TeamWipe{size}**: a `TeamEliminated` of a team with >= 2 players credits every opposing
//!   player whose latest credited elimination of that team (anchor) is at most 30 s before it.
//! * **RoundWin**: only on winning players who still have an open highlight in that round;
//!   recall is required for the player who made the round's final elimination.
//! * **MatchWin**: every player of the match winner (attached or stand-alone).
//!
//! Matching: a detection is (match, player, kind) plus *every round it covers* — its own
//! `round` and the rounds of its `event_ids` — because the engine merges overlapping
//! highlights of one player into a single clip that can span a round boundary.

use csl_contracts::highlight::{Highlight, HighlightKind};
use csl_contracts::ids::{EventId, SteamId};
use csl_contracts::telemetry::{TelemetryEvent, TelemetryEventKind};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;

/// Default `DetectionConfig::multikill_window_ms`.
pub const MULTIKILL_WINDOW_MS: i64 = 10_000;
/// Default `DetectionConfig::team_wipe_window_ms`.
pub const TEAM_WIPE_WINDOW_MS: i64 = 30_000;
/// Default `DetectionConfig::min_clutch_opponents`.
pub const MIN_CLUTCH_OPPONENTS: u32 = 2;
/// Default `DetectionConfig::min_team_wipe_size`.
pub const MIN_TEAM_WIPE_SIZE: u32 = 2;
/// Labels whose deciding gap is this close to a threshold are ambiguous.
const THRESHOLD_TOLERANCE_MS: i64 = 300;

/// The kinds the oracle evaluates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Kind {
    MultiKill(u32),
    Clutch(u32),
    TeamWipe(u32),
    RoundWin,
    MatchWin,
}

impl Kind {
    pub fn family(self) -> &'static str {
        match self {
            Kind::MultiKill(_) => "multi_kill",
            Kind::Clutch(_) => "clutch",
            Kind::TeamWipe(_) => "team_wipe",
            Kind::RoundWin => "round_win",
            Kind::MatchWin => "match_win",
        }
    }

    /// The evaluated kind of an engine `HighlightKind`, if any.
    pub fn of(k: &HighlightKind) -> Option<Kind> {
        Some(match k {
            HighlightKind::MultiKill { count } => Kind::MultiKill(*count),
            HighlightKind::Clutch { opponents } => Kind::Clutch(*opponents),
            HighlightKind::TeamWipe { team_size } => Kind::TeamWipe(*team_size),
            HighlightKind::RoundWin => Kind::RoundWin,
            HighlightKind::MatchWin => Kind::MatchWin,
            _ => return None,
        })
    }
}

pub const FAMILIES: [&str; 5] = [
    "multi_kill",
    "clutch",
    "team_wipe",
    "round_win",
    "match_win",
];

/// One fact the oracle derived.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Label {
    /// Plugin match key (labels and detections are matched per match).
    pub match_key: String,
    pub player: SteamId,
    pub round: Option<u32>,
    pub kind: Kind,
    /// Excluded from precision and recall (semantics leave room).
    pub ambiguous: bool,
    /// Counted for recall. `false`: a detection matching it is correct, but its absence is fine.
    pub required: bool,
}

/// A detection as produced by the engine, flattened to one evaluated kind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Detection {
    pub match_key: String,
    pub player: SteamId,
    /// Rounds the highlight shows: its `round` plus the rounds of its events (adjacent moments
    /// of consecutive rounds may be merged into one clip).
    pub rounds: BTreeSet<Option<u32>>,
    pub kind: Kind,
}

/// Oracle output for one match.
#[derive(Debug, Clone, Default)]
pub struct MatchLabels {
    pub match_key: String,
    pub labels: Vec<Label>,
    /// Event ids of teamkills: no highlight of the attacker may reference them.
    pub teamkills: Vec<(SteamId, EventId)>,
    /// Players on the roster, by team key.
    pub teams: BTreeMap<String, Vec<SteamId>>,
}

#[derive(Debug, Clone, Copy)]
struct Elim {
    player: SteamId,
    anchor: i64,
    victim_team: usize,
}

#[derive(Debug, Default)]
struct RoundState {
    number: Option<u32>,
    standing: Vec<BTreeSet<SteamId>>,
    /// Downed, not yet dead: victim -> (downer, down time, victim team).
    downed_by: HashMap<SteamId, (SteamId, i64, usize)>,
    elims: Vec<Elim>,
    /// team index -> (player, opponents, ambiguous)
    clutch: HashMap<usize, (SteamId, u32, bool)>,
    wipe_labels: Vec<Label>,
}

/// Derive labels for one match from its events (any order; sorted by `seq` here).
pub fn label_match(events: &[TelemetryEvent]) -> MatchLabels {
    let mut evs: Vec<&TelemetryEvent> = events.iter().collect();
    evs.sort_by_key(|e| e.seq);
    let mut out = MatchLabels::default();
    let mut teams: Vec<(String, Vec<SteamId>)> = Vec::new();
    let team_of = |teams: &[(String, Vec<SteamId>)], p: SteamId| -> Option<usize> {
        teams.iter().position(|(_, ps)| ps.contains(&p))
    };
    let mut round = RoundState::default();
    let mut last_round: Option<u32> = None;

    for e in evs {
        if out.match_key.is_empty()
            && let Some(k) = &e.match_key
        {
            out.match_key.clone_from(k);
        }
        match &e.kind {
            TelemetryEventKind::MatchStarted { teams: roster, .. } => {
                teams = roster
                    .iter()
                    .map(|t| (t.team_key.clone(), t.players.clone()))
                    .collect();
                out.teams = teams.iter().cloned().collect();
            }
            TelemetryEventKind::RoundStarted { round: n } => {
                round = RoundState {
                    number: Some(*n),
                    standing: teams
                        .iter()
                        .map(|(_, ps)| ps.iter().copied().collect())
                        .collect(),
                    ..RoundState::default()
                };
            }
            TelemetryEventKind::PlayerDowned {
                attacker, victim, ..
            } => {
                let vt = team_of(&teams, *victim);
                if let Some(t) = vt
                    && let Some(s) = round.standing.get_mut(t)
                {
                    s.remove(victim);
                }
                if let (Some(a), Some(t)) = (attacker, vt) {
                    round.downed_by.insert(*victim, (*a, e.occurred_at, t));
                }
                check_clutch(&mut round);
            }
            TelemetryEventKind::PlayerKilled {
                attacker, victim, ..
            } => {
                let vt = team_of(&teams, *victim);
                if let Some(t) = vt
                    && let Some(s) = round.standing.get_mut(t)
                {
                    s.remove(victim);
                }
                let (credited, anchor) = match round.downed_by.remove(victim) {
                    Some((d, t, _)) => (Some(d), t),
                    None => (*attacker, e.occurred_at),
                };
                if let (Some(c), Some(vt)) = (credited, vt) {
                    let ct = team_of(&teams, c);
                    if c == *victim {
                        // suicide: no credit
                    } else if ct == Some(vt) {
                        out.teamkills.push((c, e.event_id));
                    } else if ct.is_some() {
                        round.elims.push(Elim {
                            player: c,
                            anchor,
                            victim_team: vt,
                        });
                    }
                }
                check_clutch(&mut round);
            }
            TelemetryEventKind::TeamEliminated { team_key } => {
                let Some(t) = teams.iter().position(|(k, _)| k == team_key) else {
                    continue;
                };
                let size = u32::try_from(teams[t].1.len()).unwrap_or(0);
                if size < MIN_TEAM_WIPE_SIZE {
                    continue;
                }
                let mut latest: BTreeMap<SteamId, i64> = BTreeMap::new();
                for el in round.elims.iter().filter(|el| el.victim_team == t) {
                    let v = latest.entry(el.player).or_insert(i64::MIN);
                    *v = (*v).max(el.anchor);
                }
                for (p, at) in latest {
                    let gap = e.occurred_at - at;
                    let near = (gap - TEAM_WIPE_WINDOW_MS).abs() <= THRESHOLD_TOLERANCE_MS;
                    if gap <= TEAM_WIPE_WINDOW_MS || near {
                        round.wipe_labels.push(Label {
                            match_key: out.match_key.clone(),
                            player: p,
                            round: round.number,
                            kind: Kind::TeamWipe(size),
                            ambiguous: near,
                            required: true,
                        });
                    }
                }
            }
            TelemetryEventKind::RoundEnded {
                round: n,
                winner_team_key,
            } => {
                let winner = winner_team_key
                    .as_ref()
                    .and_then(|w| teams.iter().position(|(k, _)| k == w));
                finish_round(&mut out, &mut round, winner, &teams, Some(*n));
                last_round = Some(*n);
            }
            TelemetryEventKind::MatchEnded {
                winner_team_key, ..
            } => {
                let winner = winner_team_key
                    .as_ref()
                    .and_then(|w| teams.iter().position(|(k, _)| k == w));
                if let Some(n) = round.number {
                    finish_round(&mut out, &mut round, winner, &teams, Some(n));
                    last_round = Some(n);
                }
                if let Some(w) = winner {
                    for p in &teams[w].1 {
                        out.labels.push(Label {
                            match_key: out.match_key.clone(),
                            player: *p,
                            round: last_round,
                            kind: Kind::MatchWin,
                            ambiguous: false,
                            required: true,
                        });
                    }
                }
            }
            _ => {}
        }
    }
    out
}

fn check_clutch(r: &mut RoundState) {
    if r.standing.len() != 2 {
        return;
    }
    for t in 0..2 {
        if r.clutch.contains_key(&t) || r.standing[t].len() != 1 {
            continue;
        }
        let Some(p) = r.standing[t].iter().next().copied() else {
            continue;
        };
        let opp = 1 - t;
        let k = u32::try_from(r.standing[opp].len()).unwrap_or(0);
        // Downed opponents may be revived; whether they count as "standing" is not specified.
        let downed_opponents = r.downed_by.values().any(|(_, _, vt)| *vt == opp);
        r.clutch.insert(t, (p, k, downed_opponents));
    }
}

fn finish_round(
    out: &mut MatchLabels,
    r: &mut RoundState,
    winner: Option<usize>,
    teams: &[(String, Vec<SteamId>)],
    number: Option<u32>,
) {
    let mk = &out.match_key;
    // Multi-kills.
    let mut by_player: BTreeMap<SteamId, Vec<i64>> = BTreeMap::new();
    for el in &r.elims {
        by_player.entry(el.player).or_default().push(el.anchor);
    }
    for (p, mut anchors) in by_player {
        anchors.sort_unstable();
        let mut chain_len = 1u32;
        let mut ambiguous = false;
        let flush = |len: u32, amb: bool, labels: &mut Vec<Label>| {
            if len >= 2 {
                labels.push(Label {
                    match_key: mk.clone(),
                    player: p,
                    round: number,
                    kind: Kind::MultiKill(len),
                    ambiguous: amb,
                    required: true,
                });
            }
        };
        for w in anchors.windows(2) {
            let gap = w[1] - w[0];
            let near = (gap - MULTIKILL_WINDOW_MS).abs() <= THRESHOLD_TOLERANCE_MS;
            if gap <= MULTIKILL_WINDOW_MS {
                chain_len += 1;
                ambiguous |= near;
            } else {
                flush(chain_len, ambiguous || near, &mut out.labels);
                chain_len = 1;
                ambiguous = near;
            }
        }
        flush(chain_len, ambiguous, &mut out.labels);
    }
    // Team wipes.
    out.labels.append(&mut r.wipe_labels);
    // Clutch.
    if let Some(w) = winner
        && let Some((p, k, amb)) = r.clutch.get(&w).copied()
        && k >= MIN_CLUTCH_OPPONENTS
    {
        out.labels.push(Label {
            match_key: mk.clone(),
            player: p,
            round: number,
            kind: Kind::Clutch(k),
            ambiguous: amb,
            required: true,
        });
    }
    // Round win: any winner may carry it; the final eliminator must.
    if let Some(w) = winner {
        let last = r
            .elims
            .iter()
            .filter(|el| teams[w].1.contains(&el.player))
            .max_by_key(|el| el.anchor)
            .map(|el| el.player);
        for p in &teams[w].1 {
            out.labels.push(Label {
                match_key: mk.clone(),
                player: *p,
                round: number,
                kind: Kind::RoundWin,
                ambiguous: false,
                required: Some(*p) == last,
            });
        }
    }
    *r = RoundState::default();
}

/// Round of every event of a match (for [`detections`]).
pub fn rounds_of(events: &[TelemetryEvent]) -> HashMap<EventId, Option<u32>> {
    events.iter().map(|e| (e.event_id, e.round)).collect()
}

/// Flatten engine highlights to detections.
pub fn detections(
    match_key: &str,
    highlights: &[Highlight],
    rounds: &HashMap<EventId, Option<u32>>,
) -> Vec<Detection> {
    let mut v = Vec::new();
    for h in highlights {
        let mut covered: BTreeSet<Option<u32>> = h
            .event_ids
            .iter()
            .filter_map(|id| rounds.get(id).copied())
            .filter(Option::is_some)
            .collect();
        covered.insert(h.round);
        for k in &h.kinds {
            if let Some(kind) = Kind::of(k) {
                v.push(Detection {
                    match_key: match_key.to_owned(),
                    player: h.player,
                    rounds: covered.clone(),
                    kind,
                });
            }
        }
    }
    v
}

/// Per-family counts.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FamilyScore {
    pub labels: u32,
    pub labels_found: u32,
    pub ambiguous_labels: u32,
    pub detections: u32,
    pub detections_correct: u32,
    pub detections_ignored: u32,
    pub false_positives: Vec<String>,
    pub misses: Vec<String>,
}

impl FamilyScore {
    pub fn precision(&self) -> f64 {
        let scored = self.detections - self.detections_ignored;
        if scored == 0 {
            1.0
        } else {
            f64::from(self.detections_correct) / f64::from(scored)
        }
    }
    pub fn recall(&self) -> f64 {
        if self.labels == 0 {
            1.0
        } else {
            f64::from(self.labels_found) / f64::from(self.labels)
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Score {
    pub families: BTreeMap<&'static str, FamilyScore>,
}

impl Score {
    pub fn family(&self, f: &str) -> FamilyScore {
        self.families.get(f).cloned().unwrap_or_default()
    }
}

fn same(l: &Label, d: &Detection) -> bool {
    l.match_key == d.match_key
        && l.player == d.player
        && d.rounds.contains(&l.round)
        && l.kind == d.kind
}

/// Score detections against labels.
pub fn score(labels: &[Label], dets: &[Detection]) -> Score {
    let mut s = Score::default();
    for f in FAMILIES {
        s.families.insert(f, FamilyScore::default());
    }
    for l in labels {
        let fs = s.families.entry(l.kind.family()).or_default();
        if l.ambiguous {
            fs.ambiguous_labels += 1;
            continue;
        }
        if !l.required {
            continue;
        }
        fs.labels += 1;
        if dets.iter().any(|d| same(l, d)) {
            fs.labels_found += 1;
        } else {
            fs.misses.push(format!(
                "{}: {} {:?} round {:?}",
                l.match_key, l.player, l.kind, l.round
            ));
        }
    }
    for d in dets {
        let fs = s.families.entry(d.kind.family()).or_default();
        fs.detections += 1;
        let matching: Vec<&Label> = labels.iter().filter(|l| same(l, d)).collect();
        if matching.iter().any(|l| !l.ambiguous) {
            fs.detections_correct += 1;
        } else if !matching.is_empty() {
            fs.detections_ignored += 1;
        } else {
            fs.false_positives.push(format!(
                "{}: {} {:?} rounds {:?}",
                d.match_key, d.player, d.kind, d.rounds
            ));
        }
    }
    s
}

impl fmt::Display for Score {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(
            f,
            "| kind | labels | found | ambiguous | detections | correct | precision | recall |"
        )?;
        writeln!(f, "|---|---:|---:|---:|---:|---:|---:|---:|")?;
        for (k, s) in &self.families {
            writeln!(
                f,
                "| {k} | {} | {} | {} | {} | {} | {:.4} | {:.4} |",
                s.labels,
                s.labels_found,
                s.ambiguous_labels,
                s.detections,
                s.detections_correct,
                s.precision(),
                s.recall()
            )?;
        }
        Ok(())
    }
}

/// Minimum (precision, recall) per family: the `csl-highlights` evaluation targets for the
/// default configuration (`crates/csl-highlights/tests/evaluation.rs`). `round_win` recall is
/// QA's narrower requirement (the round's final eliminator), not a crate target.
pub fn targets(family: &str) -> (f64, f64) {
    match family {
        "multi_kill" => (0.995, 0.99),
        "clutch" | "team_wipe" => (0.99, 0.99),
        "match_win" => (0.999, 0.999),
        "round_win" => (0.999, 0.99),
        _ => (1.0, 1.0),
    }
}
