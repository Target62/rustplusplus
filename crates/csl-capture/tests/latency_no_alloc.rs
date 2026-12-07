//! P-H4: the per-frame encode-latency path ([`LatencyWindow::record`]) and the status summary
//! ([`LatencyWindow::snapshot`]) never touch the heap.
//!
//! A process-global counting allocator (`stats_alloc`, test-only) measures every allocation
//! made between two points. This file is its own test binary with `harness = false` (see
//! Cargo.toml), so no test-harness thread can allocate concurrently and skew the count.

use csl_capture::latency::LatencyWindow;
use stats_alloc::{INSTRUMENTED_SYSTEM, Region, StatsAlloc};
use std::alloc::System;

#[global_allocator]
static GLOBAL: &StatsAlloc<System> = &INSTRUMENTED_SYSTEM;

const S: i64 = 1_000_000;
const T0: i64 = 1_000 * S;

fn main() {
    // Built before measuring: the one allocation is the owner's (here a Box, in the
    // recorder the `Arc<LiveStats>` created once per engine).
    let w = Box::new(LatencyWindow::new());
    w.record(1, T0); // warm-up outside the region

    let region = Region::new(GLOBAL);
    // 60 s at 240 fps: ~14 400 samples, 60 slot rotations (the once-per-second clear), values
    // across the whole range including saturation.
    for i in 0..14_400i64 {
        let latency = match i % 97 {
            0 => u64::MAX,
            1 => 0,
            n => (n as u64) * 1_237,
        };
        w.record(latency, T0 + i * (S / 240));
    }
    let after_record = region.change();

    let h = w.snapshot(T0 + 14_399 * (S / 240));
    w.reset();
    let none = w.snapshot(T0 + 14_399 * (S / 240));
    let total = region.change();

    assert_eq!(
        (after_record.allocations, after_record.reallocations),
        (0, 0),
        "record allocated: {after_record:?}"
    );
    assert_eq!(
        (total.allocations, total.reallocations),
        (0, 0),
        "snapshot/reset allocated: {total:?}"
    );
    let h = h.expect("samples in the window");
    assert!(h.is_consistent() && h.samples > 2_000, "{h:?}");
    assert_eq!(h.max_us, u32::MAX);
    assert_eq!(none, None);
    println!("latency_no_alloc: ok ({h:?}; 0 allocations in 14 400 records + snapshot + reset)");
}
