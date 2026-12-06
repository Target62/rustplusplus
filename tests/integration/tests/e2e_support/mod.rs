//! Support code for the T2.6 server-side end-to-end test (`e2e_server_pipeline.rs`).
//! TEST ONLY; lives in the QA crate and is never linked into a product.

pub mod api;
pub mod steam;

use anyhow::{Context, Result, bail};
use csl_integration_tests::harness::{QaEnv, repo_root};
use sha2::{Digest, Sha256};
use std::path::PathBuf;

/// Opt-in switch: the test only runs with `CSL_QA_E2E=1` (set by `tools/qa/e2e.sh`).
pub const ENABLE_VAR: &str = "CSL_QA_E2E";
/// Path of the `csl-api` binary under test (default `<target>/debug/csl-api`).
pub const API_BIN_VAR: &str = "CSL_QA_API_BIN";
/// Python interpreter with botocore for the SigV4 oracle (`crates/csl-storage/tests`).
pub const SIGV4_PYTHON_VAR: &str = "CSL_SIGV4_PYTHON";
/// `1`: known open findings fail the test instead of being reported.
pub const STRICT_VAR: &str = "CSL_QA_E2E_STRICT";

pub struct E2eEnv {
    pub database_url: String,
    pub s3: csl_integration_tests::harness::S3Env,
    pub api_bin: PathBuf,
    pub sigv4_python: Option<PathBuf>,
    pub strict: bool,
}

impl E2eEnv {
    /// `Ok(None)` when the run is not requested (plain `cargo test`); an error when it is
    /// requested but something is missing.
    pub fn from_env() -> Result<Option<Self>> {
        if std::env::var(ENABLE_VAR).ok().as_deref() != Some("1") {
            return Ok(None);
        }
        let qa = QaEnv::from_env();
        let database_url = qa.qa_database_url().map_err(anyhow::Error::msg)?.to_owned();
        let Some(s3) = qa.s3 else {
            bail!("S3 emulator env (CSL_S3_TEST_*) not set; use tools/qa/e2e.sh");
        };
        let api_bin = std::env::var(API_BIN_VAR).map_or_else(
            |_| {
                let target = std::env::var("CARGO_TARGET_DIR")
                    .map_or_else(|_| repo_root().join("target"), PathBuf::from);
                target.join("debug/csl-api")
            },
            PathBuf::from,
        );
        let sigv4_python = std::env::var(SIGV4_PYTHON_VAR)
            .ok()
            .filter(|p| !p.is_empty())
            .map(PathBuf::from);
        Ok(Some(Self {
            database_url,
            s3,
            api_bin,
            sigv4_python,
            strict: std::env::var(STRICT_VAR).ok().as_deref() == Some("1"),
        }))
    }
}

/// Deterministic pseudo-random bytes (SplitMix64) standing in for an MP4 file, behind a
/// minimal valid ISO-BMFF prefix: a 24-byte `ftyp` box (major `isom`, compatible `isom`/`mp42`)
/// and an `mdat` header of size 0 ("extends to end of file"). The backend sniffs only this
/// prefix on complete (T2.8 `integrity::sniff_mp4`); the payload itself is not decoded.
pub fn clip_bytes(seed: u64, len: usize) -> Vec<u8> {
    const PREFIX: [u8; 32] = [
        0, 0, 0, 24, b'f', b't', b'y', b'p', b'i', b's', b'o', b'm', 0, 0, 2, 0, b'i', b's', b'o',
        b'm', b'm', b'p', b'4', b'2', 0, 0, 0, 0, b'm', b'd', b'a', b't',
    ];
    let mut rng = csl_integration_tests::sim::Rng::new(seed);
    let mut v = Vec::with_capacity(len + 8);
    v.extend_from_slice(&PREFIX[..PREFIX.len().min(len)]);
    while v.len() < len {
        v.extend_from_slice(&rng.next_u64().to_le_bytes());
    }
    v.truncate(len);
    v
}

pub fn sha256_hex(b: &[u8]) -> String {
    hex::encode(Sha256::digest(b))
}

/// Verify a presigned URL's SigV4 signature for a request with `content-length: len` using
/// botocore (what S3/R2 do server side). `Ok(true)` = the signature would be accepted.
pub fn sigv4_accepts(
    python: &std::path::Path,
    url: &str,
    access_key: &str,
    secret: &str,
    len: u64,
) -> Result<bool> {
    let script = repo_root().join("crates/csl-storage/tests/sigv4_oracle.py");
    let out = std::process::Command::new(python)
        .arg("-I")
        .arg(&script)
        .args(["PUT", url, access_key, secret])
        .arg(format!("content-length:{len}"))
        .output()
        .with_context(|| format!("running {}", script.display()))?;
    match out.status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => bail!(
            "sigv4 oracle failed: {}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ),
    }
}

/// Open findings reproduced by the run. Reported (and listed in the QA report) instead of
/// failing the run, unless `CSL_QA_E2E_STRICT=1`.
#[derive(Default)]
pub struct Findings {
    pub items: Vec<String>,
}

impl Findings {
    pub fn record(&mut self, id: &str, text: impl Into<String>) {
        let t = format!("{id}: {}", text.into());
        println!("FINDING {t}");
        self.items.push(t);
    }
}

/// Step logger with elapsed time.
pub struct Steps {
    start: std::time::Instant,
}

impl Steps {
    pub fn new() -> Self {
        Self {
            start: std::time::Instant::now(),
        }
    }
    pub fn log(&self, msg: impl AsRef<str>) {
        println!(
            "[e2e {:>6.1}s] {}",
            self.start.elapsed().as_secs_f64(),
            msg.as_ref()
        );
    }
}
