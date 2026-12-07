import type {
  AudioRole,
  AudioTrackInfo,
  ClipMetadata,
  HighlightKind,
  LatencyHistogram,
  Region,
  RecorderState,
  TeamFormat,
  UploadStatus,
} from './contracts';

const pad2 = (n: number) => String(n).padStart(2, '0');

/** 26_000 → "0:26", 3_726_000 → "1:02:06". */
export function formatDuration(ms: number): string {
  const total = Math.max(0, Math.floor(ms / 1000));
  const h = Math.floor(total / 3600);
  const m = Math.floor((total % 3600) / 60);
  const s = total % 60;
  return h > 0 ? `${h}:${pad2(m)}:${pad2(s)}` : `${m}:${pad2(s)}`;
}

/** Player clock with tenths: 12.34 s → "0:12.3". */
export function formatClock(seconds: number): string {
  const safe = Number.isFinite(seconds) ? Math.max(0, seconds) : 0;
  const m = Math.floor(safe / 60);
  const s = Math.floor(safe % 60);
  const tenths = Math.floor((safe * 10) % 10);
  return `${m}:${pad2(s)}.${tenths}`;
}

const UNITS = ['B', 'KB', 'MB', 'GB', 'TB'] as const;

export function formatBytes(bytes: number, digits = 1): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return '0 B';
  const i = Math.min(UNITS.length - 1, Math.floor(Math.log(bytes) / Math.log(1024)));
  const v = bytes / 1024 ** i;
  return `${v.toFixed(i === 0 || v >= 100 ? 0 : digits)} ${UNITS[i] ?? 'B'}`;
}

export function formatRate(bytesPerSec: number): string {
  return `${formatBytes(bytesPerSec)}/s`;
}

export function formatKbps(kbps: number): string {
  if (kbps === 0) return 'Unlimited';
  return kbps >= 1000 ? `${(kbps / 1000).toFixed(kbps % 1000 === 0 ? 0 : 1)} Mbps` : `${kbps} kbps`;
}

/**
 * Microseconds as milliseconds with one decimal: 1_790 → "1.8 ms", 4_000 → "4.0 ms". A non-zero
 * value that would round to zero reads "<0.1 ms" rather than a misleading "0.0 ms".
 */
export function formatLatencyUs(us: number): string {
  if (!Number.isFinite(us) || us <= 0) return '0.0 ms';
  // Integer tenths first: avoids toFixed's binary rounding (e.g. 1.05 → "1.0").
  const tenths = Math.round(us / 100);
  if (tenths === 0) return '<0.1 ms';
  return `${(tenths / 10).toFixed(1)} ms`;
}

/**
 * P-H4 encode latency percentiles: "p50 1.8 ms · p95 3.1 ms · p99 4.0 ms". "—" when the recorder
 * sent none (no frame encoded in the window, or an older recorder) or the values break the
 * documented invariants (ordered percentiles, at least one sample), which the contract says to
 * show as unavailable.
 */
export function formatLatencyHistogram(h: LatencyHistogram | null | undefined): string {
  if (!h) return '—';
  const { p50_us, p95_us, p99_us, max_us, samples } = h;
  const values = [p50_us, p95_us, p99_us, max_us];
  const consistent =
    Number.isFinite(samples) &&
    samples >= 1 &&
    values.every((v) => Number.isFinite(v) && v >= 0) &&
    p50_us <= p95_us &&
    p95_us <= p99_us &&
    p99_us <= max_us;
  if (!consistent) return '—';
  return [
    `p50 ${formatLatencyUs(p50_us)}`,
    `p95 ${formatLatencyUs(p95_us)}`,
    `p99 ${formatLatencyUs(p99_us)}`,
  ].join(' · ');
}

export function formatEta(remainingBytes: number, bytesPerSec: number): string {
  if (bytesPerSec <= 0 || remainingBytes <= 0) return '—';
  const s = Math.ceil(remainingBytes / bytesPerSec);
  if (s < 60) return `${s}s left`;
  const m = Math.floor(s / 60);
  return m < 60 ? `${m}m ${pad2(s % 60)}s left` : `${Math.floor(m / 60)}h ${pad2(m % 60)}m left`;
}

const rtf = new Intl.RelativeTimeFormat('en', { numeric: 'auto' });

/** "just now", "5 min. ago", "yesterday", or a date for older clips. */
export function formatRelative(unixMs: number, now = Date.now()): string {
  const diff = Math.round((unixMs - now) / 1000);
  const abs = Math.abs(diff);
  if (abs < 45) return 'just now';
  if (abs < 3600) return rtf.format(Math.round(diff / 60), 'minute');
  if (abs < 86_400) return rtf.format(Math.round(diff / 3600), 'hour');
  if (abs < 7 * 86_400) return rtf.format(Math.round(diff / 86_400), 'day');
  return formatDate(unixMs);
}

export function formatDate(unixMs: number): string {
  return new Date(unixMs).toLocaleDateString(undefined, {
    day: 'numeric',
    month: 'short',
    year: 'numeric',
  });
}

export function formatDateTime(unixMs: number): string {
  return new Date(unixMs).toLocaleString(undefined, {
    day: 'numeric',
    month: 'short',
    hour: '2-digit',
    minute: '2-digit',
  });
}

export function formatTime(unixMs: number): string {
  return new Date(unixMs).toLocaleTimeString(undefined, { hour: '2-digit', minute: '2-digit' });
}

const MULTI: Record<number, string> = {
  2: 'Double kill',
  3: 'Triple kill',
  4: 'Quad kill',
  5: 'Penta kill',
};

export function kindLabel(kind: HighlightKind): string {
  switch (kind.type) {
    case 'kill':
      return 'Kill';
    case 'multi_kill':
      return MULTI[kind.count] ?? `${kind.count}-kill`;
    case 'kill_streak':
      return `${kind.count}-kill streak`;
    case 'clutch':
      return `1v${kind.opponents} clutch`;
    case 'team_wipe':
      return `Team wipe ${kind.team_size}`;
    case 'round_win':
      return 'Round win';
    case 'match_win':
      return 'Match win';
    case 'headshot':
      return 'Headshot';
    case 'long_shot':
      return `${Math.round(kind.distance_m)} m shot`;
    case 'manual':
      return 'Manual';
    case 'unknown':
      return 'Highlight';
  }
}

export function describeKinds(kinds: HighlightKind[]): string {
  return kinds.map(kindLabel).join(' · ');
}

/** Visual weight of a kind: drives chip colour. */
export function kindTone(kind: HighlightKind): 'hot' | 'strong' | 'normal' | 'manual' {
  switch (kind.type) {
    case 'team_wipe':
    case 'match_win':
      return 'hot';
    case 'multi_kill':
      return kind.count >= 3 ? 'hot' : 'strong';
    case 'clutch':
    case 'kill_streak':
    case 'long_shot':
      return 'strong';
    case 'manual':
      return 'manual';
    default:
      return 'normal';
  }
}

export function scoreTier(score: number): 'elite' | 'high' | 'mid' | 'low' {
  if (score >= 85) return 'elite';
  if (score >= 65) return 'high';
  if (score >= 40) return 'mid';
  return 'low';
}

export function formatLabel(f: TeamFormat): string {
  return f === 'other' ? 'Custom' : f;
}

/** League hubs (8v8.gg terminology): `NA` / `EU`; anything else is shown as `Other`. */
export function hubCode(region: Region): string {
  return region === 'other' ? 'Other' : region.toUpperCase();
}

export function hubLabel(region: Region): string {
  return `${hubCode(region)} hub`;
}

export function uploadLabel(u: UploadStatus): string {
  switch (u.type) {
    case 'not_uploaded':
      return 'Local only';
    case 'queued':
      return 'Queued';
    case 'uploading':
      return 'Uploading';
    case 'paused':
      return 'Paused';
    case 'uploaded':
      return 'Uploaded';
    case 'failed':
      return 'Upload failed';
  }
}

export function recorderStateLabel(state: RecorderState, connected: boolean): string {
  if (!connected) return 'Recorder offline';
  switch (state) {
    case 'buffering':
      return 'Recording';
    case 'waiting_for_target':
      return 'Waiting for Rust';
    case 'idle':
      return 'Buffer off';
    case 'error':
      return 'Recorder error';
  }
}

export function isManual(clip: ClipMetadata): boolean {
  return !clip.highlight || clip.highlight.kinds.every((k) => k.type === 'manual');
}

/** Seconds into the clip where the highlight peaks, if known and inside the clip. */
export function peakOffsetSeconds(clip: ClipMetadata): number | null {
  const h = clip.highlight;
  if (!h || isManual(clip)) return null;
  const offset = (h.peak_ms - h.window.start_ms) / 1000;
  const duration = clip.duration_ms / 1000;
  return offset >= 0 && offset <= duration ? offset : null;
}

export function resolutionLabel(width: number, height: number): string {
  if (!width || !height) return '—';
  const named: Record<number, string> = { 720: '720p', 1080: '1080p', 1440: '1440p', 2160: '4K' };
  return named[height] ?? `${width}×${height}`;
}

const ENCODER_VENDORS = ['NVIDIA', 'AMD', 'Intel'];

/** "NVIDIA NVENC H.264 (Media Foundation)" → { name: "NVENC H.264", vendor: "NVIDIA" }. */
export function splitEncoder(label: string): { name: string; vendor: string | null } {
  const bare = label.replace(/\s*\(.*\)$/, '').trim();
  const vendor = ENCODER_VENDORS.find((v) => bare.startsWith(`${v} `)) ?? null;
  return { name: vendor ? bare.slice(vendor.length + 1) : bare, vendor };
}

/**
 * SEC-201 / SEC-301: what a track may carry beyond its own role, for the clip details.
 * * Mix: voice or microphone in its `sources`; a Mix without `sources` comes from an older
 *   recorder and may contain voice.
 * * Game: `sources` naming voice means the opt-in fallback recorded the whole PC (the
 *   `Game (system loopback)` track).
 * `null` for a game-only Mix and for separate tracks that carry only their own role.
 */
export function trackVoiceNote(t: AudioTrackInfo): string | null {
  const carries = (role: AudioRole) => t.sources?.includes(role) ?? false;
  if (t.role === 'game') {
    return carries('voice') || carries('microphone')
      ? 'Recorded from the whole PC (may include voice chat)'
      : null;
  }
  if (t.role !== 'mix') return null;
  if (t.sources === undefined || t.sources === null) return 'Unknown mix content (older clip)';
  if (carries('voice') || carries('microphone')) return 'Voice is in the game-audio mix';
  return null;
}
