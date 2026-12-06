//! Endpoint enumeration (`IMMDeviceEnumerator`) and hot-plug notifications
//! (`IMMNotificationClient`).

use super::{ComGuard, win_err};
use crate::devices::{AudioDevice, DeviceKind};
use crate::error::{AudioError, Result};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::Media::Audio::{
    DEVICE_STATE, DEVICE_STATE_ACTIVE, EDataFlow, ERole, IMMDevice, IMMDeviceEnumerator,
    IMMEndpoint, IMMNotificationClient, IMMNotificationClient_Impl, MMDeviceEnumerator, eAll,
    eCapture, eConsole, eRender,
};
use windows::Win32::System::Com::StructuredStorage::{PropVariantClear, PropVariantToStringAlloc};
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance, CoTaskMemFree, STGM_READ};
use windows::core::{Interface, PCWSTR, PWSTR};
use windows_core::implement;

pub(crate) fn enumerator() -> Result<IMMDeviceEnumerator> {
    // SAFETY: standard COM activation of the MMDevice enumerator; COM is initialised by the
    // caller (ComGuard).
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
        .map_err(win_err("CoCreateInstance(MMDeviceEnumerator)"))
}

/// Take ownership of a COM-allocated wide string.
fn take_pwstr(p: PWSTR) -> String {
    if p.is_null() {
        return String::new();
    }
    // SAFETY: `p` is a NUL-terminated string allocated with CoTaskMemAlloc by the API that
    // returned it; it is read once and freed exactly once here.
    unsafe {
        let s = p.to_string().unwrap_or_default();
        CoTaskMemFree(Some(p.0 as *const _));
        s
    }
}

pub(crate) fn device_id(device: &IMMDevice) -> Result<String> {
    // SAFETY: GetId returns a CoTaskMem string we own.
    let p = unsafe { device.GetId() }.map_err(win_err("IMMDevice::GetId"))?;
    Ok(take_pwstr(p))
}

pub(crate) fn friendly_name(device: &IMMDevice) -> String {
    // SAFETY: read-only property store access; the PROPVARIANT is cleared after use.
    unsafe {
        let Ok(store) = device.OpenPropertyStore(STGM_READ) else {
            return String::new();
        };
        let key: *const PROPERTYKEY = &PKEY_Device_FriendlyName;
        let Ok(mut value) = store.GetValue(key) else {
            return String::new();
        };
        let name = PropVariantToStringAlloc(&value)
            .map(take_pwstr)
            .unwrap_or_default();
        let _ = PropVariantClear(&mut value);
        name
    }
}

fn default_id(en: &IMMDeviceEnumerator, flow: EDataFlow) -> Option<String> {
    // SAFETY: plain COM call; absence of a default device is an error we map to None.
    let dev = unsafe { en.GetDefaultAudioEndpoint(flow, eConsole) }.ok()?;
    device_id(&dev).ok()
}

/// Enumerate active endpoints of both directions.
pub fn list_devices() -> Result<Vec<AudioDevice>> {
    let _com = ComGuard::init_mta();
    let en = enumerator()?;
    let default_out = default_id(&en, eRender);
    let default_in = default_id(&en, eCapture);
    // SAFETY: plain COM calls on a valid enumerator / collection.
    let collection = unsafe { en.EnumAudioEndpoints(eAll, DEVICE_STATE_ACTIVE) }
        .map_err(win_err("EnumAudioEndpoints"))?;
    // SAFETY: as above.
    let count = unsafe { collection.GetCount() }.map_err(win_err("GetCount"))?;
    let mut out = Vec::with_capacity(count as usize);
    for i in 0..count {
        // SAFETY: index is within GetCount().
        let Ok(device) = (unsafe { collection.Item(i) }) else {
            continue;
        };
        let Ok(id) = device_id(&device) else { continue };
        let kind = device
            .cast::<IMMEndpoint>()
            .ok()
            // SAFETY: plain COM call.
            .and_then(|ep| unsafe { ep.GetDataFlow() }.ok())
            .map(|f| {
                if f == eCapture {
                    DeviceKind::Input
                } else {
                    DeviceKind::Output
                }
            })
            .unwrap_or(DeviceKind::Output);
        let is_default = match kind {
            DeviceKind::Input => default_in.as_deref() == Some(id.as_str()),
            DeviceKind::Output => default_out.as_deref() == Some(id.as_str()),
        };
        out.push(AudioDevice {
            name: friendly_name(&device),
            id,
            kind,
            is_default,
        });
    }
    Ok(out)
}

/// Resolve the endpoint to open: the requested id if it is present and active, otherwise the
/// default console endpoint of `flow`. Returns the device and whether it is the fallback.
pub(crate) fn resolve_endpoint(
    en: &IMMDeviceEnumerator,
    requested: Option<&str>,
    flow: EDataFlow,
) -> Result<(IMMDevice, bool)> {
    if let Some(id) = requested {
        let wide: Vec<u16> = id.encode_utf16().chain(std::iter::once(0)).collect();
        // SAFETY: `wide` is NUL-terminated and outlives the call.
        if let Ok(dev) = unsafe { en.GetDevice(PCWSTR(wide.as_ptr())) } {
            // SAFETY: plain COM call.
            let state = unsafe { dev.GetState() }.unwrap_or(DEVICE_STATE(0));
            if state == DEVICE_STATE_ACTIVE {
                return Ok((dev, false));
            }
        }
    }
    // SAFETY: plain COM call.
    let dev = unsafe { en.GetDefaultAudioEndpoint(flow, eConsole) }
        .map_err(|e| AudioError::DeviceLost(format!("no default audio endpoint: {e}")))?;
    Ok((dev, requested.is_some()))
}

/// What the capture thread is currently bound to, for notification filtering.
#[derive(Debug, Default, Clone)]
pub(crate) struct Binding {
    /// Endpoint id currently opened.
    pub current_id: Option<String>,
    /// Endpoint id the user selected (None = follow the default).
    pub requested_id: Option<String>,
    /// We are on the default device because the requested one was unavailable.
    pub on_fallback: bool,
    pub flow: Option<EDataFlow>,
}

/// `IMMNotificationClient` that raises `reopen` when the bound endpoint changes.
#[implement(IMMNotificationClient)]
pub(crate) struct DeviceNotifier {
    pub reopen: Arc<AtomicBool>,
    pub binding: Arc<Mutex<Binding>>,
}

impl DeviceNotifier {
    fn binding(&self) -> Binding {
        match self.binding.lock() {
            Ok(b) => b.clone(),
            Err(p) => p.into_inner().clone(),
        }
    }

    fn is_current(&self, id: &PCWSTR) -> bool {
        // SAFETY: the OS passes a valid NUL-terminated string for the callback duration.
        let id = unsafe { id.to_string() }.unwrap_or_default();
        self.binding().current_id.as_deref() == Some(id.as_str())
    }

    fn is_requested(&self, id: &PCWSTR) -> bool {
        // SAFETY: as above.
        let id = unsafe { id.to_string() }.unwrap_or_default();
        self.binding().requested_id.as_deref() == Some(id.as_str())
    }

    fn raise(&self, why: &str) {
        tracing::info!(reason = why, "audio endpoint change → reopen");
        self.reopen.store(true, Ordering::SeqCst);
    }
}

impl IMMNotificationClient_Impl for DeviceNotifier_Impl {
    fn OnDeviceStateChanged(&self, id: &PCWSTR, state: DEVICE_STATE) -> windows::core::Result<()> {
        if state != DEVICE_STATE_ACTIVE && self.is_current(id) {
            self.raise("bound endpoint no longer active");
        } else if state == DEVICE_STATE_ACTIVE
            && self.binding().on_fallback
            && self.is_requested(id)
        {
            self.raise("selected endpoint became active again");
        }
        Ok(())
    }

    fn OnDeviceAdded(&self, id: &PCWSTR) -> windows::core::Result<()> {
        if self.binding().on_fallback && self.is_requested(id) {
            self.raise("selected endpoint added");
        }
        Ok(())
    }

    fn OnDeviceRemoved(&self, id: &PCWSTR) -> windows::core::Result<()> {
        if self.is_current(id) {
            self.raise("bound endpoint removed");
        }
        Ok(())
    }

    fn OnDefaultDeviceChanged(
        &self,
        flow: EDataFlow,
        role: ERole,
        _id: &PCWSTR,
    ) -> windows::core::Result<()> {
        let b = self.binding();
        let follows_default = b.requested_id.is_none() || b.on_fallback;
        if follows_default && b.flow == Some(flow) && role == eConsole {
            self.raise("default endpoint changed");
        }
        Ok(())
    }

    fn OnPropertyValueChanged(
        &self,
        _id: &PCWSTR,
        _key: &PROPERTYKEY,
    ) -> windows::core::Result<()> {
        Ok(())
    }
}

/// Registration of a [`DeviceNotifier`]; unregisters on drop.
pub(crate) struct NotifierRegistration {
    enumerator: IMMDeviceEnumerator,
    client: IMMNotificationClient,
}

impl NotifierRegistration {
    pub(crate) fn register(reopen: Arc<AtomicBool>, binding: Arc<Mutex<Binding>>) -> Result<Self> {
        let enumerator = enumerator()?;
        let client: IMMNotificationClient = DeviceNotifier { reopen, binding }.into();
        // SAFETY: registers a valid COM object; it is unregistered in Drop before release.
        unsafe { enumerator.RegisterEndpointNotificationCallback(&client) }
            .map_err(win_err("RegisterEndpointNotificationCallback"))?;
        Ok(Self { enumerator, client })
    }
}

impl Drop for NotifierRegistration {
    fn drop(&mut self) {
        // SAFETY: unregisters the exact object registered in `register`.
        let _ = unsafe {
            self.enumerator
                .UnregisterEndpointNotificationCallback(&self.client)
        };
    }
}

/// Windows-only: enumerates real endpoints. Hosted CI runners usually have none; the test
/// then skips with a printed reason.
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_endpoints_when_present() {
        let devices = match list_devices() {
            Ok(d) if !d.is_empty() => d,
            Ok(_) => {
                eprintln!("SKIPPED list_devices test: no active audio endpoints on this machine");
                return;
            }
            Err(e) => {
                eprintln!("SKIPPED list_devices test: audio enumeration unavailable ({e})");
                return;
            }
        };
        for kind in [DeviceKind::Input, DeviceKind::Output] {
            let defaults = devices
                .iter()
                .filter(|d| d.kind == kind && d.is_default)
                .count();
            assert!(defaults <= 1, "{kind:?}: {defaults} defaults");
        }
        assert!(devices.iter().all(|d| !d.id.is_empty()));
        assert_eq!(crate::list_devices().len(), devices.len());
    }
}
