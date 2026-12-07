//! CSL Capture backend API. Owner: Agent 08 (Backend & Database).
//!
//! Library + binary split so integration tests can run the real router against a real
//! PostgreSQL. See `README.md` for configuration and `docs/agents/AGENT-08-backend.md`
//! for the endpoint table.

// n-1: no FFI in this crate; the CLAUDE.md `unsafe` rule is compiler-enforced.
#![forbid(unsafe_code)]

// n-2: the in-memory object store must never ship. Debug builds (tests, local runs) only.
#[cfg(all(feature = "dev-memory-store", not(debug_assertions)))]
compile_error!("the `dev-memory-store` feature is dev/test only; never build a release with it");

// Lets `#[path]`-included dev/test modules refer to `csl_api::...` like an external crate.
extern crate self as csl_api;

pub mod account;
pub mod admin;
pub mod app;
pub mod audit;
pub mod auth;
pub mod clips;
pub mod cluster;
pub mod config;
pub mod crypto;
pub mod db;
#[cfg(feature = "dev-memory-store")]
pub mod dev_store;
pub mod error;
pub mod highlights;
pub mod hub;
pub mod integrity;
pub mod maintenance;
pub mod monitoring;
pub mod mp4_tracks;
pub mod page;
pub mod quota;
pub mod ratelimit;
pub mod realtime;
pub mod seqguard;
pub mod spa;
pub mod state;
pub mod store;
pub mod telemetry;
pub mod uploads;
pub mod verifier;
pub mod wire;

/// Re-exports used by [`impl_dyn_store!`] so downstream crates need no extra dependencies.
#[doc(hidden)]
pub mod __private {
    pub use csl_storage;
    pub use futures_util;
}

pub use app::router;
pub use config::Config;
pub use state::AppState;

use std::net::SocketAddr;
use std::sync::Arc;

/// F-25: policies that modules read lazily from the environment (trusted proxies, quota
/// tiers, retention periods) would otherwise fall back to defaults on a typo with only a log
/// line. The binary calls this at startup so an invalid value stops the process with an error
/// naming the variable.
pub fn validate_policy_env() -> config::ConfigResult<()> {
    use config::Context;
    ratelimit::validate_proxy_env().context("invalid trusted-proxy configuration")?;
    quota::validate_env().context("invalid quota configuration")?;
    account::RetentionPolicy::from_lookup(|k| std::env::var(k).ok())
        .context("invalid retention configuration")?;
    Ok(())
}

/// Build the shared state (pool must already be migrated).
pub fn build_state(
    cfg: Config,
    db: sqlx::PgPool,
    store: store::DynStore,
    sink: Arc<dyn highlights::HighlightSink>,
) -> Result<AppState, state::StateError> {
    AppState::new(cfg, db, store, sink)
}

/// Serve `state` on `listener` until `shutdown` resolves (graceful: in-flight requests finish).
pub async fn serve(
    state: AppState,
    listener: tokio::net::TcpListener,
    shutdown: impl std::future::Future<Output = ()> + Send + 'static,
) -> std::io::Result<()> {
    let st = state.clone();
    let app = router(state).into_make_service_with_connect_info::<SocketAddr>();
    // m-5: once the shutdown signal fires, tell every realtime socket `Goodbye
    // { server_shutdown }` (close 1001) so the graceful drain does not wait on them and clients
    // reconnect elsewhere at once.
    let shutdown = async move {
        shutdown.await;
        let n = st.hub.shutdown_all();
        tracing::info!(sockets = n, "shutdown: closing realtime sockets");
    };
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown)
        .await
}
