//! T2.46 (Agent 08): ADR-0016 read-only monitoring credentials (F-64).

mod common;

use async_trait::async_trait;
use common::*;
use csl_api::app::{ROUTES, RouteAccess};
use csl_api::highlights::{HighlightSink, SinkBatch};
use csl_contracts::api::{Role, TelemetryEngineStats};
use csl_contracts::highlight::Highlight;
use csl_contracts::monitoring::{MonitoringCredentialCreated, MonitoringToken};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::sync::Arc;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

const ADMIN: u64 = 76561198000000701;
const ADMIN2: u64 = 76561198000000702;
const EDITOR: u64 = 76561198000000703;
const PLAYER: u64 = 76561198000000704;
const DAY: i64 = 86_400_000;

/// Sink with a fixed stats snapshot, so `/v1/monitor/telemetry` has an engine to report.
struct StatsSink;

#[async_trait]
impl HighlightSink for StatsSink {
    async fn process(&self, _batch: SinkBatch<'_>) -> Vec<Highlight> {
        Vec::new()
    }
    fn stats(&self) -> Option<TelemetryEngineStats> {
        Some(TelemetryEngineStats {
            max_event_age_ms: 1234,
            totals: Default::default(),
            servers: vec![],
            expired_matches: None,
            state: None,
        })
    }
}

async fn spawn_with_engine(customize: impl FnOnce(&mut csl_api::config::Config)) -> TestApp {
    TestApp::spawn_full(
        customize,
        None,
        Some(Box::new(|_| Arc::new(StatsSink) as Arc<dyn HighlightSink>)),
    )
    .await
}

struct Cred {
    id: String,
    token: String,
}

async fn json_of(r: reqwest::Response) -> (u16, Value) {
    let status = r.status().as_u16();
    let text = r.text().await.unwrap();
    (
        status,
        serde_json::from_str(&text).unwrap_or(Value::String(text)),
    )
}

async fn create(app: &TestApp, admin: &Session, name: &str, days: Option<u32>) -> Cred {
    let mut body = json!({ "name": name });
    if let Some(d) = days {
        body["expires_in_days"] = json!(d);
    }
    let r = app
        .post_json(admin, "/v1/admin/monitoring-credentials", &body)
        .await;
    assert_eq!(r.status(), 201);
    assert_eq!(r.headers()["cache-control"], "no-store");
    let created: MonitoringCredentialCreated = r.json().await.unwrap();
    let parsed = MonitoringToken::parse(&created.token).expect("token has the documented shape");
    assert_eq!(parsed.id, created.credential.id);
    Cred {
        id: created.credential.id.0.to_string(),
        token: created.token,
    }
}

async fn get_token(app: &TestApp, token: &str, path: &str) -> reqwest::Response {
    app.client
        .get(app.url(path))
        .bearer_auth(token)
        .send()
        .await
        .unwrap()
}

async fn age_session(app: &TestApp, s: &Session, minutes: i64) {
    sqlx::query("UPDATE token_families SET created_at = $2 WHERE user_id = $1")
        .bind(s.user_id.0)
        .bind(now_ms() - minutes * 60_000)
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

// ------------------------------------------------------------------ route sweep

fn router_source() -> String {
    let src = include_str!("../src/app.rs");
    let start = src.find("pub fn router(").expect("router fn");
    let end = src[start..].find(".fallback(not_found)").expect("fallback") + start;
    src[start..end]
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn route_table_matches_the_router_source() {
    let src = router_source();
    let paths: BTreeSet<String> = regex::Regex::new(r#"\.route\(\s*"([^"]+)""#)
        .unwrap()
        .captures_iter(&src)
        .map(|c| c[1].to_owned())
        .collect();
    let table_paths: BTreeSet<String> = ROUTES.iter().map(|r| r.path.to_owned()).collect();
    assert_eq!(
        paths, table_paths,
        "app::ROUTES must list every path of app::router (ADR-0016 route sweep)"
    );
    let handlers = regex::Regex::new(r"\b(get|post|put|patch|delete)\(")
        .unwrap()
        .find_iter(&src)
        .count();
    assert_eq!(
        handlers,
        ROUTES.len(),
        "app::ROUTES must list every (method, path) of app::router"
    );
    // Exactly the two monitor routes accept a monitoring credential.
    let monitor: Vec<_> = ROUTES
        .iter()
        .filter(|r| r.access == RouteAccess::Monitor)
        .map(|r| (r.method, r.path))
        .collect();
    assert_eq!(
        monitor,
        [
            ("GET", "/v1/monitor/storage"),
            ("GET", "/v1/monitor/telemetry")
        ]
    );
}

fn concrete(path: &str) -> String {
    path.replace("{id}", "0192a000-0000-7000-8000-000000000001")
        .replace("{clip_id}", "0192a000-0000-7000-8000-000000000002")
}

async fn ws_status(app: &TestApp, auth_header: Option<&str>, protocol_token: Option<&str>) -> u16 {
    let mut req = format!("{}/v1/realtime", app.ws_base)
        .into_client_request()
        .unwrap();
    if let Some(t) = auth_header {
        req.headers_mut()
            .insert("Authorization", format!("Bearer {t}").parse().unwrap());
    }
    if let Some(t) = protocol_token {
        req.headers_mut().insert(
            "Sec-WebSocket-Protocol",
            format!("csl.v1, bearer.{t}").parse().unwrap(),
        );
    }
    match connect_async(req).await {
        Ok(_) => 101,
        Err(tokio_tungstenite::tungstenite::Error::Http(r)) => r.status().as_u16(),
        Err(e) => panic!("{e:?}"),
    }
}

#[tokio::test]
async fn adr0016_route_sweep_a_monitoring_credential_works_on_two_routes_only() {
    let app = spawn_with_engine(|_| {}).await;
    let admin = app.login_as(ADMIN, &[Role::Admin]).await;
    let valid = create(&app, &admin, "sweep", None).await;
    // Refused before any lookup: a never-issued and a malformed token are 403 as well (a lookup
    // would have made them 401).
    let phantom = format!("csl_mon_{}.{}", "0".repeat(32), "A".repeat(43));
    let tokens = [valid.token.as_str(), phantom.as_str(), "csl_mon_garbage"];
    let methods = ["GET", "POST", "PUT", "PATCH", "DELETE"];
    for token in tokens {
        for spec in ROUTES {
            if spec.access == RouteAccess::Realtime {
                continue; // covered below with upgrade headers
            }
            let path = concrete(spec.path);
            for m in methods {
                let routed = ROUTES.iter().any(|r| r.path == spec.path && r.method == m);
                let resp = app
                    .client
                    .request(m.parse().unwrap(), app.url(&path))
                    .bearer_auth(token)
                    .send()
                    .await
                    .unwrap();
                let status = resp.status().as_u16();
                let text = resp.text().await.unwrap();
                let what = format!("{m} {path} with {token:.20}: {status} {text}");
                let all_methods_of_path_open = ROUTES
                    .iter()
                    .filter(|r| r.path == spec.path)
                    .all(|r| r.access == RouteAccess::Open);
                match (routed, spec.access) {
                    // Routes that read no credential at all are public by design.
                    (true, RouteAccess::Open) => {}
                    (false, _) if all_methods_of_path_open => {
                        assert!(!(200..300).contains(&status), "{what}");
                    }
                    (true, RouteAccess::Bearer) => {
                        assert_eq!(status, 403, "{what}");
                        let body: Value = serde_json::from_str(&text).unwrap();
                        assert_eq!(body["code"], "forbidden", "{what}");
                    }
                    (true, RouteAccess::Monitor) => {
                        if token == valid.token {
                            assert_eq!(status, 200, "{what}");
                        } else {
                            assert_eq!(status, 401, "{what}");
                        }
                    }
                    (true, RouteAccess::ServerSecret) => {
                        assert!(!(200..300).contains(&status), "{what}");
                    }
                    // A method the path does not route: never a success.
                    (false, _) => assert!(!(200..300).contains(&status), "{what}"),
                    (true, RouteAccess::Realtime) => unreachable!(),
                }
            }
        }
        // HEAD is served by GET routes in axum; a bearer route must refuse it too.
        for spec in ROUTES.iter().filter(|r| {
            r.method == "GET" && matches!(r.access, RouteAccess::Bearer | RouteAccess::Realtime)
        }) {
            if spec.access == RouteAccess::Realtime {
                continue;
            }
            let r = app
                .client
                .head(app.url(&concrete(spec.path)))
                .bearer_auth(token)
                .send()
                .await
                .unwrap();
            assert_eq!(r.status(), 403, "HEAD {}", spec.path);
        }
        // The realtime upgrade, by Authorization header and by Sec-WebSocket-Protocol.
        assert_eq!(ws_status(&app, Some(token), None).await, 403);
        assert_eq!(ws_status(&app, None, Some(token)).await, 403);
    }
    // The credential is accepted by nothing else afterwards either (it was not consumed).
    assert_eq!(
        get_token(&app, &valid.token, "/v1/monitor/storage")
            .await
            .status(),
        200
    );
}

// ------------------------------------------------------------------ /v1/monitor/*

#[tokio::test]
async fn adr0016_monitor_routes_accept_credential_and_admin_only() {
    let app = spawn_with_engine(|_| {}).await;
    let admin = app.login_as(ADMIN, &[Role::Admin]).await;
    let editor = app.login_as(EDITOR, &[Role::Editor]).await;
    let player = app.login(PLAYER).await;
    let cred = create(&app, &admin, "poller", Some(30)).await;
    let expires_at: i64 = sqlx::query_scalar("SELECT expires_at FROM monitoring_credentials")
        .fetch_one(&app.db)
        .await
        .unwrap();

    for path in ["/v1/monitor/storage", "/v1/monitor/telemetry"] {
        let r = get_token(&app, &cred.token, path).await;
        assert_eq!(r.status(), 200, "{path}");
        assert_eq!(
            r.headers()["x-csl-credential-expires-at"],
            expires_at.to_string().as_str()
        );
        let r = app.get(&admin, path).await;
        assert_eq!(r.status(), 200, "{path} as admin");
        assert!(r.headers().get("x-csl-credential-expires-at").is_none());
        assert_eq!(app.get(&editor, path).await.status(), 403, "{path} editor");
        assert_eq!(app.get(&player, path).await.status(), 403, "{path} player");
        let none = app.client.get(app.url(path)).send().await.unwrap();
        assert_eq!(none.status(), 401, "{path} without a token");
    }

    // Telemetry is the same delayed snapshot as the admin route.
    let (_, via_cred) = json_of(get_token(&app, &cred.token, "/v1/monitor/telemetry").await).await;
    let (_, via_admin) = json_of(app.get(&admin, "/v1/admin/stats/telemetry").await).await;
    assert_eq!(via_cred, via_admin);

    // Storage: exactly the allow-list, no per-user data, same numbers as the admin view.
    let (_, health) = json_of(get_token(&app, &cred.token, "/v1/monitor/storage").await).await;
    let keys: BTreeSet<&str> = health
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    let allowed: BTreeSet<&str> = [
        "total_clips",
        "uploaded_clips",
        "total_bytes",
        "verified_clips",
        "uploads_in_progress",
        "uploads_aborted",
        "sha256_pending",
        "maintenance_job_panics",
    ]
    .into_iter()
    .collect();
    // `sha256_oldest_pending_at` is omitted when there is no pending clip.
    assert_eq!(keys, allowed, "{health}");
    let text = health.to_string();
    for leak in [
        "top_users",
        "by_day",
        "user_id",
        "display_name",
        &player.user_id.to_string(),
        &admin.user_id.to_string(),
    ] {
        assert!(!text.contains(leak), "{leak} in {text}");
    }
    let (_, full) = json_of(app.get(&admin, "/v1/admin/storage").await).await;
    for (k, v) in health.as_object().unwrap() {
        if k != "maintenance_job_panics" {
            assert_eq!(&full[k], v, "{k}");
        }
    }
}

#[tokio::test]
async fn adr0016_monitor_telemetry_is_404_without_an_engine() {
    let app = TestApp::spawn().await;
    let admin = app.login_as(ADMIN, &[Role::Admin]).await;
    let cred = create(&app, &admin, "poller", None).await;
    assert_eq!(
        get_token(&app, &cred.token, "/v1/monitor/telemetry")
            .await
            .status(),
        404
    );
}

#[tokio::test]
async fn adr0016_every_bad_token_gets_the_same_401() {
    let app = TestApp::spawn().await;
    let admin = app.login_as(ADMIN, &[Role::Admin]).await;
    let good = create(&app, &admin, "good", None).await;
    let revoked = create(&app, &admin, "revoked", None).await;
    let expired = create(&app, &admin, "expired", None).await;
    let wrong = create(&app, &admin, "wrong", None).await;
    assert_eq!(
        app.delete(
            &admin,
            &format!("/v1/admin/monitoring-credentials/{}", revoked.id)
        )
        .await
        .status(),
        204
    );
    sqlx::query(
        "UPDATE monitoring_credentials SET created_at = $2 - 2000, expires_at = $2 - 1000 WHERE id = $1::uuid",
    )
    .bind(&expired.id)
    .bind(now_ms())
    .execute(&app.db)
    .await
    .unwrap();
    let wrong_secret = format!("csl_mon_{}.{}", wrong.id.replace('-', ""), "B".repeat(43));
    let unknown = format!("csl_mon_{}.{}", "1".repeat(32), "C".repeat(43));
    let mut bodies = vec![];
    for t in [
        revoked.token.as_str(),
        expired.token.as_str(),
        wrong_secret.as_str(),
        unknown.as_str(),
        "csl_mon_",
        "csl_mon_short",
        &good.token.to_uppercase(),
        &format!("{}=", good.token),
    ] {
        let r = get_token(&app, t, "/v1/monitor/storage").await;
        let (status, body) = json_of(r).await;
        assert_eq!(status, 401, "{t:.30}");
        bodies.push(body);
    }
    assert!(bodies.windows(2).all(|w| w[0] == w[1]), "{bodies:?}");
    assert_eq!(bodies[0]["code"], "unauthorized");
    // ...and the good one still works.
    assert_eq!(
        get_token(&app, &good.token, "/v1/monitor/storage")
            .await
            .status(),
        200
    );
}

#[tokio::test]
async fn adr0016_failed_credential_logins_count_against_the_ip_bucket() {
    let app = TestApp::spawn_with(|c| c.rl_auth_ip_per_min = 3).await;
    let unknown = format!("csl_mon_{}.{}", "2".repeat(32), "D".repeat(43));
    let mut seen = vec![];
    for _ in 0..5 {
        seen.push(
            get_token(&app, &unknown, "/v1/monitor/storage")
                .await
                .status()
                .as_u16(),
        );
    }
    assert_eq!(seen, [401, 401, 401, 429, 429]);
}

#[tokio::test]
async fn adr0016_thirty_requests_per_minute_per_credential() {
    let app = TestApp::spawn().await;
    let admin = app.login_as(ADMIN, &[Role::Admin]).await;
    let a = create(&app, &admin, "a", None).await;
    let b = create(&app, &admin, "b", None).await;
    for i in 1..=30 {
        let r = get_token(&app, &a.token, "/v1/monitor/storage").await;
        assert_eq!(r.status(), 200, "request {i}");
    }
    let r = get_token(&app, &a.token, "/v1/monitor/storage").await;
    assert_eq!(r.status(), 429);
    let retry: u64 = r.headers()["retry-after"]
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    assert!((1..=60).contains(&retry));
    // Per credential: another one, and an admin session, are unaffected.
    assert_eq!(
        get_token(&app, &b.token, "/v1/monitor/storage")
            .await
            .status(),
        200
    );
    assert_eq!(app.get(&admin, "/v1/monitor/storage").await.status(), 200);
}

// ------------------------------------------------------------------ admin endpoints

#[tokio::test]
async fn adr0016_create_needs_admin_recent_login_and_valid_input() {
    let app = TestApp::spawn().await;
    let admin = app.login_as(ADMIN, &[Role::Admin]).await;
    let editor = app.login_as(EDITOR, &[Role::Editor]).await;
    let player = app.login(PLAYER).await;
    let path = "/v1/admin/monitoring-credentials";
    let ok = json!({"name": "poller"});
    for s in [&editor, &player] {
        assert_eq!(app.post_json(s, path, &ok).await.status(), 403);
        assert_eq!(app.get(s, path).await.status(), 403);
    }
    assert_eq!(
        app.client
            .post(app.url(path))
            .json(&ok)
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    for (body, field) in [
        (json!({"name": ""}), "name"),
        (json!({"name": "   "}), "name"),
        (json!({"name": "x".repeat(65)}), "name"),
        (json!({"name": "bad\nname"}), "name"),
        (
            json!({"name": "ok", "expires_in_days": 0}),
            "expires_in_days",
        ),
        (
            json!({"name": "ok", "expires_in_days": 91}),
            "expires_in_days",
        ),
    ] {
        let (status, b) = json_of(app.post_json(&admin, path, &body).await).await;
        assert_eq!(
            (status, b["code"].as_str()),
            (400, Some("validation_failed"))
        );
        assert_eq!(b["field"], field, "{body}");
    }
    // Default lifetime is 90 days; the name is trimmed; created_by is the admin.
    let r = app
        .post_json(&admin, path, &json!({"name": "  alerts poller  "}))
        .await;
    assert_eq!(r.status(), 201);
    let c: MonitoringCredentialCreated = r.json().await.unwrap();
    assert_eq!(c.credential.name, "alerts poller");
    assert_eq!(c.credential.created_by, Some(admin.user_id));
    let life = c.credential.expires_at - c.credential.created_at;
    assert_eq!(life, 90 * DAY);

    // Step-up: a session older than the window cannot create, but may list and revoke.
    age_session(&app, &admin, 11).await;
    let (status, b) = json_of(app.post_json(&admin, path, &ok).await).await;
    assert_eq!((status, b["code"].as_str()), (403, Some("reauth_required")));
    assert_eq!(b["reauth_window_s"], 600);
    assert_eq!(app.get(&admin, path).await.status(), 200);
    let id = c.credential.id.0;
    assert_eq!(
        app.delete(&admin, &format!("{path}/{id}")).await.status(),
        204,
        "revoke needs no step-up"
    );
}

#[tokio::test]
async fn adr0016_at_most_five_active_credentials() {
    let app = TestApp::spawn().await;
    let admin = app.login_as(ADMIN, &[Role::Admin]).await;
    let path = "/v1/admin/monitoring-credentials";
    let mut made = vec![];
    for i in 0..5 {
        made.push(create(&app, &admin, &format!("c{i}"), Some(1)).await);
    }
    let (status, b) = json_of(app.post_json(&admin, path, &json!({"name": "sixth"})).await).await;
    assert_eq!((status, b["code"].as_str()), (409, Some("conflict")));
    // Revoking frees a slot; an expired credential does not count either.
    assert_eq!(
        app.delete(&admin, &format!("{path}/{}", made[0].id))
            .await
            .status(),
        204
    );
    sqlx::query("UPDATE monitoring_credentials SET created_at = $2 - 2000, expires_at = $2 - 1000 WHERE id = $1::uuid")
        .bind(&made[1].id)
        .bind(now_ms())
        .execute(&app.db)
        .await
        .unwrap();
    create(&app, &admin, "sixth", None).await;
    create(&app, &admin, "seventh", None).await;
    let (status, _) = json_of(
        app.post_json(&admin, path, &json!({"name": "eighth"}))
            .await,
    )
    .await;
    assert_eq!(status, 409);
}

#[tokio::test]
async fn adr0016_concurrent_creates_cannot_exceed_the_cap() {
    let app = TestApp::spawn().await;
    let admin = app.login_as(ADMIN, &[Role::Admin]).await;
    let mut set = tokio::task::JoinSet::new();
    for i in 0..9 {
        let client = app.client.clone();
        let url = app.url("/v1/admin/monitoring-credentials");
        let bearer = admin.bearer();
        set.spawn(async move {
            client
                .post(url)
                .bearer_auth(bearer)
                .json(&json!({"name": format!("p{i}")}))
                .send()
                .await
                .unwrap()
                .status()
                .as_u16()
        });
    }
    let mut ok = 0;
    while let Some(s) = set.join_next().await {
        match s.unwrap() {
            201 => ok += 1,
            409 => {}
            other => panic!("unexpected {other}"),
        }
    }
    assert_eq!(ok, 5);
}

#[tokio::test]
async fn adr0016_revoke_is_immediate_idempotent_and_audited() {
    let app = TestApp::spawn().await;
    let admin = app.login_as(ADMIN, &[Role::Admin]).await;
    let editor = app.login_as(EDITOR, &[Role::Editor]).await;
    let c = create(&app, &admin, "poller", None).await;
    let path = format!("/v1/admin/monitoring-credentials/{}", c.id);
    assert_eq!(
        get_token(&app, &c.token, "/v1/monitor/storage")
            .await
            .status(),
        200
    );
    assert_eq!(app.delete(&editor, &path).await.status(), 403);
    assert_eq!(app.delete(&admin, &path).await.status(), 204);
    // Takes effect on the very next request.
    assert_eq!(
        get_token(&app, &c.token, "/v1/monitor/storage")
            .await
            .status(),
        401
    );
    assert_eq!(app.delete(&admin, &path).await.status(), 204);
    assert_eq!(
        app.delete(
            &admin,
            "/v1/admin/monitoring-credentials/0192a000-0000-7000-8000-0000000000ff"
        )
        .await
        .status(),
        404
    );
    assert_eq!(audit_count(&app, "monitoring_credential.create").await, 1);
    assert_eq!(audit_count(&app, "monitoring_credential.revoke").await, 1);
    let (actor, target_type, target_id): (Option<uuid::Uuid>, Option<String>, Option<String>) =
        sqlx::query_as(
            "SELECT actor_user_id, target_type, target_id FROM audit_log WHERE action = 'monitoring_credential.revoke'",
        )
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert_eq!(actor, Some(admin.user_id.0));
    assert_eq!(target_type.as_deref(), Some("monitoring_credential"));
    assert_eq!(target_id.as_deref(), Some(c.id.as_str()));
    let revoked_by: Option<uuid::Uuid> =
        sqlx::query_scalar("SELECT revoked_by FROM monitoring_credentials")
            .fetch_one(&app.db)
            .await
            .unwrap();
    assert_eq!(revoked_by, Some(admin.user_id.0));
}

#[tokio::test]
async fn adr0016_list_is_newest_first_with_status_and_creator() {
    let app = TestApp::spawn().await;
    let admin = app.login_as(ADMIN, &[Role::Admin]).await;
    let admin2 = app.login_as(ADMIN2, &[Role::Admin]).await;
    let old = create(&app, &admin, "old", None).await;
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    let mid = create(&app, &admin2, "mid", None).await;
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    let new = create(&app, &admin, "new", None).await;
    app.delete(
        &admin,
        &format!("/v1/admin/monitoring-credentials/{}", mid.id),
    )
    .await;
    sqlx::query("UPDATE monitoring_credentials SET created_at = $2 - 2000, expires_at = $2 - 1000 WHERE id = $1::uuid")
        .bind(&old.id)
        .bind(now_ms())
        .execute(&app.db)
        .await
        .unwrap();
    // Deleting the creator keeps the credential (created_by -> NULL).
    sqlx::query("DELETE FROM users WHERE id = $1")
        .bind(admin2.user_id.0)
        .execute(&app.db)
        .await
        .unwrap();
    let (status, list) = json_of(app.get(&admin, "/v1/admin/monitoring-credentials").await).await;
    assert_eq!(status, 200);
    let rows = list.as_array().unwrap();
    let order: Vec<&str> = rows.iter().map(|r| r["name"].as_str().unwrap()).collect();
    // `old` was back-dated, so it is the oldest by created_at too.
    assert_eq!(order, ["new", "mid", "old"]);
    let by = |n: &str| rows.iter().find(|r| r["name"] == n).unwrap();
    assert_eq!(by("new")["status"], "active");
    assert_eq!(by("new")["created_by"], admin.user_id.to_string());
    assert!(by("new")["created_by_name"].is_string());
    assert_eq!(by("mid")["status"], "revoked");
    assert!(by("mid")["created_by"].is_null());
    assert_eq!(by("old")["status"], "expired");
    assert_eq!(by("new")["id"], new.id.as_str());
    let text = list.to_string();
    for forbidden in ["secret", "hash", "csl_mon_", "token"] {
        assert!(!text.contains(forbidden), "{forbidden} in {text}");
    }
}

// ------------------------------------------------------------------ secrecy and audit

#[tokio::test]
async fn adr0016_only_a_hash_of_the_secret_is_stored_and_nothing_leaks() {
    let app = TestApp::spawn().await;
    let admin = app.login_as(ADMIN, &[Role::Admin]).await;
    let c = create(&app, &admin, "poller", None).await;
    let parsed = MonitoringToken::parse(&c.token).unwrap();
    let secret = parsed.secret.to_owned();
    // Exercise every audit path, including rejections.
    get_token(&app, &c.token, "/v1/monitor/storage").await;
    let bad = format!("csl_mon_{}.{}", c.id.replace('-', ""), "E".repeat(43));
    get_token(&app, &bad, "/v1/monitor/storage").await;
    get_token(&app, &c.token, "/v1/admin/storage").await; // 403 on a non-monitor route
    app.delete(
        &admin,
        &format!("/v1/admin/monitoring-credentials/{}", c.id),
    )
    .await;

    let stored: Vec<u8> = sqlx::query_scalar("SELECT secret_hash FROM monitoring_credentials")
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert_eq!(stored, Sha256::digest(secret.as_bytes()).to_vec());
    let hash_hex = hex::encode(&stored);
    let hash_b64 = {
        use base64::Engine;
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(&stored)
    };
    let dump: String =
        sqlx::query_scalar("SELECT coalesce(string_agg(a::text, ' '), '') FROM audit_log a")
            .fetch_one(&app.db)
            .await
            .unwrap();
    for needle in [
        secret.as_str(),
        c.token.as_str(),
        "E".repeat(43).as_str(),
        hash_hex.as_str(),
        hash_b64.as_str(),
    ] {
        assert!(
            !dump.contains(needle),
            "{needle:.12} found in the audit log"
        );
    }
    // The creation response is the only place the token appears (list never shows it).
    let (_, list) = json_of(app.get(&admin, "/v1/admin/monitoring-credentials").await).await;
    assert!(!list.to_string().contains(&secret));
}

#[tokio::test]
async fn adr0016_last_used_and_audit_rows_are_throttled() {
    let app = TestApp::spawn().await;
    let admin = app.login_as(ADMIN, &[Role::Admin]).await;
    let c = create(&app, &admin, "poller", None).await;
    let last_used = || async {
        let r: (Option<i64>, Option<String>) = sqlx::query_as(
            "SELECT last_used_at, last_used_ip FROM monitoring_credentials WHERE id = $1::uuid",
        )
        .bind(&c.id)
        .fetch_one(&app.db)
        .await
        .unwrap();
        r
    };
    assert_eq!(last_used().await, (None, None));
    get_token(&app, &c.token, "/v1/monitor/storage").await;
    let (first, ip) = last_used().await;
    assert!(first.is_some());
    assert_eq!(ip.as_deref(), Some("127.0.0.1"));
    assert_eq!(audit_count(&app, "monitoring_credential.use").await, 1);
    // Within a minute: no write, no new audit row.
    get_token(&app, &c.token, "/v1/monitor/storage").await;
    get_token(&app, &c.token, "/v1/monitor/telemetry").await;
    assert_eq!(last_used().await.0, first);
    assert_eq!(audit_count(&app, "monitoring_credential.use").await, 1);
    // After a minute: last_used moves, but it is still the same UTC day: no new audit row.
    let two_min_ago = first.unwrap() - 120_000;
    sqlx::query("UPDATE monitoring_credentials SET last_used_at = $1 WHERE id = $2::uuid")
        .bind(two_min_ago)
        .bind(&c.id)
        .execute(&app.db)
        .await
        .unwrap();
    get_token(&app, &c.token, "/v1/monitor/storage").await;
    assert!(last_used().await.0.unwrap() > two_min_ago);
    let expected_use_rows = if two_min_ago / DAY == now_ms() / DAY {
        1
    } else {
        2
    };
    assert_eq!(
        audit_count(&app, "monitoring_credential.use").await,
        expected_use_rows
    );
    // A previous use on an earlier UTC day: the next request is audited again.
    let before = audit_count(&app, "monitoring_credential.use").await;
    sqlx::query("UPDATE monitoring_credentials SET last_used_at = $1 WHERE id = $2::uuid")
        .bind(now_ms() - 2 * DAY)
        .bind(&c.id)
        .execute(&app.db)
        .await
        .unwrap();
    get_token(&app, &c.token, "/v1/monitor/storage").await;
    assert_eq!(
        audit_count(&app, "monitoring_credential.use").await,
        before + 1
    );

    // `.rejected`: bad secret for a known id, at most once per hour; unknown ids and malformed
    // tokens write nothing.
    let bad = format!("csl_mon_{}.{}", c.id.replace('-', ""), "F".repeat(43));
    for _ in 0..4 {
        assert_eq!(
            get_token(&app, &bad, "/v1/monitor/storage").await.status(),
            401
        );
    }
    assert_eq!(audit_count(&app, "monitoring_credential.rejected").await, 1);
    let unknown = format!("csl_mon_{}.{}", "3".repeat(32), "G".repeat(43));
    get_token(&app, &unknown, "/v1/monitor/storage").await;
    get_token(&app, "csl_mon_nope", "/v1/monitor/storage").await;
    assert_eq!(audit_count(&app, "monitoring_credential.rejected").await, 1);
    sqlx::query(
        "UPDATE audit_log SET at = at - 7200000 WHERE action = 'monitoring_credential.rejected'",
    )
    .execute(&app.db)
    .await
    .unwrap();
    get_token(&app, &bad, "/v1/monitor/storage").await;
    assert_eq!(audit_count(&app, "monitoring_credential.rejected").await, 2);
    // Revoked and expired credentials are rejections too (separate hourly budget per id).
    let d = create(&app, &admin, "second", None).await;
    app.delete(
        &admin,
        &format!("/v1/admin/monitoring-credentials/{}", d.id),
    )
    .await;
    get_token(&app, &d.token, "/v1/monitor/storage").await;
    let reasons: Vec<String> = sqlx::query_scalar(
        "SELECT details ->> 'reason' FROM audit_log WHERE action = 'monitoring_credential.rejected' ORDER BY id",
    )
    .fetch_all(&app.db)
    .await
    .unwrap();
    assert_eq!(reasons, ["bad_secret", "bad_secret", "revoked"]);
}

#[tokio::test]
async fn adr0016_maintenance_prunes_credentials_90_days_after_revocation_or_expiry() {
    let app = TestApp::spawn().await;
    let admin = app.login_as(ADMIN, &[Role::Admin]).await;
    let keep_active = create(&app, &admin, "active", None).await;
    let revoked_old = create(&app, &admin, "revoked-old", None).await;
    let revoked_recent = create(&app, &admin, "revoked-recent", None).await;
    let expired_old = create(&app, &admin, "expired-old", None).await;
    let expired_recent = create(&app, &admin, "expired-recent", None).await;
    let now = now_ms();
    for (c, revoked, expires, created) in [
        (
            &revoked_old,
            Some(now - 91 * DAY),
            now + DAY,
            now - 100 * DAY,
        ),
        (
            &revoked_recent,
            Some(now - 89 * DAY),
            now + DAY,
            now - 100 * DAY,
        ),
        (&expired_old, None, now - 91 * DAY, now - 100 * DAY),
        (&expired_recent, None, now - 89 * DAY, now - 100 * DAY),
    ] {
        sqlx::query(
            "UPDATE monitoring_credentials SET revoked_at = $2, expires_at = $3, created_at = $4 WHERE id = $1::uuid",
        )
        .bind(&c.id)
        .bind(revoked)
        .bind(expires)
        .bind(created)
        .execute(&app.db)
        .await
        .unwrap();
    }
    csl_api::maintenance::prune(&app.state).await.unwrap();
    let left: Vec<String> =
        sqlx::query_scalar("SELECT name FROM monitoring_credentials ORDER BY name")
            .fetch_all(&app.db)
            .await
            .unwrap();
    assert_eq!(left, ["active", "expired-recent", "revoked-recent"]);
    assert_eq!(
        get_token(&app, &keep_active.token, "/v1/monitor/storage")
            .await
            .status(),
        200
    );
}
