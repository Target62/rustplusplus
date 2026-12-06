//! Traits implemented by platform backends (Windows WGC + Media Foundation, the dev-only
//! synthetic backend, test doubles).

use crate::audio::AudioFeed;
use crate::buffer::EncodedPacket;
use crate::mux::VideoCodecConfig;
use csl_contracts::clip::VideoCodec;
use csl_contracts::recorder::{RecorderError, RecorderErrorCode};
use csl_contracts::settings::VideoSettings;
use csl_contracts::time::CaptureMicros;
use std::time::Duration;

/// Errors raised by capture sources and encoders.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PipelineError {
    /// The capture target (game window/monitor) does not exist right now. The engine keeps
    /// retrying and reports `WaitingForTarget`.
    #[error("capture target not available: {0}")]
    TargetUnavailable(String),
    /// The GPU was removed/reset (TDR, driver update). The engine rebuilds the pipeline.
    #[error("graphics device removed: {0}")]
    DeviceRemoved(String),
    /// No usable encoder for the requested settings.
    #[error("encoder unavailable: {0}")]
    EncoderUnavailable(String),
    /// Capture failed for another reason (WGC unsupported, access denied, ...).
    #[error("capture failed: {0}")]
    Capture(String),
    /// A transient encoder failure; the pipeline is rebuilt.
    #[error("encoder failed: {0}")]
    Encoder(String),
}

impl PipelineError {
    /// Contract error for this failure.
    pub fn to_recorder_error(&self) -> RecorderError {
        let (code, recoverable) = match self {
            PipelineError::TargetUnavailable(_) => (RecorderErrorCode::CaptureUnavailable, true),
            PipelineError::DeviceRemoved(_) => (RecorderErrorCode::DeviceRemoved, true),
            PipelineError::EncoderUnavailable(_) => (RecorderErrorCode::EncoderUnavailable, false),
            PipelineError::Capture(_) => (RecorderErrorCode::CaptureUnavailable, false),
            PipelineError::Encoder(_) => (RecorderErrorCode::Internal, true),
        };
        RecorderError {
            code,
            message: self.to_string(),
            recoverable,
        }
    }

    /// Whether rebuilding the pipeline may fix the failure.
    pub fn is_transient(&self) -> bool {
        matches!(
            self,
            PipelineError::TargetUnavailable(_)
                | PipelineError::DeviceRemoved(_)
                | PipelineError::Encoder(_)
        )
    }
}

/// Description of an opened capture source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureInfo {
    pub width: u32,
    pub height: u32,
    /// Executable name of the captured process (`None` for monitor capture).
    pub target_process: Option<String>,
}

/// A captured frame on the capture clock.
#[derive(Debug)]
pub struct CapturedFrame<F> {
    pub ts_us: CaptureMicros,
    pub width: u32,
    pub height: u32,
    pub frame: F,
}

/// Result of waiting for the next frame.
#[derive(Debug)]
pub enum CaptureEvent<F> {
    Frame(CapturedFrame<F>),
    /// Nothing new within the timeout (static content).
    Timeout,
    /// The target window closed or became uncapturable; the engine reopens the source.
    TargetLost,
}

/// Produces frames (e.g. Windows.Graphics.Capture). Lives on the capture thread only.
pub trait CaptureSource {
    /// A captured image the encoder understands (a GPU texture on Windows). The engine keeps
    /// the most recent frame to re-encode it for duplicated slots.
    type Frame;
    fn info(&self) -> CaptureInfo;
    fn next_frame(&mut self, timeout: Duration)
    -> Result<CaptureEvent<Self::Frame>, PipelineError>;
}

/// Encodes frames into Annex-B access units. Lives on the capture thread only.
///
/// The encoder owns colour conversion and scaling to its fixed output size, so capture
/// resizes never change the codec configuration of a running session.
pub trait VideoEncoder {
    type Frame;
    /// Human readable, e.g. "NVIDIA H.264 Encoder MFT (hardware)".
    fn describe(&self) -> String;
    fn codec(&self) -> VideoCodec;
    fn output_size(&self) -> (u32, u32);
    /// Configuration from the encoder's sequence header, when available before the first
    /// keyframe. Otherwise the engine extracts it from the first keyframe.
    fn codec_config(&self) -> Option<VideoCodecConfig>;
    /// Submit one frame. `force_keyframe` requests an IDR for this frame.
    fn encode(
        &mut self,
        frame: &Self::Frame,
        pts_us: CaptureMicros,
        duration_us: i64,
        force_keyframe: bool,
    ) -> Result<(), PipelineError>;
    /// Move finished packets (track [`crate::buffer::VIDEO_TRACK`], decode order) to `out`
    /// without blocking.
    fn drain(&mut self, out: &mut Vec<EncodedPacket>) -> Result<(), PipelineError>;
    /// End of stream: emit everything still queued.
    fn flush(&mut self, out: &mut Vec<EncodedPacket>) -> Result<(), PipelineError>;
    /// Frames the encoder discarded since it was opened (back-pressure), monotonic.
    fn dropped_frames(&self) -> u64 {
        0
    }
}

/// A platform backend: creates capture sources, encoders and the audio feed.
///
/// `open_source`/`open_encoder` are called **on the capture thread** and their results never
/// leave it, so COM objects with thread affinity are fine.
pub trait MediaBackend: Send + Sync + 'static {
    type Source: CaptureSource;
    type Encoder: VideoEncoder<Frame = <Self::Source as CaptureSource>::Frame>;

    fn open_source(&self, settings: &VideoSettings) -> Result<Self::Source, PipelineError>;
    fn open_encoder(
        &self,
        settings: &VideoSettings,
        source: &Self::Source,
    ) -> Result<Self::Encoder, PipelineError>;
    /// A new audio feed, or `None` when this backend has no audio support. `video` tells the
    /// feed which game process to capture (`CaptureTarget::GameWindow`).
    fn open_audio(&self, video: &VideoSettings) -> Option<Box<dyn AudioFeed>>;
}

/// Backend for platforms without a capture implementation (Linux/macOS dev builds of
/// `csl-recorder`): every attempt to buffer fails with `EncoderUnavailable`.
#[derive(Debug, Default, Clone, Copy)]
pub struct UnsupportedBackend;

/// Uninhabited source/encoder of [`UnsupportedBackend`].
#[derive(Debug)]
pub enum Never {}

impl CaptureSource for Never {
    type Frame = ();
    fn info(&self) -> CaptureInfo {
        match *self {}
    }
    fn next_frame(&mut self, _: Duration) -> Result<CaptureEvent<()>, PipelineError> {
        match *self {}
    }
}

impl VideoEncoder for Never {
    type Frame = ();
    fn describe(&self) -> String {
        match *self {}
    }
    fn codec(&self) -> VideoCodec {
        match *self {}
    }
    fn output_size(&self) -> (u32, u32) {
        match *self {}
    }
    fn codec_config(&self) -> Option<VideoCodecConfig> {
        match *self {}
    }
    fn encode(&mut self, _: &(), _: CaptureMicros, _: i64, _: bool) -> Result<(), PipelineError> {
        match *self {}
    }
    fn drain(&mut self, _: &mut Vec<EncodedPacket>) -> Result<(), PipelineError> {
        match *self {}
    }
    fn flush(&mut self, _: &mut Vec<EncodedPacket>) -> Result<(), PipelineError> {
        match *self {}
    }
}

impl MediaBackend for UnsupportedBackend {
    type Source = Never;
    type Encoder = Never;
    fn open_source(&self, _: &VideoSettings) -> Result<Never, PipelineError> {
        Err(PipelineError::EncoderUnavailable(
            "screen capture is only implemented on Windows".into(),
        ))
    }
    fn open_encoder(&self, _: &VideoSettings, source: &Never) -> Result<Never, PipelineError> {
        match *source {}
    }
    fn open_audio(&self, _video: &VideoSettings) -> Option<Box<dyn AudioFeed>> {
        None
    }
}
