//! Agent 11, review T2.102 of ADR-0018 phase 2a (T2.100): demonstrations of the findings
//! R102-nn in `docs/reviews/review-2026-12-07-adr0018-phase2a.md`.
//!
//! Every test here is `#[ignore]`d: each one asserts the behaviour the ADR (or, for R102-05, the
//! reading proposed to Agent 01) requires and **fails against the reviewed code** (`ea32a40`).
//! The fix for a finding removes the `#[ignore]` of its test. Run them with
//! `cargo test -p csl-api --test adr0018_review_t2102 -- --ignored`.
//!
//! The harness is a trimmed copy of `adr0018_phase2a.rs` (own fresh database per test, so the
//! advisory locks never collide between tests; timings scaled through `ClusterConfig`).

// These tests drive the debug-only test hooks (`cfg(debug_assertions)`); a release build of
// the test targets compiles them out (R105-01).
#![cfg(debug_assertions)]
mod common;

use common::*;
use csl_api::cluster::leader::{HighlightRow, Role};
use csl_api::cluster::{Bus, Cluster, ClusterConfig, ClusterStatus, Message};
use csl_api::config::ClusterMode;
use csl_api::state::AppState;
use serde_json::json;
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

/// The timings of `adr0018_phase2a::fast`.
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

/// Each `hb` transaction sleeps `ms` before its notify (the bus's debug-only test hook, as in
/// `adr0018_phase2a::install_hook`).
fn slow_hb(bus: &Bus, ms: Arc<AtomicU64>) {
    bus.pg()
        .unwrap()
        .set_test_hook(Some(Arc::new(move |m: &Message| match m {
            Message::Hb { n, .. } if *n > 0 => {
                let ms = ms.load(Ordering::SeqCst);
                (ms > 0).then(|| format!("SELECT pg_sleep({})", ms as f64 / 1000.0))
            }
            _ => None,
        })));
}

fn hl_row(id: Uuid, user_id: Option<Uuid>) -> HighlightRow {
    HighlightRow {
        id,
        user_id,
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

// ================================================================== R102-01

/// R102-01 (major). Demotion lives only at the end of `leader_session`. When the leader task
/// does not reach that line (a panic, which `supervise` turns into a restart, or the abort of
/// `supervise` after its 3 s stop grace), the `Roles` watch keeps the roles although the
/// session that held the locks is gone. After a restart the elector skips every role it
/// believes it holds (`if self.holds(role) { continue; }`), so it never competes and never
/// notices; another instance takes the locks meanwhile.
///
/// No panic hook exists for the leader task, so this demonstration uses the abort path: the
/// leader loop is busy in one long statement when the runtime stops, `supervise` aborts it after
/// 3 s, and the watch still says "leader" afterwards. The panic path skips `demote_all` for the
/// same reason (see the review).
#[tokio::test]
async fn r102_01_a_leader_task_that_dies_without_reaching_the_end_of_its_session_stays_leader() {
    let app = pg_app().await;
    let a = Node::plain(&app.state, fast(&app)).await;
    holds_both(&a.status).await;
    let s = a.status.clone();
    // The loop runs this op inside its select handler; it ignores the stop meanwhile.
    let busy = {
        let s = s.clone();
        tokio::spawn(async move { s.test_leader_sql("SELECT pg_sleep(8)").await })
    };
    tokio::time::sleep(Duration::from_millis(300)).await;
    a.stop().await;
    let _ = busy.await;
    assert!(
        !s.roles().any(),
        "the leader task ended without demoting: the watch still says {:?} (demotions {})",
        s.roles(),
        s.demotions()
    );
}

// ================================================================== R102-02

/// R102-02 (major before phase 2b's writers go live). The leader loop's `biased` select polls
/// the fenced-write queue before the heartbeat tick. With two or more concurrent submitters the
/// queue is never empty, so the lease statement and the `hb` never run, and after the lease limit
/// the next fenced write demotes a perfectly healthy leader ("lease heartbeat older than the
/// lease limit"), which then restores and may starve again.
#[tokio::test]
async fn r102_02_a_burst_of_fenced_writes_never_starves_the_lease_heartbeat() {
    let app = pg_app().await;
    let mut cfg = fast(&app);
    // Scaled like the other windows: 10 heartbeat intervals.
    cfg.lease_max_age = Duration::from_secs(1);
    let a = Node::plain(&app.state, cfg).await;
    holds_both(&a.status).await;
    let s = a.status.clone();
    let hb_before = s.hb_sent();
    let end = Instant::now() + Duration::from_secs(3);
    let mut writers = Vec::new();
    for w in 0..3 {
        let s = s.clone();
        writers.push(tokio::spawn(async move {
            let mut n = 0u64;
            while Instant::now() < end {
                if s.fenced_stats(json!({ "w": w, "n": n })).await.is_err() {
                    break;
                }
                n += 1;
            }
            n
        }));
    }
    let mut writes = 0;
    for w in writers {
        writes += w.await.unwrap();
    }
    let hbs = s.hb_sent() - hb_before;
    assert_eq!(
        s.demotions(),
        0,
        "a healthy leader was demoted by its own writes ({writes} writes, {hbs} hb sent meanwhile)"
    );
    assert!(
        hbs >= 20,
        "the heartbeat kept its 100 ms period: {hbs} hb in 3 s"
    );
    a.stop().await;
}

// ================================================================== R102-03

/// R102-03 (minor). A demotion requested from outside the loop (`check_lease`) while a tick is
/// in progress is followed, in the same tick, by the election: every role now reads "not held",
/// so `pg_try_advisory_lock` runs again **on the session that was just demoted** (the lock is
/// re-entrant: hold count 2) and the watch says "leader" again until the loop reaches the
/// demotion signal and closes. Decision 4: after a demotion only a *new* session competes.
#[tokio::test]
async fn r102_03_a_demotion_during_a_tick_never_reacquires_on_the_same_session() {
    let app = pg_app().await;
    let ms = Arc::new(AtomicU64::new(0));
    slow_hb(&app.state.bus, ms.clone());
    let a = Node::plain(&app.state, fast(&app)).await;
    holds_both(&a.status).await;
    let s = a.status.clone();
    // Every tick now spends 600 ms inside its `hb` transaction (step 2, before the election).
    ms.store(600, Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(900)).await;
    let (acq0, sess0) = (s.role_acquisitions(), s.leader_sessions());
    s.test_advance_clock(Duration::from_secs(9));
    assert!(
        s.check_lease(Role::Engine).is_err(),
        "the stale lease demotes"
    );
    assert!(!s.roles().any());
    // The next session's first election comes only after its own 600 ms `hb`: when it starts,
    // every acquisition counted so far was made by the old (demoted) session.
    wait_for("a new leader session", async || s.leader_sessions() > sess0).await;
    let acq1 = s.role_acquisitions();
    assert_eq!(
        acq1,
        acq0,
        "{} role(s) re-acquired on the session that had just been demoted",
        acq1 - acq0
    );
    ms.store(0, Ordering::SeqCst);
    a.stop().await;
}

// ================================================================== R102-04

/// R102-04 (nit). `pool_hb` is meant to send "at most once per heartbeat interval", but its gate
/// looks at the newest *unechoed* registration, and an echo removes it: with a healthy listener
/// the watchdog sends one every watchdog period (half an interval), twice the intended rate.
#[tokio::test]
async fn r102_04_the_pool_hb_goes_out_at_most_once_per_interval() {
    let app = pg_app().await;
    let mut cfg = fast(&app);
    // No leader session at all (refused at once), the listener is fine.
    cfg.leader_url = "postgres://postgres:postgres@127.0.0.1:1/none".to_owned();
    let a = Node::plain(&app.state, cfg).await;
    let s = a.status.clone();
    wait_for("pool hb started", async || s.pool_hbs() >= 2).await;
    let p0 = s.pool_hbs();
    tokio::time::sleep(Duration::from_secs(2)).await;
    let sent = s.pool_hbs() - p0;
    assert!(
        sent <= 22,
        "{sent} pool hb in 2 s with a 100 ms interval (expected at most about 20)"
    );
    a.stop().await;
}

// ================================================================== R102-05

/// R102-05 (minor; Agent 08 ambiguity 4, for Agent 01's ruling). A data error of the fenced
/// highlight insert demotes the engine leader and closes its session, although the server
/// answered and the role lock is untouched. A realistic trigger: the owner's `users` row is
/// deleted (account deletion) between the leader's owner lookup and the insert, so the insert
/// fails with `23503`. After the demotion the next leader restores and re-finalizes; a row that
/// fails deterministically (a `54000` program limit, see the review) makes that a loop.
/// This test asserts the proposed narrowing: a class 22/23 error of the insert is rolled back on
/// the same session, reported to the caller, and does not demote.
#[tokio::test]
async fn r102_05_a_data_error_of_the_highlight_insert_does_not_demote() {
    let app = pg_app().await;
    let a = Node::plain(&app.state, fast(&app)).await;
    holds_both(&a.status).await;
    let s = a.status.clone();
    // A user id that does not exist (deleted after the lookup): FK violation 23503.
    let r = s
        .fenced_highlight(hl_row(Uuid::new_v4(), Some(Uuid::new_v4())))
        .await;
    assert!(r.is_err(), "the insert fails: {r:?}");
    assert_eq!(
        (s.demotions(), s.leader_sessions(), s.holds(Role::Engine)),
        (0, 1, true),
        "a data error must not cost the role and the session"
    );
    // The next highlight still goes through on the same session.
    let o = s.fenced_highlight(hl_row(Uuid::new_v4(), None)).await;
    assert!(o.is_ok_and(|o| o.inserted));
    a.stop().await;
}

// ================================================================== R102-06

/// R102-06 (minor). Nothing re-validates the `Roles` watch against the locks the session
/// holds, except an engine fenced write. A session that lost its locks behind the elector (the
/// ADR's "terminated or replaced behind the elector": an accidental pool, a reconnect wrapper, a
/// pooler; here `pg_advisory_unlock_all()` on the leader session itself, and R102-01's restart)
/// keeps `maintenance` forever while another instance takes `CSLLDMNT`: two maintenance leaders
/// for good, and `engine` until the next fenced write. The lease statement could prove the held
/// roles in the same round trip.
#[tokio::test]
async fn r102_06_two_instances_never_both_believe_they_lead_maintenance() {
    let app = pg_app().await;
    let b_state = second_state(&app);
    let a = Node::plain(&app.state, fast(&app)).await;
    holds_both(&a.status).await;
    let b = Node::plain(&b_state, fast(&app)).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!b.status.roles().any(), "B waits");
    a.status
        .test_leader_sql("SELECT pg_advisory_unlock_all()")
        .await
        .unwrap();
    holds_both(&b.status).await;
    // Many election and lease rounds.
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert!(
        !(a.status.holds(Role::Maintenance) && b.status.holds(Role::Maintenance)),
        "A {:?} and B {:?} both lead maintenance",
        a.status.roles(),
        b.status.roles()
    );
    assert!(
        !(a.status.holds(Role::Engine) && b.status.holds(Role::Engine)),
        "A {:?} and B {:?} both believe they lead the engine",
        a.status.roles(),
        b.status.roles()
    );
    a.stop().await;
    b.stop().await;
}

// ================================================================== R102-01 (panic path)

/// R102-01: a panic of the leader task demotes at once (the drop guard), and the restarted task
/// competes again from scratch (it does not inherit a "leader" watch).
#[tokio::test]
async fn r102_01_a_panicked_leader_task_demotes_and_the_restarted_task_competes_again() {
    let app = pg_app().await;
    let a = Node::plain(&app.state, fast(&app)).await;
    holds_both(&a.status).await;
    let s = a.status.clone();
    let (dem0, acq0, sess0) = (s.demotions(), s.role_acquisitions(), s.leader_sessions());
    s.inject_leader_panic();
    wait_for("the panic demoted", async || s.demotions() > dem0).await;
    wait_for("a new session", async || s.leader_sessions() > sess0).await;
    holds_both(&s).await;
    assert!(
        s.role_acquisitions() >= acq0 + 2,
        "the restarted task acquired both roles again"
    );
    a.stop().await;
}

// ================================================================== R105-08

/// R105-08 (nit). `check_lease` used to demote and only then bump the demotion signal; a tick
/// in between could elect on the session that was just demoted. The signal now comes first. The
/// test pauses `check_lease` between the signal and `demote_all` (debug-only hook), lets the
/// loop react to the signal meanwhile, releases it and proves that no role was acquired on the
/// demoted session, with slow `hb` transactions so a tick's election is in flight.
#[tokio::test]
async fn r105_08_no_reacquisition_between_the_signal_and_the_demotion() {
    let app = pg_app().await;
    let ms = Arc::new(AtomicU64::new(0));
    slow_hb(&app.state.bus, ms.clone());
    let a = Node::plain(&app.state, fast(&app)).await;
    holds_both(&a.status).await;
    let s = a.status.clone();
    ms.store(300, Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(600)).await;
    let (acq0, sess0) = (s.role_acquisitions(), s.leader_sessions());
    s.test_advance_clock(Duration::from_secs(9));
    let release = s.test_pause_check_lease();
    let s2 = s.clone();
    let h = tokio::task::spawn_blocking(move || s2.check_lease(Role::Engine));
    // Shorter than a new session needs for its first (slow) election; the old session's in-flight
    // tick reaches its election while `check_lease` is paused.
    tokio::time::sleep(Duration::from_millis(150)).await;
    release.send(()).unwrap();
    assert!(h.await.unwrap().is_err(), "the stale lease demotes");
    assert!(!s.roles().any());
    // The new session's first election comes only after its own slow `hb`: every acquisition
    // counted when it starts was made by the old (demoted) session.
    wait_for("a new leader session", async || s.leader_sessions() > sess0).await;
    assert_eq!(
        s.role_acquisitions(),
        acq0,
        "a role was re-acquired on the session that had just been demoted"
    );
    ms.store(0, Ordering::SeqCst);
    a.stop().await;
}

// ================================================================== R102-10

/// R102-10 (nit). A fenced write that reaches the leader task while the session is being set
/// up (here: a server that accepts the TCP connection and never answers the handshake) is
/// answered at once with a retryable `NotLeader`, not after the connect timeout.
#[tokio::test]
async fn r102_10_a_write_during_session_setup_fails_fast() {
    let app = pg_app().await;
    let sock = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let mut cfg = fast(&app);
    cfg.connect_timeout = Duration::from_secs(4);
    cfg.leader_url = format!(
        "postgres://postgres:postgres@127.0.0.1:{}/none",
        sock.local_addr().unwrap().port()
    );
    let a = Node::plain(&app.state, cfg).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let t = Instant::now();
    let r = a.status.test_leader_sql("SELECT 1").await;
    assert!(
        matches!(r, Err(csl_api::cluster::leader::LeaderError::NotLeader(_))),
        "{r:?}"
    );
    assert!(
        t.elapsed() < Duration::from_secs(1),
        "answered after {:?}",
        t.elapsed()
    );
    a.stop().await;
    drop(sock);
}
