//! Cross-crate test support. Owner: Agent 12 (QA).
//!
//! * [`contract_cases`] — golden-fixture registry for every `csl-contracts` wire type.
//! * [`sim`] — deterministic signed-telemetry simulator (also the `telemetry-sim` binary).
//! * [`harness`] — environment discovery and shell-harness wrappers for end-to-end tests.
//! * [`oracle`] — QA's independent highlight oracle (labels from telemetry, precision/recall).

pub mod contract_cases;
pub mod harness;
pub mod oracle;
pub mod reference;
pub mod sim;
