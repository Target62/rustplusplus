//! T2.55 / ADR-0017 (F-54): the idempotent refresh retry window, its nine reuse reasons, the
//! lock order and erasure (`SKIP LOCKED`) under concurrency, and the secrecy rules.
//!
//! Client addresses come from `X-Forwarded-For` (`trust_proxy`, one trusted hop), so tests can use
//! real global unicast addresses and exercise the arming rule; `PUBLIC_IP` / `OTHER_IP` are
//! global unicast, `10.0.0.5` is not.

mod common;

use common::*;
use csl_api::auth::{
    RefreshOutcome, ReuseReason, revoke_family, revoke_family_in, revoke_user_families,
    rotate_refresh,
};
use csl_api::crypto::hash_token;
use csl_contracts::api::{RefreshRequest, TokenPair};
use csl_contracts::realtime::{GoodbyeReason, ServerMessage};
use futures_util::StreamExt;
use rand::Rng;
use sqlx::Row;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use uuid::Uuid;

const STEAM: u64 = 76561198000000551;
const PUBLIC_IP: &str = "8.8.8.8";
const OTHER_IP: &str = "1.1.1.1";

async fn window_app() -> TestApp {
    TestApp::spawn_with(|c| {
        c.refresh_grace_s = 30;
        c.trust_proxy = true;
    })
    .await
}

/// Window on, and any address (incl. loopback) arms it; for tests that call `rotate_refresh`
/// directly with "127.0.0.1".
async fn local_window_app() -> TestApp {
    TestApp::spawn_with(|c| {
        c.refresh_grace_s = 30;
        c.refresh_grace_allow_local_ip = true;
    })
    .await
}

async fn refresh_from(app: &TestApp, token: &str, ip: &str) -> reqwest::Response {
    app.client
        .post(app.url("/v1/auth/refresh"))
        .header("x-forwarded-for", ip)
        .json(&RefreshRequest {
            refresh_token: token.into(),
        })
        .send()
        .await
        .unwrap()
}

async fn rotate_ok(app: &TestApp, token: &str, ip: &str) -> TokenPair {
    let r = refresh_from(app, token, ip).await;
    assert_eq!(r.status(), 200);
    r.json().await.unwrap()
}

async fn family_of(app: &TestApp, refresh: &str) -> Uuid {
    sqlx::query_scalar("SELECT family_id FROM refresh_tokens WHERE token_hash = $1")
        .bind(hash_token(refresh))
        .fetch_one(&app.db)
        .await
        .unwrap()
}

async fn nonce_rows(app: &TestApp, family: Uuid) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM refresh_tokens WHERE family_id = $1
           AND (successor_nonce IS NOT NULL OR successor_key_epoch IS NOT NULL
                OR used_ip_mac IS NOT NULL)",
    )
    .bind(family)
    .fetch_one(&app.db)
    .await
    .unwrap()
}

async fn count(app: &TestApp, sql: &str) -> i64 {
    sqlx::query_scalar(sql).fetch_one(&app.db).await.unwrap()
}

async fn audit_count(app: &TestApp, action: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM audit_log WHERE action = $1")
        .bind(action)
        .fetch_one(&app.db)
        .await
        .unwrap()
}

async fn reuse_reasons(app: &TestApp) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT details->>'reason' FROM audit_log WHERE action = 'auth.refresh_reuse' ORDER BY id",
    )
    .fetch_all(&app.db)
    .await
    .unwrap()
}

// ------------------------------------------------------------------ websocket helpers

type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn connect_ws(app: &TestApp, token: &str) -> Ws {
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

async fn expect_goodbye_revoked(ws: &mut Ws) {
    match next_msg(ws, Duration::from_secs(5)).await {
        Some(ServerMessage::Goodbye {
            reason: GoodbyeReason::SessionRevoked,
        }) => {}
        other => panic!("expected Goodbye(session_revoked), got {other:?}"),
    }
}

/// What every reuse must have done: 401, family revoked as `refresh_reuse`, access tokens gone,
/// no nonce material left, the sockets told, one audit row with `reason`.
async fn assert_reuse(
    app: &TestApp,
    resp: reqwest::Response,
    family: Uuid,
    reason: &str,
    ws: &mut Ws,
) {
    assert_eq!(resp.status(), 401, "{reason}");
    assert_eq!(resp.headers()["cache-control"], "no-store");
    let revoked: Option<String> =
        sqlx::query_scalar("SELECT revoked_reason FROM token_families WHERE id = $1")
            .bind(family)
            .fetch_one(&app.db)
            .await
            .unwrap();
    assert_eq!(revoked.as_deref(), Some("refresh_reuse"), "{reason}");
    let access: i64 = sqlx::query_scalar("SELECT count(*) FROM access_tokens WHERE family_id = $1")
        .bind(family)
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert_eq!(access, 0, "{reason}: access tokens deleted");
    assert_eq!(
        nonce_rows(app, family).await,
        0,
        "{reason}: nonce material erased"
    );
    assert_eq!(reuse_reasons(app).await, vec![reason.to_owned()]);
    expect_goodbye_revoked(ws).await;
}

// ------------------------------------------------------------------ lost response / replay

#[tokio::test]
async fn lost_response_replay_returns_the_identical_pair() {
    let app = window_app().await;
    let s = app.login(STEAM).await;
    let mut ws = connect_ws(&app, &s.tokens.access_token).await;
    let r0 = s.tokens.refresh_token.clone();
    let family = family_of(&app, &r0).await;

    let first = refresh_from(&app, &r0, PUBLIC_IP).await;
    assert_eq!(first.status(), 200);
    let first_body = first.bytes().await.unwrap();
    // armed: nonce, epoch and MAC stored, successor linked
    let row = sqlx::query(
        "SELECT successor_id, successor_armed, successor_nonce, successor_key_epoch, used_ip_mac
         FROM refresh_tokens WHERE token_hash = $1",
    )
    .bind(hash_token(&r0))
    .fetch_one(&app.db)
    .await
    .unwrap();
    assert!(row.get::<Option<Uuid>, _>("successor_id").is_some());
    assert!(row.get::<bool, _>("successor_armed"));
    assert_eq!(row.get::<Vec<u8>, _>("successor_nonce").len(), 32);
    assert!(row.get::<i64, _>("successor_key_epoch") >= 0);
    assert_eq!(row.get::<Vec<u8>, _>("used_ip_mac").len(), 32);

    let snapshot = |app: &TestApp| {
        let db = app.db.clone();
        async move {
            let q = |sql: &'static str| {
                let db = db.clone();
                async move {
                    sqlx::query_scalar::<_, i64>(sql)
                        .fetch_one(&db)
                        .await
                        .unwrap()
                }
            };
            (
                q("SELECT count(*) FROM refresh_tokens").await,
                q("SELECT count(*) FROM access_tokens").await,
                q("SELECT last_refreshed_at FROM token_families").await,
                q("SELECT expires_at FROM token_families").await,
                q("SELECT max(expires_at) FROM refresh_tokens").await,
            )
        }
    };
    let before = snapshot(&app).await;

    // the client lost the response: it retries with the same token, three times
    for _ in 0..3 {
        let again = refresh_from(&app, &r0, PUBLIC_IP).await;
        assert_eq!(again.status(), 200);
        assert_eq!(again.headers()["cache-control"], "no-store");
        assert_eq!(
            again.bytes().await.unwrap(),
            first_body,
            "byte-identical body"
        );
    }
    assert_eq!(
        snapshot(&app).await,
        before,
        "a replay inserts and extends nothing"
    );
    // not revoked, nobody was told to leave, audited once with the elapsed time
    assert_eq!(audit_count(&app, "auth.refresh_reuse").await, 0);
    assert_eq!(audit_count(&app, "auth.refresh_grace").await, 1);
    let secs: i64 = sqlx::query_scalar(
        "SELECT (details->>'seconds_since_use')::bigint FROM audit_log WHERE action = 'auth.refresh_grace'",
    )
    .fetch_one(&app.db)
    .await
    .unwrap();
    assert!((0..30).contains(&secs));
    assert!(
        next_msg(&mut ws, Duration::from_millis(900))
            .await
            .is_none(),
        "no Goodbye"
    );
    assert_eq!(
        count(
            &app,
            "SELECT count(*) FROM token_families WHERE revoked_at IS NULL"
        )
        .await,
        1
    );

    // the pair works, and R1 rotates normally afterwards
    let pair: TokenPair = serde_json::from_slice(&first_body).unwrap();
    let me = app
        .client
        .get(app.url("/v1/me"))
        .bearer_auth(&pair.access_token)
        .send()
        .await
        .unwrap();
    assert_eq!(me.status(), 200);
    let next = rotate_ok(&app, &pair.refresh_token, PUBLIC_IP).await;
    assert_ne!(next.refresh_token, pair.refresh_token);
    // R1's rotation erased its predecessor's nonce material (RC-4)
    assert_eq!(
        count(&app, &format!("SELECT count(*) FROM refresh_tokens WHERE family_id = '{family}' AND successor_nonce IS NOT NULL")).await,
        1,
        "only the newest used token (R1) still carries a nonce"
    );
    // and R0 can no longer be replayed: its successor was used
    let late = refresh_from(&app, &r0, PUBLIC_IP).await;
    assert_reuse(&app, late, family, "successor_used", &mut ws).await;
}

#[tokio::test]
async fn same_ipv6_64_bucket_is_the_same_client_and_another_is_not() {
    let app = window_app().await;
    let s = app.login(STEAM).await;
    let first = rotate_ok(&app, &s.tokens.refresh_token, "2606:4700:1:2::1").await;
    // another host of the same /64
    let again = refresh_from(&app, &s.tokens.refresh_token, "2606:4700:1:2:aaaa::9").await;
    assert_eq!(again.status(), 200);
    assert_eq!(again.json::<TokenPair>().await.unwrap(), first);
    // a different /64 is a different bucket
    let other = refresh_from(&app, &s.tokens.refresh_token, "2606:4700:1:3::1").await;
    assert_eq!(other.status(), 401);
    assert_eq!(reuse_reasons(&app).await, vec!["ip_mismatch"]);
}

#[tokio::test]
async fn concurrent_refreshes_with_one_token_get_identical_pairs() {
    let app = window_app().await;
    for round in 0..6u64 {
        let s = app.login(STEAM + round).await;
        let r0 = s.tokens.refresh_token.clone();
        let (a, b) = tokio::join!(
            refresh_from(&app, &r0, PUBLIC_IP),
            refresh_from(&app, &r0, PUBLIC_IP)
        );
        assert_eq!(
            (a.status().as_u16(), b.status().as_u16()),
            (200, 200),
            "round {round}"
        );
        let (a, b): (TokenPair, TokenPair) = (a.json().await.unwrap(), b.json().await.unwrap());
        assert_eq!(a, b, "round {round}: identical pairs");
    }
    assert_eq!(audit_count(&app, "auth.refresh_reuse").await, 0);
}

#[tokio::test]
async fn window_off_is_todays_behaviour() {
    // Default configuration: G = 0.
    let app = TestApp::spawn().await;
    assert_eq!(app.cfg.refresh_grace_s, 0);
    let s = app.login(STEAM).await;
    let mut ws = connect_ws(&app, &s.tokens.access_token).await;
    let r0 = s.tokens.refresh_token.clone();
    let family = family_of(&app, &r0).await;
    let pair = rotate_ok(&app, &r0, PUBLIC_IP).await;
    // nothing armed, nothing stored
    let row = sqlx::query(
        "SELECT successor_armed, successor_nonce, successor_key_epoch, used_ip_mac
         FROM refresh_tokens WHERE token_hash = $1",
    )
    .bind(hash_token(&r0))
    .fetch_one(&app.db)
    .await
    .unwrap();
    assert!(!row.get::<bool, _>("successor_armed"));
    assert!(row.get::<Option<Vec<u8>>, _>("successor_nonce").is_none());
    assert!(row.get::<Option<i64>, _>("successor_key_epoch").is_none());
    assert!(row.get::<Option<Vec<u8>>, _>("used_ip_mac").is_none());
    // the very next replay, same IP, is reuse
    let replay = refresh_from(&app, &r0, PUBLIC_IP).await;
    assert_reuse(&app, replay, family, "outside_window", &mut ws).await;
    assert_eq!(audit_count(&app, "auth.refresh_grace").await, 0);
    // and the descendant is dead
    assert_eq!(
        refresh_from(&app, &pair.refresh_token, PUBLIC_IP)
            .await
            .status(),
        401
    );
    let snap = app.state.refresh_stats.snapshot();
    assert_eq!(snap.rotations_unarmed_grace_off, 1);
    assert_eq!(snap.replays, 0);
}

// ------------------------------------------------------------------ reuse reasons

/// Each reason: revokes the family, closes its sockets and writes the audit row with it.
#[tokio::test]
async fn reason_outside_window() {
    let app = window_app().await;
    let s = app.login(STEAM).await;
    let mut ws = connect_ws(&app, &s.tokens.access_token).await;
    let r0 = s.tokens.refresh_token.clone();
    let family = family_of(&app, &r0).await;
    rotate_ok(&app, &r0, PUBLIC_IP).await;
    // advance the clock: the first use was 31 s ago
    sqlx::query("UPDATE refresh_tokens SET used_at = used_at - 31000 WHERE token_hash = $1")
        .bind(hash_token(&r0))
        .execute(&app.db)
        .await
        .unwrap();
    let r = refresh_from(&app, &r0, PUBLIC_IP).await;
    assert_reuse(&app, r, family, "outside_window", &mut ws).await;
}

#[tokio::test]
async fn reason_successor_used() {
    let app = window_app().await;
    let s = app.login(STEAM).await;
    let mut ws = connect_ws(&app, &s.tokens.access_token).await;
    let r0 = s.tokens.refresh_token.clone();
    let family = family_of(&app, &r0).await;
    let p1 = rotate_ok(&app, &r0, PUBLIC_IP).await;
    rotate_ok(&app, &p1.refresh_token, PUBLIC_IP).await;
    let r = refresh_from(&app, &r0, PUBLIC_IP).await;
    assert_reuse(&app, r, family, "successor_used", &mut ws).await;
}

#[tokio::test]
async fn reason_not_armed_for_an_unvouched_address() {
    let app = window_app().await;
    let s = app.login(STEAM).await;
    let mut ws = connect_ws(&app, &s.tokens.access_token).await;
    let r0 = s.tokens.refresh_token.clone();
    let family = family_of(&app, &r0).await;
    rotate_ok(&app, &r0, "10.0.0.5").await;
    assert_eq!(
        nonce_rows(&app, family).await,
        0,
        "a private address stores no nonce"
    );
    let armed: bool =
        sqlx::query_scalar("SELECT successor_armed FROM refresh_tokens WHERE token_hash = $1")
            .bind(hash_token(&r0))
            .fetch_one(&app.db)
            .await
            .unwrap();
    assert!(!armed);
    let r = refresh_from(&app, &r0, "10.0.0.5").await;
    assert_reuse(&app, r, family, "not_armed", &mut ws).await;
    assert_eq!(
        app.state
            .refresh_stats
            .snapshot()
            .rotations_unarmed_address_not_vouched,
        1
    );
}

#[tokio::test]
async fn unvouched_address_classes_never_arm() {
    let app = window_app().await;
    for (i, ip) in [
        "::ffff:10.0.0.5",
        "127.0.0.1",
        "100.64.0.1",
        "fc00::1",
        "2001:0:4136:e378:8000:63bf:3fff:fdd2",
        "garbage",
    ]
    .into_iter()
    .enumerate()
    {
        let s = app.login(STEAM + i as u64).await;
        rotate_ok(&app, &s.tokens.refresh_token, ip).await;
        let armed: bool =
            sqlx::query_scalar("SELECT successor_armed FROM refresh_tokens WHERE token_hash = $1")
                .bind(hash_token(&s.tokens.refresh_token))
                .fetch_one(&app.db)
                .await
                .unwrap();
        assert!(!armed, "{ip} must not arm the window");
    }
}

#[tokio::test]
async fn local_ip_override_arms_a_loopback_client() {
    let app = local_window_app().await;
    let s = app.login(STEAM).await;
    let first = rotate_ok(&app, &s.tokens.refresh_token, "ignored-without-trust-proxy").await;
    // the resolved client is the loopback peer (headers are not trusted here)
    let again = refresh_from(&app, &s.tokens.refresh_token, "9.9.9.9").await;
    assert_eq!(again.status(), 200);
    assert_eq!(again.json::<TokenPair>().await.unwrap(), first);
}

#[tokio::test]
async fn reason_not_armed_for_a_row_used_before_the_migration() {
    let app = window_app().await;
    let s = app.login(STEAM).await;
    let mut ws = connect_ws(&app, &s.tokens.access_token).await;
    let r0 = s.tokens.refresh_token.clone();
    let family = family_of(&app, &r0).await;
    rotate_ok(&app, &r0, PUBLIC_IP).await;
    // what a row used before the migration looks like (RE-4c)
    sqlx::query(
        "UPDATE refresh_tokens SET successor_id = NULL, successor_armed = false,
                successor_nonce = NULL, successor_key_epoch = NULL, used_ip_mac = NULL
          WHERE token_hash = $1",
    )
    .bind(hash_token(&r0))
    .execute(&app.db)
    .await
    .unwrap();
    let r = refresh_from(&app, &r0, PUBLIC_IP).await;
    assert_reuse(&app, r, family, "not_armed", &mut ws).await;
}

#[tokio::test]
async fn reason_no_nonce() {
    let app = window_app().await;
    let s = app.login(STEAM).await;
    let mut ws = connect_ws(&app, &s.tokens.access_token).await;
    let r0 = s.tokens.refresh_token.clone();
    let family = family_of(&app, &r0).await;
    rotate_ok(&app, &r0, PUBLIC_IP).await;
    sqlx::query(
        "UPDATE refresh_tokens SET successor_nonce = NULL, successor_key_epoch = NULL,
                used_ip_mac = NULL WHERE token_hash = $1",
    )
    .bind(hash_token(&r0))
    .execute(&app.db)
    .await
    .unwrap();
    let r = refresh_from(&app, &r0, PUBLIC_IP).await;
    assert_reuse(&app, r, family, "no_nonce", &mut ws).await;
}

#[tokio::test]
async fn reason_key_unavailable_after_a_restart() {
    let app = window_app().await;
    let s = app.login(STEAM).await;
    let mut ws = connect_ws(&app, &s.tokens.access_token).await;
    let r0 = s.tokens.refresh_token.clone();
    let family = family_of(&app, &r0).await;
    rotate_ok(&app, &r0, PUBLIC_IP).await;
    // a restart: a new process draws a new key ring
    app.state.refresh_keys.reset();
    let r = refresh_from(&app, &r0, PUBLIC_IP).await;
    assert_reuse(&app, r, family, "key_unavailable", &mut ws).await;
}

#[tokio::test]
async fn a_second_state_on_the_same_database_cannot_replay() {
    // Another instance (or a restarted process) has its own random key ring.
    let app = window_app().await;
    let s = app.login(STEAM).await;
    let r0 = s.tokens.refresh_token.clone();
    rotate_ok(&app, &r0, PUBLIC_IP).await;
    let other = csl_api::build_state(
        app.cfg.clone(),
        app.db.clone(),
        app.store.clone(),
        app.sink.clone(),
    )
    .unwrap();
    match rotate_refresh(&other, &r0, PUBLIC_IP).await.unwrap() {
        RefreshOutcome::Reuse { reason, .. } => assert_eq!(reason, ReuseReason::KeyUnavailable),
        _ => panic!("expected reuse"),
    }
}

#[tokio::test]
async fn reason_ip_mismatch() {
    let app = window_app().await;
    let s = app.login(STEAM).await;
    let mut ws = connect_ws(&app, &s.tokens.access_token).await;
    let r0 = s.tokens.refresh_token.clone();
    let family = family_of(&app, &r0).await;
    rotate_ok(&app, &r0, PUBLIC_IP).await;
    let r = refresh_from(&app, &r0, OTHER_IP).await;
    assert_reuse(&app, r, family, "ip_mismatch", &mut ws).await;
}

#[tokio::test]
async fn reason_consecutive_replay() {
    let app = window_app().await;
    let s = app.login(STEAM).await;
    let mut ws = connect_ws(&app, &s.tokens.access_token).await;
    let r0 = s.tokens.refresh_token.clone();
    let family = family_of(&app, &r0).await;
    let p1 = rotate_ok(&app, &r0, PUBLIC_IP).await;
    // the window is used on R0 ...
    assert_eq!(refresh_from(&app, &r0, PUBLIC_IP).await.status(), 200);
    // ... R1 rotates, and a replay of R1 inside its own window is refused (f)
    let p2 = rotate_ok(&app, &p1.refresh_token, PUBLIC_IP).await;
    assert_ne!(p2.refresh_token, p1.refresh_token);
    let r = refresh_from(&app, &p1.refresh_token, PUBLIC_IP).await;
    assert_reuse(&app, r, family, "consecutive_replay", &mut ws).await;
}

#[tokio::test]
async fn reason_derivation_mismatch() {
    let app = window_app().await;
    let s = app.login(STEAM).await;
    let mut ws = connect_ws(&app, &s.tokens.access_token).await;
    let r0 = s.tokens.refresh_token.clone();
    let family = family_of(&app, &r0).await;
    rotate_ok(&app, &r0, PUBLIC_IP).await;
    sqlx::query("UPDATE refresh_tokens SET successor_nonce = decode(repeat('ab', 32), 'hex') WHERE token_hash = $1")
        .bind(hash_token(&r0))
        .execute(&app.db)
        .await
        .unwrap();
    let r = refresh_from(&app, &r0, PUBLIC_IP).await;
    assert_reuse(&app, r, family, "derivation_mismatch", &mut ws).await;
}

#[tokio::test]
async fn reason_access_used() {
    let app = window_app().await;
    let s = app.login(STEAM).await;
    let mut ws = connect_ws(&app, &s.tokens.access_token).await;
    let r0 = s.tokens.refresh_token.clone();
    let family = family_of(&app, &r0).await;
    let p1 = rotate_ok(&app, &r0, PUBLIC_IP).await;
    // one request with A1: the pair has been used by someone
    let me = app
        .client
        .get(app.url("/v1/me"))
        .bearer_auth(&p1.access_token)
        .send()
        .await
        .unwrap();
    assert_eq!(me.status(), 200);
    let r = refresh_from(&app, &r0, PUBLIC_IP).await;
    assert_reuse(&app, r, family, "access_used", &mut ws).await;
}

#[tokio::test]
async fn counters_follow_the_outcomes() {
    let app = window_app().await;
    let s = app.login(STEAM).await;
    let r0 = s.tokens.refresh_token.clone();
    rotate_ok(&app, &r0, PUBLIC_IP).await;
    assert_eq!(refresh_from(&app, &r0, PUBLIC_IP).await.status(), 200);
    assert_eq!(refresh_from(&app, "nope", PUBLIC_IP).await.status(), 401);
    assert_eq!(refresh_from(&app, &r0, OTHER_IP).await.status(), 401);
    let snap = app.state.refresh_stats.snapshot();
    assert_eq!(snap.rotations_armed, 1);
    assert_eq!(snap.replays, 1);
    assert_eq!(snap.invalid, 1);
    assert_eq!(snap.reuse_count(ReuseReason::IpMismatch), 1);
    assert_eq!(snap.reuse_total(), 1);
}

// ------------------------------------------------------------------ first_used_at (g)

#[tokio::test]
async fn first_use_is_recorded_once_before_the_request_is_served() {
    let app = TestApp::spawn().await;
    let s = app.login(STEAM).await;
    let h = hash_token(&s.tokens.access_token);
    let read = |app: &TestApp, h: Vec<u8>| {
        let db = app.db.clone();
        async move {
            sqlx::query_scalar::<_, Option<i64>>(
                "SELECT first_used_at FROM access_tokens WHERE token_hash = $1",
            )
            .bind(h)
            .fetch_one(&db)
            .await
            .unwrap()
        }
    };
    assert_eq!(read(&app, h.clone()).await, None, "unused after login");
    assert_eq!(app.get(&s, "/v1/me").await.status(), 200);
    let first = read(&app, h.clone())
        .await
        .expect("set by the first request");
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert_eq!(app.get(&s, "/v1/me").await.status(), 200);
    assert_eq!(read(&app, h).await, Some(first), "set once");
}

#[tokio::test]
async fn realtime_upgrade_counts_as_a_use() {
    let app = window_app().await;
    let s = app.login(STEAM).await;
    let r0 = s.tokens.refresh_token.clone();
    let family = family_of(&app, &r0).await;
    let p1 = rotate_ok(&app, &r0, PUBLIC_IP).await;
    let mut ws = connect_ws(&app, &p1.access_token).await;
    let r = refresh_from(&app, &r0, PUBLIC_IP).await;
    assert_reuse(&app, r, family, "access_used", &mut ws).await;
}

#[tokio::test]
async fn a_failing_first_use_write_fails_the_request_closed() {
    let app = TestApp::spawn().await;
    let s = app.login(STEAM).await;
    sqlx::query(
        "CREATE FUNCTION t255_fail() RETURNS trigger LANGUAGE plpgsql AS
         $$ BEGIN RAISE EXCEPTION 't255 simulated failure'; END $$",
    )
    .execute(&app.db)
    .await
    .unwrap();
    sqlx::query("CREATE TRIGGER t255_fail BEFORE UPDATE ON access_tokens FOR EACH ROW EXECUTE FUNCTION t255_fail()")
        .execute(&app.db)
        .await
        .unwrap();
    let r = app.get(&s, "/v1/me").await;
    assert!(
        r.status().is_server_error(),
        "an error recording the use must not serve the request, got {}",
        r.status()
    );
}

// ------------------------------------------------------------------ erasure and revocation

#[tokio::test]
async fn revoke_paths_erase_nonce_material() {
    let app = window_app().await;
    // logout (revoke_family)
    let s = app.login(STEAM).await;
    let r0 = s.tokens.refresh_token.clone();
    let family = family_of(&app, &r0).await;
    let p1 = rotate_ok(&app, &r0, PUBLIC_IP).await;
    assert_eq!(nonce_rows(&app, family).await, 1);
    revoke_family(&app.state, family, "logout").await.unwrap();
    assert_eq!(nonce_rows(&app, family).await, 0);
    // a replay into the revoked family is 401 and neither revives nor re-labels it
    assert_eq!(refresh_from(&app, &r0, PUBLIC_IP).await.status(), 401);
    assert_eq!(
        refresh_from(&app, &p1.refresh_token, PUBLIC_IP)
            .await
            .status(),
        401
    );
    let reason: Option<String> =
        sqlx::query_scalar("SELECT revoked_reason FROM token_families WHERE id = $1")
            .bind(family)
            .fetch_one(&app.db)
            .await
            .unwrap();
    assert_eq!(reason.as_deref(), Some("logout"));
    assert_eq!(audit_count(&app, "auth.refresh_reuse").await, 0);

    // revoke_user_families
    let s2 = app.login(STEAM + 1).await;
    let f2 = family_of(&app, &s2.tokens.refresh_token).await;
    rotate_ok(&app, &s2.tokens.refresh_token, PUBLIC_IP).await;
    assert_eq!(nonce_rows(&app, f2).await, 1);
    revoke_user_families(&app.state, s2.user_id, None, "roles_changed")
        .await
        .unwrap();
    assert_eq!(nonce_rows(&app, f2).await, 0);
}

#[tokio::test]
async fn prune_erases_old_nonces_and_keeps_young_ones() {
    let app = window_app().await;
    let old = app.login(STEAM).await;
    let young = app.login(STEAM + 1).await;
    for s in [&old, &young] {
        rotate_ok(&app, &s.tokens.refresh_token, PUBLIC_IP).await;
    }
    sqlx::query("UPDATE refresh_tokens SET used_at = used_at - 31000 WHERE token_hash = $1")
        .bind(hash_token(&old.tokens.refresh_token))
        .execute(&app.db)
        .await
        .unwrap();
    csl_api::maintenance::prune(&app.state).await.unwrap();
    let has_nonce = |s: &Session| {
        let db = app.db.clone();
        let h = hash_token(&s.tokens.refresh_token);
        async move {
            sqlx::query_scalar::<_, bool>(
                "SELECT successor_nonce IS NOT NULL FROM refresh_tokens WHERE token_hash = $1",
            )
            .bind(h)
            .fetch_one(&db)
            .await
            .unwrap()
        }
    };
    assert!(!has_nonce(&old).await, "older than G: erased");
    assert!(has_nonce(&young).await, "inside the window: kept");
}

/// A replay that holds R0 (and R1 share-locked) while a logout commits: 401 and no armed row left
/// (RE-2, interleaving T3).
#[tokio::test]
async fn logout_during_a_replay_leaves_no_armed_rows() {
    let app = window_app().await;
    let s = app.login(STEAM).await;
    let r0 = s.tokens.refresh_token.clone();
    let family = family_of(&app, &r0).await;
    let p1 = rotate_ok(&app, &r0, PUBLIC_IP).await;
    // make R1 used and armed as well (the worst case of T7)
    let p2 = rotate_ok(&app, &p1.refresh_token, PUBLIC_IP).await;
    assert_eq!(nonce_rows(&app, family).await, 1);
    assert!(!p2.refresh_token.is_empty());

    // The "logout": takes the family row first and keeps it.
    let mut logout = app.db.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM token_families WHERE id = $1 FOR UPDATE")
        .bind(family)
        .execute(&mut *logout)
        .await
        .unwrap();
    // The replay of R1 (used, armed, its successor R2 unused): locks R1, R2 (share), then waits
    // for the family row.
    let replay = {
        let state = app.state.clone();
        let r1 = p1.refresh_token.clone();
        tokio::spawn(async move { rotate_refresh(&state, &r1, PUBLIC_IP).await })
    };
    wait_for_lock_waiter(&app).await;
    // The logout now revokes, deletes the access tokens and erases with SKIP LOCKED: it must not
    // wait for the replay's row locks.
    revoke_family_in(&mut logout, family, "logout")
        .await
        .unwrap();
    assert!(
        nonce_rows_in(&mut logout, family).await >= 1,
        "the replay's rows were skipped, not waited for"
    );
    logout.commit().await.unwrap();
    // The replay wakes up: the family is revoked (fresh read) -> 401, no revival, and its own
    // erasure leaves nothing armed.
    match replay.await.unwrap().unwrap() {
        RefreshOutcome::Invalid => {}
        _ => panic!("a replay into a revoked family must be Invalid"),
    }
    assert_eq!(nonce_rows(&app, family).await, 0, "no armed row left");
    let reason: Option<String> =
        sqlx::query_scalar("SELECT revoked_reason FROM token_families WHERE id = $1")
            .bind(family)
            .fetch_one(&app.db)
            .await
            .unwrap();
    assert_eq!(reason.as_deref(), Some("logout"));
    assert_eq!(count(&app, "SELECT count(*) FROM access_tokens").await, 0);
}

async fn nonce_rows_in(conn: &mut sqlx::PgConnection, family: Uuid) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM refresh_tokens WHERE family_id = $1 AND successor_nonce IS NOT NULL",
    )
    .bind(family)
    .fetch_one(&mut *conn)
    .await
    .unwrap()
}

/// Wait until some backend is blocked on a lock in this test's database.
async fn wait_for_lock_waiter(app: &TestApp) {
    for _ in 0..200 {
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
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("nobody ever blocked on a lock");
}

/// A revocation committed while a replay waited on the token row lock: 401, no revival, no new
/// pair, and the family's nonce material is erased.
#[tokio::test]
async fn replay_waiting_on_the_token_lock_sees_the_revocation() {
    let app = window_app().await;
    let s = app.login(STEAM).await;
    let r0 = s.tokens.refresh_token.clone();
    let family = family_of(&app, &r0).await;
    rotate_ok(&app, &r0, PUBLIC_IP).await;

    let mut tx = app.db.begin().await.unwrap();
    sqlx::query("SELECT id FROM refresh_tokens WHERE family_id = $1 FOR UPDATE")
        .bind(family)
        .fetch_all(&mut *tx)
        .await
        .unwrap();
    revoke_family_in(&mut tx, family, "logout").await.unwrap();
    let waiter = {
        let state = app.state.clone();
        let r0 = r0.clone();
        tokio::spawn(async move { rotate_refresh(&state, &r0, PUBLIC_IP).await })
    };
    wait_for_lock_waiter(&app).await;
    tx.commit().await.unwrap();
    match waiter.await.unwrap().unwrap() {
        RefreshOutcome::Invalid => {}
        _ => panic!("expected Invalid"),
    }
    assert_eq!(audit_count(&app, "auth.refresh_reuse").await, 0);
    assert_eq!(count(&app, "SELECT count(*) FROM access_tokens").await, 0);
    assert_eq!(nonce_rows(&app, family).await, 0);
}

/// RE-1 (interleaving T4): `prune`'s erasure never waits for a row a refresh holds. A replay holds
/// R0 and waits for R1 (held by another transaction); `prune` must finish meanwhile and skip both.
/// A plain (blocking) `UPDATE` would queue behind them, and with a heap scan reaching R1 first
/// it deadlocks with the replay.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn prune_never_waits_for_rows_a_replay_holds() {
    let app = local_window_app().await;
    let c = seed(&app, STEAM, true).await; // R0 -> R1 -> R2, R0 and R1 an hour old
    let r1_hash: Vec<u8> = sqlx::query_scalar(
        "SELECT token_hash FROM refresh_tokens WHERE id = (SELECT successor_id FROM refresh_tokens WHERE token_hash = $1)",
    )
    .bind(hash_token(&c.r0))
    .fetch_one(&app.db)
    .await
    .unwrap();
    // Another transaction holds R1 exclusively.
    let mut holder = app.db.begin().await.unwrap();
    sqlx::query("SELECT id FROM refresh_tokens WHERE token_hash = $1 FOR UPDATE")
        .bind(&r1_hash)
        .fetch_one(&mut *holder)
        .await
        .unwrap();
    // The replay of R0 locks R0, then waits for R1's share lock.
    let replay = {
        let state = app.state.clone();
        let r0 = c.r0.clone();
        tokio::spawn(async move { rotate_refresh(&state, &r0, "127.0.0.1").await })
    };
    wait_for_lock_waiter(&app).await;
    // prune must neither wait nor fail.
    let pruned = tokio::time::timeout(
        Duration::from_secs(5),
        csl_api::maintenance::prune(&app.state),
    )
    .await
    .expect("prune waited for a row lock held by a refresh")
    .unwrap();
    let _ = pruned;
    holder.commit().await.unwrap();
    match replay.await.unwrap().unwrap() {
        RefreshOutcome::Reuse { reason, .. } => assert_eq!(reason, ReuseReason::OutsideWindow),
        _ => panic!("expected reuse"),
    }
    // the replay's own family-wide erasure left nothing armed; the skipped rows are gone too
    assert_eq!(nonce_rows(&app, c.family).await, 0);
}

// ------------------------------------------------------------------ race matrix

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Op {
    Replay,
    Rotate,
    Logout,
    RevokeAll,
    Prune,
}

const ALL_OPS: [Op; 5] = [Op::Replay, Op::Rotate, Op::Logout, Op::RevokeAll, Op::Prune];

#[derive(Debug, Clone)]
enum Kind {
    Replayed(TokenPair),
    Rotated,
    Invalid,
    Reuse(ReuseReason),
    Unit,
}

struct Done {
    op: Op,
    start: Instant,
    end: Instant,
    kind: Result<Kind, sqlx::Error>,
}

struct Ctx {
    r0: String,
    head: String,
    family: Uuid,
    user: csl_contracts::ids::UserId,
    /// The pair the first rotation of R0 produced.
    pair1: TokenPair,
}

async fn run_op(state: csl_api::AppState, op: Op, c: Arc<Ctx>, delay: Duration) -> Done {
    tokio::time::sleep(delay).await;
    let start = Instant::now();
    let kind = match op {
        Op::Replay => rotate_refresh(&state, &c.r0, "127.0.0.1")
            .await
            .map(to_kind),
        Op::Rotate => rotate_refresh(&state, &c.head, "127.0.0.1")
            .await
            .map(to_kind),
        Op::Logout => revoke_family(&state, c.family, "logout")
            .await
            .map(|()| Kind::Unit),
        Op::RevokeAll => revoke_user_families(&state, c.user, None, "roles_changed")
            .await
            .map(|_| Kind::Unit),
        Op::Prune => csl_api::maintenance::prune(&state)
            .await
            .map(|_| Kind::Unit),
    };
    Done {
        op,
        start,
        end: Instant::now(),
        kind,
    }
}

fn to_kind(o: RefreshOutcome) -> Kind {
    match o {
        RefreshOutcome::Replayed { pair, .. } => Kind::Replayed(pair),
        RefreshOutcome::Rotated { .. } => Kind::Rotated,
        RefreshOutcome::Invalid => Kind::Invalid,
        RefreshOutcome::Reuse { reason, .. } => Kind::Reuse(reason),
    }
}

/// Variant `deep`: R0 -> R1 -> R2 with R0 and R1 old (the nonce erasure of `prune` applies to
/// both); otherwise R0 -> R1 with R1 unused (the replay window is open).
async fn seed(app: &TestApp, steam: u64, deep: bool) -> Ctx {
    let s = app.login(steam).await;
    let r0 = s.tokens.refresh_token.clone();
    let family = family_of(app, &r0).await;
    let pair1 = match rotate_refresh(&app.state, &r0, "127.0.0.1").await.unwrap() {
        RefreshOutcome::Rotated { pair, .. } => pair,
        _ => panic!("seed rotation"),
    };
    let mut head = pair1.refresh_token.clone();
    if deep {
        match rotate_refresh(&app.state, &head, "127.0.0.1")
            .await
            .unwrap()
        {
            RefreshOutcome::Rotated { pair, .. } => head = pair.refresh_token,
            _ => panic!("seed rotation 2"),
        }
        sqlx::query("UPDATE refresh_tokens SET used_at = used_at - 3600000 WHERE family_id = $1 AND used_at IS NOT NULL")
            .bind(family)
            .execute(&app.db)
            .await
            .unwrap();
    }
    Ctx {
        r0,
        head,
        family,
        user: s.user_id,
        pair1,
    }
}

async fn check_round(app: &TestApp, c: &Ctx, deep: bool, done: &[Done], what: &str) {
    for d in done {
        if let Err(e) = &d.kind {
            panic!(
                "{what}: {:?} failed: {e} (deadlock or other database error)",
                d.op
            );
        }
    }
    let revoked: Option<i64> =
        sqlx::query_scalar("SELECT revoked_at FROM token_families WHERE id = $1")
            .bind(c.family)
            .fetch_one(&app.db)
            .await
            .unwrap();
    if revoked.is_some() {
        // no pair survives a revocation, and no armed row is left behind
        let access: i64 =
            sqlx::query_scalar("SELECT count(*) FROM access_tokens WHERE family_id = $1")
                .bind(c.family)
                .fetch_one(&app.db)
                .await
                .unwrap();
        assert_eq!(access, 0, "{what}: access tokens in a revoked family");
        assert_eq!(
            nonce_rows(app, c.family).await,
            0,
            "{what}: armed rows in a revoked family"
        );
    }
    let replay = done.iter().find(|d| d.op == Op::Replay);
    let rotate = done.iter().find(|d| d.op == Op::Rotate);
    if let Some(Done {
        kind: Ok(Kind::Replayed(p)),
        start,
        ..
    }) = replay
    {
        assert!(!deep, "{what}: a window of an old token cannot be open");
        assert_eq!(p, &c.pair1, "{what}: a replay returns the identical pair");
        // A replay that started after the rotation of its successor committed must not succeed.
        if let Some(Done {
            kind: Ok(Kind::Rotated),
            end,
            ..
        }) = rotate
        {
            assert!(
                start <= end,
                "{what}: successor handed out after its own use"
            );
        }
    }
    if let Some(Done {
        kind: Ok(Kind::Rotated),
        ..
    }) = rotate
    {
        // the rotation of R1 ended the window: now a replay is reuse
        if !deep {
            let used: bool = sqlx::query_scalar(
                "SELECT used_at IS NOT NULL FROM refresh_tokens WHERE token_hash = $1",
            )
            .bind(hash_token(&c.head))
            .fetch_one(&app.db)
            .await
            .unwrap();
            assert!(used);
        }
    }
    // backstop: one more prune leaves no nonce older than the window
    csl_api::maintenance::prune(&app.state).await.unwrap();
    let stale: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM refresh_tokens WHERE successor_nonce IS NOT NULL AND used_at < $1",
    )
    .bind(now_ms() - 30_000)
    .fetch_one(&app.db)
    .await
    .unwrap();
    assert_eq!(stale, 0, "{what}: prune is the backstop");
}

/// rotate x replay x logout x revoke-all x prune, every ordered pair, both spawn orders,
/// repeated, then all five at once: no deadlock (40P01) or other error, and the invariants.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn race_matrix_rotate_replay_logout_revoke_all_prune() {
    let app = local_window_app().await;
    let mut rng = rand::thread_rng();
    let mut rounds = 0u64;
    for deep in [false, true] {
        for &a in &ALL_OPS {
            for &b in &ALL_OPS {
                if a == b {
                    continue;
                }
                for rep in 0..2 {
                    let c = Arc::new(seed(&app, STEAM + rounds, deep).await);
                    rounds += 1;
                    let skew = Duration::from_micros(rng.gen_range(0..4000));
                    let (da, db) = if rep % 2 == 0 {
                        (Duration::ZERO, skew)
                    } else {
                        (skew, Duration::ZERO)
                    };
                    let ta = tokio::spawn(run_op(app.state.clone(), a, c.clone(), da));
                    let tb = tokio::spawn(run_op(app.state.clone(), b, c.clone(), db));
                    let done = vec![ta.await.unwrap(), tb.await.unwrap()];
                    check_round(
                        &app,
                        &c,
                        deep,
                        &done,
                        &format!("deep={deep} {a:?}+{b:?} rep {rep}"),
                    )
                    .await;
                }
            }
        }
    }
    for deep in [false, true] {
        for rep in 0..12 {
            let c = Arc::new(seed(&app, STEAM + rounds, deep).await);
            rounds += 1;
            let tasks: Vec<_> = ALL_OPS
                .iter()
                .map(|&op| {
                    let d = Duration::from_micros(rng.gen_range(0..6000));
                    tokio::spawn(run_op(app.state.clone(), op, c.clone(), d))
                })
                .collect();
            let mut done = vec![];
            for t in tasks {
                done.push(t.await.unwrap());
            }
            check_round(
                &app,
                &c,
                deep,
                &done,
                &format!("deep={deep} all five rep {rep}"),
            )
            .await;
        }
    }
    // The interleavings were exercised against a real database; nothing else may have failed.
    assert!(rounds > 80);
}

/// A rotation of R1 concurrent with a replay of R0 ends with either a replay before the rotation
/// or `successor_used`; never a pair whose R1 is already used.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn rotation_of_r1_versus_replay_of_r0_never_returns_a_used_successor() {
    let app = local_window_app().await;
    let mut rng = rand::thread_rng();
    let (mut replayed, mut refused) = (0, 0);
    for round in 0..40u64 {
        let c = Arc::new(seed(&app, STEAM + 5000 + round, false).await);
        let skew = Duration::from_micros(rng.gen_range(0..3000));
        let (d1, d2) = if round % 2 == 0 {
            (Duration::ZERO, skew)
        } else {
            (skew, Duration::ZERO)
        };
        let t1 = tokio::spawn(run_op(app.state.clone(), Op::Replay, c.clone(), d1));
        let t2 = tokio::spawn(run_op(app.state.clone(), Op::Rotate, c.clone(), d2));
        let (rep, rot) = (t1.await.unwrap(), t2.await.unwrap());
        assert!(
            matches!(rot.kind, Ok(Kind::Rotated)),
            "round {round}: the rotation always succeeds"
        );
        match rep.kind.unwrap() {
            Kind::Replayed(p) => {
                replayed += 1;
                assert_eq!(p, c.pair1);
                assert!(rep.start <= rot.end);
            }
            Kind::Reuse(ReuseReason::SuccessorUsed) => {
                refused += 1;
                let revoked: Option<i64> =
                    sqlx::query_scalar("SELECT revoked_at FROM token_families WHERE id = $1")
                        .bind(c.family)
                        .fetch_one(&app.db)
                        .await
                        .unwrap();
                assert!(revoked.is_some());
            }
            other => panic!("round {round}: unexpected {other:?}"),
        }
    }
    eprintln!("replayed before the rotation: {replayed}, successor_used: {refused}");
}

/// Wait until a backend of this test's database is blocked on a lock while running a statement
/// containing `needle` (`pg_stat_activity.query`). This tells *which* lock it waits on.
async fn wait_for_waiter_running(app: &TestApp, needle: &str) {
    for _ in 0..200 {
        let n: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity
             WHERE datname = current_database() AND wait_event_type = 'Lock'
               AND position($1 in query) > 0",
        )
        .bind(needle)
        .fetch_one(&app.db)
        .await
        .unwrap();
        if n > 0 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("nobody blocked on a lock while running a statement containing {needle:?}");
}

async fn hold_family(app: &TestApp, family: Uuid) -> sqlx::Transaction<'static, sqlx::Postgres> {
    let mut tx = app.db.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM token_families WHERE id = $1 FOR UPDATE")
        .bind(family)
        .execute(&mut *tx)
        .await
        .unwrap();
    tx
}

/// F-73 / I-01, RC-5 (b), interleaving T1/T2 made deterministic. The rotation of R1 holds R1
/// exclusively and waits for the family row (held by the test). The replay of R0 then arrives:
/// it must wait on R1's `FOR SHARE` (not run past it on a stale read), so once the rotation
/// commits it sees R1 used and refuses (`successor_used`) instead of returning a pair whose R1
/// is spent. Without the share lock the replay would read R1 as unused, wait for the family and
/// return the stale pair.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn replay_waits_on_the_successor_share_lock_behind_a_rotation_of_it() {
    let app = local_window_app().await;
    let c = seed(&app, STEAM + 7000, false).await;
    let family_lock = hold_family(&app, c.family).await;

    let rotation = {
        let (state, head) = (app.state.clone(), c.head.clone());
        tokio::spawn(async move { rotate_refresh(&state, &head, "127.0.0.1").await })
    };
    // The rotation holds R1 and waits for the family.
    wait_for_waiter_running(&app, "UPDATE token_families").await;
    let replay = {
        let (state, r0) = (app.state.clone(), c.r0.clone());
        tokio::spawn(async move { rotate_refresh(&state, &r0, "127.0.0.1").await })
    };
    // The replay holds R0 and must wait for R1's share lock, not for the family.
    wait_for_waiter_running(&app, "FOR SHARE").await;
    assert!(!rotation.is_finished() && !replay.is_finished());
    family_lock.commit().await.unwrap();

    assert!(matches!(
        rotation.await.unwrap().unwrap(),
        RefreshOutcome::Rotated { .. }
    ));
    match replay.await.unwrap().unwrap() {
        RefreshOutcome::Reuse { reason, .. } => assert_eq!(reason, ReuseReason::SuccessorUsed),
        RefreshOutcome::Replayed { .. } => panic!("replay returned a pair whose R1 is used"),
        _ => panic!("expected reuse(successor_used)"),
    }
    let revoked: Option<i64> =
        sqlx::query_scalar("SELECT revoked_at FROM token_families WHERE id = $1")
            .bind(c.family)
            .fetch_one(&app.db)
            .await
            .unwrap();
    assert!(revoked.is_some(), "family revoked");
    assert_eq!(nonce_rows(&app, c.family).await, 0, "no armed row left");
    assert_eq!(count(&app, "SELECT count(*) FROM access_tokens").await, 0);
}

/// The mirror order: the replay of R0 holds R0 and R1 (share) and waits for the family; the
/// rotation of R1 arrives, needs R1 exclusively and waits behind the replay. The replay finishes
/// first with the identical pair, then the rotation succeeds.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn rotation_of_the_successor_waits_for_a_replay_that_holds_it_shared() {
    let app = local_window_app().await;
    let c = seed(&app, STEAM + 7001, false).await;
    let family_lock = hold_family(&app, c.family).await;

    let replay = {
        let (state, r0) = (app.state.clone(), c.r0.clone());
        tokio::spawn(async move { rotate_refresh(&state, &r0, "127.0.0.1").await })
    };
    wait_for_waiter_running(&app, "UPDATE token_families").await;
    let rotation = {
        let (state, head) = (app.state.clone(), c.head.clone());
        tokio::spawn(async move { rotate_refresh(&state, &head, "127.0.0.1").await })
    };
    // The rotation's first statement (the presented token's `FOR UPDATE OF t`) waits for the
    // replay's share lock on R1.
    wait_for_waiter_running(&app, "FOR UPDATE OF t").await;
    family_lock.commit().await.unwrap();

    match replay.await.unwrap().unwrap() {
        RefreshOutcome::Replayed { pair, .. } => assert_eq!(pair, c.pair1),
        _ => panic!("expected the identical pair"),
    }
    assert!(matches!(
        rotation.await.unwrap().unwrap(),
        RefreshOutcome::Rotated { .. }
    ));
    let revoked: Option<i64> =
        sqlx::query_scalar("SELECT revoked_at FROM token_families WHERE id = $1")
            .bind(c.family)
            .fetch_one(&app.db)
            .await
            .unwrap();
    assert!(revoked.is_none(), "family stays live");
}

// ------------------------------------------------------------------ secrecy

#[derive(Clone, Default)]
struct LogBuf(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for LogBuf {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for LogBuf {
    type Writer = LogBuf;
    fn make_writer(&'a self) -> LogBuf {
        self.clone()
    }
}

#[tokio::test]
async fn no_token_material_in_logs_or_audit_rows() {
    // A process-wide capture: a thread-local subscriber races with the callsite interest cache
    // that concurrently running tests (no subscriber) populate. Other tests in this binary log
    // into the same buffer; the secrets checked below belong to this test only.
    static LOGS: std::sync::OnceLock<LogBuf> = std::sync::OnceLock::new();
    let buf = LOGS
        .get_or_init(|| {
            let buf = LogBuf::default();
            let sub = tracing_subscriber::fmt()
                .with_writer(buf.clone())
                .with_max_level(tracing::Level::TRACE)
                .finish();
            tracing::subscriber::set_global_default(sub).expect("no other global subscriber");
            buf
        })
        .clone();

    let app = window_app().await;
    let s = app.login(STEAM).await;
    let r0 = s.tokens.refresh_token.clone();
    let p1 = rotate_ok(&app, &r0, PUBLIC_IP).await;
    assert_eq!(refresh_from(&app, &r0, PUBLIC_IP).await.status(), 200); // grace
    assert_eq!(refresh_from(&app, &r0, OTHER_IP).await.status(), 401); // reuse
    // nonce, MAC, epoch were read before the erasure of the revocation; take them from a
    // second family that stays armed
    let s2 = app.login(STEAM + 1).await;
    let q1 = rotate_ok(&app, &s2.tokens.refresh_token, PUBLIC_IP).await;
    let row = sqlx::query("SELECT successor_nonce, used_ip_mac, successor_key_epoch FROM refresh_tokens WHERE token_hash = $1")
        .bind(hash_token(&s2.tokens.refresh_token))
        .fetch_one(&app.db)
        .await
        .unwrap();
    let nonce: Vec<u8> = row.get("successor_nonce");
    let mac: Vec<u8> = row.get("used_ip_mac");
    let epoch: i64 = row.get("successor_key_epoch");
    let _ = refresh_from(&app, &s2.tokens.refresh_token, OTHER_IP).await;
    let _ = csl_api::maintenance::prune(&app.state).await;

    let logs = String::from_utf8_lossy(&buf.0.lock().unwrap()).into_owned();
    let audit: String = sqlx::query_scalar::<_, String>(
        "SELECT coalesce(string_agg(action || ' ' || coalesce(target_id,'') || ' ' || coalesce(ip,'') || ' ' || details::text, E'\\n'), '') FROM audit_log",
    )
    .fetch_one(&app.db)
    .await
    .unwrap();
    assert!(
        logs.contains("refresh token reuse detected"),
        "the reuse was logged"
    );
    let b64 = |b: &[u8]| base64_url(b);
    let secrets = [
        s.tokens.access_token.clone(),
        s.tokens.refresh_token.clone(),
        p1.access_token.clone(),
        p1.refresh_token.clone(),
        s2.tokens.refresh_token.clone(),
        q1.access_token.clone(),
        q1.refresh_token.clone(),
        hex_of(&hash_token(&s.tokens.refresh_token)),
        hex_of(&hash_token(&p1.refresh_token)),
        hex_of(&nonce),
        hex_of(&mac),
        b64(&nonce),
        b64(&mac),
        epoch.to_string(),
    ];
    for secret in &secrets {
        assert!(
            !logs.contains(secret.as_str()),
            "a secret leaked into the logs"
        );
        assert!(
            !audit.contains(secret.as_str()),
            "a secret leaked into an audit row"
        );
    }
}

fn hex_of(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn base64_url(b: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b)
}
