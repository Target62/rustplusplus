//! The real `csl-highlights` engine behind the `HighlightSink` seam: signed telemetry ->
//! server-authored highlight row -> WebSocket push -> clip registration verified (ADR-0014),
//! plus snapshot restore / replay after a restart.
mod common;

use common::*;
use csl_api::highlights::{EngineSink, HighlightSink};
use csl_contracts::api::Role;
use csl_contracts::highlight::{Highlight, HighlightSource};
use csl_contracts::ids::{ServerId, SteamId};
use csl_contracts::realtime::ServerMessage;
use csl_contracts::telemetry::{TelemetryEvent, TelemetryEventKind};
use futures_util::StreamExt;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

type WsStream = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;

const P1: u64 = 76561198000000001;
const P2: u64 = 76561198000000002;
const P3: u64 = 76561198000000003;
const P4: u64 = 76561198000000004;

type SinkCell = Arc<Mutex<Option<Arc<EngineSink>>>>;

async fn spawn_engine_app() -> (TestApp, SinkCell) {
    let cell: SinkCell = Arc::default();
    let c2 = cell.clone();
    let app = TestApp::spawn_full(
        |c| {
            c.highlight_tick = Duration::from_millis(100);
            c.highlight_snapshot_every = Duration::from_secs(1);
        },
        None,
        Some(Box::new(move |db| {
            let sink = Arc::new(
                EngineSink::new(db.clone(), csl_highlights::EngineConfig::default()).unwrap(),
            );
            *c2.lock().unwrap() = Some(sink.clone());
            sink
        })),
    )
    .await;
    (app, cell)
}

fn at(mut e: TelemetryEvent, t: i64, round: Option<u32>) -> TelemetryEvent {
    e.occurred_at = t;
    e.round = round;
    e
}

/// A 2v2 match, round 1, and `kills` by P1 against the two enemies.
fn scenario(base: i64) -> Vec<TelemetryEvent> {
    vec![
        at(
            match_started(
                1,
                "m1",
                &[("a", "Alpha", &[P1, P2]), ("b", "Bravo", &[P3, P4])],
            ),
            base,
            None,
        ),
        at(
            ev(2, Some("m1"), TelemetryEventKind::RoundStarted { round: 1 }),
            base + 100,
            Some(1),
        ),
        at(kill(3, Some("m1"), P1, P3), base + 1_000, Some(1)),
        at(kill(4, Some("m1"), P1, P4), base + 2_500, Some(1)),
    ]
}

/// A later event from the same server: moves the engine's clock past the highlight's window.
fn heartbeat(seq: u64, t: i64) -> TelemetryEvent {
    at(
        ev(
            seq,
            Some("m1"),
            TelemetryEventKind::PlayerConnected {
                player: SteamId(P2),
                display_name: None,
            },
        ),
        t,
        Some(1),
    )
}

async fn ws(app: &TestApp, s: &Session) -> WsStream {
    let mut req = format!("{}/v1/realtime", app.ws_base)
        .into_client_request()
        .unwrap();
    req.headers_mut().insert(
        "Sec-WebSocket-Protocol",
        format!("csl.v1, bearer.{}", s.bearer()).parse().unwrap(),
    );
    connect_async(req).await.unwrap().0
}

async fn until_highlight(ws: &mut WsStream, secs: u64) -> Option<Highlight> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(secs);
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(left, ws.next()).await {
            Ok(Some(Ok(Message::Text(t)))) => {
                if let Ok(ServerMessage::HighlightDetected { highlight }) =
                    serde_json::from_str::<ServerMessage>(&t)
                {
                    return Some(highlight);
                }
            }
            Ok(Some(Ok(_))) => {}
            _ => return None,
        }
    }
}

#[tokio::test]
async fn engine_highlight_is_stored_pushed_and_makes_a_verified_clip() {
    let (app, _cell) = spawn_engine_app().await;
    let _bg = csl_api::highlights::spawn_background(app.state.clone());
    let admin = app.login_as(76561198000000099, &[Role::Admin]).await;
    let (sid, secret) = app.register_server(&admin, "eu-1").await;
    let p1 = app.login(P1).await;
    let p2 = app.login(P2).await;
    let mut ws1 = ws(&app, &p1).await;
    let mut ws2 = ws(&app, &p2).await;

    let base = now_ms() - 3_000;
    let events = scenario(base);
    let kill_ids: Vec<_> = events[2..4].iter().map(|e| e.event_id).collect();
    let r = app.send_batch(sid, &secret, &batch(sid, events)).await;
    assert_eq!(r.status(), 200, "{}", r.text().await.unwrap());
    // nothing final yet: the post-roll has not passed on the server clock
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM highlights")
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert_eq!(n, 0);

    // the server goes on: its clock passes the window -> the engine finalizes
    let r = app
        .send_batch(sid, &secret, &batch(sid, vec![heartbeat(5, base + 40_000)]))
        .await;
    assert_eq!(r.status(), 200, "{}", r.text().await.unwrap());

    let h = until_highlight(&mut ws1, 10)
        .await
        .expect("HighlightDetected for the player");
    assert_eq!(h.player.0, P1);
    assert!(h.score > 0.0 && !h.kinds.is_empty(), "{h:?}");
    assert!(
        kill_ids.iter().all(|k| h.event_ids.contains(k)),
        "highlight cites the kills: {h:?}"
    );
    assert!(h.window.start_ms < h.peak_ms && h.peak_ms <= h.window.end_ms);
    assert_eq!(h.round, Some(1));
    assert!(matches!(
        h.source,
        HighlightSource::Telemetry { verified: true }
    ));
    // the teammate without highlights hears nothing
    assert!(until_highlight(&mut ws2, 1).await.is_none());

    // stored server-authored (ADR-0014) with full context
    let row = sqlx::query_as::<
        _,
        (
            uuid::Uuid,
            i64,
            Option<uuid::Uuid>,
            Option<uuid::Uuid>,
            Option<i32>,
            Vec<String>,
            i64,
            String,
        ),
    >(
        "SELECT id, player_steam_id, match_id, server_id, round, kinds, window_start, status
         FROM highlights",
    )
    .fetch_one(&app.db)
    .await
    .unwrap();
    assert_eq!(row.0, h.id.0);
    assert_eq!(row.1, P1 as i64);
    assert!(row.2.is_some(), "linked to the backend match");
    assert_eq!(row.3, Some(sid.0));
    assert_eq!(row.4, Some(1));
    assert!(!row.5.is_empty());
    assert_eq!(row.6, h.window.start_ms);
    assert_eq!(row.7, "delivered");
    let match_id: uuid::Uuid = sqlx::query_scalar("SELECT id FROM matches")
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert_eq!(h.match_id.map(|m| m.0), Some(match_id));

    // register a clip with that highlight_id -> verified from the server's own row
    let mut clip = sample_clip(9, 6 * 1024 * 1024);
    clip.highlight = Some(h.clone());
    let stored = register_clip(&app, &p1, &clip).await;
    let sh = stored.highlight.expect("highlight on the clip");
    assert_eq!(sh.id, h.id);
    assert_eq!(sh.kinds, h.kinds);
    assert!(matches!(
        sh.source,
        HighlightSource::Telemetry { verified: true }
    ));
    // somebody else citing P1's highlight does not get verified
    let mut theirs = sample_clip(10, 6 * 1024 * 1024);
    theirs.highlight = Some(h.clone());
    let stored = register_clip(&app, &p2, &theirs).await;
    assert!(
        !matches!(
            stored.highlight.map(|x| x.source),
            Some(HighlightSource::Telemetry { verified: true })
        ),
        "another player's highlight must not verify"
    );
}

#[tokio::test]
async fn highlight_for_a_player_without_an_account_is_kept_for_admins() {
    let (app, _cell) = spawn_engine_app().await;
    let _bg = csl_api::highlights::spawn_background(app.state.clone());
    let admin = app.login_as(76561198000000099, &[Role::Admin]).await;
    let (sid, secret) = app.register_server(&admin, "eu-1").await;
    let base = now_ms() - 3_000;
    let mut events = scenario(base);
    events.push(heartbeat(5, base + 40_000));
    let r = app.send_batch(sid, &secret, &batch(sid, events)).await;
    assert_eq!(r.status(), 200, "{}", r.text().await.unwrap());
    for _ in 0..100 {
        let row: Option<(Option<uuid::Uuid>, String)> =
            sqlx::query_as("SELECT user_id, status FROM highlights")
                .fetch_optional(&app.db)
                .await
                .unwrap();
        if let Some((user, status)) = row {
            assert!(user.is_none(), "nobody owns it yet");
            assert_eq!(status, "detected");
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("highlight not stored");
}

#[tokio::test]
async fn engine_state_survives_a_restart_via_snapshot_and_replay() {
    let (app, cell) = spawn_engine_app().await;
    let admin = app.login_as(76561198000000099, &[Role::Admin]).await;
    let (sid, secret) = app.register_server(&admin, "eu-1").await;
    let live = cell.lock().unwrap().clone().unwrap();

    let base = now_ms() - 3_000;
    let events = scenario(base);
    let (first, second) = events.split_at(3); // start, round start, first kill
    let r = app
        .send_batch(sid, &secret, &batch(sid, first.to_vec()))
        .await;
    assert_eq!(r.status(), 200);
    assert_eq!(live.save_snapshots().await.unwrap(), 1);
    // the second kill arrives after the snapshot was taken ("crash before the next snapshot")
    let r = app
        .send_batch(sid, &secret, &batch(sid, second.to_vec()))
        .await;
    assert_eq!(r.status(), 200);
    let want: Vec<_> = events[2..4].iter().map(|e| e.event_id).collect();

    // a fresh process: restore snapshot + replay telemetry received since
    let revived = EngineSink::new(app.db.clone(), csl_highlights::EngineConfig::default()).unwrap();
    assert!(revived.restore().await.unwrap().is_empty());
    assert_eq!(revived.engine_count(), 1);

    // restore is idempotent on re-delivery: the same events again change nothing
    let again = revived
        .process(csl_api::highlights::SinkBatch {
            server_id: sid,
            events: &events,
            match_ids: &Default::default(),
            now_ms: now_ms(),
        })
        .await;
    assert!(again.is_empty());

    let done = revived.tick(now_ms() + 120_000).await;
    assert_eq!(done.len(), 1, "{done:?}");
    let (server, h) = &done[0];
    assert_eq!(*server, sid);
    assert_eq!(h.player.0, P1);
    assert!(
        want.iter().all(|k| h.event_ids.contains(k)),
        "both kills (one only via replay) are in the highlight: {h:?}"
    );

    // same result as an engine that never restarted
    let reference = live.tick(now_ms() + 120_000).await;
    assert_eq!(reference.len(), 1);
    assert_eq!(reference[0].1.id, h.id, "deterministic id");
    assert_eq!(reference[0].1.event_ids, h.event_ids);
    let _ = ServerId::new();
}
