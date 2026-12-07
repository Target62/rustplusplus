//! T2.15: F-45 (realtime sockets close at access-token expiry), F-34 (engine stats), and the
//! code-review backend minors (m-1 batched ingest, m-2 upload state guards, m-5 shutdown
//! goodbye, m-25 typed error reasons).
mod common;

use common::*;
use csl_contracts::realtime::{GoodbyeReason, ServerMessage};
use futures_util::StreamExt;
use std::time::{Duration, Instant};
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

const P1: u64 = 76561198000000001;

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

/// The close frame that follows a `Goodbye`.
async fn expect_close(ws: &mut Ws) -> u16 {
    loop {
        match tokio::time::timeout(Duration::from_secs(5), ws.next()).await {
            Ok(Some(Ok(Message::Close(Some(f))))) => return f.code.into(),
            Ok(Some(Ok(Message::Ping(_) | Message::Pong(_)))) => continue,
            other => panic!("expected a close frame, got {other:?}"),
        }
    }
}

// ------------------------------------------------------------------ F-45

#[tokio::test]
async fn socket_closes_with_token_expired_when_its_access_token_expires() {
    // Periodic re-check an hour away and a long idle timeout: only the expiry timer can close.
    let app = TestApp::spawn_with(|c| {
        c.ws_revalidate = Duration::from_secs(3600);
        c.ws_idle_timeout = Duration::from_secs(3600);
    })
    .await;
    let a = app.login(P1).await;
    let b = app.login(P1).await;
    // Shorten only session `a`'s access token to 1.5 s from now (the family stays valid).
    let started = Instant::now();
    let expires = csl_api::state::now_ms() + 1500;
    let n = sqlx::query("UPDATE access_tokens SET expires_at = $1 WHERE token_hash = $2")
        .bind(expires)
        .bind(csl_api::crypto::hash_token(&a.bearer()))
        .execute(&app.db)
        .await
        .unwrap()
        .rows_affected();
    assert_eq!(n, 1);

    let mut ws_a = ws(&app, &a.bearer()).await;
    let mut ws_b = ws(&app, &b.bearer()).await;
    // Nothing before the deadline...
    assert_eq!(next_msg(&mut ws_a, Duration::from_millis(900)).await, None);
    // ...then `Goodbye { token_expired }` and a close frame, within ~1 s of expiry.
    match next_msg(&mut ws_a, Duration::from_secs(3)).await {
        Some(ServerMessage::Goodbye {
            reason: GoodbyeReason::TokenExpired,
        }) => {}
        other => panic!("expected Goodbye(token_expired), got {other:?}"),
    }
    let took = started.elapsed();
    assert!(
        took >= Duration::from_millis(1400) && took < Duration::from_millis(3000),
        "{took:?}"
    );
    assert_eq!(expect_close(&mut ws_a).await, 1008);
    // The other session's socket (fresh 15-min token) stays open.
    assert_eq!(next_msg(&mut ws_b, Duration::from_millis(300)).await, None);

    // An already-expired token cannot open a socket at all (401 at the upgrade).
    let mut req = format!("{}/v1/realtime", app.ws_base)
        .into_client_request()
        .unwrap();
    req.headers_mut().insert(
        "Sec-WebSocket-Protocol",
        format!("csl.v1, bearer.{}", a.bearer()).parse().unwrap(),
    );
    match connect_async(req).await {
        Err(tokio_tungstenite::tungstenite::Error::Http(r)) => assert_eq!(r.status(), 401),
        other => panic!("expected 401, got {:?}", other.map(|_| ())),
    }
}

