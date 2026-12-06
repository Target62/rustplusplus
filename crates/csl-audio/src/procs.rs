//! Selection of the process to capture with WASAPI process loopback.
//!
//! Process loopback in `PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE` captures the target
//! process *and all its descendants*. Chromium/Electron apps such as Discord render audio from
//! a child process, so the target must be the **root** instance of the executable (the one
//! whose parent is not the same executable), otherwise the audio-rendering child may fall
//! outside the captured tree. The platform-specific part (enumerating processes with
//! Toolhelp32) lives in `win::process`; the selection logic is here so it is unit-tested.

use std::collections::{HashMap, HashSet};

/// One entry of a process snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessEntry {
    pub pid: u32,
    pub parent_pid: u32,
    /// Executable file name, e.g. `Discord.exe`.
    pub exe_name: String,
}

fn same_exe(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

/// Pick the PID to target for `exe_name`:
/// * only processes named `exe_name` (case-insensitive) are candidates;
/// * a candidate is a *root* if its parent is not a running process of the same name
///   (PID reuse is guarded against with a cycle check);
/// * among several roots the one with the most same-named descendants wins (the main app
///   rather than a stray helper), ties broken by the lowest PID (oldest, usually).
pub fn select_root_process(entries: &[ProcessEntry], exe_name: &str) -> Option<u32> {
    let by_pid: HashMap<u32, &ProcessEntry> = entries.iter().map(|e| (e.pid, e)).collect();
    let candidates: Vec<&ProcessEntry> = entries
        .iter()
        .filter(|e| e.pid != 0 && same_exe(&e.exe_name, exe_name))
        .collect();
    if candidates.is_empty() {
        return None;
    }
    // Walk up while the parent is the same executable; the topmost is the root.
    let root_of = |start: &ProcessEntry| -> u32 {
        let mut cur = start;
        let mut seen = HashSet::new();
        seen.insert(cur.pid);
        while let Some(parent) = by_pid.get(&cur.parent_pid) {
            if !same_exe(&parent.exe_name, exe_name) || !seen.insert(parent.pid) {
                break;
            }
            cur = parent;
        }
        cur.pid
    };
    let mut tree_sizes: HashMap<u32, usize> = HashMap::new();
    for c in &candidates {
        *tree_sizes.entry(root_of(c)).or_default() += 1;
    }
    tree_sizes
        .into_iter()
        .max_by(|(pa, na), (pb, nb)| na.cmp(nb).then(pb.cmp(pa)))
        .map(|(pid, _)| pid)
}

/// First executable of `names` that is running, with its root PID.
pub fn select_first_running(entries: &[ProcessEntry], names: &[String]) -> Option<(String, u32)> {
    names
        .iter()
        .find_map(|n| select_root_process(entries, n).map(|pid| (n.clone(), pid)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(pid: u32, parent: u32, name: &str) -> ProcessEntry {
        ProcessEntry {
            pid,
            parent_pid: parent,
            exe_name: name.into(),
        }
    }

    #[test]
    fn discord_root_is_selected() {
        let snapshot = vec![
            p(4, 0, "System"),
            p(900, 4, "explorer.exe"),
            p(2000, 1500, "Update.exe"),
            p(2100, 900, "Discord.exe"),  // root (parent explorer)
            p(2200, 2100, "Discord.exe"), // gpu
            p(2300, 2100, "discord.exe"), // renderer (case differs)
            p(2400, 2100, "Discord.exe"), // audio utility
            p(3000, 900, "RustClient.exe"),
        ];
        assert_eq!(select_root_process(&snapshot, "Discord.exe"), Some(2100));
        assert_eq!(select_root_process(&snapshot, "RustClient.exe"), Some(3000));
        assert_eq!(select_root_process(&snapshot, "TeamSpeak.exe"), None);
    }

    #[test]
    fn largest_tree_wins_and_cycles_terminate() {
        let snapshot = vec![
            p(10, 1, "Discord.exe"),
            p(11, 10, "Discord.exe"),
            p(12, 10, "Discord.exe"),
            p(50, 1, "Discord.exe"), // stray second root without children
            // PID reuse cycle: 70 ↔ 71
            p(70, 71, "x.exe"),
            p(71, 70, "x.exe"),
        ];
        assert_eq!(select_root_process(&snapshot, "Discord.exe"), Some(10));
        assert!(select_root_process(&snapshot, "x.exe").is_some());
    }

    #[test]
    fn first_running_name_wins() {
        let snapshot = vec![p(5, 1, "DiscordPTB.exe")];
        let names = vec!["Discord.exe".to_string(), "DiscordPTB.exe".to_string()];
        assert_eq!(
            select_first_running(&snapshot, &names),
            Some(("DiscordPTB.exe".to_string(), 5))
        );
    }
}
