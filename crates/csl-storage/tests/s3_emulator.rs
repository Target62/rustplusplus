//! Integration tests of `R2Store` against an S3-compatible emulator (moto server).
//!
//! Set `CSL_S3_TEST_ENDPOINT` (e.g. `http://127.0.0.1:5101`) to run them; otherwise they skip.
//! `tests/run-emulator-tests.sh` starts moto, runs these tests and stops moto.

use std::time::Duration;

use csl_storage::{
    ObjectStore, PartEtag, R2Config, R2Store, Secret, StorageError, clip_object_key,
    plan_parts_with,
};
use rusty_s3::{Bucket, Credentials, S3Action, UrlStyle};
use sha2::{Digest, Sha256};

const MIB: usize = 1024 * 1024;

fn endpoint() -> Option<String> {
    match std::env::var("CSL_S3_TEST_ENDPOINT") {
        Ok(v) if !v.is_empty() => Some(v),
        _ => {
            eprintln!("SKIP: CSL_S3_TEST_ENDPOINT not set (run tests/run-emulator-tests.sh)");
            None
        }
    }
}

fn unique_bucket() -> String {
    format!("csl-test-{}", uuid_like())
}

fn uuid_like() -> String {
    let id = csl_contracts::ids::ClipId::new().to_string();
    id.replace('-', "")[..20].to_owned()
}

fn config(endpoint: &str, bucket: &str) -> R2Config {
    R2Config {
        endpoint: endpoint.to_owned(),
        bucket: bucket.to_owned(),
        region: "us-east-1".into(),
        access_key_id: "testing".into(),
        secret_access_key: Secret::new("testing"),
        path_style: true,
    }
}

async fn make_store(endpoint: &str) -> (R2Store, String) {
    let bucket_name = unique_bucket();
    let cfg = config(endpoint, &bucket_name);
    let bucket = Bucket::new(
        endpoint.parse().unwrap(),
        UrlStyle::Path,
        bucket_name.clone(),
        "us-east-1",
    )
    .unwrap();
    let creds = Credentials::new("testing", "testing");
    let url = bucket.create_bucket(&creds).sign(Duration::from_secs(60));
    let resp = reqwest::Client::new()
        .put(url)
        .header("content-length", "0")
        .body("")
        .send()
        .await
        .unwrap();
    assert!(
        resp.status().is_success(),
        "create bucket: {}",
        resp.status()
    );
    (R2Store::new(&cfg).unwrap(), bucket_name)
}

fn pattern(len: usize, seed: u8) -> Vec<u8> {
    (0..len)
        .map(|i| (i as u8).wrapping_mul(31).wrapping_add(seed))
        .collect()
}

async fn put(url: &str, body: Vec<u8>) -> String {
    let resp = reqwest::Client::new()
        .put(url)
        .body(body)
        .send()
        .await
        .unwrap();
    assert!(resp.status().is_success(), "part PUT: {}", resp.status());
    resp.headers()
        .get("etag")
        .expect("etag header")
        .to_str()
        .unwrap()
        .to_owned()
}

fn sha(data: &[u8]) -> String {
    format!("{:x}", Sha256::digest(data))
}

const TTL: Duration = Duration::from_secs(300);

#[tokio::test]
async fn full_multipart_flow() {
    let Some(ep) = endpoint() else { return };
    let (store, _bucket) = make_store(&ep).await;
    let key = clip_object_key(
        &csl_contracts::ids::UserId::new(),
        &csl_contracts::ids::ClipId::new(),
    );

    // Three parts: two full 5 MiB parts and a short tail, as planned by the part planner.
    let plan = plan_parts_with((10 * MIB + 12_345) as u64, 5 * MIB as u64).unwrap();
    assert_eq!((plan.part_count, plan.part_size), (3, 5 * MIB as u64));
    let data: Vec<u8> = pattern(10 * MIB + 12_345, 7);

    let upload_id = store.create_multipart(&key, "video/mp4").await.unwrap();
    assert!(!upload_id.is_empty());

    let mut etags = Vec::new();
    for n in 1..=plan.part_count {
        let (s, e) = plan.range(n).unwrap();
        let url = store.presign_upload_part(&key, &upload_id, n, TTL).unwrap();
        let etag = put(&url, data[s as usize..e as usize].to_vec()).await;
        etags.push(PartEtag {
            part_number: n,
            etag,
        });
    }

    let listed = store.list_parts(&key, &upload_id).await.unwrap();
    assert_eq!(listed, etags);

    // Completing in a shuffled order must work (R2Store sorts).
    let mut shuffled = etags.clone();
    shuffled.reverse();
    store
        .complete_multipart(&key, &upload_id, &shuffled)
        .await
        .unwrap();

    let head = store.head(&key).await.unwrap().expect("object exists");
    assert_eq!(head.size_bytes, data.len() as u64);
    assert_eq!(head.content_type.as_deref(), Some("video/mp4"));

    let get_url = store.presign_get(&key, TTL).unwrap();
    let downloaded = reqwest::get(&get_url).await.unwrap().bytes().await.unwrap();
    assert_eq!(sha(&downloaded), sha(&data));

    store.delete(&key).await.unwrap();
    assert!(store.head(&key).await.unwrap().is_none());
    // delete is idempotent
    store.delete(&key).await.unwrap();
}

#[tokio::test]
async fn abort_discards_upload() {
    let Some(ep) = endpoint() else { return };
    let (store, _) = make_store(&ep).await;
    let key = "clips/u/abort.mp4";
    let id = store.create_multipart(key, "video/mp4").await.unwrap();
    let url = store.presign_upload_part(key, &id, 1, TTL).unwrap();
    put(&url, pattern(1024, 1)).await;
    store.abort_multipart(key, &id).await.unwrap();
    assert!(matches!(
        store.list_parts(key, &id).await,
        Err(StorageError::NotFound)
    ));
    assert!(matches!(
        store.abort_multipart(key, &id).await,
        Err(StorageError::NotFound)
    ));
    assert!(store.head(key).await.unwrap().is_none());
}

#[tokio::test]
async fn resume_via_list_parts_with_a_fresh_store() {
    let Some(ep) = endpoint() else { return };
    let (store, bucket) = make_store(&ep).await;
    let key = "clips/u/resume.mp4";
    let data = pattern(5 * MIB + 777, 3);
    let id = store.create_multipart(key, "video/mp4").await.unwrap();

    // First "session" uploads only part 1, then disappears.
    let url1 = store.presign_upload_part(key, &id, 1, TTL).unwrap();
    put(&url1, data[..5 * MIB].to_vec()).await;
    drop(store);

    // Second "session" (new process) discovers progress through list_parts.
    let store = R2Store::new(&config(&ep, &bucket)).unwrap();
    let done = store.list_parts(key, &id).await.unwrap();
    assert_eq!(done.len(), 1);
    assert_eq!(done[0].part_number, 1);
    let url2 = store.presign_upload_part(key, &id, 2, TTL).unwrap();
    let e2 = put(&url2, data[5 * MIB..].to_vec()).await;
    let mut parts = done;
    parts.push(PartEtag {
        part_number: 2,
        etag: e2,
    });
    store.complete_multipart(key, &id, &parts).await.unwrap();

    let get = store.presign_get(key, TTL).unwrap();
    let bytes = reqwest::get(&get).await.unwrap().bytes().await.unwrap();
    assert_eq!(sha(&bytes), sha(&data));
}

#[tokio::test]
async fn list_parts_paginates() {
    let Some(ep) = endpoint() else { return };
    let (store, _) = make_store(&ep).await;
    let store = store.with_list_page_size(2);
    let key = "clips/u/paged.mp4";
    let id = store.create_multipart(key, "video/mp4").await.unwrap();
    for n in 1..=5u32 {
        let url = store.presign_upload_part(key, &id, n, TTL).unwrap();
        put(&url, pattern(100, n as u8)).await;
    }
    let parts = store.list_parts(key, &id).await.unwrap();
    assert_eq!(
        parts.iter().map(|p| p.part_number).collect::<Vec<_>>(),
        vec![1, 2, 3, 4, 5]
    );
    store.abort_multipart(key, &id).await.unwrap();
}

#[tokio::test]
async fn complete_rejects_bad_input() {
    let Some(ep) = endpoint() else { return };
    let (store, _) = make_store(&ep).await;
    let key = "clips/u/bad.mp4";
    let id = store.create_multipart(key, "video/mp4").await.unwrap();
    let url = store.presign_upload_part(key, &id, 1, TTL).unwrap();
    put(&url, pattern(2048, 9)).await;

    // gap in numbering is rejected client side
    let err = store
        .complete_multipart(
            key,
            &id,
            &[PartEtag {
                part_number: 2,
                etag: "\"x\"".into(),
            }],
        )
        .await
        .unwrap_err();
    assert!(matches!(err, StorageError::InvalidRequest(_)), "{err:?}");

    // wrong etag is rejected by the server
    let err = store
        .complete_multipart(
            key,
            &id,
            &[PartEtag {
                part_number: 1,
                etag: "\"deadbeef\"".into(),
            }],
        )
        .await
        .unwrap_err();
    assert!(
        matches!(
            err,
            StorageError::InvalidRequest(_) | StorageError::Backend { .. }
        ),
        "{err:?}"
    );

    // unknown upload id (moto answers CompleteMultipartUpload for unknown ids with a 500, so use
    // ListParts, which every S3 implementation maps to NoSuchUpload)
    let err = store.list_parts(key, "does-not-exist").await.unwrap_err();
    assert!(matches!(err, StorageError::NotFound), "{err:?}");
    store.abort_multipart(key, &id).await.unwrap();
}

#[tokio::test]
async fn copy_object_moves_clip_to_approved_prefix() {
    let Some(ep) = endpoint() else { return };
    let (store, _) = make_store(&ep).await;
    let (user, clip) = (
        csl_contracts::ids::UserId::new(),
        csl_contracts::ids::ClipId::new(),
    );
    let src = clip_object_key(&user, &clip);
    let dst = csl_storage::approved_object_key(&user, &clip);
    let data = pattern(4096, 5);
    let id = store.create_multipart(&src, "video/mp4").await.unwrap();
    let url = store.presign_upload_part(&src, &id, 1, TTL).unwrap();
    let etag = put(&url, data.clone()).await;
    store
        .complete_multipart(
            &src,
            &id,
            &[PartEtag {
                part_number: 1,
                etag,
            }],
        )
        .await
        .unwrap();

    store.copy_object(&src, &dst).await.unwrap();
    assert_eq!(store.head(&dst).await.unwrap().unwrap().size_bytes, 4096);
    store.delete(&src).await.unwrap();
    assert!(store.head(&src).await.unwrap().is_none());
    let get = store.presign_get(&dst, TTL).unwrap();
    let bytes = reqwest::get(&get).await.unwrap().bytes().await.unwrap();
    assert_eq!(sha(&bytes), sha(&data));

    let err = store
        .copy_object("clips/u/missing.mp4", &dst)
        .await
        .unwrap_err();
    assert!(matches!(err, StorageError::NotFound), "{err:?}");
}
