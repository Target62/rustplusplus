//! csl-highlights benchmarks: ingest throughput, per-event latency distribution, memory per
//! live match (resident-set delta (no unsafe allocator hooks) plus exact JSON snapshot size).
//!
//! ```text
//! highlights_bench [matches_per_format=1500]
//! ```
//!
//! Workload: the crate's own synthetic match generator (`sim` feature, labelled synthetic
//! telemetry) with its default noise (reordering, duplicates, jitter), 64 concurrent servers
//! merged by receive time, `tick` every 500 ms of receive time (as the backend does).
//! The timed region contains only `ingest`/`tick` calls; generation is outside it.

use csl_contracts::telemetry::{TeamFormat, TelemetryEvent};
use csl_highlights::sim::generator::{GenConfig, generate};
use csl_highlights::sim::server;
use csl_highlights::{EngineConfig, HighlightEngine, IngestMeta};
use csl_perf::{Dist, host_banner, timer_overhead_ns};
use std::time::Instant;

fn live() -> usize {
    // KiB -> bytes. Resident set, page granularity: use many concurrent matches so the delta is large.
    usize::try_from(csl_perf::rss_kib()).unwrap_or(0) * 1024
}

type Stream = Vec<(i64, usize, TelemetryEvent)>;

fn build_stream(format: TeamFormat, matches: u64, cfg: &EngineConfig) -> Stream {
    let g = GenConfig::new(format);
    let mut lanes: Vec<Vec<(TelemetryEvent, i64)>> = vec![Vec::new(); 64];
    for seed in 0..matches {
        let mut m = generate(seed, &g, cfg);
        lanes[(seed % 64) as usize].append(&mut m.deliveries);
    }
    for lane in &mut lanes {
        let mut offset = 0i64;
        let mut last = i64::MIN;
        for (ev, rx) in lane.iter_mut() {
            if *rx + offset < last {
                offset = last - *rx + 60_000;
            }
            ev.occurred_at += offset;
            *rx += offset;
            last = *rx;
        }
    }
    let mut stream: Stream = Vec::new();
    for (l, lane) in lanes.into_iter().enumerate() {
        stream.extend(lane.into_iter().map(|(ev, rx)| (rx, l, ev)));
    }
    stream.sort_by_key(|(rx, l, _)| (*rx, *l));
    stream
}

fn latency(format: TeamFormat, matches: u64, overhead: f64) {
    let cfg = EngineConfig::default();
    let stream = build_stream(format, matches, &cfg);
    let total = stream.len();
    // Pass 1: per-event latency (each ingest individually timed; tick calls timed separately).
    let mut engine = HighlightEngine::new(cfg.clone()).expect("engine");
    let mut ingest_ns = Vec::with_capacity(total);
    let mut tick_ns = Vec::new();
    let mut next_tick = i64::MIN;
    let mut outputs = 0usize;
    for (rx, l, ev) in &stream {
        if *rx >= next_tick {
            let t = Instant::now();
            outputs += engine.tick(*rx).len();
            tick_ns.push(t.elapsed().as_nanos() as f64);
            next_tick = *rx + 500;
        }
        let t = Instant::now();
        let o = engine.ingest(server(*l as u128), ev, IngestMeta::verified(*rx));
        ingest_ns.push((t.elapsed().as_nanos() as f64 - overhead).max(0.0));
        outputs += o.len();
    }
    outputs += engine.tick(i64::MAX / 4).len();
    let st = engine.stats().clone();
    let d = Dist::of(&mut ingest_ns);
    let dt = Dist::of(&mut tick_ns);
    // Pass 2: throughput with no per-event timers (one stopwatch around the loop).
    let mut engine = HighlightEngine::new(cfg).expect("engine");
    let mut next_tick = i64::MIN;
    let t = Instant::now();
    for (rx, l, ev) in &stream {
        if *rx >= next_tick {
            std::hint::black_box(engine.tick(*rx));
            next_tick = *rx + 500;
        }
        std::hint::black_box(engine.ingest(server(*l as u128), ev, IngestMeta::verified(*rx)));
    }
    std::hint::black_box(engine.tick(i64::MAX / 4));
    let secs = t.elapsed().as_secs_f64();
    println!(
        "{format:?}: {total} events ({matches} matches), processed {} finalized {} outputs {outputs}",
        st.processed, st.finalized
    );
    println!("   ingest latency: {}", d.line("ns"));
    println!(
        "   tick latency (every 500 ms receive time, 64 servers): {}",
        dt.line("ns")
    );
    println!(
        "   throughput (single thread, no per-event timers): {:.0} events/s ({secs:.2} s); implied capacity at p99 latency: {:.0} events/s",
        total as f64 / secs,
        1e9 / d.p99
    );
}

/// Heap bytes held by the engine for N concurrent live matches, mid-match and after the end.
fn memory(format: TeamFormat, rounds: Option<u32>) {
    let cfg = EngineConfig::default();
    let mut g = GenConfig::new(format);
    if let Some(r) = rounds {
        g.rounds_to_win = r;
    }
    let n_servers = 1000usize;
    let matches: Vec<_> = (0..n_servers as u64)
        .map(|s| generate(s, &g, &cfg))
        .collect();
    let mut engine = HighlightEngine::new(cfg).expect("engine");
    let base = live();
    // Feed the first 60 % of each match's deliveries: the match is live (not ended).
    let mut fed = vec![0usize; n_servers];
    let mut max_rx = vec![0i64; n_servers];
    for (i, m) in matches.iter().enumerate() {
        let upto = m.deliveries.len() * 6 / 10;
        for (ev, rx) in &m.deliveries[..upto] {
            std::hint::black_box(engine.ingest(server(i as u128), ev, IngestMeta::verified(*rx)));
            max_rx[i] = max_rx[i].max(*rx);
        }
        fed[i] = upto;
    }
    let mid = live().saturating_sub(base);
    let snap = engine.snapshot();
    let snap_json = serde_json::to_vec(&snap).map_or(0, |v| v.len());
    drop(snap);
    // Finish the matches and flush: state of ended matches should be bounded.
    for (i, m) in matches.iter().enumerate() {
        for (ev, rx) in &m.deliveries[fed[i]..] {
            std::hint::black_box(engine.ingest(server(i as u128), ev, IngestMeta::verified(*rx)));
        }
    }
    std::hint::black_box(engine.tick(i64::MAX / 4));
    let after_json = serde_json::to_vec(&engine.snapshot()).map_or(0, |v| v.len());
    let evs = matches.iter().map(|m| m.deliveries.len()).sum::<usize>() / n_servers;
    println!(
        "{format:?} rounds_to_win={}: {n_servers} concurrent live matches (~{evs} deliveries each, fed 60 %): RSS delta {:.1} KiB total = {:.1} KiB/match; JSON snapshot mid-match {:.1} KiB/match; JSON snapshot after all matches ended + flush {:.1} KiB/match",
        g.rounds_to_win,
        mid as f64 / 1024.0,
        mid as f64 / 1024.0 / n_servers as f64,
        snap_json as f64 / 1024.0 / n_servers as f64,
        after_json as f64 / 1024.0 / n_servers as f64
    );
}

fn main() {
    host_banner();
    let a: Vec<String> = std::env::args().collect();
    if a.get(1).map(String::as_str) == Some("mem") {
        // One configuration per process, so freed memory of an earlier case cannot be reused
        // and hide the RSS delta: `highlights_bench mem <1v1|5v5|8v8> [rounds_to_win]`.
        let f = match a.get(2).map(String::as_str) {
            Some("1v1") => TeamFormat::OneVOne,
            Some("5v5") => TeamFormat::FiveVFive,
            _ => TeamFormat::EightVEight,
        };
        memory(f, a.get(3).and_then(|r| r.parse().ok()));
        return;
    }
    let n: u64 = std::env::args()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(1500);
    let overhead = timer_overhead_ns();
    println!("# timer overhead {overhead:.0} ns subtracted per ingest");
    println!("## ingest latency / throughput");
    for f in [
        TeamFormat::OneVOne,
        TeamFormat::FiveVFive,
        TeamFormat::EightVEight,
    ] {
        latency(f, n, overhead);
    }
    println!(
        "## memory per live match (RSS delta over 1000 concurrent matches; JSON snapshot size is exact)"
    );
    for f in [
        TeamFormat::OneVOne,
        TeamFormat::FiveVFive,
        TeamFormat::EightVEight,
    ] {
        memory(f, None);
    }
    for r in [7, 13, 25, 50] {
        memory(TeamFormat::EightVEight, Some(r));
    }
}
