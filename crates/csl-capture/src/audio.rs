//! Consumer side of the audio interface shared with the audio engine (`csl-audio`).
//!
//! `csl-audio` produces, per track, an [`AudioTrackConfig`] and a stream of
//! [`EncodedAudioFrame`]s (raw AAC-LC access units, no ADTS, timestamped on the shared capture
//! clock, see [`crate::clock`]; `pts_us` is the capture time of the first PCM sample an AU
//! decodes to, encoder priming already applied). The recorder engine talks to any audio
//! producer through the [`AudioFeed`] trait; [`CslAudioFeed`] adapts a `csl_audio::AudioEngine`
//! (WASAPI + Media Foundation on Windows, synthetic sources in tests).
//!
//! Lifecycle (driven by the engine): `Configure`/`StartBuffer` → [`AudioFeed::start`];
//! `Configure` with only live-changeable audio settings (volumes, `include_voice_in_mix`) →
//! [`AudioFeed::update`]; every ~250 ms while running → [`AudioFeed::poll`] (errors such as
//! `AudioDeviceLost` and the per-source meters for `RecorderStatus.audio`); `StopBuffer`,
//! a restart or shutdown → [`AudioFeed::stop`]. Audio failures never stop video.

use crate::buffer::{EncodedPacket, SharedReplayBuffer};
use bytes::Bytes;
use csl_audio::AudioEngine;
use csl_contracts::clip::AudioRole;
use csl_contracts::recorder::{AudioSourceStatus, GameAudioMode, RecorderError};
use csl_contracts::settings::AudioSettings;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread::JoinHandle;

/// One encoded AAC access unit (the `csl-audio` type).
pub use csl_audio::EncodedAudioFrame;

/// Static description of one encoded audio track, incl. the encoder's priming (the
/// `csl-audio` type).
pub use csl_audio::AudioTrackConfig;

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
            sources: frame.sources,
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

/// What a running feed reports on [`AudioFeed::poll`].
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AudioFeedReport {
    /// Problems since the previous poll (e.g. `AudioDeviceLost`, recoverable: the feed keeps
    /// retrying on its own). Forwarded as `RecorderEvent::Error`.
    pub errors: Vec<RecorderError>,
    /// Meters for `RecorderStatus.audio` (Mix first, then the captured sources).
    pub sources: Vec<AudioSourceStatus>,
    /// How game audio is captured, for `RecorderStatus.game_audio_mode` (SEC-301). `None`
    /// without a Game source.
    pub game_audio_mode: Option<GameAudioMode>,
}

/// An audio producer.
///
/// `start` begins capture/encoding and returns the configuration of every track it will
/// produce, in MP4 order (Mix, then Game, Voice, Microphone for the enabled sources); frames
/// are then pushed into `sink` from the feed's own threads until `stop`.
pub trait AudioFeed: Send {
    fn start(
        &mut self,
        settings: &AudioSettings,
        sink: AudioSink,
    ) -> Result<Vec<AudioTrackConfig>, RecorderError>;

    /// Apply new settings to the running feed without restarting it. Returns `false` when the
    /// change needs a restart (different sources, tracks, devices or encoder settings) or the
    /// feed does not support live changes; the engine then restarts the feed.
    fn update(&mut self, settings: &AudioSettings) -> bool {
        let _ = settings;
        false
    }

    /// Non-blocking status poll, called about four times per second while running.
    fn poll(&mut self) -> AudioFeedReport {
        AudioFeedReport::default()
    }

    fn stop(&mut self);
}

/// Starts a configured [`AudioEngine`] (the platform backend in production, synthetic sources
/// in tests).
pub type EngineStarter = Box<dyn FnMut(&AudioSettings) -> csl_audio::Result<AudioEngine> + Send>;

/// [`AudioFeed`] on top of `csl_audio::AudioEngine`.
///
/// A dedicated pump thread blocks on the engine's frame channel and pushes every frame into
/// the replay buffer (the channel is bounded; the audio thread never blocks on us). On `stop`
/// the engine flushes its encoders, the channel disconnects and the pump exits after storing
/// the last frames.
pub struct CslAudioFeed {
    starter: EngineStarter,
    running: Option<Running>,
}

struct Running {
    engine: AudioEngine,
    settings: AudioSettings,
    pump: JoinHandle<()>,
}

impl CslAudioFeed {
    pub fn new(starter: EngineStarter) -> Self {
        Self {
            starter,
            running: None,
        }
    }

    /// The production feed: WASAPI capture (game = process tree of `game_process`, voice =
    /// `voice_process_names`, microphone endpoint) and Media Foundation AAC.
    #[cfg(windows)]
    pub fn windows(game_process: String) -> Self {
        Self::new(Box::new(move |settings: &AudioSettings| {
            AudioEngine::start_with_options(
                settings,
                csl_audio::EngineOptions {
                    game_process: game_process.clone(),
                    ..csl_audio::EngineOptions::default()
                },
            )
        }))
    }
}

impl AudioFeed for CslAudioFeed {
    fn start(
        &mut self,
        settings: &AudioSettings,
        sink: AudioSink,
    ) -> Result<Vec<AudioTrackConfig>, RecorderError> {
        self.stop();
        let mut engine = (self.starter)(settings).map_err(|e| e.to_recorder_error())?;
        let tracks = engine.track_configs().to_vec();
        let frames = engine.take_frames();
        let pump = std::thread::Builder::new()
            .name("csl-audio-pump".into())
            .spawn(move || {
                for frame in frames {
                    sink.push(frame);
                }
            })
            .map_err(|e| RecorderError {
                code: csl_contracts::recorder::RecorderErrorCode::Internal,
                message: format!("spawn audio pump: {e}"),
                recoverable: true,
            })?;
        tracing::info!(
            tracks = ?tracks.iter().map(|t| t.role).collect::<Vec<_>>(),
            priming = ?engine.priming_samples(),
            "audio feed started"
        );
        self.running = Some(Running {
            engine,
            settings: settings.clone(),
            pump,
        });
        Ok(tracks)
    }

    fn update(&mut self, settings: &AudioSettings) -> bool {
        let Some(r) = self.running.as_mut() else {
            return false;
        };
        if csl_audio::requires_restart(&r.settings, settings)
            || r.engine.set_volumes(settings).is_err()
        {
            return false;
        }
        r.settings = settings.clone();
        true
    }

    fn poll(&mut self) -> AudioFeedReport {
        match &self.running {
            Some(r) => AudioFeedReport {
                errors: r.engine.take_errors(),
                sources: r.engine.source_status(),
                game_audio_mode: r.engine.game_audio_mode(),
            },
            None => AudioFeedReport::default(),
        }
    }

    fn stop(&mut self) {
        if let Some(r) = self.running.take() {
            let stats = r.engine.stop();
            if r.pump.join().is_err() {
                tracing::error!("audio pump thread panicked");
            }
            tracing::info!(
                frames_sent = stats.frames_sent,
                frames_dropped = stats.frames_dropped,
                "audio feed stopped"
            );
        }
    }
}

impl Drop for CslAudioFeed {
    fn drop(&mut self) {
        self.stop();
    }
}
