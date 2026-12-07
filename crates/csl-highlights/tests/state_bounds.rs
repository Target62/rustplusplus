//! P-H5: engine state stays bounded on long-running servers, and pruning never changes what
//! is detected.
//!
//! `cargo test -p csl-highlights --release --test state_bounds -- --ignored --nocapture`
//! prints the measurements quoted in `docs/agents/AGENT-04-highlights.md` (T2.18).

use csl_contracts::telemetry::{TeamFormat, TelemetryEvent};
use csl_highlights::sim::generator::{GenConfig, generate};
use csl_highlights::sim::{Rng, Script, server};
use csl_highlights::{
    EngineConfig, EngineOutput, EngineStateCounts, HighlightEngine, IgnoreReason, IngestMeta,
    ScrimPolicy,
};

const P: u64 = 76_561_197_960_265_728;
const T0: i64 = 1_800_000_000_000;
const HOUR: i64 = 3_600_000;

/// `n` synthetic matches played back to back on one server, 60 s apart. Each match's
/// deliveries are returned separately (noisy order and duplicates included).
fn back_to_back(
    format: TeamFormat,
    rounds: u32,
    first_seed: u64,
    n: u64,
    cfg: &EngineConfig,
) -> Vec<Vec<(TelemetryEvent, i64)>> {
    let mut g = GenConfig::new(format);
    g.rounds_to_win = rounds;
    let mut last = i64::MIN;
    let mut out = Vec::new();
    for seed in first_seed..first_seed + n {
        let mut d = generate(seed, &g, cfg).deliveries;
        let first = d.iter().map(|(_, rx)| *rx).min().unwrap_or(0);
        let offset = if last == i64::MIN {
            0
        } else {
            last + 60_000 - first
        };
        for (ev, rx) in &mut d {
            ev.occurred_at += offset;
            *rx += offset;
        }
        last = d.iter().map(|(_, rx)| *rx).max().unwrap_or(last);
        out.push(d);
    }
    out
}

/// Feeds deliveries with a tick every 500 ms of receive time (as the backend does).
struct Driver {
    engine: HighlightEngine,
    next_tick: i64,
    outputs: Vec<EngineOutput>,
}

impl Driver {
    fn new(cfg: EngineConfig) -> Self {
        Self {
            engine: HighlightEngine::new(cfg).unwrap(),
            next_tick: i64::MIN,
            outputs: Vec::new(),
        }
    }

    fn deliver(&mut self, sid: u128, ev: &TelemetryEvent, rx: i64) {
        if rx >= self.next_tick {
            self.outputs.extend(self.engine.tick(rx));
            self.next_tick = rx + 500;
        }
        self.outputs.extend(
            self.engine
                .ingest(server(sid), ev, IngestMeta::verified(rx)),
        );
    }

    fn tick(&mut self, now: i64) {
        self.outputs.extend(self.engine.tick(now));
    }

    fn counts(&self) -> EngineStateCounts {
        self.engine.state_counts()
    }

    fn snapshot_bytes(&self) -> usize {
        serde_json::to_vec(&self.engine.snapshot()).unwrap().len()
    }
}

fn max_counts(a: EngineStateCounts, b: EngineStateCounts) -> EngineStateCounts {
    EngineStateCounts {
        servers: a.servers.max(b.servers),
        matches: a.matches.max(b.matches),
        ended_matches: a.ended_matches.max(b.ended_matches),
        scrims: a.scrims.max(b.scrims),
        players: a.players.max(b.players),
        pending: a.pending.max(b.pending),
        buffered: a.buffered.max(b.buffered),
        dedupe_ids: a.dedupe_ids.max(b.dedupe_ids),
        bound_match_ids: a.bound_match_ids.max(b.bound_match_ids),
        floors: a.floors.max(b.floors),
    }
}

#[test]
fn state_of_ended_matches_is_dropped_across_many_matches() {
    let cfg = EngineConfig::default();
    let servers = 4u128;
    let per_server = 30u64;
    // Merge every server's back-to-back matches into one receive-time-ordered stream.
    let mut stream: Vec<(i64, u128, TelemetryEvent)> = Vec::new();
    for s in 0..servers {
        let first_seed = 1_000 * (s as u64 + 1);
        for m in back_to_back(TeamFormat::EightVEight, 3, first_seed, per_server, &cfg) {
            stream.extend(m.into_iter().map(|(ev, rx)| (rx, s, ev)));
        }
    }
    stream.sort_by_key(|(rx, s, _)| (*rx, *s));
    let mut d = Driver::new(cfg.clone());
    let mut peak = EngineStateCounts::default();
    for (i, (rx, s, ev)) in stream.iter().enumerate() {
        d.deliver(*s, ev, *rx);
        if i % 50 == 0 {
            peak = max_counts(peak, d.counts());
        }
    }
    let end = stream.last().unwrap().0;
    // Live state never exceeds what the concurrent matches need.
    let servers = servers as usize;
    assert!(peak.matches <= 2 * servers, "{peak:?}");
    assert!(peak.players <= 2 * 16 * servers, "{peak:?}");
    assert!(
        peak.dedupe_ids <= cfg.ingest.dedupe_capacity * servers,
        "{peak:?}"
    );
    // Once every match ended and its highlights are final, only the per-server frontier
    // records remain (plus clip floors until they age out).
    d.tick(end + 30_000);
    let c = d.counts();
    assert_eq!(
        c,
        EngineStateCounts {
            servers,
            floors: c.floors,
            ..EngineStateCounts::default()
        },
        "{c:?}"
    );
    d.tick(end + 10 * 60_000);
    assert_eq!(d.counts().floors, 0);
    let st = d.engine.stats();
    assert!(st.finalized > 100, "{st:?}");
    assert_eq!(st.expired_matches, 0);
}

#[test]
fn snapshot_after_a_match_does_not_grow_with_match_count_or_length() {
    let cfg = EngineConfig::default();
    let mut sizes = Vec::new();
    for rounds in [3u32, 13] {
        let mut d = Driver::new(cfg.clone());
        for m in back_to_back(TeamFormat::EightVEight, rounds, 7, 10, &cfg) {
            for (ev, rx) in &m {
                d.deliver(1, ev, *rx);
            }
            let end = m.iter().map(|(_, rx)| *rx).max().unwrap();
            d.tick(end + 30_000);
            assert_eq!(d.counts().dedupe_ids, 0);
            sizes.push(d.snapshot_bytes());
        }
    }
    // Config + counters + one server record: a few KiB whatever happened before.
    let (min, max) = (sizes.iter().min().unwrap(), sizes.iter().max().unwrap());
    assert!(*max < 4_096, "{sizes:?}");
    assert!(max - min < 256, "{sizes:?}");
}

fn unended_match(seed: u64) -> Script {
    let a: Vec<u64> = (1..=8).map(|i| P + i).collect();
    let b: Vec<u64> = (11..=18).map(|i| P + i).collect();
    let mut s = Script::new(seed, T0);
    s.match_started("m", TeamFormat::EightVEight, &[("a", &a), ("b", &b)]);
    s.round_started(1);
    s.wait(5_000);
    s.kill(Some(a[0]), b[0]);
    s.wait(1_000);
    s.down(Some(b[1]), a[1]);
    s
}

#[test]
fn a_match_that_never_ends_expires_after_the_idle_timeout() {
    let cfg = EngineConfig::default();
    let timeout = cfg.ingest.match_idle_timeout_ms;
    let mut s = unended_match(7);
    let mut d = Driver::new(cfg);
    for ev in &s.events {
        d.deliver(1, ev, ev.occurred_at + 250);
    }
    let last = s.now;
    d.tick(last + timeout - 60_000);
    let c = d.counts();
    assert_eq!((c.matches, c.ended_matches, c.pending), (1, 0, 0), "{c:?}");
    // The kill was finalized long before; expiry adds no highlight and no retraction.
    let before = d.outputs.len();
    d.tick(last + timeout + 60_000);
    assert!(d.outputs[before..].is_empty(), "{:?}", &d.outputs[before..]);
    let c = d.counts();
    assert_eq!(
        (c.matches, c.players, c.dedupe_ids, c.bound_match_ids),
        (0, 0, 0, 0),
        "{c:?}"
    );
    assert_eq!(d.engine.stats().expired_matches, 1);
    // A straggler of the expired match is outside any match; a new match works normally.
    s.at(last + timeout + 120_000);
    let straggler = s.kill(Some(P + 2), P + 13);
    let ev = s.events.last().unwrap().clone();
    d.deliver(1, &ev, ev.occurred_at + 250);
    d.tick(ev.occurred_at + 10_000);
    assert!(d.outputs.iter().any(|o| matches!(o,
        EngineOutput::Ignored { event_id, reason: IgnoreReason::OutsideMatch, .. }
            if *event_id == straggler)));
}

#[test]
fn idle_timeout_does_not_fire_while_a_match_is_active() {
    // Same match, one event every 30 min for 12 h: never idle long enough.
    let cfg = EngineConfig::default();
    let mut s = unended_match(8);
    for i in 0..24 {
        s.wait(30 * 60_000);
        s.kill(Some(P + 3 + i % 2), P + 15);
        s.wait(10_000);
        s.revive(P + 15, None);
    }
    let mut d = Driver::new(cfg);
    for ev in &s.events {
        d.deliver(1, ev, ev.occurred_at + 250);
    }
    d.tick(s.now + HOUR);
    assert_eq!(d.counts().matches, 1);
    assert_eq!(d.engine.stats().expired_matches, 0);
}

/// A random free-for-all scrim played in waves of `pool` players (kills, downs, finishes,
/// revives, environment deaths, suicides; gaps up to `max_gap_ms`). Consecutive waves share
/// half their players, so dropped players come back. Each wave ends with two rounds of
/// environment deaths (bleed-outs / leaving the arena), which settles downs and streaks.
fn scrim(
    seed: u64,
    pool: u64,
    waves: u64,
    per_wave: usize,
    max_gap_ms: i64,
) -> Vec<TelemetryEvent> {
    let mut r = Rng::new(seed);
    let mut s = Script::new(seed, T0);
    for w in 0..waves {
        let base = P + 1 + w * pool / 2;
        let pick = |r: &mut Rng| base + r.next_u64() % pool;
        for _ in 0..per_wave {
            s.wait(r.range(200, max_gap_ms));
            let (a, v) = (pick(&mut r), pick(&mut r));
            let roll = r.f64();
            if roll < 0.55 {
                s.kill(Some(a), v);
            } else if roll < 0.8 {
                s.down(Some(a), v);
            } else if roll < 0.9 {
                s.revive(v, Some(a));
            } else if roll < 0.95 {
                s.kill(None, v);
            } else {
                s.kill(Some(v), v);
            }
        }
        for _ in 0..2 {
            for p in base..base + pool {
                s.wait(50);
                s.kill(None, p);
            }
        }
        s.wait(r.range(60_000, 400_000));
    }
    s.events
}

fn ffa(compact_players: usize) -> EngineConfig {
    let mut cfg = EngineConfig::default();
    cfg.ingest.scrim_policy = ScrimPolicy::FreeForAll;
    cfg.ingest.scrim_compact_players = compact_players;
    cfg
}

#[test]
fn scrim_compaction_never_changes_detection() {
    for seed in 0..12u64 {
        // Small pools revisit players (streaks, downs, floors); large pools exercise drops.
        let pool = [6, 20, 60][seed as usize % 3];
        let max_gap = [3_000, 20_000, 90_000][seed as usize / 3 % 3];
        let evs = scrim(seed, pool, 8, 200, max_gap);
        let run = |compact: usize| {
            let mut d = Driver::new(ffa(compact));
            for ev in &evs {
                d.deliver(1, ev, ev.occurred_at + 250);
            }
            let peak = d.counts().players;
            d.tick(evs.last().unwrap().occurred_at + 600_000);
            (d.outputs, d.engine.stats().clone(), peak)
        };
        let (reference, ref_stats, ref_players) = run(usize::MAX);
        // 0 compacts at every frontier advance: the most aggressive setting.
        let (compacted, stats, players) = run(0);
        assert_eq!(compacted, reference, "seed {seed}: outputs differ");
        assert_eq!(stats, ref_stats, "seed {seed}");
        assert!(players <= ref_players);
        if pool >= 20 {
            // Earlier waves were dropped (the reference keeps all 4.5 pools of players).
            assert!(
                players * 2 < ref_players,
                "seed {seed}: compaction dropped too little ({players} vs {ref_players})"
            );
        }
        assert!(
            ref_stats.finalized > 10,
            "seed {seed}: scenario too weak {ref_stats:?}"
        );
    }
}

#[test]
fn scrim_state_plateaus_and_expires() {
    let cfg = ffa(64);
    let timeout = cfg.ingest.match_idle_timeout_ms;
    // A stream of new players for 24 h: one kill every 15 s, never the same pair.
    let mut s = Script::new(9, T0);
    for i in 0..5_760u64 {
        s.wait(15_000);
        s.kill(Some(P + 100_000 + i), P + 200_000 + i);
    }
    let mut d = Driver::new(cfg);
    let mut players = Vec::new();
    for (i, ev) in s.events.iter().enumerate() {
        d.deliver(1, ev, ev.occurred_at + 250);
        if i % 240 == 0 {
            players.push(d.counts().players);
        }
    }
    // Attackers keep a streak for the idle timeout (6 h = 1440 kills), then leave: the
    // count plateaus at about twice that (compaction threshold doubling), not 11 520.
    let late = &players[players.len() / 2..];
    let bound = 2 * (timeout / 15_000) as usize + 64;
    assert!(
        late.iter().all(|p| *p <= bound),
        "{players:?} (bound {bound})"
    );
    assert!(late.iter().max() <= players[..players.len() / 2].iter().max());
    // The session ends once idle, and with it the dedupe ring.
    d.tick(s.now + timeout + HOUR);
    let c = d.counts();
    assert_eq!((c.scrims, c.players, c.dedupe_ids), (0, 0, 0), "{c:?}");
    assert_eq!(d.engine.stats().expired_matches, 1);
    // A later kill starts a fresh session.
    s.wait(timeout + 2 * HOUR);
    s.kill(Some(P + 1), P + 2);
    let ev = s.events.last().unwrap().clone();
    d.deliver(1, &ev, ev.occurred_at + 250);
    d.tick(ev.occurred_at + 600_000);
    assert_eq!(d.counts().scrims, 1);
    assert!(matches!(d.outputs.last(), Some(EngineOutput::Finalized(_))));
}

#[test]
fn repeats_after_the_dedupe_reset_are_still_rejected() {
    let mut s = Script::new(10, T0);
    let a: &[u64] = &[P + 1, P + 2];
    let b: &[u64] = &[P + 11, P + 12];
    s.match_started("m", TeamFormat::TwoVTwo, &[("a", a), ("b", b)]);
    s.round_started(1);
    s.wait(3_000);
    s.kill(Some(P + 1), P + 11);
    s.wait(2_000);
    s.kill(Some(P + 1), P + 12);
    s.team_eliminated("b");
    s.round_ended(1, Some("a"));
    s.match_ended(Some("a"));
    let mut d = Driver::new(EngineConfig::default());
    for ev in &s.events {
        d.deliver(1, ev, ev.occurred_at + 250);
    }
    d.tick(s.now + 60_000);
    assert_eq!(d.counts().dedupe_ids, 0);
    let finalized = d.engine.stats().finalized;
    let processed = d.engine.stats().processed;
    // Replay the whole match (e.g. a plugin backlog resend or a restore replay), soon and
    // much later: every event is rejected, nothing is detected twice.
    for delay in [70_000, 3 * HOUR] {
        let before = d.outputs.len();
        for ev in &s.events {
            d.deliver(1, ev, s.now + delay);
        }
        d.tick(s.now + delay + 60_000);
        for o in &d.outputs[before..] {
            assert!(
                matches!(
                    o,
                    EngineOutput::Ignored {
                        reason: IgnoreReason::Late | IgnoreReason::ClockOutOfRange,
                        ..
                    }
                ),
                "{o:?}"
            );
        }
        assert_eq!(d.outputs.len() - before, s.events.len());
    }
    assert_eq!(d.engine.stats().finalized, finalized);
    assert_eq!(d.engine.stats().processed, processed);
}

// ------------------------------------------------------------------ measurements

#[test]
#[ignore = "measurement; prints numbers"]
fn measure_state_after_matches() {
    let cfg = EngineConfig::default();
    for rounds in [3u32, 13, 50] {
        let ms = back_to_back(TeamFormat::EightVEight, rounds, 0, 20, &cfg);
        let mut d = Driver::new(cfg.clone());
        let mut sizes = Vec::new();
        let mut live_ids = 0;
        for m in &ms {
            for (ev, rx) in m {
                d.deliver(1, ev, *rx);
                live_ids = live_ids.max(d.counts().dedupe_ids);
            }
            let end = m.iter().map(|(_, rx)| *rx).max().unwrap();
            d.tick(end + 30_000);
            sizes.push(d.snapshot_bytes());
        }
        let evs: usize = ms.iter().map(Vec::len).sum::<usize>() / ms.len();
        println!(
            "8v8 rounds_to_win={rounds} (~{evs} deliveries/match, 20 matches back to back): snapshot JSON 30 s after each match end: first {} B, max {} B, last {} B; peak dedupe ids while live {live_ids}; counts after last {:?}",
            sizes[0],
            sizes.iter().max().unwrap(),
            sizes.last().unwrap(),
            d.counts()
        );
    }
}

#[test]
#[ignore = "measurement; prints numbers"]
fn measure_unended_match_and_scrim() {
    let s = unended_match(7);
    let mut d = Driver::new(EngineConfig::default());
    for ev in &s.events {
        d.deliver(1, ev, ev.occurred_at + 250);
    }
    d.tick(T0 + 24 * HOUR);
    println!(
        "unended 8v8 match, 24 h of silence: {:?}, snapshot {} B",
        d.counts(),
        d.snapshot_bytes()
    );

    let mut s = Script::new(8, T0);
    for i in 0..5_000u64 {
        s.wait(15_000);
        s.kill(Some(P + 100_000 + i), P + 200_000 + i);
    }
    let mut d = Driver::new(ffa(64));
    let mut peak = 0;
    for ev in &s.events {
        d.deliver(1, ev, ev.occurred_at + 250);
        peak = peak.max(d.counts().players);
    }
    d.tick(s.now + 600_000);
    println!(
        "scrim, 5000 kills by distinct players over ~21 h: peak players {peak}, at end {:?}, snapshot {} B",
        d.counts(),
        d.snapshot_bytes()
    );
}
