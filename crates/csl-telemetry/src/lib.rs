//! CSL tournament integration.
//!
//! Owner: Agent 05 (CSL Integration). [`signing`] is a frozen P1 seam used by the backend
//! (Agent 08), the QA telemetry simulator (Agent 12) and the C# plugin (test vectors).
//!
//! * [`ingest::verify_request`] - one call for the HTTP handler: headers + raw body ->
//!   verified, validated [`csl_contracts::telemetry::TelemetryBatch`].
//! * [`batch`] - structural validation; [`replay`] - `seq` replay protection.
//! * [`directory`] - CSL player/team/tournament/match lookups and account linking
//!   ([`directory::StaticDirectory`], and a client for the *proposed* CSL API).
// n-1: no FFI in this crate; the CLAUDE.md `unsafe` rule is compiler-enforced.
#![forbid(unsafe_code)]

pub mod batch;
pub mod directory;
pub mod ingest;
pub mod replay;
pub mod signing;

#[cfg(test)]
mod contract_tests;
