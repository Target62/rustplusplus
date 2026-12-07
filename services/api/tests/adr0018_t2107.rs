//! T2.107 (R105-04, R94-08): after `ClusterRuntime::shutdown` no cluster or engine task is
//! alive and the state's reference cycle is broken.
mod common;

use common::*;
use csl_api::cluster::ClusterRuntime;
use csl_api::config::ClusterMode;
use csl_api::highlights::EngineSink;
use std::sync::Arc;
use std::time::{Duration, Instant};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_cluster_or_engine_task_is_alive_after_shutdown_and_the_cycle_is_broken() {
    let cell: Arc<std::sync::Mutex<Option<Arc<EngineSink>>>> = Arc::default();
    let c2 = cell.clone();
    let app = TestApp::spawn_full(
        |c| c.cluster_mode = ClusterMode::Postgres,
        None,
        Some(Box::new(move |db| {
            let s = Arc::new(
                EngineSink::new(db.clone(), csl_highlights::EngineConfig::default())
                    .unwrap()
                    .with_cluster(),
            );
            *c2.lock().unwrap() = Some(s.clone());
            s
        })),
    )
    .await;
    let sink = cell.lock().unwrap().take().unwrap();
    let metrics = tokio::runtime::Handle::current().metrics();
    let baseline = metrics.num_alive_tasks();

    let rt = ClusterRuntime::start(&app.state, sink)
        .await
        .expect("runtime starts");
    let status = Arc::downgrade(&rt.status());
    let driver = Arc::downgrade(rt.driver());
    assert!(app.state.cluster().is_some() && app.state.engine().is_some());
    assert!(
        metrics.num_alive_tasks() > baseline,
        "the runtime spawned tasks"
    );

    rt.shutdown(Duration::from_secs(5)).await;

    // Every task of the runtime (supervisors, their inner tasks, the tenure, the reader, the
    // probe) is gone, and nothing keeps the status or the driver alive.
    let deadline = Instant::now() + Duration::from_secs(10);
    while (metrics.num_alive_tasks() > baseline
        || status.upgrade().is_some()
        || driver.upgrade().is_some())
        && Instant::now() < deadline
    {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(app.state.cluster().is_none() && app.state.engine().is_none());
    assert_eq!(
        metrics.num_alive_tasks(),
        baseline,
        "a cluster or engine task is still alive after shutdown"
    );
    assert!(status.upgrade().is_none(), "ClusterStatus leaked");
    assert!(driver.upgrade().is_none(), "EngineDriver leaked");
}
