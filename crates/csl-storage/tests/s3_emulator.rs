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
        let url = store
            .presign_upload_part(&key, &upload_id, n, e - s, TTL)
            .unwrap();
        let etag = put(&url, data[s as usize..e as usize].to_vec()).await;
        etags.push(PartEtag {
            part_number: n,
            etag,
        });
    }

    let listed = store.list_parts(&key, &upload_id).await.unwrap();
    assert_eq!(listed, etags);
    let sizes: Vec<u64> = store
        .list_parts_detailed(&key, &upload_id)
        .await
        .unwrap()
        .iter()
        .map(|p| p.size_bytes)
        .collect();
    assert_eq!(sizes, [5 * MIB as u64, 5 * MIB as u64, 12_345]);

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
    // T2.85: the provider's Last-Modified is parsed, and is recent.
    let modified = head.last_modified.expect("HEAD returns Last-Modified");
    let age = std::time::SystemTime::now()
        .duration_since(modified)
        .unwrap_or_default();
    assert!(age < std::time::Duration::from_secs(600), "age {age:?}");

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
    let url = store.presign_upload_part(key, &id, 1, 1024, TTL).unwrap();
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
    let url1 = store
        .presign_upload_part(key, &id, 1, 5 * MIB as u64, TTL)
        .unwrap();
    put(&url1, data[..5 * MIB].to_vec()).await;
    drop(store);

    // Second "session" (new process) discovers progress through list_parts.
    let store = R2Store::new(&config(&ep, &bucket)).unwrap();
    let done = store.list_parts(key, &id).await.unwrap();
    assert_eq!(done.len(), 1);
    assert_eq!(done[0].part_number, 1);
    let url2 = store.presign_upload_part(key, &id, 2, 777, TTL).unwrap();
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
        let url = store.presign_upload_part(key, &id, n, 100, TTL).unwrap();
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
    let url = store.presign_upload_part(key, &id, 1, 2048, TTL).unwrap();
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
    let url = store.presign_upload_part(&src, &id, 1, 4096, TTL).unwrap();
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

/// Run the botocore SigV4 oracle (`tests/sigv4_oracle.py`) on `url` for a request with
/// `headers`; `None` when no oracle interpreter is configured (`CSL_SIGV4_PYTHON`).
fn oracle_accepts(method: &str, url: &str, headers: &[(&str, String)]) -> Option<bool> {
    let python = std::env::var("CSL_SIGV4_PYTHON")
        .ok()
        .filter(|v| !v.is_empty())?;
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/sigv4_oracle.py");
    let out = std::process::Command::new(python)
        .arg("-I")
        .arg(script)
        .args([method, url, "testing", "testing"])
        .args(headers.iter().map(|(k, v)| format!("{k}:{v}")))
        .output()
        .expect("run sigv4 oracle");
    eprintln!("oracle: {}", String::from_utf8_lossy(&out.stdout).trim());
    match out.status.code() {
        Some(0) => Some(true),
        Some(1) => Some(false),
        _ => panic!("oracle failed: {}", String::from_utf8_lossy(&out.stderr)),
    }
}

/// SEC-006: the part size is bound into the presigned URL. moto does not verify presigned
/// signatures (its auth only parses an `Authorization` header), so the binding is proven with
/// an independent SigV4 implementation (botocore), and the stored part sizes with ListParts.
#[tokio::test]
async fn sec_006_part_length_is_signed() {
    let Some(ep) = endpoint() else { return };
    let (store, _) = make_store(&ep).await;
    let key = "clips/u/sec006.mp4";
    let id = store.create_multipart(key, "video/mp4").await.unwrap();
    let len = 4096u64;
    let url = store.presign_upload_part(key, &id, 1, len, TTL).unwrap();
    assert!(
        url.contains("X-Amz-SignedHeaders=content-length%3Bhost"),
        "{url}"
    );

    match oracle_accepts("PUT", &url, &[("content-length", len.to_string())]) {
        Some(ok) => {
            assert!(ok, "signature must verify for the planned length");
            let bigger = oracle_accepts("PUT", &url, &[("content-length", (len + 1).to_string())]);
            assert_eq!(bigger, Some(false), "a longer body must fail verification");
            let huge = oracle_accepts("PUT", &url, &[("content-length", "5368709120".into())]);
            assert_eq!(huge, Some(false));
        }
        None => eprintln!("NOTE: CSL_SIGV4_PYTHON not set; signature binding not checked"),
    }

    // The planned length is accepted by the emulator and ListParts reports the stored size.
    let etag = put(&url, pattern(len as usize, 1)).await;
    let parts = store.list_parts_detailed(key, &id).await.unwrap();
    assert_eq!(parts.len(), 1);
    assert_eq!((parts[0].size_bytes, &parts[0].etag), (len, &etag));
    store.abort_multipart(key, &id).await.unwrap();
}

/// Thumbnails: single-object PUT with signed type + length; GET pins the response type.
#[tokio::test]
async fn presigned_put_and_get_response_overrides() {
    let Some(ep) = endpoint() else { return };
    let (store, _) = make_store(&ep).await;
    let key = "thumbs/u/c.jpg";
    let body = pattern(3000, 4);
    let url = store
        .presign_put(key, "image/jpeg", body.len() as u64, TTL)
        .unwrap();
    if let Some(ok) = oracle_accepts(
        "PUT",
        &url,
        &[
            ("content-length", body.len().to_string()),
            ("content-type", "image/jpeg".into()),
        ],
    ) {
        assert!(ok);
        let wrong_type = oracle_accepts(
            "PUT",
            &url,
            &[
                ("content-length", body.len().to_string()),
                ("content-type", "text/html".into()),
            ],
        );
        assert_eq!(wrong_type, Some(false), "content type must be bound");
    }
    let resp = reqwest::Client::new()
        .put(&url)
        .header("content-type", "image/jpeg")
        .body(body.clone())
        .send()
        .await
        .unwrap();
    assert!(resp.status().is_success(), "PUT: {}", resp.status());
    let head = store.head(key).await.unwrap().unwrap();
    assert_eq!(head.size_bytes, body.len() as u64);
    assert_eq!(head.content_type.as_deref(), Some("image/jpeg"));

    // SEC-014: clip downloads are attachments of type video/mp4 whatever was stored.
    let clip = "clips/u/c.mp4";
    let id = store.create_multipart(clip, "video/mp4").await.unwrap();
    let part = store.presign_upload_part(clip, &id, 1, 100, TTL).unwrap();
    let etag = put(&part, pattern(100, 2)).await;
    store
        .complete_multipart(
            clip,
            &id,
            &[PartEtag {
                part_number: 1,
                etag,
            }],
        )
        .await
        .unwrap();
    let get = reqwest::get(store.presign_get(clip, TTL).unwrap())
        .await
        .unwrap();
    assert!(get.status().is_success());
    eprintln!(
        "GET headers: type={:?} disposition={:?}",
        get.headers().get("content-type"),
        get.headers().get("content-disposition")
    );
    assert_eq!(get.headers()["content-type"], "video/mp4");
    assert_eq!(get.headers()["content-disposition"], "attachment");
}
