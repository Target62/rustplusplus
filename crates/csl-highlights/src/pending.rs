//! Pending (not yet finalized) highlights: a per-player bag of credited **moments** from
//! which the window, kinds, score and title are derived.

use crate::config::{EngineConfig, WindowConfig};
use crate::score::{self, Importance, KillCluster, ScoreBreakdown, ScoreInput};
use crate::title;
use csl_contracts::highlight::{Highlight, HighlightKind, HighlightSource, TimeWindow};
use csl_contracts::ids::{EventId, HighlightId, MatchId, SteamId};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(crate) enum MomentKind {
    /// A credited elimination. `decisive` = the down or direct kill (eligible for
    /// Headshot/LongShot); `false` for a finisher credit under `FinisherCredit::Both`.
    Elimination {
        victim: SteamId,
        victim_team: u32,
        decisive: bool,
        headshot: bool,
        distance_m: Option<f32>,
        weapon: Option<String>,
        /// Down event this credit originates from (provisional until the victim dies).
        down_event: Option<EventId>,
    },
    Streak {
        count: u32,
    },
    Clutch {
        opponents: u32,
    },
    TeamWipe {
        team: u32,
        team_size: u32,
        share: f32,
    },
    RoundWin,
    MatchWin,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Moment {
    pub kind: MomentKind,
    /// Anchor time (server Unix ms), e.g. the kill.
    pub at: i64,
    /// Start of the moment's extent (`<= at`); differs from `at` only for clutches.
    pub start: i64,
    /// Whether the moment contributes footage (window extent). Tags (TeamWipe, Streak,
    /// attached RoundWin/MatchWin) only add kinds/score.
    pub extends: bool,
    pub round: Option<u32>,
    pub event_ids: Vec<EventId>,
    /// Unresolved down: dropped if the highlight finalizes before the victim dies.
    pub provisional: bool,
    pub verified: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Pending {
    pub id: HighlightId,
    pub player: SteamId,
    pub moments: Vec<Moment>,
    /// Window start may not precede this (end of the player's previous clip).
    pub start_floor: Option<i64>,
    pub provisional_sent: bool,
    pub dirty: bool,
}

/// Context needed to turn a pending highlight into a contract [`Highlight`].
pub(crate) struct BuildCtx<'a> {
    pub cfg: &'a EngineConfig,
    pub match_id: Option<MatchId>,
    pub round_importance: &'a BTreeMap<u32, Importance>,
}

impl Pending {
    pub fn new(id: HighlightId, player: SteamId, start_floor: Option<i64>) -> Self {
        Self {
            id,
            player,
            moments: Vec::new(),
            start_floor,
            provisional_sent: false,
            dirty: true,
        }
    }

    /// `(first start, last anchor)` over footage-bearing moments.
    pub fn extent(&self, include_provisional: bool) -> Option<(i64, i64)> {
        let mut it = self
            .moments
            .iter()
            .filter(|m| m.extends && (include_provisional || !m.provisional));
        let first = it.next()?;
        let (mut lo, mut hi) = (first.start, first.at);
        for m in it {
            lo = lo.min(m.start);
            hi = hi.max(m.at);
        }
        Some((lo, hi))
    }

    pub fn window(
        &self,
        w: &WindowConfig,
        include_provisional: bool,
        end_ceiling: Option<i64>,
    ) -> Option<TimeWindow> {
        let (first, last) = self.extent(include_provisional)?;
        Some(compute_window(
            w,
            first,
            last,
            self.start_floor,
            end_ceiling,
        ))
    }

    pub fn has_provisional(&self) -> bool {
        self.moments.iter().any(|m| m.provisional)
    }

    /// Builds the highlight from confirmed moments. `None` if nothing confirmed carries
    /// footage.
    pub fn build(
        &self,
        ctx: &BuildCtx<'_>,
        end_ceiling: Option<i64>,
    ) -> Option<(Highlight, ScoreBreakdown)> {
        let cfg = ctx.cfg;
        let window = self.window(&cfg.windows, false, end_ceiling)?;
        let confirmed: Vec<&Moment> = self.moments.iter().filter(|m| !m.provisional).collect();

        let mut input = ScoreInput::default();
        // Anchor time per produced kind (latest wins) to locate the peak.
        let mut anchors: Vec<(HighlightKind, i64, Option<u32>)> = Vec::new();

        // Eliminations -> clusters per round with gap <= multikill window.
        let mut elims: Vec<&Moment> = confirmed
            .iter()
            .copied()
            .filter(|m| matches!(m.kind, MomentKind::Elimination { .. }))
            .collect();
        elims.sort_by_key(|m| (m.round, m.at));
        let mk = cfg.detection.multikill_window_ms;
        let mut i = 0;
        while i < elims.len() {
            let mut j = i + 1;
            while j < elims.len()
                && elims[j].round == elims[i].round
                && elims[j].at - elims[j - 1].at <= mk
            {
                j += 1;
            }
            let count = (j - i) as u32;
            let span = (elims[j - 1].at - elims[i].at) as f64;
            let mean_gap_ms = if count > 1 {
                span / f64::from(count - 1)
            } else {
                0.0
            };
            input.clusters.push(KillCluster { count, mean_gap_ms });
            let kind = if count > 1 {
                HighlightKind::MultiKill { count }
            } else {
                HighlightKind::Kill
            };
            anchors.push((kind, elims[j - 1].at, elims[j - 1].round));
            i = j;
        }

        let mut best_long: Option<(f64, f32, f32, i64, Option<u32>)> = None;
        let mut first_hs: Option<(i64, Option<u32>)> = None;
        let mut seen_wipes: Vec<(Option<u32>, u32)> = Vec::new();
        let mut importance = Importance::Normal;
        for m in &confirmed {
            if let Some(r) = m.round
                && let Some(imp) = ctx.round_importance.get(&r)
            {
                importance = importance.max(*imp);
            }
            match &m.kind {
                MomentKind::Elimination {
                    decisive: true,
                    headshot,
                    distance_m,
                    weapon,
                    ..
                } => {
                    if *headshot {
                        input.headshots += 1;
                        if first_hs.is_none_or(|(t, _)| m.at < t) {
                            first_hs = Some((m.at, m.round));
                        }
                    }
                    if let Some(d) = distance_m {
                        let thr = cfg.detection.longshot_threshold(weapon.as_deref());
                        if *d >= thr {
                            let ratio = f64::from(*d) / f64::from(thr.max(1.0));
                            if best_long.is_none_or(|b| ratio > b.0) {
                                best_long = Some((ratio, *d, thr, m.at, m.round));
                            }
                        }
                    }
                }
                MomentKind::Elimination { .. } => {}
                MomentKind::Streak { count } => {
                    if input.streak.is_none_or(|s| *count > s) {
                        input.streak = Some(*count);
                    }
                    anchors.push((HighlightKind::KillStreak { count: *count }, m.at, m.round));
                }
                MomentKind::Clutch { opponents } => {
                    input.clutches.push(*opponents);
                    anchors.push((
                        HighlightKind::Clutch {
                            opponents: *opponents,
                        },
                        m.at,
                        m.round,
                    ));
                }
                MomentKind::TeamWipe {
                    team,
                    team_size,
                    share,
                } => {
                    if !seen_wipes.contains(&(m.round, *team)) {
                        seen_wipes.push((m.round, *team));
                        input.wipes.push((*team_size, *share));
                        anchors.push((
                            HighlightKind::TeamWipe {
                                team_size: *team_size,
                            },
                            m.at,
                            m.round,
                        ));
                    }
                }
                MomentKind::RoundWin => {
                    input.round_win = true;
                    anchors.push((HighlightKind::RoundWin, m.at, m.round));
                }
                MomentKind::MatchWin => {
                    input.match_win = true;
                    anchors.push((HighlightKind::MatchWin, m.at, m.round));
                }
            }
        }
        if let Some((t, r)) = first_hs {
            anchors.push((HighlightKind::Headshot, t, r));
        }
        if let Some((_, d, thr, t, r)) = best_long {
            input.longshot = Some((d, thr));
            anchors.push((HighlightKind::LongShot { distance_m: d }, t, r));
        }
        input.importance = importance;

        let breakdown = score::score(cfg, &input);
        let kinds = breakdown.kinds();
        let (peak_ms, round) = kinds
            .first()
            .and_then(|top| {
                anchors
                    .iter()
                    .filter(|(k, _, _)| k == top)
                    .max_by_key(|(_, t, _)| *t)
                    .map(|(_, t, r)| (*t, *r))
            })
            .unwrap_or((window.end_ms, None));
        let peak_ms = peak_ms.clamp(window.start_ms, window.end_ms);

        let mut event_ids: Vec<EventId> = Vec::new();
        for m in &confirmed {
            for id in &m.event_ids {
                if !event_ids.contains(id) {
                    event_ids.push(*id);
                }
            }
        }
        let verified = confirmed.iter().all(|m| m.verified);
        let highlight = Highlight {
            id: self.id,
            player: self.player,
            title: title::title(&kinds),
            kinds,
            score: breakdown.score,
            window,
            peak_ms,
            event_ids,
            match_id: ctx.match_id,
            round,
            source: HighlightSource::Telemetry { verified },
        };
        Some((highlight, breakdown))
    }
}

/// `[first − pre_roll(len), last + post_roll]`, floored by the previous clip, ceilinged by a
/// split point, and trimmed to `max_clip_ms` from the end.
pub(crate) fn compute_window(
    w: &WindowConfig,
    first: i64,
    last: i64,
    floor: Option<i64>,
    ceiling: Option<i64>,
) -> TimeWindow {
    let pre = w.pre_roll(last - first);
    let mut start = first - pre;
    if let Some(f) = floor {
        start = start.max(f);
    }
    let mut end = last + w.post_roll_ms;
    if let Some(c) = ceiling {
        end = end.min(c).max(last);
    }
    if end - start > w.max_clip_ms {
        start = end - w.max_clip_ms;
    }
    if start >= end {
        start = end - 1;
    }
    TimeWindow {
        start_ms: start,
        end_ms: end,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_rules() {
        let w = WindowConfig::default();
        let tw = compute_window(&w, 100_000, 100_000, None, None);
        assert_eq!((tw.start_ms, tw.end_ms), (92_000, 104_000));
        // Action of 20 s -> pre-roll 13 s.
        let tw = compute_window(&w, 100_000, 120_000, None, None);
        assert_eq!((tw.start_ms, tw.end_ms), (87_000, 124_000));
        // Floor.
        let tw = compute_window(&w, 100_000, 100_000, Some(97_000), None);
        assert_eq!(tw.start_ms, 97_000);
        // Cap.
        let tw = compute_window(&w, 0, 200_000, None, None);
        assert_eq!(tw.duration_ms(), w.max_clip_ms);
        // Ceiling never cuts before the last moment.
        let tw = compute_window(&w, 100_000, 100_000, None, Some(101_000));
        assert_eq!(tw.end_ms, 101_000);
    }
}
