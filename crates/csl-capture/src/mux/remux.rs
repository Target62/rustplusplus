//! Track removal for files written by this muxer (ADR-0013): the desktop strips private audio
//! before uploading unless the user opted in (`upload_voice_tracks`).
//!
//! [`remux_audio`] parses the source's `moov`, decides per audio `trak` from its handler name
//! (see `super::handler`: role and, for the Mix, the sources mixed into it) whether it may
//! carry a dropped source, copies the remaining chunks (in their original interleaved
//! order) into a new `mdat`, rewrites the chunk offsets and writes `ftyp`, `moov`, `mdat`
//! (faststart) to `<dst>.part`, fsyncs it and renames it to `dst`. Sample data is copied
//! byte for byte; nothing is re-encoded. Every other box is kept verbatim except: `tkhd`
//! flags (the first remaining audio track becomes the enabled/default one), `mvhd` duration,
//! and `stco`/`co64` (switched to `co64` when the new file needs 64-bit offsets). Track ids
//! are kept (gaps are legal), so `esds` ES ids stay consistent. Top-level boxes other than
//! `ftyp`/`moov`/`mdat` (e.g. `free`) are not copied.
//!
//! **Fail closed (SEC-201, SEC-212).** An audio track is dropped when it *may* carry a dropped
//! role: a Mix whose name lists Voice is dropped with `drop = [Voice]`; a legacy bare `Mix`
//! (content unknown) is dropped whenever a source is dropped; an audio track whose handler
//! name this muxer never writes (unidentified) is dropped unless
//! [`RemuxOptions::keep_unidentified_audio`] is set. [`probe_audio_tracks`] reports the same
//! classification without writing anything, so an upload gate can decide from the file
//! rather than from library metadata.

use super::handler::parse_audio_handler_name;
use super::{MuxError, open_for_write, part_path, sync_parent_dir};
use csl_audio::SourceSet;
use csl_contracts::clip::AudioRole;
use std::fs::{self, File};
use std::io::{self, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::Path;

/// Largest `moov` we accept (ours are a few MiB even for 10-minute clips at 240 fps).
const MAX_MOOV_BYTES: u64 = 256 * 1024 * 1024;

/// One audio track of a clip file, as classified from its handler name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioTrackLayout {
    /// MP4 track id (`tkhd`).
    pub track_id: u32,
    /// `None`: the handler name is not one this muxer writes (unidentified).
    pub role: Option<AudioRole>,
    /// Capture sources the track carries, canonical order; `None` = unknown (legacy `Mix`, or
    /// unidentified). Same meaning as `AudioTrackInfo.sources`.
    pub sources: Option<Vec<AudioRole>>,
    /// The raw handler name (lossy UTF-8), for logs.
    pub handler_name: String,
}

impl AudioTrackLayout {
    /// Whether the track may carry audio of `source`. Fail closed: unknown content (legacy Mix,
    /// unidentified track) may carry anything, and a track always may carry its own role
    /// (SEC-313, as `AudioTrackInfo::may_contain`).
    pub fn may_contain(&self, source: AudioRole) -> bool {
        if self.role == Some(source) {
            return true;
        }
        match &self.sources {
            Some(list) => list.contains(&source),
            None => true,
        }
    }

    /// Whether the track may carry Voice or Microphone audio (ADR-0013).
    pub fn may_contain_private_audio(&self) -> bool {
        self.may_contain(AudioRole::Voice) || self.may_contain(AudioRole::Microphone)
    }
}

/// What to remove in [`remux_audio`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RemuxOptions<'a> {
    /// Remove every audio track whose role is listed **or that may carry** a listed source
    /// (e.g. `[Voice, Microphone]` also removes a Mix with voice mixed in, and a legacy `Mix`).
    pub drop: &'a [AudioRole],
    /// Keep audio tracks with a handler name this muxer never writes. Default `false`: they
    /// are removed (fail closed, SEC-212). Only for callers that keep every audio source anyway.
    pub keep_unidentified_audio: bool,
}

/// Result of [`remux_audio`] / [`remux_without_roles`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemuxInfo {
    /// Size of the written file.
    pub size_bytes: u64,
    /// Roles of the identified audio tracks in the output, in track order.
    pub audio_roles: Vec<AudioRole>,
    /// Roles that were present in the source and removed (in source track order).
    pub dropped: Vec<AudioRole>,
    /// Every audio track in the output, in track order (identified or not).
    pub audio_tracks: Vec<AudioTrackLayout>,
    /// Unidentified audio tracks that were removed.
    pub dropped_unidentified: usize,
}

/// Classify the audio tracks of the MP4 at `path` (written by [`super::write_mp4`]) without
/// writing anything. Reads only the box headers, `ftyp` and `moov` (bounded, normally a few
/// MiB); never the media data. Use it to decide from the file itself whether it may carry
/// private audio (SEC-212).
pub fn probe_audio_tracks(path: &Path) -> Result<Vec<AudioTrackLayout>, MuxError> {
    let mut f = File::open(path)?;
    let layout = read_layout(&mut f)?;
    Ok(layout
        .tracks
        .iter()
        .filter(|t| &t.handler == b"soun")
        .map(TrackLayout::audio_layout)
        .collect())
}

/// Rewrite the MP4 at `src` without the audio tracks whose role is in `drop` or that may
/// carry a role in `drop`, and without unidentified audio tracks: [`remux_audio`] with
/// `keep_unidentified_audio = false` (fail closed).
pub fn remux_without_roles(
    src: &Path,
    dst: &Path,
    drop: &[AudioRole],
) -> Result<RemuxInfo, MuxError> {
    remux_audio(
        src,
        dst,
        &RemuxOptions {
            drop,
            keep_unidentified_audio: false,
        },
    )
}

fn invalid(m: impl Into<String>) -> MuxError {
    MuxError::InvalidMp4(m.into())
}

/// Rewrite the MP4 at `src` (written by [`super::write_mp4`]) to `dst` without the audio
/// tracks selected by `opts` (see the module docs). `dst` may equal `src` (the source is
/// fully read before the rename). Writes `<dst>.part` and renames it atomically; on error
/// nothing is left behind and `dst` is untouched.
pub fn remux_audio(src: &Path, dst: &Path, opts: &RemuxOptions<'_>) -> Result<RemuxInfo, MuxError> {
    let part = part_path(dst);
    if let Some(dir) = dst.parent().filter(|d| !d.as_os_str().is_empty()) {
        fs::create_dir_all(dir)?;
    }
    let result = (|| -> Result<RemuxInfo, MuxError> {
        let mut input = File::open(src)?;
        let layout = read_layout(&mut input)?;
        let plan = plan_remux(&layout, opts)?;
        let file = open_for_write(&part)?;
        let mut w = BufWriter::with_capacity(1 << 20, file);
        let size = write_remux(&mut w, &mut input, &layout, &plan)?;
        let file = w.into_inner().map_err(|e| e.into_error())?;
        file.sync_all()?;
        drop_file(file);
        drop_file(input);
        fs::rename(&part, dst)?;
        sync_parent_dir(dst);
        Ok(RemuxInfo {
            size_bytes: size,
            audio_roles: plan.kept_audio_roles(&layout),
            dropped: plan.dropped.clone(),
            audio_tracks: plan
                .kept
                .iter()
                .map(|&i| &layout.tracks[i])
                .filter(|t| &t.handler == b"soun")
                .map(TrackLayout::audio_layout)
                .collect(),
            dropped_unidentified: plan.dropped_unidentified,
        })
    })();
    if result.is_err() {
        let _ = fs::remove_file(&part);
    }
    result
}

/// Close a file explicitly (Windows refuses to rename over an open source).
fn drop_file(f: File) {
    std::mem::drop(f);
}

// ---------------------------------------------------------------------------------------
// Parsing
// ---------------------------------------------------------------------------------------

/// A box inside an in-memory buffer: `[start, end)` covers header and payload.
#[derive(Debug, Clone, Copy)]
struct BoxRef {
    kind: [u8; 4],
    start: usize,
    payload: usize,
    end: usize,
}

/// Iterate the boxes in `buf[range]`.
fn children(buf: &[u8], from: usize, to: usize) -> Result<Vec<BoxRef>, MuxError> {
    let mut out = Vec::new();
    let mut pos = from;
    while pos < to {
        if to - pos < 8 {
            return Err(invalid("truncated box header"));
        }
        let size32 = u32::from_be_bytes(buf[pos..pos + 4].try_into().unwrap_or([0; 4]));
        let kind: [u8; 4] = buf[pos + 4..pos + 8].try_into().unwrap_or([0; 4]);
        let (size, header) = match size32 {
            0 => ((to - pos) as u64, 8),
            1 => {
                if to - pos < 16 {
                    return Err(invalid("truncated largesize box"));
                }
                (
                    u64::from_be_bytes(buf[pos + 8..pos + 16].try_into().unwrap_or([0; 8])),
                    16,
                )
            }
            n => (u64::from(n), 8),
        };
        if size < header as u64 || size > (to - pos) as u64 {
            return Err(invalid(format!(
                "box {} has invalid size {size}",
                String::from_utf8_lossy(&kind)
            )));
        }
        out.push(BoxRef {
            kind,
            start: pos,
            payload: pos + header,
            end: pos + size as usize,
        });
        pos += size as usize;
    }
    Ok(out)
}

fn find(boxes: &[BoxRef], kind: &[u8; 4]) -> Option<BoxRef> {
    boxes.iter().copied().find(|b| &b.kind == kind)
}

fn need(boxes: &[BoxRef], kind: &[u8; 4], ctx: &str) -> Result<BoxRef, MuxError> {
    find(boxes, kind).ok_or_else(|| {
        invalid(format!(
            "{ctx}: missing '{}' box",
            String::from_utf8_lossy(kind)
        ))
    })
}

struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
    end: usize,
}

impl<'a> Reader<'a> {
    fn new(buf: &'a [u8], b: BoxRef) -> Self {
        Self {
            buf,
            pos: b.payload,
            end: b.end,
        }
    }
    fn take(&mut self, n: usize) -> Result<&'a [u8], MuxError> {
        if self.end - self.pos < n {
            return Err(invalid("truncated box payload"));
        }
        let s = &self.buf[self.pos..self.pos + n];
        self.pos += n;
        Ok(s)
    }
    fn u8(&mut self) -> Result<u8, MuxError> {
        Ok(self.take(1)?[0])
    }
    fn u32(&mut self) -> Result<u32, MuxError> {
        Ok(u32::from_be_bytes(
            self.take(4)?.try_into().unwrap_or([0; 4]),
        ))
    }
    fn u64(&mut self) -> Result<u64, MuxError> {
        Ok(u64::from_be_bytes(
            self.take(8)?.try_into().unwrap_or([0; 8]),
        ))
    }
}

/// What we need to know about one `trak`.
#[derive(Debug)]
struct TrackLayout {
    /// Position of the `trak` box in `moov`.
    trak: BoxRef,
    track_id: u32,
    handler: [u8; 4],
    /// Raw `hdlr` name up to the first NUL (lossy UTF-8).
    handler_name: String,
    /// Audio tracks: role from the handler name (`None`: unidentified).
    role: Option<AudioRole>,
    /// `None` = unknown content (legacy `Mix`, unidentified).
    sources: Option<SourceSet>,
    /// Movie-timescale duration from `tkhd`.
    duration: u64,
    /// `(source offset, size)` of every chunk, in chunk order.
    chunks: Vec<(u64, u64)>,
    /// The source used 64-bit chunk offsets.
    co64: bool,
}

impl TrackLayout {
    fn audio_layout(&self) -> AudioTrackLayout {
        AudioTrackLayout {
            track_id: self.track_id,
            role: self.role,
            sources: self.sources.map(SourceSet::to_vec),
            handler_name: self.handler_name.clone(),
        }
    }

    /// May this (audio) track carry `role`'s audio? Unknown content may carry anything.
    fn may_carry(&self, role: AudioRole) -> bool {
        self.role == Some(role) || self.sources.is_none_or(|s| s.contains(role))
    }
}

#[derive(Debug)]
struct Layout {
    ftyp: Vec<u8>,
    moov: Vec<u8>,
    tracks: Vec<TrackLayout>,
}

fn read_layout(f: &mut File) -> Result<Layout, MuxError> {
    let file_len = f.metadata()?.len();
    let (mut ftyp, mut moov, mut mdat) = (None, None, None);
    let mut pos = 0u64;
    while pos < file_len {
        f.seek(SeekFrom::Start(pos))?;
        let mut h = [0u8; 16];
        let n = read_up_to(f, &mut h)?;
        if n < 8 {
            return Err(invalid("truncated top-level box"));
        }
        let size32 = u32::from_be_bytes([h[0], h[1], h[2], h[3]]);
        let kind = [h[4], h[5], h[6], h[7]];
        let (size, header) = match size32 {
            0 => (file_len - pos, 8u64),
            1 if n >= 16 => (
                u64::from_be_bytes(h[8..16].try_into().unwrap_or([0; 8])),
                16,
            ),
            1 => return Err(invalid("truncated largesize box")),
            n => (u64::from(n), 8),
        };
        if size < header || pos + size > file_len {
            return Err(invalid(format!(
                "top-level box '{}' has invalid size {size}",
                String::from_utf8_lossy(&kind)
            )));
        }
        match &kind {
            b"ftyp" | b"moov" => {
                if size > MAX_MOOV_BYTES {
                    return Err(invalid("moov too large"));
                }
                let mut buf = vec![0u8; size as usize];
                f.seek(SeekFrom::Start(pos))?;
                f.read_exact(&mut buf)?;
                if &kind == b"ftyp" {
                    ftyp = Some(buf);
                } else {
                    moov = Some(buf);
                }
            }
            b"mdat" => mdat = Some((pos + header, pos + size)),
            _ => {}
        }
        pos += size;
    }
    let ftyp = ftyp.ok_or_else(|| invalid("no ftyp box (not an MP4 file)"))?;
    let moov = moov.ok_or_else(|| invalid("no moov box"))?;
    let mdat = mdat.ok_or_else(|| invalid("no mdat box"))?;
    let top = children(&moov, 0, moov.len())?;
    let root = top.first().copied().ok_or_else(|| invalid("empty moov"))?;
    let mut tracks = Vec::new();
    for trak in children(&moov, root.payload, root.end)?
        .into_iter()
        .filter(|b| &b.kind == b"trak")
    {
        tracks.push(parse_trak(&moov, trak, mdat)?);
    }
    if tracks.is_empty() {
        return Err(invalid("no tracks"));
    }
    Ok(Layout { ftyp, moov, tracks })
}

fn read_up_to(f: &mut File, buf: &mut [u8]) -> io::Result<usize> {
    let mut n = 0;
    while n < buf.len() {
        match f.read(&mut buf[n..])? {
            0 => break,
            k => n += k,
        }
    }
    Ok(n)
}

fn parse_trak(moov: &[u8], trak: BoxRef, mdat: (u64, u64)) -> Result<TrackLayout, MuxError> {
    let kids = children(moov, trak.payload, trak.end)?;
    let tkhd = need(&kids, b"tkhd", "trak")?;
    let mut r = Reader::new(moov, tkhd);
    let version = r.u8()?;
    r.take(3)?;
    let (track_id, duration) = if version == 1 {
        r.take(16)?;
        let id = r.u32()?;
        r.take(4)?;
        (id, r.u64()?)
    } else {
        r.take(8)?;
        let id = r.u32()?;
        r.take(4)?;
        (id, u64::from(r.u32()?))
    };
    let mdia = need(&kids, b"mdia", "trak")?;
    let mdia_kids = children(moov, mdia.payload, mdia.end)?;
    let hdlr = need(&mdia_kids, b"hdlr", "mdia")?;
    let mut r = Reader::new(moov, hdlr);
    r.take(4 + 4)?; // version/flags, pre_defined
    let handler: [u8; 4] = r.take(4)?.try_into().unwrap_or([0; 4]);
    r.take(12)?;
    let name = &moov[r.pos..hdlr.end];
    let name = &name[..name.iter().position(|&c| c == 0).unwrap_or(name.len())];
    let handler_name = String::from_utf8_lossy(name).into_owned();
    let (role, sources) = match (&handler == b"soun")
        .then(|| parse_audio_handler_name(&handler_name))
        .flatten()
    {
        Some((role, sources)) => (Some(role), sources),
        None => (None, None),
    };
    let minf = need(&mdia_kids, b"minf", "mdia")?;
    let minf_kids = children(moov, minf.payload, minf.end)?;
    let stbl = need(&minf_kids, b"stbl", "minf")?;
    let stbl_kids = children(moov, stbl.payload, stbl.end)?;

    // Chunk offsets.
    let offsets: Vec<u64> = if let Some(b) = find(&stbl_kids, b"stco") {
        let mut r = Reader::new(moov, b);
        r.take(4)?;
        let n = r.u32()? as usize;
        (0..n)
            .map(|_| r.u32().map(u64::from))
            .collect::<Result<_, _>>()?
    } else if let Some(b) = find(&stbl_kids, b"co64") {
        let mut r = Reader::new(moov, b);
        r.take(4)?;
        let n = r.u32()? as usize;
        (0..n).map(|_| r.u64()).collect::<Result<_, _>>()?
    } else {
        return Err(invalid("stbl: no stco/co64"));
    };
    // Sample sizes.
    let stsz = need(&stbl_kids, b"stsz", "stbl")?;
    let mut r = Reader::new(moov, stsz);
    r.take(4)?;
    let constant = r.u32()?;
    let count = r.u32()? as usize;
    let sizes: Vec<u64> = if constant != 0 {
        vec![u64::from(constant); count]
    } else {
        (0..count)
            .map(|_| r.u32().map(u64::from))
            .collect::<Result<_, _>>()?
    };
    // Samples per chunk (stsc runs).
    let stsc = need(&stbl_kids, b"stsc", "stbl")?;
    let mut r = Reader::new(moov, stsc);
    r.take(4)?;
    let runs = r.u32()? as usize;
    let mut stsc_entries = Vec::with_capacity(runs);
    for _ in 0..runs {
        let first_chunk = r.u32()?;
        let per_chunk = r.u32()?;
        r.u32()?; // sample description index
        stsc_entries.push((first_chunk, per_chunk));
    }
    let mut chunks = Vec::with_capacity(offsets.len());
    let mut sample = 0usize;
    for (ci, &offset) in offsets.iter().enumerate() {
        let chunk_no = ci as u32 + 1;
        let per_chunk = stsc_entries
            .iter()
            .rev()
            .find(|(first, _)| *first <= chunk_no)
            .map(|(_, n)| *n as usize)
            .ok_or_else(|| invalid("stsc does not cover chunk 1"))?;
        let end = sample + per_chunk;
        if end > sizes.len() {
            return Err(invalid("stsc/stsz sample count mismatch"));
        }
        let size: u64 = sizes[sample..end].iter().sum();
        sample = end;
        if offset < mdat.0 || offset + size > mdat.1 {
            return Err(invalid("chunk outside mdat"));
        }
        chunks.push((offset, size));
    }
    if sample != sizes.len() {
        return Err(invalid("stsc/stsz sample count mismatch"));
    }
    Ok(TrackLayout {
        trak,
        track_id,
        handler,
        handler_name,
        role,
        sources,
        duration,
        chunks,
        co64: find(&stbl_kids, b"stco").is_none(),
    })
}

// ---------------------------------------------------------------------------------------
// Planning and writing
// ---------------------------------------------------------------------------------------

#[derive(Debug)]
struct RemuxPlan {
    /// Indices into `Layout::tracks` that are kept.
    kept: Vec<usize>,
    dropped: Vec<AudioRole>,
    dropped_unidentified: usize,
    /// Kept chunks in source file order: (kept-track position, chunk index, offset, size).
    chunks: Vec<(usize, usize, u64, u64)>,
}

impl RemuxPlan {
    fn kept_audio_roles(&self, layout: &Layout) -> Vec<AudioRole> {
        self.kept
            .iter()
            .filter_map(|&i| layout.tracks[i].role)
            .collect()
    }
}

fn plan_remux(layout: &Layout, opts: &RemuxOptions<'_>) -> Result<RemuxPlan, MuxError> {
    let mut kept = Vec::new();
    let mut dropped = Vec::new();
    let mut dropped_unidentified = 0;
    for (i, t) in layout.tracks.iter().enumerate() {
        if &t.handler != b"soun" {
            kept.push(i);
            continue;
        }
        match t.role {
            None if opts.keep_unidentified_audio => kept.push(i),
            None => {
                tracing::warn!(
                    handler = %t.handler_name,
                    track = t.track_id,
                    "unidentified audio track removed"
                );
                dropped_unidentified += 1;
            }
            Some(role) if opts.drop.iter().any(|d| t.may_carry(*d)) => dropped.push(role),
            Some(_) => kept.push(i),
        }
    }
    if !kept.iter().any(|&i| &layout.tracks[i].handler == b"vide") {
        return Err(invalid("no video track"));
    }
    let mut chunks = Vec::new();
    for (k, &ti) in kept.iter().enumerate() {
        for (ci, &(off, size)) in layout.tracks[ti].chunks.iter().enumerate() {
            chunks.push((k, ci, off, size));
        }
    }
    chunks.sort_by_key(|c| c.2);
    Ok(RemuxPlan {
        kept,
        dropped,
        dropped_unidentified,
        chunks,
    })
}

fn put_box(out: &mut Vec<u8>, kind: &[u8; 4], payload: &[u8]) {
    out.extend_from_slice(&((8 + payload.len()) as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(payload);
}

/// Rewrite a container box: `patch` returns `Some(new box bytes)` for boxes it replaces.
fn rewrite_container(
    buf: &[u8],
    b: BoxRef,
    patch: &mut dyn FnMut(BoxRef) -> Result<Option<Vec<u8>>, MuxError>,
) -> Result<Vec<u8>, MuxError> {
    let mut payload = Vec::with_capacity(b.end - b.payload);
    for c in children(buf, b.payload, b.end)? {
        if let Some(bytes) = patch(c)? {
            payload.extend_from_slice(&bytes);
        } else if matches!(&c.kind, b"mdia" | b"minf" | b"stbl") {
            payload.extend_from_slice(&rewrite_container(buf, c, patch)?);
        } else {
            payload.extend_from_slice(&buf[c.start..c.end]);
        }
    }
    let mut out = Vec::with_capacity(payload.len() + 8);
    put_box(&mut out, &b.kind, &payload);
    Ok(out)
}

/// Build the new `moov` for chunk `offsets[kept position][chunk]`.
fn build_moov(
    layout: &Layout,
    plan: &RemuxPlan,
    offsets: &[Vec<u64>],
    co64: bool,
) -> Result<Vec<u8>, MuxError> {
    let moov = &layout.moov;
    let root = children(moov, 0, moov.len())?[0];
    let kept_duration = plan
        .kept
        .iter()
        .map(|&i| layout.tracks[i].duration)
        .max()
        .unwrap_or(0);
    let first_audio = plan
        .kept
        .iter()
        .position(|&i| &layout.tracks[i].handler == b"soun");
    let mut payload = Vec::with_capacity(moov.len());
    let mut kept_iter = 0usize;
    for c in children(moov, root.payload, root.end)? {
        match &c.kind {
            b"mvhd" => {
                let mut bytes = moov[c.start..c.end].to_vec();
                let p = c.payload - c.start;
                if bytes[p] == 1 {
                    let at = p + 4 + 8 + 8 + 4;
                    bytes[at..at + 8].copy_from_slice(&kept_duration.to_be_bytes());
                } else {
                    let at = p + 4 + 4 + 4 + 4;
                    let d = u32::try_from(kept_duration).unwrap_or(u32::MAX);
                    bytes[at..at + 4].copy_from_slice(&d.to_be_bytes());
                }
                payload.extend_from_slice(&bytes);
            }
            b"trak" => {
                let Some(ti) = layout.tracks.iter().position(|t| t.trak.start == c.start) else {
                    continue;
                };
                let Some(k) = plan.kept.iter().position(|&i| i == ti) else {
                    continue; // dropped
                };
                kept_iter += 1;
                let is_audio = &layout.tracks[ti].handler == b"soun";
                let enabled = !is_audio || Some(k) == first_audio;
                let offs = &offsets[k];
                let bytes = rewrite_container(moov, c, &mut |b: BoxRef| {
                    Ok(match &b.kind {
                        b"tkhd" => {
                            let mut v = moov[b.start..b.end].to_vec();
                            let p = b.payload - b.start;
                            // flags: enabled(1) | in_movie(2)
                            v[p + 3] = if enabled { 3 } else { 2 };
                            Some(v)
                        }
                        b"stco" | b"co64" => {
                            let mut p = Vec::with_capacity(8 + offs.len() * 8);
                            p.extend_from_slice(&[0, 0, 0, 0]);
                            p.extend_from_slice(&(offs.len() as u32).to_be_bytes());
                            for &o in offs {
                                if co64 {
                                    p.extend_from_slice(&o.to_be_bytes());
                                } else {
                                    p.extend_from_slice(&(o as u32).to_be_bytes());
                                }
                            }
                            let mut v = Vec::new();
                            put_box(&mut v, if co64 { b"co64" } else { b"stco" }, &p);
                            Some(v)
                        }
                        _ => None,
                    })
                })?;
                payload.extend_from_slice(&bytes);
            }
            _ => payload.extend_from_slice(&moov[c.start..c.end]),
        }
    }
    if kept_iter != plan.kept.len() {
        return Err(MuxError::Internal("track bookkeeping mismatch".into()));
    }
    let mut out = Vec::with_capacity(payload.len() + 8);
    put_box(&mut out, b"moov", &payload);
    Ok(out)
}

/// New chunk offsets given the start of the `mdat` payload.
fn chunk_offsets(plan: &RemuxPlan, layout: &Layout, data_start: u64) -> Vec<Vec<u64>> {
    let mut offsets: Vec<Vec<u64>> = plan
        .kept
        .iter()
        .map(|&i| vec![0; layout.tracks[i].chunks.len()])
        .collect();
    let mut pos = data_start;
    for &(k, ci, _, size) in &plan.chunks {
        offsets[k][ci] = pos;
        pos += size;
    }
    offsets
}

fn write_remux<W: Write>(
    w: &mut W,
    input: &mut File,
    layout: &Layout,
    plan: &RemuxPlan,
) -> Result<u64, MuxError> {
    let payload: u64 = plan.chunks.iter().map(|c| c.3).sum();
    let large_mdat = payload + 8 > u64::from(u32::MAX);
    let mdat_header = if large_mdat { 16 } else { 8 };
    // The moov size does not depend on the offset values, only on their width: keep the
    // source's width (32-bit unless it used co64) and switch to co64 when the end does not fit.
    let mut co64 = plan.kept.iter().any(|&i| layout.tracks[i].co64);
    let (moov, data_start) = loop {
        let probe = chunk_offsets(plan, layout, 0);
        let moov = build_moov(layout, plan, &probe, co64)?;
        let data_start = (layout.ftyp.len() + moov.len()) as u64 + mdat_header;
        if co64 || data_start + payload <= u64::from(u32::MAX) {
            break (moov, data_start);
        }
        co64 = true;
    };
    let offsets = chunk_offsets(plan, layout, data_start);
    let moov_final = build_moov(layout, plan, &offsets, co64)?;
    if moov_final.len() != moov.len() {
        return Err(MuxError::Internal(
            "moov size changed between passes".into(),
        ));
    }
    w.write_all(&layout.ftyp)?;
    w.write_all(&moov_final)?;
    if large_mdat {
        w.write_all(&1u32.to_be_bytes())?;
        w.write_all(b"mdat")?;
        w.write_all(&(payload + 16).to_be_bytes())?;
    } else {
        w.write_all(&((payload + 8) as u32).to_be_bytes())?;
        w.write_all(b"mdat")?;
    }
    let mut written = 0u64;
    for &(_, _, off, size) in &plan.chunks {
        input.seek(SeekFrom::Start(off))?;
        let n = io::copy(&mut (&mut *input).take(size), w)?;
        if n != size {
            return Err(invalid("source ended inside a chunk"));
        }
        written += n;
    }
    w.flush()?;
    debug_assert_eq!(written, payload);
    Ok(data_start + payload)
}
