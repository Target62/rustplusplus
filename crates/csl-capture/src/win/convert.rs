//! GPU colour conversion and scaling: BGRA (captured) → NV12 (encoder input) with the D3D11
//! video processor. Frames never leave the GPU.
//!
//! Colour: full-range sRGB/BT.709 RGB in, BT.709 limited-range (16–235) YCbCr out, which is
//! what the encoder output type advertises in its VUI. The picture is scaled to fit the fixed
//! output size preserving aspect ratio (black bars) so window resizes never change the
//! encoded stream.

use super::d3d::{Gpu, classify};
use super::wgc::WgcFrame;
use crate::engine::PipelineError;
use std::mem::ManuallyDrop;
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_BIND_VIDEO_ENCODER, D3D11_TEX2D_VPIV, D3D11_TEX2D_VPOV,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_VIDEO_COLOR, D3D11_VIDEO_COLOR_0,
    D3D11_VIDEO_COLOR_RGBA, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
    D3D11_VIDEO_PROCESSOR_COLOR_SPACE, D3D11_VIDEO_PROCESSOR_CONTENT_DESC,
    D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC, D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0,
    D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC, D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0,
    D3D11_VIDEO_PROCESSOR_STREAM, D3D11_VIDEO_USAGE_OPTIMAL_SPEED, D3D11_VPIV_DIMENSION_TEXTURE2D,
    D3D11_VPOV_DIMENSION_TEXTURE2D, ID3D11Texture2D, ID3D11VideoContext, ID3D11VideoDevice,
    ID3D11VideoProcessor, ID3D11VideoProcessorEnumerator, ID3D11VideoProcessorInputView,
    ID3D11VideoProcessorOutputView,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_NV12, DXGI_RATIONAL, DXGI_SAMPLE_DESC};
use windows::core::Interface;

/// D3D11_VIDEO_PROCESSOR_COLOR_SPACE bit layout: Usage:1, RGB_Range:1, YCbCr_Matrix:1,
/// YCbCr_xvYCC:1, Nominal_Range:2.
const CS_INPUT_RGB_FULL_709: u32 = 1 << 2;
const CS_OUTPUT_YUV_709_LIMITED: u32 = (1 << 2) | (1 << 4);

pub struct VideoConverter {
    gpu: Gpu,
    vdev: ID3D11VideoDevice,
    vctx: ID3D11VideoContext,
    fps: u32,
    out_w: u32,
    out_h: u32,
    in_size: (u32, u32),
    enumerator: ID3D11VideoProcessorEnumerator,
    processor: ID3D11VideoProcessor,
    outputs: Vec<(ID3D11Texture2D, ID3D11VideoProcessorOutputView)>,
    next_output: usize,
    /// Input views keyed by texture pointer (the capture source rotates a few textures).
    input_views: Vec<(usize, ID3D11VideoProcessorInputView)>,
}

fn vp_err(gpu: &Gpu, e: windows::core::Error, what: &str) -> PipelineError {
    classify(&gpu.device, &e, what, PipelineError::Encoder)
}

impl VideoConverter {
    /// `pool` NV12 output textures are rotated; it must exceed the number of frames the
    /// encoder can hold at once.
    pub fn new(
        gpu: &Gpu,
        in_size: (u32, u32),
        out_size: (u32, u32),
        fps: u32,
        pool: usize,
    ) -> Result<Self, PipelineError> {
        let vdev: ID3D11VideoDevice = gpu
            .device
            .cast()
            .map_err(|e| vp_err(gpu, e, "ID3D11VideoDevice"))?;
        let vctx: ID3D11VideoContext = gpu
            .context
            .cast()
            .map_err(|e| vp_err(gpu, e, "ID3D11VideoContext"))?;
        let (enumerator, processor) = Self::make_processor(gpu, &vdev, in_size, out_size, fps)?;
        let mut c = Self {
            gpu: gpu.clone(),
            vdev,
            vctx,
            fps,
            out_w: out_size.0,
            out_h: out_size.1,
            in_size,
            enumerator,
            processor,
            outputs: Vec::new(),
            next_output: 0,
            input_views: Vec::new(),
        };
        c.configure_processor();
        for _ in 0..pool {
            let tex = c.create_output_texture()?;
            let view = c.output_view(&tex)?;
            c.outputs.push((tex, view));
        }
        Ok(c)
    }

    fn make_processor(
        gpu: &Gpu,
        vdev: &ID3D11VideoDevice,
        in_size: (u32, u32),
        out_size: (u32, u32),
        fps: u32,
    ) -> Result<(ID3D11VideoProcessorEnumerator, ID3D11VideoProcessor), PipelineError> {
        let rate = DXGI_RATIONAL {
            Numerator: fps,
            Denominator: 1,
        };
        let desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            InputFrameRate: rate,
            InputWidth: in_size.0,
            InputHeight: in_size.1,
            OutputFrameRate: rate,
            OutputWidth: out_size.0,
            OutputHeight: out_size.1,
            Usage: D3D11_VIDEO_USAGE_OPTIMAL_SPEED,
        };
        // SAFETY: `desc` is fully initialised.
        let enumerator = unsafe { vdev.CreateVideoProcessorEnumerator(&desc) }
            .map_err(|e| vp_err(gpu, e, "CreateVideoProcessorEnumerator"))?;
        // SAFETY: `enumerator` was created on this video device.
        let processor = unsafe { vdev.CreateVideoProcessor(&enumerator, 0) }
            .map_err(|e| vp_err(gpu, e, "CreateVideoProcessor"))?;
        Ok((enumerator, processor))
    }

    fn configure_processor(&self) {
        let black = D3D11_VIDEO_COLOR {
            Anonymous: D3D11_VIDEO_COLOR_0 {
                RGBA: D3D11_VIDEO_COLOR_RGBA {
                    R: 0.0,
                    G: 0.0,
                    B: 0.0,
                    A: 1.0,
                },
            },
        };
        let input_cs = D3D11_VIDEO_PROCESSOR_COLOR_SPACE {
            _bitfield: CS_INPUT_RGB_FULL_709,
        };
        let output_cs = D3D11_VIDEO_PROCESSOR_COLOR_SPACE {
            _bitfield: CS_OUTPUT_YUV_709_LIMITED,
        };
        // SAFETY: state setters on a live processor; pointers reference live locals.
        unsafe {
            self.vctx
                .VideoProcessorSetOutputBackgroundColor(&self.processor, false, &black);
            self.vctx
                .VideoProcessorSetStreamColorSpace(&self.processor, 0, &input_cs);
            self.vctx
                .VideoProcessorSetOutputColorSpace(&self.processor, &output_cs);
            self.vctx.VideoProcessorSetStreamFrameFormat(
                &self.processor,
                0,
                D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            );
            // No denoise/edge enhancement etc.: deterministic and cheapest.
            self.vctx
                .VideoProcessorSetStreamAutoProcessingMode(&self.processor, 0, false);
        }
    }

    fn create_output_texture(&self) -> Result<ID3D11Texture2D, PipelineError> {
        let mut desc = D3D11_TEXTURE2D_DESC {
            Width: self.out_w,
            Height: self.out_h,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_NV12,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_VIDEO_ENCODER.0) as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let mut tex = None;
        // SAFETY: `desc` is fully initialised; out pointer references a live local.
        let first = unsafe { self.gpu.device.CreateTexture2D(&desc, None, Some(&mut tex)) };
        if first.is_err() {
            // Some drivers reject BIND_VIDEO_ENCODER on NV12; render-target only is enough
            // for MF encoders.
            desc.BindFlags = D3D11_BIND_RENDER_TARGET.0 as u32;
            // SAFETY: as above.
            unsafe { self.gpu.device.CreateTexture2D(&desc, None, Some(&mut tex)) }
                .map_err(|e| vp_err(&self.gpu, e, "CreateTexture2D(NV12)"))?;
        }
        tex.ok_or_else(|| PipelineError::Encoder("CreateTexture2D returned null".into()))
    }

    fn output_view(
        &self,
        tex: &ID3D11Texture2D,
    ) -> Result<ID3D11VideoProcessorOutputView, PipelineError> {
        let desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
            ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
                Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 },
            },
        };
        let mut view = None;
        // SAFETY: `tex` and the enumerator belong to this device; out pointer is live.
        unsafe {
            self.vdev
                .CreateVideoProcessorOutputView(tex, &self.enumerator, &desc, Some(&mut view))
        }
        .map_err(|e| vp_err(&self.gpu, e, "CreateVideoProcessorOutputView"))?;
        view.ok_or_else(|| PipelineError::Encoder("null output view".into()))
    }

    fn input_view(
        &mut self,
        tex: &ID3D11Texture2D,
    ) -> Result<ID3D11VideoProcessorInputView, PipelineError> {
        let key = tex.as_raw() as usize;
        if let Some((_, v)) = self.input_views.iter().find(|(k, _)| *k == key) {
            return Ok(v.clone());
        }
        let desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
            FourCC: 0,
            ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                Texture2D: D3D11_TEX2D_VPIV {
                    MipSlice: 0,
                    ArraySlice: 0,
                },
            },
        };
        let mut view = None;
        // SAFETY: `tex` and the enumerator belong to this device; out pointer is live.
        unsafe {
            self.vdev
                .CreateVideoProcessorInputView(tex, &self.enumerator, &desc, Some(&mut view))
        }
        .map_err(|e| vp_err(&self.gpu, e, "CreateVideoProcessorInputView"))?;
        let view = view.ok_or_else(|| PipelineError::Encoder("null input view".into()))?;
        if self.input_views.len() >= 8 {
            self.input_views.remove(0);
        }
        self.input_views.push((key, view.clone()));
        Ok(view)
    }

    /// Letterboxed destination rectangle of an `in_w`×`in_h` picture.
    pub fn fit_rect(in_w: u32, in_h: u32, out_w: u32, out_h: u32) -> RECT {
        let (iw, ih, ow, oh) = (
            u64::from(in_w.max(1)),
            u64::from(in_h.max(1)),
            u64::from(out_w),
            u64::from(out_h),
        );
        let (dw, dh) = if iw * oh > ow * ih {
            (ow, (ih * ow / iw) & !1)
        } else {
            ((iw * oh / ih) & !1, oh)
        };
        let x = (ow - dw) / 2;
        let y = (oh - dh) / 2;
        RECT {
            left: x as i32,
            top: y as i32,
            right: (x + dw) as i32,
            bottom: (y + dh) as i32,
        }
    }

    /// Convert one captured frame into the next NV12 texture of the pool.
    pub fn convert(&mut self, frame: &WgcFrame) -> Result<ID3D11Texture2D, PipelineError> {
        if (frame.width, frame.height) != self.in_size {
            let (e, p) = Self::make_processor(
                &self.gpu,
                &self.vdev,
                (frame.width, frame.height),
                (self.out_w, self.out_h),
                self.fps,
            )?;
            self.enumerator = e;
            self.processor = p;
            self.in_size = (frame.width, frame.height);
            self.input_views.clear();
            self.configure_processor();
            for i in 0..self.outputs.len() {
                let tex = self.outputs[i].0.clone();
                self.outputs[i].1 = self.output_view(&tex)?;
            }
        }
        let input = self.input_view(&frame.texture)?;
        let (out_tex, out_view) = self.outputs[self.next_output].clone();
        self.next_output = (self.next_output + 1) % self.outputs.len();
        let src = RECT {
            left: 0,
            top: 0,
            right: frame.width as i32,
            bottom: frame.height as i32,
        };
        let dst = Self::fit_rect(frame.width, frame.height, self.out_w, self.out_h);
        let stream = D3D11_VIDEO_PROCESSOR_STREAM {
            Enable: true.into(),
            pInputSurface: ManuallyDrop::new(Some(input)),
            ..Default::default()
        };
        let streams = [stream];
        // SAFETY: views/processor belong to this device; rects reference live locals; the
        // immediate context is only used on the capture thread (and multithread-protected
        // against the encoder's device-manager users).
        let r = unsafe {
            self.vctx
                .VideoProcessorSetStreamSourceRect(&self.processor, 0, true, Some(&src));
            self.vctx
                .VideoProcessorSetStreamDestRect(&self.processor, 0, true, Some(&dst));
            self.vctx
                .VideoProcessorBlt(&self.processor, &out_view, 0, &streams)
        };
        let [mut stream] = streams;
        // SAFETY: release the input view reference held by the stream descriptor exactly
        // once (ManuallyDrop does not drop it automatically).
        unsafe { ManuallyDrop::drop(&mut stream.pInputSurface) };
        r.map_err(|e| vp_err(&self.gpu, e, "VideoProcessorBlt"))?;
        Ok(out_tex)
    }

    pub fn output_size(&self) -> (u32, u32) {
        (self.out_w, self.out_h)
    }
}

#[cfg(test)]
mod tests {
    use super::VideoConverter;

    #[test]
    fn letterbox() {
        let r = VideoConverter::fit_rect(1920, 1080, 1280, 720);
        assert_eq!((r.left, r.top, r.right, r.bottom), (0, 0, 1280, 720));
        let r = VideoConverter::fit_rect(1920, 1200, 1920, 1080);
        assert_eq!((r.top, r.bottom), (0, 1080));
        assert_eq!(r.right - r.left, 1728);
        let r = VideoConverter::fit_rect(2560, 1080, 1920, 1080);
        assert_eq!((r.left, r.right), (0, 1920));
        assert_eq!(r.bottom - r.top, 810);
    }
}
