//! # csl-audio — the CSL Capture audio engine
//!
//! Captures game audio (WASAPI process loopback of `RustClient.exe`), voice chat (process
//! loopback of the root process of every running voice app, e.g. Discord and TeamSpeak, up to
//! [`procgroup::VOICE_SOURCE_CAP`], summed into one Voice track) and the microphone, aligns
//! every source to the QPC capture clock with drift correction, mixes them, and encodes AAC-LC
//! tracks for the replay buffer / MP4 muxer owned by `csl-capture`.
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
pub mod procgroup;
pub mod procs;
pub mod resampler;
pub mod route;
pub mod sources;
pub mod sync;
pub mod timeline;

#[cfg(test)]
mod sim;

#[cfg(windows)]
pub mod win;

pub use aac::{AacEncoder, AacEncoderFactory, AudioTrackConfig, EncodedAudioFrame};
pub use engine::{
    AudioEngine, AudioStats, CaptureSource, ClockFn, CoreConfig, EngineCore, EngineOptions,
    InputStats, NextBlock, SourceEvent, SourceStats, SourceWaker, enabled_source_roles,
    requires_restart, role_in_mix,
};
pub use error::{AudioError, Result};
pub use route::SourceRoute;
pub use sources::SourceSet;
pub use sync::SourcePacket;

use csl_contracts::desktop::{AudioDeviceInfo, AudioDeviceKind};

/// Active audio endpoints (inputs and outputs) for the desktop's device pickers, as the
/// contract type. Windows only: elsewhere, and when enumeration fails (logged), the list is
/// empty. Callable in-process from the desktop core (initialises COM on the calling thread
/// for the duration of the call).
pub fn list_devices() -> Vec<AudioDeviceInfo> {
    match devices::list_devices() {
        Ok(list) => list.into_iter().map(device_info).collect(),
        Err(AudioError::Unsupported) => Vec::new(),
        Err(e) => {
            tracing::warn!(error = %e, "audio device enumeration failed");
            Vec::new()
        }
    }
}

fn device_info(d: devices::AudioDevice) -> AudioDeviceInfo {
    AudioDeviceInfo {
        id: d.id,
        name: d.name,
        kind: match d.kind {
            devices::DeviceKind::Input => AudioDeviceKind::Input,
            devices::DeviceKind::Output => AudioDeviceKind::Output,
        },
        is_default: d.is_default,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_list_maps_to_contract_and_is_empty_off_windows() {
        let d = device_info(devices::AudioDevice {
            id: "{0.0.1.00000000}.{abc}".into(),
            name: "Microphone (USB)".into(),
            kind: devices::DeviceKind::Input,
            is_default: true,
        });
        assert_eq!(d.kind, AudioDeviceKind::Input);
        assert!(d.is_default);
        assert_eq!(d.name, "Microphone (USB)");
        if cfg!(not(windows)) {
            assert!(list_devices().is_empty());
        }
    }
}
