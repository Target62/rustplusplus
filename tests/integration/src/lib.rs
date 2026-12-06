//! Cross-crate test support. Owner: Agent 12 (QA).
//!
//! * [`contract_cases`] — golden-fixture registry for every `csl-contracts` wire type.
//! * [`sim`] — deterministic signed-telemetry simulator (also the `telemetry-sim` binary).
//! * [`harness`] — environment discovery and shell-harness wrappers for end-to-end tests.

pub mod contract_cases;
pub mod harness;
pub mod reference;
pub mod sim;
