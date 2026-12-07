//! ADR-0018 phase 2a (T2.100, F-82): election and fencing on the leader session (tasks 11 to 13)
//! and readiness and the outage `Goodbye` as amended by T2.99 (task 20).
//!
//! As in phases 1a and 1b everything is exercised by constructing the components: `postgres`
//! mode still refuses to start in `serve`. Timings are injected through [`ClusterConfig`]
//! (milliseconds instead of seconds); the lease check's clock is moved with the debug-only
//! `test_advance_clock`; `54000` / `55P03` come from a test-only deferred trigger created in the
//! test database (never in a migration) and armed through the bus's debug-only test hook. Each
//! test has its own fresh database, so advisory locks never collide between tests.

// These tests drive the debug-only test hooks (`cfg(debug_assertions)`); a release build of
// the test targets compiles them out (R105-01).
#![cfg(debug_assertions)]
mod common;

use common::*;
use csl_api::cluster::bus::CHANNEL;
use csl_api::cluster::handlers::{Handlers, StateHandlers};
use csl_api::cluster::leader::{self, HighlightRow, LeaderError, Role, Roles, SnapshotRow};
use csl_api::cluster::{
    Bus, Cluster, ClusterConfig, ClusterStatus, Guard, GuardConfig, LOCK_ENGINE, LOCK_MAINTENANCE,
    Message, SINGLE_CONFLICT_MESSAGE,
};
use csl_api::config::ClusterMode;
use csl_api::state::AppState;
use csl_contracts::realtime::GoodbyeReason;
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgListener};
use sqlx::{ConnectOptions, Connection, PgConnection, PgPool};
use std::str::FromStr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};
use uuid::Uuid;

const P1: u64 = 76561198000000001;
const PG_ADMIN: &str = "postgres://postgres:postgres@127.0.0.1:5432";

// ------------------------------------------------------------------ harness

async fn wait_for(what: &str, mut cond: impl AsyncFnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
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
    c.goodbye_after_unready = Duration::from_millis(800);
    c.outage_check = Duration::from_millis(50);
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
    ] {
        sqlx::query(sql).execute(db).await.unwrap();
    }
}

const FAIL_54000: &str = "INSERT INTO test_notify_arm VALUES (1)";
const FAIL_55P03: &str = "INSERT INTO test_arm_55p03 VALUES (1)";

/// What the bus's test hook does to which messages.
#[derive(Default)]
struct Arm {
    /// `hl` messages carry a `54000` at commit.
    hl: AtomicBool,
    /// `hb` transactions fail at commit: 0 none, 1 = `54000`, 2 = `55P03`.
    hb_fail: AtomicU32,
    /// Each `hb` transaction sleeps this long before its notify.
    hb_sleep_ms: AtomicU64,
}

fn install_hook(bus: &Bus, arm: &Arc<Arm>) {
    let arm = arm.clone();
    bus.pg()
        .unwrap()
        .set_test_hook(Some(Arc::new(move |m: &Message| match m {
            Message::Hb { n: 0, .. } => None,
            Message::Hb { .. } => {
                match arm.hb_fail.load(Ordering::SeqCst) {
                    1 => return Some(FAIL_54000.to_owned()),
                    2 => return Some(FAIL_55P03.to_owned()),
                    _ => {}
                }
                let ms = arm.hb_sleep_ms.load(Ordering::SeqCst);
                (ms > 0).then(|| format!("SELECT pg_sleep({})", ms as f64 / 1000.0))
            }
            Message::Hl { .. } => arm.hl.load(Ordering::SeqCst).then(|| FAIL_54000.to_owned()),
            _ => None,
        })));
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

/// A plain session of the test database that is not the leader (and so holds no role).
async fn raw_conn(app: &TestApp, application_name: &str) -> PgConnection {
    PgConnectOptions::from_str(app.cfg.session_url())
        .unwrap()
        .application_name(application_name)
        .connect()
        .await
        .unwrap()
}

async fn backend_pid(c: &mut PgConnection) -> i32 {
    sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(c)
        .await
        .unwrap()
}

/// `(role objid, pid)` of the role locks held in this database.
async fn role_locks(db: &PgPool) -> Vec<(i64, i32)> {
    sqlx::query_as(
        "SELECT objid::bigint, pid FROM pg_locks
          WHERE locktype = 'advisory' AND granted
            AND database = (SELECT oid FROM pg_database WHERE datname = current_database())
            AND classid = x'43534C4C'::bigint::oid ORDER BY objid, pid",
    )
    .fetch_all(db)
    .await
    .unwrap()
}

async fn count(db: &PgPool, sql: &str) -> i64 {
    sqlx::query_scalar(sql).fetch_one(db).await.unwrap()
}

fn snap(server: Uuid, v: i64, taken: i64) -> SnapshotRow {
    SnapshotRow {
        server_id: server,
        snapshot: json!({ "v": v }),
        taken_at: taken,
    }
}

fn hl_row(id: Uuid) -> HighlightRow {
    HighlightRow {
        id,
        user_id: None,
        player_steam_id: 76561198000000001,
        match_id: None,
        round: Some(2),
        score: 71.5,
        kinds: vec!["kill".to_owned()],
        title: "Test highlight".to_owned(),
        window_start: 1_000,
        window_end: 9_000,
        peak_ms: 5_000,
        event_ids: vec![Uuid::new_v4()],
        body: json!({ "id": id }),
        created_at: 1_700_000_000_000,
        server_id: Uuid::new_v4(),
    }
}

// ================================================================== task 11: election

/// Two electors over one database: exactly one leader per role, the lock is held by that
/// instance's leader session, and `api_instances` carries the pid (squatter check).
#[tokio::test]
async fn two_electors_give_one_leader_per_role() {
    let app = pg_app().await;
    let b_state = second_state(&app);
    let a = Node::plain(&app.state, fast(&app)).await;
    let b = Node::plain(&b_state, fast(&app)).await;
    wait_for("both roles are held somewhere", async || {
        Role::ALL
            .iter()
            .all(|r| a.status.holds(*r) || b.status.holds(*r))
    })
    .await;
    // Let several election rounds pass: nothing moves, nothing is doubled.
    tokio::time::sleep(Duration::from_millis(600)).await;
    for role in Role::ALL {
        let n = u8::from(a.status.holds(role)) + u8::from(b.status.holds(role));
        assert_eq!(n, 1, "exactly one leader of {}", role.name());
    }
    let locks = role_locks(&app.db).await;
    assert_eq!(locks.len(), 2, "two role locks: {locks:?}");
    for role in Role::ALL {
        let holder = if a.status.holds(role) { &a } else { &b };
        let objid = role.key() & 0xFFFF_FFFF;
        assert!(
            locks.contains(&(objid, holder.status.leader_pid().unwrap())),
            "{} is held by its leader session: {locks:?}",
            role.name()
        );
    }
    // The pid of the leader session is in the instance row, written at once (not after 15 s).
    for n in [&a, &b] {
        let pid = n.status.leader_pid().unwrap();
        wait_for("the instance row carries the leader pid", async || {
            sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS (SELECT 1 FROM api_instances WHERE id = $1 AND leader_pid = $2)",
            )
            .bind(n.status.bus().instance())
            .bind(pid)
            .fetch_one(&app.db)
            .await
            .unwrap()
        })
        .await;
    }
    // A leader session that holds nothing never tried to take a lock twice.
    for n in [&a, &b] {
        assert_eq!(n.status.leader_sessions(), 1, "never reconnected");
        assert_eq!(n.status.demotions(), 0);
    }
    a.stop().await;
    b.stop().await;
}

/// R94-07: in `postgres` mode `serve` does not start the guard, so an instance holds its pool,
/// the listener and the leader session and nothing else; in `single` mode it does.
#[tokio::test]
async fn postgres_mode_starts_no_guard_and_holds_pool_plus_two_connections() {
    let app = pg_app().await;
    assert!(
        csl_api::cluster::start_guard(&app.cfg).is_none(),
        "postgres mode: no guard"
    );
    let a = Node::plain(&app.state, fast(&app)).await;
    a.wait_listening().await;
    wait_for("both roles", async || {
        a.status.roles()
            == Roles {
                engine: true,
                maintenance: true,
            }
    })
    .await;
    // Give the 60 s checks their first run (they run at startup on the leader session).
    wait_for("the CSLSINGL check ran on the leader session", async || {
        a.status.single_checks() >= 1
    })
    .await;
    let apps: Vec<String> = sqlx::query_scalar(
        "SELECT application_name FROM pg_stat_activity
          WHERE datname = current_database() AND pid <> pg_backend_pid()
            AND backend_type = 'client backend'",
    )
    .fetch_all(&app.db)
    .await
    .unwrap();
    assert!(
        apps.iter().all(|n| !n.starts_with("csl-api-guard")),
        "no guard connection: {apps:?}"
    );
    let dedicated: Vec<&String> = apps.iter().filter(|n| n.starts_with("csl-api-")).collect();
    assert_eq!(dedicated.len(), 2, "listener and leader session: {apps:?}");
    assert_eq!(
        dedicated
            .iter()
            .filter(|n| n.starts_with("csl-api-listener"))
            .count(),
        1
    );
    assert_eq!(
        dedicated
            .iter()
            .filter(|n| n.starts_with("csl-api-leader"))
            .count(),
        1
    );
    a.stop().await;

    // `single` mode keeps the guard (one dedicated connection).
    let single = TestApp::spawn().await;
    let g = csl_api::cluster::start_guard(&single.cfg).expect("single mode starts the guard");
    wait_for("the guard connects", async || g.status().connected()).await;
    g.shutdown(Duration::from_secs(5)).await;
}

/// Killing the leader's session moves the role to the other instance within 40 s (here within
/// a few seconds of scaled time), and the old holder demoted before it reconnected.
#[tokio::test]
async fn killing_the_leaders_session_moves_the_role_within_40_s() {
    let app = pg_app().await;
    let b_state = second_state(&app);
    let a = Node::plain(&app.state, fast(&app)).await;
    let b = Node::plain(&b_state, fast(&app)).await;
    wait_for("both roles are held somewhere", async || {
        Role::ALL
            .iter()
            .all(|r| a.status.holds(*r) || b.status.holds(*r))
    })
    .await;
    let (old, new) = if a.status.holds(Role::Engine) {
        (&a, &b)
    } else {
        (&b, &a)
    };
    let pid = old.status.leader_pid().unwrap();
    let mut roles = old.status.subscribe_roles();
    let t = Instant::now();
    sqlx::query("SELECT pg_terminate_backend($1)")
        .bind(pid)
        .execute(&app.db)
        .await
        .unwrap();
    wait_for("the other instance holds the engine role", async || {
        new.status.holds(Role::Engine)
    })
    .await;
    let took = t.elapsed();
    assert!(took < Duration::from_secs(40), "{took:?}");
    // The old leader demoted (its watch went empty) and competes again on a new session.
    roles.wait_for(|r| !r.engine).await.unwrap();
    assert!(old.status.demotions() >= 1);
    wait_for("the old leader opens a new session", async || {
        old.status.leader_sessions() >= 2 && old.status.leader_connected()
    })
    .await;
    assert!(
        !old.status.holds(Role::Engine),
        "the engine role stays where it moved to"
    );
    let new_holds: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_locks WHERE locktype = 'advisory' AND granted AND pid = $1",
    )
    .bind(new.status.leader_pid().unwrap())
    .fetch_one(&app.db)
    .await
    .unwrap();
    assert!(new_holds >= 1, "the new leader's session holds the lock");
    a.stop().await;
    b.stop().await;
}

/// Session locks are re-entrant: a lock taken twice survives one `pg_advisory_unlock` and is
/// released by `pg_advisory_unlock_all()`. That is why the elector never retries a lock call on
/// a session, and releases roles only by closing or `pg_advisory_unlock_all()`. A graceful
/// shutdown of the leader releases its roles so the next leader takes over within one poll.
#[tokio::test]
async fn locks_are_released_by_unlock_all_and_a_graceful_stop_hands_the_roles_over() {
    let app = pg_app().await;
    let mut c = raw_conn(&app, "reentrant").await;
    for _ in 0..2 {
        let got: bool = sqlx::query_scalar("SELECT pg_try_advisory_lock($1)")
            .bind(LOCK_ENGINE)
            .fetch_one(&mut c)
            .await
            .unwrap();
        assert!(got, "the same session may take the lock again");
    }
    sqlx::query("SELECT pg_advisory_unlock($1)")
        .bind(LOCK_ENGINE)
        .execute(&mut c)
        .await
        .unwrap();
    assert_eq!(role_locks(&app.db).await.len(), 1, "still held once");
    sqlx::query("SELECT pg_advisory_unlock_all()")
        .execute(&mut c)
        .await
        .unwrap();
    assert!(role_locks(&app.db).await.is_empty());
    c.close().await.unwrap();

    // Graceful hand-over.
    let b_state = second_state(&app);
    let a = Node::plain(&app.state, fast(&app)).await;
    wait_for("A holds both", async || {
        a.status.roles().engine && a.status.roles().maintenance
    })
    .await;
    let b = Node::plain(&b_state, fast(&app)).await;
    b.wait_listening().await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!b.status.roles().any(), "B waits");
    a.stop().await;
    wait_for("B takes both roles over", async || {
        b.status.roles().engine && b.status.roles().maintenance
    })
    .await;
    b.stop().await;
}

/// A `SHOW` mismatch of the TCP options logs `warn`, on the leader session and on the `single`
/// guard; with the options applied (a direct TCP connection) neither warns.
#[tokio::test]
async fn a_tcp_option_mismatch_logs_warn_on_the_leader_session_and_the_guard() {
    let (logs, _g) = capture_logs();
    let app = pg_app().await;
    let a = Node::plain(&app.state, fast(&app)).await;
    a.wait_listening().await;
    assert_eq!(
        a.status.tcp_warnings(),
        0,
        "all four options applied to the leader session"
    );
    a.stop().await;
    let mut cfg = fast(&app);
    cfg.leader_after_connect_sql = Some("SET tcp_keepalives_idle = 0".to_owned());
    let a = Node::plain(&app.state, cfg).await;
    a.wait_listening().await;
    wait_for("the warning is counted", async || {
        a.status.tcp_warnings() >= 1
    })
    .await;
    assert!(
        logs.text().contains("tcp_keepalives_idle") && logs.text().contains("not applied"),
        "{}",
        logs.text()
    );
    a.stop().await;

    // The `single` guard sets the four options (T2.87 item 7) and checks them with SHOW.
    let gcfg = |sql: Option<&str>| GuardConfig {
        mode: ClusterMode::Single,
        url: app.cfg.session_url().to_owned(),
        interval: Duration::from_millis(100),
        after_connect_sql: sql.map(str::to_owned),
    };
    let g = Guard::spawn(gcfg(None));
    let st = g.status();
    wait_for("the guard holds its locks", async || {
        st.holds_single() && st.holds_engine() && st.holds_maintenance()
    })
    .await;
    assert_eq!(st.tcp_warnings(), 0, "the guard's options are applied");
    g.shutdown(Duration::from_secs(5)).await;
    logs.0.lock().unwrap().clear();
    let g = Guard::spawn(gcfg(Some("SET tcp_user_timeout = 0")));
    let st = g.status();
    wait_for("the guard warns", async || st.tcp_warnings() >= 1).await;
    assert!(logs.text().contains("tcp_user_timeout"), "{}", logs.text());
    g.shutdown(Duration::from_secs(5)).await;
}

/// Two `postgres` instances checking `CSLSINGL` at the same moment, over and over, never log the
/// guard error (RE-13: the check never takes the lock).
#[tokio::test]
async fn two_postgres_instances_checking_cslsingl_together_never_log_the_guard_error() {
    let (logs, _g) = capture_logs();
    let app = pg_app().await;
    let b_state = second_state(&app);
    let tune = |mut c: ClusterConfig| {
        c.single_check_interval = Duration::from_millis(15);
        c
    };
    let a = Node::plain(&app.state, tune(fast(&app))).await;
    let b = Node::plain(&b_state, tune(fast(&app))).await;
    wait_for("many checks on both", async || {
        a.status.single_checks() >= 60 && b.status.single_checks() >= 60
    })
    .await;
    assert_eq!(a.status.single_conflict_logs(), 0);
    assert_eq!(b.status.single_conflict_logs(), 0);
    assert!(!logs.text().contains(SINGLE_CONFLICT_MESSAGE));
    a.stop().await;
    b.stop().await;
}

/// A live `single` instance (its guard) is reported by the leader-session check, and since the
/// guard holds the role locks the `postgres` instance gets neither role (mixed mode). When the
/// guard goes, the instance takes the roles and the conflict clears.
#[tokio::test]
async fn a_single_instance_is_reported_and_keeps_the_roles_to_itself() {
    let (logs, _g) = capture_logs();
    let app = pg_app().await;
    let g = Guard::spawn(GuardConfig {
        mode: ClusterMode::Single,
        url: app.cfg.session_url().to_owned(),
        interval: Duration::from_millis(100),
        after_connect_sql: None,
    });
    let st = g.status();
    wait_for("the guard holds everything", async || {
        st.holds_single() && st.holds_engine() && st.holds_maintenance()
    })
    .await;
    let mut cfg = fast(&app);
    cfg.single_check_interval = Duration::from_millis(50);
    let a = Node::plain(&app.state, cfg).await;
    wait_for("the conflict is logged", async || {
        a.status.single_conflict_logs() >= 1
    })
    .await;
    assert!(a.status.single_conflict());
    assert!(logs.text().contains(SINGLE_CONFLICT_MESSAGE));
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(
        !a.status.roles().any(),
        "the single instance holds the roles"
    );
    g.shutdown(Duration::from_secs(5)).await;
    wait_for("A takes both roles", async || {
        a.status.roles().engine && a.status.roles().maintenance
    })
    .await;
    wait_for("the conflict clears", async || !a.status.single_conflict()).await;
    a.stop().await;
}

// ================================================================== task 12: lease and squatters

/// With the lease heartbeat stalled for 9 s (injected clock) the next leader action demotes
/// instead of running; 7 s is still fine. The instance then opens a new session and competes
/// again.
#[tokio::test]
async fn a_stalled_lease_heartbeat_demotes_instead_of_acting() {
    let app = pg_app().await;
    let mut cfg = fast(&app);
    // One lease statement at the start of the session, then none for the test's duration.
    cfg.hb_interval = Duration::from_secs(3600);
    let a = Node::plain(&app.state, cfg).await;
    wait_for("A holds the engine role", async || {
        a.status.holds(Role::Engine)
    })
    .await;
    let s = a.status.clone();
    s.fenced_stats(json!({ "n": 1 })).await.unwrap();
    s.test_advance_clock(Duration::from_secs(7));
    s.fenced_stats(json!({ "n": 2 }))
        .await
        .expect("7 s old: the lease is still fresh");
    s.check_lease(Role::Engine).expect("the lease check agrees");
    s.test_advance_clock(Duration::from_secs(2));
    // 9 s now.
    assert_eq!(s.check_lease(Role::Engine), Err(LeaderError::LeaseExpired));
    assert!(!s.holds(Role::Engine), "the check itself demotes");
    // A write handed to the session while the clock is stale never runs.
    let n_before: serde_json::Value =
        sqlx::query_scalar("SELECT stats FROM engine_stats_snapshots WHERE id = 1")
            .fetch_one(&app.db)
            .await
            .unwrap();
    assert_eq!(n_before, json!({ "n": 2 }));
    // The loop closes the session and competes again on a new one (its first lease statement
    // renews the lease on the skewed clock).
    wait_for("a new leader session holds the role again", async || {
        s.leader_sessions() >= 2 && s.holds(Role::Engine)
    })
    .await;
    s.fenced_stats(json!({ "n": 3 })).await.unwrap();

    // The same through the executor of the fenced writes: a stale lease demotes instead of
    // writing.
    let demotions = s.demotions();
    s.test_advance_clock(Duration::from_secs(9));
    let r = s.fenced_stats(json!({ "n": 4 })).await;
    assert_eq!(r, Err(LeaderError::LeaseExpired));
    assert!(s.demotions() > demotions);
    let v: serde_json::Value =
        sqlx::query_scalar("SELECT stats FROM engine_stats_snapshots WHERE id = 1")
            .fetch_one(&app.db)
            .await
            .unwrap();
    assert_eq!(v, json!({ "n": 3 }), "the stale leader wrote nothing");
    a.stop().await;
}

/// A foreign session holding a role lock is logged at `error` with its `usename`; a lock of the
/// same key held on another database of the same server is not (T2.87); another instance's
/// leader session is never a squatter.
#[tokio::test]
async fn a_foreign_session_holding_a_role_lock_is_logged_and_one_on_another_database_is_not() {
    let (logs, _g) = capture_logs();
    let app = pg_app().await;
    let mut foreign = raw_conn(&app, "squatter-app").await;
    sqlx::query("SELECT pg_advisory_lock($1)")
        .bind(LOCK_MAINTENANCE)
        .execute(&mut foreign)
        .await
        .unwrap();
    let foreign_pid = backend_pid(&mut foreign).await;
    let user: String = sqlx::query_scalar("SELECT current_user")
        .fetch_one(&mut foreign)
        .await
        .unwrap();
    // A lock on another database of the same server: not ours.
    let other_db = format!("csl_a08_other_{}", Uuid::new_v4().simple());
    let admin = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .connect(&format!("{PG_ADMIN}/postgres"))
        .await
        .unwrap();
    sqlx::query(&format!("CREATE DATABASE {other_db}"))
        .execute(&admin)
        .await
        .unwrap();
    let mut elsewhere = PgConnectOptions::from_str(&format!("{PG_ADMIN}/{other_db}"))
        .unwrap()
        .connect()
        .await
        .unwrap();
    for k in [LOCK_ENGINE, LOCK_MAINTENANCE] {
        sqlx::query("SELECT pg_advisory_lock($1)")
            .bind(k)
            .execute(&mut elsewhere)
            .await
            .unwrap();
    }
    let tune = |mut c: ClusterConfig| {
        c.squatter_interval = Duration::from_millis(100);
        c.squatter_grace = Duration::ZERO;
        c
    };
    let b_state = second_state(&app);
    let a = Node::plain(&app.state, tune(fast(&app))).await;
    let b = Node::plain(&b_state, tune(fast(&app))).await;
    wait_for("the squatter is logged", async || {
        a.status.squatter_logs() >= 1 && b.status.squatter_logs() >= 1
    })
    .await;
    let sq = a.status.squatters();
    assert_eq!(sq.len(), 1, "only the maintenance lock: {sq:?}");
    assert_eq!(sq[0].role, Role::Maintenance);
    assert_eq!(sq[0].pid, foreign_pid);
    assert_eq!(sq[0].usename.as_deref(), Some(user.as_str()));
    assert_eq!(sq[0].application_name.as_deref(), Some("squatter-app"));
    let text = logs.text();
    assert!(text.contains("lock squatter"), "{text}");
    assert!(text.contains(&format!("usename=\"{user}\"")), "{text}");
    assert!(text.contains("squatter-app"), "{text}");
    // The engine lock of the other database is not reported, and the leader of this database
    // (this instance's own session, or the other instance's) is not a squatter.
    assert!(
        !a.status.squatters().iter().any(|s| s.role == Role::Engine),
        "{:?}",
        a.status.squatters()
    );
    assert!(
        !b.status.squatters().iter().any(|s| s.role == Role::Engine),
        "{:?}",
        b.status.squatters()
    );
    // The squatter really blocks the role.
    assert!(!a.status.holds(Role::Maintenance) && !b.status.holds(Role::Maintenance));
    // Without the foreign lock the log stops: release it and no new log follows.
    sqlx::query("SELECT pg_advisory_unlock_all()")
        .execute(&mut foreign)
        .await
        .unwrap();
    wait_for("the squatter list empties", async || {
        a.status.squatters().is_empty() && b.status.squatters().is_empty()
    })
    .await;
    a.stop().await;
    b.stop().await;
    foreign.close().await.unwrap();
    elsewhere.close().await.unwrap();
    sqlx::query(&format!("DROP DATABASE {other_db} WITH (FORCE)"))
        .execute(&admin)
        .await
        .unwrap();
}

/// A `54000` and a `55P03` in the `hb` transaction are failed sends: the roles and the session
/// stay (RE-19).
#[tokio::test]
async fn a_55p03_and_a_54000_in_the_hb_transaction_keep_the_roles_and_the_session() {
    let app = pg_app().await;
    arm_schema(&app.db).await;
    let arm = Arc::new(Arm::default());
    install_hook(&app.state.bus, &arm);
    let a = Node::plain(&app.state, fast(&app)).await;
    wait_for("both roles", async || {
        a.status.roles().engine && a.status.roles().maintenance
    })
    .await;
    let pid = a.status.leader_pid().unwrap();
    for code in [1, 2] {
        arm.hb_fail.store(code, Ordering::SeqCst);
        let failures = a.status.hb_failures();
        wait_for("failed sends", async || {
            a.status.hb_failures() >= failures + 3
        })
        .await;
        assert!(a.status.roles().engine && a.status.roles().maintenance);
        assert_eq!(a.status.leader_sessions(), 1, "the session was not closed");
        assert_eq!(a.status.leader_pid(), Some(pid));
        assert_eq!(a.status.demotions(), 0);
    }
    arm.hb_fail.store(0, Ordering::SeqCst);
    a.stop().await;
}

/// A client-side timeout of the `hb` transaction demotes first and then closes the session; the
/// next session competes again.
#[tokio::test]
async fn a_client_side_timeout_of_the_hb_transaction_demotes_and_reconnects() {
    let app = pg_app().await;
    arm_schema(&app.db).await;
    let arm = Arc::new(Arm::default());
    install_hook(&app.state.bus, &arm);
    let mut cfg = fast(&app);
    cfg.op_timeout = Duration::from_millis(400);
    let a = Node::plain(&app.state, cfg).await;
    wait_for("both roles", async || {
        a.status.roles().engine && a.status.roles().maintenance
    })
    .await;
    let mut roles = a.status.subscribe_roles();
    roles.borrow_and_update();
    arm.hb_sleep_ms.store(900, Ordering::SeqCst);
    roles.wait_for(|r| !r.any()).await.unwrap();
    assert!(a.status.demotions() >= 1);
    arm.hb_sleep_ms.store(0, Ordering::SeqCst);
    wait_for("a new session holds the roles again", async || {
        a.status.leader_sessions() >= 2 && a.status.roles().engine && a.status.roles().maintenance
    })
    .await;
    a.stop().await;
}

// ================================================================== task 13: fenced writes

/// The three fenced statements from a session that does not hold the engine lock write 0 rows,
/// for an existing key **and for a new key** (the stats row before it first exists), and never
/// disturb the holder's value; the holder writes 1.
#[tokio::test]
async fn the_fenced_statements_write_nothing_from_a_non_holder_session() {
    let app = pg_app().await;
    let server = Uuid::new_v4();
    let new_server = Uuid::new_v4();
    let mut non_holder = raw_conn(&app, "non-holder").await;
    assert!(!leader::owns_engine(&mut non_holder).await.unwrap());

    // A holder (a session that took the lock) writes the first values.
    let mut holder = raw_conn(&app, "holder").await;
    assert!(leader::try_lock(&mut holder, Role::Engine).await.unwrap());
    assert!(leader::owns_engine(&mut holder).await.unwrap());

    // Stats: a new key (the row does not exist yet).
    assert_eq!(
        leader::fenced_stats(&mut non_holder, &json!({ "who": "non-holder" }))
            .await
            .unwrap(),
        0,
        "a new key"
    );
    assert_eq!(
        count(&app.db, "SELECT count(*) FROM engine_stats_snapshots").await,
        0
    );
    assert_eq!(
        leader::fenced_stats(&mut holder, &json!({ "who": "holder" }))
            .await
            .unwrap(),
        1
    );
    // An existing key.
    assert_eq!(
        leader::fenced_stats(&mut non_holder, &json!({ "who": "non-holder" }))
            .await
            .unwrap(),
        0,
        "an existing key"
    );
    let v: serde_json::Value =
        sqlx::query_scalar("SELECT stats FROM engine_stats_snapshots WHERE id = 1")
            .fetch_one(&app.db)
            .await
            .unwrap();
    assert_eq!(v, json!({ "who": "holder" }), "the holder's value survived");

    // Snapshots: a new key, then an existing one.
    assert_eq!(
        leader::fenced_snapshots(&mut non_holder, &[snap(server, 1, 10)])
            .await
            .unwrap(),
        0
    );
    assert_eq!(
        count(&app.db, "SELECT count(*) FROM highlight_engine_snapshots").await,
        0
    );
    assert_eq!(
        leader::fenced_snapshots(&mut holder, &[snap(server, 1, 10)])
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        leader::fenced_snapshots(
            &mut non_holder,
            &[snap(server, 2, 20), snap(new_server, 2, 20)]
        )
        .await
        .unwrap(),
        0,
        "an existing key and a new key in one batch"
    );
    let rows: Vec<(Uuid, serde_json::Value, i64)> =
        sqlx::query_as("SELECT server_id, snapshot, taken_at FROM highlight_engine_snapshots")
            .fetch_all(&app.db)
            .await
            .unwrap();
    assert_eq!(rows, vec![(server, json!({ "v": 1 }), 10)]);
    // The holder's batch over `unnest` writes every row.
    assert_eq!(
        leader::fenced_snapshots(&mut holder, &[snap(server, 3, 30), snap(new_server, 3, 30)])
            .await
            .unwrap(),
        2
    );

    // The highlight insert: a new id from a non-holder writes nothing; the holder inserts once
    // and a replay writes 0 (conflict) while the ownership predicate still holds.
    let id = Uuid::new_v4();
    assert_eq!(
        leader::fenced_highlight_insert(&mut non_holder, &hl_row(id))
            .await
            .unwrap(),
        0
    );
    assert_eq!(count(&app.db, "SELECT count(*) FROM highlights").await, 0);
    assert_eq!(
        leader::fenced_highlight_insert(&mut holder, &hl_row(id))
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        leader::fenced_highlight_insert(&mut holder, &hl_row(id))
            .await
            .unwrap(),
        0
    );
    assert!(leader::owns_engine(&mut holder).await.unwrap());
    non_holder.close().await.unwrap();
    holder.close().await.unwrap();
}

/// After `pg_terminate_backend` of the leader session the old leader's next fenced write writes
/// nothing (the statement never reaches a live backend), before it demotes.
#[tokio::test]
async fn after_the_leader_session_is_terminated_its_next_fenced_write_writes_nothing() {
    let app = pg_app().await;
    let mut cfg = fast(&app);
    // Keep the loop from noticing the loss by itself before the write: one tick, then quiet.
    cfg.hb_interval = Duration::from_secs(3600);
    let a = Node::plain(&app.state, cfg).await;
    wait_for("A holds the engine role", async || {
        a.status.holds(Role::Engine)
    })
    .await;
    let s = a.status.clone();
    s.fenced_snapshots(vec![snap(Uuid::new_v4(), 1, 1)])
        .await
        .unwrap();
    let before = count(&app.db, "SELECT count(*) FROM highlight_engine_snapshots").await;
    sqlx::query("SELECT pg_terminate_backend($1)")
        .bind(s.leader_pid().unwrap())
        .execute(&app.db)
        .await
        .unwrap();
    // The session is gone; the write fails, writes nothing, and the instance demotes.
    let r = s.fenced_snapshots(vec![snap(Uuid::new_v4(), 2, 2)]).await;
    assert!(
        matches!(r, Err(LeaderError::Database(_))),
        "the write does not succeed: {r:?}"
    );
    assert_eq!(
        count(&app.db, "SELECT count(*) FROM highlight_engine_snapshots").await,
        before,
        "nothing was written"
    );
    assert!(!s.holds(Role::Engine), "demoted");
    assert_eq!(s.demotions(), 1);
    a.stop().await;
}

/// A session that lost the lock behind the elector (here `pg_advisory_unlock_all()` on the
/// leader session itself) writes **0 rows** for a new key and demotes: the in-statement check is
/// what turns a silent split brain into a no-op.
#[tokio::test]
async fn a_leader_session_that_lost_the_lock_writes_zero_rows_and_demotes() {
    let app = pg_app().await;
    let mut cfg = fast(&app);
    cfg.hb_interval = Duration::from_secs(3600);
    let a = Node::plain(&app.state, cfg).await;
    wait_for("A holds the engine role", async || {
        a.status.holds(Role::Engine)
    })
    .await;
    let s = a.status.clone();
    s.test_leader_sql("SELECT pg_advisory_unlock_all()")
        .await
        .unwrap();
    assert!(
        s.holds(Role::Engine),
        "the instance still believes it leads"
    );
    // New key: the stats row has never existed.
    let r = s.fenced_stats(json!({ "stale": true })).await;
    assert_eq!(r, Err(LeaderError::Fenced));
    assert_eq!(
        count(&app.db, "SELECT count(*) FROM engine_stats_snapshots").await,
        0
    );
    assert_eq!(s.fenced_rejected(), 1);
    assert!(!s.holds(Role::Engine));
    // A new session competes again and wins, since nobody else holds it.
    wait_for("re-elected on a new session", async || {
        s.leader_sessions() >= 2 && s.holds(Role::Engine)
    })
    .await;
    s.fenced_stats(json!({ "stale": false })).await.unwrap();
    // The snapshot path is fenced the same way.
    s.test_leader_sql("SELECT pg_advisory_unlock_all()")
        .await
        .unwrap();
    let r = s.fenced_snapshots(vec![snap(Uuid::new_v4(), 1, 1)]).await;
    assert_eq!(r, Err(LeaderError::Fenced));
    assert_eq!(
        count(&app.db, "SELECT count(*) FROM highlight_engine_snapshots").await,
        0
    );
    a.stop().await;
}

/// The leader's highlight insert sends `hl` only when a row was inserted; with the test trigger
/// (`54000` at commit) the row commits without `hl`, the RE-18 flag is raised and the engine
/// leader keeps its role and its session. A non-leader is refused.
#[tokio::test]
async fn the_highlight_transaction_sends_hl_once_and_survives_a_full_queue() {
    let app = pg_app().await;
    arm_schema(&app.db).await;
    let arm = Arc::new(Arm::default());
    install_hook(&app.state.bus, &arm);
    let b_state = second_state(&app);
    let a = Node::plain(&app.state, fast(&app)).await;
    wait_for("A holds the engine role", async || {
        a.status.holds(Role::Engine)
    })
    .await;
    let b = Node::plain(&b_state, fast(&app)).await;
    b.wait_listening().await;
    let s = a.status.clone();
    let mut l = PgListener::connect_with(&app.db).await.unwrap();
    l.listen(CHANNEL).await.unwrap();

    // 1. A normal insert: one row, one `hl`.
    let id = Uuid::new_v4();
    let o = s.fenced_highlight(hl_row(id)).await.unwrap();
    assert!(o.inserted && !o.rerun_without_notification);
    let mut got = false;
    let end = Instant::now() + Duration::from_secs(5);
    while Instant::now() < end && !got {
        if let Ok(Ok(n)) = tokio::time::timeout(Duration::from_millis(200), l.recv()).await
            && n.payload().contains("\"k\":\"hl\"")
            && n.payload().contains(&id.to_string())
        {
            got = true;
        }
    }
    assert!(got, "`hl` was sent for the inserted row");
    // 2. A replay (the id exists): no row, no `hl`, no demotion.
    let o = s.fenced_highlight(hl_row(id)).await.unwrap();
    assert!(!o.inserted);
    assert_eq!(s.demotions(), 0);

    // 3. The full queue: the row commits through the re-run, without `hl`, the flag is raised.
    arm.hl.store(true, Ordering::SeqCst);
    let reruns = app.state.bus.stats().full_queue_reruns();
    let id2 = Uuid::new_v4();
    let o = s.fenced_highlight(hl_row(id2)).await.unwrap();
    assert!(o.inserted && o.rerun_without_notification, "{o:?}");
    arm.hl.store(false, Ordering::SeqCst);
    assert_eq!(app.state.bus.stats().full_queue_reruns(), reruns + 1);
    assert_eq!(
        count(
            &app.db,
            &format!("SELECT count(*) FROM highlights WHERE id = '{id2}'")
        )
        .await,
        1,
        "the highlight row committed"
    );
    assert!(s.holds(Role::Engine), "the engine leader keeps its role");
    assert_eq!(s.demotions(), 0);
    assert_eq!(s.leader_sessions(), 1, "and its session");
    // The flag is announced by the next `hb` (`c`), and nothing but that announced it.
    wait_for("the flagged hb is seen", async || s.flagged_hb_seen() >= 1).await;

    // 4. A non-leader is refused without touching the database.
    assert_eq!(
        b.status.fenced_highlight(hl_row(Uuid::new_v4())).await,
        Err(LeaderError::NotLeader("engine"))
    );
    assert_eq!(
        b.status.fenced_stats(json!({})).await,
        Err(LeaderError::NotLeader("engine"))
    );
    assert_eq!(
        b.status
            .fenced_snapshots(vec![snap(Uuid::new_v4(), 1, 1)])
            .await,
        Err(LeaderError::NotLeader("engine"))
    );
    a.stop().await;
    b.stop().await;
}

/// The leader writes snapshots and the stats row through the executor.
#[tokio::test]
async fn the_leader_writes_snapshots_and_the_stats_row() {
    let app = pg_app().await;
    let a = Node::plain(&app.state, fast(&app)).await;
    wait_for("A holds the engine role", async || {
        a.status.holds(Role::Engine)
    })
    .await;
    let s = a.status.clone();
    let (x, y) = (Uuid::new_v4(), Uuid::new_v4());
    assert_eq!(
        s.fenced_snapshots(vec![]).await,
        Ok(0),
        "nothing to write is not an action"
    );
    assert_eq!(
        s.fenced_snapshots(vec![snap(x, 1, 100), snap(y, 1, 100)])
            .await,
        Ok(2)
    );
    assert_eq!(s.fenced_snapshots(vec![snap(x, 2, 200)]).await, Ok(1));
    let v: serde_json::Value =
        sqlx::query_scalar("SELECT snapshot FROM highlight_engine_snapshots WHERE server_id = $1")
            .bind(x)
            .fetch_one(&app.db)
            .await
            .unwrap();
    assert_eq!(v, json!({ "v": 2 }));
    s.fenced_stats(json!({ "a": 1 })).await.unwrap();
    s.fenced_stats(json!({ "a": 2 })).await.unwrap();
    let (v, fresh): (serde_json::Value, bool) = sqlx::query_as(
        "SELECT stats, written_at > now() - interval '1 minute' FROM engine_stats_snapshots WHERE id = 1",
    )
    .fetch_one(&app.db)
    .await
    .unwrap();
    assert_eq!(v, json!({ "a": 2 }));
    assert!(fresh);
    assert!(s.fenced_writes() >= 4);
    a.stop().await;
}

// ================================================================== task 20: readiness

/// A TCP relay that can stop forwarding while keeping the connections open (a half-open
/// connection: no error, no data).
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

/// The `Goodbye` of a subscription (its `revoked` is a one-shot: use a fresh subscription for
/// each expected or unexpected message).
async fn revoked_within(s: &mut csl_api::hub::Subscription, d: Duration) -> Option<GoodbyeReason> {
    tokio::time::timeout(d, &mut s.revoked)
        .await
        .ok()
        .and_then(Result::ok)
}

async fn b_row_has_echo(app: &TestApp, b: &Node) {
    wait_for("B's instance row has an echo", async || {
        sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT 1 FROM api_instances WHERE id = $1 AND echo_at IS NOT NULL)",
        )
        .bind(b.status.bus().instance())
        .fetch_one(&app.db)
        .await
        .unwrap()
    })
    .await;
}

/// A's session URL (listener and leader session) goes through a relay that stops; its main URL
/// is direct and B is healthy. A answers 503 within the scaled 30 s, sends the `Goodbye` once and
/// only after the scaled 15 s of 503, and after the relay resumes returns to 200 only after an
/// own echo (and the catch-up that started after the reconnect has finished by then).
#[tokio::test]
async fn a_session_endpoint_cut_answers_503_says_goodbye_once_and_recovers_on_an_echo() {
    let app = pg_app().await;
    let rl = relay().await;
    let b_state = second_state(&app);
    let mut cfg = fast(&app);
    cfg.listener_url = via_relay(&app, &rl);
    cfg.leader_url = via_relay(&app, &rl);
    cfg.op_timeout = Duration::from_secs(1);
    let a = Node::plain(&app.state, cfg).await;
    assert!(app.state.install_cluster(a.status.clone()));
    let b = Node::plain(&b_state, fast(&app)).await;
    a.wait_listening().await;
    b.wait_listening().await;
    b_row_has_echo(&app, &b).await;
    let user = app.login(P1).await;
    let mut sock = app.state.hub.subscribe(user.user_id);
    assert_eq!(http_ready(&app).await, 200);
    let echoes_at_cut = a.status.echoes();

    rl.paused.store(true, Ordering::SeqCst);
    let t_cut = Instant::now();
    let mut first_503 = None;
    while first_503.is_none() {
        assert!(
            t_cut.elapsed() < Duration::from_secs(8),
            "503 within the scaled 30 s"
        );
        if http_ready(&app).await == 503 {
            first_503 = Some(Instant::now());
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let first_503 = first_503.unwrap();
    assert!(!a.status.listening() || a.status.echoes() == echoes_at_cut);
    // The Goodbye follows, once, after at least the 503 time (scaled 15 s) of 503.
    assert_eq!(
        revoked_within(&mut sock, Duration::from_secs(10)).await,
        Some(GoodbyeReason::ServerShutdown)
    );
    assert!(
        first_503.elapsed() + Duration::from_millis(60) >= a.status.config().goodbye_after_unready,
        "{:?} of 503 before the Goodbye",
        first_503.elapsed()
    );
    // 503 held at every poll until the Goodbye (the rule requires it).
    assert_eq!(http_ready(&app).await, 503);
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(a.status.outage_goodbyes(), 1, "once per outage");
    let mut fresh = app.state.hub.subscribe(user.user_id);
    assert!(
        revoked_within(&mut fresh, Duration::from_millis(100))
            .await
            .is_none()
    );
    // B was never affected.
    assert!(b.status.ready().await);

    // The relay resumes: 200 only after an own echo.
    rl.paused.store(false, Ordering::SeqCst);
    let mut seen_200 = false;
    let end = Instant::now() + Duration::from_secs(20);
    while Instant::now() < end && !seen_200 {
        if http_ready(&app).await == 200 {
            seen_200 = true;
            assert!(
                a.status.echoes() > echoes_at_cut,
                "back to 200 only after an echo"
            );
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(seen_200, "A returns to 200");
    wait_for("the post-reconnect catch-up has finished", async || {
        a.status.catch_up_completed() >= 1 && a.status.pending_loss().is_none()
    })
    .await;
    assert_eq!(a.status.outage_goodbyes(), 1);
    a.stop().await;
    b.stop().await;
}

/// While the leader session is down no `hb` goes out on it; a half-open listener would never be
/// noticed. The `hb` then goes over the main pool, so the listener is still detected, readiness
/// turns 503 (B is healthy) and the `Goodbye` follows.
#[tokio::test]
async fn a_half_open_listener_is_detected_while_the_leader_session_is_down() {
    let app = pg_app().await;
    let (listener_relay, leader_relay) = (relay().await, relay().await);
    let b_state = second_state(&app);
    let mut cfg = fast(&app);
    cfg.listener_url = via_relay(&app, &listener_relay);
    cfg.leader_url = via_relay(&app, &leader_relay);
    let a = Node::plain(&app.state, cfg).await;
    assert!(app.state.install_cluster(a.status.clone()));
    let b = Node::plain(&b_state, fast(&app)).await;
    a.wait_listening().await;
    b.wait_listening().await;
    b_row_has_echo(&app, &b).await;
    let user = app.login(P1).await;
    let mut sock = app.state.hub.subscribe(user.user_id);

    // Kill the leader session and refuse its reconnects; then freeze the listener.
    leader_relay.task.abort();
    sqlx::query(
        "SELECT pg_terminate_backend(pid) FROM pg_stat_activity
          WHERE datname = current_database() AND application_name LIKE 'csl-api-leader%'",
    )
    .execute(&app.db)
    .await
    .unwrap();
    wait_for("the leader session is down", async || {
        !a.status.leader_connected()
    })
    .await;
    // R102-11: from here on no `hb` may go out on the leader session.
    let hb_while_down = a.status.hb_sent();
    assert_eq!(
        http_ready(&app).await,
        200,
        "listener up, leader session down: 200"
    );
    listener_relay.paused.store(true, Ordering::SeqCst);
    wait_for("the half-open listener is detected", async || {
        a.status.listener_losses() >= 1
    })
    .await;
    assert!(
        a.status.pool_hbs() >= 1,
        "the probe went over the main pool"
    );
    assert_eq!(
        a.status.hb_sent(),
        hb_while_down,
        "no leader-session hb while it is down"
    );
    wait_for("503", async || http_ready(&app).await == 503).await;
    assert_eq!(
        revoked_within(&mut sock, Duration::from_secs(10)).await,
        Some(GoodbyeReason::ServerShutdown)
    );
    a.stop().await;
    b.stop().await;
}

/// The same cut for every instance at once: every instance answers 200 at every poll for twice
/// the outage delay and none sends the `Goodbye`. With the cuts staggered (A's earlier than B's
/// by more than the lead) at least one instance answers 200 at every poll.
#[tokio::test]
async fn a_cut_for_every_instance_leaves_every_instance_ready_and_a_staggered_cut_one() {
    let app = pg_app().await;
    let (ra, rb) = (relay().await, relay().await);
    let b_state = second_state(&app);
    let (mut ca, mut cb) = (fast(&app), fast(&app));
    for (c, r) in [(&mut ca, &ra), (&mut cb, &rb)] {
        c.listener_url = via_relay(&app, r);
        c.leader_url = via_relay(&app, r);
        c.op_timeout = Duration::from_secs(1);
    }
    let a = Node::plain(&app.state, ca).await;
    let b = Node::plain(&b_state, cb).await;
    a.wait_listening().await;
    b.wait_listening().await;
    let user = app.login(P1).await;
    let mut sock = app.state.hub.subscribe(user.user_id);
    let cfg = a.status.config().clone();
    let window = cfg.listener_down_window + cfg.peer_echo_lead + cfg.goodbye_after_unready;

    // Both at once.
    ra.paused.store(true, Ordering::SeqCst);
    rb.paused.store(true, Ordering::SeqCst);
    let end = Instant::now() + window * 2 + Duration::from_secs(1);
    while Instant::now() < end {
        assert!(a.status.ready().await, "A answers 200 at every poll");
        assert!(b.status.ready().await, "B answers 200 at every poll");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(a.status.outage_goodbyes() + b.status.outage_goodbyes(), 0);
    assert!(
        revoked_within(&mut sock, Duration::from_millis(100))
            .await
            .is_none()
    );

    // Heal both, wait until both echo, then cut A first and B later than the lead.
    ra.paused.store(false, Ordering::SeqCst);
    rb.paused.store(false, Ordering::SeqCst);
    let (ea, eb) = (a.status.echoes(), b.status.echoes());
    wait_for("both echo again", async || {
        a.status.echoes() >= ea + 2 && b.status.echoes() >= eb + 2
    })
    .await;
    wait_for("both ready", async || {
        a.status.ready().await && b.status.ready().await
    })
    .await;
    ra.paused.store(true, Ordering::SeqCst);
    tokio::time::sleep(cfg.peer_echo_lead * 3).await;
    rb.paused.store(true, Ordering::SeqCst);
    let end = Instant::now() + window * 2;
    while Instant::now() < end {
        let (ra_ok, rb_ok) = (a.status.ready().await, b.status.ready().await);
        assert!(
            ra_ok || rb_ok,
            "at least one instance answers 200 at every poll"
        );
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    ra.paused.store(false, Ordering::SeqCst);
    rb.paused.store(false, Ordering::SeqCst);
    a.stop().await;
    b.stop().await;
}

/// A listener that reconnects (its `LISTEN` succeeds) but never echoes, repeatedly: one
/// `Goodbye`, not reset by the reconnects. An echo then ends the outage, and a later outage sends
/// one again.
#[tokio::test]
async fn reconnects_without_an_echo_do_not_end_an_outage_but_an_echo_does() {
    let app = pg_app().await;
    let b_state = second_state(&app);
    let a = Node::plain(&app.state, fast(&app)).await;
    assert!(app.state.install_cluster(a.status.clone()));
    let b = Node::plain(&b_state, fast(&app)).await;
    a.wait_listening().await;
    b.wait_listening().await;
    b_row_has_echo(&app, &b).await;
    let user = app.login(P1).await;
    let mut sock = app.state.hub.subscribe(user.user_id);

    // The listener listens but its own echoes never register: the watchdog drops it again and
    // again.
    a.status.test_drop_echoes(true);
    assert_eq!(
        revoked_within(&mut sock, Duration::from_secs(15)).await,
        Some(GoodbyeReason::ServerShutdown)
    );
    let sessions = a.status.listener_sessions();
    wait_for("several reconnects", async || {
        a.status.listener_sessions() >= sessions + 3
    })
    .await;
    assert_eq!(
        a.status.outage_goodbyes(),
        1,
        "reconnects do not reset the outage"
    );
    let mut sock = app.state.hub.subscribe(user.user_id);
    assert!(
        revoked_within(&mut sock, Duration::from_millis(300))
            .await
            .is_none()
    );

    // An echo ends the outage ...
    a.status.test_drop_echoes(false);
    wait_for("back to 200", async || http_ready(&app).await == 200).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(a.status.outage_goodbyes(), 1);
    // ... and a later outage sends one again.
    let mut sock = app.state.hub.subscribe(user.user_id);
    a.status.test_drop_echoes(true);
    assert_eq!(
        revoked_within(&mut sock, Duration::from_secs(15)).await,
        Some(GoodbyeReason::ServerShutdown)
    );
    assert_eq!(a.status.outage_goodbyes(), 2);
    a.status.test_drop_echoes(false);
    a.stop().await;
    b.stop().await;
}

/// Only the leader session is down (the listener is up): 200 and no `Goodbye`.
#[tokio::test]
async fn only_the_leader_session_down_stays_200_without_a_goodbye() {
    let app = pg_app().await;
    let leader_relay = relay().await;
    let b_state = second_state(&app);
    let mut cfg = fast(&app);
    cfg.leader_url = via_relay(&app, &leader_relay);
    cfg.op_timeout = Duration::from_secs(1);
    let a = Node::plain(&app.state, cfg).await;
    assert!(app.state.install_cluster(a.status.clone()));
    let b = Node::plain(&b_state, fast(&app)).await;
    a.wait_listening().await;
    b.wait_listening().await;
    b_row_has_echo(&app, &b).await;
    let user = app.login(P1).await;
    let mut sock = app.state.hub.subscribe(user.user_id);

    leader_relay.task.abort();
    sqlx::query(
        "SELECT pg_terminate_backend(pid) FROM pg_stat_activity
          WHERE datname = current_database() AND application_name LIKE 'csl-api-leader%'
            AND pid = $1",
    )
    .bind(a.status.leader_pid().unwrap())
    .execute(&app.db)
    .await
    .unwrap();
    wait_for("the leader session is down", async || {
        !a.status.leader_connected()
    })
    .await;
    let end = Instant::now() + Duration::from_secs(3);
    while Instant::now() < end {
        let code = http_ready(&app).await;
        assert_eq!(
            code,
            200,
            "echoes {} pool_hbs {} listener_losses {} sessions {} listening {} unechoed {:?} down {:?} hb_failures {} leader_connected {}",
            a.status.echoes(),
            a.status.pool_hbs(),
            a.status.listener_losses(),
            a.status.listener_sessions(),
            a.status.listening(),
            a.status.unechoed_since().map(|t| t.elapsed()),
            a.status.listener_down_since().map(|t| t.elapsed()),
            a.status.hb_failures(),
            a.status.leader_connected()
        );
        assert!(a.status.listening());
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(a.status.outage_goodbyes(), 0);
    assert!(
        revoked_within(&mut sock, Duration::from_millis(100))
            .await
            .is_none()
    );
    // The echoes kept arriving (through the pool probe).
    assert!(a.status.pool_hbs() >= 1);
    a.stop().await;
    b.stop().await;
}

/// The leader session hangs (half-open) while the listener is fine: the 3 s client timeout
/// closes it, nothing else changes. 200 at every poll and no `Goodbye` (a failed send alone is
/// never a readiness event, RE-10).
#[tokio::test]
async fn a_hanging_leader_session_with_a_healthy_listener_stays_200() {
    let app = pg_app().await;
    let leader_relay = relay().await;
    let b_state = second_state(&app);
    let mut cfg = fast(&app);
    cfg.leader_url = via_relay(&app, &leader_relay);
    // The production ordering: the client timeout is shorter than the echo timeout.
    cfg.op_timeout = Duration::from_millis(500);
    cfg.echo_timeout = Duration::from_secs(3);
    let a = Node::plain(&app.state, cfg).await;
    assert!(app.state.install_cluster(a.status.clone()));
    let b = Node::plain(&b_state, fast(&app)).await;
    a.wait_listening().await;
    b.wait_listening().await;
    b_row_has_echo(&app, &b).await;
    let user = app.login(P1).await;
    let mut sock = app.state.hub.subscribe(user.user_id);
    leader_relay.paused.store(true, Ordering::SeqCst);
    let end = Instant::now() + Duration::from_secs(4);
    while Instant::now() < end {
        assert_eq!(
            http_ready(&app).await,
            200,
            "polling at {:?}",
            end.elapsed()
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(a.status.leader_sessions() >= 1);
    assert_eq!(a.status.outage_goodbyes(), 0);
    assert!(
        revoked_within(&mut sock, Duration::from_millis(100))
            .await
            .is_none()
    );
    leader_relay.paused.store(false, Ordering::SeqCst);
    a.stop().await;
    b.stop().await;
}

/// Condition 2 over generated `echo_at` sets, including stored values that lag the in-memory
/// ones: it is false on the instance with the latest in-memory value, and otherwise it is
/// exactly "a peer's stored value is fresh and at least the lead later than the own one".
#[tokio::test]
async fn condition2_is_false_on_the_instance_with_the_latest_in_memory_echo_at() {
    let app = pg_app().await;
    let window = Duration::from_secs(30);
    let lead = Duration::from_secs(10);
    let mut seed = 0x9E37_79B9_7F4A_7C15u64;
    let mut rnd = move |m: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % m
    };
    let (mut trues, mut falses) = (0, 0);
    for _round in 0..60 {
        sqlx::query("DELETE FROM api_instances")
            .execute(&app.db)
            .await
            .unwrap();
        let now_us: i64 =
            sqlx::query_scalar("SELECT (extract(epoch FROM clock_timestamp()) * 1000000)::bigint")
                .fetch_one(&app.db)
                .await
                .unwrap();
        let n = 2 + rnd(4) as usize;
        // (id, in-memory echo_at µs, stored echo_at µs = in-memory minus a lag >= 0)
        let mut set: Vec<(Uuid, i64, i64)> = Vec::new();
        for _ in 0..n {
            let inmem = now_us - 1_000_000 * (1 + rnd(45) as i64) - 1_000 * rnd(1000) as i64;
            let lag = 1_000_000 * rnd(20) as i64 + 1_000 * rnd(1000) as i64;
            set.push((Uuid::new_v4(), inmem, inmem - lag));
        }
        for (id, _, stored) in &set {
            sqlx::query(
                "INSERT INTO api_instances (id, started_at, last_seen_at, version, echo_at)
                 VALUES ($1, now(), now(), 't', to_timestamp($2::bigint::float8 / 1000000.0))",
            )
            .bind(id)
            .bind(stored)
            .execute(&app.db)
            .await
            .unwrap();
        }
        let latest = set.iter().map(|s| s.1).max().unwrap();
        for (i, (id, inmem, _)) in set.iter().enumerate() {
            let got =
                csl_api::cluster::runtime::condition2(&app.db, *id, Some(*inmem), window, lead)
                    .await
                    .unwrap();
            let after_us: i64 = sqlx::query_scalar(
                "SELECT (extract(epoch FROM clock_timestamp()) * 1000000)::bigint",
            )
            .fetch_one(&app.db)
            .await
            .unwrap();
            let model = |now: i64| {
                set.iter().enumerate().any(|(j, (_, _, stored))| {
                    j != i
                        && *stored > now - window.as_micros() as i64
                        && *stored >= inmem + lead.as_micros() as i64
                })
            };
            if *inmem == latest {
                assert!(
                    !got,
                    "false on the instance with the latest in-memory value: {set:?}"
                );
            }
            let (m0, m1) = (model(now_us), model(after_us));
            if m0 == m1 {
                assert_eq!(got, m0, "instance {i} of {set:?}");
            }
            if got {
                trues += 1;
            } else {
                falses += 1;
            }
        }
        // No echo of its own yet: any fresh peer counts.
        let any_fresh = set
            .iter()
            .skip(1)
            .any(|(_, _, stored)| *stored > now_us - 29_000_000);
        let got = csl_api::cluster::runtime::condition2(&app.db, set[0].0, None, window, lead)
            .await
            .unwrap();
        if any_fresh {
            assert!(got, "an instance without an echo counts any fresh peer");
        }
    }
    assert!(
        trues > 0 && falses > 0,
        "the generator exercises both outcomes"
    );
}

/// T2.103 ruling 2: the latch releases on an own echo; catch-up is not a readiness input. A
/// catch-up that cannot finish (its highlights step blocks behind an `ACCESS EXCLUSIVE` lock)
/// must not keep the instance at 503 once an echo has arrived. With the old gate "the
/// post-reconnect catch-up has finished" this test fails.
#[tokio::test]
async fn an_unfinished_catch_up_does_not_keep_the_instance_at_503_after_an_own_echo() {
    let app = pg_app().await;
    let rl = relay().await;
    let b_state = second_state(&app);
    let mut cfg = fast(&app);
    cfg.listener_url = via_relay(&app, &rl);
    cfg.op_timeout = Duration::from_secs(1);
    cfg.peer_echo_lead = Duration::from_millis(200);
    let a = Node::plain(&app.state, cfg).await;
    assert!(app.state.install_cluster(a.status.clone()));
    let b = Node::plain(&b_state, fast(&app)).await;
    a.wait_listening().await;
    b.wait_listening().await;
    b_row_has_echo(&app, &b).await;
    // A local socket, so the highlights step of a catch-up run has something to read.
    let user = app.login(P1).await;
    let _sock = app.state.hub.subscribe(user.user_id);
    assert_eq!(http_ready(&app).await, 200);
    let echoes_at_cut = a.status.echoes();

    rl.paused.store(true, Ordering::SeqCst);
    wait_for("503", async || http_ready(&app).await == 503).await;
    // The silent listener is dropped by the echo watchdog; its reconnect owes a catch-up run.
    wait_for("the listener is dropped", async || {
        a.status.listener_losses() >= 1
    })
    .await;

    let mut blocker = raw_conn(&app, "latch-blocker").await;
    sqlx::query("BEGIN").execute(&mut blocker).await.unwrap();
    sqlx::query("LOCK TABLE highlights IN ACCESS EXCLUSIVE MODE")
        .execute(&mut blocker)
        .await
        .unwrap();
    // After the resume every `hb` of A spends 450 ms in its transaction: its echoes keep
    // arriving but its `echo_at` stays more than the 200 ms lead behind B's, so condition 2
    // keeps holding after the echo. Only the old catch-up gate can then hold the 503.
    let slow = Arc::new(AtomicU64::new(0));
    {
        let slow = slow.clone();
        app.state
            .bus
            .pg()
            .unwrap()
            .set_test_hook(Some(Arc::new(move |m: &Message| match m {
                Message::Hb { n, .. } if *n > 0 => {
                    let ms = slow.load(Ordering::SeqCst);
                    (ms > 0).then(|| format!("SELECT pg_sleep({})", ms as f64 / 1000.0))
                }
                _ => None,
            })));
    }
    slow.store(450, Ordering::SeqCst);
    let done = a.status.catch_up_completed();
    rl.paused.store(false, Ordering::SeqCst);
    wait_for("200 after an own echo", async || {
        http_ready(&app).await == 200
    })
    .await;
    assert!(a.status.echoes() > echoes_at_cut);
    assert!(a.status.catch_up_runs() >= 1);
    assert_eq!(
        a.status.catch_up_completed(),
        done,
        "the catch-up had not finished when readiness returned"
    );
    assert!(
        a.status.pending_loss().is_none() || a.status.catch_up_runs() >= 1,
        "a catch-up run is in flight, blocked"
    );
    sqlx::query("ROLLBACK").execute(&mut blocker).await.unwrap();
    a.stop().await;
    b.stop().await;
}
