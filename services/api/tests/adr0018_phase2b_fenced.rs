//! ADR-0018 phase 2b (T2.104 step 2), T2.103 rulings 1 and 4: row errors of the fenced writes
//! are skipped and counted instead of demoting (classes 22, 23, 54), a server error that is not
//! a row error demotes once per key (the 10 min backstop), the pool `hb` has the RE-19 form,
//! and the TCP options are applied with `SET` after connect (R102-08).
//!
//! Each test has its own fresh database, so advisory locks never collide.

// These tests drive the debug-only test hooks (`cfg(debug_assertions)`); a release build of
// the test targets compiles them out (R105-01).
#![cfg(debug_assertions)]
mod common;

use common::*;
use csl_api::cluster::leader::{HighlightRow, LeaderError, Role, SnapshotRow};
use csl_api::cluster::{Cluster, ClusterConfig, ClusterStatus, Message};
use csl_api::config::ClusterMode;
use csl_api::state::AppState;
use serde_json::json;
use sqlx::PgPool;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use uuid::Uuid;

// ------------------------------------------------------------------ harness

async fn wait_for(what: &str, mut cond: impl AsyncFnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !cond().await {
        assert!(Instant::now() < deadline, "timed out waiting for: {what}");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

async fn pg_app() -> TestApp {
    TestApp::spawn_with(|c| c.cluster_mode = ClusterMode::Postgres).await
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

struct Node {
    cluster: Cluster,
    status: Arc<ClusterStatus>,
}

impl Node {
    async fn plain(state: &AppState, cfg: ClusterConfig) -> Node {
        let bus = state.bus.pg().expect("postgres-mode state").clone();
        let handlers = Arc::new(csl_api::cluster::StateHandlers::new(state.clone()));
        let cluster = Cluster::start(cfg, state.db.clone(), bus, handlers)
            .await
            .expect("cluster starts");
        let status = cluster.status();
        Node { cluster, status }
    }

    async fn stop(self) {
        self.cluster.shutdown().await;
    }
}

async fn holds_both(s: &Arc<ClusterStatus>) {
    wait_for("both roles held", async || {
        s.holds(Role::Engine) && s.holds(Role::Maintenance)
    })
    .await;
}

async fn count(db: &PgPool, sql: &str) -> i64 {
    sqlx::query_scalar(sql).fetch_one(db).await.unwrap()
}

const TITLE: &str = "Fenced row error highlight";

fn hl_row(id: Uuid, user_id: Option<Uuid>) -> HighlightRow {
    HighlightRow {
        id,
        user_id,
        player_steam_id: 76561198000000001,
        match_id: None,
        round: Some(2),
        score: 71.5,
        kinds: vec!["kill".to_owned()],
        title: TITLE.to_owned(),
        window_start: 1_000,
        window_end: 9_000,
        peak_ms: 5_000,
        event_ids: vec![Uuid::new_v4()],
        body: json!({ "id": id }),
        created_at: 1_700_000_000_000,
        server_id: Uuid::new_v4(),
    }
}

fn snap(server: Uuid, bad: bool) -> SnapshotRow {
    SnapshotRow {
        server_id: server,
        snapshot: json!({ "bad": if bad { "1" } else { "0" } }),
        taken_at: 1_700_000_000_000,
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

/// Logs of every thread (the runtime tasks run on worker threads).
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

/// One process-wide capture (global default subscriber, installed once). A thread-default
/// subscriber races callsite-interest caching with parallel tests, so a line can go missing;
/// a global one never does. Parallel tests share it, so assert on lines keyed on a unique id.
fn global_logs() -> LogBuf {
    static BUF: std::sync::OnceLock<LogBuf> = std::sync::OnceLock::new();
    BUF.get_or_init(|| {
        let buf = LogBuf::default();
        tracing::subscriber::set_global_default(
            tracing_subscriber::fmt()
                .with_writer(buf.clone())
                .with_ansi(false)
                .with_max_level(tracing::Level::INFO)
                .finish(),
        )
        .expect("no other global subscriber in this test binary");
        buf
    })
    .clone()
}

/// A test-only trigger that makes a write fail with `code` when `cond` holds on `NEW`.
async fn poison(db: &PgPool, table: &str, cond: &str, code: &str) {
    let f = format!("poison_{table}_{}", code.to_lowercase());
    for sql in [
        format!(
            "CREATE FUNCTION {f}() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN
                 IF {cond} THEN
                     RAISE EXCEPTION 'test: poison row' USING ERRCODE = '{code}';
                 END IF;
                 RETURN NEW; END $$"
        ),
        format!(
            "CREATE TRIGGER {f} BEFORE INSERT OR UPDATE ON {table}
                 FOR EACH ROW EXECUTE FUNCTION {f}()"
        ),
    ] {
        sqlx::query(&sql).execute(db).await.unwrap();
    }
}

async fn idle_in_transaction(db: &PgPool) -> i64 {
    count(
        db,
        "SELECT count(*) FROM pg_stat_activity
          WHERE datname = current_database() AND state LIKE 'idle in transaction%'",
    )
    .await
}

// ================================================================== highlights

/// A data error of the insert (FK `23503`: the owner is gone) is rolled back on the same
/// session, skipped, logged with ids and the SQLSTATE only, counted, and keeps the role.
#[tokio::test]
async fn a_class_23_error_of_the_highlight_insert_is_skipped_logged_and_counted() {
    let app = pg_app().await;
    let logs = global_logs();
    let a = Node::plain(&app.state, fast(&app)).await;
    holds_both(&a.status).await;
    let s = a.status.clone();
    let owner = Uuid::new_v4();
    let row = hl_row(Uuid::new_v4(), Some(owner));
    let (id, server) = (row.id, row.server_id);
    let r = s.fenced_highlight(row).await;
    assert_eq!(r.unwrap_err(), LeaderError::RowSkipped("23503".into()));
    assert_eq!(
        (s.demotions(), s.leader_sessions(), s.fenced_row_errors()),
        (0, 1, 1)
    );
    assert!(s.holds(Role::Engine) && s.holds(Role::Maintenance));
    assert_eq!(idle_in_transaction(&app.db).await, 0, "rolled back");
    // The buffer is shared with parallel tests: pick this test's line by its unique row id.
    let text = logs.text();
    let line = text
        .lines()
        .find(|l| l.contains("highlight insert rejected") && l.contains(&id.to_string()))
        .unwrap_or_else(|| panic!("one error line for {id}; log:\n{text}"));
    assert!(line.contains(&server.to_string()));
    assert!(line.contains("23503"));
    assert!(
        !text.contains(TITLE) && !text.contains(&owner.to_string()),
        "no title and no user id in the log"
    );
    // The same session carries the next one.
    let o = s.fenced_highlight(hl_row(Uuid::new_v4(), None)).await;
    assert!(o.is_ok_and(|o| o.inserted));
    assert_eq!(s.leader_sessions(), 1);
    a.stop().await;
}

/// A `54000` raised by the insert is a row error: not the commit-time queue-full case, so no
/// re-run, no flag, no demotion.
#[tokio::test]
async fn a_54000_raised_by_the_insert_is_a_row_error_and_never_re_run() {
    let app = pg_app().await;
    poison(&app.db, "highlights", "NEW.title = 'poison54'", "54000").await;
    let a = Node::plain(&app.state, fast(&app)).await;
    holds_both(&a.status).await;
    let s = a.status.clone();
    let mut row = hl_row(Uuid::new_v4(), None);
    row.title = "poison54".to_owned();
    let r = s.fenced_highlight(row).await;
    assert_eq!(r.unwrap_err(), LeaderError::RowSkipped("54000".into()));
    assert_eq!(app.state.bus.stats().full_queue_reruns(), 0, "not re-run");
    assert!(!app.state.bus.pg().unwrap().catch_up_flag(), "no flag");
    assert_eq!((s.demotions(), s.leader_sessions()), (0, 1));
    assert_eq!(idle_in_transaction(&app.db).await, 0);
    a.stop().await;
}

/// An unexpected server error of the insert (`XX000`) demotes, once per highlight id: the same
/// id on the same instance is a row error afterwards, another id demotes again.
#[tokio::test]
async fn an_unexpected_class_demotes_once_per_key_then_counts_as_a_row_error() {
    let app = pg_app().await;
    poison(&app.db, "highlights", "NEW.title = 'poisonxx'", "XX000").await;
    let a = Node::plain(&app.state, fast(&app)).await;
    holds_both(&a.status).await;
    let s = a.status.clone();
    let mut row = hl_row(Uuid::new_v4(), None);
    row.title = "poisonxx".to_owned();
    let r = s.fenced_highlight(row.clone()).await;
    assert!(matches!(r, Err(LeaderError::Database(_))), "{r:?}");
    assert_eq!(s.demotions(), 1);
    // The same instance competes again on a new session (the set survives the demotion).
    wait_for("the roles are back", async || {
        s.holds(Role::Engine) && s.leader_sessions() >= 2
    })
    .await;
    let r = s.fenced_highlight(row.clone()).await;
    assert_eq!(r.unwrap_err(), LeaderError::RowSkipped("XX000".into()));
    assert_eq!(s.demotions(), 1, "demoted at most once per key");
    assert!(s.holds(Role::Engine));
    // Another id is another key.
    let mut other = row;
    other.id = Uuid::new_v4();
    let r = s.fenced_highlight(other).await;
    assert!(matches!(r, Err(LeaderError::Database(_))), "{r:?}");
    assert_eq!(s.demotions(), 2);
    a.stop().await;
}

// ================================================================== snapshots and stats

/// A bad snapshot row does not stop the others: the batch is retried row by row once, the bad
/// row is skipped and counted, and its log line appears at most once per server per 60 s.
#[tokio::test]
async fn a_bad_snapshot_row_is_skipped_and_the_others_are_written() {
    let app = pg_app().await;
    poison(
        &app.db,
        "highlight_engine_snapshots",
        "NEW.snapshot->>'bad' = '1'",
        "22023",
    )
    .await;
    let (logs, _g) = capture_logs();
    let a = Node::plain(&app.state, fast(&app)).await;
    holds_both(&a.status).await;
    let s = a.status.clone();
    let (good1, bad, good2) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    let rows = vec![snap(good1, false), snap(bad, true), snap(good2, false)];
    assert_eq!(s.fenced_snapshots(rows.clone()).await.unwrap(), 2);
    assert_eq!(s.fenced_row_errors(), 1);
    assert_eq!(
        count(&app.db, "SELECT count(*) FROM highlight_engine_snapshots").await,
        2
    );
    assert_eq!((s.demotions(), s.leader_sessions()), (0, 1));
    // The next flush fails for the same row again: counted again, logged once.
    assert_eq!(s.fenced_snapshots(rows).await.unwrap(), 2);
    assert_eq!(s.fenced_row_errors(), 2);
    let logged = logs
        .text()
        .lines()
        .filter(|l| l.contains("engine snapshot rejected"))
        .count();
    assert_eq!(logged, 1, "at most once per server per 60 s");
    a.stop().await;
}

/// A row error of the stats write is skipped and counted; the next write goes through.
#[tokio::test]
async fn a_row_error_of_the_stats_write_is_skipped() {
    let app = pg_app().await;
    poison(
        &app.db,
        "engine_stats_snapshots",
        "NEW.stats->>'bad' = '1'",
        "22P05",
    )
    .await;
    let a = Node::plain(&app.state, fast(&app)).await;
    holds_both(&a.status).await;
    let s = a.status.clone();
    let r = s.fenced_stats(json!({ "bad": "1" })).await;
    assert_eq!(r.unwrap_err(), LeaderError::RowSkipped("22P05".into()));
    assert_eq!(s.fenced_row_errors(), 1);
    assert_eq!((s.demotions(), s.leader_sessions()), (0, 1));
    s.fenced_stats(json!({ "bad": "0" })).await.unwrap();
    assert_eq!(
        count(&app.db, "SELECT count(*) FROM engine_stats_snapshots").await,
        1
    );
    a.stop().await;
}

/// Connection-level failures are not row errors: a terminated session is no skip.
#[tokio::test]
async fn a_terminated_leader_session_still_demotes_and_is_no_row_error() {
    let app = pg_app().await;
    let a = Node::plain(&app.state, fast(&app)).await;
    holds_both(&a.status).await;
    let s = a.status.clone();
    // Terminate the leader session's backend: the next write fails at the connection.
    sqlx::query(
        "SELECT pg_terminate_backend(pid) FROM pg_stat_activity
          WHERE datname = current_database() AND application_name LIKE 'csl-api-leader%'",
    )
    .execute(&app.db)
    .await
    .unwrap();
    let r = s.fenced_stats(json!({ "n": 1 })).await;
    assert!(
        matches!(
            r,
            Err(LeaderError::Database(_) | LeaderError::NotLeader(_) | LeaderError::Fenced)
        ),
        "{r:?}"
    );
    assert_eq!(s.fenced_row_errors(), 0);
    a.stop().await;
}

// ================================================================== pool hb

/// Ruling 1: the pool `hb` runs in the RE-19 form (`synchronous_commit = off`), carries no `c`,
/// and goes out at most once per interval. The hook fails the transaction when the setting is
/// not `off`, so a durable pool `hb` would never count.
#[tokio::test]
async fn the_pool_hb_is_non_durable_never_carries_c_and_runs_once_per_interval() {
    let app = pg_app().await;
    let seen_c = Arc::new(AtomicU64::new(0));
    {
        let seen_c = seen_c.clone();
        app.state
            .bus
            .pg()
            .unwrap()
            .set_test_hook(Some(Arc::new(move |m: &Message| match m {
                Message::Hb { n, catch_up, .. } if *n > 0 => {
                    seen_c.fetch_max(u64::from(*catch_up), Ordering::SeqCst);
                    Some(
                        "DO $$ BEGIN IF current_setting('synchronous_commit') <> 'off' THEN \
                         RAISE EXCEPTION 'durable hb'; END IF; END $$"
                            .to_owned(),
                    )
                }
                _ => None,
            })));
    }
    let mut cfg = fast(&app);
    // No leader session at all, the listener is fine.
    cfg.leader_url = "postgres://postgres:postgres@127.0.0.1:1/none".to_owned();
    let a = Node::plain(&app.state, cfg).await;
    let s = a.status.clone();
    wait_for("pool hb started", async || s.pool_hbs() >= 2).await;
    let p0 = s.pool_hbs();
    tokio::time::sleep(Duration::from_secs(2)).await;
    let sent = s.pool_hbs() - p0;
    assert!(sent >= 5, "the pool hb keeps going: {sent}");
    assert!(sent <= 22, "{sent} pool hb in 2 s with a 100 ms interval");
    assert_eq!(seen_c.load(Ordering::SeqCst), 0, "never `c`");
    a.stop().await;
}

// ================================================================== R102-08

/// The TCP options are applied with `SET` after connect on the listener and the leader
/// session, so the read-back finds all four (no warning) without startup `options`.
#[tokio::test]
async fn the_tcp_options_are_applied_after_connect_and_read_back() {
    let app = pg_app().await;
    let (logs, _g) = capture_logs();
    let a = Node::plain(&app.state, fast(&app)).await;
    holds_both(&a.status).await;
    assert_eq!(a.status.tcp_warnings(), 0, "{}", logs.text());
    assert!(!logs.text().contains("TCP setting not applied"));
    a.stop().await;
}
