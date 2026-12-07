//! T2.39 (F-67): clips verified before the SEC-305 file audio check existed get a check through
//! an operator-marked, bounded recheck that never changes their verification state.
mod common;

use common::*;
use csl_api::store::Store;
use csl_api::verifier::{
    AUDIT_FILE_AUDIO_UNDERSTATED, AUDIT_RECHECK_FAILED, AUDIT_RECHECK_REQUESTED, RecheckOptions,
    RecheckRequest, recheck_once, request_file_audio_recheck,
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

async fn request(app: &TestApp, limit: i64, include_failed: bool) -> RecheckRequest {
    request_file_audio_recheck(
        &app.db,
        RecheckOptions {
            limit,
            include_failed,
            operator: "tester@testhost",
        },
    )
    .await
    .unwrap()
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
    let r = request(&app, 2, false).await;
    assert_eq!((r.marked, r.awaiting, r.remaining), (2, 2, 1));
    assert_eq!(audit_count(&app, AUDIT_RECHECK_REQUESTED).await, 1);
    // Calling again before the verifier ran marks only the rest (idempotent, no double mark).
    let r = request(&app, 2, false).await;
    assert_eq!((r.marked, r.awaiting, r.remaining), (1, 3, 0));
    let r = request(&app, 2, false).await;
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
    let r = request(&app, 100, false).await;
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
async fn recheck_gives_up_on_a_missing_object_and_quarantines_a_changed_one() {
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
    let key = |i: usize| {
        let id = ids[i].0.id.0;
        let db = app.db.clone();
        async move {
            sqlx::query_scalar::<_, String>("SELECT object_key FROM clips WHERE id = $1")
                .bind(id)
                .fetch_one(&db)
                .await
                .unwrap()
        }
    };
    let key0 = key(0).await;
    let key1 = key(1).await;
    app.store.delete(&key0).await.unwrap();
    sqlx::query("UPDATE clips SET sha256 = $2 WHERE id = $1")
        .bind(ids[1].0.id.0)
        .bind("ab".repeat(32))
        .execute(&app.db)
        .await
        .unwrap();

    let r = request(&app, 10, false).await;
    assert_eq!(r.marked, 2);
    // R-10: the request audit row says who, how many and which clips.
    let details: serde_json::Value = sqlx::query_scalar(
        "SELECT details FROM audit_log WHERE action = $1 ORDER BY at DESC LIMIT 1",
    )
    .bind(AUDIT_RECHECK_REQUESTED)
    .fetch_one(&app.db)
    .await
    .unwrap();
    assert_eq!(details["operator"], "tester@testhost");
    assert_eq!(details["marked"], 2);
    assert_eq!(details["include_failed"], false);
    let mut want = [ids[0].0.id.to_string(), ids[1].0.id.to_string()];
    want.sort();
    let got = [
        details["first_clip_id"].as_str().unwrap().to_owned(),
        details["last_clip_id"].as_str().unwrap().to_owned(),
    ];
    assert!(
        want.contains(&got[0]) && want.contains(&got[1]),
        "{details}"
    );
    assert!(details["uploaded_at_min"].is_i64() && details["uploaded_at_max"].is_i64());

    let rep = recheck_once(&app.state).await.unwrap();
    assert_eq!((rep.claimed, rep.checked, rep.failed), (2, 0, 2), "{rep:?}");
    assert_eq!(audit_count(&app, AUDIT_RECHECK_FAILED).await, 2);
    for (c, _) in &ids {
        let (flag, failed_at): (bool, Option<i64>) = sqlx::query_as(
            "SELECT file_audio_recheck_requested, file_audio_recheck_failed_at FROM clips WHERE id = $1",
        )
        .bind(c.id.0)
        .fetch_one(&app.db)
        .await
        .unwrap();
        assert!(!flag && failed_at.is_some());
        assert_eq!(admin_item(&app, &admin, c).await.file_audio_check, None);
    }
    // Missing object: still verified and uploaded.
    let item = admin_item(&app, &admin, &ids[0].0).await;
    assert_eq!(item.sha256_verification, Sha256Verification::Verified);
    assert!(matches!(item.clip.upload, UploadStatus::Uploaded { .. }));
    assert_eq!(item.quarantined_at, None);

    // R-03: changed bytes are handled like the main verifier's mismatch: quarantined (hidden,
    // object deleted, audit), not left verified and public.
    let item = admin_item(&app, &admin, &ids[1].0).await;
    assert_eq!(item.sha256_verification, Sha256Verification::Mismatch);
    assert!(item.quarantined_at.is_some());
    assert!(!matches!(item.clip.upload, UploadStatus::Uploaded { .. }));
    assert!(
        app.store.head(&key1).await.unwrap().is_none(),
        "object deleted"
    );
    let q: serde_json::Value = sqlx::query_scalar(
        "SELECT details FROM audit_log WHERE action = 'clip.quarantine' AND target_id = $1",
    )
    .bind(ids[1].0.id.to_string())
    .fetch_one(&app.db)
    .await
    .unwrap();
    assert_eq!(q["reason"], "sha256_mismatch");
    assert_eq!(q["detected_by"], "file_audio_recheck");
    assert_eq!(q["declared_sha256"], "ab".repeat(32));
    assert_ne!(q["actual_sha256"], q["declared_sha256"]);

    // R-04: the gave-up clip is not marked again, and the backlog reads as done.
    let r = request(&app, 10, false).await;
    assert_eq!(
        (r.marked, r.awaiting, r.remaining, r.gave_up),
        (0, 0, 0, 1),
        "{r:?}"
    );
    // An explicit retry marks it once more (it fails again).
    let r = request(&app, 10, true).await;
    assert_eq!((r.marked, r.awaiting, r.remaining), (1, 1, 0), "{r:?}");
    let rep = recheck_once(&app.state).await.unwrap();
    assert_eq!((rep.claimed, rep.failed), (1, 1), "{rep:?}");
    assert_eq!(audit_count(&app, AUDIT_RECHECK_FAILED).await, 3);
    let r = request(&app, 10, false).await;
    assert_eq!((r.marked, r.awaiting, r.remaining), (0, 0, 0));
}

/// R-05: clips whose stored outcome is unreadable can be rechecked once; a recheck that stays
/// unreadable is final, so the operator's loop ends (R-04).
#[tokio::test]
async fn unreadable_outcomes_are_rechecked_once_and_the_loop_terminates() {
    let app = TestApp::spawn().await;
    let admin = app.login_as(ADMIN, &[Role::Admin]).await;
    let user = app.login(76561198000000300).await;
    let user2 = app.login(76561198000000301).await;
    // Clip A: readable file, but an older build recorded `beyond_scan_limit`.
    let a = upload_object(&app, &user, CLEAN, 1).await;
    // Clip B: two top-level moov boxes (malformed whatever the scanner does).
    let moov_at = CLEAN.windows(4).position(|w| w == b"moov").unwrap() - 4;
    let moov_len = u32::from_be_bytes(CLEAN[moov_at..moov_at + 4].try_into().unwrap()) as usize;
    let two = [CLEAN, &CLEAN[moov_at..moov_at + moov_len]].concat();
    let b = upload_object(&app, &user2, &two, 2).await;
    let rep = csl_api::verifier::run_once(&app.state).await.unwrap();
    assert_eq!(rep.verified, 2, "{rep:?}");
    let outcome = |c: &ClipMetadata| {
        let (id, db) = (c.id.0, app.db.clone());
        async move {
            sqlx::query_scalar::<_, Option<String>>(
                "SELECT file_audio_outcome FROM clips WHERE id = $1",
            )
            .bind(id)
            .fetch_one(&db)
            .await
            .unwrap()
        }
    };
    assert_eq!(outcome(&a).await.as_deref(), Some("checked"));
    assert_eq!(outcome(&b).await.as_deref(), Some("malformed"));
    sqlx::query(
        "UPDATE clips SET file_audio_outcome = 'beyond_scan_limit', file_private_audio = NULL
         WHERE id = $1",
    )
    .bind(a.id.0)
    .execute(&app.db)
    .await
    .unwrap();

    // Both are eligible (unreadable outcome, never rechecked); a clean `checked` one is not.
    let r = request(&app, 10, false).await;
    assert_eq!((r.marked, r.awaiting, r.remaining), (2, 2, 0), "{r:?}");
    let rep = recheck_once(&app.state).await.unwrap();
    assert_eq!((rep.claimed, rep.checked, rep.failed), (2, 2, 0), "{rep:?}");
    assert_eq!(outcome(&a).await.as_deref(), Some("checked"));
    assert_eq!(outcome(&b).await.as_deref(), Some("malformed"));
    let item = admin_item(&app, &admin, &a).await;
    assert_eq!(
        item.file_audio_check.unwrap().contains_private_audio,
        Some(false)
    );
    // B is still unreadable but was rechecked: not eligible again, so "done" is reachable.
    let r = request(&app, 10, false).await;
    assert_eq!(
        (r.marked, r.awaiting, r.remaining, r.gave_up),
        (0, 0, 0, 0),
        "{r:?}"
    );
    assert_eq!(recheck_once(&app.state).await.unwrap().claimed, 0);
}

/// R-11: a recorded check that says the declaration understates the file leaves an audit row
/// (target = the clip), from the verifier and from the recheck.
#[tokio::test]
async fn understated_declarations_are_audited() {
    let app = TestApp::spawn().await;
    let user = app.login(76561198000000400).await;
    let user2 = app.login(76561198000000401).await;
    let voice = upload_object(&app, &user, VOICE, 1).await;
    let clean = upload_object(&app, &user2, CLEAN, 2).await;
    let rep = csl_api::verifier::run_once(&app.state).await.unwrap();
    assert_eq!(rep.verified, 2, "{rep:?}");
    let rows = |c: &ClipMetadata| {
        let (id, db) = (c.id.to_string(), app.db.clone());
        async move {
            sqlx::query_scalar::<_, serde_json::Value>(
                "SELECT details FROM audit_log WHERE action = $1 AND target_type = 'clip'
                   AND target_id = $2 AND actor_user_id IS NULL",
            )
            .bind(AUDIT_FILE_AUDIO_UNDERSTATED)
            .bind(id)
            .fetch_all(&db)
            .await
            .unwrap()
        }
    };
    let v = rows(&voice).await;
    assert_eq!(v.len(), 1, "{v:?}");
    assert_eq!(v[0]["source"], "verifier");
    assert_eq!(v[0]["outcome"], "checked");
    assert!(rows(&clean).await.is_empty());
    // And from a recheck.
    forget_check(&app, &voice).await;
    request(&app, 10, false).await;
    recheck_once(&app.state).await.unwrap();
    let v = rows(&voice).await;
    assert_eq!(v.len(), 2, "{v:?}");
    assert!(v.iter().any(|d| d["source"] == "recheck"));
    assert!(rows(&clean).await.is_empty());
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
