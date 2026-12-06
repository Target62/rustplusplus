mod common;

use common::*;
use csl_contracts::api::{
    ApiError, DeviceTokenResponse, Me, RefreshRequest, Role, ServerTime, TokenPair,
};
use std::sync::atomic::Ordering;

const STEAM_A: u64 = 76561198000000001;
const STEAM_B: u64 = 76561198000000002;

async fn error_code(r: reqwest::Response) -> (u16, ApiError) {
    let s = r.status().as_u16();
    (s, r.json().await.unwrap())
}

#[tokio::test]
async fn health_and_time_are_public() {
    let app = TestApp::spawn().await;
    let r = app.client.get(app.url("/health")).send().await.unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(r.json::<serde_json::Value>().await.unwrap()["status"], "ok");
    let t: ServerTime = app
        .client
        .get(app.url("/v1/time"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!((t.server_time_ms - now_ms()).abs() < 5_000);
    // unknown routes use the uniform error body
    let (status, e) = error_code(app.client.get(app.url("/v1/nope")).send().await.unwrap()).await;
    assert_eq!((status, e.code.as_str()), (404, "not_found"));
}

#[tokio::test]
async fn device_login_end_to_end_and_me() {
    let app = TestApp::spawn().await;
    let s = app.login(STEAM_A).await;
    let me: Me = app.get(&s, "/v1/me").await.json().await.unwrap();
    assert_eq!(me.steam_id.0, STEAM_A);
    assert_eq!(me.roles, vec![Role::Player]);
    assert_eq!(me.display_name, format!("Player {STEAM_A}"));
    assert_eq!(app.steam.check_calls.load(Ordering::SeqCst), 1);
    // Steam was asked to verify with check_authentication carrying the assertion fields
    let form = app.steam.last_form.lock().unwrap().clone().unwrap();
    assert_eq!(form["openid.mode"], "check_authentication");
    assert_eq!(
        form["openid.claimed_id"],
        format!("https://steamcommunity.com/openid/id/{STEAM_A}")
    );

    // same user logging in again keeps the identity
    let s2 = app.login(STEAM_A).await;
    assert_eq!(s2.user_id, s.user_id);
    // access token lifetime ~15 minutes
    let ttl = s.tokens.access_expires_at - now_ms();
    assert!((14 * 60_000..=15 * 60_000 + 5_000).contains(&ttl), "{ttl}");
    // tokens are stored hashed
    let n: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM access_tokens WHERE token_hash = convert_to($1, 'UTF8')",
    )
    .bind(&s.tokens.access_token)
    .fetch_one(&app.db)
    .await
    .unwrap();
    assert_eq!(n, 0);
}

#[tokio::test]
async fn steam_profile_is_fetched_when_key_configured() {
    let app = TestApp::spawn_with(|c| c.steam_api_key = Some("test-steam-key".into())).await;
    let s = app.login(STEAM_B).await;
    let me: Me = app.get(&s, "/v1/me").await.json().await.unwrap();
    assert_eq!(me.display_name, "Steam Persona 0002");
    assert_eq!(
        me.avatar_url.as_deref(),
        Some("https://avatars.example.com/a.jpg")
    );
}

#[tokio::test]
async fn wrong_steam_api_key_falls_back_without_failing_login() {
    let app = TestApp::spawn_with(|c| c.steam_api_key = Some("wrong".into())).await;
    let s = app.login(STEAM_B).await;
    let me: Me = app.get(&s, "/v1/me").await.json().await.unwrap();
    assert_eq!(me.display_name, format!("Player {STEAM_B}"));
}

#[tokio::test]
async fn bootstrap_admin_gets_admin_role() {
    let app = TestApp::spawn_with(|c| c.bootstrap_admin_steam_ids = vec![STEAM_A]).await;
    let s = app.login(STEAM_A).await;
    let me: Me = app.get(&s, "/v1/me").await.json().await.unwrap();
    assert!(me.roles.contains(&Role::Admin));
    let other = app.login(STEAM_B).await;
    let me: Me = app.get(&other, "/v1/me").await.json().await.unwrap();
    assert_eq!(me.roles, vec![Role::Player]);
}

#[tokio::test]
async fn confirmation_page_shows_user_code() {
    let app = TestApp::spawn().await;
    let start: csl_contracts::api::DeviceAuthStart = app
        .client
        .post(app.url("/v1/auth/device"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(start.verification_url.starts_with(&app.base));
    assert_eq!(start.poll_interval_s, 5);
    assert_eq!(start.expires_in_s, 600);
    let page = app
        .client
        .get(&start.verification_url)
        .send()
        .await
        .unwrap();
    assert_eq!(page.status(), 200);
    assert!(
        page.headers()["content-security-policy"]
            .to_str()
            .unwrap()
            .contains("default-src 'none'")
    );
    let html = page.text().await.unwrap();
    assert!(html.contains(&start.user_code) && html.contains("Continue with Steam"));
    // lowercase input is normalised
    let r = app
        .client
        .get(app.url(&format!(
            "/auth/steam/start?user_code={}",
            start.user_code.to_lowercase()
        )))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let r = app
        .client
        .get(app.url("/auth/steam/start?user_code=NOPE"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 400);
    let r = app
        .client
        .get(app.url("/auth/steam/start?user_code=BCDF-GHJK"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 404);
}

/// Every invalid assertion must be rejected and must leave the device request pending.
async fn assert_rejected(app: &TestApp, start: &csl_contracts::api::DeviceAuthStart, url: String) {
    let r = app.callback(url).await;
    assert!(r.status().is_client_error(), "got {}", r.status());
    let polled: DeviceTokenResponse = app
        .poll_token(&start.device_code)
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(polled, DeviceTokenResponse::Pending);
}

#[tokio::test]
async fn forged_or_invalid_assertions_are_rejected() {
    let app = TestApp::spawn().await;
    // each case gets a fresh device request
    let case = |mutate: fn(&mut Vec<(String, String)>)| {
        let app = &app;
        async move {
            let (start, return_to) = app.begin_login().await;
            let mut params = app.assertion_params(&return_to, STEAM_A);
            mutate(&mut params);
            let url = app.callback_url(&return_to, &params);
            assert_rejected(app, &start, url).await;
        }
    };
    fn set(p: &mut [(String, String)], k: &str, v: &str) {
        for e in p.iter_mut() {
            if e.0 == k {
                e.1 = v.into();
            }
        }
    }
    case(|p| {
        set(
            p,
            "openid.op_endpoint",
            "https://evil.example.com/openid/login",
        )
    })
    .await;
    case(|p| set(p, "openid.return_to", "http://evil.example.com/cb")).await;
    case(|p| {
        set(
            p,
            "openid.claimed_id",
            "https://steamcommunity.com/openid/id/123",
        )
    })
    .await;
    case(|p| {
        set(
            p,
            "openid.claimed_id",
            "https://evil.com/openid/id/76561198000000001",
        );
        set(
            p,
            "openid.identity",
            "https://evil.com/openid/id/76561198000000001",
        );
    })
    .await;
    // identity differs from claimed_id
    case(|p| {
        set(
            p,
            "openid.identity",
            "https://steamcommunity.com/openid/id/76561198000000009",
        )
    })
    .await;
    case(|p| set(p, "openid.mode", "cancel")).await;
    case(|p| set(p, "openid.ns", "http://openid.net/signon/1.1")).await;
    // return_to not covered by the signature
    case(|p| {
        set(
            p,
            "openid.signed",
            "signed,op_endpoint,claimed_id,identity,response_nonce,assoc_handle",
        )
    })
    .await;
    case(|p| p.retain(|(k, _)| k != "openid.sig")).await;
    // stale nonce
    case(|p| {
        let n = nonce_at(now_s() - 3_600);
        set(p, "openid.response_nonce", &n);
    })
    .await;
    case(|p| set(p, "openid.response_nonce", "garbage")).await;
    // none of the locally-invalid assertions reached Steam
    assert_eq!(app.steam.check_calls.load(Ordering::SeqCst), 0);

    // Steam itself says the signature is invalid
    app.steam.respond_valid.store(false, Ordering::SeqCst);
    let (start, return_to) = app.begin_login().await;
    let params = app.assertion_params(&return_to, STEAM_A);
    assert_rejected(&app, &start, app.callback_url(&return_to, &params)).await;
    assert_eq!(app.steam.check_calls.load(Ordering::SeqCst), 1);
    let users: i64 = sqlx::query_scalar("SELECT count(*) FROM users")
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert_eq!(users, 0, "no user may be created from a rejected assertion");
}

#[tokio::test]
async fn callback_with_wrong_state_or_code_is_rejected() {
    let app = TestApp::spawn().await;
    let (start, return_to) = app.begin_login().await;
    // an attacker-chosen state cannot be bound to this request (even from the right browser)
    let real_state = url::Url::parse(&return_to)
        .unwrap()
        .query_pairs()
        .find(|(k, _)| k == "state")
        .unwrap()
        .1
        .into_owned();
    let forged_return = return_to.replace("state=", "state=x");
    let cookie = app.login_cookies.lock().unwrap()[&real_state].clone();
    app.login_cookies
        .lock()
        .unwrap()
        .insert(format!("x{real_state}"), cookie);
    let params = app.assertion_params(&forged_return, STEAM_A);
    assert_rejected(&app, &start, app.callback_url(&forged_return, &params)).await;
    // missing state / code
    let r = app
        .client
        .get(app.url("/auth/steam/callback"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 400);
}

#[tokio::test]
async fn openid_nonce_replay_is_rejected() {
    let app = TestApp::spawn().await;
    let nonce = fresh_nonce();
    let (start1, rt1) = app.begin_login().await;
    let (start2, rt2) = app.begin_login().await;
    let mut p1 = app.assertion_params(&rt1, STEAM_A);
    let mut p2 = app.assertion_params(&rt2, STEAM_A);
    for p in [&mut p1, &mut p2] {
        for e in p.iter_mut() {
            if e.0 == "openid.response_nonce" {
                e.1 = nonce.clone();
            }
        }
    }
    let r = app.callback(app.callback_url(&rt1, &p1)).await;
    assert_eq!(r.status(), 200);
    assert_rejected(&app, &start2, app.callback_url(&rt2, &p2)).await;
    // the first login still completes
    let done: DeviceTokenResponse = app
        .poll_token(&start1.device_code)
        .await
        .json()
        .await
        .unwrap();
    assert!(matches!(done, DeviceTokenResponse::Complete { .. }));
    // and is single use
    let again: DeviceTokenResponse = app
        .poll_token(&start1.device_code)
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(again, DeviceTokenResponse::Expired);
}

#[tokio::test]
async fn device_poll_is_rate_limited_with_slow_down() {
    let app = TestApp::spawn().await;
    let (start, _) = app.begin_login().await;
    let first = app.poll_token(&start.device_code).await;
    assert_eq!(first.status(), 200);
    assert_eq!(
        first.json::<DeviceTokenResponse>().await.unwrap(),
        DeviceTokenResponse::Pending
    );
    let fast = app.poll_token(&start.device_code).await;
    assert_eq!(fast.status(), 200);
    assert_eq!(
        fast.json::<DeviceTokenResponse>().await.unwrap(),
        DeviceTokenResponse::SlowDown { interval_s: 10 }
    );
    // the interval was increased
    let interval: i32 =
        sqlx::query_scalar("SELECT poll_interval_s FROM device_auth_requests LIMIT 1")
            .fetch_one(&app.db)
            .await
            .unwrap();
    assert_eq!(interval, 10);
}

#[tokio::test]
async fn device_denied_expired_and_unknown() {
    let app = TestApp::spawn().await;
    let start: csl_contracts::api::DeviceAuthStart = app
        .client
        .post(app.url("/v1/auth/device"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    // SEC-012: a GET only shows the page; cancelling is a CSRF-protected POST.
    let r = app
        .client
        .get(app.url(&format!("/auth/steam/deny?user_code={}", start.user_code)))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let d: DeviceTokenResponse = app
        .poll_token(&start.device_code)
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(d, DeviceTokenResponse::Pending);
    let page = app.open_confirm_page(&start.verification_url, None).await;
    let r = app
        .post_form(
            "/auth/steam/deny",
            &[
                ("user_code", &start.user_code),
                ("csrf", page.csrf.as_deref().unwrap()),
            ],
            &[("__Host-csl_csrf", page.csrf_cookie.as_deref().unwrap())],
        )
        .await;
    assert_eq!(r.status(), 200);
    let d: DeviceTokenResponse = app
        .poll_token(&start.device_code)
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(d, DeviceTokenResponse::Denied);

    let start: csl_contracts::api::DeviceAuthStart = app
        .client
        .post(app.url("/v1/auth/device"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    sqlx::query("UPDATE device_auth_requests SET expires_at = 1 WHERE user_code = $1")
        .bind(&start.user_code)
        .execute(&app.db)
        .await
        .unwrap();
    let d: DeviceTokenResponse = app
        .poll_token(&start.device_code)
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(d, DeviceTokenResponse::Expired);
    let r = app
        .client
        .get(&start.verification_url)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 404);

    let d: DeviceTokenResponse = app.poll_token("nonsense").await.json().await.unwrap();
    assert_eq!(d, DeviceTokenResponse::Expired);
}

#[tokio::test]
async fn refresh_rotates_and_detects_reuse() {
    let app = TestApp::spawn().await;
    let s = app.login(STEAM_A).await;
    let old_refresh = s.tokens.refresh_token.clone();

    let r = app
        .client
        .post(app.url("/v1/auth/refresh"))
        .json(&RefreshRequest {
            refresh_token: old_refresh.clone(),
        })
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let rotated: TokenPair = r.json().await.unwrap();
    assert_ne!(rotated.refresh_token, old_refresh);
    assert_ne!(rotated.access_token, s.tokens.access_token);

    // the new access token works
    let me = app
        .client
        .get(app.url("/v1/me"))
        .bearer_auth(&rotated.access_token)
        .send()
        .await
        .unwrap();
    assert_eq!(me.status(), 200);

    // replaying the old refresh token = theft signal: 401 and the whole family is revoked
    let r = app
        .client
        .post(app.url("/v1/auth/refresh"))
        .json(&RefreshRequest {
            refresh_token: old_refresh,
        })
        .send()
        .await
        .unwrap();
    let (status, e) = error_code(r).await;
    assert_eq!((status, e.code.as_str()), (401, "unauthorized"));
    let me = app
        .client
        .get(app.url("/v1/me"))
        .bearer_auth(&rotated.access_token)
        .send()
        .await
        .unwrap();
    assert_eq!(
        me.status(),
        401,
        "access tokens of the family must be revoked"
    );
    let r = app
        .client
        .post(app.url("/v1/auth/refresh"))
        .json(&RefreshRequest {
            refresh_token: rotated.refresh_token,
        })
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401, "the legitimate descendant is revoked too");

    // audited
    let n: i64 =
        sqlx::query_scalar("SELECT count(*) FROM audit_log WHERE action = 'auth.refresh_reuse'")
            .fetch_one(&app.db)
            .await
            .unwrap();
    assert_eq!(n, 1);
    // other families of the same user are unaffected
    let s2 = app.login(STEAM_A).await;
    assert_eq!(app.get(&s2, "/v1/me").await.status(), 200);
}

#[tokio::test]
async fn refresh_rejects_garbage_and_expired() {
    let app = TestApp::spawn().await;
    let r = app
        .client
        .post(app.url("/v1/auth/refresh"))
        .json(&RefreshRequest {
            refresh_token: "nope".into(),
        })
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401);
    let s = app.login(STEAM_A).await;
    sqlx::query("UPDATE refresh_tokens SET expires_at = 1")
        .execute(&app.db)
        .await
        .unwrap();
    let r = app
        .client
        .post(app.url("/v1/auth/refresh"))
        .json(&RefreshRequest {
            refresh_token: s.tokens.refresh_token,
        })
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401);
    let r = app
        .client
        .post(app.url("/v1/auth/refresh"))
        .body("{")
        .header("content-type", "application/json")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 400);
}

#[tokio::test]
async fn logout_revokes_family() {
    let app = TestApp::spawn().await;
    let s = app.login(STEAM_A).await;
    let other = app.login(STEAM_A).await;
    let r = app
        .post_json(&s, "/v1/auth/logout", &serde_json::json!({}))
        .await;
    assert_eq!(r.status(), 204);
    assert_eq!(app.get(&s, "/v1/me").await.status(), 401);
    let r = app
        .client
        .post(app.url("/v1/auth/refresh"))
        .json(&RefreshRequest {
            refresh_token: s.tokens.refresh_token.clone(),
        })
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401);
    assert_eq!(app.get(&other, "/v1/me").await.status(), 200);
}

#[tokio::test]
async fn missing_malformed_or_expired_bearer_is_401() {
    let app = TestApp::spawn().await;
    let s = app.login(STEAM_A).await;
    for auth in [
        None,
        Some("Bearer nope"),
        Some("Basic abc"),
        Some("Bearer "),
    ] {
        let mut req = app.client.get(app.url("/v1/me"));
        if let Some(a) = auth {
            req = req.header("authorization", a);
        }
        let (status, e) = error_code(req.send().await.unwrap()).await;
        assert_eq!((status, e.code.as_str()), (401, "unauthorized"), "{auth:?}");
    }
    sqlx::query("UPDATE access_tokens SET expires_at = 1")
        .execute(&app.db)
        .await
        .unwrap();
    assert_eq!(app.get(&s, "/v1/me").await.status(), 401);
}

#[tokio::test]
async fn public_auth_endpoints_are_rate_limited_per_ip() {
    let app = TestApp::spawn_with(|c| c.rl_auth_ip_per_min = 3).await;
    for _ in 0..3 {
        assert_eq!(
            app.client
                .post(app.url("/v1/auth/device"))
                .send()
                .await
                .unwrap()
                .status(),
            200
        );
    }
    let r = app
        .client
        .post(app.url("/v1/auth/device"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 429);
    assert!(r.headers().contains_key("retry-after"));
    assert_eq!(r.json::<ApiError>().await.unwrap().code, "rate_limited");
}

#[tokio::test]
async fn auth_events_are_audited_without_secrets() {
    let app = TestApp::spawn().await;
    let s = app.login(STEAM_A).await;
    let rows: Vec<(String, serde_json::Value)> =
        sqlx::query_as("SELECT action, details FROM audit_log ORDER BY id")
            .fetch_all(&app.db)
            .await
            .unwrap();
    let actions: Vec<&str> = rows.iter().map(|r| r.0.as_str()).collect();
    assert!(actions.contains(&"auth.steam_verified") && actions.contains(&"auth.login"));
    let dump = serde_json::to_string(&rows).unwrap();
    assert!(!dump.contains(&s.tokens.access_token) && !dump.contains(&s.tokens.refresh_token));
}
