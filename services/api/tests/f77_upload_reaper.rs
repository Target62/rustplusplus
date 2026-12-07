//! F-77: the maintenance reaper for uploads stuck in `created`/`uploading`.
mod common;

use common::*;
use csl_api::config::R2Config;
use csl_contracts::api::{
    CompleteUploadRequest, CompletedPart, CreateUploadRequest, CreateUploadResponse,
};
use csl_contracts::clip::ClipMetadata;
use std::time::Duration;
use uuid::Uuid;

const MIB: u64 = 1024 * 1024;
const P1: u64 = 76561198000000001;
const DAY_MS: i64 = 86_400_000;
const AGE: Duration = Duration::from_secs(3 * 86_400);

async fn create(app: &TestApp, s: &Session, c: &ClipMetadata) -> CreateUploadResponse {
    let r = create_raw(app, s, c).await;
    assert_eq!(r.status(), 200, "{}", r.text().await.unwrap());
    r.json().await.unwrap()
}

async fn create_raw(app: &TestApp, s: &Session, c: &ClipMetadata) -> reqwest::Response {
    app.post_json(
        s,
        &format!("/v1/clips/{}/upload", c.id),
        &CreateUploadRequest {
            size_bytes: c.size_bytes,
            sha256: c.sha256.clone().unwrap(),
            content_type: "video/mp4".into(),
        },
    )
    .await
}

async fn backdate(app: &TestApp, upload: Uuid, days: i64) {
    sqlx::query(
        "UPDATE uploads SET created_at = created_at - $2, updated_at = updated_at - $2
         WHERE id = $1",
    )
    .bind(upload)
    .bind(days * DAY_MS)
    .execute(&app.db)
    .await
    .unwrap();
}

async fn state_of(app: &TestApp, upload: Uuid) -> (String, String) {
    sqlx::query_as(
        "SELECT u.state, c.upload_status FROM uploads u JOIN clips c ON c.id = u.clip_id
         WHERE u.id = $1",
    )
    .bind(upload)
    .fetch_one(&app.db)
    .await
    .unwrap()
}

async fn audit_rows(app: &TestApp) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM audit_log WHERE action = 'upload.reaped'")
        .fetch_one(&app.db)
        .await
        .unwrap()
}

async fn reap(app: &TestApp) -> csl_api::uploads::ReapReport {
    csl_api::uploads::reap_stale_uploads(&app.state, AGE, 100)
        .await
        .unwrap()
}

async fn upload_key(app: &TestApp, upload: Uuid) -> String {
    sqlx::query_scalar("SELECT object_key FROM uploads WHERE id = $1")
        .bind(upload)
        .fetch_one(&app.db)
        .await
        .unwrap()
}

#[tokio::test]
async fn stale_rows_are_reaped_and_young_rows_untouched() {
    let app = TestApp::spawn().await;
    let s = app.login(P1).await;
    let old_created = register_clip(&app, &s, &sample_clip(1, 6 * MIB)).await;
    let old_uploading = register_clip(&app, &s, &sample_clip(2, 6 * MIB)).await;
    let young = register_clip(&app, &s, &sample_clip(3, 6 * MIB)).await;
    let a = create(&app, &s, &old_created).await;
    let b = create(&app, &s, &old_uploading).await;
    let y = create(&app, &s, &young).await;
    // `b` moves to `uploading` through presign.
    let r = app
        .post_json(
            &s,
            &format!("/v1/uploads/{}/parts", b.upload_id),
            &csl_contracts::api::PresignPartsRequest {
                part_numbers: vec![1],
            },
        )
        .await;
    assert_eq!(r.status(), 200);
    assert_eq!(state_of(&app, b.upload_id.0).await.0, "uploading");
    backdate(&app, a.upload_id.0, 4).await;
    backdate(&app, b.upload_id.0, 4).await;
    backdate(&app, y.upload_id.0, 2).await; // younger than 3 days

    let r = reap(&app).await;
    assert_eq!((r.reaped, r.provider_abort_failed), (2, 0));
    assert_eq!(
        state_of(&app, a.upload_id.0).await,
        ("aborted".into(), "not_uploaded".into())
    );
    assert_eq!(
        state_of(&app, b.upload_id.0).await,
        ("aborted".into(), "not_uploaded".into())
    );
    assert_eq!(
        state_of(&app, y.upload_id.0).await,
        ("created".into(), "uploading".into())
    );
    let calls = app.store.calls();
    assert_eq!(
        calls.iter().filter(|c| c.starts_with("abort:")).count(),
        2,
        "{calls:?}"
    );
    assert_eq!(audit_rows(&app).await, 2);
    let actor: Option<Uuid> = sqlx::query_scalar(
        "SELECT actor_user_id FROM audit_log WHERE action = 'upload.reaped' LIMIT 1",
    )
    .fetch_one(&app.db)
    .await
    .unwrap();
    assert!(actor.is_none());

    // Idempotent: nothing left to do, no second audit row, no further provider calls.
    let n_calls = app.store.calls().len();
    assert_eq!(reap(&app).await, csl_api::uploads::ReapReport::default());
    assert_eq!(audit_rows(&app).await, 2);
    assert_eq!(app.store.calls().len(), n_calls);
}

#[tokio::test]
async fn quota_is_released_and_the_clip_can_upload_again() {
    // Quota exactly one clip: a stuck upload blocks a second clip until it is reaped.
    let app = TestApp::spawn_with(|c| {
        c.max_clip_bytes = 6 * MIB;
        c.user_quota_bytes = 6 * MIB;
    })
    .await;
    let s = app.login(P1).await;
    let c1 = register_clip(&app, &s, &sample_clip(1, 6 * MIB)).await;
    let c2 = register_clip(&app, &s, &sample_clip(2, 6 * MIB)).await;
    let up = create(&app, &s, &c1).await;
    let r = create_raw(&app, &s, &c2).await;
    assert_eq!(r.status(), 413, "quota must be held by the stuck upload");
    backdate(&app, up.upload_id.0, 4).await;
    assert_eq!(reap(&app).await.reaped, 1);
    let up2 = create(&app, &s, &c2).await;
    assert!(!provider_id(&app, up2.upload_id.0).await.is_empty());
    // The reaped upload now answers like an aborted one.
    let r = app
        .post_json(
            &s,
            &format!("/v1/uploads/{}/complete", up.upload_id),
            &CompleteUploadRequest { parts: vec![] },
        )
        .await;
    assert_eq!(r.status(), 409);
}

#[tokio::test]
async fn a_provider_session_that_is_already_gone_counts_as_success() {
    let app = TestApp::spawn().await;
    let s = app.login(P1).await;
    let c = register_clip(&app, &s, &sample_clip(1, 6 * MIB)).await;
    let up = create(&app, &s, &c).await;
    let key = upload_key(&app, up.upload_id.0).await;
    // The bucket lifecycle already aborted the session: the store answers NotFound.
    app.state
        .store
        .abort_multipart(&key, &provider_id(&app, up.upload_id.0).await)
        .await
        .unwrap();
    backdate(&app, up.upload_id.0, 4).await;
    assert_eq!(reap(&app).await.reaped, 1);
    assert_eq!(state_of(&app, up.upload_id.0).await.0, "aborted");
}

#[tokio::test]
async fn completion_racing_the_reaper() {
    let app = TestApp::spawn().await;
    let s = app.login(P1).await;
    let win = register_clip(&app, &s, &sample_clip(1, 6 * MIB)).await;
    let lose = register_clip(&app, &s, &sample_clip(2, 6 * MIB)).await;
    let held = register_clip(&app, &s, &sample_clip(3, 6 * MIB)).await;

    // (a) Completion commits first: the row is no longer a candidate; the clip stays uploaded.
    let done = upload_clip(&app, &s, &win).await;
    assert!(matches!(
        done.upload,
        csl_contracts::clip::UploadStatus::Uploaded { .. }
    ));
    sqlx::query("UPDATE uploads SET created_at = created_at - $1")
        .bind(4 * DAY_MS)
        .execute(&app.db)
        .await
        .unwrap();
    assert_eq!(reap(&app).await.reaped, 0);
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT upload_status FROM clips WHERE id = $1")
            .bind(win.id.0)
            .fetch_one(&app.db)
            .await
            .unwrap(),
        "uploaded"
    );

    // (b) Reaper first: complete gets the same 409 as for a client abort.
    let l = create(&app, &s, &lose).await;
    backdate(&app, l.upload_id.0, 4).await;
    let etag = app
        .store
        .put_part(&provider_id(&app, l.upload_id.0).await, 1, l.part_size);
    assert_eq!(reap(&app).await.reaped, 1);
    let r = app
        .post_json(
            &s,
            &format!("/v1/uploads/{}/complete", l.upload_id),
            &CompleteUploadRequest {
                parts: vec![CompletedPart {
                    part_number: 1,
                    etag,
                }],
            },
        )
        .await;
    assert_eq!(r.status(), 409);

    // (c) A row locked by a live request (here: an open transaction) is skipped, never waited
    // for; it is reaped by the next run once the lock is gone.
    let h = create(&app, &s, &held).await;
    backdate(&app, h.upload_id.0, 4).await;
    let mut tx = app.db.begin().await.unwrap();
    sqlx::query("SELECT id FROM uploads WHERE id = $1 FOR UPDATE")
        .bind(h.upload_id.0)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    let r = tokio::time::timeout(Duration::from_secs(5), reap(&app))
        .await
        .expect("the reaper must not wait for a locked row");
    assert_eq!(r.reaped, 0);
    assert_eq!(state_of(&app, h.upload_id.0).await.0, "created");
    tx.commit().await.unwrap();
    assert_eq!(reap(&app).await.reaped, 1);
}

/// T77-02: the provider already assembled the object (a `complete` is in flight, or its answer
/// was lost) while the row is still active. The abort answers NotFound, the HEAD finds the
/// object, and the reaper leaves the row, the clip and the quota alone.
#[tokio::test]
async fn an_upload_assembled_at_the_provider_is_not_reaped() {
    let app = TestApp::spawn().await;
    let s = app.login(P1).await;
    let c = register_clip(&app, &s, &sample_clip(1, 6 * MIB)).await;
    let up = create(&app, &s, &c).await;
    let key = upload_key(&app, up.upload_id.0).await;
    let pid = provider_id(&app, up.upload_id.0).await;
    let mut parts = vec![];
    for n in 1..=up.part_count {
        let len = if n < up.part_count {
            up.part_size
        } else {
            c.size_bytes - up.part_size * u64::from(up.part_count - 1)
        };
        parts.push(csl_storage::PartEtag {
            part_number: n,
            etag: app.store.put_part(&pid, n, len),
        });
    }
    // The in-flight complete has assembled the object at the provider, not yet committed.
    app.state
        .store
        .complete_multipart(&key, &pid, &parts)
        .await
        .unwrap();
    backdate(&app, up.upload_id.0, 4).await;
    let r = reap(&app).await;
    assert_eq!(
        (r.reaped, r.provider_abort_failed, r.assembled_at_provider),
        (0, 0, 1)
    );
    assert_eq!(
        state_of(&app, up.upload_id.0).await,
        ("created".into(), "uploading".into())
    );
    assert_eq!(audit_rows(&app).await, 0);
    assert!(app.store.object_size(&key).is_some(), "object untouched");
}

/// An object at the key that does not match the upload (stale, other size) must not pin it;
/// a matching one does until the hard bound (reap age + 7 days), then it is reaped and the
/// object is kept.
#[tokio::test]
async fn a_stale_object_does_not_pin_an_upload_forever() {
    let app = TestApp::spawn().await;
    let s = app.login(P1).await;
    let stale = register_clip(&app, &s, &sample_clip(1, 6 * MIB)).await;
    let fresh = register_clip(&app, &s, &sample_clip(2, 6 * MIB)).await;
    let su = create(&app, &s, &stale).await;
    let fu = create(&app, &s, &fresh).await;
    let skey = upload_key(&app, su.upload_id.0).await;
    let fkey = upload_key(&app, fu.upload_id.0).await;
    // An older attempt left an object of another size; the other upload's object matches.
    app.store.put_object(&skey, 3 * MIB);
    app.store.put_object(&fkey, 6 * MIB);
    for u in [&su, &fu] {
        let pid = provider_id(&app, u.upload_id.0).await;
        app.store.expire_upload(&pid);
        backdate(&app, u.upload_id.0, 4).await;
    }
    let r = reap(&app).await;
    assert_eq!((r.reaped, r.assembled_at_provider), (1, 1));
    assert_eq!(state_of(&app, su.upload_id.0).await.0, "aborted");
    assert_eq!(state_of(&app, fu.upload_id.0).await.0, "created");
    // Past reap age + 7 days the matching object no longer pins it; the object stays.
    backdate(&app, fu.upload_id.0, 8).await;
    sqlx::query("UPDATE uploads SET reap_next_at = 0") // the skip's 10 min lease is over
        .execute(&app.db)
        .await
        .unwrap();
    let r = reap(&app).await;
    assert_eq!((r.reaped, r.assembled_object_kept), (1, 1));
    assert_eq!(state_of(&app, fu.upload_id.0).await.0, "aborted");
    assert!(app.store.object_size(&fkey).is_some(), "object kept");
    let kept: bool = sqlx::query_scalar(
        "SELECT (details->>'assembled_object_kept')::bool FROM audit_log
          WHERE action = 'upload.reaped' AND target_id = $1",
    )
    .bind(fu.upload_id.0.to_string())
    .fetch_one(&app.db)
    .await
    .unwrap();
    assert!(kept);
}

/// T2.85: a same-size object older than the upload (an earlier attempt) must not pin it;
/// a fresh one, or one with no `Last-Modified`, still does.
#[tokio::test]
async fn a_same_size_object_older_than_the_upload_does_not_pin_it() {
    use std::time::{Duration, SystemTime};
    let app = TestApp::spawn().await;
    let s = app.login(P1).await;
    let mut ups = vec![];
    for i in 1..=3u8 {
        let c = register_clip(&app, &s, &sample_clip(i, 6 * MIB)).await;
        let u = create(&app, &s, &c).await;
        let key = upload_key(&app, u.upload_id.0).await;
        app.store.put_object(&key, 6 * MIB);
        let pid = provider_id(&app, u.upload_id.0).await;
        app.store.expire_upload(&pid);
        backdate(&app, u.upload_id.0, 4).await; // created ~4 days ago
        ups.push((u, key));
    }
    let old = SystemTime::now() - Duration::from_secs(10 * 86_400);
    app.store.set_last_modified(&ups[0].1, Some(old)); // stale
    // ups[1]: fresh (put just now); ups[2]: provider sent no Last-Modified.
    app.store.set_last_modified(&ups[2].1, None);
    let r = reap(&app).await;
    assert_eq!((r.reaped, r.assembled_at_provider), (1, 2));
    assert_eq!(state_of(&app, ups[0].0.upload_id.0).await.0, "aborted");
    assert_eq!(state_of(&app, ups[1].0.upload_id.0).await.0, "created");
    assert_eq!(state_of(&app, ups[2].0.upload_id.0).await.0, "created");
}

/// T77-03: permanently failing old uploads must not starve newer ones, and back off.
#[tokio::test]
async fn failing_old_uploads_back_off_and_do_not_starve_newer_ones() {
    let app = TestApp::spawn().await;
    let s = app.login(P1).await;
    let mut bad = vec![];
    for i in 0..3u8 {
        let c = register_clip(&app, &s, &sample_clip(i, 6 * MIB)).await;
        let up = create(&app, &s, &c).await;
        backdate(&app, up.upload_id.0, 10).await;
        let pid = provider_id(&app, up.upload_id.0).await;
        app.store.fail_abort_ids.lock().unwrap().insert(pid);
        bad.push(up.upload_id.0);
    }
    let c = register_clip(&app, &s, &sample_clip(9, 6 * MIB)).await;
    let good = create(&app, &s, &c).await;
    backdate(&app, good.upload_id.0, 4).await; // newer than the failing ones
    // Batch of 3 = exactly the number of failing rows: the old code spent the batch on them.
    let r = csl_api::uploads::reap_stale_uploads(&app.state, AGE, 3)
        .await
        .unwrap();
    assert_eq!((r.reaped, r.provider_abort_failed), (1, 3));
    assert_eq!(state_of(&app, good.upload_id.0).await.0, "aborted");
    for b in &bad {
        assert_eq!(state_of(&app, *b).await.0, "created");
        let (attempts, next): (i32, i64) =
            sqlx::query_as("SELECT reap_attempts, reap_next_at FROM uploads WHERE id = $1")
                .bind(*b)
                .fetch_one(&app.db)
                .await
                .unwrap();
        assert_eq!(attempts, 1);
        assert!(next > now_ms_test() + 10 * 60_000, "backed off: {next}");
    }
    // The next run does not retry them (no provider call), until the backoff is over.
    let n = app.store.calls().len();
    assert_eq!(reap(&app).await, csl_api::uploads::ReapReport::default());
    assert_eq!(app.store.calls().len(), n);
    sqlx::query("UPDATE uploads SET reap_next_at = 0")
        .execute(&app.db)
        .await
        .unwrap();
    app.store.fail_abort_ids.lock().unwrap().clear();
    assert_eq!(reap(&app).await.reaped, 3);
}

/// T77-03: a run stops after its failure cap and respects its time budget.
#[tokio::test]
async fn a_run_is_bounded_by_failures_and_by_time() {
    let app = TestApp::spawn().await;
    let s = app.login(P1).await;
    for i in 0..12u8 {
        let c = register_clip(&app, &s, &sample_clip(i, 6 * MIB)).await;
        let up = create(&app, &s, &c).await;
        backdate(&app, up.upload_id.0, 4).await;
        let pid = provider_id(&app, up.upload_id.0).await;
        app.store.fail_abort_ids.lock().unwrap().insert(pid);
    }
    let r = reap(&app).await;
    assert_eq!((r.reaped, r.provider_abort_failed), (0, 10), "failure cap");
    let r = csl_api::uploads::reap_stale_uploads_within(&app.state, AGE, 100, Duration::ZERO)
        .await
        .unwrap();
    assert_eq!(r, csl_api::uploads::ReapReport::default(), "zero budget");
}

fn now_ms_test() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64
}

#[test]
fn config_defaults_to_the_bucket_lifecycle_age() {
    let c = csl_api::config::Config::with_defaults("postgres://x", "https://a.example", [7u8; 32]);
    assert_eq!(c.upload_reap_after, AGE);
}

/// Against a real S3 API (moto): the multipart session is gone after the reap and a session
/// that no longer exists is still a success. Skips without `CSL_S3_TEST_ENDPOINT`.
#[tokio::test]
async fn reaper_aborts_a_real_multipart_session() {
    let Ok(endpoint) = std::env::var("CSL_S3_TEST_ENDPOINT") else {
        assert!(
            std::env::var_os("CSL_REQUIRE_S3").is_none(),
            "CSL_REQUIRE_S3 is set but CSL_S3_TEST_ENDPOINT is not"
        );
        eprintln!("SKIP: CSL_S3_TEST_ENDPOINT not set");
        return;
    };
    let bucket = format!("csl-f77-{}", Uuid::new_v4().simple());
    let http = reqwest::Client::new();
    let r = http
        .put(format!("{endpoint}/{bucket}"))
        .header("content-length", "0")
        .send()
        .await
        .unwrap();
    assert!(r.status().is_success());
    let store = csl_api::store::build_r2_store(&R2Config {
        account_id: None,
        access_key_id: "testing".into(),
        secret_access_key: "testing".into(),
        bucket: bucket.clone(),
        endpoint: endpoint.clone(),
        region: "us-east-1".into(),
        path_style: true,
    })
    .unwrap();
    let app = TestApp::spawn_full(|c| c.default_part_size = 5 * MIB, Some(store), None).await;
    let s = app.login(P1).await;
    let c = register_clip(&app, &s, &sample_clip(1, 6 * MIB)).await;
    let up = create(&app, &s, &c).await;
    let list = || async {
        http.get(format!("{endpoint}/{bucket}?uploads"))
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap()
    };
    let before = list().await;
    assert!(
        before.contains(&provider_id(&app, up.upload_id.0).await),
        "session should be listed before the reap: {before}"
    );
    backdate(&app, up.upload_id.0, 4).await;
    assert_eq!(reap(&app).await.reaped, 1);
    assert!(
        !list().await.contains("<UploadId>"),
        "multipart session must be aborted"
    );
    assert_eq!(
        state_of(&app, up.upload_id.0).await,
        ("aborted".into(), "not_uploaded".into())
    );
    // A session that no longer exists on the provider side is also a success.
    let c2 = register_clip(&app, &s, &sample_clip(2, 6 * MIB)).await;
    let up2 = create(&app, &s, &c2).await;
    let key = upload_key(&app, up2.upload_id.0).await;
    app.state
        .store
        .abort_multipart(&key, &provider_id(&app, up2.upload_id.0).await)
        .await
        .unwrap();
    backdate(&app, up2.upload_id.0, 4).await;
    let r = reap(&app).await;
    assert_eq!((r.reaped, r.provider_abort_failed), (1, 0));
}

/// Realtime: a plain GET without upgrade headers is a 400 from the WebSocket extractor, before
/// authentication (documents the decided behaviour).
#[tokio::test]
async fn realtime_without_upgrade_headers_is_400_even_without_a_token() {
    let app = TestApp::spawn().await;
    let s = app.login(P1).await;
    let r = app
        .client
        .get(app.url("/v1/realtime"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 400);
    let r = app.get(&s, "/v1/realtime").await;
    assert_eq!(r.status(), 400);
}

/// T77-02 on a real S3 API: the object was assembled by `complete_multipart` while the row is
/// still active. `abort_multipart` answers NoSuchUpload; the reaper must HEAD, find the
/// object and leave the row. Skips without `CSL_S3_TEST_ENDPOINT`.
#[tokio::test]
async fn reaper_skips_an_upload_assembled_on_a_real_s3_api() {
    let Ok(endpoint) = std::env::var("CSL_S3_TEST_ENDPOINT") else {
        assert!(
            std::env::var_os("CSL_REQUIRE_S3").is_none(),
            "CSL_REQUIRE_S3 is set but CSL_S3_TEST_ENDPOINT is not"
        );
        eprintln!("SKIP: CSL_S3_TEST_ENDPOINT not set");
        return;
    };
    let bucket = format!("csl-t280-{}", Uuid::new_v4().simple());
    let http = reqwest::Client::new();
    let r = http
        .put(format!("{endpoint}/{bucket}"))
        .header("content-length", "0")
        .send()
        .await
        .unwrap();
    assert!(r.status().is_success());
    let store = csl_api::store::build_r2_store(&R2Config {
        account_id: None,
        access_key_id: "testing".into(),
        secret_access_key: "testing".into(),
        bucket: bucket.clone(),
        endpoint: endpoint.clone(),
        region: "us-east-1".into(),
        path_style: true,
    })
    .unwrap();
    let app = TestApp::spawn_full(|c| c.default_part_size = 5 * MIB, Some(store), None).await;
    let s = app.login(P1).await;
    let c = register_clip(&app, &s, &sample_clip(1, 6 * MIB)).await;
    let up = create(&app, &s, &c).await;
    let key = upload_key(&app, up.upload_id.0).await;
    let pid = provider_id(&app, up.upload_id.0).await;
    let mut parts = vec![];
    for n in 1..=up.part_count {
        let len = if n < up.part_count {
            up.part_size
        } else {
            c.size_bytes - up.part_size * u64::from(up.part_count - 1)
        };
        let url = app
            .state
            .store
            .presign_upload_part(&key, &pid, n, len, Duration::from_secs(300))
            .unwrap();
        let r = http
            .put(url)
            .body(vec![7u8; usize::try_from(len).unwrap()])
            .send()
            .await
            .unwrap();
        assert!(r.status().is_success(), "{}", r.status());
        parts.push(csl_storage::PartEtag {
            part_number: n,
            etag: r.headers()["etag"].to_str().unwrap().to_owned(),
        });
    }
    // Assembled at the provider; the API row is still `created`.
    app.state
        .store
        .complete_multipart(&key, &pid, &parts)
        .await
        .unwrap();
    backdate(&app, up.upload_id.0, 4).await;
    let r = reap(&app).await;
    assert_eq!(
        (r.reaped, r.provider_abort_failed, r.assembled_at_provider),
        (0, 0, 1)
    );
    assert_eq!(
        state_of(&app, up.upload_id.0).await,
        ("created".into(), "uploading".into())
    );
    assert!(
        app.state.store.head(&key).await.unwrap().is_some(),
        "the assembled object stays"
    );
}
