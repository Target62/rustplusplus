//! Time bases and mapping between wall clock (Unix ms) and the capture timeline (µs).

use serde::{Deserialize, Serialize};

/// Unix epoch milliseconds, UTC.
pub type UnixMillis = i64;
/// Microseconds on the recorder's monotonic capture clock (Windows QPC based).
pub type CaptureMicros = i64;

/// Linear mapping `capture_us = (unix_ms - unix_anchor_ms) * 1000 + capture_anchor_us`,
/// refreshed periodically by the desktop core. `server_offset_ms` is the estimated
/// `server_clock - local_clock` obtained from the backend time-sync endpoint, so that
/// telemetry timestamps produced by game servers can be placed on the capture timeline.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ClockMapping {
    pub unix_anchor_ms: UnixMillis,
    pub capture_anchor_us: CaptureMicros,
    /// server_clock - local_clock, milliseconds.
    #[serde(default)]
    pub server_offset_ms: i64,
    /// Estimated uncertainty of `server_offset_ms` (half RTT), milliseconds.
    #[serde(default)]
    pub server_offset_uncertainty_ms: i64,
}

impl ClockMapping {
    /// Convert a **local** wall-clock time to the capture timeline.
    pub fn local_unix_to_capture(&self, unix_ms: UnixMillis) -> CaptureMicros {
        (unix_ms - self.unix_anchor_ms) * 1000 + self.capture_anchor_us
    }
    /// Convert a **game-server** wall-clock time to the capture timeline.
    pub fn server_unix_to_capture(&self, server_unix_ms: UnixMillis) -> CaptureMicros {
        self.local_unix_to_capture(server_unix_ms - self.server_offset_ms)
    }
    pub fn capture_to_local_unix(&self, capture_us: CaptureMicros) -> UnixMillis {
        (capture_us - self.capture_anchor_us).div_euclid(1000) + self.unix_anchor_ms
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mapping_round_trip() {
        let m = ClockMapping {
            unix_anchor_ms: 1_700_000_000_000,
            capture_anchor_us: 5_000_000,
            server_offset_ms: 250,
            server_offset_uncertainty_ms: 10,
        };
        let t = 1_700_000_010_000;
        let c = m.local_unix_to_capture(t);
        assert_eq!(c, 15_000_000);
        assert_eq!(m.capture_to_local_unix(c), t);
        assert_eq!(m.server_unix_to_capture(t + 250), c);
    }
}
