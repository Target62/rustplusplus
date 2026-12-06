//! Periodic maintenance jobs, each on its own configurable interval (F-25):
//!
//! | job | default interval | env | what |
//! |---|---|---|---|
//! | prune | 600 s | `CSL_MAINT_PRUNE_INTERVAL_S` | expired credentials and replay-protection state ([`prune`]) |
//! | pending deletions | 300 s | `CSL_MAINT_DELETIONS_INTERVAL_S`, batch `CSL_MAINT_DELETIONS_BATCH` (100) | retry queued object deletions ([`crate::account::process_pending_deletions`], SEC-009) |
//! | retention | 3600 s | `CSL_MAINT_RETENTION_INTERVAL_S`, batch `CSL_MAINT_RETENTION_BATCH` (1000) | retention periods of `CSL_RETENTION_*` ([`crate::account::retention_tick`], SEC-009) |
//!
//! An interval of `0` disables that job. Each job first runs one interval after start, so a
//! crash-looping process does not hammer the database or the object store. Jobs run one at a
//! time in a single task; every job is idempotent and bounded by its batch size, so running
//! them on several API instances at once is safe (just redundant).

use crate::state::{AppState, now_ms};
use anyhow::bail;
use std::time::Duration;
use tokio::time::{Instant, Interval, MissedTickBehavior};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MaintenanceConfig {
    /// `None` = disabled.
    pub prune_every: Option<Duration>,
    pub deletions_every: Option<Duration>,
    /// Queued object deletions retried per run.
    pub deletions_batch: i64,
    pub retention_every: Option<Duration>,
    /// Rows (and clip `HEAD`s) per retention rule per run.
    pub retention_batch: i64,
}

impl Default for MaintenanceConfig {
    fn default() -> Self {
        Self {
            prune_every: Some(Duration::from_secs(600)),
            deletions_every: Some(Duration::from_secs(300)),
            deletions_batch: 100,
            retention_every: Some(Duration::from_secs(3600)),
            retention_batch: 1000,
        }
    }
}

impl MaintenanceConfig {
    /// Parse `CSL_MAINT_*` (`opt` returns trimmed, non-empty values).
    pub fn from_lookup(opt: &impl Fn(&str) -> Option<String>) -> anyhow::Result<Self> {
        let d = Self::default();
        let every = |k: &str, default: Option<Duration>| -> anyhow::Result<Option<Duration>> {
            match opt(k) {
                None => Ok(default),
                Some(v) => match v.parse::<u64>() {
                    Ok(0) => Ok(None),
                    Ok(s) if s <= 7 * 24 * 3600 => Ok(Some(Duration::from_secs(s))),
                    _ => bail!("{k} must be a number of seconds (0 disables, max 604800)"),
                },
            }
        };
        let batch = |k: &str, default: i64| -> anyhow::Result<i64> {
            match opt(k) {
                None => Ok(default),
                Some(v) => match v.parse::<i64>() {
                    Ok(n) if (1..=100_000).contains(&n) => Ok(n),
                    _ => bail!("{k} must be 1..=100000"),
                },
            }
        };
        Ok(Self {
            prune_every: every("CSL_MAINT_PRUNE_INTERVAL_S", d.prune_every)?,
            deletions_every: every("CSL_MAINT_DELETIONS_INTERVAL_S", d.deletions_every)?,
            deletions_batch: batch("CSL_MAINT_DELETIONS_BATCH", d.deletions_batch)?,
            retention_every: every("CSL_MAINT_RETENTION_INTERVAL_S", d.retention_every)?,
            retention_batch: batch("CSL_MAINT_RETENTION_BATCH", d.retention_batch)?,
        })
    }
}

/// Delete expired access tokens, old Steam nonces and long-dead device requests.
pub async fn prune(state: &AppState) -> Result<u64, sqlx::Error> {
    let now = now_ms();
    let mut n = 0;
    n += sqlx::query("DELETE FROM access_tokens WHERE expires_at < $1")
        .bind(now)
        .execute(&state.db)
        .await?
        .rows_affected();
    // Nonces older than the accepted skew can never validate again.
    n += sqlx::query("DELETE FROM steam_nonces WHERE seen_at < $1")
        .bind(now - 3_600_000)
        .execute(&state.db)
        .await?
        .rows_affected();
    n += sqlx::query("DELETE FROM device_auth_requests WHERE expires_at < $1")
        .bind(now - 86_400_000)
        .execute(&state.db)
        .await?
        .rows_affected();
    n += sqlx::query("DELETE FROM token_families WHERE expires_at < $1")
        .bind(now - 86_400_000)
        .execute(&state.db)
        .await?
        .rows_affected();
    // Sequence numbers that fell out of the replay window can never be accepted again.
    n += crate::seqguard::prune(&state.db).await?;
    Ok(n)
}

/// One run of the pending-deletions job (SEC-009); returns the number of objects deleted.
pub async fn run_pending_deletions(state: &AppState) -> Result<usize, sqlx::Error> {
    crate::account::process_pending_deletions(state, state.cfg.maintenance.deletions_batch).await
}

/// One run of the retention job (SEC-009) with the process-wide `CSL_RETENTION_*` policy.
pub async fn run_retention(
    state: &AppState,
) -> Result<crate::account::RetentionReport, sqlx::Error> {
    crate::account::retention_tick(
        state,
        &crate::account::RETENTION,
        state.cfg.maintenance.retention_batch,
    )
    .await
}

fn ticker(every: Option<Duration>) -> Option<Interval> {
    every.map(|p| {
        let mut i = tokio::time::interval_at(Instant::now() + p, p);
        i.set_missed_tick_behavior(MissedTickBehavior::Delay);
        i
    })
}

/// Next tick of an optional interval; a disabled job never ticks.
async fn tick(i: &mut Option<Interval>) {
    match i {
        Some(i) => {
            i.tick().await;
        }
        None => std::future::pending::<()>().await,
    }
}

/// Start the maintenance task (runs until the process exits).
pub fn spawn(state: AppState) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let m = state.cfg.maintenance.clone();
        tracing::info!(
            prune_s = m.prune_every.map(|d| d.as_secs()),
            deletions_s = m.deletions_every.map(|d| d.as_secs()),
            retention_s = m.retention_every.map(|d| d.as_secs()),
            "maintenance scheduled"
        );
        let (mut prune_t, mut del_t, mut ret_t) = (
            ticker(m.prune_every),
            ticker(m.deletions_every),
            ticker(m.retention_every),
        );
        loop {
            tokio::select! {
                () = tick(&mut prune_t) => match prune(&state).await {
                    Ok(n) if n > 0 => tracing::info!(rows = n, "pruned expired rows"),
                    Ok(_) => {}
                    Err(e) => tracing::warn!(error = %e, "prune failed"),
                },
                () = tick(&mut del_t) => match run_pending_deletions(&state).await {
                    Ok(n) if n > 0 => tracing::info!(objects = n, "processed pending object deletions"),
                    Ok(_) => {}
                    Err(e) => tracing::warn!(error = %e, "pending object deletions failed"),
                },
                () = tick(&mut ret_t) => match run_retention(&state).await {
                    Ok(r) if r != crate::account::RetentionReport::default() => tracing::info!(
                        audit_rows = r.audit_rows,
                        telemetry_rows = r.telemetry_rows,
                        highlight_rows = r.highlight_rows,
                        expired_clips = r.expired_clips,
                        "retention applied"
                    ),
                    Ok(_) => {}
                    Err(e) => tracing::warn!(error = %e, "retention failed"),
                },
            }
        }
    })
}
