//! Deterministic sample values of every desktop wire type, serialized with the real Rust
//! types into `apps/desktop/src/lib/__fixtures__/*.json`.
//!
//! Used by: the contract test (`src/lib/contracts.test.ts`) and the browser-only dev fixture
//! adapter (`src/dev/`), which is compiled out of production builds. Never used at runtime by
//! the Tauri app. Team/tournament names are fictional.
//!
//! Shared by `examples/gen_fixtures.rs` (writes) and `tests/fixtures_up_to_date.rs` (checks).

use csl_capture_desktop_lib::contracts_ext::{
    AppInfo, AudioDeviceInfo, AudioDeviceKind, AuthEvent, CommandError, EncoderInfo, EncoderVendor,
    ErrorCode, ExportResult, FeedItem, FieldError, FirstRunState, RecorderHealth,
    RecorderProcessState, UploadDetail,
};
use csl_contracts::api::{CslAccountLink, DeviceAuthStart, Me, Role};
use csl_contracts::clip::{
    AudioCodec, AudioRole, AudioTrackInfo, ClipMetadata, MatchContext, UploadStatus, VideoCodec,
    VideoInfo,
};
use csl_contracts::desktop::{
    AppStatus, ClipList, ClipQuery, ClipSavedNotice, ClipSort, Notice, NoticeLevel, UploadProgress,
};
use csl_contracts::highlight::{Highlight, HighlightKind, HighlightSource, TimeWindow};
use csl_contracts::ids::{ClipId, EventId, HighlightId, MatchId, SteamId, TournamentId, UserId};
use csl_contracts::realtime::{LiveMatch, LiveTeam};
use csl_contracts::recorder::{
    AudioSourceStatus, GameAudioMode, LatencyHistogram, RecorderState, RecorderStatus,
};
use csl_contracts::settings::AppSettings;
use csl_contracts::telemetry::{Region, TeamFormat};
use serde_json::{Value, to_value};
use uuid::Uuid;

/// What the core stores for a quarantined clip (`uploads::quarantine_error("sha256_mismatch")`).
const QUARANTINED_ERROR: &str =
    "clip quarantined by CSL Capture cloud: sha256_mismatch (reason: quarantined)";

/// 2026-12-06T18:40:00Z
const NOW_MS: i64 = 1_796_582_400_000;
const PLAYER: SteamId = SteamId(76_561_198_000_000_042);

fn uuid(ns: u16, n: u64) -> Uuid {
    // Stable, version-7-shaped ids so fixtures never churn.
    Uuid::from_u128(
        (0x0193_a5f0_0000_7000_8000_0000_0000_0000_u128) | ((ns as u128) << 64) | n as u128,
    )
}

fn match_a() -> MatchId {
    MatchId(uuid(1, 1))
}
fn match_b() -> MatchId {
    MatchId(uuid(1, 2))
}
fn match_c() -> MatchId {
    MatchId(uuid(1, 3))
}

fn ctx(
    m: MatchId,
    tournament: &str,
    format: TeamFormat,
    region: Region,
    round: u32,
    teams: [&str; 2],
    map: Option<&str>,
) -> MatchContext {
    MatchContext {
        match_id: m,
        tournament_id: Some(TournamentId(uuid(2, m.0.as_u128() as u64 & 0xff))),
        tournament_name: Some(tournament.into()),
        format,
        region,
        round: Some(round),
        teams: teams.iter().map(|t| t.to_string()).collect(),
        map: map.map(str::to_string),
    }
}

fn video(fps: f32, height: u32) -> VideoInfo {
    VideoInfo {
        codec: VideoCodec::H264,
        width: height * 16 / 9,
        height,
        fps,
        bitrate_kbps: 30_000,
        encoder: Some("NVIDIA NVENC H.264 (Media Foundation)".into()),
    }
}

fn tracks() -> Vec<AudioTrackInfo> {
    [
        AudioRole::Mix,
        AudioRole::Game,
        AudioRole::Voice,
        AudioRole::Microphone,
    ]
    .into_iter()
    .enumerate()
    .map(|(i, role)| AudioTrackInfo {
        index: i as u32,
        role,
        codec: AudioCodec::Aac,
        sample_rate: 48_000,
        channels: if role == AudioRole::Microphone { 1 } else { 2 },
        bitrate_kbps: 160,
        sources: Some(vec![if role == AudioRole::Mix {
            AudioRole::Game
        } else {
            role
        }]),
    })
    .collect()
}

struct Spec {
    title: &'static str,
    minutes_ago: i64,
    duration_s: u64,
    kinds: Vec<HighlightKind>,
    score: Option<f32>,
    ctx: Option<MatchContext>,
    upload: UploadStatus,
    favorite: bool,
    tags: &'static [&'static str],
    fps: f32,
}

fn highlight_for(n: u64, s: &Spec, created_at: i64) -> Option<Highlight> {
    let score = s.score?;
    let manual = s.kinds == [HighlightKind::Manual];
    let start = created_at - s.duration_s as i64 * 1000;
    Some(Highlight {
        id: HighlightId(uuid(3, n)),
        player: PLAYER,
        kinds: s.kinds.clone(),
        score,
        window: TimeWindow {
            start_ms: start,
            end_ms: created_at,
        },
        peak_ms: start + (s.duration_s as i64 * 1000) * 2 / 3,
        event_ids: if manual {
            vec![]
        } else {
            vec![EventId(uuid(4, n * 10)), EventId(uuid(4, n * 10 + 1))]
        },
        match_id: s.ctx.as_ref().map(|c| c.match_id),
        round: s.ctx.as_ref().and_then(|c| c.round),
        source: if manual {
            HighlightSource::Manual
        } else {
            HighlightSource::Telemetry { verified: true }
        },
        title: s.title.into(),
    })
}

fn specs() -> Vec<Spec> {
    use HighlightKind as K;
    let cup = "CSL Winter Cup 2026";
    let duos = "CSL Duos Ladder · Week 6";
    let inv = "CSL 8v8 Invitational";
    let a = |r| {
        ctx(
            match_a(),
            cup,
            TeamFormat::FiveVFive,
            Region::Eu,
            r,
            ["Northline", "Ember Wolves"],
            // F-19: unknown map (field omitted) -> the UI shows the format banner.
            None,
        )
    };
    let b = |r| {
        ctx(
            match_b(),
            inv,
            TeamFormat::EightVEight,
            Region::Eu,
            r,
            ["Northline", "Ironclad Collective"],
            // A map we have art for -> the UI shows the Boulderfields map art.
            Some("Boulderfields"),
        )
    };
    let c = |r| {
        ctx(
            match_c(),
            duos,
            TeamFormat::TwoVTwo,
            Region::Na,
            r,
            ["Low Orbit", "Quarry Kings"],
            // A real map name without CSL art -> format banner plus the name as text.
            Some("Procedural Map"),
        )
    };
    let up = |m: i64| UploadStatus::Uploaded {
        uploaded_at: NOW_MS - m * 60_000,
    };
    vec![
        Spec {
            title: "Team wipe on the oil rig",
            minutes_ago: 3,
            duration_s: 26,
            kinds: vec![K::TeamWipe { team_size: 5 }, K::MultiKill { count: 4 }],
            score: Some(94.5),
            ctx: Some(a(7)),
            upload: UploadStatus::Uploading {
                bytes_sent: 41_000_000,
                bytes_total: 96_000_000,
            },
            favorite: true,
            tags: &["wipe", "rig"],
            fps: 144.0,
        },
        Spec {
            title: "1v3 clutch to close round 6",
            minutes_ago: 9,
            duration_s: 22,
            kinds: vec![K::Clutch { opponents: 3 }, K::RoundWin],
            score: Some(88.0),
            ctx: Some(a(6)),
            upload: UploadStatus::Queued,
            favorite: true,
            tags: &["clutch"],
            fps: 144.0,
        },
        Spec {
            title: "Triple kill through the compound gate",
            minutes_ago: 14,
            duration_s: 18,
            kinds: vec![K::MultiKill { count: 3 }, K::Headshot],
            score: Some(76.0),
            ctx: Some(a(5)),
            upload: UploadStatus::Queued,
            favorite: false,
            tags: &[],
            fps: 144.0,
        },
        Spec {
            title: "Manual clip",
            minutes_ago: 21,
            duration_s: 30,
            kinds: vec![K::Manual],
            score: Some(0.0),
            ctx: Some(a(4)),
            upload: UploadStatus::NotUploaded,
            favorite: false,
            tags: &[],
            fps: 144.0,
        },
        Spec {
            title: "Headshot from 212 m",
            minutes_ago: 26,
            duration_s: 14,
            kinds: vec![K::LongShot { distance_m: 212.4 }, K::Headshot],
            score: Some(71.5),
            ctx: Some(a(3)),
            upload: UploadStatus::Failed {
                error: "Connection reset while uploading part 3".into(),
                retryable: true,
            },
            favorite: false,
            tags: &["snipe"],
            fps: 144.0,
        },
        Spec {
            title: "Five-kill streak holding the roof",
            minutes_ago: 38,
            duration_s: 34,
            kinds: vec![K::KillStreak { count: 5 }],
            score: Some(81.0),
            ctx: Some(a(2)),
            upload: UploadStatus::Paused,
            favorite: false,
            tags: &[],
            fps: 144.0,
        },
        Spec {
            title: "Round 1 opener",
            minutes_ago: 44,
            duration_s: 16,
            kinds: vec![K::Kill, K::RoundWin],
            score: Some(34.0),
            ctx: Some(a(1)),
            upload: up(40),
            favorite: false,
            tags: &[],
            fps: 144.0,
        },
        Spec {
            title: "Match point ace",
            minutes_ago: 180,
            duration_s: 28,
            kinds: vec![K::MultiKill { count: 5 }, K::MatchWin],
            score: Some(97.0),
            ctx: Some(b(11)),
            upload: up(170),
            favorite: true,
            tags: &["ace", "finals"],
            fps: 120.0,
        },
        Spec {
            title: "Double through smoke",
            minutes_ago: 196,
            duration_s: 15,
            kinds: vec![K::MultiKill { count: 2 }],
            score: Some(52.0),
            ctx: Some(b(9)),
            upload: up(190),
            favorite: false,
            tags: &[],
            fps: 120.0,
        },
        Spec {
            title: "1v2 clutch at launch site",
            minutes_ago: 205,
            duration_s: 24,
            kinds: vec![K::Clutch { opponents: 2 }],
            score: Some(73.0),
            ctx: Some(b(8)),
            upload: up(200),
            favorite: false,
            tags: &["clutch"],
            fps: 120.0,
        },
        Spec {
            title: "Eight-man wipe at airfield",
            minutes_ago: 222,
            duration_s: 38,
            kinds: vec![K::TeamWipe { team_size: 8 }, K::MultiKill { count: 3 }],
            score: Some(91.0),
            ctx: Some(b(6)),
            upload: up(215),
            favorite: true,
            tags: &["wipe"],
            fps: 120.0,
        },
        Spec {
            title: "Long shot across the river",
            minutes_ago: 240,
            duration_s: 12,
            kinds: vec![K::LongShot { distance_m: 168.0 }],
            score: Some(44.0),
            ctx: Some(b(4)),
            // F-41: the server's sha256 check failed after the upload (`clip_quarantined`).
            upload: UploadStatus::Failed {
                error: QUARANTINED_ERROR.into(),
                retryable: false,
            },
            favorite: false,
            tags: &[],
            fps: 120.0,
        },
        Spec {
            title: "Quad kill defending the vault",
            minutes_ago: 1_460,
            duration_s: 27,
            kinds: vec![K::MultiKill { count: 4 }],
            score: Some(84.0),
            ctx: Some(c(5)),
            upload: up(1_400),
            favorite: false,
            tags: &["duos"],
            fps: 240.0,
        },
        Spec {
            title: "Round win under pressure",
            minutes_ago: 1_490,
            duration_s: 19,
            kinds: vec![K::RoundWin, K::Kill],
            score: Some(39.0),
            ctx: Some(c(3)),
            upload: UploadStatus::NotUploaded,
            favorite: false,
            tags: &[],
            fps: 240.0,
        },
        Spec {
            title: "Headshot spray transfer",
            minutes_ago: 1_520,
            duration_s: 13,
            kinds: vec![K::MultiKill { count: 2 }, K::Headshot],
            score: Some(58.0),
            ctx: Some(c(2)),
            upload: UploadStatus::NotUploaded,
            favorite: false,
            tags: &[],
            fps: 240.0,
        },
        Spec {
            title: "Scrim warm-up",
            minutes_ago: 2_900,
            duration_s: 30,
            kinds: vec![K::Manual],
            score: Some(0.0),
            ctx: None,
            upload: UploadStatus::NotUploaded,
            favorite: false,
            tags: &["scrim"],
            fps: 60.0,
        },
        Spec {
            title: "Practice spray",
            minutes_ago: 2_960,
            duration_s: 30,
            kinds: vec![],
            score: None,
            ctx: None,
            upload: UploadStatus::NotUploaded,
            favorite: false,
            tags: &[],
            fps: 60.0,
        },
        Spec {
            title: "Streak of three at outpost",
            minutes_ago: 4_400,
            duration_s: 21,
            kinds: vec![K::KillStreak { count: 3 }],
            score: Some(47.0),
            ctx: Some(c(1)),
            upload: up(4_300),
            favorite: false,
            tags: &[],
            fps: 240.0,
        },
    ]
}

pub fn clips() -> Vec<ClipMetadata> {
    specs()
        .into_iter()
        .enumerate()
        .map(|(i, s)| {
            let n = i as u64 + 1;
            let created_at = NOW_MS - s.minutes_ago * 60_000;
            let size = s.duration_s * 30_000 * 1000 / 8 + n * 7_919;
            ClipMetadata {
                id: ClipId(uuid(5, n)),
                owner: None,
                created_at,
                title: s.title.into(),
                duration_ms: s.duration_s * 1000,
                video: video(s.fps, if s.fps > 144.0 { 1080 } else { 1440 }),
                audio_tracks: tracks(),
                size_bytes: size,
                sha256: Some(format!("{:064x}", n.wrapping_mul(0x9e37_79b9_7f4a_7c15))),
                highlight: highlight_for(n, &s, created_at),
                match_context: s.ctx.clone(),
                local_path: Some(format!(
                    "C:\\Users\\player\\Videos\\CSL Capture\\clip-{n:03}.mp4"
                )),
                upload: s.upload,
                favorite: s.favorite,
                tags: s.tags.iter().map(|t| t.to_string()).collect(),
            }
        })
        .collect()
}

fn recorder_idle() -> RecorderStatus {
    RecorderStatus {
        state: RecorderState::Idle,
        ..RecorderStatus::default()
    }
}

/// Default capture (ADR-0013): game audio and the mix only; voice and microphone are off.
fn meters() -> Vec<AudioSourceStatus> {
    [
        (AudioRole::Mix, -14.5, -3.2),
        (AudioRole::Game, -16.0, -4.1),
    ]
    .into_iter()
    .map(|(role, level_db, peak_db)| AudioSourceStatus {
        role,
        level_db,
        peak_db,
        drift_ppm: 0.0,
        connected: true,
    })
    .collect()
}

pub fn live_match() -> LiveMatch {
    LiveMatch {
        match_id: match_a(),
        format: TeamFormat::FiveVFive,
        region: Region::Eu,
        tournament_name: Some("CSL Winter Cup 2026".into()),
        teams: vec![
            LiveTeam {
                team_key: "t1".into(),
                name: "Northline".into(),
                score: 5,
                alive: None,
                size: 5,
            },
            LiveTeam {
                team_key: "t2".into(),
                name: "Ember Wolves".into(),
                score: 3,
                alive: None,
                size: 5,
            },
        ],
        round: Some(9),
        started_at: NOW_MS - 52 * 60_000,
        own_team_key: Some("t1".into()),
        map: None,
    }
}

pub fn status_disconnected() -> AppStatus {
    AppStatus {
        recorder: recorder_idle(),
        recorder_connected: false,
        signed_in: false,
        realtime_connected: false,
        live_match: None,
        uploads_active: 0,
        uploads_queued: 0,
    }
}

pub fn status_live() -> AppStatus {
    AppStatus {
        recorder: RecorderStatus {
            state: RecorderState::Buffering,
            encoder: Some("NVIDIA NVENC H.264 (Media Foundation)".into()),
            capture_width: 2560,
            capture_height: 1440,
            fps_actual: 143.8,
            frames_dropped: 2,
            buffered_ms: 96_400,
            buffered_bytes: 361_000_000,
            encode_latency_us: 1_850,
            target_process: Some("RustClient.exe".into()),
            audio: meters(),
            game_audio_mode: Some(GameAudioMode::ProcessLoopback),
            // Right-skewed around the 1.85 ms mean; ~10 s at 143.8 fps.
            encode_latency_histogram: Some(LatencyHistogram {
                p50_us: 1_790,
                p95_us: 3_120,
                p99_us: 4_010,
                max_us: 7_350,
                samples: 1_437,
            }),
        },
        recorder_connected: true,
        signed_in: true,
        realtime_connected: true,
        live_match: Some(live_match()),
        uploads_active: 1,
        uploads_queued: 2,
    }
}

pub fn me() -> Me {
    Me {
        user_id: UserId(uuid(6, 1)),
        steam_id: PLAYER,
        display_name: "vexa".into(),
        avatar_url: None,
        roles: vec![Role::Player],
        csl_account: Some(CslAccountLink {
            csl_player_id: "csl-p-10482".into(),
            display_name: "vexa".into(),
            team_name: Some("Northline".into()),
            linked_at: NOW_MS - 30 * 86_400_000,
        }),
    }
}

/// ADR-0012: only results of rounds that are over (no kill feed for players).
pub fn feed() -> Vec<FeedItem> {
    [
        (12, "Round 8 won by Northline"),
        (205, "Round 7 won by Ember Wolves"),
        (390, "Round 6 won by Northline"),
    ]
    .into_iter()
    .enumerate()
    .map(|(i, (secs, text))| FeedItem {
        event_id: EventId(uuid(7, i as u64)),
        text: text.into(),
        occurred_at: NOW_MS - secs * 1000,
    })
    .collect()
}

pub fn all() -> Vec<(&'static str, Value)> {
    let clips = clips();
    let to = |v: Result<Value, serde_json::Error>| v.expect("fixture serializes");
    let first = clips[0].clone();
    vec![
        (
            "app_status.disconnected",
            to(to_value(status_disconnected())),
        ),
        ("app_status.live", to(to_value(status_live()))),
        ("app_settings.default", to(to_value(AppSettings::default()))),
        (
            "clip_list",
            to(to_value(ClipList {
                total: clips.len() as u64,
                items: clips.clone(),
            })),
        ),
        (
            "clip_query",
            to(to_value(ClipQuery {
                search: Some("clutch".into()),
                favorites_only: false,
                match_only: true,
                min_score: Some(40.0),
                sort: ClipSort::Score,
                limit: 60,
                offset: 0,
            })),
        ),
        (
            "clip_saved_notice",
            to(to_value(ClipSavedNotice {
                clip: first.clone(),
            })),
        ),
        (
            "upload_progress",
            to(to_value(vec![UploadProgress {
                clip_id: first.id,
                bytes_sent: 41_000_000,
                bytes_total: 96_000_000,
                bytes_per_sec: 4_200_000,
            }])),
        ),
        (
            "notices",
            to(to_value(
                [
                    (
                        NoticeLevel::Info,
                        "Replay buffer started",
                        "Recording the last 2 minutes.",
                    ),
                    (
                        NoticeLevel::Success,
                        "Clip saved",
                        "Team wipe on the oil rig",
                    ),
                    (
                        NoticeLevel::Warning,
                        "Shortcut unavailable",
                        "Alt+F10 is already used by another application.",
                    ),
                    (
                        NoticeLevel::Error,
                        "Upload failed",
                        "Connection reset while uploading part 3",
                    ),
                ]
                .into_iter()
                .map(|(level, title, body)| Notice {
                    level,
                    title: title.into(),
                    body: body.into(),
                })
                .collect::<Vec<_>>(),
            )),
        ),
        (
            "upload_details",
            to(to_value(vec![
                // Queued, but the server is at upload capacity (F-35): a wait, not a failure.
                // F-59: the queue tries again when the server's wait ends.
                UploadDetail {
                    waiting_for_capacity: true,
                    next_retry_at: Some(NOW_MS + 4 * 60_000),
                    ..UploadDetail::idle(clips[2].id)
                },
                // Quarantined after upload (F-41).
                UploadDetail {
                    reason: Some("quarantined".into()),
                    ..UploadDetail::idle(clips[11].id)
                },
            ])),
        ),
        ("highlight", to(to_value(first.highlight.clone()))),
        ("live_match", to(to_value(live_match()))),
        ("me", to(to_value(me()))),
        (
            "device_auth_start",
            to(to_value(DeviceAuthStart {
                device_code: "dc_6f1d2a9b".into(),
                user_code: "KXRT-4QPL".into(),
                verification_url: "https://example.invalid/auth/steam/start?user_code=KXRT-4QPL"
                    .into(),
                expires_in_s: 600,
                poll_interval_s: 5,
            })),
        ),
        (
            "command_errors",
            to(to_value(
                [
                    ErrorCode::RecorderUnavailable,
                    ErrorCode::RecorderError,
                    ErrorCode::NotIntegrated,
                    ErrorCode::NotSignedIn,
                    ErrorCode::ReauthRequired,
                    ErrorCode::NotFound,
                    ErrorCode::ValidationFailed,
                    ErrorCode::Network,
                    ErrorCode::Io,
                    ErrorCode::Internal,
                ]
                .into_iter()
                .map(|code| CommandError {
                    code,
                    message: format!("{code:?}"),
                    fields: if code == ErrorCode::ValidationFailed {
                        vec![FieldError {
                            field: "video.fps".into(),
                            message: "Must be between 30 and 240 fps.".into(),
                        }]
                    } else {
                        vec![]
                    },
                })
                .collect::<Vec<_>>(),
            )),
        ),
        (
            "audio_devices",
            to(to_value(vec![
                AudioDeviceInfo {
                    id: "{0.0.0.00000000}.{out-1}".into(),
                    name: "Speakers (Realtek(R) Audio)".into(),
                    kind: AudioDeviceKind::Output,
                    is_default: true,
                },
                AudioDeviceInfo {
                    id: "{0.0.0.00000000}.{out-2}".into(),
                    name: "Headphones (Arctis Nova 7)".into(),
                    kind: AudioDeviceKind::Output,
                    is_default: false,
                },
                AudioDeviceInfo {
                    id: "{0.0.1.00000000}.{in-1}".into(),
                    name: "Microphone (Shure MV7)".into(),
                    kind: AudioDeviceKind::Input,
                    is_default: true,
                },
                AudioDeviceInfo {
                    id: "{0.0.1.00000000}.{in-2}".into(),
                    name: "Headset Microphone (Arctis Nova 7)".into(),
                    kind: AudioDeviceKind::Input,
                    is_default: false,
                },
            ])),
        ),
        (
            "encoders",
            to(to_value(vec![
                EncoderInfo {
                    id: "nvenc".into(),
                    name: "NVIDIA NVENC".into(),
                    vendor: EncoderVendor::Nvidia,
                    codecs: vec![VideoCodec::H264, VideoCodec::Hevc, VideoCodec::Av1],
                    hardware: true,
                },
                EncoderInfo {
                    id: "qsv".into(),
                    name: "Intel Quick Sync".into(),
                    vendor: EncoderVendor::Intel,
                    codecs: vec![VideoCodec::H264, VideoCodec::Hevc],
                    hardware: true,
                },
                EncoderInfo {
                    id: "mf-sw".into(),
                    name: "Software (Media Foundation)".into(),
                    vendor: EncoderVendor::Microsoft,
                    codecs: vec![VideoCodec::H264],
                    hardware: false,
                },
            ])),
        ),
        (
            "app_info",
            to(to_value(AppInfo {
                name: "CSL Capture".into(),
                version: "0.1.0".into(),
                identifier: "gg.csl.capture".into(),
                tauri_version: "2.13.0".into(),
                protocol_version: csl_contracts::PROTOCOL_VERSION,
                config_dir: "C:\\Users\\player\\AppData\\Roaming\\gg.csl.capture".into(),
                data_dir: "C:\\Users\\player\\AppData\\Roaming\\gg.csl.capture".into(),
                logs_dir: "C:\\Users\\player\\AppData\\Local\\gg.csl.capture\\logs".into(),
                clips_dir: "C:\\Users\\player\\Videos\\CSL Capture".into(),
                crash_dir: "C:\\Users\\player\\AppData\\Local\\CSL Capture\\crashes".into(),
                api_base_url: Some("https://api.example.invalid".into()),
                // 16 GiB, the size of a common gaming PC.
                total_memory_bytes: Some(16 * 1024 * 1024 * 1024),
            })),
        ),
        ("feed_items", to(to_value(feed()))),
        (
            "recorder_health",
            to(to_value(vec![
                RecorderHealth {
                    state: RecorderProcessState::Running,
                    crash_count: 0,
                    last_error: None,
                    build: Some("csl-recorder/0.1.0".into()),
                    pid: Some(11_840),
                    restart_in_ms: None,
                },
                RecorderHealth {
                    state: RecorderProcessState::Restarting,
                    crash_count: 2,
                    last_error: Some("csl-recorder exited with code 1".into()),
                    build: Some("csl-recorder/0.1.0".into()),
                    pid: None,
                    restart_in_ms: Some(4_000),
                },
                RecorderHealth {
                    state: RecorderProcessState::Stopped,
                    crash_count: 0,
                    last_error: Some(
                        "csl-recorder speaks protocol 2, this app needs 1. Reinstall CSL Capture."
                            .into(),
                    ),
                    build: None,
                    pid: None,
                    restart_in_ms: None,
                },
            ])),
        ),
        (
            "auth_events",
            to(to_value(vec![
                AuthEvent::Pending {
                    user_code: "KXRT-4QPL".into(),
                },
                AuthEvent::Complete,
                AuthEvent::Denied,
                AuthEvent::Expired,
                AuthEvent::Failed {
                    message: "Could not reach CSL Capture cloud".into(),
                },
            ])),
        ),
        (
            "first_run",
            to(to_value(FirstRunState {
                privacy_acknowledged: false,
            })),
        ),
        (
            "export_result",
            to(to_value(ExportResult {
                path: "C:\\Users\\player\\Downloads\\csl-capture-export-20261206-184000.json"
                    .into(),
                bytes: 48_213,
            })),
        ),
    ]
}
