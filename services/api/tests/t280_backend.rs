//! T2.80 (T77-04): the ADR-0017 key-ring tick must not wait for a long maintenance job.
mod common;

use common::*;
use std::time::{Duration, Instant};

const P1: u64 = 76561198000000001;
const MIB: u64 = 1024 * 1024;

#[tokio::test]
async fn the_key_tick_fires_while_a_long_maintenance_job_runs() {
    let app = TestApp::spawn().await;
    // A second state over the same database and store with a 1 s key period (keys live 2 s,
    // tick every 1 s). Built without `Config::validate`, which enforces 30..=120 s in production.
    let mut cfg = app.state.cfg.clone();
    cfg.refresh_grace_s = 1;
    cfg.maintenance.deletions_every = Some(Duration::from_millis(200));
    let state = csl_api::build_state(
        cfg,
        app.db.clone(),
        app.state.store.clone(),
        app.sink.clone(),
    )
    .unwrap();
    let p1 = app.login(P1).await;
    for i in 0..3u64 {
        let mut c = sample_clip(0, 5 * MIB + i);
        c.sha256 = Some(mem_store::synthetic_sha256(c.size_bytes));
        c.created_at += i as i64;
        register_clip(&app, &p1, &c).await;
        upload_clip(&app, &p1, &c).await;
    }
    let first = state.refresh_keys.current().epoch();
    // A slow provider: one pending-deletions run takes far longer than the key lifetime.
    app.store
        .delete_delay_ms
        .store(1500, std::sync::atomic::Ordering::Relaxed);
    assert_eq!(app.delete(&p1, "/v1/me").await.status(), 204);
    let m = csl_api::maintenance::spawn(state.clone());
    // Once the job is inside provider deletes, the tick (2 s lifetime + 1 s tick) must erase
    // the key while that job is still running.
    let deadline = Instant::now() + Duration::from_secs(8);
    while state.refresh_keys.holds(first) {
        assert!(
            Instant::now() < deadline,
            "the key outlived 2G + one tick while a maintenance job was running"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let pending: i64 = sqlx::query_scalar("SELECT count(*) FROM pending_object_deletions")
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert!(
        pending > 0,
        "the long job was still running when the key was erased"
    );
    m.abort();
}
