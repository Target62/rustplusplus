//! File-system FFI for clip output (SEC-206): drive classification and a rename that never
//! replaces an existing file.

use std::io;
use std::path::{Component, Path, Prefix};
use windows::Win32::Storage::FileSystem::{GetDriveTypeW, MOVEFILE_WRITE_THROUGH, MoveFileExW};
use windows::Win32::System::WindowsProgramming::{DRIVE_FIXED, DRIVE_RAMDISK, DRIVE_REMOVABLE};
use windows::core::HSTRING;

/// Whether `path` is on a local drive letter (fixed, removable or RAM disk). Network drives
/// (mapped shares), CD-ROMs, unknown/invalid drives and anything without a drive letter
/// (UNC, device paths) are not. Only the drive root is queried, so a mapped share is never
/// contacted.
pub fn is_local_drive(path: &Path) -> bool {
    let letter = match path.components().next() {
        Some(Component::Prefix(p)) => match p.kind() {
            Prefix::Disk(l) | Prefix::VerbatimDisk(l) => l,
            _ => return false,
        },
        _ => return false,
    };
    if !letter.is_ascii_alphabetic() {
        return false;
    }
    let root = HSTRING::from(format!("{}:\\", letter as char));
    // SAFETY: `root` is a valid NUL-terminated wide string for the duration of the call;
    // GetDriveTypeW only reads it.
    let kind = unsafe { GetDriveTypeW(&root) };
    kind == DRIVE_FIXED || kind == DRIVE_REMOVABLE || kind == DRIVE_RAMDISK
}

/// Rename `from` to `to`, failing (`AlreadyExists`) instead of replacing an existing `to`.
/// Write-through so the rename is durable when this returns.
pub fn rename_no_replace(from: &Path, to: &Path) -> io::Result<()> {
    let (f, t) = (HSTRING::from(from), HSTRING::from(to));
    // SAFETY: both arguments are valid NUL-terminated wide strings for the duration of the
    // call. Without MOVEFILE_REPLACE_EXISTING the call fails if `to` exists.
    unsafe { MoveFileExW(&f, &t, MOVEFILE_WRITE_THROUGH) }
        .map_err(|e| io::Error::from_raw_os_error(e.code().0 & 0xFFFF))
}
