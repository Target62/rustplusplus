//! Encoded replay ring buffer.
//!
//! Holds encoded access units (video + up to four AAC tracks) on the capture clock, bounded
//! by duration **and** bytes. Video is evicted a whole GOP at a time so the buffer always
//! starts at a keyframe; audio is trimmed to the video start.
//!
//! # Complexity
//! * `push` is O(1) amortized: a `VecDeque` push plus, occasionally, popping one GOP from the
//!   front (each packet is popped at most once). After the deques reach their steady-state
//!   capacity no allocation happens besides the payload the encoder already allocated
//!   (`Bytes` is moved in, never copied).
//! * `snapshot` is O(log n) to locate the range plus O(k) reference-count increments for the
//!   k packets returned. Payloads are never copied.
//!
//! # Locking strategy ([`SharedReplayBuffer`])
//! A single `std::sync::Mutex` guards the whole buffer. Producers (the video encode thread
//! and the audio thread) hold it only for one `push` (sub-microsecond, see the report's
//! microbenchmarks). The saver holds it only while cloning the packet *handles* of the
//! requested range (tens of nanoseconds per packet, e.g. ≈1–2 ms worst case for a full
//! 120 s buffer at 240 fps with four audio tracks); muxing and file I/O happen after the lock
//! is released on the snapshot copy. A lock-free design was rejected: it would need either
//! per-packet atomics on the hot path or epoch reclamation, for no measurable gain at
//! ≤ 240 + 4×47 pushes per second.

use crate::audio::AudioTrackConfig;
use crate::mux::VideoCodecConfig;
use bytes::Bytes;
use csl_contracts::settings::ReplaySettings;
use csl_contracts::time::CaptureMicros;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard};

/// Track id of the (single) video track.
pub const VIDEO_TRACK: u32 = 0;
/// Maximum number of audio tracks (Mix, Game, Voice, Microphone).
pub const MAX_AUDIO_TRACKS: usize = 4;
const MAX_TRACKS: usize = 1 + MAX_AUDIO_TRACKS;

/// One encoded access unit on the capture clock.
///
/// Video payloads are Annex-B (start-code delimited NAL units); audio payloads are raw AAC
/// access units without ADTS headers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncodedPacket {
    /// [`VIDEO_TRACK`] or an audio track id `1..=4`.
    pub track: u32,
    /// Presentation timestamp, capture µs.
    pub pts_us: CaptureMicros,
    /// Decode timestamp, capture µs (equal to `pts_us` without B-frames and for audio).
    pub dts_us: CaptureMicros,
    pub duration_us: i64,
    pub keyframe: bool,
    pub data: Bytes,
    /// Audio: the capture sources this AU may carry (`csl_audio::SourceSet`, stamped by the
    /// audio engine; SEC-201). The muxer names the Mix track after their union and the clip's
    /// `AudioTrackInfo.sources` reports it. Empty for video.
    pub sources: csl_audio::SourceSet,
}

impl EncodedPacket {
    #[inline]
    pub fn end_us(&self) -> CaptureMicros {
        self.pts_us + self.duration_us.max(0)
    }
}

/// Size limits of the ring buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BufferLimits {
    /// Minimum duration that is kept (the buffer holds between this and this + one GOP).
    pub max_duration_us: i64,
    /// Hard cap on payload bytes across all tracks.
    pub max_bytes: u64,
}

impl BufferLimits {
    pub fn from_settings(s: &ReplaySettings) -> Self {
        Self {
            max_duration_us: i64::from(s.buffer_seconds.max(1)) * 1_000_000,
            max_bytes: u64::from(s.max_memory_mb.max(1)) * 1024 * 1024,
        }
    }
}

/// Outcome of a successful [`ReplayBuffer::push`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PushOutcome {
    Stored,
    /// A video delta frame arrived while no keyframe was buffered; it cannot be decoded and
    /// was discarded. The encoder should be asked for a keyframe.
    DroppedAwaitingKeyframe,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PushError {
    #[error("unknown track id {0}")]
    UnknownTrack(u32),
    #[error("track {track}: timestamp {ts_us} is not after the previous one ({prev_us})")]
    NonMonotonic {
        track: u32,
        ts_us: CaptureMicros,
        prev_us: CaptureMicros,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SnapshotError {
    #[error("invalid range: end ({end_us}) is not after start ({start_us})")]
    InvalidRange {
        start_us: CaptureMicros,
        end_us: CaptureMicros,
    },
    #[error("no video is buffered")]
    Empty,
    #[error(
        "requested range {start_us}..{end_us} is outside the buffered range {buffered_start_us}..{buffered_end_us}"
    )]
    RangeNotBuffered {
        start_us: CaptureMicros,
        end_us: CaptureMicros,
        buffered_start_us: CaptureMicros,
        buffered_end_us: CaptureMicros,
    },
}

/// Packets of a saved range. Payloads share memory with the ring buffer.
#[derive(Debug, Clone)]
pub struct Snapshot {
    /// Video packets in decode order, starting with a keyframe.
    pub video: Vec<EncodedPacket>,
    /// Codec configuration the video packets were encoded with.
    pub video_config: Option<Arc<VideoCodecConfig>>,
    /// Every audio track that has data in the range, ordered by track id.
    pub audio: Vec<AudioSnapshot>,
    /// Actual start (presentation time of the first video frame).
    pub start_us: CaptureMicros,
    /// Actual end (end of the last video frame).
    pub end_us: CaptureMicros,
}

/// Audio packets of one track in a [`Snapshot`].
#[derive(Debug, Clone)]
pub struct AudioSnapshot {
    pub track: u32,
    /// Configuration registered with [`ReplayBuffer::set_audio_config`], if any.
    pub config: Option<Arc<AudioTrackConfig>>,
    pub packets: Vec<EncodedPacket>,
}

/// Counters for diagnostics.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BufferStats {
    pub video_packets: usize,
    pub audio_packets: usize,
    pub bytes: u64,
    /// Presentation time of the first buffered video frame.
    pub start_us: Option<CaptureMicros>,
    /// End of the last buffered video frame.
    pub end_us: Option<CaptureMicros>,
    pub evicted_gops: u64,
    pub dropped_awaiting_keyframe: u64,
    /// Times a single GOP exceeded the byte cap and the video had to be discarded.
    pub overflow_resets: u64,
}

impl BufferStats {
    pub fn duration_us(&self) -> i64 {
        match (self.start_us, self.end_us) {
            (Some(s), Some(e)) => (e - s).max(0),
            _ => 0,
        }
    }
}

#[derive(Debug, Default)]
struct Ring {
    packets: VecDeque<EncodedPacket>,
    bytes: u64,
}

impl Ring {
    fn pop_front(&mut self) -> Option<EncodedPacket> {
        let p = self.packets.pop_front()?;
        self.bytes -= p.data.len() as u64;
        Some(p)
    }
}

/// The ring buffer itself (single-threaded; see [`SharedReplayBuffer`]).
#[derive(Debug)]
pub struct ReplayBuffer {
    limits: BufferLimits,
    tracks: [Ring; MAX_TRACKS],
    /// Sequence number of `tracks[0].packets.front()`.
    video_base_seq: u64,
    /// Sequence numbers of buffered video keyframes, ascending.
    keyframes: VecDeque<u64>,
    awaiting_keyframe: bool,
    stats: BufferStats,
    video_config: Option<Arc<VideoCodecConfig>>,
    audio_configs: [Option<Arc<AudioTrackConfig>>; MAX_AUDIO_TRACKS],
}

impl ReplayBuffer {
    pub fn new(limits: BufferLimits) -> Self {
        Self {
            limits,
            tracks: Default::default(),
            video_base_seq: 0,
            keyframes: VecDeque::new(),
            awaiting_keyframe: true,
            stats: BufferStats::default(),
            video_config: None,
            audio_configs: Default::default(),
        }
    }

    /// Register the codec configuration of the video packets that follow. If it differs from
    /// the current one, the buffered video can no longer be muxed with it and is discarded.
    /// Returns whether buffered video was discarded.
    pub fn set_video_config(&mut self, config: VideoCodecConfig) -> bool {
        if self.video_config.as_deref() == Some(&config) {
            return false;
        }
        let had_video = !self.video().is_empty();
        self.clear_video();
        self.video_config = Some(Arc::new(config));
        had_video
    }

    pub fn video_config(&self) -> Option<Arc<VideoCodecConfig>> {
        self.video_config.clone()
    }

    /// Register the configuration of an audio track (track id `1..=4`); a changed
    /// configuration discards that track's buffered packets.
    pub fn set_audio_config(&mut self, track: u32, config: AudioTrackConfig) {
        let Some(slot) = (track as usize)
            .checked_sub(1)
            .and_then(|i| self.audio_configs.get_mut(i))
        else {
            return;
        };
        if slot.as_deref() != Some(&config) {
            *slot = Some(Arc::new(config));
            let ring = &mut self.tracks[track as usize];
            ring.packets.clear();
            ring.bytes = 0;
        }
    }

    fn clear_video(&mut self) {
        let v = &mut self.tracks[VIDEO_TRACK as usize];
        self.video_base_seq += v.packets.len() as u64;
        v.packets.clear();
        v.bytes = 0;
        self.keyframes.clear();
        self.awaiting_keyframe = true;
    }

    pub fn limits(&self) -> BufferLimits {
        self.limits
    }

    /// Change the limits; excess data is evicted on the next push.
    pub fn set_limits(&mut self, limits: BufferLimits) {
        self.limits = limits;
        self.evict();
    }

    /// Drop all buffered audio (keeps video and the track configurations). Used when the
    /// audio pipeline restarts on a new timeline while video keeps running: the muxer needs
    /// every audio track to be one gap-free run of access units.
    pub fn clear_audio(&mut self) {
        for t in &mut self.tracks[1..] {
            t.packets.clear();
            t.bytes = 0;
        }
    }

    /// Drop everything (e.g. after the codec configuration changed).
    pub fn clear(&mut self) {
        for t in &mut self.tracks {
            t.packets.clear();
            t.bytes = 0;
        }
        self.keyframes.clear();
        self.video_base_seq = 0;
        self.awaiting_keyframe = true;
    }

    pub fn total_bytes(&self) -> u64 {
        self.tracks.iter().map(|t| t.bytes).sum()
    }

    /// Presentation time of the newest buffered video frame end, if any.
    pub fn video_end_us(&self) -> Option<CaptureMicros> {
        self.video().back().map(|p| p.end_us())
    }

    /// The earliest buffered end among the configured audio tracks (`None` without audio
    /// tracks; `CaptureMicros::MIN` for a configured track that holds nothing yet). Audio is
    /// delivered later than video (mixing deadline + AAC encode), so the saver uses this to
    /// wait until every track covers the clip.
    pub fn audio_end_us(&self) -> Option<CaptureMicros> {
        self.audio_configs
            .iter()
            .zip(&self.tracks[1..])
            .filter(|(config, _)| config.is_some())
            .map(|(_, ring)| {
                ring.packets
                    .back()
                    .map_or(CaptureMicros::MIN, EncodedPacket::end_us)
            })
            .min()
    }

    pub fn stats(&self) -> BufferStats {
        let mut s = self.stats;
        s.video_packets = self.video().len();
        s.audio_packets = self.tracks[1..].iter().map(|t| t.packets.len()).sum();
        s.bytes = self.total_bytes();
        s.start_us = self.video_start_pts();
        s.end_us = self.video_end_us();
        s
    }

    fn video(&self) -> &VecDeque<EncodedPacket> {
        &self.tracks[VIDEO_TRACK as usize].packets
    }

    fn video_start_pts(&self) -> Option<CaptureMicros> {
        // The first packet is a keyframe; with B-frames it still has the smallest pts of its
        // (closed) GOP.
        self.video().front().map(|p| p.pts_us)
    }

    /// Append a packet. Packets of one track must arrive in decode order.
    pub fn push(&mut self, packet: EncodedPacket) -> Result<PushOutcome, PushError> {
        let track = packet.track;
        if track as usize >= MAX_TRACKS {
            return Err(PushError::UnknownTrack(track));
        }
        let ring = &mut self.tracks[track as usize];
        if let Some(prev) = ring.packets.back() {
            let (prev_ts, ts) = if track == VIDEO_TRACK {
                (prev.dts_us, packet.dts_us)
            } else {
                (prev.pts_us, packet.pts_us)
            };
            if ts <= prev_ts {
                return Err(PushError::NonMonotonic {
                    track,
                    ts_us: ts,
                    prev_us: prev_ts,
                });
            }
        }
        if track == VIDEO_TRACK {
            if !packet.keyframe && self.awaiting_keyframe {
                self.stats.dropped_awaiting_keyframe += 1;
                return Ok(PushOutcome::DroppedAwaitingKeyframe);
            }
            if packet.keyframe {
                self.awaiting_keyframe = false;
                let seq = self.video_base_seq + ring.packets.len() as u64;
                self.keyframes.push_back(seq);
            }
        }
        ring.bytes += packet.data.len() as u64;
        ring.packets.push_back(packet);
        self.evict();
        Ok(PushOutcome::Stored)
    }

    fn pop_video_front(&mut self) {
        if self.tracks[0].pop_front().is_some() {
            self.video_base_seq += 1;
            while self
                .keyframes
                .front()
                .is_some_and(|&k| k < self.video_base_seq)
            {
                self.keyframes.pop_front();
            }
        }
    }

    fn video_span_from(&self, seq: u64) -> i64 {
        let v = self.video();
        match (v.get((seq - self.video_base_seq) as usize), v.back()) {
            (Some(first), Some(last)) => last.dts_us + last.duration_us.max(0) - first.dts_us,
            _ => 0,
        }
    }

    fn evict(&mut self) {
        // 1. Video: whole GOPs.
        loop {
            let over_bytes = self.total_bytes() > self.limits.max_bytes;
            let can_drop_gop = self.keyframes.len() >= 2;
            let drop_for_time = can_drop_gop
                && self.video_span_from(self.keyframes[1]) >= self.limits.max_duration_us;
            if can_drop_gop && (over_bytes || drop_for_time) {
                let next_key = self.keyframes[1];
                while self.video_base_seq < next_key {
                    self.pop_video_front();
                }
                self.stats.evicted_gops += 1;
            } else if over_bytes && !self.video().is_empty() && !can_drop_gop {
                // Only one (still open) GOP is buffered and it alone exceeds the hard memory
                // cap: nothing decodable can be kept. Drop it and wait for the next keyframe.
                let bytes_audio: u64 = self.tracks[1..].iter().map(|t| t.bytes).sum();
                if bytes_audio > self.limits.max_bytes {
                    // Audio alone is over budget; it is trimmed below.
                    break;
                }
                while !self.video().is_empty() {
                    self.pop_video_front();
                }
                self.keyframes.clear();
                self.awaiting_keyframe = true;
                self.stats.overflow_resets += 1;
            } else {
                break;
            }
        }
        // 2. Audio: trim to the video start, and independently by duration (covers the case
        //    where video is not being produced, e.g. while waiting for the game window).
        let video_start = self.video_start_pts();
        let max_audio_span = self.limits.max_duration_us;
        for t in 1..MAX_TRACKS {
            let ring = &mut self.tracks[t];
            let newest_end = match ring.packets.back() {
                Some(p) => p.end_us(),
                None => continue,
            };
            while let Some(front) = ring.packets.front() {
                let before_video = video_start.is_some_and(|vs| front.end_us() <= vs);
                let too_old = newest_end - front.pts_us > max_audio_span;
                if before_video || too_old {
                    ring.pop_front();
                } else {
                    break;
                }
            }
        }
        // 3. Audio-only overflow (no video buffered): oldest audio first.
        while self.total_bytes() > self.limits.max_bytes {
            let oldest = (1..MAX_TRACKS)
                .filter_map(|t| self.tracks[t].packets.front().map(|p| (p.pts_us, t)))
                .min();
            match oldest {
                Some((_, t)) => {
                    self.tracks[t].pop_front();
                }
                None => break,
            }
        }
    }

    /// Collect the packets needed to present `start_us..end_us`.
    ///
    /// `start_us` is snapped back to the previous keyframe (or clamped forward to the first
    /// buffered one); `end_us` is clamped to what is buffered. The video part ends with the
    /// last frame (in decode order) presented before `end_us`, so every reference frame is
    /// included.
    pub fn snapshot(
        &self,
        start_us: CaptureMicros,
        end_us: CaptureMicros,
    ) -> Result<Snapshot, SnapshotError> {
        if end_us <= start_us {
            return Err(SnapshotError::InvalidRange { start_us, end_us });
        }
        let video = self.video();
        let (Some(first), Some(last)) = (video.front(), video.back()) else {
            return Err(SnapshotError::Empty);
        };
        let buffered_start_us = first.pts_us;
        let buffered_end_us = last.end_us();
        let not_buffered = SnapshotError::RangeNotBuffered {
            start_us,
            end_us,
            buffered_start_us,
            buffered_end_us,
        };
        if end_us <= buffered_start_us || start_us >= buffered_end_us {
            return Err(not_buffered);
        }
        let base = self.video_base_seq;
        let key_pts = |seq: u64| video[(seq - base) as usize].pts_us;
        // Last keyframe presented at or before start_us; the first one if start is earlier.
        let k = self.keyframes.partition_point(|&s| key_pts(s) <= start_us);
        let first_idx = (self.keyframes[k.saturating_sub(1)] - base) as usize;
        // Last packet (decode order) presented before end_us. pts >= dts, so it lies before
        // the first packet with dts >= end_us.
        let mut upper = video.partition_point(|p| p.dts_us < end_us);
        while upper > first_idx && video[upper - 1].pts_us >= end_us {
            upper -= 1;
        }
        if upper <= first_idx {
            return Err(not_buffered);
        }
        let out_video: Vec<EncodedPacket> = video.range(first_idx..upper).cloned().collect();
        let actual_start = out_video
            .iter()
            .map(|p| p.pts_us)
            .min()
            .unwrap_or(buffered_start_us);
        let actual_end = out_video
            .iter()
            .map(EncodedPacket::end_us)
            .max()
            .unwrap_or(buffered_end_us);

        let mut audio = Vec::new();
        for (t, ring) in self.tracks.iter().enumerate().skip(1) {
            let p = &ring.packets;
            // One extra AU of pre-roll before the first one covering the start: the first
            // decoded AAC frame lacks its MDCT overlap; the muxer's edit list trims it.
            let lo = p
                .partition_point(|a| a.end_us() <= actual_start)
                .saturating_sub(1);
            let hi = p.partition_point(|a| a.pts_us < actual_end);
            if hi > lo {
                audio.push(AudioSnapshot {
                    track: t as u32,
                    config: self.audio_configs[t - 1].clone(),
                    packets: p.range(lo..hi).cloned().collect(),
                });
            }
        }
        Ok(Snapshot {
            video: out_video,
            video_config: self.video_config.clone(),
            audio,
            start_us: actual_start,
            end_us: actual_end,
        })
    }
}

/// Thread-safe handle to a [`ReplayBuffer`] (cheap to clone). See the module docs for the
/// locking strategy.
#[derive(Debug, Clone)]
pub struct SharedReplayBuffer {
    inner: Arc<Mutex<ReplayBuffer>>,
}

impl SharedReplayBuffer {
    pub fn new(limits: BufferLimits) -> Self {
        Self {
            inner: Arc::new(Mutex::new(ReplayBuffer::new(limits))),
        }
    }

    /// Lock the buffer. A poisoned lock (a panic while holding it) is recovered: the buffer
    /// holds only plain data whose invariants are re-established by every operation.
    pub fn lock(&self) -> MutexGuard<'_, ReplayBuffer> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn push(&self, packet: EncodedPacket) -> Result<PushOutcome, PushError> {
        self.lock().push(packet)
    }

    pub fn snapshot(
        &self,
        start_us: CaptureMicros,
        end_us: CaptureMicros,
    ) -> Result<Snapshot, SnapshotError> {
        self.lock().snapshot(start_us, end_us)
    }

    pub fn stats(&self) -> BufferStats {
        self.lock().stats()
    }

    pub fn clear(&self) {
        self.lock().clear();
    }

    pub fn set_limits(&self, limits: BufferLimits) {
        self.lock().set_limits(limits);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME: i64 = 16_667; // ~60 fps

    fn vpkt(i: i64, key: bool, size: usize) -> EncodedPacket {
        EncodedPacket {
            track: VIDEO_TRACK,
            pts_us: i * FRAME,
            dts_us: i * FRAME,
            duration_us: FRAME,
            keyframe: key,
            data: Bytes::from(vec![0u8; size]),
            sources: csl_audio::SourceSet::EMPTY,
        }
    }

    fn apkt(track: u32, i: i64) -> EncodedPacket {
        EncodedPacket {
            track,
            pts_us: i * 21_333,
            dts_us: i * 21_333,
            duration_us: 21_333,
            keyframe: true,
            data: Bytes::from_static(&[1, 2, 3, 4]),
            sources: csl_audio::SourceSet::EMPTY,
        }
    }

    fn limits(secs: i64, bytes: u64) -> BufferLimits {
        BufferLimits {
            max_duration_us: secs * 1_000_000,
            max_bytes: bytes,
        }
    }

    /// 60 fps with a keyframe every 60 frames.
    fn fill(buf: &mut ReplayBuffer, frames: i64, size: usize) {
        for i in 0..frames {
            buf.push(vpkt(i, i % 60 == 0, size)).unwrap();
        }
    }

    #[test]
    fn drops_leading_delta_frames() {
        let mut b = ReplayBuffer::new(limits(10, u64::MAX));
        assert_eq!(
            b.push(vpkt(0, false, 10)).unwrap(),
            PushOutcome::DroppedAwaitingKeyframe
        );
        assert_eq!(b.push(vpkt(1, true, 10)).unwrap(), PushOutcome::Stored);
        assert_eq!(b.push(vpkt(2, false, 10)).unwrap(), PushOutcome::Stored);
        let s = b.stats();
        assert_eq!(s.video_packets, 2);
        assert_eq!(s.dropped_awaiting_keyframe, 1);
    }

    #[test]
    fn rejects_bad_tracks_and_non_monotonic() {
        let mut b = ReplayBuffer::new(limits(10, u64::MAX));
        let mut p = vpkt(0, true, 1);
        p.track = 9;
        assert_eq!(b.push(p), Err(PushError::UnknownTrack(9)));
        b.push(vpkt(5, true, 1)).unwrap();
        assert!(matches!(
            b.push(vpkt(5, false, 1)),
            Err(PushError::NonMonotonic { .. })
        ));
        b.push(apkt(1, 3)).unwrap();
        assert!(matches!(
            b.push(apkt(1, 2)),
            Err(PushError::NonMonotonic { .. })
        ));
    }

    #[test]
    fn evicts_whole_gops_by_duration() {
        let mut b = ReplayBuffer::new(limits(5, u64::MAX));
        fill(&mut b, 60 * 30, 100);
        let s = b.stats();
        let dur = s.duration_us();
        assert!(
            dur >= 5_000_000,
            "keeps at least the configured duration: {dur}"
        );
        assert!(dur < 6_000_000 + FRAME, "at most one extra GOP: {dur}");
        // Starts at a keyframe.
        let lock = &b;
        assert!(lock.video().front().unwrap().keyframe);
        assert_eq!(lock.video().front().unwrap().pts_us % (60 * FRAME), 0);
        assert!(s.evicted_gops > 0);
    }

    #[test]
    fn evicts_whole_gops_by_bytes() {
        // 1000 bytes/frame, 60 frames/GOP = 60 kB per GOP. Cap at 200 kB.
        let mut b = ReplayBuffer::new(limits(3600, 200_000));
        fill(&mut b, 600, 1000);
        let s = b.stats();
        assert!(s.bytes <= 200_000);
        assert!(s.bytes > 200_000 - 60_000 - 1000);
        assert!(b.video().front().unwrap().keyframe);
    }

    #[test]
    fn single_oversized_gop_resets_and_waits_for_keyframe() {
        let mut b = ReplayBuffer::new(limits(3600, 5_000));
        b.push(vpkt(0, true, 2_000)).unwrap();
        b.push(vpkt(1, false, 2_000)).unwrap();
        b.push(vpkt(2, false, 2_000)).unwrap(); // 6000 > 5000 with one GOP
        assert_eq!(b.stats().video_packets, 0);
        assert_eq!(b.stats().overflow_resets, 1);
        assert_eq!(
            b.push(vpkt(3, false, 10)).unwrap(),
            PushOutcome::DroppedAwaitingKeyframe
        );
        b.push(vpkt(4, true, 10)).unwrap();
        assert_eq!(b.stats().video_packets, 1);
    }

    #[test]
    fn audio_trimmed_to_video_start() {
        let mut b = ReplayBuffer::new(limits(2, u64::MAX));
        for i in 0..(60 * 10) {
            b.push(vpkt(i, i % 60 == 0, 10)).unwrap();
            // ~47 AAC frames per second interleaved.
            let a = i * FRAME / 21_333;
            if b.tracks[1]
                .packets
                .back()
                .is_none_or(|p| p.pts_us < a * 21_333)
            {
                b.push(apkt(1, a)).unwrap();
            }
        }
        let vstart = b.video_start_pts().unwrap();
        let first_audio = b.tracks[1].packets.front().unwrap();
        assert!(first_audio.end_us() > vstart);
        assert!(first_audio.pts_us <= vstart + 21_333);
    }

    #[test]
    fn audio_only_is_bounded_by_duration() {
        let mut b = ReplayBuffer::new(limits(2, u64::MAX));
        for i in 0..1000 {
            b.push(apkt(2, i)).unwrap();
        }
        let ring = &b.tracks[2].packets;
        let span = ring.back().unwrap().end_us() - ring.front().unwrap().pts_us;
        assert!(span <= 2_000_000 + 21_333);
        assert!(span >= 2_000_000 - 21_333);
    }

    #[test]
    fn snapshot_snaps_to_keyframe_and_clamps() {
        let mut b = ReplayBuffer::new(limits(60, u64::MAX));
        fill(&mut b, 600, 10); // 10 s, keyframes every 1 s
        for i in 0..470 {
            b.push(apkt(1, i)).unwrap();
            b.push(apkt(4, i)).unwrap();
        }
        // Start at 2.5 s -> snaps to 2 s keyframe.
        let s = b.snapshot(2_500_000, 4_000_000).unwrap();
        assert!(s.video[0].keyframe);
        assert_eq!(s.start_us, 120 * FRAME);
        assert_eq!(s.video[0].pts_us, 120 * FRAME);
        // Ends with the last frame presented before 4 s.
        let last = s.video.last().unwrap();
        assert!(last.pts_us < 4_000_000 && last.pts_us + FRAME >= 4_000_000);
        assert_eq!(s.end_us, last.end_us());
        assert_eq!(s.audio.len(), 2);
        assert_eq!(s.audio[0].track, 1);
        assert_eq!(s.audio[1].track, 4);
        for a in s.audio.iter().map(|a| &a.packets) {
            // One AU of pre-roll before the AU that covers the start.
            assert!(a[1].pts_us <= s.start_us && a[1].end_us() > s.start_us);
            assert_eq!(a[0].end_us(), a[1].pts_us);
            assert!(a.last().unwrap().pts_us < s.end_us);
        }
        // Start before the buffer clamps to the first keyframe; end after clamps too.
        let s = b.snapshot(-5_000_000, 50_000_000).unwrap();
        assert_eq!(s.start_us, 0);
        assert_eq!(s.video.len(), 600);
        // Payloads are shared, not copied.
        assert_eq!(
            s.video[3].data.as_ptr(),
            b.video()[3].data.as_ptr(),
            "snapshot must not copy payloads"
        );
        // Out of range / invalid.
        assert!(matches!(
            b.snapshot(20_000_000, 30_000_000),
            Err(SnapshotError::RangeNotBuffered { .. })
        ));
        assert!(matches!(
            b.snapshot(5, 5),
            Err(SnapshotError::InvalidRange { .. })
        ));
        assert!(matches!(
            ReplayBuffer::new(limits(1, 1)).snapshot(0, 1),
            Err(SnapshotError::Empty)
        ));
    }

    #[test]
    fn snapshot_with_b_frames_includes_references() {
        // Decode order: I0 P3 B1 B2 P6 B4 B5 ... (pts in frame units), dts = decode index - 1.
        let mut b = ReplayBuffer::new(limits(60, u64::MAX));
        let order: Vec<(i64, bool)> = {
            let mut v = vec![(0, true)];
            let mut base = 0;
            while base < 60 {
                v.push((base + 3, false));
                v.push((base + 1, false));
                v.push((base + 2, false));
                base += 3;
            }
            v
        };
        for (d, (pts, key)) in order.iter().enumerate() {
            b.push(EncodedPacket {
                track: 0,
                pts_us: (pts + 1) * FRAME,
                dts_us: d as i64 * FRAME,
                duration_us: FRAME,
                keyframe: *key,
                data: Bytes::from_static(b"x"),
                sources: csl_audio::SourceSet::EMPTY,
            })
            .unwrap();
        }
        // End between B1 and B2 of the second mini-GOP (pts frames 4..).
        let s = b.snapshot(0, 5 * FRAME + 10).unwrap();
        let pts: Vec<i64> = s.video.iter().map(|p| p.pts_us / FRAME - 1).collect();
        // Includes P6 (needed by B4) even though it is presented after the end.
        assert_eq!(pts, vec![0, 3, 1, 2, 6, 4]);
    }

    #[test]
    fn config_change_discards_incompatible_video() {
        let cfg = |w| VideoCodecConfig {
            codec: csl_contracts::clip::VideoCodec::H264,
            width: w,
            height: 16,
            parameter_sets: vec![vec![0x67, w as u8]],
        };
        let mut b = ReplayBuffer::new(limits(60, u64::MAX));
        assert!(!b.set_video_config(cfg(16)));
        fill(&mut b, 120, 10);
        assert!(!b.set_video_config(cfg(16)), "same config keeps video");
        assert_eq!(b.stats().video_packets, 120);
        assert!(b.set_video_config(cfg(32)), "new config drops video");
        assert_eq!(b.stats().video_packets, 0);
        assert_eq!(
            b.push(vpkt(200, false, 1)).unwrap(),
            PushOutcome::DroppedAwaitingKeyframe
        );
        b.push(vpkt(201, true, 1)).unwrap();
        let s = b.snapshot(0, i64::MAX / 2).unwrap();
        assert_eq!(s.video_config.unwrap().width, 32);
        // Audio configs travel with the snapshot.
        let acfg = AudioTrackConfig {
            role: csl_contracts::clip::AudioRole::Mix,
            sample_rate: 48_000,
            channels: 2,
            bitrate_kbps: 160,
            audio_specific_config: vec![0x11, 0x90],
            priming_samples: 1024,
        };
        b.set_audio_config(1, acfg.clone());
        b.set_audio_config(9, acfg.clone()); // ignored
        b.push(apkt(1, 157)).unwrap();
        let s = b.snapshot(0, i64::MAX / 2).unwrap();
        assert_eq!(s.audio[0].config.as_deref(), Some(&acfg));

        // The saver waits on the slowest configured audio track.
        assert_eq!(b.audio_end_us(), Some(158 * 21_333));
        b.set_audio_config(2, acfg.clone());
        assert_eq!(b.audio_end_us(), Some(CaptureMicros::MIN), "empty track");
        b.push(apkt(2, 165)).unwrap();
        assert_eq!(b.audio_end_us(), Some(158 * 21_333), "slowest track");
        b.push(apkt(1, 170)).unwrap();
        assert_eq!(b.audio_end_us(), Some(166 * 21_333));
        assert_eq!(ReplayBuffer::new(limits(1, 1)).audio_end_us(), None);
    }

    #[test]
    fn shared_buffer_concurrent_push_and_snapshot() {
        let shared = SharedReplayBuffer::new(limits(2, u64::MAX));
        let producer = {
            let s = shared.clone();
            std::thread::spawn(move || {
                for i in 0..5_000 {
                    s.push(vpkt(i, i % 30 == 0, 64)).unwrap();
                }
            })
        };
        let mut ok = 0;
        while !producer.is_finished() {
            if let Ok(snap) = shared.snapshot(i64::MIN / 2, i64::MAX / 2) {
                assert!(snap.video[0].keyframe);
                ok += 1;
            }
        }
        producer.join().unwrap();
        let snap = shared.snapshot(0, i64::MAX / 2).unwrap();
        assert!(snap.video[0].keyframe);
        assert!(ok > 0 || snap.video.len() > 1);
    }
}
