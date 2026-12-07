//! Media Foundation video encoder (ADR-0004): hardware MFTs (NVENC / AMF / Quick Sync) fed
//! with D3D11 NV12 textures through `IMFDXGIDeviceManager` (zero copy), with the Microsoft
//! software MFT as fallback (system-memory NV12 copy).
//!
//! Hardware encoder MFTs are asynchronous: they are unlocked with `MF_TRANSFORM_ASYNC_UNLOCK`
//! and driven by `METransformNeedInput` / `METransformHaveOutput` events, which this module
//! polls without blocking from the capture thread.

use super::convert::VideoConverter;
use super::d3d::{Gpu, VENDOR_AMD, VENDOR_INTEL, VENDOR_NVIDIA, classify};
use super::wgc::WgcFrame;
use crate::arena::PacketArena;
use crate::buffer::{EncodedPacket, VIDEO_TRACK};
use crate::engine::{PipelineError, VideoEncoder};
use crate::mux::{VideoCodecConfig, nal};
use bytes::Bytes;
use csl_contracts::clip::VideoCodec;
use csl_contracts::desktop::{EncoderInfo, EncoderVendor};
use csl_contracts::settings::{EncoderPreference, RateControl, VideoSettings};
use std::mem::ManuallyDrop;
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CPU_ACCESS_READ, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_TEXTURE2D_DESC,
    D3D11_USAGE_STAGING, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_NV12, DXGI_SAMPLE_DESC};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Variant::VARIANT;
use windows::core::{GUID, Interface, PWSTR};

/// NV12 textures rotated between the converter and the encoder; bounds frames in flight.
const NV12_POOL: usize = 8;

fn mf_startup() -> Result<(), PipelineError> {
    static STARTED: OnceLock<Result<(), String>> = OnceLock::new();
    STARTED
        .get_or_init(|| {
            // SAFETY: MFStartup is reference counted and thread-safe; it is called once per
            // process and never shut down (the recorder process exits instead).
            unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL) }.map_err(|e| e.to_string())
        })
        .clone()
        .map_err(|e| PipelineError::EncoderUnavailable(format!("MFStartup: {e}")))
}

fn enc_err(e: windows::core::Error, what: &str) -> PipelineError {
    PipelineError::Encoder(format!("{what}: {e}"))
}

/// One enumerated encoder MFT.
struct Candidate {
    activate: IMFActivate,
    name: String,
    vendor: Option<u32>,
    hardware: bool,
}

fn get_string(attrs: &IMFAttributes, key: &GUID) -> Option<String> {
    let mut p = PWSTR::null();
    let mut len = 0u32;
    // SAFETY: on success MF allocates the string with CoTaskMemAlloc; it is freed below.
    unsafe { attrs.GetAllocatedString(key, &mut p, &mut len) }.ok()?;
    // SAFETY: `p` points to `len` valid UTF-16 units (plus terminator) owned by us.
    let s = unsafe { String::from_utf16_lossy(std::slice::from_raw_parts(p.0, len as usize)) };
    // SAFETY: frees the buffer allocated by GetAllocatedString exactly once.
    unsafe { CoTaskMemFree(Some(p.0 as *const _)) };
    Some(s)
}

/// "VEN_10DE" → 0x10de.
fn parse_vendor(s: &str) -> Option<u32> {
    let hex = s.to_ascii_uppercase();
    let hex = hex.strip_prefix("VEN_").unwrap_or(&hex);
    u32::from_str_radix(hex.get(..4)?, 16).ok()
}

fn enumerate(subtype: GUID, hardware: bool) -> Vec<Candidate> {
    let input = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: MFVideoFormat_NV12,
    };
    let output = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: subtype,
    };
    let flags = if hardware {
        MFT_ENUM_FLAG(MFT_ENUM_FLAG_HARDWARE.0 | MFT_ENUM_FLAG_SORTANDFILTER.0)
    } else {
        MFT_ENUM_FLAG(MFT_ENUM_FLAG_SYNCMFT.0 | MFT_ENUM_FLAG_SORTANDFILTER.0)
    };
    let mut ptr: *mut Option<IMFActivate> = std::ptr::null_mut();
    let mut count = 0u32;
    // SAFETY: out pointers reference live locals; on success MF returns a CoTaskMemAlloc'd
    // array of `count` activation objects which is consumed and freed below.
    let r = unsafe {
        MFTEnumEx(
            MFT_CATEGORY_VIDEO_ENCODER,
            flags,
            Some(&input),
            Some(&output),
            &mut ptr,
            &mut count,
        )
    };
    let mut out = Vec::new();
    if r.is_err() || ptr.is_null() {
        return out;
    }
    // SAFETY: `ptr` points to `count` initialised `Option<IMFActivate>` slots.
    let slots = unsafe { std::slice::from_raw_parts_mut(ptr, count as usize) };
    for slot in slots.iter_mut() {
        if let Some(activate) = slot.take() {
            let name = get_string(&activate, &MFT_FRIENDLY_NAME_Attribute)
                .unwrap_or_else(|| "unknown encoder".into());
            let vendor = get_string(&activate, &MFT_ENUM_HARDWARE_VENDOR_ID_Attribute)
                .and_then(|v| parse_vendor(&v));
            out.push(Candidate {
                activate,
                name,
                vendor,
                hardware,
            });
        }
    }
    // SAFETY: every slot was moved out above; frees the array allocated by MFTEnumEx.
    unsafe { CoTaskMemFree(Some(ptr as *const _)) };
    out
}

/// The vendor shown to the user for an encoder MFT.
fn encoder_vendor(vendor: Option<u32>, name: &str) -> EncoderVendor {
    match vendor {
        Some(VENDOR_NVIDIA) => EncoderVendor::Nvidia,
        Some(VENDOR_AMD) => EncoderVendor::Amd,
        Some(VENDOR_INTEL) => EncoderVendor::Intel,
        Some(_) => EncoderVendor::Other,
        None if name.to_ascii_lowercase().contains("microsoft") => EncoderVendor::Microsoft,
        None => EncoderVendor::Other,
    }
}

/// Every H.264/HEVC encoder MFT accepting NV12: hardware first (as sorted by Media
/// Foundation), then software. One entry per MFT (CLSID), listing the codecs it supports.
/// Empty if Media Foundation is unavailable.
pub fn list_encoders() -> Vec<EncoderInfo> {
    if let Err(e) = super::ensure_winrt().and_then(|()| mf_startup()) {
        tracing::warn!(error = %e, "cannot list encoders");
        return Vec::new();
    }
    let mut list: Vec<EncoderInfo> = Vec::new();
    for hardware in [true, false] {
        for (codec, subtype) in [
            (VideoCodec::H264, MFVideoFormat_H264),
            (VideoCodec::Hevc, MFVideoFormat_HEVC),
        ] {
            for c in enumerate(subtype, hardware) {
                // SAFETY: GetGUID is a plain attribute query on a live activation object.
                let id = match unsafe { c.activate.GetGUID(&MFT_TRANSFORM_CLSID_Attribute) } {
                    Ok(clsid) => format!("{{{clsid:?}}}"),
                    Err(_) => format!("{}:{}", if hardware { "hw" } else { "sw" }, c.name),
                };
                match list.iter_mut().find(|e| e.id == id) {
                    Some(e) => {
                        if !e.codecs.contains(&codec) {
                            e.codecs.push(codec);
                        }
                    }
                    None => list.push(EncoderInfo {
                        id,
                        vendor: encoder_vendor(c.vendor, &c.name),
                        name: c.name,
                        codecs: vec![codec],
                        hardware,
                    }),
                }
            }
        }
    }
    list
}

fn preferred_vendor(p: EncoderPreference) -> Option<u32> {
    match p {
        EncoderPreference::Nvidia => Some(VENDOR_NVIDIA),
        EncoderPreference::Amd => Some(VENDOR_AMD),
        EncoderPreference::Intel => Some(VENDOR_INTEL),
        EncoderPreference::Auto | EncoderPreference::Software => None,
    }
}

/// Candidates in the order they should be tried.
fn ordered_candidates(subtype: GUID, pref: EncoderPreference, gpu_vendor: u32) -> Vec<Candidate> {
    let mut list = Vec::new();
    if pref != EncoderPreference::Software {
        let mut hw = enumerate(subtype, true);
        let want = preferred_vendor(pref).unwrap_or(gpu_vendor);
        // Stable sort: requested vendor, then the vendor of the capture GPU (zero-copy
        // texture sharing needs the encoder on the same adapter), then the rest.
        hw.sort_by_key(|c| (c.vendor != Some(want), c.vendor != Some(gpu_vendor)));
        if let Some(v) = preferred_vendor(pref)
            && !hw.iter().any(|c| c.vendor == Some(v))
        {
            tracing::warn!(
                ?pref,
                "preferred encoder vendor not available; falling back"
            );
        }
        list.extend(hw);
    }
    list.extend(enumerate(subtype, false));
    list
}

/// Completion predicate for [`MfEncoder::pump`].
type DoneFn = fn(&MfEncoder) -> bool;

pub struct MfEncoder {
    gpu: Gpu,
    converter: VideoConverter,
    transform: IMFTransform,
    events: Option<IMFMediaEventGenerator>,
    codec_api: Option<ICodecAPI>,
    _manager: Option<IMFDXGIDeviceManager>,
    codec: VideoCodec,
    name: String,
    hardware: bool,
    out_size: (u32, u32),
    need_input: u32,
    in_flight: usize,
    provides_samples: bool,
    out_buffer_size: u32,
    seq_header: Option<VideoCodecConfig>,
    staging: Option<ID3D11Texture2D>,
    drained: bool,
    dropped: u64,
    /// Packets produced while waiting inside `encode`, handed out by the next `drain`.
    pending: Vec<EncodedPacket>,
    /// Pooled storage the encoded payloads are copied into (review m-20).
    arena: PacketArena,
}

/// Output size: native (even) or fitted into the requested box, preserving aspect ratio.
pub fn output_size(settings: &VideoSettings, capture: (u32, u32)) -> (u32, u32) {
    let even = |v: u32| (v & !1).max(16);
    match settings.resolution {
        csl_contracts::settings::Resolution::Native => (even(capture.0), even(capture.1)),
        csl_contracts::settings::Resolution::Fit { width, height } => {
            let (cw, ch) = (u64::from(capture.0.max(1)), u64::from(capture.1.max(1)));
            let (bw, bh) = (u64::from(width), u64::from(height));
            if cw <= bw && ch <= bh {
                (even(capture.0), even(capture.1))
            } else if cw * bh > bw * ch {
                (even(width), even((ch * bw / cw) as u32))
            } else {
                (even((cw * bh / ch) as u32), even(height))
            }
        }
    }
}

fn set_codec_value(api: &ICodecAPI, key: &GUID, value: VARIANT, what: &str) {
    // SAFETY: `key` and `value` are valid for the call; unsupported properties fail cleanly.
    if let Err(e) = unsafe { api.SetValue(key, &value) } {
        tracing::debug!(property = what, error = %e, "ICodecAPI property not accepted");
    }
}

impl MfEncoder {
    pub fn open(
        gpu: &Gpu,
        settings: &VideoSettings,
        capture: (u32, u32),
    ) -> Result<Self, PipelineError> {
        mf_startup()?;
        let subtype = match settings.codec {
            VideoCodec::H264 => MFVideoFormat_H264,
            VideoCodec::Hevc => MFVideoFormat_HEVC,
            VideoCodec::Av1 => {
                return Err(PipelineError::EncoderUnavailable(
                    "AV1 is not supported by the muxer yet".into(),
                ));
            }
        };
        let out_size = output_size(settings, capture);
        let candidates = ordered_candidates(subtype, settings.encoder, gpu.vendor_id);
        if candidates.is_empty() {
            return Err(PipelineError::EncoderUnavailable(format!(
                "no {:?} encoder MFT installed",
                settings.codec
            )));
        }
        let mut errors = Vec::new();
        for c in candidates {
            match Self::setup(gpu, settings, out_size, capture, &c) {
                Ok(enc) => {
                    tracing::info!(encoder = %enc.name, w = out_size.0, h = out_size.1, "encoder ready");
                    return Ok(enc);
                }
                Err(e) => {
                    tracing::warn!(encoder = %c.name, error = %e, "encoder setup failed");
                    if matches!(e, PipelineError::DeviceRemoved(_)) {
                        return Err(e);
                    }
                    errors.push(format!("{}: {e}", c.name));
                }
            }
        }
        Err(PipelineError::EncoderUnavailable(errors.join("; ")))
    }

    fn setup(
        gpu: &Gpu,
        s: &VideoSettings,
        out_size: (u32, u32),
        capture: (u32, u32),
        c: &Candidate,
    ) -> Result<Self, PipelineError> {
        // SAFETY: ActivateObject creates the MFT described by the activation object.
        let transform: IMFTransform =
            unsafe { c.activate.ActivateObject() }.map_err(|e| enc_err(e, "ActivateObject"))?;
        // SAFETY: attribute queries/updates on a freshly created MFT.
        let attrs = unsafe { transform.GetAttributes() }.ok();
        let is_async = attrs
            .as_ref()
            // SAFETY: plain attribute read.
            .and_then(|a| unsafe { a.GetUINT32(&MF_TRANSFORM_ASYNC) }.ok())
            .unwrap_or(0)
            != 0;
        if let Some(a) = &attrs {
            // SAFETY: plain attribute writes.
            unsafe {
                if is_async {
                    a.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1)
                        .map_err(|e| enc_err(e, "MF_TRANSFORM_ASYNC_UNLOCK"))?;
                }
                let _ = a.SetUINT32(&MF_LOW_LATENCY, 1);
            }
        }
        let d3d_aware = attrs
            .as_ref()
            // SAFETY: plain attribute read.
            .and_then(|a| unsafe { a.GetUINT32(&MF_SA_D3D11_AWARE) }.ok())
            .unwrap_or(0)
            != 0;
        let use_gpu_input = c.hardware && d3d_aware;
        let mut manager = None;
        if use_gpu_input {
            let mut token = 0u32;
            let mut m: Option<IMFDXGIDeviceManager> = None;
            // SAFETY: out pointers reference live locals.
            unsafe { MFCreateDXGIDeviceManager(&mut token, &mut m) }
                .map_err(|e| enc_err(e, "MFCreateDXGIDeviceManager"))?;
            let m = m.ok_or_else(|| PipelineError::Encoder("null device manager".into()))?;
            // SAFETY: the device is live and multithread protected; the MFT keeps its own
            // reference to the manager, which we also keep alive in `_manager`.
            unsafe {
                m.ResetDevice(&gpu.device, token)
                    .map_err(|e| enc_err(e, "ResetDevice"))?;
                transform
                    .ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, m.as_raw() as usize)
                    .map_err(|e| enc_err(e, "MFT_MESSAGE_SET_D3D_MANAGER"))?;
            }
            manager = Some(m);
        } else if c.hardware {
            return Err(PipelineError::Encoder(
                "hardware MFT is not D3D11 aware".into(),
            ));
        }

        let fps = s.fps.max(1);
        let gop = (u64::from(fps) * u64::from(s.keyframe_interval_ms) / 1000).max(1) as u32;
        let (mean_bps, max_bps) = match s.rate_control {
            RateControl::Cbr { kbps } => (kbps * 1000, kbps * 1000),
            RateControl::Vbr {
                target_kbps,
                max_kbps,
            } => (target_kbps * 1000, max_kbps.max(target_kbps) * 1000),
            RateControl::Cqp { .. } => (30_000_000, 60_000_000),
        };
        let codec_api = transform.cast::<ICodecAPI>().ok();
        if let Some(api) = &codec_api {
            let mode = match s.rate_control {
                RateControl::Cbr { .. } => eAVEncCommonRateControlMode_CBR,
                RateControl::Vbr { .. } => eAVEncCommonRateControlMode_PeakConstrainedVBR,
                RateControl::Cqp { .. } => eAVEncCommonRateControlMode_Quality,
            };
            set_codec_value(
                api,
                &CODECAPI_AVEncCommonRateControlMode,
                VARIANT::from(mode.0 as u32),
                "RateControlMode",
            );
            match s.rate_control {
                RateControl::Cqp { qp } => {
                    set_codec_value(
                        api,
                        &CODECAPI_AVEncVideoEncodeQP,
                        VARIANT::from(u64::from(qp)),
                        "EncodeQP",
                    );
                    let quality = 100u32.saturating_sub(u32::from(qp) * 100 / 51);
                    set_codec_value(
                        api,
                        &CODECAPI_AVEncCommonQuality,
                        VARIANT::from(quality),
                        "Quality",
                    );
                }
                _ => {
                    set_codec_value(
                        api,
                        &CODECAPI_AVEncCommonMeanBitRate,
                        VARIANT::from(mean_bps),
                        "MeanBitRate",
                    );
                    set_codec_value(
                        api,
                        &CODECAPI_AVEncCommonMaxBitRate,
                        VARIANT::from(max_bps),
                        "MaxBitRate",
                    );
                }
            }
            set_codec_value(
                api,
                &CODECAPI_AVEncMPVGOPSize,
                VARIANT::from(gop),
                "GOPSize",
            );
            set_codec_value(
                api,
                &CODECAPI_AVEncMPVDefaultBPictureCount,
                VARIANT::from(0u32),
                "BPictureCount",
            );
            set_codec_value(
                api,
                &CODECAPI_AVLowLatencyMode,
                VARIANT::from(true),
                "LowLatencyMode",
            );
        }

        let pack = |hi: u32, lo: u32| (u64::from(hi) << 32) | u64::from(lo);
        // Output type first (encoder requirement), then input.
        // SAFETY: media type construction and negotiation on a live MFT.
        unsafe {
            let out = MFCreateMediaType().map_err(|e| enc_err(e, "MFCreateMediaType"))?;
            out.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                .map_err(|e| enc_err(e, "out major"))?;
            out.SetGUID(
                &MF_MT_SUBTYPE,
                if s.codec == VideoCodec::Hevc {
                    &MFVideoFormat_HEVC
                } else {
                    &MFVideoFormat_H264
                },
            )
            .map_err(|e| enc_err(e, "out subtype"))?;
            out.SetUINT32(&MF_MT_AVG_BITRATE, mean_bps)
                .map_err(|e| enc_err(e, "bitrate"))?;
            out.SetUINT64(&MF_MT_FRAME_SIZE, pack(out_size.0, out_size.1))
                .map_err(|e| enc_err(e, "frame size"))?;
            out.SetUINT64(&MF_MT_FRAME_RATE, pack(fps, 1))
                .map_err(|e| enc_err(e, "frame rate"))?;
            out.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack(1, 1))
                .map_err(|e| enc_err(e, "par"))?;
            out.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
                .map_err(|e| enc_err(e, "interlace"))?;
            let profile = if s.codec == VideoCodec::Hevc {
                eAVEncH265VProfile_Main_420_8.0 as u32
            } else {
                eAVEncH264VProfile_High.0 as u32
            };
            let _ = out.SetUINT32(&MF_MT_MPEG2_PROFILE, profile);
            let _ = out.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0 as u32);
            let _ = out.SetUINT32(&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_709.0 as u32);
            let _ = out.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32);
            let _ = out.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32);
            transform
                .SetOutputType(0, &out, 0)
                .map_err(|e| enc_err(e, "SetOutputType"))?;

            let input = MFCreateMediaType().map_err(|e| enc_err(e, "MFCreateMediaType"))?;
            input
                .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                .map_err(|e| enc_err(e, "in major"))?;
            input
                .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)
                .map_err(|e| enc_err(e, "in subtype"))?;
            input
                .SetUINT64(&MF_MT_FRAME_SIZE, pack(out_size.0, out_size.1))
                .map_err(|e| enc_err(e, "in size"))?;
            input
                .SetUINT64(&MF_MT_FRAME_RATE, pack(fps, 1))
                .map_err(|e| enc_err(e, "in rate"))?;
            input
                .SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack(1, 1))
                .map_err(|e| enc_err(e, "in par"))?;
            input
                .SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
                .map_err(|e| enc_err(e, "in interlace"))?;
            let _ = input.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32);
            transform
                .SetInputType(0, &input, 0)
                .map_err(|e| enc_err(e, "SetInputType"))?;
        }

        // SAFETY: stream info query on a configured MFT.
        let info = unsafe { transform.GetOutputStreamInfo(0) }
            .map_err(|e| enc_err(e, "GetOutputStreamInfo"))?;
        let provides_samples = info.dwFlags
            & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0)
                as u32
            != 0;
        let events = if is_async {
            Some(
                transform
                    .cast::<IMFMediaEventGenerator>()
                    .map_err(|e| enc_err(e, "IMFMediaEventGenerator"))?,
            )
        } else {
            None
        };
        // SAFETY: streaming notifications on a configured MFT.
        unsafe {
            transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)
                .map_err(|e| enc_err(e, "BEGIN_STREAMING"))?;
            transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)
                .map_err(|e| enc_err(e, "START_OF_STREAM"))?;
        }
        let converter = VideoConverter::new(gpu, capture, out_size, fps, NV12_POOL)?;
        let mut enc = Self {
            gpu: gpu.clone(),
            converter,
            transform,
            events,
            codec_api,
            _manager: manager,
            codec: s.codec,
            name: format!(
                "{} ({})",
                c.name,
                if c.hardware { "hardware" } else { "software" }
            ),
            hardware: use_gpu_input,
            out_size,
            need_input: 0,
            in_flight: 0,
            provides_samples,
            out_buffer_size: info.cbSize.max(out_size.0 * out_size.1 * 3 / 2),
            seq_header: None,
            staging: None,
            drained: false,
            dropped: 0,
            pending: Vec::new(),
            arena: PacketArena::new(),
        };
        enc.refresh_sequence_header();
        Ok(enc)
    }

    /// SPS/PPS(/VPS) from `MF_MT_MPEG_SEQUENCE_HEADER`, when the encoder publishes it.
    fn refresh_sequence_header(&mut self) {
        // SAFETY: plain queries on the current output type.
        let blob = unsafe {
            self.transform.GetOutputCurrentType(0).ok().and_then(|t| {
                let n = t.GetBlobSize(&MF_MT_MPEG_SEQUENCE_HEADER).ok()?;
                let mut buf = vec![0u8; n as usize];
                t.GetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &mut buf, None)
                    .ok()?;
                Some(buf)
            })
        };
        if let Some(b) = blob
            && let Ok(cfg) = VideoCodecConfig::from_annex_b(self.codec, &b)
        {
            self.seq_header = Some(cfg);
        }
    }

    fn map(&self, e: windows::core::Error, what: &str) -> PipelineError {
        classify(&self.gpu.device, &e, what, PipelineError::Encoder)
    }

    /// Handle queued MFT events. With `until`, keeps polling (1 ms steps) until `done` holds
    /// or the deadline passes.
    fn pump(
        &mut self,
        out: &mut Vec<EncodedPacket>,
        until: Option<(Instant, DoneFn)>,
    ) -> Result<(), PipelineError> {
        let Some(events) = self.events.clone() else {
            return Ok(());
        };
        loop {
            // SAFETY: non-blocking event query on the MFT's event generator.
            match unsafe { events.GetEvent(MF_EVENT_FLAG_NO_WAIT) } {
                Ok(ev) => {
                    // SAFETY: plain queries on a received event.
                    let ty = unsafe { ev.GetType() }.map_err(|e| self.map(e, "GetType"))?;
                    if let Ok(status) = unsafe { ev.GetStatus() }
                        && status.is_err()
                    {
                        return Err(self.map(status.into(), "encoder event"));
                    }
                    let ty = MF_EVENT_TYPE(ty as i32);
                    if ty == METransformNeedInput {
                        self.need_input += 1;
                    } else if ty == METransformHaveOutput {
                        self.process_output(out)?;
                    } else if ty == METransformDrainComplete {
                        self.drained = true;
                    }
                }
                Err(e) if e.code() == MF_E_NO_EVENTS_AVAILABLE => match until {
                    Some((deadline, done)) if !done(self) && Instant::now() < deadline => {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    _ => return Ok(()),
                },
                Err(e) => return Err(self.map(e, "GetEvent")),
            }
        }
    }

    /// Pull one output sample. Returns `false` when the encoder needs more input.
    fn process_output(&mut self, out: &mut Vec<EncodedPacket>) -> Result<bool, PipelineError> {
        let sample = if self.provides_samples {
            None
        } else {
            // SAFETY: allocation of an output sample with a memory buffer.
            unsafe {
                let s = MFCreateSample().map_err(|e| self.map(e, "MFCreateSample"))?;
                let b = MFCreateMemoryBuffer(self.out_buffer_size)
                    .map_err(|e| self.map(e, "MFCreateMemoryBuffer"))?;
                s.AddBuffer(&b).map_err(|e| self.map(e, "AddBuffer"))?;
                Some(s)
            }
        };
        let mut buffers = [MFT_OUTPUT_DATA_BUFFER {
            dwStreamID: 0,
            pSample: ManuallyDrop::new(sample),
            dwStatus: 0,
            pEvents: ManuallyDrop::new(None),
        }];
        let mut status = 0u32;
        // SAFETY: `buffers` is a valid one-element array for output stream 0.
        let r = unsafe { self.transform.ProcessOutput(0, &mut buffers, &mut status) };
        // SAFETY: take ownership of the COM references written into the ManuallyDrop
        // fields so they are released exactly once.
        let (sample, events) = unsafe {
            (
                ManuallyDrop::take(&mut buffers[0].pSample),
                ManuallyDrop::take(&mut buffers[0].pEvents),
            )
        };
        drop(events);
        match r {
            Ok(()) => {}
            Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(false),
            Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                // SAFETY: re-negotiate the output type the encoder proposes.
                unsafe {
                    let t = self
                        .transform
                        .GetOutputAvailableType(0, 0)
                        .map_err(|e| self.map(e, "GetOutputAvailableType"))?;
                    self.transform
                        .SetOutputType(0, &t, 0)
                        .map_err(|e| self.map(e, "SetOutputType(stream change)"))?;
                }
                self.refresh_sequence_header();
                return Ok(true);
            }
            Err(e) => return Err(self.map(e, "ProcessOutput")),
        }
        let Some(sample) = sample else {
            return Ok(true);
        };
        // SAFETY: reads of a sample produced by the encoder; the buffer is locked only for
        // the copy and always unlocked. While locked, `ptr` is valid for `len` readable bytes;
        // the slice is copied into the arena before `Unlock` and does not escape.
        let (pts_hns, dur_hns, dts_hns, data) = unsafe {
            let pts = sample
                .GetSampleTime()
                .map_err(|e| self.map(e, "GetSampleTime"))?;
            let dur = sample.GetSampleDuration().unwrap_or(0);
            let dts = sample
                .GetUINT64(&MFSampleExtension_DecodeTimestamp)
                .map(|v| v as i64)
                .unwrap_or(pts);
            let buf = sample
                .ConvertToContiguousBuffer()
                .map_err(|e| self.map(e, "ConvertToContiguousBuffer"))?;
            let mut ptr = std::ptr::null_mut();
            let mut len = 0u32;
            buf.Lock(&mut ptr, None, Some(&mut len))
                .map_err(|e| self.map(e, "Lock"))?;
            // Copied into the pooled arena (m-20): one allocation per chunk, not per packet.
            let data = if ptr.is_null() || len == 0 {
                Bytes::new()
            } else {
                self.arena
                    .copy(std::slice::from_raw_parts(ptr, len as usize))
            };
            let _ = buf.Unlock();
            (pts, dur, dts, data)
        };
        self.in_flight = self.in_flight.saturating_sub(1);
        if data.is_empty() {
            return Ok(true);
        }
        if !nal::is_annex_b(&data) {
            return Err(PipelineError::Encoder(
                "encoder output is not an Annex-B byte stream".into(),
            ));
        }
        let keyframe = nal::is_keyframe(self.codec, &data);
        if keyframe && self.seq_header.is_none() {
            self.refresh_sequence_header();
        }
        out.push(EncodedPacket {
            track: VIDEO_TRACK,
            pts_us: pts_hns / 10,
            dts_us: dts_hns.min(pts_hns) / 10,
            duration_us: dur_hns / 10,
            keyframe,
            data,
            sources: csl_audio::SourceSet::EMPTY,
        });
        Ok(true)
    }

    fn make_gpu_sample(&self, tex: &ID3D11Texture2D) -> Result<IMFSample, PipelineError> {
        // SAFETY: wraps a live NV12 texture of the encoder's device in an MF buffer.
        unsafe {
            let buffer = MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, tex, 0, false)
                .map_err(|e| self.map(e, "MFCreateDXGISurfaceBuffer"))?;
            if let Ok(b2) = buffer.cast::<IMF2DBuffer>()
                && let Ok(len) = b2.GetContiguousLength()
            {
                let _ = buffer.SetCurrentLength(len);
            }
            let sample = MFCreateSample().map_err(|e| self.map(e, "MFCreateSample"))?;
            sample
                .AddBuffer(&buffer)
                .map_err(|e| self.map(e, "AddBuffer"))?;
            Ok(sample)
        }
    }

    /// Software path: copy the NV12 texture to system memory.
    fn make_cpu_sample(&mut self, tex: &ID3D11Texture2D) -> Result<IMFSample, PipelineError> {
        let (w, h) = self.out_size;
        if self.staging.is_none() {
            let desc = D3D11_TEXTURE2D_DESC {
                Width: w,
                Height: h,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_NV12,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                MiscFlags: 0,
            };
            let mut t = None;
            // SAFETY: valid descriptor and out pointer.
            unsafe { self.gpu.device.CreateTexture2D(&desc, None, Some(&mut t)) }
                .map_err(|e| self.map(e, "CreateTexture2D(staging)"))?;
            self.staging = t;
        }
        let staging = self
            .staging
            .clone()
            .ok_or_else(|| PipelineError::Encoder("no staging texture".into()))?;
        let size = (w * h * 3 / 2) as usize;
        // SAFETY: GPU copy between same-format textures, then a read-only map of the
        // staging texture; rows are copied within the mapped pitch and the texture is
        // unmapped before returning. The MF buffer is locked for exactly `size` bytes.
        unsafe {
            self.gpu.context.CopyResource(&staging, tex);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            self.gpu
                .context
                .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .map_err(|e| self.map(e, "Map(staging)"))?;
            let buffer = MFCreateMemoryBuffer(size as u32);
            let result = buffer.and_then(|buffer| {
                let mut dst = std::ptr::null_mut();
                buffer.Lock(&mut dst, None, None)?;
                let pitch = mapped.RowPitch as usize;
                let src = mapped.pData as *const u8;
                for row in 0..h as usize {
                    std::ptr::copy_nonoverlapping(
                        src.add(row * pitch),
                        dst.add(row * w as usize),
                        w as usize,
                    );
                }
                let uv_src = src.add(pitch * h as usize);
                let uv_dst = dst.add((w * h) as usize);
                for row in 0..(h / 2) as usize {
                    std::ptr::copy_nonoverlapping(
                        uv_src.add(row * pitch),
                        uv_dst.add(row * w as usize),
                        w as usize,
                    );
                }
                buffer.Unlock()?;
                buffer.SetCurrentLength(size as u32)?;
                let sample = MFCreateSample()?;
                sample.AddBuffer(&buffer)?;
                Ok(sample)
            });
            self.gpu.context.Unmap(&staging, 0);
            result.map_err(|e| self.map(e, "software input sample"))
        }
    }
}

impl VideoEncoder for MfEncoder {
    type Frame = WgcFrame;

    fn describe(&self) -> String {
        self.name.clone()
    }
    fn codec(&self) -> VideoCodec {
        self.codec
    }
    fn output_size(&self) -> (u32, u32) {
        self.out_size
    }
    fn codec_config(&self) -> Option<VideoCodecConfig> {
        self.seq_header.clone()
    }
    fn dropped_frames(&self) -> u64 {
        self.dropped
    }

    fn encode(
        &mut self,
        frame: &WgcFrame,
        pts_us: i64,
        duration_us: i64,
        force_keyframe: bool,
    ) -> Result<(), PipelineError> {
        let mut early = Vec::new();
        // Bound frames in flight so an NV12 texture is never overwritten while queued.
        if self.in_flight + 1 >= NV12_POOL {
            let deadline = Instant::now() + Duration::from_millis(30);
            self.pump(
                &mut early,
                Some((deadline, |s| s.in_flight + 1 < NV12_POOL)),
            )?;
            if self.events.is_none() {
                while self.in_flight + 1 >= NV12_POOL && self.process_output(&mut early)? {}
            }
        }
        if self.events.is_some() && self.need_input == 0 {
            let deadline = Instant::now() + Duration::from_millis(30);
            self.pump(&mut early, Some((deadline, |s| s.need_input > 0)))?;
        }
        self.pending.extend(early);
        if self.in_flight + 1 >= NV12_POOL || (self.events.is_some() && self.need_input == 0) {
            self.dropped += 1;
            if self.dropped % 100 == 1 {
                tracing::warn!(dropped = self.dropped, "encoder busy; frame dropped");
            }
            return Ok(());
        }
        let nv12 = self.converter.convert(frame)?;
        if force_keyframe && let Some(api) = &self.codec_api {
            set_codec_value(
                api,
                &CODECAPI_AVEncVideoForceKeyFrame,
                VARIANT::from(1u32),
                "ForceKeyFrame",
            );
        }
        let sample = if self.hardware {
            self.make_gpu_sample(&nv12)?
        } else {
            self.make_cpu_sample(&nv12)?
        };
        // SAFETY: sample timing setters and input submission on a configured MFT.
        unsafe {
            sample
                .SetSampleTime(pts_us * 10)
                .map_err(|e| self.map(e, "SetSampleTime"))?;
            sample
                .SetSampleDuration(duration_us * 10)
                .map_err(|e| self.map(e, "SetSampleDuration"))?;
            match self.transform.ProcessInput(0, &sample, 0) {
                Ok(()) => {}
                Err(e) if e.code() == MF_E_NOTACCEPTING => {
                    self.dropped += 1;
                    return Ok(());
                }
                Err(e) => return Err(self.map(e, "ProcessInput")),
            }
        }
        self.in_flight += 1;
        if self.events.is_some() {
            self.need_input = self.need_input.saturating_sub(1);
        } else {
            let mut out = Vec::new();
            while self.process_output(&mut out)? {}
            self.pending.extend(out);
        }
        Ok(())
    }

    fn drain(&mut self, out: &mut Vec<EncodedPacket>) -> Result<(), PipelineError> {
        out.append(&mut self.pending);
        self.pump(out, None)
    }

    fn flush(&mut self, out: &mut Vec<EncodedPacket>) -> Result<(), PipelineError> {
        out.append(&mut self.pending);
        // SAFETY: end-of-stream and drain messages on a streaming MFT.
        unsafe {
            let _ = self
                .transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
            self.transform
                .ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0)
                .map_err(|e| self.map(e, "COMMAND_DRAIN"))?;
        }
        if self.events.is_some() {
            self.drained = false;
            let deadline = Instant::now() + Duration::from_secs(2);
            self.pump(out, Some((deadline, |s| s.drained)))?;
        } else {
            while self.process_output(out)? {}
        }
        Ok(())
    }
}

impl Drop for MfEncoder {
    fn drop(&mut self) {
        // SAFETY: final streaming notification; errors are irrelevant during teardown.
        unsafe {
            let _ = self
                .transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0);
        }
        if let Ok(shutdown) = self.transform.cast::<IMFShutdown>() {
            // SAFETY: async MFTs must be shut down to release their worker threads.
            let _ = unsafe { shutdown.Shutdown() };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use csl_contracts::settings::Resolution;

    #[test]
    fn vendor_parsing() {
        assert_eq!(parse_vendor("VEN_10DE"), Some(VENDOR_NVIDIA));
        assert_eq!(parse_vendor("ven_1002"), Some(VENDOR_AMD));
        assert_eq!(parse_vendor("VEN_8086&DEV_1234"), Some(VENDOR_INTEL));
        assert_eq!(parse_vendor("bogus"), None);
    }

    #[test]
    fn encoder_vendors() {
        assert_eq!(
            encoder_vendor(Some(VENDOR_NVIDIA), "NVIDIA H.264 Encoder MFT"),
            EncoderVendor::Nvidia
        );
        assert_eq!(encoder_vendor(Some(0x1234), "x"), EncoderVendor::Other);
        assert_eq!(
            encoder_vendor(None, "H264 Encoder MFT (Microsoft)"),
            EncoderVendor::Microsoft
        );
        assert_eq!(encoder_vendor(None, "Some codec"), EncoderVendor::Other);
    }

    /// Needs Media Foundation encoders (absent on Windows N / Server Core without the Media
    /// Feature Pack): skips with a reason instead of failing.
    #[test]
    fn lists_encoders_when_present() {
        let list = list_encoders();
        if list.is_empty() {
            eprintln!("SKIP lists_encoders_when_present: no H.264/HEVC encoder MFT registered");
            return;
        }
        for e in &list {
            eprintln!("{e:?}");
            assert!(!e.codecs.is_empty() && !e.name.is_empty() && !e.id.is_empty());
        }
        let mut ids: Vec<&str> = list.iter().map(|e| e.id.as_str()).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), list.len(), "one entry per MFT");
        // Hardware entries come first.
        let first_sw = list.iter().position(|e| !e.hardware).unwrap_or(list.len());
        assert!(list[first_sw..].iter().all(|e| !e.hardware));
    }

    #[test]
    fn output_sizes() {
        let mut s = VideoSettings::default();
        assert_eq!(output_size(&s, (1921, 1081)), (1920, 1080));
        s.resolution = Resolution::Fit {
            width: 1280,
            height: 720,
        };
        assert_eq!(output_size(&s, (2560, 1440)), (1280, 720));
        assert_eq!(output_size(&s, (3440, 1440)), (1280, 534));
        assert_eq!(output_size(&s, (800, 600)), (800, 600));
    }
}
