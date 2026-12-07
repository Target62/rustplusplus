//! T2.15: F-45 (realtime sockets close at access-token expiry), F-34 (engine stats), and the
//! code-review backend minors (m-1 batched ingest, m-2 upload state guards, m-5 shutdown
//! goodbye, m-25 typed error reasons).
mod common;

use common::*;
use csl_api::highlights::{EngineSink, HighlightSink};
use csl_contracts::api::{HighlightEngineCounters, Role, TelemetryEngineStats};
use csl_contracts::realtime::{GoodbyeReason, ServerMessage};
use csl_contracts::telemetry::TelemetryEvent;
use futures_util::StreamExt;
use std::time::{Duration, Instant};
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

const P1: u64 = 76561198000000001;
const P2: u64 = 76561198000000002;

type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn ws(app: &TestApp, token: &str) -> Ws {
    ws_at(&app.ws_base, token).await
}

async fn ws_at(ws_base: &str, token: &str) -> Ws {
    let mut req = format!("{ws_base}/v1/realtime")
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

// ------------------------------------------------------------------ F-34

const ADMIN: u64 = 76561198000000099;

async fn engine_app(max_age_ms: i64) -> (TestApp, std::sync::Arc<EngineSink>) {
    engine_app_delayed(max_age_ms, Duration::ZERO).await
}

async fn engine_app_delayed(
    max_age_ms: i64,
    stats_delay: Duration,
) -> (TestApp, std::sync::Arc<EngineSink>) {
    let cell: std::sync::Arc<std::sync::Mutex<Option<std::sync::Arc<EngineSink>>>> =
        Default::default();
    let c2 = cell.clone();
    let app = TestApp::spawn_full(
        |c| c.highlight_max_event_age_ms = max_age_ms,
        None,
        Some(Box::new(move |db| {
            let mut cfg = csl_highlights::EngineConfig::default();
            cfg.ingest.max_event_age_ms = max_age_ms;
            let sink = std::sync::Arc::new(
                EngineSink::new(db.clone(), cfg)
                    .unwrap()
                    .with_stats_delay(stats_delay),
            );
            *c2.lock().unwrap() = Some(sink.clone());
            sink
        })),
    )
    .await;
    let sink = cell.lock().unwrap().clone().unwrap();
    (app, sink)
}

fn aged(mut e: TelemetryEvent, age_ms: i64) -> TelemetryEvent {
    e.occurred_at = now_ms() - age_ms;
    e
}

async fn telemetry_stats(app: &TestApp, s: &Session) -> TelemetryEngineStats {
    let r = app.get(s, "/v1/admin/stats/telemetry").await;
    assert_eq!(r.status(), 200);
    r.json().await.unwrap()
}

#[tokio::test]
async fn engine_stale_and_clock_drops_are_exposed_to_admins() {
    let (app, _sink) = engine_app(60_000).await;
    let admin = app.login_as(ADMIN, &[Role::Admin]).await;
    let editor = app.login_as(ADMIN - 1, &[Role::Editor]).await;
    let player = app.login(P1).await;
    let (sid, secret) = app.register_server(&admin, "s1").await;

    // Before any telemetry: no engine yet, zero totals, the configured age.
    let s = telemetry_stats(&app, &admin).await;
    assert_eq!(s.max_event_age_ms, 60_000);
    assert_eq!(s.totals, HighlightEngineCounters::default());
    assert!(s.servers.is_empty());

    // A start 2 minutes old (accepted and stored by ingest, which allows 72 h) is stale for an
    // engine with a 1-minute window; a fresh kill is fine.
    let events = vec![
        aged(
            match_started(1, "m1", &[("a", "A", &[P1]), ("b", "B", &[P2])]),
            120_000,
        ),
        kill(2, Some("m1"), P1, P2),
    ];
    let r = app.send_batch(sid, &secret, &batch(sid, events)).await;
    assert_eq!(r.status(), 200);

    let s = telemetry_stats(&app, &admin).await;
    assert_eq!(s.servers.len(), 1);
    assert_eq!(s.servers[0].server_id, sid);
    assert_eq!(s.servers[0].counters.received, 2);
    assert_eq!(s.totals.ignored_stale, 1);
    assert_eq!(s.totals.ignored_clock, 1, "stale is a subset of clock");
    assert_eq!(s.totals, s.servers[0].counters);

    // Staff-only, admin role: editors and players are refused.
    assert_eq!(
        app.get(&editor, "/v1/admin/stats/telemetry").await.status(),
        403
    );
    assert_eq!(
        app.get(&player, "/v1/admin/stats/telemetry").await.status(),
        403
    );
}

#[tokio::test]
async fn stats_endpoint_is_404_without_an_engine() {
    let app = TestApp::spawn().await;
    let admin = app.login_as(ADMIN, &[Role::Admin]).await;
    assert_eq!(
        app.get(&admin, "/v1/admin/stats/telemetry").await.status(),
        404
    );
}

#[tokio::test]
async fn restored_engine_uses_the_configured_max_event_age() {
    // Engine A (default 10 min) persists a snapshot; engine B restored from it with a 1-minute
    // window must apply the new window, not the one stored in the snapshot.
    let (app, sink_a) = engine_app(600_000).await;
    let admin = app.login_as(ADMIN, &[Role::Admin]).await;
    let (sid, secret) = app.register_server(&admin, "s1").await;
    let events = vec![match_started(
        1,
        "m1",
        &[("a", "A", &[P1]), ("b", "B", &[P2])],
    )];
    assert_eq!(
        app.send_batch(sid, &secret, &batch(sid, events))
            .await
            .status(),
        200
    );
    assert_eq!(sink_a.save_snapshots().await.unwrap(), 1);

    let mut cfg = csl_highlights::EngineConfig::default();
    cfg.ingest.max_event_age_ms = 60_000;
    let sink_b = EngineSink::new(app.db.clone(), cfg).unwrap();
    sink_b.restore().await.unwrap();
    let old = aged(kill(2, Some("m1"), P1, P2), 120_000);
    let ids = std::collections::HashMap::new();
    sink_b
        .process(csl_api::highlights::SinkBatch {
            server_id: sid,
            events: std::slice::from_ref(&old),
            match_ids: &ids,
            now_ms: now_ms(),
        })
        .await;
    let s = sink_b.live_stats().unwrap();
    assert_eq!(s.max_event_age_ms, 60_000);
    assert_eq!(s.totals.ignored_stale, 1, "{s:?}");
}

/// T2.21: a snapshot written before `restore_with_config` existed (pinned fixture of the
/// engine's own tests, stored config with the old defaults) is restored under the deployment's
/// config: `CSL_HIGHLIGHT_MAX_EVENT_AGE_MS` takes effect, and the stats expose the new
/// `expired_matches` / `state` fields.
#[tokio::test]
async fn old_snapshot_restores_under_the_deployment_config() {
    let app = TestApp::spawn().await;
    let fixture: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/snapshot_v1_2026-12-07.json")).unwrap();
    let sid = csl_contracts::ids::ServerId(uuid::Uuid::new_v4());
    sqlx::query(
        "INSERT INTO highlight_engine_snapshots (server_id, snapshot, taken_at) VALUES ($1,$2,$3)",
    )
    .bind(sid.0)
    .bind(&fixture["snapshot"])
    .bind(now_ms())
    .execute(&app.db)
    .await
    .unwrap();

    let mut cfg = csl_highlights::EngineConfig::default();
    cfg.ingest.max_event_age_ms = 60_000;
    let sink = EngineSink::new(app.db.clone(), cfg).unwrap();
    sink.restore().await.unwrap();
    assert_eq!(sink.engine_count(), 1);

    let old = aged(kill(2, Some("m1"), P1, P2), 120_000);
    let ids = std::collections::HashMap::new();
    sink.process(csl_api::highlights::SinkBatch {
        server_id: sid,
        events: std::slice::from_ref(&old),
        match_ids: &ids,
        now_ms: now_ms(),
    })
    .await;
    let s = sink.live_stats().unwrap();
    assert_eq!(s.max_event_age_ms, 60_000);
    assert_eq!(s.totals.ignored_stale, 1, "{s:?}");
    assert_eq!(s.expired_matches, Some(0));
    assert!(s.state.expect("state summary").servers >= 1);
    sqlx::query("DELETE FROM highlight_engine_snapshots WHERE server_id = $1")
        .bind(sid.0)
        .execute(&app.db)
        .await
        .unwrap();
}

#[test]
fn max_event_age_env_is_validated() {
    let base = |extra: &[(&str, &str)]| {
        let mut m: std::collections::HashMap<String, String> = [
            ("CSL_DATABASE_URL", "postgres://x/y"),
            ("CSL_PUBLIC_BASE_URL", "http://localhost:8080"),
            (
                "CSL_SECRET_KEY",
                "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=",
            ),
        ]
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect();
        for (k, v) in extra {
            m.insert((*k).to_owned(), (*v).to_owned());
        }
        csl_api::config::Config::from_lookup(move |k| m.get(k).cloned())
    };
    assert_eq!(base(&[]).unwrap().highlight_max_event_age_ms, 600_000);
    let c = base(&[("CSL_HIGHLIGHT_MAX_EVENT_AGE_MS", "3600000")]).unwrap();
    assert_eq!(c.highlight_max_event_age_ms, 3_600_000);
    assert_eq!(
        c.highlight_engine_config().ingest.max_event_age_ms,
        3_600_000
    );
    for bad in ["0", "59999", "259200001", "-5", "ten minutes"] {
        assert!(
            base(&[("CSL_HIGHLIGHT_MAX_EVENT_AGE_MS", bad)]).is_err(),
            "{bad}"
        );
    }
}

// ------------------------------------------------------------------ m-2

/// Create an upload for `clip` and store all its parts at the (test) provider; returns the
/// upload id and the completion body.
async fn staged_upload(
    app: &TestApp,
    s: &Session,
    clip: &csl_contracts::clip::ClipMetadata,
) -> (uuid::Uuid, csl_contracts::api::CompleteUploadRequest) {
    use csl_contracts::api::{
        CompleteUploadRequest, CompletedPart, CreateUploadRequest, CreateUploadResponse,
    };
    let r = app
        .post_json(
            s,
            &format!("/v1/clips/{}/upload", clip.id),
            &CreateUploadRequest {
                size_bytes: clip.size_bytes,
                sha256: clip.sha256.clone().unwrap(),
                content_type: "video/mp4".into(),
            },
        )
        .await;
    assert_eq!(r.status(), 200);
    let up: CreateUploadResponse = r.json().await.unwrap();
    let mut parts = vec![];
    for n in 1..=up.part_count {
        let len = if n < up.part_count {
            up.part_size
        } else {
            clip.size_bytes - up.part_size * u64::from(up.part_count - 1)
        };
        let etag = app
            .store
            .put_part(&provider_id(app, up.upload_id.0).await, n, len);
        parts.push(CompletedPart {
            part_number: n,
            etag,
        });
    }
    (up.upload_id.0, CompleteUploadRequest { parts })
}

/// m-2: racing `complete` and `abort` on the same upload never leaves the upload and the clip
/// disagreeing (aborted upload + uploaded clip, or completed after a 204 abort).
#[tokio::test]
async fn concurrent_complete_and_abort_stay_consistent() {
    let app = TestApp::spawn().await;
    let p1 = app.login(P1).await;
    let mut outcomes = std::collections::BTreeMap::new();
    for i in 0..12u8 {
        let clip = sample_clip(i, 6 * 1024 * 1024);
        register_clip(&app, &p1, &clip).await;
        let (upload, body) = staged_upload(&app, &p1, &clip).await;
        let (cpath, apath) = (
            format!("/v1/uploads/{upload}/complete"),
            format!("/v1/uploads/{upload}"),
        );
        let complete = app.post_json(&p1, &cpath, &body);
        let abort = app.delete(&p1, &apath);
        let (c, a) = tokio::join!(complete, abort);
        let (c, a) = (c.status().as_u16(), a.status().as_u16());
        let state: String = sqlx::query_scalar("SELECT state FROM uploads WHERE id = $1")
            .bind(upload)
            .fetch_one(&app.db)
            .await
            .unwrap();
        let clip_status: String =
            sqlx::query_scalar("SELECT upload_status FROM clips WHERE id = $1")
                .bind(clip.id.0)
                .fetch_one(&app.db)
                .await
                .unwrap();
        match state.as_str() {
            "completed" => {
                assert_eq!(c, 200, "completed upload, complete answered {c}");
                assert_eq!(a, 409, "abort after a completed upload must be 409");
                assert_eq!(clip_status, "uploaded");
            }
            "aborted" => {
                assert_eq!(a, 204);
                assert_ne!(c, 200, "complete must not succeed on an aborted upload");
                assert_ne!(clip_status, "uploaded");
            }
            other => panic!("unexpected upload state {other}"),
        }
        *outcomes.entry(state).or_insert(0) += 1;
    }
    eprintln!("complete/abort race outcomes: {outcomes:?}");
}

/// Agent 10 / T3.2 question: the queue hides quarantined clips. Quarantine resets
/// `upload_status`, and since T2.15 the queue also filters `quarantined_at IS NULL` explicitly,
/// so even an inconsistent row (uploaded + quarantined) never shows.
#[tokio::test]
async fn admin_queue_never_lists_a_quarantined_clip() {
    use csl_contracts::api::{AdminClipItem, Page};
    let app = TestApp::spawn().await;
    let p1 = app.login(P1).await;
    let admin = app.login_as(ADMIN, &[Role::Admin]).await;
    let (a, b) = (
        sample_clip(1, 6 * 1024 * 1024),
        sample_clip(2, 6 * 1024 * 1024),
    );
    for c in [&a, &b] {
        register_clip(&app, &p1, c).await;
        upload_clip(&app, &p1, c).await;
    }
    sqlx::query("UPDATE clips SET quarantined_at = $2 WHERE id = $1")
        .bind(b.id.0)
        .bind(now_ms())
        .execute(&app.db)
        .await
        .unwrap();
    let page: Page<AdminClipItem> = app
        .get(&admin, "/v1/admin/highlights")
        .await
        .json()
        .await
        .unwrap();
    let ids: Vec<_> = page.items.iter().map(|i| i.clip.id).collect();
    assert_eq!(ids, vec![a.id]);
}

// ------------------------------------------------------------------ m-1

/// m-1 / H1: the set-based persist keeps the per-event semantics: an event before its match's
/// start stays without match id, events after a start in the same batch get the new match,
/// a kill/revive run applies the last change per player, a round start in between resets
/// everyone, and an event id re-sent under a new seq counts as a duplicate.
#[tokio::test]
async fn set_based_persist_keeps_per_event_semantics() {
    use csl_contracts::ids::SteamId;
    use csl_contracts::telemetry::TelemetryEventKind as K;
    const P3: u64 = 76561198000000003;
    const P4: u64 = 76561198000000004;
    let app = TestApp::spawn().await;
    let admin = app.login_as(ADMIN, &[Role::Admin]).await;
    let (sid, secret) = app.register_server(&admin, "s1").await;
    let in_round = |mut e: TelemetryEvent| {
        e.round = Some(1);
        e
    };
    let revive = |seq, who: u64| {
        in_round(ev(
            seq,
            Some("m"),
            K::PlayerRevived {
                player: SteamId(who),
                reviver: None,
            },
        ))
    };
    let early = kill(1, Some("m"), P1, P3); // before the match exists
    let events = vec![
        early.clone(),
        match_started(2, "m", &[("a", "A", &[P1, P2]), ("b", "B", &[P3, P4])]),
        in_round(ev(3, Some("m"), K::RoundStarted { round: 1 })),
        in_round(kill(4, Some("m"), P1, P3)),
        revive(5, P3),
        in_round(kill(6, Some("m"), P1, P4)),
        in_round(kill(7, Some("m"), P3, P1)),
        in_round(kill(8, Some("m"), P2, P3)),
        revive(9, P3),
    ];
    let r = app.send_batch(sid, &secret, &batch(sid, events)).await;
    assert_eq!(r.status(), 200);
    let ack: csl_contracts::api::TelemetryAck = r.json().await.unwrap();
    assert_eq!((ack.accepted, ack.duplicates, ack.ignored), (9, 0, 0));

    let mid: uuid::Uuid = sqlx::query_scalar("SELECT id FROM matches WHERE match_key = 'm'")
        .fetch_one(&app.db)
        .await
        .unwrap();
    let rows: Vec<(i64, Option<uuid::Uuid>, String, Vec<i64>)> =
        sqlx::query_as("SELECT seq, match_id, kind, involved FROM telemetry_events ORDER BY seq")
            .fetch_all(&app.db)
            .await
            .unwrap();
    assert_eq!(rows.len(), 9);
    assert_eq!(rows[0].1, None, "an event before the start has no match");
    assert!(rows[1..].iter().all(|r| r.1 == Some(mid)), "{rows:?}");
    assert_eq!(rows[1].2, "match_started");
    assert_eq!(rows[3].2, "player_killed");
    assert_eq!(rows[3].3, vec![P1 as i64, P3 as i64]);
    let alive = |steam: u64| {
        let db = app.db.clone();
        async move {
            sqlx::query_scalar::<_, bool>(
                "SELECT alive FROM match_players WHERE match_id = $1 AND steam_id = $2",
            )
            .bind(mid)
            .bind(steam as i64)
            .fetch_one(&db)
            .await
            .unwrap()
        }
    };
    assert!(alive(P2).await);
    assert!(alive(P3).await, "killed twice, revived last");
    assert!(!alive(P4).await);
    assert!(!alive(P1).await);

    // Same event id under a new seq: duplicate. A new round resets alive before the next kill.
    let mut resend = early.clone();
    resend.seq = 10;
    let events = vec![
        resend,
        in_round(ev(11, Some("m"), K::RoundStarted { round: 2 })),
        in_round(kill(12, Some("m"), P3, P2)),
    ];
    let ack: csl_contracts::api::TelemetryAck = app
        .send_batch(sid, &secret, &batch(sid, events))
        .await
        .json()
        .await
        .unwrap();
    assert_eq!((ack.accepted, ack.duplicates), (2, 1));
    assert!(alive(P1).await && alive(P3).await && alive(P4).await);
    assert!(!alive(P2).await);
}

// ------------------------------------------------------------------ m-5

#[tokio::test]
async fn graceful_shutdown_says_goodbye_server_shutdown_to_open_sockets() {
    let app = TestApp::spawn_with(|c| {
        c.ws_revalidate = Duration::from_secs(3600);
        c.ws_idle_timeout = Duration::from_secs(3600);
    })
    .await;
    let a = app.login(P1).await;
    let b = app.login(P2).await;
    // A second server over the same state, with a shutdown signal this test controls.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let server = tokio::spawn(csl_api::serve(app.state.clone(), listener, async {
        let _ = rx.await;
    }));
    let base = format!("ws://{addr}");
    let mut ws_a = ws_at(&base, &a.bearer()).await;
    let mut ws_b = ws_at(&base, &b.bearer()).await;
    assert_eq!(next_msg(&mut ws_a, Duration::from_millis(200)).await, None);

    tx.send(()).unwrap();
    for w in [&mut ws_a, &mut ws_b] {
        match next_msg(w, Duration::from_secs(3)).await {
            Some(ServerMessage::Goodbye {
                reason: GoodbyeReason::ServerShutdown,
            }) => {}
            other => panic!("expected Goodbye(server_shutdown), got {other:?}"),
        }
        assert_eq!(expect_close(w).await, 1001);
    }
    // The graceful drain does not hang on the (now closed) sockets.
    drop((ws_a, ws_b));
    tokio::time::timeout(Duration::from_secs(5), server)
        .await
        .expect("server drained")
        .unwrap()
        .unwrap();
}

// ------------------------------------------------------------------ m-3

#[tokio::test]
async fn verifier_leases_account_for_queueing_inside_the_batch() {
    const MIB: u64 = 1024 * 1024;
    let app = TestApp::spawn_with(|c| {
        c.maintenance.sha256 = csl_api::verifier::VerifierConfig {
            every: None,
            batch: 5,
            max_bytes: 1024 * MIB,
            concurrency: 2,
            max_attempts: 5,
        };
    })
    .await;
    let p1 = app.login(P1).await;
    let mut ids = vec![];
    for i in 0..5u64 {
        let mut c = sample_clip(0, 8 * MIB + i);
        c.sha256 = Some(mem_store::synthetic_sha256(c.size_bytes));
        c.created_at += i as i64;
        c.title = format!("clip {i}");
        register_clip(&app, &p1, &c).await;
        upload_clip(&app, &p1, &c).await;
        ids.push(c.id.0);
    }
    let t0 = csl_api::state::now_ms();
    let r = csl_api::verifier::run_once(&app.state).await.unwrap();
    let t1 = csl_api::state::now_ms();
    assert_eq!((r.claimed, r.verified), (5, 5), "{r:?}");
    // A verified clip keeps the lease its claim wrote. Budget per 8 MiB clip: 120 s timeout
    // + 60 s margin + 2 s of transfer at 4 MiB/s = 182 s; with 2 workers the clip of rank k
    // may start (k-1) * 182 / 2 s after the claim.
    let mut leases: Vec<i64> =
        sqlx::query_scalar("SELECT sha256_next_attempt_at FROM clips WHERE id = ANY($1)")
            .bind(&ids)
            .fetch_all(&app.db)
            .await
            .unwrap();
    leases.sort_unstable();
    for (k, lease) in leases.iter().enumerate() {
        let want = i64::try_from(k).unwrap() * 91_000 + 182_000;
        assert!(
            *lease >= t0 + want - 5 && *lease <= t1 + want + 5,
            "rank {}: lease {} not in [{}, {}]",
            k + 1,
            lease - t0,
            want,
            t1 - t0 + want
        );
    }
}

// ------------------------------------------------------------------ m-4

async fn sha_state(app: &TestApp, id: uuid::Uuid) -> String {
    sqlx::query_scalar("SELECT sha256_verified FROM clips WHERE id = $1")
        .bind(id)
        .fetch_one(&app.db)
        .await
        .unwrap()
}

async fn storage(app: &TestApp, admin: &Session) -> csl_contracts::api::StorageAnalytics {
    let r = app.get(admin, "/v1/admin/storage").await;
    assert_eq!(r.status(), 200);
    r.json().await.unwrap()
}

#[tokio::test]
async fn maintenance_survives_a_panicking_run_and_stops_on_shutdown() {
    const MIB: u64 = 1024 * 1024;
    let app = TestApp::spawn_with(|c| {
        c.maintenance.sha256.every = Some(Duration::from_millis(100));
    })
    .await;
    let p1 = app.login(P1).await;
    let admin = app.login_as(ADMIN, &[Role::Admin]).await;
    let s = storage(&app, &admin).await;
    assert_eq!((s.sha256_pending, s.sha256_oldest_pending_at), (0, None));

    let mut clip = sample_clip(0, 5 * MIB);
    clip.sha256 = Some(mem_store::synthetic_sha256(clip.size_bytes));
    register_clip(&app, &p1, &clip).await;
    upload_clip(&app, &p1, &clip).await;
    // The backlog is visible to admins (the verifier is not running yet).
    let s = storage(&app, &admin).await;
    assert_eq!(s.sha256_pending, 1);
    assert!(s.sha256_oldest_pending_at.is_some_and(|t| t > 0));

    app.store
        .panic_hash
        .store(true, std::sync::atomic::Ordering::Relaxed);
    let panics = csl_api::maintenance::job_panics();
    let m = csl_api::maintenance::spawn(app.state.clone());
    let deadline = Instant::now() + Duration::from_secs(10);
    while csl_api::maintenance::job_panics() == panics {
        assert!(Instant::now() < deadline, "the verifier run did not panic");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    // The loop survived: once the store works and the claim's lease is over, the clip is
    // verified by the same task.
    app.store
        .panic_hash
        .store(false, std::sync::atomic::Ordering::Relaxed);
    sqlx::query("UPDATE clips SET sha256_next_attempt_at = 0 WHERE id = $1")
        .bind(clip.id.0)
        .execute(&app.db)
        .await
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while sha_state(&app, clip.id.0).await != "verified" {
        assert!(Instant::now() < deadline, "verifier stopped after a panic");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let s = storage(&app, &admin).await;
    assert_eq!((s.sha256_pending, s.sha256_oldest_pending_at), (0, None));

    // Graceful shutdown: returns promptly, and no run starts afterwards.
    let t = Instant::now();
    m.shutdown(Duration::from_secs(5)).await;
    assert!(t.elapsed() < Duration::from_secs(2), "{:?}", t.elapsed());
    let mut later = sample_clip(1, 5 * MIB + 1);
    later.sha256 = Some(mem_store::synthetic_sha256(later.size_bytes));
    register_clip(&app, &p1, &later).await;
    upload_clip(&app, &p1, &later).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(sha_state(&app, later.id.0).await, "pending");
}

// ------------------------------------------------------------------ m-8

#[tokio::test]
async fn account_deletion_answers_within_its_budget_on_a_slow_store() {
    const MIB: u64 = 1024 * 1024;
    let app = TestApp::spawn_with(|c| {
        c.account_delete_inline_budget = Duration::from_millis(300);
    })
    .await;
    let p1 = app.login(P1).await;
    let mut keys = vec![];
    for i in 0..3u64 {
        let mut c = sample_clip(0, 5 * MIB + i);
        c.sha256 = Some(mem_store::synthetic_sha256(c.size_bytes));
        c.created_at += i as i64;
        register_clip(&app, &p1, &c).await;
        upload_clip(&app, &p1, &c).await;
        keys.push(format!("clips/{}/{}.mp4", p1.user_id, c.id));
    }
    // Every delete takes 200 ms: the 9 objects (clip, approved copy, thumbnail per clip)
    // would take ~1.8 s inline.
    app.store
        .delete_delay_ms
        .store(200, std::sync::atomic::Ordering::Relaxed);
    let t = Instant::now();
    assert_eq!(app.delete(&p1, "/v1/me").await.status(), 204);
    assert!(
        t.elapsed() < Duration::from_millis(1200),
        "{:?}",
        t.elapsed()
    );
    assert_eq!(app.get(&p1, "/v1/me").await.status(), 401);
    let pending: i64 = sqlx::query_scalar("SELECT count(*) FROM pending_object_deletions")
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert!(pending > 0, "the rest stays queued");
    // The maintenance job finishes the erasure.
    app.store
        .delete_delay_ms
        .store(0, std::sync::atomic::Ordering::Relaxed);
    csl_api::maintenance::run_pending_deletions(&app.state)
        .await
        .unwrap();
    let pending: i64 = sqlx::query_scalar("SELECT count(*) FROM pending_object_deletions")
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert_eq!(pending, 0);
    for k in &keys {
        assert!(app.store.object_size(k).is_none(), "{k} deleted");
    }
}

// ------------------------------------------------------------------ SEC-308

#[tokio::test]
async fn upgrades_after_shutdown_began_are_refused_with_503_retry_after() {
    let app = TestApp::spawn_with(|c| {
        c.ws_revalidate = Duration::from_secs(3600);
        c.ws_idle_timeout = Duration::from_secs(3600);
    })
    .await;
    let a = app.login(P1).await;
    let b = app.login(P2).await;
    let mut open = ws_at(&app.ws_base, &a.bearer()).await;
    assert!(!app.state.hub.is_closing());

    // What the graceful-shutdown signal does (lib.rs `serve`).
    assert_eq!(app.state.hub.shutdown_all(), 1);
    assert!(app.state.hub.is_closing());
    match next_msg(&mut open, Duration::from_secs(3)).await {
        Some(ServerMessage::Goodbye {
            reason: GoodbyeReason::ServerShutdown,
        }) => {}
        other => panic!("expected Goodbye(server_shutdown), got {other:?}"),
    }

    // A socket connecting in the gap before the listener stops: 503 + Retry-After, no socket.
    let mut req = format!("{}/v1/realtime", app.ws_base)
        .into_client_request()
        .unwrap();
    req.headers_mut().insert(
        "Sec-WebSocket-Protocol",
        format!("csl.v1, bearer.{}", b.bearer()).parse().unwrap(),
    );
    match connect_async(req).await {
        Err(tokio_tungstenite::tungstenite::Error::Http(r)) => {
            assert_eq!(r.status(), 503);
            assert!(r.headers().contains_key("retry-after"), "{:?}", r.headers());
        }
        other => panic!("expected 503, got {:?}", other.map(|_| ())),
    }
    assert!(!app.state.hub.is_connected(b.user_id));
}

#[tokio::test]
async fn subscribing_after_shutdown_returns_an_already_revoked_subscription() {
    let hub = csl_api::hub::Hub::new(8);
    let user = csl_contracts::ids::UserId(uuid::Uuid::from_u128(1));
    assert_eq!(hub.shutdown_all(), 0);
    let mut sub = hub.subscribe_as(user, true);
    assert!(
        !hub.is_connected(user),
        "a late subscription is not registered"
    );
    assert_eq!(
        sub.revoked.try_recv().ok(),
        Some(GoodbyeReason::ServerShutdown)
    );
    assert_eq!(
        hub.send(
            user,
            &ServerMessage::Goodbye {
                reason: GoodbyeReason::ServerShutdown
            }
        ),
        0
    );
}

// ------------------------------------------------------------------ SEC-307

#[tokio::test]
async fn admin_telemetry_counters_are_delayed_so_they_do_not_show_live_round_activity() {
    let delay = Duration::from_secs(2);
    let (app, _sink) = engine_app_delayed(600_000, delay).await;
    let admin = app.login_as(ADMIN, &[Role::Admin]).await;
    let (sid, secret) = app.register_server(&admin, "s1").await;

    // First poll: nothing is old enough yet -> empty (not live) view.
    let s = telemetry_stats(&app, &admin).await;
    assert_eq!(s.totals, HighlightEngineCounters::default());
    assert!(s.servers.is_empty());
    assert_eq!(s.max_event_age_ms, 600_000);

    let events = vec![
        match_started(1, "m1", &[("a", "A", &[P1]), ("b", "B", &[P2])]),
        kill(2, Some("m1"), P1, P2),
    ];
    assert_eq!(
        app.send_batch(sid, &secret, &batch(sid, events))
            .await
            .status(),
        200
    );
    // The engine has the events, but polling does not show them while they are younger than
    // the delay, however often we ask (time-based, so robust under a loaded CI machine).
    let sent = Instant::now();
    let margin = Duration::from_millis(500);
    while sent.elapsed() + margin < delay {
        let s = telemetry_stats(&app, &admin).await;
        if sent.elapsed() + margin < delay {
            assert_eq!(
                s.totals.received,
                0,
                "live data leaked after {:?}",
                sent.elapsed()
            );
            assert!(s.servers.is_empty());
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    // Keep polling past the delay (snapshots are taken at most every delay / 4); then the data
    // is served (alerting still works, late).
    while sent.elapsed() < delay + delay / 4 + Duration::from_millis(800) {
        telemetry_stats(&app, &admin).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let s = telemetry_stats(&app, &admin).await;
    assert_eq!(s.totals.received, 2);
    assert_eq!(s.servers.len(), 1);
    assert_eq!(s.servers[0].counters.received, 2);

    // New activity stays hidden for the delay again.
    assert_eq!(
        app.send_batch(sid, &secret, &batch(sid, vec![kill(3, Some("m1"), P2, P1)]))
            .await
            .status(),
        200
    );
    let s = telemetry_stats(&app, &admin).await;
    assert_eq!(s.totals.received, 2, "the third event is not visible yet");
}
