mod common;

use common::*;
use csl_contracts::api::{ApiError, Role, TelemetryAck};
use csl_contracts::ids::{HighlightId, MatchId, ServerId};
use csl_contracts::realtime::{ClientMessage, GoodbyeReason, LiveMatch, ServerMessage};
use csl_contracts::telemetry::{TelemetryEvent, TelemetryEventKind};
use futures_util::{SinkExt, StreamExt};
use std::time::Duration;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

const P1: u64 = 76561198000000001;
const P2: u64 = 76561198000000002;
const P3: u64 = 76561198000000003;
const P4: u64 = 76561198000000004;

type Ws = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;

async fn admin_and_server(app: &TestApp) -> (Session, ServerId, String) {
    let admin = app.login_as(76561198000000099, &[Role::Admin]).await;
    let (sid, secret) = app.register_server(&admin, "eu-1").await;
    (admin, sid, secret)
}

async fn ack(r: reqwest::Response) -> TelemetryAck {
    let status = r.status();
    let text = r.text().await.unwrap();
    assert_eq!(status, 200, "{text}");
    serde_json::from_str(&text).unwrap()
}

async fn count(app: &TestApp, table: &str) -> i64 {
    sqlx::query_scalar(&format!("SELECT count(*) FROM {table}"))
        .fetch_one(&app.db)
        .await
        .unwrap()
}

// ------------------------------------------------------------------ telemetry

#[tokio::test]
async fn signed_batch_is_accepted_and_state_is_built() {
    let app = TestApp::spawn().await;
    let (_a, sid, secret) = admin_and_server(&app).await;
    let events = vec![
        match_started(
            1,
            "m1",
            &[("a", "Alpha", &[P1, P2]), ("b", "Bravo", &[P3, P4])],
        ),
        ev(2, Some("m1"), TelemetryEventKind::RoundStarted { round: 1 }),
        kill(3, Some("m1"), P1, P3),
        kill(4, Some("m1"), P1, P4),
        ev(
            5,
            Some("m1"),
            TelemetryEventKind::RoundEnded {
                round: 1,
                winner_team_key: Some("a".into()),
            },
        ),
    ];
    let a = ack(app.send_batch(sid, &secret, &batch(sid, events)).await).await;
    assert_eq!(
        a,
        TelemetryAck {
            accepted: 5,
            duplicates: 0,
            ignored: 0
        }
    );
    assert_eq!(count(&app, "telemetry_events").await, 5);
    assert_eq!(count(&app, "matches").await, 1);
    assert_eq!(count(&app, "match_players").await, 4);
    assert_eq!(count(&app, "tournaments").await, 1);
    let (round, status, ext): (Option<i32>, String, Option<String>) =
        sqlx::query_as("SELECT current_round, status, external_ref FROM matches")
            .fetch_one(&app.db)
            .await
            .unwrap();
    assert_eq!(
        (round, status.as_str(), ext.as_deref()),
        (Some(1), "live", Some("8v8gg-1234"))
    );
    let (score_a, score_b): (i32, i32) = sqlx::query_as(
        "SELECT (SELECT score FROM match_teams WHERE team_key='a'), (SELECT score FROM match_teams WHERE team_key='b')",
    )
    .fetch_one(&app.db)
    .await
    .unwrap();
    assert_eq!((score_a, score_b), (1, 0));
    let dead: i64 = sqlx::query_scalar("SELECT count(*) FROM match_players WHERE NOT alive")
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert_eq!(dead, 2);
    let seen: Option<i64> = sqlx::query_scalar("SELECT last_seen_at FROM game_servers")
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert!(seen.is_some());
    // events keep their match linkage and the involved players
    let linked: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM telemetry_events WHERE match_id IS NOT NULL AND kind = 'player_killed' AND cardinality(involved) = 2",
    )
    .fetch_one(&app.db)
    .await
    .unwrap();
    assert_eq!(linked, 2);

    // next round resets alive state; match end is recorded
    let events = vec![
        ev(6, Some("m1"), TelemetryEventKind::RoundStarted { round: 2 }),
        ev(
            7,
            Some("m1"),
            TelemetryEventKind::MatchEnded {
                winner_team_key: Some("a".into()),
                reason: Some("score".into()),
            },
        ),
    ];
    ack(app.send_batch(sid, &secret, &batch(sid, events)).await).await;
    let dead: i64 = sqlx::query_scalar("SELECT count(*) FROM match_players WHERE NOT alive")
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert_eq!(dead, 0);
    let (st, w): (String, Option<String>) =
        sqlx::query_as("SELECT status, winner_team_key FROM matches")
            .fetch_one(&app.db)
            .await
            .unwrap();
    assert_eq!((st.as_str(), w.as_deref()), ("ended", Some("a")));
}

#[tokio::test]
async fn replays_duplicates_and_late_events() {
    let app = TestApp::spawn().await;
    let (_a, sid, secret) = admin_and_server(&app).await;
    let b = batch(sid, vec![kill(10, None, P1, P2), kill(11, None, P1, P2)]);
    let ts = now_s();
    assert_eq!(
        ack(app.send_batch_at(sid, &secret, &b, ts).await).await,
        TelemetryAck {
            accepted: 2,
            duplicates: 0,
            ignored: 0
        }
    );
    // byte-identical replay of a captured request
    assert_eq!(
        ack(app.send_batch_at(sid, &secret, &b, ts).await).await,
        TelemetryAck {
            accepted: 0,
            duplicates: 2,
            ignored: 0
        }
    );
    assert_eq!(count(&app, "telemetry_events").await, 2);

    // late event: lower seq than already stored, never seen before -> accepted
    let late = kill(5, None, P2, P1);
    assert_eq!(
        ack(app
            .send_batch(sid, &secret, &batch(sid, vec![late.clone()]))
            .await)
        .await,
        TelemetryAck {
            accepted: 1,
            duplicates: 0,
            ignored: 0
        }
    );
    // same seq, different event -> duplicate by (server, seq)
    let clash = kill(10, None, P3, P4);
    // same event id under a new seq -> duplicate by event_id
    let mut same_id = kill(500, None, P1, P2);
    same_id.event_id = late.event_id;
    // (a batch must have strictly increasing seq: csl_telemetry::batch::validate_batch)
    let mixed = batch(sid, vec![clash, kill(12, None, P1, P2), same_id]);
    assert_eq!(
        ack(app.send_batch(sid, &secret, &mixed).await).await,
        TelemetryAck {
            accepted: 1,
            duplicates: 2,
            ignored: 0
        }
    );
    assert_eq!(count(&app, "telemetry_events").await, 4);
    // empty batch is fine
    assert_eq!(
        ack(app.send_batch(sid, &secret, &batch(sid, vec![])).await)
            .await
            .accepted,
        0
    );
}

/// ADR-0011 C-10: the signature does not cover `X-CSL-Server`, so the backend must verify with
/// the header server's secret **and** require `X-CSL-Server == body.server_id`.
#[tokio::test]
async fn server_header_must_match_body_and_signing_secret() {
    let app = TestApp::spawn().await;
    let (admin, sid_a, secret_a) = admin_and_server(&app).await;
    let (sid_b, secret_b) = app.register_server(&admin, "eu-2").await;
    let body_a = batch(sid_a, vec![kill(1, None, P1, P2)]);
    let body_b = batch(sid_b, vec![kill(1, None, P1, P2)]);
    // A's secret, header claims B, body claims A: verified with B's secret -> 401.
    assert_eq!(
        app.send_batch(sid_b, &secret_a, &body_a).await.status(),
        401
    );
    // A's secret, header A, body claims B: authentic but mismatched -> 400.
    let r = app.send_batch(sid_a, &secret_a, &body_b).await;
    assert_eq!(r.status(), 400);
    assert_eq!(
        r.json::<ApiError>().await.unwrap().code,
        "validation_failed"
    );
    // B's secret, header B, body A -> 400 as well.
    assert_eq!(
        app.send_batch(sid_b, &secret_b, &body_a).await.status(),
        400
    );
    assert_eq!(count(&app, "telemetry_events").await, 0);
    // Consistent triples work.
    assert_eq!(
        ack(app.send_batch(sid_b, &secret_b, &body_b).await)
            .await
            .accepted,
        1
    );
}

/// ADR-0011 C-4: a kind from a newer plugin is ignored and counted; the rest of the batch is
/// processed.
#[tokio::test]
async fn unknown_event_kinds_are_ignored_not_rejected() {
    let app = TestApp::spawn().await;
    let (_a, sid, secret) = admin_and_server(&app).await;
    let known = kill(1, None, P1, P2);
    let mut body = serde_json::to_value(batch(sid, vec![known])).unwrap();
    body["events"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({
            "event_id": uuid::Uuid::now_v7(), "seq": 2, "occurred_at": now_ms(),
            "kind": {"type": "vehicle_destroyed", "vehicle": "minicopter"}
        }));
    let raw = serde_json::to_vec(&body).unwrap();
    assert_eq!(
        ack(app.send_raw_batch(sid, &secret, raw, now_s()).await).await,
        TelemetryAck {
            accepted: 1,
            duplicates: 0,
            ignored: 1
        }
    );
    assert_eq!(count(&app, "telemetry_events").await, 1);
}

#[tokio::test]
async fn bad_signatures_and_headers_are_rejected_without_side_effects() {
    let app = TestApp::spawn().await;
    let (_a, sid, secret) = admin_and_server(&app).await;
    let b = batch(sid, vec![kill(1, None, P1, P2)]);
    let body = serde_json::to_vec(&b).unwrap();
    let ts = now_s();

    async fn code(r: reqwest::Response) -> (u16, String) {
        let s = r.status().as_u16();
        (
            s,
            r.json::<ApiError>()
                .await
                .map(|e| e.code)
                .unwrap_or_default(),
        )
    }
    // wrong secret
    assert_eq!(
        code(app.send_batch(sid, "not-the-secret", &b).await).await,
        (401, "unauthorized".into())
    );
    // signature computed over a different body
    let sig = csl_telemetry::signing::sign(secret.as_bytes(), &ts.to_string(), b"{}");
    let r = app
        .client
        .post(app.url("/v1/telemetry/batch"))
        .header("X-CSL-Server", sid.to_string())
        .header("X-CSL-Timestamp", ts.to_string())
        .header("X-CSL-Signature", sig)
        .body(body.clone())
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401);
    // skew
    assert_eq!(
        code(app.send_batch_at(sid, &secret, &b, ts - 400).await)
            .await
            .0,
        401
    );
    assert_eq!(
        code(app.send_batch_at(sid, &secret, &b, ts + 400).await)
            .await
            .0,
        401
    );
    // missing headers
    let r = app
        .client
        .post(app.url("/v1/telemetry/batch"))
        .body(body.clone())
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401);
    // unknown server
    let ghost = ServerId::new();
    assert_eq!(
        code(app.send_raw_batch(ghost, &secret, body.clone(), ts).await)
            .await
            .0,
        401
    );
    // no bearer token path: a user token is not accepted for telemetry
    let user = app.login(P1).await;
    let r = app
        .client
        .post(app.url("/v1/telemetry/batch"))
        .bearer_auth(user.bearer())
        .body(body.clone())
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401);
    assert_eq!(count(&app, "telemetry_events").await, 0);

    // authentic signature but invalid content -> 400
    let mut wrong_server = b.clone();
    wrong_server.server_id = ServerId::new();
    assert_eq!(
        code(app.send_batch(sid, &secret, &wrong_server).await).await,
        (400, "validation_failed".into())
    );
    let mut proto = b.clone();
    proto.protocol = 99;
    assert_eq!(app.send_batch(sid, &secret, &proto).await.status(), 400);
    assert_eq!(
        app.send_raw_batch(sid, &secret, b"{not json".to_vec(), ts)
            .await
            .status(),
        400
    );
    let too_many = batch(sid, (0..501).map(|i| kill(i + 1, None, P1, P2)).collect());
    assert_eq!(app.send_batch(sid, &secret, &too_many).await.status(), 400);
    let no_key = batch(sid, vec![match_started(1, "x", &[("a", "A", &[P1])])]);
    let mut no_key = no_key;
    no_key.events[0].match_key = None;
    assert_eq!(app.send_batch(sid, &secret, &no_key).await.status(), 400);
    let mut future = b.clone();
    future.events[0].occurred_at = now_ms() + 7_200_000;
    assert_eq!(app.send_batch(sid, &secret, &future).await.status(), 400);
    assert_eq!(count(&app, "telemetry_events").await, 0);

    // body limit: 1 MiB
    let huge = vec![b' '; 1024 * 1024 + 1];
    let r = app.send_raw_batch(sid, &secret, huge, ts).await;
    assert_eq!(r.status(), 413);

    // a good one still works afterwards
    assert_eq!(
        ack(app.send_batch(sid, &secret, &b).await).await.accepted,
        1
    );
}

#[tokio::test]
async fn secret_rotation_and_deactivation() {
    let app = TestApp::spawn().await;
    let (admin, sid, secret) = admin_and_server(&app).await;
    assert_eq!(
        ack(app
            .send_batch(sid, &secret, &batch(sid, vec![kill(1, None, P1, P2)]))
            .await)
        .await
        .accepted,
        1
    );

    // secret is encrypted at rest and decryptable only with the server key
    let enc: Vec<u8> = sqlx::query_scalar("SELECT secret_enc FROM game_servers")
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert!(!String::from_utf8_lossy(&enc).contains(&secret));
    let sb = csl_api::crypto::SecretBox::new(&[7u8; 32]);
    assert_eq!(sb.open(sid.0.as_bytes(), &enc).unwrap(), secret.as_bytes());
    assert!(
        sb.open(ServerId::new().0.as_bytes(), &enc).is_err(),
        "bound to the server id"
    );

    let r = app
        .post_json(
            &admin,
            &format!("/v1/admin/servers/{sid}/rotate"),
            &serde_json::json!({}),
        )
        .await;
    assert_eq!(r.status(), 200);
    let rotated: csl_contracts::api::ServerSecret = r.json().await.unwrap();
    assert_eq!(rotated.server_id, sid);
    assert_ne!(rotated.secret, secret);
    // SEC-028 / rotation grace: the old secret keeps working for CSL_SECRET_ROTATION_GRACE_S
    // (default 15 min) so the plugin can be reconfigured without losing telemetry ...
    let (prev, until): (Option<Vec<u8>>, Option<i64>) = sqlx::query_as(
        "SELECT prev_secret_enc, prev_secret_expires_at FROM game_servers WHERE id = $1",
    )
    .bind(sid.0)
    .fetch_one(&app.db)
    .await
    .unwrap();
    assert_eq!(
        sb.open(sid.0.as_bytes(), &prev.unwrap()).unwrap(),
        secret.as_bytes()
    );
    let grace = until.unwrap() - now_ms();
    assert!(
        (14 * 60_000..=15 * 60_000 + 5_000).contains(&grace),
        "{grace}"
    );
    assert_eq!(
        ack(app
            .send_batch(sid, &secret, &batch(sid, vec![kill(2, None, P1, P2)]))
            .await)
        .await
        .accepted,
        1
    );
    // new secret works; seq restarts at 1 after rotation without colliding with old rows
    assert_eq!(
        ack(app
            .send_batch(
                sid,
                &rotated.secret,
                &batch(sid, vec![kill(1, None, P1, P2)])
            )
            .await)
        .await
        .accepted,
        1
    );
    assert_eq!(count(&app, "telemetry_events").await, 3);
    // ... and is rejected once the grace period is over.
    sqlx::query("UPDATE game_servers SET prev_secret_expires_at = $2 WHERE id = $1")
        .bind(sid.0)
        .bind(now_ms() - 1)
        .execute(&app.db)
        .await
        .unwrap();
    assert_eq!(
        app.send_batch(sid, &secret, &batch(sid, vec![kill(3, None, P1, P2)]))
            .await
            .status(),
        401
    );

    let r = app
        .delete(&admin, &format!("/v1/admin/servers/{sid}"))
        .await;
    assert_eq!(r.status(), 204);
    assert_eq!(
        app.send_batch(
            sid,
            &rotated.secret,
            &batch(sid, vec![kill(9, None, P1, P2)])
        )
        .await
        .status(),
        401
    );
    let audited: i64 =
        sqlx::query_scalar("SELECT count(*) FROM audit_log WHERE action LIKE 'server.%'")
            .fetch_one(&app.db)
            .await
            .unwrap();
    assert_eq!(audited, 3);
    // secrets never end up in the audit log
    let dump: String = sqlx::query_scalar("SELECT string_agg(details::text, ',') FROM audit_log")
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert!(!dump.contains(&secret) && !dump.contains(&rotated.secret));

    // SEC-028: rotating a deactivated server does not re-activate it.
    let r = app
        .post_json(
            &admin,
            &format!("/v1/admin/servers/{sid}/rotate"),
            &serde_json::json!({}),
        )
        .await;
    assert_eq!(r.status(), 200);
    let again: csl_contracts::api::ServerSecret = r.json().await.unwrap();
    let active: bool = sqlx::query_scalar("SELECT active FROM game_servers WHERE id = $1")
        .bind(sid.0)
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert!(!active);
    assert_eq!(
        app.send_batch(
            sid,
            &again.secret,
            &batch(sid, vec![kill(10, None, P1, P2)])
        )
        .await
        .status(),
        401
    );
}

#[tokio::test]
async fn highlight_sink_receives_only_new_events_and_results_are_stored() {
    let app = TestApp::spawn().await;
    let (_a, sid, secret) = admin_and_server(&app).await;
    let user = app.login(P1).await;
    let k1 = kill(1, None, P1, P2);
    let k2 = kill(2, None, P1, P2);
    let h = highlight_for(P1, &[&k1, &k2], None);
    let h_id = h.id;
    {
        let mut slot = app.sink.f.lock().unwrap();
        let mut once = Some(h);
        *slot = Some(Box::new(move |b| {
            assert_eq!(b.events.len(), 2);
            once.take().into_iter().collect()
        }));
    }
    let b = batch(sid, vec![k1.clone(), k2.clone()]);
    let ts = now_s();
    ack(app.send_batch_at(sid, &secret, &b, ts).await).await;
    // replay: nothing new, so the sink is not invoked with events (and the closure above would
    // assert on a non-2 length)
    ack(app.send_batch_at(sid, &secret, &b, ts).await).await;
    assert_eq!(app.sink.seen_events.lock().unwrap().len(), 2);

    let (uid, player, score, status): (uuid::Uuid, i64, f32, String) = sqlx::query_as(
        "SELECT user_id, player_steam_id, score, status FROM highlights WHERE id = $1",
    )
    .bind(h_id.0)
    .fetch_one(&app.db)
    .await
    .unwrap();
    assert_eq!(
        (uid, player as u64, score, status.as_str()),
        (user.user_id.0, P1, 72.5, "detected")
    );
}

#[tokio::test]
async fn live_match_endpoint_tracks_state() {
    let app = TestApp::spawn().await;
    let (_a, sid, secret) = admin_and_server(&app).await;
    let p1 = app.login(P1).await;
    let outsider = app.login(P4 + 100).await;
    let r = app.get(&p1, "/v1/matches/live").await;
    assert_eq!(r.status(), 200);
    assert!(r.json::<Option<LiveMatch>>().await.unwrap().is_none());

    let events = vec![
        match_started(
            1,
            "m1",
            &[("a", "Alpha", &[P1, P2]), ("b", "Bravo", &[P3, P4])],
        ),
        ev(2, Some("m1"), TelemetryEventKind::RoundStarted { round: 1 }),
        kill(3, Some("m1"), P1, P3),
        ev(
            4,
            Some("m1"),
            TelemetryEventKind::RoundEnded {
                round: 1,
                winner_team_key: Some("a".into()),
            },
        ),
    ];
    ack(app.send_batch(sid, &secret, &batch(sid, events)).await).await;
    let live: LiveMatch = app
        .get(&p1, "/v1/matches/live")
        .await
        .json::<Option<LiveMatch>>()
        .await
        .unwrap()
        .unwrap();
    assert_eq!(live.round, Some(1));
    assert_eq!(live.own_team_key.as_deref(), Some("a"));
    assert_eq!(live.tournament_name.as_deref(), Some("CSL Spring Cup"));
    assert_eq!(live.map.as_deref(), Some(TEST_MAP), "F-19");
    let a = live.teams.iter().find(|t| t.team_key == "a").unwrap();
    let b = live.teams.iter().find(|t| t.team_key == "b").unwrap();
    // ADR-0012 (SEC-003): the live alive count is withheld from players.
    assert_eq!((a.score, a.alive, a.size), (1, None, 2));
    assert_eq!((b.score, b.alive, b.size), (0, None, 2));
    assert!(
        app.get(&outsider, "/v1/matches/live")
            .await
            .json::<Option<LiveMatch>>()
            .await
            .unwrap()
            .is_none()
    );

    ack(app
        .send_batch(
            sid,
            &secret,
            &batch(
                sid,
                vec![ev(
                    5,
                    Some("m1"),
                    TelemetryEventKind::MatchEnded {
                        winner_team_key: None,
                        reason: None,
                    },
                )],
            ),
        )
        .await)
    .await;
    assert!(
        app.get(&p1, "/v1/matches/live")
            .await
            .json::<Option<LiveMatch>>()
            .await
            .unwrap()
            .is_none()
    );
}

/// F-19: the map name is optional (null when the plugin does not know it), validated as a short
/// printable string, persisted on the match and never overwritten by a later start without one.
#[tokio::test]
async fn match_map_is_optional_validated_and_persisted() {
    let app = TestApp::spawn().await;
    let (_a, sid, secret) = admin_and_server(&app).await;
    let p1 = app.login(P1).await;
    let with_map = |seq, key: &str, map: Option<&str>| {
        let mut e = match_started(seq, key, &[("a", "Alpha", &[P1]), ("b", "Bravo", &[P2])]);
        if let TelemetryEventKind::MatchStarted { map: m, .. } = &mut e.kind {
            *m = map.map(str::to_owned);
        }
        e
    };
    let map_of = |key: &'static str| {
        let db = app.db.clone();
        async move {
            sqlx::query_scalar::<_, Option<String>>("SELECT map FROM matches WHERE match_key = $1")
                .bind(key)
                .fetch_one(&db)
                .await
                .unwrap()
        }
    };

    // Invalid names reject the batch (400) without side effects.
    for bad in ["", "   ", "line\nbreak", "\u{202E}gnirts", &"m".repeat(65)] {
        let r = app
            .send_batch(
                sid,
                &secret,
                &batch(sid, vec![with_map(1, "bad", Some(bad))]),
            )
            .await;
        assert_eq!(r.status(), 400, "{bad:?}");
    }
    assert_eq!(count(&app, "matches").await, 0);

    // Unknown map: stored as NULL, omitted from the live view.
    ack(app
        .send_batch(sid, &secret, &batch(sid, vec![with_map(1, "m-none", None)]))
        .await)
    .await;
    assert_eq!(map_of("m-none").await, None);
    let live: LiveMatch = app
        .get(&p1, "/v1/matches/live")
        .await
        .json::<Option<LiveMatch>>()
        .await
        .unwrap()
        .unwrap();
    assert_eq!(live.map, None);
    let raw: serde_json::Value = app.get(&p1, "/v1/matches/live").await.json().await.unwrap();
    assert!(
        raw.get("map").is_none(),
        "None is omitted on the wire: {raw}"
    );

    // 64 characters is the maximum; a re-sent start without a map keeps the stored one.
    let long = "M".repeat(64);
    ack(app
        .send_batch(
            sid,
            &secret,
            &batch(sid, vec![with_map(2, "m-long", Some(&long))]),
        )
        .await)
    .await;
    assert_eq!(map_of("m-long").await.as_deref(), Some(long.as_str()));
    ack(app
        .send_batch(sid, &secret, &batch(sid, vec![with_map(3, "m-long", None)]))
        .await)
    .await;
    assert_eq!(map_of("m-long").await.as_deref(), Some(long.as_str()));
}

// ------------------------------------------------------------------ realtime

/// How the test client presents its access token on the upgrade request.
#[derive(Clone, Copy, PartialEq, Eq)]
enum WsAuth {
    /// `Sec-WebSocket-Protocol: csl.v1, bearer.<token>` (the desktop's way).
    Subprotocol,
    /// `Authorization: Bearer <token>` (non-browser clients).
    Header,
    /// `?access_token=<token>`: refused since SEC-013.
    Query,
    /// No token at all.
    None,
}

async fn ws_connect_with(
    app: &TestApp,
    token: &str,
    auth: WsAuth,
) -> Result<(Ws, Option<String>), tokio_tungstenite::tungstenite::Error> {
    let url = if auth == WsAuth::Query {
        format!("{}/v1/realtime?access_token={token}", app.ws_base)
    } else {
        format!("{}/v1/realtime", app.ws_base)
    };
    let mut req = url.into_client_request().unwrap();
    match auth {
        WsAuth::Subprotocol => {
            req.headers_mut().insert(
                "Sec-WebSocket-Protocol",
                format!("csl.v1, bearer.{token}").parse().unwrap(),
            );
        }
        WsAuth::Header => {
            req.headers_mut()
                .insert("Authorization", format!("Bearer {token}").parse().unwrap());
        }
        WsAuth::Query | WsAuth::None => {}
    }
    let (ws, resp) = connect_async(req).await?;
    let proto = resp
        .headers()
        .get("sec-websocket-protocol")
        .map(|v| v.to_str().unwrap().to_owned());
    Ok((ws, proto))
}

async fn ws_connect(app: &TestApp, s: &Session) -> Ws {
    ws_connect_with(app, &s.bearer(), WsAuth::Subprotocol)
        .await
        .unwrap()
        .0
}

async fn next_msg(ws: &mut Ws) -> ServerMessage {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        let m = tokio::time::timeout(left, ws.next())
            .await
            .expect("timed out waiting for a message")
            .expect("socket closed")
            .expect("ws error");
        match m {
            Message::Text(t) => return serde_json::from_str(&t).expect("valid ServerMessage"),
            Message::Ping(_) | Message::Pong(_) => continue,
            other => panic!("unexpected frame {other:?}"),
        }
    }
}

async fn expect_no_msg(ws: &mut Ws, ms: u64) {
    loop {
        match tokio::time::timeout(Duration::from_millis(ms), ws.next()).await {
            Err(_) => return,
            Ok(Some(Ok(Message::Ping(_) | Message::Pong(_)))) => continue,
            Ok(other) => panic!("unexpected {other:?}"),
        }
    }
}

async fn send_client(ws: &mut Ws, m: &ClientMessage) {
    ws.send(Message::Text(serde_json::to_string(m).unwrap().into()))
        .await
        .unwrap();
}

async fn expect_close(ws: &mut Ws, secs: u64) -> Option<u16> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(secs);
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(left, ws.next()).await {
            Err(_) => panic!("socket not closed in time"),
            Ok(None) | Ok(Some(Err(_))) => return None,
            Ok(Some(Ok(Message::Close(f)))) => return f.map(|f| u16::from(f.code)),
            Ok(Some(Ok(_))) => continue,
        }
    }
}

#[tokio::test]
async fn ws_hello_ping_pong_and_auth_modes() {
    let app = TestApp::spawn().await;
    let s = app.login(P1).await;

    let (mut ws, proto) = ws_connect_with(&app, &s.bearer(), WsAuth::Subprotocol)
        .await
        .unwrap();
    assert_eq!(proto.as_deref(), Some("csl.v1"));
    match next_msg(&mut ws).await {
        ServerMessage::Hello {
            protocol,
            server_time_ms,
        } => {
            assert_eq!(protocol, csl_contracts::PROTOCOL_VERSION);
            assert!((server_time_ms - now_ms()).abs() < 5_000);
        }
        other => panic!("first message must be Hello, got {other:?}"),
    }
    let t0 = now_ms();
    send_client(&mut ws, &ClientMessage::Ping { client_time_ms: t0 }).await;
    match next_msg(&mut ws).await {
        ServerMessage::Pong {
            client_time_ms,
            server_time_ms,
        } => {
            assert_eq!(client_time_ms, t0);
            assert!((server_time_ms - t0).abs() < 5_000);
        }
        other => panic!("expected Pong, got {other:?}"),
    }
    // `Authorization: Bearer` works too (non-browser clients)
    let (mut ws2, _) = ws_connect_with(&app, &s.bearer(), WsAuth::Header)
        .await
        .unwrap();
    assert!(matches!(
        next_msg(&mut ws2).await,
        ServerMessage::Hello { .. }
    ));

    // SEC-013: a token in the URL is refused (400) even when it is valid
    let err = ws_connect_with(&app, &s.bearer(), WsAuth::Query)
        .await
        .expect_err("query-string token must be refused");
    match err {
        tokio_tungstenite::tungstenite::Error::Http(r) => assert_eq!(r.status(), 400),
        other => panic!("{other:?}"),
    }

    // missing / invalid token: handshake refused with 401
    for (token, auth) in [("", WsAuth::None), ("garbage", WsAuth::Subprotocol)] {
        let err = ws_connect_with(&app, token, auth)
            .await
            .expect_err("must be refused");
        match err {
            tokio_tungstenite::tungstenite::Error::Http(r) => assert_eq!(r.status(), 401),
            other => panic!("{other:?}"),
        }
    }
    // the hub tracks connections and cleans up on disconnect
    assert!(app.state.hub.is_connected(s.user_id));
    drop(ws);
    drop(ws2);
    for _ in 0..50 {
        if !app.state.hub.is_connected(s.user_id) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(!app.state.hub.is_connected(s.user_id));
}

#[tokio::test]
async fn highlight_is_pushed_to_the_right_user_and_ack_is_recorded() {
    let app = TestApp::spawn().await;
    let (_a, sid, secret) = admin_and_server(&app).await;
    let p1 = app.login(P1).await;
    let p2 = app.login(P2).await;
    let mut ws1 = ws_connect(&app, &p1).await;
    let mut ws2 = ws_connect(&app, &p2).await;
    assert!(matches!(
        next_msg(&mut ws1).await,
        ServerMessage::Hello { .. }
    ));
    assert!(matches!(
        next_msg(&mut ws2).await,
        ServerMessage::Hello { .. }
    ));

    let k1 = kill(1, None, P1, P3);
    let k2 = kill(2, None, P1, P3);
    let h = highlight_for(P1, &[&k1, &k2], None);
    let h_id = h.id;
    {
        let mut once = Some(h.clone());
        *app.sink.f.lock().unwrap() = Some(Box::new(move |_| once.take().into_iter().collect()));
    }
    ack(app
        .send_batch(sid, &secret, &batch(sid, vec![k1, k2]))
        .await)
    .await;

    match next_msg(&mut ws1).await {
        ServerMessage::HighlightDetected { highlight } => {
            assert_eq!(highlight.id, h_id);
            assert_eq!(highlight.player.0, P1);
            assert_eq!(highlight.event_ids.len(), 2);
            assert_eq!(highlight.window, h.window);
        }
        other => panic!("expected HighlightDetected, got {other:?}"),
    }
    expect_no_msg(&mut ws2, 300).await;
    let status: String = sqlx::query_scalar("SELECT status FROM highlights WHERE id = $1")
        .bind(h_id.0)
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert_eq!(status, "delivered");

    // another user's ack must not change the highlight; the owner's does
    send_client(
        &mut ws2,
        &ClientMessage::HighlightAck {
            highlight_id: h_id,
            saved: false,
        },
    )
    .await;
    send_client(
        &mut ws1,
        &ClientMessage::HighlightAck {
            highlight_id: h_id,
            saved: true,
        },
    )
    .await;
    for _ in 0..50 {
        let st: String = sqlx::query_scalar("SELECT status FROM highlights WHERE id = $1")
            .bind(h_id.0)
            .fetch_one(&app.db)
            .await
            .unwrap();
        if st == "saved" {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("ack not recorded");
}

fn ev_round(
    seq: u64,
    key: &str,
    round: u32,
    kind: TelemetryEventKind,
) -> csl_contracts::telemetry::TelemetryEvent {
    let mut e = ev(seq, Some(key), kind);
    e.round = Some(round);
    e
}

fn kill_round(seq: u64, key: &str, round: u32, a: u64, v: u64) -> TelemetryEvent {
    let mut e = kill(seq, Some(key), a, v);
    e.round = Some(round);
    e
}

/// Collect everything the socket delivers within `ms` (pings ignored).
async fn drain(ws: &mut Ws, ms: u64) -> Vec<ServerMessage> {
    let mut out = vec![];
    let deadline = tokio::time::Instant::now() + Duration::from_millis(ms);
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(left, ws.next()).await {
            Err(_) => return out,
            Ok(Some(Ok(Message::Text(t)))) => out.push(serde_json::from_str(&t).unwrap()),
            Ok(Some(Ok(_))) => continue,
            Ok(_) => return out,
        }
    }
}

/// ADR-0012 (SEC-003): while a round is live a player receives no enemy alive counts, no live
/// kill feed and no per-kill update (its timing would reveal kills). The round's feed and
/// `RoundEnded` arrive after the round ended. ADR-0012a (SEC-202): staff observers (editor/admin
/// not on the roster) get exactly the same player view, without `own_team_key`.
#[tokio::test]
async fn no_enemy_information_reaches_players_during_a_live_round() {
    let app = TestApp::spawn().await;
    let (_a, sid, secret) = admin_and_server(&app).await;
    let p1 = app.login(P1).await; // team a
    let p3 = app.login(P3).await; // team b (the enemy)
    let outsider = app.login(P4 + 100).await;
    let editor = app.login_as(P4 + 200, &[Role::Editor]).await; // staff observer, not on roster
    // a staff member who also plays gets their own team's player view
    let playing_staff = app.login_as(P2, &[Role::Admin]).await;
    let mut ws1 = ws_connect(&app, &p1).await;
    let mut ws3 = ws_connect(&app, &p3).await;
    let mut ws_out = ws_connect(&app, &outsider).await;
    let mut ws_ed = ws_connect(&app, &editor).await;
    let mut ws_ps = ws_connect(&app, &playing_staff).await;
    for ws in [&mut ws1, &mut ws3, &mut ws_out, &mut ws_ed, &mut ws_ps] {
        assert!(matches!(next_msg(ws).await, ServerMessage::Hello { .. }));
    }

    // match + round start: boundary updates are fine, and alive stays hidden for players
    let start = vec![
        match_started(
            1,
            "m1",
            &[("a", "Alpha", &[P1, P2]), ("b", "Bravo", &[P3, P4])],
        ),
        ev_round(2, "m1", 1, TelemetryEventKind::RoundStarted { round: 1 }),
    ];
    ack(app.send_batch(sid, &secret, &batch(sid, start)).await).await;
    let m1 = drain(&mut ws1, 400).await;
    assert!(
        m1.iter()
            .all(|m| matches!(m, ServerMessage::MatchUpdate { .. }))
            && !m1.is_empty(),
        "{m1:?}"
    );
    for m in &m1 {
        if let ServerMessage::MatchUpdate { live } = m {
            assert!(live.teams.iter().all(|t| t.alive.is_none()));
        }
    }
    let ed = drain(&mut ws_ed, 100).await;
    let ed_live = ed
        .iter()
        .find_map(|m| match m {
            ServerMessage::MatchUpdate { live } => Some(live.clone()),
            _ => None,
        })
        .expect("staff observer gets match updates");
    assert!(
        ed_live.teams.iter().all(|t| t.alive.is_none()),
        "SEC-202: alive counts sent to a staff observer: {ed_live:?}"
    );
    assert_eq!(ed_live.own_team_key, None);
    let ps = drain(&mut ws_ps, 100).await;
    assert!(ps.iter().all(|m| match m {
        ServerMessage::MatchUpdate { live } => live.teams.iter().all(|t| t.alive.is_none()),
        _ => true,
    }));
    drain(&mut ws3, 100).await;

    // kills during the round
    let k1 = kill_round(3, "m1", 1, P1, P3);
    let k2 = kill_round(4, "m1", 1, P1, P4);
    let (k1_id, k2_id) = (k1.event_id, k2.event_id);
    ack(app
        .send_batch(sid, &secret, &batch(sid, vec![k1, k2]))
        .await)
    .await;
    for (name, ws) in [
        ("attacker", &mut ws1),
        ("victim/enemy", &mut ws3),
        ("outsider", &mut ws_out),
        ("playing staff", &mut ws_ps),
        // SEC-202: the staff observer gets nothing mid-round either (no feed, no update)
        ("staff observer", &mut ws_ed),
    ] {
        let got = drain(ws, 400).await;
        assert!(got.is_empty(), "{name} received mid-round: {got:?}");
    }
    // SEC-202: neither does the REST view: a non-rostered editor has no live match, a
    // rostered admin gets no alive counts.
    let v: serde_json::Value = app
        .get(&editor, "/v1/matches/live")
        .await
        .json()
        .await
        .unwrap();
    assert!(v.is_null(), "{v}");
    let v: serde_json::Value = app
        .get(&playing_staff, "/v1/matches/live")
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(v["own_team_key"], "a");
    assert!(
        v["teams"]
            .as_array()
            .unwrap()
            .iter()
            .all(|t| t.get("alive").is_none()),
        "{v}"
    );

    // round end: feed first, then RoundEnded, then the score update
    let end = ev_round(
        5,
        "m1",
        1,
        TelemetryEventKind::RoundEnded {
            round: 1,
            winner_team_key: Some("a".into()),
        },
    );
    ack(app.send_batch(sid, &secret, &batch(sid, vec![end])).await).await;
    let got = drain(&mut ws3, 500).await;
    let kinds: Vec<&str> = got
        .iter()
        .map(|m| match m {
            ServerMessage::FeedEvent { .. } => "feed",
            ServerMessage::RoundEnded { .. } => "round_ended",
            ServerMessage::MatchUpdate { .. } => "update",
            _ => "other",
        })
        .collect();
    assert_eq!(kinds, ["feed", "feed", "round_ended", "update"], "{got:?}");
    // SEC-202: the staff observer gets the withheld entries at round end, like the players
    let ed = drain(&mut ws_ed, 300).await;
    let ed_kinds: Vec<&str> = ed
        .iter()
        .map(|m| match m {
            ServerMessage::FeedEvent { .. } => "feed",
            ServerMessage::RoundEnded { .. } => "round_ended",
            ServerMessage::MatchUpdate { live } => {
                assert!(live.teams.iter().all(|t| t.alive.is_none()), "{live:?}");
                "update"
            }
            _ => "other",
        })
        .collect();
    assert_eq!(
        ed_kinds,
        ["feed", "feed", "round_ended", "update"],
        "{ed:?}"
    );
    let ids: Vec<_> = got
        .iter()
        .filter_map(|m| match m {
            ServerMessage::FeedEvent { event_id, .. } => Some(event_id.0),
            _ => None,
        })
        .collect();
    assert_eq!(ids, [k1_id.0, k2_id.0]);
    match &got[2] {
        ServerMessage::RoundEnded {
            round,
            winner_team_key,
            ..
        } => {
            assert_eq!(*round, 1);
            assert_eq!(winner_team_key.as_deref(), Some("a"));
        }
        other => panic!("{other:?}"),
    }
    expect_no_msg(&mut ws_out, 200).await;

    // a kill of an already finished round that arrives late is delivered at once
    let late = kill_round(6, "m1", 1, P1, P3);
    let late_id = late.event_id;
    ack(app.send_batch(sid, &secret, &batch(sid, vec![late])).await).await;
    for ws in [&mut ws1, &mut ws_ed] {
        let got = drain(ws, 400).await;
        assert!(
            got.iter()
                .any(|m| matches!(m, ServerMessage::FeedEvent { event_id, .. }
                if event_id.0 == late_id.0)),
            "{got:?}"
        );
    }

    // the next round is dark again
    let r2 = vec![
        ev_round(7, "m1", 2, TelemetryEventKind::RoundStarted { round: 2 }),
        kill_round(8, "m1", 2, P3, P1),
    ];
    ack(app.send_batch(sid, &secret, &batch(sid, r2)).await).await;
    for (name, ws) in [("player", &mut ws1), ("staff observer", &mut ws_ed)] {
        let got = drain(ws, 400).await;
        assert!(
            got.iter()
                .all(|m| matches!(m, ServerMessage::MatchUpdate { live }
                if live.teams.iter().all(|t| t.alive.is_none()))),
            "round 2 leaked to the {name}: {got:?}"
        );
    }
}

#[tokio::test]
async fn match_updates_and_feed_events_reach_rostered_players() {
    let app = TestApp::spawn().await;
    let (_a, sid, secret) = admin_and_server(&app).await;
    let p1 = app.login(P1).await;
    let outsider = app.login(P4 + 100).await;
    let mut ws = ws_connect(&app, &p1).await;
    let mut ws_out = ws_connect(&app, &outsider).await;
    assert!(matches!(
        next_msg(&mut ws).await,
        ServerMessage::Hello { .. }
    ));
    assert!(matches!(
        next_msg(&mut ws_out).await,
        ServerMessage::Hello { .. }
    ));

    let events = vec![
        match_started(
            1,
            "m1",
            &[("a", "Alpha", &[P1, P2]), ("b", "Bravo", &[P3, P4])],
        ),
        ev_round(2, "m1", 1, TelemetryEventKind::RoundStarted { round: 1 }),
        kill_round(3, "m1", 1, P1, P3),
        ev_round(
            4,
            "m1",
            1,
            TelemetryEventKind::RoundEnded {
                round: 1,
                winner_team_key: Some("a".into()),
            },
        ),
    ];
    let kill_event_id = events[2].event_id;
    ack(app.send_batch(sid, &secret, &batch(sid, events)).await).await;

    // start + round start + (round over) feed + round_ended + score update
    let got = drain(&mut ws, 500).await;
    let feed = got
        .iter()
        .find_map(|m| match m {
            ServerMessage::FeedEvent { event_id, text, .. } => Some((*event_id, text.clone())),
            _ => None,
        })
        .expect("feed event after the round ended");
    assert_eq!(feed.0.0, kill_event_id.0);
    assert!(
        feed.1.contains(&P1.to_string()) && feed.1.contains("rifle.ak"),
        "{}",
        feed.1
    );
    let live = got
        .iter()
        .rev()
        .find_map(|m| match m {
            ServerMessage::MatchUpdate { live } => Some(live.clone()),
            _ => None,
        })
        .expect("match update");
    assert_eq!(live.own_team_key.as_deref(), Some("a"));
    assert_eq!(live.round, Some(1));
    let a = live.teams.iter().find(|t| t.team_key == "a").unwrap();
    assert_eq!(a.score, 1);
    let b = live.teams.iter().find(|t| t.team_key == "b").unwrap();
    assert_eq!(b.alive, None, "ADR-0012: alive withheld from players");
    expect_no_msg(&mut ws_out, 300).await;

    // a client connecting mid-match is caught up right after Hello
    let mut late = ws_connect(&app, &p1).await;
    assert!(matches!(
        next_msg(&mut late).await,
        ServerMessage::Hello { .. }
    ));
    match next_msg(&mut late).await {
        ServerMessage::MatchUpdate { live } => {
            assert!(live.teams.iter().all(|t| t.alive.is_none()));
        }
        other => panic!("expected MatchUpdate, got {other:?}"),
    }

    // match end
    let end = ev(
        5,
        Some("m1"),
        TelemetryEventKind::MatchEnded {
            winner_team_key: Some("a".into()),
            reason: None,
        },
    );
    ack(app.send_batch(sid, &secret, &batch(sid, vec![end])).await).await;
    let got = drain(&mut ws, 500).await;
    match got
        .iter()
        .find(|m| matches!(m, ServerMessage::MatchEnded { .. }))
    {
        Some(ServerMessage::MatchEnded {
            winner_team_key,
            match_id,
        }) => {
            assert_eq!(winner_team_key.as_deref(), Some("a"));
            let id: uuid::Uuid = sqlx::query_scalar("SELECT id FROM matches")
                .fetch_one(&app.db)
                .await
                .unwrap();
            assert_eq!(*match_id, MatchId(id));
        }
        other => panic!("expected MatchEnded, got {other:?} in {got:?}"),
    }
}

#[tokio::test]
async fn ws_misbehaviour_and_session_lifecycle() {
    let app = TestApp::spawn_with(|c| {
        c.ws_idle_timeout = Duration::from_millis(900);
        c.ws_heartbeat = Duration::from_millis(200);
        c.ws_revalidate = Duration::from_millis(250);
    })
    .await;
    let s = app.login(P1).await;

    // binary frames are refused
    let mut ws = ws_connect(&app, &s).await;
    assert!(matches!(
        next_msg(&mut ws).await,
        ServerMessage::Hello { .. }
    ));
    ws.send(Message::Binary(vec![1, 2, 3].into()))
        .await
        .unwrap();
    assert_eq!(expect_close(&mut ws, 5).await, Some(1003));

    // repeated garbage closes the socket, a little garbage does not
    let mut ws = ws_connect(&app, &s).await;
    assert!(matches!(
        next_msg(&mut ws).await,
        ServerMessage::Hello { .. }
    ));
    for _ in 0..3 {
        ws.send(Message::Text("not json".into())).await.unwrap();
    }
    // each invalid frame is answered with an Error message (ADR-0011, C-13)
    for _ in 0..3 {
        match next_msg(&mut ws).await {
            ServerMessage::Error { code, .. } => assert_eq!(code, "validation_failed"),
            other => panic!("expected Error, got {other:?}"),
        }
    }
    // well-formed but unknown message types (newer desktop) are ignored, not counted
    for _ in 0..20 {
        ws.send(Message::Text("{\"type\":\"nope\"}".into()))
            .await
            .unwrap();
    }
    send_client(&mut ws, &ClientMessage::Ping { client_time_ms: 1 }).await;
    assert!(matches!(
        next_msg(&mut ws).await,
        ServerMessage::Pong { .. }
    ));
    for _ in 0..11 {
        // known type, missing field: invalid
        ws.send(Message::Text("{\"type\":\"ping\"}".into()))
            .await
            .unwrap();
    }
    loop {
        match next_msg(&mut ws).await {
            ServerMessage::Error { .. } => continue,
            ServerMessage::Goodbye { reason } => {
                assert_eq!(reason, GoodbyeReason::ProtocolViolation);
                break;
            }
            other => panic!("expected Error/Goodbye, got {other:?}"),
        }
    }
    assert_eq!(expect_close(&mut ws, 5).await, Some(1008));

    // a silent client is dropped after the idle timeout (we do not read, so no pongs are sent)
    let mut idle = ws_connect(&app, &s).await;
    tokio::time::sleep(Duration::from_millis(1800)).await;
    // (reading now makes the client answer the queued pings on a socket the server has already
    // closed, so the close frame may surface as a plain end-of-stream; both mean "dropped")
    let code = expect_close(&mut idle, 5).await;
    assert!(code.is_none() || code == Some(1001), "{code:?}");

    // logout revokes the family: its sockets are closed
    let mut ws = ws_connect(&app, &s).await;
    assert!(matches!(
        next_msg(&mut ws).await,
        ServerMessage::Hello { .. }
    ));
    assert_eq!(
        app.post_json(&s, "/v1/auth/logout", &serde_json::json!({}))
            .await
            .status(),
        204
    );
    assert_eq!(
        next_msg(&mut ws).await,
        ServerMessage::Goodbye {
            reason: GoodbyeReason::SessionRevoked
        }
    );
    assert_eq!(expect_close(&mut ws, 5).await, Some(1008));
}

#[tokio::test]
async fn heartbeats_keep_active_clients_connected() {
    let app = TestApp::spawn_with(|c| {
        c.ws_idle_timeout = Duration::from_millis(900);
        c.ws_heartbeat = Duration::from_millis(200);
    })
    .await;
    let s = app.login(P1).await;
    let mut ws = ws_connect(&app, &s).await;
    assert!(matches!(
        next_msg(&mut ws).await,
        ServerMessage::Hello { .. }
    ));
    // keep talking for longer than the idle timeout
    for i in 0..8 {
        send_client(&mut ws, &ClientMessage::Ping { client_time_ms: i }).await;
        assert!(matches!(
            next_msg(&mut ws).await,
            ServerMessage::Pong { .. }
        ));
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

#[allow(dead_code)]
fn _types(_: HighlightId, _: TelemetryEvent) {}

/// ADR-0011 replay window: an unseen `seq` more than `REPLAY_WINDOW` below the high-water mark
/// cannot be told apart from a replay: not stored, counted as `ignored`.
#[tokio::test]
async fn seq_older_than_the_replay_window_is_ignored() {
    let app = TestApp::spawn().await;
    let (_a, sid, secret) = admin_and_server(&app).await;
    let first = batch(sid, vec![kill(5_000, None, P1, P2)]);
    assert_eq!(
        ack(app.send_batch(sid, &secret, &first).await)
            .await
            .accepted,
        1
    );
    let old = batch(sid, vec![kill(5_000 - 1024, None, P1, P2)]);
    assert_eq!(
        ack(app.send_batch(sid, &secret, &old).await).await,
        TelemetryAck {
            accepted: 0,
            duplicates: 0,
            ignored: 1
        }
    );
    let inside = batch(sid, vec![kill(5_000 - 1023, None, P1, P2)]);
    assert_eq!(
        ack(app.send_batch(sid, &secret, &inside).await)
            .await
            .accepted,
        1
    );
    assert_eq!(count(&app, "telemetry_events").await, 2);
}

/// The previous secret stays valid until its grace expires (`verify_request_with` secret list).
#[tokio::test]
async fn previous_secret_is_accepted_during_rotation_grace() {
    let app = TestApp::spawn().await;
    let (admin, sid, secret) = admin_and_server(&app).await;
    let r = app
        .post_json(
            &admin,
            &format!("/v1/admin/servers/{sid}/rotate"),
            &serde_json::json!({}),
        )
        .await;
    let rotated: csl_contracts::api::ServerSecret = r.json().await.unwrap();
    // grant the old secret a grace period (what a grace-aware rotate endpoint stores)
    let old_enc =
        csl_api::crypto::SecretBox::new(&[7u8; 32]).seal(sid.0.as_bytes(), secret.as_bytes());
    let set_grace = |until: i64| {
        let (db, old_enc) = (app.db.clone(), old_enc.clone());
        async move {
            sqlx::query(
                "UPDATE game_servers SET prev_secret_enc = $2, prev_secret_expires_at = $3 WHERE id = $1",
            )
            .bind(sid.0)
            .bind(old_enc)
            .bind(until)
            .execute(&db)
            .await
            .unwrap();
        }
    };
    set_grace(now_ms() + 60_000).await;
    assert_eq!(
        ack(app
            .send_batch(sid, &secret, &batch(sid, vec![kill(1, None, P1, P2)]))
            .await)
        .await
        .accepted,
        1
    );
    assert_eq!(
        ack(app
            .send_batch(
                sid,
                &rotated.secret,
                &batch(sid, vec![kill(2, None, P1, P2)])
            )
            .await)
        .await
        .accepted,
        1
    );
    set_grace(now_ms() - 1).await;
    assert_eq!(
        app.send_batch(sid, &secret, &batch(sid, vec![kill(3, None, P1, P2)]))
            .await
            .status(),
        401
    );
}

/// Raw text frames the socket delivers within `ms` (pings ignored), as JSON values, so a test
/// can assert on what is on the wire (e.g. that no `alive` key is ever sent).
async fn drain_raw(ws: &mut Ws, ms: u64) -> Vec<serde_json::Value> {
    let mut out = vec![];
    let deadline = tokio::time::Instant::now() + Duration::from_millis(ms);
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(left, ws.next()).await {
            Err(_) => return out,
            Ok(Some(Ok(Message::Text(t)))) => out.push(serde_json::from_str(&t).unwrap()),
            Ok(Some(Ok(_))) => continue,
            Ok(_) => return out,
        }
    }
}

/// Whether any object anywhere inside `v` has an `alive` key.
fn has_alive_key(v: &serde_json::Value) -> bool {
    match v {
        serde_json::Value::Object(m) => m.contains_key("alive") || m.values().any(has_alive_key),
        serde_json::Value::Array(a) => a.iter().any(has_alive_key),
        _ => false,
    }
}

/// F-49 (ADR-0012a, SEC-202): staff observers, an editor and an admin who are not on the match
/// roster, get the player view on the wire: during a live round 0 kill-feed entries and no
/// `alive` key in any frame, however many kill batches arrive; at round end every withheld
/// entry, in order, right before `round_ended`. Until T2.15 only the QA e2e covered the admin
/// observer.
#[tokio::test]
async fn staff_observers_get_no_kill_feed_or_alive_mid_round_and_everything_at_round_end() {
    let app = TestApp::spawn().await;
    let (_a, sid, secret) = admin_and_server(&app).await;
    let editor = app.login_as(P4 + 300, &[Role::Editor]).await;
    let admin_obs = app.login_as(P4 + 301, &[Role::Admin]).await;
    let mut observers = [
        ("editor observer", ws_connect(&app, &editor).await),
        ("admin observer", ws_connect(&app, &admin_obs).await),
    ];
    for (_, ws) in &mut observers {
        assert!(matches!(next_msg(ws).await, ServerMessage::Hello { .. }));
    }

    let start = vec![
        match_started(
            1,
            "obs",
            &[("a", "Alpha", &[P1, P2]), ("b", "Bravo", &[P3, P4])],
        ),
        ev_round(2, "obs", 1, TelemetryEventKind::RoundStarted { round: 1 }),
    ];
    ack(app.send_batch(sid, &secret, &batch(sid, start)).await).await;
    for (name, ws) in &mut observers {
        let got = drain_raw(ws, 300).await;
        assert!(!got.is_empty(), "{name}: no boundary update");
        for f in &got {
            assert_eq!(f["type"], "match_update", "{name}: {f}");
            assert!(!has_alive_key(f), "{name}: alive on the wire: {f}");
            assert!(f["live"]["own_team_key"].is_null(), "{name}: {f}");
        }
    }

    // Three separate batches of kills/downs/revives during round 1.
    let mut seq = 3;
    let mut kill_ids = vec![];
    for (a, v) in [(P1, P3), (P3, P2), (P1, P4)] {
        let mut events = vec![ev_round(
            seq,
            "obs",
            1,
            TelemetryEventKind::PlayerDowned {
                attacker: Some(csl_contracts::ids::SteamId(a)),
                victim: csl_contracts::ids::SteamId(v),
                weapon: Some("rifle.ak".into()),
                distance_m: Some(12.0),
                headshot: false,
            },
        )];
        let k = kill_round(seq + 1, "obs", 1, a, v);
        kill_ids.push(k.event_id.0);
        events.push(k);
        seq += 2;
        ack(app.send_batch(sid, &secret, &batch(sid, events)).await).await;
        for (name, ws) in &mut observers {
            let got = drain_raw(ws, 250).await;
            assert!(got.is_empty(), "{name} received mid-round: {got:?}");
        }
    }

    // Round end: every withheld kill, in order, then round_ended, then the score update.
    let end = ev_round(
        seq,
        "obs",
        1,
        TelemetryEventKind::RoundEnded {
            round: 1,
            winner_team_key: Some("a".into()),
        },
    );
    ack(app.send_batch(sid, &secret, &batch(sid, vec![end])).await).await;
    for (name, ws) in &mut observers {
        let got = drain_raw(ws, 500).await;
        assert!(got.iter().all(|f| !has_alive_key(f)), "{name}: {got:?}");
        let types: Vec<&str> = got.iter().map(|f| f["type"].as_str().unwrap()).collect();
        let feeds = types.iter().filter(|t| **t == "feed_event").count();
        let ended_at = types.iter().position(|t| *t == "round_ended");
        assert!(feeds >= kill_ids.len(), "{name}: {types:?}");
        assert!(
            ended_at.is_some_and(|i| types[..i].iter().all(|t| *t == "feed_event")),
            "{name}: feed must precede round_ended: {types:?}"
        );
        assert_eq!(types.last(), Some(&"match_update"), "{name}: {types:?}");
        let feed_ids: Vec<String> = got
            .iter()
            .filter(|f| f["type"] == "feed_event")
            .filter_map(|f| f["event_id"].as_str().map(str::to_owned))
            .collect();
        let kills: Vec<String> = feed_ids
            .into_iter()
            .filter(|id| kill_ids.iter().any(|k| k.to_string() == *id))
            .collect();
        assert_eq!(
            kills,
            kill_ids.iter().map(|k| k.to_string()).collect::<Vec<_>>(),
            "{name}: every kill, in order"
        );
    }
}
