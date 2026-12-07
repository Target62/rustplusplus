//! Periodic maintenance jobs, each on its own configurable interval (F-25):
//!
//! | job | default interval | env | what |
//! |---|---|---|---|
//! | prune | 600 s | `CSL_MAINT_PRUNE_INTERVAL_S` | expired credentials and replay-protection state ([`prune`]) |
//! | pending deletions | 300 s | `CSL_MAINT_DELETIONS_INTERVAL_S`, batch `CSL_MAINT_DELETIONS_BATCH` (100) | retry queued object deletions ([`crate::account::process_pending_deletions`], SEC-009) |
//! | retention | 3600 s | `CSL_MAINT_RETENTION_INTERVAL_S`, batch `CSL_MAINT_RETENTION_BATCH` (1000) | retention periods of `CSL_RETENTION_*` ([`crate::account::retention_tick`], SEC-009) |
//! | upload reaper | 3600 s | `CSL_MAINT_UPLOAD_REAPER_INTERVAL_S`, batch `CSL_MAINT_UPLOAD_REAPER_BATCH` (100); age `CSL_UPLOAD_REAP_AFTER_S` (3 d) | abort uploads stuck in `created`/`uploading` ([`crate::uploads::reap_stale_uploads`], F-77) |
//! | sha256 verifier | 60 s | `CSL_MAINT_SHA256_INTERVAL_S`, `CSL_MAINT_SHA256_BATCH` (20), `CSL_MAINT_SHA256_MAX_BYTES` (20 GiB), `CSL_MAINT_SHA256_CONCURRENCY` (2), `CSL_MAINT_SHA256_MAX_ATTEMPTS` (5) | hash uploaded objects, quarantine mismatches ([`crate::verifier`], F-27) |
//!
//! An interval of `0` disables that job. Each job first runs one interval after start, so a
//! crash-looping process does not hammer the database or the object store. Jobs run one at a
//! time in a single task; every job is idempotent and bounded by its batch size, so running
//! them on several API instances at once is safe (just redundant). The sha256 verifier runs in
//! its own task (a run can take minutes on multi-GB clips and must not delay the other jobs);
//! it claims work with `FOR UPDATE SKIP LOCKED` + a lease, so instances share the queue.
//!
//! **`postgres` cluster mode (ADR-0018, task 15).** The four jobs above the verifier (prune,
//! pending deletions, retention, upload reaper) run only on the instance that holds the
//! maintenance role (`CSLLDMNT`): at every tick [`gate`] checks the role and the lease
//! ([`crate::cluster::ClusterStatus::check_lease`]) and skips the run on any other instance.
//! A run that returns `Ok` records `maintenance_runs.last_success_at` ([`record_success`]); a
//! failed or panicked run records nothing, so the job's age in the cluster health object keeps
//! growing. The verifier and its recheck, the key-ring tick and the refresh-counter log run on
//! every instance. `single` mode behaves as before: no gate, nothing recorded.
//!
//! The ADR-0017 key-ring tick and the refresh-counter log each have their own ticker task, so a
//! long job never delays them and (ADR-0018, phase 2) they keep running on an instance that is
//! not the maintenance leader. The tables the prune job also cleans, `realtime_outbox` and
//! `api_instances` (ADR-0018), are only ever written in `postgres` mode.
//!
//! Supervision (T2.15, m-4): every run is wrapped in [`supervised`], so a panicking job is
//! logged at `error`, counted ([`job_panics`]) and retried at its next interval instead of
//! silently stopping until a restart. On shutdown, [`Maintenance::shutdown`] stops new runs and
//! gives a run in progress a grace period. A verifier that is not running anyway (disabled,
//! or every instance down) shows as a growing `sha256_oldest_pending_at` in
//! `GET /v1/admin/storage`.

use crate::cluster::{LeaderError, Role};
use crate::config::{ClusterMode, ConfigResult, bail};
use crate::state::{AppState, now_ms};
use futures_util::FutureExt;
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tokio::sync::watch;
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
    /// F-77 stuck-upload reaper.
    pub upload_reaper_every: Option<Duration>,
    /// Uploads reaped per run.
    pub upload_reaper_batch: i64,
    /// F-27 sha256 verifier.
    pub sha256: crate::verifier::VerifierConfig,
}

impl Default for MaintenanceConfig {
    fn default() -> Self {
        Self {
            prune_every: Some(Duration::from_secs(600)),
            deletions_every: Some(Duration::from_secs(300)),
            deletions_batch: 100,
            retention_every: Some(Duration::from_secs(3600)),
            retention_batch: 1000,
            upload_reaper_every: Some(Duration::from_secs(3600)),
            upload_reaper_batch: 100,
            sha256: crate::verifier::VerifierConfig::default(),
        }
    }
}

impl MaintenanceConfig {
    /// Parse `CSL_MAINT_*` (`opt` returns trimmed, non-empty values).
    pub fn from_lookup(opt: &impl Fn(&str) -> Option<String>) -> ConfigResult<Self> {
        let d = Self::default();
        let every = |k: &str, default: Option<Duration>| -> ConfigResult<Option<Duration>> {
            match opt(k) {
                None => Ok(default),
                Some(v) => match v.parse::<u64>() {
                    Ok(0) => Ok(None),
                    Ok(s) if s <= 7 * 24 * 3600 => Ok(Some(Duration::from_secs(s))),
                    _ => bail!("{k} must be a number of seconds (0 disables, max 604800)"),
                },
            }
        };
        let batch = |k: &str, default: i64| -> ConfigResult<i64> {
            match opt(k) {
                None => Ok(default),
                Some(v) => match v.parse::<i64>() {
                    Ok(n) if (1..=100_000).contains(&n) => Ok(n),
                    _ => bail!("{k} must be 1..=100000"),
                },
            }
        };
        let v = crate::verifier::VerifierConfig::default();
        let sha256 = crate::verifier::VerifierConfig {
            every: every("CSL_MAINT_SHA256_INTERVAL_S", v.every)?,
            batch: batch("CSL_MAINT_SHA256_BATCH", v.batch)?,
            max_bytes: match opt("CSL_MAINT_SHA256_MAX_BYTES") {
                None => v.max_bytes,
                Some(s) => match s.parse::<u64>() {
                    Ok(n) if n >= 1024 * 1024 => n,
                    _ => bail!("CSL_MAINT_SHA256_MAX_BYTES must be a number of bytes >= 1048576"),
                },
            },
            concurrency: match opt("CSL_MAINT_SHA256_CONCURRENCY") {
                None => v.concurrency,
                Some(s) => match s.parse::<usize>() {
                    Ok(n) if (1..=16).contains(&n) => n,
                    _ => bail!("CSL_MAINT_SHA256_CONCURRENCY must be 1..=16"),
                },
            },
            max_attempts: match opt("CSL_MAINT_SHA256_MAX_ATTEMPTS") {
                None => v.max_attempts,
                Some(s) => match s.parse::<i32>() {
                    Ok(n) if (1..=100).contains(&n) => n,
                    _ => bail!("CSL_MAINT_SHA256_MAX_ATTEMPTS must be 1..=100"),
                },
            },
        };
        Ok(Self {
            sha256,
            prune_every: every("CSL_MAINT_PRUNE_INTERVAL_S", d.prune_every)?,
            deletions_every: every("CSL_MAINT_DELETIONS_INTERVAL_S", d.deletions_every)?,
            deletions_batch: batch("CSL_MAINT_DELETIONS_BATCH", d.deletions_batch)?,
            retention_every: every("CSL_MAINT_RETENTION_INTERVAL_S", d.retention_every)?,
            retention_batch: batch("CSL_MAINT_RETENTION_BATCH", d.retention_batch)?,
            upload_reaper_every: every(
                "CSL_MAINT_UPLOAD_REAPER_INTERVAL_S",
                d.upload_reaper_every,
            )?,
            upload_reaper_batch: batch("CSL_MAINT_UPLOAD_REAPER_BATCH", d.upload_reaper_batch)?,
        })
    }
}

/// ADR-0018 Decision 5: prune of `realtime_outbox` (rows live 10 min). `now()` is stable, so
/// the planner can use `realtime_outbox_created_idx` (T2.87 item 2; tested with `EXPLAIN`).
pub const PRUNE_OUTBOX_SQL: &str =
    "DELETE FROM realtime_outbox WHERE created_at < now() - interval '10 minutes'";
/// ADR-0018 Decision 5: prune of `api_instances` (unseen for 10 min), `now()` as above.
pub const PRUNE_INSTANCES_SQL: &str =
    "DELETE FROM api_instances WHERE last_seen_at < now() - interval '10 minutes'";

/// Delete expired access tokens, old Steam nonces and long-dead device requests; abort upload
/// reservations left in `creating` (M-1).
pub async fn prune(state: &AppState) -> Result<u64, sqlx::Error> {
    let now = now_ms();
    let mut n = 0;
    n += sqlx::query("DELETE FROM access_tokens WHERE expires_at < $1")
        .bind(now)
        .execute(&state.db)
        .await?
        .rows_affected();
    // ADR-0017 (RE-1): backstop for the synchronous erasure of refresh-successor nonce material
    // older than the retry window. `UPDATE` has no `SKIP LOCKED`, so the rows are picked in a
    // subselect: one held by a concurrent refresh is skipped (never waited for, which could
    // deadlock against the refresh lock order) and caught by the next run.
    n += sqlx::query(
        "UPDATE refresh_tokens
            SET successor_nonce = NULL, successor_key_epoch = NULL, used_ip_mac = NULL
          WHERE id IN (SELECT id FROM refresh_tokens
                        WHERE successor_nonce IS NOT NULL AND used_at < $1
                        FOR UPDATE SKIP LOCKED)",
    )
    .bind(now - crate::auth::to_ms(state.cfg.refresh_grace_s))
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
    // ADR-0016: monitoring credentials 90 days after revocation or expiry.
    n += sqlx::query("DELETE FROM monitoring_credentials WHERE revoked_at < $1 OR expires_at < $1")
        .bind(now - 90 * 86_400_000)
        .execute(&state.db)
        .await?
        .rows_affected();
    // ADR-0018: stale cluster rows, in both modes. `single` never writes these tables, but a
    // rollback from `postgres` leaves rows behind. Database time, like the columns (RE-14):
    // outbox rows live 10 minutes, instance rows are dropped when unseen for 10 minutes. The
    // cutoff is `now()` (stable), never an inline `clock_timestamp()`: a volatile expression
    // cannot be an index bound, so the delete would scan the table instead of using
    // `realtime_outbox_created_idx` (T2.87 item 2).
    n += sqlx::query(PRUNE_OUTBOX_SQL)
        .execute(&state.db)
        .await?
        .rows_affected();
    n += sqlx::query(PRUNE_INSTANCES_SQL)
        .execute(&state.db)
        .await?
        .rows_affected();
    // Sequence numbers that fell out of the replay window can never be accepted again.
    n += crate::seqguard::prune(&state.db).await?;
    // M-1: upload reservations orphaned between reserve and provider call.
    n += crate::uploads::abort_stale_reservations(state).await?;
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

/// One run of the F-77 stuck-upload reaper with the process-wide `CSL_UPLOAD_REAP_AFTER_S`.
pub async fn run_upload_reaper(
    state: &AppState,
) -> Result<crate::uploads::ReapReport, sqlx::Error> {
    crate::uploads::reap_stale_uploads(
        state,
        state.cfg.upload_reap_after,
        state.cfg.maintenance.upload_reaper_batch,
    )
    .await
}

/// ADR-0017 Decision 7: log the refresh outcome counters (cumulative since start), once per
/// prune interval (own ticker, ADR-0018) and only after the first refresh activity. Counts only, no secrets.
fn log_refresh_stats(state: &AppState) {
    let s = state.refresh_stats.snapshot();
    if s.is_zero() {
        return;
    }
    let reuse: String = s
        .reuse
        .iter()
        .map(|(n, c)| format!("{n}={c}"))
        .collect::<Vec<_>>()
        .join(",");
    tracing::info!(
        rotations_armed = s.rotations_armed,
        unarmed_grace_off = s.rotations_unarmed_grace_off,
        unarmed_address_not_vouched = s.rotations_unarmed_address_not_vouched,
        unarmed_token_format = s.rotations_unarmed_token_format,
        replays = s.replays,
        invalid = s.invalid,
        reuse = %reuse,
        "refresh counters"
    );
}

/// Job names in `maintenance_runs` (ADR-0018 Decision 5): the four jobs behind the maintenance
/// leader. The health object ages exactly these.
pub const JOB_PRUNE: &str = "prune";
pub const JOB_PENDING_DELETIONS: &str = "pending_deletions";
pub const JOB_RETENTION: &str = "retention";
pub const JOB_UPLOAD_REAPER: &str = "upload_reaper";

/// May the leader-only job `job` run now (ADR-0018 task 15)? `single` mode: always. `postgres`
/// mode: only while this instance holds the maintenance role with a fresh lease; the check runs
/// before every job, so a demoted instance starts nothing. A `postgres`-mode state without an
/// installed runtime never runs them (fail closed: it cannot know it is the leader).
fn gate(state: &AppState, job: &'static str) -> bool {
    if state.cfg.cluster_mode != ClusterMode::Postgres {
        return true;
    }
    let Some(cluster) = state.cluster() else {
        return false;
    };
    match cluster.check_lease(Role::Maintenance) {
        Ok(()) => true,
        Err(LeaderError::NotLeader(_)) => false,
        Err(e) => {
            tracing::warn!(job, error = %e, "maintenance job not run: lease check failed");
            false
        }
    }
}

/// Record that `job` succeeded, in database time (`maintenance_runs.last_success_at`). Only in
/// `postgres` mode (`single` never writes the cluster tables).
async fn record_success(state: &AppState, job: &'static str) {
    let Some(cluster) = state.cluster() else {
        return;
    };
    let r = sqlx::query(
        "INSERT INTO maintenance_runs (job, last_success_at, instance_id)
         VALUES ($1, clock_timestamp(), $2)
         ON CONFLICT (job) DO UPDATE SET last_success_at = EXCLUDED.last_success_at,
                                         instance_id = EXCLUDED.instance_id",
    )
    .bind(job)
    .bind(cluster.bus().instance())
    .execute(&state.db)
    .await;
    if let Err(e) = r {
        tracing::warn!(job, error = %e, "recording the maintenance job's success failed");
    }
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

/// One run of the sha256 verifier (F-27).
pub async fn run_sha256_verifier(
    state: &AppState,
) -> Result<crate::verifier::VerifyReport, sqlx::Error> {
    crate::verifier::run_once(state).await
}

/// Run one job, containing a panic (T2.15, m-4): a panicking run is logged at `error` and
/// counted ([`job_panics`]), and the job runs again at its next interval instead of stopping
/// for good until a restart. `AssertUnwindSafe` is sound here: every job is a fresh,
/// idempotent run over the database and the object store, and the only in-process shared
/// state it touches (the hub) recovers poisoned locks.
async fn supervised<T>(job: &'static str, fut: impl Future<Output = T>) -> Option<T> {
    match AssertUnwindSafe(fut).catch_unwind().await {
        Ok(v) => Some(v),
        Err(panic) => {
            JOB_PANICS.fetch_add(1, Ordering::Relaxed);
            let msg = panic
                .downcast_ref::<&str>()
                .map(|s| (*s).to_owned())
                .or_else(|| panic.downcast_ref::<String>().cloned())
                .unwrap_or_default();
            tracing::error!(
                job,
                panic = %msg,
                "maintenance job panicked; it runs again at its next interval"
            );
            None
        }
    }
}

/// DEV/TEST ONLY: ticks of the ADR-0017 key-ring ticker in this process (a test observes that
/// the ticker runs on an instance that is not the maintenance leader). Compiled out of release
/// builds.
#[cfg(debug_assertions)]
static KEY_TICKS: AtomicU64 = AtomicU64::new(0);

/// DEV/TEST ONLY: see [`KEY_TICKS`].
#[cfg(debug_assertions)]
pub fn key_ticks() -> u64 {
    KEY_TICKS.load(Ordering::Relaxed)
}

static JOB_PANICS: AtomicU64 = AtomicU64::new(0);

/// Maintenance job runs that panicked since the process started (all jobs; m-4).
pub fn job_panics() -> u64 {
    JOB_PANICS.load(Ordering::Relaxed)
}

/// Resolves once [`Maintenance::shutdown`] asked the loops to stop. A dropped handle never
/// stops them (they then run until the process exits, as before m-4).
async fn stopped(stop: &mut watch::Receiver<bool>) {
    if stop.wait_for(|s| *s).await.is_err() {
        std::future::pending::<()>().await;
    }
}

/// The sha256 verifier's own loop (see the module docs).
fn spawn_verifier(
    state: AppState,
    mut stop: watch::Receiver<bool>,
) -> Option<tokio::task::JoinHandle<()>> {
    let mut t = ticker(state.cfg.maintenance.sha256.every)?;
    Some(tokio::spawn(async move {
        loop {
            tokio::select! {
                biased;
                () = stopped(&mut stop) => return,
                _ = t.tick() => {}
            }
            match supervised("sha256_verifier", run_sha256_verifier(&state)).await {
                Some(Ok(r)) if r.claimed > 0 => tracing::info!(
                    claimed = r.claimed,
                    verified = r.verified,
                    mismatched = r.mismatched,
                    retried = r.retried,
                    failed = r.failed,
                    "sha256 verification run"
                ),
                Some(Ok(_)) | None => {}
                Some(Err(e)) => tracing::warn!(error = %e, "sha256 verification run failed"),
            }
            // F-67: clips an operator marked for a file audio check (cheap when none are).
            match supervised("file_audio_recheck", crate::verifier::recheck_once(&state)).await {
                Some(Ok(r)) if r.claimed > 0 => tracing::info!(
                    claimed = r.claimed,
                    checked = r.checked,
                    retried = r.retried,
                    failed = r.failed,
                    "file audio recheck run"
                ),
                Some(Ok(_)) | None => {}
                Some(Err(e)) => tracing::warn!(error = %e, "file audio recheck run failed"),
            }
        }
    }))
}

/// The running maintenance tasks ([`spawn`]). Dropping the handle leaves them running (like a
/// `JoinHandle`); stop them with [`Maintenance::shutdown`] (graceful) or
/// [`Maintenance::abort`].
pub struct Maintenance {
    stop: watch::Sender<bool>,
    tasks: Vec<tokio::task::JoinHandle<()>>,
}

impl Maintenance {
    /// Graceful stop (m-4): no new run starts; a run in progress may finish within `grace`,
    /// after which it is aborted. Aborting is safe: every job is idempotent, and a claimed
    /// sha256 verification is retried once its lease ends.
    pub async fn shutdown(self, grace: Duration) {
        let _ = self.stop.send(true);
        let deadline = Instant::now() + grace;
        for mut task in self.tasks {
            if tokio::time::timeout_at(deadline, &mut task).await.is_err() {
                tracing::warn!("maintenance run still busy at shutdown; aborting it");
                task.abort();
            }
        }
    }

    /// Stop at once (tests).
    pub fn abort(&self) {
        for t in &self.tasks {
            t.abort();
        }
    }
}

/// The ADR-0017 key-ring tick loop, independent of the job loop.
fn spawn_key_ticker(
    state: AppState,
    every: Duration,
    mut stop: watch::Receiver<bool>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut t = ticker(Some(every));
        loop {
            tokio::select! {
                biased;
                () = stopped(&mut stop) => return,
                () = tick(&mut t) => {
                    #[cfg(debug_assertions)]
                    KEY_TICKS.fetch_add(1, Ordering::Relaxed);
                    state.refresh_keys.tick();
                }
            }
        }
    })
}

/// The ADR-0017 refresh-counter log loop (ADR-0018 Decision 5): every instance logs its own
/// counters on the prune interval, independent of the job loop. It used to be the tail of the
/// prune arm, which a maintenance leader election would have switched off on every other
/// instance (and a long prune run delays).
fn spawn_refresh_counter_ticker(
    state: AppState,
    every: Duration,
    mut stop: watch::Receiver<bool>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut t = ticker(Some(every));
        loop {
            tokio::select! {
                biased;
                () = stopped(&mut stop) => return,
                () = tick(&mut t) => log_refresh_stats(&state),
            }
        }
    })
}

/// Start the maintenance tasks: the main job loop, the sha256 verifier loop and the two small
/// tickers (key ring, refresh counters). Each run is supervised ([`supervised`]): a panic is logged and counted, and the loop goes on.
pub fn spawn(state: AppState) -> Maintenance {
    let (stop_tx, stop) = watch::channel(false);
    let mut tasks: Vec<_> = spawn_verifier(state.clone(), stop.clone())
        .into_iter()
        .collect();
    // ADR-0017 (T77-04): the key-ring tick runs in its own task so a long maintenance job
    // cannot delay it; an idle process still drops expired derivation keys within one tick.
    if state.cfg.refresh_grace_s > 0 {
        tasks.push(spawn_key_ticker(
            state.clone(),
            crate::crypto::tick_every(state.cfg.refresh_grace_s),
            stop.clone(),
        ));
    }
    // ADR-0018 Decision 5: the refresh counters log on their own ticker, at the prune interval
    // (a disabled prune interval, `0`, still means no counter log, as before).
    if let Some(every) = state.cfg.maintenance.prune_every {
        tasks.push(spawn_refresh_counter_ticker(
            state.clone(),
            every,
            stop.clone(),
        ));
    }
    let mut stop_main = stop;
    tasks.push(tokio::spawn(async move {
        let m = state.cfg.maintenance.clone();
        tracing::info!(
            prune_s = m.prune_every.map(|d| d.as_secs()),
            deletions_s = m.deletions_every.map(|d| d.as_secs()),
            retention_s = m.retention_every.map(|d| d.as_secs()),
            upload_reaper_s = m.upload_reaper_every.map(|d| d.as_secs()),
            sha256_s = m.sha256.every.map(|d| d.as_secs()),
            "maintenance scheduled"
        );
        let (mut prune_t, mut del_t, mut ret_t, mut reap_t) = (
            ticker(m.prune_every),
            ticker(m.deletions_every),
            ticker(m.retention_every),
            ticker(m.upload_reaper_every),
        );
        loop {
            tokio::select! {
                biased;
                () = stopped(&mut stop_main) => return,
                () = tick(&mut prune_t) => if gate(&state, JOB_PRUNE) {
                    match supervised("prune", prune(&state)).await {
                        Some(Ok(n)) => {
                            if n > 0 { tracing::info!(rows = n, "pruned expired rows"); }
                            record_success(&state, JOB_PRUNE).await;
                        }
                        None => {}
                        Some(Err(e)) => tracing::warn!(error = %e, "prune failed"),
                    }
                },
                () = tick(&mut del_t) => if gate(&state, JOB_PENDING_DELETIONS) {
                    match supervised("pending_deletions", run_pending_deletions(&state)).await {
                        Some(Ok(n)) => {
                            if n > 0 { tracing::info!(objects = n, "processed pending object deletions"); }
                            record_success(&state, JOB_PENDING_DELETIONS).await;
                        }
                        None => {}
                        Some(Err(e)) => tracing::warn!(error = %e, "pending object deletions failed"),
                    }
                },
                () = tick(&mut reap_t) => if gate(&state, JOB_UPLOAD_REAPER) {
                    match supervised("upload_reaper", run_upload_reaper(&state)).await {
                        Some(Ok(r)) => {
                            if r != crate::uploads::ReapReport::default() {
                                tracing::info!(
                                    reaped = r.reaped,
                                    provider_abort_failed = r.provider_abort_failed,
                                    assembled_at_provider = r.assembled_at_provider,
                                    assembled_object_kept = r.assembled_object_kept,
                                    "reaped stuck uploads"
                                );
                            }
                            record_success(&state, JOB_UPLOAD_REAPER).await;
                        }
                        None => {}
                        Some(Err(e)) => tracing::warn!(error = %e, "upload reaper failed"),
                    }
                },
                () = tick(&mut ret_t) => if gate(&state, JOB_RETENTION) {
                    match supervised("retention", run_retention(&state)).await {
                        Some(Ok(r)) => {
                            if r != crate::account::RetentionReport::default() {
                                tracing::info!(
                                    audit_rows = r.audit_rows,
                                    telemetry_rows = r.telemetry_rows,
                                    highlight_rows = r.highlight_rows,
                                    expired_clips = r.expired_clips,
                                    "retention applied"
                                );
                            }
                            record_success(&state, JOB_RETENTION).await;
                        }
                        None => {}
                        Some(Err(e)) => tracing::warn!(error = %e, "retention failed"),
                    }
                },
            }
        }
    }));
    Maintenance {
        stop: stop_tx,
        tasks,
    }
}
