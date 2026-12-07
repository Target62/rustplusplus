//! Pure-Rust ISO-BMFF (MP4) muxer (ADR-0007).
//!
//! * `moov` is written before `mdat` ("faststart"): the whole sample table is known up front
//!   because clips are muxed from a replay-buffer snapshot.
//! * Video: H.264 (`avc1` + `avcC`) and HEVC (`hvc1` + `hvcC`). Input access units are
//!   Annex-B; they are rewritten on the fly to 4-byte length-prefixed NAL units, dropping
//!   parameter sets (carried in the sample entry) and access unit delimiters.
//! * Audio: AAC (`mp4a` + `esds`), raw access units plus their AudioSpecificConfig; up to
//!   four tracks whose handler names carry the role and, for the Mix, the sources mixed into
//!   it (`Mix (Game + Voice)`, see `handler`; SEC-201). The first
//!   audio track is the only enabled one (all audio tracks share alternate group 1).
//! * Timescales: video 90 kHz (exact for 30/60/120/144/240 fps), audio = sample rate, movie
//!   1 kHz. `ctts` is written when pts ≠ dts. `stco` switches to `co64` above 4 GiB.
//! * Every track gets an edit list so all tracks start presenting at the first video frame:
//!   audio that starts earlier is skipped via `media_time`, later tracks get an empty edit.
//! * AAC priming / pre-roll: audio `pts_us` is the capture time of the first PCM sample an AU
//!   decodes to (encoder delay already applied, `csl-audio` convention), but the first
//!   decoded AU of a track is never presentable — at a stream start it is the encoder's
//!   priming, after a cut it lacks its MDCT overlap partner. The edit list therefore always
//!   skips at least [`audio_pre_roll_samples`] (`max(priming, 1024)`) samples: `elst`
//!   `media_time` = the priming at a stream start, or the exact offset to the first video
//!   frame when the snapshot carries an earlier AU (the replay buffer adds one AU of
//!   pre-roll).
//! * Output goes to `<path>.part`, is fsynced and atomically renamed.

pub mod aac;
mod handler;
pub mod nal;
mod remux;

pub use remux::{
    AudioTrackLayout, RemuxInfo, RemuxOptions, probe_audio_tracks, remux_audio, remux_without_roles,
};

use crate::audio::AudioTrackConfig;
use crate::buffer::EncodedPacket;
use csl_audio::SourceSet;
use csl_contracts::clip::{AudioRole, VideoCodec};
use std::fs::{self, File};
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};

/// Video track timescale (ticks per second).
pub const VIDEO_TIMESCALE: u32 = 90_000;
/// Movie (mvhd/tkhd/elst) timescale.
pub const MOVIE_TIMESCALE: u32 = 1_000;
/// Maximum number of audio tracks in one file.
pub const MAX_AUDIO_TRACKS: usize = 4;

#[derive(Debug, thiserror::Error)]
pub enum MuxError {
    #[error("invalid video bitstream: {0}")]
    InvalidBitstream(String),
    #[error("invalid audio configuration: {0}")]
    InvalidAudioConfig(String),
    #[error("codec {0:?} is not supported by the MP4 muxer")]
    UnsupportedCodec(VideoCodec),
    #[error("no video samples to write")]
    NoVideo,
    #[error("too many audio tracks: {0} (max {MAX_AUDIO_TRACKS})")]
    TooManyAudioTracks(usize),
    #[error("internal muxer error: {0}")]
    Internal(String),
    /// The input of [`remux_without_roles`] is not an MP4 this muxer can rewrite.
    #[error("invalid MP4 input: {0}")]
    InvalidMp4(String),
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),
}

/// Out-of-band configuration of the video stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoCodecConfig {
    pub codec: VideoCodec,
    pub width: u32,
    pub height: u32,
    /// Parameter-set NAL units without start codes: H.264 SPS(s) then PPS(s); HEVC VPS, SPS,
    /// PPS.
    pub parameter_sets: Vec<Vec<u8>>,
}

impl VideoCodecConfig {
    /// Extract the parameter sets from an Annex-B buffer (an IDR access unit or an MF
    /// `MF_MT_MPEG_SEQUENCE_HEADER` blob) and parse the picture size.
    pub fn from_annex_b(codec: VideoCodec, data: &[u8]) -> Result<Self, MuxError> {
        let mut sets: Vec<Vec<u8>> = Vec::new();
        for n in nal::annex_b_nals(data) {
            let is_ps = match codec {
                VideoCodec::H264 => {
                    matches!(nal::h264_nal_type(n), nal::H264_NAL_SPS | nal::H264_NAL_PPS)
                }
                VideoCodec::Hevc => matches!(
                    nal::hevc_nal_type(n),
                    nal::HEVC_NAL_VPS | nal::HEVC_NAL_SPS | nal::HEVC_NAL_PPS
                ),
                VideoCodec::Av1 => return Err(MuxError::UnsupportedCodec(codec)),
            };
            if is_ps && !sets.iter().any(|s| s == n) {
                sets.push(n.to_vec());
            }
        }
        Self::from_parameter_sets(codec, sets)
    }

    /// Build from parameter-set NAL units (no start codes).
    pub fn from_parameter_sets(codec: VideoCodec, sets: Vec<Vec<u8>>) -> Result<Self, MuxError> {
        let (width, height) = match codec {
            VideoCodec::H264 => {
                let sps = sets
                    .iter()
                    .find(|s| nal::h264_nal_type(s) == nal::H264_NAL_SPS)
                    .ok_or_else(|| MuxError::InvalidBitstream("no H.264 SPS".into()))?;
                if !sets
                    .iter()
                    .any(|s| nal::h264_nal_type(s) == nal::H264_NAL_PPS)
                {
                    return Err(MuxError::InvalidBitstream("no H.264 PPS".into()));
                }
                let p = nal::parse_h264_sps(sps)?;
                (p.width, p.height)
            }
            VideoCodec::Hevc => {
                let sps = sets
                    .iter()
                    .find(|s| nal::hevc_nal_type(s) == nal::HEVC_NAL_SPS)
                    .ok_or_else(|| MuxError::InvalidBitstream("no HEVC SPS".into()))?;
                for (t, name) in [(nal::HEVC_NAL_VPS, "VPS"), (nal::HEVC_NAL_PPS, "PPS")] {
                    if !sets.iter().any(|s| nal::hevc_nal_type(s) == t) {
                        return Err(MuxError::InvalidBitstream(format!("no HEVC {name}")));
                    }
                }
                let p = nal::parse_hevc_sps(sps)?;
                (p.width, p.height)
            }
            VideoCodec::Av1 => return Err(MuxError::UnsupportedCodec(codec)),
        };
        // Keep a canonical order: (VPS,) SPS, PPS.
        let mut sets = sets;
        sets.sort_by_key(|s| match codec {
            VideoCodec::H264 => nal::h264_nal_type(s),
            _ => nal::hevc_nal_type(s),
        });
        Ok(Self {
            codec,
            width,
            height,
            parameter_sets: sets,
        })
    }
}

/// Video input of [`write_mp4`].
#[derive(Debug, Clone, Copy)]
pub struct MuxVideoTrack<'a> {
    pub config: &'a VideoCodecConfig,
    /// Annex-B access units in decode order, starting with a keyframe.
    pub packets: &'a [EncodedPacket],
}

/// Audio input of [`write_mp4`].
#[derive(Debug, Clone, Copy)]
pub struct MuxAudioTrack<'a> {
    pub config: &'a AudioTrackConfig,
    /// Raw AAC access units in order.
    pub packets: &'a [EncodedPacket],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MuxOptions {
    /// Always use 64-bit chunk offsets (normally only above 4 GiB). Used by tests.
    pub force_co64: bool,
    /// Target interleaving chunk duration.
    pub chunk_duration_us: i64,
}

impl Default for MuxOptions {
    fn default() -> Self {
        Self {
            force_co64: false,
            chunk_duration_us: 500_000,
        }
    }
}

/// Result of a successful mux.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MuxSummary {
    pub size_bytes: u64,
    /// Presentation duration (movie timeline).
    pub duration_us: i64,
    pub video_frames: u64,
    pub video_bytes: u64,
    /// Frames per audio track, in output order.
    pub audio_frames: Vec<u64>,
    /// Capture sources per audio track, in output order (SEC-201; also in the `hdlr` names).
    pub audio_sources: Vec<SourceSet>,
    pub used_co64: bool,
}

impl MuxSummary {
    /// Average video bitrate in kbit/s.
    pub fn video_bitrate_kbps(&self) -> u32 {
        if self.duration_us <= 0 {
            return 0;
        }
        (self.video_bytes as u128 * 8 * 1_000 / self.duration_us as u128) as u32
    }
}

/// Mux to `path`, atomically: data goes to `<path>.part`, is fsynced, then renamed.
pub fn write_mp4(
    path: &Path,
    video: MuxVideoTrack<'_>,
    audio: &[MuxAudioTrack<'_>],
    opts: &MuxOptions,
) -> Result<MuxSummary, MuxError> {
    let mut plan = plan(video, audio, opts)?;
    let part = part_path(path);
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        fs::create_dir_all(dir)?;
    }
    let result = (|| -> Result<MuxSummary, MuxError> {
        let file = open_for_write(&part)?;
        let mut w = BufWriter::with_capacity(1 << 20, file);
        let summary = write_plan(&mut w, &mut plan, video, audio)?;
        let file = w.into_inner().map_err(|e| e.into_error())?;
        file.sync_all()?;
        drop(file);
        fs::rename(&part, path)?;
        sync_parent_dir(path);
        Ok(summary)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&part);
    }
    result
}

/// Mux into any writer (no atomic-rename semantics). Used by benchmarks and tests.
pub fn write_mp4_to<W: Write>(
    w: &mut W,
    video: MuxVideoTrack<'_>,
    audio: &[MuxAudioTrack<'_>],
    opts: &MuxOptions,
) -> Result<MuxSummary, MuxError> {
    let mut plan = plan(video, audio, opts)?;
    write_plan(w, &mut plan, video, audio)
}

/// `<path>.part`.
pub fn part_path(path: &Path) -> PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(".part");
    PathBuf::from(s)
}

#[cfg(windows)]
fn open_for_write(path: &Path) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    // FILE_FLAG_SEQUENTIAL_SCAN: hint the cache manager that we stream the file once.
    const FILE_FLAG_SEQUENTIAL_SCAN: u32 = 0x0800_0000;
    fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .custom_flags(FILE_FLAG_SEQUENTIAL_SCAN)
        .open(path)
}

#[cfg(not(windows))]
fn open_for_write(path: &Path) -> io::Result<File> {
    File::create(path)
}

#[cfg(unix)]
fn sync_parent_dir(path: &Path) {
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty())
        && let Ok(d) = File::open(dir)
    {
        let _ = d.sync_all();
    }
}

#[cfg(not(unix))]
fn sync_parent_dir(_path: &Path) {
    // NTFS journals the rename (MoveFileExW); there is no directory handle fsync on Windows.
}

// ---------------------------------------------------------------------------------------
// Planning
// ---------------------------------------------------------------------------------------

#[derive(Debug)]
struct SamplePlan {
    size: u32,
    /// Decode time relative to the track's first sample, track ticks.
    dts: i64,
    /// Composition offset, track ticks.
    cts: i64,
    duration: u32,
    keyframe: bool,
}

#[derive(Debug)]
struct ChunkPlan {
    track: usize,
    first_sample: usize,
    count: usize,
    start_us: i64,
    bytes: u64,
}

#[derive(Debug)]
struct TrackPlan {
    timescale: u32,
    samples: Vec<SamplePlan>,
    /// Indices into the packet slice of the samples (some packets may be skipped).
    packet_index: Vec<usize>,
    /// Absolute file offsets of this track's chunks, in chunk order.
    chunk_offsets: Vec<u64>,
    /// Samples per chunk, in chunk order.
    chunk_sizes: Vec<u32>,
    first_pts_us: i64,
    end_us: i64,
    /// Media time at which presentation starts (track ticks).
    media_start: i64,
    /// Media ticks after `media_start` that must never be presented (AAC priming/pre-roll).
    pre_roll: i64,
}

#[derive(Debug)]
struct Plan {
    tracks: Vec<TrackPlan>,
    chunks: Vec<ChunkPlan>,
    payload_bytes: u64,
    /// Presentation start (capture µs) = first video frame.
    t0_us: i64,
    use_co64: bool,
}

#[inline]
fn us_to_ticks(us: i64, timescale: u32) -> i64 {
    ((us as i128 * timescale as i128 + 500_000).div_euclid(1_000_000)) as i64
}

#[inline]
fn us_to_movie(us: i64) -> u64 {
    us_to_ticks(us.max(0), MOVIE_TIMESCALE) as u64
}

fn video_sample_size(codec: VideoCodec, data: &[u8]) -> Result<u64, MuxError> {
    if !nal::is_annex_b(data) {
        return Err(MuxError::InvalidBitstream(
            "video access unit is not Annex-B".into(),
        ));
    }
    Ok(nal::annex_b_nals(data)
        .filter(|n| !nal::is_stripped_nal(codec, n))
        .map(|n| 4 + n.len() as u64)
        .sum())
}

fn plan_track(
    packets: &[EncodedPacket],
    timescale: u32,
    size_of: &dyn Fn(&EncodedPacket) -> Result<u64, MuxError>,
) -> Result<TrackPlan, MuxError> {
    let mut samples = Vec::with_capacity(packets.len());
    let mut packet_index = Vec::with_capacity(packets.len());
    let mut abs_dts = Vec::with_capacity(packets.len());
    let mut base: Option<i64> = None;
    let mut prev_dts = i64::MIN;
    let mut first_pts_us = i64::MAX;
    let mut end_us = i64::MIN;
    for (i, p) in packets.iter().enumerate() {
        let size = size_of(p)?;
        if size == 0 {
            // E.g. an access unit made only of parameter sets: nothing to store.
            continue;
        }
        let size = u32::try_from(size)
            .map_err(|_| MuxError::InvalidBitstream("sample larger than 4 GiB".into()))?;
        let base_ticks = *base.get_or_insert_with(|| us_to_ticks(p.dts_us, timescale));
        let mut dts = us_to_ticks(p.dts_us, timescale) - base_ticks;
        if dts <= prev_dts {
            dts = prev_dts + 1;
        }
        prev_dts = dts;
        let cts = us_to_ticks(p.pts_us, timescale) - base_ticks - dts;
        first_pts_us = first_pts_us.min(p.pts_us);
        end_us = end_us.max(p.end_us());
        abs_dts.push(p.dts_us + p.duration_us.max(0));
        samples.push(SamplePlan {
            size,
            dts,
            cts,
            duration: 0,
            keyframe: p.keyframe,
        });
        packet_index.push(i);
    }
    // Durations from decode-time deltas; the last sample uses its own duration.
    let n = samples.len();
    for i in 0..n {
        let d = if i + 1 < n {
            samples[i + 1].dts - samples[i].dts
        } else {
            let last = &packets[packet_index[i]];
            let end = us_to_ticks(abs_dts[i], timescale);
            (end - us_to_ticks(last.dts_us, timescale)).max(1)
        };
        samples[i].duration = u32::try_from(d.max(1))
            .map_err(|_| MuxError::InvalidBitstream("sample duration overflow".into()))?;
    }
    let media_start = samples.iter().map(|s| s.dts + s.cts).min().unwrap_or(0);
    Ok(TrackPlan {
        timescale,
        samples,
        packet_index,
        chunk_offsets: Vec::new(),
        chunk_sizes: Vec::new(),
        first_pts_us: if n == 0 { 0 } else { first_pts_us },
        end_us: if n == 0 { 0 } else { end_us },
        media_start,
        pre_roll: 0,
    })
}

/// Samples at the start of an AAC track that are never presented: the encoder's priming
/// (stream start) and at least one AU of MDCT pre-roll (after a cut).
pub fn audio_pre_roll_samples(config: &AudioTrackConfig) -> u32 {
    config.priming_samples.max(AAC_FRAME_SAMPLES)
}

/// Samples per AAC-LC access unit.
pub const AAC_FRAME_SAMPLES: u32 = 1024;

fn plan(
    video: MuxVideoTrack<'_>,
    audio: &[MuxAudioTrack<'_>],
    opts: &MuxOptions,
) -> Result<Plan, MuxError> {
    if audio.len() > MAX_AUDIO_TRACKS {
        return Err(MuxError::TooManyAudioTracks(audio.len()));
    }
    let codec = video.config.codec;
    if codec == VideoCodec::Av1 {
        return Err(MuxError::UnsupportedCodec(codec));
    }
    let mut tracks = Vec::with_capacity(1 + audio.len());
    let vsize = move |p: &EncodedPacket| video_sample_size(codec, &p.data);
    let vt = plan_track(video.packets, VIDEO_TIMESCALE, &vsize)?;
    if vt.samples.is_empty() {
        return Err(MuxError::NoVideo);
    }
    if !vt.samples[0].keyframe {
        return Err(MuxError::InvalidBitstream(
            "video does not start with a keyframe".into(),
        ));
    }
    let t0_us = vt.first_pts_us;
    tracks.push(vt);
    for a in audio {
        let asc = aac::parse_asc(&a.config.audio_specific_config)?;
        if asc.sample_rate != a.config.sample_rate {
            return Err(MuxError::InvalidAudioConfig(format!(
                "AudioSpecificConfig says {} Hz but the track is {} Hz",
                asc.sample_rate, a.config.sample_rate
            )));
        }
        if a.config.sample_rate == 0 || a.config.channels == 0 {
            return Err(MuxError::InvalidAudioConfig(
                "zero sample rate/channels".into(),
            ));
        }
        let asize = |p: &EncodedPacket| Ok(p.data.len() as u64);
        let mut t = plan_track(a.packets, a.config.sample_rate, &asize)?;
        if t.samples.is_empty() {
            t.first_pts_us = t0_us;
            t.end_us = t0_us;
        }
        t.pre_roll = i64::from(audio_pre_roll_samples(a.config));
        tracks.push(t);
    }

    // Chunking: consecutive samples of one track, ~chunk_duration each, then interleave by
    // start time.
    let mut chunks = Vec::new();
    for (ti, (t, packets)) in tracks
        .iter()
        .zip(std::iter::once(video.packets).chain(audio.iter().map(|a| a.packets)))
        .enumerate()
    {
        let mut i = 0;
        while i < t.samples.len() {
            let start_us = packets[t.packet_index[i]].dts_us;
            let mut j = i;
            let mut bytes = 0u64;
            while j < t.samples.len()
                && (j == i || packets[t.packet_index[j]].dts_us - start_us < opts.chunk_duration_us)
            {
                bytes += u64::from(t.samples[j].size);
                j += 1;
            }
            chunks.push(ChunkPlan {
                track: ti,
                first_sample: i,
                count: j - i,
                start_us,
                bytes,
            });
            i = j;
        }
    }
    chunks.sort_by_key(|c| (c.start_us, c.track));
    let payload_bytes = chunks.iter().map(|c| c.bytes).sum();
    for c in &chunks {
        tracks[c.track].chunk_sizes.push(c.count as u32);
    }
    Ok(Plan {
        tracks,
        chunks,
        payload_bytes,
        t0_us,
        use_co64: opts.force_co64,
    })
}

// ---------------------------------------------------------------------------------------
// Box writing
// ---------------------------------------------------------------------------------------

struct BoxWriter {
    buf: Vec<u8>,
    stack: Vec<usize>,
}

impl BoxWriter {
    fn new() -> Self {
        Self {
            buf: Vec::with_capacity(64 * 1024),
            stack: Vec::new(),
        }
    }
    fn open(&mut self, fourcc: &[u8; 4]) {
        self.stack.push(self.buf.len());
        self.u32(0);
        self.bytes(fourcc);
    }
    fn open_full(&mut self, fourcc: &[u8; 4], version: u8, flags: u32) {
        self.open(fourcc);
        self.u32((u32::from(version) << 24) | (flags & 0x00ff_ffff));
    }
    fn close(&mut self) {
        // INVARIANT: every close() is paired with a preceding open() in this module.
        let start = self.stack.pop().expect("unbalanced box close");
        let size = (self.buf.len() - start) as u32;
        self.buf[start..start + 4].copy_from_slice(&size.to_be_bytes());
    }
    fn u8(&mut self, v: u8) {
        self.buf.push(v);
    }
    fn u16(&mut self, v: u16) {
        self.buf.extend_from_slice(&v.to_be_bytes());
    }
    fn u24(&mut self, v: u32) {
        self.buf.extend_from_slice(&v.to_be_bytes()[1..]);
    }
    fn u32(&mut self, v: u32) {
        self.buf.extend_from_slice(&v.to_be_bytes());
    }
    fn i32(&mut self, v: i32) {
        self.buf.extend_from_slice(&v.to_be_bytes());
    }
    fn u64(&mut self, v: u64) {
        self.buf.extend_from_slice(&v.to_be_bytes());
    }
    fn bytes(&mut self, b: &[u8]) {
        self.buf.extend_from_slice(b);
    }
    fn zeros(&mut self, n: usize) {
        self.buf.resize(self.buf.len() + n, 0);
    }
    fn matrix(&mut self) {
        for v in [0x0001_0000u32, 0, 0, 0, 0x0001_0000, 0, 0, 0, 0x4000_0000] {
            self.u32(v);
        }
    }
}

/// Sources carried by audio track `ti` (plan index, ≥ 1): its own role for a separate track,
/// for the Mix the union of the stamps of every AU written (pre-roll included).
fn track_sources(plan: &Plan, audio: &[MuxAudioTrack<'_>], ti: usize) -> SourceSet {
    let a = &audio[ti - 1];
    if a.config.role != AudioRole::Mix {
        return SourceSet::only(a.config.role);
    }
    plan.tracks[ti]
        .packet_index
        .iter()
        .fold(SourceSet::EMPTY, |s, &i| s.union(a.packets[i].sources))
}

fn write_ftyp(b: &mut BoxWriter, codec: VideoCodec) {
    b.open(b"ftyp");
    b.bytes(b"isom");
    b.u32(0x200);
    b.bytes(b"isom");
    b.bytes(b"iso2");
    b.bytes(if codec == VideoCodec::Hevc {
        b"hvc1"
    } else {
        b"avc1"
    });
    b.bytes(b"mp41");
    b.close();
}

/// Edit of one track in movie ticks: (empty_duration, media_time, media_duration).
fn track_edit(plan: &Plan, t: &TrackPlan) -> (u64, i64, u64) {
    let t0 = plan.t0_us;
    if t.samples.is_empty() {
        return (0, 0, 0);
    }
    // Media ticks from the track's first sample to the first video frame (negative when the
    // track starts after it).
    let to_t0 = us_to_ticks(t0 - t.first_pts_us, t.timescale);
    if to_t0 >= t.pre_roll {
        (0, t.media_start + to_t0, us_to_movie(t.end_us - t0))
    } else {
        // Starts presenting after the first video frame: an empty edit, then the media from
        // the end of its pre-roll.
        let start_us = t.first_pts_us
            + (t.pre_roll as i128 * 1_000_000 / i128::from(t.timescale.max(1))) as i64;
        let empty = us_to_movie(start_us - t0);
        (
            empty,
            t.media_start + t.pre_roll,
            us_to_movie(t.end_us - start_us),
        )
    }
}

fn write_moov(
    b: &mut BoxWriter,
    plan: &Plan,
    video: MuxVideoTrack<'_>,
    audio: &[MuxAudioTrack<'_>],
) -> Result<(), MuxError> {
    let edits: Vec<_> = plan.tracks.iter().map(|t| track_edit(plan, t)).collect();
    let movie_duration = edits.iter().map(|(e, _, d)| e + d).max().unwrap_or(0);
    let v1 = movie_duration > u64::from(u32::MAX);

    b.open(b"moov");
    // mvhd
    b.open_full(b"mvhd", u8::from(v1), 0);
    if v1 {
        b.u64(0);
        b.u64(0);
        b.u32(MOVIE_TIMESCALE);
        b.u64(movie_duration);
    } else {
        b.u32(0);
        b.u32(0);
        b.u32(MOVIE_TIMESCALE);
        b.u32(movie_duration as u32);
    }
    b.u32(0x0001_0000); // rate 1.0
    b.u16(0x0100); // volume 1.0
    b.zeros(10);
    b.matrix();
    b.zeros(24);
    b.u32(plan.tracks.len() as u32 + 1); // next_track_ID
    b.close();

    for (ti, t) in plan.tracks.iter().enumerate() {
        let track_id = ti as u32 + 1;
        let (empty, media_time, media_dur) = edits[ti];
        let tk_dur = empty + media_dur;
        let is_video = ti == 0;
        b.open(b"trak");
        // tkhd: flags enabled(1) | in_movie(2); only the first audio track is enabled.
        let enabled = is_video || ti == 1;
        let tv1 = tk_dur > u64::from(u32::MAX);
        b.open_full(b"tkhd", u8::from(tv1), if enabled { 3 } else { 2 });
        if tv1 {
            b.u64(0);
            b.u64(0);
            b.u32(track_id);
            b.u32(0);
            b.u64(tk_dur);
        } else {
            b.u32(0);
            b.u32(0);
            b.u32(track_id);
            b.u32(0);
            b.u32(tk_dur as u32);
        }
        b.zeros(8);
        b.u16(0); // layer
        b.u16(if is_video { 0 } else { 1 }); // alternate_group
        b.u16(if is_video { 0 } else { 0x0100 }); // volume
        b.u16(0);
        b.matrix();
        if is_video {
            b.u32(video.config.width << 16);
            b.u32(video.config.height << 16);
        } else {
            b.u32(0);
            b.u32(0);
        }
        b.close();

        // edts/elst
        if !t.samples.is_empty() {
            let ev1 = tk_dur > u64::from(u32::MAX) || media_time > i64::from(i32::MAX);
            b.open(b"edts");
            b.open_full(b"elst", u8::from(ev1), 0);
            let entries: Vec<(u64, i64)> = if empty > 0 {
                vec![(empty, -1), (media_dur, media_time)]
            } else {
                vec![(media_dur, media_time)]
            };
            b.u32(entries.len() as u32);
            for (dur, mt) in entries {
                if ev1 {
                    b.u64(dur);
                    b.u64(mt as u64);
                } else {
                    b.u32(dur as u32);
                    b.i32(mt as i32);
                }
                b.u16(1); // media_rate_integer
                b.u16(0);
            }
            b.close();
            b.close();
        }

        // mdia
        b.open(b"mdia");
        let media_duration: u64 = t.samples.iter().map(|s| u64::from(s.duration)).sum();
        let mv1 = media_duration > u64::from(u32::MAX);
        b.open_full(b"mdhd", u8::from(mv1), 0);
        if mv1 {
            b.u64(0);
            b.u64(0);
            b.u32(t.timescale);
            b.u64(media_duration);
        } else {
            b.u32(0);
            b.u32(0);
            b.u32(t.timescale);
            b.u32(media_duration as u32);
        }
        b.u16(0x55c4); // 'und'
        b.u16(0);
        b.close();

        b.open_full(b"hdlr", 0, 0);
        b.u32(0);
        b.bytes(if is_video { b"vide" } else { b"soun" });
        b.zeros(12);
        let name = if is_video {
            "Video".to_owned()
        } else {
            handler::audio_handler_name(audio[ti - 1].config.role, track_sources(plan, audio, ti))
        };
        b.bytes(name.as_bytes());
        b.u8(0);
        b.close();

        b.open(b"minf");
        if is_video {
            b.open_full(b"vmhd", 0, 1);
            b.zeros(8);
            b.close();
        } else {
            b.open_full(b"smhd", 0, 0);
            b.zeros(4);
            b.close();
        }
        b.open(b"dinf");
        b.open_full(b"dref", 0, 0);
        b.u32(1);
        b.open_full(b"url ", 0, 1);
        b.close();
        b.close();
        b.close();

        b.open(b"stbl");
        b.open_full(b"stsd", 0, 0);
        b.u32(1);
        if is_video {
            write_video_sample_entry(b, video.config)?;
        } else {
            let a = &audio[ti - 1];
            write_audio_sample_entry(b, a.config, t, track_id)?;
        }
        b.close();
        write_sample_tables(b, t, is_video, plan.use_co64);
        b.close(); // stbl
        b.close(); // minf
        b.close(); // mdia
        b.close(); // trak
    }
    b.close(); // moov
    Ok(())
}

fn write_video_sample_entry(b: &mut BoxWriter, cfg: &VideoCodecConfig) -> Result<(), MuxError> {
    let w = u16::try_from(cfg.width)
        .map_err(|_| MuxError::InvalidBitstream("width exceeds 65535".into()))?;
    let h = u16::try_from(cfg.height)
        .map_err(|_| MuxError::InvalidBitstream("height exceeds 65535".into()))?;
    b.open(if cfg.codec == VideoCodec::Hevc {
        b"hvc1"
    } else {
        b"avc1"
    });
    b.zeros(6);
    b.u16(1); // data_reference_index
    b.zeros(16); // pre_defined/reserved
    b.u16(w);
    b.u16(h);
    b.u32(0x0048_0000); // 72 dpi
    b.u32(0x0048_0000);
    b.u32(0);
    b.u16(1); // frame_count
    let mut compressor = [0u8; 32];
    let name = b"CSL Capture";
    compressor[0] = name.len() as u8;
    compressor[1..=name.len()].copy_from_slice(name);
    b.bytes(&compressor);
    b.u16(0x0018); // depth
    b.u16(0xffff); // pre_defined = -1
    match cfg.codec {
        VideoCodec::H264 => write_avcc(b, cfg)?,
        VideoCodec::Hevc => write_hvcc(b, cfg)?,
        VideoCodec::Av1 => return Err(MuxError::UnsupportedCodec(cfg.codec)),
    }
    b.open(b"pasp");
    b.u32(1);
    b.u32(1);
    b.close();
    b.close();
    Ok(())
}

fn write_avcc(b: &mut BoxWriter, cfg: &VideoCodecConfig) -> Result<(), MuxError> {
    let sps: Vec<&Vec<u8>> = cfg
        .parameter_sets
        .iter()
        .filter(|s| nal::h264_nal_type(s) == nal::H264_NAL_SPS)
        .collect();
    let pps: Vec<&Vec<u8>> = cfg
        .parameter_sets
        .iter()
        .filter(|s| nal::h264_nal_type(s) == nal::H264_NAL_PPS)
        .collect();
    let first = sps
        .first()
        .ok_or_else(|| MuxError::InvalidBitstream("no SPS".into()))?;
    if pps.is_empty() || sps.len() > 31 || pps.len() > 255 {
        return Err(MuxError::InvalidBitstream("bad parameter set count".into()));
    }
    let parsed = nal::parse_h264_sps(first)?;
    b.open(b"avcC");
    b.u8(1);
    b.u8(parsed.profile_idc);
    b.u8(parsed.constraint_flags);
    b.u8(parsed.level_idc);
    b.u8(0xff); // lengthSizeMinusOne = 3
    b.u8(0xe0 | sps.len() as u8);
    for s in &sps {
        b.u16(s.len() as u16);
        b.bytes(s);
    }
    b.u8(pps.len() as u8);
    for p in &pps {
        b.u16(p.len() as u16);
        b.bytes(p);
    }
    if matches!(parsed.profile_idc, 100 | 110 | 122 | 144) {
        b.u8(0xfc | (parsed.chroma_format_idc as u8 & 3));
        b.u8(0xf8 | (parsed.bit_depth_luma_minus8 as u8 & 7));
        b.u8(0xf8 | (parsed.bit_depth_chroma_minus8 as u8 & 7));
        b.u8(0); // numOfSequenceParameterSetExt
    }
    b.close();
    Ok(())
}

fn write_hvcc(b: &mut BoxWriter, cfg: &VideoCodecConfig) -> Result<(), MuxError> {
    let sps = cfg
        .parameter_sets
        .iter()
        .find(|s| nal::hevc_nal_type(s) == nal::HEVC_NAL_SPS)
        .ok_or_else(|| MuxError::InvalidBitstream("no HEVC SPS".into()))?;
    let p = nal::parse_hevc_sps(sps)?;
    b.open(b"hvcC");
    b.u8(1);
    b.u8((p.general_profile_space << 6)
        | (u8::from(p.general_tier_flag) << 5)
        | p.general_profile_idc);
    b.u32(p.general_profile_compatibility_flags);
    b.bytes(&p.general_constraint_indicator_flags.to_be_bytes()[2..]);
    b.u8(p.general_level_idc);
    b.u16(0xf000); // min_spatial_segmentation_idc = 0
    b.u8(0xfc); // parallelismType = 0 (unknown)
    b.u8(0xfc | (p.chroma_format_idc as u8 & 3));
    b.u8(0xf8 | (p.bit_depth_luma_minus8 as u8 & 7));
    b.u8(0xf8 | (p.bit_depth_chroma_minus8 as u8 & 7));
    b.u16(0); // avgFrameRate
    b.u8((p.max_sub_layers << 3) | (u8::from(p.temporal_id_nesting) << 2) | 3);
    let types = [nal::HEVC_NAL_VPS, nal::HEVC_NAL_SPS, nal::HEVC_NAL_PPS];
    b.u8(types.len() as u8);
    for ty in types {
        let sets: Vec<&Vec<u8>> = cfg
            .parameter_sets
            .iter()
            .filter(|s| nal::hevc_nal_type(s) == ty)
            .collect();
        b.u8(0x80 | ty); // array_completeness = 1
        b.u16(sets.len() as u16);
        for s in sets {
            b.u16(s.len() as u16);
            b.bytes(s);
        }
    }
    b.close();
    Ok(())
}

fn write_descriptor_len(b: &mut BoxWriter, len: usize) {
    // Always the 4-byte form; simple and universally accepted.
    b.u8(0x80 | ((len >> 21) & 0x7f) as u8);
    b.u8(0x80 | ((len >> 14) & 0x7f) as u8);
    b.u8(0x80 | ((len >> 7) & 0x7f) as u8);
    b.u8((len & 0x7f) as u8);
}

fn write_audio_sample_entry(
    b: &mut BoxWriter,
    cfg: &AudioTrackConfig,
    t: &TrackPlan,
    track_id: u32,
) -> Result<(), MuxError> {
    let asc = &cfg.audio_specific_config;
    b.open(b"mp4a");
    b.zeros(6);
    b.u16(1);
    b.zeros(8);
    b.u16(cfg.channels);
    b.u16(16);
    b.u16(0);
    b.u16(0);
    b.u32(if cfg.sample_rate <= 0xffff {
        cfg.sample_rate << 16
    } else {
        0
    });

    let total: u64 = t.samples.iter().map(|s| u64::from(s.size)).sum();
    let media_ticks: u64 = t.samples.iter().map(|s| u64::from(s.duration)).sum();
    let avg_bitrate = if media_ticks > 0 {
        (total as u128 * 8 * u128::from(t.timescale) / u128::from(media_ticks)) as u32
    } else {
        cfg.bitrate_kbps.saturating_mul(1000)
    };
    let max_size = t.samples.iter().map(|s| s.size).max().unwrap_or(0);

    b.open_full(b"esds", 0, 0);
    let dsi_len = asc.len();
    let dcd_len = 13 + 5 + dsi_len;
    let es_len = 3 + 5 + dcd_len + 5 + 1;
    b.u8(0x03);
    write_descriptor_len(b, es_len);
    b.u16(track_id as u16);
    b.u8(0);
    b.u8(0x04);
    write_descriptor_len(b, dcd_len);
    b.u8(0x40); // Audio ISO/IEC 14496-3
    b.u8(0x15); // streamType audio (5) << 2 | upStream 0 | reserved 1
    b.u24(max_size);
    b.u32(avg_bitrate);
    b.u32(avg_bitrate);
    b.u8(0x05);
    write_descriptor_len(b, dsi_len);
    b.bytes(asc);
    b.u8(0x06);
    write_descriptor_len(b, 1);
    b.u8(0x02);
    b.close();
    b.close();
    Ok(())
}

fn write_sample_tables(b: &mut BoxWriter, t: &TrackPlan, is_video: bool, co64: bool) {
    // stts
    let mut runs: Vec<(u32, u32)> = Vec::new();
    for s in &t.samples {
        match runs.last_mut() {
            Some((n, d)) if *d == s.duration => *n += 1,
            _ => runs.push((1, s.duration)),
        }
    }
    b.open_full(b"stts", 0, 0);
    b.u32(runs.len() as u32);
    for (n, d) in runs {
        b.u32(n);
        b.u32(d);
    }
    b.close();

    // ctts
    if t.samples.iter().any(|s| s.cts != 0) {
        let negative = t.samples.iter().any(|s| s.cts < 0);
        let mut runs: Vec<(u32, i64)> = Vec::new();
        for s in &t.samples {
            match runs.last_mut() {
                Some((n, o)) if *o == s.cts => *n += 1,
                _ => runs.push((1, s.cts)),
            }
        }
        b.open_full(b"ctts", u8::from(negative), 0);
        b.u32(runs.len() as u32);
        for (n, o) in runs {
            b.u32(n);
            b.i32(o as i32);
        }
        b.close();
    }

    // stss
    if is_video && !t.samples.iter().all(|s| s.keyframe) {
        let keys: Vec<u32> = t
            .samples
            .iter()
            .enumerate()
            .filter(|(_, s)| s.keyframe)
            .map(|(i, _)| i as u32 + 1)
            .collect();
        b.open_full(b"stss", 0, 0);
        b.u32(keys.len() as u32);
        for k in keys {
            b.u32(k);
        }
        b.close();
    }

    // stsc
    let mut stsc: Vec<(u32, u32)> = Vec::new();
    for (ci, &n) in t.chunk_sizes.iter().enumerate() {
        if stsc.last().is_none_or(|&(_, prev)| prev != n) {
            stsc.push((ci as u32 + 1, n));
        }
    }
    b.open_full(b"stsc", 0, 0);
    b.u32(stsc.len() as u32);
    for (first, n) in stsc {
        b.u32(first);
        b.u32(n);
        b.u32(1);
    }
    b.close();

    // stsz
    b.open_full(b"stsz", 0, 0);
    let first = t.samples.first().map(|s| s.size);
    if let Some(sz) = first.filter(|&sz| t.samples.iter().all(|s| s.size == sz)) {
        b.u32(sz);
        b.u32(t.samples.len() as u32);
    } else {
        b.u32(0);
        b.u32(t.samples.len() as u32);
        for s in &t.samples {
            b.u32(s.size);
        }
    }
    b.close();

    // stco / co64
    if co64 {
        b.open_full(b"co64", 0, 0);
        b.u32(t.chunk_offsets.len() as u32);
        for &o in &t.chunk_offsets {
            b.u64(o);
        }
    } else {
        b.open_full(b"stco", 0, 0);
        b.u32(t.chunk_offsets.len() as u32);
        for &o in &t.chunk_offsets {
            b.u32(o as u32);
        }
    }
    b.close();
}

fn assign_offsets(plan: &mut Plan, data_start: u64) {
    for t in &mut plan.tracks {
        t.chunk_offsets.clear();
    }
    let mut off = data_start;
    for c in &plan.chunks {
        plan.tracks[c.track].chunk_offsets.push(off);
        off += c.bytes;
    }
}

fn header_bytes(
    plan: &mut Plan,
    video: MuxVideoTrack<'_>,
    audio: &[MuxAudioTrack<'_>],
) -> Result<(Vec<u8>, u64), MuxError> {
    let mut ftyp = BoxWriter::new();
    write_ftyp(&mut ftyp, video.config.codec);
    let large_mdat = plan.payload_bytes + 8 > u64::from(u32::MAX);
    let mdat_header = if large_mdat { 16 } else { 8 };
    loop {
        // Pass 1 with placeholder offsets to learn the moov size (it does not depend on the
        // offset values, only on stco vs co64).
        assign_offsets(plan, 0);
        let mut moov = BoxWriter::new();
        write_moov(&mut moov, plan, video, audio)?;
        let data_start = (ftyp.buf.len() + moov.buf.len()) as u64 + mdat_header;
        if !plan.use_co64 && data_start + plan.payload_bytes > u64::from(u32::MAX) {
            plan.use_co64 = true;
            continue;
        }
        assign_offsets(plan, data_start);
        let mut moov2 = BoxWriter::new();
        write_moov(&mut moov2, plan, video, audio)?;
        if moov2.buf.len() != moov.buf.len() {
            return Err(MuxError::Internal(
                "moov size changed between passes".into(),
            ));
        }
        let mut out = ftyp.buf;
        out.extend_from_slice(&moov2.buf);
        if large_mdat {
            out.extend_from_slice(&1u32.to_be_bytes());
            out.extend_from_slice(b"mdat");
            out.extend_from_slice(&(plan.payload_bytes + 16).to_be_bytes());
        } else {
            out.extend_from_slice(&((plan.payload_bytes + 8) as u32).to_be_bytes());
            out.extend_from_slice(b"mdat");
        }
        return Ok((out, data_start));
    }
}

fn write_plan<W: Write>(
    w: &mut W,
    plan: &mut Plan,
    video: MuxVideoTrack<'_>,
    audio: &[MuxAudioTrack<'_>],
) -> Result<MuxSummary, MuxError> {
    let (header, data_start) = header_bytes(plan, video, audio)?;
    w.write_all(&header)?;
    let codec = video.config.codec;
    let mut written = 0u64;
    let mut len_buf = [0u8; 4];
    for c in &plan.chunks {
        let t = &plan.tracks[c.track];
        let packets = if c.track == 0 {
            video.packets
        } else {
            audio[c.track - 1].packets
        };
        for s in c.first_sample..c.first_sample + c.count {
            let p = &packets[t.packet_index[s]];
            if c.track == 0 {
                for n in nal::annex_b_nals(&p.data) {
                    if nal::is_stripped_nal(codec, n) {
                        continue;
                    }
                    len_buf.copy_from_slice(&(n.len() as u32).to_be_bytes());
                    w.write_all(&len_buf)?;
                    w.write_all(n)?;
                    written += 4 + n.len() as u64;
                }
            } else {
                w.write_all(&p.data)?;
                written += p.data.len() as u64;
            }
        }
    }
    if written != plan.payload_bytes {
        return Err(MuxError::Internal(format!(
            "wrote {written} payload bytes, planned {}",
            plan.payload_bytes
        )));
    }
    w.flush()?;
    let duration_us = plan
        .tracks
        .iter()
        .filter(|t| !t.samples.is_empty())
        .map(|t| t.end_us - plan.t0_us)
        .max()
        .unwrap_or(0);
    Ok(MuxSummary {
        size_bytes: data_start + plan.payload_bytes,
        duration_us,
        video_frames: plan.tracks[0].samples.len() as u64,
        video_bytes: plan.tracks[0]
            .samples
            .iter()
            .map(|s| u64::from(s.size))
            .sum(),
        audio_frames: plan.tracks[1..]
            .iter()
            .map(|t| t.samples.len() as u64)
            .collect(),
        audio_sources: (1..plan.tracks.len())
            .map(|ti| track_sources(plan, audio, ti))
            .collect(),
        used_co64: plan.use_co64,
    })
}

#[cfg(test)]
mod tests;
