//! Contract stability: golden JSON fixtures for every public wire type in `csl-contracts`.
//!
//! * Any change to a wire name/shape fails `golden_fixtures_are_stable`.
//! * Every enum variant is covered (exhaustive `match`es below stop compiling when a variant is
//!   added without updating this file).
//! * SteamIDs are strings everywhere; no JSON integer exceeds the JS safe range.
//!
//! Intentional, ADR-approved change: `UPDATE_FIXTURES=1 cargo test -p csl-integration-tests
//! --test contract_fixtures` rewrites the fixtures; review the diff like code.

use csl_contracts::api::{
    AdminClipItem, ApiErrorCode, DeviceTokenResponse, Role, Sha256Verification,
};
use csl_contracts::clip::{AudioCodec, AudioRole, UploadStatus, VideoCodec};
use csl_contracts::desktop::{AudioDeviceInfo, AudioDeviceKind, EncoderInfo, EncoderVendor};
use csl_contracts::highlight::{HighlightKind, HighlightSource};
use csl_contracts::realtime::{ClientMessage, GoodbyeReason, ServerMessage};
use csl_contracts::recorder::{
    GameAudioMode, RecorderCommand, RecorderErrorCode, RecorderEvent, RecorderState,
};
use csl_contracts::settings::{CaptureTarget, EncoderPreference, RateControl, Resolution};
use csl_contracts::telemetry::{Region, TeamFormat, TelemetryEvent, TelemetryEventKind};
use csl_integration_tests::contract_cases::{Case, all_cases};
use csl_integration_tests::harness::contract_fixture_dir;
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

fn updating() -> bool {
    std::env::var("UPDATE_FIXTURES").is_ok_and(|v| v == "1")
}

fn fixture_path(name: &str) -> PathBuf {
    contract_fixture_dir().join(format!("{name}.json"))
}

fn list_fixture_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            list_fixture_files(&p, out);
        } else if p.extension().is_some_and(|x| x == "json") {
            out.push(p);
        }
    }
}

fn existing_names() -> BTreeSet<String> {
    let root = contract_fixture_dir();
    let mut files = Vec::new();
    list_fixture_files(&root, &mut files);
    files
        .into_iter()
        .map(|p| {
            p.strip_prefix(&root)
                .unwrap()
                .with_extension("")
                .to_string_lossy()
                .replace('\\', "/")
        })
        .collect()
}

fn read_fixture(name: &str) -> Value {
    let p = fixture_path(name);
    let text = fs::read_to_string(&p).unwrap_or_else(|e| {
        panic!(
            "missing fixture {} ({e}); run with UPDATE_FIXTURES=1 if this type is new",
            p.display()
        )
    });
    serde_json::from_str(&text)
        .unwrap_or_else(|e| panic!("fixture {} is not JSON: {e}", p.display()))
}

#[test]
fn case_names_are_unique_and_well_formed() {
    let mut seen = BTreeSet::new();
    for c in all_cases() {
        assert!(seen.insert(c.name.clone()), "duplicate case {}", c.name);
        assert!(
            c.name
                .chars()
                .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '_' || ch == '/'),
            "bad case name {}",
            c.name
        );
    }
}

#[test]
fn golden_fixtures_are_stable() {
    let cases = all_cases();
    if updating() {
        let wanted: BTreeSet<String> = cases.iter().map(|c| c.name.clone()).collect();
        for c in &cases {
            let p = fixture_path(&c.name);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            let mut text = serde_json::to_string_pretty(&c.sample).unwrap();
            text.push('\n');
            fs::write(&p, text).unwrap();
        }
        for stale in existing_names().difference(&wanted) {
            fs::remove_file(fixture_path(stale)).unwrap();
        }
        return;
    }
    let mut failures = Vec::new();
    for Case {
        name,
        sample,
        check,
    } in &cases
    {
        let fixture = read_fixture(name);
        if &fixture != sample {
            failures.push(format!(
                "{name}: serializing the Rust sample no longer produces the golden fixture\n  golden: {fixture}\n  actual: {sample}"
            ));
            continue;
        }
        if let Err(e) = check(&fixture) {
            failures.push(e);
        }
    }
    assert!(
        failures.is_empty(),
        "{} contract fixture(s) changed (wire break?):\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[test]
fn no_orphan_fixture_files() {
    let wanted: BTreeSet<String> = all_cases().into_iter().map(|c| c.name).collect();
    let have = existing_names();
    let orphans: Vec<_> = have.difference(&wanted).collect();
    let missing: Vec<_> = wanted.difference(&have).collect();
    assert!(orphans.is_empty(), "fixtures without a case: {orphans:?}");
    assert!(missing.is_empty(), "cases without a fixture: {missing:?}");
}

// ------------------------------------------------------------------ variant coverage

/// Parse every fixture under `prefix` with `f`, collecting the variant names that appear.
fn covered<T: DeserializeOwned, N: Ord>(prefix: &str, name: impl Fn(&T) -> N) -> BTreeSet<N> {
    let mut out = BTreeSet::new();
    for n in existing_names()
        .into_iter()
        .filter(|n| n.starts_with(prefix))
    {
        if let Ok(v) = serde_json::from_value::<T>(read_fixture(&n)) {
            out.insert(name(&v));
        }
    }
    out
}

fn set<const N: usize>(names: [&'static str; N]) -> BTreeSet<&'static str> {
    names.into_iter().collect()
}

#[test]
fn every_telemetry_event_kind_has_a_fixture() {
    fn n(k: &TelemetryEventKind) -> &'static str {
        match k {
            TelemetryEventKind::MatchStarted { .. } => "match_started",
            TelemetryEventKind::MatchEnded { .. } => "match_ended",
            TelemetryEventKind::RoundStarted { .. } => "round_started",
            TelemetryEventKind::RoundEnded { .. } => "round_ended",
            TelemetryEventKind::PlayerDowned { .. } => "player_downed",
            TelemetryEventKind::PlayerKilled { .. } => "player_killed",
            TelemetryEventKind::PlayerRevived { .. } => "player_revived",
            TelemetryEventKind::TeamEliminated { .. } => "team_eliminated",
            TelemetryEventKind::PlayerConnected { .. } => "player_connected",
            TelemetryEventKind::PlayerDisconnected { .. } => "player_disconnected",
            TelemetryEventKind::Unknown => "unknown",
        }
    }
    let got = covered::<TelemetryEvent, _>("telemetry/event_", |e| n(&e.kind));
    assert_eq!(
        got,
        set([
            "match_started",
            "match_ended",
            "round_started",
            "round_ended",
            "player_downed",
            "player_killed",
            "player_revived",
            "team_eliminated",
            "player_connected",
            "player_disconnected",
            "unknown"
        ])
    );
}

#[test]
fn every_highlight_kind_and_source_has_a_fixture() {
    fn k(k: &HighlightKind) -> &'static str {
        match k {
            HighlightKind::Kill => "kill",
            HighlightKind::MultiKill { .. } => "multi_kill",
            HighlightKind::KillStreak { .. } => "kill_streak",
            HighlightKind::Clutch { .. } => "clutch",
            HighlightKind::TeamWipe { .. } => "team_wipe",
            HighlightKind::RoundWin => "round_win",
            HighlightKind::MatchWin => "match_win",
            HighlightKind::Headshot => "headshot",
            HighlightKind::LongShot { .. } => "long_shot",
            HighlightKind::Manual => "manual",
            HighlightKind::Unknown => "unknown",
        }
    }
    assert_eq!(
        covered::<HighlightKind, _>("highlight/kind_", k),
        set([
            "kill",
            "multi_kill",
            "kill_streak",
            "clutch",
            "team_wipe",
            "round_win",
            "match_win",
            "headshot",
            "long_shot",
            "manual",
            "unknown"
        ])
    );
    let s = |s: &HighlightSource| match s {
        HighlightSource::Telemetry { verified: true } => "telemetry_verified",
        HighlightSource::Telemetry { verified: false } => "telemetry_unverified",
        HighlightSource::Manual => "manual",
    };
    assert_eq!(
        covered::<HighlightSource, _>("highlight/source_", s),
        set(["telemetry_verified", "telemetry_unverified", "manual"])
    );
}

#[test]
fn every_recorder_message_has_a_fixture() {
    fn c(c: &RecorderCommand) -> &'static str {
        match c {
            RecorderCommand::Ping => "ping",
            RecorderCommand::Configure { .. } => "configure",
            RecorderCommand::StartBuffer => "start_buffer",
            RecorderCommand::StopBuffer => "stop_buffer",
            RecorderCommand::SaveClip { .. } => "save_clip",
            RecorderCommand::GetStatus => "get_status",
            RecorderCommand::GetClock => "get_clock",
            RecorderCommand::Shutdown => "shutdown",
        }
    }
    assert_eq!(
        covered::<RecorderCommand, _>("recorder/command_", c),
        set([
            "ping",
            "configure",
            "start_buffer",
            "stop_buffer",
            "save_clip",
            "get_status",
            "get_clock",
            "shutdown"
        ])
    );
    fn e(e: &RecorderEvent) -> &'static str {
        match e {
            RecorderEvent::Hello { .. } => "hello",
            RecorderEvent::Ack { .. } => "ack",
            RecorderEvent::Nack { .. } => "nack",
            RecorderEvent::Pong { .. } => "pong",
            RecorderEvent::Status { .. } => "status",
            RecorderEvent::Clock { .. } => "clock",
            RecorderEvent::ClipSaved { .. } => "clip_saved",
            RecorderEvent::ClipFailed { .. } => "clip_failed",
            RecorderEvent::Error { .. } => "error",
        }
    }
    assert_eq!(
        covered::<RecorderEvent, _>("recorder/event_", e),
        set([
            "hello",
            "ack",
            "nack",
            "pong",
            "status",
            "clock",
            "clip_saved",
            "clip_failed",
            "error"
        ])
    );
    fn code(c: &RecorderErrorCode) -> &'static str {
        match c {
            RecorderErrorCode::InvalidRequest => "invalid_request",
            RecorderErrorCode::NotBuffering => "not_buffering",
            RecorderErrorCode::RangeNotBuffered => "range_not_buffered",
            RecorderErrorCode::EncoderUnavailable => "encoder_unavailable",
            RecorderErrorCode::CaptureUnavailable => "capture_unavailable",
            RecorderErrorCode::AudioDeviceLost => "audio_device_lost",
            RecorderErrorCode::Io => "io",
            RecorderErrorCode::DeviceRemoved => "device_removed",
            RecorderErrorCode::Internal => "internal",
        }
    }
    assert_eq!(
        covered::<RecorderErrorCode, _>("recorder/error_code_", code).len(),
        9
    );
    fn st(s: &RecorderState) -> &'static str {
        match s {
            RecorderState::Idle => "idle",
            RecorderState::WaitingForTarget => "waiting_for_target",
            RecorderState::Buffering => "buffering",
            RecorderState::Error => "error",
        }
    }
    assert_eq!(covered::<RecorderState, _>("recorder/state_", st).len(), 4);
    // SEC-301
    fn gam(m: &GameAudioMode) -> &'static str {
        match m {
            GameAudioMode::ProcessLoopback => "process_loopback",
            GameAudioMode::SystemLoopback => "system_loopback",
            GameAudioMode::Unavailable => "unavailable",
            GameAudioMode::Unknown => "unknown",
        }
    }
    assert_eq!(
        covered::<GameAudioMode, _>("recorder/game_audio_mode_", gam).len(),
        4
    );
}

#[test]
fn every_realtime_message_has_a_fixture() {
    fn cm(m: &ClientMessage) -> &'static str {
        match m {
            ClientMessage::Ping { .. } => "ping",
            ClientMessage::HighlightAck { .. } => "highlight_ack",
            ClientMessage::Unknown => "unknown",
        }
    }
    assert_eq!(
        covered::<ClientMessage, _>("realtime/client_", cm),
        set(["ping", "highlight_ack", "unknown"])
    );
    fn sm(m: &ServerMessage) -> &'static str {
        match m {
            ServerMessage::Hello { .. } => "hello",
            ServerMessage::Pong { .. } => "pong",
            ServerMessage::MatchUpdate { .. } => "match_update",
            ServerMessage::MatchEnded { .. } => "match_ended",
            ServerMessage::RoundEnded { .. } => "round_ended",
            ServerMessage::HighlightDetected { .. } => "highlight_detected",
            ServerMessage::FeedEvent { .. } => "feed_event",
            ServerMessage::Error { .. } => "error",
            ServerMessage::Goodbye { .. } => "goodbye",
            ServerMessage::ClipQuarantined { .. } => "clip_quarantined",
            ServerMessage::Unknown => "unknown",
        }
    }
    assert_eq!(
        covered::<ServerMessage, _>("realtime/server_", sm),
        set([
            "hello",
            "pong",
            "match_update",
            "match_ended",
            "round_ended",
            "highlight_detected",
            "feed_event",
            "error",
            "goodbye",
            "clip_quarantined",
            "unknown"
        ])
    );
    fn gr(r: &GoodbyeReason) -> &'static str {
        match r {
            GoodbyeReason::SessionRevoked => "session_revoked",
            GoodbyeReason::TokenExpired => "token_expired",
            GoodbyeReason::IdleTimeout => "idle_timeout",
            GoodbyeReason::ProtocolViolation => "protocol_violation",
            GoodbyeReason::ServerShutdown => "server_shutdown",
            GoodbyeReason::Other => "other",
        }
    }
    let reasons = covered::<ServerMessage, _>("realtime/server_goodbye_", |m| match m {
        ServerMessage::Goodbye { reason } => gr(reason),
        _ => "not_goodbye",
    });
    assert_eq!(reasons.len(), 6, "{reasons:?}");
    assert!(!reasons.contains("not_goodbye"));
}

#[test]
fn every_clip_api_and_settings_variant_has_a_fixture() {
    let u = |u: &UploadStatus| match u {
        UploadStatus::NotUploaded => "not_uploaded",
        UploadStatus::Queued => "queued",
        UploadStatus::Uploading { .. } => "uploading",
        UploadStatus::Paused => "paused",
        UploadStatus::Uploaded { .. } => "uploaded",
        UploadStatus::Failed { .. } => "failed",
    };
    assert_eq!(
        covered::<UploadStatus, _>("clip/upload_status_", u),
        set([
            "not_uploaded",
            "queued",
            "uploading",
            "paused",
            "uploaded",
            "failed"
        ])
    );
    let d = |d: &DeviceTokenResponse| match d {
        DeviceTokenResponse::Pending => "pending",
        DeviceTokenResponse::SlowDown { .. } => "slow_down",
        DeviceTokenResponse::Expired => "expired",
        DeviceTokenResponse::Denied => "denied",
        DeviceTokenResponse::Complete { .. } => "complete",
    };
    assert_eq!(
        covered::<DeviceTokenResponse, _>("api/device_token_response_", d),
        set(["pending", "slow_down", "expired", "denied", "complete"])
    );
    let ec = |c: &ApiErrorCode| match c {
        ApiErrorCode::ValidationFailed => 0,
        ApiErrorCode::Unauthorized => 1,
        ApiErrorCode::Forbidden => 2,
        ApiErrorCode::NotFound => 3,
        ApiErrorCode::Conflict => 4,
        ApiErrorCode::DuplicateClip => 5,
        ApiErrorCode::TooLarge => 6,
        ApiErrorCode::RateLimited => 7,
        ApiErrorCode::SlowDown => 8,
        ApiErrorCode::StorageError => 9,
        ApiErrorCode::Internal => 10,
        ApiErrorCode::Unknown => 11,
        ApiErrorCode::ReauthRequired => 12,
    };
    assert_eq!(covered::<ApiErrorCode, _>("api/error_code_", ec).len(), 13);
    let dk = |k: &AudioDeviceKind| match k {
        AudioDeviceKind::Input => 0,
        AudioDeviceKind::Output => 1,
    };
    assert_eq!(
        covered::<AudioDeviceInfo, _>("desktop/audio_device_info_", |d| dk(&d.kind)).len(),
        2
    );
    let ev = |v: &EncoderVendor| match v {
        EncoderVendor::Nvidia => 0,
        EncoderVendor::Amd => 1,
        EncoderVendor::Intel => 2,
        EncoderVendor::Microsoft => 3,
        EncoderVendor::Other => 4,
    };
    assert_eq!(
        covered::<EncoderInfo, _>("desktop/encoder_info_", |e| ev(&e.vendor)).len(),
        5
    );
    let r = |r: &Role| match r {
        Role::Player => "player",
        Role::Editor => "editor",
        Role::Admin => "admin",
    };
    assert_eq!(covered::<Role, _>("api/role_", r).len(), 3);
    // F-27
    let sv = |v: &Sha256Verification| match v {
        Sha256Verification::Pending => "pending",
        Sha256Verification::Verified => "verified",
        Sha256Verification::Mismatch => "mismatch",
        Sha256Verification::Error => "error",
        Sha256Verification::Unknown => "unknown",
    };
    assert_eq!(
        covered::<Sha256Verification, _>("api/sha256_verification_", sv),
        set(["pending", "verified", "mismatch", "error", "unknown"])
    );
    let q = covered::<AdminClipItem, _>("api/admin_clip_item_", |i| {
        (sv(&i.sha256_verification), i.quarantined_at.is_some())
    });
    assert!(q.contains(&("verified", false)) && q.contains(&("mismatch", true)));
    let vc = |c: &VideoCodec| match c {
        VideoCodec::H264 => 0,
        VideoCodec::Hevc => 1,
        VideoCodec::Av1 => 2,
    };
    assert_eq!(covered::<VideoCodec, _>("clip/video_codec_", vc).len(), 3);
    let ac = |c: &AudioCodec| match c {
        AudioCodec::Aac => 0,
        AudioCodec::Opus => 1,
    };
    assert_eq!(covered::<AudioCodec, _>("clip/audio_codec_", ac).len(), 2);
    let ar = |r: &AudioRole| match r {
        AudioRole::Mix => 0,
        AudioRole::Game => 1,
        AudioRole::Voice => 2,
        AudioRole::Microphone => 3,
    };
    assert_eq!(covered::<AudioRole, _>("clip/audio_role_", ar).len(), 4);
    let ep = |e: &EncoderPreference| match e {
        EncoderPreference::Auto => 0,
        EncoderPreference::Nvidia => 1,
        EncoderPreference::Amd => 2,
        EncoderPreference::Intel => 3,
        EncoderPreference::Software => 4,
    };
    assert_eq!(
        covered::<EncoderPreference, _>("settings/encoder_preference_", ep).len(),
        5
    );
    let res = |r: &Resolution| match r {
        Resolution::Native => 0,
        Resolution::Fit { .. } => 1,
    };
    assert_eq!(
        covered::<Resolution, _>("settings/resolution_", res).len(),
        2
    );
    let rc = |r: &RateControl| match r {
        RateControl::Cbr { .. } => 0,
        RateControl::Vbr { .. } => 1,
        RateControl::Cqp { .. } => 2,
    };
    assert_eq!(
        covered::<RateControl, _>("settings/rate_control_", rc).len(),
        3
    );
    let ct = |c: &CaptureTarget| match c {
        CaptureTarget::GameWindow { .. } => 0,
        CaptureTarget::Monitor { .. } => 1,
    };
    assert_eq!(
        covered::<CaptureTarget, _>("settings/capture_target_", ct).len(),
        2
    );
    let tf = |t: &TeamFormat| match t {
        TeamFormat::OneVOne => 0,
        TeamFormat::TwoVTwo => 1,
        TeamFormat::FiveVFive => 2,
        TeamFormat::EightVEight => 3,
        TeamFormat::Other => 4,
    };
    assert_eq!(
        covered::<TeamFormat, _>("telemetry/team_format_", tf).len(),
        5
    );
    let rg = |r: &Region| match r {
        Region::Na => 0,
        Region::Eu => 1,
        Region::Other => 2,
    };
    assert_eq!(covered::<Region, _>("telemetry/region_", rg).len(), 3);
}

// ------------------------------------------------------------------ SteamID / JS safety

const STEAM_KEYS: [&str; 5] = ["steam_id", "player", "attacker", "victim", "reviver"];
const MAX_JS_SAFE: u64 = (1 << 53) - 1;

/// Returns the number of SteamID-typed values inspected.
fn walk(v: &Value, path: &str, key: Option<&str>, problems: &mut Vec<String>) -> usize {
    let mut seen = 0;
    match v {
        Value::Object(m) => {
            for (k, child) in m {
                seen += walk(child, &format!("{path}.{k}"), Some(k), problems);
            }
        }
        Value::Array(a) => {
            for (i, child) in a.iter().enumerate() {
                // Elements of `players` are SteamIDs.
                let k = if key == Some("players") {
                    Some("players[]")
                } else {
                    None
                };
                seen += walk(child, &format!("{path}[{i}]"), k, problems);
            }
        }
        Value::Number(n) => {
            if let Some(k) = key
                && (STEAM_KEYS.contains(&k) || k == "players[]")
            {
                problems.push(format!("{path}: SteamID serialized as a JSON number"));
            }
            if n.as_u64().is_some_and(|x| x > MAX_JS_SAFE)
                || n.as_i64().is_some_and(|x| x.unsigned_abs() > MAX_JS_SAFE)
            {
                problems.push(format!(
                    "{path}: integer {n} exceeds 2^53-1 (lossy in JavaScript)"
                ));
            }
        }
        Value::String(s) => {
            if let Some(k) = key
                && (STEAM_KEYS.contains(&k) || k == "players[]")
            {
                seen += 1;
                if s.is_empty() || !s.chars().all(|c| c.is_ascii_digit()) || s.starts_with('0') {
                    problems.push(format!(
                        "{path}: '{s}' is not a canonical decimal SteamID64"
                    ));
                }
            }
        }
        _ => {}
    }
    seen
}

#[test]
fn steam_ids_are_strings_everywhere_and_no_integer_exceeds_js_range() {
    let mut problems = Vec::new();
    let mut seen = 0;
    for name in existing_names() {
        seen += walk(&read_fixture(&name), &name, None, &mut problems);
    }
    for c in all_cases() {
        seen += walk(&c.sample, &c.name, None, &mut problems);
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
    assert!(
        seen > 40,
        "walker inspected only {seen} SteamIDs; fixtures too thin or walker broken"
    );
}

#[test]
fn steam_id_position_matrix_serializes_as_strings() {
    use csl_contracts::ids::SteamId;
    let id = SteamId(76_561_198_012_345_678);
    assert_eq!(serde_json::to_string(&id).unwrap(), "\"76561198012345678\"");
    assert_eq!(
        serde_json::to_string(&Some(id)).unwrap(),
        "\"76561198012345678\""
    );
    assert_eq!(
        serde_json::to_string(&vec![id, id]).unwrap(),
        "[\"76561198012345678\",\"76561198012345678\"]"
    );
    // The individual-account bounds survive (beyond 2^53: JS cannot hold them as numbers).
    for v in [SteamId::MIN_INDIVIDUAL, SteamId::MAX_INDIVIDUAL] {
        let id = SteamId(v);
        let j = serde_json::to_string(&id).unwrap();
        assert_eq!(j, format!("\"{v}\""));
        assert_eq!(serde_json::from_str::<SteamId>(&j).unwrap(), id);
    }
    // ADR-0011 (C-7/C-8): values outside the individual range serialize (writers never fail)
    // but are rejected by every reader.
    let max = SteamId(u64::MAX);
    let j = serde_json::to_string(&max).unwrap();
    assert_eq!(j, "\"18446744073709551615\"");
    assert!(serde_json::from_str::<SteamId>(&j).is_err());
}

// ------------------------------------------------------------------ wire constants

#[test]
fn wire_constants_are_pinned() {
    use csl_contracts::{PROTOCOL_VERSION, recorder::MAX_FRAME_BYTES, telemetry as t};
    assert_eq!(PROTOCOL_VERSION, 1);
    assert_eq!(t::MAX_BATCH_EVENTS, 500);
    assert_eq!(t::MAX_SIGNATURE_SKEW_SECS, 300);
    assert_eq!(t::HEADER_SERVER, "X-CSL-Server");
    assert_eq!(t::HEADER_TIMESTAMP, "X-CSL-Timestamp");
    assert_eq!(t::HEADER_SIGNATURE, "X-CSL-Signature");
    assert_eq!(MAX_FRAME_BYTES, 1 << 20);
}

// ------------------------------------------------------------------ forward/backward compat

#[test]
fn optional_fields_may_be_omitted_by_older_producers() {
    use csl_contracts::clip::ClipMetadata;
    use csl_contracts::recorder::RecorderStatus;
    use csl_contracts::settings::AppSettings;
    use csl_contracts::telemetry::TelemetryEvent;

    // Plugin that omits every optional field.
    let ev: TelemetryEvent = serde_json::from_value(serde_json::json!({
        "event_id": "01920000-0000-7000-8000-000000000e01",
        "seq": 1,
        "occurred_at": 1,
        "kind": {"type": "player_killed", "victim": "76561198000000001"}
    }))
    .unwrap();
    assert_eq!(ev.match_key, None);
    assert!(matches!(
        ev.kind,
        TelemetryEventKind::PlayerKilled {
            attacker: None,
            headshot: false,
            weapon: None,
            ..
        }
    ));

    let st: RecorderStatus = serde_json::from_value(serde_json::json!({"state": "idle"})).unwrap();
    assert_eq!(st.buffered_ms, 0);

    let mut s = serde_json::to_value(AppSettings::default()).unwrap();
    s.as_object_mut().unwrap().remove("launch_on_startup");
    s.as_object_mut().unwrap().remove("start_minimized");
    assert!(serde_json::from_value::<AppSettings>(s).is_ok());

    // Minimal clip as an older client would register it.
    let mut c = read_fixture("clip/clip_metadata_minimal_manual");
    for k in [
        "owner",
        "sha256",
        "highlight",
        "match_context",
        "local_path",
        "favorite",
        "tags",
        "audio_tracks",
    ] {
        c.as_object_mut().unwrap().remove(k);
    }
    assert!(serde_json::from_value::<ClipMetadata>(c).is_ok());

    // F-27: an admin queue row from a backend before the sha256 verifier.
    let mut i = read_fixture("api/admin_clip_item_quarantined");
    for k in ["sha256_verification", "quarantined_at"] {
        i.as_object_mut().unwrap().remove(k);
    }
    let old: AdminClipItem = serde_json::from_value(i).unwrap();
    assert_eq!(old.sha256_verification, Sha256Verification::Pending);
    assert_eq!(old.quarantined_at, None);
}

#[test]
fn unknown_fields_are_ignored_for_forward_compatibility() {
    let mut v = read_fixture("api/me_full");
    v.as_object_mut()
        .unwrap()
        .insert("brand_new_field".into(), Value::from(1));
    assert!(serde_json::from_value::<csl_contracts::api::Me>(v).is_ok());
}

#[test]
fn steam_id_accepts_numbers_but_not_floats_or_garbage() {
    use csl_contracts::ids::SteamId;
    assert_eq!(
        serde_json::from_str::<SteamId>("76561198012345678").unwrap(),
        SteamId(76_561_198_012_345_678)
    );
    for bad in [
        "7.6561198012345678e16",
        "-1",
        "\"-1\"",
        "\"abc\"",
        "\"\"",
        "null",
        "true",
        "\" 1\"",
        "[1]",
    ] {
        assert!(
            serde_json::from_str::<SteamId>(bad).is_err(),
            "{bad} must be rejected"
        );
    }
}

/// ADR-0011 (C-4): event/message/kind enums fall back to their catch-all instead of failing the
/// whole message; enums that carry authority or commands (roles, recorder commands, device-flow
/// states) stay strict. Wire names are snake_case everywhere.
#[test]
fn unknown_enum_variants_fall_back_or_are_rejected() {
    assert_eq!(
        serde_json::from_str::<TelemetryEventKind>(r#"{"type":"teleported","player":"1"}"#)
            .unwrap(),
        TelemetryEventKind::Unknown
    );
    // Wrong case is "unknown", not a match: wire names are snake_case.
    assert_eq!(
        serde_json::from_str::<TelemetryEventKind>(r#"{"type":"PlayerKilled","victim":"1"}"#)
            .unwrap(),
        TelemetryEventKind::Unknown
    );
    assert_eq!(
        serde_json::from_str::<TeamFormat>("\"3v3\"").unwrap(),
        TeamFormat::Other
    );
    assert_eq!(
        serde_json::from_str::<Region>("\"apac\"").unwrap(),
        Region::Other
    );
    assert_eq!(
        serde_json::from_str::<HighlightKind>(r#"{"type":"ninja_defuse"}"#).unwrap(),
        HighlightKind::Unknown
    );
    // Strict enums.
    assert!(serde_json::from_str::<Role>("\"superadmin\"").is_err());
    assert!(serde_json::from_str::<Role>("\"Admin\"").is_err());
    assert!(serde_json::from_str::<RecorderCommand>(r#"{"type":"format_disk"}"#).is_err());
    assert!(serde_json::from_str::<DeviceTokenResponse>(r#"{"status":"maybe"}"#).is_err());
    // Strict input: a person-chosen region must be known.
    assert!(
        serde_json::from_str::<csl_contracts::api::RegisterServerRequest>(
            r#"{"name":"x","region":"mars"}"#
        )
        .is_err()
    );
}
