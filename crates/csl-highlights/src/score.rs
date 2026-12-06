//! Scoring model (0–100).
//!
//! 1. Every detected kind becomes a **component** with points `p ∈ [0, component_cap]`:
//!
//!    | component | points |
//!    |---|---|
//!    | Kill (single elimination) | `kill_points` |
//!    | MultiKill{n} | `multikill_points[n−2]` (+`multikill_extra_per_kill` per kill past the table) × compression |
//!    | compression | `1 + compression_bonus · (1 − mean_gap / multikill_window)` ∈ [1, 1+bonus] |
//!    | KillStreak{n} | `streak_points[i]`, i = index of the highest threshold ≤ n |
//!    | Clutch{k} | `clutch_base + clutch_per_doubling · log2(k)` |
//!    | TeamWipe{s} | `(wipe_base + wipe_per_doubling · log2(s/2)) · (w + (1−w)·share)` |
//!    | Headshot | `headshot_points + headshot_extra_points · (count−1)`, ≤ `headshot_cap` |
//!    | LongShot{d} | `longshot_base + longshot_bonus · clamp(d/threshold − 1, 0, 1)` |
//!    | RoundWin / MatchWin | `round_win_points` / `match_win_points` |
//!
//! 2. **Diminishing composition** (a probabilistic OR with decaying weights): components are
//!    sorted by points, descending, and combined as
//!    `S = 100 · (1 − Π_i (1 − decay^i · p_i / 100))`, i = 0, 1, …
//!    The strongest component counts fully, each further one adds less, and the result can
//!    never exceed 100 no matter how many kinds stack up.
//! 3. **Importance** of the round (final round, match point, deciding round) is applied in
//!    "miss space": `S' = 100 · (1 − (1 − S/100)^importance)` — monotone, bounded, and a
//!    bigger lift for mid scores than for already-great ones.
//! 4. **Stable rounding**: computed in `f64`, clamped to `[0, 100]`, rounded half-away-from-
//!    zero to one decimal. Component order ties are broken by a fixed kind rank, so equal
//!    inputs always give bit-identical output.

use crate::config::{DetectionConfig, EngineConfig, ScoringConfig};
use csl_contracts::highlight::HighlightKind;
use serde::{Deserialize, Serialize};

/// Importance of the round a highlight happened in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Importance {
    #[default]
    Normal,
    /// The round that ended the match (not tied before it).
    FinalRound,
    /// At least one team could win the match with this round.
    MatchPoint,
    /// Both teams could win the match with this round.
    DecidingRound,
}

impl Importance {
    pub fn factor(self, s: &ScoringConfig) -> f64 {
        match self {
            Self::Normal => 1.0,
            Self::FinalRound => f64::from(s.importance_final_round),
            Self::MatchPoint => f64::from(s.importance_match_point),
            Self::DecidingRound => f64::from(s.importance_deciding_round),
        }
    }
}

/// A group of eliminations of one player within one round, consecutive gaps ≤ the
/// multi-kill window.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct KillCluster {
    pub count: u32,
    /// Mean gap between consecutive eliminations, ms (0 for single kills).
    pub mean_gap_ms: f64,
}

/// Detected facts of one highlight, the input of [`score`].
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ScoreInput {
    pub clusters: Vec<KillCluster>,
    /// Highest kill-streak milestone reached inside the highlight.
    pub streak: Option<u32>,
    /// Opponent counts of successful clutches.
    pub clutches: Vec<u32>,
    /// `(team_size, share)` of team wipes the player contributed to.
    pub wipes: Vec<(u32, f32)>,
    pub headshots: u32,
    /// `(distance_m, threshold_m)` of the longest qualifying long shot.
    pub longshot: Option<(f32, f32)>,
    pub round_win: bool,
    pub match_win: bool,
    pub importance: Importance,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScoreComponent {
    pub kind: HighlightKind,
    pub points: f32,
}

/// Explainable score (sent to the admin dashboard / logs alongside the highlight).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScoreBreakdown {
    /// Sorted strongest first.
    pub components: Vec<ScoreComponent>,
    /// Composition result before importance.
    pub combined: f32,
    pub importance: Importance,
    /// Final 0..=100 score (rounded to 0.1).
    pub score: f32,
}

impl ScoreBreakdown {
    /// Distinct kinds, strongest first.
    pub fn kinds(&self) -> Vec<HighlightKind> {
        let mut out: Vec<HighlightKind> = Vec::with_capacity(self.components.len());
        for c in &self.components {
            if !out.contains(&c.kind) {
                out.push(c.kind.clone());
            }
        }
        out
    }
}

/// Fixed rank used to break ties between equal points deterministically.
pub(crate) fn kind_rank(k: &HighlightKind) -> u8 {
    match k {
        HighlightKind::TeamWipe { .. } => 0,
        HighlightKind::Clutch { .. } => 1,
        HighlightKind::MultiKill { .. } => 2,
        HighlightKind::KillStreak { .. } => 3,
        HighlightKind::Kill => 4,
        HighlightKind::LongShot { .. } => 5,
        HighlightKind::Headshot => 6,
        HighlightKind::MatchWin => 7,
        HighlightKind::RoundWin => 8,
        HighlightKind::Manual => 9,
        HighlightKind::Unknown => 10,
    }
}

fn sanitize(v: f64, cap: f64) -> f64 {
    if v.is_finite() {
        v.clamp(0.0, cap)
    } else {
        0.0
    }
}

/// Round to one decimal, half away from zero, after clamping to `[0, 100]`.
pub fn round_score(v: f64) -> f32 {
    let v = sanitize(v, 100.0);
    ((v * 10.0).round() / 10.0) as f32
}

pub fn multikill_points(s: &ScoringConfig, d: &DetectionConfig, c: KillCluster) -> f64 {
    let n = c.count.max(2) as usize;
    let table = &s.multikill_points;
    let base = if n - 2 < table.len() {
        f64::from(table[n - 2])
    } else {
        // INVARIANT: validate() guarantees the table is non-empty.
        let last = f64::from(*table.last().unwrap_or(&0.0));
        last + f64::from(s.multikill_extra_per_kill) * (n - 1 - table.len()) as f64
    };
    let window = d.multikill_window_ms.max(1) as f64;
    let tightness = (1.0 - c.mean_gap_ms / window).clamp(0.0, 1.0);
    base * (1.0 + f64::from(s.compression_bonus) * tightness)
}

pub fn streak_points(s: &ScoringConfig, d: &DetectionConfig, count: u32) -> f64 {
    let idx = d
        .streak_thresholds
        .iter()
        .rposition(|&t| count >= t)
        .unwrap_or(0);
    let i = idx.min(s.streak_points.len().saturating_sub(1));
    f64::from(s.streak_points.get(i).copied().unwrap_or(0.0))
}

pub fn clutch_points(s: &ScoringConfig, opponents: u32) -> f64 {
    let k = f64::from(opponents.max(1));
    f64::from(s.clutch_base) + f64::from(s.clutch_per_doubling) * k.log2()
}

pub fn wipe_points(s: &ScoringConfig, team_size: u32, share: f32) -> f64 {
    let size = f64::from(team_size.max(2));
    let base = f64::from(s.wipe_base) + f64::from(s.wipe_per_doubling) * (size / 2.0).log2();
    let w = f64::from(s.wipe_min_share_weight);
    let share = sanitize(f64::from(share), 1.0);
    base * (w + (1.0 - w) * share)
}

pub fn longshot_points(s: &ScoringConfig, distance_m: f32, threshold_m: f32) -> f64 {
    let ratio = f64::from(distance_m) / f64::from(threshold_m.max(1.0));
    f64::from(s.longshot_base) + f64::from(s.longshot_bonus) * (ratio - 1.0).clamp(0.0, 1.0)
}

/// Computes the score of one highlight.
pub fn score(cfg: &EngineConfig, input: &ScoreInput) -> ScoreBreakdown {
    let s = &cfg.scoring;
    let d = &cfg.detection;
    let mut comps: Vec<(HighlightKind, f64)> = Vec::new();
    for c in &input.clusters {
        if c.count >= 2 {
            comps.push((
                HighlightKind::MultiKill { count: c.count },
                multikill_points(s, d, *c),
            ));
        } else if c.count == 1 {
            comps.push((HighlightKind::Kill, f64::from(s.kill_points)));
        }
    }
    if let Some(n) = input.streak {
        comps.push((
            HighlightKind::KillStreak { count: n },
            streak_points(s, d, n),
        ));
    }
    for &k in &input.clutches {
        comps.push((HighlightKind::Clutch { opponents: k }, clutch_points(s, k)));
    }
    for &(size, share) in &input.wipes {
        comps.push((
            HighlightKind::TeamWipe { team_size: size },
            wipe_points(s, size, share),
        ));
    }
    if input.headshots > 0 {
        let p = f64::from(s.headshot_points)
            + f64::from(s.headshot_extra_points) * f64::from(input.headshots - 1);
        comps.push((HighlightKind::Headshot, p.min(f64::from(s.headshot_cap))));
    }
    if let Some((dist, thr)) = input.longshot {
        comps.push((
            HighlightKind::LongShot { distance_m: dist },
            longshot_points(s, dist, thr),
        ));
    }
    if input.round_win {
        comps.push((HighlightKind::RoundWin, f64::from(s.round_win_points)));
    }
    if input.match_win {
        comps.push((HighlightKind::MatchWin, f64::from(s.match_win_points)));
    }

    let cap = f64::from(s.component_cap);
    for c in &mut comps {
        c.1 = sanitize(c.1, cap);
    }
    comps.sort_by(|a, b| {
        b.1.total_cmp(&a.1)
            .then_with(|| kind_rank(&a.0).cmp(&kind_rank(&b.0)))
    });

    let decay = f64::from(s.composition_decay);
    let mut miss = 1.0_f64;
    let mut weight = 1.0_f64;
    for (_, p) in &comps {
        miss *= 1.0 - weight * p / 100.0;
        weight *= decay;
    }
    let combined = sanitize(100.0 * (1.0 - miss), 100.0);
    let factor = input.importance.factor(s);
    let lifted = 100.0 * (1.0 - (1.0 - combined / 100.0).powf(factor));

    ScoreBreakdown {
        components: comps
            .into_iter()
            .map(|(kind, p)| ScoreComponent {
                kind,
                points: round_score(p),
            })
            .collect(),
        combined: round_score(combined),
        importance: input.importance,
        score: round_score(lifted),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> EngineConfig {
        EngineConfig::default()
    }

    fn single(n: u32, gap: f64) -> ScoreInput {
        ScoreInput {
            clusters: vec![KillCluster {
                count: n,
                mean_gap_ms: gap,
            }],
            ..Default::default()
        }
    }

    #[test]
    fn single_kill_scores_kill_points() {
        let b = score(&cfg(), &single(1, 0.0));
        assert_eq!(b.score, 22.0);
        assert_eq!(b.kinds(), vec![HighlightKind::Kill]);
    }

    #[test]
    fn multikills_are_monotone_and_compression_helps() {
        let c = cfg();
        let mut prev = 0.0;
        for n in 1..=12 {
            let s = score(&c, &single(n, 5_000.0)).score;
            // Strictly increasing until the component cap is reached, never decreasing.
            if n <= 8 {
                assert!(s > prev, "{n}: {s} <= {prev}");
            } else {
                assert!(s >= prev, "{n}: {s} < {prev}");
            }
            prev = s;
        }
        let fast = score(&c, &single(3, 500.0)).score;
        let slow = score(&c, &single(3, 9_500.0)).score;
        assert!(fast > slow);
    }

    #[test]
    fn composition_is_diminishing_and_bounded() {
        let c = cfg();
        let mut input = single(8, 1_000.0);
        input.streak = Some(12);
        input.clutches = vec![8, 8];
        input.wipes = vec![(8, 1.0)];
        input.headshots = 50;
        input.longshot = Some((10_000.0, 100.0));
        input.round_win = true;
        input.match_win = true;
        input.importance = Importance::DecidingRound;
        let b = score(&c, &input);
        assert!(b.score <= 100.0 && b.score > 95.0, "{}", b.score);
        // Sum of parts is far beyond 100; composition is not a raw sum.
        let raw: f32 = b.components.iter().map(|c| c.points).sum();
        assert!(raw > 300.0);
    }

    #[test]
    fn format_scaling_wipe_8v8_beats_2v2() {
        let c = &cfg().scoring;
        assert!(wipe_points(c, 8, 1.0) > wipe_points(c, 5, 1.0));
        assert!(wipe_points(c, 5, 1.0) > wipe_points(c, 2, 1.0));
        assert!((wipe_points(c, 2, 1.0) - 30.0).abs() < 1e-9);
        assert!((wipe_points(c, 8, 1.0) - 74.0).abs() < 1e-9);
        assert!(wipe_points(c, 8, 0.125) < wipe_points(c, 8, 0.5));
    }

    #[test]
    fn clutch_odds() {
        let c = &cfg().scoring;
        assert!((clutch_points(c, 2) - 45.0).abs() < 1e-9);
        assert!((clutch_points(c, 4) - 65.0).abs() < 1e-9);
        assert!(clutch_points(c, 5) > clutch_points(c, 4));
    }

    #[test]
    fn importance_lifts_but_stays_bounded() {
        let c = cfg();
        let mut i = single(3, 3_000.0);
        let base = score(&c, &i).score;
        i.importance = Importance::MatchPoint;
        let mp = score(&c, &i).score;
        i.importance = Importance::DecidingRound;
        let dr = score(&c, &i).score;
        assert!(base < mp && mp < dr && dr < 100.0);
    }

    #[test]
    fn rounding_is_stable() {
        assert_eq!(round_score(12.34), 12.3);
        assert_eq!(round_score(12.35), 12.4);
        assert_eq!(round_score(-3.0), 0.0);
        assert_eq!(round_score(f64::NAN), 0.0);
        assert_eq!(round_score(1e9), 100.0);
    }

    #[test]
    fn worked_examples_from_docs() {
        let c = cfg();
        // Triple kill, 2 s mean gap, one headshot, round won.
        let mut i = single(3, 2_000.0);
        i.headshots = 1;
        i.round_win = true;
        let b = score(&c, &i);
        assert_eq!(b.score, 67.7);
        // 1v3 clutch with a triple kill.
        let mut i = single(3, 4_000.0);
        i.clutches = vec![3];
        assert_eq!(score(&c, &i).score, 80.1);
    }
}
