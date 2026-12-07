//! Small platform shims for writing clip files (SEC-206). Windows FFI lives in `win::fs`.

use std::io;
use std::path::Path;

/// Whether `path` is on a local drive (Windows: fixed/removable/RAM-disk drive letter, never a
/// network drive). Always `true` elsewhere (dev hosts).
pub(crate) fn is_local_drive(path: &Path) -> bool {
    #[cfg(windows)]
    {
        crate::win::fs::is_local_drive(path)
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        true
    }
}

/// Rename `from` to `to` without ever replacing an existing `to` (`AlreadyExists`).
pub(crate) fn rename_no_replace(from: &Path, to: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        crate::win::fs::rename_no_replace(from, to)
    }
    #[cfg(not(windows))]
    {
        // link(2) fails with EEXIST if `to` exists: an atomic no-clobber rename in two steps.
        std::fs::hard_link(from, to)?;
        std::fs::remove_file(from)
    }
}

/// Create `path` for writing, never following or truncating something already there: a
/// stale file or link at `path` (e.g. a `.part` left by a crash) is removed first — the link
/// itself, not its target — then the file is created with `create_new`.
pub(crate) fn create_fresh(path: &Path) -> io::Result<std::fs::File> {
    match std::fs::remove_file(path) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_FLAG_SEQUENTIAL_SCAN: hint the cache manager that we stream the file once.
        const FILE_FLAG_SEQUENTIAL_SCAN: u32 = 0x0800_0000;
        opts.custom_flags(FILE_FLAG_SEQUENTIAL_SCAN);
    }
    opts.open(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_replace_rename_and_fresh_create() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("a"), dir.path().join("b"));
        std::fs::write(&a, b"new").unwrap();
        std::fs::write(&b, b"old").unwrap();
        let e = rename_no_replace(&a, &b).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read(&b).unwrap(), b"old");
        std::fs::remove_file(&b).unwrap();
        rename_no_replace(&a, &b).unwrap();
        assert!(!a.exists());
        assert_eq!(std::fs::read(&b).unwrap(), b"new");

        // A stale link at the .part name is replaced, its target untouched.
        #[cfg(unix)]
        {
            let victim = dir.path().join("victim");
            std::fs::write(&victim, b"keep").unwrap();
            let part = dir.path().join("c.part");
            std::os::unix::fs::symlink(&victim, &part).unwrap();
            use std::io::Write;
            create_fresh(&part).unwrap().write_all(b"part").unwrap();
            assert_eq!(std::fs::read(&victim).unwrap(), b"keep");
            assert_eq!(std::fs::read(&part).unwrap(), b"part");
        }
    }
}
