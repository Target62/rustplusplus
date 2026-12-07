//! T2.6 (Agent 12): server-side end-to-end pipeline through the real `csl-api` binary, real
//! PostgreSQL 16 and a moto S3 emulator.
//!
//! Gated: runs only with `CSL_QA_E2E=1` plus the database / S3 / binary environment that
//! `tools/qa/e2e.sh` provides; under plain `cargo test --workspace` it prints `SKIP` and passes.
//!
//! Scenario (one test, ordered steps; see `docs/agents/AGENT-12-qa.md` for the write-up):
//!  1. Admin signs in (device flow + fake Steam OpenID; bootstrap admin) and registers game
//!     servers; each secret is shown once.
//!  2. Player (on the simulated roster) signs in the same way; player and admin open
//!     `/v1/realtime`.
//!  3. Signed clutch telemetry is replayed batch by batch: mid-round the player gets no kill
//!     feed, no per-kill match update and no alive counts (WS and REST), and neither does the
//!     staff observer (ADR-0012a, SEC-202); the feed is released to both at round end.
//!  4. Team-wipe, multi-kill, teamkill and full 2v2/5v5/8v8 matches are replayed.
//!  5. The player receives the server-authored clutch highlight (ADR-0014), registers a clip
//!     for it, and uploads it multipart to S3 through presigned URLs: sha/size checks, SEC-006
//!     signed part sizes (SigV4 oracle + wrong-size part caught at complete), resume, complete.
//!  6. Quotas: 413 `quota_exceeded`, 429 `daily_upload_cap`.
//!  7. Admin: queue, approve, collection, download (bytes identical).
//!  8. Telemetry negatives: replayed seq, duplicates, bad signature, stale/future timestamp,
//!     server mismatch, oversize batch, unknown server; secret rotation inside/outside grace.
//!  9. Highlights: precision/recall of the stored highlights against the QA oracle and the
//!     csl-highlights targets, plus ADR-0014 integrity of every stored highlight.
//! 10. GDPR: export contains the clip; `DELETE /v1/me` removes clip rows and objects.
//!
//! T2.9 (F-27, F-31) legs: after the upload the async sha256 verifier (interval 1 s in this run)
//! must verify the honest clip and quarantine the QA-E2E-01 mismatch clip (object deleted, hidden
//! from the queue, 409 `quarantined` on download and re-upload, `clip_quarantined` pushed to the
//! owner); refresh-token reuse, a role change and account deletion must push
//! `Goodbye{SessionRevoked}` to the affected socket within 2 s.

mod e2e_support;

use anyhow::{Context, Result, anyhow, bail, ensure};
use csl_contracts::api::{
    AccountExport, AdminClipItem, Collection, CollectionDetail, CompleteUploadRequest,
    CompletedPart, CreateUploadResponse, DownloadUrl, Page, PresignPartsResponse, RefreshRequest,
    RegisterClipRequest, Role, ServerSecret, SetRolesRequest, Sha256Verification,
};
use csl_contracts::clip::{ClipMetadata, UploadStatus, VideoCodec, VideoInfo};
use csl_contracts::highlight::{Highlight, HighlightKind, HighlightSource, TimeWindow};
use csl_contracts::ids::{ClipId, HighlightId, SteamId};
use csl_contracts::realtime::{GoodbyeReason, LiveMatch, ServerMessage};
use csl_contracts::telemetry::{TelemetryBatch, TelemetryEventKind};
use csl_integration_tests::oracle::{FAMILIES, detections, label_match, rounds_of, score, targets};
use csl_integration_tests::sim::{Plan, Scenario, SignedRequest, SimConfig, plan};
use csl_storage::ObjectStore;
use e2e_support::api::{Api, ApiEnv, Session, WsProbe, device_login};
use e2e_support::steam::FakeSteam;
use e2e_support::{E2eEnv, Findings, Steps, clip_bytes, sha256_hex, sigv4_accepts};
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};
use sqlx::postgres::PgPoolOptions;
use sqlx::{PgPool, Row};
use std::collections::BTreeMap;
use std::time::Duration;
use uuid::Uuid;

/// Bootstrap admin (`CSL_BOOTSTRAP_ADMIN_STEAM_IDS`); not on any simulated roster.
const ADMIN: u64 = 76_561_197_999_999_901;
/// The simulator's alpha player 0: the clutch player of `Scenario::Clutch`.
const PLAYER: u64 = 76_561_198_000_000_001;
const MIB: u64 = 1024 * 1024;
const PART: u64 = 5 * MIB;
const ROTATION_GRACE_S: u64 = 6;
/// F-31: a revoked session's socket must hear `Goodbye{SessionRevoked}` within this time.
const REVOKE_WAIT: Duration = Duration::from_secs(2);
/// F-27: upper bound for the verifier (interval 1 s in this run) to settle a clip.
const VERIFY_TIMEOUT: Duration = Duration::from_secs(30);
/// Throwaway users for the revocation legs (not on any roster).
const REUSE_USER: u64 = 76_561_197_999_999_911;
const ROLE_USER: u64 = 76_561_197_999_999_912;
const ROSTERED_QUOTA: u64 = 40 * MIB;
const ROSTERED_DAILY: u64 = 20 * MIB;

fn now_s() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_secs()).unwrap_or(0))
        .unwrap_or(0)
}

/// A game server registered through the admin API.
#[derive(Clone)]
struct GameServer {
    name: String,
    secret: ServerSecret,
}

struct MatchRun {
    server: GameServer,
    plan: Plan,
}

struct World {
    api: Api,
    steam: FakeSteam,
    db: PgPool,
    store: csl_storage::R2Store,
    env: E2eEnv,
    steps: Steps,
    findings: Findings,
    run_id: String,
}

impl World {
    fn sim_cfg(&self, server: &GameServer, seed: u64, key: &str, first_seq: u64) -> SimConfig {
        let mut c = SimConfig::new(now_s());
        c.server_id = server.secret.server_id;
        c.secret = server.secret.secret.as_bytes().to_vec();
        c.seed = seed;
        c.match_key = format!("{key}-{}", self.run_id);
        c.first_seq = first_seq;
        c
    }

    async fn send(&self, r: &SignedRequest) -> Result<(u16, String)> {
        self.api
            .post_telemetry(&r.server_header, &r.timestamp, &r.signature, r.body.clone())
            .await
    }

    /// Send a request and check the simulator's expectation for it.
    async fn send_checked(&self, r: &SignedRequest) -> Result<(u16, String)> {
        let (status, body) = self.send(r).await?;
        r.expect
            .check(status, &body)
            .map_err(|e| anyhow!("{}: {e}", r.label))?;
        Ok((status, body))
    }

    async fn call(
        &self,
        method: Method,
        path: &str,
        who: Option<&Session>,
        body: Option<Value>,
    ) -> Result<(StatusCode, Value, reqwest::header::HeaderMap)> {
        self.api
            .call(method, path, who.map(Session::token), body.as_ref())
            .await
    }

    async fn register_server(&self, admin: &Session, name: &str) -> Result<GameServer> {
        let (st, v, _) = self
            .call(
                Method::POST,
                "/v1/admin/servers",
                Some(admin),
                Some(json!({ "name": name, "region": "eu" })),
            )
            .await?;
        ensure!(
            st == StatusCode::CREATED,
            "register server {name}: {st} {v}"
        );
        let secret: ServerSecret = serde_json::from_value(v)?;
        ensure!(secret.secret.len() >= 32, "server secret too short");
        Ok(GameServer {
            name: name.into(),
            secret,
        })
    }
}

fn video() -> VideoInfo {
    VideoInfo {
        codec: VideoCodec::H264,
        width: 1920,
        height: 1080,
        fps: 60.0,
        bitrate_kbps: 20_000,
        encoder: Some("QA e2e (no real media)".into()),
    }
}

fn register_req(
    title: &str,
    size: u64,
    sha: &str,
    highlight_id: Option<HighlightId>,
) -> RegisterClipRequest {
    RegisterClipRequest {
        id: ClipId::new(),
        created_at: now_s() * 1000,
        title: title.into(),
        duration_ms: 20_000,
        video: video(),
        audio_tracks: vec![],
        size_bytes: size,
        sha256: sha.into(),
        highlight_id,
        manual_highlight: None,
        legacy_highlight: None,
        match_context: None,
        tags: vec!["qa-e2e".into()],
    }
}

fn kills_in(r: &SignedRequest) -> usize {
    serde_json::from_slice::<TelemetryBatch>(&r.body)
        .map(|b| {
            b.events
                .iter()
                .filter(|e| matches!(e.kind, TelemetryEventKind::PlayerKilled { .. }))
                .count()
        })
        .unwrap_or(0)
}

fn batch_has(r: &SignedRequest, f: impl Fn(&TelemetryEventKind) -> bool) -> bool {
    serde_json::from_slice::<TelemetryBatch>(&r.body)
        .map(|b| b.events.iter().any(|e| f(&e.kind)))
        .unwrap_or(false)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_server_pipeline() -> Result<()> {
    let Some(env) = E2eEnv::from_env()? else {
        // `tools/qa/e2e.sh` (and CI's `e2e` job) set CSL_REQUIRE_E2E=1 so a skipped e2e run fails
        // instead of passing (review M-2). Deliberately not CSL_REQUIRE_S3: the plain workspace
        // test job sets that one but does not provide the e2e environment.
        ensure!(
            std::env::var_os("CSL_REQUIRE_E2E").is_none(),
            "CSL_REQUIRE_E2E is set but the e2e environment (CSL_QA_E2E=1, Postgres, S3) is missing"
        );
        println!(
            "SKIP e2e_server_pipeline: set CSL_QA_E2E=1 with Postgres/S3 env (run tools/qa/e2e.sh)"
        );
        return Ok(());
    };
    let steps = Steps::new();
    let steam = FakeSteam::spawn().await?;
    let api_env = ApiEnv {
        bin: env.api_bin.clone(),
        database_url: env.database_url.clone(),
        s3_endpoint: env.s3.endpoint.clone(),
        s3_access_key: env.s3.access_key.clone(),
        s3_secret_key: env.s3.secret_key.clone(),
        s3_bucket: env.s3.bucket.clone(),
        admin_steam_id: ADMIN,
        extra: vec![
            ("CSL_HIGHLIGHT_TICK_MS", "250".into()),
            ("CSL_HIGHLIGHT_SNAPSHOT_S", "2".into()),
            ("CSL_PART_SIZE_BYTES", PART.to_string()),
            ("CSL_QUOTA_ROSTERED_BYTES", ROSTERED_QUOTA.to_string()),
            (
                "CSL_DAILY_UPLOAD_ROSTERED_BYTES",
                ROSTERED_DAILY.to_string(),
            ),
            ("CSL_SECRET_ROTATION_GRACE_S", ROTATION_GRACE_S.to_string()),
            ("CSL_MAINT_SHA256_INTERVAL_S", "1".into()),
        ],
    };
    let log = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("e2e-csl-api.log");
    let api = Api::spawn(&api_env, &steam, log.clone()).await?;
    steps.log(format!(
        "csl-api up at {} (log {})",
        api.base,
        log.display()
    ));
    let db = PgPoolOptions::new()
        .max_connections(3)
        .connect(&env.database_url)
        .await?;
    let store = csl_storage::R2Store::new(&csl_storage::R2Config {
        endpoint: env.s3.endpoint.clone(),
        bucket: env.s3.bucket.clone(),
        region: "us-east-1".into(),
        access_key_id: env.s3.access_key.clone(),
        secret_access_key: csl_storage::Secret::new(env.s3.secret_key.clone()),
        path_style: true,
    })
    .map_err(|e| anyhow!("{e}"))?;
    let mut w = World {
        api,
        steam,
        db,
        store,
        env,
        steps,
        findings: Findings::default(),
        run_id: Uuid::new_v4().simple().to_string()[..8].to_owned(),
    };
    let result = run(&mut w).await;
    if let Err(e) = &result {
        println!(
            "e2e failed: {e:#}\n--- csl-api log tail ---\n{}",
            w.api.log_tail(60)
        );
    }
    println!("findings reproduced: {}", w.findings.items.len());
    for f in &w.findings.items {
        println!("  - {f}");
    }
    result?;
    ensure!(
        !w.env.strict || w.findings.items.is_empty(),
        "strict mode: {} open finding(s)",
        w.findings.items.len()
    );
    Ok(())
}

async fn run(w: &mut World) -> Result<()> {
    // ------------------------------------------------------------- 1. admin + servers
    let admin = device_login(&w.api, &w.steam, ADMIN).await?;
    ensure!(
        admin.me.roles.contains(&csl_contracts::api::Role::Admin),
        "bootstrap admin lacks the admin role: {:?}",
        admin.me.roles
    );
    ensure!(
        admin.me.display_name.starts_with("QA Player"),
        "profile lookup via Steam Web API: {}",
        admin.me.display_name
    );
    let mut servers: BTreeMap<&str, GameServer> = BTreeMap::new();
    for name in [
        "clutch",
        "wipe",
        "multi",
        "teamkill",
        "m5v5-1",
        "m5v5-7",
        "m2v2-5",
        "m2v2-7",
        "m8v8-1",
        "adversarial",
        "rotation",
    ] {
        let s = w.register_server(&admin, &format!("qa-e2e-{name}")).await?;
        servers.insert(name, s);
    }
    let (st, list, _) = w
        .call(Method::GET, "/v1/admin/servers", Some(&admin), None)
        .await?;
    ensure!(st == 200, "list servers: {st}");
    ensure!(
        !list.to_string().contains(&servers["clutch"].secret.secret),
        "server list must never contain a secret"
    );
    w.steps.log(format!(
        "admin signed in ({} Steam logins, {} check_authentication), {} servers registered",
        w.steam
            .state
            .logins
            .load(std::sync::atomic::Ordering::SeqCst),
        w.steam
            .state
            .check_valid
            .load(std::sync::atomic::Ordering::SeqCst),
        servers.len()
    ));

    // ------------------------------------------------------------- 2. player + realtime
    let player = device_login(&w.api, &w.steam, PLAYER).await?;
    let (st, _, _) = w
        .call(
            Method::POST,
            "/v1/admin/servers",
            Some(&player),
            Some(json!({ "name": "nope", "region": "eu" })),
        )
        .await?;
    ensure!(
        st == StatusCode::FORBIDDEN,
        "player registering a server: {st}"
    );
    let (st, _, _) = w
        .call(Method::GET, "/v1/admin/highlights", Some(&player), None)
        .await?;
    ensure!(
        st == StatusCode::FORBIDDEN,
        "player on the admin queue: {st}"
    );
    let mut pws = WsProbe::connect(&w.api, player.token()).await?;
    let mut aws = WsProbe::connect(&w.api, admin.token()).await?;
    w.steps
        .log("player signed in; player + staff websockets open");

    // ------------------------------------------------------------- 3. clutch + ADR-0012
    let clutch_server = servers["clutch"].clone();
    let mut cfg = w.sim_cfg(&clutch_server, 1, "clutch", 1);
    cfg.chunk_size = 4;
    let clutch = plan(Scenario::Clutch, &cfg);
    realtime_round(w, &player, &mut pws, &mut aws, &clutch).await?;
    let mut runs = vec![MatchRun {
        server: clutch_server,
        plan: clutch,
    }];

    // ------------------------------------------------------------- 4. more matches
    for (name, scenario, seed) in [
        ("wipe", Scenario::TeamWipe, 1),
        ("multi", Scenario::MultiKill, 1),
        ("teamkill", Scenario::TeamKill, 1),
        ("m5v5-1", Scenario::Match5v5, 1),
        ("m5v5-7", Scenario::Match5v5, 7),
        ("m2v2-5", Scenario::Match2v2, 5),
        ("m2v2-7", Scenario::Match2v2, 7),
        ("m8v8-1", Scenario::Match8v8, 1),
    ] {
        let server = servers[name].clone();
        let p = plan(scenario, &w.sim_cfg(&server, seed, name, 1));
        let events = p.all_events();
        let span = events.iter().map(|e| e.occurred_at).max().unwrap_or(0)
            - events.iter().map(|e| e.occurred_at).min().unwrap_or(0);
        ensure!(
            span < 9 * 60_000,
            "{name}: {span} ms is longer than the engine's 10 min max event age"
        );
        for r in &p.requests {
            w.send_checked(r).await?;
        }
        runs.push(MatchRun { server, plan: p });
    }
    let last_ingest = std::time::Instant::now();
    w.steps.log(format!(
        "{} matches replayed ({} events)",
        runs.len(),
        runs.iter()
            .map(|r| r.plan.all_events().len())
            .sum::<usize>()
    ));

    // ------------------------------------------------------------- 5. clutch clip upload
    let clutch_h = pws
        .wait_for(Duration::from_secs(90), |m| {
            matches!(m, ServerMessage::HighlightDetected { highlight }
                if highlight.kinds.contains(&HighlightKind::Clutch { opponents: 3 }))
        })
        .await
        .and_then(|m| match m {
            ServerMessage::HighlightDetected { highlight } => Some(highlight),
            _ => None,
        })
        .context("no clutch HighlightDetected on the player's socket within 90 s")?;
    check_pushed_highlight(w, &clutch_h).await?;
    w.steps.log(format!(
        "player got clutch highlight {} ({:?}, score {:.1})",
        clutch_h.id, clutch_h.kinds, clutch_h.score
    ));
    let uploaded = upload_flow(w, &player, &clutch_h).await?;

    // ------------------------------------------------------------- 6. sha256 verifier (T2.9)
    verifier_flow(w, &admin, &player, &mut pws, &uploaded).await?;

    // ------------------------------------------------------------- 7. admin
    admin_flow(w, &admin, &player, &uploaded).await?;

    revocation(w, &admin).await?;

    // ------------------------------------------------------------- 8. telemetry negatives
    adversarial(w, &admin, &servers["adversarial"]).await?;
    rotation(w, &admin, &servers["rotation"]).await?;

    // ------------------------------------------------------------- 9. highlights
    evaluate_highlights(w, &runs, last_ingest).await?;

    // ------------------------------------------------------------- 10. GDPR
    gdpr(w, &admin, &player, &uploaded, &clutch_h, &mut pws).await?;
    Ok(())
}

// =============================================================================== step 3

/// Replay the clutch match batch by batch and check what each socket sees (ADR-0012).
async fn realtime_round(
    w: &World,
    player: &Session,
    pws: &mut WsProbe,
    aws: &mut WsProbe,
    p: &Plan,
) -> Result<()> {
    let total_kills: usize = p.requests.iter().map(kills_in).sum();
    let mut staff_live_feed = 0usize;
    let mut staff_round_end_feed = 0usize;
    let mut staff_alive_seen = false;
    let mut player_match_updates = 0usize;
    let mut rest_checked = false;
    let mut round_over = false;
    for (i, r) in p.requests.iter().enumerate() {
        w.send_checked(r).await?;
        let ends_round = batch_has(r, |k| matches!(k, TelemetryEventKind::RoundEnded { .. }));
        let boundary = batch_has(r, |k| {
            matches!(
                k,
                TelemetryEventKind::MatchStarted { .. } | TelemetryEventKind::RoundStarted { .. }
            )
        });
        let pm = pws.drain(Duration::from_millis(400)).await;
        let am = aws.drain(Duration::from_millis(100)).await;
        let feed = |ms: &[ServerMessage]| {
            ms.iter()
                .filter(|m| matches!(m, ServerMessage::FeedEvent { .. }))
                .count()
        };
        for m in &am {
            if let ServerMessage::MatchUpdate { live } = m
                && live.teams.iter().any(|t| t.alive.is_some())
            {
                staff_alive_seen = true;
            }
        }
        if !round_over && !ends_round {
            staff_live_feed += feed(&am);
            // Mid-round: nothing that reveals enemy state reaches the player.
            for m in &pm {
                match m {
                    ServerMessage::FeedEvent { .. } => {
                        bail!("ADR-0012: player received a kill feed entry mid-round: {m:?}")
                    }
                    ServerMessage::RoundEnded { .. } => bail!("round ended early: {m:?}"),
                    ServerMessage::MatchUpdate { live } => {
                        player_match_updates += 1;
                        check_player_live(live)?;
                        ensure!(
                            boundary,
                            "ADR-0012: per-kill MatchUpdate to the player (batch {}): {m:?}",
                            i + 1
                        );
                    }
                    _ => {}
                }
            }
            // REST view mid-round (after the first kills).
            if !rest_checked && kills_in(r) > 0 {
                let (st, v, _) = w
                    .call(Method::GET, "/v1/matches/live", Some(player), None)
                    .await?;
                ensure!(st == 200, "matches/live: {st}");
                let teams = v["teams"].as_array().context("live match for the player")?;
                for t in teams {
                    ensure!(
                        t.get("alive").is_none_or(Value::is_null),
                        "ADR-0012: /v1/matches/live leaks alive counts to a player: {v}"
                    );
                }
                ensure!(v["own_team_key"] == "t-alpha", "{v}");
                rest_checked = true;
            }
        } else if ends_round && !round_over {
            round_over = true;
            staff_round_end_feed += feed(&am);
            // The withheld feed is released, then RoundEnded.
            let pos_end = pm
                .iter()
                .position(|m| matches!(m, ServerMessage::RoundEnded { round: 1, .. }))
                .context("player got no RoundEnded")?;
            let released = feed(&pm[..pos_end]);
            ensure!(
                released == total_kills,
                "round-end feed: {released} entries, expected {total_kills}: {pm:?}"
            );
            if let ServerMessage::RoundEnded {
                winner_team_key, ..
            } = &pm[pos_end]
            {
                ensure!(winner_team_key.as_deref() == Some("t-alpha"));
            }
        }
    }
    ensure!(rest_checked, "no mid-round REST check happened");
    ensure!(
        player_match_updates >= 1,
        "player got no MatchUpdate at all (boundary updates expected)"
    );
    // ADR-0012a (SEC-202): the staff observer gets the player view: nothing mid-round, the
    // withheld entries at round end, never alive counts.
    ensure!(
        staff_live_feed == 0,
        "SEC-202: staff observer saw {staff_live_feed} feed entries mid-round"
    );
    ensure!(
        staff_round_end_feed == total_kills,
        "staff observer got {staff_round_end_feed} feed entries at round end, expected {total_kills}"
    );
    ensure!(
        !staff_alive_seen,
        "SEC-202: staff observer saw alive counts"
    );
    let ended = pws
        .wait_for(Duration::from_secs(5), |m| {
            matches!(m, ServerMessage::MatchEnded { .. })
        })
        .await;
    ensure!(ended.is_some(), "player got no MatchEnded");
    // A non-rostered admin has no live match of their own.
    w.steps.log(format!(
        "ADR-0012 ok: player saw 0 feed entries mid-round, {total_kills} at round end; \
         staff saw {staff_live_feed} mid-round, {staff_round_end_feed} at round end"
    ));
    Ok(())
}

fn check_player_live(live: &LiveMatch) -> Result<()> {
    ensure!(
        live.teams.iter().all(|t| t.alive.is_none()),
        "ADR-0012: alive counts sent to a player: {live:?}"
    );
    ensure!(live.own_team_key.as_deref() == Some("t-alpha"), "{live:?}");
    Ok(())
}

// =============================================================================== step 5

/// The pushed highlight is the server's own row (ADR-0014).
async fn check_pushed_highlight(w: &World, h: &Highlight) -> Result<()> {
    ensure!(h.player == SteamId(PLAYER), "{h:?}");
    ensure!(
        h.source == HighlightSource::Telemetry { verified: true },
        "{h:?}"
    );
    ensure!(h.window.start_ms <= h.peak_ms && h.peak_ms <= h.window.end_ms);
    ensure!((0.0..=100.0).contains(&h.score));
    ensure!(h.match_id.is_some() && h.round == Some(1), "{h:?}");
    let row = sqlx::query("SELECT player_steam_id, body FROM highlights WHERE id = $1")
        .bind(h.id.0)
        .fetch_one(&w.db)
        .await
        .context("pushed highlight not stored server-side")?;
    let steam: i64 = row.try_get("player_steam_id")?;
    let body: Highlight = serde_json::from_value(row.try_get("body")?)?;
    ensure!(u64::try_from(steam)? == PLAYER);
    ensure!(
        body.kinds == h.kinds && body.window == h.window,
        "pushed highlight differs from the stored row"
    );
    Ok(())
}

struct Uploaded {
    clip: ClipMetadata,
    /// QA-E2E-01: the clip whose bytes do not match its declared sha256, and that declared hash.
    mismatch: (ClipId, String),
    bytes: Vec<u8>,
    sha: String,
}

async fn put_part(w: &World, url: &str, body: Vec<u8>) -> Result<(StatusCode, Option<String>)> {
    let r = w.api.http.put(url).body(body).send().await?;
    let etag = r
        .headers()
        .get("etag")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    Ok((r.status(), etag))
}

async fn create_upload(
    w: &World,
    who: &Session,
    clip: ClipId,
    size: u64,
    sha: &str,
    content_type: &str,
) -> Result<(StatusCode, Value, reqwest::header::HeaderMap)> {
    w.call(
        Method::POST,
        &format!("/v1/clips/{clip}/upload"),
        Some(who),
        Some(json!({ "size_bytes": size, "sha256": sha, "content_type": content_type })),
    )
    .await
}

async fn register(
    w: &World,
    who: &Session,
    req: &RegisterClipRequest,
) -> Result<(StatusCode, Value)> {
    let (st, v, _) = w
        .call(
            Method::POST,
            "/v1/clips",
            Some(who),
            Some(serde_json::to_value(req)?),
        )
        .await?;
    Ok((st, v))
}

/// Upload all parts of `bytes` for an existing upload plan and complete it.
async fn upload_all(
    w: &World,
    who: &Session,
    up: &CreateUploadResponse,
    bytes: &[u8],
) -> Result<(StatusCode, Value)> {
    let numbers: Vec<u32> = (1..=up.part_count).collect();
    let (st, v, _) = w
        .call(
            Method::POST,
            &format!("/v1/uploads/{}/parts", up.upload_id),
            Some(who),
            Some(json!({ "part_numbers": numbers })),
        )
        .await?;
    ensure!(st == 200, "presign: {st} {v}");
    let urls: PresignPartsResponse = serde_json::from_value(v)?;
    let mut parts = Vec::new();
    for p in &urls.parts {
        let from = usize::try_from(u64::from(p.part_number - 1) * up.part_size)?;
        let to = (from + usize::try_from(up.part_size)?).min(bytes.len());
        let (st, etag) = put_part(w, &p.url, bytes[from..to].to_vec()).await?;
        ensure!(st.is_success(), "PUT part {}: {st}", p.part_number);
        parts.push(CompletedPart {
            part_number: p.part_number,
            etag: etag.context("etag")?,
        });
    }
    let (st, v, _) = w
        .call(
            Method::POST,
            &format!("/v1/uploads/{}/complete", up.upload_id),
            Some(who),
            Some(serde_json::to_value(CompleteUploadRequest { parts })?),
        )
        .await?;
    Ok((st, v))
}

async fn upload_flow(w: &mut World, player: &Session, h: &Highlight) -> Result<Uploaded> {
    // ADR-0014 negatives first: a made-up highlight id and another player's highlight never
    // make a clip verified.
    let fake = register_req(
        "made-up highlight",
        MIB,
        &sha256_hex(b"x"),
        Some(HighlightId::new()),
    );
    let (st, v) = register(w, player, &fake).await?;
    ensure!(
        st == StatusCode::CREATED,
        "register with unknown highlight_id: {st} {v}"
    );
    let c: ClipMetadata = serde_json::from_value(v)?;
    ensure!(
        c.highlight.is_none(),
        "unknown highlight id produced a highlight: {c:?}"
    );
    let other: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM highlights WHERE player_steam_id <> $1 ORDER BY created_at LIMIT 1",
    )
    .bind(i64::try_from(PLAYER)?)
    .fetch_optional(&w.db)
    .await?;
    if let Some(other) = other {
        let req = register_req(
            "someone else's",
            MIB,
            &sha256_hex(b"y"),
            Some(HighlightId(other)),
        );
        let (st, v) = register(w, player, &req).await?;
        ensure!(st == StatusCode::CREATED, "{st} {v}");
        let c: ClipMetadata = serde_json::from_value(v)?;
        ensure!(
            c.highlight.is_none(),
            "another player's highlight was attached: {c:?}"
        );
        let (st, item, _) = w
            .call(
                Method::GET,
                &format!("/v1/admin/clips/{}", c.id),
                None,
                None,
            )
            .await?;
        ensure!(
            st == StatusCode::UNAUTHORIZED,
            "admin clip without token: {st} {item}"
        );
    }
    // A hotkey clip may not claim telemetry kinds.
    let mut manual = register_req("manual", MIB, &sha256_hex(b"z"), None);
    let mut mh = h.clone();
    mh.id = HighlightId::new();
    mh.source = HighlightSource::Manual;
    manual.manual_highlight = Some(mh);
    let (st, _) = register(w, player, &manual).await?;
    ensure!(
        st == StatusCode::BAD_REQUEST,
        "manual highlight with clutch kinds: {st}"
    );

    // The clip: 11 MiB -> parts of 5, 5, 1 MiB.
    let size = 2 * PART + MIB;
    let bytes = clip_bytes(0xC1A5, usize::try_from(size)?);
    let sha = sha256_hex(&bytes);
    let req = register_req("Clutch 1v3", size, &sha, Some(h.id));
    let (st, v) = register(w, player, &req).await?;
    ensure!(st == StatusCode::CREATED, "register clip: {st} {v}");
    let clip: ClipMetadata = serde_json::from_value(v)?;
    let hl = clip
        .highlight
        .clone()
        .context("server highlight attached")?;
    ensure!(hl.id == h.id && hl.kinds == h.kinds, "{hl:?}");
    ensure!(hl.source == HighlightSource::Telemetry { verified: true });
    ensure!(clip.owner == Some(player.me.user_id) && clip.local_path.is_none());
    // Same id again: idempotent 200; same content under a new id: 409 duplicate_clip.
    let (st, _) = register(w, player, &req).await?;
    ensure!(st == StatusCode::OK, "re-register same id: {st}");
    let dup = register_req("dup", size, &sha, None);
    let (st, v) = register(w, player, &dup).await?;
    ensure!(
        st == StatusCode::CONFLICT && v["code"] == "duplicate_clip",
        "duplicate sha: {st} {v}"
    );
    ensure!(v["existing_clip_id"] == json!(clip.id), "{v}");

    // Upload plan validation: declared sha/size/content type must match the registration.
    let (st, v, _) =
        create_upload(w, player, clip.id, size, &sha256_hex(b"other"), "video/mp4").await?;
    ensure!(
        st == StatusCode::BAD_REQUEST,
        "wrong sha accepted: {st} {v}"
    );
    let (st, v, _) = create_upload(w, player, clip.id, size + 1, &sha, "video/mp4").await?;
    ensure!(
        st == StatusCode::BAD_REQUEST,
        "wrong size accepted: {st} {v}"
    );
    let (st, v, _) = create_upload(w, player, clip.id, size, &sha, "video/webm").await?;
    ensure!(
        st == StatusCode::BAD_REQUEST,
        "wrong content type accepted: {st} {v}"
    );
    let (st, v, _) = create_upload(w, player, clip.id, size, &sha, "video/mp4").await?;
    ensure!(st == 200, "create upload: {st} {v}");
    let up: CreateUploadResponse = serde_json::from_value(v)?;
    ensure!(
        (up.part_size, up.part_count) == (PART, 3) && up.completed_parts.is_empty(),
        "{up:?}"
    );

    // SEC-006: every presigned URL signs content-length = the planned part size.
    let (st, v, _) = w
        .call(
            Method::POST,
            &format!("/v1/uploads/{}/parts", up.upload_id),
            Some(player),
            Some(json!({ "part_numbers": [1, 2, 3] })),
        )
        .await?;
    ensure!(st == 200, "presign: {st} {v}");
    let urls: PresignPartsResponse = serde_json::from_value(v)?;
    ensure!(urls.parts.len() == 3);
    for p in &urls.parts {
        let q: BTreeMap<String, String> = url::Url::parse(&p.url)?
            .query_pairs()
            .into_owned()
            .collect();
        ensure!(
            q.get("X-Amz-SignedHeaders").map(String::as_str) == Some("content-length;host"),
            "part {} URL does not sign content-length: {q:?}",
            p.part_number
        );
        let ttl: u64 = q.get("X-Amz-Expires").context("expires")?.parse()?;
        ensure!(ttl <= 900, "presign TTL {ttl}");
        ensure!(!p.url.contains(&w.env.s3.secret_key), "secret key in URL");
    }
    let planned = |n: u32| if n < 3 { PART } else { MIB };
    match &w.env.sigv4_python {
        Some(py) => {
            for p in &urls.parts {
                let n = planned(p.part_number);
                let (ak, sk) = (&w.env.s3.access_key, &w.env.s3.secret_key);
                ensure!(
                    sigv4_accepts(py, &p.url, ak, sk, n)?,
                    "part {} signature rejects its planned size {n}",
                    p.part_number
                );
                for wrong in [n - 1, n + 1] {
                    ensure!(
                        !sigv4_accepts(py, &p.url, ak, sk, wrong)?,
                        "SEC-006: part {} URL accepts content-length {wrong}",
                        p.part_number
                    );
                }
            }
            w.steps
                .log("SEC-006: SigV4 oracle accepts only the planned part sizes");
        }
        None => w.findings.record(
            "QA-SKIP",
            "CSL_SIGV4_PYTHON not set: SigV4 signed-length check skipped",
        ),
    }

    // moto does not verify presigned signatures, so a wrong-size part reaches storage there; the
    // backend must still refuse to assemble it (ListParts size check) — what R2 + backend give
    // in depth.
    let part = |n: u32| -> Vec<u8> {
        let from = usize::try_from(u64::from(n - 1) * PART).unwrap_or(0);
        let to = (from + usize::try_from(PART).unwrap_or(0)).min(bytes.len());
        bytes[from..to].to_vec()
    };
    let (s1, e1) = put_part(w, &urls.parts[0].url, part(1)).await?;
    ensure!(s1.is_success(), "part 1: {s1}");
    let mut bad = part(2);
    bad.push(0);
    let (s2, e2bad) = put_part(w, &urls.parts[1].url, bad).await?;
    let moto_enforces = !s2.is_success();
    w.steps.log(format!(
        "wrong-size PUT of part 2 -> {s2} ({})",
        if moto_enforces {
            "storage enforced the signed length"
        } else {
            "emulator accepted it; backend must catch it"
        }
    ));
    let (s3, e3) = put_part(w, &urls.parts[2].url, part(3)).await?;
    ensure!(s3.is_success(), "part 3: {s3}");
    let (e1, e3) = (e1.context("etag 1")?, e3.context("etag 3")?);
    // Resume: only parts with the planned size count as done.
    let (st, v, _) = create_upload(w, player, clip.id, size, &sha, "video/mp4").await?;
    ensure!(st == 200, "resume: {st} {v}");
    let resumed: CreateUploadResponse = serde_json::from_value(v)?;
    ensure!(
        resumed.upload_id == up.upload_id,
        "resume created a new upload"
    );
    let done: Vec<u32> = resumed
        .completed_parts
        .iter()
        .map(|p| p.part_number)
        .collect();
    ensure!(done == vec![1, 3], "resume completed_parts {done:?}");
    let complete = |e2: String| CompleteUploadRequest {
        parts: vec![
            CompletedPart {
                part_number: 1,
                etag: e1.clone(),
            },
            CompletedPart {
                part_number: 2,
                etag: e2,
            },
            CompletedPart {
                part_number: 3,
                etag: e3.clone(),
            },
        ],
    };
    let cpath = format!("/v1/uploads/{}/complete", up.upload_id);
    let e2b = e2bad.unwrap_or_else(|| "\"none\"".into());
    let (st, v, _) = w
        .call(
            Method::POST,
            &cpath,
            Some(player),
            Some(serde_json::to_value(complete(e2b))?),
        )
        .await?;
    ensure!(
        st == StatusCode::BAD_REQUEST,
        "complete with a wrong-size part: {st} {v}"
    );
    if !moto_enforces {
        ensure!(v["part_number"] == 2, "complete must name part 2: {v}");
    }
    ensure!(
        w.store
            .head(&csl_storage::clip_object_key(&player.me.user_id, &clip.id))
            .await
            .map_err(|e| anyhow!("{e}"))?
            .is_none(),
        "object assembled despite a wrong-size part"
    );
    // Re-upload part 2 correctly and complete (twice: idempotent).
    let (s2, e2) = put_part(w, &urls.parts[1].url, part(2)).await?;
    ensure!(s2.is_success(), "part 2 again: {s2}");
    let req = serde_json::to_value(complete(e2.context("etag 2")?))?;
    let (st, v, _) = w
        .call(Method::POST, &cpath, Some(player), Some(req.clone()))
        .await?;
    ensure!(st == 200, "complete: {st} {v}");
    let done: ClipMetadata = serde_json::from_value(v)?;
    ensure!(
        matches!(done.upload, UploadStatus::Uploaded { .. }),
        "{:?}",
        done.upload
    );
    ensure!(done.size_bytes == size && done.sha256.as_deref() == Some(sha.as_str()));
    let (st, _, _) = w
        .call(Method::POST, &cpath, Some(player), Some(req))
        .await?;
    ensure!(st == 200, "idempotent complete: {st}");
    let head = w
        .store
        .head(&csl_storage::clip_object_key(&player.me.user_id, &clip.id))
        .await
        .map_err(|e| anyhow!("{e}"))?
        .context("object missing after complete")?;
    ensure!(head.size_bytes == size, "stored size {}", head.size_bytes);
    w.steps.log(format!(
        "clip {} uploaded ({} bytes, 3 parts, sha {}...)",
        clip.id,
        size,
        &sha[..12]
    ));

    // The declared sha256 is not checked at complete (the backend never sees the bytes); the
    // asynchronous verifier quarantines the clip later (see `verifier_flow`).
    let small = clip_bytes(0x5A, usize::try_from(MIB)?);
    let declared = sha256_hex(b"not these bytes");
    let req = register_req("sha mismatch", MIB, &declared, None);
    let (st, v) = register(w, player, &req).await?;
    ensure!(st == StatusCode::CREATED, "{st} {v}");
    let (st, v, _) = create_upload(w, player, req.id, MIB, &declared, "video/mp4").await?;
    ensure!(st == 200, "{st} {v}");
    let up2: CreateUploadResponse = serde_json::from_value(v)?;
    let (st, v) = upload_all(w, player, &up2, &small).await?;
    ensure!(
        st == 200,
        "complete of the mismatching upload must still succeed (hashing is asynchronous): {st} {v}"
    );
    let req_mismatch_id = req.id;

    // Quotas (rostered tier: 40 MiB stored, 20 MiB per 24 h in this run).
    let big = register_req("too big", 30 * MIB, &sha256_hex(b"big"), None);
    register(w, player, &big).await?;
    let (st, v, _) = create_upload(w, player, big.id, 30 * MIB, &big.sha256, "video/mp4").await?;
    ensure!(
        st == StatusCode::PAYLOAD_TOO_LARGE && v["reason"] == "quota_exceeded",
        "stored quota: {st} {v}"
    );
    ensure!(
        v["tier"] == "rostered" && v["limit_bytes"] == ROSTERED_QUOTA,
        "{v}"
    );
    let daily = register_req("daily cap", 10 * MIB, &sha256_hex(b"daily"), None);
    register(w, player, &daily).await?;
    let (st, v, h) =
        create_upload(w, player, daily.id, 10 * MIB, &daily.sha256, "video/mp4").await?;
    ensure!(
        st == StatusCode::TOO_MANY_REQUESTS && v["reason"] == "daily_upload_cap",
        "daily cap: {st} {v}"
    );
    ensure!(h.get("retry-after").is_some(), "429 without Retry-After");
    ensure!(v["limit_bytes"] == ROSTERED_DAILY, "{v}");
    w.steps
        .log("quota: 413 quota_exceeded and 429 daily_upload_cap (Retry-After) ok");

    Ok(Uploaded {
        clip: done,
        mismatch: (req_mismatch_id, declared),
        bytes,
        sha,
    })
}

// =============================================================================== step 6

async fn admin_item(w: &World, admin: &Session, id: ClipId) -> Result<AdminClipItem> {
    let (st, v, _) = w
        .call(
            Method::GET,
            &format!("/v1/admin/clips/{id}"),
            Some(admin),
            None,
        )
        .await?;
    ensure!(st == 200, "admin clip {id}: {st} {v}");
    Ok(serde_json::from_value(v)?)
}

/// Poll the admin clip until `sha256_verification` is `want` (bounded by `VERIFY_TIMEOUT`).
async fn await_verification(
    w: &World,
    admin: &Session,
    id: ClipId,
    want: Sha256Verification,
) -> Result<(AdminClipItem, Duration)> {
    let t0 = std::time::Instant::now();
    loop {
        let item = admin_item(w, admin, id).await?;
        if item.sha256_verification == want {
            return Ok((item, t0.elapsed()));
        }
        ensure!(
            t0.elapsed() < VERIFY_TIMEOUT,
            "clip {id}: sha256_verification is {:?}, wanted {want:?} after {:?}",
            item.sha256_verification,
            t0.elapsed()
        );
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

/// T2.9 / F-27 (resolves QA-E2E-01): the verifier quarantines the clip whose bytes do not match
/// its declared sha256 and verifies the honest one.
async fn verifier_flow(
    w: &World,
    admin: &Session,
    player: &Session,
    pws: &mut WsProbe,
    up: &Uploaded,
) -> Result<()> {
    let (bad, declared) = (up.mismatch.0, up.mismatch.1.as_str());
    let (item, took) = await_verification(w, admin, bad, Sha256Verification::Mismatch).await?;
    ensure!(
        item.quarantined_at.is_some(),
        "mismatch clip has no quarantined_at: {item:?}"
    );
    ensure!(
        !matches!(item.clip.upload, UploadStatus::Uploaded { .. }),
        "quarantined clip still reads as uploaded: {:?}",
        item.clip.upload
    );
    let key: String = sqlx::query_scalar("SELECT object_key FROM clips WHERE id = $1")
        .bind(bad.0)
        .fetch_one(&w.db)
        .await?;
    // The object is deleted right after the quarantine commit; allow a short window for that.
    let gone_at = std::time::Instant::now();
    while w
        .store
        .head(&key)
        .await
        .map_err(|e| anyhow!("{e}"))?
        .is_some()
    {
        ensure!(
            gone_at.elapsed() < Duration::from_secs(10),
            "object {key} of the quarantined clip is still in the bucket 10 s after quarantine"
        );
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    w.steps.log(format!(
        "quarantined object gone from the bucket {:.2} s after the state flipped",
        gone_at.elapsed().as_secs_f64()
    ));
    // Hidden from the admin queue (every page); the honest clip is listed.
    let mut cursor: Option<String> = None;
    let mut honest_listed = false;
    loop {
        let mut path = "/v1/admin/highlights?limit=100".to_owned();
        if let Some(c) = &cursor {
            path.push_str(&format!("&cursor={c}"));
        }
        let (st, v, _) = w.call(Method::GET, &path, Some(admin), None).await?;
        ensure!(st == 200, "queue: {st} {v}");
        let page: Page<AdminClipItem> = serde_json::from_value(v)?;
        ensure!(
            page.items.iter().all(|i| i.clip.id != bad),
            "quarantined clip {bad} is in the admin queue"
        );
        honest_listed |= page.items.iter().any(|i| i.clip.id == up.clip.id);
        cursor = page.next_cursor;
        if cursor.is_none() {
            break;
        }
    }
    ensure!(honest_listed, "honest clip missing from the admin queue");
    // Download and re-upload are refused with reason `quarantined`.
    let (st, v, _) = w
        .call(
            Method::GET,
            &format!("/v1/admin/clips/{bad}/download"),
            Some(admin),
            None,
        )
        .await?;
    ensure!(
        st == StatusCode::CONFLICT && v["reason"] == "quarantined",
        "admin download of a quarantined clip: {st} {v}"
    );
    let (st, v, _) = create_upload(w, player, bad, MIB, declared, "video/mp4").await?;
    ensure!(
        st == StatusCode::CONFLICT && v["reason"] == "quarantined",
        "upload create for a quarantined clip: {st} {v}"
    );
    // The owner's socket was told.
    let msg = pws
        .wait_for(
            Duration::from_secs(5),
            |m| matches!(m, ServerMessage::ClipQuarantined { clip_id, .. } if *clip_id == bad),
        )
        .await
        .context("owner's socket got no clip_quarantined")?;
    if let ServerMessage::ClipQuarantined { reason, .. } = &msg {
        ensure!(reason == "sha256_mismatch", "quarantine reason {reason:?}");
    }
    let audit: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM audit_log WHERE action = 'clip.quarantine' AND target_id = $1",
    )
    .bind(bad.to_string())
    .fetch_one(&w.db)
    .await?;
    ensure!(audit == 1, "clip.quarantine audit rows: {audit}");
    w.steps.log(format!(
        "QA-E2E-01 resolved: mismatch clip {bad} quarantined {:.1} s after upload (object gone, \
         hidden from queue, 409 quarantined on download + re-upload, clip_quarantined pushed, \
         audit row written)",
        took.as_secs_f64()
    ));
    // The honest 11 MiB clip verifies.
    let (ok, took) = await_verification(w, admin, up.clip.id, Sha256Verification::Verified).await?;
    ensure!(
        ok.quarantined_at.is_none(),
        "honest clip quarantined: {ok:?}"
    );
    w.steps.log(format!(
        "honest 11 MiB clip {} verified after {:.1} s",
        up.clip.id,
        took.as_secs_f64()
    ));
    Ok(())
}

// =============================================================================== revocation

fn is_revoked(m: &ServerMessage) -> bool {
    matches!(
        m,
        ServerMessage::Goodbye {
            reason: GoodbyeReason::SessionRevoked
        }
    )
}

/// F-31: refresh-token reuse and a role change push `Goodbye{SessionRevoked}` to the affected
/// socket within 2 s.
async fn revocation(w: &World, admin: &Session) -> Result<()> {
    // --- refresh-token reuse
    let victim = device_login(&w.api, &w.steam, REUSE_USER).await?;
    let target = device_login(&w.api, &w.steam, ROLE_USER).await?;
    let mut vws = WsProbe::connect(&w.api, victim.token()).await?;
    let mut tws = WsProbe::connect(&w.api, target.token()).await?;
    let old = victim.tokens.refresh_token.clone();
    let body = |t: &str| {
        serde_json::to_value(RefreshRequest {
            refresh_token: t.to_owned(),
        })
    };
    let (st, v, _) = w
        .call(Method::POST, "/v1/auth/refresh", None, Some(body(&old)?))
        .await?;
    ensure!(st == 200, "first refresh: {st} {v}");
    ensure!(
        vws.drain(Duration::from_millis(500))
            .await
            .iter()
            .all(|m| !is_revoked(m)),
        "a legitimate refresh closed the socket"
    );
    let t0 = std::time::Instant::now();
    let (st, v, _) = w
        .call(Method::POST, "/v1/auth/refresh", None, Some(body(&old)?))
        .await?;
    ensure!(
        st == StatusCode::UNAUTHORIZED,
        "refresh-token reuse: {st} {v}"
    );
    ensure!(
        vws.wait_for(REVOKE_WAIT, is_revoked).await.is_some(),
        "refresh-token reuse: no Goodbye{{SessionRevoked}} within 2 s"
    );
    w.steps.log(format!(
        "refresh-token reuse: 401, socket got Goodbye{{SessionRevoked}} after {:.2} s",
        t0.elapsed().as_secs_f64()
    ));

    // --- role change (admin, recent login) signs the target out
    let t0 = std::time::Instant::now();
    let (st, v, _) = w
        .call(
            Method::POST,
            &format!("/v1/admin/users/{}/roles", target.me.user_id),
            Some(admin),
            Some(serde_json::to_value(SetRolesRequest {
                roles: vec![Role::Player, Role::Editor],
            })?),
        )
        .await?;
    ensure!(st == 200, "role change: {st} {v}");
    ensure!(
        tws.wait_for(REVOKE_WAIT, is_revoked).await.is_some(),
        "role change: no Goodbye{{SessionRevoked}} within 2 s"
    );
    w.steps.log(format!(
        "role change: target socket got Goodbye{{SessionRevoked}} after {:.2} s",
        t0.elapsed().as_secs_f64()
    ));
    let (st, _, _) = w.call(Method::GET, "/v1/me", Some(admin), None).await?;
    ensure!(
        st == 200,
        "admin session after another user's role change: {st}"
    );
    Ok(())
}

// =============================================================================== step 7

async fn admin_flow(w: &World, admin: &Session, player: &Session, up: &Uploaded) -> Result<()> {
    let id = up.clip.id;
    let (st, v, _) = w
        .call(
            Method::GET,
            "/v1/admin/highlights?kind=clutch&verified=true&sort=score",
            Some(admin),
            None,
        )
        .await?;
    ensure!(st == 200, "queue: {st} {v}");
    let page: Page<AdminClipItem> = serde_json::from_value(v)?;
    let item = page
        .items
        .iter()
        .find(|i| i.clip.id == id)
        .context("uploaded clutch clip not in the admin queue")?;
    ensure!(
        item.verified && item.owner_steam_id == SteamId(PLAYER),
        "{item:?}"
    );
    ensure!(item.clip.local_path.is_none());
    let (st, v, _) = w
        .call(
            Method::POST,
            &format!("/v1/admin/clips/{id}/review"),
            Some(admin),
            Some(json!({ "status": "approved", "note": "QA e2e" })),
        )
        .await?;
    ensure!(st == 200, "review: {st} {v}");
    ensure!(v["review_status"] == "approved", "{v}");
    let (st, v, _) = w
        .call(
            Method::POST,
            &format!("/v1/admin/clips/{id}/review"),
            Some(player),
            Some(json!({ "status": "approved" })),
        )
        .await?;
    ensure!(st == StatusCode::FORBIDDEN, "player reviewing: {st} {v}");
    let (st, v, _) = w
        .call(
            Method::POST,
            "/v1/admin/collections",
            Some(admin),
            Some(json!({ "name": format!("QA e2e {}", w.run_id), "description": "T2.6" })),
        )
        .await?;
    ensure!(st == StatusCode::CREATED, "collection: {st} {v}");
    let col: Collection = serde_json::from_value(v)?;
    let items = format!("/v1/admin/collections/{}/items", col.id);
    let (st, v, _) = w
        .call(
            Method::POST,
            &items,
            Some(admin),
            Some(json!({ "clip_id": id })),
        )
        .await?;
    ensure!(st == StatusCode::CREATED, "add item: {st} {v}");
    let (st, _, _) = w
        .call(
            Method::POST,
            &items,
            Some(admin),
            Some(json!({ "clip_id": id })),
        )
        .await?;
    ensure!(
        st == StatusCode::CONFLICT,
        "duplicate collection item: {st}"
    );
    let (st, v, _) = w
        .call(
            Method::GET,
            &format!("/v1/admin/collections/{}", col.id),
            Some(admin),
            None,
        )
        .await?;
    ensure!(st == 200);
    let detail: CollectionDetail = serde_json::from_value(v)?;
    ensure!(
        detail.items.len() == 1 && detail.items[0].clip.id == id,
        "{detail:?}"
    );
    ensure!(detail.items[0].review_status == csl_contracts::api::ReviewStatus::Approved);
    let (st, v, _) = w
        .call(
            Method::GET,
            &format!("/v1/admin/clips/{id}/download"),
            Some(admin),
            None,
        )
        .await?;
    ensure!(st == 200, "download url: {st} {v}");
    let dl: DownloadUrl = serde_json::from_value(v)?;
    let got = w.api.http.get(&dl.url).send().await?;
    ensure!(
        got.status() == 200,
        "GET presigned download: {}",
        got.status()
    );
    let got = got.bytes().await?;
    ensure!(
        got.len() == up.bytes.len() && sha256_hex(&got) == up.sha,
        "downloaded bytes differ from the uploaded clip"
    );
    w.steps.log(format!(
        "admin: queue -> approve -> collection {} -> download ({} bytes, sha256 identical)",
        col.id,
        got.len()
    ));
    // Remember the collection for the GDPR step.
    sqlx::query("SELECT 1").execute(&w.db).await?;
    COLLECTION.with(|c| c.set(Some(col.id)));
    Ok(())
}

thread_local! {
    static COLLECTION: std::cell::Cell<Option<Uuid>> = const { std::cell::Cell::new(None) };
}

// =============================================================================== step 8

async fn stored_events(w: &World, server: Uuid) -> Result<i64> {
    Ok(
        sqlx::query_scalar("SELECT count(*) FROM telemetry_events WHERE server_id = $1")
            .bind(server)
            .fetch_one(&w.db)
            .await?,
    )
}

fn ack(body: &str) -> (u64, u64) {
    let v: Value = serde_json::from_str(body).unwrap_or(Value::Null);
    (
        v["accepted"].as_u64().unwrap_or(0),
        v["duplicates"].as_u64().unwrap_or(0),
    )
}

async fn adversarial(w: &World, _admin: &Session, server: &GameServer) -> Result<()> {
    let sid = server.secret.server_id.0;
    let mut accepted_total = 0u64;
    let mut seq = 1u64;
    for (i, s) in [
        Scenario::Duplicates,
        Scenario::ReplayedSeq,
        Scenario::BadSignature,
        Scenario::SkewedTimestamp,
        Scenario::ServerMismatch,
        Scenario::OversizeBatch,
        Scenario::OutOfOrder,
    ]
    .into_iter()
    .enumerate()
    {
        let p = plan(s, &w.sim_cfg(server, 20 + i as u64, s.name(), seq));
        seq += 1_000;
        let mut outcomes = Vec::new();
        for r in &p.requests {
            let (st, body) = w.send_checked(r).await?;
            if (200..300).contains(&st) {
                accepted_total += ack(&body).0;
            }
            outcomes.push(format!("{} -> {st} {}", r.label, body.trim()));
        }
        // Replays and rejected requests stored nothing beyond what was acknowledged.
        ensure!(
            u64::try_from(stored_events(w, sid).await?)? == accepted_total,
            "{}: stored events differ from acknowledged ({accepted_total}): {outcomes:#?}",
            s.name()
        );
        w.steps
            .log(format!("{}: {}", s.name(), outcomes.join("; ")));
    }
    // Unknown server and missing signature: 401 (indistinguishable).
    let p = plan(
        Scenario::Match2v2,
        &w.sim_cfg(server, 40, "unknown-server", seq),
    );
    let r = &p.requests[0];
    let mut other = r.clone();
    let ghost = Uuid::new_v4().to_string();
    let body = String::from_utf8(other.body.clone())?.replacen(
        &server.secret.server_id.to_string(),
        &ghost,
        1,
    );
    other.body = body.into_bytes();
    other.server_header = ghost;
    other.signature = csl_telemetry::signing::sign(
        server.secret.secret.as_bytes(),
        &other.timestamp,
        &other.body,
    );
    let (st, _) = w.send(&other).await?;
    ensure!(st == 401, "unknown server: {st}");
    let (st, _) = w
        .api
        .post_telemetry(&r.server_header, &r.timestamp, "", r.body.clone())
        .await?;
    ensure!(st == 401, "missing signature: {st}");
    ensure!(u64::try_from(stored_events(w, sid).await?)? == accepted_total);
    Ok(())
}

async fn rotation(w: &World, admin: &Session, server: &GameServer) -> Result<()> {
    let sid = server.secret.server_id;
    let mut cfg = w.sim_cfg(server, 31, "rotation", 1);
    cfg.chunk_size = 3;
    let p = plan(Scenario::Match2v2, &cfg);
    ensure!(p.requests.len() >= 6, "rotation plan too short");
    let old = server.secret.secret.clone();
    let resign = |r: &SignedRequest, secret: &str| -> SignedRequest {
        let mut x = r.clone();
        x.signature = csl_telemetry::signing::sign(secret.as_bytes(), &x.timestamp, &x.body);
        x
    };
    let fresh = |body: &str| ack(body).0;
    let (st, b) = w.send(&p.requests[0]).await?;
    ensure!(st == 200 && fresh(&b) == 3, "before rotation: {st} {b}");
    let (st, v, _) = w
        .call(
            Method::POST,
            &format!("/v1/admin/servers/{sid}/rotate"),
            Some(admin),
            None,
        )
        .await?;
    ensure!(st == 200, "rotate: {st} {v}");
    let new: ServerSecret = serde_json::from_value(v)?;
    ensure!(
        new.server_id == sid && new.secret != old,
        "rotation returned the old secret"
    );
    let rotated_at = std::time::Instant::now();
    // Inside the grace period both secrets work.
    let (st, b) = w.send(&resign(&p.requests[1], &old)).await?;
    ensure!(
        st == 200 && fresh(&b) == 3,
        "old secret inside grace: {st} {b}"
    );
    let (st, b) = w.send(&resign(&p.requests[2], &new.secret)).await?;
    ensure!(st == 200 && fresh(&b) == 3, "new secret: {st} {b}");
    // A batch captured before the rotation and replayed inside the grace period (new secret
    // epoch) must not be stored again.
    let (st, b) = w.send(&p.requests[0]).await?;
    ensure!(
        st == 401 || (st == 200 && fresh(&b) == 0),
        "pre-rotation batch replayed after rotation was stored again: {st} {b}"
    );
    ensure!(
        rotated_at.elapsed() < Duration::from_secs(ROTATION_GRACE_S),
        "grace-period checks took too long"
    );
    // After the grace period only the new secret works.
    tokio::time::sleep(
        Duration::from_secs(ROTATION_GRACE_S + 1).saturating_sub(rotated_at.elapsed()),
    )
    .await;
    let (st, b) = w.send(&resign(&p.requests[3], &old)).await?;
    ensure!(st == 401, "old secret after grace: {st} {b}");
    let (st, b) = w.send(&resign(&p.requests[3], &new.secret)).await?;
    ensure!(
        st == 200 && fresh(&b) == 3,
        "new secret after grace: {st} {b}"
    );
    // Deactivated server: everything is 401.
    let (st, _, _) = w
        .call(
            Method::DELETE,
            &format!("/v1/admin/servers/{sid}"),
            Some(admin),
            None,
        )
        .await?;
    ensure!(st == StatusCode::NO_CONTENT, "deactivate: {st}");
    let (st, b) = w.send(&resign(&p.requests[4], &new.secret)).await?;
    ensure!(st == 401, "deactivated server accepted telemetry: {st} {b}");
    ensure!(stored_events(w, sid.0).await? == 12);
    w.steps.log(format!(
        "rotation: old secret ok inside {ROTATION_GRACE_S} s grace, 401 after; replay deduped; \
         deactivated server 401"
    ));
    Ok(())
}

// =============================================================================== step 9

async fn evaluate_highlights(
    w: &World,
    runs: &[MatchRun],
    last_ingest: std::time::Instant,
) -> Result<()> {
    // Let the engine finalize everything: highlights stop appearing after the last ingest plus
    // the wipe hold (30 s), reorder (2 s), grace (5 s) and post-roll (4 s).
    let mut last_count = -1i64;
    let mut stable_since = std::time::Instant::now();
    loop {
        let n: i64 = sqlx::query_scalar("SELECT count(*) FROM highlights")
            .fetch_one(&w.db)
            .await?;
        if n != last_count {
            last_count = n;
            stable_since = std::time::Instant::now();
        }
        if last_ingest.elapsed() > Duration::from_secs(50)
            && stable_since.elapsed() > Duration::from_secs(6)
        {
            break;
        }
        ensure!(
            last_ingest.elapsed() < Duration::from_secs(180),
            "highlights still changing 180 s after the last ingest"
        );
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    let mut labels = Vec::new();
    let mut dets = Vec::new();
    let mut total = 0usize;
    for run in runs {
        let rows = sqlx::query(
            "SELECT id, player_steam_id, match_id, body FROM highlights WHERE server_id = $1",
        )
        .bind(run.server.secret.server_id.0)
        .fetch_all(&w.db)
        .await?;
        let mut hs = Vec::new();
        for r in rows {
            let id: Uuid = r.try_get("id")?;
            let steam: i64 = r.try_get("player_steam_id")?;
            let h: Highlight = serde_json::from_value(r.try_get("body")?)?;
            // ADR-0014 integrity of every stored highlight.
            ensure!(h.id.0 == id && h.player.0 == u64::try_from(steam)?, "{h:?}");
            ensure!(h.source == HighlightSource::Telemetry { verified: true });
            ensure!((0.0..=100.0).contains(&h.score) && !h.kinds.is_empty());
            let TimeWindow { start_ms, end_ms } = h.window;
            ensure!(start_ms <= h.peak_ms && h.peak_ms <= end_ms);
            let ids: Vec<Uuid> = h.event_ids.iter().map(|e| e.0).collect();
            let known: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM telemetry_events WHERE server_id = $1 AND event_id = ANY($2)",
            )
            .bind(run.server.secret.server_id.0)
            .bind(&ids)
            .fetch_one(&w.db)
            .await?;
            ensure!(
                usize::try_from(known)? == ids.len(),
                "highlight {} references events this server never sent",
                h.id
            );
            let mid: Option<Uuid> = r.try_get("match_id")?;
            ensure!(mid.is_some() && mid == h.match_id.map(|m| m.0), "{h:?}");
            hs.push(h);
        }
        let events = run.plan.all_events();
        let m = label_match(&events);
        for (attacker, ev) in &m.teamkills {
            ensure!(
                !hs.iter()
                    .any(|h| h.player == *attacker && h.event_ids.contains(ev)),
                "{}: teamkill credited to {attacker}",
                run.server.name
            );
        }
        total += hs.len();
        dets.extend(detections(&m.match_key, &hs, &rounds_of(&events)));
        labels.extend(m.labels);
    }
    let s = score(&labels, &dets);
    println!(
        "highlights via HTTP pipeline vs QA oracle: {} matches, {total} highlights\n{s}",
        runs.len()
    );
    let mut failures = Vec::new();
    for f in FAMILIES {
        let fs = s.family(f);
        let (p, r) = targets(f);
        if fs.precision() < p || fs.recall() < r || fs.labels == 0 {
            failures.push(format!(
                "{f}: labels {} precision {:.4} (>= {p}) recall {:.4} (>= {r}); FP {:?}; misses {:?}",
                fs.labels,
                fs.precision(),
                fs.recall(),
                fs.false_positives,
                fs.misses
            ));
        }
    }
    ensure!(
        failures.is_empty(),
        "highlight targets missed:\n{}",
        failures.join("\n")
    );
    w.steps.log(format!(
        "highlights: {total} stored, all families meet the csl-highlights targets"
    ));
    Ok(())
}

// =============================================================================== step 10

async fn gdpr(
    w: &mut World,
    admin: &Session,
    player: &Session,
    up: &Uploaded,
    clutch: &Highlight,
    pws: &mut WsProbe,
) -> Result<()> {
    let uid = player.me.user_id.0;
    let r = w
        .api
        .http
        .get(w.api.url("/v1/me/export"))
        .bearer_auth(player.token())
        .send()
        .await?;
    ensure!(r.status() == 200, "export: {}", r.status());
    let cd = r
        .headers()
        .get("content-disposition")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    ensure!(cd.starts_with("attachment"), "Content-Disposition {cd:?}");
    let text = r.text().await?;
    ensure!(
        !text.contains(player.token()) && !text.contains(&player.tokens.refresh_token),
        "export contains tokens"
    );
    let export: AccountExport = serde_json::from_str(&text)?;
    ensure!(export.profile_steam_id_matches(PLAYER), "export profile");
    ensure!(
        export.clips.iter().any(|c| c.id == up.clip.id),
        "export lacks the uploaded clip"
    );
    ensure!(
        export.highlights.iter().any(|h| h.id == clutch.id),
        "export lacks the clutch highlight"
    );
    ensure!(!export.sessions.is_empty());
    let keys: Vec<(Uuid, String)> =
        sqlx::query_as("SELECT id, object_key FROM clips WHERE owner_id = $1")
            .bind(uid)
            .fetch_all(&w.db)
            .await?;
    ensure!(keys.len() == export.clips.len(), "export clip count");
    let uploaded_keys: Vec<String> = sqlx::query_scalar(
        "SELECT c.object_key FROM clips c WHERE c.owner_id = $1 AND c.upload_status = 'uploaded'",
    )
    .bind(uid)
    .fetch_all(&w.db)
    .await?;
    ensure!(!uploaded_keys.is_empty());
    for k in &uploaded_keys {
        ensure!(
            w.store.head(k).await.map_err(|e| anyhow!("{e}"))?.is_some(),
            "object {k} missing before deletion"
        );
    }

    let (st, v, _) = w.call(Method::DELETE, "/v1/me", Some(player), None).await?;
    ensure!(st == StatusCode::NO_CONTENT, "DELETE /v1/me: {st} {v}");
    let deleted_at = std::time::Instant::now();
    let (st, _, _) = w.call(Method::GET, "/v1/me", Some(player), None).await?;
    ensure!(st == StatusCode::UNAUTHORIZED, "token after deletion: {st}");
    let ids: Vec<Uuid> = keys.iter().map(|(id, _)| *id).collect();
    let clips: i64 = sqlx::query_scalar("SELECT count(*) FROM clips WHERE id = ANY($1)")
        .bind(&ids)
        .fetch_one(&w.db)
        .await?;
    let uploads: i64 = sqlx::query_scalar("SELECT count(*) FROM uploads WHERE clip_id = ANY($1)")
        .bind(&ids)
        .fetch_one(&w.db)
        .await?;
    let users: i64 = sqlx::query_scalar("SELECT count(*) FROM users WHERE id = $1")
        .bind(uid)
        .fetch_one(&w.db)
        .await?;
    ensure!(
        (clips, uploads, users) == (0, 0, 0),
        "rows left after DELETE /v1/me: clips {clips}, uploads {uploads}, users {users}"
    );
    for k in &uploaded_keys {
        ensure!(
            w.store.head(k).await.map_err(|e| anyhow!("{e}"))?.is_none(),
            "object {k} still in the bucket after DELETE /v1/me"
        );
    }
    let pending: i64 = sqlx::query_scalar("SELECT count(*) FROM pending_object_deletions")
        .fetch_one(&w.db)
        .await?;
    ensure!(pending == 0, "{pending} object deletions still pending");
    if let Some(col) = COLLECTION.with(std::cell::Cell::get) {
        let (st, v, _) = w
            .call(
                Method::GET,
                &format!("/v1/admin/collections/{col}"),
                Some(admin),
                None,
            )
            .await?;
        ensure!(st == 200, "{st}");
        let d: CollectionDetail = serde_json::from_value(v)?;
        ensure!(d.items.is_empty(), "deleted clip still in a collection");
    }
    let (st, _, _) = w
        .call(
            Method::GET,
            &format!("/v1/admin/clips/{}/download", up.clip.id),
            Some(admin),
            None,
        )
        .await?;
    ensure!(
        st == StatusCode::NOT_FOUND,
        "download of a deleted clip: {st}"
    );
    let left: i64 =
        sqlx::query_scalar("SELECT count(*) FROM highlights WHERE player_steam_id = $1")
            .bind(i64::try_from(PLAYER)?)
            .fetch_one(&w.db)
            .await?;
    w.steps.log(format!(
        "GDPR: export ok; DELETE /v1/me removed {} clip rows and {} objects; {left} highlight \
         rows keep the SteamID with user_id NULL (match data)",
        ids.len(),
        uploaded_keys.len()
    ));
    // F-31: the deleted account's socket is closed at once (no wait for the 60 s revalidation).
    let bye = pws.wait_for(REVOKE_WAIT, is_revoked).await;
    match bye {
        Some(m) => w.steps.log(format!(
            "deleted account's socket got {m:?} after {:.1} s",
            deleted_at.elapsed().as_secs_f64()
        )),
        None => w.findings.record(
            "QA-E2E-02",
            "the realtime socket of a deleted account got no Goodbye{SessionRevoked} within 2 s",
        ),
    }
    Ok(())
}

trait ProfileCheck {
    fn profile_steam_id_matches(&self, steam: u64) -> bool;
}

impl ProfileCheck for AccountExport {
    fn profile_steam_id_matches(&self, steam: u64) -> bool {
        serde_json::to_value(&self.profile)
            .map(|v| v["steam_id"] == json!(steam.to_string()) || v["steam_id"] == json!(steam))
            .unwrap_or(false)
    }
}
