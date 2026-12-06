import {
  HIGHLIGHT_KIND_TAGS,
  REVIEW_STATUSES,
  type AdminClipItem,
  type HighlightKindTag,
  type ReviewStatus,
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
  /** Inclusive UTC dates `YYYY-MM-DD` (client-side: backend has no date filter yet). */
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
  if (kind && (HIGHLIGHT_KIND_TAGS as readonly string[]).includes(kind)) {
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
  if (f.from) p.set('from', f.from);
  if (f.to) p.set('to', f.to);
  if (f.sort !== 'newest') p.set('sort', f.sort);
  if (f.view !== 'table') p.set('view', f.view);
  return p;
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
    f.from,
    f.to,
  ].filter(Boolean).length;
}

/** Client-side date window on `clip.created_at` (UTC days, inclusive). */
export function withinDateRange(
  item: AdminClipItem,
  f: Pick<QueueFilters, 'from' | 'to'>,
): boolean {
  const t = item.clip.created_at;
  if (f.from && t < Date.parse(`${f.from}T00:00:00Z`)) return false;
  if (f.to && t >= Date.parse(`${f.to}T00:00:00Z`) + 86_400_000) return false;
  return true;
}
