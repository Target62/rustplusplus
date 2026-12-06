//! Replay protection: each server's `seq` values may be accepted at most once.
//!
//! [`SeqGuard`] is deliberately synchronous and storage-agnostic. The in-memory
//! [`InMemorySeqGuard`] keeps a high-water mark plus a 1024-wide bitmap so that late (out of
//! order) events inside the window are still accepted exactly once. The backend (Agent 08)
//! provides a PostgreSQL-backed implementation; the natural mapping is a unique
//! `(server_id, seq)` row insert (`ON CONFLICT DO NOTHING` -> `Duplicate`) with the
//! `TooOld` rule enforced by comparing against `max(seq) - window`. A synchronous trait keeps
//! this crate runtime-free; async backends call it inside `spawn_blocking`/`block_in_place` or
//! wrap their own async function with the same semantics.

use csl_contracts::ids::ServerId;
use csl_contracts::telemetry::{TelemetryBatch, TelemetryEvent};
use std::collections::HashMap;
use std::sync::Mutex;

/// Outcome of presenting a `(server, seq)` pair to the guard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeqOutcome {
    /// Never seen before; now recorded.
    Fresh,
    /// Already recorded; the caller should drop the event (idempotent re-delivery).
    Duplicate,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SeqGuardError {
    /// `seq` is older than the tracking window, so we cannot tell if it was seen. Rejected.
    #[error("seq {seq} is older than the replay window (high-water mark {high})")]
    TooOld { seq: u64, high: u64 },
    /// Backing store failure (database etc.).
    #[error("seq guard storage error: {0}")]
    Storage(String),
}

pub trait SeqGuard: Send + Sync {
    /// Atomically check and record `seq` for `server`.
    fn check_and_record(&self, server: ServerId, seq: u64) -> Result<SeqOutcome, SeqGuardError>;
}

/// Width of the late-event window of [`InMemorySeqGuard`].
pub const WINDOW: u64 = 1024;
const WORDS: usize = (WINDOW / 64) as usize;

#[derive(Debug, Clone)]
struct Window {
    /// Highest accepted seq.
    high: u64,
    /// Bit `i` set  <=>  `high - i` has been accepted.
    bits: [u64; WORDS],
}

impl Window {
    fn new(seq: u64) -> Self {
        let mut bits = [0; WORDS];
        bits[0] = 1;
        Self { high: seq, bits }
    }

    fn shift(&mut self, n: u64) {
        if n >= WINDOW {
            self.bits = [0; WORDS];
            return;
        }
        let ws = (n / 64) as usize;
        let bs = (n % 64) as u32;
        let old = self.bits;
        for i in (0..WORDS).rev() {
            let mut v = 0u64;
            if i >= ws {
                let src = i - ws;
                v = old[src] << bs;
                if bs > 0 && src > 0 {
                    v |= old[src - 1] >> (64 - bs);
                }
            }
            self.bits[i] = v;
        }
    }

    fn check(&mut self, seq: u64) -> Result<SeqOutcome, SeqGuardError> {
        if seq > self.high {
            self.shift(seq - self.high);
            self.high = seq;
            self.bits[0] |= 1;
            return Ok(SeqOutcome::Fresh);
        }
        let off = self.high - seq;
        if off >= WINDOW {
            return Err(SeqGuardError::TooOld {
                seq,
                high: self.high,
            });
        }
        let (w, b) = ((off / 64) as usize, off % 64);
        if self.bits[w] & (1 << b) != 0 {
            Ok(SeqOutcome::Duplicate)
        } else {
            self.bits[w] |= 1 << b;
            Ok(SeqOutcome::Fresh)
        }
    }
}

/// In-process guard. State is lost on restart, so production should use a persistent
/// implementation; this one is for tests, single-node dev setups and as a front cache.
#[derive(Debug, Default)]
pub struct InMemorySeqGuard {
    servers: Mutex<HashMap<ServerId, Window>>,
}

impl InMemorySeqGuard {
    pub fn new() -> Self {
        Self::default()
    }
}

impl SeqGuard for InMemorySeqGuard {
    fn check_and_record(&self, server: ServerId, seq: u64) -> Result<SeqOutcome, SeqGuardError> {
        let mut map = self
            .servers
            .lock()
            .map_err(|_| SeqGuardError::Storage("poisoned lock".into()))?;
        match map.get_mut(&server) {
            Some(w) => w.check(seq),
            None => {
                map.insert(server, Window::new(seq));
                Ok(SeqOutcome::Fresh)
            }
        }
    }
}

/// Result of [`filter_fresh`].
#[derive(Debug, Default)]
pub struct FreshEvents<'a> {
    pub fresh: Vec<&'a TelemetryEvent>,
    pub duplicates: usize,
    /// Events rejected as older than the replay window.
    pub too_old: usize,
}

/// Run every event of an already verified+validated batch through `guard`. Events that are
/// `Fresh` are returned for processing; `Duplicate`s are counted (the HTTP response is
/// `{accepted, duplicates}`); a guard storage error aborts the whole request (retryable 5xx).
pub fn filter_fresh<'a>(
    batch: &'a TelemetryBatch,
    guard: &dyn SeqGuard,
) -> Result<FreshEvents<'a>, SeqGuardError> {
    let mut out = FreshEvents::default();
    for ev in &batch.events {
        match guard.check_and_record(batch.server_id, ev.seq) {
            Ok(SeqOutcome::Fresh) => out.fresh.push(ev),
            Ok(SeqOutcome::Duplicate) => out.duplicates += 1,
            Err(SeqGuardError::TooOld { .. }) => out.too_old += 1,
            Err(e) => return Err(e),
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use csl_contracts::ids::EventId;
    use csl_contracts::telemetry::TelemetryEventKind;

    #[test]
    fn fresh_then_duplicate() {
        let g = InMemorySeqGuard::new();
        let s = ServerId::new();
        assert_eq!(g.check_and_record(s, 1), Ok(SeqOutcome::Fresh));
        assert_eq!(g.check_and_record(s, 1), Ok(SeqOutcome::Duplicate));
        assert_eq!(g.check_and_record(s, 2), Ok(SeqOutcome::Fresh));
        assert_eq!(g.check_and_record(s, 1), Ok(SeqOutcome::Duplicate));
    }

    #[test]
    fn servers_are_independent() {
        let g = InMemorySeqGuard::new();
        let (a, b) = (ServerId::new(), ServerId::new());
        assert_eq!(g.check_and_record(a, 5), Ok(SeqOutcome::Fresh));
        assert_eq!(g.check_and_record(b, 5), Ok(SeqOutcome::Fresh));
    }

    #[test]
    fn late_events_inside_window_accepted_once() {
        let g = InMemorySeqGuard::new();
        let s = ServerId::new();
        assert_eq!(g.check_and_record(s, 100), Ok(SeqOutcome::Fresh));
        assert_eq!(g.check_and_record(s, 90), Ok(SeqOutcome::Fresh));
        assert_eq!(g.check_and_record(s, 90), Ok(SeqOutcome::Duplicate));
        assert_eq!(g.check_and_record(s, 100), Ok(SeqOutcome::Duplicate));
        assert_eq!(g.check_and_record(s, 99), Ok(SeqOutcome::Fresh));
    }

    #[test]
    fn too_old_rejected() {
        let g = InMemorySeqGuard::new();
        let s = ServerId::new();
        assert_eq!(g.check_and_record(s, 5000), Ok(SeqOutcome::Fresh));
        assert_eq!(
            g.check_and_record(s, 5000 - WINDOW),
            Err(SeqGuardError::TooOld {
                seq: 5000 - WINDOW,
                high: 5000
            })
        );
        assert_eq!(
            g.check_and_record(s, 5000 - WINDOW + 1),
            Ok(SeqOutcome::Fresh)
        );
    }

    #[test]
    fn shifting_preserves_history_across_word_boundaries() {
        let g = InMemorySeqGuard::new();
        let s = ServerId::new();
        // Accept a sparse set, then advance by many different strides and check that
        // everything still inside the window is a duplicate and gaps are fresh.
        let mut accepted = vec![];
        let mut high = 10u64;
        for stride in [1u64, 3, 63, 64, 65, 100, 127, 128, 129, 300] {
            high += stride;
            assert_eq!(g.check_and_record(s, high), Ok(SeqOutcome::Fresh));
            accepted.push(high);
        }
        let top = *accepted.last().unwrap();
        for &a in &accepted {
            if top - a < WINDOW {
                assert_eq!(
                    g.check_and_record(s, a),
                    Ok(SeqOutcome::Duplicate),
                    "seq {a}"
                );
            }
        }
        // A gap value within the window is fresh exactly once.
        let gap = top - 5;
        assert!(!accepted.contains(&gap));
        assert_eq!(g.check_and_record(s, gap), Ok(SeqOutcome::Fresh));
        assert_eq!(g.check_and_record(s, gap), Ok(SeqOutcome::Duplicate));
    }

    #[test]
    fn jump_beyond_window_clears_history() {
        let g = InMemorySeqGuard::new();
        let s = ServerId::new();
        assert_eq!(g.check_and_record(s, 1), Ok(SeqOutcome::Fresh));
        assert_eq!(
            g.check_and_record(s, 1 + WINDOW + 10),
            Ok(SeqOutcome::Fresh)
        );
        assert!(matches!(
            g.check_and_record(s, 1),
            Err(SeqGuardError::TooOld { .. })
        ));
    }

    #[test]
    fn model_check_against_hashset() {
        // Deterministic pseudo-random sequence, compared with an exact model.
        let g = InMemorySeqGuard::new();
        let s = ServerId::new();
        let mut seen = std::collections::HashSet::new();
        let mut high: Option<u64> = None;
        let mut x: u64 = 0x9E3779B97F4A7C15;
        for _ in 0..20_000 {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            let base = high.unwrap_or(2000);
            let seq = base.saturating_sub(x % 1200) + (x >> 40) % 40;
            let got = g.check_and_record(s, seq);
            let expect = match high {
                Some(h) if seq <= h && h - seq >= WINDOW => None,
                _ if seen.contains(&seq) => Some(SeqOutcome::Duplicate),
                _ => Some(SeqOutcome::Fresh),
            };
            match expect {
                None => assert!(matches!(got, Err(SeqGuardError::TooOld { .. }))),
                Some(o) => {
                    assert_eq!(got, Ok(o), "seq {seq}");
                    if o == SeqOutcome::Fresh {
                        seen.insert(seq);
                        high = Some(high.map_or(seq, |h| h.max(seq)));
                    }
                }
            }
        }
    }

    #[test]
    fn filter_fresh_counts() {
        let g = InMemorySeqGuard::new();
        let s = ServerId::new();
        let mk = |seq| TelemetryEvent {
            event_id: EventId::new(),
            seq,
            occurred_at: 0,
            match_key: None,
            round: None,
            kind: TelemetryEventKind::RoundStarted { round: 1 },
        };
        let batch = TelemetryBatch {
            protocol: 1,
            server_id: s,
            plugin_version: "t".into(),
            events: vec![mk(1), mk(2), mk(3)],
        };
        let r = filter_fresh(&batch, &g).unwrap();
        assert_eq!((r.fresh.len(), r.duplicates), (3, 0));
        let r = filter_fresh(&batch, &g).unwrap();
        assert_eq!((r.fresh.len(), r.duplicates), (0, 3));
    }
}
