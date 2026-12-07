//! # csl-clock — the one capture clock of CSL Capture
//!
//! Monotonic microseconds ([`CaptureMicros`]) shared by the video engine (`csl-capture`) and
//! the audio engine (`csl-audio`). Both crates re-export this module as their own `clock`
//! module, so every media timestamp in the recorder lives on one timeline (review m-22).
//!
//! * **Windows:** `QueryPerformanceCounter` converted with the agreed formula
//!   `(qpc as i128 * 1_000_000 / freq as i128) as i64` ([`qpc_to_us`]). The frequency is read
//!   once per process and cached (`OnceLock`): it is fixed at boot, so re-reading it on every
//!   call (as the old `csl-audio` clock did) was a needless second FFI call per timestamp.
//! * **Other platforms** (development and CI only): one process-wide [`std::time::Instant`]
//!   anchor, offset by one second so values look like a positive uptime counter. Because the
//!   anchor is shared, video and audio stamps taken on Linux compare on the same epoch.
//!
//! `unsafe` is denied crate-wide; the only exception is the `#[cfg(windows)]` FFI module.

#![deny(unsafe_code)]

use csl_contracts::time::{CaptureMicros, UnixMillis};

/// Convert a raw QPC reading to capture microseconds (the formula agreed by Agents 02 and 03).
#[inline]
pub fn qpc_to_us(qpc: i64, freq: i64) -> CaptureMicros {
    debug_assert!(freq > 0, "QPC frequency must be positive");
    (qpc as i128 * 1_000_000 / freq as i128) as i64
}

/// Convert a QPC-based 100 ns tick count (e.g. WGC `SystemRelativeTime`) to capture µs.
#[inline]
pub fn hundred_ns_to_us(ticks: i64) -> CaptureMicros {
    ticks.div_euclid(10)
}

/// Current time on the capture clock.
#[inline]
pub fn now_us() -> CaptureMicros {
    imp::now_us()
}

/// Ticks per second of the counter behind [`now_us`]: the cached `QueryPerformanceFrequency`
/// on Windows, `1_000_000` (the `Instant` stand-in counts µs) elsewhere. Always positive.
#[inline]
pub fn frequency() -> i64 {
    imp::frequency()
}

/// Current local wall clock in Unix milliseconds.
pub fn unix_now_ms() -> UnixMillis {
    use std::time::{SystemTime, UNIX_EPOCH};
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_millis() as i64,
        Err(e) => -(e.duration().as_millis() as i64),
    }
}

/// Sample a (wall clock, capture clock) pair with minimal skew: the capture clock is read
/// before and after the wall clock and the midpoint is reported.
pub fn sample_clock_pair() -> (UnixMillis, CaptureMicros) {
    let before = now_us();
    let unix = unix_now_ms();
    let after = now_us();
    (unix, before + (after - before) / 2)
}

/// Windows FFI: the only module of this crate allowed to use `unsafe`.
#[cfg(windows)]
#[allow(unsafe_code)]
mod imp {
    use super::qpc_to_us;
    use csl_contracts::time::CaptureMicros;
    use std::sync::OnceLock;
    use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};

    /// Fallback if the OS ever reported a non-positive frequency (documented not to happen on
    /// Windows XP and later): keeps [`qpc_to_us`] free of a division by zero.
    const FALLBACK_FREQ: i64 = 10_000_000;

    static FREQ: OnceLock<i64> = OnceLock::new();

    #[inline]
    pub(crate) fn frequency() -> i64 {
        *FREQ.get_or_init(|| {
            let mut f = 0i64;
            // SAFETY: `f` is a valid, writable i64 that outlives the call;
            // QueryPerformanceFrequency only writes to it. It cannot fail on Windows XP and
            // later; the check below keeps the value positive regardless.
            let _ = unsafe { QueryPerformanceFrequency(&mut f) };
            if f > 0 { f } else { FALLBACK_FREQ }
        })
    }

    #[inline]
    pub(crate) fn now_us() -> CaptureMicros {
        let freq = frequency();
        let mut qpc = 0i64;
        // SAFETY: `qpc` is a valid, writable i64 that outlives the call;
        // QueryPerformanceCounter only writes to it and cannot fail on Windows XP and later.
        let _ = unsafe { QueryPerformanceCounter(&mut qpc) };
        qpc_to_us(qpc, freq)
    }

    /// Whether the frequency has been read and cached (tests).
    #[cfg(test)]
    pub(crate) fn is_cached() -> bool {
        FREQ.get().is_some()
    }
}

/// Development fallback: one process-wide `Instant` anchor.
#[cfg(not(windows))]
mod imp {
    use csl_contracts::time::CaptureMicros;
    use std::sync::OnceLock;
    use std::time::Instant;

    /// Offset so values look like an uptime counter rather than starting at exactly zero.
    const BASE_US: i64 = 1_000_000;

    static ANCHOR: OnceLock<Instant> = OnceLock::new();

    #[inline]
    pub(crate) fn frequency() -> i64 {
        1_000_000
    }

    #[inline]
    pub(crate) fn now_us() -> CaptureMicros {
        let anchor = *ANCHOR.get_or_init(Instant::now);
        BASE_US + anchor.elapsed().as_micros() as i64
    }

    /// Whether the process-wide anchor has been fixed (tests).
    #[cfg(test)]
    pub(crate) fn is_cached() -> bool {
        ANCHOR.get().is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qpc_conversion_matches_agreed_formula() {
        assert_eq!(qpc_to_us(10_000_000, 10_000_000), 1_000_000);
        // 3.579545 MHz legacy ACPI PM timer frequency.
        assert_eq!(qpc_to_us(3_579_545, 3_579_545), 1_000_000);
        // 4 hours at 3.579545 MHz stays exact in i128.
        let freq = 3_579_545i64;
        assert_eq!(
            qpc_to_us(freq * 4 * 3600 + 1234, freq),
            4 * 3600 * 1_000_000 + 344
        );
        // Large values do not overflow (i128 intermediate): ~29 days of uptime at 10 MHz.
        assert_eq!(qpc_to_us(25_000_000_000_000, 10_000_000), 2_500_000_000_000);
        assert_eq!(hundred_ns_to_us(123_456_789), 12_345_678);
        assert_eq!(hundred_ns_to_us(-1), -1);
    }

    #[test]
    fn now_is_monotonic_and_positive() {
        let mut prev = now_us();
        assert!(prev > 0);
        for _ in 0..10_000 {
            let t = now_us();
            assert!(t >= prev, "clock went backwards: {prev} -> {t}");
            prev = t;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
        let later = now_us();
        assert!(later - prev >= 5_000, "{prev} -> {later}");
    }

    #[test]
    fn monotonic_across_threads() {
        // One anchor/frequency per process: a reading taken after a join on another thread is
        // never earlier than one taken before the spawn.
        let before = now_us();
        let other = std::thread::spawn(now_us).join().expect("thread");
        let after = now_us();
        assert!(
            before <= other && other <= after,
            "{before} {other} {after}"
        );
    }

    #[test]
    fn frequency_is_cached_and_stable() {
        let _ = now_us();
        assert!(
            imp::is_cached(),
            "first now_us() must fix the frequency/anchor"
        );
        let f = frequency();
        assert!(f > 0);
        for _ in 0..100 {
            assert_eq!(frequency(), f);
        }
        #[cfg(not(windows))]
        assert_eq!(f, 1_000_000);
    }

    #[test]
    fn clock_pair_is_sane() {
        let a = now_us();
        let (unix, cap) = sample_clock_pair();
        let b = now_us();
        assert!(unix > 1_600_000_000_000);
        assert!(a <= cap && cap <= b);
    }
}
