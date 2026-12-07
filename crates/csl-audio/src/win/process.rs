//! Process enumeration (Toolhelp32) and exit detection for process-loopback targets, without
//! opening any handle to them (SEC-019).

use super::{OwnedHandle, win_err};
use crate::error::Result;
use crate::procs::ProcessEntry;
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};

/// Snapshot of all running processes.
pub fn snapshot() -> Result<Vec<ProcessEntry>> {
    // SAFETY: Toolhelp snapshot of all processes; the handle is owned and closed by
    // `OwnedHandle`.
    let snap = OwnedHandle(
        unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }
            .map_err(win_err("CreateToolhelp32Snapshot"))?,
    );
    let mut entry = PROCESSENTRY32W {
        dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    let mut out = Vec::new();
    // SAFETY: `entry` is a properly sized PROCESSENTRY32W (dwSize set) owned by this frame.
    let mut ok = unsafe { Process32FirstW(snap.0, &mut entry) }.is_ok();
    while ok {
        let len = entry
            .szExeFile
            .iter()
            .position(|c| *c == 0)
            .unwrap_or(entry.szExeFile.len());
        out.push(ProcessEntry {
            pid: entry.th32ProcessID,
            parent_pid: entry.th32ParentProcessID,
            exe_name: String::from_utf16_lossy(&entry.szExeFile[..len]),
        });
        // SAFETY: as above.
        ok = unsafe { Process32NextW(snap.0, &mut entry) }.is_ok();
    }
    Ok(out)
}

/// The process-loopback target being captured (SEC-019).
///
/// Deliberately **not** a process handle: the recorder never opens the game (an EAC-protected
/// process) or the voice app. Exit and replacement are detected by comparing this PID with a
/// fresh Toolhelp snapshot (`CreateToolhelp32Snapshot` needs no access to the target), and
/// WASAPI process loopback itself is activated by PID through the audio service.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TargetWatch {
    pub pid: u32,
}
