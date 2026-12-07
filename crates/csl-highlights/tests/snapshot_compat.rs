//! Snapshot backward compatibility and restore-time config override.
//!
//! `tests/fixtures/snapshot_v1_2026-12-07.json` was written by the engine as of commit
//! `d427dda` (before P-H5 pruning and `restore_with_config` existed). It holds a snapshot taken
//! mid-way through three server timelines plus the highlights that engine finalized when the
//! timelines were continued without a restart. A restored engine must reproduce them exactly.
//!
//! Do not regenerate the fixture: it pins the old layout. For a new layout add a new fixture
//! (`cargo test -p csl-highlights --test snapshot_compat -- --ignored write_fixture`, then
//! rename the file it writes).

use csl_contracts::ids::{MatchId, ServerId};
use csl_contracts::telemetry::{TeamFormat, TelemetryEvent};
use csl_highlights::sim::{Script, Shot, server};
use csl_highlights::{
    DetectedHighlight, EngineConfig, EngineOutput, EngineSnapshot, EngineStateCounts,
    HighlightEngine, IngestMeta, ScrimPolicy, SnapshotError,
};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use uuid::Uuid;

const T0: i64 = 1_800_000_000_000;
/// Individual SteamID64 base (snapshots validate ids on load, ADR-0011).
const P: u64 = 76_561_197_960_265_728;
const A: &[u64] = &[P + 1, P + 2, P + 3, P + 4, P + 5];
const B: &[u64] = &[P + 11, P + 12, P + 13, P + 14, P + 15];
const FIXTURE: &str = "snapshot_v1_2026-12-07.json";

#[derive(Serialize, Deserialize)]
struct Fixture {
    note: String,
    snapshot: serde_json::Value,
    /// Finalized highlights of the continuation (after the snapshot), in output order.
    expected_finalized: Vec<DetectedHighlight>,
}

fn fixture_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

fn fixture_config() -> EngineConfig {
    let mut cfg = EngineConfig::default();
    cfg.ingest.scrim_policy = ScrimPolicy::FreeForAll;
    cfg
}

/// Three servers: (1) a 5v5 match cut mid-round with open highlights, a downed player and
/// events still in the reorder buffer; (2) a free-for-all scrim cut mid-fight; (3) a match
/// that already ended and was finalized (only frontier/dedupe state left).
/// Returns per server `(events, cut)`.
fn timelines() -> Vec<(ServerId, Vec<TelemetryEvent>, usize)> {
    // Server 1.
    let mut s = Script::new(41, T0);
    s.match_started("m1", TeamFormat::FiveVFive, &[("a", A), ("b", B)]);
    s.wait(5_000);
    s.round_started(1);
    s.wait(10_000);
    s.kill_with(
        Some(P + 1),
        P + 11,
        Shot::weapon("rifle.ak", 35.0).headshot(),
    );
    s.wait(2_000);
    s.kill(Some(P + 1), P + 12);
    s.wait(1_500);
    s.down(Some(P + 2), P + 13);
    s.wait(3_000);
    s.kill(Some(P + 14), P + 3);
    s.wait(400);
    let cut1 = s.events.len();
    s.wait(600);
    s.kill(Some(P + 4), P + 13);
    s.wait(2_000);
    s.kill(Some(P + 1), P + 14);
    s.wait(2_500);
    s.kill_with(Some(P + 1), P + 15, Shot::weapon("rifle.bolt", 180.0));
    s.wait(200);
    s.team_eliminated("b");
    s.round_ended(1, Some("a"));
    s.wait(8_000);
    s.round_started(2);
    s.wait(12_000);
    s.kill(Some(P + 11), P + 1);
    s.wait(1_000);
    s.kill(Some(P + 12), P + 2);
    s.wait(30_000);
    s.kill(Some(P + 5), P + 12);
    s.wait(1_000);
    s.round_ended(2, Some("a"));
    s.wait(2_000);
    s.match_ended(Some("a"));
    let tl1 = (server(1), s.events, cut1);

    // Server 2: scrim (no match key).
    let mut s = Script::new(42, T0 + 1_000);
    for (atk, vic) in [(101, 102), (101, 103), (104, 101)] {
        s.wait(2_500);
        s.kill(Some(P + atk), P + vic);
    }
    s.wait(1_000);
    s.kill(Some(P + 104), P + 105);
    let cut2 = s.events.len();
    s.wait(1_500);
    s.kill(Some(P + 104), P + 106);
    s.wait(20_000);
    s.kill(Some(P + 102), P + 104);
    let tl2 = (server(2), s.events, cut2);

    // Server 3: complete match before the snapshot.
    let mut s = Script::new(43, T0 - 3_600_000);
    s.match_started(
        "m3",
        TeamFormat::TwoVTwo,
        &[("a", &[P + 21, P + 22]), ("b", &[P + 31, P + 32])],
    );
    s.round_started(1);
    s.wait(4_000);
    s.kill(Some(P + 21), P + 31);
    s.wait(3_000);
    s.kill(Some(P + 21), P + 32);
    s.team_eliminated("b");
    s.round_ended(1, Some("a"));
    s.wait(1_000);
    s.match_ended(Some("a"));
    let n = s.events.len();
    let tl3 = (server(3), s.events, n);
    vec![tl1, tl2, tl3]
}

/// Deterministic delivery: all servers merged by time, 250 ms latency, a tick before every
/// event (as the backend's periodic tick would).
fn feed(
    e: &mut HighlightEngine,
    parts: &[(ServerId, &[TelemetryEvent])],
    out: &mut Vec<EngineOutput>,
) {
    let mut all: Vec<(ServerId, &TelemetryEvent)> = parts
        .iter()
        .flat_map(|(sid, evs)| evs.iter().map(move |ev| (*sid, ev)))
        .collect();
    all.sort_by_key(|(_, ev)| ev.occurred_at);
    for (sid, ev) in all {
        let rx = ev.occurred_at + 250;
        out.extend(e.tick(rx));
        out.extend(e.ingest(sid, ev, IngestMeta::verified(rx)));
    }
}

fn bind(e: &mut HighlightEngine) {
    e.bind_match_id(server(1), "m1", MatchId(Uuid::from_u128(0xabc1)));
    e.bind_match_id(server(3), "m3", MatchId(Uuid::from_u128(0xabc3)));
}

/// Feeds every timeline up to its cut (server 3 is also flushed).
fn prefix(e: &mut HighlightEngine, tls: &[(ServerId, Vec<TelemetryEvent>, usize)]) {
    bind(e);
    let parts: Vec<(ServerId, &[TelemetryEvent])> = tls
        .iter()
        .map(|(sid, evs, cut)| (*sid, &evs[..*cut]))
        .collect();
    let mut sink = Vec::new();
    feed(e, &parts, &mut sink);
}

/// Continues every timeline after its cut and flushes. Returns the finalized highlights.
fn continuation(
    e: &mut HighlightEngine,
    tls: &[(ServerId, Vec<TelemetryEvent>, usize)],
) -> Vec<DetectedHighlight> {
    let parts: Vec<(ServerId, &[TelemetryEvent])> = tls
        .iter()
        .map(|(sid, evs, cut)| (*sid, &evs[*cut..]))
        .collect();
    let mut out = Vec::new();
    feed(e, &parts, &mut out);
    out.extend(e.tick(T0 + 600_000));
    out.into_iter()
        .filter_map(|o| match o {
            EngineOutput::Finalized(d) => Some(*d),
            _ => None,
        })
        .collect()
}

fn load() -> (EngineSnapshot, Vec<DetectedHighlight>) {
    let raw = std::fs::read_to_string(fixture_path(FIXTURE)).expect("fixture present");
    let f: Fixture = serde_json::from_str(&raw).expect("fixture parses");
    let snap: EngineSnapshot = serde_json::from_value(f.snapshot).expect("old snapshot parses");
    (snap, f.expected_finalized)
}

#[test]
#[ignore = "writes a fixture; run only when adding a new snapshot layout"]
fn write_fixture() {
    let tls = timelines();
    let mut e = HighlightEngine::new(fixture_config()).unwrap();
    prefix(&mut e, &tls);
    let snapshot = serde_json::to_value(e.snapshot()).unwrap();
    let expected_finalized = continuation(&mut e, &tls);
    let f = Fixture {
        note: "csl-highlights EngineSnapshot written by the engine; see tests/snapshot_compat.rs"
            .to_owned(),
        snapshot,
        expected_finalized,
    };
    let path = fixture_path("snapshot_new.json");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, serde_json::to_string_pretty(&f).unwrap() + "\n").unwrap();
    eprintln!("wrote {}", path.display());
}

#[test]
fn old_snapshot_restores_and_continues_identically() {
    let (snap, expected) = load();
    assert!(
        expected.len() >= 3,
        "fixture should cover several highlights: {}",
        expected.len()
    );
    let mut e = HighlightEngine::from_snapshot(snap).expect("old snapshot restores");
    assert_eq!(e.config(), &fixture_config());
    assert!(e.pending_count() > 0, "fixture is mid-match");
    let got = continuation(&mut e, &timelines());
    assert_eq!(got, expected);
}

#[test]
fn old_snapshot_matches_an_uninterrupted_run_of_the_current_engine() {
    let tls = timelines();
    let mut fresh = HighlightEngine::new(fixture_config()).unwrap();
    prefix(&mut fresh, &tls);
    let (_, expected) = load();
    assert_eq!(continuation(&mut fresh, &tls), expected);
}

#[test]
fn old_snapshot_restores_with_an_overriding_config() {
    let (snap, expected) = load();
    // What csl-api does: keep the stored config except an environment override.
    let mut cfg = snap.config().clone();
    cfg.ingest.max_event_age_ms = 30 * 60_000;
    let mut e = HighlightEngine::restore_with_config(snap, cfg.clone()).unwrap();
    assert_eq!(e.config(), &cfg);
    assert_eq!(continuation(&mut e, &timelines()), expected);
}

#[test]
fn restored_config_applies_to_new_events() {
    let stale_event = |e: &mut HighlightEngine| {
        let mut s = Script::new(77, T0 + 60_000);
        s.match_key = Some("m1".to_owned());
        s.kill(Some(P + 2), P + 15);
        let ev = s.events.pop().unwrap();
        // Received 20 min after it happened.
        let before = e.stats().ignored_stale;
        e.ingest(
            server(1),
            &ev,
            IngestMeta::verified(ev.occurred_at + 20 * 60_000),
        );
        e.stats().ignored_stale - before
    };
    let (snap, _) = load();
    assert_eq!(snap.config().ingest.max_event_age_ms, 10 * 60_000);
    let mut kept = HighlightEngine::from_snapshot(snap.clone()).unwrap();
    assert_eq!(stale_event(&mut kept), 1);
    let mut cfg = snap.config().clone();
    cfg.ingest.max_event_age_ms = 60 * 60_000;
    let mut widened = HighlightEngine::restore_with_config(snap, cfg).unwrap();
    assert_eq!(stale_event(&mut widened), 0);
}

#[test]
fn restore_with_config_validates_and_trims() {
    let (snap, _) = load();
    let mut bad = snap.config().clone();
    bad.ingest.max_event_age_ms = 0;
    assert!(matches!(
        HighlightEngine::restore_with_config(snap.clone(), bad),
        Err(SnapshotError::Config(_))
    ));
    let before = HighlightEngine::from_snapshot(snap.clone())
        .unwrap()
        .state_counts();
    assert!(before.dedupe_ids > 6, "{before:?}");
    let mut small = snap.config().clone();
    small.ingest.dedupe_capacity = 2;
    let e = HighlightEngine::restore_with_config(snap, small).unwrap();
    let after = e.state_counts();
    assert_eq!(after.dedupe_ids, 6, "{after:?}");
    assert_eq!(after.pending, before.pending);
}

#[test]
fn old_snapshot_state_is_pruned_after_restore() {
    let (snap, _) = load();
    let mut e = HighlightEngine::from_snapshot(snap).unwrap();
    let c = e.state_counts();
    assert_eq!((c.servers, c.matches, c.scrims), (3, 1, 1), "{c:?}");
    let _ = continuation(&mut e, &timelines());
    // The match ended and server 3 is idle: only the scrim (and its server's ring) remain.
    let c = e.state_counts();
    assert_eq!(
        (c.matches, c.scrims, c.pending, c.buffered),
        (0, 1, 0, 0),
        "{c:?}"
    );
    // Snapshots written before P-H5 carry no activity time: the idle clock starts on the
    // first frontier advance after restore, so the scrim expires 6 h after that.
    let timeout = e.config().ingest.match_idle_timeout_ms;
    e.tick(T0 + 600_000 + timeout + 3_600_000);
    let c = e.state_counts();
    assert_eq!(
        c,
        EngineStateCounts {
            servers: 3,
            ..EngineStateCounts::default()
        }
    );
    assert_eq!(e.stats().expired_matches, 1);
}
