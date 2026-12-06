//! # csl-capture — the CSL Capture recording engine
//!
//! Owner: Agent 02 (Recording Engine). See ARCHITECTURE.md §4.
//!
//! Platform-independent, fully tested on Linux:
//! * [`clock`] — the shared capture clock (QPC µs).
//! * [`buffer`] — encoded replay ring buffer (GOP-aligned eviction, zero-copy snapshots).
//! * [`mux`] — pure-Rust MP4 muxer (H.264/HEVC + up to four AAC tracks, faststart).
//! * [`pacer`] — constant-frame-rate pacing of irregular capture timestamps.
//! * [`ipc`] — length-prefixed JSON framing of the recorder protocol.
//! * [`engine`] — the recorder state machine, generic over capture/encoder/audio backends.
//! * [`audio`] — consumer side of the audio interface shared with `csl-audio`.
//! * [`server`] — the recorder protocol server used by the `csl-recorder` binary.
//!
//! Windows only (`#[cfg(windows)]`): [`win`] — Windows.Graphics.Capture, D3D11 video
//! processor conversion, Media Foundation hardware encoders, named-pipe transport.

pub mod audio;
pub mod buffer;
pub mod clock;
pub mod engine;
pub mod ipc;
pub mod mux;
pub mod pacer;
pub mod server;
#[cfg(any(test, feature = "dev-synthetic"))]
pub mod synthetic;
pub mod thread_role;
#[cfg(windows)]
pub mod win;

#[cfg(test)]
mod testutil;
