//! F-25: object integrity checks at upload completion, without downloading the object.
//!
//! Clips are multi-GB and are PUT by the desktop straight to R2 (ADR-0009); the API never sees
//! the bytes. At `POST /v1/uploads/{id}/complete` the backend therefore checks, in this order:
//!
//! 1. **Part plan** (SEC-006): every part's size and ETag in the provider's `ListParts` matches
//!    the plan, and each presigned URL had the planned `content-length` signed in.
//! 2. **Size**: `HEAD` of the assembled object equals the declared `size_bytes`.
//! 3. **Content sniff** (this module): one ranged `GET bytes=0-1023` (≤ 1 KiB transferred,
//!    regardless of the object size) must start with a well-formed ISO-BMFF `ftyp` box carrying
//!    an MP4 brand, followed by a plausible top-level box (`moov`, `mdat`, `free`, …) whose size
//!    fits in the object. Anything else (QuickTime `.mov`, images, archives, executables, random
//!    bytes) is rejected and the object deleted.
//!
//! **Not checked here:** the client-supplied `sha256` (this request never sees the bytes). A
//! client can upload a file that begins like an MP4 but contains other data after the first
//! KiB (a polyglot), or whose content does not hash to the declared `sha256`. Until the
//! asynchronous verifier has run, the hash is client-declared; downloads are presigned with a
//! pinned `response-content-type: video/mp4` and `attachment` disposition (SEC-014), only staff
//! download clips, and duplicate detection (F-06a) is per owner.
//!
//! **Full verification (T2.9, F-27):** [`crate::verifier`] streams each uploaded object once
//! into SHA-256 (constant memory, bounded concurrency and bytes per run, `FOR UPDATE SKIP
//! LOCKED` + lease claims) and quarantines mismatches (object deleted, clip hidden, audit
//! entry, owner notified). Provider-side `x-amz-checksum-sha256` is not used: R2's behaviour for
//! it on `UploadPart`/`CompleteMultipartUpload` could not be confirmed from official Cloudflare
//! documentation here, S3-style multipart SHA-256 checksums are checksums *of part checksums*
//! (not the plain SHA-256 the desktop computes), and presigned part URLs would have to sign the
//! checksum header per part.

use crate::store::Store;
use csl_storage::StorageError;

/// Bytes fetched for the sniff (one ranged GET).
pub const SNIFF_BYTES: u32 = 1024;

/// MP4-family `ftyp` brands (ISO/IEC 14496-12/-14/-15, CMAF, DASH). At least one of the major
/// or compatible brands must be one of these.
const MP4_BRANDS: &[&[u8; 4]] = &[
    b"isom", b"iso2", b"iso3", b"iso4", b"iso5", b"iso6", b"iso7", b"iso8", b"iso9", b"mp41",
    b"mp42", b"avc1", b"hvc1", b"hev1", b"av01", b"dash", b"cmfc", b"cmf2",
];

/// Major brands that are ISO-BMFF but not an MP4 video file (QuickTime, audio-only, still
/// images / image sequences). Rejected even when they list an MP4 brand as compatible.
const NON_VIDEO_MAJOR_BRANDS: &[&[u8; 4]] = &[
    b"qt  ", b"M4A ", b"M4B ", b"M4P ", b"heic", b"heix", b"hevc", b"heim", b"heis", b"mif1",
    b"msf1", b"avif", b"avis", b"crx ", b"jp2 ", b"jpm ", b"jpx ",
];

/// Top-level boxes that may follow `ftyp` in an MP4 file.
const NEXT_BOXES: &[&[u8; 4]] = &[
    b"moov", b"mdat", b"free", b"skip", b"wide", b"moof", b"styp", b"sidx", b"meta", b"uuid",
    b"pdin", b"udta", b"mfra", b"prft", b"emsg",
];

/// Why an object is not accepted as MP4.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SniffError {
    #[error("object is too short to be an MP4 file")]
    TooShort,
    #[error("object does not start with an MP4 `ftyp` box")]
    NoFtyp,
    #[error("malformed `ftyp` box")]
    BadFtyp,
    #[error("`ftyp` brands are not MP4 video ({0})")]
    NotMp4Brand(String),
    #[error("unexpected box after `ftyp`")]
    BadNextBox,
}

fn be32(b: &[u8], at: usize) -> Option<u32> {
    b.get(at..at + 4)
        .map(|s| u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
}

fn be64(b: &[u8], at: usize) -> Option<u64> {
    let s = b.get(at..at + 8)?;
    let mut a = [0u8; 8];
    a.copy_from_slice(s);
    Some(u64::from_be_bytes(a))
}

fn fourcc(b: &[u8], at: usize) -> Option<[u8; 4]> {
    b.get(at..at + 4).map(|s| [s[0], s[1], s[2], s[3]])
}

fn printable(cc: &[u8; 4]) -> String {
    cc.iter()
        .map(|&c| {
            if c.is_ascii_graphic() || c == b' ' {
                char::from(c)
            } else {
                '?'
            }
        })
        .collect()
}

/// Check that `prefix` (the first ≤ [`SNIFF_BYTES`] bytes of an object of `object_size` bytes)
/// is the start of an MP4 file. Pure function; see the module docs for what it does not prove.
pub fn sniff_mp4(prefix: &[u8], object_size: u64) -> Result<(), SniffError> {
    if prefix.len() < 16 || object_size < 16 {
        return Err(SniffError::TooShort);
    }
    if fourcc(prefix, 4) != Some(*b"ftyp") {
        return Err(SniffError::NoFtyp);
    }
    let (box_size, header) = match be32(prefix, 0).ok_or(SniffError::TooShort)? {
        // `0` = "extends to end of file": never valid for `ftyp`.
        0 => return Err(SniffError::BadFtyp),
        1 => (be64(prefix, 8).ok_or(SniffError::TooShort)?, 16usize),
        n => (u64::from(n), 8usize),
    };
    // major brand + minor version + whole compatible brands, entirely inside the sniff window.
    let min = u64::try_from(header + 8).unwrap_or(u64::MAX);
    if box_size < min
        || (box_size - min) % 4 != 0
        || box_size > u64::from(SNIFF_BYTES)
        || box_size > object_size
    {
        return Err(SniffError::BadFtyp);
    }
    let end = usize::try_from(box_size).map_err(|_| SniffError::BadFtyp)?;
    if prefix.len() < end {
        return Err(SniffError::TooShort);
    }
    let major = fourcc(prefix, header).ok_or(SniffError::BadFtyp)?;
    if NON_VIDEO_MAJOR_BRANDS.contains(&&major) {
        return Err(SniffError::NotMp4Brand(printable(&major)));
    }
    let compatible = prefix[header + 8..end]
        .chunks_exact(4)
        .map(|c| [c[0], c[1], c[2], c[3]]);
    if !std::iter::once(major)
        .chain(compatible)
        .any(|b| MP4_BRANDS.contains(&&b))
    {
        return Err(SniffError::NotMp4Brand(printable(&major)));
    }

    // The next top-level box, when it is inside the window: a known type whose size fits.
    if box_size == object_size {
        // An MP4 needs at least one box after `ftyp`.
        return Err(SniffError::BadNextBox);
    }
    if let (Some(size), Some(kind)) = (be32(prefix, end), fourcc(prefix, end + 4)) {
        if !NEXT_BOXES.contains(&&kind) {
            return Err(SniffError::BadNextBox);
        }
        let remaining = object_size - box_size;
        let fits = match size {
            0 => kind == *b"mdat",
            1 => be64(prefix, end + 8).is_none_or(|l| (16..=remaining).contains(&l)),
            n => (8..=remaining).contains(&u64::from(n)),
        };
        if !fits {
            return Err(SniffError::BadNextBox);
        }
    }
    Ok(())
}

/// Outcome of [`check_object`].
#[derive(Debug)]
pub enum Verdict {
    Ok,
    /// The object exists but is not acceptable; it should be discarded.
    Rejected(SniffError),
}

/// Ranged-read the first [`SNIFF_BYTES`] of `key` (an object of `size` bytes, already checked
/// by `HEAD`) and sniff it. Storage failures are returned as errors (the caller retries).
pub async fn check_object(
    store: &dyn Store,
    key: &str,
    size: u64,
) -> Result<Verdict, StorageError> {
    let prefix = store
        .read_prefix(key, SNIFF_BYTES)
        .await?
        .ok_or(StorageError::NotFound)?;
    Ok(match sniff_mp4(&prefix, size) {
        Ok(()) => Verdict::Ok,
        Err(e) => Verdict::Rejected(e),
    })
}

// ------------------------------------------------------------------ thumbnails (SEC-209)

/// Bytes fetched to sniff a thumbnail.
pub const JPEG_SNIFF_BYTES: u32 = 16;

/// Whether `prefix` starts like a JPEG/JFIF or JPEG/Exif file: SOI (`FF D8`) immediately
/// followed by an APP0 segment with the `JFIF\0` identifier or an APP1 segment with
/// `Exif\0\0`, each with a plausible segment length. Browsers' canvas encoders (the desktop's
/// thumbnail renderer) write JFIF; cameras and some tools write Exif. Anything else (PNG, GIF,
/// WebP, SVG, HTML, bare SOI without a header) is rejected.
pub fn sniff_jpeg(prefix: &[u8]) -> bool {
    let Some(head) = prefix.get(..11) else {
        return false;
    };
    if head[..3] != [0xFF, 0xD8, 0xFF] {
        return false;
    }
    let seg_len = u16::from_be_bytes([head[4], head[5]]);
    match head[3] {
        // APP0 JFIF: length >= 16 (2 length + 5 id + 2 version + 1 units + 4 density + 2 thumb)
        0xE0 => seg_len >= 16 && &head[6..11] == b"JFIF\0",
        // APP1 Exif: identifier `Exif\0\0`, then a TIFF header (8 bytes) at least.
        0xE1 => seg_len >= 16 && prefix.get(6..12) == Some(b"Exif\0\0".as_slice()),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `ftyp` exactly as `csl-capture`'s muxer writes it, then a `moov` header.
    fn recorder_prefix(moov_len: u32) -> Vec<u8> {
        let mut v = Vec::new();
        v.extend_from_slice(&32u32.to_be_bytes());
        v.extend_from_slice(b"ftypisom");
        v.extend_from_slice(&0x200u32.to_be_bytes());
        v.extend_from_slice(b"isomiso2avc1mp41");
        v.extend_from_slice(&moov_len.to_be_bytes());
        v.extend_from_slice(b"moov");
        v.resize(64, 0);
        v
    }

    #[test]
    fn accepts_recorder_and_common_mp4_layouts() {
        let size = 10_000_000;
        assert_eq!(sniff_mp4(&recorder_prefix(5000), size), Ok(()));
        // mdat to end of file (size 0)
        let mut p = recorder_prefix(0);
        p[36..40].copy_from_slice(b"mdat");
        assert_eq!(sniff_mp4(&p, size), Ok(()));
        // ftyp alone in the window (next box header not visible): still accepted
        assert_eq!(sniff_mp4(&recorder_prefix(5000)[..32], size), Ok(()));
        // mp42 major, no compatible brands, then free
        let mut p = Vec::new();
        p.extend_from_slice(&16u32.to_be_bytes());
        p.extend_from_slice(b"ftypmp42");
        p.extend_from_slice(&0u32.to_be_bytes());
        p.extend_from_slice(&8u32.to_be_bytes());
        p.extend_from_slice(b"free");
        assert_eq!(sniff_mp4(&p, 1000), Ok(()));
    }

    #[test]
    fn rejects_non_mp4() {
        let size = 10_000_000;
        assert_eq!(sniff_mp4(b"", size), Err(SniffError::TooShort));
        assert_eq!(
            sniff_mp4(b"<!doctype html><html><script>", size),
            Err(SniffError::NoFtyp)
        );
        assert_eq!(
            sniff_mp4(
                b"PK\x03\x04\x14\x00\x00\x00\x08\x00\x00\x00\x00\x00\x00\x00",
                size
            ),
            Err(SniffError::NoFtyp)
        );
        assert_eq!(
            sniff_mp4(&[0u8; 1024], size),
            Err(SniffError::NoFtyp),
            "zeros"
        );
        // QuickTime
        let mut p = recorder_prefix(5000);
        p[8..12].copy_from_slice(b"qt  ");
        assert!(matches!(sniff_mp4(&p, size), Err(SniffError::NotMp4Brand(b)) if b == "qt  "));
        // HEIF image listing an MP4 brand as compatible
        let mut p = recorder_prefix(5000);
        p[8..12].copy_from_slice(b"heic");
        assert!(matches!(
            sniff_mp4(&p, size),
            Err(SniffError::NotMp4Brand(_))
        ));
        // no MP4 brand at all
        let mut p = recorder_prefix(5000);
        for at in [8, 16, 20, 24, 28] {
            p[at..at + 4].copy_from_slice(b"abcd");
        }
        p[12..16].copy_from_slice(b"abcd");
        assert!(matches!(
            sniff_mp4(&p, size),
            Err(SniffError::NotMp4Brand(_))
        ));
    }

    #[test]
    fn rejects_malformed_boxes() {
        let size = 10_000_000;
        let bad_size = |n: u32| {
            let mut p = recorder_prefix(5000);
            p[0..4].copy_from_slice(&n.to_be_bytes());
            sniff_mp4(&p, size)
        };
        assert_eq!(bad_size(0), Err(SniffError::BadFtyp), "to-EOF ftyp");
        assert_eq!(bad_size(12), Err(SniffError::BadFtyp), "below minimum");
        assert_eq!(bad_size(30), Err(SniffError::BadFtyp), "not whole brands");
        assert_eq!(bad_size(4096), Err(SniffError::BadFtyp), "beyond window");
        // next box: unknown type, oversize, zero-size non-mdat
        let mut p = recorder_prefix(5000);
        p[36..40].copy_from_slice(b"MZ\x90\x00");
        assert_eq!(sniff_mp4(&p, size), Err(SniffError::BadNextBox));
        assert_eq!(
            sniff_mp4(&recorder_prefix(u32::MAX), size),
            Err(SniffError::BadNextBox)
        );
        assert_eq!(
            sniff_mp4(&recorder_prefix(0), size),
            Err(SniffError::BadNextBox)
        );
        // ftyp is the whole object
        assert_eq!(
            sniff_mp4(&recorder_prefix(5000)[..32], 32),
            Err(SniffError::BadNextBox)
        );
        // ftyp claims more than the object has
        assert_eq!(
            sniff_mp4(&recorder_prefix(5000), 20),
            Err(SniffError::BadFtyp)
        );
    }

    #[test]
    fn jpeg_sniff_accepts_jfif_and_exif_only() {
        let jfif = b"\xFF\xD8\xFF\xE0\x00\x10JFIF\x00\x01\x01\x00\x00\x01";
        assert!(sniff_jpeg(jfif));
        let exif = b"\xFF\xD8\xFF\xE1\x1F\xFEExif\x00\x00MM\x00\x2A";
        assert!(sniff_jpeg(exif));
        for bad in [
            &b""[..],
            b"\xFF\xD8\xFF",
            b"\xFF\xD8\xFF\xDB\x00\x43\x00\x01\x01\x01\x01\x01",
            b"\xFF\xD8\xFF\xE0\x00\x02JFIF\x00\x01\x01\x00\x00\x01",
            b"\xFF\xD8\xFF\xE0\x00\x10JFXX\x00\x01\x01\x00\x00\x01",
            b"\xFF\xD8\xFF\xE1\x1F\xFEExif\x00",
            b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR",
            b"GIF89a\x01\x00\x01\x00\x00\x00\x00\x00\x00",
            b"RIFF\x00\x00\x00\x00WEBPVP8 ",
            b"<svg xmlns=\"http://www.w3.org/2000/svg\">",
            &SYNTHETIC_ZERO[..],
        ] {
            assert!(!sniff_jpeg(bad), "{bad:?}");
        }
    }

    const SYNTHETIC_ZERO: [u8; 16] = [0; 16];
}
