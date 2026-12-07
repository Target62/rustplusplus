//! T2.13a (Agent 08): backend fixes for security round 2 (SEC-204, SEC-207, SEC-208, SEC-209,
//! SEC-219), round-1 SEC-013/SEC-021 on the WebSocket, and code review M-1 (two-phase upload
//! create). SEC-202 (staff get the player view) is covered in `telemetry_realtime.rs`
//! (`no_enemy_information_reaches_players_during_a_live_round`).

mod common;

use common::*;
use csl_contracts::api::{
    AccountExport, CreateUploadRequest, CreateUploadResponse, ReviewStatus, Role,
    Sha256Verification,
};
use csl_contracts::clip::ClipMetadata;
use csl_contracts::realtime::ServerMessage;
use csl_contracts::telemetry::TelemetryEventKind;
use futures_util::StreamExt;
use serde_json::{Value, json};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

const MIB: u64 = 1024 * 1024;
const P1: u64 = 76561198000000401;
const P2: u64 = 76561198000000402;
const P3: u64 = 76561198000000403;
const P4: u64 = 76561198000000404;
const EDITOR: u64 = 76561198000000501;
const ADMIN: u64 = 76561198000000601;
const JFIF: &[u8] = b"\xFF\xD8\xFF\xE0\x00\x10JFIF\x00\x01\x01\x00\x00\x01";

type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn json_of(r: reqwest::Response) -> (u16, Value) {
    let status = r.status().as_u16();
    let text = r.text().await.unwrap();
    (
        status,
        serde_json::from_str(&text).unwrap_or(Value::String(text)),
    )
}

async fn age_sessions(app: &TestApp, s: &Session, minutes: i64) {
    sqlx::query("UPDATE token_families SET created_at = $2 WHERE user_id = $1")
        .bind(s.user_id.0)
        .bind(now_ms() - minutes * 60_000)
        .execute(&app.db)
        .await
        .unwrap();
}

async fn uploaded_clip(app: &TestApp, s: &Session, seed: u8) -> ClipMetadata {
    let c = register_clip(app, s, &sample_clip(seed, 6 * MIB)).await;
    upload_clip(app, s, &c).await
}

async fn create_upload(app: &TestApp, s: &Session, c: &ClipMetadata) -> reqwest::Response {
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

async fn put_thumbnail(app: &TestApp, s: &Session, c: &ClipMetadata, head: &[u8]) -> u16 {
    let path = format!("/v1/clips/{}/thumbnail", c.id);
    let r = app
        .post_json(
            s,
            &path,
            &json!({"content_type": "image/jpeg", "size_bytes": 4096}),
        )
        .await;
    assert_eq!(r.status(), 200);
    let key = format!("thumbs/{}/{}.jpg", s.user_id, c.id);
    app.store.put_object_typed(&key, 4096, "image/jpeg");
    app.store.set_object_head(&key, head);
    app.post_json(s, &format!("{path}/complete"), &json!({}))
        .await
        .status()
        .as_u16()
}

async fn ws_try(app: &TestApp, token: &str) -> Result<Ws, u16> {
    let mut req = format!("{}/v1/realtime", app.ws_base)
        .into_client_request()
        .unwrap();
    req.headers_mut().insert(
        "Sec-WebSocket-Protocol",
        format!("csl.v1, bearer.{token}").parse().unwrap(),
    );
    match connect_async(req).await {
        Ok((mut ws, _)) => {
            let first = tokio::time::timeout(Duration::from_secs(5), ws.next())
                .await
                .unwrap();
            match first {
                Some(Ok(Message::Text(t))) => {
                    let m: ServerMessage = serde_json::from_str(&t).unwrap();
                    assert!(matches!(m, ServerMessage::Hello { .. }), "{m:?}");
                }
                other => panic!("expected Hello, got {other:?}"),
            }
            Ok(ws)
        }
        Err(tokio_tungstenite::tungstenite::Error::Http(r)) => Err(r.status().as_u16()),
        Err(e) => panic!("{e:?}"),
    }
}

async fn wait_for(what: &str, mut cond: impl FnMut() -> bool) {
    for _ in 0..100 {
        if cond() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("timed out waiting for {what}");
}

// ------------------------------------------------------------------ SEC-204

#[tokio::test]
async fn sec_204_account_deletion_needs_a_recent_login() {
    let app = TestApp::spawn().await;
    let user = app.login(P1).await;
    let c = uploaded_clip(&app, &user, 1).await;
    // A stolen access token of an 11-minute-old session cannot wipe the account.
    age_sessions(&app, &user, 11).await;
    let (status, body) = json_of(app.delete(&user, "/v1/me").await).await;
    assert_eq!(
        (status, body["code"].as_str()),
        (403, Some("reauth_required"))
    );
    assert_eq!(body["reauth_window_s"], 600);
    // Nothing happened: the session, the clip and its object are still there.
    assert_eq!(app.get(&user, "/v1/me").await.status(), 200);
    assert_eq!(
        app.get(&user, &format!("/v1/clips/{}", c.id))
            .await
            .status(),
        200
    );
    // A fresh sign-in can delete.
    let fresh = app.login(P1).await;
    assert_eq!(app.delete(&fresh, "/v1/me").await.status(), 204);
    assert_eq!(app.get(&fresh, "/v1/me").await.status(), 401);
}

// ------------------------------------------------------------------ SEC-207

#[tokio::test]
async fn sec_207_deletion_removes_highlights_and_the_editor_from_assignments() {
    let app = TestApp::spawn().await;
    let admin = app.login_as(ADMIN, &[Role::Admin]).await;
    let editor = app.login_as(EDITOR, &[Role::Editor]).await;
    let player = app.login(P1).await;
    // A highlight detected for the player (another player's stays).
    let k = kill(1, None, P1, P2);
    let mine = highlight_for(P1, &[&k], None);
    let theirs = highlight_for(P2, &[&k], None);
    store_server_highlight(&app, &mine).await;
    store_server_highlight(&app, &theirs).await;
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM highlights")
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert_eq!(n, 2);
    assert_eq!(app.delete(&player, "/v1/me").await.status(), 204);
    let left: Vec<uuid::Uuid> = sqlx::query_scalar("SELECT id FROM highlights")
        .fetch_all(&app.db)
        .await
        .unwrap();
    assert_eq!(left, vec![theirs.id.0]);
    let details: Value = sqlx::query_scalar(
        "SELECT details FROM audit_log WHERE action = 'account.delete' ORDER BY id DESC LIMIT 1",
    )
    .fetch_one(&app.db)
    .await
    .unwrap();
    assert_eq!(details["highlights"], 1);

    // An editor assigned to a clip deletes their account: `details.editor` is removed.
    let owner = app.login(P2).await;
    let c = uploaded_clip(&app, &owner, 2).await;
    let r = app
        .post_json(
            &admin,
            &format!("/v1/admin/clips/{}/assign", c.id),
            &json!({ "editor_user_id": editor.user_id }),
        )
        .await;
    assert_eq!(r.status(), 200);
    assert_eq!(app.delete(&editor, "/v1/me").await.status(), 204);
    let details: Value = sqlx::query_scalar(
        "SELECT details FROM audit_log WHERE action = 'clip.assign' ORDER BY id DESC LIMIT 1",
    )
    .fetch_one(&app.db)
    .await
    .unwrap();
    assert!(details.get("editor").is_none(), "{details}");
    assert_eq!(details["editor_deleted"], true);
    let leaks: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM audit_log WHERE details::text LIKE '%' || $1 || '%'",
    )
    .bind(editor.user_id.to_string())
    .fetch_one(&app.db)
    .await
    .unwrap();
    assert_eq!(leaks, 0);
}

// ------------------------------------------------------------------ SEC-208

#[tokio::test]
async fn sec_208_export_has_clip_state_audit_matches_and_telemetry_count() {
    let app = TestApp::spawn().await;
    let admin = app.login_as(ADMIN, &[Role::Admin]).await;
    let (sid, secret) = app.register_server(&admin, "srv-export").await;
    let user = app.login(P1).await;

    // A match the user played: two rounds, the user's team wins round 1.
    let mut r1_start = ev(
        2,
        Some("m-exp"),
        TelemetryEventKind::RoundStarted { round: 1 },
    );
    r1_start.round = Some(1);
    let mut k = kill(3, Some("m-exp"), P1, P3);
    k.round = Some(1);
    let mut r1_end = ev(
        4,
        Some("m-exp"),
        TelemetryEventKind::RoundEnded {
            round: 1,
            winner_team_key: Some("a".into()),
        },
    );
    r1_end.round = Some(1);
    let events = vec![
        match_started(
            1,
            "m-exp",
            &[("a", "Alpha", &[P1, P2]), ("b", "Bravo", &[P3, P4])],
        ),
        r1_start,
        k,
        r1_end,
    ];
    let r = app.send_batch(sid, &secret, &batch(sid, events)).await;
    assert_eq!(r.status(), 200, "{}", r.text().await.unwrap());

    // A reviewed clip with a thumbnail.
    let c = uploaded_clip(&app, &user, 1).await;
    assert_eq!(put_thumbnail(&app, &user, &c, JFIF).await, 204);
    let r = app
        .post_json(
            &admin,
            &format!("/v1/admin/clips/{}/review", c.id),
            &json!({ "status": "needs_edit", "note": "trim the start" }),
        )
        .await;
    assert_eq!(r.status(), 200);
    // An admin acts on the user's account.
    let r = app
        .post_json(
            &admin,
            &format!("/v1/admin/users/{}/roles", user.user_id),
            &json!({ "roles": [] }),
        )
        .await;
    assert_eq!(r.status(), 200);
    let user = app.login(P1).await;

    let r = app.get(&user, "/v1/me/export").await;
    assert_eq!(r.status(), 200);
    let e: AccountExport = r.json().await.unwrap();
    assert_eq!(e.format_version, 2);

    assert_eq!(e.clip_states.len(), 1);
    let st = &e.clip_states[0];
    assert_eq!(st.clip_id, c.id);
    assert_eq!(st.review_status, ReviewStatus::NeedsEdit);
    assert_eq!(st.review_note.as_deref(), Some("trim the start"));
    assert!(st.reviewed_at.is_some());
    assert!(st.has_thumbnail);
    assert_eq!(st.sha256_verification, Sha256Verification::Pending);

    // Own actions with their IP; the admin's action without the admin's id or IP.
    let login = e
        .audit
        .iter()
        .find(|a| a.action == "auth.login")
        .expect("own login audited");
    assert!(login.by_me);
    assert!(login.ip.is_some(), "{login:?}");
    let roles = e
        .audit
        .iter()
        .find(|a| a.action == "user.set_roles")
        .expect("role change on the account");
    assert!(!roles.by_me);
    assert_eq!(roles.ip, None);
    let text = serde_json::to_string(&e.audit).unwrap();
    assert!(!text.contains(&admin.user_id.to_string()), "{text}");

    assert_eq!(e.matches.len(), 1);
    let m = &e.matches[0];
    assert_eq!(m.team_key, "a");
    assert_eq!(m.tournament_name.as_deref(), Some("CSL Spring Cup"));
    assert_eq!(m.teams.len(), 2);
    assert_eq!(m.teams[0].score, 1);
    assert_eq!(m.rounds.len(), 1);
    assert_eq!(m.rounds[0].round, 1);
    assert_eq!(m.rounds[0].winner_team_key.as_deref(), Some("a"));
    assert!(
        e.telemetry_events_count >= 1,
        "{}",
        e.telemetry_events_count
    );

    // Another player's export does not contain this user's rows.
    let other = app.login(P2).await;
    let e2: AccountExport = app.get(&other, "/v1/me/export").await.json().await.unwrap();
    assert!(e2.clip_states.is_empty());
    assert!(e2.audit.iter().all(|a| a.action != "user.set_roles"));
    assert_eq!(e2.matches.len(), 1);
    assert_eq!(e2.matches[0].team_key, "a");
}

// ------------------------------------------------------------------ SEC-209

#[tokio::test]
async fn sec_209_thumbnails_must_be_jpeg_and_go_with_quarantine() {
    let app = TestApp::spawn().await;
    let admin = app.login_as(ADMIN, &[Role::Admin]).await;
    let p1 = app.login(P1).await;
    // A clip whose declared sha256 does not match the uploaded bytes.
    let liar = uploaded_clip(&app, &p1, 0xab).await;
    let key = format!("thumbs/{}/{}.jpg", p1.user_id, liar.id);

    // Not a JPEG: PNG, HTML and a bare SOI are discarded.
    for head in [
        &b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR"[..],
        b"<html><script>x</script>",
        b"\xFF\xD8\xFF\xDB\x00\x43\x00\x01\x01\x01\x01\x01",
    ] {
        assert_eq!(put_thumbnail(&app, &p1, &liar, head).await, 400);
        assert!(!app.store.object_keys().contains(&key));
    }
    // Too small to be an image.
    let r = app
        .post_json(
            &p1,
            &format!("/v1/clips/{}/thumbnail", liar.id),
            &json!({"content_type": "image/jpeg", "size_bytes": 100}),
        )
        .await;
    assert_eq!(r.status(), 400);
    // JFIF and Exif are accepted.
    let exif = b"\xFF\xD8\xFF\xE1\x1F\xFEExif\x00\x00MM\x00\x2A";
    assert_eq!(put_thumbnail(&app, &p1, &liar, exif).await, 204);
    assert_eq!(put_thumbnail(&app, &p1, &liar, JFIF).await, 204);
    let item: csl_contracts::api::AdminClipItem = app
        .get(&admin, &format!("/v1/admin/clips/{}", liar.id))
        .await
        .json()
        .await
        .unwrap();
    assert!(item.thumbnail_url.is_some());

    // Quarantine removes the thumbnail object and the flag.
    let rep = csl_api::verifier::run_once(&app.state).await.unwrap();
    assert_eq!(rep.mismatched, 1, "{rep:?}");
    assert!(
        !app.store.object_keys().contains(&key),
        "{:?}",
        app.store.object_keys()
    );
    let has: bool = sqlx::query_scalar("SELECT has_thumbnail FROM clips WHERE id = $1")
        .bind(liar.id.0)
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert!(!has);
    let item: csl_contracts::api::AdminClipItem = app
        .get(&admin, &format!("/v1/admin/clips/{}", liar.id))
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(item.thumbnail_url, None);
    assert_eq!(item.sha256_verification, Sha256Verification::Mismatch);
    let details: Value = sqlx::query_scalar(
        "SELECT details FROM audit_log WHERE action = 'clip.quarantine' ORDER BY id DESC LIMIT 1",
    )
    .fetch_one(&app.db)
    .await
    .unwrap();
    assert_eq!(details["thumbnail_deleted"], true);
    // ... and it cannot be put back.
    let r = app
        .post_json(
            &p1,
            &format!("/v1/clips/{}/thumbnail", liar.id),
            &json!({"content_type": "image/jpeg", "size_bytes": 4096}),
        )
        .await;
    assert_eq!(r.status(), 409);
}

// ------------------------------------------------------------------ SEC-219

#[tokio::test]
async fn sec_219_callback_error_text_has_no_run_of_spaces() {
    let app = TestApp::spawn().await;
    let (_start, return_to) = app.begin_login().await;
    let params = app.assertion_params(&return_to, P1);
    let url = app.callback_url(&return_to, &params);
    let r = app.client.get(&url).send().await.unwrap();
    assert_eq!(r.status(), 400);
    let text = r.text().await.unwrap();
    assert!(
        text.contains("where it was started; start again from CSL Capture"),
        "{text}"
    );
    assert!(!text.contains("  "), "{text}");
}

// ------------------------------------------------------------------ SEC-021

#[tokio::test]
async fn sec_021_socket_caps_per_user_and_ip() {
    let app = TestApp::spawn_with(|c| {
        c.ws_max_per_user = 2;
        c.ws_max_per_ip = 3;
    })
    .await;
    let a = app.login(P1).await;
    let b = app.login(P2).await;
    let c = app.login(P3).await;
    let a1 = ws_try(&app, &a.bearer()).await.unwrap();
    let _a2 = ws_try(&app, &a.bearer()).await.unwrap();
    assert_eq!(ws_try(&app, &a.bearer()).await.err(), Some(429), "per user");
    assert_eq!(app.state.hub.open_sockets_of(a.user_id), 2);
    let _b1 = ws_try(&app, &b.bearer()).await.unwrap();
    // 3 sockets from 127.0.0.1 now: another user from the same address is refused.
    assert_eq!(ws_try(&app, &c.bearer()).await.err(), Some(429), "per IP");
    // Closing a socket releases its slot.
    drop(a1);
    wait_for("slot release", || {
        app.state.hub.open_sockets_of(a.user_id) == 1
    })
    .await;
    let _c1 = ws_try(&app, &c.bearer()).await.unwrap();
}

#[tokio::test]
async fn sec_021_upgrades_are_rate_limited() {
    let app = TestApp::spawn_with(|c| {
        c.rl_ws_upgrade_user_per_min = 3;
        c.rl_ws_upgrade_ip_per_min = 5;
    })
    .await;
    let a = app.login(P1).await;
    for _ in 0..3 {
        let ws = ws_try(&app, &a.bearer()).await.unwrap();
        drop(ws);
    }
    assert_eq!(ws_try(&app, &a.bearer()).await.err(), Some(429), "per user");
    // The per-IP limit (5) counts every attempt from the address, refused ones included.
    let b = app.login(P2).await;
    let _b1 = ws_try(&app, &b.bearer()).await.unwrap();
    assert_eq!(ws_try(&app, &b.bearer()).await.err(), Some(429), "per IP");
    // ... and is checked before the token: no lookup for an unauthenticated flood (not 401).
    assert_eq!(ws_try(&app, "garbage").await.err(), Some(429));
}

// ------------------------------------------------------------------ M-1

/// While upload creates wait on a slow provider, they hold no pooled connection and no lock:
/// auth and telemetry ingest stay responsive, and every create still succeeds.
#[tokio::test]
async fn m1_slow_provider_does_not_starve_auth_or_ingest() {
    const N: usize = 12;
    let app = TestApp::spawn_with(|c| {
        // Fewer connections than concurrent creates: holding one across the provider call
        // would starve everything else.
        c.db_max_connections = 4;
    })
    .await;
    let admin = app.login_as(ADMIN, &[Role::Admin]).await;
    let (sid, secret) = app.register_server(&admin, "srv-m1").await;
    let probe = app.login(P4).await;
    let mut jobs = Vec::new();
    for i in 0..N {
        let s = app.login(P1 + 1000 + i as u64).await;
        let c = register_clip(&app, &s, &sample_clip(i as u8, 6 * MIB)).await;
        jobs.push((s, c));
    }
    app.store.create_delay_ms.store(2_000, Ordering::Relaxed);
    let app = std::sync::Arc::new(app);
    let started = Instant::now();
    let handles: Vec<_> = jobs
        .into_iter()
        .map(|(s, c)| {
            let app = app.clone();
            tokio::spawn(async move { create_upload(&app, &s, &c).await.status().as_u16() })
        })
        .collect();
    // Let every create reach the provider call.
    tokio::time::sleep(Duration::from_millis(400)).await;
    let t = Instant::now();
    assert_eq!(app.get(&probe, "/v1/me").await.status(), 200);
    let me_ms = t.elapsed().as_millis();
    let t = Instant::now();
    let r = app
        .send_batch(sid, &secret, &batch(sid, vec![kill(1, None, P2, P3)]))
        .await;
    assert_eq!(r.status(), 200);
    let ingest_ms = t.elapsed().as_millis();
    let t = Instant::now();
    let r = app
        .client
        .post(app.url("/v1/auth/device"))
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert!(r.status().is_success(), "{}", r.status());
    let device_ms = t.elapsed().as_millis();
    let in_flight = started.elapsed() < Duration::from_millis(1_900);
    assert!(
        in_flight,
        "probes ran after the creates finished; test is not meaningful"
    );
    for (what, ms) in [
        ("auth", me_ms),
        ("ingest", ingest_ms),
        ("device", device_ms),
    ] {
        assert!(
            ms < 1_000,
            "{what} took {ms} ms while creates were in flight"
        );
    }
    for h in handles {
        assert_eq!(h.await.unwrap(), 200);
    }
    let active: i64 = sqlx::query_scalar("SELECT count(*) FROM uploads WHERE state = 'created'")
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert_eq!(active, N as i64);
}

/// The global cap counts reservations: concurrent creates waiting on the provider cannot
/// overshoot it.
#[tokio::test]
async fn m1_capacity_cap_holds_with_reservations() {
    let app = TestApp::spawn_with(|c| {
        c.max_clip_bytes = 6 * MIB;
        c.upload_inflight_max_bytes = 18 * MIB;
    })
    .await;
    let mut jobs = Vec::new();
    for i in 0..5u64 {
        let s = app.login(P1 + 2000 + i).await;
        let c = register_clip(&app, &s, &sample_clip(i as u8, 6 * MIB)).await;
        jobs.push((s, c));
    }
    app.store.create_delay_ms.store(500, Ordering::Relaxed);
    let app = std::sync::Arc::new(app);
    let handles: Vec<_> = jobs
        .into_iter()
        .map(|(s, c)| {
            let app = app.clone();
            tokio::spawn(async move { json_of(create_upload(&app, &s, &c).await).await })
        })
        .collect();
    let mut ok = 0;
    let mut capped = 0;
    for h in handles {
        let (status, body) = h.await.unwrap();
        match status {
            200 => ok += 1,
            429 => {
                assert_eq!(body["reason"], "upload_capacity");
                capped += 1;
            }
            other => panic!("{other}: {body}"),
        }
    }
    assert_eq!((ok, capped), (3, 2));
}

/// A failed provider call releases the reservation (capacity, quota, the clip's slot).
#[tokio::test]
async fn m1_failed_provider_call_releases_the_reservation() {
    let app = TestApp::spawn_with(|c| {
        c.max_clip_bytes = 6 * MIB;
        c.upload_inflight_max_bytes = 6 * MIB;
    })
    .await;
    let s = app.login(P1).await;
    let c = register_clip(&app, &s, &sample_clip(1, 6 * MIB)).await;
    app.store.fail_create.store(true, Ordering::Relaxed);
    let (status, body) = json_of(create_upload(&app, &s, &c).await).await;
    assert_eq!(status, 502, "{body}");
    let (state, clip_status): (String, String) = sqlx::query_as(
        "SELECT u.state, c.upload_status FROM uploads u JOIN clips c ON c.id = u.clip_id
         WHERE u.clip_id = $1",
    )
    .bind(c.id.0)
    .fetch_one(&app.db)
    .await
    .unwrap();
    assert_eq!(
        (state.as_str(), clip_status.as_str()),
        ("aborted", "not_uploaded")
    );
    // Capacity (exactly one clip's worth) and the clip are free again.
    app.store.fail_create.store(false, Ordering::Relaxed);
    let r = create_upload(&app, &s, &c).await;
    assert_eq!(r.status(), 200);
    let up: CreateUploadResponse = r.json().await.unwrap();
    assert!(!provider_id(&app, up.upload_id.0).await.is_empty());
}

/// A clip deleted while its create waits on the provider: the new provider session is
/// aborted and the create answers 409.
#[tokio::test]
async fn m1_clip_deleted_during_create_aborts_the_provider_session() {
    let app = std::sync::Arc::new(TestApp::spawn().await);
    let s = std::sync::Arc::new(app.login(P1).await);
    let c = register_clip(&app, &s, &sample_clip(1, 6 * MIB)).await;
    app.store.create_delay_ms.store(800, Ordering::Relaxed);
    let h = {
        let (app, s, c) = (app.clone(), s.clone(), c.clone());
        tokio::spawn(async move { create_upload(&app, &s, &c).await.status().as_u16() })
    };
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        app.delete(&s, &format!("/v1/clips/{}", c.id))
            .await
            .status(),
        204
    );
    assert_eq!(h.await.unwrap(), 409);
    let key = format!("clips/{}/{}.mp4", s.user_id, c.id);
    assert!(
        app.store.calls().contains(&format!("abort:{key}")),
        "{:?}",
        app.store.calls()
    );
}

/// A reservation orphaned by a crashed instance blocks the clip until the maintenance prune
/// aborts it.
#[tokio::test]
async fn m1_stale_reservations_are_aborted_by_maintenance() {
    let app = TestApp::spawn().await;
    let s = app.login(P1).await;
    let c = register_clip(&app, &s, &sample_clip(1, 6 * MIB)).await;
    sqlx::query(
        "INSERT INTO uploads (id, clip_id, owner_id, object_key, provider_upload_id, state,
            size_bytes, sha256, content_type, part_size, part_count, created_at, updated_at)
         VALUES ($1, $2, $3, 'k', '', 'creating', $4, $5, 'video/mp4', $4, 1, $6, $6)",
    )
    .bind(uuid::Uuid::now_v7())
    .bind(c.id.0)
    .bind(s.user_id.0)
    .bind((6 * MIB) as i64)
    .bind(c.sha256.clone().unwrap())
    .bind(now_ms() - 11 * 60_000)
    .execute(&app.db)
    .await
    .unwrap();
    sqlx::query("UPDATE clips SET upload_status = 'uploading' WHERE id = $1")
        .bind(c.id.0)
        .execute(&app.db)
        .await
        .unwrap();
    assert_eq!(create_upload(&app, &s, &c).await.status(), 409);
    let n = csl_api::maintenance::prune(&app.state).await.unwrap();
    assert!(n >= 1);
    let status: String = sqlx::query_scalar("SELECT upload_status FROM clips WHERE id = $1")
        .bind(c.id.0)
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert_eq!(status, "not_uploaded");
    assert_eq!(create_upload(&app, &s, &c).await.status(), 200);
}
