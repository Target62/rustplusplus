//! ADR-0018 phase 2b (T2.104, F-82): the maintenance split (task 15), the `api_instances`
//! row and the `cluster` health object (task 16), the catch-up age in `c` (task 19) and the
//! delivered-here set (task 21).
//!
//! Like the earlier phases, everything is exercised by constructing the components: `serve`
//! still refuses `postgres` mode. Timings are shortened through [`ClusterConfig`]; each test has
//! its own fresh database, so advisory locks never collide.

// These tests drive the debug-only test hooks (`cfg(debug_assertions)`); a release build of
// the test targets compiles them out (R105-01).
#![cfg(debug_assertions)]
mod common;

use common::*;
use csl_api::cluster::bus::CHANNEL;
use csl_api::cluster::handlers::{Handlers, StateHandlers};
use csl_api::cluster::leader::{HighlightRow, Role};
use csl_api::cluster::{Cluster, ClusterConfig, ClusterStatus, LOCK_ENGINE, Message};
use csl_api::config::ClusterMode;
use csl_api::state::AppState;
use sqlx::postgres::{PgConnectOptions, PgListener};
use sqlx::{ConnectOptions, PgConnection, PgPool};
use std::str::FromStr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use uuid::Uuid;

const P1: u64 = 76561198000000001;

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

async fn count(db: &PgPool, sql: &str) -> i64 {
    sqlx::query_scalar(sql).fetch_one(db).await.unwrap()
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

// ================================================================== task 16: instance row and health

async fn storage_json(app: &TestApp, admin: &Session, path: &str) -> serde_json::Value {
    let r = app.get(admin, path).await;
    assert_eq!(r.status(), 200, "{}", r.text().await.unwrap());
    r.json().await.unwrap()
}

async fn cluster_obj(app: &TestApp, admin: &Session) -> serde_json::Value {
    storage_json(app, admin, "/v1/admin/storage").await["cluster"].clone()
}

/// A forged live row for another instance.
async fn fake_instance(
    db: &PgPool,
    seen_ago_s: f64,
    roles: &[&str],
    panics: i64,
    pid: Option<i32>,
) -> Uuid {
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO api_instances (id, started_at, last_seen_at, version, roles, job_panics, leader_pid)
         VALUES ($1, now(), clock_timestamp() - make_interval(secs => $2::float8), 'test', $3::text[], $4, $5)",
    )
    .bind(id)
    .bind(seen_ago_s)
    .bind(roles)
    .bind(panics)
    .bind(pid)
    .execute(db)
    .await
    .unwrap();
    id
}

type InstanceRow = (
    Vec<String>,
    Option<f64>,
    Option<i32>,
    i64,
    Option<Vec<u8>>,
    Option<Vec<u8>>,
);

async fn instance_row(db: &PgPool, id: Uuid) -> Option<InstanceRow> {
    sqlx::query_as(
        "SELECT roles, extract(epoch FROM maintenance_since)::float8, leader_pid, job_panics,
                config_fp, key_check FROM api_instances WHERE id = $1",
    )
    .bind(id)
    .fetch_optional(db)
    .await
    .unwrap()
}

/// The instance row (the single writer) lists the roles held, `maintenance_since` is the
/// acquisition time (database time) and survives the 15 s upserts, a demotion clears both, and
/// the next acquisition writes a later `maintenance_since`.
#[tokio::test]
async fn the_instance_row_carries_roles_and_maintenance_since() {
    let app = pg_app().await;
    let b_state = second_state(&app);
    let a = Node::up(&app.state, fast(&app)).await;
    a.wait_roles().await;
    let b = Node::up(&b_state, fast(&app)).await;
    let (ia, ib) = (a.status.bus().instance(), b.status.bus().instance());
    wait_for("A's row lists both roles", async || {
        instance_row(&app.db, ia)
            .await
            .is_some_and(|r| r.0 == ["engine", "maintenance"] && r.1.is_some())
    })
    .await;
    let row_b = instance_row(&app.db, ib).await.unwrap();
    assert!(row_b.0.is_empty() && row_b.1.is_none(), "{row_b:?}");
    let since1 = instance_row(&app.db, ia).await.unwrap().1.unwrap();
    let mem = a.status.maintenance_since().unwrap() as f64 / 1e6;
    assert!(
        (mem - since1).abs() < 1e-3,
        "the row has the in-memory acquisition time"
    );
    // Several upserts later `maintenance_since` is the same.
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(instance_row(&app.db, ia).await.unwrap().1.unwrap(), since1);
    // Kill A's leader session: A demotes (its row stops listing the roles at once). Either A
    // (reconnecting) or B takes the roles; the holder's row has a later `maintenance_since`
    // and the other row lists nothing.
    sqlx::query("SELECT pg_terminate_backend($1)")
        .bind(a.status.leader_pid().unwrap())
        .execute(&app.db)
        .await
        .unwrap();
    let (sa, sb) = (a.status.clone(), b.status.clone());
    wait_for("a later tenure is recorded", async || {
        let holder = if sa.holds(Role::Maintenance) && sa.demotions() >= 1 {
            Some(ia)
        } else if sb.holds(Role::Maintenance) {
            Some(ib)
        } else {
            None
        };
        match holder {
            Some(h) => instance_row(&app.db, h)
                .await
                .is_some_and(|r| r.0.len() == 2 && r.1.is_some_and(|t| t > since1)),
            None => false,
        }
    })
    .await;
    let (sa, sb) = (a.status.clone(), b.status.clone());
    wait_for(
        "the holder lists the roles, the other row is empty",
        async || {
            let (holder, other) = if sa.holds(Role::Maintenance) {
                (ia, ib)
            } else if sb.holds(Role::Maintenance) {
                (ib, ia)
            } else {
                return false;
            };
            let (Some(h), Some(o)) = (
                instance_row(&app.db, holder).await,
                instance_row(&app.db, other).await,
            ) else {
                return false;
            };
            h.0 == ["engine", "maintenance"] && o.0.is_empty() && o.1.is_none()
        },
    )
    .await;
    a.stop().await;
    b.stop().await;
    // Shutdown removes the row.
    assert!(instance_row(&app.db, ia).await.is_none());
}

/// The summed counter: this process's own counter plus the other rows seen within 60 s. A row
/// last seen 100 s ago does not count.
#[tokio::test]
async fn the_panic_counter_is_summed_over_live_rows() {
    let app = pg_app().await;
    let admin = app.login_as(P1, &[csl_contracts::api::Role::Admin]).await;
    let a = Node::up(&app.state, fast(&app)).await;
    let own = csl_api::maintenance::job_panics() as i64;
    let mut seen = None;
    fake_instance(&app.db, 5.0, &[], 3, None).await;
    fake_instance(&app.db, 50.0, &[], 4, None).await;
    fake_instance(&app.db, 100.0, &[], 1000, None).await;
    for path in ["/v1/admin/storage", "/v1/monitor/storage"] {
        let v = storage_json(&app, &admin, path).await;
        let n = v["maintenance_job_panics"].as_i64().unwrap();
        assert_eq!(n, own + 7, "{path}");
        seen = Some(v);
    }
    assert!(seen.unwrap()["cluster"].is_object());
    a.stop().await;
}

/// `single` mode: no `cluster` object at all, and the panic counter is the local one.
#[tokio::test]
async fn single_mode_has_no_cluster_object() {
    let app = TestApp::spawn().await;
    let admin = app.login_as(P1, &[csl_contracts::api::Role::Admin]).await;
    sqlx::query("INSERT INTO api_instances (id, started_at, last_seen_at, version, job_panics) VALUES ($1, now(), now(), 't', 99)")
        .bind(Uuid::new_v4())
        .execute(&app.db)
        .await
        .unwrap();
    for path in ["/v1/admin/storage", "/v1/monitor/storage"] {
        let v = storage_json(&app, &admin, path).await;
        assert!(v.get("cluster").is_none(), "{path}: {v}");
        assert_eq!(
            v["maintenance_job_panics"].as_u64().unwrap(),
            csl_api::maintenance::job_panics()
        );
    }
}

/// The values of the `cluster` object: live instances (60 s), leader presence by lock holder,
/// stats age, queue usage, and the same object on both endpoints.
#[tokio::test]
async fn the_cluster_object_reports_the_cluster() {
    let app = pg_app().await;
    let admin = app.login_as(P1, &[csl_contracts::api::Role::Admin]).await;
    let a = Node::up(&app.state, fast(&app)).await;
    a.wait_roles().await;
    let ia = a.status.bus().instance();
    wait_for("A's row lists the roles", async || {
        instance_row(&app.db, ia)
            .await
            .is_some_and(|r| r.0.len() == 2)
    })
    .await;
    fake_instance(&app.db, 50.0, &[], 0, None).await; // live (50 s)
    fake_instance(&app.db, 70.0, &[], 0, None).await; // not live (70 s)
    let usage = || async {
        let u: f64 = sqlx::query_scalar("SELECT pg_notification_queue_usage()")
            .fetch_one(&app.db)
            .await
            .unwrap();
        (u * 1_000_000.0).ceil() as u64
    };
    let ppm_before = usage().await;
    let c = cluster_obj(&app, &admin).await;
    let ppm_after = usage().await;
    assert_eq!(c["live_instances"], 2, "{c}");
    assert_eq!(c["engine_leader_present"], true);
    assert_eq!(c["maintenance_leader_present"], true);
    assert_eq!(c["config_mismatch"], false);
    // R105-06: the queue is server-wide (parallel tests fill it a little), so the reported ppm
    // is bracketed by a reading just before and one just after the request (rounded up, as
    // `health.rs` does); a constant 0 or a wrong scale factor fails. The queue is not
    // drained by readers, but the two readings may differ by concurrent notifies: allow
    // the reading to fall between min and max of both, with the pg page granularity slack.
    let reported = c["notify_queue_ppm"].as_u64().expect("notify_queue_ppm");
    let (lo, hi) = (ppm_before.min(ppm_after), ppm_before.max(ppm_after));
    assert!(
        reported + 1 >= lo.saturating_sub(1) && reported <= hi + 1,
        "reported {reported} ppm outside the readings {ppm_before}..{ppm_after}: {c}"
    );
    assert!(
        c.get("engine_stats_age_s").is_none(),
        "no stats row yet: {c}"
    );
    // A stats row 30 s old.
    sqlx::query(
        "INSERT INTO engine_stats_snapshots (id, stats, written_at)
         VALUES (1, '{}', clock_timestamp() - interval '30 seconds')",
    )
    .execute(&app.db)
    .await
    .unwrap();
    let c = cluster_obj(&app, &admin).await;
    let age = c["engine_stats_age_s"].as_u64().unwrap();
    assert!((30..40).contains(&age), "{c}");
    // Both endpoints serve the same object.
    let m = storage_json(&app, &admin, "/v1/monitor/storage").await;
    assert_eq!(m["cluster"]["live_instances"], 2);
    assert_eq!(m["cluster"]["engine_leader_present"], true);
    a.stop().await;
    // A stopped instance deleted its row; no leader remains.
    let c = cluster_obj(&app, &admin).await;
    assert_eq!(c["engine_leader_present"], false);
    assert_eq!(c["maintenance_leader_present"], false);
}

/// RE-16: a lock held by a squatter, or a row whose pid does not hold the lock, is not a leader.
#[tokio::test]
async fn a_squatter_is_not_a_present_leader() {
    let app = pg_app().await;
    let admin = app.login_as(P1, &[csl_contracts::api::Role::Admin]).await;
    // A foreign session holds the engine lock before any instance starts.
    let mut squatter = raw_conn(&app, "squatter").await;
    let spid = backend_pid(&mut squatter).await;
    assert!(
        sqlx::query_scalar::<_, bool>("SELECT pg_try_advisory_lock($1)")
            .bind(LOCK_ENGINE)
            .fetch_one(&mut squatter)
            .await
            .unwrap()
    );
    let a = Node::up(&app.state, fast(&app)).await;
    let s = a.status.clone();
    wait_for("A holds maintenance only", async || {
        s.holds(Role::Maintenance)
    })
    .await;
    assert!(!a.status.holds(Role::Engine));
    wait_for("the row lists maintenance", async || {
        instance_row(&app.db, a.status.bus().instance())
            .await
            .is_some_and(|r| r.0 == ["maintenance"])
    })
    .await;
    let c = cluster_obj(&app, &admin).await;
    assert_eq!(c["engine_leader_present"], false, "a squatter: {c}");
    assert_eq!(c["maintenance_leader_present"], true);
    // A row that lists the engine role with a pid that does not hold the lock.
    let other_pid = a.status.leader_pid().unwrap();
    fake_instance(&app.db, 1.0, &["engine"], 0, Some(other_pid)).await;
    let c = cluster_obj(&app, &admin).await;
    assert_eq!(
        c["engine_leader_present"], false,
        "pid holds no engine lock: {c}"
    );
    // A row that lists no role does not make a leader even with the lock holder's pid.
    fake_instance(&app.db, 1.0, &[], 0, Some(spid)).await;
    let c = cluster_obj(&app, &admin).await;
    assert_eq!(c["engine_leader_present"], false);
    a.stop().await;
    drop(squatter);
}

/// Job ages (Decision 5): a job without a row has the leader's tenure as its age and is stale
/// after 3 x its interval; a job with a row has its own age; interval 0 is disabled; with no
/// maintenance leader and no rows there is no age.
#[tokio::test]
async fn job_ages_follow_the_leader_tenure_and_the_rows() {
    let app = TestApp::spawn_with(|c| {
        c.cluster_mode = ClusterMode::Postgres;
        c.maintenance.prune_every = Some(Duration::from_secs(10));
        c.maintenance.deletions_every = Some(Duration::from_secs(20));
        c.maintenance.retention_every = None;
        c.maintenance.upload_reaper_every = None;
    })
    .await;
    let admin = app.login_as(P1, &[csl_contracts::api::Role::Admin]).await;
    // No maintenance leader, no rows: no age, nothing stale, two disabled jobs.
    let c = cluster_obj(&app, &admin).await;
    assert!(c.get("oldest_job_age_s").is_none(), "{c}");
    assert_eq!(
        (c["stale_jobs"].as_u64(), c["disabled_jobs"].as_u64()),
        (Some(0), Some(2))
    );

    let mut cfg = fast(&app);
    cfg.instance_upsert = Duration::from_secs(3600); // the manual edits below stay
    let a = Node::up(&app.state, cfg).await;
    a.wait_roles().await;
    let ia = a.status.bus().instance();
    wait_for("the row lists maintenance", async || {
        instance_row(&app.db, ia)
            .await
            .is_some_and(|r| r.0.len() == 2 && r.1.is_some())
    })
    .await;
    let set_tenure = async |secs: i64| {
        sqlx::query(
            "UPDATE api_instances SET maintenance_since = clock_timestamp() - make_interval(secs => $2::float8)
              WHERE id = $1",
        )
        .bind(ia)
        .bind(secs as f64)
        .execute(&app.db)
        .await
        .unwrap();
    };
    // Tenure 5 s: prune (10 s) and pending deletions (20 s) have no row, none is stale.
    set_tenure(5).await;
    let c = cluster_obj(&app, &admin).await;
    assert!(
        (5..8).contains(&c["oldest_job_age_s"].as_u64().unwrap()),
        "{c}"
    );
    assert_eq!(c["stale_jobs"], 0);
    // Tenure 31 s: prune is stale (31 > 3 x 10), deletions are not (31 <= 60).
    set_tenure(31).await;
    let c = cluster_obj(&app, &admin).await;
    assert!(
        (31..35).contains(&c["oldest_job_age_s"].as_u64().unwrap()),
        "{c}"
    );
    assert_eq!(c["stale_jobs"], 1);
    // A row for prune a minute ago: prune uses it (60 s, stale); deletions keep the tenure.
    sqlx::query(
        "INSERT INTO maintenance_runs (job, last_success_at, instance_id)
         VALUES ('prune', clock_timestamp() - interval '60 seconds', $1)",
    )
    .bind(ia)
    .execute(&app.db)
    .await
    .unwrap();
    let c = cluster_obj(&app, &admin).await;
    assert!(
        (60..65).contains(&c["oldest_job_age_s"].as_u64().unwrap()),
        "{c}"
    );
    assert_eq!(c["stale_jobs"], 1);
    assert_eq!(c["disabled_jobs"], 2);
    // A fresh success: prune is healthy again, deletions (tenure 31 s) are within 60 s.
    sqlx::query(
        "UPDATE maintenance_runs SET last_success_at = clock_timestamp() WHERE job = 'prune'",
    )
    .execute(&app.db)
    .await
    .unwrap();
    let c = cluster_obj(&app, &admin).await;
    assert_eq!(c["stale_jobs"], 0, "{c}");
    a.stop().await;
}

/// A different configuration, or a different `CSL_SECRET_KEY`, on a second instance logs the
/// mismatch at `error`, names which check differs, and sets `config_mismatch`.
#[tokio::test]
async fn a_configuration_or_key_mismatch_is_logged_and_reported() {
    use csl_api::cluster::health::Identity;
    use csl_api::ratelimit::{IpNet, ProxyConfig};
    let (logs, _g) = capture_logs();
    let app = pg_app().await;
    let admin = app.login_as(P1, &[csl_contracts::api::Role::Admin]).await;
    let retention = csl_api::account::RetentionPolicy::default();
    let base = Identity::from_parts(&app.cfg, &ProxyConfig::default(), &retention);
    let cfg = |id: Identity| {
        let mut c = fast(&app);
        c.identity = Some(id);
        c.identity_check_interval = Duration::from_millis(150);
        c
    };

    // Same identity on two instances: quiet.
    let b_state = second_state(&app);
    let a = Node::up(&app.state, cfg(base.clone())).await;
    let b = Node::up(&b_state, cfg(base.clone())).await;
    tokio::time::sleep(Duration::from_millis(700)).await;
    assert_eq!(a.status.identity_mismatch_logs(), 0);
    assert_eq!(cluster_obj(&app, &admin).await["config_mismatch"], false);
    b.stop().await;

    // A different CSL_TRUSTED_PROXIES: config_fp differs.
    let proxies = ProxyConfig {
        trusted: vec![IpNet::parse("10.0.0.0/8").unwrap()],
        client_ip_header: None,
    };
    let other = Identity::from_parts(&app.cfg, &proxies, &retention);
    let c_state = second_state(&app);
    let c = Node::up(&c_state, cfg(other)).await;
    let s = a.status.clone();
    wait_for("A logs the configuration mismatch", async || {
        s.identity_mismatch_logs() >= 1
    })
    .await;
    assert!(logs.text().contains("config_fp"), "{}", logs.text());
    assert!(!logs.text().contains("key_check"), "{}", logs.text());
    assert_eq!(cluster_obj(&app, &admin).await["config_mismatch"], true);
    c.stop().await;

    // A different CSL_SECRET_KEY: key_check differs, config_fp does not.
    let mut other_cfg = app.cfg.clone();
    other_cfg.secret_key = [9u8; 32];
    let keyed = Identity::from_parts(&other_cfg, &ProxyConfig::default(), &retention);
    assert_eq!(keyed.config_fp, base.config_fp);
    let d_state = second_state(&app);
    let d = Node::up(&d_state, cfg(keyed)).await;
    wait_for("A logs the key mismatch", async || {
        logs.text().contains("key_check")
    })
    .await;
    assert_eq!(cluster_obj(&app, &admin).await["config_mismatch"], true);
    d.stop().await;
    a.stop().await;
}

// ================================================================== task 19: the age in `c`

/// A TCP relay between a component and PostgreSQL that can stop forwarding while keeping the
/// connections open.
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

/// Handlers that delegate to the real ones (with a scaled catch-up margin) and record the
/// windows of catch-up steps 2 and 3 once armed.
struct Rec {
    inner: StateHandlers,
    armed: AtomicBool,
    outbox_windows: std::sync::Mutex<Vec<i64>>,
    highlight_windows: std::sync::Mutex<Vec<i64>>,
}

impl Rec {
    fn new(state: &AppState, margin: Duration) -> Arc<Self> {
        Arc::new(Self {
            inner: StateHandlers::new(state.clone()).with_catch_up_margin(margin),
            armed: AtomicBool::new(false),
            outbox_windows: Default::default(),
            highlight_windows: Default::default(),
        })
    }
}

#[async_trait::async_trait]
impl Handlers for Rec {
    async fn rf(&self, f: &[Uuid]) -> Result<(), sqlx::Error> {
        self.inner.rf(f).await
    }
    async fn hl(&self, h: Uuid) -> Result<(), sqlx::Error> {
        self.inner.hl(h).await
    }
    async fn cq(&self, c: Uuid) -> Result<(), sqlx::Error> {
        self.inner.cq(c).await
    }
    async fn inbound(&self, o: i64) -> Result<(), sqlx::Error> {
        self.inner.inbound(o).await
    }
    async fn catch_up_revocations(&self) -> Result<(), sqlx::Error> {
        self.inner.catch_up_revocations().await
    }
    async fn catch_up_outbox(&self, w: i64) -> Result<(), sqlx::Error> {
        if self.armed.load(Ordering::SeqCst) {
            self.outbox_windows.lock().unwrap().push(w);
        }
        self.inner.catch_up_outbox(w).await
    }
    async fn catch_up_highlights(&self, w: i64) -> Result<(), sqlx::Error> {
        if self.armed.load(Ordering::SeqCst) {
            self.highlight_windows.lock().unwrap().push(w);
        }
        self.inner.catch_up_highlights(w).await
    }
    async fn listener_outage(&self) -> usize {
        self.inner.listener_outage().await
    }
}

/// Collect the `c` of every `hb` that `sender` sends, on a raw listener.
fn watch_hb_c(app: &TestApp, sender: Uuid) -> Arc<std::sync::Mutex<Vec<u64>>> {
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let (db, out) = (app.db.clone(), seen.clone());
    tokio::spawn(async move {
        let mut l = PgListener::connect_with(&db).await.unwrap();
        l.listen(CHANNEL).await.unwrap();
        while let Ok(n) = l.recv().await {
            let Ok(v) = serde_json::from_str::<serde_json::Value>(n.payload()) else {
                continue;
            };
            if v["k"] == "hb"
                && v["i"] == sender.to_string()
                && let Some(c) = v["c"].as_u64()
            {
                out.lock().unwrap().push(c);
            }
        }
    });
    seen
}

/// ADR-0018 task 19: the leader session of A is cut off (a relay stops forwarding) after a
/// `54000` re-run of an `in` and an `hl` on A, so A's flagged `hb` is late by much more than
/// the (scaled) catch-up margin. B, whose own echoes keep arriving, still delivers both once
/// that `hb` arrives, because the `hb` carries the age of the un-notified fact in `c` and B
/// widens its window by it. The age comes from database times only.
#[tokio::test]
async fn a_late_flagged_hb_carries_the_age_and_the_receiver_widens_its_window() {
    let app = pg_app().await;
    arm_schema(&app.db).await;
    let a_state = second_state(&app);
    let rel = relay().await;
    let margin = Duration::from_secs(1);

    // The owner of the highlight has a socket on B.
    let owner = app.login(P1).await;
    let mut sub = app.state.hub.subscribe(owner.user_id);

    // A: leader session through the relay, slow heartbeat (2 s), short statement timeout.
    let mut cfg_a = fast(&app);
    cfg_a.leader_url = via_relay(&app, &rel);
    cfg_a.hb_interval = Duration::from_secs(2);
    cfg_a.op_timeout = Duration::from_millis(500);
    cfg_a.echo_timeout = Duration::from_secs(4);
    cfg_a.connect_timeout = Duration::from_secs(1);
    let a = Node::start(
        &a_state,
        cfg_a,
        Arc::new(StateHandlers::new(a_state.clone())),
    )
    .await;
    wait_for("A holds the engine role", async || {
        a.status.holds(Role::Engine)
    })
    .await;
    let rec = Rec::new(&app.state, margin);
    let b = Node::start(&app.state, fast(&app), rec.clone()).await;
    b.wait_listening().await;
    let c_seen = watch_hb_c(&app, a.status.bus().instance());

    // `hl` and `in` of A commit through a 54000 re-run, without notifications.
    let hook = Arc::new(AtomicBool::new(false));
    {
        let hook = hook.clone();
        a_state
            .bus
            .pg()
            .unwrap()
            .set_test_hook(Some(Arc::new(move |m: &Message| match m {
                Message::Hl { .. } | Message::In { .. } if hook.load(Ordering::SeqCst) => {
                    Some(FAIL_54000.to_owned())
                }
                _ => None,
            })));
    }
    // Act right after one of A's ticks, so the next one (2 s later) is far away.
    let sent = a.status.hb_sent();
    wait_for("a tick of A", async || a.status.hb_sent() > sent).await;
    hook.store(true, Ordering::SeqCst);
    let ev = kill(2, Some("m"), P1, 76561198000000009);
    let h = highlight_for(P1, &[&ev], None);
    let created_ms = now_ms();
    let row =
        HighlightRow::from_highlight(&h, Some(owner.user_id.0), None, Uuid::new_v4(), created_ms);
    let o = a.status.fenced_highlight(row).await.unwrap();
    assert!(o.inserted && o.rerun_without_notification, "{o:?}");
    let outbox: i64 = a_state
        .bus
        .transact(&a_state.db, async |tx, n| -> Result<i64, sqlx::Error> {
            let id: i64 = sqlx::query_scalar(
                "INSERT INTO realtime_outbox (server_id, secret_epoch, seqs)
                 VALUES (gen_random_uuid(), 0, '{}') RETURNING id",
            )
            .fetch_one(&mut **tx)
            .await?;
            n.send(tx, Message::In { outbox: id }).await?;
            Ok(id)
        })
        .await
        .unwrap();
    hook.store(false, Ordering::SeqCst);
    assert_eq!(a_state.bus.stats().full_queue_reruns(), 2);
    assert!(a_state.bus.pg().unwrap().catch_up_flag());
    let created_us: i64 = sqlx::query_scalar(
        "SELECT (extract(epoch FROM created_at) * 1000000)::bigint FROM realtime_outbox WHERE id = $1",
    )
    .bind(outbox)
    .fetch_one(&app.db)
    .await
    .unwrap();
    rec.armed.store(true, Ordering::SeqCst);
    let flagged_before = b.status.flagged_hb_seen();

    // Cut A's leader session off before its next tick; keep it cut for a while.
    rel.paused.store(true, Ordering::SeqCst);
    let s = a.status.clone();
    wait_for("A's leader session fails", async || s.demotions() >= 1).await;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert!(
        c_seen.lock().unwrap().is_empty(),
        "no flagged hb went out while the session was cut"
    );
    assert_eq!(b.status.flagged_hb_seen(), flagged_before);
    rel.paused.store(false, Ordering::SeqCst);

    // B delivers the highlight to the owner's socket (the only path: A sent no `hl`).
    let mut got = false;
    let end = Instant::now() + Duration::from_secs(20);
    while !got && Instant::now() < end {
        if let Ok(Some(csl_contracts::realtime::ServerMessage::HighlightDetected { highlight })) =
            tokio::time::timeout(Duration::from_millis(200), sub.rx.recv()).await
        {
            got = highlight.id.0 == h.id.0;
        }
    }
    assert!(got, "B delivered the highlight of A's re-run");

    // The flagged hb carried the age: more than the 2 s tick plus the cut, at most 600.
    let c = *c_seen
        .lock()
        .unwrap()
        .first()
        .expect("a flagged hb was sent");
    assert!((4..=600).contains(&c), "c = {c}");
    // B's step 3 and step 2 windows, widened by `c`, start before the facts (margin 1 s
    // included); without the age they would start about `c` seconds later than that.
    wait_for("B's step 2 covers the outbox row", async || {
        rec.outbox_windows
            .lock()
            .unwrap()
            .iter()
            .any(|w| *w - 1_000_000 <= created_us)
    })
    .await;
    assert!(
        rec.highlight_windows
            .lock()
            .unwrap()
            .iter()
            .any(|w| (*w - 1_000_000) / 1000 <= created_ms),
        "step 3 covers the highlight"
    );
    // And the run that did it records the widened window: the pending value was `t_lost - c`.
    let st = b.status.clone();
    wait_for("the run with the widened window completes", async || {
        st.runs()
            .iter()
            .any(|r| r.window_start_us <= created_us + 1_000_000 && r.started_us > created_us)
    })
    .await;
    a.stop().await;
    b.stop().await;
}

/// A flag raised before any lease statement has succeeded has an unknown anchor: the first
/// flagged `hb` carries 600.
#[tokio::test]
async fn an_unknown_anchor_sends_600() {
    let app = pg_app().await;
    arm_schema(&app.db).await;
    let rel = relay().await;
    rel.paused.store(true, Ordering::SeqCst); // the leader session cannot connect at all
    let mut cfg = fast(&app);
    cfg.leader_url = via_relay(&app, &rel);
    cfg.connect_timeout = Duration::from_millis(500);
    let a = Node::plain(&app.state, cfg).await;
    let c_seen = watch_hb_c(&app, a.status.bus().instance());
    assert_eq!(a.status.leader_sessions(), 0, "no session yet");
    app.state
        .bus
        .pg()
        .unwrap()
        .set_test_hook(Some(Arc::new(|m: &Message| {
            matches!(m, Message::Cq { .. }).then(|| FAIL_54000.to_owned())
        })));
    app.state
        .bus
        .transact(&app.db, async |tx, n| -> Result<(), sqlx::Error> {
            n.send(
                tx,
                Message::Cq {
                    clip: Uuid::new_v4(),
                },
            )
            .await
        })
        .await
        .unwrap();
    assert!(app.state.bus.pg().unwrap().catch_up_flag());
    rel.paused.store(false, Ordering::SeqCst);
    wait_for("the flagged hb", async || {
        !c_seen.lock().unwrap().is_empty()
    })
    .await;
    assert_eq!(c_seen.lock().unwrap()[0], 600);
    wait_for("the flag clears", async || {
        !app.state.bus.pg().unwrap().catch_up_flag()
    })
    .await;
    // The next facts, raised while the session works, carry a small age.
    app.state
        .bus
        .transact(&app.db, async |tx, n| -> Result<(), sqlx::Error> {
            n.send(
                tx,
                Message::Cq {
                    clip: Uuid::new_v4(),
                },
            )
            .await
        })
        .await
        .unwrap();
    wait_for("the second flagged hb", async || {
        c_seen.lock().unwrap().len() >= 2
    })
    .await;
    let c2 = c_seen.lock().unwrap()[1];
    assert!((1..=5).contains(&c2), "c = {c2}");
    a.stop().await;
}

/// A spoofed `hb` with a huge `c` is clamped to the 600 s outbox lifetime: the next run's window
/// starts 600 s before `t_lost`, not further back, and an `hb` with `c = 3` widens by 3 s.
#[tokio::test]
async fn a_spoofed_c_is_clamped_and_a_small_c_widens_by_its_value() {
    let app = pg_app().await;
    let a = Node::plain(&app.state, fast(&app)).await;
    a.wait_listening().await;
    let s = a.status.clone();
    let spoof = async |c: u32| {
        wait_for("no loss pending", async || s.pending_loss().is_none()).await;
        let runs = s.runs().len();
        let before = s.t_lost();
        app.state
            .bus
            .pg()
            .unwrap()
            .send_standalone(
                &app.db,
                Message::Hb {
                    instance: Uuid::new_v4(),
                    n: 1,
                    catch_up: c,
                },
            )
            .await
            .unwrap();
        wait_for("the run", async || s.runs().len() > runs).await;
        (before, s.runs().last().unwrap().window_start_us)
    };
    let (before, window) = spoof(600_000).await;
    let widened = before - window;
    // `before` is read slightly before the receipt; t_lost moves by echoes, only forwards.
    assert!(
        (600_000_000 - 2_000_000..=600_000_000 + 1_000).contains(&widened),
        "widened by {widened} us"
    );
    let (before, window) = spoof(3).await;
    let widened = before - window;
    assert!(
        (1_000_000..=3_000_000 + 1_000).contains(&widened),
        "widened by {widened} us"
    );
    // A flag-only sender (c = 1) widens by one second.
    let (before, window) = spoof(1).await;
    assert!(before - window <= 1_001_000, "{}", before - window);
    a.stop().await;
}

// ================================================================== task 21: delivered-here set

/// A statement-level trigger that logs every `UPDATE highlights` statement, rows or not, so a
/// no-op `UPDATE` is counted too.
async fn log_highlight_updates(db: &PgPool) {
    for sql in [
        "CREATE TABLE hl_update_log (at timestamptz DEFAULT clock_timestamp())",
        "CREATE FUNCTION hl_update_logger() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN
             INSERT INTO hl_update_log DEFAULT VALUES; RETURN NULL; END $$",
        "CREATE TRIGGER hl_update_trg AFTER UPDATE ON highlights
             FOR EACH STATEMENT EXECUTE FUNCTION hl_update_logger()",
    ] {
        sqlx::query(sql).execute(db).await.unwrap();
    }
}

async fn force_catch_up_runs(s: &Arc<ClusterStatus>, runs: u64) {
    for _ in 0..runs {
        let done = s.catch_up_completed();
        s.report_loss();
        wait_for("a catch-up run", async || s.catch_up_completed() > done).await;
    }
}

fn highlights_in(msgs: &[csl_contracts::realtime::ServerMessage], id: Uuid) -> usize {
    msgs.iter()
        .filter(|m| {
            matches!(m, csl_contracts::realtime::ServerMessage::HighlightDetected { highlight }
                if highlight.id.0 == id)
        })
        .count()
}

fn drain_now(sub: &mut csl_api::hub::Subscription) -> Vec<csl_contracts::realtime::ServerMessage> {
    let mut v = Vec::new();
    while let Ok(m) = sub.rx.try_recv() {
        v.push(m);
    }
    v
}

/// During a listener-only outage (a catch-up run every interval) a highlight committed at its
/// start reaches the owner's socket exactly once and the `delivered` update runs once; a second
/// socket that connects later gets it once from the next run; a spoofed `hl` and a spoofed `hb`
/// with `c = 600` send nothing to a connection that has it.
#[tokio::test]
async fn a_highlight_reaches_each_connection_once_across_many_catch_up_runs() {
    let app = pg_app().await;
    log_highlight_updates(&app.db).await;
    let owner = app.login(P1).await;
    let mut s1 = app.state.hub.subscribe(owner.user_id);
    let h = Arc::new(StateHandlers::new(app.state.clone()));
    let a = Node::start(&app.state, fast(&app), h.clone()).await;
    a.wait_listening().await;
    let st = a.status.clone();

    // The highlight is committed without a notification (a re-run, a lost `hl`).
    let ev = kill(2, Some("m"), P1, 76561198000000009);
    let hl = highlight_for(P1, &[&ev], None);
    store_server_highlight(&app, &hl).await;
    let id = hl.id.0;

    // About twelve catch-up runs.
    force_catch_up_runs(&st, 12).await;
    let got = drain_now(&mut s1);
    assert_eq!(highlights_in(&got, id), 1, "exactly once: {got:?}");
    assert_eq!(
        count(&app.db, "SELECT count(*) FROM hl_update_log").await,
        1,
        "the delivered update ran once"
    );
    assert_eq!(
        count(
            &app.db,
            &format!("SELECT count(*) FROM highlights WHERE id = '{id}' AND status = 'delivered'")
        )
        .await,
        1
    );
    assert_eq!(h.delivered_len(), 1);

    // A second socket of the user, connected after the delivery, gets it once.
    let mut s2 = app.state.hub.subscribe(owner.user_id);
    force_catch_up_runs(&st, 3).await;
    let (g1, g2) = (drain_now(&mut s1), drain_now(&mut s2));
    assert_eq!(
        highlights_in(&g1, id),
        0,
        "the first socket is not served again"
    );
    assert_eq!(
        highlights_in(&g2, id),
        1,
        "the new socket gets it once: {g2:?}"
    );
    assert_eq!(h.delivered_len(), 2);
    assert_eq!(
        count(&app.db, "SELECT count(*) FROM hl_update_log").await,
        2
    );

    // A spoofed `hl` for the same highlight: nothing, and no update.
    let bus = app.state.bus.pg().unwrap().clone();
    bus.send_standalone(&app.db, Message::Hl { highlight: id })
        .await
        .unwrap();
    // A spoofed `hb` with `c = 600`: one run over the whole window, nothing re-sent.
    let done = st.catch_up_completed();
    bus.send_standalone(
        &app.db,
        Message::Hb {
            instance: Uuid::new_v4(),
            n: 1,
            catch_up: 600,
        },
    )
    .await
    .unwrap();
    wait_for("the spoofed run", async || st.catch_up_completed() > done).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(drain_now(&mut s1).is_empty());
    assert!(drain_now(&mut s2).is_empty());
    assert_eq!(
        count(&app.db, "SELECT count(*) FROM hl_update_log").await,
        2
    );
    a.stop().await;
}

/// The `hl` handler records its pairs too: a highlight delivered by `hl` is not re-sent by the
/// catch-up runs that follow, and an entry goes with its connection and after its lifetime.
#[tokio::test]
async fn pairs_are_recorded_by_hl_and_dropped_with_the_connection_and_after_the_lifetime() {
    let app = pg_app().await;
    let owner = app.login(P1).await;
    let mut s1 = app.state.hub.subscribe(owner.user_id);
    let s2 = app.state.hub.subscribe(owner.user_id);
    let h = Arc::new(StateHandlers::new(app.state.clone()));
    let a = Node::start(&app.state, fast(&app), h.clone()).await;
    a.wait_listening().await;
    let ev = kill(2, Some("m"), P1, 76561198000000009);
    let hl = highlight_for(P1, &[&ev], None);
    store_server_highlight(&app, &hl).await;
    let id = hl.id.0;
    app.state
        .bus
        .pg()
        .unwrap()
        .send_standalone(&app.db, Message::Hl { highlight: id })
        .await
        .unwrap();
    let st = a.status.clone();
    wait_for("the hl handler recorded both connections", async || {
        h.delivered_len() == 2
    })
    .await;
    assert_eq!(highlights_in(&drain_now(&mut s1), id), 1);
    force_catch_up_runs(&st, 3).await;
    assert!(drain_now(&mut s1).is_empty(), "catch-up does not repeat it");

    // Closing a connection drops its entry.
    app.state.hub.unsubscribe(owner.user_id, s2.id);
    assert_eq!(h.delivered_len(), 1);
    // An entry older than the lifetime is dropped (injected clock), so it can never cause a
    // re-send: both delivery paths ignore rows older than 5 min.
    h.prune_delivered_at(Instant::now() + Duration::from_secs(6 * 60 + 1));
    assert_eq!(h.delivered_len(), 0);
    a.stop().await;
}
