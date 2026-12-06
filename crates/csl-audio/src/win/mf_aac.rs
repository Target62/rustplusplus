//! AAC-LC encoding with the Media Foundation "Microsoft AAC Audio Encoder" MFT.
//!
//! * Located with `MFTEnumEx(MFT_CATEGORY_AUDIO_ENCODER, PCM → AAC)`, falling back to
//!   `CoCreateInstance(CLSID_AACMFTEncoder)`.
//! * Input: 16-bit PCM (the MFT does not accept float), stereo, 44.1/48 kHz.
//! * Output: `MF_MT_AAC_PAYLOAD_TYPE = 0` (raw access units, no ADTS), bitrate via
//!   `MF_MT_AUDIO_AVG_BYTES_PER_SECOND` — the MFT accepts only 12000/16000/20000/24000 B/s
//!   (96/128/160/192 kbit/s); the requested bitrate is snapped to the nearest of these.
//! * The `AudioSpecificConfig` is generated in pure Rust ([`crate::aac`]) and cross-checked
//!   against the MFT's `MF_MT_USER_DATA` (HEAACWAVEINFO tail + ASC); a mismatch is logged.
//!
//! **Priming:** the encoder reports its delay through `AacEncoderInfo::priming_samples`
//! (carried into `AudioTrackConfig::priming_samples` and the MP4 edit list). Media Foundation
//! has no attribute for the AAC encoder delay, so [`MF_AAC_PRIMING_SAMPLES`] (1024, the
//! documented AAC-LC delay of the MDCT overlap and what FFmpeg's encoder uses) is reported.
//! It is **unverified on hardware**: the encoder logs, once per instance, after how many
//! input blocks the first AU appeared and that AU's sample time (`first AAC output`), and the
//! hardware checklist measures the delay with a click test. Timestamps of every AU are derived
//! from it (see `aac` module docs).
//!
//! The MFT is created lazily on the first `encode` call, i.e. on the engine thread that uses
//! it, after a probe instance validated availability on the caller's thread.

use super::{ComGuard, win_err};
use crate::aac::{
    AAC_FRAME_SAMPLES, AacEncoder, AacEncoderFactory, AacEncoderInfo, audio_specific_config,
};
use crate::error::{AudioError, Result};
use csl_contracts::clip::AudioRole;
use std::mem::ManuallyDrop;
use std::sync::Arc;
use windows::Win32::Media::MediaFoundation::{
    AACMFTEncoder, IMFActivate, IMFMediaType, IMFSample, IMFTransform, MF_E_NOTACCEPTING,
    MF_E_TRANSFORM_NEED_MORE_INPUT, MF_MT_AAC_AUDIO_PROFILE_LEVEL_INDICATION,
    MF_MT_AAC_PAYLOAD_TYPE, MF_MT_AUDIO_AVG_BYTES_PER_SECOND, MF_MT_AUDIO_BITS_PER_SAMPLE,
    MF_MT_AUDIO_BLOCK_ALIGNMENT, MF_MT_AUDIO_NUM_CHANNELS, MF_MT_AUDIO_SAMPLES_PER_SECOND,
    MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE, MF_MT_USER_DATA, MF_VERSION, MFAudioFormat_AAC,
    MFAudioFormat_PCM, MFCreateMediaType, MFCreateMemoryBuffer, MFCreateSample, MFMediaType_Audio,
    MFSTARTUP_LITE, MFShutdown, MFStartup, MFT_CATEGORY_AUDIO_ENCODER, MFT_ENUM_FLAG_LOCALMFT,
    MFT_ENUM_FLAG_SORTANDFILTER, MFT_ENUM_FLAG_SYNCMFT, MFT_MESSAGE_COMMAND_DRAIN,
    MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, MFT_MESSAGE_NOTIFY_END_OF_STREAM,
    MFT_MESSAGE_NOTIFY_START_OF_STREAM, MFT_OUTPUT_DATA_BUFFER,
    MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES, MFT_OUTPUT_STREAM_INFO,
    MFT_OUTPUT_STREAM_PROVIDES_SAMPLES, MFT_REGISTER_TYPE_INFO, MFTEnumEx,
};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree};

/// Assumed encoder delay of the Microsoft AAC encoder (samples). UNVERIFIED — see module docs.
pub const MF_AAC_PRIMING_SAMPLES: u32 = 1024;
/// Bitrates accepted by the MFT (kbit/s).
pub const MF_AAC_BITRATES_KBPS: [u32; 4] = [96, 128, 160, 192];
/// AAC Profile L2 (0x29), the MFT default.
const AAC_PROFILE_LEVEL: u32 = 0x29;

/// Snap a requested bitrate to the closest one the MFT accepts.
pub fn snap_bitrate(kbps: u32) -> u32 {
    MF_AAC_BITRATES_KBPS
        .iter()
        .copied()
        .min_by_key(|b| b.abs_diff(kbps))
        .unwrap_or(160)
}

/// Process-wide Media Foundation reference (`MFStartup`/`MFShutdown` are ref-counted).
struct MfRuntime;

impl MfRuntime {
    fn start() -> Result<Arc<Self>> {
        // SAFETY: MFStartup is ref-counted and thread-agnostic; balanced in Drop.
        unsafe { MFStartup(MF_VERSION, MFSTARTUP_LITE) }.map_err(win_err("MFStartup"))?;
        Ok(Arc::new(Self))
    }
}

impl Drop for MfRuntime {
    fn drop(&mut self) {
        // SAFETY: balances the MFStartup in `start`.
        let _ = unsafe { MFShutdown() };
    }
}

/// Factory for [`MfAacEncoder`]s.
pub struct MfAacEncoderFactory {
    runtime: Arc<MfRuntime>,
}

impl MfAacEncoderFactory {
    /// Start Media Foundation and verify that an AAC encoder MFT can be created/configured.
    pub fn new() -> Result<Self> {
        let _com = ComGuard::init_mta();
        let runtime = MfRuntime::start()?;
        let probe = Mft::create(48_000, 2, 160)?;
        tracing::info!(asc = ?probe.mf_asc, "Media Foundation AAC encoder available");
        drop(probe);
        Ok(Self { runtime })
    }
}

impl AacEncoderFactory for MfAacEncoderFactory {
    fn create(
        &self,
        _role: AudioRole,
        sample_rate: u32,
        channels: u16,
        bitrate_kbps: u32,
    ) -> Result<Box<dyn AacEncoder>> {
        let bitrate = snap_bitrate(bitrate_kbps);
        if bitrate != bitrate_kbps {
            tracing::info!(
                requested = bitrate_kbps,
                used = bitrate,
                "AAC bitrate snapped to an MFT-supported value"
            );
        }
        Ok(Box::new(MfAacEncoder {
            info: AacEncoderInfo {
                sample_rate,
                channels,
                bitrate_kbps: bitrate,
                priming_samples: MF_AAC_PRIMING_SAMPLES,
                audio_specific_config: audio_specific_config(sample_rate, channels)?,
                name: "Microsoft AAC Encoder MFT".into(),
            },
            mft: None,
            pcm16: Vec::with_capacity(AAC_FRAME_SAMPLES * channels as usize * 2),
            next_time_hns: 0,
            blocks_in: 0,
            aus_out: 0,
            _runtime: Arc::clone(&self.runtime),
        }))
    }
}

/// A configured, streaming AAC encoder MFT.
struct Mft {
    // Field order matters: the transform is released before COM is uninitialised.
    transform: IMFTransform,
    out_info: MFT_OUTPUT_STREAM_INFO,
    provides_samples: bool,
    mf_asc: Option<Vec<u8>>,
    _com: ComGuard,
}

fn media_type(major: &windows::core::GUID, sub: &windows::core::GUID) -> Result<IMFMediaType> {
    // SAFETY: plain MF object creation and attribute setters with valid GUID pointers.
    unsafe {
        let t = MFCreateMediaType().map_err(win_err("MFCreateMediaType"))?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, major)
            .map_err(win_err("SetGUID"))?;
        t.SetGUID(&MF_MT_SUBTYPE, sub).map_err(win_err("SetGUID"))?;
        Ok(t)
    }
}

fn set_u32(t: &IMFMediaType, key: &windows::core::GUID, v: u32) -> Result<()> {
    // SAFETY: valid GUID pointer and media type.
    unsafe { t.SetUINT32(key, v) }.map_err(win_err("SetUINT32"))
}

fn enc_err(context: &'static str) -> impl Fn(windows::core::Error) -> AudioError {
    move |e| AudioError::Encoder(format!("{context}: {e}"))
}

impl Mft {
    fn find_transform() -> Result<IMFTransform> {
        let input = MFT_REGISTER_TYPE_INFO {
            guidMajorType: MFMediaType_Audio,
            guidSubtype: MFAudioFormat_PCM,
        };
        let output = MFT_REGISTER_TYPE_INFO {
            guidMajorType: MFMediaType_Audio,
            guidSubtype: MFAudioFormat_AAC,
        };
        let mut pp: *mut Option<IMFActivate> = std::ptr::null_mut();
        let mut count = 0u32;
        // SAFETY: valid in/out pointers; the returned array is released below.
        let enumerated = unsafe {
            MFTEnumEx(
                MFT_CATEGORY_AUDIO_ENCODER,
                MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_LOCALMFT | MFT_ENUM_FLAG_SORTANDFILTER,
                Some(&input),
                Some(&output),
                &mut pp,
                &mut count,
            )
        };
        let mut transform = None;
        if enumerated.is_ok() && !pp.is_null() {
            // SAFETY: MFTEnumEx returned `count` initialised activation pointers at `pp`.
            let activates = unsafe { std::slice::from_raw_parts_mut(pp, count as usize) };
            for a in activates.iter_mut() {
                // Take ownership so every element is released exactly once.
                if let Some(act) = a.take()
                    && transform.is_none()
                {
                    // SAFETY: plain COM activation.
                    transform = unsafe { act.ActivateObject::<IMFTransform>() }.ok();
                }
            }
            // SAFETY: frees the CoTaskMem array allocated by MFTEnumEx.
            unsafe { CoTaskMemFree(Some(pp as *const _)) };
        }
        match transform {
            Some(t) => Ok(t),
            // SAFETY: plain COM activation of the in-box AAC encoder class.
            None => unsafe { CoCreateInstance(&AACMFTEncoder, None, CLSCTX_INPROC_SERVER) }
                .map_err(enc_err(
                    "no AAC encoder MFT (MFTEnumEx/CLSID_AACMFTEncoder)",
                )),
        }
    }

    fn create(sample_rate: u32, channels: u16, bitrate_kbps: u32) -> Result<Self> {
        let com = ComGuard::init_mta();
        let transform = Self::find_transform()?;
        let ch = channels as u32;

        let input = media_type(&MFMediaType_Audio, &MFAudioFormat_PCM)?;
        set_u32(&input, &MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
        set_u32(&input, &MF_MT_AUDIO_SAMPLES_PER_SECOND, sample_rate)?;
        set_u32(&input, &MF_MT_AUDIO_NUM_CHANNELS, ch)?;
        set_u32(&input, &MF_MT_AUDIO_BLOCK_ALIGNMENT, ch * 2)?;
        set_u32(
            &input,
            &MF_MT_AUDIO_AVG_BYTES_PER_SECOND,
            sample_rate * ch * 2,
        )?;

        let output = media_type(&MFMediaType_Audio, &MFAudioFormat_AAC)?;
        set_u32(&output, &MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
        set_u32(&output, &MF_MT_AUDIO_SAMPLES_PER_SECOND, sample_rate)?;
        set_u32(&output, &MF_MT_AUDIO_NUM_CHANNELS, ch)?;
        set_u32(
            &output,
            &MF_MT_AUDIO_AVG_BYTES_PER_SECOND,
            bitrate_kbps * 1000 / 8,
        )?;
        set_u32(&output, &MF_MT_AAC_PAYLOAD_TYPE, 0)?;
        set_u32(
            &output,
            &MF_MT_AAC_AUDIO_PROFILE_LEVEL_INDICATION,
            AAC_PROFILE_LEVEL,
        )?;

        // The AAC encoder requires the input type first; try the reverse order as a fallback.
        // SAFETY: plain MFT configuration calls with valid media types.
        unsafe {
            let in_first = transform
                .SetInputType(0, &input, 0)
                .and_then(|_| transform.SetOutputType(0, &output, 0));
            if in_first.is_err() {
                transform
                    .SetOutputType(0, &output, 0)
                    .and_then(|_| transform.SetInputType(0, &input, 0))
                    .map_err(enc_err("configure AAC encoder media types"))?;
            }
        }
        // SAFETY: plain MFT calls on a configured transform.
        let out_info =
            unsafe { transform.GetOutputStreamInfo(0) }.map_err(enc_err("GetOutputStreamInfo"))?;
        let provides_samples = out_info.dwFlags
            & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0)
                as u32
            != 0;
        let mf_asc = Self::read_asc(&transform);
        // SAFETY: streaming notifications on a configured transform.
        unsafe {
            transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)
                .map_err(enc_err("BEGIN_STREAMING"))?;
            transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)
                .map_err(enc_err("START_OF_STREAM"))?;
        }
        Ok(Self {
            transform,
            out_info,
            provides_samples,
            mf_asc,
            _com: com,
        })
    }

    /// `MF_MT_USER_DATA` = HEAACWAVEINFO without WAVEFORMATEX (12 bytes) + ASC.
    fn read_asc(transform: &IMFTransform) -> Option<Vec<u8>> {
        // SAFETY: plain attribute reads; the buffer is sized from GetBlobSize.
        unsafe {
            let t = transform.GetOutputCurrentType(0).ok()?;
            let n = t.GetBlobSize(&MF_MT_USER_DATA).ok()? as usize;
            let mut buf = vec![0u8; n];
            t.GetBlob(&MF_MT_USER_DATA, &mut buf, None).ok()?;
            (n > 12).then(|| buf[12..].to_vec())
        }
    }

    fn input(&self, pcm16: &[u8], time_hns: i64, duration_hns: i64) -> Result<bool> {
        // SAFETY: MF buffer/sample creation; the buffer is locked only while copying into it
        // and the copy stays within its max length (== pcm16.len()).
        unsafe {
            let buffer = MFCreateMemoryBuffer(pcm16.len() as u32)
                .map_err(enc_err("MFCreateMemoryBuffer"))?;
            let mut ptr: *mut u8 = std::ptr::null_mut();
            buffer.Lock(&mut ptr, None, None).map_err(enc_err("Lock"))?;
            std::ptr::copy_nonoverlapping(pcm16.as_ptr(), ptr, pcm16.len());
            buffer.Unlock().map_err(enc_err("Unlock"))?;
            buffer
                .SetCurrentLength(pcm16.len() as u32)
                .map_err(enc_err("SetCurrentLength"))?;
            let sample = MFCreateSample().map_err(enc_err("MFCreateSample"))?;
            sample.AddBuffer(&buffer).map_err(enc_err("AddBuffer"))?;
            sample
                .SetSampleTime(time_hns)
                .map_err(enc_err("SetSampleTime"))?;
            sample
                .SetSampleDuration(duration_hns)
                .map_err(enc_err("SetSampleDuration"))?;
            match self.transform.ProcessInput(0, &sample, 0) {
                Ok(()) => Ok(true),
                Err(e) if e.code() == MF_E_NOTACCEPTING => Ok(false),
                Err(e) => Err(AudioError::Encoder(format!("ProcessInput: {e}"))),
            }
        }
    }

    /// Move every available AU to `out`; returns the sample time (100 ns) of the first AU
    /// drained by this call, if any (diagnostics).
    fn drain(&self, out: &mut Vec<Vec<u8>>) -> Result<Option<i64>> {
        let mut first_time = None;
        loop {
            let provided: Option<IMFSample> = if self.provides_samples {
                None
            } else {
                // SAFETY: MF buffer/sample creation.
                unsafe {
                    let buffer = MFCreateMemoryBuffer(self.out_info.cbSize.max(8192))
                        .map_err(enc_err("MFCreateMemoryBuffer"))?;
                    let s = MFCreateSample().map_err(enc_err("MFCreateSample"))?;
                    s.AddBuffer(&buffer).map_err(enc_err("AddBuffer"))?;
                    Some(s)
                }
            };
            let mut db = [MFT_OUTPUT_DATA_BUFFER {
                dwStreamID: 0,
                pSample: ManuallyDrop::new(provided),
                dwStatus: 0,
                pEvents: ManuallyDrop::new(None),
            }];
            let mut status = 0u32;
            // SAFETY: `db` is a valid one-element array; ownership of pSample/pEvents is taken
            // back below so references are released exactly once.
            let result = unsafe { self.transform.ProcessOutput(0, &mut db, &mut status) };
            let [buf] = db;
            let sample = ManuallyDrop::into_inner(buf.pSample);
            drop(ManuallyDrop::into_inner(buf.pEvents));
            match result {
                Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(first_time),
                Err(e) => return Err(AudioError::Encoder(format!("ProcessOutput: {e}"))),
                Ok(()) => {}
            }
            let Some(sample) = sample else { continue };
            if first_time.is_none() {
                // SAFETY: plain attribute read on a valid sample.
                first_time = Some(unsafe { sample.GetSampleTime() }.unwrap_or(i64::MIN));
            }
            // SAFETY: the sample's contiguous buffer is locked only while copying out of it.
            unsafe {
                let b = sample
                    .ConvertToContiguousBuffer()
                    .map_err(enc_err("ConvertToContiguousBuffer"))?;
                let mut ptr: *mut u8 = std::ptr::null_mut();
                let mut len = 0u32;
                b.Lock(&mut ptr, None, Some(&mut len))
                    .map_err(enc_err("Lock"))?;
                if len > 0 && !ptr.is_null() {
                    out.push(std::slice::from_raw_parts(ptr, len as usize).to_vec());
                }
                b.Unlock().map_err(enc_err("Unlock"))?;
            }
        }
    }
}

/// One AAC track encoder.
pub struct MfAacEncoder {
    info: AacEncoderInfo,
    mft: Option<Mft>,
    pcm16: Vec<u8>,
    next_time_hns: i64,
    /// Input blocks submitted / AUs received, for the one-time priming diagnostic.
    blocks_in: u64,
    aus_out: u64,
    _runtime: Arc<MfRuntime>,
}

// SAFETY: the only non-Send member is the MFT (COM interface pointers). It is created lazily
// inside `encode`, i.e. on the engine thread that exclusively owns the encoder afterwards, and
// is also dropped there (the engine core lives and dies on that thread). Only the `None`
// state ever crosses threads. The in-box AAC MFT is registered ThreadingModel=Both and the
// engine thread is an MTA thread (ComGuard), so this usage is valid COM.
unsafe impl Send for MfAacEncoder {}

impl MfAacEncoder {
    fn mft(&mut self) -> Result<&Mft> {
        if self.mft.is_none() {
            let m = Mft::create(
                self.info.sample_rate,
                self.info.channels,
                self.info.bitrate_kbps,
            )?;
            if let Some(asc) = &m.mf_asc
                && !asc.starts_with(&self.info.audio_specific_config)
            {
                tracing::warn!(ours = ?self.info.audio_specific_config, mf = ?asc, "AudioSpecificConfig mismatch with MF encoder");
            }
            self.mft = Some(m);
        }
        self.mft
            .as_ref()
            .ok_or_else(|| AudioError::Encoder("encoder not initialised".into()))
    }
}

impl AacEncoder for MfAacEncoder {
    fn info(&self) -> &AacEncoderInfo {
        &self.info
    }

    fn encode(&mut self, pcm: &[f32], out: &mut Vec<Vec<u8>>) -> Result<()> {
        self.pcm16.clear();
        self.pcm16.extend(pcm.iter().flat_map(|s| {
            let v = (s.clamp(-1.0, 1.0) * 32_767.0).round() as i16;
            v.to_le_bytes()
        }));
        let frames = (pcm.len() / self.info.channels.max(1) as usize) as i64;
        let duration = frames * 10_000_000 / self.info.sample_rate as i64;
        let time = self.next_time_hns;
        self.next_time_hns += duration;
        let pcm16 = std::mem::take(&mut self.pcm16);
        let before = out.len();
        let result = (|| {
            let mft = self.mft()?;
            let mut first = None;
            if !mft.input(&pcm16, time, duration)? {
                // Not accepting: drain and retry once.
                first = mft.drain(out)?;
                if !mft.input(&pcm16, time, duration)? {
                    return Err(AudioError::Encoder("AAC encoder refuses input".into()));
                }
            }
            let later = mft.drain(out)?;
            Ok(first.or(later))
        })();
        self.pcm16 = pcm16;
        self.blocks_in += 1;
        let first_time = result?;
        if self.aus_out == 0 && out.len() > before {
            // Hardware checklist (F-03c): the delay before the first AU and its timestamp
            // hint at the encoder delay (priming) assumed in `MF_AAC_PRIMING_SAMPLES`.
            tracing::info!(
                input_blocks = self.blocks_in,
                first_sample_time_hns = first_time.unwrap_or(i64::MIN),
                assumed_priming = self.info.priming_samples,
                "first AAC output"
            );
        }
        self.aus_out += (out.len() - before) as u64;
        Ok(())
    }

    fn flush(&mut self, out: &mut Vec<Vec<u8>>) -> Result<()> {
        let Some(mft) = self.mft.as_ref() else {
            return Ok(());
        };
        // SAFETY: end-of-stream notifications on a streaming transform.
        unsafe {
            mft.transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0)
                .map_err(enc_err("END_OF_STREAM"))?;
            mft.transform
                .ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0)
                .map_err(enc_err("COMMAND_DRAIN"))?;
        }
        let before = out.len();
        mft.drain(out)?;
        self.aus_out += (out.len() - before) as u64;
        if self.aus_out != self.blocks_in {
            tracing::warn!(
                blocks = self.blocks_in,
                aus = self.aus_out,
                "AAC encoder produced a different number of AUs than input blocks"
            );
        }
        Ok(())
    }
}

/// Windows-only smoke tests. They need the in-box AAC MFT (absent on Windows N / Server Core
/// without the Media Feature Pack) and skip with a printed reason when it is missing.
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_one_au_per_block_with_the_expected_asc() {
        let factory = match MfAacEncoderFactory::new() {
            Ok(f) => f,
            Err(e) => {
                eprintln!("SKIPPED mf_aac smoke test: no Media Foundation AAC encoder ({e})");
                return;
            }
        };
        let mut enc = factory
            .create(AudioRole::Mix, 48_000, 2, 160)
            .expect("create encoder");
        assert_eq!(enc.info().audio_specific_config, [0x11, 0x90]);
        assert_eq!(enc.info().priming_samples, MF_AAC_PRIMING_SAMPLES);
        let mut out = Vec::new();
        let blocks = 47; // ~1 s
        for b in 0..blocks {
            let pcm: Vec<f32> = (0..AAC_FRAME_SAMPLES)
                .flat_map(|i| {
                    let n = (b * AAC_FRAME_SAMPLES + i) as f32;
                    let v = 0.25 * (std::f32::consts::TAU * 440.0 * n / 48_000.0).sin();
                    [v, v]
                })
                .collect();
            enc.encode(&pcm, &mut out).expect("encode");
        }
        enc.flush(&mut out).expect("flush");
        assert_eq!(out.len(), blocks, "one AU per 1024-sample block");
        assert!(out.iter().all(|au| !au.is_empty() && au.len() < 6 * 1024));
    }
}
