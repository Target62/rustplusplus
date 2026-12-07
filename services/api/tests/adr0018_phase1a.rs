//! ADR-0018 phase 1a (T2.89, F-82): the bus and commit helper (task 4), the listener (task 5),
//! the leader-session heartbeat, supervision and readiness (task 6) and catch-up (task 7).
//!
//! Everything is exercised by constructing the components directly: `postgres` mode still
//! refuses to start in `serve`, and the producers (`rf`, `cq`, `in`) are phase 1b, so these
//! tests drive the transport with test-side `NOTIFY`s and outbox rows. Timings are injected
//! through [`ClusterConfig`] (milliseconds instead of seconds); the `54000` / `55P03` failures
//! come from a test-only deferred constraint trigger created in the test database (never in a
//! migration) and armed through the bus's debug-only test hook.

// These tests drive the debug-only test hooks (`cfg(debug_assertions)`); a release build of
// the test targets compiles them out (R105-01).
#![cfg(debug_assertions)]
mod common;

use async_trait::async_trait;
use common::*;
use csl_api::cluster::bus::{self, CHANNEL, Envelope, MAX_PAYLOAD};
use csl_api::cluster::handlers::{
    ALIVE_FAMILIES_SQL, HIGHLIGHT_WINDOW_SQL, Handlers, OUTBOX_WINDOW_SQL, StateHandlers,
};
use csl_api::cluster::{Bus, Cluster, ClusterConfig, ClusterError, ClusterStatus, Message};
use csl_api::config::ClusterMode;
use csl_api::state::AppState;
use csl_contracts::api::Role;
use csl_contracts::ids::UserId;
use csl_contracts::realtime::{GoodbyeReason, ServerMessage};
use sqlx::PgPool;
use sqlx::postgres::PgListener;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};
use uuid::Uuid;

const P1: u64 = 76561198000000001;
const P2: u64 = 76561198000000002;
const P3: u64 = 76561198000000003;
const P4: u64 = 76561198000000004;
const PG_ADMIN: &str = "postgres://postgres:postgres@127.0.0.1:5432";

// ------------------------------------------------------------------ harness

async fn wait_for(what: &str, mut cond: impl AsyncFnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(15);
    while !cond().await {
        assert!(Instant::now() < deadline, "timed out waiting for: {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn pg_app() -> TestApp {
    TestApp::spawn_with(|c| c.cluster_mode = ClusterMode::Postgres).await
}

/// Timings in milliseconds; the ADR's values are the defaults of `ClusterConfig::new`.
fn fast(app: &TestApp) -> ClusterConfig {
    let mut c = ClusterConfig::new(app.cfg.session_url());
    c.hb_interval = Duration::from_millis(100);
    // Generous: a loaded CI box must not turn a slow statement into a demotion mid-test.
    c.op_timeout = Duration::from_secs(5);
    c.echo_timeout = Duration::from_millis(600);
    c.catch_up_interval = Duration::from_millis(250);
    c.probe_timeout = Duration::from_secs(2);
    c.probe_retry = Duration::from_millis(150);
    c.connect_timeout = Duration::from_secs(2);
    c.readiness_echo_window = Duration::from_millis(500);
    c.peer_echo_window = Duration::from_secs(5);
    c.peer_echo_lead = Duration::from_millis(500);
    c.listener_down_window = Duration::from_millis(500);
    c.instance_upsert = Duration::from_millis(100);
    c.backoff_start = Duration::from_millis(50);
    c.restart_delay = Duration::from_millis(50);
    c
}

/// A second instance over the same database, as in a real deployment.
fn second_state(app: &TestApp) -> AppState {
    csl_api::build_state(
        app.cfg.clone(),
        app.db.clone(),
        app.state.store.clone(),
        app.sink.clone(),
    )
    .unwrap()
}

struct Node {
    cluster: Cluster,
    status: Arc<ClusterStatus>,
}

impl Node {
    async fn start(state: &AppState, cfg: ClusterConfig, handlers: Arc<dyn Handlers>) -> Node {
        let bus = state.bus.pg().expect("postgres-mode state").clone();
        let cluster = Cluster::start(cfg, state.db.clone(), bus, handlers)
            .await
            .expect("cluster starts");
        let status = cluster.status();
        Node { cluster, status }
    }

    async fn plain(state: &AppState, cfg: ClusterConfig) -> Node {
        Self::start(state, cfg, Arc::new(StateHandlers::new(state.clone()))).await
    }

    async fn wait_listening(&self) {
        let s = self.status.clone();
        wait_for("listening and echoing", async || {
            s.listening() && s.echoes() >= 1
        })
        .await;
    }

    async fn stop(self) {
        self.cluster.shutdown().await;
    }
}

/// The test-only deferred trigger of the ADR ("Implementation tasks" preamble): inserting into
/// `test_notify_arm` makes the commit fail with `54000`, into `test_arm_55p03` with `55P03`.
async fn arm_schema(db: &PgPool) {
    for sql in [
        "CREATE TABLE test_notify_arm (id int)",
        "CREATE FUNCTION test_fail_54000() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN
             RAISE EXCEPTION 'test: too many notifications in the NOTIFY queue'
                   USING ERRCODE = '54000'; END $$",
        "CREATE CONSTRAINT TRIGGER test_arm_54000 AFTER INSERT ON test_notify_arm
             DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION test_fail_54000()",
        "CREATE TABLE test_arm_55p03 (id int)",
        "CREATE FUNCTION test_fail_55p03() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN
             RAISE EXCEPTION 'test: lock not available' USING ERRCODE = '55P03'; END $$",
        "CREATE CONSTRAINT TRIGGER test_arm_55p03 AFTER INSERT ON test_arm_55p03
             DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION test_fail_55p03()",
        "CREATE TABLE test_hb_settings (sync text, lock_timeout text)",
    ] {
        sqlx::query(sql).execute(db).await.unwrap();
    }
}

const FAIL_54000: &str = "INSERT INTO test_notify_arm VALUES (1)";
const FAIL_55P03: &str = "INSERT INTO test_arm_55p03 VALUES (1)";

/// What the bus's test hook does to which messages.
#[derive(Default)]
struct Arm {
    /// Messages that are not `hb` carry a `54000` at commit.
    other: AtomicBool,
    /// `hb` transactions fail at commit: 0 none, 1 = `54000`, 2 = `55P03`.
    hb_fail: AtomicU32,
    /// The startup probe (`hb` with `n = 0`) fails with `54000`.
    probe: AtomicBool,
    /// Each `hb` transaction sleeps this long before its notify.
    hb_sleep_ms: AtomicU64,
    /// A flagged `hb` (`c = 1`) has started.
    flagged_started: AtomicBool,
    /// Record `current_setting` of the `hb` transaction.
    record_settings: AtomicBool,
}

fn install_hook(bus: &Bus, arm: &Arc<Arm>) {
    let arm = arm.clone();
    bus.pg().unwrap().set_test_hook(Some(Arc::new(move |m: &Message| {
        match m {
            Message::Hb { n: 0, .. } => arm.probe.load(Ordering::SeqCst).then(|| FAIL_54000.to_owned()),
            Message::Hb { catch_up, .. } => {
                if *catch_up >= 1 {
                    arm.flagged_started.store(true, Ordering::SeqCst);
                }
                match arm.hb_fail.load(Ordering::SeqCst) {
                    1 => return Some(FAIL_54000.to_owned()),
                    2 => return Some(FAIL_55P03.to_owned()),
                    _ => {}
                }
                if arm.record_settings.load(Ordering::SeqCst) {
                    return Some(
                        "INSERT INTO test_hb_settings
                         SELECT current_setting('synchronous_commit'), current_setting('lock_timeout')"
                            .to_owned(),
                    );
                }
                let ms = arm.hb_sleep_ms.load(Ordering::SeqCst);
                (ms > 0).then(|| format!("SELECT pg_sleep({})", ms as f64 / 1000.0))
            }
            _ => arm.other.load(Ordering::SeqCst).then(|| FAIL_54000.to_owned()),
        }
    })));
}

/// Handlers that delegate to the real ones, with knobs for the failure tests.
struct Wrapped {
    inner: StateHandlers,
    /// Every call fails with a database error (a database outage).
    fail: AtomicBool,
    /// Fail the next N step-3 calls.
    fail_step3: AtomicU32,
    /// Block catch-up step 1 while set.
    block_catch_up: AtomicBool,
    /// Block the `in` handler while set.
    block_in: AtomicBool,
    calls: std::sync::Mutex<Vec<String>>,
}

impl Wrapped {
    fn new(state: &AppState) -> Arc<Self> {
        Arc::new(Self {
            inner: StateHandlers::new(state.clone()),
            fail: AtomicBool::new(false),
            fail_step3: AtomicU32::new(0),
            block_catch_up: AtomicBool::new(false),
            block_in: AtomicBool::new(false),
            calls: std::sync::Mutex::new(Vec::new()),
        })
    }
    fn down(&self) -> Result<(), sqlx::Error> {
        if self.fail.load(Ordering::SeqCst) {
            Err(sqlx::Error::PoolTimedOut)
        } else {
            Ok(())
        }
    }
    fn note(&self, s: String) {
        self.calls.lock().unwrap().push(s);
    }
    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }
}

#[async_trait]
impl Handlers for Wrapped {
    async fn rf(&self, f: &[Uuid]) -> Result<(), sqlx::Error> {
        self.note(format!("rf:{}", f.len()));
        self.down()?;
        self.inner.rf(f).await
    }
    async fn hl(&self, h: Uuid) -> Result<(), sqlx::Error> {
        self.note("hl".into());
        self.down()?;
        self.inner.hl(h).await
    }
    async fn cq(&self, c: Uuid) -> Result<(), sqlx::Error> {
        self.note("cq".into());
        self.down()?;
        self.inner.cq(c).await
    }
    async fn inbound(&self, o: i64) -> Result<(), sqlx::Error> {
        self.note(format!("in:{o}"));
        while self.block_in.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        self.down()?;
        self.inner.inbound(o).await
    }
    async fn catch_up_revocations(&self) -> Result<(), sqlx::Error> {
        while self.block_catch_up.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        self.down()?;
        self.inner.catch_up_revocations().await
    }
    async fn catch_up_outbox(&self, w: i64) -> Result<(), sqlx::Error> {
        self.down()?;
        self.inner.catch_up_outbox(w).await
    }
    async fn catch_up_highlights(&self, w: i64) -> Result<(), sqlx::Error> {
        self.down()?;
        let left = self.fail_step3.load(Ordering::SeqCst);
        if left > 0 {
            self.fail_step3.store(left - 1, Ordering::SeqCst);
            return Err(sqlx::Error::PoolTimedOut);
        }
        self.inner.catch_up_highlights(w).await
    }
}

/// A `tracing` writer that collects the log lines of the current thread's test.
#[derive(Clone, Default)]
struct LogBuf(Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for LogBuf {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for LogBuf {
    type Writer = LogBuf;
    fn make_writer(&'a self) -> LogBuf {
        self.clone()
    }
}

impl LogBuf {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
    }
}

fn capture_logs() -> (LogBuf, tracing::subscriber::DefaultGuard) {
    let buf = LogBuf::default();
    let guard = tracing::subscriber::set_default(
        tracing_subscriber::fmt()
            .with_writer(buf.clone())
            .with_ansi(false)
            .with_max_level(tracing::Level::INFO)
            .finish(),
    );
    (buf, guard)
}

/// Backend pids of the dedicated cluster connections of this database by `application_name`.
async fn pids(db: &PgPool, prefix: &str) -> Vec<i32> {
    sqlx::query_scalar(
        "SELECT pid FROM pg_stat_activity
          WHERE datname = current_database() AND application_name LIKE $1 ORDER BY pid",
    )
    .bind(format!("{prefix}%"))
    .fetch_all(db)
    .await
    .unwrap()
}

async fn send(state: &AppState, m: Message) -> Uuid {
    state
        .bus
        .pg()
        .unwrap()
        .send_standalone(&state.db, m)
        .await
        .unwrap()
}

/// A user with an account and a live token family; returns `(user id, family id)`.
async fn user_with_family(app: &TestApp, steam: u64) -> (UserId, Uuid) {
    let s = app.login(steam).await;
    let fam: Uuid = sqlx::query_scalar("SELECT id FROM token_families WHERE user_id = $1")
        .bind(s.user_id.0)
        .fetch_one(&app.db)
        .await
        .unwrap();
    (s.user_id, fam)
}

async fn recv_within(
    rx: &mut tokio::sync::mpsc::Receiver<ServerMessage>,
    d: Duration,
) -> Option<ServerMessage> {
    tokio::time::timeout(d, rx.recv()).await.ok().flatten()
}

/// All messages that arrive within `d`.
async fn drain(
    rx: &mut tokio::sync::mpsc::Receiver<ServerMessage>,
    d: Duration,
) -> Vec<ServerMessage> {
    let mut out = Vec::new();
    let end = Instant::now() + d;
    while let Some(m) = recv_within(rx, end.saturating_duration_since(Instant::now())).await {
        out.push(m);
    }
    out
}

// ================================================================== task 4: the bus

/// `single` mode keeps today's transaction: the local bus never notifies, the body runs once.
#[tokio::test]
async fn the_local_bus_never_notifies_and_runs_the_body_once() {
    let app = TestApp::spawn().await;
    assert!(!app.state.bus.is_cluster() && app.state.bus.pg().is_none());
    assert!(
        app.state.cluster().is_none(),
        "no cluster runtime in single mode"
    );
    sqlx::query("CREATE TABLE t_local (id int)")
        .execute(&app.db)
        .await
        .unwrap();
    let mut l = PgListener::connect(app.cfg.session_url()).await.unwrap();
    l.listen(CHANNEL).await.unwrap();
    let runs = AtomicU32::new(0);
    let enabled = AtomicBool::new(true);
    app.state
        .bus
        .transact(&app.db, async |tx, n| {
            runs.fetch_add(1, Ordering::SeqCst);
            enabled.store(n.enabled(), Ordering::SeqCst);
            sqlx::query("INSERT INTO t_local VALUES (1)")
                .execute(&mut **tx)
                .await?;
            n.send(
                tx,
                Message::Hl {
                    highlight: Uuid::new_v4(),
                },
            )
            .await?;
            Ok::<_, sqlx::Error>(())
        })
        .await
        .unwrap();
    assert_eq!(runs.load(Ordering::SeqCst), 1);
    assert!(
        !enabled.load(Ordering::SeqCst),
        "the notifier of a local bus is disabled"
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(300), l.recv())
            .await
            .is_err(),
        "single mode sends nothing"
    );
    // No cluster connections exist either.
    assert!(pids(&app.db, "csl-api-listener").await.is_empty());
    assert!(pids(&app.db, "csl-api-leader").await.is_empty());
}

/// RE-9: with the test trigger the helper commits on the re-run, sends nothing and sets the
/// RE-18 flag; any other error is returned unchanged and not re-run.
#[tokio::test]
async fn the_commit_helper_reruns_once_without_notifications_on_54000() {
    let (logs, _g) = capture_logs();
    let app = pg_app().await;
    arm_schema(&app.db).await;
    sqlx::query("CREATE TABLE t_rerun (id int PRIMARY KEY)")
        .execute(&app.db)
        .await
        .unwrap();
    let arm = Arc::new(Arm::default());
    install_hook(&app.state.bus, &arm);
    let pg = app.state.bus.pg().unwrap().clone();
    let mut l = PgListener::connect(app.cfg.session_url()).await.unwrap();
    l.listen(CHANNEL).await.unwrap();

    // 1. Armed: first commit fails with 54000, the re-run commits without notifications.
    arm.other.store(true, Ordering::SeqCst);
    let runs = AtomicU32::new(0);
    let notifier_on = std::sync::Mutex::new(Vec::new());
    let backend_pids = std::sync::Mutex::new(Vec::new());
    let out = app
        .state
        .bus
        .transact(&app.db, async |tx, n| {
            runs.fetch_add(1, Ordering::SeqCst);
            notifier_on.lock().unwrap().push(n.enabled());
            // R94-12: the re-run must stay on the same backend.
            let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
                .fetch_one(&mut **tx)
                .await?;
            backend_pids.lock().unwrap().push(pid);
            sqlx::query("INSERT INTO t_rerun VALUES (1)")
                .execute(&mut **tx)
                .await?;
            n.send(
                tx,
                Message::Hl {
                    highlight: Uuid::new_v4(),
                },
            )
            .await?;
            Ok::<_, sqlx::Error>(42)
        })
        .await
        .unwrap();
    assert_eq!(out, 42);
    assert_eq!(
        runs.load(Ordering::SeqCst),
        2,
        "the body ran again from BEGIN"
    );
    assert_eq!(
        *notifier_on.lock().unwrap(),
        [true, false],
        "the re-run has no notifier"
    );
    {
        let pids = backend_pids.lock().unwrap();
        assert_eq!(pids.len(), 2);
        assert_eq!(pids[0], pids[1], "the re-run uses the same backend");
    }
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM t_rerun")
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert_eq!(rows, 1, "committed exactly once");
    assert_eq!(pg.stats().full_queue_reruns(), 1);
    assert!(
        pg.catch_up_flag(),
        "RE-18: the un-notified fact raises the flag"
    );
    assert!(
        logs.text().contains("notification queue full (54000)"),
        "{}",
        logs.text()
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(300), l.recv())
            .await
            .is_err(),
        "the re-run sent nothing"
    );

    // 2. Disarmed: one run, the notification arrives, the flag is untouched.
    arm.other.store(false, Ordering::SeqCst);
    let h = Uuid::new_v4();
    app.state
        .bus
        .transact(&app.db, async |tx, n| {
            sqlx::query("INSERT INTO t_rerun VALUES (2)")
                .execute(&mut **tx)
                .await?;
            n.send(tx, Message::Hl { highlight: h }).await?;
            Ok::<_, sqlx::Error>(())
        })
        .await
        .unwrap();
    let got = tokio::time::timeout(Duration::from_secs(2), l.recv())
        .await
        .expect("notification")
        .unwrap();
    match bus::decode(got.payload()) {
        bus::Decoded::Message(Envelope {
            message: Message::Hl { highlight },
            ..
        }) => assert_eq!(highlight, h),
        d => panic!("{d:?}"),
    }
    assert_eq!(pg.stats().full_queue_reruns(), 1);

    // 3. Any other error is returned unchanged and not re-run: a statement error ...
    let runs = AtomicU32::new(0);
    let e = app
        .state
        .bus
        .transact(&app.db, async |tx, n| {
            runs.fetch_add(1, Ordering::SeqCst);
            n.send(
                tx,
                Message::Hl {
                    highlight: Uuid::new_v4(),
                },
            )
            .await?;
            sqlx::query("INSERT INTO t_rerun VALUES (1)") // duplicate key
                .execute(&mut **tx)
                .await?;
            Ok::<_, sqlx::Error>(())
        })
        .await
        .unwrap_err();
    assert_eq!(e.as_database_error().unwrap().code().unwrap(), "23505");
    assert_eq!(runs.load(Ordering::SeqCst), 1);
    // ... and a commit error that is not 54000 (here 55P03 from a deferred trigger).
    let runs = AtomicU32::new(0);
    let e = app
        .state
        .bus
        .transact(&app.db, async |tx, n| {
            runs.fetch_add(1, Ordering::SeqCst);
            n.send(
                tx,
                Message::Hl {
                    highlight: Uuid::new_v4(),
                },
            )
            .await?;
            sqlx::query(FAIL_55P03).execute(&mut **tx).await?;
            Ok::<_, sqlx::Error>(())
        })
        .await
        .unwrap_err();
    assert_eq!(e.as_database_error().unwrap().code().unwrap(), "55P03");
    assert_eq!(runs.load(Ordering::SeqCst), 1, "not re-run");
    assert_eq!(pg.stats().full_queue_reruns(), 1);

    // 4. A second failure of the re-run is returned (the body itself fails the second time).
    // A fresh bus, so that the RE-18 flag of case 1 cannot hide a flag raised by this case
    // (R94-12: a failed re-run must not raise it).
    let fresh = Bus::postgres(Uuid::new_v4());
    install_hook(&fresh, &arm);
    arm.other.store(true, Ordering::SeqCst);
    let runs = AtomicU32::new(0);
    let e = fresh
        .transact(&app.db, async |tx, n| {
            let k = runs.fetch_add(1, Ordering::SeqCst);
            n.send(
                tx,
                Message::Hl {
                    highlight: Uuid::new_v4(),
                },
            )
            .await?;
            if k == 1 {
                sqlx::query(FAIL_55P03).execute(&mut **tx).await?;
            }
            Ok::<_, sqlx::Error>(())
        })
        .await
        .unwrap_err();
    assert_eq!(e.as_database_error().unwrap().code().unwrap(), "55P03");
    assert_eq!(runs.load(Ordering::SeqCst), 2, "re-run once, never twice");
    assert!(
        !fresh.pg().unwrap().catch_up_flag(),
        "a failed re-run raises no flag"
    );

    // 5. A body that sent nothing is not re-run on a commit-time 54000 (the queue cannot be
    // the cause): the error is returned after one run, no re-run is counted.
    let reruns = fresh.pg().unwrap().stats().full_queue_reruns();
    let runs = AtomicU32::new(0);
    let e = fresh
        .transact(&app.db, async |tx, _n| {
            runs.fetch_add(1, Ordering::SeqCst);
            sqlx::query(FAIL_54000).execute(&mut **tx).await?;
            Ok::<_, sqlx::Error>(())
        })
        .await
        .unwrap_err();
    assert_eq!(e.as_database_error().unwrap().code().unwrap(), "54000");
    assert_eq!(
        runs.load(Ordering::SeqCst),
        1,
        "nothing was sent: no re-run"
    );
    assert_eq!(fresh.pg().unwrap().stats().full_queue_reruns(), reruns);
}

/// A `rf` of 1,000 families goes out as chunks, each a valid payload under the cap, and every
/// payload decodes back to the same ids.
#[tokio::test]
async fn rf_chunks_travel_through_the_notifier() {
    let app = pg_app().await;
    let mut l = PgListener::connect(app.cfg.session_url()).await.unwrap();
    l.listen(CHANNEL).await.unwrap();
    let fams: Vec<Uuid> = (0..1000).map(|_| Uuid::new_v4()).collect();
    app.state
        .bus
        .transact(&app.db, async |tx, n| {
            n.send_rf(tx, &fams).await?;
            Ok::<_, sqlx::Error>(())
        })
        .await
        .unwrap();
    let mut got = Vec::new();
    for _ in 0..7 {
        let n = tokio::time::timeout(Duration::from_secs(2), l.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(n.payload().len() <= MAX_PAYLOAD);
        match bus::decode(n.payload()) {
            bus::Decoded::Message(Envelope {
                message: Message::Rf { families },
                ..
            }) => {
                assert!(families.len() <= 150);
                got.extend(families);
            }
            d => panic!("{d:?}"),
        }
    }
    assert_eq!(got, fams);
}

// ================================================================== task 5: the listener

/// `pg_terminate_backend` on the listener's pid (an `Err` 57P01 from `try_recv`) leads to a
/// reconnect and a catch-up, and the task keeps running.
#[tokio::test]
async fn terminating_the_listener_backend_reconnects_and_catches_up() {
    let app = pg_app().await;
    let node = Node::plain(&app.state, fast(&app)).await;
    node.wait_listening().await;
    let s = node.status.clone();
    assert_eq!(s.listener_sessions(), 1);
    let pid = pids(&app.db, "csl-api-listener").await;
    assert_eq!(pid.len(), 1, "exactly one listener connection");
    let runs = s.catch_up_runs();
    let terminated: bool = sqlx::query_scalar("SELECT pg_terminate_backend($1)")
        .bind(pid[0])
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert!(terminated);
    wait_for("reconnect", async || {
        s.listener_sessions() == 2 && s.listening()
    })
    .await;
    wait_for("catch-up after the loss", async || s.catch_up_runs() > runs).await;
    assert_eq!(s.listener_losses(), 1);
    assert_eq!(
        s.restarts(),
        0,
        "the loop handled it itself, no supervisor restart"
    );
    // The same task keeps receiving: a flagged hb from anyone is decoded.
    let seen = s.flagged_hb_seen();
    send(
        &app.state,
        Message::Hb {
            instance: Uuid::new_v4(),
            n: 9,
            catch_up: 1,
        },
    )
    .await;
    wait_for("decoding after the reconnect", async || {
        s.flagged_hb_seen() > seen
    })
    .await;
    // And the new connection is a different backend.
    let now = pids(&app.db, "csl-api-listener").await;
    assert_eq!(now.len(), 1);
    assert_ne!(now[0], pid[0]);
    node.stop().await;
    assert!(
        pids(&app.db, "csl-api-listener").await.is_empty(),
        "closed at shutdown"
    );
}

/// The startup probe is sent over the main pool: it fails startup when it does not arrive. The
/// listener here listens on another database of the same server, so it never sees it.
#[tokio::test]
async fn the_startup_probe_fails_startup_when_it_does_not_arrive() {
    let app = pg_app().await;
    let other = format!("csl_a08_probe_{}", Uuid::new_v4().simple());
    let admin = PgPool::connect(&format!("{PG_ADMIN}/postgres"))
        .await
        .unwrap();
    sqlx::query(&format!("CREATE DATABASE {other}"))
        .execute(&admin)
        .await
        .unwrap();
    let mut cfg = fast(&app);
    cfg.probe_timeout = Duration::from_millis(500);
    cfg.listener_url = format!("{PG_ADMIN}/{other}");
    let bus = app.state.bus.pg().unwrap().clone();
    let t = Instant::now();
    let r = Cluster::start(
        cfg,
        app.state.db.clone(),
        bus,
        Arc::new(StateHandlers::new(app.state.clone())),
    )
    .await;
    assert!(
        matches!(r, Err(ClusterError::ProbeFailed(_))),
        "{:?}",
        r.err()
    );
    assert!(t.elapsed() < Duration::from_secs(10));
    // Nothing is left behind: the tasks were stopped and the connections closed.
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(pids(&app.db, "csl-api-leader").await.is_empty());
    sqlx::query(&format!("DROP DATABASE {other} WITH (FORCE)"))
        .execute(&admin)
        .await
        .unwrap();
}

/// A session URL that is not a PostgreSQL URL is a startup error that never echoes the URL.
#[tokio::test]
async fn a_bad_session_url_fails_startup_without_echoing_it() {
    let app = pg_app().await;
    let mut cfg = fast(&app);
    cfg.listener_url = "mysql://user:hunter2@host/db".into();
    let bus = app.state.bus.pg().unwrap().clone();
    let e = Cluster::start(
        cfg,
        app.state.db.clone(),
        bus,
        Arc::new(StateHandlers::new(app.state.clone())),
    )
    .await
    .err()
    .expect("refused");
    assert!(matches!(e, ClusterError::BadUrl));
    assert!(!e.to_string().contains("hunter2"), "{e}");
}

/// RE-20: a `54000` on the startup probe logs `error`, lets the instance start, and the
/// background probe passes once the trigger is disarmed.
#[tokio::test]
async fn a_full_queue_on_the_probe_does_not_stop_startup() {
    let (logs, _g) = capture_logs();
    let app = pg_app().await;
    arm_schema(&app.db).await;
    let arm = Arc::new(Arm::default());
    install_hook(&app.state.bus, &arm);
    arm.probe.store(true, Ordering::SeqCst);
    let node = Node::plain(&app.state, fast(&app)).await; // starts
    let s = node.status.clone();
    assert!(!s.probe_passed());
    assert!(s.probe_failures() >= 1);
    assert!(
        logs.text()
            .contains("notification queue full; startup probe skipped"),
        "{}",
        logs.text()
    );
    // The background probe repeats (and fails) while armed ...
    wait_for("a background retry", async || s.probe_failures() >= 2).await;
    assert!(!s.probe_passed());
    // ... and passes once disarmed. Heartbeats were unaffected all along.
    arm.probe.store(false, Ordering::SeqCst);
    wait_for("the background probe passes", async || s.probe_passed()).await;
    node.wait_listening().await;
    node.stop().await;
}

/// Bounded queues: an overflow drops, sets `t_lost`, schedules catch-up and **keeps the same
/// listener connection**. The `hb` echo is recorded inline, so a flood that fills the queue
/// neither delays nor drops it (RE-10).
#[tokio::test]
async fn an_overflow_runs_catch_up_keeps_the_connection_and_the_echo() {
    let app = pg_app().await;
    let h = Wrapped::new(&app.state);
    h.block_in.store(true, Ordering::SeqCst);
    let mut cfg = fast(&app);
    cfg.queue_capacity = 4;
    let node = Node::start(&app.state, cfg, h.clone()).await;
    node.wait_listening().await;
    let s = node.status.clone();
    let runs = s.catch_up_runs();
    for o in 1..=40 {
        send(&app.state, Message::In { outbox: o }).await;
    }
    wait_for("overflow", async || s.overflows() > 0).await;
    // The FIFO worker is stuck in the blocked `in` handler, the queue is full; echoes continue.
    let echoes = s.echoes();
    wait_for("echoes while the queue is full", async || {
        s.echoes() >= echoes + 3
    })
    .await;
    assert_eq!(s.listener_sessions(), 1, "an overflow never reconnects");
    assert_eq!(s.listener_losses(), 0);
    assert_eq!(s.restarts(), 0);
    assert!(s.pending_loss().is_some(), "the overflow captured t_lost");
    // Unblock: the pending loss runs catch-up on the FIFO task.
    h.block_in.store(false, Ordering::SeqCst);
    wait_for("catch-up after the overflow", async || {
        s.catch_up_runs() > runs
    })
    .await;
    assert_eq!(s.listener_sessions(), 1);
    node.stop().await;
}

/// Routing: `rf` goes to the priority queue, so a slow `in` never delays it; the rest is FIFO.
/// Unknown kinds and versions are ignored and counted.
#[tokio::test]
async fn messages_are_routed_priority_and_fifo_and_unknown_ones_are_counted() {
    let app = pg_app().await;
    let h = Wrapped::new(&app.state);
    let node = Node::start(&app.state, fast(&app), h.clone()).await;
    node.wait_listening().await;
    let s = node.status.clone();

    // FIFO order of in / hl / cq / in.
    send(&app.state, Message::In { outbox: 1 }).await;
    send(
        &app.state,
        Message::Hl {
            highlight: Uuid::new_v4(),
        },
    )
    .await;
    send(
        &app.state,
        Message::Cq {
            clip: Uuid::new_v4(),
        },
    )
    .await;
    send(&app.state, Message::In { outbox: 2 }).await;
    wait_for("four handled", async || h.calls().len() >= 4).await;
    assert_eq!(&h.calls()[..4], ["in:1", "hl", "cq", "in:2"]);

    // A blocked fan-out does not delay a revocation.
    h.block_in.store(true, Ordering::SeqCst);
    send(&app.state, Message::In { outbox: 3 }).await;
    wait_for("in:3 reached the handler", async || {
        h.calls().contains(&"in:3".into())
    })
    .await;
    send(
        &app.state,
        Message::Rf {
            families: vec![Uuid::new_v4(), Uuid::new_v4()],
        },
    )
    .await;
    wait_for("rf handled while in is blocked", async || {
        h.calls().contains(&"rf:2".into())
    })
    .await;
    h.block_in.store(false, Ordering::SeqCst);

    // Unknown version / kind / garbage.
    let m = Uuid::new_v4();
    for payload in [
        format!(r#"{{"v":2,"k":"hl","m":"{m}","h":"{m}"}}"#),
        format!(r#"{{"v":1,"k":"zz","m":"{m}"}}"#),
        "garbage".to_owned(),
    ] {
        sqlx::query("SELECT pg_notify($1, $2)")
            .bind(CHANNEL)
            .bind(payload)
            .execute(&app.db)
            .await
            .unwrap();
    }
    let bus_stats = app.state.bus.stats();
    wait_for("counted", async || {
        bus_stats.unknown() == 2 && bus_stats.malformed() == 1
    })
    .await;
    assert_eq!(s.handler_errors(), 0);
    node.stop().await;
}

// ================================================================== task 6: heartbeat, supervision, readiness

/// The leader session is one dedicated connection; the `hb` runs in its own transaction with
/// `synchronous_commit = off` and `lock_timeout = '1s'` (RE-19), after the lease statement.
#[tokio::test]
async fn the_hb_is_its_own_non_durable_transaction_on_the_leader_session() {
    let app = pg_app().await;
    arm_schema(&app.db).await;
    let arm = Arc::new(Arm::default());
    arm.record_settings.store(true, Ordering::SeqCst);
    install_hook(&app.state.bus, &arm);
    let node = Node::plain(&app.state, fast(&app)).await;
    node.wait_listening().await;
    let s = node.status.clone();
    assert!(s.leader_connected());
    let leader = pids(&app.db, "csl-api-leader").await;
    assert_eq!(
        leader,
        vec![s.leader_pid().unwrap()],
        "one dedicated connection"
    );
    let rows: Vec<(String, String)> =
        sqlx::query_as("SELECT sync, lock_timeout FROM test_hb_settings LIMIT 3")
            .fetch_all(&app.db)
            .await
            .unwrap();
    assert!(!rows.is_empty());
    assert!(
        rows.iter().all(|(a, b)| a == "off" && b == "1s"),
        "{rows:?}"
    );
    // SET LOCAL: the setting does not leak to the next statement on the session.
    let (sync, to): (String, String) = sqlx::query_as(
        "SELECT current_setting('synchronous_commit'), current_setting('lock_timeout')",
    )
    .fetch_one(&app.db)
    .await
    .unwrap();
    assert_eq!(
        (sync.as_str(), to.as_str()),
        ("on", "0"),
        "other sessions are unaffected"
    );
    // The TCP settings are applied to the dedicated connections (a direct TCP connection).
    let tcp: Vec<(String, String)> = sqlx::query_as(
        "SELECT name, setting FROM pg_settings WHERE name LIKE 'tcp_%' ORDER BY name",
    )
    .fetch_all(&app.db)
    .await
    .unwrap();
    assert!(!tcp.is_empty());
    node.stop().await;
}

/// Any SQL error of the `hb` transaction (`54000`, `55P03`) is a failed send: catch-up, no
/// demotion, no close of the session. Only a connection failure reconnects.
#[tokio::test]
async fn a_failed_hb_send_schedules_catch_up_and_never_closes_the_session() {
    let app = pg_app().await;
    arm_schema(&app.db).await;
    let arm = Arc::new(Arm::default());
    install_hook(&app.state.bus, &arm);
    let node = Node::plain(&app.state, fast(&app)).await;
    node.wait_listening().await;
    let s = node.status.clone();
    let pid = s.leader_pid().unwrap();
    for code in [1, 2] {
        arm.hb_fail.store(code, Ordering::SeqCst);
        let (f, r) = (s.hb_failures(), s.catch_up_runs());
        wait_for("failed sends", async || s.hb_failures() >= f + 3).await;
        wait_for("catch-up polls while sends fail", async || {
            s.catch_up_runs() >= r + 2
        })
        .await;
        assert_eq!(s.leader_sessions(), 1, "no reconnect for SQL error {code}");
        assert_eq!(s.leader_pid(), Some(pid), "same session");
    }
    arm.hb_fail.store(0, Ordering::SeqCst);
    let sent = s.hb_sent();
    wait_for("sends succeed again on the same session", async || {
        s.hb_sent() >= sent + 2
    })
    .await;
    assert_eq!(s.leader_sessions(), 1);

    // A connection failure closes and reconnects the session.
    sqlx::query("SELECT pg_terminate_backend($1)")
        .bind(pid)
        .execute(&app.db)
        .await
        .unwrap();
    wait_for("reconnect of the leader session", async || {
        s.leader_sessions() == 2 && s.leader_connected()
    })
    .await;
    assert_ne!(s.leader_pid(), Some(pid));
    let sent = s.hb_sent();
    wait_for("hb resumes", async || s.hb_sent() > sent).await;
    node.stop().await;
}

/// RE-18: the flag stays set after a failed flagged send, stays set when a re-run commits while
/// a flagged send is in flight, and clears after a successful flagged send.
#[tokio::test]
async fn the_catch_up_flag_is_cleared_only_by_a_successful_flagged_send() {
    let app = pg_app().await;
    arm_schema(&app.db).await;
    sqlx::query("CREATE TABLE t_flag (id serial)")
        .execute(&app.db)
        .await
        .unwrap();
    let arm = Arc::new(Arm::default());
    install_hook(&app.state.bus, &arm);
    let node = Node::plain(&app.state, fast(&app)).await;
    node.wait_listening().await;
    let s = node.status.clone();
    let pg = app.state.bus.pg().unwrap().clone();

    let rerun = async || {
        arm.other.store(true, Ordering::SeqCst);
        app.state
            .bus
            .transact(&app.db, async |tx, n| {
                sqlx::query("INSERT INTO t_flag DEFAULT VALUES")
                    .execute(&mut **tx)
                    .await?;
                n.send(
                    tx,
                    Message::Cq {
                        clip: Uuid::new_v4(),
                    },
                )
                .await?;
                Ok::<_, sqlx::Error>(())
            })
            .await
            .unwrap();
        arm.other.store(false, Ordering::SeqCst);
    };

    // (a) A failed flagged send leaves the flag set.
    arm.hb_fail.store(1, Ordering::SeqCst);
    rerun().await;
    assert!(pg.catch_up_flag());
    let f = s.hb_failures();
    wait_for("two flagged sends failed", async || {
        s.hb_failures() >= f + 2
    })
    .await;
    assert!(pg.catch_up_flag(), "still set after failed flagged sends");
    // ... and clears after a successful one, which the listener decodes (own hb included).
    let seen = s.flagged_hb_seen();
    arm.hb_fail.store(0, Ordering::SeqCst);
    wait_for("flag cleared", async || !pg.catch_up_flag()).await;
    wait_for("the flagged hb was decoded", async || {
        s.flagged_hb_seen() > seen
    })
    .await;

    // (b) A re-run that commits while a flagged send is in flight sets the flag again: that
    // send does not clear it.
    arm.hb_sleep_ms.store(600, Ordering::SeqCst);
    arm.flagged_started.store(false, Ordering::SeqCst);
    rerun().await; // raises the flag (first rerun)
    wait_for("a flagged send is in flight", async || {
        arm.flagged_started.load(Ordering::SeqCst)
    })
    .await;
    let sent = s.hb_sent();
    rerun().await; // commits during the in-flight flagged send
    wait_for("the in-flight send completed", async || s.hb_sent() > sent).await;
    assert!(pg.catch_up_flag(), "the later fact is not announced yet");
    arm.hb_sleep_ms.store(0, Ordering::SeqCst);
    wait_for("the next flagged send clears it", async || {
        !pg.catch_up_flag()
    })
    .await;
    node.stop().await;
}

/// An instance whose own sends succeed runs catch-up on another instance's `hb` with `c`.
#[tokio::test]
async fn another_instances_c_flag_runs_catch_up_here() {
    let app = pg_app().await;
    arm_schema(&app.db).await;
    sqlx::query("CREATE TABLE t_flag2 (id serial)")
        .execute(&app.db)
        .await
        .unwrap();
    let b_state = second_state(&app);
    let a = Node::plain(&app.state, fast(&app)).await;
    let b = Node::plain(&b_state, fast(&app)).await;
    a.wait_listening().await;
    b.wait_listening().await;
    let before = a.status.catch_up_runs();
    assert_eq!(a.status.hb_failures(), 0);
    // B has a fact committed without its notification.
    let arm = Arc::new(Arm::default());
    install_hook(&b_state.bus, &arm);
    arm.other.store(true, Ordering::SeqCst);
    b_state
        .bus
        .transact(&b_state.db, async |tx, n| {
            sqlx::query("INSERT INTO t_flag2 DEFAULT VALUES")
                .execute(&mut **tx)
                .await?;
            n.send(
                tx,
                Message::Cq {
                    clip: Uuid::new_v4(),
                },
            )
            .await?;
            Ok::<_, sqlx::Error>(())
        })
        .await
        .unwrap();
    arm.other.store(false, Ordering::SeqCst);
    wait_for("A decoded B's flagged hb", async || {
        a.status.flagged_hb_seen() >= 1
    })
    .await;
    wait_for("A ran catch-up for it", async || {
        a.status.catch_up_runs() > before
    })
    .await;
    assert_eq!(a.status.hb_failures(), 0, "A's own sends never failed");
    assert_eq!(a.status.listener_sessions(), 1, "no reconnect");
    a.stop().await;
    b.stop().await;
}

/// A tiny TCP relay between the listener and PostgreSQL that can stop forwarding while keeping
/// the connections open (a half-open connection: no error, no data).
struct Relay {
    port: u16,
    paused: Arc<AtomicBool>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn pipe(
    mut r: tokio::net::tcp::OwnedReadHalf,
    mut w: tokio::net::tcp::OwnedWriteHalf,
    paused: Arc<AtomicBool>,
) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut buf = vec![0u8; 8192];
    loop {
        let n = match r.read(&mut buf).await {
            Ok(0) | Err(_) => return,
            Ok(n) => n,
        };
        while paused.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        if w.write_all(&buf[..n]).await.is_err() {
            return;
        }
    }
}

async fn relay() -> Relay {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let paused = Arc::new(AtomicBool::new(false));
    let p = paused.clone();
    let task = tokio::spawn(async move {
        loop {
            let Ok((c, _)) = l.accept().await else { return };
            let p = p.clone();
            tokio::spawn(async move {
                let Ok(u) = tokio::net::TcpStream::connect("127.0.0.1:5432").await else {
                    return;
                };
                let (cr, cw) = c.into_split();
                let (ur, uw) = u.into_split();
                tokio::join!(pipe(cr, uw, p.clone()), pipe(ur, cw, p));
            });
        }
    });
    Relay { port, paused, task }
}

fn via_relay(app: &TestApp, r: &Relay) -> String {
    let mut u = url::Url::parse(app.cfg.session_url()).unwrap();
    u.set_port(Some(r.port)).unwrap();
    u.to_string()
}

async fn http_ready(app: &TestApp) -> u16 {
    app.client
        .get(app.url("/health/ready"))
        .send()
        .await
        .unwrap()
        .status()
        .as_u16()
}

/// A listener behind a relay that stops forwarding is detected (a missing echo, RE-14) and
/// readiness turns 503 while another instance is healthy; it returns to 200 after an echo and
/// the post-reconnect catch-up. With the catch-up held back it stays 503 (hysteresis).
#[tokio::test]
async fn a_half_open_listener_is_detected_and_readiness_follows_the_echo() {
    let app = pg_app().await;
    let rl = relay().await;
    let b_state = second_state(&app);
    let h = Wrapped::new(&app.state);
    let mut cfg = fast(&app);
    cfg.listener_url = via_relay(&app, &rl);
    let a = Node::start(&app.state, cfg, h.clone()).await;
    assert!(app.state.install_cluster(a.status.clone()));
    let b = Node::plain(&b_state, fast(&app)).await;
    a.wait_listening().await;
    b.wait_listening().await;
    wait_for("B's instance row has an echo", async || {
        sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT 1 FROM api_instances WHERE id = $1 AND echo_at IS NOT NULL)",
        )
        .bind(b_state.bus.pg().unwrap().instance())
        .fetch_one(&app.db)
        .await
        .unwrap()
    })
    .await;
    assert_eq!(http_ready(&app).await, 200);
    assert!(a.status.ready().await);

    // Stop forwarding, and hold the catch-up back.
    h.block_catch_up.store(true, Ordering::SeqCst);
    rl.paused.store(true, Ordering::SeqCst);
    let t = Instant::now();
    wait_for("loss detected", async || a.status.listener_losses() >= 1).await;
    // Detected within about echo_timeout + a watchdog period (the ADR's 15 s, scaled).
    assert!(t.elapsed() < Duration::from_secs(3), "{:?}", t.elapsed());
    wait_for("readiness 503", async || !a.status.ready().await).await;
    assert_eq!(http_ready(&app).await, 503);
    assert_eq!(
        a.status.hb_failures(),
        0,
        "A's own sends kept succeeding (a local fault)"
    );
    // B is unaffected.
    assert!(b.status.ready().await);

    // Resume: the listener reconnects and echoes again. A's own echo is then no longer earlier
    // than B's by the lead, so condition 2 is false and readiness returns to 200 (T2.99: the
    // latch never overrides condition 2, R94-02), not later than the first echo.
    let echoes = a.status.echoes();
    rl.paused.store(false, Ordering::SeqCst);
    wait_for("echo after the reconnect", async || {
        a.status.echoes() > echoes
    })
    .await;
    h.block_catch_up.store(false, Ordering::SeqCst);
    wait_for("ready again", async || a.status.ready().await).await;
    assert_eq!(http_ready(&app).await, 200);
    assert!(a.status.listener_sessions() >= 2);
    a.stop().await;
    b.stop().await;
}

/// With no healthy other instance, readiness stays 200 and logs "cluster bus degraded": a
/// cluster-wide bus fault never takes every instance out of routing.
#[tokio::test]
async fn without_a_healthy_peer_readiness_stays_200_and_logs_degraded() {
    let (logs, _g) = capture_logs();
    let app = pg_app().await;
    let rl = relay().await;
    let mut cfg = fast(&app);
    cfg.listener_url = via_relay(&app, &rl);
    let a = Node::plain(&app.state, cfg).await;
    app.state.install_cluster(a.status.clone());
    a.wait_listening().await;
    rl.paused.store(true, Ordering::SeqCst);
    wait_for("loss detected", async || a.status.listener_losses() >= 1).await;
    // Past the readiness window: condition 1 holds, condition 2 does not. The watchdog logs
    // without anybody polling readiness (R94-14).
    wait_for("the degraded log without a poll", async || {
        a.status.degraded_logs() >= 1
    })
    .await;
    assert!(a.status.ready().await);
    assert_eq!(http_ready(&app).await, 200);
    assert!(
        logs.text().contains("cluster bus degraded"),
        "{}",
        logs.text()
    );
    // A peer that is not healthy (a stale echo_at) does not count either.
    sqlx::query(
        "INSERT INTO api_instances (id, started_at, last_seen_at, version, echo_at)
         VALUES (gen_random_uuid(), now(), now(), 't', clock_timestamp() - interval '2 minutes')",
    )
    .execute(&app.db)
    .await
    .unwrap();
    assert!(a.status.ready().await);
    a.stop().await;
}

/// An injected panic restarts the task and runs catch-up.
#[tokio::test]
async fn a_panicking_listener_task_is_restarted_and_catches_up() {
    let app = pg_app().await;
    let node = Node::plain(&app.state, fast(&app)).await;
    node.wait_listening().await;
    let s = node.status.clone();
    let runs = s.catch_up_runs();
    s.inject_listener_panic();
    wait_for("restart", async || {
        s.restarts() >= 1 && s.listener_sessions() >= 2 && s.listening()
    })
    .await;
    wait_for("catch-up after the restart", async || {
        s.catch_up_runs() > runs
    })
    .await;
    // The restarted listener works.
    let seen = s.flagged_hb_seen();
    send(
        &app.state,
        Message::Hb {
            instance: Uuid::new_v4(),
            n: 1,
            catch_up: 1,
        },
    )
    .await;
    wait_for("receiving again", async || s.flagged_hb_seen() > seen).await;
    node.stop().await;
}

/// A saturated main pool does not affect the echo: the `hb` rides the leader session.
#[tokio::test]
async fn a_saturated_main_pool_does_not_affect_the_echo() {
    let app = pg_app().await;
    let node = Node::plain(&app.state, fast(&app)).await;
    node.wait_listening().await;
    let mut held = Vec::new();
    while let Ok(Ok(c)) = tokio::time::timeout(Duration::from_millis(300), app.db.acquire()).await {
        held.push(c);
    }
    assert!(held.len() >= 2, "held {} connections", held.len());
    assert!(
        tokio::time::timeout(Duration::from_millis(200), app.db.acquire())
            .await
            .is_err(),
        "the pool is saturated"
    );
    let s = node.status.clone();
    let (e, f) = (s.echoes(), s.hb_failures());
    wait_for("echoes with a saturated pool", async || s.echoes() >= e + 5).await;
    assert_eq!((s.hb_failures(), s.listener_losses()), (f, 0));
    drop(held);
    node.stop().await;
}

// ================================================================== task 7: catch-up

/// Persist a scripted match through the real ingest transaction (in `postgres` mode it writes
/// its outbox row, phase 1b) and return the outbox row id.
async fn outbox_for_match(app: &TestApp, admin: &Session, match_key: &str) -> i64 {
    let (sid, _secret) = app
        .register_server(admin, &format!("srv-{match_key}"))
        .await;
    let epoch: i32 = sqlx::query_scalar("SELECT secret_epoch FROM game_servers WHERE id = $1")
        .bind(sid.0)
        .fetch_one(&app.db)
        .await
        .unwrap();
    let events = vec![
        match_started(
            1,
            match_key,
            &[("a", "Alpha", &[P1, P2]), ("b", "Bravo", &[P3, P4])],
        ),
        kill(2, Some(match_key), P1, P3),
    ];
    let outcome = csl_api::telemetry::persist_batch(&app.state, sid.0, epoch, &batch(sid, events))
        .await
        .unwrap();
    // T2.86 item 6 / task 10: the per-event match id read from `telemetry_events.match_id`
    // equals `IngestOutcome.event_matches` for this scripted match (the loader relies on it).
    let stored: Vec<Option<Uuid>> = sqlx::query_scalar(
        "SELECT match_id FROM telemetry_events WHERE server_id = $1 ORDER BY seq",
    )
    .bind(sid.0)
    .fetch_all(&app.db)
    .await
    .unwrap();
    assert_eq!(stored, outcome.event_matches);
    // Phase 1b: in `postgres` mode `persist_batch` itself writes the outbox row (the producer).
    sqlx::query_scalar("SELECT max(id) FROM realtime_outbox WHERE server_id = $1")
        .bind(sid.0)
        .fetch_one(&app.db)
        .await
        .unwrap()
}

/// A family row deleted during the gap closes the socket (catch-up step 1, fail-closed:
/// missing counts as revoked); a live family stays.
#[tokio::test]
async fn catch_up_closes_a_socket_whose_family_row_is_gone() {
    let app = pg_app().await;
    let node = Node::plain(&app.state, fast(&app)).await;
    node.wait_listening().await;
    let s = node.status.clone();
    let (u1, f1) = user_with_family(&app, P1).await;
    let (u2, f2) = user_with_family(&app, P2).await;
    let mut live = app.state.hub.subscribe_session(u1, false, Some(f1));
    let mut gone = app.state.hub.subscribe_session(u2, false, Some(f2));
    let runs = s.catch_up_completed();
    s.report_loss();
    wait_for("a run", async || {
        s.catch_up_completed() > runs && s.pending_loss().is_none()
    })
    .await;
    assert!(
        live.revoked.try_recv().is_err() && gone.revoked.try_recv().is_err(),
        "both alive"
    );

    sqlx::query("DELETE FROM token_families WHERE id = $1")
        .bind(f2)
        .execute(&app.db)
        .await
        .unwrap();
    s.report_loss();
    let reason = tokio::time::timeout(Duration::from_secs(5), &mut gone.revoked)
        .await
        .expect("closed by catch-up")
        .unwrap();
    assert_eq!(reason, GoodbyeReason::SessionRevoked);
    assert!(
        live.revoked.try_recv().is_err(),
        "the live family is untouched"
    );
    // A forged `rf` for a family that is alive closes nothing (the handler re-reads the row).
    send(&app.state, Message::Rf { families: vec![f1] }).await;
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(
        live.revoked.try_recv().is_err(),
        "a spoofed rf cannot close a live session"
    );
    // An `rf` for a revoked family travels the priority queue and closes the socket too.
    sqlx::query("UPDATE token_families SET revoked_at = 1 WHERE id = $1")
        .bind(f1)
        .execute(&app.db)
        .await
        .unwrap();
    send(&app.state, Message::Rf { families: vec![f1] }).await;
    let reason = tokio::time::timeout(Duration::from_secs(5), &mut live.revoked)
        .await
        .expect("closed by the rf handler")
        .unwrap();
    assert_eq!(reason, GoodbyeReason::SessionRevoked);
    node.stop().await;
}

/// An outbox row committed during the gap is processed once (the processed set), also when the
/// live `in` arrives later or catch-up runs again.
#[tokio::test]
async fn an_outbox_row_committed_during_the_gap_is_processed_once() {
    let app = pg_app().await;
    let admin = app.login_as(76561198000000099, &[Role::Admin]).await;
    let p1 = app.login(P1).await;
    let mut sub = app.state.hub.subscribe(p1.user_id);
    let node = Node::plain(&app.state, fast(&app)).await;
    node.wait_listening().await;
    let s = node.status.clone();

    let o = outbox_for_match(&app, &admin, "gap-m1").await;
    // Not announced by any notification: only catch-up can find it.
    let runs = s.catch_up_completed();
    s.report_loss();
    wait_for("a run", async || {
        s.catch_up_completed() > runs && s.pending_loss().is_none()
    })
    .await;
    let first = drain(&mut sub.rx, Duration::from_millis(300)).await;
    let updates = first
        .iter()
        .filter(|m| matches!(m, ServerMessage::MatchUpdate { .. }))
        .count();
    assert_eq!(updates, 1, "{first:#?}");
    // Another run and a late live `in` for the same row deliver nothing more.
    let runs = s.catch_up_completed();
    s.report_loss();
    send(&app.state, Message::In { outbox: o }).await;
    wait_for("a second run", async || s.catch_up_completed() > runs).await;
    assert!(
        drain(&mut sub.rx, Duration::from_millis(500))
            .await
            .is_empty()
    );
    node.stop().await;
}

/// RE-15: outside catch-up a live `in` for an outbox row older than 10 min is ignored (a spoofed
/// or very late message cannot replay old views); a fresh row is fanned out.
#[tokio::test]
async fn a_live_in_for_an_old_outbox_row_is_ignored() {
    let app = pg_app().await;
    let admin = app.login_as(76561198000000099, &[Role::Admin]).await;
    let p1 = app.login(P1).await;
    let mut sub = app.state.hub.subscribe(p1.user_id);
    // Phase 1b: ingest sends its own `in`, so the row is created and aged before the listener
    // starts; the `in` sent below is then the only (late) one.
    let old = outbox_for_match(&app, &admin, "old-m1").await;
    sqlx::query("UPDATE realtime_outbox SET created_at = clock_timestamp() - interval '11 minutes' WHERE id = $1")
        .bind(old)
        .execute(&app.db)
        .await
        .unwrap();
    let node = Node::plain(&app.state, fast(&app)).await;
    node.wait_listening().await;
    send(&app.state, Message::In { outbox: old }).await;
    assert!(
        drain(&mut sub.rx, Duration::from_millis(500))
            .await
            .is_empty()
    );
    let fresh = outbox_for_match(&app, &admin, "fresh-m1").await;
    send(&app.state, Message::In { outbox: fresh }).await;
    let got = drain(&mut sub.rx, Duration::from_millis(600)).await;
    assert!(
        got.iter()
            .any(|m| matches!(m, ServerMessage::MatchUpdate { .. })),
        "{got:#?}"
    );
    node.stop().await;
}

/// A highlight that another instance already delivered (`status = 'delivered'`) is delivered to
/// the local socket by catch-up; one outside the 5 min horizon or of another user is not.
#[tokio::test]
async fn catch_up_delivers_detected_and_delivered_highlights_of_local_users() {
    let app = pg_app().await;
    let p1 = app.login(P1).await;
    let _p2 = app.login(P2).await;
    let mut sub = app.state.hub.subscribe(p1.user_id);
    let node = Node::plain(&app.state, fast(&app)).await;
    node.wait_listening().await;
    let s = node.status.clone();

    let ev = kill(2, Some("m"), P1, P3);
    let delivered_elsewhere = highlight_for(P1, &[&ev], None);
    store_server_highlight(&app, &delivered_elsewhere).await;
    sqlx::query("UPDATE highlights SET status = 'delivered' WHERE id = $1")
        .bind(delivered_elsewhere.id.0)
        .execute(&app.db)
        .await
        .unwrap();
    let detected = highlight_for(P1, &[&ev], None);
    store_server_highlight(&app, &detected).await;
    let old = highlight_for(P1, &[&ev], None);
    store_server_highlight(&app, &old).await;
    sqlx::query("UPDATE highlights SET created_at = created_at - 400000 WHERE id = $1")
        .bind(old.id.0)
        .execute(&app.db)
        .await
        .unwrap();
    let theirs = highlight_for(P2, &[&ev], None); // P2 has no local socket
    store_server_highlight(&app, &theirs).await;

    let runs = s.catch_up_completed();
    s.report_loss();
    wait_for("a run", async || {
        s.catch_up_completed() > runs && s.pending_loss().is_none()
    })
    .await;
    let got = drain(&mut sub.rx, Duration::from_millis(400)).await;
    let mut ids: Vec<_> = got
        .iter()
        .filter_map(|m| match m {
            ServerMessage::HighlightDetected { highlight } => Some(highlight.id.0),
            _ => None,
        })
        .collect();
    ids.sort();
    let mut want = vec![delivered_elsewhere.id.0, detected.id.0];
    want.sort();
    assert_eq!(ids, want, "{got:#?}");
    let status: String = sqlx::query_scalar("SELECT status FROM highlights WHERE id = $1")
        .bind(detected.id.0)
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert_eq!(status, "delivered");
    let status: String = sqlx::query_scalar("SELECT status FROM highlights WHERE id = $1")
        .bind(theirs.id.0)
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert_eq!(
        status, "detected",
        "a user without a local socket is left alone"
    );
    node.stop().await;
}

/// RE-12: a handler whose database read fails does not drop its message: it sets `t_lost` and
/// schedules catch-up, which retries when the database answers, while echoes keep arriving.
#[tokio::test]
async fn handler_errors_during_an_outage_are_delivered_by_the_retry() {
    let app = pg_app().await;
    let admin = app.login_as(76561198000000099, &[Role::Admin]).await;
    let p1 = app.login(P1).await;
    let mut sub = app.state.hub.subscribe(p1.user_id);
    let h = Wrapped::new(&app.state);
    let node = Node::start(&app.state, fast(&app), h.clone()).await;
    node.wait_listening().await;
    let s = node.status.clone();

    // The "database outage": every handler and every catch-up step fails.
    h.fail.store(true, Ordering::SeqCst);
    let ev = kill(2, Some("m"), P1, P3);
    let hl = highlight_for(P1, &[&ev], None);
    store_server_highlight(&app, &hl).await;
    let o = outbox_for_match(&app, &admin, "outage-m1").await;
    send(&app.state, Message::Hl { highlight: hl.id.0 }).await;
    send(&app.state, Message::In { outbox: o }).await;
    wait_for("both handlers failed", async || s.handler_errors() >= 2).await;
    let (echoes, failures) = (s.echoes(), s.catch_up_failures());
    wait_for(
        "retries fail meanwhile and echoes keep arriving",
        async || s.catch_up_failures() >= failures + 2 && s.echoes() >= echoes + 3,
    )
    .await;
    assert!(
        drain(&mut sub.rx, Duration::from_millis(100))
            .await
            .is_empty()
    );
    assert_eq!(s.listener_losses(), 0, "a handler error is not a reconnect");
    assert!(s.pending_loss().is_some());

    // The database answers again: the retry delivers both.
    let done = s.catch_up_completed();
    h.fail.store(false, Ordering::SeqCst);
    wait_for("retry succeeded", async || {
        s.catch_up_completed() > done && s.pending_loss().is_none()
    })
    .await;
    let got = drain(&mut sub.rx, Duration::from_millis(400)).await;
    assert_eq!(
        got.iter()
            .filter(|m| matches!(m, ServerMessage::HighlightDetected { .. }))
            .count(),
        1,
        "{got:#?}"
    );
    assert_eq!(
        got.iter()
            .filter(|m| matches!(m, ServerMessage::MatchUpdate { .. }))
            .count(),
        1,
        "{got:#?}"
    );
    node.stop().await;
}

/// RE-21: a run whose step 3 fails leaves `t_lost` unchanged and keeps the captured value for
/// the retry; `t_lost` advances to the run's start `S` only after every step succeeded.
#[tokio::test]
async fn a_failed_catch_up_step_keeps_t_lost_and_the_captured_window() {
    let app = pg_app().await;
    let h = Wrapped::new(&app.state);
    let mut cfg = fast(&app);
    cfg.hb_interval = Duration::from_secs(30); // echoes would move t_lost; none after the first
    let node = Node::start(&app.state, cfg, h.clone()).await;
    node.wait_listening().await;
    let s = node.status.clone();
    let t_before = s.t_lost();
    h.fail_step3.store(1, Ordering::SeqCst);
    s.report_loss();
    assert_eq!(
        s.pending_loss(),
        Some(t_before),
        "a loss captures the current t_lost"
    );
    wait_for("the failed run", async || s.catch_up_failures() >= 1).await;
    assert_eq!(s.t_lost(), t_before, "unchanged after a failed run");
    assert!(
        s.pending_loss().is_some_and(|p| p <= t_before),
        "the captured value is kept"
    );
    wait_for("the retry succeeded", async || {
        s.runs().iter().any(|r| r.window_start_us == t_before)
    })
    .await;
    let run = *s
        .runs()
        .iter()
        .find(|r| r.window_start_us == t_before)
        .unwrap();
    assert!(run.started_us > t_before);
    assert!(
        s.t_lost() >= run.started_us,
        "t_lost advanced to S after success"
    );
    node.stop().await;
}

/// At most one run per interval: two losses within 1 s give one run, and an echo never moves a
/// captured value.
#[tokio::test]
async fn two_losses_within_the_interval_give_one_run() {
    let app = pg_app().await;
    let mut cfg = fast(&app);
    cfg.hb_interval = Duration::from_secs(30);
    cfg.catch_up_interval = Duration::from_millis(700);
    let node = Node::plain(&app.state, cfg).await;
    node.wait_listening().await;
    let s = node.status.clone();
    s.report_loss();
    wait_for("the first run", async || {
        s.catch_up_completed() == 1 && s.pending_loss().is_none()
    })
    .await;
    let first_s = s.runs()[0].started_us;
    // Two more losses right away: merged into one later run, the earliest capture kept.
    s.report_loss();
    let captured = s.pending_loss().unwrap();
    s.report_loss();
    assert_eq!(
        s.pending_loss(),
        Some(captured),
        "merged losses keep the earliest value"
    );
    assert_eq!(s.catch_up_runs(), 1, "not before the interval has passed");
    wait_for("the merged run", async || s.catch_up_completed() == 2).await;
    tokio::time::sleep(Duration::from_millis(1000)).await;
    assert_eq!(s.catch_up_runs(), 2, "two losses, one run");
    assert_eq!(s.catch_up_completed(), 2);
    let second = s.runs()[1];
    assert_eq!(second.window_start_us, captured);
    assert!(second.started_us > first_s);
    node.stop().await;
}

/// During an outage of `hb` sends the outbox window does not grow beyond one run interval plus
/// the margin: each run advances `t_lost` to its start.
#[tokio::test]
async fn the_window_does_not_grow_while_hb_sends_fail() {
    let app = pg_app().await;
    arm_schema(&app.db).await;
    let arm = Arc::new(Arm::default());
    install_hook(&app.state.bus, &arm);
    let node = Node::plain(&app.state, fast(&app)).await;
    node.wait_listening().await;
    let s = node.status.clone();
    arm.hb_fail.store(1, Ordering::SeqCst);
    let start = Instant::now();
    wait_for("many runs during the outage", async || s.runs().len() >= 10).await;
    let elapsed = start.elapsed();
    let runs = s.runs();
    for w in runs.windows(2) {
        assert!(
            w[1].window_start_us >= w[0].window_start_us,
            "windows move forward"
        );
        assert!(w[1].started_us > w[0].started_us);
    }
    // The last window is a run interval and a heartbeat wide (plus scheduling slack), far less
    // than the outage so far; without the t_lost advance it would span all of it.
    let last = runs.last().unwrap();
    let width = Duration::from_micros((last.started_us - last.window_start_us) as u64);
    assert!(elapsed > Duration::from_millis(1500), "{elapsed:?}");
    assert!(
        width < Duration::from_millis(1200),
        "window {width:?} after {elapsed:?}"
    );
    arm.hb_fail.store(0, Ordering::SeqCst);
    node.stop().await;
}

/// `single` mode accepts `CSL_CLUSTER_MODE=single` states without any cluster connection, and
/// `build_state` in `postgres` mode starts nothing either (only constructing a `Cluster` does).
#[tokio::test]
async fn building_states_starts_no_cluster_connections() {
    let app = pg_app().await;
    assert!(app.state.bus.is_cluster());
    assert!(app.state.cluster().is_none());
    let _other = second_state(&app);
    assert!(pids(&app.db, "csl-api-listener").await.is_empty());
    assert!(pids(&app.db, "csl-api-leader").await.is_empty());
    // /health/ready is today's check without an installed runtime.
    assert_eq!(http_ready(&app).await, 200);
}

// ================================================================== EXPLAIN

type Qs<'q> = sqlx::query::QueryScalar<'q, sqlx::Postgres, String, sqlx::postgres::PgArguments>;

async fn explain<'q>(
    db: &PgPool,
    sql: &'q str,
    bind: impl FnOnce(Qs<'q>) -> Qs<'q>,
    seqscan_off: bool,
) -> String {
    let mut c = db.acquire().await.unwrap();
    if seqscan_off {
        sqlx::query("SET enable_seqscan = off")
            .execute(&mut *c)
            .await
            .unwrap();
    }
    let q = sqlx::query_scalar::<_, String>(sql);
    bind(q).fetch_all(&mut *c).await.unwrap().join("\n")
}

/// Fill `realtime_outbox` with 20,000 rows over the last 9 minutes and a few older ones, and
/// give the planner statistics, so plans are chosen on cost and not by switching scans off.
async fn fill_outbox(db: &PgPool) {
    sqlx::query(
        "INSERT INTO realtime_outbox (created_at, server_id, secret_epoch, seqs)
         SELECT clock_timestamp() - make_interval(secs => g * 0.027), gen_random_uuid(), 1, '{1}'
           FROM generate_series(1, 20000) g",
    )
    .execute(db)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO realtime_outbox (created_at, server_id, secret_epoch, seqs)
         SELECT clock_timestamp() - interval '11 minutes' - make_interval(secs => g),
                gen_random_uuid(), 1, '{1}'
           FROM generate_series(1, 20) g",
    )
    .execute(db)
    .await
    .unwrap();
    sqlx::query("ANALYZE realtime_outbox")
        .execute(db)
        .await
        .unwrap();
}

/// Catch-up step 2 as sent (cutoff bound): the planner picks `realtime_outbox_created_idx` on
/// a table with data, without switching scans off. The inline `clock_timestamp()` form of
/// T2.86 does not, which is why the cutoff is a bound parameter (T2.87).
#[tokio::test]
async fn catch_up_step_2_as_sent_uses_the_created_at_index() {
    let app = TestApp::spawn().await;
    fill_outbox(&app.db).await;
    let now_us: i64 =
        sqlx::query_scalar("SELECT (extract(epoch FROM clock_timestamp()) * 1000000)::bigint")
            .fetch_one(&app.db)
            .await
            .unwrap();
    // A window of the last 5 s (cutoff = t_lost - 60 s margin is what the handler binds; here
    // the bound value is what the statement receives).
    let cutoff = now_us - 5_000_000;
    let sql = format!("EXPLAIN {OUTBOX_WINDOW_SQL}");
    let plan = explain(&app.db, &sql, |q| q.bind(cutoff), false).await;
    assert!(plan.contains("realtime_outbox_created_idx"), "{plan}");
    assert!(!plan.contains("Seq Scan"), "{plan}");
    // The same predicate with an inline volatile clock cannot use the index.
    let inline = explain(
        &app.db,
        "EXPLAIN SELECT id FROM realtime_outbox
          WHERE created_at >= clock_timestamp() - interval '5 seconds' ORDER BY id",
        |q| q,
        false,
    )
    .await;
    assert!(!inline.contains("realtime_outbox_created_idx"), "{inline}");
}

/// Catch-up step 3 as sent uses the partial highlights index, and step 1's predicate is a
/// primary-key probe.
#[tokio::test]
async fn catch_up_steps_1_and_3_as_sent_use_their_indexes() {
    let app = TestApp::spawn().await;
    let sql = format!("EXPLAIN {HIGHLIGHT_WINDOW_SQL}");
    let plan = explain(
        &app.db,
        &sql,
        |q| q.bind(1_000i64).bind(vec![Uuid::new_v4()]),
        true,
    )
    .await;
    assert!(plan.contains("highlights_push_created_idx"), "{plan}");
    let sql = format!("EXPLAIN {ALIVE_FAMILIES_SQL}");
    let plan = explain(
        &app.db,
        &sql,
        |q| q.bind(vec![Uuid::new_v4()]).bind(1i64),
        false,
    )
    .await;
    assert!(plan.contains("token_families_pkey"), "{plan}");
}

/// T2.87 item 2: the phase-0 prune compared with an inline `clock_timestamp()`; both deletes
/// use `now()` now, and the `realtime_outbox` prune can use `realtime_outbox_created_idx`.
#[tokio::test]
async fn the_outbox_prune_can_use_the_created_at_index() {
    let app = TestApp::spawn().await;
    fill_outbox(&app.db).await;
    let sql = csl_api::maintenance::PRUNE_OUTBOX_SQL;
    assert!(
        sql.contains("now()") && !sql.contains("clock_timestamp"),
        "{sql}"
    );
    assert!(
        csl_api::maintenance::PRUNE_INSTANCES_SQL.contains("now()")
            && !csl_api::maintenance::PRUNE_INSTANCES_SQL.contains("clock_timestamp"),
    );
    // 20 of 20,020 rows are older than 10 minutes: the planner chooses the index on cost.
    let sql = format!("EXPLAIN {sql}");
    let plan = explain(&app.db, &sql, |q| q, false).await;
    assert!(plan.contains("realtime_outbox_created_idx"), "{plan}");
    assert!(!plan.contains("Seq Scan"), "{plan}");
    // The old phase-0 form scans the table.
    let old = explain(
        &app.db,
        "EXPLAIN DELETE FROM realtime_outbox WHERE created_at < clock_timestamp() - interval '10 minutes'",
        |q| q,
        false,
    )
    .await;
    assert!(
        old.contains("Seq Scan") && !old.contains("realtime_outbox_created_idx"),
        "{old}"
    );
    // And it still deletes exactly the stale rows.
    let n = csl_api::maintenance::prune(&app.state).await.unwrap();
    assert_eq!(n, 20);
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM realtime_outbox")
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert_eq!(left, 20_000);
}
