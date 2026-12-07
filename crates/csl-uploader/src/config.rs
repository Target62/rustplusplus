//! Tunables of the upload queue.

use std::time::Duration;

use crate::url_policy::UrlPolicy;

/// Exponential backoff with jitter: delay(n) = uniform(0.5, 1.0) * min(max, base * 2^(n-1)).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BackoffPolicy {
    pub base: Duration,
    pub max: Duration,
    /// Total attempts including the first one.
    pub max_attempts: u32,
}

impl BackoffPolicy {
    /// Delay before retry number `retry` (1-based).
    pub fn delay(&self, retry: u32) -> Duration {
        let exp = self.base.saturating_mul(
            1u32.checked_shl(retry.saturating_sub(1).min(20))
                .unwrap_or(u32::MAX),
        );
        let capped = exp.min(self.max);
        capped.mul_f64(0.5 + 0.5 * fastrand::f64())
    }
}

/// Automatic re-queueing of items that failed with a retryable error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AutoRetry {
    /// How many times an item is re-queued automatically (0 disables).
    pub max_retries: u32,
    pub backoff: BackoffPolicy,
}

#[derive(Debug, Clone)]
pub struct UploaderConfig {
    /// Parts uploaded in parallel (clamped to 2..=4).
    pub part_concurrency: usize,
    /// Part URLs requested per `POST /uploads/{id}/parts` call.
    pub presign_batch: usize,
    /// Retries of a single part PUT / backend call for retryable failures.
    pub backoff: BackoffPolicy,
    /// How often a part may be re-presigned after the storage rejected its URL (403).
    pub max_url_refreshes_per_part: u32,
    /// Re-presign when a URL has less than this left before use.
    pub url_refresh_margin: Duration,
    /// How many times a vanished multipart session is recreated within one run.
    pub max_session_restarts: u32,
    /// Read size when hashing (low-priority, cooperative: yields between chunks).
    pub hash_chunk_bytes: usize,
    /// Optional pause between hash chunks to keep disk/CPU usage low while gaming.
    pub hash_chunk_pause: Duration,
    /// Granularity at which request bodies are handed to the bandwidth limiter.
    pub send_chunk_bytes: usize,
    pub progress_interval: Duration,
    pub auto_retry: AutoRetry,
    /// Upper bound honoured for a `Retry-After` on a non-capacity 429/503.
    pub max_retry_after: Duration,
    /// Total time one backend call may wait for server upload capacity (429 `upload_capacity`;
    /// these waits do not count against `backoff.max_attempts`). Afterwards the upload fails as
    /// retryable and the queue's auto-retry takes over.
    pub max_capacity_wait: Duration,
    /// Upper bound of the automatic retry delay after a `daily_upload_cap` answer (which waits
    /// for its `Retry-After`, up to 24 h).
    pub max_daily_cap_wait: Duration,
    /// SEC-211: hosts presigned part URLs may point at. The default allows R2 only (fail
    /// closed): the desktop sets [`UrlPolicy::for_api`] with its API base and `CSL_UPLOAD_HOSTS`.
    pub url_policy: UrlPolicy,
    pub content_type: String,
    /// Capacity of the event channel returned by `Uploader::start`.
    pub event_buffer: usize,
}

impl Default for UploaderConfig {
    fn default() -> Self {
        Self {
            part_concurrency: 3,
            presign_batch: 8,
            backoff: BackoffPolicy {
                base: Duration::from_millis(500),
                max: Duration::from_secs(30),
                max_attempts: 6,
            },
            max_url_refreshes_per_part: 5,
            url_refresh_margin: Duration::from_secs(30),
            max_session_restarts: 2,
            hash_chunk_bytes: 1 << 20,
            hash_chunk_pause: Duration::ZERO,
            send_chunk_bytes: 32 * 1024,
            progress_interval: Duration::from_millis(250),
            auto_retry: AutoRetry {
                max_retries: 5,
                backoff: BackoffPolicy {
                    base: Duration::from_secs(30),
                    max: Duration::from_secs(600),
                    max_attempts: u32::MAX,
                },
            },
            max_retry_after: Duration::from_secs(15 * 60),
            max_capacity_wait: Duration::from_secs(6 * 3600),
            max_daily_cap_wait: Duration::from_secs(25 * 3600),
            url_policy: UrlPolicy::default(),
            content_type: "video/mp4".into(),
            event_buffer: 512,
        }
    }
}

impl UploaderConfig {
    pub(crate) fn concurrency(&self) -> usize {
        self.part_concurrency.clamp(2, 4)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_grows_is_capped_and_jittered() {
        let p = BackoffPolicy {
            base: Duration::from_millis(100),
            max: Duration::from_secs(1),
            max_attempts: 5,
        };
        for _ in 0..50 {
            let d1 = p.delay(1);
            assert!(d1 >= Duration::from_millis(50) && d1 <= Duration::from_millis(100));
            let d3 = p.delay(3);
            assert!(d3 >= Duration::from_millis(200) && d3 <= Duration::from_millis(400));
            let d30 = p.delay(30);
            assert!(d30 >= Duration::from_millis(500) && d30 <= Duration::from_secs(1));
        }
    }

    #[test]
    fn concurrency_is_clamped() {
        let c = |n| UploaderConfig {
            part_concurrency: n,
            ..UploaderConfig::default()
        };
        assert_eq!(c(1).concurrency(), 2);
        assert_eq!(c(3).concurrency(), 3);
        assert_eq!(c(99).concurrency(), 4);
    }
}
