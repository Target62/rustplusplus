//! P-H4: rolling encode-latency histogram ([`RecorderStatus::encode_latency_histogram`]).
//!
//! [`LatencyWindow`] is a fixed-size, allocation-free, lock-free histogram fed once per encoded
//! frame by the capture thread and summarised on demand by the engine thread.
//!
//! * **Buckets:** log-linear, 16 sub-buckets per power of two. Values 0..16 µs have exact
//!   buckets; above that a bucket spans at most 1/16 of its lower bound. A percentile is
//!   reported as its bucket's upper bound clamped to the exact maximum, so it is never below
//!   the true nearest-rank value and at most 1/16 (or 1 µs) above it. 464 buckets cover the
//!   whole `u32` µs range; larger values saturate at `u32::MAX`.
//! * **Window:** a ring of [`SLOTS`] one-second slots, each tagged with the capture-clock
//!   second it holds. A summary at time `now` merges the slots of the last
//!   [`ENCODE_LATENCY_WINDOW_MS`] plus the current partial second, i.e. 10–11 s, as the
//!   contract allows. Reading never resets anything: every reader sees the same rolling view.
//! * **Hot path ([`LatencyWindow::record`]):** a bucket index from `leading_zeros`, a slot tag
//!   compare, and three relaxed/release load+store pairs on atomics. No allocation, no lock,
//!   no read-modify-write instruction (single writer). Once per second the writer clears the
//!   slot it moves into (464 stores).
//! * **Reader ([`LatencyWindow::snapshot`]):** per slot, a seqlock-style read: tag (acquire),
//!   counts and max, fence, tag again; a slot being rotated by the writer meanwhile is skipped
//!   (it is the oldest one, about to leave the window anyway). Stack only, ~6 KB.
//!
//! # Single writer
//! `record` must be called from one thread at a time (the capture thread; generations are
//! joined before the next starts). Concurrent writers are memory-safe but may lose counts.
//! `reset` is meant for when no writer runs (before the capture thread starts).
//!
//! [`RecorderStatus::encode_latency_histogram`]: csl_contracts::recorder::RecorderStatus::encode_latency_histogram

use csl_contracts::recorder::{ENCODE_LATENCY_WINDOW_MS, LatencyHistogram};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering, fence};

/// Sub-buckets per power of two (relative resolution 1/16).
const SUB_BITS: u32 = 4;
const SUB: u32 = 1 << SUB_BITS;
/// Values below `SUB` get one exact bucket each; then 16 per power of two up to 2^32.
pub const BUCKETS: usize = (SUB + (32 - SUB_BITS) * SUB) as usize;
/// One-second slots: the 10 s window plus the current partial second.
pub const SLOTS: usize = (ENCODE_LATENCY_WINDOW_MS / 1_000) as usize + 1;
const SLOT_US: i64 = 1_000_000;
/// Window length in whole slots before the current one.
const WINDOW_SLOTS: u64 = (ENCODE_LATENCY_WINDOW_MS / 1_000) as u64;
/// Tag of a slot that holds nothing (never a real second: seconds are `now_us / 1e6`).
const EMPTY: u64 = u64::MAX;

/// Bucket of `v` (µs).
#[inline]
pub fn bucket_of(v: u32) -> usize {
    if v < SUB {
        return v as usize;
    }
    let e = 31 - v.leading_zeros(); // floor(log2 v), >= SUB_BITS
    let shift = e - SUB_BITS;
    let sub = (v >> shift) & (SUB - 1);
    (SUB + shift * SUB + sub) as usize
}

/// Largest value (µs, inclusive) that falls in bucket `b`.
#[inline]
pub fn bucket_upper_bound(b: usize) -> u32 {
    let b = b as u32;
    if b < SUB {
        return b;
    }
    let shift = (b - SUB) / SUB;
    let sub = (b - SUB) % SUB;
    // (16 + sub + 1) << shift is at most 32 << 27 = 2^32: compute in u64.
    ((u64::from(SUB + sub + 1) << shift) - 1) as u32
}

struct Slot {
    /// Capture-clock second (`now_us / 1e6`) the counts belong to, or [`EMPTY`].
    second: AtomicU64,
    max: AtomicU32,
    counts: [AtomicU32; BUCKETS],
}

impl Slot {
    fn new() -> Self {
        Self {
            second: AtomicU64::new(EMPTY),
            max: AtomicU32::new(0),
            counts: std::array::from_fn(|_| AtomicU32::new(0)),
        }
    }
}

/// Rolling per-second latency histogram; see the module docs.
pub struct LatencyWindow {
    slots: [Slot; SLOTS],
}

impl Default for LatencyWindow {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for LatencyWindow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LatencyWindow")
            .field("slots", &SLOTS)
            .field("buckets", &BUCKETS)
            .finish_non_exhaustive()
    }
}

fn second_of(now_us: i64) -> u64 {
    (now_us.max(0) / SLOT_US) as u64
}

impl LatencyWindow {
    pub fn new() -> Self {
        Self {
            slots: std::array::from_fn(|_| Slot::new()),
        }
    }

    /// Record one sample of `latency_us`, measured (completed) at capture-clock time `now_us`.
    /// Hot path: no allocation, no lock. Single writer (see the module docs).
    #[inline]
    pub fn record(&self, latency_us: u64, now_us: i64) {
        let v = u32::try_from(latency_us).unwrap_or(u32::MAX);
        let second = second_of(now_us);
        let slot = &self.slots[(second % SLOTS as u64) as usize];
        if slot.second.load(Ordering::Relaxed) != second {
            self.rotate(slot, second);
        }
        // Max before the count (release): a reader that sees the count also sees this max,
        // so a reported percentile never exceeds the reported maximum's bucket.
        if v > slot.max.load(Ordering::Relaxed) {
            slot.max.store(v, Ordering::Relaxed);
        }
        let c = &slot.counts[bucket_of(v)];
        c.store(
            c.load(Ordering::Relaxed).saturating_add(1),
            Ordering::Release,
        );
    }

    /// Move `slot` to `second`: seqlock write (invalidate, clear, publish).
    #[cold]
    fn rotate(&self, slot: &Slot, second: u64) {
        slot.second.store(EMPTY, Ordering::Relaxed);
        fence(Ordering::Release);
        slot.max.store(0, Ordering::Relaxed);
        for c in &slot.counts {
            c.store(0, Ordering::Relaxed);
        }
        slot.second.store(second, Ordering::Release);
    }

    /// Forget every sample (buffering starts). Call while no writer runs.
    pub fn reset(&self) {
        for slot in &self.slots {
            self.rotate(slot, EMPTY);
        }
    }

    /// Summary of the samples in the window ending at `now_us`; `None` when it holds none.
    pub fn snapshot(&self, now_us: i64) -> Option<LatencyHistogram> {
        let now = second_of(now_us);
        let oldest = now.saturating_sub(WINDOW_SLOTS);
        let mut merged = [0u64; BUCKETS];
        let mut local = [0u32; BUCKETS];
        let mut max = 0u32;
        let mut samples = 0u64;
        for slot in &self.slots {
            let tag = slot.second.load(Ordering::Acquire);
            // One slot of slack ahead: the writer may have stamped a sample just after `now`.
            if tag == EMPTY || tag < oldest || tag > now + 1 {
                continue;
            }
            let mut n = 0u64;
            for (dst, c) in local.iter_mut().zip(&slot.counts) {
                *dst = c.load(Ordering::Acquire);
                n += u64::from(*dst);
            }
            let slot_max = slot.max.load(Ordering::Relaxed);
            fence(Ordering::Acquire);
            if slot.second.load(Ordering::Relaxed) != tag {
                continue; // rotated while read: the oldest second, leaving the window
            }
            for (m, l) in merged.iter_mut().zip(&local) {
                *m += u64::from(*l);
            }
            samples += n;
            max = max.max(slot_max);
        }
        if samples == 0 {
            return None;
        }
        // Nearest rank: the smallest value with at least ceil(p * n) samples at or below it.
        let rank = |p: u64| (p * samples).div_ceil(100).max(1);
        let ranks = [rank(50), rank(95), rank(99)];
        let mut out = [max; 3];
        let mut found = 0;
        let mut cum = 0u64;
        for (b, &n) in merged.iter().enumerate() {
            if n == 0 {
                continue;
            }
            cum += n;
            while found < 3 && cum >= ranks[found] {
                out[found] = bucket_upper_bound(b).min(max);
                found += 1;
            }
            if found == 3 {
                break;
            }
        }
        Some(LatencyHistogram {
            p50_us: out[0],
            p95_us: out[1],
            p99_us: out[2],
            max_us: max,
            samples,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: i64 = SLOT_US;
    /// A capture-clock time well past zero.
    const T0: i64 = 1_000 * S;

    /// Exact nearest-rank percentile of a sorted sample.
    fn exact(sorted: &[u32], p: u64) -> u32 {
        let n = sorted.len() as u64;
        let rank = (p * n).div_ceil(100).max(1);
        sorted[(rank - 1) as usize]
    }

    fn check_bound(reported: u32, truth: u32) {
        assert!(reported >= truth, "reported {reported} < true {truth}");
        let slack = (truth / 16).max(1);
        assert!(
            reported - truth <= slack,
            "reported {reported} too far above true {truth}"
        );
    }

    fn check(values: &[u32]) {
        let w = LatencyWindow::new();
        for (i, &v) in values.iter().enumerate() {
            // Spread over ~5 s of the window.
            w.record(u64::from(v), T0 + (i as i64 * 5 * S) / values.len() as i64);
        }
        let h = w.snapshot(T0 + 5 * S).expect("samples");
        let mut sorted = values.to_vec();
        sorted.sort_unstable();
        assert_eq!(h.samples, values.len() as u64);
        assert_eq!(h.max_us, *sorted.last().unwrap());
        check_bound(h.p50_us, exact(&sorted, 50));
        check_bound(h.p95_us, exact(&sorted, 95));
        check_bound(h.p99_us, exact(&sorted, 99));
        assert!(h.is_consistent(), "{h:?}");
    }

    #[test]
    fn buckets_cover_u32_with_one_sixteenth_resolution() {
        assert_eq!(BUCKETS, 464);
        assert_eq!(bucket_of(0), 0);
        assert_eq!(bucket_of(u32::MAX), BUCKETS - 1);
        assert_eq!(bucket_upper_bound(BUCKETS - 1), u32::MAX);
        // Every bucket boundary: monotonic, contiguous, width <= lower / 16 (or exact).
        let mut lower = 0u64;
        for b in 0..BUCKETS {
            let hi = u64::from(bucket_upper_bound(b));
            assert!(hi >= lower, "bucket {b}");
            assert_eq!(bucket_of(lower as u32), b);
            assert_eq!(bucket_of(hi as u32), b);
            let width = hi - lower + 1;
            assert!(
                width == 1 || width * 16 <= lower,
                "bucket {b}: {lower}..={hi}"
            );
            lower = hi + 1;
        }
        assert_eq!(lower, 1 << 32);
        // Spot-check values in between.
        for v in [
            17u32,
            100,
            999,
            1_234,
            16_667,
            33_333,
            1 << 20,
            3_000_000_007,
        ] {
            let up = bucket_upper_bound(bucket_of(v));
            check_bound(up, v);
        }
    }

    #[test]
    fn percentiles_of_known_distributions() {
        // Uniform 1..=10_000 µs.
        let uniform: Vec<u32> = (1..=10_000).collect();
        check(&uniform);
        // A typical encoder: ~2 ms with a long tail.
        let mut tail: Vec<u32> = (0..2_400).map(|i| 1_800 + (i % 400)).collect();
        tail.extend((0..96).map(|i| 4_000 + i * 50));
        tail.extend([25_000, 40_000, 90_000, 250_000]);
        check(&tail);
        // Constant, tiny, single sample, huge.
        check(&[2_345; 600]);
        check(&[0, 1, 2, 3, 15, 16, 17]);
        check(&[7]);
        check(&[u32::MAX, 5, 6]);
        // Pseudo-random (xorshift), wide range.
        let mut x = 0x9E37_79B9u32;
        let rnd: Vec<u32> = (0..5_000)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                x % 200_000
            })
            .collect();
        check(&rnd);
    }

    #[test]
    fn exact_values_are_exact_below_sixteen_and_max_is_exact() {
        let w = LatencyWindow::new();
        for v in [3u64, 3, 3, 9, 12_345] {
            w.record(v, T0);
        }
        let h = w.snapshot(T0).unwrap();
        assert_eq!((h.p50_us, h.max_us, h.samples), (3, 12_345, 5));
        // p95/p99 land in 12_345's bucket and are clamped to the exact max.
        assert_eq!((h.p95_us, h.p99_us), (12_345, 12_345));
    }

    #[test]
    fn values_saturate_at_u32_max() {
        let w = LatencyWindow::new();
        w.record(u64::MAX, T0);
        w.record(u64::from(u32::MAX) + 1, T0);
        let h = w.snapshot(T0).unwrap();
        assert_eq!((h.p50_us, h.max_us, h.samples), (u32::MAX, u32::MAX, 2));
    }

    #[test]
    fn empty_window_is_none() {
        let w = LatencyWindow::new();
        assert_eq!(w.snapshot(T0), None);
        assert_eq!(w.snapshot(0), None);
        w.record(1_000, T0);
        assert!(w.snapshot(T0).is_some());
        w.reset();
        assert_eq!(w.snapshot(T0), None);
    }

    #[test]
    fn window_expires_per_second_and_reading_does_not_reset() {
        let w = LatencyWindow::new();
        w.record(100, T0 + S / 2); // second 1000
        w.record(200, T0 + 3 * S); // second 1003
        // Reading twice gives the same view.
        let a = w.snapshot(T0 + 3 * S).unwrap();
        assert_eq!(a, w.snapshot(T0 + 3 * S).unwrap());
        assert_eq!(a.samples, 2);
        // At 10.x s after the first sample it is still in (window 10–11 s).
        let h = w.snapshot(T0 + 10 * S + S / 2).unwrap();
        assert_eq!((h.samples, h.max_us), (2, 200));
        // Once its second is more than 10 whole seconds old it is gone.
        let h = w.snapshot(T0 + 11 * S).unwrap();
        assert_eq!((h.samples, h.p50_us, h.max_us), (1, 200, 200));
        assert_eq!(w.snapshot(T0 + 14 * S), None);
    }

    #[test]
    fn writer_reuses_expired_slots() {
        let w = LatencyWindow::new();
        // 30 s of 60 fps with latency = the second's index, so the window is identifiable.
        for sec in 0..30i64 {
            for f in 0..60 {
                w.record(1_000 + sec as u64, T0 + sec * S + f * S / 60);
            }
        }
        let now = T0 + 29 * S + S / 2;
        let h = w.snapshot(now).unwrap();
        // Seconds 19..=29 are in the window (10 whole seconds + the current one).
        assert_eq!(h.samples, 11 * 60);
        assert_eq!(h.max_us, 1_029);
        check_bound(h.p50_us, 1_024);
        assert!(h.is_consistent());
        // A gap longer than the window: old slots are not mistaken for new ones.
        w.record(5, T0 + 100 * S);
        let h = w.snapshot(T0 + 100 * S).unwrap();
        assert_eq!((h.samples, h.max_us), (1, 5));
    }

    #[test]
    fn concurrent_reader_sees_consistent_summaries() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, AtomicI64};
        let w = Arc::new(LatencyWindow::new());
        let stop = Arc::new(AtomicBool::new(false));
        let clock = Arc::new(AtomicI64::new(T0));
        let writer = {
            let (w, stop, clock) = (w.clone(), stop.clone(), clock.clone());
            std::thread::spawn(move || {
                // Fast-forward (1 ms per sample) so slot rotations race the reader.
                let mut i = 0i64;
                while !stop.load(Ordering::Relaxed) {
                    let now = T0 + i * 1_000;
                    w.record((i % 5_000) as u64 * 7, now);
                    clock.store(now, Ordering::Relaxed);
                    i += 1;
                }
                i
            })
        };
        while clock.load(Ordering::Relaxed) == T0 {
            std::thread::yield_now();
        }
        let mut seen = 0;
        for _ in 0..5_000 {
            if let Some(h) = w.snapshot(clock.load(Ordering::Relaxed)) {
                assert!(h.is_consistent(), "{h:?}");
                // At most 11 slots of at most 1_000 samples each.
                assert!(h.samples <= 11_000, "{h:?}");
                seen += 1;
            }
        }
        stop.store(true, Ordering::Relaxed);
        assert!(writer.join().unwrap() > 0);
        assert!(seen > 0);
    }

    /// Per-record cost (release build): `cargo test -p csl-capture --release --lib
    /// latency::tests::record_cost -- --ignored --nocapture`.
    #[test]
    #[ignore = "timing; run in release with --nocapture"]
    fn record_cost() {
        let w = LatencyWindow::new();
        let n = 50_000_000i64;
        // 240 fps capture-clock spacing compressed: a new second every 240 samples, so the
        // once-per-second slot clear is included at its real-world ratio.
        let t = std::time::Instant::now();
        for i in 0..n {
            w.record(
                std::hint::black_box(1_500 + (i % 3_000) as u64),
                T0 + i * (S / 240),
            );
        }
        let per = t.elapsed().as_nanos() as f64 / n as f64;
        let t = std::time::Instant::now();
        let mut h = None;
        for _ in 0..1_000 {
            h = std::hint::black_box(w.snapshot(T0 + (n - 1) * (S / 240)));
        }
        let snap = t.elapsed().as_nanos() as f64 / 1_000.0 / 1_000.0;
        println!("record: {per:.2} ns/sample; snapshot: {snap:.1} us; {h:?}");
    }
}
