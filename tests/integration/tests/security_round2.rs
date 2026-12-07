//! Security regression tests, round 2 (Agent 11, `docs/reviews/security-2026-12-round2.md`).
//!
//! QA area (Agent 12): this file is added by Agent 11 and named for the review it belongs to.
//! Only public APIs of crates the integration package already depends on are used
//! (`csl-contracts`, `csl-storage`), so no other crate is modified.
//!
//! * Tests without `#[ignore]` pin controls that were verified in round 2; they must keep passing.
//! * Tests marked `#[ignore = "SEC-2xx ..."]` reproduce an open finding and FAIL today. The owning
//!   agent removes the `#[ignore]` together with the fix
//!   (`cargo test -p csl-integration-tests --test security_round2 -- --ignored`).

use csl_contracts::clip::{
    AudioCodec, AudioRole, AudioTrackInfo, tracks_may_contain_private_audio,
};
use csl_contracts::ids::{ClipId, UserId};
use csl_contracts::realtime::LiveTeam;
use csl_contracts::settings::AppSettings;
use csl_storage::{
    MAX_GET_URL_TTL, MAX_PART_URL_TTL, ObjectStore, R2Config, R2Store, Secret, clip_object_key,
    thumbnail_object_key, validate_object_key,
};
use std::collections::HashMap;
use std::time::Duration;

/// A store with obviously fake credentials: presigning is local (no network).
fn store() -> R2Store {
    R2Store::new(&R2Config {
        endpoint: "https://account.r2.cloudflarestorage.com".into(),
        bucket: "csl-test".into(),
        region: "auto".into(),
        access_key_id: "AKIDFAKEFORTESTS".into(),
        secret_access_key: Secret::new("fake-secret-for-tests-only"),
        path_style: true,
    })
    .expect("store builds offline")
}

fn query(url: &str) -> HashMap<String, String> {
    url::Url::parse(url)
        .expect("presigned URL parses")
        .query_pairs()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect()
}

fn expires_s(q: &HashMap<String, String>) -> u64 {
    q.get("X-Amz-Expires")
        .and_then(|v| v.parse().ok())
        .expect("X-Amz-Expires present")
}

/// SEC-014 (round 1, fixed): staff downloads never render user bytes in the bucket origin.
#[test]
fn sec2_ok_presigned_clip_get_is_attachment_video_and_short_lived() {
    let key = clip_object_key(&UserId::new(), &ClipId::new());
    let url = store()
        .presign_get(&key, Duration::from_secs(24 * 3600))
        .unwrap();
    let q = query(&url);
    assert!(url.starts_with("https://"), "{url}");
    assert_eq!(
        q.get("response-content-type").map(String::as_str),
        Some("video/mp4")
    );
    assert_eq!(
        q.get("response-content-disposition").map(String::as_str),
        Some("attachment")
    );
    assert!(expires_s(&q) <= MAX_GET_URL_TTL.as_secs(), "{q:?}");
}

/// Thumbnails (round-2 scope): served inline but always as `image/jpeg`, never sniffed as HTML.
#[test]
fn sec2_ok_presigned_thumbnail_get_is_pinned_to_image_jpeg() {
    let key = thumbnail_object_key(&UserId::new(), &ClipId::new());
    assert!(key.starts_with("thumbs/") && key.ends_with(".jpg"), "{key}");
    let q = query(&store().presign_get(&key, Duration::from_secs(600)).unwrap());
    assert_eq!(
        q.get("response-content-type").map(String::as_str),
        Some("image/jpeg")
    );
}

/// SEC-006 (round 1, fixed) and the thumbnail PUT: the length (and for PUT the type) is signed,
/// so a client cannot store more bytes than planned; URLs live at most 15 minutes.
#[test]
fn sec2_ok_presigned_puts_sign_length_and_type() {
    let s = store();
    let key = clip_object_key(&UserId::new(), &ClipId::new());
    let part = query(
        &s.presign_upload_part(
            &key,
            "upload-1",
            1,
            8 * 1024 * 1024,
            Duration::from_secs(3600),
        )
        .unwrap(),
    );
    let signed = part.get("X-Amz-SignedHeaders").cloned().unwrap_or_default();
    assert!(signed.split(';').any(|h| h == "content-length"), "{signed}");
    assert!(expires_s(&part) <= MAX_PART_URL_TTL.as_secs());

    let thumb = thumbnail_object_key(&UserId::new(), &ClipId::new());
    let put = query(
        &s.presign_put(&thumb, "image/jpeg", 40_000, Duration::from_secs(3600))
            .unwrap(),
    );
    let signed = put.get("X-Amz-SignedHeaders").cloned().unwrap_or_default();
    for h in ["content-length", "content-type", "host"] {
        assert!(
            signed.split(';').any(|x| x == h),
            "{h} not signed: {signed}"
        );
    }
    assert!(expires_s(&put) <= MAX_PART_URL_TTL.as_secs());
}

/// Object keys are server-derived; the validator still refuses traversal-shaped keys.
#[test]
fn sec2_ok_object_keys_reject_traversal() {
    for bad in [
        "",
        "/clips/a.mp4",
        "clips/../thumbs/x.jpg",
        "clips/./a.mp4",
        "clips//a.mp4",
        "clips\\a.mp4",
        "clips/a\u{0}.mp4",
    ] {
        assert!(validate_object_key(bad).is_err(), "accepted {bad:?}");
    }
    assert!(validate_object_key(&clip_object_key(&UserId::new(), &ClipId::new())).is_ok());
}

/// ADR-0013 / SEC-004 (fixed): voice and mic are off, never mixed and never uploaded by default.
#[test]
fn sec2_ok_adr0013_privacy_defaults() {
    let s = AppSettings::default();
    assert!(s.audio.game.enabled);
    assert!(!s.audio.voice.enabled, "voice chat must be opt-in");
    assert!(!s.audio.microphone.enabled, "microphone must be opt-in");
    assert!(!s.audio.include_voice_in_mix);
    assert!(!s.upload.upload_voice_tracks);
    assert!(
        !s.upload.auto_upload,
        "uploads need a user action by default"
    );
}

/// ADR-0012 / SEC-003 (fixed): the player view of a team carries no alive count on the wire.
#[test]
fn sec2_ok_adr0012_alive_count_is_omitted_from_player_view() {
    let team = LiveTeam {
        team_key: "a".into(),
        name: "Team A".into(),
        score: 3,
        alive: None,
        size: 5,
    };
    let json = serde_json::to_value(&team).unwrap();
    assert!(json.get("alive").is_none(), "{json}");
}

/// SEC-011 / SEC-206 (fixed in `AppSettings::validate` via `csl_contracts::paths`, T2.13b): a
/// clips folder on a UNC/device path would make the recorder write every clip to a remote host
/// (NTLM authentication + clip exfiltration). The settings contract refuses it; the recorder
/// refuses such `SaveClip` targets on its own (csl-capture `engine::output`). The desktop's own
/// validator (`settings_store.rs`) still needs the same rule (Agent 07, T2.13c).
#[test]
fn sec2_206_unc_or_device_clips_folder_is_rejected() {
    for dir in [
        r"\\attacker.example\share\clips",
        r"\\?\UNC\attacker.example\share",
        r"\\.\pipe\csl",
        "//attacker.example/share",
    ] {
        let mut s = AppSettings::default();
        s.clips.output_dir = Some(dir.into());
        let errors = s.validate().err().unwrap_or_default();
        assert!(
            errors.iter().any(|e| e.field == "clips.output_dir"),
            "{dir:?} accepted as a clips folder"
        );
    }
}

/// SEC-201 (contract side, T2.13b): a clip's tracks say what the Mix carries. A Mix written by a
/// recorder that predates `AudioTrackInfo.sources` must be treated as "may contain voice"
/// (fail closed); a Mix with voice mixed in must be reported as private even when there is no
/// separate Voice track (`separate_tracks=false`). The desktop upload gate (Agent 07) decides
/// with `tracks_may_contain_private_audio`, not with the track roles alone.
#[test]
fn sec2_201_mix_with_voice_or_unknown_mix_counts_as_private() {
    let track = |role, sources| AudioTrackInfo {
        index: 0,
        role,
        codec: AudioCodec::Aac,
        sample_rate: 48_000,
        channels: 2,
        bitrate_kbps: 160,
        sources,
    };
    let legacy: AudioTrackInfo = serde_json::from_str(
        r#"{"index":0,"role":"mix","codec":"aac","sample_rate":48000,"channels":2,"bitrate_kbps":160}"#,
    )
    .unwrap();
    assert!(tracks_may_contain_private_audio(&[legacy]));
    let mix_with_voice = track(
        AudioRole::Mix,
        Some(vec![AudioRole::Game, AudioRole::Voice]),
    );
    assert!(tracks_may_contain_private_audio(&[mix_with_voice]));
    let game_only = track(AudioRole::Mix, Some(vec![AudioRole::Game]));
    let game = track(AudioRole::Game, Some(vec![AudioRole::Game]));
    assert!(!tracks_may_contain_private_audio(&[game_only, game]));
}
