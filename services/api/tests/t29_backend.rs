//! T2.9: F-27 asynchronous sha256 verification + quarantine (QA-E2E-01), F-31 prompt session
//! revocation on open WebSockets.
mod common;

use common::*;
use csl_api::verifier::{VerifierConfig, VerifyReport};
use csl_contracts::api::{
    AdminClipItem, Collection, CollectionDetail, CreateUploadRequest, Page, Role,
    Sha256Verification, TokenPair,
};
use csl_contracts::clip::{ClipMetadata, UploadStatus};
use csl_contracts::realtime::{GoodbyeReason, ServerMessage};
use futures_util::StreamExt;
use std::time::{Duration, Instant};
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

const MIB: u64 = 1024 * 1024;
const P1: u64 = 76561198000000001;
const P2: u64 = 76561198000000002;
const ADMIN: u64 = 76561198000000099;

type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn ws(app: &TestApp, token: &str) -> Ws {
    let mut req = format!("{}/v1/realtime", app.ws_base)
        .into_client_request()
        .unwrap();
    req.headers_mut().insert(
        "Sec-WebSocket-Protocol",
        format!("csl.v1, bearer.{token}").parse().unwrap(),
    );
    let (mut ws, _) = connect_async(req).await.unwrap();
    assert!(matches!(
        next_msg(&mut ws, Duration::from_secs(5)).await,
        Some(ServerMessage::Hello { .. })
    ));
    ws
}

/// Next server message within `within`; `None` on timeout or close.
async fn next_msg(ws: &mut Ws, within: Duration) -> Option<ServerMessage> {
    let deadline = tokio::time::Instant::now() + within;
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(left, ws.next()).await {
            Ok(Some(Ok(Message::Text(t)))) => return Some(serde_json::from_str(&t).unwrap()),
            Ok(Some(Ok(Message::Ping(_) | Message::Pong(_)))) => continue,
            _ => return None,
        }
    }
}

fn honest_clip(size: u64) -> ClipMetadata {
    let mut c = sample_clip(0, size);
    c.sha256 = Some(mem_store::synthetic_sha256(size));
    c
}

async fn admin_item(app: &TestApp, admin: &Session, c: &ClipMetadata) -> AdminClipItem {
    let r = app.get(admin, &format!("/v1/admin/clips/{}", c.id)).await;
    assert_eq!(r.status(), 200);
    r.json().await.unwrap()
}

async fn run(app: &TestApp) -> VerifyReport {
    csl_api::verifier::run_once(&app.state).await.unwrap()
}

#[tokio::test]
async fn verifier_verifies_honest_uploads_and_quarantines_mismatches() {
    let app = TestApp::spawn().await;
    let p1 = app.login(P1).await;
    let admin = app.login_as(ADMIN, &[Role::Admin]).await;

    // An honest clip and one whose declared sha256 is not what was uploaded.
    let good = honest_clip(6 * MIB);
    register_clip(&app, &p1, &good).await;
    upload_clip(&app, &p1, &good).await;
    let liar = sample_clip(0xab, 6 * MIB);
    register_clip(&app, &p1, &liar).await;
    upload_clip(&app, &p1, &liar).await;
    let liar_key = format!("clips/{}/{}.mp4", p1.user_id, liar.id);

    // Until verified the hash is client-declared, and the clip is a normal queue item.
    let item = admin_item(&app, &admin, &liar).await;
    assert_eq!(item.sha256_verification, Sha256Verification::Pending);
    assert_eq!(item.quarantined_at, None);
    let coll: Collection = app
        .post_json(
            &admin,
            "/v1/admin/collections",
            &serde_json::json!({ "name": "Best of" }),
        )
        .await
        .json()
        .await
        .unwrap();
    for c in [&good, &liar] {
        let r = app
            .post_json(
                &admin,
                &format!("/v1/admin/collections/{}/items", coll.id),
                &serde_json::json!({ "clip_id": c.id }),
            )
            .await;
        assert_eq!(r.status(), 201);
    }

    let mut owner_ws = ws(&app, &p1.bearer()).await;
    let rep = run(&app).await;
    assert_eq!(
        rep,
        VerifyReport {
            claimed: 2,
            verified: 1,
            mismatched: 1,
            retried: 0,
            failed: 0
        }
    );
    // Streamed through the store's hash path, once per object.
    let calls = app.store.calls();
    assert_eq!(calls.iter().filter(|c| c.starts_with("hash:")).count(), 2);

    // The owner is told at once.
    assert_eq!(
        next_msg(&mut owner_ws, Duration::from_secs(2)).await,
        Some(ServerMessage::ClipQuarantined {
            clip_id: liar.id,
            reason: "sha256_mismatch".into()
        })
    );

    let ok = admin_item(&app, &admin, &good).await;
    assert_eq!(ok.sha256_verification, Sha256Verification::Verified);
    assert!(matches!(ok.clip.upload, UploadStatus::Uploaded { .. }));

    let bad = admin_item(&app, &admin, &liar).await;
    assert_eq!(bad.sha256_verification, Sha256Verification::Mismatch);
    assert!(bad.quarantined_at.is_some());
    assert_eq!(bad.clip.upload, UploadStatus::NotUploaded);
    // Object deleted (and nothing left queued for retry).
    assert!(app.store.object_size(&liar_key).is_none());
    assert!(app.store.calls().contains(&format!("delete:{liar_key}")));
    let queued: i64 = sqlx::query_scalar("SELECT count(*) FROM pending_object_deletions")
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert_eq!(queued, 0);

    // Hidden from the queue, the collection and downloads.
    let page: Page<AdminClipItem> = app
        .get(&admin, "/v1/admin/highlights")
        .await
        .json()
        .await
        .unwrap();
    let ids: Vec<_> = page.items.iter().map(|i| i.clip.id).collect();
    assert!(ids.contains(&good.id) && !ids.contains(&liar.id), "{ids:?}");
    let detail: CollectionDetail = app
        .get(&admin, &format!("/v1/admin/collections/{}", coll.id))
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(detail.collection.item_count, 1);
    assert_eq!(detail.items.len(), 1);
    assert_eq!(detail.items[0].clip.id, good.id);
    let r = app
        .get(&admin, &format!("/v1/admin/clips/{}/download", liar.id))
        .await;
    assert_eq!(r.status(), 409);
    let body: serde_json::Value = r.json().await.unwrap();
    assert_eq!(body["reason"], "quarantined");
    let r = app
        .post_json(
            &admin,
            &format!("/v1/admin/collections/{}/items", coll.id),
            &serde_json::json!({ "clip_id": liar.id }),
        )
        .await;
    assert_eq!(r.status(), 404, "quarantined clips cannot be curated");
    assert_eq!(
        app.get(&admin, &format!("/v1/admin/clips/{}/download", good.id))
            .await
            .status(),
        200
    );

    // Audit trail with both hashes.
    let (target, details): (String, serde_json::Value) =
        sqlx::query_as("SELECT target_id, details FROM audit_log WHERE action = 'clip.quarantine'")
            .fetch_one(&app.db)
            .await
            .unwrap();
    assert_eq!(target, liar.id.to_string());
    assert_eq!(details["declared_sha256"], liar.sha256.clone().unwrap());
    assert_eq!(
        details["actual_sha256"],
        mem_store::synthetic_sha256(6 * MIB)
    );
    assert_eq!(details["reason"], "sha256_mismatch");
    assert_eq!(details["owner"], p1.user_id.to_string());
    assert_eq!(details["collections_removed"], serde_json::json!([coll.id]));

    // The owner cannot upload the quarantined clip again.
    let r = app
        .post_json(
            &p1,
            &format!("/v1/clips/{}/upload", liar.id),
            &CreateUploadRequest {
                size_bytes: liar.size_bytes,
                sha256: liar.sha256.clone().unwrap(),
                content_type: "video/mp4".into(),
            },
        )
        .await;
    assert_eq!(r.status(), 409);
    let body: serde_json::Value = r.json().await.unwrap();
    assert_eq!(body["reason"], "quarantined");

    // Dedupe trusts pending/verified hashes, not the disproven one.
    let mut again = sample_clip(0xab, 6 * MIB);
    again.sha256 = liar.sha256.clone();
    let r = app
        .post_json(
            &p1,
            "/v1/clips",
            &csl_contracts::api::RegisterClipRequest::from_clip(
                &again,
                again.sha256.clone().unwrap(),
            ),
        )
        .await;
    assert_eq!(r.status(), 201, "{}", r.text().await.unwrap());
    let mut dup = honest_clip(6 * MIB);
    dup.sha256 = good.sha256.clone();
    let r = app
        .post_json(
            &p1,
            "/v1/clips",
            &csl_contracts::api::RegisterClipRequest::from_clip(&dup, dup.sha256.clone().unwrap()),
        )
        .await;
    assert_eq!(r.status(), 409);
    let body: serde_json::Value = r.json().await.unwrap();
    assert_eq!(body["code"], "duplicate_clip");
    assert_eq!(body["existing_clip_id"], good.id.to_string());
    // A pending (not yet uploaded) hash is still trusted for dedupe.
    let fresh = sample_clip(0x11, 6 * MIB);
    register_clip(&app, &p1, &fresh).await;
    let mut dup = sample_clip(0x11, 6 * MIB);
    dup.id = csl_contracts::ids::ClipId::new();
    let r = app
        .post_json(
            &p1,
            "/v1/clips",
            &csl_contracts::api::RegisterClipRequest::from_clip(&dup, dup.sha256.clone().unwrap()),
        )
        .await;
    assert_eq!(r.status(), 409);

    // Idempotent: nothing left to do, nothing re-sent.
    assert_eq!(run(&app).await, VerifyReport::default());
    assert_eq!(
        next_msg(&mut owner_ws, Duration::from_millis(300)).await,
        None
    );
}

#[tokio::test]
async fn verifier_retries_gives_up_and_respects_its_budget() {
    let app = TestApp::spawn_with(|c| {
        c.maintenance.sha256 = VerifierConfig {
            every: None,
            batch: 10,
            max_bytes: 13 * MIB,
            concurrency: 2,
            max_attempts: 2,
        };
    })
    .await;
    let p1 = app.login(P1).await;
    let admin = app.login_as(ADMIN, &[Role::Admin]).await;

    // Byte budget: three 6 MiB clips with a 13 MiB budget -> 2 per run (the first is always
    // taken, the next while the running sum fits).
    let clips: Vec<ClipMetadata> = (0..3)
        .map(|i| {
            let mut c = honest_clip(6 * MIB);
            c.created_at += i;
            c.title = format!("clip {i}");
            c
        })
        .collect();
    // Distinct honest hashes need distinct content: give each its own declared size.
    let clips: Vec<ClipMetadata> = clips
        .into_iter()
        .enumerate()
        .map(|(i, mut c)| {
            c.size_bytes = 6 * MIB + i as u64;
            c.sha256 = Some(mem_store::synthetic_sha256(c.size_bytes));
            c
        })
        .collect();
    for c in &clips {
        register_clip(&app, &p1, c).await;
        upload_clip(&app, &p1, c).await;
    }
    let r = run(&app).await;
    assert_eq!((r.claimed, r.verified), (2, 2), "{r:?}");
    let r = run(&app).await;
    assert_eq!((r.claimed, r.verified), (1, 1), "{r:?}");

    // A clip larger than the whole budget still progresses (alone).
    let big = honest_clip(20 * MIB);
    register_clip(&app, &p1, &big).await;
    upload_clip(&app, &p1, &big).await;
    assert_eq!(run(&app).await.verified, 1);

    // Storage errors: retried with backoff, then `error` after max_attempts claims.
    let flaky = honest_clip(5 * MIB);
    register_clip(&app, &p1, &flaky).await;
    upload_clip(&app, &p1, &flaky).await;
    app.store
        .fail_hash
        .store(true, std::sync::atomic::Ordering::Relaxed);
    let r = run(&app).await;
    assert_eq!((r.claimed, r.retried), (1, 1), "{r:?}");
    let (next, err): (i64, Option<String>) =
        sqlx::query_as("SELECT sha256_next_attempt_at, sha256_last_error FROM clips WHERE id = $1")
            .bind(flaky.id.0)
            .fetch_one(&app.db)
            .await
            .unwrap();
    assert!(next >= now_ms() + 50_000, "backoff of about a minute");
    assert!(err.unwrap().contains("injected"));
    assert_eq!(run(&app).await.claimed, 0, "not before the backoff");
    sqlx::query("UPDATE clips SET sha256_next_attempt_at = 0 WHERE id = $1")
        .bind(flaky.id.0)
        .execute(&app.db)
        .await
        .unwrap();
    let r = run(&app).await;
    assert_eq!((r.claimed, r.failed), (1, 1), "{r:?}");
    assert_eq!(
        admin_item(&app, &admin, &flaky).await.sha256_verification,
        Sha256Verification::Error
    );
    // An `error` clip is not quarantined: still downloadable, still in the queue.
    assert!(matches!(
        admin_item(&app, &admin, &flaky).await.clip.upload,
        UploadStatus::Uploaded { .. }
    ));
    app.store
        .fail_hash
        .store(false, std::sync::atomic::Ordering::Relaxed);

    // A missing object is an error at once.
    let gone = honest_clip(5 * MIB + 3);
    register_clip(&app, &p1, &gone).await;
    upload_clip(&app, &p1, &gone).await;
    use csl_api::store::Store;
    app.store
        .delete(&format!("clips/{}/{}.mp4", p1.user_id, gone.id))
        .await
        .unwrap();
    let r = run(&app).await;
    assert_eq!((r.claimed, r.failed), (1, 1), "{r:?}");

    // Concurrent runs (several instances) never claim the same clip twice.
    let mut more = vec![];
    for i in 0..6u64 {
        let c = honest_clip(5 * MIB + 10 + i);
        register_clip(&app, &p1, &c).await;
        upload_clip(&app, &p1, &c).await;
        more.push(c);
    }
    let (a, b, c) = tokio::join!(run(&app), run(&app), run(&app));
    let a2 = run(&app).await;
    let b2 = run(&app).await;
    let total: usize = [a, b, c, a2, b2].iter().map(|r| r.claimed).sum();
    assert_eq!(total, 6);
    let verified: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM clips WHERE id = ANY($1) AND sha256_verified = 'verified'",
    )
    .bind(more.iter().map(|c| c.id.0).collect::<Vec<_>>())
    .fetch_one(&app.db)
    .await
    .unwrap();
    assert_eq!(verified, 6);
    let attempts: Vec<i32> =
        sqlx::query_scalar("SELECT sha256_attempts FROM clips WHERE id = ANY($1)")
            .bind(more.iter().map(|c| c.id.0).collect::<Vec<_>>())
            .fetch_all(&app.db)
            .await
            .unwrap();
    assert!(attempts.iter().all(|a| *a == 1), "{attempts:?}");
}

#[tokio::test]
async fn maintenance_loop_runs_the_verifier() {
    let app = TestApp::spawn_with(|c| {
        c.maintenance.sha256.every = Some(Duration::from_millis(100));
    })
    .await;
    let p1 = app.login(P1).await;
    let admin = app.login_as(ADMIN, &[Role::Admin]).await;
    let liar = sample_clip(0x42, 5 * MIB);
    register_clip(&app, &p1, &liar).await;
    upload_clip(&app, &p1, &liar).await;
    let _m = csl_api::maintenance::spawn(app.state.clone());
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let item = admin_item(&app, &admin, &liar).await;
        if item.sha256_verification == Sha256Verification::Mismatch {
            break;
        }
        assert!(Instant::now() < deadline, "verifier did not run");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

// ------------------------------------------------------------------ F-31

/// Wait for `Goodbye { session_revoked }`; returns how long it took.
async fn expect_revoked(ws: &mut Ws, started: Instant) -> Duration {
    match next_msg(ws, Duration::from_secs(5)).await {
        Some(ServerMessage::Goodbye {
            reason: GoodbyeReason::SessionRevoked,
        }) => started.elapsed(),
        other => panic!("expected Goodbye(session_revoked), got {other:?}"),
    }
}

#[tokio::test]
async fn revoked_sessions_get_goodbye_within_one_second() {
    // The periodic re-check is an hour away: only the push can close the sockets in time.
    let app = TestApp::spawn_with(|c| c.ws_revalidate = Duration::from_secs(3600)).await;
    let limit = Duration::from_secs(1);

    // 1. Logout: that session's sockets close, another session of the same user stays.
    let a = app.login(P1).await;
    let other = app.login(P1).await;
    let mut ws_a = ws(&app, &a.bearer()).await;
    let mut ws_other = ws(&app, &other.bearer()).await;
    let t = Instant::now();
    assert_eq!(
        app.post_json(&a, "/v1/auth/logout", &serde_json::json!({}))
            .await
            .status(),
        204
    );
    assert!(expect_revoked(&mut ws_a, t).await < limit);
    assert_eq!(
        next_msg(&mut ws_other, Duration::from_millis(300)).await,
        None
    );

    // 2. Refresh-token reuse: the family's sockets close.
    let r = app
        .client
        .post(app.url("/v1/auth/refresh"))
        .json(&serde_json::json!({ "refresh_token": other.tokens.refresh_token }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let rotated: TokenPair = r.json().await.unwrap();
    let mut ws_rotated = ws(&app, &rotated.access_token).await;
    let t = Instant::now();
    let r = app
        .client
        .post(app.url("/v1/auth/refresh"))
        .json(&serde_json::json!({ "refresh_token": other.tokens.refresh_token }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401, "reuse detected");
    assert!(expect_revoked(&mut ws_rotated, t).await < limit);
    // `ws_other` used the same family's earlier access token.
    assert!(expect_revoked(&mut ws_other, t).await < limit);

    // 3. Role change by an admin signs the target out everywhere.
    let admin = app.login_as(ADMIN, &[Role::Admin]).await;
    let p2 = app.login(P2).await;
    let mut ws_p2 = ws(&app, &p2.bearer()).await;
    let t = Instant::now();
    let r = app
        .post_json(
            &admin,
            &format!("/v1/admin/users/{}/roles", p2.user_id),
            &serde_json::json!({ "roles": ["player", "editor"] }),
        )
        .await;
    assert_eq!(r.status(), 200, "{}", r.text().await.unwrap());
    assert!(expect_revoked(&mut ws_p2, t).await < limit);

    // 4. Account deletion.
    let p2 = app.login(P2).await;
    let mut ws_p2 = ws(&app, &p2.bearer()).await;
    let t = Instant::now();
    assert_eq!(app.delete(&p2, "/v1/me").await.status(), 204);
    assert!(expect_revoked(&mut ws_p2, t).await < limit);

    // The admin's own socket was never touched.
    let mut ws_admin = ws(&app, &admin.bearer()).await;
    assert_eq!(
        next_msg(&mut ws_admin, Duration::from_millis(300)).await,
        None
    );
}

#[tokio::test]
async fn periodic_recheck_is_the_configurable_backstop() {
    // A revocation the hub never hears about (as when another API instance revokes) is caught
    // by the periodic re-check, whose interval is configurable (`CSL_WS_REVALIDATE_S`).
    let app = TestApp::spawn_with(|c| c.ws_revalidate = Duration::from_millis(500)).await;
    let s = app.login(P1).await;
    let mut live = ws(&app, &s.bearer()).await;
    let t = Instant::now();
    sqlx::query("UPDATE token_families SET revoked_at = 1 WHERE user_id = $1")
        .bind(s.user_id.0)
        .execute(&app.db)
        .await
        .unwrap();
    let took = expect_revoked(&mut live, t).await;
    assert!(took < Duration::from_secs(2), "{took:?}");
}
