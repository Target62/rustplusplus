//! Agent 11, review T2.105 of ADR-0018 phase 2b (T2.104): demonstrations of the findings
//! R105-nn in `docs/reviews/review-2026-12-07-adr0018-phase2b.md`.
//!
//! Every test here is `#[ignore]`d: each one asserts the behaviour the ADR requires and **fails
//! against the reviewed code** (`3e6e406`). The fix for a finding removes the `#[ignore]` of its
//! test. Run them with `cargo test -p csl-api --test adr0018_review_t2105 -- --ignored`.
//!
//! The harness is a trimmed copy of `adr0018_phase2b_engine.rs` (own fresh database per test,
//! timings scaled through `ClusterConfig` and `DriverConfig`).
mod common;

use common::*;
use csl_api::cluster::engine::{DriverConfig, EngineDriver};
use csl_api::cluster::handlers::StateHandlers;
use csl_api::cluster::leader::Role;
use csl_api::cluster::{Cluster, ClusterConfig, ClusterStatus};
use csl_api::config::ClusterMode;
use csl_api::highlights::EngineSink;
use csl_contracts::api::Role as UserRole;
use csl_contracts::ids::ServerId;
use csl_contracts::telemetry::{TelemetryEvent, TelemetryEventKind};
use sqlx::{Connection, PgConnection, PgPool};
use std::sync::Arc;
use std::time::{Duration, Instant};

const P1: u64 = 76561198000000001;
const P2: u64 = 76561198000000002;
const P3: u64 = 76561198000000003;
const P4: u64 = 76561198000000004;

// ------------------------------------------------------------------ harness

async fn wait_for(what: &str, mut cond: impl AsyncFnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !cond().await {
        assert!(Instant::now() < deadline, "timed out waiting for: {what}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn fast(app: &TestApp) -> ClusterConfig {
    let mut c = ClusterConfig::new(app.cfg.session_url());
    c.hb_interval = Duration::from_millis(100);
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

fn driver_cfg() -> DriverConfig {
    DriverConfig {
        tick: Duration::from_millis(100),
        snapshot_every: Duration::from_millis(300),
        fast_feed: Duration::from_millis(200),
        stats_refresh: Duration::from_millis(100),
        restore_retry: Duration::from_millis(100),
    }
}

fn new_sink(db: &PgPool) -> Arc<EngineSink> {
    Arc::new(
        EngineSink::new(db.clone(), csl_highlights::EngineConfig::default())
            .unwrap()
            .with_stats_delay(Duration::ZERO)
            .with_cluster(),
    )
}

/// An app in `postgres` mode whose sink is the real passive [`EngineSink`].
async fn engine_app() -> (TestApp, Arc<EngineSink>) {
    let cell: Arc<std::sync::Mutex<Option<Arc<EngineSink>>>> = Arc::default();
    let c2 = cell.clone();
    let app = TestApp::spawn_full(
        |c| c.cluster_mode = ClusterMode::Postgres,
        None,
        Some(Box::new(move |db| {
            let s = new_sink(db);
            *c2.lock().unwrap() = Some(s.clone());
            s
        })),
    )
    .await;
    let sink = cell.lock().unwrap().take().unwrap();
    (app, sink)
}

struct Inst {
    cluster: Cluster,
    status: Arc<ClusterStatus>,
    driver: Arc<EngineDriver>,
}

impl Inst {
    async fn start(app: &TestApp, sink: Arc<EngineSink>) -> Inst {
        let state = &app.state;
        let bus = state.bus.pg().expect("postgres state").clone();
        let handlers = Arc::new(StateHandlers::new(state.clone()));
        let cluster = Cluster::start(fast(app), state.db.clone(), bus, handlers)
            .await
            .expect("cluster starts");
        let status = cluster.status();
        assert!(state.install_cluster(status.clone()));
        let driver = EngineDriver::start_with(state, sink, status.clone(), driver_cfg());
        Inst {
            cluster,
            status,
            driver,
        }
    }

    async fn stop(self) {
        self.driver.shutdown(Duration::from_secs(5)).await;
        self.cluster.shutdown().await;
    }
}

fn at(mut e: TelemetryEvent, t: i64, round: Option<u32>) -> TelemetryEvent {
    e.occurred_at = t;
    e.round = round;
    e
}

async fn count(db: &PgPool, sql: &str) -> i64 {
    sqlx::query_scalar(sql).fetch_one(db).await.unwrap()
}

async fn raw(app: &TestApp) -> PgConnection {
    PgConnection::connect(&app.cfg.database_url).await.unwrap()
}

// ================================================================== R105-01

/// R105-01 (blocker). `ClusterStatus` declares `inject_leader_panic` under
/// `#[cfg(debug_assertions)]`, but `Cluster::start` initialises it unconditionally
/// (`runtime.rs:2622`), so the release build of `csl-api` does not compile
/// (`error[E0560]: struct ClusterStatus has no field named inject_leader_panic`). Every test
/// and `cargo clippy` run in the debug profile, so nothing in the suite notices; the production
/// image (`services/api/Dockerfile`: `cargo build --release --locked -p csl-api`) cannot be
/// built. This test runs `cargo check --release` on the library in its own target directory
/// (slow on a cold cache).
#[ignore = "R105-01: the release build of csl-api does not compile"]
#[test]
fn r105_01_the_release_build_of_csl_api_compiles() {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned());
    let target = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("r105-01-release");
    let out = std::process::Command::new(cargo)
        .args(["check", "--release", "--locked", "-p", "csl-api", "--lib"])
        .arg("--target-dir")
        .arg(&target)
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .expect("run cargo");
    let stderr = String::from_utf8_lossy(&out.stderr);
    let errors: Vec<&str> = stderr.lines().filter(|l| l.starts_with("error")).collect();
    assert!(
        out.status.success(),
        "`cargo check --release -p csl-api` fails: {errors:#?}"
    );
}

// ================================================================== R105-02

/// R105-02 (minor). The gap-free feed (RE-22, Decision 4) relies on "one server's outbox ids are
/// in commit order, and every lower id of S has committed or rolled back by the time X commits
/// (seq-guard row lock)". The seq-guard row is per `(server_id, secret_epoch)`, and ingest uses
/// the server's *current* epoch, so two batches of one server that straddle a secret rotation
/// lock different rows and are not serialised. A batch that took the lower outbox id can then
/// commit after one that took a higher id; once the leader has fed the higher id, the lower row
/// is at or below the watermark and is never fed (its `in` is ignored, `servers_behind` does not
/// list it): its events never reach the engine.
///
/// The test runs two ingest-shaped transactions by hand: T1 (epoch 1) takes the seq guard and
/// its outbox id and stays open for 1.5 s; T2 (epoch 2, the next batch after a rotation) runs
/// meanwhile. The ADR needs T2 to wait for T1 at the seq guard. It does not: it takes a higher
/// id and commits first, the leader's feed moves the watermark past T1's row, and T1's row,
/// committed afterwards, is never fed.
#[ignore = "R105-02: outbox ids of one server are not in commit order across an epoch change"]
#[tokio::test]
async fn r105_02_one_servers_outbox_ids_commit_in_order_across_a_secret_rotation() {
    let (app, sink) = engine_app().await;
    let admin = app.login_as(76561198000000099, &[UserRole::Admin]).await;
    let (sid, _secret) = app.register_server(&admin, "eu-1").await;

    /// `persist_batch`'s shape: the seq guard, then the outbox row as the last statement.
    async fn batch_upto_outbox(c: &mut PgConnection, sid: ServerId, epoch: i32) -> i64 {
        sqlx::query("BEGIN").execute(&mut *c).await.unwrap();
        sqlx::query("SET LOCAL lock_timeout = '10s'")
            .execute(&mut *c)
            .await
            .unwrap();
        csl_api::seqguard::check_and_record_batch(&mut *c, sid, epoch, &[1])
            .await
            .expect("seq guard");
        sqlx::query_scalar(
            "INSERT INTO realtime_outbox (server_id, secret_epoch, seqs, event_matches)
             VALUES ($1, $2, '{1}', '{NULL}') RETURNING id",
        )
        .bind(sid.0)
        .bind(epoch)
        .fetch_one(&mut *c)
        .await
        .unwrap()
    }

    sink.restore_for_tenure().await.unwrap();
    let mut t1 = raw(&app).await;
    let mut t2 = raw(&app).await;
    let low = batch_upto_outbox(&mut t1, sid, 1).await;
    let t1_committed = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let t2_task = {
        let t1_committed = t1_committed.clone();
        tokio::spawn(async move {
            let high = batch_upto_outbox(&mut t2, sid, 2).await;
            sqlx::query("COMMIT").execute(&mut t2).await.unwrap();
            (high, t1_committed.load(std::sync::atomic::Ordering::SeqCst))
        })
    };
    tokio::time::sleep(Duration::from_millis(1_500)).await;
    let mut fed_before_t1 = None;
    if t2_task.is_finished() {
        // The engine leader handles T2's `in` while T1 is still open.
        let high: i64 =
            sqlx::query_scalar("SELECT max(id) FROM realtime_outbox WHERE server_id = $1")
                .bind(sid.0)
                .fetch_one(&app.db)
                .await
                .unwrap();
        sink.feed_outbox(sid.0, Some(high)).await.unwrap();
        fed_before_t1 = Some(high);
    }
    t1_committed.store(true, std::sync::atomic::Ordering::SeqCst);
    sqlx::query("COMMIT").execute(&mut t1).await.unwrap();
    let (high, t1_done_first) = t2_task.await.unwrap();
    // T1's `in` (at or below the watermark if T2 was fed first), and catch-up's view.
    sink.feed_outbox(sid.0, Some(low)).await.unwrap();
    let behind = sink.servers_behind().await.unwrap();
    assert!(low < high, "T1 took the lower outbox id ({low} < {high})");
    assert!(
        t1_done_first,
        "T2 (epoch 2) committed outbox id {high} while T1 (epoch 1, id {low}) was still open: \
         the seq guard does not serialise one server's batches across epochs. The leader fed \
         up to {fed_before_t1:?} before T1 committed; T1's row is now at or below the \
         watermark and is never fed (servers behind: {behind:?})"
    );
}

// ================================================================== R105-03

/// R105-03 (minor). T2.103 item 4 / Decision 4: a snapshot row skipped as a row error "is
/// retried every flush and succeeds once that server's engine state no longer holds the bad
/// value". `take_snapshot_rows` marks every taken slot clean and `flush_snapshots` gives the
/// slots back (`mark_dirty`) only when the whole write *fails*; a row skipped inside a
/// successful batch stays clean, so it is written again only when new events dirty it. A server
/// that goes quiet after a skipped flush keeps its previous snapshot (or none) for good, and a
/// failover restores it from there.
///
/// Here the first snapshot of a server is rejected (a test trigger, SQLSTATE 22023), the
/// trigger is then removed, and no further event arrives: the next flushes never write it.
#[ignore = "R105-03: a skipped snapshot row is not retried at the next flush"]
#[tokio::test]
async fn r105_03_a_skipped_snapshot_row_is_retried_at_the_next_flush() {
    let (app, sink) = engine_app().await;
    let admin = app.login_as(76561198000000099, &[UserRole::Admin]).await;
    let (sid, secret) = app.register_server(&admin, "eu-1").await;
    let _owner = app.login(P1).await;
    for sql in [
        format!(
            "CREATE FUNCTION r105_poison() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN
                 IF NEW.server_id = '{}' THEN
                     RAISE EXCEPTION 'test: poison snapshot' USING ERRCODE = '22023';
                 END IF;
                 RETURN NEW; END $$",
            sid.0
        ),
        "CREATE TRIGGER r105_poison BEFORE INSERT OR UPDATE ON highlight_engine_snapshots
             FOR EACH ROW EXECUTE FUNCTION r105_poison()"
            .to_owned(),
    ] {
        sqlx::query(&sql).execute(&app.db).await.unwrap();
    }
    let a = Inst::start(&app, sink.clone()).await;
    wait_for("engine leader", async || {
        a.status.holds(Role::Engine) && sink.tenure_active()
    })
    .await;

    // A match start and a round start: engine state to snapshot, but nothing that finalizes
    // later (no highlight), so only new events could make the slot dirty again.
    let base = now_ms() - 3_000;
    let events = vec![
        at(
            match_started(
                1,
                "m1",
                &[("a", "Alpha", &[P1, P2]), ("b", "Bravo", &[P3, P4])],
            ),
            base,
            None,
        ),
        at(
            ev(2, Some("m1"), TelemetryEventKind::RoundStarted { round: 1 }),
            base + 100,
            Some(1),
        ),
    ];
    let r = app.send_batch(sid, &secret, &batch(sid, events)).await;
    assert_eq!(r.status(), 200);
    wait_for("the first flush is skipped as a row error", async || {
        a.status.fenced_row_errors() >= 1
    })
    .await;
    sqlx::query("DROP TRIGGER r105_poison ON highlight_engine_snapshots")
        .execute(&app.db)
        .await
        .unwrap();
    // Ten more snapshot periods.
    tokio::time::sleep(Duration::from_secs(3)).await;
    let rows = count(
        &app.db,
        &format!(
            "SELECT count(*) FROM highlight_engine_snapshots WHERE server_id = '{}'",
            sid.0
        ),
    )
    .await;
    let driver_tenures = a.driver.tenures();
    a.stop().await;
    assert_eq!(
        rows, 1,
        "the skipped snapshot was retried once the row was writable again \
         (tenures {driver_tenures}; the slot stayed clean after the skip)"
    );
}
