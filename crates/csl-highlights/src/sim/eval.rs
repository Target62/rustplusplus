//! Precision/recall evaluation of the engine against generated ground truth, plus
//! invariant checks on every run.

use super::generator::{GenConfig, Label, SimMatch, generate};
use super::{DriveResult, drive};
use crate::config::EngineConfig;
use crate::{DetectedHighlight, HighlightEngine};
use csl_contracts::highlight::HighlightKind;
use csl_contracts::ids::SteamId;
use std::collections::BTreeMap;
use std::fmt;

/// Kind class used to aggregate metrics.
pub fn class(k: &HighlightKind) -> &'static str {
    match k {
        HighlightKind::Kill => "kill",
        HighlightKind::MultiKill { .. } => "multi_kill",
        HighlightKind::KillStreak { .. } => "kill_streak",
        HighlightKind::Clutch { .. } => "clutch",
        HighlightKind::TeamWipe { .. } => "team_wipe",
        HighlightKind::RoundWin => "round_win",
        HighlightKind::MatchWin => "match_win",
        HighlightKind::Headshot => "headshot",
        HighlightKind::LongShot { .. } => "long_shot",
        HighlightKind::Manual => "manual",
        HighlightKind::Unknown => "unknown",
    }
}

/// Does detected kind `d` satisfy label kind `l`? (`subsume`: a higher streak milestone
/// satisfies a lower one, for recall.)
fn kind_matches(l: &HighlightKind, d: &HighlightKind, subsume: bool) -> bool {
    match (l, d) {
        (HighlightKind::KillStreak { count: a }, HighlightKind::KillStreak { count: b }) => {
            if subsume {
                b >= a
            } else {
                a == b
            }
        }
        (HighlightKind::LongShot { .. }, HighlightKind::LongShot { .. }) => true,
        _ => l == d,
    }
}

fn label_hits(l: &Label, h: &DetectedHighlight, subsume: bool) -> bool {
    let w = h.highlight.window;
    h.highlight.player == l.player
        && w.start_ms <= l.span.1
        && l.span.0 <= w.end_ms
        && h.highlight
            .kinds
            .iter()
            .any(|k| kind_matches(&l.kind, k, subsume))
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct KindStats {
    pub labels: u64,
    pub labels_found: u64,
    pub detections: u64,
    pub detections_correct: u64,
}

impl KindStats {
    pub fn recall(&self) -> f64 {
        if self.labels == 0 {
            1.0
        } else {
            self.labels_found as f64 / self.labels as f64
        }
    }
    pub fn precision(&self) -> f64 {
        if self.detections == 0 {
            1.0
        } else {
            self.detections_correct as f64 / self.detections as f64
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct EvalReport {
    pub matches: u64,
    pub events: u64,
    pub deliveries: u64,
    pub highlights: u64,
    pub per_kind: BTreeMap<&'static str, KindStats>,
    /// Invariant violations (must be empty).
    pub violations: Vec<String>,
}

impl EvalReport {
    pub fn kind(&self, c: &str) -> KindStats {
        self.per_kind.get(c).copied().unwrap_or_default()
    }

    fn merge(&mut self, o: EvalReport) {
        self.matches += o.matches;
        self.events += o.events;
        self.deliveries += o.deliveries;
        self.highlights += o.highlights;
        for (k, v) in o.per_kind {
            let e = self.per_kind.entry(k).or_default();
            e.labels += v.labels;
            e.labels_found += v.labels_found;
            e.detections += v.detections;
            e.detections_correct += v.detections_correct;
        }
        self.violations.extend(o.violations);
    }
}

impl fmt::Display for EvalReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(
            f,
            "matches={} events={} deliveries={} highlights={} violations={}",
            self.matches,
            self.events,
            self.deliveries,
            self.highlights,
            self.violations.len()
        )?;
        writeln!(f, "| kind | labels | recall | detections | precision |")?;
        writeln!(f, "|---|---:|---:|---:|---:|")?;
        for (k, s) in &self.per_kind {
            writeln!(
                f,
                "| {k} | {} | {:.4} | {} | {:.4} |",
                s.labels,
                s.recall(),
                s.detections,
                s.precision()
            )?;
        }
        Ok(())
    }
}

/// Scores one driven match against its labels and checks invariants.
pub fn score_match(m: &SimMatch, r: &DriveResult) -> EvalReport {
    let hs = r.finalized();
    let mut rep = EvalReport {
        matches: 1,
        events: m.events.len() as u64,
        deliveries: m.deliveries.len() as u64,
        highlights: hs.len() as u64,
        ..Default::default()
    };
    for l in &m.labels {
        let s = rep.per_kind.entry(class(&l.kind)).or_default();
        s.labels += 1;
        if hs.iter().any(|h| label_hits(l, h, true)) {
            s.labels_found += 1;
        }
    }
    for h in &hs {
        for k in &h.highlight.kinds {
            let s = rep.per_kind.entry(class(k)).or_default();
            s.detections += 1;
            let ok = m.labels.iter().any(|l| {
                kind_matches(&l.kind, k, false)
                    && l.player == h.highlight.player
                    && h.highlight.window.start_ms <= l.span.1
                    && l.span.0 <= h.highlight.window.end_ms
            });
            if ok {
                s.detections_correct += 1;
            }
        }
    }
    rep.violations = check_invariants(m, &hs);
    rep
}

/// Invariants that must hold for every run.
pub fn check_invariants(m: &SimMatch, hs: &[&DetectedHighlight]) -> Vec<String> {
    let mut v = Vec::new();
    let mut by_player: BTreeMap<SteamId, Vec<&DetectedHighlight>> = BTreeMap::new();
    for h in hs {
        let hl = &h.highlight;
        if !(0.0..=100.0).contains(&hl.score) || !hl.score.is_finite() {
            v.push(format!("score out of range: {}", hl.score));
        }
        if hl.window.start_ms >= hl.window.end_ms {
            v.push(format!("empty window {:?}", hl.window));
        }
        if !(hl.window.start_ms..=hl.window.end_ms).contains(&hl.peak_ms) {
            v.push(format!("peak outside window {:?}", hl.window));
        }
        if hl.kinds.is_empty() || hl.title.is_empty() {
            v.push("highlight without kinds/title".to_owned());
        }
        for (attacker, eid) in &m.teamkills {
            if hl.player == *attacker && hl.event_ids.contains(eid) {
                v.push(format!("teamkill {eid} credited to {attacker}"));
            }
        }
        by_player.entry(hl.player).or_default().push(h);
    }
    for (p, mut list) in by_player {
        list.sort_by_key(|h| h.highlight.window.start_ms);
        for w in list.windows(2) {
            if w[0].highlight.window.end_ms > w[1].highlight.window.start_ms {
                v.push(format!(
                    "overlapping windows for {p}: {:?} / {:?}",
                    w[0].highlight.window, w[1].highlight.window
                ));
            }
        }
    }
    v
}

/// Generates and evaluates `count` matches starting at `first_seed`.
pub fn evaluate(
    engine_cfg: &EngineConfig,
    gen_cfg: &GenConfig,
    first_seed: u64,
    count: u64,
) -> EvalReport {
    let mut total = EvalReport::default();
    for seed in first_seed..first_seed + count {
        let m = generate(seed, gen_cfg, engine_cfg);
        // INVARIANT: the caller passes a valid config (validated by the first `new`).
        let mut engine = HighlightEngine::new(engine_cfg.clone()).expect("valid config");
        let r = drive(&mut engine, m.server_id, &m.deliveries, 500);
        total.merge(score_match(&m, &r));
    }
    total
}
