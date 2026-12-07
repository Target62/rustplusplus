import { describe, expect, it } from 'vitest';
import { acceleratorFromEvent } from '../components/HotkeyInput';
import {
  describeKinds,
  formatBytes,
  formatClock,
  formatDuration,
  formatEta,
  formatKbps,
  formatLatencyHistogram,
  formatLatencyUs,
  formatRelative,
  kindLabel,
  trackVoiceNote,
  scoreTier,
  splitEncoder,
} from './format';
import type { AudioTrackInfo } from './contracts';

describe('encode latency (P-H4)', () => {
  it('formats microseconds as milliseconds with one decimal', () => {
    expect(formatLatencyUs(1_790)).toBe('1.8 ms');
    expect(formatLatencyUs(3_120)).toBe('3.1 ms');
    expect(formatLatencyUs(4_000)).toBe('4.0 ms');
    expect(formatLatencyUs(1_050)).toBe('1.1 ms');
    expect(formatLatencyUs(1_049)).toBe('1.0 ms');
    expect(formatLatencyUs(12_345)).toBe('12.3 ms');
    expect(formatLatencyUs(50)).toBe('0.1 ms');
    expect(formatLatencyUs(49)).toBe('<0.1 ms');
    expect(formatLatencyUs(0)).toBe('0.0 ms');
  });

  const h = { p50_us: 1_790, p95_us: 3_120, p99_us: 4_010, max_us: 7_350, samples: 1_437 };

  it('shows p50 · p95 · p99', () => {
    expect(formatLatencyHistogram(h)).toBe('p50 1.8 ms · p95 3.1 ms · p99 4.0 ms');
    expect(formatLatencyHistogram({ ...h, p50_us: 40, p95_us: 40, p99_us: 40, max_us: 40 })).toBe(
      'p50 <0.1 ms · p95 <0.1 ms · p99 <0.1 ms',
    );
  });

  it('is a dash when absent', () => {
    expect(formatLatencyHistogram(undefined)).toBe('—');
    expect(formatLatencyHistogram(null)).toBe('—');
  });

  it('is a dash when the values break the contract invariants', () => {
    expect(formatLatencyHistogram({ ...h, samples: 0 })).toBe('—');
    expect(formatLatencyHistogram({ ...h, p50_us: 5_000 })).toBe('—');
    expect(formatLatencyHistogram({ ...h, p99_us: 2_000 })).toBe('—');
    expect(formatLatencyHistogram({ ...h, max_us: 4_000 })).toBe('—');
    expect(formatLatencyHistogram({ ...h, p50_us: -1 })).toBe('—');
    expect(formatLatencyHistogram({ ...h, max_us: Number.NaN })).toBe('—');
  });
});

describe('trackVoiceNote (SEC-201, SEC-301)', () => {
  const t = (role: AudioTrackInfo['role'], sources?: AudioTrackInfo['sources']) => ({
    index: 0,
    role,
    codec: 'aac' as const,
    sample_rate: 48_000,
    channels: 2,
    bitrate_kbps: 160,
    ...(sources ? { sources } : {}),
  });
  it('flags voice in the mix and mixes of unknown content only', () => {
    expect(trackVoiceNote(t('mix', ['game']))).toBeNull();
    expect(trackVoiceNote(t('mix', ['game', 'voice']))).toBe('Voice is in the game-audio mix');
    expect(trackVoiceNote(t('mix', ['microphone']))).toBe('Voice is in the game-audio mix');
    expect(trackVoiceNote(t('mix'))).toBe('Unknown mix content (older clip)');
    expect(trackVoiceNote(t('voice', ['voice']))).toBeNull();
    expect(trackVoiceNote(t('game'))).toBeNull();
  });
  it('flags a Game track recorded from the whole PC (system-loopback fallback)', () => {
    const note = 'Recorded from the whole PC (may include voice chat)';
    expect(trackVoiceNote(t('game', ['game', 'voice']))).toBe(note);
    expect(trackVoiceNote(t('game', ['game', 'microphone']))).toBe(note);
    expect(trackVoiceNote(t('game', ['game']))).toBeNull();
    // No `sources`: read by role, as the contract's `may_contain` does.
    expect(trackVoiceNote(t('game'))).toBeNull();
    // Voice and Microphone are private by role; they need no extra note.
    expect(trackVoiceNote(t('voice', ['game', 'voice']))).toBeNull();
  });
});

describe('formatting', () => {
  it('durations and clocks', () => {
    expect(formatDuration(26_000)).toBe('0:26');
    expect(formatDuration(3_726_000)).toBe('1:02:06');
    expect(formatClock(12.34)).toBe('0:12.3');
    expect(formatClock(Number.NaN)).toBe('0:00.0');
  });

  it('sizes, rates and ETA', () => {
    expect(formatBytes(0)).toBe('0 B');
    expect(formatBytes(1536)).toBe('1.5 KB');
    expect(formatBytes(97_517_568)).toBe('93.0 MB');
    expect(formatKbps(0)).toBe('Unlimited');
    expect(formatKbps(2000)).toBe('2 Mbps');
    expect(formatKbps(750)).toBe('750 kbps');
    expect(formatEta(10_000_000, 1_000_000)).toBe('10s left');
    expect(formatEta(130_000_000, 1_000_000)).toBe('2m 10s left');
    expect(formatEta(1, 0)).toBe('—');
  });

  it('relative times', () => {
    const now = 1_796_582_400_000;
    expect(formatRelative(now - 10_000, now)).toBe('just now');
    expect(formatRelative(now - 5 * 60_000, now)).toBe('5 minutes ago');
    expect(formatRelative(now - 3 * 3_600_000, now)).toBe('3 hours ago');
  });

  it('highlight kinds and score tiers', () => {
    expect(kindLabel({ type: 'team_wipe', team_size: 5 })).toBe('Team wipe 5');
    expect(kindLabel({ type: 'clutch', opponents: 3 })).toBe('1v3 clutch');
    expect(kindLabel({ type: 'long_shot', distance_m: 212.4 })).toBe('212 m shot');
    expect(describeKinds([{ type: 'multi_kill', count: 4 }, { type: 'headshot' }])).toBe(
      'Quad kill · Headshot',
    );
    expect([scoreTier(95), scoreTier(70), scoreTier(45), scoreTier(10)]).toEqual([
      'elite',
      'high',
      'mid',
      'low',
    ]);
  });

  it('splits encoder labels into name and vendor', () => {
    expect(splitEncoder('NVIDIA NVENC H.264 (Media Foundation)')).toEqual({
      name: 'NVENC H.264',
      vendor: 'NVIDIA',
    });
    expect(splitEncoder('x264 (software)')).toEqual({ name: 'x264', vendor: null });
  });
});

describe('acceleratorFromEvent', () => {
  const ev = (
    code: string,
    key: string,
    mods: Partial<Record<'ctrlKey' | 'altKey' | 'shiftKey' | 'metaKey', boolean>> = {},
  ) => ({
    code,
    key,
    ctrlKey: false,
    altKey: false,
    shiftKey: false,
    metaKey: false,
    ...mods,
  });

  it('maps physical keys to plugin accelerators', () => {
    expect(acceleratorFromEvent(ev('F10', 'F10', { altKey: true }))).toBe('Alt+F10');
    expect(acceleratorFromEvent(ev('KeyS', 's', { ctrlKey: true, shiftKey: true }))).toBe(
      'Ctrl+Shift+S',
    );
    expect(acceleratorFromEvent(ev('F9', 'F9'))).toBe('F9');
    expect(acceleratorFromEvent(ev('ArrowUp', 'ArrowUp', { metaKey: true }))).toBe('Super+Up');
  });

  it('ignores lone modifiers and bare letters (they would fire while typing in chat)', () => {
    expect(acceleratorFromEvent(ev('AltLeft', 'Alt', { altKey: true }))).toBeNull();
    expect(acceleratorFromEvent(ev('KeyT', 't'))).toBeNull();
    expect(acceleratorFromEvent(ev('Digit1', '1'))).toBeNull();
  });
});
