//! T2.94 (Agent 11, independent review of ADR-0018 phase 0/1a): tests that demonstrate review
//! findings in `docs/reviews/review-2026-12-07-adr0018-phase0-1a.md`. Each one fails against the
//! code as reviewed. T2.95 (Agent 08) fixed R94-01 and R94-02 and removed their `#[ignore]`;
//! the requirement assertions are unchanged. The scaled R94-01 variant, the R94-03 and the
//! R94-04 tests were added with their fixes.
mod common;

use async_trait::async_trait;
use common::*;
use csl_api::cluster::handlers::{Handlers, StateHandlers};
use csl_api::cluster::{Cluster, ClusterConfig, Message};
use csl_api::config::ClusterMode;
use csl_api::state::AppState;
use csl_contracts::api::Role;
use csl_contracts::realtime::ServerMessage;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use uuid::Uuid;

const P1: u64 = 76561198000000001;
const P2: u64 = 76561198000000002;
const P3: u64 = 76561198000000003;
const P4: u64 = 76561198000000004;

async fn wait_for(what: &str, limit: Duration, mut cond: impl AsyncFnMut() -> bool) {
    let deadline = Instant::now() + limit;
    while !cond().await {
        assert!(Instant::now() < deadline, "timed out waiting for: {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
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
    c
}

async fn start(state: &AppState, cfg: ClusterConfig, h: Arc<dyn Handlers>) -> Cluster {
    let bus = state.bus.pg().expect("postgres-mode state").clone();
    Cluster::start(cfg, state.db.clone(), bus, h)
        .await
        .expect("cluster starts")
}

/// The real handlers, with the `in` handler blockable and failing once on demand.
struct Lagging {
    inner: StateHandlers,
    block_in: AtomicBool,
    fail_next_in: AtomicBool,
}

#[async_trait]
impl Handlers for Lagging {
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
        while self.block_in.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        if self.fail_next_in.swap(false, Ordering::SeqCst) {
            // A database error of the handler (RE-12), e.g. a main-pool acquire timeout.
            return Err(sqlx::Error::PoolTimedOut);
        }
        self.inner.inbound(o).await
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
}

/// An outbox row for a scripted batch, as the phase-1b producer will write it.
async fn outbox_row(app: &TestApp, admin: &Session, key: &str) -> i64 {
    let (sid, _) = app.register_server(admin, &format!("srv-{key}")).await;
    let epoch: i32 = sqlx::query_scalar("SELECT secret_epoch FROM game_servers WHERE id = $1")
        .bind(sid.0)
        .fetch_one(&app.db)
        .await
        .unwrap();
    let events = vec![
        match_started(
            1,
            key,
            &[("a", "Alpha", &[P1, P2]), ("b", "Bravo", &[P3, P4])],
        ),
        kill(2, Some(key), P1, P3),
    ];
    let out = csl_api::telemetry::persist_batch(&app.state, sid.0, epoch, &batch(sid, events))
        .await
        .unwrap();
    let seqs: Vec<i64> = out.accepted.iter().map(|e| e.seq as i64).collect();
    let touched: Vec<Uuid> = out.touched.iter().copied().collect();
    sqlx::query_scalar(
        "INSERT INTO realtime_outbox (server_id, secret_epoch, seqs, touched, ended)
         VALUES ($1, $2, $3, $4, '[]') RETURNING id",
    )
    .bind(sid.0)
    .bind(epoch)
    .bind(&seqs)
    .bind(&touched)
    .fetch_one(&app.db)
    .await
    .unwrap()
}

/// R94-01: a handler error captures the `t_lost` of the moment the handler *fails*, not of the
/// moment its message was *received*. While the message waits in the FIFO queue the listener
/// keeps recording echoes (inline, on dedicated connections, by design), so `t_lost` moves past
/// the message's commit. With more than the 60 s margin of queueing (a slow main pool: exactly
/// when handlers also fail), the catch-up window starts after the outbox row and the batch is
/// never delivered on this instance. Real time: about 65 s.
#[tokio::test]
async fn r94_01_a_handler_error_after_a_long_queue_wait_is_still_delivered() {
    r94_01(Duration::from_secs(65), None, 100).await;
}

/// The same scenario with the catch-up margin scaled down (the fix does not depend on its size):
/// 4 s of queueing against a 1 s margin.
#[tokio::test]
async fn r94_01_scaled_the_receipt_time_t_lost_is_used_for_any_margin() {
    r94_01(Duration::from_secs(4), Some(Duration::from_secs(1)), 10).await;
}

async fn r94_01(queued: Duration, margin: Option<Duration>, min_echoes: u64) {
    let app = TestApp::spawn_with(|c| c.cluster_mode = ClusterMode::Postgres).await;
    let admin = app.login_as(76561198000000099, &[Role::Admin]).await;
    let p1 = app.login(P1).await;
    let mut sub = app.state.hub.subscribe(p1.user_id);
    let mut inner = StateHandlers::new(app.state.clone());
    if let Some(m) = margin {
        inner = inner.with_catch_up_margin(m);
    }
    let h = Arc::new(Lagging {
        inner,
        block_in: AtomicBool::new(true),
        fail_next_in: AtomicBool::new(true),
    });
    let cluster = start(&app.state, fast(&app), h.clone()).await;
    let s = cluster.status();
    wait_for("echoes", Duration::from_secs(15), async || s.echoes() >= 1).await;

    // The batch commits and its `in` arrives at once; the FIFO worker is busy (blocked).
    let o = outbox_row(&app, &admin, "lag-m1").await;
    app.state
        .bus
        .pg()
        .unwrap()
        .send_standalone(&app.db, Message::In { outbox: o })
        .await
        .unwrap();
    // Queueing while echoes keep arriving (the listener and the leader session are healthy;
    // only the main pool is slow).
    let echoes = s.echoes();
    tokio::time::sleep(queued).await;
    assert!(
        s.echoes() > echoes + min_echoes,
        "echoes kept moving t_lost"
    );
    // The handler finally runs and fails with a database error: a loss (RE-12).
    let completed = s.catch_up_completed();
    h.block_in.store(false, Ordering::SeqCst);
    wait_for("handler failed", Duration::from_secs(10), async || {
        s.handler_errors() >= 1
    })
    .await;
    wait_for("catch-up ran", Duration::from_secs(10), async || {
        s.pending_loss().is_none() && s.catch_up_completed() > completed && !s.runs().is_empty()
    })
    .await;
    let mut got = Vec::new();
    while let Ok(Some(m)) = tokio::time::timeout(Duration::from_millis(500), sub.rx.recv()).await {
        got.push(m);
    }
    assert!(
        got.iter()
            .any(|m| matches!(m, ServerMessage::MatchUpdate { .. })),
        "the failed `in` must be delivered by the retry (RE-12); window start {:?}, got {got:#?}",
        s.runs().last()
    );
    cluster.shutdown().await;
}

/// A TCP relay to the local PostgreSQL that can stop forwarding (a half-open listener).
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

/// R94-02: readiness answers 503 "only when both hold" (Decision 2, RE-10): a local fault
/// **and** a healthy peer. The latch keeps an instance at 503 after condition 2 has become
/// false, so when the healthy peer goes away (crash, or the old instance of a rolling deploy)
/// the cluster has no ready instance at all, although this one serves HTTP normally.
#[tokio::test]
async fn r94_02_a_latched_instance_returns_to_200_when_no_peer_is_healthy() {
    let app = TestApp::spawn_with(|c| c.cluster_mode = ClusterMode::Postgres).await;
    let rl = relay().await;
    let b_state = csl_api::build_state(
        app.cfg.clone(),
        app.db.clone(),
        app.state.store.clone(),
        app.sink.clone(),
    )
    .unwrap();
    let mut cfg = fast(&app);
    let mut u = url::Url::parse(app.cfg.session_url()).unwrap();
    u.set_port(Some(rl.port)).unwrap();
    cfg.listener_url = u.to_string();
    let a = start(
        &app.state,
        cfg,
        Arc::new(StateHandlers::new(app.state.clone())),
    )
    .await;
    let b = start(
        &b_state,
        fast(&app),
        Arc::new(StateHandlers::new(b_state.clone())),
    )
    .await;
    let (sa, sb) = (a.status(), b.status());
    wait_for("both echo", Duration::from_secs(15), async || {
        sa.echoes() >= 1 && sb.echoes() >= 1
    })
    .await;
    wait_for(
        "B's echo_at is written",
        Duration::from_secs(15),
        async || {
            sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS (SELECT 1 FROM api_instances WHERE id = $1 AND echo_at IS NOT NULL)",
            )
            .bind(b_state.bus.pg().unwrap().instance())
            .fetch_one(&app.db)
            .await
            .unwrap()
        },
    )
    .await;
    // A's listener path stops forwarding for good; B is healthy: A latches 503 (correct).
    rl.paused.store(true, Ordering::SeqCst);
    wait_for("A is 503", Duration::from_secs(15), async || {
        !sa.ready().await
    })
    .await;
    // B goes away (its shutdown deletes its instance row): condition 2 is now false.
    b.shutdown().await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        sa.ready().await,
        "with no healthy peer the fault is not local; RE-10 keeps the last instance routable"
    );
    a.shutdown().await;
}

/// R94-03: releasing the readiness latch must not depend on `pending_loss()`: a flood (any
/// `CONNECT` role) keeps a loss pending within microseconds of every catch-up run. Once the echo
/// is back and the post-reconnect catch-up has finished, the instance returns to 200.
#[tokio::test]
async fn r94_03_the_latch_releases_although_a_loss_is_always_pending() {
    let app = TestApp::spawn_with(|c| c.cluster_mode = ClusterMode::Postgres).await;
    let rl = relay().await;
    let b_state = csl_api::build_state(
        app.cfg.clone(),
        app.db.clone(),
        app.state.store.clone(),
        app.sink.clone(),
    )
    .unwrap();
    let mut cfg = fast(&app);
    let mut u = url::Url::parse(app.cfg.session_url()).unwrap();
    u.set_port(Some(rl.port)).unwrap();
    cfg.listener_url = u.to_string();
    let a = start(
        &app.state,
        cfg,
        Arc::new(StateHandlers::new(app.state.clone())),
    )
    .await;
    let b = start(
        &b_state,
        fast(&app),
        Arc::new(StateHandlers::new(b_state.clone())),
    )
    .await;
    let (sa, sb) = (a.status(), b.status());
    wait_for("both echo", Duration::from_secs(15), async || {
        sa.echoes() >= 1 && sb.echoes() >= 1
    })
    .await;
    wait_for(
        "B's echo_at is written",
        Duration::from_secs(15),
        async || {
            sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS (SELECT 1 FROM api_instances WHERE id = $1 AND echo_at IS NOT NULL)",
            )
            .bind(b_state.bus.pg().unwrap().instance())
            .fetch_one(&app.db)
            .await
            .unwrap()
        },
    )
    .await;
    rl.paused.store(true, Ordering::SeqCst);
    wait_for("A is 503", Duration::from_secs(15), async || {
        !sa.ready().await
    })
    .await;
    // A flood keeps a loss pending all the time; then the listener path heals.
    let flood = {
        let sa = sa.clone();
        tokio::spawn(async move {
            loop {
                sa.report_loss();
                tokio::task::yield_now().await;
            }
        })
    };
    rl.paused.store(false, Ordering::SeqCst);
    wait_for(
        "A is ready again despite the pending loss",
        Duration::from_secs(6),
        async || sa.ready().await,
    )
    .await;
    flood.abort();
    a.shutdown().await;
    b.shutdown().await;
}

/// R94-04: a listener that cannot reconnect while the leader session works must not stop the
/// catch-up polling: every failed reconnect is a loss, so a run happens each interval.
#[tokio::test]
async fn r94_04_catch_up_keeps_polling_while_only_the_listener_is_down() {
    let app = TestApp::spawn_with(|c| c.cluster_mode = ClusterMode::Postgres).await;
    let rl = relay().await;
    let mut cfg = fast(&app);
    let mut u = url::Url::parse(app.cfg.session_url()).unwrap();
    u.set_port(Some(rl.port)).unwrap();
    cfg.listener_url = u.to_string();
    let a = start(
        &app.state,
        cfg,
        Arc::new(StateHandlers::new(app.state.clone())),
    )
    .await;
    let s = a.status();
    wait_for("echoes", Duration::from_secs(15), async || s.echoes() >= 1).await;
    // The relay stops accepting (new listener connections are refused) and the established
    // listener connection is cut; the leader session on the real URL keeps working.
    rl.task.abort();
    sqlx::query(
        "SELECT pg_terminate_backend(pid) FROM pg_stat_activity
          WHERE datname = current_database() AND application_name LIKE 'csl-api-listener%'",
    )
    .execute(&app.db)
    .await
    .unwrap();
    wait_for("listener down", Duration::from_secs(10), async || {
        !s.listening()
    })
    .await;
    // Let the first detection settle, then count runs while the listener stays down.
    tokio::time::sleep(Duration::from_millis(600)).await;
    let (failures, before) = (s.hb_failures(), s.catch_up_completed());
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert!(!s.listening(), "the listener stayed down");
    assert_eq!(s.hb_failures(), failures, "the leader session kept working");
    let runs = s.catch_up_completed() - before;
    assert!(
        runs >= 6,
        "catch-up polls every interval (250 ms) while the listener is down: {runs} runs in 3 s"
    );
    a.shutdown().await;
}
