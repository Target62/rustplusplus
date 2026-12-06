//! Direct3D 11 device creation and device-removed detection.

use crate::engine::PipelineError;
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL, D3D_FEATURE_LEVEL_11_0,
    D3D_FEATURE_LEVEL_11_1,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_SDK_VERSION,
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Multithread,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_ERROR_DEVICE_HUNG, DXGI_ERROR_DEVICE_REMOVED, DXGI_ERROR_DEVICE_RESET,
    DXGI_ERROR_DRIVER_INTERNAL_ERROR, DXGI_ERROR_NOT_FOUND, IDXGIAdapter, IDXGIAdapter1,
    IDXGIFactory1,
};
use windows::Win32::Graphics::Gdi::HMONITOR;
use windows::core::Interface;

/// PCI vendor ids.
pub const VENDOR_NVIDIA: u32 = 0x10de;
pub const VENDOR_AMD: u32 = 0x1002;
pub const VENDOR_INTEL: u32 = 0x8086;

/// A D3D11 device plus the facts the encoder selection needs.
#[derive(Clone)]
pub struct Gpu {
    pub device: ID3D11Device,
    pub context: ID3D11DeviceContext,
    pub vendor_id: u32,
    pub adapter_name: String,
    pub adapter_luid: u64,
}

/// The adapter whose output drives `monitor` (the game's display), if any.
fn adapter_for_monitor(factory: &IDXGIFactory1, monitor: HMONITOR) -> Option<IDXGIAdapter1> {
    let mut i = 0;
    loop {
        // SAFETY: EnumAdapters1 returns DXGI_ERROR_NOT_FOUND past the last adapter.
        let adapter = match unsafe { factory.EnumAdapters1(i) } {
            Ok(a) => a,
            Err(e) if e.code() == DXGI_ERROR_NOT_FOUND => return None,
            Err(_) => return None,
        };
        let mut j = 0;
        // SAFETY: EnumOutputs/GetDesc are plain queries on a valid adapter/output.
        while let Ok(output) = unsafe { adapter.EnumOutputs(j) } {
            if let Ok(desc) = unsafe { output.GetDesc() }
                && desc.Monitor == monitor
            {
                return Some(adapter);
            }
            j += 1;
        }
        i += 1;
    }
}

/// Create a BGRA + video capable, multithread-protected device on the adapter driving
/// `monitor` (falls back to the default hardware adapter).
pub fn create_device(monitor: Option<HMONITOR>) -> Result<Gpu, PipelineError> {
    // SAFETY: CreateDXGIFactory1 has no preconditions.
    let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1() }
        .map_err(|e| PipelineError::Capture(format!("CreateDXGIFactory1: {e}")))?;
    let adapter: Option<IDXGIAdapter> = monitor
        .and_then(|m| adapter_for_monitor(&factory, m))
        .and_then(|a| a.cast().ok());
    let levels = [D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0];
    let mut device: Option<ID3D11Device> = None;
    let mut context: Option<ID3D11DeviceContext> = None;
    let mut level = D3D_FEATURE_LEVEL::default();
    let flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT;
    // SAFETY: all out pointers reference live locals; with an explicit adapter the driver
    // type must be UNKNOWN, otherwise HARDWARE selects the default adapter.
    unsafe {
        D3D11CreateDevice(
            adapter.as_ref(),
            if adapter.is_some() {
                D3D_DRIVER_TYPE_UNKNOWN
            } else {
                D3D_DRIVER_TYPE_HARDWARE
            },
            HMODULE::default(),
            flags,
            Some(&levels),
            D3D11_SDK_VERSION,
            Some(&mut device),
            Some(&mut level),
            Some(&mut context),
        )
    }
    .map_err(|e| PipelineError::Capture(format!("D3D11CreateDevice: {e}")))?;
    let (Some(device), Some(context)) = (device, context) else {
        return Err(PipelineError::Capture(
            "D3D11CreateDevice returned null".into(),
        ));
    };
    // Media Foundation encoders use the device from their own worker threads.
    if let Ok(mt) = device.cast::<ID3D11Multithread>() {
        // SAFETY: enabling multithread protection is always valid on a live device.
        let _ = unsafe { mt.SetMultithreadProtected(true) };
    }
    let dxgi_adapter = match adapter.and_then(|a| a.cast::<IDXGIAdapter1>().ok()) {
        Some(a) => Some(a),
        None => device
            .cast::<windows::Win32::Graphics::Dxgi::IDXGIDevice>()
            .ok()
            // SAFETY: GetAdapter/cast are plain queries on a live DXGI device.
            .and_then(|d| unsafe { d.GetAdapter() }.ok())
            .and_then(|a| a.cast::<IDXGIAdapter1>().ok()),
    };
    // SAFETY: GetDesc1 is a plain query.
    let desc = dxgi_adapter.and_then(|a| unsafe { a.GetDesc1() }.ok());
    let (vendor_id, adapter_name, adapter_luid) = match desc {
        Some(d) => {
            let len = d
                .Description
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(d.Description.len());
            (
                d.VendorId,
                String::from_utf16_lossy(&d.Description[..len]),
                (u64::from(d.AdapterLuid.HighPart as u32) << 32) | u64::from(d.AdapterLuid.LowPart),
            )
        }
        None => (0, "unknown adapter".into(), 0),
    };
    tracing::info!(adapter = %adapter_name, vendor = format!("{vendor_id:04x}"), ?level, "D3D11 device created");
    Ok(Gpu {
        device,
        context,
        vendor_id,
        adapter_name,
        adapter_luid,
    })
}

/// Whether an HRESULT means the GPU device is gone.
pub fn is_device_lost(code: windows::core::HRESULT) -> bool {
    code == DXGI_ERROR_DEVICE_REMOVED
        || code == DXGI_ERROR_DEVICE_RESET
        || code == DXGI_ERROR_DEVICE_HUNG
        || code == DXGI_ERROR_DRIVER_INTERNAL_ERROR
}

/// Classify a failure: device removal (from the error itself or the device state) becomes
/// [`PipelineError::DeviceRemoved`], everything else `other(msg)`.
pub fn classify(
    device: &ID3D11Device,
    e: &windows::core::Error,
    what: &str,
    other: fn(String) -> PipelineError,
) -> PipelineError {
    // SAFETY: GetDeviceRemovedReason is a plain query on a live device.
    let removed = unsafe { device.GetDeviceRemovedReason() };
    if is_device_lost(e.code()) {
        return PipelineError::DeviceRemoved(format!("{what}: {e}"));
    }
    if let Err(r) = removed {
        return PipelineError::DeviceRemoved(format!("{what}: {e} (device removed: {r})"));
    }
    other(format!("{what}: {e}"))
}
