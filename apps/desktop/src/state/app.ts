/**
 * App-wide state fed exclusively by pushed events (`app://…`) plus one initial fetch.
 * There are no polling loops: when nothing happens, nothing runs.
 */
import { api, isCommandError, listen, type Unlisten } from '../lib/api';
import type {
  AppSettings,
  AppStatus,
  AuthEvent,
  ClipId,
  ClipMetadata,
  Me,
  NoticeLevel,
  RecorderHealth,
  UploadDetail,
  UploadProgress,
} from '../lib/contracts';
import { describeKinds } from '../lib/format';
import { createStore } from './store';

export const statusStore = createStore<AppStatus | null>(null);
export const settingsStore = createStore<AppSettings | null>(null);

export interface MeState {
  loaded: boolean;
  me: Me | null;
}
export const meStore = createStore<MeState>({ loaded: false, me: null });

/** Supervisor view of the `csl-recorder` process (state, crash count, last error). */
export const recorderHealthStore = createStore<RecorderHealth | null>(null);

/** Latest device-code sign-in event (`null` until a sign-in starts). */
export const authEventStore = createStore<AuthEvent | null>(null);

/** Bumped whenever the clip library may have changed; list views refetch on change. */
export const libraryVersion = createStore(0);
export function bumpLibrary(): void {
  libraryVersion.set((v) => v + 1);
}

export interface TrackedUpload extends UploadProgress {
  /** Local receive time, used only for display ordering. */
  receivedAt: number;
}
export const uploadProgressStore = createStore<Readonly<Record<ClipId, TrackedUpload>>>({});

/**
 * Upload failure reasons and capacity waits by clip (F-35/F-41, `app://upload-detail`). An
 * entry with nothing to report is removed, so the map holds only clips worth a note.
 */
export const uploadDetailStore = createStore<Readonly<Record<ClipId, UploadDetail>>>({});

/** Mirrors `UploadDetail::idle` in the core: every field at its default. */
function isIdle(d: UploadDetail): boolean {
  return (
    !d.waiting_for_capacity &&
    d.reason === null &&
    d.http_status === null &&
    !d.retryable &&
    d.retry_after_at === null &&
    d.next_retry_at === null &&
    d.limit_bytes === null &&
    d.tier === null
  );
}

export function applyUploadDetail(d: UploadDetail): void {
  uploadDetailStore.set((prev) => {
    if (isIdle(d)) {
      if (!(d.clip_id in prev)) return prev;
      return Object.fromEntries(Object.entries(prev).filter(([id]) => id !== d.clip_id));
    }
    return { ...prev, [d.clip_id]: d };
  });
}

/**
 * Tournament feed. ADR-0012: round/match results and the player's own highlights, which the
 * core releases only after their round has ended. There is no kill feed.
 */
export interface FeedEntry {
  id: string;
  kind: 'highlight' | 'event';
  text: string;
  detail?: string;
  at: number;
  score?: number;
}
export const FEED_LIMIT = 40;
export const feedStore = createStore<readonly FeedEntry[]>([]);

export function pushFeed(entry: FeedEntry): void {
  // Newest first by event time: a highlight is released after its round's result arrives.
  feedStore.set((prev) =>
    [entry, ...prev.filter((e) => e.id !== entry.id)]
      .sort((a, b) => b.at - a.at)
      .slice(0, FEED_LIMIT),
  );
}

// ---------------------------------------------------------------- toasts

export interface Toast {
  id: number;
  level: NoticeLevel;
  title: string;
  body: string;
  /** Clip-saved toasts carry the clip for the thumbnail and the "View" action. */
  clip?: ClipMetadata;
}
export const toastStore = createStore<readonly Toast[]>([]);
export const TOAST_LIMIT = 4;
let toastSeq = 0;

export function pushToast(toast: Omit<Toast, 'id'>): number {
  toastSeq += 1;
  const id = toastSeq;
  toastStore.set((prev) => [...prev, { ...toast, id }].slice(-TOAST_LIMIT));
  return id;
}

export function dismissToast(id: number): void {
  toastStore.set((prev) => prev.filter((t) => t.id !== id));
}

/** Show a failed command as an error toast (with the core's honest message). */
export function toastError(title: string, err: unknown): void {
  const body = err instanceof Error ? err.message : String(err);
  const level: NoticeLevel =
    isCommandError(err, 'recorder_unavailable') || isCommandError(err, 'not_integrated')
      ? 'warning'
      : 'error';
  pushToast({ level, title, body });
}

// ---------------------------------------------------------------- wiring

export async function refreshMe(): Promise<void> {
  try {
    const me = await api.getMe();
    meStore.set({ loaded: true, me });
  } catch {
    meStore.set({ loaded: true, me: null });
  }
}

/** Subscribe to all core events and load the initial snapshot. Returns the teardown. */
export async function connectApp(): Promise<Unlisten> {
  const unlisteners = await Promise.all([
    listen('app://status', (status) => {
      const prev = statusStore.get();
      statusStore.set(status);
      if (prev && prev.signed_in !== status.signed_in) void refreshMe();
    }),
    listen('app://clip-saved', ({ clip }) => {
      bumpLibrary();
      pushToast({ level: 'success', title: 'Clip saved', body: clip.title, clip });
    }),
    listen('app://clip-updated', () => {
      bumpLibrary();
    }),
    listen('app://recorder', (h) => {
      recorderHealthStore.set(h);
    }),
    listen('app://auth', (ev) => {
      authEventStore.set(ev);
      if (ev.state === 'complete') void refreshMe();
    }),
    listen('app://upload-progress', (p) => {
      uploadProgressStore.set((prev) => ({
        ...prev,
        [p.clip_id]: { ...p, receivedAt: Date.now() },
      }));
      if (p.bytes_total > 0 && p.bytes_sent >= p.bytes_total) bumpLibrary();
    }),
    listen('app://upload-detail', (d) => {
      applyUploadDetail(d);
    }),
    listen('app://notification', (notice) => {
      pushToast(notice);
    }),
    listen('app://highlight', (h) => {
      pushFeed({
        id: h.id,
        kind: 'highlight',
        text: h.title,
        detail: describeKinds(h.kinds),
        at: h.peak_ms,
        score: h.score,
      });
    }),
    listen('app://feed', (f) => {
      pushFeed({ id: f.event_id, kind: 'event', text: f.text, at: f.occurred_at });
    }),
  ]);

  const [status, settings, health, details] = await Promise.allSettled([
    api.getStatus(),
    api.getSettings(),
    api.getRecorderHealth(),
    api.getUploadDetails(),
  ]);
  if (status.status === 'fulfilled') statusStore.set(status.value);
  if (settings.status === 'fulfilled') settingsStore.set(settings.value);
  if (health.status === 'fulfilled') recorderHealthStore.set(health.value);
  if (details.status === 'fulfilled') {
    uploadDetailStore.set(Object.fromEntries(details.value.map((d) => [d.clip_id, d])));
  }
  void refreshMe();

  return () => {
    for (const u of unlisteners) u();
  };
}
