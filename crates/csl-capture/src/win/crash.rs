//! Native crash minidumps for `csl-recorder` (F-13c; see [`crate::crash`]).
//!
//! `SetUnhandledExceptionFilter` installs [`filter`]. The filter does as little as possible on
//! the crashing thread (whose stack may be exhausted and whose heap may be corrupt): it stores
//! the exception pointers, wakes a dumper thread started at install time, waits for it, then
//! terminates the process with the exception code. Terminating from the filter (instead of
//! returning `EXCEPTION_EXECUTE_HANDLER`) avoids unwinding a foreign SEH exception through Rust
//! frames. The dump path is computed at install time; nothing in the crash path allocates
//! except inside dbghelp.
//!
//! Dump contents: `MiniDumpWithThreadInfo | MiniDumpWithIndirectlyReferencedMemory` (thread
//! stacks, memory referenced from them, thread times), never full process memory.
//!
//! Not covered (the in-process approach cannot see them): `__fastfail` / `abort()` (Rust's
//! `process::abort`, stack-cookie failures) and crashes while a debugger is attached. Windows
//! Error Reporting LocalDumps (docs/release/crash-reporting.md, option A) covers those.

use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, Ordering};
use windows::Win32::Foundation::{CloseHandle, GENERIC_WRITE, HANDLE, WAIT_OBJECT_0};
use windows::Win32::Storage::FileSystem::{
    CREATE_ALWAYS, CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_NONE,
};
use windows::Win32::System::Diagnostics::Debug::{
    EXCEPTION_CONTINUE_SEARCH, EXCEPTION_POINTERS, MINIDUMP_EXCEPTION_INFORMATION, MINIDUMP_TYPE,
    MiniDumpWithIndirectlyReferencedMemory, MiniDumpWithThreadInfo, MiniDumpWriteDump,
    SetUnhandledExceptionFilter,
};
use windows::Win32::System::Threading::{
    CreateEventW, GetCurrentProcess, GetCurrentProcessId, GetCurrentThreadId, INFINITE, SetEvent,
    TerminateProcess, WaitForSingleObject,
};
use windows::core::PCWSTR;

/// Exit code when the exception record is unreadable.
const UNKNOWN_CRASH: u32 = 0xE000_0001;
/// How long the crashing thread waits for the dump.
const DUMP_TIMEOUT_MS: u32 = 30_000;

/// Everything the crash path needs, prepared at install time.
struct Prepared {
    /// NUL-terminated UTF-16 path of the dump file.
    path: Vec<u16>,
    /// Signalled by the filter: write the dump now.
    crash: Event,
    /// Signalled by the dumper thread when the dump is written (or failed).
    done: Event,
}

/// An event handle that lives for the rest of the process.
struct Event(HANDLE);
// SAFETY: a Win32 event handle is a process-wide kernel object reference; signalling and
// waiting on it from any thread is the purpose of an event.
unsafe impl Send for Event {}
// SAFETY: as above; the handle value is never mutated.
unsafe impl Sync for Event {}

static PREPARED: OnceLock<Prepared> = OnceLock::new();
static EXCEPTION: AtomicPtr<EXCEPTION_POINTERS> = AtomicPtr::new(std::ptr::null_mut());
static THREAD_ID: AtomicU32 = AtomicU32::new(0);
static ENTERED: AtomicBool = AtomicBool::new(false);

/// Install the unhandled-exception filter writing `dir\crash-<start_ms>-<pid>.dmp`.
pub fn install(dir: &Path) {
    let start_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    let file = dir.join(format!("crash-{start_ms}-{}.dmp", std::process::id()));
    let mut path: Vec<u16> = file.as_os_str().encode_wide().collect();
    path.push(0);
    // SAFETY: plain event creation without security attributes or a name.
    let events = unsafe {
        (
            CreateEventW(None, true, false, PCWSTR::null()),
            CreateEventW(None, true, false, PCWSTR::null()),
        )
    };
    let (Ok(crash), Ok(done)) = events else {
        tracing::warn!("crash handler not installed: CreateEventW failed");
        return;
    };
    if PREPARED
        .set(Prepared {
            path,
            crash: Event(crash),
            done: Event(done),
        })
        .is_err()
    {
        return; // already installed
    }
    let dumper = std::thread::Builder::new()
        .name("csl-crash-dumper".into())
        .spawn(|| {
            let Some(p) = PREPARED.get() else { return };
            // SAFETY: waits on an event handle owned by `PREPARED` for the process lifetime.
            if unsafe { WaitForSingleObject(p.crash.0, INFINITE) } == WAIT_OBJECT_0 {
                write_dump(p);
                // SAFETY: as above.
                let _ = unsafe { SetEvent(p.done.0) };
            }
        });
    if let Err(e) = dumper {
        tracing::warn!(error = %e, "crash handler not installed: dumper thread");
        return;
    }
    // SAFETY: `filter` has the required signature and only touches statics prepared above.
    unsafe { SetUnhandledExceptionFilter(Some(filter)) };
    tracing::info!(dump = %file.display(), "native crash handler installed");
}

/// The top-level exception filter (runs on the crashing thread).
///
/// # Safety
/// Called by the OS with a valid `EXCEPTION_POINTERS` for the duration of the call.
unsafe extern "system" fn filter(info: *const EXCEPTION_POINTERS) -> i32 {
    if ENTERED.swap(true, Ordering::SeqCst) {
        // A second thread crashing while the first is dumping: wait to be terminated.
        if let Some(p) = PREPARED.get() {
            // SAFETY: event handle valid for the process lifetime.
            unsafe { WaitForSingleObject(p.done.0, DUMP_TIMEOUT_MS) };
        }
        return EXCEPTION_CONTINUE_SEARCH;
    }
    let code = if info.is_null() {
        UNKNOWN_CRASH
    } else {
        // SAFETY: the OS passes valid pointers for the duration of the filter call.
        let record = unsafe { (*info).ExceptionRecord };
        if record.is_null() {
            UNKNOWN_CRASH
        } else {
            // SAFETY: as above.
            unsafe { (*record).ExceptionCode.0 as u32 }
        }
    };
    EXCEPTION.store(info as *mut _, Ordering::SeqCst);
    // SAFETY: no preconditions.
    THREAD_ID.store(unsafe { GetCurrentThreadId() }, Ordering::SeqCst);
    if let Some(p) = PREPARED.get() {
        // SAFETY: event handles valid for the process lifetime.
        unsafe {
            if SetEvent(p.crash.0).is_ok() {
                WaitForSingleObject(p.done.0, DUMP_TIMEOUT_MS);
            } else {
                write_dump(p);
            }
        }
    }
    // Exit with the exception code so the supervisor sees a native crash (`0xC…`).
    // SAFETY: terminating the current process is always permitted.
    let _ = unsafe { TerminateProcess(GetCurrentProcess(), code) };
    EXCEPTION_CONTINUE_SEARCH
}

fn write_dump(p: &Prepared) {
    // SAFETY: `p.path` is NUL-terminated and outlives the call.
    let file = unsafe {
        CreateFileW(
            PCWSTR(p.path.as_ptr()),
            GENERIC_WRITE.0,
            FILE_SHARE_NONE,
            None,
            CREATE_ALWAYS,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )
    };
    let Ok(file) = file else { return };
    let info = MINIDUMP_EXCEPTION_INFORMATION {
        ThreadId: THREAD_ID.load(Ordering::SeqCst),
        ExceptionPointers: EXCEPTION.load(Ordering::SeqCst),
        ClientPointers: false.into(),
    };
    let kind = MINIDUMP_TYPE(MiniDumpWithThreadInfo.0 | MiniDumpWithIndirectlyReferencedMemory.0);
    // SAFETY: `file` is a fresh writable handle; `info` points to the crashing thread's
    // exception record (same process, so ClientPointers = FALSE) and lives on this stack.
    unsafe {
        let _ = MiniDumpWriteDump(
            GetCurrentProcess(),
            GetCurrentProcessId(),
            file,
            kind,
            (!info.ExceptionPointers.is_null()).then_some(&info as *const _),
            None,
            None,
        );
        let _ = CloseHandle(file);
    }
}

/// `(major, minor, build)` from `RtlGetVersion` (not subject to the compatibility shims of
/// `GetVersionEx`).
pub fn os_version() -> Option<(u32, u32, u32)> {
    use windows::Wdk::System::SystemServices::RtlGetVersion;
    use windows::Win32::System::SystemInformation::OSVERSIONINFOW;
    let mut v = OSVERSIONINFOW {
        dwOSVersionInfoSize: std::mem::size_of::<OSVERSIONINFOW>() as u32,
        ..Default::default()
    };
    // SAFETY: `v` is a properly sized, writable OSVERSIONINFOW.
    unsafe { RtlGetVersion(&mut v) }.is_ok().then_some((
        v.dwMajorVersion,
        v.dwMinorVersion,
        v.dwBuildNumber,
    ))
}

/// DEV ONLY (`--dev-crash native`): raise an unhandled access-violation exception so the
/// minidump path can be tested end to end.
#[cfg(feature = "dev-synthetic")]
pub fn raise_test_exception() -> ! {
    use windows::Win32::System::Diagnostics::Debug::RaiseException;
    const STATUS_ACCESS_VIOLATION: u32 = 0xC000_0005;
    // SAFETY: raising a software exception; the unhandled-exception filter terminates the
    // process, so control never returns here.
    unsafe { RaiseException(STATUS_ACCESS_VIOLATION, 0, None) };
    std::process::exit(crate::crash::exit_code::FAILURE)
}

#[cfg(test)]
mod tests {
    #[test]
    fn os_version_is_known() {
        let v = super::os_version();
        assert!(
            v.is_some_and(|(major, _, build)| major >= 10 && build > 0),
            "{v:?}"
        );
    }
}
