//! NTP-style estimate of `server_clock - local_clock` from realtime `Ping`/`Pong` round trips
//! (API.md §3): `offset = server_time - (t0 + t3) / 2`, keeping the sample with the smallest
//! round-trip time among the most recent ones (min-RTT filter), uncertainty = RTT / 2.

use csl_contracts::time::{ClockMapping, ImplausibleOffset, UnixMillis};

/// Samples kept for the min-RTT filter (80 s of history at one ping per 10 s).
pub const WINDOW: usize = 8;
/// Round trips slower than this are useless for time sync.
pub const MAX_RTT_MS: i64 = 10_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sample {
    pub rtt_ms: i64,
    pub offset_ms: i64,
}

#[derive(Debug, Clone, Default)]
pub struct TimeSync {
    samples: Vec<Sample>,
}

impl TimeSync {
    /// Record a `Pong`: `t0` = our send time (echoed `client_time_ms`), `server` = the server's
    /// `server_time_ms`, `t3` = our receive time. Returns `false` for an unusable sample.
    pub fn add(&mut self, t0: UnixMillis, server: UnixMillis, t3: UnixMillis) -> bool {
        let rtt = t3.saturating_sub(t0);
        if !(0..=MAX_RTT_MS).contains(&rtt) {
            return false;
        }
        let mid = t0.saturating_add(rtt / 2);
        let offset_ms = server.saturating_sub(mid);
        if self.samples.len() == WINDOW {
            self.samples.remove(0);
        }
        self.samples.push(Sample {
            rtt_ms: rtt,
            offset_ms,
        });
        true
    }

    /// A coarse first estimate from the server `Hello` (no RTT known): uncertainty is unknown,
    /// so it is replaced by the first real sample.
    pub fn seed_from_hello(&mut self, server: UnixMillis, local_now: UnixMillis) {
        if self.samples.is_empty() {
            self.samples.push(Sample {
                rtt_ms: MAX_RTT_MS,
                offset_ms: server.saturating_sub(local_now),
            });
        }
    }

    /// Best `(offset_ms, uncertainty_ms)`: the minimum-RTT sample.
    pub fn estimate(&self) -> Option<(i64, i64)> {
        self.samples
            .iter()
            .min_by_key(|s| s.rtt_ms)
            .map(|s| (s.offset_ms, (s.rtt_ms + 1) / 2))
    }

    pub fn clear(&mut self) {
        self.samples.clear();
    }

    /// Combine a recorder clock pair (`GetClock`) with the current estimate.
    pub fn mapping(
        &self,
        recorder_unix_ms: UnixMillis,
        recorder_capture_us: i64,
    ) -> Result<ClockMapping, ImplausibleOffset> {
        let mut m = ClockMapping::new(recorder_unix_ms, recorder_capture_us);
        if let Some((offset, unc)) = self.estimate() {
            m.set_server_offset(offset, unc)?;
        }
        Ok(m)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use csl_contracts::time::MAX_SERVER_OFFSET_MS;

    #[test]
    fn picks_the_minimum_rtt_sample() {
        let mut ts = TimeSync::default();
        // True offset +500 ms; asymmetric delays on slow samples skew them.
        assert!(ts.add(1_000, 1_900, 1_600)); // rtt 600, est 1900-1300 = 600
        assert!(ts.add(2_000, 2_520, 2_040)); // rtt 40, est 2520-2020 = 500
        assert!(ts.add(3_000, 3_700, 3_300)); // rtt 300
        assert_eq!(ts.estimate(), Some((500, 20)));
    }

    #[test]
    fn rejects_bad_samples_and_slides_the_window() {
        let mut ts = TimeSync::default();
        assert!(!ts.add(10, 0, 5)); // negative RTT
        assert!(!ts.add(0, 0, MAX_RTT_MS + 1));
        ts.add(0, 1_000, 2); // best sample, rtt 2
        for i in 0..WINDOW as i64 {
            ts.add(100 * i, 100 * i + 50, 100 * i + 10);
        }
        // The rtt-2 sample was evicted.
        assert_eq!(ts.estimate().unwrap().1, 5);
    }

    #[test]
    fn hello_seed_is_replaced_by_real_samples() {
        let mut ts = TimeSync::default();
        ts.seed_from_hello(10_300, 10_000);
        assert_eq!(ts.estimate(), Some((300, MAX_RTT_MS / 2)));
        ts.add(20_000, 20_250, 20_010);
        assert_eq!(ts.estimate(), Some((245, 5)));
    }

    #[test]
    fn mapping_combines_recorder_clock_and_offset() {
        let mut ts = TimeSync::default();
        ts.add(1_000, 1_505, 1_010); // offset +500
        let m = ts.mapping(1_000_000, 7_000_000).unwrap();
        // A server timestamp 500 ms ahead of local maps to the same capture instant.
        assert_eq!(m.server_unix_to_capture(1_000_500), 7_000_000);
        assert_eq!(m.server_unix_to_capture(1_002_500), 9_000_000);

        let mut broken = TimeSync::default();
        broken.add(0, MAX_SERVER_OFFSET_MS * 2, 10);
        assert!(broken.mapping(0, 0).is_err());
    }
}
