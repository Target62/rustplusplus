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
//!   or an error of the lease statement ends the session. **Phase 2a (tasks 11 to 13)** adds on
//!   the same session, in the same loop and so serialised with the heartbeat: the election
//!   (`pg_try_advisory_lock` for each role not held, every interval, never retried on a
//!   session), the `CSLSINGL` existence check and the squatter check (every 60 s), the lease
//!   check (< 8 s since the last lease statement, monotonic clock) before every leader action,
//!   and the executor of the **fenced writes** ([`ClusterStatus::fenced_snapshots`],
//!   [`ClusterStatus::fenced_stats`], [`ClusterStatus::fenced_highlight`]). Any error or
//!   timeout on the session **demotes first** (the [`Roles`] watch goes empty, so phase 2b's
//!   engine and maintenance tasks stop) and only then closes it; a new session competes again.
//!   The session is never reconnected while it holds a role.
//! * **echo watchdog**: a send whose echo does not arrive within the echo timeout is a loss.
//!   While the leader session is down (no `hb` is sent on it) the watchdog sends the `hb` over
//!   the main pool instead, so a half-open listener is still detected (T2.100, see
//!   `pool_hb`).
//! * **instance row**: the `api_instances` upsert (`echo_at`, `leader_pid`), which readiness
//!   condition 2 reads. Phase 2 extends the row (roles, counters, fingerprint).
//!
//! **Readiness and the outage `Goodbye` (task 20, T2.99).** Condition 1 holds when this
//! instance's own `hb` send succeeded and no echo came within the readiness window (a), **or**
//! its listener has not been listening for more than that window (b). Condition 2 holds when
//! another live instance's `echo_at` is fresh **and** at least `peer_echo_lead` later than this
//! instance's own in-memory `echo_at`. `/health/ready` answers 503 only when both hold; the
//! outage `Goodbye{server_shutdown}` goes out once per outage, after readiness has answered
//! 503 at every evaluation of the poll for `goodbye_after_unready` while the main pool answers;
//! an outage begins when condition 1 first holds and ends only when an own echo arrives.
//!
//! `t_lost`, `S` and `echo_at` are database time in microseconds since the Unix epoch (RE-14).
//! A loss captures the current `t_lost`; merged losses keep the earliest; a failed run restores
//! its captured value; an echo never moves a captured value; `t_lost` advances to the run's
//! start `S` only after every step succeeded (RE-21).

use super::bus::{self, Decoded, Message, PgBus};
use super::handlers::Handlers;
use super::leader::{
    self, HighlightOutcome, HighlightRow, LeaderError, Role, Roles, SnapshotRow, Squatter,
};
use sqlx::postgres::{PgConnectOptions, PgListener, PgPoolOptions};
use sqlx::{ConnectOptions, Connection, PgConnection, PgPool};
use std::collections::VecDeque;
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{Notify, mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use tokio::time::Instant;
use uuid::Uuid;

/// One meaning of "live" everywhere in ADR-0018 (T2.103 clarification 6): an `api_instances`
/// row is live when its `last_seen_at` is within this of the database clock (four 15 s
/// upserts). Used by the squatter check, `live_instances`, leader presence, the summed panics
/// and the configuration-mismatch check.
pub const INSTANCE_LIVE: Duration = Duration::from_secs(60);

/// `application_name` prefixes of the two dedicated connections.
pub const LISTENER_APPLICATION_NAME: &str = "csl-api-listener";
pub const LEADER_APPLICATION_NAME: &str = "csl-api-leader";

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
    /// Readiness condition 2: another instance's `echo_at` is younger than this (30 s) ...
    pub peer_echo_window: Duration,
    /// ... and at least this much later than this instance's own in-memory `echo_at` (10 s,
    /// two `hb` intervals; T2.99 item 2).
    pub peer_echo_lead: Duration,
    /// Readiness condition 1(b): the listener has not been listening for more than this (15 s;
    /// T2.99 item 1).
    pub listener_down_window: Duration,
    /// Period of the `api_instances` upsert (15 s).
    pub instance_upsert: Duration,
    /// First reconnect delay of a dedicated connection (1 s); doubles up to `hb_interval`.
    pub backoff_start: Duration,
    /// Delay before a supervised task is restarted.
    pub restart_delay: Duration,
    /// Listener outage (RE-6, T2.99 item 3): `/health/ready` must have answered 503 at every
    /// evaluation for this long (15 s) before the sockets are told
    /// `Goodbye { server_shutdown }`.
    pub goodbye_after_unready: Duration,
    /// How often readiness and the outage rule are evaluated (1 s).
    pub outage_check: Duration,
    /// The roles this instance competes for (both).
    pub roles: Vec<Role>,
    /// The lease check (Decision 4): a leader action needs a lease statement newer than this
    /// (8 s, monotonic clock).
    pub lease_max_age: Duration,
    /// The `CSLSINGL` existence check on the leader session (60 s).
    pub single_check_interval: Duration,
    /// The squatter check (60 s).
    pub squatter_interval: Duration,
    /// A role-lock holder session younger than this is not reported as a squatter (it may be
    /// a peer that has just won the lock and not written its pid yet; 10 s).
    pub squatter_grace: Duration,
    /// An `api_instances` row seen within this is live (60 s, [`INSTANCE_LIVE`]).
    pub instance_live: Duration,
    /// What this instance publishes in `api_instances` so that the others can tell it runs the
    /// same configuration (`config_fp`, `key_check`). `None`: nothing is published (tests that
    /// do not care); [`ClusterConfig::from_config`] sets it.
    pub identity: Option<super::health::Identity>,
    /// How often the identity of the other live instances is compared with this one's (60 s).
    pub identity_check_interval: Duration,
    /// DEV/TEST ONLY: SQL run on the leader session right after connecting and before the
    /// `SHOW` read-back (a test provokes a mismatch). Compiled out of release builds.
    #[cfg(debug_assertions)]
    pub leader_after_connect_sql: Option<String>,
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
            peer_echo_lead: Duration::from_secs(10),
            listener_down_window: Duration::from_secs(15),
            instance_upsert: Duration::from_secs(15),
            backoff_start: Duration::from_secs(1),
            restart_delay: Duration::from_secs(1),
            goodbye_after_unready: Duration::from_secs(15),
            outage_check: Duration::from_secs(1),
            roles: Role::ALL.to_vec(),
            lease_max_age: Duration::from_secs(8),
            single_check_interval: Duration::from_secs(60),
            squatter_interval: Duration::from_secs(60),
            squatter_grace: Duration::from_secs(10),
            instance_live: INSTANCE_LIVE,
            identity: None,
            identity_check_interval: Duration::from_secs(60),
            #[cfg(debug_assertions)]
            leader_after_connect_sql: None,
        }
    }

    pub fn from_config(cfg: &crate::config::Config) -> Self {
        let mut c = Self::new(cfg.session_url());
        c.identity = Some(super::health::Identity::from_config(cfg));
        c
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ClusterError {
    #[error("the session URL is not a valid PostgreSQL URL")]
    BadUrl,
    #[error("database error: {0}")]
    Database(#[from] sqlx::Error),
    #[error("the state is not in postgres cluster mode")]
    NotPostgresMode,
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
    /// When the first successful send still awaiting its echo was made. Reset only by an echo
    /// (T2.99 item 3, R97-04), also across listener reconnects.
    unechoed_since: Option<Instant>,
    /// Did the latest `hb` send on the leader session succeed?
    own_send_ok: bool,
    /// Did the latest `hb` sent over the main pool (while the leader session is down) succeed?
    pool_send_ok: bool,
}

#[derive(Debug, Default)]
struct ReadyState {
    latched: bool,
    echoes_at_latch: u64,
    last_degraded_log: Option<Instant>,
    /// Since when the listener has not been listening (monotonic clock); `None` while it is.
    listener_down_since: Option<Instant>,
}

/// Listener outage bookkeeping (task 17, rewritten by task 20). Kept in the status, not in the
/// task, so a supervised restart during an outage cannot send a second `Goodbye` for it.
#[derive(Debug, Default)]
struct OutageState {
    /// An outage is in progress: condition 1 has held and no own echo has arrived since.
    begun: bool,
    /// The number of own echoes when it began; a larger count ends it (R97-04).
    echoes_at_begin: u64,
    /// Since when `/health/ready` has answered 503 at every evaluation.
    unready_since: Option<Instant>,
    /// The `Goodbye` of this outage has been sent.
    sent: bool,
}

/// What a fenced write asks the leader-session loop to do.
pub(crate) enum OpKind {
    Snapshots(Vec<SnapshotRow>),
    Stats(serde_json::Value),
    Highlight(Box<HighlightRow>),
    /// DEV/TEST ONLY: raw SQL on the leader session.
    #[cfg(debug_assertions)]
    TestSql(String),
}

#[derive(Debug)]
pub(crate) enum OpOutput {
    Rows(u64),
    /// A snapshot batch retried row by row: rows written, and the servers whose row was
    /// skipped as a row error (R105-03: the engine driver re-marks them dirty).
    SnapshotsPartial(u64, Vec<Uuid>),
    Highlight(HighlightOutcome),
    /// Only the debug-only `TestSql` hook produces it.
    #[cfg_attr(not(debug_assertions), allow(dead_code))]
    Done,
}

pub(crate) struct LeaderOp {
    kind: OpKind,
    reply: oneshot::Sender<Result<OpOutput, LeaderError>>,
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
    /// Since when the leader session has not been connected (`None` while it is).
    leader_down_since: Mutex<Option<Instant>>,

    // Phase 2a: roles, lease, fenced-write channel.
    roles: watch::Sender<Roles>,
    /// Monotonic time (with the test skew) of the last successful lease statement.
    lease_ok: Mutex<Option<Instant>>,
    ops_tx: mpsc::Sender<LeaderOp>,
    /// Bumped to make the leader-session loop demote and close (a lease check made outside it).
    demote_tx: watch::Sender<u64>,
    /// The instance row should be written now (a new leader pid, a role change).
    instance_wake: Notify,
    /// Database time (microseconds) of the lease statement of the tick that acquired the
    /// maintenance role; `None` while this instance is not the maintenance leader. It is
    /// `api_instances.maintenance_since` (Decision 5).
    maintenance_since_us: Mutex<Option<i64>>,
    identity_mismatch_logs: AtomicU64,
    hb_seq: AtomicU64,
    listening_gen: AtomicU64,
    demotions: AtomicU64,
    role_acquisitions: AtomicU64,
    fenced_writes: AtomicU64,
    fenced_rejected: AtomicU64,
    squatter_logs: AtomicU64,
    single_conflict_logs: AtomicU64,
    single_conflict: AtomicBool,
    single_checks: AtomicU64,
    tcp_warnings: AtomicU64,
    squatters: Mutex<Vec<Squatter>>,
    pool_hbs: AtomicU64,
    last_pool_hb: Mutex<Option<Instant>>,
    fenced_row_errors: AtomicU64,
    /// T2.103 item 4 backstop: the fenced writes whose server error demoted this instance,
    /// with the time (kept 10 min, at most [`DEMOTED_KEYS_MAX`]).
    demoted_keys: Mutex<std::collections::HashMap<String, Instant>>,
    /// Last log time of a skipped snapshot row per server (at most once per 60 s).
    snapshot_row_logs: Mutex<std::collections::HashMap<Uuid, Instant>>,
    #[cfg(debug_assertions)]
    clock_skew_ns: AtomicU64,
    #[cfg(debug_assertions)]
    drop_echoes: AtomicBool,
    #[cfg(debug_assertions)]
    check_lease_pause: Mutex<Option<std::sync::mpsc::Receiver<()>>>,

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
    #[cfg(debug_assertions)]
    inject_leader_panic: AtomicBool,
}

/// The backstop set of a demoting fenced-write error holds at most this many keys.
const DEMOTED_KEYS_MAX: usize = 1024;
/// How long an entry of the backstop set lives.
const DEMOTED_KEY_TTL: Duration = Duration::from_secs(600);
/// A skipped snapshot row of one server is logged at most this often.
const SNAPSHOT_ROW_LOG_EVERY: Duration = Duration::from_secs(60);

/// `clock_timestamp()` of the database in microseconds since the Unix epoch.
const NOW_US_SQL: &str = "SELECT (extract(epoch FROM clock_timestamp()) * 1000000)::bigint";

async fn db_now(pool: &PgPool) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(NOW_US_SQL).fetch_one(pool).await
}

/// Readiness condition 2 (T2.99 item 2): is there another live instance whose stored `echo_at`
/// is less than `window` older than `clock_timestamp()` **and** at least `lead` later than
/// `own_echo_us` (this instance's own in-memory `echo_at`, database time in microseconds; `None`
/// when it has no echo yet, so any fresh peer counts)? The own value is a bound parameter.
///
/// A stored `echo_at` is never later than its instance's in-memory value (the upsert writes the
/// value the instance holds), so the instance with the latest in-memory value always gets
/// `false` here, and answers 200 whatever has failed.
pub async fn condition2(
    pool: &PgPool,
    me: Uuid,
    own_echo_us: Option<i64>,
    window: Duration,
    lead: Duration,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS (SELECT 1 FROM api_instances
                         WHERE id <> $1
                           AND echo_at > clock_timestamp() - make_interval(secs => $2::float8)
                           AND ($3::bigint IS NULL
                                OR echo_at >= to_timestamp($3::bigint::float8 / 1000000.0)
                                              + make_interval(secs => $4::float8)))",
    )
    .bind(me)
    .bind(window.as_secs_f64())
    .bind(own_echo_us)
    .bind(lead.as_secs_f64())
    .fetch_one(pool)
    .await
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
        .application_name(app))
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
    /// The roles this instance holds right now.
    pub fn roles(&self) -> Roles {
        *self.roles.borrow()
    }
    /// Does this instance hold `role`?
    pub fn holds(&self, role: Role) -> bool {
        self.roles().holds(role)
    }
    /// A watch of the held roles: phase 2b's engine and maintenance tasks start and stop on it.
    /// The value goes empty (demotion) **before** the leader session is closed.
    pub fn subscribe_roles(&self) -> watch::Receiver<Roles> {
        self.roles.subscribe()
    }
    /// `maintenance_since`: database time (microseconds since the epoch) at which this
    /// instance acquired the maintenance role, `None` while it does not hold it.
    pub fn maintenance_since(&self) -> Option<i64> {
        *self
            .maintenance_since_us
            .lock()
            .unwrap_or_else(|p| p.into_inner())
    }
    /// How many times the identity mismatch `error` (a different configuration or
    /// `CSL_SECRET_KEY` on another live instance) was logged.
    pub fn identity_mismatch_logs(&self) -> u64 {
        self.identity_mismatch_logs.load(Ordering::Relaxed)
    }
    /// Times this instance lost a role it held (demotions), any reason.
    pub fn demotions(&self) -> u64 {
        self.demotions.load(Ordering::Relaxed)
    }
    /// Times a role was acquired.
    pub fn role_acquisitions(&self) -> u64 {
        self.role_acquisitions.load(Ordering::Relaxed)
    }
    /// Fenced writes that wrote (snapshots, stats, highlights).
    pub fn fenced_writes(&self) -> u64 {
        self.fenced_writes.load(Ordering::Relaxed)
    }
    /// Fenced writes that wrote nothing although they had input (the session did not own the
    /// role): each demoted the instance.
    pub fn fenced_rejected(&self) -> u64 {
        self.fenced_rejected.load(Ordering::Relaxed)
    }
    /// How many times a lock squatter was logged at `error`.
    pub fn squatter_logs(&self) -> u64 {
        self.squatter_logs.load(Ordering::Relaxed)
    }
    /// The squatters of the last check.
    pub fn squatters(&self) -> Vec<Squatter> {
        self.squatters
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }
    /// How many times the `CSLSINGL` conflict `error` was logged on the leader session.
    pub fn single_conflict_logs(&self) -> u64 {
        self.single_conflict_logs.load(Ordering::Relaxed)
    }
    /// The last `CSLSINGL` check found a live `single` instance.
    pub fn single_conflict(&self) -> bool {
        self.single_conflict.load(Ordering::Relaxed)
    }
    /// `CSLSINGL` checks run so far.
    pub fn single_checks(&self) -> u64 {
        self.single_checks.load(Ordering::Relaxed)
    }
    /// TCP options the `SHOW` read-back of the leader session found 0 or different.
    pub fn tcp_warnings(&self) -> u64 {
        self.tcp_warnings.load(Ordering::Relaxed)
    }
    /// Heartbeats sent over the main pool because the leader session was down.
    /// Fenced writes skipped as row errors (T2.103 item 4).
    pub fn fenced_row_errors(&self) -> u64 {
        self.fenced_row_errors.load(Ordering::Relaxed)
    }

    pub fn pool_hbs(&self) -> u64 {
        self.pool_hbs.load(Ordering::Relaxed)
    }
    /// Since when the listener has not been listening (`None` while it is). Tests inject
    /// "now" relative to this.
    pub fn listener_down_since(&self) -> Option<Instant> {
        self.ready
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .listener_down_since
    }
    /// When the first successful send still awaiting its echo was made (`None` after an echo).
    pub fn unechoed_since(&self) -> Option<Instant> {
        self.echo
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .unechoed_since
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

    /// DEV/TEST ONLY: move the clock the lease check reads forward by `by` (a heartbeat
    /// "stalled for 9 s" without waiting 9 s). A later successful lease statement records the
    /// skewed time, so it renews the lease as usual.
    #[cfg(debug_assertions)]
    pub fn test_advance_clock(&self, by: Duration) {
        self.clock_skew_ns.fetch_add(
            u64::try_from(by.as_nanos()).unwrap_or(u64::MAX),
            Ordering::SeqCst,
        );
    }

    /// DEV/TEST ONLY: drop the echoes of this instance's own `hb` (the listener listens but
    /// never echoes).
    #[cfg(debug_assertions)]
    pub fn test_drop_echoes(&self, on: bool) {
        self.drop_echoes.store(on, Ordering::SeqCst);
    }

    /// DEV/TEST ONLY: run one SQL statement on the leader session, in its loop (so serialised with the
    /// heartbeat). No role or lease check, and an error does not demote.
    #[cfg(debug_assertions)]
    pub async fn test_leader_sql(&self, sql: &str) -> Result<(), LeaderError> {
        self.submit(OpKind::TestSql(sql.to_owned()))
            .await
            .map(|_| ())
    }

    /// DEV/TEST ONLY (R105-08): arm a pause between the demotion signal and `demote_all` of the
    /// next `check_lease` demotion. Returns the sender that releases it.
    #[cfg(debug_assertions)]
    pub fn test_pause_check_lease(&self) -> std::sync::mpsc::Sender<()> {
        let (tx, rx) = std::sync::mpsc::channel();
        *self
            .check_lease_pause
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = Some(rx);
        tx
    }

    #[cfg(debug_assertions)]
    fn check_lease_pause_point(&self) {
        let rx = self
            .check_lease_pause
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take();
        if let Some(rx) = rx {
            let _ = rx.recv_timeout(Duration::from_secs(10));
        }
    }

    /// DEV/TEST ONLY: make the leader task panic at its next heartbeat tick.
    #[cfg(debug_assertions)]
    pub fn inject_leader_panic(&self) {
        self.inject_leader_panic.store(true, Ordering::SeqCst);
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
            self.handlers.catch_up_engine().await?;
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

    fn on_hb(&self, m: Uuid, instance: Uuid, n: u64, catch_up: u32) {
        if instance == self.bus.instance() {
            #[cfg(debug_assertions)]
            let drop_it = n != 0 && self.drop_echoes.load(Ordering::SeqCst);
            #[cfg(not(debug_assertions))]
            let drop_it = false;
            if n == 0 {
                self.probe_seen.send_replace(Some(m));
            } else if !drop_it {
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
        if catch_up >= 1 {
            self.flagged_hb_seen.fetch_add(1, Ordering::Relaxed);
            // Task 19: the sender's un-notified fact is `c` seconds old (database time), so the
            // window starts `c` seconds before this instance's `t_lost` (clamped to the 600 s
            // outbox lifetime: a spoofed `c` costs one bounded range read). No database call
            // here: `t_lost` is database time no later than this receipt.
            let age = i64::from(catch_up.min(super::bus::MAX_CATCH_UP_AGE_S)) * 1_000_000;
            let t = self.current_t_lost().saturating_sub(age);
            self.report_loss_at(Some(t));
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
        self.set_listening(false);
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
                .after_connect(|conn, _| {
                    Box::pin(async move {
                        leader::apply_tcp_options(conn).await;
                        Ok(())
                    })
                })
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
        self.set_listening(true);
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
        self.set_listening(false);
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
            // No `hb` on a down leader session: the main pool carries the listener's liveness
            // probe (see `pool_hb`).
            let leader_down = self
                .leader_down_since
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .is_some_and(|t| t.elapsed() >= self.cfg.hb_interval * 2);
            if self.listening() && leader_down {
                self.pool_hb().await;
            }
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

    /// The monotonic clock of the lease check. In debug builds a test can move it forward
    /// ([`Self::test_advance_clock`]); release builds read the real clock.
    fn mono_now(&self) -> Instant {
        #[cfg(debug_assertions)]
        {
            Instant::now() + Duration::from_nanos(self.clock_skew_ns.load(Ordering::SeqCst))
        }
        #[cfg(not(debug_assertions))]
        {
            Instant::now()
        }
    }

    /// Is the last successful lease statement younger than the lease limit (8 s)?
    fn lease_fresh(&self) -> bool {
        self.lease_ok
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .is_some_and(|t| self.mono_now().saturating_duration_since(t) < self.cfg.lease_max_age)
    }

    /// Demote: every role is dropped at once and the watch goes empty, **before** the session is
    /// closed (Decision 4). Phase 2b's tasks stop on the watch and drop their in-memory state
    /// without flushing it.
    fn demote_all(&self, why: &str) {
        let had = self.roles.send_replace(Roles::default());
        *self
            .maintenance_since_us
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = None;
        if had.any() {
            self.instance_wake.notify_one();
            self.demotions.fetch_add(1, Ordering::Relaxed);
            tracing::warn!(
                engine = had.engine,
                maintenance = had.maintenance,
                reason = why,
                "cluster leader demoted"
            );
        }
    }

    /// The check before every leader action that does not run in the session loop (an engine
    /// tick batch, the start of a maintenance job; Decision 4): the role is held and the last
    /// lease statement is younger than 8 s. Otherwise the instance **demotes** (the loop closes
    /// the session and competes again) and the action must not run.
    pub fn check_lease(&self, role: Role) -> Result<(), LeaderError> {
        if !self.holds(role) {
            return Err(LeaderError::NotLeader(role.name()));
        }
        if !self.lease_fresh() {
            // R105-08: signal first, then demote. A tick that runs between the two steps either
            // still sees the roles held (no election) or, once they are cleared, already sees
            // the signal (`has_changed`) and never elects on the session that is going away.
            self.demote_tx.send_modify(|g| *g += 1);
            #[cfg(debug_assertions)]
            self.check_lease_pause_point();
            self.demote_all("lease heartbeat older than the lease limit");
            return Err(LeaderError::LeaseExpired);
        }
        Ok(())
    }

    /// Hand a fenced write to the leader-session loop and wait for its answer. The loop owns the
    /// connection, so a caller that is dropped mid-wait cannot leave it in a half-used state.
    async fn submit(&self, kind: OpKind) -> Result<OpOutput, LeaderError> {
        let (reply, rx) = oneshot::channel();
        if self.ops_tx.send(LeaderOp { kind, reply }).await.is_err() {
            return Err(LeaderError::Stopped);
        }
        rx.await.map_err(|_| LeaderError::Stopped)?
    }

    /// Fenced snapshot upsert (Decision 4): the statement checks in itself that the leader
    /// session holds `CSLLDENG`. Runs the lease check first. A write that affects no row
    /// although `rows` is not empty means the session does not own the role: the instance
    /// demotes and the error is [`LeaderError::Fenced`]. Returns the rows written.
    pub async fn fenced_snapshots(&self, rows: Vec<SnapshotRow>) -> Result<u64, LeaderError> {
        self.fenced_snapshots_skipped(rows).await.map(|(n, _)| n)
    }

    /// [`Self::fenced_snapshots`] that also returns the servers whose row was skipped as a row
    /// error (R105-03), so the caller can retry them at the next flush.
    pub async fn fenced_snapshots_skipped(
        &self,
        rows: Vec<SnapshotRow>,
    ) -> Result<(u64, Vec<Uuid>), LeaderError> {
        if rows.is_empty() {
            return Ok((0, Vec::new()));
        }
        if !self.holds(Role::Engine) {
            return Err(LeaderError::NotLeader(Role::Engine.name()));
        }
        match self.submit(OpKind::Snapshots(rows)).await? {
            OpOutput::Rows(n) => Ok((n, Vec::new())),
            OpOutput::SnapshotsPartial(n, skipped) => Ok((n, skipped)),
            _ => Ok((0, Vec::new())),
        }
    }

    /// Did the last `hb` send on the leader session succeed? `false` while it is down or its
    /// last send failed (the engine leader then feeds every second, task 14).
    pub fn own_hb_ok(&self) -> bool {
        self.echo
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .own_send_ok
    }

    /// Fenced write of the engine stats row (Decision 7); the same rules as
    /// [`Self::fenced_snapshots`].
    pub async fn fenced_stats(&self, stats: serde_json::Value) -> Result<(), LeaderError> {
        if !self.holds(Role::Engine) {
            return Err(LeaderError::NotLeader(Role::Engine.name()));
        }
        self.submit(OpKind::Stats(stats)).await.map(|_| ())
    }

    /// Fenced highlight insert in its own transaction through the commit policy of the bus
    /// (RE-9): `INSERT … SELECT … WHERE <ownership predicate> ON CONFLICT DO NOTHING`, and `hl`
    /// only when a row was inserted. A `54000` at the commit re-runs the transaction once
    /// without `hl`, raises the RE-18 flag and does **not** demote.
    pub async fn fenced_highlight(
        &self,
        row: HighlightRow,
    ) -> Result<HighlightOutcome, LeaderError> {
        if !self.holds(Role::Engine) {
            return Err(LeaderError::NotLeader(Role::Engine.name()));
        }
        match self.submit(OpKind::Highlight(Box::new(row))).await? {
            OpOutput::Highlight(o) => Ok(o),
            _ => Ok(HighlightOutcome {
                inserted: false,
                rerun_without_notification: false,
            }),
        }
    }

    async fn leader_task(
        self: Arc<Self>,
        mut stop: watch::Receiver<bool>,
        ops: Arc<tokio::sync::Mutex<mpsc::Receiver<LeaderOp>>>,
    ) {
        let mut ops = ops.lock().await;
        // R102-01: whatever way this task ends (return, panic, abort) and whenever it starts,
        // the roles are dropped; a restarted task never inherits a "leader" watch.
        let _demote_on_exit = DemoteOnDrop(self.clone());
        self.demote_all("leader task (re)started");
        self.leader_connected.store(false, Ordering::Relaxed);
        *self.leader_pid.lock().unwrap_or_else(|p| p.into_inner()) = None;
        let mut backoff = self.cfg.backoff_start;
        loop {
            let app = format!("{LEADER_APPLICATION_NAME}-{}", short(self.bus.instance()));
            // R102-10: a fenced write that arrives while the session is being set up is
            // answered at once with a retryable error, never queued behind the connect.
            let connect = self.connect_leader(&app);
            tokio::pin!(connect);
            let conn = loop {
                tokio::select! {
                    biased;
                    () = super::stopped(&mut stop) => return,
                    c = &mut connect => break c,
                    op = ops.recv() => match op {
                        Some(op) => reject_op(op),
                        None => return,
                    },
                }
            };
            let why = match conn {
                Ok(conn) => {
                    backoff = self.cfg.backoff_start;
                    match self.leader_session(conn, &mut ops, &mut stop).await {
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
            // No session: a fenced write is answered at once, never queued for the next one.
            let sleep = tokio::time::sleep(backoff);
            tokio::pin!(sleep);
            loop {
                tokio::select! {
                    biased;
                    () = super::stopped(&mut stop) => return,
                    () = &mut sleep => break,
                    op = ops.recv() => match op {
                        Some(op) => {
                            let _ = op.reply.send(Err(LeaderError::NotLeader("any (no leader session)")));
                        }
                        None => return,
                    },
                }
            }
            backoff = (backoff * 2).min(self.cfg.hb_interval.max(self.cfg.backoff_start));
        }
    }

    async fn connect_leader(&self, app: &str) -> Result<PgConnection, String> {
        let opts = session_options(&self.cfg.leader_url, app).map_err(|e| e.to_string())?;
        match tokio::time::timeout(self.cfg.connect_timeout, opts.connect()).await {
            Ok(Ok(mut c)) => {
                // R102-08: `SET` after connect, not startup options.
                match tokio::time::timeout(
                    self.cfg.connect_timeout,
                    leader::apply_tcp_options(&mut c),
                )
                .await
                {
                    Ok(()) => Ok(c),
                    Err(_) => Err("setting the TCP options timed out".to_owned()),
                }
            }
            Ok(Err(e)) => Err(e.to_string()),
            Err(_) => Err("connect timed out".to_owned()),
        }
    }

    async fn leader_session(
        &self,
        mut conn: PgConnection,
        ops: &mut mpsc::Receiver<LeaderOp>,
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
        #[cfg(debug_assertions)]
        if let Some(sql) = &self.cfg.leader_after_connect_sql
            && let Err(e) = timed(op, sqlx::query(sql).execute(&mut conn)).await
        {
            return SessionEnd::Failed(e.to_string());
        }
        // `SHOW` read-back of the four TCP options (Decision 4): warn, never fail.
        match tokio::time::timeout(
            op * 4,
            leader::check_tcp_settings(&mut conn, "leader session"),
        )
        .await
        {
            Ok(bad) => {
                self.tcp_warnings
                    .fetch_add(bad.len() as u64, Ordering::Relaxed);
            }
            Err(_) => return SessionEnd::Failed("TCP settings read-back timed out".to_owned()),
        }
        *self.leader_pid.lock().unwrap_or_else(|p| p.into_inner()) = Some(pid);
        self.leader_connected.store(true, Ordering::Relaxed);
        *self
            .leader_down_since
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = None;
        // The instance row carries the pid (squatter check): write it now, not at the next 15 s.
        self.instance_wake.notify_one();
        // The first `hb` of a session must not be sent before the listener is listening: its
        // echo would be lost, and the watchdog would read that as a dead listener. Bounded, so
        // a listener that cannot connect never silences the heartbeat (readiness condition 1
        // needs sends that succeed while the echo is missing).
        tokio::select! {
            biased;
            () = super::stopped(stop) => {
                self.leader_connected.store(false, Ordering::Relaxed);
                *self.leader_pid.lock().unwrap_or_else(|p| p.into_inner()) = None;
                self.leader_closed(conn, true).await;
                return SessionEnd::Stopped;
            }
            () = async {
                let wait = tokio::time::timeout(self.cfg.connect_timeout, self.until_listening());
                tokio::pin!(wait);
                loop {
                    tokio::select! {
                        biased;
                        _ = &mut wait => break,
                        Some(op) = ops.recv() => reject_op(op),
                    }
                }
            } => {}
        }
        let mut tick = tokio::time::interval_at(Instant::now(), self.cfg.hb_interval);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut demote_rx = self.demote_tx.subscribe();
        demote_rx.borrow_and_update();
        let mut periodic = Periodic::default();
        let end = loop {
            tokio::select! {
                biased;
                () = super::stopped(stop) => break SessionEnd::Stopped,
                _ = demote_rx.changed() => break SessionEnd::Failed("demotion requested".into()),
                // R102-02: a due tick runs between two writes; a write waits at most one tick.
                _ = tick.tick() => {
                    if let Err(end) = self
                        .leader_tick(&mut conn, &mut periodic, pid, &demote_rx)
                        .await
                    {
                        break end;
                    }
                }
                Some(next) = ops.recv() => {
                    if let Some(why) = self.run_op(&mut conn, next).await {
                        break SessionEnd::Failed(why);
                    }
                }
            }
        };
        let graceful = matches!(end, SessionEnd::Stopped);
        // Demote first, then close: nothing may act as a leader on a session that is going away.
        self.demote_all(match &end {
            SessionEnd::Stopped => "shutdown",
            SessionEnd::Established(w) | SessionEnd::Failed(w) => w,
        });
        self.leader_connected.store(false, Ordering::Relaxed);
        *self
            .leader_down_since
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = Some(Instant::now());
        *self.leader_pid.lock().unwrap_or_else(|p| p.into_inner()) = None;
        self.leader_closed(conn, graceful).await;
        end
    }

    /// Close the session. On a graceful stop the roles are released first with
    /// `pg_advisory_unlock_all()` (so the next leader takes over within one poll); closing sends
    /// `Terminate`, after which the server releases the session at once anyway.
    async fn leader_closed(&self, mut conn: PgConnection, graceful: bool) {
        if graceful {
            let _ = tokio::time::timeout(
                Duration::from_secs(2),
                sqlx::query("SELECT pg_advisory_unlock_all()").execute(&mut conn),
            )
            .await;
        }
        let _ = tokio::time::timeout(Duration::from_secs(2), conn.close()).await;
    }

    /// One heartbeat period on the leader session: the lease statement, the `hb`, the election,
    /// and the 60 s checks. An `Err` ends the session (the caller demotes and closes).
    async fn leader_tick(
        &self,
        conn: &mut PgConnection,
        periodic: &mut Periodic,
        pid: i32,
        demote_rx: &watch::Receiver<u64>,
    ) -> Result<(), SessionEnd> {
        let op = self.cfg.op_timeout;
        #[cfg(debug_assertions)]
        if self.inject_leader_panic.swap(false, Ordering::SeqCst) {
            panic!("injected leader task panic (test)");
        }
        // R102-03: a demotion requested from outside ends the session; nothing more runs on it.
        if demote_rx.has_changed().unwrap_or(true) {
            return Err(SessionEnd::Failed("demotion requested".into()));
        }
        // 1. The lease statement: the database time of the `hb` send, and proof that this very
        // backend still owns each role the instance believes it holds (R102-06).
        // R102-09: stamped before the send (conservative by the statement's latency).
        let sent_at = self.mono_now();
        let (t, backend, owns_engine, owns_maintenance) = match timed(
            op,
            sqlx::query_as::<_, leader::LeaseRow>(leader::LEASE_SQL).fetch_one(&mut *conn),
        )
        .await
        {
            Ok(r) => r,
            Err(e) => return Err(SessionEnd::Failed(format!("lease statement failed: {e}"))),
        };
        let held = self.roles();
        if backend != pid
            || (held.engine && !owns_engine)
            || (held.maintenance && !owns_maintenance)
        {
            return Err(SessionEnd::Failed(format!(
                "the leader session no longer owns its roles (pid {backend} vs {pid}, \
                 engine {owns_engine}, maintenance {owns_maintenance})"
            )));
        }
        *self.lease_ok.lock().unwrap_or_else(|p| p.into_inner()) = Some(sent_at);
        // Task 19: the database time of this lease statement anchors the age of a flag raised
        // from now on, and is `T_L` of the `hb` below.
        self.bus.set_lease_db_us(t);
        // 2. The `hb`, in its own non-durable transaction (RE-19).
        let n = self.hb_seq.fetch_add(1, Ordering::SeqCst) + 1;
        let age = self.bus.catch_up_age(t);
        let flagged = age.is_some();
        let mark = self.bus.flag_mark();
        // Registered before the COMMIT: the echo can reach the listener before the COMMIT
        // returns here.
        {
            let mut e = self.echo.lock().unwrap_or_else(|p| p.into_inner());
            e.pool_send_ok = false;
            e.sent.push_back(Sent {
                n,
                db_us: t,
                at: Instant::now(),
            });
        }
        let env = bus::Envelope::new(Message::Hb {
            instance: self.bus.instance(),
            n,
            catch_up: age.unwrap_or(0),
        });
        match self.send_hb(conn, &env).await {
            Ok(()) => {
                self.hb_sent.fetch_add(1, Ordering::Relaxed);
                let mut e = self.echo.lock().unwrap_or_else(|p| p.into_inner());
                e.own_send_ok = true;
                // The echo can beat this line (same thread): then nothing awaits it, and a clock
                // started now would never be reset until the next send.
                if e.sent.iter().any(|s| s.n == n) {
                    e.unechoed_since.get_or_insert_with(Instant::now);
                }
                drop(e);
                if flagged {
                    self.bus.flag_announced(mark);
                }
            }
            Err(HbError::Sql(e)) => {
                // Any SQL error of the transaction is a failed send: no demotion, no close.
                self.hb_failed(n);
                tracing::warn!(error = %e, "cluster hb send failed; catch-up scheduled");
            }
            Err(HbError::Fatal(e)) => {
                self.hb_failed(n);
                return Err(SessionEnd::Failed(format!("hb transaction: {e}")));
            }
        }
        // 3. The election: `pg_try_advisory_lock` for each role not held, never retried on this
        // session. Session locks are re-entrant, so a retry after a timeout could raise the hold
        // count; a timeout is an error and the session is closed.
        for role in self.cfg.roles.clone() {
            if self.holds(role) {
                continue;
            }
            if demote_rx.has_changed().unwrap_or(true) {
                return Err(SessionEnd::Failed("demotion requested".into()));
            }
            match timed(op, leader::try_lock(&mut *conn, role)).await {
                Ok(true) => {
                    // A demotion that landed during the statement: this session closes, it
                    // never reports a role (Decision 4).
                    if demote_rx.has_changed().unwrap_or(true) {
                        return Err(SessionEnd::Failed("demotion requested".into()));
                    }
                    if role == Role::Maintenance {
                        *self
                            .maintenance_since_us
                            .lock()
                            .unwrap_or_else(|p| p.into_inner()) = Some(t);
                    }
                    self.roles.send_modify(|r| *r = r.with(role, true));
                    self.role_acquisitions.fetch_add(1, Ordering::Relaxed);
                    // The row lists the role now, not at the next 15 s upsert.
                    self.instance_wake.notify_one();
                    tracing::info!(role = role.name(), "cluster role acquired");
                }
                Ok(false) => {}
                Err(e) => {
                    return Err(SessionEnd::Failed(format!(
                        "pg_try_advisory_lock({}): {e}",
                        role.name()
                    )));
                }
            }
        }
        // 4. The `CSLSINGL` existence check (RE-13): at startup and every `single_check_interval`.
        if periodic
            .single
            .is_none_or(|t| t.elapsed() >= self.cfg.single_check_interval)
        {
            periodic.single = Some(Instant::now());
            match timed(op, super::single_instance_live(&mut *conn)).await {
                Ok(live) => {
                    self.single_checks.fetch_add(1, Ordering::Relaxed);
                    self.single_conflict.store(live, Ordering::Relaxed);
                    if live {
                        self.single_conflict_logs.fetch_add(1, Ordering::Relaxed);
                        tracing::error!("{}", super::SINGLE_CONFLICT_MESSAGE);
                    }
                }
                Err(e) => {
                    return Err(SessionEnd::Failed(format!("CSLSINGL check: {e}")));
                }
            }
        }
        // 5. The squatter check.
        if periodic
            .squat
            .is_none_or(|t| t.elapsed() >= self.cfg.squatter_interval)
        {
            periodic.squat = Some(Instant::now());
            match timed(
                op,
                leader::squatters(
                    &mut *conn,
                    self.cfg.instance_live.as_secs_f64(),
                    self.cfg.squatter_grace.as_secs_f64(),
                ),
            )
            .await
            {
                Ok(list) => {
                    for s in &list {
                        self.squatter_logs.fetch_add(1, Ordering::Relaxed);
                        tracing::error!(
                            role = s.role.name(),
                            pid = s.pid,
                            usename = s.usename.as_deref().unwrap_or("?"),
                            application_name = s.application_name.as_deref().unwrap_or("?"),
                            "a role lock is held by a backend that is not the leader session of a \
                             live csl-api instance (lock squatter); the role cannot move"
                        );
                    }
                    *self.squatters.lock().unwrap_or_else(|p| p.into_inner()) = list;
                }
                Err(e) => {
                    return Err(SessionEnd::Failed(format!("squatter check: {e}")));
                }
            }
        }
        Ok(())
    }

    /// Execute one fenced write on the leader session. Returns `Some(reason)` when the session
    /// must end (the instance has demoted).
    async fn run_op(&self, conn: &mut PgConnection, next: LeaderOp) -> Option<String> {
        let LeaderOp { kind, reply } = next;
        #[cfg(debug_assertions)]
        if let OpKind::TestSql(sql) = &kind {
            // One statement (the extended protocol); a multi-statement `raw_sql` future is not
            // provably `Send` here.
            let r = sqlx::query(sql)
                .execute(&mut *conn)
                .await
                .map(|_| OpOutput::Done)
                .map_err(|e| LeaderError::Database(e.to_string()));
            let _ = reply.send(r);
            return None;
        }
        // Every fenced write is an engine-leader action.
        if !self.holds(Role::Engine) {
            let _ = reply.send(Err(LeaderError::NotLeader(Role::Engine.name())));
            return None;
        }
        // The lease check before every leader action.
        if !self.lease_fresh() {
            self.demote_all("lease heartbeat older than the lease limit");
            let _ = reply.send(Err(LeaderError::LeaseExpired));
            return Some("lease heartbeat older than the lease limit".into());
        }
        let op = self.cfg.op_timeout;
        let result: Result<OpOutput, LeaderError> = match kind {
            OpKind::Snapshots(rows) => self.snapshots_op(&mut *conn, &rows).await,
            OpKind::Stats(stats) => {
                match timed(op, leader::fenced_stats(&mut *conn, &stats)).await {
                    Ok(0) => Err(LeaderError::Fenced),
                    Ok(n) => Ok(OpOutput::Rows(n)),
                    Err(TimedError::Sql(e)) => {
                        if let Some(code) = self.row_error("stats", &e) {
                            self.fenced_row_errors.fetch_add(1, Ordering::Relaxed);
                            tracing::error!(
                                sqlstate = %code,
                                "engine stats write rejected by the server; skipped"
                            );
                            Err(LeaderError::RowSkipped(code))
                        } else {
                            Err(LeaderError::Database(e.to_string()))
                        }
                    }
                    Err(e) => Err(LeaderError::Database(e.to_string())),
                }
            }
            OpKind::Highlight(row) => self.highlight_txn(&mut *conn, &row).await,
            #[cfg(debug_assertions)]
            OpKind::TestSql(_) => Ok(OpOutput::Done),
        };
        match &result {
            Ok(OpOutput::Rows(_) | OpOutput::SnapshotsPartial(..)) => {
                self.fenced_writes.fetch_add(1, Ordering::Relaxed);
                let _ = reply.send(result);
                None
            }
            Ok(OpOutput::Highlight(h)) => {
                if h.inserted {
                    self.fenced_writes.fetch_add(1, Ordering::Relaxed);
                }
                let _ = reply.send(result);
                None
            }
            Ok(OpOutput::Done) => {
                let _ = reply.send(result);
                None
            }
            // A row error: rolled back, skipped, session and role kept.
            Err(LeaderError::RowSkipped(_)) => {
                let _ = reply.send(result);
                None
            }
            Err(e) => {
                // Any error or timeout on the leader session demotes first, then closes it.
                if matches!(e, LeaderError::Fenced) {
                    self.fenced_rejected.fetch_add(1, Ordering::Relaxed);
                }
                let why = e.to_string();
                self.demote_all(&why);
                let _ = reply.send(result);
                Some(why)
            }
        }
    }

    /// Is this server error a *row error* of the fenced write `key` (T2.103 item 4)? Classes 22
    /// (data exception), 23 (integrity constraint) and 54 (program limit) are. So is a repeat,
    /// within 10 min, of a server error that already demoted this instance for the same key
    /// (the backstop: at most one demotion per key, 1,024 keys): the first time such an error
    /// is remembered and `None` is returned, so the instance demotes. Connection failures,
    /// timeouts and the classes 08 and 57 are never row errors.
    fn row_error(&self, key: &str, e: &sqlx::Error) -> Option<String> {
        let sqlx::Error::Database(d) = e else {
            return None;
        };
        let code = d.code()?.to_string();
        let class = code.get(..2).unwrap_or("");
        if matches!(class, "22" | "23" | "54") {
            return Some(code);
        }
        if matches!(class, "08" | "57") {
            return None;
        }
        let now = Instant::now();
        let mut m = self.demoted_keys.lock().unwrap_or_else(|p| p.into_inner());
        m.retain(|_, t| now.saturating_duration_since(*t) < DEMOTED_KEY_TTL);
        let k = format!("{key}|{code}");
        if m.contains_key(&k) {
            return Some(code);
        }
        if m.len() >= DEMOTED_KEYS_MAX
            && let Some(oldest) = m.iter().min_by_key(|(_, t)| **t).map(|(k, _)| k.clone())
        {
            m.remove(&oldest);
        }
        m.insert(k, now);
        None
    }

    /// The snapshot batch. A row error of the batch retries the rows one by one in the same
    /// flush, so one server's bad snapshot does not stop the others; rows that fail again are
    /// skipped, logged at most once per server per 60 s, and counted.
    async fn snapshots_op(
        &self,
        conn: &mut PgConnection,
        rows: &[SnapshotRow],
    ) -> Result<OpOutput, LeaderError> {
        let op = self.cfg.op_timeout;
        match timed(op, leader::fenced_snapshots(&mut *conn, rows)).await {
            Ok(0) => return Err(LeaderError::Fenced),
            Ok(n) => return Ok(OpOutput::Rows(n)),
            Err(TimedError::Sql(e)) => {
                if self.row_error("snapshots", &e).is_none() {
                    return Err(LeaderError::Database(e.to_string()));
                }
            }
            Err(e) => return Err(LeaderError::Database(e.to_string())),
        }
        // No transaction is open (one autocommit statement): retry row by row.
        let mut written = 0;
        let mut skipped: Vec<Uuid> = Vec::new();
        for row in rows {
            match timed(
                op,
                leader::fenced_snapshots(&mut *conn, std::slice::from_ref(row)),
            )
            .await
            {
                Ok(0) => return Err(LeaderError::Fenced),
                Ok(n) => written += n,
                Err(TimedError::Sql(e)) => {
                    let Some(code) = self.row_error("snapshots", &e) else {
                        return Err(LeaderError::Database(e.to_string()));
                    };
                    self.fenced_row_errors.fetch_add(1, Ordering::Relaxed);
                    skipped.push(row.server_id);
                    let log = {
                        let now = Instant::now();
                        let mut m = self
                            .snapshot_row_logs
                            .lock()
                            .unwrap_or_else(|p| p.into_inner());
                        m.retain(|_, t| now.saturating_duration_since(*t) < SNAPSHOT_ROW_LOG_EVERY);
                        m.insert(row.server_id, now).is_none()
                    };
                    if log {
                        tracing::error!(
                            server = %row.server_id,
                            sqlstate = %code,
                            "engine snapshot rejected by the server; skipped"
                        );
                    }
                }
                Err(e) => return Err(LeaderError::Database(e.to_string())),
            }
        }
        Ok(OpOutput::SnapshotsPartial(written, skipped))
    }

    /// The fenced highlight transaction (Decision 4, "Fencing"): `BEGIN`, the fenced insert,
    /// `hl` only when a row was inserted, `COMMIT`. A `54000` at the **commit** of an attempt
    /// that sent `hl` re-runs the whole transaction once without `hl` (RE-9), raises the RE-18
    /// flag after it commits, and keeps the role. A row error of the insert (T2.103 item 4)
    /// rolls back on the same session and skips the highlight. An insert of 0 rows is either a
    /// replay (the id exists) or a session that does not own the role; the ownership predicate
    /// on its own tells them apart.
    async fn highlight_txn(
        &self,
        conn: &mut PgConnection,
        row: &HighlightRow,
    ) -> Result<OpOutput, LeaderError> {
        let op = self.cfg.op_timeout;
        let mut notify = true;
        let mut rerun = false;
        loop {
            let mut progress = Progress::default();
            let attempt = timed(
                op,
                self.highlight_attempt(&mut *conn, row, notify, &mut progress),
            )
            .await;
            match attempt {
                Ok(Attempt::Done {
                    inserted,
                    unencoded,
                }) => {
                    if unencoded || rerun {
                        self.bus.flag_raise();
                    }
                    return Ok(OpOutput::Highlight(HighlightOutcome {
                        inserted,
                        rerun_without_notification: rerun,
                    }));
                }
                Ok(Attempt::NotOwner) => return Err(LeaderError::Fenced),
                Err(TimedError::Sql(e))
                    if notify
                        && progress.stage == Stage::Commit
                        && progress.sent_hl
                        && bus::is_queue_full(&e) =>
                {
                    // The failed COMMIT ended the transaction; the session is usable.
                    self.bus
                        .stats()
                        .full_queue_reruns
                        .fetch_add(1, Ordering::Relaxed);
                    tracing::error!(
                        "notification queue full (54000) at the commit of a fenced highlight \
                         transaction; re-running it without notifications"
                    );
                    notify = false;
                    rerun = true;
                }
                Err(TimedError::Sql(e)) if progress.stage == Stage::Insert => {
                    let key = row.id.to_string();
                    let Some(code) = self.row_error(&key, &e) else {
                        return Err(LeaderError::Database(e.to_string()));
                    };
                    // The insert aborted the transaction: roll it back on this session.
                    if let Err(r) = timed(op, sqlx::query("ROLLBACK").execute(&mut *conn)).await {
                        return Err(LeaderError::Database(format!("rollback failed: {r}")));
                    }
                    self.fenced_row_errors.fetch_add(1, Ordering::Relaxed);
                    // Ids and the SQLSTATE only: never the body, the title or a user id.
                    tracing::error!(
                        highlight = %row.id,
                        server = %row.server_id,
                        sqlstate = %code,
                        "highlight insert rejected by the server; skipped"
                    );
                    return Err(LeaderError::RowSkipped(code));
                }
                Err(e) => return Err(LeaderError::Database(e.to_string())),
            }
        }
    }

    async fn highlight_attempt(
        &self,
        conn: &mut PgConnection,
        row: &HighlightRow,
        notify: bool,
        progress: &mut Progress,
    ) -> Result<Attempt, sqlx::Error> {
        progress.stage = Stage::Begin;
        sqlx::query("BEGIN").execute(&mut *conn).await?;
        progress.stage = Stage::Insert;
        let n = leader::fenced_highlight_insert(&mut *conn, row).await?;
        progress.stage = Stage::Other;
        let mut unencoded = false;
        if n == 0 {
            if !leader::owns_engine(&mut *conn).await? {
                return Ok(Attempt::NotOwner);
            }
        } else if notify {
            let env = bus::Envelope::new(Message::Hl { highlight: row.id });
            if !self.bus.send_on(&mut *conn, &env).await? {
                unencoded = true;
            } else {
                progress.sent_hl = true;
            }
        }
        progress.stage = Stage::Commit;
        sqlx::query("COMMIT").execute(&mut *conn).await?;
        Ok(Attempt::Done {
            inserted: n > 0,
            unencoded,
        })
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

    /// While the leader session is down no `hb` goes out on it, so nothing would ever test a
    /// half-open listener (the watchdog needs a send awaiting its echo): the `hb` is sent over
    /// the main pool instead, at most once per heartbeat interval. A failure is a database
    /// outage, which is nothing to blame on the listener, so it only skips the send.
    /// (T2.100: the ADR's task 20 test "A's session URL through a relay that stops" needs this.)
    async fn pool_hb(&self) {
        // R102-04: at most once per interval, whatever the echoes do to the registrations.
        {
            let mut last = self.last_pool_hb.lock().unwrap_or_else(|p| p.into_inner());
            if last.is_some_and(|t| t.elapsed() < self.cfg.hb_interval) {
                return;
            }
            *last = Some(Instant::now());
        }
        let n = self.hb_seq.fetch_add(1, Ordering::SeqCst) + 1;
        let Ok(t) = timed(self.cfg.op_timeout, db_now(&self.pool)).await else {
            return;
        };
        self.echo
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .sent
            .push_back(Sent {
                n,
                db_us: t,
                at: Instant::now(),
            });
        // T2.103 ruling 1: the RE-19 form (non-durable, `lock_timeout = 1s`), never `c`.
        let env = bus::Envelope::new(Message::Hb {
            instance: self.bus.instance(),
            n,
            catch_up: 0,
        });
        let sent = timed(self.cfg.op_timeout, async {
            let mut conn = self.pool.acquire().await?;
            let mut tx = sqlx::Connection::begin(&mut *conn).await?;
            sqlx::query("SET LOCAL synchronous_commit = off")
                .execute(&mut *tx)
                .await?;
            sqlx::query("SET LOCAL lock_timeout = '1s'")
                .execute(&mut *tx)
                .await?;
            let queued = self.bus.send_on(&mut tx, &env).await?;
            tx.commit().await?;
            if !queued {
                self.bus.flag_raise();
            }
            Ok::<(), sqlx::Error>(())
        })
        .await;
        let mut e = self.echo.lock().unwrap_or_else(|p| p.into_inner());
        if sent.is_ok() {
            self.pool_hbs.fetch_add(1, Ordering::Relaxed);
            e.pool_send_ok = true;
            if e.sent.iter().any(|s| s.n == n) {
                e.unechoed_since.get_or_insert_with(Instant::now);
            }
        } else {
            e.sent.retain(|s| s.n != n);
            e.pool_send_ok = false;
        }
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
        let mut last_identity_check: Option<Instant> = None;
        loop {
            tokio::select! {
                biased;
                () = super::stopped(&mut stop) => return,
                _ = t.tick() => {}
                () = self.instance_wake.notified() => {}
            }
            if let Err(e) = self.upsert_instance().await {
                tracing::warn!(error = %e, "cluster instance row upsert failed");
            }
            if last_identity_check.is_none_or(|t| t.elapsed() >= self.cfg.identity_check_interval) {
                last_identity_check = Some(Instant::now());
                self.check_identity().await;
            }
        }
    }

    /// The one writer of this instance's `api_instances` row (phase 1 wrote the minimal row;
    /// task 16 extends this statement and adds no second writer): liveness, the leader pid,
    /// `echo_at`, the roles held, `maintenance_since` (database time of the acquisition), the
    /// process's job-panic counter and the identity (`config_fp`, `key_check`).
    async fn upsert_instance(&self) -> Result<(), sqlx::Error> {
        let roles: Vec<&str> = Role::ALL
            .iter()
            .filter(|r| self.holds(**r))
            .map(|r| r.name())
            .collect();
        let (fp, kc) = match &self.cfg.identity {
            Some(i) => (Some(i.config_fp.clone()), Some(i.key_check.clone())),
            None => (None, None),
        };
        sqlx::query(
            "INSERT INTO api_instances (id, started_at, last_seen_at, version, roles, job_panics,
                                        leader_pid, maintenance_since, echo_at, config_fp,
                                        key_check)
             VALUES ($1, clock_timestamp(), clock_timestamp(), $2, $3::text[], $4, $5,
                     to_timestamp($6::bigint::float8 / 1000000.0),
                     to_timestamp($7::bigint::float8 / 1000000.0), $8, $9)
             ON CONFLICT (id) DO UPDATE SET last_seen_at = clock_timestamp(),
                 version = EXCLUDED.version, roles = EXCLUDED.roles,
                 job_panics = EXCLUDED.job_panics, leader_pid = EXCLUDED.leader_pid,
                 maintenance_since = EXCLUDED.maintenance_since, echo_at = EXCLUDED.echo_at,
                 config_fp = EXCLUDED.config_fp, key_check = EXCLUDED.key_check",
        )
        .bind(self.bus.instance())
        .bind(env!("CARGO_PKG_VERSION"))
        .bind(roles)
        .bind(i64::try_from(crate::maintenance::job_panics()).unwrap_or(i64::MAX))
        .bind(self.leader_pid())
        .bind(self.maintenance_since())
        .bind(self.echo_at())
        .bind(fp)
        .bind(kc)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Decision 7: another live instance with a different `config_fp` or `key_check` is an
    /// `error` log, naming which check differs. Never a secret: only the names of the checks.
    async fn check_identity(&self) {
        let Some(own) = &self.cfg.identity else {
            return;
        };
        match super::health::identity_mismatch(&self.pool, self.bus.instance(), own).await {
            Ok((cfg_differs, key_differs)) => {
                if cfg_differs {
                    self.identity_mismatch_logs.fetch_add(1, Ordering::Relaxed);
                    tracing::error!(
                        check = "config_fp",
                        "another live csl-api instance runs a different security-relevant \
                         configuration (proxy trust, token lifetimes, socket limits, retention, \
                         refresh grace or cluster mode); every instance must use the same \
                         settings; see ADR-0018"
                    );
                }
                if key_differs {
                    self.identity_mismatch_logs.fetch_add(1, Ordering::Relaxed);
                    tracing::error!(
                        check = "key_check",
                        "another live csl-api instance uses a different CSL_SECRET_KEY; game-server \
                         secrets and CSRF tokens will not work across instances; see ADR-0018"
                    );
                }
            }
            Err(e) => tracing::warn!(error = %e, "cluster identity check failed"),
        }
    }

    // ------------------------------------------------------------------ readiness

    /// Readiness condition 1(a): this instance's own `hb` send succeeded (on the leader session
    /// or, while that is down, over the main pool) and no echo came within the readiness window.
    /// The clock is the first successful send still awaiting its echo; only an echo resets it.
    fn send_fault_at(&self, now: Instant) -> bool {
        let e = self.echo.lock().unwrap_or_else(|p| p.into_inner());
        (e.own_send_ok || e.pool_send_ok)
            && e.unechoed_since
                .is_some_and(|t| now.saturating_duration_since(t) > self.cfg.readiness_echo_window)
    }

    /// Readiness condition 1(b) (T2.99 item 1): the listener has not been listening for more
    /// than `listener_down_window` without interruption. Does not depend on an `hb` send, so a
    /// failed send alone is still never a readiness event (RE-10).
    fn listener_fault_at(&self, now: Instant) -> bool {
        if self.listening() {
            return false;
        }
        self.ready
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .listener_down_since
            .is_some_and(|t| now.saturating_duration_since(t) > self.cfg.listener_down_window)
    }

    /// Condition 1: (a) or (b).
    fn local_fault_at(&self, now: Instant) -> bool {
        self.send_fault_at(now) || self.listener_fault_at(now)
    }

    fn local_fault(&self) -> bool {
        self.local_fault_at(Instant::now())
    }

    /// Record a change of the listener's state (`listening` and its down clock).
    fn set_listening(&self, on: bool) {
        let mut r = self.ready.lock().unwrap_or_else(|p| p.into_inner());
        if on {
            r.listener_down_since = None;
            self.listening_gen.fetch_add(1, Ordering::SeqCst);
        } else {
            r.listener_down_since.get_or_insert_with(Instant::now);
        }
        self.listening.send_replace(on);
    }

    /// Readiness condition 2 (T2.99 item 2): another live instance's bus works, which now means
    /// its stored `echo_at` is fresh **and** at least `peer_echo_lead` later than this
    /// instance's own in-memory `echo_at`: its bus worked after ours stopped. If it cannot be
    /// evaluated (the main pool fails), it counts as false.
    async fn peer_healthy(&self) -> bool {
        // Bounded: a stalled database must not stall `/health/ready` (it then counts as false).
        timed(
            self.cfg.op_timeout,
            condition2(
                &self.pool,
                self.bus.instance(),
                self.echo_at(),
                self.cfg.peer_echo_window,
                self.cfg.peer_echo_lead,
            ),
        )
        .await
        .unwrap_or(false)
    }

    /// `/health/ready` for `postgres` mode (RE-10, T2.99): `false` (503) only when condition 1
    /// holds (own sends succeed but no echo comes back, or the listener has not been listening
    /// for the window) **and** condition 2 holds. Otherwise `true`. After a 503 the instance
    /// returns to `true` only when an echo has arrived again and the post-reconnect catch-up
    /// finished, and condition 2 is evaluated again while latched (R94-02).
    pub async fn ready(&self) -> bool {
        self.ready_at(Instant::now()).await
    }

    /// [`Self::ready`] with the monotonic time injected (tests cross the 15 s windows without
    /// sleeping them).
    pub async fn ready_at(&self, now: Instant) -> bool {
        let fault = self.local_fault_at(now);
        let latched = self.ready.lock().unwrap_or_else(|p| p.into_inner()).latched;
        // Condition 2 is evaluated also while latched (R94-02): with no healthy peer the fault is
        // not local and the last instance must stay routable.
        let peers = (fault || latched) && self.peer_healthy().await;
        let mut r = self.ready.lock().unwrap_or_else(|p| p.into_inner());
        if r.latched {
            if !peers {
                r.latched = false;
            } else {
                // T2.103 ruling 2: an own echo since the 503 releases the latch; catch-up is
                // not a readiness input.
                let echoed = self.echoes() > r.echoes_at_latch;
                if echoed && !fault {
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

    /// One evaluation of the outage rule (Decision 2, "Listener outage", rewritten by task 20 /
    /// T2.99 item 3). The local sockets get `Goodbye { server_shutdown }` **once per outage**,
    /// when `/health/ready` has answered 503 at every evaluation for `goodbye_after_unready` and
    /// the main pool answers, so clients reconnect to a ready instance (m-5) only while this
    /// instance is out of routing. An outage **begins** when condition 1 first holds and
    /// **ends only when an own echo arrives** (a listener that reconnects without an echo does
    /// not end it, R97-04). When the database cannot be reached the sockets are kept (nothing
    /// reaches them meanwhile, and a cluster-wide outage must not cause a reconnect storm).
    /// Returns `true` when this call sent the `Goodbye`.
    pub async fn outage_tick(&self) -> bool {
        self.outage_tick_at(Instant::now()).await
    }

    /// [`Self::outage_tick`] with the monotonic time injected. `unready_since` starts at the
    /// first evaluation that sees 503, so a test crosses the 15 s by passing later instants.
    pub async fn outage_tick_at(&self, now: Instant) -> bool {
        let fault = self.local_fault_at(now);
        let ready = self.ready_at(now).await;
        let echoes = self.echoes();
        let due = {
            let mut o = self.outage.lock().unwrap_or_else(|p| p.into_inner());
            if o.begun && echoes > o.echoes_at_begin {
                *o = OutageState::default();
            }
            if !o.begun && fault {
                o.begun = true;
                o.echoes_at_begin = echoes;
            }
            if !o.begun || ready {
                o.unready_since = None;
            } else {
                o.unready_since.get_or_insert(now);
            }
            !o.sent
                && o.unready_since.is_some_and(|t| {
                    now.saturating_duration_since(t) >= self.cfg.goodbye_after_unready
                })
        };
        if !due {
            return false;
        }
        let pool_answers = timed(self.cfg.op_timeout, async {
            db_now(&self.pool).await.map(|_| ())
        })
        .await
        .is_ok();
        if !pool_answers {
            return false;
        }
        {
            let mut o = self.outage.lock().unwrap_or_else(|p| p.into_inner());
            // An echo may have arrived while the pool was asked.
            if !o.begun || o.sent || self.echoes() > o.echoes_at_begin {
                return false;
            }
            o.sent = true;
        }
        let n = self.handlers.listener_outage().await;
        self.outage_goodbyes.fetch_add(1, Ordering::Relaxed);
        tracing::warn!(
            sockets = n,
            "cluster instance not ready for over {:?} (listener or heartbeat echo lost) while \
             another instance is healthy; told local sockets Goodbye(server_shutdown) so clients \
             reconnect elsewhere",
            self.cfg.goodbye_after_unready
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
                    catch_up: 0,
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
            // R94-08: a stop interrupts a probe that waits for the pool or its timeout.
            let probe = tokio::select! {
                biased;
                () = super::stopped(&mut stop) => return,
                p = self.probe_once() => p,
            };
            match probe {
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

/// R102-01: empties the `Roles` watch when the leader task is dropped.
struct DemoteOnDrop(Arc<ClusterStatus>);

impl Drop for DemoteOnDrop {
    fn drop(&mut self) {
        self.0.demote_all("leader task ended");
        self.0.leader_connected.store(false, Ordering::Relaxed);
        *self.0.leader_pid.lock().unwrap_or_else(|p| p.into_inner()) = None;
    }
}

/// Timestamps of the 60 s checks of one leader session.
#[derive(Default)]
struct Periodic {
    single: Option<Instant>,
    squat: Option<Instant>,
}

/// Which statement of a highlight attempt is running (T2.103 items 3 and 4).
#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Stage {
    #[default]
    Begin,
    Insert,
    Other,
    Commit,
}

#[derive(Default)]
struct Progress {
    stage: Stage,
    /// `hl` was queued in the attempt's transaction.
    sent_hl: bool,
}

enum Attempt {
    /// Committed.
    Done { inserted: bool, unencoded: bool },
    /// 0 rows and the backend does not hold the engine lock.
    NotOwner,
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
        let (ops_tx, ops_rx) = mpsc::channel(64);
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
            ready: Mutex::new(ReadyState {
                // The listener has not been listening since this runtime exists.
                listener_down_since: Some(Instant::now()),
                ..ReadyState::default()
            }),
            outage: Mutex::new(OutageState::default()),
            outage_goodbyes: AtomicU64::new(0),
            listening: watch::channel(false).0,
            kill_listener: watch::channel(0).0,
            probe_seen: watch::channel(None).0,
            leader_pid: Mutex::new(None),
            leader_down_since: Mutex::new(Some(Instant::now())),
            roles: watch::channel(Roles::default()).0,
            lease_ok: Mutex::new(None),
            ops_tx,
            demote_tx: watch::channel(0).0,
            instance_wake: Notify::new(),
            maintenance_since_us: Mutex::new(None),
            identity_mismatch_logs: AtomicU64::new(0),
            hb_seq: AtomicU64::new(0),
            listening_gen: AtomicU64::new(0),
            demotions: AtomicU64::new(0),
            role_acquisitions: AtomicU64::new(0),
            fenced_writes: AtomicU64::new(0),
            fenced_rejected: AtomicU64::new(0),
            squatter_logs: AtomicU64::new(0),
            single_conflict_logs: AtomicU64::new(0),
            single_conflict: AtomicBool::new(false),
            single_checks: AtomicU64::new(0),
            tcp_warnings: AtomicU64::new(0),
            squatters: Mutex::new(Vec::new()),
            pool_hbs: AtomicU64::new(0),
            last_pool_hb: Mutex::new(None),
            fenced_row_errors: AtomicU64::new(0),
            demoted_keys: Mutex::new(std::collections::HashMap::new()),
            snapshot_row_logs: Mutex::new(std::collections::HashMap::new()),
            #[cfg(debug_assertions)]
            clock_skew_ns: AtomicU64::new(0),
            #[cfg(debug_assertions)]
            drop_echoes: AtomicBool::new(false),
            #[cfg(debug_assertions)]
            check_lease_pause: Mutex::new(None),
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
            #[cfg(debug_assertions)]
            inject_leader_panic: AtomicBool::new(false),
        });
        let (stop, stop_rx) = watch::channel(false);
        let prio_rx = Arc::new(tokio::sync::Mutex::new(prio_rx));
        let fifo_rx = Arc::new(tokio::sync::Mutex::new(fifo_rx));
        let ops_rx = Arc::new(tokio::sync::Mutex::new(ops_rx));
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
            .push(supervise(&status, "leader", stop_rx.clone(), {
                let rx = ops_rx;
                move |s, st| s.leader_task(st, rx.clone())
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
            // R94-08: a task that does not stop in time is aborted, not detached.
            let abort = t.abort_handle();
            if tokio::time::timeout(Duration::from_secs(6), t)
                .await
                .is_err()
            {
                abort.abort();
            }
        }
        let _ = sqlx::query("DELETE FROM api_instances WHERE id = $1")
            .bind(self.status.bus.instance())
            .execute(&self.status.pool)
            .await;
    }
}

/// R102-10: answer a fenced write that reached the leader task while no session is established.
fn reject_op(op: LeaderOp) {
    let _ = op
        .reply
        .send(Err(LeaderError::NotLeader("any (no leader session)")));
}
