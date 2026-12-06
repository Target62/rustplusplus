//! QA highlight oracle checks (no services needed):
//!
//! 1. The oracle reproduces the simulator's scripted ground truth (clutch, team wipe,
//!    multi-kill, teamkill), so the oracle and the simulator agree with each other.
//! 2. Offline cross-validation: the `csl-highlights` engine, driven exactly like the backend
//!    drives it (per-batch ingest with the receive time, periodic `tick`), meets the crate's
//!    precision/recall targets against the oracle on QA's scenarios. T2.6's end-to-end test
//!    (`e2e_server_pipeline.rs`) repeats the comparison through the real HTTP pipeline.

use csl_contracts::highlight::Highlight;
use csl_contracts::ids::ServerId;
use csl_contracts::telemetry::{TelemetryBatch, TelemetryEvent};
use csl_highlights::{EngineConfig, EngineOutput, HighlightEngine, IngestMeta};
use csl_integration_tests::oracle::{
    FAMILIES, Kind, Label, MatchLabels, detections, label_match, rounds_of, score, targets,
};
use csl_integration_tests::sim::{GroundTruth, Plan, Scenario, SimConfig, plan};

const NOW: i64 = 1_796_515_200;

fn cfg(seed: u64, key: &str) -> SimConfig {
    let mut c = SimConfig::new(NOW);
    c.seed = seed;
    c.match_key = key.into();
    c
}

fn labels_of(p: &Plan) -> MatchLabels {
    label_match(&p.all_events())
}

fn has(labels: &[Label], player: u64, kind: Kind, round: u32) -> bool {
    labels
        .iter()
        .any(|l| l.player.0 == player && l.kind == kind && l.round == Some(round) && !l.ambiguous)
}

#[test]
fn oracle_reproduces_scripted_ground_truth() {
    for s in [Scenario::Clutch, Scenario::TeamWipe, Scenario::MultiKill] {
        let p = plan(s, &cfg(1, s.name()));
        let m = labels_of(&p);
        assert_eq!(m.match_key, s.name());
        for t in &p.truth {
            match t {
                GroundTruth::Clutch {
                    player,
                    opponents,
                    round,
                } => assert!(
                    has(&m.labels, player.0, Kind::Clutch(*opponents), *round),
                    "{}: clutch {t:?} not labelled: {:#?}",
                    s.name(),
                    m.labels
                ),
                GroundTruth::MultiKill { player, count, .. } => assert!(
                    has(&m.labels, player.0, Kind::MultiKill(*count), 1),
                    "{}: {t:?} not labelled",
                    s.name()
                ),
                GroundTruth::TeamWipe {
                    team_key,
                    team_size,
                    round,
                } => {
                    let members = m.teams.get(team_key).expect("team on roster");
                    assert!(
                        m.labels.iter().any(|l| members.contains(&l.player)
                            && l.kind == Kind::TeamWipe(*team_size)
                            && l.round == Some(*round)),
                        "{}: {t:?} not labelled",
                        s.name()
                    );
                }
                GroundTruth::Kills { .. } | GroundTruth::TeamKill { .. } => {}
            }
        }
    }
    // Teamkill: recorded, never credited.
    let p = plan(Scenario::TeamKill, &cfg(1, "tk"));
    let m = labels_of(&p);
    assert_eq!(m.teamkills.len(), 1);
    let (tk_attacker, _) = m.teamkills[0];
    assert!(
        !m.labels
            .iter()
            .any(|l| l.player == tk_attacker && matches!(l.kind, Kind::MultiKill(_))),
        "teamkill must not extend a multi-kill"
    );
    // 1v1 never yields clutches or wipes.
    let p = plan(Scenario::Match1v1, &cfg(3, "1v1"));
    let m = labels_of(&p);
    assert!(
        !m.labels
            .iter()
            .any(|l| matches!(l.kind, Kind::Clutch(_) | Kind::TeamWipe(_))),
        "{:?}",
        m.labels
    );
}

fn take(outs: Vec<EngineOutput>, found: &mut Vec<Highlight>) {
    for o in outs {
        if let EngineOutput::Finalized(d) = o {
            found.push(d.highlight);
        }
    }
}

fn drain(engine: &mut HighlightEngine, from: i64, found: &mut Vec<Highlight>) {
    let mut now = from;
    while now < from + 180_000 {
        now += 250;
        take(engine.tick(now), found);
    }
    assert_eq!(engine.pending_count(), 0, "engine still holds highlights");
}

/// Burst replay, exactly what the T2.6 end-to-end test does through HTTP: every signed request
/// of the plan is ingested at its signature timestamp (the whole match arrives within seconds,
/// events are backdated), one engine per game server, then `tick` every 250 ms.
fn run_engine_burst(p: &Plan) -> Vec<Highlight> {
    let mut engine = HighlightEngine::new(EngineConfig::default()).expect("default config");
    let mut found = Vec::new();
    let mut last_rx = 0;
    for r in &p.requests {
        let Ok(b) = serde_json::from_slice::<TelemetryBatch>(&r.body) else {
            continue;
        };
        let rx: i64 = r.timestamp.parse::<i64>().expect("timestamp") * 1000;
        last_rx = last_rx.max(rx);
        let mut evs: Vec<&TelemetryEvent> = b.events.iter().collect();
        evs.sort_by_key(|e| e.seq);
        for e in evs {
            take(
                engine.ingest(b.server_id, e, IngestMeta::verified(rx)),
                &mut found,
            );
        }
    }
    drain(&mut engine, last_rx, &mut found);
    found
}

/// Live delivery, as a plugin flushing every second would send it: events arrive about 1.15 s
/// after they happen, `tick` every 250 ms of wall clock in between.
fn run_engine_live(p: &Plan) -> Vec<Highlight> {
    let mut engine = HighlightEngine::new(EngineConfig::default()).expect("default config");
    let mut found = Vec::new();
    let mut events = p.all_events();
    events.sort_by_key(|e| e.seq);
    let server = ServerId::new();
    let mut i = 0;
    let mut now = events.first().map_or(0, |e| e.occurred_at);
    while i < events.len() {
        now += 250;
        take(engine.tick(now), &mut found);
        while i < events.len() && events[i].occurred_at + 1_150 <= now {
            take(
                engine.ingest(server, &events[i], IngestMeta::verified(now)),
                &mut found,
            );
            i += 1;
        }
    }
    drain(&mut engine, now, &mut found);
    found
}

fn duration_ms(p: &Plan) -> i64 {
    let ev = p.all_events();
    let first = ev.iter().map(|e| e.occurred_at).min().unwrap_or(0);
    let last = ev.iter().map(|e| e.occurred_at).max().unwrap_or(0);
    last - first
}

/// QA scenario set: the scripted highlight scenarios plus seeded full matches of every format.
fn scenarios() -> Vec<Plan> {
    let mut plans = Vec::new();
    for s in [
        Scenario::Clutch,
        Scenario::TeamWipe,
        Scenario::MultiKill,
        Scenario::TeamKill,
    ] {
        plans.push(plan(s, &cfg(1, s.name())));
    }
    for seed in 1..=12 {
        for s in [
            Scenario::Match2v2,
            Scenario::Match5v5,
            Scenario::Match8v8,
            Scenario::Match1v1,
        ] {
            plans.push(plan(s, &cfg(seed, &format!("{}-{seed}", s.name()))));
        }
    }
    plans
}

fn evaluate(name: &str, plans: &[Plan], run: fn(&Plan) -> Vec<Highlight>) {
    let mut labels = Vec::new();
    let mut dets = Vec::new();
    let mut highlights = 0usize;
    for p in plans {
        let events = p.all_events();
        let m = label_match(&events);
        let hs = run(p);
        highlights += hs.len();
        // No highlight may credit its own player's teamkill.
        for (attacker, ev) in &m.teamkills {
            assert!(
                !hs.iter()
                    .any(|h| h.player == *attacker && h.event_ids.contains(ev)),
                "{}: teamkill credited",
                m.match_key
            );
        }
        // Invariants: score range, peak in window.
        for h in &hs {
            assert!((0.0..=100.0).contains(&h.score), "{h:?}");
            assert!(h.window.start_ms <= h.peak_ms && h.peak_ms <= h.window.end_ms);
        }
        dets.extend(detections(&m.match_key, &hs, &rounds_of(&events)));
        labels.extend(m.labels);
    }
    let s = score(&labels, &dets);
    println!(
        "{name}: engine vs QA oracle, {} matches, {highlights} highlights\n{s}",
        plans.len()
    );
    let mut failures = Vec::new();
    for f in FAMILIES {
        let fs = s.family(f);
        let (p, r) = targets(f);
        if fs.precision() < p || fs.recall() < r {
            failures.push(format!(
                "{f}: precision {:.4} (>= {p}) recall {:.4} (>= {r})\nFP: {:#?}\nmisses: {:#?}",
                fs.precision(),
                fs.recall(),
                fs.false_positives,
                fs.misses
            ));
        }
        // Every family must be exercised (non-vacuous run).
        if fs.labels == 0 {
            failures.push(format!("{f}: no labels"));
        }
    }
    assert!(failures.is_empty(), "{name}:\n{}", failures.join("\n"));
}

#[test]
fn engine_meets_targets_live_delivery() {
    evaluate("live delivery", &scenarios(), run_engine_live);
}

#[test]
fn engine_meets_targets_burst_replay() {
    // Burst replay backdates events; matches longer than the engine's `max_event_age_ms`
    // (10 min) lose their `MatchStarted` (see `burst_replay_of_an_old_match_start_drops_it`).
    let plans: Vec<Plan> = scenarios()
        .into_iter()
        .filter(|p| duration_ms(p) < 9 * 60_000)
        .collect();
    assert!(plans.len() >= 45, "{}", plans.len());
    evaluate("burst replay", &plans, run_engine_burst);
}

/// Characterises an engine limit (documented, not a bug): a match whose `MatchStarted` arrives
/// more than `max_event_age_ms` (10 min) after it happened yields no highlights at all, although
/// the backend acknowledges and stores every event. Relevant for plugins that buffer telemetry
/// through a long outage.
#[test]
fn burst_replay_of_an_old_match_start_drops_it() {
    let p = plan(Scenario::Match8v8, &cfg(3, "match-8v8-3"));
    assert!(duration_ms(&p) > 10 * 60_000);
    assert!(run_engine_burst(&p).is_empty());
    assert!(!run_engine_live(&p).is_empty());
}
