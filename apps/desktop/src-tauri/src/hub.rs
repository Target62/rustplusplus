//! Everything the core pushes to the UI goes through [`UiSink`]; the Tauri implementation
//! emits `app://…` events (lib.rs), tests record them. [`StatusHub`] owns the single
//! [`AppStatus`] and pushes it only when it changed (no polling anywhere).

use crate::contracts_ext::{AuthEvent, FeedItem, RecorderHealth, UploadDetail};
use csl_contracts::clip::ClipMetadata;
use csl_contracts::desktop::{AppStatus, ClipSavedNotice, Notice, NoticeLevel, UploadProgress};
use csl_contracts::highlight::Highlight;
use csl_contracts::recorder::{RecorderState, RecorderStatus};
use std::sync::Mutex;

pub trait UiSink: Send + Sync + 'static {
    fn status(&self, status: &AppStatus);
    fn clip_saved(&self, notice: &ClipSavedNotice);
    /// Library entry changed outside a UI command (upload state, server link).
    fn clip_updated(&self, clip: &ClipMetadata);
    fn upload_progress(&self, progress: &UploadProgress);
    /// Typed upload state beyond `UploadStatus` changed (failure reason, capacity wait).
    fn upload_detail(&self, detail: &UploadDetail);
    /// Toast; implementations also raise a native notification when the window is hidden.
    fn notice(&self, notice: &Notice);
    fn highlight(&self, highlight: &Highlight);
    fn feed(&self, item: &FeedItem);
    fn recorder_health(&self, health: &RecorderHealth);
    fn auth(&self, event: &AuthEvent);
}

pub fn notice(level: NoticeLevel, title: &str, body: impl Into<String>) -> Notice {
    Notice {
        level,
        title: title.into(),
        body: body.into(),
    }
}

pub fn idle_recorder_status() -> RecorderStatus {
    RecorderStatus {
        state: RecorderState::Idle,
        ..RecorderStatus::default()
    }
}

/// The app status plus change detection.
pub struct StatusHub {
    status: Mutex<AppStatus>,
}

impl Default for StatusHub {
    fn default() -> Self {
        Self::new()
    }
}

impl StatusHub {
    pub fn new() -> Self {
        Self {
            status: Mutex::new(AppStatus {
                recorder: idle_recorder_status(),
                recorder_connected: false,
                signed_in: false,
                realtime_connected: false,
                live_match: None,
                uploads_active: 0,
                uploads_queued: 0,
            }),
        }
    }

    pub fn get(&self) -> AppStatus {
        self.status
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    /// Apply `f`; returns the new snapshot when something changed (caller pushes it).
    pub fn update(&self, f: impl FnOnce(&mut AppStatus)) -> Option<AppStatus> {
        let mut guard = self.status.lock().unwrap_or_else(|p| p.into_inner());
        let before = guard.clone();
        f(&mut guard);
        (*guard != before).then(|| guard.clone())
    }
}

#[cfg(test)]
pub mod testing {
    //! Recording sink for unit/integration tests.
    use super::*;

    #[derive(Debug, Clone, PartialEq)]
    pub enum Ev {
        Status(Box<AppStatus>),
        ClipSaved(Box<ClipMetadata>),
        ClipUpdated(Box<ClipMetadata>),
        Progress(UploadProgress),
        Detail(UploadDetail),
        Notice(Notice),
        Highlight(Box<Highlight>),
        Feed(FeedItem),
        Health(RecorderHealth),
        Auth(AuthEvent),
    }

    #[derive(Default)]
    pub struct RecordingSink {
        pub events: Mutex<Vec<Ev>>,
    }

    impl RecordingSink {
        pub fn take(&self) -> Vec<Ev> {
            std::mem::take(&mut *self.events.lock().unwrap())
        }
        fn push(&self, e: Ev) {
            self.events.lock().unwrap().push(e);
        }
    }

    impl UiSink for RecordingSink {
        fn status(&self, s: &AppStatus) {
            self.push(Ev::Status(Box::new(s.clone())));
        }
        fn clip_saved(&self, n: &ClipSavedNotice) {
            self.push(Ev::ClipSaved(Box::new(n.clip.clone())));
        }
        fn clip_updated(&self, c: &ClipMetadata) {
            self.push(Ev::ClipUpdated(Box::new(c.clone())));
        }
        fn upload_progress(&self, p: &UploadProgress) {
            self.push(Ev::Progress(p.clone()));
        }
        fn upload_detail(&self, d: &UploadDetail) {
            self.push(Ev::Detail(d.clone()));
        }
        fn notice(&self, n: &Notice) {
            self.push(Ev::Notice(n.clone()));
        }
        fn highlight(&self, h: &Highlight) {
            self.push(Ev::Highlight(Box::new(h.clone())));
        }
        fn feed(&self, f: &FeedItem) {
            self.push(Ev::Feed(f.clone()));
        }
        fn recorder_health(&self, h: &RecorderHealth) {
            self.push(Ev::Health(h.clone()));
        }
        fn auth(&self, a: &AuthEvent) {
            self.push(Ev::Auth(a.clone()));
        }
    }
}
