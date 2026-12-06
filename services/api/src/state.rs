//! Shared application state and small request helpers.

use crate::config::Config;
use crate::crypto::SecretBox;
use crate::error::{ApiErr, ApiResult};
use crate::highlights::HighlightSink;
use crate::hub::Hub;
use crate::ratelimit::RateLimiter;
use crate::store::DynStore;
use axum::extract::{ConnectInfo, FromRequest, FromRequestParts, Request};
use axum::http::request::Parts;
use axum::response::{IntoResponse, Response};
use serde::de::DeserializeOwned;
use sqlx::PgPool;
use std::net::SocketAddr;
use std::sync::Arc;

pub struct Inner {
    pub cfg: Config,
    pub db: PgPool,
    pub store: DynStore,
    pub hub: Hub,
    pub limiter: RateLimiter,
    pub http: reqwest::Client,
    pub sink: Arc<dyn HighlightSink>,
    pub secrets: SecretBox,
}

#[derive(Clone)]
pub struct AppState(pub Arc<Inner>);

impl std::ops::Deref for AppState {
    type Target = Inner;
    fn deref(&self) -> &Inner {
        &self.0
    }
}

impl AppState {
    pub fn new(
        cfg: Config,
        db: PgPool,
        store: DynStore,
        sink: Arc<dyn HighlightSink>,
    ) -> anyhow::Result<Self> {
        let http = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(10))
            .redirect(reqwest::redirect::Policy::none())
            .user_agent(concat!("csl-api/", env!("CARGO_PKG_VERSION")))
            .build()?;
        let secrets = SecretBox::new(&cfg.secret_key);
        let hub = Hub::new(cfg.ws_queue);
        Ok(Self(Arc::new(Inner {
            cfg,
            db,
            store,
            hub,
            limiter: RateLimiter::new(),
            http,
            sink,
            secrets,
        })))
    }

    pub fn check_rate(&self, key: &str, limit: u32) -> ApiResult<()> {
        self.limiter
            .check(key, limit, now_ms())
            .map_err(ApiErr::rate_limited)
    }
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

/// Client IP (as a string) for rate limiting and audit.
#[derive(Debug, Clone)]
pub struct ClientIp(pub String);

impl FromRequestParts<AppState> for ClientIp {
    type Rejection = std::convert::Infallible;
    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        if state.cfg.trust_proxy
            && let Some(v) = parts
                .headers
                .get("x-forwarded-for")
                .and_then(|v| v.to_str().ok())
            && let Some(last) = v.rsplit(',').next()
            && !last.trim().is_empty()
        {
            return Ok(Self(last.trim().to_owned()));
        }
        let ip = parts
            .extensions
            .get::<ConnectInfo<SocketAddr>>()
            .map(|c| c.0.ip().to_string())
            .unwrap_or_else(|| "unknown".to_owned());
        Ok(Self(ip))
    }
}

/// JSON body extractor that reports problems as [`ApiErr`] (`validation_failed` / `too_large`).
pub struct AppJson<T>(pub T);

impl<T: DeserializeOwned> FromRequest<AppState> for AppJson<T> {
    type Rejection = Response;
    async fn from_request(req: Request, state: &AppState) -> Result<Self, Self::Rejection> {
        let bytes = axum::body::Bytes::from_request(req, state)
            .await
            .map_err(|e| {
                if e.status() == axum::http::StatusCode::PAYLOAD_TOO_LARGE {
                    ApiErr::too_large("request body too large").into_response()
                } else {
                    ApiErr::validation("could not read request body").into_response()
                }
            })?;
        serde_json::from_slice(&bytes)
            .map(AppJson)
            .map_err(|e| ApiErr::validation(format!("invalid JSON body: {e}")).into_response())
    }
}

/// Minimal HTML escaping for the few server-rendered pages.
pub fn html_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}
