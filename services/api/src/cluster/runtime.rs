//! ADR-0018 phase 1a, tasks 5 to 7: the listener, the leader-session heartbeat, readiness and
//! catch-up of one `postgres`-mode instance.
//!
//! Tasks (each supervised: if it exits or panics it is restarted and the restart reports a
//! loss, so catch-up runs):
//!
//! * **listener**: a [`PgListener`] on the session URL with the Decision 4 TCP settings.
//!   `Ok(None)` and every `Err` of `try_recv` are a loss: drop, reconnect, catch up. `hb` is
//!   decoded and recorded **inline in the receive loop**, before any queue (RE-10), so a flood
//!   can neither delay nor drop the echo. Everything else goes to two bounded queues (a
//!   priority queue for revocations, a FIFO for the rest). A full queue drops the message, sets
//!   `t_lost` and schedules catch-up; it never reconnects, so the server-side queue stays
//!   drained.
//! * **priority worker**: `rf`. **FIFO worker**: `in`, `hl`, `cq` **and catch-up** (so a live
//!   `in` never overtakes a replayed one).
//! * **leader session**: one dedicated [`PgConnection`] (never a pool connection) on the session
//!   URL. Every heartbeat interval: the lease statement `SELECT clock_timestamp()`, then the
//!   `hb` in its own non-durable transaction (RE-19). Any SQL error of the `hb` transaction is a
//!   failed send (rollback, loss, no close); only a connection failure, a client-side timeout
//!   or an error of the lease statement closes the session (phase 2 adds the demotion of the
//!   roles and election on it).
//! * **echo watchdog**: a send whose echo does not arrive within the echo timeout is a loss.
//! * **instance row**: the `api_instances` upsert (`echo_at`, `leader_pid`), which readiness
//!   condition 2 reads. Phase 2 extends the row (roles, counters, fingerprint).
//!
//! `t_lost`, `S` and `echo_at` are database time in microseconds since the Unix epoch (RE-14).
//! A loss captures the current `t_lost`; merged losses keep the earliest; a failed run restores
//! its captured value; an echo never moves a captured value; `t_lost` advances to the run's
//! start `S` only after every step succeeded (RE-21).

use super::bus::{self, Decoded, Message, PgBus};
use super::handlers::Handlers;
use sqlx::postgres::{PgConnectOptions, PgListener, PgPoolOptions};
use sqlx::{ConnectOptions, Connection, PgConnection, PgPool};
use std::collections::VecDeque;
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{Notify, mpsc, watch};
use tokio::task::JoinHandle;
use tokio::time::Instant;
use uuid::Uuid;

/// `application_name` prefixes of the two dedicated connections.
pub const LISTENER_APPLICATION_NAME: &str = "csl-api-listener";
pub const LEADER_APPLICATION_NAME: &str = "csl-api-leader";

/// The TCP settings of Decision 4 (all user-settable), sent as startup options.
const TCP_OPTIONS: [(&str, &str); 4] = [
    ("tcp_keepalives_idle", "10"),
    ("tcp_keepalives_interval", "5"),
    ("tcp_keepalives_count", "3"),
    ("tcp_user_timeout", "25000"),
];

/// Timings and sizes of one cluster runtime. [`ClusterConfig::new`] holds the ADR's values;
/// tests shorten them (no sleeps longer than needed).
#[derive(Debug, Clone)]
pub struct ClusterConfig {
    /// Session URL of the listener connection.
    pub listener_url: String,
    /// Session URL of the leader-session connection.
    pub leader_url: String,
    /// Heartbeat period (5 s).
    pub hb_interval: Duration,
    /// Client-side timeout of the lease statement and of the `hb` transaction (3 s).
    pub op_timeout: Duration,
    /// An `hb` whose send succeeded must echo within this (10 s), else a loss.
    pub echo_timeout: Duration,
    /// At most one catch-up run per this (5 s).
    pub catch_up_interval: Duration,
    /// Capacity of each in-process queue (4,096).
    pub queue_capacity: usize,
    /// The startup probe must arrive within this (5 s).
    pub probe_timeout: Duration,
    /// The background probe after a `54000` on the startup probe repeats at this period (60 s).
    pub probe_retry: Duration,
    /// Timeout of opening a connection (10 s).
    pub connect_timeout: Duration,
    /// Readiness condition 1: no echo for this long after a successful send (15 s).
    pub readiness_echo_window: Duration,
    /// Readiness condition 2: another instance's `echo_at` is younger than this (30 s).
    pub peer_echo_window: Duration,
    /// Period of the `api_instances` upsert (15 s).
    pub instance_upsert: Duration,
    /// First reconnect delay of a dedicated connection (1 s); doubles up to `hb_interval`.
    pub backoff_start: Duration,
    /// Delay before a supervised task is restarted.
    pub restart_delay: Duration,
    /// Listener outage (RE-6): the listener must have failed this long (30 s) before the
    /// sockets are told `Goodbye { server_shutdown }`.
    pub outage_after: Duration,
    /// How often the outage condition is evaluated (1 s).
    pub outage_check: Duration,
}

impl ClusterConfig {
    /// The ADR's production values on `session_url`.
    pub fn new(session_url: &str) -> Self {
        Self {
            listener_url: session_url.to_owned(),
            leader_url: session_url.to_owned(),
            hb_interval: Duration::from_secs(5),
            op_timeout: Duration::from_secs(3),
            echo_timeout: Duration::from_secs(10),
            catch_up_interval: Duration::from_secs(5),
            queue_capacity: 4096,
            probe_timeout: Duration::from_secs(5),
            probe_retry: Duration::from_secs(60),
            connect_timeout: Duration::from_secs(10),
            readiness_echo_window: Duration::from_secs(15),
            peer_echo_window: Duration::from_secs(30),
            instance_upsert: Duration::from_secs(15),
            backoff_start: Duration::from_secs(1),
            restart_delay: Duration::from_secs(1),
            outage_after: Duration::from_secs(30),
            outage_check: Duration::from_secs(1),
        }
    }

    pub fn from_config(cfg: &crate::config::Config) -> Self {
        Self::new(cfg.session_url())
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ClusterError {
    #[error("the session URL is not a valid PostgreSQL URL")]
    BadUrl,
    #[error("database error: {0}")]
    Database(#[from] sqlx::Error),
    #[error("the listener connection could not be established within {0:?}")]
    ListenerUnavailable(Duration),
    #[error(
        "the cluster startup probe did not arrive within {0:?}: LISTEN/NOTIFY does not work on \
         the session URL (a transaction-mode pooler?)"
    )]
    ProbeFailed(Duration),
}

/// One completed catch-up run (diagnostics; the last [`RUN_LOG`] are kept).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunRecord {
    /// The captured `t_lost` the run's window started at (microseconds since the epoch).
    pub window_start_us: i64,
    /// The run's start `S` in database time.
    pub started_us: i64,
}

const RUN_LOG: usize = 64;

#[derive(Debug)]
struct LossState {
    /// Database time up to which this instance knows every notification arrived.
    t_lost: i64,
    /// Earliest `t_lost` captured by a loss that no run has taken yet.
    pending: Option<i64>,
    last_run: Option<Instant>,
    runs: VecDeque<RunRecord>,
}

#[derive(Debug)]
struct Sent {
    n: u64,
    db_us: i64,
    at: Instant,
}

#[derive(Debug, Default)]
struct EchoState {
    /// Sends registered before their `COMMIT`, awaiting the echo.
    sent: VecDeque<Sent>,
    /// Database time of the send of the last echoed `hb` (`echo_at`).
    echo_db_us: Option<i64>,
    /// When the oldest still unechoed successful send was made.
    unechoed_since: Option<Instant>,
    /// Did the latest `hb` send succeed?
    own_send_ok: bool,
}

#[derive(Debug, Default)]
struct ReadyState {
    latched: bool,
    echoes_at_latch: u64,
    last_degraded_log: Option<Instant>,
}

/// Listener outage bookkeeping (task 17). Kept in the status, not in the task, so a supervised
/// restart during an outage cannot send a second `Goodbye` for it.
#[derive(Debug, Default)]
struct OutageState {
    /// Since when the listener has not been listening (monotonic clock).
    down_since: Option<Instant>,
    /// The `Goodbye` of this outage has been sent.
    sent: bool,
}

/// A queued message and the `t_lost` of the moment it was received (R94-01): a handler error
/// must capture that value, not the one of the moment the handler fails, because echoes and
/// catch-up runs move the current `t_lost` while the message waits in the queue.
struct Queued {
    item: Fifo,
    t_lost_at_receipt: i64,
}

enum Fifo {
    Hl(Uuid),
    Cq(Uuid),
    In(i64),
}

/// Shared state of one running cluster runtime. Cheap to read from tests and routes.
pub struct ClusterStatus {
    cfg: ClusterConfig,
    pool: PgPool,
    bus: Arc<PgBus>,
    handlers: Arc<dyn Handlers>,

    loss: Mutex<LossState>,
    wake: Notify,
    echo: Mutex<EchoState>,
    ready: Mutex<ReadyState>,
    outage: Mutex<OutageState>,
    outage_goodbyes: AtomicU64,

    listening: watch::Sender<bool>,
    kill_listener: watch::Sender<u64>,
    probe_seen: watch::Sender<Option<Uuid>>,
    leader_pid: Mutex<Option<i32>>,

    prio_tx: mpsc::Sender<Vec<Uuid>>,
    fifo_tx: mpsc::Sender<Queued>,

    listener_sessions: AtomicU64,
    listener_losses: AtomicU64,
    leader_sessions: AtomicU64,
    leader_connected: AtomicBool,
    hb_sent: AtomicU64,
    hb_failures: AtomicU64,
    echoes: AtomicU64,
    overflows: AtomicU64,
    catch_up_runs: AtomicU64,
    catch_up_completed: AtomicU64,
    catch_up_failures: AtomicU64,
    reconnect_gen: AtomicU64,
    catch_up_ok_gen: AtomicU64,
    restarts: AtomicU64,
    handler_errors: AtomicU64,
    degraded_logs: AtomicU64,
    probe_passed: AtomicBool,
    probe_failures: AtomicU64,
    flagged_hb_seen: AtomicU64,
    #[cfg(debug_assertions)]
    inject_listener_panic: AtomicBool,
}

/// `clock_timestamp()` of the database in microseconds since the Unix epoch.
const NOW_US_SQL: &str = "SELECT (extract(epoch FROM clock_timestamp()) * 1000000)::bigint";

async fn db_now(pool: &PgPool) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(NOW_US_SQL).fetch_one(pool).await
}

async fn timed<T>(
    d: Duration,
    fut: impl Future<Output = Result<T, sqlx::Error>>,
) -> Result<T, TimedError> {
    match tokio::time::timeout(d, fut).await {
        Ok(Ok(v)) => Ok(v),
        Ok(Err(e)) => Err(TimedError::Sql(e)),
        Err(_) => Err(TimedError::Timeout),
    }
}

#[derive(Debug)]
enum TimedError {
    /// The server answered with an error, or the transport failed.
    Sql(sqlx::Error),
    /// The client-side timeout fired: the session's state is unknown.
    Timeout,
}

impl std::fmt::Display for TimedError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Sql(e) => write!(f, "{e}"),
            Self::Timeout => write!(f, "client-side timeout"),
        }
    }
}

fn session_options(url: &str, app: &str) -> Result<PgConnectOptions, ClusterError> {
    // sqlx accepts any URL scheme and fails only at connect time; refuse it here, without
    // echoing the URL (it carries the password).
    if !crate::config::is_pg_url(url) {
        return Err(ClusterError::BadUrl);
    }
    Ok(PgConnectOptions::from_str(url)
        .map_err(|_| ClusterError::BadUrl)?
        .application_name(app)
        .options(TCP_OPTIONS))
}

impl ClusterStatus {
    // ------------------------------------------------------------------ reads

    pub fn config(&self) -> &ClusterConfig {
        &self.cfg
    }
    /// The listener has `LISTEN`ed and is receiving.
    pub fn listening(&self) -> bool {
        *self.listening.borrow()
    }
    /// Listener connections opened so far (1 + reconnects).
    pub fn listener_sessions(&self) -> u64 {
        self.listener_sessions.load(Ordering::Relaxed)
    }
    /// Listener losses detected (`Ok(None)`, any `Err`, a missing echo).
    pub fn listener_losses(&self) -> u64 {
        self.listener_losses.load(Ordering::Relaxed)
    }
    /// Leader-session connections opened so far.
    pub fn leader_sessions(&self) -> u64 {
        self.leader_sessions.load(Ordering::Relaxed)
    }
    pub fn leader_connected(&self) -> bool {
        self.leader_connected.load(Ordering::Relaxed)
    }
    /// Server pid of the leader session while connected.
    pub fn leader_pid(&self) -> Option<i32> {
        *self.leader_pid.lock().unwrap_or_else(|p| p.into_inner())
    }
    /// Heartbeats sent successfully.
    pub fn hb_sent(&self) -> u64 {
        self.hb_sent.load(Ordering::Relaxed)
    }
    /// Failed heartbeat sends (any SQL error, a connection failure or a timeout).
    pub fn hb_failures(&self) -> u64 {
        self.hb_failures.load(Ordering::Relaxed)
    }
    /// Echoes of this instance's own `hb` recorded.
    pub fn echoes(&self) -> u64 {
        self.echoes.load(Ordering::Relaxed)
    }
    /// Messages dropped because a queue was full.
    pub fn overflows(&self) -> u64 {
        self.overflows.load(Ordering::Relaxed)
    }
    /// Catch-up runs started, and failed.
    /// Catch-up runs that finished successfully (their [`RunRecord`] is recorded). Wait on this,
    /// not on `catch_up_runs`, for "a run finished" (R94-05).
    pub fn catch_up_completed(&self) -> u64 {
        self.catch_up_completed.load(Ordering::SeqCst)
    }
    pub fn catch_up_runs(&self) -> u64 {
        self.catch_up_runs.load(Ordering::Relaxed)
    }
    pub fn catch_up_failures(&self) -> u64 {
        self.catch_up_failures.load(Ordering::Relaxed)
    }
    /// Supervised task restarts.
    pub fn restarts(&self) -> u64 {
        self.restarts.load(Ordering::Relaxed)
    }
    /// Handler database errors (each one is a loss).
    pub fn handler_errors(&self) -> u64 {
        self.handler_errors.load(Ordering::Relaxed)
    }
    /// How many times "cluster bus degraded" was logged.
    pub fn degraded_logs(&self) -> u64 {
        self.degraded_logs.load(Ordering::Relaxed)
    }
    /// `hb` messages with the `c` flag decoded (any sender).
    pub fn flagged_hb_seen(&self) -> u64 {
        self.flagged_hb_seen.load(Ordering::Relaxed)
    }
    /// Has a startup (or background) probe arrived?
    pub fn probe_passed(&self) -> bool {
        self.probe_passed.load(Ordering::Relaxed)
    }
    /// Startup or background probes that did not pass (full queue, or sent and not arrived).
    pub fn probe_failures(&self) -> u64 {
        self.probe_failures.load(Ordering::Relaxed)
    }
    /// Outages in which this instance told its sockets `Goodbye { server_shutdown }` (RE-6).
    pub fn outage_goodbyes(&self) -> u64 {
        self.outage_goodbyes.load(Ordering::Relaxed)
    }
    /// `t_lost` in database time (microseconds since the epoch).
    pub fn t_lost(&self) -> i64 {
        self.loss.lock().unwrap_or_else(|p| p.into_inner()).t_lost
    }
    /// The captured window start of a loss no run has taken yet.
    pub fn pending_loss(&self) -> Option<i64> {
        self.loss.lock().unwrap_or_else(|p| p.into_inner()).pending
    }
    /// The last completed catch-up runs, oldest first.
    pub fn runs(&self) -> Vec<RunRecord> {
        self.loss
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .runs
            .iter()
            .copied()
            .collect()
    }
    /// `echo_at`: database time of the send of the last echoed `hb`.
    pub fn echo_at(&self) -> Option<i64> {
        self.echo
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .echo_db_us
    }
    pub fn bus(&self) -> &Arc<PgBus> {
        &self.bus
    }

    /// DEV/TEST ONLY: make the listener task panic when it next receives a notification.
    #[cfg(debug_assertions)]
    pub fn inject_listener_panic(&self) {
        self.inject_listener_panic.store(true, Ordering::SeqCst);
    }

    // ------------------------------------------------------------------ losses

    /// A notification may have been lost (a listener error, a queue overflow, a handler's
    /// database error, a failed `hb` send, an `hb` with `c`): capture the current `t_lost`
    /// (the earliest captured value wins) and schedule a catch-up run (RE-21). Components that
    /// detect a loss of their own call this too.
    pub fn report_loss(&self) {
        self.report_loss_at(None);
    }

    /// The current `t_lost`.
    fn current_t_lost(&self) -> i64 {
        self.loss.lock().unwrap_or_else(|p| p.into_inner()).t_lost
    }

    /// [`report_loss`](Self::report_loss) with a `t_lost` captured earlier (R94-01): the
    /// pending value becomes the minimum of itself, `t` and the current `t_lost`.
    fn report_loss_at(&self, t: Option<i64>) {
        {
            let mut l = self.loss.lock().unwrap_or_else(|p| p.into_inner());
            let cur = t.map_or(l.t_lost, |t| t.min(l.t_lost));
            l.pending = Some(l.pending.map_or(cur, |p| p.min(cur)));
        }
        self.wake.notify_one();
    }

    /// Resolves when a catch-up run is due: a loss is pending and the last run started at
    /// least `catch_up_interval` ago. Cancel-safe.
    async fn catch_up_due(&self) {
        loop {
            let wait = {
                let l = self.loss.lock().unwrap_or_else(|p| p.into_inner());
                match (l.pending, l.last_run) {
                    (None, _) => None,
                    (Some(_), None) => Some(Duration::ZERO),
                    (Some(_), Some(t)) => {
                        Some(self.cfg.catch_up_interval.saturating_sub(t.elapsed()))
                    }
                }
            };
            match wait {
                None => self.wake.notified().await,
                Some(d) if d.is_zero() => return,
                Some(d) => {
                    tokio::select! {
                        () = tokio::time::sleep(d) => {}
                        () = self.wake.notified() => {}
                    }
                }
            }
        }
    }

    /// One catch-up run (Decision 2): the start `S` is read in database time before step 1,
    /// `t_lost` advances to `S` only after every step succeeded, a failed run keeps its
    /// captured value for the retry.
    async fn run_catch_up(&self) {
        let (window, epoch) = {
            let mut l = self.loss.lock().unwrap_or_else(|p| p.into_inner());
            l.last_run = Some(Instant::now());
            (l.pending.take(), self.reconnect_gen.load(Ordering::SeqCst))
        };
        let Some(window) = window else { return };
        self.catch_up_runs.fetch_add(1, Ordering::Relaxed);
        let result: Result<i64, sqlx::Error> = async {
            let s = db_now(&self.pool).await?;
            self.handlers.catch_up_revocations().await?;
            self.handlers.catch_up_outbox(window).await?;
            self.handlers.catch_up_highlights(window).await?;
            Ok(s)
        }
        .await;
        match result {
            Ok(s) => {
                let mut l = self.loss.lock().unwrap_or_else(|p| p.into_inner());
                l.t_lost = l.t_lost.max(s);
                if l.runs.len() == RUN_LOG {
                    l.runs.pop_front();
                }
                l.runs.push_back(RunRecord {
                    window_start_us: window,
                    started_us: s,
                });
                drop(l);
                self.catch_up_ok_gen.store(epoch, Ordering::SeqCst);
                self.catch_up_completed.fetch_add(1, Ordering::SeqCst);
            }
            Err(e) => {
                self.catch_up_failures.fetch_add(1, Ordering::Relaxed);
                tracing::warn!(error = %e, "cluster catch-up failed; it will be retried");
                {
                    let mut l = self.loss.lock().unwrap_or_else(|p| p.into_inner());
                    l.pending = Some(l.pending.map_or(window, |p| p.min(window)));
                }
                self.wake.notify_one();
            }
        }
    }

    // ------------------------------------------------------------------ receive path

    /// Decode and route one payload. Never blocks and never touches the database: `hb` is
    /// handled here, inline, before any queue (RE-10).
    fn dispatch(&self, payload: &str) {
        let d = bus::decode(payload);
        self.bus.stats().count_decoded(&d);
        let Decoded::Message(env) = d else { return };
        match env.message {
            Message::Hb {
                instance,
                n,
                catch_up,
            } => self.on_hb(env.id, instance, n, catch_up),
            Message::Rf { families } => {
                if self.prio_tx.try_send(families).is_err() {
                    self.overflow("rf");
                }
            }
            Message::Hl { highlight } => self.enqueue(Fifo::Hl(highlight), "hl"),
            Message::Cq { clip } => self.enqueue(Fifo::Cq(clip), "cq"),
            Message::In { outbox } => self.enqueue(Fifo::In(outbox), "in"),
        }
    }

    fn enqueue(&self, item: Fifo, kind: &'static str) {
        let t_lost_at_receipt = self.current_t_lost();
        if self
            .fifo_tx
            .try_send(Queued {
                item,
                t_lost_at_receipt,
            })
            .is_err()
        {
            self.overflow(kind);
        }
    }

    /// A queue is full: drop, set `t_lost`, schedule catch-up. Not a reconnect, not a
    /// readiness event: the connection has just proved alive (RE-10).
    fn overflow(&self, kind: &'static str) {
        if self.overflows.fetch_add(1, Ordering::Relaxed) == 0 {
            tracing::warn!(
                kind,
                "cluster notification queue full; dropping, catch-up scheduled"
            );
        }
        self.report_loss();
    }

    fn on_hb(&self, m: Uuid, instance: Uuid, n: u64, catch_up: bool) {
        if instance == self.bus.instance() {
            if n == 0 {
                self.probe_seen.send_replace(Some(m));
            } else {
                let echoed = {
                    let mut e = self.echo.lock().unwrap_or_else(|p| p.into_inner());
                    let pos = e.sent.iter().position(|s| s.n == n);
                    pos.map(|p| {
                        let db_us = e.sent[p].db_us;
                        e.sent.drain(..=p);
                        e.echo_db_us = Some(db_us);
                        e.unechoed_since = None;
                        db_us
                    })
                };
                if let Some(t) = echoed {
                    self.echoes.fetch_add(1, Ordering::Relaxed);
                    // The echo moves the current t_lost, never a captured value.
                    let mut l = self.loss.lock().unwrap_or_else(|p| p.into_inner());
                    l.t_lost = l.t_lost.max(t);
                }
            }
        }
        if catch_up {
            self.flagged_hb_seen.fetch_add(1, Ordering::Relaxed);
            self.report_loss();
        }
    }

    // ------------------------------------------------------------------ listener task

    async fn listener_task(self: Arc<Self>, mut stop: watch::Receiver<bool>) {
        let mut backoff = self.cfg.backoff_start;
        loop {
            match self.listener_session(&mut stop).await {
                SessionEnd::Stopped => return,
                SessionEnd::Established(why) => {
                    // The connection worked: reconnect at once.
                    backoff = self.cfg.backoff_start;
                    tracing::warn!(reason = %why, "cluster listener lost; reconnecting");
                }
                SessionEnd::Failed(why) => {
                    tracing::warn!(error = %why, retry_in_ms = backoff.as_millis(), "cluster listener connection failed");
                    // R94-04: notifications cannot arrive while the listener is down; keep the
                    // catch-up polling (at most once per interval by construction).
                    self.report_loss();
                    tokio::select! {
                        biased;
                        () = super::stopped(&mut stop) => return,
                        () = tokio::time::sleep(backoff) => {}
                    }
                    backoff = (backoff * 2).min(self.cfg.hb_interval.max(self.cfg.backoff_start));
                }
            }
        }
    }

    async fn listener_session(&self, stop: &mut watch::Receiver<bool>) -> SessionEnd {
        let me = self.listener_sessions.fetch_add(1, Ordering::SeqCst) + 1;
        // A previous session that panicked never cleared this.
        self.listening.send_replace(false);
        let app = format!("{LISTENER_APPLICATION_NAME}-{}", short(self.bus.instance()));
        let opts = match session_options(&self.cfg.listener_url, &app) {
            Ok(o) => o,
            Err(e) => return SessionEnd::Failed(e.to_string()),
        };
        // A private one-connection pool only so that `PgListener` can reconnect; this loop
        // drops the listener (and the pool) on any loss and reconnects itself.
        let pool = match tokio::time::timeout(
            self.cfg.connect_timeout,
            PgPoolOptions::new()
                .max_connections(1)
                .max_lifetime(None)
                .idle_timeout(None)
                .acquire_timeout(self.cfg.connect_timeout)
                .connect_with(opts),
        )
        .await
        {
            Ok(Ok(p)) => p,
            Ok(Err(e)) => return SessionEnd::Failed(e.to_string()),
            Err(_) => return SessionEnd::Failed("connect timed out".into()),
        };
        let mut listener = match PgListener::connect_with(&pool).await {
            Ok(l) => l,
            Err(e) => return SessionEnd::Failed(e.to_string()),
        };
        listener.ignore_pool_close_event(true);
        listener.eager_reconnect(false);
        if let Err(e) = listener.listen(bus::CHANNEL).await {
            return SessionEnd::Failed(e.to_string());
        }
        let mut kill = self.kill_listener.subscribe();
        // Sends registered while no listener was connected can never echo (R94-10).
        self.echo
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .sent
            .clear();
        self.listening.send_replace(true);
        if me > 1 {
            // Notifications sent while no listener was connected are gone: catch up again from
            // `t_lost` now that the connection is listening.
            self.reconnect_gen.fetch_add(1, Ordering::SeqCst);
            self.report_loss();
        }
        let end = loop {
            tokio::select! {
                biased;
                () = super::stopped(stop) => break SessionEnd::Stopped,
                // Cancelling `try_recv` here is fine: every other exit drops the listener.
                _ = kill.wait_for(|k| *k >= me) => break SessionEnd::Established("no heartbeat echo".into()),
                r = listener.try_recv() => match r {
                    Ok(Some(n)) => {
                        self.dispatch(n.payload());
                        #[cfg(debug_assertions)]
                        if self.inject_listener_panic.swap(false, Ordering::SeqCst) {
                            panic!("injected listener panic (test)");
                        }
                    }
                    Ok(None) => break SessionEnd::Established("connection closed".into()),
                    Err(e) => break SessionEnd::Established(format!("listener error: {e}")),
                },
            }
        };
        self.listening.send_replace(false);
        if !matches!(end, SessionEnd::Stopped) {
            self.listener_losses.fetch_add(1, Ordering::Relaxed);
            // Capture t_lost at detection, before anything else can move it.
            self.report_loss();
            // Sends registered on this connection will never echo; the watchdog must not
            // blame the next connection for them.
            self.echo
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .sent
                .clear();
        }
        drop(listener);
        let _ = tokio::time::timeout(Duration::from_secs(2), pool.close()).await;
        end
    }

    /// R94-14: "cluster bus degraded" is logged from the watchdog, not from the readiness
    /// request, so it does not depend on who polls: condition 1 holds and no peer's bus works.
    async fn log_degraded_if_due(&self) {
        if !self.local_fault() {
            return;
        }
        let due = self
            .ready
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .last_degraded_log
            .is_none_or(|t| t.elapsed() > Duration::from_secs(60));
        if !due || self.peer_healthy().await {
            return;
        }
        self.ready
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .last_degraded_log = Some(Instant::now());
        self.degraded_logs.fetch_add(1, Ordering::Relaxed);
        tracing::error!(
            "cluster bus degraded: no heartbeat echo and no healthy peer; serving, \
             delivery falls back to catch-up and revalidation"
        );
    }

    /// Echo watchdog: a successful send with no echo within `echo_timeout` is a loss, and so is every
    /// period in which the listener is down.
    async fn watchdog_task(self: Arc<Self>, mut stop: watch::Receiver<bool>) {
        let period = (self.cfg.hb_interval / 2).max(Duration::from_millis(10));
        let mut t = tokio::time::interval(period);
        t.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                biased;
                () = super::stopped(&mut stop) => return,
                _ = t.tick() => {}
            }
            let overdue = {
                let e = self.echo.lock().unwrap_or_else(|p| p.into_inner());
                e.sent
                    .front()
                    .is_some_and(|s| s.at.elapsed() > self.cfg.echo_timeout)
            };
            if overdue && self.listening() {
                self.report_loss();
                self.kill_listener
                    .send_replace(self.listener_sessions.load(Ordering::SeqCst));
            }
            self.log_degraded_if_due().await;
            // R94-04: while the listener is down after it has worked (a failed reconnect, or a
            // connect attempt that itself takes seconds), notifications cannot arrive: keep the
            // catch-up polling, at most once per `catch_up_interval` by construction.
            if !self.listening() && self.listener_sessions.load(Ordering::SeqCst) >= 2 {
                self.report_loss();
            }
        }
    }

    // ------------------------------------------------------------------ workers

    async fn priority_task(
        self: Arc<Self>,
        mut stop: watch::Receiver<bool>,
        rx: Arc<tokio::sync::Mutex<mpsc::Receiver<Vec<Uuid>>>>,
    ) {
        let mut rx = rx.lock().await;
        loop {
            let families = tokio::select! {
                biased;
                () = super::stopped(&mut stop) => return,
                f = rx.recv() => match f { Some(f) => f, None => return },
            };
            if let Err(e) = self.handlers.rf(&families).await {
                self.handler_failed("rf", &e, None);
            }
        }
    }

    async fn fifo_task(
        self: Arc<Self>,
        mut stop: watch::Receiver<bool>,
        rx: Arc<tokio::sync::Mutex<mpsc::Receiver<Queued>>>,
    ) {
        let mut rx = rx.lock().await;
        loop {
            tokio::select! {
                biased;
                () = super::stopped(&mut stop) => return,
                // Catch-up shares this task: notifications received meanwhile queue behind it.
                () = self.catch_up_due() => self.run_catch_up().await,
                item = rx.recv() => {
                    let Some(Queued { item, t_lost_at_receipt }) = item else { return };
                    let (kind, r) = match item {
                        Fifo::Hl(h) => ("hl", self.handlers.hl(h).await),
                        Fifo::Cq(c) => ("cq", self.handlers.cq(c).await),
                        Fifo::In(o) => ("in", self.handlers.inbound(o).await),
                    };
                    if let Err(e) = r {
                        self.handler_failed(kind, &e, Some(t_lost_at_receipt));
                    }
                }
            }
        }
    }

    /// RE-12: a handler whose database read or write fails does not drop its message: it sets
    /// `t_lost` and schedules catch-up, which retries when the database answers.
    fn handler_failed(&self, kind: &'static str, e: &sqlx::Error, t_lost_at_receipt: Option<i64>) {
        self.handler_errors.fetch_add(1, Ordering::Relaxed);
        tracing::warn!(kind, error = %e, "cluster handler failed; catch-up scheduled");
        self.report_loss_at(t_lost_at_receipt);
    }

    // ------------------------------------------------------------------ leader session

    async fn leader_task(self: Arc<Self>, mut stop: watch::Receiver<bool>) {
        let mut backoff = self.cfg.backoff_start;
        let mut n = 0u64;
        loop {
            let app = format!("{LEADER_APPLICATION_NAME}-{}", short(self.bus.instance()));
            let conn = tokio::select! {
                biased;
                () = super::stopped(&mut stop) => return,
                c = self.connect_leader(&app) => c,
            };
            let why = match conn {
                Ok(conn) => {
                    backoff = self.cfg.backoff_start;
                    match self.leader_session(conn, &mut n, &mut stop).await {
                        SessionEnd::Stopped => return,
                        SessionEnd::Established(w) | SessionEnd::Failed(w) => w,
                    }
                }
                Err(e) => e,
            };
            // The leader session is down: that is a failed `hb` send, so catch-up polls while
            // it stays down (Decision 2, "Other losses").
            self.hb_failures.fetch_add(1, Ordering::Relaxed);
            self.echo
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .own_send_ok = false;
            self.report_loss();
            tracing::warn!(error = %why, retry_in_ms = backoff.as_millis(), "cluster leader session down; retrying");
            tokio::select! {
                biased;
                () = super::stopped(&mut stop) => return,
                () = tokio::time::sleep(backoff) => {}
            }
            backoff = (backoff * 2).min(self.cfg.hb_interval.max(self.cfg.backoff_start));
        }
    }

    async fn connect_leader(&self, app: &str) -> Result<PgConnection, String> {
        let opts = session_options(&self.cfg.leader_url, app).map_err(|e| e.to_string())?;
        match tokio::time::timeout(self.cfg.connect_timeout, opts.connect()).await {
            Ok(Ok(c)) => Ok(c),
            Ok(Err(e)) => Err(e.to_string()),
            Err(_) => Err("connect timed out".to_owned()),
        }
    }

    async fn leader_session(
        &self,
        mut conn: PgConnection,
        n: &mut u64,
        stop: &mut watch::Receiver<bool>,
    ) -> SessionEnd {
        self.leader_sessions.fetch_add(1, Ordering::Relaxed);
        let op = self.cfg.op_timeout;
        let pid = match timed(
            op,
            sqlx::query_scalar::<_, i32>("SELECT pg_backend_pid()").fetch_one(&mut conn),
        )
        .await
        {
            Ok(p) => p,
            Err(e) => return SessionEnd::Failed(e.to_string()),
        };
        check_tcp_settings(&mut conn).await;
        *self.leader_pid.lock().unwrap_or_else(|p| p.into_inner()) = Some(pid);
        self.leader_connected.store(true, Ordering::Relaxed);
        // The first `hb` of a session must not be sent before the listener is listening: its
        // echo would be lost, and the watchdog would read that as a dead listener. Bounded, so
        // a listener that cannot connect never silences the heartbeat (readiness condition 1
        // needs sends that succeed while the echo is missing).
        tokio::select! {
            biased;
            () = super::stopped(stop) => {
                let _ = tokio::time::timeout(Duration::from_secs(2), conn.close()).await;
                return SessionEnd::Stopped;
            }
            _ = tokio::time::timeout(self.cfg.connect_timeout, self.until_listening()) => {}
        }
        let mut tick = tokio::time::interval_at(Instant::now(), self.cfg.hb_interval);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let end = loop {
            tokio::select! {
                biased;
                () = super::stopped(stop) => break SessionEnd::Stopped,
                _ = tick.tick() => {}
            }
            // 1. The lease statement: its result is the database time of the `hb` send.
            let t = match timed(
                op,
                sqlx::query_scalar::<_, i64>(NOW_US_SQL).fetch_one(&mut conn),
            )
            .await
            {
                Ok(t) => t,
                Err(e) => break SessionEnd::Failed(format!("lease statement failed: {e}")),
            };
            // 2. The `hb`, in its own non-durable transaction (RE-19).
            *n += 1;
            let flagged = self.bus.catch_up_flag();
            let mark = self.bus.flag_mark();
            // Registered before the COMMIT: the echo can reach the listener before the COMMIT
            // returns here.
            self.echo
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .sent
                .push_back(Sent {
                    n: *n,
                    db_us: t,
                    at: Instant::now(),
                });
            let env = bus::Envelope::new(Message::Hb {
                instance: self.bus.instance(),
                n: *n,
                catch_up: flagged,
            });
            match self.send_hb(&mut conn, &env).await {
                Ok(()) => {
                    self.hb_sent.fetch_add(1, Ordering::Relaxed);
                    let mut e = self.echo.lock().unwrap_or_else(|p| p.into_inner());
                    e.own_send_ok = true;
                    e.unechoed_since.get_or_insert_with(Instant::now);
                    drop(e);
                    if flagged {
                        self.bus.flag_announced(mark);
                    }
                }
                Err(HbError::Sql(e)) => {
                    // Any SQL error of the transaction is a failed send: no demotion, no close.
                    self.hb_failed(*n);
                    tracing::warn!(error = %e, "cluster hb send failed; catch-up scheduled");
                }
                Err(HbError::Fatal(e)) => {
                    self.hb_failed(*n);
                    break SessionEnd::Failed(format!("hb transaction: {e}"));
                }
            }
        };
        self.leader_connected.store(false, Ordering::Relaxed);
        *self.leader_pid.lock().unwrap_or_else(|p| p.into_inner()) = None;
        // Closing sends Terminate; the server releases the session at once.
        let _ = tokio::time::timeout(Duration::from_secs(2), conn.close()).await;
        end
    }

    async fn until_listening(&self) {
        let mut l = self.listening.subscribe();
        let _ = l.wait_for(|v| *v).await.is_ok();
    }

    fn hb_failed(&self, n: u64) {
        self.hb_failures.fetch_add(1, Ordering::Relaxed);
        {
            let mut e = self.echo.lock().unwrap_or_else(|p| p.into_inner());
            e.sent.retain(|s| s.n != n);
            e.own_send_ok = false;
        }
        self.report_loss();
    }

    /// `BEGIN; SET LOCAL synchronous_commit = off; SET LOCAL lock_timeout = '1s';
    /// SELECT pg_notify(…); COMMIT` with the client-side timeout around it all.
    async fn send_hb(&self, conn: &mut PgConnection, env: &bus::Envelope) -> Result<(), HbError> {
        let op = self.cfg.op_timeout;
        let tx = async {
            sqlx::query("BEGIN").execute(&mut *conn).await?;
            sqlx::query("SET LOCAL synchronous_commit = off")
                .execute(&mut *conn)
                .await?;
            sqlx::query("SET LOCAL lock_timeout = '1s'")
                .execute(&mut *conn)
                .await?;
            let queued = self.bus.send_on(conn, env).await?;
            sqlx::query("COMMIT").execute(&mut *conn).await?;
            if !queued {
                self.bus.flag_raise();
            }
            Ok::<(), sqlx::Error>(())
        };
        match timed(op, tx).await {
            Ok(()) => Ok(()),
            Err(TimedError::Timeout) => Err(HbError::Fatal("client-side timeout".into())),
            Err(TimedError::Sql(e @ sqlx::Error::Database(_))) => {
                // The server answered: the session is usable. End the transaction.
                match timed(op, sqlx::query("ROLLBACK").execute(&mut *conn)).await {
                    Ok(_) => Err(HbError::Sql(e)),
                    Err(r) => Err(HbError::Fatal(format!("rollback failed: {r}"))),
                }
            }
            Err(TimedError::Sql(e)) => Err(HbError::Fatal(e.to_string())),
        }
    }

    // ------------------------------------------------------------------ instance row

    async fn instance_task(self: Arc<Self>, mut stop: watch::Receiver<bool>) {
        let mut t = tokio::time::interval(self.cfg.instance_upsert);
        t.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                biased;
                () = super::stopped(&mut stop) => return,
                _ = t.tick() => {}
            }
            if let Err(e) = self.upsert_instance().await {
                tracing::warn!(error = %e, "cluster instance row upsert failed");
            }
        }
    }

    async fn upsert_instance(&self) -> Result<(), sqlx::Error> {
        sqlx::query(
            "INSERT INTO api_instances (id, started_at, last_seen_at, version, leader_pid, echo_at)
             VALUES ($1, clock_timestamp(), clock_timestamp(), $2, $3,
                     to_timestamp($4::bigint::float8 / 1000000.0))
             ON CONFLICT (id) DO UPDATE SET last_seen_at = clock_timestamp(),
                 version = EXCLUDED.version, leader_pid = EXCLUDED.leader_pid,
                 echo_at = EXCLUDED.echo_at",
        )
        .bind(self.bus.instance())
        .bind(env!("CARGO_PKG_VERSION"))
        .bind(self.leader_pid())
        .bind(self.echo_at())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    // ------------------------------------------------------------------ readiness

    /// Readiness condition 1: this instance's own `hb` send succeeded and no echo came within
    /// the readiness window.
    fn local_fault(&self) -> bool {
        let e = self.echo.lock().unwrap_or_else(|p| p.into_inner());
        e.own_send_ok
            && e.unechoed_since
                .is_some_and(|t| t.elapsed() > self.cfg.readiness_echo_window)
    }

    /// Readiness condition 2: another live instance's bus works (its `echo_at` is fresh). If it
    /// cannot be evaluated (the main pool fails), it counts as false.
    async fn peer_healthy(&self) -> bool {
        sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT 1 FROM api_instances
                             WHERE id <> $1
                               AND echo_at > clock_timestamp() - make_interval(secs => $2::float8))",
        )
        .bind(self.bus.instance())
        .bind(self.cfg.peer_echo_window.as_secs_f64())
        .fetch_one(&self.pool)
        .await
        .unwrap_or(false)
    }

    /// `/health/ready` for `postgres` mode (RE-10): `false` (503) only when both conditions
    /// hold: this instance's own `hb` sends succeed but no echo comes back (a fault local to
    /// the listener), and another live instance's bus works. Otherwise `true`, with an `error`
    /// the 503 is not given. After a 503 the instance returns
    /// to `true` only when an echo has arrived again and the post-reconnect catch-up finished.
    pub async fn ready(&self) -> bool {
        let fault = self.local_fault();
        let latched = self.ready.lock().unwrap_or_else(|p| p.into_inner()).latched;
        // Condition 2 is evaluated also while latched (R94-02): with no healthy peer the fault is
        // not local and the last instance must stay routable.
        let peers = (fault || latched) && self.peer_healthy().await;
        let mut r = self.ready.lock().unwrap_or_else(|p| p.into_inner());
        if r.latched {
            if !peers {
                r.latched = false;
            } else {
                // R94-03: the generation comparison alone says "the catch-up after the last
                // reconnect has finished"; a pending loss (a flood, a peer's flag) must not
                // keep the instance out.
                let echoed = self.echoes() > r.echoes_at_latch;
                let caught_up = self.catch_up_ok_gen.load(Ordering::SeqCst)
                    >= self.reconnect_gen.load(Ordering::SeqCst);
                if echoed && caught_up && !fault {
                    r.latched = false;
                    return true;
                }
                return false;
            }
        }
        if fault && peers {
            r.latched = true;
            r.echoes_at_latch = self.echoes();
            return false;
        }
        true
    }

    // ------------------------------------------------------------------ listener outage

    /// One evaluation of the listener-outage rule (Decision 2, "Listener outage", RE-6 in part,
    /// condition from RE-10). If the listener has not been listening for more than
    /// `outage_after`, the main pool still answers **and** another live instance's `echo_at`
    /// is younger than `peer_echo_window` (its bus works, so the fault is local), the local
    /// sockets get `Goodbye { server_shutdown }` once per outage, so clients reconnect to a
    /// ready instance (m-5). When the database cannot be reached the sockets are kept (nothing
    /// reaches them meanwhile and a cluster-wide outage must not cause a reconnect storm); with
    /// no healthy peer (a cluster-wide bus fault) nobody closes sockets into a cluster without
    /// a ready instance. The rule is evaluated again on every call, so an outage whose
    /// conditions only come true later is still answered, once. Returns `true` when this call
    /// sent the `Goodbye`.
    pub async fn outage_tick(&self) -> bool {
        self.outage_tick_at(Instant::now()).await
    }

    /// [`Self::outage_tick`] with the monotonic time injected (tests cross the 30 s without
    /// sleeping: the first call that sees the listener down starts the clock at `now`).
    pub async fn outage_tick_at(&self, now: Instant) -> bool {
        let due = {
            let mut o = self.outage.lock().unwrap_or_else(|p| p.into_inner());
            if self.listening() {
                *o = OutageState::default();
                false
            } else {
                let since = *o.down_since.get_or_insert(now);
                !o.sent && now.saturating_duration_since(since) >= self.cfg.outage_after
            }
        };
        if !due {
            return false;
        }
        let pool_answers = timed(self.cfg.op_timeout, async {
            db_now(&self.pool).await.map(|_| ())
        })
        .await
        .is_ok();
        if !pool_answers || !self.peer_healthy().await {
            return false;
        }
        {
            let mut o = self.outage.lock().unwrap_or_else(|p| p.into_inner());
            // The listener may have come back while the conditions were read.
            if self.listening() || o.sent {
                return false;
            }
            o.sent = true;
        }
        let n = self.handlers.listener_outage().await;
        self.outage_goodbyes.fetch_add(1, Ordering::Relaxed);
        tracing::warn!(
            sockets = n,
            "cluster listener down for over {:?} while another instance is healthy; told local \
             sockets Goodbye(server_shutdown) so clients reconnect elsewhere",
            self.cfg.outage_after
        );
        true
    }

    async fn outage_task(self: Arc<Self>, mut stop: watch::Receiver<bool>) {
        let mut t = tokio::time::interval(self.cfg.outage_check.max(Duration::from_millis(10)));
        t.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                biased;
                () = super::stopped(&mut stop) => return,
                _ = t.tick() => {}
            }
            self.outage_tick().await;
        }
    }

    // ------------------------------------------------------------------ probe

    /// Send one probe over the main pool and wait for it on the listener. `Ok(true)`: arrived;
    /// `Ok(false)`: sent but did not arrive; `Err`: not sent.
    async fn probe_once(&self) -> Result<bool, sqlx::Error> {
        let mut seen = self.probe_seen.subscribe();
        let id = self
            .bus
            .send_standalone(
                &self.pool,
                Message::Hb {
                    instance: self.bus.instance(),
                    n: 0,
                    catch_up: false,
                },
            )
            .await?;
        let arrived =
            tokio::time::timeout(self.cfg.probe_timeout, seen.wait_for(|v| *v == Some(id)))
                .await
                .is_ok_and(|r| r.is_ok());
        Ok(arrived)
    }

    /// The background probe after a full queue at startup (RE-20).
    async fn probe_task(self: Arc<Self>, mut stop: watch::Receiver<bool>) {
        loop {
            tokio::select! {
                biased;
                () = super::stopped(&mut stop) => return,
                () = tokio::time::sleep(self.cfg.probe_retry) => {}
            }
            match self.probe_once().await {
                Ok(true) => {
                    self.probe_passed.store(true, Ordering::Relaxed);
                    tracing::info!("cluster startup probe passed (background retry)");
                    return;
                }
                Ok(false) => {
                    self.probe_failures.fetch_add(1, Ordering::Relaxed);
                    tracing::error!("cluster probe sent but not received; retrying");
                }
                Err(e) if bus::is_queue_full(&e) => {
                    self.probe_failures.fetch_add(1, Ordering::Relaxed);
                    tracing::error!("notification queue full; startup probe skipped");
                }
                Err(e) => {
                    self.probe_failures.fetch_add(1, Ordering::Relaxed);
                    tracing::error!(error = %e, "cluster probe could not be sent; retrying");
                }
            }
        }
    }
}

enum SessionEnd {
    Stopped,
    /// The connection was up and is lost (reconnect at once).
    Established(String),
    /// The connection could not be established or died at once (reconnect with backoff).
    Failed(String),
}

enum HbError {
    /// A server error of the `hb` transaction; the session is usable.
    Sql(sqlx::Error),
    /// A connection failure or a client-side timeout: the session must be closed.
    Fatal(String),
}

fn short(id: Uuid) -> String {
    id.simple().to_string()[..8].to_owned()
}

/// Read the four TCP settings back from the leader session and warn when one is 0 or differs
/// (Unix sockets and some platforms ignore them). Phase 2 reuses this for the guard.
async fn check_tcp_settings(conn: &mut PgConnection) {
    for (name, want) in TCP_OPTIONS {
        let got: Result<Option<String>, _> =
            sqlx::query_scalar("SELECT setting FROM pg_settings WHERE name = $1")
                .bind(name)
                .fetch_optional(&mut *conn)
                .await;
        match got {
            Ok(Some(v)) if v == want => {}
            other => tracing::warn!(
                setting = name,
                expected = want,
                actual = ?other.ok().flatten(),
                "cluster leader session: TCP setting not applied (Unix socket or unsupported \
                 platform?); a silent loss is detected later"
            ),
        }
    }
}

/// Supervise `make`: if the task exits or panics it is restarted, and the restart reports a
/// loss so catch-up runs.
fn supervise<F, Fut>(
    status: &Arc<ClusterStatus>,
    name: &'static str,
    mut stop: watch::Receiver<bool>,
    make: F,
) -> JoinHandle<()>
where
    F: Fn(Arc<ClusterStatus>, watch::Receiver<bool>) -> Fut + Send + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    let status = status.clone();
    tokio::spawn(async move {
        loop {
            let mut inner = tokio::spawn(make(status.clone(), stop.clone()));
            tokio::select! {
                biased;
                () = super::stopped(&mut stop) => {
                    if tokio::time::timeout(Duration::from_secs(3), &mut inner).await.is_err() {
                        inner.abort();
                    }
                    return;
                }
                r = &mut inner => {
                    if *stop.borrow() { return; }
                    match r {
                        Err(e) if e.is_panic() => tracing::error!(task = name, "cluster task panicked; restarting"),
                        Err(_) => tracing::error!(task = name, "cluster task cancelled; restarting"),
                        Ok(()) => tracing::error!(task = name, "cluster task exited; restarting"),
                    }
                    status.restarts.fetch_add(1, Ordering::Relaxed);
                    status.report_loss();
                    tokio::select! {
                        biased;
                        () = super::stopped(&mut stop) => return,
                        () = tokio::time::sleep(status.cfg.restart_delay) => {}
                    }
                }
            }
        }
    })
}

/// The running tasks of one instance. Dropping the handle leaves them running; stop them with
/// [`Cluster::shutdown`].
pub struct Cluster {
    status: Arc<ClusterStatus>,
    stop: watch::Sender<bool>,
    tasks: Vec<JoinHandle<()>>,
}

impl Cluster {
    /// Start the listener, the leader session, the workers and the heartbeat. Fails if the
    /// listener cannot connect, or if the startup probe (sent over the **main pool**, a different
    /// connection from the listener's) is sent but does not arrive within the probe timeout. A
    /// `54000` on the probe does not fail startup (RE-20): it logs `error`, and the probe
    /// repeats in the background until it passes.
    pub async fn start(
        cfg: ClusterConfig,
        pool: PgPool,
        bus: Arc<PgBus>,
        handlers: Arc<dyn Handlers>,
    ) -> Result<Self, ClusterError> {
        session_options(&cfg.listener_url, "x")?;
        session_options(&cfg.leader_url, "x")?;
        let t0 = db_now(&pool).await?;
        let cap = cfg.queue_capacity.max(1);
        let (prio_tx, prio_rx) = mpsc::channel(cap);
        let (fifo_tx, fifo_rx) = mpsc::channel(cap);
        let status = Arc::new(ClusterStatus {
            cfg,
            pool,
            bus,
            handlers,
            loss: Mutex::new(LossState {
                t_lost: t0,
                pending: None,
                last_run: None,
                runs: VecDeque::new(),
            }),
            wake: Notify::new(),
            echo: Mutex::new(EchoState::default()),
            ready: Mutex::new(ReadyState::default()),
            outage: Mutex::new(OutageState::default()),
            outage_goodbyes: AtomicU64::new(0),
            listening: watch::channel(false).0,
            kill_listener: watch::channel(0).0,
            probe_seen: watch::channel(None).0,
            leader_pid: Mutex::new(None),
            prio_tx,
            fifo_tx,
            listener_sessions: AtomicU64::new(0),
            listener_losses: AtomicU64::new(0),
            leader_sessions: AtomicU64::new(0),
            leader_connected: AtomicBool::new(false),
            hb_sent: AtomicU64::new(0),
            hb_failures: AtomicU64::new(0),
            echoes: AtomicU64::new(0),
            overflows: AtomicU64::new(0),
            catch_up_runs: AtomicU64::new(0),
            catch_up_completed: AtomicU64::new(0),
            catch_up_failures: AtomicU64::new(0),
            reconnect_gen: AtomicU64::new(0),
            catch_up_ok_gen: AtomicU64::new(0),
            restarts: AtomicU64::new(0),
            handler_errors: AtomicU64::new(0),
            degraded_logs: AtomicU64::new(0),
            probe_passed: AtomicBool::new(false),
            probe_failures: AtomicU64::new(0),
            flagged_hb_seen: AtomicU64::new(0),
            #[cfg(debug_assertions)]
            inject_listener_panic: AtomicBool::new(false),
        });
        let (stop, stop_rx) = watch::channel(false);
        let prio_rx = Arc::new(tokio::sync::Mutex::new(prio_rx));
        let fifo_rx = Arc::new(tokio::sync::Mutex::new(fifo_rx));
        let mut me = Self {
            status: status.clone(),
            stop,
            tasks: Vec::new(),
        };
        me.tasks
            .push(supervise(&status, "listener", stop_rx.clone(), |s, st| {
                s.listener_task(st)
            }));
        me.tasks
            .push(supervise(&status, "priority", stop_rx.clone(), {
                let rx = prio_rx;
                move |s, st| s.priority_task(st, rx.clone())
            }));
        me.tasks.push(supervise(&status, "fifo", stop_rx.clone(), {
            let rx = fifo_rx;
            move |s, st| s.fifo_task(st, rx.clone())
        }));
        me.tasks
            .push(supervise(&status, "leader", stop_rx.clone(), |s, st| {
                s.leader_task(st)
            }));
        me.tasks
            .push(supervise(&status, "watchdog", stop_rx.clone(), |s, st| {
                s.watchdog_task(st)
            }));
        me.tasks
            .push(supervise(&status, "instance", stop_rx.clone(), |s, st| {
                s.instance_task(st)
            }));
        me.tasks
            .push(supervise(&status, "outage", stop_rx.clone(), |s, st| {
                s.outage_task(st)
            }));

        // The listener must be listening before the probe is sent.
        let mut listening = status.listening.subscribe();
        let wait = status.cfg.connect_timeout + Duration::from_secs(1);
        if tokio::time::timeout(wait, listening.wait_for(|l| *l))
            .await
            .is_err()
        {
            me.shutdown().await;
            return Err(ClusterError::ListenerUnavailable(wait));
        }
        match status.probe_once().await {
            Ok(true) => status.probe_passed.store(true, Ordering::Relaxed),
            Ok(false) => {
                me.shutdown().await;
                return Err(ClusterError::ProbeFailed(status.cfg.probe_timeout));
            }
            Err(e) if bus::is_queue_full(&e) => {
                status.probe_failures.fetch_add(1, Ordering::Relaxed);
                tracing::error!("notification queue full; startup probe skipped");
                // Not supervised: it ends by itself when the probe passes.
                me.tasks
                    .push(tokio::spawn(status.clone().probe_task(stop_rx.clone())));
            }
            Err(e) => {
                me.shutdown().await;
                return Err(e.into());
            }
        }
        Ok(me)
    }

    pub fn status(&self) -> Arc<ClusterStatus> {
        self.status.clone()
    }

    /// Stop every task, close the dedicated connections and remove this instance's row.
    pub async fn shutdown(self) {
        let _ = self.stop.send(true);
        for t in self.tasks {
            let _ = tokio::time::timeout(Duration::from_secs(6), t).await;
        }
        let _ = sqlx::query("DELETE FROM api_instances WHERE id = $1")
            .bind(self.status.bus.instance())
            .execute(&self.status.pool)
            .await;
    }
}
