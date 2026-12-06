//! Time bases and mapping between wall clock (Unix ms) and the capture timeline (µs).

use serde::{Deserialize, Serialize};
use std::fmt;

/// Unix epoch milliseconds, UTC.
pub type UnixMillis = i64;
/// Microseconds on the recorder's monotonic capture clock (Windows QPC based).
pub type CaptureMicros = i64;

/// Largest accepted `|server_offset_ms|` (24 h). A larger estimate means a broken local clock or
/// a bad time-sync sample: the desktop must not auto-clip with it (it would save the wrong
/// window) and should ask the user to fix the system clock. ADR-0011 (C-1).
pub const MAX_SERVER_OFFSET_MS: i64 = 24 * 3600 * 1000;

/// A clock offset outside [`MAX_SERVER_OFFSET_MS`] (or a negative uncertainty).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImplausibleOffset {
    pub offset_ms: i64,
    pub uncertainty_ms: i64,
}

impl fmt::Display for ImplausibleOffset {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "implausible server clock offset {} ms (±{} ms); limit ±{MAX_SERVER_OFFSET_MS} ms",
            self.offset_ms, self.uncertainty_ms
        )
    }
}

impl std::error::Error for ImplausibleOffset {}

/// Linear mapping `capture_us = (unix_ms - unix_anchor_ms) * 1000 + capture_anchor_us`,
/// refreshed periodically by the desktop core. `server_offset_ms` is the estimated
/// `server_clock - local_clock` obtained from the backend time-sync endpoint, so that
/// telemetry timestamps produced by game servers can be placed on the capture timeline.
///
/// All conversions use **saturating** arithmetic: hostile or corrupted inputs can never panic
/// (debug) or wrap (release); results saturate at `i64::MIN`/`i64::MAX`, which the recorder
/// rejects as `RangeNotBuffered`/`InvalidRequest`. Offsets should be set through
/// [`ClockMapping::set_server_offset`], which enforces [`MAX_SERVER_OFFSET_MS`].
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
    /// Mapping without a server offset.
    pub fn new(unix_anchor_ms: UnixMillis, capture_anchor_us: CaptureMicros) -> Self {
        Self {
            unix_anchor_ms,
            capture_anchor_us,
            server_offset_ms: 0,
            server_offset_uncertainty_ms: 0,
        }
    }

    /// Whether the stored offset is within [`MAX_SERVER_OFFSET_MS`] and the uncertainty is
    /// non-negative and bounded by the same limit.
    pub fn validate(&self) -> Result<(), ImplausibleOffset> {
        check_offset(self.server_offset_ms, self.server_offset_uncertainty_ms)
    }

    /// Set the server offset estimate; rejected (mapping unchanged) when implausible.
    pub fn set_server_offset(
        &mut self,
        offset_ms: i64,
        uncertainty_ms: i64,
    ) -> Result<(), ImplausibleOffset> {
        check_offset(offset_ms, uncertainty_ms)?;
        self.server_offset_ms = offset_ms;
        self.server_offset_uncertainty_ms = uncertainty_ms;
        Ok(())
    }

    /// Convert a **local** wall-clock time to the capture timeline (saturating).
    pub fn local_unix_to_capture(&self, unix_ms: UnixMillis) -> CaptureMicros {
        unix_ms
            .saturating_sub(self.unix_anchor_ms)
            .saturating_mul(1000)
            .saturating_add(self.capture_anchor_us)
    }

    /// Convert a **game-server** wall-clock time to the capture timeline (saturating).
    pub fn server_unix_to_capture(&self, server_unix_ms: UnixMillis) -> CaptureMicros {
        self.local_unix_to_capture(server_unix_ms.saturating_sub(self.server_offset_ms))
    }

    /// Convert a capture timestamp back to local wall clock (saturating).
    pub fn capture_to_local_unix(&self, capture_us: CaptureMicros) -> UnixMillis {
        capture_us
            .saturating_sub(self.capture_anchor_us)
            .div_euclid(1000)
            .saturating_add(self.unix_anchor_ms)
    }
}

fn check_offset(offset_ms: i64, uncertainty_ms: i64) -> Result<(), ImplausibleOffset> {
    let ok = (-MAX_SERVER_OFFSET_MS..=MAX_SERVER_OFFSET_MS).contains(&offset_ms)
        && (0..=MAX_SERVER_OFFSET_MS).contains(&uncertainty_ms);
    if ok {
        Ok(())
    } else {
        Err(ImplausibleOffset {
            offset_ms,
            uncertainty_ms,
        })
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
        assert!(m.validate().is_ok());
    }

    #[test]
    fn extreme_inputs_saturate_instead_of_overflowing() {
        let m = ClockMapping {
            unix_anchor_ms: i64::MIN,
            capture_anchor_us: i64::MAX,
            server_offset_ms: i64::MIN,
            server_offset_uncertainty_ms: -1,
        };
        assert_eq!(m.server_unix_to_capture(i64::MAX), i64::MAX);
        assert_eq!(m.local_unix_to_capture(i64::MIN), i64::MAX);
        let _ = m.capture_to_local_unix(i64::MIN);
        assert!(m.validate().is_err());
    }

    #[test]
    fn offset_bound_is_enforced() {
        let mut m = ClockMapping::new(0, 0);
        assert!(m.set_server_offset(MAX_SERVER_OFFSET_MS, 5).is_ok());
        assert!(m.set_server_offset(-MAX_SERVER_OFFSET_MS - 1, 5).is_err());
        assert!(m.set_server_offset(0, -1).is_err());
        assert_eq!(
            m.server_offset_ms, MAX_SERVER_OFFSET_MS,
            "unchanged on error"
        );
    }
}
