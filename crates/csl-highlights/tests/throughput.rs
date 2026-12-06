//! Ingest throughput benchmark.
//!
//! `cargo test -p csl-highlights --release --test throughput -- --ignored --nocapture`
//!
//! Method: synthetic matches are generated up front (not timed); the timed loop feeds every
//! delivery (noisy order, duplicates included) through `ingest`, calls `tick` every 500 ms
//! of receive time like the backend would, and a final `tick` flushes. Each server gets its
//! own engine-side state; 64 servers run concurrently to model a backend serving
//! many concurrent matches. Reported: delivered events per second (wall clock, one thread).

use csl_contracts::telemetry::{TeamFormat, TelemetryEvent};
use csl_highlights::sim::generator::{GenConfig, generate};
use csl_highlights::sim::server;
use csl_highlights::{EngineConfig, HighlightEngine, IngestMeta};
use std::time::Instant;

fn bench(format: TeamFormat, matches: u64, cfg: &EngineConfig) -> (u64, f64, u64) {
    let g = GenConfig::new(format);
    // (server, event, received_at) interleaved across 64 servers.
    let mut lanes: Vec<Vec<(TelemetryEvent, i64)>> = vec![Vec::new(); 64];
    for seed in 0..matches {
        let mut m = generate(seed, &g, cfg);
        lanes[(seed % 64) as usize].append(&mut m.deliveries);
    }
    // Keep receive times increasing per lane (matches concatenated back to back).
    for lane in &mut lanes {
        let mut offset = 0i64;
        let mut last = i64::MIN;
        for (ev, rx) in lane.iter_mut() {
            if *rx + offset < last {
                offset = last - *rx + 60_000;
                ev.occurred_at += offset;
                *rx += offset;
            } else {
                ev.occurred_at += offset;
                *rx += offset;
            }
            last = *rx;
        }
    }
    // One backend clock: merge all servers' deliveries by receive time.
    let mut stream: Vec<(i64, usize, TelemetryEvent)> = Vec::new();
    for (l, lane) in lanes.into_iter().enumerate() {
        stream.extend(lane.into_iter().map(|(ev, rx)| (rx, l, ev)));
    }
    stream.sort_by_key(|(rx, l, _)| (*rx, *l));
    let total = stream.len() as u64;
    let mut engine = HighlightEngine::new(cfg.clone()).unwrap();
    let mut outputs = 0u64;
    let mut next_tick = i64::MIN;
    let start = Instant::now();
    for (rx, l, ev) in &stream {
        if *rx >= next_tick {
            outputs += engine.tick(*rx).len() as u64;
            next_tick = *rx + 500;
        }
        outputs += engine
            .ingest(server(*l as u128), ev, IngestMeta::verified(*rx))
            .len() as u64;
    }
    outputs += engine.tick(i64::MAX / 4).len() as u64;
    let secs = start.elapsed().as_secs_f64();
    let st = engine.stats();
    // Sanity: the timed work is real processing, not rejection.
    assert_eq!(st.received, total);
    assert_eq!(
        st.ignored_late + st.ignored_clock + st.ignored_unverified,
        0
    );
    assert!(st.processed as f64 > 0.9 * total as f64, "{st:?}");
    assert!(st.finalized > matches * 5, "{st:?}");
    assert_eq!(engine.pending_count(), 0);
    (total, secs, outputs)
}

#[test]
#[ignore = "benchmark; run explicitly with --release --ignored"]
fn ingest_throughput() {
    let cfg = EngineConfig::default();
    let mut quiet = cfg.clone();
    quiet.ingest.emit_provisional = false;
    println!("| format | events | seconds | events/s | events/s (no provisional) |");
    println!("|---|---:|---:|---:|---:|");
    for (f, n) in [
        (TeamFormat::OneVOne, 2_000),
        (TeamFormat::TwoVTwo, 2_000),
        (TeamFormat::FiveVFive, 2_000),
        (TeamFormat::EightVEight, 2_000),
    ] {
        let (events, secs, outputs) = bench(f, n, &cfg);
        assert!(outputs > 0);
        let (_, secs_q, _) = bench(f, n, &quiet);
        println!(
            "| {f:?} | {events} | {secs:.3} | {:.0} | {:.0} |",
            events as f64 / secs,
            events as f64 / secs_q
        );
        assert!(events as f64 / secs > 10_000.0, "throughput regression");
    }
}
