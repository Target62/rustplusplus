//! ADR-0018 phase 2b (T2.104, F-82): the maintenance split (task 15), the `api_instances`
//! row and the `cluster` health object (task 16), the catch-up age in `c` (task 19) and the
//! delivered-here set (task 21).
//!
//! Like the earlier phases, everything is exercised by constructing the components: `serve`
//! still refuses `postgres` mode. Timings are shortened through [`ClusterConfig`]; each test has
//! its own fresh database, so advisory locks never collide.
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

// ------------------------------------------------------------------ 2b harness

impl Node {
    /// A node whose runtime is installed on its state, as `serve` will do (`maintenance` reads
    /// the role through it).
    async fn up(state: &AppState, cfg: ClusterConfig) -> Node {
        let n = Self::plain(state, cfg).await;
        assert!(state.install_cluster(n.status.clone()));
        n
    }

    async fn wait_roles(&self) {
        let s = self.status.clone();
        wait_for("both roles held", async || {
            s.holds(Role::Engine) && s.holds(Role::Maintenance)
        })
        .await;
    }
}

/// A `postgres`-mode app whose only maintenance job is prune, every 100 ms.
async fn prune_app(extra: impl FnOnce(&mut csl_api::config::Config)) -> TestApp {
    TestApp::spawn_with(|c| {
        c.cluster_mode = ClusterMode::Postgres;
        c.maintenance.prune_every = Some(Duration::from_millis(100));
        c.maintenance.deletions_every = None;
        c.maintenance.retention_every = None;
        c.maintenance.upload_reaper_every = None;
        c.maintenance.sha256.every = None;
        extra(c);
    })
    .await
}

async fn insert_old_nonce(db: &PgPool, nonce: &str) {
    sqlx::query("INSERT INTO steam_nonces (nonce, seen_at) VALUES ($1, 1)")
        .bind(nonce)
        .execute(db)
        .await
        .unwrap();
}

async fn nonce_exists(db: &PgPool, nonce: &str) -> bool {
    count(
        db,
        &format!("SELECT count(*) FROM steam_nonces WHERE nonce = '{nonce}'"),
    )
    .await
        > 0
}

async fn last_success(db: &PgPool, job: &str) -> Option<(f64, Option<Uuid>)> {
    sqlx::query_as(
        "SELECT extract(epoch FROM last_success_at)::float8, instance_id
           FROM maintenance_runs WHERE job = $1",
    )
    .bind(job)
    .fetch_optional(db)
    .await
    .unwrap()
}

// ================================================================== task 15: maintenance split

/// The four jobs run only under `CSLLDMNT`: an instance that is not the maintenance leader runs
/// none (its nonce is not pruned, nothing is recorded), and the instance that holds the role
/// does, and records which instance succeeded.
#[tokio::test]
async fn the_jobs_do_not_run_on_a_non_leader() {
    let app = prune_app(|_| {}).await;
    let b_state = second_state(&app);
    let a = Node::up(&app.state, fast(&app)).await;
    a.wait_roles().await;
    let b = Node::up(&b_state, fast(&app)).await;
    insert_old_nonce(&app.db, "old-nonce-1").await;

    let mb = csl_api::maintenance::spawn(b_state.clone());
    // About seven prune ticks on the non-leader: not one runs.
    tokio::time::sleep(Duration::from_millis(700)).await;
    assert!(nonce_exists(&app.db, "old-nonce-1").await, "B pruned");
    assert!(last_success(&app.db, "prune").await.is_none());

    let ma = csl_api::maintenance::spawn(app.state.clone());
    wait_for("the leader prunes and records it", async || {
        !nonce_exists(&app.db, "old-nonce-1").await
            && last_success(&app.db, "prune").await.is_some()
    })
    .await;
    let (_, who) = last_success(&app.db, "prune").await.unwrap();
    assert_eq!(who, Some(a.status.bus().instance()));
    mb.shutdown(Duration::from_secs(2)).await;
    ma.shutdown(Duration::from_secs(2)).await;
    a.stop().await;
    b.stop().await;
}

/// A leader that loses the role stops running the jobs at the next tick, and the instance that
/// takes over runs them (the lease check is before every job).
#[tokio::test]
async fn a_demoted_leader_stops_and_the_successor_runs_the_jobs() {
    let app = prune_app(|_| {}).await;
    let b_state = second_state(&app);
    let a = Node::up(&app.state, fast(&app)).await;
    a.wait_roles().await;
    let b = Node::up(&b_state, fast(&app)).await;
    let ma = csl_api::maintenance::spawn(app.state.clone());
    let mb = csl_api::maintenance::spawn(b_state.clone());
    wait_for("A records a success", async || {
        last_success(&app.db, "prune")
            .await
            .is_some_and(|(_, w)| w == Some(a.status.bus().instance()))
    })
    .await;
    // A's leader session is killed: A demotes, B takes both roles and records the next run.
    let pid = a.status.leader_pid().unwrap();
    sqlx::query("SELECT pg_terminate_backend($1)")
        .bind(pid)
        .execute(&app.db)
        .await
        .unwrap();
    wait_for("B records a success", async || {
        last_success(&app.db, "prune")
            .await
            .is_some_and(|(_, w)| w == Some(b.status.bus().instance()))
    })
    .await;
    assert!(b.status.holds(Role::Maintenance));
    ma.shutdown(Duration::from_secs(2)).await;
    mb.shutdown(Duration::from_secs(2)).await;
    a.stop().await;
    b.stop().await;
}

/// `last_success_at` advances only on success: a failing prune leaves it alone (and no row is
/// created), a later success writes it, a failure after that keeps the old value.
#[tokio::test]
async fn last_success_advances_only_on_success() {
    let app = prune_app(|_| {}).await;
    let a = Node::up(&app.state, fast(&app)).await;
    a.wait_roles().await;
    // Make prune fail: one of its tables is missing.
    sqlx::query("ALTER TABLE device_auth_requests RENAME TO device_auth_requests_x")
        .execute(&app.db)
        .await
        .unwrap();
    let m = csl_api::maintenance::spawn(app.state.clone());
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert!(
        last_success(&app.db, "prune").await.is_none(),
        "a failed run is not a success"
    );
    sqlx::query("ALTER TABLE device_auth_requests_x RENAME TO device_auth_requests")
        .execute(&app.db)
        .await
        .unwrap();
    wait_for("the first success", async || {
        last_success(&app.db, "prune").await.is_some()
    })
    .await;
    m.shutdown(Duration::from_secs(2)).await;
    // Break prune again and run the loop once more: the recorded value does not move.
    let (before, _) = last_success(&app.db, "prune").await.unwrap();
    sqlx::query("ALTER TABLE device_auth_requests RENAME TO device_auth_requests_x")
        .execute(&app.db)
        .await
        .unwrap();
    let m = csl_api::maintenance::spawn(app.state.clone());
    tokio::time::sleep(Duration::from_millis(600)).await;
    m.shutdown(Duration::from_secs(2)).await;
    let (after, _) = last_success(&app.db, "prune").await.unwrap();
    assert!((after - before).abs() < 1e-6, "{before} -> {after}");
    a.stop().await;
}

/// The key-ring ticker is not behind the role: it ticks on an instance that is not the
/// maintenance leader.
#[tokio::test]
async fn the_key_ticker_runs_on_a_non_leader() {
    let app = prune_app(|c| c.refresh_grace_s = 30).await;
    let b_state = second_state(&app);
    let a = Node::up(&app.state, fast(&app)).await;
    a.wait_roles().await;
    let b = Node::up(&b_state, fast(&app)).await;
    assert!(!b.status.holds(Role::Maintenance));
    let before = csl_api::maintenance::key_ticks();
    let m = csl_api::maintenance::spawn(b_state.clone());
    // One tick of the 5 s key timer (grace 30 s).
    let t0 = Instant::now();
    while csl_api::maintenance::key_ticks() == before {
        assert!(
            t0.elapsed() < Duration::from_secs(15),
            "no key tick on the non-leader"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    m.shutdown(Duration::from_secs(2)).await;
    a.stop().await;
    b.stop().await;
}

/// A `postgres`-mode state with no runtime installed never runs the leader-only jobs (it cannot
/// know it is the leader).
#[tokio::test]
async fn without_a_runtime_the_jobs_do_not_run() {
    let app = prune_app(|_| {}).await;
    insert_old_nonce(&app.db, "old-nonce-2").await;
    let m = csl_api::maintenance::spawn(app.state.clone());
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert!(nonce_exists(&app.db, "old-nonce-2").await);
    m.shutdown(Duration::from_secs(2)).await;
}

/// `single` mode is unchanged: the jobs run, and nothing is written to `maintenance_runs`.
#[tokio::test]
async fn single_mode_runs_the_jobs_and_records_nothing() {
    let app = TestApp::spawn_with(|c| {
        c.maintenance.prune_every = Some(Duration::from_millis(100));
        c.maintenance.deletions_every = None;
        c.maintenance.retention_every = None;
        c.maintenance.upload_reaper_every = None;
        c.maintenance.sha256.every = None;
    })
    .await;
    insert_old_nonce(&app.db, "old-nonce-3").await;
    let m = csl_api::maintenance::spawn(app.state.clone());
    wait_for("single mode prunes", async || {
        !nonce_exists(&app.db, "old-nonce-3").await
    })
    .await;
    assert_eq!(
        count(&app.db, "SELECT count(*) FROM maintenance_runs").await,
        0
    );
    m.shutdown(Duration::from_secs(2)).await;
}

/// Two concurrent reaper runs reap each stuck upload once (the claim is `SKIP LOCKED`).
#[tokio::test]
async fn two_concurrent_reaper_runs_reap_each_upload_once() {
    const MIB: u64 = 1024 * 1024;
    let app = TestApp::spawn().await;
    let s = app.login(P1).await;
    for seed in 1..=6u8 {
        let clip = register_clip(&app, &s, &sample_clip(seed, 6 * MIB)).await;
        let r = app
            .post_json(
                &s,
                &format!("/v1/clips/{}/upload", clip.id),
                &csl_contracts::api::CreateUploadRequest {
                    size_bytes: clip.size_bytes,
                    sha256: clip.sha256.clone().unwrap(),
                    content_type: "video/mp4".into(),
                },
            )
            .await;
        assert_eq!(r.status(), 200);
    }
    sqlx::query(
        "UPDATE uploads SET created_at = created_at - 345600000, updated_at = updated_at - 345600000",
    )
    .execute(&app.db)
    .await
    .unwrap();
    let age = Duration::from_secs(3 * 86_400);
    let (r1, r2) = tokio::join!(
        csl_api::uploads::reap_stale_uploads(&app.state, age, 100),
        csl_api::uploads::reap_stale_uploads(&app.state, age, 100),
    );
    let (r1, r2) = (r1.unwrap(), r2.unwrap());
    assert_eq!(r1.reaped + r2.reaped, 6, "{r1:?} {r2:?}");
    let aborts = app
        .store
        .calls()
        .iter()
        .filter(|c| c.starts_with("abort:"))
        .count();
    assert_eq!(aborts, 6, "one provider abort per upload");
    assert_eq!(
        count(
            &app.db,
            "SELECT count(*) FROM audit_log WHERE action = 'upload.reaped'"
        )
        .await,
        6
    );
}
