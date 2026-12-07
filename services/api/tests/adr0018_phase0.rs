//! ADR-0018 phase 0 (T2.86, F-82): the cluster schema, the mixed-mode guard and the separate
//! refresh-counter ticker. `single` mode (the default) must stay unchanged.

// These tests drive the debug-only test hooks (`cfg(debug_assertions)`); a release build of
// the test targets compiles them out (R105-01).
#![cfg(debug_assertions)]
mod common;

use common::*;
use csl_api::cluster::{
    Guard, GuardConfig, LOCK_ENGINE, LOCK_MAINTENANCE, LOCK_SINGLE, single_instance_live,
};
use csl_api::config::ClusterMode;
use csl_contracts::api::Role;
use sqlx::{Connection, PgConnection};
use std::time::{Duration, Instant};

const P1: u64 = 76561198000000001;
const P2: u64 = 76561198000000002;
const P3: u64 = 76561198000000003;
const P4: u64 = 76561198000000004;

const CLUSTER_TABLES: [&str; 4] = [
    "realtime_outbox",
    "api_instances",
    "engine_stats_snapshots",
    "maintenance_runs",
];

async fn count(app: &TestApp, table: &str) -> i64 {
    sqlx::query_scalar(&format!("SELECT count(*) FROM {table}"))
        .fetch_one(&app.db)
        .await
        .unwrap()
}

/// Advisory locks (`CSLSINGL`, `CSLLDENG`, `CSLLDMNT` classes) currently held in this database,
/// as `(key, pid)`.
async fn guard_locks(app: &TestApp) -> Vec<(i64, i32)> {
    sqlx::query_as(
        "SELECT ((classid::bigint << 32) | objid::bigint), pid FROM pg_locks
          WHERE locktype = 'advisory' AND granted
            AND database = (SELECT oid FROM pg_database WHERE datname = current_database())
            AND classid IN (x'43534C53'::bigint::oid, x'43534C4C'::bigint::oid)
          ORDER BY 1",
    )
    .fetch_all(&app.db)
    .await
    .unwrap()
}

fn guard_cfg(app: &TestApp, mode: ClusterMode) -> GuardConfig {
    GuardConfig {
        mode,
        url: app.cfg.session_url().to_owned(),
        interval: Duration::from_millis(100),
        after_connect_sql: None,
    }
}

async fn wait_for(what: &str, mut cond: impl AsyncFnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(15);
    while !cond().await {
        assert!(Instant::now() < deadline, "timed out waiting for: {what}");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

// ------------------------------------------------------------------ migration

#[tokio::test]
async fn migration_adds_the_cluster_tables_and_indexes() {
    let app = TestApp::spawn().await;
    // api_instances is UNLOGGED ('u'), the others are ordinary tables ('p').
    for (table, persistence) in [
        ("realtime_outbox", "p"),
        ("api_instances", "u"),
        ("engine_stats_snapshots", "p"),
        ("maintenance_runs", "p"),
    ] {
        let p: Option<String> = sqlx::query_scalar(
            "SELECT relpersistence::text FROM pg_class
              WHERE relname = $1 AND relnamespace = 'public'::regnamespace",
        )
        .bind(table)
        .fetch_optional(&app.db)
        .await
        .unwrap();
        assert_eq!(p.as_deref(), Some(persistence), "{table}");
    }
    let cols = |table: &'static str| {
        let db = app.db.clone();
        async move {
            sqlx::query_scalar::<_, String>(
                "SELECT column_name::text || ' ' || data_type FROM information_schema.columns
                  WHERE table_schema = 'public' AND table_name = $1 ORDER BY ordinal_position",
            )
            .bind(table)
            .fetch_all(&db)
            .await
            .unwrap()
        }
    };
    assert_eq!(
        cols("realtime_outbox").await,
        [
            "id bigint",
            "created_at timestamp with time zone",
            "server_id uuid",
            "secret_epoch integer",
            "seqs ARRAY",
            "touched ARRAY",
            "ended jsonb",
            // T2.93 (migration 20261220100001): the resolved match id of each accepted event.
            "event_matches ARRAY"
        ]
    );
    assert_eq!(
        cols("api_instances").await,
        [
            "id uuid",
            "started_at timestamp with time zone",
            "last_seen_at timestamp with time zone",
            "version text",
            "roles ARRAY",
            "job_panics bigint",
            "leader_pid integer",
            "maintenance_since timestamp with time zone",
            "echo_at timestamp with time zone",
            "config_fp bytea",
            "key_check bytea"
        ]
    );
    assert_eq!(
        cols("engine_stats_snapshots").await,
        [
            "id smallint",
            "stats jsonb",
            "written_at timestamp with time zone"
        ]
    );
    assert_eq!(
        cols("maintenance_runs").await,
        [
            "job text",
            "last_success_at timestamp with time zone",
            "instance_id uuid"
        ]
    );
    // The singleton stats row: only id = 1 is accepted.
    let bad = sqlx::query(
        "INSERT INTO engine_stats_snapshots (id, stats, written_at) VALUES (2, '{}', now())",
    )
    .execute(&app.db)
    .await;
    assert!(bad.is_err(), "engine_stats_snapshots must be a singleton");

    let defs: Vec<String> = sqlx::query_scalar(
        "SELECT indexdef FROM pg_indexes WHERE schemaname = 'public'
            AND tablename IN ('realtime_outbox', 'highlights') ORDER BY indexname",
    )
    .fetch_all(&app.db)
    .await
    .unwrap();
    let has = |needle: &str| defs.iter().any(|d| d.contains(needle));
    assert!(
        has("ON public.realtime_outbox USING btree (created_at)"),
        "{defs:#?}"
    );
    assert!(
        has("ON public.realtime_outbox USING btree (server_id, id)"),
        "{defs:#?}"
    );
    assert!(
        defs.iter().any(
            |d| d.contains("ON public.highlights USING btree (created_at)")
                && d.contains("WHERE (status = ANY (ARRAY['detected'::text, 'delivered'::text]))")
        ),
        "{defs:#?}"
    );
}

/// The catch-up queries of ADR-0018 Decision 2 (steps 2 and 3) and the engine feed of RE-22 can
/// use the new indexes (the tables are empty, so the planner is told to avoid sequential scans;
/// this proves the indexes are usable for exactly these predicates, not their cost).
#[tokio::test]
async fn catch_up_queries_can_use_the_new_indexes() {
    let app = TestApp::spawn().await;
    let plan = |sql: &'static str| {
        let db = app.db.clone();
        async move {
            let mut c = db.acquire().await.unwrap();
            sqlx::query("SET enable_seqscan = off")
                .execute(&mut *c)
                .await
                .unwrap();
            sqlx::query_scalar::<_, String>(&format!("EXPLAIN {sql}"))
                .fetch_all(&mut *c)
                .await
                .unwrap()
                .join("\n")
        }
    };
    // Step 2: ids of the outbox rows in the window. The cutoff must be a bound parameter or a
    // stable expression: an inline `clock_timestamp()` is volatile and cannot use an index.
    let p = plan(
        "SELECT id FROM realtime_outbox
          WHERE created_at >= now() - interval '70 seconds'",
    )
    .await;
    assert!(p.contains("realtime_outbox_created_idx"), "{p}");
    // The engine leader's gap-free per-server feed (RE-22).
    let p = plan(
        "SELECT id FROM realtime_outbox
          WHERE server_id = '00000000-0000-0000-0000-000000000001' AND id > 5 AND id <= 9 ORDER BY id",
    )
    .await;
    assert!(p.contains("realtime_outbox_server_id_idx"), "{p}");
    // Step 3: recent highlights that may still need a push.
    let p = plan(
        "SELECT id, user_id, body, status, created_at FROM highlights
          WHERE status IN ('detected', 'delivered') AND created_at >= 1000",
    )
    .await;
    assert!(p.contains("highlights_push_created_idx"), "{p}");
}

// ----------------------------------------------------- single mode writes nothing

/// A normal flow in `single` mode (logins, a game server, a live match with kills, a clip, a
/// websocket, the prune job) leaves every new table empty. Building states takes no lock either.
#[tokio::test]
async fn single_mode_flow_never_writes_the_cluster_tables_and_takes_no_lock() {
    let app = TestApp::spawn().await;
    let admin = app.login_as(76561198000000099, &[Role::Admin]).await;
    let (sid, secret) = app.register_server(&admin, "eu-1").await;
    let events = vec![
        match_started(
            1,
            "m1",
            &[("a", "Alpha", &[P1, P2]), ("b", "Bravo", &[P3, P4])],
        ),
        kill(2, Some("m1"), P1, P3),
        kill(3, Some("m1"), P1, P4),
    ];
    let r = app.send_batch(sid, &secret, &batch(sid, events)).await;
    assert_eq!(r.status(), 200);
    let p1 = app.login(P1).await;
    assert_eq!(app.get(&p1, "/v1/me").await.status(), 200);
    assert_eq!(
        app.client
            .get(app.url("/health/ready"))
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    let c = sample_clip(1, 5 * 1024 * 1024);
    register_clip(&app, &p1, &c).await;
    // A second state over the same database, as every other test does, and the prune job.
    let other = csl_api::build_state(
        app.cfg.clone(),
        app.db.clone(),
        app.state.store.clone(),
        app.sink.clone(),
    )
    .unwrap();
    csl_api::maintenance::prune(&app.state).await.unwrap();
    csl_api::maintenance::prune(&other).await.unwrap();

    for t in CLUSTER_TABLES {
        assert_eq!(
            count(&app, t).await,
            0,
            "{t} must stay empty in single mode"
        );
    }
    // `build_state` and the router never take the guard locks (only the binary's `serve` does).
    assert_eq!(guard_locks(&app).await, vec![]);
}

/// Prune deletes stale outbox and instance rows (older than 10 minutes, database time) in the
/// default `single` mode too, and nothing newer.
#[tokio::test]
async fn prune_deletes_stale_outbox_and_instance_rows_only() {
    let app = TestApp::spawn().await;
    let server = uuid::Uuid::new_v4();
    for age_min in [1, 9, 11, 120] {
        sqlx::query(
            "INSERT INTO realtime_outbox (created_at, server_id, secret_epoch, seqs)
             VALUES (clock_timestamp() - make_interval(mins => $1), $2, 1, '{1,2}')",
        )
        .bind(age_min)
        .bind(server)
        .execute(&app.db)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO api_instances (id, started_at, last_seen_at, version)
             VALUES (gen_random_uuid(), now(), clock_timestamp() - make_interval(mins => $1), 't')",
        )
        .bind(age_min)
        .execute(&app.db)
        .await
        .unwrap();
    }
    let n = csl_api::maintenance::prune(&app.state).await.unwrap();
    assert_eq!(n, 4, "two outbox rows and two instance rows");
    let ages: Vec<i32> = sqlx::query_scalar(
        "SELECT (extract(epoch FROM clock_timestamp() - created_at) / 60)::int
           FROM realtime_outbox ORDER BY 1",
    )
    .fetch_all(&app.db)
    .await
    .unwrap();
    assert_eq!(ages, [1, 9]);
    assert_eq!(count(&app, "api_instances").await, 2);
    // The other two tables are never pruned by age.
    assert_eq!(count(&app, "maintenance_runs").await, 0);
}

// ----------------------------------------------------------------------- guard

#[tokio::test]
async fn single_guard_holds_the_locks_and_releases_them_on_shutdown() {
    let app = TestApp::spawn().await;
    assert_eq!(guard_locks(&app).await, vec![]);
    let g = Guard::spawn(guard_cfg(&app, ClusterMode::Single));
    let st = g.status();
    wait_for("guard holds all three locks", async || {
        st.holds_single() && st.holds_engine() && st.holds_maintenance()
    })
    .await;
    assert!(st.connected() && !st.conflict());
    assert_eq!(st.conflict_logs(), 0);
    // One dedicated connection holds exactly the three keys.
    let held = guard_locks(&app).await;
    let mut keys: Vec<i64> = held.iter().map(|(k, _)| *k).collect();
    keys.sort_unstable();
    let mut want = vec![LOCK_SINGLE, LOCK_ENGINE, LOCK_MAINTENANCE];
    want.sort_unstable();
    assert_eq!(keys, want);
    assert!(held.iter().all(|(_, pid)| *pid == st.backend_pid()));
    // It is named, so the phase 2 squatter check can name the holder.
    let name: String =
        sqlx::query_scalar("SELECT application_name FROM pg_stat_activity WHERE pid = $1")
            .bind(st.backend_pid())
            .fetch_one(&app.db)
            .await
            .unwrap();
    assert_eq!(name, csl_api::cluster::GUARD_APPLICATION_NAME);
    // Serving is unaffected by the guard.
    assert_eq!(
        app.client
            .get(app.url("/health"))
            .send()
            .await
            .unwrap()
            .status(),
        200
    );

    g.shutdown(Duration::from_secs(5)).await;
    assert!(!st.connected() && !st.holds_single());
    wait_for("locks released after shutdown", async || {
        guard_locks(&app).await.is_empty()
    })
    .await;
}

/// Two `single` instances on one database: the second one logs the guard error (counted in
/// `conflict_logs`), holds no lock at all, and takes over when the first one goes away.
#[tokio::test]
async fn a_second_single_guard_reports_the_conflict_and_gets_no_lock() {
    let app = TestApp::spawn().await;
    // Two states, as two instances would have; the guards come from each state's own config.
    let second = csl_api::build_state(
        app.cfg.clone(),
        app.db.clone(),
        app.state.store.clone(),
        app.sink.clone(),
    )
    .unwrap();
    assert_eq!(guard_locks(&app).await, vec![], "build_state takes no lock");

    let mut c1 = GuardConfig::from_config(&app.state.cfg);
    let mut c2 = GuardConfig::from_config(&second.cfg);
    assert_eq!(c1.mode, ClusterMode::Single);
    assert_eq!(
        c1.interval,
        csl_api::cluster::GUARD_INTERVAL,
        "60 s in production"
    );
    (c1.interval, c2.interval) = (Duration::from_millis(100), Duration::from_millis(100));

    let g1 = Guard::spawn(c1);
    let s1 = g1.status();
    wait_for("first guard holds CSLSINGL", async || s1.holds_single()).await;
    let g2 = Guard::spawn(c2);
    let s2 = g2.status();
    wait_for("second guard logs the conflict twice", async || {
        s2.conflict_logs() >= 2
    })
    .await;
    assert!(s2.connected() && s2.conflict());
    assert!(!s2.holds_single() && !s2.holds_engine() && !s2.holds_maintenance());
    assert!(!s1.conflict() && s1.conflict_logs() == 0);
    assert!(
        guard_locks(&app)
            .await
            .iter()
            .all(|(_, pid)| *pid == s1.backend_pid()),
        "only the first guard holds locks"
    );

    // The first instance goes away (a deploy): the second becomes the single instance.
    g1.shutdown(Duration::from_secs(5)).await;
    wait_for("second guard takes over", async || {
        s2.holds_single() && s2.holds_engine() && s2.holds_maintenance() && !s2.conflict()
    })
    .await;
    g2.shutdown(Duration::from_secs(5)).await;
}

/// RE-13: a `postgres`-mode instance reads `pg_locks` and never takes `CSLSINGL`, so
/// instances that check at the same moment never see each other's hold as a `single` instance.
#[tokio::test]
async fn postgres_mode_check_only_reads_pg_locks() {
    let app = TestApp::spawn().await;
    let pg = Guard::spawn(guard_cfg(&app, ClusterMode::Postgres));
    let ps = pg.status();
    wait_for("postgres-mode guard checked", async || ps.connected()).await;
    tokio::time::sleep(Duration::from_millis(350)).await; // several checks
    assert!(!ps.conflict() && ps.conflict_logs() == 0);
    assert_eq!(guard_locks(&app).await, vec![], "the check takes no lock");

    // A live single instance is detected, and the postgres-mode guard still holds nothing.
    let single = Guard::spawn(guard_cfg(&app, ClusterMode::Single));
    let ss = single.status();
    wait_for("single holds CSLSINGL", async || ss.holds_single()).await;
    wait_for("postgres-mode guard sees the single instance", async || {
        ps.conflict() && ps.conflict_logs() >= 1
    })
    .await;
    assert!(!ps.holds_single() && !ps.holds_engine() && !ps.holds_maintenance());
    assert!(
        guard_locks(&app)
            .await
            .iter()
            .all(|(_, pid)| *pid == ss.backend_pid()),
        "the postgres-mode guard holds no lock"
    );
    single.shutdown(Duration::from_secs(5)).await;
    wait_for("conflict clears", async || !ps.conflict()).await;
    pg.shutdown(Duration::from_secs(5)).await;

    // Two checks at the same moment, many times: never a false positive.
    let mut a = PgConnection::connect(app.cfg.session_url()).await.unwrap();
    let mut b = PgConnection::connect(app.cfg.session_url()).await.unwrap();
    for _ in 0..50 {
        let (x, y) = tokio::join!(single_instance_live(&mut a), single_instance_live(&mut b));
        assert!(!x.unwrap() && !y.unwrap());
    }
    // And it is exact when a session holds the key.
    let mut holder = PgConnection::connect(app.cfg.session_url()).await.unwrap();
    assert!(
        sqlx::query_scalar::<_, bool>("SELECT pg_try_advisory_lock($1)")
            .bind(LOCK_SINGLE)
            .fetch_one(&mut holder)
            .await
            .unwrap()
    );
    assert!(single_instance_live(&mut a).await.unwrap());
    holder.close().await.unwrap();
    wait_for("closed holder released", async || {
        !single_instance_live(&mut a).await.unwrap()
    })
    .await;
}

/// Advisory locks are per database but `pg_locks` lists every database of the server: a `single`
/// instance on another database must not look like a live `single` instance here. (The query in
/// the ADR text lacks the `database` condition; found while writing this test.)
#[tokio::test]
async fn a_single_instance_on_another_database_is_not_a_conflict() {
    let here = TestApp::spawn().await;
    let there = TestApp::spawn().await;
    let g = Guard::spawn(guard_cfg(&there, ClusterMode::Single));
    let st = g.status();
    wait_for("the other database's guard holds CSLSINGL", async || {
        st.holds_single()
    })
    .await;
    let mut c = PgConnection::connect(here.cfg.session_url()).await.unwrap();
    assert!(!single_instance_live(&mut c).await.unwrap());
    let mut c2 = PgConnection::connect(there.cfg.session_url())
        .await
        .unwrap();
    assert!(single_instance_live(&mut c2).await.unwrap());
    g.shutdown(Duration::from_secs(5)).await;
}

/// A dropped guard connection (`pg_terminate_backend`) never affects serving: the guard
/// reconnects with backoff and holds the locks again.
#[tokio::test]
async fn a_dropped_guard_connection_does_not_affect_serving() {
    let app = TestApp::spawn().await;
    let g = Guard::spawn(guard_cfg(&app, ClusterMode::Single));
    let st = g.status();
    wait_for("guard holds CSLSINGL", async || st.holds_single()).await;
    let pid = st.backend_pid();
    let killed: bool = sqlx::query_scalar("SELECT pg_terminate_backend($1)")
        .bind(pid)
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert!(killed);
    // Serving goes on while the guard is away.
    let p1 = app.login(P1).await;
    assert_eq!(app.get(&p1, "/v1/me").await.status(), 200);
    wait_for("guard reconnected and holds the locks again", async || {
        st.sessions() >= 2 && st.holds_single() && st.holds_engine() && st.holds_maintenance()
    })
    .await;
    assert_ne!(st.backend_pid(), pid);
    g.shutdown(Duration::from_secs(5)).await;
}

/// An unreachable session URL logs a warning and retries; it never panics and stops promptly.
#[tokio::test]
async fn an_unreachable_guard_database_is_retried_quietly() {
    let g = Guard::spawn(GuardConfig {
        mode: ClusterMode::Single,
        url: "postgres://postgres:postgres@127.0.0.1:1/none".into(),
        interval: Duration::from_millis(50),
        after_connect_sql: None,
    });
    let st = g.status();
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(!st.connected() && !st.holds_single() && !st.conflict());
    let t = Instant::now();
    g.shutdown(Duration::from_secs(5)).await;
    assert!(
        t.elapsed() < Duration::from_secs(2),
        "stops during the backoff sleep"
    );
}

// ------------------------------------------------------- refresh counter ticker

/// A `tracing` writer that collects the log lines of the current thread's test.
#[derive(Clone, Default)]
struct LogBuf(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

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

/// ADR-0018 Decision 5: the `refresh counters` log line comes from its own ticker, not from the
/// prune arm. A prune run that is stuck (here: blocked on a table lock) must not stop it.
#[tokio::test]
async fn the_refresh_counter_ticker_is_independent_of_prune() {
    let buf = LogBuf::default();
    let _guard = tracing::subscriber::set_default(
        tracing_subscriber::fmt()
            .with_writer(buf.clone())
            .with_ansi(false)
            .with_max_level(tracing::Level::INFO)
            .finish(),
    );
    let app = TestApp::spawn_with(|c| {
        c.maintenance.prune_every = Some(Duration::from_millis(200));
        c.maintenance.deletions_every = None;
        c.maintenance.retention_every = None;
        c.maintenance.upload_reaper_every = None;
        c.maintenance.sha256.every = None;
    })
    .await;
    // Some refresh activity so there is something to log: a refresh with an unknown token.
    let r = app
        .client
        .post(app.url("/v1/auth/refresh"))
        .json(&serde_json::json!({ "refresh_token": "csl_rt_unknown" }))
        .send()
        .await
        .unwrap();
    assert!(r.status().is_client_error(), "{}", r.status());
    assert!(app.state.refresh_stats.snapshot().invalid >= 1);

    // Block the prune job: its first statement deletes from access_tokens.
    let mut tx = app.db.begin().await.unwrap();
    sqlx::query("LOCK TABLE access_tokens IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *tx)
        .await
        .unwrap();
    let m = csl_api::maintenance::spawn(app.state.clone());
    tokio::time::sleep(Duration::from_millis(1300)).await;
    let during = buf.text().matches("refresh counters").count();
    assert!(
        during >= 2,
        "the counters were logged {during} time(s) while prune was blocked:\n{}",
        buf.text()
    );
    let blocked: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_stat_activity
          WHERE datname = current_database() AND wait_event_type = 'Lock'",
    )
    .fetch_one(&app.db)
    .await
    .unwrap();
    assert!(
        blocked >= 1,
        "the prune job must still be blocked on the table lock"
    );
    tx.rollback().await.unwrap();
    m.abort();
}
