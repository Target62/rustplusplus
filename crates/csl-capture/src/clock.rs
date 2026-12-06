//! The capture clock: monotonic microseconds shared by video and audio.
//!
//! On Windows this is `QueryPerformanceCounter` converted to µs with
//! `(qpc as i128 * 1_000_000 / freq as i128) as i64` — the exact formula agreed with the audio
//! engine (Agent 03) so that both crates stamp media on the same timeline. Windows Graphics
//! Capture's `SystemRelativeTime` is QPC expressed in 100 ns units and converts with
//! [`hundred_ns_to_us`].
//!
//! On other platforms (development and CI only) a process-wide `Instant` anchor is used.

use csl_contracts::time::{CaptureMicros, UnixMillis};

/// Convert a raw QPC reading to capture microseconds.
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
#[cfg(windows)]
pub fn now_us() -> CaptureMicros {
    use std::sync::OnceLock;
    use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
    static FREQ: OnceLock<i64> = OnceLock::new();
    let freq = *FREQ.get_or_init(|| {
        let mut f = 0i64;
        // SAFETY: `f` is a valid, writable i64. QueryPerformanceFrequency cannot fail on
        // Windows XP and later; the fallback below keeps the value positive regardless.
        let _ = unsafe { QueryPerformanceFrequency(&mut f) };
        if f > 0 { f } else { 10_000_000 }
    });
    let mut qpc = 0i64;
    // SAFETY: `qpc` is a valid, writable i64; QueryPerformanceCounter only writes to it.
    let _ = unsafe { QueryPerformanceCounter(&mut qpc) };
    qpc_to_us(qpc, freq)
}

/// Current time on the capture clock (non-Windows development fallback).
#[cfg(not(windows))]
pub fn now_us() -> CaptureMicros {
    use std::sync::OnceLock;
    use std::time::Instant;
    static ANCHOR: OnceLock<Instant> = OnceLock::new();
    // Offset so values look like an uptime counter rather than starting at exactly zero.
    const BASE_US: i64 = 1_000_000;
    let anchor = *ANCHOR.get_or_init(Instant::now);
    BASE_US + anchor.elapsed().as_micros() as i64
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qpc_conversion_matches_agreed_formula() {
        assert_eq!(qpc_to_us(10_000_000, 10_000_000), 1_000_000);
        // 3.579545 MHz legacy ACPI PM timer frequency.
        assert_eq!(qpc_to_us(3_579_545, 3_579_545), 1_000_000);
        // Large values do not overflow (i128 intermediate): ~29 days of uptime at 10 MHz.
        let qpc = 25_000_000_000_000i64;
        assert_eq!(qpc_to_us(qpc, 10_000_000), 2_500_000_000_000);
        assert_eq!(hundred_ns_to_us(123_456_789), 12_345_678);
    }

    #[test]
    fn now_is_monotonic() {
        let a = now_us();
        let b = now_us();
        assert!(b >= a);
        let (unix, cap) = sample_clock_pair();
        assert!(unix > 1_600_000_000_000);
        assert!(cap >= b);
    }
}
