//! Locating the capture target: the game's main window by executable name, or a monitor.
//!
//! Only public window-manager APIs are used (EnumWindows, process image name queries with
//! `PROCESS_QUERY_LIMITED_INFORMATION`); the game process is never opened for reading or
//! modified.

use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, RECT};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO,
};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GW_OWNER, GWL_EXSTYLE, GetClientRect, GetWindow, GetWindowLongW,
    GetWindowThreadProcessId, IsIconic, IsWindowVisible, MONITORINFOF_PRIMARY, WS_EX_TOOLWINDOW,
};
use windows::core::{BOOL, PWSTR};

/// A candidate top-level window.
#[derive(Debug, Clone, Copy)]
pub struct FoundWindow {
    pub hwnd: HWND,
    pub pid: u32,
    pub width: u32,
    pub height: u32,
}

/// Executable file name (e.g. `RustClient.exe`) of a process, if it can be queried.
pub fn process_exe_name(pid: u32) -> Option<String> {
    // SAFETY: OpenProcess with the least privileged query right; the handle is closed below.
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
    let mut buf = [0u16; 1024];
    let mut len = buf.len() as u32;
    // SAFETY: `buf` is writable for `len` u16s; `len` is updated to the written length.
    let r = unsafe {
        QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
    };
    // SAFETY: `handle` was returned by OpenProcess above and is closed exactly once.
    let _ = unsafe { CloseHandle(handle) };
    r.ok()?;
    let path = String::from_utf16_lossy(&buf[..len as usize]);
    path.rsplit(['\\', '/']).next().map(str::to_owned)
}

struct EnumState<'a> {
    exe_name: &'a str,
    best: Option<FoundWindow>,
}

unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    // SAFETY: `lparam` is the address of the `EnumState` owned by `find_game_window`, which
    // outlives the synchronous EnumWindows call.
    let state = unsafe { &mut *(lparam.0 as *mut EnumState<'_>) };
    // SAFETY: plain window queries on a handle provided by EnumWindows.
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
            return BOOL(1);
        }
        // Owned windows (dialogs, popups) and tool windows are never the main game window.
        if GetWindow(hwnd, GW_OWNER).is_ok_and(|o| !o.is_invalid()) {
            return BOOL(1);
        }
        if (GetWindowLongW(hwnd, GWL_EXSTYLE) as u32) & WS_EX_TOOLWINDOW.0 != 0 {
            return BOOL(1);
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 {
            return BOOL(1);
        }
        let mut rect = RECT::default();
        if GetClientRect(hwnd, &mut rect).is_err() {
            return BOOL(1);
        }
        let (w, h) = (
            (rect.right - rect.left).max(0) as u32,
            (rect.bottom - rect.top).max(0) as u32,
        );
        if w < 64 || h < 64 {
            return BOOL(1);
        }
        let area = u64::from(w) * u64::from(h);
        if state
            .best
            .is_some_and(|b| u64::from(b.width) * u64::from(b.height) >= area)
        {
            return BOOL(1);
        }
        if process_exe_name(pid).is_some_and(|n| n.eq_ignore_ascii_case(state.exe_name)) {
            state.best = Some(FoundWindow {
                hwnd,
                pid,
                width: w,
                height: h,
            });
        }
    }
    BOOL(1)
}

/// The largest visible, unowned, non-minimised top-level window of a process named
/// `exe_name` (case-insensitive).
pub fn find_game_window(exe_name: &str) -> Option<FoundWindow> {
    let mut state = EnumState {
        exe_name,
        best: None,
    };
    // SAFETY: `enum_proc` matches WNDENUMPROC and only dereferences `lparam` as the
    // `EnumState` passed here, which lives until EnumWindows returns.
    let _ = unsafe { EnumWindows(Some(enum_proc), LPARAM(&mut state as *mut _ as isize)) };
    state.best
}

unsafe extern "system" fn monitor_proc(
    hmon: HMONITOR,
    _hdc: HDC,
    _rect: *mut RECT,
    lparam: LPARAM,
) -> BOOL {
    // SAFETY: `lparam` is the address of the Vec owned by `monitors`, alive for the call.
    let list = unsafe { &mut *(lparam.0 as *mut Vec<(HMONITOR, bool, u32, u32)>) };
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: `info` is a properly sized MONITORINFO with cbSize set.
    if unsafe { GetMonitorInfoW(hmon, &mut info) }.as_bool() {
        let r = info.rcMonitor;
        list.push((
            hmon,
            info.dwFlags & MONITORINFOF_PRIMARY != 0,
            (r.right - r.left).max(0) as u32,
            (r.bottom - r.top).max(0) as u32,
        ));
    }
    BOOL(1)
}

/// Monitors with the primary first: `(handle, width, height)`.
pub fn monitors() -> Vec<(HMONITOR, u32, u32)> {
    let mut list: Vec<(HMONITOR, bool, u32, u32)> = Vec::new();
    // SAFETY: `monitor_proc` matches MONITORENUMPROC and only uses `lparam` as `list`.
    let _ = unsafe {
        EnumDisplayMonitors(
            None,
            None,
            Some(monitor_proc),
            LPARAM(&mut list as *mut _ as isize),
        )
    };
    list.sort_by_key(|&(_, primary, _, _)| !primary);
    list.into_iter().map(|(h, _, w, hh)| (h, w, hh)).collect()
}
