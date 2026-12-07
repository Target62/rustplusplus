//! Named-pipe transport for the recorder protocol.
//!
//! The pipe `\\.\pipe\csl-capture-recorder-<session>` is created with a protected DACL
//! granting only read/write to the current user's SID (`D:P(A;;GRGW;;;<SID>)`: no
//! `WRITE_DAC`/`WRITE_OWNER`/`DELETE`, nothing for other users, SYSTEM or administrators),
//! rejects remote clients and allows exactly one instance (`FILE_FLAG_FIRST_PIPE_INSTANCE`,
//! so a squatter that created the name first makes startup fail instead of intercepting the
//! session).
//!
//! SEC-205: the DACL cannot tell the desktop app from any other process of the same user, so
//! after each connect the client is identified (PID, session, creation time) and checked
//! against the supervisor ([`crate::peer`]). A refused client is disconnected and the pipe
//! listens again, at most [`MAX_REJECTED_CLIENTS`] times. The only process handle opened is
//! `PROCESS_QUERY_LIMITED_INFORMATION` on that client, to read its creation time.
//!
//! The handle is opened for overlapped I/O: a pending read on the reader thread would
//! otherwise serialise with writes from the event thread on the same synchronous handle.

use crate::peer::{self, ExpectedPeer, MAX_REJECTED_CLIENTS, PeerFacts, PeerRejected};
use std::io;
use std::sync::Arc;
use windows::Win32::Foundation::{
    CloseHandle, ERROR_BROKEN_PIPE, ERROR_IO_PENDING, ERROR_NO_DATA, ERROR_PIPE_CONNECTED,
    ERROR_PIPE_NOT_CONNECTED, FILETIME, HANDLE, HLOCAL, LocalFree,
};
use windows::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows::Win32::Security::{
    GetTokenInformation, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER,
    TokenUser,
};
use windows::Win32::Storage::FileSystem::{
    FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, PIPE_ACCESS_DUPLEX, ReadFile, WriteFile,
};
use windows::Win32::System::IO::{GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, GetNamedPipeClientProcessId,
    GetNamedPipeClientSessionId, GetNamedPipeServerSessionId, PIPE_READMODE_BYTE,
    PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
};
use windows::Win32::System::Threading::{
    CreateEventW, GetCurrentProcess, GetCurrentProcessId, GetProcessTimes, OpenProcess,
    OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::core::{HRESULT, HSTRING, PWSTR};

const PIPE_BUFFER: u32 = 64 * 1024;

/// The pipe name for a session id. Only `[A-Za-z0-9_-]` (max 64) is accepted so the id
/// cannot escape the `csl-capture-recorder-` namespace.
pub fn pipe_name(session: &str) -> io::Result<String> {
    if session.is_empty()
        || session.len() > 64
        || !session
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "session id must be 1-64 characters of [A-Za-z0-9_-]",
        ));
    }
    Ok(format!(r"\\.\pipe\csl-capture-recorder-{session}"))
}

fn last_error(what: &str, e: windows::core::Error) -> io::Error {
    io::Error::other(format!("{what}: {e}"))
}

fn is_win32(e: &windows::core::Error, code: windows::Win32::Foundation::WIN32_ERROR) -> bool {
    e.code() == HRESULT::from_win32(code.0)
}

/// Owned kernel handle closed on drop.
struct OwnedHandle(HANDLE);

// SAFETY: kernel handles may be used from any thread; overlapped operations on the pipe use
// a separate OVERLAPPED + event per direction, so concurrent read and write are allowed.
unsafe impl Send for OwnedHandle {}
// SAFETY: see above; the handle value itself is immutable.
unsafe impl Sync for OwnedHandle {}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        // SAFETY: the handle was created by this module and is closed exactly once.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// String SID of the user running this process, e.g. `S-1-5-21-…`.
pub fn current_user_sid() -> io::Result<String> {
    let mut token = HANDLE::default();
    // SAFETY: GetCurrentProcess returns a pseudo handle; `token` receives a new handle that
    // is wrapped in OwnedHandle and closed.
    unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) }
        .map_err(|e| last_error("OpenProcessToken", e))?;
    let token = OwnedHandle(token);
    let mut needed = 0u32;
    // SAFETY: size query with no buffer; expected to fail with ERROR_INSUFFICIENT_BUFFER.
    let _ = unsafe { GetTokenInformation(token.0, TokenUser, None, 0, &mut needed) };
    if needed == 0 {
        return Err(io::Error::other("GetTokenInformation size query failed"));
    }
    // u64 storage keeps the TOKEN_USER (pointer-aligned) correctly aligned.
    let mut buf = vec![0u64; (needed as usize).div_ceil(8)];
    // SAFETY: `buf` is writable for at least `needed` bytes.
    unsafe {
        GetTokenInformation(
            token.0,
            TokenUser,
            Some(buf.as_mut_ptr().cast()),
            needed,
            &mut needed,
        )
    }
    .map_err(|e| last_error("GetTokenInformation", e))?;
    // SAFETY: on success the buffer starts with a TOKEN_USER whose SID points into `buf`.
    let user = unsafe { &*(buf.as_ptr() as *const TOKEN_USER) };
    let mut s = PWSTR::null();
    // SAFETY: valid SID; on success `s` is a LocalAlloc'd string freed below.
    unsafe { ConvertSidToStringSidW(user.User.Sid, &mut s) }
        .map_err(|e| last_error("ConvertSidToStringSidW", e))?;
    // SAFETY: `s` is a valid NUL-terminated wide string.
    let sid = unsafe { s.to_string() }.map_err(|e| io::Error::other(e.to_string()));
    // SAFETY: frees the buffer allocated by ConvertSidToStringSidW exactly once.
    unsafe { LocalFree(Some(HLOCAL(s.0.cast()))) };
    sid
}

/// SDDL granting GENERIC_READ | GENERIC_WRITE (what a client opening the pipe for duplex I/O
/// asks for) to `sid` only; protected so no ACEs are inherited. With one pipe instance the
/// `FILE_CREATE_PIPE_INSTANCE` right inside GENERIC_WRITE grants nothing extra.
pub fn pipe_sddl(sid: &str) -> String {
    format!("D:P(A;;GRGW;;;{sid})")
}

fn filetime_ticks(t: FILETIME) -> u64 {
    (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime)
}

/// Creation time of `process` (FILETIME ticks).
fn creation_time(process: HANDLE) -> io::Result<u64> {
    let mut created = FILETIME::default();
    let (mut exited, mut kernel, mut user) = (created, created, created);
    // SAFETY: `process` is a valid handle with at least PROCESS_QUERY_LIMITED_INFORMATION;
    // the four out-pointers are locals.
    unsafe { GetProcessTimes(process, &mut created, &mut exited, &mut kernel, &mut user) }
        .map_err(|e| last_error("GetProcessTimes", e))?;
    Ok(filetime_ticks(created))
}

/// The PID of the process that started this one (Toolhelp snapshot, no handles), used as the
/// expected pipe client when `--parent-pid` is not given.
pub fn parent_pid() -> io::Result<u32> {
    // SAFETY: no preconditions.
    let me = unsafe { GetCurrentProcessId() };
    csl_audio::win::process::snapshot()
        .map_err(|e| io::Error::other(e.to_string()))?
        .into_iter()
        .find(|p| p.pid == me)
        .map(|p| p.parent_pid)
        .filter(|&p| p != 0)
        .ok_or_else(|| io::Error::other("own process missing from the process snapshot"))
}

/// What the recorder expects of its client: `supervisor_pid`, in this session, created no
/// later than this process.
fn expected_peer(pipe: HANDLE, supervisor_pid: u32) -> io::Result<ExpectedPeer> {
    let mut session = 0u32;
    // SAFETY: `pipe` is our server handle; `session` is a local out-parameter.
    unsafe { GetNamedPipeServerSessionId(pipe, &mut session) }
        .map_err(|e| last_error("GetNamedPipeServerSessionId", e))?;
    // SAFETY: GetCurrentProcess returns a pseudo handle that needs no closing.
    let created_not_after = creation_time(unsafe { GetCurrentProcess() })?;
    Ok(ExpectedPeer {
        pid: supervisor_pid,
        session,
        created_not_after,
    })
}

/// Identify the connected client of `pipe`. Anything unreadable fails closed.
fn peer_facts(pipe: HANDLE) -> Result<PeerFacts, PeerRejected> {
    let unidentified =
        |what: &str, e: windows::core::Error| PeerRejected::Unidentified(format!("{what}: {e}"));
    let (mut pid, mut session) = (0u32, 0u32);
    // SAFETY: `pipe` is a connected server handle; the out-parameters are locals.
    unsafe { GetNamedPipeClientProcessId(pipe, &mut pid) }
        .map_err(|e| unidentified("GetNamedPipeClientProcessId", e))?;
    // SAFETY: as above.
    unsafe { GetNamedPipeClientSessionId(pipe, &mut session) }
        .map_err(|e| unidentified("GetNamedPipeClientSessionId", e))?;
    // SAFETY: least-privileged query right on the client (the desktop app, never the game);
    // the handle is owned and closed by OwnedHandle.
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }
        .map(OwnedHandle)
        .map_err(|e| unidentified("OpenProcess", e))?;
    let created =
        creation_time(process.0).map_err(|e| PeerRejected::Unidentified(e.to_string()))?;
    Ok(PeerFacts {
        pid,
        session,
        created,
    })
}

/// A connected recorder pipe. Clone the halves with [`Pipe::split`].
pub struct Pipe {
    handle: Arc<OwnedHandle>,
}

impl Pipe {
    /// Create the pipe and wait for the supervisor (`supervisor_pid`) to connect; other
    /// clients are refused (SEC-205, see the module docs).
    pub fn listen(session: &str, supervisor_pid: u32) -> io::Result<Self> {
        let name = pipe_name(session)?;
        let sddl = HSTRING::from(pipe_sddl(&current_user_sid()?));
        let mut sd = PSECURITY_DESCRIPTOR::default();
        // SAFETY: valid SDDL string; `sd` receives a LocalAlloc'd descriptor freed below.
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                &sddl,
                SDDL_REVISION_1,
                &mut sd,
                None,
            )
        }
        .map_err(|e| last_error("ConvertStringSecurityDescriptorToSecurityDescriptorW", e))?;
        let sa = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd.0,
            bInheritHandle: false.into(),
        };
        // SAFETY: all pointers are valid for the call; the security descriptor is copied
        // into the pipe object by the kernel.
        let handle = unsafe {
            CreateNamedPipeW(
                &HSTRING::from(name.as_str()),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED | FILE_FLAG_FIRST_PIPE_INSTANCE,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                1,
                PIPE_BUFFER,
                PIPE_BUFFER,
                0,
                Some(&sa),
            )
        };
        // SAFETY: frees the descriptor allocated above exactly once.
        unsafe { LocalFree(Some(HLOCAL(sd.0))) };
        if handle.is_invalid() {
            return Err(io::Error::last_os_error());
        }
        let handle = Arc::new(OwnedHandle(handle));
        let expected = expected_peer(handle.0, supervisor_pid)?;
        let ev = Event::new()?;
        let mut rejected = 0u32;
        loop {
            connect(handle.0, &ev)?;
            match peer_facts(handle.0).and_then(|f| peer::verify(&f, &expected).map(|()| f)) {
                Ok(f) => {
                    tracing::info!(pipe = %name, client_pid = f.pid, "supervisor connected");
                    return Ok(Self { handle });
                }
                Err(why) => {
                    rejected += 1;
                    tracing::warn!(pipe = %name, %why, rejected, "pipe client refused");
                    // SAFETY: drops the refused client; the instance can then listen again.
                    let _ = unsafe { DisconnectNamedPipe(handle.0) };
                    if rejected >= MAX_REJECTED_CLIENTS {
                        return Err(io::Error::new(
                            io::ErrorKind::PermissionDenied,
                            format!("refused {rejected} pipe clients; last: {why}"),
                        ));
                    }
                }
            }
        }
    }

    pub fn split(&self) -> io::Result<(PipeReader, PipeWriter)> {
        Ok((
            PipeReader {
                handle: self.handle.clone(),
                event: Event::new()?,
            },
            PipeWriter {
                handle: self.handle.clone(),
                event: Event::new()?,
            },
        ))
    }
}

impl Drop for Pipe {
    fn drop(&mut self) {
        // SAFETY: flushes the connection state; harmless if already disconnected.
        let _ = unsafe { DisconnectNamedPipe(self.handle.0) };
    }
}

/// Wait for a client to connect to `pipe`.
fn connect(pipe: HANDLE, ev: &Event) -> io::Result<()> {
    let mut ov = OVERLAPPED {
        hEvent: ev.0.0,
        ..Default::default()
    };
    // SAFETY: `ov` and its event outlive the operation: on ERROR_IO_PENDING we block in
    // GetOverlappedResult until it completes.
    match unsafe { ConnectNamedPipe(pipe, Some(&mut ov)) } {
        Ok(()) => Ok(()),
        Err(e) if is_win32(&e, ERROR_PIPE_CONNECTED) => Ok(()),
        Err(e) if is_win32(&e, ERROR_IO_PENDING) => {
            let mut n = 0u32;
            // SAFETY: waits for the pending connect on the same OVERLAPPED.
            unsafe { GetOverlappedResult(pipe, &ov, &mut n, true) }
                .map_err(|e| last_error("ConnectNamedPipe", e))
        }
        Err(e) => Err(last_error("ConnectNamedPipe", e)),
    }
}

/// Manual-reset event used for one direction of overlapped I/O.
struct Event(OwnedHandle);

impl Event {
    fn new() -> io::Result<Self> {
        // SAFETY: unnamed manual-reset event with default security.
        let h = unsafe { CreateEventW(None, true, false, None) }
            .map_err(|e| last_error("CreateEventW", e))?;
        Ok(Self(OwnedHandle(h)))
    }
}

fn overlapped_io(
    handle: HANDLE,
    event: &Event,
    op: impl FnOnce(*mut OVERLAPPED) -> windows::core::Result<()>,
) -> io::Result<usize> {
    let mut ov = OVERLAPPED {
        hEvent: event.0.0,
        ..Default::default()
    };
    let started = op(&mut ov);
    let mut n = 0u32;
    let r = match started {
        // SAFETY: the operation completed synchronously or is pending on `ov`, which lives
        // until GetOverlappedResult(wait = true) returns.
        Ok(()) => unsafe { GetOverlappedResult(handle, &ov, &mut n, true) },
        Err(e) if is_win32(&e, ERROR_IO_PENDING) => {
            // SAFETY: as above.
            unsafe { GetOverlappedResult(handle, &ov, &mut n, true) }
        }
        Err(e) => Err(e),
    };
    match r {
        Ok(()) => Ok(n as usize),
        Err(e)
            if is_win32(&e, ERROR_BROKEN_PIPE)
                || is_win32(&e, ERROR_PIPE_NOT_CONNECTED)
                || is_win32(&e, ERROR_NO_DATA) =>
        {
            Err(io::Error::new(io::ErrorKind::BrokenPipe, e.to_string()))
        }
        Err(e) => Err(io::Error::other(e.to_string())),
    }
}

pub struct PipeReader {
    handle: Arc<OwnedHandle>,
    event: Event,
}

impl io::Read for PipeReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let len = buf.len().min(u32::MAX as usize);
        let h = self.handle.0;
        match overlapped_io(h, &self.event, |ov| {
            // SAFETY: `buf` stays borrowed until the overlapped operation has completed.
            unsafe { ReadFile(h, Some(&mut buf[..len]), None, Some(ov)) }
        }) {
            // A closed client is end of stream for the framing layer.
            Err(e) if e.kind() == io::ErrorKind::BrokenPipe => Ok(0),
            other => other,
        }
    }
}

pub struct PipeWriter {
    handle: Arc<OwnedHandle>,
    event: Event,
}

impl io::Write for PipeWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let len = buf.len().min(u32::MAX as usize);
        let h = self.handle.0;
        overlapped_io(h, &self.event, |ov| {
            // SAFETY: `buf` stays borrowed until the overlapped operation has completed.
            unsafe { WriteFile(h, Some(&buf[..len]), None, Some(ov)) }
        })
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_sddl() {
        assert_eq!(
            pipe_name("abc-1_2").ok().as_deref(),
            Some(r"\\.\pipe\csl-capture-recorder-abc-1_2")
        );
        assert!(pipe_name("").is_err());
        assert!(pipe_name(r"..\evil").is_err());
        assert!(pipe_name(&"a".repeat(65)).is_err());
        assert_eq!(pipe_sddl("S-1-5-21-1"), "D:P(A;;GRGW;;;S-1-5-21-1)");
        assert_eq!(
            filetime_ticks(FILETIME {
                dwLowDateTime: 2,
                dwHighDateTime: 1
            }),
            (1 << 32) | 2
        );
    }
}
