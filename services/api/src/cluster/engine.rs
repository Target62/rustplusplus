//! ADR-0018 task 14: the engine leader's driver.
//!
//! In `postgres` mode ingest does not call the highlight sink. One instance, the holder of
//! `CSLLDENG`, runs the engines. [`EngineDriver`] runs on every instance and does two things:
//!
//! * on **every** instance, a reader keeps [`EngineSink`]'s copy of the `engine_stats_snapshots`
//!   row fresh, so both telemetry-stats routes answer the same everywhere (Decision 7);
//! * on the instance that **holds the engine role**, a *tenure*: restore from the snapshots (the
//!   replay is not counted into the SEC-307 counters, RE-22), then feed the engines gap-free
//!   from the outbox per server (`watermark < id <= X`, from `in`, from catch-up, and every
//!   second while the leader session's own `hb` sends fail), tick them, write the fenced
//!   snapshots and the stats row every snapshot period, and publish finalized highlights through
//!   the fenced highlight transaction (whose `hl` reaches the owner's sockets on every instance).
//!   A demotion, a fenced write that fails or the end of the process ends the tenure: the engines
//!   are dropped **without** flushing (the fence, not the tenure, carries safety). On a graceful
//!   stop the tenure first writes one last fenced snapshot flush.
//!
//! The driver never writes over the main pool: every write of the engine is a fenced write on
//! the leader session ([`ClusterStatus::fenced_snapshots`] and friends).

use super::leader::{HighlightRow, LeaderError, Role, Roles};
use super::runtime::ClusterStatus;
use crate::highlights::{EngineSink, HighlightSink};
use crate::state::{AppState, now_ms};
use csl_contracts::api::TelemetryEngineStats;
use csl_contracts::highlight::Highlight;
use csl_contracts::ids::ServerId;
use sqlx::Row;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use uuid::Uuid;

/// Timings of the driver. [`DriverConfig::from_state`] holds the ADR's values; tests shorten them.
#[derive(Debug, Clone)]
pub struct DriverConfig {
    /// `CSL_HIGHLIGHT_TICK_MS` (500 ms).
    pub tick: Duration,
    /// `CSL_HIGHLIGHT_SNAPSHOT_S` (5 s): snapshots and the stats row.
    pub snapshot_every: Duration,
    /// The feed period while the leader session's own `hb` sends fail (1 s).
    pub fast_feed: Duration,
    /// How often every instance re-reads the stats row (5 s).
    pub stats_refresh: Duration,
    /// Pause before a failed restore is retried (1 s).
    pub restore_retry: Duration,
}

impl DriverConfig {
    pub fn from_state(state: &AppState) -> Self {
        Self {
            tick: state.cfg.highlight_tick,
            snapshot_every: state
                .cfg
                .highlight_snapshot_every
                .max(Duration::from_secs(1)),
            fast_feed: Duration::from_secs(1),
            stats_refresh: Duration::from_secs(5),
            restore_retry: Duration::from_secs(1),
        }
    }
}

/// Counters for tests and diagnostics.
#[derive(Debug, Default)]
struct DriverStats {
    tenures: std::sync::atomic::AtomicU64,
    published: std::sync::atomic::AtomicU64,
    stats_rows: std::sync::atomic::AtomicU64,
}

/// Ceiling of the pause between failed tenures (R105-11).
const RESTORE_BACKOFF_MAX: Duration = Duration::from_secs(60);

/// A task that is aborted when its owner is dropped or aborted.
struct AbortOnDrop(JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// See the module docs.
pub struct EngineDriver {
    /// Only the pool (not the whole state: the state holds the driver).
    db: sqlx::PgPool,
    sink: Arc<EngineSink>,
    status: Arc<ClusterStatus>,
    cfg: DriverConfig,
    stop: watch::Sender<bool>,
    tasks: Mutex<Vec<JoinHandle<()>>>,
    stats: DriverStats,
}

impl EngineDriver {
    /// Start the driver of this instance and install it on the state (the `in` handler and
    /// catch-up reach it there). `sink` must be the state's sink, built with
    /// [`EngineSink::with_cluster`].
    pub fn start(
        state: &AppState,
        sink: Arc<EngineSink>,
        status: Arc<ClusterStatus>,
    ) -> Arc<EngineDriver> {
        Self::start_with(state, sink, status, DriverConfig::from_state(state))
    }

    pub fn start_with(
        state: &AppState,
        sink: Arc<EngineSink>,
        status: Arc<ClusterStatus>,
        cfg: DriverConfig,
    ) -> Arc<EngineDriver> {
        let d = Arc::new(EngineDriver {
            db: state.db.clone(),
            sink,
            status,
            cfg,
            stop: watch::channel(false).0,
            tasks: Mutex::new(Vec::new()),
            stats: DriverStats::default(),
        });
        let leader = tokio::spawn(d.clone().leader_loop(d.stop.subscribe()));
        let reader = tokio::spawn(d.clone().stats_reader(d.stop.subscribe()));
        d.tasks
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .extend([leader, reader]);
        state.install_engine(d.clone());
        d
    }

    /// Stop the tenure (with one last fenced snapshot flush if this instance still leads) and
    /// the reader. Call it **before** [`super::Cluster::shutdown`], which closes the leader
    /// session the flush needs.
    pub async fn shutdown(&self, timeout: Duration) {
        self.stop.send_replace(true);
        let tasks = std::mem::take(&mut *self.tasks.lock().unwrap_or_else(|p| p.into_inner()));
        for t in tasks {
            let abort = t.abort_handle();
            if tokio::time::timeout(timeout, t).await.is_err() {
                abort.abort();
            }
        }
        self.sink.end_tenure().await;
    }

    /// Tenures started on this instance.
    pub fn tenures(&self) -> u64 {
        self.stats
            .tenures
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Highlights this instance's leader handed to the fenced transaction.
    pub fn published(&self) -> u64 {
        self.stats
            .published
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Stats rows this instance's leader wrote.
    pub fn stats_rows_written(&self) -> u64 {
        self.stats
            .stats_rows
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    // ------------------------------------------------------------------ the feed

    /// An `in` for outbox row `outbox` (the handler of the listener): on the leader, feed that
    /// row's server up to it. Anywhere else, nothing.
    pub async fn on_in(&self, outbox: i64) -> Result<(), sqlx::Error> {
        if !self.leading() {
            return Ok(());
        }
        let server: Option<Uuid> =
            sqlx::query_scalar("SELECT server_id FROM realtime_outbox WHERE id = $1")
                .bind(outbox)
                .fetch_optional(&self.db)
                .await?;
        let Some(server) = server else {
            return Ok(()); // pruned: nothing to feed
        };
        let found = self.sink.feed_outbox(server, Some(outbox)).await?;
        let _ = self
            .publish(found.into_iter().map(|h| (ServerId(server), h)))
            .await;
        Ok(())
    }

    /// Catch-up step 4 and the 1 s feed: every server whose newest outbox row is above its
    /// watermark is fed up to it. Returns `false` when a publish ended the tenure.
    pub async fn feed_all(&self) -> Result<bool, sqlx::Error> {
        if !self.leading() {
            return Ok(true);
        }
        for (server, upto) in self.sink.servers_behind().await? {
            let found = self.sink.feed_outbox(server, Some(upto)).await?;
            if !self
                .publish(found.into_iter().map(|h| (ServerId(server), h)))
                .await
            {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn leading(&self) -> bool {
        self.sink.tenure_active() && self.status.holds(Role::Engine)
    }

    // ------------------------------------------------------------------ publishing

    /// Store and announce finalized highlights through the fenced transaction. A row error is
    /// skipped (the runtime logged and counted it); any other failure means the role is gone
    /// and ends the tenure (`false`).
    async fn publish(&self, items: impl IntoIterator<Item = (ServerId, Highlight)>) -> bool {
        for (server, h) in items {
            let row = match self.row_for(server, &h).await {
                Ok(r) => r,
                Err(e) => {
                    tracing::error!(error = %e, highlight = %h.id,
                        "cannot look up the owner of a highlight; not stored");
                    continue;
                }
            };
            self.stats
                .published
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            match self.status.fenced_highlight(row).await {
                Ok(_) | Err(LeaderError::RowSkipped(_)) => {}
                Err(e) => {
                    tracing::warn!(error = %e, "engine leader: highlight write failed; tenure ends");
                    return false;
                }
            }
        }
        true
    }

    async fn row_for(&self, server: ServerId, h: &Highlight) -> Result<HighlightRow, sqlx::Error> {
        let steam = i64::try_from(h.player.0).unwrap_or(0);
        let user: Option<Uuid> = sqlx::query_scalar("SELECT id FROM users WHERE steam_id = $1")
            .bind(steam)
            .fetch_optional(&self.db)
            .await?;
        let match_id: Option<Uuid> = match h.match_id {
            Some(m) => {
                sqlx::query_scalar("SELECT id FROM matches WHERE id = $1")
                    .bind(m.0)
                    .fetch_optional(&self.db)
                    .await?
            }
            None => None,
        };
        Ok(HighlightRow::from_highlight(
            h,
            user,
            match_id,
            server.0,
            now_ms(),
        ))
    }

    // ------------------------------------------------------------------ the tasks

    async fn leader_loop(self: Arc<Self>, mut stop: watch::Receiver<bool>) {
        let mut roles = self.status.subscribe_roles();
        // R105-11: a tenure that keeps failing (a deterministic engine panic, a restore that
        // always fails) backs off from `restore_retry` (1 s) doubling to 60 s; a tenure that
        // lasted at least a minute resets it.
        let mut backoff = self.cfg.restore_retry;
        loop {
            // Wait for the role.
            let acquired = tokio::select! {
                biased;
                () = super::stopped(&mut stop) => return,
                r = roles.wait_for(|r: &Roles| r.engine) => r.is_ok(),
            };
            if !acquired {
                return;
            }
            // The tenure runs in its own task so that a panic still ends it cleanly.
            let me = self.clone();
            let (stop_c, roles_c) = (stop.clone(), roles.clone());
            // R105-04: aborting this loop (a timed-out shutdown) aborts the tenure with it.
            let mut h = AbortOnDrop(tokio::spawn(
                async move { me.tenure(roles_c, stop_c).await },
            ));
            let started = tokio::time::Instant::now();
            let r = (&mut h.0).await;
            self.sink.end_tenure().await;
            if r.is_err() {
                tracing::error!("engine leader tenure panicked; the engines were dropped");
            }
            if *stop.borrow() {
                return;
            }
            // A tenure that ended while the role is still held (a failed write, a failed
            // restore) starts over after a pause; the roles watch tells when it is lost.
            // A lost role is not a failure: no escalation.
            if !self.status.holds(Role::Engine) {
                backoff = self.cfg.restore_retry;
            }
            tokio::select! {
                biased;
                () = super::stopped(&mut stop) => return,
                () = tokio::time::sleep(backoff) => {}
            }
            backoff = if started.elapsed() >= RESTORE_BACKOFF_MAX {
                self.cfg.restore_retry
            } else {
                (backoff * 2).min(RESTORE_BACKOFF_MAX)
            };
        }
    }

    async fn tenure(
        self: Arc<Self>,
        mut roles: watch::Receiver<Roles>,
        mut stop: watch::Receiver<bool>,
    ) {
        self.stats
            .tenures
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        tracing::info!("engine leader: restoring");
        let restored = tokio::select! {
            biased;
            () = super::stopped(&mut stop) => return,
            r = self.sink.restore_for_tenure() => r,
        };
        let restored = match restored {
            Ok(r) => r,
            Err(e) => {
                tracing::error!(error = %e, "engine leader: restore failed; retrying");
                return;
            }
        };
        if !self.status.holds(Role::Engine) {
            return;
        }
        // Finalized-while-down highlights are stored (idempotently) and pushed.
        if !self.publish(restored).await {
            return;
        }
        // Batches that committed during the restore were queued behind it: feed them now.
        match self.feed_all().await {
            Ok(true) => {}
            Ok(false) => return,
            Err(e) => {
                tracing::warn!(error = %e, "engine leader: first feed failed; catch-up retries")
            }
        }
        let mut tick = tokio::time::interval(self.cfg.tick);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut snap = tokio::time::interval(self.cfg.snapshot_every);
        snap.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut fast = tokio::time::interval(self.cfg.fast_feed);
        fast.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                biased;
                () = super::stopped(&mut stop) => {
                    // Graceful stop: one last fenced flush, while the leader session is open.
                    if self.status.holds(Role::Engine) {
                        let _ = self.flush_snapshots().await;
                    }
                    return;
                }
                r = roles.changed() => {
                    if r.is_err() || !roles.borrow().engine {
                        return;
                    }
                }
                _ = tick.tick() => {
                    let due = HighlightSink::tick(&*self.sink, now_ms()).await;
                    if !self.publish(due).await {
                        return;
                    }
                }
                _ = snap.tick() => {
                    if !self.flush_snapshots().await || !self.write_stats().await {
                        return;
                    }
                }
                _ = fast.tick() => {
                    if !self.status.own_hb_ok() {
                        match self.feed_all().await {
                            Ok(true) => {}
                            Ok(false) => return,
                            Err(e) => tracing::warn!(error = %e, "engine leader: feed failed"),
                        }
                    }
                }
            }
        }
    }

    /// Fenced snapshots of the dirty engines. `false`: the role is gone.
    async fn flush_snapshots(&self) -> bool {
        let rows = self.sink.take_snapshot_rows();
        if rows.is_empty() {
            return true;
        }
        let servers: Vec<Uuid> = rows.iter().map(|r| r.server_id).collect();
        match self.status.fenced_snapshots_skipped(rows).await {
            Ok((_, skipped)) => {
                // R105-03: a row skipped as a row error is retried at the next flush.
                if !skipped.is_empty() {
                    self.sink.mark_dirty(&skipped);
                }
                true
            }
            Err(e) => {
                self.sink.mark_dirty(&servers);
                tracing::warn!(error = %e, "engine leader: snapshot write failed");
                false
            }
        }
    }

    /// The delayed stats (never younger than 60 s) into the stats row, fenced.
    async fn write_stats(&self) -> bool {
        let Some(stats) = self.sink.leader_stats() else {
            return true;
        };
        let Ok(json) = serde_json::to_value(&stats) else {
            return true;
        };
        match self.status.fenced_stats(json).await {
            Ok(()) => {
                self.stats
                    .stats_rows
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                true
            }
            Err(LeaderError::RowSkipped(_)) => true,
            Err(e) => {
                tracing::warn!(error = %e, "engine leader: stats write failed");
                false
            }
        }
    }

    /// Every instance: the stats row into the sink (the routes serve it).
    async fn stats_reader(self: Arc<Self>, mut stop: watch::Receiver<bool>) {
        let mut t = tokio::time::interval(self.cfg.stats_refresh);
        t.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                biased;
                () = super::stopped(&mut stop) => return,
                _ = t.tick() => {}
            }
            if let Err(e) = self.refresh_stats().await {
                tracing::warn!(error = %e, "cannot read the engine stats row");
            }
        }
    }

    /// Read the stats row now (tests; the reader does it every few seconds).
    pub async fn refresh_stats(&self) -> Result<(), sqlx::Error> {
        let row = sqlx::query("SELECT stats FROM engine_stats_snapshots WHERE id = 1")
            .fetch_optional(&self.db)
            .await?;
        let parsed: Option<TelemetryEngineStats> = match row {
            Some(r) => {
                let v: serde_json::Value = r.try_get("stats")?;
                serde_json::from_value(v).ok()
            }
            None => None,
        };
        self.sink.set_row_stats(parsed);
        Ok(())
    }
}
