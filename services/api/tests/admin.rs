mod common;

use common::*;
use csl_contracts::api::{
    AdminClipItem, AdminMatch, AdminTournament, AdminUser, ApiError, Collection, CollectionDetail,
    DownloadUrl, GameServerInfo, Page, ReviewStatus, Role, StorageAnalytics,
};
use csl_contracts::clip::ClipMetadata;
use csl_contracts::highlight::{HighlightKind, HighlightSource};
use csl_contracts::ids::MatchId;
use reqwest::Method;
use serde_json::json;
use uuid::Uuid;

const MIB: u64 = 1024 * 1024;
const P1: u64 = 76561198000000001;
const P2: u64 = 76561198000000002;
const P3: u64 = 76561198000000003;
const P4: u64 = 76561198000000004;
const EDITOR: u64 = 76561198000000008;
const ADMIN: u64 = 76561198000000009;

// ------------------------------------------------------------------ RBAC

struct Route {
    method: Method,
    path: String,
    body: Option<serde_json::Value>,
    admin_only: bool,
}

fn routes() -> Vec<Route> {
    let id = Uuid::new_v4();
    let r = |m: Method, p: &str, body: Option<serde_json::Value>, admin_only: bool| Route {
        method: m,
        path: p.replace("{id}", &id.to_string()),
        body,
        admin_only,
    };
    vec![
        r(Method::GET, "/v1/admin/highlights", None, false),
        r(Method::GET, "/v1/admin/clips/{id}/download", None, false),
        r(
            Method::POST,
            "/v1/admin/clips/{id}/review",
            Some(json!({"status":"approved"})),
            false,
        ),
        r(
            Method::POST,
            "/v1/admin/clips/{id}/assign",
            Some(json!({"editor_user_id": Uuid::new_v4()})),
            true,
        ),
        r(Method::GET, "/v1/admin/collections", None, false),
        r(
            Method::POST,
            "/v1/admin/collections",
            Some(json!({"name":"x"})),
            false,
        ),
        r(Method::GET, "/v1/admin/collections/{id}", None, false),
        r(
            Method::POST,
            "/v1/admin/collections/{id}/items",
            Some(json!({"clip_id": Uuid::new_v4()})),
            false,
        ),
        r(Method::GET, "/v1/admin/storage", None, true),
        r(Method::GET, "/v1/admin/servers", None, true),
        r(
            Method::POST,
            "/v1/admin/servers",
            Some(json!({"name":"x","region":"eu"})),
            true,
        ),
        r(Method::POST, "/v1/admin/servers/{id}/rotate", None, true),
        r(Method::DELETE, "/v1/admin/servers/{id}", None, true),
        r(Method::GET, "/v1/admin/users", None, true),
        r(Method::GET, "/v1/admin/users/{id}/roles", None, true),
        r(
            Method::POST,
            "/v1/admin/users/{id}/roles",
            Some(json!({"roles":["editor"]})),
            true,
        ),
        r(Method::GET, "/v1/admin/tournaments", None, false),
        r(Method::GET, "/v1/admin/matches", None, false),
    ]
}

async fn call(app: &TestApp, route: &Route, token: Option<&str>) -> u16 {
    let mut req = app
        .client
        .request(route.method.clone(), app.url(&route.path));
    if let Some(t) = token {
        req = req.bearer_auth(t);
    }
    if let Some(b) = &route.body {
        req = req.json(b);
    } else if route.method == Method::POST {
        req = req.header("content-type", "application/json").body("{}");
    }
    req.send().await.unwrap().status().as_u16()
}

#[tokio::test]
async fn every_admin_route_enforces_roles() {
    let app = TestApp::spawn().await;
    let player = app.login(P1).await;
    let editor = app.login_as(EDITOR, &[Role::Editor]).await;
    let admin = app.login_as(ADMIN, &[Role::Admin]).await;
    let all = routes();
    assert!(all.len() >= 18);
    for route in &all {
        let label = format!("{} {}", route.method, route.path);
        assert_eq!(call(&app, route, None).await, 401, "anonymous: {label}");
        assert_eq!(
            call(&app, route, Some("bogus-token")).await,
            401,
            "bad token: {label}"
        );
        assert_eq!(
            call(&app, route, Some(&player.bearer())).await,
            403,
            "player: {label}"
        );
        let ed = call(&app, route, Some(&editor.bearer())).await;
        if route.admin_only {
            assert_eq!(ed, 403, "editor must not reach admin route: {label}");
        } else {
            assert!(ed != 401 && ed != 403, "editor blocked from {label}: {ed}");
        }
        let ad = call(&app, route, Some(&admin.bearer())).await;
        assert!(ad != 401 && ad != 403, "admin blocked from {label}: {ad}");
    }
    // role changes take effect immediately (roles are read per request)
    sqlx::query("DELETE FROM user_roles WHERE user_id = $1 AND role = 'editor'")
        .bind(editor.user_id.0)
        .execute(&app.db)
        .await
        .unwrap();
    assert_eq!(call(&app, &all[0], Some(&editor.bearer())).await, 403);
    // forbidden responses use the uniform error body
    let r = app.get(&player, "/v1/admin/storage").await;
    assert_eq!(r.status(), 403);
    assert_eq!(r.json::<ApiError>().await.unwrap().code, "forbidden");
}

// ------------------------------------------------------------------ seed data

struct Seed {
    admin: Session,
    editor: Session,
    p1: Session,
    p2: Session,
    match_id: MatchId,
    /// c1: P1 multi-kill 80 verified, c2: P1 manual 10, c3: P2 clutch 95 verified, c4: P2 plain, c5: P1 not uploaded
    clips: Vec<ClipMetadata>,
}

async fn seed(app: &TestApp) -> Seed {
    let admin = app.login_as(ADMIN, &[Role::Admin]).await;
    let editor = app.login_as(EDITOR, &[Role::Editor]).await;
    let p1 = app.login(P1).await;
    let p2 = app.login(P2).await;
    let (sid, secret) = app.register_server(&admin, "eu-1").await;
    let events = vec![
        match_started(
            1,
            "m1",
            &[("a", "Alpha", &[P1, P3]), ("b", "Bravo", &[P2, P4])],
        ),
        kill(2, Some("m1"), P1, P4),
        kill(3, Some("m1"), P1, P2),
        kill(4, Some("m1"), P2, P3),
        kill(5, Some("m1"), P2, P1),
    ];
    let b = batch(sid, events.clone());
    assert_eq!(app.send_batch(sid, &secret, &b).await.status(), 200);
    let (mid,): (Uuid,) = sqlx::query_as("SELECT id FROM matches")
        .fetch_one(&app.db)
        .await
        .unwrap();
    let match_id = MatchId(mid);
    let base = 1_800_000_000_000i64;

    let mk = |seed: u8,
              owner: u64,
              score: f32,
              kind: HighlightKind,
              evs: &[&csl_contracts::telemetry::TelemetryEvent],
              manual: bool,
              in_match: bool| {
        let mut c = sample_clip(seed, (10 + u64::from(seed)) * MIB);
        c.created_at = base + i64::from(seed) * 1000;
        c.title = format!("clip {seed}");
        if score > 0.0 || manual {
            let mut h = highlight_for(owner, evs, in_match.then_some(match_id));
            h.score = score;
            h.kinds = vec![kind];
            if manual {
                h.source = HighlightSource::Manual;
            }
            c.highlight = Some(h);
        }
        if in_match {
            c.match_context = Some(csl_contracts::clip::MatchContext {
                match_id,
                tournament_id: None,
                tournament_name: None,
                format: csl_contracts::telemetry::TeamFormat::TwoVTwo,
                region: csl_contracts::telemetry::Region::Eu,
                round: Some(1),
                teams: vec![],
                map: None,
            });
        }
        c
    };
    let c1 = mk(
        1,
        P1,
        80.0,
        HighlightKind::MultiKill { count: 2 },
        &[&events[1], &events[2]],
        false,
        true,
    );
    let c2 = mk(
        2,
        P1,
        10.0,
        HighlightKind::Manual,
        &[&events[1]],
        true,
        false,
    );
    let c3 = mk(
        3,
        P2,
        95.0,
        HighlightKind::Clutch { opponents: 2 },
        &[&events[3], &events[4]],
        false,
        true,
    );
    let c4 = mk(4, P2, 0.0, HighlightKind::Manual, &[], false, false);
    let c5 = mk(5, P1, 0.0, HighlightKind::Manual, &[], false, false);
    let mut clips = vec![];
    for (c, s, upload) in [
        (c1, &p1, true),
        (c2, &p1, true),
        (c3, &p2, true),
        (c4, &p2, true),
        (c5, &p1, false),
    ] {
        // ADR-0014: verified highlights are server-authored; seed them like the engine does.
        if let Some(h) = &c.highlight
            && h.source != HighlightSource::Manual
        {
            store_server_highlight(app, h).await;
        }
        let stored = register_clip(app, s, &c).await;
        clips.push(if upload {
            upload_clip(app, s, &c).await
        } else {
            stored
        });
    }
    Seed {
        admin,
        editor,
        p1,
        p2,
        match_id,
        clips,
    }
}

async fn queue(app: &TestApp, s: &Session, query: &str) -> Page<AdminClipItem> {
    let r = app.get(s, &format!("/v1/admin/highlights?{query}")).await;
    let status = r.status();
    let text = r.text().await.unwrap();
    assert_eq!(status, 200, "{query}: {text}");
    serde_json::from_str(&text).unwrap()
}

fn titles(p: &Page<AdminClipItem>) -> Vec<String> {
    p.items.iter().map(|i| i.clip.title.clone()).collect()
}

#[tokio::test]
async fn highlight_queue_filters_sorts_and_paginates() {
    let app = TestApp::spawn().await;
    let sd = seed(&app).await;
    let e = &sd.editor;

    // default: uploaded clips only, newest first
    let all = queue(&app, e, "").await;
    assert_eq!(titles(&all), ["clip 4", "clip 3", "clip 2", "clip 1"]);
    let first = &all.items[3];
    assert_eq!(first.owner_steam_id.0, P1);
    assert!(first.verified);
    assert_eq!(first.review_status, ReviewStatus::Pending);
    assert_eq!(first.tournament_name.as_deref(), Some("CSL Spring Cup"));
    assert_eq!(first.clip.local_path, None);
    assert_eq!(all.items[1].clip.highlight.as_ref().unwrap().score, 95.0);

    assert_eq!(
        titles(&queue(&app, e, "sort=oldest").await),
        ["clip 1", "clip 2", "clip 3", "clip 4"]
    );
    assert_eq!(
        titles(&queue(&app, e, "sort=score").await),
        ["clip 3", "clip 1", "clip 2", "clip 4"]
    );
    assert_eq!(
        titles(&queue(&app, e, "tournament=spring").await),
        ["clip 3", "clip 1"]
    );
    assert_eq!(
        titles(&queue(&app, e, "tournament=nothing").await),
        Vec::<String>::new()
    );
    assert_eq!(
        titles(&queue(&app, e, &format!("match={}", sd.match_id)).await),
        ["clip 3", "clip 1"]
    );
    assert_eq!(
        titles(&queue(&app, e, "team=bravo").await),
        ["clip 3", "clip 1"]
    );
    assert_eq!(
        titles(&queue(&app, e, "team=zulu").await),
        Vec::<String>::new()
    );
    assert_eq!(
        titles(&queue(&app, e, &format!("player={P2}")).await),
        ["clip 4", "clip 3"]
    );
    assert_eq!(
        titles(&queue(&app, e, "player=76561198000000001").await),
        ["clip 2", "clip 1"]
    );
    assert_eq!(
        titles(&queue(&app, e, "player=0002").await),
        ["clip 4", "clip 3"],
        "display-name fragment"
    );
    assert_eq!(titles(&queue(&app, e, "kind=clutch").await), ["clip 3"]);
    assert_eq!(titles(&queue(&app, e, "kind=multi_kill").await), ["clip 1"]);
    assert_eq!(
        titles(&queue(&app, e, "min_score=50").await),
        ["clip 3", "clip 1"]
    );
    assert_eq!(
        titles(&queue(&app, e, "verified=true").await),
        ["clip 3", "clip 1"]
    );
    assert_eq!(
        titles(
            &queue(
                &app,
                e,
                "kind=clutch&min_score=90&tournament=spring&sort=score"
            )
            .await
        ),
        ["clip 3"]
    );
    // `%`/`_` in filters are literal
    assert_eq!(
        titles(&queue(&app, e, "team=%25").await),
        Vec::<String>::new()
    );

    // keyset pagination for every sort order
    for (sort, expected) in [
        ("newest", vec!["clip 4", "clip 3", "clip 2", "clip 1"]),
        ("oldest", vec!["clip 1", "clip 2", "clip 3", "clip 4"]),
        ("score", vec!["clip 3", "clip 1", "clip 2", "clip 4"]),
    ] {
        let mut got = vec![];
        let mut cursor = None::<String>;
        let mut pages = 0;
        loop {
            let q = match &cursor {
                Some(c) => format!("sort={sort}&limit=3&cursor={c}"),
                None => format!("sort={sort}&limit=3"),
            };
            let p = queue(&app, e, &q).await;
            got.extend(titles(&p));
            pages += 1;
            match p.next_cursor {
                Some(c) => cursor = Some(c),
                None => break,
            }
        }
        assert_eq!(
            (got, pages),
            (
                expected.into_iter().map(String::from).collect::<Vec<_>>(),
                2
            ),
            "{sort}"
        );
    }
    for bad in [
        "sort=sideways",
        "status=weird",
        "cursor=%21%21",
        "min_score=abc",
    ] {
        assert_eq!(
            app.get(e, &format!("/v1/admin/highlights?{bad}"))
                .await
                .status(),
            400,
            "{bad}"
        );
    }
}

#[tokio::test]
async fn review_assign_download_and_audit() {
    let app = TestApp::spawn().await;
    let sd = seed(&app).await;
    let target = &sd.clips[0];
    let not_uploaded = &sd.clips[4];

    let r = app
        .post_json(
            &sd.editor,
            &format!("/v1/admin/clips/{}/review", target.id),
            &json!({"status": "needs_edit", "note": "trim the start"}),
        )
        .await;
    assert_eq!(r.status(), 200);
    let item: AdminClipItem = r.json().await.unwrap();
    assert_eq!(
        (item.review_status, item.review_note.as_deref()),
        (ReviewStatus::NeedsEdit, Some("trim the start"))
    );
    assert_eq!(
        titles(&queue(&app, &sd.editor, "status=needs_edit").await),
        ["clip 1"]
    );
    assert_eq!(
        titles(&queue(&app, &sd.editor, "status=pending").await).len(),
        3
    );
    let r = app
        .post_json(
            &sd.editor,
            &format!("/v1/admin/clips/{}/review", target.id),
            &json!({"status": "approved"}),
        )
        .await;
    assert_eq!(
        r.json::<AdminClipItem>().await.unwrap().review_status,
        ReviewStatus::Approved
    );
    // unknown status value, not-uploaded clip, unknown clip
    assert_eq!(
        app.post_json(
            &sd.editor,
            &format!("/v1/admin/clips/{}/review", target.id),
            &json!({"status": "meh"})
        )
        .await
        .status(),
        400
    );
    assert_eq!(
        app.post_json(
            &sd.editor,
            &format!("/v1/admin/clips/{}/review", not_uploaded.id),
            &json!({"status": "approved"})
        )
        .await
        .status(),
        404
    );
    assert_eq!(
        app.post_json(
            &sd.editor,
            &format!("/v1/admin/clips/{}/review", Uuid::new_v4()),
            &json!({"status": "approved"})
        )
        .await
        .status(),
        404
    );

    // download: presigned GET with the configured TTL (10 min), never for unuploaded clips
    let r = app
        .get(
            &sd.editor,
            &format!("/v1/admin/clips/{}/download", target.id),
        )
        .await;
    assert_eq!(r.status(), 200);
    let d: DownloadUrl = r.json().await.unwrap();
    assert!(
        d.url
            .contains(&format!("clips/{}/{}.mp4", sd.p1.user_id, target.id))
    );
    assert!(d.url.contains("ttl=600"));
    let ttl = d.expires_at - now_ms();
    assert!((590_000..=601_000).contains(&ttl), "{ttl}");
    assert_eq!(
        app.get(
            &sd.editor,
            &format!("/v1/admin/clips/{}/download", not_uploaded.id)
        )
        .await
        .status(),
        409
    );
    assert_eq!(
        app.get(
            &sd.editor,
            &format!("/v1/admin/clips/{}/download", Uuid::new_v4())
        )
        .await
        .status(),
        404
    );

    // assign (admin only; assignee must be staff)
    let r = app
        .post_json(
            &sd.admin,
            &format!("/v1/admin/clips/{}/assign", target.id),
            &json!({"editor_user_id": sd.editor.user_id}),
        )
        .await;
    assert_eq!(r.status(), 200);
    assert_eq!(
        r.json::<AdminClipItem>().await.unwrap().assigned_editor,
        Some(sd.editor.user_id)
    );
    assert_eq!(
        titles(
            &queue(
                &app,
                &sd.editor,
                &format!("assigned_to={}", sd.editor.user_id.0)
            )
            .await
        ),
        ["clip 1"]
    );
    let r = app
        .post_json(
            &sd.admin,
            &format!("/v1/admin/clips/{}/assign", target.id),
            &json!({"editor_user_id": sd.p2.user_id}),
        )
        .await;
    assert_eq!(r.status(), 400, "players cannot be assigned as editors");
    assert_eq!(
        app.post_json(
            &sd.editor,
            &format!("/v1/admin/clips/{}/assign", target.id),
            &json!({"editor_user_id": sd.editor.user_id})
        )
        .await
        .status(),
        403
    );

    let actions: Vec<String> = sqlx::query_scalar(
        "SELECT action FROM audit_log WHERE actor_user_id IS NOT NULL ORDER BY id",
    )
    .fetch_all(&app.db)
    .await
    .unwrap();
    for a in [
        "clip.review",
        "clip.download",
        "clip.assign",
        "server.register",
    ] {
        assert!(
            actions.iter().any(|x| x == a),
            "missing audit action {a}: {actions:?}"
        );
    }
}

#[tokio::test]
async fn collections_workflow() {
    let app = TestApp::spawn().await;
    let sd = seed(&app).await;
    let e = &sd.editor;
    let r = app
        .post_json(
            e,
            "/v1/admin/collections",
            &json!({"name": "  Week 3 recap ", "description": "best of"}),
        )
        .await;
    assert_eq!(r.status(), 201);
    let col: Collection = r.json().await.unwrap();
    assert_eq!(
        (col.name.as_str(), col.item_count, col.created_by),
        ("Week 3 recap", 0, Some(e.user_id))
    );
    for bad in [json!({"name": ""}), json!({"name": "x".repeat(121)})] {
        assert_eq!(
            app.post_json(e, "/v1/admin/collections", &bad)
                .await
                .status(),
            400
        );
    }

    let add = |clip: &ClipMetadata, pos: Option<u32>| json!({"clip_id": clip.id, "position": pos});
    let path = format!("/v1/admin/collections/{}/items", col.id);
    assert_eq!(
        app.post_json(e, &path, &add(&sd.clips[0], None))
            .await
            .status(),
        201
    );
    assert_eq!(
        app.post_json(e, &path, &add(&sd.clips[1], None))
            .await
            .status(),
        201
    );
    // insert at the front shifts others down
    let r = app.post_json(e, &path, &add(&sd.clips[2], Some(0))).await;
    assert_eq!(r.json::<Collection>().await.unwrap().item_count, 3);
    assert_eq!(
        app.post_json(e, &path, &add(&sd.clips[2], None))
            .await
            .status(),
        409,
        "duplicate"
    );
    assert_eq!(
        app.post_json(e, &path, &json!({"clip_id": Uuid::new_v4()}))
            .await
            .status(),
        404
    );
    assert_eq!(
        app.post_json(
            e,
            &format!("/v1/admin/collections/{}/items", Uuid::new_v4()),
            &add(&sd.clips[0], None)
        )
        .await
        .status(),
        404
    );

    let detail: CollectionDetail = app
        .get(e, &format!("/v1/admin/collections/{}", col.id))
        .await
        .json()
        .await
        .unwrap();
    let order: Vec<_> = detail.items.iter().map(|i| i.clip.title.as_str()).collect();
    assert_eq!(order, ["clip 3", "clip 1", "clip 2"]);
    assert_eq!(
        app.get(e, &format!("/v1/admin/collections/{}", Uuid::new_v4()))
            .await
            .status(),
        404
    );

    app.post_json(e, "/v1/admin/collections", &json!({"name": "Second"}))
        .await;
    let list: Page<Collection> = app
        .get(e, "/v1/admin/collections?limit=1")
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(list.items.len(), 1);
    assert_eq!(list.items[0].name, "Second");
    let next: Page<Collection> = app
        .get(
            e,
            &format!(
                "/v1/admin/collections?limit=1&cursor={}",
                list.next_cursor.unwrap()
            ),
        )
        .await
        .json()
        .await
        .unwrap();
    assert_eq!((next.items[0].item_count, next.next_cursor), (3, None));
}

#[tokio::test]
async fn storage_analytics_aggregates() {
    let app = TestApp::spawn().await;
    let sd = seed(&app).await;
    app.post_json(
        &sd.editor,
        &format!("/v1/admin/clips/{}/review", sd.clips[0].id),
        &json!({"status": "approved"}),
    )
    .await;
    // one aborted upload
    let up = app
        .post_json(
            &sd.p1,
            &format!("/v1/clips/{}/upload", sd.clips[4].id),
            &json!({"size_bytes": sd.clips[4].size_bytes, "sha256": sd.clips[4].sha256, "content_type": "video/mp4"}),
        )
        .await;
    let up: csl_contracts::api::CreateUploadResponse = up.json().await.unwrap();
    let a: StorageAnalytics = app
        .get(&sd.admin, "/v1/admin/storage")
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(
        (a.total_clips, a.uploaded_clips, a.uploads_in_progress),
        (5, 4, 1)
    );
    assert_eq!(a.total_bytes, (11 + 12 + 13 + 14) * MIB);
    assert_eq!(a.verified_clips, 2);
    let approved = a
        .by_review_status
        .iter()
        .find(|s| s.review_status == ReviewStatus::Approved)
        .unwrap();
    assert_eq!((approved.clips, approved.bytes), (1, 11 * MIB));
    let pending = a
        .by_review_status
        .iter()
        .find(|s| s.review_status == ReviewStatus::Pending)
        .unwrap();
    assert_eq!(pending.clips, 3);
    assert_eq!(a.top_users.len(), 2);
    assert_eq!(
        (a.top_users[0].display_name.as_str(), a.top_users[0].bytes),
        ("Player 76561198000000002", 27 * MIB)
    );
    assert_eq!(a.by_day.len(), 1);
    assert_eq!((a.by_day[0].clips, a.by_day[0].bytes), (4, a.total_bytes));
    assert_eq!(a.by_day[0].day.len(), 10);
    app.delete(&sd.p1, &format!("/v1/uploads/{}", up.upload_id))
        .await;
    let a: StorageAnalytics = app
        .get(&sd.admin, "/v1/admin/storage")
        .await
        .json()
        .await
        .unwrap();
    assert_eq!((a.uploads_in_progress, a.uploads_aborted), (0, 1));
}

#[tokio::test]
async fn server_management_never_leaks_secrets() {
    let app = TestApp::spawn().await;
    let admin = app.login_as(ADMIN, &[Role::Admin]).await;
    let (sid, secret) = app.register_server(&admin, "na-1").await;
    assert!(secret.len() >= 40);
    let r = app.get(&admin, "/v1/admin/servers").await;
    let text = r.text().await.unwrap();
    assert!(!text.contains(&secret));
    let list: Vec<GameServerInfo> = serde_json::from_str(&text).unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(
        (list[0].server_id, list[0].name.as_str(), list[0].active),
        (sid, "na-1", true)
    );
    assert_eq!(list[0].last_seen_at, None);
    for bad in [
        json!({"name": "", "region": "eu"}),
        json!({"name": "x", "region": "mars"}),
    ] {
        assert!(
            app.post_json(&admin, "/v1/admin/servers", &bad)
                .await
                .status()
                .is_client_error()
        );
    }
    assert_eq!(
        app.post_json(
            &admin,
            &format!("/v1/admin/servers/{}/rotate", Uuid::new_v4()),
            &json!({})
        )
        .await
        .status(),
        404
    );
    assert_eq!(
        app.delete(&admin, &format!("/v1/admin/servers/{}", Uuid::new_v4()))
            .await
            .status(),
        404
    );
}

#[tokio::test]
async fn user_roles_management() {
    let app = TestApp::spawn().await;
    let admin = app.login_as(ADMIN, &[Role::Admin]).await;
    let p1 = app.login(P1).await;
    let _p2 = app.login(P2).await;

    let r = app
        .get(&admin, &format!("/v1/admin/users/{}/roles", p1.user_id))
        .await;
    let u: AdminUser = r.json().await.unwrap();
    assert_eq!((u.steam_id.0, u.roles), (P1, vec![Role::Player]));

    let r = app
        .post_json(
            &admin,
            &format!("/v1/admin/users/{}/roles", p1.user_id),
            &json!({"roles": ["editor"]}),
        )
        .await;
    assert_eq!(r.status(), 200);
    assert_eq!(
        r.json::<AdminUser>().await.unwrap().roles,
        vec![Role::Player, Role::Editor]
    );
    // SEC-005: sessions issued under the old role set are revoked; after signing in again
    // the promoted user passes editor checks, but not admin checks
    assert_eq!(app.get(&p1, "/v1/admin/tournaments").await.status(), 401);
    let p1 = app.login(P1).await;
    assert_eq!(app.get(&p1, "/v1/admin/tournaments").await.status(), 200);
    assert_eq!(app.get(&p1, "/v1/admin/storage").await.status(), 403);
    // demote again
    let r = app
        .post_json(
            &admin,
            &format!("/v1/admin/users/{}/roles", p1.user_id),
            &json!({"roles": []}),
        )
        .await;
    assert_eq!(
        r.json::<AdminUser>().await.unwrap().roles,
        vec![Role::Player]
    );
    assert_eq!(app.get(&p1, "/v1/admin/tournaments").await.status(), 401);
    let p1 = app.login(P1).await;
    assert_eq!(app.get(&p1, "/v1/admin/tournaments").await.status(), 403);

    // an admin cannot remove their own admin role
    let r = app
        .post_json(
            &admin,
            &format!("/v1/admin/users/{}/roles", admin.user_id),
            &json!({"roles": ["editor"]}),
        )
        .await;
    assert_eq!(r.status(), 409);
    assert_eq!(
        app.post_json(
            &admin,
            &format!("/v1/admin/users/{}/roles", Uuid::new_v4()),
            &json!({"roles": []})
        )
        .await
        .status(),
        404
    );
    assert_eq!(
        app.post_json(
            &admin,
            &format!("/v1/admin/users/{}/roles", p1.user_id),
            &json!({"roles": ["root"]})
        )
        .await
        .status(),
        400
    );

    // listing / search / pagination
    let all: Page<AdminUser> = app
        .get(&admin, "/v1/admin/users?limit=2")
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(all.items.len(), 2);
    let rest: Page<AdminUser> = app
        .get(
            &admin,
            &format!(
                "/v1/admin/users?limit=2&cursor={}",
                all.next_cursor.unwrap()
            ),
        )
        .await
        .json()
        .await
        .unwrap();
    assert_eq!((rest.items.len(), rest.next_cursor), (1, None));
    let found: Page<AdminUser> = app
        .get(&admin, &format!("/v1/admin/users?query={P2}"))
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(found.items.len(), 1);
    assert_eq!(found.items[0].steam_id.0, P2);

    let audited: i64 =
        sqlx::query_scalar("SELECT count(*) FROM audit_log WHERE action = 'user.set_roles'")
            .fetch_one(&app.db)
            .await
            .unwrap();
    assert_eq!(audited, 2);
}

#[tokio::test]
async fn tournaments_and_matches_browsing() {
    let app = TestApp::spawn().await;
    let sd = seed(&app).await;
    let t: Page<AdminTournament> = app
        .get(&sd.editor, "/v1/admin/tournaments")
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(t.items.len(), 1);
    assert_eq!(
        (t.items[0].name.as_str(), t.items[0].match_count),
        ("CSL Spring Cup", 1)
    );

    let m: Page<AdminMatch> = app
        .get(&sd.editor, "/v1/admin/matches")
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(m.items.len(), 1);
    let item = &m.items[0];
    assert_eq!(item.id, sd.match_id);
    assert_eq!(
        (
            item.status.as_str(),
            item.clip_count,
            item.external_ref.as_deref()
        ),
        ("live", 2, Some("8v8gg-1234"))
    );
    assert_eq!(
        item.teams
            .iter()
            .map(|t| t.name.as_str())
            .collect::<Vec<_>>(),
        ["Alpha", "Bravo"]
    );
    assert_eq!(
        item.tournament_id,
        Some(csl_contracts::ids::TournamentId(t.items[0].id.0))
    );

    let ended: Page<AdminMatch> = app
        .get(&sd.editor, "/v1/admin/matches?status=ended")
        .await
        .json()
        .await
        .unwrap();
    assert!(ended.items.is_empty());
    let by_t: Page<AdminMatch> = app
        .get(
            &sd.editor,
            &format!("/v1/admin/matches?tournament={}", t.items[0].id),
        )
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(by_t.items.len(), 1);
    assert_eq!(
        app.get(&sd.editor, "/v1/admin/matches?status=weird")
            .await
            .status(),
        400
    );
}
