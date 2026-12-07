//! # csl-capture — the CSL Capture recording engine
//!
//! Owner: Agent 02 (Recording Engine). See ARCHITECTURE.md §4.
//!
//! Platform-independent, fully tested on Linux:
//! * [`clock`] — the shared capture clock (QPC µs, re-exported from `csl-clock`).
//! * [`arena`] — pooled storage for encoded packet payloads (no allocation per packet).
//! * [`buffer`] — encoded replay ring buffer (GOP-aligned eviction, zero-copy snapshots).
//! * [`mux`] — pure-Rust MP4 muxer (H.264/HEVC + up to four AAC tracks, faststart).
//! * [`pacer`] — constant-frame-rate pacing of irregular capture timestamps.
//! * [`ipc`] — length-prefixed JSON framing of the recorder protocol.
//! * [`latency`] — rolling, allocation-free encode-latency histogram (P-H4).
//! * [`engine`] — the recorder state machine, generic over capture/encoder/audio backends.
//! * [`audio`] — consumer side of the audio interface shared with `csl-audio`.
//! * [`server`] — the recorder protocol server used by the `csl-recorder` binary.
//! * [`crash`] — crash reports, exit-code classification for the supervisor (F-13c).
//!
//! Windows only (`#[cfg(windows)]`): [`win`] — Windows.Graphics.Capture, D3D11 video
//! processor conversion, Media Foundation hardware encoders, named-pipe transport.

pub mod arena;
pub mod audio;
pub mod buffer;
pub mod clock;
pub mod crash;
pub mod engine;
mod fsutil;
pub mod ipc;
pub mod latency;
pub mod mux;
pub mod pacer;
pub mod peer;
pub mod server;
#[cfg(any(test, feature = "dev-synthetic"))]
pub mod synthetic;
pub mod thread_role;
#[cfg(windows)]
pub mod win;

#[cfg(test)]
mod testutil;

/// Video encoders available for recording (Settings → Video → Encoder): every H.264/HEVC
/// Media Foundation encoder MFT, hardware (NVENC / AMF / Quick Sync) first, then software.
/// Empty on non-Windows platforms.
pub fn list_encoders() -> Vec<csl_contracts::desktop::EncoderInfo> {
    #[cfg(windows)]
    {
        win::mf::list_encoders()
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

#[cfg(all(test, not(windows)))]
mod platform_tests {
    #[test]
    fn list_encoders_is_empty_off_windows() {
        assert!(super::list_encoders().is_empty());
    }
}
