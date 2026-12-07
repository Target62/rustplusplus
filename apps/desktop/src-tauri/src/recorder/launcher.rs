//! Starting `csl-recorder` and connecting to it.
//!
//! * Release builds: the binary bundled as Tauri `externalBin` (`binaries/csl-recorder`), which
//!   the installer places next to the app executable as `csl-recorder.exe`. We spawn it directly
//!   from Rust (no shell plugin, so the webview gets no process-spawning permission).
//! * Debug builds additionally honour `CSL_RECORDER_PATH` and fall back to the workspace
//!   `target/{debug,release}/csl-recorder`; `CSL_RECORDER_ARGS` appends extra arguments (e.g.
//!   the DEV ONLY `--dev-synthetic-video …` flags of a `dev-synthetic` recorder build).
//! * Transport: Windows uses the named pipe `\\.\pipe\csl-capture-recorder-<session>` (recorder
//!   `--session <id>`, ACL limited to the current user by the recorder); other platforms (dev
//!   and CI only) use the recorder's `--stdio` mode.
//! * SEC-205: `--parent-pid <our pid>` (the recorder only accepts this process as its pipe
//!   client), a CSPRNG session id, and on Windows the pipe server PID must be the child's.
//! * SEC-206: `--clips-root <clips folder>`; the core restarts the recorder when it changes.

use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::Stdio;

use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, BufReader};
use tokio::process::{Child, Command};

pub type BoxRead = Pin<Box<dyn AsyncRead + Send>>;
pub type BoxWrite = Pin<Box<dyn AsyncWrite + Send>>;

/// A running recorder and its protocol stream.
pub struct RecorderProcess {
    pub child: Option<Child>,
    pub reader: BoxRead,
    pub writer: BoxWrite,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LaunchError {
    /// No usable binary: retrying cannot help.
    #[error("{0}")]
    Missing(String),
    /// Spawn/connect failed; may work on the next attempt.
    #[error("{0}")]
    Failed(String),
}

#[async_trait::async_trait]
pub trait Launcher: Send + Sync + 'static {
    async fn launch(&self) -> Result<RecorderProcess, LaunchError>;
    /// SEC-206: the clips folder the next launch confines `SaveClip` to (`--clips-root`).
    /// Takes effect at the next launch; the core restarts the recorder after a change.
    fn set_clips_root(&self, _root: PathBuf) {}
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transport {
    /// Dev/CI (non-Windows) and tests; the product uses the named pipe on Windows.
    #[cfg_attr(windows, allow(dead_code))]
    Stdio,
    #[cfg(windows)]
    NamedPipe,
}

impl Transport {
    pub fn platform_default() -> Self {
        #[cfg(windows)]
        {
            Self::NamedPipe
        }
        #[cfg(not(windows))]
        {
            Self::Stdio
        }
    }
}

/// Spawns the real `csl-recorder` executable.
#[derive(Debug)]
pub struct ProcessLauncher {
    pub exe: PathBuf,
    pub extra_args: Vec<String>,
    pub transport: Transport,
    pub log_level: Option<String>,
    /// `--clips-root` of the next launch (SEC-206).
    pub clips_root: std::sync::Mutex<Option<PathBuf>>,
}

const EXE_NAME: &str = if cfg!(windows) {
    "csl-recorder.exe"
} else {
    "csl-recorder"
};

impl ProcessLauncher {
    /// Locate the recorder for this build (see module docs).
    pub fn discover() -> Result<Self, LaunchError> {
        let mut candidates: Vec<PathBuf> = Vec::new();
        let mut extra_args = Vec::new();
        if cfg!(debug_assertions) {
            if let Some(p) = std::env::var_os("CSL_RECORDER_PATH") {
                candidates.push(PathBuf::from(p));
            }
            if let Ok(a) = std::env::var("CSL_RECORDER_ARGS") {
                extra_args = a.split_whitespace().map(str::to_owned).collect();
            }
        }
        if let Some(dir) = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(Path::to_path_buf))
        {
            candidates.push(dir.join(EXE_NAME));
        }
        if cfg!(debug_assertions) {
            let target = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../target");
            candidates.push(target.join("debug").join(EXE_NAME));
            candidates.push(target.join("release").join(EXE_NAME));
        }
        let exe = candidates
            .iter()
            .find(|p| is_usable_binary(p))
            .cloned()
            .ok_or_else(|| {
                LaunchError::Missing(format!(
                    "csl-recorder was not found (looked in {}). Reinstall CSL Capture; \
                     developers: build it with `cargo build -p csl-capture --bin csl-recorder` \
                     or set CSL_RECORDER_PATH.",
                    candidates
                        .iter()
                        .map(|p| p.display().to_string())
                        .collect::<Vec<_>>()
                        .join(", ")
                ))
            })?;
        Ok(Self {
            exe,
            extra_args,
            transport: Transport::platform_default(),
            log_level: None,
            clips_root: std::sync::Mutex::new(None),
        })
    }
}

/// A file that exists and is not the empty placeholder `tauri-build` needs for `externalBin`
/// in dev checkouts (see build.rs).
pub fn is_usable_binary(p: &Path) -> bool {
    std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.len() > 0)
}

/// 32 characters ([a-z0-9], about 165 bits) from the OS CSPRNG (SEC-205: the pipe name must not be predictable, so another
/// local account cannot create it first).
fn session_id() -> Result<String, LaunchError> {
    const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789";
    // 252 = 7 * 36: bytes at or above it are skipped so every character is equally likely.
    const LIMIT: u8 = 252;
    const LEN: usize = 32;
    let mut out = String::with_capacity(LEN);
    while out.len() < LEN {
        let mut buf = [0u8; 32];
        getrandom::fill(&mut buf).map_err(|e| {
            LaunchError::Failed(format!("no OS randomness for the session id: {e}"))
        })?;
        out.extend(
            buf.iter()
                .filter(|b| **b < LIMIT)
                .map(|b| ALPHABET[usize::from(*b) % ALPHABET.len()] as char)
                .take(LEN - out.len()),
        );
    }
    Ok(out)
}

#[async_trait::async_trait]
impl Launcher for ProcessLauncher {
    fn set_clips_root(&self, root: PathBuf) {
        *self.clips_root.lock().unwrap_or_else(|p| p.into_inner()) = Some(root);
    }

    async fn launch(&self) -> Result<RecorderProcess, LaunchError> {
        if !is_usable_binary(&self.exe) {
            return Err(LaunchError::Missing(format!(
                "csl-recorder at {} is missing or empty",
                self.exe.display()
            )));
        }
        let mut cmd = Command::new(&self.exe);
        let session = session_id()?;
        match self.transport {
            Transport::Stdio => {
                cmd.arg("--stdio")
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped());
            }
            #[cfg(windows)]
            Transport::NamedPipe => {
                cmd.arg("--session")
                    .arg(&session)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null());
            }
        }
        // SEC-205: only this process may connect to the recorder's pipe.
        cmd.arg("--parent-pid").arg(std::process::id().to_string());
        // SEC-206: SaveClip may only write inside the clips folder.
        let root = self
            .clips_root
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        if let Some(root) = root {
            cmd.arg("--clips-root").arg(root);
        }
        if let Some(level) = &self.log_level {
            cmd.arg("--log-level").arg(level);
        }
        cmd.args(&self.extra_args)
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(windows)]
        {
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = cmd
            .spawn()
            .map_err(|e| LaunchError::Failed(format!("could not start csl-recorder: {e}")))?;
        if let Some(stderr) = child.stderr.take() {
            tokio::spawn(forward_logs(stderr));
        }
        match self.transport {
            Transport::Stdio => {
                let (Some(stdout), Some(stdin)) = (child.stdout.take(), child.stdin.take()) else {
                    return Err(LaunchError::Failed("recorder stdio not captured".into()));
                };
                let _ = &session;
                Ok(RecorderProcess {
                    child: Some(child),
                    reader: Box::pin(stdout),
                    writer: Box::pin(stdin),
                })
            }
            #[cfg(windows)]
            Transport::NamedPipe => {
                let pipe = connect_pipe(&session, &mut child).await?;
                let (r, w) = tokio::io::split(pipe);
                Ok(RecorderProcess {
                    child: Some(child),
                    reader: Box::pin(r),
                    writer: Box::pin(w),
                })
            }
        }
    }
}

/// The recorder logs to stderr; keep its lines in our log file.
async fn forward_logs(stderr: tokio::process::ChildStderr) {
    let mut lines = BufReader::new(stderr).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        tracing::info!(target: "csl_recorder", "{line}");
    }
}

/// The recorder creates the pipe shortly after start; retry until it exists.
#[cfg(windows)]
async fn connect_pipe(
    session: &str,
    child: &mut Child,
) -> Result<tokio::net::windows::named_pipe::NamedPipeClient, LaunchError> {
    use tokio::net::windows::named_pipe::ClientOptions;
    const ERROR_FILE_NOT_FOUND: i32 = 2;
    const ERROR_PIPE_BUSY: i32 = 231;
    let name = format!(r"\\.\pipe\csl-capture-recorder-{session}");
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        match ClientOptions::new().open(&name) {
            Ok(c) => {
                // SEC-205: the pipe must be served by the recorder we started, not by a
                // process that created the name first.
                let server = pipe_peer::server_pid(&c);
                let spawned = child.id();
                if server.is_none() || server != spawned {
                    return Err(LaunchError::Failed(format!(
                        "the recorder pipe is served by process {server:?}, not by the \
                         recorder ({spawned:?})"
                    )));
                }
                return Ok(c);
            }
            Err(e)
                if matches!(
                    e.raw_os_error(),
                    Some(ERROR_FILE_NOT_FOUND | ERROR_PIPE_BUSY)
                ) => {}
            Err(e) => {
                return Err(LaunchError::Failed(format!(
                    "could not open the recorder pipe: {e}"
                )));
            }
        }
        if let Ok(Some(status)) = child.try_wait() {
            let what = "csl-recorder exited during startup";
            return Err(
                match super::supervisor::classify_exit(status.code(), what) {
                    super::supervisor::SessionEnd::Fatal(m) => LaunchError::Missing(m),
                    _ => LaunchError::Failed(format!("{what} ({status})")),
                },
            );
        }
        if tokio::time::Instant::now() > deadline {
            return Err(LaunchError::Failed(
                "csl-recorder did not open its pipe within 10 s".into(),
            ));
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}

/// Windows FFI: who serves a named pipe (SEC-205).
#[cfg(windows)]
mod pipe_peer {
    use std::ffi::c_void;
    use std::os::windows::io::AsRawHandle;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetNamedPipeServerProcessId(pipe: *mut c_void, server_process_id: *mut u32) -> i32;
    }

    /// Process id of the server end of the client pipe `pipe`, if Windows reports one.
    pub fn server_pid(pipe: &impl AsRawHandle) -> Option<u32> {
        let mut pid: u32 = 0;
        // SAFETY: `pipe` owns an open named-pipe client handle for the whole call (borrowed, not
        // closed), and `pid` is a valid, writable `u32` on our stack. The function only reads
        // the handle and writes the id.
        let ok = unsafe { GetNamedPipeServerProcessId(pipe.as_raw_handle(), &mut pid) };
        (ok != 0).then_some(pid)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_placeholder_is_not_a_recorder() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join(EXE_NAME);
        assert!(!is_usable_binary(&p));
        std::fs::write(&p, b"").unwrap();
        assert!(!is_usable_binary(&p));
        std::fs::write(&p, b"MZ").unwrap();
        assert!(is_usable_binary(&p));
    }

    #[test]
    fn session_ids_match_the_recorder_rules() {
        let s = session_id().unwrap();
        assert_eq!(s.len(), 32);
        assert!(
            s.chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        );
        assert_ne!(s, session_id().unwrap());
    }

    #[tokio::test]
    async fn missing_binary_is_reported_as_missing() {
        let l = ProcessLauncher {
            exe: PathBuf::from("/definitely/not/here/csl-recorder"),
            extra_args: vec![],
            transport: Transport::Stdio,
            log_level: None,
            clips_root: std::sync::Mutex::new(None),
        };
        assert!(matches!(l.launch().await, Err(LaunchError::Missing(_))));
    }
}
