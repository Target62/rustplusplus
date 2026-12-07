//! Register -> upload -> complete through the real HTTP API with the real `csl_storage::R2Store`
//! against an S3-compatible emulator (moto). Skips unless `CSL_S3_TEST_ENDPOINT` is set, e.g.
//!
//! ```text
//! python3 -m venv /tmp/a08a-venv && /tmp/a08a-venv/bin/pip install 'moto[server]'
//! /tmp/a08a-venv/bin/moto_server -H 127.0.0.1 -p 5121 &
//! CSL_S3_TEST_ENDPOINT=http://127.0.0.1:5121 cargo test -p csl-api --test r2_storage
//! ```
mod common;

use common::*;
use csl_api::config::R2Config;
use csl_contracts::api::{
    CompleteUploadRequest, CompletedPart, CreateUploadRequest, CreateUploadResponse, DownloadUrl,
    PresignPartsRequest, PresignPartsResponse, Role,
};
use csl_contracts::clip::{ClipMetadata, UploadStatus};
use sha2::{Digest, Sha256};

const MIB: u64 = 1024 * 1024;
const P1: u64 = 76561198000000001;

fn r2_config(endpoint: &str, bucket: &str) -> R2Config {
    R2Config {
        account_id: None,
        access_key_id: "testing".into(),
        secret_access_key: "testing".into(),
        bucket: bucket.into(),
        endpoint: endpoint.into(),
        region: "us-east-1".into(),
        path_style: true,
    }
}

fn pattern(len: usize) -> Vec<u8> {
    (0..len)
        .map(|i| (i as u8).wrapping_mul(31).wrapping_add(7))
        .collect()
}

#[tokio::test]
async fn register_upload_complete_against_s3_emulator() {
    let Ok(endpoint) = std::env::var("CSL_S3_TEST_ENDPOINT") else {
        // CI sets CSL_REQUIRE_S3=1 so a missing emulator fails instead of passing vacuously (M-2).
        assert!(
            std::env::var_os("CSL_REQUIRE_S3").is_none(),
            "CSL_REQUIRE_S3 is set but CSL_S3_TEST_ENDPOINT is not: the S3 emulator did not start"
        );
        eprintln!("SKIP: CSL_S3_TEST_ENDPOINT not set");
        return;
    };
    let bucket = format!("csl-a08a-{}", uuid::Uuid::new_v4().simple());
    let http = reqwest::Client::new();
    let r = http
        .put(format!("{endpoint}/{bucket}"))
        .header("content-length", "0")
        .send()
        .await
        .unwrap();
    assert!(r.status().is_success(), "create bucket: {}", r.status());

    let store = csl_api::store::build_r2_store(&r2_config(&endpoint, &bucket)).unwrap();
    let app = TestApp::spawn_full(|c| c.default_part_size = 5 * MIB, Some(store), None).await;
    let user = app.login(P1).await;
    let admin = app.login_as(76561198000000099, &[Role::Admin]).await;

    // 11 MiB -> 3 parts (5 + 5 + 1)
    // F-25: the content check reads the first KiB with a ranged GET, so start like an MP4.
    let mut data = pattern(11 * MIB as usize);
    data[..mem_store::SYNTHETIC_MP4_HEAD.len()].copy_from_slice(mem_store::SYNTHETIC_MP4_HEAD);
    let sha = hex::encode(Sha256::digest(&data));
    let mut clip: ClipMetadata = sample_clip(1, data.len() as u64);
    clip.sha256 = Some(sha.clone());
    let stored = register_clip(&app, &user, &clip).await;
    assert_eq!(stored.upload, UploadStatus::NotUploaded);

    let r = app
        .post_json(
            &user,
            &format!("/v1/clips/{}/upload", clip.id),
            &CreateUploadRequest {
                size_bytes: clip.size_bytes,
                sha256: sha,
                content_type: "video/mp4".into(),
            },
        )
        .await;
    assert_eq!(r.status(), 200, "{}", r.text().await.unwrap());
    let up: CreateUploadResponse = r.json().await.unwrap();
    assert_eq!(up.part_count, 3);
    assert_eq!(up.part_size, 5 * MIB);

    let r = app
        .post_json(
            &user,
            &format!("/v1/uploads/{}/parts", up.upload_id),
            &PresignPartsRequest {
                part_numbers: vec![1, 2, 3],
            },
        )
        .await;
    assert_eq!(r.status(), 200, "{}", r.text().await.unwrap());
    let presigned: PresignPartsResponse = r.json().await.unwrap();
    assert_eq!(presigned.parts.len(), 3);

    let mut done = vec![];
    for p in &presigned.parts {
        let start = (u64::from(p.part_number) - 1) * up.part_size;
        let end = (start + up.part_size).min(data.len() as u64);
        let r = http
            .put(&p.url)
            .body(data[start as usize..end as usize].to_vec())
            .send()
            .await
            .unwrap();
        assert!(
            r.status().is_success(),
            "part {}: {}",
            p.part_number,
            r.status()
        );
        done.push(CompletedPart {
            part_number: p.part_number,
            etag: r.headers()["etag"].to_str().unwrap().to_owned(),
        });
    }

    let r = app
        .post_json(
            &user,
            &format!("/v1/uploads/{}/complete", up.upload_id),
            &CompleteUploadRequest { parts: done },
        )
        .await;
    assert_eq!(r.status(), 200, "{}", r.text().await.unwrap());
    let finished: ClipMetadata = r.json().await.unwrap();
    assert!(
        matches!(finished.upload, UploadStatus::Uploaded { .. }),
        "{:?}",
        finished.upload
    );

    // The object really is in the bucket: staff download URL -> bytes identical.
    let r = app
        .get(&admin, &format!("/v1/admin/clips/{}/download", clip.id))
        .await;
    assert_eq!(r.status(), 200, "{}", r.text().await.unwrap());
    let dl: DownloadUrl = r.json().await.unwrap();
    let bytes = http
        .get(&dl.url)
        .send()
        .await
        .unwrap()
        .bytes()
        .await
        .unwrap();
    assert_eq!(bytes.len(), data.len());
    assert_eq!(Sha256::digest(&bytes), Sha256::digest(&data));

    // F-27 against the real S3 API: the default streaming `hash_object` (presigned GET).
    let digest = app
        .state
        .store
        .hash_object(
            &format!("clips/{}/{}.mp4", user.user_id, clip.id),
            clip.size_bytes,
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(digest.bytes, clip.size_bytes);
    assert_eq!(Some(digest.sha256_hex()), clip.sha256);
    // Capped read: an object longer than allowed reports `max + 1` bytes.
    let capped = app
        .state
        .store
        .hash_object(&format!("clips/{}/{}.mp4", user.user_id, clip.id), 1000)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(capped.bytes, 1001);
    assert!(
        app.state
            .store
            .hash_object("clips/none/missing.mp4", 10)
            .await
            .unwrap()
            .is_none()
    );
    let rep = csl_api::verifier::run_once(&app.state).await.unwrap();
    assert_eq!((rep.claimed, rep.verified), (1, 1), "{rep:?}");

    // An MP4-looking upload whose declared sha256 is wrong: quarantined, object deleted.
    let mut lie = pattern(6 * MIB as usize);
    lie[..mem_store::SYNTHETIC_MP4_HEAD.len()].copy_from_slice(mem_store::SYNTHETIC_MP4_HEAD);
    let mut liar: ClipMetadata = sample_clip(3, lie.len() as u64);
    liar.sha256 = Some(hex::encode(Sha256::digest(b"something else")));
    register_clip(&app, &user, &liar).await;
    let up: CreateUploadResponse = app
        .post_json(
            &user,
            &format!("/v1/clips/{}/upload", liar.id),
            &CreateUploadRequest {
                size_bytes: liar.size_bytes,
                sha256: liar.sha256.clone().unwrap(),
                content_type: "video/mp4".into(),
            },
        )
        .await
        .json()
        .await
        .unwrap();
    let presigned: PresignPartsResponse = app
        .post_json(
            &user,
            &format!("/v1/uploads/{}/parts", up.upload_id),
            &PresignPartsRequest {
                part_numbers: (1..=up.part_count).collect(),
            },
        )
        .await
        .json()
        .await
        .unwrap();
    let mut done = vec![];
    for p in &presigned.parts {
        let start = (u64::from(p.part_number) - 1) * up.part_size;
        let end = (start + up.part_size).min(lie.len() as u64);
        let r = http
            .put(&p.url)
            .body(lie[start as usize..end as usize].to_vec())
            .send()
            .await
            .unwrap();
        assert!(r.status().is_success());
        done.push(CompletedPart {
            part_number: p.part_number,
            etag: r.headers()["etag"].to_str().unwrap().to_owned(),
        });
    }
    let r = app
        .post_json(
            &user,
            &format!("/v1/uploads/{}/complete", up.upload_id),
            &CompleteUploadRequest { parts: done },
        )
        .await;
    assert_eq!(
        r.status(),
        200,
        "accepted at complete: the hash is checked later"
    );
    let rep = csl_api::verifier::run_once(&app.state).await.unwrap();
    assert_eq!((rep.claimed, rep.mismatched), (1, 1), "{rep:?}");
    let liar_key = format!("clips/{}/{}.mp4", user.user_id, liar.id);
    assert!(app.state.store.head(&liar_key).await.unwrap().is_none());
    let item: csl_contracts::api::AdminClipItem = app
        .get(&admin, &format!("/v1/admin/clips/{}", liar.id))
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(
        item.sha256_verification,
        csl_contracts::api::Sha256Verification::Mismatch
    );

    // F-25 against the real S3 API: a non-MP4 object (6 MiB, 2 parts) is detected by the
    // ranged read of its first KiB, deleted, and the upload refused.
    let junk = pattern(6 * MIB as usize);
    let mut clip: ClipMetadata = sample_clip(2, junk.len() as u64);
    clip.sha256 = Some(hex::encode(Sha256::digest(&junk)));
    register_clip(&app, &user, &clip).await;
    let r = app
        .post_json(
            &user,
            &format!("/v1/clips/{}/upload", clip.id),
            &CreateUploadRequest {
                size_bytes: clip.size_bytes,
                sha256: clip.sha256.clone().unwrap(),
                content_type: "video/mp4".into(),
            },
        )
        .await;
    assert_eq!(r.status(), 200, "{}", r.text().await.unwrap());
    let up: CreateUploadResponse = r.json().await.unwrap();
    let presigned: PresignPartsResponse = app
        .post_json(
            &user,
            &format!("/v1/uploads/{}/parts", up.upload_id),
            &PresignPartsRequest {
                part_numbers: (1..=up.part_count).collect(),
            },
        )
        .await
        .json()
        .await
        .unwrap();
    let mut done = vec![];
    for p in &presigned.parts {
        let start = (u64::from(p.part_number) - 1) * up.part_size;
        let end = (start + up.part_size).min(junk.len() as u64);
        let r = http
            .put(&p.url)
            .body(junk[start as usize..end as usize].to_vec())
            .send()
            .await
            .unwrap();
        assert!(r.status().is_success());
        done.push(CompletedPart {
            part_number: p.part_number,
            etag: r.headers()["etag"].to_str().unwrap().to_owned(),
        });
    }
    let r = app
        .post_json(
            &user,
            &format!("/v1/uploads/{}/complete", up.upload_id),
            &CompleteUploadRequest { parts: done },
        )
        .await;
    assert_eq!(r.status(), 400);
    let body: serde_json::Value = r.json().await.unwrap();
    assert_eq!(body["reason"], "not_mp4", "{body}");
    let key = format!("clips/{}/{}.mp4", user.user_id, clip.id);
    assert!(
        app.state.store.head(&key).await.unwrap().is_none(),
        "rejected object is deleted from the bucket"
    );
}
