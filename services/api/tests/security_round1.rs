//! Regression tests for the security-round-1 fixes and admin gaps of T2.2b (Agent 08b):
//! SEC-001/005/006/007/009/012/018/023/028, F-06a, thumbnails, admin collections/filters.

mod common;

use common::*;
use csl_contracts::api::{
    AccountExport, AdminClipItem, Collection, CollectionDetail, CompleteUploadRequest,
    CompletedPart, CreateUploadRequest, CreateUploadResponse, DeviceTokenResponse, DownloadUrl,
    Page, PresignPartsRequest, RefreshRequest, Role, TokenPair,
};
use csl_contracts::clip::ClipMetadata;
use csl_contracts::ids::{ClipId, UserId};
use serde_json::{Value, json};
use uuid::Uuid;

const MIB: u64 = 1024 * 1024;
const GIB: u64 = 1024 * MIB;
const P1: u64 = 76561198000000101;
const P2: u64 = 76561198000000102;
const EDITOR: u64 = 76561198000000201;
const ADMIN: u64 = 76561198000000301;
const ADMIN2: u64 = 76561198000000302;

async fn json_of(r: reqwest::Response) -> (u16, Value) {
    let status = r.status().as_u16();
    let text = r.text().await.unwrap();
    (
        status,
        serde_json::from_str(&text).unwrap_or(Value::String(text)),
    )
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

async fn pending(app: &TestApp, device_code: &str) -> DeviceTokenResponse {
    app.poll_token(device_code).await.json().await.unwrap()
}

// ------------------------------------------------------------------ SEC-001 / SEC-012

#[tokio::test]
async fn sec_001_callback_must_come_from_the_confirming_browser() {
    let app = TestApp::spawn().await;
    let (start, return_to) = app.begin_login().await;
    let params = app.assertion_params(&return_to, P1);
    let url = app.callback_url(&return_to, &params);

    // The Steam redirect forwarded to (or opened in) another browser has no login cookie.
    let r = app.client.get(&url).send().await.unwrap();
    assert_eq!(r.status(), 400);
    let text = r.text().await.unwrap();
    assert!(text.contains("browser where it was started"), "{text}");
    // A different browser's login cookie does not work either.
    let r = app
        .client
        .get(&url)
        .header("cookie", "__Host-csl_login=someone-elses-cookie")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 400);
    assert_eq!(
        pending(&app, &start.device_code).await,
        DeviceTokenResponse::Pending
    );
    // Nothing reached Steam and no user exists.
    assert_eq!(
        app.steam
            .check_calls
            .load(std::sync::atomic::Ordering::SeqCst),
        0
    );

    // The confirming browser completes; the callback clears the cookie.
    let r = app.callback(url).await;
    assert_eq!(r.status(), 200);
    let cleared = r
        .headers()
        .get_all("set-cookie")
        .iter()
        .any(|v| v.to_str().unwrap().starts_with("__Host-csl_login=;"));
    assert!(cleared);
}

#[tokio::test]
async fn sec_001_login_cookie_attributes() {
    let app = TestApp::spawn().await;
    let start = app.device_start().await;
    let r = app
        .client
        .get(&start.verification_url)
        .send()
        .await
        .unwrap();
    let csrf_set = r.headers()["set-cookie"].to_str().unwrap().to_owned();
    assert!(csrf_set.starts_with("__Host-csl_csrf="), "{csrf_set}");
    for attr in ["Secure", "HttpOnly", "Path=/", "SameSite=Strict"] {
        assert!(csrf_set.contains(attr), "{csrf_set}");
    }
    let html = r.text().await.unwrap();
    let csrf = html
        .split("name=\"csrf\" value=\"")
        .nth(1)
        .unwrap()
        .split('"')
        .next()
        .unwrap()
        .to_owned();
    let csrf_cookie = csrf_set
        .split(';')
        .next()
        .unwrap()
        .split_once('=')
        .unwrap()
        .1
        .to_owned();
    let r = app
        .post_form(
            "/auth/steam/start",
            &[
                ("user_code", &start.user_code),
                ("confirm", "1"),
                ("csrf", &csrf),
            ],
            &[("__Host-csl_csrf", &csrf_cookie)],
        )
        .await;
    assert_eq!(r.status(), 303);
    let login = r
        .headers()
        .get_all("set-cookie")
        .iter()
        .map(|v| v.to_str().unwrap().to_owned())
        .find(|v| v.starts_with("__Host-csl_login="))
        .unwrap();
    for attr in [
        "Secure",
        "HttpOnly",
        "Path=/",
        "SameSite=Lax",
        "Max-Age=900",
    ] {
        assert!(login.contains(attr), "{login}");
    }
    assert!(!login.contains("Domain"), "__Host- cookies have no Domain");
    // Only the hash of the nonce is stored.
    let nonce = login
        .split(';')
        .next()
        .unwrap()
        .split_once('=')
        .unwrap()
        .1
        .to_owned();
    let stored: Vec<u8> = sqlx::query_scalar(
        "SELECT browser_binding_hash FROM device_auth_requests WHERE user_code = $1",
    )
    .bind(&start.user_code)
    .fetch_one(&app.db)
    .await
    .unwrap();
    assert_ne!(stored, nonce.as_bytes());
    assert_eq!(stored.len(), 32);
}

#[tokio::test]
async fn sec_012_confirm_and_deny_are_csrf_protected_posts() {
    let app = TestApp::spawn().await;
    let start = app.device_start().await;

    // GET with the old `confirm=1` only renders the page: nothing is bound or redirected.
    let r = app
        .client
        .get(format!("{}&confirm=1", start.verification_url))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let bound: Option<Vec<u8>> = sqlx::query_scalar(
        "SELECT login_state_hash FROM device_auth_requests WHERE user_code = $1",
    )
    .bind(&start.user_code)
    .fetch_one(&app.db)
    .await
    .unwrap();
    assert!(bound.is_none());

    let page = app.open_confirm_page(&start.verification_url, None).await;
    let (cookie, csrf) = (page.csrf_cookie.unwrap(), page.csrf.unwrap());
    let code = start.user_code.as_str();
    for (path, form, cookies) in [
        // no token
        (
            "/auth/steam/start",
            vec![("user_code", code), ("confirm", "1")],
            vec![("__Host-csl_csrf", cookie.as_str())],
        ),
        // token without the cookie (cross-site form post)
        (
            "/auth/steam/start",
            vec![("user_code", code), ("csrf", csrf.as_str())],
            vec![],
        ),
        // token bound to another browser's cookie
        (
            "/auth/steam/start",
            vec![("user_code", code), ("csrf", csrf.as_str())],
            vec![("__Host-csl_csrf", "other-browser")],
        ),
        // deny without a token
        (
            "/auth/steam/deny",
            vec![("user_code", code)],
            vec![("__Host-csl_csrf", cookie.as_str())],
        ),
    ] {
        let r = app.post_form(path, &form, &cookies).await;
        assert_eq!(r.status(), 403, "{path} {form:?}");
    }
    // Cross-origin POST with a valid token is refused too.
    let r = app
        .client
        .post(app.url("/auth/steam/start"))
        .header("origin", "https://evil.example")
        .header("cookie", format!("__Host-csl_csrf={cookie}"))
        .form(&[("user_code", code), ("csrf", csrf.as_str())])
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 403);
    assert_eq!(
        pending(&app, &start.device_code).await,
        DeviceTokenResponse::Pending
    );

    // A valid confirmation binds the request to this browser; another browser cannot take
    // it over afterwards.
    let ok = app
        .post_form(
            "/auth/steam/start",
            &[("user_code", code), ("csrf", csrf.as_str())],
            &[("__Host-csl_csrf", cookie.as_str())],
        )
        .await;
    assert_eq!(ok.status(), 303);
    let other = app.open_confirm_page(&start.verification_url, None).await;
    let r = app
        .post_form(
            "/auth/steam/start",
            &[
                ("user_code", code),
                ("csrf", other.csrf.as_deref().unwrap()),
            ],
            &[("__Host-csl_csrf", other.csrf_cookie.as_deref().unwrap())],
        )
        .await;
    assert_eq!(r.status(), 409);
}

#[tokio::test]
async fn sec_005_confirmation_page_shows_requester() {
    let app = TestApp::spawn().await;
    let start: csl_contracts::api::DeviceAuthStart = app
        .client
        .post(app.url("/v1/auth/device"))
        .header("user-agent", "csl-capture/0.1 (Windows 11) <script>")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let page = app.open_confirm_page(&start.verification_url, None).await;
    assert_eq!(page.status, 200);
    assert!(page.html.contains("127.0.0.1"), "{}", page.html);
    assert!(page.html.contains("CSL Capture desktop app"));
    assert!(page.html.contains("&lt;script&gt;") && !page.html.contains("<script>"));
    assert!(page.html.contains("just now") || page.html.contains("ago"));
}

// ------------------------------------------------------------------ SEC-005 / SEC-018

async fn refresh(app: &TestApp, token: &str) -> reqwest::Response {
    app.client
        .post(app.url("/v1/auth/refresh"))
        .json(&RefreshRequest {
            refresh_token: token.into(),
        })
        .send()
        .await
        .unwrap()
}

#[tokio::test]
async fn sec_005_staff_sessions_are_short_lived() {
    let app = TestApp::spawn().await;
    let player = app.login(P1).await;
    let editor = app.login_as(EDITOR, &[Role::Editor]).await;

    // Promoted mid-session: the next refresh applies the staff lifetime.
    let r = refresh(&app, &editor.tokens.refresh_token).await;
    assert_eq!(r.status(), 200);
    let rotated: TokenPair = r.json().await.unwrap();
    let (created, expires): (i64, i64) = sqlx::query_as(
        "SELECT f.created_at, f.expires_at FROM token_families f
         JOIN users u ON u.id = f.user_id WHERE u.steam_id = $1",
    )
    .bind(EDITOR as i64)
    .fetch_one(&app.db)
    .await
    .unwrap();
    assert_eq!(expires - created, 7 * 24 * 3600 * 1000);
    let refresh_exp: i64 = sqlx::query_scalar(
        "SELECT r.expires_at FROM refresh_tokens r JOIN token_families f ON f.id = r.family_id
         JOIN users u ON u.id = f.user_id WHERE u.steam_id = $1 AND r.used_at IS NULL",
    )
    .bind(EDITOR as i64)
    .fetch_one(&app.db)
    .await
    .unwrap();
    let idle = refresh_exp - now_ms();
    assert!(
        idle <= 12 * 3600 * 1000 + 2_000 && idle > 11 * 3600 * 1000,
        "{idle}"
    );

    // A fresh staff login is clamped right away.
    let admin = app.login_as(ADMIN, &[Role::Admin]).await;
    let admin2 = app.login(ADMIN).await; // now holds the role at login
    let _ = admin;
    let fam_exp: i64 = sqlx::query_scalar(
        "SELECT f.expires_at - f.created_at FROM token_families f
         JOIN access_tokens a ON a.family_id = f.id WHERE a.user_id = $1
         ORDER BY f.created_at DESC LIMIT 1",
    )
    .bind(admin2.user_id.0)
    .fetch_one(&app.db)
    .await
    .unwrap();
    assert_eq!(fam_exp, 7 * 24 * 3600 * 1000);

    // Players keep the long refresh lifetime.
    let r = refresh(&app, &player.tokens.refresh_token).await;
    assert_eq!(r.status(), 200);
    let p_exp: i64 = sqlx::query_scalar(
        "SELECT f.expires_at - f.created_at FROM token_families f
         JOIN users u ON u.id = f.user_id WHERE u.steam_id = $1",
    )
    .bind(P1 as i64)
    .fetch_one(&app.db)
    .await
    .unwrap();
    assert!(p_exp > 7 * 24 * 3600 * 1000);

    // After the absolute lifetime the staff refresh is refused.
    sqlx::query("UPDATE token_families SET created_at = created_at - $2 WHERE user_id = $1")
        .bind(editor.user_id.0)
        .bind(8_i64 * 24 * 3600 * 1000)
        .execute(&app.db)
        .await
        .unwrap();
    sqlx::query("UPDATE token_families SET expires_at = created_at + 1 WHERE user_id = $1")
        .bind(editor.user_id.0)
        .execute(&app.db)
        .await
        .unwrap();
    assert_eq!(refresh(&app, &rotated.refresh_token).await.status(), 401);
}

#[tokio::test]
async fn sec_005_role_changes_need_a_recent_login_and_end_target_sessions() {
    let app = TestApp::spawn().await;
    let admin = app.login_as(ADMIN, &[Role::Admin]).await;
    let p1 = app.login(P1).await;
    // A session older than the re-auth window (10 min) cannot change roles.
    sqlx::query("UPDATE token_families SET created_at = $2 WHERE user_id = $1")
        .bind(admin.user_id.0)
        .bind(now_ms() - 11 * 60_000)
        .execute(&app.db)
        .await
        .unwrap();
    let path = format!("/v1/admin/users/{}/roles", p1.user_id);
    let (status, body) = json_of(
        app.post_json(&admin, &path, &json!({"roles": ["editor"]}))
            .await,
    )
    .await;
    assert_eq!(
        (status, body["code"].as_str()),
        (403, Some("reauth_required"))
    );
    assert_eq!(body["reauth_window_s"], 600);
    // F-25: a typed contract code (older clients decode it as `Unknown`, i.e. by status 403).
    let typed: csl_contracts::api::ApiError = serde_json::from_value(body.clone()).unwrap();
    assert_eq!(
        typed.kind(),
        csl_contracts::api::ApiErrorCode::ReauthRequired
    );
    // So can't server secret operations.
    let (status, body) = json_of(
        app.post_json(
            &admin,
            "/v1/admin/servers",
            &json!({"name": "x", "region": "eu"}),
        )
        .await,
    )
    .await;
    assert_eq!(
        (status, body["code"].as_str()),
        (403, Some("reauth_required"))
    );
    // Read-only admin actions are unaffected.
    assert_eq!(app.get(&admin, "/v1/admin/users").await.status(), 200);

    let fresh = app.login(ADMIN).await;
    let r = app
        .post_json(&fresh, &path, &json!({"roles": ["editor"]}))
        .await;
    assert_eq!(r.status(), 200);
    // the target's sessions were revoked; the acting admin's are not
    assert_eq!(app.get(&p1, "/v1/me").await.status(), 401);
    assert_eq!(app.get(&fresh, "/v1/me").await.status(), 200);
    let details: Value = sqlx::query_scalar(
        "SELECT details FROM audit_log WHERE action = 'user.set_roles' ORDER BY id DESC LIMIT 1",
    )
    .fetch_one(&app.db)
    .await
    .unwrap();
    assert_eq!(details["sessions_revoked"], 1);
    // device-flow logins are audited with roles
    let logins: i64 =
        sqlx::query_scalar("SELECT count(*) FROM audit_log WHERE action = 'auth.login'")
            .fetch_one(&app.db)
            .await
            .unwrap();
    assert!(logins >= 3);
}

#[tokio::test]
async fn sec_018_bootstrap_admin_only_when_no_admin_exists() {
    let app = TestApp::spawn_with(|c| c.bootstrap_admin_steam_ids = vec![ADMIN, ADMIN2]).await;
    let first = app.login(ADMIN).await;
    let me: Value = app.get(&first, "/v1/me").await.json().await.unwrap();
    assert!(me["roles"].as_array().unwrap().contains(&json!("admin")));
    // An admin exists now: the second bootstrap id is not granted admin.
    let second = app.login(ADMIN2).await;
    let me: Value = app.get(&second, "/v1/me").await.json().await.unwrap();
    assert!(!me["roles"].as_array().unwrap().contains(&json!("admin")));
    let audited: i64 =
        sqlx::query_scalar("SELECT count(*) FROM audit_log WHERE action = 'auth.bootstrap_admin'")
            .fetch_one(&app.db)
            .await
            .unwrap();
    assert_eq!(audited, 1);
}

// ------------------------------------------------------------------ SEC-006 / F-06a

#[tokio::test]
async fn sec_006_part_urls_bind_the_planned_part_size() {
    let app = TestApp::spawn().await;
    let s = app.login(P1).await;
    let c = register_clip(&app, &s, &sample_clip(1, 40 * MIB)).await;
    let up: CreateUploadResponse = create_upload(&app, &s, &c).await.json().await.unwrap();
    assert_eq!((up.part_size, up.part_count), (16 * MIB, 3));
    let r = app
        .post_json(
            &s,
            &format!("/v1/uploads/{}/parts", up.upload_id),
            &PresignPartsRequest {
                part_numbers: vec![1, 2, 3],
            },
        )
        .await;
    assert_eq!(r.status(), 200);
    let calls: Vec<String> = app
        .store
        .calls()
        .into_iter()
        .filter(|c| c.starts_with("presign_part"))
        .collect();
    assert_eq!(calls.len(), 3);
    assert!(
        calls[0].contains(&format!(":1:len={}:", 16 * MIB)),
        "{calls:?}"
    );
    assert!(
        calls[1].contains(&format!(":2:len={}:", 16 * MIB)),
        "{calls:?}"
    );
    assert!(
        calls[2].contains(&format!(":3:len={}:", 8 * MIB)),
        "{calls:?}"
    );

    // A part stored with the wrong size (e.g. through a stale URL) is not reported as done
    // on resume and is rejected at complete.
    let provider = provider_id(&app, up.upload_id.0).await;
    let e1 = app.store.put_part(&provider, 1, 16 * MIB);
    let e2 = app.store.put_part(&provider, 2, 16 * MIB + 1);
    let e3 = app.store.put_part(&provider, 3, 8 * MIB);
    let resumed: CreateUploadResponse = create_upload(&app, &s, &c).await.json().await.unwrap();
    let done: Vec<u32> = resumed
        .completed_parts
        .iter()
        .map(|p| p.part_number)
        .collect();
    assert_eq!(done, vec![1, 3]);
    let parts = |e2: &str| CompleteUploadRequest {
        parts: vec![
            CompletedPart {
                part_number: 1,
                etag: e1.clone(),
            },
            CompletedPart {
                part_number: 2,
                etag: e2.to_owned(),
            },
            CompletedPart {
                part_number: 3,
                etag: e3.clone(),
            },
        ],
    };
    let path = format!("/v1/uploads/{}/complete", up.upload_id);
    let (status, body) = json_of(app.post_json(&s, &path, &parts(&e2)).await).await;
    assert_eq!(
        (status, body["part_number"].as_u64()),
        (400, Some(2)),
        "{body}"
    );
    assert!(!app.store.calls().iter().any(|c| c.starts_with("complete:")));
    // wrong etag
    let (status, _) = json_of(app.post_json(&s, &path, &parts("\"nope\"")).await).await;
    assert_eq!(status, 400);

    // Re-upload part 2 with the right size: complete succeeds, twice (F-06a).
    let e2 = app.store.put_part(&provider, 2, 16 * MIB);
    let r = app.post_json(&s, &path, &parts(&e2)).await;
    assert_eq!(r.status(), 200, "{}", r.text().await.unwrap());
    let again = app.post_json(&s, &path, &parts(&e2)).await;
    assert_eq!(again.status(), 200);
    let clip: ClipMetadata = again.json().await.unwrap();
    assert_eq!(clip.size_bytes, 40 * MIB);
}

#[tokio::test]
async fn f06a_complete_recovers_when_the_provider_already_assembled() {
    let app = TestApp::spawn().await;
    let s = app.login(P1).await;
    let c = register_clip(&app, &s, &sample_clip(2, 20 * MIB)).await;
    let up: CreateUploadResponse = create_upload(&app, &s, &c).await.json().await.unwrap();
    let provider = provider_id(&app, up.upload_id.0).await;
    let mut parts = vec![];
    for n in 1..=up.part_count {
        let len = if n < up.part_count {
            up.part_size
        } else {
            c.size_bytes - up.part_size * u64::from(up.part_count - 1)
        };
        parts.push(CompletedPart {
            part_number: n,
            etag: app.store.put_part(&provider, n, len),
        });
    }
    // A previous attempt completed at the provider but the response was lost.
    let key: String = sqlx::query_scalar("SELECT object_key FROM uploads WHERE id = $1")
        .bind(up.upload_id.0)
        .fetch_one(&app.db)
        .await
        .unwrap();
    let store_parts: Vec<csl_storage::PartEtag> = parts
        .iter()
        .map(|p| csl_storage::PartEtag {
            part_number: p.part_number,
            etag: p.etag.clone(),
        })
        .collect();
    app.state
        .store
        .complete_multipart(&key, &provider, &store_parts)
        .await
        .unwrap();
    let r = app
        .post_json(
            &s,
            &format!("/v1/uploads/{}/complete", up.upload_id),
            &CompleteUploadRequest { parts },
        )
        .await;
    assert_eq!(r.status(), 200, "{}", r.text().await.unwrap());
    let state: String = sqlx::query_scalar("SELECT state FROM uploads WHERE id = $1")
        .bind(up.upload_id.0)
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert_eq!(state, "completed");
}

// ------------------------------------------------------------------ SEC-007 / SEC-023

#[tokio::test]
async fn sec_007_quota_tiers_and_daily_cap() {
    let app = TestApp::spawn().await;
    let player = app.login(P1).await;
    let rostered = app.login(P2).await;
    let editor = app.login_as(EDITOR, &[Role::Editor]).await;

    // Player tier: 5 GiB stored.
    let a = register_clip(&app, &player, &sample_clip(10, 4 * GIB)).await;
    assert_eq!(create_upload(&app, &player, &a).await.status(), 200);
    let b = register_clip(&app, &player, &sample_clip(11, 2 * GIB)).await;
    let (status, body) = json_of(create_upload(&app, &player, &b).await).await;
    assert_eq!(status, 413, "{body}");
    assert_eq!(body["code"], "too_large");
    assert_eq!(body["reason"], "quota_exceeded");
    assert_eq!(body["tier"], "player");
    assert_eq!(body["limit_bytes"], 5 * GIB);
    assert_eq!(body["used_bytes"], 4 * GIB);
    assert!(body["message"].as_str().unwrap().contains("quota"));

    // Rostered (on a CSL match roster): 50 GiB stored, 20 GiB per 24 h.
    let admin = app.login_as(ADMIN, &[Role::Admin]).await;
    let (sid, secret) = app.register_server(&admin, "eu-1").await;
    let r = app
        .send_batch(
            sid,
            &secret,
            &batch(sid, vec![match_started(1, "m1", &[("a", "Alpha", &[P2])])]),
        )
        .await;
    assert_eq!(r.status(), 200, "{}", r.text().await.unwrap());
    for i in 0..5u8 {
        let c = register_clip(&app, &rostered, &sample_clip(20 + i, 4 * GIB)).await;
        let r = create_upload(&app, &rostered, &c).await;
        assert_eq!(r.status(), 200, "clip {i}: {}", r.text().await.unwrap());
    }
    let c = register_clip(&app, &rostered, &sample_clip(30, GIB)).await;
    let r = create_upload(&app, &rostered, &c).await;
    assert_eq!(r.status(), 429);
    let retry: u64 = r.headers()["retry-after"]
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    assert!(retry > 23 * 3600 && retry <= 24 * 3600, "{retry}");
    let (_, body) = json_of(r).await;
    assert_eq!(
        (
            body["code"].as_str(),
            body["reason"].as_str(),
            body["tier"].as_str()
        ),
        (
            Some("rate_limited"),
            Some("daily_upload_cap"),
            Some("rostered")
        )
    );
    assert_eq!(body["used_bytes"], 20 * GIB);

    // Staff: unlimited.
    for i in 0..3u8 {
        let c = register_clip(&app, &editor, &sample_clip(40 + i, 4 * GIB)).await;
        assert_eq!(create_upload(&app, &editor, &c).await.status(), 200);
    }
}

#[tokio::test]
async fn sec_023_concurrent_creates_cannot_overrun_the_quota() {
    let app = TestApp::spawn().await;
    let player = app.login(P1).await;
    let mut clips = vec![];
    for i in 0..4u8 {
        clips.push(register_clip(&app, &player, &sample_clip(50 + i, 2 * GIB)).await);
    }
    let results =
        futures_util::future::join_all(clips.iter().map(|c| create_upload(&app, &player, c))).await;
    let ok = results.iter().filter(|r| r.status() == 200).count();
    // 5 GiB player quota: at most two 2 GiB uploads fit.
    assert_eq!(
        ok,
        2,
        "{:?}",
        results.iter().map(|r| r.status()).collect::<Vec<_>>()
    );
}

// ------------------------------------------------------------------ thumbnails & admin

async fn uploaded_clip(app: &TestApp, s: &Session, seed: u8) -> ClipMetadata {
    let c = register_clip(app, s, &sample_clip(seed, 6 * MIB)).await;
    upload_clip(app, s, &c).await
}

#[tokio::test]
async fn thumbnail_upload_flow() {
    let app = TestApp::spawn().await;
    let owner = app.login(P1).await;
    let stranger = app.login(P2).await;
    let editor = app.login_as(EDITOR, &[Role::Editor]).await;
    let c = uploaded_clip(&app, &owner, 1).await;
    let path = format!("/v1/clips/{}/thumbnail", c.id);
    let req = |ct: &str, n: u64| json!({"content_type": ct, "size_bytes": n});

    assert_eq!(
        app.post_json(&owner, &path, &req("image/png", 100))
            .await
            .status(),
        400
    );
    assert_eq!(
        app.post_json(&owner, &path, &req("image/jpeg", 0))
            .await
            .status(),
        400
    );
    assert_eq!(
        app.post_json(&owner, &path, &req("image/jpeg", 524_289))
            .await
            .status(),
        413
    );
    assert_eq!(
        app.post_json(&stranger, &path, &req("image/jpeg", 200))
            .await
            .status(),
        404
    );
    let r = app
        .post_json(&owner, &path, &req("image/jpeg", 524_288))
        .await;
    assert_eq!(r.status(), 200);
    let url: DownloadUrl = r.json().await.unwrap();
    assert!(url.expires_at > now_ms() && url.expires_at <= now_ms() + 15 * 60_000 + 2_000);
    let key = format!("thumbs/{}/{}.jpg", owner.user_id, c.id);
    assert!(
        app.store
            .calls()
            .contains(&format!("presign_put:{key}:image/jpeg:524288:900")),
        "{:?}",
        app.store.calls()
    );

    let complete = format!("{path}/complete");
    assert_eq!(
        app.post_json(&owner, &complete, &json!({})).await.status(),
        409,
        "not uploaded yet"
    );
    // wrong stored type is discarded
    app.store.put_object_typed(&key, 1000, "text/html");
    assert_eq!(
        app.post_json(&owner, &complete, &json!({})).await.status(),
        400
    );
    assert!(!app.store.object_keys().contains(&key));

    app.store.put_object_typed(&key, 1000, "image/jpeg");
    // SEC-209: the stored bytes must really be a JPEG (JFIF/Exif header).
    app.store
        .set_object_head(&key, b"\xFF\xD8\xFF\xE0\x00\x10JFIF\x00\x01\x01");
    assert_eq!(
        app.post_json(&owner, &complete, &json!({})).await.status(),
        204
    );
    let item: AdminClipItem = app
        .get(&editor, &format!("/v1/admin/clips/{}", c.id))
        .await
        .json()
        .await
        .unwrap();
    let thumb = item.thumbnail_url.expect("thumbnail url");
    assert!(thumb.contains(&key), "{thumb}");
    // presigned for at most 10 minutes
    let ttl: u64 = url::Url::parse(&thumb)
        .unwrap()
        .query_pairs()
        .find(|(k, _)| k == "ttl")
        .map(|(_, v)| v.parse().unwrap())
        .unwrap();
    assert!(ttl <= 600);

    // deleting the clip removes the thumbnail object too
    assert_eq!(
        app.delete(&owner, &format!("/v1/clips/{}", c.id))
            .await
            .status(),
        204
    );
    assert!(!app.store.object_keys().contains(&key));
}

#[tokio::test]
async fn admin_clip_get_filters_and_editor_name() {
    let app = TestApp::spawn().await;
    let owner = app.login(P1).await;
    let editor = app.login_as(EDITOR, &[Role::Editor]).await;
    let admin = app.login_as(ADMIN, &[Role::Admin]).await;
    let c1 = uploaded_clip(&app, &owner, 1).await;
    let c2 = uploaded_clip(&app, &owner, 2).await;
    sqlx::query("UPDATE clips SET created_at = 1000 WHERE id = $1")
        .bind(c1.id.0)
        .execute(&app.db)
        .await
        .unwrap();
    sqlx::query("UPDATE clips SET created_at = 2000 WHERE id = $1")
        .bind(c2.id.0)
        .execute(&app.db)
        .await
        .unwrap();

    // GET /v1/admin/clips/{id}: editor+ only
    assert_eq!(
        app.get(&owner, &format!("/v1/admin/clips/{}", c1.id))
            .await
            .status(),
        403
    );
    assert_eq!(
        app.get(&editor, &format!("/v1/admin/clips/{}", ClipId::new()))
            .await
            .status(),
        404
    );
    let r = app
        .post_json(
            &admin,
            &format!("/v1/admin/clips/{}/assign", c1.id),
            &json!({"editor_user_id": editor.user_id}),
        )
        .await;
    assert_eq!(r.status(), 200);
    let item: AdminClipItem = app
        .get(&editor, &format!("/v1/admin/clips/{}", c1.id))
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(item.clip.id, c1.id);
    assert_eq!(item.assigned_editor, Some(editor.user_id));
    assert!(item.assigned_editor_name.is_some());
    assert_eq!(item.thumbnail_url, None);

    let ids = |p: Page<AdminClipItem>| p.items.iter().map(|i| i.clip.id).collect::<Vec<_>>();
    let q = |qs: &str| {
        let path = format!("/v1/admin/highlights?{qs}");
        let (app, editor) = (&app, &editor);
        async move { app.get(editor, &path).await }
    };
    assert_eq!(
        ids(q("created_from=1000").await.json().await.unwrap()),
        vec![c2.id, c1.id]
    );
    assert_eq!(
        ids(q("created_from=1001").await.json().await.unwrap()),
        vec![c2.id]
    );
    assert_eq!(
        ids(q("created_to=2000").await.json().await.unwrap()),
        vec![c1.id]
    );
    assert_eq!(
        ids(q("created_from=1000&created_to=2001")
            .await
            .json()
            .await
            .unwrap()),
        vec![c2.id, c1.id]
    );
    assert_eq!(q("created_from=5&created_to=1").await.status(), 400);
}

#[tokio::test]
async fn admin_collection_management() {
    let app = TestApp::spawn().await;
    let owner = app.login(P1).await;
    let editor = app.login_as(EDITOR, &[Role::Editor]).await;
    let clips = [
        uploaded_clip(&app, &owner, 1).await,
        uploaded_clip(&app, &owner, 2).await,
        uploaded_clip(&app, &owner, 3).await,
    ];
    let r = app
        .post_json(&editor, "/v1/admin/collections", &json!({"name": "Week 1"}))
        .await;
    let col: Collection = r.json().await.unwrap();
    for c in &clips {
        let r = app
            .post_json(
                &editor,
                &format!("/v1/admin/collections/{}/items", col.id),
                &json!({"clip_id": c.id}),
            )
            .await;
        assert_eq!(r.status(), 201);
    }
    let base = format!("/v1/admin/collections/{}", col.id);
    let send = |method: reqwest::Method, path: String, body: Option<Value>| {
        let mut req = app
            .client
            .request(method, app.url(&path))
            .bearer_auth(editor.bearer());
        if let Some(b) = body {
            req = req.json(&b);
        }
        req.send()
    };

    // PATCH
    let r = send(
        reqwest::Method::PATCH,
        base.clone(),
        Some(json!({"name": "  Week 1 best  ", "description": "top plays"})),
    )
    .await
    .unwrap();
    assert_eq!(r.status(), 200);
    let updated: Collection = r.json().await.unwrap();
    assert_eq!(
        (
            updated.name.as_str(),
            updated.description.as_deref(),
            updated.item_count
        ),
        ("Week 1 best", Some("top plays"), 3)
    );
    let r = send(
        reqwest::Method::PATCH,
        base.clone(),
        Some(json!({"description": ""})),
    )
    .await
    .unwrap();
    let cleared: Collection = r.json().await.unwrap();
    assert_eq!(
        (cleared.name.as_str(), cleared.description),
        ("Week 1 best", None)
    );
    let r = send(
        reqwest::Method::PATCH,
        base.clone(),
        Some(json!({"name": ""})),
    )
    .await
    .unwrap();
    assert_eq!(r.status(), 400);
    let r = send(
        reqwest::Method::PATCH,
        format!("/v1/admin/collections/{}", Uuid::new_v4()),
        Some(json!({"name": "x"})),
    )
    .await
    .unwrap();
    assert_eq!(r.status(), 404);

    // PUT reorder: must be a permutation
    let order = |d: &CollectionDetail| d.items.iter().map(|i| i.clip.id).collect::<Vec<_>>();
    let items = format!("{base}/items");
    for bad in [
        json!({"clip_ids": [clips[0].id, clips[1].id]}),
        json!({"clip_ids": [clips[0].id, clips[1].id, clips[1].id]}),
        json!({"clip_ids": [clips[0].id, clips[1].id, ClipId::new()]}),
    ] {
        let r = send(reqwest::Method::PUT, items.clone(), Some(bad.clone()))
            .await
            .unwrap();
        assert_eq!(r.status(), 400, "{bad}");
    }
    let r = send(
        reqwest::Method::PUT,
        items.clone(),
        Some(json!({"clip_ids": [clips[2].id, clips[0].id, clips[1].id]})),
    )
    .await
    .unwrap();
    assert_eq!(r.status(), 200);
    let detail: CollectionDetail = r.json().await.unwrap();
    assert_eq!(order(&detail), vec![clips[2].id, clips[0].id, clips[1].id]);

    // DELETE item: order of the rest is kept, positions compacted
    let r = send(
        reqwest::Method::DELETE,
        format!("{items}/{}", clips[0].id),
        None,
    )
    .await
    .unwrap();
    assert_eq!(r.status(), 204);
    let r = send(
        reqwest::Method::DELETE,
        format!("{items}/{}", clips[0].id),
        None,
    )
    .await
    .unwrap();
    assert_eq!(r.status(), 404);
    let detail: CollectionDetail = app.get(&editor, &base).await.json().await.unwrap();
    assert_eq!(order(&detail), vec![clips[2].id, clips[1].id]);
    let positions: Vec<i32> = sqlx::query_scalar(
        "SELECT position FROM collection_items WHERE collection_id = $1 ORDER BY position",
    )
    .bind(col.id)
    .fetch_all(&app.db)
    .await
    .unwrap();
    assert_eq!(positions, vec![0, 1]);

    // players cannot touch collections
    let r = app
        .client
        .delete(app.url(&base))
        .bearer_auth(owner.bearer())
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 403);
    // DELETE collection
    assert_eq!(
        send(reqwest::Method::DELETE, base.clone(), None)
            .await
            .unwrap()
            .status(),
        204
    );
    assert_eq!(app.get(&editor, &base).await.status(), 404);
    let audited: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM audit_log WHERE action IN
           ('collection.update', 'collection.reorder', 'collection.remove_item', 'collection.delete')",
    )
    .fetch_one(&app.db)
    .await
    .unwrap();
    assert_eq!(audited, 5);
    // the clips themselves are untouched
    assert_eq!(
        app.get(&owner, &format!("/v1/clips/{}", clips[0].id))
            .await
            .status(),
        200
    );
}

// ------------------------------------------------------------------ SEC-009

#[tokio::test]
async fn sec_009_export_and_delete_account() {
    let app = TestApp::spawn().await;
    let admin = app.login_as(ADMIN, &[Role::Admin]).await;
    let user = app.login(P1).await;
    let second_device = app.login(P1).await;
    let c = uploaded_clip(&app, &user, 1).await;
    let thumb = format!("thumbs/{}/{}.jpg", user.user_id, c.id);
    app.store.put_object_typed(&thumb, 100, "image/jpeg");
    // an editor action that names the user, and the user's own audited actions
    let r = app
        .post_json(
            &admin,
            &format!("/v1/admin/users/{}/roles", user.user_id),
            &json!({"roles": []}),
        )
        .await;
    assert_eq!(r.status(), 200);
    let user = app.login(P1).await;

    // export
    let r = app.get(&user, "/v1/me/export").await;
    assert_eq!(r.status(), 200);
    assert!(
        r.headers()["content-disposition"]
            .to_str()
            .unwrap()
            .starts_with("attachment")
    );
    let export: AccountExport = r.json().await.unwrap();
    assert_eq!(export.profile.user_id, user.user_id);
    assert_eq!(export.profile.steam_id.0, P1);
    assert_eq!(export.clips.len(), 1);
    assert_eq!(export.clips[0].id, c.id);
    assert!(export.sessions.len() >= 3);
    assert_eq!(export.sessions.iter().filter(|s| s.current).count(), 1);
    assert!(export.clips[0].local_path.is_none());
    let _ = second_device;

    // the last admin cannot delete their account
    assert_eq!(app.delete(&admin, "/v1/me").await.status(), 409);

    // delete
    let objects_before = app.store.object_keys();
    assert!(
        objects_before
            .iter()
            .any(|k| k.contains(&user.user_id.to_string()))
    );
    assert_eq!(app.delete(&user, "/v1/me").await.status(), 204);
    assert_eq!(app.get(&user, "/v1/me").await.status(), 401);
    let rows: i64 = sqlx::query_scalar(
        "SELECT (SELECT count(*) FROM users WHERE steam_id = $1)
              + (SELECT count(*) FROM clips WHERE id = $2)
              + (SELECT count(*) FROM token_families f WHERE NOT EXISTS
                   (SELECT 1 FROM users u WHERE u.id = f.user_id))",
    )
    .bind(P1 as i64)
    .bind(c.id.0)
    .fetch_one(&app.db)
    .await
    .unwrap();
    assert_eq!(rows, 0);
    assert!(
        !app.store
            .object_keys()
            .iter()
            .any(|k| k.contains(&user.user_id.to_string())),
        "{:?}",
        app.store.object_keys()
    );
    let queued: i64 = sqlx::query_scalar("SELECT count(*) FROM pending_object_deletions")
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert_eq!(queued, 0);
    // audit trail no longer identifies the user
    let uid = user.user_id.to_string();
    let leaks: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM audit_log
         WHERE actor_user_id = $1 OR target_id = $2 OR details::text LIKE '%' || $2 || '%'",
    )
    .bind(user.user_id.0)
    .bind(&uid)
    .fetch_one(&app.db)
    .await
    .unwrap();
    assert_eq!(leaks, 0);
    let anon: Option<String> =
        sqlx::query_scalar("SELECT ip FROM audit_log WHERE action = 'account.delete'")
            .fetch_one(&app.db)
            .await
            .unwrap();
    assert_eq!(anon, None);
    // signing in again creates a brand-new account
    let again = app.login(P1).await;
    assert_ne!(again.user_id, user.user_id);
}

#[tokio::test]
async fn sec_009_failed_object_deletes_are_retried_and_retention_applies() {
    let app = TestApp::spawn().await;
    // queued keys are deleted by the maintenance hook
    app.store.put_object("clips/x/y.mp4", 10);
    sqlx::query(
        "INSERT INTO pending_object_deletions (object_key, reason, created_at)
         VALUES ('clips/x/y.mp4', 'test', 0), ('thumbs/x/gone.jpg', 'test', 0)",
    )
    .execute(&app.db)
    .await
    .unwrap();
    let n = csl_api::account::process_pending_deletions(&app.state, 10)
        .await
        .unwrap();
    assert_eq!(n, 2);
    assert!(app.store.object_keys().is_empty());

    // retention
    let user = app.login(P1).await;
    let old = now_ms() - 400 * 24 * 3600 * 1000;
    let mid = now_ms() - 100 * 24 * 3600 * 1000;
    sqlx::query(
        "INSERT INTO audit_log (at, action, ip, details) VALUES
           ($1, 'clip.review', '1.2.3.4', '{}'), ($2, 'auth.login', '1.2.3.4', '{}'),
           ($2, 'clip.review', '1.2.3.4', '{}')",
    )
    .bind(old)
    .bind(mid)
    .execute(&app.db)
    .await
    .unwrap();
    let kept = uploaded_clip(&app, &user, 1).await;
    let expired = uploaded_clip(&app, &user, 2).await;
    sqlx::query("UPDATE clips SET uploaded_at = $1")
        .bind(mid)
        .execute(&app.db)
        .await
        .unwrap();
    // the bucket lifecycle removed one object
    let key: String = sqlx::query_scalar("SELECT object_key FROM clips WHERE id = $1")
        .bind(expired.id.0)
        .fetch_one(&app.db)
        .await
        .unwrap();
    app.state.store.delete(&key).await.unwrap();

    let rep = csl_api::account::retention_tick(
        &app.state,
        &csl_api::account::RetentionPolicy::default(),
        1000,
    )
    .await
    .unwrap();
    assert_eq!(rep.audit_rows, 2, "{rep:?}");
    assert_eq!(rep.expired_clips, 1);
    let left: Vec<String> = sqlx::query_scalar("SELECT action FROM audit_log WHERE at <= $1")
        .bind(mid)
        .fetch_all(&app.db)
        .await
        .unwrap();
    assert_eq!(left, vec!["clip.review".to_owned()]);
    assert_eq!(
        app.get(&user, &format!("/v1/clips/{}", kept.id))
            .await
            .status(),
        200
    );
    assert_eq!(
        app.get(&user, &format!("/v1/clips/{}", expired.id))
            .await
            .status(),
        404
    );
    let _ = UserId(Uuid::nil());
}
