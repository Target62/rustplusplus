//! `csl-recorder` — the out-of-process recording engine (ARCHITECTURE.md §4).
//!
//! ```text
//! csl-recorder --session <id>     serve on \\.\pipe\csl-capture-recorder-<id> (Windows)
//! csl-recorder --stdio            serve on stdin/stdout (tests, debugging)
//!   [--log-level error|warn|info|debug|trace]   (default: info, or $CSL_RECORDER_LOG)
//! DEV ONLY (feature `dev-synthetic`):
//!   --dev-synthetic-video <file.h264|.hevc> [--dev-synthetic-fps <n>] [--dev-synthetic-audio <file.aac>]
//!   --dev-crash <panic|native>[:<delay_ms>]   crash on purpose (tests the crash handler)
//! ```
//!
//! Logs go to stderr; stdout carries protocol frames in `--stdio` mode.
//!
//! Exit codes ([`csl_capture::crash::exit_code`], classified by
//! [`csl_capture::crash::classify_exit`]): 0 clean shutdown / desktop disconnected, 1 startup
//! or protocol failure, 2 bad command line, 3 Rust panic (crash report written), an NTSTATUS
//! exception code such as `0xC0000005` for a native crash (minidump written, Windows).
//! Crash reports go to `%LOCALAPPDATA%\CSL Capture\crashes\` (override: `$CSL_CRASH_DIR`).

use anyhow::{Context, Result, bail};
use csl_capture::server::{ServeEnd, serve};
use std::io::{Read, Write};
use tracing::level_filters::LevelFilter;

#[derive(Debug, Default)]
struct Args {
    session: Option<String>,
    stdio: bool,
    log_level: Option<String>,
    #[cfg_attr(not(feature = "dev-synthetic"), allow(dead_code))]
    synthetic: Option<SyntheticArgs>,
    #[cfg_attr(not(feature = "dev-synthetic"), allow(dead_code))]
    dev_crash: Option<DevCrash>,
}

/// DEV ONLY: crash on purpose after a delay (`--dev-crash`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(feature = "dev-synthetic"), allow(dead_code))]
enum DevCrash {
    Panic(u64),
    Native(u64),
}

fn parse_dev_crash(v: &str) -> Result<DevCrash> {
    let (kind, delay) = v.split_once(':').unwrap_or((v, "0"));
    let delay: u64 = delay.parse().context("--dev-crash delay")?;
    match kind {
        "panic" => Ok(DevCrash::Panic(delay)),
        "native" => Ok(DevCrash::Native(delay)),
        _ => bail!("--dev-crash expects panic[:ms] or native[:ms]"),
    }
}

#[derive(Debug)]
#[cfg_attr(not(feature = "dev-synthetic"), allow(dead_code))]
struct SyntheticArgs {
    video: String,
    fps: u32,
    audio: Option<String>,
}

const USAGE: &str = "usage: csl-recorder (--session <id> | --stdio) [--log-level <level>]";

fn parse_args(mut it: impl Iterator<Item = String>) -> Result<Args> {
    let mut a = Args::default();
    let (mut video, mut fps, mut audio) = (None, 60u32, None);
    while let Some(arg) = it.next() {
        let mut value = |name: &str| it.next().with_context(|| format!("{name} needs a value"));
        match arg.as_str() {
            "--session" => a.session = Some(value("--session")?),
            "--stdio" => a.stdio = true,
            "--log-level" => a.log_level = Some(value("--log-level")?),
            "--dev-synthetic-video" => video = Some(value("--dev-synthetic-video")?),
            "--dev-synthetic-fps" => {
                fps = value("--dev-synthetic-fps")?
                    .parse()
                    .context("--dev-synthetic-fps")?
            }
            "--dev-synthetic-audio" => audio = Some(value("--dev-synthetic-audio")?),
            "--dev-crash" => a.dev_crash = Some(parse_dev_crash(&value("--dev-crash")?)?),
            "-h" | "--help" => bail!("{USAGE}"),
            other => bail!("unknown argument {other:?}\n{USAGE}"),
        }
    }
    if a.stdio == a.session.is_some() {
        bail!("exactly one of --session or --stdio is required\n{USAGE}");
    }
    if a.dev_crash.is_some() && !cfg!(feature = "dev-synthetic") {
        bail!("--dev-crash needs a build with the `dev-synthetic` feature");
    }
    if let Some(video) = video {
        if !cfg!(feature = "dev-synthetic") {
            bail!("--dev-synthetic-* flags need a build with the `dev-synthetic` feature");
        }
        a.synthetic = Some(SyntheticArgs { video, fps, audio });
    } else if audio.is_some() {
        bail!("--dev-synthetic-audio needs --dev-synthetic-video");
    }
    Ok(a)
}

fn init_logging(level: Option<&str>) {
    let level = level
        .map(str::to_owned)
        .or_else(|| std::env::var("CSL_RECORDER_LOG").ok())
        .and_then(|l| l.parse::<LevelFilter>().ok())
        .unwrap_or(LevelFilter::INFO);
    let _ = tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .with_max_level(level)
        .with_thread_names(true)
        .try_init();
}

fn run_with<R: Read, W: Write + Send + 'static>(
    args: &Args,
    reader: R,
    writer: W,
) -> Result<ServeEnd> {
    #[cfg(feature = "dev-synthetic")]
    if let Some(s) = &args.synthetic {
        use csl_capture::synthetic::{SyntheticAudio, SyntheticBackend, SyntheticVideo};
        let data = std::fs::read(&s.video).with_context(|| format!("reading {}", s.video))?;
        let codec = if s.video.ends_with(".hevc") || s.video.ends_with(".h265") {
            csl_contracts::clip::VideoCodec::Hevc
        } else {
            csl_contracts::clip::VideoCodec::H264
        };
        let video = SyntheticVideo::from_annex_b(codec, &data, s.fps).context("synthetic video")?;
        let audio = match &s.audio {
            Some(p) => {
                let d = std::fs::read(p).with_context(|| format!("reading {p}"))?;
                Some(SyntheticAudio::from_adts(&d).context("synthetic audio")?)
            }
            None => None,
        };
        tracing::warn!("DEV ONLY: serving a synthetic capture/encoder source");
        return Ok(serve(SyntheticBackend::new(video, audio), reader, writer));
    }
    #[cfg(not(feature = "dev-synthetic"))]
    let _ = &args.synthetic;

    #[cfg(windows)]
    {
        Ok(serve(csl_capture::win::WindowsBackend, reader, writer))
    }
    #[cfg(not(windows))]
    {
        tracing::warn!("no capture backend on this platform; StartBuffer will fail");
        Ok(serve(
            csl_capture::engine::UnsupportedBackend,
            reader,
            writer,
        ))
    }
}

fn run(args: &Args) -> Result<ServeEnd> {
    if args.stdio {
        return run_with(args, std::io::stdin().lock(), std::io::stdout());
    }
    #[cfg(windows)]
    {
        let session = args.session.as_deref().unwrap_or_default();
        let pipe = csl_capture::win::pipe::Pipe::listen(session).context("named pipe")?;
        let (r, w) = pipe.split().context("named pipe")?;
        let end = run_with(args, r, w);
        drop(pipe);
        end
    }
    #[cfg(not(windows))]
    {
        bail!("--session (named pipe) is only available on Windows; use --stdio")
    }
}

/// DEV ONLY: crash from a background thread after `delay` (the server keeps running until
/// then, so tests can exchange messages first and check the report's last status).
#[cfg(feature = "dev-synthetic")]
fn schedule_dev_crash(crash: DevCrash) {
    let delay = match crash {
        DevCrash::Panic(ms) | DevCrash::Native(ms) => std::time::Duration::from_millis(ms),
    };
    tracing::warn!(?crash, "DEV ONLY: crashing on purpose");
    let spawned = std::thread::Builder::new()
        .name("csl-dev-crash".into())
        .spawn(move || {
            std::thread::sleep(delay);
            match crash {
                DevCrash::Panic(_) => panic!("DEV ONLY: --dev-crash panic"),
                #[cfg(windows)]
                DevCrash::Native(_) => csl_capture::win::crash::raise_test_exception(),
                #[cfg(not(windows))]
                DevCrash::Native(_) => panic!("--dev-crash native is Windows-only"),
            }
        });
    if let Err(e) = spawned {
        tracing::error!(error = %e, "dev crash thread");
    }
}

fn exit(code: i32) -> std::process::ExitCode {
    // The `exit_code` constants all fit in a u8.
    std::process::ExitCode::from(u8::try_from(code).unwrap_or(1))
}

fn main() -> std::process::ExitCode {
    use csl_capture::crash::exit_code;
    let args = match parse_args(std::env::args().skip(1)) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{e:#}");
            return exit(exit_code::USAGE);
        }
    };
    init_logging(args.log_level.as_deref());
    let crash_dir = csl_capture::crash::install(csl_capture::server::BUILD);
    #[cfg(windows)]
    csl_capture::win::init_process();
    tracing::info!(
        version = env!("CARGO_PKG_VERSION"),
        crash_dir = %crash_dir.display(),
        "csl-recorder starting"
    );
    #[cfg(feature = "dev-synthetic")]
    if let Some(crash) = args.dev_crash {
        schedule_dev_crash(crash);
    }
    match run(&args) {
        Ok(end) => {
            tracing::info!(?end, "csl-recorder exiting");
            match end {
                ServeEnd::Shutdown | ServeEnd::PeerClosed => exit(exit_code::CLEAN),
                ServeEnd::ProtocolError(_) | ServeEnd::StartFailed(_) => exit(exit_code::FAILURE),
            }
        }
        Err(e) => {
            tracing::error!("{e:#}");
            exit(exit_code::FAILURE)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(args: &[&str]) -> Result<Args> {
        parse_args(args.iter().map(|s| s.to_string()))
    }

    #[test]
    fn args() {
        assert!(p(&["--stdio"]).is_ok_and(|a| a.stdio));
        assert!(p(&["--session", "abc"]).is_ok_and(|a| a.session.as_deref() == Some("abc")));
        assert!(p(&[]).is_err());
        assert!(p(&["--stdio", "--session", "x"]).is_err());
        assert!(p(&["--session"]).is_err());
        assert!(p(&["--bogus"]).is_err());
        assert!(p(&["--stdio", "--dev-synthetic-audio", "a.aac"]).is_err());
        assert_eq!(
            p(&["--stdio", "--dev-synthetic-video", "v.h264"]).is_ok(),
            cfg!(feature = "dev-synthetic")
        );
        assert_eq!(
            p(&["--stdio", "--dev-crash", "panic:250"])
                .ok()
                .and_then(|a| a.dev_crash),
            cfg!(feature = "dev-synthetic").then_some(DevCrash::Panic(250))
        );
        assert!(p(&["--stdio", "--dev-crash", "boom"]).is_err());
        assert!(p(&["--stdio", "--dev-crash", "native:x"]).is_err());
    }
}
