mod common;

use common::*;
use csl_contracts::api::{
    ApiError, ApiErrorCode, ClipConflict, CompleteUploadRequest, CompletedPart,
    CreateUploadRequest, CreateUploadResponse, Page, PresignPartsRequest, PresignPartsResponse,
    RegisterClipRequest, Role,
};
use csl_contracts::clip::{ClipMetadata, MatchContext, UploadStatus};
use csl_contracts::highlight::{HighlightKind, HighlightSource};
use csl_contracts::ids::ClipId;
use std::sync::atomic::Ordering;

const MIB: u64 = 1024 * 1024;
const P1: u64 = 76561198000000001;
const P2: u64 = 76561198000000002;
const P3: u64 = 76561198000000003;

fn create_req(c: &ClipMetadata) -> CreateUploadRequest {
    CreateUploadRequest {
        size_bytes: c.size_bytes,
        sha256: c.sha256.clone().unwrap(),
        content_type: "video/mp4".into(),
    }
}

async fn start_upload(app: &TestApp, s: &Session, c: &ClipMetadata) -> CreateUploadResponse {
    let r = app
        .post_json(s, &format!("/v1/clips/{}/upload", c.id), &create_req(c))
        .await;
    assert_eq!(r.status(), 200, "{}", r.text().await.unwrap());
    r.json().await.unwrap()
}

#[tokio::test]
async fn register_clip_is_idempotent_and_sanitised() {
    let app = TestApp::spawn().await;
    let s = app.login(P1).await;
    let clip = sample_clip(1, 40 * MIB);
    // The dedicated DTO (ADR-0011); later calls post a legacy full `ClipMetadata` body, which
    // must still be accepted with owner/local_path/upload ignored.
    let req = RegisterClipRequest::from_clip(&clip, clip.sha256.clone().unwrap());
    let r = app.post_json(&s, "/v1/clips", &req).await;
    assert_eq!(r.status(), 201);
    let stored: ClipMetadata = r.json().await.unwrap();
    assert_eq!(stored.id, clip.id);
    assert_eq!(stored.owner, Some(s.user_id));
    assert_eq!(stored.local_path, None, "local paths are never stored");
    assert_eq!(stored.upload, UploadStatus::NotUploaded);
    assert_eq!(stored.title, clip.title);

    // same id again: idempotent
    let r = app.post_json(&s, "/v1/clips", &clip).await;
    assert_eq!(r.status(), 200);
    assert_eq!(r.json::<ClipMetadata>().await.unwrap().id, clip.id);

    // another user cannot take over the id
    let other = app.login(P2).await;
    let r = app.post_json(&other, "/v1/clips", &clip).await;
    assert_eq!(r.status(), 409);

    // same content under a new id: 409 carrying the existing clip
    let mut dup = sample_clip(1, 40 * MIB);
    dup.sha256 = clip.sha256.clone();
    let r = app.post_json(&s, "/v1/clips", &dup).await;
    assert_eq!(r.status(), 409);
    let body: serde_json::Value = r.json().await.unwrap();
    assert_eq!(body["code"], "duplicate_clip");
    let conflict: ClipConflict = serde_json::from_value(body.clone()).unwrap();
    assert_eq!(conflict.existing_clip_id, clip.id);
    assert_eq!(conflict.existing.map(|e| e.id), Some(clip.id));
    let as_error: ApiError = serde_json::from_value(body).unwrap();
    assert_eq!(as_error.kind(), ApiErrorCode::DuplicateClip);
    // ...but a different user may upload identical content
    let r = app.post_json(&other, "/v1/clips", &dup).await;
    assert_eq!(r.status(), 201);

    // client-supplied client state is ignored
    let mut cheat = sample_clip(2, MIB);
    cheat.upload = UploadStatus::Uploaded { uploaded_at: 1 };
    cheat.owner = Some(other.user_id);
    let stored: ClipMetadata = app
        .post_json(&s, "/v1/clips", &cheat)
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(stored.upload, UploadStatus::NotUploaded);
    assert_eq!(stored.owner, Some(s.user_id));
}

#[tokio::test]
async fn register_validates_input() {
    let app = TestApp::spawn_with(|c| {
        c.max_clip_bytes = 100 * MIB;
        c.user_quota_bytes = 200 * MIB;
    })
    .await;
    let s = app.login(P1).await;
    let bad: Vec<(&str, ClipMetadata, u16)> = vec![
        (
            "empty title",
            ClipMetadata {
                title: "  ".into(),
                ..sample_clip(1, MIB)
            },
            400,
        ),
        ("zero size", sample_clip(1, 0), 400),
        ("too big", sample_clip(1, 101 * MIB), 413),
        (
            "bad sha",
            ClipMetadata {
                sha256: Some("xyz".into()),
                ..sample_clip(1, MIB)
            },
            400,
        ),
        (
            "zero duration",
            ClipMetadata {
                duration_ms: 0,
                ..sample_clip(1, MIB)
            },
            400,
        ),
        (
            "many tags",
            ClipMetadata {
                tags: vec!["t".into(); 21],
                ..sample_clip(1, MIB)
            },
            400,
        ),
    ];
    for (name, clip, status) in bad {
        let r = app.post_json(&s, "/v1/clips", &clip).await;
        assert_eq!(r.status().as_u16(), status, "{name}");
        let e: ApiError = r.json().await.unwrap();
        assert!(
            e.code == "validation_failed" || e.code == "too_large",
            "{name}: {}",
            e.code
        );
    }
    // malformed body
    let r = app
        .client
        .post(app.url("/v1/clips"))
        .bearer_auth(s.bearer())
        .header("content-type", "application/json")
        .body("{\"id\": 1}")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 400);
    // oversized body
    let huge = vec![b' '; 300 * 1024];
    let r = app
        .client
        .post(app.url("/v1/clips"))
        .bearer_auth(s.bearer())
        .header("content-type", "application/json")
        .body(huge)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 413);
    assert_eq!(r.json::<ApiError>().await.unwrap().code, "too_large");
    // unauthenticated
    let r = app
        .client
        .post(app.url("/v1/clips"))
        .json(&sample_clip(1, MIB))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401);
}

#[tokio::test]
async fn list_paginates_own_clips_only() {
    let app = TestApp::spawn().await;
    let s = app.login(P1).await;
    let other = app.login(P2).await;
    let mut ids = vec![];
    for i in 0..5u8 {
        let mut c = sample_clip(i + 10, MIB);
        c.created_at = 1_700_000_000_000 + i64::from(i) * 1000;
        ids.push(c.id);
        register_clip(&app, &s, &c).await;
    }
    register_clip(&app, &other, &sample_clip(99, MIB)).await;

    let mut seen = vec![];
    let mut cursor: Option<String> = None;
    let mut pages = 0;
    loop {
        let path = match &cursor {
            Some(c) => format!("/v1/clips?limit=2&cursor={c}"),
            None => "/v1/clips?limit=2".into(),
        };
        let page: Page<ClipMetadata> = app.get(&s, &path).await.json().await.unwrap();
        assert!(page.items.len() <= 2);
        seen.extend(page.items.iter().map(|c| c.id));
        pages += 1;
        match page.next_cursor {
            Some(c) => cursor = Some(c),
            None => break,
        }
    }
    assert_eq!(pages, 3);
    ids.reverse(); // newest first
    assert_eq!(seen, ids);
    assert_eq!(app.get(&s, "/v1/clips?cursor=garbage").await.status(), 400);
}

#[tokio::test]
async fn get_clip_access_rules() {
    let app = TestApp::spawn().await;
    let owner = app.login(P1).await;
    let stranger = app.login(P2).await;
    let editor = app.login_as(P3, &[Role::Editor]).await;
    let c = register_clip(&app, &owner, &sample_clip(1, MIB)).await;
    let path = format!("/v1/clips/{}", c.id);
    assert_eq!(app.get(&owner, &path).await.status(), 200);
    assert_eq!(app.get(&editor, &path).await.status(), 200);
    assert_eq!(
        app.get(&stranger, &path).await.status(),
        404,
        "no existence oracle"
    );
    assert_eq!(
        app.get(&owner, &format!("/v1/clips/{}", uuid::Uuid::new_v4()))
            .await
            .status(),
        404
    );
}

#[tokio::test]
async fn full_upload_lifecycle_with_resume() {
    let app = TestApp::spawn().await;
    let s = app.login(P1).await;
    let c = register_clip(&app, &s, &sample_clip(1, 40 * MIB)).await;

    let up = start_upload(&app, &s, &c).await;
    assert_eq!((up.part_size, up.part_count), (16 * MIB, 3));
    assert!(up.completed_parts.is_empty());
    let provider = provider_id(&app, up.upload_id.0).await;

    // presign: valid parts, TTL <= 15 min, only in-range numbers
    let r = app
        .post_json(
            &s,
            &format!("/v1/uploads/{}/parts", up.upload_id),
            &PresignPartsRequest {
                part_numbers: vec![1, 2, 3],
            },
        )
        .await;
    assert_eq!(r.status(), 200);
    let presigned: PresignPartsResponse = r.json().await.unwrap();
    assert_eq!(presigned.parts.len(), 3);
    for p in &presigned.parts {
        let ttl = p.expires_at - now_ms();
        assert!(ttl > 0 && ttl <= 15 * 60_000 + 2_000, "{ttl}");
        assert!(p.url.contains(&format!("partNumber={}", p.part_number)));
    }
    assert!(
        app.store
            .calls()
            .iter()
            .all(|c| !c.starts_with("presign_part") || c.ends_with(":900"))
    );
    for bad in [vec![0], vec![4], vec![1, 99], vec![]] {
        let r = app
            .post_json(
                &s,
                &format!("/v1/uploads/{}/parts", up.upload_id),
                &PresignPartsRequest {
                    part_numbers: bad.clone(),
                },
            )
            .await;
        assert_eq!(r.status(), 400, "{bad:?}");
    }

    // upload part 1 and 2, then "crash": resume reports them
    let e1 = app.store.put_part(&provider, 1, up.part_size);
    let e2 = app.store.put_part(&provider, 2, up.part_size);
    let resumed = start_upload(&app, &s, &c).await;
    assert_eq!(resumed.upload_id, up.upload_id);
    assert_eq!(
        resumed.completed_parts,
        vec![
            CompletedPart {
                part_number: 1,
                etag: e1.clone()
            },
            CompletedPart {
                part_number: 2,
                etag: e2.clone()
            }
        ]
    );

    // incomplete / duplicate / unknown parts are rejected
    let complete = |parts: Vec<CompletedPart>| CompleteUploadRequest { parts };
    let path = format!("/v1/uploads/{}/complete", up.upload_id);
    let r = app
        .post_json(&s, &path, &complete(resumed.completed_parts.clone()))
        .await;
    assert_eq!(r.status(), 400, "part 3 missing");
    let dup = vec![
        CompletedPart {
            part_number: 1,
            etag: e1.clone(),
        },
        CompletedPart {
            part_number: 1,
            etag: e1.clone(),
        },
        CompletedPart {
            part_number: 2,
            etag: e2.clone(),
        },
    ];
    assert_eq!(app.post_json(&s, &path, &complete(dup)).await.status(), 400);
    let oob = vec![CompletedPart {
        part_number: 9,
        etag: e1.clone(),
    }];
    assert_eq!(app.post_json(&s, &path, &complete(oob)).await.status(), 400);

    // another user cannot touch the upload
    let other = app.login(P2).await;
    assert_eq!(
        app.post_json(&other, &path, &complete(vec![]))
            .await
            .status(),
        404
    );
    assert_eq!(
        app.post_json(
            &other,
            &format!("/v1/uploads/{}/parts", up.upload_id),
            &PresignPartsRequest {
                part_numbers: vec![1]
            }
        )
        .await
        .status(),
        404
    );
    assert_eq!(
        app.delete(&other, &format!("/v1/uploads/{}", up.upload_id))
            .await
            .status(),
        404
    );

    // wrong etag is caught by the store
    let e3 = app.store.put_part(&provider, 3, 40 * MIB - 2 * 16 * MIB);
    let bad_etag = vec![
        CompletedPart {
            part_number: 1,
            etag: "\"forged\"".into(),
        },
        CompletedPart {
            part_number: 2,
            etag: e2.clone(),
        },
        CompletedPart {
            part_number: 3,
            etag: e3.clone(),
        },
    ];
    assert_eq!(
        app.post_json(&s, &path, &complete(bad_etag)).await.status(),
        400
    );

    // success
    let all = vec![
        CompletedPart {
            part_number: 1,
            etag: e1,
        },
        CompletedPart {
            part_number: 2,
            etag: e2,
        },
        CompletedPart {
            part_number: 3,
            etag: e3,
        },
    ];
    let r = app.post_json(&s, &path, &complete(all.clone())).await;
    assert_eq!(r.status(), 200, "{}", r.text().await.unwrap_or_default());
    let done: ClipMetadata = app
        .post_json(&s, &path, &complete(all))
        .await
        .json()
        .await
        .unwrap();
    assert!(
        matches!(done.upload, UploadStatus::Uploaded { .. }),
        "complete is idempotent"
    );
    assert_eq!(
        app.store
            .object_size(&format!("clips/{}/{}.mp4", s.user_id, c.id)),
        Some(40 * MIB)
    );
    let got: ClipMetadata = app
        .get(&s, &format!("/v1/clips/{}", c.id))
        .await
        .json()
        .await
        .unwrap();
    assert!(matches!(got.upload, UploadStatus::Uploaded { .. }));

    // no second upload for an uploaded clip
    let r = app
        .post_json(&s, &format!("/v1/clips/{}/upload", c.id), &create_req(&c))
        .await;
    assert_eq!(r.status(), 409);
    // parts can no longer be presigned
    let r = app
        .post_json(
            &s,
            &format!("/v1/uploads/{}/parts", up.upload_id),
            &PresignPartsRequest {
                part_numbers: vec![1],
            },
        )
        .await;
    assert_eq!(r.status(), 409);
}

#[tokio::test]
async fn upload_request_validation() {
    let app = TestApp::spawn_with(|c| {
        c.max_clip_bytes = 100 * MIB;
        c.user_quota_bytes = 100 * MIB;
    })
    .await;
    let s = app.login(P1).await;
    let c = register_clip(&app, &s, &sample_clip(1, 60 * MIB)).await;
    let path = format!("/v1/clips/{}/upload", c.id);
    let mut r = create_req(&c);
    r.content_type = "application/zip".into();
    assert_eq!(app.post_json(&s, &path, &r).await.status(), 400);
    let mut r = create_req(&c);
    r.size_bytes += 1;
    assert_eq!(app.post_json(&s, &path, &r).await.status(), 400);
    let mut r = create_req(&c);
    r.sha256 = "ab".repeat(32);
    assert_eq!(app.post_json(&s, &path, &r).await.status(), 400);
    let mut r = create_req(&c);
    r.size_bytes = 200 * MIB;
    assert_eq!(app.post_json(&s, &path, &r).await.status(), 413);
    // unknown / foreign clips
    let other = app.login(P2).await;
    assert_eq!(
        app.post_json(&other, &path, &create_req(&c)).await.status(),
        404
    );

    // quota: 60 MiB uploaded, a second 60 MiB clip would exceed 100 MiB
    upload_clip(&app, &s, &c).await;
    let c2 = register_clip(&app, &s, &sample_clip(2, 60 * MIB)).await;
    let r = app
        .post_json(&s, &format!("/v1/clips/{}/upload", c2.id), &create_req(&c2))
        .await;
    assert_eq!(r.status(), 413);
    assert!(
        r.json::<ApiError>()
            .await
            .unwrap()
            .message
            .contains("quota")
    );
}

#[tokio::test]
async fn size_mismatch_discards_object() {
    let app = TestApp::spawn().await;
    let s = app.login(P1).await;
    let c = register_clip(&app, &s, &sample_clip(1, 20 * MIB)).await;
    let up = start_upload(&app, &s, &c).await;
    let provider = provider_id(&app, up.upload_id.0).await;
    let e1 = app.store.put_part(&provider, 1, 16 * MIB);
    let e2 = app.store.put_part(&provider, 2, 4 * MIB);
    app.store.size_skew.store(-1, Ordering::SeqCst);
    let r = app
        .post_json(
            &s,
            &format!("/v1/uploads/{}/complete", up.upload_id),
            &CompleteUploadRequest {
                parts: vec![
                    CompletedPart {
                        part_number: 1,
                        etag: e1,
                    },
                    CompletedPart {
                        part_number: 2,
                        etag: e2,
                    },
                ],
            },
        )
        .await;
    assert_eq!(r.status(), 400);
    assert_eq!(
        app.store
            .object_size(&format!("clips/{}/{}.mp4", s.user_id, c.id)),
        None
    );
    let got: ClipMetadata = app
        .get(&s, &format!("/v1/clips/{}", c.id))
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(got.upload, UploadStatus::NotUploaded);
    // a fresh upload can be started afterwards
    app.store.size_skew.store(0, Ordering::SeqCst);
    let again = start_upload(&app, &s, &c).await;
    assert_ne!(again.upload_id, up.upload_id);
}

#[tokio::test]
async fn storage_failure_is_reported_as_bad_gateway() {
    let app = TestApp::spawn().await;
    let s = app.login(P1).await;
    let c = register_clip(&app, &s, &sample_clip(1, 5 * MIB)).await;
    let up = start_upload(&app, &s, &c).await;
    let provider = provider_id(&app, up.upload_id.0).await;
    let e1 = app.store.put_part(&provider, 1, 5 * MIB);
    app.store.fail_complete.store(true, Ordering::SeqCst);
    let r = app
        .post_json(
            &s,
            &format!("/v1/uploads/{}/complete", up.upload_id),
            &CompleteUploadRequest {
                parts: vec![CompletedPart {
                    part_number: 1,
                    etag: e1,
                }],
            },
        )
        .await;
    assert_eq!(r.status(), 502);
    let e: ApiError = r.json().await.unwrap();
    assert!(
        !e.message.contains("injected"),
        "backend detail must not leak"
    );
}

#[tokio::test]
async fn expired_provider_session_restarts_upload() {
    let app = TestApp::spawn().await;
    let s = app.login(P1).await;
    let c = register_clip(&app, &s, &sample_clip(1, 20 * MIB)).await;
    let up = start_upload(&app, &s, &c).await;
    let provider = provider_id(&app, up.upload_id.0).await;
    app.store.expire_upload(&provider);
    let again = start_upload(&app, &s, &c).await;
    assert_ne!(again.upload_id, up.upload_id);
    let state: String = sqlx::query_scalar("SELECT state FROM uploads WHERE id = $1")
        .bind(up.upload_id.0)
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert_eq!(state, "aborted");
}

#[tokio::test]
async fn abort_and_delete() {
    let app = TestApp::spawn().await;
    let s = app.login(P1).await;
    let c = register_clip(&app, &s, &sample_clip(1, 20 * MIB)).await;
    let up = start_upload(&app, &s, &c).await;
    let provider = provider_id(&app, up.upload_id.0).await;
    assert!(app.store.has_upload(&provider));
    assert_eq!(
        app.delete(&s, &format!("/v1/uploads/{}", up.upload_id))
            .await
            .status(),
        204
    );
    assert!(!app.store.has_upload(&provider));
    assert_eq!(
        app.delete(&s, &format!("/v1/uploads/{}", up.upload_id))
            .await
            .status(),
        204,
        "idempotent"
    );
    let got: ClipMetadata = app
        .get(&s, &format!("/v1/clips/{}", c.id))
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(got.upload, UploadStatus::NotUploaded);
    let r = app
        .post_json(
            &s,
            &format!("/v1/uploads/{}/parts", up.upload_id),
            &PresignPartsRequest {
                part_numbers: vec![1],
            },
        )
        .await;
    assert_eq!(r.status(), 409);

    // delete: owner removes row + object; strangers cannot; admin can
    let uploaded = upload_clip(&app, &s, &c).await;
    let key = format!("clips/{}/{}.mp4", s.user_id, c.id);
    assert!(app.store.object_size(&key).is_some());
    let stranger = app.login(P2).await;
    let editor = app.login_as(P3, &[Role::Editor]).await;
    assert_eq!(
        app.delete(&stranger, &format!("/v1/clips/{}", uploaded.id))
            .await
            .status(),
        404
    );
    assert_eq!(
        app.delete(&editor, &format!("/v1/clips/{}", uploaded.id))
            .await
            .status(),
        403
    );
    assert_eq!(
        app.delete(&s, &format!("/v1/clips/{}", uploaded.id))
            .await
            .status(),
        204
    );
    assert!(app.store.object_size(&key).is_none());
    assert_eq!(
        app.get(&s, &format!("/v1/clips/{}", uploaded.id))
            .await
            .status(),
        404
    );

    let c2 = register_clip(&app, &s, &sample_clip(7, MIB)).await;
    let admin = app.login_as(76561198000000009, &[Role::Admin]).await;
    assert_eq!(
        app.delete(&admin, &format!("/v1/clips/{}", c2.id))
            .await
            .status(),
        204
    );
    let audited: i64 =
        sqlx::query_scalar("SELECT count(*) FROM audit_log WHERE action = 'clip.delete'")
            .fetch_one(&app.db)
            .await
            .unwrap();
    assert_eq!(
        audited, 1,
        "only the admin deletion of someone else's clip is audited"
    );
}

#[tokio::test]
async fn presign_is_rate_limited_per_user() {
    let app = TestApp::spawn_with(|c| c.rl_presign_user_per_min = 2).await;
    let s = app.login(P1).await;
    let other = app.login(P2).await;
    let c = register_clip(&app, &s, &sample_clip(1, 20 * MIB)).await;
    let up = start_upload(&app, &s, &c).await;
    let path = format!("/v1/uploads/{}/parts", up.upload_id);
    let body = PresignPartsRequest {
        part_numbers: vec![1],
    };
    assert_eq!(app.post_json(&s, &path, &body).await.status(), 200);
    assert_eq!(app.post_json(&s, &path, &body).await.status(), 200);
    let r = app.post_json(&s, &path, &body).await;
    assert_eq!(r.status(), 429);
    assert!(r.headers().contains_key("retry-after"));
    // limit is per user, not global
    let c2 = register_clip(&app, &other, &sample_clip(2, 20 * MIB)).await;
    let up2 = start_upload(&app, &other, &c2).await;
    assert_eq!(
        app.post_json(
            &other,
            &format!("/v1/uploads/{}/parts", up2.upload_id),
            &body
        )
        .await
        .status(),
        200
    );
}

// ------------------------------------------------------------------ verification via telemetry

async fn setup_telemetry(app: &TestApp) -> (Session, csl_contracts::ids::ServerId, String) {
    let admin = app.login_as(76561198000000099, &[Role::Admin]).await;
    let (sid, secret) = app.register_server(&admin, "eu-1").await;
    (admin, sid, secret)
}

#[tokio::test]
async fn highlight_is_verified_only_from_server_telemetry() {
    let app = TestApp::spawn().await;
    let (_admin, sid, secret) = setup_telemetry(&app).await;
    let s = app.login(P1).await;

    let k1 = kill(1, None, P1, P2);
    let k2 = kill(2, None, P1, P2);
    let r = app
        .send_batch(sid, &secret, &batch(sid, vec![k1.clone(), k2.clone()]))
        .await;
    assert_eq!(r.status(), 200);

    // ADR-0014: the server-authored highlight (as the highlight engine stored it).
    let server_h = highlight_for(P1, &[&k1, &k2], None);
    store_server_highlight(&app, &server_h).await;

    // genuine reference -> verified, content copied from the server row
    let mut clip = sample_clip(1, MIB);
    clip.highlight = Some(server_h.clone());
    let stored = register_clip(&app, &s, &clip).await;
    let h = stored.highlight.unwrap();
    assert_eq!(h.source, HighlightSource::Telemetry { verified: true });
    assert_eq!(
        (h.id, h.score, &h.kinds),
        (server_h.id, server_h.score, &server_h.kinds)
    );

    // a server highlight of another player is not the caller's
    let other_h = highlight_for(P2, &[&k1], None);
    store_server_highlight(&app, &other_h).await;
    let mut clip = sample_clip(2, MIB);
    clip.highlight = Some(other_h);
    let stored = register_clip(&app, &s, &clip).await;
    assert_eq!(stored.highlight, None);

    // unknown highlight id -> no highlight, not verified
    let mut clip = sample_clip(3, MIB);
    clip.highlight = Some(highlight_for(P1, &[&k1], None));
    let stored = register_clip(&app, &s, &clip).await;
    assert_eq!(stored.highlight, None);

    // manual highlights stay manual and are attributed to the caller
    let mut clip = sample_clip(4, MIB);
    let mut h = highlight_for(P2, &[&k1], None);
    h.source = HighlightSource::Manual;
    h.kinds = vec![HighlightKind::Manual];
    clip.highlight = Some(h);
    let stored = register_clip(&app, &s, &clip).await;
    let h = stored.highlight.unwrap();
    assert_eq!(h.source, HighlightSource::Manual);
    assert_eq!(h.player.0, P1);
}

/// ADR-0014 / SEC-002: a client cannot obtain `verified = true` with forged kinds or score,
/// neither through the deprecated full `highlight` body nor through `manual_highlight`.
#[tokio::test]
async fn forged_highlight_kinds_or_score_never_verify() {
    let app = TestApp::spawn().await;
    let (_admin, sid, secret) = setup_telemetry(&app).await;
    let s = app.login(P1).await;
    let k1 = kill(1, None, P1, P2);
    let k2 = kill(2, None, P1, P2);
    app.send_batch(sid, &secret, &batch(sid, vec![k1.clone(), k2.clone()]))
        .await;
    let server_h = highlight_for(P1, &[&k1, &k2], None);
    store_server_highlight(&app, &server_h).await;
    let verified_of = |id: ClipId| {
        let db = app.db.clone();
        async move {
            sqlx::query_scalar::<_, bool>("SELECT verified FROM clips WHERE id = $1")
                .bind(id.0)
                .fetch_one(&db)
                .await
                .unwrap()
        }
    };

    // 1. Legacy body citing real events with forged kinds/score and a fresh id: not verified.
    let mut forged = highlight_for(P1, &[&k1, &k2], None);
    forged.kinds = vec![HighlightKind::TeamWipe { team_size: 5 }];
    forged.score = 100.0;
    let mut clip = sample_clip(1, MIB);
    clip.highlight = Some(forged.clone());
    let r = app.post_json(&s, "/v1/clips", &clip).await;
    assert_eq!(r.status(), 201);
    let stored: ClipMetadata = r.json().await.unwrap();
    assert_eq!(stored.highlight, None, "forged content must not be stored");
    assert!(!verified_of(clip.id).await);

    // 2. Legacy body re-using the real highlight id but forged content: the server row wins.
    forged.id = server_h.id;
    let mut clip = sample_clip(2, MIB);
    clip.highlight = Some(forged.clone());
    let r = app.post_json(&s, "/v1/clips", &clip).await;
    assert_eq!(r.status(), 201);
    let stored: ClipMetadata = r.json().await.unwrap();
    let h = stored.highlight.unwrap();
    assert_eq!((h.score, &h.kinds), (server_h.score, &server_h.kinds));
    assert!(verified_of(clip.id).await);

    // 3. manual_highlight claiming non-manual kinds or a telemetry source: rejected.
    let mut clip = sample_clip(3, MIB);
    clip.highlight = None;
    let mut req = RegisterClipRequest::from_clip(&clip, clip.sha256.clone().unwrap());
    let mut m = forged.clone();
    m.id = csl_contracts::ids::HighlightId::new();
    m.source = HighlightSource::Manual;
    req.manual_highlight = Some(m.clone());
    let r = app.post_json(&s, "/v1/clips", &req).await;
    assert_eq!(r.status(), 400);
    m.kinds = vec![HighlightKind::Manual];
    m.source = HighlightSource::Telemetry { verified: true };
    req.manual_highlight = Some(m.clone());
    let r = app.post_json(&s, "/v1/clips", &req).await;
    assert_eq!(r.status(), 400);

    // 4. A valid manual highlight with a high score is stored, but stays manual / unverified.
    m.source = HighlightSource::Manual;
    req.manual_highlight = Some(m);
    let r = app.post_json(&s, "/v1/clips", &req).await;
    assert_eq!(r.status(), 201);
    let stored: ClipMetadata = r.json().await.unwrap();
    assert_eq!(stored.highlight.unwrap().source, HighlightSource::Manual);
    assert!(!verified_of(clip.id).await);
}

#[tokio::test]
async fn verification_is_rechecked_when_upload_completes() {
    let app = TestApp::spawn().await;
    let (_admin, sid, secret) = setup_telemetry(&app).await;
    let s = app.login(P1).await;
    // clip registered before the backend produced its highlight
    let k1 = kill(1, None, P1, P2);
    let server_h = highlight_for(P1, &[&k1], None);
    let mut clip = sample_clip(1, 6 * MIB);
    clip.highlight = Some(server_h.clone());
    let stored = register_clip(&app, &s, &clip).await;
    assert_eq!(stored.highlight, None);
    app.send_batch(sid, &secret, &batch(sid, vec![k1])).await;
    store_server_highlight(&app, &server_h).await;
    let done = upload_clip(&app, &s, &clip).await;
    let h = done.highlight.unwrap();
    assert_eq!(h.source, HighlightSource::Telemetry { verified: true });
    assert_eq!(h.id, server_h.id);
}

#[tokio::test]
async fn match_context_is_kept_only_for_rostered_players() {
    let app = TestApp::spawn().await;
    let (_admin, sid, secret) = setup_telemetry(&app).await;
    let ms = match_started(
        1,
        "m-1",
        &[("a", "Alpha", &[P1, P2]), ("b", "Bravo", &[P3])],
    );
    app.send_batch(sid, &secret, &batch(sid, vec![ms])).await;
    let (match_id, _): (uuid::Uuid, String) = sqlx::query_as("SELECT id, match_key FROM matches")
        .fetch_one(&app.db)
        .await
        .unwrap();
    let ctx = |round| MatchContext {
        match_id: csl_contracts::ids::MatchId(match_id),
        tournament_id: None,
        tournament_name: Some("Forged Cup".into()),
        format: csl_contracts::telemetry::TeamFormat::OneVOne,
        region: csl_contracts::telemetry::Region::Na,
        round,
        teams: vec!["Forged".into()],
        map: Some("Forged Map".into()),
    };

    let on_roster = app.login(P1).await;
    let mut clip = sample_clip(1, MIB);
    clip.match_context = Some(ctx(Some(3)));
    let stored = register_clip(&app, &on_roster, &clip).await;
    let m = stored
        .match_context
        .expect("roster member keeps match context");
    assert_eq!(
        m.tournament_name.as_deref(),
        Some("CSL Spring Cup"),
        "server data wins over client claims"
    );
    assert_eq!(m.teams, vec!["Alpha".to_owned(), "Bravo".to_owned()]);
    assert_eq!(m.round, Some(3));
    assert_eq!(m.format, csl_contracts::telemetry::TeamFormat::TwoVTwo);
    assert_eq!(
        m.map.as_deref(),
        Some(TEST_MAP),
        "F-19: the map comes from the server's telemetry, never from the client"
    );

    let stranger = app.login(76561198000000077).await;
    let mut clip = sample_clip(2, MIB);
    clip.match_context = Some(ctx(None));
    let stored = register_clip(&app, &stranger, &clip).await;
    assert!(
        stored.match_context.is_none(),
        "non-participants cannot attach themselves to a match"
    );
}
