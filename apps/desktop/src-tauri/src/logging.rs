//! `tracing` setup: daily-rotated log files in the app log dir (7 kept) plus stderr in debug
//! builds. Filter with `CSL_LOG` (e.g. `CSL_LOG=debug`).

use std::path::Path;
use tracing_appender::non_blocking::WorkerGuard;
use tracing_appender::rolling::{RollingFileAppender, Rotation};
use tracing_subscriber::EnvFilter;
use tracing_subscriber::fmt;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

/// Keeps the non-blocking writer alive; managed as Tauri state for the app lifetime.
pub struct LogGuard(#[allow(dead_code)] WorkerGuard);

pub fn init(logs_dir: &Path) -> Option<LogGuard> {
    let filter = EnvFilter::try_from_env("CSL_LOG").unwrap_or_else(|_| EnvFilter::new("info"));
    let appender = RollingFileAppender::builder()
        .rotation(Rotation::DAILY)
        .filename_prefix("desktop")
        .filename_suffix("log")
        .max_log_files(7)
        .build(logs_dir);
    let (file_layer, guard) = match appender {
        Ok(a) => {
            let (writer, guard) = tracing_appender::non_blocking(a);
            (
                Some(fmt::layer().with_ansi(false).with_writer(writer)),
                Some(LogGuard(guard)),
            )
        }
        Err(e) => {
            eprintln!("file logging disabled: {e}");
            (None, None)
        }
    };
    let stderr_layer = cfg!(debug_assertions).then(|| fmt::layer().with_writer(std::io::stderr));
    let _ = tracing_subscriber::registry()
        .with(filter)
        .with(file_layer)
        .with(stderr_layer)
        .try_init();
    guard
}
