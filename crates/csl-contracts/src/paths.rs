//! Lexical safety rules for local file-system paths exchanged between components (SEC-206,
//! round-1 SEC-011): the clips folder setting (`clips.output_dir`) and the recorder's
//! `SaveClipRequest.output_path`.
//!
//! These checks look only at the string, never at the file system, so they are identical in
//! the desktop settings validator, the recorder and tests on any OS. They reject everything
//! that can make a write leave the local machine or address something other than a plain
//! file: UNC (`\\server\share`, `//server/share`), device and Win32 namespace paths (`\\?\`,
//! `\\.\`, `\??\`), relative and drive-relative paths (`clips`, `C:clips`, `\clips`), `..`
//! components, alternate data streams (`a.mp4:x`), DOS device names (`CON`, `NUL.mp4`,
//! `COM1`), names Windows silently rewrites (trailing dot/space) and control characters.
//!
//! Callers that touch the disk must add the checks that need it: the recorder canonicalises
//! against its clips root and refuses remote drive letters (`GetDriveTypeW`), the desktop
//! should accept only fixed local drives for the clips folder.

use std::fmt;

/// Longest accepted path, in bytes (Windows' classic `MAX_PATH` is 260 UTF-16 units; we allow
/// some headroom for long-path-aware builds but bound the work).
pub const MAX_PATH_BYTES: usize = 1024;

/// Path syntax to apply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathFlavor {
    /// `X:\…` only (drive-letter absolute). The product runs on Windows.
    Windows,
    /// `/…` (single leading slash). Dev builds and tests on Linux/macOS.
    Posix,
}

impl PathFlavor {
    /// The flavour of the OS this code runs on.
    pub const fn host() -> Self {
        if cfg!(windows) {
            PathFlavor::Windows
        } else {
            PathFlavor::Posix
        }
    }
}

/// Why a path was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UnsafePath {
    Empty,
    TooLong,
    ControlCharacter,
    /// `\\server\share`, `//server/share`, `\\?\…`, `\\.\…`, `\??\…`.
    NetworkOrDevicePath,
    /// Relative, drive-relative (`C:x`) or rooted without a drive (`\x`).
    NotAbsolute,
    /// A `..` component.
    ParentComponent,
    /// A character Windows does not allow in names (`<>:"|?*`); `:` also selects an
    /// alternate data stream.
    InvalidCharacter(char),
    /// A component ending in `.` or space (Windows strips them, so two names alias).
    TrailingDotOrSpace,
    /// A DOS device name such as `CON`, `NUL.mp4` or `COM1`.
    ReservedName(String),
    /// Not a file name ending in `.mp4`.
    NotMp4,
}

impl fmt::Display for UnsafePath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => f.write_str("must not be empty"),
            Self::TooLong => write!(f, "is longer than {MAX_PATH_BYTES} bytes"),
            Self::ControlCharacter => f.write_str("contains a control character"),
            Self::NetworkOrDevicePath => {
                f.write_str("must be on a local drive (network and device paths are not allowed)")
            }
            Self::NotAbsolute => f.write_str("must be a full path starting with a drive letter"),
            Self::ParentComponent => f.write_str("must not contain '..'"),
            Self::InvalidCharacter(c) => write!(f, "contains the character {c:?}"),
            Self::TrailingDotOrSpace => f.write_str("has a name ending in '.' or a space"),
            Self::ReservedName(n) => write!(f, "uses the reserved device name {n:?}"),
            Self::NotMp4 => f.write_str("must name a .mp4 file"),
        }
    }
}

impl std::error::Error for UnsafePath {}

/// Check a local directory path (e.g. the clips folder).
pub fn check_local_dir(path: &str, flavor: PathFlavor) -> Result<(), UnsafePath> {
    components(path, flavor).map(|_| ())
}

/// Check the target of a saved clip: a local path (as [`check_local_dir`]) whose last
/// component is `<name>.mp4` (case-insensitive).
pub fn check_clip_file(path: &str, flavor: PathFlavor) -> Result<(), UnsafePath> {
    let parts = components(path, flavor)?;
    let name = parts.last().copied().unwrap_or_default();
    let ext_ok = name
        .rsplit_once('.')
        .is_some_and(|(stem, ext)| !stem.is_empty() && ext.eq_ignore_ascii_case("mp4"));
    // A trailing separator names a directory, not a file.
    if ext_ok && !path.ends_with(['/', '\\']) {
        Ok(())
    } else {
        Err(UnsafePath::NotMp4)
    }
}

/// Validate `path` and return its non-empty components after the root.
fn components(path: &str, flavor: PathFlavor) -> Result<Vec<&str>, UnsafePath> {
    if path.is_empty() {
        return Err(UnsafePath::Empty);
    }
    if path.len() > MAX_PATH_BYTES {
        return Err(UnsafePath::TooLong);
    }
    if path.chars().any(char::is_control) {
        return Err(UnsafePath::ControlCharacter);
    }
    match flavor {
        PathFlavor::Windows => windows_components(path),
        PathFlavor::Posix => posix_components(path),
    }
}

fn is_sep(c: char) -> bool {
    c == '\\' || c == '/'
}

fn windows_components(path: &str) -> Result<Vec<&str>, UnsafePath> {
    let mut chars = path.chars();
    let (c0, c1) = (chars.next(), chars.next());
    if c0.is_some_and(is_sep) && c1.is_some_and(is_sep) {
        return Err(UnsafePath::NetworkOrDevicePath); // \\server, //server, \\?\, \\.\
    }
    if path.starts_with(r"\??\") {
        return Err(UnsafePath::NetworkOrDevicePath);
    }
    let bytes = path.as_bytes();
    if bytes.len() < 3
        || !bytes[0].is_ascii_alphabetic()
        || bytes[1] != b':'
        || !is_sep(bytes[2] as char)
    {
        return Err(UnsafePath::NotAbsolute);
    }
    let parts: Vec<&str> = path[3..].split(is_sep).filter(|p| !p.is_empty()).collect();
    for part in &parts {
        if *part == ".." {
            return Err(UnsafePath::ParentComponent);
        }
        if *part == "." {
            continue;
        }
        if let Some(c) = part
            .chars()
            .find(|c| matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*'))
        {
            return Err(UnsafePath::InvalidCharacter(c));
        }
        if part.ends_with(['.', ' ']) {
            return Err(UnsafePath::TrailingDotOrSpace);
        }
        if is_reserved_name(part) {
            return Err(UnsafePath::ReservedName((*part).to_owned()));
        }
    }
    Ok(parts)
}

/// `CON`, `PRN`, `AUX`, `NUL`, `COM0-9`, `LPT0-9` (also with superscript digits ¹²³),
/// `CONIN$`, `CONOUT$` — with or without an extension, case-insensitive, trailing spaces
/// before the extension ignored.
fn is_reserved_name(part: &str) -> bool {
    let base = part.split('.').next().unwrap_or(part).trim_end_matches(' ');
    let upper = base.to_ascii_uppercase();
    match upper.as_str() {
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$" => true,
        _ => {
            let mut it = upper.chars();
            let prefix: String = it.by_ref().take(3).collect();
            let rest: Vec<char> = it.collect();
            (prefix == "COM" || prefix == "LPT")
                && rest.len() == 1
                && (rest[0].is_ascii_digit() || matches!(rest[0], '¹' | '²' | '³'))
        }
    }
}

fn posix_components(path: &str) -> Result<Vec<&str>, UnsafePath> {
    if path.starts_with("//") {
        return Err(UnsafePath::NetworkOrDevicePath);
    }
    if !path.starts_with('/') {
        return Err(UnsafePath::NotAbsolute);
    }
    let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    if parts.contains(&"..") {
        return Err(UnsafePath::ParentComponent);
    }
    Ok(parts)
}

#[cfg(test)]
mod tests {
    use super::*;
    use PathFlavor::{Posix, Windows};

    #[test]
    fn windows_local_paths_are_accepted() {
        for p in [
            r"C:\Users\p\Videos\CSL Capture",
            r"d:/clips/",
            r"C:\clips\.\sub",
            r"E:\Clips\2026-12-07 match.v2",
        ] {
            assert_eq!(check_local_dir(p, Windows), Ok(()), "{p}");
        }
        assert_eq!(check_clip_file(r"C:\clips\clip-0193a.MP4", Windows), Ok(()));
    }

    #[test]
    fn windows_network_device_relative_and_tricky_paths_are_refused() {
        use UnsafePath::*;
        for (p, want) in [
            ("", Empty),
            (r"\\attacker.example\share\clips", NetworkOrDevicePath),
            (r"\\?\UNC\attacker.example\share", NetworkOrDevicePath),
            (r"\\?\C:\clips", NetworkOrDevicePath),
            (r"\\.\pipe\csl", NetworkOrDevicePath),
            (r"\??\C:\clips", NetworkOrDevicePath),
            ("//attacker.example/share", NetworkOrDevicePath),
            (r"/\attacker.example\share", NetworkOrDevicePath),
            ("clips", NotAbsolute),
            (r"C:clips", NotAbsolute),
            (r"\clips", NotAbsolute),
            ("/home/p/clips", NotAbsolute),
            (r"C:\clips\..\Windows", ParentComponent),
            (r"C:\clips\a.mp4:stream", InvalidCharacter(':')),
            (r"C:\clips\a?", InvalidCharacter('?')),
            (r"C:\clips\name. ", TrailingDotOrSpace),
            (r"C:\clips\x.", TrailingDotOrSpace),
            (r"C:\clips\CON", ReservedName("CON".into())),
            (r"C:\clips\nul.txt", ReservedName("nul.txt".into())),
            (r"C:\clips\com1 .mp4", ReservedName("com1 .mp4".into())),
            (r"C:\clips\LPT¹", ReservedName("LPT¹".into())),
            ("C:\\clips\\a\u{0}b", ControlCharacter),
        ] {
            assert_eq!(check_local_dir(p, Windows), Err(want), "{p:?}");
        }
        assert_eq!(
            check_local_dir(&format!(r"C:\{}", "a".repeat(MAX_PATH_BYTES)), Windows),
            Err(TooLong)
        );
        // Names that merely start like a device are fine.
        assert_eq!(
            check_local_dir(r"C:\console\COM10\auxiliary", Windows),
            Ok(())
        );
    }

    #[test]
    fn clip_files_must_be_mp4() {
        for p in [
            r"C:\clips\a.mov",
            r"C:\clips\.mp4",
            r"C:\clips\mp4",
            r"C:\clips\a.mp4\",
            r"C:\clips\a.mp4.exe",
        ] {
            assert_eq!(check_clip_file(p, Windows), Err(UnsafePath::NotMp4), "{p}");
        }
        assert_eq!(
            check_clip_file(r"\\host\share\a.mp4", Windows),
            Err(UnsafePath::NetworkOrDevicePath)
        );
        assert_eq!(
            check_clip_file(r"C:\clips\NUL.mp4", Windows),
            Err(UnsafePath::ReservedName("NUL.mp4".into()))
        );
    }

    #[test]
    fn posix_flavour() {
        assert_eq!(check_local_dir("/home/p/clips", Posix), Ok(()));
        assert_eq!(check_clip_file("/home/p/clips/a.mp4", Posix), Ok(()));
        assert_eq!(
            check_local_dir("//host/share", Posix),
            Err(UnsafePath::NetworkOrDevicePath)
        );
        for p in [r"\\host\share", "clips", r"C:\clips"] {
            assert_eq!(
                check_local_dir(p, Posix),
                Err(UnsafePath::NotAbsolute),
                "{p}"
            );
        }
        assert_eq!(
            check_local_dir("/home/p/../../etc", Posix),
            Err(UnsafePath::ParentComponent)
        );
        assert_eq!(
            check_clip_file("/tmp/a.txt", Posix),
            Err(UnsafePath::NotMp4)
        );
    }
}
