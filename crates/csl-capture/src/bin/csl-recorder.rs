//! `csl-recorder` — the out-of-process recording engine (ARCHITECTURE.md §4).
//!
//! ```text
//! csl-recorder --session <id>     serve on \\.\pipe\csl-capture-recorder-<id> (Windows)
//! csl-recorder --stdio            serve on stdin/stdout (tests, debugging)
//!   [--log-level error|warn|info|debug|trace]   (default: info, or $CSL_RECORDER_LOG)
//! DEV ONLY (feature `dev-synthetic`):
//!   --dev-synthetic-video <file.h264|.hevc> [--dev-synthetic-fps <n>] [--dev-synthetic-audio <file.aac>]
//! ```
//!
//! Logs go to stderr; stdout carries protocol frames in `--stdio` mode.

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
            "-h" | "--help" => bail!("{USAGE}"),
            other => bail!("unknown argument {other:?}\n{USAGE}"),
        }
    }
    if a.stdio == a.session.is_some() {
        bail!("exactly one of --session or --stdio is required\n{USAGE}");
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

fn main() -> std::process::ExitCode {
    let args = match parse_args(std::env::args().skip(1)) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{e:#}");
            return std::process::ExitCode::from(2);
        }
    };
    init_logging(args.log_level.as_deref());
    #[cfg(windows)]
    csl_capture::win::init_process();
    tracing::info!(version = env!("CARGO_PKG_VERSION"), "csl-recorder starting");
    match run(&args) {
        Ok(end) => {
            tracing::info!(?end, "csl-recorder exiting");
            match end {
                ServeEnd::Shutdown | ServeEnd::PeerClosed => std::process::ExitCode::SUCCESS,
                ServeEnd::ProtocolError(_) | ServeEnd::StartFailed(_) => {
                    std::process::ExitCode::FAILURE
                }
            }
        }
        Err(e) => {
            tracing::error!("{e:#}");
            std::process::ExitCode::FAILURE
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
    }
}
