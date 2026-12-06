//! CSL Capture backend API. Owner: Agent 08 (Backend & Database).
//!
//! Library + binary split so integration tests can run the real router against a real
//! PostgreSQL. See `README.md` for configuration and `docs/agents/AGENT-08-backend.md`
//! for the endpoint table.

// Lets `#[path]`-included dev/test modules refer to `csl_api::...` like an external crate.
extern crate self as csl_api;

pub mod account;
pub mod admin;
pub mod app;
pub mod audit;
pub mod auth;
pub mod clips;
pub mod config;
pub mod crypto;
pub mod db;
#[cfg(feature = "dev-memory-store")]
pub mod dev_store;
pub mod error;
pub mod highlights;
pub mod hub;
pub mod maintenance;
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

/// Re-exports used by [`impl_dyn_store!`] so downstream crates need no extra dependencies.
#[doc(hidden)]
pub mod __private {
    pub use csl_storage;
    pub use futures_util;
}

pub use app::router;
pub use config::Config;
pub use state::AppState;

use anyhow::Context;
use std::net::SocketAddr;
use std::sync::Arc;

/// Build the shared state (pool must already be migrated).
pub fn build_state(
    cfg: Config,
    db: sqlx::PgPool,
    store: store::DynStore,
    sink: Arc<dyn highlights::HighlightSink>,
) -> anyhow::Result<AppState> {
    AppState::new(cfg, db, store, sink)
}

/// Serve `state` on `listener` until `shutdown` resolves (graceful: in-flight requests finish).
pub async fn serve(
    state: AppState,
    listener: tokio::net::TcpListener,
    shutdown: impl std::future::Future<Output = ()> + Send + 'static,
) -> anyhow::Result<()> {
    let app = router(state).into_make_service_with_connect_info::<SocketAddr>();
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown)
        .await
        .context("server error")
}
