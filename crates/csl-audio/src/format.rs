//! Sample-format model and conversion of WASAPI mix formats to interleaved stereo `f32`.
//!
//! The internal format of the whole pipeline is **interleaved stereo `f32`** (`[L, R, L, R,
//! ...]`, nominal range −1.0..=1.0). Capture backends convert every packet with a
//! [`Downmixer`] as soon as it is read from the device.
//!
//! ## Downmix coefficients
//! Multichannel layouts are folded to stereo with ITU-R BS.775 style "Lo/Ro" coefficients:
//! front L/R → 1.0, centre → 0.7071 (−3 dB) into both, side/back/top surrounds → 0.7071 into
//! their side, back/top centre → 0.5 into both, **LFE dropped** (as in BS.775 and FFmpeg's
//! default). The matrix is intentionally *not* normalised: for the common case of stereo game
//! content rendered on a 5.1/7.1 endpoint (only FL/FR carry signal) normalising would cost
//! ~7.7 dB of loudness. Peaks from dense surround mixes are caught by the soft limiter at the
//! end of the mix chain (see `mixer`). Mono sources are copied to both channels at unity gain.

use crate::error::{AudioError, Result};

/// Sample encodings that WASAPI shared-mode / loopback streams can deliver.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SampleFormat {
    /// Unsigned 8-bit PCM (offset binary).
    U8,
    /// Signed 16-bit little-endian PCM.
    I16,
    /// Signed 24-bit little-endian PCM packed in 3 bytes.
    I24Packed,
    /// 24 valid bits in a 32-bit little-endian container, MSB-aligned
    /// (`wBitsPerSample = 32`, `wValidBitsPerSample = 24`).
    I24In32,
    /// Signed 32-bit little-endian PCM.
    I32,
    /// IEEE float 32-bit little-endian (the usual WASAPI mix format).
    F32,
    /// IEEE float 64-bit little-endian.
    F64,
}

impl SampleFormat {
    pub fn bytes_per_sample(self) -> usize {
        match self {
            SampleFormat::U8 => 1,
            SampleFormat::I16 => 2,
            SampleFormat::I24Packed => 3,
            SampleFormat::I24In32 | SampleFormat::I32 | SampleFormat::F32 => 4,
            SampleFormat::F64 => 8,
        }
    }

    /// Derive the sample format from `WAVEFORMATEX(TENSIBLE)` fields.
    pub fn from_wave_fields(is_float: bool, bits_per_sample: u16, valid_bits: u16) -> Result<Self> {
        let valid = if valid_bits == 0 {
            bits_per_sample
        } else {
            valid_bits
        };
        match (is_float, bits_per_sample, valid) {
            (true, 32, _) => Ok(SampleFormat::F32),
            (true, 64, _) => Ok(SampleFormat::F64),
            (false, 8, _) => Ok(SampleFormat::U8),
            (false, 16, _) => Ok(SampleFormat::I16),
            (false, 24, _) => Ok(SampleFormat::I24Packed),
            (false, 32, 24) => Ok(SampleFormat::I24In32),
            (false, 32, _) => Ok(SampleFormat::I32),
            _ => Err(AudioError::UnsupportedFormat(format!(
                "float={is_float} bits={bits_per_sample} valid={valid_bits}"
            ))),
        }
    }
}

/// `WAVEFORMATEXTENSIBLE::dwChannelMask` speaker bits (ksmedia.h).
pub mod speaker {
    pub const FRONT_LEFT: u32 = 0x1;
    pub const FRONT_RIGHT: u32 = 0x2;
    pub const FRONT_CENTER: u32 = 0x4;
    pub const LOW_FREQUENCY: u32 = 0x8;
    pub const BACK_LEFT: u32 = 0x10;
    pub const BACK_RIGHT: u32 = 0x20;
    pub const FRONT_LEFT_OF_CENTER: u32 = 0x40;
    pub const FRONT_RIGHT_OF_CENTER: u32 = 0x80;
    pub const BACK_CENTER: u32 = 0x100;
    pub const SIDE_LEFT: u32 = 0x200;
    pub const SIDE_RIGHT: u32 = 0x400;
    pub const TOP_CENTER: u32 = 0x800;
    pub const TOP_FRONT_LEFT: u32 = 0x1000;
    pub const TOP_FRONT_CENTER: u32 = 0x2000;
    pub const TOP_FRONT_RIGHT: u32 = 0x4000;
    pub const TOP_BACK_LEFT: u32 = 0x8000;
    pub const TOP_BACK_CENTER: u32 = 0x10000;
    pub const TOP_BACK_RIGHT: u32 = 0x20000;

    pub const MONO: u32 = FRONT_CENTER;
    pub const STEREO: u32 = FRONT_LEFT | FRONT_RIGHT;
    pub const SURROUND_2_1: u32 = STEREO | LOW_FREQUENCY;
    pub const QUAD: u32 = STEREO | BACK_LEFT | BACK_RIGHT;
    pub const SURROUND_5_0: u32 = STEREO | FRONT_CENTER | BACK_LEFT | BACK_RIGHT;
    /// `KSAUDIO_SPEAKER_5POINT1` (back speakers).
    pub const SURROUND_5_1: u32 = SURROUND_5_0 | LOW_FREQUENCY;
    /// `KSAUDIO_SPEAKER_5POINT1_SURROUND` (side speakers).
    pub const SURROUND_5_1_SIDE: u32 =
        STEREO | FRONT_CENTER | LOW_FREQUENCY | SIDE_LEFT | SIDE_RIGHT;
    /// `KSAUDIO_SPEAKER_7POINT1_SURROUND`.
    pub const SURROUND_7_1: u32 = SURROUND_5_1 | SIDE_LEFT | SIDE_RIGHT;
}

/// −3 dB.
const M3DB: f32 = std::f32::consts::FRAC_1_SQRT_2;

/// Stereo fold-down gains `[to_left, to_right]` for a single speaker position bit.
fn speaker_gains(bit: u32) -> [f32; 2] {
    use speaker::*;
    match bit {
        FRONT_LEFT | FRONT_LEFT_OF_CENTER => [1.0, 0.0],
        FRONT_RIGHT | FRONT_RIGHT_OF_CENTER => [0.0, 1.0],
        FRONT_CENTER => [M3DB, M3DB],
        LOW_FREQUENCY => [0.0, 0.0],
        BACK_LEFT | SIDE_LEFT | TOP_FRONT_LEFT | TOP_BACK_LEFT => [M3DB, 0.0],
        BACK_RIGHT | SIDE_RIGHT | TOP_FRONT_RIGHT | TOP_BACK_RIGHT => [0.0, M3DB],
        BACK_CENTER | TOP_CENTER | TOP_FRONT_CENTER | TOP_BACK_CENTER => [0.5, 0.5],
        // Unknown / reserved positions: fold into both sides at −6 dB.
        _ => [0.5, 0.5],
    }
}

/// Default channel mask used when a stream reports none (`dwChannelMask == 0`, plain
/// `WAVEFORMATEX`) or a mask that does not describe all channels.
pub fn default_channel_mask(channels: u16) -> u32 {
    use speaker::*;
    match channels {
        1 => MONO,
        2 => STEREO,
        3 => SURROUND_2_1,
        4 => QUAD,
        5 => SURROUND_5_0,
        6 => SURROUND_5_1,
        8 => SURROUND_7_1,
        _ => 0,
    }
}

/// Description of a capture stream's native format.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct InputFormat {
    pub sample_rate: u32,
    pub channels: u16,
    pub sample_format: SampleFormat,
    /// `dwChannelMask`; 0 = unknown (a default layout is assumed).
    pub channel_mask: u32,
}

impl InputFormat {
    /// The pipeline's internal format at a given rate (stereo f32).
    pub fn stereo_f32(sample_rate: u32) -> Self {
        Self {
            sample_rate,
            channels: 2,
            sample_format: SampleFormat::F32,
            channel_mask: speaker::STEREO,
        }
    }

    pub fn bytes_per_frame(&self) -> usize {
        self.channels as usize * self.sample_format.bytes_per_sample()
    }
}

/// Converts packets of a given [`InputFormat`] to interleaved stereo `f32`.
#[derive(Debug, Clone)]
pub struct Downmixer {
    format: InputFormat,
    /// Per input channel `[to_left, to_right]`.
    matrix: Vec<[f32; 2]>,
    passthrough_stereo: bool,
}

impl Downmixer {
    pub fn new(format: InputFormat) -> Result<Self> {
        if format.channels == 0 || format.channels > 32 {
            return Err(AudioError::UnsupportedFormat(format!(
                "{} channels",
                format.channels
            )));
        }
        if format.sample_rate == 0 {
            return Err(AudioError::UnsupportedFormat("sample rate 0".into()));
        }
        let channels = format.channels as usize;
        let matrix = if channels == 1 {
            vec![[1.0, 1.0]]
        } else {
            let mut mask = format.channel_mask;
            if (mask.count_ones() as usize) < channels {
                mask = default_channel_mask(format.channels);
            }
            let mut m = Vec::with_capacity(channels);
            let mut bits = (0..32).map(|b| 1u32 << b).filter(|b| mask & b != 0);
            for _ in 0..channels {
                // Channels beyond the described positions are folded in at −6 dB.
                m.push(bits.next().map(speaker_gains).unwrap_or([0.5, 0.5]));
            }
            m
        };
        let passthrough_stereo = channels == 2 && matrix == [[1.0, 0.0], [0.0, 1.0]];
        Ok(Self {
            format,
            matrix,
            passthrough_stereo,
        })
    }

    pub fn format(&self) -> &InputFormat {
        &self.format
    }

    /// Number of complete frames contained in `bytes`.
    pub fn frames_in(&self, bytes: usize) -> usize {
        bytes / self.format.bytes_per_frame()
    }

    /// Append the stereo conversion of `data` (whole frames; a trailing partial frame is
    /// ignored) to `out`. Returns the number of frames converted.
    pub fn convert(&self, data: &[u8], out: &mut Vec<f32>) -> usize {
        let frames = self.frames_in(data.len());
        out.reserve(frames * 2);
        let bpf = self.format.bytes_per_frame();
        let data = &data[..frames * bpf];
        let sf = self.format.sample_format;
        if self.passthrough_stereo && sf == SampleFormat::F32 {
            out.extend(
                data.chunks_exact(4)
                    .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])),
            );
            return frames;
        }
        let bps = sf.bytes_per_sample();
        for frame in data.chunks_exact(bpf) {
            let mut l = 0.0f32;
            let mut r = 0.0f32;
            for (ch, s) in frame.chunks_exact(bps).enumerate() {
                let v = decode_sample(sf, s);
                let [gl, gr] = self.matrix[ch];
                l += v * gl;
                r += v * gr;
            }
            out.push(l);
            out.push(r);
        }
        frames
    }

    /// Append `frames` frames of digital silence (used for `AUDCLNT_BUFFERFLAGS_SILENT`).
    pub fn silence(frames: usize, out: &mut Vec<f32>) {
        out.resize(out.len() + frames * 2, 0.0);
    }
}

#[inline]
fn decode_sample(sf: SampleFormat, b: &[u8]) -> f32 {
    match sf {
        SampleFormat::U8 => (b[0] as f32 - 128.0) / 128.0,
        SampleFormat::I16 => i16::from_le_bytes([b[0], b[1]]) as f32 / 32_768.0,
        SampleFormat::I24Packed => {
            let v = i32::from_le_bytes([0, b[0], b[1], b[2]]);
            v as f32 / 2_147_483_648.0
        }
        SampleFormat::I24In32 => {
            // MSB-aligned: ignore the (undefined) low padding byte.
            let v = i32::from_le_bytes([0, b[1], b[2], b[3]]);
            v as f32 / 2_147_483_648.0
        }
        SampleFormat::I32 => i32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f32 / 2_147_483_648.0,
        SampleFormat::F32 => f32::from_le_bytes([b[0], b[1], b[2], b[3]]),
        SampleFormat::F64 => {
            f64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]) as f32
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fmt(channels: u16, sf: SampleFormat, mask: u32) -> InputFormat {
        InputFormat {
            sample_rate: 48_000,
            channels,
            sample_format: sf,
            channel_mask: mask,
        }
    }

    fn approx(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-6
    }

    #[test]
    fn wave_field_mapping() {
        assert_eq!(
            SampleFormat::from_wave_fields(true, 32, 32).unwrap(),
            SampleFormat::F32
        );
        assert_eq!(
            SampleFormat::from_wave_fields(false, 32, 24).unwrap(),
            SampleFormat::I24In32
        );
        assert_eq!(
            SampleFormat::from_wave_fields(false, 32, 0).unwrap(),
            SampleFormat::I32
        );
        assert_eq!(
            SampleFormat::from_wave_fields(false, 24, 24).unwrap(),
            SampleFormat::I24Packed
        );
        assert_eq!(
            SampleFormat::from_wave_fields(false, 16, 16).unwrap(),
            SampleFormat::I16
        );
        assert!(SampleFormat::from_wave_fields(true, 16, 16).is_err());
    }

    #[test]
    fn f32_stereo_passthrough() {
        let d = Downmixer::new(fmt(2, SampleFormat::F32, speaker::STEREO)).unwrap();
        let samples = [0.25f32, -0.5, 1.0, -1.0];
        let bytes: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
        let mut out = Vec::new();
        assert_eq!(d.convert(&bytes, &mut out), 2);
        assert_eq!(out, samples);
    }

    #[test]
    fn integer_formats_scale_correctly() {
        // i16
        let d = Downmixer::new(fmt(2, SampleFormat::I16, 0)).unwrap();
        let bytes: Vec<u8> = [i16::MIN, 16_384]
            .iter()
            .flat_map(|s| s.to_le_bytes())
            .collect();
        let mut out = Vec::new();
        d.convert(&bytes, &mut out);
        assert!(approx(out[0], -1.0) && approx(out[1], 0.5));

        // 24-in-32, MSB aligned, with garbage in the padding byte.
        let d = Downmixer::new(fmt(2, SampleFormat::I24In32, speaker::STEREO)).unwrap();
        let half = (0x40_0000i32 << 8) | 0x7f; // +0.5 with padding junk
        let neg = (-0x80_0000i32) << 8; // −1.0
        let bytes: Vec<u8> = [half, neg].iter().flat_map(|s| s.to_le_bytes()).collect();
        out.clear();
        d.convert(&bytes, &mut out);
        assert!(approx(out[0], 0.5) && approx(out[1], -1.0), "{out:?}");

        // i32
        let d = Downmixer::new(fmt(2, SampleFormat::I32, speaker::STEREO)).unwrap();
        let bytes: Vec<u8> = [i32::MAX / 4, i32::MIN]
            .iter()
            .flat_map(|s| s.to_le_bytes())
            .collect();
        out.clear();
        d.convert(&bytes, &mut out);
        assert!((out[0] - 0.25).abs() < 1e-6 && approx(out[1], -1.0));

        // packed 24
        let d = Downmixer::new(fmt(2, SampleFormat::I24Packed, speaker::STEREO)).unwrap();
        let bytes = [0x00, 0x00, 0xC0, 0xFF, 0xFF, 0x3F]; // −0.5, ~+0.5
        out.clear();
        d.convert(&bytes, &mut out);
        assert!(approx(out[0], -0.5) && (out[1] - 0.5).abs() < 1e-6);

        // u8 + f64 mono
        let d = Downmixer::new(fmt(1, SampleFormat::U8, 0)).unwrap();
        out.clear();
        d.convert(&[192], &mut out);
        assert_eq!(out, [0.5, 0.5]);
        let d = Downmixer::new(fmt(1, SampleFormat::F64, 0)).unwrap();
        out.clear();
        d.convert(&0.125f64.to_le_bytes(), &mut out);
        assert_eq!(out, [0.125, 0.125]);
    }

    #[test]
    fn mono_is_copied_at_unity() {
        let d = Downmixer::new(fmt(1, SampleFormat::F32, speaker::MONO)).unwrap();
        let mut out = Vec::new();
        d.convert(&0.7f32.to_le_bytes(), &mut out);
        assert_eq!(out, [0.7, 0.7]);
    }

    fn one_hot_frame(channels: usize, ch: usize) -> Vec<u8> {
        (0..channels)
            .flat_map(|c| if c == ch { 1.0f32 } else { 0.0 }.to_le_bytes())
            .collect()
    }

    #[test]
    fn surround_5_1_coefficients() {
        let d = Downmixer::new(fmt(6, SampleFormat::F32, speaker::SURROUND_5_1)).unwrap();
        // FL FR FC LFE BL BR
        let expect = [
            [1.0, 0.0],
            [0.0, 1.0],
            [M3DB, M3DB],
            [0.0, 0.0],
            [M3DB, 0.0],
            [0.0, M3DB],
        ];
        for (ch, e) in expect.iter().enumerate() {
            let mut out = Vec::new();
            d.convert(&one_hot_frame(6, ch), &mut out);
            assert!(
                approx(out[0], e[0]) && approx(out[1], e[1]),
                "ch {ch}: {out:?}"
            );
        }
    }

    #[test]
    fn surround_7_1_default_mask_and_all_channels() {
        // Mask 0 → default 7.1 layout FL FR FC LFE BL BR SL SR.
        let d = Downmixer::new(fmt(8, SampleFormat::F32, 0)).unwrap();
        let expect = [
            [1.0, 0.0],
            [0.0, 1.0],
            [M3DB, M3DB],
            [0.0, 0.0],
            [M3DB, 0.0],
            [0.0, M3DB],
            [M3DB, 0.0],
            [0.0, M3DB],
        ];
        for (ch, e) in expect.iter().enumerate() {
            let mut out = Vec::new();
            d.convert(&one_hot_frame(8, ch), &mut out);
            assert!(
                approx(out[0], e[0]) && approx(out[1], e[1]),
                "ch {ch}: {out:?}"
            );
        }
        // A full-scale signal on every channel sums to 1 + 3·0.7071 per side.
        let all: Vec<u8> = (0..8).flat_map(|_| 1.0f32.to_le_bytes()).collect();
        let mut out = Vec::new();
        d.convert(&all, &mut out);
        assert!(approx(out[0], 1.0 + 3.0 * M3DB) && approx(out[1], out[0]));
    }

    #[test]
    fn partial_frames_are_ignored_and_silence_appends() {
        let d = Downmixer::new(fmt(2, SampleFormat::I16, speaker::STEREO)).unwrap();
        let mut out = Vec::new();
        assert_eq!(d.convert(&[0, 0, 0, 0, 1, 2, 3], &mut out), 1);
        assert_eq!(out.len(), 2);
        Downmixer::silence(3, &mut out);
        assert_eq!(out.len(), 8);
        assert!(Downmixer::new(fmt(0, SampleFormat::F32, 0)).is_err());
    }
}
