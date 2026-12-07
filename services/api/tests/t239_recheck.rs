//! T2.39 (F-67): clips verified before the SEC-305 file audio check existed get a check through
//! an operator-marked, bounded recheck that never changes their verification state.
mod common;

use common::*;
use csl_api::store::Store;
use csl_api::verifier::{
    AUDIT_RECHECK_FAILED, AUDIT_RECHECK_REQUESTED, recheck_once, request_file_audio_recheck,
};
use csl_contracts::api::{
    AdminClipItem, CompleteUploadRequest, CompletedPart, CreateUploadRequest, CreateUploadResponse,
    FileAudioCheckOutcome, Page, Role, Sha256Verification,
};
use csl_contracts::clip::{AudioCodec, AudioRole, AudioTrackInfo, ClipMetadata, UploadStatus};
use sha2::Digest;

const CLEAN: &[u8] = include_bytes!("fixtures/t235_clean.mp4");
const VOICE: &[u8] = include_bytes!("fixtures/t235_voice.mp4");
const ADMIN: u64 = 76561198000000099;

fn declared_clean() -> Vec<AudioTrackInfo> {
    [AudioRole::Mix, AudioRole::Game]
        .into_iter()
        .map(|role| AudioTrackInfo {
            index: 0,
            role,
            codec: AudioCodec::Aac,
            sample_rate: 48_000,
            channels: 1,
            bitrate_kbps: 96,
            sources: Some(vec![AudioRole::Game]),
        })
        .collect()
}

/// Register and upload a clip whose stored object is exactly `bytes`.
async fn upload_object(app: &TestApp, s: &Session, bytes: &[u8], seed: u8) -> ClipMetadata {
    let size = bytes.len() as u64;
    let mut clip = sample_clip(seed, size);
    clip.audio_tracks = declared_clean();
    clip.sha256 = Some(hex::encode(sha2::Sha256::digest(bytes)));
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
        let etag = app.store.put_part_bytes(&provider, n, len, bytes);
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

/// Rewind a verified clip to how a pre-T2.35 verification left it.
async fn forget_check(app: &TestApp, c: &ClipMetadata) {
    sqlx::query(
        "UPDATE clips SET file_audio_outcome = NULL, file_private_audio = NULL,
                file_audio_declared_understates = false, file_audio_unrecognised = 0,
                file_audio_checked_at = NULL WHERE id = $1",
    )
    .bind(c.id.0)
    .execute(&app.db)
    .await
    .unwrap();
}

async fn audit_count(app: &TestApp, action: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM audit_log WHERE action = $1")
        .bind(action)
        .fetch_one(&app.db)
        .await
        .unwrap()
}

#[tokio::test]
async fn recheck_is_bounded_idempotent_and_invisible_to_users() {
    let app = TestApp::spawn().await;
    let admin = app.login_as(ADMIN, &[Role::Admin]).await;
    let mut clips = vec![];
    for (i, bytes) in [CLEAN, VOICE, CLEAN].into_iter().enumerate() {
        let user = app.login(76561198000000001 + i as u64).await;
        // Distinct bytes per clip so each has its own sha256 (append a free box).
        let mut b = bytes.to_vec();
        b.extend_from_slice(&[0, 0, 0, 9, b'f', b'r', b'e', b'e', i as u8]);
        let c = upload_object(&app, &user, &b, i as u8 + 1).await;
        clips.push((user, c));
    }
    let rep = csl_api::verifier::run_once(&app.state).await.unwrap();
    assert_eq!(rep.verified, 3, "{rep:?}");
    for (_, c) in &clips {
        forget_check(&app, c).await;
    }
    // Ineligible: a still-pending clip, a quarantined one.
    let u4 = app.login(76561198000000010).await;
    let pending = upload_object(
        &app,
        &u4,
        &[CLEAN, &[0, 0, 0, 8, b'f', b'r', b'e', b'e']].concat(),
        9,
    )
    .await;
    let u5 = app.login(76561198000000011).await;
    let quarantined = upload_object(
        &app,
        &u5,
        &[CLEAN, &[0, 0, 0, 9, b'f', b'r', b'e', b'e', 7]].concat(),
        10,
    )
    .await;
    sqlx::query("UPDATE clips SET sha256_verified = 'verified', quarantined_at = 1 WHERE id = $1")
        .bind(quarantined.id.0)
        .execute(&app.db)
        .await
        .unwrap();

    // Nothing is marked, so the verifier pass has nothing to do.
    assert_eq!(recheck_once(&app.state).await.unwrap().claimed, 0);

    // A bounded batch of 2.
    let r = request_file_audio_recheck(&app.db, 2).await.unwrap();
    assert_eq!((r.marked, r.awaiting, r.remaining), (2, 2, 1));
    assert_eq!(audit_count(&app, AUDIT_RECHECK_REQUESTED).await, 1);
    // Calling again before the verifier ran marks only the rest (idempotent, no double mark).
    let r = request_file_audio_recheck(&app.db, 2).await.unwrap();
    assert_eq!((r.marked, r.awaiting, r.remaining), (1, 3, 0));
    let r = request_file_audio_recheck(&app.db, 2).await.unwrap();
    assert_eq!((r.marked, r.awaiting, r.remaining), (0, 3, 0));
    assert_eq!(audit_count(&app, AUDIT_RECHECK_REQUESTED).await, 2);

    // While marked and not yet rechecked: still verified, uploaded, in the queue, no check.
    let verified_at = |c: &ClipMetadata| {
        let id = c.id.0;
        let db = app.db.clone();
        async move {
            sqlx::query_scalar::<_, Option<i64>>(
                "SELECT sha256_checked_at FROM clips WHERE id = $1",
            )
            .bind(id)
            .fetch_one(&db)
            .await
            .unwrap()
        }
    };
    let before: Vec<_> = {
        let mut v = vec![];
        for (_, c) in &clips {
            v.push(verified_at(c).await);
        }
        v
    };
    for (_, c) in &clips {
        let item = admin_item(&app, &admin, c).await;
        assert_eq!(item.sha256_verification, Sha256Verification::Verified);
        assert!(matches!(item.clip.upload, UploadStatus::Uploaded { .. }));
        assert_eq!(item.file_audio_check, None);
    }
    let page: Page<AdminClipItem> = app
        .get(&admin, "/v1/admin/highlights")
        .await
        .json()
        .await
        .unwrap();
    for (_, c) in &clips {
        assert!(page.items.iter().any(|i| i.clip.id == c.id), "in queue");
    }

    // The verifier pass records the checks and clears the flags.
    let rep = recheck_once(&app.state).await.unwrap();
    assert_eq!((rep.claimed, rep.checked, rep.failed), (3, 3, 0), "{rep:?}");
    for (i, (user, c)) in clips.iter().enumerate() {
        let item = admin_item(&app, &admin, c).await;
        assert_eq!(item.sha256_verification, Sha256Verification::Verified);
        assert_eq!(item.quarantined_at, None);
        let check = item.file_audio_check.expect("checked");
        assert_eq!(check.outcome, FileAudioCheckOutcome::Checked);
        let voice = i == 1;
        assert_eq!(check.contains_private_audio, Some(voice));
        assert_eq!(check.declared_understates, voice);
        assert_eq!(item.contains_private_audio, voice);
        // sha256 verification time untouched; users still see nothing of it.
        assert_eq!(verified_at(c).await, before[i]);
        let own = app.get(user, &format!("/v1/clips/{}", c.id)).await;
        assert!(!own.text().await.unwrap().contains("file_audio"));
    }
    let flags: i64 =
        sqlx::query_scalar("SELECT count(*) FROM clips WHERE file_audio_recheck_requested")
            .fetch_one(&app.db)
            .await
            .unwrap();
    assert_eq!(flags, 0);
    // Nothing left to do; ineligible clips were never marked.
    assert_eq!(recheck_once(&app.state).await.unwrap().claimed, 0);
    let r = request_file_audio_recheck(&app.db, 100).await.unwrap();
    assert_eq!((r.marked, r.awaiting, r.remaining), (0, 0, 0));
    for c in [&pending, &quarantined] {
        let (flag, outcome): (bool, Option<String>) = sqlx::query_as(
            "SELECT file_audio_recheck_requested, file_audio_outcome FROM clips WHERE id = $1",
        )
        .bind(c.id.0)
        .fetch_one(&app.db)
        .await
        .unwrap();
        assert!(!flag && outcome.is_none());
    }
}

#[tokio::test]
async fn recheck_gives_up_on_a_changed_or_missing_object_without_touching_verification() {
    let app = TestApp::spawn().await;
    let admin = app.login_as(ADMIN, &[Role::Admin]).await;
    let mut ids = vec![];
    for i in 0..2u8 {
        let user = app.login(76561198000000100 + u64::from(i)).await;
        let b = [CLEAN, &[0, 0, 0, 9, b'f', b'r', b'e', b'e', i]].concat();
        let c = upload_object(&app, &user, &b, i + 1).await;
        ids.push((c, user.user_id));
    }
    let rep = csl_api::verifier::run_once(&app.state).await.unwrap();
    assert_eq!(rep.verified, 2, "{rep:?}");
    for (c, _) in &ids {
        forget_check(&app, c).await;
    }
    // Clip 0: the stored object is gone. Clip 1: the recorded hash no longer matches the bytes.
    let key: String = sqlx::query_scalar("SELECT object_key FROM clips WHERE id = $1")
        .bind(ids[0].0.id.0)
        .fetch_one(&app.db)
        .await
        .unwrap();
    app.store.delete(&key).await.unwrap();
    sqlx::query("UPDATE clips SET sha256 = $2 WHERE id = $1")
        .bind(ids[1].0.id.0)
        .bind("ab".repeat(32))
        .execute(&app.db)
        .await
        .unwrap();

    let r = request_file_audio_recheck(&app.db, 10).await.unwrap();
    assert_eq!(r.marked, 2);
    let rep = recheck_once(&app.state).await.unwrap();
    assert_eq!((rep.claimed, rep.checked, rep.failed), (2, 0, 2), "{rep:?}");
    assert_eq!(audit_count(&app, AUDIT_RECHECK_FAILED).await, 2);
    for (c, _) in &ids {
        let item = admin_item(&app, &admin, c).await;
        // Still verified and uploaded; no check recorded.
        assert_eq!(item.sha256_verification, Sha256Verification::Verified);
        assert!(matches!(item.clip.upload, UploadStatus::Uploaded { .. }));
        assert_eq!(item.file_audio_check, None);
        let (flag, failed_at): (bool, Option<i64>) = sqlx::query_as(
            "SELECT file_audio_recheck_requested, file_audio_recheck_failed_at FROM clips WHERE id = $1",
        )
        .bind(c.id.0)
        .fetch_one(&app.db)
        .await
        .unwrap();
        assert!(!flag && failed_at.is_some());
    }
    // A new request marks them again, after any fresh clips.
    let r = request_file_audio_recheck(&app.db, 10).await.unwrap();
    assert_eq!(r.marked, 2);
}

#[tokio::test]
async fn migration_adds_recheck_columns_with_safe_defaults() {
    let app = TestApp::spawn().await;
    let user = app.login(76561198000000200).await;
    let c = upload_object(&app, &user, CLEAN, 1).await;
    let (flag, attempts, next, failed): (bool, i32, i64, Option<i64>) = sqlx::query_as(
        "SELECT file_audio_recheck_requested, file_audio_recheck_attempts,
                file_audio_recheck_next_at, file_audio_recheck_failed_at FROM clips WHERE id = $1",
    )
    .bind(c.id.0)
    .fetch_one(&app.db)
    .await
    .unwrap();
    assert_eq!((flag, attempts, next, failed), (false, 0, 0, None));
}
