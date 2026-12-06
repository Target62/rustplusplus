//! Hand-written scenarios with exact expectations.

use csl_contracts::highlight::{HighlightKind, HighlightSource};
use csl_contracts::ids::{MatchId, SteamId};
use csl_contracts::telemetry::{TeamFormat, TelemetryEvent};
use csl_highlights::sim::{DriveResult, Script, Shot, drive, drive_in_order, server};
use csl_highlights::{
    EngineConfig, EngineOutput, FinisherCredit, HighlightEngine, IgnoreReason, IngestMeta,
    ScrimPolicy,
};
use uuid::Uuid;

const T0: i64 = 1_800_000_000_000;
const A: &[u64] = &[1, 2, 3, 4, 5];
const B: &[u64] = &[11, 12, 13, 14, 15];

fn engine() -> HighlightEngine {
    HighlightEngine::new(EngineConfig::default()).unwrap()
}

fn run(s: &Script) -> DriveResult {
    drive_in_order(&mut engine(), server(1), &s.events)
}

fn run_cfg(cfg: EngineConfig, s: &Script) -> DriveResult {
    drive_in_order(
        &mut HighlightEngine::new(cfg).unwrap(),
        server(1),
        &s.events,
    )
}

fn has(d: &csl_highlights::DetectedHighlight, k: &HighlightKind) -> bool {
    d.highlight.kinds.contains(k)
}

fn match_5v5() -> Script {
    let mut s = Script::new(1, T0);
    s.match_started("m1", TeamFormat::FiveVFive, &[("a", A), ("b", B)]);
    s.wait(5_000);
    s.round_started(1);
    s
}

#[test]
fn one_v_four_clutch_with_quad_kill_and_wipe() {
    let mut s = match_5v5();
    s.wait(10_000);
    s.kill(Some(2), 11);
    for (atk, vic) in [(12, 2), (13, 3), (14, 4), (15, 5)] {
        s.wait(3_000);
        s.kill(Some(atk), vic);
    }
    // A1 is alone against B12..B15.
    for (gap, vic) in [(4_000, 12), (3_000, 13), (5_000, 14), (2_000, 15)] {
        s.wait(gap);
        s.kill_with(Some(1), vic, Shot::weapon("rifle.ak", 30.0));
    }
    s.wait(100);
    s.team_eliminated("b");
    s.round_ended(1, Some("a"));
    let r = run(&s);

    let a1 = r.for_player(1);
    assert_eq!(a1.len(), 1, "one clip for the whole clutch: {a1:#?}");
    let h = a1[0];
    assert!(has(h, &HighlightKind::Clutch { opponents: 4 }));
    assert!(has(h, &HighlightKind::MultiKill { count: 4 }));
    assert!(has(h, &HighlightKind::TeamWipe { team_size: 5 }));
    assert!(has(h, &HighlightKind::RoundWin));
    assert_eq!(
        h.highlight.title,
        "Quad kill · 1v4 clutch · Team wipe (5 players)"
    );
    assert!(h.highlight.score > 85.0, "{}", h.highlight.score);
    assert!(h.highlight.window.duration_ms() <= 90_000);
    assert_eq!(h.highlight.round, Some(1));
    assert_eq!(h.match_key.as_deref(), Some("m1"));
    assert_eq!(h.external_ref.as_deref(), Some("8v8gg-m1"));
    assert_eq!(
        h.highlight.source,
        HighlightSource::Telemetry { verified: true }
    );

    // A2 opened the fight 26 s before the wipe: small share of the wipe.
    let a2 = r.for_player(2);
    assert_eq!(a2.len(), 1);
    assert!(has(a2[0], &HighlightKind::TeamWipe { team_size: 5 }));
    assert!(a2[0].highlight.score < h.highlight.score);
    // B players got single kills; no clutch for anyone else.
    assert!(r.finalized().iter().all(|d| {
        d.highlight.player == SteamId(1)
            || !d
                .highlight
                .kinds
                .iter()
                .any(|k| matches!(k, HighlightKind::Clutch { .. }))
    }));
}

#[test]
fn ace_in_8v8_is_one_top_clip() {
    let a: Vec<u64> = (1..=8).collect();
    let b: Vec<u64> = (11..=18).collect();
    let mut s = Script::new(2, T0);
    s.match_started("m8", TeamFormat::EightVEight, &[("a", &a), ("b", &b)]);
    s.round_started(1);
    for v in &b {
        s.wait(3_000);
        s.kill_with(Some(1), *v, Shot::weapon("rifle.ak", 40.0).headshot());
    }
    s.team_eliminated("b");
    s.round_ended(1, Some("a"));
    let r = run(&s);
    let h = r.for_player(1);
    assert_eq!(h.len(), 1);
    let h = h[0];
    assert!(has(h, &HighlightKind::MultiKill { count: 8 }));
    assert!(has(h, &HighlightKind::TeamWipe { team_size: 8 }));
    assert!(has(h, &HighlightKind::KillStreak { count: 8 }));
    assert!(has(h, &HighlightKind::Headshot));
    assert!(h.highlight.score >= 95.0 && h.highlight.score <= 100.0);
    assert_eq!(h.breakdown.score, h.highlight.score);
    // Peak is the last kill of the multi-kill.
    assert_eq!(h.highlight.peak_ms, T0 + 24_000);
}

#[test]
fn eight_v_eight_wipe_outscores_two_v_two_wipe() {
    let score_for = |n: u64, format| {
        let a: Vec<u64> = (1..=n).collect();
        let b: Vec<u64> = (11..=10 + n).collect();
        let mut s = Script::new(3, T0);
        s.match_started("m", format, &[("a", &a), ("b", &b)]);
        s.round_started(1);
        for v in &b {
            s.wait(3_000);
            s.kill(Some(1), *v);
        }
        s.team_eliminated("b");
        let r = run(&s);
        let h = r.for_player(1)[0].breakdown.clone();
        h.components
            .iter()
            .find(|c| matches!(c.kind, HighlightKind::TeamWipe { .. }))
            .unwrap()
            .points
    };
    assert!(score_for(8, TeamFormat::EightVEight) > score_for(2, TeamFormat::TwoVTwo));
}

#[test]
fn trade_kills_credit_both_sides_and_reset_streaks() {
    let mut s = match_5v5();
    s.wait(5_000);
    s.kill(Some(1), 11);
    s.wait(2_000);
    s.kill(Some(12), 1);
    let r = run(&s);
    assert_eq!(r.for_player(1).len(), 1);
    assert_eq!(r.for_player(12).len(), 1);
    assert_eq!(
        r.for_player(1)[0].highlight.kinds,
        vec![HighlightKind::Kill]
    );
    assert_eq!(r.for_player(1)[0].highlight.title, "Kill");
}

#[test]
fn revive_then_redown_credits_only_the_final_downer() {
    let mut s = Script::new(4, T0);
    s.match_started(
        "m2",
        TeamFormat::TwoVTwo,
        &[("a", &[1, 2]), ("b", &[11, 12])],
    );
    s.round_started(1);
    s.wait(10_000);
    s.down(Some(1), 11);
    s.wait(3_000);
    s.revive(11, Some(12));
    s.wait(30_000);
    s.down_with(Some(2), 11, Shot::weapon("rifle.bolt", 300.0).headshot());
    s.wait(10_000);
    s.kill(None, 11); // bled out
    let mut e = engine();
    let r = drive_in_order(&mut e, server(1), &s.events);
    assert!(
        r.for_player(1).is_empty(),
        "revived victim: no credit for A1"
    );
    let a2 = r.for_player(2);
    assert_eq!(a2.len(), 1);
    let h = &a2[0].highlight;
    assert!(h.kinds.contains(&HighlightKind::Kill));
    assert!(h.kinds.contains(&HighlightKind::Headshot));
    assert!(
        h.kinds
            .contains(&HighlightKind::LongShot { distance_m: 300.0 })
    );
    // Clip is centred on the down (the decisive shot), not the bleed-out.
    assert!(h.window.start_ms <= T0 + 43_000 && T0 + 43_000 <= h.window.end_ms);
    assert_eq!(e.stats().credited_eliminations, 1);
}

#[test]
fn finisher_credit_policy() {
    let mut s = Script::new(5, T0);
    s.match_started(
        "m",
        TeamFormat::TwoVTwo,
        &[("a", &[1, 2]), ("b", &[11, 12])],
    );
    s.round_started(1);
    s.wait(10_000);
    s.down(Some(1), 11);
    s.wait(2_000);
    s.kill_with(Some(2), 11, Shot::weapon("pistol.python", 5.0).headshot());
    let r = run(&s);
    assert_eq!(r.for_player(1).len(), 1);
    assert!(
        r.for_player(2).is_empty(),
        "default: finisher gets no credit"
    );

    let mut cfg = EngineConfig::default();
    cfg.detection.finisher_credit = FinisherCredit::Both;
    let r = run_cfg(cfg, &s);
    assert_eq!(r.for_player(1).len(), 1);
    let a2 = r.for_player(2);
    assert_eq!(a2.len(), 1);
    assert_eq!(
        a2[0].highlight.kinds,
        vec![HighlightKind::Kill],
        "no headshot for finishes"
    );
}

#[test]
fn teamkills_suicides_and_environment_never_count() {
    let mut s = match_5v5();
    s.wait(5_000);
    let tk = s.kill_with(Some(1), 2, Shot::weapon("rifle.ak", 10.0).headshot());
    s.wait(5_000);
    s.kill(Some(3), 3); // suicide
    s.wait(5_000);
    s.kill(None, 11); // environment
    let mut e = engine();
    let r = drive_in_order(&mut e, server(1), &s.events);
    assert!(r.finalized().is_empty(), "{:#?}", r.finalized());
    assert!(
        !r.outputs.iter().any(
            |o| matches!(o, EngineOutput::Finalized(d) if d.highlight.event_ids.contains(&tk))
        )
    );
    let st = e.stats();
    assert_eq!(
        (st.teamkills, st.suicides, st.environmental_deaths),
        (1, 1, 1)
    );
    assert_eq!(st.credited_eliminations, 0);
}

#[test]
fn teamkill_of_enemy_downed_player_still_credits_the_downer() {
    let mut s = Script::new(6, T0);
    s.match_started(
        "m",
        TeamFormat::TwoVTwo,
        &[("a", &[1, 2]), ("b", &[11, 12])],
    );
    s.round_started(1);
    s.wait(5_000);
    s.down(Some(1), 11);
    s.wait(2_000);
    s.kill(Some(12), 11); // B12 "mercy-kills" downed teammate
    let r = run(&s);
    assert_eq!(r.for_player(1).len(), 1);
    assert!(r.for_player(12).is_empty());
}

#[test]
fn disconnect_creates_clutch_situation() {
    let mut s = Script::new(7, T0);
    s.match_started(
        "m",
        TeamFormat::TwoVTwo,
        &[("a", &[1, 2]), ("b", &[11, 12])],
    );
    s.round_started(1);
    s.wait(5_000);
    s.disconnect(2);
    s.wait(5_000);
    s.kill(Some(1), 11);
    s.wait(4_000);
    s.kill(Some(1), 12);
    s.team_eliminated("b");
    s.round_ended(1, Some("a"));
    let r = run(&s);
    let h = r.for_player(1);
    assert_eq!(h.len(), 1);
    assert!(has(h[0], &HighlightKind::Clutch { opponents: 2 }));
    assert!(has(h[0], &HighlightKind::MultiKill { count: 2 }));
    assert!(has(h[0], &HighlightKind::TeamWipe { team_size: 2 }));
    // The clip includes the moment the clutch began (the disconnect).
    assert!(h[0].highlight.window.start_ms <= T0 + 5_000);
}

#[test]
fn clutch_fails_on_death_and_is_cancelled_by_revive() {
    // Dies: no clutch.
    let mut s = Script::new(8, T0);
    s.match_started(
        "m",
        TeamFormat::TwoVTwo,
        &[("a", &[1, 2]), ("b", &[11, 12])],
    );
    s.round_started(1);
    s.wait(5_000);
    s.kill(Some(11), 2);
    s.wait(3_000);
    s.kill(Some(1), 11);
    s.wait(3_000);
    s.kill(Some(12), 1);
    s.team_eliminated("a");
    s.round_ended(1, Some("b"));
    let r = run(&s);
    assert!(r.finalized().iter().all(|d| {
        !d.highlight
            .kinds
            .iter()
            .any(|k| matches!(k, HighlightKind::Clutch { .. }))
    }));

    // Revive of the downed teammate cancels the 1v2 situation.
    let mut s = Script::new(9, T0);
    s.match_started(
        "m",
        TeamFormat::TwoVTwo,
        &[("a", &[1, 2]), ("b", &[11, 12])],
    );
    s.round_started(1);
    s.wait(5_000);
    s.down(Some(11), 2);
    s.wait(3_000);
    s.revive(2, Some(1));
    s.wait(3_000);
    s.kill(Some(1), 11);
    s.wait(3_000);
    s.kill(Some(2), 12);
    s.team_eliminated("b");
    s.round_ended(1, Some("a"));
    let r = run(&s);
    assert!(r.finalized().iter().all(|d| {
        !d.highlight
            .kinds
            .iter()
            .any(|k| matches!(k, HighlightKind::Clutch { .. }))
    }));
}

#[test]
fn one_v_one_never_clutches_and_streaks_survive_rounds() {
    let mut s = Script::new(10, T0);
    s.match_started("duel", TeamFormat::OneVOne, &[("a", &[1]), ("b", &[11])]);
    for round in 1..=3 {
        s.wait(10_000);
        s.round_started(round);
        s.wait(20_000);
        s.kill(Some(1), 11);
        s.team_eliminated("b");
        s.round_ended(round, Some("a"));
    }
    s.wait(1_000);
    s.match_ended(Some("a"));
    let r = run(&s);
    let h = r.for_player(1);
    assert_eq!(h.len(), 3, "{h:#?}");
    assert!(
        h.iter()
            .all(|d| has(d, &HighlightKind::Kill) && has(d, &HighlightKind::RoundWin))
    );
    assert!(has(h[2], &HighlightKind::KillStreak { count: 3 }));
    assert!(has(h[2], &HighlightKind::MatchWin));
    assert!(
        r.finalized()
            .iter()
            .all(|d| !d.highlight.kinds.iter().any(|k| matches!(
                k,
                HighlightKind::Clutch { .. } | HighlightKind::TeamWipe { .. }
            )))
    );
    // Final round importance lifts the last kill above the first.
    assert!(h[2].highlight.score > h[0].highlight.score);
    // The loser gets nothing; MatchWin for the winner only.
    assert!(r.for_player(11).is_empty());
}

#[test]
fn deciding_round_scores_higher_with_known_rounds_to_win() {
    let mut cfg = EngineConfig::default();
    cfg.detection.rounds_to_win = Some(2);
    let mut s = Script::new(11, T0);
    s.match_started("m", TeamFormat::OneVOne, &[("a", &[1]), ("b", &[11])]);
    let winners = [(1, 11, "a"), (11, 1, "b"), (1, 11, "a")];
    for (i, (k, v, w)) in winners.iter().enumerate() {
        let round = i as u32 + 1;
        s.wait(30_000);
        s.round_started(round);
        s.wait(10_000);
        s.kill(Some(*k), *v);
        s.round_ended(round, Some(w));
    }
    let r = run_cfg(cfg, &s);
    let h = r.for_player(1);
    assert_eq!(h.len(), 2);
    let (normal, deciding) = (&h[0].breakdown, &h[1].breakdown);
    assert_eq!(normal.importance, csl_highlights::Importance::Normal);
    assert_eq!(
        deciding.importance,
        csl_highlights::Importance::DecidingRound
    );
    assert!(deciding.score > normal.score);
}

#[test]
fn triple_kill_is_debounced_into_one_clip() {
    let mut s = match_5v5();
    s.wait(10_000);
    let t1 = s.now;
    s.kill(Some(1), 11);
    s.wait(4_000);
    s.kill(Some(1), 12);
    s.wait(4_000);
    s.kill(Some(1), 13);
    let last = s.now;
    let mut e = engine();
    let sid = server(1);
    let mut provisional = 0;
    for ev in &s.events {
        for o in e.ingest(sid, ev, IngestMeta::verified(ev.occurred_at + 250)) {
            match o {
                EngineOutput::Provisional(_) => provisional += 1,
                EngineOutput::Finalized(d) => panic!("finalized too early: {d:?}"),
                _ => {}
            }
        }
    }
    // Clock-driven frontier = now − latency(250) − reorder(2000) − grace(5000).
    // B still has players alive -> the wipe hold keeps it open 30 s after the last kill.
    let out = e.tick(last + 30_000 + 7_250 - 1);
    assert!(out.iter().all(|o| !matches!(o, EngineOutput::Finalized(_))));
    let out = e.tick(last + 30_000 + 7_250);
    let fin: Vec<_> = out
        .iter()
        .filter_map(|o| match o {
            EngineOutput::Finalized(d) => Some(d),
            _ => None,
        })
        .collect();
    assert_eq!(fin.len(), 1);
    assert_eq!(
        fin[0].highlight.kinds,
        vec![
            HighlightKind::MultiKill { count: 3 },
            HighlightKind::KillStreak { count: 3 }
        ]
    );
    assert_eq!(fin[0].highlight.title, "Triple kill · 3-kill streak");
    let w = fin[0].highlight.window;
    assert!(w.start_ms < t1 && w.end_ms > last);
    assert!(provisional >= 1);
    // Provisional updates were built from the released (reorder-delayed) events only.
    assert_eq!(e.pending_count(), 0);
}

#[test]
fn duplicates_and_out_of_order_delivery_are_harmless() {
    let mut s = match_5v5();
    s.wait(10_000);
    s.kill(Some(1), 11);
    s.wait(1_000);
    s.kill(Some(1), 12);
    s.wait(800);
    s.kill(Some(1), 13);
    // Deliver: reversed within the 1.8 s burst (< 2 s reorder window), each kill twice.
    let ev = &s.events;
    let n = ev.len();
    let mut d: Vec<(TelemetryEvent, i64)> = ev[..n - 3]
        .iter()
        .map(|e| (e.clone(), e.occurred_at + 200))
        .collect();
    let rx = ev[n - 1].occurred_at + 300;
    for e in ev[n - 3..].iter().rev() {
        d.push((e.clone(), rx));
        d.push((e.clone(), rx + 10));
    }
    let mut e = engine();
    let r = drive(&mut e, server(1), &d, 500);
    let h = r.for_player(1);
    assert_eq!(h.len(), 1);
    assert!(
        h[0].highlight
            .kinds
            .contains(&HighlightKind::MultiKill { count: 3 })
    );
    assert_eq!(e.stats().ignored_duplicate, 3);
    assert_eq!(e.stats().ignored_late, 0);
}

#[test]
fn events_beyond_the_reorder_window_are_late() {
    let mut s = match_5v5();
    s.wait(10_000);
    let early = s.kill(Some(1), 11);
    s.wait(10_000);
    s.kill(Some(2), 12);
    let ev = &s.events;
    let n = ev.len();
    let mut d: Vec<(TelemetryEvent, i64)> = ev[..n - 2]
        .iter()
        .map(|e| (e.clone(), e.occurred_at + 200))
        .collect();
    d.push((ev[n - 1].clone(), ev[n - 1].occurred_at + 200));
    d.push((ev[n - 2].clone(), ev[n - 1].occurred_at + 300)); // 10 s late
    let mut e = engine();
    let r = drive(&mut e, server(1), &d, 500);
    assert!(r.outputs.iter().any(|o| matches!(o,
        EngineOutput::Ignored { event_id, reason: IgnoreReason::Late, .. } if *event_id == early)));
    assert!(r.for_player(1).is_empty());
    assert_eq!(r.for_player(2).len(), 1);
}

#[test]
fn outside_match_and_unknown_players_are_ignored_unless_scrim() {
    let mut s = Script::new(12, T0);
    // Warm-up kills before any match.
    s.push_with_key(
        csl_contracts::telemetry::TelemetryEventKind::PlayerKilled {
            attacker: Some(SteamId(1)),
            victim: SteamId(2),
            weapon: None,
            distance_m: None,
            headshot: false,
        },
        None,
    );
    s.wait(2_000);
    s.match_started("m", TeamFormat::FiveVFive, &[("a", A), ("b", B)]);
    s.round_started(1);
    s.wait(5_000);
    s.kill(Some(1), 99); // victim not on a roster
    let mut e = engine();
    let r = drive_in_order(&mut e, server(1), &s.events);
    assert!(r.finalized().is_empty());
    assert_eq!(e.stats().ignored_outside_match, 1);
    assert_eq!(e.stats().ignored_unknown_player, 1);

    // Scrim policy: a free-for-all session without any MatchStarted.
    let mut s = Script::new(13, T0);
    for v in [2, 3] {
        s.wait(3_000);
        s.push_with_key(
            csl_contracts::telemetry::TelemetryEventKind::PlayerKilled {
                attacker: Some(SteamId(1)),
                victim: SteamId(v),
                weapon: None,
                distance_m: None,
                headshot: false,
            },
            None,
        );
    }
    let mut cfg = EngineConfig::default();
    cfg.ingest.scrim_policy = ScrimPolicy::FreeForAll;
    let r = run_cfg(cfg, &s);
    let h = r.for_player(1);
    assert_eq!(h.len(), 1);
    assert_eq!(
        h[0].highlight.kinds,
        vec![HighlightKind::MultiKill { count: 2 }]
    );
    assert_eq!(h[0].match_key, None);
}

#[test]
fn unverified_events_require_opt_in_and_are_marked() {
    let mut s = match_5v5();
    s.wait(5_000);
    s.kill(Some(1), 11);
    let mut e = engine();
    for ev in &s.events {
        let meta = IngestMeta {
            verified: false,
            received_at_ms: ev.occurred_at,
        };
        let out = e.ingest(server(1), ev, meta);
        assert!(matches!(
            out[..],
            [EngineOutput::Ignored {
                reason: IgnoreReason::Unverified,
                ..
            }]
        ));
    }
    let mut cfg = EngineConfig::default();
    cfg.ingest.accept_unverified = true;
    let mut e = HighlightEngine::new(cfg).unwrap();
    let mut out = Vec::new();
    for ev in &s.events {
        let meta = IngestMeta {
            verified: false,
            received_at_ms: ev.occurred_at + 100,
        };
        out.extend(e.ingest(server(1), ev, meta));
    }
    out.extend(e.tick(s.now + 600_000));
    let fin: Vec<_> = out
        .iter()
        .filter_map(|o| match o {
            EngineOutput::Finalized(d) => Some(d),
            _ => None,
        })
        .collect();
    assert_eq!(fin.len(), 1);
    assert_eq!(
        fin[0].highlight.source,
        HighlightSource::Telemetry { verified: false }
    );
}

#[test]
fn implausible_clocks_are_rejected() {
    let mut s = match_5v5();
    s.wait(5_000);
    s.kill(Some(1), 11);
    let mut e = engine();
    let ev = &s.events[0];
    let out = e.ingest(
        server(1),
        ev,
        IngestMeta::verified(ev.occurred_at - 3_600_000),
    );
    assert!(matches!(
        out[..],
        [EngineOutput::Ignored {
            reason: IgnoreReason::ClockOutOfRange,
            ..
        }]
    ));
}

#[test]
fn long_fights_split_into_bounded_adjacent_clips() {
    // No RoundStarted: implicit round, victims respawn.
    let mut s = Script::new(14, T0);
    s.match_started("m", TeamFormat::FiveVFive, &[("a", A), ("b", B)]);
    for i in 0..25u64 {
        s.wait(8_000);
        s.kill(Some(1), B[(i % 5) as usize]);
    }
    let r = run(&s);
    let mut h: Vec<_> = r
        .for_player(1)
        .iter()
        .map(|d| d.highlight.clone())
        .collect();
    h.sort_by_key(|x| x.window.start_ms);
    assert!(h.len() >= 3, "{}", h.len());
    for x in &h {
        assert!(x.window.duration_ms() <= 90_000);
    }
    for w in h.windows(2) {
        assert!(w[0].window.end_ms <= w[1].window.start_ms, "overlap");
    }
    let kills: u32 = h
        .iter()
        .flat_map(|x| &x.kinds)
        .map(|k| match k {
            HighlightKind::MultiKill { count } => *count,
            HighlightKind::Kill => 1,
            _ => 0,
        })
        .sum();
    assert_eq!(kills, 25, "every kill is in exactly one clip");
}

#[test]
fn team_eliminated_with_downed_players_credits_downers() {
    let mut s = Script::new(15, T0);
    s.match_started(
        "m",
        TeamFormat::TwoVTwo,
        &[("a", &[1, 2]), ("b", &[11, 12])],
    );
    s.round_started(1);
    s.wait(5_000);
    s.down(Some(1), 11);
    s.wait(2_000);
    s.down(Some(2), 12);
    s.wait(1_000);
    s.team_eliminated("b");
    s.round_ended(1, Some("a"));
    let r = run(&s);
    for p in [1, 2] {
        let h = r.for_player(p);
        assert_eq!(h.len(), 1);
        assert!(has(h[0], &HighlightKind::TeamWipe { team_size: 2 }));
        assert!(has(h[0], &HighlightKind::RoundWin));
    }
}

#[test]
fn downs_on_the_winning_side_are_retracted_at_round_end() {
    let mut s = Script::new(16, T0);
    s.match_started(
        "m",
        TeamFormat::TwoVTwo,
        &[("a", &[1, 2]), ("b", &[11, 12])],
    );
    s.round_started(1);
    s.wait(5_000);
    s.down(Some(11), 1); // B11 downs A1 ...
    s.wait(2_000);
    s.kill(Some(2), 11);
    s.wait(2_000);
    s.kill(Some(2), 12); // ... but A wins and A1 gets up.
    s.team_eliminated("b");
    s.round_ended(1, Some("a"));
    let r = run(&s);
    assert!(r.for_player(11).is_empty());
    assert!(has(
        r.for_player(2)[0],
        &HighlightKind::MultiKill { count: 2 }
    ));
}

#[test]
fn match_id_binding_and_standalone_match_win() {
    let mut s = Script::new(17, T0);
    s.match_started(
        "bound",
        TeamFormat::TwoVTwo,
        &[("a", &[1, 2]), ("b", &[11, 12])],
    );
    s.round_started(1);
    s.wait(5_000);
    s.kill(Some(1), 11);
    s.wait(1_000);
    s.kill(Some(1), 12);
    s.round_ended(1, Some("a"));
    s.wait(60_000);
    s.match_ended(Some("a"));
    let mut e = engine();
    let mid = MatchId(Uuid::from_u128(42));
    e.bind_match_id(server(1), "bound", mid);
    let r = drive_in_order(&mut e, server(1), &s.events);
    assert!(
        r.finalized()
            .iter()
            .all(|d| d.highlight.match_id == Some(mid))
    );
    let a2 = r.for_player(2);
    assert_eq!(a2.len(), 1);
    assert_eq!(a2[0].highlight.kinds, vec![HighlightKind::MatchWin]);
    assert_eq!(a2[0].highlight.title, "Match win");
    assert!(r.for_player(11).is_empty());
}

#[test]
fn a_new_match_start_abandons_the_previous_one() {
    let mut s = Script::new(18, T0);
    s.match_started(
        "old",
        TeamFormat::TwoVTwo,
        &[("a", &[1, 2]), ("b", &[11, 12])],
    );
    s.round_started(1);
    s.wait(5_000);
    s.kill(Some(1), 11);
    s.wait(1_000);
    s.match_started(
        "new",
        TeamFormat::TwoVTwo,
        &[("a", &[1, 2]), ("b", &[11, 12])],
    );
    s.wait(5_000);
    s.kill(Some(12), 2);
    let r = run(&s);
    assert_eq!(r.for_player(1).len(), 1);
    assert_eq!(r.for_player(1)[0].match_key.as_deref(), Some("old"));
    assert_eq!(r.for_player(12)[0].match_key.as_deref(), Some("new"));
}

#[test]
fn stale_events_are_counted_and_window_is_configurable() {
    let mut s = match_5v5();
    s.wait(5_000);
    s.kill(Some(1), 11);
    let ev = &s.events[0]; // MatchStarted
    let late_rx = ev.occurred_at + 11 * 60_000; // backlog replay 11 min later

    // Default 10 min window: the MatchStarted is dropped as stale and counted; a future-skew
    // rejection is not counted as stale.
    let mut e = engine();
    let out = e.ingest(server(1), ev, IngestMeta::verified(late_rx));
    assert!(matches!(
        out[..],
        [EngineOutput::Ignored {
            reason: IgnoreReason::ClockOutOfRange,
            ..
        }]
    ));
    assert_eq!((e.stats().ignored_stale, e.stats().ignored_clock), (1, 1));
    e.ingest(
        server(1),
        ev,
        IngestMeta::verified(ev.occurred_at - 3_600_000),
    );
    assert_eq!((e.stats().ignored_stale, e.stats().ignored_clock), (1, 2));

    // A 30 min window accepts the same event.
    let mut cfg = EngineConfig::default();
    cfg.ingest.max_event_age_ms = 30 * 60_000;
    let mut e = HighlightEngine::new(cfg).unwrap();
    e.ingest(server(1), ev, IngestMeta::verified(late_rx));
    assert_eq!((e.stats().ignored_stale, e.stats().accepted), (0, 1));

    // Nonsensical windows are rejected by config validation.
    let mut cfg = EngineConfig::default();
    cfg.ingest.max_event_age_ms = 1_000;
    assert!(HighlightEngine::new(cfg).is_err());
}
