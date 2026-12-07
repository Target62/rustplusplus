//! Per-match state machine: rosters, round lifecycle, life states (standing / downed / dead),
//! connection state, kill credit, streaks, clutch situations, team wipes — and the per-player
//! pending highlights fed by them.

use crate::config::{EngineConfig, FinisherCredit};
use crate::id;
use crate::output::{Ctx, DetectedHighlight, EngineOutput, IgnoreReason};
use crate::pending::{BuildCtx, Moment, MomentKind, Pending};
use crate::score::Importance;
use csl_contracts::ids::{EventId, MatchId, SteamId};
use csl_contracts::telemetry::{TeamFormat, TeamRoster, TelemetryEvent, TelemetryEventKind};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Team {
    pub key: String,
    pub players: Vec<SteamId>,
    pub rounds_won: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Down {
    /// Enemy credited with the down (`None` for teammate/environment downs).
    pub by: Option<SteamId>,
    pub at: i64,
    pub event_id: EventId,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(crate) enum Life {
    Standing,
    Downed(Down),
    Dead,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct ClutchState {
    pub start: i64,
    /// Max standing opponents observed while the situation lasted.
    pub opponents: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Player {
    pub team: u32,
    pub life: Life,
    pub connected: bool,
    /// Takes part in the current round (connected at round start, or seen in combat).
    pub participant: bool,
    pub streak: u32,
    pub clutch: Option<ClutchState>,
    /// Scrims only: latest combat event naming this player (idle players leave the session).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seen_at: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Death {
    pub victim: SteamId,
    /// Credited players with the anchor time of their elimination (down or kill).
    pub credited: Vec<(SteamId, i64)>,
    pub at: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Round {
    /// `None` for the implicit round of a match that never sent `RoundStarted`.
    pub number: Option<u32>,
    pub started_at: i64,
    pub deaths: BTreeMap<u32, Vec<Death>>,
    pub wiped: BTreeSet<u32>,
}

impl Round {
    fn new(number: Option<u32>, started_at: i64) -> Self {
        Self {
            number,
            started_at,
            deaths: BTreeMap::new(),
            wiped: BTreeSet::new(),
        }
    }
}

/// Minimal per-event context.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Ev {
    pub id: EventId,
    pub t: i64,
    pub verified: bool,
}

#[derive(Debug, Clone, PartialEq)]
struct Shot {
    weapon: Option<String>,
    distance_m: Option<f32>,
    headshot: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct MatchState {
    /// `None` = free-for-all scrim session.
    pub key: Option<String>,
    pub format: TeamFormat,
    pub external_ref: Option<String>,
    pub match_id: Option<MatchId>,
    teams: Vec<Team>,
    players: BTreeMap<SteamId, Player>,
    round_based: bool,
    round: Option<Round>,
    last_round: Option<u32>,
    last_round_winner: Option<u32>,
    round_importance: BTreeMap<u32, Importance>,
    pub ended: bool,
    pending: BTreeMap<SteamId, Pending>,
    /// End of the player's last emitted clip in this match (floor for the next one).
    final_end: BTreeMap<SteamId, i64>,
    /// Unresolved down credits whose highlight was finalized (replay budget, disjoint
    /// moment). If the victim dies while the footage is still inside the replay budget the
    /// credit starts a new highlight; cleared at round end.
    #[serde(default)]
    orphans: Vec<(SteamId, Moment)>,
    /// Latest `occurred_at` applied to this match (idle expiry). `None` in snapshots written
    /// before P-H5: the first frontier advance after restore starts the idle clock.
    #[serde(default)]
    last_event_at: Option<i64>,
    /// Scrim compaction threshold (players tracked); 0 = `IngestConfig::scrim_compact_players`.
    #[serde(default, skip_serializing_if = "is_zero")]
    compact_at: usize,
}

fn is_zero(v: &usize) -> bool {
    *v == 0
}

impl MatchState {
    pub fn new(
        key: String,
        format: TeamFormat,
        rosters: &[TeamRoster],
        external_ref: Option<String>,
        match_id: Option<MatchId>,
        t: i64,
    ) -> Self {
        let mut teams = Vec::with_capacity(rosters.len());
        let mut players = BTreeMap::new();
        for r in rosters {
            let idx = teams.len() as u32;
            let mut members = Vec::new();
            for p in &r.players {
                // A player listed on two rosters keeps the first one.
                if players.contains_key(p) {
                    continue;
                }
                players.insert(*p, Player::fresh(idx));
                members.push(*p);
            }
            teams.push(Team {
                key: r.team_key.clone(),
                players: members,
                rounds_won: 0,
            });
        }
        Self {
            key: Some(key),
            format,
            external_ref,
            match_id,
            teams,
            players,
            round_based: false,
            round: Some(Round::new(None, t)),
            last_round: None,
            last_round_winner: None,
            round_importance: BTreeMap::new(),
            ended: false,
            pending: BTreeMap::new(),
            final_end: BTreeMap::new(),
            orphans: Vec::new(),
            last_event_at: Some(t),
            compact_at: 0,
        }
    }

    pub fn new_ffa(t: i64) -> Self {
        Self {
            key: None,
            format: TeamFormat::Other,
            external_ref: None,
            match_id: None,
            teams: Vec::new(),
            players: BTreeMap::new(),
            round_based: false,
            round: Some(Round::new(None, t)),
            last_round: None,
            last_round_winner: None,
            round_importance: BTreeMap::new(),
            ended: false,
            pending: BTreeMap::new(),
            final_end: BTreeMap::new(),
            orphans: Vec::new(),
            last_event_at: Some(t),
            compact_at: 0,
        }
    }

    pub fn is_idle(&self) -> bool {
        self.ended && self.pending.is_empty()
    }

    pub fn pending_len(&self) -> usize {
        self.pending.len()
    }

    pub fn player_count(&self) -> usize {
        self.players.len()
    }

    /// Ends the match without a winner if it received no event for longer than
    /// `IngestConfig::match_idle_timeout_ms` before `now` (frontier, server clock). Returns
    /// whether it expired. Its highlights are final by then (the timeout exceeds the replay
    /// budget), so this only closes the state; the caller drops it once idle.
    pub fn expire_if_idle(&mut self, ctx: &mut Ctx<'_>, now: i64) -> bool {
        if self.ended {
            return false;
        }
        let last = *self.last_event_at.get_or_insert(now);
        if now.saturating_sub(last) <= ctx.cfg.ingest.match_idle_timeout_ms {
            return false;
        }
        let e = Ev {
            id: EventId(Uuid::nil()),
            t: last,
            verified: true,
        };
        // No winner: unresolved downs are retracted, no RoundWin/MatchWin moments.
        self.end_match(ctx, e, None);
        ctx.stats.expired_matches += 1;
        true
    }

    /// Free-for-all only: once `compact_at` players are tracked, drops every player whose
    /// state cannot influence a future highlight, or who left the session, and renumbers the
    /// per-player teams. `now` is the frontier; `horizon` the oldest clip end that can still
    /// floor a new clip.
    ///
    /// Kept: players with an open highlight or a recoverable orphaned down credit, players
    /// whose last clip ends at or after `horizon`, and players seen within
    /// `match_idle_timeout_ms` who are downed, credited with an unresolved down, or on a
    /// streak. Everyone else dropped is standing or dead with streak 0, connected and a
    /// participant (scrims never see connection or round events), which is exactly what
    /// `ensure_ffa_player` + `implicit_respawn` produce when they reappear, so detection is
    /// unchanged. The exception is the idle rule: a scrim player unseen for the idle
    /// timeout has left the session like an idle match ends, losing a streak or an
    /// unresolved down (a death after that credits whoever kills them).
    ///
    /// Orphaned down credits older than the replay budget are dropped: confirming one only
    /// counts `late_credits`, which a missing orphan counts the same way. Team indices
    /// only need to be distinct per player in a scrim (`victim_team` of moments and the
    /// per-team death log are read for team wipes, which scrims never detect), so stale
    /// indices left in open moments are harmless.
    pub fn compact_ffa(&mut self, cfg: &EngineConfig, now: i64, horizon: i64) {
        if !self.ffa() || self.ended {
            return;
        }
        let min_players = cfg.ingest.scrim_compact_players;
        let threshold = if self.compact_at == 0 {
            min_players
        } else {
            self.compact_at
        };
        if self.players.len() < threshold {
            return;
        }
        let w = &cfg.windows;
        // `confirm_down` recovers an orphan only while `t <= at - pre_roll_base + budget`,
        // and every future event has `t > now`.
        let recoverable = now.saturating_sub(w.replay_budget_ms) + w.pre_roll_base_ms;
        self.orphans.retain(|(_, m)| m.at >= recoverable);
        let idle_before = now.saturating_sub(cfg.ingest.match_idle_timeout_ms);
        let mut keep: BTreeSet<SteamId> = self.pending.keys().copied().collect();
        keep.extend(self.orphans.iter().map(|(p, _)| *p));
        for (id, pl) in &mut self.players {
            // Snapshots written before P-H5 have no `seen_at`: start the clock now.
            let seen = *pl.seen_at.get_or_insert(now);
            if seen < idle_before {
                continue;
            }
            if let Life::Downed(d) = &pl.life {
                keep.insert(*id);
                keep.extend(d.by);
            }
            if pl.streak > 0 || pl.clutch.is_some() {
                keep.insert(*id);
            }
        }
        self.final_end.retain(|_, end| *end >= horizon);
        keep.extend(self.final_end.keys().copied());
        // Orphans whose victim leaves can never be confirmed or retracted.
        self.orphans.retain(|(_, m)| match m.kind {
            MomentKind::Elimination { victim, .. } => keep.contains(&victim),
            _ => true,
        });
        let mut remap: BTreeMap<u32, u32> = BTreeMap::new();
        let mut teams = Vec::with_capacity(keep.len());
        let mut players = BTreeMap::new();
        for (id, mut pl) in std::mem::take(&mut self.players) {
            if !keep.contains(&id) {
                continue;
            }
            if pl.seen_at.is_some_and(|s| s < idle_before) {
                // Left the session but kept for an open highlight or clip floor only.
                pl.life = Life::Standing;
                pl.streak = 0;
                pl.clutch = None;
            }
            let idx = teams.len() as u32;
            remap.insert(pl.team, idx);
            pl.team = idx;
            teams.push(Team {
                key: id.to_string(),
                players: vec![id],
                rounds_won: 0,
            });
            players.insert(id, pl);
        }
        self.players = players;
        self.teams = teams;
        if let Some(r) = self.round.as_mut() {
            r.deaths = std::mem::take(&mut r.deaths)
                .into_iter()
                .filter_map(|(t, d)| remap.get(&t).map(|n| (*n, d)))
                .collect();
            r.wiped = r
                .wiped
                .iter()
                .filter_map(|t| remap.get(t).copied())
                .collect();
        }
        self.compact_at = min_players.max(self.players.len().saturating_mul(2));
    }

    fn ffa(&self) -> bool {
        self.key.is_none()
    }

    fn ensure_ffa_player(&mut self, p: SteamId) {
        if self.ffa() && !self.players.contains_key(&p) {
            let idx = self.teams.len() as u32;
            self.teams.push(Team {
                key: p.to_string(),
                players: vec![p],
                rounds_won: 0,
            });
            self.players.insert(p, Player::fresh(idx));
        }
    }

    fn team_of(&self, p: SteamId) -> Option<u32> {
        self.players.get(&p).map(|pl| pl.team)
    }

    fn is_enemy(&self, a: SteamId, v: SteamId) -> bool {
        a != v
            && match (self.team_of(a), self.team_of(v)) {
                (Some(x), Some(y)) => x != y,
                _ => false,
            }
    }

    fn round_no(&self) -> Option<u32> {
        self.round.as_ref().and_then(|r| r.number)
    }

    fn team_members(&self, team: u32) -> impl Iterator<Item = (&SteamId, &Player)> {
        self.players.iter().filter(move |(_, p)| p.team == team)
    }

    fn team_participants(&self, team: u32) -> u32 {
        self.team_members(team)
            .filter(|(_, p)| p.participant)
            .count() as u32
    }

    /// Participants still in the fight (connected and not dead; downed counts).
    fn team_live(&self, team: u32) -> u32 {
        self.team_members(team)
            .filter(|(_, p)| p.participant && p.connected && p.life != Life::Dead)
            .count() as u32
    }

    fn team_standing(&self, team: u32) -> Vec<SteamId> {
        self.team_members(team)
            .filter(|(_, p)| p.participant && p.connected && p.life == Life::Standing)
            .map(|(id, _)| *id)
            .collect()
    }

    /// In matches without rounds a dead player seen again has respawned.
    fn implicit_respawn(&mut self, p: Option<SteamId>) {
        let Some(p) = p else { return };
        if self.round_based {
            if let Some(pl) = self.players.get_mut(&p) {
                // Seen in combat during a round: they take part even if not at round start.
                pl.participant = true;
            }
            return;
        }
        let Some(pl) = self.players.get_mut(&p) else {
            return;
        };
        pl.participant = true;
        if pl.life == Life::Dead {
            pl.life = Life::Standing;
            let team = pl.team;
            if let Some(r) = self.round.as_mut()
                && r.wiped.remove(&team)
            {
                r.deaths.remove(&team);
            }
        }
    }

    // ------------------------------------------------------------------ events

    pub fn apply(&mut self, ctx: &mut Ctx<'_>, ev: &TelemetryEvent, verified: bool) {
        let e = Ev {
            id: ev.event_id,
            t: ev.occurred_at,
            verified,
        };
        self.last_event_at = Some(self.last_event_at.map_or(e.t, |l| l.max(e.t)));
        match &ev.kind {
            TelemetryEventKind::MatchStarted { .. } => {}
            TelemetryEventKind::MatchEnded {
                winner_team_key, ..
            } => {
                let w = self.team_index(winner_team_key.as_deref());
                self.end_match(ctx, e, w);
            }
            TelemetryEventKind::RoundStarted { round } => self.on_round_started(ctx, e, *round),
            TelemetryEventKind::RoundEnded {
                round,
                winner_team_key,
            } => {
                if self.round.is_none() {
                    ctx.ignore(e.id, IgnoreReason::OutsideRound);
                    return;
                }
                if let Some(r) = self.round.as_mut()
                    && r.number.is_none()
                {
                    // Implicit round turned out to be a numbered round.
                    r.number = Some(*round);
                    self.round_based = true;
                }
                let w = self.team_index(winner_team_key.as_deref());
                self.end_round(ctx, e, w);
            }
            TelemetryEventKind::PlayerDowned {
                attacker,
                victim,
                weapon,
                distance_m,
                headshot,
            } => {
                let shot = Shot {
                    weapon: weapon.clone(),
                    distance_m: *distance_m,
                    headshot: *headshot,
                };
                self.on_downed(ctx, e, *attacker, *victim, shot);
            }
            TelemetryEventKind::PlayerKilled {
                attacker,
                victim,
                weapon,
                distance_m,
                headshot,
            } => {
                let shot = Shot {
                    weapon: weapon.clone(),
                    distance_m: *distance_m,
                    headshot: *headshot,
                };
                self.on_killed(ctx, e, *attacker, *victim, shot);
            }
            TelemetryEventKind::PlayerRevived { player, reviver } => {
                self.on_revived(ctx, e, *player, *reviver);
            }
            TelemetryEventKind::TeamEliminated { team_key } => {
                self.on_team_eliminated(ctx, e, team_key);
            }
            TelemetryEventKind::PlayerConnected { player, .. } => {
                self.on_connection(ctx, e, *player, true);
            }
            TelemetryEventKind::PlayerDisconnected { player } => {
                self.on_connection(ctx, e, *player, false);
            }
            // Kind from a newer plugin (ADR-0011): no effect on match state.
            TelemetryEventKind::Unknown => {}
        }
    }

    fn team_index(&self, key: Option<&str>) -> Option<u32> {
        let key = key?;
        self.teams
            .iter()
            .position(|t| t.key == key)
            .map(|i| i as u32)
    }

    fn combat_preamble(
        &mut self,
        ctx: &mut Ctx<'_>,
        e: Ev,
        subject: SteamId,
        other: Option<SteamId>,
    ) -> bool {
        if self.ffa() {
            for p in std::iter::once(subject).chain(other) {
                self.ensure_ffa_player(p);
                if let Some(pl) = self.players.get_mut(&p) {
                    pl.seen_at = Some(pl.seen_at.map_or(e.t, |s| s.max(e.t)));
                }
            }
        }
        if !self.players.contains_key(&subject) {
            ctx.ignore(e.id, IgnoreReason::UnknownPlayer);
            return false;
        }
        if self.round.is_none() {
            ctx.ignore(e.id, IgnoreReason::OutsideRound);
            return false;
        }
        true
    }

    fn on_downed(
        &mut self,
        ctx: &mut Ctx<'_>,
        e: Ev,
        attacker: Option<SteamId>,
        victim: SteamId,
        shot: Shot,
    ) {
        if !self.combat_preamble(ctx, e, victim, attacker) {
            return;
        }
        if let Some(a) = attacker.filter(|a| *a != victim) {
            self.implicit_respawn(Some(a));
        }
        match self.players[&victim].life {
            Life::Downed(_) => {
                ctx.ignore(e.id, IgnoreReason::StaleState);
                return;
            }
            Life::Dead if self.round_based => {
                ctx.ignore(e.id, IgnoreReason::StaleState);
                return;
            }
            _ => {}
        }
        self.implicit_respawn(Some(victim));
        let by = attacker.filter(|a| self.is_enemy(*a, victim));
        let victim_team = self.players[&victim].team;
        if let Some(pl) = self.players.get_mut(&victim) {
            pl.life = Life::Downed(Down {
                by,
                at: e.t,
                event_id: e.id,
            });
        }
        if let Some(a) = by {
            let m = Moment {
                kind: MomentKind::Elimination {
                    victim,
                    victim_team,
                    decisive: true,
                    headshot: shot.headshot,
                    distance_m: shot.distance_m,
                    weapon: shot.weapon,
                    down_event: Some(e.id),
                },
                at: e.t,
                start: e.t,
                extends: true,
                round: self.round_no(),
                event_ids: vec![e.id],
                provisional: true,
                verified: e.verified,
            };
            self.add_moment(ctx, a, m);
        }
        self.reeval_clutch(ctx.cfg, e.t);
    }

    fn on_revived(&mut self, ctx: &mut Ctx<'_>, e: Ev, player: SteamId, reviver: Option<SteamId>) {
        if !self.combat_preamble(ctx, e, player, reviver) {
            return;
        }
        let Life::Downed(d) = self.players[&player].life.clone() else {
            ctx.ignore(e.id, IgnoreReason::StaleState);
            return;
        };
        if let Some(a) = d.by {
            self.retract_down(ctx, a, d.event_id);
        }
        if let Some(pl) = self.players.get_mut(&player) {
            pl.life = Life::Standing;
        }
        self.reeval_clutch(ctx.cfg, e.t);
    }

    fn on_killed(
        &mut self,
        ctx: &mut Ctx<'_>,
        e: Ev,
        attacker: Option<SteamId>,
        victim: SteamId,
        shot: Shot,
    ) {
        if !self.combat_preamble(ctx, e, victim, attacker) {
            return;
        }
        if let Some(a) = attacker.filter(|a| *a != victim) {
            self.implicit_respawn(Some(a));
        }
        if self.players[&victim].life == Life::Dead {
            if self.round_based {
                ctx.ignore(e.id, IgnoreReason::StaleState);
                return;
            }
            self.implicit_respawn(Some(victim));
        }
        if let Some(pl) = self.players.get_mut(&victim) {
            pl.participant = true;
        }
        self.apply_death(ctx, e, victim, attacker, Some(shot));
    }

    /// Kills `victim` and distributes credit (see crate docs, "Kill credit").
    fn apply_death(
        &mut self,
        ctx: &mut Ctx<'_>,
        e: Ev,
        victim: SteamId,
        attacker: Option<SteamId>,
        shot: Option<Shot>,
    ) {
        let down = match &self.players[&victim].life {
            Life::Downed(d) => Some(d.clone()),
            _ => None,
        };
        let enemy_down = down.as_ref().and_then(|d| d.by);
        match attacker {
            None if enemy_down.is_none() => ctx.stats.environmental_deaths += 1,
            Some(a) if a == victim => ctx.stats.suicides += 1,
            Some(a) if self.players.contains_key(&a) && !self.is_enemy(a, victim) => {
                ctx.stats.teamkills += 1;
            }
            _ => {}
        }
        let victim_team = self.players[&victim].team;
        let round = self.round_no();
        // (credited player, anchor time of their elimination moment)
        let mut credited: Vec<(SteamId, i64)> = Vec::new();
        if let (Some(d), Some(downer)) = (&down, enemy_down) {
            credited.push((downer, d.at));
            self.confirm_down(ctx, downer, d.event_id, e);
        }
        if let Some(a) = attacker.filter(|a| self.is_enemy(*a, victim)) {
            let (credit, decisive) = match enemy_down {
                None => (true, true),
                Some(dn) if dn == a => (false, false),
                Some(_) => (
                    ctx.cfg.detection.finisher_credit == FinisherCredit::Both,
                    false,
                ),
            };
            if credit {
                let shot = shot.unwrap_or(Shot {
                    weapon: None,
                    distance_m: None,
                    headshot: false,
                });
                let m = Moment {
                    kind: MomentKind::Elimination {
                        victim,
                        victim_team,
                        decisive,
                        headshot: decisive && shot.headshot,
                        distance_m: if decisive { shot.distance_m } else { None },
                        weapon: shot.weapon,
                        down_event: None,
                    },
                    at: e.t,
                    start: e.t,
                    extends: true,
                    round,
                    event_ids: vec![e.id],
                    provisional: false,
                    verified: e.verified,
                };
                self.add_moment(ctx, a, m);
                credited.push((a, e.t));
            }
        }
        for &(c, anchor) in &credited {
            ctx.stats.credited_eliminations += 1;
            let streak = match self.players.get_mut(&c) {
                Some(pl) => {
                    pl.streak += 1;
                    pl.streak
                }
                None => continue,
            };
            if ctx.cfg.detection.streak_thresholds.contains(&streak) {
                let tag = Moment {
                    kind: MomentKind::Streak { count: streak },
                    at: anchor,
                    start: anchor,
                    extends: false,
                    round,
                    event_ids: vec![e.id],
                    provisional: false,
                    verified: e.verified,
                };
                self.attach_tag_covering(ctx, c, tag);
            }
        }
        if let Some(pl) = self.players.get_mut(&victim) {
            pl.life = Life::Dead;
            pl.streak = 0;
            pl.clutch = None;
        }
        if let Some(r) = self.round.as_mut() {
            r.deaths.entry(victim_team).or_default().push(Death {
                victim,
                credited: credited.clone(),
                at: e.t,
            });
        }
        if self.team_participants(victim_team) > 0 && self.team_live(victim_team) == 0 {
            self.on_team_wiped(ctx, e, victim_team);
        }
        self.reeval_clutch(ctx.cfg, e.t);
    }

    fn confirm_down(&mut self, ctx: &mut Ctx<'_>, downer: SteamId, down_event: EventId, e: Ev) {
        let found = self.pending.get_mut(&downer).and_then(|p| {
            let m = p.moments.iter_mut().find(|m| {
                matches!(m.kind, MomentKind::Elimination { down_event: Some(x), .. } if x == down_event)
            })?;
            m.provisional = false;
            m.verified &= e.verified;
            if !m.event_ids.contains(&e.id) {
                m.event_ids.push(e.id);
            }
            p.dirty = true;
            Some(())
        });
        if found.is_some() {
            return;
        }
        let orphan = self.orphans.iter().position(|(p, m)| {
            *p == downer
                && matches!(m.kind, MomentKind::Elimination { down_event: Some(x), .. } if x == down_event)
        });
        let Some(i) = orphan else {
            ctx.stats.late_credits += 1;
            return;
        };
        let (_, mut m) = self.orphans.swap_remove(i);
        let w = &ctx.cfg.windows;
        if e.t > m.at - w.pre_roll_base_ms + w.replay_budget_ms {
            // Footage no longer guaranteed to be in the desktop's replay buffer.
            ctx.stats.late_credits += 1;
            return;
        }
        m.provisional = false;
        m.verified &= e.verified;
        m.event_ids.push(e.id);
        self.add_moment(ctx, downer, m);
    }

    fn retract_down(&mut self, ctx: &mut Ctx<'_>, downer: SteamId, down_event: EventId) {
        self.orphans.retain(|(p, m)| {
            !(*p == downer
                && matches!(m.kind, MomentKind::Elimination { down_event: Some(x), .. } if x == down_event))
        });
        let Some(p) = self.pending.get_mut(&downer) else {
            return;
        };
        let before = p.moments.len();
        p.moments.retain(|m| {
            !(m.provisional
                && matches!(m.kind, MomentKind::Elimination { down_event: Some(x), .. } if x == down_event))
        });
        if p.moments.len() == before {
            return;
        }
        p.dirty = true;
        if p.extent(true).is_none() {
            // INVARIANT: `p` was found in the map just above.
            let p = self.pending.remove(&downer).expect("pending present");
            if p.provisional_sent {
                ctx.stats.retracted += 1;
                ctx.out.push(EngineOutput::Retracted {
                    server_id: ctx.server_id,
                    player: downer,
                    highlight_id: p.id,
                });
            }
        }
    }

    fn on_team_eliminated(&mut self, ctx: &mut Ctx<'_>, e: Ev, team_key: &str) {
        let Some(team) = self.team_index(Some(team_key)) else {
            ctx.ignore(e.id, IgnoreReason::UnknownPlayer);
            return;
        };
        if self.round.is_none() {
            ctx.ignore(e.id, IgnoreReason::OutsideRound);
            return;
        }
        let members: Vec<(SteamId, Life, bool)> = self
            .team_members(team)
            .filter(|(_, p)| p.participant)
            .map(|(id, p)| (*id, p.life.clone(), p.connected))
            .collect();
        // Standing members the server considers eliminated die without credit first, so the
        // wipe (if any) triggers on the last credited death below.
        for (id, life, connected) in &members {
            if *life == Life::Standing && *connected {
                if let Some(pl) = self.players.get_mut(id) {
                    pl.life = Life::Dead;
                    pl.streak = 0;
                    pl.clutch = None;
                }
                if let Some(r) = self.round.as_mut() {
                    r.deaths.entry(team).or_default().push(Death {
                        victim: *id,
                        credited: Vec::new(),
                        at: e.t,
                    });
                }
            }
        }
        for (id, life, _) in &members {
            if matches!(life, Life::Downed(_)) {
                self.apply_death(ctx, e, *id, None, None);
            }
        }
        self.on_team_wiped(ctx, e, team);
        self.reeval_clutch(ctx.cfg, e.t);
    }

    fn on_team_wiped(&mut self, ctx: &mut Ctx<'_>, e: Ev, team: u32) {
        let Some(r) = self.round.as_mut() else { return };
        if !r.wiped.insert(team) {
            return;
        }
        let deaths = r.deaths.get(&team).cloned().unwrap_or_default();
        let round = r.number;
        let size = self.team_participants(team);
        if !self.ffa() && size >= ctx.cfg.detection.min_team_wipe_size {
            ctx.stats.team_wipes += 1;
            let total = deaths.len().max(1) as f64;
            // player -> (share, latest anchor of their eliminations of this team)
            let mut shares: BTreeMap<SteamId, (f64, i64)> = BTreeMap::new();
            for d in &deaths {
                if d.credited.is_empty() {
                    continue;
                }
                let w = 1.0 / d.credited.len() as f64;
                for (c, anchor) in &d.credited {
                    let s = shares.entry(*c).or_insert((0.0, i64::MIN));
                    s.0 += w;
                    s.1 = s.1.max(*anchor);
                }
            }
            for (p, (share, latest)) in shares {
                if e.t - latest > ctx.cfg.detection.team_wipe_window_ms {
                    ctx.stats.wipe_unattached += 1;
                    continue;
                }
                let anchor = self.pending.get(&p).and_then(|pd| {
                    pd.moments
                        .iter()
                        .filter(|m| {
                            m.round == round
                                && matches!(m.kind, MomentKind::Elimination { victim_team, .. } if victim_team == team)
                        })
                        .map(|m| m.at)
                        .max()
                });
                let Some(anchor) = anchor else {
                    ctx.stats.wipe_unattached += 1;
                    continue;
                };
                let tag = Moment {
                    kind: MomentKind::TeamWipe {
                        team,
                        team_size: size,
                        share: ((share / total).clamp(0.0, 1.0)) as f32,
                    },
                    at: anchor,
                    start: anchor,
                    extends: false,
                    round,
                    event_ids: vec![e.id],
                    provisional: false,
                    verified: e.verified,
                };
                self.attach_tag(p, tag);
            }
        }
        // Clutch players whose every opposing team is now out have won their clutch.
        let clutchers: Vec<SteamId> = self
            .players
            .iter()
            .filter(|(_, p)| p.clutch.is_some())
            .map(|(id, _)| *id)
            .collect();
        for p in clutchers {
            let my_team = self.players[&p].team;
            let opponents_out =
                (0..self.teams.len() as u32).all(|t| t == my_team || self.team_live(t) == 0);
            if opponents_out {
                self.clutch_success(ctx, e, p);
            }
        }
    }

    fn clutch_success(&mut self, ctx: &mut Ctx<'_>, e: Ev, p: SteamId) {
        let Some(c) = self.players.get_mut(&p).and_then(|pl| pl.clutch.take()) else {
            return;
        };
        ctx.stats.clutches += 1;
        let span = ctx.cfg.windows.max_action_span_ms();
        let m = Moment {
            kind: MomentKind::Clutch {
                opponents: c.opponents,
            },
            at: e.t,
            start: c.start.max(e.t - span).min(e.t),
            extends: true,
            round: self.round_no(),
            event_ids: vec![e.id],
            provisional: false,
            verified: e.verified,
        };
        self.add_moment(ctx, p, m);
    }

    /// Starts, updates and cancels clutch situations after any life/connection change.
    fn reeval_clutch(&mut self, cfg: &EngineConfig, t: i64) {
        if self.ffa() || self.format == TeamFormat::OneVOne || self.round.is_none() {
            return;
        }
        let min_opp = cfg.detection.min_clutch_opponents;
        let standing: Vec<Vec<SteamId>> = (0..self.teams.len() as u32)
            .map(|t| self.team_standing(t))
            .collect();
        for (ti, team) in self.teams.iter().enumerate() {
            let alone = (standing[ti].len() == 1).then(|| standing[ti][0]);
            for id in &team.players {
                if let Some(pl) = self.players.get_mut(id)
                    && pl.clutch.is_some()
                    && alone != Some(*id)
                {
                    pl.clutch = None;
                }
            }
            if team.players.len() < 2 {
                continue;
            }
            let Some(p) = alone else { continue };
            let opp: u32 = standing
                .iter()
                .enumerate()
                .filter(|(i, _)| *i != ti)
                .map(|(_, s)| s.len() as u32)
                .sum();
            if let Some(pl) = self.players.get_mut(&p) {
                match &mut pl.clutch {
                    None if opp >= min_opp => {
                        pl.clutch = Some(ClutchState {
                            start: t,
                            opponents: opp,
                        });
                    }
                    Some(c) => c.opponents = c.opponents.max(opp),
                    None => {}
                }
            }
        }
    }

    fn on_connection(&mut self, ctx: &mut Ctx<'_>, e: Ev, p: SteamId, connected: bool) {
        let Some(pl) = self.players.get_mut(&p) else {
            ctx.ignore(e.id, IgnoreReason::UnknownPlayer);
            return;
        };
        pl.connected = connected;
        if !connected {
            pl.clutch = None;
        }
        self.reeval_clutch(ctx.cfg, e.t);
    }

    fn on_round_started(&mut self, ctx: &mut Ctx<'_>, e: Ev, number: u32) {
        if self.round.as_ref().is_some_and(|r| r.number.is_some()) {
            // Missing RoundEnded: close the previous round without a winner.
            self.end_round(ctx, e, None);
        }
        self.round_based = true;
        for pl in self.players.values_mut() {
            pl.life = Life::Standing;
            pl.participant = pl.connected;
            pl.clutch = None;
        }
        self.round = Some(Round::new(Some(number), e.t));
        if let Some(n) = ctx.cfg.detection.rounds_to_win.filter(|n| *n > 0) {
            let at_point = self.teams.iter().filter(|t| t.rounds_won + 1 >= n).count();
            let imp = if self.teams.len() >= 2 && at_point == self.teams.len() {
                Importance::DecidingRound
            } else if at_point > 0 {
                Importance::MatchPoint
            } else {
                Importance::Normal
            };
            if imp != Importance::Normal {
                self.round_importance.insert(number, imp);
            }
        }
        self.reeval_clutch(ctx.cfg, e.t);
    }

    fn end_round(&mut self, ctx: &mut Ctx<'_>, e: Ev, winner: Option<u32>) {
        if self.round.is_none() {
            return;
        }
        // Resolve downs still pending: losers stay down (credit the downer), winners and
        // draws get up (retract).
        let downed: Vec<(SteamId, u32, Down)> = self
            .players
            .iter()
            .filter_map(|(id, p)| match &p.life {
                Life::Downed(d) => Some((*id, p.team, d.clone())),
                _ => None,
            })
            .collect();
        for (v, team, d) in downed {
            if winner.is_some_and(|w| w != team) && d.by.is_some() {
                self.apply_death(ctx, e, v, None, None);
            } else {
                if let Some(a) = d.by {
                    self.retract_down(ctx, a, d.event_id);
                }
                if let Some(pl) = self.players.get_mut(&v) {
                    pl.life = Life::Standing;
                }
            }
        }
        if let Some(w) = winner {
            if let Some(t) = self.teams.get_mut(w as usize) {
                t.rounds_won += 1;
            }
            self.last_round_winner = Some(w);
            let members: Vec<SteamId> = self.team_members(w).map(|(id, _)| *id).collect();
            for p in &members {
                if self.players[p].clutch.is_some() {
                    self.clutch_success(ctx, e, *p);
                }
            }
            let round = self.round_no();
            for p in members {
                let has_round_moment = self
                    .pending
                    .get(&p)
                    .is_some_and(|pd| pd.moments.iter().any(|m| m.round == round));
                let m = Moment {
                    kind: MomentKind::RoundWin,
                    at: e.t,
                    start: e.t,
                    extends: !has_round_moment,
                    round,
                    event_ids: vec![e.id],
                    provisional: false,
                    verified: e.verified,
                };
                if has_round_moment {
                    self.attach_tag(p, m);
                } else if ctx.cfg.detection.standalone_round_win {
                    self.add_moment(ctx, p, m);
                }
            }
        }
        for pl in self.players.values_mut() {
            pl.clutch = None;
        }
        // Downs were resolved above; anything left is stale.
        self.orphans.clear();
        if let Some(r) = self.round.take() {
            self.last_round = r.number.or(self.last_round);
        }
        if !self.round_based {
            // Matches without numbered rounds keep an implicit round open.
            self.round = Some(Round::new(None, e.t));
        }
    }

    fn end_match(&mut self, ctx: &mut Ctx<'_>, e: Ev, winner: Option<u32>) {
        if self.ended {
            return;
        }
        if self.round.is_some() {
            self.end_round(ctx, e, winner);
        }
        if let (Some(w), Some(r)) = (winner, self.last_round) {
            let tied_before = self.last_round_winner == Some(w) && {
                let before: Vec<u32> = self
                    .teams
                    .iter()
                    .enumerate()
                    .map(|(i, t)| t.rounds_won - u32::from(i as u32 == w))
                    .collect();
                before.len() >= 2 && before.iter().all(|v| *v == before[0])
            };
            let imp = if tied_before {
                Importance::DecidingRound
            } else {
                Importance::FinalRound
            };
            let cur = self.round_importance.entry(r).or_default();
            *cur = (*cur).max(imp);
        }
        if let Some(w) = winner {
            let members: Vec<SteamId> = self.team_members(w).map(|(id, _)| *id).collect();
            let final_round = self.last_round;
            for p in members {
                // Tag an open highlight only if it shows the final round; otherwise a
                // stand-alone moment (which merges with the open one if adjacent).
                let open = self.pending.get(&p).is_some_and(|pd| {
                    final_round.is_none() || pd.moments.iter().any(|m| m.round == final_round)
                });
                let m = Moment {
                    kind: MomentKind::MatchWin,
                    at: e.t,
                    start: e.t,
                    extends: !open,
                    round: self.last_round,
                    event_ids: vec![e.id],
                    provisional: false,
                    verified: e.verified,
                };
                if open {
                    self.attach_tag(p, m);
                } else if ctx.cfg.detection.standalone_match_win {
                    self.add_moment(ctx, p, m);
                }
            }
        }
        for pl in self.players.values_mut() {
            pl.streak = 0;
            pl.clutch = None;
        }
        self.round = None;
        self.ended = true;
    }

    /// Ends the match without a winner (superseded by a new `MatchStarted`).
    pub fn abandon(&mut self, ctx: &mut Ctx<'_>, ev: &TelemetryEvent) {
        let e = Ev {
            id: ev.event_id,
            t: ev.occurred_at,
            verified: true,
        };
        self.end_match(ctx, e, None);
    }

    // ------------------------------------------------------- pending highlights

    fn attach_tag(&mut self, p: SteamId, tag: Moment) -> bool {
        match self.pending.get_mut(&p) {
            Some(pd) => {
                pd.moments.push(tag);
                pd.dirty = true;
                true
            }
            None => false,
        }
    }

    /// Attaches a tag only if the player's open highlight covers its anchor.
    fn attach_tag_covering(&mut self, ctx: &mut Ctx<'_>, p: SteamId, tag: Moment) {
        let covers = self
            .pending
            .get(&p)
            .and_then(|pd| pd.extent(true))
            .is_some_and(|(first, last)| first <= tag.at && tag.at <= last);
        if !(covers && self.attach_tag(p, tag)) {
            ctx.stats.late_moments += 1;
        }
    }

    /// Adds a footage-bearing moment: merges with the open highlight when windows overlap or
    /// touch, finalizes the open one when disjoint, splits when the clip cap would be hit.
    fn add_moment(&mut self, ctx: &mut Ctx<'_>, player: SteamId, mut m: Moment) {
        let w = &ctx.cfg.windows;
        if let Some(&floor) = self.final_end.get(&player) {
            if m.at < floor {
                ctx.stats.late_moments += 1;
                return;
            }
            m.start = m.start.max(floor);
        }
        if let Some(p) = self.pending.get(&player)
            && let (Some(pw), Some((first, last))) = (p.window(w, true, None), p.extent(true))
        {
            let m_window_start = m.start - w.pre_roll_base_ms;
            // An open highlight still waiting on an unresolved down or an active clutch is
            // bridged to the new moment rather than finalized (it is still extendable).
            let held = p.has_provisional()
                || self
                    .players
                    .get(&player)
                    .is_some_and(|pl| pl.clutch.is_some());
            let span_ok = m.at.max(last) - m.start.min(first) <= w.max_action_span_ms();
            if m_window_start > pw.end_ms + w.merge_gap_ms && !(held && span_ok) {
                // INVARIANT: checked by the `if let` above.
                let p = self.pending.remove(&player).expect("pending present");
                self.finalize(ctx, p, None);
            } else if m.at.max(last) - m.start.min(first) > w.max_action_span_ms() {
                if m.at > last + 1 {
                    let new_start = m.start.max(last + 1) - w.pre_roll_base_ms;
                    let split = ((last + w.post_roll_ms + new_start) / 2).clamp(last + 1, m.at);
                    // INVARIANT: checked by the `if let` above.
                    let p = self.pending.remove(&player).expect("pending present");
                    self.finalize(ctx, p, Some(split));
                    m.start = m.start.max(split);
                } else if m.at >= first {
                    m.start = m.start.max(m.at.max(last) - w.max_action_span_ms());
                } else {
                    // An old moment (recovered down) that no longer fits one clip with the
                    // open highlight: its footage cannot be added without breaking the cap.
                    ctx.stats.late_moments += 1;
                    return;
                }
            }
        }
        let floor = self.final_end.get(&player).copied();
        if let Some(f) = floor {
            m.start = m.start.max(f).min(m.at);
        }
        let key = self.key.as_deref().unwrap_or("");
        // Last id: a recovered (orphaned) down gets an id distinct from its retracted one.
        let first_event = m.event_ids.last().copied().unwrap_or(EventId(Uuid::nil()));
        let server_id = ctx.server_id;
        let at = m.at;
        let entry = self.pending.entry(player).or_insert_with(|| {
            Pending::new(
                id::highlight_id(server_id, key, player, first_event, at),
                player,
                floor,
            )
        });
        entry.moments.push(m);
        entry.dirty = true;
    }

    fn build_ctx<'a>(&'a self, cfg: &'a EngineConfig) -> BuildCtx<'a> {
        BuildCtx {
            cfg,
            match_id: self.match_id,
            round_importance: &self.round_importance,
        }
    }

    fn detected(
        &self,
        ctx: &Ctx<'_>,
        p: &Pending,
        ceiling: Option<i64>,
    ) -> Option<DetectedHighlight> {
        let (highlight, breakdown) = p.build(&self.build_ctx(ctx.cfg), ceiling)?;
        Some(DetectedHighlight {
            server_id: ctx.server_id,
            match_key: self.key.clone(),
            external_ref: self.external_ref.clone(),
            highlight,
            breakdown,
        })
    }

    fn finalize(&mut self, ctx: &mut Ctx<'_>, p: Pending, ceiling: Option<i64>) {
        for m in p.moments.iter().filter(|m| m.provisional) {
            self.orphans.push((p.player, m.clone()));
        }
        let d = self
            .detected(ctx, &p, ceiling)
            .filter(|d| d.highlight.score >= ctx.cfg.scoring.emit_min_score);
        match d {
            Some(d) => {
                let end = self.final_end.entry(p.player).or_insert(i64::MIN);
                *end = (*end).max(d.highlight.window.end_ms);
                ctx.stats.finalized += 1;
                ctx.out.push(EngineOutput::Finalized(Box::new(d)));
            }
            None => {
                ctx.stats.suppressed_low_score += 1;
                if p.provisional_sent {
                    ctx.stats.retracted += 1;
                    ctx.out.push(EngineOutput::Retracted {
                        server_id: ctx.server_id,
                        player: p.player,
                        highlight_id: p.id,
                    });
                }
            }
        }
    }

    /// Server-clock time after which no event can extend `p` any more.
    fn deadline(&self, cfg: &EngineConfig, p: &Pending) -> i64 {
        let w = &cfg.windows;
        let (Some(win), Some((_, last))) = (p.window(w, true, None), p.extent(true)) else {
            return i64::MIN;
        };
        if self.ended {
            return win.end_ms;
        }
        let mut d = last.saturating_add(cfg.extension_horizon_ms());
        if p.has_provisional()
            || self
                .players
                .get(&p.player)
                .is_some_and(|pl| pl.clutch.is_some())
        {
            d = i64::MAX;
        }
        if let Some(r) = &self.round
            && !self.ffa()
        {
            for m in &p.moments {
                if let MomentKind::Elimination { victim_team, .. } = m.kind
                    && m.round == r.number
                    && !r.wiped.contains(&victim_team)
                    && self.team_participants(victim_team) >= cfg.detection.min_team_wipe_size
                {
                    d = d.max(m.at.saturating_add(cfg.detection.team_wipe_window_ms));
                }
            }
        }
        d.min(win.start_ms.saturating_add(w.replay_budget_ms))
            .max(win.end_ms)
    }

    /// Finalizes every open highlight now, ending windows no later than `ceiling`.
    pub fn force_finalize(&mut self, ctx: &mut Ctx<'_>, ceiling: i64) {
        let keys: Vec<SteamId> = self.pending.keys().copied().collect();
        for k in keys {
            if let Some(p) = self.pending.remove(&k) {
                self.finalize(ctx, p, Some(ceiling));
            }
        }
        self.orphans.clear();
    }

    pub fn merge_floors_into(&self, into: &mut BTreeMap<SteamId, i64>) {
        for (p, end) in &self.final_end {
            let e = into.entry(*p).or_insert(*end);
            *e = (*e).max(*end);
        }
    }

    pub fn seed_floors(&mut self, floors: BTreeMap<SteamId, i64>) {
        self.final_end = floors;
    }

    /// Finalizes pending highlights whose deadline is `< limit` (or `<= limit`).
    pub fn finalize_due(&mut self, ctx: &mut Ctx<'_>, limit: i64, inclusive: bool) {
        if self.pending.is_empty() {
            return;
        }
        let due: Vec<SteamId> = self
            .pending
            .iter()
            .filter(|(_, p)| {
                let d = self.deadline(ctx.cfg, p);
                if inclusive { d <= limit } else { d < limit }
            })
            .map(|(k, _)| *k)
            .collect();
        for k in due {
            if let Some(p) = self.pending.remove(&k) {
                self.finalize(ctx, p, None);
            }
        }
    }

    /// Emits provisional updates for pending highlights changed by the last event.
    pub fn flush_provisional(&mut self, ctx: &mut Ctx<'_>) {
        let dirty: Vec<SteamId> = self
            .pending
            .iter()
            .filter(|(_, p)| p.dirty)
            .map(|(k, _)| *k)
            .collect();
        for k in dirty {
            let det = if ctx.cfg.ingest.emit_provisional {
                self.pending
                    .get(&k)
                    .and_then(|p| self.detected(ctx, p, None))
                    .filter(|d| d.highlight.score >= ctx.cfg.scoring.emit_min_score)
            } else {
                None
            };
            if let Some(p) = self.pending.get_mut(&k) {
                p.dirty = false;
                if let Some(d) = det {
                    p.provisional_sent = true;
                    ctx.stats.provisional += 1;
                    ctx.out.push(EngineOutput::Provisional(Box::new(d)));
                }
            }
        }
    }
}

impl Player {
    fn fresh(team: u32) -> Self {
        Self {
            team,
            life: Life::Standing,
            connected: true,
            participant: true,
            streak: 0,
            clutch: None,
            seen_at: None,
        }
    }
}
