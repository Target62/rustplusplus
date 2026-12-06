//! # csl-audio — the CSL Capture audio engine
//!
//! Captures game audio (WASAPI process loopback of `RustClient.exe`), voice chat (process
//! loopback of the root Discord process) and the microphone, aligns every source to the QPC
//! capture clock with drift correction, mixes them, and encodes AAC-LC tracks for the replay
//! buffer / MP4 muxer owned by `csl-capture`.
//!
//! Pipeline (all platform-independent except the capture sources and the MF encoder):
//!
//! ```text
//! WASAPI packet ─► format::Downmixer ─► sync::SourceSync (PI drift control ─► resampler)
//!   ─► timeline::TimelineFifo ─► engine::EngineCore (gain ramps, mix, limiter, meters)
//!   ─► aac::TrackEncoder (MF AAC MFT) ─► EncodedAudioFrame (pts on the capture clock)
//! ```
//!
//! Owner: Agent 03 (Audio Engineering).

pub mod aac;
pub mod clock;
pub mod devices;
pub mod engine;
pub mod error;
pub mod format;
pub mod mixer;
pub mod procs;
pub mod resampler;
pub mod sync;
pub mod timeline;

#[cfg(test)]
mod sim;

#[cfg(windows)]
pub mod win;

pub use aac::{AacEncoder, AacEncoderFactory, AudioTrackConfig, EncodedAudioFrame};
pub use engine::{
    AudioEngine, AudioStats, CaptureSource, CoreConfig, EngineCore, EngineOptions, SourceEvent,
    SourceStats,
};
pub use error::{AudioError, Result};
pub use sync::SourcePacket;
