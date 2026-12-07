//! Windows backend (ADR-0004): Windows.Graphics.Capture → D3D11 video processor (BGRA →
//! NV12 BT.709) → Media Foundation hardware encoder, all on the GPU.
//!
//! Only public OS capture/encode APIs are used. Nothing here opens a handle to the game
//! process (SEC-019: its PID and executable name come from a Toolhelp snapshot and its window
//! from `EnumWindows`), reads its memory, injects or hooks anything. The only process handle
//! the recorder opens is `PROCESS_QUERY_LIMITED_INFORMATION` on its own pipe client (the
//! desktop app, SEC-205; see `pipe`).
//!
//! Compiled and type-checked for `x86_64-pc-windows-msvc`; hardware behaviour must be
//! validated on real machines (see the report's hardware validation checklist).

pub mod convert;
pub mod crash;
pub mod d3d;
pub mod fs;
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

/// Hardware smoke tests. They need a GPU, a display and Media Foundation encoders; on CI
/// runners / VMs without them they print `SKIP <test>: <reason>` and pass.
#[cfg(test)]
mod hw_tests {
    use super::*;
    use crate::buffer::EncodedPacket;
    use crate::engine::{CaptureEvent, VideoEncoder};
    use std::time::{Duration, Instant};

    #[test]
    fn d3d_device_on_default_adapter() {
        match d3d::create_device(None) {
            Ok(gpu) => {
                eprintln!("adapter {} vendor {:04x}", gpu.adapter_name, gpu.vendor_id);
                assert!(!gpu.adapter_name.is_empty());
            }
            Err(e) => eprintln!("SKIP d3d_device_on_default_adapter: no D3D11 device ({e})"),
        }
    }

    /// WGC monitor capture → D3D11 conversion → MF encoder: a keyframe comes out within 3 s.
    #[test]
    fn monitor_capture_encodes_a_keyframe() {
        if window::monitors().is_empty() {
            eprintln!("SKIP monitor_capture_encodes_a_keyframe: no display attached");
            return;
        }
        let settings = VideoSettings {
            capture_target: CaptureTarget::Monitor { index: 0 },
            ..VideoSettings::default()
        };
        let backend = WindowsBackend;
        let mut source = match backend.open_source(&settings) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("SKIP monitor_capture_encodes_a_keyframe: capture unavailable ({e})");
                return;
            }
        };
        let mut encoder = match backend.open_encoder(&settings, &source) {
            Ok(e) => e,
            Err(e) => {
                eprintln!("SKIP monitor_capture_encodes_a_keyframe: no encoder ({e})");
                return;
            }
        };
        eprintln!("encoder: {}", encoder.describe());
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut packets: Vec<EncodedPacket> = Vec::new();
        let mut last = None;
        let mut n = 0i64;
        while Instant::now() < deadline && !packets.iter().any(|p| p.keyframe) {
            match source.next_frame(Duration::from_millis(50)) {
                Ok(CaptureEvent::Frame(f)) => last = Some(f.frame),
                Ok(CaptureEvent::Timeout) => {}
                Ok(CaptureEvent::TargetLost) => panic!("monitor lost"),
                Err(e) => panic!("capture: {e}"),
            }
            // A static desktop delivers no new frames: re-encode the last one.
            if let Some(frame) = &last {
                encoder
                    .encode(frame, n * 16_667, 16_667, n == 0)
                    .expect("encode");
                n += 1;
            }
            encoder.drain(&mut packets).expect("drain");
        }
        if last.is_none() {
            eprintln!("SKIP monitor_capture_encodes_a_keyframe: the display produced no frame");
            return;
        }
        encoder.flush(&mut packets).expect("flush");
        assert!(
            packets.iter().any(|p| p.keyframe),
            "no keyframe after {n} frames"
        );
    }
}
