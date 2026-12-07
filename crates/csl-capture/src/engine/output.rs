//! Where `SaveClip` may write (SEC-206, round-1 SEC-011).
//!
//! The recorder treats `SaveClipRequest.output_path` as untrusted even though it comes from
//! the desktop over a user-only pipe (defence in depth against a compromised WebView or a
//! malicious clips-folder setting). [`OutputPolicy::check`] accepts a path only if:
//!
//! 1. it passes `csl_contracts::paths::check_clip_file` (local absolute `X:\…\name.mp4`; no
//!    UNC/device/relative paths, `..`, streams, DOS device names) — no file-system access;
//! 2. Windows: its drive is not a network drive (`GetDriveTypeW`, before anything touches the
//!    path, so a mapped share is never contacted);
//! 3. with a clips root (`csl-recorder --clips-root <dir>`): it lies lexically under the root,
//!    no folder between the root and the file is a symlink/junction, and the nearest existing
//!    folder canonicalises to a place under the root's canonical path;
//! 4. the file does not exist yet (clips are never overwritten; the muxer also renames without
//!    replacing and opens its `.part` file with `create_new`).
//!
//! Without a clips root (older supervisors) steps 1, 2 and 4 still apply, and the nearest
//! existing folder must canonicalise to a local drive.

use crate::fsutil::is_local_drive;
use csl_contracts::paths::{PathFlavor, UnsafePath, check_clip_file, check_local_dir};
use std::io;
use std::path::{Component, Path, PathBuf};

/// Why an output path (or the clips root) was refused.
#[derive(Debug, thiserror::Error)]
pub enum OutputPathError {
    #[error("output path {0}")]
    Unsafe(#[from] UnsafePath),
    #[error("output path is on a network drive")]
    RemoteDrive,
    #[error("output path is outside the clips folder")]
    OutsideRoot,
    #[error("a folder on the output path is a link: {0}")]
    Link(PathBuf),
    #[error("output file already exists")]
    Exists,
    #[error("output path: {0}")]
    Io(#[from] io::Error),
}

#[derive(Debug, Clone)]
struct ClipsRoot {
    /// Normalised components of the root as given (see [`lexical_components`]).
    lexical: Vec<String>,
    /// `fs::canonicalize` of the root at startup.
    canonical: PathBuf,
}

/// The output-path rules of one recorder process.
#[derive(Debug, Clone, Default)]
pub struct OutputPolicy {
    root: Option<ClipsRoot>,
}

impl OutputPolicy {
    /// No clips root: lexical, drive and no-overwrite checks only.
    pub fn without_root() -> Self {
        Self::default()
    }

    /// Restrict clips to `root` (created if missing). The root itself may be a link (e.g. a
    /// relocated Videos folder): it is resolved once, here.
    pub fn with_clips_root(root: &str) -> Result<Self, OutputPathError> {
        check_local_dir(root, PathFlavor::host())?;
        if !is_local_drive(Path::new(root)) {
            return Err(OutputPathError::RemoteDrive);
        }
        std::fs::create_dir_all(root)?;
        let canonical = std::fs::canonicalize(root)?;
        if !is_local_canonical(&canonical) {
            return Err(OutputPathError::RemoteDrive);
        }
        Ok(Self {
            root: Some(ClipsRoot {
                lexical: lexical_components(Path::new(root)),
                canonical,
            }),
        })
    }

    pub fn clips_root(&self) -> Option<&Path> {
        self.root.as_ref().map(|r| r.canonical.as_path())
    }

    /// Validate `output_path` (see the module docs); returns it as a path.
    pub fn check(&self, output_path: &str) -> Result<PathBuf, OutputPathError> {
        check_clip_file(output_path, PathFlavor::host())?;
        let path = PathBuf::from(output_path);
        if !path.is_absolute() {
            // Lexically fine for the contract but not absolute on this OS (e.g. `/x` on
            // Windows is drive-relative).
            return Err(UnsafePath::NotAbsolute.into());
        }
        if !is_local_drive(&path) {
            return Err(OutputPathError::RemoteDrive);
        }
        if let Some(root) = &self.root {
            let parts = lexical_components(&path);
            if parts.len() <= root.lexical.len() || !parts.starts_with(&root.lexical) {
                return Err(OutputPathError::OutsideRoot);
            }
            // Folders below the root (normally none: clips go straight into it) must be real
            // directories, so canonicalisation cannot be redirected through a link.
            let below: Vec<&std::ffi::OsStr> = path
                .components()
                .filter(|c| !matches!(c, Component::CurDir))
                .map(|c| c.as_os_str())
                .collect();
            let mut dir = PathBuf::new();
            for (i, c) in below.iter().enumerate().take(below.len() - 1) {
                dir.push(c);
                if i < root.lexical.len() {
                    continue;
                }
                match std::fs::symlink_metadata(&dir) {
                    Ok(m) if m.file_type().is_symlink() => {
                        return Err(OutputPathError::Link(dir));
                    }
                    Ok(_) => {}
                    Err(e) if e.kind() == io::ErrorKind::NotFound => break,
                    Err(e) => return Err(e.into()),
                }
            }
        }
        match std::fs::symlink_metadata(&path) {
            Ok(_) => return Err(OutputPathError::Exists),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        let existing = nearest_existing_ancestor(&path)?;
        let canonical = std::fs::canonicalize(&existing)?;
        if !is_local_canonical(&canonical) {
            return Err(OutputPathError::RemoteDrive);
        }
        if let Some(root) = &self.root
            && !canonical.starts_with(&root.canonical)
        {
            return Err(OutputPathError::OutsideRoot);
        }
        Ok(path)
    }
}

/// Components of an absolute path for a lexical prefix test: `.` dropped, compared
/// case-insensitively on Windows (NTFS default).
fn lexical_components(path: &Path) -> Vec<String> {
    path.components()
        .filter(|c| !matches!(c, Component::CurDir))
        .map(|c| {
            let s = c.as_os_str().to_string_lossy();
            if cfg!(windows) {
                s.to_lowercase()
            } else {
                s.into_owned()
            }
        })
        .collect()
}

fn nearest_existing_ancestor(path: &Path) -> io::Result<PathBuf> {
    let mut cur = path.parent();
    while let Some(dir) = cur {
        match std::fs::symlink_metadata(dir) {
            Ok(_) => return Ok(dir.to_path_buf()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => cur = dir.parent(),
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        "no existing parent",
    ))
}

/// A canonical path on a local disk: `\\?\X:\…` on Windows (not `\\?\UNC\…`); any absolute
/// path elsewhere.
fn is_local_canonical(p: &Path) -> bool {
    if cfg!(windows) {
        matches!(
            p.components().next(),
            Some(Component::Prefix(pre)) if matches!(
                pre.kind(),
                std::path::Prefix::VerbatimDisk(_) | std::path::Prefix::Disk(_)
            )
        )
    } else {
        p.is_absolute()
    }
}

#[cfg(all(test, not(windows)))]
mod tests {
    use super::*;

    fn s(p: &Path) -> String {
        p.to_string_lossy().into_owned()
    }

    #[test]
    fn unrestricted_policy_refuses_unsafe_and_existing_targets() {
        let dir = tempfile::tempdir().unwrap();
        let p = OutputPolicy::without_root();
        let ok = dir.path().join("clip.mp4");
        assert_eq!(p.check(&s(&ok)).unwrap(), ok);
        // Missing sub-folders are fine (created by the muxer).
        assert!(p.check(&s(&dir.path().join("new/sub/clip.mp4"))).is_ok());
        for bad in [
            "relative.mp4",
            "//host/share/clip.mp4",
            r"\\host\share\clip.mp4",
            "/tmp/../etc/clip.mp4",
            "/tmp/clip.mov",
        ] {
            assert!(
                matches!(p.check(bad), Err(OutputPathError::Unsafe(_))),
                "{bad}"
            );
        }
        std::fs::write(&ok, b"x").unwrap();
        assert!(matches!(p.check(&s(&ok)), Err(OutputPathError::Exists)));
    }

    #[test]
    fn clips_root_confines_targets_even_through_links() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("clips");
        let p = OutputPolicy::with_clips_root(&s(&root)).unwrap();
        assert!(root.is_dir(), "root is created");
        assert!(p.check(&s(&root.join("a.mp4"))).is_ok());
        assert!(p.check(&s(&root.join("./b.mp4"))).is_ok());
        assert!(p.check(&s(&root.join("sub/c.mp4"))).is_ok());
        for outside in [
            dir.path().join("d.mp4"),
            dir.path().join("clips-evil/e.mp4"),
            root.clone(),
        ] {
            assert!(p.check(&s(&outside)).is_err(), "{}", outside.display());
        }
        // A link inside the root pointing elsewhere is refused.
        let elsewhere = dir.path().join("elsewhere");
        std::fs::create_dir(&elsewhere).unwrap();
        std::os::unix::fs::symlink(&elsewhere, root.join("link")).unwrap();
        assert!(matches!(
            p.check(&s(&root.join("link/f.mp4"))),
            Err(OutputPathError::Link(_))
        ));
        // A pre-planted file (or link) at the target name is never overwritten.
        std::os::unix::fs::symlink(elsewhere.join("victim"), root.join("g.mp4")).unwrap();
        assert!(matches!(
            p.check(&s(&root.join("g.mp4"))),
            Err(OutputPathError::Exists)
        ));
        // A root that is itself a link is resolved once at startup and works.
        let alias = dir.path().join("alias");
        std::os::unix::fs::symlink(&root, &alias).unwrap();
        let p2 = OutputPolicy::with_clips_root(&s(&alias)).unwrap();
        assert_eq!(
            p2.clips_root(),
            Some(std::fs::canonicalize(&root).unwrap().as_path())
        );
        assert!(p2.check(&s(&alias.join("h.mp4"))).is_ok());
        // An unsafe root is refused.
        assert!(OutputPolicy::with_clips_root("relative/clips").is_err());
        assert!(OutputPolicy::with_clips_root("//host/share").is_err());
    }
}
