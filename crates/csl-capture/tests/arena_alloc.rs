//! Review m-20: copying encoded packets through [`PacketArena`] allocates once per chunk, not
//! once per packet (the `Vec` copy it replaced in `win/mf.rs` allocated per packet).
//!
//! Same method as `latency_no_alloc.rs`: a process-global counting allocator (`stats_alloc`,
//! test-only) in its own `harness = false` binary, so no test-harness thread allocates
//! concurrently and skews the count.

use bytes::Bytes;
use csl_capture::arena::{DEFAULT_CHUNK_BYTES, PacketArena};
use stats_alloc::{INSTRUMENTED_SYSTEM, Region, StatsAlloc};
use std::alloc::System;
use std::collections::VecDeque;

#[global_allocator]
static GLOBAL: &StatsAlloc<System> = &INSTRUMENTED_SYSTEM;

/// 60 s at 60 fps.
const PACKETS: usize = 3_600;
/// What a ring holding ~10 s at 60 fps keeps alive.
const KEPT: usize = 600;

fn main() {
    // Encoder-owned output buffer stand-in, and a ring that never reallocates.
    let src = vec![0xA5u8; 256 * 1024];
    let mut ring: VecDeque<Bytes> = VecDeque::with_capacity(KEPT + 1);
    let mut arena = PacketArena::new();
    // ~22 Mbit/s: P-frames of 30-60 KiB; every 60th packet is a 150 KiB keyframe (still
    // below the 256 KiB pooled limit of the default 2 MiB chunk).
    let size = |i: usize| {
        if i.is_multiple_of(60) {
            150 * 1024
        } else {
            30 * 1024 + (i * 7919) % (30 * 1024)
        }
    };

    let region = Region::new(GLOBAL);
    let mut bytes = 0usize;
    for i in 0..PACKETS {
        let n = size(i);
        bytes += n;
        let b = arena.copy(&src[..n]);
        if ring.len() == KEPT {
            ring.pop_front();
        }
        ring.push_back(b);
    }
    let stats = region.change();
    let chunks = arena.chunks_allocated();

    // Per chunk: the chunk buffer, plus the `bytes` shared header when it is first split.
    assert!(
        stats.allocations as u64 <= 2 * chunks,
        "{stats:?} for {chunks} chunks"
    );
    assert!(
        stats.allocations < PACKETS / 10,
        "{stats:?} for {PACKETS} packets"
    );
    assert_eq!(stats.reallocations, 0, "{stats:?}");
    assert!(chunks >= 1 && chunks as usize <= bytes / DEFAULT_CHUNK_BYTES + PACKETS / 60 + 2);
    println!(
        "arena_alloc: ok ({} allocations, {} chunks for {PACKETS} packets / {} KiB; \
         a per-packet Vec copy makes {PACKETS})",
        stats.allocations,
        chunks,
        bytes / 1024
    );
}
