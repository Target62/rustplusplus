//! Shared integration-test harness: fresh PostgreSQL database per test (`csl_a08_*`), the real
//! router on an ephemeral port, an in-memory object store double and a **test-only** mock
//! Steam (OpenID `check_authentication` + Web API) server.
#![allow(dead_code)]

#[path = "../../src/dev_store.rs"]
pub mod mem_store;

use async_trait::async_trait;
use axum::extract::{Form, Query, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use csl_api::config::Config;
use csl_api::highlights::{HighlightSink, SinkBatch};
use csl_contracts::api::{
    DeviceAuthStart, DeviceTokenRequest, DeviceTokenResponse, Role, TokenPair,
};
use csl_contracts::clip::{ClipMetadata, UploadStatus, VideoCodec, VideoInfo};
use csl_contracts::highlight::Highlight;
use csl_contracts::ids::{ClipId, ServerId, UserId};
use csl_contracts::telemetry::{TelemetryBatch, TelemetryEvent};
use mem_store::MemStore;
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use uuid::Uuid;

const PG_ADMIN_URL: &str = "postgres://postgres:postgres@127.0.0.1:5432";

// ---------------------------------------------------------------- mock Steam (test only)

pub struct SteamMock {
    pub addr: SocketAddr,
    pub check_calls: AtomicU32,
    pub respond_valid: AtomicBool,
    pub last_form: Mutex<Option<HashMap<String, String>>>,
    pub api_key: String,
}

async fn mock_check_auth(
    State(m): State<Arc<SteamMock>>,
    Form(form): Form<HashMap<String, String>>,
) -> String {
    m.check_calls.fetch_add(1, Ordering::SeqCst);
    let ok = form.get("openid.mode").map(String::as_str) == Some("check_authentication")
        && m.respond_valid.load(Ordering::SeqCst);
    *m.last_form.lock().unwrap() = Some(form);
    format!(
        "ns:http://specs.openid.net/auth/2.0\nis_valid:{}\n",
        if ok { "true" } else { "false" }
    )
}

async fn mock_profile(
    State(m): State<Arc<SteamMock>>,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Json<serde_json::Value>, axum::http::StatusCode> {
    if q.get("key") != Some(&m.api_key) {
        return Err(axum::http::StatusCode::FORBIDDEN);
    }
    let id = q.get("steamids").cloned().unwrap_or_default();
    Ok(Json(serde_json::json!({ "response": { "players": [{
        "steamid": id,
        "personaname": format!("Steam Persona {}", &id[id.len().saturating_sub(4)..]),
        "avatarfull": "https://avatars.example.com/a.jpg"
    }]}})))
}

impl SteamMock {
    async fn spawn() -> Arc<Self> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mock = Arc::new(Self {
            addr: listener.local_addr().unwrap(),
            check_calls: AtomicU32::new(0),
            respond_valid: AtomicBool::new(true),
            last_form: Mutex::new(None),
            api_key: "test-steam-key".into(),
        });
        let app = Router::new()
            .route("/openid/login", post(mock_check_auth))
            .route("/ISteamUser/GetPlayerSummaries/v0002/", get(mock_profile))
            .with_state(mock.clone());
        tokio::spawn(async move {
            axum::serve(listener, app).await.ok();
        });
        mock
    }
    pub fn endpoint(&self) -> String {
        format!("http://{}/openid/login", self.addr)
    }
}

// ---------------------------------------------------------------- highlight sink double

type SinkFn = Box<dyn FnMut(&SinkBatch<'_>) -> Vec<Highlight> + Send>;

/// Test double for the P2 highlight engine seam.
#[derive(Default)]
pub struct TestSink {
    pub f: Mutex<Option<SinkFn>>,
    pub seen_events: Mutex<Vec<TelemetryEvent>>,
}

#[async_trait]
impl HighlightSink for TestSink {
    async fn process(&self, batch: SinkBatch<'_>) -> Vec<Highlight> {
        self.seen_events
            .lock()
            .unwrap()
            .extend(batch.events.iter().cloned());
        match self.f.lock().unwrap().as_mut() {
            Some(f) => f(&batch),
            None => vec![],
        }
    }
}

// ---------------------------------------------------------------- app

/// Builds a highlight sink from the freshly migrated test database.
pub type SinkFactory = Box<dyn FnOnce(&PgPool) -> Arc<dyn HighlightSink>>;

pub struct TestApp {
    pub base: String,
    pub ws_base: String,
    pub db: PgPool,
    pub db_name: String,
    pub store: Arc<MemStore>,
    pub steam: Arc<SteamMock>,
    pub sink: Arc<TestSink>,
    pub client: reqwest::Client,
    pub cfg: Config,
    pub state: csl_api::AppState,
    /// `__Host-csl_login` cookie per login `state` (the browser that confirmed it, SEC-001).
    pub login_cookies: Mutex<HashMap<String, String>>,
    shutdown: Option<tokio::sync::oneshot::Sender<()>>,
}

/// What a browser holds after opening the confirmation page.
#[derive(Debug, Clone)]
pub struct ConfirmPage {
    pub status: u16,
    pub html: String,
    /// `__Host-csl_csrf` cookie value (set on the first visit).
    pub csrf_cookie: Option<String>,
    /// Hidden `csrf` form field.
    pub csrf: Option<String>,
}

/// Value of cookie `name` from the response's `Set-Cookie` headers.
pub fn set_cookie_value(r: &reqwest::Response, name: &str) -> Option<String> {
    r.headers()
        .get_all("set-cookie")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .find_map(|v| {
            let first = v.split(';').next()?.trim();
            let (k, val) = first.split_once('=')?;
            (k == name).then(|| val.to_owned())
        })
}

fn state_param(url: &str) -> Option<String> {
    let u = url::Url::parse(url).ok()?;
    let found = u
        .query_pairs()
        .find(|(k, _)| k == "state")
        .map(|(_, v)| v.into_owned());
    found.or_else(|| {
        // inside `openid.return_to`
        let rt = u
            .query_pairs()
            .find(|(k, _)| k == "openid.return_to")?
            .1
            .into_owned();
        state_param(&rt)
    })
}

pub struct Session {
    pub user_id: UserId,
    pub steam_id: u64,
    pub tokens: TokenPair,
}

impl Session {
    pub fn bearer(&self) -> String {
        self.tokens.access_token.clone()
    }
}

impl Drop for TestApp {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
        let name = self.db_name.clone();
        // Best-effort cleanup on a throwaway runtime (Drop cannot be async).
        let _ = std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            rt.block_on(async {
                if let Ok(pool) = PgPoolOptions::new()
                    .max_connections(1)
                    .connect(&format!("{PG_ADMIN_URL}/postgres"))
                    .await
                {
                    let _ = sqlx::query(&format!("DROP DATABASE IF EXISTS {name} WITH (FORCE)"))
                        .execute(&pool)
                        .await;
                }
            });
        })
        .join();
    }
}

impl TestApp {
    pub async fn spawn() -> Self {
        Self::spawn_with(|_| {}).await
    }

    pub async fn spawn_with(customize: impl FnOnce(&mut Config)) -> Self {
        Self::spawn_full(customize, None, None).await
    }

    /// As [`Self::spawn_with`] with an explicit object store (e.g. `R2Store` against an S3
    /// emulator) and/or highlight sink built from the test database (e.g. the real
    /// `EngineSink`). `app.store` / `app.sink` keep pointing at the unused doubles then.
    pub async fn spawn_full(
        customize: impl FnOnce(&mut Config),
        store_override: Option<csl_api::store::DynStore>,
        sink_override: Option<SinkFactory>,
    ) -> Self {
        let db_name = format!("csl_a08_{}", Uuid::new_v4().simple());
        let admin = PgPoolOptions::new()
            .max_connections(1)
            .connect(&format!("{PG_ADMIN_URL}/postgres"))
            .await
            .expect("postgres reachable");
        sqlx::query(&format!("CREATE DATABASE {db_name}"))
            .execute(&admin)
            .await
            .unwrap();
        admin.close().await;
        let db_url = format!("{PG_ADMIN_URL}/{db_name}");

        let steam = SteamMock::spawn().await;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base = format!("http://{addr}");

        let mut cfg = Config::with_defaults(&db_url, &base, [7u8; 32]);
        cfg.db_max_connections = 6;
        cfg.steam_openid_endpoint = steam.endpoint();
        cfg.steam_api_base_url = format!("http://{}", steam.addr);
        cfg.rl_auth_ip_per_min = 100_000;
        cfg.rl_device_poll_ip_per_min = 100_000;
        cfg.rl_presign_user_per_min = 100_000;
        cfg.ws_heartbeat = std::time::Duration::from_millis(300);
        cfg.ws_idle_timeout = std::time::Duration::from_secs(30);
        customize(&mut cfg);
        cfg.validate().expect("test config valid");

        let db = csl_api::db::connect(&cfg).await.unwrap();
        csl_api::db::migrate(&db).await.unwrap();
        let store = Arc::new(MemStore::new());
        let sink = Arc::new(TestSink::default());
        let state = csl_api::build_state(
            cfg.clone(),
            db.clone(),
            store_override.unwrap_or_else(|| store.clone()),
            match sink_override {
                Some(make) => make(&db),
                None => sink.clone(),
            },
        )
        .expect("state");
        let (tx, rx) = tokio::sync::oneshot::channel::<()>();
        let st = state.clone();
        tokio::spawn(async move {
            let _ = csl_api::serve(st, listener, async {
                let _ = rx.await;
            })
            .await;
        });
        Self {
            ws_base: format!("ws://{addr}"),
            base,
            db,
            db_name,
            store,
            steam,
            sink,
            client: reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(std::time::Duration::from_secs(20))
                .build()
                .unwrap(),
            cfg,
            state,
            login_cookies: Mutex::new(HashMap::new()),
            shutdown: Some(tx),
        }
    }

    pub fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base)
    }

    // ------------------------------------------------------------ steam / login

    /// Parameters Steam would append to `return_to` after a successful sign-in.
    pub fn assertion_params(&self, return_to: &str, steam_id: u64) -> Vec<(String, String)> {
        let claimed = format!("https://steamcommunity.com/openid/id/{steam_id}");
        vec![
            (
                "openid.ns".into(),
                "http://specs.openid.net/auth/2.0".into(),
            ),
            ("openid.mode".into(), "id_res".into()),
            ("openid.op_endpoint".into(), self.steam.endpoint()),
            ("openid.claimed_id".into(), claimed.clone()),
            ("openid.identity".into(), claimed),
            ("openid.return_to".into(), return_to.into()),
            ("openid.response_nonce".into(), fresh_nonce()),
            ("openid.assoc_handle".into(), "1234567890".into()),
            (
                "openid.signed".into(),
                "signed,op_endpoint,claimed_id,identity,return_to,response_nonce,assoc_handle"
                    .into(),
            ),
            ("openid.sig".into(), "c2ln".into()),
        ]
    }

    pub fn callback_url(&self, return_to: &str, params: &[(String, String)]) -> String {
        let mut u = url::Url::parse(return_to).unwrap();
        u.query_pairs_mut().extend_pairs(params.iter());
        u.to_string()
    }

    pub async fn device_start(&self) -> DeviceAuthStart {
        self.client
            .post(self.url("/v1/auth/device"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap()
    }

    /// Open the confirmation page like a browser (optionally with an existing CSRF cookie).
    pub async fn open_confirm_page(&self, url: &str, csrf_cookie: Option<&str>) -> ConfirmPage {
        let mut req = self.client.get(url);
        if let Some(c) = csrf_cookie {
            req = req.header("cookie", format!("__Host-csl_csrf={c}"));
        }
        let r = req.send().await.unwrap();
        let status = r.status().as_u16();
        let fresh = set_cookie_value(&r, "__Host-csl_csrf");
        let html = r.text().await.unwrap();
        let csrf = html
            .split("name=\"csrf\" value=\"")
            .nth(1)
            .and_then(|rest| rest.split('"').next().map(str::to_owned));
        ConfirmPage {
            status,
            html,
            csrf_cookie: fresh.or_else(|| csrf_cookie.map(str::to_owned)),
            csrf,
        }
    }

    /// Submit a confirm (`/auth/steam/start`) or deny (`/auth/steam/deny`) form.
    pub async fn post_form(
        &self,
        path: &str,
        form: &[(&str, &str)],
        cookies: &[(&str, &str)],
    ) -> reqwest::Response {
        let mut req = self.client.post(self.url(path)).form(form);
        if !cookies.is_empty() {
            let c: Vec<String> = cookies.iter().map(|(k, v)| format!("{k}={v}")).collect();
            req = req.header("cookie", c.join("; "));
        }
        req.send().await.unwrap()
    }

    /// GET a Steam callback URL from the browser that confirmed the login (sends its
    /// `__Host-csl_login` cookie when known).
    pub async fn callback(&self, url: String) -> reqwest::Response {
        let cookie =
            state_param(&url).and_then(|st| self.login_cookies.lock().unwrap().get(&st).cloned());
        let mut req = self.client.get(url);
        if let Some(c) = cookie {
            req = req.header("cookie", format!("__Host-csl_login={c}"));
        }
        req.send().await.unwrap()
    }

    /// Start a device login and walk through the browser steps up to (and including) the
    /// redirect to Steam. Returns the device start response and the `openid.return_to`.
    pub async fn begin_login(&self) -> (DeviceAuthStart, String) {
        let start = self.device_start().await;
        let page = self.open_confirm_page(&start.verification_url, None).await;
        assert_eq!(page.status, 200, "{}", page.html);
        let csrf_cookie = page.csrf_cookie.expect("csrf cookie");
        let r = self
            .post_form(
                "/auth/steam/start",
                &[
                    ("user_code", &start.user_code),
                    ("confirm", "1"),
                    ("csrf", page.csrf.as_deref().expect("csrf field")),
                ],
                &[("__Host-csl_csrf", &csrf_cookie)],
            )
            .await;
        assert_eq!(r.status(), 303, "confirm should redirect to steam");
        let login_cookie = set_cookie_value(&r, "__Host-csl_login").expect("login cookie");
        let loc = r.headers()["location"].to_str().unwrap().to_owned();
        assert!(loc.starts_with(&self.steam.endpoint()), "{loc}");
        let u = url::Url::parse(&loc).unwrap();
        let return_to = u
            .query_pairs()
            .find(|(k, _)| k == "openid.return_to")
            .unwrap()
            .1
            .into_owned();
        self.login_cookies
            .lock()
            .unwrap()
            .insert(state_param(&return_to).expect("state"), login_cookie);
        (start, return_to)
    }

    pub async fn poll_token(&self, device_code: &str) -> reqwest::Response {
        self.client
            .post(self.url("/v1/auth/device/token"))
            .json(&DeviceTokenRequest {
                device_code: device_code.into(),
            })
            .send()
            .await
            .unwrap()
    }

    /// Full device-flow login for `steam_id` (new user is created on first login).
    pub async fn login(&self, steam_id: u64) -> Session {
        let (start, return_to) = self.begin_login().await;
        let params = self.assertion_params(&return_to, steam_id);
        let cb = self.callback(self.callback_url(&return_to, &params)).await;
        assert_eq!(cb.status(), 200, "{}", cb.text().await.unwrap());
        let resp: DeviceTokenResponse = self
            .poll_token(&start.device_code)
            .await
            .json()
            .await
            .unwrap();
        let DeviceTokenResponse::Complete { tokens } = resp else {
            panic!("expected complete, got {resp:?}")
        };
        let user_id: Uuid = sqlx::query_scalar("SELECT id FROM users WHERE steam_id = $1")
            .bind(steam_id as i64)
            .fetch_one(&self.db)
            .await
            .unwrap();
        Session {
            user_id: UserId(user_id),
            steam_id,
            tokens,
        }
    }

    pub async fn login_as(&self, steam_id: u64, roles: &[Role]) -> Session {
        let s = self.login(steam_id).await;
        for r in roles {
            let name = match r {
                Role::Player => "player",
                Role::Editor => "editor",
                Role::Admin => "admin",
            };
            sqlx::query(
                "INSERT INTO user_roles (user_id, role, granted_at) VALUES ($1,$2,0) ON CONFLICT DO NOTHING",
            )
            .bind(s.user_id.0)
            .bind(name)
            .execute(&self.db)
            .await
            .unwrap();
        }
        s
    }

    // ------------------------------------------------------------ http helpers

    pub async fn get(&self, s: &Session, path: &str) -> reqwest::Response {
        self.client
            .get(self.url(path))
            .bearer_auth(s.bearer())
            .send()
            .await
            .unwrap()
    }

    pub async fn post_json<T: serde::Serialize>(
        &self,
        s: &Session,
        path: &str,
        body: &T,
    ) -> reqwest::Response {
        self.client
            .post(self.url(path))
            .bearer_auth(s.bearer())
            .json(body)
            .send()
            .await
            .unwrap()
    }

    pub async fn delete(&self, s: &Session, path: &str) -> reqwest::Response {
        self.client
            .delete(self.url(path))
            .bearer_auth(s.bearer())
            .send()
            .await
            .unwrap()
    }

    // ------------------------------------------------------------ telemetry

    /// Register a game server through the admin API. Returns `(server_id, secret)`.
    pub async fn register_server(&self, admin: &Session, name: &str) -> (ServerId, String) {
        let r = self
            .post_json(
                admin,
                "/v1/admin/servers",
                &serde_json::json!({ "name": name, "region": "eu" }),
            )
            .await;
        assert_eq!(r.status(), 201);
        let s: csl_contracts::api::ServerSecret = r.json().await.unwrap();
        (s.server_id, s.secret)
    }

    pub async fn send_batch_at(
        &self,
        server: ServerId,
        secret: &str,
        batch: &TelemetryBatch,
        timestamp: i64,
    ) -> reqwest::Response {
        let body = serde_json::to_vec(batch).unwrap();
        self.send_raw_batch(server, secret, body, timestamp).await
    }

    pub async fn send_raw_batch(
        &self,
        server: ServerId,
        secret: &str,
        body: Vec<u8>,
        timestamp: i64,
    ) -> reqwest::Response {
        let ts = timestamp.to_string();
        let sig = csl_telemetry::signing::sign(secret.as_bytes(), &ts, &body);
        self.client
            .post(self.url("/v1/telemetry/batch"))
            .header("X-CSL-Server", server.to_string())
            .header("X-CSL-Timestamp", ts)
            .header("X-CSL-Signature", sig)
            .header("content-type", "application/json")
            .body(body)
            .send()
            .await
            .unwrap()
    }

    pub async fn send_batch(
        &self,
        server: ServerId,
        secret: &str,
        batch: &TelemetryBatch,
    ) -> reqwest::Response {
        self.send_batch_at(server, secret, batch, now_s()).await
    }
}

pub fn now_s() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

pub fn now_ms() -> i64 {
    now_s() * 1000
}

/// `YYYY-MM-DDThh:mm:ssZ<random>` as Steam produces.
pub fn fresh_nonce() -> String {
    nonce_at(now_s())
}

pub fn nonce_at(unix_s: i64) -> String {
    let days = unix_s.div_euclid(86_400);
    let secs = unix_s.rem_euclid(86_400);
    // civil_from_days (Howard Hinnant)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z{}",
        secs / 3600,
        secs % 3600 / 60,
        secs % 60,
        Uuid::new_v4().simple()
    )
}

// ---------------------------------------------------------------- sample data

pub fn sample_clip(sha_seed: u8, size: u64) -> ClipMetadata {
    ClipMetadata {
        id: ClipId::new(),
        owner: None,
        created_at: now_ms(),
        title: "Triple kill on the dome".into(),
        duration_ms: 20_000,
        video: VideoInfo {
            codec: VideoCodec::H264,
            width: 1920,
            height: 1080,
            fps: 60.0,
            bitrate_kbps: 20_000,
            encoder: None,
        },
        audio_tracks: vec![],
        size_bytes: size,
        sha256: Some(format!("{sha_seed:02x}").repeat(32)),
        highlight: None,
        match_context: None,
        local_path: Some("C:\\Users\\me\\clip.mp4".into()),
        upload: UploadStatus::NotUploaded,
        favorite: false,
        tags: vec![],
    }
}

/// Upload a registered clip fully through the API (parts simulated on the store double).
pub async fn upload_clip(app: &TestApp, s: &Session, clip: &ClipMetadata) -> ClipMetadata {
    use csl_contracts::api::{
        CompleteUploadRequest, CompletedPart, CreateUploadRequest, CreateUploadResponse,
    };
    let r = app
        .post_json(
            s,
            &format!("/v1/clips/{}/upload", clip.id),
            &CreateUploadRequest {
                size_bytes: clip.size_bytes,
                sha256: clip.sha256.clone().unwrap(),
                content_type: "video/mp4".into(),
            },
        )
        .await;
    assert_eq!(r.status(), 200, "{}", r.text().await.unwrap());
    let up: CreateUploadResponse = r.json().await.unwrap();
    let mut parts = vec![];
    for n in 1..=up.part_count {
        let len = if n < up.part_count {
            up.part_size
        } else {
            clip.size_bytes - up.part_size * u64::from(up.part_count - 1)
        };
        let etag = app
            .store
            .put_part(&provider_id(app, up.upload_id.0).await, n, len);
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
    r.json().await.unwrap()
}

/// Provider-side multipart id (`mp-N`) of an upload, read back from the database.
pub async fn provider_id(app: &TestApp, upload: Uuid) -> String {
    sqlx::query_scalar("SELECT provider_upload_id FROM uploads WHERE id = $1")
        .bind(upload)
        .fetch_one(&app.db)
        .await
        .unwrap()
}

/// Register `clip` through the ADR-0011/0014 DTO: a telemetry highlight is sent as a
/// `highlight_id` reference, a manual one as `manual_highlight`.
pub async fn register_clip(app: &TestApp, s: &Session, clip: &ClipMetadata) -> ClipMetadata {
    let req = csl_contracts::api::RegisterClipRequest::from_clip(
        clip,
        clip.sha256.clone().expect("test clips carry a sha256"),
    );
    let r = app.post_json(s, "/v1/clips", &req).await;
    assert!(
        r.status() == 201 || r.status() == 200,
        "{}",
        r.text().await.unwrap()
    );
    r.json().await.unwrap()
}

/// Store `h` as a server-authored highlight, exactly like the backend highlight engine does
/// after ingest (`telemetry::store_and_push_highlight`). ADR-0014: only such rows can make a
/// clip verified.
pub async fn store_server_highlight(app: &TestApp, h: &Highlight) {
    let kinds: Vec<String> = h.kinds.iter().map(csl_api::clips::kind_tag).collect();
    let events: Vec<Uuid> = h.event_ids.iter().map(|e| e.0).collect();
    sqlx::query(
        "INSERT INTO highlights (id, user_id, player_steam_id, match_id, round, score, kinds, title,
            window_start, window_end, peak_ms, event_ids, body, status, created_at)
         VALUES ($1, (SELECT id FROM users WHERE steam_id = $2), $2, $3, $4, $5, $6, $7,
                 $8, $9, $10, $11, $12, 'detected', $13)",
    )
    .bind(h.id.0)
    .bind(h.player.0 as i64)
    .bind(h.match_id.map(|m| m.0))
    .bind(h.round.map(|r| r as i32))
    .bind(h.score)
    .bind(&kinds)
    .bind(&h.title)
    .bind(h.window.start_ms)
    .bind(h.window.end_ms)
    .bind(h.peak_ms)
    .bind(&events)
    .bind(serde_json::to_value(h).unwrap())
    .bind(now_ms())
    .execute(&app.db)
    .await
    .unwrap();
}

// ---------------------------------------------------------------- telemetry builders

use csl_contracts::highlight::{HighlightKind, HighlightSource, TimeWindow};
use csl_contracts::ids::{EventId, HighlightId, MatchId, SteamId};
use csl_contracts::telemetry::{Region, TeamFormat, TeamRoster, TelemetryEventKind};

pub fn batch(server: ServerId, events: Vec<TelemetryEvent>) -> TelemetryBatch {
    TelemetryBatch {
        protocol: 1,
        server_id: server,
        plugin_version: "csl-telemetry/test".into(),
        events,
    }
}

pub fn ev(seq: u64, match_key: Option<&str>, kind: TelemetryEventKind) -> TelemetryEvent {
    TelemetryEvent {
        event_id: EventId::new(),
        seq,
        occurred_at: now_ms(),
        match_key: match_key.map(str::to_owned),
        round: None,
        kind,
    }
}

pub fn kill(seq: u64, match_key: Option<&str>, attacker: u64, victim: u64) -> TelemetryEvent {
    ev(
        seq,
        match_key,
        TelemetryEventKind::PlayerKilled {
            attacker: Some(SteamId(attacker)),
            victim: SteamId(victim),
            weapon: Some("rifle.ak".into()),
            distance_m: Some(30.0),
            headshot: false,
        },
    )
}

/// Map name every [`match_started`] test match reports (F-19).
pub const TEST_MAP: &str = "Procedural Map";

pub fn match_started(seq: u64, key: &str, teams: &[(&str, &str, &[u64])]) -> TelemetryEvent {
    ev(
        seq,
        Some(key),
        TelemetryEventKind::MatchStarted {
            format: TeamFormat::TwoVTwo,
            region: Region::Eu,
            teams: teams
                .iter()
                .map(|(k, n, p)| TeamRoster {
                    team_key: (*k).into(),
                    name: (*n).into(),
                    players: p.iter().map(|s| SteamId(*s)).collect(),
                })
                .collect(),
            external_ref: Some("8v8gg-1234".into()),
            tournament_name: Some("CSL Spring Cup".into()),
            map: Some(TEST_MAP.into()),
        },
    )
}

pub fn highlight_for(
    player: u64,
    events: &[&TelemetryEvent],
    match_id: Option<MatchId>,
) -> Highlight {
    let peak = events
        .iter()
        .map(|e| e.occurred_at)
        .max()
        .unwrap_or_else(now_ms);
    Highlight {
        id: HighlightId::new(),
        player: SteamId(player),
        kinds: vec![HighlightKind::MultiKill {
            count: events.len() as u32,
        }],
        score: 72.5,
        window: TimeWindow {
            start_ms: peak - 8_000,
            end_ms: peak + 4_000,
        },
        peak_ms: peak,
        event_ids: events.iter().map(|e| e.event_id).collect(),
        match_id,
        round: Some(1),
        source: HighlightSource::Telemetry { verified: true },
        title: "Double kill".into(),
    }
}
