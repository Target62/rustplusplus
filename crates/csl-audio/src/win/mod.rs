//! Windows backends: WASAPI capture (process loopback, system loopback, microphone), endpoint
//! enumeration / hot-plug, process discovery and the Media Foundation AAC encoder.
//!
//! **Verification status:** this module is type-checked with
//! `cargo check --target x86_64-pc-windows-msvc` in the Linux container but has not been run;
//! see the hardware validation checklist in `docs/agents/AGENT-03-audio.md`.

pub mod capture;
pub mod devices;
pub mod mf_aac;
pub mod process;

use crate::engine::{CaptureSource, EngineOptions};
use crate::error::{AudioError, Result};
use crate::procgroup::ProcessGroup;
use capture::{StreamTarget, WasapiSource};
use csl_contracts::clip::AudioRole;
use csl_contracts::settings::AudioSettings;
use std::sync::Arc;
use std::time::Duration;
use windows::Win32::Foundation::{CloseHandle, HANDLE, RPC_E_CHANGED_MODE};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::Threading::{
    AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW,
};
use windows::core::w;

/// How often the voice-app group re-reads the process list (shared by its slots, whose
/// capture threads check their assignment every 2 s).
const VOICE_GROUP_REFRESH: Duration = Duration::from_secs(1);

/// Build the capture sources for the enabled roles. Voice gets one source per voice-app slot
/// ([`crate::procgroup`]); the other roles one source each.
pub fn create_sources(
    settings: &AudioSettings,
    roles: &[AudioRole],
    options: &EngineOptions,
) -> Result<Vec<Box<dyn CaptureSource>>> {
    let mut out: Vec<Box<dyn CaptureSource>> = Vec::new();
    for role in roles {
        // SEC-301: system loopback captures every app (voice chat included), so it is used
        // only for Game and only when the user opted in.
        let fallback_to_system = crate::route::system_fallback_allowed(*role, settings);
        let target = match role {
            AudioRole::Game => StreamTarget::ProcessLoopback {
                names: vec![options.game_process.clone()],
                fallback_to_system,
            },
            AudioRole::Voice => {
                // F-03d: every running voice app (distinct process-tree root), up to the cap,
                // one capture source per slot; the engine sums them into the Voice track.
                // SEC-301: `fallback_to_system` is always false for Voice.
                debug_assert!(!fallback_to_system);
                let names = settings.voice_process_names.clone();
                let slots = crate::procgroup::voice_slot_count(&names);
                let group = Arc::new(ProcessGroup::new(
                    names,
                    vec![options.game_process.clone()],
                    slots,
                    VOICE_GROUP_REFRESH,
                    Box::new(process::snapshot),
                ));
                for slot in 0..slots {
                    let target = StreamTarget::ProcessSlot {
                        group: Arc::clone(&group),
                        slot,
                    };
                    out.push(Box::new(WasapiSource::spawn(*role, target)?));
                }
                continue;
            }
            AudioRole::Microphone => StreamTarget::Endpoint {
                device_id: settings.microphone.device_id.clone(),
            },
            AudioRole::Mix => continue,
        };
        out.push(Box::new(WasapiSource::spawn(*role, target)?));
    }
    Ok(out)
}

/// First Windows build with WASAPI process loopback (Windows 10 2004).
pub const PROCESS_LOOPBACK_MIN_BUILD: u32 = 19_041;

/// The real OS build number (`RtlGetVersion` is not subject to manifest version lies).
pub fn windows_build() -> Option<u32> {
    use windows::Wdk::System::SystemServices::RtlGetVersion;
    use windows::Win32::System::SystemInformation::OSVERSIONINFOW;
    let mut v = OSVERSIONINFOW {
        dwOSVersionInfoSize: std::mem::size_of::<OSVERSIONINFOW>() as u32,
        ..Default::default()
    };
    // SAFETY: `v` is a valid, correctly sized OSVERSIONINFOW out-parameter.
    let status = unsafe { RtlGetVersion(&mut v) };
    (status.0 >= 0).then_some(v.dwBuildNumber)
}

/// Whether WASAPI process loopback can be used on this OS.
pub fn process_loopback_supported() -> bool {
    windows_build().is_none_or(|b| b >= PROCESS_LOOPBACK_MIN_BUILD)
}

// The platform-independent activation classifier (`crate::route`) uses these HRESULTs.
const _: () = assert!(
    windows::Win32::Foundation::E_NOTIMPL.0 == crate::route::HRESULT_E_NOTIMPL
        && windows::Win32::Foundation::REGDB_E_CLASSNOTREG.0
            == crate::route::HRESULT_REGDB_E_CLASSNOTREG
);

/// Map a Windows error to an [`AudioError`] with context.
pub(crate) fn win_err(context: &'static str) -> impl Fn(windows::core::Error) -> AudioError {
    move |e| AudioError::Backend(format!("{context}: {e}"))
}

/// Per-thread COM initialisation (MTA). Uninitialises on drop only if this guard initialised.
pub(crate) struct ComGuard {
    owned: bool,
}

impl ComGuard {
    pub(crate) fn init_mta() -> Self {
        // SAFETY: plain COM initialisation of the current thread; reserved pointer is None.
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if hr == RPC_E_CHANGED_MODE {
            // The thread already is an STA (e.g. a UI thread): COM is usable, do not balance.
            Self { owned: false }
        } else {
            Self { owned: hr.is_ok() }
        }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.owned {
            // SAFETY: balances the successful CoInitializeEx of this guard on the same thread
            // (the guard is !Send because it is created and dropped by the owning thread).
            unsafe { CoUninitialize() };
        }
    }
}

/// Registers the current thread with MMCSS ("Pro Audio", falling back to "Audio").
pub(crate) struct MmcssGuard(Option<HANDLE>);

impl MmcssGuard {
    pub(crate) fn register() -> Self {
        let mut index = 0u32;
        // SAFETY: task names are static wide strings; `index` is a valid out-pointer.
        let handle =
            unsafe { AvSetMmThreadCharacteristicsW(w!("Pro Audio"), &mut index) }.or_else(|_| {
                // SAFETY: as above.
                unsafe { AvSetMmThreadCharacteristicsW(w!("Audio"), &mut index) }
            });
        match handle {
            Ok(h) => Self(Some(h)),
            Err(e) => {
                tracing::warn!(error = %e, "MMCSS registration failed; capture thread runs at normal priority");
                Self(None)
            }
        }
    }
}

impl Drop for MmcssGuard {
    fn drop(&mut self) {
        if let Some(h) = self.0.take() {
            // SAFETY: `h` was returned by AvSetMmThreadCharacteristicsW on this thread.
            let _ = unsafe { AvRevertMmThreadCharacteristics(h) };
        }
    }
}

/// Owned Win32 handle closed on drop.
pub(crate) struct OwnedHandle(pub(crate) HANDLE);

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: the handle is owned by this wrapper and closed exactly once.
            let _ = unsafe { CloseHandle(self.0) };
        }
    }
}
