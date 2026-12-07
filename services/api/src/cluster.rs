//! ADR-0018 (F-08d / F-82): running more than one API instance. **Phase 0 (this file) and
//! phase 1a ([`bus`], [`handlers`], [`runtime`])**; the module docs of those three describe
//! phase 1a.
//!
//! Phase 0 adds the pieces that need no cross-instance behaviour and leave `single` mode
//! (the default) behaviourally unchanged:
//!
//! * [`check_startup`]: `CSL_CLUSTER_MODE=postgres` is *parsed and validated* by
//!   [`Config`](crate::config::Config) (unknown mode, unusable session URL, a
//!   `CSL_WS_REVALIDATE_S` above 60). Phase 2b lifted the refusal of the mode itself; what
//!   remains is the dev memory store, whose objects exist in one process only. [`ClusterRuntime`]
//!   is what `serve` starts in `postgres` mode.
//! * [`Guard`]: the mixed-mode guard of Decision 1. One dedicated idle [`PgConnection`] (never
//!   a pool connection: sqlx recycles pool connections, which would silently drop a session
//!   lock) on `CSL_DATABASE_SESSION_URL` (default `CSL_DATABASE_URL`). In `single` mode it holds
//!   the session lock `CSLSINGL` for the life of the process and also tries the two role locks
//!   `CSLLDENG` and `CSLLDMNT` (RE-3), so a `postgres` instance next to it cannot start a second
//!   engine or maintenance loop. Not getting `CSLSINGL` logs `error` every interval (60 s): a
//!   second `single` instance, or a `single` instance left over from a deploy. In `postgres`
//!   mode the guard only *checks* whether a `single` instance is live, with a read of
//!   `pg_locks` and never by taking the lock (RE-13: taking and releasing it would make two
//!   `postgres` instances that check at the same moment each see the other's brief hold as a
//!   `single` instance). Warn only, never refuse to start (rolling deploys overlap).
//! * The guard is started **only** from the binary's `serve` path. [`crate::build_state`], the
//!   test suite and library users take no lock, so parallel test states never contend for
//!   `CSLSINGL`. A guard connection failure logs `warn` with backoff and never affects serving.
//!
//! Phase 1 moves the `postgres`-mode check onto the leader session (the check is
//! [`single_instance_live`], already here and tested). **Phase 2a ([`leader`], [`runtime`])**
//! adds election, the lease check, the squatter check and the fenced writes on that session,
//! and the `CSLSINGL` check on it every 60 s; the lock keys are defined here once. In
//! `postgres` mode `serve` does not start the guard ([`start_guard`], R94-07), so an instance
//! holds at most `CSL_DB_MAX_CONNECTIONS` + 2 connections (pool, listener, leader session). The
//! `single`-mode guard sets and `SHOW`-checks the four TCP options of Decision 4 (T2.87 item
//! 7), so the role locks it holds are released about 25 s after a silent loss of its host.

pub mod bus;
pub mod engine;
pub mod handlers;
pub mod health;
pub mod leader;
pub mod runtime;
pub mod txn;

pub use bus::{Bus, LocalBus, Message, Notifier, PgBus};
pub use handlers::{Handlers, StateHandlers};
pub use leader::{LeaderError, Role, Roles};
pub use runtime::{Cluster, ClusterConfig, ClusterError, ClusterStatus};
pub use txn::BusTx;

use crate::config::{ClusterMode, Config, ConfigResult, bail};
use crate::state::AppState;
use sqlx::postgres::PgConnectOptions;
use sqlx::{ConnectOptions, Connection, PgConnection};
use std::str::FromStr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering};
use std::time::Duration;
use tokio::sync::watch;
use tokio::time::{Instant, MissedTickBehavior};

/// Session advisory lock held by a `single`-mode instance: `"CSLSINGL"` as a big-endian i64.
pub const LOCK_SINGLE: i64 = 0x4353_4C53_494E_474C;
/// Role lock of the engine leader (`"CSLLDENG"`), phase 2. Held by a `single` instance too.
pub const LOCK_ENGINE: i64 = 0x4353_4C4C_4445_4E47;
/// Role lock of the maintenance leader (`"CSLLDMNT"`), phase 2. Held by a `single` instance too.
pub const LOCK_MAINTENANCE: i64 = 0x4353_4C4C_444D_4E54;

/// `application_name` of the guard connection: it names the holder in `pg_stat_activity` (the
/// phase 2 squatter check logs it).
pub const GUARD_APPLICATION_NAME: &str = "csl-api-guard";

/// The message of the `single`-mode guard error. Operators grep for it.
pub const SINGLE_CONFLICT_MESSAGE: &str = "another csl-api instance in single mode uses this \
     database; realtime, rate limits and highlights are wrong; see ADR-0018";

/// How often the guard tries its locks (`single`) or checks `pg_locks` (`postgres`).
pub const GUARD_INTERVAL: Duration = Duration::from_secs(60);
/// Per statement and connect timeout of the guard. A timeout counts as a connection failure.
const GUARD_OP_TIMEOUT: Duration = Duration::from_secs(5);
const GUARD_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const BACKOFF_START: Duration = Duration::from_secs(1);
const BACKOFF_MAX: Duration = Duration::from_secs(60);

/// Refuse the startup combinations ADR-0018 does not allow (yet).
///
/// * `postgres` with the dev memory store (Decision 1, row 15: objects exist in one process
///   only);
/// * `postgres` at all, in phase 0: the bus, listener and singleton roles (phases 1 and 2) do
///   not exist yet, and a `postgres` instance without them would silently lose realtime
///   delivery. Remove this branch with phase 2.
///
/// `memory_store` is whether the binary was asked for the dev in-memory object store.
pub fn check_startup(cfg: &Config, memory_store: bool) -> ConfigResult<()> {
    if cfg.cluster_mode != ClusterMode::Postgres {
        return Ok(());
    }
    if memory_store {
        bail!(
            "CSL_CLUSTER_MODE=postgres cannot run with the dev in-memory object store \
             (its objects exist in one process only); configure CSL_R2_*"
        );
    }
    Ok(())
}

/// Everything `serve` starts in `postgres` mode (ADR-0018 phase 2b): the cluster runtime (the
/// listener, the leader session with the two roles, the heartbeat, catch-up, the instance row)
/// and the engine driver, installed on the state. [`Self::shutdown`] is the one graceful order:
/// the engine leader's last fenced flush first, while the leader session is open, then the
/// cluster (which releases the roles).
pub struct ClusterRuntime {
    state: AppState,
    cluster: Cluster,
    driver: Arc<engine::EngineDriver>,
}

impl ClusterRuntime {
    /// Start the runtime for `state`, whose sink must be `sink`, built with
    /// [`EngineSink::with_cluster`](crate::highlights::EngineSink::with_cluster). Fails when the
    /// listener cannot connect or the startup probe does not arrive (RE-20 excepted).
    pub async fn start(
        state: &AppState,
        sink: Arc<crate::highlights::EngineSink>,
    ) -> Result<Self, ClusterError> {
        let Some(bus) = state.bus.pg() else {
            return Err(ClusterError::NotPostgresMode);
        };
        let handlers = Arc::new(StateHandlers::new(state.clone()));
        let cluster = Cluster::start(
            ClusterConfig::from_config(&state.cfg),
            state.db.clone(),
            bus.clone(),
            handlers,
        )
        .await?;
        let status = cluster.status();
        state.install_cluster(status.clone());
        let driver = engine::EngineDriver::start(state, sink, status);
        Ok(Self {
            state: state.clone(),
            cluster,
            driver,
        })
    }

    /// The runtime's status (readiness, roles).
    pub fn status(&self) -> Arc<ClusterStatus> {
        self.cluster.status()
    }

    /// The engine driver.
    pub fn driver(&self) -> &Arc<engine::EngineDriver> {
        &self.driver
    }

    /// Stop: the engine leader's last fenced flush, then the cluster.
    pub async fn shutdown(self, timeout: Duration) {
        self.driver.shutdown(timeout).await;
        self.cluster.shutdown().await;
        // R105-04: break the state -> status/driver -> state cycle.
        self.state.uninstall_cluster();
    }
}

/// RE-13: is a `single`-mode instance live? A read of `pg_locks`; **never takes the lock**.
/// `true` when some session holds `CSLSINGL` (granted) in the current database.
pub async fn single_instance_live(conn: &mut PgConnection) -> Result<bool, sqlx::Error> {
    // `classid` is the high 32 bits of the bigint key and `objid` the low 32 bits.
    // 0x43534C53 = "CSLS", 0x494E474C = "INGL". Advisory locks are per database, but `pg_locks`
    // lists those of every database of the cluster: without the `database` condition (which
    // the ADR's query lacks) a `single` instance on another database of the same server, or a
    // second deployment, would be reported as a live `single` instance.
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM pg_locks WHERE locktype = 'advisory'
                          AND database = (SELECT oid FROM pg_database
                                           WHERE datname = current_database())
                          AND classid = x'43534C53'::bigint::oid
                          AND objid = x'494E474C'::bigint::oid
                          AND objsubid = 1 AND granted)",
    )
    .fetch_one(conn)
    .await
}

/// What the guard knows right now (read by tests and, later, by the cluster health fields).
#[derive(Debug, Default)]
pub struct GuardStatus {
    connected: AtomicBool,
    single: AtomicBool,
    engine: AtomicBool,
    maintenance: AtomicBool,
    conflict: AtomicBool,
    conflict_logs: AtomicU64,
    sessions: AtomicU64,
    pid: AtomicI32,
    tcp_warnings: AtomicU64,
}

impl GuardStatus {
    /// The dedicated connection is up.
    pub fn connected(&self) -> bool {
        self.connected.load(Ordering::Relaxed)
    }
    /// `CSLSINGL` is held by this guard (`single` mode only).
    pub fn holds_single(&self) -> bool {
        self.single.load(Ordering::Relaxed)
    }
    /// `CSLLDENG` is held by this guard (`single` mode only).
    pub fn holds_engine(&self) -> bool {
        self.engine.load(Ordering::Relaxed)
    }
    /// `CSLLDMNT` is held by this guard (`single` mode only).
    pub fn holds_maintenance(&self) -> bool {
        self.maintenance.load(Ordering::Relaxed)
    }
    /// A mode mismatch or duplicate is currently detected: in `single` mode `CSLSINGL` is held
    /// by another session, in `postgres` mode a `single` instance holds it.
    pub fn conflict(&self) -> bool {
        self.conflict.load(Ordering::Relaxed)
    }
    /// How many times the conflict `error` was logged.
    pub fn conflict_logs(&self) -> u64 {
        self.conflict_logs.load(Ordering::Relaxed)
    }
    /// Connections opened so far (1 + the number of reconnects).
    pub fn sessions(&self) -> u64 {
        self.sessions.load(Ordering::Relaxed)
    }
    /// Server pid of the current guard connection, 0 while not connected.
    pub fn backend_pid(&self) -> i32 {
        self.pid.load(Ordering::Relaxed)
    }
    /// TCP options (Decision 4) that the `SHOW` read-back found 0 or different, summed over
    /// sessions (T2.87 item 7).
    pub fn tcp_warnings(&self) -> u64 {
        self.tcp_warnings.load(Ordering::Relaxed)
    }

    fn session_ended(&self) {
        self.connected.store(false, Ordering::Relaxed);
        self.single.store(false, Ordering::Relaxed);
        self.engine.store(false, Ordering::Relaxed);
        self.maintenance.store(false, Ordering::Relaxed);
        self.conflict.store(false, Ordering::Relaxed);
        self.pid.store(0, Ordering::Relaxed);
    }
}

/// Settings of one [`Guard`].
#[derive(Debug, Clone)]
pub struct GuardConfig {
    pub mode: ClusterMode,
    /// The session URL: a direct connection or a session-mode pooler, never transaction mode.
    pub url: String,
    /// Period of the lock attempts or checks; [`GUARD_INTERVAL`] in production, shorter in tests.
    pub interval: Duration,
    /// DEV/TEST ONLY: SQL run right after connecting and before the `SHOW` read-back (a test
    /// provokes a mismatch with `SET tcp_keepalives_idle = 0`). Compiled out of release builds.
    #[cfg(debug_assertions)]
    pub after_connect_sql: Option<String>,
}

impl GuardConfig {
    pub fn from_config(cfg: &Config) -> Self {
        Self {
            mode: cfg.cluster_mode,
            url: cfg.session_url().to_owned(),
            interval: GUARD_INTERVAL,
            #[cfg(debug_assertions)]
            after_connect_sql: None,
        }
    }
}

/// The guard of the binary's `serve` path (R94-07): `Some` in `single` mode only. In `postgres`
/// mode the `CSLSINGL` check runs on the leader session (every 60 s, task 11), so no extra
/// connection is held and an instance stays within `CSL_DB_MAX_CONNECTIONS` + 2.
pub fn start_guard(cfg: &Config) -> Option<Guard> {
    (cfg.cluster_mode == ClusterMode::Single).then(|| Guard::spawn(GuardConfig::from_config(cfg)))
}

/// The running guard task. Dropping the handle leaves it running; stop it with
/// [`Guard::shutdown`] (closes the session, which releases every lock at once) or
/// [`Guard::abort`].
pub struct Guard {
    status: Arc<GuardStatus>,
    stop: watch::Sender<bool>,
    task: tokio::task::JoinHandle<()>,
}

impl Guard {
    /// Start the guard task. Never fails and never blocks: connection errors are retried with
    /// backoff inside the task. Call it only from the binary's `serve` path.
    pub fn spawn(cfg: GuardConfig) -> Self {
        let status = Arc::new(GuardStatus::default());
        let (stop, stop_rx) = watch::channel(false);
        let task = tokio::spawn(run(cfg, status.clone(), stop_rx));
        Self { status, stop, task }
    }

    pub fn status(&self) -> Arc<GuardStatus> {
        self.status.clone()
    }

    /// Stop, close the connection (the server releases the locks) and wait up to `grace`.
    pub async fn shutdown(self, grace: Duration) {
        let _ = self.stop.send(true);
        let mut task = self.task;
        if tokio::time::timeout(grace, &mut task).await.is_err() {
            task.abort();
        }
    }

    /// Stop at once without a graceful close (tests).
    pub fn abort(&self) {
        self.task.abort();
    }
}

enum SessionEnd {
    Stopped,
    Failed(String),
}

async fn stopped(stop: &mut watch::Receiver<bool>) {
    if stop.wait_for(|s| *s).await.is_err() {
        std::future::pending::<()>().await;
    }
}

async fn connect(url: &str) -> Result<PgConnection, String> {
    let opts = PgConnectOptions::from_str(url)
        .map_err(|_| "the session URL is not a valid PostgreSQL URL".to_owned())?
        .application_name(GUARD_APPLICATION_NAME);
    // The error text of a failed connect can carry the host but never the password.
    match tokio::time::timeout(GUARD_CONNECT_TIMEOUT, opts.connect()).await {
        Ok(Ok(mut c)) => {
            // Decision 4 / T2.87 item 7: the guard holds the role locks of a `single` instance,
            // so a silent loss of its host must release them as the leader session's are
            // released. `SET` after connect, not startup options (R102-08): a pooler that
            // rejects unknown startup parameters must not stop the guard connecting.
            let _ = tokio::time::timeout(GUARD_CONNECT_TIMEOUT, leader::apply_tcp_options(&mut c))
                .await;
            Ok(c)
        }
        Ok(Err(e)) => Err(e.to_string()),
        Err(_) => Err("connect timed out".to_owned()),
    }
}

async fn run(cfg: GuardConfig, status: Arc<GuardStatus>, mut stop: watch::Receiver<bool>) {
    let mut backoff = BACKOFF_START;
    loop {
        let conn = tokio::select! {
            biased;
            () = stopped(&mut stop) => return,
            c = connect(&cfg.url) => c,
        };
        let failure = match conn {
            Ok(conn) => {
                backoff = BACKOFF_START;
                match session(&cfg, &status, conn, &mut stop).await {
                    SessionEnd::Stopped => return,
                    SessionEnd::Failed(e) => e,
                }
            }
            Err(e) => e,
        };
        tracing::warn!(
            error = %failure,
            retry_in_s = backoff.as_secs(),
            "cluster guard connection failed; serving is unaffected, retrying"
        );
        tokio::select! {
            biased;
            () = stopped(&mut stop) => return,
            () = tokio::time::sleep(backoff) => {}
        }
        backoff = (backoff * 2).min(BACKOFF_MAX);
    }
}

/// One connection's life: an attempt or check at once, then every `cfg.interval`.
async fn session(
    cfg: &GuardConfig,
    status: &GuardStatus,
    mut conn: PgConnection,
    stop: &mut watch::Receiver<bool>,
) -> SessionEnd {
    status.sessions.fetch_add(1, Ordering::Relaxed);
    let pid =
        match timed(sqlx::query_scalar::<_, i32>("SELECT pg_backend_pid()").fetch_one(&mut conn))
            .await
        {
            Ok(p) => p,
            Err(e) => return SessionEnd::Failed(e),
        };
    #[cfg(debug_assertions)]
    if let Some(sql) = &cfg.after_connect_sql
        && let Err(e) = timed(sqlx::query(sql).execute(&mut conn)).await
    {
        return SessionEnd::Failed(e);
    }
    // `SHOW` read-back of the TCP options (warn on a mismatch, never fail: Unix sockets and
    // some platforms ignore them).
    match tokio::time::timeout(
        GUARD_OP_TIMEOUT * 4,
        leader::check_tcp_settings(&mut conn, "guard"),
    )
    .await
    {
        Ok(bad) => {
            status
                .tcp_warnings
                .fetch_add(bad.len() as u64, Ordering::Relaxed);
        }
        Err(_) => return SessionEnd::Failed("TCP settings read-back timed out".to_owned()),
    }
    status.pid.store(pid, Ordering::Relaxed);
    status.connected.store(true, Ordering::Relaxed);
    let mut t = tokio::time::interval_at(Instant::now(), cfg.interval);
    t.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let end = loop {
        tokio::select! {
            biased;
            () = stopped(stop) => break SessionEnd::Stopped,
            _ = t.tick() => {}
        }
        // Any error or timeout ends the session: the connection is closed and a new one is
        // opened, never a retry on the same session (a lock call whose answer was lost could
        // otherwise have raised the re-entrant hold count; ADR-0018 Decision 4).
        let step = match alive(&mut conn, pid).await {
            Ok(()) => match cfg.mode {
                ClusterMode::Single => single_tick(status, &mut conn).await,
                ClusterMode::Postgres => postgres_tick(status, &mut conn).await,
            },
            Err(e) => Err(e),
        };
        if let Err(e) = step {
            break SessionEnd::Failed(e);
        }
    };
    status.session_ended();
    // Closing sends Terminate; the server then releases every session lock at once.
    let _ = tokio::time::timeout(GUARD_OP_TIMEOUT, conn.close()).await;
    end
}

async fn timed<T>(fut: impl Future<Output = Result<T, sqlx::Error>>) -> Result<T, String> {
    match tokio::time::timeout(GUARD_OP_TIMEOUT, fut).await {
        Ok(Ok(v)) => Ok(v),
        Ok(Err(e)) => Err(e.to_string()),
        Err(_) => Err("statement timed out".to_owned()),
    }
}

/// Every tick first proves the connection is alive and still the same backend. Without it a
/// guard that already holds every lock would send nothing and never notice a dropped
/// connection; and a different backend (a transaction-mode pooler in the session URL) would
/// not hold the session locks this guard believes it holds.
async fn alive(conn: &mut PgConnection, pid: i32) -> Result<(), String> {
    let now =
        timed(sqlx::query_scalar::<_, i32>("SELECT pg_backend_pid()").fetch_one(conn)).await?;
    if now != pid {
        return Err(
            "the server backend changed under the guard (is the session URL behind a \
             transaction-mode pooler?)"
                .to_owned(),
        );
    }
    Ok(())
}

/// `single` mode: take `CSLSINGL` and the two role locks when free, keep what is held.
async fn single_tick(status: &GuardStatus, conn: &mut PgConnection) -> Result<(), String> {
    for (key, held) in [
        (LOCK_SINGLE, &status.single),
        (LOCK_ENGINE, &status.engine),
        (LOCK_MAINTENANCE, &status.maintenance),
    ] {
        if held.load(Ordering::Relaxed) {
            continue;
        }
        let got = timed(
            sqlx::query_scalar::<_, bool>("SELECT pg_try_advisory_lock($1)")
                .bind(key)
                .fetch_one(&mut *conn),
        )
        .await?;
        if got {
            held.store(true, Ordering::Relaxed);
            if key == LOCK_SINGLE {
                tracing::info!("cluster guard: holding the single-instance lock (CSLSINGL)");
            }
        }
    }
    report_conflict(status, !status.single.load(Ordering::Relaxed));
    Ok(())
}

/// `postgres` mode: look for a live `single` instance without taking any lock (RE-13).
async fn postgres_tick(status: &GuardStatus, conn: &mut PgConnection) -> Result<(), String> {
    let live = timed(single_instance_live(&mut *conn)).await?;
    report_conflict(status, live);
    Ok(())
}

fn report_conflict(status: &GuardStatus, conflict: bool) {
    status.conflict.store(conflict, Ordering::Relaxed);
    if conflict {
        status.conflict_logs.fetch_add(1, Ordering::Relaxed);
        tracing::error!("{SINGLE_CONFLICT_MESSAGE}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(mode: &str) -> Config {
        let env = [
            ("CSL_DATABASE_URL", "postgres://u:p@h:5432/d"),
            ("CSL_PUBLIC_BASE_URL", "https://api.example.com"),
            (
                "CSL_SECRET_KEY",
                "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff",
            ),
            ("CSL_CLUSTER_MODE", mode),
        ];
        Config::from_lookup(|k| {
            env.iter()
                .find(|(n, _)| *n == k)
                .map(|(_, v)| (*v).to_owned())
        })
        .unwrap()
    }

    /// The keys are the ASCII names of the ADR, and the `pg_locks` check uses the matching
    /// halves (`classid` = high 32 bits, `objid` = low 32 bits).
    #[test]
    fn lock_keys_spell_the_adr_names() {
        for (key, name) in [
            (LOCK_SINGLE, b"CSLSINGL"),
            (LOCK_ENGINE, b"CSLLDENG"),
            (LOCK_MAINTENANCE, b"CSLLDMNT"),
        ] {
            assert_eq!(key.to_be_bytes(), *name);
        }
        assert_eq!(LOCK_SINGLE >> 32, 0x4353_4C53);
        assert_eq!(LOCK_SINGLE & 0xFFFF_FFFF, 0x494E_474C);
        assert_eq!(LOCK_ENGINE >> 32, LOCK_MAINTENANCE >> 32, "same class");
    }

    #[test]
    fn single_and_postgres_mode_start_but_postgres_not_with_the_memory_store() {
        check_startup(&cfg("single"), false).unwrap();
        // The dev memory store only matters for postgres mode (single is unchanged).
        check_startup(&cfg("single"), true).unwrap();
        // Phase 2b lifted the refusal of the mode itself.
        check_startup(&cfg("postgres"), false).unwrap();
        let e = check_startup(&cfg("postgres"), true)
            .unwrap_err()
            .to_string();
        assert!(e.contains("in-memory object store"), "{e}");
    }
}
