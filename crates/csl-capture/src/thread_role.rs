//! Thread scheduling hints for recorder threads.
//!
//! * `Capture` (WGC frame pump, pacing, encoder submission): `THREAD_PRIORITY_ABOVE_NORMAL`
//!   so frame timestamps and encoder feeding are not starved by the game's own threads, but
//!   deliberately **not** `HIGHEST`/time-critical: the game must keep priority over us.
//!   The thread also joins the MMCSS "Capture" task (`AvSetMmThreadCharacteristicsW`) when
//!   available, which keeps it schedulable under heavy load without boosting it above the
//!   game.
//! * `Saver` (snapshot + mux + file write): `THREAD_MODE_BACKGROUND_BEGIN`, which lowers CPU,
//!   I/O and memory priority so saving a clip never competes with the game for disk or CPU.
//! * `Control` (IPC, engine state machine): normal priority.
//!
//! On non-Windows platforms these are no-ops.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThreadRole {
    Capture,
    Saver,
    Control,
}

#[cfg(windows)]
pub fn set_current_thread_role(role: ThreadRole) {
    use windows::Win32::System::Threading::{
        GetCurrentThread, SetThreadPriority, THREAD_MODE_BACKGROUND_BEGIN,
        THREAD_PRIORITY_ABOVE_NORMAL, THREAD_PRIORITY_NORMAL,
    };
    let priority = match role {
        ThreadRole::Capture => THREAD_PRIORITY_ABOVE_NORMAL,
        ThreadRole::Saver => THREAD_MODE_BACKGROUND_BEGIN,
        ThreadRole::Control => THREAD_PRIORITY_NORMAL,
    };
    // SAFETY: GetCurrentThread returns a pseudo-handle valid for the calling thread; it
    // needs no closing. SetThreadPriority only changes scheduling parameters.
    let r = unsafe { SetThreadPriority(GetCurrentThread(), priority) };
    if let Err(e) = r {
        tracing::warn!(?role, error = %e, "SetThreadPriority failed");
    }
    if role == ThreadRole::Capture {
        join_mmcss_capture_task();
    }
}

#[cfg(windows)]
fn join_mmcss_capture_task() {
    use windows::Win32::System::Threading::AvSetMmThreadCharacteristicsW;
    use windows::core::w;
    let mut task_index = 0u32;
    // SAFETY: the task name is a valid NUL-terminated wide string literal and `task_index`
    // is a valid out pointer. The returned handle is intentionally never reverted: the
    // capture thread keeps the characteristics until it exits, at which point the system
    // releases them.
    let r = unsafe { AvSetMmThreadCharacteristicsW(w!("Capture"), &mut task_index) };
    if let Err(e) = r {
        tracing::debug!(error = %e, "MMCSS Capture task unavailable");
    }
}

#[cfg(not(windows))]
pub fn set_current_thread_role(role: ThreadRole) {
    let _ = role;
}
