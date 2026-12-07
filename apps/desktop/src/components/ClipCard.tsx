import { Check, Star, Trophy } from 'lucide-react';
import { memo } from 'react';
import type { ClipMetadata } from '../lib/contracts';
import { formatDuration, formatLabel, formatRelative, isManual } from '../lib/format';
import { useThumbnail } from '../lib/thumbnails';
import { useUploadIssue } from '../state/useUploadIssue';
import { KindChips, ManualBadge, ScoreBadge, UploadIndicator } from './clipBits';
import { Mark } from './Logo';
import { cx } from './ui';

export function ClipThumb({ clip, className }: { clip: ClipMetadata; className?: string }) {
  const url = useThumbnail(clip);
  return (
    <div
      className={cx('thumb', url && 'is-ready', className)}
      data-thumb-ready={url ? 'true' : 'false'}
    >
      {url ? (
        <img src={url} alt="" draggable={false} />
      ) : (
        <span className="thumb__placeholder" aria-hidden>
          <Mark size={22} mono />
        </span>
      )}
    </div>
  );
}

export interface ClipCardProps {
  clip: ClipMetadata;
  selected: boolean;
  selectionMode: boolean;
  onToggleSelect: (id: string, range: boolean) => void;
  now: number;
  /** Narrow cards (Home strip): no selection, match tag without the tournament name. */
  compact?: boolean;
}

export const ClipCard = memo(function ClipCard({
  clip,
  selected,
  selectionMode,
  onToggleSelect,
  now,
  compact = false,
}: ClipCardProps) {
  const score = clip.highlight?.score ?? 0;
  const manual = isManual(clip);
  const ctx = clip.match_context;
  const uploadIssue = useUploadIssue(clip.id, clip.upload);
  return (
    <article
      className={cx(
        'clip-card',
        compact && 'clip-card--compact',
        selected && 'is-selected',
        selectionMode && 'is-selecting',
      )}
    >
      {/* Overlays sit beside the link, not in it, so its accessible name ("Open <title>")
          contains all of its visible text (WCAG 2.5.3); they ignore the pointer. */}
      <div className="clip-card__frame">
        <a
          className="clip-card__media"
          href={`#/clips/${clip.id}`}
          aria-label={`Open ${clip.title}`}
          onClick={(e) => {
            if (selectionMode || e.ctrlKey || e.metaKey || e.shiftKey) {
              e.preventDefault();
              onToggleSelect(clip.id, e.shiftKey);
            }
          }}
        >
          <ClipThumb clip={clip} />
          <span className="clip-card__scrim" aria-hidden />
        </a>
        {!manual && score > 0 && (
          <span className="clip-card__score">
            <ScoreBadge score={score} />
          </span>
        )}
        <span className="clip-card__duration tabular">{formatDuration(clip.duration_ms)}</span>
        <span className="clip-card__upload">
          <UploadIndicator status={clip.upload} issue={uploadIssue} compact />
        </span>
        {clip.favorite && (
          <span className="clip-card__fav" aria-label="Favorite" role="img">
            <Star size={14} fill="currentColor" aria-hidden />
          </span>
        )}
      </div>
      {!compact && (
        <label className={cx('clip-card__check', selected && 'is-checked')}>
          <input
            type="checkbox"
            checked={selected}
            onChange={(e) => onToggleSelect(clip.id, (e.nativeEvent as MouseEvent).shiftKey)}
            aria-label={`Select ${clip.title}`}
          />
          <Check size={13} aria-hidden strokeWidth={3} />
        </label>
      )}
      <div className="clip-card__body">
        <h3 className="clip-card__title" title={clip.title}>
          {clip.title}
        </h3>
        <div className="clip-card__kinds">
          {manual ? <ManualBadge /> : <KindChips kinds={clip.highlight?.kinds ?? []} max={2} />}
        </div>
        <div className="clip-card__meta">
          {ctx ? (
            <span className="match-tag" title={ctx.tournament_name ?? 'CSL match'}>
              <Trophy size={12} aria-hidden />
              {!compact && (
                <span className="match-tag__name">{ctx.tournament_name ?? 'CSL match'}</span>
              )}
              <span className="match-tag__fmt">{formatLabel(ctx.format)}</span>
              {ctx.round !== null && <span className="match-tag__round">R{ctx.round}</span>}
            </span>
          ) : (
            <span className="match-tag match-tag--none">Practice</span>
          )}
          <time className="clip-card__time" dateTime={new Date(clip.created_at).toISOString()}>
            {formatRelative(clip.created_at, now)}
          </time>
        </div>
      </div>
    </article>
  );
});
