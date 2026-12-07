//! Shared helpers for the CSL Capture performance harness (Agent 10).
//!
//! Everything here is measurement plumbing: percentile maths, `/proc` readers and a host
//! banner. Each benchmark prints the host, the build profile and the raw distribution so a
//! number in BENCHMARKS.md can be reproduced.

use std::fs;
use std::time::Instant;

/// Percentiles of a sample set (nearest-rank).
#[derive(Debug, Clone, Copy)]
pub struct Dist {
    pub n: usize,
    pub min: f64,
    pub p50: f64,
    pub p95: f64,
    pub p99: f64,
    pub p999: f64,
    pub max: f64,
    pub mean: f64,
}

impl Dist {
    pub fn of(samples: &mut [f64]) -> Dist {
        assert!(!samples.is_empty(), "no samples");
        samples.sort_by(f64::total_cmp);
        let n = samples.len();
        let q = |p: f64| {
            let rank = (p * n as f64).ceil() as usize;
            samples[rank.clamp(1, n) - 1]
        };
        Dist {
            n,
            min: samples[0],
            p50: q(0.50),
            p95: q(0.95),
            p99: q(0.99),
            p999: q(0.999),
            max: samples[n - 1],
            mean: samples.iter().sum::<f64>() / n as f64,
        }
    }

    pub fn of_u64(samples: &[u64]) -> Dist {
        let mut v: Vec<f64> = samples.iter().map(|&x| x as f64).collect();
        Dist::of(&mut v)
    }

    /// `n=.. p50=.. p95=.. p99=.. p99.9=.. max=.. mean=.. <unit>`.
    pub fn line(&self, unit: &str) -> String {
        format!(
            "n={} p50={:.1} p95={:.1} p99={:.1} p99.9={:.1} max={:.1} mean={:.1} {unit}",
            self.n, self.p50, self.p95, self.p99, self.p999, self.max, self.mean
        )
    }
}

/// Cost of one `Instant::now()` + `elapsed()` pair, ns (median of 1M readings).
pub fn timer_overhead_ns() -> f64 {
    let mut v = Vec::with_capacity(1_000_000);
    for _ in 0..1_000_000 {
        let t = Instant::now();
        v.push(t.elapsed().as_nanos() as f64);
    }
    Dist::of(&mut v).p50
}

/// Resident set size of this process in KiB (`VmRSS`).
pub fn rss_kib() -> u64 {
    proc_status_kib(None, "VmRSS:")
}

pub fn proc_status_kib(pid: Option<u32>, key: &str) -> u64 {
    let path = match pid {
        Some(p) => format!("/proc/{p}/status"),
        None => "/proc/self/status".to_string(),
    };
    fs::read_to_string(path)
        .ok()
        .and_then(|s| {
            s.lines()
                .find(|l| l.starts_with(key))
                .and_then(|l| l.split_whitespace().nth(1))
                .and_then(|v| v.parse().ok())
        })
        .unwrap_or(0)
}

/// utime+stime of `pid` in clock ticks (`/proc/<pid>/stat` fields 14 and 15).
pub fn cpu_ticks(pid: u32) -> Option<u64> {
    let s = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // comm may contain spaces/parens: split after the last ')'.
    let rest = &s[s.rfind(')')? + 2..];
    let f: Vec<&str> = rest.split_whitespace().collect();
    // Fields after ')' start at #3 (state); utime #14 -> index 11, stime #15 -> 12.
    Some(f.get(11)?.parse::<u64>().ok()? + f.get(12)?.parse::<u64>().ok()?)
}

/// `sysconf(_SC_CLK_TCK)` on Linux x86_64.
pub const CLK_TCK: f64 = 100.0;

/// Print the host banner every benchmark starts with.
pub fn host_banner() {
    let cpuinfo = fs::read_to_string("/proc/cpuinfo").unwrap_or_default();
    let model = cpuinfo
        .lines()
        .find(|l| l.starts_with("model name"))
        .and_then(|l| l.split(':').nth(1))
        .unwrap_or("?")
        .trim()
        .to_string();
    let cores = cpuinfo
        .lines()
        .filter(|l| l.starts_with("processor"))
        .count();
    let mem_kib: u64 = fs::read_to_string("/proc/meminfo")
        .ok()
        .and_then(|s| {
            s.lines()
                .find(|l| l.starts_with("MemTotal"))
                .and_then(|l| l.split_whitespace().nth(1).and_then(|v| v.parse().ok()))
        })
        .unwrap_or(0);
    let load = fs::read_to_string("/proc/loadavg").unwrap_or_default();
    println!(
        "# host: {model}, {cores} vCPU, {:.1} GiB RAM, loadavg at start: {}",
        mem_kib as f64 / 1_048_576.0,
        load.trim()
    );
    println!(
        "# build: {} profile",
        if cfg!(debug_assertions) {
            "DEBUG (invalid for benchmarks)"
        } else {
            "release"
        }
    );
}

/// Deterministic xorshift64* generator (no `rand` dependency; reproducible).
pub struct Rng(pub u64);

impl Rng {
    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// Uniform in [0, 1).
    pub fn unit(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }
}
