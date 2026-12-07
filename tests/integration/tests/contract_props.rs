//! Property tests: every key wire type survives `value -> JSON text -> value` (and via bytes and
//! via `serde_json::Value`, which is how the TypeScript side sees it), and serialization is
//! idempotent. Floats are finite (NaN/inf are not representable in JSON; see QA report C-7).

use csl_contracts::api::{
    AdminClipItem, CompletedPart, CreateUploadResponse, DeviceTokenResponse, Me, Page,
    ReviewStatus, Role, Sha256Verification, TokenPair,
};
use csl_contracts::clip::{
    AudioCodec, AudioRole, AudioTrackInfo, ClipMetadata, MatchContext, UploadStatus, VideoCodec,
    VideoInfo,
};
use csl_contracts::highlight::{Highlight, HighlightKind, HighlightSource, TimeWindow};
use csl_contracts::ids::*;
use csl_contracts::realtime::{ClientMessage, LiveMatch, LiveTeam, ServerMessage};
use csl_contracts::recorder::*;
use csl_contracts::settings::*;
use csl_contracts::telemetry::*;
use csl_contracts::time::ClockMapping;
use proptest::prelude::*;
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::fmt::Debug;
use uuid::Uuid;

// ------------------------------------------------------------------ helpers

fn assert_round_trips<T>(v: &T) -> Result<(), TestCaseError>
where
    T: Serialize + DeserializeOwned + PartialEq + Debug,
{
    let text = serde_json::to_string(v).unwrap();
    let back: T =
        serde_json::from_str(&text).map_err(|e| TestCaseError::fail(format!("{e}: {text}")))?;
    prop_assert_eq!(&back, v);
    // bytes path (what IPC framing and HTTP bodies use)
    let bytes = serde_json::to_vec(v).unwrap();
    prop_assert_eq!(&bytes, text.as_bytes());
    prop_assert_eq!(&serde_json::from_slice::<T>(&bytes).unwrap(), v);
    // via the dynamic Value (TypeScript consumers re-serialize through objects)
    let value: serde_json::Value = serde_json::from_str(&text).unwrap();
    let from_value: T = serde_json::from_value(value.clone()).unwrap();
    prop_assert_eq!(&from_value, v);
    // idempotent: serializing the decoded value reproduces the same document
    let again: serde_json::Value =
        serde_json::from_str(&serde_json::to_string(&back).unwrap()).unwrap();
    prop_assert_eq!(again, value);
    Ok(())
}

// ------------------------------------------------------------------ strategies

fn finite_f32() -> impl Strategy<Value = f32> {
    prop_oneof![
        proptest::num::f32::NORMAL,
        proptest::num::f32::SUBNORMAL,
        proptest::num::f32::ZERO,
        -1.0e6f32..1.0e6f32,
        (0u32..=1_000_000).prop_map(|n| n as f32 / 100.0),
    ]
}

fn uuid_st() -> impl Strategy<Value = Uuid> {
    any::<u128>().prop_map(Uuid::from_u128)
}
fn steam() -> impl Strategy<Value = SteamId> {
    // ADR-0011 (C-7/C-8): readers only accept individual-account SteamID64s.
    (SteamId::MIN_INDIVIDUAL..=SteamId::MAX_INDIVIDUAL).prop_map(SteamId)
}
fn text() -> impl Strategy<Value = String> {
    prop_oneof![
        ".{0,24}",
        "[a-zA-Z0-9_.-]{0,24}",
        Just(String::new()),
        "\\PC{0,12}"
    ]
}
fn opt<T: Debug + Clone + 'static>(
    s: impl Strategy<Value = T> + 'static,
) -> impl Strategy<Value = Option<T>> {
    prop_oneof![1 => Just(None), 3 => s.prop_map(Some)]
}
/// Unix ms within +-year 9999 (arithmetic on these never overflows i64).
fn unix_ms() -> impl Strategy<Value = i64> {
    -62_135_596_800_000i64..253_402_300_799_000i64
}

fn team_format() -> impl Strategy<Value = TeamFormat> {
    prop_oneof![
        Just(TeamFormat::OneVOne),
        Just(TeamFormat::TwoVTwo),
        Just(TeamFormat::FiveVFive),
        Just(TeamFormat::EightVEight),
        Just(TeamFormat::Other)
    ]
}
fn region() -> impl Strategy<Value = Region> {
    prop_oneof![Just(Region::Na), Just(Region::Eu), Just(Region::Other)]
}
fn roster() -> impl Strategy<Value = TeamRoster> {
    (text(), text(), proptest::collection::vec(steam(), 0..9)).prop_map(
        |(team_key, name, players)| TeamRoster {
            team_key,
            name,
            players,
        },
    )
}

fn event_kind() -> impl Strategy<Value = TelemetryEventKind> {
    fn kill() -> impl Strategy<Value = (Option<SteamId>, SteamId, Option<String>, Option<f32>, bool)>
    {
        (
            opt(steam()),
            steam(),
            opt(text()),
            opt(finite_f32()),
            any::<bool>(),
        )
    }
    prop_oneof![
        (
            team_format(),
            region(),
            proptest::collection::vec(roster(), 0..3),
            opt(text()),
            opt(text()),
            opt(text())
        )
            .prop_map(
                |(format, region, teams, external_ref, tournament_name, map)| {
                    TelemetryEventKind::MatchStarted {
                        format,
                        region,
                        teams,
                        external_ref,
                        tournament_name,
                        map,
                    }
                }
            ),
        (opt(text()), opt(text())).prop_map(|(winner_team_key, reason)| {
            TelemetryEventKind::MatchEnded {
                winner_team_key,
                reason,
            }
        }),
        any::<u32>().prop_map(|round| TelemetryEventKind::RoundStarted { round }),
        (any::<u32>(), opt(text())).prop_map(|(round, winner_team_key)| {
            TelemetryEventKind::RoundEnded {
                round,
                winner_team_key,
            }
        }),
        kill().prop_map(|(attacker, victim, weapon, distance_m, headshot)| {
            TelemetryEventKind::PlayerDowned {
                attacker,
                victim,
                weapon,
                distance_m,
                headshot,
            }
        }),
        kill().prop_map(|(attacker, victim, weapon, distance_m, headshot)| {
            TelemetryEventKind::PlayerKilled {
                attacker,
                victim,
                weapon,
                distance_m,
                headshot,
            }
        }),
        (steam(), opt(steam()))
            .prop_map(|(player, reviver)| TelemetryEventKind::PlayerRevived { player, reviver }),
        text().prop_map(|team_key| TelemetryEventKind::TeamEliminated { team_key }),
        (steam(), opt(text())).prop_map(|(player, display_name)| {
            TelemetryEventKind::PlayerConnected {
                player,
                display_name,
            }
        }),
        steam().prop_map(|player| TelemetryEventKind::PlayerDisconnected { player }),
    ]
}

fn telemetry_event() -> impl Strategy<Value = TelemetryEvent> {
    (
        uuid_st(),
        any::<u64>(),
        unix_ms(),
        opt(text()),
        opt(any::<u32>()),
        event_kind(),
    )
        .prop_map(
            |(id, seq, occurred_at, match_key, round, kind)| TelemetryEvent {
                event_id: EventId(id),
                seq,
                occurred_at,
                match_key,
                round,
                kind,
            },
        )
}

fn highlight_kind() -> impl Strategy<Value = HighlightKind> {
    prop_oneof![
        Just(HighlightKind::Kill),
        any::<u32>().prop_map(|count| HighlightKind::MultiKill { count }),
        any::<u32>().prop_map(|count| HighlightKind::KillStreak { count }),
        any::<u32>().prop_map(|opponents| HighlightKind::Clutch { opponents }),
        any::<u32>().prop_map(|team_size| HighlightKind::TeamWipe { team_size }),
        Just(HighlightKind::RoundWin),
        Just(HighlightKind::MatchWin),
        Just(HighlightKind::Headshot),
        finite_f32().prop_map(|distance_m| HighlightKind::LongShot { distance_m }),
        Just(HighlightKind::Manual),
    ]
}

fn highlight() -> impl Strategy<Value = Highlight> {
    (
        uuid_st(),
        steam(),
        proptest::collection::vec(highlight_kind(), 0..4),
        0.0f32..=100.0,
        (unix_ms(), 1i64..=3_600_000),
        unix_ms(),
        proptest::collection::vec(uuid_st(), 0..5),
        (opt(uuid_st()), opt(any::<u32>())),
        prop_oneof![
            any::<bool>().prop_map(|verified| HighlightSource::Telemetry { verified }),
            Just(HighlightSource::Manual)
        ],
        text(),
    )
        .prop_map(
            |(id, player, kinds, score, (s, e), peak_ms, ev, (m, round), source, title)| {
                Highlight {
                    id: HighlightId(id),
                    player,
                    kinds,
                    score,
                    window: TimeWindow {
                        start_ms: s,
                        end_ms: s + e,
                    },
                    peak_ms,
                    event_ids: ev.into_iter().map(EventId).collect(),
                    match_id: m.map(MatchId),
                    round,
                    source,
                    title,
                }
            },
        )
}

fn upload_status() -> impl Strategy<Value = UploadStatus> {
    prop_oneof![
        Just(UploadStatus::NotUploaded),
        Just(UploadStatus::Queued),
        (any::<u64>(), any::<u64>()).prop_map(|(a, b)| UploadStatus::Uploading {
            bytes_sent: a,
            bytes_total: b
        }),
        Just(UploadStatus::Paused),
        unix_ms().prop_map(|uploaded_at| UploadStatus::Uploaded { uploaded_at }),
        (text(), any::<bool>())
            .prop_map(|(error, retryable)| UploadStatus::Failed { error, retryable }),
    ]
}

fn video_codec() -> impl Strategy<Value = VideoCodec> {
    prop_oneof![
        Just(VideoCodec::H264),
        Just(VideoCodec::Hevc),
        Just(VideoCodec::Av1)
    ]
}

fn video_info() -> impl Strategy<Value = VideoInfo> {
    (
        video_codec(),
        any::<u32>(),
        any::<u32>(),
        finite_f32(),
        any::<u32>(),
        opt(text()),
    )
        .prop_map(
            |(codec, width, height, fps, bitrate_kbps, encoder)| VideoInfo {
                codec,
                width,
                height,
                fps,
                bitrate_kbps,
                encoder,
            },
        )
}

fn audio_track() -> impl Strategy<Value = AudioTrackInfo> {
    (
        any::<u32>(),
        prop_oneof![
            Just(AudioRole::Mix),
            Just(AudioRole::Game),
            Just(AudioRole::Voice),
            Just(AudioRole::Microphone)
        ],
        prop_oneof![Just(AudioCodec::Aac), Just(AudioCodec::Opus)],
        any::<u32>(),
        any::<u16>(),
        any::<u32>(),
        // Readers canonicalise `sources` (ordered, deduplicated), so generate canonical lists.
        opt(proptest::sample::subsequence(
            AudioRole::SOURCES.to_vec(),
            0..=3,
        )),
    )
        .prop_map(
            |(index, role, codec, sample_rate, channels, bitrate_kbps, sources)| AudioTrackInfo {
                index,
                role,
                codec,
                sample_rate,
                channels,
                bitrate_kbps,
                sources,
            },
        )
}

fn match_context() -> impl Strategy<Value = MatchContext> {
    (
        uuid_st(),
        opt(uuid_st()),
        opt(text()),
        team_format(),
        region(),
        opt(any::<u32>()),
        proptest::collection::vec(text(), 0..3),
        opt(text()),
    )
        .prop_map(
            |(m, t, tournament_name, format, region, round, teams, map)| MatchContext {
                match_id: MatchId(m),
                tournament_id: t.map(TournamentId),
                tournament_name,
                format,
                region,
                round,
                teams,
                map,
            },
        )
}

fn clip_metadata() -> impl Strategy<Value = ClipMetadata> {
    (
        (uuid_st(), opt(uuid_st()), unix_ms(), text(), any::<u64>()),
        (
            video_info(),
            proptest::collection::vec(audio_track(), 0..4),
            any::<u64>(),
            opt("[0-9a-f]{64}"),
        ),
        (
            opt(highlight()),
            opt(match_context()),
            opt(text()),
            upload_status(),
            any::<bool>(),
            proptest::collection::vec(text(), 0..3),
        ),
    )
        .prop_map(
            |(
                (id, owner, created_at, title, duration_ms),
                (video, audio_tracks, size_bytes, sha256),
                (highlight, match_context, local_path, upload, favorite, tags),
            )| {
                ClipMetadata {
                    id: ClipId(id),
                    owner: owner.map(UserId),
                    created_at,
                    title,
                    duration_ms,
                    video,
                    audio_tracks,
                    size_bytes,
                    sha256,
                    highlight,
                    match_context,
                    local_path,
                    upload,
                    favorite,
                    tags,
                }
            },
        )
}

fn recorder_error() -> impl Strategy<Value = RecorderError> {
    (
        prop_oneof![
            Just(RecorderErrorCode::InvalidRequest),
            Just(RecorderErrorCode::NotBuffering),
            Just(RecorderErrorCode::RangeNotBuffered),
            Just(RecorderErrorCode::EncoderUnavailable),
            Just(RecorderErrorCode::CaptureUnavailable),
            Just(RecorderErrorCode::AudioDeviceLost),
            Just(RecorderErrorCode::Io),
            Just(RecorderErrorCode::DeviceRemoved),
            Just(RecorderErrorCode::Internal)
        ],
        text(),
        any::<bool>(),
    )
        .prop_map(|(code, message, recoverable)| RecorderError {
            code,
            message,
            recoverable,
        })
}

fn recorder_status() -> impl Strategy<Value = RecorderStatus> {
    (
        prop_oneof![
            Just(RecorderState::Idle),
            Just(RecorderState::WaitingForTarget),
            Just(RecorderState::Buffering),
            Just(RecorderState::Error)
        ],
        opt(text()),
        (any::<u32>(), any::<u32>(), finite_f32()),
        (any::<u64>(), any::<u64>(), any::<u64>(), any::<u64>()),
        opt(text()),
        opt(prop_oneof![
            Just(GameAudioMode::ProcessLoopback),
            Just(GameAudioMode::SystemLoopback),
            Just(GameAudioMode::Unavailable),
            Just(GameAudioMode::Unknown)
        ]),
    )
        .prop_map(
            |(state, encoder, (w, h, fps), (d, bm, bb, lat), target, game_audio_mode)| {
                RecorderStatus {
                    state,
                    encoder,
                    capture_width: w,
                    capture_height: h,
                    fps_actual: fps,
                    frames_dropped: d,
                    buffered_ms: bm,
                    buffered_bytes: bb,
                    encode_latency_us: lat,
                    target_process: target,
                    audio: vec![],
                    game_audio_mode,
                    encode_latency_histogram: None,
                }
            },
        )
}

fn rate_control() -> impl Strategy<Value = RateControl> {
    prop_oneof![
        any::<u32>().prop_map(|kbps| RateControl::Cbr { kbps }),
        (any::<u32>(), any::<u32>()).prop_map(|(target_kbps, max_kbps)| RateControl::Vbr {
            target_kbps,
            max_kbps
        }),
        any::<u8>().prop_map(|qp| RateControl::Cqp { qp }),
    ]
}

fn video_settings() -> impl Strategy<Value = VideoSettings> {
    (
        any::<u32>(),
        prop_oneof![
            Just(Resolution::Native),
            (any::<u32>(), any::<u32>())
                .prop_map(|(width, height)| Resolution::Fit { width, height })
        ],
        video_codec(),
        prop_oneof![
            Just(EncoderPreference::Auto),
            Just(EncoderPreference::Nvidia),
            Just(EncoderPreference::Amd),
            Just(EncoderPreference::Intel),
            Just(EncoderPreference::Software)
        ],
        rate_control(),
        any::<u32>(),
        prop_oneof![
            text().prop_map(|exe_name| CaptureTarget::GameWindow { exe_name }),
            any::<u32>().prop_map(|index| CaptureTarget::Monitor { index })
        ],
        any::<bool>(),
    )
        .prop_map(
            |(
                fps,
                resolution,
                codec,
                encoder,
                rate_control,
                keyframe_interval_ms,
                capture_target,
                capture_cursor,
            )| {
                VideoSettings {
                    fps,
                    resolution,
                    codec,
                    encoder,
                    rate_control,
                    keyframe_interval_ms,
                    capture_target,
                    capture_cursor,
                }
            },
        )
}

fn audio_source() -> impl Strategy<Value = AudioSourceSettings> {
    (any::<bool>(), 0.0f32..=2.0, opt(text())).prop_map(|(enabled, volume, device_id)| {
        AudioSourceSettings {
            enabled,
            volume,
            device_id,
        }
    })
}

fn app_settings() -> impl Strategy<Value = AppSettings> {
    (
        video_settings(),
        (
            audio_source(),
            audio_source(),
            audio_source(),
            proptest::collection::vec(text(), 0..3),
            any::<bool>(),
            any::<bool>(),
            any::<u32>(),
            any::<u32>(),
            any::<bool>(),
        ),
        (any::<bool>(), any::<u32>(), any::<u32>()),
        (
            any::<bool>(),
            0.0f32..=100.0,
            any::<u32>(),
            any::<u32>(),
            any::<u32>(),
            opt(text()),
        ),
        (
            any::<bool>(),
            any::<u32>(),
            any::<bool>(),
            any::<u32>(),
            any::<bool>(),
        ),
        (text(), text()),
        (any::<bool>(), any::<bool>()),
    )
        .prop_map(
            |(
                video,
                (
                    game,
                    voice,
                    microphone,
                    voice_process_names,
                    separate_tracks,
                    include_voice_in_mix,
                    sample_rate,
                    bitrate_kbps,
                    allow_system_loopback_fallback,
                ),
                (re, bs, mm),
                (ac, ms, pre, post, man, od),
                (au, mu, tm, im, uv),
                (sc, tb),
                (lo, sm),
            )| AppSettings {
                video,
                audio: AudioSettings {
                    game,
                    voice,
                    voice_process_names,
                    microphone,
                    separate_tracks,
                    include_voice_in_mix,
                    sample_rate,
                    bitrate_kbps,
                    allow_system_loopback_fallback,
                },
                replay: ReplaySettings {
                    enabled: re,
                    buffer_seconds: bs,
                    max_memory_mb: mm,
                },
                clips: ClipSettings {
                    auto_clip: ac,
                    min_score: ms,
                    pre_roll_ms: pre,
                    post_roll_ms: post,
                    manual_clip_seconds: man,
                    output_dir: od,
                },
                upload: UploadSettings {
                    auto_upload: au,
                    max_upload_kbps: mu,
                    throttle_during_match: tm,
                    in_match_max_upload_kbps: im,
                    upload_voice_tracks: uv,
                },
                hotkeys: HotkeySettings {
                    save_clip: sc,
                    toggle_buffer: tb,
                },
                launch_on_startup: lo,
                start_minimized: sm,
            },
        )
}

fn live_match() -> impl Strategy<Value = LiveMatch> {
    (
        uuid_st(),
        team_format(),
        region(),
        opt(text()),
        proptest::collection::vec(
            (
                text(),
                text(),
                any::<u32>(),
                opt(any::<u32>()),
                any::<u32>(),
            )
                .prop_map(|(team_key, name, score, alive, size)| LiveTeam {
                    team_key,
                    name,
                    score,
                    alive,
                    size,
                }),
            0..3,
        ),
        opt(any::<u32>()),
        unix_ms(),
        opt(text()),
        opt(text()),
    )
        .prop_map(
            |(m, format, region, tournament_name, teams, round, started_at, own_team_key, map)| {
                LiveMatch {
                    match_id: MatchId(m),
                    format,
                    region,
                    tournament_name,
                    teams,
                    round,
                    started_at,
                    own_team_key,
                    map,
                }
            },
        )
}

fn recorder_command() -> impl Strategy<Value = RecorderCommand> {
    prop_oneof![
        Just(RecorderCommand::Ping),
        (video_settings(), app_settings()).prop_map(|(video, s)| RecorderCommand::Configure {
            config: RecorderConfig {
                video,
                audio: s.audio,
                replay: s.replay
            }
        }),
        Just(RecorderCommand::StartBuffer),
        Just(RecorderCommand::StopBuffer),
        (uuid_st(), any::<i64>(), any::<i64>(), text()).prop_map(
            |(id, start_us, end_us, output_path)| {
                RecorderCommand::SaveClip {
                    request: SaveClipRequest {
                        clip_id: ClipId(id),
                        start_us,
                        end_us,
                        output_path,
                    },
                }
            }
        ),
        Just(RecorderCommand::GetStatus),
        Just(RecorderCommand::GetClock),
        Just(RecorderCommand::Shutdown),
    ]
}

fn recorder_event() -> impl Strategy<Value = RecorderEvent> {
    prop_oneof![
        any::<u64>().prop_map(|request_id| RecorderEvent::Ack { request_id }),
        (any::<u64>(), recorder_error())
            .prop_map(|(request_id, error)| RecorderEvent::Nack { request_id, error }),
        any::<u64>().prop_map(|request_id| RecorderEvent::Pong { request_id }),
        (opt(any::<u64>()), recorder_status())
            .prop_map(|(request_id, status)| RecorderEvent::Status { request_id, status }),
        (any::<u64>(), unix_ms(), any::<i64>()).prop_map(|(request_id, unix_ms, capture_us)| {
            RecorderEvent::Clock {
                request_id,
                unix_ms,
                capture_us,
            }
        }),
        (
            uuid_st(),
            text(),
            (any::<i64>(), any::<i64>(), any::<u64>(), any::<u64>()),
            video_info(),
            proptest::collection::vec(audio_track(), 0..3)
        )
            .prop_map(
                |(id, path, (start_us, end_us, duration_ms, size_bytes), video, audio_tracks)| {
                    RecorderEvent::ClipSaved {
                        clip_id: ClipId(id),
                        path,
                        start_us,
                        end_us,
                        duration_ms,
                        size_bytes,
                        video,
                        audio_tracks,
                    }
                }
            ),
        (uuid_st(), recorder_error()).prop_map(|(id, error)| RecorderEvent::ClipFailed {
            clip_id: ClipId(id),
            error
        }),
        recorder_error().prop_map(|error| RecorderEvent::Error { error }),
    ]
}

fn server_message() -> impl Strategy<Value = ServerMessage> {
    prop_oneof![
        (any::<u32>(), unix_ms()).prop_map(|(protocol, server_time_ms)| ServerMessage::Hello {
            protocol,
            server_time_ms
        }),
        (unix_ms(), unix_ms()).prop_map(|(client_time_ms, server_time_ms)| ServerMessage::Pong {
            client_time_ms,
            server_time_ms
        }),
        live_match().prop_map(|live| ServerMessage::MatchUpdate { live }),
        (uuid_st(), opt(text())).prop_map(|(m, winner_team_key)| ServerMessage::MatchEnded {
            match_id: MatchId(m),
            winner_team_key
        }),
        (uuid_st(), any::<u32>(), opt(text())).prop_map(|(m, round, winner_team_key)| {
            ServerMessage::RoundEnded {
                match_id: MatchId(m),
                round,
                winner_team_key,
            }
        }),
        highlight().prop_map(|highlight| ServerMessage::HighlightDetected { highlight }),
        (uuid_st(), text(), unix_ms()).prop_map(|(e, text, occurred_at)| {
            ServerMessage::FeedEvent {
                event_id: EventId(e),
                text,
                occurred_at,
            }
        }),
        (uuid_st(), text()).prop_map(|(c, reason)| ServerMessage::ClipQuarantined {
            clip_id: ClipId(c),
            reason,
        }),
    ]
}

fn sha256_verification() -> impl Strategy<Value = Sha256Verification> {
    prop_oneof![
        Just(Sha256Verification::Pending),
        Just(Sha256Verification::Verified),
        Just(Sha256Verification::Mismatch),
        Just(Sha256Verification::Error),
        Just(Sha256Verification::Unknown),
    ]
}

/// F-27: admin queue rows with the additive `sha256_verification` / `quarantined_at`.
fn admin_clip_item() -> impl Strategy<Value = AdminClipItem> {
    (
        clip_metadata(),
        steam(),
        text(),
        any::<bool>(),
        opt(text()),
        sha256_verification(),
        opt(unix_ms()),
    )
        .prop_map(
            |(clip, owner_steam_id, owner_display_name, verified, note, sha, quarantined_at)| {
                AdminClipItem {
                    clip,
                    owner_steam_id,
                    owner_display_name,
                    verified,
                    review_status: ReviewStatus::Pending,
                    review_note: note,
                    assigned_editor: None,
                    tournament_name: None,
                    thumbnail_url: None,
                    assigned_editor_name: None,
                    sha256_verification: sha,
                    quarantined_at,
                    contains_private_audio: false,
                    file_audio_check: None,
                }
            },
        )
}

// ------------------------------------------------------------------ properties

proptest! {
    #![proptest_config(ProptestConfig { cases: 256, ..ProptestConfig::default() })]

    #[test]
    fn steam_id_round_trips_and_is_always_a_json_string(n in any::<u64>()) {
        let id = SteamId(n);
        let json = serde_json::to_string(&id).unwrap();
        prop_assert_eq!(&json, &format!("\"{n}\""));
        // ADR-0011 (C-7/C-8): only individual-account ids are accepted, as string or number.
        let ok = (SteamId::MIN_INDIVIDUAL..=SteamId::MAX_INDIVIDUAL).contains(&n);
        prop_assert_eq!(serde_json::from_str::<SteamId>(&json).ok(), ok.then_some(id));
        prop_assert_eq!(serde_json::from_str::<SteamId>(&n.to_string()).ok(), ok.then_some(id));
    }

    #[test]
    fn individual_steam_ids_round_trip(id in steam()) {
        let json = serde_json::to_string(&id).unwrap();
        prop_assert_eq!(serde_json::from_str::<SteamId>(&json).unwrap(), id);
        prop_assert_eq!(serde_json::from_str::<SteamId>(&id.0.to_string()).unwrap(), id);
    }

    #[test]
    fn typed_ids_round_trip_as_plain_uuid_strings(u in uuid_st()) {
        let json = serde_json::to_string(&ClipId(u)).unwrap();
        prop_assert_eq!(&json, &format!("\"{u}\""));
        prop_assert_eq!(serde_json::from_str::<ClipId>(&json).unwrap(), ClipId(u));
        prop_assert_eq!(&ClipId(u).to_string(), &u.to_string());
        prop_assert_eq!(&ClipId(u).to_string().parse::<ClipId>().unwrap(), &ClipId(u));
    }

    #[test]
    fn telemetry_event_round_trips(e in telemetry_event()) { assert_round_trips(&e)?; }

    #[test]
    fn telemetry_batch_round_trips(
        server in uuid_st(),
        version in text(),
        events in proptest::collection::vec(telemetry_event(), 0..6),
    ) {
        assert_round_trips(&TelemetryBatch { protocol: 1, server_id: ServerId(server), plugin_version: version, events })?;
    }

    #[test]
    fn telemetry_event_kind_wire_tag_is_snake_case(k in event_kind()) {
        let v = serde_json::to_value(&k).unwrap();
        let tag = v["type"].as_str().unwrap();
        prop_assert!(tag.chars().all(|c| c.is_ascii_lowercase() || c == '_'));
        // SteamID-typed fields are always strings
        for key in ["attacker", "victim", "player", "reviver"] {
            if let Some(x) = v.get(key) {
                prop_assert!(x.is_string() || x.is_null(), "{key} is {x}");
            }
        }
    }

    #[test]
    fn highlight_round_trips(h in highlight()) { assert_round_trips(&h)?; }

    #[test]
    fn highlight_kind_round_trips(k in highlight_kind()) { assert_round_trips(&k)?; }

    #[test]
    fn upload_status_round_trips(u in upload_status()) { assert_round_trips(&u)?; }

    #[test]
    fn clip_metadata_round_trips(c in clip_metadata()) { assert_round_trips(&c)?; }

    #[test]
    fn admin_clip_item_round_trips(i in admin_clip_item()) { assert_round_trips(&i)?; }

    #[test]
    fn recorder_request_round_trips(id in any::<u64>(), command in recorder_command()) {
        assert_round_trips(&RecorderRequest { request_id: id, command })?;
    }

    #[test]
    fn recorder_event_round_trips(e in recorder_event()) { assert_round_trips(&e)?; }

    #[test]
    fn server_message_round_trips(m in server_message()) { assert_round_trips(&m)?; }

    #[test]
    fn client_message_round_trips(t in unix_ms(), id in uuid_st(), saved in any::<bool>(), ping in any::<bool>()) {
        let m = if ping {
            ClientMessage::Ping { client_time_ms: t }
        } else {
            ClientMessage::HighlightAck { highlight_id: HighlightId(id), saved }
        };
        assert_round_trips(&m)?;
    }

    #[test]
    fn app_settings_round_trip(s in app_settings()) { assert_round_trips(&s)?; }

    #[test]
    fn api_types_round_trip(
        access in text(), exp in unix_ms(), refresh in text(),
        parts in proptest::collection::vec((any::<u32>(), text()), 0..5),
        steam_id in steam(), user in uuid_st(),
        roles in proptest::collection::vec(prop_oneof![Just(Role::Player), Just(Role::Editor), Just(Role::Admin)], 0..3),
        which in 0u8..4,
    ) {
        let tokens = TokenPair { access_token: access, access_expires_at: exp, refresh_token: refresh };
        let r = match which {
            0 => DeviceTokenResponse::Pending,
            1 => DeviceTokenResponse::Expired,
            2 => DeviceTokenResponse::Denied,
            _ => DeviceTokenResponse::Complete { tokens: tokens.clone() },
        };
        assert_round_trips(&r)?;
        assert_round_trips(&tokens)?;
        let completed: Vec<CompletedPart> = parts.into_iter().map(|(part_number, etag)| CompletedPart { part_number, etag }).collect();
        assert_round_trips(&CreateUploadResponse {
            upload_id: UploadId(user), clip_id: ClipId(user), part_size: 1, part_count: completed.len() as u32, completed_parts: completed,
        })?;
        assert_round_trips(&Me { user_id: UserId(user), steam_id, display_name: "x".into(), avatar_url: None, roles, csl_account: None })?;
        assert_round_trips(&Page { items: vec![steam_id], next_cursor: Some("c".into()) })?;
    }

    // -------- time

    #[test]
    fn clock_mapping_round_trips_unix_ms_exactly(
        anchor in -1_000_000_000_000_000i64..1_000_000_000_000_000,
        cap_anchor in -1_000_000_000_000_000i64..1_000_000_000_000_000,
        off in -86_400_000i64..86_400_000,
        t in -1_000_000_000_000_000i64..1_000_000_000_000_000,
    ) {
        let m = ClockMapping { unix_anchor_ms: anchor, capture_anchor_us: cap_anchor, server_offset_ms: off, server_offset_uncertainty_ms: 0 };
        // ms -> us -> ms is lossless (us are always whole milliseconds here)
        let cap = m.local_unix_to_capture(t);
        prop_assert_eq!(m.capture_to_local_unix(cap), t);
        // a server timestamp exactly `off` ahead of local time lands on the same capture instant
        prop_assert_eq!(m.server_unix_to_capture(t + off), cap);
        // monotonic
        prop_assert!(m.local_unix_to_capture(t + 1) > cap);
        assert_round_trips(&m)?;
    }

    #[test]
    fn capture_to_unix_floors_sub_millisecond_values(us in -1_000_000_000_000_000i64..1_000_000_000_000_000) {
        let m = ClockMapping { unix_anchor_ms: 0, capture_anchor_us: 0, server_offset_ms: 0, server_offset_uncertainty_ms: 0 };
        let ms = m.capture_to_local_unix(us);
        prop_assert!(ms * 1000 <= us && us < (ms + 1) * 1000, "ms={ms} us={us}");
    }

    #[test]
    fn time_window_overlap_is_symmetric_and_consistent(a in -1_000_000i64..1_000_000, la in 0i64..10_000, b in -1_000_000i64..1_000_000, lb in 0i64..10_000) {
        let w1 = TimeWindow { start_ms: a, end_ms: a + la };
        let w2 = TimeWindow { start_ms: b, end_ms: b + lb };
        prop_assert_eq!(w1.overlaps(&w2), w2.overlaps(&w1));
        prop_assert_eq!(w1.duration_ms(), la);
        // an empty window overlaps nothing, not even itself
        if la == 0 { prop_assert!(!w1.overlaps(&w1)); } else { prop_assert!(w1.overlaps(&w1)); }
        // touching windows do not overlap
        let touching = TimeWindow { start_ms: w1.end_ms, end_ms: w1.end_ms + 5 };
        prop_assert!(!w1.overlaps(&touching), "touching windows must not overlap");
    }
}
