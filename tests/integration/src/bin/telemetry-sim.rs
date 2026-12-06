//! `telemetry-sim`: generate signed tournament telemetry for QA and end-to-end tests.
//!
//! ```text
//! telemetry-sim list
//! telemetry-sim print clutch --secret s3cret --server-id <uuid>      # JSON lines on stdout
//! telemetry-sim post  match-5v5 --url http://127.0.0.1:8080          # POST + verify expectations
//! ```
//!
//! Dev/QA tool only; the default secret is public and must never be registered on a real server.

use anyhow::{Context, Result, bail};
use clap::{Args, Parser, Subcommand};
use csl_contracts::telemetry::MAX_BATCH_EVENTS;
use csl_integration_tests::sim::{
    DEFAULT_SECRET, DEFAULT_SERVER_ID, INGEST_PATH, Scenario, SignedRequest, SimConfig, plan,
};
use serde::Serialize;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Parser)]
#[command(
    name = "telemetry-sim",
    version,
    about = "Signed telemetry simulator for CSL Capture QA"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Args, Clone)]
struct Common {
    /// Scenario name (see `list`).
    scenario: String,
    /// Registered server id (UUID) used in the body and `X-CSL-Server`.
    #[arg(long, env = "CSL_SIM_SERVER_ID", default_value = DEFAULT_SERVER_ID)]
    server_id: String,
    /// Server secret used for HMAC signing.
    #[arg(long, env = "CSL_SIM_SECRET", default_value = DEFAULT_SECRET)]
    secret: String,
    /// RNG seed (same seed, same events).
    #[arg(long, default_value_t = 1)]
    seed: u64,
    /// "Now" as Unix seconds (default: system clock).
    #[arg(long)]
    now: Option<i64>,
    /// Maximum events per request (1..=500).
    #[arg(long, default_value_t = 100)]
    chunk: usize,
    /// Plugin-local match key.
    #[arg(long, default_value = "sim-match-1")]
    match_key: String,
    /// `seq` of the first event (use disjoint ranges when replaying several plans to one server).
    #[arg(long, default_value_t = 1)]
    first_seq: u64,
}

#[derive(Subcommand)]
enum Cmd {
    /// List scenarios.
    List,
    /// Print the signed requests as JSON lines (headers + raw body + expectation).
    Print {
        #[command(flatten)]
        common: Common,
        /// Also print the ground-truth highlights as the last line.
        #[arg(long)]
        truth: bool,
    },
    /// POST the requests to a backend and check each response against the expectation.
    Post {
        #[command(flatten)]
        common: Common,
        /// Backend base URL, e.g. http://127.0.0.1:8080 (plain HTTP only).
        #[arg(long, env = "CSL_QA_API_URL")]
        url: String,
        /// Report mismatches but exit 0.
        #[arg(long)]
        no_verify: bool,
    },
}

#[derive(Serialize)]
struct PrintedRequest<'a> {
    label: &'a str,
    method: &'static str,
    path: &'static str,
    headers: std::collections::BTreeMap<&'static str, &'a str>,
    /// Exact bytes covered by the signature (UTF-8 JSON).
    body_raw: String,
    event_count: usize,
    expect: &'a csl_integration_tests::sim::Expectation,
}

fn build(common: &Common) -> Result<(Scenario, csl_integration_tests::sim::Plan)> {
    let scenario = Scenario::from_name(&common.scenario).with_context(|| {
        format!(
            "unknown scenario '{}'; run `telemetry-sim list`",
            common.scenario
        )
    })?;
    if common.chunk == 0 || common.chunk > MAX_BATCH_EVENTS {
        bail!("--chunk must be in 1..={MAX_BATCH_EVENTS}");
    }
    let now = match common.now {
        Some(n) => n,
        None => i64::try_from(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs())?,
    };
    let mut cfg = SimConfig::new(now);
    cfg.server_id = common
        .server_id
        .parse()
        .context("--server-id must be a UUID")?;
    cfg.secret = common.secret.as_bytes().to_vec();
    cfg.seed = common.seed;
    cfg.chunk_size = common.chunk;
    cfg.match_key.clone_from(&common.match_key);
    cfg.first_seq = common.first_seq.max(1);
    Ok((scenario, plan(scenario, &cfg)))
}

fn print_request(r: &SignedRequest) -> Result<String> {
    let printed = PrintedRequest {
        label: &r.label,
        method: "POST",
        path: INGEST_PATH,
        headers: r.headers().into_iter().collect(),
        body_raw: String::from_utf8(r.body.clone())?,
        event_count: r.event_count,
        expect: &r.expect,
    };
    Ok(serde_json::to_string(&printed)?)
}

fn post_one(base: &str, r: &SignedRequest) -> Result<(u16, String)> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(std::time::Duration::from_secs(30)))
        .build()
        .into();
    let url = format!("{}{INGEST_PATH}", base.trim_end_matches('/'));
    let mut req = agent.post(&url).header("Content-Type", "application/json");
    for (k, v) in r.headers() {
        req = req.header(k, v);
    }
    let mut resp = req
        .send(&r.body[..])
        .with_context(|| format!("POST {url}"))?;
    let status = resp.status().as_u16();
    let body = resp.body_mut().read_to_string().unwrap_or_default();
    Ok((status, body))
}

fn main() -> Result<()> {
    match Cli::parse().cmd {
        Cmd::List => {
            for s in Scenario::ALL {
                println!("{:<18} {}", s.name(), s.describe());
            }
            Ok(())
        }
        Cmd::Print { common, truth } => {
            let (_, plan) = build(&common)?;
            for r in &plan.requests {
                println!("{}", print_request(r)?);
            }
            if truth {
                println!("{}", serde_json::to_string(&plan.truth)?);
            }
            Ok(())
        }
        Cmd::Post {
            common,
            url,
            no_verify,
        } => {
            let (scenario, plan) = build(&common)?;
            let mut failures = 0usize;
            for r in &plan.requests {
                let (status, body) = post_one(&url, r)?;
                let verdict = r.expect.check(status, &body);
                let tag = if verdict.is_ok() { "ok  " } else { "FAIL" };
                println!("[{tag}] {} -> {status} {}", r.label, body.trim());
                if let Err(e) = verdict {
                    println!("       {e}");
                    failures += 1;
                }
            }
            println!(
                "{}: {} request(s), {failures} mismatch(es)",
                scenario.name(),
                plan.requests.len()
            );
            if failures > 0 && !no_verify {
                std::process::exit(1);
            }
            Ok(())
        }
    }
}
