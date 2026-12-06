//! Error type of the audio engine.

use csl_contracts::recorder::{RecorderError, RecorderErrorCode};

/// Errors produced by `csl-audio`.
#[derive(Debug, thiserror::Error)]
pub enum AudioError {
    /// The requested sample format / layout cannot be converted.
    #[error("unsupported audio format: {0}")]
    UnsupportedFormat(String),
    /// Invalid engine/encoder configuration (e.g. unsupported output sample rate).
    #[error("invalid audio configuration: {0}")]
    InvalidConfig(String),
    /// The platform does not provide the requested capture backend (non-Windows builds).
    #[error("audio capture is not supported on this platform")]
    Unsupported,
    /// An audio endpoint disappeared or failed; the engine retries on its own.
    #[error("audio device lost: {0}")]
    DeviceLost(String),
    /// The AAC encoder failed.
    #[error("AAC encoder error: {0}")]
    Encoder(String),
    /// Any other OS / backend failure.
    #[error("audio backend error: {0}")]
    Backend(String),
    /// The engine thread is gone (stopped or panicked).
    #[error("audio engine is not running")]
    NotRunning,
}

impl AudioError {
    /// Map to the recorder IPC error shape.
    pub fn to_recorder_error(&self) -> RecorderError {
        let (code, recoverable) = match self {
            AudioError::DeviceLost(_) => (RecorderErrorCode::AudioDeviceLost, true),
            AudioError::Encoder(_) => (RecorderErrorCode::EncoderUnavailable, false),
            AudioError::Unsupported | AudioError::Backend(_) => {
                (RecorderErrorCode::CaptureUnavailable, false)
            }
            AudioError::UnsupportedFormat(_) | AudioError::InvalidConfig(_) => {
                (RecorderErrorCode::InvalidRequest, false)
            }
            AudioError::NotRunning => (RecorderErrorCode::Internal, false),
        };
        RecorderError {
            code,
            message: self.to_string(),
            recoverable,
        }
    }
}

pub type Result<T, E = AudioError> = std::result::Result<T, E>;
