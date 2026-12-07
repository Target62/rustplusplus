//! The capture clock: monotonic microseconds shared by video and audio.
//!
//! A thin re-export of [`csl_clock`] (review m-22): `csl_capture::clock` and
//! `csl_audio::clock` are the same clock, so video and audio stamps share one epoch on every
//! platform. On Windows it is `QueryPerformanceCounter` converted to µs with the agreed formula
//! ([`qpc_to_us`]) and a cached frequency; Windows Graphics Capture's `SystemRelativeTime` is
//! QPC in 100 ns units and converts with [`hundred_ns_to_us`]. Elsewhere (development and CI
//! only) one process-wide `Instant` anchor is used.

pub use csl_clock::{
    frequency, hundred_ns_to_us, now_us, qpc_to_us, sample_clock_pair, unix_now_ms,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_clock_as_audio() {
        // Interleaved readings through both re-export paths never go backwards.
        let a = now_us();
        let b = csl_audio::clock::now_us();
        let c = now_us();
        assert!(a <= b && b <= c, "{a} {b} {c}");
        let (unix, cap) = sample_clock_pair();
        assert!(unix > 1_600_000_000_000);
        assert!(cap >= c);
    }
}
