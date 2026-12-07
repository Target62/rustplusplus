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
//! whole object, so a tap costs no extra I/O). It never buffers more than `limit` bytes of the
//! object, and only the `moov` payload itself is buffered: every other top-level box is skipped
//! by length. `moov` is at the front for faststart files; when it does not end within the first
//! `limit` bytes (default [`DEFAULT_SCAN_LIMIT`], 16 MiB) the result is
//! [`Layout::Unknown`] and the caller keeps the declared value. Box nesting is fixed at
//! `moov > trak > mdia > hdlr`, track count is capped ([`MAX_TRACKS`]) and every length is
//! checked against its parent, so hostile input cannot cause unbounded work or memory.
//!
//! # Status
//!
//! Parser, classifier and reconciliation are implemented and tested here. The verifier does not
//! call them yet: `Store::hash_object` returns only the digest, and persisting the result needs
//! a forward-only migration (a `file_private_audio` column) plus the admin read path. See the
//! T2.30 report.

use csl_contracts::clip::AudioRole;

/// Default number of leading object bytes in which `moov` must end (faststart files).
pub const DEFAULT_SCAN_LIMIT: u64 = 16 * 1024 * 1024;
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
    /// `moov` (or a box before it) extends past the scan limit: not a faststart file.
    BeyondLimit,
    /// The object ended without a `moov` box.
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
    limit: u64,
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
    pub fn new(limit: u64) -> Self {
        Self {
            limit,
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
            if self.hdr.is_empty() && self.pos >= self.limit {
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
        if end > self.limit {
            // Unbounded (size 0) or too far: the answer would need bytes past the limit.
            self.result = Some(Layout::Unknown(UnknownReason::BeyondLimit));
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
pub fn scan(bytes: &[u8], limit: u64) -> Layout {
    let mut s = Mp4Scanner::new(limit);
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

/// What an audio track's handler name says about private audio.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NamePrivacy {
    /// Recognised and carries no voice/microphone.
    Clean,
    /// Recognised: carries (or, bare `Mix`, may carry) voice or microphone audio.
    Private,
    /// Not a name the recorder writes: unknown content, treated as private (fail closed).
    Unrecognised,
}

fn role_of(label: &str) -> Option<AudioRole> {
    match label {
        "Mix" => Some(AudioRole::Mix),
        "Game" => Some(AudioRole::Game),
        "Voice" => Some(AudioRole::Voice),
        "Microphone" => Some(AudioRole::Microphone),
        _ => None,
    }
}

/// Classify an audio `hdlr` name written by the csl-capture muxer (`mux/handler.rs`):
/// `Mix`, `Game`, `Voice`, `Microphone`, `Game (system loopback)` and `<Role> (<A + B>)` /
/// `Mix (none)`. A track is private when its own role is Voice or Microphone, or its list names
/// one. Kept in step with the muxer by `tests::names_match_the_recorder_vocabulary`.
pub fn classify_audio_name(name: &str) -> NamePrivacy {
    match name {
        "Mix" => return NamePrivacy::Private, // pre-SEC-201: content unknown
        "Game" => return NamePrivacy::Clean,
        "Voice" | "Microphone" => return NamePrivacy::Private,
        "Game (system loopback)" => return NamePrivacy::Private,
        _ => {}
    }
    let Some((head, inner)) = name.strip_suffix(')').and_then(|n| n.split_once(" (")) else {
        return NamePrivacy::Unrecognised;
    };
    let Some(role) = role_of(head) else {
        return NamePrivacy::Unrecognised;
    };
    let mut any_private = role.is_private();
    if inner != "none" {
        for part in inner.split(" + ") {
            match role_of(part) {
                Some(r) if r != AudioRole::Mix => any_private |= r.is_private(),
                _ => return NamePrivacy::Unrecognised,
            }
        }
    }
    if any_private {
        NamePrivacy::Private
    } else {
        NamePrivacy::Clean
    }
}

/// Verdict for a file's layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileAudioVerdict {
    /// Some audio track may carry voice or microphone audio (unrecognised names count).
    pub may_contain_private: bool,
    pub audio_tracks: usize,
    /// Audio tracks whose name the recorder never writes.
    pub unrecognised: usize,
}

/// `None` when the layout is unknown (caller keeps the declared value).
pub fn file_verdict(layout: &Layout) -> Option<FileAudioVerdict> {
    let Layout::Tracks(tracks) = layout else {
        return None;
    };
    let mut v = FileAudioVerdict {
        may_contain_private: false,
        audio_tracks: 0,
        unrecognised: 0,
    };
    for t in tracks.iter().filter(|t| t.is_audio()) {
        v.audio_tracks += 1;
        match classify_audio_name(&t.name) {
            NamePrivacy::Clean => {}
            NamePrivacy::Private => v.may_contain_private = true,
            NamePrivacy::Unrecognised => {
                v.unrecognised += 1;
                v.may_contain_private = true;
            }
        }
    }
    Some(v)
}

/// Declared (client metadata) versus found (file) private-audio flag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reconciled {
    /// The value to store: private when either says so; the declared value when the file could
    /// not be read.
    pub contains_private_audio: bool,
    /// The file may carry private audio but the declaration said it does not: log a warning and
    /// show "declared vs found" to staff.
    pub declared_understates: bool,
    /// The layout could not be read.
    pub unknown: bool,
}

pub fn reconcile(declared_private: bool, found: Option<FileAudioVerdict>) -> Reconciled {
    match found {
        None => Reconciled {
            contains_private_audio: declared_private,
            declared_understates: false,
            unknown: true,
        },
        Some(v) => Reconciled {
            contains_private_audio: declared_private || v.may_contain_private,
            declared_understates: v.may_contain_private && !declared_private,
            unknown: false,
        },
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
        let l = scan(&f, DEFAULT_SCAN_LIMIT);
        assert_eq!(names(&l), ["Video", "Mix (Game)", "Game"]);
        let v = file_verdict(&l).unwrap();
        assert_eq!((v.audio_tracks, v.may_contain_private), (2, false));
    }

    #[test]
    fn works_byte_by_byte_and_stops_early() {
        let f = file(true, 5000, LAYOUT);
        let mut s = Mp4Scanner::new(DEFAULT_SCAN_LIMIT);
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
        assert_eq!(names(&scan(&f, 1 << 20)).len(), 3);
    }

    #[test]
    fn moov_beyond_the_limit_is_unknown() {
        let f = file(false, 100_000, LAYOUT);
        assert_eq!(
            scan(&f, 50_000),
            Layout::Unknown(UnknownReason::BeyondLimit)
        );
        // Unknown keeps the declared value.
        let r = reconcile(false, file_verdict(&scan(&f, 50_000)));
        assert_eq!(
            r,
            Reconciled {
                contains_private_audio: false,
                declared_understates: false,
                unknown: true
            }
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
        assert_eq!(names(&scan(&f, 1 << 20)).len(), 3);
        // size 0 (to end of file) on a non-moov box: nothing can follow.
        let mut open = 0u32.to_be_bytes().to_vec();
        open.extend_from_slice(b"mdat");
        open.extend_from_slice(&[1; 10]);
        assert_eq!(
            scan(&[bx(b"ftyp", b"isom"), open].concat(), 1 << 20),
            Layout::Unknown(UnknownReason::BeyondLimit)
        );
    }

    #[test]
    fn truncated_missing_and_malformed_inputs_are_unknown_not_a_panic() {
        let f = file(true, 100, LAYOUT);
        for cut in 0..f.len() {
            // Never panics; either unknown or (past moov) the full layout.
            let _ = scan(&f[..cut], 1 << 20);
        }
        assert_eq!(
            scan(&bx(b"ftyp", b"isom"), 1 << 20),
            Layout::Unknown(UnknownReason::NoMoov)
        );
        let m = moov(LAYOUT);
        assert_eq!(
            scan(&m[..m.len() - 3], 1 << 20),
            Layout::Unknown(UnknownReason::Truncated)
        );
        // Box length smaller than its header.
        let mut bad = 4u32.to_be_bytes().to_vec();
        bad.extend_from_slice(b"free");
        assert_eq!(
            scan(&bad, 1 << 20),
            Layout::Unknown(UnknownReason::Malformed)
        );
        // trak without mdia/hdlr; child longer than its parent.
        let no_mdia = bx(b"moov", &bx(b"trak", &bx(b"tkhd", &[0; 4])));
        assert_eq!(
            scan(&no_mdia, 1 << 20),
            Layout::Unknown(UnknownReason::Malformed)
        );
        let mut lying = bx(b"moov", &bx(b"trak", &[0; 8]));
        lying[8..12].copy_from_slice(&999u32.to_be_bytes());
        assert_eq!(
            scan(&lying, 1 << 20),
            Layout::Unknown(UnknownReason::Malformed)
        );
        // Too many tracks.
        let many: Vec<(&[u8; 4], &str)> = (0..=MAX_TRACKS).map(|_| (b"soun", "Game")).collect();
        assert_eq!(
            scan(&moov(&many), 1 << 20),
            Layout::Unknown(UnknownReason::Malformed)
        );
    }

    #[test]
    fn names_match_the_recorder_vocabulary() {
        use NamePrivacy::*;
        // The names documented in crates/csl-capture/src/mux/handler.rs.
        for (n, want) in [
            ("Mix (Game)", Clean),
            ("Mix (none)", Clean),
            ("Mix (Game + Voice)", Private),
            ("Mix (Game + Voice + Microphone)", Private),
            ("Mix (Game + Microphone)", Private),
            ("Mix", Private),
            ("Game", Clean),
            ("Voice", Private),
            ("Microphone", Private),
            ("Game (system loopback)", Private),
            ("Voice (Game + Voice)", Private),
            ("Voice (Game)", Private),
            ("Game (Game + Voice)", Private),
            ("SoundHandler", Unrecognised),
            ("", Unrecognised),
            ("Mix (Game + Bogus)", Unrecognised),
            ("Mix (Mix)", Unrecognised),
            ("Bogus (Game)", Unrecognised),
            ("Mix (Game", Unrecognised),
        ] {
            assert_eq!(classify_audio_name(n), want, "{n:?}");
        }
    }

    #[test]
    fn declared_game_only_but_file_has_voice_is_flagged() {
        let f = file(
            true,
            10,
            &[(b"vide", "Video"), (b"soun", "Mix (Game + Voice)")],
        );
        let v = file_verdict(&scan(&f, DEFAULT_SCAN_LIMIT));
        assert_eq!(
            reconcile(false, v),
            Reconciled {
                contains_private_audio: true,
                declared_understates: true,
                unknown: false
            }
        );
        // Declared private stays private even if the file looks clean.
        let clean = file_verdict(&scan(&file(true, 10, LAYOUT), DEFAULT_SCAN_LIMIT));
        assert_eq!(
            reconcile(true, clean),
            Reconciled {
                contains_private_audio: true,
                declared_understates: false,
                unknown: false
            }
        );
        // An unrecognised audio handler fails closed.
        let odd = file(true, 10, &[(b"soun", "SoundHandler")]);
        let v = file_verdict(&scan(&odd, DEFAULT_SCAN_LIMIT)).unwrap();
        assert!(v.may_contain_private && v.unrecognised == 1);
        // A file without audio carries none.
        let none = file(true, 10, &[(b"vide", "Video")]);
        let v = file_verdict(&scan(&none, DEFAULT_SCAN_LIMIT)).unwrap();
        assert!(!v.may_contain_private);
    }
}
