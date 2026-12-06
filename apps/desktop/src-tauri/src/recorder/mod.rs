//! Supervised `csl-recorder` child process (ADR-0002) and its IPC (API.md §4).

pub mod ipc;
pub mod launcher;
pub mod supervisor;

pub use launcher::{Launcher, ProcessLauncher};
pub use supervisor::{Backoff, CallError, ClipSavedEvent, RecorderHandle, RecorderObserver, spawn};
