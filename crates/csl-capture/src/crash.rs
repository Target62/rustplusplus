//! Crash handling for `csl-recorder` (F-13c, docs/release/crash-reporting.md).
//!
//! * **Rust panics** (any thread): a panic hook writes `crash-<unix_ms>-<pid>.json` (build, OS,
//!   thread, message, location, backtrace, the last `RecorderStatus` sent to the desktop) and
//!   exits with [`exit_code::PANIC`]. The recorder is a supervised child (ADR-0002): failing
//!   fast and letting the supervisor restart it is safer than running with a dead thread.
//! * **Native crashes** (Windows): an unhandled-exception filter has a pre-started thread write
//!   `crash-<start_ms>-<pid>.dmp` (`MiniDumpWithThreadInfo | MiniDumpWithIndirectlyReferencedMemory`,
//!   never full memory) and the process exits with the exception code (an NTSTATUS such as
//!   `0xC0000005`). See `win::crash`.
//!
//! Reports stay local (`%LOCALAPPDATA%\CSL Capture\crashes\`); uploading them is a separate,
//! opt-in feature of the desktop app. [`classify_exit`] tells the supervisor how the recorder
//! ended so it can restart with backoff after a crash but not after a clean shutdown.

use csl_contracts::recorder::RecorderStatus;
use serde::Serialize;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// Process exit codes of `csl-recorder`.
pub mod exit_code {
    /// Shutdown command or the desktop closed the connection.
    pub const CLEAN: i32 = 0;
    /// Startup failure (pipe, threads) or a protocol error; restarting may help.
    pub const FAILURE: i32 = 1;
    /// Bad command line: a packaging bug, restarting will not help.
    pub const USAGE: i32 = 2;
    /// A Rust panic; a crash report was written (when the crash folder is writable).
    pub const PANIC: i32 = 3;
}

/// How the recorder process ended, from its exit code (`None` = killed by a signal, Unix).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExitKind {
    /// Clean shutdown: do not restart unless the user asks.
    Clean,
    /// Startup/protocol failure: restart with backoff.
    Failure,
    /// Bad command line: do not restart.
    Usage,
    /// Rust panic: crash report written; restart with backoff.
    Panic,
    /// Native crash (Windows exception code, e.g. `0xC0000005`): minidump written when
    /// possible; restart with backoff.
    NativeCrash(u32),
    /// Killed (Unix signal, or an exit code this build does not produce, e.g. TerminateProcess).
    Killed,
}

impl ExitKind {
    /// Whether this is a crash (report/dump in [`crash_dir`]).
    pub fn is_crash(self) -> bool {
        matches!(self, Self::Panic | Self::NativeCrash(_))
    }

    /// Whether a supervisor should restart the recorder (with backoff).
    pub fn should_restart(self) -> bool {
        matches!(
            self,
            Self::Failure | Self::Panic | Self::NativeCrash(_) | Self::Killed
        )
    }
}

/// Classify `std::process::ExitStatus::code()` of a `csl-recorder` process.
pub fn classify_exit(code: Option<i32>) -> ExitKind {
    match code {
        Some(exit_code::CLEAN) => ExitKind::Clean,
        Some(exit_code::FAILURE) => ExitKind::Failure,
        Some(exit_code::USAGE) => ExitKind::Usage,
        Some(exit_code::PANIC) => ExitKind::Panic,
        // NTSTATUS error severity (0xC…) and application exception codes (0xE…).
        Some(c) if (c as u32) >= 0xC000_0000 => ExitKind::NativeCrash(c as u32),
        _ => ExitKind::Killed,
    }
}

/// Where crash reports and minidumps go: `$CSL_CRASH_DIR` if set, else
/// `%LOCALAPPDATA%\CSL Capture\crashes` (Windows), `$XDG_STATE_HOME/csl-capture/crashes` or
/// `~/.local/state/csl-capture/crashes` (elsewhere), else the temp directory.
pub fn crash_dir() -> PathBuf {
    let var = |k: &str| {
        std::env::var_os(k)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    if let Some(d) = var("CSL_CRASH_DIR") {
        return d;
    }
    if cfg!(windows) {
        if let Some(d) = var("LOCALAPPDATA") {
            return d.join("CSL Capture").join("crashes");
        }
    } else if let Some(d) = var("XDG_STATE_HOME") {
        return d.join("csl-capture").join("crashes");
    } else if let Some(d) = var("HOME") {
        return d.join(".local/state/csl-capture/crashes");
    }
    std::env::temp_dir().join("csl-capture").join("crashes")
}

/// Keep at most this many crash files (reports and dumps) …
pub const KEEP_FILES: usize = 10;
/// … and at most this many bytes in the crash folder.
pub const KEEP_BYTES: u64 = 100 * 1024 * 1024;

struct Config {
    dir: PathBuf,
    build: String,
    os: String,
}

static CONFIG: OnceLock<Config> = OnceLock::new();
static LAST_STATUS: Mutex<Option<RecorderStatus>> = Mutex::new(None);
static PANICKING: AtomicBool = AtomicBool::new(false);

/// Remember the most recent status sent to the desktop (included in crash reports). Cheap;
/// called by the protocol writer for every `Status` event.
pub fn record_status(status: &RecorderStatus) {
    if CONFIG.get().is_none() {
        return; // no crash handling installed (tests, library use)
    }
    if let Ok(mut s) = LAST_STATUS.try_lock() {
        *s = Some(status.clone());
    }
}

/// Install crash handling for the current process: the panic hook everywhere, the
/// unhandled-exception minidump writer on Windows. Prunes old reports. Returns the crash
/// folder. Call once, early in `main`.
pub fn install(build: &str) -> PathBuf {
    let dir = crash_dir();
    // Minidumps are written without allocating, so the folder must exist up front. Panic
    // reports create it when needed.
    #[cfg(windows)]
    if let Err(e) = std::fs::create_dir_all(&dir) {
        tracing::warn!(dir = %dir.display(), error = %e, "crash folder not writable");
    }
    prune(&dir, KEEP_FILES, KEEP_BYTES);
    let cfg = CONFIG.get_or_init(|| Config {
        dir: dir.clone(),
        build: build.to_owned(),
        os: os_description(),
    });
    std::panic::set_hook(Box::new(|info| {
        // A panic while writing the report (or in two threads at once): just exit.
        if PANICKING.swap(true, Ordering::SeqCst) {
            std::process::exit(exit_code::PANIC);
        }
        let message = panic_message(info.payload());
        let location = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()));
        let thread = std::thread::current()
            .name()
            .unwrap_or("<unnamed>")
            .to_owned();
        let backtrace = std::backtrace::Backtrace::force_capture().to_string();
        // try_lock: the panic may have happened while the lock was held.
        let last_status = LAST_STATUS.try_lock().ok().and_then(|s| s.clone());
        let report = PanicReport {
            kind: "panic",
            build: &cfg.build,
            os: &cfg.os,
            pid: std::process::id(),
            unix_ms: unix_ms(),
            thread: &thread,
            message: &message,
            location: location.as_deref(),
            last_status: last_status.as_ref(),
            backtrace: &backtrace,
        };
        // stderr goes to the recorder log captured by the desktop.
        match write_report(&cfg.dir, &report) {
            Ok(path) => eprintln!(
                "csl-recorder: panic in thread '{thread}' at {}: {message}; crash report: {}",
                location.as_deref().unwrap_or("?"),
                path.display()
            ),
            Err(e) => eprintln!(
                "csl-recorder: panic in thread '{thread}' at {}: {message}; \
                 crash report not written: {e}\n{backtrace}",
                location.as_deref().unwrap_or("?")
            ),
        }
        std::process::exit(exit_code::PANIC);
    }));
    #[cfg(windows)]
    crate::win::crash::install(&dir);
    dir
}

/// Contents of `crash-*.json`.
#[derive(Debug, Serialize)]
pub struct PanicReport<'a> {
    pub kind: &'static str,
    pub build: &'a str,
    pub os: &'a str,
    pub pid: u32,
    pub unix_ms: u64,
    pub thread: &'a str,
    pub message: &'a str,
    pub location: Option<&'a str>,
    pub last_status: Option<&'a RecorderStatus>,
    pub backtrace: &'a str,
}

/// Write `report` to `dir/crash-<unix_ms>-<pid>.json` (via a temporary file, so a partial
/// report is never left under the final name).
pub fn write_report(dir: &Path, report: &PanicReport<'_>) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let name = format!("crash-{}-{}", report.unix_ms, report.pid);
    let path = dir.join(format!("{name}.json"));
    let tmp = dir.join(format!("{name}.json.part"));
    let body = serde_json::to_vec_pretty(report).map_err(std::io::Error::other)?;
    let mut f = std::fs::File::create(&tmp)?;
    f.write_all(&body)?;
    f.sync_all()?;
    drop(f);
    std::fs::rename(&tmp, &path)?;
    Ok(path)
}

/// Delete the oldest `crash-*` files so that at most `keep` files and `max_bytes` remain.
pub fn prune(dir: &Path, keep: usize, max_bytes: u64) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(SystemTime, u64, PathBuf)> = rd
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().starts_with("crash-"))
        .filter_map(|e| {
            let m = e.metadata().ok()?;
            m.is_file()
                .then(|| (m.modified().unwrap_or(UNIX_EPOCH), m.len(), e.path()))
        })
        .collect();
    // Newest first.
    files.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.2.cmp(&a.2)));
    let mut total = 0u64;
    for (i, (_, len, path)) in files.iter().enumerate() {
        total = total.saturating_add(*len);
        // The newest file is always kept, even if it alone exceeds `max_bytes`.
        if i >= keep || (i > 0 && total > max_bytes) {
            let _ = std::fs::remove_file(path);
        }
    }
}

fn panic_message(payload: &dyn std::any::Any) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_owned()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "<non-string panic payload>".to_owned()
    }
}

fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// e.g. "windows 10.0.22631 x86_64" or "linux x86_64".
pub fn os_description() -> String {
    #[cfg(windows)]
    if let Some((major, minor, build)) = crate::win::crash::os_version() {
        return format!("windows {major}.{minor}.{build} {}", std::env::consts::ARCH);
    }
    format!("{} {}", std::env::consts::OS, std::env::consts::ARCH)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exit_classification() {
        assert_eq!(classify_exit(Some(0)), ExitKind::Clean);
        assert_eq!(classify_exit(Some(1)), ExitKind::Failure);
        assert_eq!(classify_exit(Some(2)), ExitKind::Usage);
        assert_eq!(classify_exit(Some(3)), ExitKind::Panic);
        assert_eq!(
            classify_exit(Some(0xC000_0005_u32 as i32)),
            ExitKind::NativeCrash(0xC000_0005)
        );
        assert_eq!(
            classify_exit(Some(0xC000_0409_u32 as i32)),
            ExitKind::NativeCrash(0xC000_0409)
        );
        assert_eq!(classify_exit(None), ExitKind::Killed);
        assert_eq!(classify_exit(Some(137)), ExitKind::Killed);
        assert!(!ExitKind::Clean.should_restart() && !ExitKind::Usage.should_restart());
        assert!(ExitKind::Panic.is_crash() && ExitKind::Panic.should_restart());
        assert!(ExitKind::NativeCrash(1).is_crash() && !ExitKind::Failure.is_crash());
    }

    #[test]
    fn report_round_trip_and_pruning() {
        let dir = tempfile::tempdir().unwrap();
        let status = RecorderStatus {
            buffered_ms: 1234,
            ..RecorderStatus::default()
        };
        let report = PanicReport {
            kind: "panic",
            build: "csl-recorder/test",
            os: &os_description(),
            pid: 42,
            unix_ms: 1_000,
            thread: "main",
            message: "boom",
            location: Some("src/x.rs:1:2"),
            last_status: Some(&status),
            backtrace: "bt",
        };
        let path = write_report(dir.path(), &report).unwrap();
        assert_eq!(path.file_name().unwrap(), "crash-1000-42.json");
        let v: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(v["message"], "boom");
        assert_eq!(v["last_status"]["buffered_ms"], 1234);
        assert!(!dir.path().join("crash-1000-42.json.part").exists());

        for i in 0..5 {
            std::fs::write(dir.path().join(format!("crash-{i}.dmp")), vec![0u8; 100]).unwrap();
        }
        std::fs::write(dir.path().join("other.txt"), b"keep").unwrap();
        prune(dir.path(), 3, u64::MAX);
        let count = |d: &Path| {
            std::fs::read_dir(d)
                .unwrap()
                .filter(|e| {
                    e.as_ref()
                        .unwrap()
                        .file_name()
                        .to_string_lossy()
                        .starts_with("crash-")
                })
                .count()
        };
        assert_eq!(count(dir.path()), 3);
        assert!(dir.path().join("other.txt").exists());
        prune(dir.path(), 10, 150);
        assert_eq!(count(dir.path()), 1);
    }
}
