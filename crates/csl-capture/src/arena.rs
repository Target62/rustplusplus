//! Pooled storage for encoded packet payloads (review m-20).
//!
//! The hardware encoder hands each output sample over in a buffer the encoder owns and
//! recycles, so the payload has to be copied out before the sample is released. Copying into a
//! fresh `Vec` per packet costs one heap allocation per frame (60–240 per second). A
//! [`PacketArena`] instead copies payloads back to back into large shared chunks and hands out
//! [`Bytes`] views into them: in steady state a packet costs a `memcpy` and a reference-count
//! increment, and the heap is touched once per chunk (one buffer plus the `bytes` shared
//! header), about every 2 MiB of encoded video.
//!
//! The public packet type is unchanged (`EncodedPacket::data` stays [`Bytes`]), so the replay
//! ring, snapshots and the muxer are unaffected.
//!
//! Memory: a chunk is freed when the last packet carved from it is dropped. The ring evicts in
//! order, so at most the oldest chunk is held partly by evicted packets, and the unused tail of
//! each chunk is bounded because packets larger than 1/8 of a chunk get their own exact
//! allocation instead (usually large keyframes). Resident payload memory can therefore exceed
//! the bytes the ring accounts for by about two chunks plus an unused tail of under 1/8 of
//! every chunk (at most 1/7 of the pooled payload bytes); the tail is never written. Measured on
//! Linux in BENCHMARKS.md T2.81: 1.02-1.06x resident/payload.

use bytes::{Bytes, BytesMut};

/// Default chunk size: 2 MiB, about a third of a second of 50 Mbit/s video.
pub const DEFAULT_CHUNK_BYTES: usize = 2 * 1024 * 1024;

/// Copies encoded payloads into shared, reused chunks. See the module documentation.
#[derive(Debug)]
pub struct PacketArena {
    /// Unused remainder of the current chunk (empty until the first copy).
    buf: BytesMut,
    chunk: usize,
    chunks_allocated: u64,
}

impl Default for PacketArena {
    fn default() -> Self {
        Self::new()
    }
}

impl PacketArena {
    /// An arena with [`DEFAULT_CHUNK_BYTES`] chunks. Allocates nothing until the first copy.
    pub fn new() -> Self {
        Self::with_chunk_size(DEFAULT_CHUNK_BYTES)
    }

    /// An arena with `chunk`-byte chunks (at least 8 bytes).
    pub fn with_chunk_size(chunk: usize) -> Self {
        Self {
            buf: BytesMut::new(),
            chunk: chunk.max(8),
            chunks_allocated: 0,
        }
    }

    /// Payloads above this size bypass the arena and get their own exact allocation.
    #[inline]
    pub fn max_pooled_len(&self) -> usize {
        self.chunk / 8
    }

    /// Number of chunks allocated so far. Only the current chunk is reclaimed in place (when every
    /// view carved from it has been dropped); older chunks are freed when their last view drops.
    pub fn chunks_allocated(&self) -> u64 {
        self.chunks_allocated
    }

    /// Copy `src` into the arena and return an immutable view of the copy.
    pub fn copy(&mut self, src: &[u8]) -> Bytes {
        if src.is_empty() {
            return Bytes::new();
        }
        if src.len() > self.max_pooled_len() {
            return Bytes::copy_from_slice(src);
        }
        // `try_reclaim` succeeds without allocating when every packet carved from the current
        // chunk has been dropped (e.g. after a ring reset): the whole chunk is reused.
        if self.buf.capacity() < src.len() && !self.buf.try_reclaim(src.len()) {
            self.buf = BytesMut::with_capacity(self.chunk);
            self.chunks_allocated += 1;
        }
        self.buf.extend_from_slice(src);
        self.buf.split().freeze()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn payload(i: usize, len: usize) -> Vec<u8> {
        (0..len).map(|k| (i * 31 + k) as u8).collect()
    }

    #[test]
    fn copies_are_exact_and_share_chunks() {
        let mut arena = PacketArena::with_chunk_size(64 * 1024);
        let mut kept = Vec::new();
        for i in 0..1_000 {
            let src = payload(i, 500 + i % 700);
            let b = arena.copy(&src);
            assert_eq!(&b[..], &src[..]);
            kept.push((b, src));
        }
        // ~0.85 MB in 64 KiB chunks: one allocation per chunk, not per packet.
        let total: usize = kept.iter().map(|(b, _)| b.len()).sum();
        let chunks = arena.chunks_allocated() as usize;
        assert!(
            chunks >= total.div_ceil(64 * 1024),
            "{chunks} chunks for {total} B"
        );
        assert!(
            chunks <= total / (64 * 1024) + 2,
            "{chunks} chunks for {total} B"
        );
        // Earlier views are unaffected by later copies.
        for (b, src) in &kept {
            assert_eq!(&b[..], &src[..]);
        }
        // Consecutive packets of one chunk are adjacent in memory (no per-packet buffer).
        let (a, b) = (&kept[0].0, &kept[1].0);
        assert_eq!(a.as_ptr().wrapping_add(a.len()), b.as_ptr());
    }

    #[test]
    fn large_payloads_bypass_the_arena() {
        let mut arena = PacketArena::with_chunk_size(1024);
        assert_eq!(arena.max_pooled_len(), 128);
        let big = payload(7, 129);
        assert_eq!(&arena.copy(&big)[..], &big[..]);
        assert_eq!(arena.chunks_allocated(), 0);
        assert!(arena.copy(&[]).is_empty());
        assert_eq!(arena.chunks_allocated(), 0);
    }

    #[test]
    fn released_chunk_is_reused_held_chunk_is_not() {
        let mut arena = PacketArena::with_chunk_size(1024);
        let first: Vec<Bytes> = (0..10).map(|i| arena.copy(&payload(i, 100))).collect();
        assert_eq!(arena.chunks_allocated(), 1);
        let base = first[0].as_ptr();
        drop(first);
        // 24 B left in the chunk; every view is gone, so the chunk is reclaimed in place.
        let again = arena.copy(&payload(10, 100));
        assert_eq!(arena.chunks_allocated(), 1);
        assert_eq!(again.as_ptr(), base);

        // While a view is alive the chunk cannot be reused: a new one is allocated and the
        // live view keeps its contents.
        let held: Vec<Bytes> = (0..9).map(|i| arena.copy(&payload(i, 100))).collect();
        let next = arena.copy(&payload(99, 100));
        assert_eq!(arena.chunks_allocated(), 2);
        assert_eq!(&again[..], &payload(10, 100)[..]);
        assert_eq!(&held[8][..], &payload(8, 100)[..]);
        assert_eq!(&next[..], &payload(99, 100)[..]);
    }
}
