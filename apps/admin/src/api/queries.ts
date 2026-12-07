import {
  useInfiniteQuery,
  useMutation,
  useQuery,
  useQueryClient,
  type InfiniteData,
  type QueryClient,
} from '@tanstack/react-query';
import { useApi } from './ApiContext';
import { isUnsupported, noteUnsupported, type Feature } from './capabilities';
import type { QueryValue } from './client';
import { isApiError } from './errors';
import type {
  AdminClipItem,
  ClipMetadata,
  Collection,
  CollectionDetail,
  MonitoringCredentialCreateRequest,
  MonitoringCredentialSummary,
  Page,
  ReorderCollectionRequest,
  ReviewStatus,
  Role,
  TelemetryEngineStats,
  UpdateCollectionRequest,
} from './contracts';
import {
  decodeAdminClipItem,
  decodeClip,
  decodeCollection,
  decodeCollectionDetail,
  decodeCollectionPage,
  decodeDownloadUrl,
  decodeAdminUser,
  decodeMatchPage,
  decodeQueuePage,
  decodeMonitoringCredentialCreated,
  decodeMonitoringCredentials,
  decodeServerSecret,
  decodeServers,
  decodeStorage,
  decodeTelemetryStats,
  decodeTournamentPage,
  decodeUserPage,
} from './decoders';

type QueueData = InfiniteData<Page<AdminClipItem>, string | undefined>;

/**
 * A clip with whatever admin context is known. `item` is null only when the backend predates
 * `GET /v1/admin/clips/{id}` (the plain clip is then shown without review context).
 */
export interface ClipView {
  clip: ClipMetadata;
  item: AdminClipItem | null;
}

// ---- cache helpers ----------------------------------------------------------------------

export function findCachedItem(qc: QueryClient, id: string): AdminClipItem | null {
  for (const [, data] of qc.getQueriesData<QueueData>({ queryKey: ['queue'] })) {
    for (const p of data?.pages ?? []) {
      const hit = p.items.find((i) => i.clip.id === id);
      if (hit) return hit;
    }
  }
  for (const [, data] of qc.getQueriesData<CollectionDetail>({ queryKey: ['collection'] })) {
    const hit = data?.items.find((i) => i.clip.id === id);
    if (hit) return hit;
  }
  return null;
}

/** Writes an updated item into every cache that holds the clip. */
export function patchItem(qc: QueryClient, item: AdminClipItem): void {
  qc.setQueriesData<QueueData>({ queryKey: ['queue'] }, (data) =>
    data
      ? {
          ...data,
          pages: data.pages.map((p) => ({
            ...p,
            items: p.items.map((i) => (i.clip.id === item.clip.id ? item : i)),
          })),
        }
      : data,
  );
  qc.setQueriesData<CollectionDetail>({ queryKey: ['collection'] }, (data) =>
    data
      ? { ...data, items: data.items.map((i) => (i.clip.id === item.clip.id ? item : i)) }
      : data,
  );
  qc.setQueryData<ClipView>(['clip', item.clip.id], { clip: item.clip, item });
}

// ---- reads ------------------------------------------------------------------------------

export function useQueue(query: Record<string, QueryValue>) {
  const api = useApi();
  return useInfiniteQuery({
    queryKey: ['queue', query],
    initialPageParam: undefined as string | undefined,
    queryFn: ({ pageParam, signal }) =>
      api.get('/v1/admin/highlights', decodeQueuePage, { ...query, cursor: pageParam }, signal),
    getNextPageParam: (last) => last.next_cursor ?? undefined,
  });
}

export function useClip(id: string) {
  const api = useApi();
  const qc = useQueryClient();
  return useQuery<ClipView>({
    queryKey: ['clip', id],
    queryFn: async ({ signal }) => {
      const cached = findCachedItem(qc, id);
      if (cached) return { clip: cached.clip, item: cached };
      if (!isUnsupported('clip_by_id')) {
        try {
          const item = await api.get(
            `/v1/admin/clips/${id}`,
            decodeAdminClipItem,
            undefined,
            signal,
          );
          return { clip: item.clip, item };
        } catch (e) {
          // Older backend without the endpoint: fall back to the plain clip (no review context).
          if (!noteUnsupported('clip_by_id', e)) throw e;
        }
      }
      const clip = await api.get(`/v1/clips/${id}`, decodeClip, undefined, signal);
      return { clip, item: null };
    },
  });
}

export function useDownloadUrl(id: string, enabled = true) {
  const api = useApi();
  return useQuery({
    queryKey: ['download', id],
    enabled,
    queryFn: ({ signal }) =>
      api.get(`/v1/admin/clips/${id}/download`, decodeDownloadUrl, undefined, signal),
    // Presigned URLs expire (~10 min); treat as stale 30 s early so remounts refetch.
    staleTime: (q) => {
      const exp = q.state.data?.expires_at;
      return exp ? Math.max(0, exp - Date.now() - 30_000) : 0;
    },
    gcTime: 60_000,
  });
}

export function useCollections() {
  const api = useApi();
  return useQuery({
    queryKey: ['collections'],
    queryFn: ({ signal }) =>
      api.get('/v1/admin/collections', decodeCollectionPage, { limit: 200 }, signal),
  });
}

export function useCollection(id: string) {
  const api = useApi();
  return useQuery({
    queryKey: ['collection', id],
    queryFn: ({ signal }) =>
      api.get(`/v1/admin/collections/${id}`, decodeCollectionDetail, undefined, signal),
  });
}

export function useStorage(enabled = true) {
  const api = useApi();
  return useQuery({
    queryKey: ['storage'],
    enabled,
    queryFn: ({ signal }) => api.get('/v1/admin/storage', decodeStorage, undefined, signal),
  });
}

/**
 * `GET /v1/admin/stats/telemetry`. The API's own `404 not_found` means no highlight engine is
 * attached: that is a normal state (`data: null`), not an error. An unrouted 404 / 405 (older
 * backend) stays an error so the page can say the backend is too old.
 */
export function useTelemetryStats(enabled = true) {
  const api = useApi();
  return useQuery({
    queryKey: ['telemetry-stats'],
    enabled,
    queryFn: async ({ signal }): Promise<TelemetryEngineStats | null> => {
      try {
        return await api.get('/v1/admin/stats/telemetry', decodeTelemetryStats, undefined, signal);
      } catch (e) {
        if (isApiError(e) && e.status === 404 && e.code === 'not_found') return null;
        throw e;
      }
    },
  });
}

export function useTournaments() {
  const api = useApi();
  return useQuery({
    queryKey: ['tournaments'],
    queryFn: ({ signal }) =>
      api.get('/v1/admin/tournaments', decodeTournamentPage, { limit: 200 }, signal),
  });
}

export function useMatches(params: { tournament?: string; status?: string }) {
  const api = useApi();
  return useQuery({
    queryKey: ['matches', params],
    queryFn: ({ signal }) =>
      api.get('/v1/admin/matches', decodeMatchPage, { ...params, limit: 200 }, signal),
  });
}

export function useUsers(query: string, enabled = true) {
  const api = useApi();
  return useQuery({
    queryKey: ['users', query],
    enabled,
    queryFn: ({ signal }) =>
      api.get('/v1/admin/users', decodeUserPage, { query, limit: 200 }, signal),
  });
}

export function useServers() {
  const api = useApi();
  return useQuery({
    queryKey: ['servers'],
    queryFn: ({ signal }) => api.get('/v1/admin/servers', decodeServers, undefined, signal),
  });
}

// ---- writes -----------------------------------------------------------------------------

export function useReview() {
  const api = useApi();
  const qc = useQueryClient();
  return useMutation({
    mutationFn: (v: { id: string; status: ReviewStatus; note?: string | null }) =>
      api.post(`/v1/admin/clips/${v.id}/review`, decodeAdminClipItem, {
        status: v.status,
        note: v.note ?? null,
      }),
    onSuccess: (item) => {
      patchItem(qc, item);
    },
  });
}

export function useAssign() {
  const api = useApi();
  const qc = useQueryClient();
  return useMutation({
    mutationFn: (v: { id: string; editorUserId: string }) =>
      api.post(`/v1/admin/clips/${v.id}/assign`, decodeAdminClipItem, {
        editor_user_id: v.editorUserId,
      }),
    onSuccess: (item) => {
      patchItem(qc, item);
    },
  });
}

export function useCreateCollection() {
  const api = useApi();
  const qc = useQueryClient();
  return useMutation({
    mutationFn: (v: { name: string; description?: string }) =>
      api.post('/v1/admin/collections', decodeCollection, {
        name: v.name,
        description: v.description || null,
      }),
    onSuccess: () => qc.invalidateQueries({ queryKey: ['collections'] }),
  });
}

export function useAddToCollection() {
  const api = useApi();
  const qc = useQueryClient();
  return useMutation({
    mutationFn: (v: { collectionId: string; clipId: string }): Promise<Collection> =>
      api.post(`/v1/admin/collections/${v.collectionId}/items`, decodeCollection, {
        clip_id: v.clipId,
      }),
    onSuccess: (_c, v) => {
      void qc.invalidateQueries({ queryKey: ['collections'] });
      void qc.invalidateQueries({ queryKey: ['collection', v.collectionId] });
    },
  });
}

export function useSetRoles() {
  const api = useApi();
  const qc = useQueryClient();
  return useMutation({
    mutationFn: (v: { userId: string; roles: Role[] }) =>
      api.post(`/v1/admin/users/${v.userId}/roles`, decodeAdminUser, { roles: v.roles }),
    onSuccess: () => qc.invalidateQueries({ queryKey: ['users'] }),
  });
}

export function useRegisterServer() {
  const api = useApi();
  const qc = useQueryClient();
  return useMutation({
    mutationFn: (v: { name: string; region: 'na' | 'eu' | 'other' }) =>
      api.post('/v1/admin/servers', decodeServerSecret, v),
    onSuccess: () => qc.invalidateQueries({ queryKey: ['servers'] }),
  });
}

export function useRotateServer() {
  const api = useApi();
  const qc = useQueryClient();
  return useMutation({
    mutationFn: (id: string) => api.post(`/v1/admin/servers/${id}/rotate`, decodeServerSecret),
    onSuccess: () => qc.invalidateQueries({ queryKey: ['servers'] }),
  });
}

export function useDeactivateServer() {
  const api = useApi();
  const qc = useQueryClient();
  return useMutation({
    mutationFn: (id: string) => api.del(`/v1/admin/servers/${id}`),
    onSuccess: () => qc.invalidateQueries({ queryKey: ['servers'] }),
  });
}

// ---- collection editing (F-09a) ------------------------------------------------------------

function useCollectionWrite<V>(
  feature: Feature,
  run: (v: V) => Promise<unknown>,
  invalidate: (v: V) => string[][],
  optimistic?: (qc: QueryClient, v: V) => (() => void) | undefined,
) {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: async (v: V) => {
      try {
        return await run(v);
      } catch (e) {
        noteUnsupported(feature, e);
        throw e;
      }
    },
    onMutate: (v) => ({ rollback: optimistic?.(qc, v) }),
    onError: (_e, _v, ctx) => {
      ctx?.rollback?.();
    },
    onSettled: (_d, _e, v) => {
      for (const key of invalidate(v)) void qc.invalidateQueries({ queryKey: key });
    },
  });
}

export function useUpdateCollection() {
  const api = useApi();
  const qc = useQueryClient();
  return useCollectionWrite<{ id: string; name?: string; description?: string | null }>(
    'collection_edit',
    async (v) => {
      try {
        const updated = await api.request('PATCH', `/v1/admin/collections/${v.id}`, {
          decode: decodeCollection,
          body: { name: v.name, description: v.description } satisfies UpdateCollectionRequest,
        });
        applyUpdatedCollection(qc, updated);
        return updated;
      } catch (e) {
        // A 2xx whose body does not decode (version skew) means the write succeeded: treat it as
        // success; onSettled refetches the collection so the UI shows server truth (T77-12).
        if (isApiError(e) && e.kind === 'decode') {
          if (import.meta.env.DEV) {
            console.warn('PATCH collection: response did not decode; refetching', e.message);
          }
          return undefined;
        }
        throw e;
      }
    },
    (v) => [['collections'], ['collection', v.id]],
  );
}

export function useDeleteCollection() {
  const api = useApi();
  return useCollectionWrite<{ id: string }>(
    'collection_edit',
    (v) => api.del(`/v1/admin/collections/${v.id}`),
    () => [['collections']],
  );
}

export function useRemoveFromCollection() {
  const api = useApi();
  return useCollectionWrite<{ id: string; clipId: string }>(
    'collection_remove',
    (v) => api.del(`/v1/admin/collections/${v.id}/items/${v.clipId}`),
    (v) => [['collections'], ['collection', v.id]],
    (qc, v) => setCollectionItems(qc, v.id, (xs) => xs.filter((i) => i.clip.id !== v.clipId)),
  );
}

/** Replaces the order of a collection; the UI updates optimistically and rolls back on error. */
export function useReorderCollection() {
  const api = useApi();
  return useCollectionWrite<{ id: string; clipIds: string[] }>(
    'collection_reorder',
    (v) =>
      api.request('PUT', `/v1/admin/collections/${v.id}/items`, {
        body: { clip_ids: v.clipIds } satisfies ReorderCollectionRequest,
      }),
    (v) => [['collection', v.id]],
    (qc, v) =>
      setCollectionItems(qc, v.id, (xs) => {
        const by = new Map(xs.map((i) => [i.clip.id, i]));
        const ordered = v.clipIds.flatMap((id) => by.get(id) ?? []);
        return ordered.length === xs.length ? ordered : xs;
      }),
  );
}

/** Writes the decoded PATCH response into the detail cache (the list is refreshed by invalidation). */
function applyUpdatedCollection(qc: QueryClient, updated: Collection): void {
  const prev = qc.getQueryData<CollectionDetail>(['collection', updated.id]);
  if (prev)
    qc.setQueryData<CollectionDetail>(['collection', updated.id], { ...prev, collection: updated });
}

function setCollectionItems(
  qc: QueryClient,
  id: string,
  f: (xs: AdminClipItem[]) => AdminClipItem[],
): () => void {
  const prev = qc.getQueryData<CollectionDetail>(['collection', id]);
  if (prev)
    qc.setQueryData<CollectionDetail>(['collection', id], { ...prev, items: f(prev.items) });
  return () => {
    if (prev) qc.setQueryData(['collection', id], prev);
  };
}

// ---- monitoring credentials (ADR-0016) ----------------------------------------------------

/** Newest first is the server's order; the page renders it as given. */
export function useMonitoringCredentials() {
  const api = useApi();
  return useQuery({
    queryKey: ['monitoring-credentials'],
    queryFn: ({ signal }) =>
      api.get('/v1/admin/monitoring-credentials', decodeMonitoringCredentials, undefined, signal),
  });
}

/**
 * Creates a credential. The one-time token is handed to `onToken` and is NOT part of the
 * mutation result: react-query would keep the result in its mutation cache. `gcTime: 0` drops
 * the entry as soon as nothing observes it.
 */
export function useCreateMonitoringCredential(onToken: (token: string) => void) {
  const api = useApi();
  const qc = useQueryClient();
  return useMutation({
    gcTime: 0,
    mutationFn: async (
      v: MonitoringCredentialCreateRequest,
    ): Promise<MonitoringCredentialSummary> => {
      const created = await api.post(
        '/v1/admin/monitoring-credentials',
        decodeMonitoringCredentialCreated,
        v,
      );
      onToken(created.token);
      return created.credential;
    },
    onSuccess: () => qc.invalidateQueries({ queryKey: ['monitoring-credentials'] }),
  });
}

export function useRevokeMonitoringCredential() {
  const api = useApi();
  const qc = useQueryClient();
  return useMutation({
    mutationFn: (id: string) => api.del(`/v1/admin/monitoring-credentials/${id}`),
    onSuccess: () => qc.invalidateQueries({ queryKey: ['monitoring-credentials'] }),
  });
}
