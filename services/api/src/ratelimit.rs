//! In-memory fixed-window rate limiter (single-instance deployment; see README for scaling).

use std::collections::HashMap;
use std::sync::Mutex;

#[derive(Default)]
pub struct RateLimiter {
    windows: Mutex<HashMap<String, (i64, u32)>>,
}

const WINDOW_MS: i64 = 60_000;
const MAX_KEYS: usize = 50_000;

impl RateLimiter {
    pub fn new() -> Self {
        Self::default()
    }

    /// Count one hit for `key`; `Err(retry_after_seconds)` when over `limit` per minute.
    pub fn check(&self, key: &str, limit: u32, now_ms: i64) -> Result<(), u64> {
        let mut map = self.windows.lock().unwrap_or_else(|p| p.into_inner());
        if map.len() > MAX_KEYS {
            map.retain(|_, (start, _)| now_ms - *start < WINDOW_MS);
        }
        let entry = map.entry(key.to_owned()).or_insert((now_ms, 0));
        if now_ms - entry.0 >= WINDOW_MS {
            *entry = (now_ms, 0);
        }
        if entry.1 >= limit {
            let retry_ms = WINDOW_MS - (now_ms - entry.0);
            return Err(u64::try_from(retry_ms / 1000).unwrap_or(1).max(1));
        }
        entry.1 += 1;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_per_key_and_resets() {
        let rl = RateLimiter::new();
        for _ in 0..3 {
            assert!(rl.check("a", 3, 1_000).is_ok());
        }
        assert!(rl.check("a", 3, 1_500).is_err());
        assert!(rl.check("b", 3, 1_500).is_ok());
        assert!(rl.check("a", 3, 1_000 + WINDOW_MS).is_ok());
    }
}
