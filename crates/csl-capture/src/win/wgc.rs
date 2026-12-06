//! Windows.Graphics.Capture source.
//!
//! Captures through the OS compositor only: no injection, no hooks, no access to the game
//! process. Frames arrive on a free-threaded frame pool; the `FrameArrived` handler only
//! signals a condition variable, and the capture thread copies the newest frame into one of
//! its own BGRA textures (GPU copy) so pool buffers are returned immediately.

use super::d3d::{Gpu, classify};
use super::window;
use crate::clock::hundred_ns_to_us;
use crate::engine::{CaptureEvent, CaptureInfo, CaptureSource, CapturedFrame, PipelineError};
use csl_contracts::settings::{CaptureTarget, VideoSettings};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;
use windows::Foundation::TypedEventHandler;
use windows::Graphics::Capture::{
    Direct3D11CaptureFrame, Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession,
};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Graphics::SizeInt32;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_BOX, D3D11_TEXTURE2D_DESC,
    D3D11_USAGE_DEFAULT, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::Graphics::Gdi::{MONITOR_DEFAULTTONEAREST, MonitorFromWindow};
use windows::Win32::System::WinRT::Direct3D11::{
    CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::core::{IInspectable, Interface, Ref};

/// Number of frame-pool buffers (WGC recommends 1–3).
const POOL_BUFFERS: i32 = 2;
/// Own BGRA copies kept in rotation. The engine holds the latest one for duplicates while
/// the next frame is copied into another.
const COPY_TEXTURES: usize = 3;

/// A captured frame: an owned BGRA texture on the capture device.
#[derive(Clone)]
pub struct WgcFrame {
    pub texture: ID3D11Texture2D,
    pub width: u32,
    pub height: u32,
}

#[derive(Default)]
struct SignalState {
    arrived: u64,
    closed: bool,
}

type Signal = Arc<(Mutex<SignalState>, Condvar)>;

pub struct WgcSource {
    pub(crate) gpu: Gpu,
    item: GraphicsCaptureItem,
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    winrt_device: IDirect3DDevice,
    signal: Signal,
    seen: u64,
    frame_token: i64,
    closed_token: i64,
    pool_size: SizeInt32,
    copies: Vec<Option<(ID3D11Texture2D, u32, u32)>>,
    next_copy: usize,
    target_process: Option<String>,
}

fn capture_err(e: windows::core::Error, what: &str) -> PipelineError {
    PipelineError::Capture(format!("{what}: {e}"))
}

impl WgcSource {
    /// Open the configured target. A missing game window is `TargetUnavailable`.
    pub fn open(settings: &VideoSettings) -> Result<Self, PipelineError> {
        if !GraphicsCaptureSession::IsSupported().unwrap_or(false) {
            return Err(PipelineError::Capture(
                "Windows.Graphics.Capture is not supported on this system (Windows 10 1903+ required)"
                    .into(),
            ));
        }
        let interop = windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()
            .map_err(|e| capture_err(e, "IGraphicsCaptureItemInterop"))?;
        let (item, monitor, target_process) = match &settings.capture_target {
            CaptureTarget::GameWindow { exe_name } => {
                let w = window::find_game_window(exe_name).ok_or_else(|| {
                    PipelineError::TargetUnavailable(format!("no visible window of {exe_name}"))
                })?;
                // SAFETY: `w.hwnd` was just returned by EnumWindows; MonitorFromWindow
                // tolerates stale handles by returning the nearest monitor.
                let monitor = unsafe { MonitorFromWindow(w.hwnd, MONITOR_DEFAULTTONEAREST) };
                // SAFETY: CreateForWindow validates the handle and fails cleanly.
                let item = match unsafe { interop.CreateForWindow::<GraphicsCaptureItem>(w.hwnd) } {
                    Ok(i) => i,
                    Err(e) => {
                        // Fallback: the monitor showing the game (only while it is running).
                        tracing::warn!(error = %e, "window capture failed; capturing the game's monitor");
                        // SAFETY: as above, for the monitor handle.
                        unsafe { interop.CreateForMonitor::<GraphicsCaptureItem>(monitor) }
                            .map_err(|e| capture_err(e, "CreateForMonitor"))?
                    }
                };
                (item, Some(monitor), Some(exe_name.clone()))
            }
            CaptureTarget::Monitor { index } => {
                let mons = window::monitors();
                let (hmon, _, _) = *mons.get(*index as usize).ok_or_else(|| {
                    PipelineError::TargetUnavailable(format!("monitor {index} not present"))
                })?;
                // SAFETY: `hmon` comes from EnumDisplayMonitors.
                let item = unsafe { interop.CreateForMonitor::<GraphicsCaptureItem>(hmon) }
                    .map_err(|e| capture_err(e, "CreateForMonitor"))?;
                (item, Some(hmon), None)
            }
        };
        let gpu = super::d3d::create_device(monitor)?;
        let dxgi: IDXGIDevice = gpu
            .device
            .cast()
            .map_err(|e| capture_err(e, "IDXGIDevice"))?;
        // SAFETY: `dxgi` is a live DXGI device.
        let winrt_device: IDirect3DDevice = unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi) }
            .and_then(|i: IInspectable| i.cast())
            .map_err(|e| capture_err(e, "CreateDirect3D11DeviceFromDXGIDevice"))?;
        let size = item.Size().map_err(|e| capture_err(e, "item size"))?;
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
            &winrt_device,
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            POOL_BUFFERS,
            size,
        )
        .map_err(|e| {
            classify(
                &gpu.device,
                &e,
                "CreateFreeThreaded",
                PipelineError::Capture,
            )
        })?;
        let session = pool
            .CreateCaptureSession(&item)
            .map_err(|e| capture_err(e, "CreateCaptureSession"))?;
        // Optional features (Windows 10 2004+ / Windows 11): ignore when unavailable.
        if let Err(e) = session.SetIsCursorCaptureEnabled(settings.capture_cursor) {
            tracing::debug!(error = %e, "IsCursorCaptureEnabled unsupported");
        }
        if let Err(e) = session.SetIsBorderRequired(false) {
            tracing::debug!(error = %e, "IsBorderRequired unsupported");
        }
        let signal: Signal = Arc::new((Mutex::new(SignalState::default()), Condvar::new()));
        let s = signal.clone();
        let frame_token = pool
            .FrameArrived(&TypedEventHandler::new(
                move |_: Ref<Direct3D11CaptureFramePool>, _: Ref<IInspectable>| {
                    let (m, cv) = &*s;
                    m.lock().unwrap_or_else(|e| e.into_inner()).arrived += 1;
                    cv.notify_one();
                    Ok(())
                },
            ))
            .map_err(|e| capture_err(e, "FrameArrived"))?;
        let s = signal.clone();
        let closed_token = item
            .Closed(&TypedEventHandler::new(
                move |_: Ref<GraphicsCaptureItem>, _: Ref<IInspectable>| {
                    let (m, cv) = &*s;
                    m.lock().unwrap_or_else(|e| e.into_inner()).closed = true;
                    cv.notify_one();
                    Ok(())
                },
            ))
            .map_err(|e| capture_err(e, "Closed"))?;
        session
            .StartCapture()
            .map_err(|e| capture_err(e, "StartCapture"))?;
        tracing::info!(
            width = size.Width,
            height = size.Height,
            target = ?target_process,
            "WGC capture started"
        );
        Ok(Self {
            gpu,
            item,
            pool,
            session,
            winrt_device,
            signal,
            seen: 0,
            frame_token,
            closed_token,
            pool_size: size,
            copies: vec![None; COPY_TEXTURES],
            next_copy: 0,
            target_process,
        })
    }

    pub fn size(&self) -> (u32, u32) {
        (
            self.pool_size.Width.max(0) as u32,
            self.pool_size.Height.max(0) as u32,
        )
    }

    fn copy_texture(&mut self, w: u32, h: u32) -> Result<ID3D11Texture2D, PipelineError> {
        let slot = self.next_copy;
        self.next_copy = (self.next_copy + 1) % COPY_TEXTURES;
        if let Some((t, tw, th)) = &self.copies[slot]
            && *tw == w
            && *th == h
        {
            return Ok(t.clone());
        }
        let desc = D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let mut tex = None;
        // SAFETY: `desc` is fully initialised; the out pointer references a live local.
        unsafe { self.gpu.device.CreateTexture2D(&desc, None, Some(&mut tex)) }.map_err(|e| {
            classify(
                &self.gpu.device,
                &e,
                "CreateTexture2D",
                PipelineError::Capture,
            )
        })?;
        let tex =
            tex.ok_or_else(|| PipelineError::Capture("CreateTexture2D returned null".into()))?;
        self.copies[slot] = Some((tex.clone(), w, h));
        Ok(tex)
    }

    fn process(
        &mut self,
        frame: Direct3D11CaptureFrame,
    ) -> Result<CapturedFrame<WgcFrame>, PipelineError> {
        let content = frame
            .ContentSize()
            .map_err(|e| capture_err(e, "ContentSize"))?;
        if content.Width != self.pool_size.Width || content.Height != self.pool_size.Height {
            // The window was resized: future frames use the new size. The encoder scales
            // every frame to its fixed output size, so the session continues.
            tracing::info!(
                w = content.Width,
                h = content.Height,
                "capture size changed"
            );
            self.pool
                .Recreate(
                    &self.winrt_device,
                    DirectXPixelFormat::B8G8R8A8UIntNormalized,
                    POOL_BUFFERS,
                    content,
                )
                .map_err(|e| classify(&self.gpu.device, &e, "Recreate", PipelineError::Capture))?;
            self.pool_size = content;
        }
        let ts = frame
            .SystemRelativeTime()
            .map_err(|e| capture_err(e, "SystemRelativeTime"))?;
        let surface = frame.Surface().map_err(|e| capture_err(e, "Surface"))?;
        let access: IDirect3DDxgiInterfaceAccess = surface
            .cast()
            .map_err(|e| capture_err(e, "IDirect3DDxgiInterfaceAccess"))?;
        // SAFETY: the surface wraps an ID3D11Texture2D owned by the frame pool, valid until
        // the frame is closed below.
        let src: ID3D11Texture2D = unsafe { access.GetInterface() }
            .map_err(|e| capture_err(e, "GetInterface(ID3D11Texture2D)"))?;
        let mut src_desc = D3D11_TEXTURE2D_DESC::default();
        // SAFETY: GetDesc writes into a valid local.
        unsafe { src.GetDesc(&mut src_desc) };
        let w = (content.Width.max(1) as u32).min(src_desc.Width);
        let h = (content.Height.max(1) as u32).min(src_desc.Height);
        let dst = self.copy_texture(w, h)?;
        let region = D3D11_BOX {
            left: 0,
            top: 0,
            front: 0,
            right: w,
            bottom: h,
            back: 1,
        };
        // SAFETY: both textures live on `gpu.device`, have the same format, and `region`
        // lies within the source; the immediate context is only used on this thread.
        unsafe {
            self.gpu
                .context
                .CopySubresourceRegion(&dst, 0, 0, 0, 0, &src, 0, Some(&region))
        };
        let _ = frame.Close();
        Ok(CapturedFrame {
            ts_us: hundred_ns_to_us(ts.Duration),
            width: w,
            height: h,
            frame: WgcFrame {
                texture: dst,
                width: w,
                height: h,
            },
        })
    }
}

impl CaptureSource for WgcSource {
    type Frame = WgcFrame;

    fn info(&self) -> CaptureInfo {
        let (width, height) = self.size();
        CaptureInfo {
            width,
            height,
            target_process: self.target_process.clone(),
        }
    }

    fn next_frame(&mut self, timeout: Duration) -> Result<CaptureEvent<WgcFrame>, PipelineError> {
        {
            let (m, cv) = &*self.signal;
            let guard = m.lock().unwrap_or_else(|e| e.into_inner());
            let seen = self.seen;
            let (guard, _) = cv
                .wait_timeout_while(guard, timeout, |s| s.arrived == seen && !s.closed)
                .unwrap_or_else(|e| e.into_inner());
            if guard.closed {
                return Ok(CaptureEvent::TargetLost);
            }
            self.seen = guard.arrived;
        }
        // Take the newest available frame; older ones are superseded (the pacer would drop
        // them anyway).
        let mut latest: Option<Direct3D11CaptureFrame> = None;
        while let Ok(f) = self.pool.TryGetNextFrame() {
            if let Some(old) = latest.replace(f) {
                let _ = old.Close();
            }
        }
        match latest {
            Some(f) => Ok(CaptureEvent::Frame(self.process(f)?)),
            None => {
                // SAFETY: plain query; detects TDR/driver resets while the scene is static.
                if let Err(e) = unsafe { self.gpu.device.GetDeviceRemovedReason() } {
                    return Err(PipelineError::DeviceRemoved(format!("capture device: {e}")));
                }
                Ok(CaptureEvent::Timeout)
            }
        }
    }
}

impl Drop for WgcSource {
    fn drop(&mut self) {
        let _ = self.pool.RemoveFrameArrived(self.frame_token);
        let _ = self.item.RemoveClosed(self.closed_token);
        let _ = self.session.Close();
        let _ = self.pool.Close();
    }
}
