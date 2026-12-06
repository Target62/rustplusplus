//! Executable evidence for defects found in `csl-contracts` during QA (see the QA report, section
//! "Contract findings"). Each test asserts the **desired** behaviour and is `#[ignore]`d because
//! it fails today; remove the `#[ignore]` when the finding is fixed so it becomes a regression
//! test. Run all of them with:
//! `cargo test -p csl-integration-tests --test known_contract_issues -- --ignored`

use csl_contracts::ids::SteamId;
use csl_contracts::recorder::{RecorderState, RecorderStatus};
use csl_contracts::telemetry::{TelemetryBatch, TelemetryEventKind};
use csl_contracts::time::ClockMapping;
use csl_integration_tests::contract_cases::sample_clip_metadata;

/// C-1: arithmetic in `ClockMapping` is unchecked; extreme (e.g. corrupted or hostile) offsets
/// from the time-sync path panic in debug builds and silently wrap in release builds.
#[test]
#[ignore = "C-1: ClockMapping arithmetic overflows (panic in debug, wrap in release)"]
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
}

/// C-2: a non-finite float serializes as JSON `null`, which then fails to deserialize into the
/// same type, so one NaN from the recorder (e.g. fps = 0/0) makes the whole status frame
/// unparsable on the desktop side.
#[test]
#[ignore = "C-2: non-finite f32 serializes to null and cannot be read back"]
fn non_finite_floats_do_not_poison_status_frames() {
    let st = RecorderStatus {
        state: RecorderState::Buffering,
        encoder: None,
        capture_width: 1,
        capture_height: 1,
        fps_actual: f32::NAN,
        frames_dropped: 0,
        buffered_ms: 0,
        buffered_bytes: 0,
        encode_latency_us: 0,
        target_process: None,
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
#[ignore = "C-4: unknown TelemetryEventKind rejects the whole batch (no #[serde(other)] fallback)"]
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
}

/// C-5: `RegisterClipRequest` is a type alias of `ClipMetadata`, which carries the user's
/// absolute `local_path`. Nothing in the type prevents the desktop from POSTing it, contradicting
/// "never sent to the backend" and SECURITY.md (privacy: local paths never sent).
#[test]
#[ignore = "C-5: RegisterClipRequest can carry local_path (and a spoofable owner)"]
fn register_clip_request_cannot_carry_local_path() {
    let req: csl_contracts::api::RegisterClipRequest = sample_clip_metadata();
    let json = serde_json::to_value(&req).unwrap();
    assert!(
        json.get("local_path").is_none(),
        "local path leaks into the register request: {}",
        json["local_path"]
    );
}

/// C-7: `SteamId` parsing accepts non-canonical strings (`+`, leading zeros), so two different
/// strings denote the same account while serializing differently; any string-keyed cache, ACL or
/// dedupe on the wire form can be bypassed.
#[test]
#[ignore = "C-7: SteamId accepts non-canonical decimal strings"]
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
#[ignore = "C-8: SteamId performs no range validation"]
fn steam_id_rejects_zero() {
    assert!(serde_json::from_str::<SteamId>("\"0\"").is_err());
}

/// C-14: `TimeWindow`/`Highlight.window` can be inverted (`end < start`) and still deserialize;
/// `duration_ms()` is then negative and the desktop would request a negative-length clip.
#[test]
#[ignore = "C-14: TimeWindow invariants are not enforced on deserialization"]
fn inverted_time_window_is_rejected() {
    let r = serde_json::from_str::<csl_contracts::highlight::TimeWindow>(
        r#"{"start_ms": 2000, "end_ms": 1000}"#,
    );
    assert!(r.is_err());
}
