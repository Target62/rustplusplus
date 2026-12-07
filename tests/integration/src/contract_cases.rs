//! Registry of realistic sample values for **every public wire type** in `csl-contracts`.
//!
//! Each [`Case`] couples a Rust sample with the golden JSON fixture stored under
//! `tests/integration/fixtures/contracts/<name>.json`. The `contract_fixtures` integration test
//! asserts, for every case:
//!
//! 1. the fixture file exists (and there are no orphan fixture files),
//! 2. fixture → typed value equals the Rust sample,
//! 3. typed value → JSON text → parsed JSON equals the fixture (semantic equality).
//!
//! Any accidental rename/removal/retagging of a field or variant therefore fails CI. An
//! intentional (ADR-approved) change regenerates the files with `UPDATE_FIXTURES=1`.
//!
//! Serialization goes through real JSON *text* (not `to_value`) so that `f32` fields are
//! represented exactly as on the wire (`59.94`, not `59.939998626708984`).

use csl_contracts::api::*;
use csl_contracts::clip::*;
use csl_contracts::desktop::*;
use csl_contracts::highlight::*;
use csl_contracts::ids::*;
use csl_contracts::monitoring::*;
use csl_contracts::realtime::*;
use csl_contracts::recorder::*;
use csl_contracts::settings::*;
use csl_contracts::telemetry::*;
use csl_contracts::time::ClockMapping;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::fmt::Debug;
use uuid::Uuid;

/// Base timestamp used by samples: 2026-12-06T00:00:00Z in Unix ms.
pub const T0: i64 = 1_796_515_200_000;

type Check = Box<dyn Fn(&Value) -> Result<(), String> + Send + Sync>;

/// One golden-fixture case.
pub struct Case {
    /// Path relative to the fixtures root, without extension, e.g. `telemetry/event_player_killed`.
    pub name: String,
    /// Wire JSON produced by serializing the Rust sample.
    pub sample: Value,
    /// Verifies a fixture against the typed sample (deserialize, equality, re-serialize).
    pub check: Check,
}

fn to_wire_value<T: Serialize>(v: &T) -> Value {
    let text = serde_json::to_string(v).expect("sample serializes");
    serde_json::from_str(&text).expect("serialized text is JSON")
}

fn case<T>(name: &str, sample: T) -> Case
where
    T: Serialize + DeserializeOwned + PartialEq + Debug + Send + Sync + 'static,
{
    let value = to_wire_value(&sample);
    let check_name = name.to_string();
    Case {
        name: name.to_string(),
        sample: value,
        check: Box::new(move |fixture: &Value| {
            // Parse via text, as a real consumer would.
            let text = serde_json::to_string(fixture).map_err(|e| e.to_string())?;
            let typed: T = serde_json::from_str(&text)
                .map_err(|e| format!("{check_name}: fixture no longer deserializes: {e}"))?;
            if typed != sample {
                return Err(format!(
                    "{check_name}: fixture deserializes to a different value\n  fixture -> {typed:?}\n  sample  -> {sample:?}"
                ));
            }
            let back = to_wire_value(&typed);
            if &back != fixture {
                return Err(format!(
                    "{check_name}: re-serialization differs from fixture\n  fixture: {fixture}\n  actual:  {back}"
                ));
            }
            Ok(())
        }),
    }
}

/// Deterministic UUIDv7-shaped id (version 7, RFC variant) so fixtures are stable.
pub fn uuid(n: u128) -> Uuid {
    Uuid::from_u128(0x0192_0000_0000_7000_8000_0000_0000_0000 | n)
}

const STEAM_A: SteamId = SteamId(76_561_198_012_345_678);
const STEAM_B: SteamId = SteamId(76_561_198_087_654_321);
const STEAM_C: SteamId = SteamId(76_561_199_000_000_001);

fn clip_id() -> ClipId {
    ClipId(uuid(0xc11))
}
fn user_id() -> UserId {
    UserId(uuid(0x05e))
}
fn server_id() -> ServerId {
    ServerId(uuid(0x5e7))
}
fn match_id() -> MatchId {
    MatchId(uuid(0xa7c))
}
fn event_id(n: u128) -> EventId {
    EventId(uuid(0xe00 + n))
}
fn highlight_id() -> HighlightId {
    HighlightId(uuid(0x41c))
}

pub fn sample_roster() -> Vec<TeamRoster> {
    vec![
        TeamRoster {
            team_key: "t-alpha".into(),
            name: "Alpha Wolves".into(),
            players: vec![STEAM_A, STEAM_B],
        },
        TeamRoster {
            team_key: "t-bravo".into(),
            name: "Bravo \"Zulu\" Squad".into(),
            players: vec![STEAM_C, SteamId(76_561_198_000_000_042)],
        },
    ]
}

fn ev(n: u128, kind: TelemetryEventKind) -> TelemetryEvent {
    TelemetryEvent {
        event_id: event_id(n),
        seq: n as u64,
        occurred_at: T0 + (n as i64) * 1_000,
        match_key: Some("m-2026-12-06-01".into()),
        round: Some(2),
        kind,
    }
}

pub fn sample_clip_metadata() -> ClipMetadata {
    ClipMetadata {
        id: clip_id(),
        owner: Some(user_id()),
        created_at: T0 + 5_000,
        title: "Triple kill · 1v3 clutch".into(),
        duration_ms: 14_250,
        video: VideoInfo {
            codec: VideoCodec::H264,
            width: 1920,
            height: 1080,
            fps: 143.856,
            bitrate_kbps: 40_000,
            encoder: Some("NVIDIA NVENC H.264 (Media Foundation)".into()),
        },
        audio_tracks: vec![
            // SEC-201: the Mix carries voice ("voice in the mix" was on).
            AudioTrackInfo {
                index: 0,
                role: AudioRole::Mix,
                codec: AudioCodec::Aac,
                sample_rate: 48_000,
                channels: 2,
                bitrate_kbps: 160,
                sources: Some(vec![AudioRole::Game, AudioRole::Voice]),
            },
            AudioTrackInfo {
                index: 1,
                role: AudioRole::Game,
                codec: AudioCodec::Aac,
                sample_rate: 48_000,
                channels: 2,
                bitrate_kbps: 160,
                sources: Some(vec![AudioRole::Game]),
            },
            // Written by an older recorder: no `sources` (unknown → fail closed).
            AudioTrackInfo {
                index: 2,
                role: AudioRole::Voice,
                codec: AudioCodec::Opus,
                sample_rate: 48_000,
                channels: 1,
                bitrate_kbps: 64,
                sources: None,
            },
        ],
        size_bytes: 71_303_168,
        sha256: Some("9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08".into()),
        highlight: Some(sample_highlight()),
        match_context: Some(sample_match_context()),
        local_path: Some("C:\\Users\\player\\Videos\\CSL Capture\\clip.mp4".into()),
        upload: UploadStatus::Uploaded {
            uploaded_at: T0 + 60_000,
        },
        favorite: true,
        tags: vec!["clutch".into(), "finals".into()],
    }
}

pub fn sample_match_context() -> MatchContext {
    MatchContext {
        match_id: match_id(),
        tournament_id: Some(TournamentId(uuid(0x70))),
        tournament_name: Some("CSL Winter Cup".into()),
        format: TeamFormat::FiveVFive,
        region: Region::Eu,
        round: Some(3),
        teams: vec!["Alpha Wolves".into(), "Bravo Squad".into()],
        map: Some("Procedural Map".into()),
    }
}

pub fn sample_highlight() -> Highlight {
    Highlight {
        id: highlight_id(),
        player: STEAM_A,
        kinds: vec![
            HighlightKind::MultiKill { count: 3 },
            HighlightKind::Clutch { opponents: 3 },
            HighlightKind::LongShot { distance_m: 212.5 },
        ],
        score: 87.5,
        window: TimeWindow {
            start_ms: T0 + 12_000,
            end_ms: T0 + 30_000,
        },
        peak_ms: T0 + 24_000,
        event_ids: vec![event_id(1), event_id(2), event_id(3)],
        match_id: Some(match_id()),
        round: Some(3),
        source: HighlightSource::Telemetry { verified: true },
        title: "Triple kill · 1v3 clutch".into(),
    }
}

pub fn sample_live_match() -> LiveMatch {
    LiveMatch {
        match_id: match_id(),
        format: TeamFormat::TwoVTwo,
        region: Region::Na,
        tournament_name: Some("CSL Winter Cup".into()),
        teams: vec![
            LiveTeam {
                team_key: "t-alpha".into(),
                name: "Alpha Wolves".into(),
                score: 2,
                alive: None,
                size: 2,
            },
            LiveTeam {
                team_key: "t-bravo".into(),
                name: "Bravo Squad".into(),
                score: 1,
                alive: Some(2),
                size: 2,
            },
        ],
        round: Some(4),
        started_at: T0,
        own_team_key: Some("t-alpha".into()),
        map: Some("Procedural Map".into()),
    }
}

pub fn sample_recorder_status() -> RecorderStatus {
    RecorderStatus {
        state: RecorderState::Buffering,
        encoder: Some("AMD AMF H.264".into()),
        capture_width: 2560,
        capture_height: 1440,
        fps_actual: 239.8,
        frames_dropped: 3,
        buffered_ms: 120_000,
        buffered_bytes: 402_653_184,
        encode_latency_us: 2_400,
        target_process: Some("RustClient.exe".into()),
        audio: vec![
            AudioSourceStatus {
                role: AudioRole::Game,
                level_db: -18.5,
                peak_db: -3.25,
                drift_ppm: 12.5,
                connected: true,
            },
            AudioSourceStatus {
                role: AudioRole::Microphone,
                level_db: -120.0,
                peak_db: -120.0,
                drift_ppm: 0.0,
                connected: false,
            },
        ],
        game_audio_mode: Some(GameAudioMode::ProcessLoopback),
        encode_latency_histogram: None,
    }
}

/// P-H4 (T2.32): a plausible encode latency distribution (1440p240 on AMF).
pub fn sample_latency_histogram() -> LatencyHistogram {
    LatencyHistogram {
        p50_us: 2_100,
        p95_us: 3_800,
        p99_us: 5_200,
        max_us: 9_750,
        samples: 2_398,
    }
}

fn recorder_error(code: RecorderErrorCode, recoverable: bool) -> RecorderError {
    RecorderError {
        code,
        message: "sample error message".into(),
        recoverable,
    }
}

fn sample_video_info() -> VideoInfo {
    VideoInfo {
        codec: VideoCodec::Hevc,
        width: 2560,
        height: 1440,
        fps: 240.0,
        bitrate_kbps: 60_000,
        encoder: None,
    }
}

fn sample_audio_track() -> AudioTrackInfo {
    AudioTrackInfo {
        index: 1,
        role: AudioRole::Microphone,
        codec: AudioCodec::Aac,
        sample_rate: 48_000,
        channels: 1,
        bitrate_kbps: 96,
        sources: Some(vec![AudioRole::Microphone]),
    }
}

fn sample_recorder_config() -> RecorderConfig {
    let s = AppSettings::default();
    RecorderConfig {
        video: s.video,
        audio: s.audio,
        replay: s.replay,
    }
}

/// A non-default settings blob that exercises every variant-bearing field.
pub fn sample_app_settings_custom() -> AppSettings {
    AppSettings {
        video: VideoSettings {
            fps: 240,
            resolution: Resolution::Fit {
                width: 1920,
                height: 1080,
            },
            codec: VideoCodec::Av1,
            encoder: EncoderPreference::Nvidia,
            rate_control: RateControl::Cbr { kbps: 50_000 },
            keyframe_interval_ms: 500,
            capture_target: CaptureTarget::Monitor { index: 1 },
            capture_cursor: true,
        },
        audio: AudioSettings {
            game: AudioSourceSettings {
                enabled: true,
                volume: 0.8,
                device_id: Some("{0.0.0.00000000}.{abc}".into()),
            },
            voice: AudioSourceSettings {
                enabled: false,
                volume: 1.5,
                device_id: None,
            },
            voice_process_names: vec!["Discord.exe".into(), "TeamSpeak.exe".into()],
            microphone: AudioSourceSettings::on(),
            separate_tracks: false,
            include_voice_in_mix: true,
            sample_rate: 44_100,
            bitrate_kbps: 192,
            allow_system_loopback_fallback: true,
        },
        replay: ReplaySettings {
            enabled: false,
            buffer_seconds: 30,
            max_memory_mb: 256,
        },
        clips: ClipSettings {
            auto_clip: false,
            min_score: 55.5,
            pre_roll_ms: 10_000,
            post_roll_ms: 2_500,
            manual_clip_seconds: 45,
            output_dir: Some("D:\\Clips".into()),
        },
        upload: UploadSettings {
            auto_upload: true,
            max_upload_kbps: 8_000,
            throttle_during_match: false,
            in_match_max_upload_kbps: 500,
            upload_voice_tracks: true,
        },
        hotkeys: HotkeySettings {
            save_clip: "Ctrl+Shift+F10".into(),
            toggle_buffer: "Ctrl+Shift+F9".into(),
        },
        launch_on_startup: true,
        start_minimized: true,
    }
}

/// All golden cases. Names are stable fixture paths.
#[allow(clippy::too_many_lines)]
pub fn all_cases() -> Vec<Case> {
    let mut c: Vec<Case> = Vec::new();

    // ------------------------------------------------------------------ telemetry
    let kill = TelemetryEventKind::PlayerKilled {
        attacker: Some(STEAM_A),
        victim: STEAM_C,
        weapon: Some("rifle.ak".into()),
        distance_m: Some(42.5),
        headshot: true,
    };
    c.push(case(
        "telemetry/batch_realistic",
        TelemetryBatch {
            protocol: 1,
            server_id: server_id(),
            plugin_version: "csl-telemetry/1.0.0 (Carbon)".into(),
            events: vec![
                ev(
                    1,
                    TelemetryEventKind::MatchStarted {
                        format: TeamFormat::TwoVTwo,
                        region: Region::Eu,
                        teams: sample_roster(),
                        external_ref: Some("8v8gg-match-991".into()),
                        tournament_name: Some("CSL Winter Cup".into()),
                        map: Some("Procedural Map".into()),
                    },
                ),
                ev(2, TelemetryEventKind::RoundStarted { round: 1 }),
                ev(3, kill.clone()),
                ev(
                    4,
                    TelemetryEventKind::TeamEliminated {
                        team_key: "t-bravo".into(),
                    },
                ),
            ],
        },
    ));
    c.push(case(
        "telemetry/event_envelope_no_match",
        TelemetryEvent {
            event_id: event_id(9),
            seq: 4_294_967_297, // > u32::MAX: seq is u64 on the wire
            occurred_at: T0,
            match_key: None,
            round: None,
            kind: TelemetryEventKind::PlayerConnected {
                player: STEAM_B,
                display_name: None,
            },
        },
    ));
    c.push(case(
        "telemetry/event_match_started",
        ev(
            1,
            TelemetryEventKind::MatchStarted {
                format: TeamFormat::EightVEight,
                region: Region::Na,
                teams: sample_roster(),
                external_ref: None,
                tournament_name: None,
                map: None,
            },
        ),
    ));
    c.push(case(
        "telemetry/event_match_started_full",
        ev(
            1,
            TelemetryEventKind::MatchStarted {
                format: TeamFormat::FiveVFive,
                region: Region::Other,
                teams: sample_roster(),
                external_ref: Some("csl-1234".into()),
                tournament_name: Some("CSL \"Spring\" Open".into()),
                map: Some("HapisIsland".into()),
            },
        ),
    ));
    c.push(case(
        "telemetry/event_match_ended",
        ev(
            2,
            TelemetryEventKind::MatchEnded {
                winner_team_key: Some("t-alpha".into()),
                reason: Some("score_limit".into()),
            },
        ),
    ));
    c.push(case(
        "telemetry/event_match_ended_draw",
        ev(
            2,
            TelemetryEventKind::MatchEnded {
                winner_team_key: None,
                reason: None,
            },
        ),
    ));
    c.push(case(
        "telemetry/event_round_started",
        ev(3, TelemetryEventKind::RoundStarted { round: 4 }),
    ));
    c.push(case(
        "telemetry/event_round_ended",
        ev(
            4,
            TelemetryEventKind::RoundEnded {
                round: 4,
                winner_team_key: Some("t-bravo".into()),
            },
        ),
    ));
    c.push(case(
        "telemetry/event_round_ended_no_winner",
        ev(
            4,
            TelemetryEventKind::RoundEnded {
                round: 4,
                winner_team_key: None,
            },
        ),
    ));
    c.push(case(
        "telemetry/event_player_downed",
        ev(
            5,
            TelemetryEventKind::PlayerDowned {
                attacker: Some(STEAM_A),
                victim: STEAM_B,
                weapon: Some("smg.mp5".into()),
                distance_m: Some(12.25),
                headshot: false,
            },
        ),
    ));
    c.push(case("telemetry/event_player_killed", ev(6, kill)));
    c.push(case(
        "telemetry/event_player_killed_environment",
        ev(
            6,
            TelemetryEventKind::PlayerKilled {
                attacker: None,
                victim: STEAM_B,
                weapon: None,
                distance_m: None,
                headshot: false,
            },
        ),
    ));
    c.push(case(
        "telemetry/event_player_revived",
        ev(
            7,
            TelemetryEventKind::PlayerRevived {
                player: STEAM_B,
                reviver: Some(STEAM_A),
            },
        ),
    ));
    c.push(case(
        "telemetry/event_player_revived_self",
        ev(
            7,
            TelemetryEventKind::PlayerRevived {
                player: STEAM_B,
                reviver: None,
            },
        ),
    ));
    c.push(case(
        "telemetry/event_team_eliminated",
        ev(
            8,
            TelemetryEventKind::TeamEliminated {
                team_key: "t-bravo".into(),
            },
        ),
    ));
    c.push(case(
        "telemetry/event_player_connected",
        ev(
            9,
            TelemetryEventKind::PlayerConnected {
                player: STEAM_C,
                display_name: Some("Zoë «Ace» 日本".into()),
            },
        ),
    ));
    c.push(case(
        "telemetry/event_player_disconnected",
        ev(
            10,
            TelemetryEventKind::PlayerDisconnected { player: STEAM_C },
        ),
    ));
    // Catch-all for kinds from a newer plugin (ADR-0011, C-4); never emitted by plugins.
    c.push(case(
        "telemetry/event_unknown",
        ev(11, TelemetryEventKind::Unknown),
    ));
    for (name, f) in [
        ("1v1", TeamFormat::OneVOne),
        ("2v2", TeamFormat::TwoVTwo),
        ("5v5", TeamFormat::FiveVFive),
        ("8v8", TeamFormat::EightVEight),
        ("other", TeamFormat::Other),
    ] {
        c.push(case(&format!("telemetry/team_format_{name}"), f));
    }
    for (name, r) in [
        ("na", Region::Na),
        ("eu", Region::Eu),
        ("other", Region::Other),
    ] {
        c.push(case(&format!("telemetry/region_{name}"), r));
    }
    c.push(case("telemetry/team_roster", sample_roster().remove(0)));

    // ------------------------------------------------------------------ highlight
    let kinds: [(&str, HighlightKind); 11] = [
        ("unknown", HighlightKind::Unknown),
        ("kill", HighlightKind::Kill),
        ("multi_kill", HighlightKind::MultiKill { count: 4 }),
        ("kill_streak", HighlightKind::KillStreak { count: 7 }),
        ("clutch", HighlightKind::Clutch { opponents: 3 }),
        ("team_wipe", HighlightKind::TeamWipe { team_size: 5 }),
        ("round_win", HighlightKind::RoundWin),
        ("match_win", HighlightKind::MatchWin),
        ("headshot", HighlightKind::Headshot),
        ("long_shot", HighlightKind::LongShot { distance_m: 305.75 }),
        ("manual", HighlightKind::Manual),
    ];
    for (n, k) in kinds {
        c.push(case(&format!("highlight/kind_{n}"), k));
    }
    c.push(case(
        "highlight/source_telemetry_verified",
        HighlightSource::Telemetry { verified: true },
    ));
    c.push(case(
        "highlight/source_telemetry_unverified",
        HighlightSource::Telemetry { verified: false },
    ));
    c.push(case("highlight/source_manual", HighlightSource::Manual));
    c.push(case("highlight/highlight_full", sample_highlight()));
    c.push(case(
        "highlight/highlight_manual_minimal",
        Highlight {
            id: highlight_id(),
            player: STEAM_B,
            kinds: vec![HighlightKind::Manual],
            score: 0.0,
            window: TimeWindow {
                start_ms: T0,
                end_ms: T0 + 30_000,
            },
            peak_ms: T0 + 30_000,
            event_ids: vec![],
            match_id: None,
            round: None,
            source: HighlightSource::Manual,
            title: "Manual clip".into(),
        },
    ));
    c.push(case(
        "highlight/time_window",
        TimeWindow {
            start_ms: T0,
            end_ms: T0 + 12_000,
        },
    ));

    // ------------------------------------------------------------------ recorder
    let commands: Vec<(&str, RecorderCommand)> = vec![
        ("ping", RecorderCommand::Ping),
        (
            "configure",
            RecorderCommand::Configure {
                config: sample_recorder_config(),
            },
        ),
        ("start_buffer", RecorderCommand::StartBuffer),
        ("stop_buffer", RecorderCommand::StopBuffer),
        (
            "save_clip",
            RecorderCommand::SaveClip {
                request: SaveClipRequest {
                    clip_id: clip_id(),
                    start_us: 1_234_567_890,
                    end_us: 1_250_000_000,
                    output_path: "C:\\Clips\\2026\\clip.mp4".into(),
                },
            },
        ),
        ("get_status", RecorderCommand::GetStatus),
        ("get_clock", RecorderCommand::GetClock),
        ("shutdown", RecorderCommand::Shutdown),
    ];
    for (n, cmd) in commands {
        c.push(case(&format!("recorder/command_{n}"), cmd));
    }
    c.push(case(
        "recorder/request_save_clip",
        RecorderRequest {
            request_id: 42,
            command: RecorderCommand::SaveClip {
                request: SaveClipRequest {
                    clip_id: clip_id(),
                    start_us: -5_000,
                    end_us: 10_000_000,
                    output_path: "/tmp/clip.mp4".into(),
                },
            },
        },
    ));
    c.push(case(
        "recorder/request_ping",
        RecorderRequest {
            request_id: u64::from(u32::MAX) + 1,
            command: RecorderCommand::Ping,
        },
    ));
    let events: Vec<(&str, RecorderEvent)> = vec![
        ("ack", RecorderEvent::Ack { request_id: 1 }),
        (
            "nack",
            RecorderEvent::Nack {
                request_id: 2,
                error: recorder_error(RecorderErrorCode::NotBuffering, false),
            },
        ),
        ("pong", RecorderEvent::Pong { request_id: 3 }),
        (
            "hello",
            RecorderEvent::Hello {
                protocol: IPC_PROTOCOL_VERSION,
                build: "csl-recorder/0.1.0".into(),
                pid: 4242,
            },
        ),
        (
            "status_solicited",
            RecorderEvent::Status {
                request_id: Some(4),
                status: sample_recorder_status(),
            },
        ),
        (
            "status_unsolicited",
            RecorderEvent::Status {
                request_id: None,
                status: sample_recorder_status(),
            },
        ),
        (
            "clock",
            RecorderEvent::Clock {
                request_id: 5,
                unix_ms: T0,
                capture_us: 987_654_321_000,
            },
        ),
        (
            "clip_saved",
            RecorderEvent::ClipSaved {
                clip_id: clip_id(),
                path: "C:\\Clips\\clip.mp4".into(),
                start_us: 1_000_000,
                end_us: 15_250_000,
                duration_ms: 14_250,
                size_bytes: 71_303_168,
                video: sample_video_info(),
                audio_tracks: vec![sample_audio_track()],
            },
        ),
        (
            "clip_failed",
            RecorderEvent::ClipFailed {
                clip_id: clip_id(),
                error: recorder_error(RecorderErrorCode::RangeNotBuffered, false),
            },
        ),
        (
            "error",
            RecorderEvent::Error {
                error: recorder_error(RecorderErrorCode::DeviceRemoved, true),
            },
        ),
    ];
    for (n, e) in events {
        c.push(case(&format!("recorder/event_{n}"), e));
    }
    let codes: [(&str, RecorderErrorCode); 9] = [
        ("invalid_request", RecorderErrorCode::InvalidRequest),
        ("not_buffering", RecorderErrorCode::NotBuffering),
        ("range_not_buffered", RecorderErrorCode::RangeNotBuffered),
        ("encoder_unavailable", RecorderErrorCode::EncoderUnavailable),
        ("capture_unavailable", RecorderErrorCode::CaptureUnavailable),
        ("audio_device_lost", RecorderErrorCode::AudioDeviceLost),
        ("io", RecorderErrorCode::Io),
        ("device_removed", RecorderErrorCode::DeviceRemoved),
        ("internal", RecorderErrorCode::Internal),
    ];
    for (n, code) in codes {
        c.push(case(&format!("recorder/error_code_{n}"), code));
    }
    for (n, s) in [
        ("idle", RecorderState::Idle),
        ("waiting_for_target", RecorderState::WaitingForTarget),
        ("buffering", RecorderState::Buffering),
        ("error", RecorderState::Error),
    ] {
        c.push(case(&format!("recorder/state_{n}"), s));
    }
    c.push(case("recorder/status_full", sample_recorder_status()));
    c.push(case(
        "recorder/status_idle_defaults",
        RecorderStatus::default(),
    ));
    // SEC-301: how game audio is captured, and a status while the opt-in fallback is active.
    for (n, m) in [
        ("process_loopback", GameAudioMode::ProcessLoopback),
        ("system_loopback", GameAudioMode::SystemLoopback),
        ("unavailable", GameAudioMode::Unavailable),
        ("unknown", GameAudioMode::Unknown),
    ] {
        c.push(case(&format!("recorder/game_audio_mode_{n}"), m));
    }
    c.push(case(
        "recorder/status_game_audio_system_loopback",
        RecorderStatus {
            game_audio_mode: Some(GameAudioMode::SystemLoopback),
            ..sample_recorder_status()
        },
    ));
    // P-H4 (T2.32): per-frame encode latency percentiles over the rolling window.
    c.push(case(
        "recorder/latency_histogram",
        sample_latency_histogram(),
    ));
    c.push(case(
        "recorder/status_encode_latency_histogram",
        RecorderStatus {
            encode_latency_histogram: Some(sample_latency_histogram()),
            ..sample_recorder_status()
        },
    ));
    c.push(case(
        "recorder/audio_source_status",
        sample_recorder_status().audio.remove(0),
    ));
    c.push(case("recorder/config", sample_recorder_config()));
    c.push(case(
        "recorder/save_clip_request",
        SaveClipRequest {
            clip_id: clip_id(),
            start_us: 0,
            end_us: 1,
            output_path: "x.mp4".into(),
        },
    ));

    // ------------------------------------------------------------------ realtime
    c.push(case(
        "realtime/client_ping",
        ClientMessage::Ping {
            client_time_ms: T0 + 123,
        },
    ));
    c.push(case(
        "realtime/client_highlight_ack_saved",
        ClientMessage::HighlightAck {
            highlight_id: highlight_id(),
            saved: true,
        },
    ));
    c.push(case(
        "realtime/client_highlight_ack_skipped",
        ClientMessage::HighlightAck {
            highlight_id: highlight_id(),
            saved: false,
        },
    ));
    c.push(case(
        "realtime/server_hello",
        ServerMessage::Hello {
            protocol: 1,
            server_time_ms: T0,
        },
    ));
    c.push(case(
        "realtime/server_pong",
        ServerMessage::Pong {
            client_time_ms: T0 + 123,
            server_time_ms: T0 + 150,
        },
    ));
    c.push(case(
        "realtime/server_match_update",
        ServerMessage::MatchUpdate {
            live: sample_live_match(),
        },
    ));
    c.push(case(
        "realtime/server_match_ended",
        ServerMessage::MatchEnded {
            match_id: match_id(),
            winner_team_key: Some("t-alpha".into()),
        },
    ));
    c.push(case(
        "realtime/server_match_ended_no_winner",
        ServerMessage::MatchEnded {
            match_id: match_id(),
            winner_team_key: None,
        },
    ));
    c.push(case(
        "realtime/server_round_ended",
        ServerMessage::RoundEnded {
            match_id: match_id(),
            round: 4,
            winner_team_key: Some("t-bravo".into()),
        },
    ));
    c.push(case(
        "realtime/server_highlight_detected",
        ServerMessage::HighlightDetected {
            highlight: sample_highlight(),
        },
    ));
    c.push(case(
        "realtime/server_feed_event",
        ServerMessage::FeedEvent {
            event_id: event_id(77),
            text: "Alpha_Ace killed Bravo_Zed with rifle.ak (42 m, headshot)".into(),
            occurred_at: T0 + 9_000,
        },
    ));
    c.push(case(
        "realtime/server_error",
        ServerMessage::Error {
            code: "validation_failed".into(),
            message: "invalid message".into(),
        },
    ));
    for (n, r) in [
        ("session_revoked", GoodbyeReason::SessionRevoked),
        ("token_expired", GoodbyeReason::TokenExpired),
        ("idle_timeout", GoodbyeReason::IdleTimeout),
        ("protocol_violation", GoodbyeReason::ProtocolViolation),
        ("server_shutdown", GoodbyeReason::ServerShutdown),
        ("other", GoodbyeReason::Other),
    ] {
        c.push(case(
            &format!("realtime/server_goodbye_{n}"),
            ServerMessage::Goodbye { reason: r },
        ));
    }
    c.push(case(
        "realtime/server_clip_quarantined",
        ServerMessage::ClipQuarantined {
            clip_id: clip_id(),
            reason: "sha256_mismatch".into(),
        },
    ));
    c.push(case("realtime/server_unknown", ServerMessage::Unknown));
    c.push(case("realtime/client_unknown", ClientMessage::Unknown));
    c.push(case("realtime/live_match", sample_live_match()));
    c.push(case(
        "realtime/live_match_minimal",
        LiveMatch {
            match_id: match_id(),
            format: TeamFormat::Other,
            region: Region::Other,
            tournament_name: None,
            teams: vec![],
            round: None,
            started_at: T0,
            own_team_key: None,
            map: None,
        },
    ));

    // ------------------------------------------------------------------ clip
    for (n, v) in [
        ("h264", VideoCodec::H264),
        ("hevc", VideoCodec::Hevc),
        ("av1", VideoCodec::Av1),
    ] {
        c.push(case(&format!("clip/video_codec_{n}"), v));
    }
    for (n, v) in [("aac", AudioCodec::Aac), ("opus", AudioCodec::Opus)] {
        c.push(case(&format!("clip/audio_codec_{n}"), v));
    }
    for (n, v) in [
        ("mix", AudioRole::Mix),
        ("game", AudioRole::Game),
        ("voice", AudioRole::Voice),
        ("microphone", AudioRole::Microphone),
    ] {
        c.push(case(&format!("clip/audio_role_{n}"), v));
    }
    c.push(case("clip/video_info", sample_video_info()));
    c.push(case("clip/audio_track_info", sample_audio_track()));
    // SEC-201 / ADR-0013 amendment: what the Mix carries, and the legacy (unknown) form.
    c.push(case(
        "clip/audio_track_info_mix_with_voice",
        AudioTrackInfo {
            index: 0,
            role: AudioRole::Mix,
            codec: AudioCodec::Aac,
            sample_rate: 48_000,
            channels: 2,
            bitrate_kbps: 160,
            sources: Some(vec![
                AudioRole::Game,
                AudioRole::Voice,
                AudioRole::Microphone,
            ]),
        },
    ));
    // SEC-301: a Game track recorded with the opt-in system-loopback fallback.
    c.push(case(
        "clip/audio_track_info_game_system_loopback",
        AudioTrackInfo {
            index: 1,
            role: AudioRole::Game,
            codec: AudioCodec::Aac,
            sample_rate: 48_000,
            channels: 2,
            bitrate_kbps: 160,
            sources: Some(vec![AudioRole::Game, AudioRole::Voice]),
        },
    ));
    c.push(case(
        "clip/audio_track_info_mix_legacy",
        AudioTrackInfo {
            index: 0,
            role: AudioRole::Mix,
            codec: AudioCodec::Aac,
            sample_rate: 48_000,
            channels: 2,
            bitrate_kbps: 160,
            sources: None,
        },
    ));
    c.push(case("clip/match_context", sample_match_context()));
    c.push(case(
        "clip/match_context_minimal",
        MatchContext {
            match_id: match_id(),
            tournament_id: None,
            tournament_name: None,
            format: TeamFormat::OneVOne,
            region: Region::Na,
            round: None,
            teams: vec![],
            map: None,
        },
    ));
    let uploads: Vec<(&str, UploadStatus)> = vec![
        ("not_uploaded", UploadStatus::NotUploaded),
        ("queued", UploadStatus::Queued),
        (
            "uploading",
            UploadStatus::Uploading {
                bytes_sent: 33_554_432,
                bytes_total: 71_303_168,
            },
        ),
        ("paused", UploadStatus::Paused),
        (
            "uploaded",
            UploadStatus::Uploaded {
                uploaded_at: T0 + 60_000,
            },
        ),
        (
            "failed_retryable",
            UploadStatus::Failed {
                error: "connection reset by peer".into(),
                retryable: true,
            },
        ),
        (
            "failed_permanent",
            UploadStatus::Failed {
                error: "quota exceeded".into(),
                retryable: false,
            },
        ),
    ];
    for (n, u) in uploads {
        c.push(case(&format!("clip/upload_status_{n}"), u));
    }
    c.push(case("clip/clip_metadata_full", sample_clip_metadata()));
    c.push(case(
        "clip/clip_metadata_minimal_manual",
        ClipMetadata {
            id: clip_id(),
            owner: None,
            created_at: T0,
            title: "Manual clip".into(),
            duration_ms: 30_000,
            video: VideoInfo {
                codec: VideoCodec::H264,
                width: 1280,
                height: 720,
                fps: 60.0,
                bitrate_kbps: 20_000,
                encoder: None,
            },
            audio_tracks: vec![],
            size_bytes: 1_000,
            sha256: None,
            highlight: None,
            match_context: None,
            local_path: None,
            upload: UploadStatus::NotUploaded,
            favorite: false,
            tags: vec![],
        },
    ));
    // Body of POST /v1/clips: a dedicated DTO without owner/local_path/upload (ADR-0011, C-5).
    let meta = sample_clip_metadata();
    let sha = meta.sha256.clone().expect("sample has a sha256");
    c.push(case(
        "api/register_clip_request",
        RegisterClipRequest::from_clip(&meta, sha.clone()),
    ));
    // ADR-0014: a hotkey clip carries a client-authored manual highlight instead of a reference.
    let mut manual = meta.clone();
    manual.highlight = Some(Highlight {
        id: highlight_id(),
        player: STEAM_A,
        kinds: vec![HighlightKind::Manual],
        score: 0.0,
        window: TimeWindow {
            start_ms: T0,
            end_ms: T0 + 30_000,
        },
        peak_ms: T0 + 30_000,
        event_ids: vec![],
        match_id: None,
        round: None,
        source: HighlightSource::Manual,
        title: "Manual clip".into(),
    });
    c.push(case(
        "api/register_clip_request_manual",
        RegisterClipRequest::from_clip(&manual, sha),
    ));
    // Admin queue row (F-27: `sha256_verification`, `quarantined_at`).
    let mut uploaded = meta.clone();
    uploaded.local_path = None;
    uploaded.upload = UploadStatus::Uploaded {
        uploaded_at: T0 + 120_000,
    };
    c.push(case(
        "api/admin_clip_item_verified",
        AdminClipItem {
            clip: uploaded.clone(),
            owner_steam_id: STEAM_A,
            owner_display_name: "Alpha_Ace".into(),
            verified: true,
            review_status: ReviewStatus::Pending,
            review_note: None,
            assigned_editor: None,
            tournament_name: Some("CSL Winter Cup".into()),
            thumbnail_url: None,
            assigned_editor_name: None,
            sha256_verification: Sha256Verification::Verified,
            quarantined_at: None,
            contains_private_audio: false,
            file_audio_check: None,
        },
    ));
    let mut quarantined = uploaded;
    quarantined.upload = UploadStatus::NotUploaded;
    c.push(case(
        "api/admin_clip_item_quarantined",
        AdminClipItem {
            clip: quarantined,
            owner_steam_id: STEAM_A,
            owner_display_name: "Alpha_Ace".into(),
            verified: false,
            review_status: ReviewStatus::Pending,
            review_note: None,
            assigned_editor: None,
            tournament_name: None,
            thumbnail_url: None,
            assigned_editor_name: None,
            sha256_verification: Sha256Verification::Mismatch,
            quarantined_at: Some(T0 + 600_000),
            contains_private_audio: false,
            file_audio_check: None,
        },
    ));
    // SEC-305 (T2.32): the server's own file check (staff-only). Declared game-only, but the
    // file's Mix carries voice: found, understated, effective flag private.
    let mut understated = meta.clone();
    understated.local_path = None;
    understated.upload = UploadStatus::Uploaded {
        uploaded_at: T0 + 120_000,
    };
    let understated_check =
        FileAudioCheck::from_audio_track_names(false, ["Mix (Game + Voice)", "Game"]);
    c.push(case(
        "api/admin_clip_item_file_audio_understated",
        AdminClipItem {
            clip: understated,
            owner_steam_id: STEAM_A,
            owner_display_name: "Alpha_Ace".into(),
            verified: true,
            review_status: ReviewStatus::Pending,
            review_note: None,
            assigned_editor: None,
            tournament_name: Some("CSL Winter Cup".into()),
            thumbnail_url: None,
            assigned_editor_name: None,
            sha256_verification: Sha256Verification::Verified,
            quarantined_at: None,
            contains_private_audio: FileAudioCheck::effective_contains_private_audio(
                false,
                Some(&understated_check),
            ),
            file_audio_check: Some(understated_check.clone()),
        },
    ));
    c.push(case(
        "api/file_audio_check_checked_understated",
        understated_check,
    ));
    c.push(case(
        "api/file_audio_check_checked_clean",
        FileAudioCheck::from_audio_track_names(false, ["Mix (Game)", "Game"]),
    ));
    c.push(case(
        "api/file_audio_check_checked_unrecognised",
        FileAudioCheck::from_audio_track_names(true, ["SoundHandler"]),
    ));
    c.push(case(
        "api/file_audio_check_beyond_scan_limit",
        FileAudioCheck::unreadable(FileAudioCheckOutcome::BeyondScanLimit),
    ));
    for (n, v) in [
        ("checked", FileAudioCheckOutcome::Checked),
        ("beyond_scan_limit", FileAudioCheckOutcome::BeyondScanLimit),
        ("no_moov", FileAudioCheckOutcome::NoMoov),
        ("truncated", FileAudioCheckOutcome::Truncated),
        ("malformed", FileAudioCheckOutcome::Malformed),
        ("unknown", FileAudioCheckOutcome::Unknown),
    ] {
        c.push(case(&format!("api/file_audio_check_outcome_{n}"), v));
    }
    for (n, v) in [
        ("pending", Sha256Verification::Pending),
        ("verified", Sha256Verification::Verified),
        ("mismatch", Sha256Verification::Mismatch),
        ("error", Sha256Verification::Error),
        ("unknown", Sha256Verification::Unknown),
    ] {
        c.push(case(&format!("api/sha256_verification_{n}"), v));
    }
    c.push(case(
        "api/clip_conflict",
        ClipConflict {
            code: "duplicate_clip".into(),
            message: "a clip with the same content is already registered".into(),
            existing_clip_id: clip_id(),
            existing: None,
        },
    ));

    // ------------------------------------------------------------------ settings
    c.push(case(
        "settings/app_settings_default",
        AppSettings::default(),
    ));
    c.push(case(
        "settings/app_settings_custom",
        sample_app_settings_custom(),
    ));
    c.push(case(
        "settings/video_settings_default",
        VideoSettings::default(),
    ));
    c.push(case(
        "settings/audio_settings_default",
        AudioSettings::default(),
    ));
    c.push(case(
        "settings/audio_settings_system_loopback_fallback",
        AudioSettings {
            allow_system_loopback_fallback: true,
            ..AudioSettings::default()
        },
    ));
    c.push(case(
        "settings/replay_settings_default",
        ReplaySettings::default(),
    ));
    c.push(case(
        "settings/clip_settings_default",
        ClipSettings::default(),
    ));
    c.push(case(
        "settings/upload_settings_default",
        UploadSettings::default(),
    ));
    c.push(case(
        "settings/hotkey_settings_default",
        HotkeySettings::default(),
    ));
    c.push(case(
        "settings/audio_source_settings",
        AudioSourceSettings {
            enabled: true,
            volume: 0.25,
            device_id: Some("{0.0.1.00000000}.{guid}".into()),
        },
    ));
    for (n, v) in [
        ("auto", EncoderPreference::Auto),
        ("nvidia", EncoderPreference::Nvidia),
        ("amd", EncoderPreference::Amd),
        ("intel", EncoderPreference::Intel),
        ("software", EncoderPreference::Software),
    ] {
        c.push(case(&format!("settings/encoder_preference_{n}"), v));
    }
    c.push(case("settings/resolution_native", Resolution::Native));
    c.push(case(
        "settings/resolution_fit",
        Resolution::Fit {
            width: 2560,
            height: 1440,
        },
    ));
    c.push(case(
        "settings/rate_control_cbr",
        RateControl::Cbr { kbps: 40_000 },
    ));
    c.push(case(
        "settings/rate_control_vbr",
        RateControl::Vbr {
            target_kbps: 30_000,
            max_kbps: 45_000,
        },
    ));
    c.push(case(
        "settings/rate_control_cqp",
        RateControl::Cqp { qp: 21 },
    ));
    c.push(case(
        "settings/capture_target_game_window",
        CaptureTarget::default(),
    ));
    c.push(case(
        "settings/capture_target_monitor",
        CaptureTarget::Monitor { index: 0 },
    ));

    // ------------------------------------------------------------------ api
    c.push(case(
        "api/api_error",
        ApiError {
            code: "validation_failed".into(),
            message: "sha256 must be 64 hex chars".into(),
        },
    ));
    c.push(case(
        "api/device_auth_start",
        DeviceAuthStart {
            device_code: "dc_5f3a9c1e7b2d4a60".into(),
            user_code: "WXYZ-1234".into(),
            verification_url: "https://api.example.test/auth/steam/start?user_code=WXYZ-1234"
                .into(),
            expires_in_s: 600,
            poll_interval_s: 5,
        },
    ));
    c.push(case(
        "api/device_token_request",
        DeviceTokenRequest {
            device_code: "dc_5f3a9c1e7b2d4a60".into(),
        },
    ));
    c.push(case(
        "api/device_token_response_pending",
        DeviceTokenResponse::Pending,
    ));
    c.push(case(
        "api/device_token_response_slow_down",
        DeviceTokenResponse::SlowDown { interval_s: 10 },
    ));
    c.push(case(
        "api/device_token_response_expired",
        DeviceTokenResponse::Expired,
    ));
    for code in [
        ApiErrorCode::ValidationFailed,
        ApiErrorCode::Unauthorized,
        ApiErrorCode::Forbidden,
        ApiErrorCode::ReauthRequired,
        ApiErrorCode::NotFound,
        ApiErrorCode::Conflict,
        ApiErrorCode::DuplicateClip,
        ApiErrorCode::TooLarge,
        ApiErrorCode::RateLimited,
        ApiErrorCode::SlowDown,
        ApiErrorCode::StorageError,
        ApiErrorCode::Internal,
        ApiErrorCode::Unknown,
    ] {
        c.push(case(&format!("api/error_code_{}", code.as_str()), code));
    }
    c.push(case(
        "api/telemetry_ack",
        TelemetryAck {
            accepted: 480,
            duplicates: 18,
            ignored: 2,
        },
    ));
    c.push(case(
        "api/health",
        Health {
            status: "ok".into(),
        },
    ));
    c.push(case(
        "api/page_query",
        PageQuery {
            cursor: Some("OTUuMHwwMTky".into()),
            limit: Some(100),
        },
    ));
    c.push(case("api/page_query_empty", PageQuery::default()));
    c.push(case(
        "api/device_token_response_denied",
        DeviceTokenResponse::Denied,
    ));
    c.push(case(
        "api/device_token_response_complete",
        DeviceTokenResponse::Complete {
            tokens: sample_tokens(),
        },
    ));
    c.push(case("api/token_pair", sample_tokens()));
    c.push(case(
        "api/refresh_request",
        RefreshRequest {
            refresh_token: "rt_0123456789abcdef".into(),
        },
    ));
    for (n, r) in [
        ("player", Role::Player),
        ("editor", Role::Editor),
        ("admin", Role::Admin),
    ] {
        c.push(case(&format!("api/role_{n}"), r));
    }
    c.push(case(
        "api/me_full",
        Me {
            user_id: user_id(),
            steam_id: STEAM_A,
            display_name: "Alpha_Ace".into(),
            avatar_url: Some("https://avatars.example.test/a.jpg".into()),
            roles: vec![Role::Player, Role::Editor],
            csl_account: Some(CslAccountLink {
                csl_player_id: "csl-player-77".into(),
                display_name: "Alpha Ace".into(),
                team_name: Some("Alpha Wolves".into()),
                linked_at: T0 - 86_400_000,
            }),
        },
    ));
    c.push(case(
        "api/me_minimal",
        Me {
            user_id: user_id(),
            steam_id: STEAM_B,
            display_name: "bravo".into(),
            avatar_url: None,
            roles: vec![],
            csl_account: None,
        },
    ));
    c.push(case(
        "api/csl_account_link",
        CslAccountLink {
            csl_player_id: "csl-player-77".into(),
            display_name: "Alpha Ace".into(),
            team_name: None,
            linked_at: T0,
        },
    ));
    c.push(case(
        "api/create_upload_request",
        CreateUploadRequest {
            size_bytes: 71_303_168,
            sha256: "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08".into(),
            content_type: "video/mp4".into(),
        },
    ));
    c.push(case(
        "api/create_upload_response_fresh",
        CreateUploadResponse {
            upload_id: UploadId(uuid(0x0ad)),
            clip_id: clip_id(),
            part_size: 8_388_608,
            part_count: 9,
            completed_parts: vec![],
        },
    ));
    c.push(case(
        "api/create_upload_response_resume",
        CreateUploadResponse {
            upload_id: UploadId(uuid(0x0ad)),
            clip_id: clip_id(),
            part_size: 8_388_608,
            part_count: 9,
            completed_parts: vec![
                CompletedPart {
                    part_number: 1,
                    etag: "\"d41d8cd98f00b204e9800998ecf8427e\"".into(),
                },
                CompletedPart {
                    part_number: 2,
                    etag: "\"0cc175b9c0f1b6a831c399e269772661\"".into(),
                },
            ],
        },
    ));
    c.push(case(
        "api/presign_parts_request",
        PresignPartsRequest {
            part_numbers: vec![3, 4, 5],
        },
    ));
    c.push(case(
        "api/presigned_part",
        PresignedPart {
            part_number: 3,
            url: "https://r2.example.test/bucket/clips/c11?partNumber=3&uploadId=u&X-Amz-Signature=abc".into(),
            expires_at: T0 + 900_000,
        },
    ));
    c.push(case(
        "api/presign_parts_response",
        PresignPartsResponse {
            parts: vec![
                PresignedPart {
                    part_number: 3,
                    url: "https://r2.example.test/p3".into(),
                    expires_at: T0 + 900_000,
                },
                PresignedPart {
                    part_number: 4,
                    url: "https://r2.example.test/p4".into(),
                    expires_at: T0 + 900_000,
                },
            ],
        },
    ));
    c.push(case(
        "api/completed_part",
        CompletedPart {
            part_number: 1,
            etag: "\"d41d8cd98f00b204e9800998ecf8427e\"".into(),
        },
    ));
    c.push(case(
        "api/complete_upload_request",
        CompleteUploadRequest {
            parts: vec![
                CompletedPart {
                    part_number: 1,
                    etag: "\"aaa\"".into(),
                },
                CompletedPart {
                    part_number: 2,
                    etag: "\"bbb\"".into(),
                },
            ],
        },
    ));
    c.push(case(
        "api/server_time",
        ServerTime {
            server_time_ms: T0 + 1,
        },
    ));
    c.push(case(
        "api/page_clips_with_cursor",
        Page {
            items: vec![sample_clip_metadata()],
            next_cursor: Some("eyJ0IjoxNzk2NTE1MjAwMDAwfQ".into()),
        },
    ));
    c.push(case(
        "api/page_empty_last",
        Page::<ClipMetadata> {
            items: vec![],
            next_cursor: None,
        },
    ));

    // ADR-0016 (F-64, planned): read-only monitoring credentials and the monitor views.
    c.push(case(
        "api/monitoring_credential_create_request",
        MonitoringCredentialCreateRequest {
            name: "alerts poller (cron on ops-1)".into(),
            expires_in_days: Some(30),
        },
    ));
    c.push(case(
        "api/monitoring_credential_create_request_default_lifetime",
        MonitoringCredentialCreateRequest {
            name: "uptime".into(),
            expires_in_days: None,
        },
    ));
    c.push(case(
        "api/monitoring_credential_created",
        MonitoringCredentialCreated {
            credential: sample_monitoring_credential(),
            token: sample_monitoring_token(),
        },
    ));
    c.push(case(
        "api/monitoring_credential_summary_active",
        MonitoringCredentialSummary {
            last_used_at: Some(T0 + 3_600_000),
            last_used_ip: Some("203.0.113.7".into()),
            ..sample_monitoring_credential()
        },
    ));
    c.push(case(
        "api/monitoring_credential_summary_revoked",
        MonitoringCredentialSummary {
            status: MonitoringCredentialStatus::Revoked,
            created_by: None,
            created_by_name: None,
            last_used_at: Some(T0 + 3_600_000),
            last_used_ip: Some("2001:db8::7".into()),
            revoked_at: Some(T0 + 7_200_000),
            ..sample_monitoring_credential()
        },
    ));
    for (n, s) in [
        ("active", MonitoringCredentialStatus::Active),
        ("expired", MonitoringCredentialStatus::Expired),
        ("revoked", MonitoringCredentialStatus::Revoked),
        ("unknown", MonitoringCredentialStatus::Unknown),
    ] {
        c.push(case(&format!("api/monitoring_credential_status_{n}"), s));
    }
    c.push(case(
        "api/monitoring_storage_health",
        MonitoringStorageHealth {
            total_clips: 1_204,
            uploaded_clips: 1_150,
            total_bytes: 412_316_860_416,
            verified_clips: 1_098,
            uploads_in_progress: 3,
            uploads_aborted: 17,
            sha256_pending: 2,
            sha256_oldest_pending_at: Some(T0 - 90_000),
            maintenance_job_panics: 0,
            cluster: None,
        },
    ));
    c.push(case(
        "api/monitoring_storage_health_idle",
        MonitoringStorageHealth {
            total_clips: 0,
            uploaded_clips: 0,
            total_bytes: 0,
            verified_clips: 0,
            uploads_in_progress: 0,
            uploads_aborted: 0,
            sha256_pending: 0,
            sha256_oldest_pending_at: None,
            maintenance_job_panics: 0,
            cluster: None,
        },
    ));
    // ADR-0018 Decision 7 (T2.101): `cluster` only in `postgres` mode.
    c.push(case(
        "api/monitoring_storage_health_cluster",
        MonitoringStorageHealth {
            total_clips: 1_204,
            uploaded_clips: 1_150,
            total_bytes: 412_316_860_416,
            verified_clips: 1_098,
            uploads_in_progress: 3,
            uploads_aborted: 17,
            sha256_pending: 0,
            sha256_oldest_pending_at: None,
            maintenance_job_panics: 0,
            cluster: Some(ClusterHealth {
                live_instances: 2,
                engine_leader_present: true,
                maintenance_leader_present: true,
                oldest_job_age_s: Some(1_800),
                stale_jobs: 0,
                disabled_jobs: 1,
                engine_stats_age_s: Some(4),
                notify_queue_ppm: 977,
                config_mismatch: false,
            }),
        },
    ));
    c.push(case(
        "api/monitoring_storage_health_cluster_no_leaders",
        MonitoringStorageHealth {
            total_clips: 0,
            uploaded_clips: 0,
            total_bytes: 0,
            verified_clips: 0,
            uploads_in_progress: 0,
            uploads_aborted: 0,
            sha256_pending: 0,
            sha256_oldest_pending_at: None,
            maintenance_job_panics: 0,
            cluster: Some(ClusterHealth {
                live_instances: 1,
                engine_leader_present: false,
                maintenance_leader_present: false,
                oldest_job_age_s: None,
                stale_jobs: 0,
                disabled_jobs: 0,
                engine_stats_age_s: None,
                notify_queue_ppm: 0,
                config_mismatch: true,
            }),
        },
    ));

    // ------------------------------------------------------------------ desktop
    c.push(case(
        "desktop/app_status_active",
        AppStatus {
            recorder: sample_recorder_status(),
            recorder_connected: true,
            signed_in: true,
            realtime_connected: true,
            live_match: Some(sample_live_match()),
            uploads_active: 1,
            uploads_queued: 2,
        },
    ));
    c.push(case(
        "desktop/app_status_idle",
        AppStatus {
            recorder: RecorderStatus::default(),
            recorder_connected: false,
            signed_in: false,
            realtime_connected: false,
            live_match: None,
            uploads_active: 0,
            uploads_queued: 0,
        },
    ));
    c.push(case(
        "desktop/clip_query_full",
        ClipQuery {
            search: Some("clutch".into()),
            favorites_only: true,
            match_only: true,
            min_score: Some(60.5),
            sort: ClipSort::Score,
            limit: 50,
            offset: 100,
        },
    ));
    c.push(case(
        "desktop/clip_query_minimal",
        ClipQuery {
            search: None,
            favorites_only: false,
            match_only: false,
            min_score: None,
            sort: ClipSort::Newest,
            limit: 20,
            offset: 0,
        },
    ));
    for (n, s) in [
        ("newest", ClipSort::Newest),
        ("oldest", ClipSort::Oldest),
        ("score", ClipSort::Score),
        ("size", ClipSort::Size),
    ] {
        c.push(case(&format!("desktop/clip_sort_{n}"), s));
    }
    c.push(case(
        "desktop/clip_list",
        ClipList {
            items: vec![sample_clip_metadata()],
            total: 137,
        },
    ));
    c.push(case(
        "desktop/clip_saved_notice",
        ClipSavedNotice {
            clip: sample_clip_metadata(),
        },
    ));
    c.push(case(
        "desktop/upload_progress",
        UploadProgress {
            clip_id: clip_id(),
            bytes_sent: 10_485_760,
            bytes_total: 71_303_168,
            bytes_per_sec: 2_621_440,
        },
    ));
    for (n, kind, is_default) in [
        ("input", AudioDeviceKind::Input, true),
        ("output", AudioDeviceKind::Output, false),
    ] {
        c.push(case(
            &format!("desktop/audio_device_info_{n}"),
            AudioDeviceInfo {
                id: "{0.0.1.00000000}.{8f0c2b1e-0000-4000-8000-000000000001}".into(),
                name: "Microphone (Elgato Wave:3)".into(),
                kind,
                is_default,
            },
        ));
    }
    for (n, vendor, hardware) in [
        ("nvidia", EncoderVendor::Nvidia, true),
        ("amd", EncoderVendor::Amd, true),
        ("intel", EncoderVendor::Intel, true),
        ("microsoft", EncoderVendor::Microsoft, false),
        ("other", EncoderVendor::Other, false),
    ] {
        c.push(case(
            &format!("desktop/encoder_info_{n}"),
            EncoderInfo {
                id: "{60f44560-5a20-4857-bfef-d29773cb8040}".into(),
                name: "Hardware H.264 Encoder MFT".into(),
                vendor,
                codecs: vec![VideoCodec::H264, VideoCodec::Hevc],
                hardware,
            },
        ));
    }
    c.push(case(
        "desktop/update_clip_request_full",
        UpdateClipRequest {
            id: clip_id(),
            title: Some("Triple kill".into()),
            favorite: Some(true),
            tags: Some(vec!["scrim".into(), "ak".into()]),
        },
    ));
    c.push(case(
        "desktop/update_clip_request_favorite_only",
        UpdateClipRequest {
            id: clip_id(),
            title: None,
            favorite: Some(false),
            tags: None,
        },
    ));
    c.push(case(
        "desktop/delete_clip_request",
        DeleteClipRequest {
            id: clip_id(),
            delete_file: true,
        },
    ));
    c.push(case(
        "settings/settings_error",
        SettingsError {
            field: "video.fps".into(),
            message: "500 is outside 30..=240".into(),
        },
    ));
    for (n, l) in [
        ("info", NoticeLevel::Info),
        ("success", NoticeLevel::Success),
        ("warning", NoticeLevel::Warning),
        ("error", NoticeLevel::Error),
    ] {
        c.push(case(
            &format!("desktop/notice_{n}"),
            Notice {
                level: l,
                title: "Clip saved".into(),
                body: "Triple kill saved to your library".into(),
            },
        ));
    }

    // ------------------------------------------------------------------ time
    c.push(case(
        "time/clock_mapping",
        ClockMapping {
            unix_anchor_ms: T0,
            capture_anchor_us: 5_000_000,
            server_offset_ms: -250,
            server_offset_uncertainty_ms: 12,
        },
    ));

    c
}

fn sample_monitoring_credential() -> MonitoringCredentialSummary {
    MonitoringCredentialSummary {
        id: MonitoringCredentialId(uuid(0x40e)),
        name: "alerts poller (cron on ops-1)".into(),
        status: MonitoringCredentialStatus::Active,
        created_at: T0,
        created_by: Some(user_id()),
        created_by_name: Some("Ops Admin".into()),
        expires_at: T0 + 30 * 86_400_000,
        last_used_at: None,
        last_used_ip: None,
        revoked_at: None,
    }
}

/// Fixture token: well-formed, but its secret is a fixed placeholder, not a real credential.
fn sample_monitoring_token() -> String {
    MonitoringToken::format(
        MonitoringCredentialId(uuid(0x40e)),
        "FIXTURExONLYxNOTxAxREALxSECRETxxxxxxxxxxxxx",
    )
    .expect("43 base64url characters")
}

fn sample_tokens() -> TokenPair {
    TokenPair {
        access_token: "at_AbCdEf0123456789".into(),
        access_expires_at: T0 + 900_000,
        refresh_token: "rt_0123456789abcdef".into(),
    }
}
