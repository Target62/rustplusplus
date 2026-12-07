//! IPC between the desktop core and the `csl-recorder` process.
//!
//! Transport: Windows named pipe `\\.\pipe\csl-capture-recorder-<session>` (local only,
//! ACL restricted to the current user). Framing: 4-byte little-endian length prefix followed
//! by a UTF-8 JSON document. Max frame 1 MiB. Every command carries a `request_id`; the
//! recorder answers with `RecorderEvent::Ack`/`RecorderEvent::Nack` with the same id and
//! may emit unsolicited events (status, clip saved, errors) at any time.
//!
//! Handshake (ADR-0011, C-12): the **first** frame the recorder writes on every connection is
//! [`RecorderEvent::Hello`]. The desktop compares `protocol` with [`IPC_PROTOCOL_VERSION`] and,
//! on mismatch (or if the first frame is not `Hello`), closes the connection and kills/restarts
//! the recorder from its own install directory instead of sending commands — this catches
//! desktop/recorder version skew after an update or a crash-restart. The desktop and recorder
//! ship together, so the IPC enums have no `Unknown` catch-all: skew is rejected up front.

use crate::clip::{AudioRole, AudioTrackInfo, VideoInfo};
use crate::highlight::InvalidRange;
use crate::ids::ClipId;
use crate::settings::{AudioSettings, ReplaySettings, VideoSettings};
use crate::time::{CaptureMicros, UnixMillis};
use serde::{Deserialize, Serialize};

pub const MAX_FRAME_BYTES: usize = 1 << 20;

/// Version of the desktop <-> recorder IPC protocol (independent of
/// [`crate::PROTOCOL_VERSION`], which versions the network protocols). Bump on any breaking
/// change to [`RecorderRequest`]/[`RecorderEvent`].
pub const IPC_PROTOCOL_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecorderConfig {
    pub video: VideoSettings,
    pub audio: AudioSettings,
    pub replay: ReplaySettings,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SaveClipRequest {
    pub clip_id: ClipId,
    /// Capture timeline range to save. The recorder snaps `start_us` back to the previous
    /// keyframe and clamps both ends to what is buffered.
    pub start_us: CaptureMicros,
    pub end_us: CaptureMicros,
    /// Absolute output path of the `.mp4` file to write.
    pub output_path: String,
}

impl SaveClipRequest {
    /// Structural validation (C-14): `end_us > start_us`. The recorder answers an invalid
    /// request with `Nack { InvalidRequest }`; the desktop should not send one.
    pub fn validate(&self) -> Result<(), InvalidRange> {
        if self.end_us > self.start_us {
            Ok(())
        } else {
            Err(InvalidRange {
                start: self.start_us,
                end: self.end_us,
            })
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RecorderCommand {
    Ping,
    /// Apply configuration. Restarts the pipeline if it is running.
    Configure {
        config: RecorderConfig,
    },
    /// Start capturing into the replay buffer.
    StartBuffer,
    StopBuffer,
    SaveClip {
        request: SaveClipRequest,
    },
    GetStatus,
    /// Report a capture/wall clock pair (used to build a ClockMapping).
    GetClock,
    Shutdown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecorderRequest {
    pub request_id: u64,
    pub command: RecorderCommand,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecorderState {
    #[default]
    Idle,
    /// Buffering but the capture target is not present (game not running).
    WaitingForTarget,
    Buffering,
    Error,
}

/// Live state of one audio source, for the desktop VU meters (F-03b).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AudioSourceStatus {
    /// `Game`, `Voice` or `Microphone` (`Mix` for the mixed output).
    pub role: AudioRole,
    /// RMS level over the last status interval, dBFS (>= [`crate::float::DB_FLOOR`]; silence
    /// is the floor, never `-inf`).
    #[serde(with = "crate::float::finite_db")]
    pub level_db: f32,
    /// Peak level over the last status interval, dBFS (>= [`crate::float::DB_FLOOR`]).
    #[serde(with = "crate::float::finite_db")]
    pub peak_db: f32,
    /// Estimated clock drift of the source against the capture clock, ppm.
    #[serde(default, with = "crate::float::finite")]
    pub drift_ppm: f32,
    /// The endpoint/process is present and delivering audio.
    pub connected: bool,
}

/// How the recorder captures the Game audio source (SEC-301, ADR-0013). Reported in
/// [`RecorderStatus::game_audio_mode`] so the desktop can warn while the Game track may carry
/// other apps' sound.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GameAudioMode {
    /// Per-process capture of the game's process tree (WASAPI process loopback, Windows 10
    /// build 19041+). The Game track carries only the game. Also reported while waiting for the
    /// game to start and while a transient activation error is being retried.
    ProcessLoopback,
    /// Process loopback is not supported on this PC and the user opted in to
    /// `AudioSettings::allow_system_loopback_fallback`: the Game track records the whole
    /// default output device, **including voice chat**. Game and Mix frames are labelled
    /// `["game","voice"]`; the desktop must show a warning while this is reported.
    SystemLoopback,
    /// Process loopback is not supported on this PC and the fallback is off (the default): the
    /// Game track records nothing (silence).
    Unavailable,
    /// A mode added by a newer recorder. Treat it like [`GameAudioMode::SystemLoopback`]
    /// (warn). Unlike the other IPC enums this one has a catch-all, so a status frame is never
    /// rejected because of it.
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct RecorderStatus {
    pub state: RecorderState,
    #[serde(default)]
    pub encoder: Option<String>,
    #[serde(default)]
    pub capture_width: u32,
    #[serde(default)]
    pub capture_height: u32,
    /// Measured encoded frames per second over the last second. Never non-finite on the wire
    /// ([`crate::float`]).
    #[serde(default, with = "crate::float::finite")]
    pub fps_actual: f32,
    #[serde(default)]
    pub frames_dropped: u64,
    #[serde(default)]
    pub buffered_ms: u64,
    #[serde(default)]
    pub buffered_bytes: u64,
    /// Average encode latency per frame (µs): exponentially smoothed mean (frame submitted to
    /// the encoder → its packet out). Percentiles: [`RecorderStatus::encode_latency_histogram`].
    #[serde(default)]
    pub encode_latency_us: u64,
    #[serde(default)]
    pub target_process: Option<String>,
    /// Per-source audio meters (empty when audio is off or not reported).
    #[serde(default)]
    pub audio: Vec<AudioSourceStatus>,
    /// How game audio is being captured (SEC-301). `None` when no Game source is running
    /// (audio off, Game disabled, not buffering) or the recorder predates the field.
    #[serde(default)]
    pub game_audio_mode: Option<GameAudioMode>,
    /// P-H4 (additive, T2.32): per-frame encode latency distribution over the rolling window
    /// [`ENCODE_LATENCY_WINDOW_MS`] (see [`LatencyHistogram`]). Same measurement as
    /// [`RecorderStatus::encode_latency_us`] (frame submitted to the encoder → its packet
    /// out), which stays the smoothed mean. `None` (omitted) when no frame was encoded in the
    /// window (not buffering) or the recorder predates the field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub encode_latency_histogram: Option<LatencyHistogram>,
}

/// Length of the rolling window [`RecorderStatus::encode_latency_histogram`] covers.
pub const ENCODE_LATENCY_WINDOW_MS: u32 = 10_000;

/// P-H4: a latency distribution in microseconds, summarised from a fixed-size histogram on the
/// producer (no allocation per sample).
///
/// **Window (normative for [`RecorderStatus::encode_latency_histogram`]):** samples whose
/// measurement completed in the last [`ENCODE_LATENCY_WINDOW_MS`]; producers may age samples
/// out in buckets of up to 1 s, so the window is 10–11 s. It does **not** reset when a status is
/// read: every reader (desktop, perf harness) sees the same rolling view, and two statuses a
/// few seconds apart overlap. The window starts empty when buffering starts.
///
/// **Precision:** `p50_us`/`p95_us`/`p99_us` are the nearest-rank percentiles, possibly
/// rounded **up** to the producer's bucket bound (never below the true value; at most 1/16
/// ≈ 6.25 % or 1 µs above it). `max_us` is exact. Values saturate at `u32::MAX` µs (~71 min).
/// Readers may rely on `p50_us <= p95_us <= p99_us <= max_us` and `samples >= 1`; a value that
/// breaks this ([`LatencyHistogram::is_consistent`]) should be shown as unavailable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct LatencyHistogram {
    #[serde(default)]
    pub p50_us: u32,
    #[serde(default)]
    pub p95_us: u32,
    #[serde(default)]
    pub p99_us: u32,
    #[serde(default)]
    pub max_us: u32,
    /// Number of samples (encoded frames) in the window.
    #[serde(default)]
    pub samples: u64,
}

impl LatencyHistogram {
    /// Whether the documented invariants hold (ordered percentiles, at least one sample).
    pub fn is_consistent(&self) -> bool {
        self.samples >= 1
            && self.p50_us <= self.p95_us
            && self.p95_us <= self.p99_us
            && self.p99_us <= self.max_us
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RecorderEvent {
    /// First frame on every connection (see module docs).
    Hello {
        /// [`IPC_PROTOCOL_VERSION`] of the recorder build.
        protocol: u32,
        /// Recorder build identifier, e.g. `"csl-recorder/0.1.0"`.
        build: String,
        /// OS process id of the recorder (lets the supervisor match/kill the right process).
        pid: u32,
    },
    Ack {
        request_id: u64,
    },
    Nack {
        request_id: u64,
        error: RecorderError,
    },
    Pong {
        request_id: u64,
    },
    Status {
        request_id: Option<u64>,
        status: RecorderStatus,
    },
    Clock {
        request_id: u64,
        unix_ms: UnixMillis,
        capture_us: CaptureMicros,
    },
    ClipSaved {
        clip_id: ClipId,
        path: String,
        /// Actual saved range after keyframe snapping/clamping.
        start_us: CaptureMicros,
        end_us: CaptureMicros,
        duration_ms: u64,
        size_bytes: u64,
        video: VideoInfo,
        audio_tracks: Vec<AudioTrackInfo>,
    },
    ClipFailed {
        clip_id: ClipId,
        error: RecorderError,
    },
    Error {
        error: RecorderError,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecorderErrorCode {
    InvalidRequest,
    NotBuffering,
    RangeNotBuffered,
    EncoderUnavailable,
    CaptureUnavailable,
    AudioDeviceLost,
    Io,
    DeviceRemoved,
    Internal,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecorderError {
    pub code: RecorderErrorCode,
    pub message: String,
    /// The recorder recovered (or will retry) on its own.
    pub recoverable: bool,
}

/// Why the desktop refused a recorder connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HandshakeError {
    /// The first frame was not `Hello`.
    MissingHello,
    /// Different [`IPC_PROTOCOL_VERSION`].
    ProtocolMismatch {
        ours: u32,
        theirs: u32,
        build: String,
    },
}

impl std::fmt::Display for HandshakeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MissingHello => f.write_str("recorder did not send Hello first"),
            Self::ProtocolMismatch {
                ours,
                theirs,
                build,
            } => write!(
                f,
                "recorder {build} speaks IPC protocol {theirs}, desktop expects {ours}"
            ),
        }
    }
}

impl std::error::Error for HandshakeError {}

/// Desktop side of the handshake: accept only `Hello` with our [`IPC_PROTOCOL_VERSION`];
/// returns the recorder's `(build, pid)`.
pub fn check_hello(first: &RecorderEvent) -> Result<(&str, u32), HandshakeError> {
    match first {
        RecorderEvent::Hello {
            protocol,
            build,
            pid,
        } if *protocol == IPC_PROTOCOL_VERSION => Ok((build, *pid)),
        RecorderEvent::Hello {
            protocol, build, ..
        } => Err(HandshakeError::ProtocolMismatch {
            ours: IPC_PROTOCOL_VERSION,
            theirs: *protocol,
            build: build.clone(),
        }),
        _ => Err(HandshakeError::MissingHello),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handshake() {
        let hello = |protocol| RecorderEvent::Hello {
            protocol,
            build: "csl-recorder/0.1.0".into(),
            pid: 42,
        };
        assert_eq!(
            check_hello(&hello(IPC_PROTOCOL_VERSION)),
            Ok(("csl-recorder/0.1.0", 42))
        );
        assert!(matches!(
            check_hello(&hello(IPC_PROTOCOL_VERSION + 1)),
            Err(HandshakeError::ProtocolMismatch { .. })
        ));
        assert_eq!(
            check_hello(&RecorderEvent::Pong { request_id: 1 }),
            Err(HandshakeError::MissingHello)
        );
        let json = serde_json::to_string(&hello(1)).unwrap();
        assert_eq!(
            json,
            r#"{"type":"hello","protocol":1,"build":"csl-recorder/0.1.0","pid":42}"#
        );
    }

    #[test]
    fn save_clip_request_validation_and_status_compat() {
        let mut r = SaveClipRequest {
            clip_id: ClipId::new(),
            start_us: 10,
            end_us: 10,
            output_path: "C:\\x.mp4".into(),
        };
        assert!(r.validate().is_err());
        r.end_us = 11;
        assert!(r.validate().is_ok());
        // A status frame from an older recorder (no `audio`) and with a NaN-derived null.
        let st: RecorderStatus =
            serde_json::from_str(r#"{"state":"buffering","fps_actual":null}"#).unwrap();
        assert_eq!(st.fps_actual, 0.0);
        assert!(st.audio.is_empty());
        let st = RecorderStatus {
            fps_actual: f32::NAN,
            audio: vec![AudioSourceStatus {
                role: AudioRole::Microphone,
                level_db: f32::NEG_INFINITY,
                peak_db: -3.0,
                drift_ppm: f32::NAN,
                connected: true,
            }],
            ..RecorderStatus::default()
        };
        let back: RecorderStatus =
            serde_json::from_str(&serde_json::to_string(&st).unwrap()).unwrap();
        assert_eq!(back.fps_actual, 0.0);
        assert_eq!(back.audio[0].level_db, crate::float::DB_FLOOR);
        assert_eq!(back.audio[0].drift_ppm, 0.0);
        assert_eq!(back.game_audio_mode, None);
    }

    /// P-H4 (T2.32): the encode latency histogram is additive, omitted when `None`, and its
    /// fields are tolerant of a partial object.
    #[test]
    fn encode_latency_histogram_is_additive() {
        let st = RecorderStatus::default();
        let json = serde_json::to_value(&st).unwrap();
        assert!(json.get("encode_latency_histogram").is_none());
        let old: RecorderStatus = serde_json::from_str(r#"{"state":"buffering"}"#).unwrap();
        assert_eq!(old.encode_latency_histogram, None);

        let h = LatencyHistogram {
            p50_us: 2_100,
            p95_us: 3_800,
            p99_us: 5_200,
            max_us: 9_750,
            samples: 2_398,
        };
        assert!(h.is_consistent());
        let st = RecorderStatus {
            state: RecorderState::Buffering,
            encode_latency_us: 2_400,
            encode_latency_histogram: Some(h),
            ..RecorderStatus::default()
        };
        let v = serde_json::to_value(&st).unwrap();
        assert_eq!(
            v["encode_latency_histogram"],
            serde_json::json!({
                "p50_us": 2100, "p95_us": 3800, "p99_us": 5200, "max_us": 9750, "samples": 2398
            })
        );
        assert_eq!(serde_json::from_value::<RecorderStatus>(v).unwrap(), st);
        // Partial object: missing fields default (and then fail the consistency check).
        let partial: LatencyHistogram = serde_json::from_str(r#"{"p50_us":5}"#).unwrap();
        assert!(!partial.is_consistent());
        assert!(
            !LatencyHistogram {
                p95_us: 1,
                p99_us: 0,
                max_us: 2,
                samples: 1,
                ..LatencyHistogram::default()
            }
            .is_consistent()
        );
    }

    /// SEC-301: the Game capture mode is additive (absent = `None`), and a newer recorder's
    /// unknown mode reads as `Unknown` instead of failing the whole status frame.
    #[test]
    fn game_audio_mode_wire_and_compat() {
        for (mode, wire) in [
            (GameAudioMode::ProcessLoopback, "process_loopback"),
            (GameAudioMode::SystemLoopback, "system_loopback"),
            (GameAudioMode::Unavailable, "unavailable"),
        ] {
            assert_eq!(serde_json::to_value(mode).unwrap(), wire);
            let st = RecorderStatus {
                game_audio_mode: Some(mode),
                ..RecorderStatus::default()
            };
            let back: RecorderStatus =
                serde_json::from_str(&serde_json::to_string(&st).unwrap()).unwrap();
            assert_eq!(back, st);
        }
        let st: RecorderStatus = serde_json::from_str(r#"{"state":"idle"}"#).unwrap();
        assert_eq!(st.game_audio_mode, None);
        let st: RecorderStatus =
            serde_json::from_str(r#"{"state":"buffering","game_audio_mode":"virtual_cable"}"#)
                .unwrap();
        assert_eq!(st.game_audio_mode, Some(GameAudioMode::Unknown));
    }
}
