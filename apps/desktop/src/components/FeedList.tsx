import { formatTime } from '../lib/format';
import type { FeedEntry } from '../state/app';
import { ScoreBadge } from './clipBits';
import { cx } from './ui';

/** Live match feed rows (round/match results, own highlights; ADR-0012), newest first. */
export function FeedList({
  entries,
  compact = false,
  live = false,
}: {
  entries: readonly FeedEntry[];
  compact?: boolean;
  /** Announce new rows to screen readers (only one list on screen should do this). */
  live?: boolean;
}) {
  return (
    <ol
      className={cx('feed__list', compact && 'feed__list--compact')}
      aria-live={live ? 'polite' : undefined}
    >
      {entries.map((e) => (
        <li key={e.id} className={cx('feed__item', `feed__item--${e.kind}`)}>
          <time className="feed__time tabular" dateTime={new Date(e.at).toISOString()}>
            {formatTime(e.at)}
          </time>
          {e.kind === 'highlight' && e.score !== undefined ? (
            <ScoreBadge score={e.score} size="sm" />
          ) : (
            <span className="feed__dot" aria-hidden />
          )}
          <div className="feed__text">
            <p>{e.text}</p>
            {e.detail && !compact && <p className="subtle">{e.detail}</p>}
          </div>
        </li>
      ))}
    </ol>
  );
}
