//! SEC-305: read the audio track layout of an uploaded MP4 from its `moov/trak/mdia/hdlr` boxes,
//! so the server can check the client-declared `sources` / `contains_private_audio` against the
//! file instead of trusting them.
//!
//! The recorder (`csl-capture`, `mux/handler.rs`) names every audio track in its `hdlr` box:
//! `Mix (Game + Voice)`, `Game (system loopback)`, `Voice`, and so on. A modified client can
//! declare `sources: ["game"]` for a Mix that carries voice, but it cannot make the file's track
//! names say so unless it also rewrites the muxer; and even then a track that is *not*
//! recognisable is treated as possibly private (fail closed).
//!
//! # Bounded work
//!
//! [`Mp4Scanner`] is fed the object's bytes in order (the SHA-256 verifier already streams the
//! whole object, so a tap costs no extra I/O). Two separate bounds apply (F-66):
//!
//! * the **skip limit** (`skip_limit`; the verifier passes the object's size): top-level boxes
//!   are skipped by length, which costs no memory, so `moov` is found wherever it sits, before
//!   (faststart) or after (non-faststart) a large `mdat`. A box that ends past the skip limit
//!   can never be completed within the bytes that exist: [`UnknownReason::Truncated`];
//! * the **`moov` buffer cap** ([`MAX_MOOV_BYTES`], 16 MiB): only the `moov` payload is
//!   buffered, so a larger `moov` is [`UnknownReason::BeyondLimit`] and memory stays bounded.
//!
//! A top-level box with size 0 ("to end of file") that is not `moov` leaves nothing after it, so
//! no `moov` is reachable: [`UnknownReason::NoMoov`]. A size-0 `moov` has an unknown length and
//! is [`UnknownReason::BeyondLimit`] (the recorder writes neither). The scanner does not read
//! sample tables (`stco`/`co64`), only handler names, so the offsets inside a relocated `moov`
//! are irrelevant to it. On any `Unknown` result the caller keeps the declared value.
//! Box nesting is fixed at `moov > trak > mdia > hdlr`, track count is capped ([`MAX_TRACKS`])
//! and every length is checked against its parent, so hostile input cannot cause unbounded
//! work or memory.
//!
//! # Use
//!
//! The verifier taps the SHA-256 stream into an [`Mp4Scanner`] and turns the result into a
//! [`FileAudioCheck`] with [`file_audio_check`]; it is persisted on the clip and shown to staff
//! only. It never rejects or quarantines a clip (ADR-0013 amendment 3).

use csl_contracts::api::{FileAudioCheck, FileAudioCheckOutcome};

/// Largest `moov` payload buffered; a bigger `moov` is not read (bounded memory).
pub const MAX_MOOV_BYTES: u64 = 16 * 1024 * 1024;
/// More `trak` boxes than this is treated as malformed.
pub const MAX_TRACKS: usize = 64;
/// Longest `hdlr` name kept.
const MAX_NAME: usize = 256;

/// One track's `hdlr` box.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackHandler {
    /// `vide`, `soun`, ...
    pub kind: [u8; 4],
    /// Name up to the first NUL (lossy UTF-8, at most 256 bytes).
    pub name: String,
}

impl TrackHandler {
    pub fn is_audio(&self) -> bool {
        &self.kind == b"soun"
    }
}

/// Why the layout could not be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnknownReason {
    /// `moov` is larger than the buffer cap [`MAX_MOOV_BYTES`] (or has size 0, i.e. unknown
    /// length).
    BeyondLimit,
    /// The object ended without a top-level `moov` box (including a size-0 box swallowing the
    /// rest of the file).
    NoMoov,
    /// The object ended inside a box.
    Truncated,
    /// A box length or structure is invalid.
    Malformed,
}

/// Result of scanning an object.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Layout {
    Tracks(Vec<TrackHandler>),
    Unknown(UnknownReason),
}

struct MoovBuf {
    data: Vec<u8>,
    need: u64,
}

/// Incremental top-level box walker. See the module docs.
pub struct Mp4Scanner {
    skip_limit: u64,
    moov_cap: u64,
    /// Bytes consumed so far (offset of the next byte).
    pos: u64,
    hdr: Vec<u8>,
    skip: u64,
    moov: Option<MoovBuf>,
    result: Option<Layout>,
}

fn header_len_for(hdr: &[u8]) -> usize {
    if hdr.len() >= 8 && hdr[..4] == [0, 0, 0, 1] {
        16
    } else {
        8
    }
}

impl Mp4Scanner {
    /// `skip_limit`: bytes of the object the scanner may walk (the object's size);
    /// `moov_cap`: largest `moov` payload it will buffer ([`MAX_MOOV_BYTES`]).
    pub fn new(skip_limit: u64, moov_cap: u64) -> Self {
        Self {
            skip_limit,
            moov_cap,
            pos: 0,
            hdr: Vec::with_capacity(16),
            skip: 0,
            moov: None,
            result: None,
        }
    }

    /// Whether the answer is known (stop feeding bytes).
    pub fn is_done(&self) -> bool {
        self.result.is_some()
    }

    /// Feed the next chunk of the object. Returns `true` while more input is wanted.
    pub fn push(&mut self, mut chunk: &[u8]) -> bool {
        while self.result.is_none() && !chunk.is_empty() {
            if let Some(m) = &mut self.moov {
                let n = usize::try_from(m.need)
                    .unwrap_or(usize::MAX)
                    .min(chunk.len());
                m.data.extend_from_slice(&chunk[..n]);
                m.need -= n as u64;
                self.pos += n as u64;
                chunk = &chunk[n..];
                if m.need == 0 {
                    let data = std::mem::take(&mut m.data);
                    self.moov = None;
                    self.result = Some(parse_moov(&data));
                }
                continue;
            }
            if self.skip > 0 {
                let n = usize::try_from(self.skip)
                    .unwrap_or(usize::MAX)
                    .min(chunk.len());
                self.skip -= n as u64;
                self.pos += n as u64;
                chunk = &chunk[n..];
                continue;
            }
            if self.hdr.is_empty() && self.pos >= self.skip_limit {
                self.result = Some(Layout::Unknown(UnknownReason::BeyondLimit));
                break;
            }
            let want = header_len_for(&self.hdr);
            let take = want.saturating_sub(self.hdr.len()).min(chunk.len());
            self.hdr.extend_from_slice(&chunk[..take]);
            chunk = &chunk[take..];
            let want = header_len_for(&self.hdr);
            if self.hdr.len() >= want {
                self.box_header(want as u64);
            }
        }
        self.result.is_none()
    }

    /// A complete header is in `self.hdr`.
    fn box_header(&mut self, header_len: u64) {
        let size32 = u32::from_be_bytes([self.hdr[0], self.hdr[1], self.hdr[2], self.hdr[3]]);
        let kind = [self.hdr[4], self.hdr[5], self.hdr[6], self.hdr[7]];
        let total = match size32 {
            0 => u64::MAX, // to end of file
            1 => {
                let mut b = [0u8; 8];
                b.copy_from_slice(&self.hdr[8..16]);
                u64::from_be_bytes(b)
            }
            n => u64::from(n),
        };
        self.hdr.clear();
        self.pos += header_len;
        if total < header_len {
            self.result = Some(Layout::Unknown(UnknownReason::Malformed));
            return;
        }
        let start = self.pos - header_len;
        let end = start.saturating_add(total);
        let payload = total - header_len;
        if size32 == 0 && &kind != b"moov" {
            // To end of file: nothing, in particular no `moov`, can follow.
            self.result = Some(Layout::Unknown(UnknownReason::NoMoov));
            return;
        }
        if size32 == 0 || (&kind == b"moov" && payload > self.moov_cap) {
            // Size-0 moov (unknown length) or too big to buffer.
            self.result = Some(Layout::Unknown(UnknownReason::BeyondLimit));
            return;
        }
        if end > self.skip_limit {
            // The box claims more bytes than the object has.
            self.result = Some(Layout::Unknown(UnknownReason::Truncated));
            return;
        }
        if &kind == b"moov" {
            if payload == 0 {
                self.result = Some(parse_moov(&[]));
                return;
            }
            self.moov = Some(MoovBuf {
                data: Vec::with_capacity(usize::try_from(payload.min(64 * 1024)).unwrap_or(0)),
                need: payload,
            });
        } else {
            self.skip = payload;
        }
    }

    /// End of input.
    pub fn finish(self) -> Layout {
        match self.result {
            Some(l) => l,
            None if self.moov.is_some() || self.skip > 0 || !self.hdr.is_empty() => {
                Layout::Unknown(UnknownReason::Truncated)
            }
            None => Layout::Unknown(UnknownReason::NoMoov),
        }
    }
}

/// Scan an in-memory prefix (tests, small objects).
pub fn scan(bytes: &[u8], skip_limit: u64, moov_cap: u64) -> Layout {
    let mut s = Mp4Scanner::new(skip_limit, moov_cap);
    s.push(bytes);
    s.finish()
}

type BoxRef<'a> = ([u8; 4], &'a [u8]);

/// Boxes of `data`, as `(kind, payload)`. `None` when a length is invalid.
fn children(data: &[u8]) -> Option<Vec<BoxRef<'_>>> {
    let mut out = Vec::new();
    let mut at = 0usize;
    while at < data.len() {
        let rest = &data[at..];
        if rest.len() < 8 {
            return None;
        }
        let size32 = u32::from_be_bytes(rest[..4].try_into().ok()?);
        let kind: [u8; 4] = rest[4..8].try_into().ok()?;
        let (hdr, total) = match size32 {
            0 => (8usize, rest.len()),
            1 => {
                if rest.len() < 16 {
                    return None;
                }
                let big = u64::from_be_bytes(rest[8..16].try_into().ok()?);
                (16usize, usize::try_from(big).ok()?)
            }
            n => (8usize, usize::try_from(n).ok()?),
        };
        if total < hdr || total > rest.len() {
            return None;
        }
        out.push((kind, &rest[hdr..total]));
        at += total;
        if out.len() > 4096 {
            return None;
        }
    }
    Some(out)
}

fn parse_hdlr(p: &[u8]) -> Option<TrackHandler> {
    // version/flags (4), pre_defined (4), handler_type (4), reserved (12), name.
    if p.len() < 24 {
        return None;
    }
    let kind: [u8; 4] = p[8..12].try_into().ok()?;
    let raw = &p[24..];
    let raw = &raw[..raw.iter().position(|b| *b == 0).unwrap_or(raw.len())];
    let raw = &raw[..raw.len().min(MAX_NAME)];
    Some(TrackHandler {
        kind,
        name: String::from_utf8_lossy(raw).into_owned(),
    })
}

fn parse_moov(moov: &[u8]) -> Layout {
    let bad = Layout::Unknown(UnknownReason::Malformed);
    let Some(kids) = children(moov) else {
        return bad;
    };
    let mut tracks = Vec::new();
    for (kind, trak) in kids {
        if &kind != b"trak" {
            continue;
        }
        if tracks.len() >= MAX_TRACKS {
            return bad;
        }
        let Some(trak_kids) = children(trak) else {
            return bad;
        };
        let Some((_, mdia)) = trak_kids.into_iter().find(|(k, _)| k == b"mdia") else {
            return bad;
        };
        let Some(mdia_kids) = children(mdia) else {
            return bad;
        };
        let Some(handler) = mdia_kids
            .into_iter()
            .find(|(k, _)| k == b"hdlr")
            .and_then(|(_, h)| parse_hdlr(h))
        else {
            return bad;
        };
        tracks.push(handler);
    }
    Layout::Tracks(tracks)
}

/// The server's own check of a scanned file (SEC-305): `declared_private` is the client's
/// declaration ([`csl_contracts::clip::tracks_may_contain_private_audio`] on the registered
/// tracks). Names are classified with [`csl_contracts::audio_names`] (fail closed); a layout that
/// could not be read yields [`FileAudioCheck::unreadable`], which keeps the declared value.
pub fn file_audio_check(layout: &Layout, declared_private: bool) -> FileAudioCheck {
    match layout {
        Layout::Tracks(tracks) => FileAudioCheck::from_audio_track_names(
            declared_private,
            tracks
                .iter()
                .filter(|t| t.is_audio())
                .map(|t| t.name.as_str()),
        ),
        Layout::Unknown(reason) => FileAudioCheck::unreadable(match reason {
            UnknownReason::BeyondLimit => FileAudioCheckOutcome::BeyondScanLimit,
            UnknownReason::NoMoov => FileAudioCheckOutcome::NoMoov,
            UnknownReason::Truncated => FileAudioCheckOutcome::Truncated,
            UnknownReason::Malformed => FileAudioCheckOutcome::Malformed,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bx(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let mut v = u32::try_from(payload.len() + 8)
            .unwrap()
            .to_be_bytes()
            .to_vec();
        v.extend_from_slice(kind);
        v.extend_from_slice(payload);
        v
    }

    fn trak(kind: &[u8; 4], name: &str) -> Vec<u8> {
        let mut h = vec![0u8; 4]; // version/flags
        h.extend_from_slice(&[0; 4]); // pre_defined
        h.extend_from_slice(kind);
        h.extend_from_slice(&[0; 12]);
        h.extend_from_slice(name.as_bytes());
        h.push(0);
        let mdhd = bx(b"mdhd", &[0; 24]);
        let mdia = bx(b"mdia", &[mdhd, bx(b"hdlr", &h)].concat());
        bx(b"trak", &[bx(b"tkhd", &[0; 20]), mdia].concat())
    }

    type Spec<'a> = [(&'a [u8; 4], &'a str)];

    fn moov(tracks: &Spec<'_>) -> Vec<u8> {
        let mut p = bx(b"mvhd", &[0; 16]);
        for (k, n) in tracks {
            p.extend(trak(k, n));
        }
        bx(b"moov", &p)
    }

    fn file(front: bool, mdat_len: usize, tracks: &Spec<'_>) -> Vec<u8> {
        let ftyp = bx(b"ftyp", b"isom\0\0\0\0isom");
        let mdat = bx(b"mdat", &vec![7u8; mdat_len]);
        let m = moov(tracks);
        if front {
            [ftyp, m, mdat].concat()
        } else {
            [ftyp, mdat, m].concat()
        }
    }

    const LAYOUT: &[(&[u8; 4], &str)] = &[
        (b"vide", "Video"),
        (b"soun", "Mix (Game)"),
        (b"soun", "Game"),
    ];

    fn names(l: &Layout) -> Vec<String> {
        match l {
            Layout::Tracks(t) => t.iter().map(|t| t.name.clone()).collect(),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn faststart_layout_is_read() {
        let f = file(true, 1000, LAYOUT);
        let l = scan(&f, f.len() as u64, MAX_MOOV_BYTES);
        assert_eq!(names(&l), ["Video", "Mix (Game)", "Game"]);
        let c = file_audio_check(&l, false);
        assert_eq!(c.contains_private_audio, Some(false));
    }

    #[test]
    fn works_byte_by_byte_and_stops_early() {
        let f = file(true, 5000, LAYOUT);
        let mut s = Mp4Scanner::new(f.len() as u64, MAX_MOOV_BYTES);
        let mut fed = 0;
        for b in &f {
            fed += 1;
            if !s.push(std::slice::from_ref(b)) {
                break;
            }
        }
        // Done once moov ended; the mdat after it is never needed.
        assert!(s.is_done());
        assert!(fed < f.len() - 4000, "fed {fed} of {}", f.len());
        assert_eq!(names(&s.finish()), ["Video", "Mix (Game)", "Game"]);
    }

    #[test]
    fn moov_after_a_large_mdat_within_the_limit_is_found() {
        let f = file(false, 100_000, LAYOUT);
        assert_eq!(names(&scan(&f, 1 << 20, MAX_MOOV_BYTES)).len(), 3);
    }

    #[test]
    fn box_past_the_skip_limit_is_truncated() {
        let f = file(false, 100_000, LAYOUT);
        assert_eq!(
            scan(&f, 50_000, MAX_MOOV_BYTES),
            Layout::Unknown(UnknownReason::Truncated)
        );
    }

    #[test]
    fn large_size_boxes_and_open_ended_mdat() {
        // 64-bit size mdat before moov.
        let mut mdat = 1u32.to_be_bytes().to_vec();
        mdat.extend_from_slice(b"mdat");
        mdat.extend_from_slice(&(16u64 + 10).to_be_bytes());
        mdat.extend_from_slice(&[1; 10]);
        let f = [bx(b"ftyp", b"isom"), mdat, moov(LAYOUT)].concat();
        assert_eq!(names(&scan(&f, 1 << 20, MAX_MOOV_BYTES)).len(), 3);
        // size 0 (to end of file) on a non-moov box: nothing can follow.
        let mut open = 0u32.to_be_bytes().to_vec();
        open.extend_from_slice(b"mdat");
        open.extend_from_slice(&[1; 10]);
        assert_eq!(
            scan(
                &[bx(b"ftyp", b"isom"), open].concat(),
                1 << 20,
                MAX_MOOV_BYTES
            ),
            Layout::Unknown(UnknownReason::NoMoov)
        );
        // size 0 on a moov: unknown length, not read.
        let mut open_moov = 0u32.to_be_bytes().to_vec();
        open_moov.extend_from_slice(b"moov");
        open_moov.extend_from_slice(&[1; 10]);
        assert_eq!(
            scan(&open_moov, 1 << 20, MAX_MOOV_BYTES),
            Layout::Unknown(UnknownReason::BeyondLimit)
        );
    }

    #[test]
    fn non_faststart_moov_after_a_huge_mdat_is_read_with_bounded_memory() {
        // F-66: the skip limit is the object size, so a moov after a 40 MiB mdat (more than
        // MAX_MOOV_BYTES) is found; the mdat is skipped by length, never buffered. Fed in odd
        // chunks, with a hand-made header for the big mdat (no 40 MiB allocation).
        let mdat_payload: u64 = 40 * 1024 * 1024;
        let mut hdr = 1u32.to_be_bytes().to_vec();
        hdr.extend_from_slice(b"mdat");
        hdr.extend_from_slice(&(16 + mdat_payload).to_be_bytes());
        let m = moov(LAYOUT);
        let ftyp = bx(b"ftyp", b"isom");
        let total = ftyp.len() as u64 + 16 + mdat_payload + m.len() as u64;
        let mut s = Mp4Scanner::new(total, MAX_MOOV_BYTES);
        s.push(&ftyp);
        s.push(&hdr);
        let zeros = vec![0u8; 1 << 20 | 1];
        let mut left = mdat_payload;
        while left > 0 {
            let n = left.min(zeros.len() as u64) as usize;
            assert!(s.push(&zeros[..n]));
            left -= n as u64;
        }
        assert!(s.moov.is_none() && s.hdr.is_empty());
        for b in &m {
            s.push(std::slice::from_ref(b));
        }
        assert!(s.is_done());
        assert_eq!(names(&s.finish()), ["Video", "Mix (Game)", "Game"]);
    }

    #[test]
    fn oversized_moov_is_beyond_the_limit_and_never_buffered() {
        // moov payload of cap + 1 bytes: refused at its header.
        let mut big = 1u32.to_be_bytes().to_vec();
        big.extend_from_slice(b"moov");
        big.extend_from_slice(&(16 + MAX_MOOV_BYTES + 1).to_be_bytes());
        let mut s = Mp4Scanner::new(u64::MAX, MAX_MOOV_BYTES);
        s.push(&bx(b"ftyp", b"isom"));
        s.push(&big);
        assert!(s.is_done());
        assert!(s.moov.is_none());
        assert_eq!(s.finish(), Layout::Unknown(UnknownReason::BeyondLimit));
        // Exactly at the cap is accepted (and, here, truncated by the end of input).
        let mut at_cap = 1u32.to_be_bytes().to_vec();
        at_cap.extend_from_slice(b"moov");
        at_cap.extend_from_slice(&(16 + MAX_MOOV_BYTES).to_be_bytes());
        let mut s = Mp4Scanner::new(u64::MAX, MAX_MOOV_BYTES);
        s.push(&at_cap);
        assert!(!s.is_done());
        assert_eq!(s.finish(), Layout::Unknown(UnknownReason::Truncated));
        // A small cap shows the cap and the skip limit are independent.
        assert_eq!(
            scan(&file(false, 100_000, LAYOUT), 1 << 20, 10),
            Layout::Unknown(UnknownReason::BeyondLimit)
        );
    }

    #[test]
    fn truncated_missing_and_malformed_inputs_are_unknown_not_a_panic() {
        let f = file(true, 100, LAYOUT);
        for cut in 0..f.len() {
            // Never panics; either unknown or (past moov) the full layout.
            let _ = scan(&f[..cut], 1 << 20, MAX_MOOV_BYTES);
        }
        assert_eq!(
            scan(&bx(b"ftyp", b"isom"), 1 << 20, MAX_MOOV_BYTES),
            Layout::Unknown(UnknownReason::NoMoov)
        );
        let m = moov(LAYOUT);
        assert_eq!(
            scan(&m[..m.len() - 3], 1 << 20, MAX_MOOV_BYTES),
            Layout::Unknown(UnknownReason::Truncated)
        );
        // Box length smaller than its header.
        let mut bad = 4u32.to_be_bytes().to_vec();
        bad.extend_from_slice(b"free");
        assert_eq!(
            scan(&bad, 1 << 20, MAX_MOOV_BYTES),
            Layout::Unknown(UnknownReason::Malformed)
        );
        // trak without mdia/hdlr; child longer than its parent.
        let no_mdia = bx(b"moov", &bx(b"trak", &bx(b"tkhd", &[0; 4])));
        assert_eq!(
            scan(&no_mdia, 1 << 20, MAX_MOOV_BYTES),
            Layout::Unknown(UnknownReason::Malformed)
        );
        let mut lying = bx(b"moov", &bx(b"trak", &[0; 8]));
        lying[8..12].copy_from_slice(&999u32.to_be_bytes());
        assert_eq!(
            scan(&lying, 1 << 20, MAX_MOOV_BYTES),
            Layout::Unknown(UnknownReason::Malformed)
        );
        // Too many tracks.
        let many: Vec<(&[u8; 4], &str)> = (0..=MAX_TRACKS).map(|_| (b"soun", "Game")).collect();
        assert_eq!(
            scan(&moov(&many), 1 << 20, MAX_MOOV_BYTES),
            Layout::Unknown(UnknownReason::Malformed)
        );
    }

    fn check(f: &[u8], declared: bool) -> FileAudioCheck {
        file_audio_check(&scan(f, f.len() as u64, MAX_MOOV_BYTES), declared)
    }

    #[test]
    fn declared_game_only_but_file_has_voice_is_flagged() {
        let f = file(
            true,
            10,
            &[(b"vide", "Video"), (b"soun", "Mix (Game + Voice)")],
        );
        let c = check(&f, false);
        assert_eq!(c.outcome, FileAudioCheckOutcome::Checked);
        assert_eq!(c.contains_private_audio, Some(true));
        assert!(c.declared_understates);
        assert!(FileAudioCheck::effective_contains_private_audio(
            false,
            Some(&c)
        ));
        // Declared private is not understated, even if the file looks clean.
        let c = check(&file(true, 10, LAYOUT), true);
        assert_eq!(c.contains_private_audio, Some(false));
        assert!(!c.declared_understates);
        // An unrecognised audio handler fails closed and is counted.
        let c = check(&file(true, 10, &[(b"soun", "SoundHandler")]), false);
        assert_eq!(c.contains_private_audio, Some(true));
        assert_eq!(c.unrecognised_tracks, 1);
        // Names the writer never produces are unrecognised (exact matching), still private.
        for odd in ["Voice (Game)", "Game (none)", "mix (game)", "Mix "] {
            let c = check(&file(true, 10, &[(b"soun", odd)]), false);
            assert_eq!(c.unrecognised_tracks, 1, "{odd:?}");
            assert_eq!(c.contains_private_audio, Some(true), "{odd:?}");
        }
        // Video handler names are not classified; a file without audio carries none.
        let c = check(&file(true, 10, &[(b"vide", "Video")]), false);
        assert_eq!(c.contains_private_audio, Some(false));
        assert_eq!(c.unrecognised_tracks, 0);
    }

    #[test]
    fn unreadable_layouts_map_to_outcomes_and_keep_the_declared_value() {
        let f = file(false, 100_000, LAYOUT);
        let c = file_audio_check(&scan(&f, f.len() as u64, 10), false);
        assert_eq!(
            c,
            FileAudioCheck::unreadable(FileAudioCheckOutcome::BeyondScanLimit)
        );
        assert!(!FileAudioCheck::effective_contains_private_audio(
            false,
            Some(&c)
        ));
        assert!(FileAudioCheck::effective_contains_private_audio(
            true,
            Some(&c)
        ));
        let ftyp = bx(b"ftyp", b"isom");
        assert_eq!(check(&ftyp, false).outcome, FileAudioCheckOutcome::NoMoov);
        let m = moov(LAYOUT);
        assert_eq!(
            check(&m[..m.len() - 3], false).outcome,
            FileAudioCheckOutcome::Truncated
        );
        let no_mdia = bx(b"moov", &bx(b"trak", &bx(b"tkhd", &[0; 4])));
        assert_eq!(
            check(&no_mdia, false).outcome,
            FileAudioCheckOutcome::Malformed
        );
    }
}
