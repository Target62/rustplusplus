//! In-process helpers from the media crates, behind one small adapter so the core can be
//! tested with fakes:
//! * `csl_capture::list_encoders()`: Media Foundation H.264/HEVC encoders (Windows).
//! * `csl_audio::list_devices()`: WASAPI endpoints (Windows).
//! * `csl_capture::mux::probe_audio_tracks()` / `remux_without_roles()`: ADR-0013 / SEC-201
//!   voice/mic strip before upload, decided from the file itself.

use crate::contracts_ext::{AudioDeviceInfo, CommandError, EncoderInfo};
pub use csl_capture::mux::AudioTrackLayout;
use csl_contracts::clip::AudioRole;
use std::path::Path;

/// Result of stripping audio tracks from a clip (subset of `csl_capture::mux::RemuxInfo`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Remuxed {
    pub size_bytes: u64,
    /// Every audio track left in the output, in track order (identified or not).
    pub audio_tracks: Vec<AudioTrackLayout>,
}

/// Media helpers used by the core. [`NativeMedia`] calls the real crates; tests inject fakes.
pub trait MediaTools: Send + Sync + 'static {
    fn list_encoders(&self) -> Result<Vec<EncoderInfo>, CommandError>;
    fn list_audio_devices(&self) -> Result<Vec<AudioDeviceInfo>, CommandError>;
    /// The audio tracks of the clip file at `path`, classified from the file (SEC-201).
    /// Blocking; call from a blocking thread.
    fn probe_audio_tracks(&self, path: &Path) -> Result<Vec<AudioTrackLayout>, CommandError>;
    /// Copy `src` to `dst` without every audio track that may carry a role in `drop` (a Mix
    /// with such sources or of unknown content included) and without unidentified audio
    /// tracks (ADR-0013, SEC-201, SEC-212). Blocking; call from a blocking thread.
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
        // Empty off Windows (no Media Foundation); the UI then offers "Automatic" only.
        Ok(csl_capture::list_encoders())
    }

    fn list_audio_devices(&self) -> Result<Vec<AudioDeviceInfo>, CommandError> {
        // Empty off Windows and when enumeration fails (logged by csl-audio).
        Ok(csl_audio::list_devices())
    }

    fn probe_audio_tracks(&self, path: &Path) -> Result<Vec<AudioTrackLayout>, CommandError> {
        csl_capture::mux::probe_audio_tracks(path).map_err(|e| {
            tracing::warn!(error = %e, path = %path.display(), "audio track probe failed");
            CommandError::internal(format!("Could not read the clip's audio tracks: {e}"))
        })
    }

    fn remux_without_roles(
        &self,
        src: &Path,
        dst: &Path,
        drop: &[AudioRole],
    ) -> Result<Remuxed, CommandError> {
        csl_capture::mux::remux_without_roles(src, dst, drop)
            .map(|info| Remuxed {
                size_bytes: info.size_bytes,
                audio_tracks: info.audio_tracks,
            })
            .map_err(|e| {
                tracing::warn!(error = %e, src = %src.display(), "voice-track removal failed");
                CommandError::internal(format!("Could not remove voice tracks: {e}"))
            })
    }
}

/// Voice/Mic roles that must not leave the PC without consent (ADR-0013).
pub const PRIVATE_ROLES: [AudioRole; 2] = [AudioRole::Voice, AudioRole::Microphone];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_helpers_report_errors_and_empty_lists_honestly() {
        let m = NativeMedia;
        if !cfg!(windows) {
            assert!(m.list_encoders().unwrap().is_empty());
            assert!(m.list_audio_devices().unwrap().is_empty());
        }
        let dir = tempfile::tempdir().unwrap();
        let err = m
            .remux_without_roles(
                &dir.path().join("missing.mp4"),
                &dir.path().join("out.mp4"),
                &PRIVATE_ROLES,
            )
            .unwrap_err();
        assert_eq!(err.code, crate::contracts_ext::ErrorCode::Internal);
        assert!(!dir.path().join("out.mp4").exists());
        let err = m
            .probe_audio_tracks(&dir.path().join("missing.mp4"))
            .unwrap_err();
        assert_eq!(err.code, crate::contracts_ext::ErrorCode::Internal);
    }
}
