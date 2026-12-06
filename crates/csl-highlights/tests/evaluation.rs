//! Precision/recall over thousands of seeded synthetic matches (1v1/2v2/5v5/8v8, noisy
//! delivery: batching, out-of-order, duplicates, warm-up/post-match events, outsiders,
//! teamkills, suicides, disconnects). Every run also checks the invariants in
//! `sim::eval::check_invariants` (no overlap per player, scores in range, no teamkill credit).
//!
//! `cargo test -p csl-highlights --release --test evaluation -- --nocapture` prints tables.

use csl_contracts::telemetry::TeamFormat;
use csl_highlights::sim::eval::{EvalReport, evaluate};
use csl_highlights::sim::generator::GenConfig;
use csl_highlights::{EngineConfig, FinisherCredit};

const FORMATS: [TeamFormat; 4] = [
    TeamFormat::OneVOne,
    TeamFormat::TwoVTwo,
    TeamFormat::FiveVFive,
    TeamFormat::EightVEight,
];

fn merge(mut a: EvalReport, b: EvalReport) -> EvalReport {
    a.matches += b.matches;
    a.events += b.events;
    a.deliveries += b.deliveries;
    a.highlights += b.highlights;
    for (k, v) in b.per_kind {
        let e = a.per_kind.entry(k).or_default();
        e.labels += v.labels;
        e.labels_found += v.labels_found;
        e.detections += v.detections;
        e.detections_correct += v.detections_correct;
    }
    a.violations.extend(b.violations);
    a
}

fn run(name: &str, cfg: &EngineConfig, per_format: u64, seed_base: u64) -> EvalReport {
    let mut all = EvalReport::default();
    for (i, f) in FORMATS.iter().enumerate() {
        let g = GenConfig::new(*f);
        let r = evaluate(cfg, &g, seed_base + 100_000 * i as u64, per_format);
        println!("== {name} · {f:?} ==\n{r}");
        assert!(
            r.violations.is_empty(),
            "{f:?}: {:?}",
            &r.violations[..r.violations.len().min(5)]
        );
        if *f == TeamFormat::OneVOne {
            assert_eq!(
                r.kind("clutch").detections,
                0,
                "1v1 must never yield clutches"
            );
            assert_eq!(
                r.kind("team_wipe").detections,
                0,
                "1v1 kills are not team wipes"
            );
        }
        all = merge(all, r);
    }
    println!("== {name} · all formats ==\n{all}");
    all
}

fn assert_kind(r: &EvalReport, kind: &str, min_precision: f64, min_recall: f64) {
    let s = r.kind(kind);
    assert!(s.labels > 0, "{kind}: no labels generated");
    assert!(
        s.precision() >= min_precision,
        "{kind}: precision {:.4} < {min_precision}",
        s.precision()
    );
    assert!(
        s.recall() >= min_recall,
        "{kind}: recall {:.4} < {min_recall}",
        s.recall()
    );
}

#[test]
fn default_config_precision_recall() {
    let r = run("default", &EngineConfig::default(), 500, 1_000_000);
    assert_eq!(r.matches, 2_000);
    for kind in ["kill", "multi_kill", "kill_streak", "headshot", "long_shot"] {
        assert_kind(&r, kind, 0.995, 0.99);
    }
    assert_kind(&r, "clutch", 0.99, 0.99);
    assert_kind(&r, "team_wipe", 0.99, 0.99);
    assert_kind(&r, "match_win", 0.999, 0.999);
    // RoundWin is only attached to highlights of that round under the default config (no
    // stand-alone round-win clips), so only its precision is meaningful here.
    assert!(r.kind("round_win").precision() >= 0.999);
}

#[test]
fn emit_everything_config_covers_round_wins() {
    let mut cfg = EngineConfig::default();
    cfg.detection.standalone_round_win = true;
    cfg.scoring.emit_min_score = 0.0;
    let r = run("emit-all", &cfg, 150, 2_000_000);
    assert_kind(&r, "round_win", 0.999, 0.995);
    assert_kind(&r, "kill", 0.995, 0.99);
    assert_kind(&r, "match_win", 0.999, 0.999);
}

#[test]
fn finisher_credit_both_config() {
    let mut cfg = EngineConfig::default();
    cfg.detection.finisher_credit = FinisherCredit::Both;
    let r = run("finisher-both", &cfg, 150, 3_000_000);
    for kind in ["kill", "multi_kill", "kill_streak", "headshot", "long_shot"] {
        assert_kind(&r, kind, 0.99, 0.98);
    }
    assert_kind(&r, "team_wipe", 0.99, 0.98);
}
