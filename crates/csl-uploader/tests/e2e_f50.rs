//! F-50 / SEC-211: typed quota details, retry time, daily-cap `Retry-After`, auth re-queue and
//! the storage URL policy, against the in-process fake backend.

mod support;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use csl_contracts::clip::UploadStatus;
use csl_uploader::{
    ApiReason, AutoRetry, BackendError, BackoffPolicy, BandwidthLimiter, InMemoryStateStore,
    TokenProvider, UploadEvent, Uploader, UploaderConfig,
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

async fn run_with(
    cfg: UploaderConfig,
    env: MemEnv,
    backend: Arc<dyn csl_uploader::BackendClient>,
) -> Run {
    let dir = tempfile::tempdir().unwrap();
    let data = pattern(300_000, 5);
    let path = write_file(dir.path(), "r.mp4", &data);
    let clip = clip_for(&path, data.len() as u64);
    let id = clip.id;
    let (up, rx) = Uploader::start(
        cfg,
        backend,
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

async fn run(cfg: UploaderConfig, setup: impl FnOnce(&MemEnv)) -> Run {
    let env = MemEnv::new(PART).await;
    setup(&env);
    let backend = env.backend.clone();
    run_with(cfg, env, backend).await
}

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

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64
}

#[tokio::test]
async fn quota_and_daily_cap_details_are_typed() {
    let mut r = run(fast_config(), |env| {
        env.fake.inject_extra(
            "create",
            413,
            99,
            "quota_exceeded",
            None,
            serde_json::json!({"tier": "player", "limit_bytes": 5_368_709_120u64, "used_bytes": 7}),
        );
    })
    .await;
    let (_, retryable) = failed(&mut r).await;
    assert!(!retryable);
    let f = r.up.snapshot()[0].failure.clone().unwrap();
    assert_eq!(f.reason, Some(ApiReason::QuotaExceeded));
    assert_eq!(f.limit_bytes, Some(5_368_709_120));
    assert_eq!(f.tier.as_deref(), Some("player"));
    assert!(!f.auth_failed);
    r.up.shutdown().await;

    let mut r = run(fast_config(), |env| {
        env.fake.inject_extra(
            "create",
            429,
            99,
            "daily_upload_cap",
            Some("3600"),
            serde_json::json!({"tier": "unverified", "limit_bytes": 1000}),
        );
    })
    .await;
    let (_, retryable) = failed(&mut r).await;
    assert!(retryable);
    let f = r.up.snapshot()[0].failure.clone().unwrap();
    assert_eq!(f.reason, Some(ApiReason::DailyUploadCap));
    assert_eq!(
        (f.limit_bytes, f.tier.as_deref()),
        (Some(1000), Some("unverified"))
    );
    assert_eq!(f.retry_after, Some(Duration::from_secs(3600)));
    // Other failures carry no quota details.
    r.up.shutdown().await;
}

#[tokio::test]
async fn daily_cap_auto_retry_waits_for_retry_after() {
    let cfg = UploaderConfig {
        auto_retry: AutoRetry {
            max_retries: 3,
            backoff: BackoffPolicy {
                base: Duration::from_millis(20),
                max: Duration::from_millis(50),
                max_attempts: u32::MAX,
            },
        },
        ..fast_config()
    };
    let mut r = run(cfg, |env| {
        env.fake
            .inject_full("create", 429, 1, Some("daily_upload_cap"), Some("2"));
    })
    .await;
    let t = Instant::now();
    let _ = failed(&mut r).await;
    // No in-run retries against a spent cap: exactly one call so far.
    assert_eq!(r.env.fake.counters.create.load(Ordering::Relaxed), 1);
    // The next retry time is exposed (~2 s + 1 s margin from now).
    let at = r.up.snapshot()[0].next_retry_at.expect("next_retry_at");
    let in_ms = at - now_ms();
    assert!((1500..=3500).contains(&in_ms), "next retry in {in_ms} ms");
    wait_completed(&mut r.rx, r.id).await;
    assert!(
        t.elapsed() >= Duration::from_secs(2),
        "must wait for Retry-After, took {:?}",
        t.elapsed()
    );
    assert_eq!(r.env.fake.counters.create.load(Ordering::Relaxed), 2);
    assert!(r.up.snapshot().is_empty());
    r.up.shutdown().await;
}

#[tokio::test]
async fn capacity_wait_exposes_the_next_retry_time() {
    let mut r = run(fast_config(), |env| {
        env.fake
            .inject_full("create", 429, 1, Some("upload_capacity"), Some("1"));
    })
    .await;
    let t = Instant::now();
    let mut at = None;
    while t.elapsed() < Duration::from_secs(5) {
        if let Some(e) = r.up.snapshot().first()
            && e.waiting_for_capacity
        {
            at = e.next_retry_at;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let at = at.expect("next_retry_at while waiting for capacity");
    let in_ms = at - now_ms();
    assert!((0..=1500).contains(&in_ms), "{in_ms}");
    wait_completed(&mut r.rx, r.id).await;
    r.up.shutdown().await;
}

struct SwitchToken(AtomicBool);

#[async_trait::async_trait]
impl TokenProvider for SwitchToken {
    async fn access_token(&self) -> Result<String, BackendError> {
        Ok(if self.0.load(Ordering::SeqCst) {
            support::fake_backend::TOKEN.to_owned()
        } else {
            "revoked".to_owned()
        })
    }
}

async fn auth_run() -> (Run, Arc<SwitchToken>) {
    let env = MemEnv::new(PART).await;
    let token = Arc::new(SwitchToken(AtomicBool::new(false)));
    let backend =
        Arc::new(csl_uploader::ReqwestBackend::new(env.origin.clone(), token.clone()).unwrap());
    (run_with(fast_config(), env, backend).await, token)
}

#[tokio::test]
async fn auth_failed_uploads_are_requeued_once_after_login() {
    let (mut r, token) = auth_run().await;
    let (error, retryable) = failed(&mut r).await;
    assert!(!retryable, "{error}");
    let f = r.up.snapshot()[0].failure.clone().unwrap();
    assert!(f.auth_failed);

    // Nothing to re-queue for other failures; a running/paused item is untouched.
    token.0.store(true, Ordering::SeqCst);
    assert_eq!(r.up.auth_restored().await, 1);
    wait_completed(&mut r.rx, r.id).await;
    assert_eq!(r.up.auth_restored().await, 0);
    r.up.shutdown().await;
}

#[tokio::test]
async fn auth_requeue_does_not_loop() {
    let (mut r, _token) = auth_run().await;
    let _ = failed(&mut r).await;
    // Still not signed in: re-queued once, fails again, and then stays failed.
    assert_eq!(r.up.auth_restored().await, 1);
    let (_, retryable) = failed(&mut r).await;
    assert!(!retryable);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        r.up.auth_restored().await,
        0,
        "second automatic re-queue refused"
    );
    // The user can still retry by hand.
    r.up.retry(r.id).await;
    let _ = failed(&mut r).await;
    assert_eq!(
        r.up.auth_restored().await,
        1,
        "manual retry re-arms the guard"
    );
    r.up.shutdown().await;
}

#[tokio::test]
async fn auth_restored_for_requeues_only_the_signed_in_owner() {
    let (mut r, token) = auth_run().await;
    let _ = failed(&mut r).await;
    // The item was queued without an owner: an owner filter holds it back.
    token.0.store(true, Ordering::SeqCst);
    assert_eq!(r.up.auth_restored_for(Some("user-b")).await, 0);
    assert_eq!(r.up.auth_restored().await, 1);
    wait_completed(&mut r.rx, r.id).await;
    r.up.shutdown().await;
}

#[tokio::test]
async fn non_auth_failures_are_not_requeued_by_auth_restored() {
    let mut r = run(fast_config(), |env| {
        env.fake
            .inject_full("create", 409, 99, Some("quarantined"), None);
    })
    .await;
    let _ = failed(&mut r).await;
    assert_eq!(r.up.auth_restored().await, 0);
    r.up.shutdown().await;
}

#[tokio::test]
async fn storage_urls_outside_the_policy_are_refused_before_any_put() {
    // Default policy: R2 hosts only; the fixture's http loopback URL is refused.
    let cfg = UploaderConfig {
        url_policy: csl_uploader::UrlPolicy::default(),
        ..fast_config()
    };
    let mut r = run(cfg, |_| {}).await;
    let (error, retryable) = failed(&mut r).await;
    assert!(!retryable);
    assert!(error.contains("refused storage URL"), "{error}");
    assert_eq!(r.env.blob.attempts(1), 0, "no byte may be sent");
    r.up.shutdown().await;
}
