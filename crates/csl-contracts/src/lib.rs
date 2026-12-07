//! # csl-contracts
//!
//! The single source of truth for data exchanged between CSL Capture components:
//!
//! * desktop UI  <-> desktop core (Tauri commands/events)       — [`desktop`]
//! * desktop core <-> recorder process (local named-pipe IPC)    — [`recorder`]
//! * game server plugin -> backend (signed tournament telemetry) — [`telemetry`]
//! * backend -> desktop (WebSocket push)                         — [`realtime`]
//! * desktop/admin <-> backend (REST)                            — [`api`]
//! * clip & highlight metadata shared by everyone                — [`clip`], [`highlight`]
//! * MP4 audio track handler names (writer and file readers)     — [`audio_names`]
//! * read-only monitoring credentials and `/v1/monitor/*` views  — [`monitoring`]
//!
//! Rules (see DECISIONS.md ADR-0003):
//! * All wire formats are JSON, `snake_case` fields, enums tagged with `"type"`.
//! * Adding an optional field (`#[serde(default)]`) is non-breaking.
//! * Renaming/removing a field or variant is breaking and needs an ADR + version bump of
//!   [`PROTOCOL_VERSION`].
//! * Timestamps: wall-clock values are **Unix epoch milliseconds (UTC)**, `i64`.
//!   Capture-timeline values are **microseconds on the recorder's monotonic clock**, `i64`
//!   (Windows QPC converted to µs). Never mix the two without a [`time::ClockMapping`].
//! * Floats are never NaN/inf on the wire ([`float`]); SteamIDs are canonical strings
//!   ([`ids::SteamId`]).
//! * Enums received from a peer that may be one release ahead (telemetry kinds, highlight kinds,
//!   realtime messages, error codes, team format/region) have an `Unknown`/`Other` catch-all
//!   (`#[serde(other)]`); receivers ignore it. Desktop <-> recorder IPC instead rejects version
//!   skew with a `Hello` handshake ([`recorder::IPC_PROTOCOL_VERSION`]). DECISIONS.md ADR-0011.
// n-1: no FFI in this crate; the CLAUDE.md `unsafe` rule is compiler-enforced.
#![forbid(unsafe_code)]

pub mod api;
pub mod audio_names;
pub mod clip;
pub mod desktop;
pub mod float;
pub mod highlight;
pub mod ids;
pub mod monitoring;
pub mod paths;
pub mod realtime;
pub mod recorder;
pub mod settings;
pub mod telemetry;
pub mod time;

/// Version of the wire protocol defined by this crate. Bumped on breaking changes.
pub const PROTOCOL_VERSION: u32 = 1;
