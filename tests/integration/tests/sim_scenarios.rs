//! Verifies the telemetry simulator itself with an *independent* match-state replay, so that the
//! simulator can be trusted as an oracle for P2 end-to-end tests.

use csl_contracts::PROTOCOL_VERSION;
use csl_contracts::ids::SteamId;
use csl_contracts::telemetry::{
    MAX_BATCH_EVENTS, MAX_SIGNATURE_SKEW_SECS, TelemetryBatch, TelemetryEvent, TelemetryEventKind,
};
use csl_integration_tests::reference::ReferenceIngest;
use csl_integration_tests::sim::{
    Expectation, GroundTruth, INGEST_PATH, Plan, Scenario, SimConfig, plan,
};
use csl_telemetry::signing::{SignatureError, verify};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

const NOW: i64 = 1_796_515_200;

fn cfg() -> SimConfig {
    SimConfig::new(NOW)
}

fn events_of(p: &Plan) -> Vec<TelemetryEvent> {
    p.all_events()
}

// ---------------------------------------------------------------------------- generic

#[test]
fn every_scenario_is_deterministic_and_seed_sensitive() {
    for s in Scenario::ALL {
        let a = plan(s, &cfg());
        let b = plan(s, &cfg());
        assert_eq!(a.requests.len(), b.requests.len(), "{}", s.name());
        for (x, y) in a.requests.iter().zip(&b.requests) {
            assert_eq!(x.body, y.body, "{} body not deterministic", s.name());
            assert_eq!(x.signature, y.signature, "{}", s.name());
        }
    }
    let mut other = cfg();
    other.seed = 99;
    let a = plan(Scenario::Match5v5, &cfg());
    let b = plan(Scenario::Match5v5, &other);
    assert_ne!(a.requests[0].body, b.requests[0].body);
}

#[test]
fn bodies_are_valid_batches_with_protocol_and_server_id() {
    for s in Scenario::ALL {
        let p = plan(s, &cfg());
        assert!(!p.requests.is_empty(), "{}", s.name());
        for r in &p.requests {
            let b: TelemetryBatch = serde_json::from_slice(&r.body)
                .unwrap_or_else(|e| panic!("{} / {}: {e}", s.name(), r.label));
            assert_eq!(b.protocol, PROTOCOL_VERSION);
            assert_eq!(b.server_id.to_string(), cfg().server_id.to_string());
            assert_eq!(b.events.len(), r.event_count);
            if s != Scenario::OversizeBatch {
                assert!(
                    b.events.len() <= MAX_BATCH_EVENTS,
                    "{} / {}",
                    s.name(),
                    r.label
                );
            }
        }
    }
}

#[test]
fn oversize_scenario_exceeds_limit_by_exactly_one() {
    let p = plan(Scenario::OversizeBatch, &cfg());
    assert_eq!(p.requests[0].event_count, MAX_BATCH_EVENTS + 1);
}

#[test]
fn chunking_respects_chunk_size_and_preserves_order() {
    let mut c = cfg();
    c.chunk_size = 7;
    let p = plan(Scenario::Match5v5, &c);
    assert!(p.requests.len() > 3);
    let mut last_seq = 0;
    for r in &p.requests {
        let b: TelemetryBatch = serde_json::from_slice(&r.body).unwrap();
        assert!(b.events.len() <= 7);
        for e in b.events {
            assert!(e.seq > last_seq);
            last_seq = e.seq;
        }
    }
}

// ---------------------------------------------------------------------------- signing

fn verify_req(
    r: &csl_integration_tests::sim::SignedRequest,
    now: i64,
) -> Result<(), SignatureError> {
    verify(&cfg().secret, &r.timestamp, &r.body, &r.signature, now)
}

#[test]
fn well_formed_requests_carry_valid_signatures_and_headers() {
    for s in [
        Scenario::Match1v1,
        Scenario::Match2v2,
        Scenario::Match5v5,
        Scenario::Match8v8,
        Scenario::Clutch,
        Scenario::TeamWipe,
        Scenario::MultiKill,
        Scenario::TeamKill,
        Scenario::Duplicates,
        Scenario::OutOfOrder,
    ] {
        for r in plan(s, &cfg()).requests {
            assert_eq!(
                verify_req(&r, NOW + 5),
                Ok(()),
                "{} / {}",
                s.name(),
                r.label
            );
            let names: Vec<_> = r.headers().iter().map(|(k, _)| *k).collect();
            assert_eq!(
                names,
                ["X-CSL-Server", "X-CSL-Timestamp", "X-CSL-Signature"]
            );
            assert!(r.signature.starts_with("v1="));
            assert!(r.timestamp.parse::<i64>().is_ok());
        }
    }
}

#[test]
fn bad_signature_requests_fail_verification() {
    let p = plan(Scenario::BadSignature, &cfg());
    assert_eq!(p.requests.len(), 3);
    assert_eq!(
        verify_req(&p.requests[0], NOW),
        Err(SignatureError::Mismatch)
    ); // tampered
    assert_eq!(
        verify_req(&p.requests[1], NOW),
        Err(SignatureError::Mismatch)
    ); // wrong secret
    assert_eq!(
        verify_req(&p.requests[2], NOW),
        Err(SignatureError::Malformed)
    ); // v2=
}

#[test]
fn skewed_timestamps_straddle_the_300_second_boundary() {
    let p = plan(Scenario::SkewedTimestamp, &cfg());
    assert_eq!(verify_req(&p.requests[0], NOW), Err(SignatureError::Skew));
    assert_eq!(verify_req(&p.requests[1], NOW), Err(SignatureError::Skew));
    assert_eq!(verify_req(&p.requests[2], NOW), Ok(()));
    let ts: i64 = p.requests[2].timestamp.parse().unwrap();
    assert!((ts - NOW).abs() < MAX_SIGNATURE_SKEW_SECS);
}

/// Known-answer test computed independently with Python `hmac`/`hashlib`:
/// `hmac.new(b'qa-kat-secret', b'1796515200.{"protocol":1,"events":[]}', sha256)`.
#[test]
fn signature_known_answer() {
    let sig = csl_telemetry::signing::sign(
        b"qa-kat-secret",
        "1796515200",
        br#"{"protocol":1,"events":[]}"#,
    );
    assert_eq!(
        sig,
        "v1=988ffb4d42d11e049c99bc143b92a644b0da2d121e25101f76e582305b8aac48"
    );
}

// ---------------------------------------------------------------------------- reference model

#[test]
fn every_scenario_satisfies_its_own_expectations_against_the_reference_model() {
    for s in Scenario::ALL {
        let c = cfg();
        let mut model = ReferenceIngest::new(c.server_id.to_string(), &c.secret);
        for r in plan(s, &c).requests {
            let (status, body) =
                model.handle(NOW, &r.server_header, &r.timestamp, &r.signature, &r.body);
            if let Err(e) = r.expect.check(status, &body) {
                panic!(
                    "{} / {}: {e} (status {status}, body {body})",
                    s.name(),
                    r.label
                );
            }
        }
    }
}

#[test]
fn replay_and_duplicate_expectations_are_not_vacuous() {
    let c = cfg();
    let p = plan(Scenario::Duplicates, &c);
    assert_eq!(
        p.requests[1].expect,
        Expectation::Accepted {
            accepted: 4,
            duplicates: 3
        }
    );
    let mut model = ReferenceIngest::new(c.server_id.to_string(), &c.secret);
    for r in &p.requests {
        model.handle(NOW, &r.server_header, &r.timestamp, &r.signature, &r.body);
    }
    // each event stored exactly once
    let ids: HashSet<_> = model.stored.iter().map(|e| e.event_id).collect();
    assert_eq!(ids.len(), model.stored.len());
    // replay scenario: the model must store only the original 6
    let p = plan(Scenario::ReplayedSeq, &c);
    let mut model = ReferenceIngest::new(c.server_id.to_string(), &c.secret);
    for r in &p.requests {
        model.handle(NOW, &r.server_header, &r.timestamp, &r.signature, &r.body);
    }
    assert_eq!(model.stored.len(), 6);
}

#[test]
fn expectation_check_semantics() {
    let ok = r#"{"accepted":3,"duplicates":1}"#;
    let e = Expectation::Accepted {
        accepted: 3,
        duplicates: 1,
    };
    assert!(e.check(200, ok).is_ok());
    assert!(e.check(202, ok).is_ok());
    assert!(e.check(200, r#"{"accepted":3,"duplicates":0}"#).is_err());
    assert!(e.check(401, ok).is_err());
    assert!(e.check(200, "not json").is_err());
    assert!(Expectation::Unauthorized.check(401, "").is_ok());
    assert!(Expectation::Unauthorized.check(403, "").is_err());
    assert!(Expectation::Rejected.check(413, "").is_ok());
    assert!(Expectation::Rejected.check(500, "").is_err());
    assert!(Expectation::NoneAccepted.check(409, "").is_ok());
    assert!(
        Expectation::NoneAccepted
            .check(200, r#"{"accepted":0,"duplicates":6}"#)
            .is_ok()
    );
    assert!(
        Expectation::NoneAccepted
            .check(200, r#"{"accepted":1,"duplicates":0}"#)
            .is_err()
    );
    assert!(
        Expectation::Unspecified {
            note: String::new()
        }
        .check(500, "")
        .is_ok()
    );
    assert_eq!(INGEST_PATH, "/v1/telemetry/batch");
}

// ---------------------------------------------------------------------------- independent replay

#[derive(Default)]
struct Replay {
    team_of: HashMap<SteamId, String>,
    team_size: HashMap<String, usize>,
    alive: HashMap<String, HashSet<SteamId>>,
    round_deaths: HashMap<String, usize>,
    kills_total: BTreeMap<SteamId, u32>,
    kill_times: HashMap<SteamId, Vec<i64>>,
    teamkills: Vec<(SteamId, SteamId)>,
    wipes: Vec<(String, usize)>,
    clutch_candidates: Vec<(SteamId, usize, u32)>,
    clutches: Vec<(SteamId, usize, u32)>,
    round: u32,
    started: bool,
    ended: bool,
    downed_pending: HashSet<SteamId>,
}

fn replay(events: &[TelemetryEvent]) -> Replay {
    let mut r = Replay::default();
    let mut last_t = i64::MIN;
    let mut last_seq = 0;
    for e in events {
        assert!(
            e.occurred_at >= last_t,
            "time went backwards at seq {}",
            e.seq
        );
        assert!(e.seq > last_seq, "seq not strictly increasing");
        last_t = e.occurred_at;
        last_seq = e.seq;
        assert!(!r.ended, "event after MatchEnded");
        match &e.kind {
            TelemetryEventKind::MatchStarted { teams, format, .. } => {
                assert!(!r.started, "second MatchStarted");
                r.started = true;
                for t in teams {
                    assert_eq!(
                        Some(t.players.len() as u32),
                        format.team_size(),
                        "roster size != format"
                    );
                    r.team_size.insert(t.team_key.clone(), t.players.len());
                    for p in &t.players {
                        assert!(
                            r.team_of.insert(*p, t.team_key.clone()).is_none(),
                            "player on two teams"
                        );
                    }
                }
            }
            TelemetryEventKind::RoundStarted { round } => {
                assert_eq!(*round, r.round + 1, "round numbers must be consecutive");
                r.round = *round;
                r.alive.clear();
                r.round_deaths.clear();
                r.downed_pending.clear();
                for (p, t) in &r.team_of {
                    r.alive.entry(t.clone()).or_default().insert(*p);
                }
            }
            TelemetryEventKind::PlayerDowned {
                attacker, victim, ..
            } => {
                let a = attacker.expect("sim always names the attacker");
                assert!(r.alive[&r.team_of[&a]].contains(&a), "dead attacker");
                assert!(
                    r.alive[&r.team_of[victim]].contains(victim),
                    "downed a dead player"
                );
                r.downed_pending.insert(*victim);
            }
            TelemetryEventKind::PlayerKilled {
                attacker, victim, ..
            } => {
                let a = attacker.expect("sim always names the attacker");
                let (ta, tv) = (r.team_of[&a].clone(), r.team_of[victim].clone());
                assert!(r.alive[&ta].contains(&a), "dead attacker kills");
                assert!(r.alive[&tv].contains(victim), "victim already dead");
                r.alive.get_mut(&tv).unwrap().remove(victim);
                *r.round_deaths.entry(tv.clone()).or_default() += 1;
                r.downed_pending.remove(victim);
                if ta == tv {
                    r.teamkills.push((a, *victim));
                } else {
                    *r.kills_total.entry(a).or_default() += 1;
                    r.kill_times.entry(a).or_default().push(e.occurred_at);
                    // clutch candidate: victim's team... no: attacker's team has exactly 1 alive
                    // *after* a teammate dies; handled below on the victim side.
                }
                // a team with exactly one survivor facing k>=1 enemies is a clutch candidate
                let survivors = &r.alive[&tv];
                if ta != tv && survivors.len() == 1 {
                    let s = *survivors.iter().next().unwrap();
                    let enemies = r.alive[&ta].len();
                    r.clutch_candidates.push((s, enemies, r.round));
                }
            }
            TelemetryEventKind::TeamEliminated { team_key } => {
                assert!(
                    r.alive[team_key].is_empty(),
                    "eliminated while players alive"
                );
                let other = r.team_size.keys().find(|k| *k != team_key).unwrap().clone();
                if r.round_deaths.get(&other).copied().unwrap_or(0) == 0 {
                    r.wipes.push((other, r.team_size[team_key]));
                }
            }
            TelemetryEventKind::RoundEnded {
                round,
                winner_team_key,
            } => {
                assert_eq!(*round, r.round);
                let w = winner_team_key
                    .as_ref()
                    .expect("sim always declares a round winner");
                let loser = r.team_size.keys().find(|k| *k != w).unwrap();
                assert!(
                    r.alive[loser].is_empty(),
                    "round ended but loser still has players"
                );
                assert!(!r.alive[w].is_empty(), "winner has nobody alive");
                // candidate clutches whose player is on the winning team become real clutches
                for (p, k, rd) in &r.clutch_candidates {
                    if *rd == r.round && r.team_of[p] == *w {
                        r.clutches.push((*p, *k, *rd));
                    }
                }
            }
            TelemetryEventKind::MatchEnded { .. } => r.ended = true,
            TelemetryEventKind::PlayerConnected { .. }
            | TelemetryEventKind::PlayerDisconnected { .. }
            | TelemetryEventKind::PlayerRevived { .. } => {}
            TelemetryEventKind::Unknown => panic!("the simulator never emits unknown kinds"),
        }
    }
    assert!(r.started && r.ended, "match must start and end");
    r
}

#[test]
fn full_matches_are_internally_consistent_at_every_format() {
    for (s, size) in [
        (Scenario::Match1v1, 1usize),
        (Scenario::Match2v2, 2),
        (Scenario::Match5v5, 5),
        (Scenario::Match8v8, 8),
    ] {
        for seed in [1u64, 2, 3, 17, 4242] {
            let mut c = cfg();
            c.seed = seed;
            let p = plan(s, &c);
            let ev = events_of(&p);
            assert!(matches!(
                ev.first().unwrap().kind,
                TelemetryEventKind::MatchStarted { .. }
            ));
            assert!(matches!(
                ev.last().unwrap().kind,
                TelemetryEventKind::MatchEnded { .. }
            ));
            let r = replay(&ev);
            assert_eq!(
                r.team_size.values().copied().collect::<Vec<_>>(),
                vec![size, size]
            );
            // at least 2 rounds (best of 3), kills scale with team size
            assert!(r.round >= 2 && r.round <= 3, "rounds={}", r.round);
            assert!(r.kills_total.values().sum::<u32>() as usize >= size * 2);
            // ground truth kills equal independently counted kills
            let truth: BTreeMap<_, _> = p
                .truth
                .iter()
                .filter_map(|t| match t {
                    GroundTruth::Kills { player, count } => Some((*player, *count)),
                    _ => None,
                })
                .collect();
            assert_eq!(truth, r.kills_total, "{} seed {seed}", s.name());
            // all events are in the past and the last one is ~1 s before "now"
            assert!(ev.iter().all(|e| e.occurred_at <= NOW * 1000));
            assert_eq!(ev.last().unwrap().occurred_at, NOW * 1000 - 1000);
            // unique ids
            let ids: BTreeSet<_> = ev.iter().map(|e| e.event_id.0).collect();
            assert_eq!(ids.len(), ev.len());
        }
    }
}

#[test]
fn clutch_scenario_ground_truth_matches_independent_analysis() {
    let p = plan(Scenario::Clutch, &cfg());
    let r = replay(&events_of(&p));
    let truth: Vec<_> = p
        .truth
        .iter()
        .filter_map(|t| match t {
            GroundTruth::Clutch {
                player,
                opponents,
                round,
            } => Some((*player, *opponents as usize, *round)),
            _ => None,
        })
        .collect();
    assert_eq!(truth.len(), 1);
    // The independent analysis finds the same clutch (survivor, 3 opponents, round 1) and no other
    // 1-vs-N situation for alpha's survivor with a different N that was won.
    assert!(
        r.clutches.contains(&truth[0]),
        "{:?} vs {:?}",
        r.clutches,
        truth
    );
    assert_eq!(r.clutches.iter().filter(|c| c.1 == 3).count(), 1);
}

#[test]
fn team_wipe_scenario_has_no_losses_on_the_wiping_team() {
    let p = plan(Scenario::TeamWipe, &cfg());
    let r = replay(&events_of(&p));
    assert_eq!(r.wipes, vec![("t-alpha".to_string(), 5)]);
    assert!(p.truth.contains(&GroundTruth::TeamWipe {
        team_key: "t-alpha".into(),
        team_size: 5,
        round: 1
    }));
}

#[test]
fn multi_kill_scenario_has_four_kills_inside_the_window() {
    let p = plan(Scenario::MultiKill, &cfg());
    let r = replay(&events_of(&p));
    let GroundTruth::MultiKill {
        player,
        count,
        within_ms,
    } = p
        .truth
        .iter()
        .find(|t| matches!(t, GroundTruth::MultiKill { .. }))
        .cloned()
        .expect("multi kill truth")
    else {
        unreachable!()
    };
    let times = &r.kill_times[&player];
    let best = times
        .windows(count as usize)
        .map(|w| w[w.len() - 1] - w[0])
        .min()
        .unwrap();
    assert!(
        best <= within_ms,
        "tightest {count}-kill span {best} ms > {within_ms} ms"
    );
    // and it is *not* a 5-kill streak inside the same window
    assert!(times.windows(5).all(|w| w[4] - w[0] > within_ms));
}

#[test]
fn team_kill_scenario_contains_a_same_team_kill_that_is_not_credited() {
    let p = plan(Scenario::TeamKill, &cfg());
    let r = replay(&events_of(&p));
    assert_eq!(r.teamkills.len(), 1);
    let (att, vic) = r.teamkills[0];
    assert!(p.truth.contains(&GroundTruth::TeamKill {
        attacker: att,
        victim: vic
    }));
    // attacker has exactly one *legitimate* kill
    assert_eq!(r.kills_total[&att], 1);
}

#[test]
fn duplicates_scenario_repeats_exactly_three_events() {
    let p = plan(Scenario::Duplicates, &cfg());
    let b0: TelemetryBatch = serde_json::from_slice(&p.requests[0].body).unwrap();
    let b1: TelemetryBatch = serde_json::from_slice(&p.requests[1].body).unwrap();
    let first: HashSet<_> = b0.events.iter().map(|e| e.event_id).collect();
    let repeated = b1
        .events
        .iter()
        .filter(|e| first.contains(&e.event_id))
        .count();
    assert_eq!(repeated, 3);
}

#[test]
fn out_of_order_scenario_really_is_out_of_order() {
    let p = plan(Scenario::OutOfOrder, &cfg());
    let b0: TelemetryBatch = serde_json::from_slice(&p.requests[0].body).unwrap();
    let seqs: Vec<u64> = b0.events.iter().map(|e| e.seq).collect();
    assert!(
        seqs.windows(2).all(|w| w[0] > w[1]),
        "batch 1 must be strictly descending"
    );
    let b1: TelemetryBatch = serde_json::from_slice(&p.requests[1].body).unwrap();
    let last = b1.events.last().unwrap().seq;
    let max_before_last = b1.events[..b1.events.len() - 1]
        .iter()
        .map(|e| e.seq)
        .max()
        .unwrap();
    assert!(last < max_before_last);
}

#[test]
fn server_mismatch_header_differs_from_body() {
    let p = plan(Scenario::ServerMismatch, &cfg());
    let r = &p.requests[0];
    let b: TelemetryBatch = serde_json::from_slice(&r.body).unwrap();
    assert_ne!(b.server_id.to_string(), r.server_header);
    // signature is still valid: the mismatch is the only defect
    assert_eq!(verify_req(r, NOW), Ok(()));
}
