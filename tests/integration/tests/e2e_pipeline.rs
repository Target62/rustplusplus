//! E2E environment report (T2.6, Agent 12).
//!
//! The pipeline itself is exercised by `e2e_server_pipeline.rs` (`tools/qa/e2e.sh`): admin server
//! registration, signed telemetry ingest and negative paths, server-authored highlights scored
//! against the QA oracle, device-code sign-in through a fake Steam OpenID provider, realtime
//! ADR-0012 checks, multipart upload (resume, sha256 dedupe, quotas) to the S3 emulator, the admin
//! queue/review/download flow, RBAC 401/403 checks, refresh-token reuse and GDPR export/delete.
//!
//! The desktop-bound steps (recorder IPC, WGC/MF capture, desktop uploader and clock alignment on
//! real hardware) cannot run on Linux; the former `#[ignore]` placeholders for them were removed
//! (F-79) and are covered by the Windows hardware checklist (`docs/release/release-checklist.md`
//! section 5) and by desktop unit tests (`apps/desktop/src-tauri/src/timesync.rs`,
//! `csl-contracts` `ClockMapping`).

use csl_integration_tests::harness::{QaEnv, qa_script};
use csl_integration_tests::sim::{Scenario, SimConfig, plan};

// ----------------------------------------------------------------------------- reporting

/// Not ignored: prints what the E2E environment looks like so CI logs explain skipped coverage.
#[test]
fn e2e_environment_report() {
    let env = QaEnv::from_env();
    println!("database: {:?}", env.qa_database_url());
    println!("api_url:  {:?}", env.api_url);
    println!("s3:       {:?}", env.s3.as_ref().map(|s| &s.endpoint));
    println!("pg.sh:    {}", qa_script("pg.sh").display());
    // The scenario plans the E2E tests depend on must always be generatable.
    for s in [
        Scenario::Clutch,
        Scenario::TeamWipe,
        Scenario::MultiKill,
        Scenario::TeamKill,
    ] {
        assert!(!plan(s, &SimConfig::new(1_796_515_200)).requests.is_empty());
    }
}
