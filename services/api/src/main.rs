//! `csl-api` binary: configuration from the environment, migrations, graceful shutdown.

use anyhow::Context;
use csl_api::config::Config;
use csl_api::highlights::NoHighlights;
use csl_api::store::DynStore;
use std::sync::Arc;
use tracing_subscriber::EnvFilter;

fn init_tracing() {
    tracing_subscriber::fmt()
        .json()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info,sqlx=warn")),
        )
        .with_current_span(false)
        .init();
}

/// Object storage for clips.
///
/// P2 SEAM (Agent 06): construct `csl_storage::R2Store` from `cfg.r2`, add
/// `csl_api::impl_dyn_store!(csl_storage::R2Store);` and return `Arc::new(store)`.
/// `R2Store` is not part of the frozen P1 `csl-storage` surface, so until it lands the only
/// supported store is the dev-only in-memory double (`--features dev-memory-store`).
fn build_store(cfg: &Config) -> anyhow::Result<DynStore> {
    #[cfg(feature = "dev-memory-store")]
    if std::env::var("CSL_DEV_MEMORY_STORE").as_deref() == Ok("1") {
        tracing::warn!("DEV ONLY: using the in-memory object store; uploads are not persisted");
        return Ok(Arc::new(csl_api::dev_store::MemStore::new()));
    }
    if cfg.r2.is_none() {
        anyhow::bail!("CSL_R2_* is not configured (see services/api/README.md)");
    }
    anyhow::bail!(
        "R2 object storage is not wired yet: csl_storage::R2Store (Agent 06) lands in P2; \
         see build_store() in services/api/src/main.rs"
    )
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let term = async {
        if let Ok(mut s) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            s.recv().await;
        }
    };
    #[cfg(not(unix))]
    let term = std::future::pending::<()>();
    tokio::select! {
        () = ctrl_c => {},
        () = term => {},
    }
    tracing::info!("shutdown signal received");
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    init_tracing();
    let cfg = Config::from_env().context("invalid configuration")?;
    let store = build_store(&cfg)?;
    let pool = csl_api::db::connect(&cfg)
        .await
        .context("database connection failed")?;
    csl_api::db::migrate(&pool)
        .await
        .context("database migration failed")?;

    let bind = cfg.bind_addr;
    let state = csl_api::build_state(cfg, pool, store, Arc::new(NoHighlights))?;
    let _maintenance = csl_api::maintenance::spawn(state.clone());
    let listener = tokio::net::TcpListener::bind(bind)
        .await
        .with_context(|| format!("cannot bind {bind}"))?;
    tracing::info!(addr = %bind, "csl-api listening");
    csl_api::serve(state, listener, shutdown_signal()).await?;
    tracing::info!("csl-api stopped");
    Ok(())
}
