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
import { useState, type ReactNode } from 'react';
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
 * Clip thumbnail: the backend's short-lived `thumbnail_url` poster when present; otherwise (older
 * backend, no poster yet, or the presigned URL expired) an honest generated tile with the primary
 * kind glyph. Score and duration overlay both variants.
 */
export function ClipThumb({ item, children }: { item: AdminClipItem; children?: ReactNode }) {
  const kind = item.clip.highlight?.kinds[0];
  const url = item.thumbnail_url ?? null;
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

/**
 * Hover/focus preview for a table row: the thumbnail only (never video, so no audited download
 * presign per row). Renders nothing when the backend sent no thumbnail.
 */
export function HoverPreview({ item }: { item: AdminClipItem }) {
  const url = item.thumbnail_url ?? null;
  const [failed, setFailed] = useState<string | null>(null);
  if (url === null || failed === url) return null;
  return (
    <span className="hover-preview" aria-hidden="true">
      <img
        src={url}
        alt=""
        loading="lazy"
        decoding="async"
        referrerPolicy="no-referrer"
        onError={() => {
          setFailed(url);
        }}
      />
    </span>
  );
}
