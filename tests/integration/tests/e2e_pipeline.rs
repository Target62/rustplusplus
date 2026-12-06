//! End-to-end pipeline skeleton (T2.6, Agent 12): telemetry -> backend -> highlight -> desktop
//! (simulated recorder) -> upload -> admin visibility.
//!
//! Every test is `#[ignore]` until the components land; each step carries a `TODO(T2.x)` marker
//! naming the task that unblocks it. The skeleton compiles today and the pieces that already
//! exist (simulator, signing, harness env discovery, reference model) are wired in, so filling a
//! step is a local change.
//!
//! Run (once components exist):
//! ```text
//! tools/qa/pg.sh reset csl_qa_e2e
//! eval "$(tools/qa/s3-emulator.sh start | grep ^export)"
//! CSL_QA_DATABASE_URL=$(tools/qa/pg.sh url csl_qa_e2e) CSL_QA_API_URL=http://127.0.0.1:18080 \
//!   cargo test -p csl-integration-tests --test e2e_pipeline -- --ignored --test-threads=1
//! ```
//!
//! Linux-only by design: the real recorder (WGC/MF) cannot run here, so the desktop side is a
//! *simulated recorder* that speaks the real IPC contract and writes real (ffmpeg-generated) MP4s.

use anyhow::{Result, bail};
use csl_contracts::highlight::HighlightKind;
use csl_integration_tests::harness::{QaEnv, media_check, qa_script};
use csl_integration_tests::sim::{GroundTruth, Plan, Scenario, SimConfig, plan};
use std::path::PathBuf;

// ----------------------------------------------------------------------------- scaffolding

/// Marks a not-yet-implementable step. Returns an error that names the blocking task.
fn pending<T>(task: &str, what: &str) -> Result<T> {
    bail!("{task}: {what} (component not available yet)")
}

/// Everything the pipeline tests need from the outside world.
struct World {
    env: QaEnv,
    sim_cfg: SimConfig,
}

impl World {
    /// Boot the world. Requires Postgres, the S3 emulator and a running backend.
    fn boot() -> Result<Self> {
        let env = QaEnv::from_env();
        env.qa_database_url().map_err(anyhow::Error::msg)?;
        if env.s3.is_none() {
            bail!(
                "S3 emulator not configured: eval \"$(tools/qa/s3-emulator.sh start | grep ^export)\""
            );
        }
        if env.api_url.is_none() {
            bail!("CSL_QA_API_URL not set (backend base URL)");
        }
        let now = i64::try_from(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_secs(),
        )?;
        // TODO(T1.08/T2.2): spawn `csl-api` ourselves with DATABASE_URL, S3 endpoint/keys, a test
        // OpenID provider URL, and wait for GET /health. Env var names are Agent 08's to define.
        Ok(Self {
            env,
            sim_cfg: SimConfig::new(now),
        })
    }

    /// Admin registers a game server; returns `(server_id, secret)` to sign telemetry with.
    fn register_game_server(&mut self) -> Result<(String, String)> {
        // TODO(T2.2/T2.4): POST /v1/admin/servers with an admin bearer token (API.md §1 admin).
        //   Needs a way to mint an admin in a fresh DB: seed row via SQL or a `csl-api admin
        //   create` CLI (request to Agent 08). Then set self.sim_cfg.{server_id,secret}.
        pending("T2.2", "register game server via admin API")
    }

    /// Complete the Steam device-pairing flow for a test player and return an access token.
    fn sign_in_player(&mut self, _steam_id: u64) -> Result<String> {
        // TODO(T2.3): POST /v1/auth/device -> GET /auth/steam/start -> fake OpenID provider
        //   (backend must allow an overridable OpenID endpoint in test mode; strict return_to
        //   and claimed_id checks stay on) -> POST /v1/auth/device/token.
        pending(
            "T2.3",
            "device-flow sign-in against a fake Steam OpenID endpoint",
        )
    }

    /// Open `/v1/realtime`, return a handle that yields `ServerMessage`s.
    fn connect_realtime(&mut self, _token: &str) -> Result<RealtimeProbe> {
        // TODO(T2.3): WS client (tokio-tungstenite) with `Sec-WebSocket-Protocol: csl.v1, bearer.<t>`;
        //   assert first message is Hello{protocol:1}; run NTP-style ping/pong sync.
        pending("T2.3", "websocket client for /v1/realtime")
    }

    /// POST every request of `plan` and check per-request expectations.
    fn send_telemetry(&self, plan: &Plan) -> Result<()> {
        // The HTTP client logic already exists in the telemetry-sim binary; reuse its code path by
        // moving `post_one` into the library when this is implemented (small refactor).
        // TODO(T2.2): POST each SignedRequest to {api_url}/v1/telemetry/batch, assert
        //   `req.expect.check(status, body)`.
        let _ = (plan, &self.env);
        pending("T2.2", "backend telemetry ingest endpoint")
    }
}

/// Collects server pushes for a connected desktop (simulated).
struct RealtimeProbe;

impl RealtimeProbe {
    /// Wait up to `timeout` for a `HighlightDetected` and return its highlight.
    fn next_highlight(
        &mut self,
        _timeout: std::time::Duration,
    ) -> Result<csl_contracts::highlight::Highlight> {
        // TODO(T2.3): read ServerMessage frames until HighlightDetected.
        pending("T2.3", "receive HighlightDetected over websocket")
    }
}

/// Simulated recorder: implements the `RecorderCommand` -> `RecorderEvent` contract and produces
/// real MP4 files from the ffmpeg fixture generator (never ships; lives in the QA crate only).
struct SimulatedRecorder {
    out_dir: PathBuf,
}

impl SimulatedRecorder {
    fn start(out_dir: PathBuf) -> Result<Self> {
        // TODO(T2.1): choose the IPC transport. The real pipe is Windows-only (`\\.\pipe\...`);
        //   request a transport abstraction (Unix socket on Linux) from Agents 02/07 so the real
        //   desktop supervisor can be pointed at this process. Until then tests may call the
        //   recorder client library directly against an in-memory duplex stream.
        let _ = &out_dir;
        pending(
            "T2.1",
            "recorder IPC server (simulated) + desktop supervisor client",
        )
    }

    /// Handle `SaveClip`: copy/trim a generated fixture to `output_path`, reply `ClipSaved`.
    fn expect_save_clip(&mut self) -> Result<PathBuf> {
        // TODO(T2.1): map request range through ClockMapping and assert it covers the highlight
        //   window (pre/post-roll from ClipSettings) on the capture timeline; produce the file via
        //   tools/qa/gen-fixtures.sh output; return its path.
        let _clip = self.out_dir.join("clip.mp4");
        pending("T2.1", "SaveClip handling")
    }
}

fn truth_clutch(p: &Plan) -> Option<(csl_contracts::ids::SteamId, u32)> {
    p.truth.iter().find_map(|t| match t {
        GroundTruth::Clutch {
            player, opponents, ..
        } => Some((*player, *opponents)),
        _ => None,
    })
}

// ----------------------------------------------------------------------------- reporting

/// Not ignored: prints what the E2E environment looks like so CI logs explain skipped coverage.
#[test]
fn e2e_environment_report() {
    let env = QaEnv::from_env();
    println!("database: {:?}", env.qa_database_url());
    println!("api_url:  {:?}", env.api_url);
    println!("s3:       {:?}", env.s3.as_ref().map(|s| &s.endpoint));
    println!("pg.sh:    {}", qa_script("pg.sh").display());
    // The scenario plans the E2E tests depend on must always be generatable.
    for s in [
        Scenario::Clutch,
        Scenario::TeamWipe,
        Scenario::MultiKill,
        Scenario::TeamKill,
    ] {
        assert!(!plan(s, &SimConfig::new(1_796_515_200)).requests.is_empty());
    }
}

// ----------------------------------------------------------------------------- E2E tests

/// Happy path: signed clutch telemetry -> highlight pushed to the player -> clip saved from the
/// replay buffer -> multipart upload to R2 emulator -> editor sees it and can download it.
#[test]
#[ignore = "T2.6: needs backend (T1.08/T2.2), desktop WS client (T2.3), recorder IPC (T2.1), admin API (T2.4)"]
fn e2e_clutch_from_telemetry_to_admin_dashboard() -> Result<()> {
    let mut w = World::boot()?;

    // 1. Admin registers the game server; the secret is shown once.   (T2.2/T2.4)
    let (_server_id, _secret) = w.register_game_server()?;

    // 2. Player signs in on the "desktop" and opens the realtime channel.   (T2.3)
    let plan = plan(Scenario::Clutch, &w.sim_cfg);
    let (player, opponents) = truth_clutch(&plan).expect("scenario defines a clutch");
    let token = w.sign_in_player(player.0)?;
    let mut ws = w.connect_realtime(&token)?;

    // 3. Game server plugin (simulator) delivers the signed batches.   (T2.2)
    w.send_telemetry(&plan)?;

    // 4. Highlight arrives over WS: Clutch{opponents:3}, verified, window sane.   (T2.2 + T2.3)
    let h = ws.next_highlight(std::time::Duration::from_secs(10))?;
    assert_eq!(h.player, player);
    assert!(h.kinds.contains(&HighlightKind::Clutch { opponents }));
    assert!(matches!(
        h.source,
        csl_contracts::highlight::HighlightSource::Telemetry { verified: true }
    ));
    assert!(h.window.start_ms <= h.peak_ms && h.peak_ms <= h.window.end_ms);
    assert!(h.score > 0.0 && h.score <= 100.0);

    // 5. Desktop asks the (simulated) recorder to save the window.   (T2.1)
    let mut rec = SimulatedRecorder::start(std::env::temp_dir().join("csl-qa-e2e"))?;
    let clip_path = rec.expect_save_clip()?;
    let check = media_check(&clip_path, &["--min-duration", "5", "--faststart"])?;
    assert!(check.ok, "{}", check.output);

    // 6. Desktop registers + uploads the clip (multipart to the S3 emulator).   (T2.3)
    //    POST /v1/clips -> POST /v1/clips/{id}/upload -> POST /v1/uploads/{id}/parts ->
    //    PUT parts (presigned) -> POST /v1/uploads/{id}/complete; verify HEAD size == file size
    //    and sha256 matches.
    pending::<()>("T2.3", "uploader against presigned S3-emulator URLs")?;

    // 7. Editor sees the clip in the admin queue and can fetch the original.   (T2.4)
    //    GET /v1/admin/highlights?kind=clutch&min_score=..; GET /v1/admin/clips/{id}/download;
    //    bytes sha256 == clip sha256; POST review approve; status persists.
    pending::<()>("T2.4", "admin highlight queue + download")?;
    Ok(())
}

/// Authenticity: forged, replayed, skewed and oversize telemetry never create highlights.
#[test]
#[ignore = "T2.6: needs backend telemetry ingest + highlight engine (T1.08/T2.2)"]
fn e2e_adversarial_telemetry_produces_no_highlights() -> Result<()> {
    let w = World::boot()?;
    for s in [
        Scenario::BadSignature,
        Scenario::SkewedTimestamp,
        Scenario::ServerMismatch,
        Scenario::OversizeBatch,
        Scenario::ReplayedSeq,
        Scenario::Duplicates,
    ] {
        let p = plan(s, &w.sim_cfg);
        w.send_telemetry(&p)?; // asserts per-request expectation
        // TODO(T2.2): assert via admin API / DB that exactly the accepted events were stored and
        //   duplicates/replays added nothing; assert no HighlightDetected for rejected batches.
    }
    Ok(())
}

/// False-positive reduction: teamkills and noise never become highlights; full matches at every
/// format produce only highlights that the ground truth supports.
#[test]
#[ignore = "T2.6: needs highlight engine wired into backend (T2.2)"]
fn e2e_false_positive_reduction() -> Result<()> {
    let w = World::boot()?;
    for s in [
        Scenario::TeamKill,
        Scenario::Match1v1,
        Scenario::Match2v2,
        Scenario::Match5v5,
        Scenario::Match8v8,
    ] {
        let p = plan(s, &w.sim_cfg);
        w.send_telemetry(&p)?;
        // TODO(T2.2): fetch produced highlights; assert no highlight credits a TeamKill, every
        //   highlight's event_ids exist in the ingested events, scores within 0..=100, and every
        //   GroundTruth::{Clutch,TeamWipe,MultiKill} yields a matching highlight kind.
    }
    Ok(())
}

/// Upload resilience: kill the uploader mid-transfer, resume, dedupe by sha256, rate-limit.
#[test]
#[ignore = "T2.6: needs uploader (T1.06) wired to backend (T2.3)"]
fn e2e_upload_resume_and_dedupe() -> Result<()> {
    let _w = World::boot()?;
    // TODO(T2.3): generate a >16 MiB fixture (tools/qa/gen-fixtures.sh --seconds 40), start the
    //   upload, abort after part 2 (drop connection), resume via POST /v1/clips/{id}/upload ->
    //   `completed_parts` lists 1..=2, finish, HEAD size equals file; re-register same sha256 ->
    //   409 with the existing clip; throttle setting honoured within +-20 % (BENCHMARKS.md).
    pending("T2.3", "resumable upload scenario")
}

/// RBAC: a player token cannot reach admin endpoints; editor cannot assign; audit log written.
#[test]
#[ignore = "T2.6: needs auth + RBAC (T1.08) and admin API (T2.4)"]
fn e2e_rbac_matrix() -> Result<()> {
    let _w = World::boot()?;
    // TODO(T2.4): for each row of API.md §1 admin table x {anonymous, player, editor, admin}
    //   assert 401/403/2xx per the Role column; refresh-token reuse revokes the family.
    pending("T2.4", "RBAC matrix")
}

/// Clock handling: skewed desktop clock must still align the clip window (+-1 s) after time sync.
#[test]
#[ignore = "T2.6: needs desktop time sync (T2.3) and recorder clock (T2.1)"]
fn e2e_clock_skew_alignment() -> Result<()> {
    let _w = World::boot()?;
    // TODO(T2.3): run the simulated desktop with local clock offsets {-30 s, +2 s, +45 s};
    //   after NTP-style sync (min-RTT over >=5 pings) the saved range must contain the peak
    //   moment within pre/post-roll (ClockMapping::server_unix_to_capture).
    pending("T2.3", "time-sync alignment scenario")
}
