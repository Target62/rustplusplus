//! The capture clock: microseconds derived from the Windows QPC (`QueryPerformanceCounter`).
//!
//! All audio timestamps (`EncodedAudioFrame::pts_us`) and all video timestamps produced by
//! `csl-capture` live on this clock, so they can be compared directly.
//!
//! Conversion (agreed with Agent 02): `(qpc as i128 * 1_000_000 / freq as i128) as i64`.
//! On non-Windows platforms (tests, CI) a monotonic equivalent based on
//! [`std::time::Instant`] is used.

/// Convert a raw QPC tick value to capture microseconds.
#[inline]
pub fn qpc_to_us(qpc: i64, freq: i64) -> i64 {
    debug_assert!(freq > 0);
    (qpc as i128 * 1_000_000 / freq as i128) as i64
}

/// Convert a WASAPI `pu64QPCPosition` value (already in 100 ns units) to capture µs.
///
/// `IAudioCaptureClient::GetBuffer` reports the QPC position as `qpc * 10^7 / freq`
/// (100-ns units), so dividing by 10 yields the same µs scale as [`qpc_to_us`]
/// (up to the ±1 µs rounding of the two integer divisions).
#[inline]
pub fn hns_to_us(hns: u64) -> i64 {
    (hns / 10) as i64
}

/// Current time on the capture clock, in microseconds.
#[cfg(windows)]
pub fn now_us() -> i64 {
    use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
    let mut qpc = 0i64;
    let mut freq = 0i64;
    // SAFETY: both functions only write to the provided, valid `i64` out-pointers. They
    // cannot fail on Windows XP and later (documented), so the results are ignored.
    unsafe {
        let _ = QueryPerformanceFrequency(&mut freq);
        let _ = QueryPerformanceCounter(&mut qpc);
    }
    if freq <= 0 {
        return 0;
    }
    qpc_to_us(qpc, freq)
}

/// Current time on the capture clock, in microseconds (monotonic stand-in for QPC).
#[cfg(not(windows))]
pub fn now_us() -> i64 {
    use std::sync::OnceLock;
    use std::time::Instant;
    static ANCHOR: OnceLock<Instant> = OnceLock::new();
    let anchor = *ANCHOR.get_or_init(Instant::now);
    // Offset by one second so that values are strictly positive like real QPC values.
    1_000_000 + anchor.elapsed().as_micros() as i64
}

/// Capture time of timeline sample `index` for a timeline anchored at `epoch_us`.
///
/// Uses exact integer arithmetic (floor), so consecutive durations add up exactly and there
/// is no accumulated rounding drift over multi-hour sessions.
#[inline]
pub fn timeline_to_us(epoch_us: i64, index: i64, rate: u32) -> i64 {
    epoch_us + (index as i128 * 1_000_000).div_euclid(rate as i128) as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qpc_conversion_matches_agreed_formula() {
        assert_eq!(qpc_to_us(10_000_000, 10_000_000), 1_000_000);
        // 4 hours at a 3.579545 MHz HPET-style frequency stays exact in i128.
        let freq = 3_579_545i64;
        let qpc = freq * 4 * 3600 + 1234;
        assert_eq!(qpc_to_us(qpc, freq), 4 * 3600 * 1_000_000 + 344);
        assert_eq!(hns_to_us(123_456_789), 12_345_678);
    }

    #[test]
    fn now_is_monotonic() {
        let a = now_us();
        let b = now_us();
        assert!(b >= a && a > 0);
    }

    #[test]
    fn timeline_durations_add_up_exactly() {
        let epoch = 5_000_000;
        let mut total = 0;
        for k in 0..10_000i64 {
            let a = timeline_to_us(epoch, k * 1024, 48_000);
            let b = timeline_to_us(epoch, (k + 1) * 1024, 48_000);
            let d = b - a;
            assert!(d == 21_333 || d == 21_334);
            total += d;
        }
        assert_eq!(total, timeline_to_us(0, 10_000 * 1024, 48_000));
        assert_eq!(timeline_to_us(epoch, -1024, 48_000), epoch - 21_334);
    }
}
