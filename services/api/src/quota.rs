//! SEC-007 / SEC-023: upload quota tiers and per-user daily upload caps.
//!
//! Registration is open to any Steam account, so storage is tiered by how much we trust the
//! account:
//!
//! | tier       | who                                                   | stored bytes                  | bytes / 24 h        |
//! |------------|-------------------------------------------------------|-------------------------------|---------------------|
//! | `player`   | everyone                                              | `CSL_QUOTA_PLAYER_BYTES` (5 GiB) | `CSL_DAILY_UPLOAD_PLAYER_BYTES` (5 GiB) |
//! | `rostered` | SteamID appears on a CSL match roster (`match_players`) | `CSL_QUOTA_ROSTERED_BYTES` (= `CSL_USER_QUOTA_BYTES`, 50 GiB) | `CSL_DAILY_UPLOAD_ROSTERED_BYTES` (20 GiB) |
//! | `staff`    | editor / admin                                        | unlimited                     | unlimited           |
//!
//! The player tier never exceeds `CSL_USER_QUOTA_BYTES`. Exceeding the stored quota is
//! `413 too_large` (`reason: "quota_exceeded"`), exceeding the daily cap is
//! `429 rate_limited` (`reason: "daily_upload_cap"`, `Retry-After`). Both carry
//! `tier`, `limit_bytes` and `used_bytes`.
//!
//! The check runs in the same transaction that creates the upload while holding a row lock on
//! the user (`SELECT … FOR UPDATE`), so concurrent creates cannot both pass (SEC-023).

use crate::auth::AuthUser;
use crate::config::GIB;
use crate::error::{ApiErr, ApiResult};
use crate::state::{AppState, now_ms};
use serde_json::json;
use std::sync::LazyLock;
use uuid::Uuid;

const DAY_MS: i64 = 24 * 60 * 60 * 1000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuotaPolicy {
    pub player_bytes: u64,
    /// `None` = `cfg.user_quota_bytes`.
    pub rostered_bytes: Option<u64>,
    pub player_daily_bytes: u64,
    pub rostered_daily_bytes: u64,
    /// Per-user requests/minute on `POST /v1/clips/{id}/upload` (each calls R2).
    pub rl_create_per_min: u32,
    /// Per-user requests/minute on `POST /v1/uploads/{id}/complete`.
    pub rl_complete_per_min: u32,
}

impl Default for QuotaPolicy {
    fn default() -> Self {
        Self {
            player_bytes: 5 * GIB,
            rostered_bytes: None,
            player_daily_bytes: 5 * GIB,
            rostered_daily_bytes: 20 * GIB,
            rl_create_per_min: 30,
            rl_complete_per_min: 60,
        }
    }
}

impl QuotaPolicy {
    pub fn from_lookup(get: impl Fn(&str) -> Option<String>) -> Result<Self, String> {
        let d = Self::default();
        let num = |name: &str, default: u64| -> Result<u64, String> {
            match get(name) {
                None => Ok(default),
                Some(v) => v
                    .trim()
                    .parse::<u64>()
                    .map_err(|_| format!("{name} must be a non-negative integer")),
            }
        };
        let small = |name: &str, default: u32| -> Result<u32, String> {
            let v = num(name, u64::from(default))?;
            u32::try_from(v)
                .ok()
                .filter(|v| *v > 0)
                .ok_or_else(|| format!("{name} must be in 1..=4294967295"))
        };
        Ok(Self {
            player_bytes: num("CSL_QUOTA_PLAYER_BYTES", d.player_bytes)?,
            rostered_bytes: match get("CSL_QUOTA_ROSTERED_BYTES") {
                None => None,
                Some(_) => Some(num("CSL_QUOTA_ROSTERED_BYTES", 0)?),
            },
            player_daily_bytes: num("CSL_DAILY_UPLOAD_PLAYER_BYTES", d.player_daily_bytes)?,
            rostered_daily_bytes: num("CSL_DAILY_UPLOAD_ROSTERED_BYTES", d.rostered_daily_bytes)?,
            rl_create_per_min: small("CSL_RL_UPLOAD_CREATE_PER_MIN", d.rl_create_per_min)?,
            rl_complete_per_min: small("CSL_RL_UPLOAD_COMPLETE_PER_MIN", d.rl_complete_per_min)?,
        })
    }
}

/// Process-wide policy (read once from the environment; invalid values fall back to the
/// defaults with an error log; call [`validate_env`] at startup to fail fast instead).
pub static POLICY: LazyLock<QuotaPolicy> = LazyLock::new(|| {
    QuotaPolicy::from_lookup(|k| std::env::var(k).ok()).unwrap_or_else(|e| {
        tracing::error!(error = %e, "invalid quota configuration; using defaults");
        QuotaPolicy::default()
    })
});

/// Startup validation hook for `main` (Agent 08a): returns the configuration error, if any.
pub fn validate_env() -> Result<(), String> {
    QuotaPolicy::from_lookup(|k| std::env::var(k).ok()).map(|_| ())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tier {
    Player,
    Rostered,
    Staff,
}

impl Tier {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Player => "player",
            Self::Rostered => "rostered",
            Self::Staff => "staff",
        }
    }
}

/// `(stored-bytes limit, daily limit)`; `None` = unlimited.
pub fn limits(
    policy: &QuotaPolicy,
    user_quota_bytes: u64,
    tier: Tier,
) -> (Option<u64>, Option<u64>) {
    match tier {
        Tier::Staff => (None, None),
        Tier::Rostered => (
            Some(policy.rostered_bytes.unwrap_or(user_quota_bytes)),
            Some(policy.rostered_daily_bytes),
        ),
        Tier::Player => (
            Some(policy.player_bytes.min(user_quota_bytes)),
            Some(policy.player_daily_bytes),
        ),
    }
}

pub async fn tier_of(conn: &mut sqlx::PgConnection, user: &AuthUser) -> Result<Tier, sqlx::Error> {
    if user.is_editor() {
        return Ok(Tier::Staff);
    }
    let steam = i64::try_from(user.steam_id.0).unwrap_or(-1);
    let rostered: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM match_players WHERE steam_id = $1)")
            .bind(steam)
            .fetch_one(&mut *conn)
            .await?;
    Ok(if rostered {
        Tier::Rostered
    } else {
        Tier::Player
    })
}

/// Lock the user row and check that `size` more bytes fit the user's tier. Must run inside the
/// transaction that records the new upload (the lock is held until it commits).
pub async fn check_upload(
    tx: &mut sqlx::PgConnection,
    state: &AppState,
    user: &AuthUser,
    clip_id: Uuid,
    size: u64,
) -> ApiResult<()> {
    sqlx::query("SELECT id FROM users WHERE id = $1 FOR UPDATE")
        .bind(user.user_id.0)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| ApiErr::unauthorized("unknown user"))?;
    let tier = tier_of(tx, user).await?;
    let (quota, daily) = limits(&POLICY, state.cfg.user_quota_bytes, tier);

    if let Some(limit) = quota {
        // Uploaded + in-flight clips, excluding this one.
        let used: i64 = sqlx::query_scalar(
            "SELECT COALESCE(SUM(size_bytes), 0)::bigint FROM clips
             WHERE owner_id = $1 AND id <> $2 AND upload_status IN ('uploaded', 'uploading')",
        )
        .bind(user.user_id.0)
        .bind(clip_id)
        .fetch_one(&mut *tx)
        .await?;
        let used = u64::try_from(used).unwrap_or(0);
        if used.saturating_add(size) > limit {
            return Err(ApiErr::too_large(format!(
                "storage quota exceeded: {} of {} bytes used ({} tier); delete clips to free space",
                used,
                limit,
                tier.as_str()
            ))
            .with_reason(csl_contracts::api::ApiReason::QuotaExceeded)
            .with_extra("tier", json!(tier.as_str()))
            .with_extra("limit_bytes", json!(limit))
            .with_extra("used_bytes", json!(used)));
        }
    }

    if let Some(limit) = daily {
        let since = now_ms() - DAY_MS;
        let row: (i64, Option<i64>) = sqlx::query_as(
            "SELECT COALESCE(SUM(size_bytes), 0)::bigint, MIN(created_at) FROM uploads
             WHERE owner_id = $1 AND created_at > $2
               AND state IN ('creating', 'created', 'uploading', 'completed')",
        )
        .bind(user.user_id.0)
        .bind(since)
        .fetch_one(&mut *tx)
        .await?;
        let used = u64::try_from(row.0).unwrap_or(0);
        if used.saturating_add(size) > limit {
            // Earliest moment the oldest counted upload leaves the window.
            let retry_ms = row.1.map_or(DAY_MS, |oldest| oldest + DAY_MS - now_ms());
            let retry_s = u64::try_from(retry_ms.max(1000) / 1000).unwrap_or(1);
            let mut e = ApiErr::rate_limited(retry_s)
                .with_reason(csl_contracts::api::ApiReason::DailyUploadCap)
                .with_extra("tier", json!(tier.as_str()))
                .with_extra("limit_bytes", json!(limit))
                .with_extra("used_bytes", json!(used));
            e.message = format!(
                "daily upload limit reached: {} of {} bytes in the last 24 h ({} tier)",
                used,
                limit,
                tier.as_str()
            );
            return Err(e);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tiers_and_env() {
        let p = QuotaPolicy::default();
        assert_eq!(
            limits(&p, 50 * GIB, Tier::Player),
            (Some(5 * GIB), Some(5 * GIB))
        );
        assert_eq!(
            limits(&p, 50 * GIB, Tier::Rostered),
            (Some(50 * GIB), Some(20 * GIB))
        );
        assert_eq!(limits(&p, 50 * GIB, Tier::Staff), (None, None));
        // The player tier never exceeds the global per-user quota.
        assert_eq!(limits(&p, GIB, Tier::Player).0, Some(GIB));

        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |k: &str| {
                pairs
                    .iter()
                    .find(|(n, _)| *n == k)
                    .map(|(_, v)| v.to_string())
            }
        };
        let p = QuotaPolicy::from_lookup(env(&[
            ("CSL_QUOTA_PLAYER_BYTES", "1000"),
            ("CSL_QUOTA_ROSTERED_BYTES", "2000"),
            ("CSL_DAILY_UPLOAD_PLAYER_BYTES", "10"),
            ("CSL_RL_UPLOAD_CREATE_PER_MIN", "3"),
        ]))
        .unwrap();
        assert_eq!(p.player_bytes, 1000);
        assert_eq!(p.rostered_bytes, Some(2000));
        assert_eq!(p.player_daily_bytes, 10);
        assert_eq!(p.rl_create_per_min, 3);
        assert!(QuotaPolicy::from_lookup(env(&[("CSL_QUOTA_PLAYER_BYTES", "-1")])).is_err());
        assert!(QuotaPolicy::from_lookup(env(&[("CSL_RL_UPLOAD_CREATE_PER_MIN", "0")])).is_err());
    }
}
