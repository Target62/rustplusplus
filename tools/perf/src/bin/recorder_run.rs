//! Steady-state RSS / CPU of the real `csl-recorder` process (dev-synthetic backend).
//!
//! ```text
//! recorder_run <csl-recorder> <video.h264> <audio.aac> <fps> <duration_s> [sample_s=5] [buffer_s=150] [mem_mb=2048]
//! ```
//!
//! Drives the real IPC protocol over stdio (Configure, StartBuffer, periodic GetStatus), samples
//! `/proc/<pid>` every `sample_s`, then asks for one SaveClip so the muxer path is exercised
//! after the soak. The synthetic backend replays a pre-encoded elementary stream; no capture,
//! GPU or encoder is involved, so this measures the recorder's own pipeline cost
//! (pacing, ring buffer, audio feed, IPC), NOT game or encoder impact.
//!
//! Output: CSV rows `t_s,rss_kib,cpu_pct,threads,buffered_ms,buffered_bytes,fps_actual,dropped`
//! then a summary with the least-squares RSS slope over the steady-state window.

use csl_capture::ipc::{FrameReader, write_frame};
use csl_contracts::ids::ClipId;
use csl_contracts::recorder::{
    RecorderCommand, RecorderConfig, RecorderEvent, RecorderRequest, RecorderStatus,
    SaveClipRequest,
};
use csl_contracts::settings::{ReplaySettings, VideoSettings};
use csl_perf::{CLK_TCK, Dist, cpu_ticks, host_banner, proc_status_kib};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Default)]
struct Shared {
    status: Option<RecorderStatus>,
    clock: Option<(i64, i64)>,
    saved: Option<String>,
    status_events: u64,
}

fn slope(points: &[(f64, f64)]) -> (f64, f64) {
    let n = points.len() as f64;
    let (sx, sy): (f64, f64) = points
        .iter()
        .fold((0.0, 0.0), |a, p| (a.0 + p.0, a.1 + p.1));
    let (mx, my) = (sx / n, sy / n);
    let sxx: f64 = points.iter().map(|p| (p.0 - mx).powi(2)).sum();
    let sxy: f64 = points.iter().map(|p| (p.0 - mx) * (p.1 - my)).sum();
    let syy: f64 = points.iter().map(|p| (p.1 - my).powi(2)).sum();
    let b = sxy / sxx;
    let r2 = if syy == 0.0 {
        0.0
    } else {
        sxy * sxy / (sxx * syy)
    };
    (b, r2)
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    if a.len() < 6 {
        eprintln!(
            "usage: recorder_run <csl-recorder> <video.h264> <audio.aac> <fps> <duration_s> [sample_s] [buffer_s] [mem_mb]"
        );
        std::process::exit(2);
    }
    let fps: u32 = a[4].parse().expect("fps");
    let duration: f64 = a[5].parse().expect("duration");
    let sample_s: f64 = a.get(6).and_then(|s| s.parse().ok()).unwrap_or(5.0);
    let buffer_s: u32 = a.get(7).and_then(|s| s.parse().ok()).unwrap_or(150);
    let mem_mb: u32 = a.get(8).and_then(|s| s.parse().ok()).unwrap_or(2048);
    host_banner();
    println!(
        "# recorder_run: fps {fps}, duration {duration} s, sample {sample_s} s, replay buffer {buffer_s} s / {mem_mb} MiB cap, video {}, audio {}",
        a[2], a[3]
    );
    let out_dir = tempfile::tempdir().expect("tempdir");
    let crash_dir = tempfile::tempdir().expect("tempdir");
    let mut child = Command::new(&a[1])
        .args(["--stdio", "--log-level", "warn"])
        .args(["--dev-synthetic-video", &a[2]])
        .args(["--dev-synthetic-fps", &fps.to_string()])
        .args(["--dev-synthetic-audio", &a[3]])
        .env("CSL_CRASH_DIR", crash_dir.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .expect("spawn csl-recorder");
    let pid = child.id();
    let mut stdin = child.stdin.take().expect("stdin");
    let stdout = child.stdout.take().expect("stdout");
    let shared = Arc::new(Mutex::new(Shared::default()));
    let sh = shared.clone();
    let reader = std::thread::spawn(move || {
        let mut r = FrameReader::new(stdout);
        while let Ok(Some(ev)) = r.read_event() {
            let mut s = sh.lock().expect("lock");
            match ev {
                RecorderEvent::Status { status, .. } => {
                    s.status_events += 1;
                    s.status = Some(status);
                }
                RecorderEvent::Clock {
                    unix_ms,
                    capture_us,
                    ..
                } => s.clock = Some((unix_ms, capture_us)),
                RecorderEvent::ClipSaved {
                    path, size_bytes, ..
                } => s.saved = Some(format!("saved {path} ({size_bytes} bytes)")),
                RecorderEvent::ClipFailed { error, .. } => {
                    s.saved = Some(format!("FAILED {error:?}"))
                }
                RecorderEvent::Nack { error, request_id } => {
                    eprintln!("NACK {request_id}: {error:?}")
                }
                RecorderEvent::Error { error } => eprintln!("recorder error: {error:?}"),
                _ => {}
            }
        }
    });
    let send = |stdin: &mut std::process::ChildStdin, id: u64, command: RecorderCommand| {
        write_frame(
            stdin,
            &RecorderRequest {
                request_id: id,
                command,
            },
        )
        .expect("write frame");
    };
    let config = RecorderConfig {
        video: VideoSettings {
            fps,
            ..VideoSettings::default()
        },
        audio: Default::default(),
        replay: ReplaySettings {
            enabled: true,
            buffer_seconds: buffer_s,
            max_memory_mb: mem_mb,
        },
    };
    send(&mut stdin, 1, RecorderCommand::Configure { config });
    std::thread::sleep(Duration::from_millis(300));
    send(&mut stdin, 2, RecorderCommand::StartBuffer);

    println!("t_s,rss_kib,cpu_pct,threads,buffered_ms,buffered_bytes,fps_actual,dropped");
    let start = Instant::now();
    let mut last_ticks = cpu_ticks(pid).unwrap_or(0);
    let mut last_t = 0.0f64;
    let mut rows: Vec<(f64, f64, f64)> = Vec::new(); // t, rss, cpu
    let mut id = 10u64;
    while start.elapsed().as_secs_f64() < duration {
        std::thread::sleep(Duration::from_secs_f64(sample_s));
        let t = start.elapsed().as_secs_f64();
        let ticks = cpu_ticks(pid).unwrap_or(last_ticks);
        let cpu = (ticks - last_ticks) as f64 / CLK_TCK / (t - last_t) * 100.0;
        last_ticks = ticks;
        last_t = t;
        id += 1;
        send(&mut stdin, id, RecorderCommand::GetStatus);
        let rss = proc_status_kib(Some(pid), "VmRSS:");
        let threads = proc_status_kib(Some(pid), "Threads:");
        let st = shared
            .lock()
            .expect("lock")
            .status
            .clone()
            .unwrap_or_default();
        println!(
            "{t:.1},{rss},{cpu:.2},{threads},{},{},{:.1},{}",
            st.buffered_ms, st.buffered_bytes, st.fps_actual, st.frames_dropped
        );
        rows.push((t, rss as f64, cpu));
    }
    let hwm = proc_status_kib(Some(pid), "VmHWM:");
    // Save one clip after the soak (30 s ending now).
    send(&mut stdin, 900, RecorderCommand::GetClock);
    std::thread::sleep(Duration::from_millis(500));
    let clock = shared.lock().expect("lock").clock;
    if let Some((_, now_us)) = clock {
        let path = out_dir.path().join("soak.mp4");
        let t0 = Instant::now();
        send(
            &mut stdin,
            901,
            RecorderCommand::SaveClip {
                request: SaveClipRequest {
                    clip_id: ClipId::new(),
                    start_us: now_us - 60_000_000,
                    end_us: now_us - 1_000_000,
                    output_path: path.to_string_lossy().into_owned(),
                },
            },
        );
        for _ in 0..600 {
            std::thread::sleep(Duration::from_millis(100));
            if shared.lock().expect("lock").saved.is_some() {
                break;
            }
        }
        println!(
            "# SaveClip(59 s, via IPC, incl. saver thread): {} in {:.2} s",
            shared
                .lock()
                .expect("lock")
                .saved
                .clone()
                .unwrap_or_default(),
            t0.elapsed().as_secs_f64()
        );
    }
    let st = shared
        .lock()
        .expect("lock")
        .status
        .clone()
        .unwrap_or_default();
    println!(
        "# final status: state {:?}, encoder {:?}, {}x{}, fps_actual {:.1}, frames_dropped {}, buffered {} ms / {:.0} MiB, encode_latency {} us, status events {}",
        st.state,
        st.encoder,
        st.capture_width,
        st.capture_height,
        st.fps_actual,
        st.frames_dropped,
        st.buffered_ms,
        st.buffered_bytes as f64 / 1_048_576.0,
        st.encode_latency_us,
        shared.lock().expect("lock").status_events
    );
    send(&mut stdin, 999, RecorderCommand::Shutdown);
    drop(stdin);
    let _ = child.wait();
    let _ = reader.join();

    // Summary. Fill phase = until the buffer holds buffer_s; steady = afterwards (+30 s margin).
    let fill_end = f64::from(buffer_s) + 30.0;
    let steady: Vec<&(f64, f64, f64)> = rows.iter().filter(|r| r.0 >= fill_end).collect();
    let mut cpu_all: Vec<f64> = rows.iter().skip(1).map(|r| r.2).collect();
    println!("# summary");
    if !cpu_all.is_empty() {
        println!(
            "CPU % of one core, all samples (excl. first): {}",
            Dist::of(&mut cpu_all).line("%")
        );
    }
    if steady.len() >= 6 {
        let mut cpu: Vec<f64> = steady.iter().map(|r| r.2).collect();
        let pts: Vec<(f64, f64)> = steady.iter().map(|r| (r.0 / 60.0, r.1)).collect();
        let (b, r2) = slope(&pts);
        let rss_min = pts.iter().map(|p| p.1).fold(f64::MAX, f64::min);
        let rss_max = pts.iter().map(|p| p.1).fold(0.0, f64::max);
        println!(
            "steady state (t >= {fill_end:.0} s, {} samples): CPU {}",
            steady.len(),
            Dist::of(&mut cpu).line("%")
        );
        println!(
            "steady-state RSS: min {:.1} MiB, max {:.1} MiB; least-squares slope {b:.1} KiB/min (R^2 {r2:.3}); VmHWM {:.1} MiB",
            rss_min / 1024.0,
            rss_max / 1024.0,
            hwm as f64 / 1024.0
        );
    }
}
