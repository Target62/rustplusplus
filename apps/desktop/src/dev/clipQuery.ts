/** TS mirror of `clip_repo::apply_query` used by the dev fixture adapter and tests. */
import type { ClipList, ClipMetadata, ClipQuery } from '../lib/contracts';

export const MAX_PAGE = 500;

function haystack(c: ClipMetadata): string {
  return [
    c.title,
    ...c.tags,
    c.highlight?.title ?? '',
    c.match_context?.tournament_name ?? '',
    ...(c.match_context?.teams ?? []),
  ]
    .join('\n')
    .toLowerCase();
}

export function applyClipQuery(clips: readonly ClipMetadata[], q: ClipQuery): ClipList {
  const needle = q.search?.trim().toLowerCase() ?? '';
  const minScore = q.min_score;
  const filtered = clips
    .filter((c) => !q.favorites_only || c.favorite)
    .filter((c) => !q.match_only || c.match_context !== null)
    .filter((c) => minScore === null || (c.highlight !== null && c.highlight.score >= minScore))
    .filter((c) => needle === '' || haystack(c).includes(needle));
  const score = (c: ClipMetadata) => c.highlight?.score ?? -1;
  const sorted = [...filtered].sort((a, b) => {
    switch (q.sort) {
      case 'newest':
        return b.created_at - a.created_at;
      case 'oldest':
        return a.created_at - b.created_at;
      case 'size':
        return b.size_bytes - a.size_bytes;
      case 'score':
        return score(b) - score(a) || b.created_at - a.created_at;
    }
  });
  const limit = Math.min(Math.max(q.limit, 1), MAX_PAGE);
  return { items: sorted.slice(q.offset, q.offset + limit), total: sorted.length };
}
