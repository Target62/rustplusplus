//! The capture/encode thread: source → pacer → encoder → replay buffer.

use super::backend::{CaptureEvent, CaptureSource, MediaBackend, PipelineError, VideoEncoder};
use super::{EngineInput, LiveStats};
use crate::buffer::{EncodedPacket, PushOutcome, SharedReplayBuffer, VIDEO_TRACK};
use crate::clock;
use crate::mux::VideoCodecConfig;
use crate::pacer::FramePacer;
use crate::thread_role::{ThreadRole, set_current_thread_role};
use csl_contracts::recorder::RecorderError;
use csl_contracts::settings::VideoSettings;
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

/// Progress reported by the capture thread to the engine.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum CaptureReport {
    Running {
        width: u32,
        height: u32,
        encoder: String,
        target_process: Option<String>,
    },
    WaitingForTarget(String),
    Error(RecorderError),
    /// The thread ended (after a stop request or a fatal error).
    Exited {
        fatal: Option<RecorderError>,
    },
}

pub(crate) struct CaptureParams {
    pub settings: VideoSettings,
    pub ring: SharedReplayBuffer,
    pub stats: Arc<LiveStats>,
    pub stop: Arc<AtomicBool>,
    pub reports: Sender<EngineInput>,
    /// Generation of this capture thread, so stale reports can be ignored.
    pub generation: u64,
}

impl CaptureParams {
    fn report(&self, r: CaptureReport) {
        let _ = self.reports.send(EngineInput::Capture {
            generation: self.generation,
            report: r,
        });
    }

    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }

    /// Sleep up to `d`, waking early when stopping.
    fn sleep(&self, d: Duration) {
        let end = Instant::now() + d;
        while !self.stopped() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

enum SessionEnd {
    Stopped,
    TargetLost,
    Failed(PipelineError),
}

pub(crate) fn run_capture_thread<B: MediaBackend>(backend: Arc<B>, p: CaptureParams) {
    set_current_thread_role(ThreadRole::Capture);
    let mut waiting_reported = false;
    let fatal = loop {
        if p.stopped() {
            break None;
        }
        let mut source = match backend.open_source(&p.settings) {
            Ok(s) => s,
            Err(PipelineError::TargetUnavailable(m)) => {
                if !waiting_reported {
                    p.report(CaptureReport::WaitingForTarget(m));
                    waiting_reported = true;
                }
                p.sleep(Duration::from_secs(1));
                continue;
            }
            Err(e) if e.is_transient() => {
                p.report(CaptureReport::Error(e.to_recorder_error()));
                p.sleep(Duration::from_secs(2));
                continue;
            }
            Err(e) => break Some(e.to_recorder_error()),
        };
        let mut encoder = match backend.open_encoder(&p.settings, &source) {
            Ok(e) => e,
            Err(e) if e.is_transient() => {
                p.report(CaptureReport::Error(e.to_recorder_error()));
                p.sleep(Duration::from_secs(2));
                continue;
            }
            Err(e) => break Some(e.to_recorder_error()),
        };
        waiting_reported = false;
        let info = source.info();
        let (w, h) = encoder.output_size();
        p.stats
            .set_running(w, h, encoder.describe(), info.target_process.clone());
        p.report(CaptureReport::Running {
            width: w,
            height: h,
            encoder: encoder.describe(),
            target_process: info.target_process,
        });
        match run_session(&mut source, &mut encoder, &p) {
            SessionEnd::Stopped => break None,
            SessionEnd::TargetLost => {
                p.report(CaptureReport::WaitingForTarget(
                    "capture target closed".into(),
                ));
                waiting_reported = true;
            }
            SessionEnd::Failed(e) => {
                tracing::warn!(error = %e, "capture session failed");
                if !e.is_transient() {
                    break Some(e.to_recorder_error());
                }
                p.report(CaptureReport::Error(e.to_recorder_error()));
                p.sleep(Duration::from_millis(500));
            }
        }
    };
    p.report(CaptureReport::Exited { fatal });
}

struct Session<'a, E: VideoEncoder> {
    p: &'a CaptureParams,
    encoder: &'a mut E,
    gop_us: i64,
    interval_us: i64,
    last_key_pts: Option<i64>,
    need_key: bool,
    config: Option<VideoCodecConfig>,
    /// (pts, submit time) of frames inside the encoder, for latency measurement.
    in_flight: VecDeque<(i64, i64)>,
    out: Vec<EncodedPacket>,
    /// Codec configuration of each packet in `out` (keyframes only), parsed before the ring
    /// lock is taken. Reused across drains so `store` does not allocate per batch (m-20).
    configs: Vec<Option<VideoCodecConfig>>,
    rejected: u64,
    /// Last observed [`VideoEncoder::dropped_frames`].
    encoder_dropped: u64,
}

impl<'a, E: VideoEncoder> Session<'a, E> {
    fn new(p: &'a CaptureParams, encoder: &'a mut E, interval_us: i64) -> Self {
        Session {
            p,
            encoder,
            gop_us: i64::from(p.settings.keyframe_interval_ms.max(1)) * 1_000,
            interval_us,
            last_key_pts: None,
            need_key: true,
            config: None,
            in_flight: VecDeque::new(),
            out: Vec::with_capacity(16),
            configs: Vec::with_capacity(16),
            rejected: 0,
            encoder_dropped: 0,
        }
    }

    fn encode(&mut self, frame: &E::Frame, pts: i64) -> Result<(), PipelineError> {
        let force = self.need_key || self.last_key_pts.is_none_or(|k| pts - k >= self.gop_us);
        if force {
            self.last_key_pts = Some(pts);
            self.need_key = false;
        }
        let now = clock::now_us();
        self.in_flight.push_back((pts, now));
        while self
            .in_flight
            .front()
            .is_some_and(|&(_, t)| now - t > 2_000_000)
        {
            self.in_flight.pop_front();
        }
        self.encoder.encode(frame, pts, self.interval_us, force)?;
        let dropped = self.encoder.dropped_frames();
        if dropped > self.encoder_dropped {
            self.p
                .stats
                .frames_dropped_add(dropped - self.encoder_dropped);
            self.encoder_dropped = dropped;
            self.in_flight.retain(|&(p, _)| p != pts);
            if force {
                // The forced keyframe never reached the encoder: request it again.
                self.need_key = true;
            }
        }
        Ok(())
    }

    fn store(&mut self, flush: bool) -> Result<(), PipelineError> {
        if flush {
            self.encoder.flush(&mut self.out)?;
        } else {
            self.encoder.drain(&mut self.out)?;
        }
        if self.out.is_empty() {
            return Ok(());
        }
        let now = clock::now_us();
        // Configurations of keyframes in this batch, parsed before taking the buffer lock
        // (one SPS parse per GOP).
        self.configs.clear();
        for pkt in &self.out {
            let mut cfg = None;
            if pkt.keyframe {
                self.last_key_pts =
                    Some(self.last_key_pts.map_or(pkt.pts_us, |k| k.max(pkt.pts_us)));
                cfg = Some(match self.encoder.codec_config() {
                    Some(c) => c,
                    None => VideoCodecConfig::from_annex_b(self.encoder.codec(), &pkt.data)
                        .map_err(|e| PipelineError::Encoder(format!("bad keyframe: {e}")))?,
                });
            }
            self.configs.push(cfg);
            if let Some(i) = self
                .in_flight
                .iter()
                .position(|&(pts, _)| pts == pkt.pts_us)
                && let Some((_, t)) = self.in_flight.remove(i)
            {
                self.p.stats.record_latency((now - t).max(0) as u64, now);
            }
        }
        let mut need_key = false;
        {
            let mut ring = self.p.ring.lock();
            debug_assert_eq!(self.out.len(), self.configs.len());
            for (mut pkt, cfg) in self.out.drain(..).zip(self.configs.drain(..)) {
                if let Some(cfg) = cfg
                    && self.config.as_ref() != Some(&cfg)
                {
                    if ring.set_video_config(cfg.clone()) {
                        tracing::info!("video configuration changed; replay buffer video reset");
                    }
                    self.config = Some(cfg);
                }
                pkt.track = VIDEO_TRACK;
                match ring.push(pkt) {
                    Ok(PushOutcome::Stored) => self.p.stats.frame_encoded(),
                    Ok(PushOutcome::DroppedAwaitingKeyframe) => need_key = true,
                    Err(e) => {
                        self.rejected += 1;
                        if self.rejected % 100 == 1 {
                            tracing::warn!(error = %e, "encoder packet rejected");
                        }
                        self.p.stats.frame_dropped();
                    }
                }
            }
        }
        self.need_key |= need_key;
        Ok(())
    }
}

fn run_session<S, E>(source: &mut S, encoder: &mut E, p: &CaptureParams) -> SessionEnd
where
    S: CaptureSource,
    E: VideoEncoder<Frame = S::Frame>,
{
    let mut pacer = FramePacer::new(p.settings.fps);
    let interval_us = pacer.interval_us();
    let mut session = Session::new(p, encoder, interval_us);
    let mut last_frame: Option<S::Frame> = None;
    let mut skipped_reported = 0u64;
    let wait = Duration::from_micros(interval_us.max(1000) as u64);
    let result: Result<SessionEnd, PipelineError> = (|| loop {
        if p.stopped() {
            session.store(true)?;
            return Ok(SessionEnd::Stopped);
        }
        match source.next_frame(wait)? {
            CaptureEvent::Frame(f) => {
                let d = pacer.on_frame(f.ts_us);
                if let Some(prev) = &last_frame {
                    for pts in d.duplicates {
                        session.encode(prev, pts)?;
                    }
                }
                if let Some(pts) = d.emit {
                    session.encode(&f.frame, pts)?;
                    last_frame = Some(f.frame);
                }
            }
            CaptureEvent::Timeout => {}
            CaptureEvent::TargetLost => {
                session.store(true)?;
                return Ok(SessionEnd::TargetLost);
            }
        }
        if let Some(prev) = &last_frame {
            for pts in pacer.poll(clock::now_us()) {
                session.encode(prev, pts)?;
            }
        }
        let skipped = pacer.stats().skipped_slots;
        if skipped > skipped_reported {
            p.stats.frames_dropped_add(skipped - skipped_reported);
            skipped_reported = skipped;
        }
        session.store(false)?;
    })();
    result.unwrap_or_else(SessionEnd::Failed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::buffer::BufferLimits;
    use bytes::Bytes;
    use csl_contracts::clip::VideoCodec;

    const FRAME: i64 = 16_667;

    fn config(width: u32) -> VideoCodecConfig {
        VideoCodecConfig {
            codec: VideoCodec::H264,
            width,
            height: 16,
            parameter_sets: vec![vec![0x67, width as u8], vec![0x68, 1]],
        }
    }

    fn pkt(i: i64, keyframe: bool) -> EncodedPacket {
        EncodedPacket {
            // Wrong on purpose: `store` stamps the video track.
            track: 7,
            pts_us: i * FRAME,
            dts_us: i * FRAME,
            duration_us: FRAME,
            keyframe,
            data: Bytes::from(vec![i as u8; 100]),
            sources: csl_audio::SourceSet::EMPTY,
        }
    }

    /// Hands out one scripted batch per `drain`; reports `config` as its sequence header.
    struct ScriptedEncoder {
        batches: VecDeque<Vec<EncodedPacket>>,
        config: VideoCodecConfig,
    }

    impl VideoEncoder for ScriptedEncoder {
        type Frame = ();
        fn describe(&self) -> String {
            "scripted".into()
        }
        fn codec(&self) -> VideoCodec {
            VideoCodec::H264
        }
        fn output_size(&self) -> (u32, u32) {
            (self.config.width, self.config.height)
        }
        fn codec_config(&self) -> Option<VideoCodecConfig> {
            Some(self.config.clone())
        }
        fn encode(&mut self, _: &(), _: i64, _: i64, _: bool) -> Result<(), PipelineError> {
            Ok(())
        }
        fn drain(&mut self, out: &mut Vec<EncodedPacket>) -> Result<(), PipelineError> {
            out.extend(self.batches.pop_front().unwrap_or_default());
            Ok(())
        }
        fn flush(&mut self, out: &mut Vec<EncodedPacket>) -> Result<(), PipelineError> {
            while let Some(b) = self.batches.pop_front() {
                out.extend(b);
            }
            Ok(())
        }
    }

    fn params() -> CaptureParams {
        CaptureParams {
            settings: VideoSettings::default(),
            ring: SharedReplayBuffer::new(BufferLimits {
                max_duration_us: 60_000_000,
                max_bytes: u64::MAX,
            }),
            stats: Arc::new(LiveStats::default()),
            stop: Arc::new(AtomicBool::new(false)),
            reports: std::sync::mpsc::channel().0,
            generation: 0,
        }
    }

    /// m-20: `store` reuses its per-drain scratch vectors (no allocation per batch) and still
    /// applies keyframe configurations, stamps the track, records latency and requests a
    /// keyframe when the ring drops leading delta frames.
    #[test]
    fn store_reuses_scratch_and_applies_configs() {
        let p = params();
        let mut enc = ScriptedEncoder {
            batches: VecDeque::from([
                vec![pkt(0, false)],
                vec![pkt(1, true), pkt(2, false), pkt(3, false)],
                vec![],
                (4..12).map(|i| pkt(i, i == 8)).collect(),
                vec![pkt(12, true), pkt(13, false)],
                vec![pkt(14, false)],
            ]),
            config: config(16),
        };
        let mut s = Session::new(&p, &mut enc, FRAME);
        s.need_key = false;
        let scratch = (s.out.as_ptr(), s.configs.as_ptr());
        let caps = (s.out.capacity(), s.configs.capacity());
        let check_scratch = |s: &Session<'_, ScriptedEncoder>| {
            assert!(s.out.is_empty() && s.configs.is_empty());
            assert_eq!((s.out.as_ptr(), s.configs.as_ptr()), scratch, "reallocated");
            assert_eq!((s.out.capacity(), s.configs.capacity()), caps);
        };

        // A leading delta frame is dropped by the ring and a keyframe is requested.
        s.store(false).unwrap();
        check_scratch(&s);
        assert!(s.need_key);
        assert_eq!(p.ring.stats().video_packets, 0);
        s.need_key = false;

        // Frames 1..=3 are in flight: their latency is recorded when they come out.
        s.in_flight.extend((1..=3).map(|i| (i * FRAME, i * FRAME)));
        s.store(false).unwrap();
        check_scratch(&s);
        assert!(s.in_flight.is_empty());
        assert_eq!(s.config, Some(config(16)));
        assert_eq!(s.last_key_pts, Some(FRAME));
        assert_eq!(p.ring.lock().video_config().as_deref(), Some(&config(16)));
        assert_eq!(p.ring.stats().video_packets, 3);

        // Empty drain, then a batch with a keyframe of the same configuration (no reset).
        s.store(false).unwrap();
        s.store(false).unwrap();
        check_scratch(&s);
        assert_eq!(p.ring.stats().video_packets, 11);
        assert_eq!(s.last_key_pts, Some(8 * FRAME));

        // The encoder changes its configuration at the next keyframe: the ring video resets
        // and keeps only packets on the new configuration.
        s.encoder.config = config(32);
        s.store(false).unwrap();
        check_scratch(&s);
        assert_eq!(s.config, Some(config(32)));
        assert_eq!(p.ring.lock().video_config().as_deref(), Some(&config(32)));
        assert_eq!(p.ring.stats().video_packets, 2);

        // Flush drains the rest; every stored packet is on the video track.
        s.store(true).unwrap();
        check_scratch(&s);
        assert!(!s.need_key);
        let ring = p.ring.lock();
        assert_eq!(ring.stats().video_packets, 3);
        assert_eq!(ring.stats().dropped_awaiting_keyframe, 1);
        assert_eq!(ring.total_bytes(), 300);
    }
}
