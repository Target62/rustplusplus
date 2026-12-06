//! End-to-end: uploader -> fake backend -> `R2Store` -> moto (S3 emulator).
//!
//! Skipped unless `CSL_S3_TEST_ENDPOINT` is set (see `crates/csl-storage/tests/run-emulator-tests.sh`).
//! Part PUTs go straight from the uploader to the emulator through real presigned URLs.

mod support;

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use csl_storage::{ObjectStore, R2Config, R2Store, Secret, clip_object_key};
use csl_uploader::{
    BandwidthLimiter, JsonFileStateStore, ReqwestBackend, UploadStateStore, Uploader,
};
use rusty_s3::{Bucket, Credentials, S3Action, UrlStyle};
use support::fake_backend::{AnyStore, Fake};
use support::*;

const MIB: usize = 1024 * 1024;

async fn r2_store(endpoint: &str) -> R2Store {
    let name = format!(
        "csl-up-{}",
        &csl_contracts::ids::ClipId::new()
            .to_string()
            .replace('-', "")[..16]
    );
    let bucket = Bucket::new(
        endpoint.parse().unwrap(),
        UrlStyle::Path,
        name.clone(),
        "us-east-1",
    )
    .unwrap();
    let url = bucket
        .create_bucket(&Credentials::new("testing", "testing"))
        .sign(Duration::from_secs(60));
    let resp = reqwest::Client::new()
        .put(url)
        .header("content-length", "0")
        .body("")
        .send()
        .await
        .unwrap();
    assert!(resp.status().is_success());
    R2Store::new(&R2Config {
        endpoint: endpoint.to_owned(),
        bucket: name,
        region: "us-east-1".into(),
        access_key_id: "testing".into(),
        secret_access_key: Secret::new("testing"),
        path_style: true,
    })
    .unwrap()
}

#[tokio::test]
async fn upload_and_resume_against_s3_emulator() {
    let Ok(endpoint) = std::env::var("CSL_S3_TEST_ENDPOINT") else {
        eprintln!(
            "SKIP: CSL_S3_TEST_ENDPOINT not set (run crates/csl-storage/tests/run-emulator-tests.sh)"
        );
        return;
    };
    let store = Arc::new(r2_store(&endpoint).await);
    // moto enforces S3's 5 MiB minimum part size.
    let fake = Fake::new(AnyStore::R2(Arc::clone(&store)), (5 * MIB) as u64);
    let origin = fake.serve().await;
    let backend = Arc::new(ReqwestBackend::new(origin, Arc::new(StaticToken)).unwrap());

    let dir = tempfile::tempdir().unwrap();
    let data = pattern(12 * MIB + 321, 42); // parts: 5 MiB, 5 MiB, 2 MiB + 321 B
    let path = write_file(dir.path(), "moto.mp4", &data);
    let clip = clip_for(&path, data.len() as u64);
    let id = clip.id;
    let state_path = dir.path().join("state.json");

    // Run 1: throttled so that we can stop while parts are still in flight.
    let limiter = BandwidthLimiter::new(2_000_000);
    let (up, mut rx) = Uploader::start(
        fast_config(),
        backend.clone(),
        Arc::new(JsonFileStateStore::new(&state_path)),
        limiter,
    )
    .await
    .unwrap();
    up.enqueue(clip).await.unwrap();
    // Wait until at least one part is persisted as completed, then "kill the app".
    let started = std::time::Instant::now();
    loop {
        let items = JsonFileStateStore::new(&state_path)
            .load_all()
            .await
            .unwrap_or_default();
        if items.first().is_some_and(|i| !i.completed_parts.is_empty()) {
            break;
        }
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "no part completed"
        );
        // Drain events so the bounded channel never blocks the worker.
        while rx.try_recv().is_ok() {}
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    up.shutdown().await;
    drop(rx);

    let persisted = JsonFileStateStore::new(&state_path)
        .load_all()
        .await
        .unwrap();
    assert_eq!(
        persisted.len(),
        1,
        "upload finished before the simulated restart; lower the limiter rate"
    );
    let parts_before = persisted[0].completed_parts.len() as u32;

    // Run 2: new uploader instance, same state file, unthrottled.
    let (up, mut rx) = Uploader::start(
        fast_config(),
        backend,
        Arc::new(JsonFileStateStore::new(&state_path)),
        BandwidthLimiter::unlimited(),
    )
    .await
    .unwrap();
    let done = wait_completed(&mut rx, id).await;
    assert!(
        fake.counters.last_create_completed.load(Ordering::Relaxed) >= parts_before,
        "resume must reuse the parts already stored in the emulator"
    );

    let key = clip_object_key(&done.owner.expect("owner set by backend"), &id);
    let head = store.head(&key).await.unwrap().expect("object exists");
    assert_eq!(head.size_bytes, data.len() as u64);
    let url = store.presign_get(&key, Duration::from_secs(120)).unwrap();
    let bytes = reqwest::get(&url).await.unwrap().bytes().await.unwrap();
    assert_eq!(sha_hex(&bytes), sha_hex(&data));
    assert!(
        JsonFileStateStore::new(&state_path)
            .load_all()
            .await
            .unwrap()
            .is_empty()
    );
    up.shutdown().await;
}
