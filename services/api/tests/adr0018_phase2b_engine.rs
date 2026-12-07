//! ADR-0018 phase 2b, task 14 (T2.104 step 2): the engine leader. In `postgres` mode ingest does
//! not call the sink; the holder of `CSLLDENG` restores on acquisition, feeds its engines gap-free
//! from the outbox per server, ticks, writes fenced snapshots and the stats row, and publishes
//! highlights through the fenced transaction. Each test has its own database.
mod common;

use async_trait::async_trait;
use common::*;
use csl_api::cluster::engine::{DriverConfig, EngineDriver};
use csl_api::cluster::handlers::{Handlers, StateHandlers};
use csl_api::cluster::leader::Role;
use csl_api::cluster::{Cluster, ClusterConfig, ClusterStatus};
use csl_api::config::ClusterMode;
use csl_api::highlights::{EngineSink, HighlightSink};
use csl_api::state::AppState;
use csl_contracts::api::{Role as UserRole, TelemetryEngineStats};
use csl_contracts::ids::SteamId;
use csl_contracts::telemetry::{TelemetryEvent, TelemetryEventKind};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use uuid::Uuid;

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
        snapshot_every: Duration::from_millis(500),
        fast_feed: Duration::from_millis(200),
        stats_refresh: Duration::from_millis(100),
        restore_retry: Duration::from_millis(100),
    }
}

fn engine_cfg(max_event_age_ms: Option<i64>) -> csl_highlights::EngineConfig {
    let mut c = csl_highlights::EngineConfig::default();
    if let Some(v) = max_event_age_ms {
        c.ingest.max_event_age_ms = v;
        c.ingest.reorder_window_ms = 500;
        c.ingest.clock_grace_ms = 500;
    }
    c
}

fn new_sink(db: &sqlx::PgPool, max_age: Option<i64>, delay: Duration) -> Arc<EngineSink> {
    Arc::new(
        EngineSink::new(db.clone(), engine_cfg(max_age))
            .unwrap()
            .with_stats_delay(delay)
            .with_cluster(),
    )
}

/// An app in `postgres` mode whose sink is the real passive [`EngineSink`].
async fn engine_app(max_age: Option<i64>, delay: Duration) -> (TestApp, Arc<EngineSink>) {
    let cell: Arc<std::sync::Mutex<Option<Arc<EngineSink>>>> = Arc::default();
    let c2 = cell.clone();
    let app = TestApp::spawn_full(
        |c| {
            c.cluster_mode = ClusterMode::Postgres;
            c.highlight_tick = Duration::from_millis(100);
            c.highlight_snapshot_every = Duration::from_secs(1);
        },
        None,
        Some(Box::new(move |db| {
            let s = new_sink(db, max_age, delay);
            *c2.lock().unwrap() = Some(s.clone());
            s
        })),
    )
    .await;
    let sink = cell.lock().unwrap().take().unwrap();
    (app, sink)
}

/// One instance: the cluster runtime, its engine driver and its sink.
struct Inst {
    cluster: Cluster,
    status: Arc<ClusterStatus>,
    driver: Arc<EngineDriver>,
    sink: Arc<EngineSink>,
    state: AppState,
}

impl Inst {
    async fn start(
        state: &AppState,
        sink: Arc<EngineSink>,
        cfg: ClusterConfig,
        handlers: Arc<dyn Handlers>,
    ) -> Inst {
        Self::start_with(state, sink, cfg, handlers, driver_cfg()).await
    }

    async fn start_with(
        state: &AppState,
        sink: Arc<EngineSink>,
        cfg: ClusterConfig,
        handlers: Arc<dyn Handlers>,
        dcfg: DriverConfig,
    ) -> Inst {
        let bus = state.bus.pg().expect("postgres state").clone();
        let cluster = Cluster::start(cfg, state.db.clone(), bus, handlers)
            .await
            .expect("cluster starts");
        let status = cluster.status();
        assert!(state.install_cluster(status.clone()));
        let driver = EngineDriver::start_with(state, sink.clone(), status.clone(), dcfg);
        Inst {
            cluster,
            status,
            driver,
            sink,
            state: state.clone(),
        }
    }

    async fn plain(state: &AppState, sink: Arc<EngineSink>, cfg: ClusterConfig) -> Inst {
        let h = Arc::new(StateHandlers::new(state.clone()));
        Self::start(state, sink, cfg, h).await
    }

    /// A driver whose periodic snapshot flush never fires during the test (an hour): only the
    /// final fenced flush at the stop can write the snapshot row (deterministic).
    async fn plain_no_periodic_flush(
        state: &AppState,
        sink: Arc<EngineSink>,
        cfg: ClusterConfig,
    ) -> Inst {
        let h = Arc::new(StateHandlers::new(state.clone()));
        let dcfg = DriverConfig {
            snapshot_every: Duration::from_secs(3600),
            ..driver_cfg()
        };
        Self::start_with(state, sink, cfg, h, dcfg).await
    }

    /// The order of the real shutdown: the engine's last fenced flush, then the cluster.
    async fn stop(self) {
        self.driver.shutdown(Duration::from_secs(5)).await;
        self.cluster.shutdown().await;
    }
}

fn second_state(app: &TestApp, sink: Arc<EngineSink>) -> AppState {
    csl_api::build_state(
        app.cfg.clone(),
        app.db.clone(),
        app.state.store.clone(),
        sink,
    )
    .unwrap()
}

/// Delegates everything to [`StateHandlers`] but can drop the next `in`s.
struct DropIn {
    inner: StateHandlers,
    drop: AtomicU64,
}

#[async_trait]
impl Handlers for DropIn {
    async fn rf(&self, f: &[Uuid]) -> Result<(), sqlx::Error> {
        self.inner.rf(f).await
    }
    async fn hl(&self, h: Uuid) -> Result<(), sqlx::Error> {
        self.inner.hl(h).await
    }
    async fn cq(&self, c: Uuid) -> Result<(), sqlx::Error> {
        self.inner.cq(c).await
    }
    async fn inbound(&self, outbox: i64) -> Result<(), sqlx::Error> {
        if self
            .drop
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
            .is_ok()
        {
            return Ok(());
        }
        self.inner.inbound(outbox).await
    }
    async fn catch_up_revocations(&self) -> Result<(), sqlx::Error> {
        self.inner.catch_up_revocations().await
    }
    async fn catch_up_outbox(&self, w: i64) -> Result<(), sqlx::Error> {
        self.inner.catch_up_outbox(w).await
    }
    async fn catch_up_highlights(&self, w: i64) -> Result<(), sqlx::Error> {
        self.inner.catch_up_highlights(w).await
    }
    async fn catch_up_engine(&self) -> Result<(), sqlx::Error> {
        self.inner.catch_up_engine().await
    }
}

fn at(mut e: TelemetryEvent, t: i64, round: Option<u32>) -> TelemetryEvent {
    e.occurred_at = t;
    e.round = round;
    e
}

/// A 2v2 match, round 1, and two kills by P1 (seq 1..=4).
fn scenario(base: i64) -> Vec<TelemetryEvent> {
    vec![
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
        at(kill(3, Some("m1"), P1, P3), base + 1_000, Some(1)),
        at(kill(4, Some("m1"), P1, P4), base + 2_500, Some(1)),
    ]
}

/// A later event of the same server: its clock passes the highlight's window.
fn later(seq: u64, t: i64) -> TelemetryEvent {
    at(
        ev(
            seq,
            Some("m1"),
            TelemetryEventKind::PlayerConnected {
                player: SteamId(P2),
                display_name: None,
            },
        ),
        t,
        Some(1),
    )
}

async fn count(db: &sqlx::PgPool, sql: &str) -> i64 {
    sqlx::query_scalar(sql).fetch_one(db).await.unwrap()
}

async fn send(
    app: &TestApp,
    sid: csl_contracts::ids::ServerId,
    secret: &str,
    ev: Vec<TelemetryEvent>,
) {
    let r = app.send_batch(sid, secret, &batch(sid, ev)).await;
    assert_eq!(r.status(), 200, "{}", r.text().await.unwrap());
}

async fn engine_leader_of(a: &Inst, b: &Inst) -> bool {
    // Returns true when `a` holds the engine role (exactly one of them does).
    wait_for("an engine leader", async || {
        a.status.holds(Role::Engine) != b.status.holds(Role::Engine)
    })
    .await;
    a.status.holds(Role::Engine)
}

fn totals(s: &EngineSink) -> (u64, u64, u64) {
    let t = s.live_stats().unwrap().totals;
    (t.received, t.accepted, t.ignored_duplicate)
}

// ================================================================== the feed

/// Ingest does not call the sink in `postgres` mode; the leader feeds from the outbox, the
/// highlight is stored through the fenced transaction and reaches the owner's socket on this
/// instance (and the other instance's, through `hl`).
#[tokio::test]
async fn the_leader_detects_from_the_outbox_and_only_the_leader_runs_engines() {
    let (app, sink_a) = engine_app(None, Duration::ZERO).await;
    let sink_b = new_sink(&app.db, None, Duration::ZERO);
    let b_state = second_state(&app, sink_b.clone());
    let a = Inst::plain(&app.state, sink_a.clone(), fast(&app)).await;
    let b = Inst::plain(&b_state, sink_b.clone(), fast(&app)).await;
    let a_leads = engine_leader_of(&a, &b).await;
    let (leader, other) = if a_leads { (&a, &b) } else { (&b, &a) };

    let admin = app.login_as(76561198000000099, &[UserRole::Admin]).await;
    let (sid, secret) = app.register_server(&admin, "eu-1").await;
    let owner = app.login(P1).await;
    let mut on_a = app.state.hub.subscribe(owner.user_id);
    let mut on_b = b_state.hub.subscribe(owner.user_id);

    let base = now_ms() - 3_000;
    send(&app, sid, &secret, scenario(base)).await;
    wait_for("the leader fed the batch", async || {
        leader.sink.engine_count() == 1
    })
    .await;
    assert_eq!(other.sink.engine_count(), 0, "only the leader runs engines");
    assert_eq!(
        count(&app.db, "SELECT count(*) FROM highlights").await,
        0,
        "nothing final yet"
    );
    send(&app, sid, &secret, vec![later(5, base + 40_000)]).await;
    wait_for("the highlight is stored", async || {
        count(&app.db, "SELECT count(*) FROM highlights").await == 1
    })
    .await;
    // The `hl` reaches the owner's socket on both instances.
    wait_for("the owner's sockets got it", async || {
        on_a.rx.try_recv().is_ok() && on_b.rx.try_recv().is_ok()
    })
    .await;
    assert_eq!(other.sink.engine_count(), 0);
    a.stop().await;
    b.stop().await;
}

/// A dropped `in` is fed, in order, with the server's next batch; a hole in the ids (a rolled
/// back batch) leaves no gap.
#[tokio::test]
async fn a_dropped_in_is_fed_in_order_with_the_next_batch_and_a_hole_is_no_gap() {
    let (app, sink) = engine_app(None, Duration::ZERO).await;
    let handlers = Arc::new(DropIn {
        inner: StateHandlers::new(app.state.clone()),
        drop: AtomicU64::new(0),
    });
    let a = Inst::start(&app.state, sink.clone(), fast(&app), handlers.clone()).await;
    wait_for("leader", async || a.status.holds(Role::Engine)).await;
    wait_for("tenure", async || sink.tenure_active()).await;
    let admin = app.login_as(76561198000000099, &[UserRole::Admin]).await;
    let (sid, secret) = app.register_server(&admin, "eu-1").await;
    let _owner = app.login(P1).await;

    // The first batch's `in` is lost; ids 3 are burnt (rolled-back batches); the next batch
    // arrives and must bring the first with it, before itself.
    let base = now_ms() - 3_000;
    handlers.drop.store(1, Ordering::SeqCst);
    // Stop the 1 s fast feed and the catch-up from helping: they only run while the hb fails.
    send(&app, sid, &secret, scenario(base)).await;
    for _ in 0..3 {
        sqlx::query("SELECT nextval(pg_get_serial_sequence('realtime_outbox', 'id'))")
            .execute(&app.db)
            .await
            .unwrap();
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(sink.engine_count(), 0, "the dropped in fed nothing yet");
    send(&app, sid, &secret, vec![later(5, base + 40_000)]).await;
    wait_for("the highlight is stored", async || {
        count(&app.db, "SELECT count(*) FROM highlights").await == 1
    })
    .await;
    // The kills were fed before the later event: the highlight cites both.
    let kills: i64 = count(
        &app.db,
        "SELECT cardinality(event_ids)::bigint FROM highlights LIMIT 1",
    )
    .await;
    assert!(kills >= 2, "{kills} event ids");
    a.stop().await;
}

/// The feed is measured from `received_at`: a batch fed long after it was received (here by
/// catch-up, after the engine's 3 s age limit has passed on the leader's clock) is not dropped
/// as stale.
#[tokio::test]
async fn a_delayed_feed_uses_received_at_for_the_age_limit() {
    let (app, sink) = engine_app(Some(3_000), Duration::ZERO).await;
    let handlers = Arc::new(DropIn {
        inner: StateHandlers::new(app.state.clone()),
        drop: AtomicU64::new(0),
    });
    let a = Inst::start(&app.state, sink.clone(), fast(&app), handlers.clone()).await;
    wait_for("tenure", async || sink.tenure_active()).await;
    let admin = app.login_as(76561198000000099, &[UserRole::Admin]).await;
    let (sid, secret) = app.register_server(&admin, "eu-1").await;
    let _owner = app.login(P1).await;
    let base = now_ms() - 1_000;
    handlers.drop.store(1, Ordering::SeqCst);
    send(&app, sid, &secret, scenario(base)).await;
    tokio::time::sleep(Duration::from_millis(4_200)).await;
    assert_eq!(sink.engine_count(), 0);
    // Catch-up step 4 feeds the old row: received_at (not "now") is the reference.
    a.status.report_loss();
    wait_for("fed by catch-up", async || sink.engine_count() == 1).await;
    let t = sink.live_stats().unwrap().totals;
    assert_eq!(t.ignored_stale, 0, "{t:?}");
    assert!(t.accepted >= 4, "{t:?}");
    a.stop().await;
}

// ================================================================== restore and failover

/// A failover: the successor restores from the snapshot the old leader flushed at its
/// graceful stop, and the replay does not change the counters (RE-22).
#[tokio::test]
async fn a_restore_leaves_the_engine_counters_unchanged_and_the_old_leader_drops_its_engines() {
    let (app, sink_a) = engine_app(None, Duration::ZERO).await;
    let a = Inst::plain_no_periodic_flush(&app.state, sink_a.clone(), fast(&app)).await;
    wait_for("leader", async || a.status.holds(Role::Engine)).await;
    wait_for("tenure", async || sink_a.tenure_active()).await;
    let admin = app.login_as(76561198000000099, &[UserRole::Admin]).await;
    let (sid, secret) = app.register_server(&admin, "eu-1").await;
    let _owner = app.login(P1).await;
    let base = now_ms() - 3_000;
    send(&app, sid, &secret, scenario(base)).await;
    wait_for("fed", async || totals(&sink_a).0 >= 4).await;
    let before = totals(&sink_a);
    // R105-05: nothing but the final flush can write the snapshot (periodic flush: 1 h).
    assert_eq!(
        count(&app.db, "SELECT count(*) FROM highlight_engine_snapshots").await,
        0,
        "no periodic flush ran"
    );

    let sink_b = new_sink(&app.db, None, Duration::ZERO);
    let b_state = second_state(&app, sink_b.clone());
    let b = Inst::plain(&b_state, sink_b.clone(), fast(&app)).await;
    // The graceful stop flushes (fenced) and releases the roles.
    a.stop().await;
    assert_eq!(sink_a.engine_count(), 0, "dropped, not kept");
    assert_eq!(
        count(&app.db, "SELECT count(*) FROM highlight_engine_snapshots").await,
        1,
        "the last fenced flush"
    );
    wait_for("B restored", async || {
        b.status.holds(Role::Engine) && sink_b.tenure_active() && sink_b.engine_count() == 1
    })
    .await;
    assert_eq!(totals(&sink_b), before, "the replay is not counted");
    b.stop().await;
}

/// §12 item 5: in `postgres` mode the sink writes nothing over the pool (`flush` is a no-op).
#[tokio::test]
async fn the_sink_writes_nothing_over_the_pool_in_postgres_mode() {
    let (app, sink) = engine_app(None, Duration::ZERO).await;
    // A passive sink never holds engines to flush, but even a dirty one must not write.
    sink.flush().await;
    assert_eq!(
        count(&app.db, "SELECT count(*) FROM highlight_engine_snapshots").await,
        0
    );
    assert_eq!(
        count(&app.db, "SELECT count(*) FROM engine_stats_snapshots").await,
        0
    );
}

// ================================================================== the stats row (SEC-307)

/// The leader writes the delayed stats row; every instance serves it; the row never holds
/// counters younger than the delay, and a newly elected leader writes the empty result until
/// its own ring has aged.
#[tokio::test]
async fn the_stats_row_is_delayed_served_everywhere_and_empty_after_a_new_election() {
    let delay = Duration::from_secs(2);
    let (app, sink_a) = engine_app(None, delay).await;
    let sink_b = new_sink(&app.db, None, delay);
    let b_state = second_state(&app, sink_b.clone());
    let a = Inst::plain(&app.state, sink_a.clone(), fast(&app)).await;
    let b = Inst::plain(&b_state, sink_b.clone(), fast(&app)).await;
    let a_leads = engine_leader_of(&a, &b).await;
    let (leader, other) = if a_leads { (a, b) } else { (b, a) };
    let admin = app.login_as(76561198000000099, &[UserRole::Admin]).await;
    let (sid, secret) = app.register_server(&admin, "eu-1").await;
    let _owner = app.login(P1).await;
    let base = now_ms() - 3_000;
    // Counters are never visible in the row before `delay` after the events were sent (the
    // events are fed no earlier than that instant): asserted on every read, unconditionally.
    let sent_at = Instant::now();
    send(&app, sid, &secret, scenario(base)).await;
    wait_for("fed", async || totals(&leader.sink).0 >= 4).await;
    wait_for("a stats row exists", async || {
        count(&app.db, "SELECT count(*) FROM engine_stats_snapshots").await == 1
    })
    .await;
    let read_row = || async {
        let v: serde_json::Value =
            sqlx::query_scalar("SELECT stats FROM engine_stats_snapshots WHERE id = 1")
                .fetch_one(&app.db)
                .await
                .unwrap();
        serde_json::from_value::<TelemetryEngineStats>(v).unwrap()
    };
    // Younger than the delay: empty, whatever the engine holds. Every read that shows counters
    // must come at least `delay` after the send.
    wait_for("the aged counters are in the row", async || {
        let r = read_row().await.totals.received;
        let age = sent_at.elapsed();
        assert!(
            r == 0 || age >= delay,
            "counters ({r}) visible {age:?} after the send, younger than the {delay:?} delay"
        );
        r >= 4
    })
    .await;
    wait_for("both serve it", async || {
        leader.sink.stats().is_some_and(|s| s.totals.received >= 4)
            && other.sink.stats().is_some_and(|s| s.totals.received >= 4)
    })
    .await;

    // Fail over: the other instance leads now and starts with an empty ring.
    let leader_state = leader.state.clone();
    let _ = leader_state;
    let other_status = other.status.clone();
    leader.stop().await;
    wait_for("the other instance leads", async || {
        other_status.holds(Role::Engine)
    })
    .await;
    wait_for("the new leader's first stats write", async || {
        other.driver.stats_rows_written() >= 1
    })
    .await;
    // The restore replay is not counted (RE-22) and no event arrives afterwards: the new
    // leader's row is empty (unconditional).
    assert_eq!(
        read_row().await.totals.received,
        0,
        "a newly elected leader writes the empty result until its ring ages"
    );
    other.stop().await;
}
