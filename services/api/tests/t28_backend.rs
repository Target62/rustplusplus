//! T2.8 (F-25): MP4 content check at upload completion, global in-flight upload cap, HSTS
//! behind a TLS-terminating proxy, and the scheduled SEC-009 maintenance jobs.
mod common;

use common::*;
use csl_api::maintenance::MaintenanceConfig;
use csl_contracts::api::{
    CompleteUploadRequest, CompletedPart, CreateUploadRequest, CreateUploadResponse,
};
use csl_contracts::clip::{ClipMetadata, UploadStatus};
use std::time::Duration;

const MIB: u64 = 1024 * 1024;
const P1: u64 = 76561198000000001;
const P2: u64 = 76561198000000002;
const P3: u64 = 76561198000000003;

async fn create(app: &TestApp, s: &Session, c: &ClipMetadata) -> reqwest::Response {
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

/// PUT every part (part 1 starting with `head`) and complete; returns the response.
async fn put_and_complete(
    app: &TestApp,
    s: &Session,
    c: &ClipMetadata,
    up: &CreateUploadResponse,
    head: &[u8],
) -> reqwest::Response {
    let provider = provider_id(app, up.upload_id.0).await;
    let mut parts = vec![];
    for n in 1..=up.part_count {
        let len = if n < up.part_count {
            up.part_size
        } else {
            c.size_bytes - up.part_size * u64::from(up.part_count - 1)
        };
        parts.push(CompletedPart {
            part_number: n,
            etag: app.store.put_part_bytes(&provider, n, len, head),
        });
    }
    app.post_json(
        s,
        &format!("/v1/uploads/{}/complete", up.upload_id),
        &CompleteUploadRequest { parts },
    )
    .await
}

fn object_key(s: &Session, c: &ClipMetadata) -> String {
    format!("clips/{}/{}.mp4", s.user_id, c.id)
}

#[tokio::test]
async fn complete_rejects_non_mp4_content_and_discards_the_object() {
    let app = TestApp::spawn().await;
    let s = app.login(P1).await;

    let cases: [(&str, &[u8]); 4] = [
        (
            "html",
            b"<!doctype html><html><script>alert(1)</script></html>",
        ),
        (
            "zip",
            b"PK\x03\x04\x14\x00\x00\x00\x08\x00\x00\x00\x00\x00\x00\x00\x00\x00",
        ),
        (
            "quicktime",
            b"\x00\x00\x00\x14ftypqt  \x00\x00\x02\x00qt  \x00\x00\x00\x08wide",
        ),
        ("zeros", &[0u8; 64]),
    ];
    for (i, (name, head)) in cases.iter().enumerate() {
        let c = sample_clip(10 + u8::try_from(i).unwrap(), 12 * MIB);
        register_clip(&app, &s, &c).await;
        let r = create(&app, &s, &c).await;
        assert_eq!(r.status(), 200);
        let up: CreateUploadResponse = r.json().await.unwrap();
        let r = put_and_complete(&app, &s, &c, &up, head).await;
        assert_eq!(r.status(), 400, "{name}");
        let body: serde_json::Value = r.json().await.unwrap();
        assert_eq!(body["code"], "validation_failed", "{name}");
        assert_eq!(body["reason"], "not_mp4", "{name}: {body}");
        let key = object_key(&s, &c);
        assert!(
            app.store.object_size(&key).is_none(),
            "{name}: object deleted"
        );
        // Only the first KiB was read, never the whole object.
        assert!(
            app.store.calls().contains(&format!(
                "read_prefix:{key}:{}",
                csl_api::integrity::SNIFF_BYTES
            )),
            "{name}"
        );
        let state: String = sqlx::query_scalar("SELECT state FROM uploads WHERE id = $1")
            .bind(up.upload_id.0)
            .fetch_one(&app.db)
            .await
            .unwrap();
        assert_eq!(state, "aborted", "{name}");
        let got: ClipMetadata = app
            .get(&s, &format!("/v1/clips/{}", c.id))
            .await
            .json()
            .await
            .unwrap();
        assert_eq!(got.upload, UploadStatus::NotUploaded, "{name}");
    }

    // A real MP4 head (as the recorder's muxer writes it) completes; a retry stays idempotent.
    let c = sample_clip(20, 12 * MIB);
    register_clip(&app, &s, &c).await;
    let up: CreateUploadResponse = create(&app, &s, &c).await.json().await.unwrap();
    let head = mem_store::SYNTHETIC_MP4_HEAD;
    let r = put_and_complete(&app, &s, &c, &up, head).await;
    assert_eq!(r.status(), 200, "{}", r.text().await.unwrap());
    let r = app
        .post_json(
            &s,
            &format!("/v1/uploads/{}/complete", up.upload_id),
            &CompleteUploadRequest { parts: vec![] },
        )
        .await;
    assert_eq!(r.status(), 200);
}

#[tokio::test]
async fn global_in_flight_cap_limits_new_uploads() {
    let app = TestApp::spawn_with(|c| {
        c.max_clip_bytes = 20 * MIB;
        c.upload_inflight_max_bytes = 30 * MIB;
    })
    .await;
    let (a, b, c3) = (
        app.login(P1).await,
        app.login(P2).await,
        app.login(P3).await,
    );
    let ca = sample_clip(1, 20 * MIB);
    let cb = sample_clip(2, 15 * MIB);
    let cc = sample_clip(3, 10 * MIB);
    for (s, c) in [(&a, &ca), (&b, &cb), (&c3, &cc)] {
        register_clip(&app, s, c).await;
    }

    let r = create(&app, &a, &ca).await;
    assert_eq!(r.status(), 200);
    let up_a: CreateUploadResponse = r.json().await.unwrap();

    // 20 MiB in flight + 15 MiB > 30 MiB: refused with Retry-After, nothing created.
    let r = create(&app, &b, &cb).await;
    assert_eq!(r.status(), 429);
    assert_eq!(
        r.headers().get("retry-after").and_then(|v| v.to_str().ok()),
        Some("60")
    );
    let body: serde_json::Value = r.json().await.unwrap();
    assert_eq!(
        (body["code"].as_str(), body["reason"].as_str()),
        (Some("rate_limited"), Some("upload_capacity"))
    );
    let creates = app
        .store
        .calls()
        .iter()
        .filter(|c| c.starts_with("create:"))
        .count();
    assert_eq!(creates, 1, "a refused upload costs no storage operation");

    // Exactly at the cap is fine (20 + 10 = 30).
    assert_eq!(create(&app, &c3, &cc).await.status(), 200);
    // Resuming an upload that is already counted is never refused.
    assert_eq!(create(&app, &a, &ca).await.status(), 200);

    // Completing A frees its bytes.
    let r = put_and_complete(&app, &a, &ca, &up_a, mem_store::SYNTHETIC_MP4_HEAD).await;
    assert_eq!(r.status(), 200, "{}", r.text().await.unwrap());
    assert_eq!(create(&app, &b, &cb).await.status(), 200);
}

#[tokio::test]
async fn stale_and_aborted_uploads_do_not_hold_capacity() {
    let app = TestApp::spawn_with(|c| {
        c.max_clip_bytes = 20 * MIB;
        c.upload_inflight_max_bytes = 20 * MIB;
        c.upload_inflight_stale = Duration::from_secs(3600);
    })
    .await;
    let (a, b) = (app.login(P1).await, app.login(P2).await);
    let (ca, cb) = (sample_clip(1, 20 * MIB), sample_clip(2, 20 * MIB));
    register_clip(&app, &a, &ca).await;
    register_clip(&app, &b, &cb).await;
    let up_a: CreateUploadResponse = create(&app, &a, &ca).await.json().await.unwrap();
    assert_eq!(create(&app, &b, &cb).await.status(), 429);

    // Abandoned for longer than CSL_UPLOAD_INFLIGHT_STALE_S: no longer counted.
    sqlx::query("UPDATE uploads SET created_at = created_at - 2 * 3600 * 1000 WHERE id = $1")
        .bind(up_a.upload_id.0)
        .execute(&app.db)
        .await
        .unwrap();
    let r = create(&app, &b, &cb).await;
    assert_eq!(r.status(), 200);
    let up_b: CreateUploadResponse = r.json().await.unwrap();

    // An aborted upload releases its bytes immediately.
    let (c2, cc) = (app.login(P3).await, sample_clip(3, 20 * MIB));
    register_clip(&app, &c2, &cc).await;
    assert_eq!(create(&app, &c2, &cc).await.status(), 429);
    let r = app
        .delete(&b, &format!("/v1/uploads/{}", up_b.upload_id))
        .await;
    assert_eq!(r.status(), 204);
    assert_eq!(create(&app, &c2, &cc).await.status(), 200);
}

#[tokio::test]
async fn hsts_only_when_tls_is_terminated_upstream() {
    const STS: &str = "strict-transport-security";
    let plain = TestApp::spawn().await;
    let r = plain.client.get(plain.url("/health")).send().await.unwrap();
    assert!(r.headers().get(STS).is_none());

    let behind_tls = TestApp::spawn_with(|c| c.tls_terminated_upstream = true).await;
    for path in ["/health", "/v1/time", "/v1/no-such-route"] {
        let r = behind_tls
            .client
            .get(behind_tls.url(path))
            .send()
            .await
            .unwrap();
        assert_eq!(
            r.headers().get(STS).and_then(|v| v.to_str().ok()),
            Some("max-age=31536000; includeSubDomains"),
            "{path}"
        );
    }
}

async fn wait_until<F, Fut>(what: &str, mut cond: F)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    for _ in 0..100 {
        if cond().await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("timed out waiting for {what}");
}

async fn queue_deletion(app: &TestApp, key: &str) {
    app.store.put_object(key, 1024);
    sqlx::query(
        "INSERT INTO pending_object_deletions (object_key, reason, created_at)
         VALUES ($1, 'test', 0)",
    )
    .bind(key)
    .execute(&app.db)
    .await
    .unwrap();
}

async fn queued(app: &TestApp) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM pending_object_deletions")
        .fetch_one(&app.db)
        .await
        .unwrap()
}

#[tokio::test]
async fn maintenance_schedules_pending_deletions_and_retention() {
    let fast = Some(Duration::from_millis(100));
    let app = TestApp::spawn_with(|c| {
        c.maintenance = MaintenanceConfig {
            prune_every: fast,
            deletions_every: fast,
            deletions_batch: 2,
            retention_every: fast,
            retention_batch: 10,
            ..MaintenanceConfig::default()
        };
    })
    .await;
    let keys: Vec<String> = (0..5)
        .map(|i| format!("clips/00000000-0000-7000-8000-00000000000{i}/x.mp4"))
        .collect();
    for k in &keys {
        queue_deletion(&app, k).await;
    }
    // An audit row older than the default 365-day retention, and a recent one.
    let day = 24 * 3600 * 1000_i64;
    for at in [0_i64, csl_api::state::now_ms() - day] {
        sqlx::query("INSERT INTO audit_log (at, action) VALUES ($1, 'test.retention')")
            .bind(at)
            .execute(&app.db)
            .await
            .unwrap();
    }

    let task = csl_api::maintenance::spawn(app.state.clone());
    // Batches of 2: five keys need three runs, so this also proves the job repeats.
    wait_until("queued deletions to drain", || async {
        queued(&app).await == 0
    })
    .await;
    for k in &keys {
        assert!(app.store.object_size(k).is_none(), "{k} deleted");
    }
    wait_until("retention to remove the old audit row", || async {
        let left: Vec<i64> =
            sqlx::query_scalar("SELECT at FROM audit_log WHERE action = 'test.retention'")
                .fetch_all(&app.db)
                .await
                .unwrap();
        left.len() == 1 && left[0] > 0
    })
    .await;
    task.abort();
}

#[tokio::test]
async fn disabled_maintenance_jobs_do_not_run() {
    let app = TestApp::spawn_with(|c| {
        c.maintenance = MaintenanceConfig {
            prune_every: Some(Duration::from_millis(50)),
            deletions_every: None,
            deletions_batch: 100,
            retention_every: None,
            retention_batch: 100,
            ..MaintenanceConfig::default()
        };
    })
    .await;
    queue_deletion(&app, "clips/00000000-0000-7000-8000-000000000001/x.mp4").await;
    let task = csl_api::maintenance::spawn(app.state.clone());
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(queued(&app).await, 1, "deletions job is disabled");
    task.abort();
    // The job itself works when run directly.
    assert_eq!(
        csl_api::maintenance::run_pending_deletions(&app.state)
            .await
            .unwrap(),
        1
    );
    assert_eq!(queued(&app).await, 0);
}
