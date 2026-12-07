//! Load generator for `csl-api` (real release binary, real PostgreSQL 16).
//!
//! ```text
//! api_load seed  --db <url> --out <seed.json> [--clips 100000] [--owners 200] [--presign-users 64]
//!                [--no-vacuum]
//! api_load run   --base <url> --seed <seed.json> --scenario telemetry|presign|queue|baseline|all
//!                [--n <requests per config>]
//! ```
//!
//! `seed` writes users, bearer tokens (dummy, local-only), clips and active uploads straight into
//! PostgreSQL (SQL, no API calls) so a 100k-clip table exists without 100k uploads. Tokens are
//! stored as SHA-256 exactly like `csl_api::crypto::hash_token`. It ends with `VACUUM ANALYZE`
//! (`--no-vacuum`: `ANALYZE` only, leaving the GIN pending lists of the bulk insert in place).
//!
//! `run` measures client-side wall-clock latency of every request over a keep-alive reqwest pool
//! on loopback. The server and the load generator share the same 4 vCPUs, so absolute numbers
//! are conservative (the generator steals CPU from the server); relative comparisons hold.

use csl_contracts::clip::{ClipMetadata, UploadStatus, VideoCodec, VideoInfo};
use csl_contracts::ids::{ClipId, EventId, ServerId, SteamId};
use csl_contracts::telemetry::{
    Region, TeamFormat, TeamRoster, TelemetryBatch, TelemetryEvent, TelemetryEventKind,
};
use csl_perf::{Dist, Rng, host_banner};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::postgres::PgPoolOptions;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use uuid::Uuid;

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_millis() as i64
}

fn arg(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1).cloned())
}

fn token_hash(t: &str) -> Vec<u8> {
    Sha256::digest(t.as_bytes()).to_vec()
}

fn new_token() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}

// ------------------------------------------------------------------------------------ seed

async fn seed(args: &[String]) -> anyhow::Result<()> {
    let db = arg(args, "--db").expect("--db");
    let out = arg(args, "--out").expect("--out");
    let n_clips: i64 = arg(args, "--clips").map_or(100_000, |s| s.parse().expect("clips"));
    let n_owners: usize = arg(args, "--owners").map_or(200, |s| s.parse().expect("owners"));
    let n_presign: usize = arg(args, "--presign-users").map_or(64, |s| s.parse().expect("users"));
    let pool = PgPoolOptions::new().max_connections(4).connect(&db).await?;
    let now = now_ms();

    let mk_user = |i: usize, base: i64, prefix: &str| {
        (Uuid::now_v7(), base + i as i64, format!("{prefix} {i}"))
    };
    let admin = (
        Uuid::now_v7(),
        76_561_198_000_000_001i64,
        "Perf Admin".to_string(),
    );
    let owners: Vec<_> = (0..n_owners)
        .map(|i| mk_user(i, 76_561_198_100_000_000, "Owner"))
        .collect();
    let presign: Vec<_> = (0..n_presign)
        .map(|i| mk_user(i, 76_561_198_200_000_000, "Uploader"))
        .collect();
    for (id, steam, name) in std::iter::once(&admin).chain(&owners).chain(&presign) {
        sqlx::query("INSERT INTO users (id, steam_id, display_name, created_at, last_login_at) VALUES ($1,$2,$3,$4,$4)")
            .bind(id).bind(steam).bind(name).bind(now)
            .execute(&pool).await?;
    }
    sqlx::query("INSERT INTO user_roles (user_id, role, granted_at) VALUES ($1,'admin',$2)")
        .bind(admin.0)
        .bind(now)
        .execute(&pool)
        .await?;

    // Bearer tokens for the admin and the uploaders.
    let mint = async |user: Uuid| -> anyhow::Result<String> {
        let token = new_token();
        let family = Uuid::now_v7();
        sqlx::query("INSERT INTO token_families (id, user_id, created_at, last_refreshed_at, expires_at) VALUES ($1,$2,$3,$3,$4)")
            .bind(family).bind(user).bind(now).bind(now + 24 * 3600 * 1000)
            .execute(&pool).await?;
        sqlx::query("INSERT INTO access_tokens (token_hash, family_id, user_id, expires_at) VALUES ($1,$2,$3,$4)")
            .bind(token_hash(&token)).bind(family).bind(user).bind(now + 24 * 3600 * 1000)
            .execute(&pool).await?;
        Ok(token)
    };
    let admin_token = mint(admin.0).await?;

    // Bulk clips: 90 % uploaded, 7 % not_uploaded, 3 % uploading; created over the last 90 days.
    let template = serde_json::to_value(ClipMetadata {
        id: ClipId::new(),
        owner: None,
        created_at: now,
        title: "Triple kill on the dome".into(),
        duration_ms: 20_000,
        video: VideoInfo {
            codec: VideoCodec::H264,
            width: 1920,
            height: 1080,
            fps: 60.0,
            bitrate_kbps: 20_000,
            encoder: None,
        },
        audio_tracks: vec![],
        size_bytes: 40_000_000,
        sha256: None,
        highlight: None,
        match_context: None,
        local_path: None,
        upload: UploadStatus::NotUploaded,
        favorite: false,
        tags: vec![],
    })?;
    let owner_ids: Vec<Uuid> = owners.iter().map(|o| o.0).collect();
    let started = Instant::now();
    sqlx::query(
        "WITH g AS (
           SELECT gen_random_uuid() AS id,
                  ($1::uuid[])[1 + floor(random() * cardinality($1::uuid[]))::int] AS owner_id,
                  $3::bigint - floor(random() * 90 * 86400 * 1000)::bigint AS created_at,
                  s AS n, random() AS r1, random() AS r2, random() AS r3
           FROM generate_series(1, $4::bigint) s)
         INSERT INTO clips (id, owner_id, created_at, registered_at, title, duration_ms, size_bytes, sha256,
                            metadata, object_key, upload_status, uploaded_at, highlight_score, highlight_kinds,
                            player_steam_id, verified, match_id, tournament_id, tournament_name, team_names,
                            review_status)
         SELECT id, owner_id, created_at, created_at, 'Clip ' || n, 20000, 40000000,
                md5(n::text) || md5(n::text || 'x'),
                jsonb_set(jsonb_set($2::jsonb, '{id}', to_jsonb(id::text)), '{created_at}', to_jsonb(created_at)),
                'clips/' || owner_id || '/' || id || '.mp4',
                CASE WHEN r1 < 0.90 THEN 'uploaded' WHEN r1 < 0.97 THEN 'not_uploaded' ELSE 'uploading' END,
                CASE WHEN r1 < 0.90 THEN created_at + 60000 END,
                (r2 * 100)::real,
                CASE floor(r3 * 5)::int WHEN 0 THEN ARRAY['multi_kill'] WHEN 1 THEN ARRAY['clutch'] WHEN 2 THEN ARRAY['team_wipe'] WHEN 3 THEN ARRAY['round_win'] ELSE ARRAY['multi_kill','clutch'] END,
                76561198100000000 + floor(r2 * 5000)::bigint,
                r3 < 0.5,
                CASE WHEN r3 < 0.5 THEN gen_random_uuid() END,
                CASE WHEN r3 < 0.5 THEN md5('tournament' || floor(r2 * 20)::int)::uuid END,
                CASE WHEN r3 < 0.5 THEN 'CSL Cup ' || floor(r2 * 20)::int END,
                ARRAY['Team ' || floor(r2 * 40)::int, 'Team ' || floor(r3 * 40)::int],
                CASE WHEN r2 < 0.60 THEN 'pending' WHEN r2 < 0.85 THEN 'approved' WHEN r2 < 0.95 THEN 'rejected' ELSE 'needs_edit' END
         FROM g",
    )
    .bind(&owner_ids)
    .bind(&template)
    .bind(now)
    .bind(n_clips)
    .execute(&pool)
    .await?;
    sqlx::query("ANALYZE clips").execute(&pool).await?;
    println!(
        "seeded {n_clips} clips in {:.1} s",
        started.elapsed().as_secs_f64()
    );

    // Active uploads for the presign test (one per uploader, 20 parts of 8 MiB).
    let mut uploaders = Vec::new();
    for (id, _, _) in &presign {
        let token = mint(*id).await?;
        let clip = Uuid::now_v7();
        let upload = Uuid::now_v7();
        let key = format!("clips/{id}/{clip}.mp4");
        let part: i64 = 8 * 1024 * 1024;
        let size = part * 19 + 1_000_000;
        let md = {
            let mut m = template.clone();
            m["id"] = json!(clip.to_string());
            m
        };
        sqlx::query("INSERT INTO clips (id, owner_id, created_at, registered_at, title, duration_ms, size_bytes, sha256, metadata, object_key, upload_status) VALUES ($1,$2,$3,$3,'upload',20000,$4,$5,$6,$7,'uploading')")
            .bind(clip).bind(id).bind(now).bind(size).bind(hex::encode(Sha256::digest(clip.as_bytes()))).bind(&md).bind(&key)
            .execute(&pool).await?;
        sqlx::query("INSERT INTO uploads (id, clip_id, owner_id, object_key, provider_upload_id, state, size_bytes, sha256, content_type, part_size, part_count, created_at, updated_at) VALUES ($1,$2,$3,$4,$5,'created',$6,$7,'video/mp4',$8,20,$9,$9)")
            .bind(upload).bind(clip).bind(id).bind(&key).bind(format!("perf-{upload}")).bind(size)
            .bind(hex::encode(Sha256::digest(clip.as_bytes()))).bind(part).bind(now)
            .execute(&pool).await?;
        uploaders.push(json!({"token": token, "upload_id": upload.to_string(), "part_count": 20}));
    }
    // Put every seeded table in its post-autovacuum state before any run, so results do not
    // depend on whether autovacuum got there first (T2.71, BENCHMARKS.md):
    // - ANALYZE all tables, not only `clips`: without `users` statistics the player-name filter
    //   took a p50 of ~16 ms instead of ~4 ms until the autoanalyze.
    // - VACUUM flushes the GIN fast-update pending lists of the trigram indexes (~190-230 pages
    //   after the bulk insert): no-match tournament/team filters took 2.1-2.8 ms in the database
    //   with them and 0.16-0.28 ms without. `--no-vacuum` keeps them (scripts/gin_pending.sh).
    let finish = if args.iter().any(|a| a == "--no-vacuum") {
        "ANALYZE"
    } else {
        "VACUUM ANALYZE"
    };
    sqlx::query(finish).execute(&pool).await?;
    pool.close().await;
    let seed = json!({"admin_token": admin_token, "uploaders": uploaders, "clips": n_clips});
    std::fs::write(&out, serde_json::to_vec_pretty(&seed)?)?;
    println!("wrote {out}");
    Ok(())
}

// ------------------------------------------------------------------------------------ run

struct Outcome {
    ms: Vec<f64>,
    statuses: BTreeMap<u16, usize>,
    wall: Duration,
    extra: usize,
}

/// Run `n` requests with `conc` concurrent workers; `f(i)` performs request `i` and returns
/// (status, extra counter). Latency is measured around `f` only.
async fn drive<F, Fut>(n: usize, conc: usize, f: F) -> Outcome
where
    F: Fn(usize) -> Fut + Send + Sync + 'static,
    Fut: std::future::Future<Output = (u16, usize)> + Send + 'static,
{
    let next = Arc::new(AtomicUsize::new(0));
    let f = Arc::new(f);
    let start = Instant::now();
    let mut tasks = Vec::new();
    for _ in 0..conc {
        let (next, f) = (next.clone(), f.clone());
        tasks.push(tokio::spawn(async move {
            let mut out = Vec::new();
            loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                if i >= n {
                    break;
                }
                let t = Instant::now();
                let (status, extra) = f(i).await;
                out.push((t.elapsed().as_secs_f64() * 1e3, status, extra));
            }
            out
        }));
    }
    let mut o = Outcome {
        ms: vec![],
        statuses: BTreeMap::new(),
        wall: Duration::ZERO,
        extra: 0,
    };
    for t in tasks {
        for (ms, st, ex) in t.await.expect("worker") {
            o.ms.push(ms);
            *o.statuses.entry(st).or_default() += 1;
            o.extra += ex;
        }
    }
    o.wall = start.elapsed();
    o
}

fn report(label: &str, mut o: Outcome, unit_per_req: Option<(&str, usize)>) {
    let n = o.ms.len();
    let d = Dist::of(&mut o.ms);
    let rps = n as f64 / o.wall.as_secs_f64();
    let extra = unit_per_req
        .map(|(u, per)| format!(" | {:.0} {u}/s", rps * per as f64))
        .unwrap_or_default();
    println!(
        "{label}: {n} req in {:.1} s = {rps:.1} req/s{extra} | latency {} | status {:?}",
        o.wall.as_secs_f64(),
        d.line("ms"),
        o.statuses
    );
}

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .pool_max_idle_per_host(256)
        .timeout(Duration::from_secs(60))
        .build()
        .expect("client")
}

struct TelemetryServer {
    id: ServerId,
    secret: String,
    seq: tokio::sync::Mutex<TelemetryState>,
}

struct TelemetryState {
    seq: u64,
    batch_in_match: u32,
    match_key: String,
    rng: Rng,
    round: u32,
    players: Vec<u64>,
}

const PLAYERS_PER_TEAM: u64 = 8;

fn push_ev(
    events: &mut Vec<TelemetryEvent>,
    st: &mut TelemetryState,
    t0: i64,
    kind: TelemetryEventKind,
    round: Option<u32>,
) {
    st.seq += 1;
    events.push(TelemetryEvent {
        event_id: EventId::new(),
        seq: st.seq,
        occurred_at: t0,
        match_key: Some(st.match_key.clone()),
        round,
        kind,
    });
}

fn build_batch(
    server: &TelemetryServer,
    st: &mut TelemetryState,
    n_events: usize,
) -> TelemetryBatch {
    let mut events: Vec<TelemetryEvent> = Vec::with_capacity(n_events);
    let t0 = now_ms();
    if st.batch_in_match == 0 {
        st.match_key = Uuid::new_v4().to_string();
        st.round = 1;
        let base = 76_561_198_300_000_000u64 + (st.seq % 1000) * 100;
        st.players = (0..2 * PLAYERS_PER_TEAM).map(|i| base + i).collect();
        let teams = (0..2)
            .map(|t| TeamRoster {
                team_key: format!("t{t}"),
                name: format!("Team {t}"),
                players: st.players[(t * 8) as usize..((t + 1) * 8) as usize]
                    .iter()
                    .map(|p| SteamId(*p))
                    .collect(),
            })
            .collect();
        push_ev(
            &mut events,
            st,
            t0,
            TelemetryEventKind::MatchStarted {
                format: TeamFormat::EightVEight,
                region: Region::Eu,
                teams,
                external_ref: None,
                tournament_name: Some("Perf Cup".into()),
                map: Some("Procedural Map".into()),
            },
            None,
        );
        let r = st.round;
        push_ev(
            &mut events,
            st,
            t0,
            TelemetryEventKind::RoundStarted { round: r },
            Some(r),
        );
    }
    while events.len() < n_events {
        if events.len() % 100 == 98 && events.len() + 2 <= n_events {
            let r = st.round;
            push_ev(
                &mut events,
                st,
                t0,
                TelemetryEventKind::RoundEnded {
                    round: r,
                    winner_team_key: Some("t0".into()),
                },
                Some(r),
            );
            st.round += 1;
            let r = st.round;
            push_ev(
                &mut events,
                st,
                t0,
                TelemetryEventKind::RoundStarted { round: r },
                Some(r),
            );
            continue;
        }
        let a = st.players[(st.rng.next_u64() % 16) as usize];
        let mut v = st.players[(st.rng.next_u64() % 16) as usize];
        if v == a {
            v = st.players[((st.rng.next_u64() % 15) as usize
                + 1
                + st.players.iter().position(|p| *p == a).unwrap_or(0))
                % 16];
        }
        let roll = st.rng.unit();
        let kind = if roll < 0.6 {
            TelemetryEventKind::PlayerKilled {
                attacker: Some(SteamId(a)),
                victim: SteamId(v),
                weapon: Some("rifle.ak".into()),
                distance_m: Some(30.0),
                headshot: false,
            }
        } else if roll < 0.9 {
            TelemetryEventKind::PlayerDowned {
                attacker: Some(SteamId(a)),
                victim: SteamId(v),
                weapon: Some("rifle.ak".into()),
                distance_m: Some(12.5),
                headshot: true,
            }
        } else {
            TelemetryEventKind::PlayerRevived {
                player: SteamId(v),
                reviver: Some(SteamId(a)),
            }
        };
        let r = st.round;
        push_ev(&mut events, st, t0, kind, Some(r));
    }
    st.batch_in_match = (st.batch_in_match + 1) % 4; // 2000 events per match
    TelemetryBatch {
        protocol: 1,
        server_id: server.id,
        plugin_version: "csl-perf/1".into(),
        events,
    }
}

async fn send_batch(
    c: &reqwest::Client,
    base: &str,
    s: &TelemetryServer,
    n_events: usize,
) -> (u16, usize) {
    // Hold the per-server lock across build+send: a server's seq must arrive in order.
    let mut st = s.seq.lock().await;
    let batch = build_batch(s, &mut st, n_events);
    let body = serde_json::to_vec(&batch).expect("json");
    let ts = (now_ms() / 1000).to_string();
    let sig = csl_telemetry::signing::sign(s.secret.as_bytes(), &ts, &body);
    let r = c
        .post(format!("{base}/v1/telemetry/batch"))
        .header("X-CSL-Server", s.id.to_string())
        .header("X-CSL-Timestamp", ts)
        .header("X-CSL-Signature", sig)
        .header("content-type", "application/json")
        .body(body)
        .send()
        .await;
    match r {
        Ok(resp) => {
            let status = resp.status().as_u16();
            let v: Value = resp.json().await.unwrap_or(Value::Null);
            (status, v["accepted"].as_u64().unwrap_or(0) as usize)
        }
        Err(_) => (0, 0),
    }
}

async fn register_servers(
    c: &reqwest::Client,
    base: &str,
    admin: &str,
    n: usize,
    tag: &str,
) -> Vec<Arc<TelemetryServer>> {
    let mut v = Vec::new();
    for i in 0..n {
        let r = c
            .post(format!("{base}/v1/admin/servers"))
            .bearer_auth(admin)
            .json(&json!({"name": format!("perf-{tag}-{i}"), "region": "eu"}))
            .send()
            .await
            .expect("register");
        assert_eq!(r.status(), 201, "register server");
        let s: Value = r.json().await.expect("json");
        v.push(Arc::new(TelemetryServer {
            id: ServerId(s["server_id"].as_str().expect("id").parse().expect("uuid")),
            secret: s["secret"].as_str().expect("secret").to_string(),
            seq: tokio::sync::Mutex::new(TelemetryState {
                seq: 0,
                batch_in_match: 0,
                match_key: String::new(),
                rng: Rng(0x1234_5678_9abc_def1 ^ (i as u64 + 1)),
                round: 1,
                players: vec![],
            }),
        }));
    }
    v
}

async fn scenario_telemetry(base: &str, admin: &str, n: usize) {
    let c = client();
    println!(
        "## telemetry ingest: signed batches of 500 events (8v8 match flow: MatchStarted, rounds, kills/downs/revives), real highlight engine sink"
    );
    for (servers, conc, ev) in [
        (1usize, 1usize, 500usize),
        (4, 4, 500),
        (16, 16, 500),
        (16, 16, 100),
    ] {
        let srv =
            register_servers(&c, base, admin, servers, &format!("{servers}x{conc}x{ev}")).await;
        for s in &srv {
            // warm-up
            send_batch(&c, base, s, ev).await;
        }
        let (c2, base2) = (c.clone(), base.to_string());
        let srv2 = srv.clone();
        let o = drive(n, conc, move |i| {
            let (c, base, s) = (c2.clone(), base2.clone(), srv2[i % srv2.len()].clone());
            async move { send_batch(&c, &base, &s, ev).await }
        })
        .await;
        let accepted = o.extra;
        let sent = o.ms.len() * ev;
        let label = format!("{servers} servers, {conc} in flight, {ev} events/batch");
        report(&label, o, Some(("events", ev)));
        println!("    accepted {accepted} of {sent} events sent");
    }
}

async fn scenario_presign(base: &str, seed: &Value, n: usize) {
    let c = client();
    println!(
        "## presign-parts: POST /v1/uploads/{{id}}/parts (local SigV4 presign + 1 auth query + 1 upload row query + 1 UPDATE)"
    );
    let ups: Vec<(String, String)> = seed["uploaders"]
        .as_array()
        .expect("uploaders")
        .iter()
        .map(|u| {
            (
                u["token"].as_str().unwrap().to_string(),
                u["upload_id"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    let ups = Arc::new(ups);
    for (conc, parts) in [(1usize, 5u32), (8, 5), (32, 5), (8, 20)] {
        let (c2, base2, ups2) = (c.clone(), base.to_string(), ups.clone());
        let o = drive(n, conc, move |i| {
            let (c, base, ups) = (c2.clone(), base2.clone(), ups2.clone());
            async move {
                let (tok, up) = &ups[i % ups.len()];
                let nums: Vec<u32> = (1..=parts).collect();
                match c
                    .post(format!("{base}/v1/uploads/{up}/parts"))
                    .bearer_auth(tok)
                    .json(&json!({"part_numbers": nums}))
                    .send()
                    .await
                {
                    Ok(r) => {
                        let s = r.status().as_u16();
                        let _ = r.bytes().await;
                        (s, 0)
                    }
                    Err(_) => (0, 0),
                }
            }
        })
        .await;
        report(
            &format!("{conc} in flight, {parts} parts/request"),
            o,
            Some(("urls", parts as usize)),
        );
    }
}

async fn get_status(c: &reqwest::Client, url: &str, tok: &str) -> (u16, usize) {
    match c.get(url).bearer_auth(tok).send().await {
        Ok(r) => {
            let s = r.status().as_u16();
            let b = r.bytes().await.map(|b| b.len()).unwrap_or(0);
            (s, b)
        }
        Err(_) => (0, 0),
    }
}

async fn scenario_queue(base: &str, admin: &str, n: usize) {
    let c = client();
    println!("## admin queue: GET /v1/admin/highlights over the seeded clips table (limit 50)");
    let variants = [
        ("newest", "sort=newest&limit=50"),
        ("oldest", "sort=oldest&limit=50"),
        ("score", "sort=score&limit=50"),
        ("status=pending newest", "status=pending&limit=50"),
        ("kind=clutch newest", "kind=clutch&limit=50"),
        ("min_score=80 score", "min_score=80&sort=score&limit=50"),
        ("tournament name ILIKE", "tournament=Cup%2012&limit=50"),
        ("team ILIKE", "team=Team%207&limit=50"),
        ("player name ILIKE", "player=Owner%2017&limit=50"),
        ("verified=true newest", "verified=true&limit=50"),
        (
            "tournament ILIKE no match",
            "tournament=zzznomatch&limit=50",
        ),
        ("team ILIKE no match", "team=zzznomatch&limit=50"),
        ("player ILIKE no match", "player=zzznomatch&limit=50"),
        (
            "assigned_to (none) newest",
            "assigned_to=00000000-0000-0000-0000-000000000001&limit=50",
        ),
    ];
    for (name, qs) in variants {
        for conc in [1usize, 8] {
            let (c2, url, tok) = (
                c.clone(),
                format!("{base}/v1/admin/highlights?{qs}"),
                admin.to_string(),
            );
            let reqs = if conc == 1 { n.min(300) } else { n.min(800) };
            let o = drive(reqs, conc, move |_| {
                let (c, url, tok) = (c2.clone(), url.clone(), tok.clone());
                async move { get_status(&c, &url, &tok).await }
            })
            .await;
            report(&format!("{name:<24} {conc} in flight"), o, None);
        }
    }
    // Keyset pagination: walk 100 pages deep and time each page.
    let mut cursor: Option<String> = None;
    let mut ms = Vec::new();
    for _ in 0..100 {
        let mut url = format!("{base}/v1/admin/highlights?sort=newest&limit=50");
        if let Some(cur) = &cursor {
            url.push_str(&format!("&cursor={cur}"));
        }
        let t = Instant::now();
        let r = c.get(&url).bearer_auth(admin).send().await.expect("page");
        let v: Value = r.json().await.expect("json");
        ms.push(t.elapsed().as_secs_f64() * 1e3);
        cursor = v["next_cursor"].as_str().map(str::to_string);
        if cursor.is_none() {
            break;
        }
    }
    println!(
        "keyset pagination, newest, pages 1..{}: {}",
        ms.len(),
        Dist::of(&mut ms).line("ms")
    );
}

async fn scenario_baseline(base: &str, admin: &str, n: usize) {
    let c = client();
    println!("## baselines: /health (no DB), /v1/me (auth query only)");
    for (name, path, tok) in [("/health", "/health", ""), ("/v1/me", "/v1/me", admin)] {
        for conc in [1usize, 8, 32] {
            let (c2, url, tok) = (c.clone(), format!("{base}{path}"), tok.to_string());
            let o = drive(n, conc, move |_| {
                let (c, url, tok) = (c2.clone(), url.clone(), tok.clone());
                async move { get_status(&c, &url, &tok).await }
            })
            .await;
            report(&format!("{name} {conc} in flight"), o, None);
        }
    }
}

async fn run(args: &[String]) -> anyhow::Result<()> {
    let base = arg(args, "--base").expect("--base");
    let seed: Value =
        serde_json::from_slice(&std::fs::read(arg(args, "--seed").expect("--seed"))?)?;
    let admin = seed["admin_token"]
        .as_str()
        .expect("admin token")
        .to_string();
    let scenario = arg(args, "--scenario").unwrap_or_else(|| "all".into());
    let n: usize = arg(args, "--n").map_or(1000, |s| s.parse().expect("n"));
    host_banner();
    println!(
        "# base {base}; {} clips seeded; n={n} requests per configuration",
        seed["clips"]
    );
    let all = scenario == "all";
    if all || scenario == "baseline" {
        scenario_baseline(&base, &admin, n).await;
    }
    if all || scenario == "telemetry" {
        scenario_telemetry(&base, &admin, n.min(400)).await;
    }
    if all || scenario == "presign" {
        scenario_presign(&base, &seed, n).await;
    }
    if all || scenario == "queue" {
        scenario_queue(&base, &admin, n).await;
    }
    Ok(())
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("seed") => seed(&args).await,
        Some("run") => run(&args).await,
        _ => {
            eprintln!("usage: api_load seed|run (see file header)");
            Ok(())
        }
    }
}
