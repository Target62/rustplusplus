/** TS mirror of the core's `list_clips` (csl-localdb) used by the dev fixture adapter and tests. */
import type { ClipList, ClipMetadata, ClipQuery, ClipQueryInput } from '../lib/contracts';

/** `CLIP_QUERY_DEFAULT_LIMIT` / `CLIP_QUERY_MAX_LIMIT`. */
export const DEFAULT_PAGE = 50;
export const MAX_PAGE = 200;

/** Every field is optional on the wire (C-16). */
export function normalizeQuery(q: ClipQueryInput): ClipQuery {
  return {
    search: q.search ?? null,
    favorites_only: q.favorites_only ?? false,
    match_only: q.match_only ?? false,
    min_score: q.min_score ?? null,
    sort: q.sort ?? 'newest',
    limit: q.limit ?? DEFAULT_PAGE,
    offset: q.offset ?? 0,
  };
}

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

export function applyClipQuery(clips: readonly ClipMetadata[], input: ClipQueryInput): ClipList {
  const q = normalizeQuery(input);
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
  const limit = Math.min(q.limit === 0 ? DEFAULT_PAGE : q.limit, MAX_PAGE);
  return { items: sorted.slice(q.offset, q.offset + limit), total: sorted.length };
}
