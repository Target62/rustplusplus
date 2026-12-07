//! T2.17: F-51 `sha256_verification` queue filter, F-53 `AudioTrackInfo.sources` round trip and
//! the private-audio flag (ADR-0013 amendment), F-58 ops counters on `/v1/admin/storage`.
mod common;

use common::*;
use csl_contracts::api::{AdminClipItem, Page, Role, Sha256Verification, StorageAnalytics};
use csl_contracts::clip::{AudioCodec, AudioRole, AudioTrackInfo, ClipMetadata};

const MIB: u64 = 1024 * 1024;
const P1: u64 = 76561198000000001;
const ADMIN: u64 = 76561198000000099;

fn track(index: u32, role: AudioRole, sources: Option<Vec<AudioRole>>) -> AudioTrackInfo {
    AudioTrackInfo {
        index,
        role,
        codec: AudioCodec::Aac,
        sample_rate: 48_000,
        channels: 2,
        bitrate_kbps: 128,
        sources,
    }
}

async fn queue(app: &TestApp, admin: &Session, q: &str) -> Page<AdminClipItem> {
    let r = app.get(admin, &format!("/v1/admin/highlights?{q}")).await;
    assert_eq!(r.status(), 200, "{q}");
    r.json().await.unwrap()
}

fn ids(p: &Page<AdminClipItem>) -> Vec<uuid::Uuid> {
    let mut v: Vec<_> = p.items.iter().map(|i| i.clip.id.0).collect();
    v.sort();
    v
}

async fn uploaded(app: &TestApp, s: &Session, seed: u8) -> ClipMetadata {
    let c = sample_clip(seed, MIB + u64::from(seed));
    register_clip(app, s, &c).await;
    upload_clip(app, s, &c).await;
    c
}

#[tokio::test]
async fn queue_filters_on_sha256_verification() {
    let app = TestApp::spawn().await;
    let p1 = app.login(P1).await;
    let admin = app.login_as(ADMIN, &[Role::Admin]).await;
    let a = uploaded(&app, &p1, 1).await;
    let b = uploaded(&app, &p1, 2).await;
    let c = uploaded(&app, &p1, 3).await;
    for (clip, state) in [(&b, "verified"), (&c, "error")] {
        sqlx::query("UPDATE clips SET sha256_verified = $2 WHERE id = $1")
            .bind(clip.id.0)
            .bind(state)
            .execute(&app.db)
            .await
            .unwrap();
    }
    let mut all = vec![a.id.0, b.id.0, c.id.0];
    all.sort();
    assert_eq!(ids(&queue(&app, &admin, "").await), all);
    for (value, want) in [
        ("pending", vec![a.id.0]),
        ("verified", vec![b.id.0]),
        ("error", vec![c.id.0]),
        // Quarantined clips are never in the queue, so there is nothing to list.
        ("mismatch", vec![]),
    ] {
        let page = queue(&app, &admin, &format!("sha256_verification={value}")).await;
        assert_eq!(ids(&page), want, "{value}");
        assert!(
            page.items
                .iter()
                .all(|i| i.sha256_verification.as_wire_is(value))
        );
    }
    // Combines with the other filters.
    let page = queue(&app, &admin, "sha256_verification=verified&status=approved").await;
    assert!(page.items.is_empty());
}

trait WireIs {
    fn as_wire_is(&self, s: &str) -> bool;
}
impl WireIs for Sha256Verification {
    fn as_wire_is(&self, s: &str) -> bool {
        serde_json::to_value(self).unwrap() == s
    }
}

#[tokio::test]
async fn queue_rejects_an_unknown_sha256_verification_value() {
    let app = TestApp::spawn().await;
    let admin = app.login_as(ADMIN, &[Role::Admin]).await;
    for bad in ["later", "unknown", "Verified", ""] {
        let r = app
            .get(
                &admin,
                &format!("/v1/admin/highlights?sha256_verification={bad}"),
            )
            .await;
        assert_eq!(r.status(), 400, "{bad:?}");
        let body: serde_json::Value = r.json().await.unwrap();
        assert_eq!(body["code"], "validation_failed");
        assert_eq!(body["field"], "sha256_verification");
    }
    // Authorisation still applies.
    let p1 = app.login(P1).await;
    let r = app
        .get(&p1, "/v1/admin/highlights?sha256_verification=pending")
        .await;
    assert_eq!(r.status(), 403);
}

#[tokio::test]
async fn audio_track_sources_round_trip_and_flag_private_audio() {
    let app = TestApp::spawn().await;
    let p1 = app.login(P1).await;
    let admin = app.login_as(ADMIN, &[Role::Admin]).await;

    let game_only = vec![track(0, AudioRole::Mix, Some(vec![AudioRole::Game]))];
    let voice_mix = vec![
        track(
            0,
            AudioRole::Mix,
            Some(vec![AudioRole::Game, AudioRole::Voice]),
        ),
        track(1, AudioRole::Game, Some(vec![AudioRole::Game])),
    ];
    let legacy_mix = vec![track(0, AudioRole::Mix, None)];
    let mic_track = vec![
        track(0, AudioRole::Mix, Some(vec![AudioRole::Game])),
        track(1, AudioRole::Microphone, Some(vec![AudioRole::Microphone])),
    ];
    let cases = [
        (1u8, game_only, false),
        (2, voice_mix, true),
        (3, legacy_mix, true),
        (4, mic_track, true),
    ];
    for (seed, tracks, private) in cases {
        let mut clip = sample_clip(seed, MIB + u64::from(seed));
        clip.audio_tracks = tracks.clone();
        // Registration is not rejected, and echoes the tracks unchanged.
        let reg = register_clip(&app, &p1, &clip).await;
        assert_eq!(reg.audio_tracks, tracks, "register {seed}");
        upload_clip(&app, &p1, &clip).await;

        let r = app.get(&p1, &format!("/v1/clips/{}", clip.id)).await;
        assert_eq!(r.status(), 200);
        let got: ClipMetadata = r.json().await.unwrap();
        assert_eq!(got.audio_tracks, tracks, "detail {seed}");
        let r = app.get(&p1, "/v1/clips?limit=50").await;
        let list: Page<ClipMetadata> = r.json().await.unwrap();
        let listed = list.items.iter().find(|c| c.id == clip.id).unwrap();
        assert_eq!(listed.audio_tracks, tracks, "list {seed}");

        let r = app
            .get(&admin, &format!("/v1/admin/clips/{}", clip.id))
            .await;
        let item: AdminClipItem = r.json().await.unwrap();
        assert_eq!(item.clip.audio_tracks, tracks, "admin item {seed}");
        assert_eq!(item.contains_private_audio, private, "flag {seed}");
        let q = queue(&app, &admin, "").await;
        let qi = q.items.iter().find(|i| i.clip.id == clip.id).unwrap();
        assert_eq!(qi.clip.audio_tracks, tracks, "queue {seed}");
        assert_eq!(qi.contains_private_audio, private, "queue flag {seed}");
        // Wire shape: absent `sources` stays absent (unknown), never `null`/`[]`.
        let raw: serde_json::Value = app
            .get(&admin, &format!("/v1/admin/clips/{}", clip.id))
            .await
            .json()
            .await
            .unwrap();
        let first = &raw["clip"]["audio_tracks"][0];
        assert_eq!(first.get("sources").is_some(), tracks[0].sources.is_some());
        assert_eq!(raw.get("contains_private_audio").is_some(), private);
    }
}

#[tokio::test]
async fn storage_stats_export_the_ops_counters() {
    let app = TestApp::spawn().await;
    let admin = app.login_as(ADMIN, &[Role::Admin]).await;
    let before = csl_api::maintenance::job_panics();
    let r = app.get(&admin, "/v1/admin/storage").await;
    assert_eq!(r.status(), 200);
    let raw: serde_json::Value = r.json().await.unwrap();
    assert!(raw["maintenance_job_panics"].as_u64().unwrap() >= before);
    assert_eq!(raw["sha256_pending"], 0);
    let s: StorageAnalytics = serde_json::from_value(raw).unwrap();
    assert_eq!(s.sha256_oldest_pending_at, None);
}
