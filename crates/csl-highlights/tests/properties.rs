//! Property tests: invariants, determinism and snapshot round-trips over generated matches
//! and over arbitrary (adversarial) event streams.

use csl_contracts::highlight::HighlightKind;
use csl_contracts::ids::SteamId;
use csl_contracts::telemetry::{TeamFormat, TelemetryEvent, TelemetryEventKind};
use csl_highlights::sim::eval::check_invariants;
use csl_highlights::sim::generator::{GenConfig, Noise, SimMatch, generate};
use csl_highlights::sim::{Script, Shot, drive, server};
use csl_highlights::{EngineConfig, EngineOutput, EngineSnapshot, HighlightEngine, IngestMeta};
use proptest::prelude::*;
use std::collections::BTreeMap;

/// (match key, player)
type PlayerKey = (Option<String>, SteamId);

fn format_strategy() -> impl Strategy<Value = TeamFormat> {
    prop_oneof![
        Just(TeamFormat::OneVOne),
        Just(TeamFormat::TwoVTwo),
        Just(TeamFormat::FiveVFive),
        Just(TeamFormat::EightVEight),
    ]
}

fn sim_match(seed: u64, format: TeamFormat, dup: f64, jitter: i64) -> SimMatch {
    let mut g = GenConfig::new(format);
    g.noise = Noise {
        duplicate_rate: dup,
        jitter_ms: jitter,
        ..Noise::default()
    };
    generate(seed, &g, &EngineConfig::default())
}

/// Outputs as JSON (bit-exact comparison including floats).
fn json(outputs: &[EngineOutput]) -> String {
    serde_json::to_string(outputs).unwrap()
}

fn deliver(
    e: &mut HighlightEngine,
    m: &SimMatch,
    range: std::ops::Range<usize>,
) -> Vec<EngineOutput> {
    let mut out = Vec::new();
    for (ev, rx) in &m.deliveries[range] {
        out.extend(e.tick(*rx));
        out.extend(e.ingest(m.server_id, ev, IngestMeta::verified(*rx)));
    }
    out
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 64, ..ProptestConfig::default() })]

    /// Windows ordered and non-overlapping per player, scores within 0..=100, peaks inside
    /// windows, no credit from teamkills — under random noise levels.
    #[test]
    fn generated_matches_satisfy_invariants(
        seed in any::<u64>(),
        format in format_strategy(),
        dup in 0.0f64..0.3,
        jitter in 0i64..800,
    ) {
        let m = sim_match(seed, format, dup, jitter);
        let mut e = HighlightEngine::new(EngineConfig::default()).unwrap();
        let r = drive(&mut e, m.server_id, &m.deliveries, 500);
        let hs = r.finalized();
        let v = check_invariants(&m, &hs);
        prop_assert!(v.is_empty(), "{:?}", v);
        prop_assert_eq!(e.pending_count(), 0);
        if format == TeamFormat::OneVOne {
            let clutch = hs.iter().any(|h| h.highlight.kinds.iter().any(|k|
                matches!(k, HighlightKind::Clutch { .. })));
            prop_assert!(!clutch, "1v1 clutch");
        }
    }

    /// Same inputs -> bit-identical outputs (no clock, no RNG, no hash-order dependence).
    #[test]
    fn engine_is_deterministic(seed in any::<u64>(), format in format_strategy()) {
        let m = sim_match(seed, format, 0.1, 700);
        let run = || {
            let mut e = HighlightEngine::new(EngineConfig::default()).unwrap();
            json(&drive(&mut e, m.server_id, &m.deliveries, 500).outputs)
        };
        prop_assert_eq!(run(), run());
    }

    /// Snapshot -> JSON -> restore at any point yields exactly the uninterrupted outputs.
    #[test]
    fn snapshot_round_trip_is_transparent(
        seed in any::<u64>(),
        format in format_strategy(),
        split_frac in 0.0f64..1.0,
    ) {
        let m = sim_match(seed, format, 0.05, 700);
        let n = m.deliveries.len();
        let split = ((n as f64) * split_frac) as usize;
        let end = m.deliveries.last().map_or(0, |d| d.1) + 600_000;

        let mut a = HighlightEngine::new(EngineConfig::default()).unwrap();
        let mut full = deliver(&mut a, &m, 0..n);
        full.extend(a.tick(end));

        let mut b = HighlightEngine::new(EngineConfig::default()).unwrap();
        let mut parts = deliver(&mut b, &m, 0..split);
        let snap_json = serde_json::to_string(&b.snapshot()).unwrap();
        let snap: EngineSnapshot = serde_json::from_str(&snap_json).unwrap();
        let mut c = HighlightEngine::from_snapshot(snap).unwrap();
        // The restored state serializes identically.
        prop_assert_eq!(serde_json::to_string(&c.snapshot()).unwrap(), snap_json);
        parts.extend(deliver(&mut c, &m, split..n));
        parts.extend(c.tick(end));
        prop_assert_eq!(json(&full), json(&parts));
        prop_assert_eq!(a.stats(), c.stats());
    }

    /// Arbitrary, adversarial event streams never panic and never break output invariants.
    #[test]
    fn arbitrary_streams_are_safe(
        ops in prop::collection::vec((0i64..6_000, 0u8..12, 0usize..8, 0usize..8, any::<bool>(), 0u8..4), 1..250),
        shuffle in prop::collection::vec(0usize..4, 0..250),
    ) {
        // Valid individual SteamID64s: engine snapshots round-trip through serde (ADR-0011).
        const B: u64 = 76_561_198_000_000_000;
        let players: [u64; 8] = [B + 1, B + 2, B + 3, B + 11, B + 12, B + 13, B + 99, B + 1];
        let mut s = Script::new(77, 1_800_000_000_000);
        let mut key = 0u32;
        let mut round = 0u32;
        for (dt, op, a, v, flag, extra) in &ops {
            s.wait(*dt);
            let (pa, pv) = (players[*a], players[*v]);
            let attacker = (*flag || *extra > 0).then_some(pa);
            match op {
                0 => {
                    key += u32::from(*flag);
                    s.match_started(&format!("k{key}"), TeamFormat::Other, &[("a", &[B + 1, B + 2, B + 3]), ("b", &[B + 11, B + 12, B + 13])]);
                }
                1 => { round += 1; s.round_started(round); }
                2 => { s.round_ended(round, Some(if *flag { "a" } else { "b" })); }
                3 | 4 => { s.down_with(attacker, pv, Shot { weapon: Some("rifle.ak".into()), distance_m: Some(f32::from(*extra) * 90.0), headshot: *flag }); }
                5..=7 => { s.kill_with(attacker, pv, Shot { weapon: None, distance_m: if *extra == 3 { Some(f32::NAN) } else { None }, headshot: *flag }); }
                8 => { s.revive(pv, Some(pa)); }
                9 => { s.team_eliminated(if *flag { "a" } else { "zz" }); }
                10 => { if *flag { s.disconnect(pv); } else { s.connect(pv); } }
                _ => { s.match_ended(if *flag { Some("b") } else { None }); }
            }
        }
        // Local shuffles (some beyond the reorder window) and duplicates.
        let mut d: Vec<(TelemetryEvent, i64)> = s.events.iter().map(|e| (e.clone(), e.occurred_at + 300)).collect();
        for (i, k) in shuffle.iter().enumerate() {
            if i + k < d.len() { d.swap(i, i + k); }
            if *k == 3 && i < d.len() { let dup = d[i].clone(); d.push(dup); }
        }
        let mut cfg = EngineConfig::default();
        cfg.ingest.scrim_policy = csl_highlights::ScrimPolicy::FreeForAll;
        let mut e = HighlightEngine::new(cfg).unwrap();
        let r = drive(&mut e, server(9), &d, 700);
        let mut per: BTreeMap<PlayerKey, Vec<(i64, i64)>> = BTreeMap::new();
        for h in r.finalized() {
            let hl = &h.highlight;
            prop_assert!((0.0..=100.0).contains(&hl.score));
            prop_assert!(hl.window.start_ms < hl.window.end_ms);
            prop_assert!(hl.window.duration_ms() <= 90_000);
            prop_assert!(hl.window.start_ms <= hl.peak_ms && hl.peak_ms <= hl.window.end_ms);
            prop_assert!(!hl.kinds.is_empty());
            per.entry((h.match_key.clone(), hl.player)).or_default().push((hl.window.start_ms, hl.window.end_ms));
        }
        for (_, mut w) in per {
            w.sort_unstable();
            for p in w.windows(2) {
                prop_assert!(p[0].1 <= p[1].0, "overlap {:?}", p);
            }
        }
        // Snapshot of an arbitrary state is serializable and restorable.
        let snap = serde_json::to_string(&e.snapshot()).unwrap();
        let back: EngineSnapshot = serde_json::from_str(&snap).unwrap();
        prop_assert!(HighlightEngine::from_snapshot(back).is_ok());
    }
}

#[test]
fn snapshot_rejects_unknown_version() {
    let e = HighlightEngine::new(EngineConfig::default()).unwrap();
    let mut v: serde_json::Value = serde_json::to_value(e.snapshot()).unwrap();
    v["version"] = serde_json::json!(999);
    let snap: EngineSnapshot = serde_json::from_value(v).unwrap();
    assert!(HighlightEngine::from_snapshot(snap).is_err());
}

#[test]
fn snapshot_mid_match_has_pending_state() {
    let m = sim_match(5, TeamFormat::FiveVFive, 0.0, 0);
    let mut e = HighlightEngine::new(EngineConfig::default()).unwrap();
    let mid = m.deliveries.len() / 2;
    let _ = deliver(&mut e, &m, 0..mid);
    let v: serde_json::Value = serde_json::to_value(e.snapshot()).unwrap();
    let servers = v["servers"].as_object().unwrap();
    assert_eq!(servers.len(), 1);
    let s = servers.values().next().unwrap();
    assert!(s["matches"].as_object().is_some_and(|m| !m.is_empty()));
    // SteamIds survive as map keys.
    let _ = TelemetryEventKind::PlayerConnected {
        player: SteamId(1),
        display_name: None,
    };
}
