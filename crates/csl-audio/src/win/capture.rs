//! WASAPI capture sources: process loopback, system loopback (fallback) and endpoint capture.
//!
//! Each [`WasapiSource`] owns a dedicated, MMCSS-registered capture thread that
//! (re)opens its stream with exponential back-off, waits on the WASAPI event, drains packets,
//! converts them to stereo `f32` ([`Downmixer`]) and sends them, stamped with the QPC position
//! reported by `IAudioCaptureClient::GetBuffer`, to the engine thread, which it wakes
//! ([`SourceWaker`]). Sample buffers come back from the engine ([`CaptureSource::recycle`]) and
//! are reused, so steady-state capture does not allocate per packet (m-19).

use super::devices::{Binding, NotifierRegistration, device_id, enumerator, resolve_endpoint};
use super::process::{TargetWatch, snapshot};
use super::{ComGuard, MmcssGuard, OwnedHandle, win_err};
use crate::clock::{hns_to_us, now_us};
use crate::engine::{CaptureSource, SourceEvent, SourceWaker};
use crate::error::{AudioError, Result};
use crate::format::{Downmixer, InputFormat, SampleFormat};
use crate::procgroup::ProcessGroup;
use crate::procs::{ProcessTarget, select_first_running};
use crate::route::{
    ActivationFailure, Backoff, LoopbackPolicy, SourceRoute, classify_activation_error,
};
use crate::sync::{DevicePositionFilter, SourcePacket};
use csl_contracts::clip::AudioRole;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, SyncSender, channel, sync_channel};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use windows::Win32::Media::Audio::{
    AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY, AUDCLNT_BUFFERFLAGS_SILENT,
    AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR, AUDCLNT_E_DEVICE_INVALIDATED, AUDCLNT_SHAREMODE_SHARED,
    AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
    AUDCLNT_STREAMFLAGS_LOOPBACK, AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
    AUDIOCLIENT_ACTIVATION_PARAMS, AUDIOCLIENT_ACTIVATION_PARAMS_0,
    AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK, AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS,
    ActivateAudioInterfaceAsync, IActivateAudioInterfaceAsyncOperation,
    IActivateAudioInterfaceCompletionHandler, IActivateAudioInterfaceCompletionHandler_Impl,
    IAudioCaptureClient, IAudioClient, PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
    VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK, WAVEFORMATEX, WAVEFORMATEXTENSIBLE, eCapture, eRender,
};
use windows::Win32::Media::KernelStreaming::{KSDATAFORMAT_SUBTYPE_PCM, WAVE_FORMAT_EXTENSIBLE};
use windows::Win32::Media::Multimedia::{KSDATAFORMAT_SUBTYPE_IEEE_FLOAT, WAVE_FORMAT_IEEE_FLOAT};
use windows::Win32::System::Com::StructuredStorage::{
    PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0,
};
use windows::Win32::System::Com::{BLOB, CLSCTX_ALL, CoTaskMemFree};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::Win32::System::Variant::VT_BLOB;
use windows::core::{HRESULT, IUnknown, Interface};
use windows_core::implement;

/// Shared-mode buffer requested from WASAPI (100 ms): absorbs capture-thread stalls.
const BUFFER_HNS: i64 = 1_000_000;
/// Rate requested for process loopback (the virtual device has no mix format; the audio
/// engine converts with AUTOCONVERTPCM).
const LOOPBACK_RATE: u32 = 48_000;
const ACTIVATION_TIMEOUT: Duration = Duration::from_secs(5);
const TARGET_CHECK_INTERVAL: Duration = Duration::from_secs(2);
const BACKOFF_MIN: Duration = Duration::from_millis(250);
const BACKOFF_MAX: Duration = Duration::from_secs(5);
/// Sample buffers kept for reuse per source (a few packets are in flight per engine step).
const RECYCLED_BUFFERS: usize = 32;

/// What a WASAPI source captures.
#[derive(Debug, Clone)]
pub enum StreamTarget {
    /// Process loopback (tree) of the process the group assigns to `slot` (F-03d: one slot
    /// per voice app). The source reports [`SourceEvent::Detached`] while the slot has no
    /// process (or its stream cannot be opened) and [`SourceEvent::Attached`] before the
    /// first packet of a stream. Never falls back to system loopback (SEC-301).
    ProcessSlot {
        group: Arc<ProcessGroup>,
        slot: usize,
    },
    /// Process loopback (Windows 10 2004+ / build 19041) of the root process of the first
    /// running executable in `names`, including its process tree (Game).
    ProcessLoopback {
        names: Vec<String>,
        /// If the OS does not support process loopback, capture the default render endpoint
        /// instead: all system audio, Discord included. Opt-in, Game only
        /// ([`crate::route::system_fallback_allowed`], SEC-301); the source then reports
        /// [`SourceRoute::SystemLoopback`] so its frames are labelled as possible voice.
        fallback_to_system: bool,
    },
    /// Shared-mode capture of an input endpoint (`None` = default console capture device).
    Endpoint { device_id: Option<String> },
    /// Loopback of the default render endpoint.
    SystemLoopback,
}

/// A WASAPI capture source running on its own thread.
pub struct WasapiSource {
    role: AudioRole,
    rx: Receiver<SourceEvent>,
    waker: Arc<OnceLock<SourceWaker>>,
    recycled: SyncSender<Vec<f32>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl WasapiSource {
    pub fn spawn(role: AudioRole, target: StreamTarget) -> Result<Self> {
        let (tx, rx) = channel();
        let (recycled, buffers) = sync_channel(RECYCLED_BUFFERS);
        let waker = Arc::new(OnceLock::new());
        let link = EngineLink {
            tx,
            waker: Arc::clone(&waker),
            buffers,
        };
        let stop = Arc::new(AtomicBool::new(false));
        let stop_thread = Arc::clone(&stop);
        let name = match &target {
            StreamTarget::ProcessSlot { slot, .. } => format!("csl-audio-{role:?}-{slot}"),
            _ => format!("csl-audio-{role:?}"),
        };
        let thread = std::thread::Builder::new()
            .name(name.to_lowercase())
            .spawn(move || capture_thread(role, target, link, stop_thread))
            .map_err(|e| AudioError::Backend(format!("spawn capture thread: {e}")))?;
        Ok(Self {
            role,
            rx,
            waker,
            recycled,
            stop,
            thread: Some(thread),
        })
    }
}

/// The capture thread's side of the link to the engine thread.
struct EngineLink {
    tx: Sender<SourceEvent>,
    /// Set by the engine thread before its first poll ([`CaptureSource::set_waker`]).
    waker: Arc<OnceLock<SourceWaker>>,
    /// Sample buffers handed back by the engine ([`CaptureSource::recycle`]).
    buffers: Receiver<Vec<f32>>,
}

impl EngineLink {
    /// Queue `ev` for the engine and wake it. `false` if the engine is gone.
    fn send(&self, ev: SourceEvent) -> bool {
        let packet = matches!(ev, SourceEvent::Packet(_));
        if self.tx.send(ev).is_err() {
            return false;
        }
        if let Some(w) = self.waker.get() {
            if packet { w.packets() } else { w.event() }
        }
        true
    }

    /// An empty sample buffer: a recycled one when available.
    fn buffer(&self) -> Vec<f32> {
        let mut b = self.buffers.try_recv().unwrap_or_default();
        b.clear();
        b
    }
}

impl CaptureSource for WasapiSource {
    fn role(&self) -> AudioRole {
        self.role
    }

    fn poll(&mut self, out: &mut Vec<SourceEvent>) {
        out.extend(self.rx.try_iter());
    }

    fn set_waker(&mut self, waker: SourceWaker) -> bool {
        // Set once per source; the engine calls this once, before its first poll.
        let _ = self.waker.set(waker);
        true
    }

    fn recycle(&mut self, mut samples: Vec<f32>) {
        samples.clear();
        // Pool full (or capture thread gone): the buffer is freed.
        let _ = self.recycled.try_send(samples);
    }

    fn stop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take()
            && t.join().is_err()
        {
            tracing::error!(role = ?self.role, "capture thread panicked");
        }
    }
}

impl Drop for WasapiSource {
    fn drop(&mut self) {
        CaptureSource::stop(self);
    }
}

enum RunEnd {
    Stopped,
    Reopen(&'static str),
}

enum OpenError {
    /// Nothing to capture yet (target process not running), or nothing can be captured on
    /// this PC (route `Unavailable`). Not reported as an error.
    Waiting(String),
    /// Process-loopback activation said the OS lacks the feature (`E_NOTIMPL`,
    /// `REGDB_E_CLASSNOTREG`): the policy moves to another route.
    Unsupported,
    /// Transient: retried on the same route after back-off (SEC-301).
    Failed(AudioError),
}

impl From<AudioError> for OpenError {
    fn from(e: AudioError) -> Self {
        OpenError::Failed(e)
    }
}

fn sleep_unless_stopped(stop: &AtomicBool, d: Duration) {
    let until = Instant::now() + d;
    while !stop.load(Ordering::SeqCst) {
        let now = Instant::now();
        if now >= until {
            return;
        }
        std::thread::sleep((until - now).min(Duration::from_millis(50)));
    }
}

fn capture_thread(role: AudioRole, target: StreamTarget, link: EngineLink, stop: Arc<AtomicBool>) {
    let _com = ComGuard::init_mta();
    let _mmcss = MmcssGuard::register();
    let reopen = Arc::new(AtomicBool::new(false));
    let binding = Arc::new(Mutex::new(Binding::default()));
    // Endpoint hot-plug notifications (also useful for the system-loopback fallback).
    let _notifier = match NotifierRegistration::register(Arc::clone(&reopen), Arc::clone(&binding))
    {
        Ok(r) => Some(r),
        Err(e) => {
            tracing::warn!(error = %e, "endpoint notifications unavailable");
            None
        }
    };
    // SEC-301: which route a process-loopback source uses. Only a real "not supported" (the
    // OS build check, E_NOTIMPL, REGDB_E_CLASSNOTREG) leaves process loopback; any other
    // activation error is retried with bounded back-off on the same route.
    let mut policy = match &target {
        StreamTarget::ProcessLoopback {
            fallback_to_system, ..
        } => {
            let supported = super::process_loopback_supported();
            if !supported {
                tracing::warn!(
                    build = ?super::windows_build(),
                    "Windows build < 19041: process loopback is not supported"
                );
            }
            Some(LoopbackPolicy::new(supported, *fallback_to_system))
        }
        StreamTarget::ProcessSlot { .. } => {
            let supported = super::process_loopback_supported();
            // SEC-301: voice never falls back to system loopback.
            Some(LoopbackPolicy::new(supported, false))
        }
        StreamTarget::Endpoint { .. } | StreamTarget::SystemLoopback => None,
    };
    // F-03d: a voice-app slot tells the engine whether it has a stream, so an empty slot
    // never holds up the Voice track. Other sources stay attached (engine default).
    let slot_source = matches!(target, StreamTarget::ProcessSlot { .. });
    let mut attached = true;
    let mut set_attached = |now: bool| {
        if slot_source && attached != now {
            attached = now;
            let _ = link.send(if now {
                SourceEvent::Attached
            } else {
                SourceEvent::Detached
            });
        }
    };
    let mut backoff = Backoff::new(BACKOFF_MIN, BACKOFF_MAX);
    let mut last_report: Option<String> = None;
    let mut reported_route: Option<SourceRoute> = None;
    while !stop.load(Ordering::SeqCst) {
        reopen.store(false, Ordering::SeqCst);
        let route = match (&policy, &target) {
            (Some(p), _) => p.route(),
            (None, StreamTarget::SystemLoopback) => SourceRoute::SystemLoopback,
            (None, _) => SourceRoute::Direct,
        };
        if reported_route != Some(route) {
            log_route(role, route);
            // Sent before any packet captured on this route, on the same channel, so the
            // engine labels every one of them (SEC-301).
            let _ = link.send(SourceEvent::Route(route));
            reported_route = Some(route);
        }
        let opened = open_stream(&target, route, &binding);
        // Before the first packet of a new stream / after the last packet of the ended one.
        set_attached(opened.is_ok());
        match opened {
            Ok(mut stream) => {
                tracing::info!(role = ?role, what = %stream.description, "audio capture started");
                if last_report.take().is_some() {
                    tracing::info!(role = ?role, "audio source recovered");
                }
                backoff.reset();
                match stream.run(&link, &stop, &reopen) {
                    Ok(RunEnd::Stopped) => break,
                    Ok(RunEnd::Reopen(why)) => {
                        tracing::info!(role = ?role, reason = why, "reopening audio stream");
                        continue;
                    }
                    Err(e) => {
                        // No stream during the back-off below.
                        set_attached(false);
                        let msg = e.to_string();
                        if last_report.as_deref() != Some(msg.as_str()) {
                            let _ = link.send(SourceEvent::Error(AudioError::DeviceLost(format!(
                                "{role:?}: {msg}"
                            ))));
                            last_report = Some(msg);
                        }
                    }
                }
            }
            Err(OpenError::Waiting(why)) => {
                if last_report.as_deref() != Some(why.as_str()) {
                    tracing::info!(role = ?role, reason = %why, "audio source waiting");
                    last_report = Some(why);
                }
                sleep_unless_stopped(&stop, TARGET_CHECK_INTERVAL);
                continue;
            }
            Err(OpenError::Unsupported) => {
                if policy
                    .as_mut()
                    .is_some_and(|p| p.on_activation_failure(ActivationFailure::Unsupported))
                {
                    // New route (system loopback if opted in, otherwise nothing): report it
                    // and open it at once.
                    continue;
                }
                let msg = "process loopback is not supported".to_owned();
                if last_report.as_deref() != Some(msg.as_str()) {
                    tracing::warn!(role = ?role, "{msg}");
                    last_report = Some(msg);
                }
            }
            Err(OpenError::Failed(e)) => {
                let msg = e.to_string();
                if last_report.as_deref() != Some(msg.as_str()) {
                    tracing::warn!(role = ?role, error = %msg, "audio source open failed; retrying");
                    let _ = link.send(SourceEvent::Error(AudioError::DeviceLost(format!(
                        "{role:?}: {msg}"
                    ))));
                    last_report = Some(msg);
                }
            }
        }
        sleep_unless_stopped(&stop, backoff.next_delay());
    }
}

fn log_route(role: AudioRole, route: SourceRoute) {
    match route {
        SourceRoute::Direct => tracing::info!(role = ?role, "audio route: own source only"),
        SourceRoute::SystemLoopback => tracing::warn!(
            role = ?role,
            "process loopback unsupported: capturing the whole default output device (opted-in \
             system-loopback fallback); every app's sound, voice chat included, is recorded and \
             labelled as possible voice"
        ),
        SourceRoute::Unavailable => tracing::warn!(
            role = ?role,
            "process loopback unsupported and the system-loopback fallback is off: this source \
             records nothing"
        ),
    }
}

fn set_binding(binding: &Mutex<Binding>, b: Binding) {
    match binding.lock() {
        Ok(mut g) => *g = b,
        Err(p) => *p.into_inner() = b,
    }
}

fn open_stream(
    target: &StreamTarget,
    route: SourceRoute,
    binding: &Mutex<Binding>,
) -> std::result::Result<OpenStream, OpenError> {
    match target {
        StreamTarget::ProcessLoopback { names, .. } => match route {
            SourceRoute::Unavailable => Err(OpenError::Waiting(
                "process loopback is not supported on this PC and the system-loopback fallback \
                 is off: nothing is recorded"
                    .into(),
            )),
            SourceRoute::SystemLoopback => open_system_loopback(binding).map_err(OpenError::from),
            SourceRoute::Direct => {
                let procs = snapshot()?;
                let Some((name, pid)) = select_first_running(&procs, names) else {
                    return Err(OpenError::Waiting(format!(
                        "{} not running",
                        names.join("/")
                    )));
                };
                set_binding(binding, Binding::default());
                match open_process_loopback(pid) {
                    Ok(mut s) => {
                        s.description = format!("process loopback of {name} (pid {pid}, tree)");
                        s.watch = Some(Watch::First {
                            target: TargetWatch { pid },
                            names: names.clone(),
                        });
                        Ok(s)
                    }
                    Err(AudioError::Unsupported) => Err(OpenError::Unsupported),
                    Err(e) => Err(OpenError::Failed(e)),
                }
            }
        },
        StreamTarget::ProcessSlot { group, slot } => match route {
            SourceRoute::Unavailable | SourceRoute::SystemLoopback => Err(OpenError::Waiting(
                "process loopback is not supported on this PC: voice apps are not recorded".into(),
            )),
            SourceRoute::Direct => {
                let Some(target) = group.target(*slot) else {
                    return Err(OpenError::Waiting(format!(
                        "no voice app ({}) for capture slot {slot}",
                        group.names().join("/")
                    )));
                };
                set_binding(binding, Binding::default());
                match open_process_loopback(target.pid) {
                    Ok(mut s) => {
                        s.description = format!(
                            "process loopback of {} (pid {}, tree; voice slot {slot})",
                            target.exe_name, target.pid
                        );
                        s.watch = Some(Watch::Slot {
                            group: Arc::clone(group),
                            slot: *slot,
                            target,
                        });
                        Ok(s)
                    }
                    Err(AudioError::Unsupported) => Err(OpenError::Unsupported),
                    Err(e) => Err(OpenError::Failed(e)),
                }
            }
        },
        StreamTarget::Endpoint { device_id } => {
            open_endpoint(device_id.as_deref(), binding).map_err(OpenError::from)
        }
        StreamTarget::SystemLoopback => open_system_loopback(binding).map_err(OpenError::from),
    }
}

/// Map an activation error (SEC-301): only "not implemented" / "class not registered" mean
/// the OS lacks process loopback ([`AudioError::Unsupported`]); everything else is a transient
/// [`AudioError::Backend`] that is retried.
fn activation_error(context: &'static str) -> impl Fn(windows::core::Error) -> AudioError {
    move |e| match classify_activation_error(e.code().0) {
        ActivationFailure::Unsupported => {
            tracing::warn!(error = %e, context, "process loopback is not supported by this OS");
            AudioError::Unsupported
        }
        ActivationFailure::Failed => AudioError::Backend(format!("{context}: {e}")),
    }
}

/// An initialised, not yet started capture stream.
struct OpenStream {
    client: IAudioClient,
    capture: IAudioCaptureClient,
    event: OwnedHandle,
    downmixer: Downmixer,
    sample_rate: u32,
    /// Wait timeout; short for loopback streams whose event may not fire while silent.
    wait_ms: u32,
    positions: DevicePositionFilter,
    description: String,
    /// Process-loopback target to watch for exit / restart.
    watch: Option<Watch>,
}

/// The process a process-loopback stream captures, watched for exit / replacement.
enum Watch {
    /// The first running executable of `names` (Game).
    First {
        target: TargetWatch,
        names: Vec<String>,
    },
    /// The process a [`ProcessGroup`] assigned to a voice slot (F-03d).
    Slot {
        group: Arc<ProcessGroup>,
        slot: usize,
        target: ProcessTarget,
    },
}

impl OpenStream {
    fn new(
        client: IAudioClient,
        format: InputFormat,
        loopback: bool,
        flags: u32,
        wf: *const WAVEFORMATEX,
    ) -> Result<Self> {
        // SAFETY: auto-reset unnamed event owned by OwnedHandle.
        let event = OwnedHandle(
            unsafe { CreateEventW(None, false, false, None) }.map_err(win_err("CreateEventW"))?,
        );
        // SAFETY: `wf` points to a valid wave format for the duration of the call.
        unsafe { client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, BUFFER_HNS, 0, wf, None) }
            .map_err(classify("IAudioClient::Initialize"))?;
        // SAFETY: event handle is valid for the lifetime of the stream.
        unsafe { client.SetEventHandle(event.0) }.map_err(win_err("SetEventHandle"))?;
        // SAFETY: plain COM call on an initialised client.
        let capture: IAudioCaptureClient =
            unsafe { client.GetService() }.map_err(win_err("GetService(IAudioCaptureClient)"))?;
        Ok(Self {
            client,
            capture,
            event,
            downmixer: Downmixer::new(format)?,
            sample_rate: format.sample_rate,
            wait_ms: if loopback { 10 } else { 100 },
            positions: DevicePositionFilter::new(),
            description: String::new(),
            watch: None,
        })
    }

    fn run(&mut self, link: &EngineLink, stop: &AtomicBool, reopen: &AtomicBool) -> Result<RunEnd> {
        // SAFETY: plain COM call on an initialised client.
        unsafe { self.client.Start() }.map_err(classify("IAudioClient::Start"))?;
        let mut last_check = Instant::now();
        let result = loop {
            if stop.load(Ordering::SeqCst) {
                break Ok(RunEnd::Stopped);
            }
            if reopen.swap(false, Ordering::SeqCst) {
                break Ok(RunEnd::Reopen("endpoint changed"));
            }
            // SAFETY: valid event handle owned by this stream.
            let _ = unsafe { WaitForSingleObject(self.event.0, self.wait_ms) };
            if let Err(e) = self.drain(link) {
                break Err(e);
            }
            if last_check.elapsed() >= TARGET_CHECK_INTERVAL {
                last_check = Instant::now();
                if let Some(end) = self.check_target() {
                    break Ok(end);
                }
            }
        };
        // SAFETY: stopping a started client; errors are irrelevant at this point.
        let _ = unsafe { self.client.Stop() };
        result
    }

    /// Detect a process-loopback target that exited or was replaced by a new root process.
    /// SEC-019: decided from a Toolhelp snapshot (every [`TARGET_CHECK_INTERVAL`]); no handle
    /// to the target (game / voice app) is ever opened.
    fn check_target(&self) -> Option<RunEnd> {
        match self.watch.as_ref()? {
            Watch::First { target, names } => {
                let procs = snapshot().ok()?;
                match select_first_running(&procs, names) {
                    None => Some(RunEnd::Reopen("target process exited")),
                    Some((_, pid)) if pid != target.pid => {
                        Some(RunEnd::Reopen("target process changed"))
                    }
                    Some(_) => None,
                }
            }
            // The group refreshes its snapshot at most once per interval for all slots.
            Watch::Slot {
                group,
                slot,
                target,
            } => match group.target(*slot) {
                None => Some(RunEnd::Reopen("voice app exited")),
                Some(t) if t != *target => Some(RunEnd::Reopen("voice app changed")),
                Some(_) => None,
            },
        }
    }

    fn drain(&mut self, link: &EngineLink) -> Result<()> {
        loop {
            // SAFETY: plain COM call on a started capture client.
            let next = unsafe { self.capture.GetNextPacketSize() }
                .map_err(classify("GetNextPacketSize"))?;
            if next == 0 {
                return Ok(());
            }
            let mut data: *mut u8 = std::ptr::null_mut();
            let mut frames = 0u32;
            let mut flags = 0u32;
            let mut device_pos = 0u64;
            let mut qpc_pos = 0u64;
            // SAFETY: all out-pointers are valid locals; the buffer is released below before
            // the next GetBuffer call, as required.
            unsafe {
                self.capture.GetBuffer(
                    &mut data,
                    &mut frames,
                    &mut flags,
                    Some(&mut device_pos),
                    Some(&mut qpc_pos),
                )
            }
            .map_err(classify("GetBuffer"))?;
            let received_us = now_us();
            // Reused buffer (m-19): no allocation once the pool has warmed up.
            let mut samples = link.buffer();
            samples.reserve(frames as usize * 2);
            let silent = flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) != 0;
            if silent || data.is_null() {
                Downmixer::silence(frames as usize, &mut samples);
            } else {
                let bytes = frames as usize * self.downmixer.format().bytes_per_frame();
                // SAFETY: WASAPI guarantees `data` points to `frames` frames of the stream
                // format until ReleaseBuffer.
                let slice = unsafe { std::slice::from_raw_parts(data, bytes) };
                self.downmixer.convert(slice, &mut samples);
            }
            // SAFETY: releases exactly the frames obtained from GetBuffer.
            unsafe { self.capture.ReleaseBuffer(frames) }.map_err(classify("ReleaseBuffer"))?;
            if frames == 0 {
                continue;
            }
            let timestamp_ok =
                qpc_pos != 0 && flags & (AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR.0 as u32) == 0;
            let timestamp_us = if timestamp_ok {
                hns_to_us(qpc_pos)
            } else {
                // Fallback: the packet ended roughly now.
                received_us - frames as i64 * 1_000_000 / self.sample_rate as i64
            };
            let pkt = SourcePacket {
                sample_rate: self.sample_rate,
                samples,
                timestamp_us,
                device_position: self.positions.filter(device_pos, frames as u64),
                discontinuity: flags & (AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY.0 as u32) != 0,
            };
            if !link.send(SourceEvent::Packet(pkt)) {
                return Ok(()); // engine gone; the stop flag follows.
            }
        }
    }
}

/// Map WASAPI errors: device invalidation is a recoverable `DeviceLost`.
fn classify(context: &'static str) -> impl Fn(windows::core::Error) -> AudioError {
    move |e| {
        if e.code() == AUDCLNT_E_DEVICE_INVALIDATED {
            AudioError::DeviceLost(format!("{context}: device invalidated"))
        } else {
            AudioError::Backend(format!("{context}: {e}"))
        }
    }
}

/// Parse a WASAPI mix format.
///
/// # Safety
/// `wf` must point to a valid `WAVEFORMATEX` (and the extensible tail if `cbSize >= 22`).
unsafe fn parse_wave_format(wf: *const WAVEFORMATEX) -> Result<InputFormat> {
    // SAFETY: caller guarantees validity; the structs are packed so read unaligned.
    let base = unsafe { std::ptr::read_unaligned(wf) };
    let tag = base.wFormatTag as u32;
    let channels = base.nChannels;
    let rate = base.nSamplesPerSec;
    let bits = base.wBitsPerSample;
    let (is_float, valid, mask) = if tag == WAVE_FORMAT_EXTENSIBLE && base.cbSize >= 22 {
        // SAFETY: cbSize says the extensible tail is present.
        let ext = unsafe { std::ptr::read_unaligned(wf as *const WAVEFORMATEXTENSIBLE) };
        let sub = ext.SubFormat;
        // SAFETY: reading a u16 union field (all variants are u16).
        let valid = unsafe { ext.Samples.wValidBitsPerSample };
        let is_float = if sub == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT {
            true
        } else if sub == KSDATAFORMAT_SUBTYPE_PCM {
            false
        } else {
            return Err(AudioError::UnsupportedFormat(format!("sub-format {sub:?}")));
        };
        (is_float, valid, ext.dwChannelMask)
    } else if tag == WAVE_FORMAT_IEEE_FLOAT {
        (true, bits, 0)
    } else if tag == windows::Win32::Media::Audio::WAVE_FORMAT_PCM {
        (false, bits, 0)
    } else {
        return Err(AudioError::UnsupportedFormat(format!(
            "format tag {tag:#x}"
        )));
    };
    Ok(InputFormat {
        sample_rate: rate,
        channels,
        sample_format: SampleFormat::from_wave_fields(is_float, bits, valid)?,
        channel_mask: mask,
    })
}

fn open_endpoint(requested: Option<&str>, binding: &Mutex<Binding>) -> Result<OpenStream> {
    let en = enumerator()?;
    let (device, on_fallback) = resolve_endpoint(&en, requested, eCapture)?;
    let id = device_id(&device)?;
    set_binding(
        binding,
        Binding {
            current_id: Some(id.clone()),
            requested_id: requested.map(str::to_owned),
            on_fallback,
            flow: Some(eCapture),
        },
    );
    if on_fallback {
        tracing::warn!(requested = ?requested, "selected microphone unavailable; using the default device");
    }
    open_device_stream(
        &device_activate(&device)?,
        false,
        &format!("microphone {id}"),
    )
}

fn open_system_loopback(binding: &Mutex<Binding>) -> Result<OpenStream> {
    let en = enumerator()?;
    let (device, _) = resolve_endpoint(&en, None, eRender)?;
    let id = device_id(&device)?;
    set_binding(
        binding,
        Binding {
            current_id: Some(id.clone()),
            requested_id: None,
            on_fallback: false,
            flow: Some(eRender),
        },
    );
    open_device_stream(
        &device_activate(&device)?,
        true,
        &format!("system loopback {id}"),
    )
}

fn device_activate(device: &windows::Win32::Media::Audio::IMMDevice) -> Result<IAudioClient> {
    // SAFETY: plain COM activation of IAudioClient on a valid endpoint.
    unsafe { device.Activate(CLSCTX_ALL, None) }.map_err(classify("IMMDevice::Activate"))
}

fn open_device_stream(client: &IAudioClient, loopback: bool, what: &str) -> Result<OpenStream> {
    // SAFETY: GetMixFormat returns a CoTaskMem-allocated format that we free below.
    let mix = unsafe { client.GetMixFormat() }.map_err(classify("GetMixFormat"))?;
    // SAFETY: `mix` is valid until freed.
    let parsed = unsafe { parse_wave_format(mix) };
    let flags = AUDCLNT_STREAMFLAGS_EVENTCALLBACK
        | if loopback {
            AUDCLNT_STREAMFLAGS_LOOPBACK
        } else {
            0
        };
    let stream =
        parsed.and_then(|format| OpenStream::new(client.clone(), format, loopback, flags, mix));
    // SAFETY: frees the format returned by GetMixFormat exactly once.
    unsafe { CoTaskMemFree(Some(mix as *const _)) };
    let mut s = stream?;
    s.description = what.to_owned();
    Ok(s)
}

/// What `ActivateAudioInterfaceAsync` reads: the activation parameters and the `VT_BLOB`
/// `PROPVARIANT` pointing at them. Both are heap allocations (stable addresses) owned by the
/// completion handler, so they stay valid for as long as the asynchronous operation holds the
/// handler, even after we stop waiting for it on an activation timeout (SEC-309). Kept as raw
/// pointers from `Box::into_raw` (not as `Box`es) so the pointers handed to the API are never
/// invalidated by moving their owner.
struct ActivationBlob {
    params: *mut AUDIOCLIENT_ACTIVATION_PARAMS,
    prop: *mut PROPVARIANT,
}

impl ActivationBlob {
    fn new(params: AUDIOCLIENT_ACTIVATION_PARAMS) -> Self {
        let params = Box::into_raw(Box::new(params));
        // PROPVARIANT{VT_BLOB} pointing at `params` (borrowed: never PropVariantClear'ed; the
        // API only reads the blob).
        let prop = Box::into_raw(Box::new(PROPVARIANT {
            Anonymous: PROPVARIANT_0 {
                Anonymous: std::mem::ManuallyDrop::new(PROPVARIANT_0_0 {
                    vt: VT_BLOB,
                    wReserved1: 0,
                    wReserved2: 0,
                    wReserved3: 0,
                    Anonymous: PROPVARIANT_0_0_0 {
                        blob: BLOB {
                            cbSize: std::mem::size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>() as u32,
                            pBlobData: params.cast::<u8>(),
                        },
                    },
                }),
            },
        }));
        Self { params, prop }
    }
}

impl Drop for ActivationBlob {
    fn drop(&mut self) {
        // SAFETY: both pointers come from `Box::into_raw` in `ActivationBlob::new` and are
        // freed exactly once, here. The blob is dropped with the completion handler, i.e. once
        // the asynchronous operation (and we) no longer reference it.
        unsafe {
            drop(Box::from_raw(self.prop));
            drop(Box::from_raw(self.params));
        }
    }
}

#[implement(IActivateAudioInterfaceCompletionHandler)]
struct ActivationHandler {
    done: Arc<(Mutex<bool>, Condvar)>,
    _blob: ActivationBlob,
}

impl IActivateAudioInterfaceCompletionHandler_Impl for ActivationHandler_Impl {
    fn ActivateCompleted(
        &self,
        _op: windows_core::Ref<'_, IActivateAudioInterfaceAsyncOperation>,
    ) -> windows::core::Result<()> {
        let (m, c) = &*self.done;
        match m.lock() {
            Ok(mut g) => *g = true,
            Err(p) => *p.into_inner() = true,
        }
        c.notify_all();
        Ok(())
    }
}

/// `ActivateAudioInterfaceAsync(VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK, …)` + initialisation.
fn open_process_loopback(pid: u32) -> Result<OpenStream> {
    let blob = ActivationBlob::new(AUDIOCLIENT_ACTIVATION_PARAMS {
        ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
        Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
            ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                TargetProcessId: pid,
                ProcessLoopbackMode: PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
            },
        },
    });
    let prop_ptr = blob.prop.cast_const();
    let done = Arc::new((Mutex::new(false), Condvar::new()));
    let handler: IActivateAudioInterfaceCompletionHandler = ActivationHandler {
        done: Arc::clone(&done),
        _blob: blob,
    }
    .into();
    // SAFETY: `prop_ptr` and the blob it points to are heap allocations owned by `handler`.
    // The asynchronous operation holds a reference to `handler` until it has called
    // `ActivateCompleted`, so both stay valid for every read of the operation, also after an
    // activation timeout below (SEC-309).
    let op = unsafe {
        ActivateAudioInterfaceAsync(
            VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
            &IAudioClient::IID,
            Some(prop_ptr),
            &handler,
        )
    }
    .map_err(activation_error("ActivateAudioInterfaceAsync"))?;
    {
        let (m, c) = &*done;
        let guard = m
            .lock()
            .map_err(|_| AudioError::Backend("activation lock poisoned".into()))?;
        let (guard, timeout) = c
            .wait_timeout_while(guard, ACTIVATION_TIMEOUT, |d| !*d)
            .map_err(|_| AudioError::Backend("activation lock poisoned".into()))?;
        if timeout.timed_out() && !*guard {
            return Err(AudioError::Backend(
                "process loopback activation timed out".into(),
            ));
        }
    }
    let mut hr = HRESULT(0);
    let mut unk: Option<IUnknown> = None;
    // SAFETY: valid out-pointers; called after the completion handler fired.
    unsafe { op.GetActivateResult(&mut hr, &mut unk) }.map_err(win_err("GetActivateResult"))?;
    hr.ok()
        .map_err(activation_error("process loopback activation"))?;
    let client: IAudioClient = unk
        .ok_or_else(|| AudioError::Backend("activation returned no interface".into()))?
        .cast()
        .map_err(win_err("cast IAudioClient"))?;
    let wf = WAVEFORMATEX {
        wFormatTag: WAVE_FORMAT_IEEE_FLOAT as u16,
        nChannels: 2,
        nSamplesPerSec: LOOPBACK_RATE,
        nAvgBytesPerSec: LOOPBACK_RATE * 8,
        nBlockAlign: 8,
        wBitsPerSample: 32,
        cbSize: 0,
    };
    let flags = AUDCLNT_STREAMFLAGS_LOOPBACK
        | AUDCLNT_STREAMFLAGS_EVENTCALLBACK
        | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
        | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
    OpenStream::new(
        client,
        InputFormat::stereo_f32(LOOPBACK_RATE),
        true,
        flags,
        &wf,
    )
}
