//! Process enumeration (Toolhelp32) and exit detection for process-loopback targets.

use super::{OwnedHandle, win_err};
use crate::error::Result;
use crate::procs::ProcessEntry;
use windows::Win32::Foundation::WAIT_OBJECT_0;
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject};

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

/// A handle that can tell whether a process has exited.
pub struct ProcessWatch {
    pub pid: u32,
    handle: Option<OwnedHandle>,
}

impl ProcessWatch {
    pub fn open(pid: u32) -> Self {
        // SAFETY: requests only SYNCHRONIZE access; failure (e.g. protected process) is
        // tolerated and simply disables exit detection.
        let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, pid) }
            .ok()
            .map(OwnedHandle);
        Self { pid, handle }
    }

    pub fn has_exited(&self) -> bool {
        match &self.handle {
            // SAFETY: valid process handle with SYNCHRONIZE access; zero timeout poll.
            Some(h) => (unsafe { WaitForSingleObject(h.0, 0) }) == WAIT_OBJECT_0,
            None => false,
        }
    }
}
