//! F-35: API error `reason`, `Retry-After`, and the capacity-wait policy, against the in-process
//! fake backend (real HTTP through `ReqwestBackend`).

mod support;

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use csl_contracts::clip::UploadStatus;
use csl_uploader::{
    ApiReason, BackoffPolicy, BandwidthLimiter, InMemoryStateStore, UploadEvent, Uploader,
    UploaderConfig,
};
use support::*;

const PART: u64 = 256 * 1024;

struct Run {
    env: MemEnv,
    up: Uploader,
    rx: tokio::sync::mpsc::Receiver<UploadEvent>,
    id: csl_contracts::ids::ClipId,
    _dir: tempfile::TempDir,
}

async fn run(cfg: UploaderConfig, setup: impl FnOnce(&MemEnv)) -> Run {
    let env = MemEnv::new(PART).await;
    setup(&env);
    let dir = tempfile::tempdir().unwrap();
    let data = pattern(300_000, 3);
    let path = write_file(dir.path(), "r.mp4", &data);
    let clip = clip_for(&path, data.len() as u64);
    let id = clip.id;
    let (up, rx) = Uploader::start(
        cfg,
        env.backend.clone(),
        Arc::new(InMemoryStateStore::new()),
        BandwidthLimiter::unlimited(),
    )
    .await
    .unwrap();
    up.enqueue(clip).await.unwrap();
    Run {
        env,
        up,
        rx,
        id,
        _dir: dir,
    }
}

/// Wait for the first `Failed` status of the clip: `(error text, retryable)`.
async fn failed(r: &mut Run) -> (String, bool) {
    let id = r.id;
    wait_for(&mut r.rx, Duration::from_secs(30), |e| match e {
        UploadEvent::Status {
            clip_id,
            status: UploadStatus::Failed { error, retryable },
        } if *clip_id == id => Some((error.clone(), *retryable)),
        _ => None,
    })
    .await
}

#[tokio::test]
async fn retry_after_is_honoured() {
    let mut r = run(fast_config(), |env| {
        env.fake.inject_full("create", 503, 1, None, Some("2"));
    })
    .await;
    let t = Instant::now();
    wait_completed(&mut r.rx, r.id).await;
    assert!(
        t.elapsed() >= Duration::from_secs(2),
        "Retry-After: 2 must delay the retry, took {:?}",
        t.elapsed()
    );
    assert_eq!(r.env.fake.counters.create.load(Ordering::Relaxed), 2);
    r.up.shutdown().await;
}

#[tokio::test]
async fn capacity_waits_do_not_consume_attempts() {
    let cfg = UploaderConfig {
        backoff: BackoffPolicy {
            base: Duration::from_millis(10),
            max: Duration::from_millis(50),
            max_attempts: 2,
        },
        ..fast_config()
    };
    // Five capacity refusals with max_attempts = 2 still end in success.
    let mut r = run(cfg.clone(), |env| {
        env.fake
            .inject_full("create", 429, 5, Some("upload_capacity"), Some("0"));
    })
    .await;
    wait_completed(&mut r.rx, r.id).await;
    assert_eq!(r.env.fake.counters.create.load(Ordering::Relaxed), 6);
    r.up.shutdown().await;

    // An ordinary 429 is limited by max_attempts.
    let mut r = run(cfg, |env| {
        env.fake
            .inject_full("create", 429, 5, Some("rate_limited"), Some("0"));
    })
    .await;
    let (_, retryable) = failed(&mut r).await;
    assert!(retryable);
    assert_eq!(r.env.fake.counters.create.load(Ordering::Relaxed), 2);
    r.up.shutdown().await;
}

#[tokio::test]
async fn capacity_wait_is_visible_and_capped() {
    // Visible while waiting (Retry-After 1 s).
    let mut r = run(fast_config(), |env| {
        env.fake
            .inject_full("create", 429, 1, Some("upload_capacity"), Some("1"));
    })
    .await;
    let t = Instant::now();
    let mut seen = false;
    while t.elapsed() < Duration::from_secs(5) {
        if r.up
            .snapshot()
            .iter()
            .any(|e| e.clip_id == r.id && e.waiting_for_capacity)
        {
            seen = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(seen, "queue entry reports waiting_for_capacity");
    wait_completed(&mut r.rx, r.id).await;
    assert!(r.up.snapshot().iter().all(|e| !e.waiting_for_capacity));
    r.up.shutdown().await;

    // The total wait is capped; then the upload fails as retryable with the typed reason.
    let cfg = UploaderConfig {
        max_capacity_wait: Duration::from_millis(150),
        ..fast_config()
    };
    let mut r = run(cfg, |env| {
        env.fake
            .inject_full("create", 429, 999, Some("upload_capacity"), None);
    })
    .await;
    let (error, retryable) = failed(&mut r).await;
    assert!(retryable, "capacity exhaustion is retryable");
    assert!(error.contains("upload_capacity"), "{error}");
    let f = r.up.snapshot()[0].failure.clone().expect("failure details");
    assert_eq!(f.reason, Some(ApiReason::UploadCapacity));
    assert_eq!(f.http_status, Some(429));
    assert!(f.retryable);
    r.up.shutdown().await;
}

#[tokio::test]
async fn permanent_reasons_are_not_retried_and_are_carried() {
    for (endpoint, status, reason, expect) in [
        ("complete", 400, "not_mp4", ApiReason::NotMp4),
        ("create", 409, "quarantined", ApiReason::Quarantined),
        ("complete", 409, "quarantined", ApiReason::Quarantined),
        ("create", 413, "quota_exceeded", ApiReason::QuotaExceeded),
    ] {
        let mut r = run(fast_config(), |env| {
            env.fake
                .inject_full(endpoint, status, 99, Some(reason), None);
        })
        .await;
        let (error, retryable) = failed(&mut r).await;
        assert!(!retryable, "{reason} is permanent");
        assert!(error.contains(reason), "{error}");
        let entry = r.up.snapshot().remove(0);
        let f = entry.failure.expect("failure details");
        assert_eq!(f.reason, Some(expect), "{endpoint} {reason}");
        assert!(!f.retryable);
        let calls = match endpoint {
            "create" => &r.env.fake.counters.create,
            _ => &r.env.fake.counters.complete,
        };
        assert_eq!(calls.load(Ordering::Relaxed), 1, "{endpoint} {reason}");
        r.up.shutdown().await;
    }
}
