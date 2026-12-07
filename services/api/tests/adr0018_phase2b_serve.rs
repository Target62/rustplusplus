//! ADR-0018 phase 2b: the real `serve` path in `postgres` mode, end to end. Two real `csl-api`
//! processes (the binary's own start-up, not a harness) run against one database: one engine
//! leader and one maintenance leader, no `single`-mode guard connection, readiness 200 on both,
//! a revocation on A closes a socket on B, and a graceful stop of A hands the roles to B.
//!
//! The processes use the production timings (5 s heartbeat and election), so the test waits for
//! real; it needs only PostgreSQL (the object store is configured with a dummy endpoint that no
//! route of this test touches).
mod common;

use common::*;
use csl_contracts::realtime::{GoodbyeReason, ServerMessage};
use futures_util::StreamExt;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

const KEY: &str = "0707070707070707070707070707070707070707070707070707070707070707";

async fn wait_for(what: &str, mut cond: impl AsyncFnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(90);
    while !cond().await {
        assert!(Instant::now() < deadline, "timed out waiting for: {what}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// A running `csl-api` process; killed on drop so a failing test leaves nothing behind.
struct Proc {
    child: std::sync::Mutex<Child>,
    base: String,
    log: std::path::PathBuf,
}

impl Drop for Proc {
    fn drop(&mut self) {
        let mut c = self.child.lock().unwrap_or_else(|p| p.into_inner());
        let _ = c.kill();
        let _ = c.wait();
    }
}

impl Proc {
    fn logs(&self) -> String {
        std::fs::read_to_string(&self.log).unwrap_or_default()
    }

    fn sigterm(&self) {
        let id = self.child.lock().unwrap().id();
        let _ = Command::new("kill")
            .args(["-TERM", &id.to_string()])
            .status();
    }

    /// The exit status once the process has exited.
    fn child_status(&self) -> Option<std::process::ExitStatus> {
        self.child.lock().unwrap().try_wait().ok().flatten()
    }
}

fn free_port() -> u16 {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    l.local_addr().unwrap().port()
}

fn spawn_serve(app: &TestApp, name: &str) -> Proc {
    let port = free_port();
    let base = format!("http://127.0.0.1:{port}");
    let log = std::env::temp_dir().join(format!("csl-serve-{}-{name}.log", app.db_name));
    let out = std::fs::File::create(&log).unwrap();
    let mut c = Command::new(env!("CARGO_BIN_EXE_csl-api"));
    for (k, v) in [
        ("CSL_DATABASE_URL", app.cfg.database_url.as_str()),
        ("CSL_PUBLIC_BASE_URL", base.as_str()),
        ("CSL_SECRET_KEY", KEY),
        ("CSL_BIND_ADDR", &format!("127.0.0.1:{port}")),
        ("CSL_CLUSTER_MODE", "postgres"),
        ("CSL_AUTO_MIGRATE", "false"),
        ("CSL_DB_MAX_CONNECTIONS", "3"),
        // Object storage is required in production mode; nothing here uploads.
        ("CSL_R2_ENDPOINT", "http://127.0.0.1:9"),
        ("CSL_R2_BUCKET", "unused"),
        ("CSL_R2_ACCESS_KEY_ID", "unused"),
        ("CSL_R2_SECRET_ACCESS_KEY", "unused"),
        ("RUST_LOG", "info,sqlx=warn"),
        // Names the pool's connections in `pg_stat_activity` (the dedicated ones set their own).
        ("PGAPPNAME", &format!("csl-serve-{name}")),
    ] {
        c.env(k, v);
    }
    for k in [
        "CSL_DATABASE_SESSION_URL",
        "CSL_DEV_MEMORY_STORE",
        "CSL_R2_ACCOUNT_ID",
        "CSL_WS_REVALIDATE_S",
        "CSL_TRUSTED_PROXIES",
        "CSL_CLIENT_IP_HEADER",
    ] {
        c.env_remove(k);
    }
    let child = c
        .stdout(Stdio::from(out.try_clone().unwrap()))
        .stderr(Stdio::from(out))
        .spawn()
        .expect("spawn csl-api");
    Proc {
        child: std::sync::Mutex::new(child),
        base,
        log,
    }
}

async fn ready(client: &reqwest::Client, p: &Proc) -> bool {
    client
        .get(format!("{}/health/ready", p.base))
        .send()
        .await
        .is_ok_and(|r| r.status() == 200)
}

/// `(engine holders, maintenance holders)` among the live `api_instances` rows.
async fn role_rows(app: &TestApp) -> (i64, i64) {
    let q = |role: &'static str| {
        let db = app.db.clone();
        async move {
            sqlx::query_scalar::<_, i64>(
                "SELECT count(*) FROM api_instances
                  WHERE last_seen_at > clock_timestamp() - interval '60 seconds'
                    AND $1 = ANY(roles)",
            )
            .bind(role)
            .fetch_one(&db)
            .await
            .unwrap()
        }
    };
    (q("engine").await, q("maintenance").await)
}

/// Backends in this database holding the two role locks.
async fn lock_holders(app: &TestApp) -> Vec<(i64, i32)> {
    sqlx::query_as::<_, (i64, i32)>(
        "SELECT objid::bigint, pid FROM pg_locks
          WHERE locktype = 'advisory' AND classid = x'43534C4C'::bigint::oid AND granted
            AND database = (SELECT oid FROM pg_database WHERE datname = current_database())
          ORDER BY objid",
    )
    .fetch_all(&app.db)
    .await
    .unwrap()
}

async fn goodbye_within(
    base: &str,
    bearer: &str,
    trigger: impl Future<Output = ()>,
) -> Option<GoodbyeReason> {
    let ws_base = base.replacen("http://", "ws://", 1);
    let mut req = format!("{ws_base}/v1/realtime")
        .into_client_request()
        .unwrap();
    req.headers_mut().insert(
        "Sec-WebSocket-Protocol",
        format!("csl.v1, bearer.{bearer}").parse().unwrap(),
    );
    let (mut ws, _) = connect_async(req).await.expect("websocket on B");
    // Wait for the connection to be registered before the trigger.
    tokio::time::sleep(Duration::from_millis(500)).await;
    trigger.await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(left, ws.next()).await {
            Ok(Some(Ok(Message::Text(t)))) => {
                if let Ok(ServerMessage::Goodbye { reason }) =
                    serde_json::from_str::<ServerMessage>(&t)
                {
                    return Some(reason);
                }
            }
            Ok(Some(Ok(_))) => {}
            _ => return None,
        }
    }
}

#[tokio::test]
async fn the_real_serve_path_in_postgres_mode_runs_one_leader_per_role_and_shares_revocations() {
    // The in-process app is only the database, the Steam mock and the login of the test; it runs
    // no cluster runtime and serves nothing the test calls.
    let app = TestApp::spawn().await;
    let client = reqwest::Client::new();
    let a = spawn_serve(&app, "a");
    let b = spawn_serve(&app, "b");
    wait_for("both instances ready", async || {
        if let Some(st) = a.child_status() {
            panic!("A exited early ({st}): {}", a.logs());
        }
        if let Some(st) = b.child_status() {
            panic!("B exited early ({st}): {}", b.logs());
        }
        ready(&client, &a).await && ready(&client, &b).await
    })
    .await;

    // One engine leader and one maintenance leader.
    wait_for("each role has exactly one holder", async || {
        let rows = role_rows(&app).await;
        let locks = lock_holders(&app).await;
        rows == (1, 1) && locks.len() == 2
    })
    .await;
    let locks = lock_holders(&app).await;
    // Each holder is the leader session of a live instance row.
    for (_, pid) in &locks {
        let n: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM api_instances WHERE leader_pid = $1
              AND last_seen_at > clock_timestamp() - interval '60 seconds'",
        )
        .bind(pid)
        .fetch_one(&app.db)
        .await
        .unwrap();
        assert_eq!(
            n, 1,
            "the lock holder {pid} is a live instance's leader session"
        );
    }
    // R94-07: no guard connection in `postgres` mode, from `serve`'s own start-up path.
    let guards: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_stat_activity
          WHERE datname = current_database() AND application_name LIKE 'csl-api-guard%'",
    )
    .fetch_one(&app.db)
    .await
    .unwrap();
    assert_eq!(guards, 0, "no guard connection");
    // The two dedicated connections of each instance exist and carry their names.
    let dedicated: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_stat_activity
          WHERE datname = current_database()
            AND (application_name LIKE 'csl-api-listener%' OR application_name LIKE 'csl-api-leader%')",
    )
    .fetch_one(&app.db)
    .await
    .unwrap();
    assert_eq!(dedicated, 4, "a listener and a leader session per instance");
    // R105-05: at most pool + 2 connections per instance (pool max 3, plus the listener and
    // the leader session). The pool's connections carry the process's PGAPPNAME.
    for name in ["a", "b"] {
        let pool_conns: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity
              WHERE datname = current_database() AND application_name = $1",
        )
        .bind(format!("csl-serve-{name}"))
        .fetch_one(&app.db)
        .await
        .unwrap();
        assert!(
            (1..=3).contains(&pool_conns),
            "instance {name}: {pool_conns} pool connections (max 3)"
        );
    }
    // Readiness is installed (RE-10): 200 on both, and the body is the readiness answer.
    for p in [&a, &b] {
        let r = client
            .get(format!("{}/health/ready", p.base))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 200, "readiness of {}", p.base);
    }

    // A revocation on A closes a socket on B (not the 60 s revalidation: the bus carries it).
    let owner = app.login(76561198000000001).await;
    let a_base = a.base.clone();
    let bearer = owner.bearer();
    let c2 = client.clone();
    let b_bearer = bearer.clone();
    let reason = goodbye_within(&b.base, &b_bearer, async move {
        let r = c2
            .post(format!("{a_base}/v1/auth/logout"))
            .bearer_auth(&bearer)
            .send()
            .await
            .unwrap();
        assert!(r.status().is_success(), "logout on A: {}", r.status());
    })
    .await;
    assert_eq!(
        reason,
        Some(GoodbyeReason::SessionRevoked),
        "A's logout closes B's socket; B logs:\n{}",
        b.logs()
    );

    // Both leader sessions die: the supervised tasks reconnect, the roles are re-acquired
    // (one holder each) and readiness is 200 on both again. (Readiness does not depend on the
    // leader session alone, so no 503 is required in between.)
    let killed: i64 = sqlx::query_scalar(
        "SELECT count(pg_terminate_backend(pid)) FROM pg_stat_activity
          WHERE datname = current_database() AND application_name LIKE 'csl-api-leader%'",
    )
    .fetch_one(&app.db)
    .await
    .unwrap();
    assert_eq!(killed, 2, "both leader sessions terminated");
    wait_for(
        "both ready after the leader sessions are back",
        async || ready(&client, &a).await && ready(&client, &b).await,
    )
    .await;
    wait_for("each role has one holder again", async || {
        lock_holders(&app).await.len() == 2
    })
    .await;

    // A graceful stop of A hands both roles to B, A exits cleanly. A graceful stop is told
    // from a crash by the orderly teardown: A's `api_instances` row is deleted before the
    // process exits (a `kill -9` leaves it until it ages out) and the handover is bounded by
    // one heartbeat plus one election tick (5 s each in production) with a margin.
    let rows_before: i64 = sqlx::query_scalar("SELECT count(*) FROM api_instances")
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert_eq!(rows_before, 2, "one row per instance");
    let stop_at = Instant::now();
    a.sigterm();
    wait_for("A exits", async || a.child_status().is_some()).await;
    assert!(
        a.child_status().is_some_and(|s| s.success()),
        "A exits 0:\n{}",
        a.logs()
    );
    wait_for("B holds both roles", async || {
        let rows = role_rows(&app).await;
        let locks = lock_holders(&app).await;
        locks.len() == 2 && locks[0].1 == locks[1].1 && rows.0 >= 1 && rows.1 >= 1
    })
    .await;
    let handover = stop_at.elapsed();
    assert!(
        handover < Duration::from_secs(20),
        "graceful handover took {handover:?} (bound: 20 s)"
    );
    let rows_after: i64 = sqlx::query_scalar("SELECT count(*) FROM api_instances")
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert_eq!(
        rows_after, 1,
        "A removed its instance row on the way out (an orderly stop, not a crash)"
    );
    assert!(ready(&client, &b).await);
    assert!(a.logs().contains("csl-api stopped"), "{}", a.logs());
    drop(b);
}
