import { describe, expect, it } from 'vitest';
import defaults from './__fixtures__/app_settings.default.json';
import type { AppSettings, RateControl } from './contracts';
import {
  RAM_WARN_FRACTION,
  RING_OVERHEAD,
  SIZING_PRESETS,
  checkAgainstRam,
  cqpKbpsEstimate,
  estimateReplayMemory,
  presetEstimate,
  suggestedCapMb,
} from './replayEstimate';

const MIB = 1024 * 1024;
const base = () => structuredClone(defaults) as unknown as AppSettings;
const withRc = (rate_control: RateControl, patch: Partial<AppSettings['video']> = {}) => {
  const s = base();
  s.video = { ...s.video, ...patch, rate_control };
  return s;
};

describe('replay memory estimate (P-H6)', () => {
  it('uses the T2.81 ring overhead: 1.02× resident low end, 1.12× allocated worst case', () => {
    expect(RING_OVERHEAD).toEqual({ low: 1.02, high: 1.12 });
  });

  it('CBR: bitrate × (length + one keyframe interval) × overhead, not an estimate', () => {
    const s = withRc({ type: 'cbr', kbps: 50_000 });
    const e = estimateReplayMemory(s);
    // 4 AAC tracks × 160 kbps; 150 s + 1 s keyframe interval.
    const payload = ((50_000 + 640) * 1000 * 151) / 8;
    expect(e.bitrateIsEstimate).toBe(false);
    expect(e.audioKbps).toBe(640);
    expect(e.seconds).toBe(151);
    expect(e.payloadBytes).toEqual({ low: payload, high: payload });
    expect(e.residentBytes.low).toBeCloseTo(payload * 1.02);
    expect(e.residentBytes.high).toBeCloseTo(payload * 1.12);
  });

  it('VBR: target bitrate for the low end, peak bitrate for the high end and the suggestion', () => {
    const e = estimateReplayMemory(base()); // VBR 30 / 45 Mbps, 150 s
    expect(e.videoKbps).toEqual({ avg: 30_000, peak: 45_000 });
    expect(e.residentBytes.low).toBeCloseTo((((30_000 + 640) * 1000 * 151) / 8) * 1.02);
    expect(e.residentBytes.high).toBeCloseTo((((45_000 + 640) * 1000 * 151) / 8) * 1.12);
    // The default 1 GiB cap holds the default profile even at its peak.
    expect(e.residentBytes.high).toBeLessThan(1024 * MIB);
    expect(e.suggestedCapMb).toBe(1024);
  });

  it('CQP: the bitrate is an estimate that scales with resolution × frame rate', () => {
    expect(cqpKbpsEstimate(1920, 1080, 60)).toBe(40_000);
    expect(cqpKbpsEstimate(1920, 1080, 120)).toBe(80_000);
    expect(cqpKbpsEstimate(3840, 2160, 60)).toBe(160_000);
    expect(cqpKbpsEstimate(2560, 1440, 144)).toBe(170_667);

    const fit = withRc(
      { type: 'cqp', qp: 20 },
      { fps: 144, resolution: { type: 'fit', width: 2560, height: 1440 } },
    );
    const e = estimateReplayMemory(fit);
    expect(e.bitrateIsEstimate).toBe(true);
    expect(e.videoKbps).toEqual({ avg: 170_667, peak: 170_667 });
    expect(e.frame).toEqual({ width: 2560, height: 1440, fps: 144, source: 'settings' });
  });

  it('CQP at Native: uses the reported capture size, else assumes 1080p and says so', () => {
    const s = withRc({ type: 'cqp', qp: 20 }, { fps: 60, resolution: { type: 'native' } });
    expect(estimateReplayMemory(s).frame).toEqual({
      width: 1920,
      height: 1080,
      fps: 60,
      source: 'assumed',
    });
    expect(estimateReplayMemory(s, { width: 0, height: 0 }).frame.source).toBe('assumed');
    const live = estimateReplayMemory(s, { width: 3840, height: 2160 });
    expect(live.frame).toEqual({ width: 3840, height: 2160, fps: 60, source: 'capture' });
    expect(live.videoKbps.avg).toBe(160_000);
  });

  it('separate tracks off: one audio track', () => {
    const s = base();
    s.audio = { ...s.audio, separate_tracks: false };
    expect(estimateReplayMemory(s).audioKbps).toBe(160);
  });

  it('suggests the next 256 MiB slider step, within the settings limits', () => {
    expect(suggestedCapMb(1)).toBe(256);
    expect(suggestedCapMb(256 * MIB)).toBe(256);
    expect(suggestedCapMb(256 * MIB + 1)).toBe(512);
    expect(suggestedCapMb(3361 * MIB)).toBe(3584);
    expect(suggestedCapMb(64 * 1024 * MIB)).toBe(16_384);
  });

  it('spells out 1440p144 and 4K60: both need more than the default 1 GiB (hotspot H6)', () => {
    const s = base(); // 150 s buffer, 4 audio tracks
    expect(SIZING_PRESETS.map((p) => p.label)).toEqual(['1080p60', '1440p144', '4K60']);
    const [p1080, p1440, p4k] = SIZING_PRESETS.map((p) => presetEstimate(s, p));
    expect(p1080?.suggestedCapMb).toBe(1024);
    expect(p1440?.residentBytes.high).toBeGreaterThan(1024 * MIB);
    expect(p1440?.suggestedCapMb).toBe(3584);
    expect(p4k?.residentBytes.high).toBeGreaterThan(1024 * MIB);
    expect(p4k?.suggestedCapMb).toBe(3328);
    // Guide rows are always constant-quality estimates, whatever the player's rate control.
    expect(p1440?.bitrateIsEstimate).toBe(true);
  });

  it('scales with buffer length', () => {
    const s = base();
    s.replay = { ...s.replay, buffer_seconds: 600 };
    const p4k = SIZING_PRESETS.find((p) => p.label === '4K60');
    if (!p4k) throw new Error('4K60 preset missing');
    const e = presetEstimate(s, p4k);
    expect(e.seconds).toBe(601);
    expect(e.suggestedCapMb).toBe(Math.ceil(e.residentBytes.high / MIB / 256) * 256);
    expect(e.suggestedCapMb).toBeLessThanOrEqual(16_384);
  });
});

describe('memory limit vs installed RAM (T77-11)', () => {
  const GIB = 1024 * MIB;
  /** 4K60 at CQP 20 (160 Mbps estimate) with a 600 s buffer: the review's example. */
  const big = () => {
    const s = withRc(
      { type: 'cqp', qp: 20 },
      { fps: 60, resolution: { type: 'fit', width: 3840, height: 2160 } },
    );
    s.replay = { ...s.replay, buffer_seconds: 600 };
    return s;
  };

  it('needs a known, positive size', () => {
    expect(checkAgainstRam(base(), null, null)).toBeNull();
    expect(checkAgainstRam(base(), null, undefined)).toBeNull();
    expect(checkAgainstRam(base(), null, 0)).toBeNull();
    expect(checkAgainstRam(base(), null, Number.NaN)).toBeNull();
  });

  it('defaults on a 16 GiB PC: well within a quarter, nothing to suggest', () => {
    expect(RAM_WARN_FRACTION).toBe(0.25);
    expect(checkAgainstRam(base(), null, 16 * GIB)).toEqual({
      totalBytes: 16 * GIB,
      budgetBytes: 4 * GIB,
      overBudget: false,
      exceedsRam: false,
      shorter: null,
    });
  });

  it('4K60 for 10 minutes on 16 GiB: over a quarter; 3:00 is the longest length that fits', () => {
    const s = big();
    // 160.64 Mbps × 601 s × 1.12 = 12.6 GiB → 13 056 MiB suggested.
    expect(estimateReplayMemory(s).suggestedCapMb).toBe(13_056);
    const r = checkAgainstRam(s, null, 16 * GIB);
    expect(r?.overBudget).toBe(true);
    expect(r?.exceedsRam).toBe(false);
    expect(r?.shorter).toEqual({ seconds: 180, capMb: 4096 });
    // The next step up would not fit.
    const at190 = { ...s, replay: { ...s.replay, buffer_seconds: 190 } };
    expect(estimateReplayMemory(at190).suggestedCapMb * MIB).toBeGreaterThan(4 * GIB);
  });

  it('flags a suggestion that is at least all of the RAM', () => {
    const r = checkAgainstRam(big(), null, 8 * GIB);
    expect(r?.exceedsRam).toBe(true);
    expect(r?.shorter).toEqual({ seconds: 90, capMb: 2048 });
  });

  it('suggests only lengths below the current one, on the 10 s slider step', () => {
    const s = big();
    s.replay = { ...s.replay, buffer_seconds: 195 };
    expect(checkAgainstRam(s, null, 16 * GIB)?.shorter).toEqual({ seconds: 180, capMb: 4096 });
    s.replay = { ...s.replay, buffer_seconds: 185 };
    // 185 s itself fits (4096 MiB): not over budget, so no shorter length.
    expect(checkAgainstRam(s, null, 16 * GIB)).toMatchObject({ overBudget: false, shorter: null });
  });

  it('no shorter length when even 10 s needs more than the budget', () => {
    const r = checkAgainstRam(big(), null, 0.5 * GIB);
    expect(r).toMatchObject({ overBudget: true, exceedsRam: true, shorter: null });
  });

  it('uses the capture size for Native, like the estimate', () => {
    const s = withRc({ type: 'cqp', qp: 20 }, { fps: 60, resolution: { type: 'native' } });
    s.replay = { ...s.replay, buffer_seconds: 600 };
    // 1080p assumed: 40.64 Mbps × 601 s × 1.12 → 3.2 GiB, inside a quarter of 16 GiB.
    expect(checkAgainstRam(s, null, 16 * GIB)?.overBudget).toBe(false);
    expect(checkAgainstRam(s, { width: 3840, height: 2160 }, 16 * GIB)?.shorter).toEqual({
      seconds: 180,
      capMb: 4096,
    });
  });
});
