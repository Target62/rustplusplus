//! The real `csl-api` binary as a child process, an HTTP client that behaves like the desktop
//! app / admin dashboard / a browser, and a realtime WebSocket probe.

use super::steam::{self, FakeSteam};
use anyhow::{Context, Result, anyhow, bail, ensure};
use csl_contracts::api::{DeviceAuthStart, DeviceTokenRequest, DeviceTokenResponse, Me, TokenPair};
use csl_contracts::realtime::{ClientMessage, ServerMessage};
use futures_util::{SinkExt, StreamExt};
use reqwest::{Method, Response, StatusCode};
use std::path::PathBuf;
use std::process::Stdio;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

/// Everything the API process needs from the environment of the test.
pub struct ApiEnv {
    pub bin: PathBuf,
    pub database_url: String,
    pub s3_endpoint: String,
    pub s3_access_key: String,
    pub s3_secret_key: String,
    pub s3_bucket: String,
    pub admin_steam_id: u64,
    /// Extra `CSL_*` settings (quotas, part size, rotation grace, ...).
    pub extra: Vec<(&'static str, String)>,
}

pub struct Api {
    child: tokio::process::Child,
    pub base: String,
    pub http: reqwest::Client,
    pub log: PathBuf,
}

impl Drop for Api {
    fn drop(&mut self) {
        let _ = self.child.start_kill();
    }
}

fn free_port() -> Result<u16> {
    let l = std::net::TcpListener::bind("127.0.0.1:0")?;
    Ok(l.local_addr()?.port())
}

impl Api {
    /// Start the binary with a hermetic environment (only the variables listed here) and wait
    /// for `GET /health/ready`.
    pub async fn spawn(env: &ApiEnv, steam: &FakeSteam, log: PathBuf) -> Result<Self> {
        ensure!(
            env.bin.is_file(),
            "csl-api binary not found at {} (build it: cargo build -p csl-api)",
            env.bin.display()
        );
        let port = free_port()?;
        let base = format!("http://127.0.0.1:{port}");
        let secret_key = format!(
            "{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        );
        let mut cmd = tokio::process::Command::new(&env.bin);
        cmd.arg("serve")
            .env_clear()
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("RUST_LOG", "info,sqlx=warn")
            .env("RUST_BACKTRACE", "1")
            .env("CSL_BIND_ADDR", format!("127.0.0.1:{port}"))
            .env("CSL_PUBLIC_BASE_URL", &base)
            .env("CSL_DATABASE_URL", &env.database_url)
            .env("CSL_SECRET_KEY", secret_key)
            .env("CSL_STEAM_OPENID_ENDPOINT", steam.openid_endpoint())
            .env("CSL_STEAM_API_BASE_URL", steam.api_base())
            .env("CSL_STEAM_API_KEY", steam::API_KEY)
            .env(
                "CSL_BOOTSTRAP_ADMIN_STEAM_IDS",
                env.admin_steam_id.to_string(),
            )
            .env("CSL_R2_ENDPOINT", &env.s3_endpoint)
            .env("CSL_R2_ACCESS_KEY_ID", &env.s3_access_key)
            .env("CSL_R2_SECRET_ACCESS_KEY", &env.s3_secret_key)
            .env("CSL_R2_BUCKET", &env.s3_bucket)
            .env("CSL_R2_REGION", "us-east-1")
            .env("CSL_R2_PATH_STYLE", "true");
        for (k, v) in &env.extra {
            cmd.env(k, v);
        }
        let out = std::fs::File::create(&log)
            .with_context(|| format!("cannot create {}", log.display()))?;
        cmd.stdout(Stdio::from(out.try_clone()?))
            .stderr(Stdio::from(out))
            .kill_on_drop(true);
        let child = cmd.spawn().context("cannot start csl-api")?;
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(30))
            .build()?;
        let mut api = Self {
            child,
            base,
            http,
            log,
        };
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            if let Some(status) = api.child.try_wait()? {
                bail!("csl-api exited with {status}:\n{}", api.log_tail(40));
            }
            if let Ok(r) = api.http.get(api.url("/health/ready")).send().await
                && r.status() == StatusCode::OK
            {
                return Ok(api);
            }
            if Instant::now() > deadline {
                bail!("csl-api not ready after 60 s:\n{}", api.log_tail(40));
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }

    pub fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base)
    }

    pub fn ws_url(&self) -> String {
        format!("{}/v1/realtime", self.base.replacen("http://", "ws://", 1))
    }

    pub fn log_tail(&self, n: usize) -> String {
        let text = std::fs::read_to_string(&self.log).unwrap_or_default();
        let lines: Vec<&str> = text.lines().collect();
        lines[lines.len().saturating_sub(n)..].join("\n")
    }

    /// Authenticated JSON request; returns status and parsed body (`Value::Null` if empty).
    pub async fn call(
        &self,
        method: Method,
        path: &str,
        bearer: Option<&str>,
        body: Option<&serde_json::Value>,
    ) -> Result<(StatusCode, serde_json::Value, reqwest::header::HeaderMap)> {
        let mut req = self.http.request(method.clone(), self.url(path));
        if let Some(t) = bearer {
            req = req.bearer_auth(t);
        }
        if let Some(b) = body {
            req = req.json(b);
        }
        let r = req
            .send()
            .await
            .with_context(|| format!("{method} {path}"))?;
        let status = r.status();
        let headers = r.headers().clone();
        let text = r.text().await?;
        let v = if text.is_empty() {
            serde_json::Value::Null
        } else {
            serde_json::from_str(&text).unwrap_or(serde_json::Value::String(text))
        };
        Ok((status, v, headers))
    }

    /// POST a signed telemetry request exactly as the plugin would.
    pub async fn post_telemetry(
        &self,
        server_header: &str,
        timestamp: &str,
        signature: &str,
        body: Vec<u8>,
    ) -> Result<(u16, String)> {
        let r = self
            .http
            .post(self.url(csl_integration_tests::sim::INGEST_PATH))
            .header("X-CSL-Server", server_header)
            .header("X-CSL-Timestamp", timestamp)
            .header("X-CSL-Signature", signature)
            .header("content-type", "application/json")
            .body(body)
            .send()
            .await?;
        let status = r.status().as_u16();
        Ok((status, r.text().await?))
    }
}

// ------------------------------------------------------------------ sign-in (device flow)

/// A signed-in user (desktop app or admin dashboard session).
#[derive(Debug, Clone)]
pub struct Session {
    pub me: Me,
    pub tokens: TokenPair,
}

impl Session {
    pub fn token(&self) -> &str {
        &self.tokens.access_token
    }
}

fn set_cookie(r: &Response, name: &str) -> Option<String> {
    r.headers()
        .get_all("set-cookie")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .find_map(|v| {
            let (k, val) = v.split(';').next()?.trim().split_once('=')?;
            (k == name).then(|| val.to_owned())
        })
}

/// Full device-code sign-in: the "desktop" starts it, the "browser" opens the confirmation page,
/// confirms (CSRF + same-origin), is redirected to (fake) Steam, signs in there, returns to the
/// callback with the login cookie, and the "desktop" polls the token.
pub async fn device_login(api: &Api, steam: &FakeSteam, steam_id: u64) -> Result<Session> {
    let start: DeviceAuthStart = api
        .http
        .post(api.url("/v1/auth/device"))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    ensure!(
        start.verification_url.starts_with(&api.base),
        "verification url {} not on the public base url",
        start.verification_url
    );
    // Browser: confirmation page.
    let page = api.http.get(&start.verification_url).send().await?;
    ensure!(page.status() == 200, "confirmation page: {}", page.status());
    let csrf_cookie = set_cookie(&page, "__Host-csl_csrf").context("csrf cookie")?;
    let html = page.text().await?;
    ensure!(
        html.contains(&start.user_code),
        "confirmation page must show the user code"
    );
    let csrf = html
        .split("name=\"csrf\" value=\"")
        .nth(1)
        .and_then(|r| r.split('"').next())
        .context("csrf field")?
        .to_owned();
    // A confirm without the CSRF token is refused (SEC-012).
    let forged = api
        .http
        .post(api.url("/auth/steam/start"))
        .form(&[("user_code", start.user_code.as_str()), ("confirm", "1")])
        .header("cookie", format!("__Host-csl_csrf={csrf_cookie}"))
        .send()
        .await?;
    ensure!(
        forged.status() == 403 || forged.status() == 400,
        "confirm without csrf must fail, got {}",
        forged.status()
    );
    let confirm = api
        .http
        .post(api.url("/auth/steam/start"))
        .form(&[
            ("user_code", start.user_code.as_str()),
            ("confirm", "1"),
            ("csrf", csrf.as_str()),
        ])
        .header("cookie", format!("__Host-csl_csrf={csrf_cookie}"))
        .header("origin", api.base.as_str())
        .send()
        .await?;
    ensure!(
        confirm.status() == 303,
        "confirm should redirect to steam, got {}",
        confirm.status()
    );
    let login_cookie = set_cookie(&confirm, "__Host-csl_login").context("login cookie")?;
    let to_steam = confirm
        .headers()
        .get("location")
        .and_then(|v| v.to_str().ok())
        .context("location")?
        .to_owned();
    ensure!(
        to_steam.starts_with(&steam.openid_endpoint()),
        "redirect target {to_steam}"
    );
    // Browser at Steam (signed in as `steam_id`), redirected back with the assertion.
    let at_steam = api
        .http
        .get(&to_steam)
        .header("cookie", format!("steamLoginSecure={steam_id}"))
        .send()
        .await?;
    ensure!(
        at_steam.status() == 302,
        "fake steam: {}",
        at_steam.status()
    );
    let callback = at_steam
        .headers()
        .get("location")
        .and_then(|v| v.to_str().ok())
        .context("callback location")?
        .to_owned();
    // SEC-001: the callback without the confirming browser's cookie is refused.
    let stolen = api.http.get(&callback).send().await?;
    ensure!(
        stolen.status() == 400,
        "callback without login cookie must be 400, got {}",
        stolen.status()
    );
    let cb = api
        .http
        .get(&callback)
        .header("cookie", format!("__Host-csl_login={login_cookie}"))
        .send()
        .await?;
    let cb_status = cb.status();
    let cb_html = cb.text().await?;
    ensure!(cb_status == 200, "callback: {cb_status}: {cb_html}");
    // Replaying the same assertion (same nonce) must not sign in again.
    let replay = api
        .http
        .get(&callback)
        .header("cookie", format!("__Host-csl_login={login_cookie}"))
        .send()
        .await?;
    ensure!(
        replay.status() != 200,
        "assertion replay must fail, got {}",
        replay.status()
    );
    // Desktop: poll.
    let mut tokens = None;
    for _ in 0..20 {
        let r: DeviceTokenResponse = api
            .http
            .post(api.url("/v1/auth/device/token"))
            .json(&DeviceTokenRequest {
                device_code: start.device_code.clone(),
            })
            .send()
            .await?
            .json()
            .await?;
        match r {
            DeviceTokenResponse::Complete { tokens: t } => {
                tokens = Some(t);
                break;
            }
            DeviceTokenResponse::Pending | DeviceTokenResponse::SlowDown { .. } => {
                tokio::time::sleep(Duration::from_secs(u64::from(start.poll_interval_s))).await;
            }
            other => bail!("device token: {other:?}"),
        }
    }
    let tokens = tokens.context("device flow did not complete")?;
    // A consumed device code cannot be redeemed twice.
    let again: DeviceTokenResponse = api
        .http
        .post(api.url("/v1/auth/device/token"))
        .json(&DeviceTokenRequest {
            device_code: start.device_code.clone(),
        })
        .send()
        .await?
        .json()
        .await?;
    ensure!(
        !matches!(again, DeviceTokenResponse::Complete { .. }),
        "device code redeemed twice"
    );
    let me: Me = api
        .http
        .get(api.url("/v1/me"))
        .bearer_auth(&tokens.access_token)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    ensure!(me.steam_id.0 == steam_id, "signed in as {:?}", me.steam_id);
    Ok(Session { me, tokens })
}

// ------------------------------------------------------------------ realtime probe

/// Collects `ServerMessage`s of one `/v1/realtime` connection in the background. Answers
/// protocol pings (tungstenite) and sends a `ClientMessage::Ping` every 5 s like the desktop.
pub struct WsProbe {
    rx: mpsc::UnboundedReceiver<ServerMessage>,
    /// Every message received so far, in order.
    pub all: Vec<ServerMessage>,
    _task: tokio::task::JoinHandle<()>,
}

impl WsProbe {
    pub async fn connect(api: &Api, token: &str) -> Result<Self> {
        let mut req = api.ws_url().into_client_request()?;
        req.headers_mut().insert(
            "sec-websocket-protocol",
            format!("csl.v1, bearer.{token}").parse()?,
        );
        let (ws, resp) = tokio_tungstenite::connect_async(req).await?;
        let proto = resp
            .headers()
            .get("sec-websocket-protocol")
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_owned();
        ensure!(proto == "csl.v1", "server selected subprotocol {proto:?}");
        let (mut sink, mut stream) = ws.split();
        let (tx, rx) = mpsc::unbounded_channel();
        let task = tokio::spawn(async move {
            let mut ping = tokio::time::interval(Duration::from_secs(5));
            loop {
                tokio::select! {
                    m = stream.next() => match m {
                        Some(Ok(Message::Text(t))) => {
                            if let Ok(msg) = serde_json::from_str::<ServerMessage>(t.as_str())
                                && tx.send(msg).is_err()
                            {
                                return;
                            }
                        }
                        Some(Ok(Message::Close(_))) | None | Some(Err(_)) => return,
                        Some(Ok(_)) => {}
                    },
                    _ = ping.tick() => {
                        let t0 = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map(|d| i64::try_from(d.as_millis()).unwrap_or(0))
                            .unwrap_or(0);
                        let m = ClientMessage::Ping { client_time_ms: t0 };
                        let Ok(text) = serde_json::to_string(&m) else { return };
                        if sink.send(Message::Text(text.into())).await.is_err() {
                            return;
                        }
                    }
                }
            }
        });
        let mut probe = Self {
            rx,
            all: Vec::new(),
            _task: task,
        };
        let first = probe
            .next(Duration::from_secs(5))
            .await
            .ok_or_else(|| anyhow!("no Hello"))?;
        ensure!(
            matches!(first, ServerMessage::Hello { protocol: 1, .. }),
            "first message must be Hello{{protocol:1}}, got {first:?}"
        );
        Ok(probe)
    }

    async fn next(&mut self, wait: Duration) -> Option<ServerMessage> {
        let m = tokio::time::timeout(wait, self.rx.recv()).await.ok()??;
        self.all.push(m.clone());
        Some(m)
    }

    /// Everything that arrives within `wait` (pongs dropped).
    pub async fn drain(&mut self, wait: Duration) -> Vec<ServerMessage> {
        let deadline = tokio::time::Instant::now() + wait;
        let mut out = Vec::new();
        loop {
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            if left.is_zero() {
                break;
            }
            match self.next(left).await {
                Some(ServerMessage::Pong { .. }) => {}
                Some(m) => out.push(m),
                None => break,
            }
        }
        out
    }

    /// Wait until a message satisfies `pred` (earlier messages stay in `all`).
    pub async fn wait_for(
        &mut self,
        timeout: Duration,
        pred: impl Fn(&ServerMessage) -> bool,
    ) -> Option<ServerMessage> {
        if let Some(m) = self.all.iter().find(|m| pred(m)) {
            return Some(m.clone());
        }
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            let m = self.next(left).await?;
            if pred(&m) {
                return Some(m);
            }
        }
    }
}
