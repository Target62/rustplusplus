import { useEffect, useState } from 'react';
import { api } from '../lib/api';
import type { ClipList, ClipQuery } from '../lib/contracts';
import { libraryVersion } from './app';
import { useStore } from './store';

/** Same query + same library version → one IPC call, shared by every component asking. */
const cache = new Map<string, Promise<ClipList>>();
const CACHE_LIMIT = 24;

/** The core caps `list_clips` pages at this many items (`CLIP_QUERY_MAX_LIMIT`). */
export const MAX_QUERY_LIMIT = 200;

/** `query.limit` may exceed the core's page cap: larger windows are fetched page by page. */
async function listWindow(query: ClipQuery): Promise<ClipList> {
  if (query.limit <= MAX_QUERY_LIMIT) return api.listClips(query);
  const items: ClipList['items'] = [];
  let total = 0;
  let offset = query.offset;
  const end = query.offset + query.limit;
  while (offset < end) {
    const page = await api.listClips({
      ...query,
      offset,
      limit: Math.min(MAX_QUERY_LIMIT, end - offset),
    });
    items.push(...page.items);
    total = page.total;
    if (page.items.length === 0 || offset + page.items.length >= total) break;
    offset += page.items.length;
  }
  return { items, total };
}

export function fetchClips(query: ClipQuery, version: number): Promise<ClipList> {
  const key = `${version}:${JSON.stringify(query)}`;
  let p = cache.get(key);
  if (!p) {
    p = listWindow(query);
    p.catch(() => cache.delete(key));
    cache.set(key, p);
    if (cache.size > CACHE_LIMIT) {
      const oldest = cache.keys().next().value;
      if (oldest !== undefined) cache.delete(oldest);
    }
  }
  return p;
}

export function clearClipCache(): void {
  cache.clear();
}

export interface ClipQueryState {
  data: ClipList | null;
  loading: boolean;
  error: Error | null;
  /** When `data` arrived (ms since epoch): the reference for relative times like "3 min ago". */
  fetchedAt: number;
}

interface Loaded {
  request: string;
  data: ClipList | null;
  error: Error | null;
  fetchedAt: number;
}

/** Fetches on mount, when the query changes, and when the library version is bumped. */
export function useClipQuery(query: ClipQuery): ClipQueryState {
  const version = useStore(libraryVersion);
  const key = JSON.stringify(query);
  const request = `${version}:${key}`;
  // Previous results stay visible while the next request is in flight.
  const [loaded, setLoaded] = useState<Loaded>({
    request: '',
    data: null,
    error: null,
    fetchedAt: 0,
  });

  useEffect(() => {
    let alive = true;
    fetchClips(JSON.parse(key) as ClipQuery, version).then(
      (data) => {
        if (alive)
          setLoaded({ request: `${version}:${key}`, data, error: null, fetchedAt: Date.now() });
      },
      (error: unknown) => {
        if (!alive) return;
        setLoaded((prev) => ({
          request: `${version}:${key}`,
          data: prev.data,
          error: error instanceof Error ? error : new Error(String(error)),
          fetchedAt: prev.fetchedAt,
        }));
      },
    );
    return () => {
      alive = false;
    };
  }, [key, version]);

  return {
    data: loaded.data,
    error: loaded.error,
    loading: loaded.request !== request,
    fetchedAt: loaded.fetchedAt,
  };
}
