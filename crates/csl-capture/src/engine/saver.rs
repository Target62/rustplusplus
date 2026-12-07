//! Background clip saver: waits for the requested range to be buffered, snapshots it and
//! muxes it to MP4 on a low-priority thread.

use crate::buffer::{SharedReplayBuffer, SnapshotError};
use crate::clock;
use crate::mux::{self, MuxAudioTrack, MuxError, MuxOptions, MuxVideoTrack};
use crate::thread_role::{ThreadRole, set_current_thread_role};
use csl_contracts::clip::{AudioCodec, AudioTrackInfo, VideoInfo};
use csl_contracts::recorder::{RecorderError, RecorderErrorCode, RecorderEvent, SaveClipRequest};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::JoinHandle;
use std::time::Duration;

/// How long past `end_us` the saver waits for frames before saving what it has.
pub(crate) const END_GRACE_US: i64 = 3_000_000;

pub(crate) struct SaveJob {
    pub request: SaveClipRequest,
    pub ring: SharedReplayBuffer,
    pub fps: u32,
    pub encoder: Option<String>,
    /// Whether the pipeline is still producing video (if not, there is nothing to wait for).
    pub buffering: Arc<AtomicBool>,
}

pub(crate) struct Saver {
    tx: Option<Sender<SaveJob>>,
    join: Option<JoinHandle<()>>,
}

impl Saver {
    pub fn spawn(events: Sender<RecorderEvent>) -> Self {
        let (tx, rx) = mpsc::channel::<SaveJob>();
        let join = std::thread::Builder::new()
            .name("csl-saver".into())
            .spawn(move || saver_main(rx, events))
            .ok();
        if join.is_none() {
            tracing::error!("failed to spawn saver thread");
        }
        Self { tx: Some(tx), join }
    }

    /// Queue a job. Returns it back if the saver thread is gone.
    pub fn submit(&self, job: SaveJob) -> Result<(), SaveJob> {
        match &self.tx {
            Some(tx) if self.join.is_some() => tx.send(job).map_err(|e| e.0),
            _ => Err(job),
        }
    }

    /// Finish queued jobs and stop the thread.
    pub fn shutdown(&mut self) {
        self.tx = None;
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

impl Drop for Saver {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn saver_main(rx: Receiver<SaveJob>, events: Sender<RecorderEvent>) {
    set_current_thread_role(ThreadRole::Saver);
    for job in rx {
        let clip_id = job.request.clip_id;
        let event = match save(&job) {
            Ok(ev) => ev,
            Err(error) => {
                tracing::warn!(%clip_id, error = %error.message, "clip save failed");
                RecorderEvent::ClipFailed { clip_id, error }
            }
        };
        if events.send(event).is_err() {
            break;
        }
    }
}

fn err(code: RecorderErrorCode, message: impl Into<String>) -> RecorderError {
    RecorderError {
        code,
        message: message.into(),
        recoverable: true,
    }
}

/// How long after the video covers the clip the saver keeps waiting for audio to catch up
/// (a stalled or restarted audio pipeline must not hold the save for the whole grace).
pub(crate) const AUDIO_GRACE_US: i64 = 1_500_000;

/// Wait until the video covers `end_us` and every audio track covers the video's end (the
/// last frame presented before `end_us` ends at most one frame later), so a clip saved under
/// CPU load does not lose its last audio frames to delivery latency. Bounded by
/// [`END_GRACE_US`] past the end and [`AUDIO_GRACE_US`] past the video.
fn wait_for_range(job: &SaveJob) {
    let end = job.request.end_us;
    let frame_us = 1_000_000 / i64::from(job.fps.max(1));
    let mut video_ready_at = None;
    loop {
        let (video_end, audio_end) = {
            let ring = job.ring.lock();
            (ring.video_end_us(), ring.audio_end_us())
        };
        let now = clock::now_us();
        if !job.buffering.load(Ordering::Acquire) || now > end + END_GRACE_US {
            return;
        }
        if let Some(v) = video_end.filter(|&v| v >= end) {
            let audio_ready = audio_end.is_none_or(|a| a >= v.min(end + frame_us));
            let since = *video_ready_at.get_or_insert(now);
            if audio_ready || now > since + AUDIO_GRACE_US {
                if !audio_ready {
                    tracing::warn!(
                        clip_id = %job.request.clip_id,
                        "audio did not catch up with the clip end; saving what is buffered"
                    );
                }
                return;
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

pub(crate) fn save(job: &SaveJob) -> Result<RecorderEvent, RecorderError> {
    let req = &job.request;
    wait_for_range(job);
    let snap = job
        .ring
        .snapshot(req.start_us, req.end_us)
        .map_err(|e| match e {
            SnapshotError::InvalidRange { .. } => {
                err(RecorderErrorCode::InvalidRequest, e.to_string())
            }
            _ => err(RecorderErrorCode::RangeNotBuffered, e.to_string()),
        })?;
    let vcfg = snap
        .video_config
        .clone()
        .ok_or_else(|| err(RecorderErrorCode::Internal, "no video configuration"))?;
    let audio: Vec<_> = snap
        .audio
        .iter()
        .filter_map(|a| a.config.as_ref().map(|c| (c.clone(), &a.packets)))
        .collect();
    let mux_audio: Vec<MuxAudioTrack<'_>> = audio
        .iter()
        .map(|(c, p)| MuxAudioTrack {
            config: c,
            packets: p,
        })
        .collect();
    let path = Path::new(&req.output_path);
    let summary = mux::write_mp4(
        path,
        MuxVideoTrack {
            config: &vcfg,
            packets: &snap.video,
        },
        &mux_audio,
        &MuxOptions::default(),
    )
    .map_err(|e| match e {
        MuxError::Io(io) => err(RecorderErrorCode::Io, format!("{}: {io}", req.output_path)),
        other => err(RecorderErrorCode::Internal, other.to_string()),
    })?;
    let duration_us = summary.duration_us.max(0);
    Ok(RecorderEvent::ClipSaved {
        clip_id: req.clip_id,
        path: req.output_path.clone(),
        start_us: snap.start_us,
        end_us: snap.start_us + duration_us,
        duration_ms: (duration_us / 1_000) as u64,
        size_bytes: summary.size_bytes,
        video: VideoInfo {
            codec: vcfg.codec,
            width: vcfg.width,
            height: vcfg.height,
            fps: job.fps as f32,
            bitrate_kbps: summary.video_bitrate_kbps(),
            encoder: job.encoder.clone(),
        },
        audio_tracks: audio
            .iter()
            .enumerate()
            .map(|(i, (c, _))| AudioTrackInfo {
                index: i as u32,
                role: c.role,
                codec: AudioCodec::Aac,
                sample_rate: c.sample_rate,
                channels: c.channels,
                bitrate_kbps: c.bitrate_kbps,
                // SEC-201: what this track carries, from the per-AU stamps (the same value
                // names the track in the file). `None` only if the muxer reported nothing.
                sources: summary.audio_sources.get(i).map(|s| s.to_vec()),
            })
            .collect(),
    })
}
