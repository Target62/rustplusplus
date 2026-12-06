//! Audio endpoint enumeration (for the settings UI's device pickers).

use crate::error::Result;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DeviceKind {
    /// Capture endpoint (microphone, line-in).
    Input,
    /// Render endpoint (speakers, headphones).
    Output,
}

/// An active audio endpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioDevice {
    /// WASAPI endpoint id (`IMMDevice::GetId`), stored in `AudioSourceSettings::device_id`.
    pub id: String,
    /// `PKEY_Device_FriendlyName`, e.g. "Microphone (Elgato Wave:3)".
    pub name: String,
    pub kind: DeviceKind,
    /// Default endpoint for the console role of its direction.
    pub is_default: bool,
}

/// Enumerate active input and output endpoints.
#[cfg(windows)]
pub fn list_devices() -> Result<Vec<AudioDevice>> {
    crate::win::devices::list_devices()
}

/// Enumerate active input and output endpoints (unsupported off Windows).
#[cfg(not(windows))]
pub fn list_devices() -> Result<Vec<AudioDevice>> {
    Err(crate::error::AudioError::Unsupported)
}
