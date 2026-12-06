//! In-process helpers from the media crates, behind one small adapter so the core compiles
//! before every helper has landed on the integration branch.
//!
//! Target signatures (Agent 02, T2.1):
//! * `csl_capture::list_encoders() -> Vec<EncoderInfo>`
//! * `csl_capture::mux::remux_without_roles(src: &Path, dst: &Path, drop: &[AudioRole])
//!    -> Result<RemuxInfo, MuxError>`
//! * `csl_audio::list_devices() -> Vec<AudioDeviceInfo>`

use crate::contracts_ext::{AudioDeviceInfo, AudioDeviceKind, CommandError, EncoderInfo};
use csl_contracts::clip::AudioRole;
use std::path::Path;

/// Result of stripping audio tracks from a clip (subset of `csl_capture::mux::RemuxInfo`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Remuxed {
    pub size_bytes: u64,
}

/// Media helpers used by the core. [`NativeMedia`] calls the real crates; tests inject fakes.
pub trait MediaTools: Send + Sync + 'static {
    fn list_encoders(&self) -> Result<Vec<EncoderInfo>, CommandError>;
    fn list_audio_devices(&self) -> Result<Vec<AudioDeviceInfo>, CommandError>;
    /// Copy `src` to `dst` without the audio tracks whose role is in `drop` (ADR-0013).
    /// Blocking; call from a blocking thread.
    fn remux_without_roles(
        &self,
        src: &Path,
        dst: &Path,
        drop: &[AudioRole],
    ) -> Result<Remuxed, CommandError>;
}

pub struct NativeMedia;

impl MediaTools for NativeMedia {
    fn list_encoders(&self) -> Result<Vec<EncoderInfo>, CommandError> {
        // INTEGRATION(lead): replace with `Ok(csl_capture::list_encoders())` once Agent 02's
        // helper is merged (it enumerates the Media Foundation hardware/software MFTs).
        Err(CommandError::not_integrated("Encoder discovery"))
    }

    fn list_audio_devices(&self) -> Result<Vec<AudioDeviceInfo>, CommandError> {
        // INTEGRATION(lead): switch to `Ok(csl_audio::list_devices())` (returns the contracts
        // type directly) once Agent 02's helper is merged. Until then the existing WASAPI
        // enumeration in `csl_audio::devices` is mapped here.
        match csl_audio::devices::list_devices() {
            Ok(list) => Ok(list
                .into_iter()
                .map(|d| AudioDeviceInfo {
                    id: d.id,
                    name: d.name,
                    kind: match d.kind {
                        csl_audio::devices::DeviceKind::Input => AudioDeviceKind::Input,
                        csl_audio::devices::DeviceKind::Output => AudioDeviceKind::Output,
                    },
                    is_default: d.is_default,
                })
                .collect()),
            Err(csl_audio::AudioError::Unsupported) => Err(CommandError::not_integrated(
                "Audio device discovery on this platform",
            )),
            Err(e) => Err(CommandError::internal(format!(
                "Could not list audio devices: {e}"
            ))),
        }
    }

    fn remux_without_roles(
        &self,
        _src: &Path,
        _dst: &Path,
        _drop: &[AudioRole],
    ) -> Result<Remuxed, CommandError> {
        // INTEGRATION(lead): replace with
        //   csl_capture::mux::remux_without_roles(src, dst, drop)
        //       .map(|i| Remuxed { size_bytes: <i.size_bytes or fs::metadata(dst)?.len()> })
        //       .map_err(|e| CommandError::internal(format!("Could not remove voice tracks: {e}")))
        // Until then clips with voice/mic tracks are not uploaded unless the user opted in.
        Err(CommandError::not_integrated(
            "Removing voice and microphone tracks before upload",
        ))
    }
}

/// Voice/Mic roles that must not leave the PC without consent (ADR-0013).
pub const PRIVATE_ROLES: [AudioRole; 2] = [AudioRole::Voice, AudioRole::Microphone];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stubs_are_honest() {
        let m = NativeMedia;
        assert_eq!(
            m.list_encoders().unwrap_err().code,
            crate::contracts_ext::ErrorCode::NotIntegrated
        );
        assert!(
            m.remux_without_roles(Path::new("a"), Path::new("b"), &PRIVATE_ROLES)
                .is_err()
        );
        if !cfg!(windows) {
            assert_eq!(
                m.list_audio_devices().unwrap_err().code,
                crate::contracts_ext::ErrorCode::NotIntegrated
            );
        }
    }
}
