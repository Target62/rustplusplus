//! Fails when the committed TypeScript fixtures drift from the Rust contract types.
//! Fix with `pnpm fixtures` and re-run the TS contract test.

#[path = "../fixtures/samples.rs"]
mod samples;

use std::path::PathBuf;

#[test]
fn committed_fixtures_match_rust_serialization() {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../src/lib/__fixtures__");
    for (name, expected) in samples::all() {
        let path = dir.join(format!("{name}.json"));
        let text = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("{} missing ({e}); run `pnpm fixtures`", path.display()));
        // Compare the exact text the generator writes: parsing floats back is not bit-exact
        // without serde_json's float_roundtrip feature, and the TS side reads this text.
        let mut expected_text = serde_json::to_string_pretty(&expected).unwrap();
        expected_text.push('\n');
        assert!(
            text.replace("\r\n", "\n") == expected_text,
            "{name}.json is stale; run `pnpm fixtures`"
        );
    }
}

#[test]
fn fixtures_round_trip_through_rust_types() {
    use csl_contracts::desktop::{AppStatus, ClipList};
    use csl_contracts::settings::AppSettings;
    for (name, value) in samples::all() {
        match name {
            "clip_list" => {
                let v: ClipList = serde_json::from_value(value.clone()).unwrap();
                assert_eq!(serde_json::to_value(v).unwrap(), value);
            }
            "app_status.live" | "app_status.disconnected" => {
                let v: AppStatus = serde_json::from_value(value.clone()).unwrap();
                assert_eq!(serde_json::to_value(v).unwrap(), value);
                // ADR-0012: the player UI never receives alive counts.
                assert!(!value.to_string().contains("\"alive\""), "{name}");
            }
            "app_settings.default" => {
                let v: AppSettings = serde_json::from_value(value.clone()).unwrap();
                assert_eq!(v, AppSettings::default());
                // ADR-0013: voice/mic capture and voice upload are off by default.
                assert!(!v.audio.voice.enabled && !v.audio.microphone.enabled);
                assert!(!v.audio.include_voice_in_mix && !v.upload.upload_voice_tracks);
            }
            "live_match" => {
                // ADR-0012: the player UI never receives alive counts.
                assert!(!value.to_string().contains("\"alive\""), "{name}");
            }
            "recorder_health" => round_trip::<Vec<RecorderHealth>>(&value),
            "auth_events" => round_trip::<Vec<AuthEvent>>(&value),
            "first_run" => round_trip::<FirstRunState>(&value),
            "export_result" => round_trip::<ExportResult>(&value),
            "encoders" => round_trip::<Vec<EncoderInfo>>(&value),
            "audio_devices" => round_trip::<Vec<AudioDeviceInfo>>(&value),
            "command_errors" => round_trip::<Vec<CommandError>>(&value),
            "feed_items" => round_trip::<Vec<FeedItem>>(&value),
            "app_info" => round_trip::<AppInfo>(&value),
            "upload_details" => round_trip::<Vec<UploadDetail>>(&value),
            _ => {}
        }
    }
}

use csl_capture_desktop_lib::contracts_ext::{
    AppInfo, AudioDeviceInfo, AuthEvent, CommandError, EncoderInfo, ExportResult, FeedItem,
    FirstRunState, RecorderHealth, UploadDetail,
};

fn round_trip<T: serde::de::DeserializeOwned + serde::Serialize>(value: &serde_json::Value) {
    let v: T = serde_json::from_value(value.clone()).unwrap();
    assert_eq!(&serde_json::to_value(v).unwrap(), value);
}
