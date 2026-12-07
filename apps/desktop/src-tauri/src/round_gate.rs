//! ADR-0012: nothing that reveals highlight *content* (e.g. "1v3 clutch" implies an enemy
//! count) is shown to the player while a round is live. Highlight clips are saved silently and
//! their notifications are held here until `RoundEnded`/`MatchEnded` (or until no match is
//! live any more).
//!
//! The gate is keyed by `match_id` (code review M-3): round numbers restart in every match, so
//! a `last_ended` left over from a match whose `MatchEnded` was lost must never make the next
//! match's early rounds look "already over".

use csl_contracts::desktop::{ClipSavedNotice, Notice};
use csl_contracts::highlight::Highlight;
use csl_contracts::ids::MatchId;

/// A UI push that may reveal highlight content.
#[derive(Debug, Clone, PartialEq)]
pub enum Deferred {
    Notice(Notice),
    ClipSaved(Box<ClipSavedNotice>),
    Highlight(Box<Highlight>),
}

#[derive(Debug, Default)]
pub struct RoundGate {
    /// The match the round state below belongs to.
    match_id: Option<MatchId>,
    /// A match is live and this round has not ended yet.
    live_round: Option<u32>,
    /// Highest round reported as ended for the current match.
    last_ended: Option<u32>,
    /// A match is live but the server did not say which round: treat as "in a round".
    live_unknown_round: bool,
    held: Vec<Deferred>,
}

impl RoundGate {
    /// Whether highlight notifications must be held right now.
    pub fn is_closed(&self) -> bool {
        self.live_round.is_some() || self.live_unknown_round
    }

    /// Whether `match_id` is the match the gate tracks (or no match is tracked).
    pub fn is_current(&self, match_id: MatchId) -> bool {
        self.match_id.is_none_or(|m| m == match_id)
    }

    /// Switch to `match_id`, forgetting the round state of any other match.
    fn enter(&mut self, match_id: MatchId) {
        if self.match_id != Some(match_id) {
            self.match_id = Some(match_id);
            self.live_round = None;
            self.last_ended = None;
            self.live_unknown_round = false;
        }
    }

    /// `MatchUpdate`: match `match_id` is live, possibly in round `round`.
    pub fn match_update(&mut self, match_id: MatchId, round: Option<u32>) -> Vec<Deferred> {
        self.enter(match_id);
        match round {
            Some(r) if self.last_ended.is_some_and(|e| e >= r) => {
                // Between rounds: round `r` of this match is already over.
                self.live_round = None;
                self.live_unknown_round = false;
            }
            Some(r) => {
                self.live_round = Some(r);
                self.live_unknown_round = false;
            }
            None => self.live_unknown_round = true,
        }
        if self.is_closed() {
            Vec::new()
        } else {
            std::mem::take(&mut self.held)
        }
    }

    /// `RoundEnded`: release everything held so far. A `RoundEnded` for another match than the
    /// tracked one is stale and changes nothing (fail closed).
    pub fn round_ended(&mut self, match_id: MatchId, round: u32) -> Vec<Deferred> {
        if !self.is_current(match_id) {
            return Vec::new();
        }
        self.match_id = Some(match_id);
        self.last_ended = Some(self.last_ended.map_or(round, |e| e.max(round)));
        if self.live_round.is_none_or(|r| r <= round) {
            self.live_round = None;
        }
        self.live_unknown_round = false;
        if self.is_closed() {
            Vec::new()
        } else {
            std::mem::take(&mut self.held)
        }
    }

    /// `MatchEnded`, sign-out or a lost realtime connection: nothing is live any more.
    pub fn match_over(&mut self) -> Vec<Deferred> {
        self.match_id = None;
        self.live_round = None;
        self.live_unknown_round = false;
        self.last_ended = None;
        std::mem::take(&mut self.held)
    }

    /// Hold `item` while a round is live; otherwise hand it back for immediate delivery.
    pub fn offer(&mut self, item: Deferred) -> Option<Deferred> {
        if self.is_closed() {
            self.held.push(item);
            None
        } else {
            Some(item)
        }
    }

    #[cfg(test)]
    pub fn held(&self) -> usize {
        self.held.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use csl_contracts::desktop::NoticeLevel;

    fn n(t: &str) -> Deferred {
        Deferred::Notice(Notice {
            level: NoticeLevel::Success,
            title: t.into(),
            body: String::new(),
        })
    }

    #[test]
    fn open_without_a_match() {
        let mut g = RoundGate::default();
        assert_eq!(g.offer(n("a")), Some(n("a")));
    }

    #[test]
    fn holds_during_a_round_and_releases_on_round_end() {
        let mut g = RoundGate::default();
        let m = MatchId::new();
        assert!(g.match_update(m, Some(1)).is_empty());
        assert_eq!(g.offer(n("clutch")), None);
        assert_eq!(g.offer(n("kill")), None);
        // Score updates during the same round keep it closed.
        assert!(g.match_update(m, Some(1)).is_empty());
        assert_eq!(g.round_ended(m, 1), vec![n("clutch"), n("kill")]);
        // Between rounds the gate is open (late highlights of the ended round).
        assert_eq!(g.offer(n("late")), Some(n("late")));
        // A stale update for the ended round does not close it again.
        assert!(g.match_update(m, Some(1)).is_empty());
        assert!(!g.is_closed());
        // Next round closes it.
        g.match_update(m, Some(2));
        assert_eq!(g.offer(n("r2")), None);
        assert_eq!(g.match_over(), vec![n("r2")]);
        assert!(!g.is_closed());
    }

    #[test]
    fn unknown_round_is_treated_as_live() {
        let mut g = RoundGate::default();
        let m = MatchId::new();
        g.match_update(m, None);
        assert_eq!(g.offer(n("x")), None);
        assert_eq!(g.held(), 1);
        assert_eq!(g.round_ended(m, 3), vec![n("x")]);
    }

    /// Code review M-3: match A ends at round 5 but its `MatchEnded` is lost; match B's round 2
    /// is live and must keep the gate closed.
    #[test]
    fn missed_match_ended_does_not_open_the_next_match() {
        let mut g = RoundGate::default();
        let (a, b) = (MatchId::new(), MatchId::new());
        g.match_update(a, Some(5));
        assert!(g.round_ended(a, 5).is_empty());
        assert!(!g.is_closed());
        // No MatchEnded for A. Match B starts.
        assert!(g.match_update(b, Some(2)).is_empty());
        assert!(g.is_closed());
        assert_eq!(g.offer(n("1v3 clutch")), None);
        // Updates for B's rounds 1..=5 keep it closed as well.
        assert!(g.match_update(b, Some(1)).is_empty());
        assert!(g.is_closed());
        assert!(g.match_update(b, Some(5)).is_empty());
        assert!(g.is_closed());
        // Only B's own round end releases it.
        assert_eq!(g.round_ended(b, 5), vec![n("1v3 clutch")]);
        assert!(!g.is_closed());
    }

    /// A late `RoundEnded` of a previous match must not release notices held in the current one.
    #[test]
    fn round_ended_of_another_match_is_ignored() {
        let mut g = RoundGate::default();
        let (a, b) = (MatchId::new(), MatchId::new());
        g.match_update(b, Some(1));
        assert_eq!(g.offer(n("multi")), None);
        assert!(g.round_ended(a, 9).is_empty());
        assert!(g.is_closed());
        assert_eq!(g.held(), 1);
        assert!(!g.is_current(a));
        assert!(g.is_current(b));
        assert_eq!(g.round_ended(b, 1), vec![n("multi")]);
    }

    /// After `match_over` the next match starts from scratch.
    #[test]
    fn match_over_forgets_the_match() {
        let mut g = RoundGate::default();
        let (a, b) = (MatchId::new(), MatchId::new());
        g.match_update(a, Some(3));
        g.round_ended(a, 3);
        g.match_over();
        assert!(g.is_current(b));
        g.match_update(b, Some(1));
        assert!(g.is_closed());
    }
}
