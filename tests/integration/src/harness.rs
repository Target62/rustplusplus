//! Discovery of the QA environment (Postgres, S3 emulator, backend URL) and thin wrappers around
//! the `tools/qa` shell harness, for use by integration and end-to-end tests.
//!
//! Tests that need external services call [`QaEnv::from_env`] and skip (with a printed reason)
//! when a service is not configured, so `cargo test --workspace` stays green on a bare machine
//! while `tools/qa/verify-all.sh` exercises everything.

use std::path::{Path, PathBuf};
use std::process::Command;

/// Environment variable names understood by the harness.
pub mod vars {
    pub const DATABASE_URL: &str = "CSL_QA_DATABASE_URL";
    pub const API_URL: &str = "CSL_QA_API_URL";
    pub const S3_ENDPOINT: &str = "CSL_S3_TEST_ENDPOINT";
    pub const S3_ACCESS_KEY: &str = "CSL_S3_TEST_ACCESS_KEY";
    pub const S3_SECRET_KEY: &str = "CSL_S3_TEST_SECRET_KEY";
    pub const S3_BUCKET: &str = "CSL_S3_TEST_BUCKET";
}

#[derive(Debug, Clone)]
pub struct S3Env {
    pub endpoint: String,
    pub access_key: String,
    pub secret_key: String,
    pub bucket: String,
}

#[derive(Debug, Clone, Default)]
pub struct QaEnv {
    /// `postgres://...` URL of a `csl_qa_*` database.
    pub database_url: Option<String>,
    /// Base URL of a running backend (e.g. `http://127.0.0.1:8080`).
    pub api_url: Option<String>,
    pub s3: Option<S3Env>,
}

impl QaEnv {
    pub fn from_env() -> Self {
        let get = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
        let s3 = match (
            get(vars::S3_ENDPOINT),
            get(vars::S3_ACCESS_KEY),
            get(vars::S3_SECRET_KEY),
            get(vars::S3_BUCKET),
        ) {
            (Some(endpoint), Some(access_key), Some(secret_key), Some(bucket)) => Some(S3Env {
                endpoint,
                access_key,
                secret_key,
                bucket,
            }),
            _ => None,
        };
        Self {
            database_url: get(vars::DATABASE_URL),
            api_url: get(vars::API_URL),
            s3,
        }
    }

    /// The database URL, refusing anything that is not a `csl_qa_*` database.
    pub fn qa_database_url(&self) -> Result<&str, String> {
        let url = self.database_url.as_deref().ok_or_else(|| {
            format!(
                "{} not set (run tools/qa/pg.sh reset csl_qa_<name>)",
                vars::DATABASE_URL
            )
        })?;
        let db = url.rsplit('/').next().unwrap_or_default();
        if db.starts_with("csl_qa_") {
            Ok(url)
        } else {
            Err(format!(
                "refusing to use database '{db}': name must start with csl_qa_"
            ))
        }
    }
}

/// Repository root (two levels above this crate).
pub fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .map(Path::to_path_buf)
        .unwrap_or_default()
}

/// Directory with the golden contract fixtures.
pub fn contract_fixture_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/contracts")
}

/// Path of a `tools/qa` script.
pub fn qa_script(name: &str) -> PathBuf {
    repo_root().join("tools/qa").join(name)
}

/// Result of `media-check.sh`.
#[derive(Debug)]
pub struct MediaCheck {
    pub ok: bool,
    pub output: String,
}

/// Run `tools/qa/media-check.sh <file> <args...>` (ffprobe assertions + full decode).
pub fn media_check(file: &Path, args: &[&str]) -> std::io::Result<MediaCheck> {
    let out = Command::new(qa_script("media-check.sh"))
        .arg(file)
        .args(args)
        .output()?;
    let mut output = String::from_utf8_lossy(&out.stdout).into_owned();
    output.push_str(&String::from_utf8_lossy(&out.stderr));
    Ok(MediaCheck {
        ok: out.status.success(),
        output,
    })
}
