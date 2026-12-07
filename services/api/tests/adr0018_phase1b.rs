//! ADR-0018 phase 1b (T2.93, F-82): the producers. Revocation through `rf` (task 8), `cq` and
//! the `hl`/`cq` handlers (task 9), the ingest outbox row and `in` (task 10) and the listener
//! outage `Goodbye` (task 17), each through the task 4 commit helper.
//!
//! As in phase 1a everything is exercised by constructing the components: `postgres` mode
//! still refuses to start in `serve`, so a test builds `postgres`-mode states (two states over
//! one database where it needs an instance A and an instance B) and starts a [`Cluster`] for
//! each instance whose listener it needs. Timings are injected through [`ClusterConfig`]; the
//! `54000` comes from a test-only deferred constraint trigger created in the test database
//! (never in a migration) and armed through the bus's debug-only test hook.

// These tests drive the debug-only test hooks (`cfg(debug_assertions)`); a release build of
// the test targets compiles them out (R105-01).
#![cfg(debug_assertions)]
mod common;

use async_trait::async_trait;
use common::*;
use csl_api::cluster::bus::{self, CHANNEL, Decoded};
use csl_api::cluster::handlers::{Handlers, StateHandlers};
use csl_api::cluster::{Bus, Cluster, ClusterConfig, ClusterStatus, Message};
use csl_api::config::ClusterMode;
use csl_api::state::AppState;
use csl_contracts::api::{RefreshRequest, Role};
use csl_contracts::ids::UserId;
use csl_contracts::realtime::{GoodbyeReason, ServerMessage};
use sqlx::PgPool;
use sqlx::postgres::PgListener;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, Instant};
use uuid::Uuid;

const P1: u64 = 76561198000000001;
const P2: u64 = 76561198000000002;
const P3: u64 = 76561198000000003;
const P4: u64 = 76561198000000004;
const ADMIN: u64 = 76561198000000099;
const MIB: u64 = 1024 * 1024;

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

/// The test-only deferred trigger of the ADR: inserting into `test_notify_arm` makes the commit
/// fail with `54000`.
async fn arm_schema(db: &PgPool) {
    for sql in [
        "CREATE TABLE test_notify_arm (id int)",
        "CREATE FUNCTION test_fail_54000() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN
             RAISE EXCEPTION 'test: too many notifications in the NOTIFY queue'
                   USING ERRCODE = '54000'; END $$",
        "CREATE CONSTRAINT TRIGGER test_arm_54000 AFTER INSERT ON test_notify_arm
             DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION test_fail_54000()",
    ] {
        sqlx::query(sql).execute(db).await.unwrap();
    }
}

const FAIL_54000: &str = "INSERT INTO test_notify_arm VALUES (1)";
/// A statement that fails at once: the transaction body errors and rolls back.
const FAIL_NOW: &str = "SELECT 1 / 0";

/// What the bus's test hook does to the messages of the producers (never to `hb`).
#[derive(Default)]
struct Arm {
    /// Producer messages carry a `54000` at commit.
    full_queue: AtomicBool,
    /// Producer messages make their transaction body fail (rolled back).
    body_error: AtomicBool,
    /// The outbox ids of `in` messages in the order the hook saw them (inside the transaction,
    /// right before the notify).
    in_order: std::sync::Mutex<Vec<i64>>,
}

fn install_hook(bus: &Bus, arm: &Arc<Arm>) {
    let arm = arm.clone();
    bus.pg()
        .unwrap()
        .set_test_hook(Some(Arc::new(move |m: &Message| {
            if let Message::In { outbox } = m {
                arm.in_order.lock().unwrap().push(*outbox);
            }
            if matches!(m, Message::Hb { .. }) {
                return None;
            }
            if arm.body_error.load(Ordering::SeqCst) {
                return Some(FAIL_NOW.to_owned());
            }
            arm.full_queue
                .load(Ordering::SeqCst)
                .then(|| FAIL_54000.to_owned())
        })));
}

/// A raw `LISTEN` on the cluster channel: sees exactly what the producers send.
async fn raw_listener(app: &TestApp) -> PgListener {
    let mut l = PgListener::connect(app.cfg.session_url()).await.unwrap();
    l.listen(CHANNEL).await.unwrap();
    l
}

/// Every protocol message that arrives within `d`, `hb` excluded.
async fn collect(l: &mut PgListener, d: Duration) -> Vec<Message> {
    let end = Instant::now() + d;
    let mut out = Vec::new();
    loop {
        let left = end.saturating_duration_since(Instant::now());
        match tokio::time::timeout(left, l.recv()).await {
            Ok(Ok(n)) => {
                if let Decoded::Message(env) = bus::decode(n.payload())
                    && !matches!(env.message, Message::Hb { .. })
                {
                    out.push(env.message);
                }
            }
            _ => return out,
        }
    }
}

/// Handlers that delegate to the real ones, with a knob for a database outage and a counter of
/// outage notices.
struct Wrapped {
    inner: StateHandlers,
    fail: AtomicBool,
    outage_calls: AtomicU32,
}

impl Wrapped {
    fn new(state: &AppState) -> Arc<Self> {
        Arc::new(Self {
            inner: StateHandlers::new(state.clone()),
            fail: AtomicBool::new(false),
            outage_calls: AtomicU32::new(0),
        })
    }
    fn down(&self) -> Result<(), sqlx::Error> {
        if self.fail.load(Ordering::SeqCst) {
            Err(sqlx::Error::PoolTimedOut)
        } else {
            Ok(())
        }
    }
}

#[async_trait]
impl Handlers for Wrapped {
    async fn rf(&self, f: &[Uuid]) -> Result<(), sqlx::Error> {
        self.down()?;
        self.inner.rf(f).await
    }
    async fn hl(&self, h: Uuid) -> Result<(), sqlx::Error> {
        self.down()?;
        self.inner.hl(h).await
    }
    async fn cq(&self, c: Uuid) -> Result<(), sqlx::Error> {
        self.down()?;
        self.inner.cq(c).await
    }
    async fn inbound(&self, o: i64) -> Result<(), sqlx::Error> {
        self.down()?;
        self.inner.inbound(o).await
    }
    async fn catch_up_revocations(&self) -> Result<(), sqlx::Error> {
        self.down()?;
        self.inner.catch_up_revocations().await
    }
    async fn catch_up_outbox(&self, w: i64) -> Result<(), sqlx::Error> {
        self.down()?;
        self.inner.catch_up_outbox(w).await
    }
    async fn catch_up_highlights(&self, w: i64) -> Result<(), sqlx::Error> {
        self.down()?;
        self.inner.catch_up_highlights(w).await
    }
    async fn listener_outage(&self) -> usize {
        self.outage_calls.fetch_add(1, Ordering::SeqCst);
        self.inner.listener_outage().await
    }
}

/// A user with an account and exactly one live token family; returns `(user id, family id)`.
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

async fn revoked_within(s: &mut csl_api::hub::Subscription, d: Duration) -> Option<GoodbyeReason> {
    tokio::time::timeout(d, &mut s.revoked)
        .await
        .ok()
        .and_then(Result::ok)
}

/// A tiny TCP relay between a component and PostgreSQL that can stop forwarding while keeping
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

async fn count(db: &PgPool, table: &str) -> i64 {
    sqlx::query_scalar(&format!("SELECT count(*) FROM {table}"))
        .fetch_one(db)
        .await
        .unwrap()
}

async fn logout(app: &TestApp, s: &Session) -> u16 {
    app.post_json(s, "/v1/auth/logout", &serde_json::json!({}))
        .await
        .status()
        .as_u16()
}

async fn refresh(app: &TestApp, token: &str) -> u16 {
    app.client
        .post(app.url("/v1/auth/refresh"))
        .json(&RefreshRequest {
            refresh_token: token.to_owned(),
        })
        .send()
        .await
        .unwrap()
        .status()
        .as_u16()
}

// ================================================================== task 8: revocation via rf

/// A raw `rf` for a live family closes nothing (the handler re-reads the row, RC-1); the real
/// producer's `rf` for a revoked one closes the socket on **another instance**.
#[tokio::test]
async fn logout_on_instance_a_closes_the_socket_on_instance_b_and_a_forged_rf_closes_nothing() {
    let app = pg_app().await;
    let b_state = second_state(&app);
    let a = Node::plain(&app.state, fast(&app)).await;
    let b = Node::plain(&b_state, fast(&app)).await;
    a.wait_listening().await;
    b.wait_listening().await;

    let s = app.login(P1).await;
    let fam: Uuid = sqlx::query_scalar("SELECT id FROM token_families WHERE user_id = $1")
        .bind(s.user_id.0)
        .fetch_one(&app.db)
        .await
        .unwrap();
    // The socket lives on instance B; the logout reaches instance A.
    let mut on_b = b_state.hub.subscribe_session(s.user_id, false, Some(fam));

    // Forged: a raw NOTIFY naming a live family closes nothing.
    app.state
        .bus
        .pg()
        .unwrap()
        .send_standalone(
            &app.db,
            Message::Rf {
                families: vec![fam],
            },
        )
        .await
        .unwrap();
    assert!(
        revoked_within(&mut on_b, Duration::from_millis(500))
            .await
            .is_none(),
        "a spoofed rf cannot close a live session"
    );

    let t = Instant::now();
    assert_eq!(logout(&app, &s).await, 204);
    assert_eq!(
        revoked_within(&mut on_b, Duration::from_secs(5)).await,
        Some(GoodbyeReason::SessionRevoked)
    );
    // Well inside the revalidation backstop: the bus carried it.
    assert!(t.elapsed() < Duration::from_secs(3), "{:?}", t.elapsed());
    a.stop().await;
    b.stop().await;
}

/// An `rf` for a family whose row is gone (account deletion cascades the families away) closes
/// the socket: a missing row counts as revoked.
#[tokio::test]
async fn an_rf_for_a_family_whose_row_is_gone_closes_the_socket() {
    let app = pg_app().await;
    let node = Node::plain(&app.state, fast(&app)).await;
    node.wait_listening().await;
    let (u, fam) = user_with_family(&app, P1).await;
    let mut sock = app.state.hub.subscribe_session(u, false, Some(fam));
    sqlx::query("DELETE FROM token_families WHERE id = $1")
        .bind(fam)
        .execute(&app.db)
        .await
        .unwrap();
    app.state
        .bus
        .pg()
        .unwrap()
        .send_standalone(
            &app.db,
            Message::Rf {
                families: vec![fam],
            },
        )
        .await
        .unwrap();
    assert_eq!(
        revoked_within(&mut sock, Duration::from_secs(5)).await,
        Some(GoodbyeReason::SessionRevoked)
    );
    node.stop().await;
}

/// A rolled-back revocation sends nothing: the notification is only delivered at commit, the
/// family stays alive, and the origin's socket is not closed either.
#[tokio::test]
async fn a_rolled_back_revocation_sends_nothing() {
    let app = pg_app().await;
    let arm = Arc::new(Arm::default());
    install_hook(&app.state.bus, &arm);
    let mut raw = raw_listener(&app).await;
    let (u, fam) = user_with_family(&app, P1).await;
    let mut sock = app.state.hub.subscribe_session(u, false, Some(fam));

    arm.body_error.store(true, Ordering::SeqCst);
    assert!(
        csl_api::auth::revoke_family(&app.state, fam, "logout")
            .await
            .is_err()
    );
    assert!(
        csl_api::auth::revoke_user_families(&app.state, u, None, "roles_changed")
            .await
            .is_err()
    );
    let revoked: Option<i64> =
        sqlx::query_scalar("SELECT revoked_at FROM token_families WHERE id = $1")
            .bind(fam)
            .fetch_one(&app.db)
            .await
            .unwrap();
    assert_eq!(revoked, None, "rolled back");
    assert!(
        collect(&mut raw, Duration::from_millis(500))
            .await
            .is_empty()
    );
    assert!(
        revoked_within(&mut sock, Duration::from_millis(200))
            .await
            .is_none(),
        "the origin closes sockets only after the commit"
    );
    // The connection went back to the pool clean: the same producers work afterwards.
    arm.body_error.store(false, Ordering::SeqCst);
    csl_api::auth::revoke_family(&app.state, fam, "logout")
        .await
        .unwrap();
    assert_eq!(
        collect(&mut raw, Duration::from_millis(500)).await,
        vec![Message::Rf {
            families: vec![fam]
        }]
    );
}

/// 400 families revoked at once are announced in `rf` chunks of at most 150 ids, and the origin
/// closes its own sockets with its listener **never started** (the direct local close).
#[tokio::test]
async fn revoke_user_families_chunks_and_the_origins_sockets_close_without_a_listener() {
    let app = pg_app().await;
    let mut raw = raw_listener(&app).await;
    let (u, fam) = user_with_family(&app, P1).await;
    let mut all = vec![fam];
    for _ in 0..399 {
        all.push(csl_api::auth::create_family(&app.state, u).await.unwrap());
    }
    // No `Cluster` is running for this state: only the direct call can close the socket.
    let mut sock = app.state.hub.subscribe_session(u, false, Some(fam));
    let ids = csl_api::auth::revoke_user_families(&app.state, u, None, "roles_changed")
        .await
        .unwrap();
    assert_eq!(ids.len(), 400);
    assert_eq!(
        revoked_within(&mut sock, Duration::from_millis(500)).await,
        Some(GoodbyeReason::SessionRevoked),
        "closed at once by the direct call"
    );
    let msgs = collect(&mut raw, Duration::from_millis(800)).await;
    let sizes: Vec<usize> = msgs
        .iter()
        .map(|m| match m {
            Message::Rf { families } => families.len(),
            other => panic!("unexpected {other:?}"),
        })
        .collect();
    assert_eq!(sizes, vec![150, 150, 100]);
    let mut announced: Vec<Uuid> = msgs
        .into_iter()
        .flat_map(|m| match m {
            Message::Rf { families } => families,
            _ => vec![],
        })
        .collect();
    announced.sort();
    all.sort();
    assert_eq!(announced, all);
}

/// Logout through the HTTP route closes the origin's own socket with its listener stopped.
#[tokio::test]
async fn the_origins_own_sockets_close_with_its_listener_stopped() {
    let app = pg_app().await;
    let node = Node::plain(&app.state, fast(&app)).await;
    node.wait_listening().await;
    let s = app.login(P1).await;
    let fam: Uuid = sqlx::query_scalar("SELECT id FROM token_families WHERE user_id = $1")
        .bind(s.user_id.0)
        .fetch_one(&app.db)
        .await
        .unwrap();
    let mut sock = app.state.hub.subscribe_session(s.user_id, false, Some(fam));
    node.stop().await; // the listener is gone
    assert_eq!(logout(&app, &s).await, 204);
    assert_eq!(
        revoked_within(&mut sock, Duration::from_millis(500)).await,
        Some(GoodbyeReason::SessionRevoked)
    );
}

/// With the test trigger, logout, `revoke_user_families` and the refresh-reuse revocation all
/// commit (the family is revoked), send no `rf`, raise the RE-18 flag and close the origin's
/// sockets.
#[tokio::test]
async fn with_the_test_trigger_all_three_revocations_commit_and_the_origins_sockets_close() {
    let app = pg_app().await;
    arm_schema(&app.db).await;
    let arm = Arc::new(Arm::default());
    install_hook(&app.state.bus, &arm);
    let mut raw = raw_listener(&app).await;
    let pg = app.state.bus.pg().unwrap().clone();
    arm.full_queue.store(true, Ordering::SeqCst);
    let mut expected_reruns = 0;

    // 1. logout (`revoke_family`)
    let s1 = app.login(P1).await;
    let (u1, f1) = (
        s1.user_id,
        sqlx::query_scalar::<_, Uuid>("SELECT id FROM token_families WHERE user_id = $1")
            .bind(s1.user_id.0)
            .fetch_one(&app.db)
            .await
            .unwrap(),
    );
    let mut k1 = app.state.hub.subscribe_session(u1, false, Some(f1));
    assert_eq!(logout(&app, &s1).await, 204);
    expected_reruns += 1;
    assert_eq!(pg.stats().full_queue_reruns(), expected_reruns);
    assert_eq!(
        revoked_within(&mut k1, Duration::from_millis(500)).await,
        Some(GoodbyeReason::SessionRevoked)
    );
    assert!(family_revoked(&app, f1).await);

    // 2. `revoke_user_families` (role change, account deletion)
    let (u2, f2) = user_with_family(&app, P2).await;
    let mut k2 = app.state.hub.subscribe_session(u2, false, Some(f2));
    let ids = csl_api::auth::revoke_user_families(&app.state, u2, None, "roles_changed")
        .await
        .unwrap();
    expected_reruns += 1;
    assert_eq!(ids, vec![f2]);
    assert_eq!(pg.stats().full_queue_reruns(), expected_reruns);
    assert_eq!(
        revoked_within(&mut k2, Duration::from_millis(500)).await,
        Some(GoodbyeReason::SessionRevoked)
    );
    assert!(family_revoked(&app, f2).await);

    // 3. the refresh-reuse branch: the used token presented again (window off) is theft.
    let s3 = app.login(P3).await;
    let f3: Uuid = sqlx::query_scalar("SELECT id FROM token_families WHERE user_id = $1")
        .bind(s3.user_id.0)
        .fetch_one(&app.db)
        .await
        .unwrap();
    let mut k3 = app.state.hub.subscribe_session(s3.user_id, false, Some(f3));
    assert_eq!(refresh(&app, &s3.tokens.refresh_token).await, 200);
    assert_eq!(refresh(&app, &s3.tokens.refresh_token).await, 401, "reuse");
    expected_reruns += 1;
    assert_eq!(pg.stats().full_queue_reruns(), expected_reruns);
    assert_eq!(
        revoked_within(&mut k3, Duration::from_millis(500)).await,
        Some(GoodbyeReason::SessionRevoked)
    );
    assert!(family_revoked(&app, f3).await);
    let reason: Option<String> =
        sqlx::query_scalar("SELECT revoked_reason FROM token_families WHERE id = $1")
            .bind(f3)
            .fetch_one(&app.db)
            .await
            .unwrap();
    assert_eq!(reason.as_deref(), Some("refresh_reuse"));

    // Nothing was announced, and the flag tells the next `hb` so other instances catch up.
    assert!(
        collect(&mut raw, Duration::from_millis(400))
            .await
            .is_empty()
    );
    assert!(pg.catch_up_flag());
}

async fn family_revoked(app: &TestApp, fam: Uuid) -> bool {
    sqlx::query_scalar::<_, Option<i64>>("SELECT revoked_at FROM token_families WHERE id = $1")
        .bind(fam)
        .fetch_one(&app.db)
        .await
        .unwrap()
        .is_some()
}

/// RE-12: an `rf` whose handler fails (the pool is failing) is not lost: the failure is a loss,
/// and once the pool recovers catch-up step 1 closes the socket, long before the next
/// revalidation (60 s).
#[tokio::test]
async fn an_rf_handled_while_the_pool_is_failing_closes_the_socket_by_catch_up() {
    let app = pg_app().await;
    let b_state = second_state(&app);
    let a = Node::plain(&app.state, fast(&app)).await;
    let h = Wrapped::new(&b_state);
    let b = Node::start(&b_state, fast(&app), h.clone()).await;
    a.wait_listening().await;
    b.wait_listening().await;
    let s = app.login(P1).await;
    let fam: Uuid = sqlx::query_scalar("SELECT id FROM token_families WHERE user_id = $1")
        .bind(s.user_id.0)
        .fetch_one(&app.db)
        .await
        .unwrap();
    let mut on_b = b_state.hub.subscribe_session(s.user_id, false, Some(fam));

    h.fail.store(true, Ordering::SeqCst);
    let errors = b.status.handler_errors();
    assert_eq!(logout(&app, &s).await, 204);
    wait_for("the rf handler failed", async || {
        b.status.handler_errors() > errors
    })
    .await;
    assert!(
        revoked_within(&mut on_b, Duration::from_millis(300))
            .await
            .is_none(),
        "not closed while the database fails"
    );
    // The pool recovers: the retry (catch-up step 1) closes the socket.
    h.fail.store(false, Ordering::SeqCst);
    assert_eq!(
        revoked_within(&mut on_b, Duration::from_secs(8)).await,
        Some(GoodbyeReason::SessionRevoked)
    );
    a.stop().await;
    b.stop().await;
}

// ================================================================== task 9: cq, and hl / cq handlers

async fn stored_highlight(app: &TestApp, steam: u64, created_ago_ms: i64) -> Uuid {
    let ev = kill(2, Some("m"), steam, P3);
    let h = highlight_for(steam, &[&ev], None);
    store_server_highlight(app, &h).await;
    sqlx::query("UPDATE highlights SET created_at = $2 WHERE id = $1")
        .bind(h.id.0)
        .bind(now_ms() - created_ago_ms)
        .execute(&app.db)
        .await
        .unwrap();
    h.id.0
}

/// The owner comes from the row, never from the payload: a forged `hl` naming another user's
/// highlight reaches only its owner. `hl` older than 5 min is ignored.
#[tokio::test]
async fn a_forged_hl_reaches_only_the_owner_and_an_old_hl_is_ignored() {
    let app = pg_app().await;
    let p1 = app.login(P1).await;
    let p2 = app.login(P2).await;
    let mut s1 = app.state.hub.subscribe(p1.user_id);
    let mut s2 = app.state.hub.subscribe(p2.user_id);
    let node = Node::plain(&app.state, fast(&app)).await;
    node.wait_listening().await;

    let mine = stored_highlight(&app, P1, 1_000).await;
    app.state
        .bus
        .pg()
        .unwrap()
        .send_standalone(&app.db, Message::Hl { highlight: mine })
        .await
        .unwrap();
    let got = drain(&mut s1.rx, Duration::from_millis(700)).await;
    assert!(
        got.iter().any(|m| matches!(
            m,
            ServerMessage::HighlightDetected { highlight } if highlight.id.0 == mine
        )),
        "{got:#?}"
    );
    assert!(
        drain(&mut s2.rx, Duration::from_millis(300))
            .await
            .is_empty(),
        "another user's socket gets nothing, whoever sent the notification"
    );

    let old = stored_highlight(&app, P1, 301_000).await;
    app.state
        .bus
        .pg()
        .unwrap()
        .send_standalone(&app.db, Message::Hl { highlight: old })
        .await
        .unwrap();
    assert!(
        drain(&mut s1.rx, Duration::from_millis(500))
            .await
            .is_empty()
    );
    node.stop().await;
}

/// A clip with a wrong declared hash, uploaded and `pending`: the verifier quarantines it.
async fn clip_to_quarantine(
    app: &TestApp,
    owner: &Session,
) -> (csl_contracts::clip::ClipMetadata, String) {
    let liar = sample_clip(0xab, 6 * MIB);
    register_clip(app, owner, &liar).await;
    upload_clip(app, owner, &liar).await;
    let key = format!("clips/{}/{}.mp4", owner.user_id, liar.id);
    (liar, key)
}

fn cq_of(m: &[Message]) -> Vec<Uuid> {
    m.iter()
        .filter_map(|m| match m {
            Message::Cq { clip } => Some(*clip),
            _ => None,
        })
        .collect()
}

/// The verifier on instance A quarantines a clip; the owner's socket on instance B is told by
/// the `cq` handler (owner and clip from the row). In `postgres` mode the origin does not call
/// the hub directly: its own listener delivers. `cq` older than 10 min is ignored.
#[tokio::test]
async fn a_quarantine_on_instance_a_notifies_the_owner_on_instance_b() {
    let app = pg_app().await;
    let b_state = second_state(&app);
    let p1 = app.login(P1).await;
    let other = app.login(P2).await;
    let mut raw = raw_listener(&app).await;
    let (liar, _key) = clip_to_quarantine(&app, &p1).await;
    let a = Node::plain(&app.state, fast(&app)).await;
    let b = Node::plain(&b_state, fast(&app)).await;
    a.wait_listening().await;
    b.wait_listening().await;
    let mut on_b = b_state.hub.subscribe(p1.user_id);
    let mut on_b_other = b_state.hub.subscribe(other.user_id);
    let mut on_a = app.state.hub.subscribe(p1.user_id);

    let rep = csl_api::verifier::run_once(&app.state).await.unwrap();
    assert_eq!(rep.mismatched, 1);
    let want = ServerMessage::ClipQuarantined {
        clip_id: liar.id,
        reason: "sha256_mismatch".into(),
    };
    assert_eq!(
        recv_within(&mut on_b.rx, Duration::from_secs(5)).await,
        Some(want.clone())
    );
    // The origin delivers through its own listener, once.
    assert_eq!(
        recv_within(&mut on_a.rx, Duration::from_secs(5)).await,
        Some(want)
    );
    assert!(
        drain(&mut on_a.rx, Duration::from_millis(300))
            .await
            .is_empty()
    );
    assert!(
        drain(&mut on_b_other.rx, Duration::from_millis(100))
            .await
            .is_empty()
    );
    assert_eq!(
        cq_of(&collect(&mut raw, Duration::from_millis(300)).await),
        vec![liar.id.0]
    );

    // An old quarantine (outside the 10 min horizon) is not pushed again.
    sqlx::query("UPDATE clips SET quarantined_at = $2 WHERE id = $1")
        .bind(liar.id.0)
        .bind(now_ms() - 601_000)
        .execute(&app.db)
        .await
        .unwrap();
    app.state
        .bus
        .pg()
        .unwrap()
        .send_standalone(&app.db, Message::Cq { clip: liar.id.0 })
        .await
        .unwrap();
    assert!(
        drain(&mut on_b.rx, Duration::from_millis(600))
            .await
            .is_empty()
    );
    a.stop().await;
    b.stop().await;
}

/// A rolled-back quarantine sends nothing: the clip is untouched, no object is queued for
/// deletion and no `cq` was announced.
#[tokio::test]
async fn a_rolled_back_quarantine_sends_nothing() {
    let app = pg_app().await;
    let arm = Arc::new(Arm::default());
    install_hook(&app.state.bus, &arm);
    let p1 = app.login(P1).await;
    let (liar, key) = clip_to_quarantine(&app, &p1).await;
    let mut raw = raw_listener(&app).await;
    arm.body_error.store(true, Ordering::SeqCst);
    let owner = p1.user_id;
    assert!(
        csl_api::verifier::quarantine(
            &app.state,
            liar.id,
            owner,
            &key,
            6 * MIB,
            "declared",
            "actual"
        )
        .await
        .is_err()
    );
    let q: Option<i64> = sqlx::query_scalar("SELECT quarantined_at FROM clips WHERE id = $1")
        .bind(liar.id.0)
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert_eq!(q, None);
    assert_eq!(count(&app.db, "pending_object_deletions").await, 0);
    assert!(
        collect(&mut raw, Duration::from_millis(500))
            .await
            .is_empty()
    );
}

/// With the test trigger the quarantine commits (object deleted, key in the quarantine list)
/// without its `cq`; the owner of a clip quarantined this way learns from the clips list, as an
/// owner who was offline does today.
#[tokio::test]
async fn with_the_test_trigger_the_quarantine_commits() {
    let app = pg_app().await;
    arm_schema(&app.db).await;
    let arm = Arc::new(Arm::default());
    install_hook(&app.state.bus, &arm);
    let p1 = app.login(P1).await;
    let (liar, key) = clip_to_quarantine(&app, &p1).await;
    let mut raw = raw_listener(&app).await;
    arm.full_queue.store(true, Ordering::SeqCst);
    let ok = csl_api::verifier::quarantine(
        &app.state,
        liar.id,
        p1.user_id,
        &key,
        6 * MIB,
        "declared",
        "actual",
    )
    .await
    .unwrap();
    assert!(ok);
    let pg = app.state.bus.pg().unwrap();
    assert_eq!(pg.stats().full_queue_reruns(), 1);
    assert!(pg.catch_up_flag());
    let q: Option<i64> = sqlx::query_scalar("SELECT quarantined_at FROM clips WHERE id = $1")
        .bind(liar.id.0)
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert!(q.is_some(), "quarantined");
    // The object was deleted from the store and its key is in the audit trail.
    assert!(!app.store.calls().is_empty());
    let audited: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM audit_log WHERE action = 'clip.quarantine' AND target_id = $1",
    )
    .bind(liar.id.to_string())
    .fetch_one(&app.db)
    .await
    .unwrap();
    assert_eq!(audited, 1);
    assert!(
        collect(&mut raw, Duration::from_millis(400))
            .await
            .is_empty()
    );
}

// ================================================================== task 10: ingest outbox and in

struct Scripted {
    server: csl_contracts::ids::ServerId,
    secret: String,
}

async fn scripted_server(app: &TestApp, admin: &Session, name: &str) -> Scripted {
    let (server, secret) = app.register_server(admin, name).await;
    Scripted { server, secret }
}

/// The scripted match, as four ingest batches with fixed event times (so two runs of it, in
/// two apps, are comparable).
fn match_script(
    server: csl_contracts::ids::ServerId,
    key: &str,
    t0: i64,
) -> Vec<Vec<csl_contracts::telemetry::TelemetryEvent>> {
    use csl_contracts::telemetry::TelemetryEventKind as K;
    let at = |mut e: csl_contracts::telemetry::TelemetryEvent, dt: i64| {
        e.occurred_at = t0 + dt;
        e
    };
    let _ = server;
    vec![
        vec![
            at(
                match_started(
                    1,
                    key,
                    &[("a", "Alpha", &[P1, P2]), ("b", "Bravo", &[P3, P4])],
                ),
                0,
            ),
            at(ev(2, Some(key), K::RoundStarted { round: 1 }), 1_000),
        ],
        vec![
            at(kill(3, Some(key), P1, P3), 2_000),
            at(kill(4, Some(key), P2, P4), 3_000),
        ],
        vec![
            at(
                ev(
                    5,
                    Some(key),
                    K::RoundEnded {
                        round: 1,
                        winner_team_key: Some("a".into()),
                    },
                ),
                4_000,
            ),
            at(
                ev(
                    6,
                    Some(key),
                    K::TeamEliminated {
                        team_key: "b".into(),
                    },
                ),
                4_500,
            ),
        ],
        vec![at(
            ev(
                7,
                Some(key),
                K::MatchEnded {
                    winner_team_key: Some("a".into()),
                    reason: Some("elimination".into()),
                },
            ),
            5_000,
        )],
    ]
}

/// Replace every UUID string by `uuid#N` (order of first appearance) so two runs compare.
fn normalise(v: &mut serde_json::Value, seen: &mut Vec<String>) {
    match v {
        serde_json::Value::String(s) if s.parse::<Uuid>().is_ok() => {
            let i = seen.iter().position(|x| x == s).unwrap_or_else(|| {
                seen.push(s.clone());
                seen.len() - 1
            });
            *s = format!("uuid#{i}");
        }
        serde_json::Value::Array(a) => a.iter_mut().for_each(|x| normalise(x, seen)),
        serde_json::Value::Object(o) => o.values_mut().for_each(|x| normalise(x, seen)),
        _ => {}
    }
}

fn normalised(msgs: &[ServerMessage], seen: &mut Vec<String>) -> Vec<serde_json::Value> {
    msgs.iter()
        .map(|m| {
            let mut v = serde_json::to_value(m).unwrap();
            normalise(&mut v, seen);
            v
        })
        .collect()
}

/// Run the scripted match through HTTP ingest on `app` with a roster member's socket and a
/// staff observer's socket; returns the messages of both per batch. `expect` (from the
/// `single` run) says how many messages each batch must produce; with `None` each batch is
/// drained for 400 ms.
async fn run_script(
    app: &TestApp,
    expect: Option<&[(usize, usize)]>,
    t0: i64,
) -> Vec<(Vec<ServerMessage>, Vec<ServerMessage>)> {
    let admin = app.login_as(ADMIN, &[Role::Admin]).await;
    let p1 = app.login(P1).await;
    for steam in [P2, P3, P4] {
        app.login(steam).await;
    }
    let srv = scripted_server(app, &admin, "golden").await;
    let mut member = app.state.hub.subscribe(p1.user_id);
    let mut staff = app.state.hub.subscribe_as(admin.user_id, true);
    let mut out = Vec::new();
    for (i, events) in match_script(srv.server, "golden-m", t0)
        .into_iter()
        .enumerate()
    {
        let r = app
            .send_batch(srv.server, &srv.secret, &batch(srv.server, events))
            .await;
        assert_eq!(r.status(), 200);
        let (mut a, mut b) = (Vec::new(), Vec::new());
        match expect {
            None => {
                a = drain(&mut member.rx, Duration::from_millis(400)).await;
                b = drain(&mut staff.rx, Duration::from_millis(100)).await;
            }
            Some(e) => {
                let (na, nb) = e[i];
                let deadline = Instant::now() + Duration::from_secs(10);
                while (a.len() < na || b.len() < nb) && Instant::now() < deadline {
                    a.extend(drain(&mut member.rx, Duration::from_millis(50)).await);
                    b.extend(drain(&mut staff.rx, Duration::from_millis(50)).await);
                }
                // Nothing more arrives.
                a.extend(drain(&mut member.rx, Duration::from_millis(300)).await);
                b.extend(drain(&mut staff.rx, Duration::from_millis(100)).await);
            }
        }
        out.push((a, b));
    }
    out
}

/// The golden sequence of messages per socket is identical in `single` and `postgres` mode for
/// a scripted match (member and staff observer, kill feed at round end, match end).
#[tokio::test]
async fn the_golden_sequence_is_identical_in_single_and_postgres_mode() {
    let single = TestApp::spawn().await;
    let t0 = now_ms();
    let golden = run_script(&single, None, t0).await;
    let counts: Vec<(usize, usize)> = golden.iter().map(|(a, b)| (a.len(), b.len())).collect();
    assert!(
        counts.iter().filter(|c| c.0 > 0 && c.1 > 0).count() >= 3,
        "the script produces messages: {counts:?}"
    );

    let app = pg_app().await;
    let node = Node::plain(&app.state, fast(&app)).await;
    node.wait_listening().await;
    let got = run_script(&app, Some(&counts), t0).await;
    node.stop().await;

    let (mut seen_s, mut seen_p) = (Vec::new(), Vec::new());
    for (i, ((sa, sb), (pa, pb))) in golden.iter().zip(&got).enumerate() {
        assert_eq!(
            normalised(sa, &mut seen_s),
            normalised(pa, &mut seen_p),
            "batch {i}: roster member"
        );
        assert_eq!(
            normalised(sb, &mut seen_s),
            normalised(pb, &mut seen_p),
            "batch {i}: staff observer"
        );
    }
}

/// Concurrent batches of one server get their outbox ids in commit order: the seq-guard row
/// lock serialises them and the outbox row is the last statement, so the ids the bus saw (and
/// the notifications a listener receives, which PostgreSQL delivers in commit order) ascend.
#[tokio::test]
async fn concurrent_batches_of_one_server_get_outbox_ids_in_commit_order() {
    let app = pg_app().await;
    let arm = Arc::new(Arm::default());
    install_hook(&app.state.bus, &arm);
    let admin = app.login_as(ADMIN, &[Role::Admin]).await;
    let srv = scripted_server(&app, &admin, "order").await;
    let mut raw = raw_listener(&app).await;
    let t0 = now_ms();
    // The match first, so the concurrent batches are plain kills of a known match.
    let mut script = match_script(srv.server, "order-m", t0);
    let first = script.remove(0);
    assert_eq!(
        app.send_batch(srv.server, &srv.secret, &batch(srv.server, first))
            .await
            .status(),
        200
    );
    let mut tasks = Vec::new();
    for i in 0..8u64 {
        let (app_state, server, secret, base) = (
            app.base.clone(),
            srv.server,
            srv.secret.clone(),
            100 + i * 10,
        );
        let client = app.client.clone();
        tasks.push(tokio::spawn(async move {
            let events: Vec<_> = (0..3)
                .map(|j| {
                    let mut e = kill(base + j, Some("order-m"), P1, P3);
                    e.occurred_at = t0 + 2_000 + (base + j) as i64;
                    e
                })
                .collect();
            let body = serde_json::to_vec(&batch(server, events)).unwrap();
            let ts = now_s().to_string();
            let sig = csl_telemetry::signing::sign(secret.as_bytes(), &ts, &body);
            client
                .post(format!("{app_state}/v1/telemetry/batch"))
                .header("X-CSL-Server", server.to_string())
                .header("X-CSL-Timestamp", ts)
                .header("X-CSL-Signature", sig)
                .header("content-type", "application/json")
                .body(body)
                .send()
                .await
                .unwrap()
                .status()
                .as_u16()
        }));
    }
    for t in tasks {
        assert_eq!(t.await.unwrap(), 200);
    }
    let seen = arm.in_order.lock().unwrap().clone();
    assert_eq!(seen.len(), 9, "one outbox row and one `in` per batch");
    assert!(
        seen.windows(2).all(|w| w[0] < w[1]),
        "outbox ids ascend in the order the transactions ran: {seen:?}"
    );
    let notified: Vec<i64> = collect(&mut raw, Duration::from_secs(1))
        .await
        .into_iter()
        .filter_map(|m| match m {
            Message::In { outbox } => Some(outbox),
            _ => None,
        })
        .collect();
    assert_eq!(notified, seen, "delivered in commit order, ids only");
    let rows: Vec<i64> = sqlx::query_scalar("SELECT id FROM realtime_outbox ORDER BY id")
        .fetch_all(&app.db)
        .await
        .unwrap();
    assert_eq!(rows, seen);
}

/// A repeated `in` is processed once: the live one from the producer, and a second one for the
/// same outbox row, give one `MatchUpdate`.
#[tokio::test]
async fn a_repeated_in_is_processed_once() {
    let app = pg_app().await;
    let admin = app.login_as(ADMIN, &[Role::Admin]).await;
    let p1 = app.login(P1).await;
    for s in [P2, P3, P4] {
        app.login(s).await;
    }
    let srv = scripted_server(&app, &admin, "once").await;
    let mut sock = app.state.hub.subscribe(p1.user_id);
    let node = Node::plain(&app.state, fast(&app)).await;
    node.wait_listening().await;
    let first = match_script(srv.server, "once-m", now_ms()).remove(0);
    assert_eq!(
        app.send_batch(srv.server, &srv.secret, &batch(srv.server, first))
            .await
            .status(),
        200
    );
    let o: i64 = sqlx::query_scalar("SELECT max(id) FROM realtime_outbox")
        .fetch_one(&app.db)
        .await
        .unwrap();
    let got = drain(&mut sock.rx, Duration::from_millis(700)).await;
    let updates = |v: &[ServerMessage]| {
        v.iter()
            .filter(|m| matches!(m, ServerMessage::MatchUpdate { .. }))
            .count()
    };
    assert_eq!(updates(&got), 1, "{got:#?}");
    for _ in 0..3 {
        app.state
            .bus
            .pg()
            .unwrap()
            .send_standalone(&app.db, Message::In { outbox: o })
            .await
            .unwrap();
    }
    assert!(
        drain(&mut sock.rx, Duration::from_millis(700))
            .await
            .is_empty()
    );
    node.stop().await;
}

/// With the test trigger the batch commits and the plugin gets its ack: the events and the
/// outbox row are stored, no `in` is sent, the RE-18 flag is raised, and a listener on another
/// instance gets the fan-out from catch-up (announced by the `c` flag of the origin's `hb`).
#[tokio::test]
async fn with_the_test_trigger_the_batch_commits_and_the_plugin_gets_its_ack() {
    let app = pg_app().await;
    arm_schema(&app.db).await;
    let arm = Arc::new(Arm::default());
    install_hook(&app.state.bus, &arm);
    let b_state = second_state(&app);
    let admin = app.login_as(ADMIN, &[Role::Admin]).await;
    let p1 = app.login(P1).await;
    for s in [P2, P3, P4] {
        app.login(s).await;
    }
    let srv = scripted_server(&app, &admin, "full").await;
    let a = Node::plain(&app.state, fast(&app)).await;
    let b = Node::plain(&b_state, fast(&app)).await;
    a.wait_listening().await;
    b.wait_listening().await;
    let mut on_b = b_state.hub.subscribe(p1.user_id);
    let mut raw = raw_listener(&app).await;

    arm.full_queue.store(true, Ordering::SeqCst);
    let first = match_script(srv.server, "full-m", now_ms()).remove(0);
    let r = app
        .send_batch(srv.server, &srv.secret, &batch(srv.server, first))
        .await;
    assert_eq!(r.status(), 200, "the plugin gets its ack");
    let ack: csl_contracts::api::TelemetryAck = r.json().await.unwrap();
    assert_eq!(ack.accepted, 2);
    arm.full_queue.store(false, Ordering::SeqCst);

    let pg = app.state.bus.pg().unwrap();
    assert_eq!(pg.stats().full_queue_reruns(), 1);
    assert_eq!(count(&app.db, "telemetry_events").await, 2);
    assert_eq!(
        count(&app.db, "realtime_outbox").await,
        1,
        "the re-run wrote the row"
    );
    assert!(
        collect(&mut raw, Duration::from_millis(300))
            .await
            .iter()
            .all(|m| !matches!(m, Message::In { .. })),
        "no in was sent"
    );
    // The flagged `hb` makes B catch up and find the outbox row.
    let got = drain(&mut on_b.rx, Duration::from_secs(8)).await;
    assert!(
        got.iter()
            .any(|m| matches!(m, ServerMessage::MatchUpdate { .. })),
        "{got:#?}"
    );
    wait_for("the flag was announced", async || !pg.catch_up_flag()).await;
    a.stop().await;
    b.stop().await;
}

/// T2.86 item 6 / task 10, closed explicitly: the outbox row carries `IngestOutcome.event_matches`
/// (migration 20261220100001) because `telemetry_events.match_id` (pre-insert lookup plus a
/// fix-up) is not provably equal to the id resolved afterwards. For every event kind and every
/// way an event gets its match (existing match, created in the batch, before its start, no key,
/// a key never started) the column equals the outcome; the handler reads the column.
#[tokio::test]
async fn the_stored_match_id_equals_event_matches_for_every_kind() {
    use csl_contracts::telemetry::TelemetryEventKind as K;
    let app = pg_app().await;
    let admin = app.login_as(ADMIN, &[Role::Admin]).await;
    let srv = scripted_server(&app, &admin, "kinds").await;
    let epoch: i32 = sqlx::query_scalar("SELECT secret_epoch FROM game_servers WHERE id = $1")
        .bind(srv.server.0)
        .fetch_one(&app.db)
        .await
        .unwrap();
    let sid = srv.server;
    let teams: &[(&str, &str, &[u64])] = &[("a", "A", &[P1, P2]), ("b", "B", &[P3, P4])];
    let check = async |events: Vec<csl_contracts::telemetry::TelemetryEvent>| {
        let seqs: Vec<i64> = events.iter().map(|e| e.seq as i64).collect();
        let out = csl_api::telemetry::persist_batch(&app.state, sid.0, epoch, &batch(sid, events))
            .await
            .unwrap();
        let _ = &seqs;
        // The outbox row carries exactly the resolved ids (the handler reads them from there).
        let col: Vec<Option<Uuid>> = sqlx::query_scalar(
            "SELECT event_matches FROM realtime_outbox WHERE server_id = $1 ORDER BY id DESC LIMIT 1",
        )
        .bind(sid.0)
        .fetch_one(&app.db)
        .await
        .unwrap();
        assert_eq!(
            col, out.event_matches,
            "the outbox column is the resolved ids"
        );
        out
    };
    // Batch 1: events of a match before and after its start (and none, and an unknown key),
    // a match created in the batch.
    let b1 = check(vec![
        kill(1, Some("k1"), P1, P3),   // before the start: no match yet
        kill(2, None, P1, P3),         // no key at all
        match_started(3, "k1", teams), // creates the match
        ev(4, Some("k1"), K::RoundStarted { round: 1 }),
        kill(5, Some("k1"), P1, P3),
        ev(6, Some("never"), K::RoundStarted { round: 1 }), // a key that was never started
        ev(
            7,
            Some("k1"),
            K::PlayerConnected {
                player: csl_contracts::ids::SteamId(P1),
                display_name: None,
            },
        ),
    ])
    .await;
    assert_eq!(b1.event_matches[0], None);
    assert_eq!(b1.event_matches[1], None);
    assert!(b1.event_matches[2].is_some());
    assert_eq!(b1.event_matches[2], b1.event_matches[4]);
    assert_eq!(b1.event_matches[5], None);
    // Batch 2: the match exists now; every other kind.
    let b2 = check(vec![
        ev(
            10,
            Some("k1"),
            K::PlayerDowned {
                attacker: Some(csl_contracts::ids::SteamId(P2)),
                victim: csl_contracts::ids::SteamId(P4),
                weapon: None,
                distance_m: None,
                headshot: true,
            },
        ),
        ev(
            11,
            Some("k1"),
            K::PlayerRevived {
                player: csl_contracts::ids::SteamId(P4),
                reviver: Some(csl_contracts::ids::SteamId(P3)),
            },
        ),
        kill(12, Some("k1"), P2, P4),
        ev(
            13,
            Some("k1"),
            K::PlayerDisconnected {
                player: csl_contracts::ids::SteamId(P4),
            },
        ),
        ev(
            14,
            Some("k1"),
            K::TeamEliminated {
                team_key: "b".into(),
            },
        ),
        ev(
            15,
            Some("k1"),
            K::RoundEnded {
                round: 1,
                winner_team_key: Some("a".into()),
            },
        ),
        match_started(16, "k1", teams), // a repeated start of the same match
        ev(
            17,
            Some("k1"),
            K::MatchEnded {
                winner_team_key: Some("a".into()),
                reason: None,
            },
        ),
    ])
    .await;
    assert!(b2.event_matches.iter().all(Option::is_some));
    assert_eq!(b2.ended.len(), 1);
    // Batch 3: a second match in one batch, interleaved.
    let b3 = check(vec![
        match_started(20, "k2", teams),
        match_started(21, "k3", teams),
        kill(22, Some("k2"), P1, P3),
        kill(23, Some("k3"), P2, P4),
        ev(
            24,
            Some("k2"),
            K::MatchEnded {
                winner_team_key: None,
                reason: None,
            },
        ),
    ])
    .await;
    assert_ne!(b3.event_matches[0], b3.event_matches[1]);
    assert_eq!(b3.event_matches[0], b3.event_matches[2]);
    assert_eq!(b3.event_matches[1], b3.event_matches[3]);
    assert_eq!(b3.event_matches[0], b3.event_matches[4]);
    // Every outbox row reloads to the same accepted seqs, touched set and ended list.
    let rows: Vec<(Vec<i64>, Vec<Uuid>, serde_json::Value)> =
        sqlx::query_as("SELECT seqs, touched, ended FROM realtime_outbox ORDER BY id")
            .fetch_all(&app.db)
            .await
            .unwrap();
    assert_eq!(rows.len(), 3);
    for ((seqs, touched, ended), out) in rows.iter().zip([&b1, &b2, &b3]) {
        let want: Vec<i64> = out.accepted.iter().map(|e| e.seq as i64).collect();
        assert_eq!(seqs, &want);
        let mut t: Vec<Uuid> = out.touched.iter().copied().collect();
        t.sort();
        let mut got = touched.clone();
        got.sort();
        assert_eq!(got, t);
        assert_eq!(ended.as_array().unwrap().len(), out.ended.len());
    }
}

// ================================================================== R94-06

/// R94-06: a notification never decides whether its fact commits. An `Rf` of 1,000 ids sent
/// through `BusTx::send` is chunked (150 per message) and the transaction commits; a message
/// that still cannot be encoded (a 300-id `Rf` sent standalone, bypassing the chunking) is
/// "not notified": `Ok`, counted, logged, and the RE-18 catch-up flag is raised.
#[tokio::test]
async fn an_encoder_error_never_aborts_the_fact() {
    let app = pg_app().await;
    let pg = app.state.bus.pg().unwrap().clone();
    let mut raw = raw_listener(&app).await;
    let big: Vec<Uuid> = (0..1000).map(|_| Uuid::new_v4()).collect();
    app.state
        .bus
        .transact_owned(&app.db, |mut tx| {
            let f = big.clone();
            async move {
                let r = tx.send(Message::Rf { families: f }).await;
                (tx, r)
            }
        })
        .await
        .unwrap();
    let got = collect(&mut raw, Duration::from_millis(500)).await;
    let ids: usize = got
        .iter()
        .map(|m| match m {
            Message::Rf { families } => {
                assert!(families.len() <= bus::RF_CHUNK);
                families.len()
            }
            _ => 0,
        })
        .sum();
    assert_eq!(got.len(), 7, "1000 ids in chunks of 150");
    assert_eq!(ids, 1000);
    assert_eq!(pg.stats().encode_failures(), 0);
    assert!(!pg.catch_up_flag());

    // A residual over-cap payload: Ok, counted, flagged, nothing on the wire.
    let over: Vec<Uuid> = (0..300).map(|_| Uuid::new_v4()).collect();
    pg.send_standalone(&app.db, Message::Rf { families: over })
        .await
        .expect("an encode error is not an error of the caller");
    assert_eq!(pg.stats().encode_failures(), 1);
    assert!(pg.catch_up_flag(), "the RE-18 flag is raised");
    assert!(
        collect(&mut raw, Duration::from_millis(300))
            .await
            .is_empty()
    );
}

// ================================================================== single mode

/// `single` mode stays byte-for-byte: with every new producer path exercised (logout, role
/// change style revocation, refresh reuse, quarantine, ingest with accepted events), nothing is
/// notified on the channel and none of the four cluster tables gets a row.
#[tokio::test]
async fn single_mode_producers_send_no_notify_and_write_no_cluster_rows() {
    let app = TestApp::spawn().await;
    assert!(!app.state.bus.is_cluster());
    let mut raw = raw_listener(&app).await;
    let admin = app.login_as(ADMIN, &[Role::Admin]).await;
    let p1 = app.login(P1).await;
    for s in [P2, P3, P4] {
        app.login(s).await;
    }

    // Revocations: logout, `revoke_user_families`, refresh reuse. The direct hub close stays.
    let s_out = app.login(76561198000000010).await;
    let fam: Uuid = sqlx::query_scalar("SELECT id FROM token_families WHERE user_id = $1")
        .bind(s_out.user_id.0)
        .fetch_one(&app.db)
        .await
        .unwrap();
    let mut sock = app
        .state
        .hub
        .subscribe_session(s_out.user_id, false, Some(fam));
    assert_eq!(logout(&app, &s_out).await, 204);
    assert_eq!(
        revoked_within(&mut sock, Duration::from_millis(500)).await,
        Some(GoodbyeReason::SessionRevoked)
    );
    let (u, f) = user_with_family(&app, 76561198000000011).await;
    let mut sock = app.state.hub.subscribe_session(u, false, Some(f));
    csl_api::auth::revoke_user_families(&app.state, u, None, "roles_changed")
        .await
        .unwrap();
    assert_eq!(
        revoked_within(&mut sock, Duration::from_millis(500)).await,
        Some(GoodbyeReason::SessionRevoked)
    );
    let s_reuse = app.login(76561198000000012).await;
    assert_eq!(refresh(&app, &s_reuse.tokens.refresh_token).await, 200);
    assert_eq!(refresh(&app, &s_reuse.tokens.refresh_token).await, 401);

    // Quarantine: the owner's socket is told by the direct hub call.
    let (liar, _key) = clip_to_quarantine(&app, &p1).await;
    let mut owner = app.state.hub.subscribe(p1.user_id);
    let rep = csl_api::verifier::run_once(&app.state).await.unwrap();
    assert_eq!(rep.mismatched, 1);
    assert_eq!(
        recv_within(&mut owner.rx, Duration::from_secs(2)).await,
        Some(ServerMessage::ClipQuarantined {
            clip_id: liar.id,
            reason: "sha256_mismatch".into()
        })
    );

    // Ingest: the direct realtime fan-out stays, with no outbox row.
    let srv = scripted_server(&app, &admin, "single").await;
    let mut member = app.state.hub.subscribe(p1.user_id);
    for events in match_script(srv.server, "single-m", now_ms()) {
        let r = app
            .send_batch(srv.server, &srv.secret, &batch(srv.server, events))
            .await;
        assert_eq!(r.status(), 200);
    }
    let got = drain(&mut member.rx, Duration::from_millis(500)).await;
    assert!(
        got.iter()
            .any(|m| matches!(m, ServerMessage::MatchUpdate { .. })),
        "{got:#?}"
    );

    assert!(
        collect(&mut raw, Duration::from_millis(500))
            .await
            .is_empty(),
        "single mode never notifies"
    );
    for t in [
        "realtime_outbox",
        "api_instances",
        "engine_stats_snapshots",
        "maintenance_runs",
    ] {
        assert_eq!(count(&app.db, t).await, 0, "{t} stays empty in single mode");
    }
    let locks: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_locks WHERE locktype = 'advisory' AND granted
           AND database = (SELECT oid FROM pg_database WHERE datname = current_database())",
    )
    .fetch_one(&app.db)
    .await
    .unwrap();
    assert_eq!(locks, 0);
}

// ============================================ task 17 as rewritten by task 20 (T2.99): outage

/// A pair of instances: A's listener runs behind a relay (so a test can make it fail) and
/// A's socket-holding state is `app`; B is healthy.
struct Pair {
    app: TestApp,
    relay: Relay,
    a: Node,
    a_handlers: Arc<Wrapped>,
    b: Option<Node>,
}

async fn pair(with_b: bool, tune: impl Fn(&mut ClusterConfig)) -> Pair {
    let app = pg_app().await;
    let rl = relay().await;
    let a_handlers = Wrapped::new(&app.state);
    let mut cfg = fast(&app);
    cfg.listener_url = via_relay(&app, &rl);
    tune(&mut cfg);
    let a = Node::start(&app.state, cfg, a_handlers.clone()).await;
    let b = if with_b {
        let b_state = second_state(&app);
        let mut c = fast(&app);
        tune(&mut c);
        Some(Node::plain(&b_state, c).await)
    } else {
        None
    };
    a.wait_listening().await;
    if let Some(b) = &b {
        b.wait_listening().await;
    }
    Pair {
        app,
        relay: rl,
        a,
        a_handlers,
        b,
    }
}

/// An instant at which A's condition 1(b) holds: the listener has been down for more than the
/// listener window. Injected "now" values are built from the real down clock, so no test sleeps
/// the 15 s of the ADR.
fn past_listener_window(s: &ClusterStatus) -> tokio::time::Instant {
    s.listener_down_since().expect("the listener is down")
        + s.config().listener_down_window
        + Duration::from_millis(1)
}

/// Wait until condition 2 holds for `n` (a peer's stored `echo_at` is fresh and at least the
/// lead later than `n`'s own in-memory one).
async fn wait_condition2(db: &PgPool, n: &Node) {
    let s = n.status.clone();
    wait_for("condition 2 holds", async || {
        let cfg = s.config();
        csl_api::cluster::runtime::condition2(
            db,
            s.bus().instance(),
            s.echo_at(),
            cfg.peer_echo_window,
            cfg.peer_echo_lead,
        )
        .await
        .unwrap()
    })
    .await;
}

impl Pair {
    /// Make A's listener fail: stop forwarding and wait until it is down.
    async fn cut_listener(&self) {
        // The background task's first tick (at start-up, possibly before the listener was
        // up) may have started a clock; a tick while listening clears it.
        assert!(self.a.status.listening());
        assert!(
            !self
                .a
                .status
                .outage_tick_at(tokio::time::Instant::now())
                .await
        );
        self.relay.paused.store(true, Ordering::SeqCst);
        wait_for("A's listener is down", async || !self.a.status.listening()).await;
    }
    async fn finish(self) {
        self.relay.paused.store(false, Ordering::SeqCst);
        self.a.stop().await;
        if let Some(b) = self.b {
            b.stop().await;
        }
    }
}

/// A's readiness has answered 503 at every evaluation for the outage time while B's bus works
/// (condition 2) and the pool answers: the sockets get `Goodbye { server_shutdown }` once per
/// outage, the instance keeps serving, and a later outage is answered again. An own echo ends
/// an outage. Driven with an injected clock: no sleeping for the 15 s.
#[tokio::test]
async fn a_listener_outage_with_a_healthy_peer_says_goodbye_once_per_outage() {
    let p = pair(true, |c| {
        c.outage_check = Duration::from_secs(3600); // the test drives the clock
    })
    .await;
    let user = p.app.login(P1).await;
    let mut sock = p.app.state.hub.subscribe(user.user_id);
    let after = p.a.status.config().goodbye_after_unready;

    p.cut_listener().await;
    wait_condition2(&p.app.db, &p.a).await;
    let t0 = past_listener_window(&p.a.status);
    assert!(
        !p.a.status.outage_tick_at(t0).await,
        "readiness has just turned 503; the 503 clock starts here"
    );
    assert!(!p.a.status.ready_at(t0).await);
    assert!(
        !p.a.status
            .outage_tick_at(t0 + after - Duration::from_millis(1))
            .await
    );
    assert!(
        revoked_within(&mut sock, Duration::from_millis(50))
            .await
            .is_none()
    );
    assert!(
        p.a.status.outage_tick_at(t0 + after).await,
        "told them after 503 for the outage time"
    );
    assert_eq!(
        revoked_within(&mut sock, Duration::from_secs(1)).await,
        Some(GoodbyeReason::ServerShutdown)
    );
    // Once per outage.
    assert!(!p.a.status.outage_tick_at(t0 + after * 2).await);
    assert_eq!(p.a.status.outage_goodbyes(), 1);
    assert_eq!(p.a_handlers.outage_calls.load(Ordering::SeqCst), 1);
    // The instance keeps serving: the hub is not closing, a new socket is accepted.
    assert!(!p.app.state.hub.is_closing());
    let mut later = p.app.state.hub.subscribe(user.user_id);
    assert!(
        revoked_within(&mut later, Duration::from_millis(100))
            .await
            .is_none()
    );

    // The listener comes back and echoes: the outage is over. A second outage is a new one.
    p.relay.paused.store(false, Ordering::SeqCst);
    let echoes = p.a.status.echoes();
    wait_for("A echoes again", async || {
        p.a.status.listening() && p.a.status.echoes() > echoes
    })
    .await;
    assert!(!p.a.status.outage_tick_at(t0 + after * 3).await);
    p.cut_listener().await;
    wait_condition2(&p.app.db, &p.a).await;
    let t1 = past_listener_window(&p.a.status) + after * 4;
    assert!(!p.a.status.outage_tick_at(t1).await);
    assert!(p.a.status.outage_tick_at(t1 + after).await);
    assert_eq!(
        revoked_within(&mut later, Duration::from_secs(1)).await,
        Some(GoodbyeReason::ServerShutdown)
    );
    assert_eq!(p.a.status.outage_goodbyes(), 2);
    p.finish().await;
}

/// The background task does it on its own, at the configured times.
#[tokio::test]
async fn the_outage_task_sends_the_goodbye_by_itself() {
    let p = pair(true, |_| {}).await; // 503 for 800 ms, checked every 50 ms
    let user = p.app.login(P1).await;
    let mut sock = p.app.state.hub.subscribe(user.user_id);
    let t = Instant::now();
    p.cut_listener().await;
    assert_eq!(
        revoked_within(&mut sock, Duration::from_secs(15)).await,
        Some(GoodbyeReason::ServerShutdown)
    );
    // At least the 503 time after the cut (readiness itself turns 503 only after the echo
    // window and the peer's lead).
    assert!(
        t.elapsed() >= Duration::from_millis(800),
        "{:?} losses {} unechoed {:?} down {:?} echoes {}",
        t.elapsed(),
        p.a.status.listener_losses(),
        p.a.status.unechoed_since().map(|x| x.elapsed()),
        p.a.status.listener_down_since().map(|x| x.elapsed()),
        p.a.status.echoes()
    );
    p.finish().await;
}

/// Not closed when no other instance is live: a cluster-wide bus fault must not close sockets
/// into a cluster without a ready instance.
#[tokio::test]
async fn no_goodbye_when_no_other_instance_is_live() {
    let p = pair(false, |c| c.outage_check = Duration::from_secs(3600)).await;
    let user = p.app.login(P1).await;
    let mut sock = p.app.state.hub.subscribe(user.user_id);
    let after = p.a.status.config().goodbye_after_unready;
    p.cut_listener().await;
    let t0 = past_listener_window(&p.a.status);
    assert!(!p.a.status.outage_tick_at(t0).await);
    assert!(p.a.status.ready_at(t0).await, "no peer: stays ready");
    assert!(!p.a.status.outage_tick_at(t0 + after * 5).await);
    assert!(
        revoked_within(&mut sock, Duration::from_millis(200))
            .await
            .is_none()
    );
    assert_eq!(p.a.status.outage_goodbyes(), 0);
    p.finish().await;
}

/// With the default peer window (no shortened 1.5 s window any more, T2.99 item 2): every
/// instance's listener goes down at about the same time, so no peer's `echo_at` is later than
/// the own one by the lead. Every instance answers 200 at every poll and none says `Goodbye`.
/// When B's bus works again within the same outage, A has a healthy peer and answers.
#[tokio::test]
async fn no_goodbye_when_every_instances_listener_is_down() {
    let app = pg_app().await;
    let (ra, rb) = (relay().await, relay().await);
    let b_state = second_state(&app);
    let (mut ca, mut cb) = (fast(&app), fast(&app));
    ca.listener_url = via_relay(&app, &ra);
    cb.listener_url = via_relay(&app, &rb);
    for c in [&mut ca, &mut cb] {
        c.outage_check = Duration::from_secs(3600);
    }
    assert_eq!(
        ca.peer_echo_window,
        Duration::from_secs(5),
        "the harness default, not a shortened window"
    );
    let ha = Wrapped::new(&app.state);
    let a = Node::start(&app.state, ca, ha).await;
    let b = Node::plain(&b_state, cb).await;
    a.wait_listening().await;
    b.wait_listening().await;
    let user = app.login(P1).await;
    let mut sock = app.state.hub.subscribe(user.user_id);
    let after = a.status.config().goodbye_after_unready;

    ra.paused.store(true, Ordering::SeqCst);
    rb.paused.store(true, Ordering::SeqCst);
    wait_for("both listeners down", async || {
        !a.status.listening() && !b.status.listening()
    })
    .await;
    // Let B's stored echo_at settle (its upsert runs every 100 ms): it is not later than A's by
    // the lead, so for the whole window condition 2 is false on both.
    tokio::time::sleep(Duration::from_millis(400)).await;
    let t0 = past_listener_window(&a.status);
    for k in 0..4 {
        let now = t0 + after * k;
        assert!(!a.status.outage_tick_at(now).await);
        assert!(a.status.ready_at(now).await, "A answers 200 at every poll");
        assert!(b.status.ready_at(now).await, "B answers 200 at every poll");
    }
    assert!(
        revoked_within(&mut sock, Duration::from_millis(200))
            .await
            .is_none()
    );

    // B's bus recovers within the same outage: now there is a peer whose bus worked after A's
    // stopped.
    rb.paused.store(false, Ordering::SeqCst);
    wait_for("B echoes again", async || {
        b.status.listening() && b.status.echoes() >= 2
    })
    .await;
    wait_condition2(&app.db, &a).await;
    let t1 = t0 + after * 10;
    assert!(!a.status.outage_tick_at(t1).await);
    assert!(a.status.outage_tick_at(t1 + after).await);
    assert_eq!(
        revoked_within(&mut sock, Duration::from_secs(1)).await,
        Some(GoodbyeReason::ServerShutdown)
    );
    ra.paused.store(false, Ordering::SeqCst);
    a.stop().await;
    b.stop().await;
}

/// Not closed when the database is unreachable: the instance keeps its sockets (nothing reaches
/// them meanwhile, and closing everything in a cluster-wide database outage would only cause a
/// reconnect storm). Once it answers again the 503 clock starts, and the `Goodbye` follows.
#[tokio::test]
async fn no_goodbye_when_the_database_is_unreachable() {
    let app = pg_app().await;
    let main_relay = relay().await;
    let b_state = second_state(&app);
    // A's main pool goes through a relay we can cut; its listener is cut separately.
    let listener_relay = relay().await;
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(2)
        .acquire_timeout(Duration::from_millis(500))
        .connect(&{
            let mut u = url::Url::parse(app.cfg.session_url()).unwrap();
            u.set_port(Some(main_relay.port)).unwrap();
            u.to_string()
        })
        .await
        .unwrap();
    let mut cfg = fast(&app);
    cfg.listener_url = via_relay(&app, &listener_relay);
    cfg.outage_check = Duration::from_secs(3600);
    cfg.op_timeout = Duration::from_millis(700);
    let handlers = Wrapped::new(&app.state);
    let bus = app.state.bus.pg().unwrap().clone();
    let cluster = Cluster::start(cfg, pool, bus, handlers.clone())
        .await
        .unwrap();
    let a = cluster.status();
    let b = Node::plain(&b_state, fast(&app)).await;
    wait_for("A listens", async || a.listening() && a.echoes() >= 1).await;
    b.wait_listening().await;
    let user = app.login(P1).await;
    let mut sock = app.state.hub.subscribe(user.user_id);
    let after = a.config().goodbye_after_unready;

    listener_relay.paused.store(true, Ordering::SeqCst);
    wait_for("A's listener is down", async || !a.listening()).await;
    main_relay.paused.store(true, Ordering::SeqCst); // A's pool no longer answers
    let t0 = past_listener_window(&a);
    assert!(!a.outage_tick_at(t0).await);
    assert!(
        !a.outage_tick_at(t0 + after * 2).await,
        "the pool does not answer: the sockets are kept"
    );
    assert!(
        revoked_within(&mut sock, Duration::from_millis(200))
            .await
            .is_none()
    );
    assert_eq!(handlers.outage_calls.load(Ordering::SeqCst), 0);

    // The database answers again: readiness is 503 again (B is healthy), and the same outage is
    // answered after the outage time.
    main_relay.paused.store(false, Ordering::SeqCst);
    let (pool_ok, s) = (a.clone(), t0 + after * 3);
    wait_for("A is 503 again", async || !pool_ok.ready_at(s).await).await;
    assert!(!a.outage_tick_at(s).await);
    assert!(a.outage_tick_at(s + after).await);
    assert_eq!(
        revoked_within(&mut sock, Duration::from_secs(1)).await,
        Some(GoodbyeReason::ServerShutdown)
    );
    listener_relay.paused.store(false, Ordering::SeqCst);
    cluster.shutdown().await;
    b.stop().await;
}
