//! Per-source FIFO addressed by *timeline index* (output frames since the engine epoch).
//!
//! Writers ([`crate::sync::SourceSync`]) place resampled audio at the index its capture
//! timestamp maps to; the mixer reads fixed blocks at its cursor. Holes read as silence, data
//! that arrives for an index the mixer has already emitted is dropped ("late"), and the
//! buffered amount is hard-capped so a misbehaving source can never grow memory without bound.

use std::collections::VecDeque;

#[derive(Debug, Clone)]
pub struct TimelineFifo {
    /// Timeline index of `data` frame 0.
    start: i64,
    /// Interleaved stereo.
    data: VecDeque<f32>,
    /// Everything before this index has been consumed by the mixer.
    cursor: i64,
    max_frames: usize,
    /// Frames discarded because they arrived for already-emitted indices.
    pub late_frames: u64,
    /// Frames discarded because the buffer cap was hit.
    pub overflow_frames: u64,
    /// High-water mark of buffered frames.
    pub max_buffered_frames: usize,
}

impl TimelineFifo {
    pub fn new(cursor: i64, max_frames: usize) -> Self {
        Self {
            start: cursor,
            data: VecDeque::new(),
            cursor,
            max_frames,
            late_frames: 0,
            overflow_frames: 0,
            max_buffered_frames: 0,
        }
    }

    /// Timeline index one past the last buffered frame (or the read cursor when empty).
    pub fn end(&self) -> i64 {
        if self.data.is_empty() {
            self.cursor.max(self.start)
        } else {
            self.start + (self.data.len() / 2) as i64
        }
    }

    pub fn buffered_frames(&self) -> usize {
        self.data.len() / 2
    }

    /// Write interleaved stereo `samples` starting at timeline index `index`.
    pub fn write(&mut self, index: i64, samples: &[f32]) {
        let n = (samples.len() / 2) as i64;
        if n == 0 {
            return;
        }
        if self.data.is_empty() {
            self.start = self.cursor.max(self.start);
        }
        let end = self.end();
        let mut idx = index;
        let mut s = samples;
        if idx < end {
            let skip = end - idx;
            if skip >= n {
                self.late_frames += n as u64;
                return;
            }
            self.late_frames += skip as u64;
            s = &s[(skip as usize) * 2..];
            idx = end;
        }
        if idx > end {
            let gap = (idx - end) as usize;
            if self.data.is_empty() {
                self.start = idx;
            } else if gap >= self.max_frames {
                // Gap larger than the whole buffer: everything buffered would be evicted.
                self.overflow_frames += self.buffered_frames() as u64;
                self.data.clear();
                self.start = idx;
            } else {
                // Short hole: zero-fill so the buffer stays contiguous.
                self.data.resize(self.data.len() + gap * 2, 0.0);
            }
        }
        self.data.extend(s.iter().copied());
        let len = self.buffered_frames();
        if len > self.max_frames {
            let excess = len - self.max_frames;
            self.data.drain(..excess * 2);
            self.start += excess as i64;
            self.overflow_frames += excess as u64;
        }
        self.max_buffered_frames = self.max_buffered_frames.max(self.buffered_frames());
    }

    /// True if every frame of `[index, index + frames)` is buffered.
    pub fn covers(&self, index: i64, frames: usize) -> bool {
        !self.data.is_empty() && self.start <= index && self.end() >= index + frames as i64
    }

    /// Copy `[index, index + out.len()/2)` into `out` (holes → 0.0) and discard everything
    /// before `index + frames`. Returns the number of frames that were actually present.
    pub fn read(&mut self, index: i64, out: &mut [f32]) -> usize {
        let frames = (out.len() / 2) as i64;
        out.fill(0.0);
        let end = self.end();
        let a = index.max(self.start);
        let b = (index + frames).min(end);
        let mut present = 0;
        if b > a && !self.data.is_empty() {
            let src_from = ((a - self.start) * 2) as usize;
            let src_to = ((b - self.start) * 2) as usize;
            let dst_from = ((a - index) * 2) as usize;
            for (d, s) in out[dst_from..]
                .iter_mut()
                .zip(self.data.range(src_from..src_to))
            {
                *d = *s;
            }
            present = (b - a) as usize;
        }
        let new_cursor = index + frames;
        let drop = (new_cursor - self.start).clamp(0, (self.data.len() / 2) as i64) as usize;
        self.data.drain(..drop * 2);
        self.start += drop as i64;
        self.cursor = self.cursor.max(new_cursor);
        if self.data.is_empty() {
            self.start = self.cursor;
        }
        present
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frames(vals: &[f32]) -> Vec<f32> {
        vals.iter().flat_map(|v| [*v, *v]).collect()
    }

    #[test]
    fn contiguous_write_and_read() {
        let mut f = TimelineFifo::new(0, 1000);
        f.write(0, &frames(&[1.0, 2.0, 3.0]));
        f.write(3, &frames(&[4.0]));
        assert!(f.covers(0, 4));
        let mut out = vec![9.0; 6];
        assert_eq!(f.read(0, &mut out), 3);
        assert_eq!(out, frames(&[1.0, 2.0, 3.0]));
        assert_eq!(f.end(), 4);
    }

    #[test]
    fn holes_read_as_silence_and_late_data_is_dropped() {
        let mut f = TimelineFifo::new(0, 1000);
        f.write(2, &frames(&[1.0, 2.0]));
        f.write(6, &frames(&[5.0]));
        let mut out = vec![9.0; 16];
        assert_eq!(f.read(0, &mut out), 5);
        assert_eq!(out, frames(&[0.0, 0.0, 1.0, 2.0, 0.0, 0.0, 5.0, 0.0]));
        // Data for indices < 8 is late now.
        f.write(6, &frames(&[7.0, 7.0, 8.0]));
        assert_eq!(f.late_frames, 2);
        let mut out = vec![0.0; 2];
        f.read(8, &mut out);
        assert_eq!(out, frames(&[8.0]));
    }

    #[test]
    fn capacity_is_bounded() {
        let mut f = TimelineFifo::new(0, 100);
        for k in 0..50 {
            f.write(k * 10, &vec![0.5; 20]);
        }
        assert!(f.buffered_frames() <= 100);
        assert_eq!(f.max_buffered_frames, 100);
        assert_eq!(f.overflow_frames, 400);
        // A gap larger than the cap discards stale data instead of zero-filling forever.
        f.write(1_000_000, &vec![0.5; 20]);
        assert_eq!(f.buffered_frames(), 10);
        assert!(f.covers(1_000_000, 10));
    }
}
