import {
  HIGHLIGHT_FILTER_TAGS,
  REVIEW_STATUSES,
  SHA256_FILTER_VALUES,
  type HighlightKindTag,
  type ReviewStatus,
  type Sha256FilterValue,
} from '../../api/contracts';
import type { QueryValue } from '../../api/client';

export type SortKey = 'newest' | 'oldest' | 'score';
export type ViewMode = 'table' | 'grid';
export type VerifiedFilter = 'any' | 'yes' | 'no';

export interface QueueFilters {
  tournament: string;
  match: string;
  team: string;
  player: string;
  kind: HighlightKindTag | '';
  minScore: number | null;
  status: ReviewStatus | 'all';
  verified: VerifiedFilter;
  /** Server-side `sha256_verification` filter (T2.15); '' = any. Older servers ignore it. */
  integrity: Sha256FilterValue | '';
  /** Inclusive UTC dates `YYYY-MM-DD` (sent as `created_from`/`created_to` Unix ms; `to` is exclusive of the next day). */
  from: string;
  to: string;
  sort: SortKey;
  view: ViewMode;
}

export const DEFAULT_FILTERS: QueueFilters = {
  tournament: '',
  match: '',
  team: '',
  player: '',
  kind: '',
  minScore: null,
  status: 'all',
  verified: 'any',
  integrity: '',
  from: '',
  to: '',
  sort: 'newest',
  view: 'table',
};

const DATE_RE = /^\d{4}-\d{2}-\d{2}$/;
const UUID_RE = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

/** URL query -> filters. Unknown/invalid values fall back to defaults (never throws). */
export function parseFilters(p: URLSearchParams): QueueFilters {
  const f = { ...DEFAULT_FILTERS };
  f.tournament = (p.get('tournament') ?? '').trim();
  const m = (p.get('match') ?? '').trim();
  f.match = UUID_RE.test(m) ? m : '';
  f.team = (p.get('team') ?? '').trim();
  f.player = (p.get('player') ?? '').trim();
  const kind = p.get('kind');
  if (kind && (HIGHLIGHT_FILTER_TAGS as readonly string[]).includes(kind)) {
    f.kind = kind as HighlightKindTag;
  }
  const ms = p.get('min_score');
  if (ms !== null && ms !== '') {
    const n = Number(ms);
    if (Number.isFinite(n) && n >= 0 && n <= 100) f.minScore = Math.round(n);
  }
  const st = p.get('status');
  if (st && (REVIEW_STATUSES as readonly string[]).includes(st)) f.status = st as ReviewStatus;
  const v = p.get('verified');
  if (v === 'yes' || v === 'no') f.verified = v;
  const integrity = p.get('integrity');
  if (integrity && (SHA256_FILTER_VALUES as readonly string[]).includes(integrity)) {
    f.integrity = integrity as Sha256FilterValue;
  }
  const from = p.get('from');
  if (from && DATE_RE.test(from)) f.from = from;
  const to = p.get('to');
  if (to && DATE_RE.test(to)) f.to = to;
  const sort = p.get('sort');
  if (sort === 'oldest' || sort === 'score') f.sort = sort;
  if (p.get('view') === 'grid') f.view = 'grid';
  return f;
}

/** Filters -> URL query. Defaults are omitted so the URL stays minimal and canonical. */
export function serializeFilters(f: QueueFilters): URLSearchParams {
  const p = new URLSearchParams();
  if (f.tournament) p.set('tournament', f.tournament);
  if (f.match) p.set('match', f.match);
  if (f.team) p.set('team', f.team);
  if (f.player) p.set('player', f.player);
  if (f.kind) p.set('kind', f.kind);
  if (f.minScore !== null) p.set('min_score', String(f.minScore));
  if (f.status !== 'all') p.set('status', f.status);
  if (f.verified !== 'any') p.set('verified', f.verified);
  if (f.integrity) p.set('integrity', f.integrity);
  if (f.from) p.set('from', f.from);
  if (f.to) p.set('to', f.to);
  if (f.sort !== 'newest') p.set('sort', f.sort);
  if (f.view !== 'table') p.set('view', f.view);
  return p;
}

const DAY_MS = 86_400_000;

/** `YYYY-MM-DD` (UTC) -> Unix ms of that day's 00:00:00.000Z, or undefined when empty/invalid. */
export function dayStartMs(day: string): number | undefined {
  if (!DATE_RE.test(day)) return undefined;
  const t = Date.parse(`${day}T00:00:00Z`);
  return Number.isFinite(t) ? t : undefined;
}

export function dayEndExclusiveMs(day: string): number | undefined {
  const t = dayStartMs(day);
  return t === undefined ? undefined : t + DAY_MS;
}

/** Filters -> `GET /v1/admin/highlights` query (server-side filters only). */
export function toApiQuery(f: QueueFilters): Record<string, QueryValue> {
  return {
    tournament: f.tournament,
    match: f.match,
    team: f.team,
    player: f.player,
    kind: f.kind,
    min_score: f.minScore,
    status: f.status === 'all' ? undefined : f.status,
    verified: f.verified === 'any' ? undefined : f.verified === 'yes',
    /** F-27 server-side hash check state; older servers ignore the unknown param. */
    sha256_verification: f.integrity || undefined,
    /** Inclusive lower bound on `clips.created_at` (Unix ms). */
    created_from: dayStartMs(f.from),
    /** Exclusive upper bound: start of the day after `to`, so the whole `to` day is included. */
    created_to: dayEndExclusiveMs(f.to),
    sort: f.sort,
    limit: 50,
  };
}

export function activeFilterCount(f: QueueFilters): number {
  return [
    f.tournament,
    f.match,
    f.team,
    f.player,
    f.kind,
    f.minScore !== null,
    f.status !== 'all',
    f.verified !== 'any',
    f.integrity,
    f.from,
    f.to,
  ].filter(Boolean).length;
}
