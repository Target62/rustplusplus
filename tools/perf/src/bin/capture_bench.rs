//! csl-capture benchmarks that are honest on Linux (dev-synthetic style data, no GPU):
//!
//! ```text
//! capture_bench ring  <fps> <mbps> [buffer_s=150] [push_s=330]   ring push/evict + memory
//! capture_bench save  <fps> <mbps> [runs=15]                      ring -> MP4 (30/60/150 s) + remux
//! ```
//!
//! Frame-size model (documented in BENCHMARKS.md): H.264, 2 s GOP, IDR = 8x the mean P frame,
//! each P frame scaled by a deterministic uniform 0.7..1.3 factor, mean bitrate = `mbps`.
//! Payloads are filler bytes behind a valid Annex-B start code and NAL header, so these
//! numbers measure buffer/mux/IO cost, not codec content. 4 AAC tracks at 160 kbit/s.
//!
//! Every packet is a separate heap allocation, like the output of a real encoder.

use bytes::Bytes;
use csl_audio::{AudioTrackConfig, SourceSet};
use csl_capture::buffer::{BufferLimits, EncodedPacket, ReplayBuffer};
use csl_capture::mux::{
    MuxAudioTrack, MuxOptions, MuxVideoTrack, VideoCodecConfig, aac, remux_without_roles,
    write_mp4, write_mp4_to,
};
use csl_contracts::clip::{AudioRole, VideoCodec};
use csl_perf::{Dist, Rng, host_banner, rss_kib, timer_overhead_ns};
use std::time::Instant;

const BASE_US: i64 = 7_000_000_000;
const AAC_FRAME_US: i64 = 21_333;
const ROLES: [AudioRole; 4] = [
    AudioRole::Mix,
    AudioRole::Game,
    AudioRole::Voice,
    AudioRole::Microphone,
];

/// Baseline-profile SPS for `w_mbs` x `h_mbs` macroblocks (same construction as the muxer tests).
fn baseline_sps(w_mbs: u32, h_mbs: u32) -> Vec<u8> {
    let mut bits: Vec<bool> = Vec::new();
    let ue = |bits: &mut Vec<bool>, v: u32| {
        let v = v + 1;
        let n = 32 - v.leading_zeros();
        bits.extend(std::iter::repeat_n(false, n as usize - 1));
        for i in (0..n).rev() {
            bits.push((v >> i) & 1 == 1);
        }
    };
    ue(&mut bits, 0);
    ue(&mut bits, 0);
    ue(&mut bits, 2);
    ue(&mut bits, 1);
    bits.push(false);
    ue(&mut bits, w_mbs - 1);
    ue(&mut bits, h_mbs - 1);
    bits.extend([true, true, false, false]);
    bits.push(true);
    while !bits.len().is_multiple_of(8) {
        bits.push(false);
    }
    let mut out = vec![0x67, 66, 0xc0, 10];
    for chunk in bits.chunks(8) {
        out.push(chunk.iter().fold(0u8, |acc, &b| (acc << 1) | u8::from(b)));
    }
    out
}

fn video_config() -> VideoCodecConfig {
    VideoCodecConfig::from_parameter_sets(
        VideoCodec::H264,
        vec![baseline_sps(120, 68), vec![0x68, 0xce, 0x3c, 0x80]],
    )
    .expect("config")
}

fn audio_config(role: AudioRole) -> AudioTrackConfig {
    AudioTrackConfig {
        role,
        sample_rate: 48_000,
        channels: 2,
        bitrate_kbps: 160,
        audio_specific_config: aac::aac_lc_asc(48_000, 2),
        priming_samples: 1024,
    }
}

fn au(key: bool, len: usize) -> Bytes {
    let mut v = vec![0, 0, 0, 1, if key { 0x65 } else { 0x41 }];
    v.resize(len.max(8), 0xab);
    Bytes::from(v)
}

/// Deterministic packet source producing interleaved video + 4 audio tracks.
struct Source {
    fps: i64,
    gop: i64,
    p_mean: f64,
    frame_us: i64,
    i: i64,
    next_audio: [i64; 4],
    rng: Rng,
    queue: std::collections::VecDeque<EncodedPacket>,
}

impl Source {
    fn new(fps: u32, mbps: f64) -> Self {
        let fps = i64::from(fps);
        let gop = 2 * fps;
        let gop_bytes = mbps * 1e6 / 8.0 * 2.0;
        Source {
            fps,
            gop,
            p_mean: gop_bytes / (gop as f64 + 7.0),
            frame_us: 1_000_000 / fps,
            i: 0,
            next_audio: [0; 4],
            rng: Rng(0x9E37_79B9_7F4A_7C15),
            queue: Default::default(),
        }
    }

    fn next(&mut self) -> EncodedPacket {
        if let Some(p) = self.queue.pop_front() {
            return p;
        }
        let pts = BASE_US + self.i * self.frame_us;
        let key = self.i % self.gop == 0;
        let size = if key {
            8.0 * self.p_mean
        } else {
            self.p_mean * (0.7 + 0.6 * self.rng.unit())
        };
        let video = EncodedPacket {
            track: 0,
            pts_us: pts,
            dts_us: pts,
            duration_us: self.frame_us,
            keyframe: key,
            data: au(key, size as usize),
            sources: SourceSet::EMPTY,
        };
        for t in 0..4 {
            while BASE_US + self.next_audio[t] * AAC_FRAME_US <= pts {
                let ts = BASE_US + self.next_audio[t] * AAC_FRAME_US;
                self.queue.push_back(EncodedPacket {
                    track: t as u32 + 1,
                    pts_us: ts,
                    dts_us: ts,
                    duration_us: AAC_FRAME_US,
                    keyframe: true,
                    data: Bytes::from(vec![0x21u8; 426]),
                    sources: SourceSet::EMPTY,
                });
                self.next_audio[t] += 1;
            }
        }
        self.i += 1;
        self.queue.push_back(video);
        self.queue.pop_front().expect("packet")
    }

    #[allow(dead_code)]
    fn fps(&self) -> i64 {
        self.fps
    }
}

fn new_ring(buffer_s: i64) -> ReplayBuffer {
    let mut ring = ReplayBuffer::new(BufferLimits {
        max_duration_us: buffer_s * 1_000_000,
        max_bytes: 4096 * 1024 * 1024,
    });
    ring.set_video_config(video_config());
    for (t, r) in ROLES.iter().enumerate() {
        ring.set_audio_config(t as u32 + 1, audio_config(*r));
    }
    ring
}

fn ring_bench(fps: u32, mbps: f64, buffer_s: i64, push_s: i64) {
    println!(
        "## ring: {fps} fps, {mbps} Mbit/s H.264 (2 s GOP, IDR=8x P, +-30 % P jitter), 4 AAC tracks 160 kbit/s, buffer {buffer_s} s, pushes {push_s} s"
    );
    let overhead = timer_overhead_ns();
    println!("# timer overhead (Instant+elapsed, median): {overhead:.0} ns (subtracted below)");
    let rss0 = rss_kib();
    let mut ring = new_ring(buffer_s);
    let mut src = Source::new(fps, mbps);
    let mut vid = Vec::new();
    let mut key = Vec::new();
    let mut aud = Vec::new();
    let mut evict_marks = (0u64, 0u64);
    let mut warm_rss = 0u64;
    let mut peak_rss = 0u64;
    let total_video = i64::from(fps) * push_s;
    let mut pushed_video = 0i64;
    let wall = Instant::now();
    while pushed_video < total_video {
        let p = src.next(); // generation (alloc + fill) is not timed
        let is_video = p.track == 0;
        let is_key = p.keyframe && is_video;
        let t = Instant::now();
        ring.push(p).expect("push");
        let ns = (t.elapsed().as_nanos() as f64 - overhead).max(0.0);
        // Only steady state (buffer already full once) counts for the distribution.
        let steady = ring.stats().evicted_gops > 0;
        if steady {
            if evict_marks.0 == 0 {
                evict_marks.0 = pushed_video as u64;
                warm_rss = rss_kib();
            }
            if is_key {
                key.push(ns);
            } else if is_video {
                vid.push(ns);
            } else {
                aud.push(ns);
            }
        }
        if is_video {
            pushed_video += 1;
            if pushed_video % (i64::from(fps) * 5) == 0 {
                peak_rss = peak_rss.max(rss_kib());
            }
        }
    }
    let wall_s = wall.elapsed().as_secs_f64();
    let st = ring.stats();
    let rss1 = rss_kib();
    println!(
        "steady-state samples start after video frame {} (buffer first full)",
        evict_marks.0
    );
    println!("push (video P-frame):   {}", Dist::of(&mut vid).line("ns"));
    println!(
        "push (video keyframe, evicts a GOP): {}",
        Dist::of(&mut key).line("ns")
    );
    println!("push (audio AU):        {}", Dist::of(&mut aud).line("ns"));
    let dv = Dist::of(&mut vid);
    let da = Dist::of(&mut aud);
    // ns of push work per second: fps video pushes + 4 tracks x 46.875 audio AUs/s.
    let cpu = f64::from(fps) * dv.mean + 4.0 * (1e6 / AAC_FRAME_US as f64) * da.mean;
    println!(
        "ring CPU at real-time rate (mean push cost x pushes/s, excl. keyframe spikes): {:.3} ms/s = {:.4} % of one core",
        cpu / 1e6,
        cpu / 1e9 * 100.0
    );
    println!(
        "ring state: {} video + {} audio packets, {:.1} MiB payload, {:.1} s buffered, evicted GOPs {}, overflow resets {}",
        st.video_packets,
        st.audio_packets,
        st.bytes as f64 / 1_048_576.0,
        st.duration_us() as f64 / 1e6,
        st.evicted_gops,
        st.overflow_resets
    );
    println!(
        "RSS: before {:.1} MiB, at first-full {:.1} MiB, peak sampled {:.1} MiB, end {:.1} MiB; end - before = {:.1} MiB ({:.2}x payload)",
        rss0 as f64 / 1024.0,
        warm_rss as f64 / 1024.0,
        peak_rss as f64 / 1024.0,
        rss1 as f64 / 1024.0,
        (rss1 - rss0) as f64 / 1024.0,
        (rss1 - rss0) as f64 / (st.bytes as f64 / 1024.0)
    );
    println!(
        "per-packet bookkeeping: sizeof(EncodedPacket)={} B; wall {wall_s:.1} s (generation included)",
        std::mem::size_of::<EncodedPacket>()
    );
    // Snapshot lock-hold time at this buffer size.
    let end = ring.video_end_us().expect("end");
    let mut snap_us = Vec::new();
    for _ in 0..200 {
        let t = Instant::now();
        let s = ring.snapshot(end - 30_000_000, end).expect("snap");
        snap_us.push(t.elapsed().as_nanos() as f64 / 1e3);
        std::hint::black_box(&s);
    }
    println!(
        "snapshot of last 30 s ({} video pkts): {}",
        ring.snapshot(end - 30_000_000, end).expect("s").video.len(),
        Dist::of(&mut snap_us).line("us")
    );
}

fn save_bench(fps: u32, mbps: f64, runs: usize) {
    println!(
        "## save-clip: {fps} fps, {mbps} Mbit/s H.264, 4 AAC tracks, faststart MP4, {runs} runs per duration"
    );
    let mut ring = new_ring(150);
    let mut src = Source::new(fps, mbps);
    let want = i64::from(fps) * 165;
    let mut v = 0;
    while v < want {
        let p = src.next();
        if p.track == 0 {
            v += 1;
        }
        ring.push(p).expect("push");
    }
    let st = ring.stats();
    println!(
        "buffer: {:.1} s, {:.0} MiB",
        st.duration_us() as f64 / 1e6,
        st.bytes as f64 / 1_048_576.0
    );
    let end = ring.video_end_us().expect("end");
    let vcfg = video_config();
    let dir = tempfile::tempdir_in(std::env::var("CSL_PERF_DIR").unwrap_or_else(|_| "/tmp".into()))
        .expect("tempdir");
    for secs in [30i64, 60, 150] {
        let n = if secs == 150 { runs.min(7) } else { runs };
        let (mut t_snap, mut t_mem, mut t_file, mut t_total, mut t_remux, mut rx_mbs) =
            (vec![], vec![], vec![], vec![], vec![], vec![]);
        let mut size = 0u64;
        for i in 0..n {
            let t0 = Instant::now();
            let snap = ring
                .snapshot(end - secs * 1_000_000, end)
                .expect("snapshot");
            let t_s = t0.elapsed();
            let audio: Vec<MuxAudioTrack<'_>> = snap
                .audio
                .iter()
                .map(|a| MuxAudioTrack {
                    config: a.config.as_deref().expect("audio cfg"),
                    packets: &a.packets,
                })
                .collect();
            let video = MuxVideoTrack {
                config: &vcfg,
                packets: &snap.video,
            };
            // (a) mux into memory: isolates muxing CPU from the disk.
            let mut sink = Vec::with_capacity(1 << 20);
            let t1 = Instant::now();
            write_mp4_to(&mut sink, video, &audio, &MuxOptions::default()).expect("mux mem");
            let mem = t1.elapsed();
            drop(sink);
            // (b) the real save path: .part, fsync, rename.
            let path = dir.path().join(format!("clip_{secs}_{i}.mp4"));
            let t2 = Instant::now();
            let sum = write_mp4(&path, video, &audio, &MuxOptions::default()).expect("mux file");
            let file = t2.elapsed();
            size = sum.size_bytes;
            t_snap.push(t_s.as_secs_f64() * 1e3);
            t_mem.push(mem.as_secs_f64() * 1e3);
            t_file.push(file.as_secs_f64() * 1e3);
            t_total.push((t_s + file).as_secs_f64() * 1e3);
            // remux_without_roles: strip Voice + Microphone (the upload path).
            let dst = dir.path().join(format!("up_{secs}_{i}.mp4"));
            let t3 = Instant::now();
            let info = remux_without_roles(&path, &dst, &[AudioRole::Voice, AudioRole::Microphone])
                .expect("remux");
            let rx = t3.elapsed();
            t_remux.push(rx.as_secs_f64() * 1e3);
            rx_mbs.push(sum.size_bytes as f64 / 1e6 / rx.as_secs_f64());
            assert_eq!(info.dropped.len(), 2);
            let _ = std::fs::remove_file(&dst);
            let _ = std::fs::remove_file(&path);
        }
        println!(
            "-- {secs:>3} s clip ({:.0} MB, {} video frames)",
            size as f64 / 1e6,
            fps as i64 * secs
        );
        println!(
            "   snapshot (lock hold):         {}",
            Dist::of(&mut t_snap).line("ms")
        );
        println!(
            "   mux -> memory:                {}",
            Dist::of(&mut t_mem).line("ms")
        );
        println!(
            "   mux -> file (fsync+rename):   {}",
            Dist::of(&mut t_file).line("ms")
        );
        println!(
            "   save latency (snapshot+file): {}",
            Dist::of(&mut t_total).line("ms")
        );
        println!(
            "   remux_without_roles (file):   {}",
            Dist::of(&mut t_remux).line("ms")
        );
        println!(
            "   remux throughput (src bytes): {}",
            Dist::of(&mut rx_mbs).line("MB/s")
        );
    }
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    host_banner();
    let num = |i: usize, d: f64| a.get(i).and_then(|s| s.parse().ok()).unwrap_or(d);
    match a.get(1).map(String::as_str) {
        Some("ring") => ring_bench(
            num(2, 60.0) as u32,
            num(3, 60.0),
            num(4, 150.0) as i64,
            num(5, 330.0) as i64,
        ),
        Some("save") => save_bench(num(2, 60.0) as u32, num(3, 60.0), num(4, 15.0) as usize),
        _ => eprintln!(
            "usage: capture_bench ring <fps> <mbps> [buffer_s] [push_s] | save <fps> <mbps> [runs]"
        ),
    }
}
