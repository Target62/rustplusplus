//! Seams for components that are integrated in P2 (TASKS.md T2.1 / T2.3).
//!
//! The commands talk to these traits only. Until the recorder supervisor (named-pipe IPC to
//! `csl-recorder`) and the backend client (device-flow auth, realtime WS, `csl-uploader`) are
//! wired in, the `Disconnected*` implementations answer every call with a typed
//! `recorder_unavailable` / `not_integrated` error so the UI shows honest disconnected states.
//! Nothing here ever pretends to succeed.

use crate::contracts_ext::{AudioDeviceInfo, CommandError, EncoderInfo};
use csl_contracts::api::{DeviceAuthStart, Me};
use csl_contracts::ids::ClipId;

/// Control surface of the recorder process (supervisor lives in the desktop core).
pub trait Recorder: Send + Sync {
    fn is_connected(&self) -> bool;
    fn start_buffer(&self) -> Result<(), CommandError>;
    fn stop_buffer(&self) -> Result<(), CommandError>;
    /// Save the last `seconds` of the buffer as a manual clip; the clip appears in the library
    /// once the recorder reports `ClipSaved`.
    fn save_clip_now(&self, seconds: u32) -> Result<ClipId, CommandError>;
    fn list_encoders(&self) -> Result<Vec<EncoderInfo>, CommandError>;
    fn list_audio_devices(&self) -> Result<Vec<AudioDeviceInfo>, CommandError>;
}

/// Backend account + upload surface.
pub trait Cloud: Send + Sync {
    fn sign_in(&self) -> Result<DeviceAuthStart, CommandError>;
    fn sign_out(&self) -> Result<(), CommandError>;
    fn me(&self) -> Result<Option<Me>, CommandError>;
    fn upload(&self, clip: ClipId) -> Result<(), CommandError>;
    fn cancel_upload(&self, clip: ClipId) -> Result<(), CommandError>;
    /// Stop transferring but keep the multipart session so `upload` resumes it.
    fn pause_upload(&self, clip: ClipId) -> Result<(), CommandError>;
}

pub struct DisconnectedRecorder;

impl Recorder for DisconnectedRecorder {
    fn is_connected(&self) -> bool {
        false
    }
    fn start_buffer(&self) -> Result<(), CommandError> {
        Err(CommandError::recorder_unavailable())
    }
    fn stop_buffer(&self) -> Result<(), CommandError> {
        Err(CommandError::recorder_unavailable())
    }
    fn save_clip_now(&self, _seconds: u32) -> Result<ClipId, CommandError> {
        Err(CommandError::recorder_unavailable())
    }
    fn list_encoders(&self) -> Result<Vec<EncoderInfo>, CommandError> {
        Err(CommandError::recorder_unavailable())
    }
    fn list_audio_devices(&self) -> Result<Vec<AudioDeviceInfo>, CommandError> {
        Err(CommandError::not_integrated("Audio device discovery"))
    }
}

pub struct DisconnectedCloud;

impl Cloud for DisconnectedCloud {
    fn sign_in(&self) -> Result<DeviceAuthStart, CommandError> {
        Err(CommandError::not_integrated("CSL Capture sign-in"))
    }
    /// Signing out while signed out is a successful no-op.
    fn sign_out(&self) -> Result<(), CommandError> {
        Ok(())
    }
    /// There is no session without the backend client, so the honest answer is "nobody".
    fn me(&self) -> Result<Option<Me>, CommandError> {
        Ok(None)
    }
    fn upload(&self, _clip: ClipId) -> Result<(), CommandError> {
        Err(CommandError::not_integrated("Cloud upload"))
    }
    fn cancel_upload(&self, _clip: ClipId) -> Result<(), CommandError> {
        Err(CommandError::not_integrated("Cloud upload"))
    }
    fn pause_upload(&self, _clip: ClipId) -> Result<(), CommandError> {
        Err(CommandError::not_integrated("Cloud upload"))
    }
}
