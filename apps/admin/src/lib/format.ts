import type { HighlightKind, Region, ReviewStatus } from '../api/contracts';

export function formatBytes(n: number): string {
  if (n < 1024) return `${n} B`;
  const units = ['KiB', 'MiB', 'GiB', 'TiB'];
  let v = n / 1024;
  let i = 0;
  while (v >= 1024 && i < units.length - 1) {
    v /= 1024;
    i += 1;
  }
  return `${v >= 100 ? v.toFixed(0) : v.toFixed(1)} ${units[i] ?? 'TiB'}`;
}

export function formatDuration(ms: number): string {
  const s = Math.round(ms / 1000);
  const m = Math.floor(s / 60);
  return `${m}:${String(s % 60).padStart(2, '0')}`;
}

const dateTime = new Intl.DateTimeFormat('en-GB', {
  day: '2-digit',
  month: 'short',
  hour: '2-digit',
  minute: '2-digit',
  hour12: false,
  timeZone: 'UTC',
});
const dateFull = new Intl.DateTimeFormat('en-GB', {
  day: '2-digit',
  month: 'short',
  year: 'numeric',
  hour: '2-digit',
  minute: '2-digit',
  second: '2-digit',
  hour12: false,
  timeZone: 'UTC',
});

/** Short UTC timestamp, e.g. `06 Dec, 14:32`. Staff work across NA/EU, so UTC is explicit. */
export function formatWhen(ms: number): string {
  return dateTime.format(new Date(ms));
}
export function formatWhenFull(ms: number): string {
  return `${dateFull.format(new Date(ms))} UTC`;
}

export function formatRelative(ms: number, now = Date.now()): string {
  const d = Math.max(0, now - ms) / 1000;
  if (d < 60) return 'just now';
  if (d < 3600) return `${Math.floor(d / 60)}m ago`;
  if (d < 86400) return `${Math.floor(d / 3600)}h ago`;
  return `${Math.floor(d / 86400)}d ago`;
}

export function kindLabel(k: HighlightKind): string {
  switch (k.type) {
    case 'kill':
      return 'Kill';
    case 'multi_kill':
      return `${k.count}K multi-kill`;
    case 'kill_streak':
      return `${k.count} streak`;
    case 'clutch':
      return `1v${k.opponents} clutch`;
    case 'team_wipe':
      return `Team wipe (${k.team_size})`;
    case 'round_win':
      return 'Round win';
    case 'match_win':
      return 'Match win';
    case 'headshot':
      return 'Headshot';
    case 'long_shot':
      return `Long shot ${Math.round(k.distance_m)} m`;
    case 'manual':
      return 'Manual';
    case 'unknown':
      return 'Highlight';
  }
}

export const KIND_TAG_LABEL: Record<HighlightKind['type'], string> = {
  kill: 'Kill',
  multi_kill: 'Multi-kill',
  kill_streak: 'Kill streak',
  clutch: 'Clutch',
  team_wipe: 'Team wipe',
  round_win: 'Round win',
  match_win: 'Match win',
  headshot: 'Headshot',
  long_shot: 'Long shot',
  manual: 'Manual',
  unknown: 'Highlight',
};

export const STATUS_LABEL: Record<ReviewStatus, string> = {
  pending: 'Pending',
  approved: 'Approved',
  rejected: 'Rejected',
  needs_edit: 'Needs edit',
};

export function shortId(id: string): string {
  return id.slice(0, 8);
}

/**
 * Highlight score band, used only for the score badge and the crown "top clip" marker.
 * Unrelated to CSL ladder tiers (TierBadge): scores never map to a tier.
 */
export function scoreTier(score: number): 'high' | 'mid' | 'low' {
  if (score >= 80) return 'high';
  if (score >= 50) return 'mid';
  return 'low';
}

/** League hubs (8v8.gg terminology): `NA` / `EU`; anything else is shown as `Other`. */
export function hubCode(region: Region): string {
  return region === 'other' ? 'Other' : region.toUpperCase();
}
export function hubLabel(region: Region): string {
  return `${hubCode(region)} hub`;
}
