//! Async token-bucket bandwidth limiter shared by all concurrent part uploads.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use csl_contracts::settings::UploadSettings;
use tokio::time::Instant;

/// How much credit may accumulate while idle (limits bursts after a pause).
const BURST_WINDOW: Duration = Duration::from_millis(100);
/// Lower bound of the bucket so that single chunks always fit.
const MIN_BUCKET: f64 = 64.0 * 1024.0;

#[derive(Debug)]
struct Bucket {
    /// Bytes per second; 0 = unlimited.
    rate: u64,
    tokens: f64,
    last: Instant,
}

impl Bucket {
    fn capacity(&self) -> f64 {
        (self.rate as f64 * BURST_WINDOW.as_secs_f64()).max(MIN_BUCKET)
    }

    fn refill(&mut self, now: Instant) {
        if self.rate > 0 {
            let dt = now.saturating_duration_since(self.last).as_secs_f64();
            self.tokens = (self.tokens + dt * self.rate as f64).min(self.capacity());
        }
        self.last = now;
    }
}

/// Shared, runtime-adjustable rate limiter (clone = same bucket).
///
/// Callers `acquire(n)` before writing `n` bytes to the network. The call returns immediately
/// when credit is available, otherwise after the time needed to earn it, so the long-run
/// throughput of all callers combined equals the configured rate.
#[derive(Debug, Clone)]
pub struct BandwidthLimiter {
    inner: Arc<Mutex<Bucket>>,
}

impl BandwidthLimiter {
    /// No limit.
    pub fn unlimited() -> Self {
        Self::new(0)
    }

    /// Limit to `bytes_per_sec` (0 = unlimited).
    pub fn new(bytes_per_sec: u64) -> Self {
        let mut b = Bucket {
            rate: bytes_per_sec,
            tokens: 0.0,
            last: Instant::now(),
        };
        b.tokens = b.capacity();
        Self {
            inner: Arc::new(Mutex::new(b)),
        }
    }

    /// Kilobits per second (as in `UploadSettings`, 1 kbps = 1000 bit/s) to bytes per second.
    pub fn kbps_to_bytes_per_sec(kbps: u32) -> u64 {
        u64::from(kbps) * 1000 / 8
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Bucket> {
        // INVARIANT: critical sections never panic, so the mutex cannot be poisoned.
        self.inner.lock().expect("limiter mutex poisoned")
    }

    /// Change the rate at runtime (0 = unlimited). Takes effect for all subsequent acquisitions.
    pub fn set_rate_bytes_per_sec(&self, bytes_per_sec: u64) {
        let mut b = self.lock();
        b.refill(Instant::now());
        b.rate = bytes_per_sec;
        let cap = b.capacity();
        b.tokens = b.tokens.min(cap);
    }

    /// Change the rate in kilobits per second (0 = unlimited).
    pub fn set_rate_kbps(&self, kbps: u32) {
        self.set_rate_bytes_per_sec(Self::kbps_to_bytes_per_sec(kbps));
    }

    /// Select the normal or in-match rate from the user's upload settings.
    pub fn apply_settings(&self, settings: &UploadSettings, match_live: bool) {
        let kbps = if match_live && settings.throttle_during_match {
            settings.in_match_max_upload_kbps
        } else {
            settings.max_upload_kbps
        };
        self.set_rate_kbps(kbps);
    }

    /// Current rate in bytes per second (0 = unlimited).
    pub fn rate_bytes_per_sec(&self) -> u64 {
        self.lock().rate
    }

    /// Wait until `n` bytes may be sent.
    pub async fn acquire(&self, n: usize) {
        let wait = {
            let mut b = self.lock();
            if b.rate == 0 {
                return;
            }
            b.refill(Instant::now());
            b.tokens -= n as f64;
            if b.tokens >= 0.0 {
                None
            } else {
                Some(Duration::from_secs_f64(-b.tokens / b.rate as f64))
            }
        };
        if let Some(w) = wait {
            tokio::time::sleep(w).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn paced_to_configured_rate() {
        let lim = BandwidthLimiter::new(1_000_000);
        let start = Instant::now();
        let mut sent = 0usize;
        while sent < 5_000_000 {
            lim.acquire(16 * 1024).await;
            sent += 16 * 1024;
        }
        let secs = start.elapsed().as_secs_f64();
        let rate = sent as f64 / secs;
        assert!((rate - 1_000_000.0).abs() / 1_000_000.0 < 0.05, "{rate}");
    }

    #[tokio::test(start_paused = true)]
    async fn shared_between_tasks() {
        let lim = BandwidthLimiter::new(500_000);
        let start = Instant::now();
        let mut tasks = Vec::new();
        for _ in 0..4 {
            let l = lim.clone();
            tasks.push(tokio::spawn(async move {
                for _ in 0..40 {
                    l.acquire(16 * 1024).await;
                }
            }));
        }
        for t in tasks {
            t.await.unwrap();
        }
        let total = 4.0 * 40.0 * 16.0 * 1024.0;
        let rate = total / start.elapsed().as_secs_f64();
        assert!((rate - 500_000.0).abs() / 500_000.0 < 0.1, "{rate}");
    }

    #[tokio::test(start_paused = true)]
    async fn unlimited_never_waits_and_rate_changes_apply() {
        let lim = BandwidthLimiter::unlimited();
        let start = Instant::now();
        for _ in 0..1000 {
            lim.acquire(1 << 20).await;
        }
        assert_eq!(start.elapsed(), Duration::ZERO);

        lim.set_rate_bytes_per_sec(100_000);
        let start = Instant::now();
        for _ in 0..10 {
            lim.acquire(100_000).await;
        }
        let secs = start.elapsed().as_secs_f64();
        assert!(secs > 8.0 && secs < 10.5, "{secs}");

        lim.set_rate_bytes_per_sec(0);
        let start = Instant::now();
        lim.acquire(100_000_000).await;
        assert_eq!(start.elapsed(), Duration::ZERO);
    }

    #[test]
    fn settings_mapping() {
        let lim = BandwidthLimiter::unlimited();
        let s = UploadSettings {
            auto_upload: true,
            max_upload_kbps: 8_000,
            throttle_during_match: true,
            in_match_max_upload_kbps: 2_000,
            upload_voice_tracks: false,
        };
        lim.apply_settings(&s, false);
        assert_eq!(lim.rate_bytes_per_sec(), 1_000_000);
        lim.apply_settings(&s, true);
        assert_eq!(lim.rate_bytes_per_sec(), 250_000);
        let s2 = UploadSettings {
            throttle_during_match: false,
            ..s
        };
        lim.apply_settings(&s2, true);
        assert_eq!(lim.rate_bytes_per_sec(), 1_000_000);
        let s3 = UploadSettings {
            max_upload_kbps: 0,
            ..s2
        };
        lim.apply_settings(&s3, false);
        assert_eq!(lim.rate_bytes_per_sec(), 0);
    }
}
