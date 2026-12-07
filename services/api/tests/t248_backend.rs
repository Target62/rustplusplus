//! T2.48 / ADR-0017 present-day fixes: D17-04 (i) fresh family read after the token row lock,
//! D17-11 `Cache-Control: no-store` on token responses.

mod common;

use common::*;
use csl_contracts::api::{RefreshRequest, Role};
use std::time::Duration;

const STEAM_A: u64 = 76561198000000481;

fn assert_no_store(r: &reqwest::Response, what: &str) {
    assert_eq!(r.headers()["cache-control"], "no-store", "{what}");
    assert_eq!(r.headers()["pragma"], "no-cache", "{what}");
}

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

/// Wait until some backend is blocked on a lock in this test's database.
async fn wait_for_lock_waiter(app: &TestApp) {
    for _ in 0..100 {
        let n: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity
             WHERE datname = current_database() AND wait_event_type = 'Lock'",
        )
        .fetch_one(&app.db)
        .await
        .unwrap();
        if n > 0 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("no refresh request ever blocked on the token row lock");
}

/// D17-04 (i): a refresh that waits on the token row lock must see the family revoked by the
/// transaction it waited for, and must not issue a new pair.
#[tokio::test]
async fn refresh_waiting_on_token_lock_sees_family_revoked_meanwhile() {
    let app = TestApp::spawn().await;
    let s = app.login(STEAM_A).await;
    let rt = s.tokens.refresh_token.clone();
    let family: uuid::Uuid = sqlx::query_scalar("SELECT family_id FROM refresh_tokens")
        .fetch_one(&app.db)
        .await
        .unwrap();

    // Connection 1: hold the token row lock and revoke the family, not yet committed.
    let mut tx = app.db.begin().await.unwrap();
    sqlx::query("SELECT id FROM refresh_tokens WHERE family_id = $1 FOR UPDATE")
        .bind(family)
        .fetch_all(&mut *tx)
        .await
        .unwrap();
    sqlx::query("UPDATE token_families SET revoked_at = $2, revoked_reason = 'test' WHERE id = $1")
        .bind(family)
        .bind(now_ms())
        .execute(&mut *tx)
        .await
        .unwrap();

    // Connection 2: the refresh blocks on the token row.
    let waiter = {
        let client = app.client.clone();
        let url = app.url("/v1/auth/refresh");
        tokio::spawn(async move {
            client
                .post(url)
                .json(&RefreshRequest { refresh_token: rt })
                .send()
                .await
                .unwrap()
        })
    };
    wait_for_lock_waiter(&app).await;
    tx.commit().await.unwrap();

    let r = waiter.await.unwrap();
    assert_eq!(r.status(), 401, "revoked family must not rotate");
    assert_no_store(&r, "refresh 401");
    let refresh_rows: i64 = sqlx::query_scalar("SELECT count(*) FROM refresh_tokens")
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert_eq!(refresh_rows, 1, "no new refresh token issued");
}

#[tokio::test]
async fn token_responses_are_no_store() {
    let app = TestApp::spawn().await;

    // device start (carries the device code) and device token (pending, then complete)
    let r = app
        .client
        .post(app.url("/v1/auth/device"))
        .send()
        .await
        .unwrap();
    assert_no_store(&r, "device start");

    let (start, return_to) = app.begin_login().await;
    let r = app.poll_token(&start.device_code).await;
    assert_no_store(&r, "device token pending");
    let params = app.assertion_params(&return_to, STEAM_A);
    let cb = app.callback(app.callback_url(&return_to, &params)).await;
    assert_eq!(cb.status(), 200);
    // Steam sign-in completion returns an HTML page, never tokens.
    let ct = cb.headers()["content-type"].to_str().unwrap().to_owned();
    assert!(ct.starts_with("text/html"), "{ct}");
    let r = app.poll_token(&start.device_code).await;
    assert_eq!(r.status(), 200);
    assert_no_store(&r, "device token complete");
    let body = r.text().await.unwrap();
    assert!(body.contains("refresh_token"), "{body}");
    // consumed / unknown codes too
    let r = app.poll_token(&start.device_code).await;
    assert_no_store(&r, "device token consumed");
    let r = app.poll_token("nonsense").await;
    assert_no_store(&r, "device token unknown");

    // refresh: 200, 401 (reuse), 401 (unknown)
    let s = app.login(STEAM_A + 1).await;
    let r = refresh(&app, &s.tokens.refresh_token).await;
    assert_eq!(r.status(), 200);
    assert_no_store(&r, "refresh 200");
    let r = refresh(&app, &s.tokens.refresh_token).await;
    assert_eq!(r.status(), 401);
    assert_no_store(&r, "refresh reuse 401");
    let r = refresh(&app, "bogus").await;
    assert_eq!(r.status(), 401);
    assert_no_store(&r, "refresh unknown 401");

    // server secrets: create and rotate
    let admin = app.login_as(STEAM_A + 2, &[Role::Admin]).await;
    let r = app
        .post_json(
            &admin,
            "/v1/admin/servers",
            &serde_json::json!({ "name": "s", "region": "eu" }),
        )
        .await;
    assert_eq!(r.status(), 201);
    assert_no_store(&r, "server register");
    let id = r.json::<serde_json::Value>().await.unwrap()["server_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let r = app
        .post_json(
            &admin,
            &format!("/v1/admin/servers/{id}/rotate"),
            &serde_json::json!({}),
        )
        .await;
    assert_eq!(r.status(), 200);
    assert_no_store(&r, "server rotate");
}
