//! `csl-api` binary: configuration from the environment, migrations, graceful shutdown.
//!
//! ```text
//! csl-api [serve]     run the API (default)
//! csl-api migrate     apply embedded migrations and exit (needs only CSL_DATABASE_URL)
//! csl-api --version   print the version and exit
//! ```

#![forbid(unsafe_code)]

use anyhow::Context;
use csl_api::config::Config;
use csl_api::highlights::{EngineSink, HighlightSink};
use csl_api::store::DynStore;
use std::sync::Arc;
use tracing_subscriber::EnvFilter;

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn init_tracing() {
    tracing_subscriber::fmt()
        .json()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info,sqlx=warn")),
        )
        .with_current_span(false)
        .init();
}

/// Object storage for clips: Cloudflare R2 (S3 API) from `CSL_R2_*`.
///
/// Production mode (default) **requires** complete R2 configuration and fails fast with the list
/// of missing variables. The in-memory store exists only in `--features dev-memory-store` builds
/// and only with `CSL_DEV_MEMORY_STORE=1`; it is compiled out of release images.
fn build_store(cfg: &Config) -> anyhow::Result<DynStore> {
    #[cfg(feature = "dev-memory-store")]
    if std::env::var("CSL_DEV_MEMORY_STORE").as_deref() == Ok("1") {
        tracing::warn!("DEV ONLY: using the in-memory object store; uploads are not persisted");
        return Ok(Arc::new(csl_api::dev_store::MemStore::new()));
    }
    let Some(r2) = &cfg.r2 else {
        anyhow::bail!(
            "object storage is not configured: set CSL_R2_ENDPOINT (or CSL_R2_ACCOUNT_ID), \
             CSL_R2_BUCKET, CSL_R2_ACCESS_KEY_ID and CSL_R2_SECRET_ACCESS_KEY \
             (see services/api/README.md)"
        );
    };
    csl_api::store::build_r2_store(r2).context("cannot initialise object storage")
}

/// Whether the dev in-memory object store was asked for (`dev-memory-store` builds only).
fn dev_memory_store_requested() -> bool {
    cfg!(feature = "dev-memory-store")
        && std::env::var("CSL_DEV_MEMORY_STORE").as_deref() == Ok("1")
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

/// `csl-api migrate`: forward-only migrations, then exit. Reads only `CSL_DATABASE_URL`.
async fn migrate_job() -> anyhow::Result<()> {
    let url = std::env::var("CSL_DATABASE_URL")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .context("missing required environment variable CSL_DATABASE_URL")?;
    let pool = csl_api::db::connect_url(&url, 2)
        .await
        .context("database connection failed")?;
    let pending = csl_api::db::pending_migrations(&pool).await?;
    csl_api::db::migrate(&pool)
        .await
        .context("database migration failed")?;
    tracing::info!(applied = pending, "migrations up to date");
    println!("migrations up to date ({pending} applied)");
    Ok(())
}

/// `user@host` of whoever runs the CLI, for the audit row (R-10).
fn operator() -> String {
    let var = |names: &[&str]| {
        names
            .iter()
            .find_map(|n| std::env::var(n).ok().filter(|v| !v.trim().is_empty()))
    };
    let host = var(&["HOSTNAME", "COMPUTERNAME"])
        .or_else(|| {
            std::fs::read_to_string("/etc/hostname")
                .ok()
                .map(|h| h.trim().to_owned())
                .filter(|h| !h.is_empty())
        })
        .unwrap_or_else(|| "unknown-host".into());
    format!(
        "{}@{host}",
        var(&["USER", "USERNAME", "LOGNAME"]).unwrap_or_else(|| "unknown-user".into())
    )
}

/// F-67: `csl-api recheck-file-audio [LIMIT] [--include-failed]` marks up to LIMIT (default 500,
/// max 10000) verified clips without a (readable) file audio check for a re-check by the running
/// verifier.
async fn recheck_file_audio_job(limit: &str, include_failed: bool) -> anyhow::Result<()> {
    let limit: i64 = limit
        .parse()
        .ok()
        .filter(|n| (1..=10_000).contains(n))
        .context("LIMIT must be a number from 1 to 10000")?;
    let url = std::env::var("CSL_DATABASE_URL")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .context("missing required environment variable CSL_DATABASE_URL")?;
    let pool = csl_api::db::connect_url(&url, 2)
        .await
        .context("database connection failed")?;
    if csl_api::db::pending_migrations(&pool).await? > 0 {
        anyhow::bail!("database migration(s) pending: run `csl-api migrate` first");
    }
    let r = csl_api::verifier::request_file_audio_recheck(
        &pool,
        csl_api::verifier::RecheckOptions {
            limit,
            include_failed,
            operator: &operator(),
        },
    )
    .await?;
    tracing::info!(
        marked = r.marked,
        awaiting = r.awaiting,
        remaining = r.remaining,
        gave_up = r.gave_up,
        "file audio recheck requested"
    );
    println!(
        "marked {} clip(s); {} marked clip(s) awaiting the verifier; {} eligible clip(s) not yet marked",
        r.marked, r.awaiting, r.remaining
    );
    if r.gave_up > 0 {
        println!(
            "{} clip(s) skipped because an earlier recheck gave up on them (see audit_log \
             `clip.file_audio_recheck_failed`); `--include-failed` retries them once",
            r.gave_up
        );
    }
    if r.remaining == 0 && r.awaiting == 0 {
        println!("done: no clip is left to mark or waiting for the verifier");
    } else if r.remaining == 0 {
        println!("all eligible clips are marked: run again once the awaiting count reaches 0");
    }
    Ok(())
}

async fn serve_api() -> anyhow::Result<()> {
    let cfg = Config::from_env().context("invalid configuration")?;
    // F-25: fail fast on invalid CSL_TRUSTED_PROXIES / CSL_CLIENT_IP_HEADER, quota and
    // retention variables instead of silently using defaults.
    csl_api::validate_policy_env().context("invalid configuration")?;
    // ADR-0018: `postgres` mode is refused with the dev memory store (its objects exist in one
    // process only); it must fail before any connection is opened.
    csl_api::cluster::check_startup(&cfg, dev_memory_store_requested())
        .context("invalid configuration")?;
    // ADR-0017: the refresh retry window (default off).
    if cfg.refresh_grace_s > 0 {
        tracing::info!(
            grace_s = cfg.refresh_grace_s,
            "refresh retry window ON (ADR-0017); only valid once client-IP resolution was verified"
        );
    }
    if cfg.refresh_grace_allow_local_ip {
        tracing::warn!(
            "CSL_REFRESH_GRACE_ALLOW_LOCAL_IP is set: private and loopback client addresses arm \
             the refresh retry window (tests and LAN deployments only)"
        );
    }
    let store = build_store(&cfg)?;
    let pool = csl_api::db::connect(&cfg)
        .await
        .context("database connection failed")?;
    if cfg.auto_migrate {
        csl_api::db::migrate(&pool)
            .await
            .context("database migration failed")?;
    } else {
        let pending = csl_api::db::pending_migrations(&pool).await?;
        if pending > 0 {
            anyhow::bail!(
                "{pending} database migration(s) pending and CSL_AUTO_MIGRATE is off: \
                 run `csl-api migrate` first"
            );
        }
    }

    // ADR-0018 Decision 1: the mixed-mode guard (one dedicated idle connection holding the
    //`single`-mode locks). Started only here, never by `build_state`; a failure to connect
    // logs a warning and never affects serving.
    // In `postgres` mode there is none (R94-07): the check runs on the leader session.
    let guard = csl_api::cluster::start_guard(&cfg);

    let cluster = cfg.cluster_mode == csl_api::config::ClusterMode::Postgres;
    let mut engine_sink = EngineSink::new(pool.clone(), cfg.highlight_engine_config())
        .context("invalid highlight engine configuration")?;
    if cluster {
        // ADR-0018 task 14: the sink is passive on every instance; only the engine leader's
        // driver feeds, ticks and snapshots, with fenced writes.
        engine_sink = engine_sink.with_cluster();
    }
    let sink = Arc::new(engine_sink);
    let bind = cfg.bind_addr;
    let state = csl_api::build_state(cfg, pool, store, sink.clone())?;
    let runtime = if cluster {
        // The listener, the leader session and the roles; the engine restores only when this
        // instance wins `CSLLDENG`. It must run before `maintenance::spawn`, which reads the
        // roles through the state.
        Some(
            csl_api::cluster::ClusterRuntime::start(&state, sink.clone())
                .await
                .context("cluster runtime failed to start")?,
        )
    } else {
        // Finalized-while-down highlights are stored (idempotently) and pushed like any other.
        for (server, h) in sink
            .restore()
            .await
            .context("highlight engine restore failed")?
        {
            csl_api::highlights::publish_all(&state, server, std::slice::from_ref(&h)).await;
        }
        None
    };
    let maintenance = csl_api::maintenance::spawn(state.clone());
    let _highlights = (!cluster).then(|| csl_api::highlights::spawn_background(state.clone()));
    let listener = tokio::net::TcpListener::bind(bind)
        .await
        .with_context(|| format!("cannot bind {bind}"))?;
    tracing::info!(addr = %bind, version = VERSION, "csl-api listening");
    csl_api::serve(state, listener, shutdown_signal()).await?;
    // m-4: no new maintenance run; one in progress gets a few seconds to finish.
    maintenance
        .shutdown(std::time::Duration::from_secs(10))
        .await;
    match runtime {
        // The engine leader's last fenced flush, then the cluster runtime releases the roles.
        Some(rt) => rt.shutdown(std::time::Duration::from_secs(5)).await,
        None => sink.flush().await,
    }
    // Closing the guard's session releases its locks at once, so a successor starts cleanly.
    if let Some(guard) = guard {
        guard.shutdown(std::time::Duration::from_secs(5)).await;
    }
    tracing::info!("csl-api stopped");
    Ok(())
}

fn usage() {
    println!(
        "csl-api {VERSION}\n\nUSAGE:\n    csl-api [serve]      run the API server (default)\n    \
         csl-api migrate      apply database migrations and exit (needs CSL_DATABASE_URL)\n    \
         csl-api recheck-file-audio [LIMIT] [--include-failed]\n                          mark up to LIMIT (500) verified clips without a (readable) file \
         audio check for a re-check by the running verifier (F-67; needs CSL_DATABASE_URL); \
         clips a recheck gave up on are skipped unless --include-failed\n    \
         csl-api --version    print version\n\nConfiguration is read from CSL_* environment \
         variables; see services/api/README.md."
    );
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["--version" | "-V" | "version"] => {
            println!(
                "csl-api {VERSION}{}",
                option_env!("CSL_GIT_SHA")
                    .map(|s| format!(" ({s})"))
                    .unwrap_or_default()
            );
            Ok(())
        }
        ["--help" | "-h" | "help"] => {
            usage();
            Ok(())
        }
        ["migrate"] => {
            init_tracing();
            migrate_job().await
        }
        ["recheck-file-audio", rest @ ..] if rest.len() <= 2 => {
            let include_failed = rest.contains(&"--include-failed");
            let mut nums = rest.iter().filter(|a| **a != "--include-failed");
            let limit = nums.next().copied().unwrap_or("500");
            if nums.next().is_some() {
                usage();
                anyhow::bail!("unknown arguments: {}", args.join(" "));
            }
            init_tracing();
            recheck_file_audio_job(limit, include_failed).await
        }
        [] | ["serve"] => {
            init_tracing();
            serve_api().await
        }
        other => {
            usage();
            anyhow::bail!("unknown arguments: {}", other.join(" "))
        }
    }
}
