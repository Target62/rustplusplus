import {
  useInfiniteQuery,
  useMutation,
  useQuery,
  useQueryClient,
  type InfiniteData,
  type QueryClient,
} from '@tanstack/react-query';
import { useApi } from './ApiContext';
import type { QueryValue } from './client';
import type {
  AdminClipItem,
  ClipMetadata,
  Collection,
  CollectionDetail,
  Page,
  ReviewStatus,
  Role,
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
  decodeServerSecret,
  decodeServers,
  decodeStorage,
  decodeTournamentPage,
  decodeUserPage,
} from './decoders';

type QueueData = InfiniteData<Page<AdminClipItem>, string | undefined>;

/** A clip with whatever admin context is known (the backend has no `GET /admin/clips/{id}` yet). */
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
