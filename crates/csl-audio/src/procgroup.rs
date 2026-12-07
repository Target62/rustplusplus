//! Several voice apps captured into the one Voice track (F-03d).
//!
//! The Voice role is captured by a fixed number of **slots** ([`voice_slot_count`], at most
//! [`VOICE_SOURCE_CAP`]). Each slot is one capture source of the engine (one process-loopback
//! client on Windows, with its own clock alignment and drift correction in the engine), and the
//! engine sums the slots of a role into that role's track (then the role's gain and the track's
//! −1 dBFS limiter, the same policy as the Mix track).
//!
//! A [`ProcessGroup`] decides which process tree each slot captures: it takes a process
//! snapshot at most once per refresh interval, selects every distinct tree root of the
//! configured executables ([`select_capture_roots`]) and assigns them to slots with a
//! [`SlotTable`]. The assignment is **stable**: a slot keeps its process for as long as the
//! process runs, so a voice app starting or quitting never restarts the stream of another one.
//! A slot without a process reports [`crate::SourceEvent::Detached`], which makes the engine
//! stop waiting for it and feed silence, so the Voice track stays continuous.
//!
//! Everything here is platform-independent (the snapshot is a function) and unit-tested; the
//! Windows capture threads (`win::capture`) only ask [`ProcessGroup::target`] which process
//! their slot captures.

use crate::error::Result;
use crate::procs::{ProcessEntry, ProcessTarget, select_capture_roots};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Most voice apps captured at once. Each costs one WASAPI process-loopback client, one
/// MMCSS capture thread and one drift-corrected input in the engine; four covers "Discord plus
/// one or two other voice apps" with room for a second instance.
pub const VOICE_SOURCE_CAP: usize = 4;

/// Slots for `names`: one per configured executable (so every listed app can be captured at
/// once), at least one (the Voice track exists even with an empty list) and at most
/// [`VOICE_SOURCE_CAP`].
pub fn voice_slot_count(names: &[String]) -> usize {
    names.len().clamp(1, VOICE_SOURCE_CAP)
}

/// One change of a [`SlotTable`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SlotChange {
    /// The slot's process is no longer wanted (it exited, or stopped being a tree root).
    Released { slot: usize, target: ProcessTarget },
    /// The slot now captures `target`.
    Assigned { slot: usize, target: ProcessTarget },
}

/// Result of [`SlotTable::update`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SlotUpdate {
    /// Releases first, then assignments.
    pub changes: Vec<SlotChange>,
    /// Wanted targets that found no free slot (over the cap).
    pub unassigned: Vec<ProcessTarget>,
}

/// Stable assignment of process-tree roots to a fixed number of slots.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlotTable {
    slots: Vec<Option<ProcessTarget>>,
}

impl SlotTable {
    pub fn new(slots: usize) -> Self {
        Self {
            slots: vec![None; slots],
        }
    }

    pub fn len(&self) -> usize {
        self.slots.len()
    }

    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }

    /// The process slot `slot` captures, if any.
    pub fn get(&self, slot: usize) -> Option<&ProcessTarget> {
        self.slots.get(slot).and_then(Option::as_ref)
    }

    /// Move to the `wanted` targets (priority order):
    /// 1. a slot whose target is still wanted keeps it (its stream is not touched);
    /// 2. a slot whose target is not wanted any more is released;
    /// 3. wanted targets without a slot take the free slots, lowest slot first, in priority
    ///    order. A running capture is never pre-empted for a higher-priority target; targets
    ///    left over are reported in [`SlotUpdate::unassigned`].
    pub fn update(&mut self, wanted: &[ProcessTarget]) -> SlotUpdate {
        let mut out = SlotUpdate::default();
        for (slot, cur) in self.slots.iter_mut().enumerate() {
            if cur.as_ref().is_some_and(|t| !wanted.contains(t))
                && let Some(target) = cur.take()
            {
                out.changes.push(SlotChange::Released { slot, target });
            }
        }
        for w in wanted {
            if self.slots.iter().flatten().any(|t| t == w) {
                continue;
            }
            match self.slots.iter().position(Option::is_none) {
                Some(slot) => {
                    self.slots[slot] = Some(w.clone());
                    out.changes.push(SlotChange::Assigned {
                        slot,
                        target: w.clone(),
                    });
                }
                None => out.unassigned.push(w.clone()),
            }
        }
        out
    }
}

/// Process snapshot provider (Toolhelp32 on Windows, a fake in tests).
pub type SnapshotFn = Box<dyn Fn() -> Result<Vec<ProcessEntry>> + Send + Sync>;

struct GroupState {
    table: SlotTable,
    refreshed: Option<Instant>,
    /// Last reported exclusions / over-cap targets (logged on change only).
    excluded: Vec<ProcessTarget>,
    unassigned: Vec<ProcessTarget>,
}

/// The processes captured by the slots of one role, shared by the slots' capture threads.
pub struct ProcessGroup {
    names: Vec<String>,
    exclude_trees_containing: Vec<String>,
    refresh: Duration,
    snapshot: SnapshotFn,
    state: Mutex<GroupState>,
}

impl std::fmt::Debug for ProcessGroup {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProcessGroup")
            .field("names", &self.names)
            .field("exclude_trees_containing", &self.exclude_trees_containing)
            .field("slots", &self.slots())
            .finish_non_exhaustive()
    }
}

impl ProcessGroup {
    /// A group capturing the trees of `names` (priority order) in `slots` slots, never a tree
    /// that contains a process of `exclude_trees_containing` (the game). The snapshot is taken
    /// at most once per `refresh`, whichever slot asks.
    pub fn new(
        names: Vec<String>,
        exclude_trees_containing: Vec<String>,
        slots: usize,
        refresh: Duration,
        snapshot: SnapshotFn,
    ) -> Self {
        Self {
            names,
            exclude_trees_containing,
            refresh,
            snapshot,
            state: Mutex::new(GroupState {
                table: SlotTable::new(slots),
                refreshed: None,
                excluded: Vec::new(),
                unassigned: Vec::new(),
            }),
        }
    }

    pub fn slots(&self) -> usize {
        self.lock().table.len()
    }

    pub fn names(&self) -> &[String] {
        &self.names
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, GroupState> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// The process `slot` should capture now (refreshing the assignment if it is older than
    /// the refresh interval).
    pub fn target(&self, slot: usize) -> Option<ProcessTarget> {
        self.target_at(slot, Instant::now())
    }

    /// [`ProcessGroup::target`] at an explicit time (tests).
    pub fn target_at(&self, slot: usize, now: Instant) -> Option<ProcessTarget> {
        let mut st = self.lock();
        let stale = st
            .refreshed
            .is_none_or(|t| now.saturating_duration_since(t) >= self.refresh);
        if stale {
            st.refreshed = Some(now);
            self.refresh_locked(&mut st);
        }
        st.table.get(slot).cloned()
    }

    fn refresh_locked(&self, st: &mut GroupState) {
        let procs = match (self.snapshot)() {
            Ok(p) => p,
            Err(e) => {
                // Keep the running captures; the next refresh tries again.
                tracing::warn!(error = %e, "process snapshot failed; voice app list unchanged");
                return;
            }
        };
        let sel = select_capture_roots(&procs, &self.names, &self.exclude_trees_containing);
        let update = st.table.update(&sel.roots);
        for change in &update.changes {
            match change {
                SlotChange::Released { slot, target } => tracing::info!(
                    slot,
                    pid = target.pid,
                    exe = %target.exe_name,
                    "voice app gone: capture slot released"
                ),
                SlotChange::Assigned { slot, target } => tracing::info!(
                    slot,
                    pid = target.pid,
                    exe = %target.exe_name,
                    "voice app found: capture slot assigned"
                ),
            }
        }
        if sel.excluded != st.excluded {
            for t in &sel.excluded {
                tracing::warn!(
                    pid = t.pid,
                    exe = %t.exe_name,
                    "voice app not captured: its process tree contains the game, so its \
                     capture would record the game audio as voice"
                );
            }
            st.excluded = sel.excluded;
        }
        if update.unassigned != st.unassigned {
            for t in &update.unassigned {
                tracing::warn!(
                    pid = t.pid,
                    exe = %t.exe_name,
                    cap = st.table.len(),
                    "voice app not captured: every voice capture slot is in use"
                );
            }
            st.unassigned = update.unassigned;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::AudioError;
    use std::sync::Arc;

    fn t(pid: u32, exe: &str) -> ProcessTarget {
        ProcessTarget {
            pid,
            exe_name: exe.into(),
        }
    }

    fn p(pid: u32, parent: u32, name: &str) -> ProcessEntry {
        ProcessEntry {
            pid,
            parent_pid: parent,
            exe_name: name.into(),
        }
    }

    #[test]
    fn slot_count_is_capped() {
        let n = |k: usize| (0..k).map(|i| format!("v{i}.exe")).collect::<Vec<_>>();
        assert_eq!(voice_slot_count(&n(0)), 1);
        assert_eq!(voice_slot_count(&n(1)), 1);
        assert_eq!(voice_slot_count(&n(3)), 3);
        assert_eq!(voice_slot_count(&n(16)), VOICE_SOURCE_CAP);
    }

    /// Appear / disappear: a running capture keeps its slot whatever else starts or quits.
    #[test]
    fn slot_table_is_stable_and_capped() {
        let (discord, ts, mumble, skype) = (
            t(10, "Discord.exe"),
            t(20, "ts3client_win64.exe"),
            t(30, "mumble.exe"),
            t(40, "Skype.exe"),
        );
        let mut table = SlotTable::new(2);
        assert!(table.get(0).is_none() && table.get(5).is_none());
        let u = table.update(std::slice::from_ref(&discord));
        assert_eq!(
            u.changes,
            [SlotChange::Assigned {
                slot: 0,
                target: discord.clone()
            }]
        );
        // TeamSpeak starts with a higher priority: Discord keeps slot 0.
        let u = table.update(&[ts.clone(), discord.clone()]);
        assert_eq!(
            u.changes,
            [SlotChange::Assigned {
                slot: 1,
                target: ts.clone()
            }]
        );
        assert_eq!(table.get(0), Some(&discord));
        // Over the cap: nothing is pre-empted.
        let u = table.update(&[mumble.clone(), ts.clone(), discord.clone()]);
        assert!(u.changes.is_empty());
        assert_eq!(u.unassigned, std::slice::from_ref(&mumble));
        // Discord quits: its slot is released and taken by the waiting app.
        let u = table.update(&[mumble.clone(), ts.clone()]);
        assert_eq!(
            u.changes,
            [
                SlotChange::Released {
                    slot: 0,
                    target: discord.clone()
                },
                SlotChange::Assigned {
                    slot: 0,
                    target: mumble.clone()
                },
            ]
        );
        assert_eq!(table.get(1), Some(&ts));
        // Discord restarted with a new PID while a slot is free.
        let _ = table.update(std::slice::from_ref(&ts));
        assert!(table.get(0).is_none());
        let u = table.update(&[ts.clone(), t(11, "Discord.exe"), skype]);
        assert_eq!(
            u.changes,
            [SlotChange::Assigned {
                slot: 0,
                target: t(11, "Discord.exe")
            }]
        );
        assert_eq!(u.unassigned.len(), 1);
        let u = table.update(&[]);
        assert_eq!(u.changes.len(), 2);
        assert!(table.get(0).is_none() && table.get(1).is_none());
    }

    type FakeProcs = Arc<Mutex<Result<Vec<ProcessEntry>>>>;

    fn group(procs: &FakeProcs, calls: &Arc<Mutex<u32>>, slots: usize) -> ProcessGroup {
        let (procs, calls) = (Arc::clone(procs), Arc::clone(calls));
        ProcessGroup::new(
            vec!["Discord.exe".into(), "mumble.exe".into()],
            vec!["RustClient.exe".into()],
            slots,
            Duration::from_secs(1),
            Box::new(move || {
                *calls.lock().unwrap() += 1;
                match &*procs.lock().unwrap() {
                    Ok(v) => Ok(v.clone()),
                    Err(e) => Err(AudioError::Backend(e.to_string())),
                }
            }),
        )
    }

    #[test]
    fn group_refreshes_at_most_once_per_interval_and_survives_snapshot_errors() {
        let procs: FakeProcs = Arc::new(Mutex::new(Ok(vec![
            p(1, 0, "explorer.exe"),
            p(10, 1, "Discord.exe"),
            p(11, 10, "Discord.exe"),
        ])));
        let calls = Arc::new(Mutex::new(0));
        let g = group(&procs, &calls, 2);
        assert_eq!(g.slots(), 2);
        assert!(format!("{g:?}").contains("Discord.exe"));
        let t0 = Instant::now();
        assert_eq!(g.target_at(0, t0), Some(t(10, "Discord.exe")));
        assert_eq!(g.target_at(1, t0), None);
        // Mumble starts; within the refresh interval the slots ask the cached table.
        procs
            .lock()
            .unwrap()
            .as_mut()
            .unwrap()
            .push(p(20, 1, "mumble.exe"));
        assert_eq!(g.target_at(1, t0 + Duration::from_millis(500)), None);
        assert_eq!(*calls.lock().unwrap(), 1);
        let t1 = t0 + Duration::from_secs(1);
        assert_eq!(g.target_at(1, t1), Some(t(20, "mumble.exe")));
        assert_eq!(g.target_at(0, t1), Some(t(10, "Discord.exe")));
        assert_eq!(*calls.lock().unwrap(), 2);
        // A failed snapshot keeps both captures running.
        *procs.lock().unwrap() = Err(AudioError::Backend("snapshot".into()));
        let t2 = t1 + Duration::from_secs(1);
        assert_eq!(g.target_at(0, t2), Some(t(10, "Discord.exe")));
        assert_eq!(g.target_at(1, t2), Some(t(20, "mumble.exe")));
        // Discord quits: only its slot is released.
        *procs.lock().unwrap() = Ok(vec![p(1, 0, "explorer.exe"), p(20, 1, "mumble.exe")]);
        let t3 = t2 + Duration::from_secs(1);
        assert_eq!(g.target_at(0, t3), None);
        assert_eq!(g.target_at(1, t3), Some(t(20, "mumble.exe")));
        // A game tree is never assigned.
        *procs.lock().unwrap() = Ok(vec![
            p(1, 0, "explorer.exe"),
            p(10, 1, "Discord.exe"),
            p(12, 10, "RustClient.exe"),
            p(20, 1, "mumble.exe"),
        ]);
        let t4 = t3 + Duration::from_secs(1);
        assert_eq!(g.target_at(0, t4), None);
        assert_eq!(g.target_at(1, t4), Some(t(20, "mumble.exe")));
    }
}
