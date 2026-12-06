//! ADR-0012: nothing that reveals highlight *content* (e.g. "1v3 clutch" implies an enemy
//! count) is shown to the player while a round is live. Highlight clips are saved silently and
//! their notifications are held here until `RoundEnded`/`MatchEnded` (or until no match is
//! live any more).

use csl_contracts::desktop::{ClipSavedNotice, Notice};
use csl_contracts::highlight::Highlight;

/// A UI push that may reveal highlight content.
#[derive(Debug, Clone, PartialEq)]
pub enum Deferred {
    Notice(Notice),
    ClipSaved(Box<ClipSavedNotice>),
    Highlight(Box<Highlight>),
}

#[derive(Debug, Default)]
pub struct RoundGate {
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

    /// `MatchUpdate`: a match is live, possibly in round `round`.
    pub fn match_update(&mut self, round: Option<u32>) -> Vec<Deferred> {
        match round {
            Some(r) if self.last_ended.is_some_and(|e| e >= r) => {
                // Between rounds: round `r` is already over.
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

    /// `RoundEnded`: release everything held so far.
    pub fn round_ended(&mut self, round: u32) -> Vec<Deferred> {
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
        assert!(g.match_update(Some(1)).is_empty());
        assert_eq!(g.offer(n("clutch")), None);
        assert_eq!(g.offer(n("kill")), None);
        // Score updates during the same round keep it closed.
        assert!(g.match_update(Some(1)).is_empty());
        assert_eq!(g.round_ended(1), vec![n("clutch"), n("kill")]);
        // Between rounds the gate is open (late highlights of the ended round).
        assert_eq!(g.offer(n("late")), Some(n("late")));
        // A stale update for the ended round does not close it again.
        assert!(g.match_update(Some(1)).is_empty());
        assert!(!g.is_closed());
        // Next round closes it.
        g.match_update(Some(2));
        assert_eq!(g.offer(n("r2")), None);
        assert_eq!(g.match_over(), vec![n("r2")]);
        assert!(!g.is_closed());
    }

    #[test]
    fn unknown_round_is_treated_as_live() {
        let mut g = RoundGate::default();
        g.match_update(None);
        assert_eq!(g.offer(n("x")), None);
        assert_eq!(g.held(), 1);
        assert_eq!(g.round_ended(3), vec![n("x")]);
    }
}
