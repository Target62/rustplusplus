//! T2.97 (Agent 11, independent review of ADR-0018 phase 1b and the T2.95 fixes): tests for
//! `docs/reviews/review-2026-12-07-adr0018-phase1b.md`.
//!
//! * `r97_*` demonstrate new findings. Each fails against the code as reviewed, at the
//!   assertion that states the requirement, and is `#[ignore]`d with its finding id; Agent 08
//!   removes the `#[ignore]` with the fix. Run them with
//!   `cargo test -p csl-api --test adr0018_review_t297 -- --ignored`.
//! * `r94_10_*` guards a T2.95 fix that had no dedicated test. It passes on the reviewed code
//!   and failed when the fix was reverted locally (method in the review, §5).
mod common;

use common::*;
use csl_api::cluster::handlers::StateHandlers;
use csl_api::cluster::{Bus, Cluster, ClusterConfig};
use csl_api::config::ClusterMode;
use sqlx::postgres::PgPoolOptions;
use sqlx::{Connection, PgConnection};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, Instant};
use uuid::Uuid;

const P1: u64 = 76561198000000001;

async fn wait_for(what: &str, limit: Duration, mut cond: impl AsyncFnMut() -> bool) {
    let deadline = Instant::now() + limit;
    while !cond().await {
        assert!(Instant::now() < deadline, "timed out waiting for: {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Backends of this test database that sit in an open transaction between statements.
async fn idle_in_transaction(app: &TestApp) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM pg_stat_activity
          WHERE datname = current_database() AND state LIKE 'idle in transaction%'",
    )
    .fetch_one(&app.db)
    .await
    .unwrap()
}

// ================================================================== R97-01

/// R97-01: `Bus::transact_owned` opens its transaction with a raw `BEGIN` on a pool
/// connection. sqlx does not know about that transaction, so when the future is dropped in the
/// middle of the body (axum's `TimeoutLayer`, a client that disconnects), the connection goes
/// back to the pool **inside the open transaction**: its row locks stay held and the next
/// borrower's statements run in it, so an unrelated `COMMIT` commits the half-done body. With
/// `pool.begin()` (the code before T2.93, and `Bus::transact`) the dropped `Transaction` queues
/// a `ROLLBACK` that the pool's release ping flushes. This is `single` mode, the default.
#[tokio::test]
async fn r97_01_a_cancelled_transact_owned_body_never_commits() {
    let app = TestApp::spawn().await;
    assert!(!app.state.bus.is_cluster(), "single mode");
    sqlx::query("CREATE TABLE t297 (id int PRIMARY KEY, v int NOT NULL)")
        .execute(&app.db)
        .await
        .unwrap();
    sqlx::query("INSERT INTO t297 VALUES (1, 0), (2, 0)")
        .execute(&app.db)
        .await
        .unwrap();
    // One connection, so the next borrower is certainly the one the cancelled body used.
    let pool = PgPoolOptions::new()
        .max_connections(1)
        .connect(&app.cfg.database_url)
        .await
        .unwrap();

    // Control: `pool.begin()` (today's producers before T2.93) rolls a cancelled body back.
    let cancelled = tokio::time::timeout(Duration::from_millis(300), async {
        let mut tx = pool.begin().await.unwrap();
        sqlx::query("UPDATE t297 SET v = 1 WHERE id = 1")
            .execute(&mut *tx)
            .await
            .unwrap();
        std::future::pending::<()>().await;
    })
    .await;
    assert!(cancelled.is_err());
    let mut t = pool.begin().await.unwrap();
    sqlx::query("SELECT 1").execute(&mut *t).await.unwrap();
    t.commit().await.unwrap();
    let v1: i32 = sqlx::query_scalar("SELECT v FROM t297 WHERE id = 1")
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert_eq!(
        v1, 0,
        "control: a cancelled pool.begin() body never commits"
    );

    // The same through the commit helper.
    let cancelled = tokio::time::timeout(
        Duration::from_millis(300),
        app.state.bus.transact_owned(&pool, |mut tx| async move {
            let r = sqlx::query("UPDATE t297 SET v = 1 WHERE id = 2")
                .execute(tx.conn())
                .await
                .map(|_| ());
            std::future::pending::<()>().await;
            (tx, r)
        }),
    )
    .await;
    assert!(cancelled.is_err(), "the body was cancelled");
    // The next borrower. T2.98: the probe now runs in autocommit (`acquire`); inside a fresh
    // `pool.begin()` the condition `xact_start < statement_timestamp()` is always true, so it
    // could not tell a leaked transaction from the borrower's own. The assertion is unchanged.
    let mut t = pool.acquire().await.unwrap();
    // Simple protocol (`raw_sql`): one message, so `xact_start == statement_timestamp()` in
    // autocommit; the extended protocol's Parse/Bind/Execute would make them differ.
    let in_tx_already: bool = {
        use sqlx::Row;
        sqlx::raw_sql(
            "SELECT xact_start < statement_timestamp() FROM pg_stat_activity
              WHERE pid = pg_backend_pid()",
        )
        .fetch_one(&mut *t)
        .await
        .unwrap()
        .get(0)
    };
    sqlx::query("COMMIT").execute(&mut *t).await.ok(); // the unrelated COMMIT
    drop(t);
    let v2: i32 = sqlx::query_scalar("SELECT v FROM t297 WHERE id = 2")
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert!(
        !in_tx_already && v2 == 0,
        "the cancelled body's transaction was still open when the connection was reused \
         ({in_tx_already}), and an unrelated COMMIT committed its write (v = {v2})"
    );
}

/// R97-01 through the real router: a logout whose revocation waits on a row lock is cut by the
/// request timeout (408). Before T2.93 the request's transaction was rolled back; now the
/// connection returns to the pool idle in a transaction that holds the family row's lock and
/// the uncommitted revocation, until some later borrower commits or rolls it back.
#[tokio::test]
async fn r97_01_a_logout_cut_by_the_request_timeout_leaves_no_open_transaction() {
    let app = TestApp::spawn_with(|c| c.request_timeout = Duration::from_millis(500)).await;
    let s = app.login(P1).await;
    let fam: Uuid = sqlx::query_scalar("SELECT id FROM token_families WHERE user_id = $1")
        .bind(s.user_id.0)
        .fetch_one(&app.db)
        .await
        .unwrap();
    // Another session holds the family row (e.g. a concurrent refresh rotation).
    let mut blocker = PgConnection::connect(&app.cfg.database_url).await.unwrap();
    sqlx::query("BEGIN").execute(&mut blocker).await.unwrap();
    sqlx::query("SELECT 1 FROM token_families WHERE id = $1 FOR UPDATE")
        .bind(fam)
        .execute(&mut blocker)
        .await
        .unwrap();
    let r = app
        .post_json(&s, "/v1/auth/logout", &serde_json::json!({}))
        .await;
    assert_eq!(
        r.status().as_u16(),
        408,
        "the request timeout cut the logout"
    );
    sqlx::query("COMMIT").execute(&mut blocker).await.unwrap();
    // The cut request's UPDATE now completes on its (pool) connection.
    tokio::time::sleep(Duration::from_millis(500)).await;
    let open = idle_in_transaction(&app).await;
    let mut probe = PgConnection::connect(&app.cfg.database_url).await.unwrap();
    sqlx::query("BEGIN").execute(&mut probe).await.unwrap();
    let lockable = sqlx::query("SELECT 1 FROM token_families WHERE id = $1 FOR UPDATE NOWAIT")
        .bind(fam)
        .execute(&mut probe)
        .await
        .is_ok();
    assert!(
        open == 0 && lockable,
        "{open} pool connection(s) idle in transaction; family row lockable: {lockable}"
    );
}

// ================================================================== R97-02

/// The test-only deferred trigger of the phase-1b tests: inserting into `test_notify_arm`
/// makes the commit fail with `54000`.
async fn arm_schema(app: &TestApp) {
    for sql in [
        "CREATE TABLE test_notify_arm (id int)",
        "CREATE FUNCTION test_fail_54000() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN
             RAISE EXCEPTION 'test: too many notifications in the NOTIFY queue'
                   USING ERRCODE = '54000'; END $$",
        "CREATE CONSTRAINT TRIGGER test_arm_54000 AFTER INSERT ON test_notify_arm
             DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION test_fail_54000()",
    ] {
        sqlx::query(sql).execute(&app.db).await.unwrap();
    }
}

/// R97-02: R94-12 was fixed in `Bus::transact` only. `Bus::transact_owned`, which every phase-1b
/// producer uses, still re-runs a body that sent nothing when its commit fails with `54000`
/// (counted as a full-queue re-run and logged at `error`, then the RE-18 flag is raised).
#[tokio::test]
async fn r97_02_transact_owned_does_not_rerun_a_body_that_sent_nothing() {
    let app = TestApp::spawn_with(|c| c.cluster_mode = ClusterMode::Postgres).await;
    arm_schema(&app).await;
    let bus = Bus::postgres(Uuid::new_v4());
    let runs = Arc::new(AtomicU32::new(0));
    let r = bus
        .transact_owned(&app.db, |mut tx| {
            let runs = runs.clone();
            async move {
                let k = runs.fetch_add(1, Ordering::SeqCst);
                // The first run arms a commit-time 54000 without sending anything.
                let r = if k == 0 {
                    sqlx::query("INSERT INTO test_notify_arm VALUES (1)")
                        .execute(tx.conn())
                        .await
                        .map(|_| ())
                } else {
                    Ok(())
                };
                (tx, r)
            }
        })
        .await;
    let pg = bus.pg().unwrap();
    assert!(
        runs.load(Ordering::SeqCst) == 1
            && pg.stats().full_queue_reruns() == 0
            && !pg.catch_up_flag()
            && r.is_err(),
        "nothing was notified, so the queue cannot be the cause: runs {}, re-runs {}, flag {}, \
         result {r:?}",
        runs.load(Ordering::SeqCst),
        pg.stats().full_queue_reruns(),
        pg.catch_up_flag()
    );
}

// ================================================================== R94-10 guard

/// A TCP relay to the local PostgreSQL that can hold every byte (a half-open path).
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

/// R94-10 (T2.95 fix, no dedicated test there): `hb` sends registered while the listener was
/// reconnecting can never echo. They are cleared when `LISTEN` is re-established, so the echo
/// watchdog does not kill the fresh listener for them. Here the listener path is held for
/// about 2 s (several heartbeats are sent meanwhile on the leader session), then heals: the
/// new listener must not be dropped again. Three rounds.
#[tokio::test]
async fn r94_10_stale_registrations_do_not_kill_the_fresh_listener() {
    let app = TestApp::spawn_with(|c| c.cluster_mode = ClusterMode::Postgres).await;
    let rl = relay().await;
    let mut cfg = ClusterConfig::new(app.cfg.session_url());
    cfg.hb_interval = Duration::from_millis(100);
    cfg.op_timeout = Duration::from_secs(5);
    cfg.echo_timeout = Duration::from_millis(600);
    cfg.catch_up_interval = Duration::from_millis(250);
    cfg.probe_timeout = Duration::from_secs(2);
    cfg.connect_timeout = Duration::from_secs(2);
    cfg.readiness_echo_window = Duration::from_millis(500);
    cfg.peer_echo_window = Duration::from_secs(5);
    cfg.peer_echo_lead = Duration::from_millis(500);
    cfg.listener_down_window = Duration::from_millis(500);
    cfg.instance_upsert = Duration::from_millis(100);
    cfg.backoff_start = Duration::from_millis(50);
    cfg.restart_delay = Duration::from_millis(50);
    let mut u = url::Url::parse(app.cfg.session_url()).unwrap();
    u.set_port(Some(rl.port)).unwrap();
    cfg.listener_url = u.to_string();
    let bus = app.state.bus.pg().unwrap().clone();
    let cluster = Cluster::start(
        cfg,
        app.db.clone(),
        bus,
        Arc::new(StateHandlers::new(app.state.clone())),
    )
    .await
    .expect("cluster starts");
    let s = cluster.status();
    wait_for("echoes", Duration::from_secs(10), async || s.echoes() >= 2).await;

    // Whether the watchdog ticks before the first echo of the fresh listener drains the stale
    // entries is a race (the R94-10 effect itself is), so the cycle runs three times.
    for round in 0..3 {
        // Half-open: the watchdog drops the listener; reconnects hang in the held relay while
        // the leader session keeps registering heartbeats.
        rl.paused.store(true, Ordering::SeqCst);
        wait_for("listener dropped", Duration::from_secs(10), async || {
            !s.listening()
        })
        .await;
        tokio::time::sleep(Duration::from_millis(1500)).await;
        // Every loss of an established listener from here on would be the fresh listener's.
        let losses = s.listener_losses();
        rl.paused.store(false, Ordering::SeqCst);
        wait_for(
            "the listener is back",
            Duration::from_secs(10),
            async || s.listening(),
        )
        .await;
        let echoes = s.echoes();
        wait_for("echoes again", Duration::from_secs(5), async || {
            s.echoes() > echoes + 3
        })
        .await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(
            s.listener_losses(),
            losses,
            "round {round}: the fresh listener was dropped for registrations made before it \
             listened"
        );
    }
    cluster.shutdown().await;
}
