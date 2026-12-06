//! Executable evidence for defects found in `csl-contracts` during QA (see the QA report, section
//! "Contract findings"). Each test asserts the **desired** behaviour. All findings covered here
//! were fixed in T2.0 (DECISIONS.md ADR-0011), so the tests are no longer `#[ignore]`d: they are
//! regression tests now. New findings go in as `#[ignore = "C-NN: ..."]` until fixed.

use csl_contracts::api::RegisterClipRequest;
use csl_contracts::ids::SteamId;
use csl_contracts::recorder::{RecorderState, RecorderStatus};
use csl_contracts::telemetry::{TelemetryBatch, TelemetryEventKind};
use csl_contracts::time::ClockMapping;
use csl_integration_tests::contract_cases::sample_clip_metadata;

/// C-1: arithmetic in `ClockMapping` is unchecked; extreme (e.g. corrupted or hostile) offsets
/// from the time-sync path panic in debug builds and silently wrap in release builds.
#[test]
fn clock_mapping_does_not_overflow_on_extreme_input() {
    let m = ClockMapping {
        unix_anchor_ms: 0,
        capture_anchor_us: 0,
        server_offset_ms: i64::MIN,
        server_offset_uncertainty_ms: 0,
    };
    let r = std::panic::catch_unwind(|| m.server_unix_to_capture(i64::MAX));
    assert!(
        r.is_ok(),
        "server_unix_to_capture panicked on extreme input"
    );
    assert!(m.validate().is_err(), "the offset is out of bounds");
}

/// C-2: a non-finite float serializes as JSON `null`, which then fails to deserialize into the
/// same type, so one NaN from the recorder (e.g. fps = 0/0) makes the whole status frame
/// unparsable on the desktop side.
#[test]
fn non_finite_floats_do_not_poison_status_frames() {
    let st = RecorderStatus {
        state: RecorderState::Buffering,
        capture_width: 1,
        capture_height: 1,
        fps_actual: f32::NAN,
        ..RecorderStatus::default()
    };
    let json = serde_json::to_string(&st).unwrap();
    assert!(
        serde_json::from_str::<RecorderStatus>(&json).is_ok(),
        "own output is not readable: {json}"
    );
}

/// C-4: no forward-compat escape hatch for new event kinds. A plugin one version ahead that
/// emits a single unknown `type` makes the entire batch undeserializable (all other events lost).
#[test]
fn unknown_event_kind_does_not_reject_the_whole_batch() {
    let body = serde_json::json!({
        "protocol": 1,
        "server_id": "01920000-0000-7000-8000-0000000005e7",
        "plugin_version": "future",
        "events": [
            {"event_id": "01920000-0000-7000-8000-000000000e01", "seq": 1, "occurred_at": 1,
             "kind": {"type": "round_started", "round": 1}},
            {"event_id": "01920000-0000-7000-8000-000000000e02", "seq": 2, "occurred_at": 2,
             "kind": {"type": "vehicle_destroyed", "who": "76561198000000001"}}
        ]
    });
    let parsed = serde_json::from_value::<TelemetryBatch>(body)
        .expect("the batch with one unknown kind should still parse");
    assert!(matches!(
        parsed.events[0].kind,
        TelemetryEventKind::RoundStarted { .. }
    ));
    assert_eq!(parsed.events[1].kind, TelemetryEventKind::Unknown);
}

/// C-5: `RegisterClipRequest` was a type alias of `ClipMetadata`, which carries the user's
/// absolute `local_path`. It is now a dedicated DTO without `local_path`, `owner` or `upload`.
#[test]
fn register_clip_request_cannot_carry_local_path() {
    let meta = sample_clip_metadata();
    assert!(meta.local_path.is_some(), "the sample has a local path");
    let req = RegisterClipRequest::from_clip(&meta, meta.sha256.clone().unwrap());
    let json = serde_json::to_value(&req).unwrap();
    for field in ["local_path", "owner", "upload"] {
        assert!(
            json.get(field).is_none(),
            "{field} leaks into the register request: {}",
            json[field]
        );
    }
}

/// C-7: `SteamId` parsing accepts non-canonical strings (`+`, leading zeros), so two different
/// strings denote the same account while serializing differently; any string-keyed cache, ACL or
/// dedupe on the wire form can be bypassed.
#[test]
fn steam_id_rejects_non_canonical_strings() {
    for bad in ["\"+76561198012345678\"", "\"076561198012345678\""] {
        assert!(
            serde_json::from_str::<SteamId>(bad).is_err(),
            "{bad} should be rejected"
        );
    }
}

/// C-8: `SteamId(0)` and values outside the individual-account range deserialize fine; telemetry
/// with junk ids reaches the highlight engine and the DB.
#[test]
fn steam_id_rejects_zero() {
    assert!(serde_json::from_str::<SteamId>("\"0\"").is_err());
    assert!(serde_json::from_str::<SteamId>("\"76561197960265728\"").is_err());
}

/// C-14: `TimeWindow`/`Highlight.window` can be inverted (`end < start`) and still deserialize;
/// `duration_ms()` is then negative and the desktop would request a negative-length clip.
#[test]
fn inverted_time_window_is_rejected() {
    let r = serde_json::from_str::<csl_contracts::highlight::TimeWindow>(
        r#"{"start_ms": 2000, "end_ms": 1000}"#,
    );
    assert!(r.is_err());
}
