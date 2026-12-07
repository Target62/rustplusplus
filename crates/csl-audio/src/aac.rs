//! AAC encoding abstraction, `AudioSpecificConfig` generation and frame timing.
//!
//! ## Timestamp contract (consumed by the muxer, Agent 02)
//! AAC-LC works on 1024-sample frames. Every encoder has a fixed *encoder delay*
//! ("priming"): the first `priming` samples a decoder outputs do not correspond to input
//! audio. [`TrackEncoder`] stamps access unit `k` with
//!
//! ```text
//! pts_us(k)      = capture time of timeline sample (k·1024 − priming)
//! duration_us(k) = pts_us(k + 1) − pts_us(k)        (21 333 or 21 334 µs at 48 kHz)
//! ```
//!
//! i.e. **`pts_us` is the capture time of the first PCM sample the access unit decodes to,
//! with priming already accounted for**. Consequences for the MP4 muxer:
//! * Place AUs back to back in the `mp4a` track (constant 1024 ticks at timescale
//!   `sample_rate`); the decode/presentation time of AU `k` is `pts_us(k)`.
//! * When a clip starts at capture time `T` and the first written AU starts at
//!   `pts_us(j) ≤ T`, write an edit list (`elst`) entry with
//!   `media_time = round((T − pts_us(j)) · sample_rate / 1e6)` so players skip the lead-in.
//! * The first AU after a cut lacks its MDCT overlap partner and decodes to a ramp; start one
//!   AU earlier than needed (≥ 1024 samples of pre-roll, also the iTunes/Apple convention) and
//!   let the edit list trim it. Optionally signal it with an `sgpd`/`sbgp` `roll` group with
//!   `roll_distance = −1`.
//! * At session start AU 0 has `pts_us = epoch − priming/48000 s`, before the first video frame.

use crate::clock::timeline_to_us;
use crate::error::{AudioError, Result};
use crate::sources::SourceSet;
use csl_contracts::clip::AudioRole;

/// Samples per channel in one AAC-LC access unit.
pub const AAC_FRAME_SAMPLES: usize = 1024;

/// MPEG-4 audio sampling frequency table (ISO/IEC 14496-3 §1.6.3.4).
const SAMPLING_FREQUENCIES: [u32; 13] = [
    96_000, 88_200, 64_000, 48_000, 44_100, 32_000, 24_000, 22_050, 16_000, 12_000, 11_025, 8_000,
    7_350,
];

/// MPEG-4 Audio Object Type for AAC Low Complexity.
pub const AOT_AAC_LC: u8 = 2;

/// Build the 2-byte `AudioSpecificConfig` for AAC-LC (ISO/IEC 14496-3 §1.6.2.1).
///
/// Layout: `audioObjectType`(5) `samplingFrequencyIndex`(4) `channelConfiguration`(4)
/// `GASpecificConfig { frameLengthFlag=0 (1024), dependsOnCoreCoder=0, extensionFlag=0 }`(3).
/// 48 kHz stereo → `[0x11, 0x90]`.
pub fn audio_specific_config(sample_rate: u32, channels: u16) -> Result<Vec<u8>> {
    let freq_index = SAMPLING_FREQUENCIES
        .iter()
        .position(|f| *f == sample_rate)
        .ok_or_else(|| {
            AudioError::InvalidConfig(format!("AAC does not support {sample_rate} Hz"))
        })? as u16;
    if !(1..=2).contains(&channels) {
        return Err(AudioError::InvalidConfig(format!(
            "AAC-LC track with {channels} channels is not supported (1 or 2)"
        )));
    }
    let bits: u16 = ((AOT_AAC_LC as u16) << 11) | (freq_index << 7) | (channels << 3);
    Ok(bits.to_be_bytes().to_vec())
}

/// Parsed fields of an AAC `AudioSpecificConfig`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AscInfo {
    pub object_type: u8,
    pub sample_rate: u32,
    pub channels: u8,
    pub frame_length: u16,
}

/// Parse a (non-explicit-frequency, GA) `AudioSpecificConfig`.
pub fn parse_audio_specific_config(asc: &[u8]) -> Result<AscInfo> {
    if asc.len() < 2 {
        return Err(AudioError::InvalidConfig("ASC shorter than 2 bytes".into()));
    }
    let bits = u16::from_be_bytes([asc[0], asc[1]]);
    let object_type = (bits >> 11) as u8;
    let freq_index = ((bits >> 7) & 0xF) as usize;
    let channels = ((bits >> 3) & 0xF) as u8;
    let frame_length_flag = (bits >> 2) & 1;
    let sample_rate = *SAMPLING_FREQUENCIES.get(freq_index).ok_or_else(|| {
        AudioError::InvalidConfig(format!("unsupported sampling frequency index {freq_index}"))
    })?;
    Ok(AscInfo {
        object_type,
        sample_rate,
        channels,
        frame_length: if frame_length_flag == 1 { 960 } else { 1024 },
    })
}

/// Build a 7-byte ADTS header (no CRC) for one raw AU. Only used for debugging dumps and
/// test validation with ffprobe; MP4 tracks carry raw AUs + the ASC instead.
pub fn adts_header(asc: &AscInfo, payload_len: usize) -> Result<[u8; 7]> {
    let freq_index = SAMPLING_FREQUENCIES
        .iter()
        .position(|f| *f == asc.sample_rate)
        .ok_or_else(|| AudioError::InvalidConfig("bad sample rate".into()))?
        as u8;
    let len = payload_len + 7;
    if len >= 1 << 13 {
        return Err(AudioError::InvalidConfig("AU too large for ADTS".into()));
    }
    let profile = asc.object_type - 1;
    Ok([
        0xFF,
        0xF1, // sync, MPEG-4, layer 0, no CRC
        (profile << 6) | (freq_index << 2) | (asc.channels >> 2),
        ((asc.channels & 3) << 6) | ((len >> 11) as u8 & 0x3),
        ((len >> 3) & 0xFF) as u8,
        (((len & 7) as u8) << 5) | 0x1F,
        0xFC, // buffer fullness 0x7FF (VBR), 1 raw data block
    ])
}

/// Static description of an encoder instance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AacEncoderInfo {
    pub sample_rate: u32,
    pub channels: u16,
    pub bitrate_kbps: u32,
    /// Encoder delay in samples (see the module docs).
    pub priming_samples: u32,
    pub audio_specific_config: Vec<u8>,
    /// Human readable implementation name (e.g. "Microsoft AAC Encoder MFT").
    pub name: String,
}

/// An AAC-LC encoder working on 1024-frame blocks of interleaved `f32`.
pub trait AacEncoder: Send {
    fn info(&self) -> &AacEncoderInfo;

    /// Encode exactly [`AAC_FRAME_SAMPLES`] interleaved frames. Encoded access units (raw,
    /// no ADTS) produced so far are appended to `out` in order. Encoders may buffer, but must
    /// emit exactly one AU per input block in total (after [`AacEncoder::flush`]).
    fn encode(&mut self, pcm: &[f32], out: &mut Vec<Vec<u8>>) -> Result<()>;

    /// Drain buffered access units at end of stream.
    fn flush(&mut self, out: &mut Vec<Vec<u8>>) -> Result<()>;
}

/// Creates one encoder per output track.
pub trait AacEncoderFactory: Send {
    fn create(
        &self,
        role: AudioRole,
        sample_rate: u32,
        channels: u16,
        bitrate_kbps: u32,
    ) -> Result<Box<dyn AacEncoder>>;
}

/// An encoded AAC access unit on the capture clock (agreed interface with Agent 02).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncodedAudioFrame {
    pub role: AudioRole,
    /// Capture time of the first decoded PCM sample of this AU (priming accounted for).
    pub pts_us: i64,
    pub duration_us: i64,
    /// Raw AAC access unit, no ADTS header.
    pub data: Vec<u8>,
    /// Capture sources whose audio this AU may carry (ADR-0013, SEC-201): the track's own role
    /// for a separate track; for the Mix every source mixed into any block this AU can
    /// contain (conservative over the encoder delay and MDCT overlap).
    pub sources: SourceSet,
}

/// Static configuration of one output track (agreed interface with Agent 02).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioTrackConfig {
    pub role: AudioRole,
    pub sample_rate: u32,
    pub channels: u16,
    pub bitrate_kbps: u32,
    /// AAC `AudioSpecificConfig` for the `esds` box.
    pub audio_specific_config: Vec<u8>,
    /// Encoder delay in samples, as reported by the encoder ([`AacEncoderInfo`]). Already
    /// folded into every frame's `pts_us`; the muxer uses it as the minimum edit-list
    /// `media_time` at the start of a stream so the priming samples are never presented.
    pub priming_samples: u32,
}

/// Wraps an [`AacEncoder`] and assigns capture-clock timestamps to its output.
pub struct TrackEncoder {
    role: AudioRole,
    encoder: Box<dyn AacEncoder>,
    epoch_us: i64,
    /// Timeline index of the first sample fed to the encoder.
    start_index: i64,
    /// Number of AUs emitted so far.
    emitted: i64,
    scratch: Vec<Vec<u8>>,
    /// Stamped on every emitted frame; see [`TrackEncoder::set_sources`].
    sources: SourceSet,
}

impl TrackEncoder {
    pub fn new(
        role: AudioRole,
        encoder: Box<dyn AacEncoder>,
        epoch_us: i64,
        start_index: i64,
    ) -> Self {
        Self {
            role,
            encoder,
            epoch_us,
            start_index,
            emitted: 0,
            scratch: Vec::new(),
            sources: SourceSet::only(role),
        }
    }

    /// Sources stamped on the frames emitted from now on (default: the track's own role; the
    /// engine sets the Mix track's before every block).
    pub fn set_sources(&mut self, sources: SourceSet) {
        self.sources = sources;
    }

    pub fn role(&self) -> AudioRole {
        self.role
    }

    pub fn info(&self) -> &AacEncoderInfo {
        self.encoder.info()
    }

    pub fn track_config(&self) -> AudioTrackConfig {
        let info = self.encoder.info();
        AudioTrackConfig {
            role: self.role,
            sample_rate: info.sample_rate,
            channels: info.channels,
            bitrate_kbps: info.bitrate_kbps,
            audio_specific_config: info.audio_specific_config.clone(),
            priming_samples: info.priming_samples,
        }
    }

    pub fn encode(&mut self, pcm: &[f32], out: &mut Vec<EncodedAudioFrame>) -> Result<()> {
        self.scratch.clear();
        self.encoder.encode(pcm, &mut self.scratch)?;
        self.stamp(out);
        Ok(())
    }

    pub fn flush(&mut self, out: &mut Vec<EncodedAudioFrame>) -> Result<()> {
        self.scratch.clear();
        self.encoder.flush(&mut self.scratch)?;
        self.stamp(out);
        Ok(())
    }

    fn stamp(&mut self, out: &mut Vec<EncodedAudioFrame>) {
        let info = self.encoder.info();
        let rate = info.sample_rate;
        let priming = info.priming_samples as i64;
        for data in self.scratch.drain(..) {
            let first = self.start_index + self.emitted * AAC_FRAME_SAMPLES as i64 - priming;
            let pts_us = timeline_to_us(self.epoch_us, first, rate);
            let end = timeline_to_us(self.epoch_us, first + AAC_FRAME_SAMPLES as i64, rate);
            out.push(EncodedAudioFrame {
                role: self.role,
                pts_us,
                duration_us: end - pts_us,
                data,
                sources: self.sources,
            });
            self.emitted += 1;
        }
    }
}

/// Test-only "encoder": stores raw little-endian `f32` PCM instead of AAC, with a
/// configurable artificial delay that mimics AAC priming. Lets the whole pipeline (sync →
/// mix → encode → timestamps) be verified sample-accurately on Linux.
#[cfg(test)]
pub mod testing {
    use super::*;

    pub struct PcmTestEncoder {
        info: AacEncoderInfo,
        /// Delay line (interleaved) holding `priming` frames.
        delay: std::collections::VecDeque<f32>,
        /// Emit AUs one block late to exercise encoder buffering.
        buffered: Option<Vec<u8>>,
    }

    impl PcmTestEncoder {
        pub fn new(sample_rate: u32, priming: u32) -> Self {
            Self {
                info: AacEncoderInfo {
                    sample_rate,
                    channels: 2,
                    bitrate_kbps: 0,
                    priming_samples: priming,
                    audio_specific_config: audio_specific_config(48_000, 2).unwrap_or_default(),
                    name: "PCM test encoder".into(),
                },
                delay: std::iter::repeat_n(0.0, priming as usize * 2).collect(),
                buffered: None,
            }
        }

        pub fn decode(au: &[u8]) -> Vec<f32> {
            au.chunks_exact(4)
                .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
                .collect()
        }
    }

    impl AacEncoder for PcmTestEncoder {
        fn info(&self) -> &AacEncoderInfo {
            &self.info
        }

        fn encode(&mut self, pcm: &[f32], out: &mut Vec<Vec<u8>>) -> Result<()> {
            assert_eq!(pcm.len(), AAC_FRAME_SAMPLES * 2);
            self.delay.extend(pcm.iter().copied());
            let frame: Vec<u8> = self
                .delay
                .drain(..AAC_FRAME_SAMPLES * 2)
                .flat_map(f32::to_le_bytes)
                .collect();
            if let Some(prev) = self.buffered.replace(frame) {
                out.push(prev);
            }
            Ok(())
        }

        fn flush(&mut self, out: &mut Vec<Vec<u8>>) -> Result<()> {
            if let Some(prev) = self.buffered.take() {
                out.push(prev);
            }
            Ok(())
        }
    }

    pub struct PcmTestEncoderFactory {
        pub priming: u32,
    }

    impl AacEncoderFactory for PcmTestEncoderFactory {
        fn create(
            &self,
            _role: AudioRole,
            sample_rate: u32,
            _channels: u16,
            _bitrate_kbps: u32,
        ) -> Result<Box<dyn AacEncoder>> {
            Ok(Box::new(PcmTestEncoder::new(sample_rate, self.priming)))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testing::PcmTestEncoder;
    use super::*;

    #[test]
    fn asc_for_common_configs() {
        assert_eq!(audio_specific_config(48_000, 2).unwrap(), [0x11, 0x90]);
        assert_eq!(audio_specific_config(44_100, 2).unwrap(), [0x12, 0x10]);
        assert_eq!(audio_specific_config(48_000, 1).unwrap(), [0x11, 0x88]);
        assert!(audio_specific_config(47_000, 2).is_err());
        assert!(audio_specific_config(48_000, 6).is_err());
        let info = parse_audio_specific_config(&[0x11, 0x90]).unwrap();
        assert_eq!(
            info,
            AscInfo {
                object_type: 2,
                sample_rate: 48_000,
                channels: 2,
                frame_length: 1024
            }
        );
        for rate in SAMPLING_FREQUENCIES {
            let asc = audio_specific_config(rate, 2).unwrap();
            assert_eq!(parse_audio_specific_config(&asc).unwrap().sample_rate, rate);
        }
    }

    #[test]
    fn adts_header_fields() {
        let info = parse_audio_specific_config(&[0x11, 0x90]).unwrap();
        let h = adts_header(&info, 100).unwrap();
        assert_eq!(&h[..2], &[0xFF, 0xF1]);
        assert_eq!(h[2] >> 6, 1, "profile LC = 1");
        assert_eq!((h[2] >> 2) & 0xF, 3, "48 kHz index");
        let len = (((h[3] & 3) as usize) << 11) | ((h[4] as usize) << 3) | ((h[5] >> 5) as usize);
        assert_eq!(len, 107);
    }

    /// Cross-check our ASC against FFmpeg's AAC encoder (skipped when ffmpeg is absent).
    #[test]
    fn asc_matches_ffmpeg_extradata() {
        let dir = std::env::temp_dir().join(format!("csl-audio-asc-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let mp4 = dir.join("t.mp4");
        let status = std::process::Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "sine=f=440:r=48000:d=0.2",
            ])
            .args(["-ac", "2", "-c:a", "aac", "-b:a", "160k"])
            .arg(&mp4)
            .status();
        let Ok(status) = status else {
            eprintln!("ffmpeg not available; skipping");
            return;
        };
        assert!(status.success());
        let out = std::process::Command::new("ffprobe")
            .args([
                "-v",
                "error",
                "-show_streams",
                "-show_data",
                "-select_streams",
                "a:0",
            ])
            .arg(&mp4)
            .output()
            .expect("ffprobe runs");
        let text = String::from_utf8_lossy(&out.stdout).to_string();
        let _ = std::fs::remove_dir_all(&dir);
        // extradata is printed as a hexdump: "00000000: 1190 56e5 00   ..V.."
        let line = text
            .lines()
            .skip_while(|l| !l.starts_with("extradata="))
            .nth(1)
            .unwrap_or_default();
        let hex: String = line
            .split(':')
            .nth(1)
            .unwrap_or_default()
            .split_whitespace()
            .take(1)
            .collect();
        assert!(hex.starts_with("1190"), "ffmpeg ASC {hex:?} in\n{text}");
    }

    #[test]
    fn track_encoder_timestamps_account_for_priming_and_buffering() {
        let epoch = 10_000_000;
        let enc = PcmTestEncoder::new(48_000, 2112);
        let mut te = TrackEncoder::new(AudioRole::Mix, Box::new(enc), epoch, 0);
        let mut out = Vec::new();
        let block = vec![0.0f32; AAC_FRAME_SAMPLES * 2];
        for _ in 0..100 {
            te.encode(&block, &mut out).unwrap();
        }
        assert_eq!(out.len(), 99, "test encoder buffers one AU");
        te.flush(&mut out).unwrap();
        assert_eq!(out.len(), 100);
        assert_eq!(out[0].pts_us, epoch - 44_000);
        for w in out.windows(2) {
            assert_eq!(w[0].pts_us + w[0].duration_us, w[1].pts_us);
        }
        let total: i64 = out.iter().map(|f| f.duration_us).sum();
        assert_eq!(total, timeline_to_us(0, 100 * 1024, 48_000));
        assert_eq!(te.track_config().audio_specific_config, vec![0x11, 0x90]);
        assert_eq!(te.track_config().priming_samples, 2112);
    }
}
