//! Engine configuration. Every tunable lives here with its default and the rationale for it;
//! the same table is reproduced in `docs/agents/AGENT-04-highlights.md`.

use serde::{Deserialize, Serialize};

/// Top-level configuration of a [`crate::HighlightEngine`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EngineConfig {
    pub ingest: IngestConfig,
    pub detection: DetectionConfig,
    pub windows: WindowConfig,
    pub scoring: ScoringConfig,
}

impl EngineConfig {
    /// Checks internal consistency. The engine calls this in its constructor.
    pub fn validate(&self) -> Result<(), crate::ConfigError> {
        use crate::ConfigError as E;
        let w = &self.windows;
        if w.pre_roll_base_ms < 0
            || w.pre_roll_max_ms < w.pre_roll_base_ms
            || w.post_roll_ms < 0
            || w.merge_gap_ms < 0
        {
            return Err(E::Invalid(
                "pre/post roll and merge gap must be >= 0, max >= base",
            ));
        }
        if w.max_clip_ms < w.pre_roll_base_ms + w.post_roll_ms + 1_000 {
            return Err(E::Invalid(
                "max_clip_ms must exceed pre_roll_base + post_roll + 1 s",
            ));
        }
        if w.replay_budget_ms < w.max_clip_ms {
            return Err(E::Invalid("replay_budget_ms must be >= max_clip_ms"));
        }
        if !(0.0..=10.0).contains(&w.pre_roll_growth) {
            return Err(E::Invalid("pre_roll_growth must be within 0..=10"));
        }
        let d = &self.detection;
        if d.multikill_window_ms <= 0 || d.team_wipe_window_ms < 0 {
            return Err(E::Invalid("multikill/team-wipe windows must be positive"));
        }
        if d.min_clutch_opponents < 2 {
            return Err(E::Invalid("min_clutch_opponents must be >= 2"));
        }
        if d.streak_thresholds.windows(2).any(|p| p[0] >= p[1])
            || d.streak_thresholds.first().is_some_and(|&t| t < 2)
        {
            return Err(E::Invalid(
                "streak_thresholds must be strictly increasing and >= 2",
            ));
        }
        let i = &self.ingest;
        if i.reorder_window_ms < 0 || i.clock_grace_ms < 0 || i.dedupe_capacity == 0 {
            return Err(E::Invalid(
                "reorder window must be >= 0 and dedupe capacity > 0",
            ));
        }
        if i.max_event_age_ms <= i.reorder_window_ms + i.clock_grace_ms || i.max_future_skew_ms < 0
        {
            return Err(E::Invalid(
                "max_event_age_ms must exceed reorder window + clock grace; skew >= 0",
            ));
        }
        if i.match_idle_timeout_ms <= w.replay_budget_ms {
            // Every pending highlight is final by `last event + replay budget`, so expiry
            // never cuts a highlight short.
            return Err(E::Invalid(
                "match_idle_timeout_ms must exceed windows.replay_budget_ms",
            ));
        }
        self.scoring.validate()
    }

    /// Finalization horizon: how long after the last moment of a pending highlight a further
    /// event can still extend it (either by multi-kill chaining or by footage adjacency).
    pub fn extension_horizon_ms(&self) -> i64 {
        let w = &self.windows;
        self.detection
            .multikill_window_ms
            .max(w.post_roll_ms + w.pre_roll_base_ms + w.merge_gap_ms)
    }
}

/// What to do with kill events that do not belong to an active match.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScrimPolicy {
    /// Ignore them (tournament default).
    Ignore,
    /// Treat them as a free-for-all session per server: every player is their own team, so
    /// Kill / MultiKill / KillStreak / Headshot / LongShot are detected; Clutch and TeamWipe
    /// are not. Teamkills cannot be recognised without rosters — use only for scrims.
    FreeForAll,
}

/// Who receives elimination credit when the victim was downed by one enemy and finished by
/// another (see the crate docs, "Kill credit").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FinisherCredit {
    /// Only the downer (the player who won the duel) is credited. Default.
    Downer,
    /// Both the downer and the finisher are credited; the finisher's credit is
    /// non-decisive (no Headshot/LongShot) and team-wipe share is split between them.
    Both,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct IngestConfig {
    /// Events are held this long (on the game-server clock) so that out-of-order delivery
    /// within the window is re-sorted by `(occurred_at, seq)`. Events older than the
    /// processing frontier are rejected as late. 2 s covers the plugin's batching jitter
    /// while staying well below the post-roll, so it adds no finalization latency.
    pub reorder_window_ms: i64,
    /// Event ids remembered per server for de-duplication (FIFO). Duplicates older than the
    /// processing frontier are already rejected as late, so this only has to cover the
    /// events inside the reorder window (a server emits tens of events per second); 4096
    /// keeps per-server memory around 200 KB and snapshots small.
    pub dedupe_capacity: usize,
    /// Accept events whose batch signature was not verified. Highlights built from them are
    /// marked `verified: false`. Off in production.
    pub accept_unverified: bool,
    /// Kill events outside an active match.
    pub scrim_policy: ScrimPolicy,
    /// Reject events whose `occurred_at` is more than this far ahead of `received_at`
    /// (matches the telemetry signature skew budget).
    pub max_future_skew_ms: i64,
    /// Reject events older than this relative to `received_at` (stale replays/backfills).
    /// Default 10 min. **Plugin authors:** the plugin spills telemetry to disk and replays it
    /// after an outage, but the backend stores it all (72 h, `csl_telemetry::BatchLimits`)
    /// while the highlight engine drops any event older than this at receive time. A
    /// `MatchStarted` older than the window loses the match's highlights entirely (later
    /// events fall to `OutsideMatch`); counted in `EngineStats::ignored_stale`. Raising it only
    /// widens what the engine accepts; duplicate and late/seq replay protection are separate
    /// (event-id dedupe, the processing frontier, `csl_telemetry::replay`).
    pub max_event_age_ms: i64,
    /// When `tick(now)` advances the frontier from the wall clock (server idle), it stays
    /// this far behind the estimated server clock in addition to the reorder window, so
    /// events still in a plugin batch (batching interval + network jitter) are not late.
    pub clock_grace_ms: i64,
    /// Emit `EngineOutput::Provisional` updates for pending highlights.
    pub emit_provisional: bool,
    /// A match (or free-for-all scrim session) that received no event for this long on the
    /// server clock, measured against the processing frontier, counts as ended: it is closed
    /// without a winner like a superseded match, its state is dropped once its highlights
    /// are final, and later events carrying its key are `OutsideMatch`. Counted in
    /// `EngineStats::expired_matches`. Only affects a match whose plugin never sent
    /// `MatchEnded` (crash, server shut down mid-match) and that no new `MatchStarted`
    /// superseded. Default 6 h: longer than any tournament pause, and the state of such a
    /// match is a few KiB. Must exceed `windows.replay_budget_ms`, so expiry never cuts an
    /// open highlight short (they are final by then).
    pub match_idle_timeout_ms: i64,
    /// A free-for-all scrim session never ends while kills keep coming, so it drops players
    /// whose state no longer matters (no open highlight or unresolved down, no streak, last
    /// clip older than any possible pre-roll) once it tracks at least this many players;
    /// the next threshold is twice the players kept. A dropped player who reappears is
    /// re-created exactly as the engine would have treated them (standing, streak 0), so
    /// detection is unchanged; this only bounds memory and per-event cost.
    pub scrim_compact_players: usize,
}

impl Default for IngestConfig {
    fn default() -> Self {
        Self {
            reorder_window_ms: 2_000,
            dedupe_capacity: 4_096,
            accept_unverified: false,
            scrim_policy: ScrimPolicy::Ignore,
            max_future_skew_ms: csl_contracts::telemetry::MAX_SIGNATURE_SKEW_SECS * 1_000,
            max_event_age_ms: 10 * 60 * 1_000,
            clock_grace_ms: 5_000,
            emit_provisional: true,
            match_idle_timeout_ms: 6 * 3_600 * 1_000,
            scrim_compact_players: 64,
        }
    }
}

/// Weapon-class long-shot threshold. A rule matches when the weapon short name starts with
/// `prefix` (Rust item short names, e.g. `rifle.bolt`). First match wins.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LongShotRule {
    pub prefix: String,
    pub threshold_m: f32,
}

impl LongShotRule {
    fn new(prefix: &str, threshold_m: f32) -> Self {
        Self {
            prefix: prefix.to_owned(),
            threshold_m,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DetectionConfig {
    /// Maximum gap between consecutive eliminations of one player (same round) for them to
    /// form a multi-kill. 10 s: a Rust AK/LR reload is ~4.4 s and a syringe ~3–5 s, so a
    /// player chaining kills inside one engagement (kill → reload/heal → kill) stays within
    /// 10 s, while separate engagements (rotation, re-peek of another compound) are typically
    /// 15 s+ apart.
    pub multikill_window_ms: i64,
    /// Kill-streak milestones (consecutive eliminations without dying; survives round
    /// boundaries, resets on own death and on match end).
    pub streak_thresholds: Vec<u32>,
    /// A clutch needs at least this many standing opponents.
    pub min_clutch_opponents: u32,
    /// Players whose latest elimination of the wiped team happened at most this long before
    /// the wipe completed are credited with the TeamWipe ("the final fight"). Pending
    /// highlights containing eliminations of a team that still has live players are held
    /// open this long so the wipe can attach. 30 s ≈ one Rust team fight incl. heals/reloads.
    pub team_wipe_window_ms: i64,
    /// Wipes of teams smaller than this are not TeamWipes (a 1v1 kill is just a kill).
    pub min_team_wipe_size: u32,
    pub finisher_credit: FinisherCredit,
    pub longshot_rules: Vec<LongShotRule>,
    /// Threshold when the weapon is unknown or matches no rule.
    pub longshot_default_m: f32,
    /// Emit a stand-alone RoundWin highlight for winning players without another open
    /// highlight. Off by default: one clip per player per round would flood the library.
    pub standalone_round_win: bool,
    /// Emit a stand-alone MatchWin highlight (window around the match end) for winning
    /// players without another open highlight.
    pub standalone_match_win: bool,
    /// Known rounds-to-win of the match (best-of-(2n-1)). Enables live match-point and
    /// deciding-round detection; without it only the final round is recognised (at
    /// MatchEnded), which covers highlights still pending then.
    pub rounds_to_win: Option<u32>,
}

impl Default for DetectionConfig {
    fn default() -> Self {
        Self {
            multikill_window_ms: 10_000,
            streak_thresholds: vec![3, 5, 8, 12],
            min_clutch_opponents: 2,
            team_wipe_window_ms: 30_000,
            min_team_wipe_size: 2,
            finisher_credit: FinisherCredit::Downer,
            longshot_rules: vec![
                // Bolt-action / L96: long engagements are routine; 250 m is notable.
                LongShotRule::new("rifle.bolt", 250.0),
                LongShotRule::new("rifle.l96", 250.0),
                // DMRs.
                LongShotRule::new("rifle.m39", 160.0),
                LongShotRule::new("rifle.semiauto", 140.0),
                // Automatic rifles / LMGs: spraying beyond ~120 m is hard.
                LongShotRule::new("rifle.", 120.0),
                LongShotRule::new("lmg.", 120.0),
                LongShotRule::new("hmlmg", 120.0),
                LongShotRule::new("smg.", 70.0),
                LongShotRule::new("pistol.", 60.0),
                // Arrows drop hard; 60 m bow hits are impressive.
                LongShotRule::new("bow.", 60.0),
                LongShotRule::new("crossbow", 70.0),
                LongShotRule::new("shotgun.", 35.0),
            ],
            longshot_default_m: 150.0,
            standalone_round_win: false,
            standalone_match_win: true,
            rounds_to_win: None,
        }
    }
}

impl DetectionConfig {
    /// Long-shot threshold for `weapon` (case-insensitive prefix match).
    pub fn longshot_threshold(&self, weapon: Option<&str>) -> f32 {
        if let Some(w) = weapon {
            let w = w.to_ascii_lowercase();
            for r in &self.longshot_rules {
                if w.starts_with(&r.prefix.to_ascii_lowercase()) {
                    return r.threshold_m;
                }
            }
        }
        self.longshot_default_m
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WindowConfig {
    /// Minimum pre-roll before the first moment (aligned with the desktop's default 8 s).
    pub pre_roll_base_ms: i64,
    /// Extra pre-roll per ms of action length (`last − first`): long fights get more setup.
    pub pre_roll_growth: f32,
    /// Upper bound of the grown pre-roll.
    pub pre_roll_max_ms: i64,
    /// Post-roll after the last moment (kill-feed / reaction).
    pub post_roll_ms: i64,
    /// Windows of the same player closer than this merge into one clip.
    pub merge_gap_ms: i64,
    /// Hard cap on clip length; longer action is split into adjacent clips.
    pub max_clip_ms: i64,
    /// A highlight is always finalized no later than `window.start + replay_budget_ms` (on
    /// the server clock) so the desktop's 120 s replay buffer still holds the footage after
    /// reorder delay and network latency.
    pub replay_budget_ms: i64,
}

impl Default for WindowConfig {
    fn default() -> Self {
        Self {
            pre_roll_base_ms: 8_000,
            pre_roll_growth: 0.25,
            pre_roll_max_ms: 15_000,
            post_roll_ms: 4_000,
            merge_gap_ms: 2_000,
            max_clip_ms: 90_000,
            replay_budget_ms: 100_000,
        }
    }
}

impl WindowConfig {
    /// Pre-roll for an action of `action_ms` length.
    pub fn pre_roll(&self, action_ms: i64) -> i64 {
        let grown = self.pre_roll_base_ms as f64
            + f64::from(self.pre_roll_growth) * action_ms.max(0) as f64;
        (grown.round() as i64).clamp(self.pre_roll_base_ms, self.pre_roll_max_ms)
    }

    /// Longest span (first..last moment) that one clip may contain.
    pub fn max_action_span_ms(&self) -> i64 {
        self.max_clip_ms - self.post_roll_ms - self.pre_roll_base_ms
    }
}

/// Scoring model parameters. See [`crate::score`] for the formula.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ScoringConfig {
    /// A single elimination.
    pub kill_points: f32,
    /// Points for multi-kills of 2, 3, 4, 5 eliminations.
    pub multikill_points: Vec<f32>,
    /// Points added per elimination beyond the table.
    pub multikill_extra_per_kill: f32,
    /// Max bonus factor for time compression: `× (1 + bonus · (1 − mean_gap / window))`.
    pub compression_bonus: f32,
    /// Points per streak milestone, aligned with `DetectionConfig::streak_thresholds`
    /// (the last value repeats for further milestones).
    pub streak_points: Vec<f32>,
    /// Clutch: `clutch_base + clutch_per_doubling · log2(opponents)` (1v2 = 45, 1v4 = 65).
    pub clutch_base: f32,
    pub clutch_per_doubling: f32,
    /// TeamWipe: `wipe_base + wipe_per_doubling · log2(team_size / 2)` (2v2 = 30, 8v8 = 74),
    /// scaled by `wipe_min_share_weight + (1 − wipe_min_share_weight) · share`.
    pub wipe_base: f32,
    pub wipe_per_doubling: f32,
    pub wipe_min_share_weight: f32,
    pub headshot_points: f32,
    pub headshot_extra_points: f32,
    pub headshot_cap: f32,
    /// LongShot: `longshot_base + longshot_bonus · clamp(distance / threshold − 1, 0, 1)`.
    pub longshot_base: f32,
    pub longshot_bonus: f32,
    pub round_win_points: f32,
    pub match_win_points: f32,
    /// Any single component is capped here before composition.
    pub component_cap: f32,
    /// Weight decay for the i-th strongest component (diminishing composition).
    pub composition_decay: f32,
    /// Importance exponents applied as `100 · (1 − (1 − S/100)^importance)`.
    pub importance_final_round: f32,
    pub importance_match_point: f32,
    pub importance_deciding_round: f32,
    /// Highlights scoring below this are not emitted.
    pub emit_min_score: f32,
}

impl Default for ScoringConfig {
    fn default() -> Self {
        Self {
            kill_points: 22.0,
            multikill_points: vec![40.0, 55.0, 68.0, 78.0],
            multikill_extra_per_kill: 3.0,
            compression_bonus: 0.20,
            streak_points: vec![15.0, 26.0, 38.0, 48.0],
            clutch_base: 25.0,
            clutch_per_doubling: 20.0,
            wipe_base: 30.0,
            wipe_per_doubling: 22.0,
            wipe_min_share_weight: 0.25,
            headshot_points: 8.0,
            headshot_extra_points: 2.0,
            headshot_cap: 14.0,
            longshot_base: 10.0,
            longshot_bonus: 15.0,
            round_win_points: 6.0,
            match_win_points: 16.0,
            component_cap: 95.0,
            composition_decay: 0.85,
            importance_final_round: 1.10,
            importance_match_point: 1.15,
            importance_deciding_round: 1.30,
            emit_min_score: 15.0,
        }
    }
}

impl ScoringConfig {
    fn validate(&self) -> Result<(), crate::ConfigError> {
        use crate::ConfigError as E;
        let all = [
            self.kill_points,
            self.multikill_extra_per_kill,
            self.compression_bonus,
            self.clutch_base,
            self.clutch_per_doubling,
            self.wipe_base,
            self.wipe_per_doubling,
            self.wipe_min_share_weight,
            self.headshot_points,
            self.headshot_extra_points,
            self.headshot_cap,
            self.longshot_base,
            self.longshot_bonus,
            self.round_win_points,
            self.match_win_points,
            self.component_cap,
            self.composition_decay,
            self.emit_min_score,
        ];
        let lists = self.multikill_points.iter().chain(&self.streak_points);
        if all.iter().chain(lists).any(|v| !v.is_finite() || *v < 0.0) {
            return Err(E::Invalid("scoring values must be finite and >= 0"));
        }
        if self.component_cap > 100.0 || self.emit_min_score > 100.0 {
            return Err(E::Invalid(
                "component_cap and emit_min_score must be <= 100",
            ));
        }
        if self.composition_decay > 1.0 || self.wipe_min_share_weight > 1.0 {
            return Err(E::Invalid(
                "composition_decay and wipe_min_share_weight must be <= 1",
            ));
        }
        let imps = [
            self.importance_final_round,
            self.importance_match_point,
            self.importance_deciding_round,
        ];
        if imps.iter().any(|v| !v.is_finite() || *v < 1.0 || *v > 3.0) {
            return Err(E::Invalid("importance factors must be within 1..=3"));
        }
        if self.multikill_points.is_empty() || self.streak_points.is_empty() {
            return Err(E::Invalid(
                "multikill_points and streak_points must not be empty",
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_valid() {
        EngineConfig::default().validate().unwrap();
        assert_eq!(EngineConfig::default().extension_horizon_ms(), 14_000);
    }

    #[test]
    fn longshot_rules_are_weapon_aware() {
        let d = DetectionConfig::default();
        assert_eq!(d.longshot_threshold(Some("rifle.bolt")), 250.0);
        assert_eq!(d.longshot_threshold(Some("RIFLE.AK")), 120.0);
        assert_eq!(d.longshot_threshold(Some("shotgun.pump")), 35.0);
        assert_eq!(d.longshot_threshold(Some("rock")), 150.0);
        assert_eq!(d.longshot_threshold(None), 150.0);
    }

    #[test]
    fn pre_roll_grows_and_is_bounded() {
        let w = WindowConfig::default();
        assert_eq!(w.pre_roll(0), 8_000);
        assert_eq!(w.pre_roll(10_000), 10_500);
        assert_eq!(w.pre_roll(1_000_000), 15_000);
    }

    #[test]
    fn invalid_config_is_rejected() {
        let mut c = EngineConfig::default();
        c.detection.streak_thresholds = vec![5, 3];
        assert!(c.validate().is_err());
        let mut c = EngineConfig::default();
        c.scoring.kill_points = f32::NAN;
        assert!(c.validate().is_err());
        let mut c = EngineConfig::default();
        c.windows.max_clip_ms = 5_000;
        assert!(c.validate().is_err());
        let mut c = EngineConfig::default();
        c.ingest.match_idle_timeout_ms = c.windows.replay_budget_ms;
        assert!(c.validate().is_err());
    }

    #[test]
    fn config_round_trips_and_accepts_partial_json() {
        let c = EngineConfig::default();
        let s = serde_json::to_string(&c).unwrap();
        assert_eq!(serde_json::from_str::<EngineConfig>(&s).unwrap(), c);
        let partial: EngineConfig =
            serde_json::from_str(r#"{"detection":{"multikill_window_ms":8000}}"#).unwrap();
        assert_eq!(partial.detection.multikill_window_ms, 8_000);
        assert_eq!(partial.windows, WindowConfig::default());
    }
}
