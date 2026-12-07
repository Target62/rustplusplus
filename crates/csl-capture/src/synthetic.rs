//! **DEV/TEST ONLY — not real capture.** A backend that replays a pre-encoded H.264/HEVC
//! elementary stream (and optionally an AAC stream) in real time, as if it were captured and
//! encoded live. It exists so the engine, IPC and the desktop integration can be exercised on
//! Linux CI. Compiled only for tests or with the `dev-synthetic` feature, which release
//! builds never enable.
//!
//! The source stream must not use B-frames (presentation order = decode order) and must
//! start with a keyframe; generate one with e.g.
//! `ffmpeg -f lavfi -i testsrc2=size=1280x720:rate=60 -t 4 -c:v libx264 -bf 0 -g 60 -f h264 v.h264`.

use crate::audio::{AudioFeed, AudioSink, AudioTrackConfig, EncodedAudioFrame};
use crate::buffer::{EncodedPacket, VIDEO_TRACK};
use crate::clock;
use crate::engine::{
    CaptureEvent, CaptureInfo, CaptureSource, CapturedFrame, MediaBackend, PipelineError,
    VideoEncoder,
};
use crate::mux::{MuxError, VideoCodecConfig, aac, nal};
use bytes::Bytes;
use csl_audio::SourceSet;
use csl_contracts::clip::{AudioRole, VideoCodec};
use csl_contracts::recorder::{RecorderError, RecorderErrorCode};
use csl_contracts::settings::{AudioSettings, VideoSettings};
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// A pre-encoded video stream split into access units.
#[derive(Debug)]
pub struct SyntheticVideo {
    pub config: VideoCodecConfig,
    aus: Vec<Bytes>,
    keyframe: Vec<bool>,
    /// Rate at which "captured" frames are produced.
    pub source_fps: u32,
}

impl SyntheticVideo {
    /// Split an Annex-B stream (no B-frames, starting with a keyframe).
    pub fn from_annex_b(codec: VideoCodec, data: &[u8], source_fps: u32) -> Result<Self, MuxError> {
        let aus: Vec<Bytes> = nal::split_access_units(codec, data)
            .into_iter()
            .map(Bytes::from)
            .collect();
        let keyframe: Vec<bool> = aus.iter().map(|a| nal::is_keyframe(codec, a)).collect();
        if !keyframe.first().copied().unwrap_or(false) {
            return Err(MuxError::InvalidBitstream(
                "synthetic stream must start with a keyframe".into(),
            ));
        }
        let config = VideoCodecConfig::from_annex_b(codec, &aus[0])?;
        Ok(Self {
            config,
            aus,
            keyframe,
            source_fps: source_fps.max(1),
        })
    }
}

/// A pre-encoded AAC stream (raw access units).
#[derive(Debug, Clone)]
pub struct SyntheticAudio {
    pub sample_rate: u32,
    pub channels: u16,
    aus: Vec<Bytes>,
}

impl SyntheticAudio {
    /// Parse an ADTS stream (AAC-LC).
    pub fn from_adts(data: &[u8]) -> Result<Self, MuxError> {
        let frames = aac::parse_adts(data)?;
        let first = frames
            .first()
            .ok_or_else(|| MuxError::InvalidAudioConfig("empty ADTS stream".into()))?;
        Ok(Self {
            sample_rate: first.sample_rate,
            channels: u16::from(first.channel_config.max(1)),
            aus: frames
                .iter()
                .map(|f| Bytes::copy_from_slice(f.payload))
                .collect(),
        })
    }
}

/// The dev-only backend.
#[derive(Debug, Clone)]
pub struct SyntheticBackend {
    video: Arc<SyntheticVideo>,
    audio: Option<Arc<SyntheticAudio>>,
    target_present: Arc<AtomicBool>,
}

impl SyntheticBackend {
    pub fn new(video: SyntheticVideo, audio: Option<SyntheticAudio>) -> Self {
        Self {
            video: Arc::new(video),
            audio: audio.map(Arc::new),
            target_present: Arc::new(AtomicBool::new(true)),
        }
    }

    /// Switch that simulates the game window existing (`true`) or not.
    pub fn target_switch(&self) -> Arc<AtomicBool> {
        self.target_present.clone()
    }
}

pub struct SyntheticSource {
    interval: Duration,
    next_at: Instant,
    index: u64,
    present: Arc<AtomicBool>,
    size: (u32, u32),
}

impl CaptureSource for SyntheticSource {
    type Frame = u64;
    fn info(&self) -> CaptureInfo {
        CaptureInfo {
            width: self.size.0,
            height: self.size.1,
            target_process: Some("synthetic (dev only)".into()),
        }
    }
    fn next_frame(&mut self, timeout: Duration) -> Result<CaptureEvent<u64>, PipelineError> {
        if !self.present.load(Ordering::Acquire) {
            return Ok(CaptureEvent::TargetLost);
        }
        let now = Instant::now();
        if self.next_at > now {
            let wait = self.next_at - now;
            if wait > timeout {
                std::thread::sleep(timeout);
                return Ok(CaptureEvent::Timeout);
            }
            std::thread::sleep(wait);
        }
        self.next_at += self.interval;
        // Do not try to catch up after a long stall.
        if Instant::now() > self.next_at + self.interval * 4 {
            self.next_at = Instant::now() + self.interval;
        }
        self.index += 1;
        Ok(CaptureEvent::Frame(CapturedFrame {
            ts_us: clock::now_us(),
            width: self.size.0,
            height: self.size.1,
            frame: self.index,
        }))
    }
}

pub struct SyntheticEncoder {
    video: Arc<SyntheticVideo>,
    pos: usize,
    queue: VecDeque<EncodedPacket>,
}

impl VideoEncoder for SyntheticEncoder {
    type Frame = u64;
    fn describe(&self) -> String {
        "Synthetic replay (dev only)".into()
    }
    fn codec(&self) -> VideoCodec {
        self.video.config.codec
    }
    fn output_size(&self) -> (u32, u32) {
        (self.video.config.width, self.video.config.height)
    }
    fn codec_config(&self) -> Option<VideoCodecConfig> {
        Some(self.video.config.clone())
    }
    fn encode(
        &mut self,
        _frame: &u64,
        pts_us: i64,
        duration_us: i64,
        force_keyframe: bool,
    ) -> Result<(), PipelineError> {
        let v = &self.video;
        if force_keyframe && !v.keyframe[self.pos] {
            // Jump to the next IDR (decoding restarts cleanly there).
            self.pos = (self.pos..v.aus.len())
                .find(|&i| v.keyframe[i])
                .unwrap_or(0);
        }
        self.queue.push_back(EncodedPacket {
            track: VIDEO_TRACK,
            pts_us,
            dts_us: pts_us,
            duration_us,
            keyframe: v.keyframe[self.pos],
            data: v.aus[self.pos].clone(),
            sources: csl_audio::SourceSet::EMPTY,
        });
        self.pos = (self.pos + 1) % v.aus.len();
        Ok(())
    }
    fn drain(&mut self, out: &mut Vec<EncodedPacket>) -> Result<(), PipelineError> {
        out.extend(self.queue.drain(..));
        Ok(())
    }
    fn flush(&mut self, out: &mut Vec<EncodedPacket>) -> Result<(), PipelineError> {
        self.drain(out)
    }
}

/// Encoder delay of the FFmpeg-encoded ADTS streams the synthetic feed replays.
const SYNTHETIC_AAC_PRIMING: u32 = 1024;

struct SyntheticAudioFeed {
    audio: Arc<SyntheticAudio>,
    stop: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl AudioFeed for SyntheticAudioFeed {
    fn start(
        &mut self,
        settings: &AudioSettings,
        sink: AudioSink,
    ) -> Result<Vec<AudioTrackConfig>, RecorderError> {
        let mut roles = vec![AudioRole::Mix];
        if settings.separate_tracks {
            for (on, role) in [
                (settings.game.enabled, AudioRole::Game),
                (settings.voice.enabled, AudioRole::Voice),
                (settings.microphone.enabled, AudioRole::Microphone),
            ] {
                if on {
                    roles.push(role);
                }
            }
        }
        // What the real engine would mix for these settings (ADR-0013 / SEC-201 stamps).
        let mix_sources: SourceSet = csl_audio::enabled_source_roles(settings)
            .into_iter()
            .filter(|r| csl_audio::role_in_mix(*r, settings.include_voice_in_mix))
            .collect();
        let a = self.audio.clone();
        let tracks: Vec<AudioTrackConfig> = roles
            .iter()
            .map(|&role| AudioTrackConfig {
                role,
                sample_rate: a.sample_rate,
                channels: a.channels,
                bitrate_kbps: settings.bitrate_kbps,
                audio_specific_config: aac::aac_lc_asc(a.sample_rate, a.channels),
                priming_samples: SYNTHETIC_AAC_PRIMING,
            })
            .collect();
        let stop = self.stop.clone();
        stop.store(false, Ordering::Release);
        let join = std::thread::Builder::new()
            .name("csl-synthetic-audio".into())
            .spawn(move || {
                let rate = i64::from(a.sample_rate);
                let start = clock::now_us();
                // Same convention as csl-audio: AU k decodes to the samples starting at
                // timeline sample k·1024 − priming (FFmpeg-encoded ADTS has 1024 priming).
                let priming = i64::from(SYNTHETIC_AAC_PRIMING);
                let t = |k: i64| start + ((k * 1024 - priming) * 1_000_000).div_euclid(rate);
                let mut k = 0i64;
                while !stop.load(Ordering::Acquire) {
                    while t(k) <= clock::now_us() {
                        let au = &a.aus[(k as usize) % a.aus.len()];
                        for &role in &roles {
                            sink.push(EncodedAudioFrame {
                                role,
                                pts_us: t(k),
                                duration_us: t(k + 1) - t(k),
                                data: au.to_vec(),
                                sources: if role == AudioRole::Mix {
                                    mix_sources
                                } else {
                                    SourceSet::only(role)
                                },
                            });
                        }
                        k += 1;
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
            })
            .map_err(|e| RecorderError {
                code: RecorderErrorCode::Internal,
                message: e.to_string(),
                recoverable: true,
            })?;
        self.join = Some(join);
        Ok(tracks)
    }

    fn stop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

impl MediaBackend for SyntheticBackend {
    type Source = SyntheticSource;
    type Encoder = SyntheticEncoder;

    fn open_source(&self, settings: &VideoSettings) -> Result<SyntheticSource, PipelineError> {
        let _ = settings;
        if !self.target_present.load(Ordering::Acquire) {
            return Err(PipelineError::TargetUnavailable(
                "synthetic target switched off".into(),
            ));
        }
        Ok(SyntheticSource {
            interval: Duration::from_secs_f64(1.0 / f64::from(self.video.source_fps)),
            next_at: Instant::now(),
            index: 0,
            present: self.target_present.clone(),
            size: (self.video.config.width, self.video.config.height),
        })
    }

    fn open_encoder(
        &self,
        settings: &VideoSettings,
        _source: &SyntheticSource,
    ) -> Result<SyntheticEncoder, PipelineError> {
        if settings.codec != self.video.config.codec {
            return Err(PipelineError::EncoderUnavailable(format!(
                "synthetic stream is {:?}, settings ask for {:?}",
                self.video.config.codec, settings.codec
            )));
        }
        Ok(SyntheticEncoder {
            video: self.video.clone(),
            pos: 0,
            queue: VecDeque::new(),
        })
    }

    fn open_audio(&self, _video: &VideoSettings) -> Option<Box<dyn AudioFeed>> {
        let audio = self.audio.clone()?;
        Some(Box::new(SyntheticAudioFeed {
            audio,
            stop: Arc::new(AtomicBool::new(false)),
            join: None,
        }))
    }
}
