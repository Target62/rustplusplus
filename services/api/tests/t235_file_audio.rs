//! T2.35 (SEC-305 wiring): the SHA-256 verifier taps the same stream into the MP4 scanner and
//! records the server's own check of the audio track names (staff-only; never rejects).
//!
//! The MP4 fixtures were written by `csl-capture`'s muxer (`mux::write_mp4`, real libx264 +
//! AAC from ffmpeg, 64x64, 6 frames, 0.3 s audio):
//! * `t235_clean.mp4`: tracks `Video`, `Mix (Game)`, `Game`;
//! * `t235_voice.mp4`: tracks `Video`, `Mix (Game + Voice)`, `Game`, `Voice`.
mod common;

use common::*;
use csl_api::store::Store;
use csl_contracts::api::{
    AdminClipItem, CompleteUploadRequest, CompletedPart, CreateUploadRequest, CreateUploadResponse,
    FileAudioCheckOutcome, Page, Role, Sha256Verification,
};
use csl_contracts::clip::{AudioCodec, AudioRole, AudioTrackInfo, ClipMetadata, UploadStatus};
use sha2::Digest;

const CLEAN: &[u8] = include_bytes!("fixtures/t235_clean.mp4");
const VOICE: &[u8] = include_bytes!("fixtures/t235_voice.mp4");
const MIB: u64 = 1024 * 1024;
const P1: u64 = 76561198000000001;
const ADMIN: u64 = 76561198000000099;

fn track(role: AudioRole, sources: &[AudioRole]) -> AudioTrackInfo {
    AudioTrackInfo {
        index: 0,
        role,
        codec: AudioCodec::Aac,
        sample_rate: 48_000,
        channels: 1,
        bitrate_kbps: 96,
        sources: Some(sources.to_vec()),
    }
}

fn declared_clean() -> Vec<AudioTrackInfo> {
    vec![
        track(AudioRole::Mix, &[AudioRole::Game]),
        track(AudioRole::Game, &[AudioRole::Game]),
    ]
}

fn sha_hex(head: &[u8], size: u64) -> String {
    let mut h = sha2::Sha256::new();
    h.update(head);
    let mut left = size - head.len() as u64;
    let zeros = [0u8; 64 * 1024];
    while left > 0 {
        let k = usize::try_from(left.min(zeros.len() as u64)).unwrap();
        h.update(&zeros[..k]);
        left -= k as u64;
    }
    hex::encode(h.finalize())
}

/// Register and upload a clip whose stored object is `head` followed by zeros up to `size`.
async fn upload_object(
    app: &TestApp,
    s: &Session,
    head: &[u8],
    size: u64,
    tracks: Vec<AudioTrackInfo>,
) -> ClipMetadata {
    let mut clip = sample_clip(0, size);
    clip.audio_tracks = tracks;
    clip.sha256 = Some(sha_hex(head, size));
    register_clip(app, s, &clip).await;
    let r = app
        .post_json(
            s,
            &format!("/v1/clips/{}/upload", clip.id),
            &CreateUploadRequest {
                size_bytes: size,
                sha256: clip.sha256.clone().unwrap(),
                content_type: "video/mp4".into(),
            },
        )
        .await;
    assert_eq!(r.status(), 200, "{}", r.text().await.unwrap());
    let up: CreateUploadResponse = r.json().await.unwrap();
    let provider = provider_id(app, up.upload_id.0).await;
    let mut parts = vec![];
    for n in 1..=up.part_count {
        let len = if n < up.part_count {
            up.part_size
        } else {
            size - up.part_size * u64::from(up.part_count - 1)
        };
        let etag = app.store.put_part_bytes(&provider, n, len, head);
        parts.push(CompletedPart {
            part_number: n,
            etag,
        });
    }
    let r = app
        .post_json(
            s,
            &format!("/v1/uploads/{}/complete", up.upload_id),
            &CompleteUploadRequest { parts },
        )
        .await;
    assert_eq!(r.status(), 200, "{}", r.text().await.unwrap());
    clip
}

async fn admin_item(app: &TestApp, admin: &Session, c: &ClipMetadata) -> AdminClipItem {
    let r = app.get(admin, &format!("/v1/admin/clips/{}", c.id)).await;
    assert_eq!(r.status(), 200);
    r.json().await.unwrap()
}

async fn verify(app: &TestApp) {
    let rep = csl_api::verifier::run_once(&app.state).await.unwrap();
    assert_eq!((rep.claimed, rep.verified), (1, 1), "{rep:?}");
}

#[tokio::test]
async fn tap_sees_every_byte_once_in_order_and_never_the_sentinel() {
    let app = TestApp::spawn().await;
    let p1 = app.login(P1).await;
    let clip = upload_object(&app, &p1, CLEAN, CLEAN.len() as u64, declared_clean()).await;
    let key = format!("clips/{}/{}.mp4", p1.user_id, clip.id);
    let size = CLEAN.len() as u64;

    let mut seen = Vec::new();
    let d = app
        .store
        .hash_object_with(&key, size, &mut |c| seen.extend_from_slice(c))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(seen, CLEAN);
    assert_eq!(d.bytes, size);
    assert_eq!(d.sha256_hex(), sha_hex(CLEAN, size));

    // A bound below the object: the hash reads one sentinel byte more, the tap does not.
    let mut seen = Vec::new();
    let d = app
        .store
        .hash_object_with(&key, 100, &mut |c| seen.extend_from_slice(c))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(seen, &CLEAN[..100]);
    assert_eq!(d.bytes, 101);

    // The plain method is the same call with a no-op tap.
    let d = app.store.hash_object(&key, size).await.unwrap().unwrap();
    assert_eq!(d.sha256_hex(), sha_hex(CLEAN, size));
}

#[tokio::test]
async fn clean_file_is_checked_and_shown_to_staff_only() {
    let app = TestApp::spawn().await;
    let p1 = app.login(P1).await;
    let admin = app.login_as(ADMIN, &[Role::Admin]).await;
    let clip = upload_object(&app, &p1, CLEAN, CLEAN.len() as u64, declared_clean()).await;

    // Not checked yet: the field is absent.
    let item = admin_item(&app, &admin, &clip).await;
    assert_eq!(item.file_audio_check, None);
    assert!(!item.contains_private_audio);

    verify(&app).await;
    let item = admin_item(&app, &admin, &clip).await;
    assert_eq!(item.sha256_verification, Sha256Verification::Verified);
    let check = item.file_audio_check.expect("checked after verification");
    assert_eq!(check.outcome, FileAudioCheckOutcome::Checked);
    assert_eq!(check.contains_private_audio, Some(false));
    assert!(!check.declared_understates);
    assert_eq!(check.unrecognised_tracks, 0);
    assert!(!item.contains_private_audio);

    // Staff-only: no user-facing response carries it.
    let own = app.get(&p1, &format!("/v1/clips/{}", clip.id)).await;
    assert_eq!(own.status(), 200);
    assert!(!own.text().await.unwrap().contains("file_audio"));
    let list = app.get(&p1, "/v1/clips").await;
    assert_eq!(list.status(), 200);
    assert!(!list.text().await.unwrap().contains("file_audio"));
    // Players cannot read the admin item at all.
    let r = app.get(&p1, &format!("/v1/admin/clips/{}", clip.id)).await;
    assert_eq!(r.status(), 403);
}

#[tokio::test]
async fn voice_track_declared_clean_is_flagged_not_rejected() {
    let app = TestApp::spawn().await;
    let p1 = app.login(P1).await;
    let admin = app.login_as(ADMIN, &[Role::Admin]).await;
    // The client declares game-only; the file carries `Mix (Game + Voice)` and `Voice`.
    let clip = upload_object(&app, &p1, VOICE, VOICE.len() as u64, declared_clean()).await;

    verify(&app).await;
    let item = admin_item(&app, &admin, &clip).await;
    // Verified and still an uploaded queue item: recorded, never rejected or quarantined.
    assert_eq!(item.sha256_verification, Sha256Verification::Verified);
    assert_eq!(item.quarantined_at, None);
    assert!(matches!(item.clip.upload, UploadStatus::Uploaded { .. }));
    let check = item.file_audio_check.expect("checked");
    assert_eq!(check.outcome, FileAudioCheckOutcome::Checked);
    assert_eq!(check.contains_private_audio, Some(true));
    assert!(check.declared_understates);
    assert_eq!(check.unrecognised_tracks, 0);
    // Effective flag = declared OR found.
    assert!(item.contains_private_audio);
    // It stays in the highlight queue.
    let r = app.get(&admin, "/v1/admin/highlights").await;
    assert_eq!(r.status(), 200);
    let page: Page<AdminClipItem> = r.json().await.unwrap();
    let queued = page
        .items
        .iter()
        .find(|i| i.clip.id == clip.id)
        .expect("queued");
    assert!(
        queued
            .file_audio_check
            .as_ref()
            .unwrap()
            .declared_understates
    );

    // Declared private and found private: not an understatement.
    let declared = vec![
        track(AudioRole::Mix, &[AudioRole::Game, AudioRole::Voice]),
        track(AudioRole::Voice, &[AudioRole::Voice]),
    ];
    let p2 = app.login(P1 + 1).await;
    let clip2 = upload_object(&app, &p2, VOICE, VOICE.len() as u64, declared).await;
    verify(&app).await;
    let c2 = admin_item(&app, &admin, &clip2)
        .await
        .file_audio_check
        .unwrap();
    assert_eq!(c2.contains_private_audio, Some(true));
    assert!(!c2.declared_understates);
}

/// R-01: a voice track whose handler type is not `soun` is still classified by its name, and
/// layouts no recorder writes (second `moov`, audio only) are `malformed`, not "clean".
#[tokio::test]
async fn non_soun_handlers_and_odd_layouts_do_not_read_as_clean() {
    let app = TestApp::spawn().await;
    let admin = app.login_as(ADMIN, &[Role::Admin]).await;
    let mut meta = VOICE.to_vec();
    for at in 0..meta.len() - 4 {
        if &meta[at..at + 4] == b"soun" {
            meta[at..at + 4].copy_from_slice(b"meta");
        }
    }
    let moov_at = CLEAN.windows(4).position(|w| w == b"moov").unwrap() - 4;
    let moov_len = u32::from_be_bytes(CLEAN[moov_at..moov_at + 4].try_into().unwrap()) as usize;
    let two_moov = [CLEAN, &CLEAN[moov_at..moov_at + moov_len]].concat();
    for (i, (bytes, outcome, private)) in [
        (&meta[..], FileAudioCheckOutcome::Checked, Some(true)),
        (&two_moov[..], FileAudioCheckOutcome::Malformed, None),
    ]
    .into_iter()
    .enumerate()
    {
        let user = app.login(P1 + 50 + i as u64).await;
        let clip = upload_object(&app, &user, bytes, bytes.len() as u64, declared_clean()).await;
        verify(&app).await;
        let item = admin_item(&app, &admin, &clip).await;
        assert_eq!(item.sha256_verification, Sha256Verification::Verified);
        let check = item.file_audio_check.expect("recorded");
        assert_eq!(check.outcome, outcome, "{i}");
        assert_eq!(check.contains_private_audio, private, "{i}");
        assert_eq!(check.declared_understates, private == Some(true), "{i}");
    }
}

/// Top-level boxes of a fixture as `(kind, bytes)`.
fn top_boxes(f: &[u8]) -> Vec<([u8; 4], &[u8])> {
    let mut out = vec![];
    let mut at = 0;
    while at < f.len() {
        let n = u32::from_be_bytes(f[at..at + 4].try_into().unwrap()) as usize;
        out.push((f[at + 4..at + 8].try_into().unwrap(), &f[at..at + n]));
        at += n;
    }
    out
}

/// F-66: a non-faststart file (`ftyp`, `mdat`, then `moov`) is read. The fixtures' boxes are
/// reordered as they are; the sample-table offsets (`stco`/`co64`) inside `moov` are left
/// stale on purpose: the scanner only reads handler names, never the sample tables.
#[tokio::test]
async fn non_faststart_file_is_checked() {
    let app = TestApp::spawn().await;
    let admin = app.login_as(ADMIN, &[Role::Admin]).await;
    for (i, (fixture, declared, want_private, understates)) in [
        (CLEAN, declared_clean(), false, false),
        (VOICE, declared_clean(), true, true),
    ]
    .into_iter()
    .enumerate()
    {
        let boxes = top_boxes(fixture);
        let get = |k: &[u8; 4]| boxes.iter().find(|(kind, _)| kind == k).unwrap().1;
        let (ftyp, moov, mdat) = (get(b"ftyp"), get(b"moov"), get(b"mdat"));
        let order: Vec<_> = boxes.iter().map(|(k, _)| *k).collect();
        let pos = |k: &[u8; 4]| order.iter().position(|x| x == k).unwrap();
        assert!(pos(b"moov") < pos(b"mdat"), "fixture is faststart");
        let moved = [ftyp, mdat, moov].concat();
        let user = app.login(P1 + 30 + i as u64).await;
        let clip = upload_object(&app, &user, &moved, moved.len() as u64, declared).await;
        verify(&app).await;
        let item = admin_item(&app, &admin, &clip).await;
        assert_eq!(item.sha256_verification, Sha256Verification::Verified);
        let check = item.file_audio_check.expect("recorded");
        assert_eq!(check.outcome, FileAudioCheckOutcome::Checked, "{i}");
        assert_eq!(check.contains_private_audio, Some(want_private), "{i}");
        assert_eq!(check.declared_understates, understates, "{i}");
        assert_eq!(item.contains_private_audio, want_private, "{i}");
    }
}

/// A big `mdat` (past the old 16 MiB limit) with no `moov` at all: now fully walked, `no_moov`.
#[tokio::test]
async fn big_mdat_without_moov_is_no_moov_and_keeps_the_declared_value() {
    let app = TestApp::spawn().await;
    let p1 = app.login(P1).await;
    let admin = app.login_as(ADMIN, &[Role::Admin]).await;
    let size = 20 * MIB;
    let mut head = b"\x00\x00\x00\x10ftypisom\x00\x00\x02\x00".to_vec();
    head.extend_from_slice(&u32::try_from(size - 16).unwrap().to_be_bytes());
    head.extend_from_slice(b"mdat");
    let clip = upload_object(&app, &p1, &head, size, declared_clean()).await;

    verify(&app).await;
    let item = admin_item(&app, &admin, &clip).await;
    assert_eq!(item.sha256_verification, Sha256Verification::Verified);
    let check = item.file_audio_check.expect("recorded");
    assert_eq!(check.outcome, FileAudioCheckOutcome::NoMoov);
    assert_eq!(check.contains_private_audio, None);
    assert!(!check.declared_understates);
    // Could not tell: the declared value (clean) stays.
    assert!(!item.contains_private_audio);
}

/// A `moov` larger than the 16 MiB buffer cap is not read: `beyond_scan_limit`.
#[tokio::test]
async fn oversized_moov_is_beyond_the_scan_limit() {
    let app = TestApp::spawn().await;
    let p1 = app.login(P1).await;
    let admin = app.login_as(ADMIN, &[Role::Admin]).await;
    let size = 18 * MIB;
    let mut head = b"\x00\x00\x00\x10ftypisom\x00\x00\x02\x00".to_vec();
    head.extend_from_slice(&u32::try_from(size - 16).unwrap().to_be_bytes());
    head.extend_from_slice(b"moov");
    let clip = upload_object(&app, &p1, &head, size, declared_clean()).await;

    verify(&app).await;
    let item = admin_item(&app, &admin, &clip).await;
    assert_eq!(item.sha256_verification, Sha256Verification::Verified);
    let check = item.file_audio_check.expect("recorded");
    assert_eq!(check.outcome, FileAudioCheckOutcome::BeyondScanLimit);
    assert_eq!(check.contains_private_audio, None);
    assert!(!item.contains_private_audio);
}

#[tokio::test]
async fn truncated_and_malformed_files_are_recorded_as_such() {
    let app = TestApp::spawn().await;
    let admin = app.login_as(ADMIN, &[Role::Admin]).await;

    let moov_at = CLEAN.windows(4).position(|w| w == b"moov").unwrap() - 4;
    // `ftyp` and a `free` box (what the F-25 content sniff wants next), then a box shorter than
    // its own header.
    let front = [&CLEAN[..moov_at], &[0, 0, 0, 8], b"free"].concat();
    let malformed = [&front[..], &[0, 0, 0, 4], b"skip", &[0; 64]].concat();
    // No `moov` at all: a complete `mdat` after the `free` box.
    // Cut inside `moov`.
    let truncated = [&front[..], &CLEAN[moov_at..moov_at + 100]].concat();
    let no_moov = [&front[..], &[0, 0, 0, 16], b"mdat", &[7; 8]].concat();

    for (i, (bytes, want)) in [
        (&truncated[..], FileAudioCheckOutcome::Truncated),
        (&malformed[..], FileAudioCheckOutcome::Malformed),
        (&no_moov[..], FileAudioCheckOutcome::NoMoov),
    ]
    .into_iter()
    .enumerate()
    {
        let user = app.login(P1 + 10 + i as u64).await;
        let clip = upload_object(&app, &user, bytes, bytes.len() as u64, declared_clean()).await;
        verify(&app).await;
        let item = admin_item(&app, &admin, &clip).await;
        // Never rejected.
        assert_eq!(
            item.sha256_verification,
            Sha256Verification::Verified,
            "{want:?}"
        );
        let check = item.file_audio_check.expect("recorded");
        assert_eq!(check.outcome, want);
        assert_eq!(check.contains_private_audio, None);
        assert!(!item.contains_private_audio);
    }
}

#[tokio::test]
async fn unknown_stored_outcome_reads_back_as_unknown() {
    let app = TestApp::spawn().await;
    let p1 = app.login(P1).await;
    let admin = app.login_as(ADMIN, &[Role::Admin]).await;
    let clip = upload_object(&app, &p1, CLEAN, CLEAN.len() as u64, declared_clean()).await;
    sqlx::query("UPDATE clips SET file_audio_outcome = 'from_the_future' WHERE id = $1")
        .bind(clip.id.0)
        .execute(&app.db)
        .await
        .unwrap();
    let check = admin_item(&app, &admin, &clip)
        .await
        .file_audio_check
        .unwrap();
    assert_eq!(check.outcome, FileAudioCheckOutcome::Unknown);
}

/// The migration applies on a fresh database (every `TestApp` does that) and on a database at
/// the previous version, with existing rows reading as "never checked".
#[tokio::test]
async fn migration_applies_on_a_database_at_the_previous_version() {
    let app = TestApp::spawn().await;
    let p1 = app.login(P1).await;
    let admin = app.login_as(ADMIN, &[Role::Admin]).await;
    let clip = upload_object(&app, &p1, CLEAN, CLEAN.len() as u64, declared_clean()).await;
    verify(&app).await;

    // Roll the schema back to the previous migration by hand: drop this migration's columns and
    // forget it was applied; then apply it again with the migrator.
    sqlx::query(
        "ALTER TABLE clips DROP COLUMN file_audio_outcome, DROP COLUMN file_private_audio,
            DROP COLUMN file_audio_declared_understates, DROP COLUMN file_audio_unrecognised,
            DROP COLUMN file_audio_checked_at",
    )
    .execute(&app.db)
    .await
    .unwrap();
    sqlx::query("DELETE FROM _sqlx_migrations WHERE version = 20261212100001")
        .execute(&app.db)
        .await
        .unwrap();
    csl_api::db::migrate(&app.db).await.unwrap();
    let applied: i64 =
        sqlx::query_scalar("SELECT count(*) FROM _sqlx_migrations WHERE version = 20261212100001")
            .fetch_one(&app.db)
            .await
            .unwrap();
    assert_eq!(applied, 1);

    // The existing (verified) row has no recorded check; staff see no field.
    let item = admin_item(&app, &admin, &clip).await;
    assert_eq!(item.sha256_verification, Sha256Verification::Verified);
    assert_eq!(item.file_audio_check, None);
    let (understates, unrecognised): (bool, i32) = sqlx::query_as(
        "SELECT file_audio_declared_understates, file_audio_unrecognised FROM clips WHERE id = $1",
    )
    .bind(clip.id.0)
    .fetch_one(&app.db)
    .await
    .unwrap();
    assert_eq!((understates, unrecognised), (false, 0));
}
