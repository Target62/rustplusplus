//! Consumer side of the audio interface agreed with the audio engine (Agent 03, `csl-audio`).
//!
//! `csl-audio` produces, per track, an [`AudioTrackConfig`] and a stream of
//! [`EncodedAudioFrame`]s (raw AAC-LC access units, no ADTS, timestamped on the shared capture
//! clock, see [`crate::clock`]). The types below mirror the agreed shapes field for field so
//! the P2 integration is a thin adapter implementing [`AudioFeed`] on top of `csl-audio`.

use crate::buffer::{EncodedPacket, SharedReplayBuffer};
use bytes::Bytes;
use csl_contracts::clip::AudioRole;
use csl_contracts::recorder::RecorderError;
use csl_contracts::settings::AudioSettings;
use csl_contracts::time::CaptureMicros;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

/// One encoded AAC access unit (mirror of `csl_audio::EncodedAudioFrame`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncodedAudioFrame {
    pub role: AudioRole,
    pub pts_us: CaptureMicros,
    pub duration_us: i64,
    /// Raw AAC access unit, no ADTS header.
    pub data: Vec<u8>,
}

/// Static description of one encoded audio track (mirror of `csl_audio::AudioTrackConfig`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioTrackConfig {
    pub role: AudioRole,
    pub sample_rate: u32,
    pub channels: u16,
    pub bitrate_kbps: u32,
    /// MPEG-4 AudioSpecificConfig (e.g. `[0x11, 0x90]` for AAC-LC 48 kHz stereo).
    pub audio_specific_config: Vec<u8>,
}

/// Replay-buffer track id of an audio role. The MP4 track order (video, Mix, Game, Voice,
/// Microphone) follows the same order.
pub fn track_id_for_role(role: AudioRole) -> u32 {
    match role {
        AudioRole::Mix => 1,
        AudioRole::Game => 2,
        AudioRole::Voice => 3,
        AudioRole::Microphone => 4,
    }
}

pub fn role_for_track_id(track: u32) -> Option<AudioRole> {
    Some(match track {
        1 => AudioRole::Mix,
        2 => AudioRole::Game,
        3 => AudioRole::Voice,
        4 => AudioRole::Microphone,
        _ => return None,
    })
}

/// Where an [`AudioFeed`] delivers frames. Cheap to clone and `Send`; pushing takes the
/// replay-buffer lock for one O(1) insertion.
#[derive(Debug, Clone)]
pub struct AudioSink {
    buffer: SharedReplayBuffer,
    rejected: Arc<AtomicU64>,
}

impl AudioSink {
    pub fn new(buffer: SharedReplayBuffer) -> Self {
        Self {
            buffer,
            rejected: Arc::new(AtomicU64::new(0)),
        }
    }

    /// Store one frame in the replay buffer. Frames that are not strictly after the previous
    /// frame of the same track are counted and discarded (they cannot be muxed).
    pub fn push(&self, frame: EncodedAudioFrame) {
        let pkt = EncodedPacket {
            track: track_id_for_role(frame.role),
            pts_us: frame.pts_us,
            dts_us: frame.pts_us,
            duration_us: frame.duration_us,
            keyframe: true,
            data: Bytes::from(frame.data),
        };
        if let Err(e) = self.buffer.push(pkt) {
            let n = self.rejected.fetch_add(1, Ordering::Relaxed);
            if n.is_multiple_of(1000) {
                tracing::warn!(error = %e, rejected = n + 1, "audio frame rejected");
            }
        }
    }

    /// Number of frames rejected so far.
    pub fn rejected(&self) -> u64 {
        self.rejected.load(Ordering::Relaxed)
    }
}

/// An audio producer (implemented by the `csl-audio` adapter in P2).
///
/// `start` begins capture/encoding and returns the configuration of every track it will
/// produce; frames are then pushed into `sink` from the feed's own threads until `stop`.
pub trait AudioFeed: Send {
    fn start(
        &mut self,
        settings: &AudioSettings,
        sink: AudioSink,
    ) -> Result<Vec<AudioTrackConfig>, RecorderError>;
    fn stop(&mut self);
}
