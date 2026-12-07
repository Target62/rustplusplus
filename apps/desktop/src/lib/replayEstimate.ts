/**
 * Replay-buffer memory sizing (P-H6). Pure arithmetic shown in Settings → Replay so players can
 * pick a memory limit that actually holds their buffer length.
 *
 * What is measured and what is not:
 * - MEASURED (BENCHMARKS.md §T2.81; Linux, glibc, synthetic packet sizes; not measured on
 *   Windows): with the production `PacketArena` the ring keeps 1.02–1.06× the encoded payload
 *   resident. In a synthetic worst case (unused chunk tails) it allocates up to 1.12×; Linux does
 *   not count those never-written tails as resident, but Windows may count them toward the commit
 *   charge (not measured). {@link RING_OVERHEAD} spans 1.02 to that 1.12 worst case (lead
 *   decision, T2.82), so the high end and the suggested limit lean to the safe side.
 * - SETTING: with CBR/VBR the video bitrate is what the player chose.
 * - ESTIMATE (not measured): with CQP the bitrate depends on the picture. We scale a fixed
 *   bits-per-pixel figure with width × height × fps, anchored at 40 Mbps for 1080p60 at QP 20
 *   (the flat figure this screen used before; Media Foundation is also given 30/60 Mbps
 *   mean/peak hints for CQP in `csl-capture`). Linear in frame rate errs high at high fps,
 *   which is the safe side for a ceiling: the cap is a limit, not a reservation.
 */
import type { AppSettings } from './contracts';
import { LIMITS } from './settingsValidation';

/**
 * Replay-ring memory / encoded payload with the T2.75 packet arena (BENCHMARKS.md §T2.81:
 * Linux, glibc, synthetic packet sizes; 3 runs per profile, deterministic).
 * - `low` 1.02: the bottom of the measured Linux resident range (1.02–1.06×).
 * - `high` 1.12: the measured allocated worst case (synthetic packet sizes that leave chunk tails
 *   unused, 1.117×). Those tails are not resident on Linux; Windows may count them toward the
 *   commit charge (not measured), so the high end uses it.
 */
export const RING_OVERHEAD = { low: 1.02, high: 1.12 } as const;

/** The QP the CQP estimate is anchored at (also the UI's default when switching to CQP). */
export const CQP_REFERENCE_QP = 20;

/** ESTIMATE: CQP bits per pixel per frame at QP 20 (40 Mbps at 1920×1080×60). */
export const CQP_BITS_PER_PIXEL = 40_000_000 / (1920 * 1080 * 60);

/** Picture size assumed for "Native" when the recorder has not reported a capture size. */
export const ASSUMED_NATIVE = { width: 1920, height: 1080 } as const;

/** Memory limit slider step and rounding unit for suggestions, MiB. */
export const CAP_STEP_MB = 256;

const MIB = 1024 * 1024;

export interface FrameSize {
  width: number;
  height: number;
}

export interface ReplayEstimate {
  /** Average / peak video bitrate (kbps). Equal for CBR and CQP. */
  videoKbps: { avg: number; peak: number };
  /** True when the video bitrate is an estimate (CQP) rather than a setting. */
  bitrateIsEstimate: boolean;
  audioKbps: number;
  /** Seconds of payload held: buffer length plus one keyframe interval kept for snapping. */
  seconds: number;
  /** Encoded payload, bytes, at the average and the peak bitrate. */
  payloadBytes: { low: number; high: number };
  /** Buffer memory, bytes: payload × ring overhead (avg × 1.02 … peak × 1.12, §T2.81). */
  residentBytes: { low: number; high: number };
  /** Smallest memory limit (MiB, slider step) that holds the high figure. */
  suggestedCapMb: number;
  /** Frame size and rate the estimate used, and where the size came from. */
  frame: FrameSize & { fps: number; source: 'settings' | 'capture' | 'assumed' };
}

/** ESTIMATE: CQP video bitrate (kbps) for a frame size and rate, at {@link CQP_REFERENCE_QP}. */
export function cqpKbpsEstimate(width: number, height: number, fps: number): number {
  return Math.round((width * height * fps * CQP_BITS_PER_PIXEL) / 1000);
}

/** Round resident bytes up to the memory-limit slider step, within the settings limits. */
export function suggestedCapMb(residentBytes: number): number {
  const mb = Math.ceil(residentBytes / MIB / CAP_STEP_MB) * CAP_STEP_MB;
  return Math.min(LIMITS.bufferMemoryMb[1], Math.max(LIMITS.bufferMemoryMb[0], mb));
}

function frameFor(s: AppSettings, capture: FrameSize | null | undefined): ReplayEstimate['frame'] {
  const fps = s.video.fps;
  const r = s.video.resolution;
  if (r.type === 'fit') return { width: r.width, height: r.height, fps, source: 'settings' };
  if (capture && capture.width > 0 && capture.height > 0) {
    return { width: capture.width, height: capture.height, fps, source: 'capture' };
  }
  return { ...ASSUMED_NATIVE, fps, source: 'assumed' };
}

/**
 * Memory the replay buffer needs for `s`. `capture` is the recorder's reported capture size,
 * used for a "Native" resolution (otherwise 1080p is assumed and flagged).
 */
export function estimateReplayMemory(s: AppSettings, capture?: FrameSize | null): ReplayEstimate {
  const frame = frameFor(s, capture);
  const rc = s.video.rate_control;
  const videoKbps =
    rc.type === 'cbr'
      ? { avg: rc.kbps, peak: rc.kbps }
      : rc.type === 'vbr'
        ? { avg: rc.target_kbps, peak: Math.max(rc.max_kbps, rc.target_kbps) }
        : (() => {
            const k = cqpKbpsEstimate(frame.width, frame.height, frame.fps);
            return { avg: k, peak: k };
          })();
  const audioKbps = s.audio.bitrate_kbps * (s.audio.separate_tracks ? 4 : 1);
  const seconds = s.replay.buffer_seconds + s.video.keyframe_interval_ms / 1000;
  const bytes = (kbps: number) => ((kbps + audioKbps) * 1000 * seconds) / 8;
  const payloadBytes = { low: bytes(videoKbps.avg), high: bytes(videoKbps.peak) };
  const residentBytes = {
    low: payloadBytes.low * RING_OVERHEAD.low,
    high: payloadBytes.high * RING_OVERHEAD.high,
  };
  return {
    videoKbps,
    bitrateIsEstimate: rc.type === 'cqp',
    audioKbps,
    seconds,
    payloadBytes,
    residentBytes,
    suggestedCapMb: suggestedCapMb(residentBytes.high),
    frame,
  };
}

export interface SizingPreset {
  label: string;
  width: number;
  height: number;
  fps: number;
}

/** Profiles the sizing guide spells out (BENCHMARKS.md hotspot H6). */
export const SIZING_PRESETS: readonly SizingPreset[] = [
  { label: '1080p60', width: 1920, height: 1080, fps: 60 },
  { label: '1440p144', width: 2560, height: 1440, fps: 144 },
  { label: '4K60', width: 3840, height: 2160, fps: 60 },
];

/**
 * Guide row for a profile at the player's buffer length and audio settings, at constant
 * quality (CQP {@link CQP_REFERENCE_QP}, estimated bitrate).
 */
export function presetEstimate(s: AppSettings, p: SizingPreset): ReplayEstimate {
  return estimateReplayMemory({
    ...s,
    video: {
      ...s.video,
      fps: p.fps,
      resolution: { type: 'fit', width: p.width, height: p.height },
      rate_control: { type: 'cqp', qp: CQP_REFERENCE_QP },
    },
  });
}

/**
 * Share of installed RAM above which a suggested memory limit gets a warning (review T77-11).
 * A judgement, not a measurement: the game, Windows and everything else need the rest, and the
 * buffer holds up to its limit for as long as it runs.
 */
export const RAM_WARN_FRACTION = 0.25;

/** Buffer-length slider step, seconds (shorter-length suggestions land on it). */
export const BUFFER_STEP_S = 10;

export interface RamCheck {
  /** Installed physical memory, bytes. */
  totalBytes: number;
  /** {@link RAM_WARN_FRACTION} of it, bytes. */
  budgetBytes: number;
  /** The suggested limit is more than the budget. */
  overBudget: boolean;
  /** The suggested limit is at least all of the installed memory. */
  exceedsRam: boolean;
  /**
   * When over budget: the longest shorter buffer length (slider step) whose suggested limit fits
   * the budget, with that limit; `null` when not over budget or not even the shortest fits.
   */
  shorter: { seconds: number; capMb: number } | null;
}

/**
 * T77-11: compare the suggested limit for `s` against installed memory. `null` when the size is
 * unknown. Advice for the UI only: nothing here changes a setting.
 */
export function checkAgainstRam(
  s: AppSettings,
  capture: FrameSize | null | undefined,
  totalBytes: number | null | undefined,
): RamCheck | null {
  if (totalBytes == null || !Number.isFinite(totalBytes) || totalBytes <= 0) return null;
  const budgetBytes = totalBytes * RAM_WARN_FRACTION;
  const capBytes = estimateReplayMemory(s, capture).suggestedCapMb * MIB;
  const overBudget = capBytes > budgetBytes;
  let shorter: RamCheck['shorter'] = null;
  if (overBudget) {
    // Largest slider step below the current length first: the estimate grows with length, so
    // the first one that fits is the longest.
    const start = Math.ceil(s.replay.buffer_seconds / BUFFER_STEP_S) * BUFFER_STEP_S;
    for (let t = start - BUFFER_STEP_S; t >= LIMITS.bufferSeconds[0]; t -= BUFFER_STEP_S) {
      const at = { ...s, replay: { ...s.replay, buffer_seconds: t } };
      const capMb = estimateReplayMemory(at, capture).suggestedCapMb;
      if (capMb * MIB <= budgetBytes) {
        shorter = { seconds: t, capMb };
        break;
      }
    }
  }
  return { totalBytes, budgetBytes, overBudget, exceedsRam: capBytes >= totalBytes, shorter };
}
