//! Selection of the processes to capture with WASAPI process loopback: the game's root
//! process ([`select_first_running`]) and every distinct voice-app tree root
//! ([`select_capture_roots`], F-03d).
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

/// A process-loopback target: the root of one process tree to capture.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ProcessTarget {
    pub pid: u32,
    /// Executable name as it appears in the snapshot, e.g. `Discord.exe`.
    pub exe_name: String,
}

/// Result of [`select_capture_roots`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RootSelection {
    /// Distinct process-tree roots to capture, in priority order (see
    /// [`select_capture_roots`]).
    pub roots: Vec<ProcessTarget>,
    /// Roots not captured because their tree contains an excluded process (the game).
    pub excluded: Vec<ProcessTarget>,
}

/// Every distinct process tree to capture for the executables `names` (F-03d: several voice
/// apps at once, e.g. Discord and TeamSpeak).
///
/// * A process matches if its executable is one of `names` (case-insensitive).
/// * A matching process is a **root** unless one of its ancestors also matches: process
///   loopback in `INCLUDE_TARGET_PROCESS_TREE` mode captures every descendant of the target,
///   so a matching process inside another matching process's tree (Discord's helper
///   processes, an app launched by another listed app) would otherwise be captured twice.
///   The ancestor walk crosses non-matching processes too.
/// * A parent link is trusted only if the parent appears **before** the child in the
///   snapshot. Toolhelp lists processes in creation order and a process's parent PID is not
///   updated when the parent exits, so a parent PID that belongs to a process listed after
///   the child is a reused PID (a newer, unrelated process). This also rules out cycles.
/// * A root whose tree contains a process named in `exclude_trees_containing` (the game) is
///   not captured: its process-loopback stream would carry the game's audio as well (e.g.
///   `steam.exe`, which launches the game). It is reported in [`RootSelection::excluded`].
/// * Order: the main root of each name in `names` order (the one with the most matching
///   descendants, ties to the lowest PID), then the further roots of each name in the same
///   order. A capped number of captures therefore covers every listed app before it covers a
///   second instance of any of them.
pub fn select_capture_roots(
    entries: &[ProcessEntry],
    names: &[String],
    exclude_trees_containing: &[String],
) -> RootSelection {
    let mut pos: HashMap<u32, usize> = HashMap::new();
    for (i, e) in entries.iter().enumerate() {
        if e.pid != 0 {
            pos.entry(e.pid).or_insert(i);
        }
    }
    // Trusted parent: listed earlier in the (creation-ordered) snapshot.
    let parent = |i: usize| -> Option<usize> {
        let e = &entries[i];
        if e.parent_pid == 0 || e.parent_pid == e.pid {
            return None;
        }
        pos.get(&e.parent_pid).copied().filter(|&j| j < i)
    };
    let name_index: Vec<Option<usize>> = entries
        .iter()
        .map(|e| {
            if e.pid == 0 {
                None
            } else {
                names.iter().position(|n| same_exe(n, &e.exe_name))
            }
        })
        .collect();
    // Topmost matching ancestor-or-self of every matching process, with its tree size.
    let mut tree_sizes: HashMap<usize, usize> = HashMap::new();
    for i in (0..entries.len()).filter(|&i| name_index[i].is_some()) {
        let (mut root, mut cur) = (i, i);
        while let Some(p) = parent(cur) {
            if name_index[p].is_some() {
                root = p;
            }
            cur = p;
        }
        *tree_sizes.entry(root).or_default() += 1;
    }
    // Every process whose tree contains an excluded process (the excluded process included).
    let mut contains_excluded: HashSet<usize> = HashSet::new();
    let excluded_exe = |e: &ProcessEntry| {
        e.pid != 0
            && exclude_trees_containing
                .iter()
                .any(|x| same_exe(x, &e.exe_name))
    };
    for i in (0..entries.len()).filter(|&i| excluded_exe(&entries[i])) {
        let mut cur = Some(i);
        while let Some(c) = cur {
            if !contains_excluded.insert(c) {
                break;
            }
            cur = parent(c);
        }
    }
    let target = |i: usize| ProcessTarget {
        pid: entries[i].pid,
        exe_name: entries[i].exe_name.clone(),
    };
    let mut per_name: Vec<Vec<(usize, usize)>> = vec![Vec::new(); names.len()];
    let mut out = RootSelection::default();
    for (&root, &size) in &tree_sizes {
        if contains_excluded.contains(&root) {
            out.excluded.push(target(root));
        } else if let Some(n) = name_index[root] {
            per_name[n].push((root, size));
        }
    }
    for roots in &mut per_name {
        roots
            .sort_by(|(ia, na), (ib, nb)| nb.cmp(na).then(entries[*ia].pid.cmp(&entries[*ib].pid)));
    }
    let main = per_name.iter().filter_map(|r| r.first());
    let further = per_name.iter().flat_map(|r| r.iter().skip(1));
    out.roots = main.chain(further).map(|(i, _)| target(*i)).collect();
    out.excluded.sort_by_key(|t| t.pid);
    out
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

    fn names(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| (*s).to_string()).collect()
    }

    fn pids(sel: &RootSelection) -> Vec<u32> {
        sel.roots.iter().map(|t| t.pid).collect()
    }

    /// F-03d: two voice apps at once, each captured once from its tree root; helper
    /// processes inside a captured tree are not captured again.
    #[test]
    fn every_voice_app_root_is_selected_once() {
        let snapshot = vec![
            p(4, 0, "System"),
            p(900, 4, "explorer.exe"),
            p(2100, 900, "Discord.exe"),
            p(2200, 2100, "Discord.exe"),
            p(2300, 2100, "discord.exe"),
            p(3000, 900, "steam.exe"),
            p(3100, 3000, "RustClient.exe"),
            p(4000, 900, "ts3client_win64.exe"),
            p(4100, 4000, "QtWebEngineProcess.exe"),
            p(5000, 900, "mumble.exe"),
        ];
        let sel = select_capture_roots(
            &snapshot,
            &names(&[
                "Discord.exe",
                "TS3Client_Win64.exe",
                "mumble.exe",
                "Skype.exe",
            ]),
            &names(&["RustClient.exe"]),
        );
        assert_eq!(pids(&sel), [2100, 4000, 5000]);
        assert_eq!(sel.roots[1].exe_name, "ts3client_win64.exe");
        assert!(sel.excluded.is_empty());
        // Name order is priority order.
        let sel = select_capture_roots(&snapshot, &names(&["mumble.exe", "Discord.exe"]), &[]);
        assert_eq!(pids(&sel), [5000, 2100]);
        assert!(select_capture_roots(&snapshot, &[], &[]).roots.is_empty());
    }

    /// A listed app launched by another listed app is inside the launcher's captured tree,
    /// also across an unlisted intermediate process.
    #[test]
    fn nested_listed_apps_are_deduplicated_across_intermediates() {
        let snapshot = vec![
            p(10, 1, "launcher.exe"),
            p(20, 10, "cmd.exe"),
            p(30, 20, "voice.exe"),
            p(40, 30, "voicehelper.exe"),
            p(50, 1, "voicehelper.exe"),
        ];
        let sel =
            select_capture_roots(&snapshot, &names(&["voicehelper.exe", "launcher.exe"]), &[]);
        // 40 is in 10's tree; 50 is a root of its own. Main roots in name order.
        assert_eq!(pids(&sel), [50, 10]);
    }

    /// A stale parent PID that was reused by a newer process (listed after the child) is not
    /// a parent: the child stays a root of its own. PID-reuse cycles terminate.
    #[test]
    fn reused_parent_pid_is_not_an_ancestor() {
        let snapshot = vec![
            p(100, 1, "explorer.exe"),
            // TeamSpeak's launcher (pid 700) exited; Discord later got pid 700.
            p(600, 700, "ts3client_win64.exe"),
            p(700, 100, "Discord.exe"),
            p(710, 700, "Discord.exe"),
            p(70, 71, "x.exe"),
            p(71, 70, "x.exe"),
        ];
        let sel = select_capture_roots(
            &snapshot,
            &names(&["Discord.exe", "ts3client_win64.exe", "x.exe"]),
            &[],
        );
        assert_eq!(pids(&sel), [700, 600, 70]);
    }

    /// A root whose tree contains the game is never captured as voice (its stream would carry
    /// the game audio); a second instance of an app comes after every app's main instance.
    #[test]
    fn game_trees_are_excluded_and_second_instances_come_last() {
        let snapshot = vec![
            p(900, 1, "explorer.exe"),
            p(3000, 900, "steam.exe"),
            p(3050, 3000, "steamwebhelper.exe"),
            p(3100, 3000, "RustClient.exe"),
            p(2100, 900, "Discord.exe"),
            p(2200, 2100, "Discord.exe"),
            p(2400, 900, "Discord.exe"), // stray second root without children
            p(5000, 900, "mumble.exe"),
        ];
        let sel = select_capture_roots(
            &snapshot,
            &names(&["Discord.exe", "steam.exe", "mumble.exe"]),
            &names(&["rustclient.exe"]),
        );
        assert_eq!(pids(&sel), [2100, 5000, 2400]);
        assert_eq!(
            sel.excluded,
            [ProcessTarget {
                pid: 3000,
                exe_name: "steam.exe".into()
            }]
        );
        // The game itself listed as a voice app is excluded too.
        let sel = select_capture_roots(
            &snapshot,
            &names(&["RustClient.exe"]),
            &names(&["RustClient.exe"]),
        );
        assert!(sel.roots.is_empty());
        assert_eq!(sel.excluded.len(), 1);
        // Without the game running, steam.exe is captured.
        let no_game: Vec<ProcessEntry> = snapshot
            .iter()
            .filter(|e| e.exe_name != "RustClient.exe")
            .cloned()
            .collect();
        let sel = select_capture_roots(
            &no_game,
            &names(&["steam.exe"]),
            &names(&["RustClient.exe"]),
        );
        assert_eq!(pids(&sel), [3000]);
    }
}
