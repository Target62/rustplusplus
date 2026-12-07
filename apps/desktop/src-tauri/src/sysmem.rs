//! Installed physical memory, for the replay memory-limit check in Settings (review T77-11).
//!
//! Read-only OS query about this PC; it never touches another process. Windows uses
//! `GlobalMemoryStatusEx` (kernel32, no new crate). Linux dev builds read `MemTotal` from
//! `/proc/meminfo`. Elsewhere the size is unknown and the UI skips the check.

/// Total physical memory in bytes, or `None` when the OS does not report it.
pub fn total_physical_memory() -> Option<u64> {
    #[cfg(windows)]
    {
        win::total_phys()
    }
    #[cfg(target_os = "linux")]
    {
        std::fs::read_to_string("/proc/meminfo")
            .ok()
            .and_then(|s| parse_meminfo_total(&s))
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        None
    }
}

/// `MemTotal:  16303364 kB` → bytes. `None` if the line is missing, malformed or zero.
#[cfg_attr(not(any(test, target_os = "linux")), allow(dead_code))]
fn parse_meminfo_total(meminfo: &str) -> Option<u64> {
    let rest = meminfo
        .lines()
        .find_map(|l| l.strip_prefix("MemTotal:"))?
        .trim();
    let kib = rest.strip_suffix("kB").unwrap_or(rest).trim();
    kib.parse::<u64>()
        .ok()
        .filter(|&k| k > 0)
        .and_then(|k| k.checked_mul(1024))
}

/// Windows FFI: physical memory size.
#[cfg(windows)]
mod win {
    /// `MEMORYSTATUSEX` (sysinfoapi.h).
    #[repr(C)]
    struct MemoryStatusEx {
        dw_length: u32,
        dw_memory_load: u32,
        ull_total_phys: u64,
        ull_avail_phys: u64,
        ull_total_page_file: u64,
        ull_avail_page_file: u64,
        ull_total_virtual: u64,
        ull_avail_virtual: u64,
        ull_avail_extended_virtual: u64,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GlobalMemoryStatusEx(buffer: *mut MemoryStatusEx) -> i32;
    }

    pub fn total_phys() -> Option<u64> {
        let mut status = MemoryStatusEx {
            // INVARIANT: the struct is 64 bytes, which fits in u32.
            dw_length: std::mem::size_of::<MemoryStatusEx>() as u32,
            dw_memory_load: 0,
            ull_total_phys: 0,
            ull_avail_phys: 0,
            ull_total_page_file: 0,
            ull_avail_page_file: 0,
            ull_total_virtual: 0,
            ull_avail_virtual: 0,
            ull_avail_extended_virtual: 0,
        };
        // SAFETY: `status` is a valid, writable `MEMORYSTATUSEX` on our stack with `dwLength`
        // set to its size, as the API requires. The call only writes into it.
        let ok = unsafe { GlobalMemoryStatusEx(&mut status) };
        (ok != 0 && status.ull_total_phys > 0).then_some(status.ull_total_phys)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_memtotal_in_kib() {
        let s = "MemTotal:       16303364 kB\nMemFree:         1234 kB\n";
        assert_eq!(parse_meminfo_total(s), Some(16_303_364 * 1024));
        let later = "MemFree:  1 kB\nMemTotal: 8 kB\n";
        assert_eq!(parse_meminfo_total(later), Some(8 * 1024));
    }

    #[test]
    fn rejects_missing_zero_or_garbage() {
        assert_eq!(parse_meminfo_total(""), None);
        assert_eq!(parse_meminfo_total("MemFree: 12 kB\n"), None);
        assert_eq!(parse_meminfo_total("MemTotal: 0 kB\n"), None);
        assert_eq!(parse_meminfo_total("MemTotal: lots kB\n"), None);
        assert_eq!(
            parse_meminfo_total("MemTotal: 99999999999999999999 kB\n"),
            None
        );
    }

    #[cfg(any(windows, target_os = "linux"))]
    #[test]
    fn this_machine_reports_a_plausible_size() {
        let total = total_physical_memory().expect("total memory");
        assert!(total >= 256 * 1024 * 1024, "{total}");
    }
}
