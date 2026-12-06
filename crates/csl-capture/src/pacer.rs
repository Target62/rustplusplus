//! Constant-frame-rate pacing of irregular capture timestamps.
//!
//! Windows.Graphics.Capture delivers a frame only when the window content changes, at the
//! game's frame rate and with jitter. The encoder wants a steady `fps` (30–240). The pacer
//! maps every captured frame onto a fixed slot grid `t_k = origin + k·10⁶/fps` (exact integer
//! arithmetic, no drift) and decides:
//!
//! * **emit** — the frame is the first one for a new slot; encode it with pts `t_k`.
//! * **drop** — the slot it maps to was already filled (game fps > target).
//! * **duplicate** — slots that passed without a new frame (static scene, game < target)
//!   are filled by re-encoding the previous frame. Duplicates are produced both when a late
//!   frame reveals a gap ([`FramePacer::on_frame`]) and proactively by [`FramePacer::poll`]
//!   once a slot is older than a grace period, so static scenes keep the GOP cadence.
//! * **skip** — after a long stall (the recorder itself was not scheduled, system sleep),
//!   gaps larger than `max_catchup_slots` are not back-filled; the timeline simply jumps
//!   (MP4 handles variable frame durations) instead of bursting hundreds of duplicates
//!   into the encoder.
//!
//! The pacer is deterministic and allocation-free.

use csl_contracts::time::CaptureMicros;

/// Supported output frame rates.
pub const MIN_FPS: u32 = 30;
pub const MAX_FPS: u32 = 240;

/// A run of slots to fill with the previous frame. Iterates the slot pts values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SlotRange {
    origin: CaptureMicros,
    fps: u32,
    next: i64,
    end: i64,
}

impl SlotRange {
    fn empty() -> Self {
        Self {
            origin: 0,
            fps: 1,
            next: 0,
            end: 0,
        }
    }
    pub fn is_empty(&self) -> bool {
        self.next >= self.end
    }
}

impl Iterator for SlotRange {
    type Item = CaptureMicros;
    fn next(&mut self) -> Option<CaptureMicros> {
        if self.next >= self.end {
            return None;
        }
        let pts = slot_pts(self.origin, self.fps, self.next);
        self.next += 1;
        Some(pts)
    }
    fn size_hint(&self) -> (usize, Option<usize>) {
        let n = (self.end - self.next).max(0) as usize;
        (n, Some(n))
    }
}

impl ExactSizeIterator for SlotRange {}

/// Decision for one captured frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameDecision {
    /// Encode the *previous* frame again at these pts values first.
    pub duplicates: SlotRange,
    /// Encode this frame with this pts; `None` = drop the frame.
    pub emit: Option<CaptureMicros>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PacerStats {
    pub emitted: u64,
    pub duplicated: u64,
    /// Frames discarded because their slot was already filled (decimation).
    pub dropped: u64,
    /// Slots skipped after a stall (gaps in the output timeline).
    pub skipped_slots: u64,
}

#[derive(Debug, Clone)]
pub struct FramePacer {
    fps: u32,
    origin: Option<CaptureMicros>,
    last_slot: i64,
    grace_us: i64,
    max_catchup_slots: i64,
    stats: PacerStats,
}

#[inline]
fn slot_pts(origin: CaptureMicros, fps: u32, k: i64) -> CaptureMicros {
    origin + (i128::from(k) * 1_000_000).div_euclid(i128::from(fps)) as i64
}

impl FramePacer {
    /// `fps` is clamped to [`MIN_FPS`]..=[`MAX_FPS`].
    pub fn new(fps: u32) -> Self {
        let fps = fps.clamp(MIN_FPS, MAX_FPS);
        let interval = 1_000_000 / i64::from(fps);
        Self {
            fps,
            origin: None,
            last_slot: -1,
            // A frame for slot k may be stamped up to half an interval after t_k and is
            // delivered a few ms after it is stamped.
            grace_us: interval / 2 + 5_000,
            max_catchup_slots: i64::from(fps),
            stats: PacerStats::default(),
        }
    }

    /// Override the stall threshold (slots that may be back-filled at once).
    pub fn with_max_catchup_slots(mut self, slots: u32) -> Self {
        self.max_catchup_slots = i64::from(slots);
        self
    }

    pub fn fps(&self) -> u32 {
        self.fps
    }

    pub fn stats(&self) -> PacerStats {
        self.stats
    }

    /// Nominal frame interval in µs (rounded down).
    pub fn interval_us(&self) -> i64 {
        1_000_000 / i64::from(self.fps)
    }

    /// Forget the timeline (e.g. after the pipeline restarted).
    pub fn reset(&mut self) {
        self.origin = None;
        self.last_slot = -1;
    }

    fn slot_of(&self, origin: CaptureMicros, ts: CaptureMicros) -> i64 {
        // Nearest slot.
        let num = i128::from(ts - origin) * i128::from(self.fps) + 500_000;
        num.div_euclid(1_000_000) as i64
    }

    fn range(&self, origin: CaptureMicros, from: i64, to: i64) -> SlotRange {
        SlotRange {
            origin,
            fps: self.fps,
            next: from,
            end: to,
        }
    }

    /// A frame captured at `ts_us` arrived.
    pub fn on_frame(&mut self, ts_us: CaptureMicros) -> FrameDecision {
        let Some(origin) = self.origin else {
            self.origin = Some(ts_us);
            self.last_slot = 0;
            self.stats.emitted += 1;
            return FrameDecision {
                duplicates: SlotRange::empty(),
                emit: Some(ts_us),
            };
        };
        let k = self.slot_of(origin, ts_us);
        if k <= self.last_slot {
            self.stats.dropped += 1;
            return FrameDecision {
                duplicates: SlotRange::empty(),
                emit: None,
            };
        }
        let gap = k - self.last_slot - 1;
        let duplicates = if gap > self.max_catchup_slots {
            self.stats.skipped_slots += gap as u64;
            SlotRange::empty()
        } else {
            self.stats.duplicated += gap as u64;
            self.range(origin, self.last_slot + 1, k)
        };
        self.last_slot = k;
        self.stats.emitted += 1;
        FrameDecision {
            duplicates,
            emit: Some(slot_pts(origin, self.fps, k)),
        }
    }

    /// Called periodically (at least once per frame interval) with the current capture
    /// time. Returns slots that are now definitely without a new frame; the previous frame
    /// must be re-encoded at those pts values.
    pub fn poll(&mut self, now_us: CaptureMicros) -> SlotRange {
        let Some(origin) = self.origin else {
            return SlotRange::empty();
        };
        let num = i128::from(now_us - self.grace_us - origin) * i128::from(self.fps);
        let target = num.div_euclid(1_000_000) as i64;
        if target <= self.last_slot {
            return SlotRange::empty();
        }
        let gap = target - self.last_slot;
        let from = self.last_slot + 1;
        self.last_slot = target;
        if gap > self.max_catchup_slots {
            self.stats.skipped_slots += gap as u64;
            SlotRange::empty()
        } else {
            self.stats.duplicated += gap as u64;
            self.range(origin, from, target + 1)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Tiny deterministic PRNG (LCG) for jitter.
    struct Lcg(u64);
    impl Lcg {
        fn next(&mut self) -> u64 {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            self.0 >> 33
        }
        fn jitter(&mut self, max: i64) -> i64 {
            (self.next() % (2 * max as u64 + 1)) as i64 - max
        }
    }

    /// Collects every output pts and checks the timeline is strictly increasing.
    #[derive(Default)]
    struct Output {
        pts: Vec<i64>,
        dups: usize,
    }
    impl Output {
        fn take(&mut self, d: FrameDecision) {
            for p in d.duplicates {
                self.dups += 1;
                self.pts.push(p);
            }
            if let Some(p) = d.emit {
                self.pts.push(p);
            }
        }
        fn take_range(&mut self, r: SlotRange) {
            for p in r {
                self.dups += 1;
                self.pts.push(p);
            }
        }
        fn assert_monotonic(&self) {
            assert!(
                self.pts.windows(2).all(|w| w[1] > w[0]),
                "timeline must increase"
            );
        }
    }

    const T0: i64 = 123_456_789;

    #[test]
    fn exact_rate_passes_through() {
        for fps in [30, 60, 144, 240] {
            let mut p = FramePacer::new(fps);
            let mut out = Output::default();
            for k in 0..(fps as i64 * 5) {
                let ts = T0 + k * 1_000_000 / fps as i64;
                out.take(p.on_frame(ts));
                out.take_range(p.poll(ts + 100));
            }
            out.assert_monotonic();
            let s = p.stats();
            assert_eq!(s.emitted, u64::from(fps) * 5, "fps {fps}");
            assert_eq!((s.dropped, s.duplicated, s.skipped_slots), (0, 0, 0));
            // Output is exactly on the slot grid.
            assert_eq!(out.pts[1] - out.pts[0], 1_000_000 / fps as i64);
        }
    }

    #[test]
    fn jittery_input_is_regularised() {
        let mut rng = Lcg(42);
        let fps = 60;
        let mut p = FramePacer::new(fps);
        let mut out = Output::default();
        for k in 0..600i64 {
            // ±5 ms jitter on a 16.7 ms cadence.
            let ts = T0 + k * 1_000_000 / 60 + rng.jitter(5_000);
            out.take(p.on_frame(ts));
        }
        out.assert_monotonic();
        let s = p.stats();
        assert_eq!(s.emitted + s.duplicated, 600);
        assert_eq!(s.dropped, s.duplicated, "every drop is compensated");
        assert!(s.dropped < 5, "{s:?}");
        for w in out.pts.windows(2) {
            let d = w[1] - w[0];
            assert!(d == 16_666 || d == 16_667, "grid spacing {d}");
        }
    }

    #[test]
    fn decimates_when_game_is_faster() {
        let mut rng = Lcg(7);
        for (game, target) in [(144, 60), (240, 60), (300, 144), (500, 240)] {
            let mut p = FramePacer::new(target);
            let mut out = Output::default();
            let secs = 10;
            for k in 0..(game * secs) {
                let ts = T0 + k * 1_000_000 / game + rng.jitter(500);
                out.take(p.on_frame(ts));
            }
            out.assert_monotonic();
            let s = p.stats();
            let expected = target as u64 * secs as u64;
            let produced = s.emitted + s.duplicated;
            assert!(
                produced.abs_diff(expected) <= 1,
                "{game}->{target}: {produced} vs {expected} ({s:?})"
            );
            assert_eq!(s.emitted + s.dropped, (game * secs) as u64);
            assert_eq!(s.skipped_slots, 0);
        }
    }

    #[test]
    fn slower_game_gets_duplicates() {
        let mut p = FramePacer::new(60);
        let mut out = Output::default();
        for k in 0..(45 * 4) {
            out.take(p.on_frame(T0 + k * 1_000_000 / 45));
        }
        out.assert_monotonic();
        let s = p.stats();
        // 4 s of 45 fps input -> ~240 output slots, 60 of them duplicates.
        assert!((s.emitted + s.duplicated).abs_diff(239) <= 1, "{s:?}");
        assert!(s.duplicated.abs_diff(60) <= 1, "{s:?}");
    }

    #[test]
    fn static_scene_is_filled_by_poll() {
        let mut p = FramePacer::new(60);
        let mut out = Output::default();
        out.take(p.on_frame(T0));
        // Nothing new for 1 s; poll every millisecond.
        for ms in 1..=1_000 {
            out.take_range(p.poll(T0 + ms * 1_000));
        }
        out.assert_monotonic();
        let s = p.stats();
        // Slots 1..=k where t_k + grace <= 1 s; grace = 8.3 ms + 5 ms -> 59 slots.
        assert_eq!(s.duplicated, 59, "{s:?}");
        // A new frame for the next slot continues the grid.
        let d = p.on_frame(T0 + 1_000_000);
        assert!(d.duplicates.is_empty());
        assert_eq!(d.emit, Some(T0 + 1_000_000));
        // A late frame for an already duplicated slot is dropped.
        let d = p.on_frame(T0 + 500_000);
        assert_eq!(d.emit, None);
    }

    #[test]
    fn long_stall_skips_instead_of_bursting() {
        let mut p = FramePacer::new(60);
        let mut out = Output::default();
        out.take(p.on_frame(T0));
        // Recorder not scheduled for 10 s: no polls, then a frame arrives.
        let d = p.on_frame(T0 + 10_000_000);
        assert!(d.duplicates.is_empty());
        assert_eq!(d.emit, Some(T0 + 10_000_000));
        out.take(d);
        assert_eq!(p.stats().skipped_slots, 599);
        // Same through poll.
        let r = p.poll(T0 + 30_000_000);
        assert!(r.is_empty());
        assert!(p.stats().skipped_slots > 599 + 1000);
        // Short stalls within the catch-up window are back-filled.
        let mut p = FramePacer::new(60);
        p.on_frame(T0);
        let d = p.on_frame(T0 + 500_000);
        assert_eq!(d.duplicates.len(), 29);
        out.assert_monotonic();
    }

    #[test]
    fn random_event_mix_keeps_timeline_monotonic() {
        let mut rng = Lcg(99);
        for fps in [30, 60, 120, 144, 240] {
            let mut p = FramePacer::new(fps);
            let mut out = Output::default();
            let mut t = T0;
            for _ in 0..20_000 {
                t += (rng.next() % 12_000) as i64;
                if rng.next().is_multiple_of(3) {
                    out.take_range(p.poll(t));
                } else {
                    // Capture timestamps lag the clock slightly and can be out of order.
                    out.take(p.on_frame(t - (rng.next() % 3_000) as i64));
                }
            }
            out.assert_monotonic();
        }
    }

    #[test]
    fn fps_is_clamped() {
        assert_eq!(FramePacer::new(1).fps(), MIN_FPS);
        assert_eq!(FramePacer::new(1000).fps(), MAX_FPS);
    }
}
