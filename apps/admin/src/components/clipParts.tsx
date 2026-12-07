import {
  Crosshair,
  Flag,
  Flame,
  Focus,
  MousePointerClick,
  Ruler,
  Skull,
  Swords,
  Trophy,
  Video,
} from 'lucide-react';
import { useQueryClient, type QueryClient } from '@tanstack/react-query';
import { useEffect, useRef, useState, type ReactNode } from 'react';
import type { AdminClipItem, ClipMetadata, HighlightKind } from '../api/contracts';
import { formatDuration, scoreTier } from '../lib/format';
import { TopClipMark } from './brand/Crown';
import { KindChip, ScoreBadge } from './ui';

const ICONS: Record<HighlightKind['type'], typeof Crosshair> = {
  kill: Crosshair,
  multi_kill: Skull,
  kill_streak: Flame,
  clutch: Swords,
  team_wipe: Swords,
  round_win: Flag,
  match_win: Trophy,
  headshot: Focus,
  long_shot: Ruler,
  manual: MousePointerClick,
  unknown: Video,
};

export function KindIcon({ kind, size = 28 }: { kind?: HighlightKind; size?: number }) {
  const Icon = kind ? ICONS[kind.type] : Video;
  return <Icon size={size} aria-hidden strokeWidth={1.5} />;
}

export function KindChips({ kinds, max = 3 }: { kinds: HighlightKind[]; max?: number }) {
  if (kinds.length === 0) return <span className="muted">—</span>;
  const shown = kinds.slice(0, max);
  return (
    <span className="chips">
      {shown.map((k, i) => (
        <KindChip key={`${k.type}-${i}`} kind={k} />
      ))}
      {kinds.length > max ? <span className="chip chip-more">+{kinds.length - max}</span> : null}
    </span>
  );
}

/**
 * Presigned thumbnail URLs are short-lived (API.md: <= 10 min) and the API sends no expiry for
 * them, so a load error on a presigned URL is treated as "likely expired". Every list response
 * re-presigns with a new URL, so the guard cannot be keyed by URL: it is a per-clip cooldown. A
 * clip triggers at most one refetch per `THUMB_REFETCH_COOLDOWN_MS`; if the refreshed URL fails
 * too, the glyph stays and nothing more is requested until the cooldown ends. Failures that
 * arrive in the same tick (a page of broken thumbnails) are coalesced into one invalidation of
 * only the queries that hold those clips, and it never cancels a fetch already in flight.
 */
export const THUMB_REFETCH_COOLDOWN_MS = 5 * 60 * 1000;
const MAX_TRACKED_CLIPS = 500;

const lastRefetchAt = new Map<string, number>();
const pendingClips = new Map<QueryClient, Set<string>>();

/** Test hook: forget cooldowns and pending batches. */
export function resetThumbRefetchGuard(): void {
  lastRefetchAt.clear();
  pendingClips.clear();
}

/** True when `data` holds an item whose `clip.id` is in `ids` (queue/collection page shapes). */
function holdsClip(data: unknown, ids: ReadonlySet<string>, depth = 0): boolean {
  if (depth > 6 || typeof data !== 'object' || data === null) return false;
  if (Array.isArray(data)) return data.some((d) => holdsClip(d, ids, depth + 1));
  if ('clip' in data) {
    const c = data.clip;
    if (typeof c === 'object' && c !== null && 'id' in c && typeof c.id === 'string') {
      if (ids.has(c.id)) return true;
    }
  }
  return Object.values(data).some((d) => holdsClip(d, ids, depth + 1));
}

function flushThumbRefetch(qc: QueryClient): void {
  const ids = pendingClips.get(qc);
  pendingClips.delete(qc);
  if (!ids || ids.size === 0) return;
  void qc.invalidateQueries(
    {
      predicate: (q) => {
        const head = q.queryKey[0];
        if (head === 'clip') return typeof q.queryKey[1] === 'string' && ids.has(q.queryKey[1]);
        if (head === 'queue' || head === 'collection') return holdsClip(q.state.data, ids);
        return false;
      },
    },
    { cancelRefetch: false },
  );
}

/** Returns true when a refetch was scheduled (first error for this clip within the cooldown). */
export function refetchExpiredThumb(qc: QueryClient, clipId: string): boolean {
  const now = Date.now();
  const last = lastRefetchAt.get(clipId);
  if (last !== undefined && now - last < THUMB_REFETCH_COOLDOWN_MS) return false;
  if (lastRefetchAt.size >= MAX_TRACKED_CLIPS) {
    for (const [id, t] of lastRefetchAt) {
      if (now - t >= THUMB_REFETCH_COOLDOWN_MS) lastRefetchAt.delete(id);
    }
    // Still full of live cooldowns: drop the oldest insertion rather than grow.
    if (lastRefetchAt.size >= MAX_TRACKED_CLIPS) {
      const oldest = lastRefetchAt.keys().next();
      if (!oldest.done) lastRefetchAt.delete(oldest.value);
    }
  }
  lastRefetchAt.set(clipId, now);
  let ids = pendingClips.get(qc);
  if (!ids) {
    ids = new Set();
    pendingClips.set(qc, ids);
    queueMicrotask(() => {
      flushThumbRefetch(qc);
    });
  }
  ids.add(clipId);
  return true;
}

/**
 * Clip thumbnail: the backend's short-lived `thumbnail_url` poster when present; otherwise (older
 * backend, no poster yet, or the presigned URL expired) an honest generated tile with the primary
 * kind glyph. Score and duration overlay both variants.
 */
export function ClipThumb({ item, children }: { item: AdminClipItem; children?: ReactNode }) {
  const kind = item.clip.highlight?.kinds[0];
  const url = item.thumbnail_url ?? null;
  const qc = useQueryClient();
  const [failed, setFailed] = useState<string | null>(null);
  const showImg = url !== null && failed !== url;
  return (
    <div className="thumb" data-kind={kind?.type ?? 'none'}>
      {showImg ? (
        <img
          className="thumb-img"
          src={url}
          alt=""
          loading="lazy"
          decoding="async"
          referrerPolicy="no-referrer"
          onError={() => {
            // Glyph for this URL now; a refetch that yields a new URL swaps the image back in.
            refetchExpiredThumb(qc, item.clip.id);
            setFailed(url);
          }}
        />
      ) : (
        <div className="thumb-art">
          <KindIcon kind={kind} />
        </div>
      )}
      <span className="thumb-score">
        <ScoreBadge score={clipScore(item.clip)} />
      </span>
      {isTopClip(item.clip) ? <TopClipMark className="thumb-top" /> : null}
      <span className="thumb-dur">{formatDuration(item.clip.duration_ms)}</span>
      {children}
    </div>
  );
}

export function matchLabel(item: AdminClipItem): { teams: string; round: string | null } {
  const mc = item.clip.match_context;
  const teams = mc && mc.teams.length > 0 ? mc.teams.join(' vs ') : '—';
  const r = mc?.round ?? item.clip.highlight?.round ?? null;
  return { teams, round: r !== null ? `R${r}` : null };
}

export function clipTitle(item: AdminClipItem): string {
  return item.clip.highlight?.title || item.clip.title;
}

/** Score to display; manual hotkey clips have no meaningful score (contract sends 0). */
export function clipScore(clip: ClipMetadata): number | null {
  const h = clip.highlight;
  if (!h || h.source.type === 'manual') return null;
  return h.score;
}

/**
 * "Top clip": a telemetry highlight in the top score band. Marked with the crown motif. This is a
 * clip marker only; it never implies a ladder tier.
 */
export function isTopClip(clip: ClipMetadata): boolean {
  const s = clipScore(clip);
  return s !== null && scoreTier(s) === 'high';
}

/** Rendered size of `.hover-preview`: 240 px wide, 16:9, plus the 6 px overlap and a margin. */
const PREVIEW_HEIGHT = 135;
const PREVIEW_GAP = 8;

/** Below by default; above only when it does not fit below but does fit above. */
export function previewPlacement(
  cell: { top: number; bottom: number },
  viewportHeight: number,
  previewHeight: number = PREVIEW_HEIGHT + PREVIEW_GAP,
): 'below' | 'above' {
  const fitsBelow = cell.bottom + previewHeight <= viewportHeight;
  const fitsAbove = cell.top - previewHeight >= 0;
  return !fitsBelow && fitsAbove ? 'above' : 'below';
}

/**
 * Hover/focus preview for a table row: the thumbnail only (never video, so no audited download
 * presign per row). Renders nothing when the backend sent no thumbnail. It opens below the cell and
 * flips above when the viewport has no room below (measured on hover/focus, not on render).
 */
export function HoverPreview({ item }: { item: AdminClipItem }) {
  const url = item.thumbnail_url ?? null;
  const qc = useQueryClient();
  const [failed, setFailed] = useState<string | null>(null);
  const [placement, setPlacement] = useState<'below' | 'above'>('below');
  const ref = useRef<HTMLSpanElement>(null);
  const present = url !== null && failed !== url;
  useEffect(() => {
    const cell = ref.current?.parentElement;
    if (!present || !cell) return;
    const row = cell.closest('tr') ?? cell;
    const measure = () => {
      setPlacement(previewPlacement(cell.getBoundingClientRect(), window.innerHeight));
    };
    row.addEventListener('mouseenter', measure);
    cell.addEventListener('focusin', measure);
    return () => {
      row.removeEventListener('mouseenter', measure);
      cell.removeEventListener('focusin', measure);
    };
  }, [present]);
  if (url === null || failed === url) return null;
  return (
    <span className="hover-preview" data-placement={placement} aria-hidden="true" ref={ref}>
      <img
        src={url}
        alt=""
        loading="lazy"
        decoding="async"
        referrerPolicy="no-referrer"
        onError={() => {
          refetchExpiredThumb(qc, item.clip.id);
          setFailed(url);
        }}
      />
    </span>
  );
}
