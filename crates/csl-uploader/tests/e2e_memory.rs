//! End-to-end tests of the uploader against an in-process fake backend and a raw part-PUT server
//! backed by `InMemoryStore`, with failure injection. No external services needed.

mod support;

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use csl_contracts::clip::UploadStatus;
use csl_storage::clip_object_key;
use csl_uploader::{
    BackendClient, BackendError, BandwidthLimiter, JsonFileStateStore, RegisterOutcome,
    TokenProvider, UploadEvent, UploadStateStore, Uploader, UploaderConfig,
};
use support::blob::Action;
use support::*;

const PART: u64 = 256 * 1024;

async fn start(
    env: &MemEnv,
    cfg: UploaderConfig,
    store: Arc<dyn UploadStateStore>,
    limiter: BandwidthLimiter,
) -> (Uploader, tokio::sync::mpsc::Receiver<UploadEvent>) {
    Uploader::start(cfg, env.backend.clone(), store, limiter)
        .await
        .unwrap()
}

fn find_object(env: &MemEnv, clip: &csl_contracts::clip::ClipMetadata) -> Vec<u8> {
    let owner = clip.owner.expect("backend sets owner");
    env.store
        .object_bytes(&clip_object_key(&owner, &clip.id))
        .expect("object stored")
}

#[tokio::test]
async fn happy_path_uploads_and_verifies_content() {
    let env = MemEnv::new(PART).await;
    let dir = tempfile::tempdir().unwrap();
    let data = pattern(1_000_000, 1);
    let path = write_file(dir.path(), "a.mp4", &data);
    let clip = clip_for(&path, data.len() as u64);
    let id = clip.id;

    let state = Arc::new(JsonFileStateStore::new(dir.path().join("state.json")));
    let (up, mut rx) = start(
        &env,
        fast_config(),
        state.clone(),
        BandwidthLimiter::unlimited(),
    )
    .await;
    assert!(up.enqueue(clip.clone()).await.unwrap());
    assert!(
        !up.enqueue(clip).await.unwrap(),
        "duplicate enqueue is a no-op"
    );

    let done = wait_completed(&mut rx, id).await;
    assert!(matches!(done.upload, UploadStatus::Uploaded { .. }));
    assert_eq!(find_object(&env, &done), data);
    assert_eq!(sha_hex(&find_object(&env, &done)), sha_hex(&data));
    for part in 1..=4 {
        assert_eq!(env.blob.stored(part), 1, "part {part}");
    }
    assert!(
        env.blob.stats(|s| !s.saw_chunked),
        "PUTs must carry Content-Length"
    );
    assert!(state.load_all().await.unwrap().is_empty());
    assert!(up.snapshot().is_empty());
    assert_eq!(env.fake.counters.register.load(Ordering::Relaxed), 1);
    up.shutdown().await;
}

#[tokio::test]
async fn transient_failures_are_retried_without_duplicating_parts() {
    let env = MemEnv::new(PART).await;
    let dir = tempfile::tempdir().unwrap();
    let data = pattern(1_000_000, 2);
    let path = write_file(dir.path(), "b.mp4", &data);
    let clip = clip_for(&path, data.len() as u64);
    let id = clip.id;

    env.blob.set_policy(|p| match (p.part, p.attempt) {
        (2, 1) => Action::Drop {
            after_bytes: 10_000,
        },
        (2, 2) => Action::Status(500),
        (3, 1) => Action::Status(503),
        _ => Action::Ok,
    });
    env.fake.inject("register", 503, 1);
    env.fake.inject("create", 500, 1);
    env.fake.inject("presign", 503, 1);
    env.fake.inject("complete", 502, 1);

    let (up, mut rx) = start(
        &env,
        fast_config(),
        Arc::new(csl_uploader::InMemoryStateStore::new()),
        BandwidthLimiter::unlimited(),
    )
    .await;
    up.enqueue(clip).await.unwrap();
    let done = wait_completed(&mut rx, id).await;
    assert_eq!(find_object(&env, &done), data);
    assert_eq!(env.blob.attempts(2), 3);
    assert_eq!(env.blob.attempts(3), 2);
    for part in 1..=4 {
        assert_eq!(env.blob.stored(part), 1, "part {part} stored exactly once");
    }
    assert_eq!(env.fake.counters.register.load(Ordering::Relaxed), 2);
    assert_eq!(env.fake.counters.complete.load(Ordering::Relaxed), 2);
    up.shutdown().await;
}

#[tokio::test]
async fn expired_url_triggers_re_presign() {
    let env = MemEnv::new(PART).await;
    let dir = tempfile::tempdir().unwrap();
    let data = pattern(600_000, 3);
    let path = write_file(dir.path(), "c.mp4", &data);
    let clip = clip_for(&path, data.len() as u64);
    let id = clip.id;

    env.blob.set_policy(|p| {
        if p.part == 1 && p.attempt == 1 {
            Action::Status(403)
        } else {
            Action::Ok
        }
    });
    let (up, mut rx) = start(
        &env,
        fast_config(),
        Arc::new(csl_uploader::InMemoryStateStore::new()),
        BandwidthLimiter::unlimited(),
    )
    .await;
    up.enqueue(clip).await.unwrap();
    let done = wait_completed(&mut rx, id).await;
    assert_eq!(find_object(&env, &done), data);
    // 3 parts: one batch for the initial URLs, one more for the refreshed URL of part 1.
    assert_eq!(env.fake.counters.presigned_parts.load(Ordering::Relaxed), 4);
    assert_eq!(env.blob.attempts(1), 2);
    up.shutdown().await;
}

#[tokio::test]
async fn resume_after_restart_does_not_resend_completed_parts() {
    let env = MemEnv::new(PART).await;
    let dir = tempfile::tempdir().unwrap();
    let data = pattern(1_300_000, 4); // 5 full parts + tail = 6 parts
    let path = write_file(dir.path(), "d.mp4", &data);
    let clip = clip_for(&path, data.len() as u64);
    let id = clip.id;
    let state_path = dir.path().join("state.json");

    // Run 1: part 4 always loses its connection -> the upload fails after retries.
    env.blob.set_policy(|p| {
        if p.part == 4 {
            Action::Drop { after_bytes: 1000 }
        } else {
            Action::Ok
        }
    });
    let mut cfg = fast_config();
    cfg.backoff.max_attempts = 3;
    let (up, mut rx) = start(
        &env,
        cfg,
        Arc::new(JsonFileStateStore::new(&state_path)),
        BandwidthLimiter::unlimited(),
    )
    .await;
    up.enqueue(clip).await.unwrap();
    let err = wait_for(&mut rx, Duration::from_secs(60), |e| match e {
        UploadEvent::Status {
            status: UploadStatus::Failed { error, retryable },
            ..
        } => Some((error.clone(), *retryable)),
        _ => None,
    })
    .await;
    assert!(err.1, "transport failures are retryable: {}", err.0);
    up.shutdown().await;
    drop(rx);

    // The state file survives and lists the parts that made it.
    let persisted = JsonFileStateStore::new(&state_path)
        .load_all()
        .await
        .unwrap();
    assert_eq!(persisted.len(), 1);
    let done_before: Vec<u32> = persisted[0]
        .completed_parts
        .iter()
        .map(|p| p.part_number)
        .collect();
    assert!(
        !done_before.is_empty() && !done_before.contains(&4),
        "{done_before:?}"
    );
    let attempts_before: Vec<(u32, u32)> = done_before
        .iter()
        .map(|p| (*p, env.blob.attempts(*p)))
        .collect();
    assert!(attempts_before.iter().all(|(_, a)| *a == 1));

    // Run 2 ("app restart"): same state file, healthy network.
    env.blob.set_policy(|_| Action::Ok);
    let (up, mut rx) = start(
        &env,
        fast_config(),
        Arc::new(JsonFileStateStore::new(&state_path)),
        BandwidthLimiter::unlimited(),
    )
    .await;
    let done = wait_completed(&mut rx, id).await;
    assert_eq!(find_object(&env, &done), data);
    for (part, attempts) in attempts_before {
        assert_eq!(
            env.blob.attempts(part),
            attempts,
            "completed part {part} must not be re-sent"
        );
    }
    assert_eq!(
        env.fake
            .counters
            .last_create_completed
            .load(Ordering::Relaxed) as usize,
        done_before.len(),
        "server reported the already-stored parts"
    );
    assert!(
        JsonFileStateStore::new(&state_path)
            .load_all()
            .await
            .unwrap()
            .is_empty()
    );
    up.shutdown().await;
}

#[tokio::test]
async fn duplicate_content_is_linked_not_uploaded() {
    let env = MemEnv::new(PART).await;
    let dir = tempfile::tempdir().unwrap();
    let data = pattern(500_000, 5);
    let p1 = write_file(dir.path(), "e1.mp4", &data);
    let p2 = write_file(dir.path(), "e2.mp4", &data);
    let (c1, c2) = (
        clip_for(&p1, data.len() as u64),
        clip_for(&p2, data.len() as u64),
    );
    let (id1, id2) = (c1.id, c2.id);

    let (up, mut rx) = start(
        &env,
        fast_config(),
        Arc::new(csl_uploader::InMemoryStateStore::new()),
        BandwidthLimiter::unlimited(),
    )
    .await;
    up.enqueue(c1).await.unwrap();
    wait_completed(&mut rx, id1).await;
    let creates = env.fake.counters.create.load(Ordering::Relaxed);

    up.enqueue(c2).await.unwrap();
    let (existing, status) = {
        let existing = wait_for(&mut rx, Duration::from_secs(30), |e| match e {
            UploadEvent::Duplicate {
                clip_id,
                existing_clip_id,
            } if *clip_id == id2 => Some(*existing_clip_id),
            _ => None,
        })
        .await;
        (existing, up.snapshot())
    };
    assert_eq!(existing, Some(id1));
    assert!(status.is_empty());
    assert_eq!(
        env.fake.counters.create.load(Ordering::Relaxed),
        creates,
        "no upload started"
    );
    assert!(!env.fake.clip_session_exists(id2));
    up.shutdown().await;
}

#[tokio::test]
async fn pause_resume_and_cancel() {
    let env = MemEnv::new(PART).await;
    let dir = tempfile::tempdir().unwrap();
    let data = pattern(1_000_000, 6);
    let path = write_file(dir.path(), "f.mp4", &data);
    let clip = clip_for(&path, data.len() as u64);
    let id = clip.id;

    // ~400 kB/s -> about 2.5 s for the file.
    let limiter = BandwidthLimiter::new(400_000);
    let state = Arc::new(JsonFileStateStore::new(dir.path().join("s.json")));
    let (up, mut rx) = start(&env, fast_config(), state.clone(), limiter).await;
    up.enqueue(clip).await.unwrap();

    wait_for(&mut rx, Duration::from_secs(30), |e| match e {
        UploadEvent::Progress(p) if p.bytes_sent > 100_000 => Some(()),
        _ => None,
    })
    .await;
    up.pause(id).await;
    wait_for(&mut rx, Duration::from_secs(30), |e| match e {
        UploadEvent::Status {
            status: UploadStatus::Paused,
            ..
        } => Some(()),
        _ => None,
    })
    .await;
    assert_eq!(up.snapshot()[0].status, UploadStatus::Paused);
    let persisted = state.load_all().await.unwrap();
    assert_eq!(persisted[0].status, UploadStatus::Paused);

    // Nothing is sent while paused.
    let before = env.blob.stats(|s| s.body_bytes);
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(env.blob.stats(|s| s.body_bytes), before);

    up.resume(id).await;
    let done = wait_completed(&mut rx, id).await;
    assert_eq!(find_object(&env, &done), data);

    // Cancel a second upload mid-flight: multipart session aborted, state removed.
    let data2 = pattern(1_000_000, 7);
    let path2 = write_file(dir.path(), "g.mp4", &data2);
    let clip2 = clip_for(&path2, data2.len() as u64);
    let id2 = clip2.id;
    up.enqueue(clip2).await.unwrap();
    wait_for(&mut rx, Duration::from_secs(30), |e| match e {
        UploadEvent::Progress(p) if p.clip_id == id2 && p.bytes_sent > 50_000 => Some(()),
        _ => None,
    })
    .await;
    up.cancel(id2).await;
    wait_for(&mut rx, Duration::from_secs(30), |e| match e {
        UploadEvent::Status {
            clip_id,
            status: UploadStatus::NotUploaded,
        } if *clip_id == id2 => Some(()),
        _ => None,
    })
    .await;
    assert_eq!(env.fake.counters.abort.load(Ordering::Relaxed), 1);
    assert!(!env.fake.clip_session_exists(id2));
    assert_eq!(env.store.open_uploads(), 0);
    assert!(state.load_all().await.unwrap().is_empty());
    up.shutdown().await;
}

#[tokio::test]
async fn fatal_errors_are_not_retried() {
    let env = MemEnv::new(PART).await;
    let dir = tempfile::tempdir().unwrap();
    let data = pattern(100_000, 8);
    let path = write_file(dir.path(), "h.mp4", &data);
    let clip = clip_for(&path, data.len() as u64);
    let id = clip.id;
    env.fake.inject("create", 400, 99);

    let (up, mut rx) = start(
        &env,
        fast_config(),
        Arc::new(csl_uploader::InMemoryStateStore::new()),
        BandwidthLimiter::unlimited(),
    )
    .await;
    up.enqueue(clip).await.unwrap();
    let retryable = wait_for(&mut rx, Duration::from_secs(30), |e| match e {
        UploadEvent::Status {
            clip_id,
            status: UploadStatus::Failed { retryable, .. },
        } if *clip_id == id => Some(*retryable),
        _ => None,
    })
    .await;
    assert!(!retryable);
    assert_eq!(env.fake.counters.create.load(Ordering::Relaxed), 1);

    // A changed file is fatal as well.
    let mut bad = clip_for(&path, data.len() as u64 + 1);
    bad.sha256 = None;
    let bad_id = bad.id;
    up.enqueue(bad).await.unwrap();
    let retryable = wait_for(&mut rx, Duration::from_secs(30), |e| match e {
        UploadEvent::Status {
            clip_id,
            status: UploadStatus::Failed { retryable, .. },
        } if *clip_id == bad_id => Some(*retryable),
        _ => None,
    })
    .await;
    assert!(!retryable);
    up.shutdown().await;
}

#[tokio::test]
async fn failed_upload_is_retried_automatically() {
    let env = MemEnv::new(PART).await;
    let dir = tempfile::tempdir().unwrap();
    let data = pattern(300_000, 9);
    let path = write_file(dir.path(), "i.mp4", &data);
    let clip = clip_for(&path, data.len() as u64);
    let id = clip.id;
    // Backend down for longer than the in-run retries; auto-retry brings it back.
    env.fake.inject("create", 503, 8);
    let mut cfg = fast_config();
    cfg.backoff.max_attempts = 3;
    cfg.auto_retry.max_retries = 5;
    let (up, mut rx) = start(
        &env,
        cfg,
        Arc::new(csl_uploader::InMemoryStateStore::new()),
        BandwidthLimiter::unlimited(),
    )
    .await;
    up.enqueue(clip).await.unwrap();
    let done = wait_completed_allow_failures(&mut rx, id).await;
    assert_eq!(find_object(&env, &done), data);
    up.shutdown().await;
}

async fn wait_completed_allow_failures(
    rx: &mut tokio::sync::mpsc::Receiver<UploadEvent>,
    id: csl_contracts::ids::ClipId,
) -> csl_contracts::clip::ClipMetadata {
    wait_for(rx, Duration::from_secs(60), |e| match e {
        UploadEvent::Completed { clip } if clip.id == id => Some((**clip).clone()),
        _ => None,
    })
    .await
}

#[tokio::test]
async fn bandwidth_limit_is_accurate_and_adjustable_at_runtime() {
    let env = MemEnv::new(512 * 1024).await;
    let dir = tempfile::tempdir().unwrap();
    let data = pattern(3_000_000, 10);
    let path = write_file(dir.path(), "j.mp4", &data);
    let clip = clip_for(&path, data.len() as u64);
    let id = clip.id;

    // 8000 kbit/s = 1 MB/s shared by three parallel parts.
    let limiter = BandwidthLimiter::unlimited();
    limiter.set_rate_kbps(8_000);
    let (up, mut rx) = start(
        &env,
        fast_config(),
        Arc::new(csl_uploader::InMemoryStateStore::new()),
        limiter,
    )
    .await;
    up.enqueue(clip).await.unwrap();
    wait_completed(&mut rx, id).await;
    let (first, last, bytes) = env
        .blob
        .stats(|s| (s.first_byte.unwrap(), s.last_byte.unwrap(), s.body_bytes));
    assert_eq!(bytes, 3_000_000);
    let secs = last.duration_since(first).as_secs_f64();
    let rate = bytes as f64 / secs;
    println!("measured {rate:.0} B/s over {secs:.2}s (target 1_000_000)");
    // Measured from the first received byte, so the initial 100 ms burst credit is included.
    assert!(
        (rate - 1_000_000.0).abs() / 1_000_000.0 <= 0.10,
        "rate {rate:.0} B/s outside +-10% of 1 MB/s"
    );

    // Runtime change: throttle hard, then lift the limit mid-upload.
    let data2 = pattern(2_000_000, 11);
    let path2 = write_file(dir.path(), "k.mp4", &data2);
    let clip2 = clip_for(&path2, data2.len() as u64);
    let id2 = clip2.id;
    up.limiter().set_rate_bytes_per_sec(250_000); // would take 8 s
    let t0 = Instant::now();
    up.enqueue(clip2).await.unwrap();
    wait_for(&mut rx, Duration::from_secs(30), |e| match e {
        UploadEvent::Progress(p) if p.clip_id == id2 && p.bytes_sent > 100_000 => Some(()),
        _ => None,
    })
    .await;
    up.limiter().set_rate_bytes_per_sec(0);
    wait_completed(&mut rx, id2).await;
    assert!(
        t0.elapsed() < Duration::from_secs(5),
        "lifting the limit must speed the upload up (took {:?})",
        t0.elapsed()
    );
    up.shutdown().await;
}

struct RefreshingToken(std::sync::atomic::AtomicBool);

#[async_trait::async_trait]
impl TokenProvider for RefreshingToken {
    async fn access_token(&self) -> Result<String, BackendError> {
        Ok(if self.0.load(Ordering::SeqCst) {
            support::fake_backend::TOKEN.to_owned()
        } else {
            "expired".to_owned()
        })
    }
    async fn invalidate(&self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

#[tokio::test]
async fn backend_client_refreshes_token_once_on_401() {
    let env = MemEnv::new(PART).await;
    let provider = Arc::new(RefreshingToken(std::sync::atomic::AtomicBool::new(false)));
    let client = csl_uploader::ReqwestBackend::new(env.origin.clone(), provider).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = write_file(dir.path(), "l.mp4", b"x");
    let mut clip = clip_for(&path, 1);
    clip.local_path = Some("C:/secret/path.mp4".into());
    let req = csl_contracts::api::RegisterClipRequest::from_clip(&clip, "ab".repeat(32));
    let out = client.register_clip(&req).await.unwrap();
    assert_eq!(out, RegisterOutcome::Registered); // fake asserts no local/owner state is sent

    // A permanently bad token surfaces as Unauthorized.
    let bad = csl_uploader::ReqwestBackend::new(
        env.origin.clone(),
        Arc::new(|| async { Ok::<_, BackendError>("nope".to_owned()) }),
    )
    .unwrap();
    assert!(matches!(
        bad.register_clip(&req).await,
        Err(BackendError::Unauthorized)
    ));
}
