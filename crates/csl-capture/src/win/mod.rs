//! Windows backend (ADR-0004): Windows.Graphics.Capture → D3D11 video processor (BGRA →
//! NV12 BT.709) → Media Foundation hardware encoder, all on the GPU.
//!
//! Only public OS capture/encode APIs are used. Nothing here opens the game process beyond
//! `PROCESS_QUERY_LIMITED_INFORMATION` (to read its executable name), reads its memory,
//! injects or hooks anything.
//!
//! Compiled and type-checked for `x86_64-pc-windows-msvc`; hardware behaviour must be
//! validated on real machines (see the report's hardware validation checklist).

pub mod convert;
pub mod d3d;
pub mod mf;
pub mod pipe;
pub mod wgc;
pub mod window;

use crate::audio::{AudioFeed, CslAudioFeed};
use crate::engine::{CaptureSource, MediaBackend, PipelineError};
use csl_contracts::settings::{CaptureTarget, VideoSettings};
use std::cell::Cell;
use windows::Win32::Foundation::RPC_E_CHANGED_MODE;
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};

/// Process-wide setup for `csl-recorder`: per-monitor-v2 DPI awareness so window and monitor
/// sizes are physical pixels.
pub fn init_process() {
    // SAFETY: called once at startup before any window APIs; failure (already set by a
    // manifest) is harmless.
    let _ = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
}

/// Initialise the Windows Runtime (MTA) once on the calling thread.
fn ensure_winrt() -> Result<(), PipelineError> {
    thread_local! {
        static DONE: Cell<bool> = const { Cell::new(false) };
    }
    if DONE.with(Cell::get) {
        return Ok(());
    }
    // SAFETY: per-thread initialisation; never uninitialised because the capture thread
    // owns COM objects until it exits.
    match unsafe { RoInitialize(RO_INIT_MULTITHREADED) } {
        Ok(()) => {}
        // Already initialised in another apartment: WinRT is still usable.
        Err(e) if e.code() == RPC_E_CHANGED_MODE => {}
        Err(e) => return Err(PipelineError::Capture(format!("RoInitialize: {e}"))),
    }
    DONE.with(|d| d.set(true));
    Ok(())
}

/// The production backend: WGC capture + Media Foundation encoding, audio through
/// `csl-audio` (WASAPI process loopback / microphone + Media Foundation AAC).
#[derive(Debug, Default, Clone, Copy)]
pub struct WindowsBackend;

impl MediaBackend for WindowsBackend {
    type Source = wgc::WgcSource;
    type Encoder = mf::MfEncoder;

    fn open_source(&self, settings: &VideoSettings) -> Result<Self::Source, PipelineError> {
        ensure_winrt()?;
        wgc::WgcSource::open(settings)
    }

    fn open_encoder(
        &self,
        settings: &VideoSettings,
        source: &Self::Source,
    ) -> Result<Self::Encoder, PipelineError> {
        ensure_winrt()?;
        let info = source.info();
        mf::MfEncoder::open(&source.gpu, settings, (info.width, info.height))
    }

    fn open_audio(&self, video: &VideoSettings) -> Option<Box<dyn AudioFeed>> {
        // Game audio follows the captured game; with monitor capture the default game
        // executable is used.
        let game = match &video.capture_target {
            CaptureTarget::GameWindow { exe_name } => exe_name.clone(),
            CaptureTarget::Monitor { .. } => csl_audio::EngineOptions::default().game_process,
        };
        Some(Box::new(CslAudioFeed::windows(game)))
    }
}
