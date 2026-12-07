//! `tracing` setup: daily-rotated log files in the app log dir (7 kept) plus stderr in debug
//! builds. Filter with `CSL_LOG` (e.g. `CSL_LOG=debug`).
//!
//! SEC-214: whatever `CSL_LOG` says, the HTTP/WebSocket/TLS stacks log at `info` at most. Their
//! debug/trace output can contain request headers, and the realtime bearer token travels in
//! `Sec-WebSocket-Protocol`; a support log taken with `CSL_LOG=trace` must not carry it.

use std::path::Path;
use tracing_appender::non_blocking::WorkerGuard;
use tracing_appender::rolling::{RollingFileAppender, Rotation};
use tracing_subscriber::EnvFilter;
use tracing_subscriber::filter::{LevelFilter, Targets};
use tracing_subscriber::fmt;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

/// Keeps the non-blocking writer alive; managed as Tauri state for the app lifetime.
pub struct LogGuard(#[allow(dead_code)] WorkerGuard);

/// Third-party targets that may log headers or connection secrets below `info`.
const CLAMPED: &[&str] = &[
    "hyper",
    "hyper_util",
    "h2",
    "reqwest",
    "tungstenite",
    "tokio_tungstenite",
    "rustls",
];

/// SEC-214: a second global filter; an event must pass both this and `CSL_LOG`.
fn third_party_clamp() -> Targets {
    CLAMPED.iter().fold(
        Targets::new().with_default(LevelFilter::TRACE),
        |t, target| t.with_target(*target, LevelFilter::INFO),
    )
}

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
        .with(third_party_clamp())
        .with(file_layer)
        .with(stderr_layer)
        .try_init();
    guard
}

#[cfg(test)]
mod tests {
    use super::*;
    use tracing::Level;

    #[test]
    fn sec_214_third_party_stacks_never_log_below_info() {
        let clamp = third_party_clamp();
        for target in [
            "hyper::proto::h1::io",
            "hyper_util::client::legacy",
            "reqwest::connect",
            "tungstenite::handshake::client",
            "tokio_tungstenite",
            "rustls::client::hs",
            "h2::codec",
        ] {
            assert!(!clamp.would_enable(target, &Level::DEBUG), "{target}");
            assert!(!clamp.would_enable(target, &Level::TRACE), "{target}");
            assert!(clamp.would_enable(target, &Level::INFO), "{target}");
        }
        // Our own code still follows CSL_LOG down to trace.
        assert!(clamp.would_enable("csl_capture_desktop_lib::uploads", &Level::TRACE));
        assert!(clamp.would_enable("csl_uploader", &Level::TRACE));
    }
}
