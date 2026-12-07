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
    /// ADR-0017: ephemeral refresh-successor derivation keys (memory only, never persisted).
    pub refresh_keys: crate::crypto::EpochKeyRing,
    /// ADR-0017 Decision 7: refresh outcome counters.
    pub refresh_stats: crate::auth::refresh::RefreshStats,
    /// ADR-0018: the cluster bus. [`crate::cluster::Bus::Local`] in `single` mode (the default:
    /// nothing is ever sent, call sites keep their direct hub calls).
    pub bus: crate::cluster::Bus,
    /// ADR-0018 phase 1a: the running cluster runtime of a `postgres`-mode instance, installed
    /// by [`AppState::install_cluster`]. Empty in `single` mode, where `/health/ready` is
    /// unchanged.
    cluster: std::sync::RwLock<Option<Arc<crate::cluster::ClusterStatus>>>,
    /// ADR-0018 task 14: the engine driver of a `postgres`-mode instance (the `in` handler and
    /// catch-up reach the engine leader through it).
    engine: std::sync::RwLock<Option<Arc<crate::cluster::engine::EngineDriver>>>,
}

/// Building [`AppState`] failed (m-12: typed; only the binary uses `anyhow`).
#[derive(Debug, thiserror::Error)]
pub enum StateError {
    #[error("cannot build the outbound HTTP client: {0}")]
    Http(#[from] reqwest::Error),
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
    ) -> Result<Self, StateError> {
        let http = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(10))
            .redirect(reqwest::redirect::Policy::none())
            .user_agent(concat!("csl-api/", env!("CARGO_PKG_VERSION")))
            .build()?;
        let secrets = SecretBox::new(&cfg.secret_key);
        let hub = Hub::new(cfg.ws_queue);
        let bus = match cfg.cluster_mode {
            crate::config::ClusterMode::Single => crate::cluster::Bus::local(),
            crate::config::ClusterMode::Postgres => {
                crate::cluster::Bus::postgres(uuid::Uuid::new_v4())
            }
        };
        let refresh_keys = crate::crypto::EpochKeyRing::new(std::time::Duration::from_secs(
            cfg.refresh_grace_s.max(1),
        ));
        Ok(Self(Arc::new(Inner {
            cfg,
            db,
            store,
            hub,
            limiter: RateLimiter::new(),
            http,
            sink,
            secrets,
            refresh_keys,
            refresh_stats: Default::default(),
            bus,
            cluster: std::sync::RwLock::new(None),
            engine: std::sync::RwLock::new(None),
        })))
    }

    /// Hand the running cluster runtime to the state so `/health/ready` follows its readiness
    /// (RE-10). Returns `false` if one is installed already.
    pub fn install_cluster(&self, status: Arc<crate::cluster::ClusterStatus>) -> bool {
        let mut slot = self.cluster.write().unwrap_or_else(|p| p.into_inner());
        if slot.is_some() {
            return false;
        }
        *slot = Some(status);
        true
    }

    /// R105-04: drop the state's references to the cluster runtime and the engine driver (both
    /// hold this state: a reference cycle otherwise). Called by the runtime's shutdown.
    pub fn uninstall_cluster(&self) {
        *self.cluster.write().unwrap_or_else(|p| p.into_inner()) = None;
        *self.engine.write().unwrap_or_else(|p| p.into_inner()) = None;
    }

    /// Hand the engine driver to the state (called by [`crate::cluster::engine::EngineDriver`]).
    pub fn install_engine(&self, d: Arc<crate::cluster::engine::EngineDriver>) -> bool {
        let mut slot = self.engine.write().unwrap_or_else(|p| p.into_inner());
        if slot.is_some() {
            return false;
        }
        *slot = Some(d);
        true
    }

    /// The engine driver, `None` in `single` mode.
    pub fn engine(&self) -> Option<Arc<crate::cluster::engine::EngineDriver>> {
        self.engine
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    /// The installed cluster runtime, `None` in `single` mode.
    pub fn cluster(&self) -> Option<Arc<crate::cluster::ClusterStatus>> {
        self.cluster
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    /// m-23: count one request of `subject` (client IP or user id) against `class`.
    pub fn limit(
        &self,
        class: crate::ratelimit::Limit,
        subject: impl std::fmt::Display,
    ) -> ApiResult<()> {
        self.check_rate(&class.key(subject), class.per_min(&self.cfg))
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
        // SEC-008: trusted-proxy aware resolution lives in `ratelimit` (Agent 08b).
        let peer = parts
            .extensions
            .get::<ConnectInfo<SocketAddr>>()
            .map(|c| c.0.ip());
        Ok(Self(crate::ratelimit::client_ip(
            &parts.headers,
            peer,
            state.cfg.trust_proxy,
        )))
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
